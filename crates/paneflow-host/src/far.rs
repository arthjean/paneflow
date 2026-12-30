use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use paneflow_agent_config::runtime_catalog::runtime_by_id;
use paneflow_api::history::{
    DETACHED_SURFACES_REVISION, REMOTE_SURFACES_REVISION, SURFACE_TYPES_REVISION,
    TERMINAL_FILES_REVISION,
};
use paneflow_api::methods::events::{EVENTS_FOLLOW, SURFACE_CLOSED, TERMINAL_PORTS_CHANGED};
use paneflow_api::methods::facts::ForegroundProcess;
use paneflow_api::methods::hosts::Host;
use paneflow_api::methods::ports::TerminalPorts;
use paneflow_api::methods::surface_type::SurfaceApi;
use paneflow_config::schema::{SessionId, WorkspaceId};
use paneflow_wire::bytes::{BYTES_SUBPROTOCOL, ByteStream};
use paneflow_wire::data::{DataStream, InbandScanner, Piece, StreamRead, Ticket};
use paneflow_wire::link::{Link, LinkError, LinkEvent, LinkHello, ReconnectBackoff};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::agent::AgentEvent;
use crate::data_stream::{StreamMessage, TERMINAL_SUBPROTOCOL, read_snapshot};
use crate::host::{CellSize, CreatedSession, HostError, SessionAppearance, SessionHost};
use crate::protocol::{
    ERR_BUSY, ERR_CONFLICT, ERR_HOST_UNREACHABLE, ERR_INTERNAL, ERR_INVALID_PARAMS,
    ERR_LAUNCH_PENDING, ERR_SHUTTING_DOWN,
};
use crate::ssh::Questions;
use crate::worker_lane::{ERR_NOT_FOUND, LostRemote};

mod blocks;
mod folder;
mod heard;
mod moves;
pub(crate) mod receipt;
mod records;
mod relay;
mod renewal;
mod routes;
mod runs;
mod settle;
mod surface_data;
mod terminal;

use receipt::{LossGap, Report};
use renewal::OwnWorkspace;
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

fn may_answer_later(error: &LinkError) -> bool {
    error.is_capacity_refusal()
        || error.is_caller_undecided()
        || matches!(
            crate::client::legacy_code(error),
            ERR_BUSY | ERR_LAUNCH_PENDING | ERR_SHUTTING_DOWN
        )
}

#[derive(Clone, Copy)]
enum Sending {
    Once,
    Within(Duration),
}

#[derive(Debug, Clone, PartialEq, Eq)]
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

    fn down() -> Self {
        Self::unreachable("the connection to the host is down")
    }

    fn names_a_replaced_program(&self) -> bool {
        self.data
            .as_ref()
            .is_some_and(|data| data["reason"] == paneflow_api::methods::terminal::PROGRAM_REPLACED)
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

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FarRequest {
    pub variant: String,
    #[serde(default)]
    pub options: Map<String, Value>,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug)]
pub struct FarTerminal {
    pub terminal: Arc<Far>,
    pub types_its_command: bool,
    pub variant: Option<FarVariant>,
}

#[derive(Debug)]
pub struct FarSession {
    pub created: Option<CreatedSession>,
    pub types_its_command: bool,
    pub variant: Option<FarVariant>,
    pub block: Option<Arc<FarBlock>>,
}

#[derive(Debug, Deserialize)]
pub struct FarVariant {
    pub variant: String,
    #[serde(default)]
    pub ui: Vec<String>,
    #[serde(default)]
    pub drag: Vec<String>,
    #[serde(default)]
    pub drop: Vec<String>,
    #[serde(skip)]
    pub api: SurfaceApi,
}

pub enum FarSurfaceRequest {
    Actions,
    Event {
        event: paneflow_api::methods::surface::SurfaceEvent,
        run: Option<String>,
    },
    Call {
        method: String,
        args: Option<Map<String, Value>>,
        run: Option<String>,
    },
}

pub(crate) enum FarOpening {
    Terminal(FarTerminal),
    Block(Arc<FarBlock>, FarVariant),
}

#[derive(Debug)]
struct BlockPlace {
    surface: u64,
    workspace: OwnWorkspace,
    lost: bool,
}

#[derive(Debug)]
pub struct FarBlock {
    machine: Mutex<Arc<Machine>>,
    request: FarRequest,
    place: Mutex<BlockPlace>,
    saved: OnceLock<u64>,
}

impl FarBlock {
    pub fn request(
        &self,
        client: Option<&str>,
        request: FarSurfaceRequest,
    ) -> Result<Value, FarError> {
        let (machine, surface, workspace) = self.find_again()?;
        machine.surface_request(
            surface,
            client.map(|client| (client, workspace.id, Some(&machine.host))),
            request,
        )
    }

    pub fn run(&self) -> Option<String> {
        self.machine().runs.described(self.surface())
    }

    pub fn stream(&self, stream: crate::worker_lane::SurfaceStream) {
        let Ok((machine, surface, workspace)) = self.find_again() else {
            stream.bytes.end(paneflow_wire::bytes::EndCode::RefNotFound);
            return;
        };
        surface_data::relay(&machine, surface, workspace.id, Some(&machine.host), stream);
    }
}

