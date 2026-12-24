#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result
)]

use crate::common;

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use common::{Server, TIMEOUT, default_server, serve_api, wait_until};
use paneflow_api::history::{API_REVISION, ErrorMessage, EventMessage, History, Layouts, Revision};
use paneflow_wire::client::{Control, Opened, Received, Upgraded, hello, upgrade};
use paneflow_wire::control::{
    BACKLOG_EXCEEDED, CLOSE_GOING_AWAY, CLOSE_INVALID_DATA, CLOSE_POLICY, CLOSE_PROTOCOL,
    CLOSE_TOO_LARGE, CLOSE_UNSUPPORTED, KEEPALIVE_TIMEOUT,
};
use paneflow_wire::ws::{Message, MessageRead, frame};
use paneflow_wire::{CONTROL_PATH, CONTROL_SUBPROTOCOL, ControlLimits};
use serde_json::{Value, json};
use tungstenite::protocol::frame::coding::{Data, OpCode};

fn open(server: &Server) -> Control {
    open_with(server, &hello(1, 1, None))
}

fn open_with(server: &Server, hello: &Value) -> Control {
    match Control::open(server.path(), hello, TIMEOUT).unwrap() {
        Opened::Welcome(control) => *control,
        Opened::Closed(reason) => panic!("the server closed the handshake: {reason:?}"),
        Opened::Refused(response) => panic!("the upgrade was refused: {response:?}"),
        Opened::Dropped => panic!("the server dropped the handshake"),
    }
}

fn raw_socket(server: &Server) -> paneflow_wire::client::Socket {
    match upgrade(server.path(), CONTROL_PATH, CONTROL_SUBPROTOCOL, TIMEOUT).unwrap() {
        Upgraded::Open(socket) => socket,
        Upgraded::Refused(response) => panic!("the upgrade was refused: {response:?}"),
    }
}

fn closed_with(received: Received) -> (u16, String) {
    match received {
        Received::Closed(Some(reason)) => reason,
        other => panic!("expected a close frame, got {other:?}"),
    }
}

fn first_close(control: &mut Control) -> (u16, String) {
    loop {
        match control.next_message() {
            Received::Json(_) => {}
            other => return closed_with(other),
        }
    }
}

#[test]
fn a_hello_within_limits_gets_a_welcome_with_the_client_identity_and_limits() {
    let server = default_server();
    let control = open_with(
        &server,
        &json!({
            "type": "hello",
            "api_revision": 1,
            "api_min_revision": 1,
            "client": {"kind": "cli", "name": "wire-test", "version": "1.0", "label": "test", "shoe_size": 44},
            "unexpected": {"nested": true},
        }),
    );
    let welcome = &control.welcome;
    assert_eq!(welcome["type"], "welcome");
    assert_eq!(welcome["protocol"], CONTROL_SUBPROTOCOL);
    assert_eq!(welcome["api_revision"], 1);
    assert_eq!(welcome["limits"]["max_message_bytes"], 1024 * 1024);
    assert!(
        welcome["client"]["id"]
            .as_str()
            .unwrap()
            .starts_with("client:")
    );
    assert!(
        !welcome["client"]["reconnect_token"]
            .as_str()
            .unwrap()
            .is_empty()
    );
    assert_eq!(welcome["client"]["resumed"], false);
}

#[test]
fn no_hello_within_the_deadline_drops_the_connection_without_a_close_frame() {
    let server = serve_api(
        ControlLimits {
            hello_deadline: Duration::from_millis(200),
            ..ControlLimits::default()
        },
        History::shipped(),
    );
    let mut socket = raw_socket(&server);
    match socket.receive(TIMEOUT, true) {
        Received::Dropped => {}
        other => panic!("expected a dropped connection, got {other:?}"),
    }
}

#[test]
fn a_hello_over_512_bytes_closes_with_1009() {
    let server = default_server();
    let mut big = hello(1, 1, None);
    big["client"]["label"] = Value::from("x".repeat(600));
    match Control::open(server.path(), &big, TIMEOUT).unwrap() {
        Opened::Closed(Some((code, _))) => assert_eq!(code, CLOSE_TOO_LARGE),
        _ => panic!("an oversized hello was not closed with 1009"),
    }
}

#[test]
fn a_first_message_that_is_not_a_hello_closes_with_1002() {
    let server = default_server();
    let mut socket = raw_socket(&server);
    socket
        .send_json(
            &json!({"type": "request", "id": "1", "method": "echo", "payload": {}}),
            TIMEOUT,
        )
        .unwrap();
    assert_eq!(closed_with(socket.receive(TIMEOUT, true)).0, CLOSE_PROTOCOL);

    let mut socket = raw_socket(&server);
    socket.writer().text("not json at all", TIMEOUT).unwrap();
    assert_eq!(closed_with(socket.receive(TIMEOUT, true)).0, CLOSE_PROTOCOL);
}

#[test]
fn a_binary_message_closes_with_1003() {
    let server = default_server();
    let mut socket = raw_socket(&server);
    socket.writer().binary(b"\x01\x02", TIMEOUT).unwrap();
    assert_eq!(
        closed_with(socket.receive(TIMEOUT, true)).0,
        CLOSE_UNSUPPORTED
    );

    let mut control = open(&server);
    control
        .socket()
        .writer()
        .binary(b"\x01\x02", TIMEOUT)
        .unwrap();
    assert_eq!(first_close(&mut control).0, CLOSE_UNSUPPORTED);
}

#[test]
fn text_that_is_not_utf8_closes_with_1007() {
    let server = default_server();
    let mut socket = raw_socket(&server);
    socket
        .writer()
        .frames()
        .write(
            frame(OpCode::Data(Data::Text), true, vec![0xff, 0xfe, 0x41]),
            TIMEOUT,
        )
        .unwrap();
    assert_eq!(
        closed_with(socket.receive(TIMEOUT, true)).0,
        CLOSE_INVALID_DATA
    );

    let mut control = open(&server);
    control
        .socket()
        .writer()
        .frames()
        .write(
            frame(OpCode::Data(Data::Text), true, vec![0xc3, 0x28]),
            TIMEOUT,
        )
        .unwrap();
    assert_eq!(first_close(&mut control).0, CLOSE_INVALID_DATA);
}

