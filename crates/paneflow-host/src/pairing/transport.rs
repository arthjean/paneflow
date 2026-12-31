use super::client::Presented;
use super::front::Front;
use super::quic::{self, Paths};
use super::receive;
use super::relay::Relay;
use super::{Configured, Hash, Listener, PairStream, Registry, STEP, registry::Target, tls};
use crate::server::network::Network;
use paneflow_api::methods::server::{Admission, ListenerStatus, Transport};
use paneflow_relay_protocol::RelayAddress;
use paneflow_wire::transport::{RemoteStream, TcpLink};
use paneflow_wire::{ApiError, ErrorCode};
use rustls::{ClientConnection, ConnectionCommon, ServerConnection, SideData, StreamOwned};
use std::cell::Cell;
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::ops::DerefMut;
use std::sync::PoisonError;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const HANDSHAKES: usize = 128;

#[derive(Clone, Default)]
struct Handshakes(Arc<Mutex<OpenHandshakes>>);

#[derive(Default)]
struct OpenHandshakes {
    next: u64,
    sockets: VecDeque<(u64, TcpStream)>,
}

impl Handshakes {
    fn start(&self, socket: &TcpStream) -> io::Result<Handshake> {
        let socket = socket.try_clone()?;
        let mut open = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if open.sockets.len() >= HANDSHAKES
            && let Some((_, oldest)) = open.sockets.pop_front()
        {
            let _ = oldest.shutdown(Shutdown::Both);
        }
        let id = open.next;
        open.next += 1;
        open.sockets.push_back((id, socket));
        Ok(Handshake(self.clone(), id))
    }
}

struct Handshake(Handshakes, u64);

impl Handshake {
    fn leave(&self) -> bool {
        let mut open = self.0.0.lock().unwrap_or_else(PoisonError::into_inner);
        let before = open.sockets.len();
        open.sockets.retain(|(id, _)| *id != self.1);
        open.sockets.len() < before
    }
}

impl Drop for Handshake {
    fn drop(&mut self) {
        self.leave();
    }
}

pub(super) struct Socket(TcpStream, Instant);

impl Socket {
    fn remaining(&self) -> io::Result<Duration> {
        self.1
            .checked_duration_since(Instant::now())
            .ok_or(io::ErrorKind::TimedOut.into())
    }
}

impl<C, S> PairStream for StreamOwned<C, Socket>
where
    C: DerefMut<Target = ConnectionCommon<S>> + Send,
    S: SideData,
{
    fn allow(&mut self, wait: Duration) {
        self.sock.1 = Instant::now() + wait;
    }

    fn is_gone(&mut self) -> bool {
        let mut socket = &self.sock.0;
        if socket.set_nonblocking(true).is_err() {
            return true;
        }
        let is_gone = loop {
            match self.conn.read_tls(&mut socket) {
                Ok(0) => break true,
                Ok(_) => match self.conn.process_new_packets() {
                    Ok(state) if !state.peer_has_closed() => {}
                    _ => break true,
                },
                Err(error) => break error.kind() != io::ErrorKind::WouldBlock,
            }
        };
        socket.set_nonblocking(false).is_err() || is_gone
    }
}