impl Drop for FarBlock {
    fn drop(&mut self) {
        let (surface, workspace) = {
            let place = lock(&self.place);
            (place.surface, place.workspace.clone())
        };
        self.machine().runs.forget(surface);
        if self.saved.get().is_some() {
            self.machine().live_blocks.fetch_sub(1, Ordering::AcqRel);
            return;
        }
        let machine = self.machine();
        let spawned = std::thread::Builder::new()
            .name("paneflow-far-surface-close".into())
            .spawn(move || {
                machine.close_block(surface, &workspace, Some(&machine.host));
                machine.live_blocks.fetch_sub(1, Ordering::AcqRel);
                machine.close_if_unused();
            });
        if let Err(error) = spawned {
            self.machine().live_blocks.fetch_sub(1, Ordering::AcqRel);
            log::warn!("paneflow-host: could not close remote surface {surface}: {error}");
        }
    }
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
        let code = match &error {
            HostError::SessionNotLive(_) => crate::protocol::ERR_SESSION_NOT_LIVE,
            HostError::LaunchPending(_) => crate::protocol::ERR_LAUNCH_PENDING,
            _ => ERR_INTERNAL,
        };
        Self::new(code, error.to_string())
    }
}

type Terminals = Mutex<HashMap<String, Weak<Far>>>;

pub struct Machine {
    record: String,
    address: String,
    moving: Mutex<Option<moves::Moving>>,
    served_when_removed: Mutex<Option<HashSet<Option<String>>>>,
    label: String,
    link: Link,
    questions: Questions,
    revision: u32,
    windows: bool,
    host_id: Mutex<Option<String>>,
    workspace: Mutex<Option<OwnWorkspace>>,
    terminals: Arc<Terminals>,
    host: Weak<SessionHost>,
    settling: Arc<settle::Settling>,
    settled_on: AtomicU64,
    left_the_list: AtomicBool,
    openings: Mutex<Openings>,
    live_blocks: AtomicUsize,
    blocks: Mutex<Vec<Weak<FarBlock>>>,
    surface_clients: surface_data::SurfaceClients,
    runs: runs::Runs,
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

#[derive(Default)]
struct Openings {
    running: usize,
    placing: HashSet<u64>,
}

struct Opening<'a>(&'a Machine);

impl<'a> Opening<'a> {
    fn on(machine: &'a Machine) -> Self {
        lock(&machine.openings).running += 1;
        Self(machine)
    }
}

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        {
            let mut openings = lock(&self.0.openings);
            openings.running -= 1;
            if openings.running > 0 {
                return;
            }
            openings.placing.clear();
        }
        if self.0.is_connected() {
            self.0.close_if_unused();
        } else if self.0.is_unused() {
            self.0.unsettle();
        }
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
    host: Weak<SessionHost>,
    block_records: Mutex<()>,
    known: Mutex<HashMap<String, Arc<Mutex<Known>>>>,
    host_ids: Mutex<HashMap<String, String>>,
    led_elsewhere: Mutex<HashMap<String, records::LedElsewhere>>,
    left_for_another_address: Mutex<HashMap<String, Weak<Machine>>>,
    relays: Arc<Relays>,
    saved_closures: OnceLock<Option<std::thread::Thread>>,
    settling: Mutex<Vec<Weak<settle::Settling>>>,
}

impl Machines {
    pub(crate) fn of(host: Weak<SessionHost>) -> Self {
        Self {
            host,
            ..Self::default()
        }
    }

    pub(crate) fn client_ended(&self, client: &str) {
        let slots: Vec<_> = lock(&self.known).values().cloned().collect();
        if !slots.is_empty() {
            let client = client.to_string();
            let _ = std::thread::Builder::new()
                .name("paneflow-far-client-close".into())
                .spawn(move || {
                    for slot in slots {
                        let machine = lock(&slot).machine.upgrade();
                        if let Some(machine) = machine {
                            for link in machine.surface_clients.take_client(&client) {
                                link.close();
                            }
                        }
                    }
                });
        }
    }

    fn is_connected_to(&self, id: &str) -> bool {
        let slot = lock(&self.known).get(id).map(Arc::clone);
        slot.and_then(|slot| lock(&slot).machine.upgrade())
            .is_some_and(|machine| machine.is_connected())
    }

    fn reach_now(
        &self,
        record: &Host,
        home: &std::path::Path,
        panes_wait_for_it: bool,
    ) -> Result<Arc<Machine>, FarError> {
        let slot = lock(&self.known).get(&record.id).cloned();
        let machine = slot
            .and_then(|slot| slot.try_lock().ok().and_then(|held| held.machine.upgrade()))
            .filter(|machine| !machine.link.is_closed());
        match machine {
            Some(machine) if machine.is_connected() => Ok(machine),
            Some(_) => Err(FarError::down()),
            None if panes_wait_for_it || self.panes_are_moving(&record.id) => Err(FarError::down()),
            None => self.reach(record, home),
        }
    }

