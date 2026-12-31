use std::collections::VecDeque;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use paneflow_api::methods::host::ClientKeyParams;
use paneflow_api::methods::surface::{EventParams, SurfaceEvent};
use paneflow_layout::WorkspaceId;
use paneflow_terminal_ghostty as ghostty;

pub(super) fn key_input_bytes(params: &ClientKeyParams) -> usize {
    std::mem::size_of::<ClientKeyParams>()
        .saturating_add(params.key.text.len())
        .saturating_add(params.key.mods.len())
        .saturating_add(params.key.consumed_mods.len())
        .saturating_add(params.key.key.len())
}

use crate::terminal::palette::ghostty_rgb;
use parking_lot::RwLock;

use paneflow_host::{HostClient, HostClientError, InputOrigin};

use super::clipboard_gate::ClipboardGate;
use super::host_link::{
    CheckpointPayload, HostAttachment, HostLinkEnd, HostLinkEndKind, HostLinkState,
};
use super::marks::{CommandMark, Osc133Scanner, RawMark, SharedMarkRing};
use super::pty_session::SelectionCopy;
use super::scroll_motion::ScrollRefusal;
use super::service_detector::ServiceOutputTail;
use super::types::{
    Cell, CellFlags, Color, Content, CursorShape, GridLineText, GridMetrics, GridPointer,
    HyperlinkSource, HyperlinkZone, Line, Modes, MouseShape, NamedColor, OverscanRow, Point,
    RenderableCursor, Rgb, ScrollbackWindow, SelectionGeometry, SelectionKind, SelectionRange,
    TerminalQueryError, TerminalWindowSize,
};

mod announcements;
mod attached_runtime;
mod commands;
mod convert;
mod display_runtime;
mod events;
mod mailbox;
mod pty_runtime;
mod publish;
mod recompression;
mod typing_gap;

use announcements::*;
#[cfg(test)]
pub(crate) use attached_runtime::keep_owner_change_on_its_way;
pub(crate) use attached_runtime::note_ownership_scope_change;
use attached_runtime::*;
use commands::*;
use convert::*;
use display_runtime::*;
use events::*;
use mailbox::*;
use pty_runtime::*;
use publish::*;
use typing_gap::*;

use super::element;
#[cfg(test)]
use super::marks;
pub(crate) use announcements::ShownReceipt;
pub(super) use convert::{CellMirror, blank_content};
pub(super) use events::{GhosttyUiEvent, ProgramNotification};
#[cfg(test)]
pub(super) use events::{wait_for_wakeup_after_for_test, wakeups_for_test};

#[cfg(not(any(unix, windows)))]
compile_error!("terminal::ghostty_session requires a Unix or Windows target");

const CONTROL_CAPACITY: usize = 256;
const OUTPUT_BUFFER_COUNT: usize = 4;
const OUTPUT_CHUNK_BYTES: usize = 32 * 1024;
const OUTPUT_POOL_BYTES: usize = OUTPUT_BUFFER_COUNT * OUTPUT_CHUNK_BYTES;
const OUTPUT_BATCH_MAX_BYTES: usize = 128 * 1024;
const OUTPUT_BATCH_MAX_TIME: Duration = Duration::from_millis(1);
const MAX_QUEUED_INPUT_BYTES: usize = NFR_005_MAX_QUEUED_INPUT_BYTES;
const NFR_005_MAX_PENDING_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
const NFR_005_MAX_QUEUED_INPUT_BYTES: usize = 1024 * 1024;
const RECENT_OUTPUT_REFRESH_INTERVAL: Duration = Duration::from_millis(300);
const SEARCH_RAIL_REFRESH_INTERVAL: Duration = Duration::from_millis(100);
const MIN_PUBLISH_INTERVAL: Duration = Duration::from_millis(8);
const HIDDEN_PUBLISH_INTERVAL: Duration = Duration::from_secs(1);
const INTERACTIVE_OUTPUT_WINDOW: Duration = Duration::from_millis(100);
const WHOLE_BUFFER_TIMEOUT: Duration = Duration::from_secs(10);
const SYNC_OUTPUT_MAX_HOLD: Duration = Duration::from_millis(150);
pub(crate) const SMOOTH_SCROLL_OVERSCAN: (u16, u16) = (10, 10);
const RUNTIME_IDLE_TICK: Duration = Duration::from_millis(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RuntimeTimings {
    pub(super) quiet_after: Duration,
    pub(super) recompression_after: Duration,
    pub(super) first_reconnect_delay: Duration,
    pub(super) longest_reconnect_delay: Duration,
    pub(super) control_retry: Duration,
    pub(super) control_budget: Duration,
}

impl Default for RuntimeTimings {
    fn default() -> Self {
        Self {
            quiet_after: Duration::from_secs(1),
            recompression_after: Duration::from_secs(2),
            first_reconnect_delay: Duration::from_millis(250),
            longest_reconnect_delay: Duration::from_secs(5),
            control_retry: Duration::from_millis(500),
            control_budget: Duration::from_secs(5),
        }
    }
}
const DISPLAY_RUNTIME_TICK: Duration = Duration::from_secs(1);

static CONTENT_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn next_content_generation() -> u64 {
    CONTENT_GENERATION
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1)
}
const SELECTION_AUTOSCROLL_INTERVAL: Duration = Duration::from_millis(30);
const MAX_CLIPBOARD_EVENTS: usize = 8;
const MAX_NOTIFICATION_EVENTS: usize = 8;
const NOTIFICATION_WINDOW: Duration = Duration::from_secs(60);
const MAX_NOTIFICATIONS_PER_WINDOW: usize = 3;
const EFFECTS_OVERFLOW_WARN_INTERVAL: Duration = Duration::from_secs(60);

const _: () = assert!(OUTPUT_POOL_BYTES <= NFR_005_MAX_PENDING_OUTPUT_BYTES);
const _: () = assert!(MAX_QUEUED_INPUT_BYTES <= NFR_005_MAX_QUEUED_INPUT_BYTES);

pub(super) struct GhosttyRuntimePending {
    mailbox: Arc<RuntimeMailbox>,
    timings: RuntimeTimings,
}

impl GhosttyRuntimePending {
    #[cfg(test)]
    pub(super) fn with_timings(self, timings: RuntimeTimings) -> Self {
        Self { timings, ..self }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClaimAct {
    Discrete,
    Repeated,
    WindowResize,
}

#[derive(Debug)]
pub(super) enum GhosttyStartError {
    Initialization(anyhow::Error),
}

impl std::fmt::Display for GhosttyStartError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Initialization(_) => formatter.write_str("Ghostty initialization failed"),
        }
    }
}

#[cfg(test)]
pub(crate) struct HeldRuntime {
    release: std::sync::mpsc::Sender<()>,
    timed_out: Arc<AtomicBool>,
}

#[cfg(test)]
impl HeldRuntime {
    pub(crate) fn still_held(&self) -> bool {
        !self.timed_out.load(Ordering::Acquire)
    }

    pub(crate) fn release(self) {
        let _ = self.release.send(());
    }
}

struct SharedState {
    content: Content,
    modes: Modes,
    metrics: GridMetrics,
    kitty: Arc<[crate::terminal::kitty::KittyPlacement]>,
    search: Arc<crate::search::NativeSearchState>,
}

