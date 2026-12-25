use std::path::Path;
use std::sync::Arc;

use paneflow_host::SessionHost;
use paneflow_host::process::{ProcessIdentity, ProcessVerdict};
use paneflow_serve::launcher::LaunchSupport;
use paneflow_serve::worker::RunningWorker;
use paneflow_serve::{Launching, Limits, WorkerError};

pub fn busy_home(home: &Path, lock_message: &str) -> String {
    match paneflow_host::bootstrap::read_instance_record(home) {
        Some(identity) => format!(
            "a Paneflow server (pid {}) already serves {}",
            identity.pid,
            home.display()
        ),
        None => format!(
            "a Paneflow server already serves {} ({lock_message})",
            home.display()
        ),
    }
}

pub fn restore(worker: &RunningWorker, host: &SessionHost) -> std::io::Result<()> {
    let deadline = std::time::Instant::now() + paneflow_host::bootstrap::restore_wait();
    let sessions = worker.worker().layout.session_bindings();
    let pending: Vec<_> = host
        .list(None)
        .into_iter()
        .filter(|summary| {
            !summary.owned && sessions.contains_key(summary.manifest.session.as_str())
        })
        .collect();
    let mut originals = Vec::new();
    for summary in &pending {
        let session = &summary.manifest.session;
        let manifest = paneflow_host::manifest::manifest_path(host.home(), session);
        let text = paneflow_host::cold_text::read_saved(host.home(), session)
            .inspect_err(|error| {
                log::warn!(
                    "paneflow-server: the final text of session {session} is not kept for a rollback: {error}"
                );
            })
            .ok()
            .flatten();
        originals.push((
            session,
            stage_original(&manifest, paneflow_host::manifest::MAX_MANIFEST_BYTES)?,
            text,
        ));
    }
    if let Err(error) = launch_saved_sessions(host, &pending, deadline) {
        host.request_shutdown(true).map_err(|stop| {
            std::io::Error::other(format!(
                "{error}. Cannot roll back while session ownership is unresolved: {stop}"
            ))
        })?;
        let mut failures = Vec::new();
        for (session, mut manifest, text) in originals {
            if let Err(write) = manifest.commit() {
                failures.push(format!("{}: {write}", manifest.target().display()));
            }
            if let Some(text) = text
                && let Err(write) = paneflow_host::cold_text::write(host.home(), session, &text)
            {
                failures.push(write.to_string());
            }
        }
        if !failures.is_empty() {
            return Err(std::io::Error::other(format!(
                "{error}. Cannot restore saved files: {}",
                failures.join(", ")
            )));
        }
        return Err(error);
    }
    Ok(())
}

fn stage_original(path: &Path, limit: u64) -> std::io::Result<paneflow_home::StagedWrite> {
    use std::io::Read;
    if !path.symlink_metadata()?.is_file() {
        return Err(std::io::Error::other(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(std::io::Error::other(format!(
            "{} exceeds its size limit",
            path.display()
        )));
    }
    paneflow_home::stage_write(path, &bytes)
}

fn launch_saved_sessions(
    host: &SessionHost,
    pending: &[paneflow_host::SessionSummary],
    deadline: std::time::Instant,
) -> std::io::Result<()> {
    for batch in pending.chunks(paneflow_host::host::MAX_PENDING_LAUNCHES) {
        check_restore_deadline(deadline)?;
        std::thread::scope(|scope| {
            let mut launches = Vec::with_capacity(batch.len());
            for summary in batch {
                launches.push(
                    std::thread::Builder::new()
                        .name("paneflow-restore".into())
                        .spawn_scoped(scope, || restore_session(host, summary, deadline))?,
                );
            }
            for launch in launches {
                launch
                    .join()
                    .map_err(|_| std::io::Error::other("session restore thread panicked"))?
                    .map_err(std::io::Error::other)?;
            }
            Ok::<_, std::io::Error>(())
        })?;
    }
    check_restore_deadline(deadline)
}

fn check_restore_deadline(deadline: std::time::Instant) -> std::io::Result<()> {
    if std::time::Instant::now() >= deadline {
        return Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "session restore timed out",
        ));
    }
    Ok(())
}

fn restore_session(
    host: &SessionHost,
    summary: &paneflow_host::SessionSummary,
    deadline: std::time::Instant,
) -> Result<(), paneflow_host::HostError> {
    let session = &summary.manifest.session;
    let resume = summary
        .resume_candidate
        .as_ref()
        .filter(|candidate| candidate.settled && candidate.blocked.is_none())
        .filter(|candidate| {
            summary
                .manifest
                .program_resume
                .get(candidate.record)
                .is_some_and(|record| {
                    ProcessIdentity {
                        pid: record.owner.pid,
                        started_at: Some(record.owner.started_at),
                    }
                    .verify()
                        == ProcessVerdict::Gone
                })
        })
        .map(|candidate| paneflow_host::host::ResumeRequest {
            record: Some(candidate.record),
        });
    match host.restart_with(session, Some(summary.manifest.generation), resume.as_ref()) {
        Ok(_) | Err(paneflow_host::HostError::LaunchPending(_)) => host.wait_for_restored_session(
            session,
            summary.manifest.generation.next(),
            deadline + paneflow_host::bootstrap::RESTORE_LAUNCH_DRAIN,
        ),
        Err(error) => Err(error),
    }
}

pub fn open_worker(
    home: &Path,
    host: &Arc<SessionHost>,
    limits: Limits,
    files: bool,
) -> Result<RunningWorker, String> {
    let support = LaunchSupport {
        helper_bin_dir: paneflow_host::helpers::current_hook_dir(home)
            .map_err(|missing| missing.to_string()),
    };
    let worker = paneflow_serve::open_with(
        host,
        Launching {
            support,
            limits,
            files,
            ..Default::default()
        },
    )
    .map_err(|error| match error {
        WorkerError::AlreadyRunning(lock) => {
            match paneflow_serve::bootstrap::read_instance_record(home) {
                Some(identity) => format!(
                    "a standalone Paneflow worker (pid {}) already serves {}; exit the standalone worker before starting the server",
                    identity.pid,
                    home.display()
                ),
                None => format!(
                    "a standalone Paneflow worker already serves {} (owner lock {lock}); exit the standalone worker before starting the server",
                    home.display()
                ),
            }
        }
        other => format!("cannot open the worker part of the server: {other}"),
    })?;
    host.serve_worker_lane(worker.control_lane());
    Ok(worker)
}
