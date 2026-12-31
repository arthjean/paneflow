use super::STEP;
use super::client::{Credentials, Entry, Unreached, reach};
use super::obstacle::Obstacle;
use super::quic::{self, Entrance, Paths, Stream};
use crate::server::network::Network;
use iroh::Endpoint;
use iroh::endpoint::Connection;
use paneflow_relay_protocol::Identity;
use paneflow_wire::http::refused_unpaired_device;
use paneflow_wire::transport::RemoteStream;
use paneflow_wire::{ApiError, ErrorCode};
use std::any::Any;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::Duration;
use tokio::task::AbortHandle;

const KEPT: Duration = Duration::from_secs(300);
const CHECKED_EVERY: Duration = Duration::from_secs(30);
const TICK: Duration = Duration::from_secs(5);
const FAREWELL: Duration = Duration::from_secs(2);

pub(crate) struct Tunnels(Arc<Pool>);

struct Pool {
    slots: Mutex<Slots>,
    paths: Paths,
}

#[derive(Default)]
struct Slots {
    by_server: BTreeMap<String, Arc<Slot>>,
    is_ticking: bool,
    is_closed: bool,
}

struct Slot {
    home: PathBuf,
    server: String,
    usage: Mutex<Usage>,
    tunnel: Mutex<Option<Tunnel>>,
}

struct Usage {
    streams: usize,
    idle_since: Duration,
}

struct Tunnel {
    credentials: Credentials,
    checked: Duration,
    endpoint: Endpoint,
    connection: Connection,
    watch: AbortHandle,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.watch.abort();
        self.connection.close(quic::DONE, b"");
        let endpoint = self.endpoint.clone();
        if let Ok(runtime) = quic::runtime() {
            runtime.spawn(async move { endpoint.close().await });
        }
    }
}

struct Use {
    pool: Arc<Pool>,
    slot: Arc<Slot>,
}

impl Drop for Use {
    fn drop(&mut self) {
        let mut usage = self.slot.usage();
        usage.streams -= 1;
        usage.idle_since = self.pool.paths.clock.now();
    }
}

struct Carried {
    stream: Stream,
    _use: Use,
    _caller: Box<dyn Any + Send + Sync>,
}

impl RemoteStream for Carried {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.stream.recv(buffer, timeout)
    }

    fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()> {
        self.stream.send_all(payload, timeout)
    }

    fn send_while(
        &self,
        payload: &[u8],
        timeout: Duration,
        waits_longer: &dyn Fn() -> Option<Duration>,
    ) -> io::Result<()> {
        self.stream.send_while(payload, timeout, waits_longer)
    }

    fn break_off(&self) {
        self.stream.break_off();
    }
}

impl Slot {
    fn usage(&self) -> MutexGuard<'_, Usage> {
        self.usage.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Default for Tunnels {
    fn default() -> Self {
        Self::on(Arc::default())
    }
}

impl Tunnels {
    pub(crate) fn on(network: Arc<Network>) -> Self {
        let paths = Paths {
            network,
            ..Paths::default()
        };
        Self::through(paths)
    }

    pub(super) fn through(paths: Paths) -> Self {
        Self(Arc::new(Pool {
            slots: Mutex::default(),
            paths,
        }))
    }

    pub(crate) fn dial(
        &self,
        home: &Path,
        server: &str,
        caller: impl Any + Send + Sync,
    ) -> Result<Box<dyn RemoteStream>, ApiError> {
        let entry = Entry::load(home, server).map_err(|error| match error.kind() {
            io::ErrorKind::InvalidInput => ApiError::new(
                ErrorCode::BadRequest,
                "server must be the ID of a paired server.",
            ),
            io::ErrorKind::NotFound => ApiError::new(
                ErrorCode::NotFound,
                "This device has not paired with that server.",
            ),
            _ => ApiError::new(ErrorCode::Conflict, "Could not read the pairing."),
        })?;
        let held = self.0.hold(home, server).ok_or_else(stopping)?;
        let stream = self.0.stream(&held.slot, &entry)?;
        Ok(Box::new(Carried {
            stream,
            _use: held,
            _caller: Box::new(caller),
        }))
    }

    #[cfg(test)]
    pub(super) fn sweep(&self) {
        self.0.sweep();
    }

    #[cfg(test)]
    pub(super) fn open_tunnels(&self) -> usize {
        self.0.slots().by_server.len()
    }

    #[cfg(test)]
    pub(super) fn connection(&self, server: &str) -> Connection {
        let slot = Arc::clone(&self.0.slots().by_server[server]);
        let tunnel = slot.tunnel.lock().unwrap();
        tunnel.as_ref().unwrap().connection.clone()
    }

