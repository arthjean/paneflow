#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use paneflow_api::methods::host::ServerPluginStatus;
use paneflow_files::{Entry, Kind, Writer};
use paneflow_wire::bytes::{self, BYTES_SUBPROTOCOL, ByteStream, EndCode};
use paneflow_wire::client::{Control, Received};
use paneflow_wire::data::{
    DataStream, InbandScanner, Piece, StreamRead, TERMINAL_SUBPROTOCOL, Ticket,
};
use paneflow_wire::link::{Link, LinkEvent, LinkHello};
use serde_json::{Value, json};

use crate::one_server::{Server, control, serve, server_executable, stop_child};

mod cut_input;
mod lost_there;

const PATIENCE: Duration = Duration::from_secs(60);

type Heard = Arc<Mutex<Vec<u8>>>;

pub(crate) struct Machine {
    server: Server,
    home: tempfile::TempDir,
}

impl Machine {
    fn start(flags: &[&str]) -> Self {
        Self::scripted("", flags)
    }

    fn scripted(init: &str, flags: &[&str]) -> Self {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("init.lua"), init).unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        std::fs::write(
            home.path().join("paneflow.json"),
            json!({"default_shell": shell, "shell_integration": false}).to_string(),
        )
        .unwrap();
        let server = serve(home.path(), &server_executable(), flags);
        drop(control(home.path()));
        Self { home, server }
    }

    pub(crate) fn listening() -> Self {
        Self::start(&["--allow-anonymous", "--extra-listen", "tcp://127.0.0.1:0"])
    }

    pub(crate) fn address(&self) -> String {
        let status = asked(&mut control(self.home.path()), "server.status", json!({}));
        status["listeners"][1]["addresses"][0]
            .as_str()
            .unwrap()
            .to_owned()
    }

    pub(crate) fn sessions(&self) -> Vec<Value> {
        let listed = asked(&mut control(self.home.path()), "session.list", json!({}));
        listed["sessions"].as_array().unwrap().clone()
    }
}

fn asked(client: &mut Control, method: &str, payload: Value) -> Value {
    let answer = client.call(method, payload).unwrap();
    assert!(answer.get("error").is_none(), "{method}: {answer}");
    answer["payload"].clone()
}

fn wait_for<T>(what: &str, ready: impl FnMut() -> Option<T>) -> T {
    wait_within(what, PATIENCE, ready)
}

fn wait_within<T>(what: &str, patience: Duration, mut ready: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + patience;
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn read_head(from: &mut TcpStream) -> Vec<u8> {
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    while !head.ends_with(b"\r\n\r\n") && matches!(from.read(&mut byte), Ok(1)) {
        head.push(byte[0]);
    }
    head
}

fn name_the_far_address(from: &mut TcpStream, to: &mut TcpStream, names: (&str, &str)) {
    let request = read_head(from);
    let request = String::from_utf8_lossy(&request).replace(names.0, names.1);
    let _ = to.write_all(request.as_bytes());
}

fn copy(mut from: TcpStream, mut to: TcpStream, heard: Option<Heard>) {
    let mut buffer = [0_u8; 16 * 1024];
    while let Ok(read @ 1..) = from.read(&mut buffer) {
        if let Some(heard) = &heard {
            heard.lock().unwrap().extend(&buffer[..read]);
        }
        if to.write_all(&buffer[..read]).is_err() {
            break;
        }
    }
    let _ = to.shutdown(Shutdown::Both);
}

fn claim_an_older_server(from: &mut TcpStream, to: &mut TcpStream, newest: u32) {
    let mut head = [0_u8; 4];
    if from.read_exact(&mut head[..2]).is_err() {
        return;
    }
    let mut size = usize::from(head[1] & 0x7f);
    let mut frame = head[..2].to_vec();
    if size == 126 {
        from.read_exact(&mut head[..2]).unwrap();
        size = usize::from(u16::from_be_bytes([head[0], head[1]]));
        frame.extend(&head[..2]);
    }
    let mut mask = [0_u8; 4];
    from.read_exact(&mut mask).unwrap();
    frame.extend(mask);
    let mut body = vec![0; size];
    from.read_exact(&mut body).unwrap();
    let flip = |bytes: &mut [u8]| {
        for (at, byte) in bytes.iter_mut().enumerate() {
            *byte ^= mask[at % 4];
        }
    };
    flip(&mut body);
    let spoken = paneflow_api::history::API_REVISION;
    let text = String::from_utf8_lossy(&body);
    let older = text.replace(
        &format!("\"api_revision\":{spoken}"),
        &format!("\"api_revision\":{newest:>2}"),
    );
    if older != text {
        body = older.into_bytes();
        assert_eq!(body.len(), size);
    }
    flip(&mut body);
    frame.extend(body);
    let _ = to.write_all(&frame);
}

fn relay(
    mut near: TcpStream,
    mut far: TcpStream,
    names: (String, String),
    newest: Option<u32>,
    heard: Option<Heard>,
) {
    let (back, to_near) = (far.try_clone().unwrap(), near.try_clone().unwrap());
    std::thread::spawn(move || {
        name_the_far_address(&mut near, &mut far, (&names.0, &names.1));
        if let Some(newest) = newest {
            claim_an_older_server(&mut near, &mut far, newest);
        }
        copy(near, far, None);
    });
    std::thread::spawn(move || copy(back, to_near, heard));
}

fn overheard(address: String) -> (String, Heard) {
    let (address, heard, _) = relayed(address, None);
    (address, heard)
}

type Cut = Arc<Mutex<Vec<TcpStream>>>;

fn relayed(address: String, newest: Option<u32>) -> (String, Heard, Cut) {
    relayed_while(address, newest, Arc::default())
}

fn relayed_while(
    address: String,
    newest: Option<u32>,
    offline: Arc<AtomicBool>,
) -> (String, Heard, Cut) {
    relayed_to(Arc::new(Mutex::new(address)), newest, offline)
}

fn relayed_to(
    current_address: Arc<Mutex<String>>,
    newest: Option<u32>,
    offline: Arc<AtomicBool>,
) -> (String, Heard, Cut) {
    let open = Cut::default();
    let kept = Arc::clone(&open);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let shown = listener.local_addr().unwrap().to_string();
    let heard = Heard::default();
    let answers = Arc::clone(&heard);
    let named = shown.clone();
    std::thread::spawn(move || {
        for near in listener.incoming().flatten() {
            let mut active = kept.lock().unwrap();
            if offline.load(Ordering::Acquire) {
                continue;
            }
            let address = current_address.lock().unwrap().clone();
            let Ok(far) = TcpStream::connect(&address) else {
                continue;
            };
            active.push(near.try_clone().unwrap());
            drop(active);
            let names = (named.clone(), address);
            relay(near, far, names, newest, Some(Arc::clone(&answers)));
        }
    });
    (shown, heard, open)
}

fn asks_for_a_stream(near: &TcpStream) -> bool {
    const START: &[u8] = b"GET /api/data";
    let mut start = [0_u8; START.len()];
    loop {
        match near.peek(&mut start) {
            Ok(read) if (1..START.len()).contains(&read) => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(read) => return start[..read] == *START,
            Err(_) => return false,
        }
    }
}

fn busy_for_the_second_stream(address: String) -> (String, Cut, Arc<AtomicBool>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let shown = listener.local_addr().unwrap().to_string();
    let named = shown.clone();
    let (streams, refused) = (Cut::default(), Arc::new(AtomicBool::new(false)));
    let (kept, answered) = (Arc::clone(&streams), Arc::clone(&refused));
    std::thread::spawn(move || {
        let mut seen = 0;
        for mut near in listener.incoming().flatten() {
            if asks_for_a_stream(&near) {
                seen += 1;
                if seen == 2 {
                    read_head(&mut near);
                    let busy = b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\n\r\n";
                    near.write_all(busy).unwrap();
                    answered.store(true, Ordering::Release);
                    continue;
                }
                kept.lock().unwrap().push(near.try_clone().unwrap());
            }
            let Ok(far) = TcpStream::connect(&address) else {
                continue;
            };
            relay(near, far, (named.clone(), address.clone()), None, None);
        }
    });
    (shown, streams, refused)
}

fn cutting_every_resumed_stream(address: String) -> (String, Cut, Arc<Mutex<Vec<Instant>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let shown = listener.local_addr().unwrap().to_string();
    let named = shown.clone();
    let (streams, asked_at) = (Cut::default(), Arc::<Mutex<Vec<Instant>>>::default());
    let (kept, asked) = (Arc::clone(&streams), Arc::clone(&asked_at));
    std::thread::spawn(move || {
        for near in listener.incoming().flatten() {
            let Ok(far) = TcpStream::connect(&address) else {
                continue;
            };
            let heard = Heard::default();
            if asks_for_a_stream(&near) {
                let mut asked = asked.lock().unwrap();
                asked.push(Instant::now());
                let stream = near.try_clone().unwrap();
                if asked.len() == 1 {
                    kept.lock().unwrap().push(stream);
                } else {
                    let heard = Arc::clone(&heard);
                    std::thread::spawn(move || {
                        wait_for("the answer to a resumed stream", || {
                            let heard = heard.lock().unwrap();
                            let head = heard.windows(4).position(|end| end == b"\r\n\r\n")?;
                            (heard.len() > head + 4).then_some(())
                        });
                        let _ = stream.shutdown(Shutdown::Both);
                    });
                }
            }
            let names = (named.clone(), address.clone());
            relay(near, far, names, None, Some(heard));
        }
    });
    (shown, streams, asked_at)
}

fn tickets_in(heard: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(heard);
    text.match_indices("\"ticket\":\"")
        .filter_map(|(at, name)| text[at + name.len()..].split('"').next())
        .map(str::to_owned)
        .collect()
}

struct Client {
    home: std::path::PathBuf,
    control: Box<Control>,
    received: String,
}

impl Client {
    fn of(machine: &Machine) -> Self {
        Self {
            home: machine.home.path().to_path_buf(),
            control: control(machine.home.path()),
            received: String::new(),
        }
    }

    fn try_call(&mut self, method: &str, payload: Value) -> Value {
        let answer = self.control.call(method, payload).unwrap();
        self.received.push_str(&answer.to_string());
        answer
    }

    fn row_of(&mut self, session: &Value) -> Option<String> {
        let snapshot = self.call("agent.snapshot", json!({}));
        let rows = snapshot["sessions"].as_array().cloned();
        rows?
            .iter()
            .find(|row| row["session"] == *session)
            .map(ToString::to_string)
    }

    fn call(&mut self, method: &str, payload: Value) -> Value {
        let answer = self.try_call(method, payload);
        assert!(answer.get("error").is_none(), "{method}: {answer}");
        answer["payload"].clone()
    }

    fn save_host(&mut self, label: &str, address: &str) -> String {
        let host = json!({"host": {"label": label, "endpoints": [address]}});
        self.call("hosts.put", host)["host"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn open_workspace(&mut self, folder: &Path) -> (u64, u64) {
        self.call("workspace.create", json!({"name": "both", "cwd": folder}));
        let listed = self.call("workspace.list", json!({}));
        let workspace = listed["workspaces"][0]["workspace_id"].as_u64().unwrap();
        self.call("workspace.attach", json!({"workspace_id": workspace}));
        let listed = self.surfaces(workspace);
        (workspace, listed[0]["surface_id"].as_u64().unwrap())
    }

    fn surfaces(&mut self, workspace: u64) -> Vec<Value> {
        self.call(
            "workspace.list_surfaces",
            json!({"workspace_id": workspace}),
        )["surfaces"]
            .as_array()
            .unwrap()
            .clone()
    }

    fn follow(&mut self, session: &Value) -> DataStream {
        let ticket = self.call(
            "data.connect",
            json!({"session": session, "subprotocol": TERMINAL_SUBPROTOCOL}),
        );
        let ticket = Ticket::decode(ticket["ticket"].as_str().unwrap()).unwrap();
        DataStream::hello(
            paneflow_home::host_endpoint_path(&self.home).as_path(),
            TERMINAL_SUBPROTOCOL,
            ticket,
            PATIENCE,
        )
        .unwrap()
    }

    fn type_in(&mut self, session: &Value, line: &str) {
        let data = base64_of(format!("{line}\r").as_bytes());
        self.call("session.input", json!({"session": session, "data": data}));
    }

    fn type_until_taken(&mut self, session: &Value, line: &str) {
        let data = base64_of(format!("{line}\r").as_bytes());
        let params = json!({"session": session, "data": data});
        wait_for("the terminal to take a line", || {
            let answer = self.try_call("session.input", params.clone());
            if answer["error"]["data"]["reason"] == "input_after_a_loss" {
                return None;
            }
            assert!(answer.get("error").is_none(), "{answer}");
            Some(())
        });
    }
}

fn base64_of(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for part in bytes.chunks(3) {
        let bits = (0..3).fold(0_usize, |bits, at| {
            bits << 8 | usize::from(part.get(at).copied().unwrap_or_default())
        });
        for at in 0..4 {
            text.push(if at <= part.len() {
                char::from(DIGITS[bits >> (18 - 6 * at) & 63])
            } else {
                '='
            });
        }
    }
    text
}

fn shows(stream: &mut DataStream, needle: &str) {
    let deadline = Instant::now() + PATIENCE;
    let mut scanner = InbandScanner::new(stream.nonce());
    let mut shown = String::new();
    while !shown.contains(needle) {
        assert!(Instant::now() < deadline, "never showed {needle}: {shown}");
        match stream.read(Duration::from_secs(1)) {
            StreamRead::Bytes(bytes) => {
                for piece in scanner.feed(&bytes) {
                    match piece {
                        Piece::Bytes(bytes) => shown.push_str(&String::from_utf8_lossy(&bytes)),
                        Piece::Message(message) => shown.push_str(&message.to_string()),
                    }
                }
            }
            StreamRead::Idle => {}
            StreamRead::Closed(reason) => panic!("closed: {reason:?}"),
            StreamRead::Dropped => panic!("dropped"),
        }
    }
}

fn following(machine: &Machine, method: &str) -> (Link, Receiver<Value>) {
    let (heard, events) = channel();
    let endpoint = paneflow_home::host_endpoint_path(machine.home.path());
    let hello = LinkHello::new("test", "remote-surfaces", "1");
    let link = Link::open_once(&endpoint, hello, move |_, event| {
        if let LinkEvent::Event { payload, .. } = event {
            let _ = heard.send(payload);
        }
    })
    .unwrap();
    link.follow(method, json!({})).unwrap();
    (link, events)
}

fn heard_about(events: &Receiver<Value>, kind: &str, surface: &Value) -> Value {
    loop {
        let event = events.recv_timeout(PATIENCE).unwrap();
        if event["type"] == kind && event["surface_id"] == *surface {
            return event;
        }
    }
}

fn fixture() -> &'static str {
    env!("CARGO_BIN_EXE_paneflow-session-fixture")
}

#[test]
fn one_tab_holds_a_local_and_a_remote_terminal_that_follows_its_owner() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let (address, heard) = overheard(far.address());
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{address}"));
    let (workspace, local) = client.open_workspace(near.home.path());
    let (_followed, events) = following(&near, "events.follow");
    let created = client.call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host, "surface_id": local, "direction": "vertical",
            "options": {"cwd": far.home.path(), "env": {"PF_TEST_MARK": "from-the-lab"}}}),
    );
    assert_eq!(created["host"], json!(host), "{created}");
    let session = created["session"].clone();
    let there = far.sessions();
    let [there] = there.as_slice() else {
        panic!("{there:?}");
    };
    assert_ne!(there["session"], session);
    assert!(near.sessions().iter().any(|row| row["session"] == session));
    let rows = client.surfaces(workspace);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0]["tab_id"], rows[1]["tab_id"], "{rows:?}");
    let hosts: Vec<_> = rows.iter().map(|row| row["host"].clone()).collect();
    assert!(
        hosts.contains(&Value::Null) && hosts.contains(&json!(host)),
        "{rows:?}"
    );
    let surface = created["surface_id"].clone();
    let told = heard_about(&events, "surface.created", &surface);
    assert_eq!(told["data"]["host"], json!(host), "{told}");
    let host_id = |answer: &Value| answer["host_id"].as_str().map(str::to_owned);
    let (here, away_id) = [&near, &far]
        .map(|machine| {
            let mut client = control(machine.home.path());
            let named = host_id(&asked(&mut client, "server.status", json!({}))).unwrap();
            let types = asked(&mut client, "surface_type.list", json!({}));
            assert_eq!(host_id(&types).as_ref(), Some(&named), "{types}");
            named
        })
        .into();
    for row in &rows {
        let shown_on = if row["host"].is_null() {
            &here
        } else {
            &away_id
        };
        assert_eq!(host_id(row).as_ref(), Some(shown_on), "{row}");
        let described = client.call("surface.describe", json!({"surface_id": row["surface_id"]}));
        assert_eq!(described["surface"]["host"], row["host"], "{described}");
        assert_eq!(
            described["surface"]["host_id"], row["host_id"],
            "{described}"
        );
    }
    let saved = client.call("hosts.list", json!({}));
    let saved = saved["hosts"].as_array().unwrap();
    let lab = saved.iter().find(|saved| saved["id"] == host.as_str());
    assert_eq!(host_id(lab.unwrap()), Some(away_id), "{saved:?}");

    let owner = client.call(
        "surface.own",
        json!({"session": session, "mode": "take", "preferred_size": {"cols": 97, "rows": 31}}),
    )["owner"]
        .clone();
    client.call(
        "terminal.resize",
        json!({"session": session, "cols": 97, "rows": 31}),
    );
    let mut stream = client.follow(&session);
    let mark = if cfg!(windows) {
        "%PF_TEST_MARK%"
    } else {
        "$PF_TEST_MARK"
    };
    client.type_in(&session, &format!("echo said {mark}"));
    shows(&mut stream, "said from-the-lab");
    let mut watcher = control(far.home.path());
    let away = |watcher: &mut Control| {
        asked(
            watcher,
            "session.inspect",
            json!({"session": there["session"]}),
        )
    };
    wait_for("the far size", || {
        let shown = away(&mut watcher).to_string();
        (shown.contains("\"cols\":97") && shown.contains("\"rows\":31")).then_some(())
    });
    wait_for("the far owner", || {
        let far_surface = asked(&mut watcher, "workspace.list", json!({}));
        let id = far_surface["workspaces"][0]["workspace_id"].clone();
        let rows = asked(
            &mut watcher,
            "workspace.list_surfaces",
            json!({"workspace_id": id}),
        );
        (rows["surfaces"][0]["owner"] == owner).then_some(())
    });

    client.type_in(
        &session,
        &format!("\"{}\" emit \"2;named far away\"", fixture()),
    );
    wait_for("the title", || {
        let listed = near.sessions();
        listed
            .iter()
            .find(|row| row["session"] == session)?
            .to_string()
            .contains("named far away")
            .then_some(())
    });
    let mut far_client = Client::of(&far);
    let mut far_stream = far_client.follow(&there["session"]);
    shows(&mut far_stream, "said from-the-lab");
    let palette: Vec<_> = (0..=255_u8).map(|shade| [shade, 16, 32]).collect();
    client.call(
        "session.appearance",
        json!({"session": session, "appearance": {
            "foreground": [17, 34, 51], "background": [250, 251, 252], "cursor": [68, 85, 102],
            "palette": palette, "dark": false,
        }}),
    );
    shows(&mut far_stream, "\"background\":\"fafbfc\"");
    far_client.call(
        "agent.event",
        json!({"session": there["session"], "runtime_generation": 1, "kind": "ai.notification", "tool": "claude",
            "hook_payload": {"hook_event_name": "Notification", "message": "far question"}}),
    );
    wait_for("the agent status", || {
        client
            .row_of(&session)?
            .contains("far question")
            .then_some(())
    });
    client.type_in(&session, "exit");
    client.type_in(&session, "exit");
    wait_for("the end of the terminal", || {
        (!is_live(&near, &session)).then_some(())
    });
    wait_for("the end of the far workspace", || {
        let left = asked(&mut watcher, "workspace.list", json!({}));
        left["workspaces"]
            .as_array()
            .unwrap()
            .is_empty()
            .then_some(())
    });

    let close = json!({"ops": [{"op": "close_surface", "surface": surface}]});
    client.try_call("layout.apply", close);
    let told = heard_about(&events, "surface.closed", &surface);
    assert_eq!(told["data"]["host"], json!(host), "{told}");

    let tickets = tickets_in(&heard.lock().unwrap());
    assert!(!tickets.is_empty(), "the proxy heard no ticket");
    for ticket in tickets {
        assert!(
            !client.received.contains(&ticket),
            "a far ticket was passed on"
        );
    }
}

