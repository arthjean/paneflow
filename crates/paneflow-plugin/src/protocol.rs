use std::collections::BTreeMap;
use std::io::{self, BufRead, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const API_MIN: u64 = 1;
pub const DATA_REVISION: u64 = 3;
pub const DELEGATION_REVISION: u64 = 4;
pub const API_MAX: u64 = DELEGATION_REVISION;
pub const MAX_FRAME: usize = 1024 * 1024;
pub const DATA_TIMEOUT: Duration = Duration::from_secs(8);
pub const CONTROL_PENDING_REQUESTS: usize = 32;
pub const CONTROL_PENDING_EVENTS: usize = 256;
pub const SCOPED_REPLY_SEQ: u64 = 0;
pub const OWN_SURFACE_PROJECTION: &str = "surface.project_own";
pub const SURFACE_CALLBACK_WAIT: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct Hello {
    pub api_revision: u64,
    pub api_min_revision: u64,
    pub name: String,
    pub paneflow_version: String,
    pub state_dir: PathBuf,
    pub scratch_dir: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    #[serde(default)]
    pub sessions_saved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_endpoint: Option<SocketAddr>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct Welcome {
    pub api_revision: u64,
    pub version: Option<String>,
    pub creators: Vec<Creator>,
}

#[derive(Clone, Default, Debug, Deserialize, Serialize, JsonSchema)]
pub struct Creator {
    pub name: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub flavors: Vec<Flavor>,
    #[serde(default)]
    pub api: CreatorApi,
    #[serde(default)]
    pub data_streams: bool,
}

#[derive(Clone, Default, Debug, Deserialize, Serialize, JsonSchema)]
pub struct CreatorApi {
    #[serde(default)]
    pub methods: BTreeMap<String, Method>,
    #[serde(default)]
    pub events: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct Method {
    #[serde(default)]
    pub description: String,
    #[serde(default = "any_schema")]
    pub input_schema: Value,
    #[serde(default = "any_schema")]
    pub output_schema: Value,
    #[serde(default)]
    pub actions: Vec<Value>,
}

fn any_schema() -> Value {
    Value::Bool(true)
}

#[derive(Clone, Default, Debug, Deserialize, Serialize, JsonSchema)]
pub struct Flavor {
    pub name: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub options_schema: Option<Value>,
    #[serde(default)]
    pub ui: Vec<String>,
    #[serde(default)]
    pub drag: bool,
    #[serde(default)]
    pub drop: Vec<String>,
    #[serde(default)]
    pub open: Vec<OpenClaim>,
}

#[derive(Clone, Default, Debug, Deserialize, Serialize, JsonSchema)]
pub struct OpenClaim {
    pub types: Vec<String>,
    #[serde(default)]
    pub rank: String,
    #[serde(default)]
    pub many: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct BlockCreate {
    pub block_id: String,
    pub session_id: String,
    pub creator: String,
    pub flavor: String,
    #[serde(default)]
    pub options: Map<String, Value>,
    pub dir: Option<PathBuf>,
    pub caller: Option<Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct StreamHeader {
    pub block_id: String,
    pub stream_id: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct StreamKey {
    #[serde(flatten)]
    pub header: StreamHeader,
    pub token: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct DataOpen {
    #[serde(flatten)]
    pub key: StreamKey,
    #[serde(rename = "ref")]
    pub reference: String,
    pub client_id: String,
    pub nonce: u64,
    pub subprotocol: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
pub struct TerminalSize {
    pub columns: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct Theme {
    pub foreground: [u8; 3],
    pub background: [u8; 3],
    pub cursor: [u8; 3],
    pub palette: Vec<[u8; 3]>,
    pub dark: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct TerminalOpen {
    #[serde(flatten)]
    pub key: StreamKey,
    pub size: TerminalSize,
    #[serde(default)]
    pub env: Vec<String>,
    pub theme: Option<Theme>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum TerminalEvent {
    Resize(TerminalSize),
    Theme(Theme),
    Redraw,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum BlockNotice {
    BlockCreated {
        block_id: String,
    },
    BlockClosed {
        block_id: String,
    },
    SessionAttached {
        block_id: String,
        session_id: String,
    },
    ClientConnected {
        client_id: String,
    },
    ClientConnectionChanged {
        client_id: String,
        connection_state: ConnectionState,
    },
    ClientDisconnected {
        client_id: String,
    },
    OwnerChanged {
        block_id: String,
        owner: Option<String>,
        previous: Option<String>,
        reason: String,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    Connected,
    Lost,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EndCode {
    Ok,
    Aborted,
    SurfaceClosed,
    RefNotFound,
    SubprotocolNotSupported,
    ReconnectRequired,
    Policy,
    Internal,
    ResourceExhausted,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct Closed {
    pub code: EndCode,
    pub count: u64,
    pub message: Option<String>,
    pub terminal_result: Option<i32>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum StreamEvent {
    Terminal(TerminalEvent),
    InputEnd { count: u64, lost: bool },
    OutputEnd { count: u64 },
    Cancel { cause: EndCode },
    Closed(Closed),
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(tag = "type")]
pub enum HostFrame {
    #[serde(rename = "hello")]
    Hello(Hello),
    #[serde(rename = "block.create")]
    Create {
        id: u64,
        timeout_ms: u64,
        #[serde(flatten)]
        block: BlockCreate,
    },
    #[serde(rename = "block.restore")]
    Restore {
        id: u64,
        timeout_ms: u64,
        #[serde(flatten)]
        block: BlockCreate,
    },
    #[serde(rename = "block.call")]
    Call {
        id: u64,
        timeout_ms: u64,
        block_id: String,
        method: String,
        args: Map<String, Value>,
        caller: Option<Value>,
    },
    #[serde(rename = "block.snapshot")]
    Snapshot {
        id: u64,
        timeout_ms: u64,
        block_id: String,
        dir: PathBuf,
    },
    #[serde(rename = "block.close")]
    Close {
        id: u64,
        timeout_ms: u64,
        block_id: String,
    },
    #[serde(rename = "block.event")]
    Event {
        block_id: String,
        seq: u64,
        event: Value,
    },
    #[serde(rename = "data.open")]
    DataOpen {
        id: u64,
        timeout_ms: u64,
        #[serde(flatten)]
        open: DataOpen,
    },
    #[serde(rename = "terminal.open")]
    TerminalOpen {
        id: u64,
        timeout_ms: u64,
        #[serde(flatten)]
        open: TerminalOpen,
    },
    #[serde(rename = "reply")]
    Reply {
        id: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        result: Option<TicketResult>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<ReplyError>,
    },
    #[serde(rename = "ping")]
    Ping { id: u64, timeout_ms: u64 },
    #[serde(rename = "cancel")]
    Cancel { id: u64, cause: String },
    #[serde(rename = "shutdown")]
    Shutdown { grace_ms: u64 },
    #[serde(rename = "ack")]
    Ack { block_id: String, seq: u64 },
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(tag = "type")]
pub enum PluginFrame {
    #[serde(rename = "welcome")]
    Welcome(Welcome),
    #[serde(rename = "reply")]
    Reply {
        id: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<ReplyError>,
    },
    #[serde(rename = "block.action")]
    Action {
        block_id: String,
        seq: u64,
        action: Value,
    },
    #[serde(rename = "block.fault")]
    Fault {
        block_id: String,
        message: String,
        stack: Option<String>,
    },
    #[serde(rename = "host.issue_ticket")]
    IssueTicket {
        id: u64,
        call_id: u64,
        block_id: String,
        #[serde(rename = "ref")]
        reference: String,
        subprotocol: Option<String>,
    },
    #[serde(rename = "ack")]
    Ack { block_id: String, seq: u64 },
    #[serde(rename = "stopping")]
    Stopping,
    #[serde(rename = "bye")]
    Bye { reason: String },
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct TicketResult {
    pub ticket: String,
    pub expires_ms: u64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApiAction {
    pub id: u64,
    pub call_id: u64,
    pub target: Option<String>,
    pub method: String,
    #[serde(default)]
    pub args: Map<String, Value>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct ApiResponse {
    pub id: u64,
    pub result: Option<Value>,
    pub error: Option<String>,
}

pub const PLUGIN_ERROR: &str = "plugin_error";
pub const STORAGE_ERROR: &str = "storage_error";

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct ReplyError {
    pub code: String,
    pub message: String,
}

pub fn read_control(reader: &mut impl BufRead, buffer: &mut Vec<u8>) -> io::Result<usize> {
    buffer.clear();
    let count = reader
        .take(MAX_FRAME as u64 + 2)
        .read_until(b'\n', buffer)?;
    if count > MAX_FRAME + 1 || (count != 0 && buffer.last() != Some(&b'\n')) {
        return Err(invalid("incomplete or oversized control frame"));
    }
    Ok(count)
}

pub fn write_control(writer: &mut impl Write, frame: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(frame)?;
    if bytes.len() > MAX_FRAME {
        return Err(invalid("oversized control frame"));
    }
    writer.write_all(&bytes)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub enum Packet {
    Bytes(Vec<u8>),
    Event(StreamEvent),
}

pub(crate) mod farewell {
    use std::io::{ErrorKind, Read as _};
    use std::net::{Shutdown, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use super::{DATA_TIMEOUT, Link};

    static UNDER_WAY: Mutex<usize> = Mutex::new(0);
    static ENDED: Condvar = Condvar::new();
    static LEAVING: AtomicBool = AtomicBool::new(false);

    const PAUSE: Duration = Duration::from_millis(10);

    struct UnderWay;

    impl UnderWay {
        fn begin() -> Self {
            *UNDER_WAY.lock().unwrap_or_else(PoisonError::into_inner) += 1;
            Self
        }
    }

    impl Drop for UnderWay {
        fn drop(&mut self) {
            *UNDER_WAY.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
            ENDED.notify_all();
        }
    }

    pub(super) fn start(link: Arc<Link>) -> bool {
        let under_way = UnderWay::begin();
        std::thread::Builder::new()
            .name("paneflow-plugin-farewell".into())
            .spawn(move || {
                let deadline = Instant::now() + DATA_TIMEOUT;
                release_readers(&link, deadline);
                discard_until_the_end(&link.stream, deadline);
                let _ = link.stream.shutdown(Shutdown::Both);
                drop(link);
                drop(under_way);
            })
            .is_ok()
    }

    fn release_readers(link: &Link, deadline: Instant) {
        while link.readers.load(Ordering::SeqCst) != 0 && Instant::now() < deadline {
            link.release.wake(&link.stream);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn discard_until_the_end(mut stream: &TcpStream, deadline: Instant) {
        let mut unwanted = vec![0; 32 * 1024];
        if stream.set_nonblocking(true).is_err() {
            return;
        }
        while Instant::now() < deadline {
            match stream.read(&mut unwanted) {
                Ok(0) => return,
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    if LEAVING.load(Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(PAUSE);
                }
                Err(_) => return,
            }
        }
    }

    pub(crate) fn finish(patience: Duration) {
        wait(patience);
        LEAVING.store(true, Ordering::SeqCst);
        wait(patience);
    }

    fn wait(patience: Duration) {
        let under_way = UNDER_WAY.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = ENDED.wait_timeout_while(under_way, patience, |count| *count != 0);
    }
}

#[cfg(windows)]
struct Release;

#[cfg(windows)]
impl Release {
    fn new() -> io::Result<Self> {
        Ok(Self)
    }

    fn wake(&self, stream: &TcpStream) {
        use std::os::windows::io::AsRawSocket as _;

        let socket = stream.as_raw_socket() as windows_sys::Win32::Foundation::HANDLE;
        unsafe {
            windows_sys::Win32::System::IO::CancelIoEx(socket, std::ptr::null());
        }
    }

    fn wait_for_data(&self, _: &TcpStream) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(unix)]
struct Release {
    ended: io::PipeReader,
    open: std::sync::Mutex<Option<io::PipeWriter>>,
}

#[cfg(unix)]
impl Release {
    fn new() -> io::Result<Self> {
        let (ended, open) = io::pipe()?;
        let open = std::sync::Mutex::new(Some(open));
        Ok(Self { ended, open })
    }

    fn wake(&self, _: &TcpStream) {
        let mut open = self
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        drop(open.take());
    }

    fn wait_for_data(&self, stream: &TcpStream) -> io::Result<()> {
        use std::os::fd::AsRawFd as _;

        let mut ready = [stream.as_raw_fd(), self.ended.as_raw_fd()].map(|fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        });
        while unsafe { libc::poll(ready.as_mut_ptr(), ready.len() as libc::nfds_t, -1) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        if ready[1].revents != 0 {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        Ok(())
    }
}

struct Incoming<'a>(&'a Link);

impl Read for Incoming<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.release.wait_for_data(&self.0.stream)?;
        (&self.0.stream).read(buffer)
    }
}

struct Link {
    stream: TcpStream,
    release: Release,
    closed: AtomicBool,
    readers: AtomicUsize,
}

pub struct Channel(Arc<Link>);

impl Channel {
    pub fn connect(endpoint: SocketAddr, key: &StreamKey) -> io::Result<Self> {
        if !IpAddr::is_loopback(&endpoint.ip()) {
            return Err(invalid("the data endpoint is not local"));
        }
        let mut stream = TcpStream::connect_timeout(&endpoint, DATA_TIMEOUT)?;
        stream.set_write_timeout(Some(DATA_TIMEOUT))?;
        write_control(&mut stream, key)?;
        Self::of(stream)
    }

    pub fn from_local_stream(stream: TcpStream) -> io::Result<Self> {
        stream.set_nodelay(true)?;
        stream.set_write_timeout(Some(DATA_TIMEOUT))?;
        Self::of(stream)
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self(Arc::clone(&self.0)))
    }

    fn of(stream: TcpStream) -> io::Result<Self> {
        Ok(Self(Arc::new(Link {
            stream,
            release: Release::new()?,
            closed: AtomicBool::new(false),
            readers: AtomicUsize::new(0),
        })))
    }

    pub fn recv(&mut self) -> io::Result<Option<Packet>> {
        self.0.readers.fetch_add(1, Ordering::SeqCst);
        let packet = if self.is_closed() {
            Ok(None)
        } else {
            self.read()
        };
        self.0.readers.fetch_sub(1, Ordering::SeqCst);
        match packet {
            Err(_) if self.is_closed() => Ok(None),
            packet => packet,
        }
    }

    fn is_closed(&self) -> bool {
        self.0.closed.load(Ordering::SeqCst)
    }

    fn read(&mut self) -> io::Result<Option<Packet>> {
        let mut stream = Incoming(&self.0);
        let mut header = [0; 5];
        if stream.read(&mut header[..1])? == 0 {
            return Ok(None);
        }
        stream.read_exact(&mut header[1..])?;
        let count = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
        if count > MAX_FRAME {
            return Err(invalid("oversized data frame"));
        }
        let mut bytes = vec![0; count];
        stream.read_exact(&mut bytes)?;
        match header[0] {
            1 => Ok(Some(Packet::Bytes(bytes))),
            2 => serde_json::from_slice(&bytes)
                .map(Packet::Event)
                .map(Some)
                .map_err(Into::into),
            _ => Err(invalid("unknown data frame")),
        }
    }

    pub fn bytes(&mut self, data: &[u8]) -> io::Result<()> {
        self.send(1, data)
    }

    pub fn event(&mut self, event: &StreamEvent) -> io::Result<()> {
        self.send(2, &serde_json::to_vec(event)?)
    }

    pub fn close(&self) {
        if self.0.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        if self.0.stream.shutdown(std::net::Shutdown::Write).is_ok()
            && farewell::start(Arc::clone(&self.0))
        {
            return;
        }
        let _ = self.0.stream.shutdown(std::net::Shutdown::Both);
    }

    fn send(&mut self, kind: u8, data: &[u8]) -> io::Result<()> {
        if data.len() > MAX_FRAME {
            return Err(invalid("oversized data frame"));
        }
        let mut header = [kind, 0, 0, 0, 0];
        header[1..].copy_from_slice(&(data.len() as u32).to_be_bytes());
        let mut stream = &self.0.stream;
        stream.write_all(&header)?;
        stream.write_all(data)
    }
}

#[derive(JsonSchema)]
pub struct Protocol {
    pub host_control: HostFrame,
    pub plugin_control: PluginFrame,
    pub stream_open: StreamKey,
    pub framed_data_event: StreamEvent,
    pub block_notice: BlockNotice,
    pub api_action_payload: ApiAction,
    pub api_response_payload: ApiResponse,
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, TcpListener};
    use std::sync::mpsc;

    use super::*;

    fn pair() -> (Channel, TcpStream) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let near = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (far, _) = listener.accept().unwrap();
        (Channel::from_local_stream(near).unwrap(), far)
    }

    #[test]
    fn input_that_crosses_the_close_never_costs_what_was_written_before_it() {
        for _ in 0..20 {
            let (mut channel, mut far) = pair();
            let mut reader = channel.try_clone().unwrap();
            let reading = std::thread::spawn(move || while let Ok(Some(_)) = reader.recv() {});
            channel.bytes(b"last words").unwrap();
            channel.close();
            drop(channel);
            reading.join().unwrap();
            for _ in 0..5 {
                let _ = far.write_all(&[1, 0, 0, 0, 1, 7]);
                std::thread::sleep(Duration::from_millis(2));
            }
            let mut received = Vec::new();
            far.read_to_end(&mut received).unwrap();
            assert!(received.ends_with(b"last words"));
        }
    }

    #[test]
    fn everything_written_before_the_close_arrives_when_input_crosses_it_before_it_is_read() {
        let (channel, mut far) = pair();
        let mut near = &channel.0.stream;
        near.set_nonblocking(true).unwrap();
        let mut written = 0;
        let full = loop {
            match near.write(&[7; 4096]) {
                Ok(count) => written += count,
                Err(error) => break error,
            }
        };
        assert_eq!(full.kind(), io::ErrorKind::WouldBlock);
        near.set_nonblocking(false).unwrap();
        let mut reader = channel.try_clone().unwrap();
        let reading = std::thread::spawn(move || reader.recv());
        channel.close();
        drop(channel);
        assert!(matches!(reading.join().unwrap(), Ok(None)));
        for _ in 0..5 {
            far.write_all(&[1, 0, 0, 0, 1, 7]).unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        let mut received = Vec::new();
        let ended = far.read_to_end(&mut received);
        assert_eq!(
            (received.len(), ended.is_ok()),
            (written, true),
            "{ended:?}"
        );
    }

    #[test]
    fn a_peer_that_never_stops_sending_is_let_go() {
        let (mut channel, mut far) = pair();
        channel.bytes(b"last words").unwrap();
        channel.close();
        drop(channel);
        far.set_write_timeout(Some(Duration::from_secs(60)))
            .unwrap();
        let (told, heard) = mpsc::channel();
        std::thread::spawn(move || {
            let error = loop {
                if let Err(error) = far.write_all(&[0; 4096]) {
                    break error;
                }
            };
            told.send(error.kind()).unwrap();
        });
        let ended = heard
            .recv_timeout(Duration::from_secs(120))
            .expect("the peer is let go");
        assert!(
            !matches!(ended, io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock),
            "{ended}"
        );
    }

    #[test]
    fn closing_a_channel_ends_its_waiting_reader_while_the_other_side_stays_open() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let near = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut far, _) = listener.accept().unwrap();
        let mut channel = Channel::from_local_stream(near).unwrap();
        let mut reader = channel.try_clone().unwrap();
        far.write_all(&[1, 0, 0, 0, 1, 7]).unwrap();
        let (told, heard) = mpsc::channel();
        std::thread::spawn(move || {
            while let Some(packet) = reader.recv().unwrap() {
                told.send(Some(packet)).unwrap();
            }
            told.send(None).unwrap();
        });
        let patience = Duration::from_secs(30);
        assert!(matches!(
            heard.recv_timeout(patience).unwrap(),
            Some(Packet::Bytes(bytes)) if bytes == [7]
        ));
        channel.bytes(b"last words").unwrap();
        channel.close();
        assert!(
            heard
                .recv_timeout(patience)
                .expect("the reader ends")
                .is_none()
        );
        let mut received = Vec::new();
        far.read_to_end(&mut received).unwrap();
        assert!(received.ends_with(b"last words"));
    }
}
