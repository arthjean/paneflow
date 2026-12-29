use paneflow_api::methods::surface::{EventParams, MouseAction, SurfaceEvent};
use std::borrow::Cow;
use std::collections::VecDeque;
use std::io;
use std::sync::Arc;
use std::time::Instant;

use futures::channel::mpsc::UnboundedReceiver;

use super::clipboard_gate::ClipboardGate;
use super::ghostty_session::{
    BottomReturn, GhosttyInputSendResult, GhosttyRuntimePending, GhosttySession, GhosttyUiEvent,
    KeyReader, MissedDrag, ProgramNotification, UserScroll,
};
use super::host_link::{HostLinkState, HostedAttachment, HostedSession};
use super::marks::SharedMarkRing;
use super::scroll_motion::ScrollRefusal;
use super::service_detector::{ServiceInfo, detect_framework, parse_service_line};
use super::types::{
    Content, GridLineText, GridMetrics, GridPointer, HyperlinkZone, Line, Modes, MouseShape, Point,
    SelectionGeometry, SelectionKind, ShellQuoting, TerminalWindowSize,
};
use crate::limits::MAX_OSC52_BYTES;
#[cfg(test)]
use paneflow_config::schema::TerminalConfig;
use paneflow_config::schema::{SessionGeneration, SessionId, TerminalSurfaceProfile};
use paneflow_host::InputOrigin;
use paneflow_terminal_ghostty::{Scroll as GhosttyScroll, SeenCell};

type ResolvedHoverLink = (Point, SeenCell, Option<HyperlinkZone>);

mod diagnostics;
mod session_backend;
mod spawn_env;

pub use diagnostics::*;
pub(crate) use session_backend::*;
pub(super) use spawn_env::*;

#[cfg(test)]
const DEFAULT_SCROLLBACK_LINES: usize = TerminalConfig::DEFAULT_SCROLLBACK_LINES;
const MAX_PENDING_CLIPBOARD_OPS: usize = 8;
const MAX_PENDING_NOTIFICATIONS: usize = 8;
pub(crate) const PROGRESS_STALE_AFTER: std::time::Duration = std::time::Duration::from_secs(15);

#[cfg(test)]
fn resolved_scrollback_lines(profile: TerminalSurfaceProfile) -> usize {
    paneflow_config::loader::load_config()
        .terminal
        .unwrap_or(TerminalConfig {
            scrollback_lines: Some(DEFAULT_SCROLLBACK_LINES),
            ..Default::default()
        })
        .resolved_scrollback_lines_for_profile(profile)
}

#[derive(Clone)]
enum PendingTerminalInput {
    Raw(Cow<'static, [u8]>, InputOrigin),
    Key(super::ghostty_session::TypedKey),
    Surface(EventParams),
    Paste {
        target: (u64, u64),
        text: String,
        allow_unsafe: bool,
        bottom_return: BottomReturn,
    },
}

impl PendingTerminalInput {
    fn queued_bytes(&self) -> usize {
        match self {
            Self::Raw(bytes, _) => bytes.len(),
            Self::Key(key) => super::ghostty_session::key_input_bytes(&key.params),
            Self::Surface(params) => super::ghostty_session::surface_input_bytes(params),
            Self::Paste { text, .. } => text.len(),
        }
    }

    fn queue_limit(&self) -> usize {
        match self {
            Self::Raw(..) | Self::Paste { .. } => {
                MAX_PENDING_INPUT_BYTES - INPUT_CONTROL_RESERVE_BYTES
            }
            Self::Key(key)
                if matches!(
                    key.params.key.action,
                    paneflow_api::client_key::KeyAction::Release
                ) =>
            {
                MAX_PENDING_INPUT_BYTES
            }
            Self::Surface(EventParams {
                event:
                    SurfaceEvent::Mouse {
                        action: MouseAction::Release,
                        ..
                    }
                    | SurfaceEvent::Focus { .. },
                ..
            }) => MAX_PENDING_INPUT_BYTES,
            Self::Key(_) | Self::Surface(_) => {
                MAX_PENDING_INPUT_BYTES - INPUT_CONTROL_RESERVE_BYTES
            }
        }
    }

    fn typed_by_the_user(&self) -> bool {
        match self {
            Self::Raw(_, origin) => *origin == InputOrigin::Typed,
            Self::Paste { .. } => true,
            Self::Key(key) => !matches!(
                key.params.key.action,
                paneflow_api::client_key::KeyAction::Release
            ),
            Self::Surface(_) => false,
        }
    }

    fn belongs_to_a_typed_line(&self) -> bool {
        let only_scrolls = matches!(
            self,
            Self::Key(key) if matches!(key.bottom_return, BottomReturn::UnlessBound(_))
        );
        self.typed_by_the_user() && !only_scrolls
    }

    fn fits_after(&self, queued_bytes: usize) -> bool {
        queued_bytes.saturating_add(self.queued_bytes()) <= self.queue_limit()
    }

    fn paste_params(
        (workspace_id, surface_id): (u64, u64),
        text: &str,
        confirmed: bool,
    ) -> EventParams {
        EventParams {
            attachment: None,
            run: None,
            workspace_id,
            surface_id,
            event: SurfaceEvent::Paste {
                text: text.to_owned(),
                require_bracketed: !confirmed && text.contains(['\n', '\r']),
            },
        }
    }

