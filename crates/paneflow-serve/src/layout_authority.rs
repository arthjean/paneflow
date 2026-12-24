use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use paneflow_api::history::SharedLayouts;
use paneflow_api::methods::events::{
    ChangedRevision, CloseReason, ClosedSurface, CreatedSurface, CreatedWorkspace, EventData,
    EventIds, NoData, PaneFocus, PublishedEvent, TabName, WorkspacePlace, WorkspaceTitle,
};
use paneflow_api::methods::layout::{
    Adopted, AppliedOp, Attached, ERR_LAYOUT_REFUSED, ERR_UNSAVED_CHANGES, HOST_UNREACHABLE,
    HeldUnsaved, LAUNCH_FAILED, LaunchParams, Launched, LayoutSnapshot, Lease, NO_CONNECTION,
    NOT_ATTACHED, OpResult, SweepParams, Swept, UNSAVED, UnsavedTab, View, ZoomResult,
};
use paneflow_config::schema::{
    SANDBOX_FOLDER_ENV, SANDBOX_REQUEST_ENV, SessionGeneration, SessionId, SessionState,
    SurfaceDefinition,
};
use paneflow_config::session_file::SessionWriteError;
use paneflow_host::{HostError, RemovedAfterStop, SessionSummary};
use paneflow_layout::{
    Effect, Event, EventScope, IdBlock, IdSource, LEASE_BLOCK, Model, Op, OpError, Snapshot,
    SurfaceId,
};
use serde::Deserialize as _;
use serde_json::{Value, json};

use crate::authority::Authority;
use crate::launcher::{LaunchError, LaunchInputs, LaunchSupport, SessionLink, SessionStarter};
use crate::registry::ServeError;
use crate::surface_types::Surfaces;
use crate::typing::Typed;
use paneflow_host::host::CreatedSession;

pub const SAVE_DEBOUNCE: Duration = Duration::from_millis(150);
pub const MAX_LAYOUT_FRAME_BYTES: usize = 16 * 1024 * 1024;
use crate::sweep::{ListedRecord, layout_sessions, orphan_sweep};

const LAUNCH_BIND_GRACE: Duration = Duration::from_secs(120);
const IDLE_WAKE: Duration = Duration::from_secs(5);
const HOST_CLIENT: &str = "paneflow-serve-layout";
const UNREADABLE_SUFFIX: &str = "unreadable";
const PARTIAL_SUFFIX: &str = "partial";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConnectionId(pub u64);

impl ConnectionId {
    pub const INTERNAL: Self = Self(0);
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Loaded {
    Missing,
    Read,
    Unreadable(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Replaced {
    Unreadable,
    Partial { path: PathBuf },
    Older { version: u32, path: PathBuf },
}

impl Replaced {
    fn lost_parts(&self) -> bool {
        matches!(self, Self::Unreadable | Self::Partial { .. })
    }
}

struct SetAside {
    path: PathBuf,
    sessions: Vec<SessionId>,
}

fn named_sessions(path: &Path) -> Vec<SessionId> {
    let bytes = std::fs::read(path).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    let quoted: Vec<&str> = text.split('"').collect();
    quoted
        .windows(3)
        .filter(|parts| parts[0] == "session" && parts[1].trim() == ":")
        .filter_map(|parts| parts[2].parse().ok())
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HostWork {
    Stop(SessionId),
    Rehome {
        session: SessionId,
        workspace: paneflow_config::schema::WorkspaceId,
    },
}

struct Core {
    model: Model,
    loaded: Loaded,
    replaced: Option<Replaced>,
    setting_aside: bool,
    dirty_since: Option<Instant>,
    written_revision: Option<u64>,
    clients: BTreeMap<ConnectionId, String>,
    attached: BTreeMap<ConnectionId, String>,
    unsaved: BTreeMap<ConnectionId, BTreeMap<u64, Vec<String>>>,
    leases: HashMap<String, Vec<IdBlock>>,
    reload_before_next: bool,
    reread: bool,
    live_sweep_due: bool,
    file_stamp: Option<FileStamp>,
    writing: bool,
    write_failure: Option<String>,
    logged_causes: HashSet<String>,
    host_work: VecDeque<HostWork>,
    launching: HashMap<SessionId, Instant>,
    unplaced: HashSet<SessionId>,
    replacing: HashMap<SurfaceId, SessionId>,
    writes: u64,
    closed: bool,
    views: crate::workspace_views::ViewBook,
    surfaces: Arc<Surfaces>,
}

impl Core {
    fn sessions_to_keep(&mut self) -> HashSet<SessionId> {
        let mut kept = layout_sessions(self.model.state());
        self.launching.retain(|session, started| {
            !kept.contains(session) && started.elapsed() < LAUNCH_BIND_GRACE
        });
        kept.extend(self.launching.keys().cloned());
        kept.extend(self.unplaced.iter().cloned());
        kept.extend(self.model.undo_history().held_sessions());
        kept
    }

    fn settle_launch(&mut self, session: &SessionId) {
        self.launching.remove(session);
        self.unplaced.remove(session);
    }
}

pub struct SessionPlaces {
    pub shown: HashMap<String, (u64, u64)>,
    pub awaited: HashSet<String>,
}

pub struct LayoutAuthority {
    home: PathBuf,
    path: PathBuf,
    host: crate::core::Core,
    epoch: String,
    core: Mutex<Core>,
    layouts: SharedLayouts,
    wake: Condvar,
    support: LaunchSupport,
    starter: Arc<dyn SessionStarter>,
    surfaces: Arc<Surfaces>,
    lease_calls: std::sync::atomic::AtomicU64,
    adopt_calls: std::sync::atomic::AtomicU64,
}

pub struct ApplyOutcome {
    pub applied: AppliedOp,
    pub created: Vec<(SurfaceId, CreatedSession)>,
    pub launch_error: Option<ServeError>,
}

pub type LogEvents<'a> = &'a dyn Fn(&[PublishedEvent]);

pub const PLACEHOLDER_FLOOR: u64 = 1 << 52;

pub struct BatchOutcome {
    pub revisions: BTreeMap<String, u64>,
    pub ids: BTreeMap<String, u64>,
    pub results: Vec<OpResult>,
    pub events: Vec<PublishedEvent>,
    pub to_type: Vec<(CreatedSession, Typed)>,
    pub launch_error: Option<ServeError>,
}

fn op_result(outcome: &paneflow_layout::Outcome) -> OpResult {
    OpResult {
        created_pane_ids: outcome.created_panes.iter().map(|id| id.get()).collect(),
        created_slot_ids: outcome.created_slots.iter().map(|id| id.get()).collect(),
        created_split_ids: outcome.created_splits.iter().map(|id| id.get()).collect(),
        removed_split_ids: outcome.removed_splits.iter().map(|id| id.get()).collect(),
        created_layer_ids: outcome.created_layers.iter().map(|id| id.get()).collect(),
        zoom: outcome.zoom.map(|zoom| ZoomResult {
            pane_id: zoom.pane.get(),
            zoomed: zoom.zoomed,
        }),
    }
}

fn remap_placeholders(value: &mut Value, assigned: &BTreeMap<u64, u64>) {
    match value {
        Value::Number(number) => {
            if let Some(id) = number.as_u64().and_then(|raw| assigned.get(&raw)) {
                *value = Value::from(*id);
            }
        }
        Value::Array(items) => {
            for item in items {
                remap_placeholders(item, assigned);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                remap_placeholders(item, assigned);
            }
        }
        _ => {}
    }
}

#[derive(Clone, Copy)]
struct Attempt<'a> {
    connection: ConnectionId,
    kind: &'a str,
    op: &'a Op,
    ids_from: Option<u64>,
    now_ms: u64,
    launches_here: bool,
}

#[derive(Clone, Copy)]
pub struct Requester<'a> {
    pub(crate) connection: ConnectionId,
    pub(crate) authority: Option<&'a Authority>,
}

impl From<ConnectionId> for Requester<'_> {
    fn from(connection: ConnectionId) -> Self {
        Self {
            connection,
            authority: None,
        }
    }
}

#[derive(Clone)]
struct Launch {
    surface: SurfaceId,
    named: Option<SessionId>,
    inputs: LaunchInputs,
}

fn launches_of(state: &paneflow_layout::State, spawns: &[SurfaceId]) -> Vec<Launch> {
    spawns
        .iter()
        .filter_map(|surface| {
            let known = state.surface(*surface)?;
            let inputs = crate::launcher::inputs_from_model(state, *surface)?;
            Some(Launch {
                surface: *surface,
                named: known.session().cloned(),
                inputs,
            })
        })
        .collect()
}

fn surface_ids(state: &paneflow_layout::State, surface: SurfaceId) -> Option<EventIds> {
    let workspace = state.workspace_of_surface(surface)?;
    let at = state.find_surface(surface);
    Some(EventIds {
        workspace_id: Some(workspace.id.get()),
        tab_id: at.map(|at| at.tab.get()),
        slot_id: at.map(|at| at.slot.get()),
        pane_id: at.map(|at| at.pane.get()),
        surface_id: Some(surface.get()),
        session: state
            .surface(surface)
            .and_then(|known| known.session())
            .map(ToString::to_string),
    })
}

fn workspace_of(
    state: &paneflow_layout::State,
    surface: SurfaceId,
) -> Option<paneflow_layout::WorkspaceId> {
    Some(state.workspace_of_surface(surface)?.id)
}

fn session_in(
    state: &paneflow_layout::State,
    surface: SurfaceId,
) -> Result<Option<SessionId>, HostError> {
    state
        .surface(surface)
        .filter(|known| known.is_terminal())
        .map(|known| known.session().cloned())
        .ok_or(HostError::SurfaceGone(surface.get()))
}

struct Replacing<'a> {
    authority: &'a LayoutAuthority,
    surface: SurfaceId,
}

impl Drop for Replacing<'_> {
    fn drop(&mut self) {
        self.authority.lock().replacing.remove(&self.surface);
    }
}

struct AheadSession {
    surface: SurfaceId,
    workspace: Option<paneflow_layout::WorkspaceId>,
    session: SessionId,
    created: Option<CreatedSession>,
    binds: bool,
}

#[derive(Default)]
struct LaunchesAhead {
    link: Option<Box<dyn SessionLink>>,
    started: Vec<AheadSession>,
    failed: Vec<(SurfaceId, ServeError)>,
}

impl LaunchesAhead {
    fn unattempted(&self, launches: &[Launch]) -> Vec<Launch> {
        launches
            .iter()
            .filter(|launch| {
                let surface = launch.surface;
                !self.started.iter().any(|known| known.surface == surface)
                    && !self.failed.iter().any(|(known, _)| *known == surface)
            })
            .cloned()
            .collect()
    }

