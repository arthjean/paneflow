#![cfg(windows)]
#![allow(clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn run(executable: &Path, home: &Path, arguments: &[&str]) -> std::process::Output {
    Command::new(executable)
        .args(arguments)
        .env_remove(paneflow_home::SERVER_ENV)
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
    let controller = scratch.path().join("paneflow.exe");
    let built = Path::new(env!("CARGO_BIN_EXE_paneflow"));
    std::fs::copy(built, &controller).expect("controller copy");
    std::fs::copy(
        built.with_file_name(paneflow_host::bootstrap::SERVER_EXECUTABLE_FILE_NAME),
        scratch
            .path()
            .join(paneflow_host::bootstrap::SERVER_EXECUTABLE_FILE_NAME),
    )
    .expect("the server is built beside the app");

    let replacement = scratch.path().join("replacement.exe");
    std::fs::copy(built, &replacement).expect("replacement copy");
    let started = run(&controller, &home, &["ls"]);
    assert!(
        started.status.success(),
        "server start failed: {}",
        String::from_utf8_lossy(&started.stderr)
    );

    let removable = std::fs::remove_file(&controller);
    let status = run(built, &home, &["server", "status"]);
    if removable.is_ok() {
        std::fs::rename(replacement, &controller).expect("install the replacement controller");
    }
    let stopped = run(&controller, &home, &["server", "stop", "--yes"]);
    assert!(
        status.status.success(),
        "the detached server must still be running"
    );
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
