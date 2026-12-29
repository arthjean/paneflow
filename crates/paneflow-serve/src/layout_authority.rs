mod saved;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use paneflow_api::history::SharedLayouts;
use paneflow_api::methods::events::{
    ChangedRevision, CloseReason, ClosedSurface, CreatedSurface, CreatedWorkspace, EventData,
    EventIds, NoData, PaneFocus, PublishedEvent, TabName, WorkspacePlace, WorkspaceTitle,
};
use paneflow_api::methods::layout::{
    Adopted, AppliedOp, Attached, ERR_LAYOUT_REFUSED, ERR_UNSAVED_CHANGES, HOST_UNREACHABLE,
    HeldLayer, HeldUnsaved, HoldLayerParams, LAUNCH_FAILED, LaunchParams, Launched, LayoutSnapshot,
    Lease, NO_CONNECTION, NOT_ATTACHED, NOT_SAVED, OpResult, SHUTTING_DOWN, SweepParams, Swept,
    UNSAVED, UnsavedTab, View, ZoomResult,
};
use paneflow_config::schema::{
    SANDBOX_FOLDER_ENV, SANDBOX_REQUEST_ENV, SessionGeneration, SessionId, SurfaceDefinition,
};
use paneflow_host::{HostError, RemovedAfterStop, SessionSummary};
use paneflow_layout::{
    AskedBy, Bounds, Closer, Effect, Event, EventScope, IdBlock, IdSource, LEASE_BLOCK, LayerId,
    Limits, Model, Op, OpError, Reopened, Snapshot, SurfaceId,
};
use serde_json::{Value, json};

use crate::authority::Authority;
use crate::closed_worktrees::{Closed, ClosedWorktrees, Next, Outcome};
use crate::launcher::{LaunchError, LaunchInputs, LaunchSupport, SessionLink, SessionStarter};
use crate::registry::ServeError;
use crate::state_store::{Notice, OpenedState, Origin, SetAside, StateStore, StoreError};
use crate::surface_types::Surfaces;
use crate::typing::Typed;
use paneflow_host::drawn::DrawnProgram;
use paneflow_host::host::{CreatedSession, InheritedSandbox};
use paneflow_host::manifest::SessionLaunch;

const _: () = assert!(
    paneflow_api::methods::closing::MAX_UNDOABLE_SECS == paneflow_layout::MAX_UNDOABLE_SECS
);

const SAVE_RETRY: Duration = Duration::from_secs(2);
pub const MAX_LAYOUT_FRAME_BYTES: usize = 16 * 1024 * 1024;
use crate::sweep::{ListedRecord, layout_sessions, orphan_sweep};

const LAUNCH_BIND_GRACE: Duration = Duration::from_secs(120);
const IDLE_WAKE: Duration = Duration::from_secs(5);
const HOST_CLIENT: &str = "paneflow-serve-layout";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConnectionId(pub u64);

impl ConnectionId {
    pub const INTERNAL: Self = Self(0);
}

fn sessions_named_in(path: &Path) -> std::io::Result<BTreeSet<SessionId>> {
    let bytes = match std::fs::metadata(path) {
        Ok(metadata) if !metadata.is_file() => {
            return Err(std::io::Error::other("it is not a regular file"));
        }
        Ok(_) => std::fs::read(path)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(error) => return Err(error),
    };
    let text = String::from_utf8_lossy(&bytes);
    let quoted: Vec<&str> = text.split('"').collect();
    Ok(quoted
        .windows(3)
        .filter(|parts| parts[0] == "session" && parts[1].trim() == ":")
        .filter_map(|parts| parts[2].parse().ok())
        .collect())
}

fn with_the_files_found(home: &Path, known: &[SetAside]) -> std::io::Result<Vec<SetAside>> {
    let mut kept: Vec<SetAside> = known
        .iter()
        .filter(|aside| aside.is_kept())
        .cloned()
        .collect();
    for found in crate::state_store::files_set_aside_in(home)? {
        if kept.iter().all(|known| known.kept != found.kept) {
            kept.push(found);
        }
    }
    Ok(kept)
}

fn note_what_was_there_then(
    home: &Path,
    host: &crate::core::Core,
    store: &mut StateStore,
    set_aside: Vec<SetAside>,
) -> Vec<SetAside> {
    let mut set_aside = with_the_files_found(home, &set_aside).unwrap_or(set_aside);
    if set_aside
        .iter()
        .all(|aside| aside.sessions_then.is_some() && aside.copies_then.is_some())
    {
        return set_aside;
    }
    let surface_states = paneflow_home::surface_states_dir_in(home);
    let copies = crate::surface_states::copies_in(home, &surface_states)
        .inspect_err(|error| {
            log::warn!(
                "paneflow-serve: the saved surfaces are not listed, so no copy is removed: {error}"
            );
        })
        .ok();
    let listed: BTreeSet<SessionId> = host
        .host()
        .list(None)
        .into_iter()
        .map(|summary| summary.manifest.session)
        .collect();
    for aside in &mut set_aside {
        aside.sessions_then.get_or_insert_with(|| listed.clone());
        aside.copies_then = aside.copies_then.take().or_else(|| copies.clone());
    }
    if let Err(error) = store.remember_set_aside(&set_aside) {
        log::warn!(
            "paneflow-serve: what belongs to a layout set aside is noted at the next start: {error}"
        );
    }
    set_aside
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HostWork {
    Stop(SessionId),
    StopAndKeepRecord(SessionId),
    Rehome {
        session: SessionId,
        workspace: paneflow_config::schema::WorkspaceId,
    },
}

struct Core {
    model: Model,
    held_layers: BTreeMap<LayerId, LayerHold>,
    origin: Origin,
    notices: Vec<Notice>,
    notices_shown: bool,
    retry_at: Option<Instant>,
    written_revision: Option<u64>,
    clients: BTreeMap<ConnectionId, String>,
    attached: BTreeMap<ConnectionId, String>,
    present: HashSet<ConnectionId>,
    freed: bool,
    unsaved: BTreeMap<ConnectionId, BTreeMap<u64, Vec<String>>>,
    leases: HashMap<String, Vec<IdBlock>>,
    live_sweep_due: bool,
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
    closed_worktrees: ClosedWorktrees,
}

impl Core {
    fn asked_by<'a>(&self, requester: Requester<'a>) -> AskedBy<'a> {
        let present = requester
            .client
            .filter(|client| self.present.contains(client));
        AskedBy {
            closer: present.map(|client| Closer(client.0)),
            visited: requester.visited,
        }
    }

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
    store: saved::SharedStore,
    saved: saved::Saved,
    host: crate::core::Core,
    epoch: String,
    core: Mutex<Core>,
    layouts: SharedLayouts,
    wake: Condvar,
    support: LaunchSupport,
    starter: Arc<dyn SessionStarter>,
    surfaces: Arc<Surfaces>,
    started: Instant,
    on_freed: OnceLock<Box<dyn Fn() + Send + Sync>>,
    lease_calls: std::sync::atomic::AtomicU64,
    adopt_calls: std::sync::atomic::AtomicU64,
    set_aside: Vec<SetAside>,
}

pub struct Returned {
    pub place: Reopened,
    pub sessions: Vec<SessionId>,
}

fn returned(applied: &paneflow_layout::Applied) -> Option<Returned> {
    Some(Returned {
        place: applied.outcome.reopened?,
        sessions: applied
            .effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Reattach { session, .. } => Some(session.clone()),
                _ => None,
            })
            .collect(),
    })
}

pub struct ApplyOutcome {
    pub applied: AppliedOp,
    pub created: Vec<(SurfaceId, CreatedSession)>,
    pub returned: Option<Returned>,
    pub transferred: Vec<SessionId>,
    pub launch_error: Option<ServeError>,
}

pub type LogEvents<'a> = &'a dyn Fn(&[PublishedEvent]);

pub const PLACEHOLDER_FLOOR: u64 = 1 << 52;

pub struct BatchOutcome {
    pub revisions: BTreeMap<String, u64>,
    pub ids: BTreeMap<String, u64>,
    pub results: Vec<OpResult>,
    pub returned: Vec<Returned>,
    pub transferred: Vec<SessionId>,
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
    by: AskedBy<'a>,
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
    pub(crate) client: Option<ConnectionId>,
    pub(crate) visited: &'a [SurfaceId],
    pub(crate) guards: &'a [paneflow_api::methods::layout::LayoutGuard],
}

