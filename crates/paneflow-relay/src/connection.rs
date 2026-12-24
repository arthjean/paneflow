use crate::admission::{Admission, Permit};
use crate::line::{Line, Metered};
use crate::relay::{Found, Relay};
use crate::report::{say, turned_away};
use crate::space::Wire;
use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{
    CONNECTION, CONTENT_TYPE, HeaderName, HeaderValue, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY,
    SEC_WEBSOCKET_PROTOCOL, SEC_WEBSOCKET_VERSION, UPGRADE,
};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use iroh_relay::http::{ProtocolVersion, RELAY_PROBE_RELATIVE_PATH, RELAY_RELATIVE_PATH};
use iroh_relay::server::streams::MaybeTlsStream;
use paneflow_relay_protocol::{Answer, DECLARATION_PATH, MAX_DECLARATION_BYTES, RENEWAL, Refusal};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Instant, timeout_at};
use tokio_rustls::TlsAcceptor;

const TIME_TO_BE_KNOWN: Duration = Duration::from_secs(15);
const PAUSE_WITHOUT_RESOURCES: Duration = Duration::from_millis(200);
const HTTP_BUFFER_BYTES: usize = 16 * 1024;
const MAX_HEADERS: usize = 48;
const WEBSOCKET_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

pub(crate) struct Door {
    pub(crate) relay: Arc<Relay>,
    pub(crate) admission: Arc<Admission>,
    pub(crate) tls: Option<TlsAcceptor>,
    pub(crate) discovery_port: Option<u16>,
}

struct Visit {
    door: Arc<Door>,
    line: Arc<Line>,
    deadline: Instant,
    permit: Permit,
}

pub(crate) async fn welcome(listener: TcpListener, door: Arc<Door>) {
    loop {
        let (stream, address) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                say(format_args!("could not accept a connection: {error}"));
                tokio::time::sleep(PAUSE_WITHOUT_RESOURCES).await;
                continue;
            }
        };
        match door
            .admission
            .admit(address.ip(), std::time::Instant::now())
        {
            Some(permit) => {
                let evicted = permit.evicted();
                let reception = receive(stream, door.clone(), permit);
                tokio::spawn(evicted.run_until_cancelled_owned(reception));
            }
            None => turned_away(),
        }
    }
}

async fn receive(stream: TcpStream, door: Arc<Door>, permit: Permit) {
    let deadline = Instant::now() + TIME_TO_BE_KNOWN;
    let _ = stream.set_nodelay(true);
    let stream = match &door.tls {
        None => MaybeTlsStream::Plain(stream),
        Some(tls) => match timeout_at(deadline, tls.accept(stream)).await {
            Ok(Ok(stream)) => MaybeTlsStream::Tls(stream),
            _ => return turned_away(),
        },
    };
    let line = Arc::new(Line::default());
    let wire = Metered::new(stream, line.clone());
    let visit = Arc::new(Visit {
        door,
        line,
        deadline,
        permit,
    });
    let service = service_fn(move |request| {
        let visit = visit.clone();
        async move { Ok::<_, Infallible>(visit.answer(request).await) }
    });
    let conversation = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(TIME_TO_BE_KNOWN)
        .keep_alive(false)
        .max_buf_size(HTTP_BUFFER_BYTES)
        .max_headers(MAX_HEADERS)
        .serve_connection(TokioIo::new(wire), service)
        .with_upgrades();
    let _ = timeout_at(deadline, conversation).await;
}

fn reply(status: StatusCode, content: impl Into<Bytes>) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(content.into()));
    *response.status_mut() = status;
    response
}

