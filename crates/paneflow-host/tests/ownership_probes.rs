#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::child;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use paneflow_host::protocol::ClientHello;
use paneflow_host::{
    CreateSession, HostClient, HostLifetime, ProcessIdentity, SessionLifecycle,
    SessionReconnection, SessionSummary, bootstrap,
};
use paneflow_wire::client::{Control, Opened};
use serde_json::json;

const OUTCOME_DEADLINE: Duration = Duration::from_secs(60);

fn host_executable() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_paneflow-server"))
}

fn fixture_executable() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_paneflow-session-fixture"))
}

#[cfg(windows)]
fn allow_breakaway_like_the_desktop_does() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectExtendedLimitInformation, SetInformationJobObject,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        assert!(!job.is_null(), "the test needs its own Job Object");
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        let set = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        assert!(set != 0, "job limits apply");
        let assigned = unsafe { AssignProcessToJobObject(job, GetCurrentProcess()) };
        assert!(assigned != 0, "the test process joins its breakaway-ok job");
    });
}

#[cfg(not(windows))]
fn allow_breakaway_like_the_desktop_does() {}

fn fixture_request(args: &[&str]) -> CreateSession {
    CreateSession {
        shell: Some(fixture_executable().display().to_string()),
        args: args.iter().map(|arg| arg.to_string()).collect(),
        cwd: Some(std::env::temp_dir().display().to_string()),
        cols: Some(100),
        rows: Some(30),
        ..CreateSession::default()
    }
}

fn wait_until(deadline: Duration, mut check: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + deadline;
    while Instant::now() < until {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    false
}

fn exits_without_a_pause_in_its_output(
    client: &mut HostClient,
    session: &paneflow_host::SessionId,
    longest_pause: Duration,
) -> SessionLifecycle {
    let mut shown = 0;
    loop {
        let mut lifecycle = None;
        let mut grown = shown;
        let moved = wait_until(longest_pause, || {
            lifecycle = client
                .inspect(session)
                .ok()
                .map(|summary| summary.manifest.lifecycle);
            if matches!(lifecycle, Some(SessionLifecycle::Exited { .. })) {
                return true;
            }
            grown = client.text(session).map_or(shown, |text| text.text.len());
            grown > shown
        });
        assert!(
            moved,
            "the program stalled after {shown} characters: {lifecycle:?}"
        );
        if let Some(exited @ SessionLifecycle::Exited { .. }) = lifecycle {
            return exited;
        }
        shown = grown;
    }
}

struct DetachedHost {
    _home: tempfile::TempDir,
    endpoint: PathBuf,
    hello: ClientHello,
    process: ProcessIdentity,
    served: Option<std::process::Child>,
}

impl DetachedHost {
    fn start(name: &str) -> Self {
        Self::start_with_config(name, "{}")
    }

    fn start_with_config(name: &str, config: &str) -> Self {
        allow_breakaway_like_the_desktop_does();
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("paneflow.json"), config).unwrap();
        let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
        let adoption = bootstrap::ensure_host_running_for(
            home.path(),
            &host_executable(),
            name,
            HostLifetime::EndsWithCaller,
        )
        .expect("a detached host starts from the sibling executable");
        Self {
            _home: home,
            endpoint,
            hello: ClientHello::local(name),
            process: ProcessIdentity::capture(adoption.identity.pid),
            served: None,
        }
    }

    fn serve_with_environment(name: &str, config: &str, environment: &[(&str, String)]) -> Self {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("paneflow.json"), config).unwrap();
        let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
        let child = std::process::Command::new(host_executable())
            .arg("--home")
            .arg(home.path())
            .arg("serve")
            .arg("--exit-with")
            .arg(std::process::id().to_string())
            .envs(environment.iter().map(|(key, value)| (key, value)))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("the host executable starts");
        let host = Self {
            _home: home,
            endpoint,
            hello: ClientHello::local(name),
            process: ProcessIdentity::capture(child.id()),
            served: Some(child),
        };
        assert!(
            wait_until(Duration::from_secs(30), || HostClient::connect(
                &host.endpoint,
                &host.hello
            )
            .is_ok()),
            "the served host answers"
        );
        host
    }

    fn client(&self) -> HostClient {
        HostClient::connect(&self.endpoint, &self.hello).unwrap()
    }
}

