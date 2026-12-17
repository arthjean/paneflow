use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::Endpoint;
use crate::client::{Control, Opened};
use crate::transport::Peer;
use crate::ws::{Message, MessageRead, MessageReader, MessageWriter};

pub const DISCONNECTED: &str = "disconnected";
pub const UNREACHABLE: &str = "unreachable";
pub const TIMED_OUT: &str = "timeout";
pub const METHOD_CLIENT_FOLLOW: &str = "client.follow";
pub const METHOD_CLIENT_UNFOLLOW: &str = "client.unfollow";

const RECONNECT_FIRST: Duration = Duration::from_millis(250);
const RECONNECT_CEILING: Duration = Duration::from_secs(5);
const RECONNECT_GRACE: Duration = Duration::from_secs(60);
const READ_SLICE: Duration = Duration::from_secs(1);
const WRITE_DEADLINE: Duration = Duration::from_secs(10);
const OPEN_DEADLINE: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkHello {
    pub kind: String,
    pub name: String,
    pub version: String,
}

impl LinkHello {
    pub fn new(kind: &str, name: &str, version: &str) -> Self {
        Self {
            kind: kind.to_string(),
            name: name.to_string(),
            version: version.to_string(),
        }
    }

    pub fn message(&self, token: Option<&str>) -> Value {
        let history = paneflow_api::history::History::shipped();
        let mut hello = json!({
            "type": "hello",
            "api_revision": history.newest(),
            "api_min_revision": history.min(),
            "client": {
                "kind": self.kind,
                "name": self.name,
                "version": self.version,
                "platform": std::env::consts::OS,
            },
        });
        if let Some(token) = token {
            hello["reconnect_token"] = Value::from(token);
        }
        hello
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LinkEvent {
    Event { event_type: String, payload: Value },
    Followed { method: String, header: Value },
    Connected { client_id: String, resumed: bool },
    Disconnected,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LinkError {
    transport: bool,
    pub code: String,
    pub message: String,
    pub data: Option<Box<Value>>,
}

impl LinkError {
    fn transport(code: &str, message: impl Into<String>) -> Self {
        Self {
            transport: true,
            code: code.to_string(),
            message: message.into(),
            data: None,
        }
    }

    pub fn of_response(error: &Value) -> Self {
        Self {
            transport: false,
            code: error["code"].as_str().unwrap_or("internal").to_string(),
            message: error["message"]
                .as_str()
                .unwrap_or("the server refused the call")
                .to_string(),
            data: error
                .get("data")
                .filter(|data| !data.is_null())
                .cloned()
                .map(Box::new),
        }
    }

    pub fn is_transport(&self) -> bool {
        self.transport
    }

    pub fn reason(&self) -> Option<&str> {
        self.data
            .as_ref()
            .and_then(|data| data.get("reason"))
            .and_then(Value::as_str)
    }
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for LinkError {}

type Reply = Result<Value, LinkError>;

struct Connection {
    writer: Arc<Mutex<MessageWriter>>,
    peer: Peer,
    generation: u64,
}

#[derive(Default)]
struct State {
    connection: Option<Connection>,
    client_id: String,
    token: String,
    pending: HashMap<String, SyncSender<Reply>>,
    follows: Vec<(String, Value)>,
    closed: bool,
    generation: u64,
}

struct Inner {
    reconnect: bool,
    endpoint: Endpoint,
    hello: LinkHello,
    state: Mutex<State>,
    changed: Condvar,
    events: Mutex<Sender<LinkEvent>>,
    next_id: AtomicU64,
}

#[derive(Clone)]
pub struct Link {
    inner: Arc<Inner>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

enum Greeted {
    Welcome(Box<Control>),
    Refused(String),
}

fn greet(endpoint: &Endpoint, hello: &Value) -> Result<Greeted, std::io::Error> {
    Ok(match Control::open(endpoint, hello, OPEN_DEADLINE)? {
        Opened::Welcome(control) => Greeted::Welcome(control),
        Opened::Refused(response) => Greeted::Refused(format!(
            "the server refused /api/control with HTTP {}: {}",
            response.status,
            String::from_utf8_lossy(&response.body)
        )),
        Opened::Closed(reason) => Greeted::Refused(format!(
            "the server closed the control connection: {reason:?}"
        )),
        Opened::Dropped => Greeted::Refused("the server dropped the control connection".into()),
    })
}

impl Link {
    pub fn open(
        endpoint: impl Into<Endpoint>,
        hello: LinkHello,
        handler: impl Fn(&Link, LinkEvent) + Send + 'static,
    ) -> Result<Self, LinkError> {
        Self::connect(endpoint.into(), hello, handler, true)
    }

    pub fn open_once(
        endpoint: impl Into<Endpoint>,
        hello: LinkHello,
        handler: impl Fn(&Link, LinkEvent) + Send + 'static,
    ) -> Result<Self, LinkError> {
        Self::connect(endpoint.into(), hello, handler, false)
    }

    fn connect(
        endpoint: Endpoint,
        hello: LinkHello,
        handler: impl Fn(&Link, LinkEvent) + Send + 'static,
        reconnect: bool,
    ) -> Result<Self, LinkError> {
        let (events, received) = channel();
        let link = Self {
            inner: Arc::new(Inner {
                endpoint,
                reconnect,
                hello,
                state: Mutex::new(State::default()),
                changed: Condvar::new(),
                events: Mutex::new(events),
                next_id: AtomicU64::new(1),
            }),
        };
        let welcome = match greet(link.endpoint(), &link.inner.hello.message(None)) {
            Ok(Greeted::Welcome(control)) => control,
            Ok(Greeted::Refused(message)) => {
                return Err(LinkError::transport(UNREACHABLE, message));
            }
            Err(error) => {
                return Err(LinkError::transport(
                    UNREACHABLE,
                    format!("{}: {error}", link.endpoint()),
                ));
            }
        };
        link.adopt(*welcome);
        let dispatcher = link.downgrade_for_dispatch();
        std::thread::Builder::new()
            .name("paneflow-link-events".into())
            .spawn(move || {
                while let Ok(event) = received.recv() {
                    match dispatcher.upgrade() {
                        Some(link) => handler(&link, event),
                        None => return,
                    }
                }
            })
            .map_err(|error| LinkError::transport(UNREACHABLE, error.to_string()))?;
        Ok(link)
    }

    pub fn open_with_channel(
        endpoint: impl Into<Endpoint>,
        hello: LinkHello,
    ) -> Result<(Self, Receiver<LinkEvent>), LinkError> {
        let (sender, receiver) = channel();
        let sender = Mutex::new(sender);
        let link = Self::open(endpoint, hello, move |_, event| {
            let _ = lock(&sender).send(event);
        })?;
        Ok((link, receiver))
    }

    fn downgrade_for_dispatch(&self) -> WeakLink {
        WeakLink(Arc::downgrade(&self.inner))
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.inner.endpoint
    }

    pub fn client_id(&self) -> String {
        lock(&self.inner.state).client_id.clone()
    }

    pub fn is_connected(&self) -> bool {
        lock(&self.inner.state).connection.is_some()
    }

    fn emit(&self, event: LinkEvent) {
        let _ = lock(&self.inner.events).send(event);
    }

    fn adopt(&self, control: Control) -> bool {
        let client_id = control.client_id().to_string();
        let token = control.reconnect_token().to_string();
        let resumed = control.welcome["client"]["resumed"] == true;
        let (reader, writer, peer) = control.into_socket().into_parts();
        let writer = Arc::new(Mutex::new(writer));
        let generation = {
            let mut state = lock(&self.inner.state);
            state.generation += 1;
            state.client_id.clone_from(&client_id);
            state.token = token;
            state.connection = Some(Connection {
                writer: Arc::clone(&writer),
                peer,
                generation: state.generation,
            });
            self.inner.changed.notify_all();
            state.generation
        };
        let link = self.clone();
        let spawned = std::thread::Builder::new()
            .name("paneflow-link-reader".into())
            .spawn(move || link.read(reader, writer, generation));
        if spawned.is_err() {
            self.connection_lost(generation);
        }
        self.emit(LinkEvent::Connected { client_id, resumed });
        resumed
    }

    fn read(self, mut reader: MessageReader, writer: Arc<Mutex<MessageWriter>>, generation: u64) {
        loop {
            match reader.read(usize::MAX / 2, Instant::now() + READ_SLICE) {
                Ok(MessageRead::Message(Message::Text(text))) => {
                    let Ok(message) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    self.deliver(message);
                }
                Ok(MessageRead::Message(Message::Ping(payload))) => {
                    let _ = lock(&writer).pong(&payload, WRITE_DEADLINE);
                }
                Ok(MessageRead::Message(Message::Close(_))) => {
                    let _ = lock(&writer).close(1000, "", WRITE_DEADLINE);
                    break;
                }
                Ok(MessageRead::Message(_)) | Ok(MessageRead::Idle) => {
                    if lock(&self.inner.state).closed {
                        return;
                    }
                }
                Ok(MessageRead::Eof) | Err(_) => break,
            }
        }
        if self.connection_lost(generation) {
            self.reconnect();
        }
    }

    fn deliver(&self, message: Value) {
        match message["type"].as_str() {
            Some("response") => {
                let Some(id) = message["id"].as_str() else {
                    return;
                };
                let waiter = lock(&self.inner.state).pending.remove(id);
                if let Some(waiter) = waiter {
                    let reply = match message.get("error") {
                        Some(error) if !error.is_null() => Err(LinkError::of_response(error)),
                        _ => Ok(message.get("payload").cloned().unwrap_or(Value::Null)),
                    };
                    let _ = waiter.try_send(reply);
                }
            }
            Some("event") => {
                let payload = &message["payload"];
                self.emit(LinkEvent::Event {
                    event_type: payload["type"].as_str().unwrap_or_default().to_string(),
                    payload: payload.get("payload").cloned().unwrap_or(Value::Null),
                });
            }
            _ => {}
        }
    }

    fn connection_lost(&self, generation: u64) -> bool {
        let mut state = lock(&self.inner.state);
        if state
            .connection
            .as_ref()
            .is_some_and(|connection| connection.generation == generation)
        {
            if let Some(connection) = state.connection.take() {
                connection.peer.break_off();
            }
            for (_, waiter) in state.pending.drain() {
                let _ = waiter.try_send(Err(LinkError::transport(
                    DISCONNECTED,
                    "the control connection to the Paneflow server dropped",
                )));
            }
        }
        let closed = state.closed;
        if !self.inner.reconnect {
            state.closed = true;
            self.inner.changed.notify_all();
        }
        drop(state);
        if !closed {
            self.emit(LinkEvent::Disconnected);
        }
        !closed && self.inner.reconnect
    }

    fn reconnect(self) {
        let dropped_at = Instant::now();
        let mut delay = RECONNECT_FIRST;
        loop {
            std::thread::sleep(delay);
            delay = (delay * 2).min(RECONNECT_CEILING);
            let token = {
                let state = lock(&self.inner.state);
                if state.closed {
                    return;
                }
                (dropped_at.elapsed() < RECONNECT_GRACE && !state.token.is_empty())
                    .then(|| state.token.clone())
            };
            let hello = self.inner.hello.message(token.as_deref());
            if let Ok(Greeted::Welcome(control)) = greet(&self.inner.endpoint, &hello) {
                if lock(&self.inner.state).closed {
                    return;
                }
                if !self.adopt(*control) {
                    self.refollow();
                }
                return;
            }
        }
    }

    fn refollow(&self) {
        let follows = lock(&self.inner.state).follows.clone();
        for (method, params) in follows {
            if let Ok(header) = self.follow_once(&method, params) {
                self.emit(LinkEvent::Followed { method, header });
            }
        }
    }

    fn wait_connection(&self, deadline: Instant) -> Result<Arc<Mutex<MessageWriter>>, LinkError> {
        let mut state = lock(&self.inner.state);
        loop {
            if state.closed {
                return Err(LinkError::transport(DISCONNECTED, "the link is closed"));
            }
            if let Some(connection) = &state.connection {
                return Ok(Arc::clone(&connection.writer));
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(LinkError::transport(
                    DISCONNECTED,
                    "the control connection to the Paneflow server is down",
                ));
            }
            state = self
                .inner
                .changed
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    pub fn call(
        &self,
        method: &str,
        payload: Value,
        timeout: Duration,
    ) -> Result<Value, LinkError> {
        let deadline = Instant::now() + timeout;
        let writer = self.wait_connection(deadline)?;
        let id = format!("l{}", self.inner.next_id.fetch_add(1, Ordering::Relaxed));
        let (answer, answered) = sync_channel(1);
        lock(&self.inner.state).pending.insert(id.clone(), answer);
        let request = json!({"type": "request", "id": id, "method": method, "payload": payload});
        let sent = lock(&writer).text(&request.to_string(), WRITE_DEADLINE);
        if let Err(error) = sent {
            lock(&self.inner.state).pending.remove(&id);
            return Err(LinkError::transport(
                DISCONNECTED,
                format!("{method} could not be sent: {error}"),
            ));
        }
        let waited = answered.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        lock(&self.inner.state).pending.remove(&id);
        match waited {
            Ok(reply) => reply,
            Err(_) => Err(LinkError::transport(
                TIMED_OUT,
                format!(
                    "the Paneflow server did not answer {method} within {} ms",
                    timeout.as_millis()
                ),
            )),
        }
    }

    fn follow_once(&self, method: &str, params: Value) -> Result<Value, LinkError> {
        self.call(
            METHOD_CLIENT_FOLLOW,
            json!({"method": method, "params": params}),
            OPEN_DEADLINE,
        )
    }

    pub fn follow(&self, method: &str, params: Value) -> Result<Value, LinkError> {
        let header = self.follow_once(method, params.clone())?;
        let mut state = lock(&self.inner.state);
        state.follows.retain(|(known, _)| known != method);
        state.follows.push((method.to_string(), params));
        Ok(header)
    }

    pub fn unfollow(&self, method: &str) -> Result<(), LinkError> {
        lock(&self.inner.state)
            .follows
            .retain(|(known, _)| known != method);
        self.call(
            METHOD_CLIENT_UNFOLLOW,
            json!({"method": method}),
            OPEN_DEADLINE,
        )
        .map(drop)
    }

    pub fn close(&self) {
        let mut state = lock(&self.inner.state);
        state.closed = true;
        if let Some(connection) = state.connection.take() {
            let _ = lock(&connection.writer).close(1000, "", Duration::from_millis(500));
            connection.peer.break_off();
        }
        for (_, waiter) in state.pending.drain() {
            let _ = waiter.try_send(Err(LinkError::transport(
                DISCONNECTED,
                "the link is closed",
            )));
        }
        self.inner.changed.notify_all();
    }

    pub fn requests_sent(&self) -> u64 {
        self.inner.next_id.load(Ordering::Relaxed).saturating_sub(1)
    }

    pub fn drop_connection_for_test(&self) {
        if let Some(connection) = lock(&self.inner.state).connection.as_ref() {
            connection.peer.break_off();
        }
    }
}

struct WeakLink(std::sync::Weak<Inner>);

impl WeakLink {
    fn upgrade(&self) -> Option<Link> {
        self.0.upgrade().map(|inner| Link { inner })
    }
}
