use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(windows)]
use interprocess::local_socket::{ListenerNonblockingMode, prelude::*};
#[cfg(windows)]
use paneflow_wire::transport::{Duplex, Peer, RecvHalf, SendHalf};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
use std::sync::{Mutex, PoisonError};
#[cfg(windows)]
use std::time::Instant;

#[cfg(windows)]
const REFUSAL_WAIT: Duration = Duration::from_millis(100);
const DIAL_WAIT: Duration = Duration::from_secs(8);

#[derive(Clone, Debug)]
pub(super) enum Address {
    Tcp { host: String, port: u16 },
    Local(PathBuf),
}

impl Address {
    pub(super) fn socket(path: &str) -> io::Result<Self> {
        #[cfg(unix)]
        let path = path.strip_prefix("~/").map_or_else(
            || Ok(PathBuf::from(path)),
            |relative| {
                std::env::var_os("HOME")
                    .map(|home| PathBuf::from(home).join(relative))
                    .ok_or_else(|| invalid("The server account has no home directory."))
            },
        )?;
        #[cfg(unix)]
        let path = {
            if !path.is_absolute() {
                return Err(invalid("A socket path must be absolute or start with ~/."));
            }
            let mut cleaned = PathBuf::from("/");
            for component in path.components() {
                match component {
                    std::path::Component::Normal(part) => cleaned.push(part),
                    std::path::Component::ParentDir if cleaned.parent().is_some() => {
                        cleaned.pop();
                    }
                    _ => {}
                }
            }
            cleaned
        };
        #[cfg(windows)]
        let path = {
            let name = path
                .strip_prefix(r"\\.\pipe\")
                .filter(|name| !name.is_empty() && !name.contains(['\\', '/', '\0']))
                .ok_or_else(|| invalid(r"Use a local named pipe such as \\.\pipe\example."))?;
            Path::new(r"\\.\pipe\").join(name)
        };
        Ok(Self::Local(path))
    }

    pub(super) fn target(address: &str) -> io::Result<Self> {
        if address.contains(['/', '\\']) {
            return Self::socket(address);
        }
        let (host, port) = address
            .rsplit_once(':')
            .ok_or_else(|| invalid("Use host:port or an absolute socket path."))?;
        let host = host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .unwrap_or(host);
        let port = port
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0)
            .ok_or_else(|| invalid("Use a target port from 1 to 65535."))?;
        if host.is_empty() {
            return Err(invalid("Supply a target host."));
        }
        Ok(Self::Tcp {
            host: host.into(),
            port,
        })
    }

    pub(super) fn label(&self) -> String {
        match self {
            Self::Tcp { host, port } if host.contains(':') => format!("[{host}]:{port}"),
            Self::Tcp { host, port } => format!("{host}:{port}"),
            Self::Local(path) => path.display().to_string(),
        }
    }

    pub(super) fn connect(&self) -> io::Result<Socket> {
        match self {
            Self::Tcp { host, port } => {
                let addresses = (host.as_str(), *port).to_socket_addrs()?;
                let mut last = invalid("The target host has no addresses.");
                let until = std::time::Instant::now() + DIAL_WAIT;
                for address in addresses {
                    let left = until.saturating_duration_since(std::time::Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    match TcpStream::connect_timeout(&address, left) {
                        Ok(stream) => return Ok(Socket::Tcp(stream)),
                        Err(error) => last = error,
                    }
                }
                Err(last)
            }
            #[cfg(unix)]
            Self::Local(path) => UnixStream::connect(path).map(Socket::Unix),
            #[cfg(windows)]
            Self::Local(path) => Self::pipe(path, DIAL_WAIT).map(Socket::pipe),
        }
    }

    #[cfg(windows)]
    fn pipe(path: &Path, wait: Duration) -> io::Result<Duplex> {
        Duplex::connect(path, wait)
            .map_err(|error| paneflow_ipc_client::reaching_another_program(path, error))
    }

    #[cfg(windows)]
    pub(super) fn refusal(&self) -> Option<io::Error> {
        let Self::Local(path) = self else { return None };
        Self::pipe(path, REFUSAL_WAIT)
            .err()
            .filter(|error| error.kind() == io::ErrorKind::PermissionDenied)
    }
}

pub(super) enum Socket {
    Tcp(TcpStream),
    #[cfg(unix)]
    Unix(UnixStream),
    #[cfg(windows)]
    Pipe {
        peer: Peer,
        recv: Mutex<RecvHalf>,
        send: Mutex<SendHalf>,
    },
}

impl Socket {
    #[cfg(windows)]
    fn pipe(pipe: Duplex) -> Self {
        let peer = pipe.peer();
        let (recv, send) = pipe.split();
        Self::Pipe {
            peer,
            recv: Mutex::new(recv),
            send: Mutex::new(send),
        }
    }

    pub(super) fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Tcp(socket) => (&*socket).read(buffer),
            #[cfg(unix)]
            Self::Unix(socket) => (&*socket).read(buffer),
            #[cfg(windows)]
            Self::Pipe { recv, .. } => loop {
                let read = recv
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .recv(buffer, Instant::now() + DIAL_WAIT);
                match read {
                    Err(error) if paneflow_wire::transport::is_timeout(&error) => {}
                    other => return other,
                }
            },
        }
    }

