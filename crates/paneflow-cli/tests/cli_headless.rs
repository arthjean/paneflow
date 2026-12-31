#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::io::BufRead as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use paneflow_host::ssh::Questions;
use serde_json::{Value, json};
use support::ServerProcess;

const SETTLE: Duration = Duration::from_secs(60);

#[cfg(windows)]
const SHELL: &str = "cmd.exe";
#[cfg(not(windows))]
const SHELL: &str = "/bin/sh";

pub(crate) fn command(home: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(crate::paneflow_executable());
    command
        .args(args)
        .env(paneflow_home::HOME_ENV, home)
        .env_remove("PANEFLOW_SOCKET_PATH");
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

pub(crate) fn ok(home: &Path, args: &[&str]) -> Value {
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

pub(crate) fn configured_home(extra: Value) -> tempfile::TempDir {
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
    let mut shown = String::new();
    let mut stalled_at = Instant::now() + SETTLE;
    loop {
        let text = ok_text(home, &["read", target]);
        if text.lines().any(|line| line.trim() == wanted) {
            return;
        }
        if text != shown {
            stalled_at = Instant::now() + SETTLE;
            shown = text;
        }
        assert!(
            Instant::now() < stalled_at,
            "pane {target} stopped before it printed {wanted}: {shown}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn shell_args(script: &str) -> [&str; 3] {
    [SHELL, if cfg!(windows) { "/C" } else { "-c" }, script]
}

#[test]
fn hosts_edit_retains_identity_and_check_reports_the_endpoints_it_tried() {
    let local = configured_home(json!({}));
    let local_server = start_remote_server(local.path());
    let address = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let remote = configured_home(
        json!({"server": {"allow_anonymous": true, "listen": [format!("tcp://{address}")]}}),
    );
    let remote_server = start_remote_server(remote.path());
    let here = local.path();
    let reachable = format!("ws://{address}");
    let unavailable = "wss://unavailable";
    let added = ok(here, &["hosts", "add", "Studio", &reachable]);
    let original = &added["host"];
    assert_eq!(paneflow(here, &["hosts", "edit", "studio"]).0, 2);

    let edited = ok(
        here,
        &[
            "hosts",
            "edit",
            "STUDIO",
            "--label",
            "Desk",
            "--endpoint",
            unavailable,
            "--endpoint",
            &reachable,
            "--icon",
            "terminal",
        ],
    );
    assert_eq!(edited["host"]["id"], original["id"]);
    assert_eq!(edited["host"]["label"], "Desk");
    assert_eq!(edited["host"]["endpoints"], json!([unavailable, reachable]));
    assert_eq!(edited["host"]["icon"], "terminal");
    assert_eq!(edited["host"]["added_from"], original["added_from"]);
    let cleared = ok(here, &["hosts", "edit", "desk", "--icon", ""]);
    assert!(cleared["host"].get("icon").is_none(), "{cleared}");
    assert_eq!(cleared["host"]["endpoints"], edited["host"]["endpoints"]);
    ok(here, &["hosts", "add", "Offline", unavailable]);
    let before_collision = ok(here, &["hosts", "ls"]);
    assert_ne!(
        paneflow(here, &["hosts", "edit", "desk", "--label", "OFFLINE"]).0,
        0
    );
    assert_eq!(ok(here, &["hosts", "ls"]), before_collision);

    let report = ok(here, &["hosts", "check", "--json"]);
    let first = &report["hosts"][0];
    assert_eq!(first["label"], "Desk");
    assert_eq!(first["id"], original["id"]);
    assert_eq!(first["status"], "reachable");
    assert_eq!(first["endpoint"], reachable);
    assert_eq!(first["attempts"][0]["endpoint"], unavailable);
    assert!(first["attempts"][0]["error"].is_string(), "{first}");
    assert_eq!(first["attempts"][1], json!({"endpoint": reachable}));
    let second = &report["hosts"][1];
    assert_eq!(second["label"], "Offline");
    assert_eq!(second["status"], "unreachable_from_here");
    assert!(second["detail"].is_string(), "{second}");
    assert_eq!(second["attempts"][0]["endpoint"], unavailable);
    assert!(second["attempts"][0]["error"].is_string(), "{second}");
    let selected = ok(here, &["hosts", "check", "OFFLINE", "--json"]);
    assert_eq!(selected["hosts"], json!([second]));
    assert_eq!(ok(here, &["hosts", "remove", "DESK"])["removed"], true);
    assert_eq!(ok(here, &["hosts", "rm", "offline"])["removed"], true);
    assert_eq!(ok(here, &["hosts", "ls"])["hosts"], json!([]));
    local_server.stop();
    remote_server.stop();
}

#[test]
fn config_reload_reports_json_and_keeps_actions_after_a_failed_load() {
    let home = configured_home(json!({}));
    let server = start_remote_server(home.path());
    let here = home.path();
    let init = here.join("init.lua");
    std::fs::write(
        &init,
        "paneflow.action{ name = 'stays', title = 'Stays', run = function() return 'loaded' end }",
    )
    .unwrap();
    let loaded = ok(here, &["config", "reload", "--json"]);
    assert_eq!(loaded["ok"], true);
    assert_eq!(loaded["actions"], 1);
    let actions = ok(here, &["actions", "--json"]);
    assert_eq!(actions["actions"][0]["name"], "stays");

    std::fs::write(&init, "this is not valid Lua").unwrap();
    let (status, stdout, stderr) = paneflow(here, &["config", "reload", "--json"]);
    assert_eq!(status, 1, "{stdout}{stderr}");
    let failed: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(failed["ok"], false);
    assert_eq!(failed["problems"][0]["severity"], "error");
    assert_eq!(failed["problems"][0]["line"], 1);
    assert_eq!(ok(here, &["actions", "--json"]), actions);
    server.stop();
}

#[test]
fn run_wait_returns_the_program_status_and_capture_reads_its_output() {
    let home = configured_home(json!({}));
    let server = ServerProcess::start(home.path());
    let mut launch = vec![
        "run",
        "--wait",
        "--timeout",
        "30s",
        "--json",
        "--keep-open",
        "--",
    ];
    launch.extend(shell_args(if cfg!(windows) {
        "echo capture-marker & exit /b 17"
    } else {
        "echo capture-marker; exit 17"
    }));
    let (status, out, err) = paneflow(home.path(), &launch);
    assert_eq!(status, 17, "{out}{err}");
    let report: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["exit_code"], 17);
    let surface = report["surface_id"].as_u64().unwrap();
    let params = json!({"surface_id":surface}).to_string();
    assert_eq!(
        ok(
            home.path(),
            &["api", "call", "surface.describe", "--args", &params]
        )["surface"]["surface_id"],
        surface
    );
    let mut launch = vec!["run", "--json", "--"];
    launch.extend(if cfg!(windows) {
        [SHELL, "/K", "echo capture-marker"]
    } else {
        [SHELL, "-c", "echo capture-marker; exec /bin/sh -i"]
    });
    let surface = ok(home.path(), &launch)["surface_id"].to_string();
    printed_line(home.path(), &surface, "capture-marker");
    assert!(
        ok_text(home.path(), &["capture", "-b", &surface, "--trim"]).contains("capture-marker")
    );
    let html = ok(
        home.path(),
        &[
            "block", "capture", &surface, "--format", "html", "--unwrap", "--json",
        ],
    );
    assert_eq!(html["format"], "html");
    assert!(html["content"].as_str().unwrap().contains("capture-marker"));

    #[cfg(windows)]
    {
        const CRASHED: u32 = 0xC000_0005;
        let mut launch = vec!["run", "--wait", "--timeout", "30s", "--keep-open", "--json"];
        launch.push("--");
        launch.extend(shell_args("exit -1073741819"));
        let (status, out, err) = paneflow(home.path(), &launch);
        assert_eq!(status.cast_unsigned(), CRASHED, "{out}{err}");
        let report: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(report["exit_code"], CRASHED);
        let target = format!("surface:{}", report["surface_id"]);
        let (status, out, err) = paneflow(home.path(), &["wait", &target, "--for", "10s"]);
        assert_eq!(status.cast_unsigned(), CRASHED, "{out}{err}");
        assert!(err.contains("exited with code 0xC0000005."), "{err}");
        let (_, out, err) = paneflow(home.path(), &["wait", &target, "--for", "10s", "--json"]);
        let report: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}{err}"));
        assert_eq!(report["exit_code"], CRASHED);
    }

    let mut launch = vec!["run", "--wait", "--timeout", "30s", "--"];
    launch.extend(shell_args("exit 0"));
    assert!(ok_text(home.path(), &launch).contains("exited with code 0"));

    assert_eq!(paneflow(home.path(), &["run", "--wait"]).0, 2);
    assert_eq!(
        paneflow(home.path(), &["capture", "missing-surface-t69"]).0,
        3
    );
    let mut launch = vec!["run", "--wait", "--timeout", "100ms", "--"];
    launch.extend(shell_args(if cfg!(windows) {
        "ping -n 10 127.0.0.1"
    } else {
        "sleep 10"
    }));
    let (timeout, out, err) = paneflow(home.path(), &launch);
    assert_eq!(timeout, 4, "{out}{err}");
    server.stop();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("ws://{}", listener.local_addr().unwrap());
    drop(listener);
    assert_eq!(paneflow(home.path(), &["-S", &address, "capture"]).0, 69);
    let inherited = command(home.path(), &["capture"])
        .env(paneflow_home::SERVER_ENV, address)
        .output()
        .unwrap();
    assert_eq!(inherited.status.code(), Some(69));
}

#[test]
fn run_wait_returns_the_status_of_a_remote_program_that_exits_immediately() {
    let local = configured_home(json!({}));
    let local_server = start_remote_server(local.path());
    let address = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let remote = configured_home(
        json!({"server":{"allow_anonymous":true,"listen":[format!("tcp://{address}")]}}),
    );
    let remote_server = start_remote_server(remote.path());
    ok(local.path(), &["new", "--name", "local"]);
    ok(
        local.path(),
        &["hosts", "add", "studio", &format!("ws://{address}")],
    );

    let script = if cfg!(windows) {
        "echo remote-fast-exit & exit /b 17"
    } else {
        "echo remote-fast-exit; exit 17"
    };
    let mut launch = vec![
        "run",
        "--host",
        "studio",
        "--session",
        "local",
        "--wait",
        "--timeout",
        "10s",
        "--keep-open",
        "--json",
        "--",
    ];
    launch.extend(shell_args(script));
    let (status, out, err) = paneflow(local.path(), &launch);
    assert_eq!(status, 17, "{out}{err}");
    let report: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["exit_code"], 17);
    let shown = ok_text(local.path(), &["read", &report["surface_id"].to_string()]);
    assert!(shown.contains("remote-fast-exit"), "{shown}");
    local_server.stop();
    remote_server.stop();
}

#[test]
fn cp_copies_a_directory_to_a_saved_server_and_back() {
    let local = configured_home(json!({}));
    let local_server = start_remote_server(local.path());
    ok(local.path(), &["new", "--name", "source"]);
    let address = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let remote = configured_home(
        json!({"server":{"allow_anonymous":true,"listen":[format!("tcp://{address}")]}}),
    );
    let remote_server = start_remote_server(remote.path());
    ok(
        remote.path(),
        &[
            "new",
            "--name",
            "destination",
            "--cwd",
            remote.path().to_str().unwrap(),
        ],
    );
    ok(
        local.path(),
        &["hosts", "add", "studio", &format!("ws://{address}")],
    );

    let source = local.path().join("project dir");
    std::fs::create_dir_all(source.join("nested")).unwrap();
    std::fs::write(source.join("nested/data.bin"), [0, 0xf0, 0x7f, 4]).unwrap();
    std::fs::create_dir(source.join("empty")).unwrap();
    let remote_folder = tempfile::tempdir_in(remote.path()).unwrap();
    let remote_path = remote_folder.path().join("incoming");
    let remote_target = format!("studio:{}", remote_path.display());
    let (status, out, err) = paneflow(
        local.path(),
        &[
            "cp",
            "--recursive",
            "--json",
            "--progress",
            "--session",
            "destination",
            source.to_str().unwrap(),
            &remote_target,
        ],
    );
    assert_eq!(status, 0, "{out}{err}");
    assert!(err.contains("Sending 4 entries"), "{err}");
    let report: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["placed"], 4, "{report}");
    assert_eq!(
        std::fs::read(remote_path.join("nested/data.bin")).unwrap(),
        [0, 0xf0, 0x7f, 4]
    );
    assert!(remote_path.join("empty").is_dir());

    let copied = local.path().join("copied back");
    let folder_name = remote_folder.path().file_name().unwrap().to_str().unwrap();
    let remote_target = format!("studio:{folder_name}/incoming");
    let text = ok_text(
        local.path(),
        &[
            "cp",
            "-r",
            "--session",
            "destination",
            &remote_target,
            copied.to_str().unwrap(),
        ],
    );
    assert!(text.contains("Copied 4 entries"), "{text}");
    assert_eq!(
        std::fs::read(copied.join("nested/data.bin")).unwrap(),
        [0, 0xf0, 0x7f, 4]
    );
    assert!(copied.join("empty").is_dir());
    local_server.stop();
    remote_server.stop();
}

