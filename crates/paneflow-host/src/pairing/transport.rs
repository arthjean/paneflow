use super::{Hash, Listener, exchange, tls};
use rustls::{ClientConnection, ServerConnection, StreamOwned};
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);

pub(super) struct Socket(TcpStream, Instant);

impl Socket {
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
    pub(super) fn bind(configured: Vec<String>) -> io::Result<Self> {
        let (pin, config) = tls::server()?;
        let state = Arc::new(Mutex::new(None));
        let mut addresses = Vec::new();
        let mut sockets = Vec::new();
        for addr in &configured {
            let socket = TcpListener::bind(addr)?;
            socket.set_nonblocking(true)?;
            let bound = socket.local_addr()?;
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
                let slots = Arc::new(());
                loop {
                    for listener in &sockets {
                        let Ok((socket, _)) = listener.accept() else {
                            continue;
                        };
                        if Arc::strong_count(&slots) > 16 || socket.set_nonblocking(false).is_err()
                        {
                            continue;
                        }
                        let slot = Arc::clone(&slots);
                        let state = Arc::clone(&owner);
                        let config = Arc::clone(&config);
                        let _ = thread::Builder::new().name("pairing-request".into()).spawn(
                            move || {
                                let _slot = slot;

                                if let Ok(conn) = ServerConnection::new(config) {
                                    let mut stream = StreamOwned::new(
                                        conn,
                                        Socket(socket, Instant::now() + TIMEOUT),
                                    );
                                    let _ = exchange(&mut stream, &state, pin);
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
) -> io::Result<StreamOwned<ClientConnection, Socket>> {
    let deadline = Instant::now() + TIMEOUT;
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
                    tls::client(pin)?,
                    Socket(socket, deadline),
                ));
            }
        }
    }
    Err(io::ErrorKind::NotConnected.into())
}
