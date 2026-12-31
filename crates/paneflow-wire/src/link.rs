use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use paneflow_api::authorize::REASON_DEVICE_NOT_PAIRED;
use paneflow_api::history::{History, REMOTE_SURFACES_REVISION};
use paneflow_api::retry;
use serde_json::{Value, json};

use crate::Endpoint;
use crate::bytes::{self, BYTES_SUBPROTOCOL, ByteStream};
use crate::client::{Control, Opened};
use crate::control::{PENDING_REQUESTS_WHEN_UNSTATED, REASON_BUSY};
use crate::data::Ticket;
use crate::silence::{ControlWatch, Listening, WatchStep};
use crate::transport::{Peer, SignsOfLife};
use crate::ws::{Message, MessageRead, MessageReader, MessageWriter};

pub const DISCONNECTED: &str = "disconnected";
pub const NO_COMMON_REVISION: &str = "no_common_revision";
pub const UNREACHABLE: &str = "unreachable";
pub const DEVICE_NOT_PAIRED: &str = REASON_DEVICE_NOT_PAIRED;
pub const TIMED_OUT: &str = "timeout";
pub const METHOD_CLIENT_FOLLOW: &str = "client.follow";
pub const METHOD_CLIENT_UNFOLLOW: &str = "client.unfollow";

const READ_SLICE: Duration = Duration::from_secs(1);
const WRITE_DEADLINE: Duration = Duration::from_secs(10);
const CLOSE_DEADLINE: Duration = Duration::from_millis(500);
const OPEN_DEADLINE: Duration = Duration::from_secs(10);
const REFUSED_FIRST_PAUSE: Duration = Duration::from_millis(10);
const REFUSED_PAUSE_CEILING: Duration = Duration::from_millis(320);
const RESEND_ANSWER_MARGIN: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
pub struct ReconnectBackoff {
    first: Duration,
    ceiling: Duration,
}

impl ReconnectBackoff {
    pub fn new(first: Duration, ceiling: Duration) -> Self {
        let first = first.max(Duration::from_millis(1));
        Self {
            first,
            ceiling: ceiling.max(first),
        }
    }

    fn after(self, delay: Duration) -> Duration {
        delay.saturating_mul(2).min(self.ceiling)
    }
}

impl Default for ReconnectBackoff {
    fn default() -> Self {
        Self::new(Duration::from_millis(250), Duration::from_secs(5))
    }
}

#[derive(Debug, Clone)]
pub struct LinkHello {
    pub kind: String,
    pub name: String,
    pub version: String,
    pub actions: Vec<String>,
    pub history: History,
}

impl LinkHello {
    pub fn new(kind: &str, name: &str, version: &str) -> Self {
        Self {
            kind: kind.to_string(),
            name: name.to_string(),
            version: version.to_string(),
            actions: Vec::new(),
            history: History::shipped(),
        }
    }

