use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use paneflow_host::SessionHost;
use paneflow_host::server::ServerHandle;
use paneflow_wire::link::{Link, LinkHello};
use serde_json::Value;

const OPEN_PATIENCE: Duration = Duration::from_secs(30);

pub(crate) struct TestServer {
    pub(crate) endpoint: PathBuf,
    host: Arc<SessionHost>,
    handle: Option<ServerHandle>,
    worker: Option<paneflow_serve::worker::RunningWorker>,
}

impl TestServer {
    pub(crate) fn start(home: &Path) -> Self {
        let endpoint = paneflow_home::host_endpoint_path(home);
        let deadline = Instant::now() + OPEN_PATIENCE;
        let host = loop {
            match SessionHost::open(home, &endpoint, paneflow_host::HostTimings::default()) {
                Ok(host) => break host,
                Err(error) => {
                    assert!(
                        Instant::now() < deadline,
                        "the server's host part never opened: {error}"
                    );
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        };
        let worker = paneflow_serve::open_with(
            home,
            paneflow_serve::Launching {
                in_server: true,
                core: Some(paneflow_serve::core::Core::InServer(Arc::clone(&host))),
                ..Default::default()
            },
        )
        .expect("the worker part opens");
        host.share_grants(worker.grant_source());
        host.serve_worker_lane(worker.control_lane());
        let handle =
            ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("the server serves");
        Self {
            endpoint,
            host,
            handle: Some(handle),
            worker: Some(worker),
        }
    }

    pub(crate) fn worker(&self) -> &paneflow_serve::worker::RunningWorker {
        self.worker.as_ref().expect("the worker part runs")
    }

    pub(crate) fn stop(mut self) {
        self.shut();
    }

    fn shut(&mut self) {
        let Some(handle) = self.handle.take() else {
            return;
        };
        let _ = handle.stop();
        crate::control_link::forget(&self.endpoint);
        if let Some(worker) = self.worker.take() {
            worker.stop();
        }
        self.host.retire();
        self.host.wake_followers();
        let deadline = Instant::now() + OPEN_PATIENCE;
        while Arc::strong_count(&self.host) > 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        if Arc::strong_count(&self.host) > 1 {
            log::warn!(
                "a test server still shares its host {} times after it stopped",
                Arc::strong_count(&self.host) - 1
            );
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.shut();
    }
}

pub(crate) fn call(endpoint: &Path, method: &str, params: Value, patience: Duration) -> Value {
    let link = Link::open(
        endpoint,
        LinkHello::new("cli", "paneflow-test", "test"),
        |_, _| {},
    )
    .unwrap_or_else(|error| panic!("the server answers: {error}"));
    let answered = link
        .call(method, params, patience)
        .unwrap_or_else(|error| panic!("{method}: {error}"));
    link.close();
    answered
}
