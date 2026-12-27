use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use paneflow_host::server::RemoteAccess;
use paneflow_wire::bytes::{self, BYTES_SUBPROTOCOL, EndCode};
use paneflow_wire::data::Ticket;
use serde_json::{Value, json};

use crate::support::{Client, Server, open};
use crate::surface_streams::{device, ok};

const WAIT: Duration = Duration::from_secs(30);

struct Bench {
    home: tempfile::TempDir,
    server: Server,
    client: Client,
    workspace: Value,
}

impl Bench {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let server = open(home.path()).unwrap();
        let mut client = Client::connect(
            &paneflow_home::host_endpoint_path(home.path()),
            "tunnel-test",
        )
        .unwrap();
        let workspace = ok(
            &mut client,
            "workspace.create",
            json!({"name":"Tunnels", "cwd":home.path()}),
        )["workspace_id"]
            .clone();
        Self {
            home,
            server,
            client,
            workspace,
        }
    }

    fn tunnel(&mut self, variant: &str, options: Value) -> Value {
        ok(
            &mut self.client,
            "surface.create",
            json!({"variant":variant,"options":options}),
        )["surface_id"]
            .clone()
    }

    fn info(&mut self, surface: &Value) -> Value {
        ok(
            &mut self.client,
            "surface.call",
            json!({"surface_id":surface,"method":"info","args":{}}),
        )
    }

    fn close(&mut self, surface: &Value) {
        ok(
            &mut self.client,
            "surface.close",
            json!({"surface_id":surface}),
        );
    }

    fn restart(self) -> Self {
        let Self {
            home,
            server,
            client,
            workspace,
        } = self;
        drop(client);
        server.stop();
        let server = open(home.path()).unwrap();
        server.worker().restore_sessions(
            paneflow_serve::surface_types::Restored::DrawnByTheServer,
            || (),
        );
        let client = Client::connect(
            &paneflow_home::host_endpoint_path(home.path()),
            "restored-tunnel",
        )
        .unwrap();
        Self {
            home,
            server,
            client,
            workspace,
        }
    }

    fn shows(&mut self, surface: &Value, address: &str, count: usize) {
        let described = ok(
            &mut self.client,
            "surface.describe",
            json!({"surface_id":surface}),
        );
        let session = &described["surface"]["session"];
        let deadline = Instant::now() + WAIT;
        loop {
            let frame = self
                .client
                .call("surface.read", json!({"session":session}), WAIT);
            if frame.as_ref().is_ok_and(|value| {
                value["text"].as_str().is_some_and(|text| {
                    text.contains(address)
                        && text.contains("ready")
                        && text.contains(&format!("Active connections: {count}"))
                })
            }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the panel did not show its listening address and live count: {frame:?}"
            );
            thread::sleep(Duration::from_millis(40));
        }
    }

    fn records(&mut self, other: &Self) -> Value {
        let access = RemoteAccess::authenticated("other-ephemeral-server".into());
        let endpoint = device(&other.server, &access);
        ok(
            &mut self.client,
            "hosts.put",
            json!({"host":{"label":"lab","endpoints":[format!("ws://{endpoint}")]}}),
        )["host"]["id"]
            .clone()
    }
}

fn echo(count: usize) -> (std::net::SocketAddr, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let worker = thread::spawn(move || {
        thread::scope(|scope| {
            for _ in 0..count {
                let (mut socket, _) = listener.accept().unwrap();
                scope.spawn(move || {
                    socket.set_read_timeout(Some(WAIT)).unwrap();
                    let mut request = String::new();
                    BufReader::new(&socket).read_line(&mut request).unwrap();
                    write!(socket, "reply {request}").unwrap();
                    let mut tail = Vec::new();
                    socket.read_to_end(&mut tail).unwrap();
                    socket.write_all(&tail).unwrap();
                    socket.shutdown(Shutdown::Write).unwrap();
                });
            }
        });
    });
    (address, worker)
}

