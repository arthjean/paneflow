use paneflow_api::history::API_REVISION;
use paneflow_wire::client::{call_once, hello};

use super::*;

pub(super) fn idle() -> String {
    format!("{} idle", fixture())
}

pub(super) fn close(link: &Link, workspace: u64, surface: u64, seconds: Option<i64>) -> Value {
    let mut params = json!({"workspace_id": workspace, "surface_id": surface});
    if let Some(seconds) = seconds {
        params["undoable_for_secs"] = json!(seconds);
    }
    call(link, "surface.close", params)
}

pub(super) fn undo(link: &Link) -> Value {
    call(link, "client.undo_close", json!({}))
}

pub(super) fn nothing_to_undo(link: &Link) {
    let refused = refusal(link, "client.undo_close", json!({}));
    assert_eq!(refused.code, "not_found", "{refused:?}");
}

pub(super) fn live_pid(link: &Link, session: &str) -> Option<u64> {
    session_row(link, session)
        .filter(|row| row["live"] == true)
        .and_then(|row| row["pid"].as_u64())
}

pub(super) fn wait_for_end(link: &Link, session: &str) {
    let deadline = Instant::now() + PATIENCE;
    while live_pid(link, session).is_some() {
        assert!(Instant::now() < deadline, "the program was never freed");
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub(super) struct Bench {
    server: Server,
    _home: tempfile::TempDir,
    pub(super) link: Link,
    pub(super) workspace: u64,
    pub(super) anchor: u64,
    placeholder: u64,
}

pub(super) struct Program {
    pub(super) surface: u64,
    pub(super) session: String,
    pid: u64,
}

impl Bench {
    pub(super) fn start() -> Self {
        let home = configured_home();
        let server = start_server(home.path());
        let (link, _events) = open_link(&server, "app");
        let workspace = create_workspace(&link, "undo", Some(idle()));
        let anchor = first_pane(&view(&link, workspace));
        bound_session(&link, workspace);
        Self {
            _home: home,
            server,
            link,
            workspace,
            anchor,
            placeholder: PLACEHOLDER,
        }
    }

    fn known(&self, surface: u64) -> Program {
        let session = surface_session(&self.link, self.workspace, surface);
        let pid = live_pid(&self.link, &session).expect("a live program");
        Program {
            surface,
            session,
            pid,
        }
    }

    pub(super) fn program(&mut self) -> Program {
        self.placeholder += 10;
        let (_, surface) =
            split_running_idle(&self.link, self.workspace, self.anchor, self.placeholder);
        self.known(surface)
    }

    pub(super) fn client(&self) -> Link {
        open_link(&self.server, "app").0
    }

    pub(super) fn control(&self, revision: u32, token: Option<&str>) -> Control {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let opened = Control::open(
                self.server.endpoint().as_path(),
                &hello(revision, 1, token),
                PATIENCE,
            );
            if let Ok(Opened::Welcome(mut control)) = opened {
                control.set_timeout(PATIENCE);
                return *control;
            }
            assert!(Instant::now() < deadline, "the server takes no new client");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn shows(&self, program: &Program) -> bool {
        shown_sessions(&self.link, self.workspace).contains(&program.session)
    }

    pub(super) fn still_runs(&self, program: &Program) {
        assert_eq!(live_pid(&self.link, &program.session), Some(program.pid));
    }
}

pub(super) fn asked(control: &mut Control, method: &str, params: Value) -> Value {
    let answer = control.call(method, params).unwrap();
    assert!(answer.get("error").is_none(), "{method}: {answer}");
    answer["payload"].clone()
}

fn without_focus(mut view: Value) -> Value {
    view.as_object_mut().unwrap().remove("revision");
    let layout_tabs = view["layout"]["tabs"].as_array_mut().unwrap();
    for tab in layout_tabs {
        tab.as_object_mut()
            .unwrap()
            .retain(|name, _| !name.starts_with("focus"));
    }
    for tab in view["tabs"].as_array_mut().unwrap() {
        tab.as_object_mut().unwrap().remove("focused_pane_id");
    }
    view
}

#[test]
fn a_close_that_asks_for_no_time_ends_the_program_at_once() {
    let mut bench = Bench::start();
    for seconds in [None, Some(0), Some(-5)] {
        let program = bench.program();
        close(&bench.link, bench.workspace, program.surface, seconds);
        wait_for_end(&bench.link, &program.session);
        nothing_to_undo(&bench.link);
    }
    let program = bench.program();
    let half = json!({"workspace_id": bench.workspace, "surface_id": program.surface,
        "undoable_for_secs": 1.5});
    assert_eq!(
        refusal(&bench.link, "surface.close", half).code,
        "bad_request"
    );
    bench.still_runs(&program);
}

#[test]
fn each_client_undoes_its_own_closes_and_owns_what_comes_back() {
    let mut bench = Bench::start();
    let (first, second) = (bench.program(), bench.program());
    let (one, two) = (bench.client(), bench.client());
    for client in [&one, &two] {
        call(
            client,
            "workspace.attach",
            json!({"workspace_id": bench.workspace}),
        );
    }
    close(&one, bench.workspace, first.surface, Some(60));
    close(&two, bench.workspace, second.surface, Some(60));
    let again = refusal(
        &two,
        "surface.close",
        json!({"workspace_id": bench.workspace, "surface_id": first.surface,
            "undoable_for_secs": 60}),
    );
    assert_eq!(again.code, "not_found");
    nothing_to_undo(&bench.link);

    let back = undo(&two);
    assert_eq!(back["surface_id"], second.surface, "{back}");
    assert_eq!(back["workspace_id"], bench.workspace, "{back}");
    nothing_to_undo(&two);
    assert!(!bench.shows(&first));
    bench.still_runs(&first);
    assert_eq!(undo(&one)["surface_id"], first.surface);
    let listed = call(
        &bench.link,
        "workspace.list_surfaces",
        json!({"workspace_id": bench.workspace}),
    );
    for (program, client) in [(&first, &one), (&second, &two)] {
        assert!(bench.shows(program));
        bench.still_runs(program);
        let row = listed["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["surface_id"] == program.surface)
            .unwrap();
        assert_eq!(row["owner"], client.client_id(), "{listed}");
    }
    one.close();
    two.close();
}

#[test]
fn every_kind_of_close_comes_back_in_its_place_with_its_programs() {
    let mut bench = Bench::start();
    let programs = [bench.program(), bench.program(), bench.program()];
    let link = &bench.link;
    let apply = |op: Value| call(link, "layout.apply", json!({"ops": [op]}));
    let pane_of = |program: &Program| {
        let seen = view(link, bench.workspace);
        let tabs = seen["tabs"].as_array().unwrap().clone();
        tabs.iter()
            .flat_map(|tab| tab["panes"].as_array().unwrap())
            .find(|pane| pane["surface"]["surface_id"] == program.surface)
            .map(|pane| (pane["pane_id"].clone(), pane["slot_id"].clone()))
            .unwrap()
    };
    let slot = pane_of(&programs[0]).1;
    let added = apply(json!({"op": "add_surface", "pane": slot,
        "surface": {"id": 1u64 << 53, "definition": {"surface_type": "terminal", "command": idle()}}}));
    let grouped = added["ids"][(1u64 << 53).to_string()].as_u64().unwrap();
    surface_session(link, bench.workspace, grouped);
    let grouped = bench.known(grouped);
    let floated = apply(json!({"op": "float_pane", "pane": pane_of(&programs[2]).0,
        "bounds": {"x": 0.1, "y": 0.1, "width": 0.5, "height": 0.5}}));
    let layer = floated["results"][0]["created_layer_ids"][0].clone();
    let aside = call(
        link,
        "surface.create",
        json!({"variant": "terminal", "detached": true, "workspace_id": bench.workspace,
            "options": {"command": idle()}}),
    );
    let deadline = Instant::now() + PATIENCE;
    let aside_session = aside["session"].as_str().unwrap().to_string();
    let aside_pid = loop {
        if let Some(pid) = live_pid(link, &aside_session) {
            break pid;
        }
        assert!(Instant::now() < deadline, "the detached program starts");
        std::thread::sleep(Duration::from_millis(50));
    };
    let detached = Program {
        surface: aside["surface_id"].as_u64().unwrap(),
        session: aside_session,
        pid: aside_pid,
    };
    let before = without_focus(view(link, bench.workspace));
    let tab = before["tabs"][0]["tab_id"].clone();
    let listed = || {
        call(
            link,
            "workspace.list_surfaces",
            json!({"workspace_id": bench.workspace}),
        )["surfaces"]
            .clone()
    };
    let rows = listed().as_array().unwrap().len();

    create_workspace(link, "stays", Some(idle()));
    let place = json!({"workspace_id": bench.workspace, "undoable_for_secs": 60});
    let with = |name: &str, value: Value| {
        let mut params = place.clone();
        params[name] = value;
        params
    };
    let one_op = |op: Value| ("layout.apply", json!({"ops": [op]}));
    let closes = [
        (
            "a detached terminal",
            ("surface.close", with("surface_id", json!(detached.surface))),
        ),
        (
            "a pane of a group",
            ("surface.close", with("surface_id", json!(grouped.surface))),
        ),
        (
            "a group",
            one_op(json!({"op": "close_pane", "pane": slot, "undoable_for_secs": 60})),
        ),
        (
            "a floating window",
            one_op(json!({"op": "close_layer", "layer": layer, "undoable_for_secs": 60})),
        ),
        ("a tab", ("surface.close", with("tab_id", tab))),
        (
            "a workspace",
            (
                "workspace.close",
                json!({"index": 0, "undoable_for_secs": 60}),
            ),
        ),
    ];
    for (what, (method, params)) in closes {
        call(link, method, params);
        for program in programs.iter().chain([&grouped, &detached]) {
            bench.still_runs(program);
        }
        let back = undo(link);
        assert_eq!(back["tab_id"].is_null(), what == "a detached terminal");
        assert_eq!(without_focus(view(link, bench.workspace)), before, "{what}");
        assert_eq!(listed().as_array().unwrap().len(), rows, "{what}");
        for program in programs.iter().chain([&grouped, &detached]) {
            bench.still_runs(program);
        }
    }

    call(
        link,
        "workspace.close",
        json!({"index": 0, "undoable_for_secs": 1}),
    );
    for program in programs.iter().chain([&grouped, &detached]) {
        wait_for_end(link, &program.session);
    }
    nothing_to_undo(link);
}

#[test]
fn a_cut_that_resumes_keeps_the_closes_and_a_window_that_leaves_frees_them() {
    let mut bench = Bench::start();
    let (kept, freed) = (bench.program(), bench.program());
    let params = |program: &Program| json!({"workspace_id": bench.workspace, "surface_id": program.surface, "undoable_for_secs": 600});
    let mut cut = bench.control(API_REVISION, None);
    let (id, token) = (
        cut.client_id().to_string(),
        cut.reconnect_token().to_string(),
    );
    asked(&mut cut, "surface.close", params(&kept));
    cut.into_socket().drop_without_close();
    std::thread::sleep(Duration::from_millis(300));
    bench.still_runs(&kept);
    let mut resumed = bench.control(API_REVISION, Some(&token));
    assert_eq!(resumed.client_id(), id);
    let back = asked(&mut resumed, "client.undo_close", json!({}));
    assert_eq!(back["surface_id"], kept.surface, "{back}");
    bench.still_runs(&kept);

    asked(&mut resumed, "surface.close", params(&freed));
    bench.still_runs(&freed);
    resumed.close();
    wait_for_end(&bench.link, &freed.session);
    let mut restarted = bench.control(API_REVISION, None);
    let refused = restarted.call("client.undo_close", json!({})).unwrap();
    assert_eq!(refused["error"]["code"], "not_found", "{refused}");
    assert!(!bench.shows(&freed));
}

#[test]
fn a_client_of_revision_2_keeps_its_minute() {
    let mut bench = Bench::start();
    let (kept, ended) = (bench.program(), bench.program());
    let mut old = bench.control(2, None);
    let attached = asked(&mut old, "layout.view", json!({}));
    let text = attached["view"]["state"].clone();
    let pane_of = |surface: u64| pane_holding(&text, surface).expect("a pane");
    let ops = |pane: &Value, keep: bool| json!({"ops": [{"op": "close_pane", "pane": pane, "keep_undo": keep}]});
    asked(
        &mut old,
        "layout.apply",
        ops(&pane_of(ended.surface), false),
    );
    wait_for_end(&bench.link, &ended.session);
    asked(&mut old, "layout.apply", ops(&pane_of(kept.surface), true));
    std::thread::sleep(Duration::from_millis(1_500));
    bench.still_runs(&kept);
    asked(
        &mut old,
        "layout.apply",
        json!({"ops": [{"op": "undo_close"}]}),
    );
    assert!(bench.shows(&kept));
    bench.still_runs(&kept);
}

fn pane_holding(value: &Value, surface: u64) -> Option<Value> {
    match value {
        Value::Object(fields) => {
            let holds = value["surfaces"]
                .as_array()
                .is_some_and(|held| held.iter().any(|held| held["id"] == surface));
            if holds {
                return Some(value["id"].clone());
            }
            fields.values().find_map(|held| pane_holding(held, surface))
        }
        Value::Array(items) => items.iter().find_map(|held| pane_holding(held, surface)),
        _ => None,
    }
}

#[test]
fn the_33rd_close_and_a_caller_that_does_not_stay_free_the_program() {
    let mut bench = Bench::start();
    let (oldest, second, called) = (bench.program(), bench.program(), bench.program());
    let answer = call_once(
        bench.server.endpoint().as_path(),
        &json!({"api_revision": API_REVISION, "method": "surface.close", "payload": {
            "workspace_id": bench.workspace, "surface_id": called.surface,
            "undoable_for_secs": 600}}),
        PATIENCE,
    )
    .unwrap()
    .json()
    .unwrap();
    assert!(answer.get("error").is_none(), "{answer}");
    wait_for_end(&bench.link, &called.session);

    let link = &bench.link;
    close(link, bench.workspace, oldest.surface, Some(600));
    close(link, bench.workspace, second.surface, Some(600));
    let document = json!({"surface_type": "markdown", "path": "notes.md"});
    for round in 0..31 {
        if round == 30 {
            bench.still_runs(&oldest);
        }
        let placeholder = PLACEHOLDER + 1_000 + round * 10;
        let (_, surface) = split_defined(link, bench.anchor, placeholder, document.clone());
        close(link, bench.workspace, surface, Some(600));
    }
    wait_for_end(link, &oldest.session);
    bench.still_runs(&second);
}

#[test]
fn a_program_held_when_the_server_goes_down_does_not_come_back() {
    for crashes in [false, true] {
        let mut bench = Bench::start();
        let held = bench.program();
        close(&bench.link, bench.workspace, held.surface, Some(600));
        bench.still_runs(&held);
        bench.link.close();
        if crashes {
            bench.server.kill();
        } else {
            bench.server.stop();
        }
        let server = restart_server(bench._home.path());
        let (link, _events) = open_link(&server, "app");
        call(&link, "layout.attach", json!({"client": "window"}));
        assert!(!shown_sessions(&link, bench.workspace).contains(&held.session));
        nothing_to_undo(&link);
        assert_eq!(live_pid(&link, &held.session), None, "crashes: {crashes}");
        let row = session_row(&link, &held.session);
        let swept = call(&link, "layout.sweep", json!({"live": true}));
        let forgotten = swept["forgotten"].to_string();
        assert!(
            row.is_none() || forgotten.contains(&held.session),
            "crashes: {crashes}, {row:?}, {swept}"
        );
        link.close();
    }
}

#[test]
fn a_key_function_closes_and_undoes_for_the_client_that_pressed_it() {
    let home = configured_home();
    std::fs::write(
        home.path().join("init.lua"),
        "paneflow.bind('ctrl-e', function(ctx)\n\
           paneflow.surface(ctx.surface_id):close({ undoable_for_secs = 60 })\n\
         end)\n\
         paneflow.bind('ctrl-y', function() paneflow.client.undo_close({}) end)",
    )
    .unwrap();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let (other, _others) = open_link(&server, "app");
    for client in [&link, &other] {
        call(client, "workspace.attach_all", json!({}));
    }
    wait_for_init_lua(&link);
    let workspace = create_workspace(&link, "keys", Some(idle()));
    let shown = view(&link, workspace);
    let (anchor, kept) = (first_pane(&shown), first_surface(&shown));
    let (_, surface) = split_running_idle(&link, workspace, anchor, PLACEHOLDER + 10);
    let session = surface_session(&link, workspace, surface);
    let pid = live_pid(&link, &session);
    let press = |client: &Link, surface: u64, letter: &str| {
        let mut key = builtin_key(workspace, surface, letter);
        key["key"]["mods"] = json!("ctrl");
        call(client, "client.key", key)
    };
    let shows = |wanted: bool| {
        let deadline = Instant::now() + PATIENCE;
        while shown_sessions(&link, workspace).contains(&session) != wanted {
            assert!(Instant::now() < deadline, "shown: {}", !wanted);
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    press(&link, surface, "e");
    shows(false);
    nothing_to_undo(&other);
    press(&other, kept, "y");
    press(&link, kept, "y");
    shows(true);
    assert_eq!(live_pid(&link, &session), pid);
    nothing_to_undo(&link);
}

#[test]
fn closing_can_keep_the_last_surface_and_closes_the_tab_shown_by_default() {
    let bench = Bench::start();
    let (link, workspace) = (&bench.link, bench.workspace);
    let only = first_surface(&view(link, workspace));
    let last = json!({"workspace_id": workspace, "surface_id": only, "keep_last": true});
    let refused = refusal(link, "surface.close", last);
    assert_eq!(refused.reason(), Some("last_pane"), "{refused:?}");
    call(
        link,
        "layout.apply",
        json!({"ops": [{"op": "open_tab", "workspace": workspace, "fill_empty_active": false,
            "tab": {"id": PLACEHOLDER, "name": "second", "worktree": null, "root": {
                "kind": "pane", "id": PLACEHOLDER + 1, "active": 0,
                "surfaces": [{"id": PLACEHOLDER + 2, "definition":
                    {"surface_type": "markdown", "path": "notes.md"}}]}}}]}),
    );
    let shown = view(link, workspace)["active_tab_id"].clone();
    call(
        link,
        "layout.apply",
        json!({"ops": [{"op": "close_tab", "workspace": workspace, "undoable_for_secs": 60}]}),
    );
    assert_eq!(view(link, workspace)["tabs"].as_array().unwrap().len(), 1);
    let back = undo(link);
    assert_eq!(back["tab_id"], shown, "{back}");
    assert!(back["revision"].is_u64(), "{back}");
}
