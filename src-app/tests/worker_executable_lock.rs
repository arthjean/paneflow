#![cfg(windows)]
#![allow(clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn run(executable: &Path, home: &Path, arguments: &[&str]) -> std::process::Output {
    Command::new(executable)
        .args(arguments)
        .env(paneflow_home::HOME_ENV, home)
        .output()
        .expect("the Paneflow CLI runs")
}

fn wait_until_removable(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match std::fs::remove_file(path) {
            Ok(()) => return,
            Err(_) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(error) => panic!("the stopped server still locks {}: {error}", path.display()),
        }
    }
}

#[test]
fn the_detached_server_never_locks_the_controller_executable() {
    let scratch = tempfile::tempdir().expect("scratch directory");
    let home = scratch.path().join("home");
    let controller = scratch.path().join("paneflow-controller.exe");
    let stopper = scratch.path().join("paneflow.exe");
    let built = Path::new(env!("CARGO_BIN_EXE_paneflow"));
    std::fs::copy(built, &controller).expect("controller copy");
    std::fs::copy(built, &stopper).expect("stopper copy");
    std::fs::copy(
        built.with_file_name(paneflow_host::bootstrap::HOST_EXECUTABLE_FILE_NAME),
        scratch
            .path()
            .join(paneflow_host::bootstrap::HOST_EXECUTABLE_FILE_NAME),
    )
    .expect("the server is built beside the app");

    let started = run(&controller, &home, &["serve", "start"]);
    assert!(
        started.status.success(),
        "server start failed: {}",
        String::from_utf8_lossy(&started.stderr)
    );

    let removable = std::fs::remove_file(&controller);
    let stopped = run(&stopper, &home, &["host", "stop", "--force"]);
    assert!(
        stopped.status.success(),
        "server stop failed: {}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    if removable.is_err() {
        wait_until_removable(&controller);
    }
    assert!(
        removable.is_ok(),
        "the detached server locked the controller executable: {removable:?}"
    );
}
