use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

use crate::cli_headless::{command, configured_home};
use crate::support::InProcessServer;

const SHELL: &str = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
const SHELL_EVAL: &str = if cfg!(windows) { "/C" } else { "-c" };

fn run(mut command: Command) -> Output {
    command.output().unwrap()
}

fn successful(output: Output) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}{stderr}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn json_call(home: &Path, args: &[&str]) -> Value {
    successful(run(command(home, args)))
}

fn api(home: &Path, method: &str, params: Value) -> Value {
    json_call(
        home,
        &["api", "call", method, "--args", &params.to_string()],
    )
}

#[test]
fn t144_run_places_the_program_in_the_named_tab_and_delivers_cwd_env_label_and_focus() {
    let home = configured_home(json!({}));
    let home = home.path();
    let _server = InProcessServer::start(home);
    let cwd = home.join("t144-run-cwd");
    std::fs::create_dir(&cwd).unwrap();
    let workspace = json_call(home, &["new", "--name", "run-target"])["workspace_id"].clone();
    let other = json_call(home, &["new", "--name", "run-other"])["workspace_id"].clone();
    let view = || api(home, "workspace.view", json!({"workspace_id": workspace}));
    let original = view();
    let tab = format!("tab:{}", original["tabs"][0]["tab_id"]);
    let anchor = format!(
        "surface:{}",
        original["tabs"][0]["panes"][0]["surface"]["surface_id"]
    );
    let script = if cfg!(windows) {
        r"echo path=%CD% & echo supplied=%PF_T144_EXPLICIT% & echo inherited=%PF_T144_COPY% & if not defined PF_T144_UNSET echo reset=unset"
    } else {
        r#"printf 'path=%s\nsupplied=%s\ninherited=%s\nreset=%s\n' "$PWD" "$PF_T144_EXPLICIT" "$PF_T144_COPY" "${PF_T144_UNSET-unset}""#
    };
    let args = [
        "run",
        "--session",
        "run-target",
        "--window",
        &tab,
        "--block",
        &anchor,
        "--split",
        "right",
        "--ratio",
        "35",
        "--cwd",
        cwd.to_str().unwrap(),
        "--shell",
        "none",
        "--env",
        "PF_T144_EXPLICIT=value=with=equals",
        "--env",
        "PF_T144_COPY",
        "--env",
        "PF_T144_UNSET=previous",
        "--env",
        "PF_T144_UNSET",
        "--label",
        "Run target",
        "--focus",
        "--wait",
        "--keep-open",
        "--json",
        "--",
        SHELL,
        SHELL_EVAL,
        script,
    ];
    let mut launch = command(home, &args);
    launch
        .env("PF_T144_COPY", "from-caller")
        .env_remove("PF_T144_UNSET");
    let created = successful(run(launch));
    assert_eq!(created["exit_code"], 0);

    let observed = view();
    let tab_view = &observed["tabs"][0];
    let surface = &tab_view["panes"][1]["surface"];
    assert_eq!(surface["surface_id"], created["surface_id"]);
    assert_eq!(surface["name"], "Run target");
    assert_eq!(tab_view["focused_pane_id"], tab_view["panes"][1]["pane_id"]);
    assert_eq!(tab_view["root"]["direction"], "vertical");
    assert!((tab_view["root"]["children"][1]["ratio"].as_f64().unwrap() - 0.35).abs() < 0.0001);
    let output = run(command(home, &["read", &created["surface_id"].to_string()]));
    let shown = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{shown}");
    for wanted in [
        "t144-run-cwd",
        "supplied=value=with=equals",
        "inherited=from-caller",
        "reset=unset",
    ] {
        assert!(shown.contains(wanted), "{shown}");
    }

    let misplaced = run(command(
        home,
        &[
            "run",
            "--session",
            "run-other",
            "--window",
            &tab,
            "--block",
            &anchor,
            "--split",
            "left",
            "--",
            SHELL,
            SHELL_EVAL,
            "exit 0",
        ],
    ));
    assert_eq!(misplaced.status.code(), Some(3), "{misplaced:?}");
    assert_eq!(view()["tabs"][0]["panes"].as_array().unwrap().len(), 2);
    assert_eq!(
        api(home, "workspace.view", json!({"workspace_id": other}))["tabs"][0]["panes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn t144_run_rejects_interactive_startup_when_the_shell_is_none() {
    let home = configured_home(json!({}));
    let _server = InProcessServer::start(home.path());
    let opposed = run(command(
        home.path(),
        &[
            "run",
            "--interactive",
            "--shell",
            "none",
            "--",
            SHELL,
            SHELL_EVAL,
            "exit 0",
        ],
    ));
    assert!(!opposed.status.success());
    let error = String::from_utf8_lossy(&opposed.stderr);
    assert!(error.contains("cannot read shell startup files"), "{error}");
    assert_eq!(
        api(home.path(), "session.list", json!({}))["sessions"],
        json!([])
    );
}

#[test]
fn t144_split_shares_command_options_and_keeps_the_historical_direction() {
    let home = configured_home(json!({}));
    let home = home.path();
    let _server = InProcessServer::start(home);
    let workspace = json_call(home, &["new", "--name", "split-target"])["workspace_id"].clone();
    let view = || api(home, "workspace.view", json!({"workspace_id": workspace}));
    let initial = view();
    let tab = format!("tab:{}", initial["tabs"][0]["tab_id"]);
    let anchor = format!(
        "surface:{}",
        initial["tabs"][0]["panes"][0]["surface"]["surface_id"]
    );
    let mut common = vec![
        "split",
        "--session",
        "split-target",
        "--window",
        &tab,
        "--block",
        &anchor,
        "--split",
        "below",
        "--ratio",
        "40",
        "--cwd",
        home.to_str().unwrap(),
        "--shell",
        "none",
        "--env",
        "PF_T144_SPLIT=split-marker",
        "--label",
        "A split command",
        "--focus",
        "false",
        "--wait",
        "--keep-open",
        "--json",
        "--",
        SHELL,
        SHELL_EVAL,
    ];
    common.push(if cfg!(windows) {
        "echo %PF_T144_SPLIT%"
    } else {
        "echo $PF_T144_SPLIT"
    });
    let created = json_call(home, &common);
    let observed = view();
    let tab_view = &observed["tabs"][0];
    let split = &tab_view["panes"][1]["surface"];
    assert_eq!(split["surface_id"], created["surface_id"]);
    assert_eq!(split["name"], "A split command");
    assert_eq!(
        tab_view["focused_pane_id"],
        initial["tabs"][0]["focused_pane_id"]
    );
    assert_eq!(tab_view["root"]["direction"], "horizontal");
    assert!((tab_view["root"]["children"][1]["ratio"].as_f64().unwrap() - 0.4).abs() < 0.0001);
    let printed = run(command(home, &["read", &created["surface_id"].to_string()]));
    assert!(printed.status.success(), "{printed:?}");
    assert!(String::from_utf8_lossy(&printed.stdout).contains("split-marker"));
    let legacy = run(command(home, &["split", "v", "--target", &anchor]));
    assert!(legacy.status.success(), "{legacy:?}");
    assert_eq!(view()["tabs"][0]["panes"].as_array().unwrap().len(), 3);
}

#[test]
fn t144_do_reads_arguments_from_stdin_and_reports_scoped_context() {
    let home = configured_home(json!({}));
    let home = home.path();
    let _server = InProcessServer::start(home);
    std::fs::write(
        home.join("init.lua"),
        "paneflow.action{ name = 'report', title = 'Report', args = { item = 'string' }, run = function(ctx, args)
            return { workspace = ctx.workspace_id, surface = ctx.surface_id, origin = ctx.origin, item = args.item }
        end }",
    ).unwrap();
    json_call(home, &["config", "reload", "--json"]);
    let workspace = json_call(home, &["new", "--name", "script-target"])["workspace_id"].clone();
    json_call(home, &["new", "--name", "script-other"]);
    let view = api(home, "workspace.view", json!({"workspace_id": workspace}));
    let id = view["tabs"][0]["panes"][0]["surface"]["surface_id"].clone();
    let block = format!("surface:{id}");
    let args = [
        "do",
        "--session",
        "script-target",
        "--block",
        &block,
        "--origin",
        "palette",
        "--args",
        "-",
        "report",
    ];
    let mut child = command(home, &args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"item":"from-stdin"}"#)
        .unwrap();
    let result = successful(child.wait_with_output().unwrap());
    assert_eq!(
        result,
        json!({"workspace":workspace,"surface":id,"origin":"palette","item":"from-stdin"})
    );
    let result = json_call(
        home,
        &[
            "do",
            "--session",
            "script-target",
            "--block",
            &block,
            "--origin",
            "key",
            "-e",
            "local c = paneflow.ctx return {workspace=c.workspace_id,surface=c.surface_id,origin=c.origin}",
        ],
    );
    assert_eq!(
        result,
        json!({"workspace":workspace,"surface":id,"origin":"key"})
    );

    let rejected = run(command(
        home,
        &[
            "do",
            "--session",
            "script-other",
            "--block",
            &block,
            "report",
            "item=wrong workspace",
        ],
    ));
    assert_eq!(rejected.status.code(), Some(3), "{rejected:?}");
    assert!(rejected.stdout.is_empty(), "{rejected:?}");
    let stdin_conflict = run(command(home, &["do", "--args", "-", "-"]));
    assert_eq!(stdin_conflict.status.code(), Some(1), "{stdin_conflict:?}");
    assert!(String::from_utf8_lossy(&stdin_conflict.stderr).contains("not both"));
}

#[test]
fn t144_wait_returns_the_completed_program_payload_within_its_selected_scope() {
    let home = configured_home(json!({}));
    let home = home.path();
    let _server = InProcessServer::start(home);
    let workspace = json_call(home, &["new", "--name", "wait-target"])["workspace_id"].clone();
    json_call(home, &["new", "--name", "wait-other"]);
    let init = api(home, "workspace.view", json!({"workspace_id": workspace}));
    let tab = format!("tab:{}", init["tabs"][0]["tab_id"]);
    let output = run(command(
        home,
        &[
            "run",
            "--session",
            "wait-target",
            "--window",
            &tab,
            "--wait",
            "--keep-open",
            "--json",
            "--",
            SHELL,
            SHELL_EVAL,
            if cfg!(windows) {
                "exit /b 17"
            } else {
                "exit 17"
            },
        ],
    ));
    assert_eq!(output.status.code(), Some(17), "{output:?}");
    let created: Value = serde_json::from_slice(&output.stdout).unwrap();
    let target = format!("surface:{}", created["surface_id"]);
    let wait = run(command(
        home,
        &[
            "wait",
            &target,
            "--session",
            "wait-target",
            "--window",
            &tab,
            "--for",
            "10s",
            "--json",
        ],
    ));
    assert_eq!(wait.status.code(), Some(17), "{wait:?}");
    let report: Value = serde_json::from_slice(&wait.stdout).unwrap();
    assert_eq!(report["id"], created["surface_id"]);
    assert_eq!(report["session"], created["session"]);
    assert_eq!(report["status"], "exited");
    assert_eq!(report["exit_code"], 17);
    let denied = run(command(
        home,
        &["wait", &target, "--session", "wait-other", "--for", "10s"],
    ));
    assert_eq!(denied.status.code(), Some(3), "{denied:?}");
    let open = run(command(
        home,
        &["wait", &tab, "--session", "wait-target", "--for", "1ms"],
    ));
    assert_eq!(open.status.code(), Some(4), "{open:?}");
}
