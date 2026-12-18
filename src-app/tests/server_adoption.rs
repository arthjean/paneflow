#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use paneflow_host::bootstrap::{LEGACY_HOST_EXECUTABLE_FILE_NAME, SERVER_EXECUTABLE_FILE_NAME};
use serde_json::Value;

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
    paneflow_at(Path::new(env!("CARGO_BIN_EXE_paneflow")), home, args)
}

fn paneflow_at(controller: &Path, home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(controller)
        .args(args)
        .env(paneflow_home::HOME_ENV, home)
        .env_remove(paneflow_home::SERVER_ENV)
        .env_remove("PANEFLOW_SOCKET_PATH")
        .env_remove("PANEFLOW_SURFACE_ID")
        .output()
        .expect("the paneflow CLI runs")
}

fn server_pid(home: &Path) -> u64 {
    let status = paneflow(home, &["server", "status"]);
    assert!(status.status.success(), "{status:?}");
    let status: Value = serde_json::from_slice(&status.stdout).expect("server status is JSON");
    status["pid"]
        .as_u64()
        .expect("a running server names its pid")
}

fn refused_with(output: &std::process::Output, names: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(stderr.contains("is retired"), "{stderr}");
    assert!(
        stderr.contains(names),
        "the refusal names `{names}`: {stderr}"
    );
    assert!(output.stdout.is_empty(), "{output:?}");
}

#[test]
fn retired_stop_verbs_fail_point_to_server_stop_and_leave_the_server_running() {
    let temp = isolated_home();
    let home = temp.path();
    let _stops = ServerProcess::adopt(home);
    assert!(paneflow(home, &["ls"]).status.success());
    let pid = server_pid(home);
    let instance = paneflow_host::bootstrap::read_instance_record(home)
        .unwrap()
        .host_instance;

    for args in [
        &["serve", "stop"][..],
        &["serve", "stop", "--drain-ms", "5"],
        &["host", "stop"],
        &["host", "stop", "--force"],
    ] {
        refused_with(&paneflow(home, args), "`paneflow server stop`");
        assert_eq!(server_pid(home), pid, "{args:?} stopped nothing");
        assert_eq!(
            paneflow_host::bootstrap::read_instance_record(home)
                .unwrap()
                .host_instance,
            instance,
            "{args:?} replaced nothing"
        );
        assert!(paneflow(home, &["ls"]).status.success(), "{args:?}");
    }
}

#[test]
fn serve_run_is_retired_points_to_paneflow_server_and_starts_nothing() {
    let temp = isolated_home();
    let home = temp.path();
    let _stops = ServerProcess::adopt(home);
    let home_arg = home.to_str().unwrap();

    refused_with(
        &paneflow(home, &["serve", "run", "--home", home_arg]),
        "`paneflow server`",
    );
    assert!(
        paneflow_host::bootstrap::read_instance_record(home).is_none(),
        "serve run started no server"
    );

    assert!(paneflow(home, &["ls"]).status.success());
    let pid = server_pid(home);
    refused_with(
        &paneflow(home, &["serve", "run", "--home", home_arg]),
        "`paneflow server`",
    );
    assert_eq!(server_pid(home), pid, "serve run left the server alone");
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

struct StopsTheServer<'a>(&'a Path);

impl Drop for StopsTheServer<'_> {
    fn drop(&mut self) {
        let _ = paneflow(self.0, &["server", "stop", "--yes"]);
    }
}

fn answer(output: &std::process::Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("the CLI answers JSON")
}

#[test]
fn the_cli_and_the_app_join_one_paneflow_server_run_from_the_versioned_copy() {
    let temp = isolated_home();
    let home = temp.path();
    let controller = Path::new(env!("CARGO_BIN_EXE_paneflow"));
    let _stops = StopsTheServer(home);

    let started = answer(&paneflow(home, &["host", "start"]));
    assert_eq!(started["started"], true, "{started}");
    let pid = started["identity"]["pid"].as_u64().unwrap();
    let status = answer(&paneflow(home, &["server", "status"]));
    assert_eq!(status["pid"], pid);
    let executable = PathBuf::from(started["executable"].as_str().unwrap());
    assert_eq!(
        executable.file_name().unwrap(),
        format!("paneflow-server{}", std::env::consts::EXE_SUFFIX).as_str()
    );
    assert_eq!(
        executable.parent().unwrap().canonicalize().unwrap(),
        paneflow_home::server_build_dir_in(
            home,
            env!("CARGO_PKG_VERSION"),
            status["build_id"].as_str().unwrap()
        )
        .canonicalize()
        .unwrap()
    );

    let app = paneflow_serve::ensure_worker_running(home, controller)
        .expect("the app adopts the server the CLI started");
    assert!(!app.started);
    assert_eq!(u64::from(app.identity.pid), pid);
    let again = answer(&paneflow(home, &["host", "start"]));
    assert_eq!(again["started"], false);
    assert_eq!(again["identity"]["pid"], pid);
}

#[test]
fn a_compatible_server_running_under_the_old_executable_name_is_joined_and_never_migrated() {
    let temp = isolated_home();
    let home = temp.path();
    let built = Path::new(env!("CARGO_BIN_EXE_paneflow"));
    let _stops = StopsTheServer(home);
    let package = tempfile::tempdir().unwrap();
    let controller = package.path().join(built.file_name().unwrap());
    std::fs::copy(built, &controller).expect("the updated app");
    let old_name = package.path().join(LEGACY_HOST_EXECUTABLE_FILE_NAME);
    std::fs::copy(built.with_file_name(SERVER_EXECUTABLE_FILE_NAME), &old_name)
        .expect("the server is built beside the app");
    let cli = |args: &[&str]| paneflow_at(&controller, home, args);
    let mut server = Command::new(&old_name)
        .arg("--home")
        .arg(home)
        .arg("serve")
        .env_remove(paneflow_home::SERVER_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the old-name server starts");
    let pid = server.id();
    let endpoint = paneflow_home::host_endpoint_path(home);
    let hello = paneflow_host::ClientHello::local("old-name-test");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !matches!(
        paneflow_host::probe(home, &endpoint, &hello),
        paneflow_host::Probe::Running(identity) if identity.pid == pid
    ) {
        assert!(
            Instant::now() < deadline && server.try_wait().unwrap().is_none(),
            "the old-name server never answered on {}",
            endpoint.display()
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    assert!(!package.path().join(SERVER_EXECUTABLE_FILE_NAME).exists());
    let joined = answer(&cli(&["host", "start"]));
    assert_eq!(joined["started"], false, "{joined}");
    assert_eq!(joined["identity"]["pid"], pid);
    assert_eq!(answer(&cli(&["server", "status"]))["pid"], pid);
    let app = paneflow_serve::ensure_worker_running(home, &controller)
        .expect("the app adopts the old-name server");
    assert!(!app.started);
    assert_eq!(app.identity.pid, pid);
    assert!(
        paneflow_host::bootstrap::legacy_host(home).is_none(),
        "a compatible server is never offered the legacy migration"
    );

    let stopped = cli(&["server", "stop", "--yes"]);
    assert!(
        stopped.status.success(),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    while server.try_wait().unwrap().is_none() {
        assert!(
            Instant::now() < deadline,
            "server stop left the old-name server running"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}