    fn try_send(&self, ghostty: &GhosttySession) -> GhosttyInputSendResult {
        match self {
            Self::Raw(bytes, origin) => ghostty.write_from(bytes.clone().into_owned(), *origin),
            Self::Key(key) => ghostty.write_key(key.clone()),
            Self::Surface(params) => {
                ghostty.write_surface_event(params.clone(), BottomReturn::NotNeeded)
            }
            Self::Paste {
                target,
                text,
                allow_unsafe,
                bottom_return,
            } => ghostty.write_surface_event(
                Self::paste_params(*target, text, *allow_unsafe),
                *bottom_return,
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BackendInputResult {
    Accepted,
    Rejected,
}

pub struct TerminalState {
    pub session_id: SessionId,
    pub(crate) remote: bool,
    pub(crate) on_another_host: bool,
    pub(crate) hosted: Option<HostedSession>,
    pub(crate) host_link: HostLinkState,
    stream_link: HostLinkState,
    control_stalled: bool,
    control_cut: bool,
    last_typed_at: std::cell::Cell<Option<Instant>>,
    ghostty: GhosttySession,
    ghostty_events_rx: Option<UnboundedReceiver<GhosttyUiEvent>>,
    backend_failure: Option<TerminalBackendFailureDiagnostics>,
    pub(crate) marks: SharedMarkRing,
    last_prompt_seq: u64,
    pub exited: Option<i32>,
    resolved_hover_link: Option<ResolvedHoverLink>,
    keyboard_input_sent: std::sync::atomic::AtomicBool,
    pub exit_signal: Option<String>,
    pub child_pid: u32,
    pub title: String,
    pub current_cwd: Option<String>,
    pub reported_cwd: Option<String>,
    pub progress: Option<crate::terminal::types::ProgressReport>,
    progress_reported_at: Option<std::time::Instant>,
    pub custom_name: Option<String>,
    pub detected_agent: Option<crate::agent_launcher::TerminalAgent>,
    pub agent_confirmed: bool,
    pub agent_declared_until: Option<std::time::Instant>,
    pub declared_status: Option<paneflow_host::program_status::DeclaredStatus>,
    pub program_status_reported: bool,
    pub program_title: Option<String>,
    pub pane_facts: paneflow_host::pane_facts::PaneFacts,
    pub(crate) full_command: Option<ForegroundCommand>,
    pub font_size_override: Option<f32>,
    pub osc52_mode: Osc52Mode,
    pub(super) focused_since: Option<Instant>,
    clipboard_gate: Arc<ClipboardGate>,
    pub(super) shell_quoting: ShellQuoting,
    pub(super) pending_clipboard_ops: Vec<String>,
    pub(super) pending_notifications: Vec<ProgramNotification>,
    pub(super) bell_rang: bool,
    pub(super) progress_started: bool,
    pub(super) pending_host_notices: Vec<String>,
    pub(super) host_notices_over: Vec<&'static str>,
    pub(super) return_to_bottom: Option<UserScroll>,
    pub cursor_blinking: bool,
    pub dirty: bool,
    pub output_generation: u64,
    pub(super) last_activity_burst: Option<std::time::Instant>,
    cwd_poll_ticks: u32,
    reported_ports: std::collections::HashSet<u16>,
    #[cfg(debug_assertions)]
    pub(crate) last_keystroke_at: Option<std::time::Instant>,
    pending_input: std::sync::Mutex<VecDeque<PendingTerminalInput>>,
    pub(super) osc52_policy: paneflow_config::schema::Osc52ClipboardConfig,
}

const MAX_PENDING_INPUT_BYTES: usize = 1024 * 1024;
const INPUT_CONTROL_RESERVE_BYTES: usize = 64 * 1024;

const SPAWN_FAILURE_SCROLLBACK_LINES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ForegroundCommand {
    pid: u32,
    name: String,
    line: Option<String>,
}

impl TerminalState {
    pub(crate) fn session_backend(&self) -> TerminalSessionBackend {
        TerminalSessionBackend::new(self.ghostty.clone())
    }

    pub(super) fn ghostty_session(&self) -> GhosttySession {
        self.ghostty.clone()
    }

    pub(crate) fn take_backend_events(&mut self) -> TerminalBackendEvents {
        TerminalBackendEvents(self.ghostty_events_rx.take())
    }

    pub(crate) fn has_backend_events(&self) -> bool {
        self.ghostty_events_rx.is_some()
    }

    pub(crate) fn process_backend_event(&mut self, event: TerminalBackendEvent) {
        self.process_ghostty_event(event.0);
    }

    pub(crate) fn process_backend_wakeup(&mut self) {
        self.dirty = true;
        self.output_generation = self.output_generation.saturating_add(1);
        self.flush_ghostty_pending_input();
        self.ghostty.retry_backpressured_commands();
    }

    pub(crate) fn notify_window_size(&self, size: TerminalWindowSize) {
        self.ghostty.resize(size);
    }

    pub(crate) fn claim_terminal(&self) {
        self.ghostty
            .claim(super::ghostty_session::ClaimAct::Discrete);
    }

    pub(crate) fn touch_terminal(&self) {
        self.ghostty
            .claim(super::ghostty_session::ClaimAct::Repeated);
    }

    pub(crate) fn claim_terminal_on_window_resize(&self) {
        self.ghostty
            .claim(super::ghostty_session::ClaimAct::WindowResize);
    }

    fn promoted_osc52_mode(&self) -> Osc52Mode {
        match self.osc52_policy {
            paneflow_config::schema::Osc52ClipboardConfig::Copy => Osc52Mode::CopyOnly,
            paneflow_config::schema::Osc52ClipboardConfig::Off => Osc52Mode::Disabled,
        }
    }

    #[cfg(test)]
    pub(super) fn queued_pastes(&self) -> Vec<(String, bool)> {
        self.pending_input
            .lock()
            .map(|pending| {
                pending
                    .iter()
                    .filter_map(|input| match input {
                        PendingTerminalInput::Paste {
                            text, allow_unsafe, ..
                        } => Some((text.clone(), *allow_unsafe)),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn promote_hosted(&mut self, hosted: HostedAttachment) {
        if let super::host_link::HostRoute::Local(endpoint) = hosted.attachment.route {
            self.child_pid = hosted.pid;
            self.current_cwd = Some(hosted.cwd);
            self.hosted = Some(HostedSession {
                endpoint,
                generation: hosted.attachment.generation,
            });
        }
        self.promote();
    }

    pub(super) fn promote(&mut self) {
        self.ghostty.promote();
        self.mark_host_link(HostLinkState::Attached);
        self.set_osc52_mode(self.promoted_osc52_mode());
        self.cursor_blinking = true;
        self.dirty = true;
        self.flush_ghostty_pending_input();
    }

    pub(crate) fn exit_overlay_code(&self) -> Option<i32> {
        if matches!(self.host_link, HostLinkState::Ended(_)) {
            return None;
        }
        self.exited
    }

    pub(super) fn mark_host_link(&mut self, state: HostLinkState) {
        self.stream_link = state;
        let streaming = matches!(
            self.stream_link,
            HostLinkState::Attached | HostLinkState::CatchingUp
        );
        let state = if (self.control_stalled && streaming)
            || (self.control_cut && self.stream_link.accepts_input())
        {
            HostLinkState::Reconnecting
        } else {
            self.stream_link.clone()
        };
        if !state.accepts_input()
            && let Ok(mut pending) = self.pending_input.lock()
        {
            pending.clear();
        }
        if matches!(
            state,
            HostLinkState::Ended(_) | HostLinkState::Unavailable(_)
        ) {
            self.cursor_blinking = false;
            self.progress = None;
        }
        self.host_link = state;
        self.dirty = true;
    }

    pub(super) fn guard_typing_begun_in(&self, previous: &Self) {
        let last_typed_at = previous.last_typed_at.get();
        self.last_typed_at.set(last_typed_at);
        self.ghostty.guard_the_typing_under_way(last_typed_at);
    }

    pub(super) fn mark_control_cut(&mut self, cut: bool) -> bool {
        if self.control_cut == cut {
            return false;
        }
        self.control_cut = cut;
        self.mark_host_link(self.stream_link.clone());
        true
    }

    pub(crate) fn hosted_stop_target(
        &self,
    ) -> Option<(std::path::PathBuf, SessionId, SessionGeneration)> {
        let hosted = self.hosted.as_ref()?;
        Some((
            hosted.endpoint.clone(),
            self.session_id.clone(),
            hosted.generation,
        ))
    }

    fn flush_ghostty_pending_input(&self) {
        if !self.ghostty.is_promoted() {
            return;
        }
        let Ok(mut pending) = self.pending_input.lock() else {
            return;
        };
        while let Some(input) = pending.front().cloned() {
            match input.try_send(&self.ghostty) {
                GhosttyInputSendResult::Sent => {
                    pending.pop_front();
                }
                GhosttyInputSendResult::Full => break,
                GhosttyInputSendResult::Closed => {
                    let discarded = pending.len();
                    pending.clear();
                    log::warn!(
                        target: "paneflow::terminal::ghostty",
                        "Ghostty input closed with {discarded} deferred events"
                    );
                    break;
                }
            }
        }
    }

    pub(super) fn report_spawn_failure(
        &mut self,
        failure: TerminalBackendFailureDiagnostics,
        message: &str,
    ) {
        self.backend_failure = Some(failure);
        self.ghostty.shutdown();

        let size = self.ghostty.requested_window_size();
        let (session, pending, events_rx) =
            GhosttySession::pending_with_clipboard_gate(size, self.clipboard_gate.clone());
        if let Err(error) = session.start_display(pending, SPAWN_FAILURE_SCROLLBACK_LINES) {
            log::error!(
                target: "paneflow::terminal::ghostty",
                "could not open the spawn-failure pane: {error}"
            );
            return;
        }

        self.marks = session.marks();
        self.ghostty = session;
        self.ghostty_events_rx = Some(events_rx);
        self.write_output(message.as_bytes());
        self.dirty = true;
    }

    pub fn backend_diagnostics(&self) -> TerminalBackendDiagnostics {
        let identity = paneflow_terminal_ghostty::build_identity();
        TerminalBackendDiagnostics {
            failure: self.backend_failure.clone(),
            target_triple: env!("PANEFLOW_TARGET_TRIPLE"),
            ghostty: GhosttyBuildDiagnostics {
                version: paneflow_terminal_ghostty::GHOSTTY_APP_VERSION,
                source_sha: identity.source_sha,
                api_version: identity.api_version,
                zig_version: identity.zig_version,
                optimization: identity.optimization,
                simd: identity.simd,
            },
        }
    }

    #[cfg(test)]
    pub(super) fn new_pending(cols: usize, rows: usize) -> (Self, PendingTerminalBackend) {
        Self::new_pending_with_shell_quoting(cols, rows, ShellQuoting::default_for_platform())
    }

    pub(super) fn new_pending_with_shell_quoting(
        cols: usize,
        rows: usize,
        shell_quoting: ShellQuoting,
    ) -> (Self, PendingTerminalBackend) {
        Self::build_display_only(cols, rows, shell_quoting)
    }

    #[cfg(test)]
    pub fn new_display_only(rows: usize, cols: usize) -> Self {
        Self::new_display_only_with_profile(rows, cols, TerminalSurfaceProfile::Normal)
    }

    #[cfg(test)]
    pub fn new_display_only_with_profile(
        rows: usize,
        cols: usize,
        profile: TerminalSurfaceProfile,
    ) -> Self {
        let (state, pending) =
            Self::build_display_only(cols, rows, ShellQuoting::default_for_platform());
        if let Err(error) = state
            .ghostty
            .start_display(pending.ghostty, resolved_scrollback_lines(profile))
        {
            log::error!(
                target: "paneflow::terminal::ghostty",
                "could not start the display-only runtime: {error}"
            );
        }
        state
    }

    fn build_display_only(
        cols: usize,
        rows: usize,
        shell_quoting: ShellQuoting,
    ) -> (Self, PendingTerminalBackend) {
        crate::user_clipboard::look();
        let clipboard_gate = Arc::new(ClipboardGate::default());
        let (ghostty, runtime_pending, events_rx) = GhosttySession::pending_with_clipboard_gate(
            TerminalWindowSize::new(cols, rows, 0, 0),
            clipboard_gate.clone(),
        );
        let marks = ghostty.marks();
        let state = Self {
            session_id: SessionId::new(),
            remote: false,
            on_another_host: false,
            hosted: None,
            host_link: HostLinkState::Attaching,
            stream_link: HostLinkState::Attaching,
            control_stalled: false,
            control_cut: false,
            last_typed_at: std::cell::Cell::default(),
            ghostty,
            ghostty_events_rx: Some(events_rx),
            backend_failure: None,
            marks,
            last_prompt_seq: 0,
            exited: None,
            keyboard_input_sent: std::sync::atomic::AtomicBool::new(false),
            exit_signal: None,
            resolved_hover_link: None,
            child_pid: 0,
            current_cwd: None,
            reported_cwd: None,
            progress: None,
            progress_reported_at: None,
            custom_name: None,
            detected_agent: None,
            agent_confirmed: false,
            agent_declared_until: None,
            declared_status: None,
            program_status_reported: false,
            program_title: None,
            pane_facts: Default::default(),
            full_command: None,
            font_size_override: None,
            osc52_mode: Osc52Mode::Disabled,
            focused_since: None,
            clipboard_gate,
            shell_quoting,
            pending_clipboard_ops: Vec::new(),
            pending_notifications: Vec::new(),
            bell_rang: false,
            progress_started: false,
            pending_host_notices: Vec::new(),
            host_notices_over: Vec::new(),
            return_to_bottom: None,
            cursor_blinking: false,
            title: String::from("Terminal"),
            dirty: true,
            output_generation: 0,
            last_activity_burst: None,
            cwd_poll_ticks: 0,
            reported_ports: std::collections::HashSet::new(),
            #[cfg(debug_assertions)]
            last_keystroke_at: None,
            pending_input: std::sync::Mutex::new(VecDeque::new()),
            osc52_policy: paneflow_config::schema::Osc52ClipboardConfig::Copy,
        };
        (
            state,
            PendingTerminalBackend {
                ghostty: runtime_pending,
            },
        )
    }

    pub fn write_output(&self, bytes: &[u8]) {
        let mut converted = Vec::with_capacity(bytes.len());
        let mut prev = 0u8;
        for &b in bytes {
            if b == b'\n' && prev != b'\r' {
                converted.push(b'\r');
            }
            converted.push(b);
            prev = b;
        }
        self.ghostty.write_output(&converted);
    }

    #[cfg(test)]
    pub fn sync(&mut self) {
        self.sync_channels();
        if let Some(mut rx) = self.ghostty_events_rx.take() {
            while let Ok(event) = rx.try_recv() {
                self.process_ghostty_event(event);
            }
            self.ghostty_events_rx = Some(rx);
        }
    }

    pub fn sync_channels(&mut self) {
        self.cwd_poll_ticks = self.cwd_poll_ticks.wrapping_add(1);
        if self.cwd_poll_ticks.is_multiple_of(25)
            && let Some(cwd) = self.cwd_now()
        {
            self.current_cwd = Some(cwd.to_string_lossy().into_owned());
        }
    }

    fn record_progress(
        &mut self,
        report: paneflow_terminal_ghostty::ProgressReport,
        now: std::time::Instant,
    ) {
        if report.state == paneflow_terminal_ghostty::ProgressState::Remove {
            self.progress = None;
            self.progress_reported_at = None;
        } else {
            self.progress_started |= self.progress.is_none();
            self.progress = Some(neutral_progress(report));
            self.progress_reported_at = Some(now);
        }
    }

    pub(crate) fn progress_expires_at(&self) -> Option<std::time::Instant> {
        self.progress
            .and(self.progress_reported_at)
            .map(|reported_at| reported_at + PROGRESS_STALE_AFTER)
    }

    pub(crate) fn expire_stale_progress(&mut self, now: std::time::Instant) -> bool {
        if self
            .progress_expires_at()
            .is_none_or(|expires_at| now < expires_at)
        {
            return false;
        }
        self.progress = None;
        self.progress_reported_at = None;
        true
    }

    pub(crate) fn take_resolved_hover_link(&mut self) -> Option<ResolvedHoverLink> {
        self.resolved_hover_link.take()
    }

    pub(crate) fn take_shell_prompt_ready(&mut self) -> bool {
        let seq = self
            .marks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .prompt_start_seq();
        let fired = seq != self.last_prompt_seq;
        self.last_prompt_seq = seq;
        fired
    }

    fn process_ghostty_event(&mut self, event: GhosttyUiEvent) {
        match event {
            GhosttyUiEvent::Wakeup(events) => {
                events.acknowledge_wakeup();
                self.dirty = true;
                self.output_generation = self.output_generation.saturating_add(1);
            }
            GhosttyUiEvent::Title(events) => {
                if let Some(title) = events.take_title() {
                    self.title = title;
                }
            }
            GhosttyUiEvent::WorkingDirectory(events) => {
                if let Some(folder) = events.take_working_directory()
                    && !self.names_files_elsewhere()
                {
                    let read_from_the_process = folder
                        .reported_in_skipped_text
                        .then(|| self.cwd_now())
                        .flatten()
                        .map(|cwd| cwd.to_string_lossy().into_owned());
                    self.reported_cwd = Some(folder.path.clone());
                    self.current_cwd = Some(read_from_the_process.unwrap_or(folder.path));
                }
            }
            GhosttyUiEvent::Progress(events) => {
                if let Some(progress) = events.take_progress() {
                    self.record_progress(progress.report, progress.reported_at);
                    self.expire_stale_progress(Instant::now());
                }
            }
            GhosttyUiEvent::Notification(events) => {
                for notification in events.take_notifications() {
                    if self.pending_notifications.len() >= MAX_PENDING_NOTIFICATIONS {
                        self.pending_notifications.remove(0);
                    }
                    self.pending_notifications.push(notification);
                }
            }
            GhosttyUiEvent::Bell(events) => {
                events.acknowledge_bell();
                self.bell_rang = true;
            }
            GhosttyUiEvent::Clipboard(events) => {
                for copy in events.take_clipboard() {
                    if copy
                        .copied_within
                        .as_ref()
                        .is_none_or(|copied| self.held_the_clipboard_since(copied))
                    {
                        self.deliver_clipboard_text(copy.text);
                    }
                }
            }
            GhosttyUiEvent::ServiceOutputReady(events) => {
                events.acknowledge_service_output();
                self.last_activity_burst = None;
                self.dirty = true;
            }
            GhosttyUiEvent::ChildExited { code, signal } => {
                if self.exited.is_none() {
                    self.exited = Some(code);
                    self.exit_signal = signal;
                }
                self.dirty = true;
                self.progress = None;
                self.reported_ports.clear();
            }
            GhosttyUiEvent::HyperlinkResolved { point, seen, link } => {
                self.resolved_hover_link = Some((point, seen, link));
            }
            GhosttyUiEvent::SelectionDragMissed => {
                self.dirty = true;
            }
            GhosttyUiEvent::InputRejected(error) => {
                log::warn!(target: "paneflow::terminal::ghostty", "{error}");
            }
            GhosttyUiEvent::RuntimeFailed(error) => {
                log::error!(target: "paneflow::terminal::ghostty", "{error}");
                if self.exited.is_none() {
                    self.exited = Some(-1);
                }
                self.dirty = true;
            }
            GhosttyUiEvent::HostLink(state) => {
                self.mark_host_link(state);
            }
            GhosttyUiEvent::ControlLane(ready) => {
                self.control_stalled = !ready;
                self.mark_host_link(self.stream_link.clone());
            }
            GhosttyUiEvent::HostNoticeOver(message) => {
                self.pending_host_notices.retain(|notice| notice != message);
                self.host_notices_over.push(message);
            }
            GhosttyUiEvent::HostNotice(message) => {
                self.pending_host_notices.push(message);
            }
            GhosttyUiEvent::ReturnToBottom(typed_after) => {
                self.return_to_bottom = Some(typed_after);
            }
        }
    }

    fn held_the_clipboard_since(&self, copied: &std::ops::RangeInclusive<Instant>) -> bool {
        let (earliest, latest) = (*copied.start(), *copied.end());
        crate::user_clipboard::untouched_since(earliest)
            && self.focused_since.is_some_and(|since| {
                since <= earliest
                    || (since <= latest && crate::user_clipboard::surely_unchanged_since(earliest))
            })
    }

    fn deliver_clipboard_text(&mut self, text: String) {
        if self.focused_since.is_some()
            && self.osc52_mode != Osc52Mode::Disabled
            && text.len() <= MAX_OSC52_BYTES
        {
            self.queue_clipboard_op(text);
        }
    }

    fn queue_clipboard_op(&mut self, text: String) {
        if self.pending_clipboard_ops.len() >= MAX_PENDING_CLIPBOARD_OPS {
            self.pending_clipboard_ops.remove(0);
        }
        self.pending_clipboard_ops.push(text);
    }

    #[cfg(target_os = "linux")]
    pub fn cwd_now(&self) -> Option<std::path::PathBuf> {
        if self.exited.is_some() {
            return None;
        }
        if self.child_pid == 0 {
            return None;
        }
        let proc_path = format!("/proc/{}/cwd", self.child_pid);
        std::fs::read_link(&proc_path).ok()
    }

    #[cfg(target_os = "macos")]
    pub fn cwd_now(&self) -> Option<std::path::PathBuf> {
        use std::ffi::CStr;
        use std::mem::MaybeUninit;
        use std::os::raw::c_void;

        if self.exited.is_some() {
            return None;
        }

        if self.child_pid == 0 {
            return None;
        }

        let pid = self.child_pid as libc::c_int;
        let mut info = MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
        let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;

        let written = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDVNODEPATHINFO,
                0,
                info.as_mut_ptr() as *mut c_void,
                size,
            )
        };

        if written <= 0 {
            let err = std::io::Error::last_os_error();
            log::warn!(
                "cwd_now: proc_pidinfo(pid={pid}) returned {written} ({err}) - shell may have exited or SIP / sandbox is denying the read"
            );
            return None;
        }

        if written < size {
            log::warn!(
                "cwd_now: proc_pidinfo(pid={pid}) wrote {written} of {size} bytes - truncated result discarded"
            );
            return None;
        }

        let info = unsafe { info.assume_init() };

        let ptr = info.pvi_cdir.vip_path.as_ptr() as *const libc::c_char;
        let cstr = unsafe { CStr::from_ptr(ptr) };
        match cstr.to_str() {
            Ok(s) if !s.is_empty() => Some(std::path::PathBuf::from(s)),
            _ => None,
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub fn cwd_now(&self) -> Option<std::path::PathBuf> {
        None
    }

    pub fn scan_output(&mut self) -> Vec<ServiceInfo> {
        let lines = self.ghostty.recent_output_lines();
        self.detect_services_in_lines(&lines)
    }

    fn detect_services_in_lines(&mut self, lines: &[String]) -> Vec<ServiceInfo> {
        let parsed: Vec<Option<ServiceInfo>> =
            lines.iter().map(|line| parse_service_line(line)).collect();
        let mut ports = parsed.iter().flatten().map(|info| info.port);
        let first_port = ports.next();
        let single_port = ports.all(|port| Some(port) == first_port);
        let (global_label, global_is_frontend) = if single_port {
            detect_framework(&lines.join(" "))
        } else {
            (None, false)
        };

        let mut results = Vec::new();
        let mut preceding: (Option<String>, bool) = (None, false);
        for (line, parsed) in lines.iter().zip(parsed) {
            let Some(mut info) = parsed else {
                let framework = detect_framework(line);
                if framework.0.is_some() {
                    preceding = framework;
                }
                continue;
            };
            let (borrowed, borrowed_frontend) = std::mem::take(&mut preceding);
            if self.reported_ports.contains(&info.port) {
                continue;
            }
            if info.label.is_none() {
                (info.label, info.is_frontend) = match borrowed {
                    Some(label) => (Some(label), borrowed_frontend),
                    None => (global_label.clone(), global_is_frontend),
                };
            }
            self.reported_ports.insert(info.port);
            results.push(info);
        }

        results
    }

    #[cfg(test)]
    pub(crate) fn queued_input_origins_for_test(&self) -> Vec<InputOrigin> {
        self.pending_input
            .lock()
            .map(|queued| {
                queued
                    .iter()
                    .filter_map(|input| match input {
                        PendingTerminalInput::Raw(_, origin) => Some(*origin),
                        PendingTerminalInput::Paste { .. } => Some(InputOrigin::Typed),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn queued_keys_for_test(&self) -> Vec<String> {
        let queued = self.pending_input.lock().unwrap();
        let keys = queued.iter().filter_map(|input| match input {
            PendingTerminalInput::Key(key) => Some(&key.params),
            _ => None,
        });
        keys.map(|params| {
            let key = serde_json::to_value(&params.key).unwrap();
            let shown = match &params.binding {
                Some(binding) => format!("runs {binding}"),
                None if params.program_only => "for the program".to_owned(),
                None => "for anyone".to_owned(),
            };
            let text = Some(params.key.text.as_str()).filter(|text| !text.is_empty());
            format!(
                "{} {} {shown}",
                key["action"].as_str().unwrap(),
                text.unwrap_or(&params.key.key)
            )
        })
        .collect()
    }

    #[cfg(test)]
    pub(crate) fn queued_text_for_test(&self) -> String {
        let queued = self.pending_input.lock().unwrap();
        let typed = queued.iter().filter_map(|input| match input {
            PendingTerminalInput::Raw(bytes, _) => Some(String::from_utf8_lossy(bytes)),
            _ => None,
        });
        typed.collect()
    }

    #[cfg(test)]
    pub(crate) fn queued_key_input_for_test(&self) -> Vec<paneflow_terminal_ghostty::KeyInput> {
        self.pending_input
            .lock()
            .map(|queued| {
                queued
                    .iter()
                    .filter_map(|input| match input {
                        PendingTerminalInput::Key(key) => Some(
                            paneflow_host::client_key::from_wire(key.params.key.clone()).unwrap(),
                        ),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn queued_raw_input_for_test(&self) -> Vec<Vec<u8>> {
        self.pending_input
            .lock()
            .map(|queued| {
                queued
                    .iter()
                    .filter_map(|input| match input {
                        PendingTerminalInput::Raw(bytes, _) => Some(bytes.to_vec()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn has_keyboard_input(&self) -> bool {
        self.keyboard_input_sent
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn write_to_pty(&self, input: impl Into<Cow<'static, [u8]>>) -> BackendInputResult {
        self.keyboard_input_sent
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.notify_or_buffer(input.into())
    }

    pub fn write_program_input(&self, input: impl Into<Cow<'static, [u8]>>) -> BackendInputResult {
        self.keyboard_input_sent
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.buffer_input(input.into(), InputOrigin::Program)
    }

    #[cfg(test)]
    pub(crate) fn queued_input_text(&self) -> String {
        let queued = self
            .pending_input
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        queued
            .iter()
            .filter_map(|input| match input {
                PendingTerminalInput::Raw(bytes, _) => {
                    Some(String::from_utf8_lossy(bytes).into_owned())
                }
                PendingTerminalInput::Paste { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    pub(super) fn set_terminal_focused(&mut self, focused: bool) {
        self.focused_since = focused.then(|| self.focused_since.unwrap_or_else(Instant::now));
        self.clipboard_gate.set_focused(focused);
        crate::user_clipboard::look();
    }

    fn set_osc52_mode(&mut self, mode: Osc52Mode) {
        self.osc52_mode = mode;
        self.clipboard_gate.set_policy(mode != Osc52Mode::Disabled);
    }

    fn dispatch_ghostty_input(
        &self,
        input: PendingTerminalInput,
        user_initiated: bool,
    ) -> BackendInputResult {
        let typed_at = input.belongs_to_a_typed_line().then(Instant::now);
        if typed_at.is_some() {
            self.last_typed_at.set(typed_at);
        }
        if !self.host_link.accepts_input() {
            if let Some(typed_at) = typed_at {
                let pasted = matches!(input, PendingTerminalInput::Paste { .. });
                self.ghostty.open_the_typing_gap(typed_at, pasted);
            }
            return BackendInputResult::Rejected;
        }
        let Ok(mut pending) = self.pending_input.lock() else {
            return BackendInputResult::Rejected;
        };
        let pending_bytes = pending.iter().fold(0usize, |total, item| {
            total.saturating_add(item.queued_bytes())
        });
        let total = pending_bytes.saturating_add(self.ghostty.queued_input_bytes());
        let queue_limit = input.queue_limit();
        if !input.fits_after(total) {
            log::warn!(
                target: "paneflow::terminal::ghostty",
                "Ghostty input rejected at the {} byte queue limit",
                queue_limit
            );
            if input.typed_by_the_user() {
                let pasted = matches!(input, PendingTerminalInput::Paste { .. });
                self.ghostty
                    .refuse_typed_input("the input queue of the pane is full", pasted);
            }
            return BackendInputResult::Rejected;
        }

        if self.ghostty.is_promoted() && pending.is_empty() {
            match input.try_send(&self.ghostty) {
                GhosttyInputSendResult::Sent => {
                    if user_initiated {
                        self.keyboard_input_sent
                            .store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    return BackendInputResult::Accepted;
                }
                GhosttyInputSendResult::Full => {}
                GhosttyInputSendResult::Closed => return BackendInputResult::Rejected,
            }
        }

        pending.push_back(input);
        if user_initiated {
            self.keyboard_input_sent
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        BackendInputResult::Accepted
    }

    pub(super) fn write_ghostty_key(
        &self,
        (workspace_id, surface_id): (u64, u64),
        window_id: Option<u64>,
        input: paneflow_terminal_ghostty::KeyInput,
        option_as_meta: bool,
        bottom_return: BottomReturn,
        reader: KeyReader,
    ) -> BackendInputResult {
        let Ok(key) = paneflow_host::client_key::to_wire(&input) else {
            return BackendInputResult::Rejected;
        };
        let mut typed = self
            .ghostty
            .type_key(paneflow_api::methods::host::ClientKeyParams {
                workspace_id,
                surface_id: Some(surface_id),
                window_id,
                attachment: None,
                key,
                option_as_meta,
                shortcut_only: matches!(bottom_return, BottomReturn::UnlessBound(_)),
                prefix: Vec::new(),
                binding: None,
                program_only: reader == KeyReader::Program,
            });
        typed.bottom_return = bottom_return;
        if let KeyReader::Binding {
            key,
            may_be_refused,
        } = reader
        {
            typed.params.binding = Some(key);
            typed.params.shortcut_only = true;
            typed.goes_to_the_program_if_refused = may_be_refused;
        }
        self.dispatch_ghostty_input(PendingTerminalInput::Key(typed), true)
    }

    pub(super) fn is_at(&mut self, workspace: paneflow_layout::WorkspaceId, surface_id: u64) {
        self.ghostty.is_in_the_server_workspace(workspace);
        let workspace_id = workspace.0;
        let pending = self
            .pending_input
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for input in pending {
            match input {
                PendingTerminalInput::Key(key) => {
                    key.params.workspace_id = workspace_id;
                    key.params.surface_id = Some(surface_id);
                }
                PendingTerminalInput::Surface(params) => {
                    params.workspace_id = workspace_id;
                    params.surface_id = surface_id;
                }
                PendingTerminalInput::Paste { target, .. } => *target = (workspace_id, surface_id),
                _ => {}
            }
        }
    }

    pub(super) fn write_surface_event(&self, params: EventParams) -> BackendInputResult {
        let user_initiated = !matches!(params.event, SurfaceEvent::Focus { .. });
        self.dispatch_ghostty_input(PendingTerminalInput::Surface(params), user_initiated)
    }

    pub(super) fn write_ghostty_paste(
        &self,
        target: (u64, u64),
        text: String,
        allow_unsafe: bool,
        bottom_return: BottomReturn,
    ) -> BackendInputResult {
        self.dispatch_ghostty_input(
            PendingTerminalInput::Paste {
                target,
                text,
                allow_unsafe,
                bottom_return,
            },
            true,
        )
    }

    fn notify_or_buffer(&self, input: Cow<'static, [u8]>) -> BackendInputResult {
        self.buffer_input(input, InputOrigin::Typed)
    }

    fn buffer_input(&self, input: Cow<'static, [u8]>, origin: InputOrigin) -> BackendInputResult {
        if input.is_empty() {
            return BackendInputResult::Rejected;
        }
        self.dispatch_ghostty_input(PendingTerminalInput::Raw(input, origin), false)
    }

    pub fn bind_runtime(&self, runtime_id: Option<&'static str>) {
        self.ghostty.bind_runtime(runtime_id);
    }

    pub fn retains_final_view(&self) -> bool {
        self.exited.is_some()
    }

    #[cfg(test)]
    pub(crate) fn pending_surface_events(&self) -> Vec<EventParams> {
        self.pending_input
            .lock()
            .unwrap()
            .iter()
            .filter_map(|input| match input {
                PendingTerminalInput::Surface(params) => Some(params.clone()),
                PendingTerminalInput::Paste {
                    target,
                    text,
                    allow_unsafe,
                    ..
                } => Some(PendingTerminalInput::paste_params(
                    *target,
                    text,
                    *allow_unsafe,
                )),
                _ => None,
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn pending_wheels(&self) -> Vec<(i32, i32)> {
        self.pending_surface_events()
            .into_iter()
            .filter_map(|params| match params.event {
                SurfaceEvent::Wheel {
                    delta_x,
                    delta_y,
                    unit: paneflow_api::methods::surface::WheelUnit::Lines,
                    ..
                } => Some((delta_x as i32, delta_y as i32)),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn names_files_elsewhere(&self) -> bool {
        self.remote || self.on_another_host
    }

    pub(crate) fn foreground_to_read(&self) -> Option<(u32, String)> {
        self.pane_facts
            .foreground
            .as_ref()
            .filter(|_| !self.names_files_elsewhere() && self.exited.is_none())
            .map(|foreground| (foreground.pid, foreground.name.clone()))
    }

    pub(crate) fn foreground_was_read(&mut self, pid: u32, name: String, line: Option<String>) {
        if self.foreground_to_read().as_ref() == Some(&(pid, name.clone())) {
            self.full_command = Some(ForegroundCommand { pid, name, line });
        }
    }

    pub fn foreground_command(&self) -> Option<String> {
        let foreground = self
            .pane_facts
            .foreground
            .as_ref()
            .filter(|_| self.exited.is_none())?;
        let line = self
            .full_command
            .as_ref()
            .filter(|read| read.pid == foreground.pid && read.name == foreground.name)
            .and_then(|read| read.line.clone());
        line.or_else(|| Some(crate::agent_launcher::executable_stem(&foreground.name).to_string()))
    }

    pub fn forget_reported_ports(&mut self, closed: &[u16]) {
        self.reported_ports.retain(|port| !closed.contains(port));
    }

    pub fn restore_scrollback(&self, text: &str) {
        self.ghostty.restore_scrollback(text);
    }
}

fn neutral_progress(
    report: paneflow_terminal_ghostty::ProgressReport,
) -> crate::terminal::types::ProgressReport {
    use crate::terminal::types::ProgressState;
    use paneflow_terminal_ghostty::ProgressState as Engine;

    crate::terminal::types::ProgressReport {
        state: match report.state {
            Engine::Remove => ProgressState::Remove,
            Engine::Set => ProgressState::Set,
            Engine::Error => ProgressState::Error,
            Engine::Indeterminate => ProgressState::Indeterminate,
            Engine::Pause => ProgressState::Pause,
        },
        percent: report.percent,
    }
}

impl Drop for TerminalState {
    fn drop(&mut self) {
        self.ghostty.shutdown();
        self.child_pid = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_control_lane_back_before_the_stream_never_shows_the_view_attached() {
        let mut state = TerminalState::new_display_only(24, 80);
        state.process_ghostty_event(GhosttyUiEvent::HostLink(HostLinkState::Attached));
        state.process_ghostty_event(GhosttyUiEvent::ControlLane(false));
        assert_eq!(
            state.host_link,
            HostLinkState::Reconnecting,
            "a stalled control lane shows the view not ready"
        );
        state.process_ghostty_event(GhosttyUiEvent::HostLink(HostLinkState::Reconnecting));
        state.process_ghostty_event(GhosttyUiEvent::ControlLane(true));
        assert_eq!(
            state.host_link,
            HostLinkState::Reconnecting,
            "a control lane back while the stream is still down does not show the view attached"
        );
        state.process_ghostty_event(GhosttyUiEvent::HostLink(HostLinkState::Attached));
        assert_eq!(state.host_link, HostLinkState::Attached);
        state.process_ghostty_event(GhosttyUiEvent::ControlLane(false));
        state.process_ghostty_event(GhosttyUiEvent::HostLink(HostLinkState::Attached));
        assert_eq!(
            state.host_link,
            HostLinkState::Reconnecting,
            "a stream attach while the control lane is stalled keeps the view not ready"
        );
    }

    #[test]
    fn spawn_failure_is_reported_once_without_sensitive_error_text() {
        const CANARY: &str =
            r#"C:\Users\synthetic-user\private\launch.ps1 --token super-secret-canary"#;
        let error = anyhow::Error::new(io::Error::from_raw_os_error(5)).context(CANARY);
        let os_error = raw_os_error_from_anyhow(&error);
        assert_eq!(os_error, Some(5));

        let failure = TerminalBackendFailureDiagnostics::new(
            TerminalBackendFailurePhase::Initialization,
            TerminalBackendFailureDiagnostics::GHOSTTY_INITIALIZATION_FAILED,
            os_error,
        );
        let mut state = TerminalState::new_display_only(24, 80);
        state.report_spawn_failure(failure.clone(), "engine start failed");

        let diagnostics = state.backend_diagnostics();
        assert_eq!(diagnostics.failure, Some(failure));
        let formatted = diagnostics.to_string();
        assert_eq!(formatted.matches("reason_code=").count(), 1);
        assert!(formatted.contains("failure_phase=initialization"));
        assert!(formatted.contains("reason_code=ghostty_initialization_failed"));
        assert!(formatted.contains("os_error=5"));
        assert!(!formatted.contains(CANARY));
        assert!(!formatted.contains("private"));
        assert!(!formatted.contains("super-secret-canary"));
    }

    #[test]
    fn write_to_pty_buffers_input_while_display_only() {
        let (state, _events_tx) = TerminalState::new_pending(80, 24);
        state.write_to_pty(b"claude\r".to_vec());
        let queued = state.pending_input.lock().expect("pending_input lock");
        assert_eq!(queued.len(), 1);
        assert!(
            matches!(&queued[0], PendingTerminalInput::Raw(bytes, InputOrigin::Typed) if bytes.as_ref() == b"claude\r")
        );
    }

    #[test]
    fn pending_input_is_bounded() {
        let (state, _events_tx) = TerminalState::new_pending(80, 24);
        let chunk = vec![b'x'; 8 * 1024];
        for _ in 0..(MAX_PENDING_INPUT_BYTES / chunk.len() + 2) {
            state.write_to_pty(chunk.clone());
        }
        let queued: usize = state
            .pending_input
            .lock()
            .expect("pending_input lock")
            .iter()
            .map(PendingTerminalInput::queued_bytes)
            .sum();
        assert!(
            queued <= MAX_PENDING_INPUT_BYTES,
            "buffered {queued} bytes exceeds the {MAX_PENDING_INPUT_BYTES} cap"
        );
    }

    fn test_key_input(
        action: paneflow_terminal_ghostty::KeyAction,
    ) -> paneflow_terminal_ghostty::KeyInput {
        paneflow_terminal_ghostty::KeyInput {
            key: paneflow_terminal_ghostty::Key::Function(5),
            action,
            modifiers: paneflow_terminal_ghostty::Modifiers::CONTROL,
            consumed_modifiers: paneflow_terminal_ghostty::Modifiers::empty(),
            text: String::new(),
            unshifted_codepoint: None,
            composing: false,
        }
    }

    fn test_mouse_input(action: MouseAction) -> EventParams {
        EventParams {
            attachment: None,
            run: None,
            workspace_id: 1,
            surface_id: 2,
            event: SurfaceEvent::Mouse {
                action,
                button: paneflow_api::methods::surface::MouseButton::Left,
                x_px: 8.,
                y_px: 16.,
                mods: String::new(),
                buttons: None,
                click_count: None,
            },
        }
    }

    fn test_focus_input() -> EventParams {
        EventParams {
            attachment: None,
            run: None,
            workspace_id: 1,
            surface_id: 2,
            event: SurfaceEvent::Focus {
                action: paneflow_api::methods::surface::FocusAction::Out,
            },
        }
    }

    #[test]
    fn control_releases_fit_after_general_input_saturates() {
        let general_limit = MAX_PENDING_INPUT_BYTES - INPUT_CONTROL_RESERVE_BYTES;
        let (typed_in, _pending) = TerminalState::new_pending(80, 24);
        let key = |action| {
            PendingTerminalInput::Key(typed_in.ghostty.type_key(
                paneflow_api::methods::host::ClientKeyParams {
                    workspace_id: 1,
                    surface_id: Some(2),
                    window_id: None,
                    attachment: None,
                    key: paneflow_host::client_key::to_wire(&test_key_input(action)).unwrap(),
                    option_as_meta: false,
                    shortcut_only: false,
                    prefix: Vec::new(),
                    binding: None,
                    program_only: false,
                },
            ))
        };
        let press = key(paneflow_terminal_ghostty::KeyAction::Press);
        let key_release = key(paneflow_terminal_ghostty::KeyAction::Release);
        let mouse_release = PendingTerminalInput::Surface(test_mouse_input(MouseAction::Release));
        let focus = PendingTerminalInput::Surface(test_focus_input());

        assert!(!press.fits_after(general_limit));
        assert!(key_release.fits_after(general_limit));
        assert!(mouse_release.fits_after(general_limit));
        assert!(focus.fits_after(general_limit));
    }

    #[test]
    fn structured_input_is_queued_in_order_before_promotion() {
        let (mut state, _pending) = TerminalState::new_pending(80, 24);

        assert_eq!(
            state.write_ghostty_key(
                (1, 2),
                None,
                test_key_input(paneflow_terminal_ghostty::KeyAction::Press),
                false,
                BottomReturn::NotNeeded,
                KeyReader::Anyone,
            ),
            BackendInputResult::Accepted
        );
        assert_eq!(
            state.write_surface_event(test_mouse_input(MouseAction::Press)),
            BackendInputResult::Accepted
        );
        assert_eq!(
            state.write_surface_event(test_focus_input()),
            BackendInputResult::Accepted
        );
        assert_eq!(
            state.write_ghostty_paste((1, 2), "paste".to_string(), false, BottomReturn::NotNeeded,),
            BackendInputResult::Accepted
        );

        state.is_at(paneflow_layout::WorkspaceId(11), 12);
        let events = state.pending_surface_events();
        assert_eq!(events.len(), 3);
        assert!(
            events
                .iter()
                .all(|p| p.workspace_id == 11 && p.surface_id == 12)
        );
        let queued = state.pending_input.lock().expect("pending_input lock");
        assert_eq!(queued.len(), 4);
        assert!(
            matches!(&queued[0], PendingTerminalInput::Key(key) if key.params.workspace_id==11 && key.params.surface_id==Some(12))
        );
        assert!(matches!(
            queued[1],
            PendingTerminalInput::Surface(EventParams {
                event: SurfaceEvent::Mouse { .. },
                ..
            })
        ));
        assert!(matches!(
            queued[2],
            PendingTerminalInput::Surface(EventParams {
                event: SurfaceEvent::Focus { .. },
                ..
            })
        ));
        assert!(matches!(queued[3], PendingTerminalInput::Paste { .. }));
    }

    fn shows_progress(state: &mut TerminalState) -> bool {
        for _ in 0..200 {
            state.sync();
            if state.progress.is_some() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn a_progress_its_program_stopped_updating_is_removed_once_stale() {
        let mut state = TerminalState::new_display_only(24, 80);
        state.write_output(b"\x1b]9;4;1;40\x07");
        assert!(
            shows_progress(&mut state),
            "the OSC 9;4 report reaches the pane"
        );
        let reported = state
            .progress_expires_at()
            .expect("a live progress expires")
            - PROGRESS_STALE_AFTER;

        assert!(!state.expire_stale_progress(reported + PROGRESS_STALE_AFTER / 2));
        assert!(state.progress.is_some(), "a fresh progress stays");

        assert!(state.expire_stale_progress(reported + PROGRESS_STALE_AFTER));
        assert_eq!(state.progress, None, "a stale progress is removed");
        assert_eq!(state.progress_expires_at(), None);
    }

    #[test]
    fn each_progress_update_restarts_the_staleness_clock_and_a_removal_stops_it() {
        let mut state = TerminalState::new_display_only(24, 80);
        let start = std::time::Instant::now();
        let set = |percent| paneflow_terminal_ghostty::ProgressReport {
            state: paneflow_terminal_ghostty::ProgressState::Set,
            percent: Some(percent),
        };
        state.record_progress(set(10), start);
        state.record_progress(set(60), start + PROGRESS_STALE_AFTER / 2);
        assert!(!state.expire_stale_progress(start + PROGRESS_STALE_AFTER));
        assert_eq!(state.progress, Some(neutral_progress(set(60))));
        assert!(state.expire_stale_progress(start + PROGRESS_STALE_AFTER * 2));

        state.record_progress(set(10), start);
        state.record_progress(
            paneflow_terminal_ghostty::ProgressReport {
                state: paneflow_terminal_ghostty::ProgressState::Remove,
                percent: None,
            },
            start,
        );
        assert_eq!(state.progress, None);
        assert_eq!(state.progress_expires_at(), None);
    }

    #[test]
    fn exit_fallback_does_not_clobber_real_child_exit_code() {
        let mut state = TerminalState::new_display_only(24, 80);

        state.process_ghostty_event(GhosttyUiEvent::ChildExited {
            code: 1,
            signal: None,
        });
        state.process_ghostty_event(GhosttyUiEvent::RuntimeFailed(
            "engine mailbox closed".to_owned(),
        ));
        assert_eq!(
            state.exited,
            Some(1),
            "US-003: a later failure must not clobber the real exit code"
        );
    }

    #[test]
    fn the_centered_exit_line_gives_way_to_the_session_ended_banner() {
        let mut state = TerminalState::new_display_only(24, 80);
        state.exited = Some(130);
        assert_eq!(state.exit_overlay_code(), Some(130));

        state.mark_host_link(HostLinkState::Ended(
            super::super::host_link::HostLinkEnd::exited(130, None),
        ));
        assert_eq!(state.exit_overlay_code(), None);
    }

    #[test]
    fn write_to_pty_marks_user_input_but_fresh_state_does_not() {
        let state = TerminalState::new_display_only(24, 80);
        assert!(
            !state
                .keyboard_input_sent
                .load(std::sync::atomic::Ordering::Relaxed),
            "fresh terminal must report no user input"
        );
        state.write_to_pty(b"a".as_slice());
        assert!(
            state
                .keyboard_input_sent
                .load(std::sync::atomic::Ordering::Relaxed),
            "write_to_pty must mark the session user-initiated"
        );
    }

    #[test]
    fn scan_output_uses_multiline_framework_context() {
        let mut state = TerminalState::new_display_only(24, 80);

        let services = state.detect_services_in_lines(&[
            "▲ Next.js 16.1.6".to_string(),
            "- Local: http://localhost:3000".to_string(),
        ]);

        assert_eq!(services.len(), 1);
        assert_eq!(services[0].port, 3000);
        assert_eq!(services[0].label.as_deref(), Some("Next.js"));
        assert!(services[0].is_frontend);
    }

    #[test]
    fn a_service_chip_never_borrows_the_label_of_another_port() {
        let mut state = TerminalState::new_display_only(24, 80);

        let services = state.detect_services_in_lines(&[
            "▲ Next.js 16.1.6".to_string(),
            "- Local: http://localhost:3000".to_string(),
            "api listening on http://localhost:8080".to_string(),
        ]);

        assert_eq!(services.len(), 2);
        assert_eq!(services[0].label.as_deref(), Some("Next.js"));
        assert_eq!(services[1].port, 8080);
        assert_eq!(
            services[1].label, None,
            "8080 is not the Next.js server printed above 3000"
        );
        assert!(!services[1].is_frontend);
    }

    #[test]
    fn scan_output_dedups_until_the_port_closes() {
        let mut state = TerminalState::new_display_only(24, 80);
        let lines = ["Vite ready at http://localhost:5173".to_string()];

        assert_eq!(state.detect_services_in_lines(&lines).len(), 1);
        assert!(state.detect_services_in_lines(&lines).is_empty());

        state.forget_reported_ports(&[5173]);
        let services = state.detect_services_in_lines(&lines);

        assert_eq!(services.len(), 1);
        assert_eq!(services[0].port, 5173);
    }

    const QUERY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

    #[test]
    fn read_rows_returns_the_requested_window_only() {
        let state = TerminalState::new_display_only(5, 80);
        let output: String = (0..40).map(|index| format!("row {index}\r\n")).collect();
        state.write_output(output.as_bytes());

        let window = state
            .session_backend()
            .read_rows(4, 10, QUERY_TIMEOUT)
            .expect("read answers");

        assert_eq!(window.total_lines, 40);
        assert_eq!(window.lines, vec!["row 26", "row 27", "row 28", "row 29"]);
        assert!(!window.eof);
    }

    #[test]
    fn runtime_queries_report_a_stalled_runtime_as_a_timeout() {
        let state = TerminalState::new_display_only(5, 80);
        let backend = state.session_backend();
        backend.stall_runtime_for_test(std::time::Duration::from_millis(600));
        let timeout = std::time::Duration::from_millis(100);

        assert_eq!(
            backend.read_rows(10, 0, timeout),
            Err(crate::terminal::types::TerminalQueryError::TimedOut(
                timeout
            ))
        );
    }

    #[test]
    fn cwd_now_none_for_display_only() {
        let state = TerminalState::new_display_only(24, 80);
        assert_eq!(state.child_pid, 0);
        assert!(
            state.cwd_now().is_none(),
            "display-only terminal has no shell CWD to resolve"
        );
    }

    #[test]
    fn pending_clipboard_ops_are_bounded() {
        let mut state = TerminalState::new_display_only(5, 20);

        for i in 0..(MAX_PENDING_CLIPBOARD_OPS + 2) {
            state.queue_clipboard_op(format!("op-{i}"));
        }

        assert_eq!(state.pending_clipboard_ops.len(), MAX_PENDING_CLIPBOARD_OPS);
        assert_eq!(state.pending_clipboard_ops[0], "op-2");
    }

    #[test]
    fn osc52_clipboard_off_refuses_every_program_clipboard_write() {
        let (mut state, _pending) = TerminalState::new_pending(80, 24);
        state.osc52_policy = paneflow_config::schema::Osc52ClipboardConfig::Off;
        state.promote();
        state.set_terminal_focused(true);

        state.deliver_clipboard_text("secret".into());

        assert!(state.osc52_mode == Osc52Mode::Disabled);
        assert!(state.pending_clipboard_ops.is_empty());

        let (mut copying, _pending) = TerminalState::new_pending(80, 24);
        copying.promote();
        copying.set_terminal_focused(true);
        copying.deliver_clipboard_text("copied".into());
        assert_eq!(copying.pending_clipboard_ops, vec!["copied".to_owned()]);
    }

    #[test]
    fn osc52_store_requires_focus_and_respects_the_shared_cap() {
        let mut state = TerminalState::new_display_only(5, 20);
        state.set_osc52_mode(Osc52Mode::CopyOnly);

        state.deliver_clipboard_text("unfocused".into());
        assert!(state.pending_clipboard_ops.is_empty());

        state.set_terminal_focused(true);
        state.deliver_clipboard_text("focused".into());
        assert_eq!(state.pending_clipboard_ops, vec!["focused".to_string()]);

        state.deliver_clipboard_text("x".repeat(MAX_OSC52_BYTES + 1));
        assert_eq!(state.pending_clipboard_ops.len(), 1);

        state.set_terminal_focused(false);
        state.deliver_clipboard_text("lost-focus".into());
        assert_eq!(state.pending_clipboard_ops.len(), 1);
    }

    #[test]
    fn restore_scrollback_strips_escape_and_osc_injection() {
        let hostile = "\x1b]8;;https://evil.example/\x07click\x1b]8;;\x07\
                       \x1b]0;PWNED\x07\x1b[31mred\x00\u{9b}38m";
        let state = TerminalState::new_display_only(6, 80);
        state.restore_scrollback(hostile);
        state.restore_scrollback("a\tb");

        assert_eq!(state.title, "Terminal", "OSC 0 must not retitle the pane");

        let backend = state.session_backend();
        let restored = (0..6)
            .filter_map(|row| backend.line_text_at(Point::new(row, 0)))
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n");
        for marker in ["https://evil.example/", "click", "PWNED", "red", "38m"] {
            assert!(
                restored.contains(marker),
                "plain glyphs must survive; {marker:?} missing from {restored:?}"
            );
        }
        assert!(
            !restored.contains('\x1b') && !restored.contains('\x07'),
            "no VT introducer may reach the grid; got {restored:?}"
        );
    }
}