#[test]
fn a_host_that_cannot_run_the_surface_creates_nothing_and_says_why() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let mut client = Client::of(&near);
    let lab = client.save_host("lab", &format!("ws://{}", far.address()));
    let nowhere = client.save_host("attic", "ws://127.0.0.1:9");
    let (workspace, _) = client.open_workspace(near.home.path());
    let before = near.sessions().len();
    for (host, variant, options, code, said) in [
        ("", "terminal.shell", json!({}), "bad_request", "hosts.list"),
        (
            "host:none",
            "terminal.shell",
            json!({}),
            "not_found",
            "host:none",
        ),
        (
            nowhere.as_str(),
            "terminal.shell",
            json!({}),
            "conflict",
            "attic",
        ),
        (
            lab.as_str(),
            "hologram.cube",
            json!({}),
            "not_found",
            "hologram.cube",
        ),
        (
            lab.as_str(),
            "terminal.shell",
            json!({"cube": 1}),
            "bad_request",
            "lab",
        ),
    ] {
        let answer = client.try_call(
            "surface.create",
            json!({"variant": variant, "host": host, "options": options}),
        );
        assert_eq!(answer["error"]["code"], code, "{answer}");
        let message = answer["error"]["message"].as_str().unwrap();
        assert!(message.contains(said), "{message}");
    }
    assert_eq!(client.surfaces(workspace).len(), 1);
    assert_eq!(near.sessions().len(), before);
    assert!(far.sessions().is_empty());
    let left = asked(&mut control(far.home.path()), "workspace.list", json!({}));
    assert_eq!(left["workspaces"], json!([]));
}

#[test]
fn a_host_of_an_older_revision_runs_the_surface_and_closes_it() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let mut client = Client::of(&near);
    let (_, local) = client.open_workspace(near.home.path());
    for newest in [23, 13, 6, 1] {
        let (address, heard, _) = relayed(far.address(), Some(newest));
        let host = client.save_host(&format!("lab-{newest}"), &format!("ws://{address}"));
        let created = client.call(
            "surface.create",
            json!({"variant": "terminal.shell", "host": host, "surface_id": local,
                "options": {"cwd": far.home.path(), "command": format!("echo made-for-{newest}")}}),
        );
        let session = created["session"].clone();
        let spoken = format!("\"api_revision\":{newest},");
        let answers = String::from_utf8_lossy(&heard.lock().unwrap()).into_owned();
        assert!(answers.contains(&spoken), "{newest}: {answers}");
        shows(&mut client.follow(&session), &format!("made-for-{newest}"));
        client.call("surface.own", json!({"session": session, "mode": "take"}));
        client.call(
            "terminal.resize",
            json!({"session": session, "cols": 91, "rows": 33}),
        );
        wait_for("the far size", || {
            let listed = far.sessions();
            let row = listed.iter().find(|row| row["live"] == true)?.clone();
            let shown = asked(
                &mut control(far.home.path()),
                "session.inspect",
                json!({"session": row["session"]}),
            )
            .to_string();
            shown.contains("\"cols\":91").then_some(())
        });
        client.call("session.stop", json!({"session": session}));
        wait_for("the end of the far terminal", || {
            far.sessions()
                .iter()
                .all(|row| row["live"] == false)
                .then_some(())
        });
    }
}

#[test]
fn a_cut_connection_keeps_both_terminals_and_delivers_the_far_output() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let offline = Arc::new(AtomicBool::new(false));
    let (address, _, open) = relayed_while(far.address(), None, Arc::clone(&offline));
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{address}"));
    let (workspace, local) = client.open_workspace(near.home.path());
    let created = client.call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host, "surface_id": local}),
    );
    let remote = &created["session"];
    let mut stream = client.follow(remote);
    let far_terminal = far
        .sessions()
        .into_iter()
        .find(|row| row["live"] == true)
        .unwrap();
    let far_session = far_terminal["session"].clone();
    let pid = far_terminal["pid"].as_u64().expect("the far shell PID");
    let mut far_client = Client::of(&far);
    far_client.type_in(&far_session, "echo before-the-cut");
    shows(&mut stream, "before-the-cut");
    {
        let mut active = open.lock().unwrap();
        offline.store(true, Ordering::Release);
        for connection in active.drain(..) {
            let _ = connection.shutdown(Shutdown::Both);
        }
    }
    wait_for(
        "the remote pane to show its connection error and retry time",
        || {
            client.surfaces(workspace).iter().find_map(|shown| {
                let availability = &shown["availability"];
                (shown["surface_id"] == created["surface_id"]
                    && availability["reason"] == "remote_connection_lost"
                    && availability["retry_at"]
                        .as_str()
                        .is_some_and(|at| at.ends_with('Z')))
                .then_some(())
            })
        },
    );
    far_client.type_in(&far_session, "echo after-the-cut");
    offline.store(false, Ordering::Release);
    shows(&mut stream, "after-the-cut");
    wait_for(
        "the active remote pane to clear its connection error",
        || {
            client.surfaces(workspace).iter().find_map(|shown| {
                (shown["surface_id"] == created["surface_id"] && shown["availability"].is_null())
                    .then_some(())
            })
        },
    );
    assert!(
        near.sessions()
            .iter()
            .any(|row| row["session"] == *remote && row["live"] == true)
    );
    assert_eq!(
        near.sessions()
            .iter()
            .filter(|row| row["live"] == true)
            .count(),
        2
    );
    let reopened = far.sessions();
    assert!(
        reopened
            .iter()
            .any(|row| row["session"] == far_session && row["pid"] == pid && row["live"] == true)
    );
    client.call("session.stop", json!({"session": remote}));
    wait_for("the remote terminal to stop", || {
        far.sessions()
            .iter()
            .all(|row| row["live"] == false)
            .then_some(())
    });
}