#[test]
fn a_request_gets_a_response_carrying_its_id_seq_and_payload() {
    let server = default_server();
    let mut control = open(&server);
    let id = control
        .send_request("echo", json!({"text": "hi", "nested": [1, 2]}))
        .unwrap();
    let response = control.response(&id).unwrap();
    assert_eq!(response["type"], "response");
    assert_eq!(response["id"], id);
    assert_eq!(response["seq"], 0);
    assert_eq!(response["payload"], json!({"text": "hi", "nested": [1, 2]}));
    assert!(response.get("error").is_none());
}

#[test]
fn a_failing_request_answers_an_error_with_code_message_and_status() {
    let server = default_server();
    let mut control = open(&server);
    let id = control.send_request("fail", json!({})).unwrap();
    let response = control.response(&id).unwrap();
    assert_eq!(response["id"], id);
    assert_eq!(
        response["error"],
        json!({"code": "conflict", "message": "this call always fails", "status": 409})
    );
    let missing = control.call("no.such.method", json!({})).unwrap();
    assert_eq!(missing["error"]["code"], "method_not_found");
    assert_eq!(missing["error"]["status"], 404);
}

#[test]
fn every_error_code_has_its_protocol_status() {
    use paneflow_wire::ErrorCode;
    let pairs: Vec<(&str, u16)> = ErrorCode::ALL
        .iter()
        .map(|code| (code.as_str(), code.status()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("bad_request", 400),
            ("not_found", 404),
            ("method_not_found", 404),
            ("session_not_found", 404),
            ("conflict", 409),
            ("not_supported", 400),
            ("refused", 403),
            ("client_unavailable", 409),
            ("too_large", 413),
            ("revision_too_low", 400),
            ("timeout", 504),
            ("internal", 500),
        ]
    );
}

#[test]
fn events_count_from_one_without_gaps_and_a_response_carries_the_seq_seen_at_its_start() {
    let server = default_server();
    let mut control = open(&server);
    let emitted = control.call("emit", json!({"count": 3})).unwrap();
    assert_eq!(emitted["seq"], 0, "no event was queued when emit started");
    for expected in 1..=3 {
        let event = control.event().unwrap();
        assert_eq!(event["seq"], expected);
        assert_eq!(event["payload"]["type"], "test.tick");
        assert_eq!(event["payload"]["payload"]["index"], expected - 1);
    }
    let after = control.call("echo", json!({})).unwrap();
    assert_eq!(after["seq"], 3);
    control.call("emit", json!({"count": 2})).unwrap();
    assert_eq!(control.event().unwrap()["seq"], 4);
    assert_eq!(control.event().unwrap()["seq"], 5);
}

#[test]
fn unknown_fields_and_unknown_message_types_are_ignored() {
    let server = default_server();
    let mut control = open(&server);
    control
        .socket()
        .send_json(&json!({"type": "gossip", "about": "nothing"}), TIMEOUT)
        .unwrap();
    control
        .socket()
        .send_json(
            &json!({"type": "request", "id": "x1", "method": "echo", "payload": {"a": 1}, "priority": "high"}),
            TIMEOUT,
        )
        .unwrap();
    let response = control.response("x1").unwrap();
    assert_eq!(response["payload"], json!({"a": 1}));
}

#[test]
fn a_duplicate_pending_request_id_closes_with_1002() {
    let server = default_server();
    let mut control = open(&server);
    control
        .send_request_with_id("same", "block", json!({"gate": "dup"}))
        .unwrap();
    wait_until("the first request runs", || server.probe.running() == 1);
    control
        .send_request_with_id("same", "echo", json!({}))
        .unwrap();
    assert_eq!(first_close(&mut control).0, CLOSE_PROTOCOL);
    server.probe.open("dup");
}

#[test]
fn a_client_message_over_the_limit_closes_with_1009() {
    let server = default_server();
    let mut control = open(&server);
    let mut header = vec![0x81u8, 0xff];
    header.extend_from_slice(&((1024 * 1024 + 1) as u64).to_be_bytes());
    header.extend_from_slice(&[1, 2, 3, 4]);
    header.extend_from_slice(&[0u8; 64]);
    control
        .socket()
        .writer()
        .frames()
        .write_raw(&header, TIMEOUT)
        .unwrap();
    let (code, reason) = first_close(&mut control);
    assert_eq!(code, CLOSE_TOO_LARGE);
    assert_eq!(reason, "read limited at 1048576 bytes");

    let mut control = open(&server);
    let half = "x".repeat(600 * 1024);
    control
        .socket()
        .writer()
        .frames()
        .write(
            frame(OpCode::Data(Data::Text), false, half.clone().into_bytes()),
            TIMEOUT,
        )
        .unwrap();
    control
        .socket()
        .writer()
        .frames()
        .write(
            frame(OpCode::Data(Data::Continue), true, half.into_bytes()),
            TIMEOUT,
        )
        .unwrap();
    assert_eq!(
        first_close(&mut control).0,
        CLOSE_TOO_LARGE,
        "two fragments that sum past 1 MiB are one oversized message"
    );
}

#[test]
fn an_event_larger_than_the_message_limit_arrives_as_event_dropped_with_its_seq() {
    let server = default_server();
    let mut control = open_with(&server, &hello(API_REVISION, API_REVISION, None));
    control.call("emit", json!({"count": 1})).unwrap();
    assert_eq!(control.event().unwrap()["seq"], 1);
    control
        .call("emit", json!({"count": 1, "size": 1024 * 1024 + 10}))
        .unwrap();
    let dropped = control.event().unwrap();
    assert_eq!(dropped["seq"], 2);
    assert_eq!(dropped["payload"]["type"], "event_dropped");
    let size = json!({"type": "test.tick", "payload": {
        "index": 0, "session": "s1", "fill": "x".repeat(1024 * 1024 + 10),
    }})
    .to_string()
    .len();
    assert_eq!(
        dropped["payload"]["payload"],
        json!({"event_type": "test.tick", "session": "s1", "size": size})
    );
    control.call("emit", json!({"count": 1})).unwrap();
    assert_eq!(control.event().unwrap()["seq"], 3);
}

