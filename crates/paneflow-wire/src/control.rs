use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, mpsc};
use std::time::{Duration, Instant};

use base64::Engine as _;
use paneflow_api::history::{ErrorMessage, EventMessage, History, Layouts};
use paneflow_api::methods::events::EventDropped;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{ApiError, ErrorCode};
use crate::http::{FrontDoor, FrontDoorLimits, Post, Reply, Upgrade, error_body};
use crate::transport::Peer;
use crate::ws::{Message, MessageRead, MessageReader, MessageWriter, WsError};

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
    pub pool_threads: usize,
    pub max_pending_per_connection: usize,
    pub max_pending_total: usize,
}

pub const MAX_PENDING_PER_CONNECTION: usize = 64;
const FEWEST_POOL_THREADS: usize = 8;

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
            pool_threads: std::thread::available_parallelism()
                .map_or(FEWEST_POOL_THREADS, usize::from)
                .max(FEWEST_POOL_THREADS),
            max_pending_per_connection: MAX_PENDING_PER_CONNECTION,
            max_pending_total: 256,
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
}

pub trait Service: Send + Sync + 'static {
    type Principal: Send + Sync + 'static;

    fn admit(&self, peer: &Peer, client: Option<&ClientInfo>) -> Self::Principal;

    fn caller_key(&self, principal: &Self::Principal) -> String;

    fn ordered(&self, method: &str) -> bool;

    fn call(&self, call: Call<'_, Self::Principal>) -> Result<Value, ApiError>;

    fn client_pid(&self, _principal: &Self::Principal) -> Option<u32> {
        None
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

enum Outgoing {
    Text(String),
    Pong(Vec<u8>),
    Close(u16, String),
}

impl Outgoing {
    fn weight(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::Pong(payload) => payload.len(),
            Self::Close(_, reason) => reason.len(),
        }
    }
}

#[derive(Default)]
struct OutboxState {
    queue: VecDeque<Outgoing>,
    queued_bytes: usize,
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
            self.close_backlogged(&mut state);
            return;
        }
        state.queued_bytes += item.weight();
        state.queue.push_back(item);
        self.signal.notify_all();
    }

    fn close_backlogged(&self, state: &mut OutboxState) {
        state.closing = true;
        state.queue.clear();
        state.queued_bytes = 0;
        state
            .queue
            .push_back(Outgoing::Close(CLOSE_POLICY, BACKLOG_EXCEEDED.to_string()));
        self.signal.notify_all();
    }

    fn close(&self, code: u16, reason: &str) {
        let mut state = lock(&self.state);
        if state.closing {
            return;
        }
        state.closing = true;
        state.queue.clear();
        state.queued_bytes = 0;
        state
            .queue
            .push_back(Outgoing::Close(code, reason.to_string()));
        self.signal.notify_all();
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
            self.close_backlogged(&mut state);
            return Delivery::Closed;
        }
        state.last_seq = seq;
        state.queued_bytes += text.len();
        state.queue.push_back(Outgoing::Text(text));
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
}

