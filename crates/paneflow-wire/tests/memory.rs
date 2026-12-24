use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use paneflow_wire::client::{Control, Received};
use paneflow_wire::{MemoryLimits, PayloadLimits};
use serde_json::{Value, json};

use crate::common::{Server, TIMEOUT, default_server, serve_api_holding, wait_until};
use crate::load::{everything_sent_was_read, open};

struct Counted;

pub static LIVE: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);

fn grew(by: usize) {
    let live = LIVE.fetch_add(by, Ordering::Relaxed) + by;
    MOST.fetch_max(live, Ordering::Relaxed);
}

unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        grew(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(at, layout) }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        grew(size);
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.realloc(at, layout, size) }
    }
}

#[global_allocator]
static COUNTED: Counted = Counted;

const MIB: usize = 1024 * 1024;
const HOSTILE_CLIENTS: usize = 6;
const BLOCKED_CALLS: usize = 64;

fn send(client: &mut Control, id: &str, method: &str, payload: &str) -> std::io::Result<()> {
    client.socket().writer().text(
        &format!(r#"{{"type":"request","id":"{id}","method":"{method}","payload":{payload}}}"#),
        TIMEOUT,
    )
}

fn zeros(count: usize) -> String {
    format!(
        r#"{{"gate":"hostile","fill":[0{}]}}"#,
        ",0".repeat(count - 1)
    )
}

fn blocked_client(server: &Server) -> Control {
    let mut client = open(server, true);
    for call in 0..BLOCKED_CALLS {
        let id = format!("blocked{call}");
        send(&mut client, &id, "block", r#"{"gate":"hostile"}"#).unwrap();
    }
    client
}

#[test]
fn requests_that_wait_cost_the_server_what_was_sent_and_not_what_they_unfold_to() {
    let server = default_server();
    let mut clients: Vec<Control> = (0..HOSTILE_CLIENTS)
        .map(|_| blocked_client(&server))
        .collect();
    let large = zeros(500_000);
    let before = LIVE.load(Ordering::Relaxed);
    MOST.store(before, Ordering::Relaxed);
    for client in &mut clients {
        for call in 0..8 {
            send(client, &format!("zeros{call}"), "block", &large).unwrap();
        }
        everything_sent_was_read(client);
    }
    let most = MOST.load(Ordering::Relaxed) - before;
    assert!(
        most < 128 * MIB,
        "{HOSTILE_CLIENTS} clients made the server hold {} MiB",
        most / MIB
    );
    server.probe.open("hostile");
}

#[test]
fn what_every_client_sends_ahead_together_stays_within_one_limit() {
    let server = serve_api_holding(MemoryLimits {
        unread_requests: 2 * MIB,
        ..MemoryLimits::default()
    });
    let text = format!(r#"{{"gate":"hostile","fill":"{}"}}"#, "x".repeat(500_000));
    let before = LIVE.load(Ordering::Relaxed);
    MOST.store(before, Ordering::Relaxed);
    let sent = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let clients: Vec<_> = (0..8)
            .map(|_| {
                let mut client = blocked_client(&server);
                let (sent, text) = (&sent, &text);
                scope.spawn(move || {
                    for call in 0..16 {
                        send(&mut client, &format!("text{call}"), "block", text).unwrap();
                        sent.fetch_add(1, Ordering::Relaxed);
                    }
                    client
                })
            })
            .collect();
        wait_until("the server holds all it can", || {
            sent.load(Ordering::Relaxed) >= 8
        });
        let mut other = open(&server, true);
        for round in 0..500 {
            let answer = asked(&mut other, &round.to_string(), "echo", r#"{"ok":true}"#);
            assert_eq!(answer["payload"]["ok"], true);
        }
        server.probe.open("hostile");
        for client in clients {
            let mut client = client.join().unwrap();
            assert_eq!(
                answer_to(&mut client, "text15")["payload"]["gate"],
                "hostile"
            );
        }
    });
    let most = MOST.load(Ordering::Relaxed) - before;
    assert!(most < 40 * MIB, "the server held {} MiB", most / MIB);
}

#[test]
fn the_first_large_message_of_every_connection_counts_too() {
    const CLIENTS: usize = 48;
    let server = serve_api_holding(MemoryLimits {
        unread_requests: 2 * MIB,
        unread_first_requests: 2 * MIB,
        payloads: PayloadLimits {
            at_once: 8 * MIB,
            largest: 8 * MIB,
        },
        ..MemoryLimits::default()
    });
    let text = format!(
        r#"{{"type":"request","id":"large","method":"block","payload":{{"gate":"hostile","fill":"{}"}}}}"#,
        "x".repeat(1_000_000)
    );
    let mut large = vec![0x81, 0x80 | 127];
    large.extend((text.len() as u64).to_be_bytes());
    large.extend([0; 4]);
    large.extend(text.as_bytes());
    let small = blocked_client(&server);
    let mut clients: Vec<_> = (0..CLIENTS)
        .map(|_| open(&server, false).into_socket().into_parts())
        .collect();
    let before = LIVE.load(Ordering::Relaxed);
    MOST.store(before, Ordering::Relaxed);
    std::thread::scope(|scope| {
        for (_, writer, _) in &mut clients {
            let large = &large;
            scope.spawn(move || {
                let _ = writer.frames().write_raw(large, TIMEOUT);
            });
        }
        let mut other = open(&server, true);
        for round in 0..200 {
            let answer = asked(&mut other, &round.to_string(), "echo", r#"{"ok":true}"#);
            assert_eq!(answer["payload"]["ok"], true);
        }
        server.probe.open("hostile");
    });
    let most = MOST.load(Ordering::Relaxed) - before;
    assert!(most < 36 * MIB, "the server held {} MiB", most / MIB);
    drop(small);
}

fn answer_to(client: &mut Control, id: &str) -> Value {
    loop {
        match client.next_message() {
            Received::Json(message) if message["id"] == id => return message,
            Received::Json(_) => {}
            other => panic!("got {other:?} before the answer to {id}"),
        }
    }
}

fn asked(client: &mut Control, id: &str, method: &str, payload: &str) -> Value {
    send(client, id, method, payload).unwrap();
    answer_to(client, id)
}

#[test]
fn clients_that_fill_the_server_leave_every_other_one_its_answers_and_get_theirs_later() {
    const FLOODS: usize = 14;
    const SENT_BY_EACH: usize = 9;
    let limits = MemoryLimits::default();
    let server = serve_api_holding(MemoryLimits {
        unread_requests: 16 * MIB,
        payloads_that_wait_for_someone: PayloadLimits {
            at_once: 32 * MIB,
            ..limits.payloads_that_wait_for_someone
        },
        ..limits
    });
    let large = zeros(120_000);
    let mut asking: Vec<Control> = (0..9)
        .map(|_| {
            let mut client = open(&server, true);
            send(&mut client, "asking", "client.perform", &large).unwrap();
            client
        })
        .collect();
    wait_until("the calls that wait for someone run", || {
        server.probe.running() > 0
    });
    let sent = AtomicUsize::new(0);
    let before = LIVE.load(Ordering::Relaxed);
    MOST.store(before, Ordering::Relaxed);
    std::thread::scope(|scope| {
        let floods: Vec<_> = (0..FLOODS)
            .map(|_| {
                let mut client = blocked_client(&server);
                let (sent, large) = (&sent, &large);
                scope.spawn(move || {
                    for call in 0..SENT_BY_EACH {
                        send(&mut client, &format!("zeros{call}"), "block", large).unwrap();
                        sent.fetch_add(1, Ordering::Relaxed);
                    }
                    client
                })
            })
            .collect();
        wait_until("the server holds all it can", || {
            sent.load(Ordering::Relaxed) >= 66
        });

        let mut other = open(&server, true);
        everything_sent_was_read(&mut other);
        for round in 0..3 {
            for (method, payload) in [
                ("echo", r#"{"small":true}"#),
                ("echo", &*large),
                ("prompt.reply", r#"{"cancel":true}"#),
                ("client.reply", &*large),
            ] {
                let id = format!("{method}{round}{}", payload.len());
                let answer = asked(&mut other, &id, method, payload);
                assert!(answer.get("error").is_none(), "{method}: {answer}");
            }
        }
        let called = paneflow_wire::client::call_once(
            server.path(),
            &json!({"method": "echo", "payload": {"n": 1}}),
            TIMEOUT,
        );
        assert_eq!(called.unwrap().json().unwrap()["payload"]["n"], 1);

        server.probe.open("hostile");
        for flood in floods {
            let mut client = flood.join().unwrap();
            let last = answer_to(&mut client, &format!("zeros{}", SENT_BY_EACH - 1));
            assert_eq!(last["payload"]["gate"], "hostile");
        }
    });
    for client in &mut asking {
        assert_eq!(answer_to(client, "asking")["payload"]["gate"], "hostile");
    }
    let most = MOST.load(Ordering::Relaxed) - before;
    assert!(
        most < 256 * MIB,
        "the server and its clients held {} MiB",
        most / MIB
    );
}

#[test]
fn a_payload_that_unfolds_to_too_much_is_refused_and_the_connection_stays() {
    let server = default_server();
    let mut client = open(&server, true);
    let maps = format!(r#"{{"fill":[{{}}{}]}}"#, r#",{"":0}"#.repeat(149_000));
    let before = LIVE.load(Ordering::Relaxed);
    MOST.store(before, Ordering::Relaxed);
    let refused = asked(&mut client, "maps", "echo", &maps);
    assert_eq!(refused["error"]["code"], "too_large", "{refused}");
    assert!(MOST.load(Ordering::Relaxed) - before < 16 * MIB);
    let called = paneflow_wire::client::post_json(
        server.path(),
        paneflow_wire::CALL_PATH,
        format!(r#"{{"method":"echo","payload":{maps}}}"#).as_bytes(),
        TIMEOUT,
    )
    .unwrap();
    assert_eq!(called.status, 413);
    assert_eq!(called.json().unwrap()["error"]["code"], "too_large");
    let answer = asked(&mut client, "next", "echo", r#"{"ok":true}"#);
    assert_eq!(answer["payload"]["ok"], true);
}

#[test]
fn the_largest_requests_the_app_and_the_cli_send_are_answered() {
    let surface = |index: usize| {
        json!({
            "id": index,
            "definition": {
                "surface_type": "terminal",
                "name": format!("Build {index}"),
                "cwd": format!("/home/someone/projects/paneflow/crates/number-{index}"),
                "session": uuid::Uuid::new_v4().to_string(),
                "focus": false,
            },
        })
    };
    let layout = |surfaces: usize, surface: &dyn Fn(usize) -> Value| {
        let panes: Vec<Value> = (0..surfaces.div_ceil(64))
            .map(|pane| {
                let surfaces: Vec<Value> = (0..64).map(|at| surface(pane * 64 + at)).collect();
                json!({"type": "pane", "id": pane, "surfaces": surfaces, "active": 0})
            })
            .collect();
        json!({"ops": [{"op": "restore_layout", "tabs": [{"root": {"children": panes}}]}]})
    };
    let smallest = |index: usize| json!({"id": index, "definition": {"surface_type": "terminal"}});
    let keys = vec![
        json!({"key": "a", "text": "a", "modifiers": {"control": true, "shift": false}, "typed_at": 1});
        256
    ];
    let items: Vec<Value> = (0..900)
        .map(|item| json!({"id": item.to_string(), "label": format!("Item {item}")}))
        .collect();
    let requests = [
        ("echo", json!({"text": "\u{e9}".repeat(500_000)})),
        ("echo", json!({"text": "\n".repeat(500_000)})),
        ("echo", layout(3_840, &surface)),
        ("echo", layout(32 * 64, &smallest)),
        ("echo", json!({"keys": keys})),
        ("prompt.request", json!({"kind": "pick", "items": items})),
        (
            "client.perform",
            json!({"args": {"text": "x".repeat(1_000_000)}}),
        ),
        (
            "client.reply",
            json!({"result": {"text": "x".repeat(1_000_000)}}),
        ),
    ];
    let server = default_server();
    let mut client = open(&server, true);
    server.probe.open("");
    for (index, (method, payload)) in requests.into_iter().enumerate() {
        let payload = payload.to_string();
        let answer = asked(&mut client, &index.to_string(), method, &payload);
        assert!(
            answer.get("error").is_none(),
            "{method} of {} bytes: {answer}",
            payload.len()
        );
    }
}

#[test]
fn the_size_a_refusal_names_covers_what_reading_the_payload_takes() {
    let limits = MemoryLimits::default();
    let server = serve_api_holding(MemoryLimits {
        payload_always_granted: 0,
        payloads: PayloadLimits {
            largest: 0,
            ..limits.payloads
        },
        ..limits
    });
    let mut client = open(&server, false);
    let entries: Vec<String> = (0..5_000)
        .map(|entry| format!(r#""{}":0"#, entry * 7_919 % 5_000))
        .collect();
    let payloads = [
        format!(r#"{{"a":[0{}]}}"#, ",0".repeat(70_000)),
        format!(r#"{{"a":[[]{}]}}"#, ",[0]".repeat(20_000)),
        format!(r#"{{"a":[{{}}{}]}}"#, r#",{"":0}"#.repeat(20_000)),
        format!(r#"{{"a":[""{}]}}"#, r#","x""#.repeat(20_000)),
        format!(
            r#"{{"a":[{{}}{}]}}"#,
            r#",{"a":1,"b":"c","d":{"e":[]}}"#.repeat(5_000)
        ),
        format!("{{{}}}", entries.join(",")),
    ];
    for (index, payload) in payloads.iter().enumerate() {
        let refused = asked(&mut client, &index.to_string(), "echo", payload);
        let message = refused["error"]["message"].as_str().unwrap();
        let named = message
            .split(|letter: char| !letter.is_ascii_digit())
            .find_map(|word| word.parse::<usize>().ok())
            .unwrap();
        let before = LIVE.load(Ordering::Relaxed);
        MOST.store(before, Ordering::Relaxed);
        let read: Value = serde_json::from_str(payload).unwrap();
        let took = MOST.load(Ordering::Relaxed) - before;
        drop(read);
        assert!(took <= named, "payload {index} took {took}, not {named}");
        assert!(named < 8 * took, "payload {index} took {took}, not {named}");
    }
}