    fn take_started(&mut self, surface: SurfaceId) -> Option<AheadSession> {
        let index = self
            .started
            .iter()
            .position(|started| started.surface == surface)?;
        Some(self.started.swap_remove(index))
    }

    fn take_failure(&mut self, surface: SurfaceId) -> Option<(SurfaceId, ServeError)> {
        let index = self
            .failed
            .iter()
            .position(|(known, _)| *known == surface)?;
        Some(self.failed.swap_remove(index))
    }
}

#[derive(Default)]
struct BoundAhead {
    events: Vec<PublishedEvent>,
    created: Vec<(SurfaceId, CreatedSession)>,
    launch_error: Option<ServeError>,
}

fn not_started(failed: Vec<(SurfaceId, ServeError)>) -> Option<ServeError> {
    let message = failed
        .iter()
        .map(|(surface, error)| {
            format!(
                "terminal {} did not start: {}",
                surface.get(),
                error.message
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    let surface_ids: Vec<u64> = failed.iter().map(|(surface, _)| surface.get()).collect();
    let (_, mut error) = failed.into_iter().next()?;
    error.message = message;
    if let Some(Value::Object(data)) = error.data.as_mut() {
        data.insert("surface_ids".to_string(), json!(surface_ids));
    }
    Some(error)
}

struct BatchOp {
    kind: String,
    op: Op,
}

fn resolve_batch(
    ops: Vec<Value>,
    mut allocate: impl FnMut() -> u64,
) -> Result<(Vec<BatchOp>, BTreeMap<u64, u64>), ServeError> {
    let mut assigned = BTreeMap::new();
    let mut resolved = Vec::with_capacity(ops.len());
    for mut raw in ops {
        let kind = op_kind(&raw);
        let decode = |raw: Value| {
            serde_json::from_value::<Op>(raw).map_err(|error| {
                invalid_params(format!("the op {kind} is not a layout op: {error}"))
            })
        };
        remap_placeholders(&mut raw, &assigned);
        for id in decode(raw.clone())?.new_ids() {
            if id < PLACEHOLDER_FLOOR || assigned.contains_key(&id) {
                return Err(op_refused(
                    &kind,
                    OpError::Invalid,
                    Some(format!(
                        "new id {id} is not an unused placeholder; the server assigns every new id, so name each new element with its own id from {PLACEHOLDER_FLOOR} up"
                    )),
                ));
            }
            assigned.insert(id, allocate());
        }
        remap_placeholders(&mut raw, &assigned);
        let op = decode(raw)?;
        resolved.push(BatchOp { kind, op });
    }
    Ok((resolved, assigned))
}

struct BatchTrial {
    model: Model,
    applied: Vec<paneflow_layout::Applied>,
    launches: Vec<Launch>,
}

fn try_batch(
    core: &Core,
    requester: Requester<'_>,
    ops: &[BatchOp],
    assigned: &BTreeMap<u64, u64>,
    now_ms: u64,
) -> Result<BatchTrial, ServeError> {
    let mut trial = core.model.clone();
    for id in assigned.values() {
        if !trial.reserve_exact(*id) {
            return Err(refused(
                OpError::Invalid.reason(),
                format!("id {id} is already in use"),
            ));
        }
    }
    let mut applied_ops = Vec::with_capacity(ops.len());
    let mut spawns = Vec::new();
    for BatchOp { kind, op } in ops {
        let applied = trial
            .apply(op.clone(), now_ms)
            .map_err(|error| op_refused(kind, error, refusal_cause(trial.state(), op, error)))?;
        if let Some(cause) = unknown_type(&core.surfaces, trial.state(), op) {
            return Err(op_refused(kind, OpError::Invalid, Some(cause)));
        }
        keeps_unsaved(
            core,
            requester.connection,
            core.model.state(),
            trial.state(),
        )?;
        keeps_in_the_sandbox(
            &core.surfaces,
            requester.authority,
            core.model.state(),
            trial.state(),
        )?;
        spawns.extend(spawned_surfaces(&applied.effects));
        applied_ops.push(applied);
    }
    let mut launches = launches_of(trial.state(), &spawns);
    launches.retain(|launch| launch.named.is_none());
    Ok(BatchTrial {
        model: trial,
        applied: applied_ops,
        launches,
    })
}

fn refused(reason: &str, message: impl Into<String>) -> ServeError {
    ServeError {
        code: ERR_LAYOUT_REFUSED,
        message: message.into(),
        data: Some(json!({"reason": reason})),
    }
}

fn op_refused(kind: &str, error: OpError, cause: Option<String>) -> ServeError {
    let message = match &cause {
        Some(cause) => format!("the layout op {kind} was refused: {error} ({cause})"),
        None => format!("the layout op {kind} was refused: {error}"),
    };
    log::warn!("paneflow-serve: {message}");
    ServeError {
        code: ERR_LAYOUT_REFUSED,
        message,
        data: Some(json!({"reason": error.reason(), "op": kind, "cause": cause})),
    }
}

fn tab_ids(state: &paneflow_layout::State) -> HashSet<u64> {
    state
        .workspaces
        .iter()
        .flat_map(|workspace| workspace.tabs.iter())
        .map(|tab| tab.id.0)
        .collect()
}

fn keeps_unsaved(
    core: &Core,
    requester: ConnectionId,
    before: &paneflow_layout::State,
    after: &paneflow_layout::State,
) -> Result<(), ServeError> {
    if core.unsaved.keys().all(|holder| *holder == requester) {
        return Ok(());
    }
    let existed = tab_ids(before);
    let remaining = tab_ids(after);
    let mut tabs = BTreeSet::new();
    let mut files = BTreeSet::new();
    for (holder, held) in &core.unsaved {
        if *holder == requester {
            continue;
        }
        for (tab, names) in held {
            if existed.contains(tab) && !remaining.contains(tab) {
                tabs.insert(*tab);
                files.extend(names.iter().cloned());
            }
        }
    }
    if tabs.is_empty() {
        return Ok(());
    }
    let files: Vec<String> = files.into_iter().collect();
    let noun = if files.len() == 1 { "file" } else { "files" };
    Err(ServeError {
        code: ERR_UNSAVED_CHANGES,
        message: format!(
            "Unsaved changes in {} {noun} would be lost: {}; save or discard them in Paneflow first",
            files.len(),
            files.join(", ")
        ),
        data: Some(json!({"reason": UNSAVED, "tab_ids": tabs, "files": files})),
    })
}

fn drops_held_tab(core: &Core, model: &Model) -> bool {
    keeps_unsaved(
        core,
        ConnectionId::INTERNAL,
        core.model.state(),
        model.state(),
    )
    .is_err()
}

fn op_kind(op: &Value) -> String {
    op.get("op")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string()
}

fn refusal_cause(state: &paneflow_layout::State, op: &Op, error: OpError) -> Option<String> {
    match (op, error) {
        (Op::BindSession { surface, session }, OpError::Invalid) => {
            let bound = state.surface(*surface)?.session()?;
            Some(format!(
                "surface {} already shows session {bound}, not {session}",
                surface.get()
            ))
        }
        (
            Op::RaiseLayer {
                layer,
                above: Some(other),
            }
            | Op::LowerLayer {
                layer,
                below: Some(other),
            },
            OpError::Invalid,
        ) => Some(format!(
            "layer {} is ordered only against another floating layer of its tab, and {} is not one",
            layer.get(),
            other.get()
        )),
        (
            Op::ResizePane {
                before,
                after,
                direction,
                ..
            },
            OpError::Invalid,
        ) => Some(format!(
            "ratio must be above 0 and below 1, and a {} split must have pane {} before pane {}",
            direction.as_layout_str(),
            before.get(),
            after.get()
        )),
        _ => None,
    }
}

fn invalid_params(message: impl Into<String>) -> ServeError {
    ServeError::invalid_params(message)
}

fn launch_refused(error: &LaunchError) -> ServeError {
    match error {
        LaunchError::Unreachable(message) => refused(
            HOST_UNREACHABLE,
            format!("the terminal host is unreachable: {message}"),
        ),
        LaunchError::Refused(message) => refused(
            LAUNCH_FAILED,
            format!("the terminal host refused the session: {message}"),
        ),
    }
}

fn decode_param<T: serde::de::DeserializeOwned>(
    value: Option<Value>,
    what: &str,
) -> Result<Option<T>, ServeError> {
    value
        .map(serde_json::from_value)
        .transpose()
        .map_err(|error| invalid_params(format!("{what} is malformed: {error}")))
}

fn spawned_surfaces(effects: &[Effect]) -> Vec<SurfaceId> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Spawn { surface } => Some(*surface),
            _ => None,
        })
        .collect()
}

pub struct WantedSurface {
    pub surface: u64,
    pub definition: SurfaceDefinition,
    pub ids: EventIds,
}

pub struct Published<'a> {
    pub surfaces: &'a Surfaces,
    pub ended: &'a HashSet<SessionId>,
}

impl Published<'_> {
    fn created(&self, scope: &EventScope) -> CreatedSurface {
        let facts = self.surfaces.facts(&shown_definition(scope));
        CreatedSurface {
            type_name: facts.type_name,
            variant: facts.variant,
            label: facts.label,
            layer_id: scope.layer.map(|id| id.get()),
            ui: facts.ui,
            drag: facts.drag,
            drop: facts.drop,
        }
    }

    fn closed(&self, events: &[Event], scope: &EventScope) -> ClosedSurface {
        let facts = self.surfaces.facts(&shown_definition(scope));
        let ended = scope
            .session
            .as_ref()
            .is_some_and(|session| self.ended.contains(session))
            || scope
                .surface
                .is_some_and(|surface| self.surfaces.has_ended(surface.get()));
        let with_its_workspace = events.iter().any(|event| {
            matches!(event, Event::WorkspaceClosed { workspace, .. } if Some(*workspace) == scope.workspace)
        });
        ClosedSurface {
            type_name: facts.type_name,
            variant: facts.variant,
            label: facts.label,
            layer_id: scope.layer.map(|id| id.get()),
            reason: match (ended, with_its_workspace) {
                (true, _) => CloseReason::Exit,
                (false, true) => CloseReason::Workspace,
                (false, false) => CloseReason::Request,
            },
        }
    }
}

fn shown_definition(scope: &EventScope) -> SurfaceDefinition {
    scope.shown.as_deref().cloned().unwrap_or_default()
}

const OPS_THAT_CLOSE: &[&str] = &[
    "close_layer",
    "close_pane",
    "close_surface",
    "close_tab",
    "close_workspace",
    "launch_template",
    "restore_layout",
];

