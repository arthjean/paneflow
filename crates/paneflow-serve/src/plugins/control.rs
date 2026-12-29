use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::io::{BufReader, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use paneflow_host::departure::Departure;
use paneflow_plugin::protocol::{
    API_MAX, API_MIN, ApiAction, ApiResponse, BlockNotice, CONTROL_PENDING_EVENTS,
    CONTROL_PENDING_REQUESTS, DATA_REVISION, DELEGATION_REVISION, Hello, HostFrame, MAX_FRAME,
    OWN_SURFACE_PROJECTION, PluginFrame, ReplyError, SCOPED_REPLY_SEQ, STORAGE_ERROR,
    SURFACE_CALLBACK_WAIT, TicketResult, Welcome, read_control,
};
use paneflow_process::{PipedSession, StdioSession};
use paneflow_script::plugins::Declaration;
use serde_json::{Map, Value, json};

use crate::event_log::{Delivery, Filter, SurfaceRenames};
use crate::registry::ServeError;
use crate::server::Worker;
use crate::surface_states::NotSaved;
use crate::surface_types::{SurfaceCaller, SurfaceHandle};

use super::action::{CreatorTarget, Invocation, SurfaceAction};
use super::data::Data;
use super::projection;

pub(super) const CALL_TIMEOUT: Duration = Duration::from_secs(8);
const START_TIMEOUT: Duration = Duration::from_secs(10);
const EXIT_GRACE: Duration = Duration::from_secs(5);
const CRASH_GRACE: Duration = Duration::from_secs(2);
const MAX_PENDING: usize = CONTROL_PENDING_REQUESTS;
const MAX_DELEGATED_REQUESTS: u8 = 8;
const NO_API_GRANT: &str = "this plugin connection grants no server API permissions";
const MAX_EVENTS_WITHOUT_ACK: usize = CONTROL_PENDING_EVENTS;
const PING_EVERY: Duration = Duration::from_secs(15);
const PING_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct State {
    pending: HashMap<u64, Pending>,
    stalled: HashMap<u64, (String, Instant)>,
    ping: Option<(u64, Instant)>,
    pinged: Option<Instant>,
    faults: BTreeMap<String, String>,
    rejected: VecDeque<Instant>,
    welcome: Option<SyncSender<Result<Value, String>>>,
    surfaces: BTreeMap<String, Tracked>,
    closed: Option<Failure>,
    scoped_window: Option<ScopedWindow>,
    subscribe_renames: bool,
    invoke_creator_methods: BTreeSet<String>,
    describe_own_surface: bool,
}

#[derive(Default)]
struct ScopedWindow {
    requests: HashSet<u64>,
    events: HashMap<String, VecDeque<u64>>,
    unacknowledged: usize,
}

impl ScopedWindow {
    fn request(&mut self, id: u64) -> Result<(), ServeError> {
        if self.requests.len() >= CONTROL_PENDING_REQUESTS {
            return Err(ServeError::internal(
                "too many plugin requests are in transit",
            ));
        }
        self.requests.insert(id);
        Ok(())
    }

    fn event(
        &mut self,
        block: &str,
        frame: &Value,
        send: impl FnOnce(&Value) -> Result<(), String>,
    ) -> Result<(), String> {
        if self.unacknowledged >= CONTROL_PENDING_EVENTS {
            return Err("too many plugin events are in transit".into());
        }
        let seq = frame["seq"]
            .as_u64()
            .ok_or("plugin event has no sequence")?;
        send(frame)?;
        self.events.entry(block.into()).or_default().push_back(seq);
        self.unacknowledged += 1;
        Ok(())
    }

    fn ack(&mut self, block: &str, ack: u64) {
        if let Some(sent) = self.events.get_mut(block)
            && sent.back().is_some_and(|last| ack <= *last)
        {
            while sent.front().is_some_and(|seq| *seq <= ack) {
                sent.pop_front();
                self.unacknowledged -= 1;
            }
            if sent.is_empty() {
                self.events.remove(block);
            }
        }
    }
}

enum Unanswered {
    Storage(String),
    Refused(ServeError),
}

impl From<ServeError> for Unanswered {
    fn from(error: ServeError) -> Self {
        Self::Refused(error)
    }
}

impl From<String> for Unanswered {
    fn from(message: String) -> Self {
        Self::Refused(ServeError::internal(message))
    }
}

impl From<Unanswered> for ServeError {
    fn from(unanswered: Unanswered) -> Self {
        match unanswered {
            Unanswered::Storage(message) => Self::internal(message),
            Unanswered::Refused(error) => error,
        }
    }
}

impl From<Unanswered> for NotSaved {
    fn from(unanswered: Unanswered) -> Self {
        match unanswered {
            Unanswered::Storage(message) => Self::ForNow(message),
            Unanswered::Refused(error) => error.into(),
        }
    }
}

struct Pending {
    ready: SyncSender<Result<Value, Unanswered>>,
    block: Option<String>,
    began: Instant,
    scope: Option<CallScope>,
    operation: Option<ScopedOperation>,
}

enum ScopedOperation {
    Follow(ScopedFollow),
    Invoke(SurfaceAction),
    CreatorMethod(SurfaceAction, String),
}

struct ScopedFollow {
    worker: Weak<Worker>,
    id: u64,
}

impl Drop for ScopedFollow {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.upgrade() {
            worker.events.unfollow(self.id);
        }
    }
}

struct CallScope {
    caller: SurfaceCaller,
    remaining: u8,
    timeout: Duration,
    departure: Option<Arc<Departure>>,
}

#[derive(Debug)]
pub(super) enum StartFailure {
    Refused(Option<String>),
    OtherRevision(String),
    Missing(String),
    NotRun(String),
    Crashed(String),
    Other(String),
}

