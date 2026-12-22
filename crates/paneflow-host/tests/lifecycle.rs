#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use paneflow_host::bootstrap::{self, Probe};
use paneflow_host::protocol::{ClientHello, ERR_SESSION_LIVE};
use paneflow_host::{CreateSession, HostClient, SessionReconnection, SessionSummary};
use serde_json::json;

#[cfg(windows)]
use paneflow_host::protocol::{METHOD_AGENT_EVENT, METHOD_AGENT_FOLLOW, METHOD_AGENT_SNAPSHOT};
#[cfg(windows)]
use paneflow_ipc_client::IpcTransport;
#[cfg(windows)]
use paneflow_ipc_client::host_control::HostTransport;
#[cfg(windows)]
use paneflow_wire::client::{Control, Opened};

fn host_executable() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_paneflow-server"))
}

#[cfg(windows)]
fn allow_breakaway_like_the_desktop_does() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(join_breakaway_ok_job);
}

#[cfg(windows)]
fn join_breakaway_ok_job() {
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
}

#[cfg(not(windows))]
fn allow_breakaway_like_the_desktop_does() {}

fn wait_unreachable(home: &Path, endpoint: &Path, hello: &ClientHello) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if matches!(
            bootstrap::probe(home, endpoint, hello),
            Probe::Unreachable(_)
        ) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn shell_params() -> serde_json::Value {
    #[cfg(windows)]
    let (shell, args) = ("cmd.exe", vec!["/Q", "/D"]);
    #[cfg(unix)]
    let (shell, args) = ("/bin/sh", vec!["-s"]);
    json!({
        "shell": shell,
        "args": args,
        "cwd": std::env::temp_dir().display().to_string(),
        "cols": 80,
        "rows": 24,
    })
}

#[test]
fn simultaneous_clients_join_one_ready_server() {
    allow_breakaway_like_the_desktop_does();
    let home = tempfile::tempdir().unwrap();
    let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
    let barrier = std::sync::Barrier::new(2);
    let start = || {
        barrier.wait();
        bootstrap::ensure_host_running_for(
            home.path(),
            &host_executable(),
            "race",
            bootstrap::HostLifetime::EndsWithCaller,
        )
        .unwrap()
    };
    let (a, b) = std::thread::scope(|scope| {
        let other = scope.spawn(start);
        (start(), other.join().unwrap())
    });
    let hello = ClientHello::local("race");
    let mut client = HostClient::connect(&endpoint, &hello).unwrap();
    assert_ne!(a.started, b.started);
    assert_eq!(a.identity.host_instance, b.identity.host_instance);
    assert_eq!(client.identity().host_instance, a.identity.host_instance);
    assert_eq!(client.identity().pid, b.identity.pid);
    client.call("host.shutdown", json!({})).unwrap();
    drop(client);
    assert!(wait_unreachable(home.path(), &endpoint, &hello));
}

#[cfg(debug_assertions)]
use crate::child;

