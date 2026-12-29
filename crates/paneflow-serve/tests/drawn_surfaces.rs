#[path = "drawn_surfaces/roster.rs"]
mod roster;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use paneflow_host::drawn;
use paneflow_host::server::{RemoteAccess, remote_front_door};
use paneflow_serve::Launching;
use paneflow_serve::surface_types::{Outage, Restored, SurfaceDriver};
use paneflow_wire::Duplex;
use paneflow_wire::link::{Link, LinkEvent, LinkHello};
use paneflow_wire::transport::TcpLink;
use serde_json::{Value, json};

use crate::support;
use roster::{Gates, Roster};

const WAIT: Duration = Duration::from_secs(60);
const ASKED_AT_ONCE: u64 = 32;

struct Bench {
    home: tempfile::TempDir,
    server: Option<support::Server>,
    roster: Roster,
    other: Roster,
}

struct Shown {
    workspace: u64,
    terminal: u64,
    surface: u64,
    session: String,
}

impl Bench {
    fn open() -> Self {
        let home = tempfile::tempdir().unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        std::fs::write(
            home.path().join("paneflow.json"),
            json!({"default_shell": shell, "shell_integration": false}).to_string(),
        )
        .unwrap();
        let mut bench = Self {
            home,
            server: None,
            roster: Roster::named("roster"),
            other: Roster::named("other"),
        };
        bench.start();
        bench
    }

    fn start(&mut self) {
        self.server = None;
        let surface_types: Vec<Arc<dyn SurfaceDriver>> =
            vec![Arc::new(self.roster.clone()), Arc::new(self.other.clone())];
        self.server = Some(
            support::open_with(
                self.home.path(),
                Launching {
                    surface_types,
                    ..Launching::default()
                },
            )
            .unwrap(),
        );
    }

    fn withdraw(&self) {
        let outage = Outage {
            reason: "crashed".into(),
            message: "The roster crashed.".into(),
            retry_at: None,
        };
        self.server
            .as_ref()
            .unwrap()
            .worker()
            .withdraw_surface_type("roster", outage)
            .unwrap();
    }

    fn remove(&self) {
        self.server
            .as_ref()
            .unwrap()
            .worker()
            .remove_surface_type("roster")
            .unwrap();
    }

    fn offer_again(&self) {
        self.server
            .as_ref()
            .unwrap()
            .worker()
            .register_surface_type(Arc::new(self.roster.clone()))
            .unwrap();
    }

    fn client(&self) -> (Link, Receiver<LinkEvent>) {
        Link::open_with_channel(
            paneflow_home::host_endpoint_path(self.home.path()).as_path(),
            LinkHello::new("app", "drawn-surfaces", "0"),
        )
        .unwrap()
    }

    fn attached(&self, shown: &Shown) -> Link {
        let (link, _) = self.client();
        call(
            &link,
            "workspace.attach",
            json!({"workspace_id": shown.workspace}),
        );
        link
    }

    fn show(&self, link: &Link, variant: &str) -> Shown {
        call(
            link,
            "workspace.create",
            json!({"name": "w", "cwd": self.home.path()}),
        );
        let state = layout(link);
        let made = state["workspaces"].as_array().unwrap().last().unwrap();
        let workspace = made["id"].as_u64().unwrap();
        let terminal = made["tabs"][0]["root"]["surface"]["id"].as_u64().unwrap();
        let surface = create(link, terminal, variant);
        Shown {
            workspace,
            terminal,
            surface,
            session: session_of(link, surface),
        }
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        for Gates { start, draw, stop } in [&self.roster.gates, &self.other.gates] {
            start.open();
            draw.open();
            stop.open();
        }
    }
}

fn call(link: &Link, method: &str, params: Value) -> Value {
    link.call(method, params, WAIT)
        .unwrap_or_else(|error| panic!("{method}: {error}"))
}

fn layout(link: &Link) -> Value {
    call(link, "layout.view", json!({}))["view"]["state"].take()
}

fn create(link: &Link, beside: u64, variant: &str) -> u64 {
    call(
        link,
        "surface.create",
        json!({"variant": variant, "surface_id": beside, "direction": "vertical"}),
    )["surface_id"]
        .as_u64()
        .unwrap()
}

fn session_of(link: &Link, surface: u64) -> String {
    until("the surface has a session", || {
        call(link, "surface.describe", json!({"surface_id": surface}))["surface"]["session"]
            .as_str()
            .map(str::to_string)
    })
}