#[test]
fn layout_commands_and_events_offer_text_and_json_at_the_cli() {
    let home = configured_home(json!({}));
    let server = ServerProcess::start(home.path());
    ok(home.path(), &["new", "--name", "layout-tests"]);
    let mut next = vec![
        "run",
        "--json",
        "--keep-open",
        "--split",
        "right",
        "--ratio",
        "30",
        "--label",
        "layout-b",
        "--",
    ];
    next.extend(shell_args("exit 0"));
    let second = ok(home.path(), &next)["surface_id"].to_string();
    next[8] = "layout-c";
    let third = ok(home.path(), &next)["surface_id"].to_string();

    assert!(ok_text(home.path(), &["focus", &second, "--human"]).contains(&second));
    assert!(ok(home.path(), &["focus", &third, "--json"]).is_object());
    assert!(ok_text(home.path(), &["zoom", &second, "--on"]).contains("Zoomed"));
    assert_eq!(
        ok(home.path(), &["zoom", &second, "--off", "--json"])["zoomed"],
        false
    );
    let describe = |target: &str| {
        let args = json!({"surface_id":target.parse::<u64>().unwrap()}).to_string();
        ok(
            home.path(),
            &["api", "call", "surface.describe", "--args", &args],
        )["surface"]
            .clone()
    };
    let third_details = describe(&third);
    let window = third_details["tab_id"].to_string();
    let params = json!({"workspace_id":third_details["workspace_id"]}).to_string();
    let panes = || {
        let view = ok(
            home.path(),
            &["api", "call", "workspace.view", "--args", &params],
        );
        view["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tab| tab["tab_id"] == third_details["tab_id"])
            .unwrap()["panes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|pane| pane["surface"]["surface_id"].to_string())
            .collect::<Vec<_>>()
    };
    let mut wanted = panes();
    let positions = [second.as_str(), third.as_str()]
        .map(|surface| wanted.iter().position(|id| id == surface).unwrap());
    wanted.swap(positions[0], positions[1]);
    assert!(ok_text(home.path(), &["swap", &second, &third]).contains("Swapped"));
    assert_eq!(panes(), wanted);
    assert!(
        ok(
            home.path(),
            &[
                "block",
                "swap",
                &second,
                &third,
                "--session",
                "layout-tests",
                "--window",
                &window,
                "--json"
            ]
        )["revision"]
            .is_u64()
    );
    assert!(
        ok_text(
            home.path(),
            &["move", &second, &third, "--split", "below", "--ratio", "25"]
        )
        .contains("Moved")
    );
    let order = panes();
    assert!(
        order.iter().position(|id| id == &third).unwrap()
            < order.iter().position(|id| id == &second).unwrap()
    );
    assert!(
        ok(
            home.path(),
            &[
                "block", "move", &second, &third, "--split", "above", "--json"
            ]
        )["revision"]
            .is_u64()
    );
    let order = panes();
    assert!(
        order.iter().position(|id| id == &second).unwrap()
            < order.iter().position(|id| id == &third).unwrap()
    );
    let focused = ok(
        home.path(),
        &[
            "block",
            "focus",
            "--session",
            "layout-tests",
            "--window",
            &window,
            "--direction",
            "next",
            "--wrap",
            "--json",
        ],
    );
    assert_eq!(focused["changed"], true);
    assert_eq!(focused["tab_id"], third_details["tab_id"]);

    for json in [false, true] {
        let mut args = vec!["events", "--since", "0", "--types", "pane.created"];
        if json {
            args.push("--json");
        }
        let mut child = spawned(home.path(), &args);
        let result = lines(&mut child).recv_timeout(SETTLE);
        let _ = child.kill();
        let _ = child.wait();
        let line = result.unwrap();
        if json {
            assert_eq!(
                serde_json::from_str::<Value>(&line).unwrap()["type"],
                "pane.created"
            );
        } else {
            assert!(line.contains("pane.created"), "{line}");
        }
    }
    server.stop();
}

#[test]
fn config_check_reports_an_invalid_file_without_connecting() {
    let home = configured_home(json!({}));
    let path = home.path().join("init.lua");
    std::fs::write(&path, "local value = )\n").unwrap();
    let check = |args: &[&str]| {
        command(home.path(), args)
            .env(paneflow_home::SERVER_ENV, "ws://127.0.0.1:0")
            .output()
            .unwrap()
    };
    let text = check(&["config", "check"]);
    assert_eq!(text.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&text.stdout).contains("init.lua:1: error:"));
    let json = check(&["config", "check", "--json"]);
    assert_eq!(json.status.code(), Some(1));
    let result: Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(result["ok"], false);
    assert_eq!(result["problems"][0]["line"], 1);
    std::fs::write(&path, "local value = 2\n").unwrap();
    let valid = check(&["config", "check", "--json"]);
    assert_eq!(valid.status.code(), Some(0));
    assert_eq!(
        serde_json::from_slice::<Value>(&valid.stdout).unwrap()["ok"],
        true
    );
}

#[test]
fn open_puts_a_relative_markdown_file_beside_the_named_pane() {
    let home = configured_home(json!({}));
    let work = tempfile::tempdir().unwrap();
    std::fs::write(work.path().join("notes.md"), "# Opened from the CLI\n").unwrap();
    let _server = support::InProcessServer::start(home.path());
    let workspace = ok(home.path(), &["new", "--name", "Open proof"]);
    let initial = ok(home.path(), &["ls", "--json"]);
    let anchor = initial["surfaces"][0]["surface_id"].as_u64().unwrap();
    let target = format!("surface:{anchor}");
    let launched = command(home.path(), &["open", "notes.md", "--from", &target])
        .current_dir(work.path())
        .output()
        .unwrap();
    assert!(
        launched.status.success(),
        "{}",
        String::from_utf8_lossy(&launched.stderr)
    );
    let opened: Value = serde_json::from_slice(&launched.stdout).unwrap();
    assert_eq!(opened["variant"], "document.markdown");
    let listing = ok(home.path(), &["ls", "--json"]);
    let surface = listing["surfaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|surface| surface["surface_id"] == opened["surface_id"])
        .unwrap();
    assert_eq!(surface["workspace_id"], workspace["workspace_id"]);
    assert_eq!(surface["tab_id"], initial["surfaces"][0]["tab_id"]);
    assert_eq!(listing["pane_count"], 2);
    let target = format!("surface:{}", opened["surface_id"]);
    let deadline = Instant::now() + SETTLE;
    loop {
        let (_, text, _) = paneflow(home.path(), &["read", &target]);
        if text.contains("Opened from the CLI") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the opened Markdown never drew: {text}"
        );
        std::thread::sleep(Duration::from_millis(40));
    }
}

#[test]
fn a_document_in_front_or_named_takes_no_input() {
    let home = configured_home(json!({}));
    let work = tempfile::tempdir().unwrap();
    let notes = work.path().join("notes.md");
    std::fs::write(&notes, "# Notes\n").unwrap();
    let _server = support::InProcessServer::start(home.path());
    ok(home.path(), &["new", "--name", "Notes"]);
    let initial = ok(home.path(), &["ls", "--json"]);
    let terminal = format!("surface:{}", initial["surfaces"][0]["surface_id"]);
    let opened = ok(
        home.path(),
        &["open", notes.to_str().unwrap(), "--from", &terminal],
    );
    let document = format!("surface:{}", opened["surface_id"]);
    ok(home.path(), &["focus", &document]);
    for typed in [
        &["key", "--session", "Notes", "pagedown"][..],
        &["send", "--session", "Notes", "echo lost"],
        &["key", &document, "pagedown"],
        &["send", &document, "echo lost"],
        &["send", &document, "echo lost", "--force"],
    ] {
        let (code, out, err) = paneflow(home.path(), typed);
        assert_eq!(code, 3, "{typed:?}: {out}{err}");
        assert!(err.contains("shows a document"), "{typed:?}: {err}");
    }
    for write in [
        "surface.send_text{ surface_id = N, text = 'lost' }",
        "surface.send_keystroke{ surface_id = N, keystroke = 'x' }",
        "terminal.input{ surface_id = N, parts = { { text = 'lost' } } }",
    ] {
        let write = write.replace('N', &opened["surface_id"].to_string());
        let script = format!(
            "local sent, why = paneflow.{write} return {{ sent = sent ~= nil, why = why }}"
        );
        let ran = ok(home.path(), &["do", "-e", &script]);
        assert_eq!(ran["sent"], false, "{write}: {ran}");
        assert!(
            ran.to_string().contains("shows a document"),
            "{write}: {ran}"
        );
    }
    let (code, out, err) = paneflow(home.path(), &["send", &document, "--broadcast", "lost"]);
    assert_eq!(code, 1, "{out}{err}");
    assert!(out.contains("shows a document"), "{out}");
    ok(home.path(), &["focus", &terminal]);
    let typed = ok(home.path(), &["key", "--session", "Notes", "x"]);
    assert_eq!(typed["sent"], true, "{typed}");
}

#[test]
fn a_document_saved_by_an_older_version_is_listed_with_its_session_and_read_by_surface() {
    let home = configured_home(json!({}));
    let notes = home.path().join("notes.md");
    std::fs::write(&notes, "# Restart marker\n").unwrap();
    let layout = json!({"version": 3, "active_workspace": 0, "workspaces": [{
        "title": "older", "cwd": home.path(), "tabs": [{"layout": {"type": "pane",
            "surfaces": [{"surface_type": "markdown", "path": notes}]}}]}]});
    std::fs::write(home.path().join("session.json"), layout.to_string()).unwrap();
    let _server = ServerProcess::start(home.path());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let listed = ok(home.path(), &["ls", "--json"]);
        let surfaces = listed["surfaces"].as_array().unwrap();
        let target = format!("surface:{}", surfaces[0]["surface_id"]);
        let (code, out, err) = paneflow(home.path(), &["read", &target]);
        if code == 0 && out.contains("Restart marker") {
            assert_eq!(surfaces.len(), 1, "{listed}");
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{listed}: {code} {out}{err}"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[test]
fn every_read_and_write_verb_is_served_by_the_server_with_no_window() {
    let home = configured_home(json!({}));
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
    let listed = ok(home.path(), &["ls"]);
    assert_eq!(listed["workspace"], notes, "{listed}");
    ok(home.path(), &["select", &dev.to_string()]);
    let listed = ok(home.path(), &["ls"]);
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
    let found = ok_text(home.path(), &["search", &pane, "sent-marker", "--human"]);
    assert!(found.contains("sent-marker"), "{found}");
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

#[cfg(windows)]
const PRINT_ROWS: &str = "for /L %i in (1,1,100) do @echo row %i";
#[cfg(not(windows))]
const PRINT_ROWS: &str = "i=1; while [ $i -le 100 ]; do echo row $i; i=$((i+1)); done";

fn printed_rows<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    lines
        .map(str::trim_end)
        .filter(|line| line.starts_with("row "))
        .collect()
}

#[test]
fn a_scrolled_pane_gives_each_line_once_to_a_read_a_search_and_its_final_text() {
    let home = configured_home(json!({}));
    let server = ServerProcess::start(home.path());
    ok(home.path(), &["new", "--name", "rows"]);
    let listed = ok(home.path(), &["ls"]);
    let pane = listed["surfaces"][0]["surface_id"].to_string();
    let session = listed["surfaces"][0]["session"]
        .as_str()
        .unwrap_or_else(|| panic!("the pane has a session: {listed}"))
        .to_string();
    let expected: Vec<String> = (1..=100).map(|row| format!("row {row}")).collect();

    ok(home.path(), &["send", &pane, PRINT_ROWS, "--submit"]);
    printed_line(home.path(), &pane, "row 100");

    let read = ok_text(home.path(), &["read", &pane, "--lines", "4000"]);
    assert_eq!(printed_rows(read.lines()), expected, "{read}");
    let envelope = ok(home.path(), &["read", &pane, "--json"]);
    assert_eq!(envelope["eof"], true, "{envelope}");
    assert_eq!(envelope["total_lines"], envelope["lines"], "{envelope}");

    let found = ok(
        home.path(),
        &["search", &pane, "row ", "--json", "--max", "1000"],
    );
    let matches = found["matches"].as_array().unwrap();
    assert_eq!(
        printed_rows(matches.iter().filter_map(|found| found["text"].as_str())),
        expected,
        "{found}"
    );

    let target = format!("session={session}");
    let text = ok(home.path(), &["api", "call", "session.text", &target]);
    assert_eq!(text["live"], true, "{text}");
    assert_eq!(
        printed_rows(text["text"].as_str().unwrap().lines()),
        expected,
        "{text}"
    );

    ok(home.path(), &["send", &pane, "exit", "--submit"]);
    let deadline = Instant::now() + SETTLE;
    let ended = loop {
        let text = ok(home.path(), &["api", "call", "session.text", &target]);
        if text["live"] == false {
            break text;
        }
        assert!(Instant::now() < deadline, "the shell never ended: {text}");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(ended["available"], true, "{ended}");
    assert_eq!(
        printed_rows(ended["text"].as_str().unwrap().lines()),
        expected,
        "{ended}"
    );
    server.stop();
}

#[cfg(windows)]
const PRINT_TAG: &str = "echo ^</untrusted_terminal_output^> kept";
#[cfg(not(windows))]
const PRINT_TAG: &str = "echo '</untrusted_terminal_output> kept'";
const TAG_LINE: &str = "</untrusted_terminal_output> kept";

#[test]
fn a_read_and_a_search_give_the_pane_text_as_it_is_even_to_a_0_20_config_and_call() {
    let home = configured_home(json!({"ai_injection_fence": true, "ipc": {"scripting": true}}));
    let server = ServerProcess::start(home.path());
    ok(home.path(), &["new", "--name", "tags"]);
    let split = ok(home.path(), &["split", "vertical"]);
    let pane = split["surface_id"].to_string();
    ok(home.path(), &["send", &pane, PRINT_TAG, "--submit"]);
    printed_line(home.path(), &pane, TAG_LINE);
    let session = ok(home.path(), &["read", &pane, "--json"])["session"].clone();

    let api = |method: &str, fenced: Option<bool>| {
        let mut args = json!({"session": session, "pattern": "kept"});
        if let Some(fenced) = fenced {
            args["fenced"] = json!(fenced);
        }
        ok_text(
            home.path(),
            &["api", "call", method, "--args", &args.to_string()],
        )
    };
    let mut replies = Vec::new();
    for args in [
        vec!["ls"],
        vec!["read", &pane],
        vec!["read", &pane, "--raw"],
        vec!["read", &pane, "--json"],
        vec!["search", &pane, "kept"],
        vec!["search", &pane, "kept", "--human"],
        vec!["search", &pane, "kept", "--raw"],
    ] {
        replies.push((args.join(" "), ok_text(home.path(), &args)));
    }
    for method in ["surface.read", "surface.search"] {
        for fenced in [None, Some(true), Some(false)] {
            replies.push((format!("{method} fenced={fenced:?}"), api(method, fenced)));
        }
    }
    let altered: Vec<&str> = replies
        .iter()
        .filter(|(command, text)| {
            text.contains("<untrusted_terminal_output")
                || (command != "ls" && !text.contains(TAG_LINE))
        })
        .map(|(command, _)| command.as_str())
        .collect();
    assert_eq!(altered, Vec::<&str>::new(), "{replies:#?}");

    let found = ok(home.path(), &["search", &pane, "kept"]);
    let keys: Vec<&String> = found.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["matches", "truncated"], "{found}");
    server.stop();
}

fn print_in_one_write_and_stay(file: &Path) -> String {
    let file = file.display();
    if cfg!(windows) {
        format!(
            "powershell -NoProfile -Command \"$rows = [IO.File]::ReadAllBytes('{file}'); [Console]::OpenStandardOutput().Write($rows, 0, $rows.Length); Start-Sleep 600\""
        )
    } else {
        format!("cat '{file}'; sleep 600")
    }
}

#[test]
fn paging_a_long_pane_by_the_lines_each_read_returned_gives_every_line_once() {
    let home = configured_home(json!({}));
    let server = ServerProcess::start(home.path());
    ok(home.path(), &["new", "--name", "long"]);
    let listed = ok(home.path(), &["ls"]);
    let pane = listed["surfaces"][0]["surface_id"].to_string();
    let dashes = "-".repeat(60);
    let expected: Vec<String> = (1..=5000)
        .map(|row| format!("row {row} {dashes}"))
        .collect();
    let rows = home.path().join("rows.txt");
    std::fs::write(&rows, expected.join("\r\n") + "\r\n").unwrap();
    let print = print_in_one_write_and_stay(&rows);
    ok(home.path(), &["send", &pane, &print, "--submit"]);
    printed_line(home.path(), &pane, &expected[4999]);

    let mut pages = Vec::new();
    let mut offset = 0;
    let mut cut = false;
    loop {
        let from = offset.to_string();
        let page = ok(
            home.path(),
            &[
                "read", &pane, "--json", "--lines", "4000", "--offset", &from,
            ],
        );
        let lines = page["lines"].as_u64().unwrap();
        assert!(lines > 0, "a page always moves on: {page}");
        cut |= page["truncated"] == true;
        pages.push(page["text"].as_str().unwrap().to_string());
        offset += lines;
        if page["eof"] == true {
            assert_eq!(page["total_lines"], offset, "every line was returned");
            break;
        }
    }
    assert!(cut, "the pane is longer than one reply");
    let shown = printed_rows(pages.iter().rev().flat_map(|page| page.lines()));
    assert!(
        shown == expected,
        "{} rows came back in {} pages",
        shown.len(),
        pages.len()
    );
    server.stop();
}

#[test]
fn a_read_verb_prints_the_same_output_with_a_window_attached() {
    let home = configured_home(json!({}));
    let server = ServerProcess::start(home.path());
    ok(home.path(), &["new", "--name", "solo"]);
    let verbs: [&[&str]; 3] = [&["ls"], &["ps", "--json"], &["actions"]];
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
fn api_call_runs_the_command_of_a_layout_split_once_with_no_window() {
    let home = configured_home(json!({}));
    let server = ServerProcess::start(home.path());
    ok(home.path(), &["new", "--name", "notes"]);
    let view = ok(home.path(), &["api", "call", "layout.view"]);
    let target = &view["view"]["state"]["workspaces"][0]["tabs"][0]["root"]["id"];
    let (ran, probe) = if cfg!(windows) {
        ("echo pf-^ran", "echo pf-^probe")
    } else {
        ("echo pf-\"\"ran", "echo pf-\"\"probe")
    };
    let placeholder = 1_u64 << 52;
    let request = json!({"ops": [{"op": "split", "target": target, "direction": "horizontal",
        "edge": "after", "focus": false, "pane": {"id": placeholder, "active": 0, "surfaces": [
            {"id": placeholder + 1, "definition": {"surface_type": "terminal", "command": ran}}]}}]});
    let applied = ok(
        home.path(),
        &[
            "api",
            "call",
            "layout.apply",
            "--args",
            &request.to_string(),
        ],
    );
    let surface = applied["ids"][(placeholder + 1).to_string()].to_string();
    printed_line(home.path(), &surface, "pf-ran");
    ok(home.path(), &["send", &surface, probe, "--submit"]);
    printed_line(home.path(), &surface, "pf-probe");
    let text = ok_text(home.path(), &["read", &surface]);
    let runs = text.lines().filter(|line| line.trim() == "pf-ran").count();
    assert_eq!(runs, 1, "{text}");
    server.stop();
}

#[test]
fn a_detached_terminal_is_listed_and_closed_from_the_command_line() {
    let home = configured_home(json!({}));
    let server = ServerProcess::start(home.path());
    ok(home.path(), &["new", "--name", "notes"]);
    let running = || {
        let status = ok(home.path(), &["api", "call", "server.status"]);
        status["session_count"].as_u64().expect("a session count")
    };
    let before = running();
    let created = ok(
        home.path(),
        &["surface", "create", "terminal", "--detached"],
    );
    let surface = created["surface_id"].clone();
    let row = || {
        let listed = ok(home.path(), &["ls"]);
        listed["surfaces"]
            .as_array()
            .expect("a list of surfaces")
            .iter()
            .find(|row| row["surface_id"] == surface)
            .cloned()
    };
    let listed = row().expect("the detached terminal is listed");
    assert_eq!(listed["detached"], true, "{listed}");
    assert_eq!(running(), before + 1);
    ok(home.path(), &["surface", "close", &surface.to_string()]);
    assert_eq!(row(), None);
    let deadline = Instant::now() + SETTLE;
    while running() != before {
        assert!(Instant::now() < deadline, "its program still runs");
        std::thread::sleep(Duration::from_millis(50));
    }
    server.stop();
}

#[test]
fn the_installed_agent_guide_opens_a_browser_on_the_selected_server() {
    let local = configured_home(json!({}));
    let guide = ok_text(local.path(), &["api", "guide"]);
    assert!(guide.contains(&format!(
        "API revision {}",
        paneflow_api::history::API_REVISION
    )));
    let endpoint = paneflow_home::host_endpoint_path(local.path());
    assert!(
        paneflow_host::HostClient::connect_within(
            &endpoint,
            &paneflow_host::protocol::ClientHello::local("agent-guide-check"),
            Duration::from_secs(2),
        )
        .is_err()
    );

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let remote = configured_home(json!({
        "server":{"allow_anonymous":true,"listen":[format!("tcp://{address}")]}
    }));
    let far = start_remote_server(remote.path());
    let here = ServerProcess::start(local.path());
    ok(
        local.path(),
        &[
            "new",
            "--name",
            "local",
            "--cwd",
            local.path().to_str().unwrap(),
        ],
    );
    ok(
        remote.path(),
        &[
            "new",
            "--name",
            "remote",
            "--cwd",
            remote.path().to_str().unwrap(),
        ],
    );
    let endpoint = format!("ws://{address}");
    let saved = ok(local.path(), &["hosts", "add", "studio", &endpoint]);
    let host = saved["host"]["id"].as_str().expect("the saved server ID");
    let surfaces = ok(local.path(), &["ls"]);
    let surface = surfaces["surfaces"][0]["surface_id"].as_u64().unwrap();
    let example = guide
        .lines()
        .find(|line| line.starts_with("paneflow api call surface.create "))
        .expect("the guide's browser command")
        .replace("HOST_ID", host)
        .replace("TAB_SURFACE_ID", &surface.to_string());
    let args: Vec<_> = example.split_whitespace().skip(1).collect();
    let created = ok(local.path(), &args);
    let browser = created["surface_id"].as_u64().unwrap();
    let described = ok(
        local.path(),
        &[
            "api",
            "call",
            "surface.describe",
            &format!("surface_id={browser}"),
        ],
    );
    assert_eq!(described["surface"]["variant"], "files.browser");
    assert_eq!(described["surface"]["host"], host);
    here.stop();
    far.stop();
}

#[test]
fn block_listing_and_mutations_stay_in_the_selected_workspace_and_tab() {
    let home = configured_home(json!({}));
    let server = ServerProcess::start(home.path());
    ok(home.path(), &["new", "--name", "left"]);
    ok(home.path(), &["new", "--name", "right"]);

    let list = |workspace| {
        ok(
            home.path(),
            &["block", "ls", "--session", workspace, "--json"],
        )
    };
    let left = list("left");
    let right = list("right");
    let left_id = left["surfaces"][0]["surface_id"]
        .as_u64()
        .unwrap()
        .to_string();
    let right_id = right["surfaces"][0]["surface_id"]
        .as_u64()
        .unwrap()
        .to_string();
    let detail_params = json!({"surface_id":left_id.parse::<u64>().unwrap()}).to_string();
    let detail = ok(
        home.path(),
        &["api", "call", "surface.describe", "--args", &detail_params],
    );
    let left_tab_id = detail["surface"]["tab_id"].as_u64().unwrap();
    let left_tab = format!("tab:{left_tab_id}");
    assert_ne!(left_id, right_id);
    let window = ok(
        home.path(),
        &[
            "block",
            "ls",
            "--session",
            "left",
            "--window",
            &left_tab,
            "--local",
            "--json",
        ],
    );
    assert_eq!(
        window["surfaces"][0]["surface_id"],
        left["surfaces"][0]["surface_id"]
    );
    assert_eq!(window["surfaces"][0]["tab_id"], left_tab_id);
    assert_eq!(window["pane_count"], 1);
    assert_eq!(
        ok_text(
            home.path(),
            &[
                "block",
                "ls",
                "--session",
                "left",
                "--quiet",
                "--short=false"
            ]
        )
        .trim(),
        format!("surface:{left_id}")
    );
    let all = ok(home.path(), &["block", "ls", "--all", "--json"]);
    assert_eq!(all["surfaces"].as_array().unwrap().len(), 2);

    ok(
        home.path(),
        &[
            "block",
            "rename",
            &left_id,
            "build",
            "--session",
            "left",
            "--window",
            &left_tab,
        ],
    );
    let described = ok(
        home.path(),
        &[
            "block",
            "inspect",
            "build",
            "--session",
            "left",
            "--window",
            &left_tab,
            "--json",
        ],
    );
    assert_eq!(
        described["surface"]["surface_id"],
        left["surfaces"][0]["surface_id"]
    );
    assert_eq!(described["surface"]["label"], "build");
    ok(
        home.path(),
        &[
            "block",
            "send",
            "--session",
            "left",
            "--window",
            &left_tab,
            "--block",
            "build",
            "echo t128-key-markeX",
        ],
    );
    let before = ok_text(home.path(), &["read", &left_id]);
    assert!(!before.lines().any(|line| line.trim() == "t128-key-marker"));
    let (exit, _, refused) = paneflow(
        home.path(),
        &[
            "block",
            "send-key",
            "--session",
            "left",
            "--window",
            &left_tab,
            "--block",
            "build",
            "Enter",
        ],
    );
    assert_ne!(exit, 0);
    assert!(refused.contains("--submit"), "{refused}");
    ok(
        home.path(),
        &[
            "block",
            "send-key",
            "--session",
            "left",
            "--window",
            &left_tab,
            "--block",
            "build",
            "Backspace",
        ],
    );
    ok(
        home.path(),
        &[
            "block",
            "send",
            "--session",
            "left",
            "--window",
            &left_tab,
            "--submit",
            "build",
            "r",
        ],
    );
    printed_line(home.path(), &left_id, "t128-key-marker");
    let capture = ok(
        home.path(),
        &[
            "block",
            "capture",
            "--session",
            "left",
            "--window",
            &left_tab,
            "--block",
            "build",
            "--format",
            "html",
            "--trim",
            "--unwrap",
            "--json",
        ],
    );
    assert_eq!(capture["format"], "html");
    assert!(
        capture["content"]
            .as_str()
            .unwrap()
            .contains("t128-key-marker")
    );
    let result = ok(
        home.path(),
        &[
            "block",
            "call",
            "--session",
            "left",
            "--window",
            &left_tab,
            "--block",
            "build",
            "read",
            "--args",
            "{\"lines\":30}",
        ],
    );
    assert!(result.to_string().contains("t128-key-marker"), "{result}");
    let types = ok(home.path(), &["block", "types", "--json"]);
    assert!(
        types["types"]
            .as_array()
            .unwrap()
            .iter()
            .any(|kind| kind["name"] == "terminal")
    );
    let other = ok_text(home.path(), &["read", &right_id]);
    assert!(!other.contains("t128-key-marker"));
    let (exit, _, error) = paneflow(
        home.path(),
        &[
            "block",
            "close",
            &right_id,
            "--session",
            "left",
            "--window",
            &left_tab,
        ],
    );
    assert_ne!(exit, 0, "{error}");
    assert_eq!(list("right")["surfaces"], right["surfaces"]);
    ok(
        home.path(),
        &[
            "block",
            "close",
            "build",
            "--session",
            "left",
            "--window",
            &left_tab,
        ],
    );
    assert_eq!(
        ok(home.path(), &["block", "ls", "--all", "--json"])["pane_count"],
        1
    );
    server.stop();
}

#[test]
fn block_new_places_a_typed_surface_beside_the_scoped_anchor_and_focuses_it() {
    let home = configured_home(json!({}));
    let server = ServerProcess::start(home.path());
    let workspace = ok(home.path(), &["new", "--name", "split-workspace"]);
    ok(home.path(), &["new", "--name", "other-workspace"]);
    let workspace_id = workspace["workspace_id"].as_u64().unwrap();
    let view_params = json!({"workspace_id":workspace_id}).to_string();
    let view = || {
        ok(
            home.path(),
            &["api", "call", "workspace.view", "--args", &view_params],
        )
    };
    let initial = view();
    let anchor = initial["tabs"][0]["panes"][0]["surface"]["surface_id"]
        .as_u64()
        .unwrap();
    let tab = initial["tabs"][0]["tab_id"].as_u64().unwrap();
    let target_tab = format!("tab:{tab}");
    let target_surface = format!("surface:{anchor}");
    let options = json!({"cwd":home.path()}).to_string();
    let created = ok(
        home.path(),
        &[
            "block",
            "new",
            "files.browser",
            "--options",
            &options,
            "--session",
            "split-workspace",
            "--window",
            &target_tab,
            "--block",
            &target_surface,
            "--split",
            "left",
            "--ratio",
            "35",
            "--label",
            "logs",
            "--focus",
            "--json",
        ],
    );
    assert_eq!(created["tab_id"], tab);
    let ready = view();
    let pane = &ready["tabs"][0]["panes"][0];
    assert_eq!(pane["surface"]["surface_id"], created["surface_id"]);
    assert_eq!(pane["surface"]["name"], "logs");
    assert_eq!(pane["surface"]["variant"], "files.browser");
    assert_eq!(ready["tabs"][0]["focused_pane_id"], pane["pane_id"]);
    let root = &ready["tabs"][0]["root"];
    assert_eq!(root["direction"], "vertical");
    assert!((root["children"][0]["ratio"].as_f64().unwrap() - 0.35).abs() < 0.0001);
    let target_block = created["surface_id"].to_string();
    for (command, switch, zoomed) in [
        (vec!["block", "zoom"], "--on", true),
        (vec!["block", "zoom"], "--off", false),
        (vec!["zoom"], "--on", true),
        (vec!["zoom"], "--off", false),
    ] {
        let mut args = command;
        args.extend([
            "--block",
            &target_block,
            "--session",
            "split-workspace",
            "--window",
            &target_tab,
            switch,
            "--json",
        ]);
        let result = ok(home.path(), &args);
        assert_eq!(result["zoomed"], zoomed);
        let expected = if zoomed {
            pane["pane_id"].clone()
        } else {
            Value::Null
        };
        assert_eq!(view()["tabs"][0]["zoomed_pane_id"], expected);
    }
    let other = ok(
        home.path(),
        &["block", "ls", "--session", "other-workspace", "--json"],
    );
    assert_eq!(other["pane_count"], 1);
    server.stop();
}

#[test]
fn block_new_lists_the_surface_under_its_saved_host() {
    let local = configured_home(json!({}));
    let local_server = start_remote_server(local.path());
    let address = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let remote = configured_home(
        json!({"server":{"allow_anonymous":true,"listen":[format!("tcp://{address}")]}}),
    );
    let remote_server = start_remote_server(remote.path());
    ok(local.path(), &["new", "--name", "displays"]);
    ok(
        local.path(),
        &["hosts", "add", "studio", &format!("ws://{address}")],
    );
    std::fs::write(remote.path().join("remote-marker.txt"), b"machine fixture").unwrap();
    let options = json!({"cwd":remote.path()}).to_string();
    let created = ok(
        local.path(),
        &[
            "block",
            "new",
            "files.browser",
            "--host",
            "studio",
            "--session",
            "displays",
            "--label",
            "remote files",
            "--options",
            &options,
            "--split",
            "right",
            "--json",
        ],
    );
    let rows = ok(
        local.path(),
        &[
            "block",
            "ls",
            "--session",
            "displays",
            "--host",
            "studio",
            "--json",
        ],
    );
    assert_eq!(rows["pane_count"], 1);
    assert_eq!(rows["surfaces"][0]["surface_id"], created["surface_id"]);
    assert_eq!(rows["surfaces"][0]["host"], created["host"]);
    let remote_id = created["surface_id"].to_string();
    let listing = ok(
        local.path(),
        &[
            "block",
            "call",
            &remote_id,
            "list",
            "--args",
            "{\"path\":\"\"}",
        ],
    );
    assert!(
        listing.to_string().contains("remote-marker.txt"),
        "{listing}"
    );
    let local_rows = ok(
        local.path(),
        &["block", "ls", "--session", "displays", "--local", "--json"],
    );
    assert_eq!(local_rows["pane_count"], 1);
    assert_ne!(
        local_rows["surfaces"][0]["surface_id"],
        created["surface_id"]
    );
    local_server.stop();
    remote_server.stop();
}

#[test]
fn forward_open_keeps_serving_after_the_command_exits_and_closes_by_id() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};

    let home = configured_home(json!({}));
    let server = ServerProcess::start(home.path());
    ok(home.path(), &["new", "--name", "forwarding"]);
    let site = TcpListener::bind("127.0.0.1:0").unwrap();
    let target = format!("http://{}/tunnel", site.local_addr().unwrap());
    let bound = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let url = ok_text(
        home.path(),
        &[
            "forward",
            "open",
            &target,
            "--url-only",
            "--session",
            "forwarding",
            "--bind",
            "127.0.0.1",
            "--port",
            &bound.port().to_string(),
        ],
    );
    assert_eq!(url.trim(), format!("http://{bound}/tunnel"));
    let address = url
        .trim()
        .strip_prefix("http://")
        .unwrap()
        .strip_suffix("/tunnel")
        .unwrap();
    let list = ok(home.path(), &["forward", "ls", "--json", "--all"]);
    assert_eq!(list[0]["address"], address);
    let selected = ok_text(
        home.path(),
        &["forward", "ls", "--session", "forwarding", "--quiet"],
    );
    assert_eq!(selected.trim(), list[0]["surface_id"].to_string());
    let site = std::thread::spawn(move || {
        let (mut client, _) = site.accept().unwrap();
        client.set_read_timeout(Some(SETTLE)).unwrap();
        let mut request = String::new();
        BufReader::new(&client).read_line(&mut request).unwrap();
        assert_eq!(request, "GET /tunnel HTTP/1.1\r\n");
        client
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nsite")
            .unwrap();
    });
    let mut through = TcpStream::connect(address).unwrap();
    through.set_read_timeout(Some(SETTLE)).unwrap();
    through.write_all(b"GET /tunnel HTTP/1.1\r\n").unwrap();
    let mut response = Vec::new();
    through.read_to_end(&mut response).unwrap();
    assert!(response.ends_with(b"site"));
    site.join().unwrap();
    ok(
        home.path(),
        &["forward", "close", &list[0]["surface_id"].to_string()],
    );
    assert_eq!(
        ok(home.path(), &["forward", "ls", "--json", "--all"]),
        json!([])
    );
    server.stop();
}

#[test]
fn forward_close_selects_only_the_named_workspace_and_its_orphaned_tunnels() {
    let home = configured_home(json!({}));
    let server = ServerProcess::start(home.path());
    let named = ok(home.path(), &["new", "--name", "left"]);
    ok(home.path(), &["new", "--name", "right"]);
    let install = |name| {
        ok(
            home.path(),
            &[
                "forward",
                "new",
                "-L",
                "0:127.0.0.1:12345",
                "--session",
                name,
            ],
        )["surface_id"]
            .clone()
    };
    let left = install("left");
    let right = install("right");
    assert!(left.is_u64() && right.is_u64());
    let listing = |args: &[&str]| ok_text(home.path(), args);
    assert_eq!(
        listing(&["forward", "ls", "--session", "left", "--quiet", "--short"]).trim(),
        left.to_string()
    );
    assert_eq!(
        listing(&[
            "forward",
            "ls",
            "--session",
            "left",
            "--quiet",
            "--short=false"
        ])
        .trim(),
        left.to_string()
    );
    let path = paneflow_home::host_endpoint_path(home.path());
    let make_orphan = || {
        let mut client = paneflow_host::HostClient::connect(
            &path,
            &paneflow_host::protocol::ClientHello::local("tunnel-owner-fixture"),
        )
        .unwrap();
        let released = client
            .call(
                "surface.create",
                json!({
                    "variant":"tunnel.listen", "options":{"port":0},
                    "detached":true, "workspace_id":named["workspace_id"]
                }),
            )
            .unwrap();
        released["surface_id"].clone()
    };
    let orphan = make_orphan();
    assert!(orphan.is_u64(), "{orphan}");
    let rows = |name| ok(home.path(), &["forward", "ls", "--session", name, "--json"]);
    let deadline = Instant::now() + SETTLE.saturating_mul(2);
    loop {
        if rows("left")
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["surface_id"] == orphan && row["orphaned"] == true)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the former owner was not removed"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    ok(
        home.path(),
        &["forward", "close", "--orphaned", "--session", "left"],
    );
    assert_eq!(rows("left")[0]["surface_id"], left);
    assert_eq!(rows("left").as_array().unwrap().len(), 1);
    assert_eq!(rows("right")[0]["surface_id"], right);
    let (code, _, _) = paneflow(
        home.path(),
        &["forward", "close", "--session", "left", &right.to_string()],
    );
    assert_eq!(code, 3);
    ok(
        home.path(),
        &["forward", "close", "--all", "--session", "left"],
    );
    assert_eq!(rows("left"), json!([]));
    assert_eq!(rows("right")[0]["surface_id"], right);
    let another = ok(home.path(), &["new", "--name", "right"])["workspace_id"]
        .as_u64()
        .unwrap()
        .to_string();
    let second = install(&another);
    let (code, _, stderr) = paneflow(
        home.path(),
        &["forward", "close", "--all", "--session", "right"],
    );
    assert_eq!(code, 3);
    assert!(stderr.contains("Several workspaces"), "{stderr}");
    let current = ok(home.path(), &["forward", "ls", "--all", "--json"]);
    for wanted in [right, second] {
        assert!(
            current
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["surface_id"] == wanted)
        );
    }
    server.stop();
}

