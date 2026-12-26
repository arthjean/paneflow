use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use paneflow_api::history::{
    DETACHED_SURFACES_REVISION, REMOTE_SURFACES_REVISION, SURFACE_TYPES_REVISION,
    TERMINAL_FILES_REVISION,
};
use paneflow_api::methods::facts::ForegroundProcess;
use paneflow_api::methods::hosts::Host;
use paneflow_config::schema::SessionId;
use paneflow_wire::bytes::{BYTES_SUBPROTOCOL, ByteStream};
use paneflow_wire::data::{DataStream, InbandScanner, Piece, StreamRead, Ticket};
use paneflow_wire::link::{Link, LinkError, LinkEvent, LinkHello, ReconnectBackoff};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::agent::AgentEvent;
use crate::data_stream::{StreamMessage, TERMINAL_SUBPROTOCOL, read_snapshot};
use crate::host::{CellSize, CreatedSession, HostError, SessionAppearance, SessionHost};
use crate::protocol::{ERR_CONFLICT, ERR_HOST_UNREACHABLE, ERR_INTERNAL, ERR_INVALID_PARAMS};
use crate::ssh::Questions;
use crate::worker_lane::ERR_NOT_FOUND;

mod heard;
mod records;
mod relay;
mod terminal;

pub(crate) use terminal::{FarChild, FarPty};

const CALL_TIMEOUT: Duration = Duration::from_secs(20);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
const READ_SLICE: Duration = Duration::from_millis(250);
const RECONNECT_FIRST: Duration = Duration::from_secs(1);
const RECONNECT_CEILING: Duration = Duration::from_secs(30);
const AGENT_FOLLOW: &str = "agent.follow";
const TERMINAL_TYPE: &str = "terminal";
const NEW_WORKSPACE: u64 = 1 << 52;
const CLIENT_KIND: &str = "server";
const STOPPED_EXIT: u32 = 1;

pub(crate) const LONGEST_REASON: u64 = 8 * 1024;

pub(crate) fn told(reason: &str) -> String {
    heard::line(reason)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, PartialEq)]
pub struct FarError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl FarError {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: heard::line(&message.into()),
            data: None,
        }
    }

    fn invalid(message: impl Into<String>) -> Self {
        Self::new(ERR_INVALID_PARAMS, message)
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self::new(ERR_NOT_FOUND, message)
    }

    fn unreachable(message: impl Into<String>) -> Self {
        Self::new(ERR_HOST_UNREACHABLE, message)
    }

    fn answered(label: &str, error: LinkError) -> Self {
        if error.is_transport() {
            return Self::unreachable(format!("{label} did not answer: {}", error.message));
        }
        Self {
            code: match error.code.as_str() {
                "conflict" => ERR_CONFLICT,
                _ => crate::client::legacy_code(&error),
            },
            message: heard::line(&format!("{label}: {}", error.message)),
            data: error.data.map(|data| heard::data(*data)),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FarRequest {
    pub variant: String,
    pub options: Map<String, Value>,
    pub label: Option<String>,
}

#[derive(Debug)]
pub struct FarTerminal {
    pub terminal: Arc<Far>,
    pub types_its_command: bool,
}

#[derive(Debug)]
pub struct FarSession {
    pub created: Option<CreatedSession>,
    pub types_its_command: bool,
}

impl From<paneflow_wire::ApiError> for FarError {
    fn from(error: paneflow_wire::ApiError) -> Self {
        Self::new(
            match error.code {
                paneflow_wire::ErrorCode::BadRequest => ERR_INVALID_PARAMS,
                paneflow_wire::ErrorCode::NotFound => ERR_NOT_FOUND,
                _ => ERR_INTERNAL,
            },
            error.message,
        )
    }
}

impl From<HostError> for FarError {
    fn from(error: HostError) -> Self {
        Self::new(ERR_INTERNAL, error.to_string())
    }
}

type Terminals = Mutex<HashMap<String, Weak<Far>>>;

pub struct Machine {
    record: String,
    label: String,
    link: Link,
    questions: Questions,
    revision: u32,
    windows: bool,
    host_id: Option<String>,
    workspace: Mutex<Option<u64>>,
    terminals: Arc<Terminals>,
    opening: AtomicUsize,
    relays: Arc<Relays>,
}

impl std::fmt::Debug for Machine {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Machine")
            .field("record", &self.record)
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
struct Relays {
    running: Mutex<usize>,
    ended: Condvar,
}

struct Relaying(Arc<Relays>);

impl Relaying {
    fn on(relays: &Arc<Relays>) -> Self {
        *lock(&relays.running) += 1;
        Self(Arc::clone(relays))
    }
}

impl Drop for Relaying {
    fn drop(&mut self) {
        *lock(&self.0.running) -= 1;
        self.0.ended.notify_all();
    }
}

struct Opening<'a>(&'a Machine);

impl<'a> Opening<'a> {
    fn on(machine: &'a Machine) -> Self {
        machine.opening.fetch_add(1, Ordering::AcqRel);
        Self(machine)
    }
}

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        self.0.opening.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug, Default)]
struct Known {
    machine: Weak<Machine>,
    failed: Option<(Instant, FarError)>,
    questions: Option<Questions>,
}