    pub fn performing<'a>(mut self, actions: impl IntoIterator<Item = &'a str>) -> Self {
        self.actions = actions.into_iter().map(str::to_string).collect();
        self
    }

    pub fn message(&self, token: Option<&str>) -> Value {
        let history = &self.history;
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
        if !self.actions.is_empty() {
            hello["client"]["actions"] = json!(self.actions);
        }
        if let Some(token) = token {
            hello["reconnect_token"] = Value::from(token);
        }
        hello
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LinkEvent {
    Event {
        event_type: String,
        payload: Value,
    },
    Followed {
        method: String,
        header: Value,
    },
    Connected {
        client_id: String,
        resumed: bool,
        revision: u32,
    },
    Disconnected,
    NoCommonRevision,
    RevisionTooLow {
        required: u32,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct LinkError {
    transport: bool,
    pub code: String,
    pub message: String,
    pub data: Option<Box<Value>>,
}

impl LinkError {
    fn revision(code: &str, message: impl Into<String>) -> Self {
        Self {
            transport: false,
            code: code.to_string(),
            message: message.into(),
            data: None,
        }
    }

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

    pub fn is_unpaired_device(&self) -> bool {
        self.transport && self.code == DEVICE_NOT_PAIRED
    }

    fn has_reason(&self, reason: &str) -> bool {
        !self.transport && self.reason() == Some(reason)
    }

    pub fn is_disconnection(&self) -> bool {
        self.transport && self.code == DISCONNECTED
    }

    fn is_timeout(&self) -> bool {
        self.transport && self.code == TIMED_OUT
    }

    pub fn reason(&self) -> Option<&str> {
        self.data
            .as_ref()
            .and_then(|data| data.get("reason"))
            .and_then(Value::as_str)
    }

    pub fn is_capacity_refusal(&self) -> bool {
        !self.transport
            && self.code == crate::ErrorCode::Refused.as_str()
            && self.reason() == Some(REASON_BUSY)
    }

    pub fn is_caller_undecided(&self) -> bool {
        self.data.as_ref().is_some_and(|data| {
            data[paneflow_api::authorize::PLACED_AGAIN_ON_THE_NEXT_CALL] == true
        })
    }
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for LinkError {}

type Reply = Result<Value, LinkError>;

enum Attempt {
    Sent(Reply),
    NeverSent(LinkError),
}

struct Connection {
    revision: u32,
    admits: Admits,
    outgoing: Sender<Outgoing>,
    peer: Peer,
    generation: u64,
}

enum Outgoing {
    Request { text: String, secret: bool },
    Pong(Vec<u8>),
    Ping { written: SyncSender<()> },
    Close { written: SyncSender<()> },
}

fn write_in_turn(
    mut writer: MessageWriter,
    outgoing: Receiver<Outgoing>,
    server: SignsOfLife,
    silent_after: Duration,
) {
    for next in outgoing {
        let written = match next {
            Outgoing::Request { text, secret } => {
                writer.text_while(&text, secret, silent_after, &server.extend_by(silent_after))
            }
            Outgoing::Pong(payload) => writer.pong(&payload, silent_after),
            Outgoing::Ping { written } => writer.ping(&[], silent_after).inspect(|()| {
                let _ = written.try_send(());
            }),
            Outgoing::Close { written } => {
                let closed = writer.close(1000, "", silent_after);
                let _ = written.try_send(());
                closed
            }
        };
        if written.is_err() {
            writer.peer().break_off();
            return;
        }
    }
}

#[derive(Clone, Copy)]
struct Admits {
    requests: usize,
    bytes: usize,
    keys_last: Duration,
}

impl Admits {
    fn of(welcome: &Value) -> Self {
        let limit = |name: &str| {
            welcome["limits"][name]
                .as_u64()
                .and_then(|value| usize::try_from(value).ok())
                .filter(|value| *value > 0)
        };
        Self {
            requests: limit("max_pending_requests").unwrap_or(PENDING_REQUESTS_WHEN_UNSTATED),
            bytes: limit("max_pending_bytes").unwrap_or(usize::MAX),
            keys_last: Duration::from_secs(
                welcome["limits"]["idempotency_key_lifetime_s"]
                    .as_u64()
                    .unwrap_or(0),
            ),
        }
    }

    fn has_room(self, pending: &HashMap<String, Pending>, bytes: usize) -> bool {
        let held: usize = pending.values().map(|request| request.bytes).sum();
        pending.is_empty()
            || (pending.len() < self.requests && held.saturating_add(bytes) <= self.bytes)
    }
}

struct Pending {
    waiter: Option<SyncSender<Reply>>,
    bytes: usize,
}

struct Request<'a> {
    method: &'a str,
    payload: Value,
    encoded: String,
    key: Option<String>,
    required: u32,
    forwarded_for: Option<&'a str>,
    waits_for_a_connection: bool,
}

#[derive(Clone, Copy)]
enum SendBy {
    Deadline,
    Instant(Instant),
    NextCut,
}

impl Request<'_> {
    fn text(&self, id: &str, revision: u32) -> String {
        let keyed = self.key.as_ref().map(|key| {
            retry::with_key(self.method, revision, self.payload.clone(), key).to_string()
        });
        let forwarded = self
            .forwarded_for
            .map(|client| format!(r#""forwarded_for":{},"#, Value::from(client)))
            .unwrap_or_default();
        format!(
            r#"{{"type":"request","id":{},"method":{},{forwarded}"payload":{}}}"#,
            Value::from(id),
            Value::from(self.method),
            keyed.as_ref().unwrap_or(&self.encoded),
        )
    }
}

#[derive(Clone, Copy)]
struct Sent {
    revision: u32,
    keys: u64,
    keys_last: Duration,
    generation: u64,
}

struct Admitted {
    outgoing: Sender<Outgoing>,
    sent: Sent,
    id: String,
    answered: Receiver<Reply>,
}

#[derive(Default)]
struct State {
    connection: Option<Connection>,
    client_id: String,
    token: String,
    pending: HashMap<String, Pending>,
    keys: u64,
    queue: VecDeque<u64>,
    next_ticket: u64,
    follows: Vec<(String, Value)>,
    closed: bool,
    generation: u64,
    paused_at: Option<Instant>,
    retry_at: Option<Instant>,
    retry_now: bool,
    refusal: Option<LinkError>,
}

struct Inner {
    reconnect: Option<ReconnectBackoff>,
    open_deadline: Duration,
    endpoint: Endpoint,
    hello: LinkHello,
    state: Mutex<State>,
    changed: Condvar,
    events: Mutex<Sender<LinkEvent>>,
    watchers: Mutex<Vec<Watcher>>,
    next_id: AtomicU64,
    successor: Mutex<Option<Link>>,
}

#[derive(Clone)]
pub struct Link {
    inner: Arc<Inner>,
}

struct Watcher {
    id: u64,
    event_type: String,
    key: String,
    value: Value,
    latest: Arc<Mutex<Option<Value>>>,
    heard: Arc<AtomicU64>,
    told: Option<Told>,
}

type Told = Box<dyn Fn(News<'_>) + Send + Sync>;

pub enum News<'a> {
    Event(&'a Value),
    Connected,
    Lost,
}

pub struct Watch {
    id: u64,
    latest: Arc<Mutex<Option<Value>>>,
    heard: Arc<AtomicU64>,
    link: Weak<Inner>,
}

impl Watch {
    pub fn take(&self) -> Option<Value> {
        lock(&self.latest).take()
    }

    pub fn heard(&self) -> u64 {
        self.heard.load(Ordering::Acquire)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(inner) = self.link.upgrade() {
            lock(&inner.watchers).retain(|watcher| watcher.id != self.id);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

enum Greeted {
    Welcome(Box<Control>),
    Refused(String),
    HungUp(String),
    Unavailable(String),
    DeviceNotPaired(String),
    NoCommonRevision(String),
}

fn greet(
    endpoint: &Endpoint,
    hello: &Value,
    deadline: Duration,
) -> Result<Greeted, std::io::Error> {
    Ok(match Control::open(endpoint, hello, deadline)? {
        Opened::Welcome(control) => Greeted::Welcome(control),
        Opened::Refused(response) => {
            let message = format!(
                "the server refused /api/control with HTTP {}: {}",
                response.status,
                String::from_utf8_lossy(&response.body)
            );
            if response.refuses_an_unpaired_device() {
                Greeted::DeviceNotPaired(message)
            } else if response.status >= 500 {
                Greeted::Unavailable(message)
            } else {
                Greeted::Refused(message)
            }
        }
        Opened::Closed(Some((crate::control::CLOSE_POLICY, reason)))
            if reason.starts_with("no common API revision:") =>
        {
            Greeted::NoCommonRevision(reason)
        }
        Opened::Closed(None | Some((crate::control::CLOSE_GOING_AWAY, _))) => {
            Greeted::HungUp("the server hung up on the control connection".into())
        }
        Opened::Closed(reason) => Greeted::Refused(format!(
            "the server closed the control connection: {reason:?}"
        )),
        Opened::Dropped => Greeted::HungUp("the server dropped the control connection".into()),
    })
}

fn refusal_in(greeted: &Result<Greeted, std::io::Error>) -> Option<LinkError> {
    match greeted {
        Ok(Greeted::NoCommonRevision(reason)) => {
            Some(LinkError::revision(NO_COMMON_REVISION, reason.as_str()))
        }
        Ok(Greeted::Refused(message)) => Some(LinkError::transport(UNREACHABLE, message.as_str())),
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
            Some(LinkError::transport(UNREACHABLE, error.to_string()))
        }
        _ => None,
    }
}

impl Link {
    pub fn open(
        endpoint: impl Into<Endpoint>,
        hello: LinkHello,
        handler: impl Fn(&Link, LinkEvent) + Send + 'static,
    ) -> Result<Self, LinkError> {
        Self::open_with_backoff(endpoint, hello, ReconnectBackoff::default(), handler)
    }

    pub fn open_with_backoff(
        endpoint: impl Into<Endpoint>,
        hello: LinkHello,
        backoff: ReconnectBackoff,
        handler: impl Fn(&Link, LinkEvent) + Send + 'static,
    ) -> Result<Self, LinkError> {
        Self::connect(endpoint.into(), hello, handler, Some(backoff), None)
    }

    pub fn open_once(
        endpoint: impl Into<Endpoint>,
        hello: LinkHello,
        handler: impl Fn(&Link, LinkEvent) + Send + 'static,
    ) -> Result<Self, LinkError> {
        Self::connect(endpoint.into(), hello, handler, None, None)
    }

    fn connect(
        endpoint: Endpoint,
        hello: LinkHello,
        handler: impl Fn(&Link, LinkEvent) + Send + 'static,
        reconnect: Option<ReconnectBackoff>,
        timeout: Option<Duration>,
    ) -> Result<Self, LinkError> {
        let (events, received) = channel();
        let link = Self {
            inner: Arc::new(Inner {
                endpoint,
                reconnect,
                open_deadline: timeout.unwrap_or(OPEN_DEADLINE),
                hello,
                state: Mutex::new(State::default()),
                changed: Condvar::new(),
                events: Mutex::new(events),
                watchers: Mutex::new(Vec::new()),
                next_id: AtomicU64::new(1),
                successor: Mutex::new(None),
            }),
        };
        let welcome = match greet(
            link.endpoint(),
            &link.inner.hello.message(None),
            link.inner.open_deadline,
        ) {
            Ok(Greeted::Welcome(control)) => control,
            Ok(Greeted::NoCommonRevision(reason)) => {
                handler(&link, LinkEvent::NoCommonRevision);
                return Err(LinkError::revision(NO_COMMON_REVISION, reason));
            }
            Ok(Greeted::Refused(message) | Greeted::Unavailable(message)) => {
                return Err(LinkError::transport(UNREACHABLE, message));
            }
            Ok(Greeted::HungUp(message)) => {
                return Err(LinkError::transport(DISCONNECTED, message));
            }
            Ok(Greeted::DeviceNotPaired(message)) => {
                return Err(LinkError::transport(DEVICE_NOT_PAIRED, message));
            }
            Err(error) => {
                let code = if timeout.is_some()
                    && matches!(
                        error.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    ) {
                    TIMED_OUT
                } else if crate::client::is_hang_up(error.kind()) {
                    DISCONNECTED
                } else {
                    UNREACHABLE
                };
                return Err(LinkError::transport(
                    code,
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
        Self::channel_with_timeout(endpoint, hello, None)
    }

    pub fn open_with_channel_timeout(
        endpoint: impl Into<Endpoint>,
        hello: LinkHello,
        timeout: Duration,
    ) -> Result<(Self, Receiver<LinkEvent>), LinkError> {
        Self::channel_with_timeout(endpoint, hello, Some(timeout))
    }

    fn channel_with_timeout(
        endpoint: impl Into<Endpoint>,
        hello: LinkHello,
        timeout: Option<Duration>,
    ) -> Result<(Self, Receiver<LinkEvent>), LinkError> {
        let (sender, receiver) = channel();
        let sender = Mutex::new(sender);
        let link = Self::connect(
            endpoint.into(),
            hello,
            move |_, event| {
                let _ = lock(&sender).send(event);
            },
            Some(ReconnectBackoff::default()),
            timeout,
        )?;
        Ok((link, receiver))
    }

    fn downgrade_for_dispatch(&self) -> WeakLink {
        WeakLink(Arc::downgrade(&self.inner))
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.inner.endpoint
    }

    pub fn identity(&self) -> usize {
        Arc::as_ptr(&self.inner).addr()
    }

    pub fn hand_over_to(&self, next: &Link) {
        let last = self.latest();
        let next = next.latest();
        if last.identity() != next.identity() {
            *lock(&last.inner.successor) = Some(next.clone());
            if last.identity() != self.identity() {
                *lock(&self.inner.successor) = Some(next);
            }
        }
    }

    pub fn successor(&self) -> Option<Link> {
        let mut last = lock(&self.inner.successor).clone()?;
        loop {
            let next = lock(&last.inner.successor).clone();
            match next {
                Some(next) => last = next,
                None => break,
            }
        }
        *lock(&self.inner.successor) = Some(last.clone());
        Some(last)
    }

    pub fn latest(&self) -> Link {
        self.successor().unwrap_or_else(|| self.clone())
    }

    pub fn is_closed(&self) -> bool {
        lock(&self.inner.state).closed
    }

    pub fn watch(&self, event_type: &str, key: &str, value: Value) -> Watch {
        self.add_watcher(event_type, key, value, None)
    }

    pub fn watch_with(
        &self,
        event_type: &str,
        key: &str,
        value: Value,
        told: impl Fn(News<'_>) + Send + Sync + 'static,
    ) -> Watch {
        self.add_watcher(event_type, key, value, Some(Box::new(told)))
    }

    fn tell_every_watcher(&self, news: &dyn Fn() -> News<'static>) {
        for told in lock(&self.inner.watchers)
            .iter()
            .filter_map(|watcher| watcher.told.as_ref())
        {
            told(news());
        }
    }

    fn add_watcher(&self, event_type: &str, key: &str, value: Value, told: Option<Told>) -> Watch {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let latest = Arc::new(Mutex::new(None));
        let heard = Arc::new(AtomicU64::new(0));
        lock(&self.inner.watchers).push(Watcher {
            id,
            event_type: event_type.to_owned(),
            key: key.to_owned(),
            value,
            latest: Arc::clone(&latest),
            heard: Arc::clone(&heard),
            told,
        });
        Watch {
            id,
            latest,
            heard,
            link: Arc::downgrade(&self.inner),
        }
    }

    pub fn client_id(&self) -> String {
        lock(&self.inner.state).client_id.clone()
    }

    pub fn revision(&self) -> Option<u32> {
        lock(&self.inner.state)
            .connection
            .as_ref()
            .map(|connection| connection.revision)
    }

    pub fn is_connected(&self) -> bool {
        lock(&self.inner.state).connection.is_some()
    }

    pub fn refusal_while_reconnecting(&self) -> Option<LinkError> {
        lock(&self.inner.state).refusal.clone()
    }

    pub fn is_reconnecting(&self) -> bool {
        let state = lock(&self.inner.state);
        state.connection.is_none() && !state.closed
    }

    pub fn next_reconnect(&self) -> Option<Instant> {
        lock(&self.inner.state).retry_at
    }

    pub fn reconnect_now(&self) {
        let mut state = lock(&self.inner.state);
        if state.connection.is_none() && !state.closed {
            state.retry_now = true;
            self.inner.changed.notify_all();
        }
    }

    pub fn retry_within(&self, pause: Duration) {
        let mut state = lock(&self.inner.state);
        let sooner = state.paused_at.map(|paused| paused + pause);
        if state.connection.is_none() && sooner < state.retry_at {
            state.retry_at = sooner;
            self.inner.changed.notify_all();
        }
    }

    pub fn connections(&self) -> u64 {
        lock(&self.inner.state).generation
    }

    fn emit(&self, event: LinkEvent) {
        let _ = lock(&self.inner.events).send(event);
    }

    fn adopt(&self, control: Control) -> bool {
        let client_id = control.client_id().to_string();
        let token = control.reconnect_token().to_string();
        let resumed = control.welcome["client"]["resumed"] == true;
        let revision = control.welcome["api_revision"]
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or_default();
        self.inner.endpoint.negotiated_data_pings(revision);
        let admits = Admits::of(&control.welcome);
        let keeps_keys = control.welcome["client"]["keeps_idempotency_keys"] == true;
        let (reader, writer, peer) = control.into_socket().into_parts();
        let (outgoing, queued) = channel();
        let server = SignsOfLife::default();
        let heard = server.clone();
        let writes = std::thread::Builder::new()
            .name("paneflow-link-writer".into())
            .spawn(move || write_in_turn(writer, queued, server, WRITE_DEADLINE));
        let generation = self.publish_connection(
            outgoing.clone(),
            peer,
            (revision, admits, keeps_keys),
            client_id,
            token,
            resumed,
        );
        let link = self.clone();
        let spawned = std::thread::Builder::new()
            .name("paneflow-link-reader".into())
            .spawn(move || link.read(reader, outgoing, heard, generation));
        if spawned.is_err() || writes.is_err() {
            self.connection_lost(generation);
        } else {
            self.tell_every_watcher(&|| News::Connected);
        }
        resumed
    }

    fn publish_connection(
        &self,
        outgoing: Sender<Outgoing>,
        peer: Peer,
        (revision, admits, keeps_keys): (u32, Admits, bool),
        client_id: String,
        token: String,
        resumed: bool,
    ) -> u64 {
        let mut state = lock(&self.inner.state);
        state.generation += 1;
        state.client_id.clone_from(&client_id);
        state.token = token;
        if !keeps_keys {
            state.keys += 1;
        }
        state.retry_at = None;
        state.connection = Some(Connection {
            outgoing,
            peer,
            revision,
            admits,
            generation: state.generation,
        });
        self.emit(LinkEvent::Connected {
            client_id,
            resumed,
            revision,
        });
        self.inner.changed.notify_all();
        state.generation
    }

    fn read(
        self,
        mut reader: MessageReader,
        outgoing: Sender<Outgoing>,
        heard: SignsOfLife,
        generation: u64,
    ) {
        let route = self.inner.endpoint.route();
        let slice = route
            .as_ref()
            .map_or(READ_SLICE, |route| route.path.limits().slice());
        let mut watch = route.map(ControlWatch::new);
        let mut asked: Option<Receiver<()>> = None;
        loop {
            let listening = Listening::during(slice);
            let read = reader.read(usize::MAX / 2, Instant::now() + slice);
            if matches!(read, Ok(MessageRead::Message(_))) {
                heard.heard();
            }
            match read {
                Ok(MessageRead::Message(Message::Text(text))) => {
                    let Ok(message) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    self.deliver(message);
                }
                Ok(MessageRead::Message(Message::Ping(payload))) => {
                    let _ = outgoing.send(Outgoing::Pong(payload));
                }
                Ok(MessageRead::Message(Message::Close(_))) => {
                    close_after_what_waits(&outgoing);
                    break;
                }
                Ok(MessageRead::Message(_)) => {
                    if lock(&self.inner.state).closed {
                        return;
                    }
                }
                Ok(MessageRead::Idle) => {
                    if lock(&self.inner.state).closed {
                        return;
                    }
                    if let Some(watch) = &mut watch {
                        let sent = asked.take_if(|written| written.try_recv().is_ok());
                        match watch.after_idle(reader.received_bytes(), &listening) {
                            WatchStep::Listen => {}
                            WatchStep::Ping if sent.is_some() => watch.pinged(),
                            WatchStep::Ping => {
                                if asked.is_none() {
                                    let (written, sent) = sync_channel(1);
                                    let _ = outgoing.send(Outgoing::Ping { written });
                                    asked = Some(sent);
                                }
                            }
                            WatchStep::Lost => break,
                        }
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
                self.inner.changed.notify_all();
                if let Some(waiter) = waiter.and_then(|request| request.waiter) {
                    let reply = match message.get("error") {
                        Some(error) if !error.is_null() => Err(LinkError::of_response(error)),
                        _ => Ok(message.get("payload").cloned().unwrap_or(Value::Null)),
                    };
                    let _ = waiter.try_send(reply);
                }
            }
            Some("event") => {
                let payload = &message["payload"];
                let event_type = payload["type"].as_str().unwrap_or_default().to_string();
                let payload = payload.get("payload").cloned().unwrap_or(Value::Null);
                for watcher in lock(&self.inner.watchers).iter().filter(|watcher| {
                    watcher.event_type == event_type
                        && payload[watcher.key.as_str()] == watcher.value
                }) {
                    if let Some(told) = &watcher.told {
                        told(News::Event(&payload));
                    } else {
                        *lock(&watcher.latest) = Some(payload.clone());
                    }
                    watcher.heard.fetch_add(1, Ordering::AcqRel);
                }
                self.emit(LinkEvent::Event {
                    event_type,
                    payload,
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
            for waiter in state
                .pending
                .drain()
                .filter_map(|(_, request)| request.waiter)
            {
                let _ = waiter.try_send(Err(LinkError::transport(
                    DISCONNECTED,
                    "the control connection to the Paneflow server dropped",
                )));
            }
        }
        let closed = state.closed;
        if self.inner.reconnect.is_none() {
            state.closed = true;
        }
        self.inner.changed.notify_all();
        drop(state);
        self.tell_every_watcher(&|| News::Lost);
        if !closed {
            self.emit(LinkEvent::Disconnected);
        }
        !closed && self.inner.reconnect.is_some()
    }

    fn reconnect(self) {
        let Some(backoff) = self.inner.reconnect else {
            return;
        };
        let mut delay = backoff.first;
        loop {
            let mut state = lock(&self.inner.state);
            if state.closed {
                return;
            }
            let paused = Instant::now();
            state.paused_at = Some(paused);
            state.retry_at = Some(paused + delay);
            while !state.closed
                && !state.retry_now
                && let Some(left) = state
                    .retry_at
                    .and_then(|at| at.checked_duration_since(Instant::now()))
                    .filter(|left| !left.is_zero())
            {
                state = self
                    .inner
                    .changed
                    .wait_timeout(state, left)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            state.paused_at = None;
            if state.closed {
                return;
            }
            let token = (!state.token.is_empty()).then(|| state.token.clone());
            let retry_now = std::mem::take(&mut state.retry_now);
            drop(state);
            delay = if retry_now {
                backoff.first
            } else {
                backoff.after(delay)
            };
            let hello = self.inner.hello.message(token.as_deref());
            let greeted = greet(&self.inner.endpoint, &hello, self.inner.open_deadline);
            lock(&self.inner.state).refusal = refusal_in(&greeted);
            if let Ok(Greeted::DeviceNotPaired(_)) = greeted {
                self.close();
                return;
            }
            if let Ok(Greeted::NoCommonRevision(_)) = greeted {
                self.emit(LinkEvent::NoCommonRevision);
            }
            if let Ok(Greeted::Welcome(control)) = greeted {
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

    fn admit(
        &self,
        request: &Request<'_>,
        keys: Option<u64>,
        deadline: Instant,
    ) -> Result<Admitted, LinkError> {
        let Request {
            method, required, ..
        } = *request;
        let bytes = request.encoded.len();
        let mut state = lock(&self.inner.state);
        let ticket = state.next_ticket;
        state.next_ticket += 1;
        state.queue.push_back(ticket);
        let admitted = loop {
            if state.closed {
                break Err(LinkError::transport(DISCONNECTED, "the link is closed"));
            }
            if keys.is_some_and(|keys| keys != state.keys) {
                break Err(LinkError::transport(
                    DISCONNECTED,
                    "the server no longer knows the earlier requests of this link",
                ));
            }
            if let Some(connection) = &state.connection {
                if required > connection.revision {
                    break Err(LinkError::revision(
                        "revision_too_low",
                        format!("this call requires API revision {required}"),
                    ));
                }
                if state.queue.front() == Some(&ticket)
                    && connection.admits.has_room(&state.pending, bytes)
                {
                    let outgoing = connection.outgoing.clone();
                    let sent = Sent {
                        revision: connection.revision,
                        keys: state.keys,
                        keys_last: connection.admits.keys_last,
                        generation: connection.generation,
                    };
                    let id = format!("l{}", self.inner.next_id.fetch_add(1, Ordering::Relaxed));
                    let (answer, answered) = sync_channel(1);
                    state.pending.insert(
                        id.clone(),
                        Pending {
                            waiter: Some(answer),
                            bytes,
                        },
                    );
                    break Ok(Admitted {
                        outgoing,
                        sent,
                        id,
                        answered,
                    });
                }
            }
            let now = Instant::now();
            let is_too_late = state.connection.is_none() && !request.waits_for_a_connection;
            if now >= deadline || is_too_late {
                break Err(match &state.connection {
                    Some(connection) => LinkError::transport(
                        TIMED_OUT,
                        format!(
                            "{method} found no room among the {} requests the Paneflow server admits at once before its deadline",
                            connection.admits.requests
                        ),
                    ),
                    None => LinkError::transport(
                        DISCONNECTED,
                        "the control connection to the Paneflow server is down",
                    ),
                });
            }
            state = self
                .inner
                .changed
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        };
        state.queue.retain(|queued| *queued != ticket);
        self.inner.changed.notify_all();
        admitted
    }

    pub fn call(
        &self,
        method: &str,
        payload: Value,
        timeout: Duration,
    ) -> Result<Value, LinkError> {
        self.call_until(SendBy::Deadline, method, payload, timeout)
    }

    fn call_until(
        &self,
        send_by: SendBy,
        method: &str,
        payload: Value,
        timeout: Duration,
    ) -> Result<Value, LinkError> {
        let required = self.required_revision(method, &payload);
        self.send_request(method, payload, timeout, send_by, required, None)
            .inspect_err(|error| {
                if error.code == "revision_too_low" {
                    self.emit(LinkEvent::RevisionTooLow { required });
                }
            })
    }

    pub fn call_while_connected(
        &self,
        method: &str,
        payload: Value,
        timeout: Duration,
    ) -> Result<Value, LinkError> {
        self.call_until(SendBy::NextCut, method, payload, timeout)
    }

    pub fn call_once_placed(
        &self,
        method: &str,
        payload: Value,
        timeout: Duration,
    ) -> Result<Value, LinkError> {
        ask_until_placed(timeout, LinkError::is_caller_undecided, |left| {
            self.call(method, payload.clone(), left)
        })
    }

    pub fn call_for(
        &self,
        client: &str,
        method: &str,
        payload: Value,
        timeout: Duration,
    ) -> Result<Value, LinkError> {
        let required = self
            .required_revision(method, &payload)
            .max(REMOTE_SURFACES_REVISION);
        self.send_request(
            method,
            payload,
            timeout,
            SendBy::Deadline,
            required,
            Some(client),
        )
    }

    pub fn call_sent_by(
        &self,
        method: &str,
        payload: Value,
        send_by: Instant,
        timeout: Duration,
    ) -> Result<Value, LinkError> {
        self.call_until(SendBy::Instant(send_by), method, payload, timeout)
    }

    pub fn call_if_supported(
        &self,
        method: &str,
        payload: Value,
        timeout: Duration,
    ) -> Result<Option<Value>, LinkError> {
        self.call_sent_by_if_supported(method, payload, None, timeout)
    }

    pub fn call_sent_by_if_supported(
        &self,
        method: &str,
        payload: Value,
        send_by: Option<Instant>,
        timeout: Duration,
    ) -> Result<Option<Value>, LinkError> {
        let required = self.required_revision(method, &payload);
        let send_by = send_by.map_or(SendBy::Deadline, SendBy::Instant);
        match self.send_request(method, payload, timeout, send_by, required, None) {
            Err(error)
                if matches!(error.code.as_str(), "revision_too_low" | "method_not_found") =>
            {
                Ok(None)
            }
            answer => answer.map(Some),
        }
    }

    pub fn open_bytes(
        &self,
        surface: u64,
        reference: &str,
        timeout: Duration,
    ) -> Result<ByteStream, LinkError> {
        let answer = self.call(
            "data.connect",
            json!({
                "surface_id": surface,
                "ref": reference,
                "subprotocol": BYTES_SUBPROTOCOL,
            }),
            timeout,
        )?;
        let ticket = answer["ticket"]
            .as_str()
            .and_then(Ticket::decode)
            .ok_or_else(|| LinkError::transport(UNREACHABLE, "The server gave no ticket"))?;
        bytes::open(self.endpoint().clone(), BYTES_SUBPROTOCOL, ticket, timeout)
            .map_err(|error| LinkError::transport(UNREACHABLE, error.to_string()))
    }

    pub fn supports(&self, method: &str, payload: &Value) -> bool {
        let required = self.required_revision(method, payload);
        lock(&self.inner.state)
            .connection
            .as_ref()
            .is_none_or(|connection| required <= connection.revision)
    }

    fn required_revision(&self, method: &str, payload: &Value) -> u32 {
        self.inner.hello.history.request_since(method, payload)
    }

    fn send_request(
        &self,
        method: &str,
        payload: Value,
        timeout: Duration,
        send_by: SendBy,
        required: u32,
        forwarded_for: Option<&str>,
    ) -> Reply {
        let deadline = Instant::now() + timeout;
        let survives_a_cut = !matches!(send_by, SendBy::NextCut);
        let send_by = match send_by {
            SendBy::Instant(send_by) => send_by.min(deadline),
            SendBy::Deadline | SendBy::NextCut => deadline,
        };
        let resend_by = send_by.min(deadline - RESEND_ANSWER_MARGIN.min(timeout / 2));
        let mut request = Request {
            method,
            encoded: payload.to_string(),
            key: (survives_a_cut && retry::creates(method, &payload))
                .then(|| uuid::Uuid::new_v4().to_string()),
            payload,
            required,
            forwarded_for,
            waits_for_a_connection: survives_a_cut,
        };
        resend_while_refused(
            send_by,
            resend_by,
            Instant::now,
            std::thread::sleep,
            |send_by| {
                let outcome =
                    self.send_through_cuts(&request, timeout, send_by, resend_by, deadline);
                if !matches!(&outcome, Attempt::Sent(Err(refused)) if refused.has_reason(retry::TOO_MANY_KEYS))
                    || request.key.take().is_none()
                {
                    return outcome;
                }
                self.send_through_cuts(&request, timeout, send_by, resend_by, deadline)
            },
        )
    }

    fn send_through_cuts(
        &self,
        request: &Request<'_>,
        timeout: Duration,
        send_by: Instant,
        resend_by: Instant,
        deadline: Instant,
    ) -> Attempt {
        let started = Instant::now();
        let (mut outcome, mut sent) = self.send_once(request, None, timeout, send_by, deadline);
        while let Attempt::Sent(Err(cut)) = &outcome
            && cut.is_disconnection()
            && let Some(lost) = sent.filter(|sent| {
                request.key.is_some()
                    && sent.revision >= retry::keys_since(request.method)
                    && self.inner.reconnect.is_some()
            })
            && self.reconnected_with_the_same_keys(lost, resend_by)
            && started.elapsed() < lost.keys_last / 2
        {
            let cut = cut.clone();
            (outcome, sent) =
                self.send_once(request, Some(lost.keys), timeout, resend_by, deadline);
            let unanswered = match &outcome {
                Attempt::NeverSent(_) => true,
                Attempt::Sent(Err(refused)) => {
                    refused.has_reason(retry::TOO_MANY_KEYS)
                        || refused.has_reason(retry::ANSWER_NOT_KEPT)
                }
                Attempt::Sent(Ok(_)) => false,
            };
            if unanswered {
                return Attempt::Sent(Err(cut));
            }
        }
        outcome
    }

    fn reconnected_with_the_same_keys(&self, lost: Sent, by: Instant) -> bool {
        let mut state = lock(&self.inner.state);
        loop {
            if state.closed || state.keys != lost.keys {
                return false;
            }
            if state
                .connection
                .as_ref()
                .is_some_and(|connection| connection.generation != lost.generation)
            {
                return true;
            }
            let left = by.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            state = self
                .inner
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn send_once(
        &self,
        request: &Request<'_>,
        keys: Option<u64>,
        timeout: Duration,
        send_by: Instant,
        deadline: Instant,
    ) -> (Attempt, Option<Sent>) {
        let method = request.method;
        let Admitted {
            outgoing,
            id,
            answered,
            sent,
        } = match self.admit(request, keys, send_by) {
            Ok(admitted) => admitted,
            Err(error) => return (Attempt::NeverSent(error), None),
        };
        let text = request.text(&id, sent.revision);
        let queued = outgoing.send(Outgoing::Request {
            text,
            secret: retry::carries_a_secret(method),
        });
        if queued.is_err() {
            lock(&self.inner.state).pending.remove(&id);
            self.inner.changed.notify_all();
            let cut = LinkError::transport(
                DISCONNECTED,
                format!("{method} could not be sent: the connection was cut"),
            );
            return (Attempt::Sent(Err(cut)), Some(sent));
        }
        let waited = answered.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        if let Some(pending) = lock(&self.inner.state).pending.get_mut(&id) {
            pending.waiter = None;
        }
        let reply = waited.unwrap_or_else(|_| {
            Err(LinkError::transport(
                TIMED_OUT,
                format!(
                    "the Paneflow server did not answer {method} within {} ms",
                    timeout.as_millis()
                ),
            ))
        });
        (Attempt::Sent(reply), Some(sent))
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

    pub fn follow_once_placed(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, LinkError> {
        ask_until_placed(timeout, LinkError::is_caller_undecided, |_| {
            self.follow(method, params.clone())
        })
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
        state.retry_at = None;
        if let Some(connection) = state.connection.take() {
            close_after_what_waits(&connection.outgoing);
            connection.peer.break_off();
        }
        for waiter in state
            .pending
            .drain()
            .filter_map(|(_, request)| request.waiter)
        {
            let _ = waiter.try_send(Err(LinkError::transport(
                DISCONNECTED,
                "the link is closed",
            )));
        }
        self.inner.changed.notify_all();
        drop(state);
        self.tell_every_watcher(&|| News::Lost);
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

fn close_after_what_waits(outgoing: &Sender<Outgoing>) {
    let (written, closed) = sync_channel(1);
    if outgoing.send(Outgoing::Close { written }).is_ok() {
        let _ = closed.recv_timeout(CLOSE_DEADLINE);
    }
}

pub fn ask_until_placed<T, E>(
    timeout: Duration,
    is_undecided: impl Fn(&E) -> bool,
    mut ask: impl FnMut(Duration) -> Result<T, E>,
) -> Result<T, E> {
    let deadline = Instant::now() + timeout;
    let ask_again_by = deadline - RESEND_ANSWER_MARGIN.min(timeout / 2);
    let mut pause = REFUSED_FIRST_PAUSE;
    loop {
        match ask(deadline.saturating_duration_since(Instant::now())) {
            Err(refused) if is_undecided(&refused) && Instant::now() + pause < ask_again_by => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(REFUSED_PAUSE_CEILING);
            }
            answer => return answer,
        }
    }
}

fn resend_while_refused(
    send_by: Instant,
    resend_by: Instant,
    now: impl Fn() -> Instant,
    sleep: impl Fn(Duration),
    mut attempt: impl FnMut(Instant) -> Attempt,
) -> Reply {
    let mut pause = REFUSED_FIRST_PAUSE;
    let mut outcome = attempt(send_by);
    loop {
        let refused = match outcome {
            Attempt::Sent(Err(refused)) if refused.is_capacity_refusal() => refused,
            Attempt::Sent(reply) => return reply,
            Attempt::NeverSent(error) => return Err(error),
        };
        if resend_by.saturating_duration_since(now()) <= pause {
            return Err(refused);
        }
        sleep(pause);
        if now() >= resend_by {
            return Err(refused);
        }
        pause = (pause * 2).min(REFUSED_PAUSE_CEILING);
        outcome = match attempt(resend_by) {
            Attempt::NeverSent(error) if error.is_timeout() => return Err(refused),
            outcome => outcome,
        };
    }
}

struct WeakLink(std::sync::Weak<Inner>);

impl WeakLink {
    fn upgrade(&self) -> Option<Link> {
        self.0.upgrade().map(|inner| Link { inner })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_api::history::Revision;

    fn writer_nobody_reads(
        server: &SignsOfLife,
    ) -> (Sender<Outgoing>, Peer, Receiver<crate::Duplex>) {
        let endpoint = crate::common::endpoint();
        let (accepted, far) = channel();
        let accepted = Mutex::new(accepted);
        crate::common::listen(&endpoint.path, move |stream| {
            let _ = lock(&accepted).send(crate::Duplex::accepted(stream, Vec::new()).expect("far"));
        });
        let (_, send) = crate::Duplex::connect(&endpoint.path, OPEN_DEADLINE)
            .expect("near")
            .split();
        let writer = MessageWriter::new(crate::ws::FrameWriter::new(send, true));
        let peer = writer.peer();
        let (outgoing, queued) = channel();
        let server = server.clone();
        std::thread::spawn(move || {
            write_in_turn(writer, queued, server, Duration::from_secs(1));
        });
        outgoing
            .send(Outgoing::Request {
                text: "x".repeat(2 * 1024 * 1024),
                secret: true,
            })
            .expect("queued");
        (outgoing, peer, far)
    }

    #[test]
    fn a_request_waits_for_a_server_that_reads_later_but_shows_it_is_there() {
        let server = SignsOfLife::default();
        let (_outgoing, peer, far) = writer_nobody_reads(&server);
        let far = far.recv_timeout(OPEN_DEADLINE).expect("accepted");
        for _ in 0..80 {
            server.heard();
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!peer.is_broken());
        let (recv, _send) = far.split();
        let mut reader = MessageReader::new(crate::ws::FrameReader::new(recv, true));
        let read = reader.read(usize::MAX / 2, Instant::now() + crate::common::TIMEOUT);
        assert!(matches!(
            read,
            Ok(MessageRead::Message(Message::Text(text))) if text.len() == 2 * 1024 * 1024
        ));
    }

    #[test]
    fn a_request_to_a_server_that_went_silent_cuts_the_connection() {
        let server = SignsOfLife::default();
        server.heard();
        let (_outgoing, peer, _far) = writer_nobody_reads(&server);
        crate::common::wait_until("the connection is cut", || peer.is_broken());
    }

    #[test]
    fn publishing_a_connection_queues_connected_before_a_call_can_report_its_revision() {
        let server = crate::common::serve_api(
            crate::ControlLimits::default(),
            History::new(1, 1, vec![]).expect("revision one"),
        );
        let mut hello = LinkHello::new("app", "test", "1");
        hello.history = History::new(
            1,
            1,
            vec![Revision {
                added_methods: &["demo.newer"],
                ..Revision::new(2)
            }],
        )
        .expect("test revisions");
        let (link, events) =
            Link::open_with_channel(server.path(), hello).expect("initial connection");
        assert!(matches!(
            events.recv_timeout(OPEN_DEADLINE).expect("connected"),
            LinkEvent::Connected { .. }
        ));
        let connection = lock(&link.inner.state)
            .connection
            .take()
            .expect("live connection");
        let client_id = link.client_id();
        link.publish_connection(
            connection.outgoing,
            connection.peer,
            (connection.revision, connection.admits, false),
            client_id.clone(),
            String::new(),
            true,
        );
        assert_eq!(
            link.call_if_supported("demo.newer", Value::Null, OPEN_DEADLINE)
                .expect("an optional method can be absent"),
            None
        );
        assert_eq!(link.requests_sent(), 0);
        let refused = link
            .call("demo.newer", Value::Null, OPEN_DEADLINE)
            .expect_err("requires revision two");
        assert_eq!(refused.code, "revision_too_low");
        assert_eq!(
            events.recv_timeout(OPEN_DEADLINE).expect("first event"),
            LinkEvent::Connected {
                client_id,
                resumed: true,
                revision: 1,
            }
        );
        assert_eq!(
            events.recv_timeout(OPEN_DEADLINE).expect("second event"),
            LinkEvent::RevisionTooLow { required: 2 }
        );
        assert!(
            events.try_recv().is_err(),
            "only the explicit call requests an update"
        );
        link.close();
    }

    #[test]
    fn a_cut_link_leads_to_the_last_link_that_took_over() {
        let server = crate::common::serve_api(crate::ControlLimits::default(), History::shipped());
        let open = || {
            Link::open_with_channel(server.path(), LinkHello::new("app", "successor", "1"))
                .expect("a connection")
                .0
        };
        let (first, second, third) = (open(), open(), open());
        assert!(first.successor().is_none());
        assert_eq!(first.latest().identity(), first.identity());

        first.close();
        assert!(first.latest().is_closed());
        first.hand_over_to(&second);
        assert_eq!(first.latest().identity(), second.identity());
        assert!(!first.latest().is_closed());

        second.close();
        second.hand_over_to(&third);
        third.hand_over_to(&first);
        for link in [&first, &second, &third] {
            assert_eq!(link.latest().identity(), third.identity());
        }
        assert!(third.successor().is_none(), "a link never follows itself");
        third.close();
    }

    struct Carried(
        crate::Peer,
        Mutex<crate::transport::RecvHalf>,
        Mutex<crate::transport::SendHalf>,
    );

    impl crate::transport::RemoteStream for Carried {
        fn recv(&self, buffer: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
            lock(&self.1).recv(buffer, Instant::now() + timeout)
        }

        fn send_all(&self, payload: &[u8], timeout: Duration) -> std::io::Result<()> {
            lock(&self.2).send_all(payload, timeout)
        }

        fn break_off(&self) {
            self.0.break_off();
        }
    }

    #[test]
    fn a_reconnecting_link_names_the_server_that_refuses_it_until_another_answers() {
        use paneflow_api::history::API_REVISION;

        let usual = crate::common::serve_api(crate::ControlLimits::default(), History::shipped());
        let first = API_REVISION + 1;
        let newer = History::new(first, first, vec![]).unwrap();
        let newer = crate::common::serve_api(crate::ControlLimits::default(), newer);
        let paths = [usual.path().to_path_buf(), newer.path().to_path_buf()];
        let reached = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let dialed = Arc::clone(&reached);
        let endpoint = Endpoint::remote("lab", move |timeout| {
            let duplex = crate::Duplex::connect(&paths[dialed.load(Ordering::Acquire)], timeout)?;
            let peer = duplex.peer();
            let (reader, writer) = duplex.split();
            Ok(Carried(peer, Mutex::new(reader), Mutex::new(writer)))
        })
        .unwrap();
        let link = Link::open(endpoint, LinkHello::new("app", "refused", "1"), |_, _| {}).unwrap();
        assert!(link.refusal_while_reconnecting().is_none());
        reached.store(1, Ordering::Release);
        link.drop_connection_for_test();
        crate::common::wait_until("the newer server refuses", || {
            link.refusal_while_reconnecting()
                .is_some_and(|refusal| refusal.code == NO_COMMON_REVISION)
        });
        assert!(link.is_reconnecting());
        reached.store(0, Ordering::Release);
        crate::common::wait_until("the usual server answers", || link.is_connected());
        assert!(link.refusal_while_reconnecting().is_none());
        link.close();
        assert!(!link.is_reconnecting());
    }

    #[test]
    fn a_listening_watcher_hears_every_event_of_its_key_and_the_loss_of_the_link() {
        let server = crate::common::serve_api(crate::ControlLimits::default(), History::shipped());
        let (link, _events) =
            Link::open_with_channel(server.path(), LinkHello::new("app", "listen", "1"))
                .expect("initial connection");
        let (heard, news) = channel();
        let _watch = link.watch_with("surface_event", "session", json!("mine"), move |news| {
            let _ = heard.send(match news {
                News::Event(event) => event["type"].to_string(),
                News::Connected => "connected".to_string(),
                News::Lost => "lost".to_string(),
            });
        });
        let event = |session: &str, kind: &str| json!({"type":"event","payload":{"type":"surface_event","payload":{"session":session,"type":kind}}});
        link.deliver(event("mine", "bell"));
        link.deliver(event("other", "bell"));
        link.deliver(event("mine", "copy"));
        link.close();
        let next = || news.recv_timeout(OPEN_DEADLINE).expect("news of the link");
        assert_eq!([next(), next()], ["\"bell\"", "\"copy\""]);
        assert_eq!(next(), "lost");
    }

    #[test]
    fn a_watcher_keeps_only_the_latest_event_of_its_key_until_it_hangs_up() {
        let server = crate::common::serve_api(crate::ControlLimits::default(), History::shipped());
        let (link, events) =
            Link::open_with_channel(server.path(), LinkHello::new("app", "watch", "1"))
                .expect("initial connection");
        let mine = link.watch("surface_owner_changed", "session", json!("mine"));
        let ignored = link.watch("surface_owner_changed", "session", json!("mine"));
        drop(ignored);
        assert_eq!(
            lock(&link.inner.watchers).len(),
            1,
            "a watcher that hangs up is forgotten at once"
        );
        let event = |event_type: &str, session: &str, owner: u32| json!({"type":"event","payload":{"type":event_type,"payload":{"session":session,"owner":owner}}});
        link.deliver(event("surface_owner_changed", "mine", 1));
        for owner in 0..1000 {
            link.deliver(event("surface_owner_changed", "other", owner));
        }
        link.deliver(event("workspace_view_changed", "mine", 2));
        assert_eq!(
            mine.take(),
            Some(json!({"session":"mine","owner":1})),
            "only the watched session's events count"
        );
        assert_eq!(mine.take(), None, "nothing new arrived since");
        link.deliver(event("surface_owner_changed", "mine", 3));
        link.deliver(event("surface_owner_changed", "mine", 4));
        assert_eq!(
            mine.take(),
            Some(json!({"session":"mine","owner":4})),
            "a watcher keeps only the latest change"
        );
        let handled = std::iter::from_fn(|| events.recv_timeout(OPEN_DEADLINE).ok())
            .filter(|event| matches!(event, LinkEvent::Event { .. }))
            .take(1004)
            .count();
        assert_eq!(handled, 1004, "the handler still sees every event");
        drop(mine);
        assert!(lock(&link.inner.watchers).is_empty());
        link.close();
    }

    fn refused_for_capacity() -> LinkError {
        LinkError::of_response(&json!({
            "code": "refused",
            "message": "too many pending requests",
            "data": {"reason": REASON_BUSY},
        }))
    }

    fn resend_on_a_scripted_clock(
        overrun: Duration,
        outcomes: impl IntoIterator<Item = Attempt>,
    ) -> (Reply, usize) {
        let start = Instant::now();
        let clock = std::cell::Cell::new(start);
        let mut outcomes = outcomes.into_iter();
        let mut attempts = 0;
        let reply = resend_while_refused(
            start + Duration::from_secs(2),
            start + Duration::from_secs(1),
            || clock.get(),
            |pause| clock.set(clock.get() + pause + overrun),
            |_| {
                attempts += 1;
                outcomes.next().expect("one attempt too many")
            },
        );
        (reply, attempts)
    }

    #[test]
    fn a_pause_that_overruns_the_resend_window_returns_the_refusal_without_sending_again() {
        let (reply, attempts) = resend_on_a_scripted_clock(
            Duration::from_secs(1),
            [Attempt::Sent(Err(refused_for_capacity()))],
        );
        assert_eq!(reply, Err(refused_for_capacity()));
        assert_eq!(attempts, 1);
    }

    #[test]
    fn a_refused_call_that_never_finds_room_to_go_again_returns_the_refusal() {
        let (reply, attempts) = resend_on_a_scripted_clock(
            Duration::ZERO,
            [
                Attempt::Sent(Err(refused_for_capacity())),
                Attempt::NeverSent(LinkError::transport(TIMED_OUT, "no room")),
            ],
        );
        assert_eq!(reply, Err(refused_for_capacity()));
        assert_eq!(attempts, 2);
    }

    #[test]
    fn a_call_sent_again_without_an_answer_returns_the_timeout() {
        let unanswered = LinkError::transport(TIMED_OUT, "no answer");
        let (reply, attempts) = resend_on_a_scripted_clock(
            Duration::ZERO,
            [
                Attempt::Sent(Err(refused_for_capacity())),
                Attempt::Sent(Err(unanswered.clone())),
            ],
        );
        assert_eq!(reply, Err(unanswered));
        assert_eq!(attempts, 2);
    }

    #[test]
    fn a_caller_that_finds_room_waits_behind_the_callers_already_waiting() {
        let server = crate::common::serve_api(
            crate::ControlLimits {
                max_pending_requests: 1,
                ..crate::ControlLimits::default()
            },
            History::shipped(),
        );
        let link = Link::open(server.path(), LinkHello::new("app", "fifo", "1"), |_, _| {})
            .expect("initial connection");
        lock(&link.inner.state).pending.insert(
            "held".into(),
            Pending {
                waiter: None,
                bytes: 0,
            },
        );
        let request = |method| Request {
            method,
            payload: Value::Null,
            encoded: String::new(),
            key: None,
            required: 0,
            forwarded_for: None,
            waits_for_a_connection: true,
        };
        let first = {
            let link = link.clone();
            std::thread::spawn(move || {
                link.admit(&request("first"), None, Instant::now() + OPEN_DEADLINE)
                    .map(|admitted| admitted.id)
            })
        };
        let queued_by = Instant::now() + OPEN_DEADLINE;
        while lock(&link.inner.state).queue.is_empty() {
            assert!(Instant::now() < queued_by, "the first caller never queued");
            std::thread::sleep(Duration::from_millis(5));
        }
        lock(&link.inner.state).pending.remove("held");
        let second = link.admit(&request("second"), None, Instant::now());
        assert!(
            second.is_err(),
            "the second caller took the room the first caller waited for"
        );
        let first = first.join().expect("the first caller").expect("admitted");
        assert!(lock(&link.inner.state).pending.contains_key(&first));
        link.close();
    }

    #[test]
    fn a_creation_is_not_sent_again_to_a_server_that_forgot_its_key() {
        let server = crate::common::default_server();
        let link = Link::open(
            server.path(),
            LinkHello::new("app", "forgotten", "1"),
            |_, _| {},
        )
        .expect("initial connection");
        let creation = {
            let link = link.clone();
            std::thread::spawn(move || {
                link.call(
                    "workspace.create",
                    serde_json::json!({"name": "slow"}),
                    OPEN_DEADLINE,
                )
            })
        };
        let created = || {
            server
                .probe
                .created
                .load(std::sync::atomic::Ordering::SeqCst)
        };
        crate::common::wait_until("the creation runs", || created() == 1);
        let outgoing = lock(&link.inner.state)
            .connection
            .as_ref()
            .map(|connection| connection.outgoing.clone())
            .expect("live connection");
        close_after_what_waits(&outgoing);
        let lost = creation
            .join()
            .expect("the caller")
            .expect_err("the answer was lost");
        assert_eq!(lost.code, DISCONNECTED);
        server.probe.open("slow");
        link.call("echo", serde_json::json!({}), OPEN_DEADLINE)
            .expect("the link is back");
        assert_eq!(created(), 1);
        link.close();
    }
}
