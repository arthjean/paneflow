use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{
    Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError, channel, sync_channel,
};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use crate::announcement_feed::{AnnouncementFeed, ProgramAnnouncement};
use crate::wrapped_command::Foreground;
use paneflow_api::methods::announcements::ProgressState;
use paneflow_api::methods::program_records::RecordNews;
use paneflow_config::schema::SessionGeneration;
use paneflow_terminal_ghostty as ghostty;
use portable_pty::{CommandBuilder, PtySize};

use crate::drawn::{self, DrawnProgram, ScreenSize};
use crate::far::receipt::{LostBefore, Report};
use crate::host::{CellSize, SessionAppearance};
use crate::image_file::ImageSources;
use crate::image_relay::ImageRelay;
use crate::process::ProcessIdentity;
use crate::process_listing::{LISTING_INTERVAL, ListingSlot};
use crate::protocol::{InputOrigin, MAX_CHECKPOINT_BYTES, MAX_OUTPUT_TAIL_BYTES, REQUEST_DEADLINE};
use crate::stream::{LAST_SCREEN_WINDOW, LAST_SCREENS, LastScreen, OutputStream};

mod rest;

use ghostty::program_status::ProgramStatusRecords;
use rest::{EngineSetup, Rest};

const READ_CHUNK_BYTES: usize = 32 * 1024;
const IMAGE_READ_PATIENCE: Duration = Duration::from_secs(10);
const IMAGE_READ_POLL: Duration = Duration::from_millis(20);
const PTY_INBOX_BYTES: usize = 2 * 1024 * 1024;
const DRAIN_SLICE_BYTES: usize = 64 * 1024;
const WSLENV: &str = "WSLENV";
const CONTROL_QUEUE_SLOTS: usize = 64;
const MAX_QUEUED_INPUTS: usize = 32 * 1024;
pub const MAX_INPUT_QUEUE_BYTES: usize = 2 * 1024 * 1024;
const QUEUE_RETRY: Duration = Duration::from_millis(5);
const DESCENDANT_RECONCILE_MIN: Duration = Duration::from_millis(100);
const DESCENDANT_RECONCILE_MAX: Duration = Duration::from_secs(1);
pub const BELL_SIGNAL_INTERVAL_MS: u64 = 2_000;
const UNATTENDED_STOP_RETRY: Duration = Duration::from_secs(1);
#[cfg(unix)]
const STOPPED: &str = "Terminated";
const FORCE_SIGNAL_AFTER: Duration = Duration::from_millis(100);
const FORCE_SIGNAL_AGAIN_AFTER: Duration = Duration::from_millis(250);
#[cfg(windows)]
const TREE_TERMINATE_WAIT: Duration = Duration::from_millis(250);
pub const FINAL_TEXT_MAX_BYTES: usize = 512 * 1024;
pub const STARTUP_DEADLINE: Duration = Duration::from_secs(10);
pub const STOP_BUDGET: Duration = Duration::from_secs(5);
pub(crate) const DEFAULT_CELL: CellSize = CellSize {
    width: 8,
    height: 16,
};
const SCROLLBACK_BYTES_PER_LINE: usize = 1024;
const MAX_SCROLLBACK_BYTES: usize = 128 * 1024 * 1024;
pub const CONTINUATION_MAX_BYTES: usize = 64 * 1024;
pub(crate) const MEMORY_USAGE_BUDGET: Duration = Duration::from_millis(500);
const NEWLINE_CHAR: char = '\n';
const RUNTIME_PANIC_REASON: &str =
    "the session runtime panicked; its child process is held for recovery";