struct ResizeState {
    requested: TerminalWindowSize,
    submitted: Option<ResizeCommand>,
    applied: Option<TerminalWindowSize>,
    clear_initial_requested: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ResizeCommand {
    size: TerminalWindowSize,
    clear_initial: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct DragTarget {
    pointer: GridPointer,
    geometry: ghostty::GestureGeometry,
    rectangle: bool,
    seen: Option<ghostty::SeenCell>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MissedDrag {
    pub(crate) position: (f32, f32),
    pub(crate) rectangle: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct UserScroll(u64);

impl UserScroll {
    pub(super) fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BottomReturn {
    NotNeeded,
    WhenWritten(UserScroll),
    UnlessBound(UserScroll),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum KeyReader {
    Anyone,
    Program,
    Binding { key: String, may_be_refused: bool },
}

#[derive(Clone)]
pub(super) struct TypedKey {
    pub(super) params: ClientKeyParams,
    pub(super) bottom_return: BottomReturn,
    pub(super) goes_to_the_program_if_refused: bool,
    selection_generation: u64,
    typed_at: Instant,
    typed_for: Option<u64>,
}

#[derive(Default)]
struct GestureUpdateState {
    kind: Option<SelectionKind>,
    generation: u64,
    requested: Option<DragTarget>,
    in_flight: Option<(u64, DragTarget)>,
    applied: Option<DragTarget>,
    missed: Option<DragTarget>,
    queued_generation: Option<u64>,
}

impl GestureUpdateState {
    fn restart(&mut self, kind: Option<SelectionKind>) {
        *self = Self {
            kind,
            generation: self.generation.wrapping_add(1),
            ..Self::default()
        };
    }
}

fn drop_selection(inner: &SessionInner, gesture: &mut GestureUpdateState) {
    gesture.restart(None);
    let _ = inner
        .mailbox
        .try_send_control(RuntimeMessage::ClearSelection);
}

fn drop_selection_typed_over(inner: &SessionInner, selection_generation: u64) {
    let mut gesture = lock_gesture(inner);
    if gesture.generation == selection_generation {
        drop_selection(inner, &mut gesture);
    }
}

pub(super) fn surface_input_bytes(params: &EventParams) -> usize {
    std::mem::size_of::<EventParams>().saturating_add(match &params.event {
        SurfaceEvent::Mouse { mods, .. } | SurfaceEvent::Wheel { mods, .. } => mods.len(),
        SurfaceEvent::Paste { text, .. } => text.len(),
        SurfaceEvent::Focus { .. } => 0,
    })
}

struct SessionInner {
    mailbox: Arc<RuntimeMailbox>,
    events_tx: UnboundedSender<GhosttyUiEvent>,
    ui_events: Arc<UiEventState>,
    clipboard_gate: Arc<ClipboardGate>,
    state: RwLock<SharedState>,
    kitty_images: Mutex<crate::terminal::kitty::KittyImages>,
    recent_output_lines: RwLock<Arc<[String]>>,
    search_generation: AtomicU64,
    queued_input_bytes: AtomicUsize,
    command_backpressure: AtomicBool,
    promoted: AtomicBool,
    input_losses_shown: Mutex<Vec<(&'static str, Instant)>>,
    typing_gap: Mutex<TypingGap>,
    host_losses_known: AtomicU64,
    remote_generation_shown: Mutex<Option<u64>>,
    server_workspace: Mutex<Option<WorkspaceId>>,
    shutdown_sent: AtomicBool,
    exit_published: AtomicBool,
    server_tells_announcements: AtomicBool,
    option_as_alt: AtomicBool,
    smooth_scroll_overscan: AtomicBool,
    visible: AtomicBool,
    #[cfg(test)]
    scroll_sends: [AtomicUsize; 2],
    #[cfg(test)]
    published_frames: AtomicUsize,
    resize: Mutex<ResizeState>,
    gesture: Mutex<GestureUpdateState>,
    marks: SharedMarkRing,
}

#[derive(Clone)]
pub(super) struct GhosttySession {
    inner: Arc<SessionInner>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GhosttyInputSendResult {
    Sent,
    Full,
    Closed,
}

impl GhosttyInputSendResult {
    #[cfg(test)]
    pub(super) fn is_sent(self) -> bool {
        self == Self::Sent
    }
}

impl SessionInner {
    fn lock_remote_generation(&self) -> std::sync::MutexGuard<'_, Option<u64>> {
        self.remote_generation_shown
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn remote_generation_shown(&self) -> Option<u64> {
        *self.lock_remote_generation()
    }

    fn shows_the_remote_generation(&self, generation: Option<u64>) {
        *self.lock_remote_generation() = generation;
    }
}

impl GhosttySession {
    #[cfg(test)]
    pub(super) fn pending(
        size: TerminalWindowSize,
    ) -> (
        Self,
        GhosttyRuntimePending,
        UnboundedReceiver<GhosttyUiEvent>,
    ) {
        Self::pending_with_clipboard_gate(size, Arc::new(ClipboardGate::default()))
    }

    pub(super) fn pending_with_clipboard_gate(
        size: TerminalWindowSize,
        clipboard_gate: Arc<ClipboardGate>,
    ) -> (
        Self,
        GhosttyRuntimePending,
        UnboundedReceiver<GhosttyUiEvent>,
    ) {
        let mailbox = Arc::new(RuntimeMailbox::new());
        let (events_tx, events_rx) = unbounded();
        let session = Self {
            inner: Arc::new(SessionInner {
                mailbox: mailbox.clone(),
                events_tx,
                ui_events: Arc::new(UiEventState::default()),
                clipboard_gate,
                state: RwLock::new(SharedState {
                    content: blank_content(size.cols.max(1), size.rows.max(1)),
                    modes: Modes::empty(),
                    metrics: initial_grid_metrics(size.cols.max(1), size.rows.max(1)),
                    kitty: Arc::from([]),
                    search: Arc::default(),
                }),
                kitty_images: Mutex::default(),
                recent_output_lines: RwLock::new(Arc::from(Vec::<String>::new())),
                search_generation: AtomicU64::new(0),
                queued_input_bytes: AtomicUsize::new(0),
                command_backpressure: AtomicBool::new(false),
                promoted: AtomicBool::new(false),
                input_losses_shown: Mutex::default(),
                typing_gap: Mutex::default(),
                host_losses_known: AtomicU64::new(NO_LOSS_COUNT_YET),
                remote_generation_shown: Mutex::default(),
                server_workspace: Mutex::default(),
                shutdown_sent: AtomicBool::new(false),
                exit_published: AtomicBool::new(false),
                server_tells_announcements: AtomicBool::new(false),
                option_as_alt: AtomicBool::new(false),
                smooth_scroll_overscan: AtomicBool::new(false),
                visible: AtomicBool::new(true),
                #[cfg(test)]
                scroll_sends: [AtomicUsize::new(0), AtomicUsize::new(0)],
                #[cfg(test)]
                published_frames: AtomicUsize::new(0),
                resize: Mutex::new(ResizeState {
                    requested: size,
                    submitted: None,
                    applied: Some(size),
                    clear_initial_requested: false,
                }),
                gesture: Mutex::new(GestureUpdateState::default()),
                marks: Arc::new(Mutex::new(Default::default())),
            }),
        };
        (
            session,
            GhosttyRuntimePending {
                mailbox,
                timings: RuntimeTimings::default(),
            },
            events_rx,
        )
    }

    pub(super) fn start_display(
        &self,
        pending: GhosttyRuntimePending,
        max_scrollback: usize,
    ) -> Result<(), GhosttyStartError> {
        let (startup_tx, startup_rx) = sync_channel(1);
        let inner = self.inner.clone();
        let runtime_mailbox = pending.mailbox.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("paneflow-ghostty-display".into())
            .spawn(move || {
                run_display_runtime(inner, runtime_mailbox, max_scrollback, startup_tx);
            })
        {
            pending.mailbox.close();
            return Err(GhosttyStartError::Initialization(
                anyhow::Error::new(error).context("could not start Ghostty display runtime thread"),
            ));
        }

        match startup_rx.recv() {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(GhosttyStartError::Initialization(anyhow::anyhow!(error))),
            Err(error) => Err(GhosttyStartError::Initialization(anyhow::anyhow!(
                "Ghostty display runtime exited before startup completed: {error}"
            ))),
        }
    }

    pub(super) fn start_attached(
        &self,
        pending: GhosttyRuntimePending,
        attachment: HostAttachment,
        stream: super::host_link::HostStream,
    ) -> Result<(), GhosttyStartError> {
        let (startup_tx, startup_rx) = sync_channel(1);
        let inner = self.inner.clone();
        let runtime_mailbox = pending.mailbox.clone();
        let timings = pending.timings;
        if let Err(error) = std::thread::Builder::new()
            .name("paneflow-ghostty-attached".into())
            .spawn(move || {
                let boundary_inner = inner.clone();
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_attached_runtime(
                        inner,
                        runtime_mailbox,
                        attachment,
                        stream,
                        timings,
                        startup_tx,
                    );
                }));
                if result.is_err() {
                    boundary_inner.shutdown_sent.store(true, Ordering::Release);
                    stop_session_input(&boundary_inner);
                    let _ = boundary_inner
                        .events_tx
                        .unbounded_send(GhosttyUiEvent::RuntimeFailed(
                            "Ghostty attached mirror terminated unexpectedly".to_owned(),
                        ));
                }
            })
        {
            pending.mailbox.close();
            return Err(GhosttyStartError::Initialization(
                anyhow::Error::new(error).context("could not start Ghostty attached mirror thread"),
            ));
        }

        match startup_rx.recv() {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(GhosttyStartError::Initialization(anyhow::anyhow!(error))),
            Err(error) => Err(GhosttyStartError::Initialization(anyhow::anyhow!(
                "Ghostty attached mirror exited before startup completed: {error}"
            ))),
        }
    }

    pub(super) fn write_output(&self, bytes: &[u8]) {
        let _ = self.request(|reply| RuntimeMessage::WriteOutput {
            bytes: bytes.to_vec(),
            reply,
        });
    }

    pub(super) fn promote(&self) {
        self.inner.promoted.store(true, Ordering::Release);
    }

    pub(super) fn is_promoted(&self) -> bool {
        self.inner.promoted.load(Ordering::Acquire)
    }

    pub(super) fn marks(&self) -> SharedMarkRing {
        self.inner.marks.clone()
    }

    #[cfg(test)]
    pub(super) fn write(&self, bytes: Vec<u8>) -> GhosttyInputSendResult {
        self.write_from(bytes, InputOrigin::Typed)
    }

    pub(super) fn write_from(&self, bytes: Vec<u8>, origin: InputOrigin) -> GhosttyInputSendResult {
        if bytes.is_empty() {
            return GhosttyInputSendResult::Sent;
        }
        self.enqueue_input(match (origin, self.inner.remote_generation_shown()) {
            (InputOrigin::Typed, None) => RuntimeMessage::Input(bytes),
            (InputOrigin::Typed, Some(shown)) => RuntimeMessage::InputFor(shown, bytes),
            (InputOrigin::Program, _) => RuntimeMessage::ProgramInput(bytes),
        })
    }

    pub(super) fn is_in_the_server_workspace(&self, workspace: WorkspaceId) {
        *self
            .inner
            .server_workspace
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(workspace);
    }

    pub(super) fn type_key(&self, params: ClientKeyParams) -> TypedKey {
        TypedKey {
            params,
            bottom_return: BottomReturn::NotNeeded,
            goes_to_the_program_if_refused: false,
            selection_generation: self.lock_gesture().generation,
            typed_at: Instant::now(),
            typed_for: self.inner.remote_generation_shown(),
        }
    }

    pub(super) fn write_key(&self, key: TypedKey) -> GhosttyInputSendResult {
        self.enqueue_input(RuntimeMessage::KeyInput(Box::new(key)))
    }

    pub(super) fn write_surface_event(
        &self,
        params: EventParams,
        bottom_return: BottomReturn,
    ) -> GhosttyInputSendResult {
        self.enqueue_input(RuntimeMessage::Surface(
            Box::new(params),
            bottom_return,
            self.inner.remote_generation_shown(),
        ))
    }

    fn enqueue_input(&self, message: RuntimeMessage) -> GhosttyInputSendResult {
        if self.inner.shutdown_sent.load(Ordering::Acquire) {
            return GhosttyInputSendResult::Closed;
        }
        let len = message
            .queued_input_bytes()
            .expect("enqueue_input only accepts input messages");
        let reserved = self.inner.queued_input_bytes.try_update(
            Ordering::AcqRel,
            Ordering::Acquire,
            |queued| {
                queued
                    .checked_add(len)
                    .filter(|next| *next <= MAX_QUEUED_INPUT_BYTES)
            },
        );
        if reserved.is_err() {
            self.inner
                .command_backpressure
                .store(true, Ordering::Release);
            return GhosttyInputSendResult::Full;
        }
        match self.inner.mailbox.try_send_control(message) {
            Ok(()) => GhosttyInputSendResult::Sent,
            Err(TrySendError::Full(message)) => {
                let released = message
                    .queued_input_bytes()
                    .expect("try_send returns the submitted input message");
                self.inner
                    .queued_input_bytes
                    .fetch_sub(released, Ordering::AcqRel);
                self.inner
                    .command_backpressure
                    .store(true, Ordering::Release);
                GhosttyInputSendResult::Full
            }
            Err(TrySendError::Disconnected(message)) => {
                let released = message
                    .queued_input_bytes()
                    .expect("try_send returns the submitted input message");
                self.inner
                    .queued_input_bytes
                    .fetch_sub(released, Ordering::AcqRel);
                GhosttyInputSendResult::Closed
            }
        }
    }

    pub(super) fn open_the_typing_gap(&self, lost_typed_at: Instant, pasted: bool) {
        lock_typing_gap(&self.inner).open(lost_typed_at, pasted);
    }

    pub(super) fn guard_the_typing_under_way(&self, last_typed_at: Option<Instant>) {
        if let Some(typed_at) = last_typed_at.filter(|at| at.elapsed() < TYPING_PAUSE) {
            self.open_the_typing_gap(typed_at, false);
        }
    }

    pub(super) fn refuse_typed_input(&self, error: &str, pasted: bool) {
        lock_typing_gap(&self.inner).open(Instant::now(), pasted);
        refuse_input(
            &self.inner,
            "queue",
            error,
            LossNotices::of(pasted).not_sent,
        );
    }

    pub(super) fn queued_input_bytes(&self) -> usize {
        self.inner.queued_input_bytes.load(Ordering::Acquire)
    }

    pub(super) fn requested_window_size(&self) -> TerminalWindowSize {
        self.inner
            .resize
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .requested
    }

    pub(super) fn resize(&self, size: TerminalWindowSize) {
        if self.inner.shutdown_sent.load(Ordering::Acquire) {
            return;
        }
        let size = normalized_window_size(size);
        let mut resize = self
            .inner
            .resize
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        resize.requested = size;
        self.submit_requested_resize(&mut resize);
    }

    pub(super) fn retry_backpressured_commands(&self) {
        {
            let mut resize = self
                .inner
                .resize
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.submit_requested_resize(&mut resize);
        }
        let mut gesture = self.lock_gesture();
        self.submit_requested_drag(&mut gesture);
    }

    fn submit_requested_resize(&self, resize: &mut ResizeState) {
        if self.inner.shutdown_sent.load(Ordering::Acquire) {
            return;
        }
        if resize.submitted.is_some()
            || (resize.applied == Some(resize.requested) && !resize.clear_initial_requested)
        {
            return;
        }
        let command = ResizeCommand {
            size: resize.requested,
            clear_initial: resize.clear_initial_requested,
        };
        match self
            .inner
            .mailbox
            .try_send_control(RuntimeMessage::Resize(command))
        {
            Ok(()) => {
                resize.submitted = Some(command);
                if command.clear_initial {
                    resize.clear_initial_requested = false;
                }
            }
            Err(TrySendError::Full(_)) => {
                self.inner
                    .command_backpressure
                    .store(true, Ordering::Release);
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    fn lock_gesture(&self) -> std::sync::MutexGuard<'_, GestureUpdateState> {
        self.inner
            .gesture
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn submit_requested_drag(&self, gesture: &mut GestureUpdateState) {
        if gesture.queued_generation == Some(gesture.generation) || gesture.requested.is_none() {
            return;
        }
        let generation = gesture.generation;
        match self
            .inner
            .mailbox
            .try_send_control(RuntimeMessage::DragSelection(generation))
        {
            Ok(()) => gesture.queued_generation = Some(generation),
            Err(TrySendError::Full(_)) => self
                .inner
                .command_backpressure
                .store(true, Ordering::Release),
            Err(TrySendError::Disconnected(_)) => gesture.requested = None,
        }
    }

    pub(super) fn render_content(
        &self,
        window_size: TerminalWindowSize,
        _first_visible_row: i32,
        _last_visible_row: i32,
        clear_on_resize: bool,
    ) -> (Content, bool) {
        let window_size = normalized_window_size(window_size);
        let content = self.inner.state.read().content.clone();
        let mut initial_clear_consumed = false;
        if clear_on_resize {
            let mut resize = self
                .inner
                .resize
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let requested_grid_matches = resize.requested.cols == window_size.cols
                && resize.requested.rows == window_size.rows;
            let applied_grid_matches = resize.applied.is_some_and(|applied| {
                applied.cols == window_size.cols && applied.rows == window_size.rows
            });
            let initial_resize = content.cols != window_size.cols
                || content.rows != window_size.rows
                || !requested_grid_matches
                || !applied_grid_matches;
            if clear_on_resize && initial_resize {
                resize.requested = window_size;
                resize.clear_initial_requested = true;
                initial_clear_consumed = true;
                self.submit_requested_resize(&mut resize);
            }
        }
        (content, initial_clear_consumed)
    }

    pub(super) fn modes(&self) -> Modes {
        self.inner.state.read().modes
    }

    pub(super) fn mouse_shape(&self) -> MouseShape {
        self.inner.state.read().content.mouse_shape
    }

    pub(super) fn recent_output_lines(&self) -> Arc<[String]> {
        self.inner.recent_output_lines.read().clone()
    }

    #[cfg(test)]
    pub(super) fn runtime_finished_for_test(&self) -> bool {
        self.inner.mailbox.is_closed()
    }

    pub(super) fn kitty_placements(&self) -> Arc<[crate::terminal::kitty::KittyPlacement]> {
        self.inner.state.read().kitty.clone()
    }

    pub(super) fn grid_metrics(&self) -> GridMetrics {
        self.inner.state.read().metrics
    }

    pub(super) fn scroll(&self, scroll: ghostty::Scroll) -> bool {
        #[cfg(test)]
        self.inner.scroll_sends[0].fetch_add(1, Ordering::Relaxed);
        self.inner
            .mailbox
            .try_send_control(RuntimeMessage::Scroll(scroll))
            .is_ok()
    }

    pub(super) fn scroll_to_viewport_row(&self, row: usize) -> Result<(), ScrollRefusal> {
        #[cfg(test)]
        self.inner.scroll_sends[1].fetch_add(1, Ordering::Relaxed);
        match self
            .inner
            .mailbox
            .try_send_control(RuntimeMessage::ScrollToViewportRow(row))
        {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err(ScrollRefusal::Full),
            Err(TrySendError::Disconnected(_)) => Err(ScrollRefusal::Disconnected),
        }
    }

    pub(super) fn published_rows(&self) -> ghostty::ViewportRows {
        self.inner.state.read().content.viewport.clone()
    }

    pub(super) fn press_selection(
        &self,
        kind: SelectionKind,
        pointer: GridPointer,
        seen: Option<ghostty::SeenCell>,
    ) {
        {
            let mut gesture = self.lock_gesture();
            gesture.restart(Some(kind));
        }
        let _ = self
            .inner
            .mailbox
            .try_send_control(RuntimeMessage::PressSelection {
                pointer,
                seen,
                behavior: gesture_behavior(kind),
            });
    }

    pub(super) fn drag_selection(
        &self,
        pointer: GridPointer,
        geometry: SelectionGeometry,
        rectangle: bool,
        seen: Option<ghostty::SeenCell>,
    ) {
        let Some(geometry) = geometry.in_gesture_cells() else {
            return;
        };
        let target = DragTarget {
            pointer,
            geometry,
            rectangle,
            seen,
        };
        let mut gesture = self.lock_gesture();
        if gesture.kind.is_none() {
            return;
        }
        if gesture.requested.as_ref() == Some(&target)
            || (gesture.requested.is_none()
                && gesture
                    .in_flight
                    .as_ref()
                    .is_some_and(|(generation, pending)| {
                        *generation == gesture.generation && *pending == target
                    }))
            || (gesture.requested.is_none()
                && gesture.in_flight.is_none()
                && gesture.applied.as_ref() == Some(&target))
        {
            return;
        }
        gesture.missed = None;
        gesture.requested = Some(target);
        self.submit_requested_drag(&mut gesture);
    }

    pub(super) fn take_missed_drag(&self) -> Option<MissedDrag> {
        self.lock_gesture().missed.take().map(|target| MissedDrag {
            position: target.pointer.position,
            rectangle: target.rectangle,
        })
    }

    pub(super) fn release_selection(&self, point: Option<Point>, seen: Option<ghostty::SeenCell>) {
        if self.lock_gesture().kind.is_none() {
            return;
        }
        let _ = self
            .inner
            .mailbox
            .try_send_control(RuntimeMessage::ReleaseSelection {
                point: point.map(ghostty_point),
                seen,
            });
    }

    pub(super) fn selection_for_copy(&self) -> SelectionCopy {
        let text = match self.request(RuntimeMessage::SelectionText) {
            Some(Err(ghostty::GhosttyError::LimitExceeded { limit, .. })) => {
                return SelectionCopy::TooLarge { limit };
            }
            reply => reply.and_then(Result::ok).flatten(),
        };
        let kind = self.lock_gesture().kind;
        let copied = filter_copyable_selection_text(kind, self.selection_range(), text);
        match copied.filter(|text| !text.is_empty()) {
            Some(text) => SelectionCopy::Text(text),
            None => SelectionCopy::Empty,
        }
    }

    pub(super) fn select_all_text(&self) -> Option<String> {
        {
            let mut gesture = self.lock_gesture();
            gesture.restart(None);
        }
        self.request_within(WHOLE_BUFFER_TIMEOUT, RuntimeMessage::SelectAll)
            .and_then(Result::ok)
            .flatten()
    }

    pub(super) fn bind_runtime(&self, runtime_id: Option<&'static str>) {
        let _ = self
            .inner
            .mailbox
            .try_send_control(RuntimeMessage::BindRuntime(runtime_id));
    }

    pub(super) fn claim(&self, act: ClaimAct) {
        let _ = self
            .inner
            .mailbox
            .try_send_control(RuntimeMessage::Claim(act));
    }

    pub(super) fn clear_history(&self) {
        let _ = self
            .inner
            .mailbox
            .try_send_control(RuntimeMessage::ClearScrollback);
    }

    pub(super) fn reset_terminal(&self) {
        let _ = self
            .inner
            .mailbox
            .try_send_control(RuntimeMessage::ResetTerminal);
    }

    pub(super) fn clear_selection(&self) {
        drop_selection(&self.inner, &mut self.lock_gesture());
    }

    pub(super) fn selection_range(&self) -> Option<SelectionRange> {
        self.inner.state.read().content.selection
    }

    pub(super) fn set_default_cursor(&self, shape: ghostty::CursorShape, blink: bool) -> bool {
        self.inner
            .mailbox
            .try_send_control(RuntimeMessage::SetDefaultCursor { shape, blink })
            .is_ok()
    }

    pub(super) fn set_option_as_alt(&self, enabled: bool) -> bool {
        self.inner.option_as_alt.store(enabled, Ordering::Release);
        self.inner
            .mailbox
            .try_send_control(RuntimeMessage::SetOptionAsAlt(enabled))
            .is_ok()
    }

    pub(super) fn enable_smooth_scroll_overscan(&self) -> bool {
        if self
            .inner
            .smooth_scroll_overscan
            .swap(true, Ordering::AcqRel)
        {
            return true;
        }
        let sent = self
            .inner
            .mailbox
            .try_send_control(RuntimeMessage::EnableSmoothScrollOverscan)
            .is_ok();
        if !sent {
            self.inner
                .smooth_scroll_overscan
                .store(false, Ordering::Release);
        }
        sent
    }

    #[cfg(test)]
    pub(super) fn is_visible(&self) -> bool {
        self.inner.visible.load(Ordering::Acquire)
    }

    pub(super) fn set_visible(&self, visible: bool) {
        if self.inner.visible.swap(visible, Ordering::AcqRel) == visible {
            return;
        }
        let sent = self
            .inner
            .mailbox
            .try_send_control(RuntimeMessage::Visibility(visible))
            .is_ok();
        if !sent && !visible {
            self.inner.visible.store(true, Ordering::Release);
        }
    }

    pub(super) fn refresh_appearance(&self) -> bool {
        self.inner
            .mailbox
            .try_send_control(RuntimeMessage::UpdateAppearance(
                current_ghostty_appearance(),
            ))
            .is_ok()
    }

    pub(super) fn request_hyperlink_at(&self, point: Point, seen: ghostty::SeenCell) -> bool {
        self.inner
            .mailbox
            .try_send_control(RuntimeMessage::HyperlinkHover { point, seen })
            .is_ok()
    }

    pub(super) fn request_pressed_link(
        &self,
        point: Point,
        seen: ghostty::SeenCell,
    ) -> Option<std::sync::mpsc::Receiver<Option<HyperlinkZone>>> {
        let (reply, answer) = sync_channel(1);
        self.inner
            .mailbox
            .try_send_control(RuntimeMessage::HyperlinkPressed { point, seen, reply })
            .ok()?;
        Some(answer)
    }

    pub(super) fn lines_on_screen(&self) -> Vec<GridLineText> {
        let (rows, offset) = {
            let state = self.inner.state.read();
            (state.content.rows, state.content.display_offset)
        };
        let Ok(offset) = i32::try_from(offset) else {
            return Vec::new();
        };
        (0..rows)
            .filter_map(|row| i32::try_from(row).ok())
            .filter_map(|row| self.line_text_at(Point::new(row - offset, 0)))
            .collect()
    }

    pub(super) fn request_links_on_screen(
        &self,
    ) -> Option<std::sync::mpsc::Receiver<Vec<HyperlinkZone>>> {
        let cells: Vec<_> = {
            let state = self.inner.state.read();
            let content = &state.content;
            let offset = i32::try_from(content.display_offset).ok()?;
            content
                .cells
                .chunks(content.cols.max(1))
                .flat_map(|row| {
                    row.iter().enumerate().filter(|(column, cell)| {
                        let follows = column.checked_sub(1).is_some_and(|at| row[at].hyperlink);
                        cell.hyperlink && !follows
                    })
                })
                .filter_map(|(_, cell)| {
                    let point = Point::new(cell.point.line.0 - offset, cell.point.column.0);
                    let seen = content.viewport.cell_at(point.line.0, point.column.0)?;
                    Some((point, seen))
                })
                .collect()
        };
        if cells.is_empty() {
            return None;
        }
        let (reply, answer) = sync_channel(1);
        self.inner
            .mailbox
            .try_send_control(RuntimeMessage::HyperlinksSeen { cells, reply })
            .ok()?;
        Some(answer)
    }

    pub(super) fn line_text_seen(
        &self,
        point: Point,
        seen: &ghostty::SeenCell,
    ) -> Option<GridLineText> {
        let line = self
            .published_rows()
            .line_showing(seen, ghostty::Aim::Line)?;
        let shown = self.line_text_at(Point::new(line, point.column.0))?;
        Some(GridLineText {
            line: point.line,
            ..shown
        })
    }

    pub(super) fn line_text_at(&self, point: Point) -> Option<GridLineText> {
        let state = self.inner.state.read();
        let content = &state.content;
        let viewport_line = point
            .line
            .0
            .checked_add(i32::try_from(content.display_offset).ok()?)?;
        let row = usize::try_from(viewport_line).ok()?;
        let start = row.checked_mul(content.cols)?;
        let cells = content
            .cells
            .get(start..start.checked_add(content.cols)?)
            .filter(|cells| {
                cells
                    .first()
                    .is_some_and(|cell| cell.point.line.0 == viewport_line)
            })?;
        let mut text = String::with_capacity(cells.len());
        let mut char_to_column = Vec::with_capacity(cells.len());
        for cell in cells {
            if cell.flags.contains(CellFlags::WIDE_CHAR_SPACER) {
                continue;
            }
            char_to_column.push(cell.point.column.0);
            text.push(cell.c);
            if let Some(zero_width) = &cell.zerowidth {
                for character in zero_width.iter() {
                    char_to_column.push(cell.point.column.0);
                    text.push(*character);
                }
            }
        }
        Some(GridLineText {
            line: point.line,
            text,
            char_to_column,
        })
    }

    pub(super) fn set_native_search(
        &self,
        query: String,
        selection: ghostty::InitialSelection,
    ) -> bool {
        self.inner
            .mailbox
            .try_send_control(RuntimeMessage::SetNativeSearch { query, selection })
            .is_ok()
    }

    pub(super) fn select_native_search(&self, previous: bool, generation: u64) -> bool {
        self.inner
            .mailbox
            .try_send_control(RuntimeMessage::SelectNativeSearch {
                previous,
                generation,
            })
            .is_ok()
    }

    pub(super) fn native_search_state(&self) -> Arc<crate::search::NativeSearchState> {
        self.inner.state.read().search.clone()
    }

    pub(super) fn search_with_cancel(
        &self,
        query: &str,
        regex: bool,
        cancelled: &AtomicBool,
    ) -> crate::search::SearchResult {
        let mut search = match ghostty::SearchEngine::new(query, regex) {
            Ok(search) => search,
            Err(error) => {
                return crate::search::SearchResult {
                    matches: Vec::new(),
                    regex_error: Some(error.to_string()),
                };
            }
        };
        if search.is_done() {
            return search_result_from_ghostty(search.finish(false));
        }

        let generation = self
            .inner
            .search_generation
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        let mut next_row = 0usize;
        let mut scanned_cells = 0usize;
        loop {
            if cancelled.load(Ordering::Acquire)
                || self.inner.search_generation.load(Ordering::Acquire) != generation
            {
                return search_result_from_ghostty(search.finish(true));
            }
            let remaining = ghostty::MAX_SEARCH_CELLS.saturating_sub(scanned_cells);
            if remaining == 0 {
                return search_result_from_ghostty(search.finish(true));
            }
            let requested_cells = remaining.min(ghostty::SEARCH_CHUNK_CELLS);
            let chunk = self
                .request(|reply| RuntimeMessage::SearchChunk {
                    start_row: next_row,
                    max_cells: requested_cells,
                    reply,
                })
                .and_then(Result::ok);
            let Some(chunk) = chunk else {
                return search_result_from_ghostty(search.finish(true));
            };
            if chunk.next_row == next_row && chunk.next_row < chunk.total_rows {
                return search_result_from_ghostty(search.finish(true));
            }
            scanned_cells =
                scanned_cells.saturating_add(chunk.lines.len().saturating_mul(chunk.cols));
            for line in chunk.lines {
                if !search.push_line(line.line, &line.text, &line.char_to_column) {
                    return search_result_from_ghostty(search.finish(false));
                }
            }
            if chunk.next_row >= chunk.total_rows {
                return search_result_from_ghostty(search.finish(false));
            }
            next_row = chunk.next_row;
        }
    }

    pub(super) fn read_rows(
        &self,
        lines: usize,
        offset: usize,
        timeout: Duration,
    ) -> Result<ScrollbackWindow, TerminalQueryError> {
        let window = self.query_within(timeout, |reply| RuntimeMessage::ReadRows {
            lines,
            offset,
            reply,
        })?;
        Ok(ScrollbackWindow {
            lines: window.lines,
            total_lines: window.total_lines,
            eof: window.eof,
        })
    }

    #[cfg(test)]
    pub(super) fn extract_scrollback(&self) -> Option<String> {
        self.request(RuntimeMessage::ExtractScrollback)
            .and_then(Result::ok)
            .flatten()
    }

    #[cfg(test)]
    pub(super) fn screen_text(&self) -> Option<String> {
        self.request_within(WHOLE_BUFFER_TIMEOUT, RuntimeMessage::ScreenText)
            .and_then(Result::ok)
    }

    pub(super) fn restore_scrollback(&self, text: &str) {
        let _ = self.request(|reply| RuntimeMessage::RestoreScrollback {
            text: text.to_owned(),
            reply,
        });
    }

    #[cfg(test)]
    pub(super) fn scroll_sends_for_test(&self) -> (usize, usize) {
        (
            self.inner.scroll_sends[0].load(Ordering::Relaxed),
            self.inner.scroll_sends[1].load(Ordering::Relaxed),
        )
    }

    #[cfg(test)]
    pub(super) fn stall_runtime_for_test(&self, duration: Duration) {
        let _ = self
            .inner
            .mailbox
            .try_send_control(RuntimeMessage::StallForTest(duration));
    }

    #[cfg(test)]
    pub(super) fn queue_output_for_test(&self, bytes: &[u8]) {
        self.inner
            .mailbox
            .try_send_control(RuntimeMessage::WriteOutput {
                bytes: bytes.to_vec(),
                reply: sync_channel(1).0,
            })
            .unwrap_or_else(|_| panic!("the control queue refused the output"));
    }

    #[cfg(test)]
    pub(super) fn hold_runtime_for_test(&self) -> HeldRuntime {
        let (entered, entered_rx) = sync_channel(1);
        let (release, release_rx) = std::sync::mpsc::channel();
        let timed_out = Arc::new(AtomicBool::new(false));
        self.inner
            .mailbox
            .try_send_control(RuntimeMessage::HoldForTest {
                entered,
                release: release_rx,
                timed_out: Arc::clone(&timed_out),
            })
            .unwrap_or_else(|_| panic!("the control queue refused the hold"));
        entered_rx
            .recv_timeout(Duration::from_secs(30))
            .unwrap_or_else(|_| panic!("the runtime never reached the hold"));
        HeldRuntime { release, timed_out }
    }

    pub(super) fn was_shut_down(&self) -> bool {
        self.inner.shutdown_sent.load(Ordering::Acquire)
    }

    pub(super) fn shutdown(&self) {
        if !self.inner.shutdown_sent.swap(true, Ordering::AcqRel) {
            self.inner.mailbox.refuse_new_input();
            let _ = self
                .inner
                .mailbox
                .try_send_control(RuntimeMessage::Shutdown);
        }
    }

    fn query_within<T>(
        &self,
        timeout: Duration,
        command: impl FnOnce(SyncSender<Result<T, String>>) -> RuntimeMessage,
    ) -> Result<T, TerminalQueryError> {
        let (reply_tx, reply_rx) = sync_channel(1);
        self.inner
            .mailbox
            .try_send_control(command(reply_tx))
            .map_err(|error| match error {
                TrySendError::Full(_) => TerminalQueryError::Busy,
                TrySendError::Disconnected(_) => TerminalQueryError::Unavailable,
            })?;
        match reply_rx.recv_timeout(timeout) {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(reason)) => Err(TerminalQueryError::Failed(reason)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                Err(TerminalQueryError::TimedOut(timeout))
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                Err(TerminalQueryError::Unavailable)
            }
        }
    }

    fn request<T>(&self, command: impl FnOnce(SyncSender<T>) -> RuntimeMessage) -> Option<T> {
        self.request_within(Duration::from_secs(1), command)
    }

    fn request_within<T>(
        &self,
        timeout: Duration,
        command: impl FnOnce(SyncSender<T>) -> RuntimeMessage,
    ) -> Option<T> {
        let (reply_tx, reply_rx) = sync_channel(1);
        self.inner
            .mailbox
            .try_send_control(command(reply_tx))
            .ok()?;
        reply_rx.recv_timeout(timeout).ok()
    }
}

const TERMINFO_NAME: &str = "xterm-256color";

const SCROLLBACK_BYTES_PER_LINE: usize = 1024;

const MAX_SCROLLBACK_BYTES: usize = 128 * 1024 * 1024;

fn option_as_alt(enabled: bool) -> ghostty::OptionAsAlt {
    if enabled {
        ghostty::OptionAsAlt::Always
    } else {
        ghostty::OptionAsAlt::Never
    }
}

fn apply_smooth_scroll_overscan(inner: &SessionInner, terminal: &mut ghostty::DisplayTerminal) {
    if !inner.smooth_scroll_overscan.load(Ordering::Acquire) {
        return;
    }
    request_overscan(terminal, SMOOTH_SCROLL_OVERSCAN);
}

fn request_overscan(terminal: &mut ghostty::DisplayTerminal, (above, below): (u16, u16)) -> bool {
    match terminal.set_overscan(above, below) {
        Ok(()) => true,
        Err(error) => {
            log::warn!(
                target: "paneflow::terminal::ghostty",
                "Ghostty smooth-scroll overscan could not be requested: {error}"
            );
            false
        }
    }
}

#[cfg(test)]
pub(crate) fn encode_key_for_test(
    key: &ghostty::KeyInput,
    option_as_meta: bool,
) -> Option<Vec<u8>> {
    let size = window_size(TerminalWindowSize::new(20, 4, 8, 16)).ok()?;
    let mut terminal =
        ghostty::DisplayTerminal::new(size, 100, ghostty::TerminalAppearance::default()).ok()?;
    configure_embedder_options(&mut terminal, option_as_meta);
    terminal.encode_key(key).ok()
}

fn configure_embedder_options(terminal: &mut ghostty::DisplayTerminal, option_as_meta: bool) {
    let apply = |what: &str, result: ghostty::Result<()>| {
        if let Err(error) = result {
            log::warn!(
                target: "paneflow::terminal::ghostty",
                "Ghostty {what} could not be configured: {error}"
            );
        }
    };
    crate::terminal::kitty::enable(terminal);
    apply("render hold", terminal.enable_render_hold());
    apply(
        "color palette",
        terminal.set_palette(&current_ghostty_palette()),
    );
    apply("terminfo name", terminal.set_terminfo_name(TERMINFO_NAME));
    apply("glyph protocol", terminal.set_glyph_protocol(false));
    apply(
        "option as alt",
        terminal.set_option_as_alt(option_as_alt(option_as_meta)),
    );
    if log::log_enabled!(target: "paneflow::terminal::ghostty", log::Level::Debug) {
        apply(
            "unsupported sequence capture",
            terminal.capture_unknown_sequences(true),
        );
    }
}

fn scrollback_byte_budget(max_scrollback: usize) -> usize {
    max_scrollback
        .saturating_mul(SCROLLBACK_BYTES_PER_LINE)
        .min(MAX_SCROLLBACK_BYTES)
}

fn limit_scrollback_bytes(terminal: &mut ghostty::DisplayTerminal, max_scrollback: usize) {
    if let Err(error) =
        terminal.set_scrollback_max_bytes(Some(scrollback_byte_budget(max_scrollback)))
    {
        log::warn!(
            target: "paneflow::terminal::ghostty",
            "Ghostty scrollback byte budget could not be configured: {error}"
        );
    }
}

fn follow_pty_scrollback_policy(terminal: &mut ghostty::DisplayTerminal) {
    if let Err(error) =
        terminal.set_resize_pull_scrollback(paneflow_host::pty::RESIZE_PULLS_SCROLLBACK)
    {
        log::warn!(
            target: "paneflow::terminal::ghostty",
            "Ghostty resize scrollback policy could not be configured: {error}"
        );
    }
}

fn current_ghostty_palette() -> [ghostty::Rgb; ghostty::PALETTE_LEN] {
    crate::theme::active_ansi_table().terminal.entries
}

pub(in crate::terminal) fn current_host_appearance() -> paneflow_host::SessionAppearance {
    host_appearance(current_ghostty_appearance(), &current_ghostty_palette())
}

fn host_appearance(
    appearance: ghostty::TerminalAppearance,
    palette: &[ghostty::Rgb; ghostty::PALETTE_LEN],
) -> paneflow_host::SessionAppearance {
    let rgb = |color: ghostty::Rgb| [color.r, color.g, color.b];
    paneflow_host::SessionAppearance {
        foreground: rgb(appearance.foreground),
        background: rgb(appearance.background),
        cursor: rgb(appearance.cursor),
        palette: palette.iter().copied().map(rgb).collect(),
        dark: appearance.color_scheme == ghostty::ColorScheme::Dark,
    }
}

fn current_ghostty_appearance() -> ghostty::TerminalAppearance {
    let palette = crate::theme::active_ansi_table();
    let theme = palette.terminal.theme;
    ghostty::TerminalAppearance::new(
        palette.terminal.foreground,
        ghostty_rgb(theme.background),
        ghostty_rgb(theme.cursor),
        if theme.background.l > 0.5 {
            ghostty::ColorScheme::Light
        } else {
            ghostty::ColorScheme::Dark
        },
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_shipped_runtime_timings_keep_their_idle_and_reconnect_delays() {
        assert_eq!(
            super::RuntimeTimings::default(),
            super::RuntimeTimings {
                quiet_after: std::time::Duration::from_secs(1),
                recompression_after: std::time::Duration::from_secs(2),
                first_reconnect_delay: std::time::Duration::from_millis(250),
                longest_reconnect_delay: std::time::Duration::from_secs(5),
                control_retry: std::time::Duration::from_millis(500),
                control_budget: std::time::Duration::from_secs(5),
            }
        );
    }

    use super::super::pty_session::{BackendInputResult, TerminalState};
    use super::*;

    #[test]
    fn reset_and_clear_reach_the_emulator_and_never_the_program() {
        let (mut state, pending) = TerminalState::new_pending(80, 24);
        let runtime_pending = pending.ghostty;
        state.promote();

        state.session_backend().reset_terminal();
        state.session_backend().clear_history();

        let messages = runtime_pending.mailbox.drain();
        assert!(matches!(
            messages.as_slice(),
            [
                RuntimeMessage::ResetTerminal,
                RuntimeMessage::ClearScrollback
            ]
        ));
        assert!(
            !messages
                .iter()
                .any(|message| message.queued_input_bytes().is_some())
        );
    }

    #[test]
    fn a_program_write_replays_as_program_input_after_promotion() {
        let (mut state, pending) = TerminalState::new_pending(80, 24);
        let runtime_pending = pending.ghostty;

        state.write_to_pty(b"typed".to_vec());
        state.write_program_input(b"sent".to_vec());
        state.promote();

        let typed = runtime_pending
            .mailbox
            .recv_timeout(Duration::from_millis(50))
            .unwrap();
        let sent = runtime_pending
            .mailbox
            .recv_timeout(Duration::from_millis(50))
            .unwrap();
        assert!(matches!(typed, RuntimeMessage::Input(bytes) if bytes == b"typed"));
        assert!(matches!(sent, RuntimeMessage::ProgramInput(bytes) if bytes == b"sent"));
    }

    #[test]
    fn promotion_replays_pending_input_once_in_order_and_enforces_cap() {
        let (mut state, pending) = TerminalState::new_pending(80, 24);
        let runtime_pending = pending.ghostty;

        state.write_to_pty(b"first".to_vec());
        state.write_to_pty(b"second".to_vec());
        state.write_to_pty(vec![b'x'; MAX_QUEUED_INPUT_BYTES]);
        assert!(matches!(
            runtime_pending.mailbox.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));

        state.promote();
        let first = runtime_pending
            .mailbox
            .recv_timeout(Duration::from_millis(50))
            .unwrap();
        let second = runtime_pending
            .mailbox
            .recv_timeout(Duration::from_millis(50))
            .unwrap();
        assert!(matches!(first, RuntimeMessage::Input(bytes) if bytes == b"first"));
        assert!(matches!(second, RuntimeMessage::Input(bytes) if bytes == b"second"));
        assert!(matches!(
            runtime_pending.mailbox.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));
    }

    #[test]
    fn a_refused_overscan_request_keeps_the_previous_overscan() {
        let size = window_size(TerminalWindowSize::new(20, 4, 8, 16)).unwrap();
        let mut terminal =
            ghostty::DisplayTerminal::new(size, 100, ghostty::TerminalAppearance::default())
                .unwrap();
        assert!(request_overscan(&mut terminal, SMOOTH_SCROLL_OVERSCAN));
        let accepted = terminal.overscan_request().unwrap();
        assert_eq!((accepted.above, accepted.below), (10, 10));
        assert!(!request_overscan(&mut terminal, (u16::MAX, 3)));
        assert_eq!(terminal.overscan_request().unwrap(), accepted);
    }

    #[test]
    fn command_backpressure_retries_structured_key_without_raw_fallback() {
        let (mut state, pending) = TerminalState::new_pending(80, 24);
        let runtime_pending = pending.ghostty;
        let session = state.ghostty_session();
        state.promote();
        for _ in 0..CONTROL_CAPACITY {
            assert!(session.write(vec![b'x']).is_sent());
        }

        let key = ghostty::KeyInput {
            key: ghostty::Key::Function(5),
            action: ghostty::KeyAction::Press,
            modifiers: ghostty::Modifiers::CONTROL,
            consumed_modifiers: ghostty::Modifiers::empty(),
            text: String::new(),
            unshifted_codepoint: None,
            composing: false,
        };
        assert_eq!(
            state.write_ghostty_key(
                (21, 22),
                None,
                key.clone(),
                true,
                BottomReturn::NotNeeded,
                KeyReader::Anyone
            ),
            BackendInputResult::Accepted
        );
        let saturated = runtime_pending.mailbox.drain();
        assert_eq!(saturated.len(), CONTROL_CAPACITY);
        assert!(
            saturated
                .iter()
                .all(|message| matches!(message, RuntimeMessage::Input(bytes) if bytes == b"x"))
        );

        state.process_backend_wakeup();
        assert!(matches!(
            runtime_pending.mailbox.try_recv(),
            Ok(RuntimeMessage::KeyInput(retried)) if retried.params.workspace_id == 21 && retried.params.surface_id == Some(22) && retried.params.option_as_meta && paneflow_host::client_key::from_wire(retried.params.key.clone()).unwrap() == key
        ));
    }

    #[test]
    fn a_key_held_back_by_a_full_queue_leaves_a_selection_made_after_it() {
        let (mut state, pending) = TerminalState::new_pending(80, 24);
        let mailbox = pending.ghostty.mailbox;
        let session = state.ghostty_session();
        state.promote();
        let geometry = SelectionGeometry {
            columns: 80,
            screen_lines: 24,
            display_offset: 0,
            cell_width: 8.0,
            line_height: 16.0,
        };
        let press = |line: f32| {
            let pointer = geometry.pointer_at((24.0, line * 16.0));
            session.press_selection(SelectionKind::Simple, pointer, None);
        };
        press(2.0);
        while session.write(vec![b'x']).is_sent() {}
        assert_eq!(
            state.write_ghostty_key(
                (1, 1),
                None,
                option_a_key(),
                false,
                BottomReturn::NotNeeded,
                KeyReader::Anyone
            ),
            BackendInputResult::Accepted
        );
        mailbox.drain();
        press(5.0);
        mailbox.drain();
        let selection = SelectionRange {
            start: Point::new(5, 3),
            end: Point::new(5, 9),
            is_block: false,
        };
        update_shared_selection(&session.inner, Some(selection));

        state.process_backend_wakeup();
        let sent = mailbox.drain();
        let Some(RuntimeMessage::KeyInput(key)) = sent.first() else {
            panic!("the held key is sent");
        };
        drop_selection_typed_over(&session.inner, key.selection_generation);
        assert!(mailbox.drain().is_empty());
    }

    fn option_a_key() -> ghostty::KeyInput {
        let text = if cfg!(target_os = "macos") {
            "\u{e5}"
        } else {
            "a"
        };
        ghostty::KeyInput {
            key: ghostty::Key::Character('a'),
            action: ghostty::KeyAction::Press,
            modifiers: ghostty::Modifiers::ALT,
            consumed_modifiers: ghostty::Modifiers::empty(),
            text: text.to_string(),
            composing: false,
            unshifted_codepoint: Some('a'),
        }
    }

    fn embedder_terminal(option_as_meta: bool) -> ghostty::DisplayTerminal {
        let size = window_size(TerminalWindowSize::new(20, 4, 8, 16)).expect("window size");
        let mut terminal =
            ghostty::DisplayTerminal::new(size, 100, ghostty::TerminalAppearance::default())
                .expect("terminal");
        configure_embedder_options(&mut terminal, option_as_meta);
        terminal
    }

    #[test]
    fn desktop_terminals_neither_answer_nor_report_program_status() {
        let mut terminal = embedder_terminal(false);
        terminal
            .feed(b"\x1b]7501;?\x1b\\\x1b]7501;state=working\x1b\\\x1b]133;A\x1b\\")
            .expect("status sequences parse");

        let events = terminal.drain_events();
        assert!(
            !events.iter().any(|event| matches!(
                event,
                ghostty::BackendEvent::WritePty(_) | ghostty::BackendEvent::SemanticPrompt { .. }
            )),
            "{events:?}"
        );
        assert!(terminal.program_status().is_empty());
    }

    #[test]
    fn a_program_reset_in_an_output_batch_publishes_at_once() {
        let size = TerminalWindowSize::new(20, 4, 8, 16);
        let (session, _pending, _events_rx) = GhosttySession::pending(size);
        let mut terminal = embedder_terminal(false);
        let mailbox = RuntimeMailbox::new();
        let mut gate = PublishGate::new();
        gate.publish_now(&session.inner, &mut terminal)
            .expect("first frame");

        process_output_batch(
            &session.inner,
            &mailbox,
            &mut terminal,
            &mut None,
            &mut crate::terminal::marks::Osc133Scanner::default(),
            &mut crate::terminal::service_detector::ServiceOutputTail::default(),
            &mut None,
            &mut false,
            &mut gate,
            b"\x1bc".to_vec(),
        )
        .expect("reset batch");

        assert_eq!(
            gate.next_wake(Instant::now()),
            None,
            "the reset frame is already published"
        );
    }

    fn last_prompt_row(session: &GhosttySession) -> Option<i64> {
        session
            .inner
            .marks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .prompt_before(i64::MAX)
    }

    #[test]
    fn a_prompt_mark_lands_on_its_own_row_when_output_follows_it_in_the_batch() {
        let size = TerminalWindowSize::new(20, 4, 8, 16);
        let (session, _pending, _events_rx) = GhosttySession::pending(size);
        let mut terminal = embedder_terminal(false);
        let mailbox = RuntimeMailbox::new();
        let mut gate = PublishGate::new();
        gate.publish_now(&session.inner, &mut terminal)
            .expect("first frame");

        process_output_batch(
            &session.inner,
            &mailbox,
            &mut terminal,
            &mut None,
            &mut crate::terminal::marks::Osc133Scanner::default(),
            &mut crate::terminal::service_detector::ServiceOutputTail::default(),
            &mut None,
            &mut false,
            &mut gate,
            b"out-1\r\nout-2\r\n\x1b]133;A\x07$ ls\r\nlisting".to_vec(),
        )
        .expect("output batch");

        assert_eq!(last_prompt_row(&session), Some(2));
    }

    #[test]
    fn clearing_the_scrollback_forgets_the_prompt_marks() {
        let size = TerminalWindowSize::new(20, 4, 8, 16);
        let (session, _pending, _events_rx) = GhosttySession::pending(size);
        let mut terminal = embedder_terminal(false);
        let mailbox = RuntimeMailbox::new();
        let mut gate = PublishGate::new();
        gate.publish_now(&session.inner, &mut terminal)
            .expect("first frame");
        process_output_batch(
            &session.inner,
            &mailbox,
            &mut terminal,
            &mut None,
            &mut crate::terminal::marks::Osc133Scanner::default(),
            &mut crate::terminal::service_detector::ServiceOutputTail::default(),
            &mut None,
            &mut false,
            &mut gate,
            b"out\r\n\x1b]133;A\x07$ ".to_vec(),
        )
        .expect("output batch");
        assert_eq!(last_prompt_row(&session), Some(1));

        handle_terminal_command(
            &session.inner,
            &mut terminal,
            &mut gate,
            RuntimeMessage::ClearScrollback,
        );

        assert_eq!(last_prompt_row(&session), None);
    }

    #[test]
    fn desktop_terminals_capture_render_holds_and_bare_terminals_do_not() {
        let mut terminal = embedder_terminal(false);
        terminal.feed(b"\x1b[?2026h").expect("hold opens");
        assert!(terminal.render_hold().is_some());

        let snapshot = terminal.encode_snapshot().expect("checkpoint");
        let size = TerminalWindowSize::new(20, 4, 8, 16);
        let mut restored =
            restore_terminal_from_checkpoint(&snapshot, size, false).expect("checkpoint restores");
        restored
            .feed(b"\x1b[?2026l\x1b[?2026h")
            .expect("hold reopens");
        assert!(restored.render_hold().is_some());

        let size = window_size(size).expect("window size");
        let mut bare =
            ghostty::DisplayTerminal::new(size, 100, ghostty::TerminalAppearance::default())
                .expect("terminal");
        bare.feed(b"\x1b[?2026h").expect("mode parses");
        assert!(bare.synchronized_output().expect("mode query"));
        assert!(bare.render_hold().is_none());
    }

    #[test]
    fn a_checkpoint_taken_mid_hold_attaches_with_synchronized_output_reset() {
        let mut terminal = embedder_terminal(false);
        terminal
            .feed(b"finished\x1b[?2026h\x1b[H\x1b[2Jhalf")
            .expect("hold opens");
        assert!(terminal.synchronized_output().expect("mode query"));
        let snapshot = terminal.encode_snapshot().expect("checkpoint");

        let mut restored = restore_terminal_from_checkpoint(
            &snapshot,
            TerminalWindowSize::new(20, 4, 8, 16),
            false,
        )
        .expect("checkpoint restores");

        assert!(!restored.synchronized_output().expect("mode query"));
        assert!(restored.render_hold().is_none());
        restored.feed(b"\x1b[?2026h").expect("next redraw");
        assert!(
            restored.render_hold().is_some(),
            "the program's next BSU opens a hold with its own deadline"
        );
    }

    #[test]
    fn a_host_mirror_pulls_scrollback_on_resize_except_behind_conpty() {
        let size = TerminalWindowSize::new(10, 3, 8, 16);
        let bare = ghostty::DisplayTerminal::new(
            window_size(size).expect("window size"),
            100,
            ghostty::TerminalAppearance::default(),
        )
        .expect("terminal");
        let snapshot = bare.encode_snapshot().expect("checkpoint");
        let mut mirror =
            restore_terminal_from_checkpoint(&snapshot, size, false).expect("restores");
        mirror.feed(b"one\r\ntwo\r\nthree\r\nfour").expect("lines");
        mirror
            .resize(window_size(TerminalWindowSize::new(10, 4, 8, 16)).expect("window size"))
            .expect("rows grow");
        let top = mirror.line_texts(&[0]).expect("top row");
        let pulled = top[0].1.trim_end() == "one";
        assert_eq!(pulled, paneflow_host::pty::RESIZE_PULLS_SCROLLBACK);
        assert_eq!(pulled, !cfg!(windows));
    }

    #[test]
    fn an_attached_checkpoint_restores_its_history_compressed() {
        let size = TerminalWindowSize::new(80, 24, 8, 16);
        let mut source = ghostty::DisplayTerminal::new(
            window_size(size).expect("window size"),
            10_000,
            ghostty::TerminalAppearance::default(),
        )
        .expect("terminal");
        source.set_scrollback_max_bytes(None).expect("unbounded");
        let mut output = Vec::new();
        for line in 0..5_000 {
            output.extend_from_slice(format!("attached {line:04}\r\n").as_bytes());
        }
        source.feed(&output).expect("history");
        let snapshot = source.encode_snapshot().expect("checkpoint");

        let mut restored =
            restore_terminal_from_checkpoint(&snapshot, size, false).expect("restores");
        let usage = restored.memory_usage().expect("memory usage");
        if usage.compression_supported {
            assert!(usage.primary_compressed_pages > 0, "{usage:?}");
        } else {
            assert_eq!(usage.primary_compressed_pages, 0, "{usage:?}");
        }
        let history = restored.snapshot().expect("snapshot").history_size;
        let oldest = -i32::try_from(history).expect("history fits i32");
        assert_eq!(
            restored.line_texts(&[oldest]).expect("oldest row")[0]
                .1
                .trim_end(),
            "attached 0000"
        );
    }

    #[test]
    fn the_embedder_options_keep_glyph_protocol_queries_unanswered() {
        let mut terminal = embedder_terminal(false);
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

    #[test]
    fn option_as_meta_reaches_the_key_encoder() {
        let composed: &[u8] = if cfg!(target_os = "macos") {
            "\u{e5}".as_bytes()
        } else {
            b"\x1ba"
        };
        let mut terminal = embedder_terminal(true);
        assert_eq!(
            terminal.encode_key(&option_a_key()).expect("encode"),
            b"\x1ba"
        );
        let mut terminal = embedder_terminal(false);
        assert_eq!(
            terminal.encode_key(&option_a_key()).expect("encode"),
            composed
        );

        let (session, _pending, _events) =
            GhosttySession::pending(TerminalWindowSize::new(20, 4, 8, 16));
        assert!(session.set_option_as_alt(true));
        assert!(session.inner.option_as_alt.load(Ordering::Acquire));
        let mut gate = PublishGate::new();
        let outcome = handle_terminal_command(
            &session.inner,
            &mut terminal,
            &mut gate,
            RuntimeMessage::SetOptionAsAlt(true),
        );
        assert!(matches!(outcome, CommandOutcome::Handled));
        assert_eq!(
            terminal.encode_key(&option_a_key()).expect("encode"),
            b"\x1ba"
        );

        let snapshot = terminal.encode_snapshot().expect("checkpoint");
        let size = TerminalWindowSize::new(20, 4, 8, 16);
        let mut restored =
            restore_terminal_from_checkpoint(&snapshot, size, true).expect("checkpoint restores");
        assert_eq!(
            restored.encode_key(&option_a_key()).expect("encode"),
            b"\x1ba"
        );
    }
}
