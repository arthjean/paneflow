use std::collections::HashMap;
use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use paneflow_api::Principal;
use paneflow_api::authorize::{PLACED_AGAIN_ON_THE_NEXT_CALL, REASON_UNVERIFIED_CALLER};
use paneflow_api::methods::server::{self, ListenerStatus, Transport};
use paneflow_peer::{Membership, PeerIdentity, PeerRead};
use paneflow_wire::control::{CALL_PATH, CONTROL_PATH};
use paneflow_wire::http::{Head, refused_by_listener};
use paneflow_wire::{ApiError, Duplex, ErrorCode, FrontDoor, tailnet, transport::TcpLink};
use serde::Deserialize;

use super::identity::{of_network_program, of_tailnet_device};
use super::network::Network;
use super::options::{OriginPattern, ServeOptions, refused};
use super::{
    ConnectionGuard, MAX_CONNECTIONS, Placed, RemoteAccess, SessionHost, classify_read,
    remote_front_door,
};
use crate::host::{Acquaintance, PEER_LAUNCH_SETTLE_DEADLINE, Placement};
use crate::protocol::ClientHello;

const SECOND_LOOK_DELAY: Duration = Duration::from_millis(50);
const NETWORK_CLIENT: &str = "paneflow-network";
const WHO_MAY_USE_THE_LISTENER: &str = "any program of this computer may use this listener";
const UNIDENTIFIED_PROGRAM: &str = "the server cannot tell which program of this computer opened this network connection, and its log says why; use the paneflow command or the local endpoint";
const UNDECIDED_PROGRAM: &str = "the server cannot tell yet whether the program that opened this network connection belongs to a pane that is still starting; connect again in a moment";
const OWN_TAILNET_PROGRAM: &str = "the tailnet address serves other devices, not the programs of this computer; use the paneflow command or the local endpoint";
const WARNING_INTERVAL: Duration = Duration::from_secs(60);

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
    tailnet: Tailnet,
    pairing: Pairing,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Pairing {
    listen: Vec<String>,
    relay: serde_json::Value,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Tailnet {
    enabled: bool,
    port: Option<u16>,
}

impl Tailnet {
    fn listener(
        &self,
        network: &Network,
        options: &ServeOptions,
    ) -> io::Result<Option<(u16, Admission)>> {
        if !self.enabled {
            return Ok(None);
        }
        network.allowed()?;
        let port = self
            .port
            .filter(|p| *p != 0)
            .ok_or_else(|| io::Error::other("server.tailnet.port must be set to a nonzero port"))?;
        let access = if options.tailnet_allow_identified {
            tailnet::Access::Identified
        } else {
            tailnet::Access::Owner
        };
        let socket = options
            .tailscaled_socket
            .clone()
            .unwrap_or_else(|| tailnet::SOCKET.into());
        if !tailnet::local_api_path(&socket) {
            return Err(io::Error::other(
                "--tailscaled-socket must name a local socket",
            ));
        }
        let node = tailnet::Node::local(&socket, access)?;
        Ok(Some((
            port,
            Admission::Tailnet {
                node,
                socket,
                access,
            },
        )))
    }
}

enum Admission {
    Loopback,
    Tailnet {
        node: tailnet::Node,
        socket: PathBuf,
        access: tailnet::Access,
    },
}

struct Listener {
    host: Arc<SessionHost>,
    shutdown: Arc<AtomicBool>,
    allowed: Vec<OriginPattern>,
    admission: Admission,
    grants: Mutex<HashMap<String, (RemoteAccess, FrontDoor)>>,
    warnings: Warnings,
}

enum Unnamed {
    PaneHidesItsFiles(String),
    Unread(String),
    Undecided(String),
}

impl Unnamed {
    fn unverified(reason: String, undecided: bool) -> Self {
        if undecided {
            Self::Undecided(reason)
        } else {
            Self::Unread(reason)
        }
    }
}

impl From<String> for Unnamed {
    fn from(reason: String) -> Self {
        Self::Unread(reason)
    }
}

#[derive(Default)]
struct Warnings {
    hidden_files: Mutex<Option<Instant>>,
    unread: Mutex<Option<Instant>>,
    undecided: Mutex<Option<Instant>>,
}

impl Warnings {
    fn due(&self, unnamed: &Unnamed, now: Instant) -> bool {
        let last = match unnamed {
            Unnamed::PaneHidesItsFiles(_) => &self.hidden_files,
            Unnamed::Unread(_) => &self.unread,
            Unnamed::Undecided(_) => &self.undecided,
        };
        let mut last = last.lock().unwrap_or_else(PoisonError::into_inner);
        let due = last.is_none_or(|last| now.saturating_duration_since(last) >= WARNING_INTERVAL);
        if due {
            *last = Some(now);
        }
        due
    }

    fn report(&self, unnamed: &Unnamed) {
        let (Unnamed::PaneHidesItsFiles(reason)
        | Unnamed::Unread(reason)
        | Unnamed::Undecided(reason)) = unnamed;
        if self.due(unnamed, Instant::now()) {
            log::warn!("a network connection from this computer is refused: {reason}");
        }
    }
}

fn named_program(
    host: &SessionHost,
    client: SocketAddr,
    server: SocketAddr,
) -> Result<(Principal, Option<PeerIdentity>), Unnamed> {
    let started = Instant::now();
    let peers = paneflow_peer::read_tcp_peers(client, server)?;
    let hello = ClientHello::control(NETWORK_CLIENT);
    let mut unverified = None;
    let only_one = peers.holders.len() == 1;
    let mut program = None;
    for holder in peers.holders {
        let read = PeerRead::Identified(holder);
        let Placed {
            principal,
            undecided,
        } = classify_read(host, &read, &hello, started);
        if let PeerRead::Identified(holder) = read
            && only_one
        {
            program = Some(holder);
        }
        match principal {
            Principal::Pane { .. } => return Ok((principal, program)),
            Principal::Unverified { reason }
                if !undecided || !matches!(unverified, Some(Unnamed::Unread(_))) =>
            {
                unverified = Some(Unnamed::unverified(reason, undecided));
            }
            _ => {}
        }
    }
    if let Some(unnamed) = unverified {
        return Err(unnamed);
    }
    for hidden in peers.hidden {
        let patience = PEER_LAUNCH_SETTLE_DEADLINE.saturating_sub(started.elapsed());
        let Placement {
            membership,
            undecided,
        } = host.place_peer(
            hidden.pid,
            hidden.started_at,
            patience,
            Acquaintance::Stranger,
        );
        match membership {
            Membership::NotInPane => {}
            Membership::Stale => {
                return Err(Unnamed::Unread(format!(
                    "process {} ({:?}) hides its files and its first thread has ended, so its pane cannot be read",
                    hidden.pid,
                    hidden.name.unwrap_or_default()
                )));
            }
            Membership::Pane { session, .. } => {
                return Err(Unnamed::PaneHidesItsFiles(format!(
                    "process {} ({:?}) of pane {session} hides its files, so it could share this connection unseen; it blocks every program outside the panes until it ends",
                    hidden.pid,
                    hidden.name.unwrap_or_default()
                )));
            }
            Membership::Unverified { reason } => {
                return Err(Unnamed::unverified(reason, undecided));
            }
        }
    }
    Ok((Principal::External, program))
}

fn program_of_this_machine(
    host: &SessionHost,
    warnings: &Warnings,
    ends: io::Result<(SocketAddr, SocketAddr)>,
) -> (Placed, Option<PeerIdentity>) {
    let named = ends
        .map_err(|error| Unnamed::Unread(error.to_string()))
        .and_then(|(client, server)| {
            named_program(host, client, server).or_else(|_| {
                thread::sleep(SECOND_LOOK_DELAY);
                named_program(host, client, server)
            })
        });
    match named {
        Ok((principal, program)) => (
            Placed {
                principal,
                undecided: false,
            },
            program,
        ),
        Err(unnamed) => {
            warnings.report(&unnamed);
            let undecided = matches!(unnamed, Unnamed::Undecided(_));
            let reason = if undecided {
                UNDECIDED_PROGRAM
            } else {
                UNIDENTIFIED_PROGRAM
            };
            (
                Placed {
                    principal: Principal::Unverified {
                        reason: reason.into(),
                    },
                    undecided,
                },
                None,
            )
        }
    }
}

fn try_again_once_placed() -> ApiError {
    ApiError::new(ErrorCode::Refused, UNDECIDED_PROGRAM)
        .with_status(503)
        .with_data(Some(serde_json::json!({
            "reason": REASON_UNVERIFIED_CALLER,
            PLACED_AGAIN_ON_THE_NEXT_CALL: true,
        })))
}

impl Listener {
    fn serve(&self, addr: SocketAddr, peer: SocketAddr, stream: TcpStream) {
        let ends = stream
            .peer_addr()
            .and_then(|client| Ok((client, stream.local_addr()?)));
        let Ok(link) = TcpLink::new(stream) else {
            return;
        };
        let device = match &self.admission {
            Admission::Loopback => peer.ip().is_loopback().then_some(tailnet::Caller::ThisNode),
            Admission::Tailnet {
                node,
                socket,
                access,
            } => node.caller(socket, peer, *access),
        };
        let mut undecided = false;
        let (grant, access, identity) = match device {
            None => {
                FrontDoor::new(Default::default()).serve_if(Duplex::remote(link), |_| false);
                return;
            }
            Some(tailnet::Caller::Device(device))
                if !paneflow_peer::is_address_of_this_machine(peer.ip()) =>
            {
                (
                    format!("device:{}", device.id),
                    RemoteAccess::tailnet(&device.id),
                    of_tailnet_device(device, peer),
                )
            }
            Some(_) => {
                let (placed, program) = program_of_this_machine(&self.host, &self.warnings, ends);
                let transport = match self.admission {
                    Admission::Loopback => Transport::Tcp,
                    Admission::Tailnet { .. } => Transport::Tailnet,
                };
                let principal = match (&self.admission, placed.principal) {
                    (Admission::Loopback, principal) => {
                        undecided = placed.undecided;
                        principal
                    }
                    (_, principal @ Principal::Pane { .. }) => principal,
                    (Admission::Tailnet { .. }, _) => Principal::Unverified {
                        reason: OWN_TAILNET_PROGRAM.into(),
                    },
                };
                (
                    format!("local:{}", principal.whoami_value()),
                    if undecided {
                        RemoteAccess::undecided(principal)
                    } else {
                        RemoteAccess::program_of_this_machine(principal)
                    },
                    of_network_program(program.as_ref(), transport, peer),
                )
            }
        };
        let duplex = Duplex::remote_from(link, identity);
        let door = {
            let mut grants = self.grants.lock().unwrap_or_else(PoisonError::into_inner);
            if self.shutdown.load(Ordering::Acquire) {
                return;
            }
            grants
                .entry(grant)
                .or_insert_with(|| {
                    let door =
                        remote_front_door(self.host.clone(), self.shutdown.clone(), access.clone());
                    (access, door)
                })
                .1
                .clone()
        };
        door.serve_unless(duplex, |head| {
            let admitted = match &self.admission {
                Admission::Loopback => admits(head, &addr.to_string(), &self.allowed),
                Admission::Tailnet { node, .. } => node
                    .names()
                    .any(|name| admits(head, &format!("{name}:{}", addr.port()), &self.allowed)),
            };
            if !admitted {
                Some(refused_by_listener())
            } else {
                (undecided && matches!(head.path.as_str(), CONTROL_PATH | CALL_PATH))
                    .then(try_again_once_placed)
            }
        });
    }

    fn revoke(&self) {
        for (_, (access, _)) in self
            .grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
        {
            access.revoke();
        }
    }
}

fn address(url: &str, allow_anonymous: bool) -> Result<SocketAddr, String> {
    let addr = url
        .strip_prefix("tcp://")
        .and_then(|s| s.parse::<SocketAddr>().ok())
        .ok_or("expected tcp://<loopback IP>:<port>")?;
    if !addr.ip().is_loopback() {
        return Err("only loopback addresses are allowed".into());
    }
    if !allow_anonymous {
        return Err(format!(
            "server.allow_anonymous or --allow-anonymous must be set: {WHO_MAY_USE_THE_LISTENER}"
        ));
    }
    Ok(addr)
}

fn admits(head: &Head, authority: &str, allowed: &[OriginPattern]) -> bool {
    let mut host = false;
    let mut origin = false;
    for (name, value) in &head.headers {
        if name.eq_ignore_ascii_case("host") {
            if host || !value.eq_ignore_ascii_case(authority) {
                return false;
            }
            host = true;
        } else if name.eq_ignore_ascii_case("origin") {
            if origin
                || value.is_empty()
                || value == "null"
                || !allowed.iter().any(|pattern| pattern.admits(value))
            {
                return false;
            }
            origin = true;
        }
    }
    host
}

fn configured(home: &Path, options: &ServeOptions) -> Server {
    let path = paneflow_home::config_path_in(home);
    let config = paneflow_config::loader::read_config_string(&path).and_then(|contents| {
        Ok(serde_json::from_str::<Config>(
            contents.as_deref().unwrap_or("{}"),
        )?)
    });
    let mut server = config.map_or_else(
        |error| {
            log::warn!("server.listen disabled: {error}");
            Server::default()
        },
        |config| config.server,
    );
    server.allow_anonymous |= options.allow_anonymous;
    server
}

pub(super) fn refuse_a_network(home: &Path, options: &ServeOptions) -> io::Result<()> {
    let server = configured(home, options);
    let asked = if !options.listen.is_empty() {
        "--extra-listen"
    } else if !server.listen.is_empty() {
        "server.listen in paneflow.json"
    } else if server.tailnet.enabled {
        "server.tailnet in paneflow.json"
    } else if options.tailscale.is_some() {
        "--tailscale"
    } else if !server.pairing.listen.is_empty() {
        "server.pairing.listen in paneflow.json"
    } else if server
        .pairing
        .relay
        .as_str()
        .is_some_and(|relay| !relay.is_empty())
    {
        "server.pairing.relay in paneflow.json"
    } else {
        return Ok(());
    };
    Err(refused(format!(
        "{asked} cannot be used with --elevated: a server that keeps administrator rights listens only on its named pipe, where Windows keeps ordinary programs out"
    )))
}

pub(super) struct Requested {
    url: String,
    socket: TcpListener,
}

pub(super) fn bind_requested(
    network: &Network,
    home: &Path,
    options: &ServeOptions,
) -> io::Result<Vec<Requested>> {
    if options.listen.is_empty() {
        return Ok(Vec::new());
    }
    let allow_anonymous = configured(home, options).allow_anonymous;
    options
        .listen
        .iter()
        .filter(|url| paneflow_api::methods::hosts::network_plugin(url).is_none())
        .map(|url| {
            let addr = address(url, allow_anonymous)
                .map_err(|reason| refused(format!("--extra-listen {url}: {reason}")))?;
            let socket = network.listen(addr).map_err(|error| {
                io::Error::new(error.kind(), format!("cannot listen on {url}: {error}"))
            })?;
            Ok(Requested {
                url: url.clone(),
                socket,
            })
        })
        .collect()
}

pub(super) fn start(
    host: &Arc<SessionHost>,
    shutdown: &Arc<AtomicBool>,
    options: &ServeOptions,
    requested: Vec<Requested>,
) -> Vec<(SocketAddr, thread::JoinHandle<()>)> {
    let server = configured(host.home(), options);
    let mut allowed = options.allowed_origins.clone();
    for pattern in &server.allowed_origins {
        match pattern.parse() {
            Ok(pattern) => allowed.push(pattern),
            Err(reason) => log::warn!("server.allowed_origins: {reason}"),
        }
    }
    let shared = host.control_shared();
    let plugins: Vec<_> = options
        .listen
        .iter()
        .chain(&server.listen)
        .filter(|url| paneflow_api::methods::hosts::network_plugin(url).is_some())
        .cloned()
        .collect();
    shared.network_plugins.configure(host, &plugins);
    let active = Arc::new(AtomicUsize::new(0));
    let make_listener = |admission| {
        Arc::new(Listener {
            host: host.clone(),
            shutdown: shutdown.clone(),
            allowed: allowed.clone(),
            admission,
            grants: Mutex::default(),
            warnings: Warnings::default(),
        })
    };
    let mut handles = Vec::new();
    let mut loopback = requested;
    for url in server.listen {
        if paneflow_api::methods::hosts::network_plugin(&url).is_some() {
            continue;
        }
        let bound = address(&url, server.allow_anonymous).and_then(|addr| {
            shared
                .network
                .listen(addr)
                .map_err(|error| error.to_string())
        });
        match bound {
            Ok(socket) => loopback.push(Requested { url, socket }),
            Err(reason) => log::warn!("server.listen refused {url:?}: {reason}"),
        }
    }
    for Requested { url, socket } in loopback {
        match listen(socket, make_listener(Admission::Loopback), active.clone()) {
            Ok(handle) => {
                log::warn!("server.listen at {}: {WHO_MAY_USE_THE_LISTENER}", handle.0);
                shared.listens(ListenerStatus {
                    endpoint: url,
                    addresses: vec![handle.0.to_string()],
                    transport: Transport::Tcp,
                    admission: server::Admission::Anonymous,
                    primary: false,
                });
                handles.push(handle);
            }
            Err(error) => log::warn!("server.listen failed for {url}: {error}"),
        }
    }
    match server.tailnet.listener(&shared.network, options) {
        Ok(Some((port, admission))) => {
            let policy = make_listener(admission);
            let mut addresses = Vec::new();
            if let Admission::Tailnet { node, access, .. } = &policy.admission {
                for ip in node.addresses() {
                    let addr = SocketAddr::new(ip, port);
                    match shared
                        .network
                        .listen(addr)
                        .and_then(|socket| listen(socket, policy.clone(), active.clone()))
                    {
                        Ok(handle) => {
                            addresses.push(handle.0.to_string());
                            handles.push(handle);
                        }
                        Err(error) => log::warn!("server.tailnet failed for {addr}: {error}"),
                    }
                }
                if !addresses.is_empty() {
                    shared.listens(ListenerStatus {
                        endpoint: format!("tailnet:{port}"),
                        addresses,
                        transport: Transport::Tailnet,
                        admission: match access {
                            tailnet::Access::Owner => server::Admission::TailnetOwner,
                            tailnet::Access::Identified => server::Admission::TailnetIdentified,
                        },
                        primary: false,
                    });
                }
            }
        }
        Ok(None) => {}
        Err(error) => log::warn!("server.tailnet disabled: {error}"),
    }
    handles
}

pub(super) fn plugin_refusal(head: &Head, authority: Option<&str>) -> Option<ApiError> {
    let allowed = admits(head, "network.invalid", &[])
        || authority.is_some_and(|host| {
            admits(head, host, &[]) || admits(head, &format!("{host}:443"), &[])
        });
    (!allowed).then(refused_by_listener)
}

fn listen(
    listener: TcpListener,
    policy: Arc<Listener>,
    active: Arc<AtomicUsize>,
) -> io::Result<(SocketAddr, thread::JoinHandle<()>)> {
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;
    let handle = thread::Builder::new()
        .name("paneflow-listener".into())
        .spawn(move || {
            while !policy.shutdown.load(Ordering::Acquire) {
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
                let Some(guard) = ConnectionGuard::try_acquire(active.clone(), MAX_CONNECTIONS)
                else {
                    continue;
                };
                let policy = policy.clone();
                if let Err(error) =
                    thread::Builder::new()
                        .name("paneflow-tcp".into())
                        .spawn(move || {
                            let _guard = guard;
                            let _ = stream.set_nodelay(true);
                            policy.serve(addr, peer, stream);
                        })
                {
                    log::warn!("server.listen cannot start connection: {error}");
                }
            }
            policy.revoke();
        })?;
    log::info!("server listening at {addr}");
    Ok((addr, handle))
}

#[cfg(test)]
mod tests {
    use paneflow_wire::client::{Control, Opened, hello};
    use paneflow_wire::{CONTROL_PATH, CONTROL_SUBPROTOCOL, Endpoint};
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};

    use super::*;
    use crate::server::{METHOD_WHOAMI, tests::test_endpoint};

    const WAIT: Duration = Duration::from_secs(10);

    #[test]
    fn the_public_schema_offers_every_setting_the_server_reads() {
        fn offered(schema: &serde_json::Value) -> Option<serde_json::Value> {
            let properties = schema["properties"].as_object()?;
            assert_eq!(schema["additionalProperties"], false);
            Some(
                properties
                    .iter()
                    .map(|(name, value)| {
                        let inner = offered(value).unwrap_or(serde_json::Value::Null);
                        (name.clone(), inner)
                    })
                    .collect(),
            )
        }
        let schema: serde_json::Value =
            serde_json::from_str(include_str!("../../../../schemas/paneflow.schema.json")).unwrap();
        let Server {
            listen: _,
            allow_anonymous: _,
            allowed_origins: _,
            tailnet: Tailnet {
                enabled: _,
                port: _,
            },
            pairing: Pairing {
                listen: _,
                relay: _,
            },
        } = Server::default();
        assert_eq!(
            offered(&schema["properties"]["server"]),
            Some(json!({
                "listen": null, "allow_anonymous": null, "allowed_origins": null,
                "tailnet": {"enabled": null, "port": null},
                "pairing": {"listen": null, "relay": null},
            }))
        );
    }

    #[test]
    fn a_server_that_keeps_administrator_rights_refuses_every_network_address() {
        let home = tempfile::tempdir().unwrap();
        let refusal = |config: serde_json::Value, listen: &[&str]| {
            std::fs::write(
                paneflow_home::config_path_in(home.path()),
                config.to_string(),
            )
            .unwrap();
            let options = ServeOptions {
                listen: listen.iter().map(ToString::to_string).collect(),
                elevated: true,
                ..Default::default()
            };
            refuse_a_network(home.path(), &options).map_err(|error| error.to_string())
        };
        assert_eq!(refusal(json!({}), &[]), Ok(()));
        assert_eq!(
            refusal(
                json!({"server": {"tailnet": {"enabled": false, "port": 7}}}),
                &[]
            ),
            Ok(())
        );
        for (config, listen, named) in [
            (json!({}), &["tcp://127.0.0.1:0"][..], "--extra-listen"),
            (
                json!({"server": {"listen": ["tcp://127.0.0.1:0"]}}),
                &[],
                "server.listen",
            ),
            (
                json!({"server": {"tailnet": {"enabled": true, "port": 7}}}),
                &[],
                "server.tailnet",
            ),
            (
                json!({"server": {"pairing": {"listen": ["127.0.0.1:0"]}}}),
                &[],
                "server.pairing.listen",
            ),
            (
                json!({"server": {"pairing": {"relay": "http://127.0.0.1:9/"}}}),
                &[],
                "server.pairing.relay",
            ),
        ] {
            let said = refusal(config, listen).unwrap_err();
            assert!(
                said.starts_with(named) && said.contains("cannot be used with --elevated"),
                "{said}"
            );
        }
    }

    struct Stopping<'a>(&'a Arc<SessionHost>, &'a Arc<AtomicBool>);

    impl Drop for Stopping<'_> {
        fn drop(&mut self) {
            crate::server::stop_serving(self.0, self.1);
        }
    }

    #[test]
    fn a_server_that_keeps_administrator_rights_stays_off_the_network_when_its_settings_change() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = test_endpoint(home.path());
        let host =
            SessionHost::open(home.path(), &endpoint, crate::HostTimings::default()).unwrap();
        let [listened, paired] = [(); 2].map(|()| {
            let free = TcpListener::bind("127.0.0.1:0").unwrap();
            free.local_addr().unwrap()
        });
        let relay = TcpListener::bind("127.0.0.1:0").unwrap();
        relay.set_nonblocking(true).unwrap();
        let relayed = format!("http://{}/", relay.local_addr().unwrap());
        let write = |settings: serde_json::Value| {
            std::fs::write(
                paneflow_home::config_path_in(home.path()),
                json!({ "server": settings }).to_string(),
            )
            .unwrap();
        };
        let everything = json!({
            "listen": [format!("tcp://{listened}")],
            "allow_anonymous": true,
            "tailnet": {"enabled": true, "port": 7000},
            "pairing": {"listen": [paired.to_string()], "relay": relayed},
        });
        let shutdown = Arc::new(AtomicBool::new(false));
        thread::scope(|scope| {
            let (ready, started) = std::sync::mpsc::channel();
            let serving = scope.spawn(|| {
                let options = ServeOptions {
                    elevated: true,
                    ..Default::default()
                };
                crate::server::serve_with(
                    host.clone(),
                    &endpoint,
                    shutdown.clone(),
                    options,
                    move || {
                        write(everything);
                        ready.send(()).unwrap();
                        Ok(())
                    },
                )
            });
            let stopping = Stopping(&host, &shutdown);
            started.recv_timeout(WAIT).unwrap();
            let request = hello(paneflow_api::history::API_REVISION, 1, None);
            let Opened::Welcome(mut client) =
                Control::open(Endpoint::from(endpoint.as_path()), &request, WAIT).unwrap()
            else {
                panic!("expected welcome")
            };
            let opened = client
                .call("server.pairing.open", json!({"name": "Test"}))
                .unwrap();
            write(json!({"pairing": {"relay": relayed}}));
            let relayed = client
                .call("server.pairing.open", json!({"name": "Test"}))
                .unwrap();
            let dial = format!("{}?server={}", crate::pairing::DIAL_PATH, "A".repeat(43));
            let dialed = paneflow_wire::client::tunnel(&endpoint, &dial, WAIT).unwrap();
            let status = client.call("server.status", json!({})).unwrap();
            let reached =
                [listened, paired].map(|addr| TcpStream::connect_timeout(&addr, WAIT).is_ok());
            drop(client);
            drop(stopping);
            serving.join().unwrap().unwrap();
            assert_eq!(reached, [false, false], "{status}");
            assert_eq!(opened["error"]["code"], "not_supported", "{opened}");
            assert_eq!(relayed["error"]["code"], "not_supported", "{relayed}");
            assert!(matches!(
                dialed,
                paneflow_wire::client::Tunnelled::Refused(answer) if answer.status == 400
            ));
            assert_eq!(
                relay.accept().unwrap_err().kind(),
                io::ErrorKind::WouldBlock,
                "the relay was called"
            );
            assert_eq!(
                status["payload"]["listeners"].as_array().unwrap().len(),
                1,
                "{status}"
            );
        });
    }

    #[test]
    fn a_closed_network_opens_no_address_and_never_asks_tailscale() {
        let network = Network::default();
        assert!(network.listen("127.0.0.1:0").is_ok());
        network.close_for_good();
        let tailnet = Tailnet {
            enabled: true,
            port: Some(7000),
        };
        for refused in [
            network.listen("127.0.0.1:0").map(drop),
            tailnet
                .listener(&network, &ServeOptions::default())
                .map(drop),
        ] {
            let said = refused.unwrap_err().to_string();
            assert!(said.contains("--elevated"), "{said}");
        }
    }

    #[test]
    fn tailnet_requires_opt_in_and_port_before_contacting_the_service() {
        assert!(
            Tailnet::default()
                .listener(&Network::default(), &ServeOptions::default())
                .unwrap()
                .is_none()
        );
        for port in [None, Some(0)] {
            let config = Tailnet {
                enabled: true,
                port,
            };
            assert!(
                config
                    .listener(&Network::default(), &ServeOptions::default())
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("server.tailnet.port")
            );
        }
    }

    #[test]
    fn a_custom_tailnet_socket_can_identify_other_users_and_tagged_devices() {
        use interprocess::local_socket::traits::Listener as _;
        use paneflow_wire::http::{self, HeadRead};

        let home = tempfile::tempdir().unwrap();
        let daemon = tempfile::tempdir().unwrap();
        let socket = test_endpoint(daemon.path());
        let local = crate::server::bind_owner_only(&socket, "paneflow-host").unwrap();
        let status = json!({"BackendState":"Running","Self":{
            "ID":"server","UserID":42,"DNSName":"desk.lab.ts.net.",
            "TailscaleIPs":["100.70.1.1"]
        }});
        let other = json!({"UserProfile":{"ID":17,"LoginName":"visitor@example.com"},"Node":{
            "StableID":"phone","Name":"phone.lab.ts.net.","User":17,"Addresses":["100.70.1.2/32"]
        }});
        let tagged = json!({"Node":{
            "StableID":"builder","Name":"builder.lab.ts.net.","User":93,
            "Tags":["tag:builder"],"Addresses":["100.70.1.2/32"]
        }});
        let mut expired = other.clone();
        expired["Node"]["Expired"] = json!(true);
        let responses = [
            status.clone(),
            status.clone(),
            other,
            status.clone(),
            tagged,
            status,
            expired,
        ];
        let service = thread::spawn(move || {
            for response in responses {
                let mut pipe = Duplex::accepted(local.accept().unwrap(), Vec::new()).unwrap();
                let HeadRead::Head(head) =
                    http::read_head(pipe.recv_half(), 4096, Instant::now() + WAIT).unwrap()
                else {
                    panic!("expected a request to the configured LocalAPI socket")
                };
                assert_eq!(head.header("host"), Some("local-tailscaled.sock"));
                http::write_json(pipe.send_half(), 200, &response, WAIT).unwrap();
            }
        });
        let tailnet = Tailnet {
            enabled: true,
            port: Some(8080),
        };
        let (_, admission) = tailnet
            .listener(
                &Network::default(),
                &ServeOptions {
                    tailscaled_socket: Some(socket),
                    tailnet_allow_identified: true,
                    ..ServeOptions::default()
                },
            )
            .unwrap()
            .unwrap();
        let policy = Arc::new(Listener {
            host: SessionHost::open(
                home.path(),
                &test_endpoint(home.path()),
                crate::HostTimings::default(),
            )
            .unwrap(),
            shutdown: Arc::new(AtomicBool::new(false)),
            allowed: Vec::new(),
            admission,
            grants: Mutex::default(),
            warnings: Warnings::default(),
        });
        let connect = || {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let policy = Arc::clone(&policy);
            thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                policy.serve(
                    "100.70.1.1:8080".parse().unwrap(),
                    "100.70.1.2:5179".parse().unwrap(),
                    stream,
                );
            });
            Endpoint::websocket("desk:8080", addr).unwrap()
        };
        for (device, user, tags) in [
            ("phone", json!("17"), serde_json::Value::Null),
            ("builder", serde_json::Value::Null, json!(["tag:builder"])),
        ] {
            let request = hello(paneflow_api::history::API_REVISION, 1, None);
            let Opened::Welcome(mut client) = Control::open(connect(), &request, WAIT).unwrap()
            else {
                panic!("expected an identified tailnet caller")
            };
            let who = client.call(METHOD_WHOAMI, json!({})).unwrap()["payload"]["identity"].clone();
            assert_eq!(who["device_id"], device);
            assert_eq!(who["user_id"], user);
            assert_eq!(who["tags"], tags);
        }
        let request = format!(
            "GET {CONTROL_PATH} HTTP/1.1\r\nHost: desk:8080\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n"
        );
        assert_eq!(
            paneflow_wire::client::exchange(connect(), request.as_bytes(), WAIT)
                .unwrap()
                .unwrap()
                .status,
            403
        );
        service.join().unwrap();
        policy.revoke();
    }

    #[test]
    fn tailnet_rechecks_the_socket_peer_before_control_and_data() {
        use interprocess::local_socket::traits::Listener as _;
        use paneflow_wire::data::DATA_PATH;
        use paneflow_wire::http::{self, HeadRead};

        let home = tempfile::tempdir().unwrap();
        let socket = test_endpoint(home.path());
        let local = crate::server::bind_owner_only(&socket, "paneflow-host").unwrap();
        let status = json!({"BackendState":"Running","Self":{
            "ID":"server","UserID":42,"DNSName":"desk.lab.ts.net.",
            "TailscaleIPs":["100.70.1.1","0.0.0.0","127.0.0.1","fd7a:115c:a1e0::1"]
        }});
        let owner = json!({"UserProfile":{"ID":42,"LoginName":"me@example.com"},"Node":{
            "StableID":"phone","Name":"phone.lab.ts.net.","User":42,"Addresses":["100.70.1.2/32"]
        }});
        let mut other = owner.clone();
        other["Node"]["User"] = json!(17);
        other["UserProfile"]["ID"] = json!(17);
        let mut tagged = owner.clone();
        tagged["Node"]["Tags"] = json!(["tag:test"]);
        let mut mismatched = owner.clone();
        mismatched["UserProfile"]["ID"] = json!(17);
        let mut wrong_address = owner.clone();
        wrong_address["Node"]["Addresses"] = json!(["100.70.1.9/32"]);
        let mut responses = vec![("status?peers=false", status.clone())];
        for reply in [
            other,
            tagged,
            json!({}),
            mismatched,
            wrong_address,
            owner.clone(),
            owner.clone(),
            owner.clone(),
            owner.clone(),
            owner.clone(),
            owner.clone(),
            owner,
        ] {
            responses.push(("status?peers=false", status.clone()));
            responses.push(("whois?proto=tcp&addr=100.70.1.2:5179", reply));
        }
        let service = thread::spawn(move || {
            for (route, response) in responses {
                let mut pipe = Duplex::accepted(local.accept().unwrap(), Vec::new()).unwrap();
                let HeadRead::Head(head) =
                    http::read_head(pipe.recv_half(), 4096, Instant::now() + WAIT).unwrap()
                else {
                    panic!("missing LocalAPI request")
                };
                assert_eq!(head.header("host"), Some("local-tailscaled.sock"));
                assert_eq!(
                    format!("{}?{}", head.path, head.query.unwrap()),
                    format!("/localapi/v0/{route}")
                );
                http::write_json(pipe.send_half(), 200, &response, WAIT).unwrap();
            }
        });
        let config: Config =
            serde_json::from_value(json!({"server":{"tailnet":{"enabled":true,"port":8080}}}))
                .unwrap();
        let (port, admission) = config
            .server
            .tailnet
            .listener(
                &Network::default(),
                &ServeOptions {
                    tailscaled_socket: Some(socket),
                    ..ServeOptions::default()
                },
            )
            .unwrap()
            .unwrap();
        let Admission::Tailnet { node, .. } = &admission else {
            panic!("expected tailnet")
        };
        assert_eq!(
            node.addresses()
                .map(|ip| ip.to_string())
                .collect::<Vec<_>>(),
            ["100.70.1.1", "fd7a:115c:a1e0::1"]
        );
        let policy = Arc::new(Listener {
            host: SessionHost::open(
                home.path(),
                &test_endpoint(home.path()),
                crate::HostTimings::default(),
            )
            .unwrap(),
            shutdown: Arc::new(AtomicBool::new(false)),
            allowed: Vec::new(),
            admission,
            grants: Mutex::default(),
            warnings: Warnings::default(),
        });
        let connect = || {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let policy = policy.clone();
            thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                policy.serve(
                    SocketAddr::from(([100, 70, 1, 1], port)),
                    "100.70.1.2:5179".parse().unwrap(),
                    stream,
                );
            });
            addr
        };
        let refuse = |path, host| {
            let request = format!(
                "GET {path} HTTP/1.1\r\nHost: {host}:8080\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n"
            );
            let endpoint = Endpoint::websocket("desk:8080", connect()).unwrap();
            assert_eq!(
                paneflow_wire::client::exchange(endpoint, request.as_bytes(), WAIT)
                    .unwrap()
                    .unwrap()
                    .status,
                403
            );
        };
        for path in [
            CONTROL_PATH,
            DATA_PATH,
            CONTROL_PATH,
            DATA_PATH,
            CONTROL_PATH,
        ] {
            refuse(path, "desk");
        }
        refuse(DATA_PATH, "foreign.test");
        for (kind, authority, principal) in [
            ("cli", "desk:8080", "external"),
            ("app", "desk.lab.ts.net:8080", "window"),
        ] {
            let mut request = hello(paneflow_api::history::API_REVISION, 1, None);
            request["client"]["kind"] = json!(kind);
            let endpoint = Endpoint::websocket(authority, connect()).unwrap();
            let Opened::Welcome(mut client) = Control::open(endpoint, &request, WAIT).unwrap()
            else {
                panic!("expected welcome")
            };
            refuses_pairing(&mut client);
            let who = client.call(METHOD_WHOAMI, json!({})).unwrap();
            assert_eq!(who["payload"]["principal"], principal);
            assert_eq!(
                who["payload"]["identity"],
                json!({
                    "kind": "tailnet",
                    "transport": "tailnet",
                    "display": "me@example.com on phone.lab.ts.net",
                    "remote_addr": "100.70.1.2:5179",
                    "user_id": "42",
                    "login_name": "me@example.com",
                    "node": "phone.lab.ts.net",
                    "device_id": "phone",
                    "path": ["tcp", "tailscale_whois"],
                })
            );
            for method in ["server.stop", "host.shutdown", "config.reload"] {
                let refusal = client.call(method, json!({})).unwrap();
                assert_eq!(refusal["error"]["code"], "refused", "{method}: {refusal}");
            }
        }
        pairing_http_forbidden(|| Endpoint::websocket("desk:8080", connect()).unwrap());
        service.join().unwrap();
        refuse(DATA_PATH, "desk");
        policy.revoke();
    }

    const NETWORK_PROGRAM_ADDRESS: &str = "PANEFLOW_TEST_NETWORK_ADDRESS";
    const NETWORK_PROGRAM_ANSWER: &str = "PANEFLOW_TEST_NETWORK_ANSWER";

    fn who_answers_the_window_claim(endpoint: Endpoint) -> serde_json::Value {
        let mut request = hello(1, 1, None);
        request["client"]["kind"] = json!("app");
        let Opened::Welcome(mut client) = Control::open(endpoint, &request, WAIT).unwrap() else {
            panic!("expected welcome")
        };
        client.call(METHOD_WHOAMI, json!({})).unwrap()["payload"].take()
    }

    fn save_the_answer(who: &serde_json::Value) {
        let answer = PathBuf::from(std::env::var_os(NETWORK_PROGRAM_ANSWER).unwrap());
        let partial = answer.with_extension("partial");
        std::fs::write(&partial, who.to_string()).unwrap();
        std::fs::rename(partial, answer).unwrap();
    }

    #[derive(Clone, Copy)]
    enum Via {
        Tailnet,
        Loopback,
    }

    struct OwnMachine {
        host: Arc<SessionHost>,
        policy: Arc<Listener>,
        reached: SocketAddr,
        folder: tempfile::TempDir,
        _home: tempfile::TempDir,
    }

    impl OwnMachine {
        fn start(via: Via, before_serving: impl Fn() + Send + Sync + 'static) -> Self {
            use interprocess::local_socket::traits::Listener as _;
            use paneflow_wire::http::{self, HeadRead};

            let home = tempfile::tempdir().unwrap();
            let socket = test_endpoint(home.path());
            let local = crate::server::bind_owner_only(&socket, "paneflow-host").unwrap();
            thread::spawn(move || {
                while let Ok(stream) = local.accept() {
                    let mut pipe = Duplex::accepted(stream, Vec::new()).unwrap();
                    let HeadRead::Head(head) =
                        http::read_head(pipe.recv_half(), 4096, Instant::now() + WAIT).unwrap()
                    else {
                        panic!("missing LocalAPI request")
                    };
                    assert!(head.path.ends_with("/status"), "{}", head.path);
                    let reply = json!({"BackendState":"Running","Self":{
                        "ID":"server","UserID":42,"DNSName":"desk.lab.ts.net.",
                        "TailscaleIPs":["100.70.1.1"]
                    }});
                    http::write_json(pipe.send_half(), 200, &reply, WAIT).unwrap();
                }
            });
            let config = Tailnet {
                enabled: true,
                port: Some(8080),
            };
            let (port, tailnet) = config
                .listener(
                    &Network::default(),
                    &ServeOptions {
                        tailscaled_socket: Some(socket),
                        ..ServeOptions::default()
                    },
                )
                .unwrap()
                .unwrap();
            let admission = match via {
                Via::Tailnet => tailnet,
                Via::Loopback => Admission::Loopback,
            };
            let host = SessionHost::open(
                home.path(),
                &test_endpoint(home.path()),
                crate::HostTimings::default(),
            )
            .unwrap();
            let policy = Arc::new(Listener {
                host: host.clone(),
                shutdown: Arc::new(AtomicBool::new(false)),
                allowed: Vec::new(),
                admission,
                grants: Mutex::default(),
                warnings: Warnings::default(),
            });
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let reached = listener.local_addr().unwrap();
            let accepting = policy.clone();
            let before_serving = Arc::new(before_serving);
            thread::spawn(move || {
                while let Ok((stream, peer)) = listener.accept() {
                    let policy = accepting.clone();
                    let before_serving = before_serving.clone();
                    thread::spawn(move || {
                        before_serving();
                        let own = std::net::IpAddr::from([100, 70, 1, 1]);
                        let (addr, peer) = match via {
                            Via::Tailnet => (
                                SocketAddr::new(own, port),
                                SocketAddr::new(own, peer.port()),
                            ),
                            Via::Loopback => (reached, peer),
                        };
                        policy.serve(addr, peer, stream);
                    });
                }
            });
            Self {
                host,
                policy,
                reached,
                folder: tempfile::tempdir().unwrap(),
                _home: home,
            }
        }

        fn answer_to_a_pane_running(
            &self,
            program: &str,
            extra: &[(&str, String)],
        ) -> (serde_json::Value, serde_json::Value) {
            let answer = self.folder.path().join("answer.json");
            let mut env = json!({
                NETWORK_PROGRAM_ADDRESS: self.reached.to_string(),
                NETWORK_PROGRAM_ANSWER: answer,
            });
            for (name, value) in extra {
                env[name] = json!(value);
            }
            let created = self
                .host
                .create(
                    serde_json::from_value(json!({
                        "shell": std::env::current_exe().unwrap(),
                        "args": [
                            format!("server::tcp::tests::{program}"),
                            "--exact", "--ignored", "--nocapture",
                        ],
                        "env": env,
                        "cwd": self.folder.path(),
                    }))
                    .unwrap(),
                )
                .unwrap();
            let deadline = Instant::now() + WAIT * 3;
            while !answer.exists() {
                assert!(Instant::now() < deadline, "the pane's program answered");
                thread::sleep(Duration::from_millis(20));
            }
            let who = serde_json::from_slice(&std::fs::read(&answer).unwrap()).unwrap();
            let pane = json!({"principal": "pane", "session": created.manifest.session});
            (who, pane)
        }
    }

    impl Drop for OwnMachine {
        fn drop(&mut self) {
            self.policy.revoke();
            let _ = self.host.request_shutdown(true);
        }
    }

    #[test]
    #[ignore = "helper subprocess for the tailnet pane test"]
    fn network_program() {
        let Ok(address) = std::env::var(NETWORK_PROGRAM_ADDRESS) else {
            return;
        };
        let endpoint = Endpoint::websocket("desk:8080", address.parse().unwrap()).unwrap();
        save_the_answer(&who_answers_the_window_claim(endpoint));
    }

    #[test]
    fn a_program_of_this_machine_is_never_the_window_through_its_own_tailnet_address() {
        let tailnet = OwnMachine::start(Via::Tailnet, || {});
        let endpoint = Endpoint::websocket("desk:8080", tailnet.reached).unwrap();
        assert_eq!(
            who_answers_the_window_claim(endpoint),
            json!({"principal": "unverified", "reason": OWN_TAILNET_PROGRAM})
        );
        let (who, pane) = tailnet.answer_to_a_pane_running("network_program", &[]);
        assert_eq!(who, pane);
        let nobody = SocketAddr::from(([127, 0, 0, 1], 1));
        let (unidentified, program) = program_of_this_machine(
            &tailnet.host,
            &tailnet.policy.warnings,
            Ok((nobody, tailnet.reached)),
        );
        assert_eq!(unidentified.principal.kind(), "unverified");
        assert!(!unidentified.undecided);
        assert!(program.is_none());
    }

    #[test]
    fn a_network_program_is_asked_to_try_again_only_while_a_pane_is_still_starting() {
        use paneflow_wire::data::{DataStream, OpenError, Reject, TERMINAL_SUBPROTOCOL, Ticket};

        let machine = OwnMachine::start(Via::Loopback, || {});
        let authority = machine.reached.to_string();
        let endpoint = || Endpoint::websocket(&authority, machine.reached).unwrap();
        let patience = WAIT * 12;
        let connect = || Control::open(endpoint(), &hello(1, 1, None), patience).unwrap();
        let gate = machine.folder.path().join("slow-pane");
        let request = |env: serde_json::Value| {
            serde_json::from_value(json!({
                "shell": if cfg!(windows) { "cmd.exe" } else { "/bin/sh" },
                "cwd": machine.folder.path(),
                "env": env,
            }))
            .unwrap()
        };
        let live = machine.host.create(request(json!({}))).unwrap();
        let Opened::Welcome(mut client) = connect() else {
            panic!("expected welcome")
        };
        let mut open_with_a_fresh_ticket = || {
            let answer = client
                .call("data.connect", json!({"session": live.manifest.session}))
                .unwrap();
            let ticket = Ticket::decode(answer["payload"]["ticket"].as_str().unwrap()).unwrap();
            DataStream::hello(endpoint(), TERMINAL_SUBPROTOCOL, ticket, patience)
        };
        let slow = request(json!({
            "PANEFLOW_TEST_CHILD_START_GATE": gate,
            "PANEFLOW_TEST_CHILD_START_UNDATED": "1",
        }));
        thread::scope(|scope| {
            let starting = scope.spawn(|| machine.host.create(slow));
            let deadline = Instant::now() + patience;
            while !gate.exists() {
                assert!(Instant::now() < deadline, "the slow pane never started");
                thread::sleep(Duration::from_millis(10));
            }
            let stream = open_with_a_fresh_ticket().err();
            let control = connect();
            let still_starting = gate.exists();
            std::fs::remove_file(&gate).unwrap();
            let started = starting.join().unwrap();
            assert!(
                matches!(started, Ok(_) | Err(crate::HostError::LaunchPending(_))),
                "{:?}",
                started.err()
            );
            assert!(still_starting);
            assert!(
                matches!(stream, Some(OpenError::Rejected(Reject::Undecided, _))),
                "{stream:?}"
            );
            let Opened::Refused(refusal) = control else {
                panic!("a connection in doubt would keep its doubt for life")
            };
            assert_eq!(refusal.status, 503);
            let refusal = refusal.json().unwrap();
            assert_eq!(
                refusal["error"]["data"][PLACED_AGAIN_ON_THE_NEXT_CALL], true,
                "{refusal}"
            );
        });
        let deadline = Instant::now() + patience;
        let stream = loop {
            match open_with_a_fresh_ticket() {
                Err(OpenError::Rejected(Reject::Undecided, _)) if Instant::now() < deadline => {}
                opened => break opened,
            }
        };
        stream
            .expect("the program is placed once the pane has started")
            .close(1000);
        assert!(matches!(connect(), Opened::Welcome(_)));
    }

    #[test]
    fn each_kind_of_refusal_is_logged_at_most_once_a_minute() {
        let warnings = Warnings::default();
        let hidden = Unnamed::PaneHidesItsFiles(String::new());
        let unread = Unnamed::Unread(String::new());
        let start = Instant::now();
        assert!(warnings.due(&hidden, start));
        assert!(warnings.due(&unread, start));
        assert!(!warnings.due(&hidden, start + WARNING_INTERVAL / 2));
        assert!(warnings.due(&hidden, start + WARNING_INTERVAL));
    }

    #[cfg(unix)]
    mod shared_socket {
        use super::*;
        use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
        use std::os::unix::net::{UnixListener, UnixStream};
        use std::sync::mpsc;

        const OUTSIDE_HOLDER: &str = "PANEFLOW_TEST_OUTSIDE_HOLDER";
        #[cfg(target_os = "linux")]
        const HIDES_ITS_FILES: &str = "PANEFLOW_TEST_HIDES_ITS_FILES";
        const DESCRIPTOR_BYTES: u32 = size_of::<libc::c_int>() as u32;

        fn with_message<R>(using: impl FnOnce(&mut libc::msghdr) -> R) -> R {
            let mut byte = [0u8; 1];
            let mut part = libc::iovec {
                iov_base: byte.as_mut_ptr().cast(),
                iov_len: byte.len(),
            };
            let mut control = [0u64; 8];
            let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
            message.msg_iov = &raw mut part;
            message.msg_iovlen = 1;
            message.msg_control = control.as_mut_ptr().cast();
            message.msg_controllen = unsafe { libc::CMSG_SPACE(DESCRIPTOR_BYTES) } as _;
            using(&mut message)
        }

        fn send_a_copy(channel: &UnixStream, socket: &TcpStream) {
            with_message(|message| unsafe {
                let header = libc::CMSG_FIRSTHDR(message);
                (*header).cmsg_level = libc::SOL_SOCKET;
                (*header).cmsg_type = libc::SCM_RIGHTS;
                (*header).cmsg_len = libc::CMSG_LEN(DESCRIPTOR_BYTES) as _;
                libc::CMSG_DATA(header)
                    .cast::<libc::c_int>()
                    .write_unaligned(socket.as_raw_fd());
                assert_eq!(libc::sendmsg(channel.as_raw_fd(), message, 0), 1);
            });
        }

        fn receive_the_copy(channel: &UnixStream) -> OwnedFd {
            with_message(|message| unsafe {
                assert_eq!(libc::recvmsg(channel.as_raw_fd(), message, 0), 1);
                let header = libc::CMSG_FIRSTHDR(message);
                assert!(!header.is_null(), "the message carries a descriptor");
                OwnedFd::from_raw_fd(
                    libc::CMSG_DATA(header)
                        .cast::<libc::c_int>()
                        .read_unaligned(),
                )
            })
        }

        #[test]
        #[ignore = "helper subprocess that shares its connection with an outside program"]
        fn sharing_program() {
            use std::io::Write as _;

            let Some(outside) = std::env::var_os(OUTSIDE_HOLDER) else {
                return;
            };
            let address = std::env::var(NETWORK_PROGRAM_ADDRESS).unwrap();
            let socket = TcpStream::connect(address).unwrap();
            let mut channel = UnixStream::connect(outside).unwrap();
            send_a_copy(&channel, &socket);
            #[cfg(target_os = "linux")]
            if std::env::var_os(HIDES_ITS_FILES).is_some() {
                assert_eq!(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) }, 0);
            }
            channel.write_all(b"r").unwrap();
            let authority = socket.peer_addr().unwrap().to_string();
            let endpoint =
                Endpoint::remote(&authority, move |_| TcpLink::new(socket.try_clone()?)).unwrap();
            save_the_answer(&who_answers_the_window_claim(endpoint));
        }

        fn answer_to_a_pane_sharing_its_connection(
            extra: &[(&str, String)],
        ) -> (serde_json::Value, serde_json::Value) {
            use std::io::Read as _;

            let meeting = tempfile::tempdir().unwrap();
            let outside = meeting.path().join("holder");
            let listener = UnixListener::bind(&outside).unwrap();
            let (shared, wait_until_shared) = mpsc::channel();
            thread::spawn(move || {
                let (mut channel, _) = listener.accept().unwrap();
                let copy = receive_the_copy(&channel);
                channel.read_exact(&mut [0u8; 1]).unwrap();
                shared.send(()).unwrap();
                let _ = channel.read(&mut [0u8; 1]);
                drop(copy);
            });
            let wait_until_shared = Mutex::new(wait_until_shared);
            let machine = OwnMachine::start(Via::Loopback, move || {
                wait_until_shared
                    .lock()
                    .unwrap()
                    .recv_timeout(WAIT * 3)
                    .unwrap();
            });
            let mut env = vec![(OUTSIDE_HOLDER, outside.display().to_string())];
            env.extend_from_slice(extra);
            machine.answer_to_a_pane_running("shared_socket::sharing_program", &env)
        }

        #[test]
        fn a_pane_that_shares_its_connection_with_an_outside_program_is_still_the_pane() {
            let (who, pane) = answer_to_a_pane_sharing_its_connection(&[]);
            assert_eq!(who, pane);
        }

        #[cfg(target_os = "linux")]
        #[test]
        fn a_pane_that_hides_its_files_behind_an_outside_program_is_refused() {
            if unsafe { libc::geteuid() } == 0 {
                eprintln!("skipped: root reads the files of every process");
                return;
            }
            let (who, _) =
                answer_to_a_pane_sharing_its_connection(&[(HIDES_ITS_FILES, "1".into())]);
            assert_eq!(
                who,
                json!({"principal": "unverified", "reason": UNIDENTIFIED_PROGRAM})
            );
        }
    }

    fn pairing_http_forbidden(endpoint: impl Fn() -> Endpoint) {
        for verb in ["open", "close", "confirm", "reject", "remove"] {
            let reply=paneflow_wire::client::call_once(endpoint(),&json!({"api_revision":paneflow_api::history::API_REVISION,"method":format!("server.pairing.{verb}"),"payload":{"device_id":"test","name":"Studio"}}),WAIT).unwrap();
            assert_eq!(reply.status, 403);
        }
    }

    fn refuses_pairing(client: &mut Control) {
        for verb in ["open", "confirm", "reject", "remove"] {
            let reply = client
                .call(
                    &format!("server.pairing.{verb}"),
                    json!({"name":"Studio","device_id":"test"}),
                )
                .unwrap();
            assert_eq!(reply["error"]["code"], "refused", "{reply}");
        }
    }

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
        assert!(start(&host, &shutdown, &ServeOptions::default(), Vec::new()).is_empty());
        let path = home.path().join("paneflow.json");
        let mut config = json!({"server": {
            "listen": ["tcp://127.0.0.1:0"],
            "allowed_origins": ["null", "https://example.test"]
        }});
        std::fs::write(&path, config.to_string()).unwrap();
        assert!(start(&host, &shutdown, &ServeOptions::default(), Vec::new()).is_empty());
        config["server"]["allow_anonymous"] = json!(true);
        std::fs::write(&path, config.to_string()).unwrap();
        let (addr, handle) = start(&host, &shutdown, &ServeOptions::default(), Vec::new())
            .pop()
            .unwrap();
        let served = Arc::clone(&host);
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
        pairing_http_forbidden(|| Endpoint::websocket(&addr.to_string(), addr).unwrap());
        let endpoint = Endpoint::websocket(&addr.to_string(), addr).unwrap();
        let Opened::Welcome(mut client) = Control::open(endpoint, &request, WAIT).unwrap() else {
            panic!("expected welcome");
        };
        refuses_pairing(&mut client);
        let who = client.call(METHOD_WHOAMI, json!({})).unwrap();
        assert_eq!(who["payload"]["principal"], "external");
        let line_client = paneflow_wire::client::exchange(
            Endpoint::websocket(&addr.to_string(), addr).unwrap(),
            b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"session.create\",\"params\":{}}\n",
            WAIT,
        )
        .unwrap()
        .expect("the old client receives an HTTP answer");
        assert_eq!(line_client.status, 400);
        let refusal = line_client.json().unwrap();
        assert!(
            refusal["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("line-delimited JSON-RPC")
                    && message.contains(CONTROL_SUBPROTOCOL)),
            "{refusal}"
        );
        assert!(served.list(None).is_empty(), "the old client ran nothing");
        shutdown.store(true, Ordering::Release);
        handle.join().unwrap();
        assert!(TcpStream::connect_timeout(&addr, WAIT).is_err());
    }
}
