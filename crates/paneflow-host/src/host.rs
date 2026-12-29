use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use paneflow_config::schema::{
    HostInstanceToken, SessionGeneration, SessionId, TerminalConfig, TerminalSurfaceProfile,
    WorkspaceId,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::agent::{AgentBus, AgentEvent, AgentSnapshotEntry, AgentSubscription, TerminalSignals};
use crate::bootstrap::{OwnerLock, OwnerLockError};
use crate::far::receipt::{self, Report};
use crate::manifest::{
    HostedSessionRuntime, MANIFEST_SCHEMA_VERSION, ManifestError, SessionLaunch, SessionLifecycle,
    SessionManifest, now_ms, read_manifest, write_atomically,
};
use crate::persistence::{
    ManifestRevision, PersistError, Persistence, QueueReport, QueuedWrite, SessionPersistence,
    WriteClass,
};
use crate::protocol::{HOST_PROTOCOL_VERSION, HostIdentity, InputOrigin, local_engine_identity};
use crate::runtime::{
    Aim, Checkpoint, CompletedRecord, LaunchCancel, LaunchGate, LaunchWait, OutputSlice,
    RuntimeError, RuntimeNotice, RuntimeObserver, SessionRuntime, SpawnSpec, StopReport,
};
use crate::timings::HostTimings;
use paneflow_api::methods::events::TerminalSizeChange;

mod announcement_book;
mod program_feed;
mod resume;
mod resume_notices;
mod saved_sessions;
mod spawn_env;
mod staging;
mod terminal_reads;
mod types;

pub use announcement_book::{Announced, Asked, Hold, Take};
pub use program_feed::{PROGRAM_NEWS_FRAME, ProgramFeed, ProgramNews};
pub use resume::{ReportedAttempt, attempt_failure_reason, parse_attempt_failure};
pub use saved_sessions::{RestoreEnd, RestoreTicket, SessionLook};
pub use spawn_env::*;
pub use staging::*;
pub(crate) use terminal_reads::SizeCause;
pub use types::*;

pub const DEFAULT_COLS: u16 = 80;
pub const DEFAULT_ROWS: u16 = 24;
pub const MAX_PENDING_LAUNCHES: usize = 8;
pub const PEER_LAUNCH_SETTLE_DEADLINE: Duration = Duration::from_secs(2);
const MAX_LAUNCH_ARGS: usize = 64;
const MAX_LAUNCH_ENV_ENTRIES: usize = 256;
const MAX_HOOK_RECEIPTS: usize = 16;
const MAX_PLAN_LIMITS_BYTES: usize = 4096;
pub const PLAN_LIMITS_FRAME: &str = "plan_limits";
const LATE_LAUNCH_WAIT: Duration = Duration::from_secs(3600);
pub const MAX_CONCURRENT_CHECKPOINTS: usize = 2;
pub const CHECKPOINT_STAGING_BUDGET_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_TERMINAL_CELLS: u32 = 4_194_304;
pub const FINAL_TEXT_SETTLE_DEADLINE: Duration = Duration::from_secs(2);

pub type OperationId = u64;

type Durability = Arc<SessionPersistence>;
type EndedRecord = (Arc<Mutex<SessionManifest>>, Durability);

#[derive(Clone, Copy, PartialEq, Eq)]
enum SavedPrograms {
    Keep,
    Discard,
}

impl SavedPrograms {
    fn settle(self, manifest: &mut SessionManifest, durability: &SessionPersistence) {
        if self == Self::Discard && manifest.program_resume.discard_all() {
            manifest.updated_at_ms = now_ms();
        }
        durability.expect_outcome();
    }
}

#[derive(Default)]
struct SeedLedger {
    removed: bool,
    receipts: VecDeque<(u64, u64)>,
    refusal_reported_for: Option<SessionGeneration>,
    foreign_event_reported: bool,
}

#[derive(Default)]
struct CriticalFlush {
    state: Mutex<CriticalFlushState>,
    settled: std::sync::Condvar,
}

#[derive(Default)]
struct CriticalFlushState {
    durable_hook_revision: u64,
    failed: Option<(u64, String)>,
    in_flight: bool,
}

impl CriticalFlush {
    fn lock(&self) -> std::sync::MutexGuard<'_, CriticalFlushState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Acquaintance {
    Stranger,
    AlreadyPlacedOutside,
}

pub(crate) struct Placement {
    pub(crate) membership: paneflow_peer::Membership,
    pub(crate) undecided: bool,
}

impl From<paneflow_peer::Membership> for Placement {
    fn from(membership: paneflow_peer::Membership) -> Self {
        Self {
            membership,
            undecided: false,
        }
    }
}

enum LaunchChild {
    NotStarted,
    Starting(Option<paneflow_peer::StartBound>),
    Started(paneflow_peer::PaneLeader),
}

impl LaunchChild {
    fn leader(&self) -> Option<&paneflow_peer::PaneLeader> {
        match self {
            Self::Started(leader) => Some(leader),
            Self::NotStarted | Self::Starting(_) => None,
        }
    }

    fn may_have_started(&self, (pid, started_at): (u32, u64)) -> bool {
        match self {
            Self::NotStarted => false,
            Self::Starting(bound) => bound
                .as_ref()
                .is_none_or(|bound| !bound.is_after(pid, started_at)),
            Self::Started(_) => true,
        }
    }
}

struct PendingLaunch {
    operation: OperationId,
    generation: SessionGeneration,
    cancel: Option<LaunchCancel>,
    cancelled: Option<SavedPrograms>,
    fallback_owner: Option<crate::runtime::LaunchHandle>,
    early_start: Option<resume::EarlyStart>,
    child: LaunchChild,
    replaced_leader: Option<paneflow_peer::PaneLeader>,
    late_restore: bool,
    replaces_restore: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CompletedRuntime {
    generation: SessionGeneration,
    final_offset: u64,
}

struct EndedStream {
    generation: SessionGeneration,
    runtime_id: u64,
    stream: Weak<crate::stream::OutputStream>,
}

struct QueuedFinalText {
    generation: SessionGeneration,
    text: Arc<str>,
}

type QueuedFinalTextSlot = Arc<Mutex<Option<QueuedFinalText>>>;

struct SessionRecord {
    manifest: Arc<Mutex<SessionManifest>>,
    runtime: Option<Arc<SessionRuntime>>,
    completed: Option<CompletedRuntime>,
    ended_stream: Option<EndedStream>,
    queued_final_text: QueuedFinalTextSlot,
    launch: Option<PendingLaunch>,
    seed: Arc<Mutex<SeedLedger>>,
    durability: Durability,
    critical: Arc<CriticalFlush>,
    appearance: Option<SessionAppearance>,
    cell: Option<CellSize>,
    resized: Option<TerminalSizeChange>,
    cwd_owner: Option<crate::pane_facts::ProcessRef>,
    ancestors: Vec<crate::pane_facts::ProcessRef>,
    drawn: Option<crate::drawn::DrawnProgram>,
    resume_attempt: Option<ResumeAttemptReport>,
    far: Option<Arc<crate::far::Far>>,
    awaits_restore: Option<OperationId>,
    stays_stopped: bool,
    remote_close_queued: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AwaitedText {
    Recorded,
    Replaced,
    Late,
    Never,
}

enum ReadText {
    BeforeItsEnd(SessionText),
    Settled(SessionText),
}

impl SessionRecord {
    fn fresh(manifest: Arc<Mutex<SessionManifest>>) -> Self {
        Self {
            manifest,
            runtime: None,
            completed: None,
            ended_stream: None,
            queued_final_text: Arc::new(Mutex::new(None)),
            launch: None,
            seed: Arc::new(Mutex::new(SeedLedger::default())),
            durability: Arc::new(SessionPersistence::default()),
            critical: Arc::new(CriticalFlush::default()),
            appearance: None,
            cell: None,
            resized: None,
            cwd_owner: None,
            ancestors: Vec::new(),
            drawn: None,
            resume_attempt: None,
            far: None,
            awaits_restore: None,
            stays_stopped: false,
            remote_close_queued: false,
        }
    }

    fn size(&self) -> TerminalSizeChange {
        self.resized.clone().unwrap_or_else(|| {
            let launch = &self
                .manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .launch;
            terminal_reads::size_signal(launch.cols, launch.rows, self.cell, SizeCause::default())
        })
    }

    fn terminal_signals(&self) -> TerminalSignals {
        let reported_a_cwd = self
            .manifest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .current_cwd
            .is_some();
        TerminalSignals {
            size: Some(self.size()),
            cwd_owner: self.cwd_owner.clone().filter(|_| reported_a_cwd),
            ancestors: self.ancestors.clone(),
        }
    }

    fn is_live(&self) -> bool {
        self.runtime.as_deref().is_some_and(SessionRuntime::is_live)
    }

    fn waits_to_start(&self) -> bool {
        self.awaits_restore.is_some() && self.launch.is_none() && !self.is_live()
    }

    fn is_starting(&self) -> bool {
        self.launch.is_some() || self.waits_to_start()
    }

    fn awaits_completed_record(&self) -> Option<SessionGeneration> {
        let runtime = self.runtime.as_deref()?;
        let generation = runtime.generation();
        let recorded = self
            .completed
            .is_some_and(|completed| completed.generation == generation);
        (runtime.exit().is_some() && !recorded).then_some(generation)
    }

    fn awaits_final_text(&self) -> bool {
        self.runtime.as_deref().is_some_and(|runtime| {
            let generation = runtime.generation();
            !self
                .completed
                .is_some_and(|completed| completed.generation == generation)
        })
    }

    fn owns_process(&self) -> bool {
        self.launch.is_some()
            || self
                .runtime
                .as_deref()
                .is_some_and(|runtime| runtime.owns_process() || runtime.unverified().is_some())
            || self.lifecycle_holds_ownership()
    }

    fn lifecycle_holds_ownership(&self) -> bool {
        matches!(
            self.manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .lifecycle,
            SessionLifecycle::Unverified { .. }
        )
    }

    fn generation(&self) -> SessionGeneration {
        self.manifest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .generation
    }
}

pub(crate) struct ScanTarget {
    pub(crate) session: SessionId,
    pub(crate) generation: SessionGeneration,
    pub(crate) manifest: Arc<Mutex<SessionManifest>>,
    pub(crate) runtime: Arc<SessionRuntime>,
}

pub fn launch_binding_for_command(
    command: &str,
) -> Option<&'static paneflow_agent_config::Runtime> {
    let alias = Path::new(command)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(command);
    paneflow_agent_config::runtime_by_command_alias(alias)
}

fn with_launch_binding(
    held: Option<HostedSessionRuntime>,
    binding: Option<String>,
) -> Option<HostedSessionRuntime> {
    match (held, binding) {
        (None, None) => None,
        (None, launch_binding) => Some(HostedSessionRuntime {
            current_observation: None,
            launch_binding,
        }),
        (Some(held), launch_binding) => Some(HostedSessionRuntime {
            launch_binding,
            ..held
        }),
    }
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Barrier {
    RestartChecked,
    RestartPersist,
    ChildNotStarted,
    ChildStarting,
    StartAwaited,
    CallerUndecided,
    LaunchCommit,
    ProgramAdmitted,
    StopCommit,
    ShutdownSnapshot,
    StreamOffer,
    ManifestPersist,
    HookPublish,
    RowPublish,
    ExitTold,
    ExitSettled,
    ShutdownSave,
    FinalOutput,
    TakenBackRead,
}

#[cfg(test)]
type BarrierHook = Arc<dyn Fn(Barrier) + Send + Sync>;

pub struct SessionHost {
    home: PathBuf,
    identity: HostIdentity,
    persistence: Persistence,
    staging: Arc<CheckpointStaging>,
    streaming_connections: Arc<AtomicUsize>,
    network_streams: Arc<AtomicUsize>,
    sessions: Mutex<BTreeMap<SessionId, SessionRecord>>,
    program_feeds: Mutex<BTreeMap<SessionId, ProgramFeed>>,
    announcements: Mutex<announcement_book::AnnouncementBooks>,
    launch_slots: std::sync::Condvar,
    machines: crate::far::Machines,
    transfers: crate::transfers::Transfers,
    completed_records: std::sync::Condvar,
    shutdown_attempts: AtomicU64,
    agent_bus: AgentBus,
    agent_snapshots: crate::work_counters::Counter,
    agent_row_reads: AtomicU64,
    attach_requests: crate::work_counters::Counter,
    output_requests: crate::work_counters::Counter,
    viewport_scans: crate::work_counters::Counter,
    port_watch: crate::port_watch::PortWatch,
    helper_dir: Option<PathBuf>,
    worker_lane: std::sync::OnceLock<Arc<dyn crate::worker_lane::WorkerLane>>,
    control_shared: std::sync::OnceLock<Arc<crate::server::api_lane::ControlShared>>,
    pane_endpoints: crate::pane_endpoint::PaneEndpoints,
    agent_sockets: crate::agent_socket::Agents,
    genuine_callers: crate::genuine::GenuineCallers,
    sandbox_helper: Mutex<Option<PathBuf>>,
    submit_paste_delay: std::time::Duration,
    spawn_settings: Mutex<SpawnSettings>,
    elevated: AtomicBool,
    next_operation: AtomicU64,
    shutting_down: AtomicBool,
    shutdown_turn: Mutex<()>,
    shutdown_step: Mutex<Option<String>>,
    resume_notices: resume_notices::ResumeNotices,
    resume_watches: Mutex<std::collections::HashSet<resume::OwnerKey>>,
    shared_folder_records: Mutex<Vec<(SessionId, paneflow_program_resume::Record)>>,
    timings: HostTimings,
    opens_by: Instant,
    sleep_room: Option<Arc<crate::sealed_file::SleepRoom>>,
    #[cfg(test)]
    barrier: Mutex<Option<BarrierHook>>,
    #[cfg(test)]
    fail_launch_owner_spawn: AtomicBool,
    #[cfg(test)]
    checkpoint_estimate_floor: AtomicUsize,
    weak: Weak<Self>,
    owner: Arc<OwnerLock>,
}

pub struct ForwardedSshAgent {
    _forwarded: crate::agent_socket::Forwarded,
}

pub const INACTIVE_ROWS_PER_WORKSPACE: usize = 5;

pub(crate) const FINISHED_RECORD_MAX_AGE_MS: u64 = 24 * 60 * 60 * 1000;

const INTERRUPTED_RECORD_MAX_AGE_MS: u64 = 30 * 24 * 60 * 60 * 1000;

const ENDING_PROGRAMS_PATIENCE: std::time::Duration = std::time::Duration::from_secs(1);

fn sandboxed_pane_is_open_in(folder: &Path) -> String {
    format!(
        "a sandboxed pane is open in {}; close it first",
        folder.display()
    )
}

fn record_max_age_ms(lifecycle: &SessionLifecycle) -> Option<u64> {
    match lifecycle {
        SessionLifecycle::Starting
        | SessionLifecycle::Running
        | SessionLifecycle::Unverified { .. } => None,
        SessionLifecycle::Lost => Some(INTERRUPTED_RECORD_MAX_AGE_MS),
        SessionLifecycle::Exited { .. } | SessionLifecycle::Failed { .. } => {
            Some(FINISHED_RECORD_MAX_AGE_MS)
        }
    }
}

pub fn inactive_window(
    mut summaries: Vec<SessionSummary>,
    inactive_per_workspace: usize,
) -> Vec<SessionSummary> {
    retain_recent_inactive(&mut summaries, inactive_per_workspace, |summary| {
        WindowKey {
            active: summary.owns_process(),
            workspace: summary.manifest.workspace.clone(),
            updated_at_ms: summary.manifest.updated_at_ms,
        }
    });
    summaries
}

#[derive(Clone)]
struct WindowKey {
    active: bool,
    workspace: Option<WorkspaceId>,
    updated_at_ms: u64,
}

fn retain_recent_inactive<T>(
    items: &mut Vec<T>,
    inactive_per_workspace: usize,
    key: impl Fn(&T) -> WindowKey,
) -> usize {
    let mut keyed: Vec<(WindowKey, T)> = items.drain(..).map(|item| (key(&item), item)).collect();
    keyed.sort_unstable_by_key(|(key, _)| std::cmp::Reverse(key.updated_at_ms));
    let mut seen: HashMap<Option<WorkspaceId>, usize> = HashMap::new();
    let mut omitted = 0;
    for (key, item) in keyed {
        if !key.active {
            let counted = seen.entry(key.workspace).or_default();
            *counted += 1;
            if *counted > inactive_per_workspace {
                omitted += 1;
                continue;
            }
        }
        items.push(item);
    }
    omitted
}

fn without_launch_environment(mut summary: SessionSummary) -> SessionSummary {
    summary.manifest.launch.env = BTreeMap::new();
    summary
}

fn receipt_key(event: &AgentEvent) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    event.generation.hash(&mut hasher);
    event.message.hash(&mut hasher);
    event.summary.hash(&mut hasher);
    event.exit_code.hash(&mut hasher);
    event.kind.as_str().hash(&mut hasher);
    event.tool.hash(&mut hasher);
    event.tool_name.hash(&mut hasher);
    event.pid.hash(&mut hasher);
    event.emitted_at_ms.hash(&mut hasher);
    event
        .event_source
        .map(|source| source.as_str())
        .hash(&mut hasher);
    event.payload.to_string().hash(&mut hasher);
    hasher.finish()
}

struct LaunchPlan<'a> {
    spec: SpawnSpec,
    output: Option<&'a crate::stream::LaunchOutput>,
    gate: Option<LaunchGate>,
}

fn manifest_not_written(error: &PersistError) -> String {
    format!("cannot write the session manifest: {error}")
}

fn once_written(
    session: &SessionId,
    write: QueuedWrite,
    refusal: impl FnOnce(PersistError) -> String + Send + 'static,
    then: impl FnOnce() + Send + 'static,
) -> LaunchGate {
    log::warn!("paneflow-host: session {session} starts once the disk has taken its record");
    Box::new(
        move |cancelled| match write.wait_unless_cancelled(cancelled) {
            Some(Ok(())) => {
                then();
                Ok(())
            }
            Some(Err(error)) => Err(refusal(error)),
            None => Err(CLOSED_BEFORE_ITS_START.into()),
        },
    )
}

const CLOSED_BEFORE_ITS_START: &str = "this terminal was closed before it started";

impl SessionHost {
    pub fn open(
        home: &Path,
        endpoint: &Path,
        timings: HostTimings,
    ) -> Result<Arc<Self>, HostError> {
        for folder in [
            paneflow_home::host_sessions_dir_in(home),
            paneflow_home::host_session_data_root_in(home),
        ] {
            std::fs::create_dir_all(&folder).map_err(|error| {
                HostError::Storage(format!("cannot create {}: {error}", folder.display()))
            })?;
        }
        let owner =
            OwnerLock::acquire(home, timings.owner_lock_wait).map_err(|error| match error {
                OwnerLockError::Held(_) => HostError::OwnerBusy(error.to_string()),
                OwnerLockError::Io(io) => HostError::Storage(io.to_string()),
            })?;
        let identity = HostIdentity {
            name: "paneflow-host".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            protocol: HOST_PROTOCOL_VERSION,
            build_id: crate::protocol::host_build_id(),
            host_instance: HostInstanceToken::new(),
            engine: local_engine_identity(),
            pid: std::process::id(),
            home: home.display().to_string(),
            endpoint: endpoint.display().to_string(),
            started_at_ms: now_ms(),
        };
        let helper_dir = match crate::helpers::current_hook_dir(home) {
            Ok(dir) => Some(dir),
            Err(error) => {
                log::warn!(
                    "paneflow-host: {error}; agent hooks will not be reachable from hosted sessions"
                );
                None
            }
        };
        let sleep_room = crate::sealed_file::SleepRoom::reserve(&paneflow_home::host_dir_in(home))
            .map_err(|error| {
                log::warn!("paneflow-host: idle terminals stay in memory: {error}");
            })
            .ok();
        let submit_paste_delay = load_submit_paste_delay(home);
        let elevated = crate::program_resume::host_is_elevated();
        if elevated {
            log::warn!(
                "paneflow-host: running elevated; panes get no {} unless terminal.program_resume.accept_elevated is true",
                crate::program_resume::TOKEN_ENV
            );
        }
        let owner = Arc::new(owner);
        let persistence = Persistence::start_owning(home, Arc::clone(&owner)).map_err(|error| {
            HostError::Storage(format!("cannot start the persistence service: {error}"))
        })?;
        let host = Arc::new_cyclic(|weak| Self {
            home: home.to_path_buf(),
            identity,
            persistence,
            staging: Arc::new(CheckpointStaging::default()),
            streaming_connections: Arc::default(),
            network_streams: Arc::default(),
            sessions: Mutex::new(BTreeMap::new()),
            program_feeds: Mutex::new(BTreeMap::new()),
            announcements: Mutex::default(),
            resume_notices: resume_notices::ResumeNotices::default(),
            launch_slots: std::sync::Condvar::new(),
            machines: crate::far::Machines::default(),
            transfers: crate::transfers::Transfers::new(home),
            completed_records: std::sync::Condvar::new(),
            shutdown_attempts: AtomicU64::new(0),
            agent_bus: AgentBus::new(),
            agent_snapshots: crate::work_counters::Counter::new(),
            agent_row_reads: AtomicU64::new(0),
            attach_requests: crate::work_counters::Counter::new(),
            output_requests: crate::work_counters::Counter::new(),
            viewport_scans: crate::work_counters::Counter::new(),
            helper_dir,
            worker_lane: std::sync::OnceLock::new(),
            control_shared: std::sync::OnceLock::new(),
            pane_endpoints: crate::pane_endpoint::PaneEndpoints::default(),
            agent_sockets: crate::agent_socket::Agents::new(),
            genuine_callers: crate::genuine::GenuineCallers::for_home(home),
            sandbox_helper: Mutex::new(None),
            submit_paste_delay,
            spawn_settings: Mutex::new(SpawnSettings::default()),
            elevated: AtomicBool::new(elevated),
            next_operation: AtomicU64::new(1),
            shutting_down: AtomicBool::new(false),
            shutdown_turn: Mutex::new(()),
            shutdown_step: Mutex::new(None),
            resume_watches: Mutex::new(std::collections::HashSet::new()),
            shared_folder_records: Mutex::new(Vec::new()),
            timings,
            opens_by: Instant::now() + timings.critical_write_deadline,
            sleep_room,
            #[cfg(test)]
            barrier: Mutex::new(None),
            #[cfg(test)]
            fail_launch_owner_spawn: AtomicBool::new(false),
            #[cfg(test)]
            checkpoint_estimate_floor: AtomicUsize::new(0),
            port_watch: crate::port_watch::PortWatch::new(),
            weak: weak.clone(),
            owner,
        });
        crate::pane_endpoint::remove_stale_pane_dirs(home);
        host.adopt_previous_records(host.opens_by);
        crate::sandbox::close_folders_soon(home, true);
        host.trim_terminated_records();
        host.write_instance_record(host.opens_by)?;
        crate::viewport_scan::spawn(&host);
        host.port_watch.spawn(Arc::downgrade(&host));
        crate::maintenance::spawn(&host);
        Ok(host)
    }

    fn current_spawn_settings(&self) -> SpawnSettings {
        let mut applied = self
            .spawn_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(configured) = read_spawn_settings(&self.home) {
            *applied = configured;
        }
        *applied
    }

    pub(crate) const fn transfers(&self) -> &crate::transfers::Transfers {
        &self.transfers
    }

    pub fn limit_transfers(&self, limits: crate::transfers::TransferLimits) {
        self.transfers.limit(limits);
    }

    pub fn copies_budget(&self) -> Arc<paneflow_files::Budget> {
        Arc::clone(self.transfers.budget())
    }

    pub fn reconnect_far_terminal(
        &self,
        session: &SessionId,
        asker: impl crate::ssh::Asker + 'static,
    ) -> bool {
        self.far_terminal(session)
            .is_some_and(|far| far.reconnect_with(asker))
    }

    pub(crate) fn far_terminal(&self, session: &SessionId) -> Option<Arc<crate::far::Far>> {
        self.lock_sessions().get(session)?.far.clone()
    }

    fn connected_far_terminal(
        &self,
        session: &SessionId,
    ) -> Result<Arc<crate::far::Far>, HostError> {
        let sessions = self.lock_sessions();
        let record = sessions.get(session);
        match record.and_then(|record| record.far.clone()) {
            Some(far) => Ok(far),
            None if record.is_some_and(SessionRecord::is_starting) => {
                Err(HostError::LaunchPending(session.clone()))
            }
            None => Err(HostError::SessionNotLive(session.clone())),
        }
    }

    pub fn run_maintenance(&self) {
        crate::sandbox::close_folders_soon(&self.home, false);
        self.trim_terminated_records();
        if let Some(shared) = self.control_shared.get() {
            shared.sweep_streams();
        }
        let evicted = crate::cold_text::enforce_budget(
            &self.home,
            crate::cold_text::COLD_TEXT_BUDGET_BYTES,
            |session| self.is_a_pane_without_a_sandbox(session),
        );
        if evicted > 0 {
            log::info!(
                "paneflow-host: evicted {evicted} final output file(s) past the cold budget"
            );
        }
    }

    pub(crate) fn is_a_pane_without_a_sandbox(&self, session: &std::ffi::OsStr) -> bool {
        session
            .to_str()
            .and_then(|name| SessionId::parse(name).ok())
            .and_then(|session| {
                let sessions = self.lock_sessions();
                let manifest = Arc::clone(&sessions.get(&session)?.manifest);
                drop(sessions);
                let manifest = manifest
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                Some(!manifest.launch.sandbox)
            })
            .unwrap_or(false)
    }

    pub fn wake_followers(&self) {
        let streams: Vec<_> = self
            .lock_sessions()
            .values()
            .filter_map(|record| record.runtime.as_deref().map(SessionRuntime::stream))
            .collect();
        for stream in streams {
            stream.wake();
        }
    }

    #[cfg(test)]
    pub(crate) fn set_checkpoint_estimate_floor(&self, bytes: usize) {
        self.checkpoint_estimate_floor
            .store(bytes, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn set_barrier(&self, hook: BarrierHook) {
        *self
            .barrier
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(hook);
    }

    #[cfg(test)]
    pub(crate) fn barrier(&self, point: Barrier) {
        let hook = self
            .barrier
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(hook) = hook {
            hook(point);
        }
    }

    #[cfg(not(test))]
    fn barrier(&self, _point: ()) {}

    fn next_operation(&self) -> OperationId {
        self.next_operation.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn network_streams(&self) -> &Arc<AtomicUsize> {
        &self.network_streams
    }

    pub(crate) fn streaming_connections(&self) -> &Arc<AtomicUsize> {
        &self.streaming_connections
    }

    pub fn asleep_count(&self) -> usize {
        self.lock_sessions()
            .values()
            .filter_map(|record| record.runtime.as_ref())
            .filter(|runtime| runtime.is_asleep())
            .count()
    }

    pub fn sleep_after(&self) -> Duration {
        if self.sleep_room.is_some() {
            self.timings.sleep_after
        } else {
            Duration::ZERO
        }
    }

    pub fn resource_report(&self) -> ResourceReport {
        let deadline = Instant::now() + crate::runtime::MEMORY_USAGE_BUDGET;
        let sessions = self.lock_sessions();
        let live_runtimes = sessions.values().filter(|record| record.is_live()).count();
        let pending_launches = sessions
            .values()
            .filter(|record| record.launch.is_some())
            .count();
        let mut rows: Vec<(SessionId, ResourceSource, WindowKey)> = sessions
            .iter()
            .map(|(session, record)| {
                let (workspace, updated_at_ms) = {
                    let manifest = record
                        .manifest
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    (manifest.workspace.clone(), manifest.updated_at_ms)
                };
                let key = WindowKey {
                    active: record.runtime.is_some() || record.owns_process(),
                    workspace,
                    updated_at_ms,
                };
                let source = match (&record.runtime, &record.completed) {
                    (Some(runtime), _) => ResourceSource::Runtime(runtime.clone()),
                    (None, Some(completed)) => {
                        ResourceSource::Absent(completed.generation, MemoryUnavailable::Exited)
                    }
                    (None, None) => ResourceSource::Absent(
                        record
                            .manifest
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .generation,
                        MemoryUnavailable::NotStarted,
                    ),
                };
                (session.clone(), source, key)
            })
            .collect();
        drop(sessions);
        let sessions_omitted =
            retain_recent_inactive(&mut rows, INACTIVE_ROWS_PER_WORKSPACE, |(_, _, key)| {
                key.clone()
            });
        let requested: Vec<_> = rows
            .into_iter()
            .map(|(session, source, _)| match source {
                ResourceSource::Runtime(runtime) => {
                    let pending = runtime.request_memory_usage(deadline);
                    (session, Ok((runtime, pending)))
                }
                ResourceSource::Absent(generation, reason) => (session, Err((generation, reason))),
            })
            .collect();
        let per_session = requested
            .into_iter()
            .map(|(session, row)| match row {
                Ok((runtime, pending)) => {
                    let (memory, memory_unavailable) =
                        match pending.and_then(crate::runtime::PendingReply::wait) {
                            Ok(memory) => (Some(memory), None),
                            Err(crate::runtime::RuntimeError::Deadline(_)) => {
                                (None, Some(MemoryUnavailable::Timeout))
                            }
                            Err(_) => (None, Some(MemoryUnavailable::Exited)),
                        };
                    SessionResources {
                        session,
                        generation: runtime.generation(),
                        runtime: Some(runtime.resources()),
                        memory,
                        memory_unavailable,
                    }
                }
                Err((generation, reason)) => SessionResources {
                    session,
                    generation,
                    runtime: None,
                    memory: None,
                    memory_unavailable: Some(reason),
                },
            })
            .collect();
        ResourceReport {
            persistence: self.persistence.report(),
            checkpoints: self.staging.report(),
            live_runtimes,
            pending_launches,
            sessions: per_session,
            sessions_omitted,
        }
    }

    pub fn session_data_dir(&self, session: &SessionId) -> PathBuf {
        paneflow_home::host_session_data_dir_in(&self.home, session.as_str())
    }

    pub(crate) fn live_scan_targets(&self) -> Vec<ScanTarget> {
        self.reconcile_late_launches();
        self.lock_sessions()
            .iter()
            .filter(|(_, record)| record.is_live())
            .filter_map(|(session, record)| {
                Some(ScanTarget {
                    session: session.clone(),
                    generation: record.generation(),
                    manifest: Arc::clone(&record.manifest),
                    runtime: record.runtime.clone()?,
                })
            })
            .collect()
    }

    pub fn own_home_until_this_process_ends(&self) {
        std::mem::forget(Arc::clone(&self.owner));
    }

    pub fn retire(&self) {
        let write_by = Instant::now() + self.timings.critical_write_deadline;
        let path = paneflow_home::host_instance_record_path_in(&self.home);
        let removed =
            self.persistence
                .run_exclusive(self.timings.critical_write_deadline, move || {
                    match std::fs::remove_file(&path) {
                        Ok(()) => Ok(()),
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                        Err(error) => Err(format!(
                            "cannot remove the instance record {}: {error}",
                            path.display()
                        )),
                    }
                });
        match removed {
            Ok(Ok(())) => {}
            Ok(Err(error)) => log::warn!("paneflow-host: {error}"),
            Err(PersistError::Stopped) => {}
            Err(PersistError::Timeout(waited)) => {
                log::warn!("paneflow-host: instance record not removed within {waited:?}");
            }
            Err(error) => log::warn!("paneflow-host: instance record not retired: {error}"),
        }
        let left = write_by.saturating_duration_since(Instant::now());
        if let Err(error) = self.persistence.end_within(left) {
            log::warn!("paneflow-host: the last writes did not all end: {error}");
        }
        if let Some(room) = &self.sleep_room {
            room.empty_within(self.timings.critical_write_deadline);
        }
    }

    pub fn identity(&self) -> &HostIdentity {
        &self.identity
    }

    pub fn instance(&self) -> &HostInstanceToken {
        &self.identity.host_instance
    }

    pub fn helper_dir(&self) -> Option<&Path> {
        self.helper_dir.as_deref()
    }

    pub fn genuine_callers(&self) -> &crate::genuine::GenuineCallers {
        &self.genuine_callers
    }

    pub fn vouch_for_executable(&self, executable: &Path) -> std::io::Result<()> {
        self.genuine_callers.vouch_for_executable(executable)
    }

    pub fn serve_worker_lane(&self, lane: Arc<dyn crate::worker_lane::WorkerLane>) -> bool {
        if self.worker_lane.set(Arc::clone(&lane)).is_err() {
            return false;
        }
        self.control_shared().set_plugin_worker(&lane);
        true
    }

    pub(crate) fn control_shared(&self) -> Arc<crate::server::api_lane::ControlShared> {
        Arc::clone(
            self.control_shared
                .get_or_init(|| Arc::new(crate::server::api_lane::ControlShared::new())),
        )
    }

    pub fn terminals_moved(&self) {
        if let Some(shared) = self.control_shared.get() {
            shared.terminals_moved(self);
        }
    }

    pub fn terminals_reopened(
        &self,
        client: &str,
        principal: &paneflow_api::Principal,
        sessions: &[SessionId],
    ) {
        if let Some(shared) = self.control_shared.get() {
            shared.own_reopened(self, client, principal, sessions);
        }
    }

    pub fn terminals_transferred(
        &self,
        mover: Option<(&str, &paneflow_api::Principal)>,
        sessions: &[SessionId],
    ) {
        if let Some(shared) = self.control_shared.get() {
            shared.own_transferred(self, mover, sessions);
        }
    }

    pub fn declare_hosts(&self, declared: crate::server::DeclaredHosts) -> std::io::Result<()> {
        self.control_shared().declare_hosts(self.home(), declared)
    }

    pub fn speak(&self, history: paneflow_api::history::History) -> bool {
        self.control_shared
            .set(Arc::new(crate::server::api_lane::ControlShared::speaking(
                history,
            )))
            .is_ok()
    }

    #[cfg(test)]
    pub(crate) fn install_control_shared(
        &self,
        shared: Arc<crate::server::api_lane::ControlShared>,
    ) -> bool {
        self.control_shared.set(shared).is_ok()
    }

    pub fn worker_lane(&self) -> Option<&Arc<dyn crate::worker_lane::WorkerLane>> {
        self.worker_lane.get()
    }

    pub fn session_generation(&self, session: &str) -> Option<u64> {
        let session = SessionId::parse(session).ok()?;
        self.inspect(&session)
            .ok()
            .filter(|summary| summary.live)
            .map(|summary| summary.manifest.generation.get())
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn timings(&self) -> HostTimings {
        self.timings
    }

    pub fn submit_paste_delay(&self) -> std::time::Duration {
        self.submit_paste_delay
    }

    pub fn subscribe_agents(&self) -> AgentSubscription {
        self.agent_bus.subscribe()
    }

    pub fn follow_agents(&self) -> AgentSubscription {
        self.agent_bus.follow()
    }

    pub fn unsubscribe_agents(&self, id: u64) {
        self.agent_bus.unsubscribe(id);
    }

    pub fn publish_agent_frame(&self, frame: &Value) {
        self.agent_bus.broadcast(frame);
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::Acquire)
    }

    fn write_instance_record(&self, serve_by: Instant) -> Result<(), HostError> {
        let path = paneflow_home::host_instance_record_path_in(&self.home);
        let shown = path.display().to_string();
        let json = crate::bootstrap::instance_record_json(&self.identity, self.identity.pid)
            .map_err(|e| HostError::Storage(e.to_string()))?;
        let written = self.persistence.run_exclusive(
            serve_by.saturating_duration_since(Instant::now()),
            move || {
                write_atomically(&path, &json)
                    .inspect_err(|error| {
                        log::error!("paneflow-host: cannot write {}: {error}", path.display());
                    })
                    .map_err(|error| error.to_string())
            },
        );
        match written {
            Ok(written) => {
                written.map_err(|e| HostError::Storage(format!("cannot write {shown}: {e}")))
            }
            Err(error @ PersistError::Timeout(_)) => {
                log::warn!("paneflow-host: serving before {shown} is written: {error}");
                Ok(())
            }
            Err(error) => Err(HostError::Storage(format!("cannot write {shown}: {error}"))),
        }
    }

    pub fn trust_folder(&self, folder: &Path) -> Result<(), HostError> {
        Self::refuse_while_a_sandboxed_pane_is_open_in(folder, &self.lock_sessions())?;
        let _no_pane_starts_there = crate::folder_claims::claim_folders(
            &self.home,
            paneflow_home::Claimant::GitAction,
            &[folder.to_path_buf()],
            ENDING_PROGRAMS_PATIENCE,
        )
        .map_err(|error| {
            HostError::InvalidRequest(match error {
                paneflow_home::ClaimError::Held(opened) => sandboxed_pane_is_open_in(&opened),
                paneflow_home::ClaimError::LeftBehind(left) => left.to_string(),
                paneflow_home::ClaimError::Io(error) => error.to_string(),
            })
        })?;
        let sessions = self.lock_sessions();
        Self::refuse_while_a_sandboxed_pane_is_open_in(folder, &sessions)?;
        paneflow_home::trust_sandboxed_folder(&self.home, folder)
            .map_err(|error| HostError::InvalidRequest(error.to_string()))
    }

    fn refuse_while_a_sandboxed_pane_is_open_in(
        folder: &Path,
        sessions: &BTreeMap<SessionId, SessionRecord>,
    ) -> Result<(), HostError> {
        for record in sessions.values().filter(|record| record.owns_process()) {
            let launch = record
                .manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .launch
                .clone();
            if !launch.sandbox {
                continue;
            }
            if record.launch.is_some() {
                return Err(HostError::InvalidRequest(
                    "a sandboxed pane is starting; try again once it is open".into(),
                ));
            }
            let elsewhere = launch
                .sandbox_folder
                .is_some_and(|opened| !crate::folder_claims::folders_overlap(folder, &opened));
            if !elsewhere {
                return Err(HostError::InvalidRequest(sandboxed_pane_is_open_in(folder)));
            }
        }
        Ok(())
    }

    fn take_over_record(
        &self,
        manifest: &mut SessionManifest,
    ) -> (bool, Vec<resume::UntakenAttempt>) {
        crate::manifest::keep_folder_of_a_sandboxed_pane(&self.home, manifest);
        let mut rewrite = false;
        if manifest.lifecycle.holds_ownership() {
            manifest.lifecycle = SessionLifecycle::Lost;
            manifest.updated_at_ms = now_ms();
            rewrite = true;
        }
        if manifest.host_protocol_version != HOST_PROTOCOL_VERSION {
            manifest.host_protocol_version = HOST_PROTOCOL_VERSION;
            rewrite = true;
        }
        let build_id = crate::protocol::host_build_id();
        if manifest.host_build_id != build_id {
            manifest.host_build_id = build_id;
            rewrite = true;
        }
        let session_dir = self.session_data_dir(&manifest.session);
        let closed = resume::close_untaken_attempts(manifest, &session_dir);
        rewrite |= !closed.is_empty();
        (rewrite, closed)
    }

    fn adopt_previous_records(&self, serve_by: Instant) {
        let saved = paneflow_home::saved_sessions_dir_in(&self.home);
        if paneflow_home::host_sessions_dir_in(&self.home) != saved
            && let Err(error) = crate::manifest::keep_folders_of_saved_sandboxed_panes(&self.home)
        {
            log::warn!("paneflow-host: cannot read {}: {error}", saved.display());
        }
        let paths = match crate::manifest::list_manifest_paths(&self.home) {
            Ok(paths) => paths,
            Err(error) => {
                log::warn!("paneflow-host: cannot list session manifests: {error}");
                return;
            }
        };
        let mut adopted = Vec::new();
        let mut rewrites = Vec::new();
        let mut untaken = Vec::new();
        for path in paths {
            let mut manifest = match read_manifest(&path) {
                Ok(manifest) => manifest,
                Err(ManifestError::Io(error)) => {
                    log::warn!(
                        "paneflow-host: skipping unreadable manifest {}: {error}",
                        path.display()
                    );
                    continue;
                }
                Err(error) => {
                    log::warn!(
                        "paneflow-host: leaving unsupported manifest {} untouched: {error}",
                        path.display()
                    );
                    continue;
                }
            };
            let (rewrite, closed) = self.take_over_record(&mut manifest);
            untaken.extend(closed);
            if rewrite {
                rewrites.push(manifest.clone());
            }
            adopted.push(manifest);
        }
        {
            let mut sessions = self.lock_sessions();
            for manifest in adopted {
                sessions.insert(
                    manifest.session.clone(),
                    SessionRecord::fresh(Arc::new(Mutex::new(manifest))),
                );
            }
        }
        let queued: Vec<_> = rewrites
            .into_iter()
            .map(|manifest| {
                let write = self.queue_record(&manifest.session, WriteClass::Critical);
                (manifest.session, write)
            })
            .collect();
        for (session, write) in queued {
            let written = write.and_then(|write| {
                write.map_or(Ok(()), |write| {
                    write.wait(serve_by.saturating_duration_since(Instant::now()))
                })
            });
            if let Err(error) = written {
                log::warn!(
                    "paneflow-host: the adopted session {session} is not saved yet: {error}"
                );
                untaken.retain(|closed| closed.session != session);
            }
        }
        for closed in &untaken {
            self.withdraw_untaken_handoff(closed);
        }
    }

    fn lock_sessions(&self) -> std::sync::MutexGuard<'_, BTreeMap<SessionId, SessionRecord>> {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn summary_of(&self, record: &SessionRecord) -> SessionSummary {
        let mut manifest = record
            .manifest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        manifest.program_resume.forget_variables();
        let live = record.is_live();
        let owned = manifest.host_instance == self.identity.host_instance;
        let durability_error = record.durability.unsaved_reason().map(|reason| {
            if record.launch.is_some() {
                format!("this terminal starts once the disk has taken it: {reason}")
            } else {
                reason
            }
        });
        let queued = !live && record.waits_to_start();
        if queued {
            manifest.lifecycle = SessionLifecycle::Starting;
        }
        SessionSummary {
            manifest,
            live,
            owned: owned || queued,
            pending_launch: queued || record.launch.is_some(),
            launch_operation: record.launch.as_ref().map(|launch| launch.operation),
            descendants_unresolved: record
                .runtime
                .as_deref()
                .map_or(0, SessionRuntime::descendants_unresolved),
            durability_error,
            resume_candidate: None,
            resume_attempt: record.resume_attempt.clone(),
        }
    }

    fn trim_terminated_records(&self) {
        self.trim_terminated_records_at(now_ms());
    }

    pub fn trim_terminated_records_at(&self, now: u64) {
        let dropped = {
            let mut sessions = self.lock_sessions();
            let dropped: Vec<(SessionId, Arc<Mutex<SeedLedger>>, Durability)> = sessions
                .iter()
                .filter(|(_, record)| !record.owns_process() && !record.waits_to_start())
                .filter_map(|(id, record)| {
                    let manifest = record.manifest.lock().ok()?;
                    let max_age = record_max_age_ms(&manifest.lifecycle)?;
                    let stale = now.saturating_sub(manifest.updated_at_ms) > max_age;
                    stale.then(|| {
                        (
                            id.clone(),
                            Arc::clone(&record.seed),
                            Arc::clone(&record.durability),
                        )
                    })
                })
                .collect();
            if dropped.is_empty() {
                return;
            }
            for (id, _, _) in &dropped {
                sessions.remove(id);
            }
            dropped
        };
        self.launch_slots.notify_all();
        for (id, seed, durability) in &dropped {
            self.delete_record_files(id, seed, durability);
        }
        log::info!(
            "paneflow-host: dropped {} session records past their retention",
            dropped.len()
        );
    }

    fn delete_record_files(
        &self,
        session: &SessionId,
        seed: &Arc<Mutex<SeedLedger>>,
        durability: &Durability,
    ) {
        seed.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .removed = true;
        self.persistence.remove(session, durability);
    }

    pub fn list(&self, workspace: Option<&WorkspaceId>) -> Vec<SessionSummary> {
        let summaries: Vec<SessionSummary> = {
            let sessions = self.lock_sessions();
            sessions
                .values()
                .map(|record| self.summary_of(record))
                .filter(|summary| {
                    workspace
                        .is_none_or(|wanted| summary.manifest.workspace.as_ref() == Some(wanted))
                })
                .collect()
        };
        summaries
            .into_iter()
            .map(|summary| without_launch_environment(self.with_resume_candidate(summary)))
            .collect()
    }

    pub(crate) fn live_launches(&self) -> Vec<(SessionId, BTreeMap<String, String>)> {
        let sessions = self.lock_sessions();
        sessions
            .values()
            .map(|record| self.summary_of(record))
            .filter(|summary| summary.live && summary.manifest.lifecycle.is_running())
            .map(|summary| (summary.manifest.session, summary.manifest.launch.env))
            .collect()
    }

    pub fn rows(
        &self,
        workspace: Option<&WorkspaceId>,
        inactive_per_workspace: usize,
    ) -> Vec<SessionRow> {
        let owner = self.instance().clone();
        inactive_window(self.list(workspace), inactive_per_workspace)
            .into_iter()
            .map(|summary| SessionRow::of(summary, &owner))
            .collect()
    }

    pub fn inspect(&self, session: &SessionId) -> Result<SessionSummary, HostError> {
        let summary = {
            let sessions = self.lock_sessions();
            sessions.get(session).map(|record| self.summary_of(record))
        };
        summary
            .map(|summary| self.with_resume_candidate(summary))
            .ok_or_else(|| HostError::SessionNotFound(session.clone()))
    }

    pub fn agent_snapshot(&self) -> Vec<AgentSnapshotEntry> {
        self.agent_snapshots.increment();
        self.snapshot_entries(None)
    }

    pub fn count_attach_request(&self) {
        self.attach_requests.increment();
    }

    pub fn count_output_request(&self) {
        self.output_requests.increment();
    }

    pub(crate) fn count_viewport_scan(&self) {
        self.viewport_scans.increment();
    }

    pub fn work_counters(&self) -> Value {
        use crate::work_counters::{
            FOREGROUND_OBSERVATIONS, OWN_PROCESS_CONNECTIONS, PROCESS_LISTINGS, counters_value,
        };
        let broadcasts = self.agent_bus.broadcasts();
        let mut counters = serde_json::Map::new();
        for (name, value) in [
            ("process_listings", PROCESS_LISTINGS.get()),
            ("foreground_observations", FOREGROUND_OBSERVATIONS.get()),
            ("viewport_scans", self.viewport_scans.get()),
            ("agent_bus_session_broadcasts", broadcasts.session.get()),
            (
                "agent_bus_session_removed_broadcasts",
                broadcasts.session_removed.get(),
            ),
            ("agent_bus_event_broadcasts", broadcasts.event.get()),
            ("agent_bus_snapshot_broadcasts", self.agent_snapshots.get()),
            ("own_process_connections", OWN_PROCESS_CONNECTIONS.get()),
            ("session_attach_requests", self.attach_requests.get()),
            ("session_output_requests", self.output_requests.get()),
        ] {
            counters.insert(name.to_string(), json!(value));
        }
        counters_value(counters)
    }

    pub(crate) fn port_watch(&self) -> &crate::port_watch::PortWatch {
        &self.port_watch
    }

    pub(crate) fn live_generation(&self, session: &SessionId) -> Option<SessionGeneration> {
        self.lock_sessions()
            .get(session)
            .filter(|record| record.is_live())
            .map(SessionRecord::generation)
    }

    pub(crate) fn live_panes(&self) -> Vec<crate::port_watch::LivePane> {
        self.lock_sessions()
            .iter()
            .filter(|(_, record)| record.is_live() && record.far.is_none())
            .filter_map(|(session, record)| {
                let generation = record.generation();
                let manifest = record
                    .manifest
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                Some(crate::port_watch::LivePane {
                    session: session.clone(),
                    generation,
                    leader: leader_of(session, &manifest, record.runtime.as_deref())?,
                })
            })
            .collect()
    }

    pub fn ports(
        &self,
        session: &SessionId,
    ) -> Result<paneflow_api::methods::ports::TerminalPorts, HostError> {
        self.inspect(session)?;
        Ok(self.port_watch.ports_of(self, session))
    }

    pub fn stored_ports(
        &self,
        session: &SessionId,
        id: &str,
        offset: usize,
    ) -> Option<paneflow_api::methods::ports::TerminalPorts> {
        self.port_watch.stored(session, id, offset)
    }

    pub fn announced_ports(&self) -> Vec<Value> {
        let far: Vec<_> = self
            .lock_sessions()
            .iter()
            .filter(|(_, record)| record.is_live())
            .filter_map(|(session, record)| {
                Some((session.clone(), Arc::clone(record.far.as_ref()?)))
            })
            .collect();
        self.port_watch
            .announced()
            .into_iter()
            .chain(
                far.into_iter()
                    .filter_map(|(session, far)| Some((session, far.announced_ports()?))),
            )
            .map(|(session, ports)| ports_frame(&session, &ports))
            .collect()
    }

    pub(crate) fn announce_ports(
        &self,
        session: &SessionId,
        ports: &paneflow_api::methods::ports::TerminalPorts,
    ) {
        self.agent_bus.broadcast(&ports_frame(session, ports));
    }

    pub(crate) fn announce_session_change(&self, session: &SessionId) {
        let manifest_of = |sessions: &BTreeMap<SessionId, SessionRecord>| {
            sessions
                .get(session)
                .map(|record| Arc::clone(&record.manifest))
        };
        let Some(announced) = manifest_of(&self.lock_sessions()) else {
            return;
        };
        let Some(entry) = self.snapshot_entries(Some(session)).pop() else {
            return;
        };
        #[cfg(test)]
        self.barrier(Barrier::RowPublish);
        let sessions = self.lock_sessions();
        if manifest_of(&sessions).is_some_and(|held| Arc::ptr_eq(&held, &announced)) {
            self.agent_bus
                .broadcast(&json!({"type": "session", "entry": entry}));
        }
    }

    fn snapshot_entries(&self, only: Option<&SessionId>) -> Vec<AgentSnapshotEntry> {
        let rows_read_in_order: Vec<_> = {
            let sessions = self.lock_sessions();
            sessions
                .iter()
                .filter(|(session, _)| only.is_none_or(|only| only == *session))
                .map(|(_, record)| {
                    let terminal_signals = record
                        .runtime
                        .as_deref()
                        .map(|runtime| {
                            [
                                runtime.output_changed_at_ms(),
                                runtime.bell_at_ms(),
                                runtime.input_at_ms(),
                            ]
                        })
                        .unwrap_or_default();
                    let read_order = self.agent_row_reads.fetch_add(1, Ordering::Relaxed) + 1;
                    (
                        read_order,
                        self.summary_of(record),
                        terminal_signals,
                        record.terminal_signals(),
                        record.far.as_ref().and_then(|far| far.foreground_runtime()),
                    )
                })
                .collect()
        };
        rows_read_in_order
            .into_iter()
            .map(|row| {
                let (read_order, summary, terminal_signals, terminal, remote_foreground) = row;
                let summary = match only {
                    Some(_) => summary,
                    None => without_launch_environment(summary),
                };
                let [output_changed_at_ms, bell_at_ms, input_at_ms] = terminal_signals;
                let sandboxed = summary.manifest.launch.sandbox;
                let program_feed = only
                    .is_none()
                    .then(|| self.program_feed(&summary.manifest.session))
                    .flatten()
                    .map(Box::new);
                AgentSnapshotEntry {
                    read_order,
                    terminal,
                    sandboxed,
                    sandbox_unix_scope: sandboxed && summary.manifest.launch.sandbox_unix_scope,
                    output_changed_at_ms,
                    bell_at_ms,
                    input_at_ms,
                    session: summary.manifest.session,
                    generation: summary.manifest.generation,
                    launch_shell: summary.manifest.launch.shell.clone(),
                    drawn: summary.manifest.launch.drawn,
                    account_env: crate::agent::account_env(&summary.manifest.launch.env),
                    lifecycle: summary.manifest.lifecycle,
                    process: summary.manifest.process,
                    on_another_host: summary.manifest.launch.host.is_some(),
                    workspace: summary.manifest.workspace,
                    title: summary.manifest.title,
                    cwd: Some(summary.manifest.current_cwd.unwrap_or(summary.manifest.cwd)),
                    last_hook: summary.manifest.last_hook,
                    generation_started_at_ms: summary.manifest.generation_started_at_ms,
                    declared_status: summary.manifest.declared_status,
                    program_status_capable: summary.manifest.program_status_capable,
                    program_status_reported: summary.manifest.program_status_reported,
                    facts: summary.manifest.facts,
                    observed_runtime: summary
                        .manifest
                        .runtime
                        .and_then(|runtime| runtime.current_observation),
                    remote_foreground_runtime_id: remote_foreground.map(str::to_owned),
                    host_protocol_version: summary.manifest.host_protocol_version,
                    host_build_id: summary.manifest.host_build_id,
                    program_feed,
                }
            })
            .collect()
    }

    fn launch_env(
        &self,
        session: &SessionId,
        generation: SessionGeneration,
        workspace: Option<&WorkspaceId>,
        user: &BTreeMap<String, String>,
        sandbox: bool,
    ) -> BTreeMap<String, String> {
        let mut env = launch_env(
            session,
            generation,
            workspace,
            &self.home,
            Path::new(&self.identity.endpoint),
            self.helper_dir.as_deref(),
            user,
        );
        if sandbox {
            sandbox_env(&mut env, &self.home, session);
        } else {
            env.insert("TERM".into(), crate::terminfo::terminal_name());
            if workspace.is_some() && !user.contains_key("SSH_AUTH_SOCK") {
                let weak = self.weak.clone();
                let tracked = session.clone();
                let path = self
                    .agent_sockets
                    .ensure(&self.home, session, generation, move || {
                        let host = weak.upgrade()?;
                        let sessions = host.lock_sessions();
                        let manifest = sessions
                            .get(&tracked)?
                            .manifest
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        host.agent_sockets.target(manifest.workspace.as_ref())
                    });
                if let Ok(path) = path {
                    env.insert("SSH_AUTH_SOCK".into(), path.to_string_lossy().into_owned());
                }
            }
        }
        env
    }

    pub fn forward_ssh_agent(
        &self,
        workspace: &WorkspaceId,
        socket: PathBuf,
    ) -> std::io::Result<ForwardedSshAgent> {
        self.agent_sockets
            .forward(workspace, socket)
            .map(|forwarded| ForwardedSshAgent {
                _forwarded: forwarded,
            })
    }

    fn sandbox_plan(
        &self,
        session: &SessionId,
        cwd: &Path,
        user: &BTreeMap<String, String>,
    ) -> crate::sandbox::SandboxPlan {
        let mut plan = crate::sandbox::SandboxPlan::new(
            &self.home,
            session.as_str(),
            cwd,
            [PathBuf::from(&self.identity.endpoint)],
        );
        if let Some(sid) = test_sandbox_sid(user) {
            plan.pane_sid.clone_from(sid);
        }
        if let Some(helper) = self
            .sandbox_helper
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            plan.helper = Ok(helper);
        }
        plan
    }

    pub fn sandbox_inherited_from(
        &self,
        caller: &paneflow_api::Principal,
    ) -> Option<InheritedSandbox> {
        let paneflow_api::Principal::Pane { session, .. } = caller else {
            return None;
        };
        Self::sandbox_of_pane(&self.lock_sessions(), session)
    }

    fn sandbox_of_pane(
        sessions: &BTreeMap<SessionId, SessionRecord>,
        session: &str,
    ) -> Option<InheritedSandbox> {
        let strictest = InheritedSandbox {
            profile: paneflow_config::schema::ProfileSandbox { unix_scope: true },
            folder: None,
        };
        let Some(record) = SessionId::parse(session)
            .ok()
            .and_then(|session| sessions.get(&session))
        else {
            return Some(strictest);
        };
        let manifest = record
            .manifest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        InheritedSandbox::of(&manifest.launch)
    }

    pub fn sandboxes_of(&self, sessions: &[SessionId]) -> HashMap<SessionId, InheritedSandbox> {
        let known = self.lock_sessions();
        sessions
            .iter()
            .filter_map(|session| {
                let manifest = known
                    .get(session)?
                    .manifest
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let launch = &manifest.launch;
                launch.sandbox.then(|| {
                    let opened = || {
                        (manifest.lifecycle != SessionLifecycle::Starting)
                            .then(|| PathBuf::from(&manifest.cwd))
                    };
                    let sandbox = InheritedSandbox {
                        profile: paneflow_config::schema::ProfileSandbox {
                            unix_scope: launch.sandbox_unix_scope,
                        },
                        folder: launch.sandbox_folder.clone().or_else(opened),
                    };
                    (session.clone(), sandbox)
                })
            })
            .collect()
    }

    pub fn confined_as(
        &self,
        caller: &paneflow_api::Principal,
        mut request: CreateSession,
    ) -> CreateSession {
        if let Some(inherited) = self.sandbox_inherited_from(caller) {
            request.sandbox = true;
            request.sandbox_unix_scope |= inherited.profile.unix_scope;
            if request
                .cwd
                .as_deref()
                .is_none_or(|cwd| cwd.trim().is_empty())
            {
                request.cwd = inherited.default_cwd();
            }
            request.env.insert(
                paneflow_config::schema::SANDBOX_FOLDER_ENV.into(),
                inherited.folder_request(),
            );
        }
        request
    }

    pub fn create_for(
        &self,
        caller: &paneflow_api::Principal,
        request: CreateSession,
    ) -> Result<SessionSummary, HostError> {
        self.create(self.confined_as(caller, request))
    }

    pub fn restart_for(
        &self,
        caller: &paneflow_api::Principal,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        resume: Option<&ResumeRequest>,
    ) -> Result<SessionSummary, HostError> {
        let asked_from = self
            .sandbox_inherited_from(caller)
            .map(|inherited| PathBuf::from(inherited.folder_request()));
        self.restart_staying_in(session, generation, resume, asked_from, None, None)
    }

    pub fn use_sandbox_helper(&self, helper: PathBuf) {
        *self
            .sandbox_helper
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(helper);
    }

    #[cfg(test)]
    pub(crate) fn share_one_pane_endpoint(&self, endpoint: PathBuf) {
        self.pane_endpoints.share_one_endpoint(endpoint);
    }

    pub(crate) fn open_pane_endpoint(
        &self,
        session: &SessionId,
        workspace: Option<&WorkspaceId>,
        operation: OperationId,
    ) -> std::io::Result<()> {
        let weak = self.weak_self();
        let serve: crate::pane_endpoint::ServeConnection =
            std::sync::Arc::new(move |connection, principal| {
                if let Some(host) = weak.upgrade() {
                    crate::server::serve_pane_connection(host, connection, principal);
                }
            });
        self.pane_endpoints.ensure(
            &self.home,
            crate::pane_endpoint::PaneIdentity {
                session: session.to_string(),
                workspace: workspace.map(ToString::to_string),
            },
            operation,
            &serve,
        )
    }

    pub fn close_pane_endpoint(&self, session: &SessionId) {
        self.pane_endpoints.close(session.as_str());
        self.agent_sockets.close(session);
    }

    pub fn pane_endpoint_open(&self, session: &SessionId) -> bool {
        self.pane_endpoints.is_open(session.as_str())
    }

    pub fn attribute_agent_tool(&self, params: &Value) -> Result<Value, &'static str> {
        let unnamed = params.get("tool").is_none()
            && params
                .get("hook_payload")
                .and_then(|payload| payload.get("tool"))
                .is_none();
        let session = params
            .get("session")
            .and_then(Value::as_str)
            .and_then(|raw| SessionId::parse(raw).ok());
        let (true, Some(session)) = (unnamed, session) else {
            return Ok(params.clone());
        };
        let Some(tool) = self.pane_runtime_tool(&session) else {
            log::warn!(
                "paneflow-host: agent event dropped for session {session}: {}",
                crate::agent::UNIDENTIFIED_TOOL
            );
            return Err(crate::agent::UNIDENTIFIED_TOOL);
        };
        let mut attributed = params.clone();
        if let Some(object) = attributed.as_object_mut() {
            object.insert("tool".to_string(), Value::String(tool.to_string()));
        }
        Ok(attributed)
    }

    fn pane_runtime_tool(&self, session: &SessionId) -> Option<&'static str> {
        let manifest = Arc::clone(&self.lock_sessions().get(session)?.manifest);
        let guard = manifest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let runtime = guard.runtime.as_ref()?;
        runtime
            .current_observation
            .as_ref()
            .and_then(crate::runtime_observer::RuntimeObservation::runtime)
            .or_else(|| {
                runtime
                    .launch_binding
                    .as_deref()
                    .and_then(paneflow_agent_config::runtime_by_id)
            })
            .and_then(|runtime| runtime.detection.command_aliases.first().copied())
    }

    pub(crate) fn report_foreign_agent_event(
        &self,
        principal: &paneflow_api::Principal,
        params: &Value,
    ) {
        let paneflow_api::Principal::Pane { session, .. } = principal else {
            return;
        };
        let Some(ledger) = SessionId::parse(session)
            .ok()
            .and_then(|caller| Some(Arc::clone(&self.lock_sessions().get(&caller)?.seed)))
        else {
            return;
        };
        let reported = std::mem::replace(
            &mut ledger
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .foreign_event_reported,
            true,
        );
        if reported {
            return;
        }
        let named = params
            .get("session")
            .and_then(Value::as_str)
            .and_then(|raw| SessionId::parse(raw).ok())
            .map_or_else(
                || "an invalid session".to_string(),
                |named| format!("session {named}"),
            );
        log::warn!(
            "paneflow-host: agent event rejected from session {session}: it names {named}, and a pane announces only its own agent; further rejections from this session are not logged"
        );
    }

    pub fn ingest_agent_event(&self, event: &AgentEvent) -> Result<Value, HostError> {
        let (manifest, seed, durability, critical) = {
            let sessions = self.lock_sessions();
            let record = sessions
                .get(&event.session)
                .ok_or_else(|| HostError::SessionNotFound(event.session.clone()))?;
            (
                Arc::clone(&record.manifest),
                Arc::clone(&record.seed),
                Arc::clone(&record.durability),
                Arc::clone(&record.critical),
            )
        };
        let mut ledger = seed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if ledger.removed {
            return Err(HostError::SessionNotFound(event.session.clone()));
        }
        let key = receipt_key(event);
        let hook_event_name = event
            .payload
            .get("hook_event_name")
            .and_then(Value::as_str)
            .unwrap_or_else(|| event.kind.as_str())
            .to_string();
        let revision = {
            let mut guard = manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let generation = guard.generation;
            if event.generation != Some(generation) {
                let reason = match event.generation {
                    None => "the event lacks its captured runtime generation",
                    Some(requested) if requested < generation => {
                        "the event names a generation this session has left"
                    }
                    Some(_) => "the event names a generation this session has not reached",
                };
                let level = if ledger.refusal_reported_for == Some(generation) {
                    log::Level::Debug
                } else {
                    ledger.refusal_reported_for = Some(generation);
                    log::Level::Warn
                };
                log::log!(
                    level,
                    "agent event rejected for session {}: runtime generation {:?} does not match current generation {}: {reason}",
                    event.session,
                    event.generation,
                    generation
                );
                return Ok(json!({
                        "accepted": false,
                        "reason": reason,
                        "revision": guard.hook_revision,
                }));
            }
            if guard.host_instance != self.identity.host_instance {
                return Ok(json!({
                        "accepted": false,
                        "reason": "the event belongs to a previous host instance",
                        "revision": guard.hook_revision,
                }));
            }
            if let Some((_, revision)) = ledger.receipts.iter().find(|(held, _)| *held == key) {
                let revision = *revision;
                drop(guard);
                drop(ledger);
                let persistence_error = self
                    .await_critical_durability(&manifest, &durability, &critical, revision, true)
                    .err();
                return Ok(json!({
                        "accepted": true,
                        "duplicate": true,
                        "durable": persistence_error.is_none(),
                        "persistence_error": persistence_error,
                        "revision": revision,
                }));
            }
            if !paneflow_ipc_client::agent::accepts_event(
                guard.last_hook.as_ref().and_then(|hook| hook.emitted_at_ms),
                event.emitted_at_ms,
            ) {
                return Ok(json!({
                        "accepted": false,
                        "reason": "an out-of-order event never replaces newer accepted state",
                        "revision": guard.hook_revision,
                }));
            }
            let received_at_ms = event.received_at_ms.unwrap_or_else(now_ms);
            let revision = guard.hook_revision.saturating_add(1);
            let mut accepted_frame = event.to_frame(generation);
            accepted_frame["revision"] = json!(revision);
            accepted_frame["received_at_ms"] = json!(received_at_ms);
            let activity_event = match event.kind {
                crate::agent::AgentEventKind::SessionStart
                | crate::agent::AgentEventKind::ToolUse
                | crate::agent::AgentEventKind::SessionEnd => guard
                    .last_hook
                    .as_ref()
                    .and_then(|hook| hook.activity_event.clone()),
                _ => Some(accepted_frame.clone()),
            };
            let record = crate::manifest::HookRecord {
                event: Some(accepted_frame.clone()),
                activity_event,
                hook_event_name,
                tool: event.tool.clone(),
                tool_name: event.tool_name.clone(),
                pid: event.pid,
                runtime_generation: generation,
                provider_session_id: payload_text(event, "session_id"),
                transcript_path: payload_text(event, "transcript_path"),
                emitted_at_ms: event.emitted_at_ms,
                received_at_ms,
            };
            let mut snapshot = guard.clone();
            snapshot.last_hook = Some(record);
            snapshot.hook_revision = revision;
            snapshot.updated_at_ms = now_ms();
            let encoded = serde_json::to_vec_pretty(&snapshot)
                .map_err(|error| HostError::InvalidRequest(error.to_string()))?;
            if encoded.len() as u64 > crate::manifest::MAX_MANIFEST_BYTES {
                return Err(HostError::InvalidRequest(
                    "the event exceeds the recoverable session manifest size limit".to_string(),
                ));
            }
            *guard = snapshot;
            #[cfg(test)]
            self.barrier(Barrier::HookPublish);
            self.publish_agent_frame(&accepted_frame);
            revision
        };
        if ledger.receipts.len() >= MAX_HOOK_RECEIPTS {
            ledger.receipts.pop_front();
        }
        ledger.receipts.push_back((key, revision));
        drop(ledger);
        let persistence_error = self
            .await_critical_durability(&manifest, &durability, &critical, revision, false)
            .err();
        Ok(json!({
                "accepted": true,
                "durable": persistence_error.is_none(),
                "persistence_error": persistence_error,
                "revision": revision,
        }))
    }

    pub fn publish_plan_limits(&self, params: &Value) -> Result<Value, HostError> {
        let session = params
            .get("session")
            .and_then(Value::as_str)
            .and_then(|raw| SessionId::parse(raw).ok())
            .ok_or_else(|| HostError::InvalidRequest("missing or invalid session".to_string()))?;
        let workspace = {
            let sessions = self.lock_sessions();
            let record = sessions
                .get(&session)
                .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
            let manifest = record
                .manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            manifest.workspace.clone()
        };
        let payload = params.get("hook_payload").unwrap_or(&Value::Null);
        let rate_limits = match payload.get("rate_limits") {
            Some(limits @ Value::Object(_)) => limits.clone(),
            None | Some(Value::Null) => Value::Null,
            Some(_) => {
                return Err(HostError::InvalidRequest(
                    "rate_limits must be an object or null".to_string(),
                ));
            }
        };
        if serde_json::to_vec(&rate_limits)
            .map_or(true, |bytes| bytes.len() > MAX_PLAN_LIMITS_BYTES)
        {
            return Err(HostError::InvalidRequest(format!(
                "rate_limits exceeds {MAX_PLAN_LIMITS_BYTES} bytes"
            )));
        }
        let config_dir = payload
            .get("config_dir")
            .and_then(Value::as_str)
            .map(crate::agent::clamp_text)
            .filter(|dir| !dir.is_empty())
            .ok_or_else(|| HostError::InvalidRequest("missing config_dir".to_string()))?;
        let provider_session_id = payload
            .get("session_id")
            .and_then(Value::as_str)
            .map(crate::agent::clamp_text);
        self.publish_agent_frame(&json!({
            "type": PLAN_LIMITS_FRAME,
            "session": session,
            "workspace": workspace,
            "agent": params.get("tool").and_then(Value::as_str).map(crate::agent::clamp_text),
            "config_dir": config_dir,
            "provider_session_id": provider_session_id,
            "rate_limits": rate_limits,
            "emitted_at_ms": params.get("emitted_at_ms").and_then(Value::as_u64),
            "received_at_ms": now_ms(),
        }));
        Ok(json!({"accepted": true}))
    }

    pub fn create(&self, request: CreateSession) -> Result<SessionSummary, HostError> {
        self.create_noting(request, None, &mut None)
    }

    pub fn create_noting(
        &self,
        request: CreateSession,
        drawn: Option<crate::drawn::DrawnProgram>,
        created_as: &mut Option<CreatedSession>,
    ) -> Result<SessionSummary, HostError> {
        self.create_noting_output(request, drawn, created_as, None)
    }

    pub fn create_noting_output(
        &self,
        request: CreateSession,
        drawn: Option<crate::drawn::DrawnProgram>,
        created_as: &mut Option<CreatedSession>,
        output: Option<&crate::stream::LaunchOutput>,
    ) -> Result<SessionSummary, HostError> {
        self.create_with(request, drawn, created_as, None, output)
    }

    pub fn known_server(
        &self,
        id: &str,
    ) -> Result<paneflow_api::methods::hosts::Host, paneflow_wire::ApiError> {
        self.control_shared().known_host(self.home(), id)
    }

    pub fn create_far(
        &self,
        host: &str,
        asked: &crate::far::FarRequest,
        session: SessionId,
        workspace: Option<WorkspaceId>,
    ) -> Result<crate::far::FarSession, crate::far::FarError> {
        let record = self.known_server(host)?;
        let opened = match crate::far::Far::open(&self.machines, &record, self.home(), asked)? {
            crate::far::FarOpening::Terminal(terminal) => terminal,
            crate::far::FarOpening::Block(block, variant) => {
                block.shown_by(self.weak_self());
                return Ok(crate::far::FarSession {
                    created: None,
                    types_its_command: true,
                    variant: Some(variant),
                    block: Some(block),
                });
            }
        };
        if let Err(error) = opened.terminal.save_record(self.home(), &session) {
            opened.terminal.end();
            return Err(HostError::Storage(format!(
                "cannot save the location of remote terminal {session}: {error}"
            ))
            .into());
        }
        opened.terminal.shown_by(self.weak_self(), session.clone());
        let request = CreateSession {
            session: Some(session),
            workspace,
            title: asked.label.clone(),
            ..CreateSession::default()
        };
        let mut created = None;
        self.create_with(
            request,
            None,
            &mut created,
            Some(Arc::clone(&opened.terminal)),
            None,
        )
        .inspect_err(|_| opened.terminal.end())?;
        Ok(crate::far::FarSession {
            created,
            types_its_command: opened.types_its_command,
            variant: opened.variant,
            block: None,
        })
    }

    pub fn host_id_of(&self, record: &str) -> Option<String> {
        self.machines.host_id_of(record)
    }

    pub fn call_far_surface(
        &self,
        session: &SessionId,
        client: Option<&str>,
        request: crate::far::FarSurfaceRequest,
    ) -> Result<Value, crate::far::FarError> {
        self.connected_far_terminal(session)?
            .surface_request(client, request)
    }

    pub fn stream_far_surface(
        &self,
        session: &SessionId,
        stream: crate::worker_lane::SurfaceStream,
        comes_back: bool,
    ) {
        use paneflow_wire::bytes::EndCode;
        match self.connected_far_terminal(session) {
            Ok(far) => far.surface_stream(stream),
            Err(error) if comes_back || matches!(error, HostError::LaunchPending(_)) => {
                stream.bytes.end(EndCode::ReconnectRequired);
            }
            Err(_) => stream.bytes.end(EndCode::SurfaceClosed),
        }
    }

    pub(crate) fn note_far_owner(&self, session: &SessionId, owner: Option<&str>) {
        let far = self
            .lock_sessions()
            .get(session)
            .and_then(|record| record.far.clone());
        if let Some(far) = far {
            far.owned_by(owner.map(str::to_owned));
        }
    }

    fn create_with(
        &self,
        mut request: CreateSession,
        drawn: Option<crate::drawn::DrawnProgram>,
        created_as: &mut Option<CreatedSession>,
        far: Option<Arc<crate::far::Far>>,
        output: Option<&crate::stream::LaunchOutput>,
    ) -> Result<SessionSummary, HostError> {
        let requested = Instant::now();
        let respond_by = requested + self.timings.launch_response_budget;
        let write_by = requested + self.timings.launch_write_window();
        if let Some(asked) = request
            .env
            .remove(paneflow_config::schema::SANDBOX_REQUEST_ENV)
        {
            let Some(sandbox) = paneflow_config::schema::ProfileSandbox::from_request(&asked)
            else {
                return Err(HostError::InvalidRequest(format!(
                    "{} names an unknown sandbox {asked:?}; the pane does not start unsandboxed",
                    paneflow_config::schema::SANDBOX_REQUEST_ENV
                )));
            };
            request.sandbox = true;
            request.sandbox_unix_scope |= sandbox.unix_scope;
        }
        let sandbox_folder = request
            .env
            .remove(paneflow_config::schema::SANDBOX_FOLDER_ENV)
            .map(PathBuf::from)
            .filter(|_| request.sandbox);
        if request.args.len() > MAX_LAUNCH_ARGS {
            return Err(HostError::InvalidRequest(format!(
                "at most {MAX_LAUNCH_ARGS} launch arguments are accepted"
            )));
        }
        if request.env.len().saturating_add(request.unset_env.len()) > MAX_LAUNCH_ENV_ENTRIES {
            return Err(HostError::InvalidRequest(format!(
                "at most {MAX_LAUNCH_ENV_ENTRIES} environment entries are accepted"
            )));
        }
        request
            .unset_env
            .retain(|key| crate::env::is_valid_env_name(key));
        request.env.retain(|key, _| {
            !request.unset_env.iter().any(|removed| {
                if cfg!(windows) {
                    key.eq_ignore_ascii_case(removed)
                } else {
                    key == removed
                }
            })
        });
        if let Some(appearance) = &request.appearance {
            appearance.validate()?;
        }
        if let Some(cell) = request.cell {
            cell.validate()?;
        }
        if self.is_shutting_down() {
            return Err(HostError::ShuttingDown);
        }
        let session = request.session.clone().unwrap_or_default();
        let cwd = launch_cwd(request.cwd.as_deref(), request.sandbox);
        if let Some(program) = &drawn {
            request.shell = Some(program.name.clone());
            request.args.clear();
            request.resume = None;
        }
        let shell = match request
            .shell
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(shell) => shell.to_string(),
            None if far.is_some() => String::new(),
            None => {
                let (shell, args) = default_shell();
                if request.args.is_empty() {
                    request.args = args;
                }
                shell
            }
        };
        let cols = request.cols.filter(|c| *c > 0).unwrap_or(DEFAULT_COLS);
        let rows = request.rows.filter(|r| *r > 0).unwrap_or(DEFAULT_ROWS);
        validate_dimensions(cols, rows)?;
        let env = self.launch_env(
            &session,
            SessionGeneration::FIRST,
            request.workspace.as_ref(),
            &request.env,
            request.sandbox,
        );
        let sandbox = request.sandbox.then(|| {
            self.sandbox_plan(&session, &cwd, &request.env)
                .with_pathname_unix_scope(request.sandbox_unix_scope)
                .staying_in(sandbox_folder.clone())
        });
        let launch = SessionLaunch {
            shell: shell.clone(),
            args: request.args.clone(),
            env: request
                .env
                .iter()
                .filter(|(key, _)| crate::env::is_valid_env_name(key))
                .filter(|(key, _)| !crate::env::is_forbidden_child_env_key(key))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
            unset_env: request.unset_env.clone(),
            cols,
            rows,
            sandbox: request.sandbox,
            sandbox_unix_scope: request.sandbox && request.sandbox_unix_scope,
            sandbox_folder,
            drawn: drawn.is_some(),
            host: far.as_ref().map(|far| far.record().to_owned()),
            profile: request.profile,
        };
        let created = now_ms();
        let manifest = Arc::new(Mutex::new(SessionManifest {
            schema: MANIFEST_SCHEMA_VERSION,
            session: session.clone(),
            workspace: request.workspace.clone(),
            generation: SessionGeneration::FIRST,
            host_instance: self.identity.host_instance.clone(),
            cwd: cwd.display().to_string(),
            launch,
            lifecycle: SessionLifecycle::Starting,
            process: None,
            process_session: None,
            name: request.title.clone(),
            title: request.title.clone(),
            current_cwd: None,
            last_hook: None,
            hook_revision: 0,
            generation_started_at_ms: Some(created),
            declared_status: None,
            program_status_capable: false,
            program_status_reported: false,
            facts: Default::default(),
            runtime: None,
            final_output: None,
            program_resume: Default::default(),
            host_protocol_version: HOST_PROTOCOL_VERSION,
            host_build_id: crate::protocol::host_build_id(),
            created_at_ms: created,
            updated_at_ms: created,
        }));
        let operation = self.next_operation();
        let durability;
        let outlives_a_removal;
        {
            let mut sessions = self.admit_launch(
                self.lock_sessions(),
                requested + self.timings.launch_admission_deadline,
                |sessions| {
                    if sessions.contains_key(&session) {
                        return Err(HostError::SessionExists {
                            session: session.clone(),
                        });
                    }
                    Ok(())
                },
            )?;
            let mut record = SessionRecord::fresh(Arc::clone(&manifest));
            record.appearance = request.appearance.clone();
            record.far.clone_from(&far);
            record.cell = request.cell;
            record.drawn.clone_from(&drawn);
            record.launch = Some(PendingLaunch {
                operation,
                generation: SessionGeneration::FIRST,
                cancel: None,
                cancelled: None,
                fallback_owner: None,
                early_start: None,
                child: LaunchChild::NotStarted,
                replaced_leader: None,
                late_restore: false,
                replaces_restore: false,
            });
            self.persistence.reserve_final(&record.durability);
            durability = Arc::clone(&record.durability);
            outlives_a_removal = self.persistence.claim(&session, &durability);
            sessions.insert(session.clone(), record);
            *created_as = Some(CreatedSession {
                session: session.clone(),
                record: Arc::downgrade(&manifest),
            });
        }
        let session_dir = self.session_data_dir(&session);
        let prepared = self
            .persistence
            .wait_for_the_previous_holder(
                &session,
                write_by.min(Instant::now() + self.timings.critical_write_deadline),
            )
            .map_err(|error| {
                HostError::Storage(format!(
                    "the previous record of {session} is not deleted yet: {error}"
                ))
            })
            .and_then(|()| {
                if outlives_a_removal {
                    crate::manifest::remove_session_data(&self.home, &session);
                }
                std::fs::create_dir_all(&session_dir).map_err(|error| {
                    HostError::Storage(format!(
                        "cannot create session data directory {}: {error}",
                        session_dir.display()
                    ))
                })
            })
            .and_then(|()| {
                self.persist_before_launch(&manifest, &durability, write_by)
                    .map_err(|error| HostError::Storage(manifest_not_written(&error)))
            });
        let unwritten = match prepared {
            Ok(unwritten) => unwritten,
            Err(error) => {
                let mut sessions = self.lock_sessions();
                if sessions
                    .get(&session)
                    .and_then(|record| record.launch.as_ref())
                    .is_some_and(|launch| launch.operation == operation)
                {
                    sessions.remove(&session);
                }
                drop(sessions);
                self.launch_slots.notify_all();
                self.persistence.remove(&session, &durability);
                return Err(error);
            }
        };
        let gate = unwritten.map(|write| {
            once_written(&session, write, |error| manifest_not_written(&error), || {})
        });

        let settings = self.current_spawn_settings();
        let mut args = request.args;
        let mut env = env;
        let mut cwd = cwd;
        if let Some(resume) = request.resume.as_ref() {
            let snapshot = manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let view = resume::ShellView {
                shell: &shell,
                args: &args,
                env: &request.env,
            };
            let planned = self
                .plan_resume(&view, &snapshot, resume, false)
                .and_then(|plan| {
                    self.write_resume_handoff(&session, &plan)
                        .map(|files| (plan, files))
                });
            match planned {
                Ok((plan, files)) => {
                    crate::resume_launch::deliver(
                        plan.delivery,
                        &plan.launcher,
                        files.handoff(),
                        &mut args,
                        &mut env,
                    );
                    files.leave_to_the_launcher();
                    if sandbox.is_none()
                        && let Some(resumed) = plan.shell_cwd.clone()
                    {
                        manifest
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .cwd = resumed.display().to_string();
                        cwd = resumed;
                    }
                    self.note_resume_attempt(&session, plan.report(AttemptOutcome::Prepared));
                }
                Err(refusal) => {
                    self.note_resume_attempt(
                        &session,
                        resume::refused_report(refusal, resume.record),
                    );
                }
            }
        }
        let spec = SpawnSpec {
            shell,
            args,
            cwd,
            env,
            unset_env: request.unset_env,
            cols,
            rows,
            scrollback_lines: request
                .profile
                .cap_scrollback_lines(settings.scrollback_lines),
            appearance: request.appearance,
            cell: request.cell,
            xt_checksum: settings.xt_checksum,
            session: Some(session.clone()),
            sandbox,
            program_resume: None,
            drawn: drawn.clone(),
            far,
            timings: self.timings,
            sleep_room: self.sleep_room.clone(),
        };
        let created = self.launch(
            session,
            manifest,
            LaunchPlan { spec, output, gate },
            SessionGeneration::FIRST,
            operation,
            respond_by,
        );
        if created.is_ok() {
            self.trim_terminated_records();
        }
        created
    }

    fn admit_launch<'a>(
        &'a self,
        mut sessions: std::sync::MutexGuard<'a, BTreeMap<SessionId, SessionRecord>>,
        deadline: Instant,
        precheck: impl Fn(&BTreeMap<SessionId, SessionRecord>) -> Result<(), HostError>,
    ) -> Result<std::sync::MutexGuard<'a, BTreeMap<SessionId, SessionRecord>>, HostError> {
        let attempts = self.shutdown_attempts.load(Ordering::Acquire);
        loop {
            precheck(&sessions)?;
            if self.is_shutting_down() || self.shutdown_attempts.load(Ordering::Acquire) != attempts
            {
                return Err(HostError::ShuttingDown);
            }
            let pending = pending_launches(&sessions)
                .filter(|launch| !launch.late_restore)
                .count();
            if pending < MAX_PENDING_LAUNCHES {
                return Ok(sessions);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(HostError::Busy(format!(
                    "{pending} launches are still unresolved after waiting {:?}; retry when one finishes",
                    self.timings.launch_admission_deadline
                )));
            }
            sessions = self
                .launch_slots
                .wait_timeout(sessions, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }

    pub fn restart(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<SessionSummary, HostError> {
        self.restart_with(session, generation, None)
    }

    pub fn restart_with(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        resume: Option<&ResumeRequest>,
    ) -> Result<SessionSummary, HostError> {
        self.restart_staying_in(session, generation, resume, None, None, None)
    }

    fn launch_to_restart(&self, session: &SessionId, ran: &SessionLaunch) -> SessionLaunch {
        if ran.drawn || ran.host.is_some() {
            return SessionLaunch {
                args: Vec::new(),
                ..ran.clone()
            };
        }
        self.worker_lane
            .get()
            .and_then(|lane| lane.shell_to_reopen(session, ran))
            .unwrap_or_else(|| crate::resume_launch::as_a_shell(ran, default_shell))
    }

    fn restart_staying_in(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        resume: Option<&ResumeRequest>,
        asked_from: Option<PathBuf>,
        far: Option<Arc<crate::far::Far>>,
        restore: Option<&RestoreTicket>,
    ) -> Result<SessionSummary, HostError> {
        let requested = Instant::now();
        let respond_by = requested + self.timings.launch_response_budget;
        let write_by = requested + self.timings.launch_write_window();
        if self.is_shutting_down() {
            return Err(HostError::ShuttingDown);
        }
        let prior = {
            let sessions = self.lock_sessions();
            let record = sessions
                .get(session)
                .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
            let current = record
                .manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let Some(requested) = generation
                && requested != current.generation
            {
                return Err(HostError::GenerationMismatch {
                    session: session.clone(),
                    current: current.generation,
                    requested,
                });
            }
            saved_sessions::refuse_withdrawn(record, restore)?;
            self.refuse_replacement(session, record, &current, far.as_deref())?;
            current
        };
        #[cfg(test)]
        self.barrier(Barrier::RestartChecked);
        let drawn = if prior.launch.drawn {
            let known = {
                let sessions = self.lock_sessions();
                sessions
                    .get(session)
                    .and_then(|record| record.drawn.clone())
            };
            let program = known.or_else(|| self.worker_lane.get()?.drawing_of(session));
            Some(program.ok_or_else(|| {
                HostError::InvalidRequest(format!(
                    "nothing draws session {session} any more; close its pane"
                ))
            })?)
        } else {
            None
        };
        let launch = self.launch_to_restart(session, &prior.launch);
        let cwd = resume::restart_cwd(&prior);
        let next = prior.generation.next();
        let operation = self.next_operation();
        let seed = {
            let sessions = self.lock_sessions();
            Arc::clone(
                &sessions
                    .get(session)
                    .ok_or_else(|| HostError::SessionNotFound(session.clone()))?
                    .seed,
            )
        };
        let mut ledger = seed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if ledger.removed {
            return Err(HostError::SessionNotFound(session.clone()));
        }
        let session_dir = self.session_data_dir(session);
        std::fs::create_dir_all(&session_dir).map_err(|error| {
            HostError::Storage(format!(
                "cannot create session data directory {}: {error}",
                session_dir.display()
            ))
        })?;
        let planned = resume.map(|request| {
            let view = resume::ShellView {
                shell: &launch.shell,
                args: &launch.args,
                env: &launch.env,
            };
            self.plan_resume(&view, &prior, request, false)
                .and_then(|plan| {
                    self.write_resume_handoff(session, &plan)
                        .map(|files| (plan, files))
                })
                .map_err(|refusal| (refusal, request.record))
        });
        let settings = self.current_spawn_settings();
        let (manifest, spec, durability, attempt_files, prior_attempt) = {
            let mut sessions = self.admit_launch(
                self.lock_sessions(),
                requested + self.timings.launch_admission_deadline,
                |sessions| {
                    let record = sessions
                        .get(session)
                        .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
                    let current = record
                        .manifest
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone();
                    if current.generation != prior.generation {
                        return Err(HostError::GenerationMismatch {
                            session: session.clone(),
                            current: current.generation,
                            requested: prior.generation,
                        });
                    }
                    saved_sessions::refuse_withdrawn(record, restore)?;
                    self.refuse_replacement(session, record, &current, far.as_deref())
                },
            )?;
            let record = sessions
                .get_mut(session)
                .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
            record.stays_stopped = false;
            let manifest = Arc::clone(&record.manifest);
            let mut guard = manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let replaced_leader = leader_of(session, &guard, record.runtime.as_deref());
            guard.generation = next;
            guard.host_instance = self.identity.host_instance.clone();
            guard.lifecycle = SessionLifecycle::Starting;
            guard.process = None;
            guard.process_session = None;
            guard.current_cwd = None;
            guard.last_hook = None;
            guard.generation_started_at_ms = Some(now_ms());
            guard.declared_status = None;
            guard.program_status_capable = false;
            guard.program_status_reported = false;
            guard.facts.foreground = None;
            guard.facts.program_records.clear();
            self.reset_program_records(session);
            guard.runtime = None;
            guard.final_output = None;
            self.completed_records.notify_all();
            guard.host_protocol_version = HOST_PROTOCOL_VERSION;
            guard.host_build_id = crate::protocol::host_build_id();
            guard.launch.shell.clone_from(&launch.shell);
            guard.launch.args.clone_from(&launch.args);
            guard.launch.env.clone_from(&launch.env);
            let prior_attempt = record.resume_attempt.take();
            let mut refused_cwd = None;
            let resumed = match planned {
                Some(Ok((plan, files))) => {
                    let bound = match plan.record {
                        Some((id, revision)) => {
                            guard
                                .program_resume
                                .get(id)
                                .is_some_and(|record| record.revision == revision)
                                && guard
                                    .program_resume
                                    .begin_attempt(id, plan.attempt.clone())
                                    .is_ok()
                        }
                        None => true,
                    };
                    if bound {
                        log::info!(
                            "paneflow-host: session {session}: resuming {}{}",
                            plan.handoff
                                .argv
                                .first()
                                .map_or_else(String::new, |program| {
                                    crate::resume_rules::program_name(program)
                                }),
                            plan.rule
                                .as_deref()
                                .map_or_else(String::new, |rule| format!(" under rule {rule}"))
                        );
                        record.resume_attempt = Some(plan.report(AttemptOutcome::Prepared));
                        Some((plan, files))
                    } else {
                        record.resume_attempt = Some(resume::refused_report(
                            ResumeRefusal::UnknownRecord,
                            plan.record.map(|(id, _)| id),
                        ));
                        None
                    }
                }
                Some(Err((refusal, id))) => {
                    let refused = id.and_then(|id| guard.program_resume.get(id));
                    log::info!(
                        "paneflow-host: session {session}: {} comes back as a shell: {}",
                        refused.and_then(|record| record.argv.first()).map_or_else(
                            || "the program".to_owned(),
                            |program| crate::resume_rules::program_name(program)
                        ),
                        refusal.reason()
                    );
                    refused_cwd = refused
                        .filter(|_| !refusal.drops_the_record() && !guard.launch.sandbox)
                        .map(|record| PathBuf::from(&record.cwd))
                        .filter(|cwd| cwd.is_dir());
                    if refusal == ResumeRefusal::SharedFolder
                        && let Some(record) = refused.cloned()
                    {
                        self.remember_shared_folder(session, record);
                    }
                    if (refusal.drops_the_record() || refusal == ResumeRefusal::SharedFolder)
                        && let Some(id) = id
                    {
                        let _ = guard.program_resume.discard(id);
                    }
                    record.resume_attempt = Some(resume::refused_report(refusal, id));
                    None
                }
                None => None,
            };
            let _ = guard
                .program_resume
                .drop_open_attempts_except(resumed.as_ref().map(|(plan, _)| &plan.attempt));
            let cwd = resumed
                .as_ref()
                .and_then(|(plan, _)| plan.shell_cwd.clone())
                .or(refused_cwd)
                .unwrap_or(cwd);
            guard.cwd = cwd.display().to_string();
            guard.updated_at_ms = now_ms();
            let env = self.launch_env(
                &guard.session,
                next,
                guard.workspace.as_ref(),
                &guard.launch.env,
                guard.launch.sandbox,
            );
            let sandbox = guard.launch.sandbox.then(|| {
                self.sandbox_plan(&guard.session, &cwd, &guard.launch.env)
                    .with_pathname_unix_scope(guard.launch.sandbox_unix_scope)
                    .staying_in(guard.launch.sandbox_folder.clone().or(asked_from))
            });
            let mut env = env;
            let mut args = launch.args.clone();
            if let Some((plan, files)) = &resumed {
                crate::resume_launch::deliver(
                    plan.delivery,
                    &plan.launcher,
                    files.handoff(),
                    &mut args,
                    &mut env,
                );
            }
            let attempt_files = resumed.map(|(_, files)| files);
            let spec = SpawnSpec {
                shell: guard.launch.shell.clone(),
                args,
                cwd,
                env,
                unset_env: guard.launch.unset_env.clone(),
                cols: guard.launch.cols,
                rows: guard.launch.rows,
                scrollback_lines: guard
                    .launch
                    .profile
                    .cap_scrollback_lines(settings.scrollback_lines),
                appearance: record.appearance.clone(),
                cell: record.cell,
                xt_checksum: settings.xt_checksum,
                session: Some(guard.session.clone()),
                program_resume: None,
                far: far.clone(),
                sandbox,
                drawn: drawn.clone(),
                timings: self.timings,
                sleep_room: self.sleep_room.clone(),
            };
            drop(guard);
            record.drawn = drawn;
            record.far.clone_from(&far);
            record.launch = Some(PendingLaunch {
                operation,
                generation: next,
                cancel: None,
                cancelled: None,
                fallback_owner: None,
                early_start: None,
                child: LaunchChild::NotStarted,
                replaced_leader,
                late_restore: false,
                replaces_restore: restore.is_none(),
            });
            record.durability.clear_error();
            self.persistence.reserve_final(&record.durability);
            (
                manifest,
                spec,
                Arc::clone(&record.durability),
                attempt_files,
                prior_attempt,
            )
        };
        #[cfg(test)]
        self.barrier(Barrier::RestartPersist);
        #[cfg(not(test))]
        self.barrier(());
        let unwritten = match self.persist_before_launch(&manifest, &durability, write_by) {
            Ok(unwritten) => unwritten,
            Err(error) => {
                let mut sessions = self.lock_sessions();
                if let Some(record) = sessions.get_mut(session)
                    && record
                        .launch
                        .as_ref()
                        .is_some_and(|launch| launch.operation == operation)
                {
                    record.launch = None;
                    record.resume_attempt = prior_attempt;
                    *record
                        .manifest
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = prior;
                    drop(sessions);
                    drop(ledger);
                    self.launch_slots.notify_all();
                    if let Err(unsaved) =
                        self.persist_final_before(&manifest, &durability, respond_by)
                    {
                        return Err(HostError::Storage(format!(
                            "cannot write the restart of {session}: {error}; the previous state is not saved yet: {unsaved}"
                        )));
                    }
                }
                return Err(HostError::Storage(format!(
                    "cannot write the restart of {session}; the previous state is kept: {error}"
                )));
            }
        };
        let kept = attempt_files
            .as_ref()
            .map(|files| files.handoff().to_path_buf());
        let forget_earlier_handoffs =
            move || crate::resume_launch::remove_handoffs_except(&session_dir, kept.as_deref());
        let gate = match unwritten {
            Some(write) => Some(once_written(
                session,
                write,
                {
                    let session = session.clone();
                    move |error| format!("cannot write the restart of {session}: {error}")
                },
                forget_earlier_handoffs,
            )),
            None => {
                forget_earlier_handoffs();
                None
            }
        };
        if let Some(files) = attempt_files {
            files.leave_to_the_launcher();
        }
        ledger.receipts.clear();
        drop(ledger);
        self.launch(
            session.clone(),
            manifest,
            LaunchPlan {
                spec,
                output: None,
                gate,
            },
            next,
            operation,
            respond_by,
        )
    }

    fn refuse_replacement(
        &self,
        session: &SessionId,
        record: &SessionRecord,
        current: &SessionManifest,
        far: Option<&crate::far::Far>,
    ) -> Result<(), HostError> {
        if record.remote_close_queued {
            return Err(HostError::SessionNotFound(session.clone()));
        }
        if record.launch.is_some() {
            return Err(HostError::LaunchPending(session.clone()));
        }
        if current.launch.host.as_deref() != far.map(crate::far::Far::record) && !record.is_live() {
            return Err(HostError::InvalidRequest(
                "a terminal of another machine does not start again here; create a new one".into(),
            ));
        }
        if record.is_live() || current.lifecycle == SessionLifecycle::Starting {
            return Err(HostError::SessionLive(session.clone()));
        }
        if let Some(reason) = record
            .runtime
            .as_deref()
            .and_then(SessionRuntime::unverified)
        {
            return Err(HostError::OwnershipUnresolved {
                session: session.clone(),
                reason,
            });
        }
        if let Some(runtime) = record.runtime.as_deref()
            && runtime.descendants_unresolved() > 0
        {
            return Err(HostError::OwnershipUnresolved {
                session: session.clone(),
                reason: format!(
                    "{} descendant process(es) of the previous generation are unresolved",
                    runtime.descendants_unresolved()
                ),
            });
        }
        if let SessionLifecycle::Unverified { reason } = &current.lifecycle
            && current.host_instance == self.identity.host_instance
        {
            return Err(HostError::OwnershipUnresolved {
                session: session.clone(),
                reason: reason.clone(),
            });
        }
        Ok(())
    }

    fn launch(
        &self,
        session: SessionId,
        manifest: Arc<Mutex<SessionManifest>>,
        plan: LaunchPlan<'_>,
        generation: SessionGeneration,
        operation: OperationId,
        respond_by: Instant,
    ) -> Result<SessionSummary, HostError> {
        let LaunchPlan {
            mut spec,
            output,
            gate,
        } = plan;
        let durability = {
            let sessions = self.lock_sessions();
            sessions
                .get(&session)
                .map(|record| Arc::clone(&record.durability))
                .unwrap_or_default()
        };
        if spec.sandbox.is_some() {
            let workspace = manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .workspace
                .clone();
            if let Err(error) = self.open_pane_endpoint(&session, workspace.as_ref(), operation) {
                return Err(self.refuse_launch(
                    &session,
                    operation,
                    format!("cannot create the sandboxed pane's endpoint: {error}"),
                    respond_by,
                ));
            }
        }
        let settings = self.current_spawn_settings();
        let token = (spec.far.is_none()
            && settings.advertises_program_resume
            && crate::program_resume::token_allowed(
                self.elevated.load(Ordering::Acquire),
                settings.accept_elevated,
            ))
        .then(crate::program_resume::PaneToken::generate)
        .flatten();
        spec.program_resume.clone_from(&token);
        let observer = self.observer_for(
            Arc::clone(&manifest),
            durability,
            generation,
            operation,
            token,
        );
        let launched = SessionRuntime::launch_with_output(spec, generation, observer, output, gate);
        let handle = match launched {
            Ok(handle) => handle,
            Err(error) => {
                return Err(self.refuse_launch(&session, operation, error.0, respond_by));
            }
        };
        {
            let mut sessions = self.lock_sessions();
            match sessions.get_mut(&session).and_then(|record| {
                record
                    .launch
                    .as_mut()
                    .filter(|launch| launch.operation == operation)
            }) {
                Some(launch) => {
                    launch.cancel = Some(handle.canceller());
                    if launch.cancelled.is_some() {
                        handle.cancel();
                    }
                }
                None => {
                    handle.cancel();
                    drop(sessions);
                    self.own_late_launch(session.clone(), operation, handle);
                    return Err(HostError::SessionNotFound(session));
                }
            }
        }
        #[cfg(test)]
        self.barrier(Barrier::StartAwaited);
        let startup_wait = respond_by.saturating_duration_since(Instant::now());
        match handle.wait(startup_wait) {
            LaunchWait::Ready(runtime) | LaunchWait::Recovery(runtime) => {
                self.commit_launch(&session, operation, runtime, respond_by)
            }
            LaunchWait::Failed(reason) => {
                Err(self.refuse_launch(&session, operation, reason, respond_by))
            }
            LaunchWait::Pending(handle) => {
                log::warn!(
                    "paneflow-host: session {session} did not start within {startup_wait:?}; the launch stays owned until it resolves"
                );
                let still_starting = self
                    .inspect(&session)
                    .ok()
                    .filter(|known| known.launch_operation == Some(operation));
                self.own_late_launch(session.clone(), operation, handle);
                still_starting.ok_or(HostError::SessionNotFound(session))
            }
        }
    }

    pub fn wait_for_restored_session(
        &self,
        session: &SessionId,
        expected: SessionGeneration,
        deadline: Instant,
    ) -> Result<(), HostError> {
        let (sessions, _) = self
            .launch_slots
            .wait_timeout_while(
                self.lock_sessions(),
                deadline.saturating_duration_since(Instant::now()),
                |sessions| {
                    sessions
                        .get(session)
                        .is_some_and(|record| record.launch.is_some())
                },
            )
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let record = sessions
            .get(session)
            .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
        if record.launch.is_some() {
            return Err(HostError::LaunchPending(session.clone()));
        }
        let summary = self.summary_of(record);
        if summary.manifest.generation != expected {
            return Err(HostError::GenerationMismatch {
                session: session.clone(),
                current: summary.manifest.generation,
                requested: expected,
            });
        }
        if let Some(reason) = summary.launch_failure() {
            return Err(HostError::SpawnFailed {
                session: session.clone(),
                reason,
            });
        }
        if !summary.live {
            return Err(HostError::SessionNotLive(session.clone()));
        }
        Ok(())
    }

    fn own_late_launch(
        &self,
        session: SessionId,
        operation: OperationId,
        handle: crate::runtime::LaunchHandle,
    ) {
        let host = self.weak_self();
        let named = session.clone();
        let retained = Arc::new(Mutex::new(Some(handle)));
        let task_retained = Arc::clone(&retained);
        let task = move || {
            let Some(mut handle) = task_retained
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            else {
                return;
            };
            let outcome = loop {
                match handle.wait(LATE_LAUNCH_WAIT) {
                    LaunchWait::Pending(again) => handle = again,
                    other => break other,
                }
            };
            let Some(host) = host.upgrade() else {
                if let LaunchWait::Ready(runtime) | LaunchWait::Recovery(runtime) = outcome {
                    let _ = runtime.stop();
                }
                return;
            };
            host.settle_late_launch(&session, operation, outcome);
        };
        #[cfg(test)]
        let fail_spawn = self.fail_launch_owner_spawn.swap(false, Ordering::AcqRel);
        #[cfg(not(test))]
        let fail_spawn = false;
        let spawned = if fail_spawn {
            Err(std::io::Error::other(
                "injected launch owner thread creation failure",
            ))
        } else {
            std::thread::Builder::new()
                .name("paneflow-host-launch-owner".into())
                .spawn(task)
        };
        if let Err(error) = spawned {
            log::error!(
                "paneflow-host: cannot start the late launch owner of {named}: {error}; the existing scan retains recovery"
            );
            let handle = retained
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(launch) = self
                .lock_sessions()
                .get_mut(&named)
                .and_then(|record| record.launch.as_mut())
                .filter(|launch| launch.operation == operation)
            {
                launch.fallback_owner = handle;
            }
        }
    }

    fn reconcile_late_launches(&self) {
        let pending: Vec<_> = self
            .lock_sessions()
            .iter_mut()
            .filter_map(|(session, record)| {
                let launch = record.launch.as_mut()?;
                Some((
                    session.clone(),
                    launch.operation,
                    launch.fallback_owner.take()?,
                ))
            })
            .collect();
        for (session, operation, handle) in pending {
            match handle.wait(std::time::Duration::ZERO) {
                LaunchWait::Pending(handle) => {
                    if let Some(launch) = self
                        .lock_sessions()
                        .get_mut(&session)
                        .and_then(|record| record.launch.as_mut())
                        .filter(|launch| launch.operation == operation)
                    {
                        launch.fallback_owner = Some(handle);
                    }
                }
                outcome => self.settle_late_launch(&session, operation, outcome),
            }
        }
    }

    fn settle_late_launch(&self, session: &SessionId, operation: OperationId, outcome: LaunchWait) {
        match outcome {
            LaunchWait::Ready(runtime) | LaunchWait::Recovery(runtime) => {
                let settle_by = Instant::now() + self.timings.launch_write_window();
                if let Err(error) = self.commit_launch(session, operation, runtime, settle_by) {
                    log::warn!(
                        "paneflow-host: late launch of session {session} settled with {error}"
                    );
                }
            }
            LaunchWait::Failed(reason) => {
                self.part_from_the_far_terminal_of(session, operation);
                let error = self.fail_launch(session, operation, reason);
                log::warn!("paneflow-host: late launch of session {session}: {error}");
            }
            LaunchWait::Pending(_) => {}
        }
    }

    fn part_from_the_far_terminal_of(&self, session: &SessionId, operation: OperationId) {
        let sessions = self.lock_sessions();
        let Some(record) = sessions.get(session) else {
            return;
        };
        let (Some(far), Some(launch)) = (&record.far, &record.launch) else {
            return;
        };
        if launch.operation != operation {
            return;
        }
        let closes_it = match launch.cancelled {
            Some(programs) => programs == SavedPrograms::Discard,
            None => launch.generation == SessionGeneration::FIRST,
        };
        if closes_it {
            far.end();
        } else {
            far.leave();
        }
    }

    pub(crate) fn machines(&self) -> &crate::far::Machines {
        &self.machines
    }

    pub(crate) fn weak_self(&self) -> Weak<Self> {
        self.weak.clone()
    }

    fn fail_launch(
        &self,
        session: &SessionId,
        operation: OperationId,
        reason: String,
    ) -> HostError {
        if let Some((manifest, durability)) = self.close_failed_launch(session, operation, &reason)
        {
            self.persist_final(&manifest, &durability);
        }
        HostError::SpawnFailed {
            session: session.clone(),
            reason,
        }
    }

    fn refuse_launch(
        &self,
        session: &SessionId,
        operation: OperationId,
        mut reason: String,
        respond_by: Instant,
    ) -> HostError {
        if let Some((manifest, durability)) = self.close_failed_launch(session, operation, &reason)
            && let Err(unsaved) = self.persist_final_before(&manifest, &durability, respond_by)
        {
            reason = format!("{reason}; this outcome is not saved yet: {unsaved}");
        }
        HostError::SpawnFailed {
            session: session.clone(),
            reason,
        }
    }

    fn close_failed_launch(
        &self,
        session: &SessionId,
        operation: OperationId,
        reason: &str,
    ) -> Option<(Arc<Mutex<SessionManifest>>, Durability)> {
        self.pane_endpoints
            .close_held_by(session.as_str(), operation);
        let snapshot = {
            let mut sessions = self.lock_sessions();
            let record = sessions.get_mut(session)?;
            let owns = record
                .launch
                .as_ref()
                .is_some_and(|launch| launch.operation == operation);
            if !owns {
                return None;
            }
            let (launch_generation, cancelled) =
                record.launch.take().map_or((None, None), |launch| {
                    (Some(launch.generation), launch.cancelled)
                });
            let mut guard = record
                .manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if Some(guard.generation) == launch_generation {
                guard.lifecycle = SessionLifecycle::Failed {
                    reason: reason.to_owned(),
                };
                guard.updated_at_ms = now_ms();
                let unlaunched = resume::close_unlaunched_attempt(
                    &mut guard.program_resume,
                    &mut record.resume_attempt,
                );
                cancelled
                    .unwrap_or(SavedPrograms::Keep)
                    .settle(&mut guard, &record.durability);
                Some((
                    Arc::clone(&record.manifest),
                    Arc::clone(&record.durability),
                    unlaunched,
                ))
            } else {
                None
            }
        };
        self.launch_slots.notify_all();
        let (manifest, durability, unlaunched) = snapshot?;
        if let Some(attempt) = unlaunched {
            crate::resume_launch::remove_attempt_files(&crate::resume_launch::handoff_path(
                &self.session_data_dir(session),
                &attempt,
            ));
        }
        Some((manifest, durability))
    }

    fn commit_launch(
        &self,
        session: &SessionId,
        operation: OperationId,
        runtime: SessionRuntime,
        respond_by: Instant,
    ) -> Result<SessionSummary, HostError> {
        #[cfg(test)]
        self.barrier(Barrier::LaunchCommit);
        #[cfg(not(test))]
        self.barrier(());
        let process = runtime.process();
        let runtime = Arc::new(runtime);
        let (cancelled, early_start, manifest, durability) = {
            let mut sessions = self.lock_sessions();
            let record = sessions
                .get_mut(session)
                .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
            let launch = record
                .launch
                .as_ref()
                .filter(|launch| launch.operation == operation)
                .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
            let cancelled = launch.cancelled;
            let mut guard = record
                .manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let binding = (!guard.launch.drawn)
                .then(|| launch_binding_for_command(&guard.launch.shell))
                .flatten()
                .map(|bound| bound.id.to_string());
            guard.runtime = with_launch_binding(guard.runtime.take(), binding);
            guard.process = process;
            guard.process_session = runtime.process_session();
            guard.lifecycle = if let Some(ended) = confirmed_exit(&runtime) {
                lifecycle_after_stop(&ended)
            } else if cancelled.is_some() {
                SessionLifecycle::Unverified {
                    reason: "the cancelled launch is being stopped".into(),
                }
            } else if let Some(reason) = runtime.unverified() {
                SessionLifecycle::Unverified { reason }
            } else if let Some(exit) = runtime.exit() {
                SessionLifecycle::Exited {
                    code: exit.code,
                    signal: exit.signal,
                }
            } else {
                SessionLifecycle::Running
            };
            guard.updated_at_ms = now_ms();
            drop(guard);
            let generation = runtime.generation();
            record.runtime = Some(Arc::clone(&runtime));
            if record
                .completed
                .is_some_and(|completed| completed.generation != generation)
            {
                record.completed = None;
            }
            let mut queued = record
                .queued_final_text
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if queued
                .as_ref()
                .is_some_and(|queued| queued.generation != generation)
            {
                *queued = None;
            }
            drop(queued);
            let launch = record.launch.take();
            if launch
                .as_ref()
                .is_some_and(|launch| launch.replaces_restore)
            {
                record.awaits_restore = None;
            }
            let early_start = launch.and_then(|launch| launch.early_start);
            (
                cancelled,
                early_start,
                Arc::clone(&record.manifest),
                Arc::clone(&record.durability),
            )
        };
        self.release_retired_runtime(session, runtime.generation());
        self.launch_slots.notify_all();
        if let Some(programs) = cancelled {
            if let Some(early) = early_start {
                crate::resume_launch::remove_attempt_files(&crate::resume_launch::handoff_path(
                    &self.session_data_dir(session),
                    &early.attempt,
                ));
            }
            return self.stop_before(session, Some(runtime.generation()), respond_by, programs);
        }
        if let Some(early) = early_start {
            self.settle_early_start(session, early);
        }
        if let Err(error) = self.persist_critical_before(&manifest, &durability, respond_by) {
            log::warn!("paneflow-host: launch of {session} is not durable yet: {error}");
        }
        self.inspect(session)
    }

    pub fn stop(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<SessionSummary, HostError> {
        let respond_by = Instant::now() + self.timings.stop_response_window();
        self.stop_before(session, generation, respond_by, SavedPrograms::Discard)
    }

    fn stop_before(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        respond_by: Instant,
        programs: SavedPrograms,
    ) -> Result<SessionSummary, HostError> {
        let (manifest, durability) = self.end_before(session, generation, respond_by, programs)?;
        if programs == SavedPrograms::Keep {
            self.close_attempt_never_taken(session);
        }
        if let Err(unsaved) = self.persist_final_before(&manifest, &durability, respond_by) {
            log::warn!("paneflow-host: the stop of session {session} is not saved yet: {unsaved}");
        }
        self.inspect_ended(session, &manifest, &durability)
    }

    pub fn stop_and_keep_record(&self, session: &SessionId) -> Result<SessionSummary, HostError> {
        let deadline = Instant::now() + self.timings.stop_action_budget;
        self.stop_until(session, None, deadline)
    }

    pub fn stop_and_remove_all(
        &self,
        sessions: &[(SessionId, Option<SessionGeneration>)],
    ) -> Vec<Result<RemovedAfterStop, HostError>> {
        std::thread::scope(|scope| {
            let stops: Vec<_> = sessions
                .iter()
                .map(|(session, generation)| {
                    std::thread::Builder::new()
                        .name("paneflow-host-stop".into())
                        .spawn_scoped(scope, || self.stop_and_remove(session, *generation))
                        .map_err(|error| HostError::OwnershipUnresolved {
                            session: session.clone(),
                            reason: format!("cannot start stop operation: {error}"),
                        })
                })
                .collect();
            stops
                .into_iter()
                .zip(sessions)
                .map(|(stop, (session, _))| {
                    stop?.join().unwrap_or_else(|_| {
                        Err(HostError::OwnershipUnresolved {
                            session: session.clone(),
                            reason: "the stop operation panicked".into(),
                        })
                    })
                })
                .collect()
        })
    }

    fn stop_and_remove(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<RemovedAfterStop, HostError> {
        let deadline = Instant::now() + self.timings.stop_action_budget;
        let (manifest, durability) =
            self.end_session(session, generation, deadline, SavedPrograms::Discard)?;
        self.persist_final(&manifest, &durability);
        Ok(match self.remove(session) {
            Ok(_) => RemovedAfterStop::Removed,
            Err(error) => RemovedAfterStop::RecordKept(error),
        })
    }

    fn end_before(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        respond_by: Instant,
        programs: SavedPrograms,
    ) -> Result<EndedRecord, HostError> {
        let deadline = Instant::now() + self.timings.stop_action_budget;
        let operation = self.next_operation();
        let host = self.weak_self().upgrade().ok_or(HostError::ShuttingDown)?;
        let named = session.clone();
        let (sender, receiver) = std::sync::mpsc::sync_channel(0);
        std::thread::Builder::new()
            .name("paneflow-host-stop".into())
            .spawn(move || {
                let ended = host.end_session(&named, generation, deadline, programs);
                if let Err(std::sync::mpsc::SendError(Ok((manifest, durability)))) =
                    sender.send(ended)
                {
                    host.persist_final(&manifest, &durability);
                }
            })
            .map_err(|error| HostError::OwnershipUnresolved {
                session: session.clone(),
                reason: format!("cannot start stop operation: {error}"),
            })?;
        receiver
            .recv_timeout(
                deadline
                    .min(respond_by)
                    .saturating_duration_since(Instant::now()),
            )
            .unwrap_or_else(|_| {
                Err(HostError::OwnershipUnresolved {
                    session: session.clone(),
                    reason: format!("stop operation {operation} exceeded its deadline; the host retains it for recovery"),
                })
            })
    }

    fn stop_until(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        deadline: Instant,
    ) -> Result<SessionSummary, HostError> {
        let (manifest, durability) =
            self.end_session(session, generation, deadline, SavedPrograms::Keep)?;
        self.close_attempt_never_taken(session);
        self.persist_final(&manifest, &durability);
        self.inspect_ended(session, &manifest, &durability)
    }

    fn inspect_ended(
        &self,
        session: &SessionId,
        manifest: &Mutex<SessionManifest>,
        durability: &Durability,
    ) -> Result<SessionSummary, HostError> {
        match self.inspect(session) {
            Err(HostError::SessionNotFound(_)) => {
                let mut manifest = manifest
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                manifest.program_resume.forget_variables();
                Ok(SessionSummary {
                    owned: manifest.host_instance == self.identity.host_instance,
                    manifest,
                    live: false,
                    pending_launch: false,
                    launch_operation: None,
                    descendants_unresolved: 0,
                    durability_error: durability.unsaved_reason(),
                    resume_candidate: None,
                    resume_attempt: None,
                })
            }
            found => found,
        }
    }

    fn close_attempt_never_taken(&self, session: &SessionId) {
        let session_dir = self.session_data_dir(session);
        let mut sessions = self.lock_sessions();
        let Some(record) = sessions
            .get_mut(session)
            .filter(|record| record.launch.is_none())
        else {
            return;
        };
        let never_taken = record
            .resume_attempt
            .as_ref()
            .filter(|report| report.outcome == AttemptOutcome::Prepared)
            .and_then(|report| report.attempt.as_ref())
            .is_some_and(|attempt| {
                crate::session_data::holds_file(&crate::resume_launch::handoff_path(
                    &session_dir,
                    attempt,
                ))
            });
        if !never_taken {
            return;
        }
        let mut guard = record
            .manifest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.lifecycle.holds_ownership() {
            return;
        }
        let _ =
            resume::close_unlaunched_attempt(&mut guard.program_resume, &mut record.resume_attempt);
        guard.updated_at_ms = now_ms();
    }

    fn end_session(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        deadline: Instant,
        programs: SavedPrograms,
    ) -> Result<EndedRecord, HostError> {
        let (manifest, runtime, durability) = {
            let mut sessions = self.lock_sessions();
            let record = sessions
                .get_mut(session)
                .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
            let manifest = Arc::clone(&record.manifest);
            let durability = Arc::clone(&record.durability);
            let mut guard = manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(requested) = generation
                && requested != guard.generation
            {
                return Err(HostError::GenerationMismatch {
                    session: session.clone(),
                    current: guard.generation,
                    requested,
                });
            }
            if let Some(control) = self.control_shared.get() {
                control.forget_launch_screen(session);
            }
            if let Some(launch) = record.launch.as_mut() {
                record.awaits_restore = None;
                record.stays_stopped = true;
                launch.cancelled = Some(match launch.cancelled {
                    Some(SavedPrograms::Discard) => SavedPrograms::Discard,
                    Some(SavedPrograms::Keep) | None => programs,
                });
                if let Some(cancel) = launch.cancel.as_ref() {
                    cancel.cancel();
                }
                return Err(HostError::LaunchPending(session.clone()));
            }
            let owned = record
                .runtime
                .clone()
                .filter(|runtime| runtime.owns_process() || runtime.unverified().is_some());
            let Some(runtime) = owned else {
                if record.runtime.is_none()
                    && record.far.is_none()
                    && let Some(host) = &guard.launch.host
                    && self
                        .queue_saved_remote_close(session, host)
                        .map_err(|error| {
                            HostError::Storage(format!(
                                "cannot record the remote terminal closing: {error}"
                            ))
                        })?
                {
                    record.remote_close_queued = true;
                    guard.lifecycle = SessionLifecycle::Failed {
                        reason: "The remote terminal was closed here.".into(),
                    };
                    guard.updated_at_ms = now_ms();
                }
                let only_waited_to_start = record.awaits_restore.take().is_some();
                if record.runtime.is_none() && !only_waited_to_start {
                    if matches!(guard.lifecycle, SessionLifecycle::Unverified { .. })
                        && guard.host_instance == *self.instance()
                        && guard.process.as_ref().is_some_and(|process| {
                            process.verify() == crate::process::ProcessVerdict::Gone
                        })
                    {
                        guard.lifecycle = SessionLifecycle::Lost;
                        guard.updated_at_ms = now_ms();
                    } else if guard.lifecycle.holds_ownership()
                        || guard.lifecycle == SessionLifecycle::Lost
                    {
                        return Err(HostError::ProcessUnverified(session.clone()));
                    }
                }
                record.stays_stopped = true;
                programs.settle(&mut guard, &durability);
                drop(guard);
                self.launch_slots.notify_all();
                return Ok((manifest, durability));
            };
            record.awaits_restore = None;
            record.stays_stopped = true;
            drop(guard);
            (manifest, runtime, durability)
        };
        let mut report = match runtime.stop_until(deadline) {
            Ok(report) => report,
            Err(error) => StopReport {
                exit: runtime.exit(),
                descendants_unresolved: runtime.descendants_unresolved(),
                unverified: Some(format!("the stop could not be confirmed: {error}")),
            },
        };
        #[cfg(test)]
        self.barrier(Barrier::StopCommit);
        #[cfg(not(test))]
        self.barrier(());
        let settled = {
            let mut guard = manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.generation == runtime.generation() {
                if let Some(confirmed) = confirmed_exit(&runtime) {
                    report = confirmed;
                }
                guard.lifecycle = lifecycle_after_stop(&report);
                guard.updated_at_ms = now_ms();
                if report.unverified.is_none() {
                    programs.settle(&mut guard, &durability);
                }
                true
            } else {
                log::debug!(
                    "paneflow-host: stop outcome of session {session} generation {} dropped; the session is at {}",
                    runtime.generation(),
                    guard.generation
                );
                false
            }
        };
        if let Some(reason) = report.unverified {
            if settled {
                self.persist_final(&manifest, &durability);
            }
            return Err(HostError::OwnershipUnresolved {
                session: session.clone(),
                reason,
            });
        }
        Ok((manifest, durability))
    }

    pub fn remove(&self, session: &SessionId) -> Result<SessionManifest, HostError> {
        let (removed, seed, durability, endpoint_holder) = {
            let mut sessions = self.lock_sessions();
            let record = sessions
                .get(session)
                .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
            let manifest = record
                .manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if record.launch.is_some() {
                return Err(HostError::LaunchPending(session.clone()));
            }
            if record.is_live() || manifest.lifecycle.is_running() {
                return Err(HostError::SessionLive(session.clone()));
            }
            if record.owns_process() && manifest.host_instance == self.identity.host_instance {
                let reason = record
                    .runtime
                    .as_deref()
                    .and_then(SessionRuntime::unverified)
                    .or_else(|| match &manifest.lifecycle {
                        SessionLifecycle::Unverified { reason } => Some(reason.clone()),
                        _ => None,
                    })
                    .unwrap_or_else(|| "descendant processes are unresolved".to_string());
                return Err(HostError::OwnershipUnresolved {
                    session: session.clone(),
                    reason,
                });
            }
            let seed = Arc::clone(&record.seed);
            let durability = Arc::clone(&record.durability);
            sessions.remove(session);
            if let Some(control) = self.control_shared.get() {
                control.forget_launch_screen(session);
            }
            self.forget_program_feed(session);
            let endpoint_holder = self.pane_endpoints.holder(session.as_str());
            (manifest, seed, durability, endpoint_holder)
        };
        self.transfers.forget(session);
        self.launch_slots.notify_all();
        self.completed_records.notify_all();
        seed.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .removed = true;
        if let Some(holder) = endpoint_holder {
            self.pane_endpoints.close_held_by(session.as_str(), holder);
        }
        self.agent_sockets
            .close_generation(session, removed.generation);
        self.agent_bus
            .broadcast(&json!({"type": "session_removed", "session": session}));
        match self.persistence.remove_and_wait(
            session,
            &durability,
            self.timings.critical_write_deadline,
        ) {
            Err(error @ PersistError::Timeout(_)) => {
                log::warn!("paneflow-host: the record of {session} is not deleted yet: {error}");
            }
            deleted => deleted?,
        }
        Ok(removed)
    }

    fn with_live_runtime<T>(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        op: impl FnOnce(&SessionRuntime) -> Result<T, RuntimeError>,
    ) -> Result<T, HostError> {
        let runtime = Self::live_runtime(&self.lock_sessions(), session, generation)?;
        op(&runtime).map_err(HostError::from)
    }

    fn with_writable_runtime<T>(
        &self,
        target: WriteTarget<'_>,
        op: impl FnOnce(&Arc<SessionRuntime>) -> Result<T, RuntimeError>,
    ) -> Result<T, HostError> {
        let runtime = Self::live_runtime(&self.lock_sessions(), target.session, target.generation)?;
        op(&runtime).map_err(HostError::from)
    }

    pub fn type_into_created(
        &self,
        created: &CreatedSession,
        bytes: &[u8],
    ) -> Result<(), TypingError> {
        let mut refused: fn(HostError) -> TypingError = TypingError::NothingQueued;
        for chunk in bytes.chunks(crate::protocol::DATA_CHUNK_RAW_BYTES) {
            let pending = self
                .runtime_of_created(created)
                .and_then(|runtime| Ok(runtime.queue_input(chunk.to_vec(), InputOrigin::Typed)?))
                .map_err(refused)?;
            pending
                .answer()
                .map_err(|error| TypingError::MaybeQueued(error.into()))?
                .map_err(|error| refused(error.into()))?;
            refused = TypingError::MaybeQueued;
            self.settle_started_attempt(&created.session);
        }
        Ok(())
    }

    fn runtime_of_created(
        &self,
        created: &CreatedSession,
    ) -> Result<Arc<SessionRuntime>, HostError> {
        let session = &created.session;
        let sessions = self.lock_sessions();
        let same = sessions.get(session).is_some_and(|record| {
            std::ptr::eq(Arc::as_ptr(&record.manifest), created.record.as_ptr())
        });
        if !same {
            return Err(HostError::SessionNotFound(session.clone()));
        }
        Self::live_runtime(&sessions, session, None)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_input_for_test(
        &self,
        session: &SessionId,
    ) -> Result<crate::input_gate::HeldInput, HostError> {
        let runtime = Self::live_runtime(&self.lock_sessions(), session, None)?;
        Ok(runtime.hold_input_for_test())
    }

    fn live_runtime(
        sessions: &BTreeMap<SessionId, SessionRecord>,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<Arc<SessionRuntime>, HostError> {
        let record = sessions
            .get(session)
            .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
        if let Some(requested) = generation {
            let current = record.generation();
            if requested != current {
                return Err(HostError::GenerationMismatch {
                    session: session.clone(),
                    current,
                    requested,
                });
            }
        }
        if record.is_starting() {
            return Err(HostError::LaunchPending(session.clone()));
        }
        record
            .runtime
            .clone()
            .ok_or_else(|| HostError::SessionNotLive(session.clone()))
    }

    pub fn checkpoint(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<StagedCheckpoint, HostError> {
        let estimate =
            self.with_live_runtime(session, generation, SessionRuntime::checkpoint_size)?;
        #[cfg(test)]
        let estimate = estimate.max(self.checkpoint_estimate_floor.load(Ordering::Acquire));
        let mut lease = self.staging.admit(
            estimate,
            Instant::now() + self.timings.checkpoint_admission_deadline,
        )?;
        let checkpoint = self.with_live_runtime(session, generation, SessionRuntime::checkpoint)?;
        lease.adjust(checkpoint.snapshot.len());
        Ok(StagedCheckpoint {
            checkpoint,
            _lease: lease,
        })
    }

    pub fn text(&self, session: &SessionId) -> Result<SessionText, HostError> {
        let deadline = Instant::now() + FINAL_TEXT_SETTLE_DEADLINE;
        loop {
            let generation = self
                .lock_sessions()
                .get(session)
                .map(SessionRecord::generation);
            match self.text_now(session) {
                Err(
                    error @ (HostError::SessionNotLive(_)
                    | HostError::Runtime(RuntimeError::NotLive | RuntimeError::Gone)),
                ) => match self.await_final_text(session, generation, deadline) {
                    AwaitedText::Recorded | AwaitedText::Replaced => {}
                    AwaitedText::Late => {
                        return Err(RuntimeError::Deadline(FINAL_TEXT_SETTLE_DEADLINE).into());
                    }
                    AwaitedText::Never => return Err(error),
                },
                Ok(ReadText::BeforeItsEnd(text)) => {
                    match self.await_final_text(session, generation, deadline) {
                        AwaitedText::Recorded | AwaitedText::Replaced => {}
                        AwaitedText::Late | AwaitedText::Never => return Ok(text),
                    }
                }
                Ok(ReadText::Settled(text)) => return Ok(text),
                Err(error) => return Err(error),
            }
        }
    }

    fn await_final_text(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        deadline: Instant,
    ) -> AwaitedText {
        let mut sessions = self.lock_sessions();
        let mut waited = false;
        while sessions.get(session).is_some_and(|record| {
            Some(record.generation()) == generation && record.awaits_final_text()
        }) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return AwaitedText::Late;
            }
            waited = true;
            sessions = self
                .completed_records
                .wait_timeout(sessions, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        if sessions.get(session).map(SessionRecord::generation) != generation {
            return AwaitedText::Replaced;
        }
        let recorded = waited
            || sessions.get(session).is_some_and(|record| {
                record
                    .manifest
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .final_output
                    .is_some()
            });
        if recorded {
            AwaitedText::Recorded
        } else {
            AwaitedText::Never
        }
    }

    fn text_now(&self, session: &SessionId) -> Result<ReadText, HostError> {
        let (runtime, final_output, queued) = {
            let sessions = self.lock_sessions();
            let record = sessions
                .get(session)
                .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
            if record.is_starting() {
                return Err(HostError::LaunchPending(session.clone()));
            }
            let live = record.runtime.clone().filter(|runtime| !runtime.retired());
            let manifest = record
                .manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let queued = record
                .queued_final_text
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .filter(|queued| queued.generation == manifest.generation)
                .map(|queued| Arc::clone(&queued.text));
            (live, manifest.final_output.clone(), queued)
        };
        if let Some(runtime) = runtime {
            match runtime.text() {
                Ok(text) => {
                    let has_ended = runtime.exit().is_some();
                    let read = SessionText {
                        text,
                        live: true,
                        available: true,
                        complete: false,
                    };
                    return Ok(if has_ended {
                        ReadText::BeforeItsEnd(read)
                    } else {
                        ReadText::Settled(read)
                    });
                }
                Err(RuntimeError::NotLive | RuntimeError::Gone) if final_output.is_some() => {}
                Err(error) => return Err(error.into()),
            }
        }
        let Some(final_output) = final_output else {
            return Err(HostError::SessionNotLive(session.clone()));
        };
        let text = final_output
            .text_available
            .then(|| match queued {
                Some(text) => Some(text.to_string()),
                None => crate::cold_text::read(&self.home, session),
            })
            .flatten();
        Ok(ReadText::Settled(SessionText {
            available: text.is_some(),
            text: text.unwrap_or_default(),
            live: false,
            complete: final_output.complete,
        }))
    }

    pub fn data_source(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<(SessionGeneration, u64, Arc<crate::stream::OutputStream>), HostError> {
        self.with_live_runtime(session, generation, |runtime| {
            Ok((runtime.generation(), runtime.runtime_id(), runtime.stream()))
        })
    }

    pub(crate) fn ended_data_source(
        &self,
        session: &SessionId,
    ) -> Option<(SessionGeneration, u64, Arc<crate::stream::OutputStream>)> {
        let sessions = self.lock_sessions();
        let record = sessions.get(session)?;
        let ended = record
            .ended_stream
            .as_ref()
            .filter(|ended| ended.generation == record.generation())?;
        let stream = ended.stream.upgrade()?;
        stream.last_screen()?;
        Some((ended.generation, ended.runtime_id, stream))
    }

    pub fn current_generation(&self, session: &SessionId) -> Option<SessionGeneration> {
        self.lock_sessions()
            .get(session)
            .map(SessionRecord::generation)
    }

    pub fn output_stream(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<Result<Arc<crate::stream::OutputStream>, OutputSlice>, HostError> {
        let sessions = self.lock_sessions();
        let record = sessions
            .get(session)
            .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
        if let Some(requested) = generation {
            let current = record.generation();
            if requested != current {
                return Err(HostError::GenerationMismatch {
                    session: session.clone(),
                    current,
                    requested,
                });
            }
        }
        if record.is_starting() {
            return Err(HostError::LaunchPending(session.clone()));
        }
        if let Some(runtime) = record.runtime.as_deref() {
            return Ok(Ok(runtime.stream()));
        }
        let completed = record
            .completed
            .ok_or_else(|| HostError::SessionNotLive(session.clone()))?;
        Ok(Err(OutputSlice {
            offset: completed.final_offset,
            data: Vec::new(),
            end_offset: completed.final_offset,
            live: false,
        }))
    }

    pub fn bracketed_paste_enabled(&self, session: &SessionId) -> Result<bool, HostError> {
        self.with_live_runtime(session, None, SessionRuntime::bracketed_paste_enabled)
    }

    #[cfg(test)]
    pub fn output(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        from: u64,
        max: usize,
    ) -> Result<OutputSlice, HostError> {
        match self.output_stream(session, generation)? {
            Ok(stream) => stream
                .read(from, max)
                .map_err(|evicted| RuntimeError::OutputEvicted {
                    requested: evicted.requested,
                    tail_start: evicted.tail_start,
                    tail_end: evicted.tail_end,
                })
                .map_err(HostError::from),
            Err(end) if from == end.end_offset => Ok(end),
            Err(end) => Err(HostError::Runtime(RuntimeError::OutputEvicted {
                requested: from,
                tail_start: end.end_offset,
                tail_end: end.end_offset,
            })),
        }
    }

    pub(crate) fn encode_client_key(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        input: paneflow_terminal_ghostty::KeyInput,
        option_as_meta: bool,
    ) -> Result<Vec<u8>, HostError> {
        self.with_live_runtime(session, generation, |runtime| {
            runtime.encode_client_key(input, option_as_meta)
        })
    }

    pub fn encode_key(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        input: paneflow_terminal_ghostty::KeyInput,
    ) -> Result<Vec<u8>, HostError> {
        self.with_live_runtime(session, generation, |runtime| runtime.encode_key(input))
    }

    fn with_aimed_input<T>(
        &self,
        target: WriteTarget<'_>,
        answer: InputAnswer,
        op: impl FnOnce(&Arc<SessionRuntime>, Aim) -> Result<T, RuntimeError>,
    ) -> Result<T, HostError> {
        let (report, arrival) = match answer {
            InputAnswer::WhenQueued => (Report::default(), None),
            InputAnswer::WhenQueuedAfterAnyLoss => (Report::with_the_next_input(), None),
            InputAnswer::WhenArrived | InputAnswer::WhenArrivedAsTheLastWrite => {
                let (receipt, arrival) = receipt::pair();
                (Report::to(receipt), Some(arrival))
            }
        };
        let aim = Aim {
            remote_generation: target.remote_generation,
            report,
        };
        let done = self.with_writable_runtime(target, |runtime| op(runtime, aim))?;
        let let_others_go_on = || {
            if answer == InputAnswer::WhenArrivedAsTheLastWrite
                && let Some(hold) = paneflow_wire::OrderHold::current()
            {
                hold.release();
            }
            paneflow_wire::step_aside();
        };
        if arrival.is_none_or(|arrival| arrival.wait(let_others_go_on)) {
            return Ok(done);
        }
        let label = self
            .far_terminal(target.session)
            .map_or_else(|| "the other server".to_owned(), |far| far.label());
        Err(RuntimeError::InputUnconfirmed(label).into())
    }

    pub(crate) fn surface_event(
        &self,
        target: WriteTarget<'_>,
        event: crate::surface_event::Event,
        origin: InputOrigin,
    ) -> Result<(usize, Option<paneflow_terminal_ghostty::PointerOutcome>), HostError> {
        let paste = matches!(event, crate::surface_event::Event::Paste { .. });
        let (count, outcome) =
            self.with_aimed_input(target, InputAnswer::to_the_last(origin), |runtime, aim| {
                runtime.surface_event(event, aim)
            })?;
        if paste && count != 0 && origin == InputOrigin::Typed {
            self.settle_started_attempt(target.session);
        }
        Ok((count, outcome))
    }

    pub(crate) fn input_parts(
        &self,
        target: WriteTarget<'_>,
        parts: Vec<crate::input_parts::Part>,
        origin: InputOrigin,
    ) -> Result<usize, HostError> {
        let count = self
            .with_aimed_input(target, InputAnswer::to_the_last(origin), |runtime, aim| {
                runtime.input_parts(parts, aim)
            })
            .map_err(|error| match error {
                HostError::Runtime(RuntimeError::InputFull(reason)) => HostError::Busy(reason),
                other => other,
            })?;
        if count != 0 && origin == InputOrigin::Typed {
            self.settle_started_attempt(target.session);
        }
        Ok(count)
    }

    pub fn input(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        bytes: Vec<u8>,
    ) -> Result<usize, HostError> {
        let target = WriteTarget {
            session,
            generation,
            remote_generation: None,
        };
        self.input_from(target, bytes, InputOrigin::Typed)
    }

    pub fn input_from(
        &self,
        target: WriteTarget<'_>,
        bytes: Vec<u8>,
        origin: InputOrigin,
    ) -> Result<usize, HostError> {
        self.input_answered(target, bytes, origin, InputAnswer::to(origin))
    }

    pub(crate) fn input_answered(
        &self,
        target: WriteTarget<'_>,
        bytes: Vec<u8>,
        origin: InputOrigin,
        answer: InputAnswer,
    ) -> Result<usize, HostError> {
        let written = self.with_aimed_input(target, answer, |runtime, aim| {
            runtime.input_aimed(bytes, origin, aim)
        })?;
        if origin == InputOrigin::Typed {
            self.settle_started_attempt(target.session);
        }
        Ok(written)
    }

    pub(crate) fn paste_from(
        &self,
        target: WriteTarget<'_>,
        body: Vec<u8>,
        then_submits: bool,
    ) -> Result<std::sync::Weak<SessionRuntime>, HostError> {
        self.with_aimed_input(target, InputAnswer::WhenArrived, |runtime, mut aim| {
            if then_submits {
                aim.report = aim.report.of_a_whole_command();
            }
            runtime.input_aimed(body, InputOrigin::Program, aim)?;
            Ok(Arc::downgrade(runtime))
        })
    }

    pub(crate) fn submit_paste(
        &self,
        target: WriteTarget<'_>,
        pasted_into: &std::sync::Weak<SessionRuntime>,
    ) -> Result<(), HostError> {
        self.with_aimed_input(target, InputAnswer::WhenArrived, |runtime, aim| {
            if !std::ptr::eq(Arc::as_ptr(runtime), pasted_into.as_ptr()) {
                return Err(RuntimeError::NotLive);
            }
            runtime.input_aimed(b"\r".to_vec(), InputOrigin::Program, aim)?;
            Ok(())
        })
    }

    pub fn bind_runtime(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        runtime_id: Option<&str>,
    ) -> Result<Value, HostError> {
        let bound = match runtime_id {
            None => None,
            Some(id) => Some(paneflow_agent_config::runtime_by_id(id).ok_or_else(|| {
                HostError::InvalidRequest(format!("{id} is not a catalog runtime"))
            })?),
        };
        let (manifest, durability, current) = {
            let sessions = self.lock_sessions();
            let record = sessions
                .get(session)
                .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
            let current = record.generation();
            if let Some(requested) = generation
                && requested != current
            {
                return Err(HostError::GenerationMismatch {
                    session: session.clone(),
                    current,
                    requested,
                });
            }
            (
                Arc::clone(&record.manifest),
                Arc::clone(&record.durability),
                current,
            )
        };
        let binding = bound.map(|bound| bound.id.to_string());
        self.commit(
            &manifest,
            &durability,
            Some(current),
            WriteClass::Metadata,
            |m| {
                m.runtime = with_launch_binding(m.runtime.take(), binding);
            },
        );
        Ok(json!({
            "session": session,
            "launch_binding": bound.map(|bound| bound.id),
        }))
    }

    pub fn resize(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        cols: u16,
        rows: u16,
        cell: Option<CellSize>,
    ) -> Result<(), HostError> {
        self.resize_for(
            session,
            generation,
            (cols, rows, cell),
            SizeCause::default(),
        )
    }

    pub(crate) fn resize_for(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        (cols, rows, cell): (u16, u16, Option<CellSize>),
        cause: SizeCause,
    ) -> Result<(), HostError> {
        let target = {
            let sessions = self.lock_sessions();
            sessions.get(session).map(|record| {
                (
                    Arc::clone(&record.manifest),
                    Arc::clone(&record.durability),
                    record.generation(),
                )
            })
        };
        validate_dimensions(cols, rows)?;
        if let Some(cell) = cell {
            cell.validate()?;
        }
        let expected = target.as_ref().map(|(_, _, current)| *current);
        let owner = cause.owner.clone();
        self.with_live_runtime(session, generation.or(expected), |runtime| {
            runtime.resize_for(cols, rows, cell, owner)
        })?;
        let mut announced = true;
        if let Some(record) = self.lock_sessions().get_mut(session) {
            record.cell = cell.or(record.cell);
            let before = record.size();
            let after = terminal_reads::size_signal(cols, rows, record.cell, cause);
            if !before.same_dimensions(&after) {
                record.resized = Some(after);
                announced = false;
            }
        }
        if let Some((manifest, durability, current)) = target {
            let changed = {
                let guard = manifest
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.launch.cols != cols || guard.launch.rows != rows
            };
            if changed {
                self.commit(
                    &manifest,
                    &durability,
                    Some(current),
                    WriteClass::Metadata,
                    |m| {
                        m.launch.cols = cols;
                        m.launch.rows = rows;
                    },
                );
                announced = true;
            }
        }
        if !announced {
            self.announce_session_change(session);
        }
        Ok(())
    }

    pub fn appearance_of(&self, session: &SessionId) -> Option<SessionAppearance> {
        self.lock_sessions().get(session)?.appearance.clone()
    }

    pub fn set_appearance(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        appearance: SessionAppearance,
    ) -> Result<(), HostError> {
        appearance.validate()?;
        let expected = self
            .lock_sessions()
            .get(session)
            .map(SessionRecord::generation);
        self.with_live_runtime(session, generation.or(expected), |runtime| {
            runtime.set_appearance(appearance.clone())
        })?;
        if let Some(record) = self.lock_sessions().get_mut(session) {
            record.appearance = Some(appearance);
        }
        Ok(())
    }

    pub fn set_workspace(
        &self,
        session: &SessionId,
        workspace: WorkspaceId,
    ) -> Result<(), HostError> {
        let (manifest, durability) = {
            let sessions = self.lock_sessions();
            let record = sessions
                .get(session)
                .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
            (Arc::clone(&record.manifest), Arc::clone(&record.durability))
        };
        if self.commit(&manifest, &durability, None, WriteClass::Metadata, |m| {
            m.workspace = Some(workspace)
        }) {
            Ok(())
        } else {
            Err(HostError::SessionNotFound(session.clone()))
        }
    }

    pub fn clear_history(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<(), HostError> {
        self.with_live_runtime(session, generation, SessionRuntime::clear_history)
    }

    pub fn reset_terminal(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<(), HostError> {
        self.with_live_runtime(session, generation, SessionRuntime::reset)
    }

    pub fn pane_leaders(&self) -> Vec<paneflow_peer::PaneLeader> {
        leaders_of(&self.lock_sessions())
    }

    pub fn classify_peer(&self, pid: u32, started_at: u64) -> paneflow_peer::Membership {
        self.classify_peer_within(pid, started_at, PEER_LAUNCH_SETTLE_DEADLINE)
    }

    pub(crate) fn classify_peer_within(
        &self,
        pid: u32,
        started_at: u64,
        patience: Duration,
    ) -> paneflow_peer::Membership {
        self.place_peer(pid, started_at, patience, Acquaintance::Stranger)
            .membership
    }

    pub(crate) fn place_peer(
        &self,
        pid: u32,
        started_at: u64,
        patience: Duration,
        acquaintance: Acquaintance,
    ) -> Placement {
        use paneflow_peer::Membership;
        let deadline = Instant::now() + patience;
        let mut sessions = self.lock_sessions();
        let may_have_started_the_caller =
            launches_that_may_have_started(&sessions, (pid, started_at));
        loop {
            let mut leaders = leaders_of(&sessions);
            leaders.extend(
                pending_launches(&sessions).filter_map(|launch| launch.replaced_leader.clone()),
            );
            let launches: Vec<_> = pending_launches(&sessions)
                .filter(|launch| may_have_started_the_caller.contains(&launch.operation))
                .map(|launch| (launch.operation, launch.child.leader().cloned()))
                .collect();
            drop(sessions);
            let membership = paneflow_peer::classify(pid, started_at, &leaders);
            if membership != Membership::NotInPane {
                return membership.into();
            }
            let undecided: Vec<_> = launches
                .into_iter()
                .filter(|(_, leader)| {
                    leader
                        .as_ref()
                        .map_or(acquaintance == Acquaintance::Stranger, |leader| {
                            paneflow_peer::classify(pid, started_at, std::slice::from_ref(leader))
                                != Membership::NotInPane
                        })
                })
                .map(|(operation, leader)| (operation, leader.is_some()))
                .collect();
            if undecided.is_empty() {
                return Membership::NotInPane.into();
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Placement {
                    membership: Membership::Unverified {
                        reason: format!(
                            "process {pid} may belong to a pane that was still starting after {patience:?}"
                        ),
                    },
                    undecided: true,
                };
            }
            #[cfg(test)]
            self.barrier(Barrier::CallerUndecided);
            sessions = self
                .launch_slots
                .wait_timeout_while(self.lock_sessions(), remaining, |sessions| {
                    undecided.iter().all(|(operation, started)| {
                        pending_launches(sessions).any(|launch| {
                            launch.operation == *operation
                                && launch.child.leader().is_some() == *started
                        })
                    })
                })
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }

    fn record_launch_child(
        &self,
        manifest: &Arc<Mutex<SessionManifest>>,
        generation: SessionGeneration,
        child: LaunchChild,
    ) {
        if let Some(launch) = self
            .lock_sessions()
            .values_mut()
            .filter(|record| Arc::ptr_eq(&record.manifest, manifest))
            .find_map(|record| record.launch.as_mut())
            .filter(|launch| launch.generation == generation)
        {
            launch.child = child;
        }
        self.launch_slots.notify_all();
    }

    pub fn live_sessions(&self) -> Vec<SessionSummary> {
        self.list(None).into_iter().filter(|s| s.live).collect()
    }

    pub fn owned_sessions(&self) -> Vec<SessionSummary> {
        self.list(None)
            .into_iter()
            .filter(|s| s.owned && s.owns_process())
            .collect()
    }

    fn enter_shutdown_step(&self, step: Option<String>) {
        *self
            .shutdown_step
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = step;
    }

    pub fn shutdown_step(&self) -> Option<String> {
        self.shutdown_step
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn save_before_stopping(&self, deadline: Instant) -> Result<(), HostError> {
        self.enter_shutdown_step(Some("saving the workspace layout".into()));
        #[cfg(test)]
        self.barrier(Barrier::ShutdownSave);
        if let Some(worker) = self.worker_lane().map(Arc::clone) {
            let (sender, saved) = std::sync::mpsc::sync_channel(1);
            std::thread::Builder::new()
                .name("paneflow-host-shutdown-save".into())
                .spawn(move || {
                    let _ = sender.send(worker.save_layout());
                })
                .map_err(|error| HostError::Storage(format!("cannot start the save: {error}")))?;
            saved
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| self.nothing_stopped("the workspace layout is still being saved"))?
                .map_err(|reason| self.nothing_stopped(&reason))?;
        }
        for summary in self.owned_sessions() {
            let session = summary.manifest.session;
            self.enter_shutdown_step(Some(format!("saving the record of session {session}")));
            let target = self
                .lock_sessions()
                .get(&session)
                .map(|record| (Arc::clone(&record.manifest), Arc::clone(&record.durability)));
            let Some((manifest, durability)) = target else {
                continue;
            };
            self.persist_awaited(&manifest, &durability, WriteClass::Critical, deadline)
                .map_err(|error| {
                    self.nothing_stopped(&format!("cannot save {session}: {error}"))
                })?;
        }
        if Instant::now() >= deadline {
            return Err(self.nothing_stopped("the save took too long"));
        }
        Ok(())
    }

    fn nothing_stopped(&self, reason: &str) -> HostError {
        HostError::Storage(format!(
            "{reason}. Nothing was stopped, and the server is still running. Check {} and its disk, then stop the server again",
            self.home.display()
        ))
    }

    pub fn request_shutdown(&self, force: bool) -> Result<ShutdownReport, HostError> {
        self.shut_down(force, false)
    }

    pub fn shut_down(&self, force: bool, save_first: bool) -> Result<ShutdownReport, HostError> {
        self.shut_down_when(save_first, |count| {
            if force || count == 0 {
                Ok(())
            } else {
                Err(HostError::SessionsLive { count })
            }
        })
    }

    pub(crate) fn shut_down_when(
        &self,
        save_first: bool,
        admits: impl FnOnce(usize) -> Result<(), HostError>,
    ) -> Result<ShutdownReport, HostError> {
        let _turn = self
            .shutdown_turn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_shutting_down() {
            return Ok(ShutdownReport {
                ended: Vec::new(),
                unresolved: Vec::new(),
            });
        }
        let limit = || Instant::now() + self.timings.shutdown_budget;
        let saved = if save_first {
            self.save_before_stopping(limit())
        } else {
            Ok(())
        };
        let outcome = saved.and_then(|()| self.shutdown_until(admits, limit(), save_first));
        if outcome.is_err() {
            self.enter_shutdown_step(None);
        }
        outcome
    }

    fn keep_serving(&self) {
        let sessions = self.lock_sessions();
        self.shutting_down.store(false, Ordering::Release);
        drop(sessions);
        self.launch_slots.notify_all();
    }

    fn stop_for_shutdown(
        &self,
        session: &SessionId,
        generation: SessionGeneration,
        deadline: Instant,
    ) -> Result<SessionSummary, HostError> {
        loop {
            match self.stop_until(session, Some(generation), deadline) {
                Err(HostError::LaunchPending(_)) if self.launch_settles(session, deadline) => {}
                outcome => return outcome,
            }
        }
    }

    fn launch_settles(&self, session: &SessionId, deadline: Instant) -> bool {
        let (sessions, waited) = self
            .launch_slots
            .wait_timeout_while(
                self.lock_sessions(),
                deadline.saturating_duration_since(Instant::now()),
                |sessions| {
                    sessions
                        .get(session)
                        .is_some_and(|record| record.launch.is_some())
                },
            )
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        drop(sessions);
        !waited.timed_out()
    }

    fn shutdown_until(
        &self,
        admits: impl FnOnce(usize) -> Result<(), HostError>,
        deadline: Instant,
        preserve_remote: bool,
    ) -> Result<ShutdownReport, HostError> {
        let owned = {
            let sessions = self.lock_sessions();
            if self.is_shutting_down() {
                return Err(HostError::ShuttingDown);
            }
            let owned: Vec<_> = sessions
                .values()
                .filter(|record| record.owns_process())
                .map(|record| self.summary_of(record))
                .filter(|summary| summary.owned)
                .collect();
            admits(owned.len())?;
            self.shutting_down.store(true, Ordering::Release);
            self.shutdown_attempts.fetch_add(1, Ordering::AcqRel);
            if preserve_remote {
                for far in sessions.values().filter_map(|record| record.far.as_ref()) {
                    far.leave();
                }
            }
            owned
        };
        self.launch_slots.notify_all();
        #[cfg(test)]
        self.barrier(Barrier::ShutdownSnapshot);
        let mut ended = Vec::new();
        let mut unresolved = Vec::new();
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut pending = Vec::new();
        for summary in owned {
            let session = summary.manifest.session;
            let process = summary.manifest.process.map(|process| process.pid);
            let host = self.weak_self().upgrade().ok_or(HostError::ShuttingDown)?;
            let sender = sender.clone();
            let named = session.clone();
            let generation = summary.manifest.generation;
            let spawned = std::thread::Builder::new()
                .name("paneflow-host-shutdown-stop".into())
                .spawn(move || {
                    let result = host.stop_for_shutdown(&named, generation, deadline);
                    let _ = sender.send((named, result));
                });
            if let Err(error) = spawned {
                unresolved.push(UnresolvedSession {
                    session,
                    reason: error.to_string(),
                });
            } else {
                pending.push((session, process));
            }
        }
        drop(sender);
        while !pending.is_empty() {
            self.enter_shutdown_step(Some(format!(
                "waiting for {} to end",
                named_sessions(&pending)
            )));
            let Ok((session, result)) =
                receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            else {
                break;
            };
            pending.retain(|(id, _)| *id != session);
            match result {
                Ok(stopped) if stopped.descendants_unresolved > 0 => {
                    unresolved.push(UnresolvedSession {
                        session,
                        reason: format!(
                            "{} descendant process(es) could not be confirmed terminated",
                            stopped.descendants_unresolved
                        ),
                    });
                }
                Ok(stopped) => ended.push(stopped),
                Err(HostError::SessionNotFound(missing)) if missing == session => {}
                Err(error) => unresolved.push(UnresolvedSession {
                    session,
                    reason: error.to_string(),
                }),
            }
        }
        unresolved.extend(
            pending
                .into_iter()
                .map(|(session, process)| UnresolvedSession {
                    session,
                    reason: match process {
                        Some(pid) => format!("process {pid} did not end in time"),
                        None => "its program did not end in time".into(),
                    },
                }),
        );
        if !unresolved.is_empty() {
            self.keep_serving();
            return Err(HostError::SessionsUnresolved {
                sessions: unresolved,
            });
        }
        let remaining: Vec<UnresolvedSession> = self
            .lock_sessions()
            .values()
            .filter(|record| record.owns_process())
            .map(|record| self.summary_of(record))
            .filter(|summary| summary.owned)
            .map(|summary| UnresolvedSession {
                reason: unresolved
                    .iter()
                    .find(|entry| entry.session == summary.manifest.session)
                    .map(|entry| entry.reason.clone())
                    .unwrap_or_else(|| "still owned after the stop".to_string()),
                session: summary.manifest.session,
            })
            .collect();
        if remaining.is_empty() {
            self.machines.wait_for_closed_terminals(deadline);
            if let Err(error) = self.wait_for_completed_records(deadline) {
                self.keep_serving();
                return Err(error);
            }
            self.enter_shutdown_step(Some("writing the last session records".into()));
            let budget = deadline.saturating_duration_since(Instant::now());
            match self.persistence.drain(budget) {
                Ok(()) => {
                    self.withdraw_restores();
                    self.enter_shutdown_step(Some("closing the server".into()));
                    Ok(ShutdownReport { ended, unresolved })
                }
                Err(failures) => {
                    self.keep_serving();
                    Err(unrecorded_end(&failures))
                }
            }
        } else {
            self.keep_serving();
            Err(HostError::SessionsUnresolved {
                sessions: remaining,
            })
        }
    }

    fn persist(
        &self,
        manifest: &Arc<Mutex<SessionManifest>>,
        durability: &Durability,
        class: WriteClass,
    ) -> Result<(), PersistError> {
        let outcome = self.persist_revision(manifest, durability, class);
        self.announce_manifest(manifest);
        outcome
    }

    fn announce_manifest(&self, manifest: &Arc<Mutex<SessionManifest>>) {
        let session = manifest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .session
            .clone();
        self.announce_session_change(&session);
    }

    fn persist_revision(
        &self,
        manifest: &Arc<Mutex<SessionManifest>>,
        durability: &Durability,
        class: WriteClass,
    ) -> Result<(), PersistError> {
        let record = self.next_manifest_revision(manifest, durability, class)?;
        match class {
            WriteClass::Critical => self
                .persistence
                .submit_and_wait(record, self.timings.critical_write_deadline),
            WriteClass::Metadata | WriteClass::Final => self.persistence.submit(record),
        }
    }

    fn next_manifest_revision(
        &self,
        manifest: &Arc<Mutex<SessionManifest>>,
        durability: &Durability,
        class: WriteClass,
    ) -> Result<ManifestRevision, PersistError> {
        #[cfg(test)]
        self.barrier(Barrier::ManifestPersist);
        let (snapshot, revision) = {
            let guard = manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (guard.clone(), durability.next_revision())
        };
        ManifestRevision::encode(&snapshot, revision, durability, class)
    }

    fn await_critical_durability(
        &self,
        manifest: &Arc<Mutex<SessionManifest>>,
        durability: &Durability,
        critical: &CriticalFlush,
        hook_revision: u64,
        retry_failed: bool,
    ) -> Result<(), String> {
        let mut state = critical.lock();
        loop {
            if state.durable_hook_revision >= hook_revision {
                return Ok(());
            }
            if !retry_failed
                && let Some((covered, error)) = &state.failed
                && *covered >= hook_revision
            {
                return Err(error.clone());
            }
            if !state.in_flight {
                break;
            }
            state = critical
                .settled
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        state.in_flight = true;
        drop(state);
        let covered = manifest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hook_revision;
        let outcome = self
            .persist_revision(manifest, durability, WriteClass::Critical)
            .map_err(|error| error.to_string());
        let mut state = critical.lock();
        state.in_flight = false;
        match &outcome {
            Ok(()) => state.durable_hook_revision = state.durable_hook_revision.max(covered),
            Err(error) => state.failed = Some((covered, error.clone())),
        }
        critical.settled.notify_all();
        outcome
    }

    fn persist_final(&self, manifest: &Arc<Mutex<SessionManifest>>, durability: &Durability) {
        if let Err(error) = self.persist(manifest, durability, WriteClass::Final) {
            log::warn!("paneflow-host: {error}");
        }
    }

    fn persist_critical_before(
        &self,
        manifest: &Arc<Mutex<SessionManifest>>,
        durability: &Durability,
        write_by: Instant,
    ) -> Result<(), PersistError> {
        let outcome = self
            .next_manifest_revision(manifest, durability, WriteClass::Critical)
            .and_then(|record| {
                let remaining = write_by.saturating_duration_since(Instant::now());
                self.persistence
                    .submit_and_wait(record, remaining.min(self.timings.critical_write_deadline))
            });
        self.announce_manifest(manifest);
        outcome
    }

    fn persist_before_launch(
        &self,
        manifest: &Arc<Mutex<SessionManifest>>,
        durability: &Durability,
        write_by: Instant,
    ) -> Result<Option<QueuedWrite>, PersistError> {
        durability.expect_outcome();
        let outcome = self
            .next_manifest_revision(manifest, durability, WriteClass::Critical)
            .and_then(|record| self.persistence.submit_awaited(record))
            .and_then(|write| {
                let remaining = write_by.saturating_duration_since(Instant::now());
                match write.wait(remaining.min(self.timings.critical_write_deadline)) {
                    Ok(()) => Ok(None),
                    Err(PersistError::Timeout(_)) => Ok(Some(write)),
                    Err(error) => Err(error),
                }
            });
        self.announce_manifest(manifest);
        outcome
    }

    fn persist_final_before(
        &self,
        manifest: &Arc<Mutex<SessionManifest>>,
        durability: &Durability,
        respond_by: Instant,
    ) -> Result<(), PersistError> {
        self.persist_awaited(manifest, durability, WriteClass::Final, respond_by)
    }

    fn persist_awaited(
        &self,
        manifest: &Arc<Mutex<SessionManifest>>,
        durability: &Durability,
        class: WriteClass,
        write_by: Instant,
    ) -> Result<(), PersistError> {
        self.announce_manifest(manifest);
        let record = self.next_manifest_revision(manifest, durability, class)?;
        self.persistence
            .submit_and_wait(record, write_by.saturating_duration_since(Instant::now()))
    }

    fn queue_record(
        &self,
        session: &SessionId,
        class: WriteClass,
    ) -> Result<Option<QueuedWrite>, PersistError> {
        let target = self
            .lock_sessions()
            .get(session)
            .map(|record| (Arc::clone(&record.manifest), Arc::clone(&record.durability)));
        let Some((manifest, durability)) = target else {
            return Ok(None);
        };
        let record = self.next_manifest_revision(&manifest, &durability, class)?;
        self.persistence.submit_awaited(record).map(Some)
    }

    fn persist_record(&self, session: &SessionId, class: WriteClass) -> Result<(), PersistError> {
        let target = {
            let sessions = self.lock_sessions();
            sessions
                .get(session)
                .map(|record| (Arc::clone(&record.manifest), Arc::clone(&record.durability)))
        };
        match target {
            Some((manifest, durability)) => self.persist(&manifest, &durability, class),
            None => Ok(()),
        }
    }

    pub(crate) fn commit(
        &self,
        manifest: &Arc<Mutex<SessionManifest>>,
        durability: &Durability,
        expected_generation: Option<SessionGeneration>,
        class: WriteClass,
        apply: impl FnOnce(&mut SessionManifest),
    ) -> bool {
        self.commit_reporting_change(manifest, durability, expected_generation, class, apply)
            .is_some()
    }

    fn commit_reporting_change(
        &self,
        manifest: &Arc<Mutex<SessionManifest>>,
        durability: &Durability,
        expected_generation: Option<SessionGeneration>,
        class: WriteClass,
        apply: impl FnOnce(&mut SessionManifest),
    ) -> Option<bool> {
        self.commit_with_resume_attempt(
            manifest,
            durability,
            expected_generation,
            class,
            |manifest, _| apply(manifest),
        )
    }

    fn commit_with_resume_attempt(
        &self,
        manifest: &Arc<Mutex<SessionManifest>>,
        durability: &Durability,
        expected_generation: Option<SessionGeneration>,
        class: WriteClass,
        apply: impl FnOnce(&mut SessionManifest, &mut Option<ResumeAttemptReport>),
    ) -> Option<bool> {
        let changed = {
            let mut sessions = self.lock_sessions();
            let record = sessions
                .values_mut()
                .find(|record| Arc::ptr_eq(&record.manifest, manifest))?;
            let mut guard = manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(expected) = expected_generation
                && guard.generation != expected
            {
                log::debug!(
                    "paneflow-host: update for session {} generation {expected} dropped; the session is at {}",
                    guard.session,
                    guard.generation
                );
                return None;
            }
            let before = guard.clone();
            apply(&mut guard, &mut record.resume_attempt);
            let changed = *guard != before;
            if changed {
                guard.updated_at_ms = now_ms();
            }
            changed
        };
        if changed {
            match class {
                WriteClass::Final => self.persist_final(manifest, durability),
                WriteClass::Metadata => {
                    if let Err(error) = self.persist(manifest, durability, WriteClass::Metadata) {
                        log::debug!("paneflow-host: metadata revision deferred: {error}");
                    }
                }
                WriteClass::Critical => {
                    if let Err(error) = self.persist(manifest, durability, WriteClass::Critical) {
                        log::warn!("paneflow-host: {error}");
                    }
                }
            }
        }
        Some(changed)
    }

    pub(crate) fn note_ancestors(
        &self,
        target: &ScanTarget,
        ancestors: Vec<crate::pane_facts::ProcessRef>,
    ) {
        if let Some(record) = self.lock_sessions().get_mut(&target.session)
            && record.generation() == target.generation
        {
            record.ancestors = ancestors;
        }
    }

    pub(crate) fn commit_scan(
        &self,
        target: &ScanTarget,
        front_wrappers: &[u32],
        apply: impl FnOnce(&mut SessionManifest),
    ) -> Option<bool> {
        let durability = {
            let sessions = self.lock_sessions();
            sessions
                .get(&target.session)
                .map(|record| Arc::clone(&record.durability))
        };
        self.commit_reporting_change(
            &target.manifest,
            &durability?,
            Some(target.generation),
            WriteClass::Metadata,
            |record| {
                apply(record);
                if record.lifecycle.is_running() {
                    let front = record.facts.foreground.as_ref().map(|process| process.pid);
                    record
                        .program_resume
                        .note_front(front, front_wrappers, |owner| {
                            crate::process::process_is_running(owner.pid) != Some(false)
                                && paneflow_peer::process_start_time(owner.pid)
                                    == Some(owner.started_at)
                        });
                } else {
                    release_in_progress_facts(record);
                }
            },
        )
    }

    fn observer_for(
        &self,
        manifest: Arc<Mutex<SessionManifest>>,
        durability: Durability,
        generation: SessionGeneration,
        operation: OperationId,
        token: Option<crate::program_resume::PaneToken>,
    ) -> RuntimeObserver {
        let host = self.weak_self();
        Arc::new(move |notice| {
            let Some(host) = host.upgrade() else {
                return;
            };
            if let RuntimeNotice::ProgramResume(sequence) = notice {
                if let Some(token) = &token {
                    host.ingest_program_resume(&manifest, &durability, generation, token, sequence);
                }
                return;
            }
            match notice {
                RuntimeNotice::ChildStarting(bound) => {
                    #[cfg(test)]
                    host.barrier(Barrier::ChildNotStarted);
                    host.record_launch_child(&manifest, generation, LaunchChild::Starting(bound));
                    #[cfg(test)]
                    host.barrier(Barrier::ChildStarting);
                    return;
                }
                RuntimeNotice::ChildStarted(leader) => {
                    host.record_launch_child(&manifest, generation, LaunchChild::Started(leader));
                    return;
                }
                RuntimeNotice::SandboxFolderOpened(folder) => {
                    host.commit(
                        &manifest,
                        &durability,
                        Some(generation),
                        WriteClass::Critical,
                        |guard| guard.launch.sandbox_folder = Some(folder),
                    );
                    return;
                }
                _ => {}
            }
            let session = manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .session
                .clone();
            let notice = match notice {
                RuntimeNotice::ProgramRecords(news) => {
                    host.publish_record_news(&session, generation, news);
                    return;
                }
                RuntimeNotice::Announced(announcements) => {
                    host.publish_announcements(&session, generation, announcements);
                    return;
                }
                other => other,
            };
            let lifecycle_settled = matches!(notice, RuntimeNotice::Exited(_));
            if let RuntimeNotice::Completed(record) = notice {
                host.complete_session(&session, &manifest, &durability, record);
                return;
            }
            if let RuntimeNotice::WorkingDirectory(_, owner) = &notice
                && let Some(record) = host.lock_sessions().get_mut(&session)
                && record.generation() == generation
            {
                record.cwd_owner.clone_from(owner);
            }
            #[cfg(test)]
            if lifecycle_settled {
                host.barrier(Barrier::ExitTold);
            }
            let class = if lifecycle_settled || matches!(notice, RuntimeNotice::Unverified(_)) {
                WriteClass::Final
            } else {
                WriteClass::Metadata
            };
            host.commit(
                &manifest,
                &durability,
                Some(generation),
                class,
                |guard| match notice {
                    RuntimeNotice::Title(title, owner) => {
                        guard.title = Some(title);
                        guard.facts.title_owner = owner;
                    }
                    RuntimeNotice::WorkingDirectory(cwd, _) => guard.current_cwd = Some(cwd),
                    RuntimeNotice::Exited(exit) => {
                        guard.lifecycle = SessionLifecycle::Exited {
                            code: exit.code,
                            signal: exit.signal,
                        };
                        release_in_progress_facts(guard);
                    }
                    RuntimeNotice::Unverified(reason) => {
                        guard.lifecycle = SessionLifecycle::Unverified { reason };
                    }
                    RuntimeNotice::SandboxFolderOpened(_)
                    | RuntimeNotice::ChildStarting(_)
                    | RuntimeNotice::ChildStarted(_)
                    | RuntimeNotice::Completed(_)
                    | RuntimeNotice::ProgramResume(_)
                    | RuntimeNotice::ProgramRecords(_)
                    | RuntimeNotice::Announced(_) => {}
                },
            );
            if lifecycle_settled {
                host.release_retired_runtime(&session, generation);
                host.agent_sockets.close_generation(&session, generation);
                host.pane_endpoints
                    .close_held_by(session.as_str(), operation);
                #[cfg(test)]
                host.barrier(Barrier::ExitSettled);
            }
        })
    }

    fn complete_session(
        &self,
        session: &SessionId,
        manifest: &Arc<Mutex<SessionManifest>>,
        durability: &Durability,
        record: CompletedRecord,
    ) {
        #[cfg(test)]
        self.barrier(Barrier::FinalOutput);
        let queued_slot = {
            let sessions = self.lock_sessions();
            sessions
                .get(session)
                .filter(|held| {
                    Arc::ptr_eq(&held.manifest, manifest)
                        && manifest
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .generation
                            == record.generation
                })
                .map(|held| Arc::clone(&held.queued_final_text))
        };
        let Some(queued_slot) = queued_slot else {
            log::debug!(
                "paneflow-host: final output of session {session} generation {} dropped; the record moved on",
                record.generation
            );
            return;
        };
        let text_bytes = record.text.len() as u64;
        let text_available = !record.text.is_empty();
        let text_withdrawn = Arc::new(AtomicBool::new(false));
        if text_available {
            let home = self.home.clone();
            let host = self.weak_self();
            let text_session = session.clone();
            let text_manifest = Arc::clone(manifest);
            let text_durability = Arc::clone(durability);
            let withdrawn = Arc::clone(&text_withdrawn);
            let generation = record.generation;
            let text: Arc<str> = Arc::from(record.text);
            *queued_slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(QueuedFinalText {
                generation,
                text: Arc::clone(&text),
            });
            self.persistence.spawn_for(session, durability, move || {
                let written = crate::cold_text::write(&home, &text_session, &text);
                let mut queued = queued_slot
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if queued
                    .as_ref()
                    .is_some_and(|queued| Arc::ptr_eq(&queued.text, &text))
                {
                    *queued = None;
                }
                drop(queued);
                if let Err(error) = written {
                    log::warn!(
                        "paneflow-host: final output of session {text_session} is not retained: {error}"
                    );
                    withdrawn.store(true, Ordering::Release);
                    if let Some(host) = host.upgrade() {
                        host.commit(
                            &text_manifest,
                            &text_durability,
                            Some(generation),
                            WriteClass::Final,
                            |guard| {
                                if let Some(final_output) = guard.final_output.as_mut() {
                                    final_output.text_available = false;
                                }
                            },
                        );
                    }
                }
                Ok(())
            });
        }
        let final_output = crate::manifest::FinalOutput {
            offset: record.final_offset,
            complete: record.complete,
            text_bytes,
            text_available,
        };
        self.commit(
            manifest,
            durability,
            Some(record.generation),
            WriteClass::Final,
            |guard| {
                let mut final_output = final_output;
                final_output.text_available &= !text_withdrawn.load(Ordering::Acquire);
                guard.final_output = Some(final_output);
            },
        );
        {
            let mut sessions = self.lock_sessions();
            if let Some(held) = sessions
                .get_mut(session)
                .filter(|held| Arc::ptr_eq(&held.manifest, manifest))
            {
                held.completed = Some(CompletedRuntime {
                    generation: record.generation,
                    final_offset: record.final_offset,
                });
            }
        }
        self.completed_records.notify_all();
        self.release_retired_runtime(session, record.generation);
    }

    fn wait_for_completed_records(&self, deadline: Instant) -> Result<(), HostError> {
        let mut sessions = self.lock_sessions();
        loop {
            let pending: Vec<String> = sessions
                .iter()
                .filter_map(|(session, record)| {
                    record.awaits_completed_record().map(|generation| {
                        format!(
                            "session {session} generation {generation} has not recorded its final output"
                        )
                    })
                })
                .collect();
            if pending.is_empty() {
                return Ok(());
            }
            self.enter_shutdown_step(Some(format!(
                "saving the final output of {} session(s)",
                pending.len()
            )));
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(unrecorded_end(&pending));
            }
            sessions = self
                .completed_records
                .wait_timeout(sessions, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }

    fn release_retired_runtime(&self, session: &SessionId, generation: SessionGeneration) {
        let mut sessions = self.lock_sessions();
        let Some(record) = sessions.get_mut(session) else {
            return;
        };
        let releasable = record.runtime.as_deref().is_some_and(|runtime| {
            runtime.generation() == generation
                && runtime.retired()
                && runtime.exit().is_some()
                && !runtime.owns_process()
                && runtime.unverified().is_none()
        }) && record
            .completed
            .is_some_and(|completed| completed.generation == generation);
        if releasable && let Some(runtime) = record.runtime.take() {
            record.ended_stream = Some(EndedStream {
                generation,
                runtime_id: runtime.runtime_id(),
                stream: Arc::downgrade(&runtime.stream()),
            });
        }
    }
}

fn release_in_progress_facts(record: &mut SessionManifest) {
    if record
        .declared_status
        .as_ref()
        .is_some_and(crate::program_status::DeclaredStatus::is_in_progress)
    {
        record.declared_status = None;
    }
    record.facts.release_in_progress();
    record.facts.foreground = None;
}

fn confirmed_exit(runtime: &SessionRuntime) -> Option<StopReport> {
    let exit = runtime.exit()?;
    (!runtime.owns_process() && runtime.unverified().is_none()).then_some(StopReport {
        exit: Some(exit),
        descendants_unresolved: 0,
        unverified: None,
    })
}

fn lifecycle_after_stop(report: &StopReport) -> SessionLifecycle {
    if let Some(reason) = &report.unverified {
        return SessionLifecycle::Unverified {
            reason: reason.clone(),
        };
    }
    if report.descendants_unresolved > 0 {
        return SessionLifecycle::Unverified {
            reason: format!(
                "{} descendant process(es) remain unresolved",
                report.descendants_unresolved
            ),
        };
    }
    match &report.exit {
        Some(exit) => SessionLifecycle::Exited {
            code: exit.code,
            signal: exit.signal.clone(),
        },
        None => SessionLifecycle::Unverified {
            reason: "the stop returned neither an exit nor a failure".into(),
        },
    }
}

fn payload_text(event: &AgentEvent, key: &str) -> Option<String> {
    event
        .payload
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(|text| {
            text.chars()
                .take(crate::agent::MAX_AGENT_TEXT_BYTES)
                .collect()
        })
}

fn load_submit_paste_delay(home: &Path) -> std::time::Duration {
    let config = paneflow_config::loader::load_config_from_path(&home.join("paneflow.json"));
    std::time::Duration::from_millis(config.resolved_submit_paste_delay_ms())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SpawnSettings {
    scrollback_lines: usize,
    xt_checksum: crate::runtime::XtChecksum,
    advertises_program_resume: bool,
    accept_elevated: bool,
}

impl Default for SpawnSettings {
    fn default() -> Self {
        Self {
            scrollback_lines: TerminalConfig::DEFAULT_SCROLLBACK_LINES,
            xt_checksum: crate::runtime::XtChecksum::default(),
            advertises_program_resume: paneflow_config::schema::ProgramResumeMode::default()
                .advertises(),
            accept_elevated: false,
        }
    }
}

fn read_spawn_settings(home: &Path) -> Option<SpawnSettings> {
    let path = home.join("paneflow.json");
    let contents = match paneflow_config::loader::read_config_string(&path) {
        Ok(Some(contents)) => contents,
        Ok(None) => return Some(SpawnSettings::default()),
        Err(error) => {
            log::warn!("paneflow-host: {error}; keeping the previous spawn settings");
            return None;
        }
    };
    match paneflow_config::loader::try_parse_and_validate(&contents) {
        Ok(config) => {
            let terminal = config.terminal.unwrap_or_default();
            Some(SpawnSettings {
                scrollback_lines: terminal.resolved_scrollback_lines(),
                xt_checksum: crate::runtime::XtChecksum {
                    report: terminal.resolved_xt_checksum_report(),
                    extension: terminal.resolved_xt_checksum_extension(),
                },
                advertises_program_resume: terminal.program_resume_settings().mode.advertises(),
                accept_elevated: terminal.program_resume_settings().accept_elevated,
            })
        }
        Err(error) => {
            log::warn!(
                "paneflow-host: invalid config {}: {error}; keeping the previous spawn settings",
                path.display()
            );
            None
        }
    }
}

fn named_sessions(sessions: &[(SessionId, Option<u32>)]) -> String {
    let names: Vec<_> = sessions
        .iter()
        .map(|(session, process)| match process {
            Some(pid) => format!("session {session} (process {pid})"),
            None => format!("session {session}"),
        })
        .collect();
    names.join(", ")
}

fn unrecorded_end(reasons: &[String]) -> HostError {
    HostError::Storage(format!(
        "{}. Every program ended, and the server is still running to keep these records. Stop it again to retry",
        reasons.join("; ")
    ))
}

fn ports_frame(session: &SessionId, ports: &paneflow_api::methods::ports::TerminalPorts) -> Value {
    json!({"type": crate::port_watch::PORTS_FRAME, "session": session, "ports": ports})
}

fn leaders_of(sessions: &BTreeMap<SessionId, SessionRecord>) -> Vec<paneflow_peer::PaneLeader> {
    sessions
        .iter()
        .filter_map(|(session, record)| {
            let manifest = record
                .manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            leader_of(session, &manifest, record.runtime.as_deref())
        })
        .collect()
}

fn leader_of(
    session: &SessionId,
    manifest: &SessionManifest,
    runtime: Option<&SessionRuntime>,
) -> Option<paneflow_peer::PaneLeader> {
    let process = manifest.process?;
    #[cfg(not(windows))]
    let _ = runtime;
    Some(paneflow_peer::PaneLeader {
        session: session.to_string(),
        workspace: manifest.workspace.as_ref().map(ToString::to_string),
        pid: process.pid,
        started_at: process.started_at?,
        process_session: manifest.process_session,
        #[cfg(windows)]
        job: runtime.and_then(SessionRuntime::pane_job),
    })
}

fn pending_launches(
    sessions: &BTreeMap<SessionId, SessionRecord>,
) -> impl Iterator<Item = &PendingLaunch> {
    sessions
        .values()
        .filter_map(|record| record.launch.as_ref())
}

fn launches_that_may_have_started(
    sessions: &BTreeMap<SessionId, SessionRecord>,
    caller: (u32, u64),
) -> Vec<OperationId> {
    pending_launches(sessions)
        .filter(|launch| launch.child.may_have_started(caller))
        .map(|launch| launch.operation)
        .collect()
}

#[cfg(debug_assertions)]
fn test_sandbox_sid(user: &BTreeMap<String, String>) -> Option<&String> {
    user.get("PANEFLOW_TEST_SANDBOX_SID")
}

#[cfg(not(debug_assertions))]
fn test_sandbox_sid(_user: &BTreeMap<String, String>) -> Option<&String> {
    None
}

#[cfg(test)]
mod detached_tests;
#[cfg(test)]
mod launch_caller_tests;
#[cfg(all(test, unix))]
mod resume_launch_tests;
#[cfg(test)]
pub(crate) mod resume_restart_tests;
#[cfg(test)]
mod resume_tests;
#[cfg(test)]
mod shutdown_tests;
#[cfg(test)]
mod stopped_restore_tests;
#[cfg(test)]
mod tests;
