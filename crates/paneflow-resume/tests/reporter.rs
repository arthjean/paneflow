#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const RESUME: &str = env!("CARGO_BIN_EXE_paneflow-resume");
const TOKEN: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG";
const PAYLOAD: &str = r#"{"conversationId":"89169f59-ed6b-4397-b314-c3cea259fb35","cwd":"/tmp"}"#;

fn reporter(slug: &str, log: &Path, env: &[(&str, &str)]) -> Output {
    let mut command = Command::new(RESUME);
    command
        .args(["program-resume", slug])
        .env("PANEFLOW_HOOK_LOG", log)
        .env_remove("OSC7577_TOKEN")
        .env_remove("PANEFLOW_AI_PID")
        .env_remove("PANEFLOW_HOST_ENDPOINT")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in env {
        command.env(key, value);
    }
    let mut child = command.spawn().unwrap();
    let _ = child.stdin.take().unwrap().write_all(PAYLOAD.as_bytes());
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    output
}

fn log_of(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[test]
fn without_a_pane_token_the_reporter_exits_cleanly_and_writes_nothing() {
    let directory = tempfile::TempDir::new().unwrap();
    let log = directory.path().join("hook.log");
    reporter("antigravity", &log, &[]);
    assert_eq!(
        log_of(&log),
        "paneflow-resume: program-resume: no report: no pane token\n"
    );
}

#[test]
fn without_a_shim_pid_or_with_one_off_the_ancestry_nothing_is_reported() {
    let directory = tempfile::TempDir::new().unwrap();
    let log = directory.path().join("hook.log");
    reporter("antigravity", &log, &[("OSC7577_TOKEN", TOKEN)]);
    let mut unrelated = Command::new(RESUME)
        .args(["program-resume", "antigravity"])
        .env("OSC7577_TOKEN", TOKEN)
        .env_remove("PANEFLOW_HOOK_LOG")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    reporter(
        "antigravity",
        &log,
        &[
            ("OSC7577_TOKEN", TOKEN),
            ("PANEFLOW_AI_PID", &unrelated.id().to_string()),
        ],
    );
    reporter(
        "antigravity",
        &log,
        &[
            ("OSC7577_TOKEN", TOKEN),
            ("PANEFLOW_AI_PID", &std::process::id().to_string()),
        ],
    );
    unrelated.kill().unwrap();
    unrelated.wait().unwrap();
    let log = log_of(&log);
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.len(), 3, "{log}");
    assert!(lines[0].ends_with("no report: no PANEFLOW_AI_PID"), "{log}");
    assert!(lines[1].contains("no report: lineage:"), "{log}");
    assert!(
        lines[2].ends_with("no report: the reporter is not below a child of the shim"),
        "{log}"
    );
    assert!(!log.contains(TOKEN), "{log}");
}

#[test]
fn an_unknown_runtime_is_named_in_the_hook_log_and_never_reported() {
    let directory = tempfile::TempDir::new().unwrap();
    let log = directory.path().join("hook.log");
    reporter("nope", &log, &[("OSC7577_TOKEN", TOKEN)]);
    let log = log_of(&log);
    assert!(log.contains("unknown runtime 'nope'"), "{log}");
    assert!(!log.contains(TOKEN), "{log}");
}
