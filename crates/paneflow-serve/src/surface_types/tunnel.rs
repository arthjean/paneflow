mod socket;

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::net::Shutdown;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak, mpsc};
use std::time::{Duration, Instant};

use paneflow_api::methods::surface_type::{SurfaceApi, SurfaceMethod, SurfaceType, SurfaceVariant};
use paneflow_config::schema::SurfaceDefinition;
use paneflow_host::SessionHost;
use paneflow_host::drawn::{Screen, Waited};
use paneflow_host::host::ForwardedSshAgent;
use paneflow_wire::bytes::{self, BYTES_SUBPROTOCOL, ByteStream, EndCode};
use paneflow_wire::client::{Control, Opened, hello};
use paneflow_wire::data::Ticket;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{RunningSurface, Starting, SurfaceDriver, SurfaceHandle, SurfaceStream};
use crate::registry::ServeError;
use socket::{Address, Listener, Socket};

const MAX_CONNECTIONS: usize = 128;
const WAIT: Duration = Duration::from_secs(8);
const OWNER_WAIT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);

pub(crate) struct Tunnel {
    home: PathBuf,
    host: Weak<SessionHost>,
}

impl Tunnel {
    pub(crate) fn new(host: &Arc<SessionHost>) -> Self {
        Self {
            home: host.home().to_path_buf(),
            host: Arc::downgrade(host),
        }
    }
}

fn schema(field: &[(&str, Value)]) -> Value {
    json!({"type":"object", "properties":field.iter().cloned().collect::<BTreeMap<_, _>>(), "additionalProperties":false})
}

fn string() -> Value {
    json!({"type":"string"})
}

impl SurfaceDriver for Tunnel {
    fn describe(&self) -> SurfaceType {
        let port = json!({"type":"integer", "minimum":0, "maximum":65535});
        let variant = |name: &str, title: &str, description: &str, options| SurfaceVariant {
            name: name.into(),
            variant: format!("tunnel.{name}"),
            title: title.into(),
            description: description.into(),
            options_schema: Some(options),
            ui: vec!["terminal".into()],
            ..SurfaceVariant::default()
        };
        SurfaceType {
            name: "tunnel".into(),
            title: "Tunnel".into(),
            description: "Relays connections between ports and local sockets.".into(),
            variants: vec![
                variant(
                    "dial",
                    "Dial Tunnel",
                    "Connects incoming streams to a target here.",
                    schema(&[
                        ("host", string()),
                        ("port", port.clone()),
                        ("path", string()),
                        ("client_address", string()),
                        ("access", string()),
                    ]),
                ),
                variant(
                    "listen",
                    "Listen Tunnel",
                    "Listens here and relays each connection to its target.",
                    schema(&[
                        ("address", string()),
                        ("port", port),
                        ("path", string()),
                        ("client_target", string()),
                        ("ssh_agent", json!({"type":"boolean"})),
                        ("remote_host", string()),
                        ("remote_surface", json!({"type":"integer", "minimum":1})),
                        ("access", string()),
                        ("retire_remote", json!({"type":"boolean"})),
                    ]),
                ),
            ],
            api: SurfaceApi {
                methods: BTreeMap::from([
                    (
                        "info".into(),
                        SurfaceMethod {
                            description:
                                "Shows the address, target, status, and active connections.".into(),
                            input_schema: schema(&[]),
                            output_schema: json!({"type":"object"}),
                            actions: Vec::new(),
                        },
                    ),
                    (
                        "retire".into(),
                        SurfaceMethod {
                            description: "Close a dial surface using its provisioning key.".into(),
                            input_schema: schema(&[("access", string())]),
                            output_schema: json!({"type":"object"}),
                            actions: Vec::new(),
                        },
                    ),
                ]),
                events: BTreeMap::from([(
                    "connection_requested".into(),
                    schema(&[("ref", string()), ("peer", string()), ("client", string())]),
                )]),
            },
            ..SurfaceType::default()
        }
    }

