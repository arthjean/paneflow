use iroh::dns::{self, DnsResolver};
use iroh::endpoint::{Connection, QuicTransportConfig, RecvStream, SendStream, VarInt, presets};
use iroh::tls::CaTlsConfig;
use iroh::{
    Endpoint, EndpointAddr, EndpointId, NetReportConfig, RelayConfig, RelayMap, RelayMode,
    RelayProtocolVersion, RelayUrl, SecretKey, Watcher as _,
};
use paneflow_wire::transport::RemoteStream;
use std::cell::Cell;
use std::future::Future;
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use super::clock::Clock;
use super::{Hash, LONGEST_MESSAGE, Message, PairStream, STEP, framed};
use crate::server::MAX_CONNECTIONS;
use crate::server::network::Network;

pub(super) const API: &[u8] = b"paneflow/api/1";
pub(super) const PAIR: &[u8] = b"paneflow/pair/1";
pub(super) const REMOVED: VarInt = VarInt::from_u32(1);
pub(super) const REPLACED: VarInt = VarInt::from_u32(2);
pub(super) const ABANDONED: VarInt = VarInt::from_u32(3);
pub(super) const DONE: VarInt = VarInt::from_u32(0);
const SILENCE: Duration = Duration::from_secs(30);
const STRANGER_WINDOW: VarInt = VarInt::from_u32(64 * 1024);
const DEVICE_WINDOW: VarInt = VarInt::from_u32(16 * 1024 * 1024);

static RUNTIME: LazyLock<io::Result<Runtime>> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("pairing-relay")
        .enable_all()
        .build()
});

pub(super) fn runtime() -> io::Result<&'static Runtime> {
    RUNTIME
        .as_ref()
        .map_err(|error| io::Error::new(error.kind(), error.to_string()))
}

fn failed(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

pub(super) fn seed(key: &rcgen::KeyPair) -> io::Result<Hash> {
    const PREFIX: &[u8] = &[0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20];
    let der = key.serialized_der();
    let seed: Hash = der
        .windows(PREFIX.len())
        .position(|window| window == PREFIX)
        .and_then(|at| der.get(at + PREFIX.len()..)?.first_chunk())
        .copied()
        .ok_or(io::ErrorKind::InvalidData)?;
    if SecretKey::from_bytes(&seed).public().as_bytes()[..] != *key.public_key_raw() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(seed)
}

#[derive(Clone, Default)]
pub(super) struct Paths {
    pub(super) network: Arc<Network>,
    pub(super) clock: Clock,
    pub(super) only: Option<Vec<SocketAddr>>,
    pub(super) seen_as: Option<SocketAddr>,
    pub(super) trust: CaTlsConfig,
}

pub(super) struct Entrance<'a> {
    pub(super) seed: Hash,
    pub(super) space: &'a str,
    pub(super) token: Option<&'a str>,
    pub(super) discovery: Option<u16>,
    pub(super) protocol: &'static [u8],
    pub(super) paths: &'a Paths,
    pub(super) takes_calls: bool,
}

pub(super) fn resolver() -> dns::Builder {
    DnsResolver::builder()
        .with_system_defaults()
        .disable_fallback()
}

pub(super) fn trust_as_a_device(connection: &Connection) {
    connection.set_receive_window(DEVICE_WINDOW);
    connection.set_max_concurrent_bi_streams(VarInt::from_u32(MAX_CONNECTIONS as u32));
}

