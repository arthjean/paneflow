#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/server.rs"]
mod support;

use std::io::BufRead as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::ServerProcess;

const SETTLE: Duration = Duration::from_secs(60);

#[cfg(windows)]
const SHELL: &str = "cmd.exe";
#[cfg(not(windows))]
const SHELL: &str = "/bin/sh";

fn command(home: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_paneflow"));
    command
        .args(args)
        .env(paneflow_home::HOME_ENV, home)
        .env_remove("PANEFLOW_SOCKET_PATH")
        .env_remove("PANEFLOW_ALLOW_SOCKET_OVERRIDE")
        .env_remove("PANEFLOW_IPC_ORCHESTRATION")
        .env_remove("PANEFLOW_IPC_SCRIPTING");
    for key in paneflow_host::env::PANE_CONTEXT_ENV {
        command.env_remove(key);
    }
    command
}

fn paneflow(home: &Path, args: &[&str]) -> (i32, String, String) {
    let output = command(home, args).output().expect("the paneflow CLI runs");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    )
}

fn ok(home: &Path, args: &[&str]) -> Value {
    let (code, stdout, stderr) = paneflow(home, args);
    assert_eq!(code, 0, "paneflow {args:?} failed: {stderr}");
    serde_json::from_str(stdout.trim()).unwrap_or(Value::Null)
}

fn ok_text(home: &Path, args: &[&str]) -> String {
    let (code, stdout, stderr) = paneflow(home, args);
    assert_eq!(code, 0, "paneflow {args:?} failed: {stderr}");
    stdout
}

fn spawned(home: &Path, args: &[&str]) -> Child {
    command(home, args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the paneflow CLI starts")
}

fn lines(child: &mut Child) -> Receiver<String> {
    let stdout = child.stdout.take().expect("a piped stdout");
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    receiver
}

fn configured_home(extra: Value) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let mut config = json!({"default_shell": SHELL, "shell_integration": false});
    if let (Some(config), Some(extra)) = (config.as_object_mut(), extra.as_object()) {
        config.extend(extra.clone());
    }
    std::fs::write(
        home.path().join("paneflow.json"),
        serde_json::to_vec(&config).unwrap(),
    )
    .unwrap();
    home
}

