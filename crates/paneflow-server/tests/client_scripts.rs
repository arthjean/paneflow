#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::time::{Duration, Instant};

use paneflow_api::history::{API_MIN_REVISION, API_REVISION};
use paneflow_wire::client::{Control, Opened, hello};
use serde_json::{Value, json};

use crate::one_server::{
    PATIENCE, Server, control, host_identity, serve, server_executable, stop_server,
};

struct Bench {
    home: tempfile::TempDir,
    server: Option<Server>,
    workspace: u64,
    surface: u64,
}

impl Drop for Bench {
    fn drop(&mut self) {
        if let Some(server) = self.server.take()
            && !std::thread::panicking()
        {
            stop_server(server);
        }
    }
}

fn asked(client: &mut Control, method: &str, payload: Value) -> Value {
    let answer = client.call(method, payload).unwrap();
    assert!(answer.get("error").is_none(), "{method}: {answer}");
    answer["payload"].clone()
}

fn refused(client: &mut Control, method: &str, payload: Value) -> Value {
    let answer = client.call(method, payload).unwrap();
    assert!(answer.get("error").is_some(), "{method}: {answer}");
    answer["error"].clone()
}

fn payload(event: &Value) -> &Value {
    &event["payload"]["payload"]
}

fn once(home: &Path, method: &str, payload: Value) -> Value {
    let body = json!({"api_revision": API_REVISION, "method": method, "payload": payload});
    paneflow_wire::client::call_once(&paneflow_home::host_endpoint_path(home), &body, PATIENCE)
        .unwrap()
        .json()
        .unwrap()
}

fn next(client: &mut Control, kind: &str, wanted: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + PATIENCE;
    loop {
        assert!(Instant::now() < deadline, "no {kind} event arrived");
        let event = client.event().unwrap();
        if event["payload"]["type"] == kind && wanted(payload(&event)) {
            return payload(&event).clone();
        }
    }
}

fn heard(client: &mut Control) -> Vec<(String, Value)> {
    asked(client, "system.ping", json!({}));
    client.set_timeout(Duration::from_millis(300));
    let mut events = Vec::new();
    while let Ok(event) = client.event() {
        events.push((
            event["payload"]["type"].as_str().unwrap().to_string(),
            payload(&event).clone(),
        ));
    }
    client.set_timeout(PATIENCE);
    events
}

fn give(client: &mut Control, source: &str) -> Value {
    asked(
        client,
        "client.set_script",
        json!({"scripts": [{"name": "keys.lua", "source": source}]}),
    )
}

fn labels(source: &str) -> String {
    format!(
        "paneflow.bind('f5', function() paneflow.client.set_label{{ label = '{source}' }} return true end)"
    )
}

fn follow_prompts(client: &mut Control) {
    asked(
        client,
        "client.follow",
        json!({"method": "prompt.follow", "params": {"kinds": ["input", "pick"]}}),
    );
}

fn prompt(client: &mut Control, kind: &str) -> Value {
    next(client, "prompt.follow", |frame| frame["type"] == kind)
}

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !ready() {
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(20));
    }
}

impl Bench {
    fn open(init: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("init.lua"), init).unwrap();
        let server = serve(home.path(), &server_executable(), &[]);
        host_identity(home.path());
        let mut bench = Self {
            home,
            server: Some(server),
            workspace: 0,
            surface: 0,
        };
        let mut client = bench.client(None);
        let created = asked(
            &mut client,
            "workspace.create",
            json!({"name": "work", "cwd": bench.home.path()}),
        );
        bench.workspace = created["workspace_id"].as_u64().unwrap();
        bench.surface = created["tabs"][0]["panes"][0]["surface"]["surface_id"]
            .as_u64()
            .unwrap();
        client.close();
        bench
    }

    fn home(&self) -> &Path {
        self.home.path()
    }

    fn connect(&self, hello: &Value) -> Box<Control> {
        let endpoint = paneflow_home::host_endpoint_path(self.home());
        match Control::open(&endpoint, hello, PATIENCE).unwrap() {
            Opened::Welcome(control) => control,
            _ => panic!("the server did not welcome the client"),
        }
    }

    fn client(&self, label: Option<&str>) -> Box<Control> {
        let mut hello = hello(API_REVISION, API_MIN_REVISION, None);
        hello["client"]["kind"] = json!("app");
        hello["client"]["label"] = json!(label);
        self.connect(&hello)
    }

    fn key(&self, name: &str) -> Value {
        json!({
            "workspace_id": self.workspace,
            "surface_id": self.surface,
            "key": {
                "key": name, "mods": "", "consumed_mods": "", "text": "",
                "unshifted_codepoint": 0, "composing": false, "action": "press",
            },
        })
    }

    fn press(&self, client: &mut Control, name: &str) -> Value {
        asked(client, "client.key", self.key(name))
    }

    fn act(&self, client: &mut Control, action: &str, more: Value) -> Value {
        let mut asking = json!({
            "action": action, "workspace_id": self.workspace, "surface_id": self.surface,
        });
        for (name, value) in more.as_object().unwrap() {
            asking[name] = value.clone();
        }
        asked(client, "client.action", asking)
    }

    fn label_of(&self, client: &mut Control) -> Value {
        let id = client.client_id().to_string();
        asked(client, "client.inspect", json!({"client_id": id}))["client"]["info"]["label"].clone()
    }

    fn names(&self, client: &mut Control) -> Vec<String> {
        asked(client, "workspace.list", json!({}))["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .map(|workspace| workspace["title"].as_str().unwrap().to_string())
            .collect()
    }
}

