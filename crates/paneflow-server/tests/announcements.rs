#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use paneflow_wire::client::{Control, Opened, hello};
use serde_json::{Value, json};

use crate::public_api::{Server, start_server_with};

const PATIENCE: Duration = Duration::from_secs(60);
const COPY: &str = "terminal.clipboard_written";
const NOTIFICATION: &str = "terminal.desktop_notification";
const PROGRESS: &str = "terminal.progress_report";
const BELL: &str = "terminal.bell";

pub(crate) struct Client {
    control: Box<Control>,
    heard: Vec<Value>,
    everything: Vec<String>,
}

impl Client {
    pub(crate) fn open(server: &Server) -> Self {
        let revision = paneflow_api::history::API_REVISION;
        let opened = Control::open(&server.endpoint(), &hello(revision, 1, None), PATIENCE);
        let Opened::Welcome(control) = opened.unwrap() else {
            panic!("the server did not welcome the client");
        };
        let mut client = Self {
            control,
            heard: Vec::new(),
            everything: Vec::new(),
        };
        client.call("workspace.attach_all", json!({"event_scope": "all"}));
        client
    }

    pub(crate) fn try_call(&mut self, method: &str, params: Value) -> Value {
        self.control.call(method, params).unwrap()
    }

    pub(crate) fn call(&mut self, method: &str, params: Value) -> Value {
        let answer = self.try_call(method, params);
        assert!(answer["error"].is_null(), "{method}: {answer}");
        answer["payload"].clone()
    }

    fn announcements(&mut self, terminal: &Terminal, take: bool) -> Value {
        self.call(
            "surface.announcements",
            json!({"session": terminal.session, "take": take}),
        )
    }

    fn until(&mut self, what: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        if let Some(event) = self.heard.iter().find(|event| wanted(event)) {
            return event.clone();
        }
        let deadline = Instant::now() + PATIENCE;
        loop {
            assert!(Instant::now() < deadline, "no {what} in {:#?}", self.heard);
            let event = self.control.event().unwrap();
            self.everything.push(event.to_string());
            if event["payload"]["type"] != "surface_event" {
                continue;
            }
            let event = event["payload"]["payload"].clone();
            self.heard.push(event.clone());
            if wanted(&event) {
                return event;
            }
        }
    }

    pub(crate) fn next(&mut self, kind: &str) -> Value {
        let event = self.until(kind, |event| event["type"] == kind);
        let at = self.heard.iter().position(|heard| *heard == event);
        self.heard.remove(at.unwrap())
    }

    pub(crate) fn heard_of(&self, text: &str) -> bool {
        self.everything.iter().any(|event| event.contains(text))
    }

    fn told(&self, terminal: &Terminal, kind: &str) -> Vec<&Value> {
        self.heard
            .iter()
            .filter(|event| event["session"] == terminal.session.as_str() && event["type"] == kind)
            .collect()
    }

    fn open_terminal(&mut self, name: &str, cwd: &std::path::Path) -> Terminal {
        let command = format!("{} emit", env!("CARGO_BIN_EXE_paneflow-session-fixture"));
        self.open_running(name, cwd, &command, "fixture emit pid")
    }