fn unknown_type(surfaces: &Surfaces, state: &paneflow_layout::State, op: &Op) -> Option<String> {
    op.new_ids().into_iter().find_map(|id| {
        let name = state.surface(SurfaceId(id))?.type_name();
        surfaces
            .get(name)
            .is_none()
            .then(|| format!("there is no surface type {name}"))
    })
}

fn keeps_in_the_sandbox(
    surfaces: &Surfaces,
    authority: Option<&Authority>,
    before: &paneflow_layout::State,
    after: &paneflow_layout::State,
) -> Result<(), ServeError> {
    let Some((authority, sandbox)) =
        authority.and_then(|authority| Some((authority, authority.sandbox.as_ref()?)))
    else {
        return Ok(());
    };
    let escaping = after.surfaces().find(|surface| {
        before.surface(surface.id).is_none()
            && !surfaces.is_process(surface.type_name())
            && !surfaces.stays_in(sandbox, &surface.definition)
    });
    match escaping {
        Some(surface) => {
            authority.refuse_in_sandbox(&format!("a surface of type {}", surface.type_name()))
        }
        None => Ok(()),
    }
}

fn event_data(
    published: &Published<'_>,
    events: &[Event],
    (event, scope): (&Event, &EventScope),
    revision: u64,
) -> EventData {
    let title = || scope.name.clone().unwrap_or_default();
    let tab_name = || TabName {
        name: scope.name.clone(),
    };
    match event {
        Event::WorkspaceCreated { .. } => EventData::WorkspaceCreated(CreatedWorkspace {
            title: title(),
            space: scope.space.as_ref().map(ToString::to_string),
        }),
        Event::WorkspaceClosed { .. } => EventData::WorkspaceClosed(NoData {}),
        Event::WorkspaceRenamed { .. } => {
            EventData::WorkspaceRenamed(WorkspaceTitle { title: title() })
        }
        Event::WorkspaceMoved { before, .. } => EventData::WorkspaceMoved(WorkspacePlace {
            before_workspace_id: before.map(|id| id.get()),
        }),
        Event::WorkspaceSelected { .. } => EventData::WorkspaceSelected(NoData {}),
        Event::TabCreated { .. } => EventData::TabCreated(tab_name()),
        Event::TabClosed { .. } => EventData::TabClosed(NoData {}),
        Event::TabRenamed { .. } => EventData::TabRenamed(tab_name()),
        Event::TabSelected { .. } => EventData::TabSelected(NoData {}),
        Event::SlotCreated { .. } => EventData::SlotCreated(NoData {}),
        Event::SlotClosed { .. } => EventData::SlotClosed(NoData {}),
        Event::PaneCreated { .. } => EventData::PaneCreated(NoData {}),
        Event::PaneClosed { .. } => EventData::PaneClosed(NoData {}),
        Event::PaneFocused { same_slot, .. } => EventData::PaneFocused(PaneFocus {
            same_slot: *same_slot,
        }),
        Event::SurfaceCreated { .. } => EventData::SurfaceCreated(published.created(scope)),
        Event::SurfaceClosed { .. } => EventData::SurfaceClosed(published.closed(events, scope)),
        Event::SurfaceRenamed { .. } => EventData::SurfaceRenamed(NoData {}),
        Event::LayoutChanged { .. } => EventData::LayoutChanged(ChangedRevision { revision }),
    }
}

pub fn published_events(
    published: &Published<'_>,
    events: &[Event],
    scopes: &[EventScope],
    revision: u64,
) -> Vec<PublishedEvent> {
    events
        .iter()
        .zip(scopes)
        .map(|(event, scope)| {
            PublishedEvent::new(
                EventIds {
                    workspace_id: scope.workspace.map(|id| id.get()),
                    tab_id: scope.tab.map(|id| id.get()),
                    slot_id: scope.slot.map(|id| id.get()),
                    pane_id: scope.pane.map(|id| id.get()),
                    surface_id: scope.surface.map(|id| id.get()),
                    session: scope.session.as_ref().map(ToString::to_string),
                },
                &event_data(published, events, (event, scope), revision),
            )
        })
        .collect()
}

pub fn snapshot_value(snapshot: &Snapshot) -> LayoutSnapshot {
    match serde_json::to_value(snapshot) {
        Ok(Value::Object(map)) => LayoutSnapshot(map),
        _ => LayoutSnapshot::default(),
    }
}

pub fn snapshot_from(value: LayoutSnapshot) -> Result<Snapshot, ServeError> {
    serde_json::from_value(Value::Object(value.0))
        .map_err(|error| invalid_params(format!("the layout view is not a layout model: {error}")))
}

struct StoredSession {
    state: SessionState,
    version: u32,
    whole: bool,
    path: PathBuf,
}

pub fn read_session_file(path: &Path) -> Result<Option<SessionState>, String> {
    Ok(read_stored(path)?.map(|stored| stored.state))
}

fn read_stored(path: &Path) -> Result<Option<StoredSession>, String> {
    let pending = paneflow_config::session_file::pending_session_path(path);
    if let Ok(Some(stored)) = read_one(&pending) {
        return Ok(Some(stored));
    }
    read_one(path)
}

fn read_one(path: &Path) -> Result<Option<StoredSession>, String> {
    use std::io::Read;
    let file = match paneflow_home::open_for_reading(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("io:{:?}", error.kind())),
    };
    let metadata = file
        .metadata()
        .map_err(|error| format!("io:{:?}", error.kind()))?;
    if !metadata.is_file() {
        return Err("non_regular".to_string());
    }
    let cap = paneflow_config::session_file::MAX_SESSION_FILE_BYTES;
    if metadata.len() > cap {
        return Err("oversize".to_string());
    }
    let mut bytes = Vec::new();
    file.take(cap + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("io:{:?}", error.kind()))?;
    let saved: Value = serde_json::from_slice(&bytes).map_err(|error| format!("parse:{error}"))?;
    let mut state = SessionState::deserialize(&saved).map_err(|error| format!("parse:{error}"))?;
    let whole = paneflow_config::schema::holds_every_part(&state, &saved);
    let version = state.version;
    if !paneflow_config::schema::migrate_session(&mut state) {
        return Err(format!("unsupported_version:{version}"));
    }
    paneflow_config::schema::settle_tab_names(&mut state, paneflow_agent_config::is_runtime_label);
    Ok(Some(StoredSession {
        state,
        version,
        whole,
        path: path.to_path_buf(),
    }))
}

type FileStamp = (u64, std::time::SystemTime);

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}

fn keep_copy(home_path: &Path, path: &Path, suffix: &str) -> std::io::Result<()> {
    let stamp = crate::state::now_ms();
    let kept = home_path.with_extension(format!("json.{suffix}-{stamp}"));
    let copied = std::fs::copy(path, &kept)
        .and_then(|_| std::fs::OpenOptions::new().write(true).open(&kept))
        .and_then(|file| file.sync_all());
    match copied {
        Ok(()) => {
            log::info!(
                "paneflow-serve: kept a copy of the replaced session file at {}",
                kept.display()
            );
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !path.exists() => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(&kept);
            Err(error)
        }
    }
}

fn model_from_file(path: &Path) -> (Model, Loaded, Option<Replaced>) {
    match read_stored(path) {
        Ok(Some(StoredSession {
            state: session,
            version,
            whole,
            path: read_from,
        })) => {
            let model = paneflow_layout::load(&session).model;
            let floor = model.next_id();
            model
                .ids()
                .claim(floor.saturating_add(LEASE_BLOCK).saturating_sub(1));
            let replaced = if !whole {
                Some(Replaced::Partial { path: read_from })
            } else if version != paneflow_config::schema::SESSION_SCHEMA_VERSION {
                Some(Replaced::Older {
                    version,
                    path: read_from,
                })
            } else {
                None
            };
            (model, Loaded::Read, replaced)
        }
        Ok(None) => (Model::new(), Loaded::Missing, None),
        Err(cause) => {
            log::warn!(
                "paneflow-serve: {} is unreadable ({cause}); the layout starts empty and the file is kept aside before the first write",
                path.display()
            );
            (
                Model::new(),
                Loaded::Unreadable(cause),
                Some(Replaced::Unreadable),
            )
        }
    }
}

fn shown_terminals(
    state: &paneflow_layout::State,
) -> impl Iterator<Item = (&paneflow_layout::Surface, &SessionId)> {
    state
        .surfaces()
        .filter_map(|surface| Some((surface, surface.session()?)))
}

fn launched_in(
    sandbox: &paneflow_host::host::InheritedSandbox,
    shown: &SurfaceDefinition,
) -> SurfaceDefinition {
    let mut definition = shown.clone();
    let env = definition.env.get_or_insert_default();
    env.insert(
        SANDBOX_REQUEST_ENV.to_string(),
        sandbox.profile.request_value().to_string(),
    );
    match sandbox.default_cwd() {
        Some(folder) => env.insert(SANDBOX_FOLDER_ENV.to_string(), folder),
        None => env.remove(SANDBOX_FOLDER_ENV),
    };
    definition
}

fn awaits_its_sandbox_folder(state: &paneflow_layout::State) -> bool {
    shown_terminals(state).any(|(surface, _)| {
        surface.definition.env.as_ref().is_some_and(|env| {
            env.contains_key(SANDBOX_REQUEST_ENV) && !env.contains_key(SANDBOX_FOLDER_ENV)
        })
    })
}

fn session_sessions(model: &Model) -> HashSet<SessionId> {
    let mut sessions = layout_sessions(model.state());
    sessions.extend(model.held_sessions());
    sessions
}

pub fn export_for_file(model: &Model) -> SessionState {
    let mut session = paneflow_layout::export(model);
    for ws in &mut session.workspaces {
        for tab in &mut ws.tabs {
            tab.dock = None;
        }
    }
    session
}

impl LayoutAuthority {
    pub fn open(home: &Path, host: crate::core::Core, epoch: String) -> Self {
        let starter = crate::launcher::HostStarter::shared(host.clone());
        Self::open_with(
            home,
            host,
            epoch,
            LaunchSupport::default(),
            starter,
            Arc::new(Surfaces::with(Vec::new())),
        )
    }