    fn define(
        &self,
        variant: &SurfaceVariant,
        options: Map<String, Value>,
    ) -> Result<SurfaceDefinition, ServeError> {
        let definition = SurfaceDefinition {
            surface_type: Some("tunnel".into()),
            variant: Some(variant.name.clone()),
            options: Some(options),
            ui: variant.ui.clone(),
            ..SurfaceDefinition::default()
        };
        Configured::from(&definition, self, 0)?;
        Ok(definition)
    }

    fn start(&self, starting: Starting) -> Result<Arc<dyn RunningSurface>, ServeError> {
        let config = Configured::from(&starting.definition, self, starting.surface)?;
        let agent = match &config.flavor {
            Flavor::Listen {
                bind: Address::Local(socket),
                ..
            } if config.ssh_agent => {
                let host = self
                    .host
                    .upgrade()
                    .ok_or_else(|| invalid("The server is stopping."))?;
                let workspace = starting
                    .workspace
                    .and_then(|id| starting.handle.durable_workspace(id))
                    .ok_or_else(|| invalid("An SSH agent tunnel needs a workspace."))?;
                Some((host, workspace, socket.clone()))
            }
            _ => None,
        };
        let owner = starting.caller.and_then(|caller| caller.client_id);
        Run::start(config, owner, starting.handle, agent)
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Options {
    host: Option<String>,
    address: Option<String>,
    port: Option<u16>,
    path: Option<String>,
    client_address: Option<String>,
    client_target: Option<String>,
    access: Option<String>,
    remote_host: Option<String>,
    remote_surface: Option<u64>,
    retire_remote: bool,
    ssh_agent: bool,
}

enum Target {
    Endpoint(Address),
    Surface {
        server: Weak<SessionHost>,
        host: String,
        surface: u64,
        access: Option<String>,
        retire_remote: bool,
    },
    Owner,
}

enum Flavor {
    Dial(Address),
    Listen { bind: Address, target: Target },
}

struct Configured {
    flavor: Flavor,
    requested_path: Option<String>,
    client_address: Option<String>,
    client_target: Option<String>,
    access: Option<String>,
    ssh_agent: bool,
}

impl Configured {
    fn from(
        definition: &SurfaceDefinition,
        driver: &Tunnel,
        surface: u64,
    ) -> Result<Self, ServeError> {
        let options: Options = serde_json::from_value(Value::Object(
            definition.options.clone().unwrap_or_default(),
        ))
        .map_err(invalid)?;
        if [&options.client_address, &options.client_target]
            .into_iter()
            .flatten()
            .any(|text| text.len() > 255)
        {
            return Err(invalid("Client addresses must be at most 255 bytes."));
        }
        if options.access.as_ref().is_some_and(|access| {
            access.len() != 32 || !access.bytes().all(|byte| byte.is_ascii_hexdigit())
        }) {
            return Err(invalid(
                "Access must be a 32-digit hexadecimal connection key.",
            ));
        }
        if options.retire_remote && (options.remote_surface.is_none() || options.access.is_none()) {
            return Err(invalid(
                "Closing the remote end requires a provisioned surface and its key.",
            ));
        }
        let flavor = match definition.variant.as_deref() {
            Some("dial") if !options.ssh_agent => {
                let target = match (&options.path, options.host, options.port) {
                    (Some(path), None, None) => Address::socket(path).map_err(invalid)?,
                    (None, host, Some(port)) if port != 0 => Address::Tcp {
                        host: host.unwrap_or_else(|| "127.0.0.1".into()),
                        port,
                    },
                    _ => return Err(invalid("Set path or a target port, with an optional host.")),
                };
                Flavor::Dial(target)
            }
            Some("listen") => {
                let bind = match (
                    &options.path,
                    options.address,
                    options.port,
                    options.ssh_agent,
                ) {
                    (Some(path), None, None, false) => Address::socket(path).map_err(invalid)?,
                    (None, host, port, false) => Address::Tcp {
                        host: host.unwrap_or_else(|| "127.0.0.1".into()),
                        port: port.unwrap_or_default(),
                    },
                    (None, None, None, true) => Address::Local(agent_path(&driver.home, surface)),
                    _ => return Err(invalid("Set path or an address and port.")),
                };
                let target = match (
                    options.remote_host,
                    options.remote_surface,
                    &options.client_target,
                ) {
                    (Some(host), Some(surface), _) if !host.is_empty() && surface > 0 => {
                        Target::Surface {
                            server: driver.host.clone(),
                            host,
                            surface,
                            access: options.access.clone(),
                            retire_remote: options.retire_remote,
                        }
                    }
                    (None, None, Some(address)) => {
                        Target::Endpoint(Address::target(address).map_err(invalid)?)
                    }
                    (None, None, None) => Target::Owner,
                    _ => return Err(invalid("Set both the remote host and its tunnel surface.")),
                };
                Flavor::Listen { bind, target }
            }
            _ => return Err(invalid("Choose a dial or listen tunnel.")),
        };
        Ok(Self {
            flavor,
            requested_path: options.path,
            client_address: options.client_address,
            client_target: options.client_target,
            access: options.access,
            ssh_agent: options.ssh_agent,
        })
    }
}

#[derive(Default)]
struct Active {
    stopped: bool,
    listener_failed: bool,
    issue: Option<String>,
    sockets: HashMap<uuid::Uuid, Vec<Arc<Socket>>>,
    streams: HashMap<uuid::Uuid, Arc<ByteStream>>,
    pending: HashMap<String, mpsc::SyncSender<ByteStream>>,
}

struct Run {
    config: Configured,
    address: Option<String>,
    owner: Option<String>,
    handle: SurfaceHandle,
    active: Mutex<Active>,
    listener: Mutex<Option<std::thread::JoinHandle<()>>>,
    agent: Mutex<Option<ForwardedSshAgent>>,
}

impl Run {
    fn start(
        config: Configured,
        owner: Option<String>,
        handle: SurfaceHandle,
        agent: Option<(
            Arc<SessionHost>,
            paneflow_config::schema::WorkspaceId,
            PathBuf,
        )>,
    ) -> Result<Arc<dyn RunningSurface>, ServeError> {
        #[cfg(windows)]
        if config.ssh_agent
            && let Flavor::Listen {
                target: Target::Endpoint(target),
                ..
            } = &config.flavor
            && let Some(refusal) = target.refusal()
        {
            return Err(invalid(format!("Cannot open this tunnel: {refusal}.")));
        }
        let listener = match &config.flavor {
            Flavor::Listen { bind, .. } => {
                Some(Listener::bind(bind).map_err(|error| bind_error(bind, error))?)
            }
            Flavor::Dial(_) => None,
        };
        let address = listener
            .as_ref()
            .map(Listener::address)
            .transpose()
            .map_err(invalid)?;
        let agent = agent
            .map(|(host, workspace, socket)| host.forward_ssh_agent(&workspace, socket))
            .transpose()
            .map_err(|error| listener_error("SSH agent", error))?;
        let run = Arc::new(Self {
            config,
            address,
            owner,
            handle,
            active: Mutex::default(),
            listener: Mutex::default(),
            agent: Mutex::new(agent),
        });
        if let Some(listener) = listener {
            let weak = Arc::downgrade(&run);
            *lock(&run.listener) = Some(
                std::thread::Builder::new()
                    .name("paneflow-tunnel-listen".into())
                    .spawn(move || {
                        loop {
                            let Some(run) = weak.upgrade() else { break };
                            if lock(&run.active).stopped {
                                break;
                            }
                            match listener.accept() {
                                Ok((socket, peer)) => run.accept(socket, peer),
                                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                                    std::thread::park_timeout(POLL)
                                }
                                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {}
                                Err(error) => {
                                    let mut active = lock(&run.active);
                                    active.issue = Some(error.to_string());
                                    active.listener_failed = true;
                                    break;
                                }
                            }
                        }
                    })
                    .map_err(invalid)?,
            );
        }
        Ok(run)
    }

    fn reserve(&self) -> Option<uuid::Uuid> {
        let mut active = lock(&self.active);
        if active.stopped || active.sockets.len() >= MAX_CONNECTIONS {
            return None;
        }
        let id = uuid::Uuid::new_v4();
        active.sockets.insert(id, Vec::new());
        Some(id)
    }

    fn accept(self: &Arc<Self>, socket: Socket, peer: String) {
        let Some(id) = self.reserve() else { return };
        let run = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("paneflow-tunnel-accept".into())
            .spawn(move || {
                let socket = Arc::new(socket);
                let connection = Connection { run: &run, id };
                if connection.add(Arc::clone(&socket)) {
                    let issue = run.relay(&connection, &socket, peer).err();
                    drop(connection);
                    lock(&run.active).issue = issue;
                }
            });
        if let Err(error) = spawned {
            let mut active = lock(&self.active);
            active.sockets.remove(&id);
            active.issue = Some(error.to_string());
        }
    }

    fn relay(
        &self,
        connection: &Connection<'_>,
        socket: &Socket,
        peer: String,
    ) -> Result<(), String> {
        let Flavor::Listen { target, .. } = &self.config.flavor else {
            return Ok(());
        };
        match target {
            Target::Endpoint(target) => {
                let target = Arc::new(target.connect().map_err(|error| error.to_string())?);
                if connection.add(Arc::clone(&target)) {
                    bridge(socket, &target);
                }
            }
            Target::Surface {
                server,
                host,
                surface,
                access,
                ..
            } => {
                let server = server.upgrade().ok_or("The local server is stopping.")?;
                let (_control, stream) =
                    remote_bytes(&server, host, *surface, access.as_deref(), connection.id)?;
                let stream = Arc::new(stream);
                if connection.stream(Arc::clone(&stream)) {
                    relay_bytes(socket, &stream);
                }
            }
            Target::Owner => {
                let owner = self
                    .owner
                    .as_deref()
                    .filter(|owner| self.handle.client_is_connected(owner))
                    .ok_or("The tunnel has no connected owner.")?;
                let reference = format!("conn:{}", connection.id.simple());
                let (send, receive) = mpsc::sync_channel(1);
                {
                    let mut active = lock(&self.active);
                    if active.stopped {
                        return Ok(());
                    }
                    active.pending.insert(reference.clone(), send);
                }
                let outcome = self
                    .handle
                    .emit(
                        "connection_requested",
                        json!({"ref":reference, "peer":peer, "client":owner}),
                    )
                    .map_err(|error| error.message)
                    .and_then(|()| self.wait_for_owner(owner, receive));
                lock(&self.active).pending.remove(&reference);
                let stream = Arc::new(outcome?);
                if connection.stream(Arc::clone(&stream)) {
                    relay_bytes(socket, &stream);
                }
            }
        }
        Ok(())
    }

    fn wait_for_owner(
        &self,
        owner: &str,
        receive: mpsc::Receiver<ByteStream>,
    ) -> Result<ByteStream, String> {
        let deadline = Instant::now() + OWNER_WAIT;
        loop {
            if !self.handle.client_is_connected(owner) {
                return Err("The tunnel has no connected owner.".into());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("The owner did not answer the connection request.".into());
            }
            match receive.recv_timeout(left.min(POLL)) {
                Ok(stream) => return Ok(stream),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("The tunnel closed.".into());
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn retire_peer(&self) {
        let Flavor::Listen {
            target:
                Target::Surface {
                    server,
                    host,
                    surface,
                    access: Some(access),
                    retire_remote: true,
                },
            ..
        } = &self.config.flavor
        else {
            return;
        };
        let (server, host, surface, access) =
            (server.clone(), host.clone(), *surface, access.clone());
        let spawned = std::thread::Builder::new().name("paneflow-tunnel-retire".into()).spawn(move || {
            let Some(server) = server.upgrade() else { return };
            let result = with_remote(&server, &host, |_, mut control| {
                let reply = control.call("surface.call", json!({"surface_id":surface,"method":"retire","args":{"access":access}}))
                    .map_err(|error| error.to_string())?;
                if reply["error"].is_object() && reply["error"]["code"] != "not_found" {
                    return Err(reply["error"].to_string());
                }
                Ok(())
            });
            if let Err(error) = result { log::warn!("paneflow-tunnel: could not close remote dial surface {surface} on {host}: {error}"); }
        });
        if let Err(error) = spawned {
            log::warn!(
                "paneflow-tunnel: cannot start remote close for dial surface {surface}: {error}"
            );
        }
    }

    fn info(&self) -> Value {
        let orphaned = matches!(
            self.config.flavor,
            Flavor::Listen {
                target: Target::Owner,
                ..
            }
        ) && self
            .owner
            .as_deref()
            .is_none_or(|owner| !self.handle.client_is_connected(owner));
        let active = lock(&self.active);
        let flavor = match self.config.flavor {
            Flavor::Dial(_) => "dial",
            Flavor::Listen { .. } => "listen",
        };
        let state = if active.stopped {
            "closed"
        } else if active.listener_failed {
            "unavailable"
        } else {
            "ready"
        };
        let mut answer = json!({
            "flavor":flavor, "state":state, "connections":active.sockets.len(), "orphaned":orphaned
        });
        if let Flavor::Dial(target) = &self.config.flavor {
            answer["target"] = json!(target.label());
        }
        if self.config.ssh_agent {
            answer["ssh_agent"] = json!(true);
        }
        if self.config.access.is_some() {
            answer["provisioned"] = json!(true);
        }
        for (field, value) in [
            ("address", &self.address),
            ("requested_path", &self.config.requested_path),
            ("client_address", &self.config.client_address),
            ("client_target", &self.config.client_target),
            ("last_owner", &self.owner),
            ("error", &active.issue),
        ] {
            if let Some(value) = value.as_ref() {
                answer[field] = json!(value);
            }
        }
        answer
    }
}

struct Connection<'a> {
    run: &'a Run,
    id: uuid::Uuid,
}

impl Connection<'_> {
    fn add(&self, socket: Arc<Socket>) -> bool {
        let mut active = lock(&self.run.active);
        if active.stopped {
            return false;
        }
        if let Some(sockets) = active.sockets.get_mut(&self.id) {
            sockets.push(socket);
        }
        true
    }

    fn stream(&self, stream: Arc<ByteStream>) -> bool {
        let mut active = lock(&self.run.active);
        if active.stopped {
            stream.end(EndCode::SurfaceClosed);
            return false;
        }
        active.streams.insert(self.id, stream);
        true
    }
}

impl Drop for Connection<'_> {
    fn drop(&mut self) {
        let mut active = lock(&self.run.active);
        active.sockets.remove(&self.id);
        active.streams.remove(&self.id);
    }
}

impl RunningSurface for Run {
    fn call(&self, method: &str, args: Map<String, Value>) -> Result<Value, ServeError> {
        match method {
            "info" => Ok(self.info()),
            "retire" if matches!(self.config.flavor, Flavor::Dial(_)) => {
                let given = args.get("access").and_then(Value::as_str);
                if !self
                    .config
                    .access
                    .as_ref()
                    .is_some_and(|key| given == Some(key.as_str()))
                {
                    return Err(invalid("The dial surface requires its provisioning key."));
                }
                self.handle.close()
            }
            _ => Err(ServeError::method_not_found(method)),
        }
    }

