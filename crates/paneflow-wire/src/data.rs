use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::Value;

use crate::Endpoint;
use crate::bytes::BytesOpening;
use crate::client::{HttpResponse, Socket, Upgraded, upgrade};
use crate::http::Upgrade;
use crate::silence::{Listening, StreamWatch, WatchStep};
use crate::transport::Peer;
use crate::ws::{Message, MessageRead, MessageReader, MessageWriter, WsError};

pub const DATA_PATH: &str = "/api/data";
pub const TERMINAL_SUBPROTOCOL: &str = "paneflow.data.terminal.v1";
pub const INBAND_PREFIX: &str = "paneflow1";
pub const NONCE_DIGITS: usize = 20;
pub const MARKER_BYTES: usize = 2 + INBAND_PREFIX.len() + 1 + NONCE_DIGITS + 1;
pub const UNSEALED_NONCE: u64 = 0;
const SMALLEST_NONCE: u64 = 10_000_000_000_000_000_000;

pub const TICKET_BYTES: usize = 16;
pub const TICKET_CHARS: usize = 22;
pub const MAX_STREAM_MESSAGE: usize = 64 * 1024;
pub const RESUME_WINDOW: Duration = Duration::from_secs(60);
pub const TICKET_LIFETIME: Duration = Duration::from_secs(60);
pub const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(5);
pub const UNREAD_LIMIT_BYTES: u64 = 8 * 1024 * 1024;

pub const HELLO: u8 = 0x01;
pub const RESUME: u8 = 0x02;
pub const WELCOME: u8 = 0x81;
pub const REJECT: u8 = 0x82;

pub const HELLO_BYTES: usize = 1 + TICKET_BYTES;
pub const RESUME_BYTES: usize = 1 + TICKET_BYTES + 8;
pub const WELCOME_BYTES: usize = 32;
const SENT_AFTER_WELCOME: &[u8] = b"welcome";
pub(crate) const STILL_THERE: &[u8] = b"still there";

pub const CLOSE_STREAM_ENDED: u16 = 1000;
pub const CLOSE_GOING_AWAY: u16 = 1001;
pub const CLOSE_PROTOCOL: u16 = 1002;
pub const CLOSE_UNAVAILABLE: u16 = 1008;
pub const CLOSE_TOO_LARGE: u16 = 1009;
pub const CLOSE_FAILED: u16 = 1011;
pub const CLOSE_RECONNECT: u16 = 1013;
pub const CLOSE_SURFACE_CLOSED: u16 = 4000;

pub const HANDSHAKE_REJECTED: &str = "data handshake rejected";
pub const RECONNECT_REQUIRED: &str = "data reconnect required";
pub const SURFACE_CLOSED: &str = "surface closed";
pub const KEEPALIVE_TIMEOUT: &str = "keepalive timeout";
pub(crate) const LINGER_BYTES: usize = 4 * 1024 * 1024;
pub const PROVIDER_CANCELED: &str = "data provider canceled";
pub const PROVIDER_UNAVAILABLE: &str = "data provider unavailable";
pub const PROVIDER_FAILED: &str = "data provider failed";
pub const RESUMED_ELSEWHERE: &str = "stream resumed on another connection";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ticket(pub [u8; TICKET_BYTES]);

impl Ticket {
    pub fn random() -> Self {
        Self(random_bytes())
    }

    pub fn encode(&self) -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(self.0)
    }

    pub fn decode(text: &str) -> Option<Self> {
        if text.len() != TICKET_CHARS {
            return None;
        }
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(text)
            .ok()?;
        Some(Self(bytes.try_into().ok()?))
    }
}

pub type Token = Ticket;

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    if getrandom::fill(&mut bytes).is_err() {
        let fallback = uuid::Uuid::new_v4();
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = fallback.as_bytes()[index % 16];
        }
    }
    bytes
}

pub fn random_nonce() -> u64 {
    loop {
        let nonce = u64::from_le_bytes(random_bytes());
        if nonce >= SMALLEST_NONCE {
            return nonce;
        }
    }
}

pub fn marker(nonce: u64) -> Vec<u8> {
    format!("\x1b_{INBAND_PREFIX};{nonce:020};").into_bytes()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    Unknown = 0x01,
    AlreadyConnected = 0x02,
    Unavailable = 0x03,
    Limit = 0x04,
    Malformed = 0x05,
    Failed = 0x06,
    WrongSubprotocol = 0x07,
    Undecided = 0x08,
}

