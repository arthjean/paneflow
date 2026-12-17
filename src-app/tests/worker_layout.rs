#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use paneflow_host::{HostClient, protocol::ClientHello};
use paneflow_serve::layout_authority::ConnectionId;
use serde_json::json;

#[path = "../../crates/test_support/child.rs"]
mod child;
#[path = "support/server.rs"]
mod support;

struct Server(std::process::Child);

impl Drop for Server {
    fn drop(&mut self) {
        let killed = self.0.kill();
        let reaped = self.0.wait();
        if !std::thread::panicking() {
            killed.expect("the server is killed without a shutdown");
            reaped.expect("the server is reaped");
        }
    }
}

const START_WAIT: Duration = Duration::from_secs(30);

fn spawn_server(home: &Path) -> Server {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .arg("--exact")
        .arg(child::name(
            a_killed_worker_frees_its_owner_lock_and_its_successor_never_grants_a_leased_id_again,
        ))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("PANEFLOW_") {
            command.env_remove(name);
        }
    }
    Server(
        command
            .env(paneflow_home::HOME_ENV, home)
            .env("PANEFLOW_TEST_LEASE_HOME", home)
            .spawn()
            .expect("the server binary starts"),
    )
}

fn connect(home: &Path) -> HostClient {
    HostClient::connect(
        &paneflow_home::host_endpoint_path(home),
        &ClientHello::control("worker-layout-test"),
    )
    .unwrap()
}

fn lease(server: &support::InProcessServer) -> paneflow_api::methods::layout::Lease {
    server
        .worker()
        .worker()
        .layout
        .lease(ConnectionId(1))
        .expect("a lease is granted")
}

#[test]
fn a_killed_worker_frees_its_owner_lock_and_its_successor_never_grants_a_leased_id_again() {
    if let Some(home) = std::env::var_os("PANEFLOW_TEST_LEASE_HOME") {
        let home = Path::new(&home);
        let server = support::InProcessServer::start(home);
        let end = lease(&server).end;
        std::fs::write(home.join("lease-end"), end.to_le_bytes()).unwrap();
        server.worker().wait_for_shutdown();
        return;
    }
    let home = tempfile::tempdir().expect("a home");
    let mut child = spawn_server(home.path());
    let deadline = Instant::now() + START_WAIT;
    let first_end = loop {
        if let Ok(bytes) = std::fs::read(home.path().join("lease-end"))
            && let Ok(end) = bytes.try_into()
        {
            break u64::from_le_bytes(end);
        }
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "the server exited before leasing ids"
        );
        assert!(Instant::now() < deadline, "the server never leased ids");
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut control = connect(home.path());
    assert!(paneflow_serve::layout_authority::owner_lock_held(home.path()).unwrap());
    assert_eq!(
        control
            .call("layout.lease_ids", json!({}))
            .unwrap_err()
            .code(),
        Some(-32601)
    );
    assert_eq!(control.identity().pid, child.0.id());
    drop(child);
    drop(control);
    assert!(
        !paneflow_serve::layout_authority::owner_lock_held(home.path()).unwrap(),
        "the owner lock of a killed worker is free"
    );
    let successor = support::InProcessServer::start(home.path());
    let second_start = lease(&successor).start;
    assert!(
        second_start >= first_end,
        "the successor granted {second_start}, inside the block that ended at {first_end}"
    );
    connect(home.path()).call("layout.view", json!({})).unwrap();
    successor.stop();
}
