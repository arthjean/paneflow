use super::*;

struct EchoPane {
    link: Link,
    events: Receiver<LinkEvent>,
    workspace: u64,
    session: String,
    surface: u64,
    _server: Server,
    home: tempfile::TempDir,
}

impl EchoPane {
    fn open(init_lua: &str) -> Self {
        let home = configured_home();
        std::fs::write(home.path().join("init.lua"), init_lua).unwrap();
        let server = start_server(home.path());
        let (link, events) = open_link(&server, "app");
        call(&link, "workspace.attach_all", json!({}));
        wait_for_init_lua(&link);
        let workspace = create_workspace(&link, "keys", Some(format!("{} echo", fixture())));
        let session = bound_session(&link, workspace);
        let pane = Self {
            surface: first_surface(&view(&link, workspace)),
            link,
            events,
            workspace,
            session,
            _server: server,
            home,
        };
        pane.shows("fixture echo");
        pane
    }

    fn shows(&self, marker: &str) -> String {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let frame = call(
                &self.link,
                "session.text",
                json!({"session": self.session, "from": 0}),
            );
            let text = frame["text"].as_str().unwrap().to_owned();
            if text.contains(marker) {
                return text;
            }
            assert!(Instant::now() < deadline, "missing {marker}: {frame}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn with_a_document_in_front(&self, contents: &str) -> (u64, Value) {
        let terminal = first_pane(&view(&self.link, self.workspace));
        let document = self.home.path().join("notes.md");
        std::fs::write(&document, contents).unwrap();
        let applied = call(
            &self.link,
            "layout.apply",
            json!({"ops": [{"op": "split", "target": terminal, "direction": "vertical", "edge": "after",
                "pane": {"id": PLACEHOLDER, "surfaces": [{"id": PLACEHOLDER + 1,
                    "definition": {"surface_type": "markdown", "path": document}}], "active": 0},
                "focus": true}]}),
        );
        let in_front = applied["ids"][(PLACEHOLDER + 1).to_string()].clone();
        assert!(in_front.is_u64(), "{applied}");
        (terminal, in_front)
    }

    fn typed(&self, key: Value, more: Value) -> Value {
        let mut params = json!({"workspace_id": self.workspace, "key": key});
        params
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        params
    }

    fn press(&self, key: Value, more: Value) -> Value {
        call(&self.link, "client.key", self.typed(key, more))
    }

    fn only_received(&self, expected: &str) {
        self.press(letter('!'), json!({}));
        self.press(named("enter", ""), json!({}));
        let text = self.shows("!");
        let (_, echoed) = text.rsplit_once("fixture echo").unwrap();
        let line = echoed.split_whitespace().next();
        assert_eq!(line, Some(format!("{expected}!").as_str()), "{text}");
    }
}

fn letter(c: char) -> Value {
    json!({
        "key": if c.is_ascii_alphabetic() { format!("key_{c}") } else { "unidentified".into() },
        "mods": "", "consumed_mods": "", "text": c.to_string(),
        "unshifted_codepoint": u32::from(c), "composing": false, "action": "press"
    })
}

fn named(name: &str, mods: &str) -> Value {
    let codepoint = name
        .strip_prefix("key_")
        .map_or(0, |c| u32::from(c.as_bytes()[0]));
    json!({
        "key": name, "mods": mods, "consumed_mods": "", "text": "",
        "unshifted_codepoint": codepoint, "composing": false, "action": "press"
    })
}

fn with(mut key: Value, changes: Value) -> Value {
    key.as_object_mut()
        .unwrap()
        .extend(changes.as_object().unwrap().clone());
    key
}

const BOUND: &str = "bound";
const WRITTEN: &str = "written";

fn outcome(answer: &Value) -> &'static str {
    if answer[BOUND] == true {
        BOUND
    } else if answer[WRITTEN] == true {
        WRITTEN
    } else {
        "nothing"
    }
}

