use std::collections::BTreeMap;
use std::io::{self, BufRead, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::PathBuf;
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

pub struct Channel(TcpStream);

impl Channel {
    pub fn connect(endpoint: SocketAddr, key: &StreamKey) -> io::Result<Self> {
        if !IpAddr::is_loopback(&endpoint.ip()) {
            return Err(invalid("the data endpoint is not local"));
        }
        let mut stream = TcpStream::connect_timeout(&endpoint, DATA_TIMEOUT)?;
        stream.set_write_timeout(Some(DATA_TIMEOUT))?;
        write_control(&mut stream, key)?;
        Ok(Self(stream))
    }

    pub fn from_local_stream(stream: TcpStream) -> io::Result<Self> {
        stream.set_nodelay(true)?;
        stream.set_write_timeout(Some(DATA_TIMEOUT))?;
        Ok(Self(stream))
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        self.0.try_clone().map(Self)
    }

    pub fn recv(&mut self) -> io::Result<Option<Packet>> {
        let mut header = [0; 5];
        if self.0.read(&mut header[..1])? == 0 {
            return Ok(None);
        }
        self.0.read_exact(&mut header[1..])?;
        let count = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
        if count > MAX_FRAME {
            return Err(invalid("oversized data frame"));
        }
        let mut bytes = vec![0; count];
        self.0.read_exact(&mut bytes)?;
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
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }

    fn send(&mut self, kind: u8, data: &[u8]) -> io::Result<()> {
        if data.len() > MAX_FRAME {
            return Err(invalid("oversized data frame"));
        }
        let mut header = [kind, 0, 0, 0, 0];
        header[1..].copy_from_slice(&(data.len() as u32).to_be_bytes());
        self.0.write_all(&header)?;
        self.0.write_all(data)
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
