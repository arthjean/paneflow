use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use paneflow_api::methods::surface::SurfaceEvent;
use paneflow_api::methods::surface_type::{
    SurfaceAction, SurfaceApi, SurfaceMethod, SurfaceType, SurfaceVariant,
};
use paneflow_serve::Launching;
use paneflow_serve::registry::ServeError;
use paneflow_serve::surface_types::{
    Restored, RunningSurface, Starting, SurfaceDriver, SurfaceHandle,
};
use serde_json::{Map, Value, json};

use crate::support::{self, Client};

mod availability;
mod hung;
mod plugins;
mod saved;

const WAIT: Duration = Duration::from_secs(60);

const INIT_LUA: &str = "\
paneflow.action{ name = 'tally', title = 'Tally', args = { terminal = 'integer', counter = 'integer' }, run = function(ctx, args)
  local terminal = assert(paneflow.surface(args.terminal, { type = 'terminal' }))
  local counter = assert(paneflow.surface(args.counter))
  local status = assert(terminal:call('status'))
  local total = assert(counter:call('add', { by = 5 }))
  local missing = select(2, counter:call('juggle'))
  assert(counter:close())
  return { session = status.session == terminal.session, shown = status.surface_id == args.terminal, total = total, missing = missing }
end }
";

#[derive(Clone, Default)]
struct Counter {
    stopped: Arc<Mutex<Vec<u64>>>,
}

struct Counting {
    surface: u64,
    count: Mutex<u64>,
    handle: SurfaceHandle,
    stopped: Arc<Mutex<Vec<u64>>>,
}

impl Counter {
    fn has_stopped(&self, wanted: &[u64]) {
        let deadline = Instant::now() + WAIT;
        while *self.stopped.lock().unwrap() != wanted {
            assert!(
                Instant::now() < deadline,
                "{:?} instead of {wanted:?}",
                self.stopped.lock().unwrap()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl SurfaceDriver for Counter {
    fn describe(&self) -> SurfaceType {
        let method = |description: &str, input: Value| SurfaceMethod {
            description: description.into(),
            input_schema: input,
            output_schema: json!({"type": "integer"}),
            actions: Vec::new(),
        };
        let nothing = json!({"type": "object", "additionalProperties": false});
        let mut add = method(
            "Add to the count.",
            json!({"type": "object", "required": ["by"], "properties": {"by": {"type": "integer"}},
                "additionalProperties": false}),
        );
        add.actions.push(SurfaceAction {
            name: "add_one".into(),
            title: "Add One".into(),
            args: Map::from_iter([("by".into(), json!(1))]).into(),
            ..SurfaceAction::default()
        });
        SurfaceType {
            name: "counter".into(),
            title: "Counter".into(),
            description: "Counts.".into(),
            variants: vec![SurfaceVariant {
                name: "plain".into(),
                variant: "counter.plain".into(),
                title: "Plain".into(),
                description: "Counts from a number.".into(),
                options_schema: Some(json!({
                    "type": "object",
                    "properties": {"from": {"type": "integer"}},
                    "additionalProperties": false
                })),
                ui: vec!["abacus".into()],
                ..SurfaceVariant::default()
            }],
            api: SurfaceApi {
                methods: [
                    ("add".to_string(), add),
                    ("finish".to_string(), method("End.", nothing)),
                ]
                .into(),
                events: [(
                    "counted".to_string(),
                    json!({"type": "object", "required": ["count"], "properties": {"count": {"type": "integer"}}}),
                )]
                .into(),
            },
            ..SurfaceType::default()
        }
    }

    fn start(&self, starting: Starting) -> Result<Arc<dyn RunningSurface>, ServeError> {
        let from = starting
            .definition
            .options
            .as_ref()
            .and_then(|options| options["from"].as_i64())
            .unwrap_or_default();
        let count = u64::try_from(from)
            .map_err(|_| ServeError::invalid_params("from cannot be negative"))?;
        Ok(Arc::new(Counting {
            surface: starting.surface,
            count: Mutex::new(count),
            handle: starting.handle,
            stopped: Arc::clone(&self.stopped),
        }))
    }
}

impl RunningSurface for Counting {
    fn call(&self, method: &str, args: Map<String, Value>) -> Result<Value, ServeError> {
        let mut count = self.count.lock().unwrap_or_else(PoisonError::into_inner);
        if method == "finish" {
            self.handle.end();
            return Ok(json!(*count));
        }
        *count += args["by"].as_u64().unwrap();
        self.handle.emit("counted", json!({"count": *count}))?;
        Ok(json!(*count))
    }

    fn event(&self, event: &SurfaceEvent) -> Result<bool, ServeError> {
        let by = match event {
            SurfaceEvent::Paste { text, .. } => text.len() as u64,
            SurfaceEvent::Wheel { delta_z, .. } => *delta_z as u64,
            SurfaceEvent::Mouse { buttons, .. } => buttons.as_ref().map_or(0, Vec::len) as u64,
            SurfaceEvent::Focus { .. } => return Ok(false),
        };
        self.call("add", Map::from_iter([("by".into(), json!(by))]))
            .map(|_| true)
    }

    fn stop(&self) {
        self.stopped.lock().unwrap().push(self.surface);
    }
}

#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    opened: Condvar,
    waiting: AtomicUsize,
}

impl Gate {
    fn wait(&self) {
        self.waiting.fetch_add(1, Ordering::AcqRel);
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.opened.wait(open).unwrap();
        }
    }

    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.opened.notify_all();
    }
}

#[derive(Clone, Default)]
struct Stuck {
    deadline: Duration,
    gate: Arc<Gate>,
}

impl SurfaceDriver for Stuck {
    fn describe(&self) -> SurfaceType {
        let mut described = SurfaceType {
            name: "stuck".into(),
            variants: vec![SurfaceVariant {
                name: "plain".into(),
                variant: "stuck.plain".into(),
                ..SurfaceVariant::default()
            }],
            ..SurfaceType::default()
        };
        described.api.methods.insert(
            "wait".into(),
            SurfaceMethod {
                input_schema: json!({"type": "object"}),
                output_schema: json!({}),
                ..SurfaceMethod::default()
            },
        );
        described
    }