#[derive(Debug, Default)]
pub struct Machines {
    known: Mutex<HashMap<String, Arc<Mutex<Known>>>>,
    host_ids: Mutex<HashMap<String, String>>,
    relays: Arc<Relays>,
    saved_closures: OnceLock<Option<std::thread::Thread>>,
}

impl Machines {
    fn reach(&self, record: &Host, home: &std::path::Path) -> Result<Arc<Machine>, FarError> {
        let asked_at = Instant::now();
        let slot = Arc::clone(lock(&self.known).entry(record.id.clone()).or_default());
        let mut held = lock(&slot);
        let connected = held.machine.upgrade();
        if let Some(machine) = connected.filter(|machine| !machine.link.is_closed()) {
            return Ok(machine);
        }
        if let Some((at, error)) = &held.failed
            && *at >= asked_at
        {
            return Err(error.clone());
        }
        let questions = held
            .questions
            .get_or_insert_with(Questions::unattended)
            .clone();
        if questions.went_unanswered() {
            return Err(FarError::unreachable(crate::ssh::UNATTENDED));
        }
        let machine = match Machine::open(record, home, &self.relays, &questions) {
            Ok(machine) => Arc::new(machine),
            Err(error) => {
                held.failed = Some((Instant::now(), error.clone()));
                return Err(error);
            }
        };
        if let Some(id) = &machine.host_id {
            lock(&self.host_ids).insert(record.id.clone(), id.clone());
        }
        held.machine = Arc::downgrade(&machine);
        held.questions = None;
        Ok(machine)
    }

    pub(crate) fn saved_remote_needs_answer(&self, record: &str) -> bool {
        let slot = lock(&self.known).get(record).cloned();
        slot.and_then(|slot| {
            slot.try_lock().ok().map(|held| {
                held.questions
                    .as_ref()
                    .is_some_and(Questions::went_unanswered)
            })
        })
        .unwrap_or(false)
    }

    pub(crate) fn authorize_saved_reconnect(
        &self,
        record: &str,
        asker: impl crate::ssh::Asker + 'static,
    ) -> bool {
        let Some(slot) = lock(&self.known).get(record).cloned() else {
            return false;
        };
        let Ok(held) = slot.try_lock() else {
            return false;
        };
        held.questions
            .as_ref()
            .is_some_and(|questions| questions.offer_reconnect(asker))
    }