#[test]
fn closing_a_terminal_during_a_cut_reaches_its_host_when_it_returns() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let offline = Arc::new(AtomicBool::new(false));
    let (address, _, open) = relayed_while(far.address(), None, Arc::clone(&offline));
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{address}"));
    let (_, local) = client.open_workspace(near.home.path());
    let created = client.call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host, "surface_id": local}),
    );
    {
        let mut active = open.lock().unwrap();
        offline.store(true, Ordering::Release);
        for connection in active.drain(..) {
            let _ = connection.shutdown(Shutdown::Both);
        }
    }

    client.call("session.stop", json!({"session": created["session"]}));
    assert!(far.sessions().iter().any(|row| row["live"] == true));
    offline.store(false, Ordering::Release);
    wait_for(
        "the closed terminal and its workspace to disappear on the far host",
        || {
            (far.sessions().iter().all(|row| row["live"] == false) && far_workspaces(&far) == 0)
                .then_some(())
        },
    );
    assert!(near.sessions().iter().any(|row| row["live"] == true));
}

#[test]
fn a_closed_terminal_is_stopped_after_the_local_server_restarts_during_the_cut() {
    check_saved_close(false);
}

#[test]
fn a_terminal_closed_during_a_disconnected_restore_still_stops_remotely() {
    check_saved_close(true);
}

fn check_saved_close(close_after_restart: bool) {
    let (mut near, far) = (Machine::start(&[]), Machine::listening());
    let offline = Arc::new(AtomicBool::new(false));
    let (address, _, open) = relayed_while(far.address(), None, Arc::clone(&offline));
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{address}"));
    let (_, local) = client.open_workspace(near.home.path());
    let created = client.call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host, "surface_id": local}),
    );
    let far_id = far
        .sessions()
        .into_iter()
        .find(|row| row["live"] == true)
        .expect("the relayed session")["session"]
        .clone();
    let _ = Client::of(&far).open_workspace(far.home.path());
    let other = far
        .sessions()
        .into_iter()
        .find(|row| row["live"] == true && row["session"] != far_id)
        .expect("the independent session")["session"]
        .clone();
    {
        let mut active = open.lock().unwrap();
        offline.store(true, Ordering::Release);
        for connection in active.drain(..) {
            let _ = connection.shutdown(Shutdown::Both);
        }
    }

    if !close_after_restart {
        client.call("session.stop", json!({"session": created["session"]}));
    }
    client.call("server.stop", json!({}));
    drop(client);
    let child = near.server.child.take().unwrap();
    assert!(stop_child(near.home.path(), child));
    near.server = serve(near.home.path(), &server_executable(), &["--restore"]);
    assert!(is_live(&far, &far_id));
    if close_after_restart {
        let mut client = Client::of(&near);
        wait_for("the saved pane to report its failed remote restore", || {
            let shown = client.call(
                "surface.describe",
                json!({"surface_id": created["surface_id"]}),
            );
            (shown["surface"]["availability"]["reason"] == "restore_failed").then_some(())
        });
        client.call("session.stop", json!({"session": created["session"]}));
    }
    offline.store(false, Ordering::Release);
    wait_for("the saved close to reach the original process", || {
        (!is_live(&far, &far_id)).then_some(())
    });
    assert!(is_live(&far, &other));
}

fn forwarded(control: &mut Control, client: &str, method: &str, payload: Value) -> Value {
    let id = format!("forwarded-{method}");
    let request = json!({"type": "request", "id": id, "method": method, "payload": payload, "forwarded_for": client});
    control.socket().send_json(&request, PATIENCE).unwrap();
    loop {
        match control.next_message() {
            Received::Json(message) if message["id"] == json!(id) => return message,
            Received::Json(_) => {}
            _ => panic!("the server closed the connection"),
        }
    }
}

#[test]
fn a_call_made_for_a_client_gives_it_the_size_and_names_its_ticket() {
    let far = Machine::listening();
    let mut client = Client::of(&far);
    let (workspace, _) = client.open_workspace(far.home.path());
    let session = client.surfaces(workspace)[0]["session"].clone();
    let mut asked_by = control(far.home.path());
    asked(
        &mut asked_by,
        "workspace.attach",
        json!({"workspace_id": workspace}),
    );
    let connect =
        json!({"session": session, "subprotocol": TERMINAL_SUBPROTOCOL, "channel_nonce": "7007"});
    let answer = forwarded(
        &mut asked_by,
        "client:afar",
        "data.connect",
        connect.clone(),
    );
    let issued = &answer["issued_tickets"][0];
    assert_eq!(issued["ticket"], answer["payload"]["ticket"], "{answer}");
    assert_eq!(issued["channel_nonce"], "7007", "{answer}");
    assert_eq!(issued["subprotocol"], TERMINAL_SUBPROTOCOL, "{answer}");
    assert_eq!(issued["expires_in_ms"], 60_000, "{answer}");
    assert!(issued.get("data_ref_id").is_none(), "{answer}");
    let direct = asked_by.call("data.connect", connect).unwrap();
    assert!(direct.get("issued_tickets").is_none(), "{direct}");
    let zero =
        json!({"session": session, "subprotocol": TERMINAL_SUBPROTOCOL, "channel_nonce": "0"});
    let refused = asked_by.call("data.connect", zero).unwrap();
    assert_eq!(refused["error"]["code"], "bad_request", "{refused}");

    let owned = forwarded(
        &mut asked_by,
        "client:afar",
        "surface.own",
        json!({"session": session, "mode": "take"}),
    );
    assert_eq!(owned["payload"]["owner"], "client:afar", "{owned}");
    let size = json!({"session": session, "cols": 71, "rows": 23});
    let refused = asked_by.call("session.resize", size.clone()).unwrap();
    assert_eq!(refused["error"]["code"], "refused", "{refused}");
    let sized = forwarded(&mut asked_by, "client:afar", "terminal.resize", size);
    assert_eq!(sized["payload"]["cols"], 71, "{sized}");
    let given_back = |asked_by: &mut Control, client: &str| {
        let answer = forwarded(
            asked_by,
            client,
            "surface.disown",
            json!({"session": session}),
        );
        answer["payload"]["surfaces"][0]["owner"].clone()
    };
    assert_eq!(given_back(&mut asked_by, "client:other"), "client:afar");
    assert_eq!(given_back(&mut asked_by, "client:afar"), Value::Null);
    let nobody = forwarded(&mut asked_by, "a client\n", "server.status", json!({}));
    assert_eq!(nobody["error"]["code"], "bad_request", "{nobody}");
}

struct Steered {
    address: String,
    frozen: Arc<AtomicBool>,
}

fn steered(address: String, streams_open_after: Duration) -> Steered {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let shown = listener.local_addr().unwrap().to_string();
    let frozen = Arc::new(AtomicBool::new(false));
    let steered = Steered {
        address: shown.clone(),
        frozen: Arc::clone(&frozen),
    };
    std::thread::spawn(move || {
        for (index, mut near) in listener.incoming().flatten().enumerate() {
            let Ok(mut far) = TcpStream::connect(&address) else {
                continue;
            };
            let (mut back, mut to_near) = (far.try_clone().unwrap(), near.try_clone().unwrap());
            let names = (shown.clone(), address.clone());
            let stopped = Arc::clone(&frozen);
            std::thread::spawn(move || {
                if index > 0 {
                    std::thread::sleep(streams_open_after);
                }
                name_the_far_address(&mut near, &mut far, (&names.0, &names.1));
                copy(near, far, None);
            });
            std::thread::spawn(move || {
                let mut buffer = [0_u8; 16 * 1024];
                while let Ok(read @ 1..) = back.read(&mut buffer) {
                    while stopped.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    if to_near.write_all(&buffer[..read]).is_err() {
                        break;
                    }
                }
                let _ = to_near.shutdown(Shutdown::Both);
            });
        }
    });
    steered
}

fn order_of_answers(control: &mut Control, requests: &[(&str, &str, Value)]) -> Vec<String> {
    for (id, method, payload) in requests {
        let request = json!({"type": "request", "id": id, "method": method, "payload": payload});
        control.socket().send_json(&request, PATIENCE).unwrap();
    }
    let mut answered = Vec::new();
    while answered.len() < requests.len() {
        match control.next_message() {
            Received::Json(message) => {
                let id = message["id"].as_str().unwrap_or_default();
                if requests.iter().any(|(asked, ..)| *asked == id) {
                    answered.push(id.to_owned());
                }
            }
            Received::Idle => {}
            _ => panic!("the server closed the connection"),
        }
    }
    answered
}

fn is_live(machine: &Machine, session: &Value) -> bool {
    let rows = machine.sessions();
    rows.iter()
        .any(|row| row["session"] == *session && row["live"] == true)
}

#[test]
fn a_host_that_never_answers_does_not_hold_the_keys_of_a_local_terminal() {
    let near = Machine::start(&[]);
    let mut client = Client::of(&near);
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = client.save_host("mute", &format!("ws://{}", silent.local_addr().unwrap()));
    let (workspace, _) = client.open_workspace(near.home.path());
    let session = client.surfaces(workspace)[0]["session"].clone();
    let create = json!({"variant": "terminal.shell", "host": host});
    let key = json!({"session": session, "data": base64_of(b"x")});
    let answered = order_of_answers(
        &mut client.control,
        &[
            ("far", "surface.create", create.clone()),
            ("again", "surface.create", create),
            ("key", "session.input", key),
        ],
    );
    assert_eq!(answered[0], "key", "{answered:?}");
}

#[test]
fn a_script_that_waits_for_a_host_does_not_hold_the_keys_either() {
    let opens = |key: &str| {
        format!(
            "paneflow.bind('{key}', function() \
               paneflow.surface.create{{ variant = 'terminal.shell', host = 'mute', detached = true }} \
               return true end)"
        )
    };
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = silent.local_addr().unwrap();
    let declared = format!(
        "paneflow.host{{ id = 'mute', label = 'Mute', endpoint = 'ws://{address}' }}\n{}",
        opens("f6")
    );
    let near = Machine::scripted(&declared, &[]);
    let mut client = Client::of(&near);
    let (workspace, surface) = client.open_workspace(near.home.path());
    let session = client.surfaces(workspace)[0]["session"].clone();
    client.call(
        "client.set_script",
        json!({"scripts": [{"name": "keys.lua", "source": opens("f5")}]}),
    );
    for name in ["f5", "f6"] {
        let press = json!({"workspace_id": workspace, "surface_id": surface, "key": {
            "key": name, "mods": "", "consumed_mods": "", "text": "",
            "unshifted_codepoint": 0, "composing": false, "action": "press"}});
        let key = json!({"session": session, "data": base64_of(b"x")});
        let answered = order_of_answers(
            &mut client.control,
            &[
                ("press", "client.key", press),
                ("key", "session.input", key),
            ],
        );
        assert_eq!(answered[0], "key", "{name}: {answered:?}");
        silent.set_nonblocking(true).unwrap();
        assert!(silent.accept().is_ok(), "{name} never reached the host");
        while silent.accept().is_ok() {}
    }
}

#[test]
fn a_terminal_closes_at_once_when_its_host_no_longer_answers() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let mut client = Client::of(&near);
    let lab = steered(far.address(), Duration::ZERO);
    let host = client.save_host("lab", &format!("ws://{}", lab.address));
    let (workspace, _) = client.open_workspace(near.home.path());
    let local = client.surfaces(workspace)[0]["session"].clone();
    let create = json!({"variant": "terminal.shell", "host": host});
    let first = client.call("surface.create", create.clone());
    let second = client.call("surface.create", create);
    lab.frozen.store(true, Ordering::Release);
    client.type_in(&first["session"], "echo never answered");
    let stopped = client.call("session.stop", json!({"session": first["session"]}));
    assert_eq!(stopped["lifecycle"]["state"], "exited", "{stopped}");
    let close = json!({"ops": [{"op": "close_surface", "surface": second["surface_id"]}]});
    client.call("layout.apply", close);
    client.type_in(&local, "echo still here");
    wait_for("the end of both terminals", || {
        let ended = [&first, &second].map(|made| !is_live(&near, &made["session"]));
        ended.into_iter().all(|ended| ended).then_some(())
    });
    assert!(is_live(&near, &local));
    assert!(lab.frozen.swap(false, Ordering::AcqRel));
    wait_for("the end of the far terminals", || {
        let rows = far.sessions();
        rows.iter().all(|row| row["live"] == false).then_some(())
    });
}

#[test]
fn a_refused_creation_leaves_the_one_beside_it_alone() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let mut client = Client::of(&near);
    let lab = steered(far.address(), Duration::from_secs(2));
    let host = client.save_host("lab", &format!("ws://{}", lab.address));
    client.open_workspace(near.home.path());
    let mut other = Client::of(&near);
    let create = json!({"variant": "terminal.shell", "host": host});
    let made = std::thread::scope(|scope| {
        let asked = scope.spawn(|| client.call("surface.create", create));
        wait_for("the far terminal", || {
            let rows = far.sessions();
            rows.iter().any(|row| row["live"] == true).then_some(())
        });
        let refused = other.try_call(
            "surface.create",
            json!({"variant": "terminal.shell", "host": host, "options": {"cube": 1}}),
        );
        assert_eq!(refused["error"]["code"], "bad_request", "{refused}");
        asked.join().unwrap()
    });
    client.type_in(&made["session"], "echo left alone");
    shows(&mut client.follow(&made["session"]), "left alone");
    assert!(is_live(&near, &made["session"]));
}

