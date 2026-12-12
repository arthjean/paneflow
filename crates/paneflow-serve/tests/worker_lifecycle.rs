#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use paneflow_host::protocol::{ClientHello, METHOD_AGENT_EVENT};
use paneflow_host::{HostClient, SessionSummary};
use paneflow_ipc_client::host_control::{HostControl, METHOD_AGENT_FOLLOW, METHOD_AGENT_SNAPSHOT};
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

fn delayed_marker_command(marker: &str) -> String {
    #[cfg(windows)]
    return format!("ping -n 3 127.0.0.1 >NUL && echo {marker}\r\n");
    #[cfg(unix)]
    return format!("sleep 1 && echo {marker}\n");
}

fn declare_command(state: &str) -> String {
    #[cfg(windows)]
    return format!(
        "start /b powershell -NoProfile -Command \"[Console]::Write([char]27 + ']7501;state={state}' + [char]7); Start-Sleep 120\"\r\n"
    );
    #[cfg(unix)]
    return format!("printf '\\033]7501;state={state}\\007'\n");
}

fn controller(endpoint: &std::path::Path) -> HostControl {
    let control =
        HostControl::connect(endpoint, "worker-lifecycle-test").expect("a Controller connects");
    assert!(
        control.identity()["pid"].as_u64().is_some(),
        "the worker answers its identity"
    );
    control
}

fn next_projected_event(follower: &mut HostControl) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let line = follower
            .read_stream_line(Duration::from_secs(5))
            .expect("the follow stream stays readable")
            .expect("the follow stream stays open");
        let frame: Value = serde_json::from_str(&line).expect("a JSON frame");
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

fn output_text(endpoint: &std::path::Path, session: &paneflow_config::schema::SessionId) -> String {
    let hello = ClientHello::local("worker-lifecycle-output");
    let mut client =
        HostClient::connect(endpoint, &hello).expect("the core accepts an output reader");
    let mut bytes = Vec::new();
    client
        .output(
            session,
            None,
            0,
            false,
            |_, chunk| {
                bytes.extend_from_slice(chunk);
                true
            },
            || false,
        )
        .expect("the output tail is readable");
    String::from_utf8_lossy(&bytes).into_owned()
}

