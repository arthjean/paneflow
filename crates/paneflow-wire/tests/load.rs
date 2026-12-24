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
use paneflow_api::history::{API_REVISION, History};
use paneflow_wire::Duplex;
use paneflow_wire::client::{Control, Opened, Received, hello};
use paneflow_wire::control::{CLOSE_PROTOCOL, CLOSE_TOO_LARGE};
use paneflow_wire::ws::{FrameRead, FrameReader, Message, MessageRead, WsError, frame};
use paneflow_wire::{COMPRESSION_THRESHOLD, CONTROL_PATH, CONTROL_SUBPROTOCOL, ControlLimits};
use serde_json::{Value, json};
use tungstenite::protocol::frame::coding::{Data, OpCode};

pub fn open(server: &Server, compression: bool) -> Control {
    let hello = hello(API_REVISION, 1, None);
    match Control::open_offering(server.path(), &hello, compression, TIMEOUT).unwrap() {
        Opened::Welcome(control) => *control,
        _ => panic!("the server refused the handshake"),
    }
}

fn serve(limits: ControlLimits) -> Server {
    serve_api(limits, History::shipped())
}

fn wait_for_pong(control: &mut Control, wanted: &[u8]) {
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        match control.socket().read_message(1 << 20, TIMEOUT).unwrap() {
            MessageRead::Message(Message::Pong(payload)) if payload == wanted => return,
            MessageRead::Message(Message::Ping(_) | Message::Pong(_)) => {}
            MessageRead::Message(other) => panic!("got {other:?} before the pong"),
            MessageRead::Idle | MessageRead::Eof => break,
        }
    }
    panic!("the server never answered the ping");
}

pub fn everything_sent_was_read(control: &mut Control) {
    control.socket().writer().ping(b"read", TIMEOUT).unwrap();
    wait_for_pong(control, b"read");
}

#[test]
fn past_the_request_limit_requests_wait_in_order_and_a_ping_or_another_client_is_still_answered() {
    let server = serve(ControlLimits {
        max_pending_requests: 3,
        ..ControlLimits::default()
    });
    let mut full = open(&server, false);
    let blocked: Vec<String> = (0..3)
        .map(|_| full.send_request("block", json!({"gate": "full"})).unwrap())
        .collect();
    let waiting: Vec<String> = ["a", "b", "c", "d", "e"]
        .iter()
        .map(|value| {
            full.send_request("ordered.append", json!({"value": value}))
                .unwrap()
        })
        .collect();
    everything_sent_was_read(&mut full);
    wait_until("the admitted requests run", || server.probe.running() == 3);
    assert_eq!(server.probe.ordered_started.load(Ordering::SeqCst), 0);

    let mut other = open(&server, false);
    let answered = other.call("echo", json!({"ok": true})).unwrap();
    assert_eq!(answered["payload"]["ok"], true);
    let ordered = other
        .call("ordered.append", json!({"value": "other"}))
        .unwrap();
    assert_eq!(ordered["payload"]["value"], "other");

    server.probe.open("full");
    for id in blocked.iter().chain(&waiting) {
        let answer = full.response(id).unwrap();
        assert!(answer.get("error").is_none(), "{answer}");
    }
    assert_eq!(
        *server.probe.log.lock().unwrap(),
        ["other", "a", "b", "c", "d", "e"]
    );
}

#[test]
fn past_the_byte_limit_a_request_waits_and_one_larger_than_the_limit_runs_alone() {
    let server = serve(ControlLimits {
        max_pending_bytes: 64 * 1024,
        ..ControlLimits::default()
    });
    let mut control = open(&server, false);
    let block = |gate: &str, size: usize| json!({"gate": gate, "fill": "x".repeat(size)});
    let first = control
        .send_request("block", block("first", 100 * 1024))
        .unwrap();
    let second = control
        .send_request("block", block("second", 40 * 1024))
        .unwrap();
    let third = control
        .send_request("block", block("second", 40 * 1024))
        .unwrap();
    everything_sent_was_read(&mut control);
    wait_until("the large request runs", || server.probe.running() == 1);
    server.probe.open("first");
    assert_eq!(
        control.response(&first).unwrap()["payload"]["gate"],
        "first"
    );
    wait_until("the next one runs", || server.probe.running() == 1);
    server.probe.open("second");
    for id in [second, third] {
        assert_eq!(control.response(&id).unwrap()["payload"]["gate"], "second");
    }
    assert_eq!(server.probe.most_running.load(Ordering::SeqCst), 1);
}