impl Read for Socket {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.0.set_read_timeout(Some(self.remaining()?))?;
        self.0.read(bytes)
    }
}
impl Write for Socket {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.set_write_timeout(Some(self.remaining()?))?;
        self.0.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl Listener {
    pub(super) fn start(
        network: &Network,
        configured: Configured,
        home: &std::path::Path,
        target: Option<Target>,
        paths: Paths,
    ) -> Result<Self, ApiError> {
        let relay = configured
            .relay
            .as_deref()
            .map(str::parse::<RelayAddress>)
            .transpose()
            .map_err(|error| {
                ApiError::new(
                    ErrorCode::Conflict,
                    format!("server.pairing.relay: {error}."),
                )
            })?;
        Self::bind(network, configured, home, target, relay, paths).map_err(|_| {
            ApiError::new(ErrorCode::Conflict, "Could not bind server.pairing.listen.")
        })
    }

    fn bind(
        network: &Network,
        configured: Configured,
        home: &std::path::Path,
        target: Option<Target>,
        relay: Option<RelayAddress>,
        paths: Paths,
    ) -> io::Result<Self> {
        let (registry, key) = Registry::open(home, target)?;
        let presented = relay.as_ref().map(ToString::to_string);
        let (pin, config) = tls::server(&key, presented.as_deref())?;
        let front = Arc::new(Front::new(registry, pin, paths.clock.clone()));
        let mut addresses = Vec::new();
        let mut listening = Vec::new();
        let mut sockets = Vec::new();
        for addr in &configured.listen {
            let socket = network.listen(addr)?;
            socket.set_nonblocking(true)?;
            let bound = socket.local_addr()?;
            listening.push(ListenerStatus {
                endpoint: addr.clone(),
                addresses: vec![bound.to_string()],
                transport: Transport::Pairing,
                admission: Admission::PairedDevice,
                primary: false,
            });
            addresses.push(if addr.ends_with(":0") {
                bound.to_string()
            } else {
                addr.clone()
            });
            sockets.push(socket);
        }
        let relay = relay
            .map(|address| Relay::start(address, quic::seed(&key)?, Arc::clone(&front), paths))
            .transpose()?;
        let (stop, shutdown) = std::sync::mpsc::channel();
        let owner = Arc::clone(&front);
        let accept = (!sockets.is_empty())
            .then(|| {
                thread::Builder::new()
                    .name("pairing".into())
                    .spawn(move || accept(&sockets, &config, &owner, &shutdown))
            })
            .transpose()?;
        Ok(Self {
            front,
            configured,
            listening,
            stop,
            accept,
            addresses: addresses.join(","),
            server: key
                .public_key_raw()
                .try_into()
                .map_err(|_| io::ErrorKind::InvalidData)?,
            relay,
        })
    }
}

fn accept(
    sockets: &[TcpListener],
    config: &Arc<rustls::ServerConfig>,
    front: &Arc<Front>,
    shutdown: &std::sync::mpsc::Receiver<()>,
) {
    let handshakes = Handshakes::default();
    loop {
        for listener in sockets {
            let Ok((socket, _)) = listener.accept() else {
                continue;
            };
            if socket.set_nonblocking(false).is_err() {
                continue;
            }
            let Ok(handshake) = handshakes.start(&socket) else {
                continue;
            };
            let (config, front) = (Arc::clone(config), Arc::clone(front));
            let _ = thread::Builder::new()
                .name("pairing-request".into())
                .spawn(move || answer(socket, handshake, config, &front));
        }
        if !matches!(
            shutdown.recv_timeout(Duration::from_millis(25)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ) {
            break;
        }
    }
}

fn answer(
    socket: TcpStream,
    handshake: Handshake,
    config: Arc<rustls::ServerConfig>,
    front: &Front,
) {
    let Ok(conn) = ServerConnection::new(config) else {
        return;
    };
    let mut stream = StreamOwned::new(conn, Socket(socket, Instant::now() + STEP));
    if stream.conn.complete_io(&mut stream.sock).is_err() {
        return;
    }
    let key = stream
        .conn
        .peer_certificates()
        .and_then(|chain| chain.first())
        .and_then(|cert| tls::public_key(cert, &[]).ok());
    if stream.conn.alpn_protocol() == Some(tls::PAIR) {
        let Ok(first) = receive(&mut stream) else {
            return;
        };
        if front.objection(&first, key).is_none() && !handshake.leave() {
            return;
        }
        let exchanged = front.pair(&mut stream, first, key);
        front.part(exchanged);
        return;
    }
    let address = stream.sock.0.peer_addr().ok();
    if let Ok(channel) = Channel::new(stream.conn.into(), stream.sock.0) {
        front.serve(key, channel, address, || drop(handshake));
    }
}

pub(super) fn connect(
    addresses: &str,
    pin: Hash,
    key: &rcgen::KeyPair,
    pairing: bool,
    timeout: Duration,
) -> io::Result<StreamOwned<ClientConnection, Socket>> {
    let deadline = Instant::now() + STEP.min(timeout);
    let mut failure = io::Error::from(io::ErrorKind::NotConnected);
    for addr in addresses.split(',').filter(|addr| !addr.is_empty()) {
        let Ok(resolved) = addr.to_socket_addrs() else {
            continue;
        };
        for address in resolved {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return Err(io::ErrorKind::TimedOut.into());
            };
            if let Ok(socket) =
                TcpStream::connect_timeout(&address, left.min(Duration::from_secs(3)))
            {
                let mut stream =
                    StreamOwned::new(tls::client(pin, key, pairing)?, Socket(socket, deadline));
                match stream.conn.complete_io(&mut stream.sock) {
                    Ok(_) => return Ok(stream),
                    Err(error) => failure = error,
                }
            }
        }
    }
    Err(failure)
}

pub(super) fn api(
    addresses: &str,
    pin: Hash,
    key: &rcgen::KeyPair,
    timeout: Duration,
) -> io::Result<(Channel, Presented)> {
    let stream = connect(addresses, pin, key, false, timeout)?;
    let certificate = stream
        .conn
        .peer_certificates()
        .and_then(|chain| chain.first())
        .ok_or(io::ErrorKind::InvalidData)?;
    let presented = Presented {
        key: tls::public_key(certificate, &[]).map_err(io::Error::other)?,
        relay: tls::relay(certificate),
    };
    Ok((Channel::new(stream.conn.into(), stream.sock.0)?, presented))
}

pub(super) struct Channel {
    tls: Mutex<rustls::Connection>,
    socket: TcpLink,
}

impl Channel {
    fn new(conn: rustls::Connection, socket: TcpStream) -> io::Result<Self> {
        Ok(Self {
            tls: Mutex::new(conn),
            socket: TcpLink::new(socket)?,
        })
    }
}

impl RemoteStream for Channel {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let deadline = Instant::now() + timeout;
        loop {
            match self
                .tls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .reader()
                .read(buffer)
            {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                result => return result,
            }
            let mut chunk = [0; 4096];
            let count = self.socket.recv(
                &mut chunk,
                deadline
                    .checked_duration_since(Instant::now())
                    .ok_or(io::ErrorKind::TimedOut)?,
            )?;
            if count == 0 {
                return Ok(0);
            }
            let mut bytes = &chunk[..count];
            let mut conn = self.tls.lock().unwrap_or_else(PoisonError::into_inner);
            while !bytes.is_empty() {
                if conn.read_tls(&mut bytes)? == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                conn.process_new_packets().map_err(io::Error::other)?;
            }
        }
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
        let waits_longer =
            || waits_longer().inspect(|longer| deadline.set(Instant::now() + *longer));
        for chunk in payload.chunks(16384) {
            let mut records = Vec::new();
            {
                let mut conn = self.tls.lock().unwrap_or_else(PoisonError::into_inner);
                conn.writer().write_all(chunk)?;
                while conn.wants_write() {
                    conn.write_tls(&mut records)?;
                }
            }
            let left = deadline.get().saturating_duration_since(Instant::now());
            self.socket.send_while(&records, left, &waits_longer)?;
        }
        Ok(())
    }

    fn break_off(&self) {
        self.socket.break_off();
    }
}
