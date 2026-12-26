use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use paneflow_api::Principal;
use paneflow_api::methods::host::{NetworkInfo, NetworkPluginStatus};
use paneflow_api::methods::hosts::network_plugin;
use paneflow_api::methods::server::{CallerIdentity, NetworkPeer};
use paneflow_api::methods::tailscale;
use paneflow_wire::client::{Tunnel, Tunnelled, tunnel};
use paneflow_wire::data::Ticket;
use paneflow_wire::transport::{Duplex, RemoteStream, TcpLink};
use paneflow_wire::{ApiError, Endpoint, ErrorCode};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{RemoteAccess, SessionHost, remote_front_door};

pub(crate) mod embedded;
mod trusted;

pub(crate) const DIAL_PATH: &str = "/api/net/dial";
const PROTOCOL: &str = "paneflow.network.v1";
const CONTROL_BYTES: u64 = 16 * 1024;
const MAX_NETWORKS: usize = 32;
const MAX_PENDING: usize = 32;
const MAX_CALLERS: usize = 1024;
const ASK: Duration = Duration::from_secs(8);
const ACCEPT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(50);
const RETRIES: usize = 6;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn unavailable(reason: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Conflict, reason)
}

pub(super) fn visible_dial_error(error: ApiError, principal: &Principal) -> ApiError {
    if principal.is_outside_every_pane() {
        error
    } else {
        ApiError::new(
            error.code,
            "The network provider could not open this connection.",
        )
        .with_status(error.status)
    }
}

fn auth_url(value: Option<String>) -> Option<String> {
    let url = url::Url::parse(value.as_deref()?).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.to_string())
}

fn is_label(value: &str) -> bool {
    !value.is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
}

fn checked_peer(mut peer: NetworkPeer, listener: &str) -> NetworkPeer {
    for label in [
        &mut peer.login,
        &mut peer.node,
        &mut peer.user_id,
        &mut peer.display_name,
        &mut peer.node_id,
        &mut peer.address,
        &mut peer.local_address,
    ] {
        if label.as_deref().is_some_and(|value| !is_label(value)) {
            *label = None;
        }
    }
    peer.tags.retain(|tag| is_label(tag));
    peer.capabilities.retain(|capability| is_label(capability));
    peer.local_address
        .get_or_insert_with(|| listener.to_owned());
    peer
}

pub(crate) fn endpoint(home: &Path, address: &str) -> io::Result<Endpoint> {
    let local = paneflow_home::host_endpoint_path(home);
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("address", address)
        .finish();
    let path = format!("{DIAL_PATH}?{query}");
    Endpoint::remote_at(address, "network.invalid", move |wait| {
        match tunnel(&local, &path, wait)? {
            Tunnelled::Open(stream) => Ok::<Tunnel, _>(stream),
            Tunnelled::Refused(response) => {
                let reason = response
                    .json()
                    .and_then(|body| Some(body["error"]["message"].as_str()?.to_owned()))
                    .unwrap_or_else(|| "The local server could not open this network.".into());
                Err(io::Error::new(io::ErrorKind::NotConnected, reason))
            }
        }
    })
}

#[derive(Default)]
pub(super) struct Networks {
    plugins: Mutex<Vec<Arc<Plugin>>>,
    pub(super) tailscale: embedded::Embedded,
    stopping: AtomicBool,
}

impl Networks {
    pub(super) fn configure(&self, host: &Arc<SessionHost>, addresses: &[String]) {
        for address in addresses {
            if let Some(network) = network_plugin(address)
                && let Err(error) = self.plugin(host, network, Some(address))
            {
                log::warn!("paneflow-host: network {network}: {}", error.message);
            }
        }
    }

    fn plugin(
        &self,
        host: &Arc<SessionHost>,
        network: &str,
        listen: Option<&str>,
    ) -> Result<Arc<Plugin>, ApiError> {
        let mut plugins = lock(&self.plugins);
        if self.stopping.load(Ordering::Acquire) {
            return Err(unavailable("The server is stopping."));
        }
        if let Some(plugin) = plugins.iter().find(|plugin| plugin.network == network) {
            if let Some(address) = listen {
                plugin.listen(address);
            }
            return Ok(Arc::clone(plugin));
        }
        if plugins.len() >= MAX_NETWORKS {
            return Err(unavailable("Too many network plugins are registered."));
        }
        let plugin = Plugin::start(host, network, listen, None)?;
        plugins.push(Arc::clone(&plugin));
        Ok(plugin)
    }