    pub(crate) fn close(&self) {
        let slots = {
            let mut slots = self.0.slots();
            slots.is_closed = true;
            std::mem::take(&mut slots.by_server)
        };
        for slot in slots.into_values() {
            let tunnel = match slot.tunnel.try_lock() {
                Ok(mut tunnel) => tunnel.take(),
                Err(TryLockError::Poisoned(tunnel)) => tunnel.into_inner().take(),
                Err(TryLockError::WouldBlock) => None,
            };
            if let Some(tunnel) = tunnel {
                let endpoint = tunnel.endpoint.clone();
                drop(tunnel);
                let _ = quic::within(FAREWELL, async {
                    endpoint.closed().await;
                    Ok(())
                });
            }
        }
    }
}

impl Pool {
    fn slots(&self) -> MutexGuard<'_, Slots> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn hold(self: &Arc<Self>, home: &Path, server: &str) -> Option<Use> {
        let mut slots = self.slots();
        if slots.is_closed {
            return None;
        }
        let slot = Arc::clone(slots.by_server.entry(server.to_owned()).or_insert_with(|| {
            Arc::new(Slot {
                home: home.into(),
                server: server.to_owned(),
                usage: Mutex::new(Usage {
                    streams: 0,
                    idle_since: self.paths.clock.now(),
                }),
                tunnel: Mutex::default(),
            })
        }));
        slot.usage().streams += 1;
        if !slots.is_ticking {
            let pool = Arc::downgrade(self);
            let ticker = std::thread::Builder::new()
                .name("pairing-tunnels".into())
                .spawn(move || {
                    loop {
                        std::thread::sleep(TICK);
                        let Some(pool) = pool.upgrade() else { return };
                        pool.sweep();
                        let mut slots = pool.slots();
                        if slots.by_server.is_empty() {
                            slots.is_ticking = false;
                            return;
                        }
                    }
                });
            slots.is_ticking = ticker.is_ok();
        }
        drop(slots);
        Some(Use {
            pool: Arc::clone(self),
            slot,
        })
    }

    fn sweep(&self) {
        let now = self.paths.clock.now();
        let mut closing = Vec::new();
        self.slots().by_server.retain(|_, slot| {
            let mut tunnel = match slot.tunnel.try_lock() {
                Ok(tunnel) => tunnel,
                Err(TryLockError::Poisoned(tunnel)) => tunnel.into_inner(),
                Err(TryLockError::WouldBlock) => return true,
            };
            let usage = slot.usage();
            let is_idle = usage.streams == 0 && now.saturating_sub(usage.idle_since) >= KEPT;
            let is_outdated = tunnel.as_mut().is_some_and(|tunnel| {
                let is_due = now.saturating_sub(tunnel.checked) >= CHECKED_EVERY;
                if is_due {
                    tunnel.checked = now;
                }
                is_due
                    && Entry::load(&slot.home, &slot.server)
                        .map_or(true, |entry| !tunnel.is_for(&entry.credentials))
            });
            let is_closed = tunnel
                .as_ref()
                .is_some_and(|tunnel| tunnel.connection.close_reason().is_some());
            if is_idle || is_outdated || is_closed {
                closing.extend(tunnel.take());
            }
            usage.streams > 0 || tunnel.is_some()
        });
        drop(closing);
    }

    fn stream(&self, slot: &Slot, entry: &Entry) -> Result<Stream, ApiError> {
        let mut held = slot.tunnel.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(tunnel) = held.as_ref()
            && tunnel.is_for(&entry.credentials)
            && let Ok(stream) = Stream::open(tunnel.connection.clone(), STEP)
        {
            return Ok(stream);
        }
        *held = None;
        let tunnel = self.open(entry)?;
        if self.slots().is_closed {
            return Err(stopping());
        }
        let stream = Stream::open(tunnel.connection.clone(), STEP)
            .map_err(|_| explain(Unreached::Silent, entry))?;
        *held = Some(tunnel);
        Ok(stream)
    }

    fn open(&self, entry: &Entry) -> Result<Tunnel, ApiError> {
        let unreadable = |_| ApiError::new(ErrorCode::Conflict, "Could not read the pairing.");
        let credentials = &entry.credentials;
        let (Some(server), Some(route)) = (&credentials.server, &credentials.relay) else {
            return Err(ApiError::new(
                ErrorCode::NotSupported,
                format!(
                    "{} has no relay. Set server.pairing.relay on it, then connect to it once on its own network.",
                    entry.name()
                ),
            ));
        };
        let relay = route.relay().map_err(unreadable)?;
        let space = relay.server_space(&Identity::new(*server));
        let key = credentials.device().map_err(unreadable)?;
        let entrance = Entrance {
            seed: quic::seed(&key).map_err(unreadable)?,
            space: &space,
            token: None,
            discovery: route.discovery,
            protocol: quic::API,
            paths: &self.paths,
            takes_calls: false,
        };
        let runtime =
            quic::runtime().map_err(|_| explain(Unreached::Relay(Obstacle::Other), entry))?;
        let (endpoint, connection) = runtime
            .block_on(reach(&entrance, server))
            .map_err(|unreached| explain(unreached, entry))?;
        let watched = endpoint.clone();
        let watch = runtime
            .spawn(async move {
                quic::denied(&watched).await;
                watched.close().await;
            })
            .abort_handle();
        Ok(Tunnel {
            credentials: credentials.clone(),
            checked: self.paths.clock.now(),
            endpoint,
            connection,
            watch,
        })
    }
}

impl Tunnel {
    fn is_for(&self, credentials: &Credentials) -> bool {
        self.credentials.key == credentials.key
            && self.credentials.server == credentials.server
            && self.credentials.relay == credentials.relay
    }
}

pub(crate) fn stopping() -> ApiError {
    ApiError::new(ErrorCode::Conflict, "This server is stopping.")
}

fn explain(unreached: Unreached, entry: &Entry) -> ApiError {
    let name = entry.name();
    match unreached {
        Unreached::Refused | Unreached::Occupied | Unreached::Expired => refused_unpaired_device(),
        Unreached::Relay(obstacle) => ApiError::new(
            ErrorCode::Internal,
            format!("Could not reach the relay of {name}. {}", obstacle.advice()),
        )
        .with_status(502),
        Unreached::Offline | Unreached::Silent => ApiError::new(
            ErrorCode::Timeout,
            format!(
                "{name} did not answer. It may be off or unable to reach the network, or it may have removed this device. If it removed this device, ask its owner for a new pairing link and pair again."
            ),
        ),
    }
}