#[test]
fn closing_a_terminal_leaves_the_one_being_created_alone() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let mut client = Client::of(&near);
    let lab = steered(far.address(), Duration::from_secs(2));
    let host = client.save_host("lab", &format!("ws://{}", lab.address));
    client.open_workspace(near.home.path());
    let create = json!({"variant": "terminal.shell", "host": host});
    let first = client.call("surface.create", create.clone());
    let mut other = Client::of(&near);
    let made = std::thread::scope(|scope| {
        let asked = scope.spawn(|| client.call("surface.create", create));
        wait_for("the second far terminal", || {
            let rows = far.sessions();
            let live = rows.iter().filter(|row| row["live"] == true).count();
            (live == 2).then_some(())
        });
        other.call("session.stop", json!({"session": first["session"]}));
        asked.join().unwrap()
    });
    client.type_in(&made["session"], "echo left alone");
    shows(&mut client.follow(&made["session"]), "left alone");
    assert!(is_live(&near, &made["session"]));
}

#[test]
fn a_host_gives_neither_a_path_to_open_nor_a_control_code_to_print() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{}", far.address()));
    client.open_workspace(near.home.path());
    let hidden = "\u{1b}]0;owned\u{7}\u{202e}";
    let refused = client.try_call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host, "options": {hidden: 1}}),
    );
    let said = refused["error"]["message"].as_str().unwrap();
    assert!(said.contains("owned"), "{said:?}");
    let shown = |c: char| !c.is_control() && c != '\u{202e}';
    assert!(said.chars().all(shown), "{said:?}");

    let created = client.call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host}),
    );
    let there = far.sessions()[0]["session"].clone();
    let (_followed, events) = following(&near, "agent.follow");
    let elsewhere = "\\\\files.invalid\\share\\x.jsonl";
    let mut far_client = Client::of(&far);
    for (kind, name) in [
        ("ai.session_start", "SessionStart"),
        ("ai.prompt_submit", "UserPromptSubmit"),
        ("ai.stop", "Stop"),
    ] {
        far_client.call(
            "agent.event",
            json!({"session": there, "runtime_generation": 1, "kind": kind, "tool": "claude",
                "transcript_path": elsewhere, "cwd": elsewhere,
                "hook_payload": {"hook_event_name": name, "session_id": "far-conversation",
                    "transcript_path": elsewhere, "cwd": elsewhere, "config_dir": elsewhere,
                    "tool_input": {"file_path": elsewhere}, "summary": format!("{name} done")}}),
        );
    }
    let mut heard = String::new();
    while !heard.contains("Stop done") {
        let event = events.recv_timeout(PATIENCE).unwrap().to_string();
        assert!(!event.contains("files.invalid"), "{event}");
        assert!(!event.contains("far-conversation"), "{event}");
        heard.push_str(&event);
    }
    let row = client.row_of(&created["session"]).unwrap();
    assert!(row.contains("Stop done"), "{row}");
    assert!(!row.contains("files.invalid"), "{row}");
    let row: Value = serde_json::from_str(&row).unwrap();
    assert_eq!(row["live"], true, "{row}");
}

#[test]
fn a_stopped_server_leaves_no_terminal_on_its_hosts() {
    let (mut near, far) = (Machine::start(&[]), Machine::listening());
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{}", far.address()));
    client.open_workspace(near.home.path());
    client.call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host}),
    );
    let child = near.server.child.take().unwrap();
    assert!(stop_child(near.home.path(), child));
    let rows = far.sessions();
    assert!(rows.iter().all(|row| row["live"] == false), "{rows:?}");
}

#[test]
fn a_saved_restart_recovers_the_same_remote_terminal_without_starting_it_locally() {
    let (mut near, far) = (Machine::start(&[]), Machine::listening());
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{}", far.address()));
    let (workspace, local) = client.open_workspace(near.home.path());
    let created = client.call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host, "surface_id": local}),
    );
    let remote = far
        .sessions()
        .into_iter()
        .find(|row| row["live"] == true)
        .unwrap();
    let far_id = remote["session"].clone();
    let far_pid = remote["pid"].as_u64().expect("the far shell PID");
    client.call("server.stop", json!({}));
    drop(client);
    let child = near.server.child.take().unwrap();
    assert!(stop_child(near.home.path(), child));
    near.server = serve(near.home.path(), &server_executable(), &["--restore"]);
    let mut client = Client::of(&near);
    wait_for("the local shell and the recovered remote terminal", || {
        let rows = near.sessions();
        let local_shells = rows
            .iter()
            .filter(|row| row["pid"].is_u64() && row["live"] == true);
        (local_shells.count() == 1
            && rows
                .iter()
                .any(|row| row["session"] == created["session"] && row["live"] == true))
        .then_some(())
    });
    let mut stream = client.follow(&created["session"]);
    Client::of(&far).type_in(&far_id, "echo after-local-restart");
    shows(&mut stream, "after-local-restart");
    assert!(
        far.sessions().iter().any(|row| {
            row["session"] == far_id && row["pid"] == far_pid && row["live"] == true
        })
    );
    let shown = client.surfaces(workspace);
    let remote = shown
        .iter()
        .find(|surface| surface["surface_id"] == created["surface_id"])
        .unwrap_or_else(|| panic!("{shown:?}"));
    assert!(!remote.to_string().contains("restore_failed"), "{remote}");
}

#[test]
fn the_near_terminal_recovers_a_fresh_screen_after_the_far_server_restarts() {
    check_far_screen_after_restart(true);
}

#[test]
fn the_near_terminal_recovers_when_its_far_server_stops_while_connected() {
    check_far_screen_after_restart(false);
}

fn check_far_screen_after_restart(cut_first: bool) {
    let (near, mut far) = (Machine::start(&[]), Machine::listening());
    let far_address = far.address();
    let listen = format!("tcp://{far_address}");
    let offline = Arc::new(AtomicBool::new(false));
    let (address, _, open) = relayed_while(far_address, None, Arc::clone(&offline));
    let mut client = Client::of(&near);
    let created = client.open_a_terminal_there(&near, &address, far.home.path());
    let remote = far
        .sessions()
        .into_iter()
        .find(|row| row["live"] == true)
        .expect("the far shell")["session"]
        .clone();
    let mut existing = client.follow(&created["session"]);
    Client::of(&far).type_in(&remote, "echo before-far-server-restart");
    shows(&mut existing, "before-far-server-restart");
    if cut_first {
        let mut active = open.lock().unwrap();
        offline.store(true, Ordering::Release);
        for connection in active.drain(..) {
            let _ = connection.shutdown(Shutdown::Both);
        }
    }

    Client::of(&far).call("server.stop", json!({}));
    let child = far.server.child.take().unwrap();
    assert!(stop_child(far.home.path(), child));
    far.server = serve(
        far.home.path(),
        &server_executable(),
        &["--restore", "--allow-anonymous", "--extra-listen", &listen],
    );
    wait_for(
        "the far shell to restart under its original session",
        || is_live(&far, &remote).then_some(()),
    );
    let mut far_client = Client::of(&far);
    far_client.type_in(&remote, "echo after-far-server-restart");
    wait_for("the new text on the far server", || {
        far_client
            .typed_in(&json!({"session": remote}))
            .contains("after-far-server-restart")
            .then_some(())
    });
    offline.store(false, Ordering::Release);
    wait_for("the same near pane to show the renewed far screen", || {
        client
            .typed_in(&created)
            .contains("after-far-server-restart")
            .then_some(())
    });
    assert!(is_live(&near, &created["session"]));
    wait_for(
        "the existing near stream to request a fresh screen",
        || match existing.read(Duration::from_millis(250)) {
            StreamRead::Closed(Some((paneflow_wire::data::CLOSE_RECONNECT, _))) => Some(()),
            StreamRead::Idle | StreamRead::Bytes(_) => None,
            result => panic!("unexpected end of the near terminal stream: {result:?}"),
        },
    );
}

#[test]
fn a_far_shell_that_starts_slowly_after_a_restart_keeps_its_near_terminal() {
    let (near, mut far) = (Machine::start(&[]), Machine::listening());
    let far_address = far.address();
    let listen = format!("tcp://{far_address}");
    let gate = far.home.path().join("slow-shell");
    let (address, heard, _) = relayed(far_address, None);
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{address}"));
    client.open_workspace(near.home.path());
    let created = std::thread::scope(|scope| {
        scope.spawn(|| {
            wait_for("the far shell to be held", || {
                gate.exists().then(|| std::fs::remove_file(&gate).unwrap())
            });
        });
        client.call(
            "surface.create",
            json!({"variant": "terminal.shell", "host": host, "options": {
                "cwd": far.home.path(),
                "env": {"PANEFLOW_TEST_SPAWN_GATE": gate},
            }}),
        )
    });
    let remote = far.sessions()[0]["session"].clone();
    let mut stream = client.follow(&created["session"]);
    shows(&mut stream, ">");

    Client::of(&far).call("server.stop", json!({}));
    let child = far.server.child.take().unwrap();
    assert!(stop_child(far.home.path(), child));
    heard.lock().unwrap().clear();
    far.server = serve(
        far.home.path(),
        &server_executable(),
        &["--restore", "--allow-anonymous", "--extra-listen", &listen],
    );
    wait_for("the far shell to be held again", || {
        gate.exists().then_some(())
    });
    wait_for(
        "the near server to ask for the shell that still starts",
        || {
            String::from_utf8_lossy(&heard.lock().unwrap())
                .contains("has no terminal data to offer")
                .then_some(())
        },
    );
    client.type_in(&created["session"], "echo typed-while-it-starts");
    shows(&mut stream, "input_lost");
    std::fs::remove_file(&gate).unwrap();
    wait_for("the near terminal to show its far shell again", || {
        assert!(
            is_live(&near, &created["session"]),
            "the near terminal gave up: {}",
            client.typed_in(&created)
        );
        is_live(&far, &remote)
            .then(|| client.type_until_taken(&created["session"], "echo typed-again"));
        client
            .typed_in(&created)
            .contains("typed-again")
            .then_some(())
    });
    assert!(is_live(&far, &remote));
    assert!(!client.typed_in(&created).contains("typed-while-it-starts"));
}

#[test]
fn a_password_typed_for_a_stopped_far_program_never_reaches_the_shell_that_follows() {
    let (near, mut far) = (Machine::start(&[]), Machine::listening());
    let far_address = far.address();
    let listen = format!("tcp://{far_address}");
    let (address, _, _) = relayed(far_address, None);
    let mut client = Client::of(&near);
    let created = client.open_a_terminal_there(&near, &address, far.home.path());
    let remote = far.sessions()[0]["session"].clone();
    client.type_in(
        &created["session"],
        if cfg!(windows) {
            "cmd /c \"set /p secret=Pass^word:\""
        } else {
            "printf 'Pass%s:' word; read secret"
        },
    );
    shows(&mut client.follow(&created["session"]), "Password:");

    Client::of(&far).call("server.stop", json!({}));
    let child = far.server.child.take().unwrap();
    assert!(stop_child(far.home.path(), child));
    client.type_in(&created["session"], "hunter2");
    far.server = serve(
        far.home.path(),
        &server_executable(),
        &["--restore", "--allow-anonymous", "--extra-listen", &listen],
    );
    wait_for("the near terminal to reach the shell that follows", || {
        is_live(&far, &remote)
            .then(|| client.type_until_taken(&created["session"], "echo a-new-line"));
        client
            .typed_in(&created)
            .contains("a-new-line")
            .then_some(())
    });
    let mut far_client = Client::of(&far);
    for shown in [
        client.typed_in(&created),
        far_client.typed_in(&json!({"session": remote})),
    ] {
        assert!(!shown.contains("hunter2"), "{shown}");
    }
}

#[test]
fn everything_that_waited_behind_a_lost_paste_is_lost_with_it_and_told_once() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let offline = Arc::new(AtomicBool::new(false));
    let (address, _, open) = relayed_while(far.address(), None, Arc::clone(&offline));
    let mut client = Client::of(&near);
    let created = client.open_a_terminal_there(&near, &address, far.home.path());
    let mut stream = client.follow(&created["session"]);
    shows(&mut stream, ">");
    {
        let mut active = open.lock().unwrap();
        offline.store(true, Ordering::Release);
        for connection in active.drain(..) {
            let _ = connection.shutdown(Shutdown::Both);
        }
    }
    let part = base64_of(&[b' '; 32 * 1024]);
    for _ in 0..56 {
        client.call(
            "session.input",
            json!({"session": created["session"], "data": part}),
        );
    }
    client.type_in(&created["session"], "echo behind-the-paste");
    shows(&mut stream, "input_lost");
    offline.store(false, Ordering::Release);
    wait_for("the far shell to take keys again", || {
        client.type_until_taken(&created["session"], "echo typed-later");
        client
            .typed_in(&created)
            .contains("typed-later")
            .then_some(())
    });
    assert!(!client.typed_in(&created).contains("behind-the-paste"));
    let mut told_again = false;
    let mut scanner = InbandScanner::new(stream.nonce());
    while let StreamRead::Bytes(bytes) = stream.read(Duration::from_secs(1)) {
        told_again |= scanner.feed(&bytes).iter().any(
            |piece| matches!(piece, Piece::Message(message) if message["type"] == "input_lost"),
        );
    }
    assert!(!told_again);
}