    pub(crate) fn open_running(
        &mut self,
        name: &str,
        cwd: &std::path::Path,
        command: &str,
        ready: &str,
    ) -> Terminal {
        self.call(
            "workspace.create",
            json!({"name": name, "cwd": cwd, "layout": {
                "type": "pane", "surfaces": [{"cwd": cwd, "command": command}],
            }}),
        );
        let rows = self.call("workspace.list", json!({}));
        let workspace = rows["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["title"] == name)
            .and_then(|row| row["workspace_id"].as_u64())
            .unwrap();
        let deadline = Instant::now() + PATIENCE;
        let terminal = loop {
            let view = self.call("workspace.view", json!({"workspace_id": workspace}));
            let surface = &view["tabs"][0]["panes"][0]["surface"];
            if let Some(session) = surface["session"].as_str() {
                break Terminal {
                    workspace,
                    surface: surface["surface_id"].as_u64().unwrap(),
                    session: session.to_string(),
                };
            }
            assert!(Instant::now() < deadline, "{view}");
            std::thread::sleep(Duration::from_millis(50));
        };
        self.shows(&terminal, ready);
        terminal
    }

    pub(crate) fn shows(&mut self, terminal: &Terminal, needle: &str) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let read = self.call("session.text", json!({"session": terminal.session}));
            let text = read["text"].as_str().unwrap();
            if text.contains(needle) {
                return;
            }
            assert!(Instant::now() < deadline, "no {needle:?} in {text}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn order(&mut self, terminal: &Terminal, order: &str) {
        self.call(
            "surface.send_text",
            json!({"session": terminal.session, "text": order, "submit": true}),
        );
        self.shows(terminal, &format!("fixture emit did {order}"));
    }
}

pub(crate) struct Terminal {
    pub(crate) workspace: u64,
    pub(crate) surface: u64,
    pub(crate) session: String,
}

pub(crate) fn start() -> (tempfile::TempDir, Server) {
    let home = tempfile::tempdir().unwrap();
    let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    std::fs::write(
        home.path().join("paneflow.json"),
        json!({"default_shell": shell, "shell_integration": false}).to_string(),
    )
    .unwrap();
    let server = start_server_with(home.path(), &[]);
    (home, server)
}

#[test]
fn a_copy_a_notification_a_progress_and_a_bell_are_one_event_each_of_their_own_surface() {
    let (_home, server) = start();
    let work = tempfile::tempdir().unwrap();
    let mut client = Client::open(&server);
    let quiet = client.open_terminal("quiet", work.path());
    let telling = client.open_terminal("telling", work.path());
    client.order(&telling, "52;c;Y29waWVkGzE=");
    client.order(&telling, "777;notify;cargo;Build finished");
    client.order(&telling, "9;4;1;40");
    client.order(&telling, "bell");
    client.until("bell", |event| event["type"] == BELL);
    client.order(&telling, "9;4;0");
    client.until("end of the progress", |event| {
        event["type"] == PROGRESS && event["payload"]["state"] == "remove"
    });

    let expected = [
        (COPY, json!({"text": "copied1", "bytes": 7}), 1),
        (
            NOTIFICATION,
            json!({"title": "cargo", "body": "Build finished"}),
            1,
        ),
        (PROGRESS, json!({"state": "set", "progress": 40}), 2),
        (BELL, json!({}), 1),
    ];
    for (kind, fields, count) in expected {
        assert!(client.told(&quiet, kind).is_empty(), "{kind}");
        let told = client.told(&telling, kind);
        assert_eq!(told.len(), count, "{kind}: {told:?}");
        assert_eq!(told[0]["surface_id"], telling.surface, "{told:?}");
        assert_eq!(told[0]["workspace_id"], telling.workspace, "{told:?}");
        for (field, value) in fields.as_object().unwrap() {
            assert_eq!(told[0]["payload"][field], *value, "{told:?}");
        }
    }
    assert_ne!(quiet.surface, telling.surface);
}

#[test]
fn two_clients_hear_a_notification_one_takes_it_and_the_next_client_catches_up_once() {
    let (_home, server) = start();
    let work = tempfile::tempdir().unwrap();
    let mut first = Client::open(&server);
    let mut second = Client::open(&server);
    let terminal = first.open_terminal("telling", work.path());
    first.order(&terminal, "9;while both listen");
    let mut ids = [&mut first, &mut second].map(|client| {
        client.until("notification", |event| event["type"] == NOTIFICATION)["payload"]["id"].clone()
    });
    assert_eq!(ids[0], ids[1]);
    let seen = first.announcements(&terminal, false);
    assert_eq!(seen["notifications"][0]["id"], ids[0].take());
    let mut taken = [
        second.announcements(&terminal, true),
        first.announcements(&terminal, true),
    ]
    .map(|read| read["notifications"].as_array().unwrap().len());
    taken.sort_unstable();
    assert_eq!(taken, [0, 1]);

    drop(second);
    first.order(&terminal, "9;while nobody takes");
    first.order(&terminal, "52;c;bWlzc2Vk");
    first.order(&terminal, "9;4;1;70");
    first.until("progress", |event| event["type"] == PROGRESS);
    let mut reopened = Client::open(&server);
    let missed = reopened.announcements(&terminal, true);
    assert_eq!(missed["notifications"].as_array().unwrap().len(), 1);
    assert_eq!(missed["notifications"][0]["body"], "while nobody takes");
    assert_eq!(missed["copy"]["text"], "missed");
    assert_eq!(missed["progress"]["progress"], 70);
    let again = reopened.announcements(&terminal, true);
    assert_eq!(again["notifications"], json!([]));
    assert_eq!(again["copy"]["id"], missed["copy"]["id"]);
}

#[test]
fn a_take_sent_again_after_a_cut_gives_the_same_notifications_and_leaves_the_next_ones() {
    let (_home, server) = start();
    let work = tempfile::tempdir().unwrap();
    let mut client = Client::open(&server);
    let terminal = client.open_terminal("telling", work.path());
    client.order(&terminal, "9;first");
    client.until("notification", |event| event["type"] == NOTIFICATION);
    let take = |id: &str| json!({"session": terminal.session, "take": true, "take_id": id});
    let bodies = |answer: Value| -> Vec<Value> {
        let notifications = answer["notifications"].as_array().unwrap();
        notifications
            .iter()
            .map(|one| one["body"].clone())
            .collect()
    };
    assert_eq!(
        bodies(client.call("surface.announcements", take("a"))),
        ["first"]
    );
    client.heard.clear();
    client.order(&terminal, "9;second");
    client.until("notification", |event| event["type"] == NOTIFICATION);
    drop(client);

    let mut back = Client::open(&server);
    for (id, expected) in [("a", "first"), ("b", "second"), ("b", "second")] {
        assert_eq!(
            bodies(back.call("surface.announcements", take(id))),
            [expected]
        );
    }
    assert!(bodies(back.call("surface.announcements", take("c"))).is_empty());
    let refused = back.try_call("surface.announcements", take(&"x".repeat(129)));
    assert_eq!(refused["error"]["code"], "bad_request", "{refused}");
}

#[test]
fn a_notification_held_by_a_client_that_leaves_goes_to_the_next_one_until_shown() {
    let (_home, server) = start();
    let work = tempfile::tempdir().unwrap();
    let mut watcher = Client::open(&server);
    let terminal = watcher.open_terminal("telling", work.path());
    watcher.order(&terminal, "9;held");
    watcher.until("notification", |event| event["type"] == NOTIFICATION);
    let ask = |mut fields: Value| {
        fields["session"] = json!(terminal.session);
        fields
    };
    let hold = |id: &str| ask(json!({"take": true, "hold": id}));
    let ask_of = |client: &mut Client, params| client.call("surface.announcements", params);

    let mut closing = Client::open(&server);
    let held = ask_of(&mut closing, hold("a"));
    assert_eq!(held["notifications"][0]["body"], "held");
    assert_eq!(held["held"], Value::Null, "{held}");
    for params in [hold("b"), ask(json!({"take": true})), ask(json!({}))] {
        let other = ask_of(&mut watcher, params);
        assert_eq!(other["notifications"], json!([]), "{other}");
        assert_eq!(other["held"], true, "{other}");
    }
    closing.control.close();

    let deadline = Instant::now() + PATIENCE;
    let next = loop {
        let next = ask_of(&mut watcher, hold("b"));
        if next["notifications"] != json!([]) {
            break next;
        }
        assert!(Instant::now() < deadline, "{next}");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(next["notifications"], held["notifications"]);
    let shown = ask(json!({"hold": "b", "shown": [held["notifications"][0]["id"]]}));
    assert_eq!(ask_of(&mut watcher, shown)["notifications"], json!([]));
    drop(watcher);
    let mut last = Client::open(&server);
    let nothing = ask_of(&mut last, hold("c"));
    assert_eq!(nothing["notifications"], json!([]), "{nothing}");
    assert_eq!(nothing["held"], Value::Null, "{nothing}");
    for wrong in [
        json!({"release": true}),
        json!({"release": true, "hold": "c", "take": true}),
        json!({"take": true, "hold": "c", "take_id": "d"}),
        json!({"take": true, "hold": "x".repeat(129)}),
    ] {
        let refused = last.try_call("surface.announcements", ask(wrong));
        assert_eq!(refused["error"]["code"], "bad_request", "{refused}");
    }
}

#[test]
fn a_single_call_gets_what_a_client_that_left_held() {
    let (_home, server) = start();
    let work = tempfile::tempdir().unwrap();
    let mut watcher = Client::open(&server);
    let terminal = watcher.open_terminal("telling", work.path());
    watcher.order(&terminal, "9;held");
    watcher.until("notification", |event| event["type"] == NOTIFICATION);
    let mut closing = Client::open(&server);
    let held = closing.call(
        "surface.announcements",
        json!({"session": terminal.session, "take": true, "hold": "a"}),
    );
    assert_eq!(held["notifications"][0]["body"], "held");
    closing.control.close();
    let deadline = Instant::now() + PATIENCE / 2;
    loop {
        let said = paneflow_ipc_client::call_lane::call_once(
            &server.endpoint(),
            "surface.announcements",
            &json!({"session": terminal.session, "take": true}),
            PATIENCE,
        )
        .unwrap();
        if said["notifications"][0]["body"] == "held" {
            assert_eq!(said["held"], Value::Null, "{said}");
            break;
        }
        assert!(Instant::now() < deadline, "{said}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

const HOLDS_AT: &str = "PANEFLOW_TEST_HOLDS_AT";
const HOLDS_OF: &str = "PANEFLOW_TEST_HOLDS_OF";

#[test]
#[ignore = "the client that a_notification_held_by_a_client_that_crashes_goes_to_the_next_one runs"]
fn a_client_that_holds_a_notification_and_crashes() {
    let (Some(endpoint), Ok(session)) = (std::env::var_os(HOLDS_AT), std::env::var(HOLDS_OF))
    else {
        return;
    };
    let revision = paneflow_api::history::API_REVISION;
    let endpoint = std::path::PathBuf::from(endpoint);
    let opened = Control::open(&endpoint, &hello(revision, 1, None), PATIENCE);
    let Opened::Welcome(mut control) = opened.unwrap() else {
        panic!("the server did not welcome the client");
    };
    let hold = json!({
        "session": session, "take": true, "hold": "crashes", "pid": std::process::id(),
    });
    let held = control.call("surface.announcements", hold).unwrap();
    println!("HELD {held}");
    std::process::exit(3);
}

#[test]
fn a_notification_held_by_a_client_that_crashes_goes_to_the_next_one() {
    let (_home, server) = start();
    let work = tempfile::tempdir().unwrap();
    let mut next = Client::open(&server);
    let terminal = next.open_terminal("telling", work.path());
    next.order(&terminal, "9;held");
    next.until("notification", |event| event["type"] == NOTIFICATION);
    let crashed = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "announcements::a_client_that_holds_a_notification_and_crashes",
            "--exact",
            "--ignored",
            "--nocapture",
        ])
        .env(HOLDS_AT, server.endpoint())
        .env(HOLDS_OF, &terminal.session)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&crashed.stdout);
    assert!(
        said.contains("HELD") && said.contains(r#""body":"held""#),
        "{said}"
    );

    let deadline = Instant::now() + PATIENCE;
    let given = loop {
        let given = next.call(
            "surface.announcements",
            json!({"session": terminal.session, "take": true, "hold": "next"}),
        );
        if given["notifications"] != json!([]) {
            break given;
        }
        assert!(Instant::now() < deadline, "{given}");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(given["notifications"][0]["body"], "held");
    let clients = next.call("client.list", json!({}));
    assert!(
        clients["clients"]
            .as_array()
            .unwrap()
            .iter()
            .any(|client| client["connection_lost_at"].is_string()),
        "the server waited until it forgot the client: {clients}"
    );
}

#[test]
fn a_program_that_floods_its_terminal_sends_few_events_and_always_its_last_copy() {
    let (_home, server) = start();
    let work = tempfile::tempdir().unwrap();
    let mut client = Client::open(&server);
    let terminal = client.open_terminal("flooding", work.path());
    client.order(&terminal, "announce 5000");
    client.until("last copy", |event| {
        event["type"] == COPY && event["payload"]["text"] == "last"
    });
    client.until("last progress", |event| {
        event["type"] == PROGRESS && event["payload"]["state"] == "error"
    });
    assert_eq!(client.told(&terminal, NOTIFICATION).len(), 3);
    assert_eq!(
        client.announcements(&terminal, false)["copy"]["text"],
        "last"
    );
}

#[test]
fn a_program_that_asks_for_the_clipboard_gets_no_answer_and_nobody_is_told() {
    let (_home, server) = start();
    let work = tempfile::tempdir().unwrap();
    let mut client = Client::open(&server);
    let terminal = client.open_terminal("asking", work.path());
    client.order(&terminal, "52;c;c2VjcmV0");
    client.until("copy", |event| event["type"] == COPY);
    let shown = |client: &mut Client| {
        let read = client.call("session.text", json!({"session": terminal.session}));
        read["text"].as_str().unwrap().matches("c2VjcmV0").count()
    };
    let before = shown(&mut client);
    client.order(&terminal, "52;c;?");
    client.call(
        "surface.send_text",
        json!({"session": terminal.session, "text": "", "submit": true}),
    );
    std::thread::sleep(Duration::from_secs(1));
    client.order(&terminal, "9;asked");
    client.until("notification", |event| event["type"] == NOTIFICATION);
    assert_eq!(client.told(&terminal, COPY).len(), 1, "{:#?}", client.heard);
    assert_eq!(shown(&mut client), before);
}