impl Entrance<'_> {
    pub(super) async fn bind(&self) -> io::Result<Endpoint> {
        self.paths.network.allowed()?;
        let url: RelayUrl = self.space.parse().map_err(failed)?;
        let mut relay = RelayConfig::from(url);
        match (self.discovery, &mut relay.quic) {
            (Some(port), Some(quic)) => quic.port = port,
            _ => relay.quic = None,
        }
        if let Some(token) = self.token {
            relay = relay.with_auth_token(token);
        }
        let mut probes = NetReportConfig::default();
        probes.captive_portal_check = false;
        let mut transport = QuicTransportConfig::builder()
            .max_idle_timeout(Some(SILENCE.try_into().map_err(failed)?))
            .max_concurrent_bidi_streams(VarInt::from_u32(u32::from(self.takes_calls)))
            .max_concurrent_uni_streams(DONE);
        if self.takes_calls {
            transport = transport.receive_window(STRANGER_WINDOW);
        }
        let mut builder = Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::from_bytes(&self.seed))
            .alpns(vec![self.protocol.to_vec()])
            .clear_address_lookup()
            .ca_tls_config(self.paths.trust.clone())
            .dns_resolver(resolver().build())
            .min_relay_protocol_version(RelayProtocolVersion::V3)
            .net_report_config(probes)
            .transport_config(transport.build())
            .relay_mode(RelayMode::Custom(RelayMap::from_iter([Arc::new(relay)])));
        if let Some(only) = &self.paths.only {
            builder = builder.clear_ip_transports();
            for address in only {
                builder = builder.bind_addr(*address).map_err(failed)?;
            }
        }
        if let Some(address) = self.paths.seen_as {
            builder = builder.external_addr(address);
        }
        builder.bind().await.map_err(failed)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Standing {
    Joining,
    Joined,
    Denied(String),
}

fn standing(relays: Vec<iroh::endpoint::RelayStatus>) -> Standing {
    if relays.iter().any(|relay| relay.is_connected()) {
        return Standing::Joined;
    }
    relays
        .iter()
        .find_map(|relay| relay.auth_denied_reason())
        .map_or(Standing::Joining, |reason| Standing::Denied(reason.into()))
}

pub(super) fn now(endpoint: &Endpoint) -> Standing {
    standing(endpoint.home_relay_status().get())
}

pub(super) async fn until<T>(
    endpoint: &Endpoint,
    mut settle: impl FnMut(Standing) -> Option<T>,
) -> T {
    let mut status = endpoint.home_relay_status();
    let mut relays = status.get();
    loop {
        if let Some(settled) = settle(standing(relays)) {
            return settled;
        }
        relays = match status.updated().await {
            Ok(relays) => relays,
            Err(_) => std::future::pending().await,
        };
    }
}

pub(super) async fn denied(endpoint: &Endpoint) -> String {
    until(endpoint, |standing| match standing {
        Standing::Denied(reason) => Some(reason),
        Standing::Joining | Standing::Joined => None,
    })
    .await
}

pub(super) fn address(server: &Hash, space: &str) -> io::Result<EndpointAddr> {
    let server = EndpointId::from_bytes(server).map_err(failed)?;
    Ok(EndpointAddr::new(server).with_relay_url(space.parse().map_err(failed)?))
}

pub(super) struct Stream {
    runtime: &'static Runtime,
    send: Arc<Mutex<SendStream>>,
    recv: Arc<Mutex<RecvStream>>,
    broken: CancellationToken,
    deadline: Instant,
    connection: Connection,
    entrance: Option<Endpoint>,
}

impl Stream {
    pub(super) fn new(
        (send, recv): (SendStream, RecvStream),
        connection: Connection,
    ) -> io::Result<Self> {
        Ok(Self {
            runtime: runtime()?,
            send: Arc::new(send.into()),
            recv: Arc::new(recv.into()),
            broken: CancellationToken::new(),
            deadline: Instant::now() + STEP,
            connection,
            entrance: None,
        })
    }

    pub(super) fn through(mut self, entrance: Endpoint) -> Self {
        self.entrance = Some(entrance);
        self
    }

    pub(super) async fn first_message(&self) -> io::Result<Message> {
        let mut recv = self.recv.lock().await;
        let mut size = [0; 2];
        recv.read_exact(&mut size).await.map_err(cut)?;
        let mut frame = [0; LONGEST_MESSAGE];
        let body = frame
            .get_mut(..usize::from(u16::from_be_bytes(size)))
            .ok_or(io::ErrorKind::InvalidData)?;
        recv.read_exact(body).await.map_err(cut)?;
        Ok(serde_json::from_slice(body)?)
    }

