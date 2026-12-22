#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{TIMEOUT, default_server, endpoint, listen};
use paneflow_wire::client::{Control, Opened, call_once, hello};
use paneflow_wire::data::{
    DATA_PATH, DataStream, Handshake, TERMINAL_SUBPROTOCOL, Ticket, Welcome,
};
use paneflow_wire::link::{DISCONNECTED, Link, LinkEvent, LinkHello};
use paneflow_wire::transport::{RemoteStream, TcpLink};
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
                    Handshake::Hello {
                        ticket: received, ..
                    } if received == ticket => 1,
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
        let local = duplex.peer().with_pipe_handle(|_| ()).is_some();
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

const CUT_PAYLOAD: usize = 4 * 1024 * 1024;
const CUT_TCP_PAYLOAD: usize = 32 * 1024 * 1024;
const CUT_BYTE: u8 = 7;
const AFTER_THE_CUT: &[u8] = b"after the cut";

fn local_pair() -> (Duplex, Duplex) {
    let endpoint = endpoint();
    let (accepted, streams) = channel();
    let accepted = Mutex::new(accepted);
    listen(&endpoint.path, move |stream| {
        let _ = accepted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .send(stream);
    });
    let client = Duplex::connect(&endpoint.path, TIMEOUT).unwrap();
    let server = Duplex::accepted(streams.recv_timeout(TIMEOUT).unwrap(), Vec::new()).unwrap();
    (client, server)
}

#[cfg(unix)]
fn within_the_test_deadline<T: Send + 'static>(
    what: &str,
    step: impl FnOnce() -> T + Send + 'static,
) -> T {
    use std::sync::mpsc::RecvTimeoutError;
    let (done, finished) = channel();
    let step = std::thread::spawn(move || {
        let _ = done.send(step());
    });
    match finished.recv_timeout(TIMEOUT * 2) {
        Ok(outcome) => outcome,
        Err(RecvTimeoutError::Timeout) => panic!("{what} never returned"),
        Err(RecvTimeoutError::Disconnected) => match step.join() {
            Err(panic) => std::panic::resume_unwind(panic),
            Ok(()) => panic!("{what} ended without an outcome"),
        },
    }
}

fn drain_after(
    release: Receiver<()>,
    mut read: impl FnMut(&mut [u8]) -> io::Result<usize> + Send + 'static,
) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        release.recv_timeout(TIMEOUT).unwrap();
        let mut received = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        while let Ok(read) = read(&mut chunk) {
            if read == 0 {
                break;
            }
            received.extend_from_slice(&chunk[..read]);
        }
        received
    })
}

fn drain_slowly(
    released: Receiver<()>,
    mut read: impl FnMut(&mut [u8]) -> io::Result<usize> + Send + 'static,
) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut received = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let _ = released.recv_timeout(Duration::from_millis(25));
            match read(&mut chunk) {
                Ok(0) | Err(_) => return received,
                Ok(read) => received.extend_from_slice(&chunk[..read]),
            }
        }
    })
}

fn assert_a_cut_send_breaks_the_link(
    payload: usize,
    mut send: paneflow_wire::transport::SendHalf,
    recv: paneflow_wire::transport::RecvHalf,
    release: Sender<()>,
    drained: std::thread::JoinHandle<Vec<u8>>,
) {
    let peer = send.peer();
    let cut = send
        .send_all(&vec![CUT_BYTE; payload], Duration::from_millis(200))
        .expect_err("a payload the peer does not read in time is cut short");
    assert_eq!(cut.kind(), io::ErrorKind::TimedOut, "{cut}");
    assert!(peer.is_broken(), "a message cut short left the link open");
    let _ = release.send(());
    let after = send
        .send_all(AFTER_THE_CUT, TIMEOUT)
        .expect_err("a link broken inside a message takes no further message");
    assert_eq!(after.kind(), io::ErrorKind::BrokenPipe, "{after}");
    drop((send, recv, peer));
    let received = drained.join().unwrap();
    assert!(received.len() < payload, "{} bytes", received.len());
    assert!(
        received.iter().all(|&byte| byte == CUT_BYTE),
        "the peer received bytes after the cut"
    );
}

#[test]
fn a_local_send_cut_short_by_its_deadline_breaks_the_link() {
    let (client, server) = local_pair();
    let (recv, send) = client.split();
    let (mut server, _) = server.split();
    let (release, released) = channel();
    let drained = drain_after(released, move |chunk| {
        server.recv(chunk, Instant::now() + TIMEOUT)
    });
    assert_a_cut_send_breaks_the_link(CUT_PAYLOAD, send, recv, release, drained);
}

