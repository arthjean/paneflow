use std::collections::VecDeque;
use std::io;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{Value, json};

use crate::Endpoint;
use crate::control::{CALL_PATH, CONTROL_PATH, CONTROL_SUBPROTOCOL};
use crate::transport::{Peer, RecvHalf, SendHalf, is_timeout};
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
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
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
            Ok(0) => return Err(invalid("the server closed inside the response head")),
            Ok(read) => buffer.extend_from_slice(&scratch[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

fn read_response(recv: &mut RecvHalf, deadline: Instant) -> io::Result<Option<HttpResponse>> {
    let Some((mut response, rest)) = read_response_head(recv, deadline)? else {
        return Ok(None);
    };
    recv.unread(rest);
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
    Ok(Some(response))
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

pub struct Socket {
    reader: MessageReader,
    writer: MessageWriter,
    peer: Peer,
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
    let endpoint = endpoint.into();
    let authority = endpoint.authority();
    let duplex = endpoint.connect(timeout)?;
    let peer = duplex.peer();
    let (mut recv, mut send): (RecvHalf, SendHalf) = duplex.split();
    let key = websocket_key();
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {authority}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: {subprotocol}\r\n\r\n"
    );
    send.send_all(request.as_bytes(), timeout)?;
    let deadline = Instant::now() + timeout;
    let Some((head, rest)) = read_response_head(&mut recv, deadline)? else {
        return Err(invalid(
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
    recv.unread(rest);
    Ok(Upgraded::Open(Socket {
        reader: MessageReader::new(FrameReader::new(recv, false)),
        writer: MessageWriter::new(FrameWriter::new(send, true)),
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
        self.writer.text(&value.to_string(), timeout)
    }

    pub fn read_message(&mut self, max: usize, timeout: Duration) -> Result<MessageRead, WsError> {
        self.reader.read(max, Instant::now() + timeout)
    }

    pub fn receive(&mut self, timeout: Duration, answer_pings: bool) -> Received {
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

pub struct Control {
    socket: Socket,
    pub welcome: Value,
    events: VecDeque<Value>,
    next_id: u64,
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
        let socket = match upgrade(endpoint, CONTROL_PATH, CONTROL_SUBPROTOCOL, timeout)? {
            Upgraded::Open(socket) => socket,
            Upgraded::Refused(response) => return Ok(Opened::Refused(response)),
        };
        Self::greet(socket, hello, timeout)
    }

    pub fn greet(mut socket: Socket, hello: &Value, timeout: Duration) -> io::Result<Opened> {
        socket.send_json(hello, timeout)?;
        Ok(match socket.receive(timeout, true) {
            Received::Json(welcome) if welcome["type"] == "welcome" => {
                Opened::Welcome(Box::new(Self {
                    socket,
                    welcome,
                    events: VecDeque::new(),
                    next_id: 1,
                    timeout,
                }))
            }
            Received::Json(other) => {
                return Err(invalid(format!("expected a welcome, got {other}")));
            }
            Received::Closed(reason) => Opened::Closed(reason),
            Received::Dropped | Received::Idle => Opened::Dropped,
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

    pub fn into_socket(self) -> Socket {
        self.socket
    }

    pub fn send_request(&mut self, method: &str, payload: Value) -> io::Result<String> {
        let id = format!("r{}", self.next_id);
        self.next_id += 1;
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
        loop {
            match self.next_message() {
                Received::Json(message) if message["type"] == "response" && message["id"] == id => {
                    return Ok(message);
                }
                Received::Json(message) if message["type"] == "event" => {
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
                        format!("no response to {id}"),
                    ));
                }
            }
        }
    }

    pub fn call(&mut self, method: &str, payload: Value) -> io::Result<Value> {
        let id = self.send_request(method, payload)?;
        self.response(&id)
    }

    pub fn event(&mut self) -> io::Result<Value> {
        if let Some(event) = self.events.pop_front() {
            return Ok(event);
        }
        loop {
            match self.next_message() {
                Received::Json(message) if message["type"] == "event" => return Ok(message),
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
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "no event arrived"));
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