const CONFIGURATION: &str = "\
    shared = 'the server'\n\
    paneflow.bind('f5', function() paneflow.workspace.create{ name = 'configured' } return true end)\n\
    paneflow.action{ name = 'read_shared', title = 'Read', run = function() return tostring(shared) end }\n\
    paneflow.action{ name = 'made_by_a_client', title = 'Nil', run = function() return tostring(leaked) end }";

#[test]
fn two_clients_with_different_scripts_get_different_shortcuts_and_a_third_keeps_the_configuration()
{
    let bench = Bench::open(CONFIGURATION);
    let (mut first, mut second, mut third) =
        (bench.client(None), bench.client(None), bench.client(None));
    let set = give(&mut first, &labels("first"));
    assert_eq!(set["bindings"][0]["key"], "f5", "{set}");
    assert_eq!(set["bindings"][0]["source"], "keys.lua:1", "{set}");
    assert_eq!(set["diagnostics"], json!([]), "{set}");
    assert!(set.get("all_keys").is_none(), "{set}");
    give(&mut second, &labels("second"));
    for client in [&mut first, &mut second] {
        assert_eq!(bench.press(client, "f5")["handled"], true);
    }
    assert_eq!(bench.label_of(&mut first), "first");
    assert_eq!(bench.label_of(&mut second), "second");
    assert_eq!(bench.names(&mut third), ["work"], "the configuration ran");
    assert_eq!(bench.press(&mut third, "f5")["handled"], true);
    assert!(bench.names(&mut third).contains(&"configured".to_string()));

    let own = give(
        &mut first,
        "leaked = 'from a client'\n\
         shared = 'changed'\n\
         paneflow.bind('f6', function()\n\
           paneflow.client.set_label{ label = tostring(shared) .. '/' .. tostring(paneflow.exec) }\n\
           return true\n\
         end)",
    );
    assert_eq!(own["bindings"].as_array().unwrap().len(), 1, "{own}");
    bench.press(&mut first, "f6");
    assert_eq!(bench.label_of(&mut first), "changed/nil");
    let read =
        |client: &mut Control, action| bench.act(client, action, json!({}))["result"].clone();
    assert_eq!(read(&mut first, "read_shared"), "the server");
    assert_eq!(read(&mut first, "made_by_a_client"), "nil");
    give(
        &mut second,
        "paneflow.bind('f6', function() paneflow.client.set_label{ label = tostring(leaked) } return true end)",
    );
    bench.press(&mut second, "f6");
    assert_eq!(bench.label_of(&mut second), "nil");
}