fn until<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(found) = found() {
            return found;
        }
        assert!(Instant::now() < deadline, "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn text(link: &Link, session: &str) -> String {
    link.call("surface.read", json!({"session": session}), WAIT)
        .ok()
        .and_then(|read| read["text"].as_str().map(str::to_string))
        .unwrap_or_default()
}

fn shows(link: &Link, session: &str, wanted: &str) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        let shown = text(link, session);
        if shown.contains(wanted) {
            return shown;
        }
        assert!(Instant::now() < deadline, "no {wanted:?} in {shown:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn press(link: &Link, session: &str, keystroke: &str) {
    let sent = call(
        link,
        "surface.send_keystroke",
        json!({"session": session, "keystroke": keystroke}),
    );
    assert_eq!(sent["sent"], true, "{keystroke}: {sent}");
}

fn look(background: [u8; 3]) -> Value {
    json!({"foreground": [250, 200, 10], "background": background, "cursor": [1, 2, 3],
        "palette": vec![[0, 0, 0]; 256], "dark": true})
}

fn color(link: &Link, session: &str, background: [u8; 3]) {
    call(
        link,
        "session.appearance",
        json!({"session": session, "appearance": look(background)}),
    );
}

fn own(link: &Link, session: &str, mode: &str, cols: u16, rows: u16) -> Value {
    call(
        link,
        "surface.own",
        json!({"session": session, "mode": mode,
            "preferred_size": {"cols": cols, "rows": rows, "cell": {"width": 10, "height": 20}}}),
    )["owner"]
        .take()
}

fn close(link: &Link, surface: u64) {
    let slot =
        call(link, "surface.describe", json!({"surface_id": surface}))["surface"]["slot_id"].take();
    let op = json!({"op": "close_pane", "pane": slot, "undoable_for_secs": 60});
    call(link, "layout.apply", json!({"op": op}));
}

fn restart(link: &Link, session: &str) {
    let row = call(link, "session.inspect", json!({"session": session}));
    call(
        link,
        "session.restart",
        json!({"session": session, "expected_generation": row["generation"]}),
    );
}

fn echoes(link: &Link, session: &str, marker: &str) {
    call(
        link,
        "surface.send_text",
        json!({"session": session, "text": format!("echo {marker}"), "submit": true}),
    );
    shows(link, session, marker);
}

#[test]
fn a_drawn_surface_answers_keys_the_mouse_and_its_methods_for_every_client() {
    let bench = Bench::open();
    let (first, events) = bench.client();
    let shown = bench.show(&first, "roster");
    let second = bench.attached(&shown);
    let session = &shown.session;
    let row = call(&first, "session.inspect", json!({"session": session}));
    let generation = row["generation"].clone();
    shows(&second, session, "> Ada");

    press(&first, session, "down");
    shows(&second, session, "> Grace");
    press(&second, session, "x");
    shows(&first, session, "said x");

    let send = |link: &Link, kind: &str, payload: Value| {
        let params = json!({"workspace_id": shown.workspace, "surface_id": shown.surface,
            "attachment": {"session": session, "generation": generation},
            "event": {"type": kind, "payload": payload}});
        assert_eq!(call(link, "surface.event", params)["sent"], true);
    };
    call(
        &first,
        "workspace.attach",
        json!({"workspace_id": shown.workspace}),
    );
    own(&first, session, "take", 60, 12);
    shows(&second, session, "60x12");
    for action in ["press", "release"] {
        send(
            &first,
            "mouse",
            json!({"action": action, "button": "left", "x_px": 15, "y_px": 90, "mods": ""}),
        );
    }
    shows(&second, session, "> Linus");
    for (action, held) in [("press", json!(["left"])), ("release", json!([]))] {
        let selecting = json!({"action": action, "button": "left", "buttons": held,
            "click_count": 2, "x_px": 25, "y_px": 90, "mods": "shift"});
        let params = json!({"workspace_id": shown.workspace, "surface_id": shown.surface,
            "event": {"type": "mouse", "payload": selecting}});
        assert_eq!(call(&first, "surface.event", params)["sent"], false);
    }
    let copied = until("the selection of a drawn word", || {
        match events.recv_timeout(WAIT).unwrap() {
            LinkEvent::Event { payload, .. } if payload["type"] == "terminal.selection_copied" => {
                Some(payload["payload"].clone())
            }
            _ => None,
        }
    });
    assert_eq!(copied, json!({"text": "Linus", "bytes": 5}));
    send(
        &first,
        "wheel",
        json!({"delta_x": 0, "delta_y": 1, "unit": "lines", "x_px": 15, "y_px": 90, "mods": ""}),
    );
    shows(&second, session, "> Grace");
    send(&second, "paste", json!({"text": "two\nlines"}));
    shows(&first, session, "said two");

    let added = call(
        &second,
        "surface.call",
        json!({"surface_id": shown.surface, "method": "add", "args": {"name": "हिन्दी"}}),
    );
    assert_eq!(added, 4);
    shows(&first, session, "हिन्दी");
    let described = call(
        &first,
        "surface.describe",
        json!({"surface_id": shown.surface}),
    );
    assert_eq!(described["surface"]["type"], "roster", "{described}");

    press(&first, session, "q");
    until("the surface closes once its drawing ends", || {
        first
            .call(
                "surface.describe",
                json!({"surface_id": shown.surface}),
                WAIT,
            )
            .err()
    });
}

