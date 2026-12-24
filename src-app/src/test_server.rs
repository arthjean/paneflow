use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use paneflow_host::SessionHost;
use paneflow_host::server::ServerHandle;
use paneflow_wire::link::{Link, LinkHello};
use serde_json::{Value, json};

const OPEN_PATIENCE: Duration = Duration::from_secs(30);

pub(crate) struct TestServer {
    pub(crate) endpoint: PathBuf,
    host: Arc<SessionHost>,
    handle: Option<ServerHandle>,
    worker: Option<paneflow_serve::worker::RunningWorker>,
}

impl TestServer {
    pub(crate) fn start(home: &Path) -> Self {
        Self::start_after(home, |_| {})
    }

    pub(crate) fn start_after(home: &Path, before_it_answers: impl FnOnce(&SessionHost)) -> Self {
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
        let worker = paneflow_serve::open_with(&host, paneflow_serve::Launching::default())
            .expect("the worker part opens");
        host.serve_worker_lane(worker.control_lane());
        before_it_answers(&host);
        let handle = loop {
            match ServerHandle::spawn(Arc::clone(&host), endpoint.clone()) {
                Ok(handle) => break handle,
                Err(error)
                    if cfg!(windows)
                        && error.kind() == std::io::ErrorKind::AddrInUse
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(error) => panic!("the server could not listen: {error}"),
            }
        };
        Self {
            endpoint,
            host,
            handle: Some(handle),
            worker: Some(worker),
        }
    }

    pub(crate) fn host(&self) -> &SessionHost {
        &self.host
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
        if !std::thread::panicking() {
            assert_eq!(
                Arc::strong_count(&self.host),
                1,
                "a test server still shares its host after it stopped"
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
    try_call(endpoint, method, params, patience).unwrap_or_else(|error| panic!("{method}: {error}"))
}

pub(crate) fn try_call(
    endpoint: &Path,
    method: &str,
    params: Value,
    patience: Duration,
) -> Result<Value, String> {
    let link = Link::open(
        endpoint,
        LinkHello::new("cli", "paneflow-test", "test"),
        |_, _| {},
    )
    .unwrap_or_else(|error| panic!("the server answers: {error}"));
    let answered = link.call(method, params, patience);
    link.close();
    answered.map_err(|error| error.to_string())
}

pub(crate) struct Network {
    server: std::net::SocketAddr,
    address: std::net::SocketAddr,
    up: Arc<AtomicBool>,
    dials: Arc<AtomicUsize>,
    open: Arc<Mutex<Vec<TcpStream>>>,
}

impl Network {
    pub(crate) fn to(server: std::net::SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let network = Self {
            server,
            address: listener.local_addr().unwrap(),
            up: Arc::new(AtomicBool::new(true)),
            dials: Arc::default(),
            open: Arc::default(),
        };
        let (up, dials, open) = (
            Arc::clone(&network.up),
            Arc::clone(&network.dials),
            Arc::clone(&network.open),
        );
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let Ok(client) = client else { return };
                dials.fetch_add(1, Ordering::AcqRel);
                if !up.load(Ordering::Acquire) {
                    continue;
                }
                let Ok(server) = TcpStream::connect(server) else {
                    continue;
                };
                for (from, to) in [(&client, &server), (&server, &client)] {
                    let (mut from, mut to) = (from.try_clone().unwrap(), to.try_clone().unwrap());
                    std::thread::spawn(move || {
                        let _ = std::io::copy(&mut from, &mut to);
                        let _ = to.shutdown(Shutdown::Both);
                    });
                }
                open.lock().unwrap().extend([client, server]);
            }
        });
        network
    }

    pub(crate) fn cut(&self) {
        self.up.store(false, Ordering::Release);
        for stream in self.open.lock().unwrap().drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    pub(crate) fn restore(&self) {
        self.up.store(true, Ordering::Release);
    }

    pub(crate) fn dials(&self) -> usize {
        self.dials.load(Ordering::Acquire)
    }
}

pub(crate) fn pairing_address() -> std::net::SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

pub(crate) fn pair_through(
    network: &Network,
    server: &TestServer,
    device_home: &Path,
) -> (paneflow_host::pairing::Entry, Value) {
    let ask = |method: &str, params| call(&server.endpoint, method, params, OPEN_PATIENCE);
    let opened = ask("server.pairing.open", json!({"name": "Studio"}));
    let invitation = opened["link"]
        .as_str()
        .unwrap()
        .replace(&network.server.to_string(), &network.address.to_string());
    let pending = paneflow_host::pairing::Device::generate()
        .unwrap()
        .begin(&invitation, "Laptop")
        .unwrap();
    let device = json!({"device_id": pending.request.device_id});
    ask("server.pairing.confirm", device.clone());
    (pending.wait(device_home).unwrap(), device)
}
