use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use base64::Engine as _;
use paneflow_api::history::{
    ErrorMessage, EventMessage, History, Layouts, REMOTE_SURFACES_REVISION, RETRY_KEYS_REVISION,
};
use paneflow_api::methods::events::EventDropped;
use paneflow_api::methods::host::IssuedTicket;
use serde::de::{DeserializeOwned, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::bytes::StreamMemory;
use crate::departure::Departure;
use crate::error::{ApiError, ErrorCode};
use crate::http::{FrontDoor, FrontDoorLimits, Post, Reply, Upgrade, error_body};
use crate::memory::{
    Body, Memory, MemoryLimits, NotUnfolded, Share, Ticket, Unfolding, Waits, Wake, unfolded_size,
};
use crate::pool::{CallLimits, Job, Kind, Pool};
use crate::retry::{NotRun, RetryBook, RetryKey, RetryLimits};
use crate::transport::{Peer, RecvHalf, is_timeout};
use crate::ws::{Message, MessageRead, MessageReader, MessageWriter, Within, WsError};

pub const CONTROL_PATH: &str = "/api/control";
pub const CALL_PATH: &str = "/api/call";
pub const CONTROL_SUBPROTOCOL: &str = "paneflow.control.v1";

pub const CLOSE_NORMAL: u16 = 1000;
pub const CLOSE_GOING_AWAY: u16 = 1001;
pub const CLOSE_PROTOCOL: u16 = 1002;
pub const CLOSE_UNSUPPORTED: u16 = 1003;
pub const CLOSE_INVALID_DATA: u16 = 1007;
pub const CLOSE_POLICY: u16 = 1008;
pub const CLOSE_TOO_LARGE: u16 = 1009;

pub const BACKLOG_EXCEEDED: &str = "event backlog exceeded";
pub const KEEPALIVE_TIMEOUT: &str = "keepalive timeout";
pub const PROTOCOL_ERROR: &str = "protocol error";
pub use paneflow_api::methods::events::EVENT_DROPPED;
pub const REASON_BUSY: &str = "busy";
pub const REASON_CONTROL_PENDING: &str = "control_pending";

const FIELD_BYTES: usize = 256;
const TOKEN_BYTES: usize = 32;
const CLOSE_REASON_BYTES: usize = 123;
const LINGER_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlLimits {
    pub hello_bytes: usize,
    pub hello_deadline: Duration,
    pub max_message_bytes: usize,
    pub event_backlog_bytes: usize,
    pub ping_interval: Duration,
    pub pong_timeout: Duration,
    pub missed_pings: u32,
    pub reconnect_grace: Duration,
    pub write_deadline: Duration,
    pub close_linger: Duration,
    pub read_slice: Duration,
    pub paused_read_sign_of_life: Duration,
    pub calls_at_once: usize,
    pub max_pending_requests: usize,
    pub max_pending_bytes: usize,
    pub read_ahead_bytes: usize,
    pub retry_key_lifetime: Duration,
    pub max_retry_keys_per_client: usize,
    pub max_retry_keys: usize,
    pub max_retry_bytes_per_client: usize,
    pub max_retry_bytes: usize,
}

pub const PENDING_REQUESTS_WHEN_UNSTATED: usize = 64;
const FEWEST_CALLS_AT_ONCE: usize = 8;
const WAITING_REQUEST_COST: usize = 512;
const CALLS_AHEAD: usize = 8;
const CALLER_CHECK: Duration = Duration::from_millis(100);
const HELLOS_AT_ONCE: usize = 32;
const COPIES_WHILE_READING: usize = 2;
const MAX_RETIRED_TOKENS: usize = 1024;

impl Default for ControlLimits {
    fn default() -> Self {
        Self {
            hello_bytes: 512,
            hello_deadline: Duration::from_secs(5),
            max_message_bytes: 1024 * 1024,
            event_backlog_bytes: 8 * 1024 * 1024,
            ping_interval: Duration::from_secs(120),
            pong_timeout: Duration::from_secs(60),
            missed_pings: 3,
            reconnect_grace: Duration::from_secs(60),
            write_deadline: Duration::from_secs(60),
            close_linger: Duration::from_secs(2),
            read_slice: Duration::from_secs(1),
            paused_read_sign_of_life: Duration::from_secs(5),
            calls_at_once: std::thread::available_parallelism()
                .map_or(FEWEST_CALLS_AT_ONCE, usize::from)
                .max(FEWEST_CALLS_AT_ONCE),
            max_pending_requests: 512,
            max_pending_bytes: 8 * 1024 * 1024,
            read_ahead_bytes: 9 * 1024 * 1024,
            retry_key_lifetime: Duration::from_secs(600),
            max_retry_keys_per_client: 1024,
            max_retry_keys: 8 * 1024,
            max_retry_bytes_per_client: 4 * 1024 * 1024,
            max_retry_bytes: 32 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actions: Option<Vec<String>>,
}

fn clipped(field: Option<String>) -> Option<String> {
    field.map(|mut text| {
        if text.len() > FIELD_BYTES {
            let mut end = FIELD_BYTES;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        text
    })
}

impl ClientInfo {
    fn clipped(self) -> Self {
        Self {
            kind: self.kind,
            platform: self.platform,
            name: clipped(self.name),
            version: clipped(self.version),
            label: self.label,
            actions: self.actions,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
struct Hello {
    #[serde(default)]
    reconnect_token: Option<String>,
    #[serde(default)]
    client: Option<ClientInfo>,
    #[serde(default)]
    api_revision: u32,
    #[serde(default)]
    api_min_revision: u32,
}

pub struct Call<'a, P> {
    pub client_id: &'a str,
    pub principal: &'a P,
    pub method: &'a str,
    pub payload: Value,
    pub revision: u32,
    pub ordered_after: Option<&'a str>,
    pub forwarded: Option<&'a Forwarded>,
}

const CLIENT_ID_BYTES: usize = 128;

#[derive(Debug, Default)]
pub struct Forwarded {
    client: String,
    issued: Mutex<Vec<IssuedTicket>>,
}

impl Forwarded {
    pub fn named(client: &str) -> Option<Self> {
        let valid = !client.is_empty()
            && client.len() <= CLIENT_ID_BYTES
            && client
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_:.".contains(&byte));
        valid.then(|| Self {
            client: client.to_owned(),
            issued: Mutex::default(),
        })
    }

    pub fn client(&self) -> &str {
        &self.client
    }

    pub fn issued(&self, ticket: IssuedTicket) {
        lock(&self.issued).push(ticket);
    }

    fn take_issued(&self) -> Vec<IssuedTicket> {
        std::mem::take(&mut lock(&self.issued))
    }
}

fn forwarded_in(named: Option<&RawValue>) -> Result<Option<Forwarded>, ApiError> {
    let Some(raw) = named.filter(|raw| raw.get() != "null") else {
        return Ok(None);
    };
    serde_json::from_str::<String>(raw.get())
        .ok()
        .and_then(|client| Forwarded::named(&client))
        .map(Some)
        .ok_or_else(|| ApiError::new(ErrorCode::BadRequest, "forwarded_for is not a client ID"))
}

pub trait Service: Send + Sync + 'static {
    type Principal: Send + Sync + 'static;

    fn admit(&self, peer: &Peer, client: Option<&ClientInfo>) -> Self::Principal;

    fn caller_key(&self, principal: &Self::Principal) -> String;

    fn ordered(&self, method: &str) -> bool;

    fn goes_first(&self, method: &str) -> bool {
        paneflow_api::retry::goes_first(method) && !self.ordered(method)
    }

    fn call(&self, call: Call<'_, Self::Principal>) -> Result<Value, ApiError>;

    fn client_identity(&self, _principal: &Self::Principal) -> Option<Value> {
        None
    }

    fn client_pid(&self, _principal: &Self::Principal) -> Option<u32> {
        None
    }

    fn client_connected(
        &self,
        _client_id: &str,
        _principal: &Arc<Self::Principal>,
        _card: &ClientCard,
    ) {
    }

    fn client_ended(&self, _client_id: &str) {}

    fn client_dropped(&self, _client_id: &str) {}

    fn client_resumed(&self, _client_id: &str) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Queued { seq: u64 },
    Dropped { seq: u64 },
    TooLarge { size: usize, limit: usize },
    Hidden,
    Closed,
    NoClient,
}

trait Held: Send {}

struct Answer {
    text: String,
    secret: bool,
    held: Box<dyn Held>,
}

enum Outgoing {
    Event { text: String, secret: bool },
    Answer(Answer),
    Pong(Vec<u8>),
    Close(u16, String),
}

impl Outgoing {
    fn weight(&self) -> usize {
        match self {
            Self::Event { text, .. } => text.len(),
            Self::Answer(_) => 0,
            Self::Pong(payload) => payload.len(),
            Self::Close(_, reason) => reason.len(),
        }
    }
}

#[derive(Default)]
struct OutboxState {
    queue: VecDeque<Outgoing>,
    queued_bytes: usize,
    answer_bytes: usize,
    last_seq: u64,
    closing: bool,
    pongs_heard: u64,
    reader_done: bool,
}

pub struct Outbox {
    state: Mutex<OutboxState>,
    signal: Condvar,
    revision: u32,
    max_message: usize,
    backlog: usize,
    max_answer_bytes: usize,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn body_of(event: &EventMessage) -> String {
    json!({"type": event.kind, "payload": event.payload}).to_string()
}

fn message_of(seq: u64, body: &str) -> String {
    format!(r#"{{"type":"event","seq":{seq},"payload":{body}}}"#)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Carries {
    News,
    Request,
}

impl Outbox {
    fn new(revision: u32, limits: &ControlLimits) -> Self {
        Self {
            state: Mutex::new(OutboxState::default()),
            signal: Condvar::new(),
            revision,
            max_message: limits.max_message_bytes,
            backlog: limits.event_backlog_bytes,
            max_answer_bytes: limits.max_pending_bytes,
        }
    }

    fn last_seq(&self) -> u64 {
        lock(&self.state).last_seq
    }

    fn is_closing(&self) -> bool {
        lock(&self.state).closing
    }

    fn push(&self, item: Outgoing) {
        let mut state = lock(&self.state);
        if state.closing {
            return;
        }
        if state.queued_bytes + item.weight() > self.backlog {
            let unsent = self.close_with(&mut state, CLOSE_POLICY, BACKLOG_EXCEEDED);
            drop(state);
            drop(unsent);
            return;
        }
        state.queued_bytes += item.weight();
        state.queue.push_back(item);
        self.signal.notify_all();
    }

    fn answer(&self, answer: Answer) {
        let size = answer.text.len();
        let mut state = lock(&self.state);
        while !state.closing
            && state.answer_bytes > 0
            && state.answer_bytes + size > self.max_answer_bytes
        {
            state = self
                .signal
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        if state.closing {
            return;
        }
        state.answer_bytes += size;
        state.queue.push_back(Outgoing::Answer(answer));
        self.signal.notify_all();
    }

    fn answer_written(&self, size: usize) {
        lock(&self.state).answer_bytes -= size;
        self.signal.notify_all();
    }

    #[must_use]
    fn close_with(&self, state: &mut OutboxState, code: u16, reason: &str) -> VecDeque<Outgoing> {
        state.closing = true;
        state.queued_bytes = 0;
        let unsent = std::mem::take(&mut state.queue);
        state
            .queue
            .push_back(Outgoing::Close(code, reason.to_string()));
        self.signal.notify_all();
        unsent
    }

    fn close(&self, code: u16, reason: &str) {
        let mut state = lock(&self.state);
        if state.closing {
            return;
        }
        let unsent = self.close_with(&mut state, code, reason);
        drop(state);
        drop(unsent);
    }

    fn writer_finished(&self) {
        let mut state = lock(&self.state);
        state.closing = true;
        let unsent = std::mem::take(&mut state.queue);
        self.signal.notify_all();
        drop(state);
        drop(unsent);
    }

    fn pong_heard(&self) {
        lock(&self.state).pongs_heard += 1;
        self.signal.notify_all();
    }

    fn reader_finished(&self) {
        lock(&self.state).reader_done = true;
        self.signal.notify_all();
    }

    fn wait_reader(&self, linger: Duration) {
        let deadline = Instant::now() + linger;
        let mut state = lock(&self.state);
        while !state.reader_done {
            let now = Instant::now();
            if now >= deadline {
                return;
            }
            state = self
                .signal
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn publish(
        &self,
        history: &History,
        layouts: &Layouts,
        event: EventMessage,
        carries: Carries,
    ) -> Delivery {
        let untranslated = EventDropped::of(&event.kind, &event.payload);
        let Some(event) = history.down_event(layouts, self.revision, event) else {
            return Delivery::Hidden;
        };
        let secret = paneflow_api::retry::carries_a_secret(&event.kind);
        let body = body_of(&event);
        let mut state = lock(&self.state);
        if state.closing {
            return Delivery::Closed;
        }
        let seq = state.last_seq + 1;
        let mut text = message_of(seq, &body);
        let dropped = text.len() > self.max_message;
        if dropped && carries == Carries::Request {
            return Delivery::TooLarge {
                size: text.len(),
                limit: self.max_message,
            };
        }
        if dropped {
            let notice = EventMessage {
                kind: EVENT_DROPPED.to_string(),
                payload: json!(EventDropped {
                    size: body.len() as u64,
                    ..untranslated
                }),
            };
            let Some(notice) = history.down_event(layouts, self.revision, notice) else {
                return Delivery::Hidden;
            };
            text = message_of(seq, &body_of(&notice));
        }
        if state.queued_bytes + text.len() > self.backlog {
            let unsent = self.close_with(&mut state, CLOSE_POLICY, BACKLOG_EXCEEDED);
            drop(state);
            drop(unsent);
            return Delivery::Closed;
        }
        state.last_seq = seq;
        state.queued_bytes += text.len();
        state.queue.push_back(Outgoing::Event { text, secret });
        self.signal.notify_all();
        if dropped {
            Delivery::Dropped { seq }
        } else {
            Delivery::Queued { seq }
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClientCard {
    pub info: Option<ClientInfo>,
    pub pid: Option<u32>,
    pub identity: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedClient {
    pub client_id: String,
    pub card: ClientCard,
}

struct Connected {
    outbox: Arc<Outbox>,
    card: ClientCard,
    opened: u64,
}

pub type LayoutSource = Box<dyn Fn() -> Layouts + Send + Sync>;

pub type EventCheck = fn(&str, &Value) -> Result<(), String>;

pub struct Hub {
    history: History,
    check: EventCheck,
    layouts: OnceLock<LayoutSource>,
    outboxes: Mutex<HashMap<String, Connected>>,
    openings: AtomicU64,
    memory: Memory,
    pool: Arc<Pool>,
    hellos: Hellos,
}

#[derive(Default)]
struct Hellos {
    next: AtomicU64,
    waiting: Mutex<VecDeque<(u64, Peer)>>,
}

struct SayingHello<'a> {
    hellos: &'a Hellos,
    number: u64,
}

impl Hellos {
    fn enter(&self, peer: &Peer) -> SayingHello<'_> {
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        let crowded_out = {
            let mut waiting = lock(&self.waiting);
            waiting.push_back((number, peer.clone()));
            (waiting.len() > HELLOS_AT_ONCE)
                .then(|| waiting.pop_front())
                .flatten()
        };
        if let Some((_, slowest)) = crowded_out {
            slowest.break_off();
        }
        SayingHello {
            hellos: self,
            number,
        }
    }
}

impl Drop for SayingHello<'_> {
    fn drop(&mut self) {
        lock(&self.hellos.waiting).retain(|(number, _)| *number != self.number);
    }
}

impl Hub {
    pub fn new(history: History, check: EventCheck) -> Arc<Self> {
        Self::holding_at_most(MemoryLimits::default(), history, check)
    }

    pub fn holding_at_most(memory: MemoryLimits, history: History, check: EventCheck) -> Arc<Self> {
        Self::within(memory, CallLimits::default(), history, check)
    }

    pub fn within(
        memory: MemoryLimits,
        calls: CallLimits,
        history: History,
        check: EventCheck,
    ) -> Arc<Self> {
        Arc::new(Self {
            memory: Memory::new(memory),
            pool: Pool::new(calls),
            hellos: Hellos::default(),
            history,
            check,
            layouts: OnceLock::new(),
            outboxes: Mutex::new(HashMap::new()),
            openings: AtomicU64::new(0),
        })
    }

    pub(crate) fn room_for_a_body(&self, bytes: usize) -> Body {
        self.memory.room_for_a_body(bytes)
    }

    pub fn stream_memory(&self) -> &Arc<StreamMemory> {
        &self.memory.streams
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    pub fn read_layouts_from(&self, source: LayoutSource) {
        let _ = self.layouts.set(source);
    }

    fn layouts_for(&self, revision: u32) -> Layouts {
        self.layouts
            .get()
            .filter(|_| self.history.translates(revision))
            .map(|read| read())
            .unwrap_or_default()
    }

    fn assert_declared(&self, event_type: &str, payload: &Value) {
        debug_assert_eq!(
            (self.check)(event_type, payload),
            Ok(()),
            "the server sent an event its help does not describe"
        );
    }

    pub fn publish(&self, client_id: &str, event_type: &str, payload: Value) -> Delivery {
        self.publish_at(client_id, event_type, payload, None)
    }

    pub fn request(&self, client_id: &str, event_type: &str, payload: Value) -> Delivery {
        self.send(client_id, event_type, payload, None, Carries::Request)
    }

    pub fn publish_at(
        &self,
        client_id: &str,
        event_type: &str,
        payload: Value,
        layouts: Option<Layouts>,
    ) -> Delivery {
        self.send(client_id, event_type, payload, layouts, Carries::News)
    }

    fn send(
        &self,
        client_id: &str,
        event_type: &str,
        payload: Value,
        layouts: Option<Layouts>,
        carries: Carries,
    ) -> Delivery {
        self.assert_declared(event_type, &payload);
        let outbox = lock(&self.outboxes)
            .get(client_id)
            .map(|connected| Arc::clone(&connected.outbox));
        match outbox {
            Some(outbox) => outbox.publish(
                &self.history,
                &layouts.unwrap_or_else(|| self.layouts_for(outbox.revision)),
                EventMessage {
                    kind: event_type.to_string(),
                    payload,
                },
                carries,
            ),
            None => Delivery::NoClient,
        }
    }

    pub fn broadcast(&self, event_type: &str, payload: &Value) -> usize {
        self.assert_declared(event_type, payload);
        let outboxes: Vec<Arc<Outbox>> = lock(&self.outboxes)
            .values()
            .map(|connected| Arc::clone(&connected.outbox))
            .collect();
        outboxes
            .iter()
            .filter(|outbox| {
                matches!(
                    outbox.publish(
                        &self.history,
                        &self.layouts_for(outbox.revision),
                        EventMessage {
                            kind: event_type.to_string(),
                            payload: payload.clone(),
                        },
                        Carries::News,
                    ),
                    Delivery::Queued { .. } | Delivery::Dropped { .. }
                )
            })
            .count()
    }

    pub fn close_clients(&self) {
        for connected in lock(&self.outboxes).values() {
            connected.outbox.close(CLOSE_GOING_AWAY, "server stopped");
        }
    }

    pub fn connected_clients(&self) -> Vec<String> {
        let mut clients: Vec<String> = lock(&self.outboxes).keys().cloned().collect();
        clients.sort();
        clients
    }

    pub fn clients(&self) -> Vec<ConnectedClient> {
        let mut clients: Vec<(u64, ConnectedClient)> = lock(&self.outboxes)
            .iter()
            .map(|(client_id, connected)| {
                (
                    connected.opened,
                    ConnectedClient {
                        client_id: client_id.clone(),
                        card: connected.card.clone(),
                    },
                )
            })
            .collect();
        clients.sort_by_key(|(opened, _)| *opened);
        clients.into_iter().map(|(_, client)| client).collect()
    }

    fn attach(&self, client_id: &str, outbox: Arc<Outbox>, card: ClientCard) {
        let opened = self.openings.fetch_add(1, Ordering::Relaxed);
        lock(&self.outboxes).insert(
            client_id.to_string(),
            Connected {
                outbox,
                card,
                opened,
            },
        );
    }

    fn detach(&self, client_id: &str, outbox: &Arc<Outbox>) {
        let mut outboxes = lock(&self.outboxes);
        if outboxes
            .get(client_id)
            .is_some_and(|current| Arc::ptr_eq(&current.outbox, outbox))
        {
            outboxes.remove(client_id);
        }
    }
}

struct Attempt {
    revision: u32,
    answer: Result<Value, ApiError>,
    translated: Option<Result<Value, ApiError>>,
}

fn kept_bytes(attempt: &Attempt) -> Option<usize> {
    let size = |answer: &Result<Value, ApiError>| match answer {
        Ok(result) => result.to_string().len(),
        Err(error) => {
            error.message.len() + error.data.as_ref().map_or(0, |data| data.to_string().len())
        }
    };
    let created = match &attempt.answer {
        Ok(_) => true,
        Err(error) => paneflow_api::retry::failed_after_creating(error.data.as_ref()),
    };
    created.then(|| size(&attempt.answer) + attempt.translated.as_ref().map_or(0, size))
}

fn not_run(reason: NotRun) -> ApiError {
    let (reason, message) = match reason {
        NotRun::TooManyKeys => (
            paneflow_api::retry::TOO_MANY_KEYS,
            "the server keeps no more idempotency keys for now, so it did not run this call; send it without a key, or later",
        ),
        NotRun::AnswerNotKept => (
            paneflow_api::retry::ANSWER_NOT_KEPT,
            "a call with this idempotency_key already ran, and its answer was too large to keep; read the state instead",
        ),
    };
    ApiError::new(ErrorCode::Refused, message).with_data(Some(json!({"reason": reason})))
}

struct RetiredToken {
    token: String,
    caller_key: String,
    retry_scope: String,
    retired_at: Instant,
}

struct ClientRecord {
    token: String,
    caller_key: String,
    retry_scope: String,
    generation: u64,
    live: Option<Peer>,
    detached_at: Option<Instant>,
}

#[derive(Default)]
struct Clients {
    known: HashMap<String, ClientRecord>,
    retired: VecDeque<RetiredToken>,
}

struct Opened {
    id: String,
    token: String,
    retry_scope: String,
    resumed: bool,
    keeps_retry_keys: bool,
    generation: u64,
}

fn new_token() -> String {
    let mut bytes = [0u8; TOKEN_BYTES];
    if let Err(error) = getrandom::fill(&mut bytes) {
        log::warn!("paneflow-wire: no randomness for a reconnect token: {error}");
        let fallback = uuid::Uuid::new_v4();
        bytes[..16].copy_from_slice(fallback.as_bytes());
        bytes[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn same_token(left: &str, right: &str) -> bool {
    left.len() == right.len()
        && left
            .bytes()
            .zip(right.bytes())
            .fold(0u8, |differs, (a, b)| differs | (a ^ b))
            == 0
}

fn clip_reason(reason: &str) -> &str {
    let mut end = reason.len().min(CLOSE_REASON_BYTES);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    &reason[..end]
}

pub struct Api<S: Service> {
    service: Arc<S>,
    hub: Arc<Hub>,
    limits: ControlLimits,
    clients: Mutex<Clients>,
    generations: AtomicU64,
    sweeping: AtomicBool,
    retries: RetryBook<Attempt>,
}

struct Connection<S: Service> {
    api: Arc<Api<S>>,
    principal: Arc<S::Principal>,
    client_id: String,
    retry_scope: String,
    generation: u64,
    revision: u32,
    outbox: Arc<Outbox>,
    pending: Mutex<HashSet<String>>,
    in_flight: Mutex<InFlight<S>>,
    room: Condvar,
    departure: Arc<Departure>,
    cut: AtomicBool,
    last_ordered: Mutex<Option<String>>,
    owner: u64,
    waker: Weak<dyn Wake>,
}

impl<S: Service> Wake for Connection<S> {
    fn wake(&self) {
        drop(lock(&self.in_flight));
        self.room.notify_all();
    }
}

struct PendingCall<S: Service> {
    connection: Arc<Connection<S>>,
    id: String,
    held: usize,
}

impl<S: Service> PendingCall<S> {
    fn answer(
        &mut self,
        method: &str,
        request: Unparsed,
        forwarded: Result<Option<Forwarded>, ApiError>,
        kept: usize,
        seq: u64,
    ) -> String {
        let forwarded = match forwarded {
            Ok(forwarded) => forwarded,
            Err(error) => return error_response(&self.id, seq, &error),
        };
        let connection = Arc::clone(&self.connection);
        let (payload, _unfolding) = match connection.api.unfold(connection.owner, method, request) {
            Ok(unfolded) => unfolded,
            Err(error) => return error_response(&self.id, seq, &error),
        };
        self.holds_only(kept);
        connection.response(&self.id, method, payload, forwarded.as_ref(), seq)
    }

    fn holds_only(&mut self, bytes: usize) {
        let released = self.held.saturating_sub(bytes);
        self.held -= released;
        self.connection.release(released);
    }
}

impl<S: Service> Drop for PendingCall<S> {
    fn drop(&mut self) {
        lock(&self.connection.pending).remove(&self.id);
        self.holds_only(0);
    }
}

struct Envelope<'a> {
    kind: Option<&'a RawValue>,
    id: Option<&'a RawValue>,
    method: Option<&'a RawValue>,
    payload: Option<&'a RawValue>,
    api_revision: Option<&'a RawValue>,
    api_min_revision: Option<&'a RawValue>,
    forwarded_for: Option<&'a RawValue>,
}

#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "snake_case")]
enum EnvelopeField {
    Type,
    Id,
    Method,
    Payload,
    ApiRevision,
    ApiMinRevision,
    ForwardedFor,
    #[serde(other)]
    Other,
}

impl<'de: 'a, 'a> Deserialize<'de> for Envelope<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Fields;
        impl<'de> Visitor<'de> for Fields {
            type Value = Envelope<'de>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Envelope<'de>, A::Error> {
                let mut envelope = Envelope {
                    kind: None,
                    id: None,
                    method: None,
                    payload: None,
                    api_revision: None,
                    api_min_revision: None,
                    forwarded_for: None,
                };
                while let Some(field) = map.next_key()? {
                    let slot = match field {
                        EnvelopeField::Type => &mut envelope.kind,
                        EnvelopeField::Id => &mut envelope.id,
                        EnvelopeField::Method => &mut envelope.method,
                        EnvelopeField::Payload => &mut envelope.payload,
                        EnvelopeField::ApiRevision => &mut envelope.api_revision,
                        EnvelopeField::ApiMinRevision => &mut envelope.api_min_revision,
                        EnvelopeField::ForwardedFor => &mut envelope.forwarded_for,
                        EnvelopeField::Other => {
                            map.next_value::<IgnoredAny>()?;
                            continue;
                        }
                    };
                    *slot = Some(map.next_value()?);
                }
                Ok(envelope)
            }
        }
        deserializer.deserialize_map(Fields)
    }
}

fn read_as<T: DeserializeOwned>(raw: Option<&RawValue>) -> Option<T> {
    serde_json::from_str(raw?.get()).ok()
}

struct Unparsed {
    text: String,
    payload: std::ops::Range<usize>,
    cost: usize,
}

impl Unparsed {
    fn payload_of(payload: Option<&RawValue>, text: &str) -> (std::ops::Range<usize>, usize) {
        payload.map_or((0..0, 0), |payload| {
            let payload = payload.get();
            let start = payload.as_ptr() as usize - text.as_ptr() as usize;
            (start..start + payload.len(), unfolded_size(payload))
        })
    }

    fn json(&self) -> &str {
        &self.text[self.payload.clone()]
    }
}

type Start<S> = Box<dyn FnOnce(Room<S>) + Send>;

struct Waiting<S: Service> {
    bytes: usize,
    start: Start<S>,
}

struct InFlight<S: Service> {
    requests: usize,
    bytes: usize,
    waiting: VecDeque<Waiting<S>>,
    waiting_bytes: usize,
    starting: bool,
    ahead: usize,
    held: usize,
    reading: usize,
    granted: usize,
}

impl<S: Service> Default for InFlight<S> {
    fn default() -> Self {
        Self {
            requests: 0,
            bytes: 0,
            waiting: VecDeque::new(),
            waiting_bytes: 0,
            starting: false,
            ahead: 0,
            held: 0,
            reading: 0,
            granted: 0,
        }
    }
}

impl<S: Service> InFlight<S> {
    fn take_next(&mut self, limits: &ControlLimits) -> Option<Waiting<S>> {
        let next = self.waiting.front()?;
        let fits = self.requests == 0
            || (self.requests < limits.max_pending_requests
                && self.bytes + next.bytes <= limits.max_pending_bytes);
        if !fits {
            return None;
        }
        let next = self.waiting.pop_front()?;
        self.waiting_bytes -= next.bytes;
        self.requests += 1;
        self.bytes += next.bytes;
        Some(next)
    }

    fn may_read_on(&self, limits: &ControlLimits) -> bool {
        self.waiting_bytes + self.waiting.len() * WAITING_REQUEST_COST < limits.read_ahead_bytes
    }
}

struct Room<S: Service> {
    connection: Arc<Connection<S>>,
    bytes: usize,
    ahead: bool,
}

impl<S: Service> Held for Room<S> {}

impl<S: Service> Room<S> {
    fn hold_answer(&mut self, text: &str) {
        self.bytes += text.len();
        lock(&self.connection.in_flight).bytes += text.len();
    }
}

impl<S: Service> Drop for Room<S> {
    fn drop(&mut self) {
        let mut in_flight = lock(&self.connection.in_flight);
        in_flight.requests -= 1;
        in_flight.bytes -= self.bytes;
        in_flight.ahead -= usize::from(self.ahead);
        drop(in_flight);
        self.connection.start_waiting();
    }
}

enum Teardown {
    Clean,
    Dropped,
}

impl<S: Service> Api<S> {
    pub fn new(service: Arc<S>, hub: Arc<Hub>, limits: ControlLimits) -> Arc<Self> {
        Arc::new(Self {
            service,
            hub,
            retries: RetryBook::new(RetryLimits {
                lifetime: limits.retry_key_lifetime,
                keys_per_client: limits.max_retry_keys_per_client,
                keys: limits.max_retry_keys,
                bytes_per_client: limits.max_retry_bytes_per_client,
                bytes: limits.max_retry_bytes,
            }),
            limits,
            clients: Mutex::new(Clients::default()),
            generations: AtomicU64::new(1),
            sweeping: AtomicBool::new(false),
        })
    }

    pub fn hub(&self) -> &Arc<Hub> {
        &self.hub
    }

    pub fn service(&self) -> &Arc<S> {
        &self.service
    }

    pub fn limits(&self) -> ControlLimits {
        self.limits
    }

    pub fn front_door(self: &Arc<Self>, limits: FrontDoorLimits) -> FrontDoor {
        let control = Arc::clone(self);
        let call = Arc::clone(self);
        let limits = FrontDoorLimits {
            body_bytes: self.limits.max_message_bytes,
            ..limits
        };
        FrontDoor::new(limits)
            .counting_bodies(Arc::clone(&self.hub))
            .compressed_websocket(
                CONTROL_PATH,
                CONTROL_SUBPROTOCOL,
                Arc::new(move |upgrade| control.serve_control(upgrade)),
            )
            .post(CALL_PATH, Arc::new(move |post| call.serve_call(post)))
    }

    fn unfold(
        &self,
        owner: u64,
        method: &str,
        request: Unparsed,
    ) -> Result<(Value, Option<Unfolding>), ApiError> {
        let waits = if paneflow_api::retry::waits_for_someone(method) {
            Waits::ForSomeone
        } else if paneflow_api::retry::goes_first(method) {
            Waits::IsWaitedFor
        } else {
            Waits::ForNobody
        };
        let unfolding = self
            .hub
            .memory
            .unfold(owner, waits, request.cost)
            .map_err(|refusal| match refusal {
                NotUnfolded::TooLarge { largest } => ApiError::new(
                    ErrorCode::TooLarge,
                    format!(
                        "the {method} payload holds too many values: the server would need about {} bytes to read it, and {largest} at most are allowed",
                        request.cost
                    ),
                ),
                NotUnfolded::CallerLeft => ApiError::new(
                    ErrorCode::Timeout,
                    format!("the caller left before the server read its {method} payload"),
                ),
            })?;
        let payload = match request.json() {
            "" => Value::Null,
            json => serde_json::from_str(json).map_err(|error| {
                ApiError::new(
                    ErrorCode::BadRequest,
                    format!("the {method} payload cannot be read: {error}"),
                )
            })?,
        };
        Ok((payload, unfolding))
    }

    fn answer(&self, retry_scope: &str, call: Call<'_, S::Principal>) -> Result<Value, ApiError> {
        catch_unwind(AssertUnwindSafe(|| self.dispatch(retry_scope, call))).unwrap_or_else(|_| {
            Err(ApiError::new(
                ErrorCode::Internal,
                "the server failed while answering this request",
            ))
        })
    }

    fn dispatch(
        &self,
        retry_scope: &str,
        mut call: Call<'_, S::Principal>,
    ) -> Result<Value, ApiError> {
        let Call {
            method, revision, ..
        } = call;
        let refused = |message| ApiError::new(ErrorCode::BadRequest, message);
        paneflow_api::params::require_object(&mut call.payload)
            .map_err(|error| refused(format!("{method}: {error}")))?;
        let since = self.hub.history().request_since(method, &call.payload);
        if since > revision {
            return Err(ApiError::new(
                ErrorCode::RevisionTooLow,
                format!("{method} needs API revision {since}; this connection uses {revision}"),
            ));
        }
        let key = paneflow_api::retry::key_of(method, &call.payload)
            .map_err(refused)?
            .map(|key| RetryKey {
                scope: retry_scope.to_owned(),
                method: method.to_owned(),
                key: key.to_owned(),
            });
        let Some(key) = key else {
            let attempt = self.attempt(call);
            return attempt.translated.unwrap_or(attempt.answer);
        };
        let attempt = self
            .retries
            .once(key, kept_bytes, || self.attempt(call))
            .map_err(not_run)?;
        if attempt.revision == revision {
            return attempt
                .translated
                .clone()
                .unwrap_or_else(|| attempt.answer.clone());
        }
        let answer = attempt.answer.clone();
        if !self.hub.history().translates(revision) {
            return answer;
        }
        self.translated(method, &self.hub.layouts_for(revision), revision, answer)
    }

    fn attempt(&self, mut call: Call<'_, S::Principal>) -> Attempt {
        let history = self.hub.history();
        let Call {
            method, revision, ..
        } = call;
        let asked = self.hub.layouts_for(revision);
        call.payload = history.up(&asked, revision, call.method, call.payload);
        let answer = self.service.call(call);
        let translated = history.translates(revision).then(|| {
            let layouts = Layouts {
                before: asked.now,
                now: self.hub.layouts_for(revision).now,
            };
            self.translated(method, &layouts, revision, answer.clone())
        });
        Attempt {
            revision,
            answer,
            translated,
        }
    }

    fn translated(
        &self,
        method: &str,
        layouts: &Layouts,
        revision: u32,
        answer: Result<Value, ApiError>,
    ) -> Result<Value, ApiError> {
        let history = self.hub.history();
        match answer {
            Ok(result) => Ok(history.down_result(layouts, revision, method, result)),
            Err(error) => {
                let code = error.code;
                let older = history.down_error(
                    layouts,
                    revision,
                    method,
                    ErrorMessage {
                        code: code.as_str().to_string(),
                        message: error.message,
                        status: error.status,
                        data: error.data,
                    },
                );
                Err(ApiError {
                    code: ErrorCode::named(&older.code).unwrap_or(code),
                    message: older.message,
                    status: older.status,
                    data: older.data,
                })
            }
        }
    }

    fn retire(
        &self,
        clients: &mut Clients,
        token: String,
        record: &ClientRecord,
        retired_at: Instant,
    ) {
        clients.retired.push_back(RetiredToken {
            token,
            caller_key: record.caller_key.clone(),
            retry_scope: record.retry_scope.clone(),
            retired_at,
        });
        while clients.retired.len() > MAX_RETIRED_TOKENS {
            clients.retired.pop_front();
        }
    }

    fn sweep_expired(&self, clients: &mut Clients) -> Vec<String> {
        let grace = self.limits.reconnect_grace;
        let expired: Vec<String> = clients
            .known
            .iter()
            .filter(|(_, record)| {
                record
                    .detached_at
                    .is_some_and(|since| since.elapsed() >= grace)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in &expired {
            if let Some(record) = clients.known.remove(id) {
                let since = record.detached_at.unwrap_or_else(Instant::now);
                self.retire(clients, record.token.clone(), &record, since);
            }
        }
        let lifetime = self.limits.retry_key_lifetime;
        clients
            .retired
            .retain(|retired| retired.retired_at.elapsed() < lifetime);
        expired
    }

    fn open_client(&self, token: Option<&str>, caller_key: &str, peer: &Peer) -> Opened {
        let generation = self.generations.fetch_add(1, Ordering::Relaxed);
        let mut clients = lock(&self.clients);
        let expired = self.sweep_expired(&mut clients);
        let resumable = token.and_then(|token| {
            clients
                .known
                .iter()
                .find(|(_, record)| {
                    same_token(&record.token, token) && record.caller_key == caller_key
                })
                .map(|(id, _)| id.clone())
        });
        let resumed = resumable.and_then(|id| clients.known.remove(&id).map(|record| (id, record)));
        let mut displaced = None;
        let opened = match resumed {
            Some((id, mut record)) => {
                displaced = record.live.replace(peer.clone());
                let replaced = std::mem::replace(&mut record.token, new_token());
                self.retire(&mut clients, replaced, &record, Instant::now());
                record.generation = generation;
                record.detached_at = None;
                let opened = Opened {
                    id: id.clone(),
                    token: record.token.clone(),
                    retry_scope: record.retry_scope.clone(),
                    resumed: true,
                    keeps_retry_keys: true,
                    generation,
                };
                clients.known.insert(id, record);
                opened
            }
            None => {
                let id = format!("client:{}", uuid::Uuid::new_v4());
                let inherited = token.and_then(|token| {
                    clients
                        .retired
                        .iter()
                        .find(|retired| {
                            same_token(&retired.token, token) && retired.caller_key == caller_key
                        })
                        .map(|retired| retired.retry_scope.clone())
                });
                let keeps_retry_keys = inherited.is_some();
                let retry_scope = inherited.unwrap_or_else(|| id.clone());
                let token = new_token();
                clients.known.insert(
                    id.clone(),
                    ClientRecord {
                        token: token.clone(),
                        caller_key: caller_key.to_string(),
                        retry_scope: retry_scope.clone(),
                        generation,
                        live: Some(peer.clone()),
                        detached_at: None,
                    },
                );
                Opened {
                    id,
                    token,
                    retry_scope,
                    resumed: false,
                    keeps_retry_keys,
                    generation,
                }
            }
        };
        drop(clients);
        if let Some(old) = displaced {
            old.break_off();
        }
        for id in expired {
            self.service.client_ended(&id);
        }
        opened
    }

    fn end_lost_clients_in_time(self: &Arc<Self>) {
        if self.sweeping.swap(true, Ordering::AcqRel) {
            return;
        }
        let api = Arc::downgrade(self);
        let grace = self.limits.reconnect_grace;
        let spawned = std::thread::Builder::new()
            .name("paneflow-control-lost".into())
            .spawn(move || {
                let mut wait = grace;
                loop {
                    std::thread::sleep(wait);
                    let Some(api) = api.upgrade() else {
                        return;
                    };
                    let (expired, oldest) = {
                        let mut clients = lock(&api.clients);
                        let expired = api.sweep_expired(&mut clients);
                        let oldest = clients
                            .known
                            .values()
                            .filter_map(|record| record.detached_at)
                            .min();
                        if oldest.is_none() {
                            api.sweeping.store(false, Ordering::Release);
                        }
                        (expired, oldest)
                    };
                    for id in expired {
                        api.service.client_ended(&id);
                    }
                    let Some(oldest) = oldest else {
                        return;
                    };
                    wait = grace
                        .saturating_sub(oldest.elapsed())
                        .max(Duration::from_millis(10));
                }
            });
        if let Err(error) = spawned {
            self.sweeping.store(false, Ordering::Release);
            log::warn!("paneflow-wire: lost clients end at the next connection: {error}");
        }
    }

    fn connection_ended(self: &Arc<Self>, client_id: &str, generation: u64, teardown: Teardown) {
        let ended = {
            let mut clients = lock(&self.clients);
            let Some(record) = clients.known.get_mut(client_id) else {
                return;
            };
            if record.generation != generation {
                return;
            }
            match teardown {
                Teardown::Clean => {
                    clients.known.remove(client_id);
                    true
                }
                Teardown::Dropped => {
                    record.live = None;
                    record.detached_at = Some(Instant::now());
                    self.service.client_dropped(client_id);
                    false
                }
            }
        };
        if ended {
            self.service.client_ended(client_id);
        } else {
            self.end_lost_clients_in_time();
        }
    }

    pub fn serve_control(self: &Arc<Self>, upgrade: Upgrade) {
        let Upgrade {
            mut reader,
            mut writer,
            peer,
            ..
        } = upgrade;
        let limits = self.limits;
        let saying_hello = self.hub.hellos.enter(&peer);
        let hello = match read_hello(&mut reader, &mut writer, &limits) {
            Ok(Some(text)) => text,
            Ok(None) => {
                peer.break_off();
                return;
            }
            Err((code, reason)) => {
                close_and_linger(&mut reader, &mut writer, &limits, code, &reason);
                return;
            }
        };
        let hello = match parse_hello(&hello) {
            Ok(hello) => hello,
            Err(()) => {
                close_and_linger(
                    &mut reader,
                    &mut writer,
                    &limits,
                    CLOSE_PROTOCOL,
                    PROTOCOL_ERROR,
                );
                return;
            }
        };
        drop(saying_hello);
        let history = self.hub.history();
        let revision = match history.negotiate(hello.api_min_revision, hello.api_revision) {
            Ok(revision) => revision,
            Err(refusal) => {
                let reason = refusal.to_string();
                close_and_linger(
                    &mut reader,
                    &mut writer,
                    &limits,
                    CLOSE_POLICY,
                    clip_reason(&reason),
                );
                return;
            }
        };
        let client = hello.client.map(ClientInfo::clipped);
        let principal = Arc::new(self.service.admit(&peer, client.as_ref()));
        let card = ClientCard {
            pid: self.service.client_pid(&principal),
            identity: self.service.client_identity(&principal),
            info: client,
        };
        let caller_key = self.service.caller_key(&principal);
        let opened = self.open_client(hello.reconnect_token.as_deref(), &caller_key, &peer);
        let mut welcome = json!({
            "type": "welcome",
            "protocol": CONTROL_SUBPROTOCOL,
            "api_revision": revision,
            "api_server_revision": history.newest(),
            "api_min_revision": history.min(),
            "limits": {
                "max_message_bytes": limits.max_message_bytes,
                "max_pending_requests": limits.max_pending_requests,
            },
            "client": {
                "id": opened.id,
                "reconnect_token": opened.token,
                "resumed": opened.resumed,
            },
        });
        if revision >= RETRY_KEYS_REVISION {
            welcome["limits"]["max_pending_bytes"] = Value::from(limits.max_pending_bytes);
            welcome["limits"]["max_idempotency_key_bytes"] =
                Value::from(paneflow_api::retry::MAX_KEY_BYTES);
            welcome["limits"]["idempotency_key_lifetime_s"] =
                Value::from(limits.retry_key_lifetime.as_secs());
            welcome["client"]["keeps_idempotency_keys"] = Value::from(opened.keeps_retry_keys);
        }
        let outbox = Arc::new(Outbox::new(revision, &limits));
        self.hub
            .attach(&opened.id, Arc::clone(&outbox), card.clone());
        self.service.client_connected(&opened.id, &principal, &card);
        if writer
            .uncompressed_text(&welcome.to_string(), limits.write_deadline)
            .is_err()
        {
            self.hub.detach(&opened.id, &outbox);
            self.connection_ended(&opened.id, opened.generation, Teardown::Dropped);
            return;
        }
        if opened.resumed {
            self.service.client_resumed(&opened.id);
        }
        let writer_outbox = Arc::clone(&outbox);
        let written = std::thread::Builder::new()
            .name("paneflow-control-write".into())
            .spawn(move || write_loop(&writer_outbox, writer, &limits));
        let Ok(written) = written else {
            self.hub.detach(&opened.id, &outbox);
            self.connection_ended(&opened.id, opened.generation, Teardown::Dropped);
            peer.break_off();
            return;
        };
        let connection = Arc::new_cyclic(|waker: &Weak<Connection<S>>| Connection {
            owner: self.hub.memory.new_owner(),
            waker: waker.clone(),
            api: Arc::clone(self),
            principal,
            client_id: opened.id.clone(),
            retry_scope: opened.retry_scope,
            generation: opened.generation,
            revision,
            outbox: Arc::clone(&outbox),
            pending: Mutex::new(HashSet::new()),
            in_flight: Mutex::new(InFlight::default()),
            room: Condvar::new(),
            departure: Arc::default(),
            cut: AtomicBool::new(false),
            last_ordered: Mutex::new(None),
        });
        let teardown = read_loop(&connection, &mut reader, &limits);
        connection.leave(&teardown);
        drop(reader);
        outbox.reader_finished();
        let _ = written.join();
        peer.break_off();
        self.hub.detach(&opened.id, &outbox);
        self.connection_ended(&opened.id, opened.generation, teardown);
        connection.wait_for_its_calls();
    }

    pub fn serve_call(&self, post: Post) -> Reply {
        let refused = |error: ApiError| Reply {
            status: error.status,
            body: error_body(&error),
        };
        let Post {
            body,
            peer,
            recv,
            room,
            ..
        } = post;
        let not_json = |error: String| {
            refused(ApiError::new(
                ErrorCode::BadRequest,
                format!("the body is not JSON: {error}"),
            ))
        };
        let text = match String::from_utf8(body) {
            Ok(text) => text,
            Err(error) => return not_json(error.to_string()),
        };
        if let Err(error) = serde_json::from_str::<IgnoredAny>(&text) {
            return not_json(error.to_string());
        }
        let envelope: Option<Envelope<'_>> = serde_json::from_str(&text).ok();
        let named = envelope
            .and_then(|envelope| read_as::<String>(envelope.method).map(|name| (name, envelope)));
        let Some((method, envelope)) = named else {
            return refused(ApiError::new(
                ErrorCode::BadRequest,
                "the call names no method",
            ));
        };
        let method = method.as_str();
        let history = self.hub.history();
        let revision_field = |field: Option<&RawValue>, missing: u32| {
            read_as::<u64>(field).map_or(missing, |value| u32::try_from(value).unwrap_or(u32::MAX))
        };
        let revision = match history.negotiate(
            revision_field(envelope.api_min_revision, 0),
            revision_field(envelope.api_revision, history.newest()),
        ) {
            Ok(revision) => revision,
            Err(refusal) => {
                return refused(ApiError::new(ErrorCode::BadRequest, refusal.to_string()));
            }
        };
        let (payload, cost) = Unparsed::payload_of(envelope.payload, &text);
        let request = Unparsed {
            text,
            payload,
            cost,
        };
        let caller = Caller::new(paneflow_api::retry::waits_for_someone(method).then_some(recv));
        let unfolded = caller
            .departure
            .while_answering(|| self.unfold(self.hub.memory.new_owner(), method, request));
        let (payload, _unfolding) = match unfolded {
            Ok(unfolded) => unfolded,
            Err(error) => return refused(error),
        };
        drop(room);
        let principal = self.service.admit(&peer, None);
        let client_id = format!("call:{}", uuid::Uuid::new_v4());
        let retry_scope = format!("call:{}", self.service.caller_key(&principal));
        let answered = caller.departure.while_answering(|| {
            self.answer(
                &retry_scope,
                Call {
                    client_id: &client_id,
                    principal: &principal,
                    method,
                    payload,
                    revision,
                    ordered_after: None,
                    forwarded: None,
                },
            )
        });
        self.service.client_ended(&client_id);
        match answered {
            Ok(result) => {
                let body = json!({"payload": result});
                if body.to_string().len() > self.limits.max_message_bytes {
                    return refused(ApiError::new(
                        ErrorCode::TooLarge,
                        format!(
                            "the result passes the {} byte message limit",
                            self.limits.max_message_bytes
                        ),
                    ));
                }
                Reply { status: 200, body }
            }
            Err(error) => refused(error),
        }
    }
}

struct Caller {
    departure: Arc<Departure>,
    answered: Arc<AtomicBool>,
}

impl Caller {
    fn new(watched: Option<RecvHalf>) -> Self {
        let caller = Self {
            departure: Arc::default(),
            answered: Arc::default(),
        };
        if let Some(mut recv) = watched {
            let departure = Arc::clone(&caller.departure);
            let answered = Arc::clone(&caller.answered);
            let watching = std::thread::Builder::new()
                .name("paneflow-call-watch".into())
                .spawn(move || {
                    let mut scratch = [0; 64];
                    while !answered.load(Ordering::Acquire) {
                        match recv.recv(&mut scratch, Instant::now() + CALLER_CHECK) {
                            Ok(read) if read > 0 => {}
                            Err(error)
                                if is_timeout(&error)
                                    || error.kind() == std::io::ErrorKind::Interrupted => {}
                            Ok(_) | Err(_) => return departure.leave(),
                        }
                    }
                });
            if let Err(error) = watching {
                log::warn!("paneflow-wire: cannot watch a caller: {error}");
            }
        }
        caller
    }
}

impl Drop for Caller {
    fn drop(&mut self) {
        self.answered.store(true, Ordering::Release);
    }
}

fn read_hello(
    reader: &mut MessageReader,
    writer: &mut MessageWriter,
    limits: &ControlLimits,
) -> Result<Option<String>, (u16, String)> {
    let deadline = Instant::now() + limits.hello_deadline;
    loop {
        match reader.read(limits.hello_bytes, deadline) {
            Ok(MessageRead::Message(Message::Text(text))) => return Ok(Some(text)),
            Ok(MessageRead::Message(Message::Binary(_))) => {
                return Err((CLOSE_UNSUPPORTED, PROTOCOL_ERROR.into()));
            }
            Ok(MessageRead::Message(Message::Ping(payload))) => {
                if writer.pong(&payload, limits.write_deadline).is_err() {
                    return Ok(None);
                }
            }
            Ok(MessageRead::Message(Message::Pong(_))) => {}
            Ok(MessageRead::Message(Message::Close(_))) => {
                let _ = writer.close(CLOSE_NORMAL, "", limits.write_deadline);
                return Ok(None);
            }
            Ok(MessageRead::Idle) if Instant::now() >= deadline => return Ok(None),
            Ok(MessageRead::Idle) => {}
            Ok(MessageRead::Eof) => return Ok(None),
            Err(WsError::TooLarge { limit, .. }) => {
                return Err((CLOSE_TOO_LARGE, format!("read limited at {limit} bytes")));
            }
            Err(WsError::InvalidUtf8) => return Err((CLOSE_INVALID_DATA, PROTOCOL_ERROR.into())),
            Err(WsError::Protocol(_)) => return Err((CLOSE_PROTOCOL, PROTOCOL_ERROR.into())),
            Err(WsError::Io(_) | WsError::Truncated) => return Ok(None),
        }
    }
}

fn parse_hello(text: &str) -> Result<Hello, ()> {
    let value: Value = serde_json::from_str(text).map_err(|_| ())?;
    if value.get("type").and_then(Value::as_str) != Some("hello") {
        return Err(());
    }
    serde_json::from_value(value).map_err(|_| ())
}

fn close_and_linger(
    reader: &mut MessageReader,
    writer: &mut MessageWriter,
    limits: &ControlLimits,
    code: u16,
    reason: &str,
) {
    let _ = writer.close(code, clip_reason(reason), limits.write_deadline);
    reader.discard(Instant::now() + limits.close_linger, LINGER_BYTES);
    writer.peer().break_off();
}

enum Step {
    Send(Outgoing),
    Ping,
    Exit,
}

fn write_loop(outbox: &Outbox, mut writer: MessageWriter, limits: &ControlLimits) {
    let write_deadline = limits.write_deadline;
    let mut next_ping = Instant::now() + limits.ping_interval;
    let mut awaiting: Option<Instant> = None;
    let mut missed = 0u32;
    let mut heard = 0u64;
    loop {
        let step = {
            let mut state = lock(&outbox.state);
            loop {
                if state.pongs_heard != heard {
                    heard = state.pongs_heard;
                    awaiting = None;
                    missed = 0;
                }
                if let Some(item) = state.queue.pop_front() {
                    state.queued_bytes = state.queued_bytes.saturating_sub(item.weight());
                    break Step::Send(item);
                }
                if state.reader_done {
                    break Step::Exit;
                }
                let now = Instant::now();
                if let Some(due) = awaiting
                    && now >= due
                {
                    awaiting = None;
                    missed += 1;
                    if missed >= limits.missed_pings {
                        state.closing = true;
                        break Step::Send(Outgoing::Close(
                            CLOSE_GOING_AWAY,
                            KEEPALIVE_TIMEOUT.to_string(),
                        ));
                    }
                    continue;
                }
                if awaiting.is_none() && now >= next_ping {
                    break Step::Ping;
                }
                let wake = awaiting.map_or(next_ping, |due| due.min(next_ping));
                state = outbox
                    .signal
                    .wait_timeout(state, wake.saturating_duration_since(now))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
        };
        match step {
            Step::Exit => break,
            Step::Ping => {
                if writer.ping(&[], write_deadline).is_err() {
                    break;
                }
                let now = Instant::now();
                awaiting = Some(now + limits.pong_timeout);
                next_ping = now + limits.ping_interval;
            }
            Step::Send(Outgoing::Event { text, secret }) => {
                if write_text(&mut writer, &text, secret, write_deadline).is_err() {
                    break;
                }
            }
            Step::Send(Outgoing::Answer(Answer { text, secret, held })) => {
                let written = write_text(&mut writer, &text, secret, write_deadline);
                outbox.answer_written(text.len());
                drop(held);
                if written.is_err() {
                    break;
                }
            }
            Step::Send(Outgoing::Pong(payload)) => {
                if writer.pong(&payload, write_deadline).is_err() {
                    break;
                }
            }
            Step::Send(Outgoing::Close(code, reason)) => {
                let _ = writer.close(code, clip_reason(&reason), write_deadline);
                outbox.wait_reader(limits.close_linger);
                break;
            }
        }
    }
    writer.peer().break_off();
    outbox.writer_finished();
}

fn write_text(
    writer: &mut MessageWriter,
    text: &str,
    secret: bool,
    deadline: Duration,
) -> std::io::Result<()> {
    if secret {
        writer.uncompressed_text(text, deadline)
    } else {
        writer.text(text, deadline)
    }
}

fn read_loop<S: Service>(
    connection: &Arc<Connection<S>>,
    reader: &mut MessageReader,
    limits: &ControlLimits,
) -> Teardown {
    let outbox = &connection.outbox;
    let always_granted = connection
        .api
        .hub
        .memory
        .limits
        .unread_requests_always_granted;
    reader.hold_at_most(always_granted);
    loop {
        let deadline = Instant::now() + limits.read_slice;
        let message = match reader.read_within_room(limits.max_message_bytes, deadline) {
            Ok(Within::Room(MessageRead::Message(message))) => message,
            Ok(Within::NeedsRoom(bytes)) => {
                connection.make_room_to_read(bytes);
                reader.hold_at_most(bytes);
                continue;
            }
            Ok(Within::Room(MessageRead::Idle)) => continue,
            Ok(Within::Room(MessageRead::Eof)) => return Teardown::Dropped,
            Err(WsError::TooLarge { limit, .. }) => {
                outbox.close(CLOSE_TOO_LARGE, &format!("read limited at {limit} bytes"));
                reader.discard(Instant::now() + limits.close_linger, LINGER_BYTES);
                return Teardown::Dropped;
            }
            Err(WsError::InvalidUtf8) => {
                outbox.close(CLOSE_INVALID_DATA, PROTOCOL_ERROR);
                reader.discard(Instant::now() + limits.close_linger, LINGER_BYTES);
                return Teardown::Dropped;
            }
            Err(WsError::Protocol(_)) => {
                outbox.close(CLOSE_PROTOCOL, PROTOCOL_ERROR);
                reader.discard(Instant::now() + limits.close_linger, LINGER_BYTES);
                return Teardown::Dropped;
            }
            Err(WsError::Io(_) | WsError::Truncated) => return Teardown::Dropped,
        };
        if outbox.is_closing() {
            if matches!(message, Message::Close(_)) {
                return Teardown::Dropped;
            }
            continue;
        }
        match message {
            Message::Binary(_) => {
                outbox.close(CLOSE_UNSUPPORTED, PROTOCOL_ERROR);
                reader.discard(Instant::now() + limits.close_linger, LINGER_BYTES);
                return Teardown::Dropped;
            }
            Message::Ping(payload) => outbox.push(Outgoing::Pong(payload)),
            Message::Pong(_) => outbox.pong_heard(),
            Message::Close(_) => {
                connection.departure.leave();
                connection.pause_reading_until(|in_flight| in_flight.waiting.is_empty());
                connection.api.connection_ended(
                    &connection.client_id,
                    connection.generation,
                    Teardown::Clean,
                );
                outbox.close(CLOSE_NORMAL, "");
                return Teardown::Clean;
            }
            Message::Text(text) => {
                if let Err(code) = receive_text(connection, text) {
                    outbox.close(code, PROTOCOL_ERROR);
                    reader.discard(Instant::now() + limits.close_linger, LINGER_BYTES);
                    return Teardown::Dropped;
                }
                connection.done_reading();
                reader.hold_at_most(always_granted);
                connection.read_on_when_there_is_room_for(0);
            }
        }
    }
}

fn receive_text<S: Service>(connection: &Arc<Connection<S>>, text: String) -> Result<(), u16> {
    let envelope: Envelope<'_> = serde_json::from_str(&text).map_err(|_| CLOSE_PROTOCOL)?;
    let kind: String = read_as(envelope.kind).ok_or(CLOSE_PROTOCOL)?;
    match kind.as_str() {
        "request" => {}
        "hello" => return Err(CLOSE_PROTOCOL),
        _ => return Ok(()),
    }
    let id = read_as::<String>(envelope.id)
        .filter(|id| !id.is_empty())
        .ok_or(CLOSE_PROTOCOL)?;
    let method: String = read_as(envelope.method).ok_or(CLOSE_PROTOCOL)?;
    let (payload, cost) = Unparsed::payload_of(envelope.payload, &text);
    let forwarded = if connection.revision < REMOTE_SURFACES_REVISION {
        Ok(None)
    } else {
        forwarded_in(envelope.forwarded_for)
    };
    let seq = connection.outbox.last_seq();
    let bytes = text.len();
    let kept = 2 * id.len() + method.len() + WAITING_REQUEST_COST;
    let mut call = connection.claim(&id, bytes + kept)?;
    let mut text = text;
    text.shrink_to_fit();
    let request = Unparsed {
        text,
        payload,
        cost,
    };
    let ordered = connection.api.service.ordered(&method);
    let waits_for_someone = paneflow_api::retry::waits_for_someone(&method);
    let may_go_first = connection.api.service.goes_first(&method);
    let start: Start<S> = Box::new(move |mut room| {
        let connection = Arc::clone(&room.connection);
        let kind = if room.ahead {
            Kind::Answers
        } else if ordered {
            Kind::Ordered
        } else if waits_for_someone {
            Kind::Waiting
        } else {
            Kind::Quick
        };
        let job: Job = Box::new(move || {
            let connection = Arc::clone(&call.connection);
            if connection.cut.load(Ordering::Acquire) {
                return;
            }
            let text = connection
                .departure
                .while_answering(|| call.answer(&method, request, forwarded, kept, seq));
            let outbox = Arc::clone(&connection.outbox);
            drop(call);
            room.hold_answer(&text);
            outbox.answer(Answer {
                text,
                secret: paneflow_api::retry::carries_a_secret(&method),
                held: Box::new(room),
            });
        });
        connection.run(kind, job);
    });
    let mut in_flight = lock(&connection.in_flight);
    if may_go_first && in_flight.ahead < CALLS_AHEAD {
        in_flight.ahead += 1;
        in_flight.requests += 1;
        in_flight.bytes += bytes;
        drop(in_flight);
        start(Room {
            connection: Arc::clone(connection),
            bytes,
            ahead: true,
        });
        return Ok(());
    }
    in_flight.waiting_bytes += bytes;
    in_flight.waiting.push_back(Waiting { bytes, start });
    drop(in_flight);
    connection.start_waiting();
    Ok(())
}

impl<S: Service> Connection<S> {
    fn claim(self: &Arc<Self>, id: &str, held: usize) -> Result<PendingCall<S>, u16> {
        if !lock(&self.pending).insert(id.to_owned()) {
            return Err(CLOSE_PROTOCOL);
        }
        lock(&self.in_flight).held += held;
        Ok(PendingCall {
            connection: Arc::clone(self),
            id: id.to_owned(),
            held,
        })
    }

    fn release(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        let mut in_flight = lock(&self.in_flight);
        in_flight.held -= bytes;
        self.give_back_spare(in_flight);
    }

    fn give_back_spare(&self, mut in_flight: MutexGuard<'_, InFlight<S>>) {
        let spare = in_flight.granted.saturating_sub(self.owed(&in_flight));
        in_flight.granted -= spare;
        drop(in_flight);
        self.room.notify_all();
        self.api.hub.memory.unread.give_back(spare);
    }

    fn owed(&self, in_flight: &InFlight<S>) -> usize {
        (in_flight.held + in_flight.reading)
            .saturating_sub(self.api.hub.memory.limits.unread_requests_always_granted)
    }

    fn make_room_to_read(&self, bytes: usize) {
        let reading = COPIES_WHILE_READING * bytes;
        self.read_on_when_there_is_room_for(reading);
    }

    fn done_reading(&self) {
        let mut in_flight = lock(&self.in_flight);
        in_flight.reading = 0;
        self.give_back_spare(in_flight);
    }

    fn read_on_when_there_is_room_for(&self, reading: usize) {
        let mut ticket = None;
        self.pause_reading_until(|in_flight| {
            let may = self.may_read_on(in_flight, reading, &mut ticket);
            if may {
                in_flight.reading = reading;
            }
            may
        });
        self.api.hub.memory.unread.leave(ticket);
    }

    fn may_read_on(
        &self,
        in_flight: &mut InFlight<S>,
        reading: usize,
        ticket: &mut Option<Ticket>,
    ) -> bool {
        if !in_flight.may_read_on(&self.api.limits) {
            return false;
        }
        let missing = (self.owed(in_flight) + reading).saturating_sub(in_flight.granted);
        if missing > 0 {
            let unread = &self.api.hub.memory.unread;
            let share = if self.owed(in_flight) == 0 {
                Share::First
            } else {
                Share::Ahead
            };
            if !unread.take(missing, share, ticket, &self.waker) {
                return false;
            }
            in_flight.granted += missing;
        }
        true
    }

    fn start_waiting(self: &Arc<Self>) {
        let mut in_flight = lock(&self.in_flight);
        if in_flight.starting {
            return;
        }
        in_flight.starting = true;
        while let Some(next) = in_flight.take_next(&self.api.limits) {
            drop(in_flight);
            (next.start)(Room {
                connection: Arc::clone(self),
                bytes: next.bytes,
                ahead: false,
            });
            in_flight = lock(&self.in_flight);
        }
        in_flight.starting = false;
        self.room.notify_all();
    }

    fn leave(&self, teardown: &Teardown) {
        if matches!(teardown, Teardown::Dropped) {
            self.cut.store(true, Ordering::Release);
        }
        self.departure.leave();
        let mut in_flight = lock(&self.in_flight);
        in_flight.reading = 0;
        if matches!(teardown, Teardown::Clean) {
            self.give_back_spare(in_flight);
            return;
        }
        in_flight.waiting_bytes = 0;
        let never_started = std::mem::take(&mut in_flight.waiting);
        self.give_back_spare(in_flight);
        drop(never_started);
        self.api.hub.pool.forget(self.owner);
    }

    fn wait_for_its_calls(&self) {
        let mut in_flight = lock(&self.in_flight);
        while in_flight.requests > 0 {
            in_flight = self
                .room
                .wait(in_flight)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn run(&self, kind: Kind, job: Job) {
        let at_once = match kind {
            Kind::Quick | Kind::Waiting => self.api.limits.calls_at_once,
            Kind::Answers => CALLS_AHEAD,
            Kind::Ordered => 1,
        };
        self.api.hub.pool.execute(kind, self.owner, at_once, job);
    }

    fn pause_reading_until(&self, mut ready: impl FnMut(&mut InFlight<S>) -> bool) {
        let mut in_flight = lock(&self.in_flight);
        while !ready(&mut in_flight) {
            let (woken, wait) = self
                .room
                .wait_timeout(in_flight, self.api.limits.paused_read_sign_of_life)
                .unwrap_or_else(PoisonError::into_inner);
            in_flight = woken;
            if wait.timed_out() {
                drop(in_flight);
                if self.outbox.is_closing() {
                    return;
                }
                self.outbox.push(Outgoing::Pong(Vec::new()));
                self.outbox.pong_heard();
                in_flight = lock(&self.in_flight);
            }
        }
    }

    fn response(
        &self,
        id: &str,
        method: &str,
        payload: Value,
        forwarded: Option<&Forwarded>,
        seq: u64,
    ) -> String {
        let forwarded = forwarded.filter(|forwarded| forwarded.client != self.client_id);
        let ordered_after = if self.api.service.ordered(method) {
            lock(&self.last_ordered).replace(id.to_owned())
        } else {
            None
        };
        let answered = self.api.answer(
            &self.retry_scope,
            Call {
                client_id: &self.client_id,
                principal: &self.principal,
                method,
                payload,
                revision: self.revision,
                ordered_after: ordered_after.as_deref(),
                forwarded,
            },
        );
        let limit = self.outbox.max_message;
        match answered {
            Ok(result) => {
                let mut frame =
                    json!({"type": "response", "id": id, "seq": seq, "payload": result});
                let issued = forwarded.map(Forwarded::take_issued).unwrap_or_default();
                if !issued.is_empty() {
                    frame["issued_tickets"] = json!(issued);
                }
                let text = frame.to_string();
                if text.len() > limit {
                    error_response(
                        id,
                        seq,
                        &ApiError::new(
                            ErrorCode::TooLarge,
                            format!("the result passes the {limit} byte message limit"),
                        ),
                    )
                } else {
                    text
                }
            }
            Err(error) => error_response(id, seq, &error),
        }
    }
}

fn error_response(id: &str, seq: u64, error: &ApiError) -> String {
    json!({"type": "response", "id": id, "seq": seq, "error": error.to_value()}).to_string()
}