#[test]
fn a_read_that_waits_shows_life_and_outlives_the_keepalive() {
    let server = serve(ControlLimits {
        max_pending_requests: 1,
        read_ahead_bytes: 1,
        paused_read_sign_of_life: Duration::from_millis(50),
        ping_interval: Duration::from_millis(300),
        pong_timeout: Duration::from_millis(300),
        ..ControlLimits::default()
    });
    let mut control = open(&server, false);
    let blocked = control
        .send_request("block", json!({"gate": "paused"}))
        .unwrap();
    let waiting = control.send_request("echo", json!({"n": 1})).unwrap();
    wait_for_pong(&mut control, b"");
    let mut pings = 0;
    while pings < 8 {
        match control.socket().read_message(1 << 20, TIMEOUT).unwrap() {
            MessageRead::Message(Message::Ping(_)) => pings += 1,
            MessageRead::Message(Message::Pong(_)) => {}
            MessageRead::Message(other) => panic!("got {other:?} from a paused connection"),
            MessageRead::Idle | MessageRead::Eof => panic!("the paused connection went silent"),
        }
    }
    server.probe.open("paused");
    assert_eq!(
        control.response(&blocked).unwrap()["payload"]["gate"],
        "paused"
    );
    assert_eq!(control.response(&waiting).unwrap()["payload"]["n"], 1);
}

#[test]
fn clients_that_flood_the_server_leave_a_worker_to_every_other_client() {
    let server = serve(ControlLimits {
        calls_at_once: 2,
        ..ControlLimits::default()
    });
    let mut floods: Vec<(Control, Vec<String>)> = (0..3)
        .map(|_| {
            let mut client = open(&server, false);
            let sent = (0..6)
                .map(|_| {
                    client
                        .send_request("block", json!({"gate": "flood"}))
                        .unwrap()
                })
                .collect();
            (client, sent)
        })
        .collect();
    wait_until("every flood fills its share", || {
        server.probe.running() == 6
    });
    let mut other = open(&server, false);
    assert_eq!(
        other.call("echo", json!({"ok": true})).unwrap()["payload"]["ok"],
        true
    );
    assert_eq!(server.probe.most_running.load(Ordering::SeqCst), 6);
    server.probe.open("flood");
    for (client, sent) in &mut floods {
        for id in sent {
            assert_eq!(client.response(id).unwrap()["payload"]["gate"], "flood");
        }
    }
}

#[test]
fn a_client_slow_to_read_its_answers_gets_them_all_while_others_are_served() {
    let server = default_server();
    let mut slow = open(&server, false);
    let sent: Vec<String> = (0..48)
        .map(|_| {
            slow.send_request("big", json!({"size": 512 * 1024}))
                .unwrap()
        })
        .collect();
    wait_until("answers pile up", || {
        server.probe.big_answered.load(Ordering::SeqCst) >= 16
    });
    let mut other = open(&server, false);
    assert_eq!(
        other.call("echo", json!({"ok": true})).unwrap()["payload"]["ok"],
        true
    );
    for id in sent {
        let answer = slow.response(&id).unwrap();
        assert_eq!(
            answer["payload"]["fill"].as_str().map(str::len),
            Some(512 * 1024)
        );
    }
}

#[test]
fn closing_or_cutting_a_full_connection_leaves_nothing_behind() {
    let server = serve(ControlLimits {
        max_pending_requests: 1,
        ..ControlLimits::default()
    });
    let mut closed = open(&server, false);
    closed
        .send_request("ordered.append", json!({"value": "ran", "gate": "close"}))
        .unwrap();
    closed
        .send_request("ordered.append", json!({"value": "waited"}))
        .unwrap();
    let closed_id = closed.client_id().to_string();
    everything_sent_was_read(&mut closed);
    closed.socket().writer().close(1000, "", TIMEOUT).unwrap();
    server.probe.open("close");
    wait_until("the closed client ends", || {
        server.probe.ended.lock().unwrap().contains(&closed_id)
    });
    wait_until("the waiting request runs", || {
        *server.probe.log.lock().unwrap() == ["ran", "waited"]
    });

    let mut cut = open(&server, false);
    cut.send_request("block", json!({"gate": "cut"})).unwrap();
    cut.send_request("ordered.append", json!({"value": "never"}))
        .unwrap();
    everything_sent_was_read(&mut cut);
    let cut_id = cut.client_id().to_string();
    cut.into_socket().drop_without_close();
    wait_until("the server sees the cut", || {
        !server.hub().connected_clients().contains(&cut_id)
    });
    server.probe.open("cut");
    wait_until("the last call ends", || server.probe.running() == 0);
    assert_eq!(*server.probe.log.lock().unwrap(), ["ran", "waited"]);
}