#[test]
fn a_drawn_surface_is_read_and_cleared_like_a_terminal_and_draws_itself_again() {
    let bench = Bench::open();
    let (client, _events) = bench.client();
    let shown = bench.show(&client, "roster");
    let session = &shown.session;
    shows(&client, session, "> Ada");
    call(
        &client,
        "workspace.attach",
        json!({"workspace_id": shown.workspace}),
    );
    own(&client, session, "take", 60, 12);
    shows(&client, session, "60x12");

    let told = |method: &str| call(&client, method, json!({"session": session}));
    assert_eq!(
        told("terminal.input_mode"),
        json!({"echo": false, "canonical": false, "signals": false})
    );
    assert!(told("terminal.process")["child"].is_null());
    assert_eq!(told("terminal.title")["title"], "Roster of 3");
    let size = told("terminal.size");
    assert_eq!((&size["cols"], &size["rows"]), (&json!(60), &json!(12)));
    assert!(told("terminal.modes")["modes"].is_array());
    let read = call(
        &client,
        "terminal.format",
        json!({"session": session, "format": "text"}),
    );
    assert!(read.to_string().contains("> Ada"), "{read}");

    press(&client, session, "down");
    shows(&client, session, "> Grace");
    for (method, typed) in [("session.reset", "x"), ("session.clear_history", "y")] {
        told(method);
        press(&client, session, typed);
        shows(&client, session, &format!("said {typed}"));
        shows(&client, session, "> Grace");
    }
}

#[test]
fn a_grouped_send_reaches_a_drawn_surface_whole_and_starts_a_stopped_one_again() {
    let bench = Bench::open();
    let (client, _events) = bench.client();
    let shown = bench.show(&client, "roster");
    let session = &shown.session;
    shows(&client, session, "> Ada");
    let send = |parts: Value| {
        client.call(
            "terminal.input",
            json!({"workspace_id": shown.workspace, "surface_id": shown.surface, "parts": parts}),
            WAIT,
        )
    };
    send(json!([{"key": "down"}, {"paste": "two\nlines"}, {"key": "down"}])).unwrap();
    shows(&client, session, "> Linus");
    shows(&client, session, "said two");
    let refused = send(json!([{"key": "up"}, {"key": "nothing"}])).unwrap_err();
    assert!(refused.to_string().contains("parts[1]"), "{refused}");
    send(json!([{"text": "z"}])).unwrap();
    let after = shows(&client, session, "said z");
    assert!(after.contains("> Linus"), "{after}");

    send(json!([{"text": "!"}])).unwrap();
    shows(&client, session, "Press a key to start again.");
    send(json!([{"key": "down"}, {"text": "k"}])).unwrap();
    let again = shows(&client, session, "said k");
    assert!(again.contains("> Grace"), "{again}");
}

#[test]
fn the_owner_gives_its_size_and_its_colors_and_a_new_client_reads_the_same_screen() {
    let bench = Bench::open();
    let (script, _events) = bench.client();
    let shown = bench.show(&script, "roster");
    let session = &shown.session;
    shows(&script, session, "on none");

    let first = bench.attached(&shown);
    assert_eq!(own(&first, session, "take", 70, 15), first.client_id());
    color(&first, session, [16, 32, 48]);
    shows(&script, session, "70x15 on #102030");

    let second = bench.attached(&shown);
    assert_eq!(own(&second, session, "request", 90, 20), first.client_id());
    color(&second, session, [170, 187, 204]);
    press(&second, session, "z");
    let kept = shows(&second, session, "said z");
    assert!(kept.contains("70x15 on #102030"), "{kept}");

    first.close();
    shows(&second, session, "90x20 on #aabbcc");

    call(&second, "session.stop", json!({"session": session}));
    restart(&second, session);
    let after = shows(&second, session, "said nothing");
    assert!(after.contains("90x20 on #aabbcc"), "{after}");

    let late = bench.attached(&shown);
    assert_eq!(text(&late, session), text(&second, session));
}