    fn deadline(&self) -> Duration {
        self.deadline
    }

    fn start(&self, _: Starting) -> Result<Arc<dyn RunningSurface>, ServeError> {
        Ok(Arc::new(self.clone()))
    }
}

impl RunningSurface for Stuck {
    fn call(&self, _: &str, _: Map<String, Value>) -> Result<Value, ServeError> {
        self.gate.wait();
        Ok(json!("done"))
    }

    fn event(&self, _: &SurfaceEvent) -> Result<bool, ServeError> {
        self.gate.wait();
        Ok(true)
    }
}

struct Bench {
    home: tempfile::TempDir,
    server: Option<support::Server>,
    counter: Counter,
}

impl Bench {
    fn open() -> Self {
        Self::open_with_shell_integration(false)
    }

    fn open_with_shell_integration(shell_integration: bool) -> Self {
        let home = tempfile::tempdir().unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        std::fs::write(
            home.path().join("paneflow.json"),
            json!({"default_shell": shell, "shell_integration": shell_integration}).to_string(),
        )
        .unwrap();
        std::fs::write(home.path().join("notes.md"), "# Notes\n").unwrap();
        std::fs::write(home.path().join("init.lua"), INIT_LUA).unwrap();
        let mut bench = Self {
            home,
            server: None,
            counter: Counter::default(),
        };
        bench.start(true);
        bench
    }

    fn start(&mut self, with_counter: bool) {
        self.server = None;
        let surface_types: Vec<Arc<dyn SurfaceDriver>> = if with_counter {
            vec![Arc::new(self.counter.clone())]
        } else {
            Vec::new()
        };
        let server = support::open_with(
            self.home.path(),
            Launching {
                surface_types,
                ..Launching::default()
            },
        )
        .unwrap();
        server
            .worker()
            .restore_sessions(Restored::DrawnByTheServer, || ());
        self.server = Some(server);
    }

    fn client(&self) -> Client {
        Client::connect(&self.endpoint(), "surface-types").unwrap()
    }

    fn old_client(&self) -> Client {
        let before = paneflow_api::history::History::shipped().event_since("surface.emitted") - 1;
        Client::connect_revision(&self.endpoint(), "older", before).unwrap()
    }

    fn endpoint(&self) -> std::path::PathBuf {
        paneflow_home::host_endpoint_path(self.home.path())
    }

    fn notes(&self) -> String {
        self.home.path().join("notes.md").display().to_string()
    }