impl StartFailure {
    pub fn summary(&self) -> String {
        match self {
            Self::Refused(_) => "The plugin refused to start.",
            Self::OtherRevision(_) => {
                "The plugin asked for an API revision that this server does not support, so the plugin and Paneflow are probably different versions."
            }
            Self::Missing(_) => "The plugin's program could not be started, because it is missing.",
            Self::NotRun(_) => "The plugin's program could not be started.",
            Self::Crashed(ended) => return format!("The plugin crashed ({ended})."),
            Self::Other(_) => "The plugin could not start.",
        }
        .into()
    }

    pub const fn is_tried_again(&self) -> bool {
        matches!(self, Self::Missing(_) | Self::NotRun(_) | Self::Crashed(_))
    }

    pub fn said(self) -> Option<String> {
        match self {
            Self::Refused(said) => said,
            _ => None,
        }
    }
}

impl std::fmt::Display for StartFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(Some(said)) => write!(formatter, "the plugin refused to start: {said}"),
            Self::Refused(None) => formatter.write_str("the plugin refused to start"),
            Self::Crashed(ended) => write!(formatter, "the plugin crashed ({ended})"),
            Self::OtherRevision(detail)
            | Self::Missing(detail)
            | Self::NotRun(detail)
            | Self::Other(detail) => formatter.write_str(detail),
        }
    }
}

impl From<String> for StartFailure {
    fn from(detail: String) -> Self {
        Self::Other(detail)
    }
}

impl From<&str> for StartFailure {
    fn from(detail: &str) -> Self {
        Self::Other(detail.to_owned())
    }
}

#[derive(Clone)]
pub(super) enum Failure {
    Left(String),
    Crashed(String),
    Broken(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Crashed(ended) => write!(formatter, "the plugin crashed ({ended})"),
            Self::Left(detail) | Self::Broken(detail) => formatter.write_str(detail),
        }
    }
}

impl From<Failure> for StartFailure {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Crashed(ended) => Self::Crashed(ended),
            Failure::Left(detail) | Failure::Broken(detail) => Self::Other(detail),
        }
    }
}

fn ended(status: std::process::ExitStatus) -> String {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return format!("signal {signal}");
    }
    match status.code() {
        Some(code) if (0..0x1_0000).contains(&code) => format!("exit status {code}"),
        Some(code) => format!("exit status {code:#x}"),
        None => status.to_string(),
    }
}

struct Tracked {
    handle: SurfaceHandle,
    seen: u64,
    ready: bool,
    renames: Option<Arc<SurfaceRenames>>,
    outbox: Outbox,
}

#[derive(Default)]
struct Outbox {
    sent: u64,
    awaiting: VecDeque<(u64, Instant)>,
    owner: Option<Option<String>>,
}

impl Outbox {
    fn event(
        &mut self,
        id: &str,
        body: Value,
        send: impl FnOnce(&Value) -> Result<(), String>,
    ) -> Result<(), ServeError> {
        if self.awaiting.len() == MAX_EVENTS_WITHOUT_ACK {
            return Err(ServeError::internal(
                "too many unacknowledged plugin events",
            ));
        }
        let seq = self.sent + 1;
        send(&json!({"type": "block.event", "block_id": id, "seq": seq, "event": body}))
            .map_err(ServeError::internal)?;
        self.sent = seq;
        self.awaiting.push_back((seq, Instant::now()));
        Ok(())
    }

    fn owner(
        &mut self,
        id: &str,
        current: Option<String>,
        reason: &str,
        send: impl FnOnce(&Value) -> Result<(), String>,
    ) -> Result<(), ServeError> {
        if self.owner.as_ref() == Some(&current) {
            return Ok(());
        }
        let event = serde_json::to_value(BlockNotice::OwnerChanged {
            block_id: id.into(),
            owner: current.clone(),
            previous: self.owner.clone().flatten(),
            reason: reason.into(),
        })
        .map_err(|error| ServeError::internal(error.to_string()))?;
        self.event(id, event, send)?;
        self.owner = Some(current);
        Ok(())
    }
}

pub(super) struct Connection {
    next: AtomicU64,
    revision: AtomicU64,
    out: SyncSender<Vec<u8>>,
    state: Arc<Mutex<State>>,
    scoped: bool,
    invoke_actions: BTreeSet<String>,
    invoke_creator_actions: BTreeSet<String>,
    session: Mutex<Option<StdioSession>>,
    data: Data,
    _scratch: tempfile::TempDir,
}

impl Connection {
    pub fn open(
        pipes: PipedSession,
        mut hello: Hello,
        scratch: tempfile::TempDir,
        declaration: &Declaration,
        starting: impl FnOnce(&Arc<Self>) -> Result<(), String>,
    ) -> Result<(Arc<Self>, Welcome), StartFailure> {
        let data = Data::listen().map_err(|error| error.to_string())?;
        hello.data_endpoint = Some(data.address());
        let PipedSession {
            session,
            stdout,
            stdin,
        } = pipes;
        let (out, frames) = mpsc::sync_channel(MAX_PENDING);
        let (first, welcome) = mpsc::sync_channel(1);
        let scoped = declaration.lua_source.is_some();
        let link = Arc::new(Self {
            next: AtomicU64::new(1),
            revision: AtomicU64::new(0),
            out,
            state: Arc::new(Mutex::new(State {
                welcome: Some(first),
                scoped_window: scoped.then(ScopedWindow::default),
                subscribe_renames: scoped && declaration.subscribe_renames,
                invoke_creator_methods: declaration.invoke_creator_methods.clone(),
                describe_own_surface: scoped && declaration.describe_own_surface,
                ..State::default()
            })),
            scoped,
            invoke_actions: declaration.invoke_actions.clone(),
            invoke_creator_actions: declaration.invoke_creator_actions.clone(),
            session: Mutex::new(Some(session)),
            data,
            _scratch: scratch,
        });
        starting(&link)?;
        let owner = Arc::downgrade(&link);
        std::thread::Builder::new()
            .name("paneflow-plugin-writer".into())
            .spawn(move || {
                if let Err(error) = write_frames(stdin, &frames)
                    && let Some(link) = owner.upgrade()
                {
                    link.broke(error.to_string());
                }
            })
            .map_err(|error| error.to_string())?;
        let owner = Arc::downgrade(&link);
        std::thread::Builder::new()
            .name("paneflow-plugin-reader".into())
            .spawn(move || read_frames(stdout, &owner))
            .map_err(|error| error.to_string())?;
        let hello =
            serde_json::to_value(HostFrame::Hello(hello)).map_err(|error| error.to_string())?;
        link.send(&hello)?;
        let frame = welcome
            .recv_timeout(START_TIMEOUT)
            .map_err(|_| "the plugin did not answer hello".to_string())?
            .map_err(|detail| link.failure().map_or(detail.into(), StartFailure::from))?;
        if frame["type"] == "bye" {
            let said = frame["reason"].as_str().and_then(super::plugin_text);
            return Err(StartFailure::Refused(said));
        }
        if frame["type"] != "welcome" {
            return Err("the plugin's first message must be welcome".into());
        }
        let welcome: Welcome = serde_json::from_value(frame)
            .map_err(|_| "the plugin sent an invalid welcome".to_string())?;
        if !(API_MIN..=API_MAX).contains(&welcome.api_revision) {
            return Err(StartFailure::OtherRevision(format!(
                "the plugin chose API revision {}, outside the server's range {API_MIN} through {API_MAX}",
                welcome.api_revision
            )));
        }
        link.revision.store(welcome.api_revision, Ordering::Release);
        Ok((link, welcome))
    }