const LATE_LAUNCH_CANCELLED: &str = "the launch was cancelled before its process was published";
const EXIT_UNOBSERVED: &str = "the child exit status was not observed";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnSpec {
    pub shell: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub unset_env: Vec<String>,
    pub cols: u16,
    pub rows: u16,
    pub scrollback_lines: usize,
    pub appearance: Option<SessionAppearance>,
    pub cell: Option<CellSize>,
    pub xt_checksum: XtChecksum,
    pub session: Option<paneflow_config::schema::SessionId>,
    pub sandbox: Option<crate::sandbox::SandboxPlan>,
    pub program_resume: Option<crate::program_resume::PaneToken>,
    pub drawn: Option<DrawnProgram>,
    pub far: Option<Arc<crate::far::Far>>,
    pub timings: crate::timings::HostTimings,
    pub(crate) sleep_room: Option<Arc<crate::sealed_file::SleepRoom>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct XtChecksum {
    pub report: bool,
    pub extension: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitOutcome {
    pub code: i64,
    pub signal: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletedRecord {
    pub generation: SessionGeneration,
    pub exit: ExitOutcome,
    pub final_offset: u64,
    pub complete: bool,
    pub text: String,
}

#[derive(Debug, Clone)]
pub enum RuntimeNotice {
    SandboxFolderOpened(PathBuf),
    ChildStarting(Option<paneflow_peer::StartBound>),
    ChildStarted(paneflow_peer::PaneLeader),
    Title(String, Option<crate::pane_facts::ProcessRef>),
    WorkingDirectory(String, Option<crate::pane_facts::ProcessRef>),
    Exited(ExitOutcome),
    Unverified(String),
    Completed(CompletedRecord),
    ProgramResume(crate::program_resume::ReportSequence),
    ProgramRecords(Vec<RecordNews>),
    Announced(Vec<ProgramAnnouncement>),
}

pub type RuntimeObserver = Arc<dyn Fn(RuntimeNotice) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpoint {
    pub generation: SessionGeneration,
    pub offset: u64,
    pub cols: u16,
    pub rows: u16,
    pub snapshot: Vec<u8>,
    pub cell: CellSize,
    pub size_owner: Option<String>,
    pub appearance: Option<SessionAppearance>,
    pub runtime_id: u64,
    pub requests: ghostty::RecentRequests,
    pub facts: ghostty::ProgramFacts,
    pub remote_generation: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewportScan {
    pub foreground_process_group: Option<i32>,
    pub cols: u16,
    pub rows: u16,
    pub title: Option<String>,
    pub title_owner: Option<crate::pane_facts::ProcessRef>,
    pub title_sequence: u64,
    pub foreground: Option<crate::pane_facts::ProcessRef>,
    pub job: Option<Foreground>,
    pub far_foreground: Option<paneflow_api::methods::facts::ForegroundProcess>,
    pub progress: Option<&'static str>,
    pub program_status: Option<ghostty::ProgramStatusReport>,
    pub program_records: Vec<crate::pane_facts::ProgramRecord>,
    pub program_turns: u64,
    pub program_finished: u64,
    pub program_errors: u64,
    pub program_status_capable: bool,
    pub program_status_reported: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRequest {
    pub options: ghostty::FormatterOptions,
    pub area: Option<ghostty::FormatArea>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenModes {
    pub alternate_screen: bool,
    pub modes: Vec<ghostty::TerminalMode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputSlice {
    pub offset: u64,
    pub data: Vec<u8>,
    pub end_offset: u64,
    pub live: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StopReport {
    pub exit: Option<ExitOutcome>,
    pub descendants_unresolved: usize,
    pub unverified: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RuntimeError {
    #[error("the session runtime is gone")]
    Gone,
    #[error("the session did not answer within {0:?}")]
    Deadline(Duration),
    #[error("the session is not running")]
    NotLive,
    #[error("the session process could not be verified: {0}")]
    Unverified(String),
    #[error("terminal state of {bytes} bytes exceeds the {limit}-byte attachment limit")]
    CheckpointTooLarge { bytes: usize, limit: usize },
    #[error("output offset {requested} was evicted; the tail now covers {tail_start}..{tail_end}")]
    OutputEvicted {
        requested: u64,
        tail_start: u64,
        tail_end: u64,
    },
    #[error("{0}")]
    Area(ghostty::AreaError),
    #[error("the output is {bytes} bytes, more than the {limit} the server formats at once")]
    OutputTooLarge { bytes: usize, limit: usize },
    #[error("terminal engine error: {0}")]
    Engine(String),
    #[error("pty error: {0}")]
    Pty(String),
    #[error("pty error: {0}")]
    InputFull(String),
    #[error(
        "{0} did not confirm this input, so it may not have arrived; check the terminal before you send it again"
    )]
    InputUnconfirmed(String),
    #[error(
        "input sent to this terminal before was lost on its way to {label}, so this input was not sent; check the terminal, then send the whole command again. Pieces of a command are refused until one ends with Enter, for {seconds} seconds at most once the connection is back",
        label = .0,
        seconds = paneflow_api::methods::terminal::REFUSED_AFTER_A_LOSS_S
    )]
    InputAfterALoss(String),
    #[error(
        "another command was cut on its way to {label}. This input could be the end of it, so it was not sent. If it is something else, trying again is safe: this is refused for {seconds} seconds at most once the connection is back",
        label = .0,
        seconds = paneflow_api::methods::terminal::REFUSED_AFTER_A_LOSS_S
    )]
    InputAfterTheLossOfAnother(String),
    #[error("the program on {0} that this input was meant for has ended, so nothing was sent")]
    ProgramReplaced(String),
}

#[derive(Debug, Default)]
pub(crate) struct Aim {
    pub(crate) remote_generation: Option<u64>,
    pub(crate) report: Report,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SpawnError(pub String);

enum Command {
    SurfaceEvent(
        crate::surface_event::Event,
        Aim,
        SyncSender<Result<(usize, Option<ghostty::PointerOutcome>), RuntimeError>>,
    ),
    Checkpoint(SyncSender<Result<Checkpoint, RuntimeError>>),
    CheckpointSize(SyncSender<Result<usize, RuntimeError>>),
    Text(SyncSender<Result<String, RuntimeError>>),
    Viewport(SyncSender<Result<ViewportScan, RuntimeError>>),
    BracketedPaste(SyncSender<Result<bool, RuntimeError>>),
    Format(Box<ScreenRequest>, SyncSender<Result<String, RuntimeError>>),
    Modes(SyncSender<Result<ScreenModes, RuntimeError>>),
    EncodeKey(
        Box<ghostty::KeyInput>,
        Option<bool>,
        SyncSender<Result<Vec<u8>, RuntimeError>>,
    ),
    MemoryUsage(SyncSender<Result<SessionMemory, RuntimeError>>),
    InputParts(
        Vec<crate::input_parts::Part>,
        Aim,
        SyncSender<Result<usize, RuntimeError>>,
    ),
    Input(
        Vec<u8>,
        InputOrigin,
        Aim,
        SyncSender<Result<usize, RuntimeError>>,
    ),
    Resize {
        cols: u16,
        rows: u16,
        cell: Option<CellSize>,
        owner: Option<String>,
        reply: SyncSender<Result<(), RuntimeError>>,
    },
    Appearance(SessionAppearance, SyncSender<Result<(), RuntimeError>>),
    ClearHistory(SyncSender<Result<(), RuntimeError>>),
    Reset(SyncSender<Result<(), RuntimeError>>),
    Stop {
        deadline: Instant,
        reply: SyncSender<StopReport>,
    },
    #[cfg(test)]
    InjectPanic,
    #[cfg(test)]
    InjectStall(Duration),
    #[cfg(all(test, windows))]
    BeforeTermination(Box<dyn FnOnce() + Send>),
}

enum Message {
    OutputReady,
    ReplaceRemoteScreen(crate::far::Screen, SyncSender<bool>),
    Eof,
    ChildExited(Result<ExitOutcome, String>),
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    RootExiting(SyncSender<()>),
    Command(Command),
    ProcessListing,
    Sealed,
}

#[derive(Default)]
struct InboxState {
    chunks: VecDeque<Vec<u8>>,
    bytes: usize,
    notified: bool,
    closed: bool,
}

#[derive(Default)]
struct PtyInbox {
    state: Mutex<InboxState>,
    drained: Condvar,
}

impl PtyInbox {
    fn push(&self, chunk: Vec<u8>, tx: &SyncSender<Message>) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !state.closed
            && state.bytes + chunk.len() > PTY_INBOX_BYTES
            && !state.chunks.is_empty()
        {
            state = self
                .drained
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        if state.closed {
            return true;
        }
        state.bytes += chunk.len();
        state.chunks.push_back(chunk);
        let notify = !state.notified;
        state.notified = true;
        drop(state);
        !notify || tx.send(Message::OutputReady).is_ok()
    }

    fn usage(&self) -> (usize, usize) {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (state.bytes, state.chunks.len())
    }

    fn take_slice(&self, max_bytes: usize) -> (VecDeque<Vec<u8>>, bool) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut taken = VecDeque::new();
        let mut taken_bytes = 0usize;
        while let Some(chunk) = state.chunks.front() {
            if taken_bytes > 0 && taken_bytes + chunk.len() > max_bytes {
                break;
            }
            taken_bytes += chunk.len();
            let chunk = state.chunks.pop_front().unwrap_or_default();
            taken.push_back(chunk);
        }
        state.bytes = state.bytes.saturating_sub(taken_bytes);
        let more = !state.chunks.is_empty();
        state.notified = more;
        drop(state);
        self.drained.notify_all();
        (taken, more)
    }

    fn close(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.closed = true;
        state.chunks.clear();
        state.bytes = 0;
        drop(state);
        self.drained.notify_all();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub struct RuntimeResources {
    pub tail_retained_bytes: usize,
    pub tail_allocated_bytes: usize,
    pub tail_budget_bytes: usize,
    pub inbox_bytes: usize,
    pub inbox_chunks: usize,
    pub inbox_budget_bytes: usize,
    pub input_queued_bytes: usize,
    pub input_budget_bytes: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct SessionMemory {
    pub resident_bytes: u64,
    pub virtual_bytes: u64,
    pub compressed_bytes: u64,
    pub image_bytes: u64,
    pub compression_supported: bool,
    pub asleep: bool,
    pub asleep_file_bytes: u64,
}

impl From<ghostty::TerminalMemoryUsage> for SessionMemory {
    fn from(usage: ghostty::TerminalMemoryUsage) -> Self {
        Self {
            resident_bytes: usage
                .primary_resident_bytes
                .saturating_add(usage.alternate_resident_bytes),
            virtual_bytes: usage
                .primary_virtual_bytes
                .saturating_add(usage.alternate_virtual_bytes),
            compressed_bytes: usage
                .primary_compressed_bytes
                .saturating_add(usage.alternate_compressed_bytes),
            image_bytes: usage
                .primary_image_bytes
                .saturating_add(usage.alternate_image_bytes),
            compression_supported: usage.compression_supported,
            asleep: false,
            asleep_file_bytes: 0,
        }
    }
}

struct Shared {
    exit: Mutex<Option<ExitOutcome>>,
    unverified: Mutex<Option<String>>,
    descendants_unresolved: AtomicUsize,
    input_queued_bytes: AtomicUsize,
    queued_inputs: AtomicUsize,
    #[cfg(any(test, feature = "test-support"))]
    input_gate: Arc<crate::input_gate::InputGate>,
    stop_requested: AtomicBool,
    retired: AtomicBool,
    output_changed_at_ms: AtomicU64,
    bell_at_ms: AtomicU64,
    input_at_ms: AtomicU64,
    resets: AtomicU64,
    title_sequence: AtomicU64,
    asleep: AtomicBool,
    stream: Arc<OutputStream>,
    runtime_id: u64,
    inbox: PtyInbox,
    containment: Mutex<Option<crate::peer::PaneContainment>>,
    #[cfg(unix)]
    foreground_terminal: Mutex<Option<std::os::fd::OwnedFd>>,
    #[cfg(test)]
    tracked_descendants: AtomicUsize,
}

impl Shared {
    fn new(output_tail_bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            exit: Mutex::new(None),
            unverified: Mutex::new(None),
            descendants_unresolved: AtomicUsize::new(0),
            input_queued_bytes: AtomicUsize::new(0),
            queued_inputs: AtomicUsize::new(0),
            #[cfg(any(test, feature = "test-support"))]
            input_gate: Arc::default(),
            stop_requested: AtomicBool::new(false),
            retired: AtomicBool::new(false),
            output_changed_at_ms: AtomicU64::new(0),
            bell_at_ms: AtomicU64::new(0),
            input_at_ms: AtomicU64::new(0),
            resets: AtomicU64::new(0),
            title_sequence: AtomicU64::new(0),
            asleep: AtomicBool::new(false),
            stream: OutputStream::new(output_tail_bytes),
            runtime_id: paneflow_wire::data::random_nonce(),
            inbox: PtyInbox::default(),
            containment: Mutex::new(None),
            #[cfg(unix)]
            foreground_terminal: Mutex::new(None),
            #[cfg(test)]
            tracked_descendants: AtomicUsize::new(0),
        })
    }

    fn contain(&self, containment: crate::peer::PaneContainment) {
        *self
            .containment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(containment);
    }

    fn release_containment(&self) {
        *self
            .containment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    #[cfg(unix)]
    fn foreground_terminal(&self) -> std::sync::MutexGuard<'_, Option<std::os::fd::OwnedFd>> {
        self.foreground_terminal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn input_left_the_queue(&self, bytes: usize) {
        self.input_queued_bytes.fetch_sub(bytes, Ordering::AcqRel);
        self.queued_inputs.fetch_sub(1, Ordering::AcqRel);
    }

    #[cfg(unix)]
    fn watch_foreground_of(&self, master: &(dyn portable_pty::MasterPty + Send)) {
        let duplicate = master.as_raw_fd().map(|master| {
            unsafe { std::os::fd::BorrowedFd::borrow_raw(master) }.try_clone_to_owned()
        });
        match duplicate {
            Some(Ok(terminal)) => *self.foreground_terminal() = Some(terminal),
            Some(Err(error)) => {
                log::warn!("paneflow-host: a pane's foreground group cannot be watched: {error}");
            }
            None => {}
        }
    }

    #[cfg(unix)]
    fn foreground_process_group(&self) -> Option<u64> {
        use std::os::fd::AsRawFd as _;
        let group = unsafe { libc::tcgetpgrp(self.foreground_terminal().as_ref()?.as_raw_fd()) };
        u64::try_from(group).ok().filter(|group| *group > 0)
    }

    fn process_session(&self) -> Option<u32> {
        self.containment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|containment| containment.process_session)
    }

    #[cfg(windows)]
    fn pane_job(&self) -> Option<Arc<paneflow_peer::PaneJob>> {
        self.containment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|containment| containment.job.clone())
    }

    fn exit(&self) -> Option<ExitOutcome> {
        self.exit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn unverified(&self) -> Option<String> {
        self.unverified
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn doubt_unless_ended(&self, reason: &str) {
        let exit = self
            .exit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if exit.is_none() {
            self.set_unverified(Some(reason.into()));
        }
    }

    fn set_unverified(&self, reason: Option<String>) {
        *self
            .unverified
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = reason;
    }
}

pub struct SessionRuntime {
    tx: Arc<SyncSender<Message>>,
    shared: Arc<Shared>,
    generation: SessionGeneration,
    process: Option<ProcessIdentity>,
}

pub(crate) type LaunchGate = Box<dyn FnOnce(&AtomicBool) -> Result<(), String> + Send>;

pub struct LaunchHandle {
    tx: Arc<SyncSender<Message>>,
    shared: Arc<Shared>,
    generation: SessionGeneration,
    startup_rx: Receiver<Result<Option<ProcessIdentity>, String>>,
}

pub enum LaunchWait {
    Ready(SessionRuntime),
    Recovery(SessionRuntime),
    Failed(String),
    Pending(LaunchHandle),
}

#[derive(Clone)]
pub struct LaunchCancel(Arc<Shared>);

impl LaunchCancel {
    pub fn cancel(&self) {
        self.0.stop_requested.store(true, Ordering::Release);
    }
}

impl LaunchHandle {
    pub fn wait(self, budget: Duration) -> LaunchWait {
        match self.startup_rx.recv_timeout(budget) {
            Ok(Ok(process)) => {
                if self.shared.stop_requested.load(Ordering::Acquire) {
                    self.shared.doubt_unless_ended(LATE_LAUNCH_CANCELLED);
                }
                let runtime = SessionRuntime {
                    tx: self.tx,
                    shared: self.shared,
                    generation: self.generation,
                    process,
                };
                if runtime.unverified().is_some() {
                    LaunchWait::Recovery(runtime)
                } else {
                    LaunchWait::Ready(runtime)
                }
            }
            Ok(Err(reason)) => LaunchWait::Failed(reason),
            Err(RecvTimeoutError::Timeout) => LaunchWait::Pending(self),
            Err(RecvTimeoutError::Disconnected) => {
                LaunchWait::Failed("the session thread ended before reporting its start".into())
            }
        }
    }

    pub fn cancel(&self) {
        self.shared.stop_requested.store(true, Ordering::Release);
    }

    pub fn canceller(&self) -> LaunchCancel {
        LaunchCancel(Arc::clone(&self.shared))
    }
}

impl SessionRuntime {
    #[cfg(test)]
    pub fn launch(
        spec: SpawnSpec,
        generation: SessionGeneration,
        observer: RuntimeObserver,
    ) -> Result<LaunchHandle, SpawnError> {
        Self::launch_with_output(spec, generation, observer, None, None)
    }

    pub(crate) fn launch_with_output(
        spec: SpawnSpec,
        generation: SessionGeneration,
        observer: RuntimeObserver,
        output: Option<&crate::stream::LaunchOutput>,
        gate: Option<LaunchGate>,
    ) -> Result<LaunchHandle, SpawnError> {
        let (tx, rx) = sync_channel::<Message>(CONTROL_QUEUE_SLOTS);
        let (startup_tx, startup_rx) = sync_channel::<Result<Option<ProcessIdentity>, String>>(1);
        let shared = Shared::new(spec.timings.output_tail_bytes);
        if let Some(output) = output {
            output.record(shared.runtime_id, &shared.stream);
        }
        let thread_shared = Arc::clone(&shared);
        let thread_tx = tx.clone();
        let tx = Arc::new(tx);
        let listing_wake = Arc::downgrade(&tx);
        std::thread::Builder::new()
            .name("paneflow-host-session".into())
            .spawn(move || {
                if let Some(gate) = gate
                    && let Err(reason) = gate(&thread_shared.stop_requested)
                {
                    let _ = startup_tx.send(Err(reason));
                    return;
                }
                run(
                    spec,
                    generation,
                    SessionSenders {
                        tx: thread_tx,
                        listing_wake,
                    },
                    rx,
                    thread_shared,
                    observer,
                    startup_tx,
                )
            })
            .map_err(|e| SpawnError(format!("could not start the session thread: {e}")))?;
        Ok(LaunchHandle {
            tx,
            shared,
            generation,
            startup_rx,
        })
    }

    #[cfg(test)]
    pub fn spawn(
        spec: SpawnSpec,
        generation: SessionGeneration,
        observer: RuntimeObserver,
    ) -> Result<Self, SpawnError> {
        match Self::launch(spec, generation, observer)?.wait(STARTUP_DEADLINE) {
            LaunchWait::Ready(runtime) => Ok(runtime),
            LaunchWait::Recovery(runtime) => {
                let reason = runtime
                    .unverified()
                    .unwrap_or_else(|| "startup needs recovery".into());
                let _ = runtime.stop();
                Err(SpawnError(reason))
            }
            LaunchWait::Failed(reason) => Err(SpawnError(reason)),
            LaunchWait::Pending(handle) => {
                handle.cancel();
                Err(SpawnError("the session did not start in time".to_string()))
            }
        }
    }

    pub fn generation(&self) -> SessionGeneration {
        self.generation
    }

    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    fn tracked_descendants(&self) -> usize {
        self.shared.tracked_descendants.load(Ordering::Acquire)
    }

    pub fn process(&self) -> Option<ProcessIdentity> {
        self.process
    }

    pub fn process_session(&self) -> Option<u32> {
        self.shared.process_session()
    }

    #[cfg(windows)]
    pub fn pane_job(&self) -> Option<Arc<paneflow_peer::PaneJob>> {
        self.shared.pane_job()
    }

    #[cfg(windows)]
    pub fn program_signal(&self) -> Option<u64> {
        static FAILURE_LOGGED: AtomicBool = AtomicBool::new(false);
        let job = self.shared.pane_job()?;
        job.process_changes()
            .inspect_err(|reason| {
                if !FAILURE_LOGGED.swap(true, Ordering::AcqRel) {
                    log::warn!(
                        "paneflow-host: a pane's Job Object reports no process changes ({reason}); a program that starts silently is found by a later read"
                    );
                }
            })
            .ok()
    }

    #[cfg(unix)]
    pub fn program_signal(&self) -> Option<u64> {
        self.shared.foreground_process_group()
    }

    #[cfg(not(any(unix, windows)))]
    pub fn program_signal(&self) -> Option<u64> {
        None
    }

    pub fn exit(&self) -> Option<ExitOutcome> {
        self.shared.exit()
    }

    pub fn unverified(&self) -> Option<String> {
        self.shared.unverified()
    }

    pub fn descendants_unresolved(&self) -> usize {
        self.shared.descendants_unresolved.load(Ordering::Acquire)
    }

    pub fn output_changed_at_ms(&self) -> Option<u64> {
        let changed_at = self.shared.output_changed_at_ms.load(Ordering::Acquire);
        (changed_at != 0).then_some(changed_at)
    }

    pub fn bell_at_ms(&self) -> Option<u64> {
        let rang_at = self.shared.bell_at_ms.load(Ordering::Acquire);
        (rang_at != 0).then_some(rang_at)
    }

    pub fn input_at_ms(&self) -> Option<u64> {
        let typed_at = self.shared.input_at_ms.load(Ordering::Acquire);
        (typed_at != 0).then_some(typed_at)
    }

    pub fn resets(&self) -> u64 {
        self.shared.resets.load(Ordering::Acquire)
    }

    pub fn title_sequence(&self) -> u64 {
        self.shared.title_sequence.load(Ordering::Acquire)
    }

    pub fn is_asleep(&self) -> bool {
        self.shared.asleep.load(Ordering::Acquire)
    }

    pub fn is_live(&self) -> bool {
        self.shared.exit().is_none() && self.shared.unverified().is_none()
    }

    pub fn owns_process(&self) -> bool {
        self.shared.exit().is_none() || self.descendants_unresolved() > 0
    }

    pub fn retired(&self) -> bool {
        self.shared.retired.load(Ordering::Acquire)
    }

    pub fn stream(&self) -> Arc<OutputStream> {
        Arc::clone(&self.shared.stream)
    }

    pub fn runtime_id(&self) -> u64 {
        self.shared.runtime_id
    }

    fn send_bounded(&self, message: Message, budget: Duration) -> Result<(), RuntimeError> {
        use std::sync::mpsc::TrySendError;
        let deadline = Instant::now() + budget;
        let mut message = message;
        loop {
            match self.tx.try_send(message) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Disconnected(_)) => return Err(RuntimeError::Gone),
                Err(TrySendError::Full(returned)) => {
                    if Instant::now() >= deadline {
                        return Err(RuntimeError::Deadline(budget));
                    }
                    message = returned;
                    std::thread::sleep(QUEUE_RETRY);
                }
            }
        }
    }

    fn ask<T>(
        &self,
        build: impl FnOnce(SyncSender<Result<T, RuntimeError>>) -> Command,
    ) -> Result<T, RuntimeError> {
        self.ask_within(REQUEST_DEADLINE, build)
    }

    fn ask_within<T>(
        &self,
        budget: Duration,
        build: impl FnOnce(SyncSender<Result<T, RuntimeError>>) -> Command,
    ) -> Result<T, RuntimeError> {
        let deadline = Instant::now() + budget;
        let reply = self.send_within(deadline, budget, build)?;
        reply.wait()
    }

    fn send_within<T>(
        &self,
        deadline: Instant,
        budget: Duration,
        build: impl FnOnce(SyncSender<Result<T, RuntimeError>>) -> Command,
    ) -> Result<PendingReply<T>, RuntimeError> {
        if self.retired() {
            return Err(match self.unverified() {
                Some(reason) => RuntimeError::Unverified(reason),
                None => RuntimeError::NotLive,
            });
        }
        let (reply_tx, reply_rx) = sync_channel(1);
        self.send_bounded(
            Message::Command(build(reply_tx)),
            deadline.saturating_duration_since(Instant::now()),
        )
        .map_err(|error| match error {
            RuntimeError::Deadline(_) => RuntimeError::Deadline(budget),
            other => other,
        })?;
        Ok(PendingReply {
            reply: reply_rx,
            deadline,
            budget,
        })
    }

    pub fn checkpoint(&self) -> Result<Checkpoint, RuntimeError> {
        self.ask(Command::Checkpoint)
    }

    pub fn checkpoint_size(&self) -> Result<usize, RuntimeError> {
        self.ask(Command::CheckpointSize)
    }

    pub fn resources(&self) -> RuntimeResources {
        let stream = self.shared.stream.status();
        let (inbox_bytes, inbox_chunks) = self.shared.inbox.usage();
        RuntimeResources {
            tail_retained_bytes: stream.retained_bytes,
            tail_allocated_bytes: stream.allocated_bytes,
            tail_budget_bytes: MAX_OUTPUT_TAIL_BYTES,
            inbox_bytes,
            inbox_chunks,
            inbox_budget_bytes: PTY_INBOX_BYTES,
            input_queued_bytes: self.shared.input_queued_bytes.load(Ordering::Acquire),
            input_budget_bytes: MAX_INPUT_QUEUE_BYTES,
        }
    }

    pub fn text(&self) -> Result<String, RuntimeError> {
        self.ask(Command::Text)
    }

    pub fn viewport_scan(&self, budget: Duration) -> Result<ViewportScan, RuntimeError> {
        self.ask_within(budget, Command::Viewport)
    }

    pub(crate) fn encode_client_key(
        &self,
        input: ghostty::KeyInput,
        option_as_meta: bool,
    ) -> Result<Vec<u8>, RuntimeError> {
        self.ask(|reply| Command::EncodeKey(Box::new(input), Some(option_as_meta), reply))
    }

    pub(crate) fn surface_event(
        &self,
        event: crate::surface_event::Event,
        aim: Aim,
    ) -> Result<(usize, Option<ghostty::PointerOutcome>), RuntimeError> {
        self.ask(|reply| Command::SurfaceEvent(event, aim, reply))
    }

    pub fn encode_key(&self, input: ghostty::KeyInput) -> Result<Vec<u8>, RuntimeError> {
        self.ask(|reply| Command::EncodeKey(Box::new(input), None, reply))
    }

    pub fn bracketed_paste_enabled(&self) -> Result<bool, RuntimeError> {
        self.ask(Command::BracketedPaste)
    }

    pub fn format_screen(&self, request: ScreenRequest) -> Result<String, RuntimeError> {
        self.ask(|reply| Command::Format(Box::new(request), reply))
    }

    pub fn screen_modes(&self) -> Result<ScreenModes, RuntimeError> {
        self.ask(Command::Modes)
    }

    #[cfg(unix)]
    pub fn input_mode(&self) -> Result<paneflow_api::methods::terminal::InputMode, RuntimeError> {
        use std::os::fd::AsFd as _;
        let terminal = self.shared.foreground_terminal();
        let terminal = terminal.as_ref().ok_or(RuntimeError::NotLive)?;
        crate::input_mode::of_terminal(terminal.as_fd())
            .map_err(|error| RuntimeError::Pty(error.to_string()))
    }

    pub fn request_memory_usage(
        &self,
        deadline: Instant,
    ) -> Result<PendingReply<SessionMemory>, RuntimeError> {
        self.send_within(deadline, MEMORY_USAGE_BUDGET, Command::MemoryUsage)
    }

    #[cfg(test)]
    pub fn output(&self, from: u64, max: usize) -> Result<OutputSlice, RuntimeError> {
        self.shared
            .stream
            .read(from, max)
            .map_err(|evicted| RuntimeError::OutputEvicted {
                requested: evicted.requested,
                tail_start: evicted.tail_start,
                tail_end: evicted.tail_end,
            })
    }

    pub fn input(&self, bytes: Vec<u8>) -> Result<usize, RuntimeError> {
        self.input_from(bytes, InputOrigin::Typed)
    }

    pub fn input_from(&self, bytes: Vec<u8>, origin: InputOrigin) -> Result<usize, RuntimeError> {
        self.input_aimed(bytes, origin, Aim::default())
    }

    pub(crate) fn input_aimed(
        &self,
        bytes: Vec<u8>,
        origin: InputOrigin,
        aim: Aim,
    ) -> Result<usize, RuntimeError> {
        self.queue_aimed(bytes, origin, aim)?.wait()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_input_for_test(&self) -> crate::input_gate::HeldInput {
        self.shared.input_gate.hold()
    }

    pub(crate) fn queue_input(
        &self,
        bytes: Vec<u8>,
        origin: InputOrigin,
    ) -> Result<PendingReply<usize>, RuntimeError> {
        self.queue_aimed(bytes, origin, Aim::default())
    }

    fn queue_aimed(
        &self,
        bytes: Vec<u8>,
        origin: InputOrigin,
        aim: Aim,
    ) -> Result<PendingReply<usize>, RuntimeError> {
        if !self.is_live() {
            return Err(RuntimeError::NotLive);
        }
        let deadline = Instant::now() + REQUEST_DEADLINE;
        self.send_within(deadline, REQUEST_DEADLINE, |reply| {
            Command::Input(bytes, origin, aim, reply)
        })
    }

    pub(crate) fn input_parts(
        &self,
        parts: Vec<crate::input_parts::Part>,
        aim: Aim,
    ) -> Result<usize, RuntimeError> {
        if !self.is_live() {
            return Err(RuntimeError::NotLive);
        }
        self.ask(|reply| Command::InputParts(parts, aim, reply))
    }

    pub fn resize(&self, cols: u16, rows: u16, cell: Option<CellSize>) -> Result<(), RuntimeError> {
        self.resize_for(cols, rows, cell, None)
    }

    pub(crate) fn resize_for(
        &self,
        cols: u16,
        rows: u16,
        cell: Option<CellSize>,
        owner: Option<String>,
    ) -> Result<(), RuntimeError> {
        self.ask(|reply| Command::Resize {
            cols,
            rows,
            cell,
            owner,
            reply,
        })
    }

    pub fn set_appearance(&self, appearance: SessionAppearance) -> Result<(), RuntimeError> {
        self.ask(|reply| Command::Appearance(appearance, reply))
    }

    pub fn clear_history(&self) -> Result<(), RuntimeError> {
        self.ask(Command::ClearHistory)
    }

    pub fn reset(&self) -> Result<(), RuntimeError> {
        self.ask(Command::Reset)
    }

    pub fn stop(&self) -> Result<StopReport, RuntimeError> {
        self.stop_until(Instant::now() + STOP_BUDGET)
    }

    pub fn stop_until(&self, deadline: Instant) -> Result<StopReport, RuntimeError> {
        self.shared.stop_requested.store(true, Ordering::Release);
        if self.retired()
            && self.exit().is_some()
            && self.descendants_unresolved() == 0
            && self.unverified().is_none()
        {
            return Ok(StopReport {
                exit: self.exit(),
                descendants_unresolved: 0,
                unverified: None,
            });
        }
        let (reply_tx, reply_rx) = sync_channel(1);
        let budget = deadline.saturating_duration_since(Instant::now());
        self.send_bounded(
            Message::Command(Command::Stop {
                deadline,
                reply: reply_tx,
            }),
            budget,
        )?;
        match reply_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(report) => Ok(report),
            Err(RecvTimeoutError::Timeout) => Err(RuntimeError::Deadline(budget)),
            Err(RecvTimeoutError::Disconnected) => Err(RuntimeError::Gone),
        }
    }

    #[cfg(test)]
    pub(crate) fn inject_panic(&self) {
        let _ = self.send_bounded(Message::Command(Command::InjectPanic), REQUEST_DEADLINE);
    }

    #[cfg(test)]
    pub(crate) fn inject_stall(&self, stall: Duration) {
        let _ = self.send_bounded(
            Message::Command(Command::InjectStall(stall)),
            REQUEST_DEADLINE,
        );
    }

    #[cfg(all(test, windows))]
    pub(crate) fn before_termination(&self, step: impl FnOnce() + Send + 'static) {
        let _ = self.send_bounded(
            Message::Command(Command::BeforeTermination(Box::new(step))),
            REQUEST_DEADLINE,
        );
    }
}

pub struct PendingReply<T> {
    reply: Receiver<Result<T, RuntimeError>>,
    deadline: Instant,
    budget: Duration,
}

impl<T> PendingReply<T> {
    pub fn wait(self) -> Result<T, RuntimeError> {
        self.answer().unwrap_or_else(Err)
    }

    pub(crate) fn answer(self) -> Result<Result<T, RuntimeError>, RuntimeError> {
        match self
            .reply
            .recv_timeout(self.deadline.saturating_duration_since(Instant::now()))
        {
            Ok(result) => Ok(result),
            Err(RecvTimeoutError::Timeout) => Err(RuntimeError::Deadline(self.budget)),
            Err(RecvTimeoutError::Disconnected) => Err(RuntimeError::Gone),
        }
    }
}

#[cfg(unix)]
use crate::process::UnixProcessTreeOwner as ProcessTreeOwner;
#[cfg(windows)]
use crate::process::WindowsProcessTreeOwner as ProcessTreeOwner;

struct OwnedTree(Option<ProcessTreeOwner>);

impl OwnedTree {
    fn is_owned(&self) -> bool {
        self.0.is_some()
    }

    fn root(&self) -> Option<crate::process::ProcessIdentity> {
        self.0.as_ref().map(ProcessTreeOwner::root)
    }

    fn unresolved(&mut self) -> usize {
        self.0.as_mut().map_or(0, ProcessTreeOwner::unresolved)
    }

    fn settled(&self) -> bool {
        self.0.as_ref().is_none_or(ProcessTreeOwner::settled)
    }

    fn root_is_gone(&self) -> bool {
        self.0.as_ref().is_none_or(ProcessTreeOwner::root_is_gone)
    }

    fn discover(&mut self) {
        if let Some(tree) = &mut self.0 {
            tree.discover();
        }
    }
}

struct PendingStop {
    deadline: Instant,
    replies: Vec<SyncSender<StopReport>>,
    force_at: Instant,
}

enum GroundOp {
    Resize {
        cols: u16,
        rows: u16,
        cell: CellSize,
        owner: Option<String>,
    },
    Appearance(SessionAppearance),
    Clear,
    Reset,
}

struct Session {
    terminal: Option<ghostty::DisplayTerminal>,
    rest: Rest,
    images: ImageRelay,
    unsent_replies: Vec<u8>,
    image_sources: Arc<ImageSources>,
    image_read: Option<ImageRead>,
    stuck_read: Option<Receiver<ReadImage>>,
    unfed: Vec<u8>,
    fed: usize,
    output_waits: bool,
    finishing: Option<Finishing>,
    appearance: Option<SessionAppearance>,
    pending_ground: Vec<GroundOp>,
    writer: Option<Sender<PtyInput>>,
    drawn: Option<Arc<drawn::Line>>,
    test_input_delay: Option<Duration>,
    master: Option<Box<dyn portable_pty::MasterPty + Send>>,
    child_pid: u32,
    process_tree: OwnedTree,
    far: Option<Arc<crate::far::Far>>,
    cols: u16,
    rows: u16,
    cell: CellSize,
    size_owner: Option<String>,
    title: Option<String>,
    title_owner: Option<crate::pane_facts::ProcessRef>,
    owner_reader: crate::pane_facts::OwnerReader,
    expired_for_foreground: Option<u32>,
    shown_foreground: crate::wrapped_command::ShownForeground,
    record_feed: crate::record_feed::RecordFeed,
    announcement_feed: AnnouncementFeed,
    progress: Option<&'static str>,
    resume_origin: Option<crate::program_resume::PaneOrigin>,
    resume_token: Option<crate::program_resume::PaneToken>,
    resume_unavailable: Option<String>,
    pty_wired: bool,
    reader_eof: bool,
    exit: Option<ExitOutcome>,
    exit_published: bool,
    sandbox_hold: Option<crate::sandbox::FolderHold>,
    descendants_unresolved: usize,
    generation: SessionGeneration,
    observer: RuntimeObserver,
    shared: Arc<Shared>,
    listing_slot: ListingSlot,
    listing_check_at: Option<Instant>,
    listing_wake: Weak<SyncSender<Message>>,
    reconcile_at: Option<Instant>,
    reconcile_backoff: Duration,
    drain_deadline: Option<Instant>,
    tail_release_at: Option<Instant>,
    final_drain_budget: Duration,
    tail_release_grace: Duration,
    stop: Option<PendingStop>,
    unattended: bool,
    waiter_failed: bool,
    unobserved_exit: bool,
    completed: bool,
}

type ReadImage = Result<Vec<u8>, String>;

struct ImageRead {
    image: Receiver<ReadImage>,
    give_up_at: Instant,
}

#[derive(Clone, Copy)]
struct Finishing {
    complete: bool,
    refuse_images_at: Instant,
}

struct SessionSenders {
    tx: SyncSender<Message>,
    listing_wake: Weak<SyncSender<Message>>,
}

fn run(
    spec: SpawnSpec,
    generation: SessionGeneration,
    senders: SessionSenders,
    rx: Receiver<Message>,
    shared: Arc<Shared>,
    observer: RuntimeObserver,
    startup_tx: SyncSender<Result<Option<ProcessIdentity>, String>>,
) {
    let SessionSenders { tx, listing_wake } = senders;
    let mut session = match start(spec, generation, tx, listing_wake, &shared, observer) {
        Ok(session) => session,
        Err(reason) => {
            let _ = startup_tx.send(Err(reason));
            return;
        }
    };
    if shared.stop_requested.load(Ordering::Acquire) {
        session.mark_unverified(LATE_LAUNCH_CANCELLED.to_string());
    }
    if startup_tx
        .send(Ok(session
            .process_tree
            .is_owned()
            .then(|| ProcessIdentity::capture(session.child_pid))))
        .is_err()
    {
        session.unattended = true;
        session.begin_stop(None, Instant::now() + STOP_BUDGET);
    }
    loop {
        let served = catch_unwind(AssertUnwindSafe(|| serve_loop(&mut session, &rx)));
        match served {
            Ok(()) => break,
            Err(_) => {
                session.mark_unverified(RUNTIME_PANIC_REASON.to_string());
                session.retire_engine();
            }
        }
    }
    let _ = catch_unwind(AssertUnwindSafe(|| session.retire_terminal()));
    shared.release_containment();
}

fn serve_loop(session: &mut Session, rx: &Receiver<Message>) {
    let mut disconnected = false;
    let mut output_pending = false;
    loop {
        let deadline = session.next_deadline();
        let received = if disconnected {
            match deadline {
                Some(deadline) => {
                    std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
                    Err(RecvTimeoutError::Timeout)
                }
                None => return,
            }
        } else if output_pending {
            match rx.try_recv() {
                Ok(message) => Ok(message),
                Err(TryRecvError::Empty) => Ok(Message::OutputReady),
                Err(TryRecvError::Disconnected) => Err(RecvTimeoutError::Disconnected),
            }
        } else {
            match deadline {
                Some(deadline) => {
                    rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                }
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            }
        };
        match received {
            Ok(Message::OutputReady) => output_pending = session.drain_inbox(),
            Ok(Message::ReplaceRemoteScreen(screen, reply)) => {
                let restored = session.replace_remote_screen(&screen);
                output_pending &= !restored;
                let _ = reply.send(restored);
            }
            Ok(Message::Eof) => session.reader_eof = true,
            Ok(Message::ChildExited(outcome)) => session.on_child_exited(outcome),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Ok(Message::RootExiting(ack)) => {
                session.on_root_exiting();
                let _ = ack.send(());
            }
            Ok(Message::Command(command)) => session.handle(command),
            Ok(Message::ProcessListing | Message::Sealed) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                disconnected = true;
                if session.finished() {
                    return;
                }
                if session.stop.is_none() {
                    session.unattended = true;
                    session.begin_stop(None, Instant::now() + STOP_BUDGET);
                }
            }
        }
        session.advance();
        output_pending |= std::mem::take(&mut session.output_waits);
        if session.finished() {
            return;
        }
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn release_freed_heap() {
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(windows)]
fn release_freed_heap() {
    use windows_sys::Win32::System::Memory::{HeapOptimizeResources, HeapSetInformation};
    use windows_sys::Win32::System::SystemServices::{
        HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION, HEAP_OPTIMIZE_RESOURCES_INFORMATION,
    };
    let request = HEAP_OPTIMIZE_RESOURCES_INFORMATION {
        Version: HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION,
        Flags: 0,
    };
    unsafe {
        HeapSetInformation(
            std::ptr::null_mut(),
            HeapOptimizeResources,
            std::ptr::from_ref(&request).cast(),
            std::mem::size_of::<HEAP_OPTIMIZE_RESOURCES_INFORMATION>(),
        );
    }
}

#[cfg(not(any(windows, all(target_os = "linux", target_env = "gnu"))))]
fn release_freed_heap() {}

fn stop_is_confirmed(report: &StopReport) -> bool {
    report.exit.is_some() && report.unverified.is_none() && report.descendants_unresolved == 0
}

type EnginePalette = [ghostty::Rgb; ghostty::PALETTE_LEN];

pub(crate) fn engine_appearance(
    appearance: &SessionAppearance,
) -> Result<(ghostty::TerminalAppearance, EnginePalette), RuntimeError> {
    let rgb = |[r, g, b]: [u8; 3]| ghostty::Rgb { r, g, b };
    let palette: EnginePalette = appearance
        .palette
        .iter()
        .copied()
        .map(rgb)
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|colors: Vec<ghostty::Rgb>| {
            RuntimeError::Engine(format!(
                "the appearance palette holds {} colors instead of {}",
                colors.len(),
                ghostty::PALETTE_LEN
            ))
        })?;
    let scheme = if appearance.dark {
        ghostty::ColorScheme::Dark
    } else {
        ghostty::ColorScheme::Light
    };
    Ok((
        ghostty::TerminalAppearance::new(
            rgb(appearance.foreground),
            rgb(appearance.background),
            rgb(appearance.cursor),
            scheme,
        ),
        palette,
    ))
}

fn apply_appearance(
    terminal: &mut ghostty::DisplayTerminal,
    appearance: &SessionAppearance,
) -> Result<(), RuntimeError> {
    let (colors, palette) = engine_appearance(appearance)?;
    terminal
        .set_palette(&palette)
        .and_then(|()| terminal.set_appearance(colors))
        .map_err(|e| RuntimeError::Engine(e.to_string()))
}

fn window_size(cols: u16, rows: u16, cell: CellSize) -> Result<ghostty::WindowSize, RuntimeError> {
    ghostty::WindowSize::new(
        usize::from(cols),
        usize::from(rows),
        u32::from(cell.width),
        u32::from(cell.height),
    )
    .map_err(|e| RuntimeError::Engine(e.to_string()))
}

fn new_terminal(spec: &SpawnSpec) -> Result<ghostty::DisplayTerminal, String> {
    let cell = spec.cell.unwrap_or(DEFAULT_CELL);
    let size = window_size(spec.cols, spec.rows, cell)
        .map_err(|e| format!("invalid terminal size: {e}"))?;
    let setup = EngineSetup::of(spec);
    if let Some(far) = &spec.far {
        return setup.remote_terminal(far.snapshot(), size, cell, spec.appearance.as_ref());
    }
    setup.prepare(setup.empty_terminal(size)?, spec.appearance.as_ref())
}

fn screen_modes(terminal: &ghostty::DisplayTerminal) -> ghostty::Result<ScreenModes> {
    Ok(ScreenModes {
        alternate_screen: terminal.shows_alternate_screen()?,
        modes: terminal.terminal_modes()?,
    })
}

struct Started {
    master: Box<dyn portable_pty::MasterPty + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    child_pid: u32,
    sandbox_hold: Option<crate::sandbox::FolderHold>,
}

fn start_far(spec: &SpawnSpec, far: &Arc<crate::far::Far>, observer: &RuntimeObserver) -> Started {
    observer(RuntimeNotice::ChildStarting(
        paneflow_peer::StartBound::now(),
    ));
    let started = Started {
        master: Box::new(crate::far::FarPty(Arc::clone(far))),
        child: Box::new(crate::far::FarChild(Arc::clone(far))),
        child_pid: 0,
        sandbox_hold: None,
    };
    if let Err(error) = started.master.resize(pty_size(
        spec.cols,
        spec.rows,
        spec.cell.unwrap_or(DEFAULT_CELL),
    )) {
        log::warn!("paneflow-host: a remote terminal keeps its first size: {error}");
    }
    if let Some(appearance) = &spec.appearance {
        far.paint(appearance.clone());
    }
    started
}

fn start_child(
    spec: &SpawnSpec,
    generation: SessionGeneration,
    shared: &Arc<Shared>,
    observer: &RuntimeObserver,
) -> Result<Started, String> {
    let cell = spec.cell.unwrap_or(DEFAULT_CELL);
    hold_at_test_gate(&spec.env, "PANEFLOW_TEST_CONSOLE_GATE");
    let pair = crate::pty::open(pty_size(spec.cols, spec.rows, cell))
        .map_err(|e| format!("failed to open a native PTY: {e}"))?;
    let mut hold = None;
    let (program, args, sandbox_env, cwd) = match &spec.sandbox {
        Some(plan) => {
            let wrapped = plan.wrap(&spec.shell, &spec.args)?;
            log::debug!(
                "paneflow-host: session {} runs sandboxed under {}",
                plan.session,
                plan.describe()
            );
            hold = Some(plan.hold_folder(&wrapped)?);
            observer(RuntimeNotice::SandboxFolderOpened(wrapped.folder.clone()));
            let cwd = if cfg!(unix) {
                wrapped.folder
            } else {
                spec.cwd.clone()
            };
            (wrapped.program, wrapped.args, wrapped.env, cwd)
        }
        None => (
            spec.shell.clone(),
            spec.args.clone(),
            Vec::new(),
            spec.cwd.clone(),
        ),
    };
    let mut command = CommandBuilder::new(&program);
    command.args(&args);
    command.cwd(&cwd);
    for key in crate::env::inherited_env_keys_to_strip() {
        command.env_remove(&key);
    }
    for key in &spec.unset_env {
        command.env_remove(key);
    }
    for (key, value) in spec
        .env
        .iter()
        .chain(sandbox_env.iter().map(|(key, value)| (key, value)))
    {
        command.env(key, value);
    }
    if let Some(token) = &spec.program_resume {
        command.env(crate::program_resume::TOKEN_ENV, token.expose());
    }
    if let Some(wslenv) = command
        .get_env(WSLENV)
        .and_then(|value| value.to_str())
        .map(str::to_owned)
    {
        let kept = crate::program_resume::without_token_entries(&wslenv);
        if kept.is_empty() {
            command.env_remove(WSLENV);
        } else if kept != wslenv {
            command.env(WSLENV, kept);
        }
    }
    if let Some(delay) = test_delay(&spec.env, "PANEFLOW_TEST_SPAWN_DELAY_MS") {
        std::thread::sleep(delay);
    }
    hold_at_test_gate(&spec.env, "PANEFLOW_TEST_SPAWN_GATE");
    observer(RuntimeNotice::ChildStarting(start_bound(&spec.env)));
    hold_at_test_gate(&spec.env, "PANEFLOW_TEST_CHILD_START_GATE");
    let crate::peer::PaneStart {
        child,
        pid: child_pid,
        containment,
    } = crate::peer::start_contained(
        &pair,
        command,
        spec.session.as_ref(),
        generation,
        spec.sandbox.is_some(),
    )
    .map_err(|e| format!("failed to spawn {program} in the PTY: {e}"))?;
    shared.contain(containment);
    #[cfg(unix)]
    shared.watch_foreground_of(pair.master.as_ref());
    if let (Some(session), Some(started_at)) =
        (&spec.session, paneflow_peer::process_start_time(child_pid))
    {
        observer(RuntimeNotice::ChildStarted(paneflow_peer::PaneLeader {
            session: session.to_string(),
            workspace: None,
            pid: child_pid,
            started_at,
            process_session: shared.process_session(),
            #[cfg(windows)]
            job: shared.pane_job(),
        }));
    }
    drop(pair.slave);
    Ok(Started {
        master: pair.master,
        child,
        child_pid,
        sandbox_hold: hold,
    })
}

fn start(
    spec: SpawnSpec,
    generation: SessionGeneration,
    tx: SyncSender<Message>,
    listing_wake: Weak<SyncSender<Message>>,
    shared: &Arc<Shared>,
    observer: RuntimeObserver,
) -> Result<Session, String> {
    if let Some(program) = spec.drawn.clone() {
        return start_drawn(
            &spec,
            program,
            generation,
            tx,
            listing_wake,
            shared,
            observer,
        );
    }
    let terminal = new_terminal(&spec)?;

    let Started {
        master,
        child,
        child_pid,
        sandbox_hold,
    } = match &spec.far {
        Some(far) => start_far(&spec, far, &observer),
        None => start_child(&spec, generation, shared, &observer)?,
    };
    let resume_origin = resume_origin(&spec, child_pid, shared);
    let resume_unavailable = (spec.program_resume.is_some() && resume_origin.is_none())
        .then(|| crate::program_resume::unreadable_start_time_notice(child_pid));
    let mut session = Session {
        image_sources: Arc::new(match &spec.far {
            Some(_) => ImageSources::only_in(Vec::new()),
            None => ImageSources::of(spec.sandbox.as_ref()),
        }),
        far: spec.far.clone(),
        master: Some(master),
        child_pid,
        process_tree: OwnedTree(
            spec.far
                .is_none()
                .then(|| ProcessTreeOwner::new(ProcessIdentity::capture(child_pid))),
        ),
        resume_origin,
        resume_token: spec.program_resume.clone(),
        resume_unavailable,
        sandbox_hold,
        ..Session::around(&spec, terminal, generation, listing_wake, shared, observer)
    };
    session.request_listing(Instant::now());
    #[cfg(test)]
    let fail_wait = spec.env.contains_key("PANEFLOW_TEST_WAIT_FAILURE");
    #[cfg(not(test))]
    let fail_wait = false;
    let waited = spawn_child_waiter(
        child,
        child_pid,
        tx.clone(),
        fail_wait,
        spec.timings.root_exit_discovery_deadline,
    );
    if let Err(reason) = waited {
        session.waiter_failed = true;
        session.mark_unverified(reason);
    }
    let wired = catch_unwind(AssertUnwindSafe(|| {
        #[cfg(test)]
        if spec.env.contains_key("PANEFLOW_TEST_WIRING_PANIC") {
            panic!("injected PTY wiring panic");
        }
        #[cfg(test)]
        if spec.env.contains_key("PANEFLOW_TEST_WIRING_FAILURE") {
            return Err("injected PTY thread creation failure".into());
        }
        session
            .master
            .as_ref()
            .ok_or_else(|| "the PTY master is missing".to_string())
            .and_then(|master| wire_pty(master.as_ref(), tx, Arc::clone(shared), spec.far.as_ref()))
    }))
    .unwrap_or_else(|_| Err("PTY wiring panicked after child creation".into()));
    if session.far.is_none() && ProcessIdentity::capture(child_pid).started_at.is_none() {
        session.mark_unverified("the spawned child identity could not be captured".into());
    }
    match wired {
        Ok(writer) => {
            session.writer = Some(writer);
            session.pty_wired = true;
        }
        Err(reason) => session.mark_unverified(reason),
    }
    Ok(session)
}

impl Session {
    fn around(
        spec: &SpawnSpec,
        terminal: ghostty::DisplayTerminal,
        generation: SessionGeneration,
        listing_wake: Weak<SyncSender<Message>>,
        shared: &Arc<Shared>,
        observer: RuntimeObserver,
    ) -> Self {
        Self {
            terminal: Some(terminal),
            rest: Rest::of(spec),
            images: ImageRelay::default(),
            unsent_replies: Vec::new(),
            image_sources: Arc::new(ImageSources::of(spec.sandbox.as_ref())),
            image_read: None,
            stuck_read: None,
            unfed: Vec::new(),
            fed: 0,
            output_waits: false,
            finishing: None,
            appearance: spec.appearance.clone(),
            pending_ground: Vec::new(),
            writer: None,
            drawn: None,
            test_input_delay: test_delay(&spec.env, "PANEFLOW_TEST_INPUT_DELAY_MS"),
            far: None,
            master: None,
            child_pid: 0,
            process_tree: OwnedTree(None),
            cols: spec.cols,
            rows: spec.rows,
            cell: spec.cell.unwrap_or(DEFAULT_CELL),
            size_owner: None,
            title: None,
            title_owner: None,
            owner_reader: crate::pane_facts::OwnerReader::default(),
            expired_for_foreground: None,
            shown_foreground: Default::default(),
            record_feed: crate::record_feed::RecordFeed::new(Instant::now()),
            announcement_feed: AnnouncementFeed::default(),
            progress: None,
            resume_origin: None,
            resume_token: None,
            resume_unavailable: None,
            pty_wired: false,
            reader_eof: false,
            exit: None,
            exit_published: false,
            sandbox_hold: None,
            descendants_unresolved: 0,
            generation,
            observer,
            shared: Arc::clone(shared),
            listing_slot: ListingSlot::default(),
            listing_check_at: None,
            listing_wake,
            reconcile_at: None,
            reconcile_backoff: DESCENDANT_RECONCILE_MIN,
            drain_deadline: None,
            tail_release_at: None,
            final_drain_budget: spec.timings.final_drain_budget,
            tail_release_grace: spec.timings.tail_release_grace,
            stop: None,
            unattended: false,
            waiter_failed: false,
            unobserved_exit: false,
            completed: false,
        }
    }
}

fn start_drawn(
    spec: &SpawnSpec,
    program: DrawnProgram,
    generation: SessionGeneration,
    tx: SyncSender<Message>,
    listing_wake: Weak<SyncSender<Message>>,
    shared: &Arc<Shared>,
    observer: RuntimeObserver,
) -> Result<Session, String> {
    let terminal = new_terminal(spec)?;
    let cell = spec.cell.unwrap_or(DEFAULT_CELL);
    let (output, told) = (Arc::clone(shared), tx.clone());
    let line = drawn::start(
        program,
        ScreenSize {
            cols: spec.cols,
            rows: spec.rows,
            cell,
        },
        spec.appearance.clone(),
        drawn::Patience::default(),
        move |bytes| output.inbox.push(bytes, &told),
        move || {
            let _ = tx.send(Message::Eof);
            let _ = tx.send(Message::ChildExited(Ok(ExitOutcome {
                code: 0,
                signal: None,
            })));
        },
    )?;
    Ok(Session {
        drawn: Some(line),
        pty_wired: true,
        ..Session::around(spec, terminal, generation, listing_wake, shared, observer)
    })
}

fn resume_origin(
    spec: &SpawnSpec,
    child_pid: u32,
    shared: &Shared,
) -> Option<crate::program_resume::PaneOrigin> {
    spec.program_resume.as_ref()?;
    let started_at = paneflow_peer::process_start_time(child_pid)?;
    Some(crate::program_resume::PaneOrigin {
        leader: paneflow_program_resume::ProcessStamp {
            pid: child_pid,
            started_at,
        },
        process_session: shared.process_session(),
        spawn_cwd: spec.cwd.display().to_string(),
        sandbox: spec
            .sandbox
            .as_ref()
            .map(crate::program_resume::sandbox_stamp),
        helper_dir: spec.env.get(crate::program_resume::HELPER_DIR_ENV).cloned(),
        #[cfg(windows)]
        job: shared.pane_job(),
    })
}

fn spawn_child_waiter(
    mut child: Box<dyn portable_pty::Child + Send + Sync>,
    child_pid: u32,
    tx: SyncSender<Message>,
    fail_wait: bool,
    root_exit_discovery_deadline: Duration,
) -> Result<(), String> {
    std::thread::Builder::new()
        .name("paneflow-host-child-waiter".into())
        .spawn(move || {
            if fail_wait {
                let _ = tx.send(Message::ChildExited(Err(
                    "injected child wait failure".to_string()
                )));
                let _ = child.wait();
                return;
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if child_pid != 0 && crate::process::await_exit_unreaped(child_pid) {
                let (ack_tx, ack_rx) = sync_channel::<()>(1);
                if tx.send(Message::RootExiting(ack_tx)).is_ok() {
                    let _ = ack_rx.recv_timeout(root_exit_discovery_deadline);
                }
            }
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            let _ = (child_pid, root_exit_discovery_deadline);
            let outcome = child
                .wait()
                .map(|status| exit_outcome(&status))
                .map_err(|error| format!("child wait failed: {error}"));
            let _ = tx.send(Message::ChildExited(outcome));
        })
        .map(|_| ())
        .map_err(|e| format!("failed to start the child waiter: {e}"))
}

fn wire_pty(
    master: &(dyn portable_pty::MasterPty + Send),
    tx: SyncSender<Message>,
    shared: Arc<Shared>,
    far: Option<&Arc<crate::far::Far>>,
) -> Result<Sender<PtyInput>, String> {
    let reader = if let Some(far) = far {
        let runtime = tx.clone();
        crate::far::FarPty(Arc::clone(far)).reader(Some(Box::new(move |screen| {
            let (reply, restored) = sync_channel(1);
            runtime
                .send(Message::ReplaceRemoteScreen(screen, reply))
                .is_ok()
                && restored.recv().unwrap_or(false)
        })))
    } else {
        master.try_clone_reader()
    }
    .map_err(|e| format!("failed to clone the PTY reader: {e}"))?;
    let mut written_to = match far {
        Some(far) => WrittenTo::Far(Arc::clone(far)),
        None => WrittenTo::program_of(master)?,
    };
    let reader_shared = Arc::clone(&shared);
    let accounting = shared;
    std::thread::Builder::new()
        .name("paneflow-host-pty-reader".into())
        .spawn(move || read_pty(reader, tx, reader_shared))
        .map_err(|e| format!("failed to start the PTY reader: {e}"))?;
    let (input_tx, input_rx) = channel::<PtyInput>();
    std::thread::Builder::new()
        .name("paneflow-host-pty-writer".into())
        .spawn(move || write_pty_queue(&mut written_to, &input_rx, &accounting))
        .map_err(|e| format!("failed to start the PTY writer: {e}"))?;
    Ok(input_tx)
}

fn read_pty(mut reader: Box<dyn Read + Send>, tx: SyncSender<Message>, shared: Arc<Shared>) {
    let mut buffer = vec![0u8; READ_CHUNK_BYTES];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                if !shared.inbox.push(buffer[..read].to_vec(), &tx) {
                    return;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::yield_now();
            }
            Err(_) => break,
        }
    }
    let _ = tx.send(Message::Eof);
}

struct PtyInput {
    bytes: Vec<u8>,
    by_the_user: bool,
    far_program: Option<u64>,
    report: Report,
    at: Instant,
}

struct InputQueue<'a> {
    rx: &'a Receiver<PtyInput>,
    came_early: VecDeque<PtyInput>,
    #[cfg(any(target_os = "macos", test))]
    shared: &'a Shared,
}

impl InputQueue<'_> {
    fn next(&mut self) -> Option<PtyInput> {
        self.came_early.pop_front().or_else(|| self.rx.recv().ok())
    }

    fn try_next(&mut self) -> Option<PtyInput> {
        self.came_early
            .pop_front()
            .or_else(|| self.rx.try_recv().ok())
    }

    #[cfg(any(target_os = "macos", test))]
    fn forget_what_came_early(&mut self) {
        for input in self.came_early.drain(..) {
            self.shared.input_left_the_queue(input.bytes.len());
        }
    }
}