    fn stream(&self, stream: SurfaceStream) {
        if stream.subprotocol != BYTES_SUBPROTOCOL {
            return stream.bytes.end(EndCode::SubprotocolNotSupported);
        }
        let Some(reference) = stream
            .reference
            .strip_prefix("conn:")
            .filter(|name| !name.is_empty())
        else {
            return stream.bytes.end(EndCode::RefNotFound);
        };
        let owner = self.owner.as_deref() == Some(stream.client_id.as_str());
        let keyed = self.config.access.as_ref().is_some_and(|access| {
            reference
                .strip_prefix(access)
                .and_then(|rest| rest.strip_prefix(':'))
                .is_some_and(|rest| !rest.is_empty())
        });
        if !owner && !keyed {
            return stream.bytes.end(EndCode::Policy);
        }
        match &self.config.flavor {
            Flavor::Dial(target) => {
                let Some(id) = self.reserve() else {
                    return stream.bytes.end(EndCode::ResourceExhausted);
                };
                let connection = Connection { run: self, id };
                match target.connect() {
                    Ok(socket) => {
                        let socket = Arc::new(socket);
                        let bytes = Arc::new(stream.bytes);
                        if connection.add(Arc::clone(&socket))
                            && connection.stream(Arc::clone(&bytes))
                        {
                            relay_bytes(&socket, &bytes);
                        }
                    }
                    Err(error) => {
                        lock(&self.active).issue = Some(error.to_string());
                        stream.bytes.end(EndCode::Internal);
                    }
                }
            }
            Flavor::Listen { .. } => {
                let answer = lock(&self.active).pending.remove(&stream.reference);
                if let Some(answer) = answer {
                    if let Err(error) = answer.send(stream.bytes) {
                        error.0.end(EndCode::RefNotFound);
                    }
                } else {
                    stream.bytes.end(EndCode::RefNotFound);
                }
            }
        }
    }

