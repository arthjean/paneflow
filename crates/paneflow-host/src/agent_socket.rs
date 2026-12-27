use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use interprocess::local_socket::{ListenerNonblockingMode, prelude::*};
use paneflow_config::schema::{SessionGeneration, SessionId, WorkspaceId};
use paneflow_wire::Duplex;
use paneflow_wire::transport::{Peer, RecvHalf, SendHalf, is_timeout};

const POLL: Duration = Duration::from_millis(100);
const WAIT: Duration = Duration::from_secs(8);
const MAX_ACTIVE: usize = 32;

type Forwards = Arc<Mutex<HashMap<WorkspaceId, PathBuf>>>;

pub(crate) struct Forwarded {
    forwards: Forwards,
    workspace: WorkspaceId,
}

impl Drop for Forwarded {
    fn drop(&mut self) {
        lock(&self.forwards).remove(&self.workspace);
    }
}

pub(crate) struct Agents {
    original: Option<PathBuf>,
    forwards: Forwards,
    sessions: Mutex<HashMap<SessionId, Proxy>>,
}

impl Agents {
    pub(crate) fn new() -> Self {
        let original = std::env::var_os("SSH_AUTH_SOCK")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from);
        #[cfg(windows)]
        let original = original.or_else(|| Some(PathBuf::from(r"\\.\pipe\openssh-ssh-agent")));
        Self {
            original,
            forwards: Arc::default(),
            sessions: Mutex::default(),
        }
    }

    pub(crate) fn forward(
        &self,
        workspace: &WorkspaceId,
        socket: PathBuf,
    ) -> io::Result<Forwarded> {
        let mut forwards = lock(&self.forwards);
        if forwards.contains_key(workspace) {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "The workspace already has a forwarded SSH agent.",
            ));
        }
        forwards.insert(workspace.clone(), socket);
        Ok(Forwarded {
            forwards: Arc::clone(&self.forwards),
            workspace: workspace.clone(),
        })
    }

    pub(crate) fn target(&self, workspace: Option<&WorkspaceId>) -> Option<PathBuf> {
        workspace
            .and_then(|workspace| lock(&self.forwards).get(workspace).cloned())
            .or_else(|| self.original.clone())
    }

    pub(crate) fn ensure(
        &self,
        home: &Path,
        session: &SessionId,
        generation: SessionGeneration,
        target: impl Fn() -> Option<PathBuf> + Send + Sync + 'static,
    ) -> io::Result<PathBuf> {
        let mut sessions = lock(&self.sessions);
        if let Some(proxy) = sessions.get_mut(session) {
            proxy.generation = generation;
            return Ok(proxy.path.clone());
        }
        let path = endpoint(home, session);
        #[cfg(unix)]
        if let Some(parent) = path.parent() {
            paneflow_home::create_private_dir_all(parent)?;
        }
        let listener = crate::server::bind_owner_only(&path, "paneflow-agent")?;
        listener.set_nonblocking(ListenerNonblockingMode::Accept)?;
        let stop = Arc::new(Closed::default());
        let active = Arc::clone(&stop);
        let target = Arc::new(target);
        let thread = std::thread::Builder::new()
            .name("paneflow-agent-socket".into())
            .spawn(move || {
                while !active.stopped.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok(stream) => {
                            let Ok(connection) = Duplex::accepted(stream, Vec::new()) else {
                                continue;
                            };
                            #[cfg(unix)]
                            if connection
                                .peer()
                                .socket_fd()
                                .and_then(|fd| paneflow_peer::peer_uid(fd).ok())
                                != Some(unsafe { libc::geteuid() })
                            {
                                continue;
                            }
                            let target = Arc::clone(&target);
                            let Some(using) = Use::take(&active, connection.peer()) else {
                                continue;
                            };
                            let _ = std::thread::Builder::new()
                                .name("paneflow-agent-connection".into())
                                .spawn(move || {
                                    let Some(path) = target() else { return };
                                    match Duplex::connect(&path, WAIT) {
                                        Ok(remote) if using.add(remote.peer()) => {
                                            relay(connection, remote);
                                        }
                                        Ok(_) => {}
                                        Err(error) => log::warn!(
                                            "paneflow-agent: a pane cannot use the SSH agent: {}",
                                            paneflow_ipc_client::reaching_another_program(
                                                &path, error
                                            )
                                        ),
                                    }
                                });
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            std::thread::park_timeout(POLL)
                        }
                        Err(error) => {
                            log::warn!("paneflow-agent: cannot accept a connection: {error}");
                            break;
                        }
                    }
                }
            })?;
        sessions.insert(
            session.clone(),
            Proxy {
                path: path.clone(),
                stop,
                thread: Some(thread),
                generation,
            },
        );
        Ok(path)
    }

    pub(crate) fn close(&self, session: &SessionId) {
        let closed = lock(&self.sessions).remove(session);
        drop(closed);
    }

    pub(crate) fn close_generation(&self, session: &SessionId, generation: SessionGeneration) {
        let closed = {
            let mut sessions = lock(&self.sessions);
            if sessions
                .get(session)
                .is_some_and(|proxy| proxy.generation == generation)
            {
                sessions.remove(session)
            } else {
                None
            }
        };
        drop(closed);
    }
}