impl Drop for DetachedHost {
    fn drop(&mut self) {
        if let Ok(mut client) = HostClient::connect(&self.endpoint, &self.hello) {
            for row in client.list(None).unwrap_or_default() {
                if row.live {
                    let _ = client.stop(&row.session, None);
                }
            }
            let _ = client.call("host.shutdown", json!({"force": true}));
        }
        if let Some(mut child) = self.served.take() {
            let exited = wait_until(Duration::from_secs(10), || {
                child.try_wait().is_ok_and(|status| status.is_some())
            });
            if !exited {
                terminate_process_tree(self.process.pid);
                let _ = child.wait();
            }
            return;
        }
        if wait_until(Duration::from_secs(10), || !self.process.is_provably_live()) {
            return;
        }
        terminate_process_tree(self.process.pid);
        wait_until(Duration::from_secs(5), || !self.process.is_provably_live());
    }
}

#[cfg(windows)]
fn terminate_process_tree(pid: u32) {
    let _ = paneflow_host::process::terminate_windows_process_tree(
        pid,
        Instant::now() + Duration::from_secs(5),
    );
}

#[cfg(unix)]
fn terminate_process_tree(pid: u32) {
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
}

#[cfg(windows)]
fn die_like_a_timed_out_test() -> ! {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    unsafe {
        TerminateProcess(GetCurrentProcess(), 1);
    }
    std::process::abort();
}

#[cfg(unix)]
fn die_like_a_timed_out_test() -> ! {
    unsafe {
        libc::kill(libc::getpid(), libc::SIGKILL);
    }
    std::process::abort();
}

fn start_host_with_a_live_fixture(name: &str) -> (DetachedHost, [ProcessIdentity; 2]) {
    let host = DetachedHost::start(name);
    let fixture = host
        .client()
        .create(&fixture_request(&["idle"]))
        .unwrap()
        .manifest
        .process
        .expect("the fixture session records its process");
    let processes = [host.process, fixture];
    (host, processes)
}

fn all_ended(processes: &[ProcessIdentity]) -> bool {
    wait_until(Duration::from_secs(30), || {
        processes.iter().all(|process| !process.is_provably_live())
    })
}

fn terminate_leftovers(processes: &[ProcessIdentity]) {
    for process in processes
        .iter()
        .filter(|process| process.is_provably_live())
    {
        terminate_process_tree(process.pid);
    }
}

const TIMED_OUT_OWNER_PROBE: &str = "PANEFLOW_TIMED_OUT_OWNER_PROBE";

#[test]
#[ignore = "helper subprocess for the timed-out owner test"]
fn timed_out_owner_probe() {
    let Some(out) = std::env::var_os(TIMED_OUT_OWNER_PROBE) else {
        return;
    };
    let (_host, processes) = start_host_with_a_live_fixture("timed-out-owner");
    std::fs::write(out, serde_json::to_vec(&processes).unwrap()).unwrap();
    die_like_a_timed_out_test();
}

#[test]
fn a_test_process_killed_without_unwinding_takes_its_host_and_sessions_down() {
    let scratch = tempfile::tempdir().unwrap();
    let out = scratch.path().join("processes.json");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            child::name(timed_out_owner_probe),
            "--exact",
            "--ignored",
            "--test-threads=1",
        ])
        .env(TIMED_OUT_OWNER_PROBE, &out)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(!status.success(), "the probe dies before it can pass");
    let processes: Vec<ProcessIdentity> =
        serde_json::from_slice(&std::fs::read(&out).expect("the probe recorded its processes"))
            .unwrap();
    let ended = all_ended(&processes);
    terminate_leftovers(&processes);
    assert!(
        ended,
        "a host started by a killed test process ends with it: {processes:?}"
    );
}

const SPAWN_DELAY_ENV: &str = "PANEFLOW_TEST_SPAWN_DELAY_MS";
const RESPONSE_BUDGET_ENV: &str = "PANEFLOW_TEST_LAUNCH_RESPONSE_BUDGET_MS";
const STOP_BUDGET_ENV: &str = "PANEFLOW_TEST_STOP_ACTION_BUDGET_MS";
const FINAL_DRAIN_BUDGET_ENV: &str = "PANEFLOW_TEST_FINAL_DRAIN_BUDGET_MS";
const SHORT_RESPONSE_BUDGET: Duration = Duration::from_millis(300);
const PAST_THE_BUDGET: Duration = Duration::from_millis(200);
const SLOW_SPAWN: Duration = Duration::from_millis(2500);