#[test]
fn an_event_that_carries_a_request_is_refused_when_too_large_and_takes_no_seq() {
    let server = default_server();
    let mut control = open(&server);
    let client = control.client_id().to_string();
    let oversized = json!({"fill": "x".repeat(1024 * 1024)});
    let message = json!({"type": "test.ask", "payload": oversized});
    let size = json!({"type": "event", "seq": 1, "payload": message})
        .to_string()
        .len();
    assert_eq!(
        server.hub().request(&client, "test.ask", oversized),
        paneflow_wire::Delivery::TooLarge {
            size,
            limit: 1024 * 1024
        }
    );
    assert_eq!(
        server.hub().request(&client, "test.ask", json!({"n": 1})),
        paneflow_wire::Delivery::Queued { seq: 1 }
    );
    let event = control.event().unwrap();
    assert_eq!(event["seq"], 1);
    assert_eq!(event["payload"]["payload"], json!({"n": 1}));
}

#[cfg(debug_assertions)]
#[test]
fn an_undeclared_event_is_refused_for_one_client_and_for_a_broadcast_with_no_client() {
    let declared = |event: &str, _: &Value| match event {
        "demo.known" => Ok(()),
        other => Err(format!("no event {other} is declared")),
    };
    let hub = paneflow_wire::Hub::new(test_history(), declared);
    assert_eq!(hub.broadcast("demo.known", &json!({})), 0);
    let refused = |send: &dyn Fn()| {
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(send))
            .expect_err("the event is not declared");
        panic
            .downcast_ref::<String>()
            .expect("a message")
            .contains("no event demo.invented is declared")
    };
    assert!(refused(&|| {
        hub.broadcast("demo.invented", &json!({}));
    }));
    assert!(refused(&|| {
        hub.publish("nobody", "demo.invented", json!({}));
    }));
    assert!(refused(&|| {
        hub.request("nobody", "demo.invented", json!({}));
    }));
}

#[test]
fn a_result_larger_than_the_message_limit_answers_too_large_and_keeps_the_connection() {
    let server = default_server();
    let mut control = open(&server);
    let response = control
        .call("big", json!({"size": 2 * 1024 * 1024}))
        .unwrap();
    assert_eq!(response["error"]["code"], "too_large");
    assert_eq!(response["error"]["status"], 413);
    let next = control.call("echo", json!({"still": "open"})).unwrap();
    assert_eq!(next["payload"]["still"], "open");
}

#[test]
fn a_client_that_stops_reading_is_closed_once_its_backlog_passes_eight_mib() {
    let server = default_server();
    let mut control = open(&server);
    let client_id = control.client_id().to_string();
    let hub = server.hub();
    let chunk = "y".repeat(256 * 1024);
    let mut outcome = None;
    for index in 0..200 {
        match hub.publish(
            &client_id,
            "test.fill",
            json!({"index": index, "fill": chunk}),
        ) {
            paneflow_wire::Delivery::Queued { .. } => {}
            other => {
                outcome = Some((index, other));
                break;
            }
        }
    }
    let (index, delivery) = outcome.expect("the backlog never refused an event");
    assert_eq!(delivery, paneflow_wire::Delivery::Closed);
    assert!(
        index >= 8 * 4 - 8,
        "closed after only {index} quarter-MiB events"
    );
    let (code, reason) = first_close(&mut control);
    assert_eq!(code, CLOSE_POLICY);
    assert_eq!(reason, BACKLOG_EXCEEDED);
}

#[test]
fn a_client_that_stops_reading_its_responses_is_closed_once_they_pass_eight_mib() {
    let server = default_server();
    let mut control = open(&server);
    let requests = 48;
    for index in 0..requests {
        control
            .send_request_with_id(&format!("big-{index}"), "big", json!({"size": 512 * 1024}))
            .unwrap();
    }
    wait_until("every response is queued", || {
        server.probe.big_answered.load(Ordering::SeqCst) == requests
    });
    let mut responses = 0;
    let (code, reason) = loop {
        match control.next_message() {
            Received::Json(message) if message["type"] == "response" => responses += 1,
            Received::Json(_) => {}
            other => break closed_with(other),
        }
    };
    assert_eq!(code, CLOSE_POLICY, "after {responses} responses");
    assert_eq!(reason, BACKLOG_EXCEEDED);
    assert!(
        responses < requests,
        "every response was kept for a client that read none of them"
    );
}

fn keepalive_server() -> Server {
    serve_api(
        ControlLimits {
            ping_interval: Duration::from_millis(100),
            pong_timeout: Duration::from_millis(100),
            ..ControlLimits::default()
        },
        History::shipped(),
    )
}

#[test]
fn an_idle_connection_receives_a_ping_after_the_interval() {
    let server = keepalive_server();
    let mut control = open(&server);
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match control
            .socket()
            .reader()
            .read(1024 * 1024, deadline)
            .unwrap()
        {
            MessageRead::Message(Message::Ping(_)) => break,
            MessageRead::Idle => panic!("no ping arrived"),
            MessageRead::Eof => panic!("the connection ended before a ping"),
            MessageRead::Message(_) => {}
        }
    }
}

#[test]
fn a_client_that_answers_pings_stays_connected_and_one_that_never_does_is_closed_with_1001() {
    let server = keepalive_server();
    let mut answering = open(&server);
    let mut silent = open(&server);
    let waiting = std::thread::spawn(move || {
        loop {
            match silent.socket().receive(TIMEOUT, false) {
                Received::Closed(Some(reason)) => return reason,
                Received::Json(_) => {}
                other => panic!("expected a keepalive close, got {other:?}"),
            }
        }
    });
    let deadline = Instant::now() + TIMEOUT;
    let mut pings_seen = 0;
    while pings_seen < 5 {
        match answering
            .socket()
            .reader()
            .read(1024 * 1024, deadline)
            .unwrap()
        {
            MessageRead::Message(Message::Ping(payload)) => {
                pings_seen += 1;
                answering.socket().writer().pong(&payload, TIMEOUT).unwrap();
            }
            MessageRead::Message(Message::Close(reason)) => {
                panic!("an answering client was closed: {reason:?}")
            }
            MessageRead::Idle | MessageRead::Eof => panic!("the answering client lost its pings"),
            MessageRead::Message(_) => {}
        }
    }
    let close = waiting.join().unwrap();
    assert_eq!(close, (CLOSE_GOING_AWAY, KEEPALIVE_TIMEOUT.to_string()));
    let alive = answering.call("echo", json!({"alive": true})).unwrap();
    assert_eq!(alive["payload"]["alive"], true);
}

fn ordered_server(pool_threads: usize) -> Server {
    serve_api(
        ControlLimits {
            pool_threads,
            ..ControlLimits::default()
        },
        History::shipped(),
    )
}

