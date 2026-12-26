use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use paneflow_api::history::API_REVISION;
use paneflow_api::methods::surface_type::{SurfaceType, SurfaceVariant};
use paneflow_host::server::{RemoteAccess, remote_front_door};
use paneflow_serve::Launching;
use paneflow_serve::registry::ServeError;
use paneflow_serve::surface_types::{RunningSurface, Starting, SurfaceDriver, SurfaceStream};
use paneflow_wire::bytes::{
    self, BYTES_SUBPROTOCOL, ByteStream, CLOSE_POLICY, EndCode, SMALLEST_WINDOW,
};
use paneflow_wire::client::{Control, Opened, Received, Socket, call_once};
use paneflow_wire::data::{
    DataStream, Handshake, OpenError, REJECT, Reject, StreamRead, TERMINAL_SUBPROTOCOL, Ticket,
    WELCOME_BYTES, Welcome,
};
use paneflow_wire::transport::TcpLink;
use paneflow_wire::ws::{Message, MessageRead};
use paneflow_wire::{Duplex, Endpoint};
use serde_json::{Value, json};

use crate::cutting_link::{Cut, Cuts};
use crate::support::{self, Client};

pub(crate) const WAIT: Duration = Duration::from_secs(60);
const HUNDRED_MIB: u64 = 100 * 1024 * 1024;

type Seen = Arc<Mutex<Vec<(String, EndCode)>>>;

#[derive(Clone, Default)]
struct Pipe {
    seen: Seen,
}

impl SurfaceDriver for Pipe {
    fn describe(&self) -> SurfaceType {
        SurfaceType {
            name: "pipe".into(),
            variants: vec![SurfaceVariant {
                name: "plain".into(),
                variant: "pipe.plain".into(),
                ..SurfaceVariant::default()
            }],
            ..SurfaceType::default()
        }
    }

    fn start(&self, _: Starting) -> Result<Arc<dyn RunningSurface>, ServeError> {
        Ok(Arc::new(self.clone()))
    }
}