    fn send(&self, frame: &Value) -> Result<(), String> {
        self.enqueue(encode_frame(frame)?)
    }

    fn enqueue(&self, bytes: Vec<u8>) -> Result<(), String> {
        self.out.try_send(bytes).map_err(|error| match error {
            mpsc::TrySendError::Full(_) => "the plugin's send queue is full".to_string(),
            mpsc::TrySendError::Disconnected(_) => "the plugin stopped reading".to_string(),
        })
    }

    fn scoped_reply(
        &self,
        block_id: &str,
        id: u64,
        result: Result<Value, String>,
    ) -> Result<(), String> {
        self.out
            .send(scoped_reply_bytes(block_id, id, result)?)
            .map_err(|error| error.to_string())
    }

    pub fn data(&self) -> &Data {
        &self.data
    }

    pub fn supports_data_protocol(&self) -> bool {
        self.revision.load(Ordering::Acquire) >= DATA_REVISION
    }

    pub fn supports_delegation(&self) -> bool {
        self.revision.load(Ordering::Acquire) >= DELEGATION_REVISION
    }

    pub fn request(&self, frame: Value, timeout: Duration) -> Result<Value, ServeError> {
        self.request_with_caller(frame, timeout, None)
    }

    pub fn request_with_caller(
        &self,
        frame: Value,
        timeout: Duration,
        caller: Option<SurfaceCaller>,
    ) -> Result<Value, ServeError> {
        Ok(self.ask(frame, timeout, caller)?)
    }

    pub fn save(&self, frame: Value, timeout: Duration) -> Result<(), NotSaved> {
        self.ask(frame, timeout, None)?;
        Ok(())
    }