    pub(super) fn dial(
        &self,
        host: &Arc<SessionHost>,
        address: &str,
    ) -> Result<Box<dyn RemoteStream>, ApiError> {
        let network = network_plugin(address).ok_or_else(|| {
            ApiError::new(ErrorCode::BadRequest, "Expected a network plugin address.")
        })?;
        self.plugin(host, network, None)?
            .dial(address)
            .map(|wire| Box::new(wire) as Box<dyn RemoteStream>)
    }

    pub(super) fn status(&self, local: bool) -> Vec<NetworkPluginStatus> {
        lock(&self.plugins)
            .iter()
            .map(|plugin| plugin.status(local))
            .collect()
    }

    pub(super) fn stop(&self) {
        self.stopping.store(true, Ordering::Release);
        self.tailscale.stop();
        let plugins = std::mem::take(&mut *lock(&self.plugins));
        for plugin in &plugins {
            plugin.signal_stop();
        }
        for plugin in plugins {
            plugin.join();
        }
    }
}

struct Plugin {
    host: Weak<SessionHost>,
    home: PathBuf,
    network: String,
    addresses: Mutex<Vec<String>>,
    status: Mutex<Report>,
    active: Mutex<Option<Arc<Session>>>,
    stopped: AtomicBool,
    supervisor: Mutex<Option<std::thread::JoinHandle<()>>>,
    next: AtomicU64,
    tailscale: Option<Mutex<tailscale::EnableParams>>,
}

#[derive(Deserialize, PartialEq, Eq)]
struct Report {
    state: String,
    address: Option<String>,
    auth_url: Option<String>,
    error: Option<String>,
    tailscale: Option<tailscale::Status>,
    network_info: Option<NetworkInfo>,
}

impl Report {
    fn starting() -> Self {
        Self {
            state: "starting".into(),
            address: None,
            auth_url: None,
            error: None,
            tailscale: None,
            network_info: None,
        }
    }

    fn failed(error: String) -> Self {
        Self {
            state: "failed".into(),
            error: Some(error),
            ..Self::starting()
        }
    }
}

impl Plugin {
    fn start(
        host: &Arc<SessionHost>,
        network: &str,
        listen: Option<&str>,
        tailscale: Option<tailscale::EnableParams>,
    ) -> Result<Arc<Self>, ApiError> {
        let plugin = Arc::new(Self {
            host: Arc::downgrade(host),
            home: host.home().to_owned(),
            network: network.to_owned(),
            addresses: Mutex::new(listen.into_iter().map(str::to_owned).collect()),
            status: Mutex::new(Report::starting()),
            active: Mutex::new(None),
            stopped: AtomicBool::new(false),
            supervisor: Mutex::default(),
            next: AtomicU64::default(),
            tailscale: tailscale.map(Mutex::new),
        });
        let runner = Arc::clone(&plugin);
        let supervisor = std::thread::Builder::new()
            .name(format!("paneflow-network-{network}"))
            .spawn(move || runner.run())
            .map_err(|error| unavailable(error.to_string()))?;
        *lock(&plugin.supervisor) = Some(supervisor);
        Ok(plugin)
    }

    fn signal_stop(&self) {
        self.stopped.store(true, Ordering::Release);
        if let Some(session) = lock(&self.active).as_ref() {
            session.stop();
        }
    }

    fn join(&self) {
        if let Some(supervisor) = lock(&self.supervisor).take() {
            supervisor.thread().unpark();
            let _ = supervisor.join();
        }
    }

    fn report(&self, report: Report) {
        {
            let mut last = lock(&self.status);
            if *last == report {
                return;
            }
            *last = report;
        }
        if let Some(host) = self.host.upgrade()
            && let Some(lane) = host.worker_lane()
        {
            if self.tailscale.is_some() {
                lane.tailscale_status_changed(self.tailnet_status(false));
            } else {
                lane.network_plugins_changed(host.control_shared().network_plugins.status(false));
            }
        }
    }

