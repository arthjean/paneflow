#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::TcpListener;
use std::path::Path;
use std::time::{Duration, Instant};

use paneflow_host::pairing::Device;
use paneflow_wire::Endpoint;
use paneflow_wire::client::{Control, Opened, hello};
use serde_json::{Value, json};

use crate::public_api::{Server, start_server_with};

const PATIENCE: Duration = Duration::from_secs(60);
const PORTS_CHANGED: &str = "terminal.ports_changed";

fn control(endpoint: &Endpoint) -> Box<Control> {
    let revision = paneflow_api::history::API_REVISION;
    match Control::open(endpoint.clone(), &hello(revision, 1, None), PATIENCE).unwrap() {
        Opened::Welcome(control) => control,
        _ => panic!("the server did not welcome the client"),
    }
}

fn result(control: &mut Control, method: &str, params: Value) -> Value {
    let answer = control.call(method, params).unwrap();
    assert!(answer["error"].is_null(), "{method}: {answer}");
    answer["payload"].clone()
}

struct Bench {
    server: Server,
    local: Box<Control>,
    device: Box<Control>,
    _home: tempfile::TempDir,
    _laptop: tempfile::TempDir,
}

impl Bench {
    fn open() -> Self {
        let home = tempfile::tempdir().unwrap();
        let laptop = tempfile::tempdir().unwrap();
        let address = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        std::fs::write(
            home.path().join("paneflow.json"),
            json!({
                "default_shell": shell,
                "shell_integration": false,
                "server": {"pairing": {"listen": [address.to_string()]}},
            })
            .to_string(),
        )
        .unwrap();
        let server = start_server_with(home.path(), &[]);
        let mut local = control(&Endpoint::from(&server.endpoint()));
        let opened = result(&mut local, "server.pairing.open", json!({"name": "Studio"}));
        let pending = Device::generate()
            .unwrap()
            .begin(opened["link"].as_str().unwrap(), "Laptop")
            .unwrap();
        let id = json!({"device_id": pending.request.device_id});
        result(&mut local, "server.pairing.confirm", id);
        let mut device = control(&pending.wait(laptop.path()).unwrap().endpoint().unwrap());
        result(
            &mut device,
            "client.follow",
            json!({"method": "events.follow", "params": {"types": [PORTS_CHANGED]}}),
        );
        Self {
            server,
            local,
            device,
            _home: home,
            _laptop: laptop,
        }
    }

