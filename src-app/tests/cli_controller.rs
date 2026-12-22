#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use paneflow_host::protocol::{ClientHello, METHOD_AGENT_EVENT};
use paneflow_host::{HostClient, SessionSummary};
use serde_json::{Value, json};

use crate::support;
use support::ServerProcess;

const LINE_WAIT: Duration = Duration::from_secs(10);
const RESTART_WAIT: Duration = Duration::from_secs(60);

struct Follower {
    child: Child,
    lines: Receiver<String>,
}

impl Follower {
    fn spawn(home: &std::path::Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_paneflow"))
            .args(["sessions", "--follow", "--json"])
            .env(paneflow_home::HOME_ENV, home)
            .env_remove(paneflow_home::SERVER_ENV)
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("the paneflow CLI runs as a separate Controller process");
        let stdout = child.stdout.take().expect("the Controller pipes stdout");
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    return;
                }
            }
        });
        Self { child, lines }
    }

    fn next_json(&self, budget: Duration) -> Value {
        let deadline = Instant::now() + budget;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left.max(Duration::from_millis(1))) {
                Ok(line) => {
                    if let Ok(value) = serde_json::from_str::<Value>(line.trim())
                        && value.is_object()
                    {
                        return value;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    panic!("the CLI Controller printed no frame within {budget:?}")
                }
                Err(RecvTimeoutError::Disconnected) => {
                    panic!("the CLI Controller exited before printing a frame")
                }
            }
        }
    }

    fn next_of_type(&self, kind: &str, budget: Duration) -> Value {
        let deadline = Instant::now() + budget;
        loop {
            let value = self.next_json(deadline.saturating_duration_since(Instant::now()));
            if value["type"] == kind {
                return value;
            }
            assert!(
                Instant::now() < deadline,
                "no {kind} frame arrived within {budget:?}"
            );
        }
    }

    fn next_event_with_status(&self, status: &str, budget: Duration) -> Value {
        let deadline = Instant::now() + budget;
        loop {
            let event =
                self.next_of_type("event", deadline.saturating_duration_since(Instant::now()));
            if event["status"] == status {
                return event;
            }
            assert!(
                Instant::now() < deadline,
                "no event reported {status} within {budget:?}"
            );
        }
    }
}