impl Hub {
    pub fn new(history: History, check: EventCheck) -> Arc<Self> {
        Arc::new(Self {
            history,
            check,
            layouts: OnceLock::new(),
            outboxes: Mutex::new(HashMap::new()),
            openings: AtomicU64::new(0),
        })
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

type Job = Box<dyn FnOnce() + Send>;

struct Pool {
    threads: usize,
    sender: Mutex<Option<mpsc::Sender<Job>>>,
}

impl Pool {
    fn new(threads: usize) -> Self {
        Self {
            threads: threads.max(1),
            sender: Mutex::new(None),
        }
    }

    fn execute(&self, job: Job) {
        let mut sender = lock(&self.sender);
        if sender.is_none() {
            let (tx, rx) = mpsc::channel::<Job>();
            let shared = Arc::new(Mutex::new(rx));
            for _ in 0..self.threads {
                let shared = Arc::clone(&shared);
                let spawned = std::thread::Builder::new()
                    .name("paneflow-api-pool".into())
                    .spawn(move || {
                        loop {
                            let next = lock(&shared).recv();
                            match next {
                                Ok(job) => job(),
                                Err(_) => return,
                            }
                        }
                    });
                if let Err(error) = spawned {
                    log::warn!("paneflow-wire: cannot start a pool thread: {error}");
                }
            }
            *sender = Some(tx);
        }
        if let Some(tx) = sender.as_ref()
            && let Err(mpsc::SendError(job)) = tx.send(job)
        {
            drop(sender);
            job();
        }
    }
}

struct ClientRecord {
    token: String,
    caller_key: String,
    generation: u64,
    live: Option<Peer>,
    detached_at: Option<Instant>,
}

struct Opened {
    id: String,
    token: String,
    resumed: bool,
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
    clients: Mutex<HashMap<String, ClientRecord>>,
    generations: AtomicU64,
    pending_total: AtomicUsize,
    pool: Pool,
}

struct Connection<S: Service> {
    api: Arc<Api<S>>,
    principal: Arc<S::Principal>,
    client_id: String,
    generation: u64,
    revision: u32,
    outbox: Arc<Outbox>,
    pending: Mutex<HashSet<String>>,
    unordered: Mutex<Unordered>,
    ordered: Mutex<Option<mpsc::Sender<Job>>>,
}

#[derive(Default)]
struct Unordered {
    scheduled: usize,
    waiting: VecDeque<Job>,
}

struct PoolSlot<S: Service>(Arc<Connection<S>>);

impl<S: Service> Drop for PoolSlot<S> {
    fn drop(&mut self) {
        let mut lane = lock(&self.0.unordered);
        if let Some(next) = lane.waiting.pop_front() {
            drop(lane);
            self.0.schedule(next);
        } else {
            lane.scheduled -= 1;
        }
    }
}

struct PendingCall<S: Service> {
    connection: Arc<Connection<S>>,
    id: String,
}

impl<S: Service> Drop for PendingCall<S> {
    fn drop(&mut self) {
        let mut pending = lock(&self.connection.pending);
        pending.remove(&self.id);
        self.connection
            .api
            .pending_total
            .fetch_sub(1, Ordering::Relaxed);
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
            pool: Pool::new(limits.pool_threads),
            limits,
            clients: Mutex::new(HashMap::new()),
            generations: AtomicU64::new(1),
            pending_total: AtomicUsize::new(0),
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
            .websocket(
                CONTROL_PATH,
                CONTROL_SUBPROTOCOL,
                Arc::new(move |upgrade| control.serve_control(upgrade)),
            )
            .post(CALL_PATH, Arc::new(move |post| call.serve_call(post)))
    }

    fn answer(
        &self,
        client_id: &str,
        principal: &S::Principal,
        revision: u32,
        method: &str,
        payload: Value,
    ) -> Result<Value, ApiError> {
        catch_unwind(AssertUnwindSafe(|| {
            self.dispatch(client_id, principal, revision, method, payload)
        }))
        .unwrap_or_else(|_| {
            Err(ApiError::new(
                ErrorCode::Internal,
                "the server failed while answering this request",
            ))
        })
    }

    fn dispatch(
        &self,
        client_id: &str,
        principal: &S::Principal,
        revision: u32,
        method: &str,
        mut payload: Value,
    ) -> Result<Value, ApiError> {
        paneflow_api::params::require_object(&mut payload)
            .map_err(|error| ApiError::new(ErrorCode::BadRequest, format!("{method}: {error}")))?;
        let history = self.hub.history();
        let since = history.request_since(method, &payload);
        if since > revision {
            return Err(ApiError::new(
                ErrorCode::RevisionTooLow,
                format!("{method} needs API revision {since}; this connection uses {revision}"),
            ));
        }
        let asked = self.hub.layouts_for(revision);
        let payload = history.up(&asked, revision, method, payload);
        let answer = self.service.call(Call {
            client_id,
            principal,
            method,
            payload,
            revision,
        });
        if !history.translates(revision) {
            return answer;
        }
        let layouts = Layouts {
            before: asked.now,
            now: self.hub.layouts_for(revision).now,
        };
        match answer {
            Ok(result) => Ok(history.down_result(&layouts, revision, method, result)),
            Err(error) => {
                let code = error.code;
                let older = history.down_error(
                    &layouts,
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

    fn sweep_expired(&self, clients: &mut HashMap<String, ClientRecord>) -> Vec<String> {
        let grace = self.limits.reconnect_grace;
        let expired: Vec<String> = clients
            .iter()
            .filter(|(_, record)| {
                record
                    .detached_at
                    .is_some_and(|since| since.elapsed() > grace)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in &expired {
            clients.remove(id);
        }
        expired
    }

    fn open_client(&self, token: Option<&str>, caller_key: &str, peer: &Peer) -> Opened {
        let generation = self.generations.fetch_add(1, Ordering::Relaxed);
        let (opened, expired, displaced) = {
            let mut clients = lock(&self.clients);
            let expired = self.sweep_expired(&mut clients);
            let resumable = token.and_then(|token| {
                clients
                    .iter()
                    .find(|(_, record)| {
                        same_token(&record.token, token) && record.caller_key == caller_key
                    })
                    .map(|(id, _)| id.clone())
            });
            match resumable.and_then(|id| clients.get_mut(&id).map(|record| (id, record))) {
                Some((id, record)) => {
                    let displaced = record.live.replace(peer.clone());
                    record.token = new_token();
                    record.generation = generation;
                    record.detached_at = None;
                    let opened = Opened {
                        id,
                        token: record.token.clone(),
                        resumed: true,
                        generation,
                    };
                    (opened, expired, displaced)
                }
                None => {
                    let id = format!("client:{}", uuid::Uuid::new_v4());
                    let token = new_token();
                    clients.insert(
                        id.clone(),
                        ClientRecord {
                            token: token.clone(),
                            caller_key: caller_key.to_string(),
                            generation,
                            live: Some(peer.clone()),
                            detached_at: None,
                        },
                    );
                    let opened = Opened {
                        id,
                        token,
                        resumed: false,
                        generation,
                    };
                    (opened, expired, None)
                }
            }
        };
        if let Some(old) = displaced {
            old.break_off();
        }
        for id in expired {
            self.service.client_ended(&id);
        }
        opened
    }

    fn connection_ended(&self, client_id: &str, generation: u64, teardown: Teardown) {
        let ended = {
            let mut clients = lock(&self.clients);
            let Some(record) = clients.get_mut(client_id) else {
                return;
            };
            if record.generation != generation {
                return;
            }
            match teardown {
                Teardown::Clean => {
                    clients.remove(client_id);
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
            info: client,
        };
        let caller_key = self.service.caller_key(&principal);
        let opened = self.open_client(hello.reconnect_token.as_deref(), &caller_key, &peer);
        let welcome = json!({
            "type": "welcome",
            "protocol": CONTROL_SUBPROTOCOL,
            "api_revision": revision,
            "api_server_revision": history.newest(),
            "api_min_revision": history.min(),
            "limits": {
                "max_message_bytes": limits.max_message_bytes,
                "max_pending_requests": limits.max_pending_per_connection,
            },
            "client": {
                "id": opened.id,
                "reconnect_token": opened.token,
                "resumed": opened.resumed,
            },
        });
        let outbox = Arc::new(Outbox::new(revision, &limits));
        self.hub.attach(&opened.id, Arc::clone(&outbox), card);
        if writer
            .text(&welcome.to_string(), limits.write_deadline)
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
        let connection = Arc::new(Connection {
            api: Arc::clone(self),
            principal,
            client_id: opened.id.clone(),
            generation: opened.generation,
            revision,
            outbox: Arc::clone(&outbox),
            pending: Mutex::new(HashSet::new()),
            unordered: Mutex::new(Unordered::default()),
            ordered: Mutex::new(None),
        });
        let teardown = read_loop(&connection, &mut reader, &limits);
        outbox.reader_finished();
        let _ = written.join();
        peer.break_off();
        *lock(&connection.ordered) = None;
        self.hub.detach(&opened.id, &outbox);
        self.connection_ended(&opened.id, opened.generation, teardown);
    }

    pub fn serve_call(&self, post: Post) -> Reply {
        let refused = |error: ApiError| Reply {
            status: error.status,
            body: error_body(&error),
        };
        let body: Value = match serde_json::from_slice(&post.body) {
            Ok(body) => body,
            Err(error) => {
                return refused(ApiError::new(
                    ErrorCode::BadRequest,
                    format!("the body is not JSON: {error}"),
                ));
            }
        };
        let Some(method) = body.get("method").and_then(Value::as_str) else {
            return refused(ApiError::new(
                ErrorCode::BadRequest,
                "the call names no method",
            ));
        };
        let history = self.hub.history();
        let revision_field = |name: &str, missing: u32| {
            body.get(name)
                .and_then(Value::as_u64)
                .map_or(missing, |value| u32::try_from(value).unwrap_or(u32::MAX))
        };
        let revision = match history.negotiate(
            revision_field("api_min_revision", 0),
            revision_field("api_revision", history.newest()),
        ) {
            Ok(revision) => revision,
            Err(refusal) => {
                return refused(ApiError::new(ErrorCode::BadRequest, refusal.to_string()));
            }
        };
        let payload = body.get("payload").cloned().unwrap_or_default();
        let principal = self.service.admit(&post.peer, None);
        let client_id = format!("call:{}", uuid::Uuid::new_v4());
        let answered = self.answer(&client_id, &principal, revision, method, payload);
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
            Step::Send(Outgoing::Text(text)) => {
                if writer.text(&text, write_deadline).is_err() {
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
}

fn read_loop<S: Service>(
    connection: &Arc<Connection<S>>,
    reader: &mut MessageReader,
    limits: &ControlLimits,
) -> Teardown {
    let outbox = &connection.outbox;
    loop {
        let deadline = Instant::now() + limits.read_slice;
        let message = match reader.read(limits.max_message_bytes, deadline) {
            Ok(MessageRead::Message(message)) => message,
            Ok(MessageRead::Idle) => continue,
            Ok(MessageRead::Eof) => return Teardown::Dropped,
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
                connection.api.connection_ended(
                    &connection.client_id,
                    connection.generation,
                    Teardown::Clean,
                );
                outbox.close(CLOSE_NORMAL, "");
                return Teardown::Clean;
            }
            Message::Text(text) => {
                if let Err(code) = receive_text(connection, &text) {
                    outbox.close(code, PROTOCOL_ERROR);
                    reader.discard(Instant::now() + limits.close_linger, LINGER_BYTES);
                    return Teardown::Dropped;
                }
            }
        }
    }
}

fn receive_text<S: Service>(connection: &Arc<Connection<S>>, text: &str) -> Result<(), u16> {
    let mut message: Value = serde_json::from_str(text).map_err(|_| CLOSE_PROTOCOL)?;
    let kind = message
        .get("type")
        .and_then(Value::as_str)
        .ok_or(CLOSE_PROTOCOL)?;
    match kind {
        "request" => {}
        "hello" => return Err(CLOSE_PROTOCOL),
        _ => return Ok(()),
    }
    let id = message
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or(CLOSE_PROTOCOL)?;
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .ok_or(CLOSE_PROTOCOL)?
        .to_string();
    let seq = connection.outbox.last_seq();
    let Some(call) = connection.reserve(id)? else {
        let error = ApiError::new(ErrorCode::Refused, "too many pending requests")
            .with_data(Some(json!({"reason": REASON_BUSY})));
        connection
            .outbox
            .push(Outgoing::Text(error_response(id, seq, &error)));
        return Ok(());
    };
    let payload = message
        .get_mut("payload")
        .map(Value::take)
        .unwrap_or_default();
    let ordered = connection.api.service.ordered(&method);
    let job: Job = Box::new(move || {
        let text = call.connection.response(&call.id, &method, payload, seq);
        let outbox = Arc::clone(&call.connection.outbox);
        drop(call);
        outbox.push(Outgoing::Text(text));
    });
    if ordered {
        connection.run_ordered(job);
    } else {
        connection.run_unordered(job);
    }
    Ok(())
}

impl<S: Service> Connection<S> {
    fn reserve(self: &Arc<Self>, id: &str) -> Result<Option<PendingCall<S>>, u16> {
        let mut pending = lock(&self.pending);
        if pending.contains(id) {
            return Err(CLOSE_PROTOCOL);
        }
        let limits = &self.api.limits;
        if pending.len() >= limits.max_pending_per_connection
            || self
                .api
                .pending_total
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                    (count < limits.max_pending_total).then(|| count + 1)
                })
                .is_err()
        {
            return Ok(None);
        }
        pending.insert(id.to_owned());
        Ok(Some(PendingCall {
            connection: Arc::clone(self),
            id: id.to_owned(),
        }))
    }

    fn run_unordered(self: &Arc<Self>, job: Job) {
        let mut lane = lock(&self.unordered);
        if lane.scheduled >= self.api.pool.threads.saturating_sub(1).max(1) {
            lane.waiting.push_back(job);
            return;
        }
        lane.scheduled += 1;
        drop(lane);
        self.schedule(job);
    }

    fn schedule(self: &Arc<Self>, job: Job) {
        let connection = Arc::clone(self);
        self.api.pool.execute(Box::new(move || {
            let _slot = PoolSlot(connection);
            job();
        }));
    }

    fn run_ordered(&self, job: Job) {
        let mut lane = lock(&self.ordered);
        if lane.is_none() {
            let (tx, rx) = mpsc::channel::<Job>();
            let spawned = std::thread::Builder::new()
                .name("paneflow-control-ordered".into())
                .spawn(move || {
                    while let Ok(job) = rx.recv() {
                        job();
                    }
                });
            match spawned {
                Ok(_) => *lane = Some(tx),
                Err(error) => {
                    log::warn!("paneflow-wire: cannot start the ordered lane: {error}");
                    drop(lane);
                    job();
                    return;
                }
            }
        }
        if let Some(tx) = lane.as_ref()
            && let Err(mpsc::SendError(job)) = tx.send(job)
        {
            drop(lane);
            job();
        }
    }

    fn response(&self, id: &str, method: &str, payload: Value, seq: u64) -> String {
        let answered = self.api.answer(
            &self.client_id,
            &self.principal,
            self.revision,
            method,
            payload,
        );
        let limit = self.outbox.max_message;
        match answered {
            Ok(result) => {
                let text = json!({"type": "response", "id": id, "seq": seq, "payload": result})
                    .to_string();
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