    fn status(&self, local: bool) -> NetworkPluginStatus {
        let report = lock(&self.status);
        let mut network_info = report.network_info.clone();
        if !local && let Some(info) = &mut network_info {
            info.owner_id = None;
            info.owner_login = None;
        }
        NetworkPluginStatus {
            network: self.network.clone(),
            addresses: lock(&self.addresses).clone(),
            state: report.state.clone(),
            address: report.address.clone(),
            auth_url: local.then(|| report.auth_url.clone()).flatten(),
            error: if local {
                report.error.clone()
            } else if report.state == "failed" {
                Some("The network plugin could not run.".into())
            } else {
                report
                    .error
                    .as_ref()
                    .map(|_| "The network plugin reported an error.".into())
            },
            network_info,
        }
    }

    fn listen(&self, address: &str) {
        let mut addresses = lock(&self.addresses);
        if addresses.iter().any(|known| known == address) {
            return;
        }
        addresses.push(address.to_owned());
        drop(addresses);
        if let Some(session) = lock(&self.active).as_ref() {
            let _ = session.send(json!({"type": "listen", "address": address}));
        }
    }

    fn dial(&self, address: &str) -> Result<TcpLink, ApiError> {
        let deadline = Instant::now() + ASK;
        let session = loop {
            let status = self.status(true);
            match status.state.as_str() {
                "failed" | "needs_approval" | "disabled" => {
                    return Err(unavailable(
                        status.error.clone().unwrap_or_else(|| status.state.clone()),
                    ));
                }
                "needs_login" => {
                    return Err(
                        unavailable("Sign in to this network first.").with_data(Some(json!({
                            "auth_url": status.auth_url
                        }))),
                    );
                }
                "running" => {
                    if let Some(session) = lock(&self.active).clone() {
                        break session;
                    }
                }
                _ => {}
            }
            if Instant::now() >= deadline || self.stopped.load(Ordering::Acquire) {
                return Err(unavailable("The network plugin did not start."));
            }
            std::thread::sleep(POLL);
        };
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (answer, replies) = mpsc::sync_channel(1);
        {
            let mut pending = lock(&session.pending);
            if pending.len() >= MAX_PENDING {
                return Err(unavailable(
                    "The network plugin has too many connections pending.",
                ));
            }
            pending.insert(id, answer);
        }
        let result = session
            .send(json!({"type": "dial", "id": id, "address": address}))
            .map_err(|error| unavailable(error.to_string()))
            .and_then(|()| {
                replies
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .map_err(|_| unavailable("The network plugin did not reach this address."))
            });
        lock(&session.pending).remove(&id);
        TcpLink::new(result??).map_err(|error| unavailable(error.to_string()))
    }

    fn run(self: Arc<Self>) {
        for attempt in 0..RETRIES {
            if self.stopped.load(Ordering::Acquire) {
                return;
            }
            let program = if self.tailscale.is_some() {
                trusted::bundled()
            } else {
                trusted::program(&self.home, &self.network)
            };
            let Ok(program) =
                program.inspect_err(|error| self.report(Report::failed(error.to_string())))
            else {
                return;
            };
            self.report(Report::starting());
            let ended = self.run_once(&program);
            if self.stopped.load(Ordering::Acquire) {
                return;
            }
            let failed = lock(&self.status).state == "failed";
            if !failed || self.tailscale.is_none() {
                self.report(Report::failed(match ended {
                    Ok(()) => "The network plugin stopped.".into(),
                    Err(error) => error.to_string(),
                }));
            }
            let retry = Instant::now() + Duration::from_secs(1 << attempt.min(4));
            while Instant::now() < retry && !self.stopped.load(Ordering::Acquire) {
                std::thread::park_timeout(POLL);
            }
        }
    }

