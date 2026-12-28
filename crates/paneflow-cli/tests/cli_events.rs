#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use paneflow_api::methods::events::{EventIds, PublishedEvent};
use paneflow_wire::link::{Link, LinkHello};
use serde_json::{Value, json};

use crate::support;
use support::{InProcessServer, ServerProcess};

const LINE_WAIT: Duration = Duration::from_secs(20);

struct Follower {
    child: Child,
    lines: Receiver<String>,
}

impl Follower {
    fn spawn(home: &std::path::Path, args: &[&str]) -> Self {
        let mut child = Command::new(crate::paneflow_executable())
            .arg("events")
            .args(args)
            .env(paneflow_home::HOME_ENV, home)
            .env_remove(paneflow_home::SERVER_ENV)
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("the paneflow CLI starts");
        let stdout = child.stdout.take().expect("stdout is piped");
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

    fn line(&self) -> String {
        match self.lines.recv_timeout(LINE_WAIT) {
            Ok(line) => line,
            Err(RecvTimeoutError::Timeout) => panic!("paneflow events printed nothing"),
            Err(RecvTimeoutError::Disconnected) => panic!("paneflow events exited"),
        }
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.line()).expect("one JSON object per line")
    }
}

impl Drop for Follower {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn layout_event(kind: &str, pane: u64) -> PublishedEvent {
    PublishedEvent {
        kind: kind.to_string(),
        ids: EventIds {
            workspace_id: Some(1),
            pane_id: Some(pane),
            ..EventIds::default()
        },
        data: match kind {
            "pane.focused" => serde_json::Map::from_iter([("same_slot".into(), false.into())]),
            _ => serde_json::Map::new(),
        },
    }
}

fn publish(server: &InProcessServer, events: &[PublishedEvent]) -> Vec<u64> {
    server
        .worker()
        .worker()
        .append_layout_events(events.to_vec())
}

#[test]
fn paneflow_events_prints_filtered_events_from_the_server() {
    let home = tempfile::tempdir().unwrap();
    let worker = InProcessServer::start(home.path());
    let first = publish(&worker, &[layout_event("pane.created", 1)]);

    let follower = Follower::spawn(
        home.path(),
        &[
            "--json",
            "--types",
            "terminal.*,pane.closed,pane.created",
            "--since",
            &(first[0] - 1).to_string(),
        ],
    );
    let replayed = follower.json();
    assert_eq!(replayed["seq"].as_u64(), Some(first[0]));
    assert_eq!(replayed["type"], "pane.created");

    let live = publish(
        &worker,
        &[
            layout_event("pane.focused", 1),
            layout_event("pane.closed", 1),
        ],
    );
    let closed = follower.json();
    assert_eq!(
        closed["type"], "pane.closed",
        "pane.focused is filtered out"
    );
    assert_eq!(closed["seq"].as_u64(), Some(live[1]));
    assert_eq!(closed["pane_id"], 1);

    worker.stop();
}

#[test]
fn t151_events_all_adds_live_client_notifications_to_the_numbered_log() {
    let home = tempfile::tempdir().unwrap();
    let worker = InProcessServer::start(home.path());
    let first = publish(&worker, &[layout_event("pane.created", 4)])[0];
    let since = (first - 1).to_string();
    let args = [
        "--json",
        "--since",
        &since,
        "--types",
        "pane.*,client_joined",
    ];
    let regular = Follower::spawn(home.path(), &args);
    assert_eq!(regular.json()["seq"], first);
    let all = Follower::spawn(home.path(), &[&args[..], &["--all"]].concat());
    assert_eq!(all.json()["seq"], first);

    let assert_joined = |worker: &InProcessServer| {
        let observed = Link::open(
            worker.endpoint().as_path(),
            LinkHello::new("cli", "t151-observed", "test"),
            |_, _| {},
        )
        .unwrap();
        observed
            .call("system.whoami", json!({}), LINE_WAIT)
            .unwrap();
        let joined = all.json();
        let client = observed.client_id();
        assert!(!client.is_empty());
        assert_eq!(joined["type"], "client_joined", "{joined}");
        assert_eq!(joined["data"]["client"]["client_id"], client, "{joined}");
        assert!(joined.get("seq").is_none(), "{joined}");
        observed.close();
    };
    assert_joined(&worker);

    let second = publish(&worker, &[layout_event("pane.closed", 4)])[0];
    for follower in [&all, &regular] {
        let closed = follower.json();
        assert_eq!(closed["type"], "pane.closed", "{closed}");
        assert_eq!(closed["seq"], second);
    }
    drop(regular);
    worker.stop();
    let worker = InProcessServer::start(home.path());
    let restarted = all.json();
    assert_eq!(restarted["type"], "restarted", "{restarted}");
    assert_joined(&worker);
    drop(all);
    worker.stop();
}

#[test]
fn paneflow_events_prints_restarted_when_the_server_restarts_and_keeps_following() {
    let home = tempfile::tempdir().unwrap();
    let server = ServerProcess::start(home.path());
    let follower = Follower::spawn(
        home.path(),
        &["--json", "--types", "workspace.created", "--since", "0"],
    );
    let created = |name: &str| {
        let output = Command::new(crate::paneflow_executable())
            .args(["new", "--name", name])
            .env(paneflow_home::HOME_ENV, home.path())
            .env_remove(paneflow_home::SERVER_ENV)
            .output()
            .expect("paneflow new runs");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    created("before");
    let before = follower.json();
    assert_eq!(before["type"], "workspace.created", "{before}");

    server.stop();
    let server = ServerProcess::start(home.path());
    let restarted = follower.json();
    assert_eq!(restarted["type"], "restarted", "{restarted}");
    created("after");
    let after = follower.json();
    assert_eq!(after["type"], "workspace.created", "{after}");
    created("again");
    let again = follower.json();
    assert_eq!(
        again["type"], "workspace.created",
        "the --types filter outlives the restart: {again}"
    );
    drop(follower);
    server.stop();
}

#[test]
fn paneflow_events_with_paneflow_server_naming_a_silent_endpoint_uses_the_local_server() {
    let home = tempfile::tempdir().unwrap();
    let server = InProcessServer::start(home.path());
    let first = publish(&server, &[layout_event("pane.created", 4)]);
    let silent = paneflow_home::server_url(&home.path().join("nobody-listens-here.sock"));
    let mut child = Command::new(crate::paneflow_executable())
        .args(["events", "--since", &(first[0] - 1).to_string()])
        .env(paneflow_home::HOME_ENV, home.path())
        .env(paneflow_home::SERVER_ENV, silent)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("the paneflow CLI starts");
    let stdout = child.stdout.take().expect("stdout is piped");
    let (tx, lines) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                return;
            }
        }
    });
    let follower = Follower { child, lines };
    assert_eq!(
        follower.line(),
        format!("{} pane.created workspace_id=1 pane_id=4", first[0])
    );
    server.stop();
}