#[test]
fn a_drawing_that_fails_or_falls_over_says_so_and_a_key_starts_it_again() {
    let bench = Bench::open();
    let (link, _events) = bench.client();
    let shown = bench.show(&link, "roster");
    let session = &shown.session;
    shows(&link, session, "> Ada");
    press(&link, session, "!");
    let failed = shows(&link, session, "Press a key to start again.");
    assert!(failed.contains("are gone"), "{failed}");
    press(&link, session, "x");
    shows(&link, session, "> Ada");
    press(&link, session, "ctrl-p");
    let failed = shows(&link, session, "Press a key to start again.");
    assert!(failed.contains("the roster fell over"), "{failed}");
    press(&link, session, "x");
    shows(&link, session, "> Ada");
}

#[test]
fn a_drawing_that_failed_is_shown_again_once_its_type_is_replaced() {
    let bench = Bench::open();
    let (link, _events) = bench.client();
    let shown = bench.show(&link, "roster");
    let session = &shown.session;
    for failing_key in ["!", "ctrl-p"] {
        shows(&link, session, "> Ada");
        press(&link, session, failing_key);
        shows(&link, session, "Press a key to start again.");
        bench.withdraw();
        shows(&link, session, "The roster crashed.");
        bench.offer_again();
    }
    shows(&link, session, "> Ada");
}

#[test]
fn a_stuck_drawing_holds_nothing_else_and_draws_the_last_size_and_colors_once_free() {
    let bench = Bench::open();
    let (link, _events) = bench.client();
    let shown = bench.show(&link, "roster");
    let other = create(&link, shown.terminal, "other");
    let other = session_of(&link, other);
    let shell = session_of(&link, shown.terminal);
    let session = &shown.session;
    call(
        &link,
        "workspace.attach",
        json!({"workspace_id": shown.workspace}),
    );
    own(&link, session, "take", 60, 10);
    shows(&link, session, "60x10");

    let gate = &bench.roster.gates.draw;
    gate.shut();
    press(&link, session, "a");
    until("the drawing is stuck", || (gate.holds() > 0).then_some(()));
    shows(&link, session, "roster is not responding.");
    let row = call(&link, "session.inspect", json!({"session": session}));
    let sent = call(
        &link,
        "surface.event",
        json!({"workspace_id": shown.workspace, "surface_id": shown.surface,
            "attachment": {"session": session, "generation": row["generation"]},
            "event": {"type": "paste", "payload": {"text": "waits"}}}),
    );
    assert_eq!(sent["sent"], true);
    echoes(&link, &shell, "marker_shell");
    press(&link, &other, "down");
    shows(&link, &other, "> Grace");

    let filler = "f".repeat(16 * 1024);
    let full = until("the queue of the stuck drawing is full", || {
        link.call(
            "surface.send_text",
            json!({"session": session, "text": filler}),
            WAIT,
        )
        .err()
    });
    assert!(full.to_string().contains("not reading its input"), "{full}");
    for step in 1..=40_u8 {
        color(&link, session, [step, 0, 0]);
        call(
            &link,
            "terminal.resize",
            json!({"session": session, "cols": 60 + u16::from(step), "rows": 11}),
        );
    }
    gate.open();
    shows(&link, session, "100x11 on #280000");
}

#[test]
fn closing_a_stuck_drawing_answers_at_once_and_its_thread_is_counted_until_it_ends() {
    let bench = Bench::open();
    let (link, _events) = bench.client();
    let shown = bench.show(&link, "roster");
    let shell = session_of(&link, shown.terminal);
    shows(&link, &shown.session, "> Ada");
    let gate = &bench.roster.gates.draw;
    gate.shut();
    press(&link, &shown.session, "a");
    until("the drawing is stuck", || (gate.holds() > 0).then_some(()));
    call(
        &link,
        "layout.apply",
        json!({"op": {"op": "close_surface", "surface": shown.surface}}),
    );
    assert!(!layout(&link).to_string().contains(&shown.session));
    assert_eq!(gate.holds(), 1);
    echoes(&link, &shell, "marker_after");
    until("the thread left behind is counted", || {
        (drawn::threads_left_behind() == 1).then_some(())
    });
    gate.open();
    until("the thread ends", || {
        (drawn::threads_left_behind() == 0).then_some(())
    });
}

