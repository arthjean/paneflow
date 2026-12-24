use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use paneflow_api::authorize::REASON_DEVICE_NOT_PAIRED;
use serde_json::{Value, json};

use crate::control::{CALL_PATH, CONTROL_PATH, CONTROL_SUBPROTOCOL, Hub};
use crate::deflate;
use crate::error::{ApiError, ErrorCode};
use crate::memory::Body;
use crate::transport::{Duplex, Peer, RecvHalf, RemoteStream, SendHalf, SignsOfLife, is_timeout};
use crate::ws::{FrameReader, FrameWriter, MessageReader, MessageWriter};

const MAX_HEADERS: usize = 64;
const WEBSOCKET_VERSION: &str = "13";
const TUNNEL_CHUNK: usize = 64 * 1024;
const TUNNEL_READ_SLICE: Duration = Duration::from_secs(60);
const TUNNEL_WATCH: Duration = Duration::from_millis(500);
pub const BYTES_PROTOCOL: &str = "paneflow.bytes.v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrontDoorLimits {
    pub head_bytes: usize,
    pub head_deadline: Duration,
    pub body_bytes: usize,
    pub body_deadline: Duration,
    pub write_deadline: Duration,
    pub linger: Duration,
    pub linger_bytes: usize,
}

impl Default for FrontDoorLimits {
    fn default() -> Self {
        Self {
            head_bytes: 8 * 1024,
            head_deadline: Duration::from_secs(5),
            body_bytes: 1024 * 1024,
            body_deadline: Duration::from_secs(5),
            write_deadline: Duration::from_secs(60),
            linger: Duration::from_secs(2),
            linger_bytes: 4 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    pub headers: Vec<(String, String)>,
}

impl Head {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn tokens(&self, name: &str) -> Vec<String> {
        self.headers
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case(name))
            .flat_map(|(_, value)| value.split(','))
            .map(|token| token.trim().to_string())
            .filter(|token| !token.is_empty())
            .collect()
    }

    fn has_token(&self, name: &str, wanted: &str) -> bool {
        self.tokens(name)
            .iter()
            .any(|token| token.eq_ignore_ascii_case(wanted))
    }

    pub fn is_websocket_upgrade(&self) -> bool {
        self.has_token("upgrade", "websocket")
    }
}

pub enum HeadRead {
    Head(Head),
    TooLarge,
    Malformed(String),
    NotHttp,
    Closed,
}

fn opens_a_request_line(buffer: &[u8]) -> Option<bool> {
    buffer
        .iter()
        .find(|byte| !matches!(byte, b'\r' | b'\n'))
        .map(u8::is_ascii_uppercase)
}

pub fn refused_by_listener() -> ApiError {
    ApiError::new(ErrorCode::Refused, "request refused by listener")
}

pub fn refused_unpaired_device() -> ApiError {
    ApiError::new(
        ErrorCode::Refused,
        "this device is not paired with the server",
    )
    .with_data(Some(json!({"reason": REASON_DEVICE_NOT_PAIRED})))
}

pub fn not_http_refusal() -> ApiError {
    ApiError::new(
        ErrorCode::BadRequest,
        format!(
            "this Paneflow server no longer serves line-delimited JSON-RPC and ran nothing: speak HTTP, upgrading GET {CONTROL_PATH} to the WebSocket subprotocol {CONTROL_SUBPROTOCOL}, or POST {CALL_PATH}"
        ),
    )
}

fn parse_head(buffer: &[u8]) -> Result<Option<(Head, usize)>, String> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut request = httparse::Request::new(&mut headers);
    match request.parse(buffer) {
        Ok(httparse::Status::Partial) => Ok(None),
        Ok(httparse::Status::Complete(length)) => {
            let target = request.path.unwrap_or("/");
            let (path, query) = match target.split_once('?') {
                Some((path, query)) => (path.to_string(), Some(query.to_string())),
                None => (target.to_string(), None),
            };
            let headers = request
                .headers
                .iter()
                .map(|header| {
                    (
                        header.name.to_string(),
                        String::from_utf8_lossy(header.value).into_owned(),
                    )
                })
                .collect();
            Ok(Some((
                Head {
                    method: request.method.unwrap_or_default().to_string(),
                    path,
                    query,
                    headers,
                },
                length,
            )))
        }
        Err(error) => Err(error.to_string()),
    }
}