#[test]
fn a_connection_with_two_blocking_calls_leaves_another_client_a_worker() {
    let server = ordered_server(2);
    let mut client = open(&server);
    let first = client
        .send_request("block", json!({"gate": "one"}))
        .unwrap();
    let second = client
        .send_request("block", json!({"gate": "two"}))
        .unwrap();
    client.call("ordered.append", json!({})).unwrap();
    wait_until("a worker starts", || server.probe.running() > 0);
    let mut other = open(&server);
    let result = other.call("echo", json!({"ok": true}));
    server.probe.open("one");
    server.probe.open("two");
    assert_eq!(result.unwrap()["payload"]["ok"], true);
    assert_eq!(client.response(&first).unwrap()["payload"]["gate"], "one");
    assert_eq!(client.response(&second).unwrap()["payload"]["gate"], "two");
}

#[test]
fn pending_limits_cover_both_lanes_and_preserve_accepted_order() {
    let server = serve_api(
        ControlLimits {
            pool_threads: 2,
            max_pending_per_connection: 3,
            max_pending_total: 4,
            ..ControlLimits::default()
        },
        History::shipped(),
    );
    let mut client = open(&server);
    let first = client
        .send_request("ordered.append", json!({"value": "a", "gate": "first"}))
        .unwrap();
    let second = client
        .send_request("ordered.append", json!({"value": "b"}))
        .unwrap();
    let slow = client
        .send_request("block", json!({"gate": "slow"}))
        .unwrap();
    let excess = client.send_request("echo", json!({})).unwrap();
    let extra_ordered = client
        .send_request("ordered.append", json!({"value": "unexpected"}))
        .unwrap();
    for id in [excess, extra_ordered] {
        assert_eq!(client.response(&id).unwrap()["error"]["code"], "refused");
    }
    let mut other = open(&server);
    assert_eq!(
        other.call("echo", json!({"ok": true})).unwrap()["payload"]["ok"],
        true
    );
    server.probe.open("first");
    for id in [first, second] {
        assert!(client.response(&id).unwrap().get("error").is_none());
    }
    assert_eq!(*server.probe.log.lock().unwrap(), vec!["a", "b"]);
    server.probe.open("slow");
    assert_eq!(client.response(&slow).unwrap()["payload"]["gate"], "slow");
    assert!(
        client
            .call("echo", json!({}))
            .unwrap()
            .get("error")
            .is_none()
    );
}

#[test]
fn pending_limits_bound_the_shared_queue_across_connections() {
    let server = serve_api(
        ControlLimits {
            pool_threads: 1,
            max_pending_per_connection: 2,
            max_pending_total: 3,
            ..ControlLimits::default()
        },
        History::shipped(),
    );
    let mut a = open(&server);
    let mut b = open(&server);
    let active = a.send_request("block", json!({"gate": "pool"})).unwrap();
    wait_until("the pool fills", || server.probe.running() == 1);
    let queued = a.send_request("echo", json!({"queued": true})).unwrap();
    assert_eq!(
        a.call("ordered.append", json!({})).unwrap()["error"]["code"],
        "refused"
    );
    let third = b.send_request("echo", json!({"third": true})).unwrap();
    assert_eq!(
        b.call("echo", json!({})).unwrap()["error"]["code"],
        "refused"
    );
    server.probe.open("pool");
    assert!(a.response(&active).unwrap().get("error").is_none());
    assert_eq!(a.response(&queued).unwrap()["payload"]["queued"], true);
    assert_eq!(b.response(&third).unwrap()["payload"]["third"], true);
    assert!(b.call("echo", json!({})).unwrap().get("error").is_none());
}

#[test]
fn pending_limits_charge_disconnected_work_until_it_finishes() {
    let server = serve_api(
        ControlLimits {
            max_pending_total: 1,
            ..ControlLimits::default()
        },
        History::shipped(),
    );
    let mut client = open(&server);
    client
        .send_request("block", json!({"gate": "slow"}))
        .unwrap();
    wait_until("the call starts", || server.probe.running() == 1);
    drop_and_wait(&server, client);
    let mut other = open(&server);
    assert_eq!(
        other.call("echo", json!({})).unwrap()["error"]["code"],
        "refused"
    );
    server.probe.open("slow");
    wait_until("the slot returns", || {
        other.call("echo", json!({"ok": true})).unwrap()["payload"]["ok"] == true
    });
}

#[test]
fn ordered_requests_run_one_at_a_time_in_arrival_order() {
    let server = ordered_server(4);
    let mut control = open(&server);
    let first = control
        .send_request("ordered.append", json!({"value": "a", "gate": "first"}))
        .unwrap();
    let second = control
        .send_request("ordered.append", json!({"value": "b"}))
        .unwrap();
    let third = control
        .send_request("ordered.append", json!({"value": "c"}))
        .unwrap();
    wait_until("the first ordered request starts", || {
        server.probe.ordered_started.load(Ordering::SeqCst) == 1
    });
    let unordered = control.call("echo", json!({"meanwhile": true})).unwrap();
    assert_eq!(unordered["payload"]["meanwhile"], true);
    assert_eq!(
        server.probe.ordered_started.load(Ordering::SeqCst),
        1,
        "a later ordered request started while the first one ran"
    );
    server.probe.open("first");
    for id in [first, second, third] {
        assert!(control.response(&id).unwrap().get("error").is_none());
    }
    assert_eq!(*server.probe.log.lock().unwrap(), vec!["a", "b", "c"]);
    assert_eq!(server.probe.ordered_most_running.load(Ordering::SeqCst), 1);
}

