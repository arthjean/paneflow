#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Stdio;
use std::time::{Duration, Instant};

use paneflow_wire::link::{Link, LinkEvent, LinkHello};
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

#[test]
fn a_server_stopped_where_autostart_is_off_stays_stopped_until_started_there() {
    let (near, far, bin) = (
        configured_home(json!({})),
        configured_home(json!({})),
        tempfile::tempdir().unwrap(),
    );
    let path = ssh_fixture(bin.path());
    let _far_server = ServerProcess::adopt(far.path());
    let _near_server = ServerProcess::adopt(near.path());
    let ask = |home: &std::path::Path, args: &[&str]| {
        command(home, args)
            .env("PATH", &path)
            .env("PANEFLOW_TEST_SSH_CONTROLLER", crate::paneflow_executable())
            .env("PANEFLOW_TEST_SSH_REMOTE", far.path())
            .env("PANEFLOW_AUTOSTART", "false")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let run = |home, args: &[&str]| {
        let output = ask(home, args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap_or_default()
    };
    run(far.path(), &["server", "status", "--autostart"]);
    run(near.path(), &["server", "status", "--autostart"]);
    run(
        near.path(),
        &["hosts", "add", "lab", "ssh://probe@lab:2222"],
    );
    run(near.path(), &["new", "--name", "both"]);
    let created = run(
        near.path(),
        &[
            "surface",
            "create",
            "terminal.shell",
            "--host",
            "lab",
            "--split",
            "v",
        ],
    );
    let id = created["surface_id"].to_string();
    let outage =
        || run(near.path(), &["surface", "describe", &id])["surface"]["availability"].clone();
    let runs_there = || {
        paneflow_host::HostClient::connect(
            &paneflow_home::host_endpoint_path(far.path()),
            &paneflow_host::protocol::ClientHello::local("remote-surface-test"),
        )
        .is_ok()
    };

    run(far.path(), &["server", "stop", "--yes"]);
    let retries_without_starting_it = || {
        let mut attempts = std::collections::BTreeSet::new();
        await_fact("the pane tried to reconnect several times", || {
            assert!(!runs_there(), "a reconnection started the stopped server");
            if let Some(at) = outage()["retry_at"].as_str() {
                attempts.insert(at.to_string());
            }
            attempts.len() >= 4
        });
    };
    retries_without_starting_it();
    let refused = ask(near.path(), &["-S", "lab", "ls"]);
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success());
    assert!(
        said.contains("no server is running at")
            && said.contains("PANEFLOW_AUTOSTART")
            && !said.contains("in a terminal"),
        "{said}"
    );
    assert!(!runs_there(), "a request started the stopped server");

    let restarted = ask(near.path(), &["server", "restart", "--yes"]);
    assert!(restarted.status.success(), "{restarted:?}");
    retries_without_starting_it();

    let started = run(far.path(), &["server", "start", "--json"]);
    assert_eq!(started["started"], true, "{started}");
    await_fact("the pane is back", || outage().is_null());
}

#[test]
fn the_window_reconnects_a_remote_terminal_with_one_private_ssh_question() {
    check_private_reconnect(false);
}

#[test]
fn the_window_reconnects_the_saved_terminal_after_a_near_restart() {
    check_private_reconnect(true);
}

struct NearServer(std::process::Child);

impl NearServer {
    fn ends_well(mut self) {
        assert!(self.0.wait().unwrap().success());
    }
}

impl Drop for NearServer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn check_private_reconnect(restart: bool) {
    let (near, far, bin) = (
        configured_home(json!({})),
        configured_home(json!({})),
        tempfile::tempdir().unwrap(),
    );
    let path = ssh_fixture(bin.path());
    let _far_server = ServerProcess::start(far.path());
    let near_server = ServerProcess::adopt(near.path());
    let server = std::path::Path::new(crate::paneflow_executable())
        .with_file_name(paneflow_host::bootstrap::SERVER_EXECUTABLE_FILE_NAME);
    let start_near = |restore| {
        let mut command = std::process::Command::new(&server);
        command.arg("--home").arg(near.path()).arg("serve");
        if restore {
            command.arg("--restore");
        }
        let started = command
            .env("PATH", &path)
            .env("PANEFLOW_TEST_SSH_CONTROLLER", crate::paneflow_executable())
            .env("PANEFLOW_TEST_SSH_REMOTE", far.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        NearServer(started)
    };
    let mut near_child = start_near(false);
    let endpoint = paneflow_home::host_endpoint_path(near.path());
    await_fact("the isolated near server starts", || {
        paneflow_host::HostClient::connect(
            &endpoint,
            &paneflow_host::protocol::ClientHello::local("ssh-reconnect-test"),
        )
        .is_ok()
    });
    let run = |args: &[&str]| {
        let output = command(near.path(), args)
            .env("PATH", &path)
            .env("PANEFLOW_TEST_SSH_CONTROLLER", crate::paneflow_executable())
            .env("PANEFLOW_TEST_SSH_REMOTE", far.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap_or_default()
    };
    run(&["hosts", "add", "lab", "ssh://reconnect@lab"]);
    run(&["new", "--name", "both"]);
    let created = run(&[
        "surface",
        "create",
        "terminal.shell",
        "--host",
        "lab",
        "--split",
        "v",
    ]);
    let surface = &created["surface_id"];
    let session = &created["session"];
    assert!(surface.is_number() && session.is_string(), "{created}");

    let (questions, asked) = std::sync::mpsc::channel();
    let window = Link::open(
        &endpoint,
        LinkHello::new("app", "remote-window", "1"),
        move |_, event| {
            if let LinkEvent::Event {
                event_type,
                payload,
            } = event
                && event_type == "prompt.follow"
                && payload["type"] == "requested"
            {
                let _ = questions.send(payload);
            }
        },
    )
    .unwrap();
    window
        .follow("prompt.follow", json!({"kinds": ["secret"]}))
        .unwrap();
    let external = Link::open(
        &endpoint,
        LinkHello::new("cli", "another-client", "1"),
        |_, _| {},
    )
    .unwrap();
    std::fs::write(bin.path().join("cut"), "").unwrap();
    if restart {
        window.call("server.stop", json!({}), SETTLE).unwrap();
        near_child.ends_well();
        near_child = start_near(true);
    }
    let count = |name| std::fs::read(bin.path().join(name)).map_or(0, |marks| marks.len());
    let mut previous = Value::Null;
    await_fact("the pane needs an SSH answer", || {
        let response = window
            .call("surface.describe", json!({"surface_id": surface}), SETTLE)
            .unwrap();
        let observed = json!({
            "live": response["surface"]["live"],
            "availability": response["surface"]["availability"],
            "logins": count("logins"),
        });
        if observed != previous {
            eprintln!("{observed}");
            previous = observed;
        }
        response["surface"]["availability"]["reason"] == "remote_connection_needs_answer"
    });
    let logins = count("logins");
    assert!(logins >= 2);
    assert_eq!(count("sent"), 0);
    assert!(asked.try_recv().is_err());
    assert!(
        external
            .call("session.reconnect", json!({"session": session}), SETTLE)
            .is_err()
    );
    assert_eq!(
        window
            .call("session.reconnect", json!({"session": session}), SETTLE)
            .unwrap(),
        json!({"retrying": true})
    );
    let question = asked.recv_timeout(SETTLE).unwrap();
    assert_eq!(question["spec"]["kind"], "secret");
    let waiting = window
        .call("surface.describe", json!({"surface_id": surface}), SETTLE)
        .unwrap();
    assert!(!waiting["surface"]["availability"].is_null(), "{waiting}");
    assert_eq!(
        window
            .call("session.reconnect", json!({"session": session}), SETTLE)
            .unwrap(),
        json!({"retrying": false})
    );
    window
        .call(
            "prompt.reply",
            json!({
                "id": question["id"], "token": question["token"], "answer": "hunter2",
            }),
            SETTLE,
        )
        .unwrap();
    await_fact("the same pane is available again", || {
        let shown = window
            .call("surface.describe", json!({"surface_id": surface}), SETTLE)
            .unwrap();
        shown["surface"]["session"] == *session && shown["surface"]["availability"].is_null()
    });
    assert_eq!(count("sent"), 1);
    assert_eq!(count("logins"), logins + 1);
    assert!(asked.try_recv().is_err());
    window.close();
    external.close();
    near_server.stop();
    near_child.ends_well();
}

fn await_fact(name: &str, mut check: impl FnMut() -> bool) {
    let end = Instant::now() + SETTLE;
    while !check() {
        assert!(Instant::now() < end, "{name}");
        std::thread::sleep(Duration::from_millis(50));
    }
}