#[test]
fn a_script_comes_after_the_configuration_and_before_the_forced_choices_of_its_client() {
    let bench = Bench::open(
        "paneflow.action{ name = 'configured', title = 'Configured', args = { n = 'integer?' }, run = function() end }\n\
         paneflow.bind('f5','configured') paneflow.bind('f6','configured') paneflow.bind('f7','configured')",
    );
    let mut client = bench.client(None);
    give(
        &mut client,
        "paneflow.bind('f6','new_tab') paneflow.bind('f7','next_tab') paneflow.bind('f8','configured')\n\
         paneflow.action{ name = 'mine', title = 'Mine', run = function() end }",
    );
    let layers = json!({
        "defaults": [{"name": "mine", "bindings": [
            {"keys": ["f5"], "action": "previous_tab"}, {"keys": ["f9"], "action": "previous_tab"},
        ]}],
        "overrides": [{"name": "forced", "bindings": [{"keys": ["f7"], "action": "toggle_zoom"}]}],
    });
    let listed = asked(&mut client, "client.keymap", layers.clone());
    let bound = |key: &str| {
        let row = listed["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["key"] == key)
            .unwrap_or_else(|| panic!("{key} is not bound: {listed}"));
        (row["action"].clone(), row["target"].clone())
    };
    assert_eq!(bound("f5"), (json!("configured"), json!("lua")));
    assert_eq!(bound("f6"), (json!("new_tab"), json!("builtin")));
    assert_eq!(bound("f7"), (json!("toggle_zoom"), json!("builtin")));
    assert_eq!(bound("f8"), (json!("configured"), json!("lua")));
    assert_eq!(bound("f9").0, "previous_tab");
    assert!(
        listed["actions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|action| action["name"] != "mine"),
        "{listed}"
    );
    let mut actions = listed["actions"].as_array().unwrap().iter();
    let configured = actions
        .find(|action| action["name"] == "configured")
        .unwrap();
    assert_eq!(configured["kind"], "lua", "{configured}");
    assert_eq!(
        configured["args"]["properties"]["n"]["type"], "integer",
        "{configured}"
    );
    let mut other = bench.client(None);
    let elsewhere = asked(&mut other, "client.keymap", json!({}));
    assert!(!elsewhere.to_string().contains("keys.lua"), "{elsewhere}");

    asked(&mut client, "client.set_script", json!({"scripts": []}));
    let removed = asked(&mut client, "client.keymap", layers);
    assert!(!removed.to_string().contains("keys.lua"), "{removed}");
}

#[test]
fn a_failed_script_leaves_the_former_one_and_says_where_it_failed() {
    let bench = Bench::open("");
    let mut client = bench.client(None);
    give(&mut client, &labels("kept"));
    for (source, said) in [
        ("local = 3", "keys.lua:1"),
        ("\nerror('broken')", "keys.lua:2"),
        ("\u{1b}Lua", "keys.lua"),
        ("while true do end", "timeout"),
        ("paneflow.exec{ 'cmd' }", "keys.lua:1"),
        ("return io.open('init.lua')", "keys.lua:1"),
        ("paneflow.workspace.list{} require('os')", "keys.lua:1"),
    ] {
        let error = refused(
            &mut client,
            "client.set_script",
            json!({"scripts": [{"name": "keys.lua", "source": source}]}),
        );
        assert_eq!(error["code"], "bad_request", "{source}: {error}");
        assert_eq!(error["data"]["reason"], "script_refused", "{error}");
        assert!(error.to_string().contains(said), "{source}: {error}");
        let problem = &error["data"]["diagnostics"][0];
        assert_eq!(problem["severity"], "error", "{error}");
        if said.contains(':') {
            assert_eq!(problem["file"], "keys.lua", "{error}");
        }
    }
    bench.press(&mut client, "f5");
    assert_eq!(bench.label_of(&mut client), "kept");
}

#[test]
fn a_function_that_never_ends_is_stopped_while_every_other_client_is_served() {
    let bench = Bench::open(CONFIGURATION);
    let (mut hostile, mut other) = (bench.client(None), bench.client(None));
    give(
        &mut hostile,
        "paneflow.bind('f5', function() while true do pcall(string.rep, 'a', 10) end end)\n\
         paneflow.bind('f6', function() paneflow.client.set_label{ label = 'alive' } return true end)",
    );
    let waiting = hostile.send_request("client.key", bench.key("f5")).unwrap();
    assert_eq!(bench.press(&mut other, "f5")["handled"], true);
    give(&mut other, &labels("other"));
    asked(&mut other, "client.keymap", json!({}));
    assert_eq!(bench.press(&mut other, "f5")["handled"], true);
    assert_eq!(bench.label_of(&mut other), "other");
    let stopped = hostile.response(&waiting).unwrap();
    assert!(stopped.to_string().contains("timeout"), "{stopped}");
    bench.press(&mut hostile, "f6");
    assert_eq!(bench.label_of(&mut hostile), "alive");
}

#[test]
fn a_script_acts_as_its_client_and_never_gives_a_script_itself() {
    let bench = Bench::open("");
    let mut client = bench.client(None);
    give(
        &mut client,
        "paneflow.bind('f5', function(ctx)\n\
           local set, why = paneflow.client.set_script{ scripts = { { source = '' } } }\n\
           assert(set == nil and why:find('client scripts cannot call client.set_script', 1, true), tostring(why))\n\
           local queued, no = pcall(paneflow.client.queue, 'counters', nil, { client_id = 'client:other' })\n\
           assert(not queued and tostring(no):find('its own client only', 1, true), tostring(no))\n\
           local seen = paneflow.client.inspect{ client_id = ctx.client_id }\n\
           paneflow.client.set_label{ label = seen.client.info.kind }\n\
           return true\n\
         end)",
    );
    let pressed = client.call("client.key", bench.key("f5")).unwrap();
    assert_eq!(pressed["payload"]["handled"], true, "{pressed}");
    assert_eq!(bench.label_of(&mut client), "app");
}

#[test]
fn a_client_that_leaves_takes_its_script_its_question_and_its_place_with_it() {
    let bench = Bench::open("");
    let mut window = bench.client(None);
    follow_prompts(&mut window);
    asked(
        &mut window,
        "workspace.attach_all",
        json!({"event_scope": "all"}),
    );
    let asks =
        "paneflow.bind('f5', function() paneflow.ui.input{ title = 'Name' } return true end)";
    let mut leaver = bench.client(None);
    let leaver_id = leaver.client_id().to_string();
    asked(
        &mut leaver,
        "workspace.attach",
        json!({"workspace_id": bench.workspace}),
    );
    give(&mut leaver, asks);
    leaver.send_request("client.key", bench.key("f5")).unwrap();
    let shown = prompt(&mut window, "requested");
    leaver.close();
    let ended = prompt(&mut window, "ended");
    assert_eq!(ended["id"], shown["id"], "{ended}");
    assert_eq!(ended["reason"], "cancelled", "{ended}");
    let late = refused(
        &mut window,
        "prompt.reply",
        json!({"id": shown["id"], "token": shown["token"], "answer": "late"}),
    );
    assert_eq!(late["data"]["reason"], "not_pending", "{late}");
    let unknown = refused(
        &mut window,
        "client.inspect",
        json!({"client_id": leaver_id}),
    );
    assert_eq!(unknown["code"], "not_found", "{unknown}");
}

#[test]
fn a_question_answered_in_one_window_closes_in_the_other_once_even_in_a_race() {
    let bench = Bench::open(
        "paneflow.action{ name = 'ask', title = 'Ask', run = function()\n\
           return paneflow.ui.pick{ title = 'Deploy', items = { 'prod', 'staging' } }\n\
         end }",
    );
    let mut asker = bench.client(None);
    let mut windows = [bench.client(None), bench.client(None)];
    windows.iter_mut().for_each(|window| follow_prompts(window));
    let asking =
        |asker: &mut Control| {
            asker
            .send_request("client.action", json!({
                "action": "ask", "workspace_id": bench.workspace, "surface_id": bench.surface,
            }))
            .unwrap()
        };
    for _ in 0..5 {
        let action = asking(&mut asker);
        let shown = windows.each_mut().map(|window| prompt(window, "requested"));
        assert_eq!(shown[0]["origin"]["name"], "ask", "{}", shown[0]);
        assert_eq!(shown[0]["id"], shown[1]["id"]);
        assert!(shown[0]["remaining_ms"].is_u64(), "{}", shown[0]);
        let start = std::sync::Barrier::new(2);
        let answers = std::thread::scope(|scope| {
            let racing = windows
                .iter_mut()
                .zip(&shown)
                .zip(["prod", "staging"])
                .map(|((window, shown), answer)| {
                    let start = &start;
                    scope.spawn(move || {
                        start.wait();
                        window
                            .call(
                                "prompt.reply",
                                json!({"id": shown["id"], "token": shown["token"], "answer": answer}),
                            )
                            .unwrap()
                    })
                })
                .collect::<Vec<_>>();
            racing
                .into_iter()
                .map(|thread| thread.join().unwrap())
                .collect::<Vec<_>>()
        });
        let won: Vec<bool> = answers
            .iter()
            .map(|answer| answer.get("error").is_none())
            .collect();
        assert_eq!(won.iter().filter(|won| **won).count(), 1, "{answers:?}");
        let result = asker.response(&action).unwrap();
        let expected = if won[0] { "prod" } else { "staging" };
        assert_eq!(result["payload"]["result"], expected, "{result}");
        for window in &mut windows {
            let ends: Vec<_> = heard(window)
                .into_iter()
                .filter(|(kind, frame)| kind == "prompt.follow" && frame["type"] == "ended")
                .collect();
            assert_eq!(ends.len(), 1, "{ends:?}");
            assert_eq!(ends[0].1["id"], shown[0]["id"]);
            assert_eq!(ends[0].1["reason"], "answered");
        }
    }
}

#[test]
fn a_window_that_cannot_show_a_question_leaves_it_to_the_others() {
    let bench = Bench::open(
        "paneflow.action{ name = 'ask', title = 'Ask', run = function()\n\
           local answer, reason = paneflow.ui.input{ title = 'Name' }\n\
           return answer or reason\n\
         end }",
    );
    let mut asker = bench.client(None);
    let (mut unable, mut able) = (bench.client(None), bench.client(None));
    follow_prompts(&mut unable);
    follow_prompts(&mut able);
    let ask =
        json!({"action": "ask", "workspace_id": bench.workspace, "surface_id": bench.surface});
    let cannot = |client: &mut Control, shown: &Value| {
        asked(
            client,
            "prompt.reply",
            json!({"id": shown["id"], "token": shown["token"], "not_supported": true}),
        );
    };
    let action = asker.send_request("client.action", ask.clone()).unwrap();
    let shown = prompt(&mut unable, "requested");
    cannot(&mut unable, &shown);
    let shown = prompt(&mut able, "requested");
    asked(
        &mut able,
        "prompt.reply",
        json!({"id": shown["id"], "token": shown["token"], "answer": "ok"}),
    );
    assert_eq!(asker.response(&action).unwrap()["payload"]["result"], "ok");

    let action = asker.send_request("client.action", ask).unwrap();
    for client in [&mut unable, &mut able] {
        let shown = prompt(client, "requested");
        cannot(client, &shown);
    }
    assert_eq!(
        asker.response(&action).unwrap()["payload"]["result"],
        "unsupported"
    );
    assert_eq!(
        next(&mut able, "prompt.follow", |frame| frame["type"] == "ended"
            && frame["reason"] == "unsupported")["type"],
        "ended"
    );
}

#[test]
fn a_question_lets_the_next_ordered_request_start_and_the_answer_names_it() {
    let bench = Bench::open(
        "paneflow.action{ name = 'ask', title = 'Ask', run = function()\n\
           return paneflow.ui.input{ title = 'Name' }\n\
         end }\n\
         paneflow.action{ name = 'quick', title = 'Quick', run = function() return 'quick' end }",
    );
    let (mut asker, mut window) = (bench.client(None), bench.client(None));
    follow_prompts(&mut window);
    let action = |name: &str| json!({"action": name, "workspace_id": bench.workspace, "surface_id": bench.surface});
    let first = asker.send_request("client.action", action("ask")).unwrap();
    let second = asker
        .send_request("client.action", action("quick"))
        .unwrap();
    let quick = asker.response(&second).unwrap();
    assert_eq!(quick["payload"]["result"], "quick", "{quick}");
    assert_eq!(quick["payload"]["ordered_after"], json!(first), "{quick}");
    let shown = prompt(&mut window, "requested");
    asked(
        &mut window,
        "prompt.reply",
        json!({"id": shown["id"], "token": shown["token"], "answer": "done"}),
    );
    let asked_first = asker.response(&first).unwrap();
    assert_eq!(asked_first["payload"]["result"], "done", "{asked_first}");
}

#[test]
fn arrivals_departures_changes_and_places_of_clients_are_heard_and_listed() {
    let bench = Bench::open("");
    let mut watcher = bench.client(None);
    asked(
        &mut watcher,
        "workspace.attach_all",
        json!({"event_scope": "all"}),
    );
    let mut client = bench.client(Some("  desk  "));
    let id = client.client_id().to_string();
    let joined = next(&mut watcher, "client_joined", |event| {
        event["client"]["client_id"] == *id
    });
    assert_eq!(joined["client"]["info"]["label"], "desk", "{joined}");
    assert!(joined["client"]["connected_at"].is_string(), "{joined}");
    asked(
        &mut client,
        "workspace.attach",
        json!({"workspace_id": bench.workspace}),
    );
    let connected = next(&mut watcher, "client_connected", |event| {
        event["client_id"] == *id
    });
    assert_eq!(connected["workspace_id"], bench.workspace, "{connected}");
    assert!(connected["connected_at"].is_string(), "{connected}");
    assert!(connected["identity"].is_object(), "{connected}");
    assert_eq!(
        asked(&mut client, "client.set_label", json!({"label": " left "})),
        json!({"label": "left"})
    );
    next(&mut watcher, "client_changed", |event| {
        event["client"]["info"]["label"] == "left"
    });
    asked(
        &mut client,
        "client.keymap",
        json!({"actions": [{"name": "open_drawer", "repeats": true}]}),
    );
    let inspected = asked(&mut watcher, "client.inspect", json!({"client_id": id}));
    assert_eq!(
        inspected["actions"],
        json!([{"name": "open_drawer", "repeats": true}])
    );
    assert_eq!(
        inspected["client"]["workspace_ids"],
        json!([bench.workspace])
    );
    asked(&mut client, "client.keymap", json!({}));
    let again = asked(&mut watcher, "client.inspect", json!({"client_id": id}));
    assert_eq!(again["actions"], inspected["actions"]);
    let ids = |listed: &Value| {
        listed["clients"]
            .as_array()
            .unwrap()
            .iter()
            .map(|client| client["client_id"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let in_workspace = asked(
        &mut watcher,
        "workspace.list_clients",
        json!({"workspace_id": bench.workspace}),
    );
    assert_eq!(ids(&in_workspace), [watcher.client_id(), &id]);
    assert_eq!(in_workspace["clients"][1]["info"]["label"], "left");
    assert_eq!(in_workspace["clients"][1]["connection_state"], "connected");
    let filtered = asked(
        &mut watcher,
        "client.list",
        json!({"workspace_id": bench.workspace}),
    );
    assert_eq!(ids(&filtered), ids(&in_workspace));
    let missing = refused(
        &mut watcher,
        "workspace.list_clients",
        json!({"workspace_id": 999}),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");

    let token = client.reconnect_token().to_string();
    client.into_socket().drop_without_close();
    let lost = next(&mut watcher, "client_connection_changed", |event| {
        event["client_id"] == *id
    });
    assert_eq!(lost["connection_state"], "lost", "{lost}");
    assert!(lost["connection_lost_at"].is_string(), "{lost}");
    let listed = asked(
        &mut watcher,
        "workspace.list_clients",
        json!({"workspace_id": bench.workspace}),
    );
    assert_eq!(listed["clients"][1]["connection_state"], "lost", "{listed}");
    assert!(listed["clients"][1]["connection_lost_at"].is_string());
    let mut returning = hello(API_REVISION, API_MIN_REVISION, Some(&token));
    returning["client"]["kind"] = json!("app");
    let back = bench.connect(&returning);
    assert_eq!(back.client_id(), id);
    let returned = next(&mut watcher, "client_connection_changed", |event| {
        event["client_id"] == *id
    });
    assert_eq!(returned["connection_state"], "connected", "{returned}");
    assert!(returned.get("connection_lost_at").is_none(), "{returned}");
    back.close();
    let gone = next(&mut watcher, "client_disconnected", |event| {
        event["client_id"] == *id
    });
    assert_eq!(gone["workspace_id"], bench.workspace, "{gone}");
    assert!(gone["identity"].is_object(), "{gone}");
    next(&mut watcher, "client_left", |event| {
        event["client_id"] == *id
    });
}

#[test]
fn every_way_to_ask_a_client_is_announced_with_its_requester_and_its_outcome() {
    let bench = Bench::open("");
    let mut watcher = bench.client(None);
    asked(
        &mut watcher,
        "workspace.attach_all",
        json!({"event_scope": "all"}),
    );
    let mut caller = bench.client(Some("caller"));
    let mut target = bench.client(None);
    let target_id = target.client_id().to_string();
    let perform = |timeout_ms: u64| {
        json!({
            "client_id": target_id, "action": "counters", "args": {"n": 1}, "origin": "palette",
            "workspace_id": bench.workspace, "surface_id": bench.surface, "timeout_ms": timeout_ms,
        })
    };
    let mut run = |timeout_ms: u64, reply: Option<Value>| {
        let id = caller
            .send_request("client.perform", perform(timeout_ms))
            .unwrap();
        let request = next(&mut target, "client.perform", |_| true);
        if let Some(reply) = reply {
            let mut answer = json!({"request_id": request["request_id"]});
            let field = if reply.get("code").is_some() {
                "error"
            } else {
                "result"
            };
            answer[field] = reply;
            asked(&mut target, "client.reply", answer);
        }
        let answer = caller.response(&id).unwrap();
        let event = next(&mut watcher, "client_performed", |_| true);
        (request, answer, event)
    };
    let (request, answer, event) = run(20_000, Some(json!({"done": 1})));
    assert_eq!(request["origin"], "palette", "{request}");
    assert_eq!(request["workspace_id"], bench.workspace, "{request}");
    assert_eq!(request["surface_id"], bench.surface, "{request}");
    assert_eq!(request["requester"]["info"]["label"], "caller", "{request}");
    assert!(request["requester"]["identity"].is_object(), "{request}");
    assert_eq!(
        answer["payload"],
        json!({"result": {"done": 1}, "performed_by": target_id})
    );
    assert_eq!(event["client_id"], *target_id, "{event}");
    assert_eq!(event["action"], "counters", "{event}");
    assert_eq!(event["outcome"], "performed", "{event}");
    assert_eq!(
        event["requester"]["client_id"],
        request["requester"]["client_id"]
    );
    for (code, outcome) in [("not_supported", "refused"), ("broken", "failed")] {
        let (_, answer, event) = run(20_000, Some(json!({"code": code, "message": "no"})));
        assert_eq!(answer["error"]["code"], "conflict", "{answer}");
        assert_eq!(answer["error"]["data"]["client_error"], code, "{answer}");
        assert_eq!(event["outcome"], outcome, "{event}");
        assert_eq!(event["error"], json!({"code": code, "message": "no"}));
    }
    let (_, answer, event) = run(100, None);
    assert_eq!(answer["error"]["code"], "timeout", "{answer}");
    assert_eq!(event["outcome"], "timeout", "{event}");
}

#[test]
fn an_action_reads_who_asked_and_reaches_a_named_client_and_another_server_through_it() {
    let bench = Bench::open(
        "assert(#paneflow.client.servers() == 0)\n\
         paneflow.action{ name = 'where', title = 'Where', args = { n = 'integer?' },\n\
           run = function(ctx, args)\n\
             return { workspace = ctx.workspace_id, surface = ctx.surface_id, origin = ctx.origin,\n\
                      client = ctx.client_id, server = ctx.server, n = args.n,\n\
                      names = table.concat(paneflow.client.servers(), ',') }\n\
           end }\n\
         paneflow.action{ name = 'remote', title = 'Remote', run = function()\n\
             local answer, why = paneflow.client.server('build').call('system.ping', { a = 1 })\n\
             return { answer = answer, why = why }\n\
           end }\n\
         paneflow.action{ name = 'queue', title = 'Queue', args = { to = 'string?', workspace = 'integer?', surface = 'integer?' }, run = function(ctx, args)\n\
             local options = nil\n\
             if args.to then options = { client_id = args.to } end\n\
             if args.workspace then options = { workspace_id = args.workspace } end\n\
             if args.surface then options = { surface_id = args.surface } end\n\
             paneflow.client.queue('open_drawer', { side = 'left' }, options)\n\
             return true\n\
           end }",
    );
    let (mut client, mut app) = (bench.client(None), bench.client(None));
    let servers = json!([
        {"name": "workstation", "id": "srv-2"},
        {"name": "build", "id": "srv-1"},
    ]);
    let seen = bench.act(
        &mut client,
        "where",
        json!({"args": {"n": 4}, "origin": "palette", "servers": servers, "server": "build"}),
    );
    assert_eq!(seen["handled"], true, "{seen}");
    assert_eq!(
        seen["result"],
        json!({
            "workspace": bench.workspace, "surface": bench.surface, "origin": "palette",
            "client": client.client_id(), "server": "build", "n": 4, "names": "workstation,build",
        })
    );
    let other = bench.act(&mut app, "where", json!({}));
    assert_eq!(other["result"]["names"], "", "{other}");
    let listed = asked(&mut client, "action.list", json!({}));
    let schema = listed["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|action| action["name"] == "where")
        .unwrap()["args"]
        .clone();
    assert_eq!(schema["properties"]["n"]["type"], "integer", "{listed}");

    let remote = |client: &mut Control, reply: Value| {
        let id = client
            .send_request(
                "client.action",
                json!({
                    "action": "remote", "workspace_id": bench.workspace,
                    "surface_id": bench.surface, "servers": servers,
                }),
            )
            .unwrap();
        let call = next(client, "client_call_requested", |_| true);
        assert_eq!(call["server"], "srv-1", "{call}");
        assert_eq!(call["method"], "system.ping", "{call}");
        assert_eq!(call["args"], json!({"a": 1}), "{call}");
        let mut answer = reply;
        answer["request_id"] = call["request_id"].clone();
        asked(client, "client.reply", answer);
        client.response(&id).unwrap()["payload"]["result"].clone()
    };
    assert_eq!(
        remote(&mut client, json!({"result": {"pong": true}})),
        json!({"answer": {"pong": true}})
    );
    let failed = remote(
        &mut client,
        json!({"error": {"code": "refused", "message": "that server refused"}}),
    );
    assert!(
        failed["why"]
            .as_str()
            .unwrap()
            .contains("that server refused"),
        "{failed}"
    );

    asked(
        &mut app,
        "workspace.attach",
        json!({"workspace_id": bench.workspace}),
    );
    let app_id = app.client_id().to_string();
    for target in [
        json!({"to": app_id}),
        json!({"workspace": bench.workspace}),
        json!({"surface": bench.surface}),
    ] {
        bench.act(&mut client, "queue", json!({"args": target}));
        let queued = next(&mut app, "client_action", |_| true);
        assert_eq!(queued["action"], "open_drawer", "{queued}");
        assert_eq!(queued["args"], json!({"side": "left"}), "{queued}");
    }
    let nobody = once(
        bench.home(),
        "action.invoke",
        json!({"name": "queue", "args": {}, "ctx": {"origin": "api"}, "wait_ms": 10_000}),
    );
    assert!(nobody.to_string().contains("pass client_id"), "{nobody}");
}

#[test]
fn a_script_hears_the_events_of_its_workspaces_and_is_told_once_what_it_missed() {
    let bench = Bench::open("");
    let mut client = bench.client(None);
    let id = client.client_id().to_string();
    asked(
        &mut client,
        "workspace.attach_all",
        json!({"event_scope": "all"}),
    );
    give(
        &mut client,
        "paneflow.on('workspace.renamed', function() paneflow.client.set_label{ label = 'heard' } end)",
    );
    let created = asked(
        &mut client,
        "workspace.create",
        json!({"name": "second", "cwd": bench.home()}),
    );
    assert!(created["workspace_id"].is_u64());
    let mut other = bench.client(None);
    asked(
        &mut other,
        "layout.apply",
        json!({"op": {"op": "rename_workspace", "workspace": bench.workspace, "title": "renamed"}}),
    );
    wait_until("the script hearing the event", || {
        bench.label_of(&mut client) == "heard"
    });

    give(
        &mut client,
        "paneflow.on('surface.renamed', function() while true do end end)",
    );
    for turn in 0..1_200 {
        asked(
            &mut other,
            "layout.apply",
            json!({"op": {"op": "rename_surface", "surface": bench.surface, "name": format!("n{turn}")}}),
        );
    }
    let missed: Vec<_> = heard(&mut client)
        .into_iter()
        .filter(|(kind, _)| kind == "client_script_events_dropped")
        .collect();
    assert_eq!(missed.len(), 1, "{missed:?}");
    assert_eq!(missed[0].1["client_id"], *id);
    let first = missed[0].1["event_name"].as_str().unwrap();
    assert!(
        first != "surface.renamed" || missed[0].1["workspace_id"] == bench.workspace,
        "{missed:?}"
    );
}

#[test]
fn too_much_is_refused_and_a_single_http_call_has_no_script() {
    let bench = Bench::open("");
    let mut client = bench.client(None);
    let many: Vec<Value> = (0..17).map(|_| json!({"source": ""})).collect();
    for scripts in [
        json!(many),
        json!([{"source": format!("--{}", "x".repeat(512 * 1024))}]),
        json!([{"name": "a\nb", "source": ""}]),
        json!([{"name": "", "source": ""}]),
    ] {
        let error = refused(
            &mut client,
            "client.set_script",
            json!({"scripts": scripts}),
        );
        assert_eq!(error["code"], "bad_request", "{error}");
    }
    for label in ["x".repeat(65), "a\nb".to_string()] {
        let error = refused(&mut client, "client.set_label", json!({"label": label}));
        assert_eq!(error["code"], "bad_request", "{error}");
    }
    for (method, params) in [
        ("client.set_script", json!({"scripts": []})),
        ("client.set_label", json!({"label": "x"})),
    ] {
        let answer = once(bench.home(), method, params).to_string();
        assert!(answer.contains("not_supported"), "{method}: {answer}");
    }
}

#[test]
fn a_paired_device_gives_a_script_that_can_do_no_more_than_the_device_and_dies_with_its_pairing() {
    use paneflow_host::pairing::Device;
    let home = tempfile::tempdir().unwrap();
    let laptop = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("paneflow.json"),
        json!({"server": {"pairing": {"listen": ["127.0.0.1:0"]}}}).to_string(),
    )
    .unwrap();
    let server = serve(home.path(), &server_executable(), &[]);
    host_identity(home.path());
    let mut local = control(home.path());
    let link = asked(&mut local, "server.pairing.open", json!({"name": "Studio"}))["link"]
        .as_str()
        .unwrap()
        .to_owned();
    let device = Device::generate().unwrap();
    let pending = device.begin(&link, "Laptop").unwrap();
    let id = json!({"device_id": pending.request.device_id});
    asked(&mut local, "server.pairing.confirm", id.clone());
    let entry = pending.wait(laptop.path()).unwrap();
    let endpoint = entry.endpoint().unwrap();
    let opened = Control::open(
        endpoint,
        &hello(API_REVISION, API_MIN_REVISION, None),
        PATIENCE,
    )
    .unwrap();
    let Opened::Welcome(mut remote) = opened else {
        panic!("the paired device is not welcome")
    };
    let remote_id = remote.client_id().to_string();
    follow_prompts(&mut local);
    give(
        &mut remote,
        "local asked = 0\n\
         paneflow.every(0.1, function()\n\
           asked = asked + 1\n\
           if asked == 1 then\n\
             local listed = paneflow.call('server.pairing.list')\n\
             local reloaded = paneflow.call('config.reload')\n\
             paneflow.client.set_label{ label = tostring(listed) .. '/' .. tostring(reloaded) }\n\
             paneflow.ui.input{ title = 'Question ' .. asked }\n\
           end\n\
           paneflow.ui.input{ title = 'Question ' .. asked }\n\
         end)",
    );
    prompt(&mut local, "requested");
    let inspected = asked(
        &mut local,
        "client.inspect",
        json!({"client_id": remote_id}),
    );
    assert_eq!(
        inspected["client"]["info"]["label"], "nil/nil",
        "{inspected}"
    );
    asked(&mut local, "server.pairing.remove", id);
    heard(&mut local);
    std::thread::sleep(Duration::from_millis(500));
    let after: Vec<_> = heard(&mut local)
        .into_iter()
        .filter(|(kind, frame)| kind == "prompt.follow" && frame["type"] == "requested")
        .collect();
    assert!(after.is_empty(), "a removed device still asks: {after:?}");
    drop(remote);
    drop(local);
    stop_server(server);
}

#[test]
fn a_question_of_a_script_reaches_the_other_window_whole_and_returns_the_ids_it_chose() {
    let bench = Bench::open("");
    let (mut asker, mut window) = (bench.client(None), bench.client(None));
    follow_prompts(&mut window);
    give(
        &mut asker,
        "paneflow.bind('f5', function()\n\
           local ids = paneflow.ui.pick{ title = 'Project', placeholder = 'Filter', confirm = 'Open', multiple = true,\n\
             items = { { id = 'web', title = 'Web app', icon = 'globe', detail = 'main', selected = true }, { id = 'api', title = 'Server' } } }\n\
           paneflow.client.set_label{ label = table.concat(ids, '+') }\n\
           return true\n\
         end)",
    );
    let pressed = asker.send_request("client.key", bench.key("f5")).unwrap();
    let shown = prompt(&mut window, "requested");
    let spec = &shown["spec"];
    for (field, expected) in [
        ("kind", json!("pick")),
        ("title", json!("Project")),
        ("placeholder", json!("Filter")),
        ("confirm", json!("Open")),
        ("multiple", json!(true)),
    ] {
        assert_eq!(spec[field], expected, "{field}: {shown}");
    }
    let web = &spec["items"][0];
    assert_eq!(web["icon"], "globe", "{shown}");
    assert_eq!(web["detail"], "main", "{shown}");
    assert_eq!(web["selected"], true, "{shown}");
    asked(
        &mut window,
        "prompt.reply",
        json!({"id": shown["id"], "token": shown["token"], "answer": ["web", "api"]}),
    );
    let answer = asker.response(&pressed).unwrap();
    assert_eq!(answer["payload"]["handled"], true, "{answer}");
    let id = asker.client_id().to_string();
    let inspected = asked(&mut window, "client.inspect", json!({"client_id": id}));
    assert_eq!(
        inspected["client"]["info"]["label"], "web+api",
        "{inspected}"
    );
}
