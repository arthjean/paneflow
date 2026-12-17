use std::io;
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use paneflow_wire::{Duplex, FrontDoor, http::Head};
use serde::Deserialize;

use super::{ConnectionGuard, MAX_CONNECTIONS, RemoteAccess, SessionHost, remote_front_door};

#[derive(Default, Deserialize)]
#[serde(default)]
struct Config {
    server: Server,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Server {
    listen: Vec<String>,
    allow_anonymous: bool,
    allowed_origins: Vec<String>,
}

fn address(url: &str, allow_anonymous: bool) -> Result<SocketAddr, &'static str> {
    let addr = url
        .strip_prefix("tcp://")
        .and_then(|s| s.parse::<SocketAddr>().ok())
        .ok_or("expected tcp://<loopback IP>:<port>")?;
    if !addr.ip().is_loopback() {
        return Err("only loopback addresses are allowed");
    }
    if !allow_anonymous {
        return Err("server.allow_anonymous must be true because TCP cannot identify local users");
    }
    Ok(addr)
}

fn admits(head: &Head, authority: &str, allowed: &[String]) -> bool {
    let mut host = false;
    let mut origin = false;
    for (name, value) in &head.headers {
        if name.eq_ignore_ascii_case("host") {
            if host || value != authority {
                return false;
            }
            host = true;
        } else if name.eq_ignore_ascii_case("origin") {
            if origin || value.is_empty() || value == "null" || !allowed.contains(value) {
                return false;
            }
            origin = true;
        }
    }
    host
}

pub(super) fn start(
    host: &Arc<SessionHost>,
    shutdown: &Arc<AtomicBool>,
) -> Vec<(SocketAddr, thread::JoinHandle<()>)> {
    let path = host.home().join("paneflow.json");
    let config = paneflow_config::loader::read_config_string(&path).and_then(|contents| {
        Ok(serde_json::from_str::<Config>(
            contents.as_deref().unwrap_or("{}"),
        )?)
    });
    let server = match config {
        Ok(config) => config.server,
        Err(error) => {
            log::warn!("server.listen disabled: {error}");
            return Vec::new();
        }
    };
    let active = Arc::new(AtomicUsize::new(0));
    let allowed = Arc::new(server.allowed_origins);
    let mut handles = Vec::new();
    for url in server.listen {
        let addr = match address(&url, server.allow_anonymous) {
            Ok(addr) => addr,
            Err(reason) => {
                log::warn!("server.listen refused {url:?}: {reason}");
                continue;
            }
        };
        let access = RemoteAccess::anonymous();
        let door = remote_front_door(host.clone(), shutdown.clone(), access.clone());
        match listen(
            addr,
            door,
            allowed.clone(),
            active.clone(),
            shutdown.clone(),
            access,
        ) {
            Ok(handle) => handles.push(handle),
            Err(error) => log::warn!("server.listen failed for {addr}: {error}"),
        }
    }
    handles
}

