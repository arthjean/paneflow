use std::path::{Path, PathBuf};
use std::time::Duration;

use interprocess::local_socket::prelude::*;
use paneflow_host::bootstrap::OwnerLock;
use paneflow_ipc_client::line_wire::{LineRead, Wire};
use serde_json::{Value, json};

use crate::one_server::{PATIENCE, host_identity, serve, serve_logging_to, server_executable};

const PID: u32 = 4_242;

struct Worker {
    lock: OwnerLock,
    listener: interprocess::local_socket::Listener,
    identity: Value,
}

impl Worker {
    fn start(home: &Path) -> Self {
        let folder = paneflow_home::serve_dir_in(home);
        std::fs::create_dir_all(&folder).unwrap();
        let lock = OwnerLock::acquire_at(
            &paneflow_home::serve_owner_lock_path_in(home),
            Duration::ZERO,
        )
        .unwrap();
        let endpoint = endpoint(home);
        let listener = paneflow_host::server::bind_owner_only(&endpoint, "worker-of-0-20").unwrap();
        let identity = json!({
            "name": "paneflow-serve",
            "version": "0.20.0",
            "build_id": "b096790431823a5a",
            "protocol": 1,
            "required_core_protocol": 1,
            "pid": PID,
            "home": home,
            "endpoint": endpoint,
            "started_at_ms": 1_798_833_538_398_u64,
            "capabilities": ["agent.snapshot", "agent.follow"],
        });
        std::fs::write(
            paneflow_home::serve_instance_record_path_in(home),
            identity.to_string(),
        )
        .unwrap();
        Self {
            lock,
            listener,
            identity,
        }
    }

    fn serve_one_client(self, answer_to_shutdown: Value) -> OwnerLock {
        let stream = self.listener.accept().unwrap();
        let mut wire = Wire::new(stream, 64 * 1024).unwrap();
        for (method, result) in [
            ("worker.hello", self.identity),
            ("worker.shutdown", answer_to_shutdown),
        ] {
            let LineRead::Line(line) = wire.read_line(PATIENCE).unwrap() else {
                panic!("{method} never came");
            };
            let request: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(request["method"], method);
            wire.write_json(&json!({"jsonrpc": "2.0", "id": request["id"], "result": result}))
                .unwrap();
        }
        self.lock
    }
}

#[cfg(windows)]
fn endpoint(home: &Path) -> PathBuf {
    PathBuf::from(format!(
        r"\\.\pipe\paneflow-serve-{}",
        paneflow_home::home_fingerprint(home)
    ))
}

#[cfg(unix)]
fn endpoint(home: &Path) -> PathBuf {
    home.join("worker.sock")
}

#[test]
fn the_server_takes_the_home_over_from_the_worker_0_20_left_running() {
    let home = tempfile::tempdir().unwrap();
    let worker = Worker::start(home.path());
    let ending = std::thread::spawn(move || {
        let lock = worker.serve_one_client(json!({"stopping": true, "pid": PID}));
        std::thread::sleep(Duration::from_secs(1));
        drop(lock);
    });

    let server = serve(home.path(), &server_executable(), &[]);

    assert_eq!(
        host_identity(home.path()).pid,
        server.child.as_ref().unwrap().id()
    );
    ending.join().unwrap();
}

#[test]
fn a_worker_of_0_20_that_will_not_stop_is_named_with_what_to_do() {
    let home = tempfile::tempdir().unwrap();
    let worker = Worker::start(home.path());
    let refusing = std::thread::spawn(move || worker.serve_one_client(json!({"stopping": false})));
    let log = home.path().join("said.txt");

    let mut server = serve_logging_to(
        home.path(),
        &server_executable(),
        &[],
        std::fs::File::create(&log).unwrap().into(),
    );
    let status = server.child.take().unwrap().wait().unwrap();

    let _lock = refusing.join().unwrap();
    assert_eq!(status.code(), Some(3));
    let said = std::fs::read_to_string(&log).unwrap();
    assert!(
        said.contains(&format!(
            "the background worker of Paneflow 0.20.0 (pid {PID}) still holds {} and did not stop when asked; end that process, then open Paneflow again",
            home.path().display()
        )),
        "{said}"
    );
}