fn wait_for_output(
    endpoint: &std::path::Path,
    session: &paneflow_config::schema::SessionId,
    needle: &str,
) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let text = output_text(endpoint, session);
        if text.contains(needle) || Instant::now() >= deadline {
            return text;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn reopen_once_the_endpoint_is_released(
    home: &std::path::Path,
) -> (paneflow_serve::worker::RunningWorker, Instant) {
    let released_by = Instant::now() + Duration::from_secs(10);
    loop {
        let attempt = Instant::now();
        match paneflow_serve::open(home) {
            Ok(worker) => return (worker, attempt),
            Err(paneflow_serve::WorkerError::Endpoint { source, .. })
                if source.kind() == std::io::ErrorKind::PermissionDenied
                    && Instant::now() < released_by =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => panic!("the worker takes the home again: {error:?}"),
        }
    }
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
    let core = paneflow_host::SessionHost::open(home.path(), &endpoint).expect("a core opens");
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

    let worker = paneflow_serve::open(home.path()).expect("the worker takes the home");
    let worker_endpoint = paneflow_home::serve_endpoint_path(home.path());

    assert!(
        matches!(
            paneflow_serve::open(home.path()),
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

    let scrollback_marker = "worker-restart-keeps-scrollback";
    owner
        .input(
            &session,
            generation,
            format!("echo {scrollback_marker}\r\n").as_bytes(),
        )
        .expect("the marker reaches the core-owned PTY");
    let before_restart = wait_for_output(&endpoint, &session, scrollback_marker);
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
        control.request("session.list", json!({})).is_err(),
        "the worker answers only its own projection and never forwards to the core"
    );

    drop(control);
    drop(follower);
    worker.stop();

    assert!(
        child.is_provably_live(),
        "stopping the worker never signals a terminal"
    );

    let (worker, restarted_at) = reopen_once_the_endpoint_is_released(home.path());
    let rebuilt = worker
        .worker()
        .lock_state()
        .get(&session)
        .cloned()
        .expect("the session is rebuilt from its manifest");
    let rebuild_budget = if std::env::var_os("CI").is_some() {
        Duration::from_secs(8)
    } else {
        Duration::from_secs(2)
    };
    assert!(
        restarted_at.elapsed() < rebuild_budget,
        "the rebuild stays inside the {rebuild_budget:?} budget, took {:?}",
        restarted_at.elapsed()
    );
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
    let after_restart = output_text(&endpoint, &session);
    assert!(
        after_restart.contains(scrollback_marker),
        "the core-owned scrollback survives the worker restart: {after_restart:?}"
    );
    let completed_command = wait_for_output(&endpoint, &session, in_flight_marker);
    assert!(
        completed_command.contains(in_flight_marker),
        "a command already running in the core-owned PTY survives the worker restart: {completed_command:?}"
    );

    let mut control = controller(&worker_endpoint);
    let after = control
        .request(METHOD_WORKER_STATUS, json!({}))
        .expect("worker.status after the restart");
    assert_eq!(after["session_count"], 2);
    drop(control);

    let sessions_before = owner
        .call("session.list", json!({}))
        .expect("the core lists its sessions before the replacement");
    let drained_at = Instant::now();
    assert!(
        paneflow_serve::stop_worker(home.path(), paneflow_serve::DRAIN_WAIT),
        "the running worker drains and stops inside its budget"
    );
    assert!(
        drained_at.elapsed() <= paneflow_serve::DRAIN_WAIT,
        "the drain never runs past its budget, took {:?}",
        drained_at.elapsed()
    );
    worker.stop();
    let (replacement, _) = reopen_once_the_endpoint_is_released(home.path());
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
            .join("PING.EXE"),
        &agy,
    )
    .unwrap();
    format!(
        "start /b \"\" \"{}\" -n 120 127.0.0.1 >NUL\r\n",
        agy.display()
    )
}

#[cfg(windows)]
fn start_ping_named(dir: &std::path::Path, executable: &str) -> String {
    let system_root = std::env::var_os("SystemRoot").unwrap();
    let program = dir.join(executable);
    std::fs::copy(
        std::path::Path::new(&system_root)
            .join("System32")
            .join("PING.EXE"),
        &program,
    )
    .unwrap();
    format!(
        "start /b \"\" \"{}\" -n 120 127.0.0.1 >NUL\r\n",
        program.display()
    )
}

#[cfg(windows)]
fn agy_reports(state: &str) -> String {
    format!(
        "start /b powershell -NoProfile -Command \"[Console]::Write([char]27 + ']7501;state={state}' + [char]27 + [char]92); Start-Sleep 120\"\r\n"
    )
}

#[test]
fn an_agy_process_drives_the_antigravity_row_from_its_osc_7501_reports() {
    let home = tempfile::tempdir().unwrap();
    let _process_home = claim_process_home(home.path());

    let endpoint = core_endpoint(home.path());
    let core = paneflow_host::SessionHost::open(home.path(), &endpoint).expect("a core opens");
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

    let _worker = paneflow_serve::open(home.path()).expect("the worker takes the home");
    let worker_endpoint = paneflow_home::serve_endpoint_path(home.path());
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

#[cfg(windows)]
#[test]
fn an_opencode_exe_drives_the_opencode_row_from_reports_sent_through_conpty() {
    let home = tempfile::tempdir().unwrap();
    let _process_home = claim_process_home(home.path());

    let endpoint = core_endpoint(home.path());
    let core = paneflow_host::SessionHost::open(home.path(), &endpoint).expect("a core opens");
    let _core_server = paneflow_host::ServerHandle::spawn(Arc::clone(&core), endpoint.clone())
        .expect("the core serves its endpoint");
    let hello = ClientHello::local("worker-lifecycle-opencode");
    let mut owner = HostClient::connect(&endpoint, &hello).expect("the core accepts a controller");
    let created: SessionSummary = serde_json::from_value(
        owner
            .call("session.create", interactive_shell_params())
            .expect("a session starts"),
    )
    .unwrap();
    let session = created.manifest.session.clone();
    let generation = created.manifest.generation;

    let _worker = paneflow_serve::open(home.path()).expect("the worker takes the home");
    let worker_endpoint = paneflow_home::serve_endpoint_path(home.path());
    let mut follower = controller(&worker_endpoint);
    follower
        .request(METHOD_AGENT_FOLLOW, json!({}))
        .expect("agent.follow");

    let bin = tempfile::tempdir().unwrap();
    owner
        .input(
            &session,
            generation,
            start_ping_named(bin.path(), "opencode.exe").as_bytes(),
        )
        .expect("the opencode launch reaches the PTY");
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let observed = owner
            .inspect(&session)
            .expect("the session is inspectable")
            .manifest
            .runtime
            .and_then(|runtime| runtime.current_observation)
            .map(|observation| observation.id);
        if observed.as_deref() == Some("ai.opencode.cli") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "a process named opencode.exe is observed as OpenCode: {observed:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    owner
        .input(
            &session,
            generation,
            agy_reports("working:app=opencode").as_bytes(),
        )
        .expect("the working report reaches the PTY");
    let working = next_projected_status(&mut follower, &session, "busy");
    assert_eq!(working["runtime_id"], "ai.opencode.cli", "{working}");
    assert_eq!(working["activity_source"], "declared");
    assert_eq!(working["agent"]["state"], "thinking");

    owner
        .input(
            &session,
            generation,
            agy_reports(
                "blocked:kind=permission:app=opencode:msg=UGVybWlzc2lvbiBuZWVkcyBpbnB1dA==",
            )
            .as_bytes(),
        )
        .expect("the permission report reaches the PTY");
    let blocked = next_projected_status(&mut follower, &session, "attention");
    assert_eq!(blocked["runtime_id"], "ai.opencode.cli", "{blocked}");
    assert_eq!(blocked["notify"]["kind"], "needs_input", "{blocked}");
    assert_eq!(blocked["agent"]["state"], "waiting_for_input", "{blocked}");

    owner
        .input(
            &session,
            generation,
            agy_reports("idle:app=opencode").as_bytes(),
        )
        .expect("the idle report reaches the PTY");
    let idle = next_projected_status(&mut follower, &session, "idle");
    assert_eq!(idle["runtime_id"], "ai.opencode.cli", "{idle}");
    assert!(idle["notify"].is_null(), "{idle}");

    owner.stop(&session, None).ok();
    unsafe { std::env::remove_var(paneflow_home::HOME_ENV) };
}
