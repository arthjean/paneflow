use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use paneflow_host::bootstrap::{
    BootstrapError, MAX_INSTANCE_RECORD_BYTES, RefusedConnect, after_refused_connect,
    read_json_record,
};
use paneflow_ipc_client::host_control::{
    ControlProbeError, FIRST_ANSWER_WINDOW, HostControl, REQUEST_DEADLINE, SHORTEST_PROBE,
    answer_windows,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::protocol::{METHOD_WORKER_SHUTDOWN, WorkerIdentity};

pub const STARTUP_WAIT: Duration = Duration::from_secs(10);
pub const DRAIN_WAIT: Duration = Duration::from_secs(5);
pub const PROBE_PATIENCE: Duration = REQUEST_DEADLINE;
const STARTUP_POLL: Duration = Duration::from_millis(50);
const CLIENT_NAME: &str = "paneflow-serve-bootstrap";

#[derive(Debug)]
pub enum Probe {
    Running(Box<WorkerIdentity>),
    Unreachable(String),
    Busy(String),
    Faulted(String),
}

pub fn probe(home: &Path, endpoint: &Path) -> Probe {
    probe_within(home, endpoint, Instant::now() + PROBE_PATIENCE)
}

pub fn probe_within(home: &Path, endpoint: &Path, deadline: Instant) -> Probe {
    probe_within_windows(home, endpoint, deadline, FIRST_ANSWER_WINDOW)
}

fn probe_within_windows(
    home: &Path,
    endpoint: &Path,
    deadline: Instant,
    first_window: Duration,
) -> Probe {
    let mut windows = answer_windows(
        first_window,
        deadline.saturating_duration_since(Instant::now()),
    )
    .peekable();
    loop {
        let window = windows.next().unwrap_or(SHORTEST_PROBE);
        match HostControl::probe_open(endpoint, CLIENT_NAME, window) {
            Ok(control) => return identify(home, endpoint, &control),
            Err(ControlProbeError::Absent(error)) => match after_refused_connect(
                &paneflow_home::serve_instance_record_path_in(home),
                endpoint,
                &error,
                deadline,
            ) {
                RefusedConnect::RetryNow => {
                    windows = answer_windows(
                        first_window,
                        deadline.saturating_duration_since(Instant::now()),
                    )
                    .peekable();
                }
                RefusedConnect::QueueFull(message) => return Probe::Busy(message),
                RefusedConnect::Absent => return Probe::Unreachable(error.to_string()),
            },
            Err(ControlProbeError::Unanswered(reason)) if windows.peek().is_some() => {
                log::debug!(
                    "paneflow-serve: {} gave no answer within {} ms ({reason}); probing again",
                    endpoint.display(),
                    window.as_millis()
                );
            }
            Err(ControlProbeError::Busy(reason)) => return Probe::Busy(reason),
            Err(ControlProbeError::Unanswered(reason) | ControlProbeError::Faulted(reason)) => {
                return Probe::Faulted(format!(
                    "the endpoint {} is not answering as a worker: {reason}",
                    endpoint.display()
                ));
            }
        }
    }
}

fn identify(home: &Path, endpoint: &Path, control: &HostControl) -> Probe {
    let identity: WorkerIdentity = match serde_json::from_value(control.identity().clone()) {
        Ok(identity) => identity,
        Err(error) => {
            return Probe::Faulted(format!(
                "the endpoint {} did not answer with a worker identity: {error}",
                endpoint.display()
            ));
        }
    };
    if paneflow_home::home_fingerprint(Path::new(&identity.home))
        != paneflow_home::home_fingerprint(home)
    {
        return Probe::Faulted(format!(
            "the worker on {} serves {} instead of {}",
            endpoint.display(),
            identity.home,
            home.display()
        ));
    }
    Probe::Running(Box::new(identity))
}

pub fn read_instance_record(home: &Path) -> Option<WorkerIdentity> {
    read_json_record(
        &paneflow_home::serve_instance_record_path_in(home),
        MAX_INSTANCE_RECORD_BYTES,
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerAdoption {
    pub identity: WorkerIdentity,
    pub started: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum WorkerBootstrapError {
    #[error("the worker endpoint {endpoint} cannot be served: {reason}")]
    EndpointFaulted { endpoint: PathBuf, reason: String },
    #[error(
        "the worker on {endpoint} is running but refused the connection because every slot is taken ({reason}); retry once other clients disconnect"
    )]
    EndpointBusy { endpoint: PathBuf, reason: String },
    #[error("cannot start the Paneflow server: {0}")]
    Spawn(#[from] BootstrapError),
    #[error(
        "the Paneflow server (pid {pid}) did not serve the worker endpoint {endpoint} within {waited:?}; see {log}"
    )]
    NotServed {
        endpoint: PathBuf,
        pid: u32,
        waited: Duration,
        log: PathBuf,
    },
}

pub fn ensure_worker_running(
    home: &Path,
    controller_exe: &Path,
) -> Result<WorkerAdoption, WorkerBootstrapError> {
    ensure_worker_with(home, |client| {
        paneflow_host::ensure_host_running(home, controller_exe, client)
    })
}

pub fn ensure_worker_with(
    home: &Path,
    start: impl FnOnce(&str) -> Result<paneflow_host::bootstrap::HostAdoption, BootstrapError>,
) -> Result<WorkerAdoption, WorkerBootstrapError> {
    let endpoint = paneflow_home::serve_endpoint_path(home);
    let mut replaced = None;
    match probe(home, &endpoint) {
        Probe::Running(identity) if identity.in_server => {
            return Ok(WorkerAdoption {
                identity: *identity,
                started: false,
                replaced: None,
            });
        }
        Probe::Running(identity) => {
            log::info!(
                "paneflow-serve: stopping the standalone worker {} (pid {}) so the Paneflow server serves {}",
                identity.version,
                identity.pid,
                home.display()
            );
            if !stop_worker(home, DRAIN_WAIT) {
                return Err(WorkerBootstrapError::EndpointFaulted {
                    endpoint,
                    reason: format!(
                        "the standalone worker {} still answers after a {DRAIN_WAIT:?} drain",
                        identity.version
                    ),
                });
            }
            replaced = Some(identity.version.clone());
        }
        Probe::Busy(reason) => {
            return Err(WorkerBootstrapError::EndpointBusy { endpoint, reason });
        }
        Probe::Faulted(reason) => {
            return Err(WorkerBootstrapError::EndpointFaulted { endpoint, reason });
        }
        Probe::Unreachable(_) => {}
    }
    let server = start(CLIENT_NAME)?;
    let started = Instant::now();
    loop {
        match probe_within(home, &endpoint, started + STARTUP_WAIT) {
            Probe::Running(identity) if identity.in_server => {
                return Ok(WorkerAdoption {
                    identity: *identity,
                    started: server.started,
                    replaced,
                });
            }
            Probe::Running(identity) => {
                return Err(WorkerBootstrapError::EndpointFaulted {
                    endpoint,
                    reason: format!(
                        "a standalone worker (pid {}) took the endpoint instead of the Paneflow server (pid {})",
                        identity.pid, server.identity.pid
                    ),
                });
            }
            Probe::Busy(reason) => {
                return Err(WorkerBootstrapError::EndpointBusy { endpoint, reason });
            }
            Probe::Faulted(reason) => {
                return Err(WorkerBootstrapError::EndpointFaulted { endpoint, reason });
            }
            Probe::Unreachable(_) => {}
        }
        if started.elapsed() >= STARTUP_WAIT {
            return Err(WorkerBootstrapError::NotServed {
                endpoint,
                pid: server.identity.pid,
                waited: STARTUP_WAIT,
                log: paneflow_home::host_dir_in(home)
                    .join(paneflow_host::bootstrap::HOST_LOG_FILE_NAME),
            });
        }
        std::thread::sleep(STARTUP_POLL);
    }
}

pub fn stop_worker(home: &Path, drain: Duration) -> bool {
    let endpoint = paneflow_home::serve_endpoint_path(home);
    let deadline = Instant::now() + drain;
    if let Ok(mut control) = HostControl::connect_with_deadline(&endpoint, CLIENT_NAME, drain) {
        let _ = control.request_with_deadline(
            METHOD_WORKER_SHUTDOWN,
            json!({}),
            deadline
                .saturating_duration_since(Instant::now())
                .max(SHORTEST_PROBE),
        );
    }
    loop {
        if matches!(
            probe_within(home, &endpoint, deadline),
            Probe::Unreachable(_)
        ) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(STARTUP_POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unserved_endpoint_probes_as_unreachable_and_a_missing_record_reads_as_none() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = paneflow_home::serve_endpoint_path(home.path());
        assert!(matches!(
            probe(home.path(), &endpoint),
            Probe::Unreachable(_)
        ));
        assert!(read_instance_record(home.path()).is_none());
    }

    #[cfg(unix)]
    struct SilentWorker {
        endpoint: PathBuf,
        listener: Option<std::os::unix::net::UnixListener>,
    }

    #[cfg(unix)]
    impl SilentWorker {
        fn bind(home: &Path) -> Self {
            let endpoint = paneflow_home::serve_endpoint_path(home);
            if let Some(parent) = endpoint.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            let listener = std::os::unix::net::UnixListener::bind(&endpoint).unwrap();
            Self {
                endpoint,
                listener: Some(listener),
            }
        }
    }

    #[cfg(unix)]
    impl Drop for SilentWorker {
        fn drop(&mut self) {
            drop(self.listener.take());
            let _ = std::fs::remove_file(&self.endpoint);
        }
    }

    #[cfg(unix)]
    #[test]
    fn stopping_a_worker_that_never_answers_reports_it_still_running() {
        let home = tempfile::tempdir().unwrap();
        let _worker = SilentWorker::bind(home.path());
        assert!(
            !stop_worker(home.path(), Duration::from_millis(300)),
            "a worker that accepts connections but never answers was reported stopped"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_worker_with_every_connection_slot_taken_probes_as_busy() {
        let home = tempfile::tempdir().unwrap();
        let worker = crate::open(home.path()).unwrap();
        let endpoint = paneflow_home::serve_endpoint_path(home.path());
        let held: Vec<_> = (0..crate::server::MAX_CONNECTIONS)
            .map(|_| std::os::unix::net::UnixStream::connect(&endpoint).unwrap())
            .collect();
        let outcome = probe_within(
            home.path(),
            &endpoint,
            Instant::now() + Duration::from_secs(5),
        );
        match outcome {
            Probe::Busy(message) => assert!(
                message.contains("worker busy") || message.contains("connection queue is full"),
                "{message}"
            ),
            other => panic!("a full worker must probe as busy, got {other:?}"),
        }
        drop(held);
        worker.stop();
    }

    #[cfg(target_os = "macos")]
    fn fill_accept_backlog(endpoint: &Path) -> Vec<std::os::unix::net::UnixStream> {
        let mut queued = Vec::new();
        loop {
            match std::os::unix::net::UnixStream::connect(endpoint) {
                Ok(stream) => queued.push(stream),
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => return queued,
                Err(error) => panic!("cannot queue on {}: {error}", endpoint.display()),
            }
            assert!(queued.len() <= 4096, "the accept backlog never filled");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_live_worker_whose_accept_backlog_is_full_probes_as_busy_rather_than_absent() {
        let home = tempfile::tempdir().unwrap();
        let record = paneflow_home::serve_instance_record_path_in(home.path());
        let worker = crate::open(home.path()).unwrap();
        let written = std::fs::read(&record).unwrap();
        worker.stop();
        std::fs::write(&record, written).unwrap();
        let stalled = SilentWorker::bind(home.path());
        let queued = fill_accept_backlog(&stalled.endpoint);
        let outcome = probe_within(
            home.path(),
            &stalled.endpoint,
            Instant::now() + Duration::from_millis(200),
        );
        drop(queued);
        match outcome {
            Probe::Busy(message) => {
                assert!(message.contains("connection queue is full"), "{message}");
            }
            other => panic!("a live worker with a full queue must probe as busy, got {other:?}"),
        }
    }

    #[cfg(unix)]
    fn exited_process() -> (u32, Option<u64>) {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id();
        let started = paneflow_peer::process_start_time(pid);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(started.is_some(), "no start time for the live child {pid}");
        (pid, started)
    }

    #[cfg(unix)]
    #[test]
    fn a_refused_endpoint_left_by_a_dead_or_replaced_worker_probes_as_unreachable() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = paneflow_home::serve_endpoint_path(home.path());
        std::fs::create_dir_all(endpoint.parent().unwrap()).unwrap();
        drop(std::os::unix::net::UnixListener::bind(&endpoint).unwrap());
        assert!(
            endpoint.exists(),
            "the stale socket file was not left behind"
        );
        assert!(matches!(
            probe(home.path(), &endpoint),
            Probe::Unreachable(_)
        ));
        let record = paneflow_home::serve_instance_record_path_in(home.path());
        std::fs::create_dir_all(record.parent().unwrap()).unwrap();
        let this_process = std::process::id();
        let (dead, dead_started) = exited_process();
        let reused_started = paneflow_peer::process_start_time(this_process).map(|at| at + 1);
        for (pid, started) in [
            (dead, dead_started),
            (this_process, reused_started),
            (this_process, None),
        ] {
            let owner = json!({
                "pid": pid,
                "endpoint": endpoint.display().to_string(),
                "process_started_at": started,
            });
            std::fs::write(&record, serde_json::to_vec(&owner).unwrap()).unwrap();
            let outcome = probe(home.path(), &endpoint);
            assert!(
                matches!(outcome, Probe::Unreachable(_)),
                "{owner}: {outcome:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_worker_that_never_answers_is_faulted_rather_than_absent() {
        let home = tempfile::tempdir().unwrap();
        let worker = SilentWorker::bind(home.path());
        let outcome = probe_within(
            home.path(),
            &worker.endpoint,
            Instant::now() + Duration::from_millis(200),
        );
        assert!(matches!(outcome, Probe::Faulted(_)), "{outcome:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_worker_gone_behind_an_unanswered_connection_probes_as_unreachable() {
        let home = tempfile::tempdir().unwrap();
        let mut worker = SilentWorker::bind(home.path());
        let listener = worker.listener.take().unwrap();
        let gone = worker.endpoint.clone();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let (held, _) = listener.accept().unwrap();
            std::fs::remove_file(&gone).unwrap();
            drop(listener);
            let _ = released.recv();
            drop(held);
        });
        let outcome = probe_within_windows(
            home.path(),
            &worker.endpoint,
            Instant::now() + PROBE_PATIENCE,
            Duration::from_millis(100),
        );
        let _ = release.send(());
        holder.join().unwrap();
        assert!(matches!(outcome, Probe::Unreachable(_)), "{outcome:?}");
    }
}