fn conversation(control: &mut Control) -> Vec<Value> {
    let requests = [
        ("echo", json!({"fill": "é".repeat(40_000)})),
        ("echo", json!({"fill": "x"})),
        ("emit", json!({"count": 3, "size": 20_000})),
        ("emit", json!({"count": 1, "size": 0})),
        ("emit", json!({"count": 1, "size": 2 * 1024 * 1024})),
        ("fail", json!({})),
        ("prompt.wait", json!({"answer": "s".repeat(5_000)})),
        ("big", json!({"size": 900_000})),
        ("big", json!({"size": 2 * 1024 * 1024})),
    ];
    let mut heard = Vec::new();
    for (index, (method, payload)) in requests.into_iter().enumerate() {
        let id = format!("r{index}");
        control.send_request_with_id(&id, method, payload).unwrap();
        loop {
            match control.next_message() {
                Received::Json(message) => {
                    let answered = message["id"] == id.as_str();
                    heard.push(message);
                    if answered {
                        break;
                    }
                }
                other => panic!("{method} got {other:?}"),
            }
        }
    }
    heard
}

#[test]
fn a_client_with_compression_and_one_without_receive_the_same_messages() {
    let server = default_server();
    let compressed = conversation(&mut open(&server, true));
    assert_eq!(compressed.len(), 14);
    assert_eq!(compressed, conversation(&mut open(&server, false)));
}

fn asked_by_hand(server: &Server, offer: &str) -> (String, Vec<String>, Option<WsError>) {
    let (mut recv, mut send) = Duplex::connect(server.path(), TIMEOUT).unwrap().split();
    let request = format!(
        "GET {CONTROL_PATH} HTTP/1.1\r\nHost: paneflow\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: {CONTROL_SUBPROTOCOL}\r\n{offer}\r\n"
    );
    send.send_all(request.as_bytes(), TIMEOUT).unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        assert_eq!(recv.recv(&mut byte, Instant::now() + TIMEOUT).unwrap(), 1);
        head.push(byte[0]);
    }
    let mut writer =
        paneflow_wire::ws::MessageWriter::new(paneflow_wire::ws::FrameWriter::new(send, true));
    let mut reader = FrameReader::new(recv, false);
    let mut plain = Vec::new();
    let mut stopped = None;
    writer
        .text(&hello(API_REVISION, 1, None).to_string(), TIMEOUT)
        .unwrap();
    plain.extend(plain_message(&mut reader).ok());
    let long = "s".repeat(COMPRESSION_THRESHOLD);
    for (id, method, text) in [
        ("secret", "prompt.wait", long.as_str()),
        ("short", "echo", "s"),
        ("long", "echo", long.as_str()),
    ] {
        let request =
            json!({"type": "request", "id": id, "method": method, "payload": {"text": text}});
        writer.text(&request.to_string(), TIMEOUT).unwrap();
        writer.ping(id.as_bytes(), TIMEOUT).unwrap();
        match plain_message(&mut reader) {
            Ok(name) => plain.push(name),
            Err(error) => stopped = Some(error),
        }
    }
    let head = String::from_utf8(head).unwrap().to_ascii_lowercase();
    (head, plain, stopped)
}

fn plain_message(reader: &mut FrameReader) -> Result<String, WsError> {
    loop {
        match reader.read(1 << 20, Instant::now() + TIMEOUT) {
            Ok(FrameRead::Frame(frame)) if frame.header().opcode == OpCode::Data(Data::Text) => {
                let message: Value = serde_json::from_slice(&frame.into_payload()).unwrap();
                let name = message["id"].as_str().or(message["type"].as_str());
                return Ok(name.unwrap().to_owned());
            }
            Ok(FrameRead::Frame(_)) => {}
            Ok(FrameRead::Idle | FrameRead::Eof) => panic!("the server went silent"),
            Err(error) => return Err(error),
        }
    }
}