#[cfg(debug_assertions)]
#[test]
fn restore_timeout_leaves_the_previous_generations_available_for_retry() {
    if std::env::var_os("PANEFLOW_TEST_RESTORE_WAIT_MS").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                child::name(restore_timeout_leaves_the_previous_generations_available_for_retry),
                "--nocapture",
            ])
            .env("PANEFLOW_TEST_RESTORE_WAIT_MS", "300")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    allow_breakaway_like_the_desktop_does();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let endpoint = paneflow_home::host_endpoint_path(home);
    let hello = ClientHello::local("lifecycle-test");
    let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    std::fs::write(
        home.join("paneflow.json"),
        json!({
            "default_shell":shell, "shell_integration":false, "ipc":{"orchestration":true}
        })
        .to_string(),
    )
    .unwrap();
    bootstrap::ensure_host_running_for(
        home,
        &host_executable(),
        "lifecycle-test",
        bootstrap::HostLifetime::EndsWithCaller,
    )
    .unwrap();
    let mut worker =
        HostClient::connect(&endpoint, &ClientHello::control("lifecycle-test")).unwrap();
    worker
        .call("workspace.create", json!({"cwd":home}))
        .unwrap();
    worker
        .call(
            "surface.split",
            json!({"direction":"vertical","env":{"PANEFLOW_TEST_SPAWN_DELAY_MS":"1000"}}),
        )
        .unwrap();
    drop(worker);
    let rows = HostClient::connect(&endpoint, &hello)
        .unwrap()
        .list(None)
        .unwrap();
    assert_eq!(rows.len(), 2);
    let result = bootstrap::restart_host_with(home, "lifecycle-test", || Ok(host_executable()));
    let error = result.unwrap_err();
    assert!(
        matches!(error, bootstrap::BootstrapError::ExitedEarly { .. }),
        "{error}"
    );
    assert!(
        error.to_string().contains("session restore timed out"),
        "{error}"
    );
    let output = std::process::Command::new(host_executable())
        .arg("--home")
        .arg(home)
        .args(["serve", "--restore", "--ready-stdout"])
        .env("PANEFLOW_TEST_LAUNCH_RESPONSE_BUDGET_MS", "100")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("session restore timed out"), "{error}");
    let _owner = bootstrap::OwnerLock::acquire(home, Duration::from_secs(30)).unwrap();
    for row in rows {
        let path = paneflow_host::manifest::manifest_path(home, &row.session);
        assert_eq!(
            paneflow_host::manifest::read_manifest(&path)
                .unwrap()
                .generation,
            row.generation
        );
    }
}

#[test]
fn confirmed_restart_replaces_the_server_and_restores_the_workspace_before_adoption() {
    allow_breakaway_like_the_desktop_does();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let endpoint = paneflow_home::host_endpoint_path(home);
    let hello = ClientHello::local("lifecycle-test");
    let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    std::fs::write(
        home.join("paneflow.json"),
        json!({
            "default_shell": shell, "shell_integration": false, "ipc": {"orchestration": true}
        })
        .to_string(),
    )
    .unwrap();
    let first = bootstrap::ensure_host_running_for(
        home,
        &host_executable(),
        "lifecycle-test",
        bootstrap::HostLifetime::EndsWithCaller,
    )
    .unwrap();
    HostClient::connect(&endpoint, &ClientHello::control("lifecycle-test"))
        .unwrap()
        .call("workspace.create", json!({"name":"project", "cwd":home}))
        .unwrap();
    let mut client = HostClient::connect(&endpoint, &hello).unwrap();
    for _ in 0..9 {
        HostClient::connect(&endpoint, &ClientHello::control("lifecycle-test"))
            .unwrap()
            .call(
                "surface.split",
                json!({"direction":"vertical", "env":{"PANEFLOW_TEST_SPAWN_DELAY_MS":"300"}}),
            )
            .unwrap();
    }
    let rows = client.list(None).unwrap();
    assert_eq!(rows.len(), 10);
    drop(client);
    let next = bootstrap::restart_host_with(home, "lifecycle-test", || Ok(host_executable()));
    let mut client = HostClient::connect(&endpoint, &hello).unwrap();
    let restored = client.list(None);
    client
        .call("host.shutdown", json!({"force":true, "save":true}))
        .unwrap();
    drop(client);
    assert!(wait_unreachable(home, &endpoint, &hello));
    assert_ne!(
        first.identity.host_instance,
        next.unwrap().identity.host_instance
    );
    let restored = restored.unwrap();
    for row in rows {
        let current = restored.iter().find(|r| r.session == row.session).unwrap();
        assert!(current.live);
        assert_eq!(current.generation, row.generation.next());
        assert_eq!(current.cwd, row.cwd);
    }
    let mut successor = std::process::Command::new(host_executable())
        .arg("--home")
        .arg(home)
        .args(["serve", "--restore", "--ready-stdout"])
        .env("PANEFLOW_TEST_LAUNCH_RESPONSE_BUDGET_MS", "100")
        .env("PANEFLOW_TEST_LAUNCH_ADMISSION_DEADLINE_MS", "100")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut token = [0; 36];
    std::io::Read::read_exact(successor.stdout.as_mut().unwrap(), &mut token).unwrap();
    let mut client = HostClient::connect(&endpoint, &hello).unwrap();
    let after_pending = client.list(None);
    client.call("host.shutdown", json!({"force":true})).unwrap();
    drop(client);
    assert!(successor.wait().unwrap().success());
    let after_pending = after_pending.unwrap();
    for row in restored {
        let current = after_pending
            .iter()
            .find(|r| r.session == row.session)
            .unwrap();
        assert!(current.live, "{current:?}");
        assert_eq!(current.generation, row.generation.next());
    }
}