    pub fn open_with(
        home: &Path,
        host: crate::core::Core,
        epoch: String,
        support: LaunchSupport,
        starter: Arc<dyn SessionStarter>,
        surfaces: Arc<Surfaces>,
    ) -> Self {
        let path = paneflow_home::session_path_in(home);
        let (model, loaded, replaced) = model_from_file(&path);
        let live_sweep_due = !matches!(loaded, Loaded::Unreadable(_));
        let stamp = file_stamp(&path);
        let mut views = crate::workspace_views::ViewBook::starting_at(crate::state::now_ms());
        views.refresh(model.state(), &surfaces);
        let layouts = views.layouts().clone();
        Self {
            layouts,
            home: home.to_path_buf(),
            path,
            host,
            epoch,
            core: Mutex::new(Core {
                model,
                loaded,
                replaced,
                setting_aside: false,
                dirty_since: None,
                written_revision: None,
                clients: BTreeMap::new(),
                attached: BTreeMap::new(),
                unsaved: BTreeMap::new(),
                leases: HashMap::new(),
                reload_before_next: false,
                reread: false,
                live_sweep_due,
                file_stamp: stamp,
                writing: false,
                write_failure: None,
                logged_causes: HashSet::new(),
                host_work: VecDeque::new(),
                launching: HashMap::new(),
                unplaced: HashSet::new(),
                replacing: HashMap::new(),
                writes: 0,
                closed: false,
                views,
                surfaces: Arc::clone(&surfaces),
            }),
            wake: Condvar::new(),
            support,
            starter,
            surfaces,
            lease_calls: std::sync::atomic::AtomicU64::new(0),
            adopt_calls: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Core> {
        self.core.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn layouts(&self) -> &SharedLayouts {
        &self.layouts
    }

    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    pub fn revision(&self) -> u64 {
        self.lock().model.revision()
    }

    pub fn snapshot(&self) -> Snapshot {
        self.lock().model.snapshot()
    }

    pub fn exported(&self) -> SessionState {
        export_for_file(&self.lock().model)
    }

    pub fn has_attached_window(&self) -> bool {
        !self.lock().attached.is_empty()
    }

    pub fn view(&self, unless_revision: Option<u64>) -> View {
        let core = self.lock();
        let revision = core.model.revision();
        View {
            epoch: self.epoch.clone(),
            revision,
            attached: !core.attached.is_empty(),
            view: (unless_revision != Some(revision))
                .then(|| snapshot_value(&core.model.snapshot())),
        }
    }

    pub fn attach(&self, connection: ConnectionId, client: Option<String>) -> Attached {
        let mut core = self.lock();
        self.reload_if_rewritten(&mut core);
        core.reload_before_next = false;
        let name = client
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| format!("connection-{}", connection.0));
        core.clients.insert(connection, name.clone());
        core.attached.insert(connection, name);
        Attached {
            epoch: self.epoch.clone(),
            revision: core.model.revision(),
            view: snapshot_value(&core.model.snapshot()),
        }
    }

    pub fn disconnect(&self, connection: ConnectionId) {
        let mut core = self.lock();
        core.attached.remove(&connection);
        core.unsaved.remove(&connection);
        if let Some(name) = core.clients.remove(&connection)
            && !core.clients.values().any(|held| *held == name)
            && name.starts_with("connection-")
        {
            core.leases.remove(&name);
        }
    }

    pub fn hold_unsaved(
        &self,
        connection: ConnectionId,
        tabs: Vec<UnsavedTab>,
    ) -> Result<HeldUnsaved, ServeError> {
        if connection == ConnectionId::INTERNAL {
            return Err(refused(
                NO_CONNECTION,
                "layout.hold_unsaved holds tabs for the connection that reports them; this caller has none",
            ));
        }
        let mut held: BTreeMap<u64, Vec<String>> = BTreeMap::new();
        for tab in tabs.into_iter().filter(|tab| !tab.files.is_empty()) {
            held.entry(tab.tab_id).or_default().extend(tab.files);
        }
        let count = held.len();
        let mut core = self.lock();
        if held.is_empty() {
            core.unsaved.remove(&connection);
        } else {
            core.unsaved.insert(connection, held);
        }
        Ok(HeldUnsaved { held: count })
    }

    pub fn release_unsaved(&self, connection: ConnectionId) {
        self.lock().unsaved.remove(&connection);
    }

    fn client_key(core: &mut Core, connection: ConnectionId) -> String {
        core.clients
            .entry(connection)
            .or_insert_with(|| format!("connection-{}", connection.0))
            .clone()
    }

    pub fn lease(&self, connection: ConnectionId) -> Result<Lease, ServeError> {
        self.lease_calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if connection == ConnectionId::INTERNAL {
            return Err(invalid_params(
                "layout.lease_ids needs a connection; the worker allocates its own ids",
            ));
        }
        let mut core = self.lock();
        self.reload_if_rewritten_unattached(&mut core);
        let ids = core.model.ids();
        let start = ids.next_value();
        let end = start.saturating_add(LEASE_BLOCK);
        ids.claim(end.saturating_sub(1));
        let key = Self::client_key(&mut core, connection);
        core.leases
            .entry(key)
            .or_default()
            .push(IdBlock { start, end });
        Self::mark_dirty(&mut core);
        drop(core);
        self.flush();
        Ok(Lease { start, end })
    }

    fn mark_dirty(core: &mut Core) {
        if core.dirty_since.is_none() {
            core.dirty_since = Some(Instant::now());
        }
    }

    fn reload_if_needed(&self, core: &mut Core) {
        if !core.reload_before_next {
            return;
        }
        let (mut model, loaded, replaced) = model_from_file(&self.path);
        if drops_held_tab(core, &model) {
            log::debug!(
                "paneflow-serve: reading the layout an earlier window wrote waits for the unsaved files it would drop"
            );
            return;
        }
        core.reload_before_next = false;
        let floor = core.model.next_id();
        model.ids().claim(floor.saturating_sub(1));
        let revision = core.model.revision().max(model.revision()) + 1;
        model.set_revision(revision);
        core.live_sweep_due = !matches!(loaded, Loaded::Unreadable(_));
        core.replaced = replaced;
        core.loaded = loaded;
        core.model = model;
        core.reread = true;
        self.wake.notify_all();
        core.file_stamp = file_stamp(&self.path);
        log::info!("paneflow-serve: reloaded the layout an earlier window wrote");
    }

    fn reload_if_rewritten_unattached(&self, core: &mut Core) {
        if core.attached.is_empty() && !core.writing && file_stamp(&self.path) != core.file_stamp {
            core.reload_before_next = true;
        }
        self.reload_if_needed(core);
    }

    fn reload_if_rewritten(&self, core: &mut Core) {
        if core.writing {
            return;
        }
        let stamp = file_stamp(&self.path);
        if stamp == core.file_stamp {
            return;
        }
        let (model, loaded, replaced) = model_from_file(&self.path);
        if drops_held_tab(core, &model) {
            log::info!(
                "paneflow-serve: {} changed outside the worker; it is read again once no window holds unsaved files in a tab it drops",
                self.path.display()
            );
            return;
        }
        core.file_stamp = stamp;
        let floor = core.model.next_id();
        model.ids().claim(floor.saturating_sub(1));
        core.live_sweep_due = !matches!(loaded, Loaded::Unreadable(_));
        core.replaced = replaced;
        core.loaded = loaded;
        core.model = model;
        core.reread = true;
        self.wake.notify_all();
        core.dirty_since = None;
        log::info!(
            "paneflow-serve: {} changed outside the worker; the layout was read from it again",
            self.path.display()
        );
    }

    pub fn terminal_address(&self, session: &str) -> Option<(u64, u64)> {
        crate::agent_asks::surface_of_session(self.lock().model.state(), session)
            .map(|(surface, workspace)| (workspace, surface))
    }

    pub fn surface_session(&self, workspace: u64, surface: SurfaceId) -> Option<SessionId> {
        let core = self.lock();
        let state = core.model.state();
        if workspace_of(state, surface)?.get() != workspace {
            return None;
        }
        state.surface(surface)?.definition.session.clone()
    }

    pub fn current_state(&self) -> paneflow_layout::State {
        let mut core = self.lock();
        self.reload_if_rewritten_unattached(&mut core);
        core.model.state().clone()
    }

    pub fn reserve_id(&self) -> u64 {
        self.lock().model.reserve()
    }

    fn is_attached(&self, connection: ConnectionId) -> bool {
        self.lock().attached.contains_key(&connection)
    }

    pub fn apply<'a>(
        &self,
        requester: impl Into<Requester<'a>>,
        op: Value,
        ids_from: Option<u64>,
        now_ms: u64,
        log_events: LogEvents<'_>,
    ) -> Result<ApplyOutcome, ServeError> {
        let requester = requester.into();
        let connection = requester.connection;
        let kind = op_kind(&op);
        let op: Op = serde_json::from_value(op)
            .map_err(|error| invalid_params(format!("the op is not a layout op: {error}")))?;
        if matches!(op, Op::UndoClose { .. }) {
            self.forget_ended_holds();
        }
        let launches_here = connection == ConnectionId::INTERNAL || !self.is_attached(connection);
        let ended = self.ended_before([kind.as_str()]);
        let published = Published {
            surfaces: &self.surfaces,
            ended: &ended,
        };
        let mut ahead = LaunchesAhead::default();
        let committed = loop {
            let mut core = self.lock();
            let tried = self.try_op(
                &mut core,
                Attempt {
                    connection,
                    kind: &kind,
                    op: &op,
                    ids_from,
                    now_ms,
                    launches_here,
                },
            );
            let (trial, applied, spawns) = match tried {
                Ok(tried) => tried,
                Err(error) => break Err(error),
            };
            if let Err(error) = keeps_unsaved(&core, connection, core.model.state(), trial.state())
            {
                break Err(error);
            }
            if let Err(error) = keeps_in_the_sandbox(
                &self.surfaces,
                requester.authority,
                core.model.state(),
                trial.state(),
            ) {
                break Err(error);
            }
            let launches = launches_of(trial.state(), &spawns);
            let unattempted = ahead.unattempted(&launches);
            if !unattempted.is_empty() {
                drop(core);
                match self.start_ahead(trial.state(), unattempted, &mut ahead) {
                    Ok(()) => continue,
                    Err(error) => break Err(error),
                }
            }
            core.model = trial;
            for effect in &applied.effects {
                Self::queue_effect(&mut core, effect);
            }
            let mut events = published_events(
                &published,
                &applied.events,
                &applied.scopes,
                applied.revision,
            );
            let bound = Self::bind_ahead(&mut core, &published, &launches, &mut ahead, now_ms);
            events.extend(bound.events);
            Self::mark_dirty(&mut core);
            events.extend(Self::settle_views(&mut core));
            log_events(&events);
            break Ok(ApplyOutcome {
                applied: AppliedOp {
                    revision: core.model.revision(),
                    events,
                    revisions: None,
                    ids: None,
                    results: vec![op_result(&applied.outcome)],
                },
                created: bound.created,
                launch_error: bound.launch_error,
            });
        };
        if committed.is_err() {
            Self::discard_ahead(&mut self.lock(), &mut ahead);
        }
        self.record_sandboxes();
        self.follow_moved_terminals();
        self.wake.notify_all();
        committed
    }

    fn try_op(
        &self,
        core: &mut Core,
        attempt: Attempt<'_>,
    ) -> Result<(Model, paneflow_layout::Applied, Vec<SurfaceId>), ServeError> {
        let Attempt {
            connection,
            kind,
            op,
            ids_from,
            now_ms,
            launches_here,
        } = attempt;
        self.reload_if_rewritten_unattached(core);
        let key = Self::client_key(core, connection);
        let blocks = core.leases.get(&key).cloned().unwrap_or_default();
        let mut trial = core.model.clone();
        for id in op.new_ids() {
            let leased = blocks.iter().any(|block| block.contains(id));
            if connection != ConnectionId::INTERNAL && !leased {
                return Err(op_refused(
                    kind,
                    OpError::Invalid,
                    Some(format!("id {id} is outside the ids leased to {key}")),
                ));
            }
            if connection != ConnectionId::INTERNAL && !trial.reserve_exact(id) {
                return Err(op_refused(
                    kind,
                    OpError::Invalid,
                    Some(format!("id {id} is already in use")),
                ));
            }
        }
        let ids = match ids_from {
            Some(at) if connection != ConnectionId::INTERNAL => {
                let mirror = IdSource::leased(&blocks, at);
                if mirror.is_overdrawn() {
                    return Err(op_refused(
                        kind,
                        OpError::Invalid,
                        Some(format!("ids_from {at} is past the ids leased to {key}")),
                    ));
                }
                mirror
            }
            _ => trial.ids(),
        };
        let applied = trial
            .apply_with_ids(op.clone(), now_ms, &ids)
            .map_err(|error| {
                op_refused(kind, error, refusal_cause(core.model.state(), op, error))
            })?;
        if let Some(cause) = unknown_type(&self.surfaces, trial.state(), op) {
            return Err(op_refused(kind, OpError::Invalid, Some(cause)));
        }
        if ids.is_overdrawn() {
            return Err(op_refused(
                kind,
                OpError::Invalid,
                Some(format!(
                    "the op needs more ids than the lease of {key} holds"
                )),
            ));
        }
        let spawns = if launches_here {
            spawned_surfaces(&applied.effects)
        } else {
            Vec::new()
        };
        Ok((trial, applied, spawns))
    }

    fn start_ahead(
        &self,
        state: &paneflow_layout::State,
        launches: Vec<Launch>,
        ahead: &mut LaunchesAhead,
    ) -> Result<(), ServeError> {
        let link = match &mut ahead.link {
            Some(link) => link,
            unopened => unopened.insert(
                self.starter
                    .connect()
                    .map_err(|error| launch_refused(&error))?,
            ),
        };
        for Launch {
            surface,
            named,
            inputs,
        } in launches
        {
            let binds = named.is_none();
            let session = named.unwrap_or_default();
            self.lock().unplaced.insert(session.clone());
            match self.create_session(link.as_mut(), state, surface, session.clone(), inputs) {
                Ok((_, created)) => ahead.started.push(AheadSession {
                    surface,
                    workspace: workspace_of(state, surface),
                    session,
                    created,
                    binds,
                }),
                Err(error) => {
                    let mut core = self.lock();
                    core.settle_launch(&session);
                    if binds {
                        core.host_work.push_back(HostWork::Stop(session));
                    }
                    ahead.failed.push((surface, error));
                }
            }
        }
        Ok(())
    }

    fn bind_ahead(
        core: &mut Core,
        published: &Published<'_>,
        launches: &[Launch],
        ahead: &mut LaunchesAhead,
        now_ms: u64,
    ) -> BoundAhead {
        let mut bound = BoundAhead::default();
        let mut failed = Vec::new();
        for Launch { surface, .. } in launches {
            let Some(started) = ahead.take_started(*surface) else {
                failed.extend(ahead.take_failure(*surface));
                continue;
            };
            core.settle_launch(&started.session);
            let workspace = workspace_of(core.model.state(), *surface);
            if let Some(workspace) = workspace.filter(|_| workspace != started.workspace) {
                let moved = Effect::Rehome {
                    session: started.session.clone(),
                    workspace,
                };
                Self::queue_effect(core, &moved);
            }
            if !started.binds {
                continue;
            }
            let bind = Op::BindSession {
                surface: *surface,
                session: started.session.clone(),
            };
            match core.model.apply(bind.clone(), now_ms) {
                Ok(applied) => {
                    for effect in &applied.effects {
                        Self::queue_effect(core, effect);
                    }
                    bound.events.extend(published_events(
                        published,
                        &applied.events,
                        &applied.scopes,
                        applied.revision,
                    ));
                    bound
                        .created
                        .extend(started.created.map(|created| (*surface, created)));
                }
                Err(error) => {
                    let cause = refusal_cause(core.model.state(), &bind, error);
                    core.host_work.push_back(HostWork::Stop(started.session));
                    failed.push((*surface, op_refused("bind_session", error, cause)));
                }
            }
        }
        Self::discard_ahead(core, ahead);
        bound.launch_error = not_started(failed);
        bound
    }

    fn discard_ahead(core: &mut Core, ahead: &mut LaunchesAhead) {
        for unused in ahead.started.drain(..) {
            core.settle_launch(&unused.session);
            if unused.binds {
                core.host_work.push_back(HostWork::Stop(unused.session));
            }
        }
    }

    fn replace_in(
        &self,
        surface: SurfaceId,
        session: &SessionId,
    ) -> Result<Replacing<'_>, HostError> {
        let mut core = self.lock();
        if let Some(starting) = core.replacing.get(&surface) {
            return Err(HostError::LaunchPending(starting.clone()));
        }
        core.replacing.insert(surface, session.clone());
        Ok(Replacing {
            authority: self,
            surface,
        })
    }