fn held_connection(address: &str, token: usize) -> TcpStream {
    let mut socket = TcpStream::connect(address).unwrap();
    socket.set_read_timeout(Some(WAIT)).unwrap();
    writeln!(socket, "connection {token}").unwrap();
    let mut reply = String::new();
    BufReader::new(&socket).read_line(&mut reply).unwrap();
    assert_eq!(reply, format!("reply connection {token}\n"));
    socket
}

fn end_connection(mut socket: TcpStream) {
    socket.write_all(b"trailing body").unwrap();
    socket.shutdown(Shutdown::Write).unwrap();
    let mut ending = Vec::new();
    socket.read_to_end(&mut ending).unwrap();
    assert_eq!(ending, b"trailing body");
}

#[test]
fn each_side_can_listen_and_twenty_connections_keep_their_bytes_separate() {
    let (mut here, mut there) = (Bench::new(), Bench::new());
    let here_to_there = here.records(&there);
    let there_to_here = there.records(&here);
    let exercise = |near: &mut Bench, far: &mut Bench, host| {
        let (target, echo) = echo(20);
        let access = uuid::Uuid::new_v4().simple().to_string();
        let dial = far.tunnel(
            "tunnel.dial",
            json!({"host":"127.0.0.1","port":target.port(),"access":access,"client_address":"test-side"}),
        );
        let listen = near.tunnel(
            "tunnel.listen",
            json!({"port":0,"remote_host":host,"remote_surface":dial,"access":access}),
        );
        let address = near.info(&listen)["address"].as_str().unwrap().to_string();
        let clients = (0..20)
            .map(|id| held_connection(&address, id))
            .collect::<Vec<_>>();
        let listener = near.info(&listen);
        let dialer = far.info(&dial);
        assert_eq!(listener["flavor"], "listen");
        assert_eq!(dialer["flavor"], "dial");
        assert_eq!(listener["connections"], 20);
        assert_eq!(dialer["connections"], 20);
        assert_eq!(dialer["target"], target.to_string());
        assert_eq!(dialer["client_address"], "test-side");
        near.shows(&listen, &address, 20);
        for connection in clients {
            end_connection(connection);
        }
        near.close(&listen);
        far.close(&dial);
        echo.join().unwrap();
    };
    exercise(&mut here, &mut there, here_to_there);
    exercise(&mut there, &mut here, there_to_here);
}