#[cfg(unix)]
fn endpoint(home: &Path, session: &SessionId) -> PathBuf {
    paneflow_home::runtime_dir()
        .join(format!(
            "pf-agent-{}",
            paneflow_home::home_fingerprint(home)
        ))
        .join(paneflow_home::home_fingerprint(Path::new(session.as_str())))
}

#[cfg(windows)]
fn endpoint(home: &Path, session: &SessionId) -> PathBuf {
    PathBuf::from(format!(
        r"\\.\pipe\paneflow-agent-{}-{}",
        paneflow_home::home_fingerprint(home),
        paneflow_home::home_fingerprint(Path::new(session.as_str()))
    ))
}

#[derive(Default)]
struct Closed {
    stopped: AtomicBool,
    open: Mutex<HashMap<uuid::Uuid, Vec<Peer>>>,
}

struct Proxy {
    path: PathBuf,
    stop: Arc<Closed>,
    thread: Option<std::thread::JoinHandle<()>>,
    generation: SessionGeneration,
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.stop.stopped.store(true, Ordering::Release);
        for peer in lock(&self.stop.open).values().flatten() {
            peer.break_off();
        }
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

struct Use {
    id: uuid::Uuid,
    state: Arc<Closed>,
}

impl Use {
    fn take(active: &Arc<Closed>, peer: Peer) -> Option<Self> {
        let mut open = lock(&active.open);
        if active.stopped.load(Ordering::Acquire) || open.len() >= MAX_ACTIVE {
            return None;
        }
        let id = uuid::Uuid::new_v4();
        open.insert(id, vec![peer]);
        Some(Self {
            id,
            state: Arc::clone(active),
        })
    }

    fn add(&self, peer: Peer) -> bool {
        let mut open = lock(&self.state.open);
        if self.state.stopped.load(Ordering::Acquire) {
            return false;
        }
        if let Some(ends) = open.get_mut(&self.id) {
            ends.push(peer);
        }
        true
    }
}

impl Drop for Use {
    fn drop(&mut self) {
        lock(&self.state.open).remove(&self.id);
    }
}

fn transfer(mut from: RecvHalf, mut to: SendHalf) {
    let mut buffer = [0; 16 * 1024];
    loop {
        match from.recv(&mut buffer, Instant::now() + WAIT) {
            Ok(0) => break,
            Ok(amount) => {
                if to.send_all(&buffer[..amount], WAIT).is_err() {
                    break;
                }
            }
            Err(error) if is_timeout(&error) => {}
            Err(_) => break,
        }
    }
    from.peer().break_off();
    to.peer().break_off();
}

fn relay(near: Duplex, far: Duplex) {
    let (near_recv, near_send) = near.split();
    let (far_recv, far_send) = far.split();
    std::thread::scope(|scope| {
        if std::thread::Builder::new()
            .name("paneflow-agent-reply".into())
            .spawn_scoped(scope, || transfer(far_recv, near_send))
            .is_ok()
        {
            transfer(near_recv, far_send);
        }
    });
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
