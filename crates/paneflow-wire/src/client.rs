use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine as _;
use paneflow_api::authorize::REASON_DEVICE_NOT_PAIRED;
use serde_json::{Value, json};

use crate::Endpoint;
use crate::control::{CALL_PATH, CONTROL_PATH, CONTROL_SUBPROTOCOL};
use crate::deflate;
use crate::http::BYTES_PROTOCOL;
use crate::transport::{Peer, RecvHalf, RemoteStream, SendHalf, is_timeout};
use crate::ws::{
    FrameReader, FrameWriter, Message, MessageRead, MessageReader, MessageWriter, WsError,
};

const MAX_RESPONSE_HEAD: usize = 64 * 1024;
const MAX_RESPONSE_BODY: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }

    pub fn refuses_an_unpaired_device(&self) -> bool {
        self.status == 403
            && self
                .json()
                .is_some_and(|body| body["error"]["data"]["reason"] == REASON_DEVICE_NOT_PAIRED)
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

pub fn is_hang_up(kind: io::ErrorKind) -> bool {
    matches!(
        kind,
        io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::UnexpectedEof
    )
}

fn hung_up(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, message)
}

fn read_response_head(
    recv: &mut RecvHalf,
    deadline: Instant,
) -> io::Result<Option<(HttpResponse, Vec<u8>)>> {
    let mut buffer = Vec::new();
    let mut scratch = vec![0u8; 16 * 1024];
    loop {
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut response = httparse::Response::new(&mut headers);
        match response.parse(&buffer) {
            Ok(httparse::Status::Complete(length)) => {
                let head = HttpResponse {
                    status: response.code.unwrap_or_default(),
                    headers: response
                        .headers
                        .iter()
                        .map(|header| {
                            (
                                header.name.to_string(),
                                String::from_utf8_lossy(header.value).into_owned(),
                            )
                        })
                        .collect(),
                    body: Vec::new(),
                };
                let rest = buffer.split_off(length);
                return Ok(Some((head, rest)));
            }
            Ok(httparse::Status::Partial) if buffer.len() > MAX_RESPONSE_HEAD => {
                return Err(invalid("the response head is too large"));
            }
            Ok(httparse::Status::Partial) => {}
            Err(error) => return Err(invalid(format!("malformed response head: {error}"))),
        }
        match recv.recv(&mut scratch, deadline) {
            Ok(0) if buffer.is_empty() => return Ok(None),
            Ok(0) => return Err(hung_up("the server closed inside the response head")),
            Ok(read) => buffer.extend_from_slice(&scratch[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

fn read_response(recv: &mut RecvHalf, deadline: Instant) -> io::Result<Option<HttpResponse>> {
    let Some((response, rest)) = read_response_head(recv, deadline)? else {
        return Ok(None);
    };
    recv.unread(rest);
    read_response_body(response, recv, deadline).map(Some)
}

fn read_response_body(
    mut response: HttpResponse,
    recv: &mut RecvHalf,
    deadline: Instant,
) -> io::Result<HttpResponse> {
    let length = response
        .header("content-length")
        .and_then(|raw| raw.trim().parse::<usize>().ok());
    let mut scratch = vec![0u8; 64 * 1024];
    loop {
        if length.is_some_and(|length| response.body.len() >= length) {
            break;
        }
        if response.body.len() > MAX_RESPONSE_BODY {
            return Err(invalid("the response body is too large"));
        }
        match recv.recv(&mut scratch, deadline) {
            Ok(0) => break,
            Ok(read) => response.body.extend_from_slice(&scratch[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    if let Some(length) = length {
        response.body.truncate(length);
    }
    Ok(response)
}

pub fn exchange(
    endpoint: impl Into<Endpoint>,
    request: &[u8],
    timeout: Duration,
) -> io::Result<Option<HttpResponse>> {
    let duplex = endpoint.into().connect(timeout)?;
    let (mut recv, mut send) = duplex.split();
    send.send_all(request, timeout)?;
    read_response(&mut recv, Instant::now() + timeout)
}

pub fn post_json(
    endpoint: impl Into<Endpoint>,
    path: &str,
    body: &[u8],
    timeout: Duration,
) -> io::Result<HttpResponse> {
    let endpoint = endpoint.into();
    let authority = endpoint.authority();
    let mut request = format!(
        "POST {path} HTTP/1.1\r\nHost: {authority}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    request.extend_from_slice(body);
    exchange(endpoint, &request, timeout)?
        .ok_or_else(|| invalid("the server closed the connection without an answer"))
}

pub fn get(
    endpoint: impl Into<Endpoint>,
    path: &str,
    timeout: Duration,
) -> io::Result<HttpResponse> {
    let endpoint = endpoint.into();
    let authority = endpoint.authority();
    let request = format!("GET {path} HTTP/1.1\r\nHost: {authority}\r\n\r\n");
    exchange(endpoint, request.as_bytes(), timeout)?
        .ok_or_else(|| invalid("the server closed the connection without an answer"))
}

pub fn call_once(
    endpoint: impl Into<Endpoint>,
    body: &Value,
    timeout: Duration,
) -> io::Result<HttpResponse> {
    post_json(endpoint, CALL_PATH, body.to_string().as_bytes(), timeout)
}

pub fn device_is_unpaired(endpoint: impl Into<Endpoint>, timeout: Duration) -> bool {
    get(endpoint, "/api/help", timeout).is_ok_and(|answer| answer.refuses_an_unpaired_device())
}

pub struct Tunnel {
    recv: Mutex<RecvHalf>,
    send: Mutex<SendHalf>,
    peer: Peer,
}

pub enum Tunnelled {
    Open(Tunnel),
    Refused(HttpResponse),
}

pub fn tunnel(
    endpoint: impl Into<Endpoint>,
    path: &str,
    timeout: Duration,
) -> io::Result<Tunnelled> {
    let endpoint = endpoint.into();
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {}\r\nUpgrade: {BYTES_PROTOCOL}\r\nConnection: Upgrade\r\n\r\n",
        endpoint.authority()
    );
    let duplex = endpoint.connect(timeout)?;
    let peer = duplex.peer();
    let (mut recv, mut send) = duplex.split();
    send.send_all(request.as_bytes(), timeout)?;
    let deadline = Instant::now() + timeout;
    let Some((head, rest)) = read_response_head(&mut recv, deadline)? else {
        return Err(hung_up(
            "the server closed the connection during the upgrade",
        ));
    };
    recv.unread(rest);
    if head.status != 101 {
        return Ok(Tunnelled::Refused(read_response_body(
            head, &mut recv, deadline,
        )?));
    }
    Ok(Tunnelled::Open(Tunnel {
        recv: recv.into(),
        send: send.into(),
        peer,
    }))
}

impl RemoteStream for Tunnel {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.recv
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recv(buffer, Instant::now() + timeout)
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
        self.send
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send_while(payload, timeout, waits_longer)
    }

    fn break_off(&self) {
        self.peer.break_off();
    }
}

pub struct Socket {
    reader: MessageReader,
    writer: MessageWriter,
    peer: Peer,
    track_requests: bool,
    pending: HashMap<String, Option<Value>>,
}

pub enum Upgraded {
    Open(Socket),
    Refused(HttpResponse),
}

fn websocket_key() -> String {
    let mut nonce = [0u8; 16];
    if getrandom::fill(&mut nonce).is_err() {
        nonce.copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(nonce)
}

pub fn upgrade(
    endpoint: impl Into<Endpoint>,
    path: &str,
    subprotocol: &str,
    timeout: Duration,
) -> io::Result<Upgraded> {
    upgrade_offering(endpoint.into(), path, subprotocol, false, timeout)
}

fn upgrade_offering(
    endpoint: Endpoint,
    path: &str,
    subprotocol: &str,
    compression: bool,
    timeout: Duration,
) -> io::Result<Upgraded> {
    let offer = if compression {
        format!("Sec-WebSocket-Extensions: {}\r\n", deflate::EXTENSION)
    } else {
        String::new()
    };
    let authority = endpoint.authority();
    let duplex = endpoint.connect(timeout)?;
    let peer = duplex.peer();
    let (mut recv, mut send): (RecvHalf, SendHalf) = duplex.split();
    let key = websocket_key();
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {authority}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: {subprotocol}\r\n{offer}\r\n"
    );
    send.send_all(request.as_bytes(), timeout)?;
    let deadline = Instant::now() + timeout;
    let Some((head, rest)) = read_response_head(&mut recv, deadline)? else {
        return Err(hung_up(
            "the server closed the connection during the upgrade",
        ));
    };
    if head.status != 101 {
        recv.unread(rest);
        let mut response = head;
        let mut scratch = vec![0u8; 16 * 1024];
        while let Ok(read) = recv.recv(&mut scratch, deadline) {
            if read == 0 {
                break;
            }
            response.body.extend_from_slice(&scratch[..read]);
        }
        if let Some(length) = response
            .header("content-length")
            .and_then(|raw| raw.trim().parse::<usize>().ok())
        {
            response.body.truncate(length);
        }
        return Ok(Upgraded::Refused(response));
    }
    let expected = tungstenite::handshake::derive_accept_key(key.as_bytes());
    if head.header("sec-websocket-accept").map(str::trim) != Some(expected.as_str()) {
        return Err(invalid(
            "the server's Sec-WebSocket-Accept does not match the key",
        ));
    }
    let answers = head
        .headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("sec-websocket-extensions"))
        .flat_map(|(_, value)| value.split(','))
        .map(str::trim);
    let compressed = deflate::granted(answers).map_err(invalid)?;
    if compressed && !compression {
        return Err(invalid(
            "the server compresses though the client did not offer it",
        ));
    }
    recv.unread(rest);
    let mut reader = MessageReader::new(FrameReader::new(recv, false));
    let mut writer = MessageWriter::new(FrameWriter::new(send, true));
    if compressed {
        reader.read_compressed();
        writer.write_compressed();
    }
    Ok(Upgraded::Open(Socket {
        track_requests: false,
        pending: HashMap::new(),
        reader,
        writer,
        peer,
    }))
}

#[derive(Debug)]
pub enum Received {
    Json(Value),
    Closed(Option<(u16, String)>),
    Dropped,
    Idle,
}

impl Socket {
    pub fn peer(&self) -> &Peer {
        &self.peer
    }

    pub fn writer(&mut self) -> &mut MessageWriter {
        &mut self.writer
    }

    pub fn reader(&mut self) -> &mut MessageReader {
        &mut self.reader
    }

    pub fn send_json(&mut self, value: &Value, timeout: Duration) -> io::Result<()> {
        if self.track_requests
            && value["type"] == "request"
            && let Some(id) = value["id"].as_str()
        {
            if self.pending.get(id).is_some_and(Option::is_some) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "response not yet consumed",
                ));
            }
            if self.pending.len() >= MAX_PENDING_REQUESTS && !self.pending.contains_key(id) {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "too many pending requests",
                ));
            }
            self.writer.text(&value.to_string(), timeout)?;
            self.pending.entry(id.to_owned()).or_default();
            return Ok(());
        }
        self.writer.text(&value.to_string(), timeout)
    }

    pub fn read_message(&mut self, max: usize, timeout: Duration) -> Result<MessageRead, WsError> {
        self.reader.read(max, Instant::now() + timeout)
    }

    pub fn receive(&mut self, timeout: Duration, answer_pings: bool) -> Received {
        let message = self.read_incoming(timeout, answer_pings);
        if self.track_requests
            && let Received::Json(value) = &message
            && value["type"] == "response"
            && let Some(id) = value["id"].as_str()
            && matches!(self.pending.get(id), Some(None))
        {
            self.pending.remove(id);
        }
        message
    }

    fn read_incoming(&mut self, timeout: Duration, answer_pings: bool) -> Received {
        let deadline = Instant::now() + timeout;
        loop {
            match self.reader.read(usize::MAX / 2, deadline) {
                Ok(MessageRead::Message(Message::Text(text))) => {
                    return match serde_json::from_str(&text) {
                        Ok(value) => Received::Json(value),
                        Err(_) => Received::Json(Value::String(text)),
                    };
                }
                Ok(MessageRead::Message(Message::Ping(payload))) => {
                    if answer_pings {
                        let _ = self.writer.pong(&payload, timeout);
                    }
                }
                Ok(MessageRead::Message(Message::Close(reason))) => {
                    let _ = self.writer.close(1000, "", timeout);
                    return Received::Closed(reason);
                }
                Ok(MessageRead::Message(_)) => {}
                Ok(MessageRead::Idle) if Instant::now() >= deadline => return Received::Idle,
                Ok(MessageRead::Idle) => {}
                Ok(MessageRead::Eof) | Err(_) => return Received::Dropped,
            }
        }
    }

    pub fn drop_without_close(self) {
        self.peer.break_off();
    }

    pub fn into_parts(self) -> (MessageReader, MessageWriter, Peer) {
        (self.reader, self.writer, self.peer)
    }
}

const MAX_PENDING_REQUESTS: usize = 64;

pub struct Control {
    socket: Socket,
    pub welcome: Value,
    events: VecDeque<Value>,
    timeout: Duration,
}

pub enum Opened {
    Welcome(Box<Control>),
    Closed(Option<(u16, String)>),
    Refused(HttpResponse),
    Dropped,
}

pub fn hello(revision: u32, min_revision: u32, token: Option<&str>) -> Value {
    let mut hello = json!({
        "type": "hello",
        "api_revision": revision,
        "api_min_revision": min_revision,
        "client": {
            "kind": "cli",
            "platform": std::env::consts::OS,
            "name": "paneflow-wire-test",
            "version": env!("CARGO_PKG_VERSION"),
        },
    });
    if let Some(token) = token {
        hello["reconnect_token"] = Value::from(token);
    }
    hello
}

impl Control {
    pub fn open(
        endpoint: impl Into<Endpoint>,
        hello: &Value,
        timeout: Duration,
    ) -> io::Result<Opened> {
        let endpoint = endpoint.into();
        let compression = endpoint.local_path().is_none();
        Self::open_offering(endpoint, hello, compression, timeout)
    }

    pub fn open_offering(
        endpoint: impl Into<Endpoint>,
        hello: &Value,
        compression: bool,
        timeout: Duration,
    ) -> io::Result<Opened> {
        let upgraded = upgrade_offering(
            endpoint.into(),
            CONTROL_PATH,
            CONTROL_SUBPROTOCOL,
            compression,
            timeout,
        )?;
        let socket = match upgraded {
            Upgraded::Open(socket) => socket,
            Upgraded::Refused(response) => return Ok(Opened::Refused(response)),
        };
        Self::greet(socket, hello, timeout)
    }

    pub fn greet(mut socket: Socket, hello: &Value, timeout: Duration) -> io::Result<Opened> {
        socket.send_json(hello, timeout)?;
        Ok(match socket.receive(timeout, true) {
            Received::Json(welcome) if welcome["type"] == "welcome" => {
                socket.track_requests = true;
                Opened::Welcome(Box::new(Self {
                    socket,
                    welcome,
                    events: VecDeque::new(),
                    timeout,
                }))
            }
            Received::Json(other) => {
                return Err(invalid(format!("expected a welcome, got {other}")));
            }
            Received::Closed(reason) => Opened::Closed(reason),
            Received::Dropped => Opened::Dropped,
            Received::Idle => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the server did not answer the hello in time",
                ));
            }
        })
    }

    pub fn client_id(&self) -> &str {
        self.welcome["client"]["id"].as_str().unwrap_or_default()
    }

    pub fn reconnect_token(&self) -> &str {
        self.welcome["client"]["reconnect_token"]
            .as_str()
            .unwrap_or_default()
    }

    pub fn socket(&mut self) -> &mut Socket {
        &mut self.socket
    }

    pub fn into_socket(mut self) -> Socket {
        self.socket.track_requests = false;
        self.socket.pending.clear();
        self.socket
    }

    pub fn send_request(&mut self, method: &str, payload: Value) -> io::Result<String> {
        let id = loop {
            let id = format!("r{}", uuid::Uuid::new_v4().simple());
            if !self.socket.pending.contains_key(&id) {
                break id;
            }
        };
        self.send_request_with_id(&id, method, payload)?;
        Ok(id)
    }

    pub fn send_request_with_id(
        &mut self,
        id: &str,
        method: &str,
        payload: Value,
    ) -> io::Result<()> {
        self.socket.send_json(
            &json!({"type": "request", "id": id, "method": method, "payload": payload}),
            self.timeout,
        )
    }

    pub fn next_message(&mut self) -> Received {
        self.socket.receive(self.timeout, true)
    }

    pub fn response(&mut self, id: &str) -> io::Result<Value> {
        let Some(slot) = self.socket.pending.get_mut(id) else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no pending request",
            ));
        };
        let response = match slot.take() {
            Some(response) => response,
            None => self.wait_for(Some(id))?,
        };
        self.socket.pending.remove(id);
        Ok(response)
    }

    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    pub fn call(&mut self, method: &str, payload: Value) -> io::Result<Value> {
        let id = self.send_request(method, payload)?;
        let result = self.wait_for(Some(&id));
        self.socket.pending.remove(&id);
        result
    }

    pub fn event(&mut self) -> io::Result<Value> {
        if let Some(event) = self.events.pop_front() {
            return Ok(event);
        }
        self.wait_for(None)
    }

    fn wait_for(&mut self, response_id: Option<&str>) -> io::Result<Value> {
        loop {
            match self.socket.read_incoming(self.timeout, true) {
                Received::Json(message) if message["type"] == "response" => {
                    let Some(id) = message["id"].as_str() else {
                        continue;
                    };
                    if response_id == Some(id) {
                        return Ok(message);
                    }
                    if let Some(slot) = self.socket.pending.get_mut(id) {
                        slot.get_or_insert(message);
                    }
                }
                Received::Json(message) if message["type"] == "event" => {
                    if response_id.is_none() {
                        return Ok(message);
                    }
                    self.events.push_back(message);
                }
                Received::Json(_) => {}
                Received::Closed(reason) => {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        format!("the server closed the connection: {reason:?}"),
                    ));
                }
                Received::Dropped => {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "the server dropped the connection",
                    ));
                }
                Received::Idle => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        match response_id {
                            Some(id) => format!("no response to {id}"),
                            None => "no event arrived".to_owned(),
                        },
                    ));
                }
            }
        }
    }

    pub fn close(mut self) -> Received {
        let _ = self.socket.writer.close(1000, "", self.timeout);
        loop {
            match self.socket.receive(self.timeout, false) {
                Received::Json(_) => {}
                other => return other,
            }
        }
    }
}

pub fn is_timeout_error(error: &io::Error) -> bool {
    is_timeout(error)
}