    pub(super) async fn answer(self, message: &Message) {
        let told = tokio::time::timeout(STEP, async {
            let bytes = framed(message).ok()?;
            self.send.lock().await.write_all(&bytes).await.ok()
        });
        if let Ok(Some(())) = told.await {
            self.finish().await;
        }
    }

    pub(super) async fn finish(self) {
        let _ = tokio::time::timeout(STEP, async {
            let _ = self.send.lock().await.finish();
            self.connection.closed().await
        })
        .await;
    }

    pub(super) fn open(connection: Connection, timeout: Duration) -> io::Result<Self> {
        let pair = within(timeout, async { connection.open_bi().await.map_err(cut) })?;
        Self::new(pair, connection)
    }

    fn left(&self) -> io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .ok_or(io::ErrorKind::TimedOut.into())
    }

    fn unless_broken<T>(
        &self,
        broken: io::Result<T>,
        work: impl Future<Output = io::Result<T>>,
    ) -> io::Result<T> {
        self.runtime.block_on(async {
            tokio::select! {
                biased;
                () = self.broken.cancelled() => broken,
                outcome = work => outcome,
            }
        })
    }
}

pub(super) fn within<T>(
    timeout: Duration,
    work: impl Future<Output = io::Result<T>>,
) -> io::Result<T> {
    runtime()?.block_on(async {
        tokio::time::timeout(timeout, work)
            .await
            .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
    })
}

fn cut(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionReset, error.to_string())
}

impl RemoteStream for Stream {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.unless_broken(Ok(0), async {
            let read = async { self.recv.lock().await.read(buffer).await };
            match tokio::time::timeout(timeout, read).await {
                Err(_) => Err(io::ErrorKind::TimedOut.into()),
                Ok(read) => Ok(read.map_err(cut)?.unwrap_or(0)),
            }
        })
    }

    fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()> {
        self.send_while(payload, timeout, &|| None)
    }

    fn send_while(
        &self,
        payload: &[u8],
        timeout: Duration,
        waits_longer: &dyn Fn() -> Option<Duration>,
    ) -> io::Result<()> {
        let deadline = Cell::new(Instant::now() + timeout);
        self.unless_broken(Err(io::ErrorKind::BrokenPipe.into()), async {
            let mut send = self.send.lock().await;
            let mut rest = payload;
            while !rest.is_empty() {
                let left = deadline.get().saturating_duration_since(Instant::now());
                match tokio::time::timeout(left, send.write(rest)).await {
                    Ok(written) => rest = rest.get(written.map_err(cut)?..).unwrap_or_default(),
                    Err(_) => match waits_longer() {
                        Some(longer) => deadline.set(Instant::now() + longer),
                        None => return Err(io::ErrorKind::TimedOut.into()),
                    },
                }
            }
            Ok(())
        })
    }

    fn break_off(&self) {
        if self.broken.is_cancelled() {
            return;
        }
        self.broken.cancel();
        let (send, recv) = (Arc::clone(&self.send), Arc::clone(&self.recv));
        self.runtime.spawn(async move {
            let _ = send.lock().await.finish();
            let _ = recv.lock().await.stop(ABANDONED);
        });
    }
}

impl Read for Stream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.recv(buffer, self.left()?)
    }
}

impl Write for Stream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.send_all(bytes, self.left()?)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl PairStream for Stream {
    fn allow(&mut self, wait: Duration) {
        self.deadline = Instant::now() + wait;
    }

    fn is_gone(&mut self) -> bool {
        self.connection.close_reason().is_some()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if let Some(entrance) = self.entrance.take() {
            self.connection.close(DONE, b"");
            self.runtime.spawn(async move { entrance.close().await });
        }
    }
}
