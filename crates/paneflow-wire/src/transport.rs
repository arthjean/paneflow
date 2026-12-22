use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use interprocess::local_socket::Stream;
#[cfg(windows)]
use interprocess::os::windows::named_pipe::{DuplexPipeStream, pipe_mode};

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

impl RemoteStream for std::net::TcpStream {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.set_read_timeout(Some(timeout))?;
        io::Read::read(&mut &*self, buffer)
    }

    fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()> {
        self.set_write_timeout(Some(timeout))?;
        io::Write::write_all(&mut &*self, payload)
    }

    fn break_off(&self) {
        let _ = self.shutdown(std::net::Shutdown::Both);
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
fn wait_until_ready(stream: &Stream, events: libc::c_short, deadline: Instant) -> io::Result<()> {
    use std::os::fd::{AsFd, AsRawFd};
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    let whole_millis = remaining.as_nanos().div_ceil(1_000_000);
    let Stream::UdSocket(socket) = stream;
    let mut readiness = libc::pollfd {
        fd: socket.as_fd().as_raw_fd(),
        events,
        revents: 0,
    };
    let timeout = libc::c_int::try_from(whole_millis).unwrap_or(libc::c_int::MAX);
    if unsafe { libc::poll(&mut readiness, 1, timeout) } < 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    Ok(())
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
                use std::io::Read;
                let deadline = Instant::now() + timeout;
                let mut reader = recv;
                loop {
                    match reader.read(buffer) {
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            wait_until_ready(recv, libc::POLLIN, deadline)?;
                        }
                        outcome => return outcome,
                    }
                }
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
                use std::io::Write;
                let deadline = Instant::now() + timeout;
                let mut writer = send;
                let mut written = 0;
                while written < payload.len() {
                    if written > 0 && Instant::now() >= deadline {
                        return Err(SendFailure::after(written, unread_in_time()));
                    }
                    match writer.write(&payload[written..]) {
                        Ok(0) => {
                            return Err(SendFailure::after(
                                written,
                                io::ErrorKind::WriteZero.into(),
                            ));
                        }
                        Ok(count) => written += count,
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            wait_until_ready(send, libc::POLLOUT, deadline)
                                .map_err(|error| SendFailure::after(written, error))?;
                        }
                        Err(error) => return Err(SendFailure::after(written, error)),
                    }
                }
                Ok(())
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

    #[cfg(not(windows))]
    fn after(written: usize, error: io::Error) -> Self {
        Self {
            error,
            nothing_sent: written == 0,
        }
    }
}
