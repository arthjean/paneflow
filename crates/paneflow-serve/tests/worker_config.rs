#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::Path;
use std::time::{Duration, Instant};

use crate::support::Client as HostControl;
use serde_json::{Value, json};

use crate::common;

const PATIENCE: Duration = Duration::from_secs(30);
const SETTLE: Duration = Duration::from_millis(50);

fn open_settling(home: &Path) -> support::Server {
    support::open_with(
        home,
        paneflow_serve::Launching {
            reload_settle: SETTLE,
            ..Default::default()
        },
    )
    .unwrap()
}

#[test]
fn an_action_asked_for_while_init_lua_loads_runs_and_a_call_init_lua_makes_does_not_wait() {
    let home = tempfile::tempdir().unwrap();
    let (opens, called) = (home.path().join("opens"), home.path().join("called"));
    std::fs::write(
        paneflow_home::init_lua_path_in(home.path()),
        format!(
            "paneflow.call('action.invoke', {{ name = 'greet' }})\n\
             paneflow.fs.write({:?}, 'yes')\n\
             while not paneflow.fs.exists({:?}) do end\n\
             paneflow.action{{ name = 'greet', title = 'Greet', run = function() return 'hello' end }}",
            called.to_str().unwrap(),
            opens.to_str().unwrap(),
        ),
    )
    .unwrap();
    let _server = support::open_with(
        home.path(),
        paneflow_serve::Launching {
            first_load_wait: Duration::from_secs(600),
            ..Default::default()
        },
    )
    .unwrap();
    let deadline = Instant::now() + PATIENCE;
    while !called.exists() {
        assert!(Instant::now() < deadline, "init.lua waited for itself");
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut control = control(home.path());
    let asked = control.send("action.invoke", json!({"name": "greet", "wait_ms": 20_000}));
    std::thread::sleep(Duration::from_millis(300));
    std::fs::write(&opens, "").unwrap();
    let ran = control.answer(&asked, Duration::from_secs(60)).unwrap();
    assert_eq!(ran["result"], "hello", "{ran}");
}

fn call(home: &Path, method: &str, params: Value) -> Result<Value, String> {
    let endpoint = paneflow_home::host_endpoint_path(home);
    HostControl::connect(&endpoint, "worker-config-test")?.request_with_deadline(
        method,
        params,
        Duration::from_secs(60),
    )
}

fn create_workspace(control: &mut HostControl, title: &str) -> Value {
    let start = paneflow_serve::layout_authority::PLACEHOLDER_FLOOR;
    let surface = paneflow_layout::NewSurface {
        id: paneflow_layout::SurfaceId(start + 3),
        definition: paneflow_config::schema::SurfaceDefinition {
            surface_type: Some("terminal".to_string()),
            ..Default::default()
        },
    };
    let op = paneflow_layout::Op::CreateWorkspace {
        workspace: paneflow_layout::NewWorkspace {
            id: paneflow_layout::WorkspaceId(start),
            title: title.to_string(),
            cwd: "/work".into(),
            space: None,
            durable_id: None,
            custom_buttons: Vec::new(),
            managed_worktrees: Vec::new(),
            tabs: vec![paneflow_layout::NewTab {
                id: paneflow_layout::TabId(start + 1),
                name: None,
                worktree: None,
                root: Some(paneflow_layout::NewNode::Pane(paneflow_layout::NewPane {
                    id: paneflow_layout::SlotId(start + 2),
                    surfaces: vec![surface],
                    active: 0,
                })),
            }],
            active_tab: 0,
        },
        select: true,
    };
    control
        .request("layout.apply", json!({"ops": [op]}))
        .expect("the worker applies the op")
}

fn control(home: &Path) -> HostControl {
    HostControl::connect(
        &paneflow_home::host_endpoint_path(home),
        "worker-config-events",
    )
    .expect("the worker answers")
}

fn status_until(home: &Path, accept: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let status = call(home, "config.status", json!({})).expect("config.status");
        if accept(&status) {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "config.status never settled: {status}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn loaded(home: &Path) -> Value {
    status_until(home, |status| {
        status["loaded_at_ms"].is_u64() || !status["problems"].as_array().unwrap().is_empty()
    })
}

fn reloaded_events(home: &Path) -> Vec<Value> {
    let endpoint = paneflow_home::host_endpoint_path(home);
    let mut follower = HostControl::connect(&endpoint, "worker-config-events").unwrap();
    let header = follower
        .request(
            "events.follow",
            json!({"since": 0, "types": ["config.reloaded"]}),
        )
        .expect("events.follow");
    assert_eq!(header["type"], "following");
    let mut events = Vec::new();
    while let Ok(frame) = follower.frame(Duration::from_millis(300)) {
        if frame["type"] == "config.reloaded" {
            events.push(frame);
        }
    }
    events
}

fn write_init(home: &Path, source: &str) {
    paneflow_home::write_atomically(&paneflow_home::init_lua_path_in(home), source.as_bytes())
        .unwrap();
}

#[test]
fn with_no_init_lua_nothing_loads_and_no_event_is_appended() {
    let home = tempfile::tempdir().unwrap();
    let worker = support::open(home.path()).unwrap();
    let status = call(home.path(), "config.status", json!({})).unwrap();
    assert_eq!(status["found"], false);
    assert_eq!(status["ok"], true);
    assert_eq!(status["actions"], 0);
    assert_eq!(status["problems"], json!([]));
    assert_eq!(
        status["path"],
        home.path().join("init.lua").display().to_string()
    );
    assert_eq!(
        call(home.path(), "action.list", json!({})).unwrap(),
        json!({"actions": []})
    );
    assert_eq!(worker.worker().events.last_seq(), 0);
    worker.stop();
}

#[test]
fn init_lua_actions_and_bindings_are_served_and_run_with_their_arguments() {
    let home = tempfile::tempdir().unwrap();
    write_init(
        home.path(),
        "paneflow.action{ name = 'dev_layout', title = 'Dev layout', args = { file = 'string' },\n\
           run = function(ctx, args) return { file = args.file, origin = ctx.origin } end }\n\
         paneflow.action{ name = 'broken', title = 'Broken', run = function() error('it broke') end }\n\
         paneflow.bind('ctrl-alt-d', 'dev_layout', { file = 'app.log' })\n\
         paneflow.unbind('ctrl-shift-w')",
    );
    let worker = support::open(home.path()).unwrap();
    let status = loaded(home.path());
    assert_eq!(status["ok"], true, "{status}");
    assert_eq!(status["found"], true);
    assert_eq!(status["actions"], 2);
    assert_eq!(status["bindings"], 1);
    let listed = call(home.path(), "action.list", json!({})).unwrap();
    assert_eq!(listed["actions"][0]["name"], "dev_layout");
    assert_eq!(listed["actions"][0]["source"], "init.lua:1");
    let keymap = call(home.path(), "keymap.list", json!({})).unwrap();
    assert_eq!(keymap["bindings"][0]["key"], "ctrl-alt-d");
    assert_eq!(keymap["bindings"][0]["target"], "lua");
    assert_eq!(keymap["unbound"][0]["key"], "ctrl-shift-w");
    let invoked = call(
        home.path(),
        "action.invoke",
        json!({"name": "dev_layout", "args": {"file": "app.log"}, "ctx": {"origin": "cli"}}),
    )
    .unwrap();
    assert_eq!(
        invoked,
        json!({"result": {"file": "app.log", "origin": "cli"}})
    );
    let refused = call(
        home.path(),
        "action.invoke",
        json!({"name": "dev_layout", "args": {"bogus": 1}}),
    )
    .unwrap_err();
    assert!(
        serde_json::from_str::<Value>(&refused).unwrap()["message"]
            .as_str()
            .unwrap()
            .contains("no argument named \"bogus\"; the action takes file"),
        "{refused}"
    );
    let failed = call(home.path(), "action.invoke", json!({"name": "broken"})).unwrap_err();
    assert!(failed.contains("init.lua:3: it broke"), "{failed}");
    let unknown = call(home.path(), "action.invoke", json!({"name": "nope"})).unwrap_err();
    assert!(unknown.contains("no action named 'nope'"), "{unknown}");
    worker.stop();
}

#[test]
fn an_init_lua_that_raises_leaves_the_worker_serving_and_reports_the_line() {
    let home = tempfile::tempdir().unwrap();
    write_init(home.path(), "local x = 1\nerror('bad config')\n");
    let worker = support::open(home.path()).unwrap();
    let status = status_until(home.path(), |status| status["ok"] == false);
    assert_eq!(status["problems"][0]["file"], "init.lua");
    assert_eq!(status["problems"][0]["line"], 2);
    assert_eq!(status["problems"][0]["severity"], "error");
    assert_eq!(status["problems"][0]["message"], "bad config");
    assert!(call(home.path(), "worker.status", json!({})).is_ok());
    assert!(call(home.path(), "usage.snapshot", json!({})).is_ok());
    worker.stop();
}

#[test]
fn a_syntax_error_is_reported_with_its_file_and_line() {
    let home = tempfile::tempdir().unwrap();
    write_init(home.path(), "paneflow.action{\n name = 'x' title = 'y' }\n");
    let worker = support::open(home.path()).unwrap();
    let status = status_until(home.path(), |status| status["ok"] == false);
    assert_eq!(status["problems"][0]["file"], "init.lua");
    assert_eq!(status["problems"][0]["line"], 2);
    worker.stop();
}

#[test]
fn a_save_reloads_a_broken_edit_keeps_the_previous_configuration_and_a_delete_clears_it() {
    let home = tempfile::tempdir().unwrap();
    write_init(
        home.path(),
        "paneflow.action{ name = 'first', title = 'First', run = function() return 1 end }",
    );
    let worker = support::open(home.path()).unwrap();
    assert_eq!(loaded(home.path())["actions"], 1);
    write_init(
        home.path(),
        "paneflow.action{ name = 'first', title = 'First', run = function() return 1 end }\n\
         paneflow.action{ name = 'second', title = 'Second', run = function() return 2 end }",
    );
    status_until(home.path(), |status| status["actions"] == 2);
    assert_eq!(
        call(home.path(), "action.invoke", json!({"name": "second"})).unwrap(),
        json!({"result": 2})
    );
    write_init(home.path(), "paneflow.action{ name = 'third' title = 'x' }");
    let failed = status_until(home.path(), |status| status["ok"] == false);
    assert_eq!(failed["problems"][0]["line"], 1);
    assert_eq!(failed["actions"], 2, "{failed}");
    assert_eq!(
        call(home.path(), "action.invoke", json!({"name": "second"})).unwrap(),
        json!({"result": 2}),
        "the previous configuration stays active"
    );
    std::fs::remove_file(paneflow_home::init_lua_path_in(home.path())).unwrap();
    let cleared = status_until(home.path(), |status| status["found"] == false);
    assert_eq!(cleared["ok"], true);
    assert_eq!(cleared["actions"], 0);
    let events = reloaded_events(home.path());
    let oks: Vec<&Value> = events.iter().map(|event| &event["data"]["ok"]).collect();
    assert_eq!(oks.first(), Some(&&json!(true)));
    assert!(oks.contains(&&json!(false)), "{events:?}");
    assert_eq!(oks.last(), Some(&&json!(true)));
    assert_eq!(events.last().unwrap()["data"]["found"], false);
    worker.stop();
}

#[test]
fn an_init_lua_missing_for_a_moment_stays_loaded_unless_a_reload_is_asked() {
    let home = tempfile::tempdir().unwrap();
    write_init(
        home.path(),
        "paneflow.host{ label = 'lab', endpoints = { 'ws://127.0.0.1:9' } }",
    );
    let worker = support::open(home.path()).unwrap();
    loaded(home.path());
    let hosts = || {
        let listed = call(home.path(), "hosts.list", json!({})).unwrap();
        listed["hosts"].as_array().unwrap().len()
    };
    assert_eq!(hosts(), 1);
    let init = paneflow_home::init_lua_path_in(home.path());
    let aside = home.path().join("aside");
    for _ in 0..3 {
        std::fs::rename(&init, &aside).unwrap();
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(60));
            assert_eq!(hosts(), 1);
        }
        std::fs::rename(&aside, &init).unwrap();
        std::thread::sleep(Duration::from_millis(400));
    }
    let events = reloaded_events(home.path());
    assert!(
        events.iter().all(|event| event["data"]["found"] == true),
        "{events:?}"
    );
    std::fs::rename(&init, &aside).unwrap();
    let asked = call(home.path(), "config.reload", json!({})).unwrap();
    assert_eq!(asked["found"], false, "{asked}");
    assert_eq!(hosts(), 0);
    worker.stop();
}