#[test]
fn a_type_stuck_at_its_start_or_its_stop_delays_neither_the_server_nor_the_others() {
    let mut bench = Bench::open();
    let (link, _events) = bench.client();
    let shown = bench.show(&link, "roster");
    let other = create(&link, shown.terminal, "other");
    let sessions = [shown.session.clone(), session_of(&link, other)];
    for session in &sessions {
        shows(&link, session, "> Ada");
    }
    let Gates { start, stop, .. } = bench.roster.gates.clone();
    stop.shut();
    start.shut();
    link.close();
    bench.start();
    assert_eq!(stop.holds(), 1);

    let (link, _events) = bench.client();
    restart(&link, &sessions[1]);
    shows(&link, &sessions[1], "> Ada");
    restart(&link, &sessions[0]);
    until("the start is stuck", || (start.holds() > 0).then_some(()));
    press(&link, &sessions[1], "down");
    shows(&link, &sessions[1], "> Grace");
    let one_more = create(&link, shown.terminal, "other");
    shows(&link, &session_of(&link, one_more), "> Ada");
    start.open();
    shows(&link, &sessions[0], "> Ada");
    stop.open();
}

#[test]
fn undoing_the_close_of_a_busy_type_brings_the_surface_back_alive_once_a_place_is_free() {
    let bench = Bench::open();
    let (link, _events) = bench.client();
    let shown = bench.show(&link, "roster");
    shows(&link, &shown.session, "> Ada");
    let start = &bench.roster.gates.start;
    start.shut();
    let blocked: Vec<_> = (0..4)
        .map(|_| {
            let (link, _) = bench.client();
            let beside = shown.terminal;
            std::thread::spawn(move || {
                link.call(
                    "surface.create",
                    json!({"variant": "roster", "surface_id": beside, "direction": "vertical"}),
                    WAIT,
                )
            })
        })
        .collect();
    until("every place is taken", || {
        (start.holds() == 4).then_some(())
    });
    close(&link, shown.surface);
    call(
        &link,
        "layout.apply",
        json!({"op": {"op": "undo_close", "tab": null}}),
    );
    start.open();
    let back = session_of(&link, shown.surface);
    shows(&link, &back, "> Ada");
    press(&link, &back, "down");
    shows(&link, &back, "> Grace");
    for blocked in blocked {
        blocked.join().unwrap().unwrap();
    }
}

fn hear(events: &Receiver<LinkEvent>, session: &str, told: &mut Vec<Value>) {
    let deadline = Instant::now() + WAIT;
    while let Ok(event) = events.recv_timeout(Duration::from_secs(2)) {
        assert!(Instant::now() < deadline, "the events never settle");
        if let LinkEvent::Event {
            event_type,
            payload,
        } = event
            && event_type == "surface_event"
            && payload["session"] == session
        {
            told.push(payload);
        }
    }
}

#[test]
fn what_a_drawing_announces_is_told_once_to_each_client_and_taken_once() {
    let bench = Bench::open();
    let (first, first_events) = bench.client();
    let shown = bench.show(&first, "roster");
    let (second, second_events) = bench.client();
    for link in [&first, &second] {
        call(link, "workspace.attach_all", json!({"event_scope": "all"}));
    }
    let session = &shown.session;
    shows(&first, session, "> Ada");
    press(&first, session, "*");
    shows(&second, session, "said the news");

    let (mut to_first, mut to_second) = (Vec::new(), Vec::new());
    until("the first client hears the bell", || {
        press(&first, session, "&");
        hear(&first_events, session, &mut to_first);
        to_first
            .iter()
            .any(|event| event["type"] == "terminal.bell")
            .then_some(())
    });
    hear(&second_events, session, &mut to_second);
    let of_kind = |told: &[Value], kind: &str| {
        told.iter()
            .filter(|event| event["type"] == kind)
            .cloned()
            .collect::<Vec<_>>()
    };
    for kind in [
        "terminal.clipboard_written",
        "terminal.desktop_notification",
        "terminal.progress_report",
        "terminal.bell",
    ] {
        let told = of_kind(&to_first, kind);
        assert_eq!(told.len(), 1, "{kind}: {to_first:#?}");
        assert_eq!(told[0]["surface_id"], shown.surface, "{told:?}");
        assert_eq!(told, of_kind(&to_second, kind));
    }

    let take = |link: &Link| {
        call(
            link,
            "surface.announcements",
            json!({"session": session, "take": true}),
        )
    };
    let taken = take(&first);
    assert_eq!(taken["copy"]["text"], "Ada", "{taken}");
    assert_eq!(taken["notifications"][0]["body"], "Ada is here", "{taken}");
    assert_eq!(taken["progress"]["progress"], 40, "{taken}");
    let left = take(&second);
    assert_eq!(left["notifications"], json!([]), "{left}");
}

