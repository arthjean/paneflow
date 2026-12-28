#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result
)]

use crate::child;

#[path = "data_streams/writes.rs"]
mod writes;

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use paneflow_host::data_stream::{
    Replica, SNAPSHOT_PROGRESS_BYTES, StreamMessage, StreamOpenError, read_snapshot,
    restore_snapshot, split_snapshot,
};
use paneflow_host::host::{CellSize, CreateSession, SessionAppearance};
use paneflow_host::protocol::{ClientHello, MAX_OUTPUT_TAIL_BYTES};
use paneflow_host::server::ServerHandle;
use paneflow_host::{HostClient, HostTimings, SessionGeneration, SessionHost, SessionId};
use paneflow_terminal_ghostty as ghostty;
use paneflow_wire::client::{Control, Opened};
use paneflow_wire::data::{
    CLOSE_RECONNECT, CLOSE_STREAM_ENDED, CLOSE_SURFACE_CLOSED, DataStream, Handshake,
    MAX_STREAM_MESSAGE, OpenError, REJECT, Reject, StreamRead, TERMINAL_SUBPROTOCOL, Ticket,
    WELCOME,
};
use paneflow_wire::transport::{RecvHalf, RemoteStream, SendHalf};
use paneflow_wire::ws::{Message, MessageRead};
use paneflow_wire::{Duplex, Endpoint, Peer};
use serde_json::{Value, json};

const PATIENCE: Duration = Duration::from_secs(30);
const CELL: CellSize = CellSize {
    width: 9,
    height: 18,
};

struct Server {
    home: PathBuf,
    child: Option<Child>,
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(child) = self.child.take() {
            stop_child(&self.home, child);
        }
    }
}

