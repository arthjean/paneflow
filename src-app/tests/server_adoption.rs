#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Command;

fn paneflow(home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_paneflow"))
        .args(args)
        .env(paneflow_home::HOME_ENV, home)
        .env_remove("PANEFLOW_SOCKET_PATH")
        .env_remove("PANEFLOW_SURFACE_ID")
        .output()
        .expect("the paneflow CLI runs")
}

struct StopsTheServer<'a>(&'a Path);

impl Drop for StopsTheServer<'_> {
    fn drop(&mut self) {
        let _ = paneflow(self.0, &["host", "stop", "--force"]);
    }
}

#[test]
fn the_app_starts_one_server_then_adopts_its_worker_endpoint_without_starting_a_process() {
    let home = tempfile::tempdir().expect("a home");
    let controller = Path::new(env!("CARGO_BIN_EXE_paneflow"));
    let _stops = StopsTheServer(home.path());

    let first = paneflow_serve::ensure_worker_running(home.path(), controller)
        .expect("the app starts the server");
    let server = paneflow_host::bootstrap::read_instance_record(home.path())
        .expect("the server wrote its host record");
    let second = paneflow_serve::ensure_worker_running(home.path(), controller)
        .expect("the app adopts the running server");

    assert!(first.started, "no server ran, so the app started one");
    assert!(first.identity.in_server, "{:?}", first.identity);
    assert_eq!(
        first.identity.pid, server.pid,
        "the worker endpoint is the server's, not a worker process of its own"
    );
    assert!(
        !second.started,
        "a running server is adopted, never started again"
    );
    assert_eq!(second.identity.pid, server.pid);
    assert_eq!(second.replaced, None);
}

#[test]
fn serve_run_refuses_to_start_a_worker_beside_a_server_and_names_its_pid() {
    let home = tempfile::tempdir().expect("a home");
    let controller = Path::new(env!("CARGO_BIN_EXE_paneflow"));
    let _stops = StopsTheServer(home.path());
    let adoption = paneflow_serve::ensure_worker_running(home.path(), controller)
        .expect("the app starts the server");

    let run = paneflow(
        home.path(),
        &["serve", "run", "--home", home.path().to_str().unwrap()],
    );

    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(!run.status.success(), "{stderr}");
    assert!(
        stderr.contains(&format!("pid {}", adoption.identity.pid)),
        "the refusal names the server: {stderr}"
    );
}