fn declares_nothing_soon(home: &Path) {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let listed = call(home, "hosts.list", json!({})).unwrap();
        if listed["hosts"] == json!([]) {
            return;
        }
        assert!(Instant::now() < end, "still declared: {listed}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn an_init_lua_emptied_then_deleted_declares_nothing_any_more() {
    let home = tempfile::tempdir().unwrap();
    let init = paneflow_home::init_lua_path_in(home.path());
    let declared = "paneflow.host{ label = 'lab', endpoints = { 'ws://127.0.0.1:9' } }";
    write_init(home.path(), declared);
    let worker = support::open(home.path()).unwrap();
    loaded(home.path());
    std::fs::write(&init, "").unwrap();
    std::thread::sleep(Duration::from_secs(1));
    std::fs::remove_file(&init).unwrap();
    declares_nothing_soon(home.path());
    worker.stop();
}

#[test]
fn an_init_lua_empty_at_a_start_then_deleted_declares_nothing_any_more() {
    let home = tempfile::tempdir().unwrap();
    let init = paneflow_home::init_lua_path_in(home.path());
    let declared = "paneflow.host{ label = 'lab', endpoints = { 'ws://127.0.0.1:9' } }";
    write_init(home.path(), declared);
    let worker = support::open(home.path()).unwrap();
    loaded(home.path());
    worker.stop();
    std::fs::write(&init, "").unwrap();
    let worker = support::open(home.path()).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    std::fs::remove_file(&init).unwrap();
    declares_nothing_soon(home.path());
    worker.stop();
}

#[test]
fn config_reload_forces_a_load_and_a_required_file_is_watched() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("lua")).unwrap();
    std::fs::write(
        home.path().join("lua").join("extra.lua"),
        "paneflow.action{ name = 'extra', title = 'Extra', run = function() return 'one' end }",
    )
    .unwrap();
    write_init(home.path(), "require('extra')");
    let worker = support::open(home.path()).unwrap();
    assert_eq!(loaded(home.path())["actions"], 1);
    let forced = call(home.path(), "config.reload", json!({})).unwrap();
    assert_eq!(forced["ok"], true);
    assert_eq!(forced["actions"], 1);
    std::fs::write(
        home.path().join("lua").join("extra.lua"),
        "paneflow.action{ name = 'extra', title = 'Extra', run = function() return 'two' end }",
    )
    .unwrap();
    let deadline = Instant::now() + PATIENCE;
    loop {
        let answer = call(home.path(), "action.invoke", json!({"name": "extra"})).unwrap();
        if answer == json!({"result": "two"}) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the required file was never reloaded"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    worker.stop();
}