    pub fn start_in_surface(
        &self,
        surface: SurfaceId,
        session: &SessionId,
        start: &mut dyn FnMut() -> Result<SessionSummary, HostError>,
        log_events: LogEvents<'_>,
    ) -> Result<SessionSummary, HostError> {
        let _replacing = self.replace_in(surface, session)?;
        let (replaced, workspace) = {
            let mut core = self.lock();
            self.reload_if_rewritten_unattached(&mut core);
            let state = core.model.state();
            let shown = session_in(state, surface)?;
            if shown.as_ref() != Some(session) && layout_sessions(state).contains(session) {
                return Err(HostError::InvalidRequest(format!(
                    "session {session} is shown by another surface than {}",
                    surface.get()
                )));
            }
            (
                shown.filter(|bound| bound != session),
                workspace_of(state, surface),
            )
        };
        if let Some(bound) = &replaced
            && self
                .host
                .host()
                .inspect(bound)
                .is_ok_and(|known| known.owned && known.owns_process())
        {
            return Err(HostError::SurfaceTaken {
                surface: surface.get(),
                session: bound.clone(),
            });
        }
        let launch_of = || {
            let known = self.host.host().inspect(session).ok()?;
            Some(known.manifest.generation)
        };
        let before = launch_of();
        self.lock().unplaced.insert(session.clone());
        let started = start();
        let attempted = started.is_ok() || launch_of().is_some_and(|now| Some(now) != before);
        let placed = if attempted {
            self.show_started((surface, workspace), session, replaced, log_events)
        } else {
            self.lock().settle_launch(session);
            Ok(())
        };
        self.record_sandboxes();
        self.follow_moved_terminals();
        self.wake.notify_all();
        placed.and(started)
    }

    fn show_started(
        &self,
        (surface, workspace): (SurfaceId, Option<paneflow_layout::WorkspaceId>),
        session: &SessionId,
        replaced: Option<SessionId>,
        log_events: LogEvents<'_>,
    ) -> Result<(), HostError> {
        let mut core = self.lock();
        self.reload_if_rewritten_unattached(&mut core);
        core.settle_launch(session);
        let shown = match session_in(core.model.state(), surface) {
            Ok(Some(bound)) if bound == *session => return Ok(()),
            Ok(Some(bound)) if replaced.as_ref() != Some(&bound) => Err(HostError::SurfaceTaken {
                surface: surface.get(),
                session: bound,
            }),
            Ok(_) => Ok(()),
            Err(gone) => Err(gone),
        };
        if let Err(refused) = shown {
            if !core.sessions_to_keep().contains(session) {
                core.host_work.push_back(HostWork::Stop(session.clone()));
            }
            return Err(refused);
        }
        let mut trial = core.model.clone();
        let mut events = Vec::new();
        let published = Published {
            surfaces: &self.surfaces,
            ended: &HashSet::new(),
        };
        for op in [
            Op::UnbindSession { surface },
            Op::BindSession {
                surface,
                session: session.clone(),
            },
        ] {
            match trial.apply(op, crate::state::now_ms()) {
                Ok(applied) => events.extend(published_events(
                    &published,
                    &applied.events,
                    &applied.scopes,
                    applied.revision,
                )),
                Err(error) => {
                    log::warn!(
                        "paneflow-serve: surface {} cannot show session {session}: {error}",
                        surface.get()
                    );
                    core.host_work.push_back(HostWork::Stop(session.clone()));
                    return Err(HostError::SurfaceGone(surface.get()));
                }
            }
        }
        core.model = trial;
        let now_in = workspace_of(core.model.state(), surface);
        if let Some(workspace) = now_in.filter(|_| now_in != workspace) {
            let moved = Effect::Rehome {
                session: session.clone(),
                workspace,
            };
            Self::queue_effect(&mut core, &moved);
        }
        Self::mark_dirty(&mut core);
        events.extend(Self::settle_views(&mut core));
        log_events(&events);
        Ok(())
    }

    fn create_session(
        &self,
        link: &mut dyn SessionLink,
        state: &paneflow_layout::State,
        surface: SurfaceId,
        session: SessionId,
        inputs: LaunchInputs,
    ) -> Result<(Vec<String>, Option<CreatedSession>), ServeError> {
        let prepared = crate::launcher::prepare(
            &self.home,
            &self.support,
            state,
            surface,
            session.clone(),
            inputs,
        )
        .ok_or_else(|| {
            op_refused(
                "launch",
                OpError::NotFound,
                Some(format!("surface {} is not a terminal", surface.get())),
            )
        })?;
        self.lock()
            .launching
            .insert(session.clone(), Instant::now());
        let created = link
            .exists(&session)
            .and_then(|known| {
                if known {
                    Ok(None)
                } else {
                    link.create(&prepared.request)
                }
            })
            .map_err(|error| launch_refused(&error));
        match created {
            Ok(created) => Ok((prepared.notices, created)),
            Err(error) => {
                self.lock().launching.remove(&session);
                Err(error)
            }
        }
    }