fn printed_line(home: &Path, target: &str, wanted: &str) {
    let deadline = Instant::now() + SETTLE;
    loop {
        let text = ok_text(home, &["read", target, "--raw"]);
        if text.lines().any(|line| line.trim() == wanted) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "pane {target} never printed {wanted}: {text}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn every_read_and_write_verb_is_served_by_the_server_with_no_window() {
    let home = configured_home(json!({"ipc": {"scripting": true, "orchestration": true}}));
    let work = tempfile::tempdir().unwrap();
    let server = ServerProcess::start(home.path());
    let spec = home.path().join("dev.toml");
    std::fs::write(
        &spec,
        format!(
            "name = \"dev\"\n\n[[panes]]\ncwd = '{}'\nname = \"server\"\n",
            work.path().display()
        ),
    )
    .unwrap();

    let created = ok(
        home.path(),
        &[
            "new",
            "--name",
            "notes",
            "--cwd",
            work.path().to_str().unwrap(),
        ],
    );
    assert_eq!(created["title"], "notes", "{created}");
    let notes = created["index"].as_u64().unwrap();

    let up = ok(home.path(), &["up", spec.to_str().unwrap()]);
    assert_eq!(up["title"], "dev", "{up}");
    let dev = up["index"].as_u64().unwrap();
    let pane = up["surface_ids"][0].as_u64().unwrap().to_string();

    let split = ok(home.path(), &["split", "vertical", "--target", &pane]);
    assert_eq!(split["split"], true, "{split}");
    let logs = split["surface_id"].as_u64().unwrap();

    let focused = ok(home.path(), &["focus", &logs.to_string()]);
    assert_eq!(focused["focused"], true, "{focused}");
    assert_eq!(focused["surface_id"], logs);

    let selected = ok(home.path(), &["select", &notes.to_string()]);
    assert_eq!(selected, json!({"selected": notes}));
    let listed = ok(home.path(), &["ls", "--raw"]);
    assert_eq!(listed["workspace"], notes, "{listed}");
    ok(home.path(), &["select", &dev.to_string()]);
    let listed = ok(home.path(), &["ls", "--raw"]);
    let ids: Vec<u64> = listed["surfaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["surface_id"].as_u64().unwrap())
        .collect();
    assert_eq!(ids.len(), 2, "ls lists the server's surfaces: {listed}");
    assert!(ids.contains(&logs), "{listed}");

    let sent = ok(
        home.path(),
        &["send", &pane, "echo sent-marker", "--submit"],
    );
    assert_eq!(sent["sent"], true, "{sent}");
    printed_line(home.path(), &pane, "sent-marker");
    let found = ok_text(home.path(), &["search", &pane, "sent-marker", "--raw"]);
    assert!(found.contains("sent-marker"), "{found}");
    let fenced = ok_text(home.path(), &["read", &pane]);
    assert!(
        fenced.starts_with("<untrusted_terminal_output"),
        "a read printed to a program is fenced: {fenced}"
    );
    let keyed = ok(home.path(), &["key", &pane, "ctrl-c"]);
    assert_eq!(keyed["sent"], true, "{keyed}");

    let mut waiting = spawned(
        home.path(),
        &[
            "wait",
            "--match",
            &pane,
            "--pattern",
            "waited-marker",
            "--timeout",
            "60",
        ],
    );
    let deadline = Instant::now() + SETTLE;
    let waited = loop {
        ok(
            home.path(),
            &["send", &pane, "echo waited-marker", "--submit"],
        );
        if let Some(status) = waiting.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "wait never matched new output");
        std::thread::sleep(Duration::from_millis(200));
    };
    let mut waited_out = String::new();
    std::io::Read::read_to_string(&mut waiting.stdout.take().unwrap(), &mut waited_out).unwrap();
    assert!(waited.success(), "{waited_out}");
    let waited_out: Value = serde_json::from_str(waited_out.trim()).unwrap();
    assert_eq!(waited_out["matched"], true, "{waited_out}");

    let status = ok(home.path(), &["status", &pane, "--json"]);
    assert!(status["state"].is_string(), "{status}");
    let ps = ok(home.path(), &["ps", "--json"]);
    assert!(ps["agents"].is_array(), "{ps}");
    let sessions = ok_text(home.path(), &["sessions", "--json"]);
    let bootstrap: Value = serde_json::from_str(sessions.lines().next().unwrap()).unwrap();
    assert_eq!(bootstrap["type"], "bootstrap", "{sessions}");

    let mut watching = spawned(home.path(), &["watch", "--events-only"]);
    let watched = lines(&mut watching);
    let deadline = Instant::now() + SETTLE;
    let event = loop {
        ok(home.path(), &["new", "--name", "watched"]);
        if let Ok(line) = watched.recv_timeout(Duration::from_secs(1)) {
            break line;
        }
        assert!(Instant::now() < deadline, "watch printed no event");
    };
    let _ = watching.kill();
    let _ = watching.wait();
    let event: Value = serde_json::from_str(&event).unwrap();
    assert!(
        event["seq"].is_u64() && event["type"].is_string(),
        "{event}"
    );

    let flow = home.path().join("flow.toml");
    std::fs::write(
        &flow,
        "[defaults]\ntimeout_secs = 60\n\n[[step]]\nid = \"root\"\npane = { command = \"echo flow-marker\" }\nready = { pattern = \"flow-marker\" }\n",
    )
    .unwrap();
    let ran = ok(
        home.path(),
        &["flow", "run", flow.to_str().unwrap(), "--json"],
    );
    assert_eq!(ran["status"], "ready", "{ran}");
    assert!(ran["steps"][0]["surface_id"].is_u64(), "{ran}");

    let reloaded = ok_text(home.path(), &["config", "reload"]);
    assert!(reloaded.contains("init.lua"), "{reloaded}");
    let grants = ok_text(home.path(), &["grants", "ls"]);
    assert!(grants.contains("no grant"), "{grants}");
    ok_text(home.path(), &["resume", "records"]);

    let (code, _, stderr) = paneflow(home.path(), &["read", "999"]);
    assert_eq!(code, 3, "{stderr}");
    assert!(stderr.contains("not_found"), "{stderr}");
    let (code, _, stderr) = paneflow(home.path(), &["api", "call", "no.such_method"]);
    assert_ne!(code, 0);
    assert!(stderr.contains("method_not_found"), "{stderr}");
    let (code, _, stderr) = paneflow(home.path(), &["ask", "Deploy?", "--timeout", "1s"]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("no Paneflow window"), "{stderr}");

    server.stop();
}

#[test]
fn a_read_verb_prints_the_same_output_with_a_window_attached() {
    let home = configured_home(json!({}));
    let server = ServerProcess::start(home.path());
    ok(home.path(), &["new", "--name", "solo"]);
    let verbs: [&[&str]; 4] = [
        &["ls", "--raw"],
        &["ps", "--json"],
        &["grants", "ls"],
        &["actions"],
    ];
    let alone: Vec<String> = verbs
        .iter()
        .map(|args| ok_text(home.path(), args))
        .collect();
    let (window, frames) = paneflow_wire::link::Link::open_with_channel(
        &paneflow_home::host_endpoint_path(home.path()),
        paneflow_wire::link::LinkHello::new("app", "cli-headless-window", "test"),
    )
    .expect("a window client attaches");
    let attached: Vec<String> = verbs
        .iter()
        .map(|args| ok_text(home.path(), args))
        .collect();
    assert_eq!(alone, attached);

    window
        .follow("prompt.follow", json!({"kinds": ["input"]}))
        .expect("the window follows prompts");
    let (code, stdout, stderr) = paneflow(home.path(), &["ask", "Deploy?", "--timeout", "1s"]);
    assert_eq!(code, 4, "{stderr}");
    assert!(stdout.trim().starts_with("pending "), "{stdout}");
    let asking = spawned(home.path(), &["ask", "Branch?", "--timeout", "60s"]);
    let deadline = Instant::now() + SETTLE;
    let asked = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "the window was never asked");
        if let Ok(paneflow_wire::link::LinkEvent::Event {
            event_type,
            payload,
        }) = frames.recv_timeout(left)
            && event_type == "prompt.follow"
            && payload["type"] == "requested"
            && payload["spec"]["title"] == "Branch?"
        {
            break payload;
        }
    };
    window
        .call(
            "prompt.reply",
            json!({"id": asked["id"], "answer": "feat/one"}),
            Duration::from_secs(10),
        )
        .expect("the window answers");
    let answered = asking.wait_with_output().unwrap();
    assert!(
        answered.status.success(),
        "{}",
        String::from_utf8_lossy(&answered.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&answered.stdout).trim(), "feat/one");
    window.close();
    server.stop();
}