    fn ask(
        &self,
        mut frame: Value,
        timeout: Duration,
        caller: Option<SurfaceCaller>,
    ) -> Result<Value, Unanswered> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (ready, reply) = mpsc::sync_channel(1);
        let watch_departure = self.scoped && caller.is_some();
        let departure = watch_departure.then(Departure::current).flatten();
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(reason) = &state.closed {
                return Err(reason.to_string().into());
            }
            if state.pending.len() >= MAX_PENDING {
                return Err(String::from("too many plugin requests are pending").into());
            }
            if let Some(window) = state.scoped_window.as_mut() {
                window.request(id)?;
            }
            state.pending.insert(
                id,
                Pending {
                    ready,
                    block: match frame["type"].as_str() {
                        Some("block.call" | "block.create" | "block.restore") => {
                            frame["block_id"].as_str().map(str::to_owned)
                        }
                        _ => None,
                    },
                    began: Instant::now(),
                    scope: caller
                        .filter(|caller| {
                            self.supports_delegation()
                                && frame["type"] == "block.call"
                                && caller.client_id.is_some()
                        })
                        .map(|caller| CallScope {
                            caller,
                            remaining: MAX_DELEGATED_REQUESTS,
                            timeout,
                            departure,
                        }),
                    operation: None,
                },
            );
        }
        let _departure = if watch_departure {
            let state = Arc::downgrade(&self.state);
            paneflow_host::departure::when_the_caller_leaves(move || {
                if let Some(state) = state.upgrade()
                    && let Some(pending) = state
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .pending
                        .get_mut(&id)
                {
                    pending.scope = None;
                    pending.operation = None;
                }
            })
        } else {
            None
        };
        frame["id"] = json!(id);
        frame["timeout_ms"] = json!(timeout.as_millis());
        let sent = self.send(&frame);
        let submitted = sent.is_ok();
        let reply =
            sent.map_err(Unanswered::from)
                .and_then(|()| match reply.recv_timeout(timeout) {
                    Ok(reply) => reply,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        Err(String::from("the plugin stopped").into())
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        {
                            let mut state =
                                self.state.lock().unwrap_or_else(PoisonError::into_inner);
                            if let Some(pending) = state.pending.remove(&id)
                                && let Some(block) = pending.block
                                && state.stalled.len() < MAX_PENDING
                            {
                                state.stalled.insert(id, (block, pending.began));
                            }
                        }
                        let _ =
                            self.send(&json!({"type": "cancel", "id": id, "cause": "abandoned"}));
                        Err(String::from("the plugin did not answer before the deadline").into())
                    }
                });
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.pending.remove(&id);
        if !submitted && let Some(window) = state.scoped_window.as_mut() {
            window.requests.remove(&id);
        }
        reply
    }

    pub fn track(&self, id: String, handle: SurfaceHandle) -> Result<(), ServeError> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(reason) = &state.closed {
            return Err(ServeError::internal(reason.to_string()));
        }
        let sent = state
            .scoped_window
            .as_ref()
            .and_then(|window| window.events.get(&id))
            .and_then(|events| events.back().copied())
            .unwrap_or_default();
        let subscribed = state.subscribe_renames;
        let std::collections::btree_map::Entry::Vacant(slot) = state.surfaces.entry(id) else {
            return Err(ServeError::internal("this block is already running"));
        };
        let renames = subscribed.then(|| handle.watch_renames()).flatten();
        slot.insert(Tracked {
            handle,
            seen: 0,
            ready: false,
            renames,
            outbox: Outbox {
                sent,
                ..Outbox::default()
            },
        });
        Ok(())
    }

    pub fn forget(&self, id: &str) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.surfaces.remove(id);
        for pending in state
            .pending
            .values_mut()
            .filter(|pending| pending.block.as_deref() == Some(id))
        {
            pending.operation = None;
        }
    }

    pub fn blocks(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .surfaces
            .iter()
            .filter(|(_, block)| block.ready)
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub fn is_idle(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .surfaces
            .is_empty()
    }

    pub fn ready(&self, id: &str) {
        if let Some(block) = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .surfaces
            .get_mut(id)
        {
            block.ready = true;
        }
    }

    pub fn notice(&self, id: &str, notice: &BlockNotice) {
        if self.supports_data_protocol()
            && let Ok(event) = serde_json::to_value(notice)
        {
            let _ = self.event(id, event);
        }
    }

    pub fn revoke_renames(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.subscribe_renames = false;
        for surface in state.surfaces.values_mut() {
            surface.renames = None;
        }
    }

    pub fn restrict_creator_methods(&self, allowed: &BTreeSet<String>) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .invoke_creator_methods
            .retain(|name| allowed.contains(name));
    }

    pub fn revoke_own_surface(&self) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .describe_own_surface = false;
    }

    pub fn deliver_renames(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !state.subscribe_renames || state.closed.is_some() {
            return;
        }
        let State {
            surfaces,
            scoped_window,
            ..
        } = &mut *state;
        for (id, surface) in surfaces {
            if surface.ready
                && let Some(renames) = &surface.renames
            {
                renames.deliver(|surface_id, seq| {
                    let event = json!({
                        "type": "surface.renamed",
                        "payload": {"surface_id": surface_id, "seq": seq}
                    });
                    surface
                        .outbox
                        .event(id, event, |frame| self.send_event(scoped_window, id, frame))
                        .is_ok()
                });
            }
        }
    }

    pub fn event(&self, id: &str, body: Value) -> Result<(), ServeError> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(reason) = &state.closed {
            return Err(ServeError::internal(reason.to_string()));
        }
        let State {
            surfaces,
            scoped_window,
            ..
        } = &mut *state;
        let surface = surfaces
            .get_mut(id)
            .ok_or_else(|| ServeError::internal("the plugin block is no longer running"))?;
        surface
            .outbox
            .event(id, body, |frame| self.send_event(scoped_window, id, frame))
    }

    fn send_event(
        &self,
        window: &mut Option<ScopedWindow>,
        id: &str,
        frame: &Value,
    ) -> Result<(), String> {
        match window {
            Some(window) => window.event(id, frame, |frame| self.send(frame)),
            None => self.send(frame),
        }
    }

    pub fn owner(&self, id: &str, owner: Option<String>, reason: &str) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let State {
            closed,
            surfaces,
            scoped_window,
            ..
        } = &mut *state;
        if closed.is_none()
            && let Some(surface) = surfaces.get_mut(id)
            && surface.ready
        {
            let _ = surface.outbox.owner(id, owner, reason, |frame| {
                self.send_event(scoped_window, id, frame)
            });
        }
    }

    fn action(self: &Arc<Self>, frame: &Value) -> Result<(), String> {
        let id = frame
            .get("block_id")
            .and_then(Value::as_str)
            .ok_or("action has no block ID")?;
        let seq = frame
            .get("seq")
            .and_then(Value::as_u64)
            .ok_or("action has no sequence")?;
        let handle = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(surface) = state.surfaces.get_mut(id) else {
                return Ok(());
            };
            if seq > surface.seen {
                surface.seen = seq;
                Some(surface.handle.clone())
            } else {
                None
            }
        };
        if let Some(handle) = handle {
            let action = &frame["action"];
            let body = &action["payload"];
            match action["type"].as_str() {
                Some("event") => {
                    if let Some(name) = body["name"].as_str() {
                        let _ = handle.emit(name, body["payload"].clone());
                    }
                }
                Some("checkpoint") => handle.changed(),
                Some("api") => self.delegated_api(id, body)?,
                _ => {}
            }
        }
        self.send(&json!({"type": "ack", "block_id": id, "seq": seq}))
    }

    fn delegated_api(self: &Arc<Self>, block: &str, body: &Value) -> Result<(), String> {
        let Some(request) = body["id"].as_u64().filter(|id| *id != 0) else {
            return Ok(());
        };
        if self.scoped {
            let started = match body["method"].as_str() {
                Some("events.follow") => self.start_follow(block, body),
                Some("action.invoke") => self.start_action(block, body),
                Some(OWN_SURFACE_PROJECTION) => {
                    if let Err(error) = self.own_surface(block, body) {
                        let _ = scoped_reply_bytes(block, request, Err(error))
                            .and_then(|bytes| self.enqueue(bytes));
                    }
                    return Ok(());
                }
                _ => return self.scoped_reply(block, request, self.describe(block, body)),
            };
            if let Err(error) = started {
                self.scoped_reply(block, request, Err(error))?;
            }
        } else {
            let (result, error) = match self.describe(block, body) {
                Ok(result) => (Some(result), None),
                Err(error) => (None, Some(error)),
            };
            let _ = self.event(
                block,
                json!({"type": "api_response", "payload": ApiResponse {id: request, result, error}}),
            );
        }
        Ok(())
    }

    fn own_surface(&self, block: &str, body: &Value) -> Result<(), String> {
        let request: ApiAction = serde_json::from_value(body.clone()).map_err(|_| NO_API_GRANT)?;
        if request.call_id != 0 || request.target.is_some() || !request.args.is_empty() {
            return Err("this projection takes no arguments or target".into());
        }
        let handle = {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            Self::projection_handle(&state, block)?.clone()
        };
        let (snapshot, action) = projection::prepare(&handle)?;
        let bytes = scoped_reply_bytes(block, request.id, Ok(snapshot))?;
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !Self::projection_handle(&state, block)?.same_instance(&handle) {
            return Err("the surface projection ended".into());
        }
        action
            .lifetime
            .while_active(|| self.enqueue(bytes))
            .ok_or_else(|| "the surface projection ended".to_string())?
    }

    fn projection_handle<'a>(
        state: &'a State,
        block: &str,
    ) -> Result<&'a SurfaceHandle, &'static str> {
        if !state.describe_own_surface {
            return Err("this Lua plugin has not been granted its surface projection");
        }
        if state.closed.is_some() {
            return Err("the surface projection ended");
        }
        state
            .surfaces
            .get(block)
            .filter(|surface| surface.ready)
            .map(|surface| &surface.handle)
            .ok_or("the surface instance is not ready")
    }

    fn start_action(self: &Arc<Self>, block: &str, body: &Value) -> Result<(), String> {
        let action: ApiAction = serde_json::from_value(body.clone()).map_err(|_| NO_API_GRANT)?;
        let (handle, caller, departure) = self.scope(block, action.call_id)?;
        let call_id = action.call_id;
        let request = action.id;
        let invocation = Invocation::from_action(action)?;
        let creator_target = if self.invoke_creator_actions.contains(&invocation.name) {
            Some(CreatorTarget::Action)
        } else if self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .invoke_creator_methods
            .contains(&invocation.name)
        {
            Some(CreatorTarget::Method)
        } else {
            None
        };
        if let Some(target) = creator_target {
            let method = matches!(target, CreatorTarget::Method).then(|| invocation.name.clone());
            let (dispatch, operation) = invocation.resolve_creator(&handle, &caller, target)?;
            let operation = match method {
                Some(name) => ScopedOperation::CreatorMethod(operation, name),
                None => ScopedOperation::Invoke(operation),
            };
            self.register_operation(block, call_id, operation)?;
            let result = self.finish_operation(
                call_id,
                block,
                request,
                dispatch,
                "the surface action ended",
            );
            if result.is_err() {
                self.cancel_operation(call_id);
            }
            return result;
        }
        if !self.invoke_actions.contains(&invocation.name) {
            return Err("this Lua plugin has not been granted that action".into());
        }
        let (worker, params, operation) = invocation.prepare(&handle, &caller, departure)?;
        let lifetime = Arc::clone(&operation.lifetime);
        self.register_operation(block, call_id, ScopedOperation::Invoke(operation))?;
        let link = Arc::downgrade(self);
        let block = block.to_string();
        let started = worker.config.begin_surface_action(
            params,
            lifetime,
            Box::new(move |result| {
                let Some(link) = link.upgrade() else { return };
                let ended = "the surface action ended";
                let result = result.map_err(|error| error.message).and_then(|outcome| {
                    let worker = handle
                        .event_worker_for(&caller)
                        .map_err(|_| ended.to_string())?;
                    if !caller
                        .client_id
                        .as_ref()
                        .is_some_and(|client| worker.core.host().client_connected(client))
                    {
                        return Err(ended.into());
                    }
                    link.finish_operation(
                        call_id,
                        &block,
                        request,
                        json!({"result":outcome.result}),
                        ended,
                    )
                });
                if let Err(error) = result {
                    link.cancel_operation(call_id);
                    let _ = scoped_reply_bytes(&block, request, Err(error))
                        .and_then(|bytes| link.enqueue(bytes));
                }
            }),
        );
        if let Err(error) = started {
            self.cancel_operation(call_id);
            return Err(error.message);
        }
        Ok(())
    }

    fn start_follow(self: &Arc<Self>, block: &str, body: &Value) -> Result<(), String> {
        let action: ApiAction = serde_json::from_value(body.clone()).map_err(|_| NO_API_GRANT)?;
        let (handle, caller, _) = self.scope(block, action.call_id)?;
        let wait_ms = action.args.get("wait_ms").and_then(Value::as_u64);
        let wait = wait_ms
            .map(Duration::from_millis)
            .filter(|wait| !wait.is_zero() && *wait <= SURFACE_CALLBACK_WAIT);
        if action.target.is_some()
            || action.args.len() != 2
            || action.args.get("type").and_then(Value::as_str) != Some("surface.renamed")
        {
            return Err("only a wait for this block's surface.renamed event is available".into());
        }
        let wait = wait.ok_or("the event wait must fit within the Lua callback deadline")?;
        let worker = handle
            .event_worker_for(&caller)
            .map_err(|error| error.message)?;
        crate::registry::registry()
            .and_then(|registry| {
                registry.authorize_stream(
                    "events.follow",
                    &json!({"types":["surface.renamed"]}),
                    &caller.principal,
                )
            })
            .map_err(|error| error.message)?;
        let subscription = worker
            .events
            .follow(
                None,
                None,
                Filter::for_surface(&["surface.renamed", "surface.closed"], handle.id()),
            )
            .map_err(|_| "the surface subscription could not start")?;
        let lease = ScopedFollow {
            worker: Arc::downgrade(&worker),
            id: subscription.id,
        };
        handle
            .event_worker_for(&caller)
            .map_err(|error| error.message)?;
        self.register_operation(block, action.call_id, ScopedOperation::Follow(lease))?;
        let link = Arc::clone(self);
        let block = block.to_string();
        let call_id = action.call_id;
        let request = action.id;
        let spawn = std::thread::Builder::new()
            .name("paneflow-lua-surface-follow".into())
            .spawn(move || {
                let result = match subscription.next(wait) {
                    Delivery::Event(event) if event.kind == "surface.renamed" => {
                        serde_json::from_str::<Value>(&event.line)
                            .map(|event| json!({"event": event}))
                            .map_err(|error| error.to_string())
                    }
                    Delivery::Quiet => Ok(json!({})),
                    Delivery::Event(_) | Delivery::Closed | Delivery::Overflowed => {
                        Err("the surface subscription ended".into())
                    }
                };
                let returned = result.and_then(|value| {
                    handle
                        .event_worker_for(&caller)
                        .map_err(|_| "the surface subscription ended".to_string())?;
                    link.finish_operation(
                        call_id,
                        &block,
                        request,
                        value,
                        "the surface subscription ended",
                    )
                });
                if let Err(error) = returned {
                    link.cancel_operation(call_id);
                    let _ = link.scoped_reply(&block, request, Err(error));
                }
            });
        if let Err(error) = spawn {
            self.cancel_operation(call_id);
            return Err(error.to_string());
        }
        Ok(())
    }

    fn register_operation(
        &self,
        block: &str,
        call_id: u64,
        operation: ScopedOperation,
    ) -> Result<(), String> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !state
            .surfaces
            .get(block)
            .is_some_and(|surface| surface.ready)
        {
            return Err(NO_API_GRANT.into());
        }
        let pending = state.pending.get_mut(&call_id).ok_or(NO_API_GRANT)?;
        if pending.operation.is_some()
            || !pending.scope.as_ref().is_some_and(|scope| {
                pending.block.as_deref() == Some(block) && pending.began.elapsed() < scope.timeout
            })
        {
            return Err(NO_API_GRANT.into());
        }
        pending.operation = Some(operation);
        Ok(())
    }

    fn finish_operation(
        &self,
        call_id: u64,
        block: &str,
        request: u64,
        value: Value,
        ended: &str,
    ) -> Result<(), String> {
        let bytes = scoped_reply_bytes(block, request, Ok(value))?;
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let State {
            pending,
            invoke_creator_methods,
            ..
        } = &mut *state;
        let pending = pending.get_mut(&call_id).ok_or(ended)?;
        let scope = pending
            .scope
            .as_ref()
            .filter(|scope| pending.began.elapsed() < scope.timeout)
            .ok_or(ended)?;
        let operation = pending.operation.as_ref().ok_or(ended)?;
        if let ScopedOperation::CreatorMethod(_, name) = operation
            && !invoke_creator_methods.contains(name)
        {
            return Err(
                "this Lua plugin no longer has permission to call that creator method".into(),
            );
        }
        let enqueue = || match operation {
            ScopedOperation::Follow(follow) => {
                let _worker = follow.worker.upgrade().ok_or(ended)?;
                self.enqueue(bytes)
            }
            ScopedOperation::Invoke(action) | ScopedOperation::CreatorMethod(action, _) => action
                .lifetime
                .while_active(|| self.enqueue(bytes))
                .ok_or(ended)?,
        };
        match scope.departure.as_ref() {
            Some(departure) => departure.while_present(enqueue).ok_or(ended)?,
            None => enqueue(),
        }?;
        pending.operation = None;
        Ok(())
    }

    fn cancel_operation(&self, call_id: u64) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(pending) = state.pending.get_mut(&call_id) {
            pending.operation = None;
        }
    }

    fn scope(
        &self,
        id: &str,
        call_id: u64,
    ) -> Result<(SurfaceHandle, SurfaceCaller, Option<Arc<Departure>>), &'static str> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let handle = state
            .surfaces
            .get(id)
            .filter(|surface| surface.ready)
            .ok_or(NO_API_GRANT)?
            .handle
            .clone();
        let pending = state.pending.get_mut(&call_id).ok_or(NO_API_GRANT)?;
        let scope = pending
            .scope
            .as_mut()
            .filter(|scope| {
                pending.block.as_deref() == Some(id) && pending.began.elapsed() < scope.timeout
            })
            .ok_or(NO_API_GRANT)?;
        scope.remaining = scope
            .remaining
            .checked_sub(1)
            .ok_or("the plugin's call has used its server request allowance")?;
        Ok((handle, scope.caller.clone(), scope.departure.clone()))
    }

    fn describe(&self, block: &str, body: &Value) -> Result<Value, String> {
        let action: ApiAction = serde_json::from_value(body.clone()).map_err(|_| NO_API_GRANT)?;
        let (handle, caller, _) = self.scope(block, action.call_id)?;
        if action
            .target
            .as_deref()
            .is_some_and(|target| target != block)
            || action.method != "surface.describe"
            || !action.args.is_empty()
        {
            return Err("only surface.describe of this block is available during the call".into());
        }
        handle.describe_for(&caller).map_err(|error| error.message)
    }

    fn issue_ticket(&self, frame: Value) -> Result<(), String> {
        let PluginFrame::IssueTicket {
            id,
            call_id,
            block_id,
            reference,
            subprotocol,
        } = serde_json::from_value(frame).map_err(|error| error.to_string())?
        else {
            return Err("the plugin sent an invalid ticket request".into());
        };
        let (result, error) =
            match self.ticket(&block_id, call_id, &reference, subprotocol.as_deref()) {
                Ok(ticket) => (Some(ticket), None),
                Err(message) => (
                    None,
                    Some(ReplyError {
                        code: "refused".into(),
                        message,
                    }),
                ),
            };
        let reply = serde_json::to_value(HostFrame::Reply { id, result, error })
            .map_err(|error| error.to_string())?;
        self.send(&reply)
    }

    fn ticket(
        &self,
        block: &str,
        call_id: u64,
        reference: &str,
        subprotocol: Option<&str>,
    ) -> Result<TicketResult, String> {
        let (handle, caller, _) = self.scope(block, call_id)?;
        handle.worker_for(&caller).map_err(|error| error.message)?;
        let issued = caller
            .ticket_issuer
            .ok_or(NO_API_GRANT)?
            .issue(reference, subprotocol)?;
        let ticket = issued["ticket"]
            .as_str()
            .ok_or("the server issued no ticket")?;
        let expires_ms = issued["expires_in_ms"]
            .as_u64()
            .ok_or("the server issued no ticket lifetime")?;
        Ok(TicketResult {
            ticket: ticket.into(),
            expires_ms,
        })
    }

    pub fn failure(&self) -> Option<Failure> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .closed
            .clone()
    }

    pub fn pid(&self) -> Option<u32> {
        self.session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .and_then(StdioSession::id)
    }

    pub fn stalls(&self) -> BTreeMap<String, Duration> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut stalled = BTreeMap::new();
        for (block, began) in
            state
                .stalled
                .values()
                .map(|(block, began)| (block, *began))
                .chain(
                    state
                        .pending
                        .values()
                        .filter_map(|pending| Some((pending.block.as_ref()?, pending.began))),
                )
                .chain(state.surfaces.iter().filter_map(|(block, surface)| {
                    Some((block, surface.outbox.awaiting.front()?.1))
                }))
        {
            let age = began.elapsed();
            let oldest = stalled.entry(block.clone()).or_insert(age);
            *oldest = (*oldest).max(age);
        }
        stalled
    }

    pub fn take_faults(&self) -> BTreeMap<String, String> {
        std::mem::take(
            &mut self
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .faults,
        )
    }

    pub fn ping(&self, now: Instant) {
        let id = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.closed.is_some() {
                return;
            }
            if let Some((_, sent)) = state.ping {
                if now.saturating_duration_since(sent) >= PING_TIMEOUT {
                    drop(state);
                    self.fail("the plugin did not answer a presence check".into());
                }
                return;
            }
            let last = *state.pinged.get_or_insert(now);
            if now.saturating_duration_since(last) < PING_EVERY {
                return;
            }
            let id = self.next.fetch_add(1, Ordering::Relaxed);
            state.pinged = Some(now);
            state.ping = Some((id, now));
            id
        };
        if let Err(error) =
            self.send(&json!({"type": "ping", "id": id, "timeout_ms": PING_TIMEOUT.as_millis()}))
        {
            self.broke(error);
        }
    }

    pub fn interrupt(&self, message: String) {
        self.fail(message);
    }

    fn receive(self: &Arc<Self>, frame: Value) -> Result<(), String> {
        match frame.get("type").and_then(Value::as_str) {
            Some("reply") => {
                let id = frame
                    .get("id")
                    .and_then(Value::as_u64)
                    .ok_or("reply has no request ID")?;
                let pending = {
                    let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                    state.stalled.remove(&id);
                    if let Some(window) = state.scoped_window.as_mut() {
                        window.requests.remove(&id);
                    }
                    if state.ping.is_some_and(|(ping, _)| ping == id) {
                        state.ping = None;
                    }
                    state.pending.remove(&id)
                };
                if let Some(pending) = pending {
                    let result =
                        if let Some(error) = frame.get("error").filter(|error| !error.is_null()) {
                            let code = error["code"].as_str().unwrap_or("error");
                            let message = error["message"]
                                .as_str()
                                .unwrap_or("the plugin refused the request");
                            let refusal = format!("{code}: {message}");
                            Err(if code == STORAGE_ERROR {
                                Unanswered::Storage(refusal)
                            } else {
                                refusal.into()
                            })
                        } else {
                            Ok(frame.get("result").cloned().unwrap_or(Value::Null))
                        };
                    let _ = pending.ready.send(result);
                }
            }
            Some("block.action") => self.action(&frame)?,
            Some("host.issue_ticket") if self.supports_delegation() => self.issue_ticket(frame)?,
            Some("block.fault") => {
                let id = frame
                    .get("block_id")
                    .and_then(Value::as_str)
                    .ok_or("fault has no block ID")?;
                let message = frame
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("the block faulted");
                let detail = frame["stack"]
                    .as_str()
                    .filter(|stack| !stack.is_empty())
                    .map_or_else(
                        || message.to_string(),
                        |stack| format!("{message}\n{stack}"),
                    );
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                if state.surfaces.contains_key(id) {
                    state.faults.insert(id.to_string(), detail);
                }
            }
            Some("ack") => {
                if let (Some(block), Some(ack)) =
                    (frame["block_id"].as_str(), frame["seq"].as_u64())
                {
                    let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Some(window) = state.scoped_window.as_mut() {
                        window.ack(block, ack);
                    }
                    if let Some(surface) = state.surfaces.get_mut(block)
                        && ack <= surface.outbox.sent
                    {
                        while surface
                            .outbox
                            .awaiting
                            .front()
                            .is_some_and(|(sequence, _)| *sequence <= ack)
                        {
                            surface.outbox.awaiting.pop_front();
                        }
                    }
                }
            }
            Some("stopping") => {}
            Some("bye") => {
                let reason = frame["reason"]
                    .as_str()
                    .filter(|reason| !reason.is_empty())
                    .unwrap_or("the plugin stopped");
                self.closed(Failure::Left(reason.to_string()));
                return Err(reason.to_string());
            }
            Some(_) => {
                let now = Instant::now();
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                while state
                    .rejected
                    .front()
                    .is_some_and(|at| now.saturating_duration_since(*at) >= Duration::from_secs(60))
                {
                    state.rejected.pop_front();
                }
                state.rejected.push_back(now);
                if state.rejected.len() > 20 {
                    return Err("the plugin sent too many unsupported control messages".into());
                }
                drop(state);
                if let Some(id) = frame.get("id").and_then(Value::as_u64) {
                    self.send(&json!({"type": "reply", "id": id, "error": {
                        "code": "permission_denied",
                        "message": NO_API_GRANT
                    }}))?;
                }
            }
            None => return Err("a plugin frame has no type".into()),
        }
        Ok(())
    }

    fn welcome(&self, frame: Value) -> bool {
        let reply = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .welcome
            .take();
        reply.is_some_and(|reply| reply.send(Ok(frame)).is_ok())
    }

    fn closed(&self, reason: Failure) {
        self.data.stop();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.closed.is_some() {
            return;
        }
        if let Some(welcome) = state.welcome.take() {
            let _ = welcome.send(Err(reason.to_string()));
        }
        for (_, pending) in state.pending.drain() {
            let _ = pending.ready.send(Err(reason.to_string().into()));
        }
        state.scoped_window = None;
        state.closed = Some(reason);
    }

    fn fail(&self, reason: String) {
        let mut session = self.session.lock().unwrap_or_else(PoisonError::into_inner);
        self.closed(Failure::Broken(reason));
        if let Some(mut session) = session.take() {
            session.kill();
        }
    }

    fn broke(&self, reason: String) {
        let mut held = self.session.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(session) = held.as_mut() else {
            self.closed(Failure::Broken(reason));
            return;
        };
        let failure = session
            .wait_for_exit(CRASH_GRACE)
            .map_or(Failure::Broken(reason), |status| {
                Failure::Crashed(ended(status))
            });
        self.closed(failure);
        session.kill();
        *held = None;
    }

    pub fn cancel_start(&self) {
        self.fail("the server stopped while the plugin started".into());
    }

    pub fn stop(&self) {
        let session = self
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(mut session) = session {
            let _ = self.send(&json!({"type": "shutdown", "grace_ms": EXIT_GRACE.as_millis()}));
            let _ = session.wait_for_exit(EXIT_GRACE);
            session.kill();
        }
        self.closed(Failure::Left("the server stopped the plugin".into()));
    }
}