    fn draw(&self, screen: Screen) -> Result<(), String> {
        let mut displayed = String::new();
        while !screen.is_closed() {
            let info = self.info();
            let value = |key: &str| info[key].as_str().unwrap_or_default();
            let content = format!(
                "Tunnel\n{}\n{}\nActive connections: {}\n{}",
                value("address").to_owned() + value("target"),
                value("state"),
                info["connections"],
                value("error")
            );
            if content != displayed {
                screen.tell(&content).map_err(|error| error.to_string())?;
                displayed = content;
            }
            if let Waited::Closed = screen.wait(Some(POLL)) {
                break;
            }
        }
        Ok(())
    }

    fn stop(&self) {
        lock(&self.agent).take();
        {
            let mut active = lock(&self.active);
            active.stopped = true;
            active.pending.clear();
            for stream in active.streams.values() {
                stream.end(EndCode::SurfaceClosed);
            }
            for socket in active.sockets.values().flatten() {
                socket.shutdown(Shutdown::Both);
            }
        }
        if let Some(listener) = lock(&self.listener).take() {
            listener.thread().unpark();
            let _ = listener.join();
        }
    }

    fn removed(&self) {
        self.stop();
        self.retire_peer();
    }
}

#[cfg(unix)]
fn agent_path(home: &Path, surface: u64) -> PathBuf {
    paneflow_home::runtime_dir()
        .join(format!(
            "pf-agent-{}",
            paneflow_home::home_fingerprint(home)
        ))
        .join(format!("f{surface:x}"))
}

#[cfg(windows)]
fn agent_path(home: &Path, surface: u64) -> PathBuf {
    PathBuf::from(format!(
        r"\\.\pipe\paneflow-agent-{}-f{surface:x}",
        paneflow_home::home_fingerprint(home)
    ))
}

fn invalid(error: impl std::fmt::Display) -> ServeError {
    ServeError::invalid_params(error.to_string())
}

fn bind_error(address: &Address, error: io::Error) -> ServeError {
    listener_error(&address.label(), error)
}

fn listener_error(address: &str, error: io::Error) -> ServeError {
    let message = format!("Cannot listen on {address}: {error}");
    if matches!(
        error.kind(),
        io::ErrorKind::AddrInUse | io::ErrorKind::AlreadyExists
    ) {
        ServeError {
            code: paneflow_host::protocol::ERR_CONFLICT,
            message,
            data: None,
        }
    } else {
        invalid(message)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn transfer(
    mut read: impl FnMut(&mut [u8]) -> io::Result<usize>,
    mut write: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let mut buffer = [0; 16 * 1024];
    loop {
        match read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(length) => write(&buffer[..length])?,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

fn relay_bytes(socket: &Socket, bytes: &ByteStream) {
    std::thread::scope(|scope| {
        let reading = std::thread::Builder::new()
            .name("paneflow-tunnel-to-wire".into())
            .spawn_scoped(scope, || {
                match transfer(
                    |buffer| socket.read(buffer),
                    |buffer| bytes.write_all(buffer),
                ) {
                    Ok(()) => bytes.finish_writing(),
                    Err(_) => {
                        bytes.end(EndCode::Aborted);
                        socket.shutdown(Shutdown::Both);
                    }
                }
            });
        if reading.is_err() {
            bytes.end(EndCode::ResourceExhausted);
            return;
        }
        match transfer(|buffer| bytes.read(buffer), |buffer| socket.write(buffer)) {
            Ok(()) => socket.shutdown(Shutdown::Write),
            Err(_) => {
                bytes.end(EndCode::Aborted);
                socket.shutdown(Shutdown::Both);
            }
        }
    });
    if bytes.ended().is_none() {
        bytes.end(EndCode::Ok);
    }
}

fn bridge(first: &Socket, second: &Socket) {
    let copy = |from: &Socket, to: &Socket| match transfer(
        |buffer| from.read(buffer),
        |buffer| to.write(buffer),
    ) {
        Ok(()) => to.shutdown(Shutdown::Write),
        Err(_) => {
            from.shutdown(Shutdown::Both);
            to.shutdown(Shutdown::Both);
        }
    };
    std::thread::scope(|scope| {
        if std::thread::Builder::new()
            .name("paneflow-tunnel-copy".into())
            .spawn_scoped(scope, || copy(first, second))
            .is_ok()
        {
            copy(second, first);
        }
    });
}

fn remote_bytes(
    server: &SessionHost,
    host_id: &str,
    surface: u64,
    access: Option<&str>,
    connection: uuid::Uuid,
) -> Result<(Box<Control>, ByteStream), String> {
    let key = access
        .map(|access| format!("{access}:"))
        .unwrap_or_default();
    let reference = format!("conn:{key}{}", connection.simple());
    with_remote(server, host_id, |endpoint, mut control| {
        let reply = control
            .call(
                "data.connect",
                json!({"surface_id":surface, "ref":reference, "subprotocol":BYTES_SUBPROTOCOL}),
            )
            .map_err(|error| error.to_string())?;
        let ticket = reply["payload"]["ticket"]
            .as_str()
            .ok_or_else(|| reply["error"].to_string())?;
        let ticket =
            Ticket::decode(ticket).ok_or("The remote server returned an invalid ticket.")?;
        let stream = bytes::open(&endpoint, BYTES_SUBPROTOCOL, ticket, WAIT)
            .map_err(|error| error.to_string())?;
        Ok((control, stream))
    })
}

fn with_remote<T>(
    server: &SessionHost,
    host_id: &str,
    mut work: impl FnMut(paneflow_wire::Endpoint, Box<Control>) -> Result<T, String>,
) -> Result<T, String> {
    let host = server
        .known_server(host_id)
        .map_err(|error| error.to_string())?;
    let revision = paneflow_api::history::API_REVISION;
    let first_tunnel = paneflow_api::history::TUNNEL_REVISION;
    paneflow_host::remote::connect(
        &host,
        server.home(),
        &paneflow_host::ssh::Questions::unattended(),
        |endpoint| {
            let Opened::Welcome(control) =
                Control::open(&endpoint, &hello(revision, first_tunnel, None), WAIT)
                    .map_err(|error| error.to_string())?
            else {
                return Err("The remote server refused control.".into());
            };
            work(endpoint, control)
        },
    )
    .map(|(stream, _, _)| stream)
}