#[test]
fn a_local_send_stops_at_its_deadline_while_the_peer_keeps_reading_slowly() {
    let (client, server) = local_pair();
    let (recv, send) = client.split();
    let (mut server, _) = server.split();
    let (release, released) = channel();
    let drained = drain_slowly(released, move |chunk| {
        server.recv(chunk, Instant::now() + TIMEOUT)
    });
    assert_a_cut_send_breaks_the_link(CUT_PAYLOAD, send, recv, release, drained);
}

fn tcp_pair() -> (TcpLink, std::net::TcpStream) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    server.set_read_timeout(Some(TIMEOUT)).unwrap();
    (TcpLink::new(client).unwrap(), server)
}

#[test]
fn a_tcp_send_cut_short_by_its_deadline_breaks_the_link() {
    let (client, mut server) = tcp_pair();
    let (recv, send) = Duplex::remote(client).split();
    let (release, released) = channel();
    let drained = drain_after(released, move |chunk| io::Read::read(&mut server, chunk));
    assert_a_cut_send_breaks_the_link(CUT_TCP_PAYLOAD, send, recv, release, drained);
}

#[test]
fn a_tcp_send_stops_at_its_deadline_while_the_peer_keeps_reading_slowly() {
    let (client, mut server) = tcp_pair();
    let (recv, send) = Duplex::remote(client).split();
    let (release, released) = channel();
    let drained = drain_slowly(released, move |chunk| io::Read::read(&mut server, chunk));
    assert_a_cut_send_breaks_the_link(CUT_TCP_PAYLOAD, send, recv, release, drained);
}

#[test]
fn a_tcp_link_without_time_left_moves_no_byte() {
    let (client, mut server) = tcp_pair();
    let unsent = client.send_all(b"late", Duration::ZERO).unwrap_err();
    assert_eq!(unsent.kind(), io::ErrorKind::TimedOut, "{unsent}");
    client.send_all(b"sent", TIMEOUT).unwrap();
    let mut arrived = [0u8; 4];
    io::Read::read_exact(&mut server, &mut arrived).unwrap();
    assert_eq!(&arrived, b"sent");

    let unread = client.recv(&mut arrived, Duration::ZERO).unwrap_err();
    assert_eq!(unread.kind(), io::ErrorKind::TimedOut, "{unread}");
    let unread = client
        .recv(&mut arrived, Duration::from_millis(50))
        .unwrap_err();
    assert_eq!(unread.kind(), io::ErrorKind::TimedOut, "{unread}");
    io::Write::write_all(&mut server, b"next").unwrap();
    let mut read = 0;
    while read < arrived.len() {
        read += client.recv(&mut arrived[read..], TIMEOUT).unwrap();
    }
    assert_eq!(&arrived, b"next");
}

#[test]
fn a_tcp_client_that_pauses_while_reading_gets_its_whole_reply() {
    const BODY: usize = 16 * 1024 * 1024;
    const PAUSE: Duration = Duration::from_secs(6);
    let (link, mut client) = tcp_pair();
    let door = FrontDoor::new(FrontDoorLimits::default()).get(
        "/api/large",
        Arc::new(|_, _| paneflow_wire::http::Page {
            status: 200,
            content_type: "text/plain",
            body: vec![CUT_BYTE; BODY],
        }),
    );
    let server = std::thread::spawn(move || door.serve(Duplex::remote(link)));
    io::Write::write_all(
        &mut client,
        b"GET /api/large HTTP/1.1\r\nHost: paneflow\r\n\r\n",
    )
    .unwrap();
    std::thread::sleep(PAUSE);
    let mut reply = Vec::new();
    let ended = io::Read::read_to_end(&mut client, &mut reply);
    let head = reply
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("the reply has a head");
    assert_eq!(reply.len() - head - 4, BODY, "{ended:?}");
    drop(client);
    server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn a_local_send_that_times_out_before_its_first_byte_keeps_the_link() {
    let (client, server) = local_pair();
    let (_recv, mut send) = client.split();
    let (mut server, _) = server.split();
    let peer = send.peer();
    let patience = Duration::from_millis(200);
    let (mut send, filled, full) = within_the_test_deadline("filling the socket", move || {
        let mut filled = 0usize;
        loop {
            match send.send_all(&[CUT_BYTE], patience) {
                Ok(()) => filled += 1,
                Err(full) => return (send, filled, full),
            }
        }
    });
    assert_eq!(full.kind(), io::ErrorKind::TimedOut, "{full}");
    assert_ne!(filled, 0);
    let (mut send, unsent) = within_the_test_deadline("a send on a full socket", move || {
        let unsent = send.send_all(b"x", patience);
        (send, unsent)
    });
    let unsent = unsent.expect_err("a full socket cannot take one more byte");
    assert_eq!(unsent.kind(), io::ErrorKind::TimedOut, "{unsent}");
    assert!(
        !peer.is_broken(),
        "a send that wrote nothing broke the link"
    );
    let expected = filled + b"tail".len();
    let drained = std::thread::spawn(move || {
        let deadline = Instant::now() + TIMEOUT;
        let mut received = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        while received.len() < expected {
            let read = server.recv(&mut chunk, deadline).unwrap();
            assert_ne!(read, 0, "the link closed after {} bytes", received.len());
            received.extend_from_slice(&chunk[..read]);
        }
        received
    });
    let _send = within_the_test_deadline("a send on a drained socket", move || {
        send.send_all(b"tail", TIMEOUT).unwrap();
        send
    });
    let received = within_the_test_deadline("draining the socket", move || drained.join().unwrap());
    assert_eq!(received.len(), expected);
    assert!(received[..filled].iter().all(|&byte| byte == CUT_BYTE));
    assert!(received.ends_with(b"tail"));
}

struct CutOnce {
    recv: Mutex<paneflow_wire::transport::RecvHalf>,
    send: Mutex<paneflow_wire::transport::SendHalf>,
    peer: paneflow_wire::Peer,
    cut_next: Arc<AtomicBool>,
}

impl RemoteStream for CutOnce {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.recv
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recv(buffer, Instant::now() + timeout)
    }

    fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()> {
        let mut send = self
            .send
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if payload.len() > 1 && self.cut_next.swap(false, Ordering::SeqCst) {
            send.send_all(&payload[..payload.len() / 2], timeout)?;
            return Err(io::ErrorKind::TimedOut.into());
        }
        send.send_all(payload, timeout)
    }

    fn break_off(&self) {
        self.peer.break_off();
    }
}

