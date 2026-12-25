#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::time::{Duration, Instant};

use paneflow_wire::link::{Link, LinkEvent, LinkHello};
use serde_json::{Value, json};

use crate::announcements::{Client, Terminal, start};

const COPIED: &str = "terminal.selection_copied";
const CLICKED: &str = "terminal.url_clicked";
const CELL: (u32, u32) = (10, 20);
const NARROW: (u32, u32) = (40, 12);
const WIDE: (u32, u32) = (200, 50);
const PLAIN: &str = concat!(
    "alpha beta delta\r\n",
    "abcdef\r\n",
    "ghijkl\r\n",
    "mnopqr\r\n",
    "01234567890123456789012345678901234567890123456789\r\n",
    "\x1b]8;;https://example.com/a?b=1\x1b\\open here\x1b]8;;\x1b\\\r\n",
    "see https://paneflow.dev/docs. now\r\n",
);

type Cell = (u32, u32);

fn send(client: &mut Client, terminal: &Terminal, kind: &str, payload: Value) -> Value {
    client.call(
        "surface.event",
        json!({
            "workspace_id": terminal.workspace,
            "surface_id": terminal.surface,
            "event": {"type": kind, "payload": payload},
        }),
    )
}

fn mouse(client: &mut Client, terminal: &Terminal, action: &str, at: (u32, u32), mods: &str) {
    let held = if action == "release" {
        json!([])
    } else {
        json!(["left"])
    };
    let button = if action == "motion" { "none" } else { "left" };
    let payload = json!({
        "action": action, "button": button, "buttons": held, "mods": mods,
        "x_px": at.0, "y_px": at.1,
    });
    send(client, terminal, "mouse", payload);
}

fn drag(client: &mut Client, terminal: &Terminal, (from, to): (Cell, Cell), mods: &str) {
    let at = |cell: Cell, x: u32| (cell.0 * CELL.0 + x, (cell.1 + 1) * CELL.1 + 10);
    mouse(client, terminal, "press", at(from, 1), mods);
    mouse(client, terminal, "motion", at(to, 9), mods);
    mouse(client, terminal, "release", at(to, 9), mods);
}

fn click(client: &mut Client, terminal: &Terminal, cell: Cell, count: u32) {
    let (x, y) = (cell.0 * CELL.0 + 5, (cell.1 + 1) * CELL.1 + 10);
    let payload = json!({
        "action": "press", "button": "left", "buttons": ["left"], "mods": "",
        "click_count": count, "x_px": x, "y_px": y,
    });
    send(client, terminal, "mouse", payload);
    mouse(client, terminal, "release", (x, y), "");
}

fn copied(client: &mut Client) -> String {
    let payload = client.next(COPIED)["payload"].clone();
    let text = payload["text"].as_str().unwrap_or_else(|| {
        panic!("a short selection carries its text: {payload}");
    });
    assert_eq!(payload["bytes"], text.len(), "{payload}");
    assert!(payload["id"].is_null(), "{payload}");
    text.to_owned()
}

fn showing(client: &mut Client, work: &Path, size: (u32, u32), screen: &str) -> Terminal {
    let file = work.join("screen.txt");
    std::fs::write(&file, format!("\x1b[2J\x1b[H\r\n{screen}")).unwrap();
    let command = format!(
        "{} replay {}",
        env!("CARGO_BIN_EXE_paneflow-session-fixture"),
        file.display()
    );
    let terminal = client.open_running("shown", work, &command, "fixture replay");
    client.call(
        "workspace.attach",
        json!({"workspace_id": terminal.workspace}),
    );
    client.call(
        "surface.own",
        json!({"session": terminal.session, "mode": "request", "preferred_size": {
            "cols": size.0, "rows": size.1, "cell": {"width": CELL.0, "height": CELL.1},
        }}),
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let now = client.call("terminal.size", json!({"session": terminal.session}));
        if now["cols"] == size.0 && now["rows"] == size.1 && now["cell"]["width"] == CELL.0 {
            break;
        }
        assert!(Instant::now() < deadline, "{now}");
        std::thread::sleep(Duration::from_millis(20));
    }
    client.call(
        "surface.send_text",
        json!({"session": terminal.session, "text": "go", "submit": true}),
    );
    client.shows(&terminal, "fixture replay done");
    terminal
}

#[test]
fn a_mouse_gesture_copies_a_word_a_line_a_rectangle_and_a_wrapped_line() {
    let (_home, server) = start();
    let work = tempfile::tempdir().unwrap();
    let mut client = Client::open(&server);
    let terminal = showing(&mut client, work.path(), NARROW, PLAIN);

    drag(&mut client, &terminal, ((6, 0), (9, 0)), "");
    assert_eq!(copied(&mut client), "beta");
    drag(&mut client, &terminal, ((9, 0), (6, 0)), "");
    assert_eq!(copied(&mut client), "et");
    click(&mut client, &terminal, (7, 0), 2);
    assert_eq!(copied(&mut client), "beta");
    click(&mut client, &terminal, (7, 0), 3);
    assert_eq!(copied(&mut client), "alpha beta delta");
    drag(&mut client, &terminal, ((1, 1), (3, 3)), "alt");
    assert_eq!(copied(&mut client), "bcd\nhij\nnop");
    drag(&mut client, &terminal, ((1, 1), (3, 3)), "");
    assert_eq!(copied(&mut client), "bcdef\nghijkl\nmnop");
    let wrapped = "0123456789".repeat(5);
    click(&mut client, &terminal, (3, 4), 3);
    assert_eq!(copied(&mut client), wrapped);
    drag(&mut client, &terminal, ((35, 4), (2, 5)), "");
    assert_eq!(copied(&mut client), wrapped[35..43]);
}

