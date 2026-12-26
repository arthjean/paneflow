use std::path::Path;
use std::process::Output;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::cli_headless::{command, configured_home};
use crate::support::InProcessServer;

fn run(home: &Path, args: &[&str]) -> Output {
    command(home, args).output().unwrap()
}

fn text(home: &Path, args: &[&str]) -> String {
    let output = run(home, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn json_result(home: &Path, args: &[&str]) -> Value {
    serde_json::from_str(&text(home, args)).unwrap()
}

fn workspace(home: &Path, name: &str) -> Value {
    json_result(home, &["new", "--name", name])
}

fn window(home: &Path, session: &str, name: &str) -> Value {
    json_result(
        home,
        &["window", "new", name, "--session", session, "--json"],
    )
}

fn view(home: &Path, workspace: &Value, window: &Value) -> Value {
    let args = json!({"workspace_id": workspace["workspace_id"]}).to_string();
    json_result(home, &["api", "call", "workspace.view", "--args", &args])["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tab| tab["tab_id"] == *window)
        .expect("the requested tab remains in the workspace")
        .clone()
}

fn surface(tab: &Value) -> String {
    tab["panes"][0]["surface"]["surface_id"].to_string()
}

fn program(home: &Path, session: &str, window: &str, command: &[&str]) -> Value {
    let mut args = vec![
        "run",
        "--session",
        session,
        "--window",
        window,
        "--shell",
        "none",
        "--keep-open",
        "--split",
        "right",
        "--json",
        "--",
    ];
    args.extend_from_slice(command);
    json_result(home, &args)
}

fn await_capture(home: &Path, args: &[&str], marker: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let captured = json_result(home, args);
        if captured["content"].as_str().unwrap().contains(marker) {
            return captured;
        }
        assert!(Instant::now() < deadline, "{marker:?} not in {captured}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn capture_reads_only_the_requested_tab_and_applies_formats_trim_and_wrapping() {
    let root = configured_home(json!({}));
    let home = root.path();
    let _server = InProcessServer::start(home);
    workspace(home, "alpha");
    workspace(home, "beta");
    let alpha = window(home, "alpha", "shared-name");
    let beta = window(home, "beta", "shared-name");
    let beta_other = window(home, "beta", "other-tab");
    let line = format!("wrap-start-{}-wrap-end", "0123456789".repeat(32));

    let write = |workspace: &str, tab: &Value, first: &str, long: &str, marker: &str| {
        let window = tab["tab_id"].to_string();
        if cfg!(windows) {
            let script = format!(
                "[Console]::Write(([string][char]27) + '[31m{first}' + ([string][char]27) + '[0m   ' + [Environment]::NewLine + '{long}' + [Environment]::NewLine + '{marker}' + [Environment]::NewLine); [System.Threading.Thread]::Sleep(-1)"
            );
            program(
                home,
                workspace,
                &window,
                &["powershell.exe", "-NoProfile", "-Command", &script],
            )
        } else {
            let script = format!(
                "printf '\\033[31m%s\\033[0m   \\n%s\\n%s\\n' '{first}' '{long}' '{marker}'; exec sleep 120"
            );
            program(home, workspace, &window, &["/bin/sh", "-c", &script])
        }
    };
    write("alpha", &alpha, "alpha-only", "empty", "alpha-ready");
    write("beta", &beta_other, "other-only", "empty", "other-ready");
    let expected = write("beta", &beta, "<trim>&", &line, "beta-ready");
    let scope = ["--session", "beta", "--window", "shared-name", "--json"];
    let capture = |format: &str, options: &[&str]| {
        let mut args = vec!["capture", "--format", format];
        args.extend_from_slice(&scope);
        args.extend_from_slice(options);
        await_capture(home, &args, "beta-ready")
    };
    let raw = capture("text", &[]);
    assert_eq!(raw["target"], expected["surface_id"]);
    let raw = raw["content"].as_str().unwrap();
    assert!(!raw.contains("alpha-only") && !raw.contains("other-only"));
    assert!(!raw.contains(&line));
    assert!(
        raw.lines().any(|row| row.starts_with("<trim>&   ")),
        "{raw:?}"
    );

    let trim = capture("text", &["--trim", "--unwrap"]);
    let mut alias = vec!["block", "capture", "--trim", "--unwrap"];
    alias.extend_from_slice(&scope);
    assert_eq!(await_capture(home, &alias, "beta-ready"), trim);
    let trim = trim["content"].as_str().unwrap();
    assert!(trim.lines().any(|row| row == "<trim>&"), "{trim:?}");
    assert!(trim.contains(&line), "{trim:?}");
    let html = capture("html", &["--trim", "--unwrap"]);
    assert_eq!(html["format"], "html");
    assert!(
        html["content"]
            .as_str()
            .unwrap()
            .contains("&lt;trim&gt;&amp;"),
        "{html}"
    );
    let vt = capture("vt", &[]);
    assert_eq!(vt["format"], "vt");
    assert!(vt["content"].as_str().unwrap().contains("\u{1b}["), "{vt}");
}

#[test]
fn focus_wrap_and_scoped_pane_changes_match_the_workspace_view() {
    let root = configured_home(json!({}));
    let home = root.path();
    let _server = InProcessServer::start(home);
    let alpha = workspace(home, "alpha");
    let beta = workspace(home, "beta");
    let alpha_tab = window(home, "alpha", "shared-name");
    let beta_tab = window(home, "beta", "shared-name");
    let other = window(home, "beta", "other-tab");
    let beta_id = beta_tab["tab_id"].to_string();
    let first = surface(&view(home, &beta, &beta_tab["tab_id"]));
    let right = program(
        home,
        "beta",
        &beta_id,
        if cfg!(windows) {
            &["cmd.exe", "/D", "/C", "exit 0"]
        } else {
            &["/bin/sh", "-c", "exit 0"]
        },
    );
    let right = right["surface_id"].to_string();
    let original_other = view(home, &beta, &other["tab_id"])["root"].clone();
    let original_alpha = view(home, &alpha, &alpha_tab["tab_id"])["root"].clone();
    let tab = || view(home, &beta, &beta_tab["tab_id"]);

    text(
        home,
        &[
            "focus",
            &right,
            "--session",
            "beta",
            "--window",
            "shared-name",
        ],
    );
    let focused = tab()["focused_pane_id"].clone();
    let next = [
        "focus",
        "--session",
        "beta",
        "--window",
        "shared-name",
        "--direction",
        "next",
        "--json",
    ];
    assert_eq!(json_result(home, &next)["changed"], false);
    assert_eq!(tab()["focused_pane_id"], focused);
    let mut wrapped = next.to_vec();
    wrapped.push("--wrap");
    let reply = json_result(home, &wrapped);
    assert_eq!(reply["surface_id"].to_string(), first);
    let shown = tab();
    assert_eq!(
        shown["focused_pane_id"],
        shown["root"]["children"][0]["node"]["pane_id"]
    );

    let before = tab()["root"].clone();
    for action in ["move", "swap"] {
        for (session, window) in [("alpha", "shared-name"), ("beta", "other-tab")] {
            let out = run(
                home,
                &[
                    action,
                    &first,
                    &right,
                    "--session",
                    session,
                    "--window",
                    window,
                ],
            );
            assert!(!out.status.success(), "{action} accepted the wrong scope");
        }
    }
    assert_eq!(tab()["root"], before);

    text(
        home,
        &[
            "move",
            &first,
            &right,
            "--split",
            "below",
            "--ratio",
            "25",
            "--session",
            "beta",
            "--window",
            "shared-name",
        ],
    );
    let moved = tab();
    let children = moved["root"]["children"].as_array().unwrap();
    assert_eq!(children.len(), 2);
    assert_eq!(children[0]["ratio"].as_f64(), Some(0.75));
    assert_eq!(children[1]["ratio"].as_f64(), Some(0.25));
    assert_eq!(surface(&moved), right);
    text(
        home,
        &[
            "swap",
            &first,
            &right,
            "--session",
            "beta",
            "--window",
            "shared-name",
        ],
    );
    assert_eq!(surface(&tab()), first);
    text(
        home,
        &[
            "block",
            "move",
            &first,
            &right,
            "--split",
            "below",
            "--ratio",
            "25",
            "--session",
            "beta",
            "--window",
            "shared-name",
        ],
    );
    let alias = tab();
    assert_eq!(surface(&alias), right);
    assert_eq!(alias["root"]["children"][1]["ratio"].as_f64(), Some(0.25));
    assert_eq!(
        view(home, &alpha, &alpha_tab["tab_id"])["root"],
        original_alpha
    );
    assert_eq!(view(home, &beta, &other["tab_id"])["root"], original_other);
}