#[cfg(any(target_os = "macos", test))]
impl crate::paced_input::Arrivals for InputQueue<'_> {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn next_within(&mut self, pause: Duration) -> crate::paced_input::Arrival {
        use crate::paced_input::Arrival;
        match self.rx.recv_timeout(pause) {
            Ok(input) => {
                let arrival = Arrival::Input {
                    only_byte: match input.bytes[..] {
                        [byte] => Some(byte),
                        _ => None,
                    },
                };
                self.came_early.push_back(input);
                arrival
            }
            Err(RecvTimeoutError::Timeout) => Arrival::Nothing,
            Err(RecvTimeoutError::Disconnected) => Arrival::Closed,
        }
    }

    fn take_last(&mut self) {
        if let Some(input) = self.came_early.pop_back() {
            self.shared.input_left_the_queue(input.bytes.len());
        }
    }
}

enum WrittenTo {
    Pty(Box<dyn Write + Send>),
    #[cfg(any(target_os = "macos", test))]
    Paced(crate::paced_input::PacedInput<Box<dyn crate::paced_input::Terminal + Send>>),
    Far(Arc<crate::far::Far>),
}

impl WrittenTo {
    fn program_of(master: &(dyn portable_pty::MasterPty + Send)) -> Result<Self, String> {
        let writer = master
            .take_writer()
            .map_err(|e| format!("failed to take the PTY writer: {e}"))?;
        #[cfg(target_os = "macos")]
        if let Some(descriptor) = master.as_raw_fd() {
            let descriptor = unsafe { std::os::fd::BorrowedFd::borrow_raw(descriptor) };
            let terminal = crate::paced_input::OpenTerminal::new(descriptor, writer)
                .map_err(|e| format!("failed to share the PTY with its writer: {e}"))?;
            let paced = crate::paced_input::PacedInput::new(Box::new(terminal) as Box<_>);
            return Ok(Self::Paced(paced));
        }
        Ok(Self::Pty(writer))
    }

    #[cfg_attr(not(any(target_os = "macos", test)), allow(unused_variables))]
    fn write(&mut self, input: PtyInput, later: &mut InputQueue<'_>) -> std::io::Result<()> {
        match self {
            #[cfg(any(target_os = "macos", test))]
            Self::Paced(paced) => {
                let sent = paced.write(&crate::pty::program_input(&input.bytes), later)?;
                if sent == crate::paced_input::Sent::CutShortByASignal {
                    later.forget_what_came_early();
                }
                Ok(())
            }
            Self::Pty(writer) => writer
                .write_all(&crate::pty::program_input(&input.bytes))
                .and_then(|()| writer.flush()),
            Self::Far(far) => far.type_in(crate::far::Typed {
                program: input.far_program.unwrap_or_else(|| far.program()),
                at: input.at,
                by_the_user: input.by_the_user,
                bytes: input.bytes,
                reports: vec![input.report],
            }),
        }
    }
}

fn write_pty_queue(to: &mut WrittenTo, rx: &Receiver<PtyInput>, shared: &Shared) {
    let mut queue = InputQueue {
        rx,
        came_early: VecDeque::new(),
        #[cfg(any(target_os = "macos", test))]
        shared,
    };
    while let Some(input) = queue.next() {
        let count = input.bytes.len();
        #[cfg(any(test, feature = "test-support"))]
        shared.input_gate.pass();
        let written = to.write(input, &mut queue);
        shared.input_left_the_queue(count);
        if let Err(error) = written {
            log::debug!("paneflow-host: PTY write failed, closing the input queue: {error}");
            break;
        }
    }
    while let Some(input) = queue.try_next() {
        shared.input_left_the_queue(input.bytes.len());
    }
}

fn earliest(deadlines: impl IntoIterator<Item = Option<Instant>>) -> Option<Instant> {
    deadlines.into_iter().flatten().min()
}

impl Session {
    fn next_deadline(&self) -> Option<Instant> {
        let stop = self.stop.as_ref().map(|stop| {
            let poll = (self.exit.is_none() || self.descendants_unresolved > 0)
                .then(|| Instant::now() + DESCENDANT_RECONCILE_MIN);
            earliest([Some(stop.deadline), Some(stop.force_at), poll]).unwrap_or(stop.deadline)
        });
        let output = match (&self.finishing, &self.image_read) {
            (Some(_), None) => Some(Instant::now()),
            (Some(_), Some(_)) => Some(Instant::now() + IMAGE_READ_POLL),
            (None, Some(read)) => Some(read.give_up_at),
            (None, None) => None,
        };
        earliest([
            output,
            self.rest.due_at(),
            self.record_feed.due_at(),
            self.announcement_feed.due_at(),
            self.listing_check_at,
            self.reconcile_at,
            self.drain_deadline,
            self.tail_release_at,
            stop,
        ])
    }

    fn finished(&self) -> bool {
        self.completed
            && self.tail_release_at.is_none()
            && self.stop.is_none()
            && self.exit.is_some()
            && self.descendants_unresolved == 0
            && self.shared.unverified().is_none()
    }

    fn drain_inbox(&mut self) -> bool {
        if !self.take_read_image() {
            return false;
        }
        let mut more = true;
        if self.unfed.is_empty() {
            let (chunks, left) = self.shared.inbox.take_slice(DRAIN_SLICE_BYTES);
            self.unfed = Vec::from(chunks).concat();
            more = left;
        }
        let output = std::mem::take(&mut self.unfed);
        let slice = self.images.safe_slice().min(DRAIN_SLICE_BYTES);
        let end = output.len().min(self.fed.saturating_add(slice));
        self.fed += self.feed_some(&output[self.fed..end]);
        if self.fed < output.len() {
            self.unfed = output;
            more = true;
        } else {
            self.fed = 0;
        }
        more && self.image_read.is_none()
    }

    fn take_read_image(&mut self) -> bool {
        let Some(read) = self.image_read.as_ref() else {
            return true;
        };
        let image = match read.image.try_recv() {
            Ok(image) => image,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Err("the reader stopped".into()),
        };
        self.image_read = None;
        self.show_read_image(image);
        true
    }

    fn give_up_reading(&mut self) {
        if let Some(read) = self.image_read.take() {
            self.stuck_read = Some(read.image);
            self.show_read_image(Err("the file takes too long to read".into()));
        }
    }

    fn show_read_image(&mut self, image: ReadImage) {
        let relayed = self.images.image_was_read(image, self.terminal.as_ref());
        self.feed_relayed(&relayed);
    }

    fn feed_relayed(&mut self, relayed: &[u8]) {
        if relayed.is_empty() {
            return;
        }
        self.note_change();
        self.shared.stream.append(relayed);
        if let Some(terminal) = self.terminal.as_mut()
            && let Err(error) = terminal.feed(relayed)
        {
            log::warn!("paneflow-host: terminal feed failed: {error}");
        }
    }

    fn read_wanted_image(&mut self) {
        let Some(wanted) = self.images.take_wanted_image() else {
            return;
        };
        let is_stuck = self
            .stuck_read
            .as_ref()
            .is_some_and(|image| matches!(image.try_recv(), Err(TryRecvError::Empty)));
        if is_stuck {
            self.show_read_image(Err("an earlier file is still being read".into()));
            return;
        }
        self.stuck_read = None;
        let (tx, image) = sync_channel(1);
        let sources = Arc::clone(&self.image_sources);
        let wake = self.listing_wake.clone();
        let started = std::thread::Builder::new()
            .name("paneflow-host-image".into())
            .spawn(move || {
                let _ = tx.send(wanted.read(&sources));
                if let Some(session) = wake.upgrade() {
                    let _ = session.send(Message::OutputReady);
                }
            });
        match started {
            Ok(_) => {
                self.image_read = Some(ImageRead {
                    image,
                    give_up_at: Instant::now() + IMAGE_READ_PATIENCE,
                });
            }
            Err(error) => self.show_read_image(Err(error.to_string())),
        }
    }

    fn feed_some(&mut self, chunk: &[u8]) -> usize {
        if !chunk.is_empty() {
            self.wake();
        }
        self.shared
            .output_changed_at_ms
            .store(crate::manifest::now_ms(), Ordering::Release);
        if self.listing_check_at.is_none() && self.exit.is_none() {
            self.request_listing(Instant::now() + LISTING_INTERVAL);
        }
        let mut rest = chunk;
        while !rest.is_empty() {
            let until_ground = !self.pending_ground.is_empty();
            let Some(terminal) = self.terminal.as_mut() else {
                self.shared.stream.append(&self.images.take_held());
                self.shared.stream.append(rest);
                return chunk.len();
            };
            if self.images.waits_for_an_image() {
                break;
            }
            if self.images.is_inside_a_command() {
                let (consumed, relayed) = self.images.relay(rest, self.terminal.as_ref());
                rest = &rest[consumed..];
                self.feed_relayed(&relayed);
                self.read_wanted_image();
                continue;
            }
            let ends_an_image_command = self.images.awaits_an_outcome();
            let next = if ends_an_image_command {
                &rest[..1]
            } else {
                rest
            };
            let stop = match terminal.feed_to_application_command(next, until_ground) {
                Ok(stop) => stop,
                Err(error) => {
                    log::warn!("paneflow-host: terminal feed failed: {error}");
                    self.shared.stream.append(rest);
                    rest = &[];
                    break;
                }
            };
            if stop.consumed > 0 {
                self.shared.stream.append(&rest[..stop.consumed]);
                rest = &rest[stop.consumed..];
            }
            if ends_an_image_command {
                self.settle_image_command(next[0]);
            }
            match stop.reached {
                Some(ghostty::Reached::ApplicationCommand) => {
                    self.start_application_command();
                    if self.images.has_worked_hard() {
                        break;
                    }
                }
                Some(ghostty::Reached::Ground) => {
                    self.drain_engine_events();
                    self.apply_pending_ground();
                }
                None => {}
            }
        }
        self.drain_engine_events();
        chunk.len() - rest.len()
    }

    fn settle_image_command(&mut self, end: u8) {
        self.take_engine_events();
        if let Some(terminal) = self.terminal.as_mut() {
            let correction = self.images.command_ended(terminal, end);
            self.feed_relayed(&correction);
        }
    }

    fn start_application_command(&mut self) {
        self.take_engine_events();
        let Some(terminal) = self.terminal.as_mut() else {
            return;
        };
        let alternate = terminal.shows_alternate_screen().unwrap_or_default();
        self.images.command_started(alternate);
        let commands = self.images.count_again_when_due(terminal);
        self.feed_relayed(&commands);
    }

    fn feed_held_output(&mut self) {
        let held = self.images.take_held();
        if held.is_empty() {
            return;
        }
        self.note_change();
        self.shared.stream.append(&held);
        if let Some(terminal) = self.terminal.as_mut()
            && let Err(error) = terminal.feed(&held)
        {
            log::warn!("paneflow-host: terminal feed failed: {error}");
        }
        self.drain_engine_events();
    }

    fn ground_op(&mut self, op: GroundOp) -> Result<(), RuntimeError> {
        let terminal = self.terminal.as_ref().ok_or(RuntimeError::NotLive)?;
        let at_ground = terminal
            .at_ground()
            .map_err(|e| RuntimeError::Engine(e.to_string()))?;
        if matches!(op, GroundOp::Reset) {
            self.apply_pending_ground();
            return self.apply_ground(op);
        }
        if at_ground && self.pending_ground.is_empty() {
            return self.apply_ground(op);
        }
        if matches!(op, GroundOp::Resize { .. }) {
            self.pending_ground
                .retain(|pending| !matches!(pending, GroundOp::Resize { .. }));
        }
        self.pending_ground.push(op);
        Ok(())
    }

    fn apply_pending_ground(&mut self) {
        for op in std::mem::take(&mut self.pending_ground) {
            if let Err(error) = self.apply_ground(op) {
                log::warn!("paneflow-host: a deferred terminal change failed: {error}");
            }
        }
    }

    #[cfg(unix)]
    fn its_shell_has_the_terminal(&self) -> bool {
        self.drawn.is_none()
            && self
                .process_tree
                .root()
                .and_then(|shell| i32::try_from(shell.pid).ok())
                .is_some_and(|shell| self.foreground_process_group() == Some(shell))
    }

    #[cfg(not(unix))]
    fn its_shell_has_the_terminal(&self) -> bool {
        false
    }

    fn apply_ground(&mut self, op: GroundOp) -> Result<(), RuntimeError> {
        let edits_at_its_prompt =
            matches!(op, GroundOp::Clear) && self.its_shell_has_the_terminal();
        let terminal = self.terminal.as_mut().ok_or(RuntimeError::NotLive)?;
        let message = match op {
            GroundOp::Resize {
                cols,
                rows,
                cell,
                owner,
            } => {
                terminal
                    .resize(window_size(cols, rows, cell)?)
                    .map_err(|e| RuntimeError::Engine(e.to_string()))?;
                self.cols = cols;
                self.rows = rows;
                self.cell = cell;
                if let Some(line) = &self.drawn {
                    line.resize(ScreenSize { cols, rows, cell });
                }
                self.size_owner = owner;
                crate::data_stream::resize_message(cols, rows, cell, self.size_owner.as_deref())
            }
            GroundOp::Appearance(appearance) => {
                apply_appearance(terminal, &appearance)?;
                if let Some(far) = &self.far {
                    far.paint(appearance.clone());
                }
                let message = crate::data_stream::theme_message(&appearance);
                if let Some(line) = &self.drawn {
                    line.recolor(appearance.clone());
                }
                self.appearance = Some(appearance);
                message
            }
            GroundOp::Clear => {
                let rows_above_cursor = if edits_at_its_prompt {
                    terminal
                        .prompt_rows_above_cursor()
                        .map_err(|e| RuntimeError::Engine(e.to_string()))?
                } else {
                    0
                };
                let cleared = terminal
                    .clear_history_keeping(rows_above_cursor)
                    .map_err(|e| RuntimeError::Engine(e.to_string()))?;
                if let Some(far) = &self.far {
                    far.clear();
                }
                self.follow_history_clear(cleared);
                serde_json::json!({"type": "clear", "rows_above_cursor": rows_above_cursor})
            }
            GroundOp::Reset => {
                terminal.reset();
                if let Some(far) = &self.far {
                    far.reset();
                }
                self.images.terminal_was_reset();
                self.shared.resets.fetch_add(1, Ordering::AcqRel);
                if let Some(line) = &self.drawn {
                    line.ask_redraw();
                }
                serde_json::json!({"type": "reset"})
            }
        };
        self.drain_engine_events();
        self.shared.stream.append_inband(&message);
        Ok(())
    }

    fn follow_history_clear(&mut self, cleared: ghostty::HistoryClear) {
        if let Some(line) = &self.drawn {
            line.ask_redraw();
            return;
        }
        if cleared != ghostty::HistoryClear::CursorRowKept {
            return;
        }
        if let Some(master) = self.master.as_deref()
            && let Err(error) = crate::pty::keep_only_the_cursor_row(master)
        {
            log::debug!("paneflow-host: ConPTY kept the lines of a cleared terminal: {error}");
        }
    }

    fn drain_engine_events(&mut self) {
        if self.terminal.is_none() {
            return;
        }
        self.take_engine_events();
        self.send_replies();
        let owner = self.stamp_record_owners();
        self.publish_record_changes(owner.as_ref());
        self.announce(Instant::now());
        if self.exit.is_some() {
            self.release_in_progress();
        }
    }

    fn send_replies(&mut self) {
        let replies = std::mem::take(&mut self.unsent_replies);
        if replies.is_empty() {
            return;
        }
        if let Some(line) = &self.drawn {
            line.reply(replies);
        } else if let Err(error) = queue_for_pty(
            &mut self.writer,
            &self.shared,
            self.far.as_deref(),
            replies,
            Report::default(),
            false,
        ) {
            log::debug!("paneflow-host: terminal reply to the PTY failed: {error}");
        }
    }

    fn take_engine_events(&mut self) {
        let Some(terminal) = self.terminal.as_mut() else {
            return;
        };
        for event in terminal.drain_events() {
            match event {
                ghostty::BackendEvent::WritePty(_) if self.far.is_some() => {}
                ghostty::BackendEvent::WorkingDirectory(_) if self.far.is_some() => {}
                ghostty::BackendEvent::WritePty(bytes) => {
                    let reply = self.images.reply(bytes);
                    self.unsent_replies.extend_from_slice(&reply);
                }
                ghostty::BackendEvent::Title(title) => {
                    let mut title = crate::program_status::without_format_characters(&title);
                    self.redact(&mut title);
                    let owner = self.arrival_owner();
                    self.shared.title_sequence.fetch_add(1, Ordering::AcqRel);
                    self.title = Some(title.clone());
                    self.title_owner.clone_from(&owner);
                    (self.observer)(RuntimeNotice::Title(title, owner));
                }
                ghostty::BackendEvent::WorkingDirectory(cwd) => {
                    let owner = self.arrival_owner();
                    (self.observer)(RuntimeNotice::WorkingDirectory(cwd, owner));
                }
                ghostty::BackendEvent::Bell => {
                    note_bell(&self.shared.bell_at_ms, crate::manifest::now_ms());
                }
                ghostty::BackendEvent::Progress(report) => {
                    self.progress = progress_wire(report.state);
                    self.announcement_feed.progress(
                        announced_state(report.state),
                        report.percent,
                        Instant::now(),
                    );
                }
                ghostty::BackendEvent::SemanticPrompt { kind, .. } => {
                    if kind == ghostty::SemanticPromptKind::PromptStart {
                        crate::viewport_scan::note_prompt_start();
                    }
                }
                ghostty::BackendEvent::Reset => {
                    self.images.program_reset_the_terminal();
                    self.progress = None;
                    self.announcement_feed
                        .progress(ProgressState::Remove, None, Instant::now());
                    self.shared.title_sequence.fetch_add(1, Ordering::AcqRel);
                    self.title = None;
                    self.title_owner = None;
                    (self.observer)(RuntimeNotice::Title(String::new(), None));
                }
                ghostty::BackendEvent::ClipboardStore(mut text) => {
                    self.redact(&mut text);
                    self.announcement_feed.copy(&text, Instant::now());
                }
                ghostty::BackendEvent::DesktopNotification {
                    mut title,
                    mut body,
                } => {
                    self.redact(&mut title);
                    self.redact(&mut body);
                    self.announcement_feed.notify(&title, &body, Instant::now());
                }
                ghostty::BackendEvent::UnknownSequence {
                    kind: ghostty::UnknownSequenceKind::Osc(_),
                    raw,
                    truncated,
                    ..
                } if crate::program_resume::is_report_content(&raw) => {
                    if let Some(origin) = &self.resume_origin {
                        (self.observer)(RuntimeNotice::ProgramResume(
                            crate::program_resume::ReportSequence {
                                content: raw,
                                truncated,
                                origin: origin.clone(),
                            },
                        ));
                    } else if let Some(notice) = self.resume_unavailable.take() {
                        log::warn!("{notice}");
                    }
                }
                ghostty::BackendEvent::UnknownSequence { kind, raw, .. } => {
                    log::debug!(
                        "paneflow-host: unknown terminal sequence ignored: {kind:?}, {} bytes",
                        raw.len()
                    );
                }
                ghostty::BackendEvent::CallbackPanicked
                | ghostty::BackendEvent::InputDropped { .. }
                | ghostty::BackendEvent::EffectsOverflow { .. } => {
                    log::debug!("paneflow-host: terminal engine event ignored: {event:?}");
                }
            }
        }
    }

    fn redact(&self, text: &mut String) {
        if let Some(token) = &self.resume_token
            && text.contains(token.expose())
        {
            *text = text.replace(token.expose(), "[redacted]");
        }
    }

    fn announce(&mut self, now: Instant) {
        let released = if self.exit.is_some() {
            self.announcement_feed.finish(now)
        } else {
            self.announcement_feed.release(now)
        };
        if !released.is_empty() {
            (self.observer)(RuntimeNotice::Announced(released));
        }
    }

    fn publish_record_changes(&mut self, owner: Option<&crate::pane_facts::ProcessRef>) {
        let Some(changes) = self.change_records(ProgramStatusRecords::take_changes) else {
            return;
        };
        let now = Instant::now();
        let mut released = Vec::new();
        for change in changes {
            let news = crate::pane_facts::news_of(change, owner);
            released.extend(self.record_feed.note(news, now));
        }
        if self.exit.is_some() {
            released.extend(self.record_feed.release_all());
        }
        self.announce_records(released);
    }

    fn announce_records(&self, released: Vec<RecordNews>) {
        if !released.is_empty() {
            (self.observer)(RuntimeNotice::ProgramRecords(released));
        }
    }

    fn arrival_owner(&mut self) -> Option<crate::pane_facts::ProcessRef> {
        self.read_foreground(crate::pane_facts::OwnerCause::Arrival)
            .map(|job| job.command().clone())
    }

    fn read_foreground(&mut self, cause: crate::pane_facts::OwnerCause) -> Option<Foreground> {
        if self.exit.is_some() {
            return None;
        }
        let root = self.process_tree.root()?;
        let key = self.foreground_key();
        self.owner_reader.read(root, key, cause)
    }

