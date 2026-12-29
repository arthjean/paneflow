#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result
)]

use crate::child;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use paneflow_host::protocol::{ClientHello, encode_data};
use paneflow_host::tmux_compat::TEAM_ENV;
use paneflow_host::{HostClient, HostClientError};
use paneflow_wire::Endpoint;
use paneflow_wire::client::call_once;
use paneflow_wire::link::{Link, LinkHello};
use serde_json::{Value, json};

const PATIENCE: Duration = Duration::from_secs(60);
const RELAY_PATIENCE: Duration = Duration::from_secs(300);
const RELAY_DIR: &str = "PANEFLOW_TEST_RELAY_DIR";
const RAN: &str = "ran-by-the-command";
const TEAM: &str = "team-of-the-pane";
const TYPED_BY_THE_USER: &str = "typed-by-the-user";

fn shell() -> &'static str {
    if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }
}

fn temp(prefix: &str) -> tempfile::TempDir {
    tempfile::Builder::new().prefix(prefix).tempdir().unwrap()
}

fn text_of(path: &Path) -> String {
    path.display().to_string()
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn wait_for<T>(what: &str, ready: impl FnMut() -> Option<T>) -> T {
    wait_at_most(PATIENCE, what, ready)
}

fn wait_at_most<T>(patience: Duration, what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + patience;
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn session_bound_to(view: &Value, surface: u64) -> Option<String> {
    match view {
        Value::Object(fields) => {
            if fields.get("id").and_then(Value::as_u64) == Some(surface)
                && let Some(session) = view["definition"]["session"].as_str()
            {
                return Some(session.to_string());
            }
            fields
                .values()
                .find_map(|value| session_bound_to(value, surface))
        }
        Value::Array(items) => items
            .iter()
            .find_map(|value| session_bound_to(value, surface)),
        _ => None,
    }
}

fn relay_command() -> String {
    format!(
        "{} --exact {} --ignored --nocapture",
        text_of(&std::env::current_exe().unwrap()),
        child::name(relay_from_a_pane),
    )
}

fn call_over_the_network(address: &str, method: &str, params: &Value) -> Value {
    let endpoint = Endpoint::websocket(address, address.parse().unwrap()).unwrap();
    let request = json!({"api_revision": 1, "method": method, "payload": params});
    let answer = call_once(endpoint, &request, PATIENCE)
        .unwrap()
        .json()
        .unwrap();
    match answer.get("payload") {
        Some(result) => json!({"result": result}),
        None => json!({"refused": answer["error"]["message"]}),
    }
}

fn logged_address(log: &Path) -> Option<String> {
    std::fs::read_to_string(log)
        .ok()?
        .split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
        .find_map(|line| line.split_once("server listening at "))
        .map(|(_, address)| address.trim().to_string())
}

fn started(server: &mut Command, endpoint: &Path) -> (Child, Link) {
    let child = server.spawn().unwrap();
    let window = wait_for("the server's answer", || {
        Link::open_with_channel(endpoint, LinkHello::new("app", "pane-requests", "0")).ok()
    });
    (child, window.0)
}

#[test]
#[ignore = "helper subprocess"]
fn relay_from_a_pane() {
    let Some(dir) = std::env::var_os(RELAY_DIR).map(PathBuf::from) else {
        return;
    };
    let endpoint = paneflow_home::host_endpoint_path(&paneflow_home::paneflow_home().unwrap());
    let mut client =
        HostClient::connect(&endpoint, &ClientHello::control("pane-requests")).unwrap();
    for round in 0.. {
        let asked = wait_at_most(RELAY_PATIENCE, "the next request", || {
            read_json(&dir.join(format!("request-{round}.json")))
        });
        let method = asked["method"].as_str().unwrap();
        let answer = if let Some(address) = asked["address"].as_str() {
            call_over_the_network(address, method, &asked["params"])
        } else {
            match client.call(method, asked["params"].clone()) {
                Ok(result) => json!({"result": result}),
                Err(HostClientError::Rpc { message, .. }) => json!({"refused": message}),
                Err(error) => panic!("{asked}: {error}"),
            }
        };
        std::fs::write(dir.join(format!("answer-{round}.json")), answer.to_string()).unwrap();
    }
}

struct Bench {
    _home: tempfile::TempDir,
    pane_dir: tempfile::TempDir,
    outside: tempfile::TempDir,
    _user: tempfile::TempDir,
    address: String,
    child: Child,
    window: Option<Link>,
    round: std::cell::Cell<usize>,
}

impl Bench {
    fn open() -> Self {
        let home = temp("pfs");
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let outside = temp("pfo");
        let user = temp("pfu");
        std::fs::write(
            home.path().join("paneflow.json"),
            json!({
                "default_shell": shell(),
                "shell_integration": false,
                "submit_paste_delay_ms": 5000,
                "server": {"listen": ["tcp://127.0.0.1:0"], "allow_anonymous": true},
            })
            .to_string(),
        )
        .unwrap();
        let log = outside.path().join("server.log");
        let mut server = Command::new(env!("CARGO_BIN_EXE_paneflow-server"));
        server
            .arg("--home")
            .arg(home.path())
            .arg("serve")
            .env("HOME", user.path())
            .env("USERPROFILE", user.path())
            .env("RUST_LOG", "info")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap());
        let (child, window) = started(&mut server, &endpoint);
        let address = wait_for("the listener's address", || logged_address(&log));
        Self {
            _home: home,
            pane_dir: temp("pfc"),
            outside,
            _user: user,
            address,
            child,
            window: Some(window),
            round: std::cell::Cell::new(0),
        }
    }

    fn try_as_window(&self, method: &str, params: Value) -> Result<Value, String> {
        self.window
            .as_ref()
            .unwrap()
            .call(method, params, PATIENCE)
            .map_err(|error| error.message)
    }

    fn as_window(&self, method: &str, params: Value) -> Value {
        self.try_as_window(method, params)
            .unwrap_or_else(|error| panic!("{method}: {error}"))
    }

    fn open_pane(&self) -> AskingPane<'_> {
        self.as_window(
            "workspace.create",
            json!({
                "name": "asking",
                "cwd": self.pane_dir.path(),
                "layout": {"type": "pane", "surfaces": [{
                    "command": relay_command(),
                    "cwd": self.pane_dir.path(),
                    "env": {RELAY_DIR: self.pane_dir.path(), TEAM_ENV: TEAM},
                }]},
            }),
        );
        let Terminal {
            workspace,
            surface,
            session,
        } = self.terminal_in("asking");
        let pane = AskingPane {
            bench: self,
            workspace,
            surface,
            session: session.clone(),
        };
        let caller = pane.call("system.whoami", json!({}));
        assert_eq!(caller["result"]["principal"], "pane", "{caller}");
        assert_eq!(caller["result"]["session"], session, "{caller}");
        pane
    }

    fn first_session_started_since(&self, before: &std::collections::BTreeSet<String>) -> String {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(session) = self.sessions().difference(before).next() {
                return session.clone();
            }
            assert!(Instant::now() < deadline, "no session started");
            std::thread::yield_now();
        }
    }

    fn terminal_in(&self, title: &str) -> Terminal {
        let listed = self.as_window("workspace.list", json!({}));
        let workspace = listed["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["title"] == title)
            .and_then(|row| row["workspace_id"].as_u64())
            .unwrap();
        wait_for("the pane's session", || {
            let view = self.as_window("workspace.view", json!({"workspace_id": workspace}));
            let surface = &view["tabs"][0]["panes"][0]["surface"];
            Some(Terminal {
                workspace,
                surface: surface["surface_id"].as_u64()?,
                session: surface["session"].as_str()?.to_string(),
            })
        })
    }

    fn first_pane_of(&self, workspace: u64) -> Value {
        let view = self.as_window("workspace.view", json!({"workspace_id": workspace}));
        view["tabs"][0]["panes"][0].clone()
    }

    fn open_shell(&self, title: &str, cwd: &Path) -> Terminal {
        self.as_window(
            "workspace.create",
            json!({"name": title, "cwd": cwd, "layout": {
                "type": "pane", "surfaces": [{"cwd": cwd}],
            }}),
        );
        let opened = self.terminal_in(title);
        self.prompt_of(&opened.session);
        opened
    }

    fn text(&self, session: &str) -> String {
        let read = self.as_window("session.text", json!({"session": session}));
        read["text"].as_str().unwrap().trim_end().to_string()
    }

    fn prompt_of(&self, session: &str) -> String {
        wait_for("the shell's prompt", || {
            let shown = self.text(session);
            shown.ends_with(['>', '$', '#', '%']).then_some(shown)
        })
    }

    fn put_a_shell_in_place_of(&self, session: &str) {
        self.end(session);
        self.as_window("session.remove", json!({"session": session}));
        self.as_window(
            "session.create",
            json!({"session": session, "shell": shell(), "cwd": self.pane_dir.path()}),
        );
    }

    fn accept_pastes(&self, session: &str) -> String {
        let command = if cfg!(windows) {
            "prompt $E[?2004h$G\r"
        } else {
            "PS1='> '; printf '\\033[?2004h'\r"
        };
        self.as_window(
            "session.input",
            json!({"session": session, "data": encode_data(command.as_bytes())}),
        );
        wait_for("a prompt that accepts pastes", || {
            let shown = self.text(session);
            shown.ends_with("\n>").then_some(shown)
        })
    }

    fn wait_for_the_paste(&self, pasted: &str, session: &str) {
        let end_shown_by_a_shell_that_knows_no_paste = "^[[201~";
        wait_for("the pasted text", || {
            let shown = self.text(session);
            let (_, after) = shown.rsplit_once(pasted)?;
            end_shown_by_a_shell_that_knows_no_paste
                .ends_with(after)
                .then_some(())
        });
    }

    fn text_after(&self, prompt: &str, session: &str) -> String {
        let shown = self.text(session);
        let after = shown.strip_prefix(prompt).unwrap_or(&shown);
        after.trim_start().to_string()
    }

    fn typed_since(&self, before: &str, session: &str) -> String {
        self.as_window(
            "session.input",
            json!({"session": session, "data": encode_data(TYPED_BY_THE_USER.as_bytes())}),
        );
        wait_for("the text the user typed", || {
            let typed = self.text_after(before, session);
            typed.ends_with(TYPED_BY_THE_USER).then_some(typed)
        })
    }

    fn show_a_workspace_with_one_pane(&self) {
        let front = self.as_window(
            "workspace.create",
            json!({"name": "front", "cwd": self.outside.path()}),
        );
        self.as_window("workspace.select", json!({"index": front["index"]}));
    }

    fn session_on_screen(&self) -> String {
        let view = self.as_window("layout.view", json!({}));
        let state = &view["view"]["state"];
        let front = state["active_workspace"].as_u64().unwrap() as usize;
        let list = self.as_window("workspace.list", json!({}));
        let workspace = list["workspaces"][front]["workspace_id"].as_u64().unwrap();
        let shown = self.as_window("workspace.view", json!({"workspace_id": workspace}));
        let session = &shown["tabs"][0]["panes"][0]["surface"]["session"];
        session.as_str().unwrap().to_string()
    }

    fn end(&self, session: &str) {
        wait_for("the stop of the session", || {
            match self.try_as_window("session.stop", json!({"session": session})) {
                Ok(_) => Some(()),
                Err(error) => {
                    assert!(error.contains("still starting"), "{error}");
                    None
                }
            }
        });
        wait_for("the end of the session", || {
            let inspected = self.as_window("session.inspect", json!({"session": session}));
            (inspected["live"] == false).then_some(())
        });
    }

    fn sessions(&self) -> std::collections::BTreeSet<String> {
        self.as_window("session.list", json!({}))["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["session"].as_str().unwrap().to_string())
            .collect()
    }

    fn created_as(&self, name: &str) -> usize {
        self.sessions()
            .iter()
            .filter(|session| {
                self.as_window("session.inspect", json!({"session": session}))["name"] == name
            })
            .count()
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        if let Some(window) = self.window.take() {
            let _ = window.call("host.shutdown", json!({"force": true}), PATIENCE);
            window.close();
        }
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Terminal {
    workspace: u64,
    surface: u64,
    session: String,
}

struct AskingPane<'a> {
    bench: &'a Bench,
    workspace: u64,
    surface: u64,
    session: String,
}

impl AskingPane<'_> {
    fn call(&self, method: &str, params: Value) -> Value {
        self.ask(method, json!({"method": method, "params": params}))
    }

    fn call_over_the_network(&self, method: &str, params: Value) -> Value {
        self.ask(
            method,
            json!({"method": method, "params": params, "address": self.bench.address}),
        )
    }

    fn ask(&self, method: &str, request: Value) -> Value {
        let round = self.start_asking(request);
        self.answer(method, round)
    }

    fn answer(&self, method: &str, round: usize) -> Value {
        wait_for(&format!("the {method} answer"), || {
            read_json(
                &self
                    .bench
                    .pane_dir
                    .path()
                    .join(format!("answer-{round}.json")),
            )
        })
    }

    fn start_asking(&self, request: Value) -> usize {
        let round = self.bench.round.replace(self.bench.round.get() + 1);
        let dir = self.bench.pane_dir.path();
        std::fs::write(
            dir.join(format!("request-{round}.json")),
            request.to_string(),
        )
        .unwrap();
        round
    }

    fn acts(&self, method: &str, params: Value) {
        let answer = self.call(method, params);
        assert!(answer["result"].is_object(), "{method}: {answer}");
        assert_eq!(said(&answer), "", "{method}");
    }

    fn acts_on(&self, target: &Terminal) {
        let bench = self.bench;
        let session = json!({"session": target.session});
        let inspect = || bench.as_window("session.inspect", session.clone());
        let count = if cfg!(windows) {
            "for /L %i in (1,1,200) do @echo line-%i-"
        } else {
            "for i in $(seq 200); do echo line-$i-; done"
        };
        self.acts(
            "surface.send_text",
            json!({"session": target.session, "text": count, "submit": true}),
        );
        wait_for("the lines of the typed command", || {
            let shown = bench.text(&target.session);
            (shown.contains("line-1-") && shown.contains("line-200-")).then_some(())
        });

        self.acts("session.clear_history", session.clone());
        let left = bench.text(&target.session);
        assert!(!left.contains("line-1-"), "{left}");

        self.acts(
            "surface.rename",
            json!({"surface_id": target.surface, "name": "renamed"}),
        );
        let pane = bench.first_pane_of(target.workspace);
        assert_eq!(pane["surface"]["name"], "renamed", "{pane}");

        let before = inspect();
        self.acts("session.stop", session.clone());
        wait_for("the end of the session", || {
            (inspect()["live"] == false).then_some(())
        });
        self.acts("session.restart", session.clone());
        let after = wait_for("the restarted program", || {
            let known = inspect();
            (known["live"] == true).then_some(known)
        });
        assert_eq!(
            after["generation"].as_u64(),
            before["generation"].as_u64().map(|earlier| earlier + 1)
        );

        self.acts(
            "layout.apply",
            json!({"op": {"op": "close_pane", "pane": pane["pane_id"]}}),
        );
        let layout = bench.as_window("layout.view", json!({}));
        assert_eq!(session_bound_to(&layout, target.surface), None);
    }
}

fn refused_as(answer: &Value, expected: &str) -> bool {
    answer["refused"]
        .as_str()
        .is_some_and(|message| message.contains(expected))
}

fn said(answer: &Value) -> String {
    let refused = answer["refused"].as_str().unwrap_or_default();
    let printed = answer["result"]["stderr"].as_str().unwrap_or_default();
    format!("{refused}{printed}")
}

fn key_on(pane: &Terminal, letter: &str) -> Value {
    json!({
        "workspace_id": pane.workspace,
        "surface_id": pane.surface,
        "key": letter_key(letter),
    })
}

fn letter_key(letter: &str) -> Value {
    json!({
        "key": format!("key_{letter}"), "mods": "", "consumed_mods": "", "text": letter,
        "unshifted_codepoint": u32::from(letter.chars().next().unwrap()),
        "composing": false, "action": "press",
    })
}

fn window_pid(pane: &AskingPane<'_>) -> Vec<Value> {
    let answer = pane.call("client.list", json!({}));
    let clients = answer["result"]["clients"].as_array().unwrap();
    clients
        .iter()
        .filter(|client| client["info"]["kind"] == "app")
        .map(|client| client["pid"].clone())
        .collect()
}

#[test]
fn a_pane_names_the_params_of_a_request_or_starts_nothing() {
    let bench = Bench::open();
    let pane = bench.open_pane();
    let cwd = text_of(bench.pane_dir.path());
    let named = json!({"cwd": cwd, "shell": shell(), "title": "by name"});
    let created = pane.call("session.create", named);
    assert!(created["result"].is_object(), "{created}");
    assert_eq!(bench.created_as("by name"), 1);

    let positional = json!([null, null, cwd, shell(), [], {}, 80, 24, "by position"]);
    let answer = pane.call("session.create", positional);
    assert!(refused_as(&answer, "params must be an object"), "{answer}");
    assert_eq!(bench.created_as("by position"), 0, "{answer}");

    let nested = json!({"method": "events.follow", "params": [0]});
    let answer = pane.call("client.follow", nested);
    assert!(refused_as(&answer, "params must be an object"), "{answer}");
}

#[test]
fn a_pane_keeps_its_identity_through_the_anonymous_listener() {
    let bench = Bench::open();
    let pane = bench.open_pane();
    let over_the_network = pane.call_over_the_network("system.whoami", json!({}));
    let locally = pane.call("system.whoami", json!({}));
    assert_eq!(over_the_network["result"]["principal"], "pane");
    for field in ["principal", "session", "workspace"] {
        assert_eq!(
            over_the_network["result"][field], locally["result"][field],
            "{field}"
        );
    }
    assert_eq!(
        call_over_the_network(&bench.address, "system.whoami", &json!({})),
        json!({"result": {"principal": "external"}}),
        "a program outside every pane keeps the anonymous access the user opened"
    );
}

#[test]
fn a_pane_reads_the_process_of_the_other_clients() {
    let bench = Bench::open();
    assert_eq!(window_pid(&bench.open_pane()), [json!(std::process::id())]);
}

#[test]
fn an_agent_acts_on_any_pane_of_any_workspace() {
    let bench = Bench::open();
    let agent = bench.open_pane();
    let target = bench.open_shell("a shell", bench.outside.path());
    assert_ne!(target.workspace, agent.workspace);
    agent.acts_on(&target);
}

#[test]
fn a_pane_reads_the_ports_of_another_pane() {
    let bench = Bench::open();
    let pane = bench.open_pane();
    let target = bench.open_shell("a shell", bench.outside.path());
    let listen = format!(
        "{} listen 127.0.0.1:0",
        env!("CARGO_BIN_EXE_paneflow-session-fixture")
    );
    pane.acts(
        "surface.send_text",
        json!({"session": target.session, "text": listen, "submit": true}),
    );
    let of_the_target = json!({"session": target.session});
    let listed = wait_for("the port of the other pane", || {
        let answer = pane.call("surface.ports", of_the_target.clone());
        let ports = answer["result"]["ports"].as_array()?;
        (ports.len() == 1).then(|| answer["result"].clone())
    });
    let here = bench.as_window("surface.ports", of_the_target);
    assert_eq!(listed, here);
    assert_eq!(listed["processes"][0]["pid"], listed["ports"][0]["pid"]);
}

#[test]
fn a_pane_reads_what_another_pane_announced() {
    let bench = Bench::open();
    let pane = bench.open_pane();
    let target = bench.open_shell("a shell", bench.outside.path());
    let announce = format!(
        "{} emit \"9;built\"",
        env!("CARGO_BIN_EXE_paneflow-session-fixture")
    );
    pane.acts(
        "surface.send_text",
        json!({"session": target.session, "text": announce, "submit": true}),
    );
    let of_the_target = json!({"session": target.session});
    let told = wait_for("the notification of the other pane", || {
        let answer = pane.call("surface.announcements", of_the_target.clone());
        let notifications = answer["result"]["notifications"].as_array()?;
        (notifications.len() == 1).then(|| answer["result"]["notifications"].clone())
    });
    assert_eq!(told[0]["body"], "built");
    let here = bench.as_window("surface.announcements", of_the_target);
    assert_eq!(told, here["notifications"]);
}

#[test]
fn a_pane_types_by_every_way_into_another_pane() {
    let bench = Bench::open();
    let pane = bench.open_pane();
    let target = bench.open_shell("a shell", bench.outside.path());
    let prompt = bench.prompt_of(&target.session);
    let session = &target.session;
    let input = json!({"session": session, "data": encode_data(b"a")});
    let event = json!({
        "workspace_id": target.workspace,
        "surface_id": target.surface,
        "event": {"type": "paste", "payload": {"text": "d"}},
    });
    let keys = json!({
        "workspace_id": target.workspace,
        "surface_id": target.surface,
        "keys": [{"key": letter_key("f")}],
    });
    let answers = [
        pane.call("session.input", input.clone()),
        pane.call_over_the_network("session.input", input),
        pane.call(
            "surface.send_text",
            json!({"session": session, "text": "b"}),
        ),
        pane.call(
            "surface.send_keystroke",
            json!({"session": session, "keystroke": "c"}),
        ),
        pane.call("surface.event", event),
        pane.call("client.key", key_on(&target, "e")),
        pane.call("client.keys", keys),
        pane.call(
            "pane.write",
            json!({"source_session": pane.session, "session": session, "text": "g"}),
        ),
    ];
    assert_eq!(
        bench.typed_since(&prompt, &target.session),
        format!("aabcdefg{TYPED_BY_THE_USER}"),
        "{answers:?}"
    );
}

#[test]
fn a_pane_sends_the_keys_for_its_own_team_pane_to_itself() {
    let bench = Bench::open();
    let pane = bench.open_pane();
    let first_in_order = "00000000-0000-4000-8000-000000000001";
    let own = bench.as_window("session.inspect", json!({"session": pane.session}));
    bench.as_window(
        "session.create",
        json!({
            "session": first_in_order,
            "workspace": own["workspace"],
            "shell": shell(),
            "cwd": bench.outside.path(),
            "env": {"PANEFLOW_SURFACE_ID": pane.surface.to_string()},
        }),
    );
    let prompt = bench.prompt_of(first_in_order);
    let answer = pane.call(
        "tmux.compat",
        json!({
            "team": TEAM,
            "surface_id": pane.surface,
            "argv": ["send-keys", "-t", "%0", "-l", "g"],
        }),
    );
    assert_eq!(
        bench.typed_since(&prompt, first_in_order),
        TYPED_BY_THE_USER,
        "{answer}"
    );
    assert_eq!(answer["result"]["exit"], 0, "{answer}");
}

#[test]
fn a_launch_command_never_reaches_the_session_that_replaced_its_pane() {
    const MISPLACED: &str = "typed-into-the-wrong-session";
    let bench = Bench::open();
    let pane = bench.open_pane();
    let command = format!("echo {MISPLACED}");
    let layout = json!({"type": "pane", "surfaces": [{"command": command}]});
    let mut replaced = Vec::new();
    for (method, params) in [
        (
            "surface.split",
            json!({"direction": "vertical", "surface_id": pane.surface, "command": command}),
        ),
        (
            "surface.split",
            json!({"direction": "vertical", "surface_id": pane.surface, "prompt": command}),
        ),
        (
            "workspace.create",
            json!({"name": "child", "layout": layout}),
        ),
        (
            "workspace.up",
            json!({"name": "child", "panes": [{"command": command}]}),
        ),
    ] {
        bench.show_a_workspace_with_one_pane();
        let before = bench.sessions();
        let answer = pane.call(method, params);
        let started: Vec<String> = bench.sessions().difference(&before).cloned().collect();
        let [child] = started.as_slice() else {
            panic!("{method} starts one pane, not {started:?}: {answer}");
        };
        bench.put_a_shell_in_place_of(child);
        replaced.push((method, child.clone()));
    }
    bench.show_a_workspace_with_one_pane();
    let shown = bench.session_on_screen();
    let restored = pane.call("workspace.restore_layout", json!({"layout": layout}));
    assert_eq!(restored["result"]["panes"], 1, "{restored}");
    assert_eq!(
        bench.session_on_screen(),
        shown,
        "the restored pane keeps the program"
    );
    replaced.push(("workspace.restore_layout", shown));
    std::thread::sleep(Duration::from_secs(5));
    let reached: Vec<_> = replaced
        .iter()
        .filter(|(_, session)| bench.text(session).contains(MISPLACED))
        .collect();
    assert!(
        reached.is_empty(),
        "a launch command ran in the session that replaced its pane: {reached:?}"
    );
}

fn commands_run_after_the_asking_pane_is_gone(panes: usize, method: &str, request: Params) {
    let bench = Bench::open();
    let pane = bench.open_pane();
    let before = bench.sessions();
    let params = request(&pane);
    pane.start_asking(json!({"method": method, "params": params}));
    bench.first_session_started_since(&before);
    bench.as_window("session.stop", json!({"session": pane.session}));
    bench.as_window("session.remove", json!({"session": pane.session}));
    wait_for(&format!("{panes} launch commands of {method}"), || {
        let started = bench.sessions();
        let ran = started
            .difference(&before)
            .filter(|session| {
                bench
                    .try_as_window("session.text", json!({"session": session}))
                    .is_ok_and(|read| {
                        read["text"]
                            .as_str()
                            .unwrap()
                            .replace('\n', "")
                            .contains(RAN)
                    })
            })
            .count();
        (ran == panes).then_some(())
    });
}

type Params = fn(&AskingPane<'_>) -> Value;

#[test]
fn every_pane_of_a_workspace_runs_its_command_after_the_asking_pane_is_gone() {
    commands_run_after_the_asking_pane_is_gone(8, "workspace.up", |_| {
        let panes = vec![json!({"command": format!("echo {RAN}")}); 8];
        json!({"name": "children", "panes": panes})
    });
}

#[test]
fn a_split_runs_its_command_after_the_asking_pane_is_gone() {
    commands_run_after_the_asking_pane_is_gone(1, "surface.split", |pane| {
        json!({
            "direction": "vertical",
            "surface_id": pane.surface,
            "command": format!("echo {RAN}"),
        })
    });
}

#[cfg(unix)]
#[test]
fn a_teammate_runs_its_command_after_the_leader_is_gone() {
    commands_run_after_the_asking_pane_is_gone(1, "tmux.compat", |pane| {
        json!({
            "team": TEAM,
            "surface_id": pane.surface,
            "argv": ["split-window", "-h", format!("echo {RAN}")],
        })
    });
}

#[test]
fn a_delayed_enter_never_reaches_the_session_that_replaced_its_target() {
    let bench = Bench::open();
    let pane = bench.open_pane();
    let target = bench.open_shell("a shell", bench.pane_dir.path());
    bench.accept_pastes(&target.session);
    let round = pane.start_asking(json!({"method": "surface.send_text", "params": {
        "session": target.session, "text": "pasted", "paste": true, "submit": true, "scope": "all",
    }}));
    bench.wait_for_the_paste("pasted", &target.session);
    bench.put_a_shell_in_place_of(&target.session);
    let prompt = bench.prompt_of(&target.session);
    let answer = pane.answer("surface.send_text", round);
    assert_eq!(
        bench.typed_since(&prompt, &target.session),
        TYPED_BY_THE_USER,
        "{answer}"
    );
    assert_eq!(
        bench.text_after(&prompt, &target.session),
        TYPED_BY_THE_USER,
        "an Enter ran the line of another session: {answer}"
    );
    assert!(answer["refused"].is_string(), "{answer}");
}

#[test]
fn a_delayed_enter_is_lost_when_its_writer_and_its_target_are_both_replaced() {
    let bench = Bench::open();
    let pane = bench.open_pane();
    let target = bench.open_shell("a shell", bench.pane_dir.path());
    bench.accept_pastes(&target.session);
    pane.start_asking(json!({"method": "surface.send_text", "params": {
        "session": target.session, "text": "pasted", "paste": true, "submit": true, "scope": "all",
    }}));
    bench.wait_for_the_paste("pasted", &target.session);
    bench.put_a_shell_in_place_of(&target.session);
    bench.put_a_shell_in_place_of(&pane.session);
    let prompt = bench.prompt_of(&target.session);
    assert_eq!(
        bench.typed_since(&prompt, &target.session),
        TYPED_BY_THE_USER
    );
    std::thread::sleep(Duration::from_secs(8));
    assert_eq!(
        bench.text_after(&prompt, &target.session),
        TYPED_BY_THE_USER,
        "an Enter ran the line of another session"
    );
}

#[test]
fn a_pane_that_asks_for_a_terminal_it_does_not_show_leaves_its_owner() {
    let bench = Bench::open();
    let pane = bench.open_pane();
    let target = bench.open_shell("a shell", bench.outside.path());
    let whole = json!({"workspace_id": target.workspace});
    bench.as_window("workspace.attach", whole.clone());
    let owner = bench.as_window("surface.own", whole.clone())["owner"].clone();
    assert!(owner.is_string(), "{owner}");
    for params in [
        whole.clone(),
        json!({"session": target.session}),
        json!({"workspace_id": target.workspace, "surface_ids": [target.surface]}),
    ] {
        for method in ["surface.own", "surface.disown"] {
            for answer in [
                pane.call(method, params.clone()),
                pane.call_over_the_network(method, params.clone()),
            ] {
                assert!(answer["refused"].is_string(), "{method}: {answer}");
            }
        }
    }
    let shown = bench.first_pane_of(target.workspace);
    assert_eq!(shown["surface"]["owner"], owner, "{shown}");
}