fn encode_frame(frame: &Value) -> Result<Vec<u8>, String> {
    let bytes = serde_json::to_vec(frame).map_err(|error| error.to_string())?;
    if bytes.len() > MAX_FRAME {
        return Err("the plugin message is too large".into());
    }
    Ok(bytes)
}

fn scoped_reply_bytes(
    block_id: &str,
    id: u64,
    result: Result<Value, String>,
) -> Result<Vec<u8>, String> {
    let (result, error) = match result {
        Ok(value) => (Some(value), None),
        Err(message) => (None, Some(message)),
    };
    encode_frame(&json!({
        "type": "block.event",
        "block_id": block_id,
        "seq": SCOPED_REPLY_SEQ,
        "event": {"type": "api_response", "payload": ApiResponse { id, result, error }},
    }))
}

fn write_frames(mut stdin: impl Write, frames: &Receiver<Vec<u8>>) -> std::io::Result<()> {
    for frame in frames {
        stdin.write_all(&frame)?;
        stdin.write_all(b"\n")?;
        stdin.flush()?;
    }
    Ok(())
}

fn read_frame(reader: &mut impl std::io::BufRead, buffer: &mut Vec<u8>) -> Result<Value, String> {
    let bytes = read_control(reader, buffer).map_err(|error| error.to_string())?;
    if bytes == 0 {
        return Err("the plugin closed its output".into());
    }
    serde_json::from_slice(buffer).map_err(|_| "the plugin sent invalid JSON".into())
}