#[test]
fn a_layout_verb_that_carries_a_command_is_refused_with_no_window_as_with_one() {
    let home = configured_home(json!({}));
    let server = ServerProcess::start(home.path());
    let spec = home.path().join("agent.toml");
    std::fs::write(
        &spec,
        "name = \"agent\"\n\n[[panes]]\ncommand = \"make test\"\n",
    )
    .unwrap();
    let (code, _, stderr) = paneflow(home.path(), &["up", spec.to_str().unwrap()]);
    assert_ne!(code, 0);
    assert!(
        stderr.contains("orchestration"),
        "the existing refusal names orchestration: {stderr}"
    );
    server.stop();
}

#[test]
fn up_with_a_worktree_has_the_server_create_it_with_no_window() {
    let work = tempfile::tempdir().unwrap();
    let repo = work.path().join("repo");
    paneflow_git::fixture::committed_repo(&repo, &[("README.md", "init\n")]);
    let worktrees = work.path().join("worktrees");
    let home = configured_home(json!({"worktrees": {"dir": worktrees}}));
    let server = ServerProcess::start(home.path());
    let spec = home.path().join("feature.toml");
    std::fs::write(
        &spec,
        format!(
            "name = \"feature\"\n\n[[panes]]\ncwd = '{}'\nworktree = \"feat/headless\"\n",
            repo.display()
        ),
    )
    .unwrap();

    let up = ok(home.path(), &["up", spec.to_str().unwrap()]);

    assert_eq!(up["title"], "feature", "{up}");
    let listed = paneflow_git::fixture::run(&repo, &["worktree", "list", "--porcelain"]);
    assert!(listed.contains("feat/headless"), "{listed}");
    let view = ok(home.path(), &["api", "call", "layout.view"]);
    let ws = &view["view"]["state"]["workspaces"][up["index"].as_u64().unwrap() as usize];
    let path = ws["extras"]["managed_worktrees"][0]["path"]
        .as_str()
        .map(std::path::PathBuf::from)
        .expect("the server recorded the worktree");
    assert!(path.starts_with(&worktrees), "{}", path.display());
    assert!(path.join("README.md").is_file());
    server.stop();
}

#[test]
fn a_read_verb_starts_the_server_through_the_app_start_path() {
    let home = configured_home(json!({}));
    assert!(
        paneflow_host::bootstrap::read_instance_record(home.path()).is_none(),
        "no server runs yet"
    );
    let listed = ok(home.path(), &["ls", "--raw"]);
    let server = ServerProcess::adopt(home.path());
    assert!(listed.is_object(), "{listed}");
    let identity = paneflow_host::bootstrap::read_instance_record(home.path())
        .expect("the read verb started the server");
    assert_eq!(
        Path::new(&identity.endpoint),
        paneflow_home::host_endpoint_path(home.path()),
        "the started server serves the home's own endpoint"
    );
    assert!(
        paneflow_serve::bootstrap::read_instance_record(home.path())
            .is_some_and(|worker| worker.in_server),
        "the server started with its worker inside"
    );
    server.stop();
}