#[test]
fn only_a_long_message_without_a_secret_is_compressed_and_only_for_a_client_that_offers_it() {
    let server = serve(ControlLimits {
        calls_at_once: 1,
        ..ControlLimits::default()
    });
    let offer = "Sec-WebSocket-Extensions: permessage-deflate; client_max_window_bits\r\n";
    let (head, plain, stopped) = asked_by_hand(&server, offer);
    assert!(
        head.contains("sec-websocket-extensions: permessage-deflate; client_no_context_takeover; server_no_context_takeover\r\n"),
        "{head}"
    );
    assert_eq!(plain, ["welcome", "secret", "short"]);
    assert!(
        matches!(&stopped, Some(WsError::Protocol(reason)) if reason.contains("reserved bit")),
        "{stopped:?}"
    );
    for refused in [
        "",
        "Sec-WebSocket-Extensions: permessage-deflate; server_max_window_bits=10\r\n",
    ] {
        let (head, plain, stopped) = asked_by_hand(&server, refused);
        assert!(!head.contains("sec-websocket-extensions"), "{head}");
        assert_eq!(plain, ["welcome", "secret", "short", "long"]);
        assert!(stopped.is_none(), "{stopped:?}");
    }
}

fn close_code(control: &mut Control) -> u16 {
    loop {
        match control.next_message() {
            Received::Json(_) => {}
            Received::Closed(Some((code, _))) => return code,
            other => panic!("expected a close frame, got {other:?}"),
        }
    }
}

#[test]
fn a_small_frame_that_inflates_past_the_message_limit_closes_the_connection() {
    let server = default_server();
    let mut control = open(&server, true);
    control
        .send_request("echo", json!({"fill": "x".repeat(4 * 1024 * 1024)}))
        .unwrap();
    assert_eq!(close_code(&mut control), CLOSE_TOO_LARGE);
    assert!(server.probe.seen_payloads.lock().unwrap().is_empty());
}

fn deflated(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() + 64);
    flate2::Compress::new(flate2::Compression::fast(), false)
        .compress_vec(text.as_bytes(), &mut out, flate2::FlushCompress::Sync)
        .unwrap();
    out.truncate(out.len() - 4);
    out
}

fn send_fragments(control: &mut Control, text: &str, rsv1: [bool; 2]) {
    let whole = deflated(text);
    let (head, tail) = whole.split_at(whole.len() / 2);
    let writer = control.socket().writer();
    for (index, part) in [head, tail].into_iter().enumerate() {
        let kind = if index == 0 {
            Data::Text
        } else {
            Data::Continue
        };
        let mut part = frame(OpCode::Data(kind), index == 1, part.to_vec());
        part.header_mut().rsv1 = rsv1[index];
        writer.frames().write(part, TIMEOUT).unwrap();
        if index == 0 {
            writer.ping(b"between", TIMEOUT).unwrap();
        }
    }
}

#[test]
fn a_compressed_message_may_come_in_fragments_marked_on_the_first_one_only() {
    let server = default_server();
    let request = json!({"type": "request", "id": "f", "method": "echo", "payload": {"fill": "z".repeat(2_000)}})
        .to_string();
    let mut control = open(&server, true);
    send_fragments(&mut control, &request, [true, false]);
    match control.next_message() {
        Received::Json(answer) => assert_eq!(
            answer["payload"]["fill"].as_str().map(str::len),
            Some(2_000)
        ),
        other => panic!("no answer: {other:?}"),
    }
    send_fragments(&mut control, &request, [true, true]);
    assert_eq!(close_code(&mut control), CLOSE_PROTOCOL);
    let mut plain = open(&server, false);
    send_fragments(&mut plain, &request, [true, false]);
    assert_eq!(close_code(&mut plain), CLOSE_PROTOCOL);
}

#[test]
fn an_answer_to_a_person_passes_the_calls_that_wait() {
    let server = serve(ControlLimits {
        calls_at_once: 2,
        max_pending_requests: 4,
        ..ControlLimits::default()
    });
    let mut control = open(&server, false);
    let waiting: Vec<String> = (0..6)
        .map(|_| {
            control
                .send_request("block", json!({"gate": "person"}))
                .unwrap()
        })
        .collect();
    wait_until("the waiting calls run", || server.probe.running() == 2);
    let replied = control
        .call("prompt.reply", json!({"cancel": true}))
        .unwrap();
    assert_eq!(replied["payload"]["cancel"], true);
    assert_eq!(server.probe.running(), 2);
    server.probe.open("person");
    for id in waiting {
        assert!(control.response(&id).unwrap().get("error").is_none());
    }
}

#[test]
fn a_client_that_keeps_to_the_byte_limit_is_read_to_the_end_while_its_calls_wait() {
    let server = default_server();
    let mut control = open(&server, false);
    let fill = "x".repeat(1_000_000);
    for _ in 0..16 {
        control
            .send_request("block", json!({"gate": "full", "fill": fill}))
            .unwrap();
    }
    everything_sent_was_read(&mut control);
    server.probe.open("full");
}
