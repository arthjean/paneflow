use std::path::Path;
use std::sync::Arc;

use paneflow_host::SessionHost;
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
                    "the background worker of Paneflow {} (pid {}) still holds {} and did not stop when asked; end that process, then open Paneflow again",
                    identity.version,
                    identity.pid,
                    home.display()
                ),
                None => format!(
                    "the background worker of an earlier Paneflow version still holds {} (owner lock {lock}); end that process, then open Paneflow again",
                    home.display()
                ),
            }
        }
        other => format!("cannot open the worker part of the server: {other}"),
    })?;
    host.serve_worker_lane(worker.control_lane());
    Ok(worker)
}