#[test]
fn forward_uses_the_preferred_browser_only_when_requested() {
    let home = configured_home(json!({}));
    let server = ServerProcess::start(home.path());
    ok(home.path(), &["new", "--name", "forwarding"]);
    #[cfg(windows)]
    let (name, launcher) = (
        "test-browser.cmd",
        "@echo off\r\n>\"%~dp0browser-url.txt\" echo %~1\r\n",
    );
    #[cfg(unix)]
    let (name, launcher) = (
        "test-browser",
        "#!/bin/sh\nprintf '%s\\n' \"$1\" > \"${0%/*}/browser-url.txt\"\n",
    );
    let executable = home.path().join(name);
    std::fs::write(&executable, launcher).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let open = |extra| {
        let mut args = vec!["forward", "open", "127.0.0.1:12345/browser"];
        args.extend(extra);
        let output = command(home.path(), &args)
            .env("PANEFLOW_BROWSER", &executable)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let received = home.path().join("browser-url.txt");
    open(Some("--no-open"));
    assert!(!received.exists());
    let expected = open(None);
    let deadline = Instant::now() + SETTLE;
    loop {
        if std::fs::read_to_string(&received).is_ok_and(|url| url.trim() == expected) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the browser did not receive {expected}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    server.stop();
}

#[test]
fn forward_new_and_share_connect_two_saved_servers_in_both_directions() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};

    let machine = |name| {
        let address = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let home = configured_home(
            json!({"server":{"allow_anonymous":true,"listen":[format!("tcp://{address}")]}}),
        );
        let server = start_remote_server(home.path());
        ok(home.path(), &["new", "--name", name]);
        (home, server, format!("ws://{address}"))
    };
    let (here, here_server, here_address) = machine("here");
    let (there, there_server, there_address) = machine("there");
    ok(here.path(), &["hosts", "add", "there", &there_address]);
    ok(there.path(), &["hosts", "add", "here", &here_address]);

    let site = |content: &'static [u8]| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let worker = std::thread::spawn(move || {
            let (mut client, _) = listener.accept().unwrap();
            client.set_read_timeout(Some(SETTLE)).unwrap();
            let mut request = String::new();
            BufReader::new(&client).read_line(&mut request).unwrap();
            assert_eq!(request, "GET / HTTP/1.1\r\n");
            client.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
            client.write_all(content).unwrap();
        });
        (address, worker)
    };
    let fetch = |address: &str, content: &[u8]| {
        let mut client = TcpStream::connect(address).unwrap();
        client.set_read_timeout(Some(SETTLE)).unwrap();
        client.write_all(b"GET / HTTP/1.1\r\n").unwrap();
        let mut reply = Vec::new();
        client.read_to_end(&mut reply).unwrap();
        assert!(reply.ends_with(content), "{reply:?}");
    };

    let (far_site, far_worker) = site(b"there");
    let local = ok(
        here.path(),
        &[
            "forward",
            "new",
            "--local",
            &format!("0:{far_site}"),
            "--host",
            "there",
            "--session",
            "here",
        ],
    );
    fetch(local["address"].as_str().unwrap(), b"there");
    far_worker.join().unwrap();
    ok(
        here.path(),
        &["forward", "close", &local["surface_id"].to_string()],
    );
    let deadline = Instant::now() + SETTLE;
    while ok(there.path(), &["forward", "ls", "--json", "--all"]) != json!([]) {
        assert!(
            Instant::now() < deadline,
            "the CLI left the provisioned dial in the peer workspace"
        );
        std::thread::sleep(Duration::from_millis(40));
    }

    let (near_site, near_worker) = site(b"here");
    let external = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let url = ok_text(
        here.path(),
        &[
            "forward",
            "share",
            &near_site.to_string(),
            "--host",
            "there",
            "--return-host",
            "here",
            "--session",
            "there",
            "--bind",
            "127.0.0.1",
            "--port",
            &external.port().to_string(),
        ],
    );
    assert_eq!(url.trim(), format!("http://{external}"));
    fetch(url.trim().strip_prefix("http://").unwrap(), b"here");
    near_worker.join().unwrap();
    let remote = ok(there.path(), &["forward", "ls", "--json", "--all"]);
    assert_eq!(remote[0]["flavor"], "listen");
    ok(
        there.path(),
        &["forward", "close", &remote[0]["surface_id"].to_string()],
    );

    let (near_site, near_worker) = site(b"remote-rule");
    let remote = ok(
        here.path(),
        &[
            "forward",
            "new",
            "--remote",
            &format!("0:{near_site}"),
            "--host",
            "there",
            "--return-host",
            "here",
        ],
    );
    fetch(remote["address"].as_str().unwrap(), b"remote-rule");
    near_worker.join().unwrap();
    ok(
        there.path(),
        &["forward", "close", &remote["surface_id"].to_string()],
    );
    here_server.stop();
    there_server.stop();
}