fn short_response_budget() -> [(&'static str, String); 1] {
    [(
        RESPONSE_BUDGET_ENV,
        SHORT_RESPONSE_BUDGET.as_millis().to_string(),
    )]
}

fn slow_spawn_ms() -> String {
    SLOW_SPAWN.as_millis().to_string()
}

#[test]
fn h02_a_requester_that_disconnects_mid_create_leaves_the_host_owning_the_child() {
    let host =
        DetachedHost::serve_with_environment("ownership-probe", "{}", &short_response_budget());
    let session = paneflow_host::SessionId::new();
    let mut client = host.client();
    let requested = Instant::now();
    {
        let mut hello = paneflow_wire::client::hello(1, 1, None);
        hello["client"]["name"] = serde_json::json!("ownership-probe");
        let Opened::Welcome(mut control) =
            Control::open(&host.endpoint, &hello, Duration::from_secs(10)).unwrap()
        else {
            panic!("the host refused the requester");
        };
        let mut request = fixture_request(&["idle"]);
        request.session = Some(session.clone());
        request.env.insert(SPAWN_DELAY_ENV.into(), slow_spawn_ms());
        control
            .send_request("session.create", serde_json::to_value(&request).unwrap())
            .unwrap();
        assert!(wait_until(Duration::from_secs(5), || client
            .inspect(&session)
            .is_ok_and(|summary| summary.pending_launch)));
        control.into_socket().drop_without_close();
    }
    assert!(wait_until(Duration::from_secs(5), || client
        .inspect(&session)
        .is_ok_and(|summary| summary.pending_launch)));
    let mut duplicate = fixture_request(&["idle"]);
    duplicate.session = Some(session.clone());
    assert!(
        client.create(&duplicate).is_err(),
        "pending spawn excludes a second launch"
    );
    std::thread::sleep(
        (requested + SHORT_RESPONSE_BUDGET + PAST_THE_BUDGET)
            .saturating_duration_since(Instant::now()),
    );
    assert!(
        client.inspect(&session).unwrap().pending_launch,
        "host startup deadline retains the registered launch after requester loss"
    );
    let owned = wait_until(Duration::from_secs(20), || {
        client
            .inspect(&session)
            .is_ok_and(|summary| summary.live && summary.owned)
    });
    assert!(
        owned,
        "the launch stays registered and completes although its requester vanished: {:?}",
        client.inspect(&session)
    );
    let summary: SessionSummary = client.inspect(&session).unwrap();
    let process = summary
        .manifest
        .process
        .expect("the child identity is recorded");
    assert!(process.is_provably_live());
    assert_eq!(
        summary.reconnection(&client.identity().host_instance),
        SessionReconnection::Live
    );
    let stopped = client.stop(&session, None).unwrap();
    assert!(matches!(
        stopped.manifest.lifecycle,
        SessionLifecycle::Exited { .. }
    ));
    assert!(!process.is_provably_live());
}

#[test]
fn descendants_remain_recoverable_after_the_parent_exits() {
    let host = DetachedHost::start("orphan-recovery");
    let mut client = host.client();
    let tree = client
        .create(&fixture_request(&["descendants-orphan", "2", "200"]))
        .unwrap();
    let pids = wait_for_descendant_pids(&mut client, &tree.manifest.session);
    assert_eq!(pids.len(), 2);
    assert!(wait_until(Duration::from_secs(10), || !tree
        .manifest
        .process
        .unwrap()
        .is_provably_live()));
    let stopped = client
        .stop(&tree.manifest.session, Some(tree.manifest.generation))
        .unwrap();
    assert!(
        !stopped.owns_process(),
        "retry settles retained descendant ownership: {stopped:?}"
    );
    assert!(wait_until(Duration::from_secs(5), || pids
        .iter()
        .all(|pid| !pid_is_alive(*pid))));
}

#[test]
fn the_fixture_modes_are_driven_through_the_real_host_ipc() {
    let unhurried = [
        (FINAL_DRAIN_BUDGET_ENV, "3600000".to_string()),
        (STOP_BUDGET_ENV, "60000".to_string()),
    ];
    let host = DetachedHost::serve_with_environment("fixture-modes", "{}", &unhurried);
    let mut client = host.client();

    let echo = client.create(&fixture_request(&["echo"])).unwrap();
    client
        .input(
            &echo.manifest.session,
            echo.manifest.generation,
            b"round trip\r\n",
        )
        .unwrap();
    assert!(wait_until(OUTCOME_DEADLINE, || {
        client
            .call("session.text", json!({"session": echo.manifest.session}))
            .is_ok_and(|text| {
                text["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("round trip"))
            })
    }));

    let split = client
        .create(&fixture_request(&["split-sequences"]))
        .unwrap();
    assert!(wait_until(OUTCOME_DEADLINE, || {
        client
            .call("session.text", json!({"session": split.manifest.session}))
            .is_ok_and(|text| {
                text["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("red plain é done"))
            })
    }));

    let delayed = client
        .create(&fixture_request(&["delayed-exit", "50", "7"]))
        .unwrap();
    assert!(wait_until(OUTCOME_DEADLINE, || {
        client
            .inspect(&delayed.manifest.session)
            .is_ok_and(|summary| {
                matches!(
                    summary.manifest.lifecycle,
                    SessionLifecycle::Exited { code: 7, .. }
                )
            })
    }));

    let blocked = client.create(&fixture_request(&["blocked-stdin"])).unwrap();
    let blocked_process = blocked.manifest.process.unwrap();
    let stopped = client.stop(&blocked.manifest.session, None).unwrap();
    assert!(matches!(
        stopped.manifest.lifecycle,
        SessionLifecycle::Exited { .. }
    ));
    assert!(!blocked_process.is_provably_live());

    let tree = client
        .create(&fixture_request(&["descendants", "2", "60000"]))
        .unwrap();
    let pids = wait_for_descendant_pids(&mut client, &tree.manifest.session);
    assert_eq!(pids.len(), 2, "the fixture announces its descendants");
    let stopped = client.stop(&tree.manifest.session, None).unwrap();
    assert!(
        !stopped.owns_process(),
        "the stop confirms the whole tree, never a group signal alone: {stopped:?}"
    );
    assert!(wait_until(OUTCOME_DEADLINE, || {
        pids.iter().all(|pid| !pid_is_alive(*pid))
    }));

    let flood = client
        .create(&fixture_request(&["flood", "262144", "--batched"]))
        .unwrap();
    let ended =
        exits_without_a_pause_in_its_output(&mut client, &flood.manifest.session, OUTCOME_DEADLINE);
    assert!(
        matches!(ended, SessionLifecycle::Exited { code: 0, .. }),
        "{ended:?}"
    );
    let mut final_text = None;
    wait_until(OUTCOME_DEADLINE, || {
        final_text = client
            .text(&flood.manifest.session)
            .ok()
            .filter(|text| !text.live);
        final_text.is_some()
    });
    let final_text = final_text.expect("the ended session gives its final text");
    assert!(
        final_text.text.len() > 64 * 1024,
        "the retained final text spans several control frames: {} bytes",
        final_text.text.len()
    );
    assert!(
        final_text.text.ends_with("fixture flood done\n")
            || final_text.text.ends_with("fixture flood done")
    );
    assert!(final_text.available && final_text.complete && !final_text.live);
    let single_frame = client
        .call("session.text", json!({"session": flood.manifest.session}))
        .unwrap();
    assert!(single_frame["next_offset"].as_u64().is_some());
    assert_eq!(
        single_frame["total_bytes"].as_u64(),
        Some(final_text.text.len() as u64)
    );
    assert!(client.inspect(&flood.manifest.session).is_ok());

    for session in [echo.manifest.session, split.manifest.session] {
        let _ = client.stop(&session, None);
    }
}

fn wait_for_descendant_pids(
    client: &mut HostClient,
    session: &paneflow_host::SessionId,
) -> Vec<u32> {
    let mut pids = Vec::new();
    wait_until(OUTCOME_DEADLINE, || {
        let Ok(text) = client.call("session.text", json!({"session": session})) else {
            return false;
        };
        let Some(line) = text["text"].as_str().and_then(|text| {
            text.lines()
                .find(|line| line.starts_with("fixture descendants "))
        }) else {
            return false;
        };
        pids = line
            .trim_start_matches("fixture descendants ")
            .split(',')
            .filter_map(|pid| pid.trim().parse().ok())
            .collect();
        !pids.is_empty()
    });
    pids
}

#[cfg(windows)]
fn pid_is_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let mut code = 0u32;
    let queried = unsafe { GetExitCodeProcess(handle, &mut code) };
    unsafe {
        CloseHandle(handle);
    }
    queried != 0 && code == STILL_ACTIVE as u32
}

#[cfg(unix)]
fn pid_is_alive(pid: u32) -> bool {
    let alive = unsafe { libc::kill(pid as libc::pid_t, 0) } == 0;
    if !alive {
        return false;
    }
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .map(|stat| !stat.contains(") Z "))
        .unwrap_or(true)
}