#[test]
fn keys_typed_during_a_cut_reach_the_same_far_program_once_and_in_order() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let offline = Arc::new(AtomicBool::new(false));
    let (address, _, open) = relayed_while(far.address(), None, Arc::clone(&offline));
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{address}"));
    let (workspace, _) = client.open_workspace(near.home.path());
    let created = client.call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host, "options": {"cwd": far.home.path()}}),
    );
    shows(&mut client.follow(&created["session"]), ">");
    {
        let mut active = open.lock().unwrap();
        offline.store(true, Ordering::Release);
        for connection in active.drain(..) {
            let _ = connection.shutdown(Shutdown::Both);
        }
    }
    wait_for("the near server to notice the cut", || {
        client
            .surfaces(workspace)
            .iter()
            .any(|shown| shown["availability"]["reason"] == "remote_connection_lost")
            .then_some(())
    });
    for part in ["echo first-", "second-", "third"] {
        let data = base64_of(part.as_bytes());
        client.call(
            "session.input",
            json!({"session": created["session"], "data": data}),
        );
    }
    offline.store(false, Ordering::Release);
    client.type_in(&created["session"], "");
    let shown = wait_for("the keys typed during the cut", || {
        let shown = client.typed_in(&created);
        (shown.matches("first-second-third").count() >= 2).then_some(shown)
    });
    assert_eq!(shown.matches("first-second-third").count(), 2, "{shown}");
}

#[test]
fn a_busy_answer_to_a_reconnecting_stream_leaves_the_far_shell_running() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let (address, streams, refused) = busy_for_the_second_stream(far.address());
    let mut client = Client::of(&near);
    let created = client.open_a_terminal_there(&near, &address, far.home.path());
    let remote = far.sessions()[0]["session"].clone();
    client.type_in(&created["session"], "echo before-the-cut");
    shows(&mut client.follow(&created["session"]), "before-the-cut");

    for stream in streams.lock().unwrap().drain(..) {
        let _ = stream.shutdown(Shutdown::Both);
    }
    wait_for("the busy answer", || {
        refused.load(Ordering::Acquire).then_some(())
    });
    client.type_in(&created["session"], "echo after-the-busy-answer");
    wait_for("the near terminal to follow its far shell again", || {
        assert!(
            is_live(&near, &created["session"]),
            "the near terminal gave up: {}",
            client.typed_in(&created)
        );
        client
            .typed_in(&created)
            .contains("after-the-busy-answer")
            .then_some(())
    });
    assert!(is_live(&far, &remote));
}

#[test]
fn a_stream_that_is_cut_as_soon_as_it_resumes_is_asked_for_later_each_time() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let (address, streams, asked_at) = cutting_every_resumed_stream(far.address());
    let mut client = Client::of(&near);
    let created = client.open_a_terminal_there(&near, &address, far.home.path());
    client.type_in(&created["session"], "echo before-the-cut");
    shows(&mut client.follow(&created["session"]), "before-the-cut");

    for stream in streams.lock().unwrap().drain(..) {
        let _ = stream.shutdown(Shutdown::Both);
    }
    let asked = wait_for("the near server to ask four more times", || {
        let asked = asked_at.lock().unwrap();
        (asked.len() >= 5).then(|| asked.clone())
    });
    let waited = asked[4] - asked[1];
    assert!(
        waited >= Duration::from_millis(250 + 500 + 1000),
        "asked four times in {waited:?}"
    );
    assert!(is_live(&near, &created["session"]));
}

fn far_workspaces(machine: &Machine) -> usize {
    let listed = asked(
        &mut control(machine.home.path()),
        "workspace.list",
        json!({}),
    );
    listed["workspaces"].as_array().unwrap().len()
}

#[test]
fn a_closed_terminal_of_another_host_comes_back_or_ends_there_too() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{}", far.address()));
    let (workspace, _) = client.open_workspace(near.home.path());
    let local = client.surfaces(workspace)[0]["session"].clone();
    let nothing_left_there = || {
        wait_for("the end of the far terminal", || {
            let ended = far.sessions().iter().all(|row| row["live"] == false);
            (ended && far_workspaces(&far) == 0).then_some(())
        });
    };
    for detached in [false, true] {
        let mut create = json!({"variant": "terminal.shell", "host": host});
        if detached {
            create["detached"] = json!(true);
            create["workspace_id"] = json!(workspace);
        }
        let made = client.call("surface.create", create);
        let (surface, session) = (made["surface_id"].clone(), made["session"].clone());
        client.type_in(&session, "echo before the close");
        shows(&mut client.follow(&session), "before the close");
        let close = |seconds: i64| json!({"surface_id": surface, "undoable_for_secs": seconds});

        client.call("surface.close", close(600));
        assert!(is_live(&near, &session));
        assert_eq!(far_workspaces(&far), 1);
        let back = client.call("client.undo_close", json!({}));
        assert_eq!(back["surface_id"], surface, "{back}");
        let described = client.call("surface.describe", json!({"surface_id": surface}));
        assert_eq!(described["surface"]["host"], host, "{described}");
        client.type_in(&session, "echo after the undo");
        let mut stream = client.follow(&session);
        shows(&mut stream, "after the undo");

        client.call("surface.close", close(1));
        nothing_left_there();
        assert!(!is_live(&near, &session));
        let refused = client.try_call("client.undo_close", json!({}));
        assert_eq!(refused["error"]["code"], "not_found", "{refused}");
    }

    let made = client.call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host}),
    );
    client.call(
        "surface.close",
        json!({"surface_id": made["surface_id"], "undoable_for_secs": 600}),
    );
    assert_eq!(far_workspaces(&far), 1);
    let far_session = far
        .sessions()
        .into_iter()
        .find(|row| row["live"] == true)
        .unwrap()["session"]
        .clone();
    asked(
        &mut control(far.home.path()),
        "session.stop",
        json!({"session": far_session}),
    );
    wait_for("the end of the closed terminal", || {
        (!is_live(&near, &made["session"])).then_some(())
    });
    nothing_left_there();
    assert!(is_live(&near, &local));
}

#[test]
fn a_stopped_server_ends_there_the_terminals_it_kept_for_an_undo() {
    let (mut near, far) = (Machine::start(&[]), Machine::listening());
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{}", far.address()));
    client.open_workspace(near.home.path());
    let made = client.call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host}),
    );
    client.call(
        "surface.close",
        json!({"surface_id": made["surface_id"], "undoable_for_secs": 600}),
    );
    assert_eq!(far_workspaces(&far), 1);
    drop(client);
    let child = near.server.child.take().unwrap();
    assert!(stop_child(near.home.path(), child));
    wait_for("the end of the far terminal", || {
        let ended = far.sessions().iter().all(|row| row["live"] == false);
        (ended && far_workspaces(&far) == 0).then_some(())
    });
}

#[test]
fn a_terminal_of_another_host_takes_the_colors_of_each_owner() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let (mut first, mut second) = (Client::of(&near), Client::of(&near));
    let host = first.save_host("lab", &format!("ws://{}", far.address()));
    let (workspace, _) = first.open_workspace(near.home.path());
    second.call("workspace.attach", json!({"workspace_id": workspace}));
    let made = first.call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host}),
    );
    let session = &made["session"];
    let there = far.sessions()[0]["session"].clone();
    let mut far_stream = Client::of(&far).follow(&there);
    let palette: Vec<_> = (0..=255_u8).map(|shade| [shade, 16, 32]).collect();
    let look = |red: u8| {
        json!({"session": session, "appearance": {
            "foreground": [17, 34, 51], "background": [red, 1, 2], "cursor": [68, 85, 102],
            "palette": palette, "dark": true,
        }})
    };
    let own = json!({"session": session, "mode": "take"});
    first.call("surface.own", own.clone());
    first.call("session.appearance", look(0xa1));
    shows(&mut far_stream, "\"background\":\"a10102\"");
    second.call("session.appearance", look(0xb2));
    second.call("surface.own", own.clone());
    shows(&mut far_stream, "\"background\":\"b20102\"");
    first.call("surface.own", own);
    shows(&mut far_stream, "\"background\":\"a10102\"");
}

#[test]
fn one_local_tab_draws_a_terminal_browser_and_viewer_from_another_host() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let folder = far.home.path().join("remote only");
    std::fs::create_dir(&folder).unwrap();
    let note = folder.join("lab-note.txt");
    std::fs::write(&note, "The viewer read this file on the other server.\n").unwrap();
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{}", far.address()));
    let (workspace, anchor) = client.open_workspace(near.home.path());
    let create = |client: &mut Client, variant, options| {
        client.call(
            "surface.create",
            json!({"variant": variant, "host": host, "surface_id": anchor,
                "direction": "vertical", "options": options}),
        )
    };
    let terminal = create(&mut client, "terminal.shell", json!({"cwd": folder}));
    let browser = create(&mut client, "files.browser", json!({"cwd": folder}));
    let viewer = create(&mut client, "viewer.file", json!({"path": note}));
    let rows = client.surfaces(workspace);
    assert_eq!(rows.len(), 4, "{rows:?}");
    for (surface, kind) in [
        (&terminal, "terminal"),
        (&browser, "files"),
        (&viewer, "viewer"),
    ] {
        let row = rows
            .iter()
            .find(|row| row["surface_id"] == surface["surface_id"])
            .unwrap();
        assert_eq!(row["type"], kind, "{row}");
        assert_eq!(row["tab_id"], rows[0]["tab_id"], "{row}");
        assert_eq!(row["host"], host, "{row}");
        assert_eq!(row["live"], true, "{row}");
    }
    wait_for("the rendered browser listing", || {
        client
            .typed_in(&browser)
            .contains("lab-note.txt")
            .then_some(())
    });
    let selected = client.call(
        "surface.call",
        json!({"surface_id": browser["surface_id"], "method": "selected"}),
    );
    assert_eq!(selected["items"][0]["name"], "lab-note.txt", "{selected}");
    wait_for("the rendered viewer text", || {
        client
            .typed_in(&viewer)
            .contains("The viewer read this file")
            .then_some(())
    });
    let image = folder.join("sample.png");
    std::fs::write(
        &image,
        [
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x08, 0x08, 0x06, 0x00, 0x00,
            0x00, 0xf0, 0x76, 0x7f, 0x97, 0x00, 0x00, 0x00, 0x16, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9c, 0x63, 0xd0, 0x0d, 0xa8, 0xf8, 0x4f, 0x09, 0x66, 0x18, 0x35, 0xe0, 0xff, 0x30,
            0x30, 0x00, 0x00, 0x51, 0x5b, 0xfa, 0x01, 0x07, 0x49, 0x2e, 0xbf, 0x00, 0x00, 0x00,
            0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ],
    )
    .unwrap();
    client.call("surface.call", json!({
        "surface_id": viewer["surface_id"], "method": "open", "args": {"items": [{"path": image}], "index": 0}
    }));
    wait_for("the image in the remote viewer", || {
        client
            .typed_in(&viewer)
            .contains("Image · 16 × 8")
            .then_some(())
    });
    let mut stream = client.follow(&viewer["session"]);
    let (screen, _) =
        paneflow_host::data_stream::read_snapshot(&mut stream, PATIENCE, &|| false).unwrap();
    let replica = paneflow_host::data_stream::restore_snapshot(
        &screen,
        paneflow_host::host::CellSize {
            width: 8,
            height: 16,
        },
        1000,
        paneflow_terminal_ghostty::TerminalAppearance::default(),
    )
    .unwrap();
    let graphics = replica.kitty_graphics().unwrap().unwrap();
    let mut placements = graphics.placements().unwrap();
    assert!(
        placements.advance(),
        "the near terminal replica shows the image"
    );
    let image = graphics.image(placements.image_id().unwrap()).unwrap();
    let info = image.info().unwrap();
    assert!(info.height >= 8);
    assert_eq!(info.width, info.height * 2);
    let pixels = image.pixels().unwrap().unwrap();
    assert_eq!(&pixels[..3], &[45, 80, 120]);

    let log = b"\x1b[31mdropped log\x1b[0m caf\xe9\n";
    let logged = folder.join("build.log");
    std::fs::write(&logged, log).unwrap();
    let shown = "\u{fffd}[31mdropped log\u{fffd}[0m caf\u{fffd}";
    for (method, item) in [
        (
            "drop",
            json!({"kind": "text-fragment", "name": "inline.log", "data": base64_of(log)}),
        ),
        ("open", json!({"path": logged})),
    ] {
        client.call(
            "surface.call",
            json!({"surface_id": viewer["surface_id"], "method": method, "args": {"items": [item]}}),
        );
        let title = if method == "drop" {
            "inline.log"
        } else {
            "build.log"
        };
        wait_for("the log in the remote viewer", || {
            let text = client.typed_in(&viewer);
            (text.contains(title) && text.contains(shown)).then_some(())
        });
    }
    let refused = client
        .try_call(
            "surface.call",
            json!({"surface_id": viewer["surface_id"], "method": "open",
                "args": {"items": [{"kind": "text", "data": "typed"}]}}),
        )
        .to_string();
    assert!(refused.contains("call drop"), "{refused}");
    assert!(client.typed_in(&viewer).contains("build.log"));
}