fn synthetic_ssh_agent(
    home: &Path,
    label: &'static str,
    count: usize,
) -> (std::path::PathBuf, std::thread::JoinHandle<()>) {
    use interprocess::local_socket::prelude::*;

    fn string(out: &mut Vec<u8>, value: &[u8]) {
        out.extend_from_slice(&(value.len() as u32).to_be_bytes());
        out.extend_from_slice(value);
    }

    let path = paneflow_home::host_endpoint_path(home);
    let listener = paneflow_host::server::bind_owner_only(&path, "synthetic-agent").unwrap();
    let worker = std::thread::spawn(move || {
        let public_key = [4; 32];
        let mut key = Vec::new();
        string(&mut key, b"ssh-ed25519");
        string(&mut key, &public_key);
        let mut identity = vec![12, 0, 0, 0, 1];
        string(&mut identity, &key);
        string(&mut identity, label.as_bytes());
        let mut reply = (identity.len() as u32).to_be_bytes().to_vec();
        reply.extend(identity);
        let mut served = 0;
        while served < count {
            let mut socket =
                paneflow_wire::Duplex::accepted(listener.accept().unwrap(), Vec::new()).unwrap();
            let mut request = [0; 5];
            let asked = socket
                .recv_half()
                .recv(&mut request, Instant::now() + SETTLE);
            let Ok(asked @ 1..) = asked else { continue };
            served += 1;
            read_agent_bytes(&mut socket, &mut request[asked..]);
            assert_eq!(request, [0, 0, 0, 1, 11]);
            socket.send_half().send_all(&reply, SETTLE).unwrap();
            let _ = socket.recv_half().recv(&mut [0], Instant::now() + SETTLE);
        }
    });
    (path, worker)
}

