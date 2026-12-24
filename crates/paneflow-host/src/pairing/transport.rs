use super::{Hash, Listener, Registry, exchange, registry::Target, tls};
use crate::server::{ConnectionGuard, MAX_CONNECTIONS};
use paneflow_api::methods::server::{Admission, ListenerStatus, Transport};
use paneflow_wire::http::refused_by_listener;
use paneflow_wire::transport::{RemoteStream, TcpLink};
use rustls::{ClientConnection, ServerConnection, StreamOwned};
use std::cell::Cell;
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::PoisonError;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);
const HANDSHAKES: usize = 128;
const PAIRING_REQUESTS: usize = 16;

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

impl Drop for Handshake {
    fn drop(&mut self) {
        let mut open = self.0.0.lock().unwrap_or_else(PoisonError::into_inner);
        open.sockets.retain(|(id, _)| *id != self.1);
    }
}

pub(super) struct Socket(TcpStream, Instant);

impl Socket {
    pub(super) fn extend(&mut self) {
        self.1 = Instant::now() + TIMEOUT;
    }
    pub(super) fn wait(&mut self) {
        self.1 = Instant::now() + super::LIFETIME + TIMEOUT;
    }
    fn remaining(&self) -> io::Result<Duration> {
        self.1
            .checked_duration_since(Instant::now())
            .ok_or(io::ErrorKind::TimedOut.into())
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
    pub(super) fn bind(
        network: &crate::server::network::Network,
        configured: Vec<String>,
        home: &std::path::Path,
        target: Option<Target>,
    ) -> io::Result<Self> {
        let (registry, key) = Registry::open(home, target)?;
        let registry = Arc::new(Mutex::new(registry));
        let devices = registry.clone();
        let (pin, config) = tls::server(&key)?;
        let state = Arc::new(Mutex::new(None));
        let mut addresses = Vec::new();
        let mut listening = Vec::new();
        let mut sockets = Vec::new();
        for addr in &configured {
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
        let owner = Arc::clone(&state);
        let (stop, shutdown) = std::sync::mpsc::channel();
        let accept = thread::Builder::new()
            .name("pairing".into())
            .spawn(move || {
                let handshakes = Handshakes::default();
                let (pairing, paired) = (Arc::<AtomicUsize>::default(), Arc::default());
                loop {
                    for listener in &sockets {
                        let Ok((socket, _)) = listener.accept() else {
                            continue;
                        };
                        if socket.set_nonblocking(false).is_err() {
                            continue;
                        }
                        let Ok(handshake) = handshakes.start(&socket) else {
                            continue;
                        };
                        let (pairing, paired) = (Arc::clone(&pairing), Arc::clone(&paired));
                        let devices = devices.clone();
                        let state = Arc::clone(&owner);
                        let config = Arc::clone(&config);
                        let _ = thread::Builder::new().name("pairing-request".into()).spawn(
                            move || {
                                if let Ok(conn) = ServerConnection::new(config) {
                                    let mut stream = StreamOwned::new(
                                        conn,
                                        Socket(socket, Instant::now() + TIMEOUT),
                                    );
                                    if stream.conn.complete_io(&mut stream.sock).is_err() {
                                        return;
                                    }
                                    let key = stream
                                        .conn
                                        .peer_certificates()
                                        .and_then(|chain| chain.first())
                                        .and_then(|cert| tls::public_key(cert, &[]).ok());
                                    if stream.conn.alpn_protocol() == Some(tls::PAIR) {
                                        drop(handshake);
                                        if let Some(_request) =
                                            ConnectionGuard::try_acquire(pairing, PAIRING_REQUESTS)
                                        {
                                            let _ = exchange(&mut stream, key, &state, pin);
                                        }
                                    } else {
                                        let door =
                                            key.ok_or_else(refused_by_listener).and_then(|key| {
                                                devices
                                                    .lock()
                                                    .unwrap_or_else(PoisonError::into_inner)
                                                    .door(key)
                                            });
                                        let address = stream.sock.0.peer_addr().ok();
                                        let Ok(channel) =
                                            Channel::new(stream.conn.into(), stream.sock.0)
                                        else {
                                            return;
                                        };
                                        match door {
                                            Ok((door, grant, device)) => {
                                                drop(handshake);
                                                let Some(_paired) = ConnectionGuard::try_acquire(
                                                    paired,
                                                    MAX_CONNECTIONS,
                                                ) else {
                                                    return;
                                                };
                                                let duplex = paneflow_wire::Duplex::remote_from(
                                                    channel,
                                                    crate::server::of_paired_device(
                                                        device.id,
                                                        Some(device.name)
                                                            .filter(|name| !name.is_empty()),
                                                        address,
                                                    ),
                                                );
                                                let _registered = grant.register(&duplex.peer());
                                                door.serve(duplex)
                                            }
                                            Err(refusal) => {
                                                paneflow_wire::FrontDoor::new(Default::default())
                                                    .serve_unless(
                                                        paneflow_wire::Duplex::remote(channel),
                                                        |_| Some(refusal),
                                                    )
                                            }
                                        }
                                    }
                                }
                            },
                        );
                    }
                    if !matches!(
                        shutdown.recv_timeout(Duration::from_millis(25)),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                    ) {
                        break;
                    }
                }
            })?;
        Ok(Self {
            configured,
            listening,
            registry,
            stop,
            accept: Some(accept),
            addresses: addresses.join(","),
            pin,
            state,
        })
    }
}

pub(super) fn connect(
    addresses: &str,
    pin: Hash,
    key: &rcgen::KeyPair,
    pairing: bool,
    timeout: Duration,
) -> io::Result<StreamOwned<ClientConnection, Socket>> {
    let deadline = Instant::now() + TIMEOUT.min(timeout);
    for addr in addresses.split(',') {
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
                return Ok(StreamOwned::new(
                    tls::client(pin, key, pairing)?,
                    Socket(socket, deadline),
                ));
            }
        }
    }
    Err(io::ErrorKind::NotConnected.into())
}

pub(super) fn api(
    addresses: &str,
    pin: Hash,
    key: &rcgen::KeyPair,
    timeout: Duration,
) -> io::Result<Channel> {
    let mut stream = connect(addresses, pin, key, false, timeout)?;
    stream.conn.complete_io(&mut stream.sock)?;
    Channel::new(stream.conn.into(), stream.sock.0)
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