fn read_frames(stdout: impl Read, owner: &Weak<Connection>) {
    let mut reader = BufReader::new(stdout);
    let mut buffer = Vec::new();
    let mut welcomed = false;
    loop {
        let frame = read_frame(&mut reader, &mut buffer);
        let Some(link) = owner.upgrade() else { return };
        let frame = match frame {
            Ok(frame) => frame,
            Err(error) => return link.broke(error),
        };
        if !welcomed {
            if !link.welcome(frame) {
                return;
            }
            welcomed = true;
        } else if let Err(error) = link.receive(frame) {
            return link.fail(error);
        }
    }
}

pub(super) fn fields(kind: &str, id: &str) -> Map<String, Value> {
    Map::from_iter([("type".into(), json!(kind)), ("block_id".into(), json!(id))])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::unwrap_used)]
    fn scoped_window_releases_credit_only_as_frames_are_acknowledged() {
        let mut window = ScopedWindow::default();
        for id in 0..CONTROL_PENDING_REQUESTS as u64 {
            window.request(id).unwrap();
        }
        assert!(window.request(100).is_err());
        window.requests.remove(&0);
        window.request(100).unwrap();

        assert!(
            window
                .event("live", &json!({"seq": 1}), |_| Err("write failed".into()))
                .is_err()
        );
        assert_eq!(window.unacknowledged, 0);
        for seq in 1..=CONTROL_PENDING_EVENTS as u64 / 2 {
            for block in ["closing", "live"] {
                window
                    .event(block, &json!({"seq": seq}), |_| Ok(()))
                    .unwrap();
            }
        }
        let next = CONTROL_PENDING_EVENTS as u64 / 2 + 1;
        assert!(
            window
                .event("live", &json!({"seq": next}), |_| Ok(()))
                .is_err()
        );
        window.ack("closing", 1);
        window
            .event("live", &json!({"seq": next}), |_| Ok(()))
            .unwrap();
        assert_eq!(window.unacknowledged, CONTROL_PENDING_EVENTS);
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn owner_delivery_retries_with_the_current_owner_after_backpressure() {
        let mut outbox = Outbox::default();
        let mut frames = Vec::new();
        outbox
            .owner("block", Some("first".into()), "taken", |frame| {
                frames.push(frame.clone());
                Ok(())
            })
            .unwrap();
        assert!(
            outbox
                .owner("block", Some("second".into()), "taken", |_| Err(
                    "full".into()
                ))
                .is_err()
        );
        outbox
            .awaiting
            .resize(MAX_EVENTS_WITHOUT_ACK, (1, Instant::now()));
        assert!(
            outbox
                .owner("block", Some("second".into()), "taken", |_| Ok(()))
                .is_err()
        );
        outbox.awaiting.clear();
        outbox
            .owner("block", Some("third".into()), "synchronized", |frame| {
                frames.push(frame.clone());
                Ok(())
            })
            .unwrap();
        assert_eq!(frames[1]["event"]["payload"]["previous"], "first");
        assert_eq!(frames[1]["event"]["payload"]["owner"], "third");
        assert_eq!(frames[1]["seq"], 2);
        outbox
            .owner("block", None, "released", |frame| {
                frames.push(frame.clone());
                Ok(())
            })
            .unwrap();
        assert_eq!(frames[2]["event"]["payload"]["previous"], "third");
        assert_eq!(frames[2]["event"]["payload"]["owner"], Value::Null);
    }
}