#[test]
fn a_plugin_passes_inline_drag_data_up_to_the_shared_budget() {
    let command = format!(
        "paneflow.plugin{{name='test', command={{{:?},'surface-plugin-drag'}}}}",
        fixture()
    );
    let machine = Machine::scripted(&command, &[]);
    let mut client = Client::of(&machine);
    wait_for("the inline data plugin", || {
        client.call("surface_type.list", json!({}))["types"]
            .as_array()
            .unwrap()
            .iter()
            .any(|kind| kind["name"] == "inline_items")
            .then_some(())
    });
    let (_, terminal) = client.open_workspace(machine.home.path());
    let created = client.call("surface.create", json!({"variant":"inline_items.plain"}));
    let surface = &created["surface_id"];
    let part = base64_of(&vec![b'a'; 32 * 1024]);
    let first = json!({"kind":"data","mime":"text/plain","size":32*1024,"data":part});
    let second = json!({"kind":"text-fragment","mime":"text/plain","data":part});
    let batch =
        |method, items: Value| json!({"surface_id":surface,"method":method,"args":{"items":items}});
    let dragged = client.call("surface.call", batch("drag", json!([first, second])));
    assert_eq!(dragged["items"], json!([first, second]));
    let dropped = client.call("surface.call", batch("drop", dragged["items"].clone()));
    assert_eq!(dropped, dragged);

    let unsupported = client.try_call(
        "terminal.drop",
        json!({"surface_id":terminal,"items":[first]}),
    );
    assert!(unsupported.get("error").is_some(), "{unsupported}");
    for method in ["drag", "drop"] {
        let overflow = client.try_call(
            "surface.call",
            batch(
                method,
                json!([
                    first, second, {"kind":"data","data":"YQ=="}
                ]),
            ),
        );
        assert!(
            overflow["error"].to_string().contains("64 KiB"),
            "{method} returned {} instead of refusing the oversized drag: {}",
            overflow["payload"]["items"].as_array().map_or(0, Vec::len),
            overflow["error"]
        );
        assert_eq!(overflow["error"]["code"], "refused", "{method}");
        let malformed = client.try_call(
            "surface.call",
            batch(
                method,
                json!([
                    {"kind":"data","data":"invalid!"}
                ]),
            ),
        );
        assert!(
            malformed["error"].to_string().contains("base64"),
            "{malformed}"
        );
    }
}

#[test]
fn a_plugin_uses_the_callers_scope_and_opens_its_data_stream() {
    let command = format!(
        "paneflow.plugin{{name='test', command={{{:?},'surface-plugin'}}}}",
        fixture()
    );
    let machine = Machine::scripted(&command, &[]);
    let mut client = Client::of(&machine);
    wait_for("the local plugin type", || {
        client.call("surface_type.list", json!({}))["types"]
            .as_array()
            .unwrap()
            .iter()
            .any(|kind| kind["name"] == "opaque")
            .then_some(())
    });
    client.open_workspace(machine.home.path());
    let created = client.call("surface.create", json!({"variant": "opaque.counter"}));
    let surface = &created["surface_id"];
    let result = client.call(
        "surface.call",
        json!({
            "surface_id": surface, "method": "delegate", "args": {"subprotocol": BYTES_SUBPROTOCOL},
        }),
    );
    assert_eq!(
        result["description"],
        client.call("surface.describe", json!({"surface_id": surface}))
    );
    let principal = client.call("system.whoami", json!({}));
    assert_eq!(
        result["caller"]["principal"]["kind"],
        principal["principal"]
    );
    assert!(
        result["caller"]["client_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );
    assert!(result["caller"].get("forwarded_for").is_none());
    assert_eq!(
        result["denied"],
        "only surface.describe of this block is available during the call"
    );
    assert!(result["data_error"].is_null(), "{}", result["data_error"]);
    assert!(
        result["data"]["expires_ms"]
            .as_u64()
            .is_some_and(|ms| ms > 0)
    );
    let ticket = Ticket::decode(result["data"]["ticket"].as_str().unwrap()).unwrap();
    let endpoint = paneflow_home::host_endpoint_path(machine.home.path());
    let stream = bytes::open(endpoint.as_path(), BYTES_SUBPROTOCOL, ticket, PATIENCE).unwrap();
    stream
        .write_all(b"bytes issued during the block call")
        .unwrap();
    stream.finish_writing();
    let mut echoed = String::new();
    (&stream).read_to_string(&mut echoed).unwrap();
    assert_eq!(echoed, "bytes issued during the block call");
    assert_eq!(stream.wait_for_the_end(), EndCode::Ok);
}

#[test]
fn a_plugin_updates_when_idle_or_when_auto_update_is_enabled_with_an_open_block() {
    for auto_update in [false, true] {
        let bundle = tempfile::tempdir().unwrap();
        let program = bundle.path().join(if cfg!(windows) {
            "counter.exe"
        } else {
            "counter"
        });
        std::fs::copy(fixture(), &program).unwrap();
        let file = std::fs::File::open(&program).unwrap();
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_WRITE_ATTRIBUTES;
            drop(file);
            std::fs::OpenOptions::new()
                .access_mode(FILE_WRITE_ATTRIBUTES)
                .open(&program)
                .unwrap()
        };
        let reference = std::fs::metadata(&program).unwrap().modified().unwrap();
        let command = format!(
            "paneflow.plugin{{name='test', command={{{:?},'surface-plugin'}}, auto_update={auto_update}}}",
            program
        );
        let machine = Machine::scripted(&command, &[]);
        let mut client = Client::of(&machine);
        let plugin_status = |client: &mut Client| {
            client.call("server.status", json!({}))["plugins"]
                .as_array()
                .and_then(|rows| rows.iter().find(|row| row["name"] == "test"))
                .map(|row| serde_json::from_value::<ServerPluginStatus>(row.clone()).unwrap())
        };
        let before = wait_for("the first plugin process", || {
            plugin_status(&mut client).filter(|status| status.pid.is_some())
        });
        client.open_workspace(machine.home.path());
        let created = client.call("surface.create", json!({"variant": "opaque.counter"}));
        let surface = &created["surface_id"];
        let increment = |client: &mut Client| {
            client.call(
                "surface.call",
                json!({
                    "surface_id": surface, "method": "increment",
                }),
            )
        };
        assert_eq!(increment(&mut client), 1);
        file.set_modified(reference - Duration::from_secs(60))
            .unwrap();
        if !auto_update {
            let pending = wait_for("the update to wait for the block", || {
                plugin_status(&mut client).filter(|status| status.update_pending)
            });
            assert_eq!(pending.pid, before.pid);
            assert_eq!(pending.restarts, 0);
            assert_eq!(increment(&mut client), 2);
            client.call("surface.close", json!({"surface_id": surface}));
        }
        let after = wait_for("the local plugin replacement", || {
            plugin_status(&mut client).filter(|status| status.restarts == 1)
        });
        assert!(after.pid.is_some());
        assert_ne!(after.pid, before.pid);
        assert!(!after.update_pending);
        if auto_update {
            assert_eq!(increment(&mut client), 2);
        }
    }
}

#[test]
fn a_type_offered_only_by_the_far_server_keeps_its_state_through_undo() {
    let near = Machine::start(&[]);
    let far = start_counter_server();
    let mut client = Client::of(&near);
    let catalogue = client.call("surface_type.list", json!({}));
    assert!(
        catalogue["types"]
            .as_array()
            .unwrap()
            .iter()
            .all(|kind| kind["name"] != "opaque")
    );
    let host = client.save_host("lab", &format!("ws://{}", far.address()));
    let (workspace, _) = client.open_workspace(near.home.path());
    let created = client.call(
        "surface.create",
        json!({"variant": "opaque.counter", "host": host}),
    );
    let surface = &created["surface_id"];
    assert_eq!(created["type"], "opaque", "{created}");
    assert!(created["session"].is_null(), "{created}");
    let described = client.call("surface.describe", json!({"surface_id": surface}));
    assert_eq!(described["surface"]["live"], true, "{described}");
    assert!(
        described["api"]["methods"]["increment"].is_object(),
        "{described}"
    );
    let reference = client.call(
        "surface.call",
        json!({
            "surface_id": surface, "method": "reserve_bytes"
        }),
    );
    assert_eq!(reference, "counter-bytes");
    let mut second = Client::of(&near);
    second.call("workspace.attach", json!({"workspace_id": workspace}));
    let refused = second.sends(&created, &reference, b"");
    assert_eq!(refused, (EndCode::RefNotFound, String::new()));
    let transferred = client.sends(&created, &reference, b"sample bytes both ways");
    assert_eq!(transferred, (EndCode::Ok, "sample bytes both ways".into()));
    let increment = |client: &mut Client| {
        client.call(
            "surface.call",
            json!({
                "surface_id": surface, "method": "increment"
            }),
        )
    };
    assert_eq!(increment(&mut client), 1);
    client.call(
        "surface.close",
        json!({"surface_id": surface, "undoable_for_secs": 600}),
    );
    assert_eq!(client.surfaces(workspace).len(), 1);
    assert_eq!(far_workspaces(&far), 1);
    let back = client.call("client.undo_close", json!({}));
    assert_eq!(back["surface_id"], *surface);
    assert_eq!(increment(&mut client), 2);
    let reference = client.call(
        "surface.call",
        json!({"surface_id": surface, "method": "reserve_bytes"}),
    );
    let stream = client.bytes(&created, &reference);
    stream.write_all(b"active").unwrap();
    let mut echoed = [0; 6];
    (&stream).read_exact(&mut echoed).unwrap();
    assert_eq!(&echoed, b"active");
    client.call("surface.close", json!({"surface_id": surface}));
    let end = wait_for("the open stream to close with the surface", || {
        stream.ended()
    });
    assert_eq!(end, EndCode::SurfaceClosed);
    wait_for("remote block and workspace cleanup", || {
        (far_workspaces(&far) == 0).then_some(())
    });
}

fn start_counter_server() -> Machine {
    counter_server_at("127.0.0.1:0")
}

fn counter_server_at(address: &str) -> Machine {
    let command = format!(
        "paneflow.plugin{{name='test', command={{{:?},'surface-plugin'}}}}",
        fixture()
    );
    let listen = format!("tcp://{address}");
    let far = Machine::scripted(&command, &["--allow-anonymous", "--extra-listen", &listen]);
    let mut far_client = Client::of(&far);
    wait_for("the far-only type", || {
        let catalogue = far_client.call("surface_type.list", json!({}));
        catalogue["types"]
            .as_array()
            .unwrap()
            .iter()
            .any(|kind| kind["name"] == "opaque")
            .then_some(())
    });
    far
}

#[test]
fn a_saved_surface_without_a_session_keeps_its_state_after_the_local_server_restarts() {
    let (mut near, far) = (Machine::start(&[]), start_counter_server());
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{}", far.address()));
    let (workspace, _) = client.open_workspace(near.home.path());
    let created = client.call(
        "surface.create",
        json!({"variant": "opaque.counter", "host": host}),
    );
    assert!(created["session"].is_null(), "{created}");
    let surface = &created["surface_id"];
    let params = json!({"surface_id": surface, "method": "increment"});
    assert_eq!(client.call("surface.call", params.clone()), 1);
    client.call("server.stop", json!({}));
    drop(client);
    let child = near.server.child.take().unwrap();
    assert!(stop_child(near.home.path(), child));
    near.server = serve(near.home.path(), &server_executable(), &["--restore"]);
    let mut client = Client::of(&near);
    client.call("workspace.attach", json!({"workspace_id": workspace}));
    wait_for(
        "the remote surface in the restored workspace to become live",
        || {
            let described = client.call("surface.describe", json!({"surface_id": surface}));
            (described["surface"]["live"] == true).then_some(())
        },
    );
    assert_eq!(client.call("surface.call", params), 2);
    assert_eq!(far_workspaces(&far), 1);
    client.call("surface.close", json!({"surface_id": surface}));
    wait_for("the restored remote surface and workspace to close", || {
        (far_workspaces(&far) == 0).then_some(())
    });
}

fn restarted_to_restore(near: &mut Machine, mut client: Client, workspace: u64) -> Client {
    client.call("server.stop", json!({}));
    drop(client);
    let child = near.server.child.take().unwrap();
    assert!(stop_child(near.home.path(), child));
    near.server = serve(near.home.path(), &server_executable(), &["--restore"]);
    let mut client = Client::of(near);
    client.call("workspace.attach", json!({"workspace_id": workspace}));
    client
}

fn says_it_starts_again(client: &mut Client, method: &str, params: &Value) {
    let error = client.try_call(method, params.clone())["error"].clone();
    assert_eq!(error["code"], "conflict", "{method}: {error}");
    assert_eq!(
        error["data"]["reason"], "launch_pending",
        "{method}: {error}"
    );
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("starting again"), "{method}: {error}");
}