fn stop_child(home: &Path, mut server: Child) {
    let endpoint = paneflow_home::host_endpoint_path(home);
    if let Ok(mut client) = HostClient::connect(&endpoint, &ClientHello::local("data-test")) {
        let _ = client.call("host.shutdown", json!({"force": true}));
    }
    let deadline = Instant::now() + PATIENCE;
    while Instant::now() < deadline {
        if matches!(server.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = server.kill();
    let _ = server.wait();
}

struct Harness {
    _server: Box<dyn std::any::Any>,
    _home: tempfile::TempDir,
    endpoint: PathBuf,
    client: HostClient,
    lane: Box<Control>,
}

fn harness() -> Harness {
    harness_with_account(false)
}

fn harness_with_account(fixture_account: bool) -> Harness {
    let home = tempfile::tempdir().expect("a home");
    let mut command = Command::new(env!("CARGO_BIN_EXE_paneflow-server"));
    if fixture_account {
        let account = home.path().join("account");
        std::fs::create_dir(&account).unwrap();
        command
            .env("HOME", &account)
            .env("USERPROFILE", &account)
            .env("PF_LAUNCH_NULL", "inherited for the launch test")
            .env("PF_LAUNCH_FALSE", "inherited for the launch test")
            .env("PANEFLOW_TERM", "vt100");
    }
    let child = command
        .arg("--home")
        .arg(home.path())
        .arg("serve")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the server starts");
    let server = Server {
        home: home.path().to_path_buf(),
        child: Some(child),
    };
    harness_of(home, Box::new(server))
}

struct InProcessServer {
    host: Arc<SessionHost>,
    server: Option<ServerHandle>,
}

impl Drop for InProcessServer {
    fn drop(&mut self) {
        let _ = self.host.request_shutdown(true);
        if let Some(server) = self.server.take() {
            let _ = server.stop();
        }
    }
}

fn harness_holding(output_tail_bytes: usize) -> Harness {
    let home = tempfile::tempdir().expect("a home");
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let host = SessionHost::open(
        home.path(),
        &endpoint,
        HostTimings {
            output_tail_bytes,
            ..HostTimings::default()
        },
    )
    .expect("the host opens");
    let server = ServerHandle::spawn(Arc::clone(&host), endpoint).expect("the server starts");
    harness_of(
        home,
        Box::new(InProcessServer {
            host,
            server: Some(server),
        }),
    )
}

fn harness_of(home: tempfile::TempDir, server: Box<dyn std::any::Any>) -> Harness {
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let deadline = Instant::now() + PATIENCE;
    let client = loop {
        match HostClient::connect(&endpoint, &ClientHello::local("data-test")) {
            Ok(client) => break client,
            Err(error) => {
                assert!(
                    Instant::now() < deadline,
                    "the host never answered: {error}"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    };
    let lane = match Control::open(
        &endpoint,
        &paneflow_wire::client::hello(1, 1, None),
        Duration::from_secs(10),
    )
    .expect("the control upgrade answers")
    {
        Opened::Welcome(control) => control,
        _ => panic!("the control connection was not welcomed"),
    };
    Harness {
        _home: home,
        _server: server,
        endpoint,
        client,
        lane,
    }
}

impl Harness {
    fn create(&mut self, args: &[&str]) -> (SessionId, SessionGeneration) {
        let summary = self
            .client
            .create(&CreateSession {
                shell: Some(env!("CARGO_BIN_EXE_paneflow-session-fixture").to_string()),
                args: args.iter().map(|arg| (*arg).to_string()).collect(),
                cwd: Some(std::env::temp_dir().display().to_string()),
                cols: Some(120),
                rows: Some(40),
                cell: Some(CELL),
                ..CreateSession::default()
            })
            .expect("the fixture session starts");
        (summary.manifest.session, summary.manifest.generation)
    }

    fn wait_text(&mut self, session: &SessionId, needle: &str) {
        self.wait_text_for(session, needle, PATIENCE);
    }

    fn wait_text_for(&mut self, session: &SessionId, needle: &str, patience: Duration) {
        let deadline = Instant::now() + patience;
        loop {
            let text = self.client.text(session).map(|reply| reply.text);
            if text.as_deref().is_ok_and(|text| text.contains(needle)) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the session never showed {needle:?}: {text:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn connect_reply(&mut self, params: Value) -> Value {
        self.lane.call("data.connect", params).expect("a reply")
    }

    fn ticket_for(&mut self, session: &SessionId, subprotocol: &str) -> Ticket {
        let reply = self.connect_reply(json!({"session": session, "subprotocol": subprotocol}));
        Self::decode_ticket(&reply["payload"])
    }

    fn decode_ticket(reply: &Value) -> Ticket {
        let text = reply["ticket"]
            .as_str()
            .unwrap_or_else(|| panic!("data.connect answered {reply}"));
        assert_eq!(text.len(), 22, "{text}");
        assert!(
            text.bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
            "{text}"
        );
        Ticket::decode(text).expect("a 16-byte ticket")
    }

    fn ticket(&mut self, session: &SessionId) -> Ticket {
        self.ticket_for(session, TERMINAL_SUBPROTOCOL)
    }

    fn open(&mut self, session: &SessionId) -> Reader {
        let reply = self
            .client
            .call(
                "data.connect",
                json!({"session":session,"subprotocol":TERMINAL_SUBPROTOCOL}),
            )
            .expect("the controller opens the stream");
        let ticket = Self::decode_ticket(&reply);
        Reader::new(
            DataStream::hello(&self.endpoint, TERMINAL_SUBPROTOCOL, ticket, PATIENCE)
                .expect("the server welcomes the ticket"),
        )
    }

    fn server_screen(&mut self, session: &SessionId) -> Screen {
        let attachment = self
            .client
            .terminal(&self.endpoint, session)
            .expect("a fresh server checkpoint");
        attachment
            .stream
            .close(paneflow_wire::data::CLOSE_STREAM_ENDED);
        let mut terminal = restore_snapshot(
            &attachment.snapshot,
            CELL,
            10_000,
            ghostty::TerminalAppearance::default(),
        )
        .expect("the checkpoint decodes");
        screen(&mut terminal)
    }
}

type Screen = (Vec<ghostty::Cell>, ghostty::Cursor, usize, usize);

fn screen(terminal: &mut ghostty::DisplayTerminal) -> Screen {
    let content = terminal.snapshot().expect("a snapshot");
    (
        content.cells.to_vec(),
        content.cursor.clone(),
        content.cols,
        content.rows,
    )
}

struct Reader {
    stream: Option<DataStream>,
    carry: Vec<u8>,
    sizes: Vec<usize>,
    closed: Option<Option<(u16, String)>>,
    replica: Option<Replica>,
    program_bytes: u64,
    log: Vec<u8>,
}

impl Reader {
    fn new(stream: DataStream) -> Self {
        Self {
            stream: Some(stream),
            carry: Vec::new(),
            sizes: Vec::new(),
            closed: None,
            replica: None,
            program_bytes: 0,
            log: Vec::new(),
        }
    }

    fn stream(&mut self) -> &mut DataStream {
        self.stream.as_mut().expect("an open stream")
    }

    fn next(&mut self, wait: Duration) -> Option<Vec<u8>> {
        if self.closed.is_some() {
            return None;
        }
        match self.stream().read(wait) {
            StreamRead::Bytes(bytes) => {
                self.sizes.push(bytes.len());
                Some(bytes)
            }
            StreamRead::Closed(reason) => {
                self.closed = Some(reason);
                None
            }
            StreamRead::Dropped => {
                self.closed = Some(None);
                None
            }
            StreamRead::Idle => None,
        }
    }

    fn fill(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let deadline = Instant::now() + PATIENCE;
        while self.carry.is_empty() {
            if let Some(bytes) = self.next(Duration::from_millis(200)) {
                self.carry = bytes;
            } else if self.closed.is_some() || Instant::now() >= deadline {
                return Ok(0);
            }
        }
        let count = buffer.len().min(self.carry.len());
        buffer[..count].copy_from_slice(&self.carry[..count]);
        self.carry.drain(..count);
        Ok(count)
    }

    fn attach_replica(&mut self) {
        let nonce = self.stream().nonce();
        let (snapshot, mut rest) =
            split_snapshot(|buffer| self.fill(buffer)).expect("the stream starts with a snapshot");
        rest.append(&mut self.carry);
        let mut replica =
            Replica::restore(&snapshot, nonce, CELL, 10_000).expect("the snapshot restores");
        replica.feed(&rest).expect("the replica applies the stream");
        let deadline = Instant::now() + PATIENCE;
        while replica.messages().is_empty() {
            assert!(
                Instant::now() < deadline,
                "no message followed the snapshot"
            );
            if let Some(bytes) = self.next(Duration::from_millis(200)) {
                replica.feed(&bytes).expect("feed");
            }
        }
        assert!(
            matches!(replica.messages()[0], StreamMessage::Resize { .. }),
            "a resize follows the snapshot: {:?}",
            replica.messages()
        );
        self.replica = Some(replica);
    }

    fn pump(&mut self, wait: Duration) -> bool {
        let Some(bytes) = self.next(wait) else {
            return false;
        };
        self.program_bytes += bytes.len() as u64;
        self.log.extend_from_slice(&bytes);
        self.replica
            .as_mut()
            .expect("a replica")
            .feed(&bytes)
            .expect("the replica applies the stream");
        true
    }

    fn replica_screen(&mut self) -> Screen {
        screen(self.replica.as_mut().expect("a replica").terminal())
    }

    fn replica_text(&mut self) -> String {
        let (cells, ..) = self.replica_screen();
        cells.iter().map(|cell| cell.character).collect()
    }

    fn pump_until_text(&mut self, needle: &str) {
        let deadline = Instant::now() + PATIENCE;
        while !self.replica_text().contains(needle) {
            assert!(
                Instant::now() < deadline,
                "the replica never showed {needle:?}: {:?} shape {:?} closed {:?}",
                self.replica_text().trim_end(),
                {
                    let shown = self.replica_screen();
                    (
                        shown.0.len(),
                        shown.2,
                        shown.3,
                        self.replica.as_ref().map(|r| r.messages().to_vec()),
                    )
                },
                self.closed
            );
            assert!(self.closed.is_none(), "closed early: {:?}", self.closed);
            self.pump(Duration::from_millis(100));
        }
    }

    fn pump_until_message(&mut self, wanted: &StreamMessage) {
        let deadline = Instant::now() + PATIENCE;
        while !self
            .replica
            .as_ref()
            .expect("a replica")
            .messages()
            .contains(wanted)
        {
            assert!(
                Instant::now() < deadline,
                "the stream never carried {wanted:?}"
            );
            assert!(self.closed.is_none(), "closed early: {:?}", self.closed);
            self.pump(Duration::from_millis(100));
        }
    }

    fn pump_until_closed(&mut self) -> Option<(u16, String)> {
        let deadline = Instant::now() + PATIENCE;
        while self.closed.is_none() {
            assert!(Instant::now() < deadline, "the stream never closed");
            if self.replica.is_some() {
                self.pump(Duration::from_millis(200));
            } else {
                self.next(Duration::from_millis(200));
            }
        }
        self.closed.clone().flatten()
    }

    fn close_heard_after_a_stall(mut self, endpoint: &Path) -> u16 {
        if let Some((code, _)) = self.pump_until_closed() {
            return code;
        }
        let cut = self.stream.take().expect("the cut stream");
        let (token, count) = (cut.token(), cut.received());
        cut.drop_without_close();
        let resume = Handshake::Resume { token, count }.encode();
        let deadline = Instant::now() + PATIENCE;
        loop {
            let (reply, close) = raw_reply(endpoint, &resume);
            if reply == [REJECT, Reject::AlreadyConnected as u8] && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            assert_eq!(reply, [REJECT, Reject::Unavailable as u8]);
            return close.expect("a refused resume says why").0;
        }
    }
}

fn matches_server(harness: &mut Harness, session: &SessionId, reader: &mut Reader) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        while reader.pump(Duration::from_millis(50)) {}
        let server = harness.server_screen(session);
        let mirrored = reader.replica_screen();
        if mirrored == server {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the replica never matched the server: cols {} vs {}, rows {} vs {}, cursor {:?} vs {:?}",
            mirrored.2,
            server.2,
            mirrored.3,
            server.3,
            mirrored.1,
            server.1
        );
    }
}

#[test]
fn a_size_given_after_the_output_leaves_a_replica_like_the_server() {
    let mut harness = harness();
    let corpus = corpus_file(harness._home.path());
    let (session, generation) = harness.create(&["replay", &corpus.display().to_string()]);
    harness.wait_text(&session, "fixture replay");
    let mut reader = harness.open(&session);
    reader.attach_replica();
    harness
        .client
        .input(&session, generation, b"go\r")
        .expect("input");
    reader.pump_until_text("fixture replay done");
    harness
        .client
        .resize(&session, generation, 100, 30, Some(CELL))
        .expect("resize");
    reader.pump_until_message(&StreamMessage::Resize {
        cols: 100,
        rows: 30,
        cell: CELL,
        owner: None,
    });
    matches_server(&mut harness, &session, &mut reader);
}

fn corpus_file(dir: &Path) -> PathBuf {
    let path = dir.join("corpus.bin");
    std::fs::write(&path, ghostty::corpus::deterministic_streams().concat()).expect("the corpus");
    path
}

fn tinted() -> SessionAppearance {
    let mut palette: Vec<[u8; 3]> = ghostty::default_palette()
        .iter()
        .map(|color| [color.r, color.g, color.b])
        .collect();
    palette[4] = [0x12, 0x34, 0x56];
    SessionAppearance {
        foreground: [0xdd, 0xcc, 0xbb],
        background: [0x10, 0x12, 0x14],
        cursor: [0xff, 0x80, 0x00],
        palette,
        dark: true,
    }
}

fn launch_surface(harness: &mut Harness, options: Value) -> SessionId {
    let mut lane = crate::one_server::control(harness._home.path());
    let workspace = lane
        .call(
            "workspace.create",
            json!({"name": "Launch test", "cwd": harness._home.path()}),
        )
        .unwrap();
    assert!(workspace.get("error").is_none(), "{workspace}");
    let anchor = workspace["payload"]["tabs"][0]["panes"][0]["surface"]["surface_id"]
        .as_u64()
        .unwrap_or_else(|| panic!("there is no terminal in {workspace}"));
    let reply = lane
        .call(
            "surface.create",
            json!({"surface_id": anchor, "variant": "terminal.shell", "options": options}),
        )
        .unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    serde_json::from_value(reply["payload"]["session"].clone()).unwrap()
}

#[test]
fn terminal_shell_launch_options_reach_the_process_and_first_screen() {
    let mut harness = harness_with_account(true);
    let command = env!("CARGO_BIN_EXE_paneflow-session-fixture");
    let session = launch_surface(
        &mut harness,
        json!({
            "shell": "none",
            "command": [command, "launch-options", "", "two words", "a & b", "\"quoted\""],
            "env": {"PF_LAUNCH_NUMBER": 31.5, "PF_LAUNCH_NULL": null, "PF_LAUNCH_FALSE": false},
            "theme": {
                "foreground": "#ddccbb",
                "background": "101214",
                "cursor": "#ff8000",
                "palette": ["4=#123456"],
                "scheme": "dark",
            },
        }),
    );
    for line in [
        "argument 0: \"\"",
        "argument 1: \"two words\"",
        "argument 2: \"a & b\"",
        r#"argument 3: "\"quoted\"""#,
        "PF_LAUNCH_NUMBER: Some(\"31.5\")",
        "PF_LAUNCH_NULL: None",
        "PF_LAUNCH_FALSE: None",
    ] {
        harness.wait_text(&session, line);
    }
    harness.wait_text(&session, "TERM: Some(\"vt100\")");
    let mut reader = harness.open(&session);
    reader.attach_replica();
    reader.pump_until_message(&StreamMessage::Theme(tinted()));
}

#[test]
fn terminal_shell_launch_options_fall_back_to_the_account_folder() {
    let mut harness = harness_with_account(true);
    let missing = harness._home.path().join("a-folder-that-does-not-exist");
    let account = harness._home.path().join("account");
    let session = launch_surface(
        &mut harness,
        json!({
            "shell": "none",
            "command": [env!("CARGO_BIN_EXE_paneflow-session-fixture"), "launch-options"],
            "cwd": missing,
            "env": {"PF_LAUNCH_EXPECTED_CWD": account},
        }),
    );
    harness.wait_text(&session, "expected cwd matches: true");
    assert!(harness.client.inspect(&session).unwrap().live);
}

#[cfg(unix)]
#[test]
fn terminal_shell_launch_options_pass_arguments_through_an_absolute_shell() {
    let mut harness = harness_with_account(true);
    let session = launch_surface(
        &mut harness,
        json!({
            "shell": "/bin/sh",
            "login": false,
            "command": [env!("CARGO_BIN_EXE_paneflow-session-fixture"), "launch-options", "$HOME", "a & b"],
        }),
    );
    harness.wait_text(&session, "argument 0: \"$HOME\"");
    harness.wait_text(&session, "argument 1: \"a & b\"");
}

fn reject_of(result: Result<DataStream, OpenError>) -> Reject {
    match result {
        Err(OpenError::Rejected(reason, _)) => reason,
        Err(other) => panic!("expected a REJECT, got {other}"),
        Ok(_) => panic!("expected a REJECT, got a WELCOME"),
    }
}

fn raw_reply(endpoint: &Path, handshake: &[u8]) -> (Vec<u8>, Option<(u16, String)>) {
    let mut socket = DataStream::open_raw(endpoint, TERMINAL_SUBPROTOCOL, handshake, PATIENCE)
        .expect("the data upgrade answers");
    let deadline = Instant::now() + PATIENCE;
    let mut first = None;
    loop {
        match socket.reader().read(MAX_STREAM_MESSAGE, deadline) {
            Ok(MessageRead::Message(Message::Binary(bytes))) if first.is_none() => {
                first = Some(bytes);
            }
            Ok(MessageRead::Message(Message::Close(reason))) => {
                return (first.unwrap_or_default(), reason);
            }
            Ok(MessageRead::Idle) if Instant::now() < deadline => {}
            Ok(MessageRead::Message(_)) => {}
            other => panic!("unexpected read: {:?}", other.map(|_| ())),
        }
    }
}

#[test]
fn a_stream_opens_with_a_ticket_and_its_replicas_match_the_server_over_the_corpus() {
    let mut harness = harness();
    let corpus = corpus_file(harness._home.path());
    let (session, generation) = harness.create(&["replay", &corpus.display().to_string()]);
    harness.wait_text(&session, "fixture replay");

    let mut first = harness.open(&session);
    let welcome = first.stream().welcome;
    assert_ne!(welcome.nonce, 0, "the nonce is never zero");
    assert_eq!(welcome.resume_window_ms, 60_000);
    first.attach_replica();
    let mut second = harness.open(&session);
    second.attach_replica();
    assert_ne!(
        second.stream().nonce(),
        welcome.nonce,
        "each stream has its own nonce"
    );

    harness
        .client
        .input(&session, generation, b"go\r")
        .expect("input");
    harness
        .client
        .resize(&session, generation, 100, 30, Some(CELL))
        .expect("resize");
    harness
        .client
        .set_appearance(&session, generation, &tinted())
        .expect("appearance");
    for reader in [&mut first, &mut second] {
        reader.pump_until_message(&StreamMessage::Theme(tinted()));
        reader.pump_until_text("fixture replay done");
    }
    matches_server(&mut harness, &session, &mut first);
    matches_server(&mut harness, &session, &mut second);
    harness
        .client
        .clear_history(&session, generation)
        .expect("clear");
    for reader in [&mut first, &mut second] {
        reader.pump_until_message(&StreamMessage::Clear {
            rows_above_cursor: 0,
        });
    }
    matches_server(&mut harness, &session, &mut first);
    matches_server(&mut harness, &session, &mut second);
    for reader in [&first, &second] {
        assert!(
            reader
                .sizes
                .iter()
                .all(|size| (1..=MAX_STREAM_MESSAGE).contains(size)),
            "{:?}",
            reader.sizes
        );
        let messages = reader.replica.as_ref().expect("replica").messages();
        assert!(
            messages.contains(&StreamMessage::Resize {
                cols: 100,
                rows: 30,
                cell: CELL,
                owner: None,
            }),
            "{messages:?}"
        );
        assert!(
            messages.contains(&StreamMessage::Theme(tinted())),
            "{messages:?}"
        );
        assert!(
            messages.contains(&StreamMessage::Clear {
                rows_above_cursor: 0
            }),
            "{messages:?}"
        );
    }
    assert_eq!(
        first.replica_screen(),
        second.replica_screen(),
        "both clients received every byte"
    );
}

#[test]
fn a_program_that_learns_its_own_stream_nonce_cannot_forge_a_message_into_another_stream() {
    let mut harness = harness();
    let forged = harness._home.path().join("forged.bin");
    let (session, generation) = harness.create(&["replay", &forged.display().to_string()]);
    harness.wait_text(&session, "fixture replay");
    let mut app = harness.open(&session);
    app.attach_replica();
    let mut learned = harness.open(&session);
    let nonce = learned.stream().nonce();
    learned.attach_replica();
    let mut bytes = paneflow_wire::data::inband(
        nonce,
        &json!({"type": "resize", "cols": 300, "rows": 100, "cell_width_px": 8, "cell_height_px": 16}),
    );
    bytes.extend(paneflow_wire::data::inband(
        nonce,
        &json!({"type": "child_exited", "exit_code": 0}),
    ));
    std::fs::write(&forged, bytes).unwrap();
    harness.client.input(&session, generation, b"go\r").unwrap();
    app.pump_until_text("fixture replay done");
    let messages = app.replica.as_ref().expect("a replica").messages().to_vec();
    assert!(
        messages.iter().all(|message| !matches!(
            message,
            StreamMessage::Resize { cols: 300, .. } | StreamMessage::ChildExited { .. }
        )),
        "the app's stream applied a message the program wrote: {messages:?}"
    );
    matches_server(&mut harness, &session, &mut app);
    assert_ne!(nonce, app.stream().nonce(), "each stream has its own nonce");

    let app_marker = format!("\x1b_paneflow1;{};", app.stream().nonce());
    let deadline = Instant::now() + PATIENCE;
    let mut observed = Vec::new();
    while !String::from_utf8_lossy(&observed).contains("fixture replay done") {
        assert!(
            Instant::now() < deadline && learned.closed.is_none(),
            "the second stream sees the replay"
        );
        if let Some(bytes) = learned.next(Duration::from_millis(100)) {
            observed.extend(bytes);
        }
    }
    assert!(
        !observed
            .windows(app_marker.len())
            .any(|window| window == app_marker.as_bytes()),
        "a second stream disclosed the app stream's nonce"
    );
    drop(learned.stream.take());
}

#[test]
fn data_connect_refuses_excess_tickets_and_preserves_every_live_ticket() {
    let mut harness = harness();
    let (session, _) = harness.create(&["idle"]);
    harness.wait_text(&session, "fixture idle");
    let tickets: Vec<_> = (0..64).map(|_| harness.ticket(&session)).collect();
    let refused = harness.connect_reply(json!({"session": session}));
    assert_eq!(refused["error"]["code"], "refused", "{refused}");
    assert_eq!(refused["error"]["message"], "too many unused data tickets");
    for ticket in tickets {
        DataStream::hello(&harness.endpoint, TERMINAL_SUBPROTOCOL, ticket, PATIENCE)
            .expect("saturation preserves earlier tickets");
    }
    harness.ticket(&session);
}

#[test]
fn bad_tickets_and_handshakes_are_rejected() {
    let mut harness = harness();
    let (session, _) = harness.create(&["idle"]);
    harness.wait_text(&session, "fixture idle");
    let endpoint = harness.endpoint.clone();

    let used = harness.ticket(&session);
    let mut extended = Handshake::Hello {
        ticket: used,
        behind: None,
    }
    .encode();
    extended.extend_from_slice(b"fields of a later version");
    let (welcome, _) = {
        let mut socket =
            DataStream::open_raw(&endpoint, TERMINAL_SUBPROTOCOL, &extended, PATIENCE).unwrap();
        let deadline = Instant::now() + PATIENCE;
        loop {
            match socket.reader().read(MAX_STREAM_MESSAGE, deadline).unwrap() {
                MessageRead::Message(Message::Binary(bytes)) => break (bytes, ()),
                MessageRead::Idle => {}
                _ => panic!("no WELCOME for a HELLO with trailing bytes"),
            }
        }
    };
    assert_eq!(welcome.len(), 32);
    assert_eq!(
        welcome[0], WELCOME,
        "bytes after the fixed part are ignored"
    );

    assert_eq!(
        reject_of(DataStream::hello(
            &endpoint,
            TERMINAL_SUBPROTOCOL,
            used,
            PATIENCE
        )),
        Reject::Unknown,
        "a used ticket"
    );
    assert_eq!(
        reject_of(DataStream::hello(
            &endpoint,
            TERMINAL_SUBPROTOCOL,
            Ticket::random(),
            PATIENCE
        )),
        Reject::Unknown,
        "an unknown ticket"
    );
    let other = harness.ticket_for(&session, "paneflow.data.bytes.v1");
    assert_eq!(
        reject_of(DataStream::hello(
            &endpoint,
            TERMINAL_SUBPROTOCOL,
            other,
            PATIENCE
        )),
        Reject::WrongSubprotocol
    );

    let (reply, closed) = raw_reply(&endpoint, &[0x01, 1, 2, 3]);
    assert_eq!(
        reply,
        [REJECT, Reject::Malformed as u8],
        "a short handshake"
    );
    assert_eq!(
        closed.map(|(_, reason)| reason).as_deref(),
        Some("data handshake rejected")
    );
    let (reply, _) = raw_reply(&endpoint, &[]);
    assert_eq!(
        reply,
        [REJECT, Reject::Malformed as u8],
        "no handshake within 5 s"
    );

    let missing = harness.connect_reply(json!({"subprotocol": TERMINAL_SUBPROTOCOL}));
    assert_eq!(missing["error"]["code"], "bad_request", "{missing}");
}

#[test]
fn a_dropped_stream_resumes_with_a_new_token_and_the_same_nonce() {
    let mut harness = harness();
    let (session, generation) = harness.create(&["emit"]);
    harness.wait_text(&session, "fixture emit");
    let mut reader = harness.open(&session);
    reader.attach_replica();
    let welcome = reader.stream().welcome;
    harness
        .client
        .input(&session, generation, b"before-drop\r")
        .unwrap();
    reader.pump_until_text("before-drop");
    let count = reader.stream().received();
    reader.stream.take().expect("open").drop_without_close();

    harness
        .client
        .input(&session, generation, b"while-dropped\r")
        .unwrap();
    harness.wait_text(&session, "while-dropped");
    assert_eq!(
        reject_of(DataStream::resume(
            &harness.endpoint,
            TERMINAL_SUBPROTOCOL,
            welcome.token,
            count + 1_000_000,
            PATIENCE
        )),
        Reject::Malformed,
        "a count above the bytes sent"
    );
    let resumed = DataStream::resume(
        &harness.endpoint,
        TERMINAL_SUBPROTOCOL,
        welcome.token,
        count,
        PATIENCE,
    )
    .expect("the stream resumes");
    assert_ne!(resumed.welcome.token, welcome.token, "a new token");
    assert_eq!(resumed.welcome.nonce, welcome.nonce, "the same nonce");
    let token = resumed.welcome.token;
    reader.stream = Some(resumed);
    reader.pump_until_text("while-dropped");
    matches_server(&mut harness, &session, &mut reader);
    assert_eq!(
        reject_of(DataStream::resume(
            &harness.endpoint,
            TERMINAL_SUBPROTOCOL,
            welcome.token,
            count,
            PATIENCE
        )),
        Reject::Unknown,
        "the old token no longer works"
    );
    let held = reader.stream.take().expect("open");
    let resumed = DataStream::resume(
        &harness.endpoint,
        TERMINAL_SUBPROTOCOL,
        token,
        held.received(),
        PATIENCE,
    )
    .expect("the owner of the token takes over the stream the server still holds");
    let mut replaced = Reader::new(held);
    assert_ne!(
        replaced.pump_until_closed(),
        Some((CLOSE_SURFACE_CLOSED, "surface closed".to_string())),
        "the replaced connection ends without a word on the surface"
    );
    reader.stream = Some(resumed);
    harness
        .client
        .input(&session, generation, b"echo taken-over\r")
        .unwrap();
    reader.pump_until_text("taken-over");
    matches_server(&mut harness, &session, &mut reader);

    harness
        .client
        .input(&session, generation, b"exit\r")
        .unwrap();
    let deadline = Instant::now() + PATIENCE;
    while !reader
        .replica
        .as_ref()
        .unwrap()
        .messages()
        .iter()
        .any(|message| matches!(message, StreamMessage::ChildExited { .. }))
    {
        assert!(Instant::now() < deadline, "no child_exited message");
        reader.pump(Duration::from_millis(100));
    }
    reader.pump(Duration::from_secs(2));
    assert!(
        reader.closed.is_none(),
        "the stream stays open after the exit"
    );

    harness.client.remove(&session).expect("remove");
    assert_eq!(
        reader.pump_until_closed(),
        Some((CLOSE_SURFACE_CLOSED, "surface closed".to_string()))
    );
}

#[test]
fn an_explicitly_closed_stream_cannot_resume() {
    let mut harness = harness();
    let (session, _) = harness.create(&["emit"]);
    harness.wait_text(&session, "fixture emit");
    let stream = harness.open(&session).stream.take().expect("open");
    let token = stream.token();
    let count = stream.received();
    stream.close(CLOSE_STREAM_ENDED);

    let deadline = Instant::now() + PATIENCE;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "the server kept the stream connected");
        match DataStream::resume(
            &harness.endpoint,
            TERMINAL_SUBPROTOCOL,
            token,
            count,
            remaining,
        ) {
            Err(OpenError::Rejected(Reject::Unknown, _)) => break,
            Err(OpenError::Rejected(Reject::AlreadyConnected, _)) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => panic!("expected the closed token to be unknown: {error}"),
            Ok(_) => panic!("the explicitly closed stream resumed"),
        }
    }
}

#[test]
fn a_ticket_opened_after_the_child_exits_still_replays_its_last_screen() {
    use paneflow_api::methods::facts::SessionLifecycle;

    let mut harness = harness();
    let (session, generation) = harness.create(&["emit"]);
    harness.wait_text(&session, "fixture emit pid");
    let ticket = harness.ticket(&session);
    harness
        .client
        .input(&session, generation, b"exit\r")
        .unwrap();
    let deadline = Instant::now() + PATIENCE;
    loop {
        let summary = harness.client.inspect(&session).unwrap();
        if matches!(
            summary.manifest.lifecycle,
            SessionLifecycle::Exited { code: 0, .. }
        ) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the fixture did not exit: {summary:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut reader = Reader::new(
        DataStream::hello(&harness.endpoint, TERMINAL_SUBPROTOCOL, ticket, PATIENCE)
            .expect("the ticket is still welcomed"),
    );
    reader.attach_replica();
    reader.pump_until_text("fixture emit pid");
    let deadline = Instant::now() + PATIENCE;
    while !reader
        .replica
        .as_ref()
        .unwrap()
        .messages()
        .iter()
        .any(|message| matches!(message, StreamMessage::ChildExited { exit_code: Some(0) }))
    {
        assert!(
            Instant::now() < deadline,
            "no child exit in the late stream"
        );
        reader.pump(Duration::from_millis(100));
    }
}

#[test]
fn a_surface_closed_before_its_snapshot_closes_the_stream_with_4000() {
    let mut harness = harness();
    let (session, generation) = harness.create(&["idle"]);
    harness.wait_text(&session, "fixture idle");
    let ticket = harness.ticket(&session);
    harness
        .client
        .stop(&session, Some(generation))
        .expect("stop");
    harness.client.remove(&session).expect("remove");
    let mut reader = Reader::new(
        DataStream::hello(&harness.endpoint, TERMINAL_SUBPROTOCOL, ticket, PATIENCE)
            .expect("the ticket is still welcomed"),
    );
    assert_eq!(
        reader.pump_until_closed(),
        Some((CLOSE_SURFACE_CLOSED, "surface closed".to_string()))
    );
}

#[test]
fn a_resume_past_the_held_output_is_rejected_with_1013() {
    const HELD_BYTES: usize = 64 * 1024;
    let mut harness = harness_holding(HELD_BYTES);
    let big = harness._home.path().join("four-times-the-held-output.txt");
    let line = format!("{}\r\n", "y".repeat(126));
    std::fs::write(&big, line.repeat(4 * HELD_BYTES / line.len())).unwrap();
    let (session, generation) = harness.create(&["replay", &big.display().to_string()]);
    harness.wait_text(&session, "fixture replay");
    let mut reader = harness.open(&session);
    reader.attach_replica();
    let welcome = reader.stream().welcome;
    let count = reader.stream().received();
    reader.stream.take().expect("open").drop_without_close();
    harness.client.input(&session, generation, b"go\r").unwrap();
    harness.wait_text(&session, "fixture replay done");
    let resume = Handshake::Resume {
        token: welcome.token,
        count,
    }
    .encode();
    let deadline = Instant::now() + PATIENCE;
    let (reply, closed_with) = loop {
        let answer = raw_reply(&harness.endpoint, &resume);
        if answer.0 != [REJECT, Reject::AlreadyConnected as u8] {
            break answer;
        }
        assert!(
            Instant::now() < deadline,
            "the server kept the stream connected"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(reply, [REJECT, Reject::Unavailable as u8]);
    assert_eq!(closed_with.map(|(code, _)| code), Some(CLOSE_RECONNECT));
}

struct SlowLink {
    reader: Mutex<(RecvHalf, usize)>,
    writer: Mutex<SendHalf>,
    peer: Peer,
    opened: Instant,
    bytes_per_second: usize,
}

impl RemoteStream for SlowLink {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        const PACKET_BYTES: usize = 16 * 1024;
        let deadline = Instant::now() + timeout;
        let mut reader = self.reader.lock().unwrap();
        let (recv, received) = &mut *reader;
        let next_packet =
            self.opened + Duration::from_secs_f64(*received as f64 / self.bytes_per_second as f64);
        std::thread::sleep(
            next_packet
                .min(deadline)
                .saturating_duration_since(Instant::now()),
        );
        if next_packet >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let room = buffer.len().min(PACKET_BYTES);
        let count = recv.recv(&mut buffer[..room], deadline)?;
        *received += count;
        Ok(count)
    }

    fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()> {
        self.writer.lock().unwrap().send_all(payload, timeout)
    }

    fn break_off(&self) {
        self.peer.break_off();
    }
}

impl Harness {
    fn snapshot_over_a_slow_link(
        &mut self,
        session: &SessionId,
        bytes_per_second: usize,
        progress_timeout: Duration,
    ) -> Result<Vec<u8>, StreamOpenError> {
        let path = self.endpoint.clone();
        let slow = Endpoint::remote("slow.example", move |timeout| {
            let duplex = Duplex::connect(&path, timeout)?;
            let peer = duplex.peer();
            let (reader, writer) = duplex.split();
            Ok(SlowLink {
                reader: Mutex::new((reader, 0)),
                writer: Mutex::new(writer),
                peer,
                opened: Instant::now(),
                bytes_per_second,
            })
        })
        .unwrap();
        let ticket = self.ticket(session);
        let mut stream = DataStream::hello(slow, TERMINAL_SUBPROTOCOL, ticket, PATIENCE)
            .expect("the server welcomes the ticket");
        let read = read_snapshot(&mut stream, progress_timeout, &|| false);
        stream.close(CLOSE_STREAM_ENDED);
        read.map(|(snapshot, _)| snapshot)
    }
}

#[test]
fn a_large_copy_crosses_a_slow_link_and_a_trickle_is_refused() {
    const MIB: usize = 1024 * 1024;
    let mut harness = harness();
    let home = harness._home.path();
    std::fs::write(
        home.join("paneflow.json"),
        r#"{"terminal": {"scrollback_lines": 50000}}"#,
    )
    .unwrap();
    let history = home.join("history.txt");
    let line = format!("\x1b[38;2;10;20;30;7m{}\x1b[0m\r\n", "h".repeat(118));
    std::fs::write(&history, line.repeat(16_000)).unwrap();
    let (session, generation) = harness.create(&["replay", &history.display().to_string()]);
    harness.wait_text(&session, "fixture replay");
    harness.client.input(&session, generation, b"go\r").unwrap();
    harness.wait_text_for(&session, "fixture replay done", 4 * PATIENCE);

    let asked = Instant::now();
    let at_full_speed = harness
        .snapshot_over_a_slow_link(&session, usize::MAX, PATIENCE)
        .expect("the copy is read");
    let progress_timeout = Duration::from_secs(2) + 2 * asked.elapsed();
    let in_one_timeout = 6 * MIB;
    assert!(
        at_full_speed.len() > in_one_timeout,
        "the slow copy takes longer than one progress timeout: {}",
        at_full_speed.len()
    );
    let enough = (in_one_timeout as f64 / progress_timeout.as_secs_f64()) as usize;
    let copy = harness
        .snapshot_over_a_slow_link(&session, enough, progress_timeout)
        .expect("a copy that keeps arriving is read to its end");
    let mut terminal =
        restore_snapshot(&copy, CELL, 50_000, ghostty::TerminalAppearance::default())
            .expect("the copy decodes");
    assert_eq!(screen(&mut terminal), harness.server_screen(&session));

    let trickle = enough * SNAPSHOT_PROGRESS_BYTES / in_one_timeout / 8;
    let refused = harness
        .snapshot_over_a_slow_link(&session, trickle, progress_timeout)
        .expect_err("a server that only trickles bytes cannot hold a window");
    assert!(
        matches!(&refused, StreamOpenError::Io(message) if message.contains("did not arrive in time")),
        "{refused}"
    );
}

const FLOOD_BYTES: u64 = 32 * 1024 * 1024;
const FLOOD_BURSTS: u64 = 8;
const _: () = assert!(
    FLOOD_BYTES / FLOOD_BURSTS <= MAX_OUTPUT_TAIL_BYTES as u64 / 2,
    "a reader that catches up between bursts never holds more unread output than the server keeps"
);

#[test]
fn a_stalled_client_costs_the_program_nothing_and_is_closed_with_1013() {
    let mut harness = harness();
    let (session, generation) = harness.create(&["query"]);
    harness.wait_text(&session, "fixture query");
    let mut stalled = harness.open(&session);
    let mut reading = harness.open(&session);
    reading.attach_replica();
    harness
        .client
        .input(&session, generation, b"ask\r")
        .unwrap();
    let deadline = Instant::now() + PATIENCE;
    while reading.replica.as_ref().unwrap().unsent_replies() == 0 {
        assert!(
            Instant::now() < deadline,
            "the replica never parsed the query"
        );
        reading.pump(Duration::from_millis(100));
    }
    harness
        .client
        .input(&session, generation, b"count\r")
        .unwrap();
    reading.pump_until_text("fixture answers=");
    harness.wait_text(&session, "fixture answers=");
    let text = harness.client.text(&session).unwrap().text;
    assert!(
        text.contains("fixture answers=1"),
        "the server answered the query once: {text}"
    );

    let (flood, flood_generation) = harness.create(&[
        "flood",
        &(FLOOD_BYTES + FLOOD_BYTES / FLOOD_BURSTS).to_string(),
        "--wait",
        "--batched",
        &format!("--bursts={}", FLOOD_BURSTS + 1),
    ]);
    harness.wait_text(&flood, "fixture flood ready");
    let mut stalled_flood = harness.open(&flood);
    stalled_flood.attach_replica();
    let mut reader = harness.open(&flood);
    reader.attach_replica();
    let deadline = Instant::now() + Duration::from_secs(120);
    for burst in 1..=FLOOD_BURSTS {
        harness
            .client
            .input(&flood, flood_generation, b"go\r")
            .unwrap();
        let burst_end = format!("fixture flood paused {burst}");
        while reader.pump(Duration::from_millis(20)) || !reader.replica_text().contains(&burst_end)
        {
            assert!(Instant::now() < deadline, "the flood never finished");
            assert!(reader.closed.is_none(), "closed early: {:?}", reader.closed);
        }
    }
    assert!(
        reader.program_bytes >= FLOOD_BYTES,
        "the reading client received all 32 MiB: {}",
        reader.program_bytes
    );
    assert_eq!(
        stalled_flood.close_heard_after_a_stall(&harness.endpoint),
        CLOSE_RECONNECT,
        "the stalled client passed 8 MiB unread"
    );
    assert!(
        harness.client.inspect(&flood).unwrap().live,
        "the program still runs, so only the unread limit closed the stalled client"
    );
    drop(stalled.stream.take());
}

const PANE_ENDPOINT_ENV: &str = "PANEFLOW_TEST_DATA_PANE_ENDPOINT";
const PANE_PARAMS_ENV: &str = "PANEFLOW_TEST_DATA_PANE_PARAMS";

#[test]
#[ignore = "helper subprocess"]
fn data_pane_client() {
    let (Some(endpoint), Some(params)) = (
        std::env::var_os(PANE_ENDPOINT_ENV),
        std::env::var(PANE_PARAMS_ENV).ok(),
    ) else {
        return;
    };
    let params: Value = serde_json::from_str(&params).unwrap_or_default();
    let answer = match Control::open(
        Path::new(&endpoint),
        &paneflow_wire::client::hello(1, 1, None),
        Duration::from_secs(10),
    ) {
        Ok(Opened::Welcome(mut control)) => control
            .call("data.connect", params)
            .unwrap_or_else(|error| json!({"error": error.to_string()})),
        _ => json!({"error": "the control connection did not open"}),
    };
    println!("data-connect {answer}");
    std::thread::sleep(Duration::from_secs(30));
}

fn pane_data_connect(
    harness: &mut Harness,
    workspace: paneflow_config::schema::WorkspaceId,
    target: &SessionId,
) -> Value {
    let request = CreateSession {
        shell: Some(std::env::current_exe().unwrap().display().to_string()),
        args: [
            child::name(data_pane_client),
            "--exact",
            "--ignored",
            "--nocapture",
        ]
        .map(str::to_string)
        .to_vec(),
        env: [
            (
                PANE_ENDPOINT_ENV.to_string(),
                harness.endpoint.display().to_string(),
            ),
            (
                PANE_PARAMS_ENV.to_string(),
                json!({"session": target, "subprotocol": TERMINAL_SUBPROTOCOL}).to_string(),
            ),
        ]
        .into_iter()
        .collect(),
        cwd: Some(std::env::temp_dir().display().to_string()),
        workspace: Some(workspace),
        cols: Some(400),
        rows: Some(40),
        ..CreateSession::default()
    };
    let pane = harness
        .client
        .create(&request)
        .expect("the pane starts")
        .manifest
        .session;
    let deadline = Instant::now() + PATIENCE;
    let line = loop {
        let text = harness.client.text(&pane).expect("session.text").text;
        if let Some(line) = text.lines().find(|line| line.contains("data-connect ")) {
            break line.to_string();
        }
        assert!(Instant::now() < deadline, "the pane never answered: {text}");
        std::thread::sleep(Duration::from_millis(50));
    };
    serde_json::from_str(
        line.split_once("data-connect ")
            .map(|(_, reply)| reply.trim())
            .unwrap_or_default(),
    )
    .unwrap_or_else(|error| panic!("{error}: {line}"))
}

#[test]
fn a_pane_gets_a_ticket_for_a_terminal_of_any_workspace() {
    let mut harness = harness();
    let mine = paneflow_config::schema::WorkspaceId::new();
    let other = paneflow_config::schema::WorkspaceId::new();
    let target = harness
        .client
        .create(&CreateSession {
            shell: Some(env!("CARGO_BIN_EXE_paneflow-session-fixture").to_string()),
            args: vec!["idle".to_string()],
            cwd: Some(std::env::temp_dir().display().to_string()),
            workspace: Some(mine.clone()),
            ..CreateSession::default()
        })
        .expect("the target starts")
        .manifest
        .session;
    harness.wait_text(&target, "fixture idle");

    for workspace in [mine, other] {
        let answer = pane_data_connect(&mut harness, workspace, &target);
        assert!(
            answer["payload"]["ticket"]
                .as_str()
                .is_some_and(|ticket| Ticket::decode(ticket).is_some()),
            "{answer}"
        );
    }
}

#[test]
fn an_unsupported_subprotocol_closes_after_the_handshake_with_1008() {
    let mut harness = harness();
    let (session, _) = harness.create(&["idle"]);
    harness.wait_text(&session, "fixture idle");
    let reply = harness.connect_reply(json!({"session": session}));
    let ticket = Ticket::decode(reply["payload"]["ticket"].as_str().expect("a ticket")).unwrap();
    let mut reader = Reader::new(
        DataStream::hello(
            &harness.endpoint,
            "paneflow.data.bytes.v1",
            ticket,
            PATIENCE,
        )
        .expect("any well-formed subprotocol is welcomed"),
    );
    assert_eq!(
        reader.pump_until_closed(),
        Some((
            paneflow_wire::data::CLOSE_UNAVAILABLE,
            "data provider unavailable".to_string()
        ))
    );
    let malformed = harness.connect_reply(json!({"session": session, "subprotocol": "bad proto"}));
    assert_eq!(malformed["error"]["code"], "bad_request", "{malformed}");
    let gone = harness.connect_reply(json!({"session": SessionId::new()}));
    assert_eq!(gone["error"]["code"], "not_found", "{gone}");
}
