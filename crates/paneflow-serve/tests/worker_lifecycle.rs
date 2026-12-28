#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::support::Client as HostControl;
use paneflow_host::protocol::{ClientHello, METHOD_AGENT_EVENT};
use paneflow_host::{HostClient, SessionSummary};
use paneflow_ipc_client::host_control::{METHOD_AGENT_FOLLOW, METHOD_AGENT_SNAPSHOT};
use paneflow_serve::protocol::METHOD_WORKER_STATUS;
use serde_json::{Value, json};

fn core_endpoint(home: &std::path::Path) -> PathBuf {
    paneflow_home::host_endpoint_path(home)
}

fn shell_params() -> Value {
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

#[cfg(windows)]
const STATUS_REPORTER: &str = concat!(
    "powershell -NoProfile -Command \"while ($line = [Console]::ReadLine()) { ",
    "if ($line.StartsWith('echo ')) { [Console]::WriteLine($line.Substring(5)) } ",
    "elseif ($line.StartsWith('delay ')) { Start-Sleep 2; ",
    "[Console]::WriteLine($line.Substring(6).Replace(' ', '-')) } ",
    "else { [Console]::Write([char]27 + ']7501;state=' + $line + [char]7) } }\"\r\n"
);

fn delayed_marker_command(marker: &str) -> String {
    #[cfg(windows)]
    return format!("delay {}\r\n", marker.replace('-', " "));
    #[cfg(unix)]
    return format!("sleep 1 && echo {marker}\n");
}

fn declare_command(state: &str) -> String {
    #[cfg(windows)]
    return format!("{state}\r\n");
    #[cfg(unix)]
    return format!("printf '\\033]7501;state={state}\\007'\n");
}

fn controller(endpoint: &std::path::Path) -> HostControl {
    let mut control =
        HostControl::connect(endpoint, "worker-lifecycle-test").expect("a Controller connects");
    assert!(
        control.request("worker.hello", json!({})).unwrap()["pid"]
            .as_u64()
            .is_some(),
        "the worker answers its identity"
    );
    control
}

fn next_projected_event(follower: &mut HostControl) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let frame = follower
            .frame(Duration::from_secs(5))
            .expect("a follow event arrives");
        if frame["type"] == "event" {
            return frame;
        }
    }
    panic!("no projected event arrived on the worker follow stream");
}

fn next_hook_frame(
    follower: &mut HostControl,
    session: &paneflow_config::schema::SessionId,
    kind: &str,
) -> Value {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        let frame = next_projected_event(follower);
        if frame["session"] == session.to_string() && frame["kind"] == kind {
            return frame;
        }
    }
    panic!("the session never projected its {kind} hook");
}

fn next_projected_status(
    follower: &mut HostControl,
    session: &paneflow_config::schema::SessionId,
    status: &str,
) -> Value {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        let frame = next_projected_event(follower);
        if frame["session"] == session.to_string() && frame["status"] == status {
            return frame;
        }
    }
    panic!("the session never projected {status}");
}

fn wait_for_output(
    output: &mut paneflow_host::data_stream::TerminalOutput,
    needle: &str,
) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut bytes = Vec::new();
    while !String::from_utf8_lossy(&bytes).contains(needle) && Instant::now() < deadline {
        bytes.extend(
            output
                .read(Duration::from_millis(100))
                .unwrap()
                .expect("the program stays live"),
        );
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn reopen(core: &Arc<paneflow_host::SessionHost>) -> support::Server {
    let worker = paneflow_serve::open_with(core, paneflow_serve::Launching::default())
        .expect("the replacement takes the home");
    support::Server::running(worker)
}

fn stable_session_identities(list: &Value) -> Vec<Value> {
    let mut sessions: Vec<Value> = list["sessions"]
        .as_array()
        .expect("session.list carries a sessions array")
        .iter()
        .map(|entry| {
            let mut entry = entry.clone();
            entry
                .as_object_mut()
                .expect("a session entry is an object")
                .remove("updated_at_ms");
            entry
        })
        .collect();
    sessions.sort_by(|left, right| left["session"].as_str().cmp(&right["session"].as_str()));
    sessions
}

static PROCESS_HOME: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn claim_process_home(home: &std::path::Path) -> std::sync::MutexGuard<'static, ()> {
    let claimed = PROCESS_HOME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    unsafe { std::env::set_var(paneflow_home::HOME_ENV, home) };
    claimed
}