impl Drop for Follower {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn shell_params() -> Value {
    #[cfg(windows)]
    let (shell, args) = (
        "powershell.exe",
        [
            "-NoProfile",
            "-Command",
            "while ($state = [Console]::ReadLine()) { [Console]::Write([char]27 + ']7501;state=' + $state + [char]7) }",
        ],
    );
    #[cfg(unix)]
    let (shell, args) = (
        "/bin/sh",
        [
            "-c",
            r#"while read -r state; do printf '\033]7501;state=%s\007' "$state"; done"#,
        ],
    );
    json!({
        "shell": shell,
        "args": args,
        "cwd": std::env::temp_dir().display().to_string(),
        "cols": 80,
        "rows": 24,
    })
}

#[test]
fn server_stop_reports_an_unreadable_layout_and_preserves_it() {
    const CHILD_HOME: &str = "PANEFLOW_TEST_REFUSED_STOP_HOME";
    let hello = ClientHello::local("cli-controller-test");
    if let Some(home) = std::env::var_os(CHILD_HOME) {
        let home = std::path::Path::new(&home);
        std::fs::create_dir(home).unwrap();
        std::fs::write(home.join("session.json"), "{}").unwrap();
        let server = ServerProcess::start(home);
        let failure =
            std::panic::catch_unwind(|| server.stop()).expect_err("the public stop must fail");
        let message = failure.downcast_ref::<String>().unwrap();
        assert!(
            message.contains("cannot replace the unreadable layout")
                && message.contains("Nothing was stopped"),
            "{message}"
        );
        HostClient::connect(&paneflow_home::host_endpoint_path(home), &hello)
            .expect("the server still answers after refusing shutdown");
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("server");
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            crate::child::name(server_stop_reports_an_unreadable_layout_and_preserves_it),
        ])
        .env(CHILD_HOME, &home)
        .status()
        .unwrap();
    assert!(status.success(), "{status}");
    let endpoint = paneflow_home::host_endpoint_path(&home);
    let deadline = Instant::now() + RESTART_WAIT;
    while !HostClient::connect(&endpoint, &hello).is_err_and(|error| error.is_endpoint_absent()) {
        assert!(Instant::now() < deadline, "the server outlived its test");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(std::fs::read(home.join("session.json")).unwrap(), b"{}");
}

#[test]
fn the_cli_renders_the_same_session_projection_as_the_app_and_survives_a_server_restart() {
    let home = tempfile::tempdir().expect("a temporary home");
    for (name, contents) in [
        ("paneflow.json", "{}"),
        ("window-state.json", "{}"),
        ("telemetry_id", "7f03d6ba-1249-4a78-92dc-96f77e8d10a2"),
    ] {
        std::fs::write(home.path().join(name), contents).expect("isolated Controller state");
    }
    paneflow_config::session_file::write_session_file(
        &home.path().join("session.json"),
        &paneflow_serve::layout_authority::export_for_file(&paneflow_layout::Model::default()),
    )
    .expect("a valid empty layout");
    let server = ServerProcess::start(home.path());
    let core_endpoint = paneflow_home::host_endpoint_path(home.path());

    let hello = ClientHello::local("cli-controller-test");
    let mut owner =
        HostClient::connect(&core_endpoint, &hello).expect("the core accepts a controller");
    let created: SessionSummary = serde_json::from_value(
        owner
            .call("session.create", shell_params())
            .expect("a session starts"),
    )
    .expect("a session summary");
    let session = created.manifest.session.clone();
    let generation = created.manifest.generation;

    let follower = Follower::spawn(home.path());

    let bootstrap = follower.next_of_type("bootstrap", LINE_WAIT);
    let capabilities: Vec<String> = bootstrap["capabilities"]
        .as_array()
        .expect("the bootstrap carries capabilities")
        .iter()
        .filter_map(|entry| entry.as_str().map(str::to_owned))
        .collect();
    assert_eq!(
        capabilities,
        paneflow_serve::advertised_capabilities(),
        "the CLI reads the advertised set instead of probing"
    );
    let known = bootstrap["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .find(|row| row["session"] == session.to_string())
        .expect("the CLI lists the live session");
    assert_eq!(known["status"], "idle");
    assert!(known.get("unread").is_none(), "{known}");

    owner
        .call(
            METHOD_AGENT_EVENT,
            json!({
                "session": session,
                "kind": "ai.prompt_submit",
                "tool": "claude",
                "emitted_at_ms": 1_000,
                "runtime_generation": generation,
                "hook_payload": {"hook_event_name": "UserPromptSubmit"},
            }),
        )
        .expect("the core accepts the opening hook");
    let hooked = follower.next_of_type("event", LINE_WAIT);
    assert_eq!(
        hooked["status"], "idle",
        "a hook never moves the state: {hooked}"
    );

    owner
        .input(&session, generation, b"working\r")
        .expect("the declaration reaches the core-owned PTY");
    let busy = follower.next_event_with_status("busy", LINE_WAIT);
    assert_eq!(busy["session"], session.to_string());
    assert_eq!(busy["activity_source"], "declared");
    assert_eq!(busy["agent"]["state"], "thinking");
    assert_eq!(busy["runtime_id"], "com.anthropic.claude-code");
    assert!(busy.get("unread").is_none(), "{busy}");

    owner
        .call(
            METHOD_AGENT_EVENT,
            json!({
                "session": session,
                "kind": "ai.stop",
                "tool": "claude",
                "emitted_at_ms": 1_100,
                "runtime_generation": generation,
                "hook_payload": {"hook_event_name": "Stop", "last_result": "2 files changed"},
            }),
        )
        .expect("the core accepts the stop hook");
    owner
        .input(&session, generation, b"done\r")
        .expect("the completion reaches the core-owned PTY");
    let settled = follower.next_event_with_status("idle", LINE_WAIT);
    assert_eq!(settled["notify"]["kind"], "finished");
    assert!(
        settled.get("unread").is_none(),
        "seen is the desktop's own receipts, never a worker flag: {settled}"
    );

    drop(owner);
    server.stop();
    let server = ServerProcess::start(home.path());
    let resumed = follower.next_of_type("bootstrap", RESTART_WAIT);
    assert_eq!(resumed["resumed"], true, "{resumed}");
    assert_eq!(
        resumed["fresh"], resumed["sessions"],
        "a resumed bootstrap reprints the whole fleet: {resumed}"
    );
    let ended = resumed["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .find(|row| row["session"] == session.to_string())
        .expect("the resumed bootstrap keeps the session's record");
    assert_eq!(
        ended["live"], false,
        "a server restart ends the programs it ran: {ended}"
    );
    assert_eq!(ended["lifecycle"]["state"], "exited", "{ended}");

    drop(follower);
    server.stop();
}
