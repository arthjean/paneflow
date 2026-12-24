#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::cli_headless::{command, configured_home, ssh_fixture};
use crate::support::ServerProcess;

const SETTLE: Duration = Duration::from_secs(60);

#[test]
fn a_terminal_reached_over_ssh_opens_beside_a_local_one() {
    let (near, far, bin) = (
        configured_home(json!({})),
        configured_home(json!({})),
        tempfile::tempdir().unwrap(),
    );
    let path = ssh_fixture(bin.path());
    let _far_server = ServerProcess::start(far.path());
    let _near_server = ServerProcess::adopt(near.path());
    let run = |args: &[&str]| {
        let output = command(near.path(), args)
            .env("PATH", &path)
            .env("PANEFLOW_TEST_SSH_CONTROLLER", crate::paneflow_executable())
            .env("PANEFLOW_TEST_SSH_REMOTE", far.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(
            output.status.success(),
            "{args:?}: {said}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_str::<Value>(&said).unwrap_or(Value::String(said))
    };
    run(&["hosts", "add", "lab", "ssh://probe@lab:2222"]);
    run(&["new", "--name", "both"]);
    let created = run(&[
        "surface",
        "create",
        "terminal.shell",
        "--host",
        "lab",
        "--split",
        "v",
        "--options",
        r#"{"command": "echo over-the-wire"}"#,
    ]);
    assert!(created["host"].is_string(), "{created}");
    let id = created["surface_id"].to_string();
    let described = run(&["surface", "describe", &id]);
    assert_eq!(described["surface"]["host"], created["host"], "{described}");
    let deadline = Instant::now() + SETTLE;
    while !run(&["read", &id])
        .to_string()
        .replace("echo over-the-wire", "")
        .contains("over-the-wire")
    {
        assert!(Instant::now() < deadline, "the far terminal never answered");
        std::thread::sleep(Duration::from_millis(100));
    }
    let there = command(far.path(), &["api", "call", "session.list"])
        .output()
        .unwrap();
    let there = String::from_utf8_lossy(&there.stdout).into_owned();
    assert!(there.contains("\"live\""), "{there}");
    assert!(
        std::fs::read(bin.path().join("logins")).is_ok_and(|logins| !logins.is_empty()),
        "nothing went over ssh"
    );
}
