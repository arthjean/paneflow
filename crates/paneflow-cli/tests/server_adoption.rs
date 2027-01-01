#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use paneflow_host::bootstrap::{LEGACY_HOST_EXECUTABLE_FILE_NAME, SERVER_EXECUTABLE_FILE_NAME};
use serde_json::Value;

use crate::support;
use support::{InProcessServer, ServerProcess};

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
    paneflow_at(Path::new(crate::paneflow_executable()), home, args)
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
        let mismatch = Command::new(crate::paneflow_executable())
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
    let controller = Path::new(crate::paneflow_executable());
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
fn an_app_opened_while_the_server_stops_joins_the_next_server() {
    let temp = isolated_home();
    let home = temp.path();
    let _stops = StopsTheServer(home);
    let stopping = InProcessServer::start(home);
    stopping
        .host
        .request_shutdown(true)
        .expect("the server is told to stop");

    let opened = std::thread::scope(|scope| {
        let app = scope.spawn(|| {
            paneflow_serve::ensure_worker_running(home, Path::new(crate::paneflow_executable()))
        });
        std::thread::sleep(Duration::from_secs(1));
        drop(stopping);
        app.join().unwrap()
    })
    .expect("the app gets a server");

    assert!(opened.started, "{opened:?}");
    assert_ne!(opened.identity.pid, std::process::id());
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
    let controller = Path::new(crate::paneflow_executable());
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
    let built = Path::new(crate::paneflow_executable());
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

#[test]
fn an_updated_package_replaces_the_idle_server_once() {
    use paneflow_host::bootstrap::IdleUpdate;

    let temp = isolated_home();
    let home = temp.path();
    unsafe { std::env::set_var(paneflow_home::HOME_ENV, home) };
    let _stops = StopsTheServer(home);
    let built = Path::new(crate::paneflow_executable());
    let package = tempfile::tempdir().unwrap();
    let controller = package.path().join(built.file_name().unwrap());
    std::fs::copy(built, &controller).unwrap();
    std::fs::copy(
        built.with_file_name(SERVER_EXECUTABLE_FILE_NAME),
        package.path().join(SERVER_EXECUTABLE_FILE_NAME),
    )
    .unwrap();
    let update = || {
        paneflow_bootstrap::host::update_idle(home, &controller, "update-test", &|_| {}).unwrap()
    };

    let first = paneflow_bootstrap::host::ensure(home, &controller, "update-test").unwrap();
    assert!(first.started);
    assert!(matches!(update(), IdleUpdate::Current));

    let started_at = Duration::from_millis(first.identity.started_at_ms);
    while std::time::UNIX_EPOCH.elapsed().unwrap() < started_at + Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let added = format!("paneflow-net-tailscale{}", std::env::consts::EXE_SUFFIX);
    std::fs::copy(built, package.path().join(added)).unwrap();
    let IdleUpdate::Replaced(second) = update() else {
        panic!("the idle server was not replaced");
    };
    assert_ne!(second.executable, first.executable);
    assert_eq!(server_pid(home), u64::from(second.identity.pid));
    assert_ne!(second.identity.pid, first.identity.pid);
    assert!(matches!(update(), IdleUpdate::Current));
}

struct ServerHeldWhileStopping {
    home: PathBuf,
    server: Option<InProcessServer>,
    pipe_in_use: Option<Box<dyn std::any::Any>>,
}

impl ServerHeldWhileStopping {
    fn start(home: &Path) -> Self {
        let server = InProcessServer::start(home);
        server
            .host
            .genuine_callers()
            .vouch_for_executable(Path::new(crate::paneflow_executable()))
            .expect("the CLI belongs to this installation");
        Self {
            home: home.to_path_buf(),
            server: Some(server),
            pipe_in_use: None,
        }
    }

    fn connect(&self) -> Result<paneflow_host::HostClient, paneflow_host::HostClientError> {
        paneflow_host::HostClient::connect(
            &paneflow_home::host_endpoint_path(&self.home),
            &paneflow_host::ClientHello::local("held-server-test"),
        )
    }

    fn no_server_answers(&self) -> bool {
        self.connect()
            .is_err_and(|error| error.is_endpoint_absent())
    }

    fn await_told_to_stop(&self) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !self.no_server_answers() {
            assert!(
                Instant::now() < deadline,
                "the held server still answers on its endpoint"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn stop_and_hold(&self) {
        self.connect()
            .expect("the server answers")
            .call(
                "host.shutdown",
                serde_json::json!({"force": true, "save": true}),
            )
            .expect("the server accepts its shutdown");
        self.await_told_to_stop();
    }

    #[cfg(windows)]
    fn keep_a_client_on_the_pipe(&mut self) {
        let endpoint = paneflow_home::host_endpoint_path(&self.home);
        let mut listener = paneflow_host::server::bind_owner_only(&endpoint, "held-pipe-test")
            .expect("the retired pipe name is free");
        let client = std::fs::File::open(&endpoint).expect("a client joins the pipe");
        let accepted = listener.next().expect("the pipe accepts its client");
        drop(listener);
        self.pipe_in_use = Some(Box::new((client, accepted)));
    }

    fn finish_stopping(&mut self) {
        drop(self.pipe_in_use.take());
        drop(self.server.take());
    }
}

const LONGER_THAN_A_NEW_SERVER_WAITS_FOR_THE_HOME: Duration = Duration::from_secs(3);

pub(crate) struct RunningCli(Option<std::process::Child>);

impl RunningCli {
    pub(crate) fn start(home: &Path, args: &[&str]) -> Self {
        Self::spawn(
            Command::new(crate::paneflow_executable())
                .args(args)
                .env(paneflow_home::HOME_ENV, home),
        )
    }

    fn spawn(command: &mut Command) -> Self {
        let child = command
            .env_remove(paneflow_home::SERVER_ENV)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the paneflow CLI starts");
        Self(Some(child))
    }

    pub(crate) fn run_for(&mut self, hold: Duration) {
        let release = Instant::now() + hold;
        let child = self.0.as_mut().expect("the paneflow CLI was started");
        while Instant::now() < release && child.try_wait().unwrap().is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub(crate) fn finish(mut self) -> std::process::Output {
        self.0
            .take()
            .expect("the paneflow CLI was started")
            .wait_with_output()
            .expect("the paneflow CLI finishes")
    }
}

impl Drop for RunningCli {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn paneflow_run_while_held(
    held: &mut ServerHeldWhileStopping,
    hold: Duration,
    args: &[&str],
) -> std::process::Output {
    let mut command = RunningCli::start(&held.home, args);
    if held.pipe_in_use.is_none() {
        held.await_told_to_stop();
    }
    command.run_for(hold);
    held.finish_stopping();
    command.finish()
}

const LONGER_THAN_A_FIRST_UNANSWERED_PROBE: Duration = Duration::from_secs(5);

pub(crate) struct Suspended(u32);

impl Suspended {
    pub(crate) fn process(pid: u64) -> Self {
        let pid = u32::try_from(pid).unwrap();
        set_suspended(pid, true);
        Self(pid)
    }
}

impl Drop for Suspended {
    fn drop(&mut self) {
        set_suspended(self.0, false);
    }
}

#[cfg(windows)]
fn set_suspended(pid: u32, suspended: bool) {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SUSPEND_RESUME};
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtSuspendProcess(process: HANDLE) -> i32;
        fn NtResumeProcess(process: HANDLE) -> i32;
    }
    let status = unsafe {
        let process = OpenProcess(PROCESS_SUSPEND_RESUME, 0, pid);
        assert!(!process.is_null(), "cannot open process {pid}");
        let status = if suspended {
            NtSuspendProcess(process)
        } else {
            NtResumeProcess(process)
        };
        CloseHandle(process);
        status
    };
    assert_eq!(status, 0, "cannot suspend or resume process {pid}");
}

#[cfg(unix)]
fn set_suspended(pid: u32, suspended: bool) {
    let signal = if suspended {
        libc::SIGSTOP
    } else {
        libc::SIGCONT
    };
    let sent = unsafe { libc::kill(libc::pid_t::try_from(pid).unwrap(), signal) };
    assert_eq!(sent, 0, "cannot suspend or resume process {pid}");
}

#[test]
fn a_restart_asks_a_stalled_server_to_stop_once_it_answers_again() {
    let temp = isolated_home();
    let home = temp.path();
    let _stops = StopsTheServer(home);
    let started = answer(&paneflow(home, &["host", "start"]));
    let stalled = started["identity"]["pid"].as_u64().unwrap();

    let suspended = Suspended::process(stalled);
    let mut restart = RunningCli::start(home, &["server", "restart", "--yes"]);
    restart.run_for(LONGER_THAN_A_FIRST_UNANSWERED_PROBE);
    drop(suspended);
    let restarted = restart.finish();

    assert!(
        restarted.status.success(),
        "{}",
        String::from_utf8_lossy(&restarted.stderr)
    );
    assert_ne!(server_pid(home), stalled);
}

#[cfg(debug_assertions)]
#[test]
fn a_server_never_asked_to_stop_is_kept_and_nobody_is_told_to_end_it() {
    let temp = isolated_home();
    let home = temp.path();
    let _stops = StopsTheServer(home);
    let started = answer(&paneflow(home, &["host", "start"]));
    let stalled = started["identity"]["pid"].as_u64().unwrap();

    let suspended = Suspended::process(stalled);
    let refused = RunningCli::spawn(
        Command::new(crate::paneflow_executable())
            .args(["server", "restart", "--yes"])
            .env(paneflow_home::HOME_ENV, home)
            .env("PANEFLOW_TEST_REPLACEMENT_WAIT_MS", "2000"),
    )
    .finish();
    drop(suspended);

    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    for expected in [
        format!("process {stalled}"),
        home.display().to_string(),
        "did not ask it to stop".to_string(),
        "try again".to_string(),
    ] {
        assert!(stderr.contains(&expected), "missing {expected}: {stderr}");
    }
    assert!(!stderr.contains("end it"), "{stderr}");
    assert_eq!(server_pid(home), stalled);
}

struct ServerStillRestoring {
    restored: std::sync::mpsc::Sender<()>,
    serving: std::thread::JoinHandle<std::io::Result<()>>,
}

impl ServerStillRestoring {
    fn start(home: &Path) -> Self {
        let endpoint = paneflow_home::host_endpoint_path(home);
        let host = paneflow_host::SessionHost::open(home, &endpoint, Default::default())
            .expect("the restoring server opens its home");
        host.genuine_callers()
            .vouch_for_executable(Path::new(crate::paneflow_executable()))
            .expect("the CLI belongs to this installation");
        let (restored, released) = std::sync::mpsc::channel();
        let (bound, listening) = std::sync::mpsc::channel();
        let serving = std::thread::spawn(move || {
            let served = paneflow_host::serve(
                std::sync::Arc::clone(&host),
                &endpoint,
                Default::default(),
                || {
                    let _ = bound.send(());
                    let _ = released.recv();
                    Ok(())
                },
            );
            host.retire();
            served
        });
        listening
            .recv()
            .expect("the restoring server holds its endpoint");
        Self { restored, serving }
    }
}

#[test]
fn a_restart_during_a_session_restore_stops_the_server_once_it_is_restored() {
    let temp = isolated_home();
    let home = temp.path();
    let _stops = StopsTheServer(home);
    let restoring = ServerStillRestoring::start(home);

    let mut restart = RunningCli::start(home, &["server", "restart", "--yes"]);
    restart.run_for(LONGER_THAN_A_FIRST_UNANSWERED_PROBE);
    restoring.restored.send(()).unwrap();
    let restarted = restart.finish();

    assert!(
        restarted.status.success(),
        "{}",
        String::from_utf8_lossy(&restarted.stderr)
    );
    restoring.serving.join().unwrap().unwrap();
    assert_ne!(server_pid(home), u64::from(std::process::id()));
}

#[test]
fn status_says_a_server_still_restoring_has_not_answered_yet() {
    let temp = isolated_home();
    let home = temp.path();
    let _stops = StopsTheServer(home);
    let restoring = ServerStillRestoring::start(home);

    let reports = ["host", "serve"].map(|part| RunningCli::start(home, &[part, "status"]));
    for report in reports.map(|status| answer(&status.finish())) {
        assert_eq!(report["state"], "unanswered", "{report}");
        let fields: Vec<_> = report.as_object().unwrap().keys().collect();
        assert_eq!(fields, ["state", "home", "endpoint", "message"], "{report}");
        let message = report["message"].as_str().unwrap();
        assert!(message.contains("has not answered yet"), "{report}");
    }
    restoring.restored.send(()).unwrap();
}

#[cfg(debug_assertions)]
#[test]
fn a_start_queued_behind_another_one_does_not_wait_a_second_full_limit() {
    const LIMIT: Duration = Duration::from_secs(8);
    const PAST_THE_LIMIT: Duration = Duration::from_secs(12);
    const SHORTER_THAN_ANOTHER_LIMIT: Duration = Duration::from_secs(5);
    let temp = isolated_home();
    let home = temp.path();
    let _stops = StopsTheServer(home);
    let silent = ServerStillRestoring::start(home);
    let other_start = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(
            paneflow_home::host_dir_in(home)
                .join(paneflow_host::bootstrap::BOOTSTRAP_LOCK_FILE_NAME),
        )
        .unwrap();
    other_start.lock().unwrap();

    let mut queued = RunningCli::spawn(
        Command::new(crate::paneflow_executable())
            .args(["host", "start"])
            .env(paneflow_home::HOME_ENV, home)
            .env(
                "PANEFLOW_TEST_REPLACEMENT_WAIT_MS",
                LIMIT.as_millis().to_string(),
            ),
    );
    queued.run_for(PAST_THE_LIMIT);
    drop(other_start);
    queued.run_for(SHORTER_THAN_ANOTHER_LIMIT);
    silent.restored.send(()).unwrap();
    let refused = queued.finish();

    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert!(stderr.contains("did not answer"), "{stderr}");
}

#[cfg(debug_assertions)]
#[test]
fn a_start_queued_behind_a_long_restart_still_gets_its_server() {
    const LONGER_THAN_A_START: Duration = Duration::from_secs(20);
    let temp = isolated_home();
    let home = temp.path();
    let _stops = StopsTheServer(home);
    let host_dir = paneflow_home::host_dir_in(home);
    std::fs::create_dir_all(&host_dir).unwrap();
    let long_restart = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(host_dir.join(paneflow_host::bootstrap::BOOTSTRAP_LOCK_FILE_NAME))
        .unwrap();
    long_restart.lock().unwrap();

    let mut queued = RunningCli::spawn(
        Command::new(crate::paneflow_executable())
            .args(["host", "start"])
            .env(paneflow_home::HOME_ENV, home)
            .env("PANEFLOW_TEST_REPLACEMENT_WAIT_MS", "1000"),
    );
    queued.run_for(LONGER_THAN_A_START);
    drop(long_restart);
    let started = answer(&queued.finish());

    assert_eq!(started["started"], true, "{started}");
}

#[test]
fn a_stop_succeeds_while_a_client_stays_connected_to_the_stopping_server() {
    let temp = isolated_home();
    let home = temp.path();
    let _stops = StopsTheServer(home);
    answer(&paneflow(home, &["host", "start"]));
    let server = paneflow_host::bootstrap::read_instance_record(home).expect("a server runs");
    let process = paneflow_host::process::ProcessIdentity::capture(server.pid);
    assert_eq!(
        process.verify(),
        paneflow_host::process::ProcessVerdict::Live
    );
    let client = paneflow_host::HostClient::connect(
        &paneflow_home::host_endpoint_path(home),
        &paneflow_host::ClientHello::local("lasting-client"),
    )
    .expect("a client joins the server");

    let stopped = paneflow(home, &["server", "stop", "--yes"]);

    drop(client);
    assert!(
        stopped.status.success(),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    while process.verify() != paneflow_host::process::ProcessVerdict::Gone {
        assert!(Instant::now() < deadline, "the stopped server still runs");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_stop_typed_in_a_pane_ends_the_server() {
    let temp = isolated_home();
    let home = temp.path();
    let _stops = StopsTheServer(home);
    answer(&paneflow(home, &["host", "start"]));
    let server = paneflow_host::bootstrap::read_instance_record(home).expect("a server runs");
    let process = paneflow_host::process::ProcessIdentity::capture(server.pid);
    let mut client = paneflow_host::HostClient::connect(
        &paneflow_home::host_endpoint_path(home),
        &paneflow_host::ClientHello::local("pane-reader"),
    )
    .expect("a client joins the server");
    let pane = client
        .create(&paneflow_host::CreateSession {
            workspace: Some(paneflow_config::schema::WorkspaceId::new()),
            shell: Some(crate::paneflow_executable().to_string()),
            args: ["server", "stop", "--yes"].map(String::from).to_vec(),
            cwd: Some(home.display().to_string()),
            cols: Some(160),
            rows: Some(24),
            ..Default::default()
        })
        .expect("the pane starts")
        .manifest
        .session;

    let deadline = Instant::now() + Duration::from_secs(60);
    let mut shown = String::new();
    while process.verify() != paneflow_host::process::ProcessVerdict::Gone {
        if let Ok(text) = client.call("session.text", serde_json::json!({"session": pane})) {
            shown = text["text"].as_str().unwrap_or_default().trim().to_string();
        }
        assert!(
            Instant::now() < deadline,
            "the server still runs, and the pane shows: {shown}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_stop_ends_only_once_the_server_has_released_its_home() {
    let temp = isolated_home();
    let home = temp.path();
    let mut held = ServerHeldWhileStopping::start(home);
    let mut stop = RunningCli::start(home, &["server", "stop", "--yes"]);
    held.await_told_to_stop();
    stop.run_for(LONGER_THAN_A_NEW_SERVER_WAITS_FOR_THE_HOME);
    let waited = stop.0.as_mut().unwrap().try_wait().unwrap().is_none();
    held.finish_stopping();
    let stopped = stop.finish();
    let stderr = String::from_utf8_lossy(&stopped.stderr);

    assert!(
        waited,
        "the command ended while the server held its home: {stderr}"
    );
    assert!(stopped.status.success(), "{stderr}");
    assert!(
        stderr.contains("waiting for the Paneflow server"),
        "{stderr}"
    );
}

#[test]
fn a_restart_waits_for_the_previous_server_to_finish_stopping() {
    let temp = isolated_home();
    let home = temp.path();
    let mut previous = ServerHeldWhileStopping::start(home);
    let _stops = StopsTheServer(home);

    let restarted = paneflow_run_while_held(
        &mut previous,
        LONGER_THAN_A_NEW_SERVER_WAITS_FOR_THE_HOME,
        &["server", "restart", "--yes"],
    );

    assert!(
        restarted.status.success(),
        "{}",
        String::from_utf8_lossy(&restarted.stderr)
    );
    assert!(
        String::from_utf8_lossy(&restarted.stderr).contains("waiting for the Paneflow server"),
        "{restarted:?}"
    );
    assert_ne!(server_pid(home), u64::from(std::process::id()));
}

#[test]
fn a_start_after_a_quit_waits_for_the_previous_server_to_finish_stopping() {
    let temp = isolated_home();
    let home = temp.path();
    answer(&paneflow(home, &["host", "start"]));
    assert!(
        paneflow(home, &["server", "stop", "--yes"])
            .status
            .success()
    );
    let mut previous = ServerHeldWhileStopping::start(home);
    let _stops = StopsTheServer(home);
    previous.stop_and_hold();

    let started = answer(&paneflow_run_while_held(
        &mut previous,
        LONGER_THAN_A_NEW_SERVER_WAITS_FOR_THE_HOME,
        &["host", "start"],
    ));

    assert_eq!(started["started"], true, "{started}");
    assert_eq!(started["identity"]["pid"], server_pid(home));
    assert_ne!(server_pid(home), u64::from(std::process::id()));
}

#[cfg(windows)]
#[test]
fn a_start_waits_for_a_stopping_server_whose_pipe_still_has_a_client() {
    let temp = isolated_home();
    let home = temp.path();
    let mut previous = ServerHeldWhileStopping::start(home);
    let _stops = StopsTheServer(home);
    previous.stop_and_hold();
    previous.keep_a_client_on_the_pipe();

    let started = answer(&paneflow_run_while_held(
        &mut previous,
        paneflow_host::bootstrap::PROBE_PATIENCE + LONGER_THAN_A_NEW_SERVER_WAITS_FOR_THE_HOME,
        &["host", "start"],
    ));

    assert_eq!(started["started"], true, "{started}");
    assert_eq!(started["identity"]["pid"], server_pid(home));
}

#[cfg(debug_assertions)]
#[test]
fn a_previous_server_that_never_finishes_is_named_left_alone_and_replaced_on_a_later_try() {
    let temp = isolated_home();
    let home = temp.path();
    let mut previous = ServerHeldWhileStopping::start(home);
    let _stops = StopsTheServer(home);
    let limited = |args: &[&str]| {
        Command::new(crate::paneflow_executable())
            .args(args)
            .env(paneflow_home::HOME_ENV, home)
            .env("PANEFLOW_TEST_REPLACEMENT_WAIT_MS", "1000")
            .env_remove(paneflow_home::SERVER_ENV)
            .output()
            .expect("the paneflow CLI runs")
    };

    for args in [&["server", "restart", "--yes"][..], &["host", "start"]] {
        let refused = limited(args);
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert_eq!(refused.status.code(), Some(1), "{args:?}: {refused:?}");
        for expected in [
            format!("process {}", std::process::id()),
            home.display().to_string(),
            "try again".to_string(),
        ] {
            assert!(
                stderr.contains(&expected),
                "{args:?} hides {expected}: {stderr}"
            );
        }
        assert!(
            previous.no_server_answers(),
            "{args:?} started a second server beside the previous one"
        );
    }

    previous.finish_stopping();
    let restarted = limited(&["server", "restart", "--yes"]);
    assert!(
        restarted.status.success(),
        "{}",
        String::from_utf8_lossy(&restarted.stderr)
    );
    assert_ne!(server_pid(home), u64::from(std::process::id()));
}