#[test]
fn a_click_on_a_link_gives_its_address_to_the_client_that_clicked() {
    let (_home, server) = start();
    let work = tempfile::tempdir().unwrap();
    let mut client = Client::open(&server);
    let terminal = showing(&mut client, work.path(), NARROW, PLAIN);
    for (cell, address) in [
        ((2, 6), "https://example.com/a?b=1"),
        ((8, 7), "https://paneflow.dev/docs"),
    ] {
        click(&mut client, &terminal, cell, 1);
        let clicked = client.next(CLICKED);
        assert_eq!(clicked["payload"], json!({"url": address}));
        assert_eq!(clicked["surface_id"], terminal.surface);
        assert_eq!(clicked["session"], terminal.session.as_str());
    }
}

#[test]
fn shift_selects_while_the_program_listens_to_the_mouse() {
    let (_home, server) = start();
    let work = tempfile::tempdir().unwrap();
    let mut client = Client::open(&server);
    let screen = format!("\x1b[?1000h\x1b[?1006h{PLAIN}");
    let terminal = showing(&mut client, work.path(), NARROW, &screen);
    let press = |held: Value, mods: &str| {
        json!({"action": "press", "button": "left", "buttons": held, "mods": mods,
            "x_px": 61, "y_px": 30})
    };
    let sent = send(&mut client, &terminal, "mouse", press(json!(["left"]), ""));
    assert_eq!(sent["sent"], true, "the program hears a plain press");
    mouse(&mut client, &terminal, "release", (99, 30), "");
    let kept = send(
        &mut client,
        &terminal,
        "mouse",
        press(json!(["left"]), "shift"),
    );
    assert_eq!(kept["sent"], false, "the program does not hear a selection");
    mouse(&mut client, &terminal, "motion", (99, 30), "shift");
    mouse(&mut client, &terminal, "release", (99, 30), "shift");
    assert_eq!(copied(&mut client), "beta");
}

#[test]
fn a_selection_reaches_only_the_client_that_made_it() {
    let (_home, server) = start();
    let work = tempfile::tempdir().unwrap();
    let mut first = Client::open(&server);
    let mut second = Client::open(&server);
    let (tell, log) = std::sync::mpsc::channel();
    let hello = LinkHello::new("test", "mouse-selection", "1");
    let follower = Link::open_once(&server.endpoint(), hello, move |_, event| {
        if let LinkEvent::Event { payload, .. } = event {
            let _ = tell.send(payload);
        }
    })
    .unwrap();
    follower.follow("events.follow", json!({})).unwrap();
    let secret = "0123456789".repeat(600);
    let screen = format!("alpha beta\r\n{secret}\r\n");
    let terminal = showing(&mut first, work.path(), WIDE, &screen);

    drag(&mut first, &terminal, ((0, 0), (4, 0)), "");
    assert_eq!(copied(&mut first), "alpha");
    click(&mut first, &terminal, (3, 1), 3);
    let large = first.next(COPIED)["payload"].clone();
    assert!(large["text"].is_null(), "{large}");
    assert_eq!(large["bytes"], secret.len(), "{large}");
    let ask = json!({"session": terminal.session, "id": large["id"]});
    let read = first.call("terminal.blob_read", ask.clone());
    assert_eq!(read["data"], secret.as_str());
    assert_eq!(read["eof"], true);
    let refused = second.try_call("terminal.blob_read", ask);
    assert_eq!(refused["error"]["code"], "not_found", "{refused}");

    drag(&mut second, &terminal, ((6, 0), (9, 0)), "");
    assert_eq!(copied(&mut second), "beta");
    assert!(second.heard_of("beta"));
    assert!(!second.heard_of("\"alpha\""));
    assert!(!second.heard_of(&format!("\"bytes\":{}", secret.len())));

    first.call("workspace.create", json!({"name": "last"}));
    let listed = first.call("workspace.list", json!({}));
    let mut rows = listed["workspaces"].as_array().unwrap().iter();
    let last = &rows.find(|row| row["title"] == "last").unwrap()["workspace_id"];
    let mut logged: Vec<Value> = Vec::new();
    while !logged.iter().any(|event| event["workspace_id"] == *last) {
        logged.push(log.recv_timeout(Duration::from_secs(60)).unwrap());
    }
    assert!(
        logged.iter().all(|event| event["type"] != COPIED),
        "{logged:#?}"
    );
}

#[test]
fn a_mouse_event_with_a_bad_held_button_or_wheel_axis_is_refused() {
    let (_home, server) = start();
    let work = tempfile::tempdir().unwrap();
    let mut client = Client::open(&server);
    let terminal = showing(&mut client, work.path(), NARROW, PLAIN);
    let ask = |kind: &str, payload: Value| {
        json!({"workspace_id": terminal.workspace, "surface_id": terminal.surface,
            "event": {"type": kind, "payload": payload}})
    };
    let held = json!({"action": "press", "button": "left", "buttons": ["none"], "mods": "",
        "x_px": 1, "y_px": 1});
    let refused = client.try_call("surface.event", ask("mouse", held));
    assert_eq!(refused["error"]["code"], "bad_request", "{refused}");
    let wheel = json!({"delta_x": 0, "delta_y": 0, "delta_z": 2, "unit": "lines", "mods": "",
        "x_px": 1, "y_px": 1});
    let answer = client.try_call("surface.event", ask("wheel", wheel));
    assert_eq!(answer["payload"]["sent"], false, "{answer}");
}
