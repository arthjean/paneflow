#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[allow(clippy::unwrap_in_result)]
mod common;

use std::io;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{TIMEOUT, default_server, endpoint, listen};
use paneflow_wire::client::call_once;
use paneflow_wire::data::{
    DATA_PATH, DataStream, Handshake, TERMINAL_SUBPROTOCOL, Ticket, Welcome,
};
use paneflow_wire::link::{Link, LinkEvent, LinkHello};
use paneflow_wire::transport::RemoteStream;
use paneflow_wire::ws::{Message, MessageRead};
use paneflow_wire::{CALL_PATH, CONTROL_PATH, Duplex, Endpoint, FrontDoorLimits};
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
fn an_authority_cannot_add_headers_or_include_credentials() {
    for bad in ["", "host\r\nX: injected", "user@host", "host/path"] {
        assert!(Endpoint::remote::<TestStream>(bad, |_| unreachable!()).is_err());
    }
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