    fn run_once(self: &Arc<Self>, program: &Path) -> io::Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let mut child = Command::new(program)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .current_dir(&self.home)
            .spawn()?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("Missing network plugin input."))?;
        let (commands, waiting) = mpsc::sync_channel(MAX_PENDING);
        let session = Arc::new(Session {
            commands,
            token: Ticket::random().encode(),
            door_stopped: Arc::new(AtomicBool::new(false)),
            reported: AtomicBool::new(false),
            pending: Mutex::default(),
            replies: Mutex::default(),
            callers: Mutex::default(),
        });
        let writer = std::thread::Builder::new()
            .name("paneflow-network-commands".into())
            .spawn(move || send_commands(input, waiting));
        let result = writer.and_then(|_| {
            let mut active = lock(&self.active);
            let addresses = lock(&self.addresses).clone();
            let mut start = json!({
                "type": "start", "protocol": PROTOCOL, "address": address.to_string(),
                "token": session.token, "listen": addresses,
            });
            if let Some(settings) = &self.tailscale {
                let mut options = lock(settings);
                start["options"] = json!(*options);
                options.auth_key = None;
            }
            session.send(start)?;
            *active = Some(Arc::clone(&session));
            drop(active);
            self.pump(&listener, &mut child, &session)
        });
        session.stop();
        if self.tailscale.is_some()
            && self.stopped.load(Ordering::Acquire)
            && session.send(json!({"type":"shutdown"})).is_ok()
        {
            let deadline = Instant::now() + ACCEPT;
            while Instant::now() < deadline && matches!(child.try_wait(), Ok(None)) {
                std::thread::sleep(POLL);
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        *lock(&self.active) = None;
        result
    }

    fn pump(
        &self,
        listener: &TcpListener,
        child: &mut Child,
        session: &Arc<Session>,
    ) -> io::Result<()> {
        let report_by = Instant::now() + ASK;
        while !self.stopped.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((stream, _)) => self.receive(session, stream),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if let Some(exit) = child.try_wait()? {
                        if let Ok((stream, _)) = listener.accept() {
                            self.receive(session, stream);
                            continue;
                        }
                        return Err(io::Error::other(format!(
                            "The network plugin exited with {exit}."
                        )));
                    }
                    if Instant::now() >= report_by && !session.reported.load(Ordering::Acquire) {
                        return Err(io::Error::other(
                            "The network plugin did not report its state.",
                        ));
                    }
                    std::thread::sleep(POLL);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn receive(&self, session: &Arc<Session>, stream: TcpStream) {
        let Ok((message, stream)) = read_message(stream) else {
            return;
        };
        if message.token != session.token {
            return;
        }
        match message.action {
            Message::Status { mut report } => {
                if matches!(
                    report.state.as_str(),
                    "starting" | "needs_login" | "needs_approval" | "running" | "failed"
                ) {
                    session.reported.store(true, Ordering::Release);
                    report.auth_url = auth_url(report.auth_url);
                    if let Some(info) = &mut report.network_info {
                        for label in [
                            &mut info.dns_name,
                            &mut info.owner_id,
                            &mut info.owner_login,
                            &mut info.network_name,
                        ] {
                            if label.as_deref().is_some_and(|value| !is_label(value)) {
                                *label = None;
                            }
                        }
                        info.tags.retain(|tag| is_label(tag));
                        info.listen_on.retain(|address| is_label(address));
                    }
                    if let Some(tailscale) = &mut report.tailscale {
                        tailscale.auth_url.clone_from(&report.auth_url);
                    }
                    self.report(*report);
                }
            }
            Message::Connected {
                id,
                error,
                auth_url: authentication,
            } => {
                if let Some(reply) = lock(&session.pending).remove(&id) {
                    let result = if authentication.is_some() {
                        Err(unavailable("Sign in to this network first.").with_data(
                            auth_url(authentication).map(|link| json!({"auth_url": link})),
                        ))
                    } else {
                        error.map_or(Ok(stream), |error| Err(unavailable(error)))
                    };
                    let _ = reply.send(result);
                }
            }
            Message::Reply { id, error } => {
                if let Some(reply) = lock(&session.replies).remove(&id) {
                    let _ = reply.send(error.map_or(Ok(()), Err));
                }
            }
            Message::Incoming {
                caller,
                listener,
                device,
                network_peer,
            } => {
                let is_listening = lock(&self.addresses).contains(&listener);
                if is_listening && let Some(host) = self.host.upgrade() {
                    let (identity, authority) = if self.tailscale.is_some() {
                        let Some(device) = device else { return };
                        (
                            device.identity(caller.clone()),
                            self.tailnet_status(false).dns_name,
                        )
                    } else {
                        (
                            super::identity::of_network_plugin(
                                &self.network,
                                caller.clone(),
                                network_peer.map(|peer| checked_peer(*peer, &listener)),
                            ),
                            None,
                        )
                    };
                    session.serve(host, &self.network, caller, identity, authority, stream);
                }
            }
        }
    }
}

type DialResult = Result<TcpStream, ApiError>;
type Callers = HashMap<String, (RemoteAccess, paneflow_wire::http::FrontDoor)>;

struct Session {
    commands: SyncSender<Value>,
    token: String,
    door_stopped: Arc<AtomicBool>,
    reported: AtomicBool,
    pending: Mutex<HashMap<u64, SyncSender<DialResult>>>,
    replies: Mutex<HashMap<u64, SyncSender<Result<(), String>>>>,
    callers: Mutex<Callers>,
}

impl Session {
    fn send(&self, value: Value) -> io::Result<()> {
        self.commands
            .try_send(value)
            .map_err(|error| io::Error::other(error.to_string()))
    }

    fn stop(&self) {
        self.door_stopped.store(true, Ordering::Release);
        for (_, (access, _)) in lock(&self.callers).drain() {
            access.revoke();
        }
        lock(&self.pending).clear();
        lock(&self.replies).clear();
    }

    fn serve(
        &self,
        host: Arc<SessionHost>,
        network: &str,
        caller: String,
        identity: CallerIdentity,
        authority: Option<String>,
        stream: TcpStream,
    ) {
        if caller.is_empty()
            || caller.trim() != caller
            || caller.len() > 256
            || caller.chars().any(char::is_control)
        {
            return;
        }
        let door = {
            let mut callers = lock(&self.callers);
            if self.door_stopped.load(Ordering::Acquire)
                || (callers.len() >= MAX_CALLERS && !callers.contains_key(&caller))
            {
                return;
            }
            callers
                .entry(caller.clone())
                .or_insert_with(|| {
                    let access = RemoteAccess::authenticated(format!("network:{network}:{caller}"));
                    let door =
                        remote_front_door(host, Arc::clone(&self.door_stopped), access.clone());
                    (access, door)
                })
                .1
                .clone()
        };
        let Ok(stream) = TcpLink::new(stream) else {
            return;
        };
        let duplex = Duplex::remote_from(stream, identity);
        let _ = std::thread::Builder::new()
            .name("paneflow-network-connection".into())
            .spawn(move || {
                door.serve_unless(duplex, |head| {
                    super::tcp::plugin_refusal(head, authority.as_deref())
                })
            });
    }
}

fn send_commands(mut stdin: ChildStdin, commands: mpsc::Receiver<Value>) {
    while let Ok(command) = commands.recv() {
        let written = serde_json::to_writer(&mut stdin, &command)
            .map_err(io::Error::other)
            .and_then(|()| stdin.write_all(b"\n"));
        if written.is_err() {
            break;
        }
    }
}

#[derive(Deserialize)]
struct Envelope {
    token: String,
    #[serde(flatten)]
    action: Message,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Message {
    Status {
        #[serde(flatten)]
        report: Box<Report>,
    },
    Connected {
        id: u64,
        error: Option<String>,
        auth_url: Option<String>,
    },
    Reply {
        id: u64,
        error: Option<String>,
    },
    Incoming {
        caller: String,
        listener: String,
        device: Option<Box<embedded::Device>>,
        network_peer: Option<Box<NetworkPeer>>,
    },
}

fn read_message(mut stream: TcpStream) -> io::Result<(Envelope, TcpStream)> {
    stream.set_read_timeout(Some(ACCEPT))?;
    let mut buffer = Vec::new();
    let mut byte = [0];
    let deadline = Instant::now() + ACCEPT;
    while (buffer.len() as u64) < CONTROL_BYTES && Instant::now() < deadline {
        stream.read_exact(&mut byte)?;
        if byte[0] == b'\n' {
            let envelope = serde_json::from_slice(&buffer).map_err(io::Error::other)?;
            stream.set_read_timeout(None)?;
            return Ok((envelope, stream));
        }
        buffer.push(byte[0]);
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid network plugin envelope.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_error_exposes_sign_in_details_only_outside_a_pane() {
        let reported = unavailable("Sign in to this network first.").with_data(Some(
            json!({"auth_url": "https://login.example.test/paneflow"}),
        ));
        assert_eq!(
            visible_dial_error(reported.clone(), &Principal::External),
            reported
        );
        let pane = Principal::Pane {
            session: "test".into(),
            workspace: None,
        };
        let scoped = visible_dial_error(reported.clone(), &pane);
        assert_eq!(scoped.code, reported.code);
        assert_eq!(scoped.status, reported.status);
        assert!(scoped.data.is_none());
    }
}