#[test]
fn the_worker_owns_the_home_reduces_for_controllers_and_rebuilds_after_a_restart() {
    let home = tempfile::tempdir().unwrap();
    let _process_home = claim_process_home(home.path());

    let endpoint = core_endpoint(home.path());
    let core = paneflow_host::SessionHost::open(
        home.path(),
        &endpoint,
        paneflow_host::HostTimings::default(),
    )
    .expect("a core opens");
    let core_server = paneflow_host::ServerHandle::spawn(Arc::clone(&core), endpoint.clone())
        .expect("the core serves its endpoint");

    let hello = ClientHello::local("worker-lifecycle-test");
    let mut owner = HostClient::connect(&endpoint, &hello).expect("the core accepts a controller");
    let created: SessionSummary = serde_json::from_value(
        owner
            .call("session.create", shell_params())
            .expect("a session starts"),
    )
    .unwrap();
    let session = created.manifest.session.clone();
    let generation = created.manifest.generation;
    let child = created.manifest.process.expect("a child process identity");
    assert!(child.is_provably_live());

    let worker = support::install(&core, Default::default()).expect("the worker takes the home");
    let worker_endpoint = paneflow_home::host_endpoint_path(home.path());

    assert!(
        matches!(
            paneflow_serve::open_with(&core, paneflow_serve::Launching::default()),
            Err(paneflow_serve::WorkerError::AlreadyRunning(_))
        ),
        "a second worker on the same home is refused by the owner lock"
    );

    let mut control = controller(&worker_endpoint);
    let status = control
        .request(METHOD_WORKER_STATUS, json!({}))
        .expect("worker.status");
    assert_eq!(status["pid"].as_u64(), Some(u64::from(std::process::id())));
    assert_eq!(
        status["protocol"].as_u64(),
        Some(u64::from(paneflow_serve::WORKER_PROTOCOL_VERSION))
    );
    assert_eq!(status["home"], home.path().display().to_string());
    assert!(status["session_count"].as_u64().is_some());
    let advertised: Vec<String> = status["capabilities"]
        .as_array()
        .expect("capabilities")
        .iter()
        .filter_map(|entry| entry.as_str().map(str::to_owned))
        .collect();
    assert_eq!(advertised, paneflow_serve::advertised_capabilities());
    assert!(advertised.contains(&"agent.follow".to_string()));

    let mut follower = controller(&worker_endpoint);
    let header = follower
        .request(METHOD_AGENT_FOLLOW, json!({}))
        .expect("agent.follow");
    assert_eq!(header["following"], true);
    assert!(
        header["capabilities"]
            .as_array()
            .is_some_and(|entries| !entries.is_empty()),
        "the bootstrap advertises capabilities so no Controller probes: {header}"
    );
    let known = header["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .find(|entry| entry["session"] == session.to_string())
        .expect("the worker projects the live session");
    assert_eq!(known["activity_source"], "none");
    assert_eq!(known["status"], "idle");

    let late: SessionSummary = serde_json::from_value(
        owner
            .call("session.create", shell_params())
            .expect("a second session starts after the worker"),
    )
    .unwrap();
    let late_session = late.manifest.session.clone();
    let late_generation = late.manifest.generation;
    let late_child = late.manifest.process.expect("a second child identity");
    owner
        .call(
            METHOD_AGENT_EVENT,
            json!({
                "session": late_session,
                "kind": "ai.prompt_submit",
                "tool": "codex",
                "emitted_at_ms": 900,
                "runtime_generation": late_generation,
            }),
        )
        .expect("the late session hook reaches the core");
    let late_projected = next_hook_frame(&mut follower, &late_session, "ai.prompt_submit");
    assert_eq!(
        late_projected["session"],
        late_session.to_string(),
        "unexpected frame: {late_projected}"
    );
    assert_eq!(late_projected["agent"]["tool"], "codex");
    assert_eq!(late_projected["status"], "idle");
    assert!(
        late_child.is_provably_live(),
        "discovering a late session never signals it"
    );

    owner
        .call(
            METHOD_AGENT_EVENT,
            json!({
                "session": session,
                "kind": "ai.prompt_submit",
                "tool": "claude",
                "emitted_at_ms": 1_000,
                "runtime_generation": generation,
                "hook_payload": {
                    "hook_event_name": "UserPromptSubmit",
                },
            }),
        )
        .expect("the core accepts the hook frame");

    let projected = next_hook_frame(&mut follower, &session, "ai.prompt_submit");
    assert_eq!(
        projected["session"],
        session.to_string(),
        "unexpected frame: {projected}"
    );
    assert_eq!(projected["kind"], "ai.prompt_submit");
    assert_eq!(
        projected["status"], "idle",
        "a hook names the agent but never moves its state: {projected}"
    );
    assert_eq!(projected["activity_source"], "none");
    assert!(projected["notify"].is_null(), "{projected}");
    assert_eq!(projected["runtime_id"], "com.anthropic.claude-code");

    #[cfg(windows)]
    owner
        .input(&session, generation, STATUS_REPORTER.as_bytes())
        .expect("the status reporter starts in the PTY");
    owner
        .input(&session, generation, declare_command("working").as_bytes())
        .expect("the declaration reaches the core-owned PTY");
    let working = next_projected_status(&mut follower, &session, "busy");
    assert_eq!(working["activity_source"], "declared");
    assert_eq!(working["agent"]["state"], "thinking");
    assert!(
        working["notify"].is_null(),
        "an opening turn is not a completion: {working}"
    );

    owner
        .call(
            METHOD_AGENT_EVENT,
            json!({
                "session": session,
                "kind": "ai.stop",
                "tool": "claude",
                "emitted_at_ms": 1_100,
                "runtime_generation": generation,
                "hook_payload": {
                    "hook_event_name": "Stop",
                    "last_result": "2 files changed",
                },
            }),
        )
        .expect("the core accepts the stop frame");
    let stopped = next_hook_frame(&mut follower, &session, "ai.stop");
    assert_eq!(
        stopped["status"], "busy",
        "a stop hook leaves the declared state alone: {stopped}"
    );
    owner
        .input(&session, generation, declare_command("done").as_bytes())
        .expect("the completion reaches the core-owned PTY");
    let settled = next_projected_status(&mut follower, &session, "idle");
    assert_eq!(settled["outcome"], "completed");
    assert_eq!(settled["notify"]["kind"], "finished");
    assert_eq!(settled["notify"]["runtime_label"], "Claude Code");
    assert_eq!(
        settled["notify"]["body"], "Done",
        "the record names the ending, never a hook's last result"
    );

    let history = control
        .request(
            paneflow_serve::protocol::METHOD_AGENT_ACTIVITY_LOG,
            json!({}),
        )
        .expect("the worker serves its activity log");
    assert!(
        history["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .any(|entry| entry["session"] == session.to_string()
                && entry["outcome"] == "completed"),
        "the settled turn is recorded: {history}"
    );

    owner
        .input(&session, generation, declare_command("working").as_bytes())
        .expect("the second turn reaches the core-owned PTY");
    let reopened = next_projected_status(&mut follower, &session, "busy");
    assert!(reopened["notify"].is_null(), "{reopened}");

    let mut output = owner.terminal(&endpoint, &session).unwrap().into_output();
    let scrollback_marker = "worker-restart-keeps-scrollback";
    owner
        .input(
            &session,
            generation,
            format!("echo {scrollback_marker}\r\n").as_bytes(),
        )
        .expect("the marker reaches the core-owned PTY");
    let before_restart = wait_for_output(&mut output, scrollback_marker);
    assert!(
        before_restart.contains(scrollback_marker),
        "the marker enters scrollback before the worker restart: {before_restart:?}"
    );

    let in_flight_marker = "worker-restart-keeps-running-command";
    owner
        .input(
            &session,
            generation,
            delayed_marker_command(in_flight_marker).as_bytes(),
        )
        .expect("the delayed command reaches the core-owned PTY");
    std::thread::sleep(Duration::from_millis(100));

    let snapshot = control
        .request(METHOD_AGENT_SNAPSHOT, json!({}))
        .expect("agent.snapshot is answered from the reduced state");
    let reduced = snapshot["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .find(|row| row["session"] == session.to_string())
        .expect("the reduced session is listed");
    assert_eq!(reduced["activity"]["state"], "thinking");
    assert_eq!(reduced["status"], "busy");
    assert!(
        support::LaneClient::historical(&worker)
            .call("session.list", json!({}))
            .is_err(),
        "the worker answers only its own projection and never forwards to the core"
    );

    assert_eq!(
        control.request("session.list", json!({})).unwrap()["sessions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let refused = control
        .call("worker.shutdown", json!({}), paneflow_serve::DRAIN_WAIT)
        .unwrap_err();
    assert_eq!(
        refused["message"],
        paneflow_serve::server::in_server_refusal(std::process::id())
    );
    assert_eq!(
        control.request("worker.status", json!({})).unwrap()["pid"],
        std::process::id()
    );
    drop(control);
    drop(follower);
    worker.stop();

    assert!(
        child.is_provably_live(),
        "stopping the worker never signals a terminal"
    );

    let worker = reopen(&core);
    let rebuilt = worker
        .worker()
        .lock_state()
        .get(&session)
        .cloned()
        .expect("the session is rebuilt from its manifest");
    assert_eq!(
        rebuilt.status(),
        "busy",
        "the declared status in the manifest restores the turn that was open"
    );
    assert_eq!(
        rebuilt.activity_source,
        paneflow_serve::ActivitySource::Declared
    );
    assert!(
        child.is_provably_live(),
        "a worker restart leaves every terminal untouched"
    );
    let after_restart = owner.text(&session).unwrap().text;
    assert!(
        after_restart.contains(scrollback_marker),
        "the core-owned scrollback survives the worker restart: {after_restart:?}"
    );
    let completed_command = wait_for_output(&mut output, in_flight_marker);
    assert!(
        completed_command.contains(in_flight_marker),
        "a command already running in the core-owned PTY survives the worker restart: {completed_command:?}"
    );

    let control = support::LaneClient::historical(&worker);
    let after = control
        .request(METHOD_WORKER_STATUS, json!({}))
        .expect("worker.status after the restart");
    assert_eq!(after["session_count"], 2);

    let sessions_before = owner
        .call("session.list", json!({}))
        .expect("the core lists its sessions before the replacement");

    let deadline = Instant::now() + paneflow_serve::DRAIN_WAIT;
    let weak = Arc::downgrade(worker.worker());
    let (done, stopped) = std::sync::mpsc::channel();
    let drain = std::thread::spawn(move || {
        let refused = control
            .call("worker.shutdown", json!({}))
            .expect_err("a caller never stops the worker inside the server");
        assert!(
            refused["message"]
                .as_str()
                .is_some_and(|message| message.contains("`paneflow server stop`")),
            "{refused}"
        );
        worker.worker().request_shutdown();
        worker.worker().wait_for_shutdown();
        worker.stop();
        assert!(control.call("worker.status", json!({})).is_err());
        done.send(()).unwrap();
    });
    stopped
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .expect("the running worker drains and stops inside its budget");
    drain.join().unwrap();
    assert!(weak.upgrade().is_none(), "the worker has been released");
    let replacement = reopen(&core);

    let sessions_after = owner
        .call("session.list", json!({}))
        .expect("the core lists its sessions after the replacement");
    assert_eq!(
        stable_session_identities(&sessions_before),
        stable_session_identities(&sessions_after),
        "every session keeps its identity and lifecycle across a worker replacement"
    );
    assert!(
        child.is_provably_live(),
        "a worker replacement never signals a terminal"
    );

    owner
        .call(
            "session.stop",
            json!({"session": late_session, "generation": late_generation}),
        )
        .expect("the first late-session generation stops");
    let restarted_late: SessionSummary = serde_json::from_value(
        owner
            .call("session.restart", json!({"session": late_session}))
            .expect("the late session restarts into generation two"),
    )
    .expect("the restart returns a session summary");
    let stale = owner
        .call(
            METHOD_AGENT_EVENT,
            json!({
                "session": late_session,
                "kind": "ai.stop",
                "tool": "codex",
                "runtime_generation": late_generation,
                "hook_payload": {"hook_event_name": "Stop"},
            }),
        )
        .expect("the core returns a provenance decision");
    assert_eq!(stale["accepted"], false);
    assert_eq!(
        stale["reason"],
        "the event names a generation this session has left"
    );

    let fresh = owner
        .call(
            METHOD_AGENT_EVENT,
            json!({
                "session": late_session,
                "kind": "ai.prompt_submit",
                "tool": "codex",
                "runtime_generation": restarted_late.manifest.generation,
                "hook_payload": {"hook_event_name": "UserPromptSubmit"},
            }),
        )
        .expect("the replacement generation reports normally");
    assert_eq!(fresh["accepted"], true);

    replacement.stop();
    let _ = owner.call(
        "session.stop",
        json!({"session": late_session, "generation": restarted_late.manifest.generation}),
    );
    let _ = owner.call(
        "session.stop",
        json!({"session": session, "generation": generation}),
    );
    drop(owner);
    let _ = core_server.stop();
    unsafe { std::env::remove_var(paneflow_home::HOME_ENV) };
}

fn interactive_shell_params() -> Value {
    let params = shell_params();
    #[cfg(unix)]
    let params = {
        let mut interactive = params;
        interactive["args"] = json!([]);
        interactive
    };
    params
}

#[cfg(unix)]
fn start_status_reporting_agy(dir: &std::path::Path) -> String {
    let script = dir.join("agy-status.sh");
    std::fs::write(
        &script,
        "while read -r state; do printf '\\033]7501;state=%s\\033\\\\' \"$state\"; done\n",
    )
    .unwrap();
    format!("bash -c 'exec -a agy bash {}'\n", script.display())
}

#[cfg(unix)]
fn agy_reports(state: &str) -> String {
    format!("{state}\n")
}

#[cfg(windows)]
fn start_status_reporting_agy(dir: &std::path::Path) -> String {
    let system_root = std::env::var_os("SystemRoot").unwrap();
    let agy = dir.join("agy.exe");
    std::fs::copy(
        std::path::Path::new(&system_root)
            .join("System32")
            .join("cmd.exe"),
        &agy,
    )
    .unwrap();
    let script = dir.join("agy-status.cmd");
    std::fs::write(
        &script,
        "@echo off\r\n:read\r\nset /p state=\r\necho \x1b]7501;state=%state%\x1b\\\r\ngoto read\r\n",
    )
    .unwrap();
    format!(
        "\"{}\" /D /Q /C \"{}\"\r\n",
        agy.display(),
        script.display()
    )
}

#[cfg(windows)]
fn agy_reports(state: &str) -> String {
    format!("{state}\r\n")
}

#[test]
fn an_agy_process_drives_the_antigravity_row_from_its_osc_7501_reports() {
    let home = tempfile::tempdir().unwrap();
    let _process_home = claim_process_home(home.path());

    let endpoint = core_endpoint(home.path());
    let core = paneflow_host::SessionHost::open(
        home.path(),
        &endpoint,
        paneflow_host::HostTimings::default(),
    )
    .expect("a core opens");
    let _core_server = paneflow_host::ServerHandle::spawn(Arc::clone(&core), endpoint.clone())
        .expect("the core serves its endpoint");
    let hello = ClientHello::local("worker-lifecycle-agy");
    let mut owner = HostClient::connect(&endpoint, &hello).expect("the core accepts a controller");
    let created: SessionSummary = serde_json::from_value(
        owner
            .call("session.create", interactive_shell_params())
            .expect("a session starts"),
    )
    .unwrap();
    let session = created.manifest.session.clone();
    let generation = created.manifest.generation;

    let _worker = support::install(&core, Default::default()).expect("the worker takes the home");
    let worker_endpoint = paneflow_home::host_endpoint_path(home.path());
    let mut follower = controller(&worker_endpoint);
    follower
        .request(METHOD_AGENT_FOLLOW, json!({}))
        .expect("agent.follow");

    let bin = tempfile::tempdir().unwrap();
    owner
        .input(
            &session,
            generation,
            start_status_reporting_agy(bin.path()).as_bytes(),
        )
        .expect("the agy launch reaches the PTY");
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let observed = owner
            .inspect(&session)
            .expect("the session is inspectable")
            .manifest
            .runtime
            .and_then(|runtime| runtime.current_observation)
            .map(|observation| observation.id);
        if observed.as_deref() == Some("com.google.antigravity") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "a process named agy is observed as Antigravity: {observed:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    owner
        .input(&session, generation, agy_reports("working").as_bytes())
        .expect("the working report reaches the PTY");
    let working = next_projected_status(&mut follower, &session, "busy");
    assert_eq!(working["runtime_id"], "com.google.antigravity", "{working}");
    assert_eq!(working["activity_source"], "declared");
    assert_eq!(working["agent"]["state"], "thinking");
    assert!(working["notify"].is_null(), "{working}");

    owner
        .input(&session, generation, agy_reports("done").as_bytes())
        .expect("the done report reaches the PTY");
    let finished = next_projected_status(&mut follower, &session, "idle");
    assert_eq!(finished["outcome"], "completed", "{finished}");
    assert_eq!(finished["notify"]["kind"], "finished", "{finished}");
    assert_eq!(finished["notify"]["runtime_label"], "Antigravity");

    owner
        .input(
            &session,
            generation,
            agy_reports("blocked:kind=permission").as_bytes(),
        )
        .expect("the blocked report reaches the PTY");
    let blocked = next_projected_status(&mut follower, &session, "attention");
    assert_eq!(blocked["notify"]["kind"], "needs_input", "{blocked}");
    assert_eq!(blocked["notify"]["runtime_label"], "Antigravity");
    assert_eq!(blocked["agent"]["state"], "waiting_for_input");

    owner.stop(&session, None).ok();
    unsafe { std::env::remove_var(paneflow_home::HOME_ENV) };
}

#[test]
fn a_server_opens_after_the_stop_of_another_whose_last_task_still_holds_the_home() {
    let home = tempfile::tempdir().unwrap();
    let first = support::open(home.path()).unwrap();
    let last_task = Arc::clone(first.host());
    let instance = last_task.instance().clone();
    let (refused, was_refused) = std::sync::mpsc::channel();
    let finishing = std::thread::spawn(move || {
        was_refused.recv().unwrap();
        std::thread::sleep(paneflow_host::HostTimings::DEFAULT.owner_lock_wait * 4);
        drop(last_task);
    });

    first.stop();
    assert!(matches!(
        paneflow_host::bootstrap::OwnerLock::acquire(home.path(), Duration::ZERO),
        Err(paneflow_host::bootstrap::OwnerLockError::Held(_))
    ));
    refused.send(()).unwrap();
    let second = support::open(home.path()).unwrap();

    finishing.join().unwrap();
    assert_ne!(*second.host().instance(), instance);
    second.stop();
}
