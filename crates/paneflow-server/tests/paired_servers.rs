#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::one_server::{control, stop_child};
use paneflow_host::pairing::{Device, Entry};
use paneflow_relay::{AccessList, Config, Ready};
use paneflow_wire::Endpoint;
use paneflow_wire::client::{Control, HttpResponse, Opened, Tunnelled, call_once, hello, tunnel};
use paneflow_wire::data::{DataStream, StreamRead, TERMINAL_SUBPROTOCOL, Ticket};
use serde_json::{Value, json};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const PATIENCE: Duration = Duration::from_secs(60);

struct Machine {
    home: TempDir,
    child: Option<Child>,
}

impl Machine {
    fn start() -> Self {
        let mut machine = Self {
            home: tempfile::tempdir().unwrap(),
            child: None,
        };
        machine.serve();
        machine
    }

    fn serve(&mut self) {
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.log_path())
            .unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_paneflow-server"))
            .arg("--home")
            .arg(self.home.path())
            .arg("serve")
            .env(
                "RUST_LOG",
                "trace,iroh=trace,iroh::endpoint=trace,iroh_relay::client=trace,noq_proto=trace,hyper_util=trace,rustls=trace",
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();
        self.child = Some(child);
        drop(control(self.home.path()));
    }

    fn log_path(&self) -> std::path::PathBuf {
        self.home.path().join("test.log")
    }

    fn log(&self) -> String {
        String::from_utf8_lossy(&std::fs::read(self.log_path()).unwrap()).into_owned()
    }

    fn configure(&self, pairing: &Value) {
        std::fs::write(
            self.home.path().join("paneflow.json"),
            json!({"server": {"pairing": pairing}}).to_string(),
        )
        .unwrap();
    }

    fn call(&self, method: &str, params: Value) -> Value {
        control(self.home.path()).call(method, params).unwrap()
    }

    fn stop(&mut self) {
        if let Some(child) = self.child.take() {
            stop_child(self.home.path(), child);
        }
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        self.stop();
    }
}

struct RunningRelay {
    address: String,
    _folder: TempDir,
    _runtime: tokio::runtime::Runtime,
}

fn server_key(server: &Machine) -> paneflow_relay_protocol::Identity {
    let identity =
        std::fs::read(paneflow_home::pairing_dir_in(server.home.path()).join("server")).unwrap();
    let identity: Value = serde_json::from_slice(&identity).unwrap();
    let key: Vec<u8> = serde_json::from_value(identity["key"].clone()).unwrap();
    let key = rcgen::KeyPair::try_from(key.as_slice()).unwrap();
    paneflow_relay_protocol::Identity::new(key.public_key_raw().try_into().unwrap())
}

fn relay_for(server: &Machine) -> RunningRelay {
    let folder = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let address = format!("http://127.0.0.1:{port}/");
    let path = folder.path().join("relay.toml");
    std::fs::write(
        &path,
        format!("address = '{address}'\nservers = 'servers'\nlisten = ['127.0.0.1:{port}']\n"),
    )
    .unwrap();
    let mut allowed = AccessList::default();
    allowed.allow(server_key(server), "studio").unwrap();
    let config = Config::read(&path).unwrap();
    allowed.write(config.servers()).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.spawn(Ready::check(config).unwrap().serve());
    let deadline = Instant::now() + PATIENCE;
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < deadline, "the relay never listened");
        std::thread::sleep(Duration::from_millis(20));
    }
    RunningRelay {
        address,
        _folder: folder,
        _runtime: runtime,
    }
}

fn connect(endpoint: &Endpoint) -> Opened {
    let revision = paneflow_api::history::API_REVISION;
    Control::open(endpoint.clone(), &hello(revision, revision, None), PATIENCE).unwrap()
}

fn welcomed(endpoint: &Endpoint) -> Box<Control> {
    match connect(endpoint) {
        Opened::Welcome(control) => control,
        Opened::Refused(answer) => panic!("refused: {}", answer.status),
        _ => panic!("not welcomed"),
    }
}

fn dial(home: &Path, query: &str) -> HttpResponse {
    let path = format!("/api/pairing/dial{query}");
    match tunnel(
        paneflow_home::host_endpoint_path(home).as_path(),
        &path,
        PATIENCE,
    )
    .unwrap()
    {
        Tunnelled::Refused(answer) => answer,
        Tunnelled::Open(_) => panic!("dialed {query}"),
    }
}

fn shows(stream: &mut DataStream, needle: &str) {
    let deadline = Instant::now() + PATIENCE;
    let mut shown = Vec::new();
    while !String::from_utf8_lossy(&shown).contains(needle) {
        assert!(Instant::now() < deadline, "never showed {needle}");
        match stream.read(Duration::from_secs(1)) {
            StreamRead::Bytes(bytes) => shown.extend(bytes),
            StreamRead::Idle => {}
            StreamRead::Closed(reason) => panic!("closed: {reason:?}"),
            StreamRead::Dropped => panic!("dropped"),
        }
    }
}

