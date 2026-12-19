#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[allow(clippy::unwrap_in_result)]
mod common;

use std::io;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{TIMEOUT, default_server, endpoint, listen};
use paneflow_wire::client::{Control, Opened, call_once, hello};
use paneflow_wire::data::{
    DATA_PATH, DataStream, Handshake, TERMINAL_SUBPROTOCOL, Ticket, Welcome,
};
use paneflow_wire::link::{Link, LinkEvent, LinkHello};
use paneflow_wire::transport::RemoteStream;
use paneflow_wire::ws::{Message, MessageRead};
use paneflow_wire::{
    CALL_PATH, CONTROL_PATH, CONTROL_SUBPROTOCOL, Duplex, Endpoint, FrontDoor, FrontDoorLimits,
};
use serde_json::json;

struct TestStream {
    input: Mutex<Receiver<Option<u8>>>,
    cancel: Sender<Option<u8>>,
    output: Sender<Option<u8>>,
    entered: Option<Sender<()>>,
}

impl RemoteStream for TestStream {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let input = self
            .input
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entered) = &self.entered {
            entered.send(()).map_err(|_| io::ErrorKind::BrokenPipe)?;
        }
        match input.recv_timeout(timeout) {
            Ok(Some(byte)) => {
                buffer[0] = byte;
                Ok(1)
            }
            Ok(None) => Ok(0),
            Err(_) => Err(io::ErrorKind::TimedOut.into()),
        }
    }

    fn send_all(&self, payload: &[u8], _: Duration) -> io::Result<()> {
        for &byte in payload {
            self.output
                .send(Some(byte))
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
        }
        Ok(())
    }

    fn break_off(&self) {
        let _ = self.cancel.send(None);
        let _ = self.output.send(None);
    }
}

impl Drop for TestStream {
    fn drop(&mut self) {
        self.break_off();
    }
}

fn pair() -> (TestStream, TestStream) {
    let (a, first) = channel();
    let (b, second) = channel();
    (
        TestStream {
            input: Mutex::new(first),
            cancel: a.clone(),
            output: b.clone(),
            entered: None,
        },
        TestStream {
            input: Mutex::new(second),
            cancel: b,
            output: a,
            entered: None,
        },
    )
}

#[test]
fn a_pending_read_allows_writing_and_cancellation() {
    let (mut client, server) = pair();
    let (entered, reading) = channel();
    client.entered = Some(entered);
    let (mut recv, mut send) = Duplex::remote(client).split();
    let reader = std::thread::spawn(move || recv.recv(&mut [0], Instant::now() + TIMEOUT));
    reading.recv_timeout(TIMEOUT).unwrap();
    send.send_all(b"x", TIMEOUT).unwrap();
    let mut byte = [0];
    assert_eq!(server.recv(&mut byte, TIMEOUT).unwrap(), 1);
    assert_eq!(&byte, b"x");
    send.peer().break_off();
    assert_eq!(reader.join().unwrap().unwrap(), 0);
    assert!(send.send_all(b"x", TIMEOUT).is_err());
}

#[test]
fn a_local_peer_that_never_reads_or_answers_times_out_on_every_platform() {
    let endpoint = endpoint();
    let held = Arc::new(Mutex::new(Vec::new()));
    let holder = Arc::clone(&held);
    listen(&endpoint.path, move |stream| {
        holder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(stream);
    });
    let patience = Duration::from_millis(200);
    let unanswered = match Control::open(endpoint.path.as_path(), &hello(1, 1, None), patience) {
        Ok(_) => panic!("a peer that never answers cannot open a control link"),
        Err(error) => error,
    };
    assert_eq!(unanswered.kind(), io::ErrorKind::TimedOut, "{unanswered}");

    let (_recv, mut send) = Duplex::connect(&endpoint.path, TIMEOUT).unwrap().split();
    let unread = send
        .send_all(&vec![0u8; 64 * 1024 * 1024], patience)
        .expect_err("a peer that never reads cannot take 64 MiB");
    assert_eq!(unread.kind(), io::ErrorKind::TimedOut, "{unread}");
}

#[test]
fn an_authority_cannot_add_headers_or_include_credentials() {
    for bad in ["", "host\r\nX: injected", "user@host", "host/path"] {
        assert!(Endpoint::remote::<TestStream>(bad, |_| unreachable!()).is_err());
    }
}