impl RunningSurface for Pipe {
    fn stream(&self, stream: SurfaceStream) {
        let bytes = stream.bytes;
        if stream.subprotocol != BYTES_SUBPROTOCOL {
            return bytes.end(EndCode::SubprotocolNotSupported);
        }
        match stream.reference.split('/').next().unwrap() {
            "echo" => {
                let mut buffer = vec![0; 64 * 1024];
                while let Ok(count) = bytes.read(&mut buffer) {
                    if count == 0 {
                        return bytes.end(EndCode::Ok);
                    }
                    if bytes.write_all(&buffer[..count]).is_err() {
                        break;
                    }
                }
            }
            "count" => {
                let count = read_pattern(&bytes);
                bytes.write_all(count.to_string().as_bytes()).unwrap();
                return bytes.end(EndCode::Ok);
            }
            "wait" => {
                bytes.wait_for_the_end();
            }
            "give" => {
                bytes.write_all(&vec![7; 500_000]).unwrap();
                bytes.end(EndCode::Ok);
                self.seen
                    .lock()
                    .unwrap()
                    .push((stream.reference.clone(), EndCode::Ok));
                while bytes.ended() == Some(EndCode::Ok) {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            "panic" => panic!("the surface fails on purpose"),
            _ => return bytes.end(EndCode::RefNotFound),
        }
        let ended = bytes.wait_for_the_end();
        self.seen.lock().unwrap().push((stream.reference, ended));
    }
}

fn pattern(position: u64) -> u8 {
    let block = position / 8;
    let mixed = (block ^ (block >> 31)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    mixed.to_le_bytes()[usize::try_from(position % 8).unwrap()]
}

fn send_pattern(stream: &ByteStream, count: u64) {
    let mut position = 0;
    while position < count {
        let size = (count - position).min(100_003);
        let chunk: Vec<u8> = (position..position + size).map(pattern).collect();
        stream.write_all(&chunk).unwrap();
        position += size;
    }
    stream.finish_writing();
}

fn read_pattern(stream: &ByteStream) -> u64 {
    let mut buffer = vec![0; 128 * 1024];
    let mut position = 0;
    loop {
        let count = stream.read(&mut buffer).unwrap();
        if count == 0 {
            return position;
        }
        for byte in &buffer[..count] {
            assert_eq!(*byte, pattern(position), "at {position}");
            position += 1;
        }
    }
}

struct Bench {
    home: tempfile::TempDir,
    server: support::Server,
    seen: Seen,
}

struct Placed {
    workspace: u64,
    terminal: u64,
    pipe: u64,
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
        let pipe = Pipe::default();
        let seen = Arc::clone(&pipe.seen);
        let server = support::open_with(
            home.path(),
            Launching {
                surface_types: vec![Arc::new(pipe)],
                ..Launching::default()
            },
        )
        .unwrap();
        Self { home, server, seen }
    }

    fn endpoint(&self) -> PathBuf {
        paneflow_home::host_endpoint_path(self.home.path())
    }

    fn client(&self) -> Client {
        Client::connect(&self.endpoint(), "surface-streams").unwrap()
    }

    fn place(&self, client: &mut Client) -> Placed {
        ok(
            client,
            "workspace.create",
            json!({"name": "w", "cwd": self.home.path()}),
        );
        let view = ok(client, "layout.view", json!({}));
        let made = &view["view"]["state"]["workspaces"];
        let made = made.as_array().unwrap().last().unwrap();
        let workspace = made["id"].as_u64().unwrap();
        let terminal = made["tabs"][0]["root"]["surface"]["id"].as_u64().unwrap();
        let made = ok(
            client,
            "surface.create",
            json!({"variant": "pipe", "surface_id": terminal, "direction": "vertical"}),
        );
        Placed {
            workspace,
            terminal,
            pipe: made["surface_id"].as_u64().unwrap(),
        }
    }

    fn has_seen(&self, reference: &str, end: EndCode) {
        let deadline = Instant::now() + WAIT;
        while !self
            .seen
            .lock()
            .unwrap()
            .contains(&(reference.to_owned(), end))
        {
            assert!(
                Instant::now() < deadline,
                "{reference} never ended with {end:?}: {:?}",
                self.seen.lock().unwrap()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

pub(crate) fn ok(client: &mut Client, method: &str, params: Value) -> Value {
    client
        .request(method, params)
        .unwrap_or_else(|error| panic!("{method}: {error}"))
}

fn ticket_of(answer: &Value) -> Ticket {
    Ticket::decode(answer["ticket"].as_str().unwrap()).unwrap()
}

pub(crate) fn ticket(client: &mut Client, surface: u64, reference: &str) -> Ticket {
    ticket_of(&ok(
        client,
        "data.connect",
        json!({"surface_id": surface, "ref": reference}),
    ))
}

pub(crate) fn open(at: impl Into<Endpoint>, ticket: Ticket) -> Result<ByteStream, OpenError> {
    bytes::open(at, BYTES_SUBPROTOCOL, ticket, WAIT)
}

fn stream(bench: &Bench, client: &mut Client, surface: u64, reference: &str) -> ByteStream {
    let ticket = ticket(client, surface, reference);
    open(&*bench.endpoint(), ticket).unwrap()
}

fn rejection(opened: Result<ByteStream, OpenError>) -> Option<Reject> {
    match opened {
        Err(OpenError::Rejected(reason, _)) => Some(reason),
        Err(error) => panic!("{error}"),
        Ok(_) => None,
    }
}

#[test]
fn a_surface_returns_a_hundred_mebibytes_intact_across_a_cut_each_way() {
    let bench = Bench::open();
    let mut client = bench.client();
    let pipe = bench.place(&mut client).pipe;
    let cuts = Cuts::planned(&[
        Cut::AfterSending(40 * 1024 * 1024 + 12_345),
        Cut::AfterReceiving(30 * 1024 * 1024 + 54_321),
    ]);
    let wire = cuts.endpoint("surface-echo", &bench.endpoint());
    let stream = open(wire, ticket(&mut client, pipe, "echo")).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| send_pattern(&stream, HUNDRED_MIB));
        assert_eq!(read_pattern(&stream), HUNDRED_MIB);
    });
    assert_eq!(stream.wait_for_the_end(), EndCode::Ok);
    assert_eq!(cuts.made(), 2);
}

#[test]
fn closing_the_upload_leaves_the_answer_to_come() {
    let bench = Bench::open();
    let mut client = bench.client();
    let pipe = bench.place(&mut client).pipe;
    let stream = stream(&bench, &mut client, pipe, "count");
    send_pattern(&stream, 300_000);
    let mut answer = Vec::new();
    std::io::Read::read_to_end(&mut &stream, &mut answer).unwrap();
    assert_eq!(answer, b"300000");
    assert_eq!(stream.wait_for_the_end(), EndCode::Ok);
}

#[test]
fn a_ticket_says_how_long_it_lasts_and_opens_one_stream_of_its_surface() {
    let bench = Bench::open();
    let mut client = bench.client();
    let placed = bench.place(&mut client);
    let issued = ok(
        &mut client,
        "data.connect",
        json!({"workspace_id": placed.workspace, "surface_id": placed.pipe, "ref": "echo",
            "subprotocol": BYTES_SUBPROTOCOL}),
    );
    assert_eq!(issued["expires_in_ms"], 60_000);
    assert_eq!(issued["workspace_id"], placed.workspace);
    let once = ticket_of(&issued);
    let at = bench.endpoint();
    let _stream = open(&*at, once).unwrap();
    assert_eq!(rejection(open(&*at, once)), Some(Reject::Unknown));

    let bound = ok(
        &mut client,
        "data.connect",
        json!({"surface_id": placed.pipe, "ref": "echo/2", "subprotocol": BYTES_SUBPROTOCOL}),
    );
    let wrong = bytes::open(&*at, TERMINAL_SUBPROTOCOL, ticket_of(&bound), WAIT);
    assert_eq!(rejection(wrong), Some(Reject::WrongSubprotocol));

    let long = "x".repeat(257);
    for (params, code) in [
        (json!({"surface_id": placed.pipe, "ref": ""}), "bad_request"),
        (
            json!({"surface_id": placed.pipe, "ref": long}),
            "bad_request",
        ),
        (json!({"ref": "echo"}), "bad_request"),
        (json!({"surface_id": 999_999, "ref": "echo"}), "not_found"),
        (
            json!({"surface_id": placed.terminal, "ref": "echo"}),
            "not_found",
        ),
        (
            json!({"workspace_id": placed.workspace + 1000, "surface_id": placed.pipe, "ref": "echo"}),
            "not_found",
        ),
    ] {
        let error = client
            .call("data.connect", params.clone(), WAIT)
            .expect_err("no ticket");
        assert_eq!(error["code"], code, "{params}: {error}");
    }
}

#[test]
fn a_ticket_issued_for_a_client_of_another_server_names_its_ref() {
    let bench = Bench::open();
    let pipe = bench.place(&mut bench.client()).pipe;
    let hello = json!({"type": "hello", "api_revision": API_REVISION, "client": {"name": "relay"}});
    let Opened::Welcome(mut relay) = Control::open(&*bench.endpoint(), &hello, WAIT).unwrap()
    else {
        panic!("the server refused the connection");
    };
    let request = json!({"type": "request", "id": "far", "method": "data.connect",
        "forwarded_for": "client:afar",
        "payload": {"surface_id": pipe, "ref": "echo/7", "subprotocol": BYTES_SUBPROTOCOL}});
    relay.socket().send_json(&request, WAIT).unwrap();
    let answer = loop {
        match relay.next_message() {
            Received::Json(message) if message["id"] == "far" => break message,
            Received::Json(_) => {}
            _ => panic!("the server closed the connection"),
        }
    };
    let issued = &answer["issued_tickets"][0];
    assert_eq!(issued["data_ref_id"], "echo/7", "{answer}");
    assert_eq!(issued["subprotocol"], BYTES_SUBPROTOCOL, "{answer}");
    assert_eq!(issued["ticket"], answer["payload"]["ticket"], "{answer}");
}

#[test]
fn a_stream_the_surface_does_not_know_ends_with_its_reason() {
    let bench = Bench::open();
    let mut client = bench.client();
    let pipe = bench.place(&mut client).pipe;
    let end = |stream: ByteStream| stream.wait_for_the_end();
    assert_eq!(
        end(stream(&bench, &mut client, pipe, "nothing")),
        EndCode::RefNotFound
    );
    assert_eq!(
        end(stream(&bench, &mut client, pipe, "panic")),
        EndCode::Internal
    );
    let other = ticket(&mut client, pipe, "echo");
    let other = bytes::open(&*bench.endpoint(), "paneflow.data.other.v1", other, WAIT).unwrap();
    assert_eq!(end(other), EndCode::SubprotocolNotSupported);
}

#[test]
fn one_client_holds_a_ref_once_and_other_refs_and_clients_are_free() {
    let bench = Bench::open();
    let mut client = bench.client();
    let mut other = bench.client();
    let pipe = bench.place(&mut client).pipe;
    let first = stream(&bench, &mut client, pipe, "echo");
    first.write_all(b"x").unwrap();
    assert_eq!(first.read(&mut [0; 1]).unwrap(), 1);
    let again = ticket(&mut client, pipe, "echo");
    assert_eq!(
        rejection(open(&*bench.endpoint(), again)),
        Some(Reject::AlreadyConnected)
    );
    let _second = stream(&bench, &mut client, pipe, "echo/2");
    let _theirs = stream(&bench, &mut other, pipe, "echo");
    drop(first);
    bench.has_seen("echo", EndCode::Aborted);
    let deadline = Instant::now() + WAIT;
    loop {
        let again = ticket(&mut client, pipe, "echo");
        match rejection(open(&*bench.endpoint(), again)) {
            None => break,
            Some(reason) => assert_eq!(reason, Reject::AlreadyConnected),
        }
        assert!(Instant::now() < deadline, "the ref stays taken");
    }
}

#[test]
fn closing_a_surface_ends_its_streams_and_leaves_the_others() {
    let bench = Bench::open();
    let mut client = bench.client();
    let first = bench.place(&mut client).pipe;
    let second = bench.place(&mut client).pipe;
    let waiting: Vec<_> = (0..8)
        .map(|index| stream(&bench, &mut client, first, &format!("wait/{index}")))
        .collect();
    let kept = stream(&bench, &mut client, second, "echo");
    let late = ticket(&mut client, first, "wait/late");
    ok(
        &mut client,
        "layout.apply",
        json!({"op": {"op": "close_surface", "surface": first}}),
    );
    for stream in &waiting {
        assert_eq!(stream.wait_for_the_end(), EndCode::SurfaceClosed);
    }
    bench.has_seen("wait/7", EndCode::SurfaceClosed);
    let late = open(&*bench.endpoint(), late).unwrap();
    assert_eq!(late.wait_for_the_end(), EndCode::SurfaceClosed);
    kept.write_all(b"still here").unwrap();
    let mut heard = [0; 10];
    std::io::Read::read_exact(&mut &kept, &mut heard).unwrap();
    assert_eq!(&heard, b"still here");
}

#[test]
fn a_client_with_too_many_streams_is_refused_one_more_and_keeps_the_others() {
    let bench = Bench::open();
    let mut client = bench.client();
    let pipe = bench.place(&mut client).pipe;
    let kept = stream(&bench, &mut client, pipe, "echo");
    let mut many = Vec::new();
    loop {
        let ticket = ticket(&mut client, pipe, &format!("wait/{}", many.len()));
        match open(&*bench.endpoint(), ticket) {
            Ok(stream) => many.push(stream),
            Err(OpenError::Rejected(reason, _)) => {
                assert_eq!(reason, Reject::Limit);
                break;
            }
            Err(error) => panic!("{error}"),
        }
        assert!(many.len() < 1000, "nothing bounds the streams of a client");
    }
    assert!(many.len() > 16, "only {} streams fit", many.len());
    kept.write_all(b"alive").unwrap();
    let mut heard = [0; 5];
    std::io::Read::read_exact(&mut &kept, &mut heard).unwrap();
    assert_eq!(&heard, b"alive");
    drop(many);
    let deadline = Instant::now() + WAIT;
    loop {
        let ticket = ticket(&mut client, pipe, "echo/again");
        match rejection(open(&*bench.endpoint(), ticket)) {
            None => break,
            Some(reason) => assert_eq!(reason, Reject::Limit),
        }
        assert!(Instant::now() < deadline, "no room comes back");
    }
}

#[test]
fn a_server_that_stops_cancels_its_streams() {
    let mut bench = Bench::open();
    let mut client = bench.client();
    let pipe = bench.place(&mut client).pipe;
    let waiting = stream(&bench, &mut client, pipe, "wait");
    bench.server.stop_worker();
    assert_eq!(waiting.wait_for_the_end(), EndCode::Aborted);
}

#[test]
fn a_terminal_keeps_talking_while_uploads_are_stuck() {
    let bench = Bench::open();
    let mut client = bench.client();
    let placed = bench.place(&mut client);
    for index in 0..4 {
        let upload = stream(&bench, &mut client, placed.pipe, &format!("wait/{index}"));
        std::thread::spawn(move || while upload.write(&[1; 64 * 1024]).is_ok() {});
    }
    let boot = ok(
        &mut client,
        "client.bootstrap",
        json!({"preferred_workspace_id": placed.workspace}),
    );
    let session = &boot["tickets"][0]["session"];
    let issued = ok(
        &mut client,
        "data.connect",
        json!({"session": session, "workspace_id": placed.workspace}),
    );
    assert_eq!(issued["workspace_id"], placed.workspace);
    let mut terminal = DataStream::hello(
        &*bench.endpoint(),
        TERMINAL_SUBPROTOCOL,
        ticket_of(&issued),
        WAIT,
    )
    .unwrap();
    ok(
        &mut client,
        "surface.send_text",
        json!({"session": session, "text": "echo up-and-running"}),
    );
    let deadline = Instant::now() + WAIT;
    let mut output = Vec::new();
    while !String::from_utf8_lossy(&output).contains("up-and-running") {
        assert!(Instant::now() < deadline, "the terminal stays silent");
        if let StreamRead::Bytes(bytes) = terminal.read(Duration::from_secs(1)) {
            output.extend(bytes);
        }
    }
    let elsewhere = json!({"session": session, "workspace_id": placed.workspace + 1000});
    let error = client.call("data.connect", elsewhere, WAIT).unwrap_err();
    assert_eq!(error["code"], "not_found", "{error}");
}

pub(crate) fn device(server: &support::Server, access: &RemoteAccess) -> Endpoint {
    let door = remote_front_door(
        Arc::clone(server.worker().core.host()),
        Arc::default(),
        access.clone(),
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let door = door.clone();
            std::thread::spawn(move || {
                door.serve(Duplex::remote(TcpLink::new(connection.unwrap()).unwrap()));
            });
        }
    });
    Endpoint::remote(&address.to_string(), move |_| {
        TcpLink::new(std::net::TcpStream::connect(address)?)
    })
    .unwrap()
}

#[test]
fn an_authenticated_launch_can_open_its_first_terminal_ticket_after_exit() {
    use paneflow_api::methods::facts::SessionLifecycle;
    use paneflow_host::data_stream::{Replica, StreamMessage, read_snapshot};

    let bench = Bench::open();
    let mut local = bench.client();
    let workspace = bench.place(&mut local).workspace;
    let owner = device(
        &bench.server,
        &RemoteAccess::authenticated("launch-owner".into()),
    );
    let other = device(
        &bench.server,
        &RemoteAccess::authenticated("launch-owner".into()),
    );
    let hello = paneflow_wire::client::hello(API_REVISION, API_REVISION, None);
    let Opened::Welcome(mut control) = Control::open(&owner, &hello, WAIT).unwrap() else {
        panic!("the authenticated control connection was refused");
    };
    let command = if cfg!(windows) {
        json!([
            "cmd.exe",
            "/D",
            "/C",
            "echo retained-launch-screen & exit /b 17"
        ])
    } else {
        json!(["/bin/sh", "-c", "echo retained-launch-screen; exit 17"])
    };
    let created = control
        .call(
            "surface.create",
            json!({"variant": "terminal.shell", "workspace_id": workspace, "detached": true,
                "options": {"shell": "none", "command": command, "exit": {"on_completion": false}}}),
        )
        .unwrap();
    let session: paneflow_config::schema::SessionId =
        serde_json::from_value(created["payload"]["session"].clone()).unwrap_or_else(|error| {
            panic!("the creation did not return a session: {error}: {created}")
        });
    let host = bench.server.worker().core.host();
    let deadline = Instant::now() + WAIT;
    loop {
        let summary = host.inspect(&session).unwrap();
        if matches!(
            summary.manifest.lifecycle,
            SessionLifecycle::Exited { code: 17, .. }
        ) && host.data_source(&session, None).is_err()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the terminal did not finish: {summary:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    let ask = json!({"api_revision": API_REVISION, "method": "data.connect",
        "payload": {"session": session, "subprotocol": TERMINAL_SUBPROTOCOL}});
    let refused = call_once(&other, &ask, WAIT).unwrap().json().unwrap();
    assert_eq!(refused["error"]["code"], "not_found", "{refused}");
    let issued = control
        .call("data.connect", ask["payload"].clone())
        .unwrap();
    assert!(issued["payload"]["ticket"].is_string(), "{issued}");
    let ticket = ticket_of(&issued["payload"]);
    let mut stream = DataStream::hello(&owner, TERMINAL_SUBPROTOCOL, ticket, WAIT).unwrap();
    let (snapshot, pending) = read_snapshot(&mut stream, WAIT, &|| false).unwrap();
    let cell = paneflow_host::CellSize {
        width: 9,
        height: 18,
    };
    let mut replica = Replica::restore(&snapshot, stream.welcome.nonce, cell, 100).unwrap();
    replica.feed(&pending).unwrap();
    let deadline = Instant::now() + WAIT;
    while !replica.messages().iter().any(|message| {
        matches!(
            message,
            StreamMessage::ChildExited {
                exit_code: Some(17)
            }
        )
    }) {
        assert!(
            Instant::now() < deadline,
            "the terminal did not report exit code 17"
        );
        if let StreamRead::Bytes(bytes) = stream.read(Duration::from_millis(100)) {
            replica.feed(&bytes).unwrap();
        }
    }
    let screen = replica.terminal().snapshot().unwrap();
    let text: String = screen.cells.iter().map(|cell| cell.character).collect();
    assert!(text.contains("retained-launch-screen"), "{text}");
    let spent = control
        .call("data.connect", ask["payload"].clone())
        .unwrap();
    assert_eq!(spent["error"]["code"], "not_found", "{spent}");
}

fn greeting(at: &Endpoint, handshake: &Handshake) -> (Socket, Vec<u8>) {
    let mut socket =
        DataStream::open_raw(at, BYTES_SUBPROTOCOL, &handshake.encode(), WAIT).unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        match socket.reader().read(64 * 1024, deadline).unwrap() {
            MessageRead::Message(Message::Binary(bytes)) => return (socket, bytes),
            _ => assert!(Instant::now() < deadline, "no greeting"),
        }
    }
}

#[test]
fn a_ticket_and_a_stream_serve_only_the_device_they_were_given_to() {
    let bench = Bench::open();
    let mut client = bench.client();
    let pipe = bench.place(&mut client).pipe;
    let laptop = RemoteAccess::authenticated("laptop".into());
    let (owner, thief) = (
        device(&bench.server, &laptop),
        device(&bench.server, &RemoteAccess::authenticated("phone".into())),
    );
    let ask = json!({"api_revision": API_REVISION, "method": "data.connect",
        "payload": {"surface_id": pipe, "ref": "wait"}});
    let answer = call_once(&owner, &ask, WAIT).unwrap();
    let ticket = ticket_of(&answer.json().unwrap()["payload"]);
    let hello = Handshake::Hello {
        ticket,
        behind: None,
    };
    let stranger = [REJECT, Reject::Unknown as u8];
    assert_eq!(greeting(&thief, &hello).1, stranger);
    assert_eq!(
        greeting(&bench.endpoint().as_path().into(), &hello).1,
        stranger
    );
    let (socket, given) = greeting(&owner, &hello);
    socket.drop_without_close();
    let resume = Handshake::Resume {
        token: Welcome::decode(&given[..WELCOME_BYTES]).unwrap().token,
        count: 0,
    };
    assert_eq!(greeting(&thief, &resume).1, stranger);
    let (mut socket, given) = greeting(&owner, &resume);
    assert!(Welcome::decode(&given[..WELCOME_BYTES]).is_some());
    socket.writer().ping(b"proof", WAIT).unwrap();
    while !matches!(
        socket
            .reader()
            .read(64 * 1024, Instant::now() + WAIT)
            .unwrap(),
        MessageRead::Message(Message::Pong(_))
    ) {}
    assert_eq!(
        greeting(&owner, &resume).1,
        stranger,
        "a token is worth nothing once its successor arrived"
    );
    laptop.revoke();
    bench.has_seen("wait", EndCode::Policy);
}

#[test]
fn an_older_client_streams_a_terminal_and_reads_its_ticket_as_before() {
    let bench = Bench::open();
    let mut client = bench.client();
    let placed = bench.place(&mut client);
    let before = paneflow_api::history::DATA_STREAMS_REVISION - 1;
    let mut older = Client::connect_revision(&bench.endpoint(), "older", before).unwrap();
    let boot = ok(
        &mut older,
        "client.bootstrap",
        json!({"preferred_workspace_id": placed.workspace}),
    );
    let given = &boot["tickets"][0];
    assert_eq!(given["surface_id"], placed.terminal);
    let issued = ok(
        &mut older,
        "data.connect",
        json!({"session": given["session"], "subprotocol": TERMINAL_SUBPROTOCOL}),
    );
    assert_eq!(issued.get("expires_in_ms"), None);
    for issued in [ticket_of(given), ticket_of(&issued)] {
        let mut stream =
            DataStream::hello(&*bench.endpoint(), TERMINAL_SUBPROTOCOL, issued, WAIT).unwrap();
        assert!(matches!(stream.read(WAIT), StreamRead::Bytes(_)));
    }
}

#[test]
fn a_stream_survives_two_cuts_in_a_row_anywhere_in_its_resume() {
    let bench = Bench::open();
    let mut client = bench.client();
    let pipe = bench.place(&mut client).pipe;
    for at in (0..240).step_by(8) {
        let cuts = Cuts::planned(&[
            Cut::AfterSending(100_000),
            Cut::AfterReceiving(at),
            Cut::AfterReceiving(at),
        ]);
        let wire = cuts.endpoint(&format!("resume{at}"), &bench.endpoint());
        let stream = open(wire, ticket(&mut client, pipe, &format!("count/{at}"))).unwrap();
        send_pattern(&stream, 200_000);
        let mut answer = Vec::new();
        std::io::Read::read_to_end(&mut &stream, &mut answer)
            .unwrap_or_else(|error| panic!("cut at {at}: {error}"));
        assert_eq!(answer, b"200000", "cut at {at}");
        assert_eq!(stream.wait_for_the_end(), EndCode::Ok, "cut at {at}");
        assert_eq!(cuts.made(), 3, "cut at {at}");
    }
}

#[test]
fn a_revoked_device_gets_nothing_more_of_a_stream_its_surface_finished() {
    let bench = Bench::open();
    let mut client = bench.client();
    let pipe = bench.place(&mut client).pipe;
    let laptop = RemoteAccess::authenticated("laptop".into());
    let owner = device(&bench.server, &laptop);
    let ask = json!({"api_revision": API_REVISION, "method": "data.connect",
        "payload": {"surface_id": pipe, "ref": "give"}});
    let answer = call_once(&owner, &ask, WAIT).unwrap();
    let ticket = ticket_of(&answer.json().unwrap()["payload"]);
    let (mut socket, _) = greeting(
        &owner,
        &Handshake::Hello {
            ticket,
            behind: None,
        },
    );
    bench.has_seen("give", EndCode::Ok);
    laptop.revoke();
    let _ = socket.writer().text(r#"{"taken":0,"until":1000000}"#, WAIT);
    let mut got = 0;
    let deadline = Instant::now() + WAIT;
    let closed = loop {
        assert!(Instant::now() < deadline, "the stream goes on");
        match socket.reader().read(64 * 1024, deadline).unwrap() {
            MessageRead::Message(Message::Binary(bytes)) => got += bytes.len(),
            MessageRead::Message(Message::Close(reason)) => break reason.unwrap(),
            _ => {}
        }
    };
    assert!(got <= SMALLEST_WINDOW, "{got} bytes after the revocation");
    assert_eq!(closed.0, CLOSE_POLICY);
    bench.has_seen("give", EndCode::Policy);
}