#[test]
fn consuming_a_response_frees_a_pending_request_slot() {
    let server = default_server();
    let mut control = open(&server);
    control
        .send_request_with_id("r1", "echo", json!({"n":1}))
        .unwrap();
    for _ in 1..64 {
        control.send_request("echo", json!({})).unwrap();
    }
    assert_eq!(
        control.send_request("echo", json!({})).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_eq!(control.response("r1").unwrap()["payload"]["n"], 1);
    assert_eq!(
        control.call("echo", json!({"n":2})).unwrap()["payload"]["n"],
        2
    );
}

#[test]
fn a_fast_unordered_request_answers_before_a_slow_one_sent_first() {
    let server = ordered_server(4);
    let mut control = open(&server);
    let slow = control
        .send_request("block", json!({"gate": "slow"}))
        .unwrap();
    let fast = control.send_request("echo", json!({"fast": true})).unwrap();
    match control.next_message() {
        Received::Json(message) => assert_eq!(message["id"], fast.as_str()),
        other => panic!("no answer to the fast request: {other:?}"),
    }
    server.probe.open("slow");
    assert_eq!(control.response(&slow).unwrap()["payload"]["gate"], "slow");
}

#[test]
fn unordered_requests_from_several_connections_share_a_bounded_pool() {
    let server = ordered_server(2);
    let mut clients: Vec<Control> = (0..3).map(|_| open(&server)).collect();
    let mut sent = Vec::new();
    for client in &mut clients {
        sent.push(
            client
                .send_request("block", json!({"gate": "pool"}))
                .unwrap(),
        );
        sent.push(
            client
                .send_request("block", json!({"gate": "pool"}))
                .unwrap(),
        );
    }
    wait_until("the pool fills", || server.probe.running() == 2);
    let mut other = open(&server);
    let ordered = other
        .call("ordered.append", json!({"value": "jumped"}))
        .unwrap();
    assert!(ordered.get("error").is_none());
    assert_eq!(
        server.probe.running(),
        2,
        "the ordered request answered while the slow ones still run"
    );
    server.probe.open("pool");
    for (client, ids) in clients.iter_mut().zip(sent.chunks(2)) {
        for id in ids {
            client.response(id).unwrap();
        }
    }
    assert_eq!(server.probe.most_running.load(Ordering::SeqCst), 2);
}

#[test]
fn an_ordered_request_runs_normally_after_one_that_failed() {
    let server = ordered_server(2);
    let mut control = open(&server);
    let failed = control.call("ordered.fail", json!({})).unwrap();
    assert_eq!(failed["error"]["code"], "bad_request");
    let next = control
        .call("ordered.append", json!({"value": "after"}))
        .unwrap();
    assert_eq!(next["payload"]["value"], "after");
    assert_eq!(*server.probe.log.lock().unwrap(), vec!["after"]);
}

#[test]
fn a_panic_in_an_ordered_request_answers_internal_and_every_later_request_in_arrival_order() {
    let server = ordered_server(2);
    let mut control = open(&server);
    let panicked = control
        .send_request("ordered.panic", json!({"gate": "panic"}))
        .unwrap();
    let second = control
        .send_request("ordered.append", json!({"value": "b"}))
        .unwrap();
    let third = control
        .send_request("ordered.append", json!({"value": "c"}))
        .unwrap();
    wait_until("the panicking request starts", || {
        server.probe.ordered_started.load(Ordering::SeqCst) == 1
    });
    let queued = control.call("echo", json!({"queued": true})).unwrap();
    assert_eq!(queued["payload"]["queued"], true);
    server.probe.open("panic");
    let mut answered = Vec::new();
    for _ in 0..3 {
        match control.next_message() {
            Received::Json(message) => answered.push(message),
            other => panic!("an ordered request got no answer after the panic: {other:?}"),
        }
    }
    let ids: Vec<&str> = answered
        .iter()
        .map(|message| message["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [&panicked, &second, &third]);
    assert_eq!(
        answered[0]["error"],
        json!({"code": "internal", "message": "the server failed while answering this request", "status": 500})
    );
    assert_eq!(answered[1]["payload"]["value"], "b");
    assert_eq!(answered[2]["payload"]["value"], "c");
    let later = control
        .call("ordered.append", json!({"value": "d"}))
        .unwrap();
    assert_eq!(later["payload"]["value"], "d");
    assert_eq!(*server.probe.log.lock().unwrap(), vec!["b", "c", "d"]);
    assert_eq!(server.probe.ordered_most_running.load(Ordering::SeqCst), 1);
}

#[test]
fn a_panic_in_an_unordered_request_answers_internal_and_keeps_the_pool_worker() {
    let server = ordered_server(1);
    let mut control = open(&server);
    let panicked = control.call("panic", json!({})).unwrap();
    assert_eq!(panicked["error"]["code"], "internal");
    let blocked = control
        .send_request("block", json!({"gate": "worker"}))
        .unwrap();
    wait_until("the pool worker runs the next request", || {
        server.probe.running() == 1
    });
    let meanwhile = control
        .call("ordered.append", json!({"value": "meanwhile"}))
        .unwrap();
    assert_eq!(meanwhile["payload"]["value"], "meanwhile");
    server.probe.open("worker");
    assert_eq!(
        control.response(&blocked).unwrap()["payload"]["gate"],
        "worker"
    );
}

fn drop_and_wait(server: &Server, control: Control) {
    let id = control.client_id().to_string();
    control.into_socket().drop_without_close();
    wait_until("the server sees the dropped connection", || {
        !server.hub().connected_clients().contains(&id)
    });
}

#[test]
fn a_dropped_connection_resumes_within_the_grace_with_its_id_a_new_token_and_seq_from_one() {
    let server = default_server();
    let mut control = open(&server);
    control.call("emit", json!({"count": 2})).unwrap();
    assert_eq!(control.event().unwrap()["seq"], 1);
    assert_eq!(control.event().unwrap()["seq"], 2);
    let id = control.client_id().to_string();
    let token = control.reconnect_token().to_string();
    drop_and_wait(&server, control);

    let mut resumed = open_with(&server, &hello(1, 1, Some(&token)));
    assert_eq!(resumed.welcome["client"]["resumed"], true);
    assert_eq!(resumed.client_id(), id);
    assert_ne!(resumed.reconnect_token(), token);
    resumed.call("emit", json!({"count": 1})).unwrap();
    assert_eq!(resumed.event().unwrap()["seq"], 1);
    assert!(server.probe.ended.lock().unwrap().is_empty());
}

#[test]
fn a_token_presented_after_the_grace_opens_a_new_client() {
    let server = serve_api(
        ControlLimits {
            reconnect_grace: Duration::from_millis(100),
            ..ControlLimits::default()
        },
        History::shipped(),
    );
    let control = open(&server);
    let id = control.client_id().to_string();
    let token = control.reconnect_token().to_string();
    drop_and_wait(&server, control);
    std::thread::sleep(Duration::from_millis(400));
    let fresh = open_with(&server, &hello(1, 1, Some(&token)));
    assert_eq!(fresh.welcome["client"]["resumed"], false);
    assert_ne!(fresh.client_id(), id);
    assert_eq!(*server.probe.ended.lock().unwrap(), vec![id]);
}

#[test]
fn a_token_used_once_does_not_resume_again() {
    let server = default_server();
    let control = open(&server);
    let token = control.reconnect_token().to_string();
    drop_and_wait(&server, control);
    let resumed = open_with(&server, &hello(1, 1, Some(&token)));
    assert_eq!(resumed.welcome["client"]["resumed"], true);
    drop_and_wait(&server, resumed);
    let again = open_with(&server, &hello(1, 1, Some(&token)));
    assert_eq!(again.welcome["client"]["resumed"], false);
}

#[test]
fn a_connection_closed_with_a_close_frame_does_not_resume() {
    let server = default_server();
    let control = open(&server);
    let id = control.client_id().to_string();
    let token = control.reconnect_token().to_string();
    match control.close() {
        Received::Closed(_) | Received::Dropped => {}
        other => panic!("the close was not answered: {other:?}"),
    }
    let next = open_with(&server, &hello(1, 1, Some(&token)));
    assert_eq!(next.welcome["client"]["resumed"], false);
    assert_ne!(next.client_id(), id);
    assert_eq!(*server.probe.ended.lock().unwrap(), vec![id]);
}

fn rename(from: &str, to: &str, mut value: Value) -> Value {
    if let Some(fields) = value.as_object_mut()
        && let Some(moved) = fields.remove(from)
    {
        fields.insert(to.to_string(), moved);
    }
    value
}

fn up_label_to_name(_: &Layouts, method: &str, payload: Value) -> Value {
    if method == "demo.rename" || method == "demo.notify" {
        rename("label", "name", payload)
    } else {
        payload
    }
}

fn down_name_to_label(_: &Layouts, method: &str, result: Value) -> Value {
    if method == "demo.rename" {
        rename("name", "label", result)
    } else {
        result
    }
}

fn down_event_name_to_label(_: &Layouts, event: EventMessage) -> Option<EventMessage> {
    if event.kind != "demo.renamed" {
        return Some(event);
    }
    Some(EventMessage {
        payload: rename("name", "label", event.payload),
        ..event
    })
}

fn down_conflict_to_refused(method: &str, error: ErrorMessage) -> ErrorMessage {
    if method != "fail" || error.code != "conflict" {
        return error;
    }
    ErrorMessage {
        code: "refused".into(),
        message: "refused, as before".into(),
        status: 403,
        ..error
    }
}

fn test_history() -> History {
    History::new(
        1,
        1,
        vec![
            Revision {
                added_methods: &["demo.newer"],
                ..Revision::new(2)
            },
            Revision {
                up: up_label_to_name,
                down_result: down_name_to_label,
                down_error: down_conflict_to_refused,
                down_event: down_event_name_to_label,
                ..Revision::new(3)
            },
        ],
    )
    .unwrap()
}

fn down_ids_to_the_older_numbers(_: &Layouts, mut event: EventMessage) -> Option<EventMessage> {
    for id in ["workspace_id", "surface_id"] {
        if let Some(number) = event.payload[id].as_u64() {
            event.payload[id] = json!(number + 100);
        }
    }
    Some(event)
}

#[test]
fn an_older_client_reads_the_ids_of_a_dropped_event_rewritten_once() {
    let history = History::new(
        1,
        1,
        vec![Revision {
            down_event: down_ids_to_the_older_numbers,
            ..Revision::new(2)
        }],
    )
    .unwrap();
    let server = serve_api(ControlLimits::default(), history);
    let ids_read_at = |revision: u32, fill: usize| {
        let mut control = open_with(&server, &hello(revision, 1, None));
        let client = control.client_id().to_string();
        let payload = json!({"workspace_id": 1, "surface_id": 7, "fill": "x".repeat(fill)});
        server.hub().publish(&client, "test.tick", payload);
        let event = control.event().unwrap()["payload"].clone();
        let ids = ["workspace_id", "surface_id"].map(|id| event["payload"][id].as_u64());
        (event["type"].as_str().unwrap().to_string(), ids)
    };
    let too_large = 1024 * 1024;
    let current = [Some(1), Some(7)];
    let older = [Some(101), Some(107)];
    assert_eq!(ids_read_at(2, 0), ("test.tick".into(), current));
    assert_eq!(ids_read_at(2, too_large), ("event_dropped".into(), current));
    assert_eq!(ids_read_at(1, 0), ("test.tick".into(), older));
    assert_eq!(ids_read_at(1, too_large), ("event_dropped".into(), older));
}

#[test]
fn the_welcome_names_the_newest_revision_both_sides_speak() {
    let server = serve_api(ControlLimits::default(), test_history());
    let newest = open_with(&server, &hello(9, 1, None));
    assert_eq!(newest.welcome["api_revision"], 3);
    assert_eq!(newest.welcome["api_server_revision"], 3);
    assert_eq!(newest.welcome["api_min_revision"], 1);
    let older = open_with(&server, &hello(2, 2, None));
    assert_eq!(older.welcome["api_revision"], 2);
    let legacy = open_with(&server, &json!({"type": "hello", "api_revision": 1}));
    assert_eq!(legacy.welcome["api_revision"], 1);
}

#[test]
fn no_common_revision_closes_with_1008_naming_both_ranges() {
    let server = serve_api(ControlLimits::default(), test_history());
    match Control::open(server.path(), &hello(7, 5, None), TIMEOUT).unwrap() {
        Opened::Closed(Some((code, reason))) => {
            assert_eq!(code, CLOSE_POLICY);
            assert_eq!(
                reason,
                "no common API revision: the client speaks 5 to 7, the server speaks 1 to 3; update the server"
            );
        }
        _ => panic!("a hello with no common revision was not closed with 1008"),
    }
}

#[test]
fn a_method_newer_than_the_connection_revision_fails_revision_too_low() {
    let server = serve_api(ControlLimits::default(), test_history());
    let mut old = open_with(&server, &hello(1, 1, None));
    let refused = old.call("demo.newer", json!({})).unwrap();
    assert_eq!(refused["error"]["code"], "revision_too_low");
    assert_eq!(refused["error"]["status"], 400);
    let mut current = open_with(&server, &hello(3, 1, None));
    assert_eq!(
        current.call("demo.newer", json!({})).unwrap()["payload"]["ok"],
        true
    );
}

#[test]
fn an_older_client_has_its_arguments_rewritten_up_and_its_result_and_events_down() {
    let server = serve_api(ControlLimits::default(), test_history());
    let mut old = open_with(&server, &hello(2, 1, None));
    let renamed = old.call("demo.rename", json!({"label": "alpha"})).unwrap();
    assert_eq!(
        renamed["payload"]["label"], "alpha",
        "the result was rewritten down to the older field"
    );
    assert!(renamed["payload"].get("name").is_none());
    assert_eq!(
        renamed["payload"]["seen"],
        json!({"name": "alpha"}),
        "the server saw the argument rewritten up"
    );
    old.call("demo.notify", json!({"label": "beta"})).unwrap();
    let event = old.event().unwrap();
    assert_eq!(event["payload"]["payload"], json!({"label": "beta"}));

    let mut current = open_with(&server, &hello(3, 1, None));
    let direct = current
        .call("demo.rename", json!({"name": "gamma"}))
        .unwrap();
    assert_eq!(direct["payload"]["name"], "gamma");
    current
        .call("demo.notify", json!({"name": "delta"}))
        .unwrap();
    assert_eq!(
        current.event().unwrap()["payload"]["payload"],
        json!({"name": "delta"})
    );
}

#[test]
fn an_older_client_reads_the_old_code_and_status_where_a_new_one_replaced_it() {
    let server = serve_api(ControlLimits::default(), test_history());
    let mut old = open_with(&server, &hello(2, 1, None));
    assert_eq!(
        old.call("fail", json!({})).unwrap()["error"],
        json!({"code": "refused", "message": "refused, as before", "status": 403})
    );
    let mut current = open_with(&server, &hello(3, 1, None));
    assert_eq!(
        current.call("fail", json!({})).unwrap()["error"],
        json!({"code": "conflict", "message": "this call always fails", "status": 409})
    );
}

#[test]
fn an_older_client_never_sees_an_event_its_revision_lacks_nor_a_gap_in_the_sequence() {
    let history = History::new(
        1,
        1,
        vec![Revision {
            added_events: &["demo.appeared"],
            ..Revision::new(2)
        }],
    )
    .unwrap();
    let server = serve_api(ControlLimits::default(), history);
    let mut old = open_with(&server, &hello(1, 1, None));
    let mut current = open_with(&server, &hello(2, 1, None));
    let hub = server.hub();
    for client in [old.client_id(), current.client_id()] {
        hub.publish(client, "demo.known", json!({}));
        hub.publish(client, "demo.appeared", json!({}));
        hub.publish(client, "demo.known", json!({}));
    }
    let heard = |client: &mut Control, count: usize| {
        (0..count)
            .map(|_| {
                let event = client.event().unwrap();
                (event["seq"].clone(), event["payload"]["type"].clone())
            })
            .collect::<Vec<_>>()
    };
    let known = json!("demo.known");
    assert_eq!(
        heard(&mut old, 2),
        [(json!(1), known.clone()), (json!(2), known.clone())]
    );
    assert_eq!(
        heard(&mut current, 3),
        [
            (json!(1), known.clone()),
            (json!(2), json!("demo.appeared")),
            (json!(3), known)
        ]
    );
}

#[test]
fn server_restart_notice_only_for_no_overlap_or_an_unsupported_call() {
    use paneflow_wire::link::{Link, LinkEvent, LinkHello};
    let server = serve_api(
        ControlLimits::default(),
        History::new(1, 1, vec![]).unwrap(),
    );
    let mut hello = LinkHello::new("app", "test", "1");
    hello.history = History::new(2, 2, vec![]).unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    assert!(
        Link::open(server.path(), hello.clone(), move |_, event| send
            .send(event)
            .unwrap())
        .is_err()
    );
    assert_eq!(
        receive.recv_timeout(TIMEOUT).unwrap(),
        LinkEvent::NoCommonRevision
    );
    hello.history = test_history();
    let (link, events) = Link::open_with_channel(server.path(), hello).unwrap();
    assert!(matches!(
        events.recv_timeout(TIMEOUT).unwrap(),
        LinkEvent::Connected { .. }
    ));
    let sent = link.requests_sent();
    assert_eq!(
        link.call("demo.newer", json!({}), TIMEOUT)
            .unwrap_err()
            .code,
        "revision_too_low"
    );
    assert_eq!(
        events.recv_timeout(TIMEOUT).unwrap(),
        LinkEvent::RevisionTooLow { required: 2 }
    );
    assert_eq!(
        link.follow("demo.newer", json!({})).unwrap_err().code,
        "revision_too_low"
    );
    assert_eq!(
        events.recv_timeout(TIMEOUT).unwrap(),
        LinkEvent::RevisionTooLow { required: 2 }
    );
    assert_eq!(link.requests_sent(), sent);
    assert_eq!(
        link.call("demo.rename", json!({"name":"still here"}), TIMEOUT)
            .unwrap()["name"],
        "still here"
    );
    link.close();
}

#[test]
fn reconnect_orders_connected_before_the_waiting_calls_revision_notice() {
    use paneflow_wire::link::{Link, LinkEvent, LinkHello};
    let server = serve_api(
        ControlLimits::default(),
        History::new(1, 1, vec![]).unwrap(),
    );
    let mut hello = LinkHello::new("app", "test", "1");
    hello.history = test_history();
    let (link, events) = Link::open_with_channel(server.path(), hello).unwrap();
    assert!(matches!(
        events.recv_timeout(TIMEOUT).unwrap(),
        LinkEvent::Connected { .. }
    ));
    link.drop_connection_for_test();
    assert_eq!(
        events.recv_timeout(TIMEOUT).unwrap(),
        LinkEvent::Disconnected
    );
    assert_eq!(
        link.call("demo.newer", json!({}), TIMEOUT)
            .unwrap_err()
            .code,
        "revision_too_low"
    );
    let first = events.recv_timeout(TIMEOUT).unwrap();
    let second = events.recv_timeout(TIMEOUT).unwrap();
    link.close();
    assert!(
        matches!(first, LinkEvent::Connected { .. }),
        "{first:?} then {second:?}"
    );
    assert_eq!(second, LinkEvent::RevisionTooLow { required: 2 });
}

fn crowded_link(admitted: usize) -> (Server, paneflow_wire::link::Link) {
    use paneflow_wire::link::{Link, LinkHello};
    let server = serve_api(
        ControlLimits {
            pool_threads: admitted + 2,
            max_pending_per_connection: admitted,
            ..ControlLimits::default()
        },
        History::shipped(),
    );
    let link = Link::open(
        server.path(),
        LinkHello::new("app", "crowded", "1"),
        |_, _| {},
    )
    .unwrap();
    (server, link)
}

#[test]
fn the_welcome_advertises_how_many_requests_a_connection_may_leave_pending() {
    let server = serve_api(
        ControlLimits {
            max_pending_per_connection: 7,
            ..ControlLimits::default()
        },
        History::shipped(),
    );
    assert_eq!(open(&server).welcome["limits"]["max_pending_requests"], 7);
    assert_eq!(
        open(&default_server()).welcome["limits"]["max_pending_requests"],
        ControlLimits::default().max_pending_per_connection
    );
}

#[test]
fn a_link_holds_a_call_the_server_has_no_room_for_instead_of_having_it_refused() {
    let admitted = 3;
    let (server, link) = crowded_link(admitted);
    let blocked: Vec<_> = (0..admitted)
        .map(|_| {
            let link = link.clone();
            std::thread::spawn(move || link.call("block", json!({"gate": "full"}), TIMEOUT))
        })
        .collect();
    wait_until("every admitted call runs", || {
        server.probe.running() == admitted
    });
    let crowded = link
        .call("echo", json!({"crowded": true}), Duration::from_millis(300))
        .unwrap_err();
    assert_eq!(crowded.code, "timeout", "{crowded}");
    let waiting = {
        let link = link.clone();
        std::thread::spawn(move || link.call("echo", json!({"waited": true}), TIMEOUT))
    };
    server.probe.open("full");
    for call in blocked {
        assert_eq!(call.join().unwrap().unwrap()["gate"], "full");
    }
    assert_eq!(waiting.join().unwrap().unwrap()["waited"], true);
    link.close();
}

#[test]
fn a_call_the_link_gave_up_on_keeps_its_server_slot_until_the_server_answers() {
    let admitted = 2;
    let (server, link) = crowded_link(admitted);
    for _ in 0..admitted {
        let abandoned = link
            .call("block", json!({"gate": "late"}), Duration::from_millis(300))
            .unwrap_err();
        assert_eq!(abandoned.code, "timeout", "{abandoned}");
    }
    wait_until("the abandoned calls still run", || {
        server.probe.running() == admitted
    });
    let crowded = link
        .call("echo", json!({}), Duration::from_millis(300))
        .unwrap_err();
    assert_eq!(crowded.code, "timeout", "{crowded}");
    server.probe.open("late");
    assert_eq!(
        link.call("echo", json!({"freed": true}), TIMEOUT).unwrap()["freed"],
        true
    );
    link.close();
}

fn total_capacity_taken() -> (Server, Control, String) {
    let server = serve_api(
        ControlLimits {
            max_pending_total: 1,
            ..ControlLimits::default()
        },
        History::shipped(),
    );
    let mut holder = open(&server);
    let held = holder
        .send_request("block", json!({"gate": "total"}))
        .unwrap();
    wait_until("the only slot is taken", || server.probe.running() == 1);
    (server, holder, held)
}

#[test]
fn a_refusal_for_capacity_names_the_busy_reason() {
    let (server, mut holder, held) = total_capacity_taken();
    let refused = open(&server).call("echo", json!({})).unwrap();
    assert_eq!(refused["error"]["code"], "refused", "{refused}");
    assert_eq!(refused["error"]["data"]["reason"], "busy", "{refused}");
    server.probe.open("total");
    assert_eq!(holder.response(&held).unwrap()["payload"]["gate"], "total");
}

#[test]
fn a_link_sends_a_call_refused_for_capacity_again_until_the_server_has_room() {
    use paneflow_wire::link::{Link, LinkHello};
    let (server, mut holder, held) = total_capacity_taken();
    let link = Link::open(
        server.path(),
        LinkHello::new("app", "refused", "1"),
        |_, _| {},
    )
    .unwrap();
    let waiting = {
        let link = link.clone();
        std::thread::spawn(move || link.call("echo", json!({"retried": true}), TIMEOUT))
    };
    wait_until("the refused call is sent again", || {
        link.requests_sent() >= 2
    });
    server.probe.open("total");
    assert_eq!(holder.response(&held).unwrap()["payload"]["gate"], "total");
    assert_eq!(waiting.join().unwrap().unwrap()["retried"], true);
    link.close();
}

#[test]
fn a_link_returns_the_capacity_refusal_once_the_call_deadline_passes() {
    use paneflow_wire::link::{Link, LinkHello};
    let (server, mut holder, held) = total_capacity_taken();
    let link = Link::open(
        server.path(),
        LinkHello::new("app", "refused", "1"),
        |_, _| {},
    )
    .unwrap();
    let refused = link
        .call("echo", json!({}), Duration::from_secs(2))
        .unwrap_err();
    assert_eq!(refused.code, "refused", "{refused}");
    assert_eq!(refused.reason(), Some("busy"), "{refused}");
    assert!(refused.is_capacity_refusal(), "{refused}");
    assert!(
        link.requests_sent() >= 2,
        "the link never sent the call again"
    );
    server.probe.open("total");
    assert_eq!(holder.response(&held).unwrap()["payload"]["gate"], "total");
    link.close();
}

#[test]
fn a_link_reports_a_timeout_when_the_call_sent_again_is_admitted_but_stays_unanswered() {
    use paneflow_wire::link::{Link, LinkHello};
    let server = default_server();
    let link = Link::open(
        server.path(),
        LinkHello::new("app", "unanswered", "1"),
        |_, _| {},
    )
    .unwrap();
    let unanswered = link
        .call(
            "refuse.once",
            json!({"gate": "silent"}),
            Duration::from_secs(2),
        )
        .unwrap_err();
    assert_eq!(link.requests_sent(), 2);
    assert_eq!(
        server.probe.running(),
        1,
        "the server still runs the call the link sent again"
    );
    assert_eq!(unanswered.code, "timeout", "{unanswered}");
    assert!(
        !unanswered.is_capacity_refusal(),
        "a caller could repeat a call that is still running: {unanswered}"
    );
    server.probe.open("silent");
    link.close();
}