    #[cfg(unix)]
    fn foreground_key(&self) -> crate::pane_facts::ForegroundKey {
        self.foreground_process_group().map_or(
            crate::pane_facts::ForegroundKey::Unknown,
            crate::pane_facts::ForegroundKey::ProcessGroup,
        )
    }

    #[cfg(windows)]
    fn foreground_key(&self) -> crate::pane_facts::ForegroundKey {
        self.shared
            .pane_job()
            .and_then(|job| job.process_counts().ok())
            .map_or(
                crate::pane_facts::ForegroundKey::Unknown,
                |(started, running)| crate::pane_facts::ForegroundKey::PaneProcesses {
                    started,
                    running,
                },
            )
    }

    #[cfg(not(any(unix, windows)))]
    fn foreground_key(&self) -> crate::pane_facts::ForegroundKey {
        crate::pane_facts::ForegroundKey::Unknown
    }

    fn stamp_record_owners(&mut self) -> Option<crate::pane_facts::ProcessRef> {
        let unstamped = self
            .status_records()
            .is_some_and(|records| records.has_unstamped_owner());
        if !unstamped {
            return None;
        }
        let owner = self.arrival_owner();
        self.change_records(|records| records.stamp_owner(owner.as_ref().map(|owner| owner.pid)));
        owner
    }

    fn expire_for_foreground(&mut self, foreground: Option<&Foreground>) {
        let Some(foreground) = foreground else {
            return;
        };
        if self.expired_for_foreground == Some(foreground.leader.pid) {
            return;
        }
        self.expired_for_foreground = Some(foreground.leader.pid);
        self.change_records(|records| {
            records.release_in_progress_not_owned_by(|owner| foreground.holds(owner));
        });
        self.publish_record_changes(None);
    }

    fn release_in_progress(&mut self) {
        self.change_records(ProgramStatusRecords::child_exited);
        self.publish_record_changes(None);
    }

    fn handle(&mut self, command: Command) {
        if let Command::Stop { deadline, reply } = command {
            self.begin_stop(Some(reply), deadline);
            return;
        }
        #[cfg(test)]
        if let Command::InjectPanic = command {
            panic!("injected runtime panic");
        }
        #[cfg(test)]
        if let Command::InjectStall(stall) = command {
            std::thread::sleep(stall);
            return;
        }
        #[cfg(all(test, windows))]
        if let Command::BeforeTermination(step) = command {
            if let Some(tree) = &mut self.process_tree.0 {
                tree.before_termination = Some(step);
            }
            return;
        }
        if let Some(reason) = self.shared.unverified() {
            refuse(command, RuntimeError::Unverified(reason));
            return;
        }
        let Some(command) = self.answer_without_waking(command) else {
            return;
        };
        let Some(terminal) = self.terminal.as_mut() else {
            refuse(command, RuntimeError::NotLive);
            return;
        };
        match command {
            Command::Checkpoint(reply) => {
                let _ = reply.send(self.capture());
            }
            Command::CheckpointSize(reply) => {
                let _ = reply.send(
                    terminal
                        .encode_snapshot_size()
                        .map_err(|e| RuntimeError::Engine(e.to_string())),
                );
            }
            Command::Text(reply) => {
                let _ = reply.send(text(terminal));
            }
            Command::Viewport(reply) => {
                let _ = reply.send(self.viewport_scan());
            }
            Command::BracketedPaste(reply) => {
                let modes = terminal
                    .modes()
                    .map_err(|e| RuntimeError::Engine(e.to_string()));
                let _ = reply.send(modes.map(|modes| modes.bracketed_paste));
            }
            Command::Format(request, reply) => {
                let formatted = terminal
                    .format_screen(request.options, request.area.as_ref())
                    .map_err(|error| match error {
                        ghostty::ScreenFormatError::Area(error) => RuntimeError::Area(error),
                        ghostty::ScreenFormatError::TooLarge { bytes, limit } => {
                            RuntimeError::OutputTooLarge { bytes, limit }
                        }
                        ghostty::ScreenFormatError::Terminal(error) => {
                            RuntimeError::Engine(error.to_string())
                        }
                    });
                let _ = reply.send(formatted);
            }
            Command::Modes(reply) => {
                let modes = screen_modes(terminal);
                let _ = reply.send(modes.map_err(|e| RuntimeError::Engine(e.to_string())));
            }
            Command::EncodeKey(input, option, reply) => {
                let result = match option {
                    Some(meta) => {
                        let behind_conpty = match &self.far {
                            Some(far) => far.is_on_windows(),
                            None => cfg!(windows) && self.drawn.is_none(),
                        };
                        encode_client_key(terminal, &input, meta, behind_conpty)
                    }
                    None => terminal.encode_key(&input),
                };
                let _ = reply.send(result.map_err(|e| RuntimeError::Engine(e.to_string())));
            }
            Command::SurfaceEvent(event, aim, reply) => {
                let result = event
                    .apply(terminal, self.cols, self.rows, self.cell)
                    .map_err(|error| RuntimeError::Engine(error.to_string()))
                    .and_then(|applied| {
                        let count = if applied.bytes.is_empty() {
                            aim.report.arrived();
                            0
                        } else {
                            self.send_input(applied.bytes, InputOrigin::Typed, aim)?
                        };
                        Ok((count, applied.outcome))
                    });
                let _ = reply.send(result);
            }
            Command::InputParts(parts, aim, reply) => {
                let behind_conpty = cfg!(windows) && self.drawn.is_none();
                let result = crate::input_parts::encode(&parts, terminal, behind_conpty)
                    .map_err(|error| RuntimeError::Engine(error.to_string()))
                    .and_then(|bytes| {
                        if bytes.is_empty() {
                            aim.report.arrived();
                            Ok(0)
                        } else {
                            self.send_input(bytes, InputOrigin::Program, aim)
                        }
                    });
                let _ = reply.send(result);
            }
            Command::Input(bytes, origin, aim, reply) => {
                if let Some(delay) = self.test_input_delay {
                    std::thread::sleep(delay);
                }
                let _ = reply.send(self.send_input(bytes, origin, aim));
            }
            Command::Resize {
                cols,
                rows,
                cell,
                owner,
                reply,
            } => {
                let _ = reply.send(self.resize(cols, rows, cell, owner));
            }
            Command::Appearance(appearance, reply) => {
                let checked = engine_appearance(&appearance).map(|_| ());
                let applied =
                    checked.and_then(|()| self.ground_op(GroundOp::Appearance(appearance)));
                let _ = reply.send(applied);
            }
            Command::ClearHistory(reply) => {
                let _ = reply.send(self.ground_op(GroundOp::Clear));
            }
            Command::Reset(reply) => {
                let _ = reply.send(self.ground_op(GroundOp::Reset));
            }
            Command::MemoryUsage(_) | Command::Stop { .. } => {}
            #[cfg(test)]
            Command::InjectPanic | Command::InjectStall(_) => {}
            #[cfg(all(test, windows))]
            Command::BeforeTermination(_) => {}
        }
    }

    fn capture(&mut self) -> Result<Checkpoint, RuntimeError> {
        let terminal = self.terminal.as_mut().ok_or(RuntimeError::NotLive)?;
        checkpoint(
            terminal,
            self.generation,
            self.shared.stream.end_offset(),
            self.cols,
            self.rows,
        )
        .map(|checkpoint| Checkpoint {
            cell: self.cell,
            size_owner: self.size_owner.clone(),
            appearance: self.appearance.clone(),
            runtime_id: self.shared.runtime_id,
            remote_generation: self.far.as_deref().map(crate::far::Far::program),
            ..checkpoint
        })
    }

    fn keep_last_screen(&mut self, child_exited: serde_json::Value) {
        if !self.shared.stream.is_followed() {
            return;
        }
        let Some(terminal) = self.terminal.as_mut() else {
            return;
        };
        let bytes = terminal.encode_snapshot_size().unwrap_or(usize::MAX);
        let Some(lease) = LAST_SCREENS.reserve(bytes) else {
            log::warn!(
                "paneflow-host: no memory left to keep the last screen of this ended session"
            );
            return;
        };
        match self.capture() {
            Ok(checkpoint) => self.shared.stream.keep_for_followers(LastScreen {
                checkpoint,
                child_exited,
                kept_until: Instant::now() + LAST_SCREEN_WINDOW,
                lease,
            }),
            Err(error) => log::warn!(
                "paneflow-host: a client behind this ended session cannot get its last screen: {error}"
            ),
        }
    }

    fn viewport_scan(&mut self) -> Result<ViewportScan, RuntimeError> {
        if self.status_records().is_none() {
            return Err(RuntimeError::NotLive);
        }
        let foreground_process_group = self.foreground_process_group();
        let job = self.read_foreground(crate::pane_facts::OwnerCause::Scan);
        self.expire_for_foreground(job.as_ref());
        let mut shown_foreground = std::mem::take(&mut self.shown_foreground);
        let foreground = job.as_ref().map(|job| {
            let declares_itself = |pid| {
                self.status_records().is_some_and(|records| {
                    records
                        .records()
                        .any(|record| record.owner_pid() == Some(pid))
                })
            };
            shown_foreground.of(job, declares_itself, Instant::now())
        });
        self.shown_foreground = shown_foreground;
        let Some(records) = self.status_records() else {
            return Err(RuntimeError::NotLive);
        };
        Ok(ViewportScan {
            foreground_process_group,
            cols: self.cols,
            rows: self.rows,
            title: self.title.clone(),
            title_owner: self.title_owner.clone(),
            title_sequence: self.shared.title_sequence.load(Ordering::Acquire),
            foreground,
            far_foreground: self.far.as_ref().and_then(|far| far.foreground()),
            job,
            progress: self.progress.filter(|_| !records.has_reported()),
            program_status: records.published(),
            program_records: crate::pane_facts::records_of(records.records()),
            program_turns: records.turns(),
            program_finished: records.finished(),
            program_errors: records.errors(),
            program_status_capable: records.is_capable(),
            program_status_reported: records.has_reported(),
        })
    }

    #[cfg(unix)]
    fn foreground_process_group(&self) -> Option<i32> {
        self.master
            .as_ref()
            .and_then(|master| master.process_group_leader())
    }

    #[cfg(not(unix))]
    fn foreground_process_group(&self) -> Option<i32> {
        None
    }

    fn send_input(
        &mut self,
        bytes: Vec<u8>,
        origin: InputOrigin,
        mut aim: Aim,
    ) -> Result<usize, RuntimeError> {
        let typed = is_user_input(&bytes);
        aim.report = aim.report.carrying(&bytes);
        if self.exit.is_some() || (self.writer.is_none() && self.drawn.is_none()) {
            return Err(RuntimeError::NotLive);
        }
        if let Some(far) = &self.far {
            if aim
                .remote_generation
                .is_some_and(|meant| meant != far.program())
            {
                return Err(RuntimeError::ProgramReplaced(far.label()));
            }
            if !aim.report.is_for_a_window()
                && let Some(lost) = far.refuses_the_rest_of_a_command(&aim.report, &bytes)
            {
                return Err(match lost {
                    LostBefore::ByThisCaller => RuntimeError::InputAfterALoss(far.label()),
                    LostBefore::ByAnother => RuntimeError::InputAfterTheLossOfAnother(far.label()),
                });
            }
        }
        let count = match &self.drawn {
            Some(line) => line
                .input(bytes, origin == InputOrigin::Typed)
                .inspect(|_| aim.report.arrived()),
            None => write_pty(
                &mut self.writer,
                &self.shared,
                self.far.as_deref(),
                bytes,
                aim.report,
            ),
        }
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::WouldBlock => RuntimeError::InputFull(error.to_string()),
            _ => RuntimeError::Pty(error.to_string()),
        })?;
        if typed {
            self.shared
                .input_at_ms
                .store(crate::manifest::now_ms(), Ordering::Release);
        }
        Ok(count)
    }

    fn resize(
        &mut self,
        cols: u16,
        rows: u16,
        cell: Option<CellSize>,
        owner: Option<String>,
    ) -> Result<(), RuntimeError> {
        if cols == 0 || rows == 0 {
            return Err(RuntimeError::Engine(
                "terminal size must be non-zero".to_string(),
            ));
        }
        let cell = cell.unwrap_or(self.cell);
        window_size(cols, rows, cell)?;
        if self.terminal.is_none() {
            return Err(RuntimeError::NotLive);
        }
        if let Some(master) = self.master.as_ref() {
            master
                .resize(pty_size(cols, rows, cell))
                .map_err(|e| RuntimeError::Pty(e.to_string()))?;
        }
        self.ground_op(GroundOp::Resize {
            cols,
            rows,
            cell,
            owner,
        })
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn on_root_exiting(&mut self) {
        self.process_tree.discover();
        self.refresh_descendants();
    }

    fn on_child_exited(&mut self, outcome: Result<ExitOutcome, String>) {
        match outcome {
            Ok(outcome) => {
                self.process_tree.discover();
                self.refresh_descendants();
                self.record_exit(outcome);
            }
            Err(reason) => {
                self.waiter_failed = true;
                self.mark_unverified(reason);
                self.schedule_reconcile();
            }
        }
    }

    fn request_listing(&mut self, due: Instant) {
        if !self.process_tree.is_owned() {
            return;
        }
        self.listing_check_at = Some(due + LISTING_INTERVAL);
        let wake = self.listing_wake.clone();
        crate::process_listing::shared().request(due, Arc::clone(&self.listing_slot), move || {
            if let Some(tx) = wake.upgrade() {
                let _ = tx.try_send(Message::ProcessListing);
            }
        });
    }

    fn apply_shared_listing(&mut self, now: Instant) {
        let Some(check_at) = self.listing_check_at else {
            return;
        };
        let Some(listing) = crate::process_listing::take(&self.listing_slot) else {
            if now >= check_at {
                self.listing_check_at = Some(now + LISTING_INTERVAL);
            }
            return;
        };
        self.listing_check_at = None;
        if self.exit.is_none() {
            if let Some(tree) = &mut self.process_tree.0 {
                tree.discover_from(listing.taken_at, &listing.entries);
                #[cfg(test)]
                self.shared
                    .tracked_descendants
                    .store(tree.tracked(), Ordering::Release);
            }
        } else if self.descendants_unresolved > 0 || !self.exit_published {
            if let Some(tree) = &mut self.process_tree.0 {
                tree.discover_from(listing.taken_at, &listing.entries);
            }
            self.settle_descendants();
        }
    }

    fn advance(&mut self) {
        let now = Instant::now();
        self.apply_shared_listing(now);
        let released = self.record_feed.release(now);
        self.announce_records(released);
        self.announce(now);
        if self.reconcile_at.is_some_and(|at| now >= at) {
            self.reconcile_at = None;
            self.reconcile_descendants();
        }
        if self.drain_deadline.is_some_and(|at| now >= at) {
            self.drain_deadline = None;
            self.begin_finishing(false);
        }
        if self.exit.is_some() && self.reader_eof && !self.completed && self.finishing.is_none() {
            self.drain_deadline = None;
            self.begin_finishing(true);
        }
        if self.finishing.is_some() {
            self.finish_one_turn();
        } else if self
            .image_read
            .as_ref()
            .is_some_and(|read| now >= read.give_up_at)
        {
            self.give_up_reading();
            self.output_waits = true;
        }
        if self.tail_release_at.is_some_and(|at| now >= at) {
            self.tail_release_at = None;
            self.shared.stream.release();
        }
        self.go_to_rest();
        self.advance_stop(now);
    }

    fn schedule_reconcile(&mut self) {
        if self.reconcile_at.is_none() {
            self.reconcile_at = Some(Instant::now() + self.reconcile_backoff);
            self.reconcile_backoff = (self.reconcile_backoff * 2).min(DESCENDANT_RECONCILE_MAX);
        }
    }

    fn reconcile_descendants(&mut self) {
        if self.exit.is_none() {
            return;
        }
        if self.process_tree.unresolved() > 0 {
            self.request_listing(Instant::now() + LISTING_INTERVAL / 2);
        } else {
            self.process_tree.discover();
            self.settle_descendants();
        }
    }

    fn settle_descendants(&mut self) {
        let before = self.descendants_unresolved;
        self.refresh_descendants();
        if self.descendants_unresolved == 0 {
            if before > 0 || !self.exit_published {
                self.publish_exit();
            }
        } else {
            self.schedule_reconcile();
        }
    }

    fn refresh_descendants(&mut self) {
        let running = self.process_tree.unresolved();
        let may_hide_a_late_program = running == 0
            && !self.process_tree.settled()
            && (self.exit.is_some() || self.process_tree.root_is_gone());
        self.descendants_unresolved = running + usize::from(may_hide_a_late_program);
        self.shared
            .descendants_unresolved
            .store(self.descendants_unresolved, Ordering::Release);
    }

    fn mark_unverified(&mut self, reason: String) {
        if self.shared.unverified().as_deref() == Some(reason.as_str()) {
            return;
        }
        log::warn!(
            "paneflow-host: child pid={} ownership is unverified: {reason}",
            self.child_pid
        );
        self.shared.set_unverified(Some(reason.clone()));
        (self.observer)(RuntimeNotice::Unverified(reason));
    }

    fn publish_exit(&mut self) {
        let Some(outcome) = self.exit.clone() else {
            return;
        };
        self.shared.set_unverified(None);
        self.exit_published = true;
        self.leave_the_sandbox();
        (self.observer)(RuntimeNotice::Exited(outcome));
    }

    fn leave_the_sandbox(&mut self) {
        let was_sandboxed = self.sandbox_hold.take().is_some();
        #[cfg(not(windows))]
        let _ = was_sandboxed;
        #[cfg(windows)]
        if was_sandboxed
            && let Some(job) = self.shared.pane_job()
            && let Err(error) = job.let_programs_outlive_this_process()
        {
            log::warn!(
                "paneflow-host: the programs a sandboxed pane leaves running end with this server: {error}"
            );
        }
    }

    fn record_exit(&mut self, outcome: ExitOutcome) {
        if self.exit.is_some() {
            return;
        }
        #[cfg(unix)]
        let outcome = ExitOutcome {
            signal: outcome
                .signal
                .or_else(|| self.ended_by_a_stop().then(|| STOPPED.to_string())),
            ..outcome
        };
        #[cfg(target_os = "macos")]
        if let Some(tree) = &mut self.process_tree.0 {
            tree.root_reaped();
        }
        self.exit = Some(outcome.clone());
        self.note_change();
        self.release_in_progress();
        if self.descendants_unresolved == 0 {
            self.shared.set_unverified(None);
        } else {
            self.mark_unverified(format!(
                "{} descendant process(es) remain unresolved",
                self.descendants_unresolved
            ));
        }
        *self
            .shared
            .exit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(outcome);
        self.writer = None;
        self.close_drawing();
        self.listing_check_at = None;
        self.release_master();
        if !self.reader_eof {
            self.drain_deadline = Some(Instant::now() + self.final_drain_budget);
        }
        if self.descendants_unresolved == 0 {
            self.publish_exit();
        } else {
            self.reconcile_backoff = DESCENDANT_RECONCILE_MIN;
            self.schedule_reconcile();
        }
    }

    #[cfg(unix)]
    fn ended_by_a_stop(&self) -> bool {
        self.stop.is_some() && self.far.is_none() && self.process_tree.is_owned()
    }

    fn begin_finishing(&mut self, complete: bool) {
        if self.completed || self.finishing.is_some() {
            return;
        }
        let (rest, _) = self.shared.inbox.take_slice(usize::MAX);
        rest.iter()
            .for_each(|chunk| self.unfed.extend_from_slice(chunk));
        self.shared.inbox.close();
        self.finishing = Some(Finishing {
            complete,
            refuse_images_at: Instant::now() + self.final_drain_budget,
        });
    }

    fn finish_one_turn(&mut self) {
        let Some(finishing) = self.finishing else {
            return;
        };
        if Instant::now() >= finishing.refuse_images_at {
            self.refuse_images();
        }
        if !self.drain_inbox() && self.image_read.is_none() {
            self.finishing = None;
            self.finalize(finishing.complete);
        }
    }

    fn refuse_images(&mut self) {
        self.wake();
        self.images.refuse_images();
        self.give_up_reading();
        let Some(terminal) = self.terminal.as_ref() else {
            return;
        };
        if self.images.is_inside_a_command() || !terminal.at_ground().unwrap_or(false) {
            return;
        }
        let alternate = terminal.shows_alternate_screen().unwrap_or_default();
        if let Some(deletion) = self.images.refused_images_to_delete(alternate) {
            self.feed_relayed(&deletion);
        }
    }

    fn finalize(&mut self, complete: bool) {
        if self.completed {
            return;
        }
        let Some(exit) = self.exit.clone() else {
            return;
        };
        self.wake();
        self.feed_held_output();
        self.completed = true;
        let child_exited = serde_json::json!({"type": "child_exited", "exit_code": exit.code});
        self.shared.stream.append_inband(&child_exited);
        self.keep_last_screen(child_exited);
        let text = self
            .terminal
            .as_mut()
            .and_then(|terminal| text(terminal).ok())
            .map(|text| bounded_final_text(text, FINAL_TEXT_MAX_BYTES))
            .unwrap_or_default();
        self.shared.stream.finish();
        let final_offset = self.shared.stream.end_offset();
        self.retire_terminal();
        self.tail_release_at = Some(Instant::now() + self.tail_release_grace);
        (self.observer)(RuntimeNotice::Completed(CompletedRecord {
            generation: self.generation,
            exit,
            final_offset,
            complete: complete && self.reader_eof,
            text,
        }));
    }

    fn close_drawing(&mut self) {
        if let Some(line) = self.drawn.take() {
            line.close();
        }
    }

    fn retire_terminal(&mut self) {
        self.writer = None;
        self.close_drawing();
        self.release_master();
        self.retire_engine();
        release_freed_heap();
    }

    fn retire_engine(&mut self) {
        self.terminal = None;
        self.finish_resting();
        if self.completed {
            self.shared.inbox.close();
        }
        self.shared.retired.store(true, Ordering::Release);
    }

    fn release_master(&mut self) {
        #[cfg(unix)]
        self.shared.foreground_terminal().take();
        if let Some(master) = self.master.take() {
            let _ = std::thread::Builder::new()
                .name("paneflow-host-pty-closer".into())
                .spawn(move || drop(master));
        }
    }

    fn report(&self) -> StopReport {
        StopReport {
            exit: self.exit.clone(),
            descendants_unresolved: self.descendants_unresolved,
            unverified: self.shared.unverified(),
        }
    }

    fn begin_stop(&mut self, reply: Option<SyncSender<StopReport>>, deadline: Instant) {
        self.note_change();
        self.writer = None;
        self.close_drawing();
        if self.far.is_none() && !self.process_tree.is_owned() && self.exit.is_none() {
            self.reader_eof = true;
            self.record_exit(ExitOutcome {
                code: 0,
                signal: None,
            });
        }
        if !self.pty_wired {
            self.release_master();
        }
        if let Some(pending) = self.stop.as_mut() {
            pending.replies.extend(reply);
            pending.deadline = pending.deadline.max(deadline);
            return;
        }
        self.stop = Some(PendingStop {
            deadline,
            replies: reply.into_iter().collect(),
            force_at: Instant::now() + FORCE_SIGNAL_AFTER,
        });
        self.signal_tree(false, deadline);
        self.advance_stop(Instant::now());
    }

    fn signal_tree(&mut self, force: bool, deadline: Instant) {
        if let Some(far) = &self.far {
            far.end();
            return;
        }
        let Some(tree) = &mut self.process_tree.0 else {
            return;
        };
        #[cfg(windows)]
        {
            let _ = force;
            let wait_until = deadline.min(Instant::now() + TREE_TERMINATE_WAIT);
            let _ = tree.terminate(wait_until);
        }
        #[cfg(unix)]
        {
            let _ = deadline;
            tree.signal(force);
        }
    }

    fn advance_stop(&mut self, now: Instant) {
        let Some(deadline) = self.stop.as_ref().map(|stop| stop.deadline) else {
            return;
        };
        if let Some(stop) = self.stop.as_mut().filter(|stop| now >= stop.force_at) {
            stop.force_at = now + FORCE_SIGNAL_AGAIN_AFTER;
            self.signal_tree(true, deadline);
        }
        if self.exit.is_none() && self.waiter_failed {
            self.reconcile_unobserved_exit();
        }
        if (self.exit.is_some() || self.unobserved_exit)
            && self.process_tree.unresolved() == 0
            && !self.process_tree.settled()
        {
            self.process_tree.discover();
            if self.process_tree.unresolved() > 0 {
                self.signal_tree(false, deadline);
            }
        }
        self.refresh_descendants();
        let confirmed = self.exit.is_some() && self.descendants_unresolved == 0;
        if confirmed {
            if !self.exit_published {
                self.publish_exit();
            }
            self.complete_stop();
            return;
        }
        if self.unobserved_exit && self.descendants_unresolved == 0 {
            self.complete_stop();
            return;
        }
        if now >= deadline {
            self.mark_unverified(format!(
                "child pid={} or {} descendant process(es) remain unresolved after termination",
                self.child_pid, self.descendants_unresolved
            ));
            self.complete_stop();
        }
    }

    fn reconcile_unobserved_exit(&mut self) {
        if self.shared.unverified().is_some() && self.process_tree.root_is_gone() {
            if !self.unobserved_exit {
                self.process_tree.discover();
            }
            self.unobserved_exit = true;
            self.mark_unverified(format!("{EXIT_UNOBSERVED}; the process is gone"));
        }
    }

    fn complete_stop(&mut self) {
        let Some(stop) = self.stop.take() else {
            return;
        };
        let report = self.report();
        for reply in stop.replies {
            let _ = reply.send(report.clone());
        }
        if self.unattended && !stop_is_confirmed(&report) && !self.unobserved_exit {
            self.stop = Some(PendingStop {
                deadline: Instant::now() + UNATTENDED_STOP_RETRY + STOP_BUDGET,
                replies: Vec::new(),
                force_at: Instant::now() + UNATTENDED_STOP_RETRY,
            });
        }
    }
}

pub(crate) fn encode_client_key(
    terminal: &mut ghostty::DisplayTerminal,
    input: &ghostty::KeyInput,
    meta: bool,
    behind_conpty: bool,
) -> ghostty::Result<Vec<u8>> {
    if input.key == ghostty::Key::Enter
        && input.modifiers.contains(ghostty::Modifiers::SHIFT)
        && !input.modifiers.contains(ghostty::Modifiers::CONTROL)
        && !(meta && input.modifiers.contains(ghostty::Modifiers::ALT))
        && (behind_conpty || !terminal.modes()?.kitty_keyboard)
    {
        return Ok(if input.action == ghostty::KeyAction::Release {
            Vec::new()
        } else if behind_conpty {
            b"\x1b\r".to_vec()
        } else {
            b"\n".to_vec()
        });
    }
    let named;
    let input = if let ghostty::Key::Character(key) = input.key
        && input.unshifted_codepoint.is_none()
        && input.text.is_empty()
        && terminal.modes()?.kitty_keyboard
    {
        named = ghostty::KeyInput {
            unshifted_codepoint: Some(key),
            ..input.clone()
        };
        &named
    } else {
        input
    };
    if !meta || !input.modifiers.contains(ghostty::Modifiers::ALT) {
        return terminal.encode_key(input);
    }
    terminal.set_option_as_alt(ghostty::OptionAsAlt::Always)?;
    let result = terminal.encode_key(input);
    terminal.set_option_as_alt(ghostty::OptionAsAlt::Never)?;
    result
}

fn refuse(command: Command, error: RuntimeError) {
    match command {
        Command::Checkpoint(reply) => {
            let _ = reply.send(Err(error));
        }
        Command::Text(reply) => {
            let _ = reply.send(Err(error));
        }
        Command::Viewport(reply) => {
            let _ = reply.send(Err(error));
        }
        Command::BracketedPaste(reply) => {
            let _ = reply.send(Err(error));
        }
        Command::Format(_, reply) => {
            let _ = reply.send(Err(error));
        }
        Command::Modes(reply) => {
            let _ = reply.send(Err(error));
        }
        Command::EncodeKey(_, _, reply) => {
            let _ = reply.send(Err(error));
        }
        Command::MemoryUsage(reply) => {
            let _ = reply.send(Err(error));
        }
        Command::SurfaceEvent(_, _, reply) => {
            let _ = reply.send(Err(error));
        }
        Command::Input(_, _, _, reply) | Command::InputParts(_, _, reply) => {
            let _ = reply.send(Err(error));
        }
        Command::CheckpointSize(reply) => {
            let _ = reply.send(Err(error));
        }
        Command::Resize { reply, .. } => {
            let _ = reply.send(Err(error));
        }
        Command::Appearance(_, reply) | Command::ClearHistory(reply) | Command::Reset(reply) => {
            let _ = reply.send(Err(error));
        }
        Command::Stop { .. } => {}
        #[cfg(test)]
        Command::InjectPanic | Command::InjectStall(_) => {}
        #[cfg(all(test, windows))]
        Command::BeforeTermination(_) => {}
    }
}