    pub fn launch(
        &self,
        connection: ConnectionId,
        params: LaunchParams,
    ) -> Result<Launched, ServeError> {
        if connection == ConnectionId::INTERNAL || !self.is_attached(connection) {
            return Err(refused(
                NOT_ATTACHED,
                "layout.launch needs a connection attached with layout.attach",
            ));
        }
        let session: SessionId = params
            .session
            .parse()
            .map_err(|_| invalid_params("session is not a session id"))?;
        let surface = SurfaceId(params.surface_id);
        let state = self.lock().model.state().clone();
        let startable = state.surface(surface).is_some_and(|known| {
            known.is_terminal()
                && known
                    .definition
                    .session
                    .as_ref()
                    .is_none_or(|bound| *bound == session)
        });
        if !startable {
            let cause = match state.surface(surface).and_then(|known| known.session()) {
                Some(bound) => format!(
                    "surface {} already shows session {bound}",
                    params.surface_id
                ),
                None => format!(
                    "surface {} is not a terminal of the layout",
                    params.surface_id
                ),
            };
            return Err(op_refused("launch", OpError::NotFound, Some(cause)));
        }
        let inputs = LaunchInputs {
            cwd: params.cwd.map(PathBuf::from),
            confine_to: params.confine_to.map(PathBuf::from),
            fallback: params.fallback.map(PathBuf::from),
            env: params.env.map(|env| env.into_iter().collect()),
            size: params
                .cols
                .zip(params.rows)
                .map(|(cols, rows)| (usize::from(cols), usize::from(rows))),
            appearance: decode_param(params.appearance, "appearance")?,
            cell: decode_param(params.cell, "cell")?,
        };
        let mut link = self
            .starter
            .connect()
            .map_err(|error| launch_refused(&error))?;
        let (notices, _) = self.create_session(link.as_mut(), &state, surface, session, inputs)?;
        Ok(Launched {
            revision: self.revision(),
            events: Vec::new(),
            notices,
        })
    }

    pub fn sweep(
        &self,
        connection: ConnectionId,
        window: bool,
        params: SweepParams,
    ) -> Result<Swept, ServeError> {
        if !window && (connection == ConnectionId::INTERNAL || !self.is_attached(connection)) {
            return Err(refused(
                NOT_ATTACHED,
                "layout.sweep belongs to the Paneflow window or a connection attached with layout.attach",
            ));
        }
        let hello = paneflow_host::protocol::ClientHello::control(HOST_CLIENT);
        let mut client = self.host.connect(&hello).map_err(|error| {
            refused(
                HOST_UNREACHABLE,
                format!("the terminal host is unreachable: {error}"),
            )
        })?;
        let rows = client.list(None).map_err(|error| {
            refused(
                HOST_UNREACHABLE,
                format!("the terminal host did not list its sessions: {error}"),
            )
        })?;
        let listed: Vec<ListedRecord> = rows
            .into_iter()
            .map(|row| ListedRecord {
                session: row.session,
                generation: row.generation,
                owned: row.owned,
                live: row.live,
                lifecycle: row.lifecycle,
            })
            .collect();
        let (held, sweep_live) = {
            let mut core = self.lock();
            if self.keeps_parts_aside(&core) {
                self.warn_of_parts_aside(&mut core);
                return Ok(Swept::default());
            }
            let held = core.sessions_to_keep();
            let sweep_live =
                params.live && core.live_sweep_due && !matches!(core.loaded, Loaded::Unreadable(_));
            if sweep_live {
                core.live_sweep_due = false;
            }
            (held, sweep_live)
        };
        let mut held = held;
        held.extend(
            params
                .keep
                .iter()
                .filter_map(|raw| raw.parse::<SessionId>().ok()),
        );
        let sweep = orphan_sweep(&listed, &held, &HashSet::new(), sweep_live);
        let mut swept = Swept::default();
        for session in sweep.forget {
            match client.remove(&session) {
                Ok(()) => {
                    log::info!(
                        "paneflow-serve: ended session {session} had no surface left; record removed"
                    );
                    swept.forgotten.push(session.to_string());
                }
                Err(error) => {
                    log::debug!("paneflow-serve: ended session {session} record kept: {error}")
                }
            }
        }
        if !sweep.stop.is_empty() {
            log::info!(
                "paneflow-serve: stopping {} live session(s) no surface holds after the restore",
                sweep.stop.len()
            );
        }
        let orphans: Vec<_> = sweep
            .stop
            .into_iter()
            .map(|orphan| (orphan.session, Some(orphan.generation)))
            .collect();
        swept.stopped = self.stop_and_remove_all(&orphans);
        Ok(swept)
    }