#[test]
fn a_fixed_listener_explains_a_conflict_and_reopens_after_a_restart() {
    let mut bench = Bench::new();
    let reserved = TcpListener::bind("127.0.0.1:0").unwrap();
    let bound = reserved.local_addr().unwrap();
    let rejected = bench
        .client
        .call(
            "surface.create",
            json!({"variant":"tunnel.listen","options":{"address":"127.0.0.1","port":bound.port()}}),
            WAIT,
        )
        .unwrap_err();
    assert_eq!(rejected["code"], "conflict", "{rejected}");
    assert!(
        rejected["message"]
            .as_str()
            .unwrap()
            .contains(&bound.to_string()),
        "{rejected}"
    );
    assert_eq!(
        ok(
            &mut bench.client,
            "workspace.list_surfaces",
            json!({"workspace_id":bench.workspace})
        )["surfaces"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    drop(reserved);
    let (target, echo) = echo(2);
    let surface = bench.tunnel(
        "tunnel.listen",
        json!({"port":bound.port(), "client_target":target.to_string()}),
    );
    let before = bench.info(&surface);
    assert_eq!(before["client_target"], target.to_string());
    end_connection(held_connection(before["address"].as_str().unwrap(), 1));
    let Bench {
        home,
        server,
        client,
        ..
    } = bench;
    drop(client);
    server.stop();
    let server = open(home.path()).unwrap();
    server.worker().restore_sessions(
        paneflow_serve::surface_types::Restored::DrawnByTheServer,
        || (),
    );
    let mut client = Client::connect(
        &paneflow_home::host_endpoint_path(home.path()),
        "reopened-tunnel",
    )
    .unwrap();
    let deadline = Instant::now() + WAIT;
    let after = loop {
        match client.call(
            "surface.call",
            json!({"surface_id":surface,"method":"info","args":{}}),
            WAIT,
        ) {
            Ok(info) => break info,
            Err(error) => {
                assert!(
                    Instant::now() < deadline,
                    "the listener did not resume: {error}; layout: {:?}; surface: {:?}",
                    server.worker().layout.snapshot(),
                    client.call("surface.describe", json!({"surface_id":surface}), WAIT)
                );
                thread::sleep(Duration::from_millis(50));
            }
        }
    };
    assert_eq!(after["address"], before["address"]);
    end_connection(held_connection(after["address"].as_str().unwrap(), 2));
    echo.join().unwrap();
    drop(client);
    server.stop();
}

#[test]
fn dial_streams_without_the_owner_or_connection_key_are_refused() {
    let mut bench = Bench::new();
    let target = TcpListener::bind("127.0.0.1:0").unwrap();
    let surface = bench.tunnel(
        "tunnel.dial",
        json!({"port":target.local_addr().unwrap().port()}),
    );
    assert!(bench.info(&surface)["last_owner"].is_string());
    let endpoint = paneflow_home::host_endpoint_path(bench.home.path());
    let mut caller = Client::connect(&endpoint, "not-the-owner").unwrap();
    let grant = ok(
        &mut caller,
        "data.connect",
        json!({"surface_id":surface,"ref":"conn:unrelated","subprotocol":BYTES_SUBPROTOCOL}),
    );
    let ticket = Ticket::decode(grant["ticket"].as_str().unwrap()).unwrap();
    let stream = bytes::open(&endpoint, BYTES_SUBPROTOCOL, ticket, WAIT).unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(code) = stream.ended() {
            assert_eq!(code, EndCode::Policy);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the forbidden stream was not ended"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_listen_owner_receives_a_connection_request_and_answers_only_that_reference() {
    let mut bench = Bench::new();
    let endpoint = paneflow_home::host_endpoint_path(bench.home.path());
    let mut follower = Client::connect(&endpoint, "tunnel-observer").unwrap();
    ok(
        &mut follower,
        "events.follow",
        json!({"types":["surface.emitted"],"workspace_id":bench.workspace}),
    );
    let surface = bench.tunnel("tunnel.listen", json!({"port":0}));
    let information = bench.info(&surface);
    let mut socket = TcpStream::connect(information["address"].as_str().unwrap()).unwrap();
    socket.set_read_timeout(Some(WAIT)).unwrap();
    let deadline = Instant::now() + WAIT;
    let reference = loop {
        let frame = follower.frame(WAIT).unwrap();
        if frame["type"] == "surface.emitted" && frame["surface_id"] == surface {
            let request = &frame["data"];
            assert_eq!(request["name"], "connection_requested", "{frame}");
            assert_eq!(request["payload"]["client"], information["last_owner"]);
            assert_eq!(
                request["payload"]["peer"],
                socket.local_addr().unwrap().to_string()
            );
            break request["payload"]["ref"].as_str().unwrap().to_string();
        }
        assert!(
            Instant::now() < deadline,
            "the listener did not announce its accepted connection: {frame}"
        );
    };
    let grant = ok(
        &mut bench.client,
        "data.connect",
        json!({"surface_id":surface,"ref":reference,"subprotocol":BYTES_SUBPROTOCOL}),
    );
    let bytes = bytes::open(
        &endpoint,
        BYTES_SUBPROTOCOL,
        Ticket::decode(grant["ticket"].as_str().unwrap()).unwrap(),
        WAIT,
    )
    .unwrap();
    socket.write_all(b"near").unwrap();
    socket.shutdown(Shutdown::Write).unwrap();
    let mut seen = Vec::new();
    (&bytes).read_to_end(&mut seen).unwrap();
    assert_eq!(seen, b"near");
    bytes.write_all(b"far").unwrap();
    bytes.finish_writing();
    seen.clear();
    socket.read_to_end(&mut seen).unwrap();
    assert_eq!(seen, b"far");
}

#[test]
fn a_listener_refuses_a_connection_when_its_client_owner_has_left() {
    let mut bench = Bench::new();
    let surface = bench.tunnel("tunnel.listen", json!({"port":0}));
    let address = bench.info(&surface)["address"]
        .as_str()
        .unwrap()
        .to_string();
    let replacement = Client::connect(
        &paneflow_home::host_endpoint_path(bench.home.path()),
        "new-observer",
    )
    .unwrap();
    drop(std::mem::replace(&mut bench.client, replacement));
    let _socket = TcpStream::connect(address).unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        let info = bench.info(&surface);
        if info["error"].is_string() {
            assert_eq!(info["error"], "The tunnel has no connected owner.");
            assert_eq!(info["connections"], 0);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the former owner's connection was left pending: {info}"
        );
        thread::sleep(Duration::from_millis(40));
    }
}

#[test]
fn closing_removes_only_the_peer_created_for_the_forward() {
    let (mut near, mut far) = (Bench::new(), Bench::new());
    let host = near.records(&far);
    let access = uuid::Uuid::new_v4().simple().to_string();
    let manual_access = uuid::Uuid::new_v4().simple().to_string();
    let dial = far.tunnel("tunnel.dial", json!({"port":9,"access":access}));
    let manual = far.tunnel("tunnel.dial", json!({"port":9,"access":manual_access}));
    let selected = near.tunnel(
        "tunnel.listen",
        json!({"port":0,"remote_host":host,"remote_surface":manual,"access":manual_access}),
    );
    near.close(&selected);
    assert_eq!(far.info(&manual)["state"], "ready");
    let managed = near.tunnel("tunnel.listen", json!({"port":0,"remote_host":host,"remote_surface":dial,"access":access,"retire_remote":true}));
    let mut near = near.restart();
    assert_eq!(
        far.info(&dial)["state"],
        "ready",
        "a normal restart must leave the paired dial surface in place"
    );
    let restored = Instant::now() + WAIT;
    loop {
        if near
            .client
            .call(
                "surface.call",
                json!({"surface_id":managed,"method":"info"}),
                WAIT,
            )
            .is_ok_and(|info| info["state"] == "ready")
        {
            break;
        }
        assert!(
            Instant::now() < restored,
            "the provisioned listener did not resume"
        );
        thread::sleep(Duration::from_millis(40));
    }
    near.close(&managed);
    let deadline = Instant::now() + WAIT;
    loop {
        let listed = ok(
            &mut far.client,
            "workspace.list_surfaces",
            json!({"workspace_id":far.workspace}),
        );
        if !listed["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["surface_id"] == dial)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the provisioned end was left running: {listed}"
        );
        thread::sleep(Duration::from_millis(40));
    }
    assert_eq!(far.info(&manual)["state"], "ready");
    let denied = far
        .client
        .call(
            "surface.call",
            json!({"surface_id":manual,"method":"retire","args":{"access":access}}),
            WAIT,
        )
        .unwrap_err();
    assert_eq!(denied["code"], "bad_request");
}

#[cfg(unix)]
#[test]
fn a_unix_listener_publishes_owner_only_permissions_and_removes_its_socket() {
    use std::os::unix::fs::PermissionsExt;
    let mut bench = Bench::new();
    let path = bench.home.path().join("private").join("socket");
    let (target, echo) = echo(1);
    let surface = bench.tunnel(
        "tunnel.listen",
        json!({"path":path,"client_target":target.to_string()}),
    );
    assert_eq!(bench.info(&surface)["requested_path"], json!(path));
    assert_eq!(
        std::fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let mut socket = std::os::unix::net::UnixStream::connect(&path).unwrap();
    socket.set_read_timeout(Some(WAIT)).unwrap();
    writeln!(socket, "private").unwrap();
    socket.shutdown(Shutdown::Write).unwrap();
    let mut reply = String::new();
    socket.read_to_string(&mut reply).unwrap();
    assert_eq!(reply, "reply private\n");
    bench.close(&surface);
    let deadline = Instant::now() + WAIT;
    while path.exists() {
        assert!(
            Instant::now() < deadline,
            "the socket remained after closing the tunnel"
        );
        thread::sleep(Duration::from_millis(10));
    }
    echo.join().unwrap();
}

#[cfg(windows)]
#[test]
fn opening_a_tunnel_leaves_the_only_connection_of_its_pipe_to_the_first_client() {
    use interprocess::local_socket::prelude::*;

    let mut bench = Bench::new();
    let elsewhere = tempfile::tempdir().unwrap();
    let pipe = paneflow_home::host_endpoint_path(elsewhere.path());
    let listener = paneflow_host::server::bind_owner_only(&pipe, "one-shot").unwrap();
    let service = thread::spawn(move || {
        let mut client =
            paneflow_wire::Duplex::accepted(listener.accept().unwrap(), Vec::new()).unwrap();
        drop(listener);
        let mut request = [0; 7];
        let asked = client
            .recv_half()
            .recv(&mut request, Instant::now() + WAIT)
            .unwrap_or_default();
        client.send_half().send_all(b"answer", WAIT).ok();
        String::from_utf8_lossy(&request[..asked]).into_owned()
    });

    bench.tunnel("tunnel.dial", json!({"path":pipe}));
    let surface = bench.tunnel("tunnel.listen", json!({"client_target":pipe}));
    let address = bench.info(&surface)["address"].as_str().unwrap().to_owned();
    let mut client = TcpStream::connect(address).unwrap();
    client.set_read_timeout(Some(WAIT)).unwrap();
    client.write_all(b"request").unwrap();
    let mut reply = [0; 6];
    let answered = client.read_exact(&mut reply);

    let asked = service.join().unwrap();
    assert_eq!(asked, "request", "{answered:?}");
    answered.unwrap();
    assert_eq!(&reply, b"answer");
}

#[cfg(unix)]
#[test]
fn a_dial_tunnel_routes_its_owner_to_the_requested_unix_socket() {
    let mut bench = Bench::new();
    let path = bench.home.path().join("dial.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let service = thread::spawn(move || {
        let (mut client, _) = listener.accept().unwrap();
        client.set_read_timeout(Some(WAIT)).unwrap();
        let mut request = Vec::new();
        client.read_to_end(&mut request).unwrap();
        assert_eq!(request, b"request");
        client.write_all(b"socket answer").unwrap();
    });
    let surface = bench.tunnel("tunnel.dial", json!({"path":path}));
    let info = bench.info(&surface);
    assert_eq!(info["target"], json!(path));
    assert_eq!(info["requested_path"], json!(path));
    let grant = ok(
        &mut bench.client,
        "data.connect",
        json!({"surface_id":surface,"ref":"conn:socket","subprotocol":BYTES_SUBPROTOCOL}),
    );
    let bytes = bytes::open(
        &paneflow_home::host_endpoint_path(bench.home.path()),
        BYTES_SUBPROTOCOL,
        Ticket::decode(grant["ticket"].as_str().unwrap()).unwrap(),
        WAIT,
    )
    .unwrap();
    bytes.write_all(b"request").unwrap();
    bytes.finish_writing();
    let mut reply = Vec::new();
    (&bytes).read_to_end(&mut reply).unwrap();
    assert_eq!(reply, b"socket answer");
    service.join().unwrap();
}