#[test]
fn a_remote_surface_without_a_session_that_waits_for_its_server_says_so() {
    let (mut near, far) = (Machine::start(&[]), start_counter_server());
    let offline = Arc::new(AtomicBool::new(false));
    let (address, _, links) = relayed_while(far.address(), None, Arc::clone(&offline));
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{address}"));
    let (workspace, _) = client.open_workspace(near.home.path());
    let counter = client.call(
        "surface.create",
        json!({"variant": "opaque.counter", "host": host}),
    );
    assert!(counter["session"].is_null(), "{counter}");
    let surface = &counter["surface_id"];
    let increment = json!({"surface_id": surface, "method": "increment"});
    let shown = json!({"surface_id": surface});
    let connected = json!({"surface_id": surface, "ref": "any"});
    assert_eq!(client.call("surface.call", increment.clone()), 1);

    let mut unanswered = links.lock().unwrap();
    offline.store(true, Ordering::Release);
    for link in unanswered.drain(..) {
        let _ = link.shutdown(Shutdown::Both);
    }
    let mut client = restarted_to_restore(&mut near, client, workspace);
    wait_for("the surface to start again", || {
        let described = client.call("surface.describe", shown.clone());
        (described["surface"]["availability"]["state"] == "starting").then_some(())
    });
    for (method, params) in [
        ("surface.call", &increment),
        ("surface.actions", &shown),
        ("data.connect", &connected),
    ] {
        says_it_starts_again(&mut client, method, params);
    }

    drop(unanswered);
    wait_for("a try to fail", || {
        let described = client.call("surface.describe", shown.clone());
        (described["surface"]["availability"]["reason"] == "restore_failed").then_some(())
    });
    for (method, params) in [
        ("surface.call", &increment),
        ("surface.actions", &shown),
        ("data.connect", &connected),
    ] {
        let error = client.try_call(method, params.clone())["error"].clone();
        assert_eq!(error["code"], "surface_unavailable", "{method}: {error}");
        assert!(error["data"]["retry_at"].is_string(), "{method}: {error}");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains(". Next try at "), "{method}: {error}");
    }

    offline.store(false, Ordering::Release);
    wait_for("the surface to answer again", || {
        let answer = client.try_call("surface.call", increment.clone());
        (answer["payload"] == 2).then_some(())
    });
}

#[test]
fn a_remote_surface_that_waits_for_its_server_is_never_called_stopped() {
    let (mut near, far) = (Machine::start(&[]), Machine::listening());
    let offline = Arc::new(AtomicBool::new(false));
    let (address, _, links) = relayed_while(far.address(), None, Arc::clone(&offline));
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{address}"));
    let (workspace, anchor) = client.open_workspace(near.home.path());
    let browser = client.call(
        "surface.create",
        json!({"variant": "files.browser", "host": host, "surface_id": anchor,
            "direction": "vertical", "options": {"cwd": far.home.path()}}),
    );
    assert!(browser["session"].is_string(), "{browser}");
    let surface = &browser["surface_id"];
    let asked = json!({"surface_id": surface, "method": "selected"});
    let availability = |client: &mut Client| {
        client.call("surface.describe", json!({"surface_id": surface}))["surface"]["availability"]
            .clone()
    };
    let connected = json!({"surface_id": surface, "ref": "any"});

    let mut unanswered = links.lock().unwrap();
    offline.store(true, Ordering::Release);
    for link in unanswered.drain(..) {
        let _ = link.shutdown(Shutdown::Both);
    }
    let mut client = restarted_to_restore(&mut near, client, workspace);
    wait_for("the surface to start again", || {
        (availability(&mut client)["state"] == "starting").then_some(())
    });
    for (method, params) in [
        ("surface.call", &asked),
        ("surface.actions", &json!({"surface_id": surface})),
        ("data.connect", &connected),
    ] {
        says_it_starts_again(&mut client, method, params);
    }

    drop(unanswered);
    let mut tries = std::collections::BTreeSet::new();
    wait_for("the surface to try more than twice", || {
        let shown = availability(&mut client);
        if shown["reason"] == "restore_failed" {
            let next = shown["retry_at"].as_str();
            tries.insert(next.expect("another try is announced").to_owned());
        }
        (tries.len() > 3).then_some(())
    });
    for (method, params) in [("surface.call", &asked), ("data.connect", &connected)] {
        let error = client.try_call(method, params.clone())["error"].clone();
        assert_eq!(error["code"], "surface_unavailable", "{method}: {error}");
        let message = error["message"].as_str().unwrap();
        assert!(
            message.contains("could not start again") && message.contains(". Next try at "),
            "{method}: {error}"
        );
    }

    offline.store(false, Ordering::Release);
    wait_for("the surface to answer again", || {
        let answer = client.try_call("surface.call", asked.clone());
        answer["payload"]["items"].is_array().then_some(())
    });
}

#[test]
fn a_saved_remote_surface_closes_once_its_server_is_removed_from_the_list() {
    let (mut near, far) = (Machine::start(&[]), start_counter_server());
    let offline = Arc::new(AtomicBool::new(false));
    let (address, _, links) = relayed_while(far.address(), None, Arc::clone(&offline));
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{address}"));
    let (workspace, _) = client.open_workspace(near.home.path());
    let surfaces = ["opaque.counter", "files.browser"].map(|variant| {
        let made = client.call("surface.create", json!({"variant": variant, "host": host}));
        made["surface_id"].clone()
    });
    let there = lost_there::running_there(&far);
    assert_eq!(there.len(), 2, "{there:?}");
    offline.store(true, Ordering::Release);
    for link in links.lock().unwrap().drain(..) {
        let _ = link.shutdown(Shutdown::Both);
    }
    let mut client = restarted_to_restore(&mut near, client, workspace);
    let tries_again = |client: &mut Client, surface: &Value| {
        let shown = client.call("surface.describe", json!({"surface_id": surface}));
        let shown = &shown["surface"]["availability"];
        shown["reason"] == "restore_failed" && shown["retry_at"].is_string()
    };
    for surface in &surfaces {
        wait_for("the surface to wait for its server", || {
            tries_again(&mut client, surface).then_some(())
        });
    }
    client.call("hosts.remove", json!({"id": host}));
    for surface in &surfaces {
        wait_for("the pane to close", || {
            let shown = client.try_call("surface.describe", json!({"surface_id": surface}));
            (shown["error"]["code"] == "not_found").then_some(())
        });
    }
    offline.store(false, Ordering::Release);
    let saved = paneflow_home::host_dir_in(near.home.path()).join("remote-surfaces");
    wait_for("nothing of them to be kept here", || {
        (std::fs::read_dir(&saved).unwrap().count() == 0).then_some(())
    });
    assert_eq!(lost_there::running_there(&far), there);
}

#[test]
fn closing_a_saved_surface_while_offline_reaches_only_that_surface_after_restart() {
    let (mut near, far) = (Machine::start(&[]), start_counter_server());
    let mut unrelated = Client::of(&far);
    let (untouched, _) = unrelated.open_workspace(far.home.path());
    let offline = Arc::new(AtomicBool::new(false));
    let (address, _, links) = relayed_while(far.address(), None, Arc::clone(&offline));
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{address}"));
    let (workspace, _) = client.open_workspace(near.home.path());
    let created = client.call(
        "surface.create",
        json!({"variant": "opaque.counter", "host": host}),
    );
    let surface = &created["surface_id"];
    assert_eq!(far_workspaces(&far), 2);
    let remote_workspaces = unrelated.call("workspace.list", json!({}));
    let proxy = remote_workspaces["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|listed| listed["workspace_id"] != untouched)
        .unwrap()["workspace_id"]
        .clone();
    assert!(proxy.is_u64(), "{remote_workspaces}");
    unrelated.call(
        "layout.apply",
        json!({"ops": [
            {"op": "close_empty_workspace", "workspace": proxy}
        ]}),
    );
    assert_eq!(unrelated.surfaces(proxy.as_u64().unwrap()).len(), 1);
    {
        let mut active = links.lock().unwrap();
        offline.store(true, Ordering::Release);
        for connection in active.drain(..) {
            let _ = connection.shutdown(Shutdown::Both);
        }
    }
    client.call("server.stop", json!({}));
    drop(client);
    let child = near.server.child.take().unwrap();
    assert!(stop_child(near.home.path(), child));
    near.server = serve(near.home.path(), &server_executable(), &["--restore"]);
    let mut client = Client::of(&near);
    client.call("workspace.attach", json!({"workspace_id": workspace}));
    wait_for("the saved surface to show the disconnected restore", || {
        let shown = client.call("surface.describe", json!({"surface_id": surface}));
        (shown["surface"]["availability"]["reason"] == "restore_failed").then_some(())
    });
    client.call("surface.close", json!({"surface_id": surface}));
    assert_eq!(far_workspaces(&far), 2);
    offline.store(false, Ordering::Release);
    wait_for("only the proxy's workspace to close", || {
        (far_workspaces(&far) == 1).then_some(())
    });
    assert_eq!(unrelated.surfaces(untouched).len(), 1);
}

#[test]
fn ports_of_a_terminal_on_another_host_are_read_and_announced_here() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{}", far.address()));
    client.open_workspace(near.home.path());
    let (_link, events) = following(&near, "events.follow");
    let created = client.call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host}),
    );
    let (session, surface) = (created["session"].clone(), created["surface_id"].clone());
    let mut stream = client.follow(&session);
    client.type_in(&session, &format!("\"{}\" listen", fixture()));
    shows(&mut stream, "fixture listen");
    client.type_in(&session, "127.0.0.1:0");
    shows(&mut stream, " listens on ");

    let listed = client.call("surface.ports", json!({"session": session}));
    assert_eq!(listed["status"], "ok", "{listed}");
    let port = &listed["ports"][0];
    assert!(port["port"].as_u64().is_some_and(|port| port > 0));
    assert_eq!(port["address"], "127.0.0.1");
    let changed = heard_about(&events, "terminal.ports_changed", &surface);
    assert_eq!(changed["session"], session);
    assert_eq!(changed["data"], listed);
    let mut remote = Client::of(&far);
    let there = far.sessions()[0]["session"].clone();
    assert_ne!(there, session);
    assert_eq!(
        remote.call("surface.ports", json!({"session": there})),
        listed
    );
}

#[test]
fn what_a_program_announces_on_another_host_is_told_and_taken_once_here() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{}", far.address()));
    client.open_workspace(near.home.path());
    let (_followed, events) = following(&near, "events.follow");
    let created = client.call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host}),
    );
    let (session, surface) = (created["session"].clone(), created["surface_id"].clone());
    let mut stream = client.follow(&session);
    client.type_in(
        &session,
        &format!(
            "\"{}\" emit \"52;c;ZmFy\" \"777;notify;Lab;far note\" \"9;4;1;40\"",
            fixture()
        ),
    );
    shows(&mut stream, "fixture emit pid");
    let kinds = [
        "terminal.clipboard_written",
        "terminal.desktop_notification",
        "terminal.progress_report",
    ];
    let mut told = Vec::new();
    let mut patience = PATIENCE;
    while let Ok(event) = events.recv_timeout(patience) {
        if event["surface_id"] == surface && kinds.iter().any(|kind| event["type"] == *kind) {
            told.push(event);
        }
        if kinds
            .iter()
            .all(|kind| told.iter().any(|event| event["type"] == *kind))
        {
            patience = Duration::from_secs(2);
        }
    }
    assert_eq!(told.len(), kinds.len(), "{told:#?}");
    assert!(told.iter().all(|event| event["session"] == session));

    let take = json!({"session": session, "take": true});
    let taken = client.call("surface.announcements", take.clone());
    assert_eq!(taken["copy"]["text"], "far", "{taken}");
    let notes = taken["notifications"].as_array().unwrap();
    assert_eq!(notes.len(), 1, "{taken}");
    assert_eq!(notes[0]["body"], "far note", "{taken}");
    assert_eq!(taken["progress"]["progress"], 40, "{taken}");
    let left = Client::of(&near).call("surface.announcements", take);
    assert_eq!(left["notifications"], json!([]), "{left}");
}

#[test]
fn a_grouped_send_reaches_a_terminal_of_another_host_whole() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{}", far.address()));
    client.open_workspace(near.home.path());
    let created = client.call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host}),
    );
    let session = &created["session"];
    let mut stream = client.follow(session);
    let log = far.home.path().join("typed.bin");
    client.type_in(
        session,
        &format!("\"{}\" record-input \"{}\"", fixture(), log.display()),
    );
    shows(&mut stream, "recording");
    let parts =
        json!([{"text": "<"}, {"key": "x"}, {"paste": "two words"}, {"key": "tab"}, {"text": ">"}]);
    let whole = "<x\x1b[200~two words\x1b[201~\t>";
    let sent = client.call(
        "terminal.input",
        json!({"session": session, "parts": parts}),
    );
    assert_eq!(sent, json!({"bytes_written": whole.len()}));
    wait_for("the whole send on the other host", || {
        let typed = std::fs::read(&log).unwrap_or_default();
        String::from_utf8_lossy(&typed)
            .ends_with(whole)
            .then_some(())
    });
}