    fn files_aside(&self) -> std::io::Result<Vec<PathBuf>> {
        let prefixes = [PARTIAL_SUFFIX, UNREADABLE_SUFFIX].map(|suffix| {
            let aside = self.path.with_extension(format!("json.{suffix}-"));
            aside
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        });
        let mut files = Vec::new();
        for entry in std::fs::read_dir(&self.home)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if prefixes.iter().any(|prefix| name.starts_with(prefix)) {
                files.push(entry.path());
            }
        }
        files.sort();
        Ok(files)
    }

    fn keeps_parts_aside(&self, core: &Core) -> bool {
        core.setting_aside
            || core.replaced.as_ref().is_some_and(Replaced::lost_parts)
            || self.files_aside().map_or(true, |files| !files.is_empty())
    }

    fn parts_aside(&self, core: &Core) -> Vec<SetAside> {
        let mut paths = self.files_aside().unwrap_or_default();
        match &core.replaced {
            Some(Replaced::Unreadable) => paths.push(self.path.clone()),
            Some(Replaced::Partial { path }) => paths.push(path.clone()),
            Some(Replaced::Older { .. }) | None => {}
        }
        let shown = layout_sessions(core.model.state());
        paths
            .into_iter()
            .map(|path| {
                let mut sessions = named_sessions(&path);
                sessions.retain(|session| !shown.contains(session));
                SetAside { path, sessions }
            })
            .collect()
    }

    fn warn_of_parts_aside(&self, core: &mut Core) {
        for part in self.parts_aside(core) {
            let sessions: Vec<_> = part.sessions.iter().map(ToString::to_string).collect();
            let notice = format!(
                "part of the layout could not be read and is kept at {}; no terminal is cleaned up until that file is moved away; terminals it names: {}",
                part.path.display(),
                if sessions.is_empty() {
                    "none found".to_string()
                } else {
                    sessions.join(", ")
                }
            );
            if core.logged_causes.insert(notice.clone()) {
                log::warn!("paneflow-serve: {notice}");
            }
        }
    }

    fn stop_and_remove_all(
        &self,
        sessions: &[(SessionId, Option<SessionGeneration>)],
    ) -> Vec<String> {
        let outcomes = self.host.host().stop_and_remove_all(sessions);
        let mut stopped = Vec::new();
        for ((session, _), outcome) in sessions.iter().zip(outcomes) {
            match outcome {
                Ok(removed) => {
                    if let RemovedAfterStop::RecordKept(error) = removed {
                        log::debug!(
                            "paneflow-serve: session {session} stopped, its record stays: {error}"
                        );
                    }
                    stopped.push(session.to_string());
                }
                Err(
                    HostError::SessionNotFound(_)
                    | HostError::SessionNotLive(_)
                    | HostError::GenerationMismatch { .. },
                ) => {}
                Err(error) => {
                    log::warn!("paneflow-serve: cannot stop session {session}: {error}")
                }
            }
        }
        stopped
    }

    fn queue_effect(core: &mut Core, effect: &Effect) {
        match effect {
            Effect::Stop { session } => core.host_work.push_back(HostWork::Stop(session.clone())),
            Effect::Rehome { session, workspace } => {
                if let Some(durable) = core
                    .model
                    .state()
                    .workspace(*workspace)
                    .and_then(|ws| ws.extras.durable_id.clone())
                {
                    core.host_work.push_back(HostWork::Rehome {
                        session: session.clone(),
                        workspace: durable,
                    });
                }
            }
            Effect::Spawn { .. } | Effect::Reattach { .. } | Effect::Hold { .. } => {}
        }
    }

    pub fn adopt(
        &self,
        connection: ConnectionId,
        view: LayoutSnapshot,
        acknowledged: u64,
    ) -> Result<(Adopted, Vec<PublishedEvent>), ServeError> {
        self.adopt_calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut snapshot = snapshot_from(view)?;
        let ended = self.ended_sessions();
        let mut core = self.lock();
        if connection != ConnectionId::INTERNAL && !core.attached.contains_key(&connection) {
            return Err(refused(
                NOT_ATTACHED,
                "layout.adopt needs a connection attached with layout.attach",
            ));
        }
        self.reload_if_rewritten(&mut core);
        if core.model.revision() > acknowledged {
            return Ok((
                Adopted {
                    accepted: false,
                    revision: core.model.revision(),
                    view: Some(snapshot_value(&core.model.snapshot())),
                },
                Vec::new(),
            ));
        }
        keeps_unsaved(&core, connection, core.model.state(), &snapshot.state)?;
        core.reload_before_next = false;
        let before = core.model.state().clone();
        snapshot.state.keep_detached_of(&before);
        let previous = session_sessions(&core.model);
        let revision = (core.model.revision() + 1).max(snapshot.revision);
        let events = core.model.restore(Snapshot {
            revision,
            ..snapshot
        });
        core.live_sweep_due = true;
        let kept = session_sessions(&core.model);
        let mut gone: Vec<SessionId> = previous.difference(&kept).cloned().collect();
        gone.sort_by_key(ToString::to_string);
        for session in gone {
            core.host_work.push_back(HostWork::Stop(session));
        }
        let scopes: Vec<EventScope> = events
            .iter()
            .map(|event| event.scope(&before, core.model.state()))
            .collect();
        let mut published = published_events(
            &Published {
                surfaces: &self.surfaces,
                ended: &ended,
            },
            &events,
            &scopes,
            revision,
        );
        Self::mark_dirty(&mut core);
        published.extend(Self::settle_views(&mut core));
        drop(core);
        self.wake.notify_all();
        Ok((
            Adopted {
                accepted: true,
                revision,
                view: None,
            },
            published,
        ))
    }

    fn settle_views(core: &mut Core) -> Vec<PublishedEvent> {
        let Core {
            views,
            model,
            surfaces,
            ..
        } = core;
        views.refresh(model.state(), surfaces).events()
    }

    pub fn refresh_views(&self, log_events: LogEvents<'_>) {
        let mut core = self.lock();
        let events = Self::settle_views(&mut core);
        log_events(&events);
    }

    pub fn surface_ids(&self, surface: SurfaceId) -> Option<EventIds> {
        surface_ids(self.lock().model.state(), surface)
    }

    pub fn surfaces_without_a_process(&self) -> Vec<WantedSurface> {
        let core = self.lock();
        let state = core.model.state();
        state
            .surfaces()
            .filter(|surface| !self.surfaces.is_process(surface.type_name()))
            .filter_map(|surface| {
                Some(WantedSurface {
                    surface: surface.id.get(),
                    definition: surface.definition.clone(),
                    ids: surface_ids(state, surface.id)?,
                })
            })
            .collect()
    }

    fn ended_before<'a>(&self, ops: impl IntoIterator<Item = &'a str>) -> HashSet<SessionId> {
        if !ops.into_iter().any(|op| OPS_THAT_CLOSE.contains(&op)) {
            return HashSet::new();
        }
        self.ended_sessions()
    }

    fn ended_sessions(&self) -> HashSet<SessionId> {
        let shown: Vec<SessionId> = {
            let core = self.lock();
            shown_terminals(core.model.state())
                .map(|(_, session)| session.clone())
                .filter(|session| !core.launching.contains_key(session))
                .collect()
        };
        shown
            .into_iter()
            .filter(|session| {
                self.host
                    .host()
                    .inspect(session)
                    .is_ok_and(|known| !known.live)
            })
            .collect()
    }

    pub fn workspace_view(
        &self,
        workspace_id: u64,
    ) -> (
        Option<paneflow_api::methods::workspace::WorkspaceView>,
        Vec<PublishedEvent>,
    ) {
        let mut core = self.lock();
        self.reload_if_rewritten_unattached(&mut core);
        let events = Self::settle_views(&mut core);
        let id = paneflow_layout::WorkspaceId(workspace_id);
        let view = core.model.state().workspace(id).and_then(|workspace| {
            let revision = core.views.revision(id)?;
            Some(core.views.view(workspace, revision, &self.surfaces))
        });
        (view, events)
    }

    pub fn workspace_terminals(&self, workspace: u64) -> Option<Vec<(u64, SessionId)>> {
        let core = self.lock();
        let held = core
            .model
            .state()
            .workspace(paneflow_layout::WorkspaceId(workspace))?;
        let mut terminals: Vec<(u64, SessionId)> = held
            .surfaces()
            .filter_map(|surface| Some((surface.id.get(), surface.session()?.clone())))
            .collect();
        terminals.sort_by_key(|(surface, _)| *surface);
        Some(terminals)
    }

    pub fn detached_sessions(&self) -> HashSet<SessionId> {
        self.lock()
            .model
            .state()
            .workspaces
            .iter()
            .flat_map(|workspace| &workspace.detached)
            .filter_map(|surface| surface.session().cloned())
            .collect()
    }

    pub fn follow_moved_terminals(&self) {
        self.host.host().terminals_moved();
    }

    pub fn owners_changed(
        &self,
        changes: Vec<(SessionId, Option<String>)>,
        log_events: LogEvents<'_>,
    ) {
        let mut core = self.lock();
        for (session, owner) in changes {
            core.views.set_owner(&session, owner);
        }
        let events = Self::settle_views(&mut core);
        log_events(&events);
    }

    pub fn view_revision(&self, workspace: paneflow_layout::WorkspaceId) -> u64 {
        self.lock().views.revision(workspace).unwrap_or_default()
    }

    pub fn is_detached(&self, surface: u64) -> bool {
        self.lock().model.state().is_detached(SurfaceId(surface))
    }

    pub fn owner_of(&self, session: &SessionId) -> Option<String> {
        self.lock().views.owner_of(session)
    }

    pub fn session_places(&self) -> SessionPlaces {
        let core = self.lock();
        SessionPlaces {
            shown: crate::workspace_views::session_bindings(core.model.state()),
            awaited: core.unplaced.iter().map(ToString::to_string).collect(),
        }
    }

    pub fn session_bindings(&self) -> HashMap<String, (u64, u64)> {
        let core = self.lock();
        crate::workspace_views::session_bindings(core.model.state())
    }

    pub fn listed(
        &self,
    ) -> (
        paneflow_layout::State,
        HashMap<u64, u64>,
        Vec<PublishedEvent>,
    ) {
        let mut core = self.lock();
        self.reload_if_rewritten_unattached(&mut core);
        let events = Self::settle_views(&mut core);
        let state = core.model.state().clone();
        let revisions = state
            .workspaces
            .iter()
            .filter_map(|workspace| {
                core.views
                    .revision(workspace.id)
                    .map(|revision| (workspace.id.get(), revision))
            })
            .collect();
        (state, revisions, events)
    }

    fn forget_ended_holds(&self) {
        let held = self.lock().model.held_sessions();
        if held.is_empty() {
            return;
        }
        let hello = paneflow_host::protocol::ClientHello::control(HOST_CLIENT);
        let rows = match self
            .host
            .connect(&hello)
            .and_then(|mut client| client.list(None))
        {
            Ok(rows) => rows,
            Err(error) => {
                log::debug!("paneflow-serve: cannot read which held programs still run: {error}");
                return;
            }
        };
        let live: HashSet<SessionId> = rows
            .into_iter()
            .filter(|row| row.live)
            .map(|row| row.session)
            .collect();
        let ended: HashSet<SessionId> = held
            .into_iter()
            .filter(|session| !live.contains(session))
            .collect();
        if ended.is_empty() {
            return;
        }
        let mut core = self.lock();
        core.model.forget_sessions(&ended);
        Self::mark_dirty(&mut core);
    }

    pub fn apply_batch<'a>(
        &self,
        requester: impl Into<Requester<'a>>,
        ops: Vec<Value>,
        now_ms: u64,
        log_events: LogEvents<'_>,
    ) -> Result<BatchOutcome, ServeError> {
        if ops.is_empty() {
            return Err(invalid_params("ops must hold at least one layout op"));
        }
        if ops.iter().any(|op| op_kind(op) == "undo_close") {
            self.forget_ended_holds();
        }
        let mut ahead = LaunchesAhead::default();
        let committed = self.commit_batch(requester.into(), ops, now_ms, &mut ahead, log_events);
        if committed.is_err() {
            Self::discard_ahead(&mut self.lock(), &mut ahead);
        }
        self.record_sandboxes();
        self.follow_moved_terminals();
        self.wake.notify_all();
        committed
    }

    fn commit_batch(
        &self,
        requester: Requester<'_>,
        ops: Vec<Value>,
        now_ms: u64,
        ahead: &mut LaunchesAhead,
        log_events: LogEvents<'_>,
    ) -> Result<BatchOutcome, ServeError> {
        let kinds: Vec<String> = ops.iter().map(op_kind).collect();
        let ended = self.ended_before(kinds.iter().map(String::as_str));
        let published = Published {
            surfaces: &self.surfaces,
            ended: &ended,
        };
        let mut core = self.lock();
        self.reload_if_rewritten_unattached(&mut core);
        let source = core.model.ids();
        let (ops, assigned) = resolve_batch(ops, || source.allocate())?;
        let trial = loop {
            let trial = try_batch(&core, requester, &ops, &assigned, now_ms)?;
            let unattempted = ahead.unattempted(&trial.launches);
            if unattempted.is_empty() {
                break trial;
            }
            drop(core);
            self.start_ahead(trial.model.state(), unattempted, ahead)?;
            core = self.lock();
            self.reload_if_rewritten_unattached(&mut core);
        };
        core.model = trial.model;
        let mut events = Vec::new();
        for applied in &trial.applied {
            for effect in &applied.effects {
                Self::queue_effect(&mut core, effect);
            }
            events.extend(published_events(
                &published,
                &applied.events,
                &applied.scopes,
                applied.revision,
            ));
        }
        let bound = Self::bind_ahead(&mut core, &published, &trial.launches, ahead, now_ms);
        events.extend(bound.events);
        Self::mark_dirty(&mut core);
        events.extend(Self::settle_views(&mut core));
        log_events(&events);
        let to_type = bound
            .created
            .into_iter()
            .filter_map(|(surface, created)| {
                let known = core.model.state().surface(surface)?;
                Some((created, Typed::from_definition(&known.definition)?))
            })
            .collect();
        let touched: BTreeSet<u64> = events
            .iter()
            .filter_map(|event| event.ids.workspace_id)
            .collect();
        let revisions = touched
            .into_iter()
            .filter_map(|workspace| {
                core.views
                    .revision(paneflow_layout::WorkspaceId(workspace))
                    .map(|revision| (workspace.to_string(), revision))
            })
            .collect();
        let ids: BTreeMap<String, u64> = assigned
            .into_iter()
            .map(|(placeholder, id)| (placeholder.to_string(), id))
            .collect();
        let mut launch_error = bound.launch_error;
        if let Some(Value::Object(data)) =
            launch_error.as_mut().and_then(|error| error.data.as_mut())
        {
            data.insert("ids".to_string(), json!(ids));
        }
        Ok(BatchOutcome {
            revisions,
            ids,
            results: trial
                .applied
                .iter()
                .map(|applied| op_result(&applied.outcome))
                .collect(),
            events,
            to_type,
            launch_error,
        })
    }

    pub fn status(&self) -> Value {
        let core = self.lock();
        let set_aside: Vec<Value> = self
            .parts_aside(&core)
            .iter()
            .map(|part| {
                let sessions: Vec<_> = part.sessions.iter().map(ToString::to_string).collect();
                json!({"path": part.path.display().to_string(), "sessions": sessions})
            })
            .collect();
        json!({
            "set_aside": set_aside,
            "revision": core.model.revision(),
            "epoch": self.epoch,
            "attached": core.attached.values().collect::<Vec<_>>(),
            "lease_calls": self.lease_calls.load(std::sync::atomic::Ordering::Relaxed),
            "adopt_calls": self.adopt_calls.load(std::sync::atomic::Ordering::Relaxed),
            "loaded": match &core.loaded {
                Loaded::Missing => "missing".to_string(),
                Loaded::Read => "read".to_string(),
                Loaded::Unreadable(cause) => format!("unreadable: {cause}"),
            },
            "pending_write": core.dirty_since.is_some(),
            "written_revision": core.written_revision,
            "writes": core.writes,
            "write_error": core.write_failure,
        })
    }

    fn record_sandboxes(&self) {
        let shown: Vec<SessionId> = shown_terminals(self.lock().model.state())
            .map(|(_, session)| session.clone())
            .collect();
        let launched = self.host.host().sandboxes_of(&shown);
        if launched.is_empty() {
            return;
        }
        let mut core = self.lock();
        let outdated: Vec<Op> = shown_terminals(core.model.state())
            .filter_map(|(surface, session)| {
                let sandbox = launched.get(session)?;
                let definition = launched_in(sandbox, &surface.definition);
                (definition.env != surface.definition.env).then(|| Op::UpdateSurface {
                    surface: surface.id,
                    definition: Box::new(definition),
                })
            })
            .collect();
        for op in outdated {
            match core.model.apply(op, crate::state::now_ms()) {
                Ok(_) => Self::mark_dirty(&mut core),
                Err(error) => {
                    log::warn!("paneflow-serve: a pane's sandbox is not in the layout: {error}")
                }
            }
        }
    }

    fn take_write(&self, core: &mut Core) -> Option<(SessionState, u64, Option<Replaced>)> {
        core.dirty_since?;
        core.dirty_since = None;
        core.writing = true;
        let replaced = core.replaced.take();
        core.setting_aside = replaced.as_ref().is_some_and(Replaced::lost_parts);
        Some((
            export_for_file(&core.model),
            core.model.revision(),
            replaced,
        ))
    }

    fn set_aside(&self) -> std::io::Result<()> {
        let stamp = crate::state::now_ms();
        let aside = self
            .path
            .with_extension(format!("json.{UNREADABLE_SUFFIX}-{stamp}"));
        match std::fs::rename(&self.path, &aside) {
            Ok(()) => {
                log::warn!(
                    "paneflow-serve: kept the unreadable session file at {}",
                    aside.display()
                );
                Ok(())
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn keep_replaced(&self, replaced: Option<&Replaced>) -> Result<(), SessionWriteError> {
        match replaced {
            Some(Replaced::Unreadable) => self.set_aside(),
            Some(Replaced::Partial { path }) => keep_copy(&self.path, path, PARTIAL_SUFFIX),
            Some(Replaced::Older { version, path }) => {
                keep_copy(&self.path, path, &format!("v{version}"))
            }
            None => Ok(()),
        }
        .map_err(SessionWriteError::Stage)
    }

    fn write(&self, session: &SessionState, revision: u64, replaced: Option<Replaced>) {
        let kept = self.keep_replaced(replaced.as_ref());
        let not_kept = kept.is_err().then_some(replaced).flatten();
        let outcome = kept
            .and_then(|()| paneflow_config::session_file::write_session_file(&self.path, session));
        let mut core = self.lock();
        if not_kept.is_some() {
            core.replaced = not_kept;
        }
        core.writing = false;
        core.setting_aside = false;
        self.wake.notify_all();
        match outcome {
            Ok(()) => {
                core.file_stamp = file_stamp(&self.path);
                core.written_revision = Some(revision);
                core.writes += 1;
                core.write_failure = None;
            }
            Err(error) => {
                let cause = error.cause();
                if core.logged_causes.insert(cause.clone()) {
                    log::warn!(
                        "paneflow-serve: cannot write {}: {error}; the layout stays in memory",
                        self.path.display()
                    );
                }
                core.write_failure = Some(format!("{error}"));
                if core.dirty_since.is_none() {
                    core.dirty_since = Some(Instant::now());
                }
            }
        }
    }

    fn wait_for_writer(&self) -> MutexGuard<'_, Core> {
        self.wake
            .wait_while(self.lock(), |core| core.writing)
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn checkpoint(&self) -> Result<(), String> {
        self.record_sandboxes();
        let mut core = self.wait_for_writer();
        if core.replaced == Some(Replaced::Unreadable) {
            return Err(format!(
                "cannot replace the unreadable layout at {}",
                self.path.display()
            ));
        }
        self.keep_replaced(core.replaced.as_ref())
            .and_then(|()| {
                core.replaced = None;
                paneflow_config::session_file::write_session_file(
                    &self.path,
                    &export_for_file(&core.model),
                )
            })
            .map_err(|error| format!("cannot save {}: {error}", self.path.display()))?;
        core.file_stamp = file_stamp(&self.path);
        core.written_revision = Some(core.model.revision());
        core.dirty_since = None;
        core.write_failure = None;
        core.writes += 1;
        Ok(())
    }

    pub fn flush(&self) {
        self.record_sandboxes();
        let taken = self.take_write(&mut self.wait_for_writer());
        if let Some((session, revision, replaced)) = taken {
            self.write(&session, revision, replaced);
        }
    }

    pub fn close(&self) {
        self.flush();
        self.lock().closed = true;
        self.wake.notify_all();
    }

    fn run_host_work(&self, work: Vec<HostWork>) {
        let mut stops = Vec::new();
        let mut moves = Vec::new();
        for item in work {
            match item {
                HostWork::Stop(session) => stops.push((session, None)),
                HostWork::Rehome { session, workspace } => moves.push((session, workspace)),
            }
        }
        for (session, workspace) in moves {
            if let Err(error) = self.host.host().set_workspace(&session, workspace) {
                log::warn!(
                    "paneflow-serve: cannot move session {session} to its new workspace: {error}"
                );
            }
        }
        if !stops.is_empty() {
            self.stop_and_remove_all(&stops);
        }
    }

    fn next_deadline(core: &Core) -> Duration {
        let write = core
            .dirty_since
            .map(|since| (since + SAVE_DEBOUNCE).saturating_duration_since(Instant::now()));
        let now = crate::state::now_ms();
        let hold = core
            .model
            .undo_history()
            .held()
            .iter()
            .map(|held| Duration::from_millis(held.until_ms.saturating_sub(now)))
            .min();
        [write, hold]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(IDLE_WAKE)
    }

    fn run(&self) {
        let mut sandboxes_read = Instant::now();
        loop {
            let (write, work, reread) = {
                let mut core = self.lock();
                loop {
                    if core.closed {
                        return;
                    }
                    let due = core
                        .dirty_since
                        .is_some_and(|since| since.elapsed() >= SAVE_DEBOUNCE);
                    let expired = core.model.expire_holds(crate::state::now_ms());
                    for effect in &expired {
                        Self::queue_effect(&mut core, effect);
                    }
                    if !expired.is_empty() {
                        Self::mark_dirty(&mut core);
                    }
                    let folder_due = sandboxes_read.elapsed() >= IDLE_WAKE
                        && awaits_its_sandbox_folder(core.model.state());
                    if !core.writing
                        && (due || folder_due || core.reread || !core.host_work.is_empty())
                    {
                        break;
                    }
                    let wait = Self::next_deadline(&core).max(Duration::from_millis(1));
                    core = self
                        .wake
                        .wait_timeout(core, wait)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
                drop(core);
                self.record_sandboxes();
                sandboxes_read = Instant::now();
                let mut core = self.lock();
                let due = core
                    .dirty_since
                    .is_some_and(|since| since.elapsed() >= SAVE_DEBOUNCE);
                let write = if due && !core.writing {
                    self.take_write(&mut core)
                } else {
                    None
                };
                let work: Vec<HostWork> = core.host_work.drain(..).collect();
                (write, work, std::mem::take(&mut core.reread))
            };
            if reread {
                self.follow_moved_terminals();
            }
            if let Some((session, revision, replaced)) = write {
                self.write(&session, revision, replaced);
            }
            self.run_host_work(work);
        }
    }

    pub fn start(self: &Arc<Self>) {
        let authority = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("paneflow-serve-layout".into())
            .spawn(move || authority.run());
        if let Err(error) = spawned {
            log::warn!("paneflow-serve: cannot start the layout writer: {error}");
        }
    }
}

pub fn owner_lock_held(home: &Path) -> std::io::Result<bool> {
    let path = paneflow_home::serve_owner_lock_path_in(home);
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    match file.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{OnceLock, Weak};

    use paneflow_host::CreateSession;

    use super::*;

    #[derive(Clone, Default)]
    struct SlowStarter {
        authority: Arc<OnceLock<Weak<LayoutAuthority>>>,
        started: Arc<Mutex<Vec<SessionId>>>,
    }

    impl SessionStarter for SlowStarter {
        fn connect(&self) -> Result<Box<dyn SessionLink>, LaunchError> {
            Ok(Box::new(self.clone()))
        }
    }

    impl SessionLink for SlowStarter {
        fn exists(&mut self, _session: &SessionId) -> Result<bool, LaunchError> {
            Ok(false)
        }

        fn create(
            &mut self,
            request: &CreateSession,
        ) -> Result<Option<CreatedSession>, LaunchError> {
            let authority = self.authority.get().and_then(Weak::upgrade);
            let authority = authority.expect("the authority is up");
            let mut core = authority.lock();
            core.launching.clear();
            let kept = core.sessions_to_keep();
            let mut started = self.started.lock().unwrap_or_else(PoisonError::into_inner);
            assert!(
                started.iter().all(|session| kept.contains(session)),
                "a sweep would stop a terminal that waits for the others"
            );
            started.extend(request.session.clone());
            Ok(None)
        }
    }

    #[test]
    fn a_moved_sandboxed_pane_leaves_its_old_folder_while_it_starts() {
        let started_in = |folder: Option<&str>| paneflow_host::host::InheritedSandbox {
            profile: paneflow_config::schema::ProfileSandbox { unix_scope: false },
            folder: folder.map(PathBuf::from),
        };
        let folder_of = |definition: &SurfaceDefinition| {
            definition.env.as_ref()?.get(SANDBOX_FOLDER_ENV).cloned()
        };
        let first = launched_in(&started_in(Some("worktree")), &SurfaceDefinition::default());
        assert_eq!(folder_of(&first).as_deref(), Some("worktree"));
        let starting = launched_in(&started_in(None), &first);
        assert_eq!(folder_of(&starting), None, "the folder is read again later");
        let moved = launched_in(&started_in(Some("repository")), &starting);
        assert_eq!(folder_of(&moved).as_deref(), Some("repository"));
    }

    #[test]
    fn a_terminal_that_outwaits_the_launch_grace_is_kept_from_the_sweep_until_the_others_start() {
        let home = tempfile::tempdir().expect("a temporary home");
        let starter = SlowStarter::default();
        let authority = Arc::new(LayoutAuthority::open_with(
            home.path(),
            crate::core::Core::new(crate::test_host::host(home.path())),
            "epoch".to_string(),
            LaunchSupport::default(),
            Arc::new(starter.clone()),
            Arc::new(Surfaces::with(Vec::new())),
        ));
        assert!(starter.authority.set(Arc::downgrade(&authority)).is_ok());
        let [workspace, tab, pane, first, second] = std::array::from_fn(|_| authority.reserve_id());
        let terminal = |id: u64| json!({"id": id, "definition": {"surface_type": "terminal"}});
        let outcome = authority.apply(
            ConnectionId::INTERNAL,
            json!({"op": "create_workspace", "select": true, "workspace": {
                "id": workspace, "title": "slow", "cwd": home.path(), "active_tab": 0,
                "custom_buttons": [], "managed_worktrees": [],
                "tabs": [{"id": tab, "root": {"kind": "pane", "id": pane, "active": 0,
                    "surfaces": [terminal(first), terminal(second)]}}]}}),
            None,
            0,
            &|_| {},
        );
        assert!(outcome.is_ok_and(|outcome| outcome.launch_error.is_none()));
        let started = starter
            .started
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        assert_eq!(started.len(), 2);
        assert!(authority.lock().unplaced.is_empty());
    }
}