#[test]
fn saved_hosts_and_explicit_targets_keep_writes_on_the_selected_server() {
    let local = configured_home(json!({}));
    let other = configured_home(json!({}));
    let here = support::InProcessServer::start(local.path());
    let there = support::InProcessServer::start(other.path());
    let url = paneflow_home::server_url(&there.endpoint());
    let inherited = paneflow_home::server_url(&here.endpoint());
    let at = |target: &str, args: &[&str]| {
        command(local.path(), &["-S", target])
            .args(args)
            .env(paneflow_home::SERVER_ENV, &inherited)
            .output()
            .unwrap()
    };
    for label in ["lab://dev", inherited.as_str()] {
        let rejected = at(&url, &["hosts", "add", label, "ssh://lab"]);
        assert!(
            !rejected.status.success(),
            "accepted address as label: {label}"
        );
        let error = String::from_utf8_lossy(&rejected.stderr);
        assert!(
            error.contains("host.label") && error.contains("://"),
            "{error}"
        );
    }
    let added = at(&url, &["hosts", "add", "Étage", "ssh://lab", "wss://lab"]);
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    let stored: Value = serde_json::from_slice(&added.stdout).unwrap();
    assert_eq!(
        ok(other.path(), &["hosts", "ls"])["hosts"],
        json!([stored["host"]])
    );
    let report = ok_text(other.path(), &["hosts", "check"]);
    for detail in ["Étage down", "ssh://lab:", "wss://lab:"] {
        assert!(report.contains(detail), "{report}");
    }
    let unreachable = tempfile::tempdir().unwrap();
    let missing = paneflow_home::server_url(&paneflow_home::host_endpoint_path(unreachable.path()));
    let records = command(unreachable.path(), &["resume", "records", "--json"])
        .env(paneflow_home::SERVER_ENV, &url)
        .output()
        .unwrap();
    assert!(
        records.status.success(),
        "{}",
        String::from_utf8_lossy(&records.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&records.stdout).unwrap()["records"],
        json!([])
    );
    for target in [missing.as_str(), "ssh://lab", "unknown"] {
        let output = at(target, &["hosts", "add", "misdirected", "ssh://lab"]);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains(target));
    }
    assert_eq!(ok(local.path(), &["hosts", "ls"])["hosts"], json!([]));
    let failed = command(other.path(), &["-S", "étage", "hosts", "rm", "Étage"])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    let errors = String::from_utf8_lossy(&failed.stderr);
    assert!(
        errors.contains("ssh://lab:") && errors.contains("wss://lab:"),
        "{errors}"
    );
    let removed = command(other.path(), &["hosts", "rm", "étage"])
        .env(paneflow_home::SERVER_ENV, missing)
        .output()
        .unwrap();
    assert!(
        removed.status.success(),
        "{}",
        String::from_utf8_lossy(&removed.stderr)
    );
    assert_eq!(ok(other.path(), &["hosts", "ls"])["hosts"], json!([]));
}

#[test]
fn paneflow_server_names_the_server_the_cli_and_do_talk_to() {
    let served = configured_home(json!({"ipc": {"scripting": true}}));
    let work = tempfile::tempdir().unwrap();
    let created = ok(
        served.path(),
        &[
            "new",
            "--name",
            "named-by-url",
            "--cwd",
            work.path().to_str().unwrap(),
        ],
    );
    let server = ServerProcess::adopt(served.path());
    assert_eq!(created["title"], "named-by-url", "{created}");
    let url = paneflow_home::server_url(&paneflow_home::host_endpoint_path(served.path()));
    let elsewhere = configured_home(json!({}));
    let at = |args: &[&str]| {
        let output = command(elsewhere.path(), args)
            .env(paneflow_home::SERVER_ENV, &url)
            .output()
            .expect("the paneflow CLI runs");
        assert!(
            output.status.success(),
            "paneflow {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).to_string()
    };

    let listed = at(&["api", "call", "workspace.list"]);
    assert!(listed.contains("named-by-url"), "{listed}");
    let scripted = at(&[
        "do",
        "-e",
        "return paneflow.json.encode(paneflow.call('workspace.list', {}))",
    ]);
    assert!(scripted.contains("named-by-url"), "{scripted}");
    assert!(
        paneflow_host::bootstrap::read_instance_record(elsewhere.path()).is_none(),
        "no server started in the CLI's own home"
    );
    server.stop();
}
