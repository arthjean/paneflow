use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use paneflow_wire::bytes::{ByteStream, EndCode};
use paneflow_wire::link::Link;
use serde_json::json;

use crate::app::wake::AppWake;

mod address;
mod listener;

pub(crate) use address::{Address, Target};

const MAX_CONNECTIONS: usize = 128;
const ANSWER: Duration = Duration::from_secs(8);
const START: Duration = Duration::from_secs(30);
const RETURN: Duration = Duration::from_secs(60);
const PAUSE: Duration = Duration::from_millis(100);
const NO_PORT: &str = "Paneflow could not listen on that port on this computer.";
const NO_FREE_PORT: &str = "Paneflow could not listen on a port on this computer.";
const NOT_CONNECTED: &str = "The connection to the host was lost.";
const CLOSED_THERE: &str = "The tunnel was closed on the host.";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
pub(crate) struct Route {
    link: Mutex<Option<Link>>,
    changed: Condvar,
}

impl Route {
    pub(crate) fn lead_to(&self, link: Option<Link>) {
        *lock(&self.link) = link;
        self.changed.notify_all();
    }

    fn within(&self, patience: Duration) -> Option<Link> {
        let until = Instant::now() + patience;
        let mut link = lock(&self.link);
        loop {
            if let Some(link) = link.as_ref() {
                return Some(link.clone());
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            link = self
                .changed
                .wait_timeout(link, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    Starting,
    Ready { port: u16, connections: usize },
    Ended(String),
}

struct Connection {
    socket: Arc<TcpStream>,
    stream: Option<Arc<ByteStream>>,
}

#[derive(Default)]
struct State {
    port: Option<u16>,
    surface: Option<u64>,
    connections: BTreeMap<u64, Connection>,
    accepted: u64,
    ended: Option<String>,
    closed: bool,
}

impl State {
    fn hang_up(&mut self) {
        self.closed = true;
        for connection in self.connections.values() {
            if let Some(stream) = &connection.stream {
                stream.end(EndCode::Aborted);
            }
            let _ = connection.socket.shutdown(Shutdown::Both);
        }
    }
}

struct Shared {
    target: Target,
    workspace: Option<u64>,
    access: String,
    route: Arc<Route>,
    wake: AppWake,
    needs_the_same_port: bool,
    state: Mutex<State>,
}

pub(crate) struct PortForward {
    shared: Arc<Shared>,
    listening: Option<JoinHandle<()>>,
}

impl PortForward {
    pub(crate) fn start(
        target: Target,
        workspace: Option<u64>,
        route: Arc<Route>,
        wake: AppWake,
        needs_the_same_port: bool,
    ) -> Self {
        let shared = Arc::new(Shared {
            target,
            workspace,
            access: uuid::Uuid::new_v4().simple().to_string(),
            route,
            wake,
            needs_the_same_port,
            state: Mutex::default(),
        });
        let serving = Arc::clone(&shared);
        let spawned = std::thread::Builder::new()
            .name("paneflow-forward".into())
            .spawn(move || {
                if let Err(reason) = serving.serve() {
                    serving.end(reason);
                }
            });
        let listening = match spawned {
            Ok(listening) => Some(listening),
            Err(error) => {
                shared.end(error.to_string());
                None
            }
        };
        Self { shared, listening }
    }

    pub(crate) fn target(&self) -> &Target {
        &self.shared.target
    }

    pub(crate) fn stage(&self) -> Stage {
        let state = lock(&self.shared.state);
        match (&state.ended, state.surface, state.port) {
            (Some(reason), ..) => Stage::Ended(reason.clone()),
            (None, Some(_), Some(port)) => Stage::Ready {
                port,
                connections: state.connections.len(),
            },
            _ => Stage::Starting,
        }
    }

    pub(crate) fn close(&mut self) -> Option<JoinHandle<()>> {
        let listening = self.listening.take()?;
        let port = {
            let mut state = lock(&self.shared.state);
            state.hang_up();
            state.port
        };
        let shared = Arc::clone(&self.shared);
        let retired = std::thread::Builder::new()
            .name("paneflow-forward-close".into())
            .spawn(move || {
                if let Some(port) = port.filter(|_| !listening.is_finished()) {
                    let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, port));
                }
                let _ = listening.join();
                shared.retire();
            });
        retired
            .inspect_err(|error| log::warn!("paneflow-forward: cannot close a tunnel: {error}"))
            .ok()
    }
}

impl Drop for PortForward {
    fn drop(&mut self) {
        self.close();
    }
}

impl Shared {
    fn serve(self: &Arc<Self>) -> Result<(), String> {
        let listener = self.listen()?;
        let port = listener
            .local_addr()
            .map_err(|error| error.to_string())?
            .port();
        let surface = self.dial(port)?;
        {
            let mut state = lock(&self.state);
            state.surface = Some(surface);
            state.port = Some(port);
            if state.closed {
                return Ok(());
            }
        }
        self.wake.notify();
        self.accept_from(&listener, surface);
        Ok(())
    }

    fn listen(&self) -> Result<TcpListener, String> {
        let wanted = self.target.port;
        let told = |error: &std::io::Error| log::warn!("paneflow-forward: cannot listen: {error}");
        if !self.needs_the_same_port {
            return listener::on_this_computer(wanted)
                .inspect_err(told)
                .map_err(|_| NO_FREE_PORT.to_owned());
        }
        listener::at_that_port(wanted)
            .inspect_err(told)
            .map_err(|error| {
                if listener::is_taken(&error) {
                    format!("Another program on this computer is using port {wanted}.")
                } else {
                    NO_PORT.to_owned()
                }
            })
    }

    fn dial(&self, port: u16) -> Result<u64, String> {
        let link = self.route.within(ANSWER).ok_or(NOT_CONNECTED)?;
        let mut params = json!({
            "variant": "tunnel.dial",
            "options": {
                "host": self.target.host,
                "port": self.target.port,
                "client_address": format!("127.0.0.1:{port}"),
                "access": self.access,
            },
            "label": format!("fwd -L {port}:{}", self.target),
            "detached": true,
        });
        if let Some(workspace) = self.workspace {
            params["workspace_id"] = json!(workspace);
        }
        link.call("surface.create", params, START)
            .map_err(|error| error.message)?["surface_id"]
            .as_u64()
            .ok_or_else(|| "The server did not name the tunnel.".to_owned())
    }

    fn accept_from(self: &Arc<Self>, listener: &TcpListener, surface: u64) {
        loop {
            let accepted = listener.accept();
            if lock(&self.state).closed {
                return;
            }
            match accepted {
                Ok((socket, _)) => self.connect(Arc::new(socket), surface),
                Err(error) => {
                    log::debug!("paneflow-forward: a connection failed: {error}");
                    std::thread::sleep(PAUSE);
                }
            }
        }
    }

    fn connect(self: &Arc<Self>, socket: Arc<TcpStream>, surface: u64) {
        let id = {
            let mut state = lock(&self.state);
            if state.connections.len() >= MAX_CONNECTIONS {
                return;
            }
            state.accepted += 1;
            let id = state.accepted;
            let connection = Connection {
                socket: Arc::clone(&socket),
                stream: None,
            };
            state.connections.insert(id, connection);
            id
        };
        self.wake.notify();
        let shared = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("paneflow-forward-connection".into())
            .spawn(move || {
                shared.relay(id, &socket, surface);
                shared.disconnect(id);
            });
        if let Err(error) = spawned {
            log::warn!("paneflow-forward: cannot serve a connection: {error}");
            self.disconnect(id);
        }
    }

    fn disconnect(&self, id: u64) {
        lock(&self.state).connections.remove(&id);
        self.wake.notify();
    }

    fn relay(&self, id: u64, socket: &TcpStream, surface: u64) {
        let Some(link) = self.route.within(ANSWER) else {
            return;
        };
        let reference = format!("conn:{}:{id}", self.access);
        let stream = match link.open_bytes(surface, &reference, ANSWER) {
            Ok(stream) => Arc::new(stream),
            Err(error) if !error.is_transport() && error.code == "not_found" => {
                lock(&self.state).surface = None;
                return self.end(CLOSED_THERE.into());
            }
            Err(error) => {
                log::debug!("paneflow-forward: the host refused a connection: {error}");
                return;
            }
        };
        {
            let mut state = lock(&self.state);
            if state.closed {
                return stream.end(EndCode::Aborted);
            }
            if let Some(connection) = state.connections.get_mut(&id) {
                connection.stream = Some(Arc::clone(&stream));
            }
        }
        paneflow_wire::relay::relay(socket, &stream);
    }

    fn end(&self, reason: String) {
        {
            let mut state = lock(&self.state);
            if !state.closed {
                state.ended = Some(reason);
                state.hang_up();
            }
        }
        self.wake.notify();
    }

    fn retire(&self) {
        let Some(surface) = lock(&self.state).surface.take() else {
            return;
        };
        let Some(link) = self.route.within(RETURN) else {
            log::warn!("paneflow-forward: the host never came back to close tunnel {surface}");
            return;
        };
        let retired = link.call(
            "surface.call",
            json!({"surface_id": surface, "method": "retire", "args": {"access": self.access}}),
            ANSWER,
        );
        if let Err(error) = retired.or_else(|error| {
            if error.code == "not_found" {
                Ok(json!({}))
            } else {
                Err(error)
            }
        }) {
            log::warn!("paneflow-forward: could not close tunnel {surface}: {error}");
        }
    }
}