fn scripted_control(timeout: Duration) -> (Box<Control>, paneflow_wire::http::Upgrade) {
    let (connected, peer) = channel();
    let target = Endpoint::remote("test.example", move |_| {
        let (client, server) = pair();
        let connected = connected.clone();
        let door = FrontDoor::new(FrontDoorLimits::default()).websocket(
            CONTROL_PATH,
            CONTROL_SUBPROTOCOL,
            Arc::new(move |mut upgrade| {
                upgrade
                    .writer
                    .text(r#"{"type":"welcome"}"#, TIMEOUT)
                    .unwrap();
                connected.send(upgrade).unwrap();
            }),
        );
        std::thread::spawn(move || door.serve(Duplex::remote(server)));
        Ok(client)
    })
    .unwrap();
    let Opened::Welcome(client) = Control::open(target, &hello(1, 1, None), timeout).unwrap()
    else {
        panic!("missing welcome");
    };
    (client, peer.recv_timeout(TIMEOUT).unwrap())
}

#[test]
fn control_retries_an_expired_wait_after_receiving_its_reply_during_another_wait() {
    let (mut client, mut server) = scripted_control(Duration::from_secs(2));
    let first = client.send_request("echo", json!({})).unwrap();
    let second = client.send_request("echo", json!({})).unwrap();
    assert_eq!(
        client.response(&first).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    for _ in 2..64 {
        client.send_request("echo", json!({})).unwrap();
    }
    assert_eq!(
        client.send_request("echo", json!({})).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    for (id, payload) in [(&first, 1), (&second, 2)] {
        server
            .writer
            .text(
                &json!({"type":"response","id":id,"payload":payload}).to_string(),
                TIMEOUT,
            )
            .unwrap();
    }
    drop(server);
    assert_eq!(client.response(&second).unwrap()["payload"], 2);
    assert_eq!(client.response(&first).unwrap()["payload"], 1);
}

#[test]
fn control_releases_an_expired_call_slot_and_ignores_its_late_reply() {
    let (mut client, mut server) = scripted_control(Duration::from_secs(2));
    for _ in 0..63 {
        client.send_request("echo", json!({})).unwrap();
    }
    assert_eq!(
        client.call("echo", json!({})).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    let read = |peer: &mut paneflow_wire::http::Upgrade| {
        let MessageRead::Message(Message::Text(text)) =
            peer.reader.read(1024, Instant::now() + TIMEOUT).unwrap()
        else {
            panic!("expected a control message");
        };
        serde_json::from_str::<serde_json::Value>(&text).unwrap()
    };
    assert_eq!(read(&mut server)["type"], "hello");
    for _ in 0..63 {
        assert_eq!(read(&mut server)["type"], "request");
    }
    let expired = read(&mut server);
    for id in [expired["id"].clone(), json!("r65")] {
        server
            .writer
            .text(
                &json!({"type":"response","id":id,"payload":"stale"}).to_string(),
                TIMEOUT,
            )
            .unwrap();
    }
    let responder = std::thread::spawn(move || {
        let request = read(&mut server);
        assert_eq!(request["type"], "request");
        server
            .writer
            .text(
                &json!({"type":"response","id":request["id"],"payload":"fresh"}).to_string(),
                TIMEOUT,
            )
            .unwrap();
    });
    let response = client.call("echo", json!({})).unwrap();
    responder.join().unwrap();
    assert_eq!(response["payload"], "fresh");
}

#[test]
fn control_delivers_reordered_responses_once_and_keeps_interleaved_events() {
    let (mut client, mut server) = scripted_control(TIMEOUT);
    let first = client.send_request("echo", json!({})).unwrap();
    client
        .send_request_with_id("second", "echo", json!({}))
        .unwrap();
    for message in [
        json!({"type":"event","seq":1}),
        json!({"type":"response","id":"second","payload":2}),
        json!({"type":"response","id":"second","payload":99}),
        json!({"type":"response","id":"future","payload":99}),
        json!({"type":"event","seq":2}),
        json!({"type":"response","id":first,"payload":1}),
        json!({"type":"response","id":"second","payload":99}),
    ] {
        server.writer.text(&message.to_string(), TIMEOUT).unwrap();
    }
    assert_eq!(client.response(&first).unwrap()["payload"], 1);
    assert_eq!(client.event().unwrap()["seq"], 1);
    assert_eq!(client.event().unwrap()["seq"], 2);
    client
        .send_request_with_id("future", "echo", json!({}))
        .unwrap();
    server
        .writer
        .text(r#"{"type":"response","id":"future","payload":3}"#, TIMEOUT)
        .unwrap();
    server
        .writer
        .text(r#"{"type":"event","seq":3}"#, TIMEOUT)
        .unwrap();
    drop(server);
    assert_eq!(client.response("second").unwrap()["payload"], 2);
    assert!(client.response("second").is_err());
    assert_eq!(client.event().unwrap()["seq"], 3);
    assert_eq!(client.response("future").unwrap()["payload"], 3);
    assert!(client.response("second").is_err());
}

fn exercise(remote: bool) {
    let server = default_server();
    let ticket = Ticket::random();
    let door = server
        .api
        .front_door(FrontDoorLimits::default())
        .websocket_any_subprotocol(
            DATA_PATH,
            Arc::new(move |mut upgrade| {
                let Ok(MessageRead::Message(Message::Binary(bytes))) =
                    upgrade.reader.read(1024, Instant::now() + TIMEOUT)
                else {
                    panic!("expected a data handshake");
                };
                let nonce = match Handshake::parse(&bytes).unwrap() {
                    Handshake::Hello { ticket: received } if received == ticket => 1,
                    Handshake::Resume { token, count: 0 } if token == ticket => 2,
                    other => panic!("unexpected handshake {other:?}"),
                };
                upgrade
                    .writer
                    .binary(
                        &Welcome {
                            token: ticket,
                            resume_window_ms: 5000,
                            nonce,
                        }
                        .encode(),
                        TIMEOUT,
                    )
                    .unwrap();
            }),
        );
    let (observed, requests) = channel();
    let serve = Arc::new(move |mut duplex: Duplex| {
        #[cfg(windows)]
        let local = duplex.peer().pipe_handle().is_some();
        #[cfg(unix)]
        let local = duplex.peer().socket_fd().is_some();
        assert_eq!(local, !remote);
        let mut bytes = Vec::new();
        let deadline = Instant::now() + TIMEOUT;
        while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
            let mut chunk = [0; 1024];
            let n = duplex.recv_half().recv(&mut chunk, deadline).unwrap();
            assert_ne!(n, 0);
            bytes.extend_from_slice(&chunk[..n]);
        }
        observed.send(bytes.clone()).unwrap();
        duplex.recv_half().unread(bytes);
        door.serve(duplex);
    });
    let local = endpoint();
    let target = if remote {
        Endpoint::remote("test.example:443", move |_| {
            let (client, server) = pair();
            let serve = Arc::clone(&serve);
            std::thread::spawn(move || serve(Duplex::remote(server)));
            Ok(client)
        })
        .unwrap()
    } else {
        listen(&local.path, move |stream| {
            serve(Duplex::accepted(stream, Vec::new()).unwrap())
        });
        Endpoint::from(&local.path)
    };
    assert_eq!(
        target.local_path(),
        (!remote).then_some(local.path.as_path())
    );
    let response = call_once(
        &target,
        &json!({"method":"echo","payload":{"n":1}}),
        TIMEOUT,
    )
    .unwrap();
    assert_eq!(response.json().unwrap()["payload"]["n"], 1);
    let (link, events) =
        Link::open_with_channel(target, LinkHello::new("cli", "test", "1")).unwrap();
    assert!(matches!(
        events.recv_timeout(TIMEOUT).unwrap(),
        LinkEvent::Connected { .. }
    ));
    link.drop_connection_for_test();
    assert_eq!(
        events.recv_timeout(TIMEOUT).unwrap(),
        LinkEvent::Disconnected
    );
    assert!(matches!(
        events.recv_timeout(TIMEOUT).unwrap(),
        LinkEvent::Connected { .. }
    ));
    assert_eq!(link.call("echo", json!({"n":2}), TIMEOUT).unwrap()["n"], 2);
    let data = DataStream::hello(link.endpoint(), TERMINAL_SUBPROTOCOL, ticket, TIMEOUT).unwrap();
    assert_eq!(data.nonce(), 1);
    let resumed = DataStream::resume(
        link.endpoint(),
        TERMINAL_SUBPROTOCOL,
        data.token(),
        0,
        TIMEOUT,
    )
    .unwrap();
    assert_eq!(resumed.nonce(), 2);
    link.close();
    let authority = if remote {
        "test.example:443"
    } else {
        "paneflow"
    };
    for (method, path) in [
        ("POST", CALL_PATH),
        ("GET", CONTROL_PATH),
        ("GET", CONTROL_PATH),
        ("GET", DATA_PATH),
        ("GET", DATA_PATH),
    ] {
        let bytes = requests.recv_timeout(TIMEOUT).unwrap();
        assert!(
            bytes.starts_with(
                format!("{method} {path} HTTP/1.1\r\nHost: {authority}\r\n").as_bytes()
            )
        );
    }
}

#[test]
fn local_calls_control_reconnect_and_data_share_the_local_endpoint() {
    exercise(false);
}

#[test]
fn remote_calls_control_reconnect_and_data_share_the_selected_authority() {
    exercise(true);
}