#[test]
fn a_double_click_selects_a_word_of_a_terminal_that_runs_on_another_host() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let screen = near.home.path().join("screen.txt");
    std::fs::write(&screen, "\x1b[2J\x1b[H\r\nfar words\r\n").unwrap();
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{}", far.address()));
    let (workspace, _) = client.open_workspace(near.home.path());
    let created = client.call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host}),
    );
    let session = created["session"].clone();
    let mut stream = client.follow(&session);
    client.type_in(
        &session,
        &format!("\"{}\" replay \"{}\"", fixture(), screen.display()),
    );
    shows(&mut stream, "fixture replay");
    client.type_in(&session, "go");
    shows(&mut stream, "fixture replay done");
    let cell = client.call("terminal.size", json!({"session": session}))["cell"].clone();
    let middle = |side: &str, index: f64| cell[side].as_f64().unwrap() * (index + 0.5);
    for (action, held) in [("press", json!(["left"])), ("release", json!([]))] {
        let mut payload = json!({"action": action, "button": "left", "buttons": held, "mods": "",
            "x_px": middle("width", 5.0), "y_px": middle("height", 1.0)});
        if action == "press" {
            payload["click_count"] = json!(2);
        }
        let event = json!({"type": "mouse", "payload": payload});
        client.call(
            "surface.event",
            json!({"workspace_id": workspace, "surface_id": created["surface_id"], "event": event}),
        );
    }
    let copied = wait_for("the selection", || {
        let event = client.control.event().unwrap()["payload"].take();
        let told = event["payload"]["type"] == "terminal.selection_copied";
        told.then(|| event["payload"].clone())
    });
    assert_eq!(copied["payload"], json!({"text": "words", "bytes": 5}));
}

fn packed(entries: &[(&str, Option<&[u8]>)]) -> Vec<u8> {
    let mut writer = Writer::new(Vec::new());
    for (path, content) in entries {
        let size = content.map_or(0, |content| content.len() as u64);
        writer
            .entry(&Entry {
                path: (*path).into(),
                kind: content.map_or(Kind::Folder, |_| Kind::File { size }),
                mode: 0o755,
                modified: None,
            })
            .unwrap();
        if let Some(content) = content {
            writer.data(content).unwrap();
            writer.end_of_data(size).unwrap();
        }
    }
    writer.finish().unwrap()
}

impl Client {
    fn bytes(&mut self, created: &Value, reference: &Value) -> ByteStream {
        let connected = self.call(
            "data.connect",
            json!({"surface_id": created["surface_id"], "ref": reference}),
        );
        let ticket = Ticket::decode(connected["ticket"].as_str().unwrap()).unwrap();
        let endpoint = paneflow_home::host_endpoint_path(&self.home);
        bytes::open(endpoint.as_path(), BYTES_SUBPROTOCOL, ticket, PATIENCE).unwrap()
    }

    fn sends(&mut self, created: &Value, reference: &Value, content: &[u8]) -> (EndCode, String) {
        let stream = self.bytes(created, reference);
        let _ = stream.write_all(content);
        stream.finish_writing();
        let mut told = String::new();
        let _ = (&stream).read_to_string(&mut told);
        (stream.wait_for_the_end(), told)
    }

    fn open_a_terminal_there(&mut self, near: &Machine, address: &str, folder: &Path) -> Value {
        let host = self.save_host("lab", &format!("ws://{address}"));
        self.open_workspace(near.home.path());
        self.call(
            "surface.create",
            json!({"variant": "terminal.shell", "host": host, "options": {"cwd": folder}}),
        )
    }

    fn typed_in(&mut self, created: &Value) -> String {
        let args = json!({"session": created["session"], "unwrap": true});
        self.call("terminal.format", args)["content"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

pub(crate) fn line_that_reports(folder: &Path, reported: &Path) -> String {
    let address = reported.to_str().unwrap().replace('\\', "/");
    let report = format!("\x1b]7;file:///{}\x07", address.trim_start_matches('/'));
    std::fs::write(folder.join("moved"), report).unwrap();
    let reads = if cfg!(windows) { "type" } else { "cat" };
    format!("{reads} moved")
}

fn resolved(folder: &Path) -> PathBuf {
    paneflow_home::strip_verbatim_prefix(folder.canonicalize().unwrap())
}

#[test]
fn a_terminal_of_another_server_is_listed_in_its_folder_there() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let folder = tempfile::tempdir().unwrap();
    let resolved = resolved(folder.path());
    let inside = resolved.join("inside");
    let moves = line_that_reports(&resolved, &inside);
    let mut client = Client::of(&near);
    let created = client.open_a_terminal_there(&near, &far.address(), &resolved);
    let listed = || {
        let rows = near.sessions();
        let there = rows.iter().find(|row| row["session"] == created["session"]);
        there.expect("the terminal is listed")["cwd"].clone()
    };
    assert_eq!(listed(), json!(resolved));

    shows(&mut client.follow(&created["session"]), ">");
    client.type_in(&created["session"], &moves);
    wait_for("the folder the far shell moved to", || {
        (listed() == json!(inside)).then_some(())
    });
    let shown = client.call("surface.list", json!({}));
    let shown = shown["surfaces"].as_array().unwrap();
    assert!(
        shown.iter().any(|pane| pane["cwd"] == json!(inside)),
        "{shown:?}"
    );
}

#[test]
fn a_folder_of_another_server_is_never_a_folder_of_this_one() {
    let (mut near, far) = (Machine::start(&[]), Machine::listening());
    let folder = tempfile::tempdir().unwrap();
    let resolved = resolved(folder.path());
    let inside = resolved.join("inside");
    std::fs::create_dir(&inside).unwrap();
    let moves = line_that_reports(&resolved, &inside);
    let mut client = Client::of(&near);
    let created = client.open_a_terminal_there(&near, &far.address(), &resolved);
    let session = created["session"].clone();
    shows(&mut client.follow(&session), ">");
    client.type_in(&session, &moves);
    let listed_there = |near: &Machine| {
        let rows = near.sessions();
        rows.iter()
            .any(|row| row["session"] == session && row["cwd"] == json!(inside))
            .then_some(())
    };
    wait_for("the folder the far shell moved to", || listed_there(&near));
    let folder_here = |client: &mut Client| {
        let known = client.call("session.inspect", json!({"session": session}));
        assert_eq!(known["current_cwd"], Value::Null, "{known}");
        known["cwd"].clone()
    };
    let before = folder_here(&mut client);
    assert_ne!(before, json!(resolved));

    client.call("server.stop", json!({}));
    drop(client);
    let child = near.server.child.take().unwrap();
    assert!(stop_child(near.home.path(), child));
    near.server = serve(near.home.path(), &server_executable(), &["--restore"]);
    wait_for("the recovered terminal in its folder there", || {
        listed_there(&near)
    });
    assert_eq!(folder_here(&mut Client::of(&near)), before);
}

#[test]
fn a_file_and_a_folder_dropped_here_land_beside_the_shell_of_another_server() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let folder = tempfile::tempdir().unwrap();
    let mut client = Client::of(&near);
    let created = client.open_a_terminal_there(&near, &far.address(), folder.path());
    let session = &created["session"];
    let mut stream = client.follow(session);
    let (says, reads) = if cfg!(windows) {
        ("echo re^ady", "type ")
    } else {
        ("echo re''ady", "cat ")
    };
    client.type_in(session, says);
    shows(&mut stream, "ready");
    client.call(
        "terminal.input",
        json!({"session": session, "parts": [{"text": reads}]}),
    );

    let photo = "it's my été.txt";
    let elsewhere = near.home.path().join("only here");
    let items = json!([
        {"kind": "directory", "name": "mes notes", "size": 5, "path": elsewhere},
        {"kind": "file", "name": photo, "size": 300_006},
    ]);
    let asked = client.call("terminal.drop", json!({"session": session, "items": items}));
    let send = asked["send"].as_array().unwrap().clone();
    assert_eq!(send.len(), 2, "{asked}");
    let mut content = vec![b' '; 300_000];
    content.extend(b"inside");
    let tree = packed(&[
        ("t", None),
        ("t/deep", None),
        ("t/deep/note", Some(b"notes")),
    ]);
    let first = client.sends(&created, &send[1]["ref"], &packed(&[("p", Some(&content))]));
    assert_eq!(first, (EndCode::Ok, String::new()));
    assert!(std::fs::read_dir(folder.path()).unwrap().all(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with('.')
    }));
    let last = client.sends(&created, &send[0]["ref"], &tree);
    assert_eq!(last, (EndCode::Ok, String::new()));
    assert_eq!(std::fs::read(folder.path().join(photo)).unwrap(), content);
    let note = folder.path().join("mes notes").join("deep").join("note");
    assert_eq!(std::fs::read(note).unwrap(), b"notes");
    let words = if cfg!(windows) {
        "type \".\\mes notes\" \".\\it's my été.txt\" "
    } else {
        "cat ./mes\\ notes ./it\\'s\\ my\\ été.txt "
    };
    wait_for("the pasted paths", || {
        client
            .typed_in(&created)
            .contains(words.trim_end())
            .then_some(())
    });
    assert!(!client.typed_in(&created).contains("inside"));
    client.call(
        "terminal.input",
        json!({"session": session, "parts": [{"key": "enter"}]}),
    );
    wait_for("the content", || {
        client.typed_in(&created).contains("inside").then_some(())
    });

    let listed = client.call("terminal.list_dir", json!({"session": session}));
    assert_eq!(listed["entries"], json!([{"name": "mes notes"}]));
    let reference = json!("download:123e4567-e89b-42d3-a456-426614174002");
    let ready = client.call(
        "terminal.download_begin",
        json!({"session": session, "ref": reference, "path": photo}),
    );
    assert_eq!(ready["size"], 300_006);
    let download = client.bytes(&created, &reference);
    download.finish_writing();
    let mut back = Vec::new();
    (&download).read_to_end(&mut back).unwrap();
    assert_eq!(download.wait_for_the_end(), EndCode::Ok);
    assert_eq!(back, content);
}

#[test]
fn a_drop_on_another_server_that_is_cut_or_refused_leaves_nothing_there() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let folder = tempfile::tempdir().unwrap();
    let mut client = Client::of(&near);
    let (address, _, links) = relayed(far.address(), None);
    let created = client.open_a_terminal_there(&near, &address, folder.path());
    let session = &created["session"];
    let mut stream = client.follow(session);
    client.type_in(
        session,
        if cfg!(windows) {
            "echo re^ady"
        } else {
            "echo re''ady"
        },
    );
    shows(&mut stream, "ready");
    let is_empty = |stage, patience| {
        wait_within(
            &format!("the far folder is empty after {stage}"),
            patience,
            || {
                std::fs::read_dir(folder.path())
                    .unwrap()
                    .next()
                    .is_none()
                    .then_some(())
            },
        );
    };
    let item = |name: &str| json!({"kind": "file", "name": name, "size": 300_000});
    let refused = client.try_call(
        "terminal.drop",
        json!({"session": session, "items": [item("a\nb")]}),
    );
    let why = refused["error"]["message"].as_str().unwrap();
    assert!(why.contains("control or invisible character"), "{refused}");

    let drop_two = |client: &mut Client| {
        let items = json!([item("one"), item("two")]);
        let asked = client.call("terminal.drop", json!({"session": session, "items": items}));
        asked["send"].as_array().unwrap().clone()
    };
    let one = packed(&[("one", Some(&vec![1; 300_000]))]);
    let two = packed(&[("two", Some(&vec![2; 300_000]))]);
    let send = drop_two(&mut client);
    assert_eq!(client.sends(&created, &send[0]["ref"], &one).0, EndCode::Ok);
    let (code, why) = client.sends(&created, &send[1]["ref"], &packed(&[("two", None)]));
    assert_eq!(code, EndCode::Policy);
    assert!(why.contains("\"two\""), "the reason is told here: {why}");
    is_empty("the second item is refused", PATIENCE);

    let send_part_of_two = |client: &mut Client| {
        let send = drop_two(client);
        assert_eq!(client.sends(&created, &send[0]["ref"], &one).0, EndCode::Ok);
        let half = client.bytes(&created, &send[1]["ref"]);
        half.write_all(&two[..two.len() / 2]).unwrap();
        wait_for("the second file to be staged on the far server", || {
            std::fs::read_dir(folder.path())
                .unwrap()
                .flatten()
                .any(|entry| entry.path().join("two").is_file())
                .then_some(())
        });
        half
    };
    let half = send_part_of_two(&mut client);
    drop(half);
    is_empty("the client cancels", PATIENCE);
    let shown = client.typed_in(&created);
    assert!(
        !shown.contains("./one") && !shown.contains(".\\one"),
        "{shown}"
    );

    let half = send_part_of_two(&mut client);
    for link in links.lock().unwrap().drain(..) {
        let _ = link.shutdown(Shutdown::Both);
    }
    drop(half);
    is_empty(
        "the route is cut",
        PATIENCE + paneflow_wire::data::RESUME_WINDOW,
    );
}
