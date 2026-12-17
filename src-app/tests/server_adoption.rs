#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Command;

#[path = "support/server.rs"]
mod support;
use support::ServerProcess;

fn isolated_home() -> tempfile::TempDir {
    #[cfg(windows)]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let mut limits = win32job::ExtendedLimitInfo::default();
            limits.limit_kill_on_job_close().limit_breakaway_ok();
            let job = win32job::Job::create_with_limit_info(&limits).unwrap();
            job.assign_current_process().unwrap();
            std::mem::forget(job);
        });
    }
    tempfile::tempdir().expect("a home")
}

fn paneflow(home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_paneflow"))
        .args(args)
        .env(paneflow_home::HOME_ENV, home)
        .env_remove(paneflow_home::SERVER_ENV)
        .env_remove("PANEFLOW_SOCKET_PATH")
        .env_remove("PANEFLOW_SURFACE_ID")
        .output()
        .expect("the paneflow CLI runs")
}

#[test]
fn serve_stop_fails_if_it_cannot_check_the_worker_lock() {
    let home = isolated_home();
    #[cfg(unix)]
    std::fs::write(paneflow_home::serve_dir_in(home.path()), b"not a directory").unwrap();
    #[cfg(windows)]
    std::fs::create_dir_all(paneflow_home::serve_owner_lock_path_in(home.path())).unwrap();
    let output = paneflow(home.path(), &["serve", "stop"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("cannot check the worker lock"),
        "{output:?}"
    );
}

#[test]
fn serve_stop_reports_absence_only_when_the_worker_lock_is_free() {
    let temp = isolated_home();
    let home = temp.path();
    let stop = |expected: bool, state: &str| {
        let output = paneflow(home, &["serve", "stop"]);
        let report: serde_json::Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|_| panic!("unexpected serve stop output: {output:?}"));
        assert_eq!(report["stopped"], expected, "{report}");
        assert_eq!(output.status.success(), expected, "{output:?}");
        assert_eq!(report["state"], state, "{report}");
    };

    let owner = paneflow_host::bootstrap::OwnerLock::acquire_at(
        &paneflow_home::serve_owner_lock_path_in(home),
        std::time::Duration::ZERO,
    )
    .expect("the worker lock is free");
    stop(false, "worker lock held");
    assert!(paneflow_serve::layout_authority::owner_lock_held(home).unwrap());
    drop(owner);
    stop(true, "not running");

    let _stops = ServerProcess::adopt(home);
    assert!(paneflow(home, &["ls"]).status.success());
    stop(false, "in server");
    assert!(paneflow(home, &["server", "status"]).status.success());
}

#[test]
fn server_commands_require_confirmation_before_replacing_or_stopping_the_local_server() {
    let temp = isolated_home();
    let home = temp.path();
    let server = ServerProcess::adopt(home);
    let run = |args: &[&str]| {
        let output = paneflow(home, args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    let instance = || {
        paneflow_host::bootstrap::read_instance_record(home)
            .unwrap()
            .host_instance
    };
    run(&["ls"]);
    let first = instance();
    let other = isolated_home();
    let _stop_other = ServerProcess::adopt(other.path());
    assert!(paneflow(other.path(), &["ls"]).status.success());
    let other_instance = paneflow_host::bootstrap::read_instance_record(other.path())
        .unwrap()
        .host_instance;
    let url = paneflow_home::server_url(&paneflow_home::host_endpoint_path(other.path()));
    for action in ["stop", "restart"] {
        let mismatch = Command::new(env!("CARGO_BIN_EXE_paneflow"))
            .args(["server", action, "--yes"])
            .env(paneflow_home::HOME_ENV, home)
            .env(paneflow_home::SERVER_ENV, &url)
            .output()
            .unwrap();
        assert!(!mismatch.status.success());
        assert!(String::from_utf8_lossy(&mismatch.stderr).contains("PANEFLOW_HOME"));
        let selected = paneflow(home, &["-S", &url, "server", action, "--yes"]);
        assert!(
            !selected.status.success(),
            "{action} accepted another server"
        );
        assert!(
            paneflow(other.path(), &["server", "status"])
                .status
                .success()
        );
        assert_eq!(
            paneflow_host::bootstrap::read_instance_record(other.path())
                .unwrap()
                .host_instance,
            other_instance
        );
        let refused = paneflow(home, &["server", action]);
        assert!(!refused.status.success());
        assert!(String::from_utf8_lossy(&refused.stderr).contains("--yes"));
        run(&["server", "status"]);
        assert_eq!(instance(), first);
    }
    run(&["server", "restart", "--yes"]);
    run(&["server", "status"]);
    assert_ne!(instance(), first);
    server.stop();
    assert!(!paneflow(home, &["server", "status"]).status.success());
}

#[test]
fn the_app_starts_one_server_then_adopts_its_public_endpoint_without_starting_a_process() {
    let home = isolated_home();
    let controller = Path::new(env!("CARGO_BIN_EXE_paneflow"));
    let _stops = ServerProcess::adopt(home.path());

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
    assert_eq!(first.identity.endpoint, server.endpoint);
    assert_eq!(second.identity.endpoint, server.endpoint);
    assert_eq!(second.identity.pid, server.pid);
    assert_eq!(second.replaced, None);
}

#[test]
fn serve_run_refuses_to_start_a_worker_beside_a_server_and_names_its_pid() {
    let home = isolated_home();
    let controller = Path::new(env!("CARGO_BIN_EXE_paneflow"));
    let _stops = ServerProcess::adopt(home.path());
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