fn write_pty(
    writer: &mut Option<Sender<PtyInput>>,
    shared: &Shared,
    far: Option<&crate::far::Far>,
    bytes: Vec<u8>,
    report: Report,
) -> std::io::Result<usize> {
    let by_the_user = is_user_input(&bytes);
    queue_for_pty(writer, shared, far, bytes, report, by_the_user)
}

fn queue_for_pty(
    writer: &mut Option<Sender<PtyInput>>,
    shared: &Shared,
    far: Option<&crate::far::Far>,
    bytes: Vec<u8>,
    report: Report,
    by_the_user: bool,
) -> std::io::Result<usize> {
    let Some(sender) = writer.as_ref() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "the PTY writer is closed",
        ));
    };
    let len = bytes.len();
    let queued = shared.input_queued_bytes.load(Ordering::Acquire);
    if queued.saturating_add(len) > MAX_INPUT_QUEUE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            format!(
                "the child is not reading its input; {queued} bytes are queued against a {MAX_INPUT_QUEUE_BYTES} byte budget"
            ),
        ));
    }
    if shared.queued_inputs.load(Ordering::Acquire) >= MAX_QUEUED_INPUTS {
        return Err(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "the child is not reading its input; the input queue is full",
        ));
    }
    shared.input_queued_bytes.fetch_add(len, Ordering::AcqRel);
    shared.queued_inputs.fetch_add(1, Ordering::AcqRel);
    let (far_program, report) = match far {
        Some(far) => (Some(far.program()), report),
        None => {
            report.arrived();
            (None, Report::default())
        }
    };
    let input = PtyInput {
        bytes,
        by_the_user,
        far_program,
        report,
        at: Instant::now(),
    };
    if sender.send(input).is_err() {
        shared.input_left_the_queue(len);
        *writer = None;
        return Err(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "the PTY writer is closed",
        ));
    }
    Ok(len)
}

fn checkpoint(
    terminal: &mut ghostty::DisplayTerminal,
    generation: SessionGeneration,
    offset: u64,
    cols: u16,
    rows: u16,
) -> Result<Checkpoint, RuntimeError> {
    let bytes = terminal
        .encode_snapshot_size()
        .map_err(|e| RuntimeError::Engine(e.to_string()))?;
    if bytes > MAX_CHECKPOINT_BYTES {
        return Err(RuntimeError::CheckpointTooLarge {
            bytes,
            limit: MAX_CHECKPOINT_BYTES,
        });
    }
    let snapshot = terminal
        .encode_snapshot()
        .map_err(|e| RuntimeError::Engine(e.to_string()))?;
    if snapshot.len() > MAX_CHECKPOINT_BYTES {
        return Err(RuntimeError::CheckpointTooLarge {
            bytes: snapshot.len(),
            limit: MAX_CHECKPOINT_BYTES,
        });
    }
    Ok(Checkpoint {
        generation,
        offset,
        cols,
        rows,
        snapshot,
        cell: DEFAULT_CELL,
        size_owner: None,
        appearance: None,
        runtime_id: 0,
        requests: terminal.recent_requests(),
        facts: terminal.program_facts(),
        remote_generation: None,
    })
}

fn text(terminal: &mut ghostty::DisplayTerminal) -> Result<String, RuntimeError> {
    let mut history_and_screen = terminal
        .format(ghostty::FormatterOptions::plain_text())
        .map_err(|e| RuntimeError::Engine(e.to_string()))?;
    let shown = history_and_screen
        .trim_end_matches([NEWLINE_CHAR, ' '])
        .len();
    history_and_screen.truncate(shown);
    Ok(history_and_screen)
}

pub fn bounded_final_text(text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    let mut start = text.len() - max_bytes;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_string()
}

fn exit_outcome(status: &portable_pty::ExitStatus) -> ExitOutcome {
    ExitOutcome {
        code: i64::from(status.exit_code()),
        signal: status.signal().map(str::to_owned),
    }
}

fn pty_size(cols: u16, rows: u16, cell: CellSize) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: cols.saturating_mul(cell.width),
        pixel_height: rows.saturating_mul(cell.height),
    }
}

fn progress_wire(state: ghostty::ProgressState) -> Option<&'static str> {
    match state {
        ghostty::ProgressState::Remove => None,
        ghostty::ProgressState::Set => Some("set"),
        ghostty::ProgressState::Error => Some("error"),
        ghostty::ProgressState::Indeterminate => Some("indeterminate"),
        ghostty::ProgressState::Pause => Some("pause"),
    }
}

fn announced_state(state: ghostty::ProgressState) -> ProgressState {
    match state {
        ghostty::ProgressState::Remove => ProgressState::Remove,
        ghostty::ProgressState::Set => ProgressState::Set,
        ghostty::ProgressState::Error => ProgressState::Error,
        ghostty::ProgressState::Indeterminate => ProgressState::Indeterminate,
        ghostty::ProgressState::Pause => ProgressState::Pause,
    }
}

fn note_bell(rang_at: &AtomicU64, now_ms: u64) -> bool {
    let previous = rang_at.load(Ordering::Acquire);
    if previous != 0 && now_ms.saturating_sub(previous) < BELL_SIGNAL_INTERVAL_MS {
        return false;
    }
    rang_at.store(now_ms.max(1), Ordering::Release);
    true
}

fn is_user_input(bytes: &[u8]) -> bool {
    !matches!(bytes, b"\x1b[I" | b"\x1b[O")
}

#[cfg(debug_assertions)]
fn test_delay(env: &BTreeMap<String, String>, name: &str) -> Option<Duration> {
    env.get(name)
        .and_then(|delay| delay.parse::<u64>().ok())
        .map(|delay| Duration::from_millis(delay.min(30_000)))
}

#[cfg(not(debug_assertions))]
fn test_delay(_env: &BTreeMap<String, String>, _name: &str) -> Option<Duration> {
    None
}

#[cfg(debug_assertions)]
fn start_bound(env: &BTreeMap<String, String>) -> Option<paneflow_peer::StartBound> {
    if env.contains_key("PANEFLOW_TEST_CHILD_START_UNDATED") {
        return None;
    }
    paneflow_peer::StartBound::now()
}

#[cfg(not(debug_assertions))]
fn start_bound(_env: &BTreeMap<String, String>) -> Option<paneflow_peer::StartBound> {
    paneflow_peer::StartBound::now()
}