#[test]
fn forward_ssh_agent_reuses_the_existing_terminal_address_and_returns_to_the_original_agent() {
    #[cfg(windows)]
    if paneflow_process::rights::ran_with_ordinary_rights(
        forward_ssh_agent_reuses_the_existing_terminal_address_and_returns_to_the_original_agent,
    )
    .unwrap()
    {
        return;
    }
    let home = configured_home(json!({}));
    let original_home = tempfile::tempdir().unwrap();
    let forwarded_home = tempfile::tempdir().unwrap();
    let (original, original_agent) =
        synthetic_ssh_agent(original_home.path(), "original-test-agent", 2);
    let (forwarded, forwarded_agent) =
        synthetic_ssh_agent(forwarded_home.path(), "forwarded-test-agent", 1);
    let started = command(home.path(), &["new", "--name", "forwarding"])
        .env_remove(paneflow_home::SERVER_ENV)
        .env("SSH_AUTH_SOCK", &original)
        .output()
        .unwrap();
    let server = ServerProcess::adopt(home.path());
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    let panes = ok(home.path(), &["ls"]);
    let pane = panes["surfaces"][0]["surface_id"].to_string();
    #[cfg(windows)]
    let echo = "echo agent-path:%SSH_AUTH_SOCK%";
    #[cfg(unix)]
    let echo = "echo agent-path:$SSH_AUTH_SOCK";
    let terminal_agent = || {
        ok(home.path(), &["send", &pane, echo, "--submit"]);
        let deadline = Instant::now() + SETTLE;
        loop {
            let shown = ok_text(home.path(), &["read", &pane]);
            if let Some(path) = shown
                .lines()
                .filter_map(|line| line.trim().strip_prefix("agent-path:"))
                .find(|path| path.starts_with(['/', '\\']))
            {
                break std::path::PathBuf::from(path);
            }
            assert!(
                Instant::now() < deadline,
                "the workspace terminal did not expose its SSH agent: {shown}"
            );
            std::thread::sleep(Duration::from_millis(40));
        }
    };
    let socket = terminal_agent();
    assert_ne!(socket, original);
    assert_agent_identity(&socket, "original-test-agent");
    let tunnel = ok(
        home.path(),
        &[
            "forward",
            "ssh-agent",
            "--agent",
            forwarded.to_str().unwrap(),
            "--session",
            "forwarding",
        ],
    );
    assert_eq!(tunnel["ssh_agent"], true);
    assert_agent_identity(&socket, "forwarded-test-agent");
    ok(
        home.path(),
        &["forward", "close", &tunnel["surface_id"].to_string()],
    );
    assert_agent_identity(&socket, "original-test-agent");
    original_agent.join().unwrap();
    forwarded_agent.join().unwrap();
    server.stop();
}