pub fn read_head(recv: &mut RecvHalf, limit: usize, deadline: Instant) -> io::Result<HeadRead> {
    let mut buffer = Vec::new();
    let mut scratch = vec![0u8; limit.saturating_add(1).min(16 * 1024)];
    loop {
        if opens_a_request_line(&buffer) == Some(false) {
            return Ok(HeadRead::NotHttp);
        }
        match parse_head(&buffer) {
            Ok(Some((head, length))) => {
                if length > limit {
                    return Ok(HeadRead::TooLarge);
                }
                recv.unread(buffer.split_off(length));
                return Ok(HeadRead::Head(head));
            }
            Ok(None) if buffer.len() > limit => return Ok(HeadRead::TooLarge),
            Ok(None) => {}
            Err(_) if buffer.len() > limit => return Ok(HeadRead::TooLarge),
            Err(reason) => return Ok(HeadRead::Malformed(reason)),
        }
        match recv.recv(&mut scratch, deadline) {
            Ok(0) => return Ok(HeadRead::Closed),
            Ok(read) => buffer.extend_from_slice(&scratch[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if is_timeout(&error) => return Ok(HeadRead::Closed),
            Err(error) => return Err(error),
        }
    }
}

pub fn read_body(
    recv: &mut RecvHalf,
    length: usize,
    deadline: Instant,
) -> io::Result<Option<Vec<u8>>> {
    let mut body = Vec::with_capacity(length);
    let mut scratch = vec![0u8; length.clamp(1, 64 * 1024)];
    while body.len() < length {
        let wanted = (length - body.len()).min(scratch.len());
        match recv.recv(&mut scratch[..wanted], deadline) {
            Ok(0) => return Ok(None),
            Ok(read) => body.extend_from_slice(&scratch[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if is_timeout(&error) => return Ok(None),
            Err(error) => return Err(error),
        }
    }
    Ok(Some(body))
}

pub fn reason_phrase(status: u16) -> &'static str {
    match status {
        101 => "Switching Protocols",
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Content Too Large",
        426 => "Upgrade Required",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Status",
    }
}

pub fn write_response(
    send: &mut SendHalf,
    status: u16,
    headers: &[(&str, &str)],
    body: &[u8],
    timeout: Duration,
) -> io::Result<()> {
    let mut response = format!("HTTP/1.1 {status} {}\r\n", reason_phrase(status));
    for (name, value) in headers {
        response.push_str(name);
        response.push_str(": ");
        response.push_str(value);
        response.push_str("\r\n");
    }
    if status != 101 {
        response.push_str(&format!(
            "Content-Length: {}\r\nConnection: close\r\n",
            body.len()
        ));
    }
    response.push_str("\r\n");
    let mut bytes = response.into_bytes();
    bytes.extend_from_slice(body);
    send.send_all(&bytes, timeout)
}

pub fn write_json(
    send: &mut SendHalf,
    status: u16,
    body: &Value,
    timeout: Duration,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(body).unwrap_or_default();
    write_response(
        send,
        status,
        &[("Content-Type", "application/json")],
        &bytes,
        timeout,
    )
}

pub fn error_body(error: &ApiError) -> Value {
    json!({"error": error.to_value()})
}

pub struct Upgrade {
    pub head: Head,
    pub subprotocol: String,
    pub reader: MessageReader,
    pub writer: MessageWriter,
    pub peer: Peer,
}

pub struct Post {
    pub head: Head,
    pub body: Vec<u8>,
    pub peer: Peer,
    pub(crate) recv: RecvHalf,
    pub(crate) room: Option<Body>,
}

pub struct Reply {
    pub status: u16,
    pub body: Value,
}

pub fn well_formed_subprotocol(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 128
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

pub struct Page {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

pub type UpgradeHandler = Arc<dyn Fn(Upgrade) + Send + Sync>;
pub type PostHandler = Arc<dyn Fn(Post) -> Reply + Send + Sync>;
pub type GetHandler = Arc<dyn Fn(&Head, &Peer) -> Page + Send + Sync>;
pub type TunnelHandler =
    Arc<dyn Fn(&Head, &Peer) -> Result<Box<dyn RemoteStream>, ApiError> + Send + Sync>;

#[derive(Clone)]
enum Handler {
    WebSocket {
        subprotocol: Option<&'static str>,
        compresses: bool,
        serve: UpgradeHandler,
    },
    Post(PostHandler),
    Get(GetHandler),
    Tunnel(TunnelHandler),
}

#[derive(Clone)]
struct Route {
    path: &'static str,
    handler: Handler,
}

#[derive(Clone, Default)]
pub struct FrontDoor {
    routes: Vec<Route>,
    limits: FrontDoorLimits,
    hub: Option<Arc<Hub>>,
}

impl FrontDoor {
    pub fn new(limits: FrontDoorLimits) -> Self {
        Self {
            routes: Vec::new(),
            limits,
            hub: None,
        }
    }

    pub(crate) fn counting_bodies(self, hub: Arc<Hub>) -> Self {
        Self {
            hub: Some(hub),
            ..self
        }
    }

    pub fn limits(&self) -> FrontDoorLimits {
        self.limits
    }

    pub fn websocket(
        self,
        path: &'static str,
        subprotocol: &'static str,
        serve: UpgradeHandler,
    ) -> Self {
        self.route_websocket(path, Some(subprotocol), false, serve)
    }

    pub fn compressed_websocket(
        self,
        path: &'static str,
        subprotocol: &'static str,
        serve: UpgradeHandler,
    ) -> Self {
        self.route_websocket(path, Some(subprotocol), true, serve)
    }

    pub fn websocket_any_subprotocol(self, path: &'static str, serve: UpgradeHandler) -> Self {
        self.route_websocket(path, None, false, serve)
    }

    fn route_websocket(
        mut self,
        path: &'static str,
        subprotocol: Option<&'static str>,
        compresses: bool,
        serve: UpgradeHandler,
    ) -> Self {
        self.routes.push(Route {
            path,
            handler: Handler::WebSocket {
                subprotocol,
                compresses,
                serve,
            },
        });
        self
    }

    pub fn post(mut self, path: &'static str, serve: PostHandler) -> Self {
        self.routes.push(Route {
            path,
            handler: Handler::Post(serve),
        });
        self
    }

    pub fn get(mut self, path: &'static str, serve: GetHandler) -> Self {
        self.routes.push(Route {
            path,
            handler: Handler::Get(serve),
        });
        self
    }

    pub fn tunnel(mut self, path: &'static str, open: TunnelHandler) -> Self {
        self.routes.push(Route {
            path,
            handler: Handler::Tunnel(open),
        });
        self
    }

    fn linger(&self, recv: &mut RecvHalf) {
        recv.discard(
            Instant::now() + self.limits.linger,
            self.limits.linger_bytes,
        );
    }

    pub fn serve(&self, duplex: Duplex) {
        self.serve_if(duplex, |_| true);
    }

    pub fn serve_if(&self, duplex: Duplex, admit: impl FnOnce(&Head) -> bool) {
        self.serve_unless(duplex, |head| (!admit(head)).then(refused_by_listener));
    }

    pub fn serve_unless(&self, duplex: Duplex, refuse: impl FnOnce(&Head) -> Option<ApiError>) {
        let peer = duplex.peer();
        let (mut recv, mut send) = duplex.split();
        let write_deadline = self.limits.write_deadline;
        let head_deadline = Instant::now() + self.limits.head_deadline;
        let head = match read_head(&mut recv, self.limits.head_bytes, head_deadline) {
            Ok(HeadRead::Head(head)) => head,
            Ok(HeadRead::TooLarge) => {
                let error = ApiError::new(
                    ErrorCode::TooLarge,
                    format!(
                        "the request head passes the {} byte limit",
                        self.limits.head_bytes
                    ),
                )
                .with_status(431);
                let _ = write_json(&mut send, 431, &error_body(&error), write_deadline);
                self.linger(&mut recv);
                return;
            }
            Ok(HeadRead::Malformed(reason)) => {
                let error = ApiError::new(
                    ErrorCode::BadRequest,
                    format!("malformed request head: {reason}"),
                );
                let _ = write_json(&mut send, 400, &error_body(&error), write_deadline);
                self.linger(&mut recv);
                return;
            }
            Ok(HeadRead::NotHttp) => {
                let _ = write_json(
                    &mut send,
                    400,
                    &error_body(&not_http_refusal()),
                    write_deadline,
                );
                self.linger(&mut recv);
                return;
            }
            Ok(HeadRead::Closed) | Err(_) => return,
        };
        if let Some(error) = refuse(&head) {
            let _ = write_json(&mut send, error.status, &error_body(&error), write_deadline);
            self.linger(&mut recv);
            return;
        }
        let matching: Vec<&Route> = self
            .routes
            .iter()
            .filter(|route| route.path == head.path)
            .collect();
        if matching.is_empty() {
            let error = ApiError::new(ErrorCode::NotFound, format!("no handler for {}", head.path));
            let _ = write_json(&mut send, 404, &error_body(&error), write_deadline);
            self.linger(&mut recv);
            return;
        }
        let upgrade = head.is_websocket_upgrade();
        let handler = matching
            .iter()
            .find_map(|route| match (&route.handler, upgrade) {
                (Handler::WebSocket { .. }, true) if head.method == "GET" => Some(&route.handler),
                (Handler::Post(_), false) if head.method == "POST" => Some(&route.handler),
                (Handler::Get(_), false) if head.method == "GET" => Some(&route.handler),
                (Handler::Tunnel(_), _) if head.method == "GET" => Some(&route.handler),
                _ => None,
            });
        match handler {
            Some(Handler::WebSocket {
                subprotocol,
                compresses,
                serve,
            }) => {
                self.upgrade(head, (recv, send, peer), *subprotocol, *compresses, serve);
            }
            Some(Handler::Post(serve)) => self.serve_post(head, recv, send, peer, serve),
            Some(Handler::Tunnel(open)) => self.serve_tunnel(&head, recv, send, &peer, open),
            Some(Handler::Get(serve)) => {
                let page = serve(&head, &peer);
                let _ = write_response(
                    &mut send,
                    page.status,
                    &[("Content-Type", page.content_type)],
                    &page.body,
                    write_deadline,
                );
                self.linger(&mut recv);
            }
            None => {
                let expects_upgrade = matching
                    .iter()
                    .any(|route| matches!(route.handler, Handler::WebSocket { .. }));
                let (status, message) = if expects_upgrade && !upgrade {
                    (426, format!("{} expects a WebSocket upgrade", head.path))
                } else {
                    (
                        405,
                        format!("{} does not accept {}", head.path, head.method),
                    )
                };
                let error = ApiError::new(ErrorCode::BadRequest, message).with_status(status);
                let _ = write_json(&mut send, status, &error_body(&error), write_deadline);
                self.linger(&mut recv);
            }
        }
    }

    fn upgrade(
        &self,
        head: Head,
        (mut recv, mut send, peer): (RecvHalf, SendHalf, Peer),
        subprotocol: Option<&'static str>,
        compresses: bool,
        serve: &UpgradeHandler,
    ) {
        let write_deadline = self.limits.write_deadline;
        let refuse = |send: &mut SendHalf, message: String| {
            let error = ApiError::new(ErrorCode::BadRequest, message);
            let _ = write_json(send, 400, &error_body(&error), write_deadline);
        };
        let Some(key) = head.header("sec-websocket-key").map(str::trim) else {
            refuse(&mut send, "the upgrade carries no Sec-WebSocket-Key".into());
            self.linger(&mut recv);
            return;
        };
        if head.header("sec-websocket-version").map(str::trim) != Some(WEBSOCKET_VERSION) {
            refuse(&mut send, "only WebSocket version 13 is spoken".into());
            self.linger(&mut recv);
            return;
        }
        if !head.has_token("connection", "upgrade") {
            refuse(
                &mut send,
                "the upgrade's Connection header names no upgrade".into(),
            );
            self.linger(&mut recv);
            return;
        }
        let chosen = match subprotocol {
            Some(wanted) if head.has_token("sec-websocket-protocol", wanted) => {
                Some(wanted.to_string())
            }
            Some(_) => None,
            None => head
                .tokens("sec-websocket-protocol")
                .into_iter()
                .find(|token| well_formed_subprotocol(token)),
        };
        let Some(chosen) = chosen else {
            let message = match subprotocol {
                Some(wanted) => format!("{} speaks only the subprotocol {wanted}", head.path),
                None => format!("{} needs a well-formed subprotocol", head.path),
            };
            refuse(&mut send, message);
            self.linger(&mut recv);
            return;
        };
        let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
        let offers = head.tokens("sec-websocket-extensions");
        let compressed = compresses && deflate::serves_an_offer(offers.iter().map(String::as_str));
        let mut headers = vec![
            ("Upgrade", "websocket"),
            ("Connection", "Upgrade"),
            ("Sec-WebSocket-Accept", accept.as_str()),
            ("Sec-WebSocket-Protocol", chosen.as_str()),
        ];
        if compressed {
            headers.push(("Sec-WebSocket-Extensions", deflate::EXTENSION));
        }
        let switched = write_response(&mut send, 101, &headers, &[], write_deadline);
        if switched.is_err() {
            return;
        }
        let mut reader = MessageReader::new(FrameReader::new(recv, true));
        let mut writer = MessageWriter::new(FrameWriter::new(send, false));
        if compressed {
            reader.read_compressed();
            writer.write_compressed();
        }
        serve(Upgrade {
            head,
            subprotocol: chosen,
            reader,
            writer,
            peer,
        });
    }

    fn serve_tunnel(
        &self,
        head: &Head,
        mut recv: RecvHalf,
        mut send: SendHalf,
        peer: &Peer,
        open: &TunnelHandler,
    ) {
        let asks =
            head.has_token("connection", "upgrade") && head.has_token("upgrade", BYTES_PROTOCOL);
        let opened = if asks {
            open(head, peer)
        } else {
            Err(ApiError::new(
                ErrorCode::BadRequest,
                format!("{} expects an upgrade to {BYTES_PROTOCOL}", head.path),
            ))
        };
        let write_deadline = self.limits.write_deadline;
        let remote = match opened {
            Ok(remote) => remote,
            Err(error) => {
                let _ = write_json(&mut send, error.status, &error_body(&error), write_deadline);
                self.linger(&mut recv);
                return;
            }
        };
        let headers = [("Upgrade", BYTES_PROTOCOL), ("Connection", "Upgrade")];
        if write_response(&mut send, 101, &headers, &[], write_deadline).is_err() {
            remote.break_off();
            return;
        }
        let (far, near) = (SignsOfLife::default(), SignsOfLife::default());
        std::thread::scope(|threads| {
            let arriving = threads.spawn(|| {
                let mut chunk = vec![0u8; TUNNEL_CHUNK];
                loop {
                    match remote.recv(&mut chunk, TUNNEL_READ_SLICE) {
                        Err(error) if is_timeout(&error) && !peer.is_broken() => {}
                        Ok(count) if count > 0 => {
                            far.heard();
                            let waits_longer = near.extend_by(write_deadline);
                            if send
                                .send_while(&chunk[..count], write_deadline, &waits_longer)
                                .is_err()
                            {
                                break;
                            }
                        }
                        Ok(_) | Err(_) => break,
                    }
                }
            });
            let mut chunk = vec![0u8; TUNNEL_CHUNK];
            let mut leaving = None;
            loop {
                let now = Instant::now();
                if arriving.is_finished() {
                    leaving.get_or_insert(now + self.limits.linger);
                }
                if leaving.is_some_and(|gone| gone <= now) {
                    break;
                }
                match recv.recv(&mut chunk, now + TUNNEL_WATCH) {
                    Err(error) if is_timeout(&error) => {}
                    Ok(count) if count > 0 => {
                        near.heard();
                        let waits_longer = far.extend_by(write_deadline);
                        if leaving.is_none()
                            && remote
                                .send_while(&chunk[..count], write_deadline, &waits_longer)
                                .is_err()
                        {
                            leaving = Some(Instant::now() + self.limits.linger);
                        }
                    }
                    Ok(_) | Err(_) => break,
                }
            }
            remote.break_off();
            peer.break_off();
        });
    }

    fn serve_post(
        &self,
        head: Head,
        mut recv: RecvHalf,
        mut send: SendHalf,
        peer: Peer,
        serve: &PostHandler,
    ) {
        let write_deadline = self.limits.write_deadline;
        let length = match head.header("content-length").map(str::trim) {
            Some(raw) => match raw.parse::<usize>() {
                Ok(length) => length,
                Err(_) => {
                    let error =
                        ApiError::new(ErrorCode::BadRequest, "Content-Length is not a number");
                    let _ = write_json(&mut send, 400, &error_body(&error), write_deadline);
                    self.linger(&mut recv);
                    return;
                }
            },
            None => {
                let error = ApiError::new(ErrorCode::BadRequest, "a POST needs a Content-Length")
                    .with_status(411);
                let _ = write_json(&mut send, 411, &error_body(&error), write_deadline);
                self.linger(&mut recv);
                return;
            }
        };
        if length > self.limits.body_bytes {
            let error = ApiError::new(
                ErrorCode::TooLarge,
                format!("the body passes the {} byte limit", self.limits.body_bytes),
            );
            let _ = write_json(&mut send, 413, &error_body(&error), write_deadline);
            self.linger(&mut recv);
            return;
        }
        let room = self.hub.as_ref().map(|hub| hub.room_for_a_body(length));
        let deadline = Instant::now() + self.limits.body_deadline;
        let Ok(Some(body)) = read_body(&mut recv, length, deadline) else {
            return;
        };
        let reply = serve(Post {
            head,
            body,
            peer,
            recv,
            room,
        });
        let _ = write_json(&mut send, reply.status, &reply.body, write_deadline);
    }
}