    pub(crate) fn wait_for_closed_terminals(&self, until: Instant) {
        let until = until.min(Instant::now() + CLOSE_TIMEOUT);
        let mut running = lock(&self.relays.running);
        while *running > 0 {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                log::warn!("paneflow-host: {running} terminals on other hosts are still closing");
                return;
            }
            running = self
                .relays
                .ended
                .wait_timeout(running, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    pub(crate) fn host_id_of(&self, record: &str) -> Option<String> {
        lock(&self.host_ids).get(record).cloned()
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Remote {
    session: String,
    surface: Option<u64>,
    workspace: Option<u64>,
}

impl Machine {
    fn open(
        record: &Host,
        home: &std::path::Path,
        relays: &Arc<Relays>,
        questions: &Questions,
    ) -> Result<Self, FarError> {
        let terminals: Arc<Terminals> = Arc::default();
        let (link, _, _) = crate::remote::connect(record, home, questions, |endpoint| {
            let terminals = Arc::clone(&terminals);
            Link::open_with_backoff(
                endpoint,
                LinkHello::new(
                    CLIENT_KIND,
                    &crate::machine::name(),
                    env!("CARGO_PKG_VERSION"),
                ),
                ReconnectBackoff::new(RECONNECT_FIRST, RECONNECT_CEILING),
                move |_, event| hear(&terminals, event),
            )
            .map_err(|error| error.to_string())
        })
        .map_err(FarError::unreachable)?;
        let label = record.label.clone();
        let revision = link
            .revision()
            .ok_or_else(|| FarError::unreachable(format!("{label} closed the connection")))?;
        let version = link
            .call("server.version", json!({}), CALL_TIMEOUT)
            .or_else(|_| link.call("system.identify", json!({}), CALL_TIMEOUT))
            .unwrap_or_default();
        let status = link
            .call("server.status", json!({}), CALL_TIMEOUT)
            .unwrap_or_default();
        if let Err(error) = link.follow(AGENT_FOLLOW, json!({})) {
            log::warn!("paneflow-host: {label} does not report its agents: {error}");
        }
        Ok(Self {
            record: record.id.clone(),
            label,
            revision,
            windows: version["platform"]
                .as_str()
                .is_some_and(|platform| platform.starts_with("windows")),
            host_id: status["host_id"].as_str().and_then(heard::token),
            link,
            questions: questions.clone(),
            workspace: Mutex::new(None),
            terminals,
            opening: AtomicUsize::new(0),
            relays: Arc::clone(relays),
        })
    }

    fn is_connected(&self) -> bool {
        self.link.is_connected()
    }

    fn call(&self, method: &str, payload: Value) -> Result<Value, FarError> {
        self.link
            .call(method, payload, CALL_TIMEOUT)
            .map_err(|error| FarError::answered(&self.label, error))
    }

    fn check(&self, asked: &str) -> Result<(), FarError> {
        let (type_name, short) = match asked.split_once('.') {
            Some((type_name, short)) => (type_name, Some(short)),
            None => (asked, None),
        };
        let missing =
            || FarError::not_found(format!("{} has no surface variant {asked}", self.label));
        if self.revision < SURFACE_TYPES_REVISION {
            return if type_name == TERMINAL_TYPE && short.is_none_or(|short| short == "shell") {
                Ok(())
            } else {
                Err(missing())
            };
        }
        let types = self.call("surface_type.list", json!({}))?;
        let known = types["types"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|known| known["name"] == type_name)
            .ok_or_else(missing)?;
        let offered = known["variants"].as_array().is_some_and(|variants| {
            variants
                .iter()
                .any(|variant| short.is_none_or(|short| variant["name"] == short))
        });
        if !offered {
            return Err(missing());
        }
        if type_name != TERMINAL_TYPE {
            return Err(FarError::invalid(format!(
                "only a terminal can start on another machine, not a surface of type {type_name}"
            )));
        }
        Ok(())
    }

    fn create(&self, asked: &FarRequest) -> Result<Remote, FarError> {
        if self.revision >= DETACHED_SURFACES_REVISION {
            return self.create_surface(asked);
        }
        let mut params = Map::new();
        for (name, value) in &asked.options {
            match name.as_str() {
                "cwd" | "shell" | "env" => {
                    params.insert(name.clone(), value.clone());
                }
                "command" | "prompt" => {}
                other => {
                    return Err(FarError::invalid(format!(
                        "options: {} does not know {other}",
                        self.label
                    )));
                }
            }
        }
        if let Some(label) = &asked.label {
            params.insert("title".into(), json!(label));
        }
        let created = self.call("session.create", Value::Object(params))?;
        let session = created["session"]
            .as_str()
            .or_else(|| created["manifest"]["session"].as_str())
            .ok_or_else(|| self.unexpected("session.create"))?;
        Ok(Remote {
            session: session.to_owned(),
            surface: None,
            workspace: None,
        })
    }

    fn create_surface(&self, asked: &FarRequest) -> Result<Remote, FarError> {
        let mut workspace = lock(&self.workspace);
        let held = *workspace;
        let mut into = match held {
            Some(id) => id,
            None => *workspace.insert(self.open_workspace()?),
        };
        let place = |into: u64| {
            let mut params = json!({
                "variant": asked.variant,
                "options": asked.options,
                "detached": true,
                "workspace_id": into,
            });
            if let Some(label) = &asked.label {
                params["label"] = json!(label);
            }
            self.call("surface.create", params)
        };
        let mut created = place(into);
        if held.is_some() && self.workspace_is_gone(into, &created) {
            into = *workspace.insert(self.open_workspace()?);
            created = place(into);
        }
        created.and_then(|created| {
            let session = created["session"]
                .as_str()
                .ok_or_else(|| self.unexpected("surface.create"))?;
            Ok(Remote {
                session: session.to_owned(),
                surface: created["surface_id"].as_u64(),
                workspace: Some(into),
            })
        })
    }

    fn workspace_is_gone(&self, id: u64, created: &Result<Value, FarError>) -> bool {
        matches!(created, Err(error) if error.code == ERR_NOT_FOUND)
            && matches!(
                self.call("workspace.view", json!({"workspace_id": id})),
                Err(error) if error.code == ERR_NOT_FOUND
            )
    }

    fn unexpected(&self, method: &str) -> FarError {
        FarError::unreachable(format!(
            "{} answered {method} without the terminal it started",
            self.label
        ))
    }

    fn open_workspace(&self) -> Result<u64, FarError> {
        let op = json!({"op": "create_workspace", "select": false, "workspace": {
            "id": NEW_WORKSPACE,
            "title": format!("From {}", crate::machine::name()),
            "cwd": "",
            "custom_buttons": [],
            "managed_worktrees": [],
            "active_tab": 0,
            "tabs": [{"id": NEW_WORKSPACE + 1}],
        }});
        let applied = self.call("layout.apply", json!({"ops": [op]}))?;
        let id = applied["ids"][NEW_WORKSPACE.to_string()]
            .as_u64()
            .ok_or_else(|| self.unexpected("layout.apply"))?;
        self.call("workspace.attach", json!({"workspace_id": id}))?;
        Ok(id)
    }

    fn close_workspace(&self, held: &mut Option<u64>) {
        if let Some(id) = held.take() {
            let op = json!({"op": "close_workspace", "workspace": id, "focus": false});
            if let Err(error) = self
                .link
                .call("layout.apply", json!({"ops": [op]}), CLOSE_TIMEOUT)
            {
                log::warn!(
                    "paneflow-host: the workspace {id} on {} stays open: {error}",
                    self.label
                );
            }
        }
    }

    fn holds_nothing(&self) -> bool {
        let mut terminals = lock(&self.terminals);
        terminals.retain(|_, terminal| terminal.strong_count() > 0);
        terminals.is_empty() && self.opening.load(Ordering::Acquire) == 0
    }

    fn close_if_unused(&self) {
        let mut workspace = lock(&self.workspace);
        if self.holds_nothing() {
            self.close_workspace(&mut workspace);
        }
    }

    fn follow(&self, session: &str) -> Result<DataStream, FarError> {
        let issued = self.call(
            "data.connect",
            json!({"session": session, "subprotocol": TERMINAL_SUBPROTOCOL}),
        )?;
        let ticket = issued["ticket"]
            .as_str()
            .and_then(Ticket::decode)
            .ok_or_else(|| self.unexpected("data.connect"))?;
        DataStream::hello(
            self.link.endpoint().clone(),
            TERMINAL_SUBPROTOCOL,
            ticket,
            CALL_TIMEOUT,
        )
        .map_err(|error| {
            FarError::unreachable(format!(
                "{} did not open the terminal stream: {error}",
                self.label
            ))
        })
    }

    fn open_screen(&self, session: &str) -> Result<(Opened, Vec<u8>), FarError> {
        let mut stream = self.follow(session)?;
        let (snapshot, pending) =
            read_snapshot(&mut stream, CALL_TIMEOUT, &|| !self.is_connected())
                .map_err(|error| FarError::unreachable(format!("{}: {error}", self.label)))?;
        Ok((Opened { stream, pending }, snapshot))
    }

    fn end(&self, remote: &Remote, retry: bool) -> bool {
        let closed = self.stop_terminal(remote, retry);
        lock(&self.terminals).remove(&remote.session);
        self.close_if_unused();
        closed
    }

    fn stop_terminal(&self, remote: &Remote, retry: bool) -> bool {
        let should_retry =
            |error: &LinkError| retry && error.is_transport() && !self.link.is_closed();
        loop {
            let stopped = self.link.call(
                "session.stop",
                json!({"session": remote.session}),
                CLOSE_TIMEOUT,
            );
            if let Err(error) = &stopped {
                if should_retry(error) {
                    continue;
                }
                log::debug!("paneflow-host: {} stop: {error}", self.label);
                if !matches!(
                    crate::client::legacy_code(error),
                    ERR_NOT_FOUND
                        | crate::protocol::ERR_SESSION_NOT_FOUND
                        | crate::protocol::ERR_SESSION_NOT_LIVE
                ) {
                    break false;
                }
            }
            if let Some(surface) = remote.surface {
                let closed = self.link.call(
                    "layout.apply",
                    json!({"ops": [{"op": "close_surface", "surface": surface}]}),
                    CLOSE_TIMEOUT,
                );
                if let Err(error) = closed {
                    if should_retry(&error) {
                        continue;
                    }
                    if !matches!(
                        crate::client::legacy_code(&error),
                        ERR_NOT_FOUND | crate::protocol::ERR_SURFACE_GONE
                    ) {
                        break false;
                    }
                }
            }
            break true;
        }
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        self.link.close();
    }
}

fn hear(terminals: &Terminals, event: LinkEvent) {
    match event {
        LinkEvent::Event {
            event_type,
            payload,
        } if event_type == AGENT_FOLLOW => {
            let terminal = payload["session"]
                .as_str()
                .and_then(|session| lock(terminals).get(session)?.upgrade());
            if let Some(terminal) = terminal {
                terminal.hear(payload);
            }
        }
        LinkEvent::Disconnected | LinkEvent::Connected { .. } => {
            let held: Vec<_> = lock(terminals).values().filter_map(Weak::upgrade).collect();
            for terminal in held {
                terminal.wake();
            }
        }
        _ => {}
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Task {
    Input(Vec<u8>),
    Size(u16, u16, CellSize),
    Owner(Option<String>),
    Appearance(SessionAppearance),
    Clear,
    Reset,
    End { close_remote: bool },
}

#[derive(Debug, Default)]
struct Outbox {
    tasks: VecDeque<Task>,
    typed: usize,
    ending: bool,
    exit: Option<u32>,
}

struct Opened {
    stream: DataStream,
    pending: Vec<u8>,
}

pub struct Far {
    machine: Arc<Machine>,
    remote: Remote,
    snapshot: Vec<u8>,
    opened: Mutex<Option<Opened>>,
    outbox: Mutex<Outbox>,
    changed: Condvar,
    foreground: Mutex<Option<ForegroundProcess>>,
    shown_by: OnceLock<(Weak<SessionHost>, SessionId)>,
}

impl std::fmt::Debug for Far {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Far")
            .field("machine", &self.machine)
            .field("session", &self.remote.session)
            .finish_non_exhaustive()
    }
}

impl PartialEq for Far {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Eq for Far {}

impl Far {
    pub(crate) fn open(
        machines: &Machines,
        record: &Host,
        home: &std::path::Path,
        asked: &FarRequest,
    ) -> Result<FarTerminal, FarError> {
        let machine = machines.reach(record, home)?;
        machine.check(asked.variant.trim())?;
        let opening = Opening::on(&machine);
        let made = Self::start(&machine, asked);
        drop(opening);
        made.inspect_err(|_| machine.close_if_unused())
    }

    fn start(machine: &Arc<Machine>, asked: &FarRequest) -> Result<FarTerminal, FarError> {
        let remote = machine.create(asked)?;
        Self::attach(machine, remote, true)
    }

    fn attach(
        machine: &Arc<Machine>,
        remote: Remote,
        stop_if_unreadable: bool,
    ) -> Result<FarTerminal, FarError> {
        let (opened, snapshot) = match machine.open_screen(&remote.session) {
            Ok(opened) => opened,
            Err(error) => {
                if stop_if_unreadable {
                    machine.end(&remote, false);
                }
                return Err(error);
            }
        };
        let types_its_command = machine.revision >= DETACHED_SURFACES_REVISION;
        let terminal = Arc::new(Self {
            remote,
            snapshot,
            opened: Mutex::new(Some(opened)),
            outbox: Mutex::default(),
            changed: Condvar::new(),
            foreground: Mutex::default(),
            shown_by: OnceLock::new(),
            machine: Arc::clone(machine),
        });
        {
            let mut attached = lock(&terminal.machine.terminals);
            let slot = attached.entry(terminal.remote.session.clone()).or_default();
            if slot.upgrade().is_some() {
                return Err(FarError::invalid(
                    "the remote terminal is already attached here",
                ));
            }
            *slot = Arc::downgrade(&terminal);
        }
        if let Err(error) = relay::start(&terminal) {
            if stop_if_unreadable {
                terminal.machine.end(&terminal.remote, false);
            }
            return Err(FarError::unreachable(format!(
                "cannot relay a terminal: {error}"
            )));
        }
        Ok(FarTerminal {
            terminal,
            types_its_command,
        })
    }

    pub(crate) fn record(&self) -> &str {
        &self.machine.record
    }

    pub(crate) fn is_on_windows(&self) -> bool {
        self.machine.windows
    }

    fn surface_with_files(&self) -> Result<u64, FarError> {
        let label = &self.machine.label;
        if self.machine.revision < TERMINAL_FILES_REVISION {
            return Err(FarError::new(
                crate::worker_lane::ERR_STREAM_ON_CONTROL,
                format!(
                    "{label} runs an older Paneflow that takes no files for a terminal; update it"
                ),
            ));
        }
        self.remote
            .surface
            .ok_or_else(|| FarError::invalid(format!("{label} shows this terminal on no surface")))
    }

    pub(crate) fn about_its_files(
        &self,
        method: &str,
        mut params: Value,
    ) -> Result<Value, FarError> {
        self.surface_with_files()?;
        params["session"] = json!(self.remote.session);
        self.machine.call(method, params).map(heard::data)
    }

    pub(crate) fn open_bytes(&self, reference: &str) -> Result<ByteStream, FarError> {
        let surface = self.surface_with_files()?;
        let machine = &self.machine;
        let issued = machine.call(
            "data.connect",
            json!({"surface_id": surface, "ref": reference, "subprotocol": BYTES_SUBPROTOCOL}),
        )?;
        let ticket = issued["ticket"]
            .as_str()
            .and_then(Ticket::decode)
            .ok_or_else(|| machine.unexpected("data.connect"))?;
        paneflow_wire::bytes::open(
            machine.link.endpoint().clone(),
            BYTES_SUBPROTOCOL,
            ticket,
            CALL_TIMEOUT,
        )
        .map_err(|error| {
            FarError::unreachable(format!(
                "{} did not open the stream of a file: {error}",
                machine.label
            ))
        })
    }

    pub(crate) fn snapshot(&self) -> &[u8] {
        &self.snapshot
    }

    pub(crate) fn shown_by(&self, host: Weak<SessionHost>, session: SessionId) {
        let _ = self.shown_by.set((host, session));
    }

    pub(crate) fn reconnect_with(&self, asker: impl crate::ssh::Asker + 'static) -> bool {
        if self.machine.is_connected() || !self.machine.questions.offer_reconnect(asker) {
            return false;
        }
        self.machine.link.reconnect_now();
        self.wake();
        true
    }

    fn report_outage(&self, retry: Option<Instant>, needs_answer: bool) {
        let Some((host, session)) = self.shown_by.get() else {
            return;
        };
        let Some(host) = host.upgrade() else {
            return;
        };
        let Some(lane) = host.worker_lane() else {
            return;
        };
        let outage = if needs_answer {
            Some(
                paneflow_api::methods::availability::Availability::unavailable(
                    paneflow_api::methods::availability::REMOTE_CONNECTION_NEEDS_ANSWER,
                    format!(
                        "Reconnect to {} to answer its SSH question.",
                        self.machine.label
                    ),
                ),
            )
        } else {
            retry.map(|at| {
                let time =
                    std::time::SystemTime::now() + at.saturating_duration_since(Instant::now());
                let elapsed = time
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default();
                let mut outage = paneflow_api::methods::availability::Availability::unavailable(
                    "remote_connection_lost",
                    format!("The connection to {} was interrupted.", self.machine.label),
                );
                outage.retry_at = Some(paneflow_api::time::rfc3339(
                    elapsed.as_secs() + u64::from(elapsed.subsec_nanos() != 0),
                ));
                outage
            })
        };
        lane.remote_availability(session, outage);
    }

    pub(crate) fn foreground(&self) -> Option<ForegroundProcess> {
        lock(&self.foreground).clone()
    }

    pub(crate) fn owned_by(&self, client: Option<String>) {
        self.ask(Task::Owner(client));
    }

    pub(crate) fn paint(&self, appearance: SessionAppearance) {
        self.ask(Task::Appearance(appearance));
    }

    pub(crate) fn clear(&self) {
        self.ask(Task::Clear);
    }

    pub(crate) fn reset(&self) {
        self.ask(Task::Reset);
    }

    pub(crate) fn end(&self) {
        self.finish(true);
    }

    pub(crate) fn leave(&self) {
        self.finish(false);
    }

    fn finish(&self, close_remote: bool) {
        let mut outbox = lock(&self.outbox);
        if !std::mem::replace(&mut outbox.ending, true) {
            if close_remote {
                self.record_closing();
            }
            outbox
                .tasks
                .retain(|task| close_remote && matches!(task, Task::Input(_)));
            outbox.tasks.push_back(Task::End { close_remote });
            outbox.exit.get_or_insert(STOPPED_EXIT);
            self.changed.notify_all();
        }
    }

    fn wake(&self) {
        self.changed.notify_all();
    }

    fn hear(&self, mut frame: Value) {
        let Some((host, session)) = self.shown_by.get() else {
            return;
        };
        let Some(host) = host.upgrade() else {
            return;
        };
        if let Ok(process) =
            serde_json::from_value::<Option<ForegroundProcess>>(frame["facts"]["foreground"].take())
        {
            *lock(&self.foreground) = process.map(heard::foreground);
        }
        if frame["kind"].is_null() {
            return;
        }
        let heard =
            AgentEvent::from_params(&heard::agent_event(&frame, session)).and_then(|event| {
                host.ingest_agent_event(&event)
                    .map_err(|error| error.to_string())
            });
        if let Err(error) = heard {
            log::debug!(
                "paneflow-host: an agent event of {} is left out: {error}",
                self.machine.label
            );
        }
    }
}