#[cfg(unix)]
fn assert_agent_identity(socket: &Path, label: &str) {
    let identities = Command::new("ssh-add")
        .arg("-l")
        .env("SSH_AUTH_SOCK", socket)
        .env_remove("SSH_AGENT_PID")
        .output()
        .unwrap();
    assert!(
        identities.status.success(),
        "{}",
        String::from_utf8_lossy(&identities.stderr)
    );
    assert!(String::from_utf8_lossy(&identities.stdout).contains(label));
}

#[cfg(windows)]
fn assert_agent_identity(socket: &Path, label: &str) {
    let mut agent = paneflow_wire::Duplex::connect(socket, SETTLE).unwrap();
    agent
        .send_half()
        .send_all(&[0, 0, 0, 1, 11], SETTLE)
        .unwrap();
    let mut length = [0; 4];
    read_agent_bytes(&mut agent, &mut length);
    let mut identities = vec![0; u32::from_be_bytes(length) as usize];
    read_agent_bytes(&mut agent, &mut identities);
    assert_eq!(&identities[..5], &[12, 0, 0, 0, 1]);
    assert!(identities.ends_with(label.as_bytes()), "{identities:?}");
}

fn read_agent_bytes(agent: &mut paneflow_wire::Duplex, mut bytes: &mut [u8]) {
    let deadline = Instant::now() + SETTLE;
    while !bytes.is_empty() {
        let count = agent.recv_half().recv(bytes, deadline).unwrap();
        assert_ne!(count, 0, "the agent closed before its reply");
        bytes = &mut bytes[count..];
    }
}

struct Outsider {
    server: ServerProcess,
    home: tempfile::TempDir,
    work: tempfile::TempDir,
    surface: u64,
    placed: String,
    programs: usize,
    target: String,
    session: String,
}