#[cfg(debug_assertions)]
fn hold_at_test_gate(env: &BTreeMap<String, String>, name: &str) {
    let Some(gate) = env.get(name).map(std::path::Path::new) else {
        return;
    };
    let give_up = Instant::now() + Duration::from_secs(120);
    let held = std::fs::write(gate, "held").is_ok();
    while held && gate.exists() && Instant::now() < give_up {
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(not(debug_assertions))]
fn hold_at_test_gate(_env: &BTreeMap<String, String>, _name: &str) {}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::image_relay::IMAGE_BYTES;

    mod images;
    mod long_input;
    mod rest;

    #[test]
    fn client_key_shift_enter_follows_live_keyboard_modes() {
        let mut terminal = ghostty::DisplayTerminal::new(
            ghostty::WindowSize::new(80, 24, 8, 16).unwrap(),
            100,
            ghostty::TerminalAppearance::default(),
        )
        .unwrap();
        let mut input = crate::keystroke::parse("shift-enter").unwrap();
        let legacy: &[u8] = if cfg!(windows) { b"\x1b\r" } else { b"\n" };
        assert_eq!(
            encode_client_key(&mut terminal, &input, true, cfg!(windows)).unwrap(),
            legacy
        );
        input.action = ghostty::KeyAction::Release;
        assert!(
            encode_client_key(&mut terminal, &input, true, cfg!(windows))
                .unwrap()
                .is_empty()
        );
        terminal.feed(b"\x1b[>1u").unwrap();
        input.action = ghostty::KeyAction::Press;
        let expected = if cfg!(windows) {
            legacy.to_vec()
        } else {
            terminal.encode_key(&input).unwrap()
        };
        assert_eq!(
            encode_client_key(&mut terminal, &input, true, cfg!(windows)).unwrap(),
            expected
        );
    }

    #[test]
    fn a_client_key_without_a_codepoint_reaches_a_program_using_the_kitty_protocol() {
        for (key, mods, legacy, press, release) in [
            (
                "digit_7",
                "shift+ctrl+alt",
                "",
                "\x1b[55;8u",
                "\x1b[55;8:3u",
            ),
            (
                "digit_7",
                "shift+alt+super",
                "",
                "\x1b[55;12u",
                "\x1b[55;12:3u",
            ),
            ("space", "ctrl", "\0", "\x1b[32;5u", "\x1b[32;5:3u"),
        ] {
            let mut terminal = ghostty::DisplayTerminal::new(
                ghostty::WindowSize::new(80, 24, 8, 16).unwrap(),
                100,
                ghostty::TerminalAppearance::default(),
            )
            .unwrap();
            let mut input = crate::client_key::from_wire(
                serde_json::from_value(serde_json::json!({
                    "key": key, "mods": mods, "consumed_mods": "", "text": "",
                    "unshifted_codepoint": 0, "composing": false, "action": "press"
                }))
                .unwrap(),
            )
            .unwrap();
            for meta in [true, false] {
                assert_eq!(
                    encode_client_key(&mut terminal, &input, meta, cfg!(windows)).unwrap(),
                    legacy.as_bytes(),
                    "{mods} {key} in a shell"
                );
            }
            terminal.feed(b"\x1b[>3u").unwrap();
            assert_eq!(
                encode_client_key(&mut terminal, &input, true, cfg!(windows)).unwrap(),
                press.as_bytes(),
                "{mods} {key} under the Kitty protocol"
            );
            input.action = ghostty::KeyAction::Release;
            assert_eq!(
                encode_client_key(&mut terminal, &input, true, cfg!(windows)).unwrap(),
                release.as_bytes(),
                "{mods} {key} released under the Kitty protocol"
            );
        }
    }

    #[test]
    fn a_focus_report_is_not_user_input() {
        assert!(!is_user_input(b"\x1b[I"));
        assert!(!is_user_input(b"\x1b[O"));
        assert!(is_user_input(b"y"));
        assert!(is_user_input(b"\r"));
        assert!(is_user_input(b"\x1b[A"));
        assert!(is_user_input(b"\x1b[Ix"));
    }

    #[test]
    fn a_bell_flood_records_one_signal_per_interval() {
        let rang_at = AtomicU64::new(0);
        let accepted = (0..1_000)
            .filter(|offset| note_bell(&rang_at, 10_000 + offset))
            .count();
        assert_eq!(accepted, 1);
        assert_eq!(rang_at.load(Ordering::Acquire), 10_000);
        assert!(!note_bell(&rang_at, 10_000 + BELL_SIGNAL_INTERVAL_MS - 1));
        assert!(note_bell(&rang_at, 10_000 + BELL_SIGNAL_INTERVAL_MS));
        assert_eq!(
            rang_at.load(Ordering::Acquire),
            10_000 + BELL_SIGNAL_INTERVAL_MS
        );
    }

    #[cfg(unix)]
    fn ring_and_title_commands() -> (&'static [u8], &'static [u8]) {
        (
            b"printf '\\033]0;quiet\\007'; echo TITLE_\"\"DONE\r\n",
            b"printf '\\007'; echo BELL_\"\"DONE\r\n",
        )
    }

    #[cfg(windows)]
    fn ring_and_title_commands() -> (&'static [u8], &'static [u8]) {
        (
            b"powershell -NoProfile -Command \"[Console]::Write([char]27 + ']0;quiet' + [char]7); 'TITLE_' + 'DONE'\"\r\n",
            b"powershell -NoProfile -Command \"[Console]::Write([char]7); 'BELL_' + 'DONE'\"\r\n",
        )
    }

    #[test]
    fn a_bell_the_shell_rings_is_recorded_but_an_osc_terminator_is_not() {
        let titles = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&titles);
        let observer: RuntimeObserver = Arc::new(move |notice| {
            if let RuntimeNotice::Title(title, _) = notice {
                sink.lock().unwrap().push(title);
            }
        });
        let runtime =
            SessionRuntime::spawn(echo_shell_spec(80, 24), SessionGeneration::FIRST, observer)
                .expect("shell spawns");
        assert_eq!(runtime.bell_at_ms(), None);
        let (title, bell) = ring_and_title_commands();
        runtime.input(title.to_vec()).expect("title command");
        let (offset, _) = wait_for_output(&runtime, "TITLE_DONE", 0);
        assert!(
            wait_until(Duration::from_secs(5), || titles
                .lock()
                .unwrap()
                .iter()
                .any(|title| title.contains("quiet"))),
            "the OSC title reached the engine"
        );
        assert!(runtime.input_at_ms().is_some(), "typed input is stamped");
        assert_eq!(
            runtime.bell_at_ms(),
            None,
            "a BEL that terminates an OSC sequence is not a bell"
        );
        runtime.input(bell.to_vec()).expect("bell command");
        wait_for_output(&runtime, "BELL_DONE", offset);
        assert!(
            wait_until(Duration::from_secs(5), || runtime.bell_at_ms().is_some()),
            "the host observes the bell without any desktop attached"
        );
    }

    #[cfg(unix)]
    const PROGRESS_COMMAND: &[u8] = b"printf '\\033]9;4;3\\007'; echo PROGRESS_\"\"DONE\r\n";

    #[cfg(windows)]
    const PROGRESS_COMMAND: &[u8] = b"powershell -NoProfile -Command \"[Console]::Write([char]27 + ']9;4;3' + [char]7); 'PROGRESS_' + 'DONE'\"\r\n";

    #[test]
    fn the_viewport_scan_carries_the_last_osc_title_and_progress() {
        let observer: RuntimeObserver = Arc::new(|_| {});
        let runtime =
            SessionRuntime::spawn(echo_shell_spec(80, 24), SessionGeneration::FIRST, observer)
                .expect("shell spawns");
        let (title, _) = ring_and_title_commands();
        runtime.input(title.to_vec()).expect("title command");
        let (offset, _) = wait_for_output(&runtime, "TITLE_DONE", 0);
        runtime
            .input(PROGRESS_COMMAND.to_vec())
            .expect("progress command");
        wait_for_output(&runtime, "PROGRESS_DONE", offset);
        assert!(
            wait_until(Duration::from_secs(5), || {
                runtime
                    .viewport_scan(Duration::from_secs(1))
                    .is_ok_and(|scan| {
                        scan.title
                            .as_deref()
                            .is_some_and(|title| cfg!(windows) || title.contains("quiet"))
                            && scan.progress == Some("indeterminate")
                    })
            }),
            "the scan carries the OSC 0 title and the OSC 9;4 progress: {:?}",
            runtime.viewport_scan(Duration::from_secs(1)).map(|scan| (
                scan.title,
                scan.progress,
                scan.cols,
                scan.rows
            ))
        );
        let scan = runtime.viewport_scan(Duration::from_secs(1)).expect("scan");
        assert_eq!((scan.cols, scan.rows), (80, 24));
    }

    pub(crate) fn echo_shell_spec(cols: u16, rows: u16) -> SpawnSpec {
        #[cfg(windows)]
        let (shell, args) = (
            "cmd.exe".to_string(),
            vec!["/Q".to_string(), "/D".to_string()],
        );
        #[cfg(unix)]
        let (shell, args) = ("/bin/sh".to_string(), Vec::new());
        SpawnSpec {
            shell,
            args,
            cwd: std::env::temp_dir(),
            env: BTreeMap::from([("TERM".to_string(), "xterm-256color".to_string())]),
            unset_env: Vec::new(),
            cols,
            rows,
            scrollback_lines: 500,
            appearance: None,
            cell: None,
            xt_checksum: XtChecksum::default(),
            session: None,
            sandbox: None,
            drawn: None,
            program_resume: None,
            far: None,
            timings: crate::timings::HostTimings::default(),
            sleep_room: None,
        }
    }

    fn wait_for_output(runtime: &SessionRuntime, marker: &str, from: u64) -> (u64, Vec<u8>) {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut collected = Vec::new();
        let mut offset = from;
        while Instant::now() < deadline {
            let slice = runtime.output(offset, 64 * 1024).expect("output readable");
            collected.extend_from_slice(&slice.data);
            offset = slice.offset + slice.data.len() as u64;
            if String::from_utf8_lossy(&collected).contains(marker) {
                return (offset, collected);
            }
            runtime
                .stream()
                .wait_past(offset, Instant::now() + Duration::from_millis(200));
        }
        panic!(
            "marker {marker:?} never appeared; got {:?}",
            String::from_utf8_lossy(&collected)
        );
    }

    fn wait_until(deadline: Duration, mut check: impl FnMut() -> bool) -> bool {
        let until = Instant::now() + deadline;
        while Instant::now() < until {
            if check() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn a_session_runs_a_shell_answers_input_and_checkpoints_atomically() {
        let notices = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&notices);
        let observer: RuntimeObserver = Arc::new(move |notice| sink.lock().unwrap().push(notice));
        let spec = SpawnSpec {
            timings: crate::timings::HostTimings {
                tail_release_grace: Duration::from_millis(100),
                ..crate::timings::HostTimings::DEFAULT
            },
            ..echo_shell_spec(80, 24)
        };
        let runtime =
            SessionRuntime::spawn(spec, SessionGeneration::FIRST, observer).expect("shell spawns");
        assert!(runtime.is_live());
        assert!(runtime.process().unwrap().pid != 0);

        runtime
            .input(b"echo PANEFLOW_HOST_ALPHA\r\n".to_vec())
            .expect("input accepted");
        let (offset, _) = wait_for_output(&runtime, "PANEFLOW_HOST_ALPHA", 0);

        let checkpoint = runtime.checkpoint().expect("checkpoint");
        assert!(
            checkpoint.offset + 32 >= offset,
            "offset covers the echoed output"
        );
        assert!(!checkpoint.snapshot.is_empty());
        assert_eq!((checkpoint.cols, checkpoint.rows), (80, 24));
        let mut decoder =
            ghostty::SnapshotDecoder::from_bytes(&checkpoint.snapshot).expect("snapshot decodes");
        let terminal = decoder
            .decode(ghostty::SnapshotRestore {
                cell_width: 8,
                cell_height: 16,
                max_scrollback: Some(500),
                appearance: ghostty::TerminalAppearance::default(),
            })
            .expect("terminal restores from the checkpoint");
        let content = terminal.snapshot().expect("restored screen renders");
        let text: String = content.cells.iter().map(|cell| cell.character).collect();
        assert!(
            text.contains("PANEFLOW_HOST_ALPHA"),
            "restored screen must contain the echoed marker; got {text:?}"
        );

        runtime.resize(100, 30, None).expect("resize");
        let after = runtime.checkpoint().expect("checkpoint after resize");
        assert_eq!((after.cols, after.rows), (100, 30));
        assert!(
            after.offset >= checkpoint.offset,
            "offsets never go backwards"
        );

        let report = runtime.stop().expect("stop completes");
        assert!(report.exit.is_some(), "stop records an exit outcome");
        assert_eq!(report.unverified, None);
        assert!(!runtime.is_live());
        assert_eq!(runtime.input(b"x".to_vec()), Err(RuntimeError::NotLive));
        assert!(
            wait_until(Duration::from_secs(5), || runtime.retired()),
            "a confirmed exit retires the terminal runtime"
        );
        assert!(
            wait_until(Duration::from_secs(5), || runtime
                .stream()
                .status()
                .retained_bytes
                == 0),
            "the live tail is released within the retirement budget"
        );
        let observed = notices.lock().unwrap();
        assert!(
            observed
                .iter()
                .any(|n| matches!(n, RuntimeNotice::Exited(_))),
            "the observer sees the exit"
        );
        let completed = observed
            .iter()
            .find_map(|n| match n {
                RuntimeNotice::Completed(record) => Some(record.clone()),
                _ => None,
            })
            .expect("the observer receives the completed record");
        assert!(completed.text.contains("PANEFLOW_HOST_ALPHA"));
        assert!(completed.final_offset >= offset);
    }

    #[test]
    fn natural_exit_drains_the_final_output_before_the_stream_ends() {
        let notices = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&notices);
        let observer: RuntimeObserver = Arc::new(move |notice| sink.lock().unwrap().push(notice));
        let runtime =
            SessionRuntime::spawn(echo_shell_spec(80, 24), SessionGeneration::FIRST, observer)
                .expect("shell spawns");
        runtime
            .input(b"echo PANEFLOW_LAST_WORDS\r\nexit\r\n".to_vec())
            .expect("input accepted");
        let stream = runtime.stream();
        let mut offset = 0;
        let mut collected = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let slice = runtime.output(offset, 64 * 1024).expect("readable");
            collected.extend_from_slice(&slice.data);
            offset = slice.offset + slice.data.len() as u64;
            if !slice.live && slice.end_offset <= offset {
                break;
            }
            assert!(Instant::now() < deadline, "the stream must end after exit");
            stream.wait_past(offset, Instant::now() + Duration::from_millis(500));
        }
        assert!(String::from_utf8_lossy(&collected).contains("PANEFLOW_LAST_WORDS"));
        assert!(wait_until(Duration::from_secs(5), || runtime.retired()));
        assert!(
            wait_until(Duration::from_secs(5), || notices
                .lock()
                .unwrap()
                .iter()
                .any(|n| matches!(n, RuntimeNotice::Completed(_)))),
            "the completed record follows the retirement"
        );
        let observed = notices.lock().unwrap();
        let completed = observed
            .iter()
            .find_map(|n| match n {
                RuntimeNotice::Completed(record) => Some(record.clone()),
                _ => None,
            })
            .expect("completed record");
        assert!(completed.complete, "EOF followed the exit: {completed:?}");
        assert_eq!(completed.final_offset, offset);
        assert!(completed.text.contains("PANEFLOW_LAST_WORDS"));
    }

    #[test]
    fn keys_typed_while_the_program_is_slow_to_read_all_reach_it_in_order() {
        const KEYS: usize = 1000;
        let shared = Shared::new(MAX_OUTPUT_TAIL_BYTES);
        let held = shared.input_gate.hold();
        let (tx, rx) = channel();
        let program = Written::default();
        let (written, accounting) = (program.clone(), Arc::clone(&shared));
        let writing = std::thread::spawn(move || {
            write_pty_queue(&mut WrittenTo::Pty(Box::new(written)), &rx, &accounting);
        });
        let mut writer = Some(tx);
        let typed: Vec<u8> = (b'a'..=b'z').cycle().take(KEYS).collect();
        for key in &typed {
            write_pty(&mut writer, &shared, None, vec![*key], Report::default())
                .expect("the key is accepted");
        }
        assert_eq!(shared.input_queued_bytes.load(Ordering::Acquire), KEYS);
        drop(held);
        drop(writer);
        writing.join().expect("the writer ends");
        assert_eq!(*program.0.lock().unwrap(), typed);
        assert_eq!(shared.input_queued_bytes.load(Ordering::Acquire), 0);
        assert_eq!(shared.queued_inputs.load(Ordering::Acquire), 0);
    }

    #[test]
    fn input_beyond_the_limits_of_the_queue_is_refused_and_leaves_no_trace() {
        let shared = Shared::new(MAX_OUTPUT_TAIL_BYTES);
        let (tx, rx) = channel();
        let mut writer = Some(tx);
        for _ in 0..MAX_QUEUED_INPUTS {
            write_pty(&mut writer, &shared, None, vec![b'a'], Report::default())
                .expect("the key is accepted");
        }
        let refused = write_pty(&mut writer, &shared, None, vec![b'z'], Report::default())
            .expect_err("one key too many");
        assert_eq!(refused.kind(), std::io::ErrorKind::WouldBlock);
        let queued = shared.input_queued_bytes.load(Ordering::Acquire);
        assert_eq!(queued, MAX_QUEUED_INPUTS);
        assert_eq!(rx.try_iter().count(), MAX_QUEUED_INPUTS);
        shared.queued_inputs.store(0, Ordering::Release);

        let room = MAX_INPUT_QUEUE_BYTES - queued;
        let refused = write_pty(
            &mut writer,
            &shared,
            None,
            vec![b'z'; room + 1],
            Report::default(),
        );
        assert_eq!(
            refused.expect_err("one byte too many").kind(),
            std::io::ErrorKind::WouldBlock
        );
        write_pty(
            &mut writer,
            &shared,
            None,
            vec![b'a'; room],
            Report::default(),
        )
        .expect("the paste fits");
        assert_eq!(rx.try_iter().count(), 1);

        shared.input_queued_bytes.store(0, Ordering::Release);
        shared.queued_inputs.store(0, Ordering::Release);
        drop(rx);
        let closed = write_pty(&mut writer, &shared, None, vec![b'z'], Report::default())
            .expect_err("no writer is left");
        assert_eq!(closed.kind(), std::io::ErrorKind::BrokenPipe);
        assert_eq!(shared.input_queued_bytes.load(Ordering::Acquire), 0);
        assert_eq!(shared.queued_inputs.load(Ordering::Acquire), 0);
    }

    #[derive(Clone, Default)]
    struct Written(Arc<Mutex<Vec<u8>>>);

    impl Write for Written {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_child_that_stops_reading_its_input_never_starves_the_control_path() {
        let runtime = SessionRuntime::spawn(
            echo_shell_spec(80, 24),
            SessionGeneration::FIRST,
            Arc::new(|_| {}),
        )
        .expect("shell spawns");
        runtime
            .input(b"echo BLOCK_READY\r\n".to_vec())
            .expect("input accepted");
        wait_for_output(&runtime, "BLOCK_READY", 0);
        #[cfg(windows)]
        let hold = b"ping -n 6 127.0.0.1 >nul\r\n".to_vec();
        #[cfg(unix)]
        let hold = b"sleep 5\n".to_vec();
        runtime.input(hold).expect("the holding command starts");
        std::thread::sleep(Duration::from_millis(300));
        let chunk = vec![b' '; READ_CHUNK_BYTES];
        let mut slowest = Duration::ZERO;
        for _ in 0..(3 * MAX_INPUT_QUEUE_BYTES / READ_CHUNK_BYTES) {
            let started = Instant::now();
            match runtime.input(chunk.clone()) {
                Ok(_) => {}
                Err(RuntimeError::InputFull(reason)) => {
                    assert!(
                        reason.contains("input queue is full") || reason.contains("byte budget"),
                        "{reason}"
                    );
                }
                Err(other) => panic!("blocked input surfaced {other:?}"),
            }
            slowest = slowest.max(started.elapsed());
            assert!(
                runtime.resources().input_queued_bytes <= MAX_INPUT_QUEUE_BYTES,
                "US-012: queued input stays within its byte budget"
            );
        }
        assert!(
            slowest < Duration::from_secs(1),
            "US-007: input never blocks the runtime thread, slowest call {slowest:?}"
        );
        let started = Instant::now();
        let checkpoint = runtime.checkpoint().expect("the runtime still answers");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "US-007: a blocked writer leaves the control path responsive"
        );
        assert_eq!(checkpoint.generation, SessionGeneration::FIRST);
        assert!(runtime.is_live(), "refused input never ends the session");
        let report = runtime.stop().expect("stop answers");
        assert!(report.exit.is_some(), "the stop confirms the child exit");
        assert_eq!(report.descendants_unresolved, 0);
    }

    #[test]
    fn a_child_wait_failure_stays_unverified_without_a_fabricated_exit() {
        let mut spec = echo_shell_spec(80, 24);
        spec.env
            .insert("PANEFLOW_TEST_WAIT_FAILURE".into(), "1".into());
        let launched = SessionRuntime::launch(spec, SessionGeneration::FIRST, Arc::new(|_| {}))
            .expect("the session thread starts")
            .wait(STARTUP_DEADLINE);
        let runtime = match launched {
            LaunchWait::Ready(runtime) | LaunchWait::Recovery(runtime) => runtime,
            LaunchWait::Failed(reason) => panic!("the shell must spawn: {reason}"),
            LaunchWait::Pending(_) => panic!("the shell must spawn within the startup deadline"),
        };
        assert!(wait_until(Duration::from_secs(5), || runtime
            .unverified()
            .is_some()));
        assert_eq!(runtime.exit(), None, "no exit code is fabricated");
        assert!(runtime.owns_process());
        let report = runtime.stop().expect("stop answers");
        assert_eq!(report.exit, None);
        assert!(report.unverified.is_some(), "{report:?}");
        assert!(!runtime.process().unwrap().is_provably_live());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_short_lived_descendant_is_discovered_within_a_second_of_its_output() {
        let mut spec = echo_shell_spec(80, 24);
        spec.args = vec![
            "-c".into(),
            "sleep 0.1; sleep 30 & echo descendant-born; sleep 2; kill $!; wait; sleep 1".into(),
        ];
        let runtime = SessionRuntime::spawn(spec, SessionGeneration::FIRST, Arc::new(|_| {}))
            .expect("shell spawns");
        wait_for_output(&runtime, "descendant-born", 0);
        let seen_at = Instant::now();
        assert!(
            wait_until(Duration::from_millis(1_000), || runtime
                .tracked_descendants()
                >= 1),
            "the descendant was not discovered within 1000 ms of its output"
        );
        assert!(seen_at.elapsed() < Duration::from_millis(1_000));
        let report = runtime.stop().expect("stop answers");
        assert_eq!(report.descendants_unresolved, 0, "{report:?}");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_descendant_started_just_before_the_root_exits_stays_owned_until_the_stop() {
        let mut spec = echo_shell_spec(80, 24);
        spec.args = vec![
            "-c".into(),
            "trap '' HUP; sleep 0.3; sleep 30 & exit 0".into(),
        ];
        let runtime = SessionRuntime::spawn(spec, SessionGeneration::FIRST, Arc::new(|_| {}))
            .expect("shell spawns");
        let root = runtime.process().unwrap();
        assert!(wait_until(Duration::from_secs(5), || runtime
            .exit()
            .is_some()));
        assert!(!root.is_provably_live());
        let survivors = || {
            let listing = std::process::Command::new("ps")
                .args(["-axo", "pid,ppid,pgid,stat,command"])
                .output()
                .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
                .unwrap_or_default();
            listing
                .lines()
                .filter(|line| line.contains("sleep 30"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(
            runtime.descendants_unresolved(),
            1,
            "the background child that outlived root pid {} is owned; processes:\n{}",
            root.pid,
            survivors()
        );
        assert!(runtime.unverified().is_some());
        assert!(runtime.owns_process());
        let report = runtime.stop().expect("stop answers");
        assert_eq!(report.descendants_unresolved, 0, "{report:?}");
        assert!(report.unverified.is_none(), "{report:?}");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_program_a_survivor_starts_after_the_shell_ended_is_counted_until_the_stop_ends_it() {
        let folder = tempfile::tempdir().unwrap();
        let at = folder.path().display();
        let mut spec = echo_shell_spec(80, 24);
        spec.args = vec![
            "-c".into(),
            format!(
                "trap '' HUP; set -m; \
                 (n=0; while [ ! -e '{at}/go' ] && [ $n -lt 1200 ]; do sleep 0.05; n=$((n+1)); done; \
                 sleep 60 & echo $! > '{at}/program.part'; mv '{at}/program.part' '{at}/program'; sleep 4) & \
                 exit 0"
            ),
        ];
        let runtime = SessionRuntime::spawn(spec, SessionGeneration::FIRST, Arc::new(|_| {}))
            .expect("shell spawns");
        assert!(wait_until(Duration::from_secs(10), || runtime
            .exit()
            .is_some()));
        assert!(
            runtime.descendants_unresolved() > 0,
            "the launcher is counted"
        );
        std::fs::write(folder.path().join("go"), "").unwrap();
        let named = folder.path().join("program");
        assert!(wait_until(Duration::from_secs(10), || named.exists()));
        let pid = std::fs::read_to_string(&named)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let program = ProcessIdentity::capture(pid);
        let forgotten = wait_until(Duration::from_secs(8), || {
            runtime.descendants_unresolved() == 0
        });
        let lived = program.is_provably_live();
        let report = runtime.stop().expect("stop answers");
        let ended = !program.is_provably_live();
        if !ended {
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        }
        assert!(lived, "the program outlives its launcher");
        assert!(!forgotten, "the program still runs and stays counted");
        assert!(ended, "the program ends with its session: {report:?}");
        assert_eq!(report.descendants_unresolved, 0, "{report:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_stop_kills_a_shell_that_ignores_the_polite_signals() {
        let mut spec = echo_shell_spec(80, 24);
        spec.args = vec![
            "-c".into(),
            "trap '' HUP TERM; echo STUBBORN; while :; do sleep 0.05; done".into(),
        ];
        let runtime = SessionRuntime::spawn(spec, SessionGeneration::FIRST, Arc::new(|_| {}))
            .expect("shell spawns");
        wait_for_output(&runtime, "STUBBORN", 0);
        let root = runtime.process().unwrap();
        let report = runtime.stop().expect("stop answers");
        assert_eq!(report.descendants_unresolved, 0, "{report:?}");
        assert!(!root.is_provably_live());
    }

    #[cfg(unix)]
    #[test]
    fn a_stop_never_runs_the_line_being_typed() {
        let folder = tempfile::tempdir().unwrap();
        let ran = folder.path().join("ran");
        let runtime = SessionRuntime::spawn(
            echo_shell_spec(80, 24),
            SessionGeneration::FIRST,
            Arc::new(|_| {}),
        )
        .expect("shell spawns");
        runtime.input(b"echo PRO''MPTED\r".to_vec()).unwrap();
        wait_for_output(&runtime, "PROMPTED", 0);
        let typed = format!("touch '{}'; : TYPED", ran.display());
        runtime.input(typed.into_bytes()).unwrap();
        wait_for_output(&runtime, "TYPED", 0);
        let report = runtime.stop().expect("stop answers");
        assert!(!ran.exists(), "the stop ran an unfinished line: {report:?}");
        let exit = report.exit.expect("the shell ended");
        assert!(exit.signal.is_some(), "{exit:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_stop_hangs_up_the_shell_so_that_it_keeps_its_history() {
        let folder = tempfile::tempdir().unwrap();
        let kept = folder.path().join("history");
        let mut spec = echo_shell_spec(80, 24);
        spec.args = vec![
            "-c".into(),
            format!(
                "trap '' TERM; trap 'echo kept > \"{}\"; exit 1' HUP; echo SHELL; while :; do sleep 0.01; done",
                kept.display()
            ),
        ];
        let runtime = SessionRuntime::spawn(spec, SessionGeneration::FIRST, Arc::new(|_| {}))
            .expect("shell spawns");
        wait_for_output(&runtime, "SHELL", 0);
        let report = runtime.stop().expect("stop answers");
        assert_eq!(
            std::fs::read_to_string(&kept).ok().as_deref(),
            Some("kept\n"),
            "{report:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_ends_well_when_stopped_is_told_as_stopped() {
        let mut spec = echo_shell_spec(80, 24);
        spec.args = vec![
            "-c".into(),
            "trap 'exit 0' HUP TERM; echo POLITE; while :; do sleep 0.02; done".into(),
        ];
        let runtime = SessionRuntime::spawn(spec, SessionGeneration::FIRST, Arc::new(|_| {}))
            .expect("shell spawns");
        wait_for_output(&runtime, "POLITE", 0);
        let exit = runtime.stop().expect("stop answers").exit.unwrap();
        assert!(exit.signal.is_some(), "{exit:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_killed_shell_reports_a_named_signal() {
        let mut spec = echo_shell_spec(80, 24);
        spec.args = vec!["-c".into(), "kill -KILL $$; sleep 30".into()];
        let runtime = SessionRuntime::spawn(spec, SessionGeneration::FIRST, Arc::new(|_| {}))
            .expect("shell spawns");
        assert!(wait_until(Duration::from_secs(10), || runtime
            .exit()
            .is_some()));
        let signal = runtime.exit().and_then(|exit| exit.signal);
        assert!(
            signal
                .as_deref()
                .is_some_and(|name| !name.is_empty() && !name.starts_with("Signal ")),
            "{signal:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_shells_keep_a_non_ascii_environment_and_folder() {
        let folder = tempfile::Builder::new()
            .prefix("paneflow shell \u{e9} ")
            .tempdir()
            .expect("a non-ASCII folder");
        let power_shell = [
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Console]::OutputEncoding=[Text.UTF8Encoding]::new(); Write-Output (Get-Location).Path; Write-Output \"[$env:PANEFLOW_MATRIX]\"; Write-Output SHELL_DONE",
        ];
        let command = [
            "/D",
            "/Q",
            "/C",
            "chcp 65001>nul & echo %CD% & echo [%PANEFLOW_MATRIX%] & echo SHELL_DONE",
        ];
        let bash = [
            "--noprofile",
            "--norc",
            "-lc",
            "printf '%s\\n[%s]\\nSHELL_DONE\\n' \"$PWD\" \"$PANEFLOW_MATRIX\"",
        ];
        for (shell, args) in [
            ("cmd.exe", &command[..]),
            ("powershell.exe", &power_shell),
            ("pwsh.exe", &power_shell),
            (r"C:\Program Files\Git\bin\bash.exe", &bash),
        ] {
            let mut spec = echo_shell_spec(200, 24);
            spec.shell = shell.to_string();
            spec.args = args.iter().map(|arg| arg.to_string()).collect();
            spec.cwd = folder.path().to_path_buf();
            spec.env
                .insert("PANEFLOW_MATRIX".into(), "matrix-\u{e9}\u{4e2d}".into());
            let runtime = SessionRuntime::spawn(spec, SessionGeneration::FIRST, Arc::new(|_| {}))
                .unwrap_or_else(|error| panic!("{shell} spawns: {error}"));
            let (_, output) = wait_for_output(&runtime, "SHELL_DONE", 0);
            let output = String::from_utf8_lossy(&output);
            assert!(
                output.contains("[matrix-\u{e9}\u{4e2d}]"),
                "{shell}: {output:?}"
            );
            assert!(
                output.contains("paneflow shell \u{e9} "),
                "{shell}: {output:?}"
            );
            runtime.stop().expect("stop answers");
        }
    }

    #[test]
    fn startup_wiring_failures_and_panics_retain_a_stoppable_owner() {
        for fault in ["PANEFLOW_TEST_WIRING_FAILURE", "PANEFLOW_TEST_WIRING_PANIC"] {
            let mut spec = echo_shell_spec(80, 24);
            spec.env.insert(fault.into(), "1".into());
            let launch =
                SessionRuntime::launch(spec, SessionGeneration::FIRST, Arc::new(|_| {})).unwrap();
            let LaunchWait::Recovery(runtime) = launch.wait(STARTUP_DEADLINE) else {
                panic!("wiring fault must retain the native child");
            };
            assert!(runtime.owns_process());
            let identity = runtime.process().unwrap();
            let report = runtime.stop();
            assert!(
                report.as_ref().is_ok_and(stop_is_confirmed),
                "{fault}: the retained owner never confirmed its stop: {report:?}"
            );
            assert!(!identity.is_provably_live());
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_stop_releases_an_unwired_pty_that_holds_unread_output() {
        let mut spec = echo_shell_spec(80, 24);
        spec.args = vec!["-c".into(), "printf unread; exec sleep 30".into()];
        spec.env
            .insert("PANEFLOW_TEST_WIRING_FAILURE".into(), "1".into());
        let launch =
            SessionRuntime::launch(spec, SessionGeneration::FIRST, Arc::new(|_| {})).unwrap();
        let LaunchWait::Recovery(runtime) = launch.wait(STARTUP_DEADLINE) else {
            panic!("wiring fault must retain the native child");
        };
        let identity = runtime.process().unwrap();
        assert!(wait_until(Duration::from_secs(10), || {
            crate::process::process_argv(identity.pid)
                .is_some_and(|argv| argv.first().is_some_and(|program| program == "sleep"))
        }));
        let report = runtime.stop();
        assert!(
            report.as_ref().is_ok_and(stop_is_confirmed),
            "the stop left the root blocked on its unread PTY output: {report:?}"
        );
        assert!(!identity.is_provably_live());
    }

    #[test]
    fn a_startup_deadline_then_cancellation_retains_the_late_child() {
        let mut spec = echo_shell_spec(80, 24);
        spec.env
            .insert("PANEFLOW_TEST_SPAWN_DELAY_MS".into(), "100".into());
        let launch =
            SessionRuntime::launch(spec, SessionGeneration::FIRST, Arc::new(|_| {})).unwrap();
        let LaunchWait::Pending(launch) = launch.wait(Duration::from_millis(10)) else {
            panic!("spawn must remain pending after its caller deadline");
        };
        launch.cancel();
        let LaunchWait::Recovery(runtime) = launch.wait(STARTUP_DEADLINE) else {
            panic!("late child must transfer to recovery");
        };
        let identity = runtime.process().unwrap();
        assert!(stop_is_confirmed(&runtime.stop().unwrap()));
        assert!(!identity.is_provably_live());
    }

    pub(super) struct SentInput(pub(super) Receiver<PtyInput>);

    impl SentInput {
        pub(super) fn try_iter(&self) -> impl Iterator<Item = Vec<u8>> + '_ {
            self.0.try_iter().map(|input| input.bytes)
        }

        pub(super) fn try_recv(&self) -> Result<Vec<u8>, std::sync::mpsc::TryRecvError> {
            self.0.try_recv().map(|input| input.bytes)
        }
    }

    struct Replies {
        sent: SentInput,
        _console_input: Option<Sender<PtyInput>>,
    }

    impl std::ops::Deref for Replies {
        type Target = SentInput;

        fn deref(&self) -> &Self::Target {
            &self.sent
        }
    }

    fn status_session() -> (Session, Receiver<Message>, Replies) {
        status_session_observed(Arc::new(|_| {}))
    }

    fn status_session_observed(observer: RuntimeObserver) -> (Session, Receiver<Message>, Replies) {
        let mut spec = echo_shell_spec(80, 24);
        #[cfg(unix)]
        {
            spec.args = vec!["-c".into(), "exit 0".into()];
        }
        #[cfg(windows)]
        {
            spec.args.extend(["/C".into(), "exit 0".into()]);
        }
        let (tx, messages) = sync_channel(64);
        let shared = Shared::new(MAX_OUTPUT_TAIL_BYTES);
        let mut session = start(
            spec,
            SessionGeneration::FIRST,
            tx,
            Weak::new(),
            &shared,
            observer,
        )
        .expect("session starts");
        let (writer, sent) = channel();
        let replies = Replies {
            sent: SentInput(sent),
            _console_input: session.writer.replace(writer),
        };
        (session, messages, replies)
    }

    impl Session {
        fn feed(&mut self, output: &[u8]) {
            let mut rest = output;
            loop {
                while !self.take_read_image() {
                    std::thread::yield_now();
                }
                rest = &rest[self.feed_some(rest)..];
                if rest.is_empty() && self.image_read.is_none() {
                    return;
                }
            }
        }

        fn records(&self) -> std::cell::Ref<'_, ghostty::program_status::ProgramStatusRecords> {
            self.terminal.as_ref().expect("terminal").program_status()
        }
    }

    fn scanned_status(session: &mut Session) -> Option<(ghostty::ProgramStatusState, String)> {
        session
            .viewport_scan()
            .expect("scan")
            .program_status
            .map(|report| (report.state, report.id))
    }

    const SHOWN_IMAGE: u32 = 7;

    fn base64_of(bytes: &[u8]) -> String {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    fn image_command(control: &str, payload: &[u8]) -> Vec<u8> {
        format!("\x1b_G{control};{}\x1b\\", base64_of(payload)).into_bytes()
    }

    fn named_image(control: &str, path: &std::path::Path) -> Vec<u8> {
        image_command(control, crate::image_file::tests::path_bytes(path))
    }

    fn red_pixels() -> Vec<u8> {
        [255, 0, 0].repeat(16 * 32)
    }

    type ShownImage = (u32, u32, u32, Vec<u8>, (u32, u32), Option<(i32, i32)>);

    fn shown_images(terminal: &ghostty::DisplayTerminal) -> Vec<ShownImage> {
        let graphics = terminal.kitty_graphics().unwrap().unwrap();
        let mut placements = graphics.placements().unwrap();
        let mut shown = Vec::new();
        while placements.advance() {
            let image = graphics.image(placements.image_id().unwrap()).unwrap();
            let info = image.info().unwrap();
            let place = placements.render_info(&image).unwrap();
            let pixels = image.pixels().unwrap().unwrap();
            let channels = info.format.bytes_per_pixel().unwrap();
            let rgb = pixels
                .chunks_exact(channels)
                .flat_map(|pixel| &pixel[..3])
                .copied()
                .collect();
            shown.push((
                info.id,
                info.width,
                info.height,
                rgb,
                (place.pixel_width, place.pixel_height),
                place.viewport,
            ));
        }
        shown.sort();
        shown
    }

    fn window_on(checkpoint: &Checkpoint) -> ghostty::DisplayTerminal {
        crate::data_stream::restore_snapshot(
            &checkpoint.snapshot,
            CellSize {
                width: 9,
                height: 18,
            },
            1000,
            ghostty::TerminalAppearance::default(),
        )
        .expect("window opens")
    }

    fn receive(session: &mut Session, output: Vec<u8>) -> usize {
        let (tx, _rx) = sync_channel(64);
        assert!(session.shared.inbox.push(output, &tx));
        let mut turns = 1;
        loop {
            let more = session.drain_inbox();
            if session.image_read.is_some() {
                std::thread::yield_now();
            } else if more {
                turns += 1;
            } else {
                return turns;
            }
        }
    }

    fn streamed(session: &Session, from: u64) -> Vec<u8> {
        session.shared.stream.read(from, usize::MAX).unwrap().data
    }

    #[test]
    fn an_image_reaches_every_window_however_the_program_sends_it() {
        let folder = tempfile::tempdir().unwrap();
        let png = crate::image_file::tests::png();
        let png_path = folder.path().join("shown.png");
        let temporary = |name: &str, bytes: &[u8]| {
            let path = folder.path().join(format!("tty-graphics-protocol-{name}"));
            std::fs::write(&path, bytes).unwrap();
            path
        };
        std::fs::write(&png_path, &png).unwrap();
        let pixels = red_pixels();
        let sent = [
            (
                "direct pixels",
                image_command("a=T,f=24,s=16,v=32,i=7", &pixels),
            ),
            ("direct PNG", image_command("a=T,f=100,i=7", &png)),
            (
                "direct chunks",
                [
                    image_command("a=T,f=24,s=16,v=32,i=7,m=1", &pixels[..600]),
                    image_command("m=1", &pixels[600..900]),
                    image_command("m=0", &pixels[900..]),
                ]
                .concat(),
            ),
            ("file", named_image("a=T,f=100,t=f,i=7", &png_path)),
            (
                "temporary pixels",
                named_image(
                    "a=T,t=t,f=24,s=16,v=32,S=1536,i=7",
                    &temporary("pixels", &pixels),
                ),
            ),
            (
                "temporary PNG",
                named_image("a=T,f=100,t=t,i=7", &temporary("png", &png)),
            ),
            #[cfg(unix)]
            (
                "shared pixels",
                image_command(
                    "a=T,t=s,f=24,s=16,v=32,i=7",
                    crate::image_file::tests::shared_memory(&pixels).as_bytes(),
                ),
            ),
        ];
        for (name, command) in sent {
            let (mut session, _messages, replies) = status_session();
            session.image_sources =
                Arc::new(ImageSources::everywhere(vec![folder.path().to_path_buf()]));
            let mut early = window_on(&session.capture().unwrap());
            session.feed(b"ab");
            session.feed(&command);
            session.feed(b"cd");

            let server = shown_images(session.terminal.as_ref().unwrap());
            assert_eq!(server.len(), 1, "{name}");
            assert_eq!(
                (server[0].0, server[0].1, server[0].2, &server[0].3),
                (SHOWN_IMAGE, 16, 32, &pixels),
                "{name}"
            );
            assert_eq!(server[0].5, Some((2, 0)), "{name}");
            early.feed(&streamed(&session, 0)).unwrap();
            let mut late = window_on(&session.capture().unwrap());
            let cursor = session
                .terminal
                .as_mut()
                .unwrap()
                .snapshot()
                .unwrap()
                .cursor
                .point;
            for window in [&mut early, &mut late] {
                assert_eq!(shown_images(window), server, "{name}");
                assert_eq!(window.snapshot().unwrap().cursor.point, cursor, "{name}");
            }
            assert_eq!(
                replies.try_iter().collect::<Vec<_>>(),
                [b"\x1b_Gi=7;OK\x1b\\".to_vec()],
                "{name}"
            );

            let before = session.shared.stream.end_offset();
            session.feed(b"\x1b_Ga=d,d=I,i=7\x1b\\");
            let deletion = streamed(&session, before);
            let after = window_on(&session.capture().unwrap());
            for window in [&mut early, &mut late] {
                window.feed(&deletion).unwrap();
                assert!(shown_images(window).is_empty(), "{name}");
            }
            assert!(shown_images(&after).is_empty(), "{name}");
            let usage = session.terminal.as_ref().unwrap().memory_usage().unwrap();
            assert_eq!(usage.primary_image_bytes, 0, "{name}");
        }
        assert!(png_path.exists(), "a file that is not temporary stays");
        assert_eq!(
            std::fs::read_dir(folder.path()).unwrap().count(),
            1,
            "temporary files are taken"
        );
    }

    #[test]
    fn an_image_named_by_a_file_survives_any_cut_and_a_window_opened_there() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("shown.png");
        std::fs::write(&path, crate::image_file::tests::png()).unwrap();
        let command = [
            image_command("a=t,f=24,s=16,v=32,i=3,m=1", b"red"),
            b"a".to_vec(),
            named_image("a=T,f=100,t=f,i=7", &path),
            b"b\x1bXstring\x1b\\\x1b_other\x1b\\".to_vec(),
        ]
        .concat();
        for cut in (0..=command.len()).step_by(3) {
            let (mut session, _messages, _replies) = status_session();
            session.feed(&command[..cut]);
            let checkpoint = session.capture().unwrap();
            let mut window = window_on(&checkpoint);
            session.feed(&command[cut..]);
            window.feed(&streamed(&session, checkpoint.offset)).unwrap();
            let shown = shown_images(session.terminal.as_ref().unwrap());
            assert_eq!(shown.len(), 1, "cut at {cut}");
            assert_eq!(shown_images(&window), shown, "cut at {cut}");
            let text = |terminal: &mut ghostty::DisplayTerminal| {
                terminal
                    .format(ghostty::FormatterOptions::plain_text())
                    .unwrap()
            };
            let server = text(session.terminal.as_mut().unwrap());
            assert!(!server.contains(['G', ';']), "cut at {cut}: {server}");
            assert_eq!(text(&mut window), server, "cut at {cut}");
        }
    }

    #[test]
    fn a_file_that_cannot_be_shown_is_answered_like_any_other_failure() {
        let folder = tempfile::tempdir().unwrap();
        let png_path = folder.path().join("shown.png");
        let secret = folder.path().join("secret.txt");
        std::fs::write(&png_path, crate::image_file::tests::png()).unwrap();
        std::fs::write(&secret, red_pixels()).unwrap();
        let (mut session, _messages, replies) = status_session();
        let mut answer = |command: Vec<u8>| {
            session.feed(&command);
            replies
                .try_iter()
                .map(|reply| String::from_utf8(reply).unwrap())
                .collect::<Vec<_>>()
        };
        let invalid = "\x1b_Gi=7;EINVAL: invalid data\x1b\\";
        assert_eq!(
            answer(named_image("a=q,f=100,t=f,i=7", &png_path)),
            ["\x1b_Gi=7;OK\x1b\\"]
        );
        for control in [
            "a=q,f=24,s=16,v=32,t=f,i=7",
            "a=T,f=24,s=16,v=32,t=f,i=7",
            "a=T,f=100,t=f,i=7",
            "a=T,f=100,t=t,i=7",
        ] {
            assert_eq!(
                answer(named_image(control, &secret)),
                [invalid],
                "{control}"
            );
        }
        assert!(answer(named_image("a=T,f=100,t=f,i=7,q=2", &secret)).is_empty());
        let shared = if cfg!(windows) {
            "\x1b_Gi=7;EINVAL: unsupported medium\x1b\\"
        } else {
            invalid
        };
        assert_eq!(
            answer(image_command(
                "a=T,f=24,s=1,v=1,t=s,i=7",
                b"/paneflow-absent"
            )),
            [shared]
        );
        assert!(shown_images(session.terminal.as_ref().unwrap()).is_empty());
        assert!(
            !streamed(&session, 0)
                .windows(8)
                .any(|part| part == b"/wAA/wAA")
        );
        assert!(secret.exists());

        session.image_sources = Arc::new(ImageSources::only_in(vec![folder.path().join("own")]));
        session.feed(&named_image("a=T,f=100,t=f,i=7", &png_path));
        assert!(shown_images(session.terminal.as_ref().unwrap()).is_empty());
    }

    #[test]
    fn the_images_of_a_terminal_stay_within_their_limit() {
        let (mut session, _messages, replies) = status_session();
        let side = 1024;
        let pixels = |value: u8| vec![value; side * side * 4];
        for id in 1..=12 {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("tty-graphics-protocol-large");
            std::fs::write(&path, pixels(id)).unwrap();
            let control = format!("a=t,q=1,t=t,f=32,s={side},v={side},i={id}");
            receive(&mut session, named_image(&control, &path));
        }
        let kept = |terminal: &ghostty::DisplayTerminal| {
            let graphics = terminal.kitty_graphics().unwrap().unwrap();
            (1..=12)
                .filter(|id| graphics.image(*id).is_some())
                .collect::<Vec<_>>()
        };
        let terminal = session.terminal.as_ref().unwrap();
        assert_eq!(kept(terminal), [5, 6, 7, 8, 9, 10, 11, 12]);
        let usage = terminal.memory_usage().unwrap();
        assert_eq!(usage.primary_image_bytes, IMAGE_BYTES as u64);
        let window = window_on(&session.capture().unwrap());
        assert_eq!(kept(&window), [5, 6, 7, 8, 9, 10, 11, 12]);
        let answers = String::from_utf8(replies.try_iter().flatten().collect()).unwrap();
        assert!(!answers.contains("\x1b_G"), "{answers:?}");

        let chunk = image_command("m=1", &vec![0; 3 * 1024 * 1024]);
        session.feed(&image_command("a=t,f=32,s=9000,v=9000,i=20,m=1", b"start"));
        for _ in 0..40 {
            session.feed(&chunk);
        }
        let snapshot = session.capture().unwrap().snapshot.len();
        assert!(snapshot < 2 * IMAGE_BYTES + 8 * 1024 * 1024, "{snapshot}");
        assert!(session.shared.stream.end_offset() < 100 * 1024 * 1024);
        session.feed(&image_command("m=0", b"end"));
        assert_eq!(
            replies.try_iter().collect::<Vec<_>>(),
            [b"\x1b_Gi=20;EINVAL: invalid data\x1b\\".to_vec()]
        );
        session.feed(&image_command("a=T,f=24,s=16,v=32,i=7", &red_pixels()));
        assert_eq!(shown_images(session.terminal.as_ref().unwrap()).len(), 1);
    }

    #[test]
    fn uploads_left_unfinished_on_both_screens_stay_within_their_limit() {
        let (mut session, _messages, _replies) = status_session();
        let start = image_command("a=t,f=32,s=9000,v=9000,i=20,m=1", b"start");
        let chunk = image_command("m=1", &vec![0; 3 * 1024 * 1024]);
        let whole = image_command("a=t,f=24,s=1,v=1,i=21", &[0; 3]);
        session.feed(&start);
        for _ in 0..15 {
            session.feed(&chunk);
            session.feed(b"\x1b[?47h");
            session.feed(&whole);
            session.feed(b"\x1b[?47l");
        }
        session.feed(b"\x1b[?47h");
        session.feed(&start);
        for _ in 0..15 {
            session.feed(&chunk);
        }
        let snapshot = session.capture().unwrap().snapshot;
        let most = 2 * IMAGE_BYTES + 1024 * 1024;
        assert!(
            (2 * IMAGE_BYTES - 1024 * 1024..most).contains(&snapshot.len()),
            "{}",
            snapshot.len()
        );
        session.feed(&image_command("m=0", b"end"));
        session.feed(&image_command("a=T,f=24,s=16,v=32,i=7", &red_pixels()));
        assert_eq!(shown_images(session.terminal.as_ref().unwrap()).len(), 1);
    }

    #[test]
    fn many_files_named_at_once_leave_room_for_commands_and_are_all_shown() {
        let folder = tempfile::tempdir().unwrap();
        let (mut session, _messages, replies) = status_session();
        session.image_sources =
            Arc::new(ImageSources::everywhere(vec![folder.path().to_path_buf()]));
        let bytes = 3000 * 3000 * 3;
        let commands: Vec<u8> = (1..=3)
            .flat_map(|id| {
                let path = folder.path().join(format!("tty-graphics-protocol-{id}"));
                std::fs::write(&path, vec![id; bytes]).unwrap();
                named_image(&format!("a=t,t=t,f=24,s=3000,v=3000,i={id}"), &path)
            })
            .collect();
        assert!(
            receive(&mut session, commands) > 1,
            "the session thread must come up for air"
        );
        let answers = String::from_utf8(replies.try_iter().flatten().collect()).unwrap();
        for id in 1..=3 {
            assert!(answers.contains(&format!("Gi={id};OK")), "{answers:?}");
        }
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
    }

    fn count_of_objects(terminal: &ghostty::DisplayTerminal) -> usize {
        let graphics = terminal.kitty_graphics().unwrap().unwrap();
        let mut placements = graphics.placements().unwrap();
        let mut count = 0;
        while placements.advance() {
            count += 1;
        }
        count
    }

    #[test]
    fn the_session_comes_up_for_air_after_each_image_it_reads_or_decodes() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        let png = crate::image_file::tests::png();
        std::fs::write(path("shown.png"), &png).unwrap();
        std::fs::File::create(path("large"))
            .and_then(|file| file.set_len(32 * 1024 * 1024))
            .unwrap();
        let cases = [
            (
                "not a PNG",
                named_image("a=T,f=100,t=f,i=7", &path("large")),
            ),
            ("PNG", named_image("a=T,f=100,t=f,i=7", &path("shown.png"))),
            (
                "query",
                named_image("a=q,f=100,t=f,i=7", &path("shown.png")),
            ),
            ("direct PNG", image_command("a=T,f=100,i=7", &png)),
            ("frame", image_command("a=f,i=7,f=24,s=1,v=1", &[0; 3])),
            ("composition", b"\x1b_Ga=c,i=7,r=1,c=1\x1b\\".to_vec()),
        ];
        for (name, command) in cases {
            let (mut session, _messages, _replies) = status_session();
            let turns = receive(&mut session, command.repeat(200));
            assert!(turns >= 200, "{name}: {turns} turns");
        }
    }

    #[test]
    fn a_file_that_never_ends_reading_holds_neither_commands_nor_the_output_forever() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("shown.png");
        std::fs::write(&path, crate::image_file::tests::png()).unwrap();
        let (mut session, _messages, _replies) = status_session();
        let (tx, _rx) = sync_channel(64);
        let mut output = named_image("a=T,f=100,t=f,i=7", &path);
        output.extend_from_slice(b"after");
        assert!(session.shared.inbox.push(output, &tx));
        session.drain_inbox();
        let (_never, image) = sync_channel(1);
        session.image_read = Some(ImageRead {
            image,
            give_up_at: Instant::now() + Duration::from_secs(3600),
        });

        assert!(!session.drain_inbox());
        let (reply, reset) = sync_channel(1);
        session.handle(Command::Reset(reply));
        assert_eq!(reset.recv().expect("reply"), Ok(()));
        session.image_read.as_mut().unwrap().give_up_at = Instant::now();
        session.advance();

        assert!(session.output_waits);
        while session.drain_inbox() {}
        assert_eq!(text(session.terminal.as_mut().unwrap()).unwrap(), "after");
        assert!(session.stuck_read.is_some());
        session.feed(&named_image("a=T,f=100,t=f,i=8", &path));
        assert_eq!(shown_images(session.terminal.as_ref().unwrap()), []);
    }

    #[test]
    fn the_last_output_of_a_program_is_drawn_in_turns_and_loses_its_images_past_the_deadline() {
        let png = crate::image_file::tests::png();
        for late in [false, true] {
            let (mut session, _messages, _replies) = status_session();
            session.exit = Some(ExitOutcome {
                code: 0,
                signal: None,
            });
            session.reader_eof = true;
            session.final_drain_budget = Duration::from_secs(if late { 0 } else { 3600 });
            let mut output = image_command("a=T,f=100,i=7,C=1", &png).repeat(50);
            output.extend_from_slice(b"after");
            let (tx, _rx) = sync_channel(64);
            assert!(session.shared.inbox.push(output, &tx));

            session.advance();

            if !late {
                assert!(!session.completed);
                let terminal = session.terminal.as_ref().unwrap();
                assert_eq!(shown_images(terminal).len(), 1);
            }
            let mut turns = 1;
            while !session.completed {
                assert!(session.next_deadline().is_some());
                session.advance();
                turns += 1;
            }
            assert_eq!(turns >= 50, !late, "{turns}");
            let shown = String::from_utf8_lossy(&streamed(&session, 0)).into_owned();
            assert!(shown.contains("after"));
            assert_eq!(shown.contains("a=T"), !late);
        }
    }

    #[test]
    fn countless_tiny_images_and_placements_stay_few_and_the_same_in_every_window() {
        let image = image_command("a=t,f=24,s=1,v=1,i=1", &[0; 3]);
        let shapes = [
            image_command("a=T,f=24,s=1,v=1,C=1", &[0; 3]),
            image_command("a=T,f=24,s=1,v=1,C=1,I=3", &[0; 3]),
            b"\x1b_Ga=p,i=1,C=1\x1b\\".to_vec(),
        ];
        for tiny in shapes {
            let (mut session, _messages, _replies) = status_session();
            let mut window = window_on(&session.capture().unwrap());
            let from = session.shared.stream.end_offset();
            let mut sent = 0;
            receive(&mut session, image.clone());
            for _ in 0..10 {
                receive(&mut session, tiny.repeat(1000));
                let now = session.shared.stream.end_offset();
                window.feed(&streamed(&session, from + sent)).unwrap();
                sent = now - from;
            }
            let terminal = session.terminal.as_ref().unwrap();
            let kept = count_of_objects(terminal);
            assert!((2000..=6144).contains(&kept), "{kept}");
            assert_eq!(shown_images(&window), shown_images(terminal));
            let opened = window_on(&session.capture().unwrap());
            assert_eq!(count_of_objects(&opened), kept);
        }
    }

    #[test]
    fn redrawing_never_costs_a_program_the_images_it_still_shows() {
        let numbered = image_command("a=t,f=24,s=16,v=32,i=1,q=2", &red_pixels());
        let unnumbered = image_command("a=T,f=24,s=16,v=32,q=2,C=1", &red_pixels());
        let line = b"\r\n";
        let page: Vec<u8> = (0..5)
            .flat_map(|_| [&line[..], &unnumbered].concat())
            .collect();
        let edit = image_command("a=f,i=1,r=1,f=24,s=1,v=1,q=2", &[0, 255, 0]);
        let place = b"\x1b_Ga=p,i=1,q=2,C=1\x1b\\".to_vec();
        let picture = [&unnumbered[..], b"\r\n\r\n\r\n"].concat();
        let cases = [
            (
                "placed again",
                numbered.clone(),
                [&b"\x1b[H\x1b_Ga=d,d=a,q=2\x1b\\"[..], &place].concat(),
                6000,
                1,
            ),
            (
                "scrolled away",
                numbered.clone(),
                [&b"\r\n"[..], &place].concat(),
                11000,
                1,
            ),
            ("edited", [&numbered[..], &place].concat(), edit, 6000, 1),
            (
                "page",
                numbered.repeat(3),
                [&b"\x1b[H\x1b_Ga=d,d=A,q=2\x1b\\"[..], &page].concat(),
                1100,
                5,
            ),
            ("long session", Vec::new(), picture, 5000, 7),
        ];
        for (name, first, redraw, times, visible) in cases {
            let (mut session, _messages, _replies) = status_session();
            let mut window = window_on(&session.capture().unwrap());
            let mut from = session.shared.stream.end_offset();
            session.feed(&first);
            for turn in 0..times {
                session.feed(&redraw);
                let is_checked = times < 2000
                    || turn % 64 == 0
                    || turn + 1 == times
                    || (5110..5125).contains(&turn);
                if turn < 100 || !is_checked {
                    continue;
                }
                window.feed(&streamed(&session, from)).unwrap();
                from = session.shared.stream.end_offset();
                let seen = |terminal: &ghostty::DisplayTerminal| {
                    let shown = shown_images(terminal);
                    shown.iter().filter(|image| image.5.is_some()).count()
                };
                let shown = seen(session.terminal.as_ref().unwrap());
                assert!(shown >= visible, "{name}: {shown} at redraw {turn}");
                assert_eq!(seen(&window), shown, "{name} at redraw {turn}");
            }
        }
    }

    #[test]
    fn a_full_screen_loses_what_scrolled_away_first_then_the_oldest() {
        let show = |id: u32| image_command(&format!("a=T,f=24,s=1,v=1,C=1,q=2,i={id}"), &[0; 3]);
        let (mut session, _messages, replies) = status_session();
        let away: Vec<u8> = (1..=2000).flat_map(show).collect();
        session.feed(&away);
        session.feed(&b"\r\n".repeat(60));
        let old: Vec<u8> = (3001..=3500).flat_map(show).collect();
        session.feed(&old);
        session.feed(&(5001..=5400).flat_map(show).collect::<Vec<_>>());
        for n in 0..3000 {
            session.feed(&show(10_000 + n));
        }
        let shown = shown_images(session.terminal.as_ref().unwrap());
        let has = |id| shown.iter().any(|image| image.0 == id);
        assert!(!has(1) && !has(2000) && !has(3001), "{}", shown.len());
        assert!(has(12_999) && has(11_500));
        session.feed(b"\x1b_Ga=p,i=12999\x1b\\");
        let answers = String::from_utf8(replies.try_iter().flatten().collect()).unwrap();
        assert_eq!(answers, "\x1b_Gi=12999;OK\x1b\\");
    }

    #[test]
    fn images_on_screen_outlive_newer_ones_that_are_not() {
        let send = |action: &str, ids: std::ops::RangeInclusive<u32>| -> Vec<u8> {
            ids.flat_map(|id| {
                image_command(&format!("a={action},f=24,s=1,v=1,C=1,q=2,i={id}"), &[0; 3])
            })
            .collect()
        };
        let (mut session, _messages, _replies) = status_session();
        session.feed(&send("T", 1..=500));
        session.feed(&send("t", 1001..=7000));
        assert_eq!(shown_images(session.terminal.as_ref().unwrap()).len(), 500);
    }

    #[test]
    fn countless_frames_and_failed_images_stay_bounded() {
        let (mut session, _messages, _replies) = status_session();
        session.feed(&image_command("a=T,f=24,s=1,v=1,i=1,q=2", &[0; 3]));
        let frame = image_command("a=f,i=1,f=24,s=1,v=1,q=2", &[0; 3]);
        let uncounted = image_command("a=f,i=1,f=24,s=1,v=1,q=2,m=1", b"!");
        let failed = image_command("a=T,f=24,s=9,v=9,q=2", &[0; 3]);
        for _ in 0..5500 {
            session.feed(&frame);
            session.feed(&uncounted);
            session.feed(&failed);
        }
        let usage = session.terminal.as_ref().unwrap().memory_usage().unwrap();
        assert!(usage.primary_image_bytes > 4 * 3000);
        assert!(
            usage.primary_image_bytes < 4 * 5500,
            "{}",
            usage.primary_image_bytes
        );
        assert_eq!(shown_images(session.terminal.as_ref().unwrap()).len(), 1);
        session.capture().unwrap();
    }

    #[test]
    fn a_reset_in_the_middle_of_an_image_prints_nothing() {
        for control in ["a=T,f=100,t=f,i=7", "a=T,f=24,s=16,v=32,i=7"] {
            let (mut session, _messages, _replies) = status_session();
            let command = image_command(control, &red_pixels());
            for cut in [3, 10, 200] {
                session.feed(&command[..cut]);
                session.ground_op(GroundOp::Reset).unwrap();
                session.feed(&command[cut..]);
                session.feed(b"after");
                let screen = text(session.terminal.as_mut().unwrap()).unwrap();
                assert_eq!(screen, "after", "{control} cut at {cut}");
                session.ground_op(GroundOp::Reset).unwrap();
            }
        }
    }

    #[test]
    fn a_program_status_query_reaches_the_pty_exactly_once() {
        let (mut session, _messages, replies) = status_session();

        session.feed(b"\x1b]7501;?\x1b\\");

        assert_eq!(
            replies.try_iter().collect::<Vec<_>>(),
            [b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\".to_vec()]
        );
    }

    fn scanned_capability(session: &mut Session) -> bool {
        session
            .viewport_scan()
            .expect("scan")
            .program_status_capable
    }

    #[test]
    fn the_only_reply_to_a_support_query_is_recognized_and_marks_the_session_capable() {
        let (mut session, _messages, replies) = status_session();
        assert!(!scanned_capability(&mut session));

        session.feed(b"\x1b]7501;?\x1b\\");

        let answers: Vec<Vec<u8>> = replies.try_iter().collect();
        assert_eq!(answers.len(), 1, "{answers:?}");
        assert!(answers[0].starts_with(b"\x1b]7501;?:states="));
        assert!(scanned_capability(&mut session));
    }

    #[test]
    fn text_that_mentions_7501_outside_an_osc_is_never_answered() {
        let (mut session, _messages, replies) = status_session();

        session.feed(b"echo 7501\r\n7501;?\r\n]7501;?\r\n\x1b]7502;?\x1b\\");

        assert_eq!(
            replies.try_iter().collect::<Vec<_>>(),
            Vec::<Vec<u8>>::new()
        );
        assert!(!scanned_capability(&mut session));
    }

    #[test]
    fn a_first_record_marks_the_session_capable_without_a_query() {
        let (mut session, _messages, replies) = status_session();

        session.feed(b"\x1b]7501;state=working\x1b\\");

        assert!(replies.try_iter().next().is_none());
        assert!(scanned_capability(&mut session));
    }

    #[test]
    fn the_capability_survives_emptied_records_and_ends_with_the_program() {
        let (mut session, _messages, _replies) = status_session();
        session.feed(b"\x1b]7501;?\x1b\\\x1b]7501;state=working\x1b\\");

        session.feed(b"\x1bc");
        assert!(session.records().is_empty());
        assert!(scanned_capability(&mut session), "RIS keeps the capability");

        session.feed(b"\x1b]7501;state=working\x1b\\");
        let (reply, reset) = sync_channel(1);
        session.handle(Command::Reset(reply));
        assert_eq!(reset.recv().expect("reply"), Ok(()));
        assert!(session.records().is_empty());
        assert!(scanned_capability(&mut session), "a manual reset keeps it");

        session.feed(b"\x1b[H\x1b[2J\x1b[3J\x1b]7501;state=clear\x1b\\");
        assert!(scanned_capability(&mut session), "clear keeps it");

        session.feed(b"\x1b]133;A\x1b\\");
        assert!(
            !scanned_capability(&mut session),
            "the shell prompt ends the program that answered"
        );

        session.feed(b"\x1b]7501;?\x1b\\");
        assert!(
            scanned_capability(&mut session),
            "the next agent's own query"
        );
    }

    #[test]
    fn a_working_or_blocked_record_without_a_percentage_is_indeterminate() {
        let (mut session, _messages, _replies) = status_session();

        for (sequence, state) in [
            (
                &b"\x1b]7501;state=working\x1b\\"[..],
                ghostty::ProgramStatusState::Working,
            ),
            (
                &b"\x1b]7501;state=blocked:kind=question\x1b\\"[..],
                ghostty::ProgramStatusState::Blocked,
            ),
        ] {
            session.feed(sequence);
            let status = session
                .viewport_scan()
                .expect("scan")
                .program_status
                .expect("root record");
            assert_eq!(status.state, state);
            assert_eq!(status.progress, None);
        }
    }

    #[test]
    fn the_viewport_scan_carries_the_root_program_status_record() {
        let (mut session, _messages, _replies) = status_session();

        session.feed(b"\x1b]7501;state=working:id=job\x1b\\");
        assert_eq!(
            scanned_status(&mut session),
            Some((ghostty::ProgramStatusState::Working, "job".into()))
        );

        session.feed(b"\x1b]7501;state=blocked:kind=question:msg=T2s/\x1b\\");
        let scan = session.viewport_scan().expect("scan");
        let status = scan.program_status.expect("root record");
        assert_eq!(status.state, ghostty::ProgramStatusState::Blocked);
        assert_eq!(status.id, "");
        assert_eq!(status.message, "Ok?");
        assert_eq!(status.kind, Some(ghostty::ProgramStatusKind::Question));
    }

    const EVERY_DECLARED_STATE: &[u8] = b"\x1b]7501;state=working:id=a\x1b\\\x1b]7501;state=blocked:id=b\x1b\\\x1b]7501;state=idle:id=c\x1b\\\x1b]7501;state=done:id=d\x1b\\\x1b]7501;state=error:id=e\x1b\\";

    fn record_states(session: &Session) -> Vec<(String, ghostty::ProgramStatusState)> {
        let mut states: Vec<_> = session
            .records()
            .reports()
            .map(|report| (report.id.clone(), report.state))
            .collect();
        states.sort_by(|left, right| left.0.cmp(&right.0));
        states
    }

    fn deliver(session: &mut Session, bytes: &[u8], origin: InputOrigin) {
        let (reply, accepted) = sync_channel(1);
        session.handle(Command::Input(
            bytes.to_vec(),
            origin,
            Aim::default(),
            reply,
        ));
        assert_eq!(accepted.recv().expect("reply"), Ok(bytes.len()));
    }

    fn finished_states() -> Vec<(String, ghostty::ProgramStatusState)> {
        vec![
            ("c".into(), ghostty::ProgramStatusState::Idle),
            ("d".into(), ghostty::ProgramStatusState::Done),
            ("e".into(), ghostty::ProgramStatusState::Error),
        ]
    }

    #[test]
    fn a_program_exit_releases_working_and_blocked_but_keeps_idle_done_and_error() {
        let (mut session, _messages, _replies) = status_session();
        session.feed(EVERY_DECLARED_STATE);
        assert_eq!(session.records().len(), 5);

        session.record_exit(ExitOutcome {
            code: 0,
            signal: None,
        });

        assert_eq!(record_states(&session), finished_states());
    }

    #[test]
    fn a_prompt_start_releases_working_and_blocked_but_keeps_idle_done_and_error() {
        let (mut session, _messages, _replies) = status_session();
        session.feed(EVERY_DECLARED_STATE);

        session.feed(b"\x1b]133;A\x1b\\");

        assert_eq!(record_states(&session), finished_states());
        session.feed(b"\x1b]133;A\x1b\\");
        assert_eq!(
            record_states(&session),
            finished_states(),
            "idle, done and error outlive every later prompt"
        );
    }

    #[test]
    fn a_typed_keystroke_leaves_every_record_unchanged() {
        let (mut session, _messages, replies) = status_session();
        session.feed(EVERY_DECLARED_STATE);
        let before = record_states(&session);

        deliver(&mut session, b"l", InputOrigin::Typed);

        assert_eq!(record_states(&session), before);
        assert_eq!(before.len(), 5);
        assert_eq!(replies.try_iter().collect::<Vec<_>>(), [b"l".to_vec()]);
    }

    #[test]
    fn program_input_and_focus_reports_never_mark_a_record_as_seen() {
        let (mut session, _messages, _replies) = status_session();
        session.feed(b"\x1b]7501;state=done\x1b\\\x1b]7501;state=error:id=e\x1b\\");

        deliver(&mut session, b"send\r", InputOrigin::Program);
        deliver(&mut session, b"\x1b[I", InputOrigin::Typed);

        assert_eq!(
            record_states(&session),
            vec![
                ("".into(), ghostty::ProgramStatusState::Done),
                ("e".into(), ghostty::ProgramStatusState::Error),
            ]
        );
    }

    #[test]
    fn clearing_the_empty_id_removes_a_done_record_without_any_keystroke() {
        let (mut session, _messages, _replies) = status_session();
        session.feed(b"\x1b]7501;state=done:id=build\x1b\\\x1b]7501;state=clear\x1b\\");

        assert!(session.records().is_empty());
        assert_eq!(scanned_status(&mut session), None);
    }

    const TITLED_WORKING_PROGRAM: &[u8] =
        b"\x1b]2;vim notes.md\x07\x1b]9;4;3\x07\x1b]7501;state=working\x1b\\";

    type OwnedTitles = Arc<Mutex<Vec<(String, Option<crate::pane_facts::ProcessRef>)>>>;

    fn observed_owned_titles() -> (RuntimeObserver, OwnedTitles) {
        let titles: OwnedTitles = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&titles);
        let observer: RuntimeObserver = Arc::new(move |notice| {
            if let RuntimeNotice::Title(title, owner) = notice {
                sink.lock().unwrap().push((title, owner));
            }
        });
        (observer, titles)
    }

    #[test]
    fn a_title_of_only_format_characters_is_reported_empty() {
        let (observer, titles) = observed_owned_titles();
        let (mut session, _messages, _replies) = status_session_observed(observer);

        session.feed("\x1b]2;\u{200D}\u{2060}\u{FEFF}\x07".as_bytes());

        assert_eq!(
            titles
                .lock()
                .unwrap()
                .last()
                .map(|(title, _)| title.clone()),
            Some(String::new())
        );
        assert_eq!(
            session.viewport_scan().expect("scan").title.as_deref(),
            Some("")
        );
    }

    #[test]
    fn a_title_whose_foreground_process_cannot_be_read_carries_no_owner() {
        let (observer, titles) = observed_owned_titles();
        let (mut session, _messages, _replies) = status_session_observed(observer);
        session.record_exit(ExitOutcome {
            code: 0,
            signal: None,
        });

        session.feed(b"\x1b]2;left behind\x07\x1b]7501;state=done\x1b\\");

        assert_eq!(
            titles.lock().unwrap().last().cloned(),
            Some(("left behind".to_string(), None))
        );
        let scan = session.viewport_scan().expect("scan");
        assert_eq!(scan.title_owner, None);
        assert_eq!(scan.foreground, None);
        assert_eq!(scan.program_records.len(), 1);
        assert_eq!(scan.program_records[0].owner_pid, None);
    }

    fn observed_titles() -> (RuntimeObserver, Arc<Mutex<Vec<String>>>) {
        let titles = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&titles);
        let observer: RuntimeObserver = Arc::new(move |notice| {
            if let RuntimeNotice::Title(title, _) = notice {
                sink.lock().unwrap().push(title);
            }
        });
        (observer, titles)
    }

    fn assert_reset_to_defaults(session: &mut Session, titles: &Mutex<Vec<String>>) {
        let scan = session.viewport_scan().expect("scan");
        assert_eq!(session.progress, None);
        assert_eq!(scan.progress, None);
        assert_eq!(scan.program_status, None);
        assert_eq!(scan.title, None);
        assert!(session.records().is_empty());
        assert_eq!(
            titles.lock().unwrap().as_slice(),
            ["vim notes.md".to_string(), String::new()],
            "the reset publishes one empty title so the pane falls back to its default name"
        );
    }

    #[test]
    fn a_program_reset_empties_records_progress_and_title() {
        let (observer, titles) = observed_titles();
        let (mut session, _messages, _replies) = status_session_observed(observer);
        session.feed(TITLED_WORKING_PROGRAM);
        let scan = session.viewport_scan().expect("scan");
        assert_eq!(session.progress, Some("indeterminate"));
        assert_eq!(scan.progress, None, "OSC 9;4 stops once OSC 7501 arrived");
        assert_eq!(scan.title.as_deref(), Some("vim notes.md"));
        assert!(scan.program_status.is_some());

        session.feed(b"\x1bc");

        assert_reset_to_defaults(&mut session, &titles);
    }

    #[test]
    fn a_manual_reset_empties_records_progress_and_title_like_a_program_reset() {
        let (observer, titles) = observed_titles();
        let (mut session, _messages, _replies) = status_session_observed(observer);
        session.feed(TITLED_WORKING_PROGRAM);
        assert!(session.records().current().is_some());

        let (reply, reset) = sync_channel(1);
        session.handle(Command::Reset(reply));

        assert_eq!(reset.recv().expect("reply"), Ok(()));
        assert_reset_to_defaults(&mut session, &titles);
    }

    #[test]
    fn a_reset_keeps_the_known_working_directory() {
        let directories = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&directories);
        let observer: RuntimeObserver = Arc::new(move |notice| {
            if let RuntimeNotice::WorkingDirectory(cwd, _) = notice {
                sink.lock().unwrap().push(cwd);
            }
        });
        let (mut session, _messages, _replies) = status_session_observed(observer);
        session.feed(b"\x1b]7;file://localhost/srv/build\x07");
        let known = directories.lock().unwrap().clone();
        assert_eq!(known.len(), 1);

        session.feed(b"\x1bc");
        let (reply, reset) = sync_channel(1);
        session.handle(Command::Reset(reply));

        assert_eq!(reset.recv().expect("reply"), Ok(()));
        assert_eq!(*directories.lock().unwrap(), known);
    }

    fn interleaved_status_reports() -> Vec<Vec<u8>> {
        let mut reports = Vec::new();
        let mut bytes = 0;
        let mut index = 0;
        while bytes < READ_CHUNK_BYTES - 64 {
            let report = match index % 6 {
                0 | 1 => format!("\x1b]7501;state=working:id=job{index}\x07"),
                2 => format!("\x1b]7501;state=done:id=job{}\x07", index - 2),
                3 => format!("\x1b]7501;state=clear:id=job{}\x07", index - 2),
                4 => format!("\x1b]7501;state=error:id=err{index}\x07"),
                _ => "\x1b]133;A\x07".to_string(),
            };
            bytes += report.len();
            reports.push(report.into_bytes());
            index += 1;
        }
        reports
    }

    #[test]
    fn one_read_chunk_of_reports_ends_in_the_state_of_one_report_at_a_time() {
        let reports = interleaved_status_reports();
        let chunk = reports.concat();
        assert!(chunk.len() <= READ_CHUNK_BYTES);
        let (mut burst, _messages, _replies) = status_session();
        let (mut paced, _paced_messages, _paced_replies) = status_session();

        burst.feed(&chunk);
        for report in &reports {
            paced.feed(report);
        }

        assert!(!burst.records().is_empty());
        assert_eq!(record_states(&burst), record_states(&paced));
        assert_eq!(burst.records().current(), paced.records().current());
    }

    fn flood_of_b() -> Vec<u8> {
        let message = "eHh4".repeat(500);
        let mut flood = Vec::new();
        while flood.len() < 2 * 256 * 1024 {
            flood.extend_from_slice(
                format!("\x1b]7501;state=working:id=b:msg={message}\x07").as_bytes(),
            );
        }
        flood.extend_from_slice(b"\x1b]7501;state=blocked:id=b:msg=TGFzdA==\x07");
        flood
    }

    #[test]
    fn done_and_error_survive_a_flood_of_another_id_in_one_write() {
        let (mut session, _messages, _replies) = status_session();
        session
            .feed(b"\x1b]9;4;1;40\x07\x1b]7501;state=done:id=a\x07\x1b]7501;state=error:id=e\x07");
        let progress = session.progress;
        assert!(progress.is_some());

        session.feed(&flood_of_b());

        assert_eq!(
            record_states(&session),
            vec![
                ("a".into(), ghostty::ProgramStatusState::Done),
                ("b".into(), ghostty::ProgramStatusState::Blocked),
                ("e".into(), ghostty::ProgramStatusState::Error),
            ]
        );
        assert_eq!(
            session.records().get("b").map(|b| b.message.clone()),
            Some("Last".to_string())
        );
        assert_eq!(
            session.progress, progress,
            "a flood never clears the progress"
        );

        session.feed(b"\x1bc");
        assert!(session.records().is_empty());
    }

    #[test]
    fn two_errors_between_two_scans_raise_the_error_count_by_two() {
        let (mut session, _messages, _replies) = status_session();
        let before = session.viewport_scan().expect("scan").program_errors;

        session.feed(b"\x1b]7501;state=error\x07\x1b]7501;state=error\x07");

        let scan = session.viewport_scan().expect("scan");
        assert_eq!(scan.program_errors, before + 2);
        assert_eq!(scan.program_finished, 0);
    }

    #[test]
    fn a_turn_between_two_scans_is_counted_once_as_finished() {
        let (mut session, _messages, _replies) = status_session();

        session.feed(b"\x1b]7501;state=working\x07\x1b]7501;state=done\x07");

        let scan = session.viewport_scan().expect("scan");
        assert_eq!((scan.program_turns, scan.program_finished), (1, 1));
    }

    fn scanned_progress(session: &mut Session) -> Option<&'static str> {
        session.viewport_scan().expect("scan").progress
    }

    #[test]
    fn progress_stops_after_a_status_report_until_a_full_reset() {
        let (mut session, _messages, _replies) = status_session();
        let reported = |session: &mut Session| {
            session
                .viewport_scan()
                .expect("scan")
                .program_status_reported
        };
        session.feed(b"\x1b]9;4;1;40\x07");
        assert!(scanned_progress(&mut session).is_some());
        assert!(!reported(&mut session));

        session.feed(b"\x1b]7501;state=working\x07\x1b]133;A\x07\x1b]9;4;1;40\x07");
        assert!(
            session.records().is_empty(),
            "the prompt cleared the record"
        );
        assert_eq!(scanned_progress(&mut session), None);
        assert!(reported(&mut session), "the desktop chip reads this latch");

        session.feed(b"\x1bc\x1b]9;4;1;40\x07");
        assert!(scanned_progress(&mut session).is_some());
        assert!(!reported(&mut session));
    }

    #[test]
    fn ten_thousand_distinct_status_ids_keep_the_host_bounded() {
        let (mut session, _messages, _replies) = status_session();
        let started = Instant::now();
        for index in 0..10_000 {
            session.feed(format!("\x1b]7501;state=working:id=job{index}\x1b\\").as_bytes());
        }

        assert_eq!(
            session.records().len(),
            ghostty::program_status::MAX_PROGRAM_STATUS_RECORDS
        );
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(
            scanned_status(&mut session),
            Some((ghostty::ProgramStatusState::Working, "job9999".into()))
        );
    }

    #[test]
    fn a_new_terminal_never_answers_a_glyph_protocol_query() {
        let mut terminal = new_terminal(&echo_shell_spec(80, 24)).expect("terminal");
        terminal
            .feed(b"\x1b_25a1;s\x1b\\")
            .expect("glyph query parses");
        assert!(
            !terminal
                .drain_events()
                .into_iter()
                .any(|event| matches!(event, ghostty::BackendEvent::WritePty(_)))
        );
    }

    fn pty_replies(terminal: &mut ghostty::DisplayTerminal) -> Vec<u8> {
        terminal
            .drain_events()
            .into_iter()
            .filter_map(|event| match event {
                ghostty::BackendEvent::WritePty(bytes) => Some(bytes),
                _ => None,
            })
            .flatten()
            .collect()
    }

    const FULL_SCREEN_CHECKSUM: &[u8] = b"\x1b[1;1;1;1;24;80*y";

    #[test]
    fn a_default_terminal_never_answers_a_checksum_request() {
        let mut terminal = new_terminal(&echo_shell_spec(80, 24)).expect("terminal");
        terminal.feed(b"hello").expect("text");
        let _ = pty_replies(&mut terminal);
        terminal.feed(FULL_SCREEN_CHECKSUM).expect("DECRQCRA");
        assert!(pty_replies(&mut terminal).is_empty());
    }

    #[test]
    fn an_opted_in_terminal_answers_a_checksum_request_like_upstream() {
        let checksum = |extension: u8| {
            let spec = SpawnSpec {
                xt_checksum: XtChecksum {
                    report: true,
                    extension,
                },
                ..echo_shell_spec(80, 24)
            };
            let mut terminal = new_terminal(&spec).expect("terminal");
            terminal.feed(b"hello").expect("text");
            let _ = pty_replies(&mut terminal);
            terminal.feed(FULL_SCREEN_CHECKSUM).expect("DECRQCRA");
            pty_replies(&mut terminal)
        };
        assert_eq!(checksum(0), b"\x1bP1!~FDEC\x1b\\");
        assert_eq!(checksum(1), b"\x1bP1!~0214\x1b\\");
    }

    #[test]
    fn a_new_terminal_pulls_scrollback_on_resize_except_behind_conpty() {
        let mut terminal = new_terminal(&echo_shell_spec(10, 3)).expect("terminal");
        terminal
            .feed(b"one\r\ntwo\r\nthree\r\nfour")
            .expect("lines");
        terminal
            .resize(window_size(10, 4, DEFAULT_CELL).expect("size"))
            .expect("rows grow");
        let top = terminal.line_texts(&[0]).expect("top row");
        let pulled = top[0].1.trim_end() == "one";
        assert_eq!(pulled, crate::pty::RESIZE_PULLS_SCROLLBACK);
        assert_eq!(pulled, !cfg!(windows));
    }

    #[test]
    fn a_themed_terminal_answers_color_queries_with_its_theme_and_pixel_cells() {
        let spec = SpawnSpec {
            appearance: Some(SessionAppearance {
                foreground: [0x11, 0x22, 0x33],
                background: [0xfa, 0xfb, 0xfc],
                cursor: [0x44, 0x55, 0x66],
                palette: (0..=255u8).map(|index| [index, 0x10, 0x20]).collect(),
                dark: false,
            }),
            cell: Some(CellSize {
                width: 9,
                height: 19,
            }),
            ..echo_shell_spec(80, 24)
        };
        let mut terminal = new_terminal(&spec).expect("terminal");
        terminal
            .feed(b"\x1b]11;?\x1b\\\x1b]4;200;?\x1b\\\x1b[?996n\x1b[14t")
            .expect("queries parse");
        let replies = terminal
            .drain_events()
            .into_iter()
            .filter_map(|event| match event {
                ghostty::BackendEvent::WritePty(bytes) => Some(bytes),
                _ => None,
            })
            .flatten()
            .collect::<Vec<_>>();
        let replies = String::from_utf8_lossy(&replies);

        assert!(replies.contains("]11;rgb:fafa/fbfb/fcfc"), "{replies:?}");
        assert!(replies.contains("]4;200;rgb:c8c8/1010/2020"), "{replies:?}");
        assert!(replies.contains("\x1b[?997;2n"), "{replies:?}");
        assert!(replies.contains("\x1b[4;456;720t"), "{replies:?}");
    }

    #[test]
    fn a_checkpoint_survives_a_partial_escape_sequence() {
        let mut terminal = new_terminal(&echo_shell_spec(80, 24)).expect("terminal");
        terminal.feed(b"\x1b[1;2").expect("partial CSI parses");
        let snapshot = terminal
            .encode_snapshot()
            .expect("continuation tracking lets the checkpoint capture the pending bytes");
        assert!(!snapshot.is_empty());
        assert_eq!(
            terminal.continuation().expect("continuation readback"),
            Some(b"\x1b[1;2".to_vec())
        );
    }

    #[test]
    fn a_restarted_generation_is_carried_into_its_checkpoints() {
        let observer: RuntimeObserver = Arc::new(|_| {});
        let generation = SessionGeneration::FIRST.next();
        let runtime = SessionRuntime::spawn(echo_shell_spec(80, 24), generation, observer)
            .expect("shell spawns");
        assert_eq!(runtime.generation(), generation);
        assert_eq!(
            runtime.checkpoint().expect("checkpoint").generation,
            generation
        );
        let _ = runtime.stop();
    }

    #[test]
    fn output_before_the_tail_is_reported_as_evicted_not_fabricated() {
        let observer: RuntimeObserver = Arc::new(|_| {});
        let runtime =
            SessionRuntime::spawn(echo_shell_spec(80, 24), SessionGeneration::FIRST, observer)
                .expect("shell spawns");
        let checkpoint = runtime.checkpoint().expect("checkpoint");
        let beyond = checkpoint.offset + 1_000_000;
        assert!(matches!(
            runtime.output(beyond, 1024),
            Err(RuntimeError::OutputEvicted { requested, .. }) if requested == beyond
        ));
        let _ = runtime.stop();
    }

    fn shown_text(cols: usize, rows: usize, output: &str) -> String {
        let size = ghostty::WindowSize::new(cols, rows, 8, 16).expect("valid terminal size");
        let mut terminal =
            ghostty::DisplayTerminal::new(size, 10_000, ghostty::TerminalAppearance::default())
                .expect("terminal starts");
        terminal
            .set_scrollback_max_bytes(Some(64 * 1024 * 1024))
            .expect("scrollback budget");
        terminal.feed(output.as_bytes()).expect("output parses");
        text(&mut terminal).expect("terminal text")
    }

    fn numbered_rows(count: usize) -> Vec<String> {
        (1..=count).map(|row| format!("row {row}")).collect()
    }

    #[test]
    fn a_text_holds_every_line_once_and_in_order_with_or_without_scrolling() {
        for count in [3, 24, 25, 100, 6_000] {
            let rows = numbered_rows(count);
            let shown = shown_text(80, 24, &rows.join("\r\n"));
            assert!(
                shown.lines().eq(rows.iter().map(String::as_str)),
                "{count} rows came back as {} lines",
                shown.lines().count()
            );
        }
    }

    #[test]
    fn a_text_rejoins_the_wrapped_lines_of_the_history_and_of_its_edge() {
        let long = "the quick brown fox jumps over the lazy dog";
        for below in 0..12 {
            let mut rows = vec!["first".to_string(), String::new(), long.to_string()];
            rows.extend(numbered_rows(below));
            assert_eq!(shown_text(10, 4, &rows.join("\r\n")), rows.join("\n"));
        }
    }

    #[test]
    fn a_text_shows_the_alternate_screen_once_then_the_history_again() {
        let rows = numbered_rows(50);
        let entered = format!(
            "{}\x1b[?1049h\x1b[2J\x1b[Hmenu\r\nstatus",
            rows.join("\r\n")
        );
        assert_eq!(shown_text(80, 10, &entered), "menu\nstatus");
        let left = format!("{entered}\x1b[?1049l");
        assert_eq!(shown_text(80, 10, &left), rows.join("\n"));
    }

    #[test]
    fn final_text_keeps_its_tail_on_a_char_boundary() {
        let text = format!("{}é{}", "a".repeat(10), "b".repeat(5));
        let bounded = bounded_final_text(text, 7);
        assert_eq!(bounded, "é".to_string() + &"b".repeat(5));
        assert_eq!(bounded_final_text("short".into(), 512), "short");
    }

    #[test]
    fn a_cancelled_launch_terminates_the_late_child_instead_of_publishing_it() {
        let observer: RuntimeObserver = Arc::new(|_| {});
        let handle =
            SessionRuntime::launch(echo_shell_spec(80, 24), SessionGeneration::FIRST, observer)
                .expect("the session thread starts");
        handle.cancel();
        let outcome = handle.wait(Duration::from_secs(30));
        match outcome {
            LaunchWait::Recovery(runtime) => {
                assert!(!runtime.is_live());
                assert!(runtime.owns_process());
                let process = runtime.process().unwrap();
                let report = runtime.stop().expect("the recovery owner accepts stop");
                assert!(stop_is_confirmed(&report), "{report:?}");
                assert!(!process.is_provably_live());
            }
            LaunchWait::Failed(reason) => {
                panic!("a created child must transfer to its recovery owner: {reason}")
            }
            LaunchWait::Ready(_) => panic!("a cancelled launch must never publish a runtime"),
            LaunchWait::Pending(_) => panic!("the cancellation must resolve within the budget"),
        }
    }

    #[test]
    fn a_stop_after_a_lost_wait_is_confirmed_when_the_pid_belongs_to_another_process() {
        let mut newcomer = if cfg!(windows) {
            std::process::Command::new("cmd.exe")
        } else {
            std::process::Command::new("cat")
        };
        if cfg!(windows) {
            newcomer.args(["/D", "/Q", "/C", "pause"]);
        }
        let mut newcomer = newcomer
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let identity = ProcessIdentity::capture(newcomer.id());
        let (mut session, _messages, _replies) = status_session();
        session.child_pid = identity.pid;
        session.process_tree = OwnedTree(Some(ProcessTreeOwner::new(ProcessIdentity {
            pid: identity.pid,
            started_at: identity.started_at.map(|started_at| started_at - 1),
        })));
        session.waiter_failed = true;
        session.mark_unverified("the child wait failed".into());

        let (reply, answered) = sync_channel(1);
        session.begin_stop(Some(reply), Instant::now() + STOP_BUDGET);
        let report = answered.try_recv();
        let newcomer_survived = identity.is_provably_live();
        newcomer.kill().unwrap();
        newcomer.wait().unwrap();

        assert!(newcomer_survived, "the newcomer is never signaled");
        let report = report.expect("the recorded process is gone, so the stop is confirmed");
        assert_eq!(report.exit, None, "no exit code is fabricated");
        assert!(
            report
                .unverified
                .is_some_and(|reason| reason.starts_with(EXIT_UNOBSERVED))
        );
    }

    #[test]
    fn a_runtime_panic_keeps_the_child_owned_until_an_explicit_stop_confirms_its_exit() {
        let notices = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&notices);
        let observer: RuntimeObserver = Arc::new(move |notice| sink.lock().unwrap().push(notice));
        let runtime =
            SessionRuntime::spawn(echo_shell_spec(80, 24), SessionGeneration::FIRST, observer)
                .expect("shell spawns");
        let process = runtime.process().unwrap();
        runtime.inject_panic();
        assert!(wait_until(Duration::from_secs(5), || runtime
            .unverified()
            .is_some()));
        assert_eq!(
            runtime.unverified().as_deref(),
            Some(RUNTIME_PANIC_REASON),
            "a panic leaves the session unverified, never exited"
        );
        assert!(runtime.exit().is_none());
        assert!(wait_until(Duration::from_secs(5), || runtime.retired()));
        assert!(
            !wait_until(Duration::from_millis(200), || !process.is_provably_live()),
            "the child survives the runtime panic under a recovery owner"
        );
        assert!(matches!(
            runtime.checkpoint(),
            Err(RuntimeError::Unverified(_)) | Err(RuntimeError::NotLive)
        ));
        let report = runtime.stop().expect("the recovery owner answers a stop");
        assert!(report.exit.is_some(), "the stop confirms the child outcome");
        assert!(!process.is_provably_live());
        assert!(
            notices
                .lock()
                .unwrap()
                .iter()
                .any(|n| matches!(n, RuntimeNotice::Unverified(_))),
            "the observer saw the unverified transition"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_pane_is_contained_in_a_job_that_is_released_when_the_session_ends() {
        let mut spec = echo_shell_spec(80, 24);
        spec.args = vec![
            "/D".to_string(),
            "/C".to_string(),
            "ping -n 2 127.0.0.1 >NUL".to_string(),
        ];
        let runtime = SessionRuntime::spawn(spec, SessionGeneration::FIRST, Arc::new(|_| {}))
            .expect("the pane spawns");
        let job = runtime
            .pane_job()
            .expect("the pane process is contained in a job");
        let released = Arc::downgrade(&job);
        drop(job);
        let deadline = Instant::now() + Duration::from_secs(60);
        while released.upgrade().is_some() {
            assert!(
                Instant::now() < deadline,
                "the pane's job outlived its session"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(runtime.pane_job().is_none());
    }

    #[test]
    fn the_pinned_engine_hands_a_signed_osc_7577_report_to_the_unknown_sequence_callback() {
        let token = crate::program_resume::PaneToken::generate().expect("a token");
        let mut spec = echo_shell_spec(80, 24);
        spec.program_resume = Some(token.clone());
        let mut terminal = new_terminal(&spec).expect("terminal");
        let report = paneflow_program_resume::Report {
            pid: 4242,
            time: crate::manifest::now_ms() / 1000,
            action: paneflow_program_resume::Action::Argv(vec!["nvim".into(), "-S".into()]),
            cwd: Some(if cfg!(windows) { r"C:\work" } else { "/work" }.into()),
        };
        let body = paneflow_program_resume::signed_body(&report, token.token());
        terminal
            .feed(paneflow_program_resume::osc_sequence(&body).as_bytes())
            .expect("the report parses");
        let (raw, truncated) = terminal
            .drain_events()
            .into_iter()
            .find_map(|event| match event {
                ghostty::BackendEvent::UnknownSequence {
                    kind: ghostty::UnknownSequenceKind::Osc(ghostty::OscTerminator::St),
                    raw,
                    truncated,
                    ..
                } => Some((raw, truncated)),
                _ => None,
            })
            .expect(
                "the pinned libghostty no longer reports OSC 7577 as unknown; if it now implements the protocol, the host ingestion path is silent",
            );
        assert_eq!(raw, format!("7577;{body}").into_bytes());
        assert!(!truncated);
        let sequence = crate::program_resume::ReportSequence {
            content: raw,
            truncated,
            origin: crate::program_resume::PaneOrigin {
                leader: paneflow_program_resume::ProcessStamp {
                    pid: 1,
                    started_at: 1,
                },
                process_session: None,
                spawn_cwd: "/".into(),
                sandbox: None,
                #[cfg(windows)]
                job: None,
                helper_dir: None,
            },
        };
        assert_eq!(
            crate::program_resume::classify(
                &sequence,
                &token,
                &paneflow_program_resume::RecordStore::new()
            ),
            paneflow_program_resume::Outcome::Accepted(report)
        );
    }

    #[test]
    fn a_pane_without_a_token_captures_no_unknown_sequence() {
        let mut terminal = new_terminal(&echo_shell_spec(80, 24)).expect("terminal");
        terminal
            .feed(b"\x1b]7577;pid=1:time=1:clear=1:mac=00\x1b\\")
            .expect("the report parses");
        assert!(
            !terminal
                .drain_events()
                .iter()
                .any(|event| matches!(event, ghostty::BackendEvent::UnknownSequence { .. }))
        );
    }

    fn ask_ok(
        session: &mut Session,
        command: impl FnOnce(SyncSender<Result<(), RuntimeError>>) -> Command,
    ) {
        let (reply, answered) = sync_channel(1);
        session.handle(command(reply));
        answered
            .recv()
            .expect("an answer")
            .expect("the change is accepted");
    }

    fn take_checkpoint(session: &mut Session) -> Checkpoint {
        let (reply, answered) = sync_channel(1);
        session.handle(Command::Checkpoint(reply));
        answered.recv().expect("an answer").expect("a checkpoint")
    }

    fn streamed_since(session: &Session, offset: u64) -> Vec<u8> {
        session
            .shared
            .stream
            .read(offset, usize::MAX)
            .expect("the tail holds the bytes")
            .data
    }

    fn screen(
        terminal: &mut ghostty::DisplayTerminal,
    ) -> (Vec<ghostty::Cell>, ghostty::Cursor, usize, usize) {
        let content = terminal.snapshot().expect("a snapshot");
        (
            content.cells.to_vec(),
            content.cursor.clone(),
            content.cols,
            content.rows,
        )
    }

    fn tinted_appearance(shift: u8) -> SessionAppearance {
        let mut palette: Vec<[u8; 3]> = ghostty::default_palette()
            .iter()
            .map(|color| [color.r, color.g, color.b])
            .collect();
        palette[1] = [shift, 0x40, 0x80];
        palette[200] = [0x11, shift, 0x22];
        SessionAppearance {
            foreground: [0xe0, 0xe0, shift],
            background: [shift / 4, 0x10, 0x18],
            cursor: [0xff, shift, 0x00],
            palette,
            dark: shift.is_multiple_of(2),
        }
    }

    #[test]
    fn a_resize_inside_an_escape_waits_for_the_ground_boundary_and_keeps_only_the_latest() {
        let (mut session, _messages, _replies) = status_session();
        let start = session.shared.stream.end_offset();
        let cell = CellSize {
            width: 9,
            height: 18,
        };
        session.feed(b"\x1b[3");
        ask_ok(&mut session, |reply| Command::Resize {
            cols: 100,
            rows: 30,
            cell: Some(cell),
            owner: Some("dropped".into()),
            reply,
        });
        ask_ok(&mut session, |reply| Command::Resize {
            cols: 90,
            rows: 20,
            cell: Some(cell),
            owner: Some("latest".into()),
            reply,
        });
        assert_eq!(streamed_since(&session, start), b"\x1b[3");
        assert_eq!(
            (session.cols, session.rows),
            (80, 24),
            "not applied inside the escape"
        );

        session.feed(b"1mX");

        let message = crate::data_stream::encode(
            paneflow_wire::data::UNSEALED_NONCE,
            &crate::data_stream::resize_message(90, 20, cell, Some("latest")),
        );
        assert_eq!(
            streamed_since(&session, start),
            [b"\x1b[3".as_slice(), b"1m", &message, b"X"].concat(),
            "the latest resize sits at the ground boundary, the earlier one is dropped"
        );
        assert_eq!((session.cols, session.rows), (90, 20));
    }

    #[test]
    fn a_replica_fed_the_stream_matches_the_session_through_changes_placed_inside_escapes() {
        let (mut session, _messages, replies) = status_session();
        let checkpoint = take_checkpoint(&mut session);
        assert_ne!(checkpoint.runtime_id, 0);
        let corpus: Vec<u8> = ghostty::corpus::deterministic_streams().concat();
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |bound: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            usize::try_from(state % bound as u64).unwrap_or(0)
        };
        let mut deferred = 0;
        let mut rest = corpus.as_slice();
        let mut step = 0u8;
        while !rest.is_empty() {
            let take = (1 + next(97)).min(rest.len());
            session.feed(&rest[..take]);
            rest = &rest[take..];
            while replies.try_recv().is_ok() {}
            step = step.wrapping_add(1);
            let cell = CellSize {
                width: 8 + u16::from(step % 3),
                height: 16 + u16::from(step % 5),
            };
            match step % 7 {
                0 => ask_ok(&mut session, |reply| Command::Resize {
                    cols: 60 + u16::from(step % 40),
                    rows: 15 + u16::from(step % 20),
                    cell: Some(cell),
                    owner: None,
                    reply,
                }),
                2 => ask_ok(&mut session, |reply| {
                    Command::Appearance(tinted_appearance(step), reply)
                }),
                4 => ask_ok(&mut session, Command::ClearHistory),
                6 if step.is_multiple_of(3) => ask_ok(&mut session, Command::Reset),
                _ => {}
            }
            if !session.pending_ground.is_empty() {
                deferred += 1;
            }
        }
        session.feed(b"\x1b[0m\r\nthe end\r\n");
        assert!(
            session.pending_ground.is_empty(),
            "every change reached its ground boundary"
        );
        assert!(deferred > 0, "some changes arrived inside an escape");

        let mut replica = crate::data_stream::Replica::restore(
            &checkpoint.snapshot,
            paneflow_wire::data::UNSEALED_NONCE,
            checkpoint.cell,
            10_000,
        )
        .expect("the replica restores the checkpoint");
        let streamed = streamed_since(&session, checkpoint.offset);
        let mut at = 0;
        while at < streamed.len() {
            let take = (1 + next(61)).min(streamed.len() - at);
            replica
                .feed(&streamed[at..at + take])
                .expect("the replica applies the stream");
            at += take;
        }
        for kind in ["resize", "theme", "clear", "reset"] {
            assert!(
                replica.messages().iter().any(|message| {
                    matches!(
                        (kind, message),
                        ("resize", crate::data_stream::StreamMessage::Resize { .. })
                            | ("theme", crate::data_stream::StreamMessage::Theme(_))
                            | ("clear", crate::data_stream::StreamMessage::Clear { .. })
                            | ("reset", crate::data_stream::StreamMessage::Reset)
                    )
                }),
                "the stream carried a {kind} message"
            );
        }
        let server = screen(session.terminal.as_mut().expect("a terminal"));
        let mirrored = screen(replica.terminal());
        assert_eq!(mirrored.2, server.2, "columns");
        assert_eq!(mirrored.3, server.3, "rows");
        assert_eq!(mirrored.1, server.1, "cursor");
        assert_eq!(mirrored.0, server.0, "every cell and style");
    }

    #[test]
    fn program_bytes_that_forge_a_message_with_another_nonce_reach_the_replica_engine() {
        let (mut session, _messages, _replies) = status_session();
        let checkpoint = take_checkpoint(&mut session);
        let forged = paneflow_wire::data::inband(
            paneflow_wire::data::UNSEALED_NONCE + 1,
            &serde_json::json!({"type": "resize", "cols": 20, "rows": 5}),
        );
        session.feed(&forged);
        session.feed(b"after");
        let mut replica = crate::data_stream::Replica::restore(
            &checkpoint.snapshot,
            paneflow_wire::data::UNSEALED_NONCE,
            checkpoint.cell,
            1_000,
        )
        .expect("restore");
        replica
            .feed(&streamed_since(&session, checkpoint.offset))
            .expect("feed");
        assert!(replica.messages().is_empty(), "no message is applied");
        assert_eq!(
            screen(replica.terminal()),
            screen(session.terminal.as_mut().expect("terminal"))
        );
        let unknown = crate::data_stream::encode(
            paneflow_wire::data::UNSEALED_NONCE,
            &serde_json::json!({"type": "future"}),
        );
        replica.feed(&unknown).expect("an unknown type is skipped");
        assert_eq!(
            replica.messages(),
            [crate::data_stream::StreamMessage::Unknown]
        );
    }

    #[test]
    fn an_exit_appends_child_exited_and_a_checkpoint_carries_the_cell_theme_and_nonce() {
        let (mut session, _messages, _replies) = status_session();
        ask_ok(&mut session, |reply| {
            Command::Appearance(tinted_appearance(8), reply)
        });
        let checkpoint = take_checkpoint(&mut session);
        assert_eq!(checkpoint.appearance, Some(tinted_appearance(8)));
        assert_eq!(checkpoint.runtime_id, session.shared.runtime_id);
        assert_eq!(checkpoint.cell, session.cell);
        session.exit = Some(ExitOutcome {
            code: 3,
            signal: None,
        });
        session.finalize(true);
        let tail = streamed_since(&session, checkpoint.offset);
        let message = crate::data_stream::encode(
            paneflow_wire::data::UNSEALED_NONCE,
            &serde_json::json!({"type": "child_exited", "exit_code": 3}),
        );
        assert!(tail.ends_with(&message), "{tail:?}");
    }

    #[test]
    fn a_reset_inside_an_unterminated_string_applies_at_once_and_the_replica_follows() {
        let (mut session, _messages, _replies) = status_session();
        let checkpoint = take_checkpoint(&mut session);
        let cell = CellSize {
            width: 9,
            height: 18,
        };
        session.feed(b"\x1b]2;a title that never ends ");
        ask_ok(&mut session, |reply| Command::Resize {
            cols: 70,
            rows: 20,
            cell: Some(cell),
            owner: None,
            reply,
        });
        ask_ok(&mut session, Command::Reset);
        session.feed(b"visible after reset\r\n");
        assert!(
            session.pending_ground.is_empty(),
            "the reset and the resize before it are applied"
        );
        assert_eq!((session.cols, session.rows), (70, 20));
        let server = screen(session.terminal.as_mut().expect("a terminal"));
        let text: String = server.0.iter().map(|cell| cell.character).collect();
        assert!(text.contains("visible after reset"), "{text:?}");

        let mut replica = crate::data_stream::Replica::restore(
            &checkpoint.snapshot,
            paneflow_wire::data::UNSEALED_NONCE,
            checkpoint.cell,
            1_000,
        )
        .expect("restore");
        replica
            .feed(&streamed_since(&session, checkpoint.offset))
            .expect("feed");
        assert_eq!(screen(replica.terminal()), server);
    }
}
