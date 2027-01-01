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
    check_private_reconnect(&Outage::Cut);
}

#[test]
fn the_window_answers_the_ssh_question_of_a_new_address() {
    check_private_reconnect(&Outage::NewAddress);
}

#[test]
fn the_window_reconnects_the_saved_terminal_after_a_near_restart() {
    check_private_reconnect(&Outage::Restart);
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

#[derive(PartialEq)]
enum Outage {
    Cut,
    Restart,
    NewAddress,
}

fn check_private_reconnect(outage: &Outage) {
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
    let moves = *outage == Outage::NewAddress;
    let address = if moves {
        "ssh://probe@lab:2222"
    } else {
        "ssh://reconnect@lab"
    };
    run(&["hosts", "add", "lab", address]);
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
    if moves {
        run(&["hosts", "edit", "lab", "--endpoint", "ssh://password@lab"]);
    } else {
        std::fs::write(bin.path().join("cut"), "").unwrap();
    }
    if *outage == Outage::Restart {
        window.call("server.stop", json!({}), SETTLE).unwrap();
        near_child.ends_well();
        near_child = start_near(true);
        await_fact("the window reaches the restarted server", || {
            window
                .call("surface.describe", json!({"surface_id": surface}), SETTLE)
                .is_ok()
        });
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

struct SshPair {
    near: tempfile::TempDir,
    far: tempfile::TempDir,
    bin: tempfile::TempDir,
    path: std::ffi::OsString,
    far_server: ServerProcess,
    _near_server: ServerProcess,
}

impl SshPair {
    fn start(init: &str) -> Self {
        let (near, far, bin) = (
            configured_home(json!({})),
            configured_home(json!({})),
            tempfile::tempdir().unwrap(),
        );
        std::fs::write(near.path().join("init.lua"), init).unwrap();
        Self {
            path: ssh_fixture(bin.path()),
            far_server: ServerProcess::start(far.path()),
            _near_server: ServerProcess::adopt(near.path()),
            near,
            far,
            bin,
        }
    }

    fn ask(&self, args: &[&str]) -> std::process::Output {
        command(self.near.path(), args)
            .env("PATH", &self.path)
            .env("PANEFLOW_TEST_SSH_CONTROLLER", crate::paneflow_executable())
            .env("PANEFLOW_TEST_SSH_REMOTE", self.far.path())
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn dials(&self, host: &str) {
        await_fact("the address is dialed", || {
            std::fs::read_to_string(self.bin.path().join("host")).is_ok_and(|now| now == host)
        });
    }

    fn edit(&self, address: &str) {
        self.run(&["hosts", "edit", "lab", "--endpoint", address]);
    }

    fn run(&self, args: &[&str]) -> Value {
        let output = self.ask(args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let said = String::from_utf8_lossy(&output.stdout).into_owned();
        serde_json::from_str(&said).unwrap_or(Value::String(said))
    }

    fn open_on(&self, host: &str) -> String {
        let args = ["surface", "create", "terminal.shell", "--split", "v"];
        let created = self.run(&[&args[..], &["--host", host]].concat());
        created["surface_id"].to_string()
    }

    fn answers(&self, pane: &str, word: &str) {
        self.run(&["send", pane, &format!("echo {word}-{word}"), "--submit"]);
        await_fact("the far terminal answers", || self.shows(pane, word));
    }

    fn shows(&self, pane: &str, word: &str) -> bool {
        let echoed = format!("{word}-{word}");
        let shown = self.run(&["read", pane]);
        let shown = shown.as_str().map_or(shown.to_string(), str::to_owned);
        shown.lines().any(|line| line.trim() == echoed)
    }

    fn shows_a_new_terminal_after(&self, pane: &str, word: &str) {
        await_fact("the pane shows the terminal created for it", || {
            !self.shows(pane, word)
        });
    }

    fn create_there(&self, host: &str, place: [&str; 2]) -> std::process::Output {
        let host = format!("host={host}");
        let created = ["api", "call", "surface.create", "variant=terminal.shell"];
        self.ask(&[&created[..], &[&host], &place].concat())
    }

    fn is_open_here(&self, pane: &str) -> bool {
        self.ask(&["surface", "describe", pane]).status.success()
    }

    fn live_there(&self) -> usize {
        live_on(self.far.path())
    }

    fn with_a_pane() -> (Self, String) {
        let pair = Self::start("");
        pair.run(&["hosts", "add", "lab", "ssh://probe@lab:2222"]);
        pair.run(&["new", "--name", "both"]);
        let pane = pair.open_on("lab");
        pair.answers(&pane, "before");
        (pair, pane)
    }
}

fn live_on(home: &std::path::Path) -> usize {
    let listed = command(home, &["api", "call", "session.list"])
        .output()
        .unwrap();
    serde_json::from_slice::<Value>(&listed.stdout).unwrap()["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["live"] == true)
        .count()
}

fn panes_return_after(wrong: &str, host: &str) {
    let (pair, pane) = SshPair::with_a_pane();
    let running = pair.live_there();
    pair.edit(wrong);
    pair.dials(host);
    pair.edit("ssh://probe@lab:2222");
    pair.answers(&pane, "after");
    assert_eq!(pair.live_there(), running);
    let beside = pair.open_on("lab");
    pair.answers(&beside, "beside");
}

#[test]
fn ssh_panes_return_when_a_wrong_address_is_put_right() {
    panes_return_after("ssh://typo@lab", "typo@lab");
}

#[test]
fn ssh_panes_return_when_an_address_that_asks_for_a_password_is_put_right() {
    panes_return_after("ssh://password@lab", "password@lab");
}

#[test]
fn ssh_panes_whose_new_address_is_another_computer_run_there() {
    let (pair, pane) = SshPair::with_a_pane();
    let id = |pair: &SshPair| pair.run(&["hosts", "ls"])["hosts"][0]["host_id"].clone();
    let running = pair.live_there();
    assert!(id(&pair).is_string());
    pair.edit("ssh://typo@lab");
    pair.dials("typo@lab");
    assert!(id(&pair).is_null());

    let other = configured_home(json!({}));
    let other_server = ServerProcess::start(other.path());
    let there = other.path().to_str().unwrap();
    std::fs::write(pair.bin.path().join("moved"), there).unwrap();
    pair.edit("ssh://moved@lab");
    await_fact("the pane runs on the other computer", || {
        live_on(other.path()) == 1
    });
    pair.shows_a_new_terminal_after(&pane, "before");
    pair.answers(&pane, "after");
    assert_eq!(pair.live_there(), running);
    assert!(id(&pair).is_string());
    other_server.stop();
}

#[test]
fn ssh_panes_stay_while_init_lua_is_empty_for_a_moment() {
    const INIT: &str =
        "paneflow.host{ id = 'lab', label = 'lab', endpoint = 'ssh://probe@lab:2222' }\n";
    let pair = SshPair::start(INIT);
    pair.run(&["new", "--name", "both"]);
    let pane = pair.open_on("lab");
    pair.answers(&pane, "before");
    let path = pair.near.path().join("init.lua");
    std::fs::write(&path, "").unwrap();
    std::thread::sleep(Duration::from_secs(1));
    std::fs::write(&path, format!("{INIT}paneflow.log('saved')\n")).unwrap();
    pair.answers(&pane, "after");
    std::fs::write(&path, "").unwrap();
    await_fact("the pane closes once the file stays empty", || {
        !pair.is_open_here(&pane)
    });
}

#[test]
fn a_server_taken_off_the_list_closes_its_ssh_panes_here_and_nothing_there() {
    let pair = SshPair::start("");
    pair.run(&["hosts", "add", "lab", "ssh://probe@lab:2222"]);
    pair.run(&["new", "--name", "both"]);
    let pane = pair.open_on("lab");
    pair.answers(&pane, "before");
    let running = pair.live_there();
    assert!(running > 0);

    pair.run(&["hosts", "remove", "lab"]);
    await_fact("the pane closes while its connection works", || {
        !pair.is_open_here(&pane)
    });
    assert_eq!(pair.live_there(), running);
}

#[test]
fn ssh_panes_stay_while_another_listed_server_has_the_same_address() {
    let pair = SshPair::start(
        "paneflow.host{ id = 'twin', label = 'twin', endpoint = 'ssh://probe@lab:2222' }\n",
    );
    pair.run(&["new", "--name", "both"]);
    pair.run(&["hosts", "add", "lab", "ssh://probe@lab:2222"]);
    let pane = pair.open_on("lab");
    pair.answers(&pane, "before");
    let running = pair.live_there();

    pair.run(&["hosts", "remove", "lab"]);
    pair.answers(&pane, "after");

    std::fs::write(pair.near.path().join("init.lua"), "").unwrap();
    pair.run(&["config", "reload"]);
    await_fact(
        "the pane closes with the last server at its address",
        || !pair.is_open_here(&pane),
    );
    assert_eq!(pair.live_there(), running);
}

fn declared_at(home: &std::path::Path) -> String {
    let endpoint = paneflow_home::host_endpoint_path(home);
    let address = if cfg!(windows) {
        format!("npipe://{}", endpoint.file_name().unwrap().display())
    } else {
        format!("unix://{}", endpoint.display())
    };
    format!("paneflow.host{{ id = 'lab', label = 'lab', endpoint = '{address}' }}\n")
}

#[test]
fn panes_reached_without_ssh_follow_their_server_once_its_old_address_stops_answering() {
    let mut pair = SshPair::start("");
    let init = pair.near.path().join("init.lua");
    std::fs::write(&init, declared_at(pair.far.path())).unwrap();
    pair.run(&["config", "reload"]);
    pair.run(&["new", "--name", "both"]);
    let pane = pair.open_on("lab");
    pair.answers(&pane, "before");

    let next = configured_home(json!({}));
    let next_server = ServerProcess::start(next.path());
    std::fs::write(&init, declared_at(next.path())).unwrap();
    pair.run(&["config", "reload"]);
    pair.answers(&pane, "still");
    std::mem::replace(&mut pair.far_server, next_server).stop();
    pair.far = next;
    await_fact("the pane runs at the new address", || pair.live_there() > 0);
    pair.shows_a_new_terminal_after(&pane, "still");
    pair.answers(&pane, "after");
}

#[test]
fn a_server_reached_without_ssh_keeps_its_panes_when_it_leaves_the_list() {
    let pair = SshPair::start("");
    let init = pair.near.path().join("init.lua");
    std::fs::write(&init, declared_at(pair.far.path())).unwrap();
    pair.run(&["config", "reload"]);
    pair.run(&["new", "--name", "both"]);
    let pane = pair.open_on("lab");
    pair.answers(&pane, "before");
    std::fs::write(&init, "").unwrap();
    pair.run(&["config", "reload"]);
    assert_eq!(pair.run(&["hosts", "ls"])["hosts"], json!([]));
    pair.answers(&pane, "after");

    let place = format!("surface_id={pane}");
    let beside = pair.create_there("lab", [&place, "direction=vertical"]);
    let said = String::from_utf8_lossy(&beside.stderr);
    assert!(beside.status.success(), "{said}");
    let created: Value = serde_json::from_slice(&beside.stdout).unwrap();
    pair.answers(&created["surface_id"].to_string(), "beside");

    let later = pair.run(&["new", "--name", "later"]);
    let place = format!("workspace_id={}", later["workspace_id"]);
    let refused = pair.create_there("lab", [&place, "detached=true"]);
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(said.contains("no server"), "{said}");
}

#[test]
fn ssh_panes_follow_their_server_to_its_new_address() {
    let pair = SshPair::start("");
    pair.run(&["hosts", "add", "lab", "ssh://probe@lab:2222"]);
    pair.run(&["new", "--name", "both"]);
    let pane = pair.open_on("lab");
    pair.answers(&pane, "before");
    let running = pair.live_there();

    pair.run(&["hosts", "edit", "lab", "--endpoint", "ssh://moved@lab"]);
    await_fact("the server is reached at its new address", || {
        std::fs::read_to_string(pair.bin.path().join("host")).unwrap() == "moved@lab"
    });
    pair.answers(&pane, "after");
    assert_eq!(pair.live_there(), running);
}