impl Reject {
    pub fn from_byte(byte: u8) -> Option<Self> {
        Some(match byte {
            0x01 => Self::Unknown,
            0x02 => Self::AlreadyConnected,
            0x03 => Self::Unavailable,
            0x04 => Self::Limit,
            0x05 => Self::Malformed,
            0x06 => Self::Failed,
            0x07 => Self::WrongSubprotocol,
            0x08 => Self::Undecided,
            _ => return None,
        })
    }

    pub fn close_code(self) -> u16 {
        match self {
            Self::Unknown | Self::Malformed | Self::WrongSubprotocol => CLOSE_PROTOCOL,
            Self::AlreadyConnected | Self::Limit | Self::Undecided => CLOSE_UNAVAILABLE,
            Self::Unavailable => CLOSE_RECONNECT,
            Self::Failed => CLOSE_FAILED,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handshake {
    Hello {
        ticket: Ticket,
        behind: Option<Token>,
    },
    Resume {
        token: Token,
        count: u64,
    },
}

impl Handshake {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        match *bytes.first()? {
            HELLO if bytes.len() >= HELLO_BYTES => Some(Self::Hello {
                ticket: Ticket(bytes[1..HELLO_BYTES].try_into().ok()?),
                behind: bytes
                    .get(HELLO_BYTES..HELLO_BYTES + TICKET_BYTES)
                    .and_then(|token| token.try_into().ok())
                    .map(Ticket),
            }),
            RESUME if bytes.len() >= RESUME_BYTES => Some(Self::Resume {
                token: Ticket(bytes[1..1 + TICKET_BYTES].try_into().ok()?),
                count: u64::from_le_bytes(bytes[1 + TICKET_BYTES..RESUME_BYTES].try_into().ok()?),
            }),
            _ => None,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Hello { ticket, behind } => {
                let mut bytes = vec![HELLO];
                bytes.extend_from_slice(&ticket.0);
                if let Some(token) = behind {
                    bytes.extend_from_slice(&token.0);
                }
                bytes
            }
            Self::Resume { token, count } => {
                let mut bytes = vec![RESUME];
                bytes.extend_from_slice(&token.0);
                bytes.extend_from_slice(&count.to_le_bytes());
                bytes
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Welcome {
    pub token: Token,
    pub resume_window_ms: u32,
    pub nonce: u64,
}

impl Welcome {
    pub fn encode(&self) -> [u8; WELCOME_BYTES] {
        let mut bytes = [0u8; WELCOME_BYTES];
        bytes[0] = WELCOME;
        bytes[1..17].copy_from_slice(&self.token.0);
        bytes[20..24].copy_from_slice(&self.resume_window_ms.to_le_bytes());
        bytes[24..32].copy_from_slice(&self.nonce.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != WELCOME_BYTES || bytes[0] != WELCOME || bytes[17..20] != [0, 0, 0] {
            return None;
        }
        Some(Self {
            token: Ticket(bytes[1..17].try_into().ok()?),
            resume_window_ms: u32::from_le_bytes(bytes[20..24].try_into().ok()?),
            nonce: u64::from_le_bytes(bytes[24..32].try_into().ok()?),
        })
    }
}

pub fn inband(nonce: u64, message: &Value) -> Vec<u8> {
    let mut bytes = marker(nonce);
    bytes.extend_from_slice(message.to_string().as_bytes());
    bytes.extend_from_slice(b"\x1b\\");
    bytes
}

#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    Bytes(Vec<u8>),
    Message(Value),
}

const MAX_INBAND_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone)]
pub struct InbandScanner {
    marker: Vec<u8>,
    held: Vec<u8>,
    message: Option<Vec<u8>>,
    overflowed: bool,
}

impl InbandScanner {
    pub fn new(nonce: u64) -> Self {
        Self {
            marker: marker(nonce),
            held: Vec::new(),
            message: None,
            overflowed: false,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Piece> {
        let mut pieces = Vec::new();
        let mut plain = Vec::new();
        let mut input = std::mem::take(&mut self.held);
        input.extend_from_slice(bytes);
        let mut index = 0;
        while index < input.len() {
            if let Some(body) = self.message.as_mut() {
                match find_terminator(&input[index..]) {
                    Some(end) => {
                        body.extend_from_slice(&input[index..index + end]);
                        index += end + 2;
                        let body = self.message.take().unwrap_or_default();
                        let overflowed = std::mem::take(&mut self.overflowed);
                        if !overflowed && let Ok(value) = serde_json::from_slice::<Value>(&body) {
                            flush(&mut plain, &mut pieces);
                            pieces.push(Piece::Message(value));
                        }
                    }
                    None => {
                        let rest = &input[index..];
                        let keep = usize::from(rest.last() == Some(&0x1b));
                        body.extend_from_slice(&rest[..rest.len() - keep]);
                        if body.len() > MAX_INBAND_BYTES {
                            body.clear();
                            self.overflowed = true;
                        }
                        self.held = rest[rest.len() - keep..].to_vec();
                        index = input.len();
                    }
                }
                continue;
            }
            let rest = &input[index..];
            let Some(escape) = rest.iter().position(|byte| *byte == 0x1b) else {
                plain.extend_from_slice(rest);
                break;
            };
            plain.extend_from_slice(&rest[..escape]);
            let candidate = &rest[escape..];
            let compared = candidate.len().min(self.marker.len());
            if candidate[..compared] != self.marker[..compared] {
                plain.push(0x1b);
                index += escape + 1;
                continue;
            }
            if compared < self.marker.len() {
                self.held = candidate.to_vec();
                break;
            }
            self.message = Some(Vec::new());
            index += escape + self.marker.len();
        }
        flush(&mut plain, &mut pieces);
        pieces
    }
}

fn flush(plain: &mut Vec<u8>, pieces: &mut Vec<Piece>) {
    if !plain.is_empty() {
        pieces.push(Piece::Bytes(std::mem::take(plain)));
    }
}

fn find_terminator(bytes: &[u8]) -> Option<usize> {
    bytes.windows(2).position(|pair| pair == b"\x1b\\")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pull {
    Bytes(usize),
    Idle,
    Close(u16, &'static str),
}

pub trait StreamSource: Send {
    fn pull(&mut self, buffer: &mut Vec<u8>, max: usize, wait: Duration) -> Pull;

    fn delivered(&mut self, count: u64);

    fn disconnected(&mut self, ended: bool);

    fn served_to(&mut self, _client: Goodbye) {}
}

pub struct Goodbye(Arc<Heard>);

impl Goodbye {
    pub fn was_said(&self) -> bool {
        self.0.ended_by_client()
    }
}

#[derive(Debug, Clone, Default)]
pub struct Arrival(Arc<AtomicBool>);

impl Arrival {
    pub fn confirm(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_confirmed(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

pub struct Opening {
    pub welcome: Welcome,
    pub welcome_arrival: Arrival,
    pub source: Box<dyn StreamSource>,
}

pub enum Served {
    Output(Opening),
    Bytes(BytesOpening),
}

impl From<Opening> for Served {
    fn from(opening: Opening) -> Self {
        Self::Output(opening)
    }
}

pub trait DataProvider: Send + Sync + 'static {
    fn open(&self, peer: &Peer, subprotocol: &str, handshake: Handshake) -> Result<Served, Reject>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataLimits {
    pub handshake_deadline: Duration,
    pub ping_interval: Duration,
    pub pong_timeout: Duration,
    pub write_deadline: Duration,
    pub read_slice: Duration,
    pub close_linger: Duration,
}

impl Default for DataLimits {
    fn default() -> Self {
        Self {
            handshake_deadline: HANDSHAKE_DEADLINE,
            ping_interval: Duration::from_secs(120),
            pong_timeout: Duration::from_secs(60),
            write_deadline: Duration::from_secs(60),
            read_slice: Duration::from_secs(1),
            close_linger: Duration::from_secs(2),
        }
    }
}

fn read_handshake(reader: &mut MessageReader, deadline: Instant) -> Result<Handshake, Reject> {
    loop {
        match reader.read(MAX_STREAM_MESSAGE, deadline) {
            Ok(MessageRead::Message(Message::Binary(bytes))) => {
                return Handshake::parse(&bytes).ok_or(Reject::Malformed);
            }
            Ok(MessageRead::Message(Message::Ping(_) | Message::Pong(_))) => {}
            Ok(MessageRead::Idle) if Instant::now() < deadline => {}
            Ok(_) | Err(_) => return Err(Reject::Malformed),
        }
    }
}

fn reject(
    writer: &mut MessageWriter,
    reader: &mut MessageReader,
    reason: Reject,
    limits: &DataLimits,
) {
    let _ = writer.binary(&[REJECT, reason as u8], limits.write_deadline);
    let _ = writer.close(
        reason.close_code(),
        HANDSHAKE_REJECTED,
        limits.write_deadline,
    );
    reader.discard(Instant::now() + Duration::from_secs(2), 64 * 1024);
}

type SharedWriter = Mutex<MessageWriter>;

fn hold(writer: &SharedWriter) -> MutexGuard<'_, MessageWriter> {
    writer.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Heard {
    closed: Mutex<Option<u16>>,
    pong_owed: Mutex<Option<Vec<u8>>>,
    gone: AtomicBool,
    last_heard_ms: AtomicU64,
    started: Instant,
}

impl Heard {
    fn note(&self) {
        let elapsed = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.last_heard_ms.store(elapsed, Ordering::Release);
    }

    fn owe_a_pong(&self, payload: Vec<u8>) {
        *self
            .pong_owed
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(payload);
    }

    fn pay_the_pong(&self, writer: &mut MessageWriter, timeout: Duration) -> io::Result<()> {
        let owed = self
            .pong_owed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        owed.map_or(Ok(()), |payload| writer.pong(&payload, timeout))
    }

    fn ended_by_client(&self) -> bool {
        *self.closed.lock().unwrap_or_else(PoisonError::into_inner) == Some(CLOSE_STREAM_ENDED)
    }

    fn silent_for(&self) -> Duration {
        let heard = self.last_heard_ms.load(Ordering::Acquire);
        self.started
            .elapsed()
            .saturating_sub(Duration::from_millis(heard))
    }
}

fn message_bytes(message: &Message) -> usize {
    match message {
        Message::Text(text) => text.len(),
        Message::Binary(bytes) | Message::Ping(bytes) | Message::Pong(bytes) => bytes.len(),
        Message::Close(reason) => reason.as_ref().map_or(0, |(_, text)| text.len()),
    }
}

fn read_after_welcome(
    mut reader: MessageReader,
    heard: &Heard,
    welcome_arrival: &Arrival,
    writer: &SharedWriter,
    limits: &DataLimits,
) {
    let mut drain: Option<(Instant, usize)> = None;
    loop {
        if drain.is_none() && heard.gone.load(Ordering::Acquire) {
            drain = Some((Instant::now() + limits.close_linger, 0));
        }
        let next = Instant::now() + limits.read_slice;
        let deadline = drain.map_or(next, |(until, _)| until.min(next));
        match reader.read(MAX_STREAM_MESSAGE, deadline) {
            Ok(MessageRead::Message(Message::Close(reason))) => {
                heard.note();
                *heard.closed.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some(reason.map_or(1005, |(code, _)| code));
                break;
            }
            Ok(MessageRead::Message(message)) => {
                heard.note();
                if matches!(&message, Message::Pong(echoed) if echoed == SENT_AFTER_WELCOME) {
                    welcome_arrival.confirm();
                }
                if let Some((until, drained)) = drain.as_mut() {
                    *drained = drained.saturating_add(message_bytes(&message));
                    if *drained >= LINGER_BYTES || Instant::now() >= *until {
                        break;
                    }
                }
                if let Message::Ping(payload) = message {
                    heard.owe_a_pong(payload);
                    if !heard.gone.load(Ordering::Acquire)
                        && let Ok(mut writer) = writer.try_lock()
                    {
                        let _ = heard.pay_the_pong(&mut writer, limits.write_deadline);
                    }
                }
            }
            Ok(MessageRead::Idle) => {
                if heard.gone.load(Ordering::Acquire) {
                    break;
                }
            }
            Ok(MessageRead::Eof) | Err(_) => break,
        }
    }
    heard.gone.store(true, Ordering::Release);
}

pub fn serve(provider: &dyn DataProvider, upgrade: Upgrade, limits: DataLimits) {
    let Upgrade {
        mut reader,
        mut writer,
        peer,
        subprotocol,
        ..
    } = upgrade;
    let handshake = match read_handshake(&mut reader, Instant::now() + limits.handshake_deadline) {
        Ok(handshake) => handshake,
        Err(reason) => {
            reject(&mut writer, &mut reader, reason, &limits);
            peer.break_off();
            return;
        }
    };
    let Opening {
        welcome,
        welcome_arrival,
        mut source,
    } = match provider.open(&peer, &subprotocol, handshake) {
        Ok(Served::Output(opening)) => opening,
        Ok(Served::Bytes(opening)) => {
            crate::bytes::serve(opening, reader, writer, &peer, &limits);
            return;
        }
        Err(reason) => {
            reject(&mut writer, &mut reader, reason, &limits);
            peer.break_off();
            return;
        }
    };
    if writer
        .binary(&welcome.encode(), limits.write_deadline)
        .is_err()
    {
        source.disconnected(false);
        peer.break_off();
        return;
    }
    let heard = Arc::new(Heard {
        closed: Mutex::new(None),
        pong_owed: Mutex::new(None),
        gone: AtomicBool::new(false),
        last_heard_ms: AtomicU64::new(0),
        started: Instant::now(),
    });
    source.served_to(Goodbye(Arc::clone(&heard)));
    let reader_heard = Arc::clone(&heard);
    writer.frames().keep_reader_after_failed_send();
    let writer = Arc::new(Mutex::new(writer));
    let pongs = Arc::clone(&writer);
    let read = std::thread::Builder::new()
        .name("paneflow-data-read".into())
        .spawn(move || {
            read_after_welcome(reader, &reader_heard, &welcome_arrival, &pongs, &limits);
        });
    let _ = hold(&writer).ping(SENT_AFTER_WELCOME, limits.write_deadline);
    let pumped = pump(&mut *source, &writer, &heard, &limits);
    heard.gone.store(true, Ordering::Release);
    if pumped == Pumped::Lost {
        peer.break_off();
    }
    if let Ok(read) = read {
        let _ = read.join();
    }
    peer.break_off();
    source.disconnected(pumped == Pumped::Ended || heard.ended_by_client());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pumped {
    Ended,
    Lost,
    Unwritable,
}

fn pump(
    source: &mut dyn StreamSource,
    writer: &SharedWriter,
    heard: &Heard,
    limits: &DataLimits,
) -> Pumped {
    let mut buffer = Vec::with_capacity(MAX_STREAM_MESSAGE);
    let mut next_ping = Instant::now() + limits.ping_interval;
    let closed = |sent: io::Result<()>, ended| match (sent, ended) {
        (_, true) => Pumped::Ended,
        (Ok(()), false) => Pumped::Lost,
        (Err(_), false) => Pumped::Unwritable,
    };
    loop {
        if let Some(code) = *heard.closed.lock().unwrap_or_else(PoisonError::into_inner) {
            let sent = hold(writer).close(code_echo(code), "", limits.write_deadline);
            return closed(sent, code == CLOSE_STREAM_ENDED);
        }
        if heard.gone.load(Ordering::Acquire) {
            return Pumped::Lost;
        }
        if heard.silent_for() > limits.ping_interval + limits.pong_timeout {
            let sent =
                hold(writer).close(CLOSE_GOING_AWAY, KEEPALIVE_TIMEOUT, limits.write_deadline);
            return closed(sent, false);
        }
        if heard
            .pay_the_pong(&mut hold(writer), limits.write_deadline)
            .is_err()
        {
            return Pumped::Unwritable;
        }
        let now = Instant::now();
        if now >= next_ping {
            if hold(writer)
                .ping(b"paneflow", limits.write_deadline)
                .is_err()
            {
                return Pumped::Unwritable;
            }
            next_ping = now + limits.ping_interval;
        }
        let wait = next_ping
            .saturating_duration_since(Instant::now())
            .min(limits.read_slice);
        buffer.clear();
        match source.pull(&mut buffer, MAX_STREAM_MESSAGE, wait) {
            Pull::Bytes(count) if count > 0 => {
                if hold(writer)
                    .binary(&buffer[..count], limits.write_deadline)
                    .is_err()
                {
                    return Pumped::Unwritable;
                }
                source.delivered(count as u64);
            }
            Pull::Bytes(_) | Pull::Idle => {}
            Pull::Close(code, reason) => {
                let sent = hold(writer).close(code, reason, limits.write_deadline);
                return closed(sent, code != CLOSE_GOING_AWAY);
            }
        }
    }
}

fn code_echo(code: u16) -> u16 {
    if code == 1005 {
        CLOSE_STREAM_ENDED
    } else {
        code
    }
}

#[derive(Debug)]
pub enum OpenError {
    Io(io::Error),
    Refused(HttpResponse),
    Rejected(Reject, Option<u8>),
    Closed(Option<(u16, String)>),
    Malformed(String),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "the data connection failed: {error}"),
            Self::Refused(response) => {
                write!(
                    formatter,
                    "the server refused {DATA_PATH} with HTTP {}",
                    response.status
                )
            }
            Self::Rejected(reason, raw) => {
                write!(
                    formatter,
                    "the server rejected the data handshake: {reason:?} ({raw:?})"
                )
            }
            Self::Closed(reason) => write!(
                formatter,
                "the server closed the data connection: {reason:?}"
            ),
            Self::Malformed(reason) => {
                write!(formatter, "malformed data handshake reply: {reason}")
            }
        }
    }
}

impl std::error::Error for OpenError {}

impl OpenError {
    pub fn refuses_an_unpaired_device(&self) -> bool {
        matches!(self, Self::Refused(response) if response.refuses_an_unpaired_device())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamRead {
    Bytes(Vec<u8>),
    Closed(Option<(u16, String)>),
    Dropped,
    Idle,
}

pub struct DataStream {
    socket: Socket,
    pub welcome: Welcome,
    received: u64,
    timeout: Duration,
    watch: Option<Box<StreamWatch>>,
}

pub(crate) fn shake_hands(
    endpoint: &Endpoint,
    subprotocol: &str,
    handshake: Handshake,
    timeout: Duration,
) -> Result<(Socket, Vec<u8>), OpenError> {
    let mut socket = DataStream::open_raw(endpoint, subprotocol, &handshake.encode(), timeout)?;
    let deadline = Instant::now() + timeout;
    loop {
        match socket.reader().read(MAX_STREAM_MESSAGE, deadline) {
            Ok(MessageRead::Message(Message::Binary(bytes))) => {
                if bytes.first() == Some(&REJECT) {
                    let raw = bytes.get(1).copied();
                    let reason = raw.and_then(Reject::from_byte).unwrap_or(Reject::Failed);
                    return Err(OpenError::Rejected(reason, raw));
                }
                return Ok((socket, bytes));
            }
            Ok(MessageRead::Message(Message::Ping(payload))) => {
                let _ = socket.writer().pong(&payload, timeout);
            }
            Ok(MessageRead::Message(Message::Close(reason))) => {
                return Err(OpenError::Closed(reason));
            }
            Ok(MessageRead::Message(_)) => {}
            Ok(MessageRead::Idle) if Instant::now() < deadline => {}
            Ok(MessageRead::Idle) => {
                return Err(OpenError::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "no WELCOME arrived",
                )));
            }
            Ok(MessageRead::Eof) => return Err(OpenError::Closed(None)),
            Err(WsError::Truncated) => return Err(OpenError::Closed(None)),
            Err(WsError::Io(error)) => return Err(OpenError::Io(error)),
            Err(error) => return Err(OpenError::Malformed(error.to_string())),
        }
    }
}

impl DataStream {
    pub fn hello(
        endpoint: impl Into<Endpoint>,
        subprotocol: &str,
        ticket: Ticket,
        timeout: Duration,
    ) -> Result<Self, OpenError> {
        Self::hello_behind(endpoint, subprotocol, ticket, None, timeout)
    }

    pub fn hello_behind(
        endpoint: impl Into<Endpoint>,
        subprotocol: &str,
        ticket: Ticket,
        behind: Option<Token>,
        timeout: Duration,
    ) -> Result<Self, OpenError> {
        Self::open(
            endpoint,
            subprotocol,
            Handshake::Hello { ticket, behind },
            0,
            timeout,
        )
    }

    pub fn resume(
        endpoint: impl Into<Endpoint>,
        subprotocol: &str,
        token: Token,
        count: u64,
        timeout: Duration,
    ) -> Result<Self, OpenError> {
        Self::open(
            endpoint,
            subprotocol,
            Handshake::Resume { token, count },
            count,
            timeout,
        )
    }

    pub fn open_raw(
        endpoint: impl Into<Endpoint>,
        subprotocol: &str,
        handshake: &[u8],
        timeout: Duration,
    ) -> Result<Socket, OpenError> {
        let mut socket =
            match upgrade(endpoint, DATA_PATH, subprotocol, timeout).map_err(OpenError::Io)? {
                Upgraded::Open(socket) => socket,
                Upgraded::Refused(response) => return Err(OpenError::Refused(response)),
            };
        if !handshake.is_empty() {
            socket
                .writer()
                .binary(handshake, timeout)
                .map_err(OpenError::Io)?;
        }
        Ok(socket)
    }

    fn open(
        endpoint: impl Into<Endpoint>,
        subprotocol: &str,
        handshake: Handshake,
        received: u64,
        timeout: Duration,
    ) -> Result<Self, OpenError> {
        let endpoint = endpoint.into();
        let (socket, greeting) = shake_hands(&endpoint, subprotocol, handshake, timeout)?;
        let welcome = Welcome::decode(&greeting).ok_or_else(|| {
            OpenError::Malformed(format!("{} bytes that are no WELCOME", greeting.len()))
        })?;
        let mut stream = Self {
            socket,
            welcome,
            received,
            timeout,
            watch: endpoint.route().map(|route| {
                let mut watch = StreamWatch::new(route);
                if endpoint.answers_data_pings() {
                    watch.answers_pings();
                }
                Box::new(watch)
            }),
        };
        stream.ask_whether_the_server_is_there();
        Ok(stream)
    }

    fn ask_whether_the_server_is_there(&mut self) {
        if let Some(watch) = &mut self.watch {
            watch.pinged_behind(0);
            let _ = self.socket.writer().ping(STILL_THERE, self.timeout);
        }
    }

    pub fn received(&self) -> u64 {
        self.received
    }

    pub fn token(&self) -> Token {
        self.welcome.token
    }

    pub fn nonce(&self) -> u64 {
        self.welcome.nonce
    }

    pub fn peer(&self) -> &Peer {
        self.socket.peer()
    }

    pub fn read(&mut self, wait: Duration) -> StreamRead {
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let slice = self
                .watch
                .as_ref()
                .map_or(left, |watch| left.min(watch.slice()));
            let listening = Listening::during(slice);
            let read = self
                .socket
                .reader()
                .read(MAX_STREAM_MESSAGE, Instant::now() + slice);
            match read {
                Ok(MessageRead::Message(Message::Binary(bytes))) => {
                    self.received += bytes.len() as u64;
                    return StreamRead::Bytes(bytes);
                }
                Ok(MessageRead::Message(Message::Ping(payload))) => {
                    let _ = self.socket.writer().pong(&payload, self.timeout);
                }
                Ok(MessageRead::Message(Message::Close(reason))) => {
                    let echoed = reason
                        .as_ref()
                        .map_or(CLOSE_STREAM_ENDED, |(code, _)| *code);
                    let _ = self.socket.writer().close(echoed, "", self.timeout);
                    return StreamRead::Closed(reason);
                }
                Ok(MessageRead::Message(Message::Pong(_))) => {
                    if let Some(watch) = &mut self.watch {
                        watch.answers_pings();
                    }
                }
                Ok(MessageRead::Message(_)) => {}
                Ok(MessageRead::Idle) => {
                    let received = self.socket.reader().received_bytes();
                    let step = self
                        .watch
                        .as_mut()
                        .map(|watch| watch.after_idle(received, &listening));
                    match step {
                        Some(WatchStep::Lost) => {
                            self.socket.peer().break_off();
                            return StreamRead::Dropped;
                        }
                        Some(WatchStep::Ping) => self.ask_whether_the_server_is_there(),
                        Some(WatchStep::Listen) | None => {}
                    }
                    if Instant::now() >= deadline {
                        return StreamRead::Idle;
                    }
                }
                Ok(MessageRead::Eof) | Err(WsError::Io(_) | WsError::Truncated) => {
                    return StreamRead::Dropped;
                }
                Err(_) => return StreamRead::Dropped,
            }
        }
    }

    pub fn close(mut self, code: u16) {
        let _ = self.socket.writer().close(code, "", self.timeout);
        self.socket.peer().break_off();
    }

    pub fn drop_without_close(self) {
        self.socket.drop_without_close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_ticket_is_sixteen_bytes_written_as_twenty_two_base64url_characters() {
        let ticket = Ticket::random();
        let text = ticket.encode();
        assert_eq!(text.len(), TICKET_CHARS);
        assert!(
            text.bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        );
        assert_eq!(Ticket::decode(&text), Some(ticket));
        assert_eq!(Ticket::decode("short"), None);
    }

    #[test]
    fn the_handshake_messages_have_the_fixed_layouts_in_little_endian() {
        let ticket = Ticket([7; TICKET_BYTES]);
        let hello = Handshake::Hello {
            ticket,
            behind: None,
        }
        .encode();
        assert_eq!(hello.len(), HELLO_BYTES);
        assert_eq!(hello[0], 0x01);
        let resume = Handshake::Resume {
            token: ticket,
            count: 0x0102_0304_0506_0708,
        }
        .encode();
        assert_eq!(resume.len(), RESUME_BYTES);
        assert_eq!(&resume[17..25], &[8, 7, 6, 5, 4, 3, 2, 1]);
        let mut extended = hello.clone();
        extended.extend_from_slice(b"later fields");
        assert_eq!(
            Handshake::parse(&extended),
            Some(Handshake::Hello {
                ticket,
                behind: None
            })
        );
        let behind = Handshake::Hello {
            ticket,
            behind: Some(Ticket([9; TICKET_BYTES])),
        };
        assert_eq!(
            behind.encode()[..HELLO_BYTES],
            hello,
            "a server that knows no replaced stream reads the same ticket"
        );
        assert_eq!(Handshake::parse(&behind.encode()), Some(behind));
        assert_eq!(Handshake::parse(&hello[..10]), None);
        let welcome = Welcome {
            token: ticket,
            resume_window_ms: 60_000,
            nonce: 0x1122_3344_5566_7788,
        };
        let encoded = welcome.encode();
        assert_eq!(encoded[0], 0x81);
        assert_eq!(&encoded[17..20], &[0, 0, 0]);
        assert_eq!(&encoded[20..24], &60_000u32.to_le_bytes());
        assert_eq!(
            &encoded[24..32],
            &[0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]
        );
        assert_eq!(Welcome::decode(&encoded), Some(welcome));
    }

    #[test]
    fn the_scanner_takes_messages_with_its_nonce_across_any_split() {
        let message = inband(42, &json!({"type": "resize", "cols": 80}));
        let mut stream = b"before\x1b[1m".to_vec();
        stream.extend_from_slice(&message);
        stream.extend_from_slice(b"after");
        for split in 0..stream.len() {
            let mut scanner = InbandScanner::new(42);
            let mut pieces = scanner.feed(&stream[..split]);
            pieces.extend(scanner.feed(&stream[split..]));
            let mut bytes = Vec::new();
            let mut messages = Vec::new();
            for piece in pieces {
                match piece {
                    Piece::Bytes(chunk) => bytes.extend_from_slice(&chunk),
                    Piece::Message(value) => {
                        assert_eq!(bytes, b"before\x1b[1m", "split at {split}");
                        messages.push(value);
                    }
                }
            }
            assert_eq!(bytes, b"before\x1b[1mafter", "split at {split}");
            assert_eq!(
                messages,
                vec![json!({"type": "resize", "cols": 80})],
                "split at {split}"
            );
        }
    }

    #[test]
    fn every_nonce_has_twenty_digits_so_a_marker_has_one_length() {
        for _ in 0..64 {
            let nonce = random_nonce();
            assert_eq!(nonce.to_string().len(), NONCE_DIGITS);
            assert_eq!(marker(nonce).len(), MARKER_BYTES);
        }
        assert_eq!(marker(UNSEALED_NONCE).len(), MARKER_BYTES);
    }

    #[test]
    fn a_message_with_another_nonce_stays_program_bytes() {
        let forged = inband(41, &json!({"type": "reset"}));
        let mut scanner = InbandScanner::new(42);
        let pieces = scanner.feed(&forged);
        assert_eq!(pieces, vec![Piece::Bytes(forged)]);
    }
}
