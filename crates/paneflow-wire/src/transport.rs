use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use interprocess::local_socket::Stream;
#[cfg(windows)]
use interprocess::os::windows::named_pipe::{DuplexPipeStream, pipe_mode};
use paneflow_ipc_client::nonblocking;

const READ_CHUNK: usize = 64 * 1024;
const SHORTEST_WAIT: Duration = Duration::from_millis(1);

#[cfg(windows)]
enum Pipe {
    Accepted(Stream),
    Connected(DuplexPipeStream<pipe_mode::Bytes>),
}

#[cfg(windows)]
impl Pipe {
    fn get(&self) -> &DuplexPipeStream<pipe_mode::Bytes> {
        match self {
            Self::Accepted(Stream::NamedPipe(stream)) => stream.inner(),
            Self::Connected(stream) => stream,
        }
    }
}

pub trait RemoteStream: Send + Sync {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize>;
    fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()>;
    fn break_off(&self);
}

#[derive(Clone, Copy)]
enum Awaited {
    Readable,
    Writable,
}

pub struct TcpLink(std::net::TcpStream);

impl TcpLink {
    pub fn new(stream: std::net::TcpStream) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        Ok(Self(stream))
    }

    #[cfg(unix)]
    fn wait(&self, awaited: Awaited, timeout: Duration) -> io::Result<()> {
        use std::os::fd::AsFd;
        let events = match awaited {
            Awaited::Readable => libc::POLLIN,
            Awaited::Writable => libc::POLLOUT,
        };
        nonblocking::wait_until_ready(self.0.as_fd(), events, timeout)
    }

    #[cfg(windows)]
    fn wait(&self, awaited: Awaited, timeout: Duration) -> io::Result<()> {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{FD_SET, SOCKET, TIMEVAL, select};
        let mut sockets = FD_SET {
            fd_count: 1,
            fd_array: [0; 64],
        };
        sockets.fd_array[0] = self.0.as_raw_socket() as SOCKET;
        let (readable, writable) = match awaited {
            Awaited::Readable => (&raw mut sockets, std::ptr::null_mut()),
            Awaited::Writable => (std::ptr::null_mut(), &raw mut sockets),
        };
        let whole_micros = timeout.as_nanos().div_ceil(1_000);
        let timeout = TIMEVAL {
            tv_sec: i32::try_from(whole_micros / 1_000_000).unwrap_or(i32::MAX),
            tv_usec: (whole_micros % 1_000_000) as i32,
        };
        if unsafe { select(0, readable, writable, std::ptr::null_mut(), &timeout) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl RemoteStream for TcpLink {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        nonblocking::read_some(&self.0, buffer, timeout, |left| {
            self.wait(Awaited::Readable, left)
        })
    }

    fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()> {
        nonblocking::write_all(&self.0, payload, timeout, |left| {
            self.wait(Awaited::Writable, left)
        })
        .map_err(|cut| cut.error)
    }

    fn break_off(&self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}

enum Transport {
    #[cfg(windows)]
    Local(Pipe),
    #[cfg(not(windows))]
    Local {
        socket: Stream,
        recv: Stream,
        send: Stream,
    },
    Remote(Box<dyn RemoteStream>),
}

struct Shared {
    broken: AtomicBool,
    transport: Transport,
}

#[cfg(windows)]
impl Drop for Shared {
    fn drop(&mut self) {
        if *self.broken.get_mut()
            && let Transport::Local(Pipe::Connected(pipe)) = &self.transport
        {
            pipe.assume_flushed();
        }
    }
}

impl Shared {
    fn break_off(&self) {
        if self.broken.swap(true, Ordering::AcqRel) {
            return;
        }
        match &self.transport {
            Transport::Remote(remote) => remote.break_off(),
            #[cfg(windows)]
            Transport::Local(pipe) => {
                use std::os::windows::io::{AsHandle, AsRawHandle};
                let handle = pipe.get().as_handle().as_raw_handle();
                unsafe {
                    windows_sys::Win32::System::IO::CancelIoEx(handle, std::ptr::null());
                }
            }
            #[cfg(not(windows))]
            Transport::Local { socket, .. } => {
                use std::os::fd::{AsFd, AsRawFd};
                let Stream::UdSocket(socket) = socket;
                unsafe {
                    libc::shutdown(socket.as_fd().as_raw_fd(), libc::SHUT_RDWR);
                }
            }
        }
    }
}

#[derive(Clone)]
pub struct Peer(Arc<Shared>);

impl Peer {
    #[cfg(windows)]
    pub fn pipe_handle(&self) -> Option<std::os::windows::io::BorrowedHandle<'_>> {
        use std::os::windows::io::AsHandle;
        match &self.0.transport {
            Transport::Local(pipe) => Some(pipe.get().as_handle()),
            Transport::Remote(_) => None,
        }
    }

    #[cfg(not(windows))]
    pub fn socket_fd(&self) -> Option<std::os::fd::BorrowedFd<'_>> {
        use std::os::fd::AsFd;
        match &self.0.transport {
            Transport::Local {
                socket: Stream::UdSocket(socket),
                ..
            } => Some(socket.as_fd()),
            Transport::Remote(_) => None,
        }
    }

    pub fn break_off(&self) {
        self.0.break_off();
    }

    pub fn is_broken(&self) -> bool {
        self.0.broken.load(Ordering::Acquire)
    }
}

