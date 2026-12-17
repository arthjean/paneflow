use std::path::{Path, PathBuf};
use std::sync::Arc;

use paneflow_host::{ServerHandle, SessionHost};
use paneflow_serve::worker::RunningWorker;
use paneflow_serve::{Launching, launcher::LaunchSupport};

#[allow(dead_code)]
pub struct InProcessServer {
    pub home: PathBuf,
    pub host: Arc<SessionHost>,
    handle: Option<ServerHandle>,
    worker: Option<RunningWorker>,
}

#[allow(dead_code)]
impl InProcessServer {
    pub fn start(home: &Path) -> Self {
        let endpoint = paneflow_home::host_endpoint_path(home);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let host = loop {
            match SessionHost::open(home, &endpoint, paneflow_host::HostTimings::default()) {
                Ok(host) => break host,
                Err(error) => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "the server's host part never opened: {error}"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        };
        let worker = paneflow_serve::open_with(
            home,
            Launching {
                support: LaunchSupport::default(),
                in_server: true,
                core: Some(paneflow_serve::core::Core::InServer(Arc::clone(&host))),
                ..Default::default()
            },
        )
        .expect("the server's worker part opens");
        host.share_grants(worker.grant_source());
        host.serve_worker_lane(worker.control_lane());
        let handle = ServerHandle::spawn(Arc::clone(&host), endpoint).expect("the server serves");
        Self {
            home: home.to_path_buf(),
            host,
            handle: Some(handle),
            worker: Some(worker),
        }
    }

    pub fn worker(&self) -> &RunningWorker {
        self.worker.as_ref().expect("the worker part runs")
    }

    pub fn endpoint(&self) -> PathBuf {
        paneflow_home::host_endpoint_path(&self.home)
    }

    pub fn stop(mut self) {
        self.shut();
    }

    fn shut(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.stop();
        }
        if let Some(worker) = self.worker.take() {
            worker.stop();
        }
        self.host.retire();
    }
}

impl Drop for InProcessServer {
    fn drop(&mut self) {
        self.shut();
    }
}

#[allow(dead_code)]
pub struct ServerProcess {
    pub home: PathBuf,
}

#[allow(dead_code)]
impl ServerProcess {
    pub fn start(home: &Path) -> Self {
        paneflow_host::ensure_host_running_for(
            home,
            Path::new(env!("CARGO_BIN_EXE_paneflow")),
            "paneflow-app-test",
            paneflow_host::HostLifetime::EndsWithCaller,
        )
        .expect("the server starts through the app's start path");
        Self::adopt(home)
    }

    pub fn adopt(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
        }
    }

    pub fn stop(self) {
        drop(self);
    }

    fn try_stop(&self) -> Result<(), String> {
        let endpoint = paneflow_home::host_endpoint_path(&self.home);
        let hello = paneflow_host::protocol::ClientHello::local("paneflow-app-test");
        let stopped = std::process::Command::new(env!("CARGO_BIN_EXE_paneflow"))
            .args(["server", "stop", "--yes"])
            .env_remove(paneflow_home::SERVER_ENV)
            .env(paneflow_home::HOME_ENV, &self.home)
            .output()
            .map_err(|error| format!("cannot run paneflow server stop: {error}"))?;
        let absent = paneflow_host::HostClient::connect(&endpoint, &hello)
            .is_err_and(|error| error.is_endpoint_absent());
        if !stopped.status.success() || !absent {
            return Err(format!(
                "paneflow server stop failed ({}, endpoint absent: {absent}): {}",
                stopped.status,
                String::from_utf8_lossy(&stopped.stderr)
            ));
        }
        Ok(())
    }
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        if let Err(error) = self.try_stop() {
            if std::thread::panicking() {
                eprintln!("{error}");
            } else {
                panic!("{error}");
            }
        }
    }
}