#[test]
fn a_link_whose_request_is_cut_short_drains_its_calls_and_reconnects_on_a_fresh_stream() {
    let server = default_server();
    let cut_next = Arc::new(AtomicBool::new(false));
    let opened = Arc::new(AtomicUsize::new(0));
    let path = server.path().to_path_buf();
    let target = {
        let cut_next = Arc::clone(&cut_next);
        let opened = Arc::clone(&opened);
        Endpoint::remote("cut.example", move |timeout| {
            let duplex = Duplex::connect(&path, timeout)?;
            opened.fetch_add(1, Ordering::SeqCst);
            let peer = duplex.peer();
            let (recv, send) = duplex.split();
            Ok(CutOnce {
                recv: Mutex::new(recv),
                send: Mutex::new(send),
                peer,
                cut_next: Arc::clone(&cut_next),
            })
        })
        .unwrap()
    };
    let (link, events) =
        Link::open_with_channel(target, LinkHello::new("cli", "cut", "1")).unwrap();
    assert!(matches!(
        events.recv_timeout(TIMEOUT).unwrap(),
        LinkEvent::Connected { .. }
    ));
    assert_eq!(
        link.call("echo", json!({"n": 1}), TIMEOUT).unwrap(),
        json!({"n": 1})
    );
    let waiting = {
        let link = link.clone();
        std::thread::spawn(move || link.call("block", json!({"gate": "cut"}), TIMEOUT))
    };
    common::wait_until("the blocking call runs", || server.probe.running() == 1);
    cut_next.store(true, Ordering::SeqCst);
    let cut = link
        .call("echo", json!({"n": 2}), TIMEOUT)
        .expect_err("a request cut short is not sent");
    assert_eq!(cut.code, DISCONNECTED, "{cut}");
    let drained = waiting
        .join()
        .unwrap()
        .expect_err("a call pending on the cut stream is answered");
    assert_eq!(drained.code, DISCONNECTED, "{drained}");
    assert_eq!(
        events.recv_timeout(TIMEOUT).unwrap(),
        LinkEvent::Disconnected
    );
    assert!(matches!(
        events.recv_timeout(TIMEOUT).unwrap(),
        LinkEvent::Connected { .. }
    ));
    assert_eq!(
        link.call("echo", json!({"n": 3}), TIMEOUT).unwrap(),
        json!({"n": 3})
    );
    assert_eq!(opened.load(Ordering::SeqCst), 2);
    server.probe.open("cut");
    let echoed: Vec<_> = server
        .probe
        .seen_payloads
        .lock()
        .unwrap()
        .iter()
        .filter(|payload| payload.get("n").is_some())
        .cloned()
        .collect();
    assert_eq!(echoed, [json!({"n": 1}), json!({"n": 3})]);
    link.close();
}