#[test]
fn a_key_with_a_prefix_reaches_only_the_sequence_that_ends_with_it() {
    let pane = EchoPane::open(
        "paneflow.bind('ctrl-b>c', 'open_settings')\n\
         paneflow.bind('ctrl-b>w', 'reset_terminal')\n\
         paneflow.bind('ctrl-b>z', function() return false end)\n\
         paneflow.bind('resize/left', 'jump_next_waiting')",
    );
    let offered = call(
        &pane.link,
        "surface.actions",
        json!({"surface_id": pane.surface}),
    );
    let reset = offered["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|action| action["method"] == "reset")
        .unwrap();
    let keys = reset["keys"].as_array().unwrap();
    assert!(keys.contains(&json!("ctrl-b>w")), "{offered}");
    let after_b = json!({"prefix": ["ctrl+b"]});
    assert_eq!(outcome(&pane.press(letter('c'), json!({}))), WRITTEN);
    assert_eq!(outcome(&pane.press(letter('c'), after_b.clone())), BOUND);
    let action = next_event(&pane.events, |kind, _| kind == "client_action");
    assert_eq!(action["action"], "open_settings");
    assert_eq!(outcome(&pane.press(letter('d'), after_b.clone())), WRITTEN);
    assert_eq!(outcome(&pane.press(letter('z'), after_b)), WRITTEN);
    let twice = json!({"prefix": ["ctrl+b", "ctrl+b"]});
    assert_eq!(outcome(&pane.press(letter('c'), twice)), WRITTEN);
    let refused = refusal(
        &pane.link,
        "client.key",
        pane.typed(letter('c'), json!({"prefix": ["ctrl-nope"]})),
    );
    assert_eq!(refused.code, "bad_request");
    assert!(refused.message.contains("ctrl-nope"), "{refused:?}");
    let resolved = json!({"binding": "resize/left"});
    assert_eq!(
        outcome(&pane.press(named("arrow_left", ""), resolved)),
        BOUND
    );
    let action = next_event(&pane.events, |kind, _| kind == "client_action");
    assert_eq!(action["action"], "jump_next_waiting");
    let given_back = json!({"program_only": true, "prefix": ["ctrl-b"]});
    assert_eq!(outcome(&pane.press(letter('c'), given_back)), WRITTEN);
    pane.only_received("cdzcc");
    pane.link.close();
}

#[test]
fn a_function_bound_to_a_key_reads_the_key_and_decides_who_gets_it() {
    let pane = EchoPane::open(
        "local seen\n\
         local function see(answer)\n\
           return function(ctx, ev) seen = ev; seen.surface = ctx.surface_id; seen.origin = ctx.origin; return answer end\n\
         end\n\
         paneflow.bind('ctrl-e', see(true))\n\
         paneflow.bind('ctrl-x>ctrl-s', see(true))\n\
         paneflow.bind('é', see(true))\n\
         paneflow.bind('k', see(false))\n\
         paneflow.bind('l', function() return true end)\n\
         paneflow.bind('l', function() end)\n\
         paneflow.bind('m', function() error('no m') end)\n\
         paneflow.action{ name = 'seen', title = 'Seen', run = function() return seen end }",
    );
    let seen = || call(&pane.link, "action.invoke", json!({"name": "seen"}))["result"].take();
    let held = with(
        named("key_e", "ctrl"),
        json!({"consumed_mods": "ctrl", "text": "e", "action": "repeat"}),
    );
    assert_eq!(outcome(&pane.press(held, json!({}))), BOUND);
    assert_eq!(
        seen(),
        json!({
            "key": "key_e", "mods": "ctrl", "consumed_mods": "ctrl", "text": "e",
            "unshifted_codepoint": 101, "composing": false, "action": "repeat",
            "keybinding": "ctrl-e", "physical_keybinding": "ctrl-key_e",
            "surface": pane.surface, "origin": "key"
        })
    );
    let after_x = json!({"prefix": ["ctrl-x"]});
    assert_eq!(outcome(&pane.press(named("key_s", "ctrl"), after_x)), BOUND);
    let ended = seen();
    assert_eq!(ended["prefix"], json!(["ctrl-x"]));
    assert_eq!(ended["keybinding"], "ctrl-s");
    let accented = with(letter('é'), json!({"composing": false}));
    assert_eq!(outcome(&pane.press(accented.clone(), json!({}))), BOUND);
    assert_eq!(seen()["unshifted_codepoint"], 233);
    let composing = with(accented.clone(), json!({"composing": true}));
    assert_ne!(outcome(&pane.press(composing.clone(), json!({}))), BOUND);
    let resolved = json!({"binding": "é"});
    assert_eq!(outcome(&pane.press(composing, resolved)), BOUND);
    assert_eq!(seen()["composing"], true);
    assert_eq!(outcome(&pane.press(letter('k'), json!({}))), WRITTEN);
    assert_eq!(seen()["text"], "k");
    assert_eq!(outcome(&pane.press(letter('l'), json!({}))), BOUND);
    let failed = refusal(&pane.link, "client.key", pane.typed(letter('m'), json!({})));
    assert!(failed.message.contains("no m"), "{failed:?}");
    let reported = next_event(&pane.events, |kind, _| kind == "config_error");
    assert_eq!(reported["data"]["line"], 11);
    pane.only_received("k");
    pane.link.close();
}

#[test]
fn a_key_for_a_terminal_that_moved_is_refused_with_its_new_workspace() {
    let pane = EchoPane::open("");
    let live = call(&pane.link, "session.list", json!({}));
    let generation = live["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|known| known["session"] == pane.session.as_str())
        .unwrap_or_else(|| panic!("{live}"))["generation"]
        .clone();
    let held = json!({"session": pane.session, "generation": generation});
    let to =
        call(&pane.link, "workspace.create", json!({"name": "beside"}))["workspace_id"].clone();
    let tab = view(&pane.link, pane.workspace)["tabs"][0]["tab_id"].clone();
    let moved = json!({"op": "move_tab", "tab": tab, "workspace": to});
    call(&pane.link, "layout.apply", json!({"ops": [moved]}));

    let known = json!({"surface_id": pane.surface, "attachment": held});
    let key = pane.typed(letter('a'), known.clone());
    let refused = refusal(&pane.link, "client.key", key);
    assert_eq!(refused.code, "not_found", "{refused:?}");
    assert_eq!(refused.data.as_deref(), Some(&json!({"moved_to": to})));
    let paste = json!({"workspace_id": pane.workspace, "surface_id": pane.surface, "attachment": held,
        "event": {"type": "paste", "payload": {"text": "p", "require_bracketed": false}}});
    let refused = refusal(&pane.link, "surface.event", paste);
    assert_eq!(refused.data.as_deref(), Some(&json!({"moved_to": to})));

    let blind = pane.typed(letter('a'), json!({"surface_id": pane.surface}));
    let refused = refusal(&pane.link, "client.key", blind);
    assert_eq!(
        refused.data, None,
        "a caller that holds no terminal is told nothing"
    );
    let held = if cfg!(target_os = "macos") {
        "shift+super"
    } else {
        "shift+ctrl"
    };
    let mut failing = pane.typed(named("key_t", held), known);
    failing["workspace_id"] = to;
    let refused = refusal(&pane.link, "client.key", failing);
    let data = refused.data.expect("a failed action");
    assert_eq!(data["action_failed"], true, "{data}");
    assert!(data["moved_to"].is_null(), "{data}");
    pane.link.close();
}

#[test]
fn a_key_without_a_surface_is_refused_while_a_document_is_in_front() {
    let pane = EchoPane::open(
        "paneflow.bind('ctrl-e', 'open_settings')\n\
         paneflow.bind('ctrl-y', 'jump_next_waiting')",
    );
    let (terminal, in_front) = pane.with_a_document_in_front("# Notes\n");
    let ways = [json!({}), json!({"surface_id": in_front})];
    for key in [letter('a'), named("key_e", "ctrl")] {
        for way in &ways {
            let refused = refusal(
                &pane.link,
                "client.key",
                pane.typed(key.clone(), way.clone()),
            );
            assert_eq!(refused.code, "not_found", "{key} {way}: {refused:?}");
            assert_eq!(refused.message, "no matching terminal surface");
        }
    }
    let to_the_terminal = json!({"surface_id": pane.surface});
    assert_eq!(outcome(&pane.press(letter('b'), to_the_terminal)), WRITTEN);
    call(
        &pane.link,
        "layout.apply",
        json!({"ops": [{"op": "focus_pane", "pane": terminal}]}),
    );
    assert_eq!(
        outcome(&pane.press(named("key_y", "ctrl"), json!({}))),
        BOUND
    );
    let action = next_event(&pane.events, |kind, _| kind == "client_action");
    assert_eq!(action["action"], "jump_next_waiting");
    pane.only_received("b");
    pane.link.close();
}

#[test]
fn a_client_that_draws_a_document_as_a_terminal_types_in_it_and_no_other_does() {
    let pane = EchoPane::open("");
    let lines: String = (100..400).map(|line| format!("- line {line}\n")).collect();
    let (_, document) = pane.with_a_document_in_front(&lines);
    let session = surface_session(&pane.link, pane.workspace, document.as_u64().unwrap());
    let read = || {
        let read = json!({"session": session, "from": 0});
        let frame = pane.link.call("session.text", read, PATIENCE);
        frame.map_or_else(|_| String::new(), |frame| frame["text"].to_string())
    };
    let first_page = |wanted: bool| {
        let deadline = Instant::now() + PATIENCE;
        while !read().contains("line ") || read().contains("line 100") != wanted {
            assert!(Instant::now() < deadline, "{wanted}: {}", read());
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    first_page(true);
    let live = call(&pane.link, "session.list", json!({}));
    let generation = live["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|known| known["session"] == session.as_str())
        .unwrap()["generation"]
        .clone();
    let paste = |attachment: Value| {
        json!({"workspace_id": pane.workspace, "surface_id": document, "attachment": attachment,
            "event": {"type": "paste", "payload": {"text": "g"}}})
    };
    let refused = refusal(&pane.link, "surface.event", paste(Value::Null));
    assert_eq!(refused.code, "not_found", "{refused:?}");
    assert!(refused.message.contains("no live terminal"), "{refused:?}");
    let keys = json!({"workspace_id": pane.workspace, "surface_id": document,
        "keys": [{"key": named("page_down", "")}]});
    let answers = call(&pane.link, "client.keys", keys)["answers"].take();
    assert_eq!(
        answers[0]["error"]["message"],
        "no matching terminal surface"
    );
    let attachment = json!({"session": session, "generation": generation});
    let held = json!({"surface_id": document, "attachment": attachment});
    assert_eq!(outcome(&pane.press(named("page_down", ""), held)), WRITTEN);
    first_page(false);
    call(&pane.link, "surface.event", paste(attachment));
    first_page(true);
    pane.link.close();
}

fn sources_of(keymap: &Value, key: &str) -> Vec<String> {
    keymap["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["key"] == key)
        .map(|row| row["source"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn client_keymap_layers_the_requests_own_shortcuts_and_reports_what_cannot_run() {
    let pane = EchoPane::open(
        "paneflow.mode('resize', { exclusive = true })\n\
         paneflow.action{ name = 'dev', title = 'Dev', repeats = true, args = { file = 'string' }, run = function() end }\n\
         paneflow.bind('ctrl-b>c', 'dev', { file = 'a' })\n\
         paneflow.bind('resize/left', 'jump_next_waiting')\n\
         paneflow.unbind('resize/right')\n\
         paneflow.bind('ctrl-j', 'quit')\n\
         paneflow.bind('ctrl-u', 'enter_mode', { name = 'resise' })",
    );
    let keymap = |params: Value| call(&pane.link, "client.keymap", params);
    let plain = keymap(json!({}));
    let bound = plain["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["key"] == "ctrl-b>c")
        .unwrap()
        .clone();
    assert_eq!(bound["keys"], json!(["ctrl-b", "c"]));
    assert_eq!(bound["args"], json!({"file": "a"}));
    assert_eq!(bound["repeats"], true);
    assert_eq!(
        plain["modes"],
        json!([{"name": "resize", "exclusive": true, "blocked": [["right"]]}])
    );
    let unknown_mode = plain["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|problem| problem["line"] == 7)
        .unwrap()
        .clone();
    assert_eq!(unknown_mode["action"], "enter_mode");
    assert_eq!(unknown_mode["key"], "ctrl-u");
    assert_eq!(unknown_mode["severity"], "warning");
    let config = &plain["config"];
    let path = pane.home.path().join("init.lua");
    assert_eq!(config["path"], json!(path));
    assert_eq!(config["exists"], true);
    assert_eq!(config["generation"], 1);
    assert_eq!(config["hash"].as_str().unwrap().len(), 64);
    let listed = |which: &str| {
        let answer = keymap(json!({"server_actions": which}));
        let actions = answer["actions"].as_array().unwrap().clone();
        actions
            .iter()
            .map(|action| action["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(listed("configured"), ["dev"]);
    assert!(listed("all").contains(&"toggle_zoom".to_owned()));
    assert!(listed("none").is_empty());

    let layered = keymap(json!({
        "actions": [{"name": "app.menu", "repeats": true}],
        "defaults": [{"name": "app", "bindings": [
            {"keys": ["ctrl-m"], "action": "app.menu"},
            {"keys": ["ctrl-j"], "action": "app.menu"},
            {"keys": ["f25"], "action": "app.menu"}
        ]}],
        "overrides": [{
            "name": "mine",
            "bindings": [
                {"keys": ["ctrl-b"], "action": "app.menu"},
                {"keys": ["h"], "mode": "resize", "action": "app.menu"},
                {"keys": ["ctrl-i"], "action": "app.typo"},
                {"keys": ["ctrl-o"], "action": "dev", "args": {"file": 3}},
                {"keys": ["ctrl-b>c"], "action": "app.menu"}
            ],
            "removals": [
                {"keys": ["ctrl-j"], "action": "quit"},
                {"keys": ["left"], "mode": "resize"},
                {"keys": ["ctrl-y"]}
            ]
        }]
    }));
    assert_eq!(sources_of(&layered, "ctrl-m"), ["app"]);
    assert_eq!(sources_of(&layered, "ctrl-b"), ["mine"]);
    assert!(sources_of(&layered, "ctrl-j").is_empty());
    assert!(sources_of(&layered, "ctrl-shift-w").is_empty());
    assert_eq!(sources_of(&layered, "resize/h"), ["mine"]);
    assert_eq!(sources_of(&layered, "ctrl-b>c"), ["mine"]);
    let unread = layered["bindings"].as_array().unwrap().last().unwrap();
    assert_eq!(unread["keys"], json!(["ctrl-b>c"]));
    assert_eq!(layered["modes"][0]["blocked"], json!([["right"], ["left"]]));
    let about: Vec<_> = layered["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|problem| (problem["key"].clone(), problem["action"].clone()))
        .collect();
    for expected in [
        ("ctrl-y", Value::Null),
        ("ctrl-i", json!("app.typo")),
        ("ctrl-o", json!("dev")),
        ("ctrl-b c", json!("dev")),
    ] {
        let expected = (json!(expected.0), expected.1);
        assert!(about.contains(&expected), "{expected:?} in {about:?}");
    }
    let whole_mode = keymap(json!({
        "overrides": [{"name": "mine", "removals": [{"mode": "resize"}]}]
    }));
    assert_eq!(whole_mode["modes"], json!([]));
    assert!(sources_of(&whole_mode, "resize/left").is_empty());
    let refused = |layer: Value| {
        let params = json!({"overrides": [layer]});
        refusal(&pane.link, "client.keymap", params).code
    };
    for layer in [
        json!({"name": ""}),
        json!({"name": "a:b"}),
        json!({"name": "a", "bindings": [{"keys": ["x"], "mode": "root", "action": "quit"}]}),
        json!({"name": "a", "removals": [{"mode": "resize", "action": "quit"}]}),
    ] {
        assert_eq!(refused(layer.clone()), "bad_request", "{layer}");
    }

    std::fs::write(&path, "paneflow.bind('ctrl-b>c', 'quit')").unwrap();
    call(&pane.link, "config.reload", json!({}));
    let changed = next_event(&pane.events, |kind, event| {
        kind == "keymap_changed" && event["data"]["generation"] == 2
    });
    let reloaded = keymap(json!({}));
    assert_eq!(reloaded["config"]["generation"], 2);
    assert_eq!(changed["data"]["hash"], reloaded["config"]["hash"]);
    assert_ne!(reloaded["config"]["hash"], config["hash"]);
    assert_eq!(
        reloaded["config"]["instance_id"], config["instance_id"],
        "the same server answers"
    );
    pane.link.close();
}