#[test]
fn a_confirmed_restart_reopens_a_detached_terminal_without_a_tab_or_an_orphan() {
    use paneflow_host::process::ProcessVerdict;

    allow_breakaway_like_the_desktop_does();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let endpoint = paneflow_home::host_endpoint_path(home);
    let hello = ClientHello::local("detached-restart-test");
    let control_hello = ClientHello::control(&hello.client);
    let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    std::fs::write(
        home.join("paneflow.json"),
        json!({"default_shell": shell, "shell_integration": false}).to_string(),
    )
    .unwrap();
    let first = bootstrap::ensure_host_running_for(
        home,
        &host_executable(),
        &hello.client,
        bootstrap::HostLifetime::EndsWithCaller,
    )
    .unwrap();
    let mut control = HostClient::connect(&endpoint, &control_hello).unwrap();
    control
        .call("workspace.up", json!({"panes": [{"cwd": home}]}))
        .unwrap();
    let before = control.call("layout.view", json!({})).unwrap();
    let workspace = &before["view"]["state"]["workspaces"][0];
    let pane = &workspace["tabs"][0]["root"];
    let surface = &pane["surfaces"][0];
    let session = serde_json::from_value(surface["definition"]["session"].clone()).unwrap();
    let mut host = HostClient::connect(&endpoint, &hello).unwrap();
    let original = host.inspect(&session).unwrap().manifest;
    let original_process = original.process.unwrap();
    let orphan: SessionSummary =
        serde_json::from_value(host.call("session.create", shell_params()).unwrap()).unwrap();
    assert!(orphan.live);
    assert!(original_process.is_provably_live());
    control
        .call(
            "layout.apply",
            json!({"ops": [{"op": "detach_pane", "pane": pane["id"]}]}),
        )
        .unwrap();
    drop(control);
    drop(host);

    let next = bootstrap::restart_host_with(home, &hello.client, || Ok(host_executable())).unwrap();
    let old_process = original_process.verify();
    let restored = HostClient::connect(&endpoint, &control_hello)
        .and_then(|mut control| control.call("layout.view", json!({})));
    let mut host = HostClient::connect(&endpoint, &hello).unwrap();
    let sessions = host.list(None);
    let manifest = host.inspect(&session).map(|summary| summary.manifest);
    let stopping = host.call("host.shutdown", json!({"force": true, "save": true}));
    drop(host);
    assert_eq!(stopping.unwrap()["stopping"], true);
    assert!(wait_unreachable(home, &endpoint, &hello));

    assert_ne!(first.identity.host_instance, next.identity.host_instance);
    assert_eq!(old_process, ProcessVerdict::Gone);
    let restored = restored.unwrap();
    let restored = &restored["view"]["state"]["workspaces"][0];
    assert_eq!(restored["id"], workspace["id"]);
    assert_eq!(restored["tabs"], json!([]));
    let detached = restored["detached"].as_array().unwrap();
    assert_eq!(detached.len(), 1);
    assert_eq!(detached[0]["id"], pane["id"]);
    assert_eq!(detached[0]["surfaces"][0]["id"], surface["id"]);
    assert_eq!(
        detached[0]["surfaces"][0]["definition"]["session"],
        session.as_str()
    );
    let live_sessions: Vec<_> = sessions
        .unwrap()
        .into_iter()
        .filter(|row| row.live)
        .map(|row| row.session)
        .collect();
    assert_eq!(live_sessions, [session]);
    let manifest = manifest.unwrap();
    assert_eq!(manifest.generation, original.generation.next());
    assert_eq!(manifest.cwd, original.cwd);
    assert_eq!(manifest.workspace, original.workspace);
    assert_ne!(manifest.process.unwrap(), original_process);
}