fn availability(link: &Link, surface: u64) -> Value {
    call(link, "surface.describe", json!({"surface_id": surface}))["surface"]["availability"].take()
}

fn in_the_view(link: &Link, shown: &Shown) -> Value {
    fn find(value: &Value, surface: u64) -> Option<&Value> {
        match value {
            Value::Object(fields) if fields.get("surface_id") == Some(&json!(surface)) => {
                fields.contains_key("variant").then_some(value)
            }
            Value::Object(fields) => fields.values().find_map(|field| find(field, surface)),
            Value::Array(items) => items.iter().find_map(|item| find(item, surface)),
            _ => None,
        }
    }
    let view = call(
        link,
        "workspace.view",
        json!({"workspace_id": shown.workspace}),
    );
    find(&view, shown.surface)
        .unwrap_or_else(|| panic!("no surface in {view}"))
        .clone()
}

#[test]
fn a_type_that_goes_away_says_why_in_the_panel_and_draws_again_in_the_same_session() {
    let bench = Bench::open();
    let (link, _events) = bench.client();
    let shown = bench.show(&link, "roster");
    let session = &shown.session;
    shows(&link, session, "> Ada");
    bench.withdraw();
    let told = shows(&link, session, "The roster crashed.");
    assert!(!told.contains("Ada"), "{told}");
    assert_eq!(availability(&link, shown.surface)["reason"], "crashed");
    let viewed = in_the_view(&link, &shown);
    assert_eq!(viewed["availability"]["reason"], "crashed", "{viewed}");
    bench.remove();
    shows(&link, session, "Nothing on this server offers");
    let viewed = in_the_view(&link, &shown);
    assert_eq!(viewed["availability"]["reason"], "type_missing", "{viewed}");
    bench.offer_again();
    shows(&link, session, "> Ada");
    let viewed = in_the_view(&link, &shown);
    assert_eq!(viewed["availability"], Value::Null, "{viewed}");
    press(&link, session, "down");
    shows(&link, session, "> Grace");
    assert_eq!(session_of(&link, shown.surface), *session);
    assert_eq!(availability(&link, shown.surface), Value::Null);
}

#[test]
fn a_drawing_that_ends_by_itself_while_its_type_goes_away_draws_again_in_the_same_session() {
    let bench = Bench::open();
    let (link, _events) = bench.client();
    let shown = bench.show(&link, "roster");
    let session = &shown.session;
    shows(&link, session, "> Ada");
    bench.roster.ends_early.store(true, Ordering::Release);
    bench.withdraw();
    shows(&link, session, "The roster crashed.");
    bench.roster.ends_early.store(false, Ordering::Release);
    bench.offer_again();
    shows(&link, session, "> Ada");
    press(&link, session, "down");
    shows(&link, session, "> Grace");
    assert_eq!(session_of(&link, shown.surface), *session);
}

#[test]
fn a_surface_whose_last_drawing_is_stuck_starts_again_only_once_it_ends_and_says_so() {
    let mut bench = Bench::open();
    let (link, _events) = bench.client();
    let shown = bench.show(&link, "roster");
    let session = &shown.session;
    let shell = session_of(&link, shown.terminal);
    shows(&link, session, "> Ada");
    let gate = &bench.roster.gates.draw;
    gate.shut();
    press(&link, session, "a");
    until("the drawing is stuck", || (gate.holds() > 0).then_some(()));
    bench.withdraw();
    shows(&link, session, "The roster crashed.");
    bench.roster.deadline = Duration::from_millis(500);
    bench.offer_again();
    until("the surface says what it waits for", || {
        (availability(&link, shown.surface)["reason"] == "still_ending").then_some(())
    });
    shows(&link, session, "has not ended");
    assert_eq!(bench.roster.starts.load(Ordering::Acquire), 1);
    echoes(&link, &shell, "marker_free");
    gate.open();
    shows(&link, session, "said nothing");
    press(&link, session, "down");
    shows(&link, session, "> Grace");
    assert_eq!(bench.roster.starts.load(Ordering::Acquire), 2);
}