impl Visit {
    async fn answer(self: Arc<Self>, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let path = request.uri().path().trim_start_matches('/').to_owned();
        if *request.method() == Method::POST && path == DECLARATION_PATH {
            return self.hear_declaration(request).await;
        }
        if *request.method() != Method::GET {
            turned_away();
            return reply(StatusCode::NOT_FOUND, "");
        }
        if path.rsplit('/').next() == Some(RELAY_PROBE_RELATIVE_PATH) {
            return reply(StatusCode::OK, "");
        }
        let found = path
            .strip_suffix(RELAY_RELATIVE_PATH)
            .map_or(Found::Unknown, |space| {
                self.door.relay.find(space, std::time::Instant::now())
            });
        let space = match found {
            Found::Open(space) => space,
            Found::Gone => {
                turned_away();
                return reply(StatusCode::GONE, "");
            }
            Found::Unknown => {
                turned_away();
                return reply(StatusCode::NOT_FOUND, "");
            }
        };
        let Some(accept) = accepts_websocket(&request) else {
            turned_away();
            return reply(StatusCode::BAD_REQUEST, "");
        };
        let evicted = self.permit.evicted();
        tokio::spawn(evicted.run_until_cancelled_owned(async move {
            let entering = async {
                let (parts, body) = request.into_parts();
                let upgrade = Request::from_parts(parts.clone(), body);
                let Ok(upgraded) = hyper::upgrade::on(upgrade).await else {
                    return;
                };
                let Ok(connection) = upgraded.downcast::<TokioIo<Wire>>() else {
                    return;
                };
                if connection.read_buf.is_empty() {
                    let wire = connection.io.into_inner();
                    if space.enter(wire, parts, self.line.clone()).await {
                        self.permit.vouch(std::time::Instant::now());
                    }
                }
            };
            if timeout_at(self.deadline, entering).await.is_err() {
                turned_away();
            }
        }));
        let mut response = reply(StatusCode::SWITCHING_PROTOCOLS, "");
        let headers = response.headers_mut();
        headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
        headers.insert(CONNECTION, HeaderValue::from_static("upgrade"));
        headers.insert(SEC_WEBSOCKET_ACCEPT, accept);
        headers.insert(
            SEC_WEBSOCKET_PROTOCOL,
            ProtocolVersion::V3.to_header_value(),
        );
        response
    }

    async fn hear_declaration(&self, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let body = Limited::new(request.into_body(), MAX_DECLARATION_BYTES)
            .collect()
            .await;
        let clock_ms = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as u64);
        let heard = body.map_err(|_| Refusal::Invalid).and_then(|body| {
            self.door
                .relay
                .declare(&body.to_bytes(), clock_ms, std::time::Instant::now())
        });
        let refused = heard.err();
        match refused {
            Some(_) => turned_away(),
            None => self.permit.vouch(std::time::Instant::now()),
        }
        let status = match refused {
            None => StatusCode::OK,
            Some(Refusal::ServerNotAllowed) => StatusCode::FORBIDDEN,
            Some(Refusal::ClockSkew | Refusal::Replayed) => StatusCode::CONFLICT,
            Some(Refusal::Invalid | Refusal::WrongRelay) => StatusCode::BAD_REQUEST,
        };
        let answer = Answer {
            refused,
            clock_ms,
            renew_ms: RENEWAL.as_millis() as u64,
            discovery_port: self.door.discovery_port,
        };
        let mut response = reply(status, serde_json::to_vec(&answer).unwrap_or_default());
        response
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        response
    }
}

fn accepts_websocket(request: &Request<Incoming>) -> Option<HeaderValue> {
    let header = |name: HeaderName| request.headers().get(name)?.to_str().ok();
    let key = header(SEC_WEBSOCKET_KEY)?;
    let speaks_v3 = header(SEC_WEBSOCKET_PROTOCOL)?
        .split(',')
        .any(|protocol| protocol.trim() == ProtocolVersion::V3.to_str());
    let is_websocket = header(UPGRADE)?.eq_ignore_ascii_case("websocket")
        && header(SEC_WEBSOCKET_VERSION)? == "13"
        && STANDARD.decode(key).is_ok_and(|key| key.len() == 16);
    if !(is_websocket && speaks_v3) {
        return None;
    }
    let digest = ring::digest::digest(
        &ring::digest::SHA1_FOR_LEGACY_USE_ONLY,
        &[key.as_bytes(), WEBSOCKET_GUID].concat(),
    );
    HeaderValue::from_str(&STANDARD.encode(digest)).ok()
}