#[test]
fn an_endpoint_claimed_during_startup_survives_and_the_caller_sees_the_new_log_tail() {
    allow_breakaway_like_the_desktop_does();
    let home = tempfile::tempdir().unwrap();
    let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
    let dir = paneflow_home::host_dir_in(home.path());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(bootstrap::HOST_LOG_FILE_NAME),
        "previous attempt\n",
    )
    .unwrap();
    let mut held = None;
    let error = bootstrap::ensure_host_with(
        home.path(),
        "race",
        bootstrap::HostLifetime::EndsWithCaller,
        || {
            held = Some(paneflow_host::server::bind_owner_only(&endpoint, "other").unwrap());
            Ok(host_executable())
        },
    )
    .unwrap_err();
    assert!(
        matches!(error, bootstrap::BootstrapError::ExitedEarly { .. }),
        "{error}"
    );
    let message = error.to_string();
    assert!(message.contains("serve failed"), "{message}");
    assert!(!message.contains("previous attempt"), "{message}");
    assert!(message.contains(&endpoint.display().to_string()));
    assert!(paneflow_host::server::bind_owner_only(&endpoint, "third").is_err());
    drop(held);
}

#[test]
fn a_detached_host_is_started_once_adopted_afterwards_and_stopped_only_when_idle() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
    let hello = ClientHello::local("lifecycle-test");
    let controller = host_executable();
    allow_breakaway_like_the_desktop_does();

    let first = bootstrap::ensure_host_running(home.path(), &controller, "lifecycle-test")
        .expect("a host starts from the sibling executable");
    assert!(first.started);
    assert_eq!(
        first.executable.as_deref(),
        Some(controller.display().to_string().as_str())
    );
    let record = bootstrap::read_instance_record(home.path()).expect("instance record written");
    assert_eq!(record.host_instance, first.identity.host_instance);
    assert_ne!(first.identity.pid, std::process::id());

    let second = bootstrap::ensure_host_running(home.path(), &controller, "lifecycle-test")
        .expect("a second bootstrap adopts");
    assert!(!second.started);
    assert_eq!(second.identity.host_instance, first.identity.host_instance);
    assert_eq!(second.identity.pid, first.identity.pid);

    let mut client = HostClient::connect(&endpoint, &hello).unwrap();
    let created = client.call("session.create", shell_params()).unwrap();
    let summary: SessionSummary = serde_json::from_value(created).unwrap();
    assert!(summary.live);
    assert_eq!(
        summary.reconnection(&first.identity.host_instance),
        SessionReconnection::Live
    );
    let child = summary.manifest.process.expect("process identity");
    assert!(child.is_provably_live());
    drop(client);

    let mut client = HostClient::connect(&endpoint, &hello).unwrap();
    let inspected: SessionSummary = serde_json::from_value(
        client
            .call(
                "session.inspect",
                json!({"session": summary.manifest.session}),
            )
            .unwrap(),
    )
    .unwrap();
    assert!(
        inspected.live,
        "a closed viewer connection never ends the session"
    );
    assert_eq!(inspected.manifest.process, Some(child));

    let refused = client.call("host.shutdown", json!({})).unwrap_err();
    assert_eq!(refused.code(), Some(ERR_SESSION_LIVE));
    assert!(
        matches!(
            bootstrap::probe(home.path(), &endpoint, &hello),
            Probe::Running(_)
        ),
        "a refused shutdown leaves the host serving"
    );

    let stopped: SessionSummary = serde_json::from_value(
        client
            .call(
                "session.stop",
                json!({"session": summary.manifest.session, "generation": 1}),
            )
            .unwrap(),
    )
    .unwrap();
    assert!(!stopped.live);
    assert!(!child.is_provably_live(), "the owned process tree is gone");

    let restarted: SessionSummary = serde_json::from_value(
        client
            .call(
                "session.restart",
                json!({"session": summary.manifest.session}),
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(restarted.manifest.generation.get(), 2);
    assert!(restarted.manifest.launch.args.is_empty());
    assert!(restarted.live);
    client
        .call(
            "session.stop",
            json!({"session": summary.manifest.session, "generation": 2}),
        )
        .unwrap();

    let stopping = client.call("host.shutdown", json!({})).unwrap();
    assert_eq!(stopping["stopping"], true);
    drop(client);
    assert!(
        wait_unreachable(home.path(), &endpoint, &hello),
        "the host exits once no session is live"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while paneflow_home::host_instance_record_path_in(home.path()).exists()
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !paneflow_home::host_instance_record_path_in(home.path()).exists(),
        "a graceful stop retires the instance record"
    );
    let manifest = paneflow_home::host_session_manifest_path_in(
        home.path(),
        summary.manifest.session.as_str(),
    );
    assert!(manifest.exists(), "session records survive the host");

    let third = bootstrap::ensure_host_running(home.path(), &controller, "lifecycle-test")
        .expect("a fresh host starts after a graceful stop");
    assert!(third.started);
    assert_ne!(third.identity.host_instance, first.identity.host_instance);
    let mut client = HostClient::connect(&endpoint, &hello).unwrap();
    let adopted: SessionSummary = serde_json::from_value(
        client
            .call(
                "session.inspect",
                json!({"session": summary.manifest.session}),
            )
            .unwrap(),
    )
    .unwrap();
    assert!(!adopted.owned);
    assert!(matches!(
        adopted.reconnection(&third.identity.host_instance),
        SessionReconnection::Exited { .. }
    ));
    client.call("host.shutdown", json!({})).unwrap();
    drop(client);
    assert!(wait_unreachable(home.path(), &endpoint, &hello));
}

#[cfg(windows)]
#[test]
fn a_gpu_free_client_drives_agents_and_surfaces_while_no_window_is_open() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("paneflow.json"),
        br#"{"ai_unrestricted": true}"#,
    )
    .unwrap();
    let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
    let hello = ClientHello::local("agent-test");
    let controller = host_executable();
    allow_breakaway_like_the_desktop_does();

    bootstrap::ensure_host_running_for(
        home.path(),
        &controller,
        "agent-test",
        bootstrap::HostLifetime::EndsWithCaller,
    )
    .expect("a host starts from the sibling executable");

    let mut owner = HostClient::connect(&endpoint, &hello).unwrap();
    let summary: SessionSummary =
        serde_json::from_value(owner.call("session.create", shell_params()).unwrap()).unwrap();
    let session = summary.manifest.session.to_string();
    let generation = summary.manifest.generation;

    let mut follower = HostClient::connect(&endpoint, &ClientHello::control("agent-follower"))
        .expect("a client with no engine connects");
    let refused = follower
        .call(
            "session.attach",
            json!({"session": session, "generation": 1}),
        )
        .expect_err("a client with no engine cannot attach a grid")
        .to_string();
    assert!(refused.contains("data.connect"), "{refused}");
    let layout = follower
        .call("workspace.list", json!({}))
        .expect("the worker inside the server answers layout reads with no window open");
    assert_eq!(layout["workspaces"], json!([]), "{layout}");

    let surfaces = follower.call("surface.list", json!({})).unwrap();
    let listed = surfaces["surfaces"]
        .as_array()
        .expect("surfaces")
        .iter()
        .any(|surface| surface["session"] == session);
    assert!(listed, "the host lists its own sessions: {surfaces}");
    assert!(
        follower
            .call("session.text", json!({"session": session}))
            .is_ok(),
        "scrollback is readable with no window open"
    );

    let mut stream = agent_follower(&endpoint);
    let header = stream
        .call(
            "client.follow",
            json!({"method": METHOD_AGENT_FOLLOW, "params": {}}),
        )
        .unwrap();
    let header = &header["payload"];
    assert_eq!(header["following"], true, "{header}");
    assert!(header.get("host_instance").is_none(), "{header}");
    assert!(
        header["sessions"]
            .as_array()
            .expect("sessions")
            .iter()
            .any(|entry| entry["session"] == session),
        "the snapshot carries the live session: {header}"
    );

    let mut hook = HostClient::connect(&endpoint, &ClientHello::control("agent-hook"))
        .expect("the hook connects");
    let accepted = hook
        .call(
            METHOD_AGENT_EVENT,
            json!({
                "session": session,
                "kind": "ai.prompt_submit",
                "runtime_generation": generation,
                "tool": "claude",
                "event_source": "hook",
                "emitted_at_ms": 1_000,
            }),
        )
        .unwrap();
    assert_eq!(accepted["accepted"], true);
    assert_eq!(accepted["revision"], 1);
    assert!(
        accepted["agent"].is_null(),
        "the core answers with the raw record, never with a reduced state"
    );

    let frame = next_hook_event(&mut stream, &session);
    assert_eq!(frame["kind"], "ai.prompt_submit");
    assert_eq!(frame["emitted_at_ms"], 1_000);
    assert!(frame.get("source").is_none());

    let waiting = hook
        .call(
            METHOD_AGENT_EVENT,
            json!({
                "session": session,
                "kind": "ai.notification",
                "runtime_generation": generation,
                "tool": "claude",
                "event_source": "hook",
                "source": "retired-source-from-an-older-hook",
                "result": "a retired summary alias",
                "emitted_at_ms": 2_000,
                "hook_payload": {"message": "Needs your approval", "result": "a retired summary alias"},
            }),
        )
        .unwrap();
    assert_eq!(
        waiting["accepted"], true,
        "a retired source key or result alias is ignored, never a reason to refuse"
    );
    let frame = next_hook_event(&mut stream, &session);
    assert_eq!(frame["kind"], "ai.notification");
    assert_eq!(frame["hook_payload"]["message"], "Needs your approval");
    assert!(frame.get("source").is_none());
    assert!(frame["summary"].is_null());

    let stale = hook
        .call(
            METHOD_AGENT_EVENT,
            json!({
                "session": session,
                "kind": "ai.stop",
                "tool": "claude",
                "event_source": "hook",
                "emitted_at_ms": 1_500,
                "runtime_generation": 0,
            }),
        )
        .unwrap();
    assert_eq!(
        stale["accepted"], false,
        "a frame below the manifest generation is refused"
    );
    assert!(
        stale["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("has left")),
        "the refusal names the reason: {stale}"
    );

    let multiline = hook
        .call(
            "surface.send_text",
            json!({"session": session, "text": "line one\nline two"}),
        )
        .expect_err("a bare multiline write is refused without bracketed paste")
        .to_string();
    assert!(multiline.contains("bracketed paste"), "{multiline}");
    let sent = hook
        .call(
            "surface.send_text",
            json!({"session": session, "text": "rem hosted", "submit": true}),
        )
        .expect("a single line reaches the hosted shell");
    assert_eq!(sent["sent"], true);
    assert_eq!(sent["agent_target"], true);
    assert_eq!(sent["terminal_bracketed_paste"], false);
    assert_eq!(
        sent["paste"], true,
        "an agent target submits through the paste policy"
    );
    assert_eq!(
        sent["submit_mode"], "deferred_paste_cr",
        "the carriage return follows the configured paste delay, as in the desktop"
    );

    let interrupted = hook
        .call(
            METHOD_AGENT_EVENT,
            json!({
                "session": session,
                "kind": "ai.stop",
                "tool": "claude",
                "event_source": "interrupt",
                "runtime_generation": generation,
                "emitted_at_ms": 3_000,
                "hook_payload": {"last_result": "partial"},
            }),
        )
        .unwrap();
    assert_eq!(interrupted["accepted"], true);
    let frame = next_hook_event(&mut stream, &session);
    assert_eq!(frame["kind"], "ai.stop");
    assert_eq!(frame["event_source"], "interrupt");

    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = std::sync::Arc::clone(&calls);
    let through = endpoint.clone();
    let transport = HostTransport::through(move |method, params| {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        HostClient::connect(&through, &ClientHello::control("agent-transport"))
            .and_then(|mut client| client.call(method, params))
            .map_err(|error| error.to_string())
    });
    for _ in 0..2 {
        let status = transport
            .call("host.status", json!({}))
            .expect("each call opens its own short-lived connection");
        assert_eq!(status["resources"]["live_runtimes"], 1);
    }
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);

    let persisted: SessionSummary = serde_json::from_value(
        owner
            .call("session.inspect", json!({"session": session}))
            .unwrap(),
    )
    .unwrap();
    let hook_record = persisted
        .manifest
        .last_hook
        .expect("the manifest owns the seed");
    assert_eq!(hook_record.tool, "claude");
    assert_eq!(hook_record.hook_event_name, "ai.stop");
    assert_eq!(
        persisted.manifest.host_protocol_version,
        paneflow_host::HOST_PROTOCOL_VERSION
    );
    assert!(
        !persisted.manifest.host_build_id.is_empty(),
        "the manifest carries a diagnostic build id"
    );

    let status = hook.call("host.status", json!({})).unwrap();
    assert!(
        status["helpers"].get("ai_hook_dir").is_some(),
        "the host reports where it looked for the hook helper: {status}"
    );

    let snapshot = hook.call(METHOD_AGENT_SNAPSHOT, json!({})).unwrap();
    assert!(
        snapshot["sessions"]
            .as_array()
            .expect("sessions")
            .iter()
            .any(|entry| entry["session"] == session),
        "the session is in the snapshot: {snapshot}"
    );

    let closing = hook
        .call(
            METHOD_AGENT_EVENT,
            json!({
                "session": session,
                "kind": "ai.session_end",
                "runtime_generation": generation,
                "tool": "claude",
                "event_source": "hook",
                "emitted_at_ms": 4_000,
            }),
        )
        .unwrap();
    assert_eq!(closing["accepted"], true);
    let frame = next_hook_event(&mut stream, &session);
    assert_eq!(
        frame["kind"], "ai.session_end",
        "each accepted hook event comes once, and a refused one never: {frame}"
    );

    let _ = owner.call(
        "session.stop",
        json!({"session": session, "generation": summary.manifest.generation.get()}),
    );
    let _ = owner.call("host.shutdown", json!({}));
    assert!(wait_unreachable(home.path(), &endpoint, &hello));
}