#[test]
fn reading_init_lua_never_triggers_a_reload_of_its_own() {
    let home = tempfile::tempdir().unwrap();
    write_init(
        home.path(),
        "paneflow.action{ name = 'first', title = 'First', run = function() end }",
    );
    let worker = open_settling(home.path());
    assert_eq!(loaded(home.path())["actions"], 1);
    write_init(
        home.path(),
        "paneflow.action{ name = 'first', title = 'First', run = function() end }\n\
         paneflow.action{ name = 'second', title = 'Second', run = function() end }",
    );
    status_until(home.path(), |status| status["actions"] == 2);
    std::thread::sleep(SETTLE * 5);
    let _ = std::fs::read(paneflow_home::init_lua_path_in(home.path())).unwrap();
    std::thread::sleep(SETTLE * 5);
    let events = reloaded_events(home.path());
    assert_eq!(events.len(), 2, "one load and one save: {events:?}");
    worker.stop();
}

#[test]
fn a_save_that_leaves_init_lua_unchanged_keeps_the_running_state() {
    let home = tempfile::tempdir().unwrap();
    let source = "local calls = 0\n\
         paneflow.action{ name = 'bump', title = 'Bump', run = function() calls = calls + 1; return calls end }";
    write_init(home.path(), source);
    let worker = open_settling(home.path());
    assert_eq!(loaded(home.path())["actions"], 1);
    let bump = || call(home.path(), "action.invoke", json!({"name": "bump"})).unwrap();
    assert_eq!(bump(), json!({"result": 1}));
    write_init(home.path(), source);
    std::thread::sleep(SETTLE * 5);
    assert_eq!(
        bump(),
        json!({"result": 2}),
        "the same bytes keep the state"
    );
    assert_eq!(reloaded_events(home.path()).len(), 1, "only the first load");
    write_init(home.path(), &format!("{source}\n"));
    let deadline = Instant::now() + PATIENCE;
    while bump() != json!({"result": 1}) {
        assert!(
            Instant::now() < deadline,
            "a changed init.lua was never reloaded"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    worker.stop();
}

#[test]
fn a_file_first_required_by_a_load_that_failed_reloads_when_it_is_fixed() {
    let home = tempfile::tempdir().unwrap();
    let extra = home.path().join("lua").join("extra.lua");
    std::fs::create_dir_all(home.path().join("lua")).unwrap();
    write_init(
        home.path(),
        "paneflow.action{ name = 'first', title = 'First', run = function() end }",
    );
    let worker = support::open(home.path()).unwrap();
    assert_eq!(loaded(home.path())["actions"], 1);
    std::fs::write(&extra, "local broken = = 1").unwrap();
    write_init(home.path(), "require('extra')");
    let failed = status_until(home.path(), |status| status["ok"] == false);
    assert_eq!(failed["actions"], 1, "{failed}");
    std::fs::write(
        &extra,
        "paneflow.action{ name = 'a', title = 'A', run = function() end }\n\
         paneflow.action{ name = 'b', title = 'B', run = function() end }",
    )
    .unwrap();
    let fixed = status_until(home.path(), |status| status["actions"] == 2);
    assert_eq!(fixed["ok"], true);
    worker.stop();
}

#[test]
fn an_action_invoked_from_a_timer_or_a_handler_gets_that_origin_and_the_nesting_limit() {
    let home = tempfile::tempdir().unwrap();
    write_init(
        home.path(),
        "local seen = {}\n\
         paneflow.action{ name = 'who', title = 'Who', run = function(ctx) return ctx.origin end }\n\
         paneflow.action{ name = 'recurse', title = 'Recurse', run = function()\n\
           local value, why = paneflow.invoke('recurse')\n\
           if value == nil then return why end\n\
           return value end }\n\
         paneflow.after(0.01, function()\n\
           seen.timer = paneflow.invoke('who')\n\
           seen.deep = paneflow.invoke('recurse') end)\n\
         paneflow.on('pane.created', function() seen.event = paneflow.invoke('who') end)\n\
         paneflow.action{ name = 'seen', title = 'Seen', run = function() return seen end }",
    );
    let worker = common::open_starting_terminals(home.path());
    loaded(home.path());
    let deadline = Instant::now() + PATIENCE;
    let seen = loop {
        create_workspace(&mut control(home.path()), "events");
        let answer = call(home.path(), "action.invoke", json!({"name": "seen"})).unwrap();
        let seen = answer["result"].clone();
        if seen["event"].is_string() && seen["deep"].is_string() {
            break seen;
        }
        assert!(Instant::now() < deadline, "never seen: {answer}");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(seen["timer"], "timer");
    assert_eq!(seen["event"], "event");
    assert!(seen["deep"].as_str().unwrap().contains("16"), "{seen}");
    worker.stop();
}

#[test]
fn handlers_run_in_the_worker_and_failing_timers_keep_running_and_are_counted() {
    let home = tempfile::tempdir().unwrap();
    write_init(
        home.path(),
        "local seen = 0\n\
         paneflow.on('pane.created', function(ctx, ev) seen = seen + 1 end)\n\
         paneflow.every(0.02, function() error('tick failed') end)\n\
         paneflow.action{ name = 'seen', title = 'Seen', run = function() return seen end }",
    );
    let worker = common::open_starting_terminals(home.path());
    let status = loaded(home.path());
    assert_eq!(status["handlers"], 1);
    assert_eq!(status["timers"], 1);
    create_workspace(&mut control(home.path()), "events");
    let deadline = Instant::now() + PATIENCE;
    loop {
        let answer = call(home.path(), "action.invoke", json!({"name": "seen"})).unwrap();
        if answer == json!({"result": 1}) {
            break;
        }
        assert!(Instant::now() < deadline, "the handler never ran: {answer}");
        std::thread::sleep(Duration::from_millis(20));
    }
    let counted = status_until(home.path(), |status| {
        status["timer_errors"].as_u64().unwrap_or(0) >= 3
    });
    assert_eq!(counted["timers"], 1, "the failing timer keeps running");
    worker.stop();
}

#[test]
fn a_reload_cancels_the_previous_timers_and_handlers() {
    let home = tempfile::tempdir().unwrap();
    write_init(
        home.path(),
        "paneflow.every(0.02, function() end)\npaneflow.on('pane.created', function() end)",
    );
    let worker = support::open(home.path()).unwrap();
    assert_eq!(loaded(home.path())["timers"], 1);
    write_init(
        home.path(),
        "paneflow.action{ name = 'a', title = 'A', run = function() end }",
    );
    let status = status_until(home.path(), |status| status["actions"] == 1);
    assert_eq!(status["timers"], 0);
    assert_eq!(status["handlers"], 0);
    worker.stop();
}

type ActionOutcome = std::io::Result<Result<Value, Value>>;

fn write_spinning_init(home: &Path, start: &str) {
    write_init(
        home,
        &format!(
            "local function touch(name) io.open([[{}]] .. '/' .. name, 'w'):close() end\n\
             local at_end = {{ __close = function() touch('lua-ended') end }}\n\
             local function spin()\n\
               local running <close> = setmetatable({{}}, at_end)\n\
               touch('lua-spinning')\n\
               while true do end\n\
             end\n\
             {start}",
            home.display()
        ),
    );
}

fn wait_for_lua(home: &Path, mark: &str, within: Duration) {
    let deadline = Instant::now() + within;
    while !home.join(mark).exists() {
        assert!(Instant::now() < deadline, "init.lua never left {mark}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn assert_lua_ended(home: &Path) {
    wait_for_lua(home, "lua-ended", Duration::from_secs(10));
}

fn server_with_a_spinning_action(
    home: &Path,
) -> (support::Server, std::thread::JoinHandle<ActionOutcome>) {
    write_spinning_init(
        home,
        "paneflow.action{ name = 'spin', title = 'Spin', run = spin }",
    );
    let server = support::open(home).unwrap();
    loaded(home);
    let mut client = control(home);
    let caller = std::thread::spawn(move || {
        client.call_unless_closed(
            "action.invoke",
            json!({"name": "spin"}),
            Duration::from_secs(60),
        )
    });
    wait_for_lua(home, "lua-spinning", PATIENCE);
    (server, caller)
}

fn assert_answered_with_an_interruption(outcome: ActionOutcome) {
    let error = outcome
        .expect("the connection is still open")
        .expect_err("an endless action never returns");
    assert_eq!(error["data"]["reason"], "failed", "{error}");
}

fn assert_closed_by_the_stop(outcome: ActionOutcome) {
    let error = outcome.expect_err("the connection closed before the answer");
    assert_eq!(error.kind(), std::io::ErrorKind::ConnectionAborted);
    assert!(error.to_string().contains("server stopped"), "{error}");
}

#[test]
fn the_worker_stops_while_init_lua_runs_forever_at_load_or_in_an_action() {
    let home = tempfile::tempdir().unwrap();
    let (server, caller) = server_with_a_spinning_action(home.path());
    server.stop();
    assert_lua_ended(home.path());
    match caller.join().unwrap() {
        answered @ Ok(_) => assert_answered_with_an_interruption(answered),
        closed @ Err(_) => assert_closed_by_the_stop(closed),
    }

    let home = tempfile::tempdir().unwrap();
    write_spinning_init(home.path(), "spin()");
    let server = support::open(home.path()).unwrap();
    assert!(call(home.path(), "worker.status", json!({})).is_ok());
    wait_for_lua(home.path(), "lua-spinning", PATIENCE);
    server.stop();
    assert_lua_ended(home.path());
}

#[test]
fn a_caller_still_connected_when_the_worker_stops_is_told_its_action_was_interrupted() {
    let home = tempfile::tempdir().unwrap();
    let (mut server, caller) = server_with_a_spinning_action(home.path());
    server.stop_worker();
    assert_lua_ended(home.path());
    assert_answered_with_an_interruption(caller.join().unwrap());
    server.stop();
}

#[test]
fn a_caller_disconnected_by_the_stop_does_not_keep_its_endless_action_running() {
    let home = tempfile::tempdir().unwrap();
    let (mut server, caller) = server_with_a_spinning_action(home.path());
    server.close_connections();
    assert_closed_by_the_stop(caller.join().unwrap());
    server.stop_worker();
    assert_lua_ended(home.path());
}

#[test]
fn the_lua_state_is_capped_at_the_worker_memory_limit() {
    let home = tempfile::tempdir().unwrap();
    write_init(
        home.path(),
        "local held = {}\nfor i = 1, 1e9 do held[i] = string.rep('x', 4096) .. i end",
    );
    let worker = support::open_with(
        home.path(),
        paneflow_serve::Launching {
            lua_memory_limit: 8 * 1024 * 1024,
            ..Default::default()
        },
    )
    .unwrap();
    let status = status_until(home.path(), |status| status["ok"] == false);
    let message = status["problems"][0]["message"].as_str().unwrap();
    assert!(message.contains("memory"), "{message}");
    worker.stop();
}

fn follow_prompts(home: &Path) -> HostControl {
    let endpoint = paneflow_home::host_endpoint_path(home);
    let mut follower = HostControl::connect(&endpoint, "worker-config-prompts").unwrap();
    let header = follower
        .request("prompt.follow", json!({"kinds": ["input", "pick"]}))
        .expect("prompt.follow");
    assert_eq!(header["type"], "following");
    follower
}

fn next_prompt(follower: &mut HostControl) -> Value {
    loop {
        let frame = follower.frame(PATIENCE).expect("a follow event arrives");
        if frame["type"] == "requested" {
            return frame;
        }
    }
}

#[test]
fn an_action_asks_through_the_worker_and_types_with_the_answer_of_the_first_client() {
    let home = tempfile::tempdir().unwrap();
    write_init(
        home.path(),
        "paneflow.action{ name = 'new_branch', title = 'New branch', run = function()\n\
           local name, reason = paneflow.ui.input{ title = 'New branch', value = 'feature/' }\n\
           if not name then return reason end\n\
           return 'git switch -c ' .. name end }",
    );
    let _worker = support::open(home.path()).unwrap();
    loaded(home.path());
    let invoke = json!({"name": "new_branch", "ctx": {"origin": "key", "surface_id": 4}});
    assert_eq!(
        call(home.path(), "action.invoke", invoke.clone()).unwrap(),
        json!({"result": "no_client"}),
        "with no window attached nobody is asked"
    );
    let mut follower = follow_prompts(home.path());
    let asking = {
        let home = home.path().to_path_buf();
        std::thread::spawn(move || call(&home, "action.invoke", invoke).unwrap())
    };
    let shown = next_prompt(&mut follower);
    assert_eq!(shown["spec"]["title"], "New branch");
    assert_eq!(shown["spec"]["value"], "feature/");
    assert_eq!(shown["origin"]["kind"], "action");
    assert_eq!(shown["origin"]["title"], "New branch");
    assert_eq!(shown["origin"]["surface_id"], 4);
    call(
        home.path(),
        "prompt.reply",
        json!({"id": shown["id"], "token": shown["token"], "answer": "fix/login"}),
    )
    .unwrap();
    assert_eq!(
        asking.join().unwrap(),
        json!({"result": "git switch -c fix/login"})
    );
}

#[test]
fn an_action_whose_caller_cut_the_line_goes_on_with_the_rights_it_started_with() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let cwd_lua = cwd.path().display().to_string().replace('\\', "\\\\");
    write_init(
        home.path(),
        &format!(
            "paneflow.action{{ name = 'ask_then_open', title = 'Ask', run = function()\n\
               local name = paneflow.ui.input{{ title = 'Name' }}\n\
               return paneflow.workspace.up{{ name = name, panes = {{ {{ cwd = '{cwd_lua}' }} }} }}\n\
             end }}"
        ),
    );
    let worker = common::open_starting_terminals(home.path());
    loaded(home.path());
    let mut follower = follow_prompts(home.path());
    let hello = paneflow_wire::client::hello(paneflow_api::history::API_REVISION, 1, None);
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let Ok(paneflow_wire::client::Opened::Welcome(mut caller)) =
        paneflow_wire::client::Control::open(endpoint.as_path(), &hello, PATIENCE)
    else {
        panic!("the server refused the caller");
    };
    caller
        .send_request_with_id("1", "action.invoke", json!({"name": "ask_then_open"}))
        .unwrap();
    let shown = next_prompt(&mut follower);
    caller.into_socket().drop_without_close();
    call(
        home.path(),
        "prompt.reply",
        json!({"id": shown["id"], "token": shown["token"], "answer": "after the cut"}),
    )
    .unwrap();
    let deadline = Instant::now() + PATIENCE;
    while !call(home.path(), "workspace.list", json!({}))
        .unwrap()
        .to_string()
        .contains("after the cut")
    {
        assert!(Instant::now() < deadline, "the action never went on");
        std::thread::sleep(SETTLE);
    }
    worker.stop();
}

#[test]
fn an_init_lua_action_that_splits_is_served_inside_the_worker_with_no_window() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let cwd_lua = cwd.path().display().to_string().replace('\\', "\\\\");
    write_init(
        home.path(),
        &format!(
            "paneflow.action{{ name = 'pair', title = 'Pair', run = function()\n\
               local up = paneflow.workspace.up{{ name = 'pair', panes = {{ {{ cwd = '{cwd_lua}' }} }} }}\n\
               local split = paneflow.surface.split{{ surface_id = up.surface_ids[1], direction = 'vertical' }}\n\
               return {{ first = up.surface_ids[1], second = split.surface_id, panes = split.panes }}\n\
             end }}"
        ),
    );
    let worker = common::open_starting_terminals(home.path());
    let status = loaded(home.path());
    assert_eq!(status["ok"], true, "{status}");
    let invoked = call(home.path(), "action.invoke", json!({"name": "pair"})).unwrap();
    let result = &invoked["result"];
    assert_eq!(result["panes"], 2, "{invoked}");
    let second = result["second"].as_u64().unwrap();
    let view = call(home.path(), "layout.view", json!({})).unwrap();
    let text = view.to_string();
    assert!(text.contains(&format!("\"id\":{second}")), "{text}");
    worker.stop();
}

#[test]
fn a_script_the_window_runs_is_refused_holding_unsaved_tabs_because_it_has_no_connection() {
    let home = tempfile::tempdir().unwrap();
    write_init(
        home.path(),
        "paneflow.action{ name = 'hold', title = 'Hold', run = function()\n\
           local held, message, code = paneflow.layout.hold_unsaved({ tabs = { { tab_id = 1, files = { 'a.rs' } } } })\n\
           return { held = held, message = message, code = code }\n\
         end }",
    );
    let worker = support::open(home.path()).unwrap();
    let status = loaded(home.path());
    assert_eq!(status["ok"], true, "{status}");
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let invoked = HostControl::window(&endpoint, "paneflow-window-config")
        .unwrap()
        .request(
            "action.invoke",
            json!({"name": "hold", "ctx": {"origin": "key"}}),
        )
        .unwrap();
    let result = &invoked["result"];
    assert!(result["held"].is_null(), "{invoked}");
    assert_eq!(
        result["code"],
        paneflow_api::methods::layout::ERR_LAYOUT_REFUSED,
        "{invoked}"
    );
    assert!(
        result["message"]
            .as_str()
            .is_some_and(|message| message.contains("this caller has none")),
        "{invoked}"
    );
    worker.stop();
}

fn rule_names(home: &Path) -> Vec<String> {
    paneflow_host::resume_rules::ResumeConfig::load(home)
        .rules
        .rules
        .into_iter()
        .map(|rule| rule.name)
        .filter(|name| name.starts_with("lua-"))
        .collect()
}

#[test]
fn resume_rules_set_in_init_lua_apply_under_paneflow_json_until_the_file_goes_away() {
    let home = tempfile::tempdir().unwrap();
    write_init(
        home.path(),
        "local rules = 'terminal.program_resume.rules.'\n\
         paneflow.set(rules .. 'lua-tail', { detect = true, command = { 'tail', '-f', paneflow.match.any } })\n\
         paneflow.set(rules .. 'lua-top', { command = { 'top' } })",
    );
    std::fs::write(
        home.path().join("paneflow.json"),
        json!({"terminal": {"program_resume": {"rules": {"lua-top": false}}}}).to_string(),
    )
    .unwrap();
    let worker = open_settling(home.path());
    let status = loaded(home.path());
    assert_eq!(status["problems"], json!([]), "{status}");
    assert_eq!(rule_names(home.path()), ["lua-tail"]);

    write_init(home.path(), "paneflow.set(");
    status_until(home.path(), |status| status["ok"] == false);
    assert_eq!(
        rule_names(home.path()),
        ["lua-tail"],
        "a broken edit keeps the previous rules"
    );

    write_init(
        home.path(),
        "paneflow.set('terminal.program_resume.rules', {\n\
           ['lua-bad'] = { command = 'not a list' } })",
    );
    let status = status_until(home.path(), |status| {
        status["ok"] == true && status["problems"] != json!([])
    });
    let problem = &status["problems"][0];
    assert_eq!(problem["severity"], "warning", "{status}");
    assert_eq!(problem["file"], "init.lua", "{status}");
    assert_eq!(problem["line"], 1, "{status}");
    assert!(
        problem["message"].as_str().unwrap().contains("lua-bad"),
        "{status}"
    );
    assert!(rule_names(home.path()).is_empty());

    std::fs::remove_file(paneflow_home::init_lua_path_in(home.path())).unwrap();
    status_until(home.path(), |status| status["found"] == false);
    assert!(!home.path().join("init-settings.json").exists());
    worker.stop();
}

#[test]
fn an_action_runs_a_program_in_a_hidden_session_of_the_server() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let cwd_lua = cwd.path().display().to_string().replace('\\', "\\\\");
    let program = if cfg!(windows) {
        "'cmd', '/D', '/C', 'echo %LUA_MARK%& cd& exit 3'"
    } else {
        "'/bin/sh', '-c', 'echo $LUA_MARK; pwd; exit 3'"
    };
    write_init(
        home.path(),
        &format!(
            "paneflow.action{{ name = 'probe', title = 'Probe', run = function()\n\
               local listed, message = paneflow.call('session.list')\n\
               assert(listed == nil and message:find('Method not found', 1, true))\n\
               return assert(paneflow.exec.session({{ {program} }}, {{ cwd = '{cwd_lua}', env = {{ LUA_MARK = 'marked' }}, timeout = 60 }}))\n\
             end }}"
        ),
    );
    let worker = common::open_starting_terminals(home.path());
    let status = loaded(home.path());
    assert_eq!(status["ok"], true, "{status}");
    let invoked = call(
        home.path(),
        "action.invoke",
        json!({"name": "probe", "ctx": {"origin": "cli"}}),
    )
    .unwrap();
    let result = &invoked["result"];
    assert_eq!(result["code"], 3, "{invoked}");
    assert_eq!(result["timed_out"], false, "{invoked}");
    let output = result["output"].as_str().unwrap();
    assert!(output.contains("marked"), "{invoked}");
    let folder = cwd.path().file_name().unwrap().to_string_lossy();
    assert!(output.contains(folder.as_ref()), "{invoked}");
    let sessions = call(home.path(), "session.list", json!({})).unwrap();
    assert_eq!(sessions["sessions"], json!([]), "{sessions}");
    worker.stop();
}