#[test]
fn two_servers_nobody_can_reach_pair_through_a_relay_and_open_a_terminal() {
    let (mut studio, laptop) = (Machine::start(), Machine::start());
    let nowhere = "http://127.0.0.1:9/";
    studio.configure(&json!({"relay": nowhere}));
    let refused = studio.call("server.pairing.open", json!({"name": "Studio"}));
    assert_eq!(refused["error"]["code"], "conflict", "{refused}");
    let relay = relay_for(&studio);
    studio.configure(&json!({"relay": relay.address}));

    let opened = studio.call("server.pairing.open", json!({}))["payload"].clone();
    let link = opened["link"].as_str().unwrap();
    assert!(opened["pairing"]["open_until"].is_string(), "{opened}");
    let device = Device::generate().unwrap();
    let pending = device.begin(link, "Laptop").unwrap();
    let id = json!({"device_id": pending.request.device_id});
    let asked = studio.call("server.status", json!({}))["payload"]["pairing"].clone();
    assert_eq!(asked["request"]["code"], json!(pending.request.code));
    let confirmed = studio.call("server.pairing.confirm", id.clone())["payload"].clone();
    assert_eq!(confirmed["pairing"]["state"], "on", "{confirmed}");
    assert_eq!(confirmed["pairing"]["devices"][0]["name"], "Laptop");
    let entry = pending.wait(laptop.home.path()).unwrap();
    let endpoint = entry.endpoint().unwrap();

    let mut remote = welcomed(&endpoint);
    let who = remote.call("system.whoami", json!({})).unwrap()["payload"].clone();
    assert_eq!(who["identity"]["display"], "Laptop", "{who}");
    assert_eq!(who["identity"]["device_id"], id["device_id"], "{who}");
    let created = studio.call(
        "session.create",
        json!({
            "shell": env!("CARGO_BIN_EXE_paneflow-session-fixture"),
            "args": ["echo"],
            "cwd": std::env::temp_dir(),
            "cols": 80,
            "rows": 24,
        }),
    );
    let session = created["payload"]["session"].clone();
    assert!(session.is_string(), "{created}");
    let ticket = remote
        .call(
            "data.connect",
            json!({"session": session, "subprotocol": TERMINAL_SUBPROTOCOL}),
        )
        .unwrap();
    let ticket = Ticket::decode(ticket["payload"]["ticket"].as_str().unwrap()).unwrap();
    let mut stream =
        DataStream::hello(endpoint.clone(), TERMINAL_SUBPROTOCOL, ticket, PATIENCE).unwrap();
    let sent = remote
        .call(
            "session.input",
            json!({"session": session, "data": "dGhyb3VnaCB0aGUgcmVsYXkN"}),
        )
        .unwrap();
    assert!(sent["error"].is_null(), "{sent}");
    shows(&mut stream, "through the relay");

    for (query, status) in [
        ("", 400),
        ("?server=nobody", 400),
        ("?server=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", 404),
    ] {
        assert_eq!(dial(laptop.home.path(), query).status, status, "{query}");
    }
    let path = format!("/api/pairing/dial?server={}", entry.fingerprint());
    let from_afar = match tunnel(endpoint.clone(), &path, PATIENCE).unwrap() {
        Tunnelled::Refused(answer) => answer.status,
        Tunnelled::Open(_) => 101,
    };
    assert_eq!(from_afar, 403);
    for verb in [
        "open",
        "close",
        "confirm",
        "reject",
        "remove",
        "list",
        "set_relay",
    ] {
        let body = json!({
            "api_revision": paneflow_api::history::API_REVISION,
            "method": format!("server.pairing.{verb}"),
            "payload": id,
        });
        let answer = call_once(endpoint.clone(), &body, PATIENCE).unwrap();
        assert_eq!(answer.status, 403, "{verb}");
    }

    let busy = laptop.call("server.stop", json!({"if_idle": true}));
    assert!(busy["error"].is_object(), "{busy}");

    let removed = studio.call("server.pairing.remove", id)["payload"].clone();
    assert_eq!(removed["pairing"]["devices"], Value::Null, "{removed}");
    assert!(remote.call("server.status", json!({})).is_err());
    let deadline = Instant::now() + PATIENCE;
    while !matches!(
        stream.read(Duration::from_secs(1)),
        StreamRead::Closed(_) | StreamRead::Dropped
    ) {
        assert!(
            Instant::now() < deadline,
            "the terminal outlived its device"
        );
    }
    assert!(matches!(connect(&endpoint), Opened::Refused(answer) if answer.status == 403));

    let field = |name: &str| {
        let (_, rest) = link.split_once(&format!("&{name}=")).unwrap();
        rest.split('&').next().unwrap()
    };
    let logs = studio.log() + &laptop.log();
    assert!(!logs.is_empty());
    for name in ["t", "s", "e"] {
        assert!(!logs.contains(field(name)), "{name} was logged");
    }
    let secret = paneflow_relay_protocol::PairingSecret::from_token(field("s")).unwrap();
    let access = paneflow_relay_protocol::Identity::new(secret.access());
    for written in [server_key(&studio).hex(), access.hex()] {
        assert!(!logs.contains(&written), "a key was logged");
    }
    studio.stop();
    studio.serve();
    assert!(matches!(connect(&endpoint), Opened::Refused(answer) if answer.status == 403));
    assert!(Entry::load(laptop.home.path(), &entry.fingerprint()).is_ok());
}