    fn reach(&self, record: &Host, home: &std::path::Path) -> Result<Arc<Machine>, FarError> {
        let asked_at = Instant::now();
        let slot = Arc::clone(lock(&self.known).entry(record.id.clone()).or_default());
        let mut held = lock(&slot);
        let known = held.machine.upgrade();
        if let Some(machine) = known.as_ref().filter(|known| !known.link.is_closed()) {
            return Ok(Arc::clone(machine));
        }
        if let Some((at, error)) = &held.failed
            && *at >= asked_at
        {
            return Err(error.clone());
        }
        if let Some(asked) = known.as_ref().and_then(|known| known.questions_of(record)) {
            held.questions = Some(asked);
        }
        let questions = held
            .questions
            .get_or_insert_with(Questions::unattended)
            .clone();
        if questions.went_unanswered() {
            return Err(FarError::unreachable(crate::ssh::UNATTENDED));
        }
        let machine = match Machine::open(record, home, self, &questions) {
            Ok(machine) => Arc::new(machine),
            Err(error) => {
                held.failed = Some((Instant::now(), error.clone()));
                return Err(error);
            }
        };
        if let Some(id) = machine.host_id() {
            lock(&self.host_ids).insert(record.id.clone(), id);
        }
        if let Some(left) = &known {
            left.hands_its_panes_to(&machine);
        }
        machine.follow_its_events();
        held.machine = Arc::downgrade(&machine);
        held.questions = None;
        self.watch(&machine);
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

    fn forget_who_answers(&self, record: &str) {
        lock(&self.host_ids).remove(record);
    }

    pub(crate) fn host_id_of(&self, record: &str) -> Option<String> {
        lock(&self.host_ids).get(record).cloned()
    }
}

fn workspace_title() -> String {
    format!("From {}", crate::machine::name())
}

#[derive(Clone, Serialize, Deserialize)]
struct Remote {
    session: String,
    surface: Option<u64>,
    workspace: Option<OwnWorkspace>,
}

enum Placement {
    Terminal(Remote),
    Block {
        surface: u64,
        workspace: OwnWorkspace,
    },
}

impl Machine {
    fn open(
        record: &Host,
        home: &std::path::Path,
        machines: &Machines,
        questions: &Questions,
    ) -> Result<Self, FarError> {
        let terminals: Arc<Terminals> = Arc::default();
        let settling: Arc<settle::Settling> = Arc::default();
        let (link, address, _) = crate::remote::connect(record, home, questions, |endpoint| {
            let (terminals, settling) = (Arc::clone(&terminals), Arc::clone(&settling));
            Link::open_with_backoff(
                endpoint,
                LinkHello::new(
                    CLIENT_KIND,
                    &crate::machine::name(),
                    env!("CARGO_PKG_VERSION"),
                ),
                ReconnectBackoff::new(RECONNECT_FIRST, RECONNECT_CEILING),
                move |_, event| hear(&terminals, &settling, event),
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
        Ok(Self {
            record: record.id.clone(),
            address,
            moving: Mutex::default(),
            served_when_removed: Mutex::default(),
            label,
            revision,
            windows: version["platform"]
                .as_str()
                .is_some_and(|platform| platform.starts_with("windows")),
            host_id: Mutex::new(status["host_id"].as_str().and_then(heard::token)),
            link,
            questions: questions.clone(),
            workspace: Mutex::new(None),
            terminals,
            host: machines.host.clone(),
            settling,
            settled_on: AtomicU64::new(0),
            left_the_list: AtomicBool::new(false),
            openings: Mutex::default(),
            live_blocks: AtomicUsize::new(0),
            blocks: Mutex::default(),
            surface_clients: surface_data::SurfaceClients::default(),
            runs: runs::Runs::default(),
            relays: Arc::clone(&machines.relays),
        })
    }

    fn follow_its_events(&self) {
        let label = &self.label;
        if let Err(error) = self.link.follow(AGENT_FOLLOW, json!({})) {
            log::warn!("paneflow-host: {label} does not report its agents: {error}");
        }
        if let Err(error) = self.link.follow(
            EVENTS_FOLLOW,
            json!({"types": [TERMINAL_PORTS_CHANGED, SURFACE_CLOSED]}),
        ) {
            log::debug!("paneflow-host: {label} does not report its events: {error}");
        }
    }

    fn is_connected(&self) -> bool {
        self.link.is_connected()
    }

    fn call(&self, method: &str, payload: Value) -> Result<Value, FarError> {
        self.link
            .call(method, payload, CALL_TIMEOUT)
            .map_err(|error| FarError::answered(&self.label, error))
    }

    fn send(&self, sending: Sending, method: &str, payload: Value) -> Result<Value, LinkError> {
        match sending {
            Sending::Within(patience) => self.link.call(method, payload, patience),
            Sending::Once => self
                .link
                .call_while_connected(method, payload, CALL_TIMEOUT),
        }
    }

    fn ask(&self, sending: Sending, method: &str, payload: Value) -> Result<Value, FarError> {
        self.send(sending, method, payload)
            .map_err(|error| self.refused(sending, error))
    }

    fn refused(&self, sending: Sending, error: LinkError) -> FarError {
        match sending {
            Sending::Once if error.is_disconnection() => FarError::down(),
            _ => FarError::answered(&self.label, error),
        }
    }

    fn surface_request(
        &self,
        surface_id: u64,
        client: Option<(&str, u64, Option<&Weak<SessionHost>>)>,
        request: FarSurfaceRequest,
    ) -> Result<Value, FarError> {
        let (method, mut params, meant_for) = match request {
            FarSurfaceRequest::Actions => {
                ("surface.actions", json!({"surface_id": surface_id}), None)
            }
            FarSurfaceRequest::Event { event, run } => {
                let (_, workspace, _) =
                    client.ok_or_else(|| FarError::invalid("a surface event needs a client"))?;
                (
                    "surface.event",
                    json!({"surface_id": surface_id, "workspace_id": workspace, "event": event}),
                    Some(run),
                )
            }
            FarSurfaceRequest::Call { method, args, run } => (
                "surface.call",
                json!({"surface_id": surface_id, "method": method, "args": args}),
                Some(run),
            ),
        };
        if let Some(run) = meant_for.and_then(|run| {
            run.or_else(|| {
                self.runs
                    .shown_to_the_sender(surface_id)
                    .or_else(|| self.learn_run(surface_id))
            })
        }) {
            params["run"] = json!(run);
            if !self.link.supports(method, &params) {
                params["run"].take();
            }
        }
        let answer = if let Some((client, workspace, host)) = client {
            let link = self.surface_clients.link(self, client, workspace, host)?;
            link.call(method, params, CALL_TIMEOUT)
                .map_err(|error| FarError::answered(&self.label, error))
        } else {
            self.call(method, params)
        };
        answer.inspect_err(|error| {
            if error.names_a_replaced_program()
                && let Some(run) = self.learn_run(surface_id)
                && let Some(told) = receipt::Sender::current()
            {
                self.runs.shows(surface_id, &told.client, run);
            }
        })
    }

    fn learn_run(&self, surface_id: u64) -> Option<String> {
        let named = json!({"surface_id": surface_id, "run": ""});
        if !self.link.supports("surface.call", &named) {
            return None;
        }
        let described = self
            .call("surface.describe", json!({"surface_id": surface_id}))
            .ok()?;
        let run = described["run"].as_str()?.to_owned();
        self.runs.learned(surface_id, run.clone());
        Some(run)
    }

    fn variant(&self, asked: &str) -> Result<Option<FarVariant>, FarError> {
        let (type_name, short) = match asked.split_once('.') {
            Some((type_name, short)) => (type_name, Some(short)),
            None => (asked, None),
        };
        let missing =
            || FarError::not_found(format!("{} has no surface variant {asked}", self.label));
        if self.revision < SURFACE_TYPES_REVISION {
            return if type_name == TERMINAL_TYPE && short.is_none_or(|short| short == "shell") {
                Ok(None)
            } else {
                Err(missing())
            };
        }
        let types = self.ask(Sending::Once, "surface_type.list", json!({}))?;
        let known = types["types"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|known| known["name"] == type_name)
            .ok_or_else(missing)?;
        let offered = known["variants"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|variant| short.is_none_or(|short| variant["name"] == short))
            .ok_or_else(missing)?;
        let mut variant: FarVariant = serde_json::from_value(offered.clone()).map_err(|_| {
            FarError::invalid(format!(
                "{} returned an invalid surface variant",
                self.label
            ))
        })?;
        variant.api = serde_json::from_value(known["api"].clone()).unwrap_or_default();
        Ok(Some(variant))
    }

    fn create(&self, asked: &FarRequest) -> Result<Placement, FarError> {
        self.create_in(&mut lock(&self.workspace), asked, Sending::Once)
    }

    fn create_in(
        &self,
        held: &mut Option<OwnWorkspace>,
        asked: &FarRequest,
        sending: Sending,
    ) -> Result<Placement, FarError> {
        if self.revision >= DETACHED_SURFACES_REVISION {
            return self.create_surface(held, asked, sending);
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
        let created = self.ask(sending, "session.create", Value::Object(params))?;
        let session = created["session"]
            .as_str()
            .or_else(|| created["manifest"]["session"].as_str())
            .ok_or_else(|| self.unexpected("session.create"))?;
        Ok(Placement::Terminal(Remote {
            session: session.to_owned(),
            surface: None,
            workspace: None,
        }))
    }

    fn create_surface(
        &self,
        held: &mut Option<OwnWorkspace>,
        asked: &FarRequest,
        sending: Sending,
    ) -> Result<Placement, FarError> {
        let is_there = match &*held {
            Some(known) => self
                .shows_workspace(known, sending)
                .map_err(|error| self.refused(sending, error))?,
            None => false,
        };
        if !is_there {
            self.open_workspace(held, sending)?;
        }
        let into = held
            .clone()
            .ok_or_else(|| self.unexpected("layout.apply"))?;
        let mut params = json!({
            "variant": asked.variant,
            "options": asked.options,
            "detached": true,
            "workspace_id": into.id,
        });
        if let Some(label) = &asked.label {
            params["label"] = json!(label);
        }
        let created = self
            .ask(sending, "surface.create", params)
            .inspect_err(|error| {
                if error.code == ERR_HOST_UNREACHABLE {
                    self.unsettle();
                }
            })?;
        let surface = created["surface_id"].as_u64();
        {
            let mut openings = lock(&self.openings);
            if openings.running > 0 {
                openings.placing.extend(surface);
            }
        }
        match created["session"].as_str() {
            Some(session) => Ok(Placement::Terminal(Remote {
                session: session.to_owned(),
                surface,
                workspace: Some(into),
            })),
            None => surface
                .map(|surface| Placement::Block {
                    surface,
                    workspace: into,
                })
                .ok_or_else(|| self.unexpected("surface.create")),
        }
    }

    fn unexpected(&self, method: &str) -> FarError {
        FarError::unreachable(format!(
            "{} answered {method} without the terminal it started",
            self.label
        ))
    }

    fn open_workspace(
        &self,
        held: &mut Option<OwnWorkspace>,
        sending: Sending,
    ) -> Result<(), FarError> {
        let identity = WorkspaceId::new();
        let op = json!({"op": "create_workspace", "select": false, "workspace": {
            "id": NEW_WORKSPACE,
            "title": workspace_title(),
            "durable_id": identity,
            "cwd": "",
            "custom_buttons": [],
            "managed_worktrees": [],
            "active_tab": 0,
            "tabs": [{"id": NEW_WORKSPACE + 1}],
        }});
        let applied = self.ask(sending, "layout.apply", json!({"ops": [op]}))?;
        let id = applied["ids"][NEW_WORKSPACE.to_string()]
            .as_u64()
            .ok_or_else(|| self.unexpected("layout.apply"))?;
        *held = Some(OwnWorkspace {
            id,
            identity: Some(identity),
        });
        self.ask(sending, "workspace.attach", json!({"workspace_id": id}))?;
        Ok(())
    }

    fn close_workspace(&self, held: &mut Option<OwnWorkspace>) {
        if let Some(own) = held.take() {
            let id = own.id;
            match self.shows_workspace(&own, Sending::Within(CLOSE_TIMEOUT)) {
                Ok(true) => {}
                Ok(false) => return,
                Err(error) => {
                    if error.is_transport() && self.is_unsettled() {
                        *held = Some(own);
                    }
                    log::warn!(
                        "paneflow-host: the workspace {id} on {} stays open: {error}",
                        self.label
                    );
                    return;
                }
            }
            match self.carries_a_forward(&own) {
                Ok(false) => {}
                Ok(true) => {
                    *held = Some(own);
                    return;
                }
                Err(error) => {
                    *held = Some(own);
                    log::warn!(
                        "paneflow-host: the workspace {id} on {} stays open: {}",
                        self.label,
                        error.message
                    );
                    return;
                }
            }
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
        terminals.is_empty()
            && lock(&self.openings).running == 0
            && self.live_blocks.load(Ordering::Acquire) == 0
    }

    fn is_unused(&self) -> bool {
        self.holds_nothing() && !self.has_saved_places()
    }

    fn close_if_unused(&self) {
        let mut workspace = lock(&self.workspace);
        if self.is_unused() {
            self.close_workspace(&mut workspace);
        }
    }

    fn call_while_it_starts(&self, method: &str, payload: Value) -> Result<Value, FarError> {
        self.link
            .call(method, payload, CALL_TIMEOUT)
            .map_err(|error| {
                if may_answer_later(&error) {
                    FarError::unreachable(format!("{}: {}", self.label, error.message))
                } else {
                    FarError::answered(&self.label, error)
                }
            })
    }

    fn running_program(&self, session: &str) -> Result<(u64, String), FarError> {
        const METHOD: &str = "session.inspect";
        let known = self.call_while_it_starts(METHOD, json!({"session": session}))?;
        let program = known["generation"].as_u64().ok_or_else(|| {
            FarError::unreachable(format!(
                "{} did not say which program its terminal runs",
                self.label
            ))
        })?;
        let title = heard::line(known["title"].as_str().unwrap_or_default());
        Ok((program, title))
    }

    fn ticket(&self, session: &str) -> Result<Ticket, FarError> {
        let asked = json!({"session": session, "subprotocol": TERMINAL_SUBPROTOCOL});
        let issued = self.call_while_it_starts("data.connect", asked)?;
        issued["ticket"]
            .as_str()
            .and_then(Ticket::decode)
            .ok_or_else(|| self.unexpected("data.connect"))
    }

    fn follow(&self, session: &str) -> Result<DataStream, FarError> {
        let ticket = self.ticket(session)?;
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

    fn open_screen(&self, session: &str) -> Result<(Opened, Screen), FarError> {
        let (program, _) = self.running_program(session)?;
        let mut stream = self.follow(session)?;
        let (snapshot, waiting) =
            read_snapshot(&mut stream, CALL_TIMEOUT, &|| !self.is_connected())
                .map_err(|error| FarError::unreachable(format!("{}: {error}", self.label)))?;
        let (now, title) = self.running_program(session)?;
        if now != program {
            return Err(FarError::unreachable(format!(
                "{} started another program while its screen was read",
                self.label
            )));
        }
        let mut pending = terminal::set_title(&title);
        pending.extend(waiting);
        Ok((Opened { stream, pending }, Screen { program, snapshot }))
    }

    fn end(&self, remote: &Remote, retry: bool) -> bool {
        let closed = self.stop_terminal(remote, retry);
        if !closed {
            self.unsettle();
        }
        lock(&self.terminals).remove(&remote.session);
        self.close_if_unused();
        closed
    }

    fn close_block(
        &self,
        surface: u64,
        workspace: &OwnWorkspace,
        host: Option<&Weak<SessionHost>>,
    ) {
        let params = json!({"surface_id": surface});
        loop {
            let closed = self
                .shows_workspace(workspace, Sending::Within(CLOSE_TIMEOUT))
                .and_then(|ours| {
                    if ours {
                        self.link
                            .call("surface.close", params.clone(), CLOSE_TIMEOUT)?;
                    }
                    Ok(())
                });
            match closed {
                Ok(()) => return,
                Err(error)
                    if matches!(
                        crate::client::legacy_code(&error),
                        ERR_NOT_FOUND | crate::protocol::ERR_SURFACE_GONE
                    ) =>
                {
                    return;
                }
                Err(error)
                    if error.is_transport()
                        && !self.link.is_closed()
                        && host
                            .and_then(Weak::upgrade)
                            .is_some_and(|host| !host.is_shutting_down()) =>
                {
                    std::thread::park_timeout(RECONNECT_FIRST);
                }
                Err(error) => {
                    log::warn!(
                        "paneflow-host: could not close remote surface {surface} on {}: {error}",
                        self.label
                    );
                    return;
                }
            }
        }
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
            let mut knows_the_session = true;
            if let Err(error) = &stopped {
                if should_retry(error) {
                    continue;
                }
                log::debug!("paneflow-host: {} stop: {error}", self.label);
                knows_the_session = match crate::client::legacy_code(error) {
                    crate::protocol::ERR_SESSION_NOT_LIVE => true,
                    ERR_NOT_FOUND | crate::protocol::ERR_SESSION_NOT_FOUND => false,
                    _ => break false,
                };
            }
            if let Some(surface) = remote.surface {
                if !knows_the_session {
                    let sending = Sending::Within(CLOSE_TIMEOUT);
                    match self.shows_session(surface, &remote.session, sending) {
                        Ok(true) => {}
                        Ok(false) => break true,
                        Err(error) if should_retry(&error) => continue,
                        Err(_) => break false,
                    }
                }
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
        self.settling.ask();
    }
}

fn hear(terminals: &Terminals, settling: &settle::Settling, event: LinkEvent) {
    match event {
        LinkEvent::Event {
            event_type,
            payload,
        } if event_type == AGENT_FOLLOW => {
            if let Some(rows) = payload["sessions"].as_array() {
                for row in rows {
                    let terminal = row["session"]
                        .as_str()
                        .and_then(|session| lock(terminals).get(session)?.upgrade());
                    if let Some(terminal) = terminal {
                        terminal.hear_row(row);
                        terminal.hear_runtime(row);
                    }
                }
                return;
            }
            let terminal = payload["session"]
                .as_str()
                .and_then(|session| lock(terminals).get(session)?.upgrade());
            if let Some(terminal) = terminal {
                terminal.hear(payload);
            }
        }
        LinkEvent::Event {
            event_type,
            mut payload,
        } if event_type == EVENTS_FOLLOW && payload["type"] == TERMINAL_PORTS_CHANGED => {
            let terminal = payload["session"]
                .as_str()
                .and_then(|session| lock(terminals).get(session)?.upgrade());
            if let Some(terminal) = terminal {
                terminal.hear_ports(payload["data"].take());
            }
        }
        LinkEvent::Event {
            event_type,
            payload,
        } if event_type == EVENTS_FOLLOW && payload["type"] == SURFACE_CLOSED => {
            if let Some(surface) = payload["surface_id"].as_u64() {
                settling.closed_there(surface);
            }
        }
        event @ (LinkEvent::Disconnected | LinkEvent::Connected { .. }) => {
            let held: Vec<_> = lock(terminals).values().filter_map(Weak::upgrade).collect();
            for terminal in held {
                if matches!(event, LinkEvent::Connected { .. }) {
                    lock(&terminal.outbox).gap.link_is_back(Instant::now());
                }
                terminal.wake();
            }
            settling.ask();
        }
        _ => {}
    }
}

#[derive(Debug)]
enum Task {
    Input(Typed),
    Size(u16, u16, CellSize),
    Owner(Option<String>),
    Appearance(SessionAppearance),
    Clear { program: u64 },
    Reset { program: u64 },
    Renewed,
    End { close_remote: bool },
}

#[derive(Debug)]
pub(crate) struct Typed {
    pub(crate) program: u64,
    pub(crate) at: Instant,
    pub(crate) by_the_user: bool,
    pub(crate) bytes: Vec<u8>,
    pub(crate) reports: Vec<Report>,
}

pub(crate) struct Screen {
    pub(crate) program: u64,
    pub(crate) snapshot: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
struct Loss {
    program: u64,
    found_at: Instant,
    told: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Relayed {
    #[default]
    Running,
    StaysThere,
    Over,
}

#[derive(Debug, Default)]
struct Outbox {
    relayed: Relayed,
    tasks: VecDeque<Task>,
    typed: usize,
    sending: bool,
    lost: Option<Loss>,
    gap: LossGap,
    ending: bool,
    closes_there: bool,
    exit: Option<u32>,
}

struct Opened {
    stream: DataStream,
    pending: Vec<u8>,
}

pub struct Far {
    machine: Mutex<Arc<Machine>>,
    is_found: AtomicBool,
    opened_on: moves::Connection,
    place: Mutex<renewal::Place>,
    request: FarRequest,
    snapshot: Vec<u8>,
    program: AtomicU64,
    lost_inputs: AtomicU64,
    opened: Mutex<Option<Opened>>,
    last_screen: Mutex<Option<Vec<u8>>>,
    closes_here: AtomicBool,
    outbox: Mutex<Outbox>,
    changed: Condvar,
    foreground: Mutex<Option<ForegroundProcess>>,
    foreground_runtime: Mutex<Option<&'static str>>,
    ports: Mutex<Option<TerminalPorts>>,
    shown_by: OnceLock<(Weak<SessionHost>, SessionId)>,
}

impl std::fmt::Debug for Far {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Far")
            .field("machine", &self.machine())
            .field("session", &self.remote().session)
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
        panes_wait_for_it: bool,
    ) -> Result<FarOpening, FarError> {
        let machine = machines.reach_now(record, home, panes_wait_for_it)?;
        let variant = machine.variant(asked.variant.trim())?;
        if variant.as_ref().is_some_and(|variant| {
            machine.revision < DETACHED_SURFACES_REVISION
                && !variant.variant.starts_with("terminal.")
        }) {
            return Err(FarError::invalid(format!(
                "{} cannot place this surface remotely",
                machine.label
            )));
        }
        let opening = Opening::on(&machine);
        let made = machine.create(asked).and_then(|placed| match placed {
            Placement::Terminal(remote) => {
                Self::attach(&machine, remote, asked.clone(), true).map(|mut started| {
                    started.variant = variant;
                    FarOpening::Terminal(started)
                })
            }
            Placement::Block { surface, workspace } => {
                let Some(variant) = variant else {
                    machine.close_block(surface, &workspace, None);
                    return Err(machine.unexpected("surface.create"));
                };
                machine.learn_run(surface);
                let request = FarRequest {
                    variant: variant.variant.clone(),
                    ..asked.clone()
                };
                Ok(FarOpening::Block(
                    FarBlock::show(&machine, request, (surface, workspace), OnceLock::new()),
                    variant,
                ))
            }
        });
        drop(opening);
        made.inspect_err(|_| {
            if !machine.is_connected() {
                machine.unsettle();
            }
        })
    }

    fn attach(
        machine: &Arc<Machine>,
        remote: Remote,
        request: FarRequest,
        stop_if_unreadable: bool,
    ) -> Result<FarTerminal, FarError> {
        let (opened, screen) = match machine.open_screen(&remote.session) {
            Ok(opened) => opened,
            Err(error) => {
                if stop_if_unreadable {
                    machine.end(&remote, false);
                }
                return Err(error);
            }
        };
        let terminal = Self::shown_at(machine, remote.clone(), request, screen)?;
        *lock(&terminal.opened) = Some(opened);
        if let Err(error) = relay::start(&terminal) {
            if stop_if_unreadable {
                terminal.machine().end(&remote, false);
            }
            return Err(FarError::unreachable(format!(
                "cannot relay a terminal: {error}"
            )));
        }
        Ok(FarTerminal {
            types_its_command: machine.revision >= DETACHED_SURFACES_REVISION,
            terminal,
            variant: None,
        })
    }

    fn shown_at(
        machine: &Arc<Machine>,
        remote: Remote,
        request: FarRequest,
        screen: Screen,
    ) -> Result<Arc<Self>, FarError> {
        let session = remote.session.clone();
        let terminal = Arc::new(Self {
            place: Mutex::new(renewal::Place::at(remote, machine.host_id())),
            request,
            snapshot: screen.snapshot,
            program: AtomicU64::new(screen.program),
            lost_inputs: AtomicU64::new(0),
            opened: Mutex::default(),
            last_screen: Mutex::default(),
            closes_here: AtomicBool::new(false),
            outbox: Mutex::default(),
            changed: Condvar::new(),
            foreground: Mutex::default(),
            foreground_runtime: Mutex::default(),
            ports: Mutex::default(),
            shown_by: OnceLock::new(),
            machine: Mutex::new(Arc::clone(machine)),
            is_found: AtomicBool::new(true),
            opened_on: moves::Connection::of(machine),
        });
        terminal.is_held_by_its_machine(&session)?;
        Ok(terminal)
    }

    fn ended_there(
        machine: &Arc<Machine>,
        remote: Remote,
        request: FarRequest,
        end: renewal::End,
    ) -> Result<FarTerminal, FarError> {
        let screen = Screen {
            program: end.program,
            snapshot: Vec::new(),
        };
        let terminal = Self::shown_at(machine, remote, request, screen)?;
        *lock(&terminal.last_screen) = Some(end.screen);
        {
            let mut outbox = lock(&terminal.outbox);
            outbox.exit = Some(end.code);
            outbox.relayed = Relayed::StaysThere;
        }
        Ok(FarTerminal {
            terminal,
            types_its_command: true,
            variant: None,
        })
    }

    fn stays_there(&self) -> bool {
        lock(&self.outbox).relayed == Relayed::StaysThere
    }

    pub(crate) fn has_ended_there(&self) -> bool {
        let outbox = lock(&self.outbox);
        outbox.exit.is_some() && !outbox.ending
    }

    pub(crate) fn is_over(&self) -> bool {
        lock(&self.outbox).relayed == Relayed::Over
    }

    fn is_shown(&self) -> bool {
        self.shown_by.get().is_some_and(|(host, session)| {
            host.upgrade().is_some_and(|host| {
                host.worker_lane()
                    .is_some_and(|lane| lane.terminal_address(session.as_str()).is_some())
            })
        })
    }

    fn close_here(&self) {
        if lock(&self.outbox).ending || self.closes_here.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some((_, session)) = self.shown_by.get() {
            self.machine().tell_it_is_lost(LostRemote::Session(session));
        }
    }

    fn was_closed_there(&self) {
        if !self.is_over() {
            self.close_here();
        }
    }

    pub(crate) fn record(&self) -> String {
        self.machine().record.clone()
    }

    pub(crate) fn is_on_windows(&self) -> bool {
        self.machine().windows
    }

    fn surface_with_files(&self) -> Result<u64, FarError> {
        let machine = self.machine();
        let label = &machine.label;
        if machine.revision < TERMINAL_FILES_REVISION {
            return Err(FarError::new(
                crate::worker_lane::ERR_STREAM_ON_CONTROL,
                format!(
                    "{label} runs an older Paneflow that takes no files for a terminal; update it"
                ),
            ));
        }
        self.remote()
            .surface
            .ok_or_else(|| FarError::invalid(format!("{label} shows this terminal on no surface")))
    }

    pub(crate) fn about_its_files(
        &self,
        method: &str,
        mut params: Value,
    ) -> Result<Value, FarError> {
        self.surface_with_files()?;
        params["session"] = json!(self.remote().session);
        params["generation"] = json!(self.program());
        self.machine().call(method, params).map(heard::data)
    }

    pub(crate) fn surface_request(
        &self,
        client: Option<&str>,
        request: FarSurfaceRequest,
    ) -> Result<Value, FarError> {
        let machine = self.machine_that_shows_it()?;
        let remote = self.remote();
        let surface_id = remote.surface.ok_or_else(|| {
            FarError::invalid(format!(
                "{} has no surface for this terminal",
                machine.label
            ))
        })?;
        let caller = client.zip(remote.workspace).map(|(client, workspace)| {
            let host = self.shown_by.get().map(|(host, _)| host);
            (client, workspace.id, host)
        });
        machine.surface_request(surface_id, caller, request)
    }

    pub(crate) fn surface_stream(&self, stream: crate::worker_lane::SurfaceStream) {
        let machine = self.machine_that_shows_it().ok();
        let remote = self.remote();
        if let Some(((surface, workspace), machine)) =
            remote.surface.zip(remote.workspace).zip(machine)
        {
            surface_data::relay(
                &machine,
                surface,
                workspace.id,
                self.shown_by.get().map(|(host, _)| host),
                stream,
            );
        } else {
            stream.bytes.end(paneflow_wire::bytes::EndCode::RefNotFound);
        }
    }

    pub(crate) fn ports(&self, page: Option<(&str, usize)>) -> Result<TerminalPorts, FarError> {
        let mut params = json!({"session": self.remote().session});
        if let Some((id, offset)) = page {
            params["id"] = json!(id);
            params["offset"] = json!(offset);
        }
        let answer = self.machine().call("surface.ports", params)?;
        decode_ports(answer).ok_or_else(|| {
            FarError::unreachable(format!(
                "{} answered with an invalid port list",
                self.machine().label
            ))
        })
    }

    pub(crate) fn announced_ports(&self) -> Option<TerminalPorts> {
        lock(&self.ports).clone()
    }

    fn hear_ports(&self, data: Value) {
        let Some(ports) = decode_ports(data) else {
            return;
        };
        *lock(&self.ports) = Some(ports.clone());
        if let Some((host, session)) = self.shown_by.get()
            && let Some(host) = host.upgrade()
        {
            host.announce_ports(session, &ports);
        }
    }

    pub(crate) fn open_bytes(&self, reference: &str) -> Result<ByteStream, FarError> {
        let machine = self.machine_that_shows_it()?;
        let surface = self.surface_with_files()?;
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

    pub(crate) fn program(&self) -> u64 {
        self.program.load(Ordering::Acquire)
    }

    pub(crate) fn shows_program(&self, program: u64) {
        self.program.store(program, Ordering::Release);
        if let Some(surface) = self.remote().surface {
            self.machine().runs.drawn_again(surface);
        }
    }

    pub(crate) fn label(&self) -> String {
        self.machine()
            .label
            .chars()
            .filter(|c| !c.is_control())
            .collect()
    }

    pub(crate) fn refuses_the_rest_of_a_command(
        &self,
        input: &Report,
        bytes: &[u8],
    ) -> Option<receipt::LostBefore> {
        let mut outbox = lock(&self.outbox);
        let connected = self.machine().is_connected();
        outbox.gap.refuses(input, bytes, Instant::now(), connected)
    }

    pub(crate) fn lost_inputs(&self) -> u64 {
        self.lost_inputs.load(Ordering::Acquire)
    }

    fn tell_lost_input(&self) {
        let number = self.lost_inputs.fetch_add(1, Ordering::AcqRel) + 1;
        if let Some((host, session)) = self.shown_by.get()
            && let Some(host) = host.upgrade()
            && let Ok(Ok(stream)) = host.output_stream(session, None)
        {
            stream.append_inband(&crate::data_stream::input_lost_message(number));
        }
    }

    pub(crate) fn shown_by(&self, host: Weak<SessionHost>, session: SessionId) {
        let _ = self.shown_by.set((host, session));
        self.ask_its_folder();
    }

    pub(crate) fn reconnect_with(&self, asker: impl crate::ssh::Asker + 'static) -> bool {
        let machine = self.machine();
        if machine.is_connected() || !machine.questions().offer_reconnect(asker) {
            return false;
        }
        machine.link.reconnect_now();
        machine.settling.ask();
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
                        self.machine().label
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
                    format!(
                        "The connection to {} was interrupted.",
                        self.machine().label
                    ),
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

    pub(crate) fn foreground_runtime(&self) -> Option<&'static str> {
        *lock(&self.foreground_runtime)
    }

    fn hear_runtime(&self, frame: &Value) {
        let runtime = frame["foreground_runtime_id"]
            .as_str()
            .and_then(runtime_by_id)
            .map(|runtime| runtime.id);
        {
            let mut held = lock(&self.foreground_runtime);
            if *held == runtime {
                return;
            }
            *held = runtime;
        }
        if let Some((host, session)) = self.shown_by.get()
            && let Some(host) = host.upgrade()
        {
            host.announce_session_change(session);
        }
    }

    pub(crate) fn owned_by(&self, client: Option<String>) {
        self.ask(Task::Owner(client));
    }

    pub(crate) fn paint(&self, appearance: SessionAppearance) {
        self.ask(Task::Appearance(appearance));
    }

    pub(crate) fn clear(&self) {
        self.ask(Task::Clear {
            program: self.program(),
        });
    }

    pub(crate) fn reset(&self) {
        self.ask(Task::Reset {
            program: self.program(),
        });
    }

    pub(crate) fn end(self: &Arc<Self>) {
        self.finish(true);
    }

    pub(crate) fn leave(self: &Arc<Self>) {
        self.finish(false);
    }

    fn finish(self: &Arc<Self>, close_remote: bool) {
        let mut outbox = lock(&self.outbox);
        if outbox.relayed == Relayed::Over || std::mem::replace(&mut outbox.ending, true) {
            return;
        }
        outbox.closes_there = close_remote;
        if close_remote {
            self.record_closing();
        }
        if outbox.relayed == Relayed::StaysThere {
            outbox.relayed = Relayed::Over;
            if close_remote {
                relay::close(self);
            }
            return;
        }
        outbox
            .tasks
            .retain(|task| close_remote && matches!(task, Task::Input(_)));
        outbox.tasks.push_back(Task::End { close_remote });
        outbox.exit.get_or_insert(STOPPED_EXIT);
        self.changed.notify_all();
    }

    fn wake(&self) {
        self.changed.notify_all();
    }

    fn hear(&self, mut frame: Value) {
        self.hear_row(&frame);
        self.hear_runtime(&frame);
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
                self.machine().label
            );
        }
    }
}

fn decode_ports(answer: Value) -> Option<TerminalPorts> {
    serde_json::from_value(heard::data(answer)).ok()
}