#[test]
fn a_start_that_fails_says_why_in_the_panel_and_a_key_tries_it_again() {
    let bench = Bench::open();
    let (link, _events) = bench.client();
    let shown = bench.show(&link, "roster");
    let session = &shown.session;
    shows(&link, session, "> Ada");
    bench.roster.refuses.store(true, Ordering::Release);
    bench.withdraw();
    bench.offer_again();
    let next_try = until("the server gives the time of its next try", || {
        let seen = availability(&link, shown.surface);
        seen["retry_at"].as_str().map(str::to_string)
    });
    shows(&link, session, "tried again in a moment");
    press(&link, session, "x");
    until("the second try", || {
        (bench.roster.starts.load(Ordering::Acquire) == 3).then_some(())
    });
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now = paneflow_api::time::rfc3339(now.as_secs());
    assert!(now >= next_try, "tried at {now}, not at {next_try}");
    until("the server stops trying alone", || {
        let seen = availability(&link, shown.surface);
        (seen["reason"] == "restore_failed" && seen["retry_at"].is_null()).then_some(())
    });
    let failed = shows(&link, session, "Press a key to start again.");
    assert!(failed.contains("the names cannot be read"), "{failed}");
    bench.roster.refuses.store(false, Ordering::Release);
    press(&link, session, "x");
    shows(&link, session, "said x");
}

#[test]
fn a_surface_that_is_starting_keeps_no_other_request_of_the_connection_waiting() {
    let bench = Bench::open();
    let (link, _events) = bench.client();
    let shown = bench.show(&link, "roster");
    let session = &shown.session;
    shows(&link, session, "> Ada");
    let start = &bench.roster.gates.start;
    start.shut();
    bench.withdraw();
    bench.offer_again();
    until("the start is stuck", || (start.holds() > 0).then_some(()));
    let row = call(&link, "session.inspect", json!({"session": session}));
    let before = link.requests_sent();
    let asked: Vec<_> = (0..ASKED_AT_ONCE)
        .map(|_| {
            let (link, surface) = (link.clone(), shown.surface);
            std::thread::spawn(move || {
                link.call("surface.actions", json!({"surface_id": surface}), WAIT)
            })
        })
        .collect();
    until("the requests for its actions leave", || {
        (link.requests_sent() >= before + ASKED_AT_ONCE).then_some(())
    });
    layout(&link);
    let sent = call(
        &link,
        "surface.event",
        json!({"workspace_id": shown.workspace, "surface_id": shown.surface,
            "attachment": {"session": session, "generation": row["generation"]},
            "event": {"type": "paste", "payload": {"text": "z"}}}),
    );
    assert_eq!(sent["sent"], true);
    assert!(asked.iter().all(|asked| !asked.is_finished()));
    start.open();
    for asked in asked {
        if let Err(refused) = asked.join().unwrap() {
            assert_eq!(refused.reason(), Some("busy"), "{refused:?}");
        }
    }
    shows(&link, session, "said z");
}