    fn workspace(&self, client: &mut Client) -> (u64, u64) {
        ok(
            client,
            "workspace.create",
            json!({"name": "w", "cwd": self.home.path()}),
        );
        let view = ok(client, "layout.view", json!({}));
        let workspace = view["view"]["state"]["workspaces"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .clone();
        (
            workspace["id"].as_u64().unwrap(),
            workspace["tabs"][0]["root"]["surface"]["id"]
                .as_u64()
                .unwrap(),
        )
    }
}

fn ok(client: &mut Client, method: &str, params: Value) -> Value {
    client
        .request(method, params)
        .unwrap_or_else(|error| panic!("{method}: {error}"))
}

fn refused(client: &mut Client, method: &str, params: Value) -> Value {
    client
        .call(method, params, WAIT)
        .expect_err(&format!("{method} is refused"))
}

fn next(events: &mut Client, wanted: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        let event = events.frame(WAIT).expect("the event stream stays open");
        if wanted(&event) {
            return event;
        }
    }
    panic!("the event never came");
}

fn about(event: &Value, kind: &str, surface: u64) -> bool {
    event["type"] == kind && event["surface_id"] == surface
}

fn close(client: &mut Client, surface: u64) {
    ok(
        client,
        "layout.apply",
        json!({"op": {"op": "close_surface", "surface": surface}}),
    );
}

fn count(client: &mut Client, surface: u64, by: u64) -> Value {
    ok(
        client,
        "surface.call",
        json!({"surface_id": surface, "method": "add", "args": {"by": by}}),
    )
}

fn running(client: &mut Client, surface: u64) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let shown = ok(client, "surface.describe", json!({"surface_id": surface}));
        if shown["surface"]["live"] == true {
            return shown;
        }
        assert!(Instant::now() < deadline, "it never runs: {shown}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn described<'a>(listed: &'a Value, name: &str) -> &'a Value {
    listed["types"]
        .as_array()
        .unwrap()
        .iter()
        .find(|known| known["name"] == name)
        .unwrap_or_else(|| panic!("{name} is listed"))
}

#[test]
fn a_type_given_to_the_registry_is_created_called_heard_and_ended_like_the_built_in_ones() {
    let bench = Bench::open();
    let mut client = bench.client();
    let mut events = bench.client();
    let (workspace, terminal) = bench.workspace(&mut client);
    ok(&mut events, "events.follow", json!({}));

    let made = ok(
        &mut client,
        "surface.create",
        json!({"variant": "counter", "options": {"from": 4}, "label": "score",
            "surface_id": terminal, "direction": "vertical"}),
    );
    let surface = made["surface_id"].as_u64().unwrap();
    assert_eq!(
        (&made["type"], &made["variant"], &made["session"]),
        (&json!("counter"), &json!("counter.plain"), &Value::Null)
    );
    let created = next(&mut events, |event| {
        about(event, "surface.created", surface)
    });
    assert_eq!(created["workspace_id"], workspace);
    assert_eq!(created["pane_id"], made["pane_id"]);
    assert_eq!(
        created["data"],
        json!({"type": "counter", "variant": "counter.plain", "label": "score",
            "ui": ["abacus"], "drag": [], "drop": []})
    );

    assert_eq!(count(&mut client, surface, 2), 6);
    let counted = next(&mut events, |event| {
        about(event, "surface.emitted", surface)
    });
    assert_eq!(counted["workspace_id"], workspace);
    assert_eq!(
        counted["data"],
        json!({"type": "counter", "name": "counted", "payload": {"count": 6}})
    );
    let pasted = json!({"workspace_id": workspace, "surface_id": surface,
        "event": {"type": "paste", "payload": {"text": "abc"}}});
    ok(&mut client, "surface.event", pasted);
    assert_eq!(count(&mut client, surface, 0), 9);
    for (kind, fields, total) in [
        (
            "mouse",
            json!({"action": "motion", "button": "none", "buttons": ["left", "right"]}),
            11,
        ),
        (
            "wheel",
            json!({"delta_x": 0, "delta_y": 0, "delta_z": 4, "unit": "lines"}),
            15,
        ),
    ] {
        let mut payload = json!({"x_px": 1, "y_px": 1, "mods": ""});
        let fields = fields.as_object().unwrap().clone();
        payload.as_object_mut().unwrap().extend(fields);
        let event = json!({"workspace_id": workspace, "surface_id": surface,
            "event": {"type": kind, "payload": payload}});
        ok(&mut client, "surface.event", event);
        assert_eq!(count(&mut client, surface, 0), total, "{kind}");
    }

    let shown = ok(
        &mut client,
        "surface.describe",
        json!({"surface_id": surface}),
    );
    assert_eq!(shown["surface"]["live"], true);
    assert_eq!(shown["surface"]["label"], "score");
    assert!(shown["api"]["methods"]["add"]["input_schema"].is_object());
    let actions = ok(
        &mut client,
        "surface.actions",
        json!({"surface_id": surface}),
    );
    assert_eq!(
        actions["actions"],
        json!([{"method": "add", "args": {"by": 1}, "title": "Add One"}])
    );
    let view = ok(
        &mut client,
        "workspace.view",
        json!({"workspace_id": workspace}),
    );
    let seen = view["tabs"][0]["panes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pane| &pane["surface"])
        .find(|shown| shown["surface_id"] == surface)
        .unwrap();
    assert_eq!(
        (&seen["type"], &seen["ui"], &seen["live"]),
        (&json!("counter"), &json!(["abacus"]), &json!(true))
    );

    ok(
        &mut client,
        "surface.call",
        json!({"surface_id": surface, "method": "finish"}),
    );
    let closed = next(&mut events, |event| about(event, "surface.closed", surface));
    assert_eq!(
        closed["data"],
        json!({"type": "counter", "variant": "counter.plain", "label": "score", "reason": "exit"})
    );
    let gone = refused(
        &mut client,
        "surface.call",
        json!({"surface_id": surface, "method": "add", "args": {"by": 1}}),
    );
    assert!(gone.to_string().contains("not found"), "{gone}");
}

#[test]
fn a_surface_that_cannot_start_or_is_asked_wrongly_changes_nothing() {
    let bench = Bench::open();
    let mut client = bench.client();
    let (_, terminal) = bench.workspace(&mut client);
    let before = ok(&mut client, "layout.view", json!({}));
    for (params, reason) in [
        (
            json!({"variant": "counter", "options": {"from": -1}}),
            "negative",
        ),
        (
            json!({"variant": "counter", "options": {"form": 1}}),
            "form",
        ),
        (json!({"variant": "counter.fancy"}), "no surface variant"),
        (json!({"variant": "abacus"}), "no surface variant"),
        (
            json!({"variant": "document.markdown", "options": {"path": "a.md"}}),
            "absolute",
        ),
        (
            json!({"variant": "document.markdown", "options": {"path": bench.home.path().join("none.md")}}),
            "not a file",
        ),
    ] {
        let error = refused(&mut client, "surface.create", params);
        assert!(error.to_string().contains(reason), "{reason}: {error}");
    }
    for (method, args, reason) in [
        ("juggle", json!({}), "no method juggle"),
        ("send_text", json!({"wrong": 1}), "send_text"),
    ] {
        let error = refused(
            &mut client,
            "surface.call",
            json!({"surface_id": terminal, "method": method, "args": args}),
        );
        assert!(error.to_string().contains(reason), "{reason}: {error}");
    }
    let after = ok(&mut client, "layout.view", json!({}));
    assert_eq!(after["view"]["state"], before["view"]["state"]);
}

#[test]
fn a_surface_runs_while_it_is_shown_and_its_end_says_why() {
    let bench = Bench::open();
    let mut client = bench.client();
    let mut events = bench.client();
    let (workspace, terminal) = bench.workspace(&mut client);
    ok(&mut events, "events.follow", json!({}));
    let counter = |client: &mut Client| {
        ok(
            client,
            "surface.create",
            json!({"variant": "counter.plain", "surface_id": terminal}),
        )["surface_id"]
            .as_u64()
            .unwrap()
    };
    let first = counter(&mut client);
    let second = counter(&mut client);
    close(&mut client, first);
    let closed = next(&mut events, |event| about(event, "surface.closed", first));
    assert_eq!(closed["data"]["reason"], "request");
    bench.counter.has_stopped(&[first]);

    ok(
        &mut client,
        "layout.apply",
        json!({"op": {"op": "close_workspace", "workspace": workspace, "focus": true}}),
    );
    let mut reasons = Vec::new();
    while reasons.len() < 2 {
        let event = next(&mut events, |event| event["type"] == "surface.closed");
        reasons.push((
            event["surface_id"].as_u64().unwrap(),
            event["data"]["reason"].clone(),
        ));
    }
    reasons.sort_by_key(|(surface, _)| *surface);
    let mut expected = [(terminal, json!("workspace")), (second, json!("workspace"))];
    expected.sort_by_key(|(surface, _)| *surface);
    assert_eq!(reasons, expected);
    bench.counter.has_stopped(&[first, second]);
}

#[test]
fn a_terminal_shows_its_preceding_path_and_submits_initial_input() {
    let bench = Bench::open();
    let mut client = bench.client();
    let (_, terminal) = bench.workspace(&mut client);
    let (shell, initial_input, inherited_path) = if cfg!(windows) {
        ("cmd", "echo [%PATH%]\r", "C:\\paneflow-regular-path")
    } else {
        (
            "sh",
            "printf '[%s]\\n' \"$PATH\"\r",
            "/paneflow-regular-path",
        )
    };
    let prepended = if cfg!(windows) {
        "C:\\paneflow-prepended-path"
    } else {
        "/paneflow-prepended-path"
    };
    let separator = if cfg!(windows) { ";" } else { ":" };
    let expected = format!("{prepended}{separator}{inherited_path}]");
    let made = ok(
        &mut client,
        "surface.create",
        json!({"variant": "terminal.shell", "surface_id": terminal, "options": {
            "shell": shell, "login": false, "env": {"PATH": inherited_path},
            "path_prepend": [prepended], "initial_input": initial_input
        }}),
    );
    let deadline = Instant::now() + WAIT;
    loop {
        let read = ok(
            &mut client,
            "surface.read",
            json!({"session": made["session"]}),
        );
        if read["text"]
            .as_str()
            .unwrap_or_default()
            .contains(&expected)
        {
            break;
        }
        assert!(Instant::now() < deadline, "{read}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn terminal_initial_input_stays_unsubmitted_without_a_newline() {
    let bench = Bench::open();
    let mut client = bench.client();
    let (_, terminal) = bench.workspace(&mut client);
    let made = ok(
        &mut client,
        "surface.create",
        json!({"variant": "terminal.shell", "surface_id": terminal, "options": {
            "initial_input": "echo fresh"
        }}),
    );
    let session = &made["session"];
    wait_for_terminal_text(&mut client, session, "echo fresh");
    ok(
        &mut client,
        "surface.send_text",
        json!({"session": session, "text": "-line", "submit": true}),
    );
    let deadline = Instant::now() + WAIT;
    loop {
        let out = ok(&mut client, "surface.read", json!({"session": session}));
        let text = out["text"].as_str().unwrap_or_default();
        if text.lines().any(|line| line.trim() == "fresh-line") {
            break;
        }
        assert!(Instant::now() < deadline, "{out}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[cfg(windows)]
fn cmd_refuses_a_login_shell_with_its_reason() {
    let bench = Bench::open();
    let mut client = bench.client();
    let (_, terminal) = bench.workspace(&mut client);
    let error = refused(
        &mut client,
        "surface.create",
        json!({"variant": "terminal.shell", "surface_id": terminal, "options": {
            "shell": "cmd", "login": true
        }}),
    );
    assert!(
        error["message"]
            .as_str()
            .unwrap_or_default()
            .contains("does not support starting as a login shell"),
        "{error}"
    );
}

#[test]
#[cfg(unix)]
fn guarded_terminfo_is_the_name_seen_by_a_terminal() {
    const ISOLATED: &str = "PANEFLOW_TEST_TERMINFO_HOME";
    if std::env::var_os(ISOLATED).is_none() {
        let account = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "surface_types::guarded_terminfo_is_the_name_seen_by_a_terminal",
            ])
            .env("HOME", account.path())
            .env_remove("PANEFLOW_TERM")
            .env(ISOLATED, account.path())
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let account = paneflow_host::terminfo::TerminfoHome::from_environment().unwrap();
    let bench = Bench::open();
    let mut client = bench.client();
    let (_, terminal) = bench.workspace(&mut client);
    let mut check_name = |expected: &str| {
        let made = ok(
            &mut client,
            "surface.create",
            json!({"variant": "terminal.shell", "surface_id": terminal, "options": {
                "command": "printf 'term-is-%s\\n' \"$TERM\""
            }}),
        );
        wait_for_terminal_text(
            &mut client,
            &made["session"],
            &format!("term-is-{expected}"),
        );
    };
    check_name("xterm-256color");
    account.install_local(true).unwrap();
    check_name("xterm-256color");
    account.install_local(false).unwrap();
    check_name("xterm-paneflow");
    account.remove().unwrap();
    check_name("xterm-256color");
}

#[test]
#[cfg(unix)]
fn unix_shells_run_terminal_commands_with_interactive_login_flags() {
    let bench = Bench::open_with_shell_integration(true);
    let mut client = bench.client();
    let (_, terminal) = bench.workspace(&mut client);
    for (shell, command) in [
        (
            Some("bash"),
            "shopt -q login_shell && [[ $- == *i* ]] && printf 'checked-%s\\n' profile",
        ),
        (
            std::env::var_os("PANEFLOW_TEST_EXTRA_SHELLS").map(|_| "zsh"),
            "[[ -o login && -o interactive ]] && printf 'checked-%s\\n' profile",
        ),
        (
            std::env::var_os("PANEFLOW_TEST_EXTRA_SHELLS").map(|_| "fish"),
            "status is-login; and status is-interactive; and printf 'checked-%s\\n' profile",
        ),
    ] {
        let Some(shell) = shell else {
            continue;
        };
        let made = ok(
            &mut client,
            "surface.create",
            json!({"variant": "terminal.shell", "surface_id": terminal, "options": {
                "shell": shell, "login": true, "interactive": true, "command": command
            }}),
        );
        wait_for_terminal_text(&mut client, &made["session"], "checked-profile");
    }
}

#[test]
#[cfg(windows)]
fn powershell_runs_an_interactive_terminal_command_without_a_login_switch() {
    let bench = Bench::open();
    let mut client = bench.client();
    let (_, terminal) = bench.workspace(&mut client);
    let made = ok(
        &mut client,
        "surface.create",
        json!({"variant": "terminal.shell", "surface_id": terminal, "options": {
            "shell": "powershell", "login": false, "interactive": true,
            "command": "Write-Output ('checked-' + $Host.Name)"
        }}),
    );
    wait_for_terminal_text(&mut client, &made["session"], "checked-ConsoleHost");
}

fn wait_for_terminal_text(client: &mut Client, session: &Value, expected: &str) {
    let deadline = Instant::now() + WAIT;
    loop {
        let read = ok(client, "surface.read", json!({"session": session}));
        if read["text"].as_str().unwrap_or_default().contains(expected) {
            break;
        }
        assert!(Instant::now() < deadline, "{read}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn restarting_the_server_does_not_repeat_terminal_launch_input() {
    let mut bench = Bench::open();
    let mut client = bench.client();
    let (_, terminal) = bench.workspace(&mut client);
    let made = ok(
        &mut client,
        "surface.create",
        json!({"variant": "terminal.shell", "surface_id": terminal, "options": {
            "command": "echo command>>launch-command.txt",
            "initial_input": "echo input>>launch-input.txt\r"
        }}),
    );
    let markers = |home: &std::path::Path| {
        ["launch-command.txt", "launch-input.txt"]
            .map(|name| std::fs::read_to_string(home.join(name)).unwrap_or_default())
    };
    let deadline = Instant::now() + WAIT;
    loop {
        if markers(bench.home.path())
            .each_ref()
            .map(|text| text.trim())
            == ["command", "input"]
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the terminal did not run its launch input"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let session = made["session"].clone();
    drop(client);
    bench
        .server
        .as_ref()
        .unwrap()
        .host()
        .shut_down(true, true)
        .unwrap();
    bench.start(true);
    let mut client = bench.client();
    let previous = ok(&mut client, "session.inspect", json!({"session": session}));
    ok(
        &mut client,
        "session.restart",
        json!({"session": session, "expected_generation": previous["generation"]}),
    );
    ok(
        &mut client,
        "surface.send_text",
        json!({"session": session, "text": "echo restart-ready", "submit": true}),
    );
    let deadline = Instant::now() + WAIT;
    loop {
        let out = ok(&mut client, "surface.read", json!({"session": session}));
        if out["text"]
            .as_str()
            .unwrap_or_default()
            .lines()
            .any(|line| line.trim() == "restart-ready")
        {
            break;
        }
        assert!(Instant::now() < deadline, "{out}");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        markers(bench.home.path())
            .each_ref()
            .map(|text| text.trim()),
        ["command", "input"]
    );
}

#[test]
fn a_terminal_whose_program_exits_closes_with_that_reason() {
    let bench = Bench::open();
    let mut client = bench.client();
    let mut events = bench.client();
    let (_, terminal) = bench.workspace(&mut client);
    let other = ok(
        &mut client,
        "surface.create",
        json!({"variant": "terminal.shell", "surface_id": terminal, "label": "brief"}),
    )["surface_id"]
        .as_u64()
        .unwrap();
    ok(&mut events, "events.follow", json!({}));
    ok(
        &mut client,
        "surface.call",
        json!({"surface_id": other, "method": "send_text", "args": {"text": "exit", "submit": true}}),
    );
    next(&mut events, |event| about(event, "terminal.exited", other));
    close(&mut client, other);
    let closed = next(&mut events, |event| about(event, "surface.closed", other));
    assert_eq!(
        closed["data"],
        json!({"type": "terminal", "variant": "terminal.shell", "label": "brief", "reason": "exit"})
    );
}

#[test]
fn the_list_describes_the_terminal_and_the_document_with_their_schemas() {
    let bench = Bench::open();
    let mut client = bench.client();
    let listed = ok(&mut client, "surface_type.list", json!({}));
    let terminal = described(&listed, "terminal");
    let shell = &terminal["variants"][0];
    assert_eq!(terminal["process"], true);
    assert_eq!(shell["variant"], "terminal.shell");
    assert_eq!(shell["ui"], json!(["terminal"]));
    assert_eq!(shell["drop"], json!(["file", "directory"]));
    assert!(shell["options_schema"]["properties"]["command"].is_object());
    let read = &terminal["api"]["methods"]["read"];
    assert!(read["output_schema"].is_object());
    assert!(read["input_schema"]["properties"]["surface_id"].is_null());
    assert_eq!(
        terminal["api"]["methods"]["reset"]["actions"][0]["title"],
        "Reset Terminal"
    );
    assert!(terminal["api"]["events"]["terminal.title_changed"].is_object());

    let document = described(&listed, "document");
    let markdown = &document["variants"][0];
    assert_eq!(document["process"], false);
    assert_eq!(markdown["variant"], "document.markdown");
    assert_eq!(markdown["ui"], json!(["document", "terminal"]));
    assert_eq!(markdown["options_schema"]["required"], json!(["path"]));
    assert_eq!(
        markdown["open"][0]["types"],
        json!(["text/markdown", "md", "markdown"])
    );
}

#[test]
fn terminal_launch_options_are_discoverable_by_the_api_revision_before_them() {
    let bench = Bench::open();
    let mut current = bench.client();
    let mut previous = Client::connect_revision(
        &bench.endpoint(),
        "before-terminal-launch-options",
        paneflow_api::history::TERMINAL_LAUNCH_OPTIONS_REVISION - 1,
    )
    .unwrap();
    let options = |client: &mut Client| {
        let listed = ok(client, "surface_type.list", json!({}));
        described(&listed, "terminal")["variants"][0]["options_schema"].clone()
    };
    let now = options(&mut current);
    for field in [
        "command",
        "env",
        "theme",
        "login",
        "interactive",
        "path_prepend",
        "initial_input",
        "exit",
    ] {
        assert!(now["properties"][field].is_object(), "{field}: {now}");
    }
    assert_eq!(now["properties"]["command"]["anyOf"][1]["type"], "array");
    assert_eq!(now["properties"]["theme"]["type"], "object");
    assert_eq!(options(&mut previous), now);
}

#[test]
fn a_terminal_method_answers_through_its_surface_as_it_does_alone() {
    let bench = Bench::open();
    let mut client = bench.client();
    let (_, terminal) = bench.workspace(&mut client);
    let session = ok(
        &mut client,
        "surface.describe",
        json!({"surface_id": terminal}),
    )["surface"]["session"]
        .clone();
    for (method, direct) in [("read", "surface.read"), ("status", "surface.status")] {
        let deadline = Instant::now() + WAIT;
        loop {
            let mut alone = ok(&mut client, direct, json!({"session": session}));
            alone["surface_id"] = json!(terminal);
            let through = ok(
                &mut client,
                "surface.call",
                json!({"surface_id": terminal, "method": method}),
            );
            if through == alone {
                break;
            }
            assert!(Instant::now() < deadline, "{through} is not {alone}");
        }
    }
    let actions = ok(
        &mut client,
        "surface.actions",
        json!({"surface_id": terminal}),
    );
    let titles: Vec<&str> = actions["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|action| action["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Clear Scrollback", "Reset Terminal"]);
    for method in ["clear", "reset"] {
        ok(
            &mut client,
            "surface.call",
            json!({"surface_id": terminal, "method": method}),
        );
    }
    let typed = ok(
        &mut client,
        "surface.call",
        json!({"surface_id": terminal, "method": "input",
            "args": {"parts": [{"text": "a"}, {"key": "enter"}]}}),
    );
    assert_eq!(typed["bytes_written"], 2, "{typed}");
}

fn stuck_surface(bench: &Bench, client: &mut Client, deadline: Duration) -> (Stuck, u64, u64) {
    let (workspace, _) = bench.workspace(client);
    let stuck = Stuck {
        deadline,
        ..Stuck::default()
    };
    bench
        .server
        .as_ref()
        .unwrap()
        .worker()
        .register_surface_type(Arc::new(stuck.clone()))
        .unwrap();
    let made = ok(client, "surface.create", json!({"variant": "stuck"}));
    (stuck, workspace, made["surface_id"].as_u64().unwrap())
}

#[test]
fn a_type_that_never_answers_blocks_only_itself() {
    let bench = Bench::open();
    let mut client = bench.client();
    let (stuck, _, surface) = stuck_surface(&bench, &mut client, WAIT * 10);
    let counter = ok(&mut client, "surface.create", json!({"variant": "counter"}))["surface_id"]
        .as_u64()
        .unwrap();
    let wait = json!({"surface_id": surface, "method": "wait"});
    let callers: Vec<_> = (0..40)
        .map(|_| {
            let mut caller = bench.client();
            let wait = wait.clone();
            std::thread::spawn(move || caller.call("surface.call", wait, WAIT * 5))
        })
        .collect();
    let deadline = Instant::now() + WAIT;
    while callers.iter().filter(|caller| caller.is_finished()).count() < 36 {
        assert!(
            Instant::now() < deadline,
            "the calls past the bound are refused"
        );
        std::thread::yield_now();
    }
    ok(&mut client, "surface_type.list", json!({}));
    assert_eq!(count(&mut client, counter, 2), 2);
    stuck.gate.open();
    let answers: Vec<_> = callers
        .into_iter()
        .map(|caller| caller.join().unwrap())
        .collect();
    let done = answers.iter().filter(|answer| answer.is_ok()).count();
    assert_eq!(done, 4, "{answers:?}");
    for refused in answers.iter().filter_map(|answer| answer.as_ref().err()) {
        assert_eq!(refused["data"]["reason"], "busy", "{refused}");
    }
    assert_eq!(ok(&mut client, "surface.call", wait), "done");
}

#[test]
fn an_undone_close_of_a_busy_type_starts_the_surface_once_a_place_is_free() {
    let bench = Bench::open();
    let mut client = bench.client();
    let (stuck, _, surface) = stuck_surface(&bench, &mut client, WAIT * 10);
    let wait = json!({"surface_id": surface, "method": "wait"});
    let callers: Vec<_> = (0..4)
        .map(|_| {
            let mut caller = bench.client();
            let wait = wait.clone();
            std::thread::spawn(move || caller.call("surface.call", wait, WAIT * 5))
        })
        .collect();
    let deadline = Instant::now() + WAIT;
    while stuck.gate.waiting.load(Ordering::Acquire) < 4 {
        assert!(Instant::now() < deadline, "every place is taken");
        std::thread::yield_now();
    }
    let slot = ok(
        &mut client,
        "surface.describe",
        json!({"surface_id": surface}),
    )["surface"]["slot_id"]
        .clone();
    for op in [
        json!({"op": "close_pane", "pane": slot, "undoable_for_secs": 60}),
        json!({"op": "undo_close", "tab": null}),
    ] {
        ok(&mut client, "layout.apply", json!({"op": op}));
    }
    assert_eq!(stuck.gate.waiting.load(Ordering::Acquire), 4);
    stuck.gate.open();
    for caller in callers {
        let _ = caller.join().unwrap();
    }
    let deadline = Instant::now() + WAIT;
    loop {
        match client.call("surface.call", wait.clone(), WAIT) {
            Ok(answer) => break assert_eq!(answer, "done"),
            Err(error) => assert!(Instant::now() < deadline, "it stays dead: {error}"),
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_request_a_surface_does_not_answer_in_time_ends_with_a_timeout() {
    let bench = Bench::open();
    let mut client = bench.client();
    let (stuck, workspace, surface) =
        stuck_surface(&bench, &mut client, Duration::from_millis(200));
    for (method, params) in [
        (
            "surface.call",
            json!({"surface_id": surface, "method": "wait"}),
        ),
        (
            "surface.event",
            json!({"workspace_id": workspace, "surface_id": surface,
                "event": {"type": "paste", "payload": {"text": "abc"}}}),
        ),
    ] {
        let error = refused(&mut client, method, params);
        assert_eq!(error["code"], "timeout", "{method}: {error}");
    }
    stuck.gate.open();
}

#[test]
fn only_the_terminal_type_may_be_a_process() {
    let bench = Bench::open();
    let mut client = bench.client();
    let before = ok(&mut client, "surface_type.list", json!({}));
    struct Program;
    impl SurfaceDriver for Program {
        fn describe(&self) -> SurfaceType {
            SurfaceType {
                name: "program".into(),
                process: true,
                variants: vec![SurfaceVariant {
                    name: "plain".into(),
                    variant: "program.plain".into(),
                    ..SurfaceVariant::default()
                }],
                ..SurfaceType::default()
            }
        }
    }
    let worker = bench.server.as_ref().unwrap().worker();
    let refused = worker
        .register_surface_type(Arc::new(Program))
        .expect_err("a second process type is refused");
    assert!(
        refused.contains("program") && refused.contains("process"),
        "{refused}"
    );
    assert_eq!(ok(&mut client, "surface_type.list", json!({})), before);
}

fn surface_of(view: &Value, surface: u64) -> Option<Value> {
    match view {
        Value::Object(fields)
            if fields.get("id") == Some(&json!(surface)) && fields.contains_key("definition") =>
        {
            Some(view.clone())
        }
        Value::Object(fields) => fields.values().find_map(|field| surface_of(field, surface)),
        Value::Array(items) => items.iter().find_map(|item| surface_of(item, surface)),
        _ => None,
    }
}

#[test]
fn a_saved_document_and_an_unknown_type_come_back_after_a_restart() {
    let mut bench = Bench::open();
    let mut client = bench.client();
    let (_, terminal) = bench.workspace(&mut client);
    let mut made = Vec::new();
    for params in [
        json!({"variant": "document.markdown", "options": {"path": bench.notes()}, "label": "notes"}),
        json!({"variant": "counter.plain", "options": {"from": 3}}),
    ] {
        let mut params = params;
        params["surface_id"] = json!(terminal);
        made.push(
            ok(&mut client, "surface.create", params)["surface_id"]
                .as_u64()
                .unwrap(),
        );
    }
    let [document, counter] = made[..] else {
        panic!("two surfaces were made");
    };
    drop(client);
    bench.start(false);
    let mut client = bench.client();
    let view = ok(&mut client, "layout.view", json!({}));
    let kept = surface_of(&view, document).expect("the document came back");
    assert_eq!(kept["definition"]["surface_type"], "document");
    assert_eq!(kept["definition"]["path"], bench.notes());
    let shown = running(&mut client, document);
    assert_eq!(shown["surface"]["label"], "notes");

    let unknown = ok(
        &mut client,
        "surface.describe",
        json!({"surface_id": counter}),
    );
    assert_eq!(unknown["surface"]["type"], "counter");
    assert_eq!(unknown["surface"]["ui"], json!(["abacus"]));
    assert_eq!(unknown["surface"]["live"], false);
    assert_eq!(unknown["surface"]["availability"]["reason"], "type_missing");
    let error = refused(
        &mut client,
        "surface.call",
        json!({"surface_id": counter, "method": "add", "args": {"by": 1}}),
    );
    assert_eq!(error["code"], "surface_unavailable", "{error}");
    assert_eq!(error["data"]["reason"], "type_missing", "{error}");

    let mut events = bench.client();
    ok(&mut events, "events.follow", json!({}));
    let before = ok(&mut client, "surface_type.list", json!({}))["generation"]
        .as_u64()
        .unwrap();
    let shipped = help(&bench);
    assert!(shipped.contains("document.markdown") && !shipped.contains("counter.plain"));
    bench
        .server
        .as_ref()
        .unwrap()
        .worker()
        .register_surface_type(Arc::new(bench.counter.clone()))
        .unwrap();
    let changed = next(&mut events, |event| {
        event["type"] == "surface_types_changed"
    });
    assert_eq!(
        changed["data"],
        json!({"generation": before + 1, "types": ["counter"]})
    );
    assert_eq!(help(&bench).matches("counter.plain").count(), 2);
    assert_eq!(count(&mut client, counter, 1), 4);
}

fn help(bench: &Bench) -> String {
    ["/api/help", "/llms.txt"]
        .map(|page| {
            let page = paneflow_wire::client::get(&bench.endpoint(), page, WAIT).unwrap();
            String::from_utf8(page.body).unwrap()
        })
        .concat()
}

#[test]
fn a_surface_in_a_floating_window_names_it_when_described_and_when_closed() {
    let bench = Bench::open();
    let mut client = bench.client();
    let mut events = bench.client();
    let (_, terminal) = bench.workspace(&mut client);
    let made = ok(
        &mut client,
        "surface.create",
        json!({"variant": "counter", "surface_id": terminal, "direction": "vertical"}),
    );
    let surface = made["surface_id"].as_u64().unwrap();
    let place = |client: &mut Client| {
        ok(client, "surface.describe", json!({"surface_id": surface}))["surface"].take()
    };
    let tiled = place(&mut client);
    assert!(tiled.get("layer_id").is_none(), "{tiled}");
    ok(
        &mut client,
        "layout.apply",
        json!({"op": {"op": "float_pane", "pane": tiled["slot_id"],
            "bounds": {"x": 0.2, "y": 0.2, "width": 0.5, "height": 0.5}}}),
    );
    let layer = place(&mut client)["layer_id"].as_u64().unwrap();
    ok(&mut events, "events.follow", json!({}));
    close(&mut client, surface);
    let closed = next(&mut events, |event| about(event, "surface.closed", surface));
    assert_eq!(closed["data"]["layer_id"], layer, "{closed}");
}

fn wait_for_init_lua(client: &mut Client) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ok(client, "config.status", json!({}))["loaded_at_ms"].is_u64() {
        assert!(Instant::now() < deadline, "init.lua never loaded");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_lua_action_holds_a_surface_of_any_type() {
    let bench = Bench::open();
    let mut client = bench.client();
    wait_for_init_lua(&mut client);
    let (_, terminal) = bench.workspace(&mut client);
    let counter = ok(
        &mut client,
        "surface.create",
        json!({"variant": "counter", "surface_id": terminal}),
    )["surface_id"]
        .clone();
    let ran = ok(
        &mut client,
        "action.invoke",
        json!({"name": "tally", "args": {"terminal": terminal, "counter": counter}}),
    );
    assert_eq!(
        ran["result"],
        json!({"session": true, "shown": true, "total": 5,
            "missing": "a surface of type counter has no method juggle"}),
        "{ran}"
    );
    let view = ok(&mut client, "layout.view", json!({}));
    assert!(surface_of(&view, counter.as_u64().unwrap()).is_none());
}

#[test]
fn an_older_client_keeps_the_view_and_the_events_it_knew() {
    let bench = Bench::open();
    let mut client = bench.client();
    let (workspace, terminal) = bench.workspace(&mut client);
    let mut older = bench.old_client();
    let mut events = bench.old_client();
    ok(&mut events, "events.follow", json!({}));
    let document = ok(
        &mut client,
        "surface.create",
        json!({"variant": "document.markdown", "options": {"path": bench.notes()}, "surface_id": terminal}),
    )["surface_id"]
        .as_u64()
        .unwrap();
    let created = next(&mut events, |event| {
        about(event, "surface.created", document)
    });
    assert!(
        created["data"].is_null() || created["data"] == json!({}),
        "{created}"
    );
    let view = ok(
        &mut older,
        "workspace.view",
        json!({"workspace_id": workspace}),
    );
    let seen = view["tabs"][0]["panes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pane| &pane["surface"])
        .find(|shown| shown["surface_id"] == document)
        .unwrap();
    assert_eq!(seen["kind"], "markdown", "{seen}");
    for added in ["type", "variant", "ui", "drag", "drop", "live"] {
        assert!(seen.get(added).is_none(), "{added}: {seen}");
    }
    let unknown = refused(&mut older, "surface_type.list", json!({}));
    assert_eq!(unknown["code"], "revision_too_low", "{unknown}");
}