    fn open_terminal(&mut self, name: &str, cwd: &Path, program: &str) -> Terminal {
        let command = format!(
            "{} {program}",
            env!("CARGO_BIN_EXE_paneflow-session-fixture")
        );
        result(
            &mut self.local,
            "workspace.create",
            json!({"name": name, "cwd": cwd, "layout": {
                "type": "pane", "surfaces": [{"cwd": cwd, "command": command}],
            }}),
        );
        let rows = result(&mut self.local, "workspace.list", json!({}));
        let workspace = rows["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["title"] == name)
            .and_then(|row| row["workspace_id"].as_u64())
            .unwrap();
        let deadline = Instant::now() + PATIENCE;
        let session = loop {
            let of_it = json!({"workspace_id": workspace});
            let view = result(&mut self.local, "workspace.view", of_it);
            let surface = &view["tabs"][0]["panes"][0]["surface"];
            if let Some(session) = surface["session"].as_str() {
                break session.to_string();
            }
            assert!(Instant::now() < deadline, "{view}");
            std::thread::sleep(Duration::from_millis(50));
        };
        let terminal = Terminal { session };
        self.shows(&terminal, "fixture ");
        terminal
    }

    fn text(&mut self, terminal: &Terminal) -> String {
        let read = result(
            &mut self.local,
            "session.text",
            json!({"session": terminal.session}),
        );
        read["text"].as_str().unwrap().to_string()
    }

    fn shows(&mut self, terminal: &Terminal, needle: &str) -> String {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let text = self.text(terminal);
            if text.contains(needle) {
                return text;
            }
            assert!(Instant::now() < deadline, "no {needle:?} in {text}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn order(&mut self, terminal: &Terminal, order: &str) {
        result(
            &mut self.local,
            "surface.send_text",
            json!({"session": terminal.session, "text": order, "submit": true}),
        );
    }

    fn next_change(&mut self) -> Value {
        let event = self.device.event().unwrap();
        event["payload"]["payload"].clone()
    }

    fn ports(&mut self, terminal: &Terminal) -> Value {
        let params = json!({"session": terminal.session});
        let here = result(&mut self.local, "surface.ports", params.clone());
        let there = result(&mut self.device, "surface.ports", params);
        assert_eq!(
            here, there,
            "a paired device reads what a local client reads"
        );
        here
    }
}

struct Terminal {
    session: String,
}

fn numbers(ports: &Value) -> Vec<u64> {
    ports["ports"]
        .as_array()
        .unwrap_or_else(|| panic!("no ports in {ports}"))
        .iter()
        .map(|port| port["port"].as_u64().unwrap())
        .collect()
}

#[test]
fn a_port_the_terminal_has_told_of_is_in_the_next_reply_however_recent_the_last_one() {
    let work = tempfile::tempdir().unwrap();
    let mut bench = Bench::open();
    let serving = bench.open_terminal("serving", work.path(), "listen");
    let session = json!({"session": serving.session});
    bench.order(&serving, "127.0.0.1:0");
    let deadline = Instant::now() + PATIENCE;
    let shown = loop {
        result(&mut bench.local, "surface.ports", session.clone());
        let text = bench.text(&serving);
        if text.contains(" listens on ") {
            break text;
        }
        assert!(Instant::now() < deadline, "{text}");
    };
    let listed = result(&mut bench.local, "surface.ports", session);
    let (_, after) = shown.split_once(" listens on ").unwrap();
    let port: u64 = after.split_once('.').unwrap().0.parse().unwrap();
    assert_eq!(numbers(&listed), [port], "{listed}");
}

#[test]
fn a_port_a_terminal_opens_then_closes_is_two_events_and_names_its_process() {
    let work = tempfile::tempdir().unwrap();
    let mut bench = Bench::open();
    let outside = TcpListener::bind("127.0.0.1:0").unwrap();
    let outside = u64::from(outside.local_addr().unwrap().port());
    let quiet = bench.open_terminal("quiet", work.path(), "idle");
    let serving = bench.open_terminal("serving", work.path(), "listen");

    bench.order(&serving, "127.0.0.1:0");
    let shown = bench.shows(&serving, " listens on ");
    let (before, after) = shown.split_once(" listens on ").unwrap();
    let pid: u32 = before.rsplit("pid ").next().unwrap().parse().unwrap();
    let port: u64 = after.split_once('.').unwrap().0.parse().unwrap();

    let opened = bench.next_change();
    assert_eq!(opened["type"], PORTS_CHANGED, "{opened}");
    assert_eq!(opened["session"], serving.session.as_str(), "{opened}");
    assert!(opened["surface_id"].is_u64(), "{opened}");
    let listed = bench.ports(&serving);
    assert_eq!(opened["data"], listed);
    assert_eq!(listed["status"], "ok", "{listed}");
    assert_eq!(numbers(&listed), [port]);
    let held = &listed["ports"][0];
    assert_eq!(held["address"], "127.0.0.1");
    assert_eq!(held["protocol"], "tcp");
    assert_eq!(held["pid"], pid);
    assert!(held["first_seen_at_ms"].as_u64().unwrap() > 0);
    let process = &listed["processes"][0];
    assert_eq!(process["pid"], pid);
    assert!(
        process["name"]
            .as_str()
            .unwrap()
            .starts_with("paneflow-sessio"),
        "{process}"
    );
    assert!(!listed.to_string().contains("\"listen\""), "{listed}");

    let quiet_ports = bench.ports(&quiet);
    assert_eq!(
        quiet_ports,
        json!({"status": "ok", "ports": [], "processes": []})
    );
    assert!(!numbers(&listed).contains(&outside));

    bench.order(&serving, "close");
    let closed = bench.next_change();
    assert_eq!(closed["session"], serving.session.as_str());
    assert_eq!(numbers(&closed["data"]), [0_u64; 0], "{closed}");
    assert_eq!(closed["data"]["status"], "ok");
    assert_eq!(numbers(&bench.ports(&serving)), [0_u64; 0]);

    bench.order(&serving, &format!("127.0.0.1:{port}"));
    let again = bench.next_change();
    assert_eq!(numbers(&again["data"]), [port], "no event stands between");
    assert!(
        again["data"]["ports"][0]["first_seen_at_ms"].as_u64() > held["first_seen_at_ms"].as_u64()
    );

    let stop = json!({"session": serving.session});
    result(&mut bench.local, "session.stop", stop);
    let mut ended = bench.next_change();
    if ended["data"]["status"] == "ok" {
        assert_eq!(numbers(&ended["data"]), [0_u64; 0], "{ended}");
        ended = bench.next_change();
    }
    let unsupported = json!({"status": "unsupported", "ports": [], "processes": []});
    assert_eq!(ended["data"], unsupported);
    assert_eq!(bench.ports(&serving), unsupported);
    assert!(bench.server.pid() > 0);
}

#[test]
fn every_address_of_a_terminal_is_listed_by_port_then_address() {
    let work = tempfile::tempdir().unwrap();
    let mut bench = Bench::open();
    let serving = bench.open_terminal("serving", work.path(), "listen");
    let free = TcpListener::bind("[::]:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    for address in ["[::1]", "127.0.0.1"] {
        bench.order(&serving, &format!("{address}:{port}"));
    }
    let deadline = Instant::now() + PATIENCE;
    loop {
        let text = bench.text(&serving);
        if text.matches(" listens on ").count() == 2 {
            break;
        }
        assert!(Instant::now() < deadline, "{text}");
        std::thread::sleep(Duration::from_millis(50));
    }
    let listed = bench.ports(&serving);
    let addresses: Vec<&str> = listed["ports"]
        .as_array()
        .unwrap()
        .iter()
        .map(|held| held["address"].as_str().unwrap())
        .collect();
    assert_eq!(addresses, ["127.0.0.1", "::1"]);
    assert_eq!(listed["processes"].as_array().unwrap().len(), 1);
}