impl From<ConnectionId> for Requester<'_> {
    fn from(connection: ConnectionId) -> Self {
        Self {
            connection,
            authority: None,
            client: Some(connection),
            visited: &[],
            guards: &[],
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

pub(crate) fn surface_ids(state: &paneflow_layout::State, surface: SurfaceId) -> Option<EventIds> {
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

fn asks_for_a_sandbox(env: Option<&HashMap<String, String>>) -> bool {
    env.is_some_and(|env| env.contains_key(SANDBOX_REQUEST_ENV))
}

fn workspace_of(
    state: &paneflow_layout::State,
    surface: SurfaceId,
) -> Option<paneflow_layout::WorkspaceId> {
    Some(state.workspace_of_surface(surface)?.id)
}

#[derive(Clone, Copy)]
struct LayerHold {
    by: ConnectionId,
    bounds: Bounds,
}

fn with_the_held_layers<'a>(
    state: &'a paneflow_layout::State,
    held: &BTreeMap<LayerId, LayerHold>,
) -> Cow<'a, paneflow_layout::State> {
    if held.is_empty() {
        return Cow::Borrowed(state);
    }
    let mut shown = state.clone();
    let tabs = shown.workspaces.iter_mut().flat_map(|ws| &mut ws.tabs);
    for layer in tabs.flat_map(|tab| &mut tab.floating) {
        if let Some(hold) = held.get(&layer.id) {
            layer.bounds = hold.bounds;
        }
    }
    Cow::Owned(shown)
}

fn placed_layers(ops: &[Value]) -> Vec<LayerId> {
    ops.iter()
        .filter(|op| op["op"] == "place_layer")
        .filter_map(|op| op["layer"].as_u64())
        .map(LayerId)
        .collect()
}

fn session_in(
    state: &paneflow_layout::State,
    surface: SurfaceId,
) -> Result<Option<SessionId>, HostError> {
    state
        .surface(surface)
        .filter(|known| known.has_session())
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

enum Unsaved {
    Closed,
    Failed(String),
}

impl Unsaved {
    fn refusal(self) -> ServeError {
        match self {
            Self::Closed => ServeError {
                code: paneflow_host::protocol::ERR_SHUTTING_DOWN,
                message: "the server is stopping, so nothing was changed".to_string(),
                data: Some(json!({"reason": SHUTTING_DOWN})),
            },
            Self::Failed(cause) => refused(NOT_SAVED, unsaved_message(&cause)),
        }
    }
}

fn unsaved_message(cause: &str) -> String {
    format!("Paneflow cannot save your layout ({cause}), so nothing was changed")
}

impl From<Unsaved> for HostError {
    fn from(unsaved: Unsaved) -> Self {
        match unsaved {
            Unsaved::Closed => Self::ShuttingDown,
            Unsaved::Failed(cause) => Self::LayoutNotSaved(unsaved_message(&cause)),
        }
    }
}

struct AheadSession {
    surface: SurfaceId,
    workspace: Option<paneflow_layout::WorkspaceId>,
    session: SessionId,
    created: Option<CreatedSession>,
    binds: bool,
    discarded_unless_shown: bool,
}

#[derive(Default)]
struct LaunchesAhead {
    link: Option<Box<dyn SessionLink>>,
    started: Vec<AheadSession>,
    failed: Vec<(SurfaceId, ServeError)>,
    sandboxes: HashMap<SessionId, InheritedSandbox>,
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
    placed: Vec<AheadSession>,
    work: Vec<HostWork>,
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

const RETIRED_CLOSE_FIELDS: &[&str] = &["keep_undo", "keep_sessions"];

fn refuse_retired_fields(op: &Value) -> Result<(), ServeError> {
    match RETIRED_CLOSE_FIELDS
        .iter()
        .find(|field| op.get(**field).is_some())
    {
        Some(field) => Err(invalid_params(format!(
            "the op {} takes no {field}; undoable_for_secs says for how many seconds its close can be undone",
            op_kind(op)
        ))),
        None => Ok(()),
    }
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
        refuse_retired_fields(&raw)?;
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
    let by = core.asked_by(requester);
    let mut applied_ops = Vec::with_capacity(ops.len());
    let mut spawns = Vec::new();
    for BatchOp { kind, op } in ops {
        let applied = trial.apply_for(by, op.clone(), now_ms).map_err(|error| {
            op_refused_by(trial.limits(), kind, error, || {
                refusal_cause(trial.state(), op, error)
            })
        })?;
        offers_the_new_types(&core.surfaces, trial.state(), kind, op)?;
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
    let state = core.model.state();
    for guard in requester.guards {
        let surface = SurfaceId(guard.surface_id);
        if !ops.iter().any(|entry| {
            matches!(&entry.op, Op::CloseSurface { surface: target, .. } | Op::RenameSurface { surface: target, .. } if *target == surface)
        }) {
            return Err(invalid_params("A layout guard must name a surface the batch closes or renames."));
        }
        let matches = state
            .workspace_of_surface(surface)
            .is_some_and(|workspace| workspace.id.get() == guard.workspace_id)
            && guard.tab_id.is_none_or(|tab| {
                state
                    .find_surface(surface)
                    .is_some_and(|place| place.tab.get() == tab)
            });
        if !matches {
            return Err(refused(
                "surface_moved",
                "The selected surface is no longer in the requested workspace or tab.",
            ));
        }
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

fn op_kind(op: &Value) -> String {
    op.get("op")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string()
}

fn limit_reached(
    limits: Limits,
    error: OpError,
) -> Option<(&'static str, usize, &'static str, &'static str)> {
    Some(match error {
        OpError::WorkspaceLimit => (
            "the server",
            limits.workspaces,
            "workspaces",
            "--max-workspaces",
        ),
        OpError::TotalSurfaceLimit => ("the server", limits.surfaces, "surfaces", "--max-surfaces"),
        OpError::TabLimit => (
            "a workspace",
            limits.tabs_per_workspace,
            "tabs",
            "--max-tabs",
        ),
        OpError::PaneLimit => ("a tab", limits.panes_per_tab, "panes", "--max-panes"),
        OpError::SurfaceLimit => (
            "a group",
            limits.panes_per_group,
            "panes",
            "--max-group-panes",
        ),
        OpError::NewGroupLimit => (
            "a new group",
            limits.panes_per_new_group,
            "panes",
            "--max-group-panes",
        ),
        _ => return None,
    })
}

fn op_refused_by(
    limits: Limits,
    kind: &str,
    error: OpError,
    cause: impl FnOnce() -> Option<String>,
) -> ServeError {
    let Some((holder, limit, held, option)) = limit_reached(limits, error) else {
        return op_refused(kind, error, cause());
    };
    let cause = format!("{holder} holds {limit} {held} at most, the limit that {option} sets");
    let mut refused = op_refused(kind, error, Some(cause));
    if let Some(data) = &mut refused.data {
        data["limit"] = json!(limit);
    }
    refused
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
        (Op::CloseSurface { .. }, OpError::LastPane) => {
            Some("keep_last leaves the last pane of a tab open".to_string())
        }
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

fn not_started_in(error: &HostError) -> ServeError {
    match error {
        HostError::SurfaceUnavailable { availability, .. } => ServeError {
            code: paneflow_host::protocol::ERR_SURFACE_UNAVAILABLE,
            message: error.to_string(),
            data: Some(availability.to_value()),
        },
        _ => launch_refused(&LaunchError::Refused(error.to_string())),
    }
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
    pub held: bool,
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
            host: shown_definition(scope).host,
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
            host: shown_definition(scope).host,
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

fn offers_the_new_types(
    surfaces: &Surfaces,
    state: &paneflow_layout::State,
    kind: &str,
    op: &Op,
) -> Result<(), ServeError> {
    op.new_ids()
        .into_iter()
        .filter_map(|id| state.surface(SurfaceId(id)))
        .filter(|surface| !surfaces.offers_remote(surface))
        .map(|surface| surface.type_name())
        .try_for_each(|name| match surfaces.get(name) {
            Some(known) => known.check_available(),
            None => Err(op_refused(
                kind,
                OpError::Invalid,
                Some(format!("there is no surface type {name}")),
            )),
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

fn shown_terminals(
    state: &paneflow_layout::State,
) -> impl Iterator<Item = (&paneflow_layout::Surface, &SessionId)> {
    state
        .surfaces()
        .filter_map(|surface| Some((surface, surface.session()?)))
}

fn launched_in(sandbox: &InheritedSandbox, shown: &SurfaceDefinition) -> SurfaceDefinition {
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

fn record_launches(model: &mut Model, launched: &HashMap<SessionId, InheritedSandbox>) -> bool {
    let outdated: Vec<Op> = shown_terminals(model.state())
        .filter_map(|(surface, session)| {
            let sandbox = launched.get(session)?;
            let definition = launched_in(sandbox, &surface.definition);
            (definition.env != surface.definition.env).then(|| Op::UpdateSurface {
                surface: surface.id,
                definition: Box::new(definition),
            })
        })
        .collect();
    let mut recorded = false;
    for op in outdated {
        match model.apply_for(None, op, 0) {
            Ok(_) => recorded = true,
            Err(error) => {
                log::warn!("paneflow-serve: a pane's sandbox is not in the layout: {error}")
            }
        }
    }
    recorded
}

fn host_work_of(state: &paneflow_layout::State, effect: &Effect) -> Option<HostWork> {
    match effect {
        Effect::Stop { session } => Some(HostWork::Stop(session.clone())),
        Effect::Rehome { session, workspace } => Some(HostWork::Rehome {
            session: session.clone(),
            workspace: state.workspace(*workspace)?.extras.durable_id.clone()?,
        }),
        Effect::Spawn { .. } | Effect::Reattach { .. } | Effect::Hold { .. } => None,
    }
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

impl LayoutAuthority {
    pub fn open(home: &Path, host: crate::core::Core, epoch: String) -> Result<Self, StoreError> {
        let starter = crate::launcher::HostStarter::shared(host.clone());
        Self::open_with(
            home,
            host,
            epoch,
            LaunchSupport::default(),
            starter,
            Arc::new(Surfaces::with(Vec::new())),
            Limits::default(),
        )
    }

    pub fn open_with(
        home: &Path,
        host: crate::core::Core,
        epoch: String,
        support: LaunchSupport,
        starter: Arc<dyn SessionStarter>,
        surfaces: Arc<Surfaces>,
        limits: Limits,
    ) -> Result<Self, StoreError> {
        let OpenedState {
            mut store,
            mut model,
            origin,
            notices,
            set_aside,
            surfaces: saved_surfaces,
        } = crate::state_store::open(home)?;
        model.set_limits(limits);
        let set_aside = note_what_was_there_then(home, &host, &mut store, set_aside);
        let saved = saved::Saved::open(home, saved_surfaces, &set_aside, &mut store);
        let live_sweep_due = !matches!(origin, Origin::Unreadable(_));
        let mut views = crate::workspace_views::ViewBook::starting_at(crate::state::now_ms());
        views.refresh(model.state(), &surfaces);
        let layouts = views.layouts().clone();
        Ok(Self {
            layouts,
            home: home.to_path_buf(),
            store: Arc::new(Mutex::new(Some(store))),
            saved,
            host,
            epoch,
            core: Mutex::new(Core {
                model,
                held_layers: BTreeMap::new(),
                origin,
                notices,
                notices_shown: false,
                retry_at: None,
                written_revision: None,
                clients: BTreeMap::new(),
                attached: BTreeMap::new(),
                present: HashSet::new(),
                freed: false,
                unsaved: BTreeMap::new(),
                leases: HashMap::new(),
                live_sweep_due,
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
                closed_worktrees: ClosedWorktrees::read(
                    &paneflow_home::serve_closed_worktrees_path_in(home),
                ),
            }),
            wake: Condvar::new(),
            support,
            starter,
            surfaces,
            started: Instant::now(),
            on_freed: OnceLock::new(),
            lease_calls: std::sync::atomic::AtomicU64::new(0),
            adopt_calls: std::sync::atomic::AtomicU64::new(0),
            set_aside,
        })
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

    fn now_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn free(&self, core: &mut Core, held: usize, effects: &[Effect]) {
        let stops: Vec<HostWork> = effects
            .iter()
            .filter_map(|effect| host_work_of(core.model.state(), effect))
            .collect();
        core.host_work.extend(stops);
        if core.model.undo_history().len() != held {
            core.freed = true;
            self.wake.notify_all();
        }
    }

    pub(crate) fn when_freed(&self, settle: impl Fn() + Send + Sync + 'static) {
        if self.on_freed.set(Box::new(settle)).is_err() {
            log::warn!("paneflow-serve: the layout already settles its freed surfaces");
        }
    }

    pub(crate) fn next_closed_worktree(&self) -> Option<Closed> {
        let mut core = self.lock();
        loop {
            if core.closed {
                return None;
            }
            let wait = if matches!(core.origin, Origin::Unreadable(_)) {
                None
            } else {
                let Core {
                    model,
                    closed_worktrees,
                    ..
                } = &mut *core;
                match closed_worktrees.next(model) {
                    Next::Due(closed) => return Some(*closed),
                    Next::In(wait) => wait,
                }
            };
            core = match wait {
                Some(wait) => {
                    self.wake
                        .wait_timeout(core, wait)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => self.wake.wait(core).unwrap_or_else(PoisonError::into_inner),
            };
        }
    }

    pub(crate) fn settle_closed_worktree(&self, closed: &Closed, outcome: Outcome) {
        let mut core = self.lock();
        core.closed_worktrees.settle(closed, outcome);
        if !core.closed {
            self.save_closed_worktrees(&mut core);
        }
    }

    fn save_closed_worktrees(&self, core: &mut Core) {
        core.closed_worktrees
            .save(&paneflow_home::serve_closed_worktrees_path_in(&self.home));
    }

    pub fn arrive(&self, connection: ConnectionId) {
        if connection != ConnectionId::INTERNAL {
            self.lock().present.insert(connection);
        }
    }

    pub fn disconnect(&self, connection: ConnectionId, log_events: LogEvents<'_>) {
        let _turn = self.lock_store();
        let mut core = self.lock();
        core.present.remove(&connection);
        let held = core.model.undo_history().len();
        let freed = core.model.release_closer(Closer(connection.0));
        self.free(&mut core, held, &freed);
        Self::release_layers(&mut core, log_events, |_, held| held.by == connection);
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

    pub fn release_holds(&self, connection: ConnectionId, log_events: LogEvents<'_>) {
        let mut core = self.lock();
        core.unsaved.remove(&connection);
        Self::release_layers(&mut core, log_events, |_, held| held.by == connection);
    }

    pub fn hold_layer(
        &self,
        connection: ConnectionId,
        params: &HoldLayerParams,
        log_events: LogEvents<'_>,
    ) -> Result<HeldLayer, ServeError> {
        if connection == ConnectionId::INTERNAL {
            return Err(refused(
                NO_CONNECTION,
                "layout.hold_layer holds a layer for the connection that drags it; this caller has none",
            ));
        }
        let layer = LayerId(params.layer_id);
        let mut core = self.lock();
        if core.model.state().find_layer(layer).is_none() {
            return Err(op_refused("hold_layer", OpError::NotFound, None));
        }
        let Some(bounds) = params.bounds else {
            Self::release_layers(&mut core, log_events, |held, by| {
                *held == layer && by.by == connection
            });
            return Ok(HeldLayer { held: false });
        };
        let bounds = Bounds {
            x: bounds.x,
            y: bounds.y,
            width: bounds.width,
            height: bounds.height,
        };
        if !bounds.fits_the_tab() {
            return Err(op_refused("hold_layer", OpError::Invalid, None));
        }
        core.held_layers.insert(
            layer,
            LayerHold {
                by: connection,
                bounds,
            },
        );
        log_events(&Self::settle_views(&mut core));
        Ok(HeldLayer { held: true })
    }

    fn release_layers(
        core: &mut Core,
        log_events: LogEvents<'_>,
        released: impl Fn(&LayerId, &LayerHold) -> bool,
    ) {
        let before = core.held_layers.len();
        core.held_layers
            .retain(|layer, held| !released(layer, held));
        if core.held_layers.len() != before {
            log_events(&Self::settle_views(core));
        }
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
        let mut store = self.lock_store();
        if store.is_none() {
            return Err(Unsaved::Closed.refusal());
        }
        let (model, start, end) = {
            let mut core = self.lock();
            let ids = core.model.ids();
            let start = ids.next_value();
            let end = start.saturating_add(LEASE_BLOCK);
            ids.claim(end.saturating_sub(1));
            let key = Self::client_key(&mut core, connection);
            core.leases
                .entry(key)
                .or_default()
                .push(IdBlock { start, end });
            (core.model.clone(), start, end)
        };
        if self.commit(&mut store, &model).is_err() {
            log::debug!("paneflow-serve: the leased ids are saved with the next change");
        }
        Ok(Lease { start, end })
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

    pub fn a_window_draws_the_document(&self, surface: SurfaceId) -> bool {
        self.lock()
            .model
            .state()
            .surface(surface)
            .is_some_and(|held| held.definition.document_a_window_draws().is_some())
    }

    pub fn limits(&self) -> Limits {
        self.lock().model.limits()
    }

    pub fn room_for_workspace(&self, surfaces: usize) -> Result<(), ServeError> {
        let core = self.lock();
        let limits = core.model.limits();
        limits
            .room_for_workspace(core.model.state(), surfaces)
            .map_err(|error| op_refused_by(limits, "create_workspace", error, || None))
    }

    pub fn current_state(&self) -> paneflow_layout::State {
        let core = self.lock();
        core.model.state().clone()
    }

    pub(crate) fn shown_place(&self) -> Option<crate::focus_history::Place> {
        crate::focus_history::Place::shown(self.lock().model.state())
    }

    pub fn reserve_id(&self) -> u64 {
        let _turn = self.lock_store();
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
        log_events: LogEvents<'_>,
    ) -> Result<ApplyOutcome, ServeError> {
        let requester = requester.into();
        let connection = requester.connection;
        let kind = op_kind(&op);
        let layers = placed_layers(std::slice::from_ref(&op));
        refuse_retired_fields(&op)?;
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
        let mut ahead = self.knowing_the_bound_sessions([&op]);
        let committed = loop {
            let mut store = self.lock_store();
            if store.is_none() {
                break Err(Unsaved::Closed.refusal());
            }
            let now_ms = self.now_ms();
            let tried = {
                let mut core = self.lock();
                let attempt = Attempt {
                    connection,
                    by: core.asked_by(requester),
                    kind: &kind,
                    op: &op,
                    ids_from,
                    now_ms,
                    launches_here,
                };
                self.try_op(&mut core, attempt).and_then(|tried| {
                    keeps_unsaved(&core, connection, core.model.state(), tried.0.state())?;
                    keeps_in_the_sandbox(
                        &self.surfaces,
                        requester.authority,
                        core.model.state(),
                        tried.0.state(),
                    )?;
                    Ok(tried)
                })
            };
            let (mut trial, applied, spawns) = match tried {
                Ok(tried) => tried,
                Err(error) => break Err(error),
            };
            let launches = launches_of(trial.state(), &spawns);
            let unattempted = ahead.unattempted(&launches);
            if !unattempted.is_empty() {
                drop(store);
                let launch_output = requester
                    .authority
                    .and_then(|authority| authority.launch_output.as_deref());
                match self.start_ahead(trial.state(), unattempted, &mut ahead, launch_output) {
                    Ok(()) => continue,
                    Err(error) => break Err(error),
                }
            }
            let effects = applied.effects.iter();
            let mut work: Vec<HostWork> = effects
                .filter_map(|effect| host_work_of(trial.state(), effect))
                .collect();
            let mut events = published_events(
                &published,
                &applied.events,
                &applied.scopes,
                applied.revision,
            );
            let mut bound = Self::bind_ahead(&mut trial, &published, &launches, &mut ahead, now_ms);
            work.append(&mut bound.work);
            events.append(&mut bound.events);
            if let Err(unsaved) = self.commit_ops(&mut store, &trial, [&op]) {
                ahead.started.append(&mut bound.placed);
                break Err(unsaved.refusal());
            }
            let mut core = self.lock();
            core.held_layers.retain(|layer, _| !layers.contains(layer));
            let events = Self::install(&mut core, trial, work, &bound.placed, events, log_events);
            break Ok(ApplyOutcome {
                applied: AppliedOp {
                    revision: core.model.revision(),
                    events,
                    revisions: None,
                    ids: None,
                    results: vec![op_result(&applied.outcome)],
                },
                created: bound.created,
                returned: returned(&applied),
                transferred: applied.outcome.transferred,
                launch_error: bound.launch_error,
            });
        };
        if committed.is_err() {
            self.show_the_saved_places(&layers, log_events);
        }
        self.finish_change(ahead);
        committed
    }

    fn show_the_saved_places(&self, layers: &[LayerId], log_events: LogEvents<'_>) {
        if !layers.is_empty() {
            Self::release_layers(&mut self.lock(), log_events, |layer, _| {
                layers.contains(layer)
            });
        }
    }

    fn install(
        core: &mut Core,
        model: Model,
        work: Vec<HostWork>,
        placed: &[AheadSession],
        mut events: Vec<PublishedEvent>,
        log_events: LogEvents<'_>,
    ) -> Vec<PublishedEvent> {
        core.model = model;
        core.closed_worktrees.take_in_those_ahead();
        core.host_work.extend(work);
        for started in placed {
            core.settle_launch(&started.session);
        }
        events.extend(Self::settle_views(core));
        log_events(&events);
        events
    }

    fn knowing_the_bound_sessions<'a>(
        &self,
        ops: impl IntoIterator<Item = &'a Op>,
    ) -> LaunchesAhead {
        let bound: Vec<SessionId> = ops
            .into_iter()
            .filter_map(|op| match op {
                Op::BindSession { session, .. } => Some(session.clone()),
                _ => None,
            })
            .collect();
        LaunchesAhead {
            sandboxes: if bound.is_empty() {
                HashMap::new()
            } else {
                self.host.host().sandboxes_of(&bound)
            },
            ..LaunchesAhead::default()
        }
    }

    fn finish_change(&self, ahead: LaunchesAhead) {
        Self::discard_ahead(&mut self.lock(), ahead);
        self.note_sandboxes();
        self.follow_moved_terminals();
        self.wake_the_worker();
    }

    fn note_sandboxes(&self) {
        if self.record_sandboxes().is_err() {
            log::debug!("paneflow-serve: the sandbox of a pane is recorded with a later save");
        }
    }

    fn wake_the_worker(&self) {
        let left_after_closing: Vec<HostWork> = {
            let mut core = self.lock();
            if core.closed {
                core.host_work.drain(..).collect()
            } else {
                Vec::new()
            }
        };
        self.wake.notify_all();
        self.run_host_work(left_after_closing);
    }

    fn try_op(
        &self,
        core: &mut Core,
        attempt: Attempt<'_>,
    ) -> Result<(Model, paneflow_layout::Applied, Vec<SurfaceId>), ServeError> {
        let Attempt {
            connection,
            by,
            kind,
            op,
            ids_from,
            now_ms,
            launches_here,
        } = attempt;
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
            .apply_with_ids(by, op.clone(), now_ms, &ids)
            .map_err(|error| {
                op_refused_by(core.model.limits(), kind, error, || {
                    refusal_cause(core.model.state(), op, error)
                })
            })?;
        offers_the_new_types(&self.surfaces, trial.state(), kind, op)?;
        if let Some(cause) = self.misplaced_host(trial.state(), op) {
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
        launch_output: Option<&paneflow_host::stream::LaunchOutput>,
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
            match self.create_session(
                link.as_mut(),
                state,
                surface,
                session.clone(),
                inputs,
                launch_output,
            ) {
                Ok((_, created)) => ahead.started.push(AheadSession {
                    surface,
                    workspace: workspace_of(state, surface),
                    session,
                    discarded_unless_shown: binds || created.is_some(),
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
        let started: Vec<SessionId> = ahead
            .started
            .iter()
            .map(|started| started.session.clone())
            .collect();
        ahead
            .sandboxes
            .extend(self.host.host().sandboxes_of(&started));
        Ok(())
    }

    fn bind_ahead(
        trial: &mut Model,
        published: &Published<'_>,
        launches: &[Launch],
        ahead: &mut LaunchesAhead,
        now_ms: u64,
    ) -> BoundAhead {
        let mut bound = BoundAhead::default();
        let mut failed = Vec::new();
        for Launch { surface, .. } in launches {
            let Some(mut started) = ahead.take_started(*surface) else {
                failed.extend(ahead.take_failure(*surface));
                continue;
            };
            let session = started.session.clone();
            let created = started.created.take();
            let workspace = workspace_of(trial.state(), *surface);
            if let Some(workspace) = workspace.filter(|_| workspace != started.workspace) {
                let moved = Effect::Rehome {
                    session: session.clone(),
                    workspace,
                };
                bound.work.extend(host_work_of(trial.state(), &moved));
            }
            let binds = started.binds;
            bound.placed.push(started);
            if !binds {
                continue;
            }
            let bind = Op::BindSession {
                surface: *surface,
                session: session.clone(),
            };
            match trial.apply_for(None, bind.clone(), now_ms) {
                Ok(applied) => {
                    let effects = applied.effects.iter();
                    bound
                        .work
                        .extend(effects.filter_map(|effect| host_work_of(trial.state(), effect)));
                    bound.events.extend(published_events(
                        published,
                        &applied.events,
                        &applied.scopes,
                        applied.revision,
                    ));
                    bound
                        .created
                        .extend(created.map(|created| (*surface, created)));
                }
                Err(error) => {
                    let cause = refusal_cause(trial.state(), &bind, error);
                    bound.work.push(HostWork::Stop(session));
                    failed.push((*surface, op_refused("bind_session", error, cause)));
                }
            }
        }
        record_launches(trial, &ahead.sandboxes);
        bound.launch_error = not_started(failed);
        bound
    }

    fn discard_ahead(core: &mut Core, ahead: LaunchesAhead) {
        if ahead.started.is_empty() {
            return;
        }
        for unused in &ahead.started {
            core.settle_launch(&unused.session);
        }
        let kept = core.sessions_to_keep();
        for unused in ahead.started {
            if unused.discarded_unless_shown && !kept.contains(&unused.session) {
                core.host_work.push_back(HostWork::Stop(unused.session));
            }
        }
    }

    fn take_to_start(
        &self,
        surface: SurfaceId,
        session: &SessionId,
    ) -> Result<Replacing<'_>, HostError> {
        self.surfaces
            .may_start_in(self, self.host.host(), surface.get())?;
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
        let _replacing = self.take_to_start(surface, session)?;
        let (shown_before, replaced, workspace) = {
            let core = self.lock();
            let state = core.model.state();
            let shown = session_in(state, surface)?;
            if shown.as_ref() != Some(session) && layout_sessions(state).contains(session) {
                return Err(HostError::InvalidRequest(format!(
                    "session {session} is shown by another surface than {}",
                    surface.get()
                )));
            }
            (
                shown.as_ref() == Some(session),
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
        let existed = before.is_some();
        let far = self
            .lock()
            .model
            .state()
            .surface(surface)
            .and_then(|known| known.definition.host.clone());
        if let Some(host) = far.filter(|_| !existed) {
            return Err(HostError::InvalidRequest(format!(
                "surface {} runs on {host}: close it and create a new one",
                surface.get()
            )));
        }
        if existed {
            let place = (surface, workspace);
            self.show_started(place, session, replaced.clone(), None, log_events)
                .inspect_err(|_| self.wake_the_worker())?;
        }
        let given_back_if_refused = replaced.clone().filter(|_| existed);
        self.lock()
            .unplaced
            .extend(std::iter::once(session.clone()).chain(given_back_if_refused.clone()));
        let started = start();
        let launched = launch_of().is_some_and(|now| Some(now) != before);
        let attempted = started.is_ok() || launched;
        let placed = if attempted {
            let when_refused = match (existed, launched) {
                (false, _) => Some(HostWork::Stop(session.clone())),
                (true, true) => Some(HostWork::StopAndKeepRecord(session.clone())),
                (true, false) => None,
            };
            let place = (surface, workspace);
            self.show_started(place, session, replaced, when_refused, log_events)
        } else {
            self.lock().settle_launch(session);
            if existed && !shown_before {
                self.give_back(surface, session, replaced, log_events);
            }
            Ok(())
        };
        if let Some(earlier) = &given_back_if_refused {
            self.lock().unplaced.remove(earlier);
        }
        self.note_sandboxes();
        self.follow_moved_terminals();
        self.wake_the_worker();
        let runs = started
            .as_ref()
            .is_ok_and(|started| !started.pending_launch);
        if runs && placed.is_ok() {
            self.continue_conversation(surface.get(), session);
            if self.surfaces.started_again(surface.get()) {
                self.refresh_views(log_events);
            }
        }
        placed.and(started)
    }

    fn show_started(
        &self,
        (surface, workspace): (SurfaceId, Option<paneflow_layout::WorkspaceId>),
        session: &SessionId,
        replaced: Option<SessionId>,
        when_refused: Option<HostWork>,
        log_events: LogEvents<'_>,
    ) -> Result<(), HostError> {
        let launched = self.host.host().sandboxes_of(std::slice::from_ref(session));
        let mut store = self.lock_store();
        let mut core = self.lock();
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
                core.host_work.extend(when_refused);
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
            match trial.apply_for(None, op, self.now_ms()) {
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
                    core.host_work.extend(when_refused);
                    return Err(HostError::SurfaceGone(surface.get()));
                }
            }
        }
        core.unplaced.insert(session.clone());
        drop(core);
        record_launches(&mut trial, &launched);
        let now_in = workspace_of(trial.state(), surface);
        let moved = now_in
            .filter(|_| now_in != workspace)
            .and_then(|workspace| {
                let moved = Effect::Rehome {
                    session: session.clone(),
                    workspace,
                };
                host_work_of(trial.state(), &moved)
            });
        let committed = self.commit(&mut store, &trial);
        let mut core = self.lock();
        core.settle_launch(session);
        if let Err(unsaved) = committed {
            core.host_work.extend(when_refused);
            return Err(unsaved.into());
        }
        let work = moved.into_iter().collect();
        Self::install(&mut core, trial, work, &[], events, log_events);
        Ok(())
    }

    fn give_back(
        &self,
        surface: SurfaceId,
        session: &SessionId,
        replaced: Option<SessionId>,
        log_events: LogEvents<'_>,
    ) {
        let mut store = self.lock_store();
        let mut trial = self.lock().model.clone();
        if !session_in(trial.state(), surface).is_ok_and(|shown| shown.as_ref() == Some(session)) {
            return;
        }
        let published = Published {
            surfaces: &self.surfaces,
            ended: &HashSet::new(),
        };
        let mut events = Vec::new();
        let bind = replaced.map(|session| Op::BindSession { surface, session });
        for op in std::iter::once(Op::UnbindSession { surface }).chain(bind) {
            match trial.apply_for(None, op, self.now_ms()) {
                Ok(applied) => events.extend(published_events(
                    &published,
                    &applied.events,
                    &applied.scopes,
                    applied.revision,
                )),
                Err(error) => log::warn!(
                    "paneflow-serve: surface {} cannot show its earlier session again: {error}",
                    surface.get()
                ),
            }
        }
        if self.commit(&mut store, &trial).is_err() {
            log::warn!(
                "paneflow-serve: surface {} is given back in memory and saved at the next try",
                surface.get()
            );
        }
        Self::install(&mut self.lock(), trial, Vec::new(), &[], events, log_events);
    }

    fn runs_on(&self, session: &SessionId) -> Option<String> {
        self.host
            .host()
            .inspect(session)
            .ok()
            .and_then(|known| known.manifest.launch.host)
    }

    fn misplaced_host(&self, state: &paneflow_layout::State, op: &Op) -> Option<String> {
        op.new_ids().into_iter().find_map(|id| {
            let surface = state.surface(SurfaceId(id))?;
            if self.surfaces.offers_remote(surface) {
                return None;
            }
            let definition = &surface.definition;
            let host = definition.host.as_ref()?;
            let runs_there = definition
                .session
                .as_ref()
                .and_then(|session| self.runs_on(session))
                .is_some_and(|runs_on| runs_on == *host);
            (!runs_there).then(|| {
                format!("surface {id} does not run on {host}: surface.create starts one there")
            })
        })
    }

    pub(crate) fn await_place(&self, session: &SessionId) {
        self.lock().unplaced.insert(session.clone());
    }

    pub(crate) fn give_up_place(&self, session: &SessionId) {
        self.lock().settle_launch(session);
    }

    fn create_session(
        &self,
        link: &mut dyn SessionLink,
        state: &paneflow_layout::State,
        surface: SurfaceId,
        session: SessionId,
        mut inputs: LaunchInputs,
        launch_output: Option<&paneflow_host::stream::LaunchOutput>,
    ) -> Result<(Vec<String>, Option<CreatedSession>), ServeError> {
        let _starting = match self.take_to_start(surface, &session) {
            Ok(starting) => starting,
            Err(HostError::LaunchPending(starting)) if starting == session => {
                return Ok((Vec::new(), None));
            }
            Err(error) => return Err(not_started_in(&error)),
        };
        if let Some(folder) = self.folder_of_its_conversation(surface.get())
            && !asks_for_a_sandbox(inputs.env.as_ref())
        {
            inputs.cwd = Some(folder);
            inputs.confine_to = None;
        }
        let prepared = crate::launcher::prepare(
            &self.home,
            &self.support,
            state,
            surface,
            session.clone(),
            inputs,
        )
        .map_err(|error| launch_refused(&error))?
        .ok_or_else(|| {
            op_refused(
                "launch",
                OpError::NotFound,
                Some(format!("surface {} is not a terminal", surface.get())),
            )
        })?;
        let drawn = state
            .surface(surface)
            .and_then(|known| self.surfaces.drawing(known));
        let far = state
            .surface(surface)
            .and_then(|known| known.definition.host.clone());
        self.lock()
            .launching
            .insert(session.clone(), Instant::now());
        let created = link
            .exists(&session)
            .and_then(|known| {
                if known {
                    Ok(None)
                } else if let Some(host) = &far {
                    Err(LaunchError::Refused(format!(
                        "surface {} ran on {host} and its terminal is gone; create a new one",
                        surface.get()
                    )))
                } else {
                    link.create_with_output(&prepared.request, drawn, launch_output)
                }
            })
            .map_err(|error| launch_refused(&error));
        match created {
            Ok(created) => {
                if created.is_some() {
                    self.continue_conversation(surface.get(), &session);
                }
                Ok((prepared.notices, created))
            }
            Err(error) => {
                self.lock().launching.remove(&session);
                Err(error)
            }
        }
    }

    pub(crate) fn drawings_without_a_record(&self) -> Vec<SurfaceId> {
        let drawings: Vec<(SurfaceId, Option<SessionId>)> = self
            .lock()
            .model
            .state()
            .surfaces()
            .filter(|surface| {
                surface.has_session() && !surface.is_terminal() && surface.definition.host.is_none()
            })
            .map(|surface| (surface.id, surface.session().cloned()))
            .collect();
        drawings
            .into_iter()
            .filter(|(_, session)| {
                session
                    .as_ref()
                    .is_none_or(|session| self.host.host().inspect(session).is_err())
            })
            .map(|(surface, _)| surface)
            .collect()
    }

    pub(crate) fn start_drawing(
        &self,
        surface: SurfaceId,
        log_events: LogEvents<'_>,
    ) -> Result<(), ServeError> {
        let state = self.lock().model.state().clone();
        let Some(Launch { named, inputs, .. }) = launches_of(&state, &[surface]).pop() else {
            return Ok(());
        };
        let binds = named.is_none();
        let session = named.unwrap_or_default();
        let mut link = self
            .starter
            .connect()
            .map_err(|error| launch_refused(&error))?;
        self.lock().unplaced.insert(session.clone());
        let created = self.create_session(
            link.as_mut(),
            &state,
            surface,
            session.clone(),
            inputs,
            None,
        );
        if created.is_err() || !binds {
            self.lock().settle_launch(&session);
            self.wake_the_worker();
            return created.map(drop);
        }
        let place = (surface, workspace_of(&state, surface));
        let stopped = Some(HostWork::Stop(session.clone()));
        let shown = self.show_started(place, &session, None, stopped, log_events);
        self.wake_the_worker();
        shown.map_err(|error| not_started_in(&error))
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
            known.has_session()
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
        let (notices, _) =
            self.create_session(link.as_mut(), &state, surface, session, inputs, None)?;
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
        let set_aside = self.layouts_set_aside().map_err(|error| {
            ServeError::internal(format!("cannot list the layouts set aside: {error}"))
        })?;
        let lost: Vec<&SetAside> = set_aside
            .iter()
            .filter(|aside| aside.holds_a_lost_part)
            .collect();
        if !lost.is_empty() {
            for aside in lost {
                log::warn!(
                    "paneflow-serve: no terminal is cleaned up until {} is moved away: it holds a part of the layout that could not be read",
                    aside.kept.display()
                );
            }
            return Ok(Swept::default());
        }
        let mut spared = HashSet::new();
        for aside in set_aside {
            match sessions_named_in(&aside.kept) {
                Ok(named) => spared.extend(named),
                Err(error) => {
                    log::warn!(
                        "paneflow-serve: no terminal is cleaned up while {} cannot be read: {error}",
                        aside.kept.display()
                    );
                    return Ok(Swept::default());
                }
            }
            spared.extend(aside.sessions_then.into_iter().flatten());
        }
        let listed: Vec<ListedRecord> = rows
            .into_iter()
            .filter(|row| !spared.contains(&row.session))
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
            let held = core.sessions_to_keep();
            let sweep_live =
                params.live && core.live_sweep_due && !matches!(core.origin, Origin::Unreadable(_));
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

    pub(crate) fn may_have_lost_a_part(&self) -> bool {
        self.layouts_set_aside()
            .map_or(true, |set_aside| !set_aside.is_empty())
    }

    fn layouts_set_aside(&self) -> std::io::Result<Vec<SetAside>> {
        with_the_files_found(&self.home, &self.set_aside)
    }

    fn sessions_of(&self, set_aside: Vec<SetAside>) -> Vec<(PathBuf, Vec<SessionId>)> {
        let shown = layout_sessions(self.lock().model.state());
        set_aside
            .into_iter()
            .map(|aside| {
                let mut sessions = sessions_named_in(&aside.kept).unwrap_or_default();
                sessions.extend(aside.sessions_then.into_iter().flatten());
                sessions.retain(|session| !shown.contains(session));
                (aside.kept, sessions.into_iter().collect())
            })
            .collect()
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
        let mut store = self.lock_store();
        let core = self.lock();
        if connection != ConnectionId::INTERNAL && !core.attached.contains_key(&connection) {
            return Err(refused(
                NOT_ATTACHED,
                "layout.adopt needs a connection attached with layout.attach",
            ));
        }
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
        let before = core.model.state().clone();
        snapshot.state.keep_detached_of(&before);
        let previous = session_sessions(&core.model);
        let revision = (core.model.revision() + 1).max(snapshot.revision);
        let mut adopted = core.model.clone();
        drop(core);
        let events = adopted.restore(Snapshot {
            revision,
            ..snapshot
        });
        let kept = session_sessions(&adopted);
        let mut gone: Vec<SessionId> = previous.difference(&kept).cloned().collect();
        gone.sort_by_key(ToString::to_string);
        let work = gone.into_iter().map(HostWork::Stop).collect();
        let scopes: Vec<EventScope> = events
            .iter()
            .map(|event| event.scope(&before, adopted.state()))
            .collect();
        let published = published_events(
            &Published {
                surfaces: &self.surfaces,
                ended: &ended,
            },
            &events,
            &scopes,
            revision,
        );
        self.commit(&mut store, &adopted)
            .map_err(Unsaved::refusal)?;
        let mut core = self.lock();
        core.live_sweep_due = true;
        let published = Self::install(&mut core, adopted, work, &[], published, &|_| {});
        drop(core);
        drop(store);
        self.wake_the_worker();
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
            held_layers,
            ..
        } = core;
        held_layers.retain(|layer, _| model.state().find_layer(*layer).is_some());
        let shown = with_the_held_layers(model.state(), held_layers);
        views.refresh(&shown, surfaces).events()
    }

    pub fn refresh_views(&self, log_events: LogEvents<'_>) {
        let mut core = self.lock();
        let events = Self::settle_views(&mut core);
        log_events(&events);
    }

    pub fn surface_ids(&self, surface: SurfaceId) -> Option<EventIds> {
        surface_ids(self.lock().model.state(), surface)
    }

    pub fn type_without_a_session(&self, surface: SurfaceId) -> Option<(u64, String)> {
        let core = self.lock();
        let state = core.model.state();
        let held = state
            .surface(surface)
            .filter(|held| held.session().is_none())?;
        let workspace = state.workspace_of_surface(surface)?;
        Some((workspace.id.get(), held.type_name().to_string()))
    }

    pub fn surfaces_without_a_process(&self) -> Vec<WantedSurface> {
        let core = self.lock();
        let state = core.model.state();
        let shown = state.surfaces().map(|surface| (surface, false));
        let held = core.model.undo_history().surfaces();
        shown
            .chain(held.map(|surface| (surface, true)))
            .filter(|(surface, _)| !self.surfaces.is_process(surface.type_name()))
            .map(|(surface, held)| WantedSurface {
                surface: surface.id.get(),
                definition: surface.definition.clone(),
                ids: surface_ids(state, surface.id).unwrap_or_else(|| EventIds {
                    surface_id: Some(surface.id.get()),
                    ..EventIds::default()
                }),
                held,
            })
            .collect()
    }

    pub(crate) fn drawing_of(&self, session: &SessionId) -> Option<DrawnProgram> {
        let core = self.lock();
        let (surface, _) =
            shown_terminals(core.model.state()).find(|(_, shown)| *shown == session)?;
        self.surfaces.drawing(surface)
    }

    pub(crate) fn shell_to_reopen(
        &self,
        session: &SessionId,
        ran: &SessionLaunch,
    ) -> Option<SessionLaunch> {
        let definition = {
            let core = self.lock();
            let (surface, _) =
                shown_terminals(core.model.state()).find(|(_, shown)| *shown == session)?;
            surface.definition.clone()
        };
        crate::launcher::shell_to_reopen(&self.home, &definition, ran)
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
        let events = Self::settle_views(&mut core);
        let id = paneflow_layout::WorkspaceId(workspace_id);
        let shown = with_the_held_layers(core.model.state(), &core.held_layers);
        let view = shown.workspace(id).and_then(|workspace| {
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

    pub(crate) fn owners_of_surfaces(
        &self,
        surfaces: impl IntoIterator<Item = SurfaceId>,
    ) -> HashMap<SurfaceId, String> {
        let core = self.lock();
        surfaces
            .into_iter()
            .filter_map(|id| {
                let session = core.model.state().surface(id)?.session()?;
                Some((id, core.views.owner_of(session)?))
            })
            .collect()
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
        let _turn = self.lock_store();
        self.lock().model.forget_sessions(&ended);
    }

    pub fn apply_batch<'a>(
        &self,
        requester: impl Into<Requester<'a>>,
        ops: Vec<Value>,
        log_events: LogEvents<'_>,
    ) -> Result<BatchOutcome, ServeError> {
        if ops.is_empty() {
            return Err(invalid_params("ops must hold at least one layout op"));
        }
        if ops.iter().any(|op| op_kind(op) == "undo_close") {
            self.forget_ended_holds();
        }
        let layers = placed_layers(&ops);
        let mut ahead = LaunchesAhead::default();
        let committed = self.commit_batch(requester.into(), ops, &mut ahead, log_events);
        if committed.is_err() {
            self.show_the_saved_places(&layers, log_events);
        }
        self.finish_change(ahead);
        committed
    }

    fn commit_batch(
        &self,
        requester: Requester<'_>,
        ops: Vec<Value>,
        ahead: &mut LaunchesAhead,
        log_events: LogEvents<'_>,
    ) -> Result<BatchOutcome, ServeError> {
        let layers = placed_layers(&ops);
        let kinds: Vec<String> = ops.iter().map(op_kind).collect();
        let ended = self.ended_before(kinds.iter().map(String::as_str));
        let published = Published {
            surfaces: &self.surfaces,
            ended: &ended,
        };
        let source = self.lock().model.ids();
        let (ops, assigned) = resolve_batch(ops, || source.allocate())?;
        *ahead = self.knowing_the_bound_sessions(ops.iter().map(|resolved| &resolved.op));
        let (mut store, mut trial, now_ms) = loop {
            let store = self.lock_store();
            if store.is_none() {
                return Err(Unsaved::Closed.refusal());
            }
            let now_ms = self.now_ms();
            let trial = try_batch(&self.lock(), requester, &ops, &assigned, now_ms)?;
            let unattempted = ahead.unattempted(&trial.launches);
            if unattempted.is_empty() {
                break (store, trial, now_ms);
            }
            drop(store);
            self.start_ahead(trial.model.state(), unattempted, ahead, None)?;
        };
        let mut events = Vec::new();
        let mut work = Vec::new();
        for applied in &trial.applied {
            let effects = applied.effects.iter();
            work.extend(effects.filter_map(|effect| host_work_of(trial.model.state(), effect)));
            events.extend(published_events(
                &published,
                &applied.events,
                &applied.scopes,
                applied.revision,
            ));
        }
        let mut bound =
            Self::bind_ahead(&mut trial.model, &published, &trial.launches, ahead, now_ms);
        work.append(&mut bound.work);
        events.append(&mut bound.events);
        let closed = ops.iter().map(|resolved| &resolved.op);
        if let Err(unsaved) = self.commit_ops(&mut store, &trial.model, closed) {
            ahead.started.append(&mut bound.placed);
            return Err(unsaved.refusal());
        }
        let mut core = self.lock();
        core.held_layers.retain(|layer, _| !layers.contains(layer));
        let events = Self::install(
            &mut core,
            trial.model,
            work,
            &bound.placed,
            events,
            log_events,
        );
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
            returned: trial.applied.iter().filter_map(returned).collect(),
            transferred: trial
                .applied
                .iter()
                .flat_map(|applied| applied.outcome.transferred.iter().cloned())
                .collect(),
            events,
            to_type,
            launch_error,
        })
    }

    pub fn status(&self) -> Value {
        let set_aside: Vec<Value> = self
            .sessions_of(self.layouts_set_aside().unwrap_or_default())
            .into_iter()
            .map(|(path, sessions)| json!({"path": path, "sessions": sessions}))
            .collect();
        let core = self.lock();
        json!({
            "set_aside": set_aside,
            "revision": core.model.revision(),
            "epoch": self.epoch,
            "attached": core.attached.values().collect::<Vec<_>>(),
            "lease_calls": self.lease_calls.load(std::sync::atomic::Ordering::Relaxed),
            "adopt_calls": self.adopt_calls.load(std::sync::atomic::Ordering::Relaxed),
            "loaded": match &core.origin {
                Origin::Missing => "missing".to_string(),
                Origin::Imported { version } => format!("imported from version {version}"),
                Origin::Read => "read".to_string(),
                Origin::Unreadable(cause) => format!("unreadable: {cause}"),
            },
            "pending_write": core.write_failure.is_some(),
            "written_revision": core.written_revision,
            "writes": core.writes,
            "write_error": core.write_failure,
        })
    }

    fn record_sandboxes(&self) -> Result<(), Unsaved> {
        let shown: Vec<SessionId> = shown_terminals(self.lock().model.state())
            .map(|(_, session)| session.clone())
            .collect();
        let launched = self.host.host().sandboxes_of(&shown);
        if launched.is_empty() {
            return Ok(());
        }
        let mut store = self.lock_store();
        let mut trial = self.lock().model.clone();
        if store.is_none() || !record_launches(&mut trial, &launched) {
            return Ok(());
        }
        self.commit(&mut store, &trial)?;
        self.lock().model = trial;
        Ok(())
    }

    pub fn saved_status(&self) -> Value {
        let core = self.lock();
        json!({
            "notices": core.notices,
            "limits": core.model.limits(),
            "shown": core.notices_shown,
            "write_error": core.write_failure,
        })
    }

    pub fn note_notices_shown(&self) {
        {
            let mut core = self.lock();
            if core.notices.is_empty() || std::mem::replace(&mut core.notices_shown, true) {
                return;
            }
        }
        if let Some(store) = self.lock_store().as_mut()
            && let Err(error) = store.forget_notices()
        {
            log::warn!("paneflow-serve: a notice about the layout will show again: {error}");
        }
    }

    #[cfg(test)]
    pub(crate) fn is_closed(&self) -> bool {
        self.lock_store().is_none()
    }

    fn lock_store(&self) -> MutexGuard<'_, Option<StateStore>> {
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn commit(&self, store: &mut Option<StateStore>, model: &Model) -> Result<(), Unsaved> {
        self.commit_ops(store, model, [])
    }

    fn commit_ops<'a>(
        &self,
        store: &mut Option<StateStore>,
        model: &Model,
        ops: impl IntoIterator<Item = &'a Op>,
    ) -> Result<(), Unsaved> {
        let store = store.as_mut().ok_or(Unsaved::Closed)?;
        let closed_by_name: Vec<paneflow_layout::WorkspaceId> = ops
            .into_iter()
            .filter_map(|op| match op {
                Op::CloseWorkspace { workspace, .. } => Some(*workspace),
                _ => None,
            })
            .collect();
        {
            let mut core = self.lock();
            let Core {
                model: before,
                closed_worktrees,
                ..
            } = &mut *core;
            closed_worktrees.note_those_of_workspaces_gone(
                before.state(),
                model.state(),
                &closed_by_name,
            );
            self.save_closed_worktrees(&mut core);
        }
        let outcome = store.save(model.state(), model.next_id(), model.revision());
        let mut core = self.lock();
        match outcome {
            Ok(()) => {
                core.written_revision = Some(model.revision());
                core.writes += 1;
                core.write_failure = None;
                core.retry_at = None;
                core.logged_causes.clear();
                Ok(())
            }
            Err(error) => {
                if core.logged_causes.insert(error.clone()) {
                    log::warn!("paneflow-serve: cannot save the layout: {error}");
                }
                core.write_failure = Some(error.clone());
                core.retry_at = Some(Instant::now() + SAVE_RETRY);
                core.closed_worktrees.forget_those_ahead();
                self.save_closed_worktrees(&mut core);
                Err(Unsaved::Failed(error))
            }
        }
    }

    fn save_again(&self) {
        let mut store = self.lock_store();
        let model = self.lock().model.clone();
        if self.commit(&mut store, &model).is_ok() {
            log::info!("paneflow-serve: the layout can be saved again");
        }
    }

    pub(crate) fn checkpoint(&self) -> Result<(), String> {
        match self.record_sandboxes() {
            Err(Unsaved::Failed(error)) => Err(format!("cannot save the layout: {error}")),
            Ok(()) | Err(Unsaved::Closed) => Ok(()),
        }
    }

    pub(crate) fn stop_background_work(&self) {
        self.lock().closed = true;
        self.wake_the_worker();
    }

    pub fn close(&self) {
        if let Err(error) = self.checkpoint() {
            log::warn!("paneflow-serve: {error}");
        }
        let mut store = self.lock_store();
        let mut core = self.lock();
        let held = core.model.held_sessions();
        if !held.is_empty() {
            let sessions: Vec<_> = held.iter().map(ToString::to_string).collect();
            log::info!(
                "paneflow-serve: {} closed program(s) could still come back with an undo and end with the server: {}",
                sessions.len(),
                sessions.join(", ")
            );
        }
        core.closed = true;
        drop(core);
        store.take();
        drop(store);
        self.wake_the_worker();
    }

    fn run_host_work(&self, work: Vec<HostWork>) {
        let mut stops = Vec::new();
        let mut moves = Vec::new();
        for item in work {
            match item {
                HostWork::Stop(session) => stops.push((session, None)),
                HostWork::StopAndKeepRecord(session) => {
                    if let Err(error) = self.host.host().stop_and_keep_record(&session) {
                        log::warn!("paneflow-serve: cannot stop session {session}: {error}");
                    }
                }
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

    fn next_deadline(&self, core: &Core) -> Duration {
        let retry = core
            .retry_at
            .map(|at| at.saturating_duration_since(Instant::now()));
        let now = self.now_ms();
        let hold = core
            .model
            .undo_history()
            .next_deadline_ms()
            .map(|until| Duration::from_millis(until.saturating_sub(now)));
        [retry, hold]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(IDLE_WAKE)
            .min(IDLE_WAKE)
    }

    fn stop_expired_holds(&self) {
        let _turn = self.lock_store();
        let mut core = self.lock();
        let held = core.model.undo_history().len();
        let expired = core.model.expire_holds(self.now_ms());
        self.free(&mut core, held, &expired);
    }

    fn run(&self) {
        let mut sandboxes_read = Instant::now();
        loop {
            let retry_due = {
                let mut core = self.lock();
                loop {
                    if core.closed {
                        return;
                    }
                    let wait = self.next_deadline(&core);
                    let folder_due = sandboxes_read.elapsed() >= IDLE_WAKE
                        && awaits_its_sandbox_folder(core.model.state());
                    if wait.is_zero() || folder_due || core.freed || !core.host_work.is_empty() {
                        break core.retry_at.is_some_and(|at| at <= Instant::now());
                    }
                    core = self
                        .wake
                        .wait_timeout(core, wait)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
            };
            self.stop_expired_holds();
            if self.record_sandboxes().is_ok() && retry_due {
                self.save_again();
            }
            sandboxes_read = Instant::now();
            let (work, freed) = {
                let mut core = self.lock();
                let work: Vec<HostWork> = core.host_work.drain(..).collect();
                (work, std::mem::take(&mut core.freed))
            };
            if freed && let Some(settle) = self.on_freed.get() {
                settle();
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
            _: Option<DrawnProgram>,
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
        let authority = Arc::new(
            LayoutAuthority::open_with(
                home.path(),
                crate::core::Core::new(crate::test_host::host(home.path())),
                "epoch".to_string(),
                LaunchSupport::default(),
                Arc::new(starter.clone()),
                Arc::new(Surfaces::with(Vec::new())),
                Limits::default(),
            )
            .expect("the layout opens"),
        );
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

    struct Lab {
        home: tempfile::TempDir,
        host: Arc<paneflow_host::SessionHost>,
        running: crate::worker::RunningWorker,
    }

    impl Lab {
        fn open() -> Self {
            let home = tempfile::tempdir().expect("a temporary home");
            let host = crate::test_host::host(home.path());
            let running = crate::worker::open_with_build_id(
                &host,
                "test-build".to_string(),
                crate::worker::Launching::default(),
            )
            .expect("the worker opens");
            assert!(host.serve_worker_lane(running.control_lane()));
            Self {
                home,
                host,
                running,
            }
        }

        fn layout(&self) -> &LayoutAuthority {
            &self.running.worker().layout
        }

        fn refuse_writes(&self, refused: bool) {
            let store = self.layout().lock_store();
            store
                .as_ref()
                .expect("an open store")
                .refuse_writes(refused);
        }

        fn apply(&self, op: Value) -> Result<ApplyOutcome, ServeError> {
            let internal = ConnectionId::INTERNAL;
            self.layout().apply(internal, op, None, &|events| {
                assert!(!events.is_empty());
            })
        }

        fn create(&self, title: &str, root: Value) -> Result<ApplyOutcome, ServeError> {
            let [workspace, tab] = std::array::from_fn(|_| self.layout().reserve_id());
            self.apply(
                json!({"op": "create_workspace", "select": true, "workspace": {
                "id": workspace, "title": title, "cwd": self.home.path(), "active_tab": 0,
                "custom_buttons": [], "managed_worktrees": [],
                "tabs": [{"id": tab, "root": root}]}}),
            )
        }

        fn new_pane(&self) -> (u64, u64, Value) {
            let [pane, surface] = std::array::from_fn(|_| self.layout().reserve_id());
            let node = json!({"id": pane, "active": 0, "surfaces": [
                {"id": surface, "definition": {"surface_type": "terminal"}}]});
            (pane, surface, node)
        }

        fn live(&self) -> Vec<SessionId> {
            let known = self.host.list(None).into_iter();
            known
                .filter(|summary| summary.live)
                .map(|summary| summary.manifest.session)
                .collect()
        }

        fn wait_until(&self, what: &str, holds: impl Fn() -> bool) {
            let deadline = Instant::now() + Duration::from_secs(60);
            while !holds() {
                assert!(Instant::now() < deadline, "{what}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    fn titles(state: &paneflow_layout::State) -> Vec<String> {
        let workspaces = state.workspaces.iter();
        workspaces
            .map(|workspace| workspace.title.clone())
            .collect()
    }

    fn not_saved<T>(outcome: Result<T, ServeError>) {
        let refused = outcome.err().expect("an unsaved change is refused");
        let data = refused.data.expect("a reason");
        assert_eq!(data["reason"], NOT_SAVED, "{}", refused.message);
        assert!(refused.message.contains("readonly"), "{}", refused.message);
    }

    #[test]
    fn a_change_that_cannot_be_saved_is_refused_and_changes_nothing() {
        let lab = Lab::open();
        assert!(lab.create("saved", Value::Null).is_ok());
        let before = lab.layout().snapshot();
        lab.refuse_writes(true);
        not_saved(lab.create("refused", Value::Null));
        not_saved(lab.layout().apply_batch(
            ConnectionId::INTERNAL,
            vec![json!({"op": "rename_workspace", "title": "refused",
                "workspace": before.state.workspaces[0].id})],
            &|_| panic!("nothing happened"),
        ));
        let mut emptied = before.clone();
        emptied.state.workspaces.clear();
        not_saved(
            lab.layout()
                .adopt(ConnectionId::INTERNAL, snapshot_value(&emptied), u64::MAX),
        );
        assert_eq!(lab.layout().snapshot(), before);
        assert!(lab.layout().saved_status()["write_error"].is_string());
        assert!(
            lab.host.shut_down(true, true).is_ok(),
            "every confirmed change is on the disk"
        );
        lab.running.stop();
        let reopened = crate::state_store::open(lab.home.path()).expect("the layout reopens");
        assert_eq!(*reopened.model.state(), before.state);
    }

    #[test]
    fn a_save_that_failed_is_tried_again_until_the_disk_takes_it() {
        let lab = Lab::open();
        lab.refuse_writes(true);
        not_saved(lab.create("refused", Value::Null));
        let failed_at = lab.layout().lock().retry_at;
        lab.wait_until("the save is never tried again", || {
            let core = lab.layout().lock();
            core.write_failure.is_some() && core.retry_at > failed_at
        });
        lab.refuse_writes(false);
        lab.wait_until("the failure stays after a save", || {
            lab.layout().saved_status()["write_error"].is_null()
        });
        assert!(lab.create("saved", Value::Null).is_ok());
        lab.running.stop();
    }

    #[test]
    fn a_change_that_cannot_be_saved_ends_no_program_and_leaves_none_behind() {
        let lab = Lab::open();
        let (pane, surface, mut root) = lab.new_pane();
        root["kind"] = json!("pane");
        let created = lab.create("programs", root).expect("a terminal starts");
        assert!(created.launch_error.is_none());
        let shown = lab.live();
        assert_eq!(shown.len(), 1);
        let before = lab.layout().snapshot();
        lab.refuse_writes(true);

        let split = || {
            let (_, _, added) = lab.new_pane();
            json!({"op": "split", "target": pane, "direction": "horizontal", "edge": "after",
                "pane": added, "focus": true})
        };
        not_saved(lab.apply(split()));
        not_saved(lab.apply(json!({"op": "close_surface", "surface": surface})));
        let workspace = before.state.workspaces[0].id;
        not_saved(
            lab.apply(json!({"op": "close_workspace", "workspace": workspace, "focus": true})),
        );
        let started = SessionId::new();
        let host = &lab.host;
        let ended = shown[0].clone();
        lab.wait_until("a refused split leaves its program running", || {
            lab.live() == shown
        });
        assert_eq!(lab.layout().snapshot(), before);

        host.stop(&ended, None).expect("the shown program stops");
        let replaced = lab.layout().start_in_surface(
            SurfaceId(surface),
            &started,
            &mut || {
                host.create(CreateSession {
                    session: Some(started.clone()),
                    ..CreateSession::default()
                })
            },
            &|_| panic!("nothing happened"),
        );
        assert!(
            matches!(replaced, Err(HostError::LayoutNotSaved(_))),
            "{replaced:?}"
        );
        lab.wait_until("a refused replacement leaves its program running", || {
            lab.live().is_empty()
        });
        assert_eq!(lab.layout().snapshot(), before);
        assert!(lab.layout().lock().unplaced.is_empty());

        lab.refuse_writes(false);
        assert!(lab.apply(split()).is_ok());
        assert_eq!(lab.live().len(), 1);
        lab.running.stop();
    }

    #[test]
    fn an_undo_that_cannot_be_saved_stays_possible_and_keeps_its_program() {
        let lab = Lab::open();
        let (_, _, mut root) = lab.new_pane();
        root["kind"] = json!("pane");
        lab.create("programs", root).expect("a terminal starts");
        let shown = lab.live();
        let state = lab.layout().snapshot().state;
        let workspace = state.workspaces[0].id;
        let tab = state.workspaces[0].tabs[0].id;
        let window = ConnectionId(7);
        lab.layout().arrive(window);
        let apply_for = |requester, op| lab.layout().apply(requester, op, None, &|_| {});
        let apply = |op: Value| apply_for(window, op);
        let another = lab.layout().reserve_id();
        apply_for(
            ConnectionId::INTERNAL,
            json!({"op": "open_tab", "workspace": workspace, "fill_empty_active": false,
            "tab": {"id": another, "root": null}}),
        )
        .expect("a second tab");
        apply(json!({"op": "close_tab", "tab": tab, "undoable_for_secs": 600}))
            .expect("a closed tab");
        let closed = lab.layout().snapshot();
        let held = || lab.layout().lock().model.held_sessions();
        assert_eq!(held(), shown);

        lab.refuse_writes(true);
        not_saved(apply(json!({"op": "undo_close", "tab": tab})));
        not_saved(lab.layout().apply_batch(
            window,
            vec![
                json!({"op": "undo_close", "tab": tab}),
                json!({"op": "rename_workspace", "workspace": workspace, "title": "refused"}),
            ],
            &|_| panic!("nothing happened"),
        ));
        assert_eq!(lab.layout().snapshot(), closed);
        assert_eq!(held(), shown);
        assert_eq!(lab.live(), shown, "the closed program still runs");

        lab.refuse_writes(false);
        apply(json!({"op": "undo_close", "tab": tab})).expect("the undo is saved");
        let undone = lab.layout().snapshot().state;
        assert_eq!(layout_sessions(&undone), shown.iter().cloned().collect());
        assert_eq!(lab.live(), shown, "the same program is back");
        lab.running.stop();
        let reopened = crate::state_store::open(lab.home.path()).expect("the layout reopens");
        assert_eq!(*reopened.model.state(), undone);
    }

    fn an_ended_program_no_surface_shows(lab: &Lab) -> (SurfaceId, SessionId) {
        let (_, surface, mut root) = lab.new_pane();
        root["kind"] = json!("pane");
        lab.create("programs", root).expect("a terminal starts");
        let session = lab.live().remove(0);
        lab.host.stop(&session, None).expect("the program stops");
        lab.wait_until("the final output is in the record", || {
            let known = lab.host.inspect(&session).expect("the ended session");
            known.manifest.final_output.is_some()
        });
        lab.apply(json!({"op": "unbind_session", "surface": surface}))
            .expect("the surface lets go");
        (SurfaceId(surface), session)
    }

    #[test]
    fn a_restart_that_cannot_be_saved_leaves_the_ended_session_untouched() {
        let lab = Lab::open();
        let (surface, session) = an_ended_program_no_surface_shows(&lab);
        let record = || {
            lab.host
                .inspect(&session)
                .map(|known| known.manifest)
                .expect("the record of the ended session")
        };
        let before = record();
        let layout = lab.layout().snapshot();
        let restart = |refused: bool| {
            lab.refuse_writes(refused);
            lab.layout().start_in_surface(
                surface,
                &session,
                &mut || lab.host.restart(&session, None),
                &|_| {},
            )
        };
        let error = restart(true).expect_err("an unsaved restart is refused");
        assert!(error.to_string().contains("nothing was changed"), "{error}");
        lab.layout().run_host_work(Vec::new());
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(record(), before);
        assert_eq!(lab.layout().snapshot(), layout);
        assert_eq!(lab.live(), []);

        restart(false).expect("the restart is saved");
        assert_eq!(lab.live(), std::slice::from_ref(&session));
        let after = lab.layout().snapshot().state;
        assert_eq!(layout_sessions(&after), HashSet::from([session]));
    }

    #[test]
    fn an_ended_session_whose_surface_lets_go_during_its_restart_keeps_its_record() {
        let lab = Lab::open();
        let (surface, session) = an_ended_program_no_surface_shows(&lab);
        let refused = lab.layout().start_in_surface(
            surface,
            &session,
            &mut || {
                let started = lab.host.restart(&session, None);
                let unbind = json!({"op": "unbind_session", "surface": surface});
                lab.layout()
                    .apply(ConnectionId::INTERNAL, unbind, None, &|_| {})
                    .expect("the surface lets go again");
                lab.refuse_writes(true);
                started
            },
            &|_| {},
        );
        assert!(refused.is_err());
        lab.wait_until("the program of a refused restart ends", || {
            lab.live().is_empty()
        });
        std::thread::sleep(Duration::from_millis(500));
        lab.host.inspect(&session).expect("the record stays");
    }

    #[test]
    fn a_refused_restart_loses_neither_session_to_a_cleanup_while_it_runs() {
        let lab = Lab::open();
        let (surface, session) = an_ended_program_no_surface_shows(&lab);
        let start = |session: &SessionId, start: &mut dyn FnMut() -> _| {
            lab.layout()
                .start_in_surface(surface, session, start, &|_| {})
        };
        let shown = SessionId::new();
        let request = paneflow_host::CreateSession {
            session: Some(shown.clone()),
            cwd: Some(lab.home.path().display().to_string()),
            ..paneflow_host::CreateSession::default()
        };
        start(&shown, &mut || lab.host.create(request.clone())).expect("the program starts");
        lab.host.stop(&shown, None).expect("the program stops");
        let refused = start(&session, &mut || {
            let params = serde_json::from_value(json!({"live": true})).expect("sweep params");
            let swept = lab.layout().sweep(ConnectionId::INTERNAL, true, params);
            assert!(swept.is_ok_and(|swept| swept.forgotten.is_empty()));
            Err(HostError::ShuttingDown)
        });
        assert!(refused.is_err());
        lab.host.inspect(&shown).expect("the shown record stays");
        lab.host.inspect(&session).expect("the other record stays");
        let state = lab.layout().snapshot().state;
        assert_eq!(layout_sessions(&state), HashSet::from([shown]));
    }

    #[test]
    fn a_restart_the_host_refuses_gives_the_surface_back_even_when_that_is_saved_later() {
        let lab = Lab::open();
        let (surface, session) = an_ended_program_no_surface_shows(&lab);
        let before = lab.layout().snapshot().state;
        let refused = lab.layout().start_in_surface(
            surface,
            &session,
            &mut || {
                lab.refuse_writes(true);
                Err(HostError::ShuttingDown)
            },
            &|_| {},
        );
        assert!(matches!(refused, Err(HostError::ShuttingDown)));
        assert_eq!(lab.layout().snapshot().state, before);
        lab.refuse_writes(false);
        lab.wait_until("the layout is saved again", || {
            lab.layout().lock().write_failure.is_none()
        });
        lab.host.inspect(&session).expect("the record stays");
        lab.running.stop();
        let reopened = crate::state_store::open(lab.home.path()).expect("the layout reopens");
        assert_eq!(*reopened.model.state(), before);
    }

    #[test]
    fn a_detached_terminal_and_its_place_are_saved_whole_or_refused() {
        let lab = Lab::open();
        let (_, surface, mut root) = lab.new_pane();
        root["kind"] = json!("pane");
        lab.create("programs", root).expect("a terminal starts");
        let workspace = lab.layout().snapshot().state.workspaces[0].id;
        let [created, tab, slot] = std::array::from_fn(|_| lab.layout().reserve_id());
        let create = json!({"op": "create_detached", "workspace": workspace,
            "surface": {"id": created, "definition": {"surface_type": "terminal"}}});
        let detach = json!({"op": "detach_surface", "surface": surface});
        let place = json!({"op": "place_surface", "surface": surface, "focus": true, "place": {
            "at": "new_tab", "workspace": workspace, "tab": tab, "slot": slot}});
        for op in [create, detach, place] {
            let before = lab.layout().snapshot();
            let live = lab.live();
            lab.refuse_writes(true);
            not_saved(lab.apply(op.clone()));
            assert_eq!(lab.layout().snapshot(), before, "{op}");
            lab.wait_until("no program of a refused change stays", || {
                lab.live() == live
            });
            lab.refuse_writes(false);
            lab.apply(op).expect("the change is saved");
        }
        let after = lab.layout().snapshot().state;
        assert_eq!(after.workspaces[0].detached.len(), 1);
        assert_eq!(lab.live().len(), 2);
        lab.running.stop();
        let reopened = crate::state_store::open(lab.home.path()).expect("the layout reopens");
        assert_eq!(*reopened.model.state(), after);
    }

    #[test]
    fn a_batch_that_cannot_be_saved_keeps_none_of_its_parts() {
        let lab = Lab::open();
        let (pane, surface, mut root) = lab.new_pane();
        root["kind"] = json!("pane");
        lab.create("programs", root).expect("a terminal starts");
        let before = lab.layout().snapshot();
        let shown = lab.live();
        let [split, added] = [PLACEHOLDER_FLOOR, PLACEHOLDER_FLOOR + 1];
        let batch = || {
            lab.layout().apply_batch(
                ConnectionId::INTERNAL,
                vec![
                    json!({"op": "split", "target": pane, "direction": "vertical",
                        "edge": "after", "focus": true, "pane": {"id": split, "active": 0,
                        "surfaces": [{"id": added, "definition": {"surface_type": "terminal"}}]}}),
                    json!({"op": "close_surface", "surface": surface}),
                ],
                &|events| assert!(!events.is_empty()),
            )
        };
        lab.refuse_writes(true);
        not_saved(batch());
        assert_eq!(lab.layout().snapshot(), before);
        lab.wait_until("the program of a refused split goes on", || {
            lab.live() == shown
        });

        lab.refuse_writes(false);
        let saved = batch().map_err(|error| error.message);
        assert!(saved.is_ok_and(|saved| saved.launch_error.is_none()));
        let after = lab.layout().snapshot().state;
        let now_shown = layout_sessions(&after);
        assert_eq!(now_shown.len(), 1);
        assert!(!now_shown.contains(&shown[0]));
        lab.running.stop();
        let reopened = crate::state_store::open(lab.home.path()).expect("the layout reopens");
        assert_eq!(*reopened.model.state(), after);
    }

    #[test]
    fn a_stop_keeps_every_change_it_confirmed_and_refuses_the_others() {
        let lab = Lab::open();
        assert!(lab.create("n0", Value::Null).is_ok());
        let workspace = lab.layout().snapshot().state.workspaces[0].id;
        let worker = Arc::clone(lab.running.worker());
        let (first, begun) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || {
            for number in 1_u64.. {
                let renamed = worker.layout.apply(
                    ConnectionId::INTERNAL,
                    json!({"op": "rename_workspace", "workspace": workspace,
                        "title": format!("n{number}")}),
                    None,
                    &|_| {},
                );
                match renamed {
                    Ok(_) if number == 3 => first.send(()).expect("the test waits"),
                    Ok(_) if number > 100_000 => return (number, None),
                    Ok(_) => {}
                    Err(refused) => return (number - 1, Some(refused)),
                }
            }
            unreachable!("the numbers never run out")
        });
        begun.recv().expect("changes are confirmed");
        let Lab { home, running, .. } = lab;
        running.stop();
        let (confirmed, refused) = writer.join().expect("the writer ends");
        let reopened = crate::state_store::open(home.path()).expect("the layout reopens");
        assert_eq!(titles(reopened.model.state()), [format!("n{confirmed}")]);
        let refused = refused.expect("a stopped server refuses changes");
        assert_eq!(refused.data, Some(json!({"reason": SHUTTING_DOWN})));
    }

    #[test]
    fn a_drop_that_cannot_be_saved_shows_the_saved_place_again() {
        let lab = Lab::open();
        let (_, _, mut root) = lab.new_pane();
        root["kind"] = json!("pane");
        lab.create("floats", root).expect("a workspace");
        let first = lab.layout().snapshot().state.workspaces[0].tabs[0].focused;
        let (second, _, added) = lab.new_pane();
        lab.apply(
            json!({"op": "split", "target": first, "direction": "vertical",
            "edge": "after", "pane": added, "focus": true}),
        )
        .expect("a second pane");
        let saved = json!({"x": 0.25, "y": 0.25, "width": 0.5, "height": 0.5});
        lab.apply(json!({"op": "float_pane", "pane": second, "bounds": saved}))
            .expect("a floating window");
        let state = lab.layout().snapshot().state;
        let workspace = state.workspaces[0].id.get();
        let layer = state.workspaces[0].tabs[0].floating[0].id.get();
        let shown = || {
            let (view, _) = lab.layout().workspace_view(workspace);
            view.expect("a view").tabs[0].floating[0].bounds.x
        };
        let held = paneflow_api::methods::workspace::ViewBounds {
            x: 0.5,
            y: 0.5,
            width: 0.25,
            height: 0.25,
        };
        let params = HoldLayerParams {
            layer_id: layer,
            bounds: Some(held),
        };
        lab.layout()
            .hold_layer(ConnectionId(7), &params, &|_| {})
            .expect("a hold");
        assert!((shown() - 0.5).abs() < f32::EPSILON);
        lab.refuse_writes(true);
        let refused = lab
            .apply(json!({"op": "place_layer", "layer": layer, "bounds": held}))
            .err()
            .expect("the drop is refused");
        assert_eq!(refused.data.expect("a reason")["reason"], NOT_SAVED);
        assert!((shown() - 0.25).abs() < f32::EPSILON);
        lab.refuse_writes(false);
    }
}