    pub(super) fn write(&self, bytes: &[u8]) -> io::Result<()> {
        match self {
            Self::Tcp(socket) => (&*socket).write_all(bytes),
            #[cfg(unix)]
            Self::Unix(socket) => (&*socket).write_all(bytes),
            #[cfg(windows)]
            Self::Pipe { send, .. } => send
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .send_all(bytes, DIAL_WAIT),
        }
    }

    pub(super) fn shutdown(&self, how: Shutdown) {
        match self {
            Self::Tcp(socket) => {
                let _ = socket.shutdown(how);
            }
            #[cfg(unix)]
            Self::Unix(socket) => {
                let _ = socket.shutdown(how);
            }
            #[cfg(windows)]
            Self::Pipe { peer, .. } => peer.break_off(),
        }
    }
}

pub(super) enum Listener {
    Tcp(TcpListener),
    #[cfg(unix)]
    Unix(PrivateSocket),
    #[cfg(windows)]
    Pipe(interprocess::local_socket::Listener, PathBuf),
}

impl Listener {
    pub(super) fn bind(address: &Address) -> io::Result<Self> {
        match address {
            Address::Tcp { host, port } => {
                let listener = TcpListener::bind((host.as_str(), *port))?;
                listener.set_nonblocking(true)?;
                Ok(Self::Tcp(listener))
            }
            #[cfg(unix)]
            Address::Local(path) => PrivateSocket::bind(path).map(Self::Unix),
            #[cfg(windows)]
            Address::Local(path) => {
                let listener = paneflow_host::server::bind_owner_only(path, "paneflow-tunnel")?;
                listener.set_nonblocking(ListenerNonblockingMode::Accept)?;
                Ok(Self::Pipe(listener, path.clone()))
            }
        }
    }

    pub(super) fn address(&self) -> io::Result<String> {
        match self {
            Self::Tcp(listener) => Ok(listener.local_addr()?.to_string()),
            #[cfg(unix)]
            Self::Unix(socket) => Ok(socket.path.display().to_string()),
            #[cfg(windows)]
            Self::Pipe(_, path) => Ok(path.display().to_string()),
        }
    }

    pub(super) fn accept(&self) -> io::Result<(Socket, String)> {
        match self {
            Self::Tcp(listener) => listener.accept().and_then(|(stream, peer)| {
                stream.set_nonblocking(false)?;
                Ok((Socket::Tcp(stream), peer.to_string()))
            }),
            #[cfg(unix)]
            Self::Unix(socket) => socket.listener.accept().and_then(|(stream, _)| {
                use std::os::fd::AsFd;
                if paneflow_peer::peer_uid(stream.as_fd()).ok() != Some(socket.uid) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "The socket belongs to another account.",
                    ));
                }
                stream.set_nonblocking(false)?;
                Ok((Socket::Unix(stream), String::new()))
            }),
            #[cfg(windows)]
            Self::Pipe(listener, _) => Duplex::accepted(listener.accept()?, Vec::new())
                .map(|pipe| (Socket::pipe(pipe), String::new())),
        }
    }
}

#[cfg(unix)]
pub(super) struct PrivateSocket {
    path: PathBuf,
    listener: UnixListener,
    identity: (u64, u64),
    uid: u32,
}

#[cfg(unix)]
impl PrivateSocket {
    fn bind(path: &Path) -> io::Result<Self> {
        use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};

        let parent = path
            .parent()
            .ok_or_else(|| invalid("A socket needs a parent directory."))?;
        paneflow_home::create_private_dir_all(parent)?;
        let staging = tempfile::Builder::new()
            .prefix(".p")
            .rand_bytes(5)
            .tempdir_in(parent)?;
        let staged = staging.path().join("s");
        let listener = UnixListener::bind(&staged)?;
        listener.set_nonblocking(true)?;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o600))?;
        let metadata = std::fs::symlink_metadata(&staged)?;
        if let Ok(existing) = std::fs::symlink_metadata(path) {
            if !existing.file_type().is_socket() || existing.uid() != metadata.uid() {
                return Err(invalid("The socket path is occupied by a different file."));
            }
            let unserved = paneflow_ipc_client::connect_with_timeout(path, DIAL_WAIT)
                .is_err_and(|error| error.kind() == io::ErrorKind::ConnectionRefused);
            if !unserved {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "The socket is already listening.",
                ));
            }
            remove_socket(path, (existing.dev(), existing.ino()))?;
        }
        std::fs::hard_link(&staged, path)?;
        Ok(Self {
            path: path.to_path_buf(),
            listener,
            identity: (metadata.dev(), metadata.ino()),
            uid: metadata.uid(),
        })
    }
}

#[cfg(unix)]
fn remove_socket(path: &Path, identity: (u64, u64)) -> io::Result<()> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let current = std::fs::symlink_metadata(path)?;
    if current.file_type().is_socket() && (current.dev(), current.ino()) == identity {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

#[cfg(unix)]
impl Drop for PrivateSocket {
    fn drop(&mut self) {
        let _ = remove_socket(&self.path, self.identity);
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