#[cfg(windows)]
fn agent_follower(endpoint: &Path) -> Control {
    let mut hello = paneflow_wire::client::hello(1, 1, None);
    hello["client"]["name"] = json!("agent-follower");
    let Opened::Welcome(control) =
        Control::open(endpoint, &hello, Duration::from_secs(10)).expect("the follower connects")
    else {
        panic!("the host refused the agent follower");
    };
    *control
}

#[cfg(windows)]
fn next_hook_event(follower: &mut Control, session: &str) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    follower.set_timeout(Duration::from_secs(5));
    while Instant::now() < deadline {
        let mut event = follower.event().expect("the follow stream stays open");
        let frame = event["payload"]["payload"].take();
        if frame["type"] == "event" && frame["session"] == session && !frame["kind"].is_null() {
            return frame;
        }
    }
    panic!("no hook event arrived on the follow stream");
}

#[cfg(windows)]
#[test]
fn a_detached_host_inherits_none_of_the_controllers_stray_handles() {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};

    let home = tempfile::tempdir().unwrap();
    let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
    let hello = ClientHello::local("inheritance-test");
    allow_breakaway_like_the_desktop_does();

    let exclusive_path = home.path().join("stray-inheritable.txt");
    let stray = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .share_mode(0)
        .open(&exclusive_path)
        .unwrap();
    let marked = unsafe {
        SetHandleInformation(
            stray.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        )
    };
    assert!(
        marked != 0,
        "the stray handle is inheritable, like a shell pipe"
    );
    assert!(
        std::fs::File::open(&exclusive_path).is_err(),
        "the exclusive handle blocks a second open while it lives"
    );

    let adoption =
        bootstrap::ensure_host_running(home.path(), &host_executable(), "inheritance-test")
            .expect("the host starts");
    assert!(adoption.started);
    drop(stray);
    assert!(
        std::fs::File::open(&exclusive_path).is_ok(),
        "the running host holds no copy of the controller's stray handle"
    );

    let mut client = HostClient::connect(&endpoint, &hello).unwrap();
    client.call("host.shutdown", json!({})).unwrap();
    drop(client);
    assert!(wait_unreachable(home.path(), &endpoint, &hello));
}