pub struct RecvHalf {
    shared: Arc<Shared>,
    pending: Vec<u8>,
}

pub struct SendHalf {
    shared: Arc<Shared>,
    state: SendState,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SendState {
    Open,
    DrainOnFailure,
    Failed,
}

pub struct Duplex {
    recv: RecvHalf,
    send: SendHalf,
}

fn timed_out() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "the paneflow endpoint did not answer in time",
    )
}

fn unread_in_time() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "the paneflow endpoint did not read in time",
    )
}

fn broken_off() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "the connection was closed by its other half",
    )
}

#[cfg(not(windows))]
fn wait_until_ready(stream: &Stream, events: libc::c_short, timeout: Duration) -> io::Result<()> {
    use std::os::fd::AsFd;
    let Stream::UdSocket(socket) = stream;
    nonblocking::wait_until_ready(socket.as_fd(), events, timeout)
}

pub fn is_timeout(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

impl Duplex {
    pub fn accepted(stream: Stream, consumed: Vec<u8>) -> io::Result<Self> {
        #[cfg(windows)]
        let transport = Transport::Local(Pipe::Accepted(stream));
        #[cfg(not(windows))]
        let transport = {
            use interprocess::TryClone;
            use interprocess::local_socket::traits::Stream as _;
            stream.set_nonblocking(true)?;
            Transport::Local {
                recv: stream.try_clone()?,
                send: stream.try_clone()?,
                socket: stream,
            }
        };
        Ok(Self::new(transport, consumed))
    }

    pub fn remote(stream: impl RemoteStream + 'static) -> Self {
        Self::new(Transport::Remote(Box::new(stream)), Vec::new())
    }

    fn new(transport: Transport, pending: Vec<u8>) -> Self {
        let shared = Arc::new(Shared {
            broken: AtomicBool::new(false),
            transport,
        });
        Self {
            recv: RecvHalf {
                shared: Arc::clone(&shared),
                pending,
            },
            send: SendHalf {
                shared,
                state: SendState::Open,
            },
        }
    }

    pub fn connect(endpoint: &Path, timeout: Duration) -> io::Result<Self> {
        #[cfg(windows)]
        {
            use interprocess::ConnectWaitMode;
            let pipe = DuplexPipeStream::<pipe_mode::Bytes>::connect_by_path_with_wait_mode(
                endpoint.as_os_str(),
                ConnectWaitMode::Timeout(timeout),
            )?;
            Ok(Self::new(
                Transport::Local(Pipe::Connected(pipe)),
                Vec::new(),
            ))
        }
        #[cfg(not(windows))]
        {
            Self::accepted(
                paneflow_ipc_client::connect_with_timeout(endpoint, timeout)?,
                Vec::new(),
            )
        }
    }

    pub fn peer(&self) -> Peer {
        Peer(Arc::clone(&self.send.shared))
    }

    pub fn split(self) -> (RecvHalf, SendHalf) {
        (self.recv, self.send)
    }

    pub fn recv_half(&mut self) -> &mut RecvHalf {
        &mut self.recv
    }

    pub fn send_half(&mut self) -> &mut SendHalf {
        &mut self.send
    }
}

impl RecvHalf {
    pub fn peer(&self) -> Peer {
        Peer(Arc::clone(&self.shared))
    }

    pub fn unread(&mut self, mut bytes: Vec<u8>) {
        bytes.extend_from_slice(&self.pending);
        self.pending = bytes;
    }

    pub fn discard(&mut self, deadline: Instant, max_bytes: usize) {
        self.pending.clear();
        let mut scratch = vec![0u8; READ_CHUNK];
        let mut discarded = 0usize;
        while discarded < max_bytes {
            match self.recv(&mut scratch, deadline) {
                Ok(0) => return,
                Ok(read) => discarded += read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return,
            }
        }
    }

    pub fn recv(&mut self, buffer: &mut [u8], deadline: Instant) -> io::Result<usize> {
        if !self.pending.is_empty() {
            let taken = self.pending.len().min(buffer.len());
            buffer[..taken].copy_from_slice(&self.pending[..taken]);
            self.pending.drain(..taken);
            return Ok(taken);
        }
        if self.shared.broken.load(Ordering::Acquire) {
            return Ok(0);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(timed_out());
        }
        match self.recv_raw(buffer, remaining.max(SHORTEST_WAIT)) {
            Ok(0) => {
                self.shared.break_off();
                Ok(0)
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Err(timed_out()),
            Err(error) if !is_timeout(&error) && error.kind() != io::ErrorKind::Interrupted => {
                if self.shared.broken.load(Ordering::Acquire) {
                    return Ok(0);
                }
                self.shared.break_off();
                Err(error)
            }
            outcome => outcome,
        }
    }

    fn recv_raw(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let wanted = buffer.len().min(READ_CHUNK);
        let buffer = &mut buffer[..wanted];
        match &self.shared.transport {
            Transport::Remote(remote) => remote.recv(buffer, timeout),
            #[cfg(windows)]
            Transport::Local(pipe) => {
                paneflow_ipc_client::windows_pipe::read_some(pipe.get(), buffer, timeout)
            }
            #[cfg(not(windows))]
            Transport::Local { recv, .. } => {
                nonblocking::read_some(recv, buffer, timeout, |left| {
                    wait_until_ready(recv, libc::POLLIN, left)
                })
            }
        }
    }
}

impl SendHalf {
    pub fn peer(&self) -> Peer {
        Peer(Arc::clone(&self.shared))
    }

    pub(crate) fn keep_reader_after_failed_send(&mut self) {
        if self.state == SendState::Open {
            self.state = SendState::DrainOnFailure;
        }
    }

    pub fn send_all(&mut self, payload: &[u8], timeout: Duration) -> io::Result<()> {
        if self.state == SendState::Failed || self.shared.broken.load(Ordering::Acquire) {
            return Err(broken_off());
        }
        let Err(failure) = self.send_raw(payload, timeout.max(SHORTEST_WAIT)) else {
            return Ok(());
        };
        if self.state == SendState::DrainOnFailure {
            self.state = SendState::Failed;
        } else if !(failure.nothing_sent && is_timeout(&failure.error)) {
            self.shared.break_off();
        }
        Err(if failure.error.kind() == io::ErrorKind::WouldBlock {
            unread_in_time()
        } else {
            failure.error
        })
    }

    fn send_raw(&self, payload: &[u8], timeout: Duration) -> Result<(), SendFailure> {
        match &self.shared.transport {
            Transport::Remote(remote) => remote
                .send_all(payload, timeout)
                .map_err(SendFailure::maybe_sent),
            #[cfg(windows)]
            Transport::Local(pipe) => {
                let pipe = pipe.get();
                paneflow_ipc_client::windows_pipe::write_all(pipe, payload, timeout)
                    .map_err(SendFailure::maybe_sent)?;
                pipe.mark_dirty();
                Ok(())
            }
            #[cfg(not(windows))]
            Transport::Local { send, .. } => {
                nonblocking::write_all(send, payload, timeout, |left| {
                    wait_until_ready(send, libc::POLLOUT, left)
                })
                .map_err(|cut| SendFailure {
                    error: cut.error,
                    nothing_sent: cut.written == 0,
                })
            }
        }
    }
}

struct SendFailure {
    error: io::Error,
    nothing_sent: bool,
}

impl SendFailure {
    fn maybe_sent(error: io::Error) -> Self {
        Self {
            error,
            nothing_sent: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::sync::mpsc::{RecvTimeoutError, channel};

    const OUTCOME_DEADLINE: Duration = Duration::from_secs(20);

    fn fill(link: &TcpLink) {
        let bytes = vec![0u8; 64 * 1024];
        let mut refusals = 0;
        while refusals < 20 {
            match (&link.0).write(&bytes) {
                Ok(count) => {
                    assert_ne!(count, 0);
                    refusals = 0;
                }
                Err(error) => {
                    assert_eq!(error.kind(), io::ErrorKind::WouldBlock, "{error}");
                    refusals += 1;
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    #[test]
    fn a_full_link_waits_for_space_after_its_peer_stops_sending() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        let link = TcpLink::new(client).unwrap();
        fill(&link);
        peer.shutdown(Shutdown::Write).unwrap();
        assert_eq!(link.recv(&mut [0u8; 1], OUTCOME_DEADLINE).unwrap(), 0);

        let (woke, woken) = channel();
        let sender = std::thread::spawn(move || {
            link.wait(Awaited::Writable, OUTCOME_DEADLINE).unwrap();
            woke.send(()).unwrap();
            link.send_all(b"the end", OUTCOME_DEADLINE)
        });
        assert_eq!(
            woken.recv_timeout(Duration::from_millis(200)),
            Err(RecvTimeoutError::Timeout),
            "the wait ended while the link was still full"
        );
        peer.set_read_timeout(Some(OUTCOME_DEADLINE)).unwrap();
        let mut received = Vec::new();
        peer.read_to_end(&mut received).unwrap();
        sender.join().unwrap().unwrap();
        assert!(received.ends_with(b"the end"));
    }
}
