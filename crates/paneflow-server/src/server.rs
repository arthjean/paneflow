use std::path::Path;
use std::sync::Arc;

use paneflow_host::SessionHost;
use paneflow_serve::launcher::LaunchSupport;
use paneflow_serve::worker::RunningWorker;
use paneflow_serve::{Launching, WorkerError};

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

pub fn open_worker(home: &Path, host: &Arc<SessionHost>) -> Result<RunningWorker, String> {
    let support = LaunchSupport {
        helper_bin_dir: paneflow_host::helpers::current_hook_dir(home)
            .map_err(|missing| missing.to_string()),
    };
    let worker = paneflow_serve::open_with(
        home,
        Launching {
            support,
            in_server: true,
            core: Some(paneflow_serve::core::Core::InServer(Arc::clone(host))),
            ..Default::default()
        },
    )
    .map_err(|error| match error {
        WorkerError::AlreadyRunning(lock) => {
            match paneflow_serve::bootstrap::read_instance_record(home) {
                Some(identity) => format!(
                    "a standalone Paneflow worker (pid {}) already serves {}; stop it with `paneflow serve stop`",
                    identity.pid,
                    home.display()
                ),
                None => format!(
                    "a standalone Paneflow worker already serves {} (owner lock {lock}); stop it with `paneflow serve stop`",
                    home.display()
                ),
            }
        }
        other => format!("cannot open the worker part of the server: {other}"),
    })?;
    host.share_grants(worker.grant_source());
    host.serve_worker_lane(worker.control_lane());
    Ok(worker)
}