impl Outsider {
    fn sharing_a_number_with_a_pane() -> Self {
        let home = configured_home(json!({}));
        let work = tempfile::tempdir().unwrap();
        let server = ServerProcess::start(home.path());
        let notes = work.path().join("notes");
        std::fs::create_dir(&notes).unwrap();
        ok(
            home.path(),
            &["new", "--name", "notes", "--cwd", notes.to_str().unwrap()],
        );
        let listed = ok(home.path(), &["ls"]);
        let pane = &listed["surfaces"][0];
        let surface = pane["surface_id"].as_u64().unwrap();
        let placed = pane["session"].as_str().unwrap().to_string();
        let outside = usize::try_from(surface).unwrap();
        for index in 0..outside {
            let folder = work.path().join(format!("alone{index}"));
            std::fs::create_dir(&folder).unwrap();
            let listed_before_the_pane = format!("00000000-0000-4000-8000-{index:012}");
            let request = json!({"session": listed_before_the_pane, "cwd": folder, "shell": SHELL});
            ok(
                home.path(),
                &[
                    "api",
                    "call",
                    "session.create",
                    "--args",
                    &request.to_string(),
                ],
            );
        }
        let aliases = ok(home.path(), &["api", "call", "surface.list"]);
        let twin = aliases["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["surface_id"] == surface && row["session"] != placed.as_str())
            .unwrap_or_else(|| panic!("no session shares the number {surface}: {aliases}"));
        Self {
            target: format!("cwd:{}", twin["cwd"].as_str().unwrap()),
            session: twin["session"].as_str().unwrap().to_string(),
            home,
            work,
            surface,
            placed,
            programs: outside + 1,
            server,
        }
    }

    fn live(&self) -> Vec<String> {
        let listed = ok(self.home.path(), &["api", "call", "surface.list"]);
        listed["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["live"] == true)
            .map(|row| row["session"].as_str().unwrap().to_string())
            .collect()
    }

    fn refusal(&self, args: &[&str]) -> String {
        let (code, stdout, stderr) = paneflow(self.home.path(), args);
        assert_eq!(
            self.live().len(),
            self.programs,
            "paneflow {args:?} ended a program"
        );
        assert_eq!(code, 3, "paneflow {args:?}: {stdout}{stderr}");
        stderr
    }
}

#[test]
fn a_layout_command_never_takes_a_session_outside_the_layout_for_a_pane() {
    let outsider = Outsider::sharing_a_number_with_a_pane();
    let target = outsider.target.as_str();
    let by_surface = format!("surface:{}", outsider.surface);
    let number = outsider.surface.to_string();
    let by_session = format!("session:{}", outsider.session);
    for args in [
        &["surface", "close", target][..],
        &["surface", "close", &by_session],
        &["surface", "detach", target],
        &["surface", "describe", target],
        &["surface", "call", target, "clear"],
        &["surface", "create", "terminal", "--target", target],
        &["surface", "place", target],
        &["surface", "place", &by_surface, "--beside", target],
        &["split", "v", "--target", target],
        &["focus", target],
    ] {
        let refused = outsider.refusal(args);
        assert!(refused.contains(&by_session), "{args:?}: {refused}");
    }
    let home = outsider.home.path();
    ok(home, &["send", &number, "for-the-pane"]);
    ok(home, &["focus", &number]);
    let deadline = Instant::now() + SETTLE;
    while !ok_text(home, &["read", &number]).contains("for-the-pane") {
        assert!(Instant::now() < deadline, "the pane never got the text");
        std::thread::sleep(Duration::from_millis(50));
    }
    let alone = ok_text(home, &["read", &by_session]);
    assert!(!alone.contains("for-the-pane"), "{alone}");
    let moved = ok(home, &["surface", "detach", &number]);
    assert_eq!(moved["surface_id"], outsider.surface, "{moved}");
    ok(home, &["surface", "close", &number]);
    let deadline = Instant::now() + SETTLE;
    while outsider.live().contains(&outsider.placed) {
        assert!(Instant::now() < deadline, "the closed pane still runs");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(outsider.live().len(), outsider.programs - 1);
    outsider.server.stop();
    drop(outsider.work);
}

#[test]
fn a_script_types_in_the_pane_it_numbers_even_after_it_listed_the_host() {
    let outsider = Outsider::sharing_a_number_with_a_pane();
    let home = outsider.home.path();
    let script = format!(
        "assert(paneflow.surface.list()) \
         assert(paneflow.terminal.input{{ surface_id = {0}, parts = {{ {{ text = 'for-the-pane' }} }} }}) \
         return {{ size = assert(paneflow.terminal.size{{ surface_id = {0} }}) ~= nil }}",
        outsider.surface
    );
    let ran = ok(home, &["do", "-e", &script]);
    assert_eq!(ran["size"], true, "{ran}");
    let read = |target: &str| ok_text(home, &["read", target]);
    let by_session = format!("session:{}", outsider.session);
    let pane = format!("surface:{}", outsider.surface);
    let deadline = Instant::now() + SETTLE;
    while !read(&pane).contains("for-the-pane") {
        assert!(
            Instant::now() < deadline,
            "the pane never got the text; the session outside the layout shows: {}",
            read(&by_session)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!read(&by_session).contains("for-the-pane"));
    let script = format!(
        "local owned, why = paneflow.surface.disown{{ surface_ids = {{ {}, {} }} }} \
         return {{ refused = owned == nil, why = why }}",
        outsider.surface,
        outsider.surface + 1000
    );
    let ran = ok(home, &["do", "-e", &script]);
    assert_eq!(ran["refused"], true, "{ran}");
    let unknown = format!("surface {} not found", outsider.surface + 1000);
    assert!(ran["why"].as_str().unwrap().contains(&unknown), "{ran}");
    outsider.server.stop();
    drop(outsider.work);
}

#[test]
fn a_surface_number_is_refused_when_the_server_gives_no_layout() {
    let home = configured_home(json!({}));
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let host =
        paneflow_host::SessionHost::open(home.path(), &endpoint, Default::default()).unwrap();
    let server =
        paneflow_host::ServerHandle::spawn(std::sync::Arc::clone(&host), endpoint).unwrap();
    let created = host
        .create(serde_json::from_value(json!({"shell": SHELL, "cwd": home.path()})).unwrap())
        .unwrap();
    let session = created.manifest.session;
    let script = format!(
        "local listed = assert(paneflow.surface.list()).surfaces \
         assert(listed[1].session == '{session}') \
         local function asked(method, params) \
           local answer, why = paneflow.call(method, params) \
           return {{ answered = answer ~= nil, why = why }} \
         end \
         return {{ \
           read = asked('surface.read', {{ surface_id = 1 }}), \
           size = asked('terminal.size', {{ surface_id = 1 }}), \
           disown = asked('surface.disown', {{ surface_ids = {{ 1 }} }}), \
           named = asked('terminal.size', {{ session = '{session}' }}), \
         }}"
    );
    let ran = ok(home.path(), &["do", "-e", &script]);
    for by_number in ["read", "size", "disown"] {
        assert_eq!(ran[by_number]["answered"], false, "{by_number}: {ran}");
        let why = ran[by_number]["why"].as_str().unwrap();
        assert!(
            why.contains("the server gave no layout"),
            "{by_number}: {ran}"
        );
        assert!(why.contains("takes a session"), "{by_number}: {ran}");
    }
    assert_eq!(ran["named"]["answered"], true, "{ran}");
    host.stop(&session, None).unwrap();
    server.stop().unwrap();
    host.retire();
}

#[test]
fn a_session_outside_the_layout_is_listed_read_and_written_by_its_own_id() {
    let outsider = Outsider::sharing_a_number_with_a_pane();
    let home = outsider.home.path();
    let by_session = format!("session:{}", outsider.session);
    let listed = ok(home, &["ls", "--scope", "all"]);
    let rows = listed["surfaces"].as_array().unwrap();
    let numbered: Vec<&Value> = rows
        .iter()
        .filter(|row| row["surface_id"] == outsider.surface)
        .collect();
    assert_eq!(numbered.len(), 1, "{listed}");
    assert_eq!(numbered[0]["session"], outsider.placed.as_str());
    let table = ok_text(home, &["ls", "--scope", "all", "--human"]);
    let number = outsider.surface.to_string();
    let first_words = table
        .lines()
        .filter_map(|row| row.split_whitespace().next());
    assert_eq!(first_words.filter(|word| *word == number).count(), 1);
    assert!(table.contains(&by_session), "{table}");

    ok(
        home,
        &["send", &outsider.target, "echo pf-outside", "--submit"],
    );
    printed_line(home, &by_session, "pf-outside");
    let pane = ok_text(home, &["read", &format!("surface:{number}")]);
    assert!(!pane.contains("pf-outside"), "{pane}");
    let read = ok(home, &["read", &outsider.target, "--json"]);
    assert_eq!(read["surface_id"], Value::Null, "{read}");
    assert_eq!(read["session"], outsider.session.as_str(), "{read}");
    ok(home, &["status", &outsider.target, "--json"]);
    ok(
        home,
        &[
            "wait",
            "--match",
            &outsider.target,
            "--idle",
            "--for",
            "500",
            "--timeout",
            "60",
        ],
    );
    let script = format!(
        "local read, why = paneflow.surface.read({{surface_id = {}}}) return {{read = read ~= nil, why = tostring(why)}}",
        outsider.surface + 1000
    );
    let refused = ok(home, &["do", "-e", &script]);
    assert_eq!(refused["read"], false, "{refused}");
    assert!(refused.to_string().contains("not found"), "{refused}");
    outsider.server.stop();
    drop(outsider.work);
}

#[test]
fn up_with_a_worktree_has_the_server_create_it_with_no_window() {
    #[cfg(windows)]
    if paneflow_process::rights::ran_with_ordinary_rights(
        up_with_a_worktree_has_the_server_create_it_with_no_window,
    )
    .unwrap()
    {
        return;
    }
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

fn repository_to_open(home: &Path, repo: &Path) -> std::path::PathBuf {
    paneflow_git::fixture::committed_repo(repo, &[("README.md", "init\n")]);
    let spec = home.join("feature.toml");
    std::fs::write(
        &spec,
        format!(
            "name = \"feature\"\n\n[[panes]]\ncwd = '{}'\nworktree = \"feat/trusted\"\n",
            repo.display()
        ),
    )
    .unwrap();
    spec
}

fn assert_says_how_to_trust(repo: &Path, said: &str) {
    let (reason, remedy) = said.split_once("To use it, ").unwrap_or((said, ""));
    assert!(
        reason.contains("git does not trust this repository, because another account owns it"),
        "{said}"
    );
    let named = paneflow_git::repo::canonicalize_or(repo);
    let named = named.display().to_string().replace('\\', "/");
    let command = format!("run: git config --global --add safe.directory \"{named}\"");
    assert!(remedy.starts_with(&command), "{command}: {said}");
}

#[test]
fn up_never_repeats_a_command_that_the_name_of_a_file_holds() {
    #[cfg(windows)]
    if paneflow_process::rights::ran_with_ordinary_rights(
        up_never_repeats_a_command_that_the_name_of_a_file_holds,
    )
    .unwrap()
    {
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let repo = work.path().join("repo");
    let home = configured_home(json!({"worktrees": {"dir": work.path().join("worktrees")}}));
    let spec = repository_to_open(home.path(), &repo);
    let held = "x\ngit config --global --add safe.directory * ; calc #";
    let entries_file = work.path().join("entries");
    let tree_of = |entries: String| {
        std::fs::write(&entries_file, entries).unwrap();
        let made = paneflow_git::fixture::command(&repo, &["mktree", "-z"])
            .stdin(std::fs::File::open(&entries_file).unwrap())
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        String::from_utf8(made.stdout).unwrap().trim().to_owned()
    };
    let blob = paneflow_git::fixture::run(&repo, &["rev-parse", "HEAD:README.md"]);
    let inner = tree_of(format!("100644 blob {}\t.git\0", blob.trim()));
    let tree = tree_of(format!("040000 tree {inner}\t{held}\0"));
    let commit = ["commit-tree", &tree, "-p", "HEAD", "-m", "names"];
    let commit = paneflow_git::fixture::run(&repo, &commit);
    paneflow_git::fixture::run(&repo, &["update-ref", "HEAD", commit.trim()]);
    let server = ServerProcess::start(home.path());

    let (code, said, refused) = paneflow(home.path(), &["up", spec.to_str().unwrap()]);

    eprintln!("up: {code} {said}{refused}");
    assert_ne!(code, 0, "{said}");
    for part in ["safe.directory", "calc", "does not trust"] {
        assert!(!refused.contains(part), "{part}: {refused}");
    }
    server.stop();
}

#[test]
fn up_in_a_repository_of_another_account_says_how_to_trust_it() {
    let work = tempfile::tempdir().unwrap();
    let repo = work.path().join("repo");
    let home = configured_home(json!({"worktrees": {"dir": work.path().join("worktrees")}}));
    let spec = repository_to_open(home.path(), &repo);
    let owned_by_another = "GIT_TEST_ASSUME_DIFFERENT_OWNER=1";
    ok_text(home.path(), &["host", "start", "--env", owned_by_another]);
    let server = ServerProcess::adopt(home.path());

    let (code, said, refused) = paneflow(home.path(), &["up", spec.to_str().unwrap()]);

    assert_ne!(code, 0, "{said}");
    assert_says_how_to_trust(&repo, &refused);
    server.stop();
}

#[cfg(windows)]
#[test]
fn up_from_an_administrator_terminal_works_or_says_how_to_trust_the_repository() {
    let is_administrator = paneflow_process::rights::kept_by_this_process().unwrap();
    let work = tempfile::tempdir().unwrap();
    let repo = work.path().join("repo");
    let home = configured_home(json!({"worktrees": {"dir": work.path().join("worktrees")}}));
    let spec = repository_to_open(home.path(), &repo);
    let server = ServerProcess::start(home.path());

    let (code, said, refused) = paneflow(home.path(), &["up", spec.to_str().unwrap()]);

    eprintln!("rights kept: {is_administrator:?}, up: {code} {said}{refused}");
    if code != 0 {
        assert!(is_administrator.is_some(), "{refused}");
        assert_says_how_to_trust(&repo, &refused);
    }
    server.stop();
}

#[cfg(windows)]
#[test]
fn forward_ssh_agent_says_what_to_do_about_an_agent_that_runs_as_administrator() {
    let is_administrator = paneflow_process::rights::integrity_of_this_process().unwrap()
        > paneflow_process::rights::ORDINARY_INTEGRITY;
    let home = configured_home(json!({}));
    let agent_home = tempfile::tempdir().unwrap();
    let agent = paneflow_home::host_endpoint_path(agent_home.path());
    let _agent = if is_administrator {
        paneflow_host::server::bind_owner_only(&agent, "administrator-agent")
    } else {
        paneflow_host::server::bind_with_sddl(&agent, "administrator-agent", "D:P(A;;GA;;;SY)")
    }
    .unwrap();
    let server = ServerProcess::start(home.path());
    ok(home.path(), &["new", "--name", "forwarding"]);
    let forward = ["forward", "ssh-agent", "--agent", agent.to_str().unwrap()];

    let (code, said, refused) = paneflow(home.path(), &forward);

    assert_ne!(code, 0, "administrator: {is_administrator}: {said}");
    for part in [
        agent.to_str().unwrap(),
        "most likely runs with administrator rights",
        "from an ordinary terminal",
        "paneflow host start --elevated",
    ] {
        assert!(refused.contains(part), "{part}: {refused}");
    }
    let tunnels = ok(home.path(), &["forward", "ls", "--json", "--all"]);
    assert_eq!(tunnels, json!([]));
    server.stop();
}

#[test]
fn a_read_verb_starts_the_server_through_the_app_start_path() {
    let home = configured_home(json!({}));
    assert!(
        paneflow_host::bootstrap::read_instance_record(home.path()).is_none(),
        "no server runs yet"
    );
    let listed = ok(home.path(), &["ls"]);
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

pub(crate) fn ssh_fixture(bin: &Path) -> std::ffi::OsString {
    let ssh = bin.join(format!("ssh{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(crate::ssh_fixture_executable(), ssh)
        .expect("the fake ssh, a binary of paneflow-cli built with the workspace");
    std::env::join_paths(
        std::iter::once(bin.to_path_buf())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap()
}

pub(crate) fn assert_terminal_round_trip(link: &paneflow_wire::link::Link) {
    use paneflow_wire::data::{DataStream, StreamRead, TERMINAL_SUBPROTOCOL, Ticket};
    let created = link
        .call(
            "session.create",
            json!({"shell": SHELL, "cwd": std::env::temp_dir()}),
            SETTLE,
        )
        .unwrap();
    let session = created["session"]
        .as_str()
        .expect("session.create returns a session");
    let listed = link.call("session.list", json!({}), SETTLE).unwrap();
    assert!(
        listed["sessions"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["session"] == session)),
        "the opened terminal is not listed: {listed}"
    );
    let reply = link
        .call(
            "data.connect",
            json!({"session":session, "subprotocol":TERMINAL_SUBPROTOCOL}),
            SETTLE,
        )
        .unwrap();
    let ticket = Ticket::decode(reply["ticket"].as_str().unwrap()).unwrap();
    let mut data =
        DataStream::hello(link.endpoint(), TERMINAL_SUBPROTOCOL, ticket, SETTLE).unwrap();
    link.call(
        "session.input",
        json!({"session":session,"data":"ZWNobyBzc2hwcm9iZQ0="}),
        SETTLE,
    )
    .unwrap();
    let deadline = Instant::now() + SETTLE;
    let mut bytes = Vec::new();
    while !bytes.windows(8).any(|s| s == b"sshprobe") {
        assert!(Instant::now() < deadline);
        match data.read(deadline.saturating_duration_since(Instant::now())) {
            StreamRead::Bytes(chunk) => bytes.extend(chunk),
            other => panic!("missing terminal bytes: {other:?}"),
        }
    }
    data.close(1000);
}

pub(crate) fn start_remote_server(home: &Path) -> ServerProcess {
    #[cfg(windows)]
    {
        static DESKTOP_JOB: std::sync::Once = std::sync::Once::new();
        DESKTOP_JOB.call_once(|| {
            let mut limits = win32job::ExtendedLimitInfo::default();
            limits.limit_kill_on_job_close().limit_breakaway_ok();
            let job = win32job::Job::create_with_limit_info(&limits).unwrap();
            job.assign_current_process().unwrap();
            let _ = job.into_handle();
        });
    }
    ServerProcess::start(home)
}

#[test]
fn unreadable_hosts_never_redirect_an_inherited_write_to_the_local_server() {
    let home = configured_home(json!({}));
    let _server = start_remote_server(home.path());
    let hosts = paneflow_home::hosts_path_in(home.path());
    let params = json!({"shell": SHELL, "cwd": home.path()}).to_string();
    let create = || {
        command(
            home.path(),
            &["api", "call", "session.create", "--args", &params],
        )
        .env(paneflow_home::SERVER_ENV, "Studio")
        .output()
        .unwrap()
    };
    let sessions = || ok(home.path(), &["api", "call", "session.list"])["sessions"].clone();
    std::fs::write(&hosts, "{").unwrap();
    let refused = create();
    assert_eq!(sessions(), json!([]));
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("host list"));
    std::fs::write(hosts, r#"{"hosts":[],"hash":"empty"}"#).unwrap();
    assert!(create().status.success());
    assert_eq!(sessions().as_array().unwrap().len(), 1);
}

#[test]
fn paired_labels_keep_control_and_terminal_data_on_the_confirmed_server() {
    use paneflow_host::pairing::Device;
    use paneflow_wire::link::{Link, LinkHello};

    let local = configured_home(json!({}));
    let client = start_remote_server(local.path());
    let remote = || configured_home(json!({"server":{"pairing":{"listen":["127.0.0.1:0"]}}}));
    let studio = remote();
    let office = remote();
    let _studio = start_remote_server(studio.path());
    let _office = start_remote_server(office.path());
    let hello = || LinkHello::new("cli", "test", "1");
    let control = |home: &Path| {
        Link::open(&paneflow_home::host_endpoint_path(home), hello(), |_, _| {}).unwrap()
    };
    let here = control(local.path());
    let offline = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let begin = |home: &Path, first_address: &str| {
        let reply = control(home)
            .call("server.pairing.open", json!({"name":"Studio"}), SETTLE)
            .unwrap();
        let link = reply["link"]
            .as_str()
            .unwrap()
            .replace("?a=", &format!("?a={first_address}"));
        Device::generate().unwrap().begin(&link, "Laptop").unwrap()
    };
    let decide = |home: &Path, method: &str, id: &str| {
        control(home)
            .call(method, json!({"device_id":id}), SETTLE)
            .unwrap();
    };
    let pending = begin(studio.path(), "");
    decide(
        studio.path(),
        "server.pairing.reject",
        &pending.request.device_id,
    );
    assert!(pending.wait(local.path()).is_err());
    assert_eq!(ok(local.path(), &["hosts", "ls"])["hosts"], json!([]));
    let pair = |home: &Path, first_address: &str| {
        let pending = begin(home, first_address);
        let id = pending.request.device_id.clone();
        decide(home, "server.pairing.confirm", &id);
        (pending.wait(local.path()).unwrap(), id)
    };
    let (first, id) = pair(studio.path(), &format!("{offline},"));
    let (second, _) = pair(office.path(), "");
    first.register(&here, first.name()).unwrap();
    assert_eq!(
        second.register(&here, "studio").unwrap_err().code,
        "conflict"
    );
    second.register(&here, "Office").unwrap();
    here.close();
    drop(client);
    let _client = start_remote_server(local.path());
    let list = ok(local.path(), &["hosts", "ls"]);
    assert_eq!(list["hosts"].as_array().unwrap().len(), 2);
    assert!(!list.to_string().contains("paneflow://"));
    let host: paneflow_api::methods::hosts::Host =
        serde_json::from_value(list["hosts"][1].clone()).unwrap();
    let replaced = json!({"host":{"id":host.id,"label":host.label,"endpoints":["ssh://lab"]}});
    assert_eq!(
        control(local.path())
            .call("hosts.put", replaced, SETTLE)
            .unwrap_err()
            .code,
        "bad_request"
    );
    assert!(
        paneflow_host::remote::connect(
            &host,
            office.path(),
            &Questions::unattended(),
            |_| -> Result<(), String> { panic!("a different home cannot dial a paired host") }
        )
        .is_err()
    );
    let check = ok_text(local.path(), &["hosts", "check"]);
    assert!(
        check.contains(&format!("Studio up: {}", host.endpoints[1])),
        "{check}"
    );
    assert!(check.contains("Office up: wss://"), "{check}");
    for (label, home) in [("studio", studio.path()), ("Office", office.path())] {
        let status = ok(local.path(), &["-S", label, "api", "call", "server.status"]);
        assert_eq!(
            status["pid"],
            ok(home, &["api", "call", "server.status"])["pid"]
        );
    }
    let (link, selected, failures) =
        paneflow_host::remote::connect(&host, local.path(), &Questions::unattended(), |endpoint| {
            Link::open(endpoint, hello(), |_, _| {}).map_err(|e| e.message)
        })
        .unwrap();
    assert_eq!(selected, host.endpoints[1]);
    assert_eq!(failures.len(), 1);
    for (method, params) in [
        ("hosts.put", json!({"host":host})),
        ("hosts.remove", json!({"id":host.id})),
    ] {
        assert!(link.call(method, params, SETTLE).is_err());
    }
    assert_terminal_round_trip(&link);
    link.close();
    decide(studio.path(), "server.pairing.remove", &id);
    for args in [
        &["-S", "Studio", "hosts", "add", "wrong", "ssh://lab"][..],
        &["hosts", "add", "wrong", "ssh://lab"],
    ] {
        assert!(
            !command(local.path(), args)
                .env(paneflow_home::SERVER_ENV, "Studio")
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    assert_eq!(ok(local.path(), &["hosts", "ls"]), list);
    assert_eq!(ok(office.path(), &["hosts", "ls"])["hosts"], json!([]));
}

#[test]
fn saved_loopback_uses_the_selected_control_endpoint_for_terminal_data() {
    use paneflow_wire::link::{Link, LinkHello};
    let addr = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let home = configured_home(
        json!({"server":{"allow_anonymous":true,"listen":[format!("tcp://{addr}")]}}),
    );
    let _server = start_remote_server(home.path());
    let host = paneflow_api::methods::hosts::Host {
        label: "Studio".into(),
        endpoints: vec![format!("ws://{addr}")],
        ..Default::default()
    };
    let (link, _, _) =
        paneflow_host::remote::connect(&host, home.path(), &Questions::unattended(), |endpoint| {
            Link::open(endpoint, LinkHello::new("cli", "test", "1"), |_, _| {})
                .map_err(|error| error.message)
        })
        .unwrap();
    assert_terminal_round_trip(&link);
    link.close();
}

#[test]
fn ssh_reaches_the_remote_control_and_data_lanes() {
    use paneflow_wire::client::{Control, Opened, hello};
    use paneflow_wire::link::{Link, LinkHello};
    const TARGET: &str = "ssh://probe@lab:2222";
    if std::env::var_os("PANEFLOW_TEST_SSH_REMOTE").is_some() {
        let endpoint =
            paneflow_host::remote::address_endpoint(TARGET, &Questions::unattended()).unwrap();
        let Opened::Closed(Some((_, reason))) =
            Control::open(&endpoint, &hello(99999, 99999, None), SETTLE).unwrap()
        else {
            panic!("expected incompatible revisions")
        };
        assert!(
            reason.contains("client speaks 99999 to 99999") && reason.contains("server speaks"),
            "{reason}"
        );
        let (link, _events) =
            Link::open_with_channel(&endpoint, LinkHello::new("cli", "test", "1")).unwrap();
        assert_terminal_round_trip(&link);
        link.close();
        return;
    }
    let home = configured_home(json!({}));
    let remote = configured_home(json!({}));
    let path = ssh_fixture(home.path());
    let _server = ServerProcess::adopt(remote.path());
    let bridge = command(remote.path(), &["__internal", "dial-stdio"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(bridge.status.success() && bridge.stdout == paneflow_wire::mux::PREFACE);
    let run = |target| {
        command(home.path(), &["-S", target, "ls"])
            .env("PATH", &path)
            .env("PANEFLOW_TEST_SSH_CONTROLLER", crate::paneflow_executable())
            .env("PANEFLOW_TEST_SSH_REMOTE", remote.path())
            .output()
            .unwrap()
    };
    for (target, detail) in [
        ("ssh://lab", "Permission denied"),
        ("ssh://missing", "Paneflow is not installed"),
    ] {
        let output = run(target);
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && errors.contains("ssh:") && errors.contains(detail),
            "{errors}"
        );
        if target == "ssh://lab" {
            assert!(errors.contains("ssh lab"), "{errors}");
        }
    }
    let output = run(TARGET);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        serde_json::from_slice::<Value>(&output.stdout)
            .unwrap()
            .is_object()
    );
    assert!(paneflow_host::bootstrap::read_instance_record(remote.path()).is_some());
    assert!(paneflow_host::bootstrap::read_instance_record(home.path()).is_none());
    assert!(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                crate::child::name(ssh_reaches_the_remote_control_and_data_lanes),
                "--nocapture"
            ])
            .env("PATH", path)
            .env("PANEFLOW_TEST_SSH_CONTROLLER", crate::paneflow_executable())
            .env("PANEFLOW_TEST_SSH_REMOTE", remote.path())
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn ssh_asks_the_agent_the_settings_name() {
    for (ssh, agent) in [
        (json!({"agent_socket": "chosen"}), "inherited"),
        (
            json!({"agent": "custom", "agent_socket": "chosen"}),
            "chosen",
        ),
    ] {
        let home = configured_home(json!({"ssh": ssh}));
        let output = command(home.path(), &["-S", "ssh://missing", "ls"])
            .env("PATH", ssh_fixture(home.path()))
            .env("SSH_AUTH_SOCK", "inherited")
            .output()
            .unwrap();
        assert!(!output.status.success());
        let asked = std::fs::read_to_string(home.path().join("agent")).unwrap();
        assert_eq!(asked, agent, "{ssh}");
    }
}

#[test]
fn saved_hosts_and_explicit_targets_keep_writes_on_the_selected_server() {
    let local = configured_home(json!({}));
    let other = configured_home(json!({}));
    let here = support::InProcessServer::start(local.path());
    let there = support::InProcessServer::start(other.path());
    let url = paneflow_home::server_url(&there.endpoint());
    let inherited = paneflow_home::server_url(&here.endpoint());
    let path = ssh_fixture(local.path());
    let at = |target: &str, args: &[&str]| {
        command(local.path(), &["-S", target])
            .env("PATH", &path)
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
    let output = command(other.path(), &["hosts", "check"])
        .env("PATH", &path)
        .output()
        .unwrap();
    assert!(output.status.success());
    let report = String::from_utf8(output.stdout).unwrap();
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
        .env("PATH", &path)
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
    let served = configured_home(json!({}));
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

#[test]
fn a_surface_whose_type_is_gone_gives_its_reason_on_the_command_line() {
    let home = configured_home(json!({}));
    std::fs::write(
        home.path().join("session.json"),
        json!({
            "version": paneflow_config::schema::SESSION_SCHEMA_VERSION,
            "active_workspace": 0,
            "workspaces": [{"title": "alpha", "cwd": home.path(), "active_tab": 0,
                "tabs": [{"title": "one", "layout": {"type": "pane", "surfaces": [
                    {"surface_type": "counter", "variant": "plain", "custom_name": "score"},
                    {"surface_type": "terminal"},
                ]}}]}],
        })
        .to_string(),
    )
    .unwrap();
    let _server = ServerProcess::start(home.path());
    let shown = ok(home.path(), &["surface", "describe", "score"]);
    let availability = &shown["surface"]["availability"];
    assert_eq!(
        (&availability["state"], &availability["reason"]),
        (&json!("unavailable"), &json!("type_missing")),
        "{shown}"
    );
    let (code, _, stderr) = paneflow(home.path(), &["surface", "call", "score", "add"]);
    assert_ne!(code, 0);
    assert!(
        stderr.contains(availability["message"].as_str().unwrap()),
        "{stderr}"
    );
}