fn kill_signal_delivered(pid: u32) -> bool {
    let status = if cfg!(windows) {
        std::process::Command::new("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
    } else {
        std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status()
    };
    status.is_ok_and(|status| status.success())
}

#[test]
fn a_script_learns_from_the_exit_code_whether_a_stop_is_saved() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
    let hello = ClientHello::local("lifecycle-test");
    allow_breakaway_like_the_desktop_does();
    bootstrap::ensure_host_running_for(
        home.path(),
        &host_executable(),
        &hello.client,
        bootstrap::HostLifetime::EndsWithCaller,
    )
    .unwrap();
    let mut client = HostClient::connect(&endpoint, &hello).unwrap();
    let created: SessionSummary =
        serde_json::from_value(client.call("session.create", shell_params()).unwrap()).unwrap();
    let session = created.manifest.session;
    let stop = || {
        std::process::Command::new(host_executable())
            .arg("--home")
            .arg(home.path())
            .args(["session", "stop", session.as_str()])
            .output()
            .unwrap()
    };
    let path = paneflow_host::manifest::manifest_path(home.path(), &session);
    let deadline = Instant::now() + Duration::from_secs(30);
    while std::fs::remove_file(&path)
        .and_then(|()| std::fs::create_dir(&path))
        .is_err()
    {
        assert!(
            Instant::now() < deadline,
            "the manifest was never replaced with a directory"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let unsaved = stop();
    std::fs::remove_dir(&path).unwrap();
    let saved = stop();
    client
        .call("host.shutdown", json!({"force": true}))
        .unwrap();
    drop(client);
    assert!(wait_unreachable(home.path(), &endpoint, &hello));
    let warning = String::from_utf8_lossy(&unsaved.stderr);
    assert!(!unsaved.status.success(), "{warning}");
    assert!(warning.contains("not saved yet"), "{warning}");
    assert!(saved.status.success(), "{saved:?}");
}

#[test]
fn an_acknowledged_durable_hook_survives_a_host_kill() {
    allow_breakaway_like_the_desktop_does();
    let home = tempfile::tempdir().unwrap();
    let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
    let adoption = bootstrap::ensure_host_running(home.path(), &host_executable(), "hook-kill")
        .expect("the detached host starts");
    let host_identity = paneflow_host::ProcessIdentity::capture(adoption.identity.pid);
    let mut client = HostClient::connect(&endpoint, &ClientHello::local("hook-kill")).unwrap();
    let session = client
        .create(&CreateSession {
            shell: Some(env!("CARGO_BIN_EXE_paneflow-session-fixture").to_string()),
            args: vec!["idle".to_string()],
            cwd: Some(std::env::temp_dir().display().to_string()),
            cols: Some(80),
            rows: Some(24),
            ..CreateSession::default()
        })
        .expect("the fixture session starts")
        .manifest
        .session;
    let mut hook =
        HostClient::connect(&endpoint, &ClientHello::control("hook-kill-ai-hook")).unwrap();
    let ack = hook
        .call(
            paneflow_host::protocol::METHOD_AGENT_EVENT,
            json!({
                "session": session,
                "runtime_generation": 1,
                "kind": "ai.prompt_submit",
                "tool": "claude",
                "hook_payload": {"hook_event_name": "UserPromptSubmit", "session_id": "survivor"},
            }),
        )
        .unwrap();
    assert_eq!(ack["accepted"], true, "{ack}");
    assert_eq!(ack["durable"], true, "{ack}");
    drop(hook);
    drop(client);

    assert!(
        kill_signal_delivered(adoption.identity.pid),
        "the host is killed"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while host_identity.is_provably_live() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!host_identity.is_provably_live(), "the host is gone");

    let on_disk = paneflow_host::manifest::read_manifest(&paneflow_host::manifest::manifest_path(
        home.path(),
        &session,
    ))
    .unwrap();
    if let Some(process) = on_disk
        .process
        .as_ref()
        .filter(|process| process.is_provably_live())
    {
        assert!(
            kill_signal_delivered(process.pid) || !process.is_provably_live(),
            "process {} is killed",
            process.pid
        );
    }
    assert_eq!(on_disk.hook_revision, ack["revision"].as_u64().unwrap());
    let hook = on_disk.last_hook.expect("the acknowledged hook is on disk");
    assert_eq!(hook.hook_event_name, "UserPromptSubmit");
    assert_eq!(hook.provider_session_id.as_deref(), Some("survivor"));
}