fn listen(
    addr: SocketAddr,
    door: FrontDoor,
    allowed: Arc<Vec<String>>,
    active: Arc<AtomicUsize>,
    shutdown: Arc<AtomicBool>,
    access: RemoteAccess,
) -> io::Result<(SocketAddr, thread::JoinHandle<()>)> {
    let listener = TcpListener::bind(addr)?;
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;
    let handle = thread::Builder::new()
        .name("paneflow-loopback".into())
        .spawn(move || {
            let authority = Arc::new(addr.to_string());
            while !shutdown.load(Ordering::Acquire) {
                let (stream, peer) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(error) => {
                        if error.kind() != io::ErrorKind::WouldBlock {
                            log::warn!("server.listen accept failed: {error}");
                        }
                        thread::park_timeout(Duration::from_millis(20));
                        continue;
                    }
                };
                if !peer.ip().is_loopback() {
                    continue;
                }
                let Some(guard) = ConnectionGuard::try_acquire(active.clone(), MAX_CONNECTIONS)
                else {
                    continue;
                };
                let allowed = allowed.clone();
                let authority = authority.clone();
                let door = door.clone();
                if let Err(error) =
                    thread::Builder::new()
                        .name("paneflow-tcp".into())
                        .spawn(move || {
                            let _guard = guard;
                            if stream.set_nonblocking(false).is_ok() {
                                let _ = stream.set_nodelay(true);
                                door.serve_if(Duplex::remote(stream), |head| {
                                    admits(head, &authority, &allowed)
                                });
                            }
                        })
                {
                    log::warn!("server.listen cannot start connection: {error}");
                }
            }
            access.revoke();
        })?;
    log::info!("server.listen accepting anonymous clients at {addr}");
    Ok((addr, handle))
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpStream;

    use paneflow_wire::client::{Control, Opened, hello};
    use paneflow_wire::{CONTROL_PATH, CONTROL_SUBPROTOCOL, Endpoint};
    use serde_json::json;

    use super::*;
    use crate::server::{METHOD_WHOAMI, tests::test_endpoint};

    const WAIT: Duration = Duration::from_secs(10);

    #[test]
    fn only_explicit_anonymous_loopback_can_bind() {
        assert!(address("tcp://[::1]:8000", true).is_ok());
        assert!(
            address("tcp://127.0.0.1:8000", false)
                .unwrap_err()
                .contains("allow_anonymous")
        );
        for url in [
            "tcp://0.0.0.0:8000",
            "tcp://[::]:8000",
            "tcp://192.0.2.1:8000",
            "tcp://localhost:8000",
            "ws://127.0.0.1:8000",
        ] {
            assert!(address(url, true).is_err());
        }
    }

    fn handshake(addr: SocketAddr, headers: &str) -> String {
        let mut stream = TcpStream::connect_timeout(&addr, WAIT).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        write!(stream, "GET {CONTROL_PATH} HTTP/1.1\r\n{headers}Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: {CONTROL_SUBPROTOCOL}\r\n\r\n").unwrap();
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).unwrap();
        line
    }

    #[test]
    fn listener_checks_the_handshake_and_never_grants_window_access() {
        let home = tempfile::tempdir().unwrap();
        let host = SessionHost::open(
            home.path(),
            &test_endpoint(home.path()),
            crate::HostTimings::default(),
        )
        .unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));
        assert!(start(&host, &shutdown).is_empty());
        let path = home.path().join("paneflow.json");
        let mut config = json!({"server": {
            "listen": ["tcp://127.0.0.1:0"],
            "allowed_origins": ["null", "https://example.test"]
        }});
        std::fs::write(&path, config.to_string()).unwrap();
        assert!(start(&host, &shutdown).is_empty());
        config["server"]["allow_anonymous"] = json!(true);
        std::fs::write(&path, config.to_string()).unwrap();
        let (addr, handle) = start(&host, &shutdown).pop().unwrap();
        let host = format!("Host: {addr}\r\n");
        for headers in [
            String::new(),
            "Host: foreign.test\r\n".to_owned(),
            format!("{host}{host}"),
            format!("{host}Origin: null\r\n"),
            format!("{host}Origin: https://example.test.evil\r\n"),
            format!("{host}Origin: https://example.test\r\noRigin: null\r\n"),
        ] {
            assert_eq!(handshake(addr, &headers), "HTTP/1.1 403 Forbidden\r\n");
        }
        assert!(
            handshake(addr, &format!("{host}Origin: https://example.test\r\n"))
                .starts_with("HTTP/1.1 101 ")
        );
        let mut request = hello(1, 1, None);
        request["client"]["kind"] = json!("app");
        let endpoint = Endpoint::websocket(&addr.to_string(), addr).unwrap();
        let Opened::Welcome(mut client) = Control::open(endpoint, &request, WAIT).unwrap() else {
            panic!("expected welcome");
        };
        let who = client.call(METHOD_WHOAMI, json!({})).unwrap();
        assert_eq!(who["payload"]["principal"], "external");
        shutdown.store(true, Ordering::Release);
        handle.join().unwrap();
        assert!(TcpStream::connect_timeout(&addr, WAIT).is_err());
    }
}