fn reachable_unless(far: &Bench, offline: &Arc<AtomicBool>) -> std::net::SocketAddr {
    let door = remote_front_door(
        Arc::clone(far.server.as_ref().unwrap().worker().core.host()),
        Arc::default(),
        RemoteAccess::authenticated("near".into()),
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let offline = Arc::clone(offline);
    std::thread::spawn(move || {
        for connection in listener.incoming().flatten() {
            if offline.load(Ordering::Acquire) {
                continue;
            }
            let door = door.clone();
            std::thread::spawn(move || {
                door.serve(Duplex::remote(TcpLink::new(connection).unwrap()))
            });
        }
    });
    address
}

#[test]
fn a_restore_that_waits_for_another_host_does_not_hold_the_end_of_the_start() {
    let (mut near, far) = (Bench::open(), Bench::open());
    let offline = Arc::default();
    let address = reachable_unless(&far, &offline);
    let (link, _events) = near.client();
    let shown = near.show(&link, "other");
    let host = call(
        &link,
        "hosts.put",
        json!({"host": {"label": "lab", "endpoints": [format!("ws://{address}")]}}),
    );
    let made = call(
        &link,
        "surface.create",
        json!({"variant": "roster", "host": host["host"]["id"], "surface_id": shown.terminal}),
    );
    let (surface, session) = (&made["surface_id"], made["session"].as_str().unwrap());
    shows(&link, session, "> Ada");
    link.close();

    offline.store(true, Ordering::Release);
    near.start();
    let (over, heard) = std::sync::mpsc::channel();
    near.server
        .as_ref()
        .unwrap()
        .worker()
        .restore_sessions(Restored::Everything, move || {
            let _ = over.send(());
        });
    heard.recv_timeout(WAIT).unwrap();
    let (link, _events) = near.client();
    let described = call(&link, "surface.describe", json!({"surface_id": surface}));
    let shown = &described["surface"]["availability"];
    assert!(shown["retry_at"].is_string(), "{described}");
    offline.store(false, Ordering::Release);
    let deadline = Instant::now() + WAIT;
    while
        !call(&link, "surface.describe", json!({"surface_id": surface}))["surface"]["availability"]
            .is_null()
    {
        assert!(Instant::now() < deadline, "the surface never came back");
        std::thread::sleep(Duration::from_millis(50));
    }
    shows(&link, session, "> Ada");
}

#[test]
fn a_refused_or_misdirected_drawn_surface_starts_nothing_on_another_host() {
    let (near, far) = (Bench::open(), Bench::open());
    let address = reachable_unless(&far, &Arc::default());
    let (link, _events) = near.client();
    let shown = near.show(&link, "other");
    let host = call(
        &link,
        "hosts.put",
        json!({"host": {"label": "lab", "endpoints": [format!("ws://{address}")]}}),
    )["host"]["id"]
        .clone();
    let before = layout(&link);
    let there = far.client().0;
    let refuses = |host: &Value, variant: &str, options: Value, beside: u64, code: &str| {
        let refused = link
            .call(
                "surface.create",
                json!({"variant": variant, "host": host, "options": options,
                    "surface_id": beside}),
                WAIT,
            )
            .unwrap_err();
        assert_eq!(refused.code, code, "{variant}: {refused}");
        assert_eq!(layout(&link), before, "{variant}");
        assert_eq!(far.roster.starts.load(Ordering::Acquire), 0, "{variant}");
        assert_eq!(near.roster.starts.load(Ordering::Acquire), 0, "{variant}");
        let sessions = call(&there, "session.list", json!({}));
        assert_eq!(sessions["sessions"], json!([]), "{variant}");
    };
    let terminal = shown.terminal;
    refuses(&host, "roster.missing", json!({}), terminal, "not_found");
    refuses(&host, "roster", json!({"cube": 1}), terminal, "bad_request");
    refuses(&host, "roster.plain", json!({}), u64::MAX, "bad_request");
    refuses(
        &json!("host:none"),
        "roster",
        json!({}),
        terminal,
        "not_found",
    );
    far.remove();
    for variant in ["roster", "roster.plain"] {
        refuses(&host, variant, json!({}), terminal, "not_found");
    }
    far.offer_again();

    let here = create(&link, terminal, "roster");
    shows(&link, &session_of(&link, here), "> Ada");
    assert_eq!(near.roster.starts.load(Ordering::Acquire), 1);
    assert_eq!(far.roster.starts.load(Ordering::Acquire), 0);
    for (variant, starts) in [("roster", 1), ("roster.plain", 2)] {
        let made = call(
            &link,
            "surface.create",
            json!({"variant": variant, "host": host, "surface_id": terminal}),
        );
        assert_eq!(made["host"], host, "{made}");
        shows(&link, made["session"].as_str().unwrap(), "> Ada");
        assert_eq!(far.roster.starts.load(Ordering::Acquire), starts);
    }
    assert_eq!(near.roster.starts.load(Ordering::Acquire), 1);
}

#[test]
fn a_drawn_surface_starts_again_by_itself_with_its_size_and_colors() {
    let mut bench = Bench::open();
    let (link, _events) = bench.client();
    let shown = bench.show(&link, "roster");
    let shell = session_of(&link, shown.terminal);
    let session = &shown.session;
    call(
        &link,
        "workspace.attach",
        json!({"workspace_id": shown.workspace}),
    );
    own(&link, session, "take", 70, 15);
    color(&link, session, [16, 32, 48]);
    shows(&link, session, "70x15 on #102030");
    link.close();

    bench.start();
    bench
        .server
        .as_ref()
        .unwrap()
        .worker()
        .restore_sessions(Restored::DrawnByTheServer, || ());
    let (link, _events) = bench.client();
    shows(&link, session, "70x15 on #102030");
    let row = call(&link, "session.inspect", json!({"session": shell}));
    assert_eq!(row["live"], false, "{row}");
}
