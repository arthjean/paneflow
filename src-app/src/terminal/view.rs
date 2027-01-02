use std::sync::{Arc, Mutex};

use futures::StreamExt;
use gpui::{
    App, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, Hsla, InteractiveElement,
    IntoElement, KeyContext, MouseButton, Render, Styled, Window, div, prelude::*,
};
use paneflow_api::methods::facts::exit_closes_surface;
use paneflow_config::schema::{CursorShader, TerminalConfig, TerminalSurfaceProfile};
use paneflow_layout::WorkspaceId;

use super::TerminalState;
use super::element::TerminalElement;
use super::ghostty_session::BottomReturn;
use super::host_link::{
    self, AttachRequest, FinalText, HostLinkEnd, HostLinkState, HostedAttachment, ResolveOutcome,
    SessionIntent,
};
use super::pty_session::{
    TerminalBackendEvents, TerminalBackendFailureDiagnostics, TerminalBackendFailurePhase,
    raw_os_error_from_anyhow,
};
use super::service_detector::ServiceInfo;
use super::types::{
    CursorShape, HyperlinkZone, Line, Modes, MouseShape, Point, SearchHighlight, TerminalWindowSize,
};

use super::ghostty_session::GhosttyStartError;
use super::path_picker::{PathPicker, PathPickerEvent};

pub(crate) mod conversation;
mod host_attach;
mod program_resume_restart;

const RENDER_WAKEUP_IMMEDIATELY: bool = true;
const PROGRESS_KNOWN_ON_ATTACH: std::time::Duration = std::time::Duration::from_secs(3);

#[cfg(debug_assertions)]
pub(crate) fn probe_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("PANEFLOW_LATENCY_PROBE").as_deref() == Ok("1"))
}

fn pointer_cursor_style(shape: MouseShape) -> gpui::CursorStyle {
    use gpui::CursorStyle as Style;
    match shape {
        MouseShape::Text => Style::IBeam,
        MouseShape::VerticalText => Style::IBeamCursorForVerticalLayout,
        MouseShape::Default | MouseShape::Pointer => Style::Arrow,
        MouseShape::ContextMenu => Style::ContextualMenu,
        MouseShape::Crosshair | MouseShape::Cell => Style::Crosshair,
        MouseShape::Alias => Style::DragLink,
        MouseShape::Copy => Style::DragCopy,
        MouseShape::NoDrop | MouseShape::NotAllowed => Style::OperationNotAllowed,
        MouseShape::Grab => Style::OpenHand,
        MouseShape::Grabbing => Style::ClosedHand,
        MouseShape::ColResize => Style::ResizeColumn,
        MouseShape::RowResize => Style::ResizeRow,
        MouseShape::NResize => Style::ResizeUp,
        MouseShape::SResize => Style::ResizeDown,
        MouseShape::EResize => Style::ResizeRight,
        MouseShape::WResize => Style::ResizeLeft,
        MouseShape::NsResize => Style::ResizeUpDown,
        MouseShape::EwResize => Style::ResizeLeftRight,
        MouseShape::NeResize | MouseShape::SwResize | MouseShape::NeswResize => {
            Style::ResizeUpRightDownLeft
        }
        MouseShape::NwResize | MouseShape::SeResize | MouseShape::NwseResize => {
            Style::ResizeUpLeftDownRight
        }
        MouseShape::Help
        | MouseShape::Progress
        | MouseShape::Wait
        | MouseShape::Move
        | MouseShape::AllScroll
        | MouseShape::ZoomIn
        | MouseShape::ZoomOut => Style::Arrow,
    }
}

fn engine_cursor_shape(shape: CursorShape) -> paneflow_terminal_ghostty::CursorShape {
    use paneflow_terminal_ghostty::CursorShape as Engine;
    match shape {
        CursorShape::Block | CursorShape::Vintage | CursorShape::Hidden => Engine::Block,
        CursorShape::Beam => Engine::Bar,
        CursorShape::Underline | CursorShape::DoubleUnderline => Engine::Underline,
        CursorShape::HollowBlock => Engine::HollowBlock,
    }
}

fn renderer_cursor_shape_from_config(
    shape: paneflow_config::schema::CursorShapeConfig,
) -> CursorShape {
    use paneflow_config::schema::CursorShapeConfig as C;
    match shape {
        C::Vintage => CursorShape::Vintage,
        C::Block => CursorShape::Block,
        C::Beam => CursorShape::Beam,
        C::Underline => CursorShape::Underline,
        C::DoubleUnderline => CursorShape::DoubleUnderline,
        C::Hollow => CursorShape::HollowBlock,
    }
}

pub(crate) fn hsla_from_hex_color(raw: &str) -> Option<Hsla> {
    let normalized = paneflow_config::schema::normalize_hex_color(raw)?;
    let rgb = u32::from_str_radix(&normalized[1..], 16).ok()?;
    Some(Hsla::from(gpui::rgb(rgb)))
}

fn cursor_color_override_from_config(terminal_config: &TerminalConfig) -> Option<Hsla> {
    terminal_config
        .cursor_color
        .as_deref()
        .and_then(hsla_from_hex_color)
}

pub(super) fn sanitize_osc52(text: &str) -> String {
    text.chars()
        .filter(|&c| c == '\t' || c == '\n' || !c.is_control())
        .collect()
}

#[derive(Clone, Copy)]
pub(super) struct ScrollbarDrag {
    pub(super) anchor_y: gpui::Pixels,
    pub(super) anchor_offset: usize,
    pub(super) metrics: super::element::ScrollbarMetrics,
    pub(super) last_target: usize,
}

#[derive(Clone, Copy)]
pub(super) struct ScrollbarPaging {
    pub(super) direction: super::element::ScrollbarPage,
    pub(super) pointer_y: gpui::Pixels,
    pub(super) generation: u64,
}

const BACKSPACE: u8 = 0x7f;

struct PathPickerSlot {
    picker: gpui::Entity<PathPicker>,
    _events: gpui::Subscription,
}

#[derive(Clone)]
pub(super) struct HoverLinkCache {
    line: Line,
    cwd: Option<String>,
    line_text: String,
    zones: Vec<HyperlinkZone>,
    settled: bool,
}

pub(super) type HoverLinkResolver =
    fn(&str, Line, &[usize], Option<&std::path::Path>) -> Vec<HyperlinkZone>;

pub(super) fn resolve_hover_links(
    line_text: &str,
    line: Line,
    char_to_column: &[usize],
    cwd: Option<&std::path::Path>,
) -> Vec<HyperlinkZone> {
    let mut zones =
        crate::terminal::element::detect_urls_on_line_mapped(line_text, line, char_to_column);
    zones.extend(crate::terminal::element::detect_file_paths_on_line_mapped(
        line_text,
        line,
        char_to_column,
        cwd,
    ));
    zones.extend(crate::terminal::element::detect_code_paths_on_line_mapped(
        line_text,
        line,
        char_to_column,
        cwd,
    ));
    zones
}

struct DeferredLaunch {
    intent: SessionIntent,
    pending: Option<crate::terminal::pty_session::PendingTerminalBackend>,
}

#[derive(Clone, Copy)]
pub(crate) struct KnownHereAs {
    pub(crate) workspace: u64,
    pub(crate) surface: u64,
}

pub struct TerminalView {
    pub terminal: TerminalState,
    focus_handle: FocusHandle,
    pub(super) cursor_visible: bool,
    pub(super) selecting: bool,
    pub(super) cell_width: gpui::Pixels,
    pub(super) line_height: gpui::Pixels,
    pub(super) element_origin: Arc<Mutex<gpui::Point<gpui::Pixels>>>,
    pub(super) painted_rows: Arc<Mutex<paneflow_terminal_ghostty::ViewportRows>>,
    pub(super) pointer_hitbox: crate::terminal::element::PointerHitbox,
    layout_cache: crate::terminal::element::SharedLayoutCache,
    pub(super) scrollbar_metrics: Arc<Mutex<Option<super::element::ScrollbarMetrics>>>,
    pub(super) scrollbar_drag: Option<ScrollbarDrag>,
    pub(super) scrollbar_paging: Option<ScrollbarPaging>,
    pub(super) scrollbar_paging_generation: u64,
    pub(super) scrollbar_reveal: super::scrollbar_reveal::ScrollbarReveal,
    pub(super) scrollbar_hide_scheduled: bool,
    progress_expiry_armed: bool,
    pub(super) scrollbar_seen_offset: usize,
    pub(super) scrollbar_visible: bool,
    pub(super) scrollbar_enabled: bool,
    pub(super) horizontal_scroll_remainder: f32,
    pub(super) app_scroll_remainder: f32,
    pub(super) scroll_motion: super::scroll_motion::TerminalScroll,
    pub(super) user_scroll: super::ghostty_session::UserScroll,
    pub(super) scroll_clock: super::scroll_motion::ScrollClock,
    pub(super) scroll_overrides_program: bool,
    #[cfg(debug_assertions)]
    pub(crate) scroll_probe: std::rc::Rc<std::cell::Cell<crate::scroll_probe::TerminalTrack>>,
    pub(super) search_active: bool,
    pub(super) search_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    pub(super) search_query: String,
    pub(super) search_error: Option<String>,
    pub(super) search_native_pending: Option<(String, paneflow_terminal_ghostty::InitialSelection)>,
    pub(super) search_native_retry_scheduled: bool,
    pub(super) search_native_snapshot: Option<Arc<crate::search::NativeSearchState>>,
    pub(super) search_native_navigation_in_flight: Option<u64>,
    pub(super) search_native_navigation_generation: u64,
    pub(super) search_native_navigation_queue: std::collections::VecDeque<bool>,
    path_picker: Option<PathPickerSlot>,
    pub(super) clipboard_image_dir: Option<std::path::PathBuf>,
    appearance_theme_generation: u64,
    pub(super) option_as_meta: bool,
    pub(super) cursor_blink_mode: paneflow_config::schema::CursorBlinkConfig,
    pub(super) default_cursor_shape: CursorShape,
    pub(super) cursor_color_override: Option<Hsla>,
    pub(super) scroll_multiplier: f32,
    pub(super) integrated_glyphs_enabled: bool,
    pub(super) color_emoji_enabled: bool,
    pub(super) minimum_contrast: f32,
    pane_dim: f32,
    pub(crate) smooth_cursor_movement: bool,
    pub(crate) cursor_rounded: bool,
    pub(crate) cursor_shader: CursorShader,
    was_focused: bool,
    action_origin: gpui::EntityId,
    pub(super) held_keys: super::held_keys::HeldKeys,
    focus_subscriptions: Option<(gpui::WindowId, [gpui::Subscription; 3])>,
    pub(super) ghostty_pressed_keys:
        std::collections::HashMap<String, paneflow_terminal_ghostty::KeyInput>,
    pub(super) ghostty_pending_text_key:
        Option<(gpui::Keystroke, paneflow_terminal_ghostty::KeyAction, bool)>,
    pub(super) copy_flash_started: Option<std::time::Instant>,
    pub(super) hover_position: gpui::Point<gpui::Pixels>,
    pub(super) hovered_cell: Option<Point>,
    pub(super) hovered_row: Option<paneflow_terminal_ghostty::SeenCell>,
    pub(super) ctrl_hovered_link: Option<HyperlinkZone>,
    pub(super) link_modifier_held: bool,
    pub(super) hover_link_cache: Option<HoverLinkCache>,
    pub(super) hover_link_resolver: HoverLinkResolver,
    pub(super) open_url: fn(String) -> std::io::Result<()>,
    pub(super) mouse_down_link: Option<HyperlinkZone>,
    pub(super) mouse_down_cell: Option<Point>,
    pub(super) file_drag_press: Option<(
        paneflow_api::methods::surface_type::DragCell,
        gpui::MouseDownEvent,
    )>,
    pub(super) held_buttons: Vec<paneflow_api::methods::surface::MouseButton>,
    pub(super) mouse_down_address: Option<std::sync::mpsc::Receiver<Option<HyperlinkZone>>>,
    ime_marked_text: String,
    pub(crate) ime_caret: crate::widgets::ime_caret::ImeCaretReport,
    needs_initial_clear: Arc<std::sync::atomic::AtomicBool>,
    stop_pending_dock_launch: Arc<std::sync::atomic::AtomicBool>,
    terminal_window_size: Arc<Mutex<Option<TerminalWindowSize>>>,
    launch: HostedLaunch,
    session_intent: SessionIntent,
    pub(super) remote_link: Option<paneflow_wire::link::Link>,
    known_here_as: Option<KnownHereAs>,
    attach_epoch: u64,
    saved_scrollback: Option<String>,
    pump_epoch: u64,
    exit_announced: bool,
    attach_started_at: std::time::Instant,
    exit_runtime: Option<std::time::Duration>,
    relaunch_pending: bool,
    launches: Launches,
    claims_when_attached: bool,
    outside_the_layout: bool,
    replaces_its_session: bool,
    follows_the_layout: bool,
    recover_on_restore: bool,
    deferred_launch: Option<DeferredLaunch>,
    server_workspace: WorkspaceId,
    conversation: conversation::Conversation,
    program_resume: crate::terminal::program_resume::ResumeState,
    pending_resume: Option<paneflow_host::host::ResumeRequest>,
}

#[derive(Default)]
struct Launches {
    known: Option<host_link::LaunchedProgram>,
    shown: Option<paneflow_config::schema::SessionGeneration>,
    followed: Option<paneflow_config::schema::SessionGeneration>,
    tried_again: bool,
}

impl TerminalView {
    pub(crate) fn search_active(&self) -> bool {
        self.search_active
    }

    #[cfg(test)]
    pub(crate) fn window_size_for_test(&self) -> Option<TerminalWindowSize> {
        self.recorded_window_size()
    }

    fn recorded_window_size(&self) -> Option<TerminalWindowSize> {
        *self
            .terminal_window_size
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn set_shown(&self, shown: bool) -> bool {
        self.terminal.ghostty_session().set_visible(shown);
        !shown && self.scroll_motion.is_active()
    }

    pub(crate) fn land_hidden_scroll_motion(&mut self) {
        self.settle_smooth_scroll();
    }

    #[cfg(test)]
    pub(crate) fn is_shown(&self) -> bool {
        self.terminal.ghostty_session().is_visible()
    }

    pub(crate) fn apply_backend_wakeup(&mut self, cx: &mut Context<Self>) {
        self.terminal.process_backend_wakeup();
        self.process_dirty_terminal(cx);
    }

    fn arm_progress_expiry(&mut self, cx: &mut Context<Self>) {
        if self.progress_expiry_armed {
            return;
        }
        let Some(expires_at) = self.terminal.progress_expires_at() else {
            return;
        };
        self.progress_expiry_armed = true;
        let delay = expires_at.saturating_duration_since(std::time::Instant::now());
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                cx.background_executor().timer(delay).await;
                let _ = this.update(cx, |view, cx| {
                    view.progress_expiry_armed = false;
                    if view
                        .terminal
                        .expire_stale_progress(std::time::Instant::now())
                    {
                        cx.notify();
                    }
                    view.arm_progress_expiry(cx);
                });
            },
        )
        .detach();
    }

    fn process_dirty_terminal(&mut self, cx: &mut Context<Self>) {
        if !self.terminal.dirty {
            return;
        }
        self.terminal.dirty = false;

        const BURST_THROTTLE: std::time::Duration = std::time::Duration::from_millis(300);
        let now = std::time::Instant::now();
        if self
            .terminal
            .last_activity_burst
            .is_none_or(|t| now.duration_since(t) >= BURST_THROTTLE)
        {
            self.terminal.last_activity_burst = Some(now);
            for service in self.terminal.scan_output() {
                cx.emit(TerminalEvent::ServiceDetected(service));
            }
        }

        cx.notify();
    }

    pub(crate) fn restore_scrollback(&self, text: &str) {
        self.needs_initial_clear
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.terminal.restore_scrollback(text);
    }

    pub(crate) fn defer_restore_scrollback(&mut self, text: String) {
        self.saved_scrollback = Some(text);
    }

    fn restore_saved_scrollback(&mut self) {
        if let Some(text) = self.saved_scrollback.take() {
            self.restore_scrollback(&text);
        }
    }

    pub(crate) fn set_integrated_glyphs_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.integrated_glyphs_enabled != enabled {
            self.integrated_glyphs_enabled = enabled;
            cx.notify();
        }
    }

    pub(crate) fn set_color_emoji_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.color_emoji_enabled != enabled {
            self.color_emoji_enabled = enabled;
            cx.notify();
        }
    }

    pub(crate) fn set_option_as_meta(&mut self, option_as_meta: bool) {
        if self.option_as_meta != option_as_meta {
            self.option_as_meta = option_as_meta;
            self.terminal
                .session_backend()
                .set_option_as_alt(option_as_meta);
        }
    }

    pub(crate) fn set_pane_dim(&mut self, amount: f32, cx: &mut Context<Self>) {
        if self.pane_dim != amount {
            self.pane_dim = amount;
            cx.notify();
        }
    }

    pub(crate) fn set_minimum_contrast(&mut self, minimum_contrast: f32, cx: &mut Context<Self>) {
        if self.minimum_contrast != minimum_contrast {
            self.minimum_contrast = minimum_contrast;
            cx.notify();
        }
    }

    pub(crate) fn set_cursor_color_override(
        &mut self,
        color: Option<Hsla>,
        cx: &mut Context<Self>,
    ) {
        if self.cursor_color_override != color {
            self.cursor_color_override = color;
            cx.notify();
        }
    }

    #[cfg(test)]
    pub fn new(workspace_id: u64, cx: &mut Context<Self>) -> Self {
        Self::with_cwd(workspace_id, None, None, cx)
    }

    pub fn with_cwd(
        workspace_id: u64,
        cwd: Option<std::path::PathBuf>,
        initial_size: Option<(usize, usize)>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_cwd_env_and_profile(
            workspace_id,
            cwd,
            initial_size,
            None,
            TerminalSurfaceProfile::Normal,
            cx,
        )
    }

    pub(crate) fn with_cwd_env_and_profile(
        workspace_id: u64,
        cwd: Option<std::path::PathBuf>,
        initial_size: Option<(usize, usize)>,
        start: impl Into<SurfaceStart>,
        profile: TerminalSurfaceProfile,
        cx: &mut Context<Self>,
    ) -> Self {
        let SurfaceStart {
            env,
            shell,
            on_another_host,
            declared,
            beside,
        } = start.into();
        Self::open(
            HostedLaunch {
                workspace_id,
                cwd,
                initial_size,
                user_env: env,
                profile,
                confine_to: None,
                fallback_to: None,
                space_env: None,
                surface_id: 0,
                shell,
                on_another_host,
                declared,
                beside,
            },
            SessionIntent::Create,
            None,
            cx,
        )
    }

    pub(crate) fn spawned(
        workspace_id: u64,
        spawn: crate::workspace::SpawnCwd,
        start: impl Into<SurfaceStart>,
        profile: TerminalSurfaceProfile,
        cx: &mut Context<Self>,
    ) -> Self {
        let SurfaceStart {
            env,
            shell,
            on_another_host,
            declared,
            beside,
        } = start.into();
        Self::open(
            HostedLaunch {
                workspace_id,
                cwd: spawn.cwd,
                initial_size: None,
                user_env: env,
                profile,
                confine_to: spawn.confine_to,
                fallback_to: spawn.fallback,
                space_env: None,
                surface_id: 0,
                shell,
                on_another_host,
                declared,
                beside,
            },
            SessionIntent::Create,
            None,
            cx,
        )
    }

    pub(crate) fn attach_restored(
        workspace_id: u64,
        cwd: Option<std::path::PathBuf>,
        start: impl Into<SurfaceStart>,
        session: paneflow_config::schema::SessionId,
        cx: &mut Context<Self>,
    ) -> Self {
        let SurfaceStart {
            env,
            shell,
            on_another_host,
            declared,
            beside,
        } = start.into();
        Self::open(
            HostedLaunch {
                workspace_id,
                cwd,
                initial_size: None,
                user_env: env,
                profile: TerminalSurfaceProfile::Normal,
                confine_to: None,
                fallback_to: None,
                space_env: None,
                surface_id: 0,
                shell,
                on_another_host,
                declared,
                beside,
            },
            SessionIntent::Reattach,
            Some(session),
            cx,
        )
    }

    pub(crate) fn attach_existing(
        workspace_id: u64,
        cwd: Option<std::path::PathBuf>,
        start: impl Into<SurfaceStart>,
        session: paneflow_config::schema::SessionId,
        remote: Option<(u64, paneflow_wire::link::Link)>,
        cx: &mut Context<Self>,
    ) -> Self {
        match remote {
            Some((surface_id, link)) => Self::attach_remote(
                workspace_id,
                surface_id,
                session,
                link,
                start.into().declared,
                cx,
            ),
            None => Self::attach_restored(workspace_id, cwd, start, session, cx),
        }
    }

    pub(crate) fn exit_closes_pane(
        &self,
        policy: paneflow_config::schema::TerminalExitPolicy,
    ) -> bool {
        match (self.exit_runtime, self.terminal.exited) {
            (Some(runtime), Some(code)) => {
                exit_closes_pane(runtime, code, self.terminal.exit_signal.as_deref(), policy)
            }
            _ => false,
        }
    }

    #[cfg(test)]
    pub(crate) fn record_exit_for_test(
        &mut self,
        runtime: std::time::Duration,
        code: i32,
        signal: Option<&str>,
    ) {
        self.terminal.exited = Some(code);
        self.terminal.exit_signal = signal.map(str::to_string);
        self.exit_announced = true;
        self.exit_runtime = Some(runtime);
    }

    #[cfg(test)]
    pub(crate) fn all_text_for_test(&self) -> Option<String> {
        self.terminal.session_backend().select_all_text()
    }

    #[cfg(test)]
    pub(crate) fn run_what_it_types_for_test(&self) -> std::process::Output {
        use std::io::Write as _;

        let (launch, _) = self
            .launch
            .spawn_params(self.server_workspace, 1, &Default::default());
        let mut shell = std::process::Command::new(&launch.shell)
            .args(&launch.extra_args)
            .env_remove("NoDefaultCurrentDirectoryInExePath")
            .envs(&launch.env)
            .current_dir(&launch.cwd)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let line_end = if cfg!(windows) { "\r\n" } else { "\n" };
        let typed = self.terminal.queued_text_for_test() + "exit\r";
        let mut input = shell.stdin.take().unwrap();
        input
            .write_all(typed.replace('\r', line_end).as_bytes())
            .unwrap();
        drop(input);
        shell.wait_with_output().unwrap()
    }

    #[cfg(test)]
    pub(crate) fn first_cell_for_test(&self) -> (gpui::Point<gpui::Pixels>, f32, f32) {
        let origin = *self.element_origin.lock().unwrap();
        (origin, self.cell_width.as_f32(), self.line_height.as_f32())
    }

    #[cfg(test)]
    pub(crate) fn selected_text_for_test(&self) -> Option<String> {
        match self.terminal.session_backend().selection_for_copy() {
            crate::terminal::pty_session::SelectionCopy::Text(text) => Some(text),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn opens_in_for_test(
        &self,
    ) -> (
        Option<std::path::PathBuf>,
        Option<paneflow_config::schema::SessionId>,
    ) {
        (self.launch.cwd.clone(), self.launch.beside.clone())
    }

    #[cfg(test)]
    pub(crate) fn attaches_for_test(&self) -> u64 {
        self.attach_epoch
    }

    #[cfg(test)]
    pub(crate) fn hold_a_selection_for_test(&mut self) {
        self.selecting = true;
    }

    #[cfg(test)]
    pub(crate) fn holds_a_selection_for_test(&self) -> bool {
        self.selecting
    }

    #[cfg(test)]
    pub(crate) fn lay_out_for_test(&self, cols: usize, rows: usize) {
        let size = TerminalWindowSize {
            cols,
            rows,
            cell_width: 9,
            cell_height: 18,
        };
        *self
            .terminal_window_size
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(size);
        self.terminal.notify_window_size(size);
    }

    pub(crate) fn surface_id(&self) -> u64 {
        self.known_here_as
            .map_or(self.launch.surface_id, |known| known.surface)
    }

    pub(crate) fn know_here_as(&mut self, known: KnownHereAs) {
        self.known_here_as = Some(known);
    }

    pub(crate) fn claim_terminal(&self) {
        self.terminal.claim_terminal();
    }

    pub(crate) fn claim_terminal_on_window_resize(&self) {
        self.terminal.claim_terminal_on_window_resize();
    }

    #[cfg(debug_assertions)]
    pub(crate) fn scroll_replay_point(&self) -> Option<gpui::Point<gpui::Pixels>> {
        let size = (*self
            .terminal_window_size
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))?;
        let origin = *self
            .element_origin
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let width = self.cell_width * size.cols as f32;
        let height = self.line_height * size.rows as f32;
        Some(gpui::point(origin.x + width / 2.0, origin.y + height / 2.0))
    }

    #[cfg(debug_assertions)]
    pub(crate) fn return_to_live_bottom_for_replay(&mut self, cx: &mut Context<Self>) {
        self.stop_scroll_motion();
        self.scroll_probe
            .set(crate::scroll_probe::TerminalTrack::default());
        if self.terminal.session_backend().scroll_to_bottom() {
            self.terminal.dirty = true;
        }
        cx.notify();
    }

    fn open(
        mut launch: HostedLaunch,
        intent: SessionIntent,
        session: Option<paneflow_config::schema::SessionId>,
        cx: &mut Context<Self>,
    ) -> Self {
        launch.surface_id = crate::layout_ids::surface_id_for_new_terminal();
        let deferred = crate::layout_ids::awaits_server_id(launch.surface_id)
            || crate::layout_ids::awaits_server_layout();
        #[cfg(test)]
        if cx.has_global::<DisplayOnlyTerminals>() {
            let mut terminal = TerminalState::new_display_only(24, 80);
            drop(terminal.take_backend_events());
            if let Some(session) = session {
                terminal.session_id = session;
            }
            let fake_host = crate::app::fake_host::installed(cx);
            if fake_host {
                terminal.hosted = Some(crate::app::fake_host::hosted_session());
            }
            let mut view = Self::from_terminal_state(launch, terminal, cx);
            if fake_host {
                if deferred {
                    view.deferred_launch = Some(DeferredLaunch {
                        intent,
                        pending: None,
                    });
                } else {
                    view.record_fake_launch(intent, cx);
                }
            }
            return view;
        }
        let surface_id = launch.surface_id;
        let config = crate::config_snapshot::current(cx);
        launch.space_env = crate::space_env::workspace_env(&config, launch.workspace_id);
        let (params, shell_notice) =
            launch.spawn_params(WorkspaceId(launch.workspace_id), surface_id, &config);
        let (mut terminal, pending) = TerminalState::new_pending_with_shell_quoting(
            params.cols,
            params.rows,
            params.shell_quoting,
        );
        terminal.pending_host_notices.extend(shell_notice);
        if let Some(session) = session {
            terminal.session_id = session;
        }
        let mut view = Self::from_terminal_state(launch, terminal, cx);
        if deferred {
            view.deferred_launch = Some(DeferredLaunch {
                intent,
                pending: Some(pending),
            });
        } else {
            view.begin_hosted_attach(intent, params, pending, cx);
        }
        view
    }

    #[cfg(test)]
    fn record_fake_launch(&self, intent: SessionIntent, cx: &mut Context<Self>) {
        let session = self.terminal.session_id.clone();
        let refused = matches!(intent, SessionIntent::Reattach)
            && crate::app::fake_host::refuses_reattach(cx, &session);
        crate::app::fake_host::record(
            cx,
            match intent {
                SessionIntent::Reattach => crate::app::fake_host::HostRequest::Reattach { session },
                SessionIntent::Create | SessionIntent::Restart { .. } => {
                    crate::app::fake_host::HostRequest::Create { session }
                }
            },
        );
        if refused {
            cx.spawn(async move |view, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.terminal.mark_host_link(HostLinkState::Unavailable(
                        "The session is no longer running.".into(),
                    ));
                    cx.emit(TerminalEvent::HostLinkResolved);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    pub(crate) fn launch_as_surface(
        &mut self,
        surface_id: u64,
        workspace: WorkspaceId,
        cx: &mut Context<Self>,
    ) {
        let Some(deferred) = self.deferred_launch.take() else {
            return;
        };
        self.launch.surface_id = surface_id;
        self.server_workspace = workspace;
        self.terminal.is_at(workspace, surface_id);
        crate::layout_ids::claim(surface_id);
        let Some(pending) = deferred.pending else {
            #[cfg(test)]
            self.record_fake_launch(deferred.intent, cx);
            return;
        };
        let config = crate::config_snapshot::current(cx);
        let (params, shell_notice) =
            self.launch
                .spawn_params(self.server_workspace, surface_id, &config);
        self.terminal.pending_host_notices.extend(shell_notice);
        self.begin_hosted_attach(deferred.intent, params, pending, cx);
    }

    fn from_terminal_state(
        launch: HostedLaunch,
        mut terminal: TerminalState,
        cx: &mut Context<Self>,
    ) -> Self {
        terminal.on_another_host = launch.on_another_host;
        let server_workspace = WorkspaceId(launch.workspace_id);
        terminal.is_at(server_workspace, launch.surface_id);
        let focus_handle = cx.focus_handle();

        let search_input = cx.new(|cx| {
            crate::widgets::text_input::TextInput::new("", "Find", cx).with_caret_trail()
        });
        cx.observe(&search_input, |this, _input, cx| {
            this.on_search_input_changed(cx);
        })
        .detach();

        spawn_event_pump_task(terminal.take_backend_events(), 0, cx);

        if let Some(global) = cx.try_global::<crate::terminal::blink::BlinkPhaseGlobal>() {
            let blink_phase = global.0.clone();
            cx.observe(
                &blink_phase,
                |view: &mut Self, phase, cx: &mut Context<Self>| {
                    if view.terminal.exited.is_some() {
                        return;
                    }
                    let new_visible = resolve_cursor_visible(
                        view.cursor_blink_mode,
                        view.terminal.cursor_blinking,
                        phase.read(cx).visible,
                    );
                    if new_visible != view.cursor_visible {
                        view.cursor_visible = new_visible;
                        if view.was_focused {
                            cx.notify();
                        }
                    }
                },
            )
            .detach();
        } else {
            log::warn!(
                "BlinkPhaseGlobal not installed - cursor will not blink for this TerminalView"
            );
        }

        if let Some(signal) = crate::theme::theme_signal(cx) {
            cx.observe(
                &signal,
                |_view: &mut Self, _signal, cx: &mut Context<Self>| {
                    cx.notify();
                },
            )
            .detach();
        } else {
            log::warn!(
                "ThemeSignalGlobal not installed - this TerminalView will not repaint on a theme change"
            );
        }

        let config = crate::config_snapshot::current(cx);
        let terminal_config = config.terminal.clone().unwrap_or_default();
        terminal.osc52_policy = terminal_config.osc52_clipboard.unwrap_or_default();
        let scroll_multiplier = terminal_config.resolved_scroll_multiplier();
        let cursor_blink_mode = terminal_config.cursor_blink.unwrap_or_default();
        let default_cursor_shape =
            renderer_cursor_shape_from_config(terminal_config.cursor_shape.unwrap_or_default());
        let cursor_color_override = cursor_color_override_from_config(&terminal_config);
        terminal.session_backend().set_default_cursor(
            engine_cursor_shape(default_cursor_shape),
            matches!(
                cursor_blink_mode,
                paneflow_config::schema::CursorBlinkConfig::On
            ),
        );
        let option_as_meta = config
            .option_as_meta
            .unwrap_or_else(crate::keys::default_option_as_meta);
        terminal.session_backend().set_option_as_alt(option_as_meta);
        let integrated_glyphs_enabled = terminal_config.resolved_integrated_glyphs();
        let color_emoji_enabled = terminal_config.resolved_color_emoji();
        let minimum_contrast = terminal_config.resolved_minimum_contrast();
        cx.on_release(|view, cx| view.release_cursor_shader_image(cx))
            .detach();
        let scrollbar_enabled = terminal_config.resolved_scrollbar_visible();

        Self {
            terminal,
            focus_handle,
            cursor_visible: true,
            selecting: false,
            cell_width: gpui::px(8.0),
            line_height: gpui::px(16.0),
            element_origin: Arc::new(Mutex::new(gpui::Point::default())),
            painted_rows: Arc::default(),
            pointer_hitbox: crate::terminal::element::PointerHitbox::default(),
            layout_cache: Arc::default(),
            scrollbar_metrics: Arc::new(Mutex::new(None)),
            scrollbar_drag: None,
            scrollbar_paging: None,
            scrollbar_paging_generation: 0,
            scrollbar_reveal: super::scrollbar_reveal::ScrollbarReveal::default(),
            scrollbar_hide_scheduled: false,
            progress_expiry_armed: false,
            scrollbar_seen_offset: 0,
            scrollbar_visible: false,
            scrollbar_enabled,
            horizontal_scroll_remainder: 0.,
            app_scroll_remainder: 0.0,
            scroll_motion: super::scroll_motion::TerminalScroll::new(
                super::scroll_motion::platform_of_this_session(),
                16.0,
                1.0,
            ),
            user_scroll: super::ghostty_session::UserScroll::default(),
            scroll_clock: super::scroll_motion::ScrollClock::default(),
            scroll_overrides_program: false,
            #[cfg(debug_assertions)]
            scroll_probe: std::rc::Rc::default(),
            search_active: false,
            search_input,
            search_query: String::new(),
            search_error: None,
            search_native_pending: None,
            search_native_retry_scheduled: false,
            search_native_snapshot: None,
            search_native_navigation_in_flight: None,
            search_native_navigation_generation: 0,
            search_native_navigation_queue: std::collections::VecDeque::new(),
            path_picker: None,
            clipboard_image_dir: super::clipboard_image::default_dir(),
            appearance_theme_generation: crate::theme::theme_generation(),
            option_as_meta,
            cursor_blink_mode,
            default_cursor_shape,
            cursor_color_override,
            scroll_multiplier,
            integrated_glyphs_enabled,
            color_emoji_enabled,
            minimum_contrast,
            pane_dim: 0.0,
            smooth_cursor_movement: terminal_config.resolved_smooth_cursor_movement(),
            cursor_rounded: terminal_config.resolved_cursor_rounded(),
            cursor_shader: terminal_config.resolved_cursor_shader(),
            was_focused: false,
            action_origin: cx.entity_id(),
            held_keys: Default::default(),
            focus_subscriptions: None,
            ghostty_pressed_keys: std::collections::HashMap::new(),
            ghostty_pending_text_key: None,
            copy_flash_started: None,
            hover_position: gpui::Point::default(),
            hovered_cell: None,
            hovered_row: None,
            ctrl_hovered_link: None,
            link_modifier_held: false,
            hover_link_cache: None,
            hover_link_resolver: resolve_hover_links,
            open_url: |url| crate::external_open::open_url(&url),
            mouse_down_link: None,
            mouse_down_cell: None,
            file_drag_press: None,
            held_buttons: Vec::new(),
            mouse_down_address: None,
            ime_marked_text: String::new(),
            ime_caret: Default::default(),
            needs_initial_clear: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            stop_pending_dock_launch: Arc::default(),
            terminal_window_size: Arc::new(Mutex::new(None)),
            launch,
            session_intent: SessionIntent::Create,
            remote_link: None,
            known_here_as: None,
            attach_epoch: 0,
            saved_scrollback: None,
            pump_epoch: 0,
            exit_announced: false,
            attach_started_at: std::time::Instant::now(),
            exit_runtime: None,
            relaunch_pending: false,
            launches: Launches::default(),
            claims_when_attached: false,
            outside_the_layout: false,
            replaces_its_session: false,
            follows_the_layout: false,
            recover_on_restore: false,
            deferred_launch: None,
            server_workspace,
            conversation: conversation::Conversation::default(),
            program_resume: crate::terminal::program_resume::ResumeState::None,
            pending_resume: None,
        }
    }

    pub(crate) fn stay_outside_the_layout(&mut self) {
        self.outside_the_layout = true;
    }

    pub(crate) fn cancel_pending_dock_launch(&self) {
        if self.outside_the_layout && self.terminal.hosted.is_none() {
            self.stop_pending_dock_launch
                .store(true, std::sync::atomic::Ordering::Release);
            self.terminal.ghostty_session().shutdown();
        }
    }

    pub(crate) fn launch_folder(&self) -> Option<&std::path::Path> {
        self.launch
            .cwd
            .as_deref()
            .filter(|_| self.launch.beside.is_none())
    }

    pub(crate) fn inherited_cwd(&self) -> Option<std::path::PathBuf> {
        let terminal = &self.terminal;
        if terminal.names_files_elsewhere() {
            return None;
        }
        [
            terminal.reported_cwd.as_deref(),
            terminal
                .pane_facts
                .foreground
                .as_ref()
                .and_then(|process| process.cwd.as_deref()),
            terminal.current_cwd.as_deref(),
        ]
        .into_iter()
        .flatten()
        .find_map(paneflow_launch::cwd::reported_folder)
        .or_else(|| self.launch.cwd.clone())
    }

    pub(crate) fn launch_workspace_id(&self) -> u64 {
        self.known_here_as
            .map_or(self.launch.workspace_id, |known| known.workspace)
    }

    pub(crate) fn move_to_workspace(&mut self, workspace_id: u64, on_the_server: WorkspaceId) {
        self.launch.workspace_id = workspace_id;
        if self.remote_link.is_none() && self.server_workspace != on_the_server {
            self.server_workspace = on_the_server;
            self.terminal.is_at(on_the_server, self.launch.surface_id);
        }
    }

    pub(super) fn server_address(&self) -> (u64, u64) {
        (self.server_workspace.0, self.launch.surface_id)
    }

    pub(crate) fn launch_env(&self) -> Option<std::collections::HashMap<String, String>> {
        self.launch.launch_env()
    }

    pub(crate) fn declared_type(&self) -> Option<&crate::surface_ui::DeclaredType> {
        self.launch.declared.as_ref()
    }

    pub(crate) fn shell(&self) -> Option<String> {
        self.launch.shell.clone()
    }

    #[cfg(test)]
    pub(crate) fn display_only_for_test(workspace_id: u64, cx: &mut Context<Self>) -> Self {
        let mut terminal = TerminalState::new_display_only(24, 80);
        drop(terminal.take_backend_events());
        Self::from_state_for_test(workspace_id, terminal, cx)
    }

    #[cfg(test)]
    fn pumped_display_only_for_test(workspace_id: u64, cx: &mut Context<Self>) -> Self {
        let terminal = TerminalState::new_display_only(24, 80);
        Self::from_state_for_test(workspace_id, terminal, cx)
    }

    #[cfg(test)]
    pub(crate) fn from_state_for_test(
        workspace_id: u64,
        terminal: TerminalState,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::from_terminal_state(
            HostedLaunch {
                workspace_id,
                cwd: None,
                initial_size: None,
                user_env: None,
                profile: TerminalSurfaceProfile::Normal,
                confine_to: None,
                fallback_to: None,
                space_env: None,
                surface_id: crate::layout_ids::allocate(),
                shell: None,
                on_another_host: false,
                declared: None,
                beside: None,
            },
            terminal,
            cx,
        )
    }
}

#[cfg(test)]
pub(crate) struct DisplayOnlyTerminals;

#[cfg(test)]
impl gpui::Global for DisplayOnlyTerminals {}

#[derive(Clone, Default)]
pub(crate) struct SurfaceStart {
    pub(crate) env: Option<std::collections::HashMap<String, String>>,
    pub(crate) shell: Option<String>,
    pub(crate) on_another_host: bool,
    pub(crate) declared: Option<crate::surface_ui::DeclaredType>,
    pub(crate) beside: Option<paneflow_config::schema::SessionId>,
}

impl From<Option<std::collections::HashMap<String, String>>> for SurfaceStart {
    fn from(env: Option<std::collections::HashMap<String, String>>) -> Self {
        Self {
            env,
            ..Self::default()
        }
    }
}

impl From<&paneflow_config::schema::SurfaceDefinition> for SurfaceStart {
    fn from(definition: &paneflow_config::schema::SurfaceDefinition) -> Self {
        Self {
            env: definition.env.clone(),
            shell: definition.shell.clone(),
            on_another_host: definition.host.is_some(),
            declared: crate::surface_ui::DeclaredType::of(definition),
            beside: None,
        }
    }
}

#[derive(Clone)]
struct HostedLaunch {
    workspace_id: u64,
    cwd: Option<std::path::PathBuf>,
    initial_size: Option<(usize, usize)>,
    user_env: Option<std::collections::HashMap<String, String>>,
    profile: TerminalSurfaceProfile,
    confine_to: Option<std::path::PathBuf>,
    fallback_to: Option<std::path::PathBuf>,
    space_env: Option<std::collections::HashMap<String, String>>,
    surface_id: u64,
    shell: Option<String>,
    on_another_host: bool,
    declared: Option<crate::surface_ui::DeclaredType>,
    beside: Option<paneflow_config::schema::SessionId>,
}

impl HostedLaunch {
    fn spawn_params(
        &self,
        workspace: WorkspaceId,
        surface_id: u64,
        config: &paneflow_config::schema::PaneFlowConfig,
    ) -> (crate::terminal::pty_session::SpawnParams, Option<String>) {
        TerminalState::resolve_spawn_launch(
            config,
            self.shell.as_deref(),
            self.cwd.clone(),
            workspace.0,
            surface_id,
            self.initial_size,
            self.space_env.as_ref(),
            self.user_env.clone(),
            self.profile,
        )
    }

    fn launch_env(&self) -> Option<std::collections::HashMap<String, String>> {
        crate::space_env::layered_env([self.space_env.clone(), self.user_env.clone()])
    }

    fn space_config_dirs(
        &self,
        launch_env: &std::collections::HashMap<String, String>,
    ) -> Vec<std::path::PathBuf> {
        self.space_env
            .as_ref()
            .map(|space_env| crate::space_env::config_dirs(space_env, launch_env))
            .unwrap_or_default()
    }
}

pub(super) const COPY_FLASH_DURATION: std::time::Duration = std::time::Duration::from_millis(450);

impl TerminalView {
    pub(super) fn start_copy_flash(&mut self) {
        self.copy_flash_started =
            (!crate::ui_primitives::reduce_motion()).then(std::time::Instant::now);
    }

    fn copy_flash_progress(&mut self) -> Option<f32> {
        let elapsed = self.copy_flash_started?.elapsed();
        if elapsed >= COPY_FLASH_DURATION || !self.terminal.session_backend().has_selection() {
            self.copy_flash_started = None;
            return None;
        }
        Some(elapsed.as_secs_f32() / COPY_FLASH_DURATION.as_secs_f32())
    }

    pub fn set_marked_text(&mut self, text: String, cx: &mut Context<Self>) {
        if self.ime_marked_text.is_empty() && !text.is_empty() {
            self.terminal.session_backend().clear_selection();
        }
        if !text.is_empty() {
            self.give_back_held_keys();
        }
        self.ime_marked_text = text;
        {
            self.ghostty_pending_text_key = None;
        }
        cx.notify();
    }

    pub fn clear_marked_text(&mut self, cx: &mut Context<Self>) {
        self.ime_marked_text.clear();
        cx.notify();
    }

    pub(crate) fn client_action_target(&self) -> Option<u64> {
        if self.terminal.remote {
            Some(self.action_origin.as_u64())
        } else {
            self.focus_subscriptions
                .as_ref()
                .map(|(window, _)| window.as_u64())
        }
    }

    pub(super) fn away_from_bottom(&self) -> bool {
        self.scroll_motion.is_active()
            || self
                .terminal
                .session_backend()
                .grid_metrics()
                .display_offset
                > 0
    }

    fn return_to_bottom_unless_scrolled(&mut self) {
        let typed_after = self.terminal.return_to_bottom.take();
        if typed_after != Some(self.user_scroll) {
            return;
        }
        self.scroll_motion.reset();
        if !self.terminal.session_backend().scroll_to_bottom() {
            self.terminal.return_to_bottom = typed_after;
        }
        self.terminal.dirty = true;
    }

    pub(super) fn show_what_was_pasted(&mut self, cx: &mut Context<Self>) {
        if self.away_from_bottom() {
            self.scroll_motion.reset();
            self.terminal.session_backend().scroll_to_bottom();
            self.terminal.dirty = true;
        }
        cx.notify();
    }

    pub(super) fn bottom_return_when_written(&self) -> BottomReturn {
        if self.away_from_bottom() {
            BottomReturn::WhenWritten(self.user_scroll)
        } else {
            BottomReturn::NotNeeded
        }
    }

    pub(super) fn write_client_key(
        &self,
        input: paneflow_terminal_ghostty::KeyInput,
        bottom_return: BottomReturn,
    ) -> super::pty_session::BackendInputResult {
        let anyone = super::ghostty_session::KeyReader::Anyone;
        self.write_key_for(input, bottom_return, anyone)
    }

    pub(super) fn write_key_for(
        &self,
        input: paneflow_terminal_ghostty::KeyInput,
        bottom_return: BottomReturn,
        reader: super::ghostty_session::KeyReader,
    ) -> super::pty_session::BackendInputResult {
        self.terminal.write_ghostty_key(
            self.server_address(),
            self.client_action_target(),
            input,
            self.option_as_meta,
            bottom_return,
            reader,
        )
    }

    pub fn commit_text(&mut self, text: &str) {
        self.give_back_held_keys();
        let was_composing = !self.ime_marked_text.is_empty();
        self.ime_marked_text.clear();
        {
            let pending = if was_composing {
                self.ghostty_pending_text_key.take();
                None
            } else {
                self.ghostty_pending_text_key.take()
            };
            let release_id = pending
                .as_ref()
                .map(|(keystroke, _, _)| super::input::ghostty_release_id(keystroke));
            let input = pending
                .as_ref()
                .map(|(keystroke, action, prefer_character_input)| {
                    super::input::ghostty_text_key_input(
                        keystroke,
                        *action,
                        *prefer_character_input,
                        text,
                    )
                })
                .unwrap_or_else(|| paneflow_terminal_ghostty::KeyInput {
                    key: paneflow_terminal_ghostty::Key::Unidentified,
                    action: paneflow_terminal_ghostty::KeyAction::Press,
                    modifiers: paneflow_terminal_ghostty::Modifiers::empty(),
                    consumed_modifiers: paneflow_terminal_ghostty::Modifiers::empty(),
                    text: text.to_string(),
                    unshifted_codepoint: None,
                    composing: false,
                });
            let mut release = input.clone();
            release.action = paneflow_terminal_ghostty::KeyAction::Release;
            release.text.clear();
            let result = self.write_client_key(input, self.bottom_return_when_written());
            if result == super::pty_session::BackendInputResult::Accepted
                && let Some(release_id) = release_id
            {
                self.ghostty_pressed_keys.insert(release_id, release);
            }
        }
    }

    pub fn send_text(&self, text: &str) {
        let _ = self.write_program_text(text);
    }

    #[cfg(test)]
    pub(crate) fn write_text(&self, text: &str) -> Result<(), &'static str> {
        input_outcome(self.terminal.write_to_pty(text.as_bytes().to_vec()))
    }

    pub(crate) fn write_program_text(&self, text: &str) -> Result<(), &'static str> {
        input_outcome(self.terminal.write_program_input(text.as_bytes().to_vec()))
    }

    pub fn bracketed_paste_enabled(&self) -> bool {
        self.terminal
            .session_backend()
            .modes()
            .contains(Modes::BRACKETED_PASTE)
    }

    const DECLARED_AGENT_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

    pub fn declare_launched_agent(&mut self, agent: crate::agent_launcher::TerminalAgent) {
        self.terminal.bind_runtime(Some(agent.runtime().id));
        self.declare_agent(agent);
    }

    pub fn declare_agent(&mut self, agent: crate::agent_launcher::TerminalAgent) {
        self.terminal.detected_agent = Some(agent);
        self.terminal.agent_confirmed = false;
        self.terminal.agent_declared_until =
            std::time::Instant::now().checked_add(Self::DECLARED_AGENT_GRACE);
    }

    pub fn declare_agent_from_command(&mut self, command: &str) {
        if let Some(agent) = crate::agent_launcher::TerminalAgent::from_launch_command(command) {
            self.declare_launched_agent(agent);
        }
    }

    pub fn send_command(&self, command: &str) {
        let mut bytes = command.as_bytes().to_vec();
        bytes.push(b'\r');
        self.terminal.write_to_pty(bytes);
    }

    pub fn marked_text_range(&self) -> Option<std::ops::Range<usize>> {
        if self.ime_marked_text.is_empty() {
            None
        } else {
            let utf16_len: usize = self.ime_marked_text.encode_utf16().count();
            Some(0..utf16_len)
        }
    }
}

impl TerminalView {
    fn pointer_style(&self, mouse_position: gpui::Point<gpui::Pixels>) -> gpui::CursorStyle {
        if self.scrollbar_grabbed()
            || self.scrollbar_gutter_contains(mouse_position)
            || self.ctrl_hovered_link.is_some()
        {
            gpui::CursorStyle::Arrow
        } else {
            pointer_cursor_style(self.terminal.session_backend().mouse_shape())
        }
    }
}

fn link_under(zones: &[HyperlinkZone], point: Point) -> Option<HyperlinkZone> {
    zones
        .iter()
        .find(|zone| {
            point.line == zone.start.line
                && point.column >= zone.start.column
                && point.column <= zone.end.column
        })
        .cloned()
}

pub(crate) const INPUT_REJECTED: &str =
    "the pane did not accept the input: it has no input, exited, or its input queue is full";

pub(crate) fn input_outcome(
    result: super::pty_session::BackendInputResult,
) -> Result<(), &'static str> {
    match result {
        super::pty_session::BackendInputResult::Accepted => Ok(()),
        super::pty_session::BackendInputResult::Rejected => Err(INPUT_REJECTED),
    }
}

impl TerminalView {
    fn hovered_line_text(&self) -> Option<(Line, String, Vec<usize>)> {
        let point = self.hovered_cell?;
        let backend = self.terminal.session_backend();
        let line = match &self.hovered_row {
            Some(seen) => backend.line_text_seen(point, seen)?,
            None => backend.line_text_at(point)?,
        };
        Some((line.line, line.text, line.char_to_column))
    }

    pub(super) fn path_on_its_host(&self, link: &HyperlinkZone) -> Option<String> {
        use crate::terminal::types::HyperlinkSource;
        if !self.terminal.remote || self.terminal.on_another_host {
            return None;
        }
        let path = match link.source {
            HyperlinkSource::RemotePath => link.uri.clone(),
            HyperlinkSource::Osc8 | HyperlinkSource::Regex => {
                paneflow_terminal_ghostty::osc7::path_of_a_file_url(&link.uri)?
            }
            HyperlinkSource::FilePath | HyperlinkSource::CodePath => return None,
        };
        let names_a_file = !path.ends_with(['/', '\\']) && !path.contains(char::is_control);
        names_a_file.then_some(path)
    }

    pub(crate) fn wanted_file(
        &self,
        file: &crate::app::remote_files::RemoteFile,
        label: String,
    ) -> Option<crate::remote_file::Wanted> {
        if self.terminal.exited.is_some() {
            return None;
        }
        Some(crate::remote_file::Wanted {
            link: self.remote_link.clone()?,
            session: self.terminal.session_id.to_string(),
            surface: self.server_address().1,
            host: file.host.clone(),
            label,
            cwd: self.terminal.current_cwd.clone().unwrap_or_default(),
            path: file.path.clone(),
        })
    }

    pub(super) fn resolve_links_at_hover(&mut self, hover_point: Point, cx: &mut Context<Self>) {
        if self.terminal.on_another_host {
            return;
        }
        let Some((line, mut line_text, mut char_to_col)) = self.hovered_line_text() else {
            self.hover_link_cache = None;
            self.ctrl_hovered_link = None;
            return;
        };
        let trimmed_len = line_text.trim_end().len();
        line_text.truncate(trimmed_len);
        char_to_col.truncate(line_text.chars().count());
        if self.terminal.remote {
            let pages = super::element::detect_urls_on_line_mapped(&line_text, line, &char_to_col);
            let paths = super::element::detect_remote_paths(&line_text, line, &char_to_col);
            self.ctrl_hovered_link =
                link_under(&pages, hover_point).or_else(|| link_under(&paths, hover_point));
            return;
        }
        let cwd = self.terminal.current_cwd.clone();
        if let Some(cache) = &self.hover_link_cache
            && cache.line == line
            && cache.cwd == cwd
            && cache.line_text == line_text
        {
            self.ctrl_hovered_link = link_under(&cache.zones, hover_point);
            if cache.settled {
                return;
            }
        } else {
            self.ctrl_hovered_link = None;
        }
        let resolver = self.hover_link_resolver;
        let seen = self.hovered_row.clone();
        let root = super::link_fallback::workspace_root(self.launch_workspace_id(), cx);
        let scope = super::link_fallback::LooseLinkScope {
            cwd: cwd.as_deref().map(std::path::PathBuf::from),
            index: super::link_fallback::link_index(root.as_deref(), cx),
            root,
        };
        let executor = cx.background_executor().clone();
        let resolved = cx.background_executor().spawn({
            let line_text = line_text.clone();
            let cwd = cwd.clone();
            async move {
                let mut zones = resolver(
                    &line_text,
                    line,
                    &char_to_col,
                    cwd.as_deref().map(std::path::Path::new),
                );
                let loose = super::link_fallback::loose_link_zones(
                    &line_text,
                    line,
                    &char_to_col,
                    scope,
                    executor,
                )
                .await;
                zones.extend(loose.zones);
                (zones, loose.settled)
            }
        });
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                let (zones, settled) = resolved.await;
                let _ = this.update(cx, |view, cx| {
                    view.hover_link_cache = Some(HoverLinkCache {
                        line,
                        cwd,
                        line_text,
                        zones,
                        settled,
                    });
                    if !view.link_modifier_held || view.hovered_cell != Some(hover_point) {
                        return;
                    }
                    let link = view
                        .hover_link_cache
                        .as_ref()
                        .and_then(|cache| link_under(&cache.zones, hover_point))
                        .filter(|link| match (&seen, &view.hovered_row) {
                            (Some(seen), Some(hovered)) => {
                                super::input::link_is_unchanged(link, seen, hovered)
                            }
                            (seen, hovered) => seen.is_none() && hovered.is_none(),
                        });
                    if link.is_some() {
                        view.ctrl_hovered_link = link;
                        cx.notify();
                    }
                });
            },
        )
        .detach();
    }
}

pub(crate) fn exit_closes_pane(
    runtime: std::time::Duration,
    code: i32,
    signal: Option<&str>,
    policy: paneflow_config::schema::TerminalExitPolicy,
) -> bool {
    exit_closes_surface(
        runtime,
        i64::from(code),
        signal,
        policy.on_completion,
        policy.quick_exit_threshold_ms,
    )
}

pub enum TerminalEvent {
    ChildExited,
    HostLinkResolved,
    RemoteSessionMissing,
    TitleChanged,
    CwdChanged(String),
    ShellPromptReady,
    ServiceDetected(ServiceInfo),
    SelectionCopied,
    Notice(String),
    NoticeOver(&'static str),
    OpenMarkdownPath(std::path::PathBuf),
    OpenForwardedPage(crate::port_forward::Address),
    OpenRemoteFile(String),
    QuickLook {
        files: Vec<super::LinkedFile>,
        window: gpui::AnyWindowHandle,
    },
    OpenWorkspaceLink(String),
    OpenCodePath {
        path: std::path::PathBuf,
        line: Option<u32>,
        col: Option<u32>,
        alternate: bool,
        window: gpui::AnyWindowHandle,
    },
    PickCodePath {
        query: String,
        window: gpui::AnyWindowHandle,
    },
    TreeFileDropped {
        path: std::path::PathBuf,
        root: std::path::PathBuf,
        window: gpui::AnyWindowHandle,
    },
    FontZoomChanged,
    FleetSearchRequested {
        query: String,
    },
    ProgramNotification {
        title: String,
        body: String,
        receipt: Option<super::ghostty_session::ShownReceipt>,
    },
    BellRang,
    ProgressStarted,
    AgentSessionChanged,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl gpui::Focusable for TerminalView {
    fn focus_handle(&self, _cx: &App) -> gpui::FocusHandle {
        self.focus_handle.clone()
    }
}

impl TerminalView {
    fn dispatch_context(&self) -> KeyContext {
        let mode = self.terminal.session_backend().modes();
        let mut ctx = KeyContext::default();
        ctx.add("Terminal");
        if self.search_active {
            ctx.add("Search");
        }

        if mode.contains(Modes::ALT_SCREEN) {
            ctx.set("screen", "alt");
        } else {
            ctx.set("screen", "normal");
        }

        if mode.contains(Modes::APP_CURSOR) {
            ctx.add("DECCKM");
        }
        if mode.contains(Modes::APP_KEYPAD) {
            ctx.add("DECPAM");
        }
        if mode.contains(Modes::BRACKETED_PASTE) {
            ctx.add("bracketed_paste");
        }
        if mode.contains(Modes::FOCUS_IN_OUT) {
            ctx.add("report_focus");
        }
        if mode.contains(Modes::ALTERNATE_SCROLL) {
            ctx.add("alternate_scroll");
        }

        if mode.intersects(Modes::MOUSE_MODE) {
            ctx.add("any_mouse_reporting");
            if mode.contains(Modes::MOUSE_MOTION) {
                ctx.set("mouse_reporting", "motion");
            } else if mode.contains(Modes::MOUSE_DRAG) {
                ctx.set("mouse_reporting", "drag");
            } else {
                ctx.set("mouse_reporting", "click");
            }
        } else {
            ctx.set("mouse_reporting", "off");
        }

        if mode.contains(Modes::SGR_MOUSE) {
            ctx.set("mouse_format", "sgr");
        } else if mode.contains(Modes::UTF8_MOUSE) {
            ctx.set("mouse_format", "utf8");
        } else {
            ctx.set("mouse_format", "normal");
        }

        ctx
    }
}

impl TerminalView {
    fn open_path_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal.names_files_elsewhere() {
            return;
        }
        if self.path_picker.is_some() {
            return;
        }
        let cwd = self.terminal.current_cwd.clone();
        let line = self.text_before_cursor();
        let quoting = self.terminal.shell_quoting;
        let anchor = self.cursor_cell_bounds();
        let picker = cx.new(|cx| PathPicker::new(cwd, &line, quoting, anchor, window, cx));
        let events = cx.subscribe_in(&picker, window, Self::handle_path_picker_event);
        let focus = picker.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.path_picker = Some(PathPickerSlot {
            picker,
            _events: events,
        });
        cx.notify();
    }

    fn handle_path_picker_event(
        &mut self,
        picker: &gpui::Entity<PathPicker>,
        event: &PathPickerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .path_picker
            .as_ref()
            .is_none_or(|slot| slot.picker != *picker)
        {
            return;
        }
        self.path_picker = None;
        match event {
            PathPickerEvent::Picked(insertion) => {
                self.terminal.claim_terminal();
                if insertion.erased > 0 {
                    self.terminal
                        .write_to_pty(vec![BACKSPACE; insertion.erased]);
                }
                if !insertion.text.is_empty() {
                    self.write_paste_text(&insertion.text);
                }
                self.focus_handle.focus(window, cx);
            }
            PathPickerEvent::Refused => {
                cx.emit(TerminalEvent::Notice(
                    "Can't insert a path with control characters in its name".to_owned(),
                ));
                self.focus_handle.focus(window, cx);
            }
            PathPickerEvent::Dismissed { refocus: true } => self.focus_handle.focus(window, cx),
            PathPickerEvent::Dismissed { refocus: false } => {}
        }
        cx.notify();
    }

    fn text_before_cursor(&self) -> String {
        let backend = self.terminal.session_backend();
        let metrics = backend.grid_metrics();
        let cursor = metrics.cursor;
        let mut before: String = match backend.line_text_at(cursor) {
            Some(line) => line
                .text
                .chars()
                .zip(line.char_to_column)
                .take_while(|(_, column)| *column < cursor.column.0)
                .map(|(ch, _)| ch)
                .collect(),
            None => return String::new(),
        };
        let mut row = cursor.line.0;
        while !before.contains(char::is_whitespace) && row > metrics.topmost_line.0 {
            row -= 1;
            let filled = backend
                .line_text_at(Point {
                    line: Line(row),
                    ..cursor
                })
                .map(|line| line.text)
                .filter(|text| !text.ends_with(char::is_whitespace));
            let Some(filled) = filled else {
                break;
            };
            before.insert_str(0, &filled);
        }
        before
    }

    fn cursor_cell_bounds(&self) -> gpui::Bounds<gpui::Pixels> {
        let origin = *self
            .element_origin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let metrics = self.terminal.session_backend().grid_metrics();
        let last_row = metrics.screen_lines.saturating_sub(1) as i64;
        let row =
            (i64::from(metrics.cursor.line.0) + metrics.display_offset as i64).clamp(0, last_row);
        let column = metrics
            .cursor
            .column
            .0
            .min(metrics.columns.saturating_sub(1));
        gpui::Bounds::new(
            gpui::point(
                origin.x + self.cell_width * column as f32,
                origin.y + self.line_height * row as f32,
            ),
            gpui::size(self.cell_width, self.line_height),
        )
    }

    pub(super) fn apply_terminal_focus(&mut self, focused: bool) {
        if !focused {
            self.give_back_held_keys();
        }
        if focused == self.was_focused {
            return;
        }

        self.terminal.set_terminal_focused(focused);
        if !focused {
            self.layout_cache
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .reset_cursor_effects();
            self.release_ghostty_pressed_keys();
        }
        if self
            .terminal
            .session_backend()
            .modes()
            .contains(Modes::FOCUS_IN_OUT)
        {
            use paneflow_api::methods::surface::{FocusAction, SurfaceEvent};
            self.write_surface_event(SurfaceEvent::Focus {
                action: if focused {
                    FocusAction::In
                } else {
                    FocusAction::Out
                },
            });
        }
        self.was_focused = focused;
    }

    fn release_cursor_shader_image(&self, cx: &mut App) {
        if let Some(image) = self
            .layout_cache
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take_cursor_shader_image()
        {
            cx.drop_image(image, None);
        }
    }
}

fn spawn_event_pump_task(
    events_rx: TerminalBackendEvents,
    epoch: u64,
    cx: &mut Context<TerminalView>,
) {
    cx.spawn(
        async move |this: gpui::WeakEntity<TerminalView>, cx: &mut gpui::AsyncApp| {
            let mut events_rx = events_rx;
            let mut immediate_ghostty_wakeup_burst_active = false;
            while let Some(first_event) = events_rx.next().await {
                let mut batch = Vec::with_capacity(32);
                let mut dequeued = 1usize;
                let render_wakeup_immediately = RENDER_WAKEUP_IMMEDIATELY;
                let mut had_wakeup = first_event.is_wakeup();
                let leading_immediate_wakeup = render_wakeup_immediately
                    && had_wakeup
                    && !immediate_ghostty_wakeup_burst_active;
                if leading_immediate_wakeup {
                    immediate_ghostty_wakeup_burst_active = true;
                    let result = cx.update(|cx| {
                        this.update(
                            cx,
                            |view: &mut TerminalView, cx: &mut Context<TerminalView>| {
                                if view.pump_epoch != epoch {
                                    return false;
                                }
                                view.apply_backend_wakeup(cx);
                                true
                            },
                        )
                    });
                    if !matches!(result, Ok(true)) {
                        break;
                    }
                    had_wakeup = false;
                }
                if !had_wakeup && !leading_immediate_wakeup {
                    batch.push(first_event);
                }

                let mut batch_window_elapsed = false;
                {
                    let timer = futures::FutureExt::fuse(smol::Timer::after(
                        std::time::Duration::from_millis(4),
                    ));
                    futures::pin_mut!(timer);
                    loop {
                        futures::select_biased! {
                            event = events_rx.next() => {
                                match event {
                                    Some(event) if event.is_wakeup() => {
                                        had_wakeup = true;
                                        dequeued += 1;
                                    }
                                    Some(event) => {
                                        batch.push(event);
                                        dequeued += 1;
                                    }
                                    None => break,
                                }
                                if dequeued >= 100 { break; }
                            }
                            _ = timer => {
                                batch_window_elapsed = true;
                                break;
                            },
                        }
                    }
                }
                if batch_window_elapsed {
                    immediate_ghostty_wakeup_burst_active = false;
                }

                let result = cx.update(|cx| {
                    this.update(
                        cx,
                        |view: &mut TerminalView, cx: &mut Context<TerminalView>| {
                            if view.pump_epoch != epoch {
                                return false;
                            }
                            let old_title = view.terminal.title.clone();
                            let old_cwd = view.terminal.current_cwd.clone();
                            view.terminal.sync_channels();
                            if had_wakeup {
                                view.terminal.process_backend_wakeup();
                            }
                            let missing = view.remote_missing();
                            let ended = view.remote_ended();
                            for event in batch {
                                view.terminal.process_backend_event(event);
                            }
                            view.return_to_bottom_unless_scrolled();
                            if !missing && view.remote_missing() {
                                cx.emit(TerminalEvent::RemoteSessionMissing);
                            }
                            if !ended && view.remote_ended() {
                                view.follow_remote_restart(cx);
                            }
                            if let Some((point, seen, link)) =
                                view.terminal.take_resolved_hover_link()
                            {
                                view.apply_resolved_hover_link(point, seen, link, cx);
                            }

                            let clipboard_ops =
                                std::mem::take(&mut view.terminal.pending_clipboard_ops);
                            for text in clipboard_ops {
                                crate::user_clipboard::copy_for_a_program(
                                    cx,
                                    ClipboardItem::new_string(sanitize_osc52(&text)),
                                );
                            }

                            for notice in std::mem::take(&mut view.terminal.host_notices_over) {
                                cx.emit(TerminalEvent::NoticeOver(notice));
                            }
                            for notice in std::mem::take(&mut view.terminal.pending_host_notices) {
                                cx.emit(TerminalEvent::Notice(notice));
                            }
                            for notification in
                                std::mem::take(&mut view.terminal.pending_notifications)
                            {
                                cx.emit(TerminalEvent::ProgramNotification {
                                    title: notification.title,
                                    body: notification.body,
                                    receipt: notification.receipt,
                                });
                            }
                            if std::mem::take(&mut view.terminal.bell_rang) {
                                cx.emit(TerminalEvent::BellRang);
                            }
                            if std::mem::take(&mut view.terminal.progress_started)
                                && view.attach_started_at.elapsed() >= PROGRESS_KNOWN_ON_ATTACH
                            {
                                cx.emit(TerminalEvent::ProgressStarted);
                            }

                            if !view.terminal.remote
                                && view.terminal.retains_final_view()
                                && !view.exit_announced
                            {
                                view.exit_announced = true;
                                view.exit_runtime = Some(view.attach_started_at.elapsed());
                                cx.emit(TerminalEvent::ChildExited);
                            }
                            if view.terminal.title != old_title {
                                cx.emit(TerminalEvent::TitleChanged);
                            }
                            if view.terminal.current_cwd != old_cwd
                                && let Some(ref cwd) = view.terminal.current_cwd
                            {
                                cx.emit(TerminalEvent::CwdChanged(cwd.clone()));
                            }
                            if view.terminal.take_shell_prompt_ready() {
                                cx.emit(TerminalEvent::ShellPromptReady);
                            }

                            view.arm_progress_expiry(cx);
                            view.process_dirty_terminal(cx);
                            view.relaunch_when_ended(cx);
                            view.follow_restart(cx);
                            true
                        },
                    )
                });
                if !matches!(result, Ok(true)) {
                    break;
                }

                smol::future::yield_now().await;
            }
        },
    )
    .detach();
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let window_id = window.window_handle().window_id();
        if self.focus_subscriptions.as_ref().map(|binding| binding.0) != Some(window_id) {
            if self.focus_subscriptions.take().is_some() {
                self.apply_terminal_focus(false);
                self.release_ghostty_pressed_keys();
                self.selecting = false;
                self.scrollbar_drag = None;
                self.scrollbar_paging = None;
                self.settle_smooth_scroll();
                self.horizontal_scroll_remainder = 0.;
                self.app_scroll_remainder = 0.0;
                self.hovered_cell = None;
                self.hovered_row = None;
                self.ctrl_hovered_link = None;
                self.link_modifier_held = false;
                self.hover_link_cache = None;
                self.mouse_down_link = None;
                self.mouse_down_cell = None;
                self.file_drag_press = None;
                self.ime_marked_text.clear();
                self.path_picker = None;
                *self
                    .element_origin
                    .lock()
                    .unwrap_or_else(|err| err.into_inner()) = gpui::Point::default();
                *self
                    .painted_rows
                    .lock()
                    .unwrap_or_else(|err| err.into_inner()) = Default::default();
                *self
                    .scrollbar_metrics
                    .lock()
                    .unwrap_or_else(|err| err.into_inner()) = None;
                self.release_cursor_shader_image(cx);
                *self
                    .layout_cache
                    .lock()
                    .unwrap_or_else(|err| err.into_inner()) =
                    crate::terminal::element::TerminalRenderCache::default();
            }
            let focus_handle = self.focus_handle.clone();
            let focus_in = cx.on_focus_in(&focus_handle, window, |view, _window, cx| {
                view.apply_terminal_focus(true);
                view.follow_search(cx);
                cx.notify();
            });
            let focus_out = cx.on_focus_out(&focus_handle, window, |view, _event, _window, cx| {
                view.apply_terminal_focus(false);
                cx.notify();
            });
            let deactivated = cx.observe_window_activation(window, |view, window, cx| {
                if !window.is_window_active() {
                    view.apply_terminal_focus(false);
                    cx.notify();
                }
            });
            self.focus_subscriptions = Some((window_id, [focus_in, focus_out, deactivated]));
        }

        if self.link_modifier_held && self.hovered_cell.is_some() {
            cx.on_next_frame(window, |view, _window, cx| view.follow_hovered_link(cx));
        }

        if self.selecting {
            cx.on_next_frame(window, |view, _window, _cx| {
                if view.selecting {
                    view.follow_missed_drag();
                }
            });
        }

        let window_active = window.is_window_active();
        let focused = self.focus_handle.is_focused(window) && window_active;
        self.apply_terminal_focus(focused);
        let backend = self.terminal.session_backend();
        let theme_generation = crate::theme::theme_generation();
        if self.appearance_theme_generation != theme_generation && backend.refresh_appearance() {
            self.appearance_theme_generation = theme_generation;
        }
        let terminal_mode = backend.modes();

        let frame_metrics = crate::terminal::element::resolve_frame_metrics(
            window,
            cx,
            self.terminal.font_size_override,
        );
        self.cell_width = frame_metrics.dimensions.cell_width;
        self.line_height = frame_metrics.dimensions.line_height;

        #[cfg(debug_assertions)]
        let keystroke_at = self.terminal.last_keystroke_at.take();

        self.sync_search_with_terminal(cx);
        if self.search_native_navigation_in_flight.is_none()
            && !self.search_native_navigation_queue.is_empty()
        {
            cx.on_next_frame(window, |view, _window, cx| {
                view.dispatch_native_search_navigation(cx);
            });
        }

        let search_match_rects = if self.search_active {
            self.search_native_snapshot
                .as_ref()
                .map(|state| {
                    state
                        .viewport_matches
                        .iter()
                        .map(|found| SearchHighlight {
                            start: found.start,
                            end: found.end,
                            is_active: state.selected_match.as_ref().is_some_and(|selected| {
                                selected.start == found.start && selected.end == found.end
                            }),
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let alt_screen = terminal_mode.contains(Modes::ALT_SCREEN);
        let cursor_visible = self.cursor_visible || alt_screen;

        let search_rail_lines: Arc<[usize]> = if self.search_active {
            self.search_native_snapshot
                .as_ref()
                .map(|state| state.rail_offsets.clone())
                .unwrap_or_default()
        } else {
            Arc::default()
        };

        let scroll_frame = self.scroll_frame(cx);
        if scroll_frame.request_frame {
            window.request_animation_frame();
        }
        let copy_flash = self.copy_flash_progress();
        if copy_flash.is_some() {
            window.request_animation_frame();
        }
        let scroll_target = scroll_frame.target;
        let scrollbar_presence = self.scrollbar_presence(window, cx);

        let terminal_element = TerminalElement::new(
            self.terminal.session_backend(),
            cursor_visible,
            focused,
            self.terminal.exit_overlay_code(),
            self.terminal.exit_signal.clone(),
            self.element_origin.clone(),
            search_match_rects,
            self.ctrl_hovered_link
                .as_ref()
                .map(|link| (link.start.line.0, link.start.column.0, link.end.column.0)),
            self.ime_marked_text.clone(),
            self.focus_handle.clone(),
            cx.entity().clone(),
            self.needs_initial_clear.clone(),
            self.terminal_window_size.clone(),
            self.scrollbar_metrics.clone(),
            scrollbar_presence,
            search_rail_lines,
            self.default_cursor_shape,
            self.cursor_color_override,
            self.integrated_glyphs_enabled,
            self.color_emoji_enabled,
            self.minimum_contrast,
            self.pane_dim,
            frame_metrics,
            alt_screen,
            self.layout_cache.clone(),
            scroll_target,
            #[cfg(debug_assertions)]
            keystroke_at,
        )
        .with_smooth_cursor_movement(
            self.smooth_cursor_movement && focused && self.terminal.has_keyboard_input(),
        )
        .with_cursor_rounded(self.cursor_rounded)
        .with_cursor_shader(if focused && self.terminal.has_keyboard_input() {
            self.cursor_shader
        } else {
            CursorShader::Off
        })
        .with_copy_flash(copy_flash)
        .with_search_dim(self.search_active && !self.search_query.is_empty())
        .with_pointer_hitbox(self.pointer_hitbox.clone())
        .with_painted_rows(self.painted_rows.clone());

        let terminal_body = terminal_element;

        let search_active = self.search_active;

        let mut el = div()
            .id("terminal-view")
            .key_context(self.dispatch_context())
            .track_focus(&self.focus_handle)
            .on_modifiers_changed(cx.listener(Self::handle_modifiers_changed))
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_key_up(cx.listener(Self::handle_key_up))
            .on_any_mouse_down(cx.listener(Self::handle_mouse_down))
            .on_mouse_move(cx.listener(Self::handle_mouse_move))
            .on_hover(cx.listener(|this, hovered: &bool, _window, cx| {
                if !*hovered && this.scrollbar_set_hovered(false) {
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::handle_mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::handle_mouse_up))
            .on_mouse_up_out(MouseButton::Right, cx.listener(Self::handle_mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::handle_mouse_up))
            .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::handle_mouse_up))
            .on_action(cx.listener(|this, _: &crate::TerminalCopy, window, cx| {
                this.handle_copy(window, cx);
            }))
            .on_action(cx.listener(|this, _: &crate::TerminalPaste, window, cx| {
                this.handle_paste(window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &crate::TerminalSelectAll, window, cx| {
                    this.handle_select_all(window, cx);
                }),
            )
            .on_scroll(cx.listener(Self::handle_scroll_wheel))
            .on_action(cx.listener(|this, _: &crate::ScrollPageUp, window, cx| {
                this.handle_scroll_page_up(window, cx);
            }))
            .on_action(cx.listener(|this, _: &crate::ScrollPageDown, window, cx| {
                this.handle_scroll_page_down(window, cx);
            }))
            .on_action(cx.listener(|this, _: &crate::JumpPrevPrompt, _window, cx| {
                this.jump_to_prompt(true, cx);
            }))
            .on_action(cx.listener(|this, _: &crate::JumpNextPrompt, _window, cx| {
                this.jump_to_prompt(false, cx);
            }))
            .on_action(cx.listener(|this, _: &crate::ToggleSearch, window, cx| {
                this.open_search(window, cx);
            }))
            .on_action(cx.listener(|this, _: &crate::QuickLook, window, cx| {
                this.quick_look(window.window_handle(), cx);
            }))
            .on_action(cx.listener(|this, _: &crate::DismissSearch, window, cx| {
                this.close_search(window, cx);
            }))
            .on_action(cx.listener(|this, _: &crate::SearchNext, _window, cx| {
                this.search_newer(cx);
            }))
            .on_action(cx.listener(|this, _: &crate::SearchPrev, _window, cx| {
                this.search_older(cx);
            }))
            .on_action(
                cx.listener(|this, _: &crate::FontSizeIncrease, _window, cx| {
                    this.font_zoom_step(1.0, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::FontSizeDecrease, _window, cx| {
                    this.font_zoom_step(-1.0, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &crate::FontSizeReset, _window, cx| {
                this.font_zoom_reset(cx);
            }))
            .on_action(
                cx.listener(|this, _: &crate::ToggleFleetSearch, _window, cx| {
                    this.request_fleet_search(cx);
                }),
            )
            .on_drop(cx.listener(Self::handle_file_drop))
            .on_drop(cx.listener(Self::handle_surface_file_drop))
            .on_action(
                cx.listener(|this, _: &crate::ClearScrollHistory, _window, cx| {
                    this.clear_scroll_history(cx);
                }),
            )
            .on_action(cx.listener(|this, _: &crate::ResetTerminal, _window, cx| {
                this.reset_terminal(cx);
            }))
            .on_action(cx.listener(|this, _: &crate::InsertPath, window, cx| {
                this.open_path_picker(window, cx);
            }))
            .size_full()
            .child(terminal_body);

        let accepts_files = self.can_take_surface_file();
        el = el.drag_over::<super::SurfaceFileDrag>(move |style, drag, _, _| {
            if drag.0.borrow().is_none() {
                return style;
            }
            if accepts_files {
                style.cursor(gpui::CursorStyle::DragCopy)
            } else {
                drag.refused(style)
            }
        });
        if self.offers_surface_file() {
            use super::file_drop::FileDragPreview;
            let source = cx.entity().downgrade();
            let shown = source.clone();
            el = el
                .on_drag(super::SurfaceFileDrag::default(), move |drag, _, _, cx| {
                    *drag.0.borrow_mut() = source.upgrade().and_then(|view| {
                        view.update(cx, |view, _| view.take_surface_file_drag_origin())
                    });
                    drag.prepare();
                    cx.new(|_| FileDragPreview)
                })
                .external_drag_payload(move |drag: &super::SurfaceFileDrag, _, cx| {
                    drag.payload().unwrap_or_else(|reason| {
                        let _ =
                            shown.update(cx, |view, cx| view.say_it_was_not_dragged(&reason, cx));
                        None
                    })
                });
            #[cfg(windows)]
            {
                el = el.on_drag_move(cx.listener(Self::drag_out_of_the_window));
            }
        } else {
            el = el.cursor(self.pointer_style(window.mouse_position()));
        }

        if search_active {
            el = el.child(self.render_find_bar(cx));
        }

        if let Some(bar) = self.render_host_link_bar(crate::theme::active_palette(), cx) {
            el = el.child(bar);
        }

        let tree_drop = self.accepts_prefill().then(|| {
            let ui = crate::theme::active_palette();
            div()
                .id("terminal-tree-drop")
                .debug_selector(|| "terminal-tree-drop".into())
                .absolute()
                .inset_0()
                .drag_over::<crate::app::drag::FileTreeDrag>(move |style, _, _, _| {
                    style
                        .border_2()
                        .border_color(ui.accent_color.opacity(0.7))
                        .bg(ui.accent_color.opacity(0.08))
                })
                .on_drop(cx.listener(Self::handle_tree_drop))
        });

        let scrollbar_drag_follower = self.scrollbar_grabbed().then(|| {
            let follow = cx.listener(Self::follow_scrollbar_drag);
            gpui::canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    window.on_mouse_event(
                        move |event: &gpui::MouseMoveEvent, phase, window, cx| {
                            if phase == gpui::DispatchPhase::Bubble {
                                follow(event, window, cx);
                            }
                        },
                    );
                },
            )
            .absolute()
            .size_0()
        });

        div()
            .size_full()
            .relative()
            .child(el)
            .children(scrollbar_drag_follower)
            .children(tree_drop)
            .children(self.path_picker.as_ref().map(|slot| slot.picker.clone()))
    }
}

fn resolve_cursor_visible(
    mode: paneflow_config::schema::CursorBlinkConfig,
    decscusr_blinking: bool,
    phase_visible: bool,
) -> bool {
    use paneflow_config::schema::CursorBlinkConfig as M;
    match mode {
        M::On => phase_visible,
        M::Off => true,
        M::TerminalControlled => {
            if decscusr_blinking {
                phase_visible
            } else {
                true
            }
        }
    }
}

#[cfg(test)]
pub(crate) use tests::{
    SharedTerminal, counting_endpoint, echo_through, enter_the_alternate_screen, redraw,
    requested_grid, select_word, selected_text, shown_grid, shows,
};

#[cfg(test)]
mod tests {
    use gpui::Platform as _;
    mod exact_cells;
    mod typed_keys;

    use gpui::Entity;

    use super::*;

    #[test]
    fn a_program_closes_its_pane_unless_it_failed_quickly_or_was_stopped() {
        let policy = paneflow_config::schema::TerminalExitPolicy::default();
        let check = |runtime, code, signal| exit_closes_pane(runtime, code, signal, policy);
        let quick = std::time::Duration::from_millis(100);
        let long = std::time::Duration::from_millis(1_000);
        assert!(check(long, 1, None), "a long run closes whatever its code");
        assert!(check(quick, 0, None), "a quick success closes");
        assert!(
            !check(quick, 127, None),
            "a quick failure stays to show why"
        );
        assert!(
            !check(std::time::Duration::from_millis(250), 1, None),
            "the window is inclusive"
        );
        assert!(!check(long, 0, Some("SIGHUP")), "a signal is a stop");
        assert!(
            !check(long, 0xC000_013Au32.cast_signed(), None),
            "a forced host stop on Windows is a stop"
        );
        assert!(
            !check(long, 0xC000_0005_u32.cast_signed(), None),
            "a crash on Windows stays, as a signal does elsewhere"
        );
        assert!(!check(long, -1, None), "a runtime failure stays");
    }

    #[test]
    fn a_fork_reuses_the_launch_env_of_its_source_with_the_profile_on_top() {
        let launch = HostedLaunch {
            workspace_id: 1,
            cwd: None,
            initial_size: None,
            user_env: Some(std::collections::HashMap::from([(
                "CLAUDE_CONFIG_DIR".to_string(),
                "/profile/.claude".to_string(),
            )])),
            profile: TerminalSurfaceProfile::Normal,
            confine_to: None,
            fallback_to: None,
            surface_id: 1,
            shell: None,
            on_another_host: false,
            space_env: Some(std::collections::HashMap::from([
                (
                    "CLAUDE_CONFIG_DIR".to_string(),
                    "/space/.claude".to_string(),
                ),
                ("GIT_AUTHOR_NAME".to_string(), "Work Me".to_string()),
            ])),
            declared: None,
            beside: None,
        };
        let env = launch.launch_env().expect("a launch env");
        assert_eq!(
            env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
            Some("/profile/.claude")
        );
        assert_eq!(
            env.get("GIT_AUTHOR_NAME").map(String::as_str),
            Some("Work Me")
        );
        let bare = HostedLaunch {
            user_env: None,
            space_env: None,
            ..launch
        };
        assert_eq!(bare.launch_env(), None);
    }

    #[test]
    fn sanitize_osc52_strips_injection_controls_keeps_tab_and_newline() {
        let dirty = "echo hi\r\x1b[31mX\x1b[0m\u{7f}\u{0085}\tcol\nnext - café 🦀";
        let clean = sanitize_osc52(dirty);
        assert_eq!(clean, "echo hi[31mX[0m\tcol\nnext - café 🦀");
        assert!(
            !clean.contains('\r'),
            "CR (commits a line on paste) removed"
        );
        assert!(!clean.contains('\u{1b}'), "ESC removed");
        assert!(!clean.contains('\u{7f}'), "DEL removed");
        assert!(!clean.contains('\u{85}'), "C1 (NEL) removed");
        assert!(clean.contains('\t') && clean.contains('\n'), "TAB/LF kept");
    }

    const HOST_WINDOW_W: f32 = 800.0;
    const HOST_WINDOW_H: f32 = 600.0;

    struct TerminalHost {
        terminal: Option<Entity<TerminalView>>,
        cached: bool,
    }

    impl Render for TerminalHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let mut root = div().size_full();
            if let Some(terminal) = self.terminal.clone() {
                root = if self.cached {
                    root.child(terminal.cached(gpui::StyleRefinement::default().size_full()))
                } else {
                    root.child(terminal)
                };
            }
            root
        }
    }

    struct NotifyProbe {
        hits: std::rc::Rc<std::cell::Cell<usize>>,
        _subscription: gpui::Subscription,
    }

    impl NotifyProbe {
        fn hits(&self) -> usize {
            self.hits.get()
        }

        fn reset(&self) {
            self.hits.set(0);
        }
    }

    fn install_blink_phase(
        cx: &mut gpui::TestAppContext,
    ) -> Entity<crate::terminal::blink::BlinkPhase> {
        cx.update(|cx| {
            let phase = cx.new(|_| crate::terminal::blink::BlinkPhase::default());
            cx.set_global(crate::terminal::blink::BlinkPhaseGlobal(phase.clone()));
            phase
        })
    }

    fn hosted_terminal(
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<TerminalView>,
        Entity<TerminalHost>,
        gpui::VisualTestContext,
    ) {
        let (terminal, host, mut cx) =
            hosted_terminal_built_by(cx, TerminalView::display_only_for_test);
        wait_for_the_grid(&terminal, &mut cx);
        (terminal, host, cx)
    }

    fn wait_for_the_grid(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
    ) -> (usize, usize) {
        redraw(cx);
        settle_until(cx, "the grid of the window", |cx| {
            terminal.update(cx, |view, _| view.terminal.process_backend_wakeup());
            redraw(cx);
            let requested = requested_grid(terminal, cx);
            terminal.read_with(cx, |view, _| {
                let painted = view.painted_rows.lock().unwrap();
                (painted.columns(), painted.len()) == requested
                    && *painted == view.terminal.session_backend().published_rows()
            })
        });
        requested_grid(terminal, cx)
    }

    fn hosted_terminal_built_by(
        cx: &mut gpui::TestAppContext,
        build: impl FnOnce(u64, &mut Context<TerminalView>) -> TerminalView + 'static,
    ) -> (
        Entity<TerminalView>,
        Entity<TerminalHost>,
        gpui::VisualTestContext,
    ) {
        hosted_terminal_opened_by(cx, build, false)
    }

    fn hosted_terminal_opened_by(
        cx: &mut gpui::TestAppContext,
        build: impl FnOnce(u64, &mut Context<TerminalView>) -> TerminalView + 'static,
        focused: bool,
    ) -> (
        Entity<TerminalView>,
        Entity<TerminalHost>,
        gpui::VisualTestContext,
    ) {
        let captured = std::rc::Rc::new(std::cell::RefCell::new(None));
        let sink = captured.clone();
        let (host, mut cx) = cx.add_window_view(move |window, cx| {
            let terminal = cx.new(|cx| build(1, cx));
            if focused {
                let handle = terminal.read(cx).focus_handle.clone();
                handle.focus(window, cx);
            }
            *sink.borrow_mut() = Some(terminal.clone());
            TerminalHost {
                terminal: Some(terminal),
                cached: false,
            }
        });
        cx.update(|window, _cx| window.activate_window());
        cx.simulate_resize(gpui::size(gpui::px(HOST_WINDOW_W), gpui::px(HOST_WINDOW_H)));
        cx.run_until_parked_with_frame();
        let terminal = captured
            .borrow()
            .clone()
            .expect("the host must build its terminal view");
        (terminal, host, cx)
    }

    pub(crate) struct SharedTerminal {
        _home: Option<tempfile::TempDir>,
        server: Option<crate::test_server::TestServer>,
        pub(crate) owner_link: paneflow_wire::link::Link,
        owner_events: std::sync::mpsc::Receiver<paneflow_wire::link::LinkEvent>,
        viewer_link: paneflow_wire::link::Link,
        workspace: u64,
        surface: u64,
        session: paneflow_config::schema::SessionId,
        owner: serde_json::Value,
    }

    impl SharedTerminal {
        const PATIENCE: std::time::Duration = std::time::Duration::from_secs(30);

        pub(crate) fn start() -> Self {
            let home = tempfile::tempdir().unwrap();
            let path = home.path().to_path_buf();
            Self::serve(&path, Some(home))
        }

        pub(crate) fn start_in(home: &std::path::Path) -> Self {
            Self::serve(home, None)
        }

        fn serve(home: &std::path::Path, temporary: Option<tempfile::TempDir>) -> Self {
            use paneflow_wire::link::{Link, LinkHello};
            use serde_json::json;
            let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
            std::fs::write(
                home.join("paneflow.json"),
                json!({"default_shell": shell, "shell_integration": false}).to_string(),
            )
            .unwrap();
            let server = crate::test_server::TestServer::start(home);
            let hello = || {
                LinkHello::new(
                    "app",
                    crate::terminal::host_link::CLIENT_NAME,
                    env!("CARGO_PKG_VERSION"),
                )
            };
            let (owner_link, owner_events) =
                Link::open_with_channel(server.endpoint.as_path(), hello()).unwrap();
            let viewer_link = Link::open(server.endpoint.as_path(), hello(), |_, _| {}).unwrap();
            let call =
                |link: &Link, method, params| link.call(method, params, Self::PATIENCE).unwrap();
            call(
                &owner_link,
                "workspace.create",
                json!({"name":"shared","cwd":home}),
            );
            let workspace =
                call(&owner_link, "workspace.list", json!({}))["workspaces"][0]["workspace_id"]
                    .as_u64()
                    .unwrap();
            for link in [&owner_link, &viewer_link] {
                call(link, "workspace.attach", json!({"workspace_id":workspace}));
            }
            let deadline = std::time::Instant::now() + Self::PATIENCE;
            let surface = loop {
                let view = call(
                    &owner_link,
                    "workspace.view",
                    json!({"workspace_id":workspace}),
                );
                let surface = &view["tabs"][0]["panes"][0]["surface"];
                if surface["session"].is_string() {
                    break surface.clone();
                }
                assert!(std::time::Instant::now() < deadline, "{view}");
                std::thread::sleep(std::time::Duration::from_millis(25));
            };
            Self {
                _home: temporary,
                server: Some(server),
                owner_link,
                owner_events,
                viewer_link,
                workspace,
                surface: surface["surface_id"].as_u64().unwrap(),
                session: serde_json::from_value(surface["session"].clone()).unwrap(),
                owner: serde_json::Value::Null,
            }
        }

        pub(crate) fn viewer(
            &self,
        ) -> impl FnOnce(u64, &mut Context<TerminalView>) -> TerminalView + 'static {
            let (workspace, surface) = (self.workspace, self.surface);
            let (session, link) = (self.session.clone(), self.viewer_link.clone());
            move |_, cx| {
                TerminalView::attach_existing(
                    workspace,
                    None,
                    None,
                    session,
                    Some((surface, link)),
                    cx,
                )
            }
        }

        pub(crate) fn window_viewer(
            &self,
            surface: u64,
            session: paneflow_config::schema::SessionId,
        ) -> impl FnOnce(u64, &mut Context<TerminalView>) -> TerminalView + 'static {
            let workspace = self.workspace;
            let endpoint = self
                .server
                .as_ref()
                .expect("the shared server")
                .endpoint
                .clone();
            move |_, cx| {
                let link = crate::control_link::link(&endpoint).expect("the window's link");
                let mut view =
                    TerminalView::attach_remote(workspace, surface, session, link, None, cx);
                view.terminal.remote = false;
                view
            }
        }

        pub(crate) fn surface(&self) -> (u64, paneflow_config::schema::SessionId) {
            (self.surface, self.session.clone())
        }

        pub(crate) fn act(&self, action: &str) {
            self.owner_link
                .call(
                    "client.action",
                    serde_json::json!({"action":action,"workspace_id":self.workspace,"surface_id":self.surface}),
                    Self::PATIENCE,
                )
                .unwrap();
        }

        fn wait_bound(&self, chord: &str) {
            let deadline = std::time::Instant::now() + Self::PATIENCE;
            loop {
                let keymap = self
                    .owner_link
                    .call("client.keymap", serde_json::json!({}), Self::PATIENCE)
                    .unwrap();
                if keymap["bindings"]
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(|row| row["key"] == chord))
                {
                    return;
                }
                assert!(std::time::Instant::now() < deadline, "{chord}: {keymap}");
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }

        fn pane_ratios(&self) -> Vec<f64> {
            let view = self
                .owner_link
                .call(
                    "workspace.view",
                    serde_json::json!({"workspace_id":self.workspace}),
                    Self::PATIENCE,
                )
                .unwrap();
            view["tabs"][0]["root"]["children"]
                .as_array()
                .unwrap_or_else(|| panic!("the tab is split: {view}"))
                .iter()
                .map(|child| child["ratio"].as_f64().expect("a ratio"))
                .collect()
        }

        pub(crate) fn open_tab(&self) -> (u64, paneflow_config::schema::SessionId) {
            use serde_json::json;
            self.act("new_tab");
            let deadline = std::time::Instant::now() + Self::PATIENCE;
            loop {
                let view = self
                    .owner_link
                    .call(
                        "workspace.view",
                        json!({"workspace_id":self.workspace}),
                        Self::PATIENCE,
                    )
                    .unwrap();
                let surface = &view["tabs"][1]["panes"][0]["surface"];
                if surface["session"].is_string() {
                    return (
                        surface["surface_id"].as_u64().unwrap(),
                        serde_json::from_value(surface["session"].clone()).unwrap(),
                    );
                }
                assert!(std::time::Instant::now() < deadline, "{view}");
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }

        pub(crate) fn split_beside(&self) -> (u64, paneflow_config::schema::SessionId) {
            use serde_json::json;
            let split = json!({"surface_id": self.surface, "direction": "vertical"});
            let done = self
                .owner_link
                .call("surface.split", split, Self::PATIENCE)
                .unwrap();
            let deadline = std::time::Instant::now() + Self::PATIENCE;
            loop {
                let asked = json!({"workspace_id": self.workspace});
                let view = self
                    .owner_link
                    .call("workspace.view", asked, Self::PATIENCE)
                    .unwrap();
                let panes = view["tabs"][0]["panes"].as_array().unwrap();
                let surface = panes
                    .iter()
                    .map(|pane| &pane["surface"])
                    .find(|surface| surface["surface_id"] == done["surface_id"])
                    .unwrap();
                if surface["session"].is_string() {
                    return (
                        done["surface_id"].as_u64().unwrap(),
                        serde_json::from_value(surface["session"].clone()).unwrap(),
                    );
                }
                assert!(std::time::Instant::now() < deadline, "{view}");
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }

        fn counted_viewer(
            &self,
        ) -> (
            impl FnOnce(u64, &mut Context<TerminalView>) -> TerminalView + 'static,
            Arc<std::sync::atomic::AtomicUsize>,
            paneflow_wire::link::Link,
        ) {
            let (endpoint, takes) =
                counting_endpoint(self.server.as_ref().unwrap().endpoint.clone(), true);
            let link = paneflow_wire::link::Link::open(
                endpoint,
                paneflow_wire::link::LinkHello::new(
                    "app",
                    crate::terminal::host_link::CLIENT_NAME,
                    env!("CARGO_PKG_VERSION"),
                ),
                |_, _| {},
            )
            .unwrap();
            let (workspace, surface) = (self.workspace, self.surface);
            let (session, viewer) = (self.session.clone(), link.clone());
            let build = move |_, cx: &mut Context<TerminalView>| {
                TerminalView::attach_existing(
                    workspace,
                    None,
                    None,
                    session,
                    Some((surface, viewer)),
                    cx,
                )
            };
            (build, takes, link)
        }

        pub(crate) fn take(&mut self) {
            self.owner_link
                .call(
                    "surface.own",
                    serde_json::json!({"workspace_id":self.workspace,"surface_id":self.surface,"mode":"take"}),
                    Self::PATIENCE,
                )
                .unwrap();
            let owner = self.owner_link.client_id();
            self.wait_owner(&owner, "the other client takes the terminal");
        }

        pub(crate) fn take_still_on_its_way_to_the_viewer(&mut self) {
            self.take();
            crate::terminal::ghostty_session::keep_owner_change_on_its_way(
                &self.session,
                &self.owner_link.client_id(),
                Self::PATIENCE,
            );
        }

        fn take_heard_by(&mut self, viewer: &paneflow_wire::link::Link) {
            let changes = viewer.watch(
                "surface_owner_changed",
                "session",
                serde_json::json!(self.session.as_str()),
            );
            self.take();
            let owner = self.owner_link.client_id();
            let deadline = std::time::Instant::now() + Self::PATIENCE;
            while changes
                .take()
                .is_none_or(|change| change["owner"] != owner.as_str())
            {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the viewer hears who owns the terminal"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }

        pub(crate) fn take_at(&mut self, cols: u16, rows: u16) {
            self.owner_link
                .call(
                    "surface.own",
                    serde_json::json!({
                        "workspace_id": self.workspace,
                        "surface_id": self.surface,
                        "mode": "take",
                        "preferred_size": {"cols": cols, "rows": rows}
                    }),
                    Self::PATIENCE,
                )
                .unwrap();
            let owner = self.owner_link.client_id();
            self.wait_owner(&owner, "the other client takes the terminal");
        }

        pub(crate) fn current_owner(&self) -> serde_json::Value {
            self.owner_link
                .call(
                    "surface.own",
                    serde_json::json!({"workspace_id":self.workspace,"surface_id":self.surface,"mode":"request"}),
                    Self::PATIENCE,
                )
                .unwrap()["owner"]
                .clone()
        }

        fn note_changes(&mut self) {
            while let Ok(event) = self.owner_events.try_recv() {
                if let paneflow_wire::link::LinkEvent::Event {
                    event_type,
                    payload,
                } = event
                    && event_type == "surface_owner_changed"
                    && payload["session"] == serde_json::json!(self.session)
                {
                    self.owner = payload["owner"].clone();
                }
            }
        }

        pub(crate) fn wait_owner(&mut self, owner: &str, what: &str) {
            let deadline = std::time::Instant::now() + Self::PATIENCE;
            loop {
                self.note_changes();
                if self.owner == owner {
                    return;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "{what}: the owner is {}",
                    self.owner
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }

        pub(crate) fn viewer_owns_now(&mut self) -> bool {
            self.note_changes();
            self.owner == self.viewer_link.client_id().as_str()
        }

        pub(crate) fn viewer_owns(&mut self, what: &str) {
            let viewer = self.viewer_link.client_id();
            self.wait_owner(&viewer, what);
        }

        pub(crate) fn wait_attached(view: &Entity<TerminalView>, cx: &mut gpui::VisualTestContext) {
            let deadline = std::time::Instant::now() + Self::PATIENCE;
            loop {
                cx.run_until_parked_with_frame();
                let state = view.read_with(cx, |v, _| v.terminal.host_link.clone());
                if state == HostLinkState::Attached {
                    return;
                }
                assert!(std::time::Instant::now() < deadline, "{state:?}");
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }

        pub(crate) fn stop(mut self) {
            self.owner_link.close();
            self.viewer_link.close();
            if let Some(server) = self.server.take() {
                server.stop();
            }
        }
    }

    #[gpui::test]
    fn a_click_in_a_plain_shell_takes_the_terminal_and_a_bare_focus_does_not(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let mut shared = SharedTerminal::start();
        let (terminal, _host, mut cx) = hosted_terminal_built_by(cx, shared.viewer());
        let cx = &mut cx;
        SharedTerminal::wait_attached(&terminal, cx);
        redraw(cx);
        shared.take();

        focus_terminal(&terminal, cx);
        redraw(cx);
        echo_through(&terminal, cx, "PF_FOCUSED");
        assert_eq!(
            shared.current_owner(),
            shared.owner_link.client_id(),
            "focus that no user act caused does not take the terminal"
        );

        cx.simulate_mouse_down(
            gpui::point(gpui::px(40.0), gpui::px(40.0)),
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        cx.simulate_mouse_up(
            gpui::point(gpui::px(40.0), gpui::px(40.0)),
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        shared.viewer_owns("a click that starts a selection takes the terminal");

        drop(terminal);
        cx.run_until_parked_with_frame();
        shared.stop();
    }

    #[gpui::test]
    fn opening_a_focused_view_of_a_terminal_another_client_owns_takes_nothing(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let mut shared = SharedTerminal::start();
        shared.take_at(77, 19);
        let (terminal, _host, mut cx) = hosted_terminal_opened_by(cx, shared.viewer(), true);
        let cx = &mut cx;
        SharedTerminal::wait_attached(&terminal, cx);
        redraw(cx);
        assert!(
            terminal.read_with(cx, |view, _| view.was_focused),
            "the view opens focused in an active window"
        );
        let shown = |cx: &mut gpui::VisualTestContext| {
            terminal.read_with(cx, |view, _| {
                let session = view.terminal.ghostty_session();
                let size = session.requested_window_size();
                let rows = i32::try_from(size.rows).unwrap_or(i32::MAX);
                let content = session.render_content(size, 0, rows, false).0;
                (content.cols, content.rows)
            })
        };
        echo_through(&terminal, cx, "PF_OPENED");
        assert_eq!(
            shared.current_owner(),
            shared.owner_link.client_id(),
            "opening a focused view does not take the terminal"
        );
        assert_eq!(
            shown(cx),
            (77, 19),
            "opening a focused view leaves the owner's grid"
        );

        drop(terminal);
        cx.run_until_parked_with_frame();
        shared.stop();
    }

    #[gpui::test]
    fn a_take_the_server_refuses_is_not_sent_again_on_every_act(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let mut shared = SharedTerminal::start();
        let (viewer, takes, link) = shared.counted_viewer();
        let (terminal, _host, mut cx) = hosted_terminal_built_by(cx, viewer);
        let cx = &mut cx;
        SharedTerminal::wait_attached(&terminal, cx);
        redraw(cx);
        shared.take_heard_by(&link);
        for _ in 0..3 {
            for event in [true, false] {
                let at = gpui::point(gpui::px(40.0), gpui::px(40.0));
                if event {
                    cx.simulate_mouse_down(at, gpui::MouseButton::Left, gpui::Modifiers::default());
                } else {
                    cx.simulate_mouse_up(at, gpui::MouseButton::Left, gpui::Modifiers::default());
                }
            }
        }
        echo_through(&terminal, cx, "PF_AFTER_THE_CLICKS");
        assert_eq!(
            takes.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "a take the server refused is not sent again on every click"
        );
        assert_eq!(
            shared.current_owner(),
            shared.owner_link.client_id(),
            "the server refused the view's take"
        );

        drop(
            crate::terminal::host_link::HostRoute::Remote(link.clone())
                .open_stream(&shared.session)
                .expect("the client attaches the workspace again"),
        );
        let at = gpui::point(gpui::px(40.0), gpui::px(40.0));
        cx.simulate_mouse_down(at, gpui::MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_up(at, gpui::MouseButton::Left, gpui::Modifiers::default());
        echo_through(&terminal, cx, "PF_AFTER_THE_ATTACH");
        assert_eq!(
            takes.load(std::sync::atomic::Ordering::Relaxed),
            2,
            "a workspace attach lets the next act try the take again"
        );

        drop(terminal);
        cx.run_until_parked_with_frame();
        link.close();
        shared.stop();
    }

    pub(crate) fn counting_endpoint(
        path: std::path::PathBuf,
        refused: bool,
    ) -> (paneflow_wire::Endpoint, Arc<std::sync::atomic::AtomicUsize>) {
        use paneflow_wire::transport::{RecvHalf, RemoteStream, SendHalf};
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Tunnel {
            peer: paneflow_wire::Peer,
            reader: Mutex<RecvHalf>,
            writer: Mutex<SendHalf>,
            takes: Arc<AtomicUsize>,
            refused: bool,
        }

        impl RemoteStream for Tunnel {
            fn recv(
                &self,
                buffer: &mut [u8],
                timeout: std::time::Duration,
            ) -> std::io::Result<usize> {
                self.reader
                    .lock()
                    .unwrap()
                    .recv(buffer, std::time::Instant::now() + timeout)
            }

            fn send_all(
                &self,
                payload: &[u8],
                timeout: std::time::Duration,
            ) -> std::io::Result<()> {
                let (at, data) = crate::test_server::frame_content(payload);
                let Some(found) = data.windows(11).position(|window| window == b"surface.own")
                else {
                    return self.writer.lock().unwrap().send_all(payload, timeout);
                };
                self.takes.fetch_add(1, Ordering::Relaxed);
                if !self.refused {
                    return self.writer.lock().unwrap().send_all(payload, timeout);
                }
                let mut renamed = payload.to_vec();
                renamed[at + found + 10] ^= b'n' ^ b'x';
                self.writer.lock().unwrap().send_all(&renamed, timeout)
            }

            fn break_off(&self) {
                self.peer.break_off();
            }
        }

        let takes = Arc::new(AtomicUsize::new(0));
        let count = takes.clone();
        let endpoint = paneflow_wire::Endpoint::remote("lab", move |timeout| {
            let duplex = paneflow_wire::Duplex::connect(&path, timeout)?;
            let peer = duplex.peer();
            let (reader, writer) = duplex.split();
            Ok(Tunnel {
                peer,
                reader: Mutex::new(reader),
                writer: Mutex::new(writer),
                takes: count.clone(),
                refused,
            })
        })
        .unwrap();
        (endpoint, takes)
    }

    pub(crate) fn shown_grid(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
    ) -> (usize, usize) {
        terminal.read_with(cx, |view, _| {
            let session = view.terminal.ghostty_session();
            let size = session.requested_window_size();
            let rows = i32::try_from(size.rows).unwrap_or(i32::MAX);
            let content = session.render_content(size, 0, rows, false).0;
            (content.cols, content.rows)
        })
    }

    pub(crate) fn requested_grid(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
    ) -> (usize, usize) {
        terminal.read_with(cx, |view, _| {
            let size = view.terminal.ghostty_session().requested_window_size();
            (size.cols, size.rows)
        })
    }

    fn notices_of(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
    ) -> Arc<Mutex<Vec<String>>> {
        let notices = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&notices);
        cx.update(|_, cx| {
            cx.subscribe(terminal, move |_, event: &TerminalEvent, _| {
                if let TerminalEvent::Notice(notice) = event {
                    seen.lock().unwrap().push(notice.clone());
                }
            })
            .detach();
        });
        notices
    }

    fn pane_text(terminal: &Entity<TerminalView>, cx: &mut gpui::VisualTestContext) -> String {
        terminal.read_with(cx, |view, _| {
            let text = view.terminal.session_backend().select_all_text();
            text.unwrap_or_else(|| "no text at all".to_owned())
        })
    }

    pub(crate) fn echo_through(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
        marker: &str,
    ) {
        let notices = notices_of(terminal, cx);
        let line = format!("echo {marker}\r").into_bytes();
        terminal.update(cx, |view, _| {
            assert!(matches!(
                view.terminal.write_to_pty(line),
                crate::terminal::pty_session::BackendInputResult::Accepted
            ));
        });
        let deadline = std::time::Instant::now() + SharedTerminal::PATIENCE;
        loop {
            let text = pane_text(terminal, cx);
            if text.contains(marker) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{marker} never echoed\ninput notices: {:?}\nlink: {:?}\npane:\n{text}",
                notices.lock().unwrap(),
                terminal.read_with(cx, |view, _| view.terminal.host_link.clone()),
            );
            cx.run_until_parked_with_frame();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    pub(crate) fn shows(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
        marker: &str,
    ) {
        let deadline = std::time::Instant::now() + SharedTerminal::PATIENCE;
        while !terminal.read_with(cx, |view, _| {
            view.terminal
                .session_backend()
                .select_all_text()
                .is_some_and(|text| text.contains(marker))
        }) {
            assert!(
                std::time::Instant::now() < deadline,
                "{marker} never showed"
            );
            cx.run_until_parked_with_frame();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    pub(crate) fn selected_text(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
    ) -> Option<String> {
        terminal.read_with(cx, |view, _| view.selected_text_for_test())
    }

    fn drag_over(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
        row: i32,
        columns: std::ops::Range<usize>,
    ) {
        terminal.update(cx, |view, _| {
            let backend = view.terminal.session_backend();
            let geometry =
                backend.selection_geometry(view.cell_width.as_f32(), view.line_height.as_f32());
            let line = row - geometry.display_offset as i32;
            let seen = backend.published_rows().cell_at(line, columns.start);
            let last = columns.end - 1;
            let seen_last = backend.published_rows().cell_at(line, last);
            let y = (row as f32 + 0.5) * geometry.line_height;
            let start = (columns.start as f32 + 0.1) * geometry.cell_width;
            let end = (columns.end as f32 - 0.1) * geometry.cell_width;
            backend.press_selection(
                crate::terminal::types::SelectionKind::Simple,
                geometry.pointer_at((start, y)),
                seen,
            );
            backend.drag_selection(
                geometry.pointer_at((end, y)),
                geometry,
                false,
                seen_last.clone(),
            );
            backend.release_selection(Some(Point::new(line, last)), seen_last);
        });
    }

    fn terminal_printing(
        cx: &mut gpui::TestAppContext,
        text: &str,
    ) -> (
        Entity<TerminalView>,
        Entity<TerminalHost>,
        gpui::VisualTestContext,
    ) {
        let (terminal, host, mut cx) = hosted_terminal(cx);
        focus_terminal(&terminal, &mut cx);
        terminal.update(&mut cx, |view, _| {
            view.terminal.write_output(text.as_bytes())
        });
        (terminal, host, cx)
    }

    pub(crate) fn select_word(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
        word: &str,
    ) {
        let find = |cx: &mut gpui::VisualTestContext| {
            terminal.read_with(cx, |view, _| {
                let backend = view.terminal.session_backend();
                let metrics = backend.grid_metrics();
                (0..metrics.screen_lines as i32).find_map(|row| {
                    let line = row - metrics.display_offset as i32;
                    let shown = backend.line_text_at(Point::new(line, 0))?;
                    let at = shown.text.find(word)?;
                    Some((row, shown.char_to_column[shown.text[..at].chars().count()]))
                })
            })
        };
        let deadline = std::time::Instant::now() + SharedTerminal::PATIENCE;
        let (row, first) = loop {
            if let Some(found) = find(cx) {
                break found;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{word} never reached the screen"
            );
            cx.run_until_parked_with_frame();
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        drag_over(terminal, cx, row, first..first + word.chars().count());
        let deadline = std::time::Instant::now() + SharedTerminal::PATIENCE;
        while selected_text(terminal, cx).as_deref() != Some(word) {
            assert!(
                std::time::Instant::now() < deadline,
                "{word} never got selected: {:?}",
                selected_text(terminal, cx)
            );
            cx.run_until_parked_with_frame();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    pub(crate) fn enter_the_alternate_screen(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
    ) {
        #[cfg(windows)]
        let line = b"prompt $E[?1049h$G\r".to_vec();
        #[cfg(unix)]
        let line = b"set +o emacs +o vi; printf '\\033[?1049h'\r".to_vec();
        terminal.update(cx, |view, _| {
            assert!(matches!(
                view.terminal.write_to_pty(line),
                crate::terminal::pty_session::BackendInputResult::Accepted
            ));
        });
        let deadline = std::time::Instant::now() + SharedTerminal::PATIENCE;
        while !terminal.read_with(cx, |view, _| {
            view.terminal
                .session_backend()
                .modes()
                .contains(Modes::ALT_SCREEN)
        }) {
            assert!(
                std::time::Instant::now() < deadline,
                "the shell never entered the alternate screen"
            );
            cx.run_until_parked_with_frame();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        #[cfg(windows)]
        terminal.update(cx, |view, _| {
            assert!(matches!(
                view.terminal.write_to_pty(b"prompt $G\r".to_vec()),
                crate::terminal::pty_session::BackendInputResult::Accepted
            ));
        });
    }

    #[gpui::test]
    fn a_pane_resize_in_the_focused_window_never_takes_the_terminal(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let mut shared = SharedTerminal::start();
        let (terminal, _host, mut cx) = hosted_terminal_opened_by(cx, shared.viewer(), true);
        let cx = &mut cx;
        SharedTerminal::wait_attached(&terminal, cx);
        redraw(cx);
        shared.take_at(77, 19);

        assert!(cx.update(|window, _| window.is_window_active()));
        for width in [HOST_WINDOW_W - 160.0, HOST_WINDOW_W - 80.0, HOST_WINDOW_W] {
            cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(HOST_WINDOW_H)));
            redraw(cx);
        }
        echo_through(&terminal, cx, "PF_AFTER_THE_RESIZE");
        assert_eq!(
            shared.current_owner(),
            shared.owner_link.client_id(),
            "a pane resized in the focused window does not take the terminal"
        );
        assert_eq!(
            shown_grid(&terminal, cx),
            (77, 19),
            "the pane keeps showing the owner's grid"
        );

        drop(terminal);
        cx.run_until_parked_with_frame();
        shared.stop();
    }

    fn watch_notifications(
        view: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
    ) -> NotifyProbe {
        let hits = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let sink = hits.clone();
        let subscription = cx.update(|_window, cx| {
            cx.observe(view, move |_view, _cx| {
                sink.set(sink.get() + 1);
            })
        });
        NotifyProbe {
            hits,
            _subscription: subscription,
        }
    }

    #[gpui::test]
    fn the_ime_follows_the_terminal_caret_when_the_terminal_takes_the_focus(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        let redraw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx);
            });
        };
        let reported = |cx: &mut gpui::VisualTestContext| {
            terminal.read_with(cx, |view, _| view.ime_caret.reported())
        };
        redraw(cx);
        assert_eq!(reported(cx), None, "an unfocused terminal reports no caret");

        focus_terminal(&terminal, cx);
        redraw(cx);
        let focused_caret = reported(cx);
        assert!(
            focused_caret.is_some(),
            "a focused terminal reports its caret to the input method"
        );

        cx.update(|window, cx| window.blur(cx));
        redraw(cx);
        assert_eq!(reported(cx), None, "losing the focus forgets the caret");

        focus_terminal(&terminal, cx);
        redraw(cx);
        assert_eq!(
            reported(cx),
            focused_caret,
            "taking the focus back reports the caret again"
        );
    }

    fn focus_terminal(view: &Entity<TerminalView>, cx: &mut gpui::VisualTestContext) {
        let handle = view.read_with(cx, |view, _| view.focus_handle.clone());
        cx.update(|window, cx| handle.focus(window, cx));
        cx.run_until_parked_with_frame();
    }

    fn link_modifiers() -> gpui::Modifiers {
        #[cfg(target_os = "macos")]
        {
            gpui::Modifiers {
                platform: true,
                ..Default::default()
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            gpui::Modifiers {
                control: true,
                ..Default::default()
            }
        }
    }

    #[gpui::test]
    fn a_terminal_frame_paints_backgrounds_then_glyphs_in_two_layers_and_overlays_above_them(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::terminal::element::{PaintStep, take_paint_steps};

        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        focus_terminal(&terminal, cx);
        take_paint_steps();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx);
        });
        assert_eq!(
            take_paint_steps(),
            vec![
                PaintStep::BackgroundLayer,
                PaintStep::Backgrounds,
                PaintStep::LayerEnd,
                PaintStep::KittyBelowText,
                PaintStep::TextLayer,
                PaintStep::Glyphs,
                PaintStep::LayerEnd,
                PaintStep::Decorations,
                PaintStep::KittyAboveText,
                PaintStep::Cursor,
            ]
        );
    }

    #[gpui::test]
    fn a_program_moving_the_cursor_across_the_grid_glides_from_its_last_painted_cell(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::terminal::element::take_painted_cursor;

        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        terminal.update(cx, |view, _| {
            view.terminal.write_to_pty(b"x".to_vec());
        });
        focus_terminal(&terminal, cx);
        publish_a_change(&terminal, cx, b"\x1b[2;2Hone\x1b[2;2H");
        redraw(cx);
        terminal.update(cx, |view, _| view.smooth_cursor_movement = true);
        take_painted_cursor();
        redraw(cx);
        let start = take_painted_cursor().expect("the focused terminal paints its cursor");

        publish_a_change(&terminal, cx, b"\x1b[3;20Htwo\x1b[3;20H");
        redraw(cx);
        let moving = take_painted_cursor().expect("the program moved the painted cursor");

        terminal.update(cx, |view, _| view.smooth_cursor_movement = false);
        redraw(cx);
        let settled = take_painted_cursor().expect("the cursor paints at its target");
        assert!(settled.x > start.x && settled.y > start.y);
        assert!(
            moving.x >= start.x && moving.x < settled.x,
            "the first animated paint is between the previous and destination cells",
        );
    }

    #[gpui::test]
    fn terminal_cursor_paints_the_rounded_setting_after_a_config_reload(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::terminal::element::take_painted_cursor_body;
        use paneflow_config::schema::PaneFlowConfig;

        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        terminal.update(cx, |view, _| view.terminal.write_to_pty(b"x".to_vec()));
        focus_terminal(&terminal, cx);
        let pane = cx.new(|cx| crate::pane_group::PaneGroup::new(terminal.clone(), 1, cx));
        let paint = |cx: &mut gpui::VisualTestContext| {
            take_painted_cursor_body();
            redraw(cx);
            take_painted_cursor_body().expect("the focused terminal paints its cursor")
        };
        publish_a_change(&terminal, cx, b"\x1b[2 q\x1b[2;2Ha");
        assert_eq!(paint(cx).1, gpui::px(0.0));

        let mut config: PaneFlowConfig =
            serde_json::from_str(r#"{"terminal":{"cursor_rounded":true}}"#).unwrap();
        pane.update(cx, |pane, cx| pane.apply_config(&config, cx));
        let (block, radius) = paint(cx);
        assert!((radius - block.size.width * 0.2).as_f32().abs() < 0.001);

        publish_a_change(&terminal, cx, b"\x1b[4 qb");
        let (underline, radius) = paint(cx);
        assert_eq!(radius, underline.size.height / 2.0);

        publish_a_change(&terminal, cx, b"\x1b[6 qc");
        let (beam, radius) = paint(cx);
        assert_eq!(radius, beam.size.width / 2.0);

        config.terminal.as_mut().unwrap().cursor_rounded = Some(false);
        pane.update(cx, |pane, cx| pane.apply_config(&config, cx));
        assert_eq!(paint(cx).1, gpui::px(0.0));
    }

    #[gpui::test]
    fn a_reloaded_cursor_shader_paints_on_jumps_and_stops_with_reduce_motion(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::terminal::element::{PaintStep, take_paint_steps};
        use paneflow_config::schema::PaneFlowConfig;

        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        terminal.update(cx, |view, _| view.terminal.write_to_pty(b"x".to_vec()));
        focus_terminal(&terminal, cx);
        let pane = cx.new(|cx| crate::pane_group::PaneGroup::new(terminal.clone(), 1, cx));
        let mut config = PaneFlowConfig {
            terminal: Some(TerminalConfig {
                smooth_cursor_movement: Some(true),
                cursor_shader: Some(CursorShader::Comet),
                ..Default::default()
            }),
            ..Default::default()
        };
        pane.update(cx, |pane, cx| pane.apply_config(&config, cx));
        let paint = |cx: &mut gpui::VisualTestContext| {
            take_paint_steps();
            redraw(cx);
            take_paint_steps()
        };

        publish_a_change(&terminal, cx, b"\x1b[2 q\x1b[2;2Ha\x1b[2;2H");
        assert!(!paint(cx).contains(&PaintStep::CursorEffect));
        publish_a_change(&terminal, cx, b"\x1b[2;3Hb\x1b[2;3H");
        assert!(!paint(cx).contains(&PaintStep::CursorEffect));
        publish_a_change(&terminal, cx, b"\x1b[3;20Hc\x1b[3;20H");
        assert!(paint(cx).ends_with(&[PaintStep::Cursor, PaintStep::CursorEffect]));

        cx.update(|_, cx| crate::ui_primitives::set_reduce_motion(true, cx));
        let reduced = paint(cx);
        assert!(!reduced.contains(&PaintStep::CursorEffect));
        assert!(reduced.contains(&PaintStep::Cursor));
        cx.update(|_, cx| crate::ui_primitives::set_reduce_motion(false, cx));

        config.terminal.as_mut().unwrap().cursor_shader = Some(CursorShader::BlazeNoTrail);
        pane.update(cx, |pane, cx| pane.apply_config(&config, cx));
        assert!(!paint(cx).contains(&PaintStep::CursorEffect));
        publish_a_change(&terminal, cx, b"\x1b[3;21Hd\x1b[3;21H");
        assert!(paint(cx).ends_with(&[PaintStep::Cursor, PaintStep::CursorEffect]));

        terminal.update(cx, |view, _| {
            view.apply_terminal_focus(false);
            view.apply_terminal_focus(true);
        });
        publish_a_change(&terminal, cx, b"\x1b[3;22He\x1b[3;22H");
        assert!(!paint(cx).contains(&PaintStep::CursorEffect));
        publish_a_change(&terminal, cx, b"\x1b[3;23Hf\x1b[3;23H");
        assert!(paint(cx).ends_with(&[PaintStep::Cursor, PaintStep::CursorEffect]));

        config.terminal.as_mut().unwrap().cursor_shader = Some(CursorShader::Off);
        pane.update(cx, |pane, cx| pane.apply_config(&config, cx));
        assert!(!paint(cx).contains(&PaintStep::CursorEffect));
    }

    #[gpui::test]
    fn moving_terminal_between_windows_rebinds_focus_and_clears_pointer_state(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, first_window) = {
            let (terminal, host, mut first) = hosted_terminal(cx);
            let first = &mut first;
            focus_terminal(&terminal, first);
            let first_window = terminal.read_with(first, |view, _| {
                assert!(view.was_focused);
                view.focus_subscriptions.as_ref().unwrap().0
            });
            terminal.update(first, |view, _| {
                view.selecting = true;
                view.ime_marked_text = "pending composition".into();
                view.scroll_motion.input(
                    0,
                    3.0,
                    paneflow_scroll::InputKind::Notch,
                    paneflow_scroll::Phase::Moved,
                    super::super::scroll_motion::Published {
                        history: 100,
                        display_offset: 0,
                    },
                );
                view.terminal
                    .restore_scrollback("preserved session content");
            });
            host.update(first, |host, cx| {
                host.terminal = None;
                cx.notify();
            });
            first.run_until_parked_with_frame();
            (terminal, first_window)
        };
        let moved = terminal.clone();
        let (_host, mut second) = cx.add_window_view(move |_window, _cx| TerminalHost {
            terminal: Some(moved),
            cached: false,
        });
        let second = &mut second;
        second.simulate_resize(gpui::size(gpui::px(HOST_WINDOW_W), gpui::px(HOST_WINDOW_H)));
        second.run_until_parked_with_frame();
        terminal.read_with(second, |view, _| {
            assert_ne!(view.focus_subscriptions.as_ref().unwrap().0, first_window);
            assert!(!view.selecting);
            assert!(view.ime_marked_text.is_empty());
            assert!(!view.scroll_motion.is_active());
        });
        second.update(|window, _cx| window.activate_window());
        focus_terminal(&terminal, second);
        terminal.read_with(second, |view, _| assert!(view.was_focused));
        second.update(|window, cx| window.blur(cx));
        second.run_until_parked_with_frame();
        terminal.read_with(second, |view, _| assert!(!view.was_focused));
    }

    #[gpui::test]
    fn scrollbar_hover_requests_a_frame_while_the_hide_timer_is_pending(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        terminal.update(cx, |view, cx| {
            view.terminal.restore_scrollback(&"history\n".repeat(200));
            view.scrollbar_reveal.touch(std::time::Instant::now());
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx);
            window.run_next_frame_callbacks(cx);
        });
        let position = terminal.read_with(cx, |view, _| {
            assert!(view.scrollbar_hide_scheduled);
            let metrics = view
                .scrollbar_metrics
                .lock()
                .unwrap()
                .expect("scrollback has a scrollbar");
            gpui::point(
                metrics.strip_left + gpui::px(5.0),
                metrics.track_top + gpui::px(5.0),
            )
        });
        cx.update(|window, cx| {
            window.dispatch_mouse_move(position, cx);
            window.draw(cx);
            assert!(
                window.run_next_frame_callbacks(cx) > 0,
                "hover must request a frame without waiting for the hide timer"
            );
        });
        terminal.read_with(cx, |view, _| {
            assert!(view.scrollbar_reveal.is_pinned());
            assert!(view.hovered_cell.is_none());
        });
    }

    #[gpui::test]
    fn font_only_pane_config_notifies_a_cached_terminal_view(cx: &mut gpui::TestAppContext) {
        let (terminal, host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        host.update(cx, |host, cx| {
            host.cached = true;
            cx.notify();
        });
        let pane = cx.new(|cx| crate::pane_group::PaneGroup::new(terminal.clone(), 1, cx));
        let config = paneflow_config::schema::PaneFlowConfig::default();
        pane.update(cx, |pane, cx| pane.apply_config(&config, cx));
        cx.run_until_parked_with_frame();
        cx.update(|window, cx| window.draw(cx));
        let probe = watch_notifications(&terminal, cx);
        pane.update(cx, |_, cx| cx.notify());
        assert_eq!(probe.hits(), 0);

        let mut changed = config.clone();
        changed.font_size = Some(config.font_size.unwrap_or(13.0) + 2.0);
        pane.update(cx, |pane, cx| pane.apply_config(&changed, cx));

        assert!(
            probe.hits() > 0,
            "font-only config changes must invalidate the cached terminal entity"
        );
    }

    #[gpui::test]
    fn a_config_reload_pushes_option_as_meta_to_the_terminal(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        let pane = cx.new(|cx| crate::pane_group::PaneGroup::new(terminal.clone(), 1, cx));
        for option_as_meta in [true, false, true] {
            let config = paneflow_config::schema::PaneFlowConfig {
                option_as_meta: Some(option_as_meta),
                ..Default::default()
            };
            pane.update(cx, |pane, cx| pane.apply_config(&config, cx));
            terminal.read_with(cx, |view, _| {
                assert_eq!(view.option_as_meta, option_as_meta);
            });
        }
    }

    #[gpui::test]
    fn ime_preedit_stays_local_until_a_single_text_commit(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        terminal.update(cx, |view, cx| {
            view.set_marked_text("に".into(), cx);
            assert!(view.marked_text_range().is_some());
            assert!(view.terminal.queued_key_input_for_test().is_empty());
            view.commit_text("日本語");
            assert!(view.marked_text_range().is_none());
            let keys = view.terminal.queued_key_input_for_test();
            assert_eq!(keys.len(), 1);
            assert_eq!(keys[0].text, "日本語");
            assert_eq!(keys[0].key, paneflow_terminal_ghostty::Key::Unidentified);
            assert!(!keys[0].composing);
        });
    }

    fn option_key(key: &str, shift: bool, composed: &str) -> gpui::Keystroke {
        gpui::Keystroke {
            modifiers: gpui::Modifiers {
                alt: true,
                shift,
                ..Default::default()
            },
            key: key.into(),
            key_char: Some(composed.into()),
        }
    }

    fn type_with_option(
        option_as_meta: bool,
        keystroke: gpui::Keystroke,
        cx: &mut gpui::TestAppContext,
    ) -> Vec<paneflow_terminal_ghostty::KeyInput> {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        focus_terminal(&terminal, cx);
        terminal.update(cx, |view, _| view.set_option_as_meta(option_as_meta));
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx);
        });
        cx.update(|window, cx| window.dispatch_keystroke(keystroke, cx));
        cx.run_until_parked_with_frame();
        terminal.read_with(cx, |view, _| view.terminal.queued_key_input_for_test())
    }

    fn encoded_presses(
        keys: &[paneflow_terminal_ghostty::KeyInput],
        option_as_meta: bool,
    ) -> Vec<Vec<u8>> {
        keys.iter()
            .filter(|key| key.action == paneflow_terminal_ghostty::KeyAction::Press)
            .map(|key| {
                crate::terminal::ghostty_session::encode_key_for_test(key, option_as_meta)
                    .expect("the key encodes")
            })
            .collect()
    }

    #[gpui::test]
    fn option_as_meta_sends_option_b_as_meta_without_the_composed_character(
        cx: &mut gpui::TestAppContext,
    ) {
        let keys = type_with_option(true, option_key("b", false, "\u{222b}"), cx);
        assert!(
            keys.iter().any(
                |key| key.action == paneflow_terminal_ghostty::KeyAction::Press
                    && key.key == paneflow_terminal_ghostty::Key::Character('b')
                    && key.modifiers == paneflow_terminal_ghostty::Modifiers::ALT
                    && key.text.is_empty()
            ),
            "Option+B must reach the encoder as Meta-b: {keys:?}"
        );
        assert!(
            keys.iter().all(|key| !key.text.contains('\u{222b}')),
            "the composed character must not follow the Meta key: {keys:?}"
        );
        assert_eq!(encoded_presses(&keys, true), vec![b"\x1bb".to_vec()]);
    }

    #[gpui::test]
    fn a_command_shortcut_typed_in_a_terminal_reaches_the_server(cx: &mut gpui::TestAppContext) {
        use paneflow_host::client_key::Chord;

        for shortcut in ["cmd-]", "cmd-1", "cmd-t", "cmd-shift-z", "cmd-alt-t"] {
            let keystroke = gpui::Keystroke::parse(shortcut).expect("a shortcut");
            let keys = type_with_option(false, keystroke, cx);
            let chords: Vec<_> = keys.iter().filter_map(Chord::from_input).collect();
            assert_eq!(
                chords,
                vec![Chord::parse(shortcut).expect("a chord")],
                "{shortcut} typed in a terminal reaches the server: {keys:?}"
            );
        }
    }

    #[gpui::test]
    fn a_command_shortcut_the_server_does_not_bind_types_nothing_in_a_shell(
        cx: &mut gpui::TestAppContext,
    ) {
        for shortcut in ["cmd-]", "cmd-1", "cmd-t", "cmd-shift-z"] {
            let keystroke = gpui::Keystroke::parse(shortcut).expect("a shortcut");
            let keys = type_with_option(false, keystroke, cx);
            assert_eq!(
                encoded_presses(&keys, false),
                vec![b"".to_vec()],
                "{shortcut}"
            );
        }
    }

    fn delivered(modifiers: &str, key: &str, key_char: Option<&str>) -> gpui::Keystroke {
        gpui::Keystroke {
            modifiers: gpui::Modifiers {
                control: modifiers.contains("ctrl"),
                alt: modifiers.contains("alt"),
                shift: modifiers.contains("shift"),
                platform: modifiers.contains("cmd"),
                ..Default::default()
            },
            key: key.into(),
            key_char: key_char.map(Into::into),
        }
    }

    #[gpui::test]
    fn a_shifted_symbol_typed_in_a_terminal_reaches_the_server_once_as_its_chord(
        cx: &mut gpui::TestAppContext,
    ) {
        use paneflow_host::client_key::Chord;

        for (typed, keystroke, chord, bytes) in [
            (
                "Ctrl+Shift+= on Windows and macOS",
                delivered("ctrl", "+", None),
                "ctrl-shift-=",
                "",
            ),
            (
                "Ctrl+Shift+= on Linux, or Ctrl and the unshifted + of a German keyboard",
                delivered("ctrl", "+", Some("+")),
                "ctrl-shift-=",
                "",
            ),
            (
                "Cmd+Shift+= on macOS",
                delivered("cmd", "+", None),
                "cmd-shift-=",
                "",
            ),
            (
                "Ctrl+Shift+-, or Ctrl and the unshifted _ of a French keyboard",
                delivered("ctrl", "_", None),
                "ctrl-shift--",
                "\x1f",
            ),
            (
                "Ctrl+Shift+8, or Ctrl+Shift and the + key of a German keyboard",
                delivered("ctrl", "*", Some("*")),
                "ctrl-shift-8",
                "",
            ),
            (
                "Ctrl+Shift+2",
                delivered("ctrl", "@", None),
                "ctrl-shift-2",
                "",
            ),
            (
                "Ctrl+Shift+6",
                delivered("ctrl", "^", None),
                "ctrl-shift-6",
                "\x1e",
            ),
            (
                "Ctrl+Shift+`",
                delivered("ctrl", "~", None),
                "ctrl-shift-`",
                "\x1e",
            ),
            (
                "Ctrl+Shift+/",
                delivered("ctrl", "?", Some("?")),
                "ctrl-shift-/",
                "\x7f",
            ),
            (
                "Ctrl+Alt+Shift+-",
                delivered("ctrl-alt", "_", None),
                "ctrl-alt-shift--",
                "\x1b\x1f",
            ),
            (
                "Alt+Shift+.",
                delivered("alt", ">", Some(">")),
                "alt-shift-.",
                "\x1b>",
            ),
        ] {
            let keys = type_with_option(true, keystroke, cx);
            let chords: Vec<_> = keys.iter().map(Chord::from_input).collect();
            assert_eq!(chords, vec![Chord::parse(chord)], "{typed}: {keys:?}");
            assert_eq!(
                encoded_presses(&keys, true),
                vec![bytes.as_bytes().to_vec()],
                "{typed}, bound to nothing, in a shell"
            );
        }
    }

    #[gpui::test]
    fn an_unbound_alt_shortcut_on_an_azerty_digit_key_types_nothing_in_a_shell(
        cx: &mut gpui::TestAppContext,
    ) {
        use paneflow_host::client_key::Chord;

        for (typed, keystroke, chord) in [
            (
                "Ctrl+Alt+& on Windows",
                delivered("ctrl-alt", "&", None),
                "ctrl-alt-shift-7",
            ),
            (
                "Ctrl+Alt+& on Linux",
                delivered("ctrl-alt", "&", Some("&")),
                "ctrl-alt-shift-7",
            ),
            (
                "Ctrl+Alt+\" on Linux",
                delivered("ctrl-alt", "\"", Some("\"")),
                "ctrl-alt-shift-'",
            ),
            (
                "Cmd+Option+& on macOS",
                delivered("cmd-alt", "&", None),
                "cmd-alt-shift-7",
            ),
            (
                "Cmd+Option+_ on macOS",
                delivered("cmd-alt", "_", None),
                "cmd-alt-shift--",
            ),
        ] {
            for option_as_meta in [true, false] {
                let keys = type_with_option(option_as_meta, keystroke.clone(), cx);
                let chords: Vec<_> = keys.iter().map(Chord::from_input).collect();
                assert_eq!(chords, vec![Chord::parse(chord)], "{typed}: {keys:?}");
                assert_eq!(
                    encoded_presses(&keys, option_as_meta),
                    vec![Vec::<u8>::new()],
                    "{typed}, option_as_meta {option_as_meta}"
                );
            }
        }
    }

    #[gpui::test]
    fn alt_space_typed_in_a_shell_sends_escape_then_a_space(cx: &mut gpui::TestAppContext) {
        for (keystroke, bytes) in [
            (delivered("alt", "space", None), "\x1b "),
            (delivered("alt", "space", Some(" ")), "\x1b "),
            (delivered("ctrl", "space", None), "\0"),
            (delivered("cmd-alt", "space", None), ""),
        ] {
            let typed = format!("{keystroke:?}");
            let keys = type_with_option(true, keystroke, cx);
            assert_eq!(
                encoded_presses(&keys, true),
                vec![bytes.as_bytes().to_vec()],
                "{typed}"
            );
        }
    }

    #[gpui::test]
    fn a_symbol_typed_as_text_stays_text(cx: &mut gpui::TestAppContext) {
        use paneflow_host::client_key::Chord;

        let composed_with_option = if cfg!(target_os = "macos") {
            "|"
        } else {
            "\x1b|"
        };
        for (typed, keystroke, bytes) in [
            ("a plain +", delivered("", "+", Some("+")), "+"),
            ("AltGr on Linux", delivered("", "{", Some("{")), "{"),
            (
                "Option on macOS",
                delivered("alt", "|", Some("|")),
                composed_with_option,
            ),
        ] {
            let text = keystroke.key.clone();
            let keys = type_with_option(false, keystroke, cx);
            assert_eq!(keys.len(), 1, "{typed}: {keys:?}");
            assert_eq!(keys[0].text, text, "{typed}");
            assert_eq!(
                keys[0].key,
                paneflow_terminal_ghostty::Key::Unidentified,
                "{typed}"
            );
            assert_eq!(
                encoded_presses(&keys, false),
                vec![bytes.as_bytes().to_vec()],
                "{typed}"
            );
        }

        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        focus_terminal(&terminal, cx);
        redraw(cx);
        cx.simulate_event(gpui::KeyDownEvent {
            keystroke: delivered("ctrl-alt", "<", Some("|")),
            is_held: false,
            prefer_character_input: true,
        });
        terminal.update(cx, |view, _| view.commit_text("|"));
        let keys = terminal.read_with(cx, |view, _| view.terminal.queued_key_input_for_test());
        assert_eq!(
            keys.iter().map(|key| key.text.as_str()).collect::<Vec<_>>(),
            ["|"],
            "AltGr on Windows"
        );
        assert_ne!(
            keys.iter().find_map(Chord::from_input),
            Chord::parse("ctrl-alt-shift-,"),
            "AltGr on Windows types a symbol, it is not a shortcut"
        );
        assert_eq!(encoded_presses(&keys, true), vec![b"|".to_vec()]);
    }

    #[gpui::test]
    fn a_symbol_shortcut_is_released_whichever_of_shift_and_the_symbol_comes_up_first(
        cx: &mut gpui::TestAppContext,
    ) {
        for up in ["-", "_"] {
            let (terminal, _host, mut cx) = hosted_terminal(cx);
            let cx = &mut cx;
            focus_terminal(&terminal, cx);
            redraw(cx);
            let what = format!("ctrl and _, then {up} comes up");
            cx.simulate_event(gpui::KeyDownEvent {
                keystroke: delivered("ctrl", "_", None),
                is_held: false,
                prefer_character_input: false,
            });
            cx.simulate_event(gpui::KeyUpEvent {
                keystroke: delivered("", up, None),
            });
            terminal.read_with(cx, |view, _| {
                assert!(view.ghostty_pressed_keys.is_empty(), "{what}");
                assert_eq!(
                    view.terminal
                        .queued_key_input_for_test()
                        .iter()
                        .map(|key| key.action)
                        .collect::<Vec<_>>(),
                    [
                        paneflow_terminal_ghostty::KeyAction::Press,
                        paneflow_terminal_ghostty::KeyAction::Release
                    ],
                    "{what}"
                );
            });
        }
    }

    #[gpui::test]
    fn the_equalize_shortcut_typed_in_a_terminal_evens_the_panes_on_the_server(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let other_platform_chord = if cfg!(target_os = "macos") {
            "ctrl-shift-="
        } else {
            "cmd-shift-="
        };
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            paneflow_home::init_lua_path_in(home.path()),
            format!("paneflow.bind('{other_platform_chord}', 'split_equalize')\n"),
        )
        .unwrap();
        let shared = SharedTerminal::start_in(home.path());
        shared.wait_bound(other_platform_chord);
        let (terminal, _host, mut cx) = hosted_terminal_built_by(cx, shared.viewer());
        let cx = &mut cx;
        SharedTerminal::wait_attached(&terminal, cx);
        redraw(cx);
        focus_terminal(&terminal, cx);
        redraw(cx);
        let even = |ratios: &[f64]| ratios.iter().all(|ratio| (ratio - ratios[0]).abs() < 0.001);

        shared.act("split_vertically");
        for (panes, platform, modifiers, key_char) in [
            (3, "Windows", "ctrl", None),
            (4, "Linux", "ctrl", Some("+")),
            (5, "macOS", "cmd", None),
        ] {
            shared.act("split_vertically");
            let split = shared.pane_ratios();
            assert_eq!(split.len(), panes, "{split:?}");
            assert!(!even(&split), "a split leaves uneven panes: {split:?}");

            let keystroke = delivered(modifiers, "+", key_char);
            cx.update(|window, cx| window.dispatch_keystroke(keystroke, cx));
            let deadline = std::time::Instant::now() + SharedTerminal::PATIENCE;
            loop {
                cx.run_until_parked_with_frame();
                let ratios = shared.pane_ratios();
                if even(&ratios) {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the equalize shortcut, as {platform} delivers it, evens the panes: {ratios:?}"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }

        drop(terminal);
        cx.run_until_parked_with_frame();
        shared.stop();
    }

    #[gpui::test]
    fn a_program_reads_ctrl_underscore_and_alt_space_once_and_nothing_for_an_unbound_alt_symbol(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let shared = SharedTerminal::start();
        let (terminal, _host, mut cx) = hosted_terminal_built_by(cx, shared.viewer());
        let cx = &mut cx;
        SharedTerminal::wait_attached(&terminal, cx);
        redraw(cx);
        focus_terminal(&terminal, cx);
        redraw(cx);
        #[cfg(windows)]
        let (line, read) = (
            "powershell -NoProfile -Command \"[Console]::Write('PF_'+'READY');while($true){[Console]::Write('<'+[int][Console]::ReadKey($true).KeyChar+'>')}\"\r",
            "PF_READY<31><32><120>",
        );
        #[cfg(unix)]
        let (line, read) = (
            "stty raw -echo; printf 'PF_%s' READY; cat -uv\r",
            "PF_READY^_^[ x",
        );
        terminal.update(cx, |view, _| {
            view.set_option_as_meta(true);
            assert!(matches!(
                view.terminal.write_to_pty(line.as_bytes().to_vec()),
                crate::terminal::pty_session::BackendInputResult::Accepted
            ));
        });
        shows(&terminal, cx, "PF_READY");

        cx.update(|window, cx| window.dispatch_keystroke(delivered("ctrl-alt", "&", None), cx));
        cx.update(|window, cx| window.dispatch_keystroke(delivered("ctrl", "_", None), cx));
        cx.update(|window, cx| window.dispatch_keystroke(delivered("alt", "space", None), cx));
        cx.update(|window, cx| window.dispatch_keystroke(delivered("", "x", None), cx));
        shows(&terminal, cx, read);

        drop(terminal);
        cx.run_until_parked_with_frame();
        shared.stop();
    }

    #[gpui::test]
    fn option_as_meta_sends_option_shift_b_as_meta_capital_b(cx: &mut gpui::TestAppContext) {
        let keys = type_with_option(true, option_key("b", true, "\u{131}"), cx);
        assert_eq!(encoded_presses(&keys, true), vec![b"\x1bB".to_vec()]);
    }

    #[gpui::test]
    fn without_option_as_meta_option_b_types_the_composed_character(cx: &mut gpui::TestAppContext) {
        let keys = type_with_option(false, option_key("b", false, "\u{222b}"), cx);
        assert!(
            keys.iter().any(|key| key.text == "\u{222b}"),
            "Option+B must type the composed character: {keys:?}"
        );
    }

    #[gpui::test]
    fn osc_22_drives_the_pane_pointer_below_the_scrollbar_and_link_priorities(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        let inside = gpui::point(gpui::px(40.0), gpui::px(40.0));
        let pointer = |cx: &mut gpui::VisualTestContext| {
            terminal.read_with(cx, |view, _| view.pointer_style(inside))
        };
        assert_eq!(pointer(cx), gpui::CursorStyle::IBeam);

        terminal.update(cx, |view, _| {
            view.terminal.write_output(b"\x1b]22;pointer\x1b\\");
        });
        assert_eq!(pointer(cx), gpui::CursorStyle::Arrow);

        let on_scrollbar = gpui::point(gpui::px(305.0), gpui::px(40.0));
        terminal.update(cx, |view, _| {
            view.scrollbar_enabled = true;
            *view
                .scrollbar_metrics
                .lock()
                .unwrap_or_else(|p| p.into_inner()) =
                Some(super::super::element::ScrollbarMetrics {
                    strip_left: gpui::px(300.0),
                    strip_width: gpui::px(10.0),
                    track_top: gpui::px(0.0),
                    track_height: gpui::px(400.0),
                    thumb_top: gpui::px(0.0),
                    thumb_height: gpui::px(40.0),
                    display_offset: 0,
                    history_size: 100,
                });
        });
        assert_eq!(
            terminal.read_with(cx, |view, _| view.pointer_style(on_scrollbar)),
            gpui::CursorStyle::Arrow,
            "the scrollbar keeps the arrow over a requested pointer shape"
        );
        assert_eq!(pointer(cx), gpui::CursorStyle::Arrow);

        terminal.update(cx, |view, _| {
            view.terminal.write_output(b"\x1b]22;col-resize\x1b\\");
        });
        assert_eq!(pointer(cx), gpui::CursorStyle::ResizeColumn);
        terminal.update(cx, |view, _| {
            view.ctrl_hovered_link = Some(HyperlinkZone {
                uri: "https://paneflow.dev".to_owned(),
                start: Point::new(0, 0),
                end: Point::new(0, 4),
                is_openable: true,
                source: super::super::types::HyperlinkSource::Osc8,
                line: None,
                col: None,
            });
        });
        assert_eq!(pointer(cx), gpui::CursorStyle::Arrow);
        assert_eq!(
            terminal.read_with(cx, |view, _| view.pointer_style(on_scrollbar)),
            gpui::CursorStyle::Arrow,
            "the scrollbar outranks a hovered link"
        );
        terminal.update(cx, |view, _| view.ctrl_hovered_link = None);

        terminal.update(cx, |view, _| {
            view.terminal.write_output(b"\x1b]22;\x1b\\");
        });
        assert_eq!(pointer(cx), gpui::CursorStyle::IBeam);
    }

    #[test]
    fn every_osc_22_shape_maps_to_its_gpui_cursor() {
        use gpui::CursorStyle as Style;
        let table = [
            (MouseShape::Text, Style::IBeam),
            (
                MouseShape::VerticalText,
                Style::IBeamCursorForVerticalLayout,
            ),
            (MouseShape::Default, Style::Arrow),
            (MouseShape::Pointer, Style::Arrow),
            (MouseShape::ContextMenu, Style::ContextualMenu),
            (MouseShape::Crosshair, Style::Crosshair),
            (MouseShape::Cell, Style::Crosshair),
            (MouseShape::Alias, Style::DragLink),
            (MouseShape::Copy, Style::DragCopy),
            (MouseShape::NoDrop, Style::OperationNotAllowed),
            (MouseShape::NotAllowed, Style::OperationNotAllowed),
            (MouseShape::Grab, Style::OpenHand),
            (MouseShape::Grabbing, Style::ClosedHand),
            (MouseShape::ColResize, Style::ResizeColumn),
            (MouseShape::RowResize, Style::ResizeRow),
            (MouseShape::NResize, Style::ResizeUp),
            (MouseShape::SResize, Style::ResizeDown),
            (MouseShape::EResize, Style::ResizeRight),
            (MouseShape::WResize, Style::ResizeLeft),
            (MouseShape::NsResize, Style::ResizeUpDown),
            (MouseShape::EwResize, Style::ResizeLeftRight),
            (MouseShape::NeResize, Style::ResizeUpRightDownLeft),
            (MouseShape::SwResize, Style::ResizeUpRightDownLeft),
            (MouseShape::NeswResize, Style::ResizeUpRightDownLeft),
            (MouseShape::NwResize, Style::ResizeUpLeftDownRight),
            (MouseShape::SeResize, Style::ResizeUpLeftDownRight),
            (MouseShape::NwseResize, Style::ResizeUpLeftDownRight),
            (MouseShape::Help, Style::Arrow),
            (MouseShape::Progress, Style::Arrow),
            (MouseShape::Wait, Style::Arrow),
            (MouseShape::Move, Style::Arrow),
            (MouseShape::AllScroll, Style::Arrow),
            (MouseShape::ZoomIn, Style::Arrow),
            (MouseShape::ZoomOut, Style::Arrow),
        ];
        assert_eq!(table.len(), 34);
        for (shape, expected) in table {
            assert_eq!(pointer_cursor_style(shape), expected, "{shape:?}");
        }
        assert_eq!(
            pointer_cursor_style(MouseShape::default()),
            Style::IBeam,
            "an unknown upstream shape arrives as the default and must stay an I-beam"
        );
    }

    fn eventually<T: PartialEq + std::fmt::Debug>(
        cx: &mut gpui::VisualTestContext,
        expected: T,
        mut read: impl FnMut(&mut gpui::VisualTestContext) -> T,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let seen = crate::terminal::ghostty_session::wakeups_for_test();
            let value = read(cx);
            if value == expected || std::time::Instant::now() >= deadline {
                assert_eq!(value, expected);
                return;
            }
            crate::terminal::ghostty_session::wait_for_wakeup_after_for_test(
                seen,
                std::time::Duration::from_millis(5),
            );
            cx.run_until_parked_with_frame();
        }
    }

    fn scrolled_history_terminal(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<TerminalView>, gpui::VisualTestContext) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        terminal.update(&mut cx, |view, _| {
            let lines = (0..200)
                .map(|line| format!("line {line:03}\r\n"))
                .collect::<String>();
            view.terminal.write_output(lines.as_bytes());
            view.scroll_multiplier = 1.0;
        });
        cx.run_until_parked_with_frame();
        eventually(&mut cx, true, |cx| {
            terminal.read_with(cx, |view, _| view.published_scroll().history > 100)
        });
        (terminal, cx)
    }

    const FRAME_US: u64 = 16_667;

    fn use_policy(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
        platform: paneflow_scroll::Platform,
    ) {
        let scale = cx.update(|window, _| f64::from(window.scale_factor()));
        terminal.update(cx, |view, _| {
            let row = f64::from(f32::from(view.line_height));
            view.scroll_motion =
                super::super::scroll_motion::TerminalScroll::new(platform, row, scale);
            view.scroll_clock.manual_us = Some(0);
        });
    }

    fn published(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
    ) -> super::super::scroll_motion::Published {
        terminal.read_with(cx, |view, _| view.published_scroll())
    }

    fn scroll_at(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
        t_us: u64,
        delta: gpui::ScrollDelta,
        phase: gpui::TouchPhase,
    ) {
        let event = gpui::ScrollEvent {
            position: gpui::point(gpui::px(40.0), gpui::px(40.0)),
            delta,
            modifiers: gpui::Modifiers::default(),
            touch_phase: phase,
            ..Default::default()
        };
        cx.update(|window, cx| {
            terminal.update(cx, |view, cx| {
                view.scroll_clock.manual_us = Some(t_us);
                view.handle_scroll_wheel(&event, window, cx);
            });
        });
    }

    fn notch_at(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
        t_us: u64,
        lines: f32,
    ) {
        scroll_at(
            terminal,
            cx,
            t_us,
            gpui::ScrollDelta::Lines(gpui::point(0.0, lines)),
            gpui::TouchPhase::Moved,
        );
    }

    fn pixels_at(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
        t_us: u64,
        rows: f32,
        phase: gpui::TouchPhase,
    ) {
        let line_height = terminal.read_with(cx, |view, _| view.line_height);
        scroll_at(
            terminal,
            cx,
            t_us,
            gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), line_height * rows)),
            phase,
        );
    }

    fn wait_for_engine(terminal: &Entity<TerminalView>, cx: &mut gpui::VisualTestContext) {
        eventually(cx, true, |cx| {
            terminal.read_with(cx, |view, _| {
                let published = view.published_scroll();
                match view.scroll_motion.accepted_row() {
                    None => true,
                    Some(super::super::scroll_motion::LIVE_BOTTOM_ROW) => {
                        published.display_offset == 0
                    }
                    Some(row) => published.rows_from_top() == row,
                }
            })
        });
    }

    fn frame_at(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
        t_us: u64,
    ) -> Option<super::super::scroll_motion::ScrollTarget> {
        let target = cx.update(|_window, cx| {
            terminal.update(cx, |view, cx| {
                view.scroll_clock.manual_us = Some(t_us);
                view.scroll_frame(cx).target
            })
        });
        wait_for_engine(terminal, cx);
        target
    }

    fn frames_until_rest(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
        from_us: u64,
    ) -> Vec<f64> {
        let mut positions = Vec::new();
        for frame in 0..400 {
            if let Some(target) = frame_at(terminal, cx, from_us + frame * FRAME_US) {
                positions.push(target.rows_from_top);
            }
            if !terminal.read_with(cx, |view, _| view.scroll_motion.is_active()) {
                return positions;
            }
        }
        panic!("the motion never came to rest: {positions:?}");
    }

    fn never_moves_down(positions: &[f64]) -> bool {
        positions.windows(2).all(|pair| pair[1] <= pair[0] + 1e-9)
    }

    #[gpui::test]
    fn a_wheel_notch_glides_from_the_first_frame_and_rests_on_its_whole_row(
        cx: &mut gpui::TestAppContext,
    ) {
        use paneflow_scroll::Platform;

        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        for platform in [
            Platform::LinuxWayland,
            Platform::LinuxX11,
            Platform::Windows,
        ] {
            use_policy(&terminal, cx, platform);
            let start = published(&terminal, cx);
            notch_at(&terminal, cx, 0, 3.0);
            let positions = frames_until_rest(&terminal, cx, FRAME_US);
            let origin = start.rows_from_top() as f64;
            assert!(
                positions[0] < origin,
                "{platform:?}: the first frame moves (M6 = 1)"
            );
            assert!(
                positions.iter().any(|row| row.fract() != 0.0),
                "{platform:?}: the notch glides through intermediate frames: {positions:?}"
            );
            assert!(
                never_moves_down(&positions),
                "{platform:?}: M1 = 0, {positions:?}"
            );
            let rest = published(&terminal, cx);
            assert_eq!(
                rest.display_offset,
                start.display_offset + 3,
                "{platform:?}: rests exactly three rows up (M3 = M4 = 0)"
            );
            assert!(!terminal.read_with(cx, |view, _| view.scroll_motion.is_active()));
        }
    }

    #[gpui::test]
    fn a_page_of_the_wheel_moves_by_the_rows_on_screen(cx: &mut gpui::TestAppContext) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::Windows);
        let start = published(&terminal, cx);
        let rows = terminal.read_with(cx, |view, _| {
            view.terminal.session_backend().grid_metrics().screen_lines
        });
        scroll_at(
            &terminal,
            cx,
            0,
            gpui::ScrollDelta::Pages(gpui::point(0.0, 1.0)),
            gpui::TouchPhase::Moved,
        );
        frames_until_rest(&terminal, cx, FRAME_US);
        assert_eq!(
            published(&terminal, cx).display_offset,
            start.display_offset + rows
        );
    }

    #[gpui::test]
    fn wheel_and_touchpad_input_queue_only_absolute_rows(cx: &mut gpui::TestAppContext) {
        use gpui::TouchPhase::{Ended, Moved, Started};

        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        let sends = |cx: &mut gpui::VisualTestContext| {
            terminal.read_with(cx, |view, _| {
                view.terminal.session_backend().scroll_sends_for_test()
            })
        };
        let (relative_before, absolute_before) = sends(cx);
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxWayland);
        notch_at(&terminal, cx, 0, 3.0);
        notch_at(&terminal, cx, 40_000, 3.0);
        frames_until_rest(&terminal, cx, 50_000);
        pixels_at(&terminal, cx, 1_000_000, 0.0, Started);
        for step in 1..=6 {
            pixels_at(&terminal, cx, 1_000_000 + step * 10_000, -0.7, Moved);
            frame_at(&terminal, cx, 1_000_000 + step * 10_000 + 2_000);
        }
        pixels_at(&terminal, cx, 1_070_000, 0.0, Ended);
        frames_until_rest(&terminal, cx, 1_070_000 + FRAME_US);
        let (relative, absolute) = sends(cx);
        assert_eq!(
            relative, relative_before,
            "no Scroll(Delta) from the wheel path"
        );
        assert!(
            absolute > absolute_before + 4,
            "{absolute_before} -> {absolute}"
        );
    }

    #[gpui::test]
    fn an_instant_notch_reaches_the_engine_with_its_event_not_on_the_next_frame(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::MacOs);
        let start = published(&terminal, cx);
        let event = gpui::ScrollEvent {
            position: gpui::point(gpui::px(40.0), gpui::px(40.0)),
            delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 3.0)),
            ..Default::default()
        };
        let queued = cx.update(|window, cx| {
            terminal.update(cx, |view, cx| {
                view.handle_scroll_wheel(&event, window, cx);
                view.scroll_motion.accepted_row()
            })
        });
        assert_eq!(
            queued,
            Some(start.rows_from_top() - 3),
            "the handler queues the new row itself, before any frame is drawn"
        );
        wait_for_engine(&terminal, cx);
        assert_eq!(
            published(&terminal, cx).display_offset,
            start.display_offset + 3
        );
    }

    #[gpui::test]
    fn a_half_multiplier_rests_two_notches_three_rows_away_and_one_notch_two_rows_away(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        terminal.update(cx, |view, _| view.scroll_multiplier = 0.5);
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        let start = published(&terminal, cx).display_offset;
        notch_at(&terminal, cx, 0, 3.0);
        frames_until_rest(&terminal, cx, FRAME_US);
        assert_eq!(published(&terminal, cx).display_offset, start + 2);
        notch_at(&terminal, cx, 2_000_000, 3.0);
        frames_until_rest(&terminal, cx, 2_000_000 + FRAME_US);
        assert_eq!(published(&terminal, cx).display_offset, start + 3);

        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        let start = published(&terminal, cx).display_offset;
        notch_at(&terminal, cx, 0, 3.0);
        frames_until_rest(&terminal, cx, FRAME_US);
        assert_eq!(published(&terminal, cx).display_offset, start + 2);
    }

    #[gpui::test]
    fn a_glide_toward_the_top_rests_on_the_oldest_row_without_a_bounce(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        let history = published(&terminal, cx).history;
        for notch in 0..20 {
            notch_at(&terminal, cx, notch * 30_000, 30.0);
        }
        let positions = frames_until_rest(&terminal, cx, 20 * 30_000);
        assert!(positions.iter().all(|row| *row >= 0.0), "{positions:?}");
        assert!(never_moves_down(&positions), "{positions:?}");
        let rest = published(&terminal, cx);
        assert_eq!(rest.display_offset, history);
        assert_eq!(rest.rows_from_top(), 0);
    }

    #[gpui::test]
    fn a_glide_that_crosses_rows_reveals_the_scrollbar(cx: &mut gpui::TestAppContext) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        terminal.update(cx, |view, _| {
            view.scrollbar_reveal = super::super::scrollbar_reveal::ScrollbarReveal::default();
            assert!(
                !view
                    .scrollbar_reveal
                    .presence(std::time::Instant::now(), false)
                    .is_visible()
            );
        });
        notch_at(&terminal, cx, 0, 3.0);
        frame_at(&terminal, cx, FRAME_US);
        assert!(terminal.read_with(cx, |view, _| {
            view.scrollbar_reveal
                .presence(std::time::Instant::now(), false)
                .is_visible()
        }));
    }

    #[gpui::test]
    fn the_scrollbar_thumb_follows_every_glide_frame_on_a_fixed_track(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        let painted_metrics = |cx: &mut gpui::VisualTestContext| {
            terminal.update(cx, |_, cx| cx.notify());
            cx.update(|window, cx| window.draw(cx));
            terminal.read_with(cx, |view, _| {
                view.scrollbar_metrics
                    .lock()
                    .unwrap()
                    .expect("scrollback has a scrollbar")
            })
        };
        let start = painted_metrics(cx);
        notch_at(&terminal, cx, 0, 3.0);
        let mut targets = Vec::new();
        let mut thumbs = vec![start.thumb_top];
        for frame in 1..400 {
            let Some(target) = frame_at(&terminal, cx, frame * FRAME_US) else {
                break;
            };
            let metrics = painted_metrics(cx);
            assert_eq!(
                metrics.track_top, start.track_top,
                "frame {frame}: the track stays put while the content glides"
            );
            targets.push(target.rows_from_top);
            thumbs.push(metrics.thumb_top);
            if !terminal.read_with(cx, |view, _| view.scroll_motion.is_active()) {
                break;
            }
        }
        assert!(
            thumbs.windows(2).all(|pair| pair[1] <= pair[0]),
            "gliding up never moves the thumb down: {thumbs:?}"
        );
        let fractional = targets.iter().filter(|row| row.fract() != 0.0).count();
        let mut distinct = thumbs.clone();
        distinct.dedup();
        assert!(
            fractional > 3 && distinct.len() > 3 + 1 + fractional / 2,
            "the thumb moves between rows, not only when one is crossed: \
             {} positions over {fractional} fractional frames, {thumbs:?}",
            distinct.len()
        );
    }

    #[gpui::test]
    fn a_program_that_reads_the_wheel_gets_whole_lines_and_no_glide(cx: &mut gpui::TestAppContext) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        terminal.update(cx, |view, _| view.terminal.write_output(b"\x1b[?1000h"));
        eventually(cx, true, |cx| {
            terminal.read_with(cx, |view, _| {
                view.terminal
                    .session_backend()
                    .modes()
                    .contains(Modes::MOUSE_REPORT_CLICK)
            })
        });
        notch_at(&terminal, cx, 0, 3.0);
        terminal.read_with(cx, |view, _| {
            assert!(
                !view.scroll_motion.is_active(),
                "no glide frame is requested"
            );
            assert_eq!(view.terminal.pending_wheels(), vec![(0, 3)]);
        });
        scroll_at(
            &terminal,
            cx,
            1,
            gpui::ScrollDelta::Lines(gpui::point(-500.0, 300.0)),
            gpui::TouchPhase::Moved,
        );
        terminal.read_with(cx, |view, _| {
            let wheels = view.terminal.pending_wheels();
            assert_eq!(wheels[1..], [(-256, 256), (-244, 44)]);
            let delivered = wheels[1..].iter().fold((0, 0), |(x, y), (dx, dy)| {
                (x + (*dx).clamp(-256, 256), y + (*dy).clamp(-256, 256))
            });
            assert_eq!(delivered, (-500, 300), "{wheels:?}");
        });
        assert!(frame_at(&terminal, cx, FRAME_US).is_none());
    }

    #[gpui::test]
    fn a_program_that_reads_the_wheel_gets_whole_lines_from_touchpad_pixels(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::TouchPhase::Moved;

        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxWayland);
        terminal.update(cx, |view, _| view.terminal.write_output(b"\x1b[?1000h"));
        eventually(cx, true, |cx| {
            terminal.read_with(cx, |view, _| {
                view.terminal
                    .session_backend()
                    .modes()
                    .contains(Modes::MOUSE_REPORT_CLICK)
            })
        });
        pixels_at(&terminal, cx, 0, 2.5, Moved);
        pixels_at(&terminal, cx, 8_000, 0.75, Moved);
        terminal.read_with(cx, |view, _| {
            assert_eq!(
                view.terminal.pending_wheels(),
                vec![(0, 2), (0, 1),],
                "wheel reports carry whole lines and keep the fraction for the next event"
            );
            assert!(!view.scroll_motion.is_active());
        });
        assert!(frame_at(&terminal, cx, FRAME_US).is_none());
    }

    #[gpui::test]
    fn a_target_refused_by_a_full_queue_is_sent_again_until_it_lands(
        cx: &mut gpui::TestAppContext,
    ) {
        use paneflow_terminal_ghostty::CursorShape;

        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::MacOs);
        let start = published(&terminal, cx).display_offset;
        let held = terminal.read_with(cx, |view, _| {
            view.terminal.session_backend().hold_runtime_for_test()
        });
        terminal.read_with(cx, |view, _| {
            let backend = view.terminal.session_backend();
            let mut sent = 0;
            while backend.set_default_cursor(CursorShape::Block, sent % 2 == 0) {
                sent += 1;
                assert!(sent <= 256, "the control queue never filled");
            }
        });
        notch_at(&terminal, cx, 0, 3.0);
        let refused = cx.update(|_window, cx| {
            terminal.update(cx, |view, cx| {
                view.scroll_clock.manual_us = Some(FRAME_US);
                let frame = view.scroll_frame(cx);
                (frame, view.scroll_motion.accepted_row())
            })
        });
        let (frame, accepted) = refused;
        assert!(
            frame.request_frame,
            "a refused target asks for the next frame"
        );
        assert!(terminal.read_with(cx, |view, _| view.scroll_motion.is_active()));
        assert_ne!(
            accepted,
            Some(published(&terminal, cx).rows_from_top() - 3),
            "the full queue refused the target"
        );
        held.release();
        let mut t_us = 2 * FRAME_US;
        eventually(cx, start + 3, |cx| {
            cx.update(|_window, cx| {
                terminal.update(cx, |view, cx| {
                    view.scroll_clock.manual_us = Some(t_us);
                    view.scroll_frame(cx)
                })
            });
            t_us += FRAME_US;
            published(&terminal, cx).display_offset
        });
        eventually(cx, None, |cx| frame_at(&terminal, cx, t_us + FRAME_US));
        assert_eq!(published(&terminal, cx).display_offset, start + 3, "M3 = 0");
    }

    #[gpui::test]
    fn a_landing_refused_by_a_full_queue_is_sent_again_until_it_lands(
        cx: &mut gpui::TestAppContext,
    ) {
        use paneflow_terminal_ghostty::CursorShape;

        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        let start = published(&terminal, cx).display_offset;
        notch_at(&terminal, cx, 0, 3.0);
        let gliding = frame_at(&terminal, cx, FRAME_US).expect("gliding");
        assert_ne!(gliding.rows_from_top.fract(), 0.0);
        let held = terminal.read_with(cx, |view, _| {
            view.terminal.session_backend().hold_runtime_for_test()
        });
        terminal.read_with(cx, |view, _| {
            let backend = view.terminal.session_backend();
            let mut sent = 0;
            while backend.set_default_cursor(CursorShape::Block, sent % 2 == 0) {
                sent += 1;
                assert!(sent <= 256, "the control queue never filled");
            }
        });
        terminal.update(cx, |view, _| {
            assert!(view.settle_smooth_scroll());
            assert!(
                view.scroll_motion.is_active(),
                "the refused landing is kept to be sent again"
            );
        });
        held.release();
        let mut t_us = 2 * FRAME_US;
        eventually(cx, start + 3, |cx| {
            let frame = cx.update(|_window, cx| {
                terminal.update(cx, |view, cx| {
                    view.scroll_clock.manual_us = Some(t_us);
                    view.scroll_frame(cx)
                })
            });
            assert!(frame.target.is_none(), "a landed motion never shifts");
            t_us += FRAME_US;
            published(&terminal, cx).display_offset
        });
        eventually(cx, None, |cx| frame_at(&terminal, cx, t_us + FRAME_US));
        assert!(!terminal.read_with(cx, |view, _| view.scroll_motion.is_active()));
    }

    #[gpui::test]
    fn a_closed_session_stops_the_motion_without_further_frames(cx: &mut gpui::TestAppContext) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        terminal.read_with(cx, |view, _| {
            view.terminal.session_backend().shutdown_for_test()
        });
        eventually(cx, true, |cx| {
            terminal.read_with(cx, |view, _| {
                view.terminal.session_backend().runtime_finished_for_test()
            })
        });
        notch_at(&terminal, cx, 0, 3.0);
        let target = cx.update(|_window, cx| {
            terminal.update(cx, |view, cx| {
                view.scroll_clock.manual_us = Some(FRAME_US);
                view.scroll_frame(cx)
            })
        });
        assert_eq!(
            target,
            super::super::scroll_motion::ScrollFrame::default(),
            "a disconnected session requests no frame"
        );
        assert!(!terminal.read_with(cx, |view, _| view.scroll_motion.is_active()));
        notch_at(&terminal, cx, 2 * FRAME_US, 3.0);
        assert!(!terminal.read_with(cx, |view, _| view.scroll_motion.is_active()));
    }

    #[gpui::test]
    fn a_smooth_scroll_captures_and_lays_out_the_overscan_rows_on_each_side(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        let overscan_rows = |cx: &mut gpui::VisualTestContext| {
            terminal.read_with(cx, |view, _| {
                let (content, _) = view.terminal.session_backend().render_content(
                    TerminalWindowSize::new(1, 1, 1, 1),
                    0,
                    0,
                    false,
                );
                content
                    .overscan_rows
                    .iter()
                    .map(|row| row.viewport_y)
                    .collect::<Vec<_>>()
            })
        };
        assert!(
            overscan_rows(cx).is_empty(),
            "no overscan before a smooth scroll"
        );
        let (above, below) = crate::terminal::ghostty_session::SMOOTH_SCROLL_OVERSCAN;
        let (above, below) = (i32::from(above), i32::from(below));
        notch_at(&terminal, cx, 0, 30.0);
        frames_until_rest(&terminal, cx, FRAME_US);
        let rows = terminal.read_with(cx, |view, _| {
            view.terminal.session_backend().grid_metrics().screen_lines as i32
        });
        let expected: Vec<i32> = (1..=above)
            .map(|row| -row)
            .chain(rows..rows + below)
            .collect();
        eventually(cx, expected, |cx| {
            let mut ids = overscan_rows(cx);
            ids.sort_by_key(|id| (*id >= 0, id.abs()));
            ids
        });
        let cached = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, _cx| window.refresh());
            cx.run_until_parked_with_frame();
            terminal.read_with(cx, |view, _| {
                view.layout_cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .cached_overscan_rows()
            })
        };
        notch_at(&terminal, cx, 2_000_000, 3.0);
        terminal.update(cx, |view, _| {
            view.scroll_clock.manual_us = Some(2_000_000 + FRAME_US)
        });
        assert_eq!(
            cached(cx),
            Some((above as usize, below as usize)),
            "a moving frame lays out both sides"
        );
        terminal.update(cx, |view, _| view.scroll_clock.manual_us = Some(5_000_000));
        eventually(cx, Some((0, 0)), cached);
    }

    #[gpui::test]
    fn a_slow_touchpad_stroke_tracks_and_rests_on_the_first_row_not_short_of_it(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::TouchPhase::{Ended, Moved, Started};
        use paneflow_scroll::Platform;

        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        for platform in [
            Platform::LinuxWayland,
            Platform::LinuxX11,
            Platform::MacOs,
            Platform::Windows,
        ] {
            use_policy(&terminal, cx, platform);
            let start = published(&terminal, cx);
            let mut t_us = 0;
            pixels_at(&terminal, cx, t_us, 0.0, Started);
            let mut positions = Vec::new();
            for _ in 0..12 {
                t_us += 40_000;
                pixels_at(&terminal, cx, t_us, 0.05, Moved);
                if let Some(target) = frame_at(&terminal, cx, t_us + 5_000) {
                    positions.push(target.rows_from_top);
                }
            }
            pixels_at(&terminal, cx, t_us + 40_000, 0.05, Ended);
            positions.extend(frames_until_rest(&terminal, cx, t_us + 40_000));
            assert!(
                never_moves_down(&positions),
                "{platform:?}: M1 = 0, {positions:?}"
            );
            assert_eq!(
                published(&terminal, cx).display_offset,
                start.display_offset + 1,
                "{platform:?}: 0.65 row received at 20 px/s rests on row 1, not short of it"
            );
        }
    }

    #[gpui::test]
    fn a_stroke_without_an_end_rests_once_the_quiet_window_passes(cx: &mut gpui::TestAppContext) {
        use gpui::TouchPhase::{Moved, Started};
        use paneflow_scroll::Platform;

        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        for platform in [Platform::LinuxX11, Platform::MacOs, Platform::Windows] {
            use_policy(&terminal, cx, platform);
            let start = published(&terminal, cx).display_offset;
            pixels_at(&terminal, cx, 0, 0.0, Started);
            for step in 1..=5 {
                pixels_at(&terminal, cx, step * 10_000, 0.3, Moved);
            }
            assert!(frame_at(&terminal, cx, 55_000).is_some());
            frames_until_rest(&terminal, cx, 50_000 + 60_000);
            assert_eq!(
                published(&terminal, cx).display_offset,
                start + 2,
                "{platform:?}"
            );
        }
    }

    #[gpui::test]
    fn os_momentum_after_the_end_is_tracked_without_a_fling_of_our_own(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::TouchPhase::{Ended, Moved, Started};
        use paneflow_scroll::Platform;

        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        for platform in [Platform::MacOs, Platform::Windows] {
            use_policy(&terminal, cx, platform);
            let start = published(&terminal, cx).display_offset;
            pixels_at(&terminal, cx, 0, 0.0, Started);
            let mut t_us = 0;
            for _ in 0..6 {
                t_us += 8_000;
                pixels_at(&terminal, cx, t_us, 1.0, Moved);
            }
            pixels_at(&terminal, cx, t_us + 8_000, 0.0, Ended);
            t_us += 8_000;
            for momentum in [0.5, 0.5, 0.25, 0.25] {
                t_us += 16_000;
                pixels_at(&terminal, cx, t_us, momentum, Moved);
                frame_at(&terminal, cx, t_us + 1_000);
            }
            frames_until_rest(&terminal, cx, t_us + FRAME_US);
            assert_eq!(
                published(&terminal, cx).display_offset,
                start + 8,
                "{platform:?}: 7.5 rows received, no own fling past them"
            );
        }
    }

    #[gpui::test]
    fn os_momentum_after_a_settled_fractional_stroke_rests_on_the_row_the_whole_gesture_reached(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::TouchPhase::{Ended, Moved, Started};
        use paneflow_scroll::Platform;

        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        for platform in [Platform::MacOs, Platform::Windows] {
            use_policy(&terminal, cx, platform);
            let start = published(&terminal, cx).display_offset;
            pixels_at(&terminal, cx, 0, 0.0, Started);
            let mut t_us = 0;
            for _ in 0..5 {
                t_us += 8_000;
                pixels_at(&terminal, cx, t_us, 0.3, Moved);
            }
            t_us += 8_000;
            pixels_at(&terminal, cx, t_us, 0.0, Ended);
            frames_until_rest(&terminal, cx, t_us + FRAME_US);
            assert_eq!(published(&terminal, cx).display_offset, start + 2);
            t_us += 400_000;
            for _ in 0..4 {
                t_us += 16_000;
                pixels_at(&terminal, cx, t_us, 0.3, Moved);
                frame_at(&terminal, cx, t_us + 1_000);
            }
            frames_until_rest(&terminal, cx, t_us + FRAME_US);
            assert_eq!(
                published(&terminal, cx).display_offset,
                start + 3,
                "{platform:?}: 2.7 rows received across the stroke and its momentum rest on row 3"
            );
        }
    }

    fn flick(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
        rows_per_event: f32,
    ) -> u64 {
        use gpui::TouchPhase::{Ended, Moved, Started};
        pixels_at(terminal, cx, 0, 0.0, Started);
        let mut t_us = 0;
        for _ in 0..8 {
            t_us += 8_000;
            pixels_at(terminal, cx, t_us, rows_per_event, Moved);
        }
        t_us += 8_000;
        pixels_at(terminal, cx, t_us, 0.0, Ended);
        t_us
    }

    #[gpui::test]
    fn a_fast_linux_flick_flings_past_what_was_received_and_rests_on_a_row(
        cx: &mut gpui::TestAppContext,
    ) {
        use paneflow_scroll::Platform;

        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        terminal.update(cx, |view, _| {
            view.terminal
                .write_output("more\r\n".repeat(600).as_bytes());
        });
        eventually(cx, true, |cx| published(&terminal, cx).history > 700);
        for platform in [Platform::LinuxWayland, Platform::LinuxX11] {
            use_policy(&terminal, cx, platform);
            let start = published(&terminal, cx).display_offset;
            let ended = flick(&terminal, cx, 1.0);
            let positions = frames_until_rest(&terminal, cx, ended + FRAME_US);
            assert!(never_moves_down(&positions), "{platform:?}: {positions:?}");
            let rest = published(&terminal, cx);
            assert!(
                rest.display_offset > start + 8 + 8,
                "{platform:?}: the fling travels on: {start} -> {}",
                rest.display_offset
            );
            let line_px = terminal.read_with(cx, |view, _| f64::from(f32::from(view.line_height)));
            let last = positions.last().copied().expect("the fling moved");
            assert!(
                (last - rest.rows_from_top() as f64).abs() * line_px <= 0.5,
                "{platform:?}: the fling ends on the row it rests on: {last} -> {}",
                rest.rows_from_top()
            );
        }
    }

    #[gpui::test]
    fn no_paneflow_fling_starts_on_macos_or_windows(cx: &mut gpui::TestAppContext) {
        use paneflow_scroll::Platform;

        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        for platform in [Platform::MacOs, Platform::Windows] {
            use_policy(&terminal, cx, platform);
            let start = published(&terminal, cx).display_offset;
            let ended = flick(&terminal, cx, 1.0);
            frames_until_rest(&terminal, cx, ended + FRAME_US);
            assert_eq!(
                published(&terminal, cx).display_offset,
                start + 8,
                "{platform:?}"
            );
        }
    }

    #[gpui::test]
    fn a_new_stroke_stops_a_running_fling_within_one_frame(cx: &mut gpui::TestAppContext) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        terminal.update(cx, |view, _| {
            view.terminal
                .write_output("more\r\n".repeat(600).as_bytes());
        });
        eventually(cx, true, |cx| published(&terminal, cx).history > 700);
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxWayland);
        let ended = flick(&terminal, cx, 1.0);
        let mut t_us = ended;
        let mut last = None;
        for _ in 0..4 {
            t_us += FRAME_US;
            last = frame_at(&terminal, cx, t_us).map(|target| target.rows_from_top);
        }
        let flinging_at = last.expect("the fling runs");
        pixels_at(&terminal, cx, t_us, 0.0, gpui::TouchPhase::Started);
        for later in 1..=2 {
            let next = frame_at(&terminal, cx, t_us + later * FRAME_US)
                .map_or(flinging_at, |target| target.rows_from_top);
            assert!(
                (next - flinging_at).abs() < 1e-9,
                "frame {later} after the new stroke stays at {flinging_at}: {next}"
            );
        }
    }

    #[gpui::test]
    fn a_fling_toward_the_top_stops_on_the_oldest_row(cx: &mut gpui::TestAppContext) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxWayland);
        let history = published(&terminal, cx).history;
        let ended = flick(&terminal, cx, 6.0);
        let positions = frames_until_rest(&terminal, cx, ended + FRAME_US);
        assert!(positions.iter().all(|row| *row >= 0.0), "{positions:?}");
        assert_eq!(published(&terminal, cx).display_offset, history);
    }

    #[gpui::test]
    fn a_touch_sourced_scroll_moves_the_grid_exactly_like_a_pointer_scroll(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{ScrollDelta, ScrollSource};

        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::MacOs);
        let line_height = terminal.read_with(cx, |view, _| view.line_height);
        let notch = ScrollDelta::Lines(gpui::point(0.0, 3.0));
        let pixels = ScrollDelta::Pixels(gpui::point(gpui::px(0.0), line_height * 2.0));
        let mut expected = published(&terminal, cx).display_offset;
        let mut t_us = 0;
        for (source, delta, lines) in [
            (ScrollSource::Pointer, notch, 3),
            (ScrollSource::Touch, notch, 3),
            (ScrollSource::Pointer, pixels, 2),
            (ScrollSource::Touch, pixels, 2),
        ] {
            let event = gpui::ScrollEvent {
                position: gpui::point(gpui::px(40.0), gpui::px(40.0)),
                delta,
                touch_phase: gpui::TouchPhase::Moved,
                source,
                ..Default::default()
            };
            t_us += 1_000_000;
            cx.update(|window, cx| {
                terminal.update(cx, |view, cx| {
                    view.scroll_clock.manual_us = Some(t_us);
                    view.handle_scroll_wheel(&event, window, cx);
                });
            });
            frames_until_rest(&terminal, cx, t_us + FRAME_US);
            expected += lines;
            assert_eq!(
                published(&terminal, cx).display_offset,
                expected,
                "{source:?}"
            );
        }
    }

    #[gpui::test]
    fn a_wayland_finger_stroke_moves_by_every_frame_including_its_start_and_end(
        cx: &mut gpui::TestAppContext,
    ) {
        use paneflow_scroll::{Axis, AxisInterpreter, AxisSource, DeltaKind, Phase};

        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxWayland);
        let start = published(&terminal, cx).display_offset;
        let line_height = terminal.read_with(cx, |view, _| view.line_height);
        let wayland_vertical_modifier = -1.0;
        let one_line_of_axis = -f64::from(f32::from(line_height)) / 3.0;
        let mut interpreter = AxisInterpreter::new(3.0);
        let mut events = Vec::new();
        for stop in [false, false, true] {
            interpreter.axis_source(AxisSource::Finger);
            interpreter.axis(Axis::Vertical, one_line_of_axis, false);
            if stop {
                interpreter.axis_stop();
            }
            events.extend(interpreter.frame());
        }
        assert_eq!(
            events.iter().map(|event| event.phase).collect::<Vec<_>>(),
            [Phase::Started, Phase::Moved, Phase::Ended]
        );
        let mut t_us = 0;
        for event in events {
            assert_eq!(event.kind, DeltaKind::Pixels);
            t_us += 200_000;
            scroll_at(
                &terminal,
                cx,
                t_us,
                gpui::ScrollDelta::Pixels(gpui::point(
                    gpui::px(event.dx * wayland_vertical_modifier),
                    gpui::px(event.dy * wayland_vertical_modifier),
                )),
                match event.phase {
                    Phase::Started => gpui::TouchPhase::Started,
                    Phase::Moved => gpui::TouchPhase::Moved,
                    Phase::Ended => gpui::TouchPhase::Ended,
                    Phase::Cancelled => gpui::TouchPhase::Cancelled,
                },
            );
        }
        frames_until_rest(&terminal, cx, t_us + FRAME_US);
        assert_eq!(published(&terminal, cx).display_offset, start + 3);
    }

    #[gpui::test]
    fn under_reduce_motion_a_notch_moves_its_whole_rows_in_the_first_frame(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxWayland);
        cx.update(|_window, cx| cx.set_reduce_motion(true));
        cx.run_until_parked_with_frame();
        let start = published(&terminal, cx);
        notch_at(&terminal, cx, 0, 3.0);
        let positions = frames_until_rest(&terminal, cx, FRAME_US);
        assert!(positions.is_empty(), "no intermediate frame: {positions:?}");
        assert_eq!(
            published(&terminal, cx).display_offset,
            start.display_offset + 3
        );
    }

    #[gpui::test]
    fn turning_reduce_motion_on_mid_glide_lands_on_the_next_frame(cx: &mut gpui::TestAppContext) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        let start = published(&terminal, cx).display_offset;
        notch_at(&terminal, cx, 0, 3.0);
        let moving = frame_at(&terminal, cx, FRAME_US).expect("gliding");
        assert_ne!(moving.rows_from_top.fract(), 0.0);
        cx.update(|_window, cx| cx.set_reduce_motion(true));
        let landed = frame_at(&terminal, cx, 2 * FRAME_US);
        assert!(landed.is_none_or(|target| target.rows_from_top.fract() == 0.0));
        frames_until_rest(&terminal, cx, 3 * FRAME_US);
        assert_eq!(published(&terminal, cx).display_offset, start + 3);
    }

    fn back_to_live_bottom(terminal: &Entity<TerminalView>, cx: &mut gpui::VisualTestContext) {
        terminal.update(cx, |view, _| {
            view.stop_scroll_motion();
            view.terminal.session_backend().scroll_to_bottom();
        });
    }

    fn requests_a_frame(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
        t_us: u64,
    ) -> bool {
        cx.update(|_window, cx| {
            terminal.update(cx, |view, cx| {
                view.scroll_clock.manual_us = Some(t_us);
                view.scroll_frame(cx).request_frame
            })
        })
    }

    fn is_moving(terminal: &Entity<TerminalView>, cx: &mut gpui::VisualTestContext) -> bool {
        terminal.read_with(cx, |view, _| view.scroll_motion.is_active())
    }

    fn top_row_text(terminal: &Entity<TerminalView>, cx: &mut gpui::VisualTestContext) -> String {
        terminal.read_with(cx, |view, _| {
            let backend = view.terminal.session_backend();
            let offset = backend.grid_metrics().display_offset;
            backend
                .line_text_at(crate::terminal::types::Point {
                    line: crate::terminal::types::Line(-i32::try_from(offset).unwrap_or(0)),
                    column: crate::terminal::types::Column(0),
                })
                .map(|line| line.text.trim_end().to_string())
                .unwrap_or_default()
        })
    }

    fn glide_then_fling(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
        motion: &str,
    ) -> u64 {
        match motion {
            "glide" => {
                use_policy(terminal, cx, paneflow_scroll::Platform::LinuxX11);
                notch_at(terminal, cx, 0, 3.0);
                frame_at(terminal, cx, FRAME_US);
                FRAME_US
            }
            _ => {
                use_policy(terminal, cx, paneflow_scroll::Platform::LinuxWayland);
                let ended = flick(terminal, cx, 1.0);
                frame_at(terminal, cx, ended + FRAME_US);
                frame_at(terminal, cx, ended + 2 * FRAME_US);
                ended + 2 * FRAME_US
            }
        }
    }

    #[gpui::test]
    fn dragging_the_scrollbar_thumb_cancels_a_glide_and_applies_the_drag_at_once(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        terminal.update(cx, |view, cx| {
            view.scrollbar_reveal.touch(std::time::Instant::now());
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx);
            window.run_next_frame_callbacks(cx);
        });
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        notch_at(&terminal, cx, 0, 30.0);
        frame_at(&terminal, cx, FRAME_US);
        assert!(is_moving(&terminal, cx));
        let metrics = terminal.read_with(cx, |view, _| {
            view.scrollbar_metrics
                .lock()
                .unwrap()
                .expect("scrollback has a scrollbar")
        });
        let x = metrics.strip_left + metrics.strip_width / 2.0;
        let on_thumb = gpui::point(x, metrics.thumb_top + metrics.thumb_height / 2.0);
        cx.simulate_mouse_down(
            on_thumb,
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        assert!(
            !is_moving(&terminal, cx),
            "pressing the thumb cancels the glide"
        );
        assert!(!requests_a_frame(&terminal, cx, 2 * FRAME_US));
        let before = published(&terminal, cx).display_offset;
        let up = gpui::point(x, metrics.track_top);
        cx.simulate_mouse_move(
            up,
            Some(gpui::MouseButton::Left),
            gpui::Modifiers::default(),
        );
        assert!(!is_moving(&terminal, cx));
        let history = published(&terminal, cx).history;
        eventually(cx, true, |cx| {
            let offset = published(&terminal, cx).display_offset;
            offset > before && offset <= history
        });
        let dragged = published(&terminal, cx);
        assert!(frame_at(&terminal, cx, 3 * FRAME_US).is_none());
        cx.simulate_mouse_up(up, gpui::MouseButton::Left, gpui::Modifiers::default());
        assert_eq!(published(&terminal, cx), dragged, "the glide never resumes");
    }

    #[gpui::test]
    fn a_track_click_pages_toward_the_pointer_and_an_alt_click_jumps_to_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        let track_top_metrics = |terminal: &Entity<TerminalView>,
                                 cx: &mut gpui::VisualTestContext| {
            terminal.update(cx, |view, cx| {
                view.scrollbar_reveal.touch(std::time::Instant::now());
                cx.notify();
            });
            cx.update(|window, cx| {
                window.draw(cx);
                window.run_next_frame_callbacks(cx);
            });
            terminal.read_with(cx, |view, _| {
                view.scrollbar_metrics
                    .lock()
                    .unwrap()
                    .expect("scrollback has a scrollbar")
            })
        };
        let history = published(&terminal, cx).history;
        let before = published(&terminal, cx).display_offset;
        let metrics = track_top_metrics(&terminal, cx);
        let above_the_thumb = gpui::point(
            metrics.strip_left + metrics.strip_width / 2.0,
            metrics.track_top,
        );
        cx.simulate_mouse_down(
            above_the_thumb,
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        cx.simulate_mouse_up(
            above_the_thumb,
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        eventually(cx, true, |cx| {
            published(&terminal, cx).display_offset > before
        });
        let paged = published(&terminal, cx).display_offset;
        assert!(
            paged < history,
            "a plain track click moves one page, not to the spot: {paged} of {history}"
        );
        assert!(terminal.read_with(cx, |view, _| !view.scrollbar_grabbed()));

        let metrics = track_top_metrics(&terminal, cx);
        let alt = gpui::Modifiers {
            alt: true,
            ..gpui::Modifiers::default()
        };
        let above_the_thumb = gpui::point(
            metrics.strip_left + metrics.strip_width / 2.0,
            metrics.track_top,
        );
        cx.simulate_mouse_down(above_the_thumb, gpui::MouseButton::Left, alt);
        cx.simulate_mouse_up(above_the_thumb, gpui::MouseButton::Left, alt);
        eventually(cx, history, |cx| published(&terminal, cx).display_offset);
    }

    #[gpui::test]
    fn a_thumb_drag_keeps_following_the_pointer_beyond_the_window(cx: &mut gpui::TestAppContext) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        terminal.update(cx, |view, cx| {
            view.scrollbar_reveal.touch(std::time::Instant::now());
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx);
            window.run_next_frame_callbacks(cx);
        });
        let metrics = terminal.read_with(cx, |view, _| {
            view.scrollbar_metrics
                .lock()
                .unwrap()
                .expect("scrollback has a scrollbar")
        });
        let x = metrics.strip_left + metrics.strip_width / 2.0;
        let on_thumb = gpui::point(x, metrics.thumb_top + metrics.thumb_height / 2.0);
        let history = published(&terminal, cx).history;
        assert!(published(&terminal, cx).display_offset < history);
        cx.simulate_mouse_down(
            on_thumb,
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        let above_the_window = gpui::point(x, gpui::px(-400.0));
        cx.simulate_mouse_move(
            above_the_window,
            Some(gpui::MouseButton::Left),
            gpui::Modifiers::default(),
        );
        eventually(cx, history, |cx| published(&terminal, cx).display_offset);
        let left_of_the_window = gpui::point(gpui::px(-300.0), gpui::px(5000.0));
        cx.simulate_mouse_move(
            left_of_the_window,
            Some(gpui::MouseButton::Left),
            gpui::Modifiers::default(),
        );
        eventually(cx, 0, |cx| published(&terminal, cx).display_offset);
        cx.simulate_mouse_up(
            left_of_the_window,
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        assert!(terminal.read_with(cx, |view, _| view.scrollbar_drag.is_none()));
        cx.simulate_mouse_move(above_the_window, None, gpui::Modifiers::default());
        cx.run_until_parked_with_frame();
        assert_eq!(
            published(&terminal, cx).display_offset,
            0,
            "a released thumb no longer follows the pointer"
        );
    }

    #[gpui::test]
    fn a_search_without_a_match_lets_a_glide_finish(cx: &mut gpui::TestAppContext) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        let start = published(&terminal, cx).display_offset;
        notch_at(&terminal, cx, 0, 3.0);
        frame_at(&terminal, cx, FRAME_US);
        terminal.update(cx, |view, cx| {
            view.search_newer(cx);
            view.search_older(cx);
        });
        assert!(is_moving(&terminal, cx), "no match: the glide continues");
        frames_until_rest(&terminal, cx, 2 * FRAME_US);
        assert_eq!(published(&terminal, cx).display_offset, start + 3);
    }

    #[gpui::test]
    fn native_search_navigation_during_a_glide_lands_on_the_match(cx: &mut gpui::TestAppContext) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        terminal.update(cx, |view, _| {
            view.terminal.write_output(b"needle\r\n");
            view.terminal
                .write_output("after\r\n".repeat(400).as_bytes());
        });
        eventually(cx, true, |cx| published(&terminal, cx).history > 250);
        terminal.update(cx, |view, cx| {
            view.search_active = true;
            view.search_query = "needle".into();
            view.search_native_pending = Some((
                "needle".into(),
                paneflow_terminal_ghostty::InitialSelection::Newest,
            ));
            view.sync_search_with_terminal(cx);
        });
        eventually(cx, 1, |cx| {
            terminal.update(cx, |view, cx| {
                view.sync_search_with_terminal(cx);
                view.search_match_count()
            })
        });
        back_to_live_bottom(&terminal, cx);
        eventually(cx, 0, |cx| published(&terminal, cx).display_offset);
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        notch_at(&terminal, cx, 0, 3.0);
        frame_at(&terminal, cx, FRAME_US);
        assert!(is_moving(&terminal, cx));
        terminal.update(cx, |view, cx| view.search_newer(cx));
        assert!(!is_moving(&terminal, cx), "navigation lands the glide");
        assert!(!requests_a_frame(&terminal, cx, 2 * FRAME_US));
        eventually(cx, true, |cx| published(&terminal, cx).display_offset > 100);
    }

    #[gpui::test]
    fn a_prompt_jump_or_a_page_key_during_a_glide_lands_on_its_own_position(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        terminal.update(cx, |view, _| {
            view.terminal
                .write_output("output\r\n".repeat(120).as_bytes());
        });
        eventually(cx, true, |cx| published(&terminal, cx).history > 250);
        let prompt_row = 150;
        terminal.update(cx, |view, _| {
            view.terminal
                .marks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(crate::terminal::marks::CommandMark {
                    kind: crate::terminal::marks::MarkKind::Prompt,
                    abs_line: prompt_row,
                });
        });
        let history = published(&terminal, cx).history;
        let page = terminal.read_with(cx, |view, _| {
            view.terminal.session_backend().grid_metrics().screen_lines
        });
        let mut t_us = 0;
        for action in ["prompt", "page up", "page down"] {
            back_to_live_bottom(&terminal, cx);
            eventually(cx, 0, |cx| published(&terminal, cx).display_offset);
            if action == "page down" {
                terminal.update(cx, |view, _| {
                    view.terminal.session_backend().scroll_delta(80);
                });
                eventually(cx, 80, |cx| published(&terminal, cx).display_offset);
            }
            use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
            let before = published(&terminal, cx).display_offset;
            notch_at(&terminal, cx, t_us, 3.0);
            frame_at(&terminal, cx, t_us + FRAME_US);
            assert!(is_moving(&terminal, cx), "{action}: gliding");
            cx.update(|window, cx| {
                terminal.update(cx, |view, cx| match action {
                    "prompt" => view.jump_to_prompt(true, cx),
                    "page up" => view.handle_scroll_page_up(window, cx),
                    _ => view.handle_scroll_page_down(window, cx),
                })
            });
            assert!(!is_moving(&terminal, cx), "{action}: lands at once");
            assert!(!requests_a_frame(&terminal, cx, t_us + 2 * FRAME_US));
            let expected_after = |offset: usize| match action {
                "prompt" => offset == history - prompt_row as usize,
                "page up" => offset >= before + page - 1 && offset <= before + page + 3,
                _ => offset + page >= before && offset + page <= before + 3,
            };
            eventually(cx, true, |cx| {
                expected_after(published(&terminal, cx).display_offset)
            });
            let landed = published(&terminal, cx).display_offset;
            t_us += 10_000_000;
            notch_at(&terminal, cx, t_us, 3.0);
            frames_until_rest(&terminal, cx, t_us + FRAME_US);
            assert_eq!(
                published(&terminal, cx).display_offset,
                landed + 3,
                "{action}: the target became the landed position"
            );
            t_us += 10_000_000;
        }
    }

    #[gpui::test]
    fn shift_wheel_glides_the_scrollback_under_mouse_reporting(cx: &mut gpui::TestAppContext) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        terminal.update(cx, |view, _| view.terminal.write_output(b"\x1b[?1000h"));
        eventually(cx, true, |cx| {
            terminal.read_with(cx, |view, _| {
                view.terminal
                    .session_backend()
                    .modes()
                    .contains(Modes::MOUSE_REPORT_CLICK)
            })
        });
        let start = published(&terminal, cx).display_offset;
        let event = gpui::ScrollEvent {
            position: gpui::point(gpui::px(40.0), gpui::px(40.0)),
            delta: gpui::ScrollDelta::Lines(gpui::point(3.0, 0.0)),
            modifiers: gpui::Modifiers {
                shift: true,
                ..Default::default()
            },
            touch_phase: gpui::TouchPhase::Moved,
            ..Default::default()
        };
        cx.update(|window, cx| {
            terminal.update(cx, |view, cx| {
                view.scroll_clock.manual_us = Some(0);
                view.handle_scroll_wheel(&event, window, cx);
            });
        });
        assert!(
            terminal.read_with(cx, |view, _| view.terminal.pending_wheels().is_empty()),
            "the program receives no wheel report"
        );
        let positions = frames_until_rest(&terminal, cx, FRAME_US);
        assert!(
            positions.iter().any(|row| row.fract() != 0.0),
            "the scrollback glides: {positions:?}"
        );
        assert_eq!(published(&terminal, cx).display_offset, start + 3);
    }

    #[gpui::test]
    fn a_program_toggling_mouse_reporting_during_a_glide_never_sees_a_shifted_frame(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        let start = published(&terminal, cx).display_offset;
        notch_at(&terminal, cx, 0, 6.0);
        let gliding = frame_at(&terminal, cx, FRAME_US).expect("gliding");
        assert_ne!(gliding.rows_from_top.fract(), 0.0);
        let mouse_on = |cx: &mut gpui::VisualTestContext| {
            terminal.read_with(cx, |view, _| {
                view.terminal
                    .session_backend()
                    .modes()
                    .contains(Modes::MOUSE_REPORT_CLICK)
            })
        };
        terminal.update(cx, |view, _| view.terminal.write_output(b"\x1b[?1000h"));
        eventually(cx, true, mouse_on);
        assert!(
            frame_at(&terminal, cx, 2 * FRAME_US).is_none(),
            "no shift while on"
        );
        assert!(
            !requests_a_frame(&terminal, cx, 3 * FRAME_US),
            "no further glide frame"
        );
        terminal.update(cx, |view, _| view.terminal.write_output(b"\x1b[?1000l"));
        eventually(cx, false, mouse_on);
        assert!(frame_at(&terminal, cx, 4 * FRAME_US).is_none());
        assert!(!is_moving(&terminal, cx));
        eventually(cx, start + 6, |cx| published(&terminal, cx).display_offset);
    }

    #[gpui::test]
    fn a_selection_dragged_past_the_pane_edge_cancels_a_glide_and_scrolls_whole_rows(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        cx.update(|window, cx| {
            window.draw(cx);
            window.run_next_frame_callbacks(cx);
        });
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        let inside = gpui::point(gpui::px(40.0), gpui::px(40.0));
        cx.simulate_mouse_down(inside, gpui::MouseButton::Left, gpui::Modifiers::default());
        assert!(
            terminal.read_with(cx, |view, _| view.selecting),
            "a selection starts"
        );
        notch_at(&terminal, cx, 0, 3.0);
        frame_at(&terminal, cx, FRAME_US);
        assert!(is_moving(&terminal, cx));
        let above = gpui::point(gpui::px(40.0), gpui::px(-30.0));
        let drag = gpui::MouseMoveEvent {
            position: above,
            pressed_button: Some(gpui::MouseButton::Left),
            modifiers: gpui::Modifiers::default(),
        };
        cx.update(|window, cx| {
            terminal.update(cx, |view, cx| view.handle_mouse_move(&drag, window, cx));
        });
        assert!(!is_moving(&terminal, cx), "the drag cancels the glide");
        assert!(
            frame_at(&terminal, cx, 2 * FRAME_US).is_none(),
            "no shifted frame: the engine's selection autoscroll moves whole rows"
        );
        assert!(!requests_a_frame(&terminal, cx, 3 * FRAME_US));
        cx.simulate_mouse_up(above, gpui::MouseButton::Left, gpui::Modifiers::default());
    }

    #[gpui::test]
    fn output_during_a_glide_moves_the_content_only_by_the_glide(cx: &mut gpui::TestAppContext) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        terminal.update(cx, |view, _| {
            view.terminal.session_backend().scroll_delta(40);
        });
        eventually(cx, 40, |cx| published(&terminal, cx).display_offset);
        let before = top_row_text(&terminal, cx);
        let number = |text: &str| -> i32 { text.trim_start_matches("line ").parse().unwrap_or(-1) };
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        notch_at(&terminal, cx, 0, 3.0);
        frame_at(&terminal, cx, FRAME_US);
        terminal.update(cx, |view, _| {
            view.terminal.write_output("fresh\r\n".repeat(5).as_bytes());
        });
        eventually(cx, true, |cx| published(&terminal, cx).display_offset >= 45);
        frames_until_rest(&terminal, cx, 2 * FRAME_US);
        assert_eq!(
            number(&top_row_text(&terminal, cx)),
            number(&before) - 3,
            "only the glide moved the content: {before}"
        );
    }

    #[gpui::test]
    fn a_glide_to_the_live_bottom_reaches_it_while_output_arrives(cx: &mut gpui::TestAppContext) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        notch_at(&terminal, cx, 0, 6.0);
        frames_until_rest(&terminal, cx, FRAME_US);
        assert_eq!(published(&terminal, cx).display_offset, 6);
        notch_at(&terminal, cx, 10_000_000, -9.0);
        frame_at(&terminal, cx, 10_000_000 + FRAME_US);
        assert!(is_moving(&terminal, cx));
        let history = published(&terminal, cx).history;
        terminal.update(cx, |view, _| {
            view.terminal.write_output("fresh\r\n".repeat(5).as_bytes());
        });
        eventually(cx, true, |cx| {
            published(&terminal, cx).history >= history + 5
        });
        let positions = frames_until_rest(&terminal, cx, 10_000_000 + 2 * FRAME_US);
        let toward_the_bottom: Vec<f64> = positions.iter().map(|row| -row).collect();
        assert!(never_moves_down(&toward_the_bottom), "{positions:?}");
        assert_eq!(
            published(&terminal, cx).display_offset,
            0,
            "the glide follows the live bottom the output moved"
        );
        let history = published(&terminal, cx).history;
        terminal.update(cx, |view, _| {
            view.terminal.write_output("more\r\n".repeat(5).as_bytes());
        });
        eventually(cx, true, |cx| {
            published(&terminal, cx).history >= history + 5
        });
        assert_eq!(
            published(&terminal, cx).display_offset,
            0,
            "and keeps following it"
        );
    }

    #[gpui::test]
    fn a_resize_during_a_glide_clamps_the_target_and_rests_on_a_row(cx: &mut gpui::TestAppContext) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        let (above, below) = crate::terminal::ghostty_session::SMOOTH_SCROLL_OVERSCAN;
        let (above, below) = (f64::from(above), f64::from(below));
        let resize = |cx: &mut gpui::VisualTestContext, cols, rows| {
            terminal.update(cx, |view, cx| {
                view.terminal
                    .notify_window_size(TerminalWindowSize::new(cols, rows, 8, 16));
                view.apply_backend_wakeup(cx);
            });
            eventually(cx, rows, |cx| {
                terminal.read_with(cx, |view, _| {
                    view.terminal.session_backend().grid_metrics().screen_lines
                })
            });
        };
        resize(cx, 180, 46);
        let mut t_us = 0;
        for (cols, rows, up) in [(80, 40, Some(20.0)), (80, 24, None), (60, 12, Some(30.0))] {
            use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
            let lines =
                up.unwrap_or_else(|| -(published(&terminal, cx).display_offset as f32 + 3.0));
            notch_at(&terminal, cx, t_us, lines);
            frame_at(&terminal, cx, t_us + FRAME_US);
            resize(cx, cols, rows);
            let mut frame = 2;
            let mut clamped = Vec::new();
            while is_moving(&terminal, cx) {
                let now = t_us + frame * FRAME_US;
                let shown = published(&terminal, cx);
                if let Some(target) = frame_at(&terminal, cx, now) {
                    let shift = target.shift_rows(shown.history, shown.display_offset);
                    if !(-below..=above).contains(&shift) {
                        clamped.push((frame, shift));
                    }
                }
                frame += 1;
                assert!(frame < 400, "the glide never rested");
            }
            if up.is_some() {
                assert!(
                    clamped.is_empty(),
                    "{rows} rows: clamped frames {clamped:?}"
                );
            } else {
                assert!(
                    clamped.iter().all(|&(frame, _)| frame == 2) && clamped.len() <= 1,
                    "{rows} rows: only the frame where the resize moved the live bottom by more than the overscan may clamp, {clamped:?}"
                );
            }
            let rest = published(&terminal, cx);
            assert!(
                rest.display_offset <= rest.history,
                "{rows} rows: within bounds"
            );
            if up.is_none() {
                assert_eq!(
                    rest.display_offset, 0,
                    "{rows} rows: clamped to the live bottom"
                );
            } else {
                assert!(rest.display_offset > 0, "{rows} rows: in the history");
            }
            t_us += 10_000_000;
        }
    }

    #[gpui::test]
    fn a_font_change_during_a_glide_completes_it_in_rows(cx: &mut gpui::TestAppContext) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        let start = published(&terminal, cx).display_offset;
        notch_at(&terminal, cx, 0, 6.0);
        frame_at(&terminal, cx, FRAME_US);
        terminal.update(cx, |view, _| view.line_height *= 1.5);
        let positions = frames_until_rest(&terminal, cx, 2 * FRAME_US);
        assert!(never_moves_down(&positions), "{positions:?}");
        assert_eq!(published(&terminal, cx).display_offset, start + 6);
    }

    #[gpui::test]
    fn hiding_a_pane_during_a_glide_lands_it_and_requests_no_frame(cx: &mut gpui::TestAppContext) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        let pane = cx.new(|cx| crate::pane_group::PaneGroup::new(terminal.clone(), 1, cx));
        let workspaces = vec![crate::workspace::Workspace::with_id(1, "only", pane)];
        for motion in ["glide", "fling"] {
            cx.update(|_, cx| {
                crate::app::workspace_ops::sync_terminal_visibility(&workspaces, Some(0), cx);
            });
            assert!(terminal.read_with(cx, |view, _| view.is_shown()));
            let t_us = glide_then_fling(&terminal, cx, motion);
            assert!(is_moving(&terminal, cx));
            cx.update(|_, cx| {
                crate::app::workspace_ops::sync_terminal_visibility(&workspaces, None, cx);
            });
            assert!(!terminal.read_with(cx, |view, _| view.is_shown()));
            assert!(!is_moving(&terminal, cx), "{motion}: landed at once");
            for frame in 1..=30 {
                assert!(!requests_a_frame(&terminal, cx, t_us + frame * FRAME_US));
            }
            let rest = published(&terminal, cx);
            assert!(rest.display_offset > 0);
            back_to_live_bottom(&terminal, cx);
            eventually(cx, 0, |cx| published(&terminal, cx).display_offset);
        }
    }

    #[gpui::test]
    fn clearing_the_scrollback_or_resetting_during_a_glide_cancels_it_at_the_live_bottom(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        let mut t_us = 0;
        for how in [
            "clear action",
            "reset action",
            "clear output",
            "reset output",
        ] {
            terminal.update(cx, |view, _| {
                view.terminal
                    .write_output("refill\r\n".repeat(400).as_bytes());
            });
            eventually(cx, true, |cx| published(&terminal, cx).history > 100);
            use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
            notch_at(&terminal, cx, t_us, 30.0);
            frame_at(&terminal, cx, t_us + FRAME_US);
            assert!(is_moving(&terminal, cx), "{how}: gliding");
            terminal.update(cx, |view, cx| match how {
                "clear action" => view.clear_scroll_history(cx),
                "reset action" => view.reset_terminal(cx),
                "clear output" => view.terminal.write_output(b"\x1b[3J"),
                _ => view.terminal.write_output(b"\x1bc"),
            });
            eventually(cx, 0, |cx| published(&terminal, cx).history);
            let mut frame = 2;
            while is_moving(&terminal, cx) {
                frame_at(&terminal, cx, t_us + frame * FRAME_US);
                frame += 1;
                assert!(frame < 10, "{how}: the glide is cancelled, not finished");
            }
            assert_eq!(published(&terminal, cx).display_offset, 0, "{how}");
            assert!(!requests_a_frame(&terminal, cx, t_us + 20 * FRAME_US));
            t_us += 10_000_000;
        }
    }

    #[gpui::test]
    fn reduce_motion_drops_the_pixel_offset_on_the_next_frame(cx: &mut gpui::TestAppContext) {
        use gpui::TouchPhase::{Moved, Started};

        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxWayland);
        pixels_at(&terminal, cx, 0, 0.0, Started);
        pixels_at(&terminal, cx, 8_000, 1.3, Moved);
        pixels_at(&terminal, cx, 16_000, 1.3, Moved);
        let tracking = frame_at(&terminal, cx, 30_000).expect("the stroke is tracked");
        assert_ne!(tracking.rows_from_top.fract(), 0.0);
        cx.update(|_window, cx| crate::ui_primitives::set_reduce_motion(true, cx));
        let next = frame_at(&terminal, cx, 30_000 + FRAME_US);
        assert!(
            next.is_none_or(|target| target.rows_from_top.fract() == 0.0),
            "the frame after the switch paints no sub-row offset: {next:?}"
        );
        cx.update(|_window, cx| crate::ui_primitives::set_reduce_motion(false, cx));
        let after = frame_at(&terminal, cx, 30_000 + 2 * FRAME_US);
        assert!(
            after.is_none_or(|target| target.rows_from_top.fract() == 0.0),
            "turning reduce_motion off again never brings the old offset back"
        );
    }

    #[gpui::test]
    fn under_reduce_motion_a_stroke_moves_whole_rows_and_never_flings(
        cx: &mut gpui::TestAppContext,
    ) {
        use paneflow_scroll::Platform;

        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        cx.update(|_window, cx| crate::ui_primitives::set_reduce_motion(true, cx));
        for platform in [Platform::LinuxWayland, Platform::LinuxX11] {
            use_policy(&terminal, cx, platform);
            let start = published(&terminal, cx).display_offset;
            let ended = flick(&terminal, cx, 1.0);
            let positions = frames_until_rest(&terminal, cx, ended + FRAME_US);
            assert!(
                positions.iter().all(|row| row.fract() == 0.0),
                "{platform:?}: whole rows only, {positions:?}"
            );
            assert_eq!(
                published(&terminal, cx).display_offset,
                start + 8,
                "{platform:?}: no fling past what was received"
            );
            assert!(!requests_a_frame(&terminal, cx, ended + 400 * FRAME_US));
        }
        cx.update(|_window, cx| crate::ui_primitives::set_reduce_motion(false, cx));
    }

    #[gpui::test]
    fn turning_reduce_motion_off_glides_the_next_notch_without_a_restart(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        use_policy(&terminal, cx, paneflow_scroll::Platform::LinuxX11);
        cx.update(|_window, cx| crate::ui_primitives::set_reduce_motion(true, cx));
        notch_at(&terminal, cx, 0, 3.0);
        let instant = frames_until_rest(&terminal, cx, FRAME_US);
        assert!(instant.is_empty(), "{instant:?}");
        assert!(
            !requests_a_frame(&terminal, cx, 2 * FRAME_US),
            "no frame after the move"
        );
        cx.update(|_window, cx| crate::ui_primitives::set_reduce_motion(false, cx));
        notch_at(&terminal, cx, 10_000_000, 3.0);
        let glided = frames_until_rest(&terminal, cx, 10_000_000 + FRAME_US);
        assert!(glided.iter().any(|row| row.fract() != 0.0), "{glided:?}");
    }

    #[gpui::test]
    fn pty_output_reaches_the_view_through_its_event_pump_and_notifies_it(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let (terminal, _host, mut cx) =
            hosted_terminal_built_by(cx, TerminalView::pumped_display_only_for_test);
        let cx = &mut cx;
        cx.run_until_parked_with_frame();
        let probe = watch_notifications(&terminal, cx);
        let generation_before = terminal.read_with(cx, |view, _| view.terminal.output_generation);
        probe.reset();

        terminal.update(cx, |view, _| {
            view.terminal.write_output(b"paneflow output\n");
        });

        eventually(cx, true, |cx| {
            terminal.read_with(cx, |view, _| {
                view.terminal.output_generation > generation_before
            })
        });
        assert!(
            probe.hits() > 0,
            "pty output: the event pump must make the terminal view notify itself"
        );
    }

    #[gpui::test]
    fn a_mouse_selection_notifies_the_terminal_view(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        let probe = watch_notifications(&terminal, cx);
        probe.reset();

        cx.simulate_mouse_down(
            gpui::point(gpui::px(120.0), gpui::px(120.0)),
            MouseButton::Left,
            gpui::Modifiers::default(),
        );
        cx.run_until_parked_with_frame();

        assert!(
            terminal.read_with(cx, |view, _| view.selecting),
            "mouse selection: the press must arm a selection"
        );
        assert!(
            probe.hits() > 0,
            "mouse selection: the terminal view must notify itself"
        );
    }

    #[gpui::test]
    fn surface_events_follow_focus_tracking_and_paste_in_order(cx: &mut gpui::TestAppContext) {
        use paneflow_api::methods::surface::{
            FocusAction, MouseAction, MouseButton as Button, SurfaceEvent,
        };
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        focus_terminal(&terminal, cx);
        terminal.update(cx, |view, _| {
            view.terminal.write_output(b"\x1b[?1002;1004h");
        });
        eventually(cx, true, |cx| {
            terminal.read_with(cx, |view, _| {
                view.terminal
                    .session_backend()
                    .modes()
                    .contains(Modes::MOUSE_DRAG | Modes::FOCUS_IN_OUT)
            })
        });
        terminal.update(cx, |view, _| {
            view.apply_terminal_focus(true);
            view.apply_terminal_focus(false);
            view.apply_terminal_focus(true);
        });
        let at = gpui::point(gpui::px(120.), gpui::px(120.));
        let end = gpui::point(gpui::px(160.), gpui::px(120.));
        let modifiers = gpui::Modifiers {
            alt: true,
            ..Default::default()
        };
        cx.simulate_mouse_down(at, MouseButton::Left, modifiers);
        cx.simulate_mouse_down(at, MouseButton::Right, modifiers);
        cx.simulate_mouse_move(end, Some(MouseButton::Left), modifiers);
        cx.simulate_mouse_up(end, MouseButton::Right, modifiers);
        cx.simulate_mouse_up(end, MouseButton::Left, modifiers);
        cx.platform().write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string("hello".to_owned()),
        );
        cx.dispatch_action(crate::TerminalPaste);
        cx.run_until_parked_with_frame();
        scroll_at(
            &terminal,
            cx,
            0,
            gpui::ScrollDelta::Lines(gpui::point(-2.0, 3.0)),
            gpui::TouchPhase::Moved,
        );
        terminal.read_with(cx, |view, _| {
            let params = view.terminal.pending_surface_events();
            assert!(params.iter().all(|p| p.workspace_id == 1 && p.surface_id == view.surface_id()));
            let events = params.into_iter().map(|p| p.event).collect::<Vec<_>>();
            assert!(matches!(
                events.as_slice(),
                [
                    SurfaceEvent::Focus { action: FocusAction::Out },
                    SurfaceEvent::Focus { action: FocusAction::In },
                    SurfaceEvent::Mouse {
                        action: MouseAction::Press, button: Button::Left, x_px, y_px, mods,
                        buttons: Some(pressed), ..
                    },
                    SurfaceEvent::Mouse {
                        action: MouseAction::Press, button: Button::Right,
                        buttons: Some(both), ..
                    },
                    SurfaceEvent::Mouse {
                        action: MouseAction::Motion, button: Button::Left, x_px: end_x,
                        buttons: Some(dragged), ..
                    },
                    SurfaceEvent::Mouse {
                        action: MouseAction::Release, button: Button::Right, ..
                    },
                    SurfaceEvent::Mouse {
                        action: MouseAction::Release, button: Button::Left,
                        buttons: Some(released), ..
                    },
                    SurfaceEvent::Paste { text, .. },
                    SurfaceEvent::Wheel { delta_x: -2.0, delta_y: 3.0, .. },
                ] if *x_px > 0.0 && *y_px > 0.0 && end_x > x_px && mods == "alt" && text == "hello"
                    && *pressed == [Button::Left] && *both == [Button::Left, Button::Right]
                    && dragged == both && released.is_empty()
            ), "{events:?}");
        });
    }

    #[gpui::test]
    fn a_drag_without_tracking_stays_in_the_replica(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = terminal_printing(cx, "ready\r\n");
        let cx = &mut cx;
        drawn_row(&terminal, cx, "ready");
        let before = terminal.read_with(cx, |view, _| view.terminal.pending_surface_events());
        let start = gpui::point(gpui::px(120.), gpui::px(120.));
        let end = gpui::point(gpui::px(220.), gpui::px(120.));
        let modifiers = gpui::Modifiers::default();
        cx.simulate_mouse_down(start, MouseButton::Left, modifiers);
        cx.simulate_mouse_move(end, Some(MouseButton::Left), modifiers);
        cx.simulate_mouse_up(end, MouseButton::Left, modifiers);
        cx.run_until_parked_with_frame();
        terminal.read_with(cx, |view, _| {
            assert_eq!(view.terminal.pending_surface_events(), before);
            assert!(view.terminal.session_backend().has_selection());
        });
    }

    #[gpui::test]
    fn multiline_paste_without_confirmation_requires_live_brackets(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        focus_terminal(&terminal, cx);
        terminal.update(cx, |view, _| view.terminal.write_output(b"\x1b[?2004h"));
        eventually(cx, true, |cx| {
            terminal.read_with(cx, |view, _| view.bracketed_paste_enabled())
        });
        cx.platform().write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string("one\ntwo".to_owned()),
        );
        cx.dispatch_action(crate::TerminalPaste);
        cx.run_until_parked_with_frame();
        terminal.read_with(cx, |view, _| {
            let params = view.terminal.pending_surface_events();
            let wire = serde_json::json!(params.last().unwrap());
            assert_eq!(
                wire["event"]["payload"]["require_bracketed"], true,
                "{wire}"
            );
        });
    }

    fn pastes_after(
        text: &str,
        answer: Option<&str>,
        cx: &mut gpui::TestAppContext,
    ) -> (Vec<(String, bool)>, bool) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        focus_terminal(&terminal, cx);
        cx.platform().write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string(text.to_owned()),
        );
        cx.dispatch_action(crate::TerminalPaste);
        let prompted = cx.platform().has_pending_prompt();
        if let Some(answer) = answer {
            cx.platform().simulate_prompt_answer(answer);
        }
        cx.run_until_parked_with_frame();
        (
            terminal.read_with(cx, |view, _| view.terminal.queued_pastes()),
            prompted,
        )
    }

    fn paste_from_the_system(text: &str, cx: &mut gpui::VisualTestContext) {
        let mut window = cx.platform_window();
        let mut handler = gpui::PlatformWindow::take_input_handler(&mut window)
            .expect("the focused terminal takes text");
        handler.paste(ClipboardItem::new_string(text.to_owned()));
        gpui::PlatformWindow::set_input_handler(&mut window, handler);
        cx.run_until_parked_with_frame();
    }

    #[gpui::test]
    fn a_multiline_paste_from_the_system_asks_before_it_is_sent(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        focus_terminal(&terminal, cx);
        cx.run_until_parked_with_frame();
        paste_from_the_system("echo one\necho two", cx);
        assert!(cx.platform().has_pending_prompt());
        let queued = |cx: &mut gpui::VisualTestContext| {
            terminal.read_with(cx, |view, _| view.terminal.queued_pastes())
        };
        assert!(queued(cx).is_empty());
        cx.platform().simulate_prompt_answer("Paste");
        cx.run_until_parked_with_frame();
        assert_eq!(queued(cx), [("echo one\necho two".to_owned(), true)]);
    }

    #[gpui::test]
    fn a_paste_from_the_system_sends_nothing_while_the_window_ignores_text(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        focus_terminal(&terminal, cx);
        cx.run_until_parked_with_frame();
        let window = cx.update(|window, _| window.window_handle().window_id());
        for (ignored, sent) in [(true, 0), (false, 1)] {
            cx.update(|_, cx| crate::app::key_modes::ignore_text(window, ignored, cx));
            paste_from_the_system("echo hello", cx);
            terminal.read_with(cx, |view, _| {
                assert_eq!(view.terminal.queued_pastes().len(), sent);
            });
        }
    }

    #[gpui::test]
    fn a_multiline_paste_without_bracketed_paste_asks_and_cancel_sends_nothing(
        cx: &mut gpui::TestAppContext,
    ) {
        let (queued, prompted) = pastes_after("echo one\necho two\n", Some("Cancel"), cx);
        assert!(prompted, "a multi-line paste asks for confirmation");
        assert!(queued.is_empty(), "{queued:?}");
    }

    #[gpui::test]
    fn a_confirmed_multiline_paste_is_sent_once(cx: &mut gpui::TestAppContext) {
        let (queued, prompted) = pastes_after("echo one\r\necho two", Some("Paste"), cx);
        assert!(prompted);
        assert_eq!(queued, vec![("echo one\necho two".to_owned(), true)]);
    }

    #[gpui::test]
    fn a_single_line_paste_never_asks(cx: &mut gpui::TestAppContext) {
        let (queued, prompted) = pastes_after("echo hello", None, cx);
        assert!(
            !prompted,
            "a single-line paste is sent without confirmation"
        );
        assert_eq!(queued, vec![("echo hello".to_owned(), false)]);
    }

    #[gpui::test]
    fn an_image_only_clipboard_pastes_the_path_of_a_png_copy(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        focus_terminal(&terminal, cx);
        let dir = tempfile::tempdir().expect("tempdir");
        let stored_in = dir.path().to_path_buf();
        terminal.update(cx, |view, _| view.clipboard_image_dir = Some(stored_in));
        let mut bmp = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 2)
            .write_to(&mut bmp, image::ImageFormat::Bmp)
            .expect("encode the fixture");
        let copied = gpui::Image::from_bytes(gpui::ImageFormat::BMP, bmp.into_inner());
        cx.platform().write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_image(&copied),
        );

        cx.dispatch_action(crate::TerminalPaste);
        cx.run_until_parked_with_frame();

        let file_name = format!("{:016x}.png", copied.id);
        let queued = terminal.read_with(cx, |view, _| view.terminal.queued_pastes());
        assert!(
            matches!(queued.as_slice(), [(text, false)] if text.contains(&file_name)),
            "one paste of the stored PNG path, got {queued:?}"
        );
        let stored = std::fs::read(dir.path().join(&file_name)).expect("the PNG copy exists");
        assert!(stored.starts_with(b"\x89PNG"));
    }

    #[gpui::test]
    fn terminal_shortcuts_stay_active_while_the_search_field_has_focus(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        cx.update(|_window, cx| {
            cx.bind_keys([gpui::KeyBinding::new(
                "ctrl-shift-f",
                crate::ToggleSearch,
                Some("Terminal"),
            )]);
        });
        focus_terminal(&terminal, cx);

        cx.simulate_keystrokes("ctrl-shift-f");
        let search_focused = cx.update(|window, cx| {
            let view = terminal.read(cx);
            view.search_active && view.search_input.read(cx).focus_handle.is_focused(window)
        });
        assert!(
            search_focused,
            "the shortcut opens and focuses the search field"
        );

        focus_terminal(&terminal, cx);
        cx.simulate_keystrokes("ctrl-shift-f");
        assert!(
            cx.update(|window, cx| {
                let view = terminal.read(cx);
                view.search_active && view.search_input.read(cx).focus_handle.is_focused(window)
            }),
            "the shortcut goes back to the open field instead of closing it"
        );
    }

    fn type_in_the_find_field(
        terminal: &Entity<TerminalView>,
        text: &str,
        cx: &mut gpui::VisualTestContext,
    ) {
        cx.dispatch_action(crate::ToggleSearch);
        cx.simulate_input(text);
        eventually(cx, true, |cx| {
            cx.update(|window, cx| window.draw(cx));
            terminal.read_with(cx, |view, _| {
                view.search_native_snapshot
                    .as_ref()
                    .is_some_and(|state| state.query == view.search_query && state.complete)
            })
        });
    }

    #[gpui::test]
    fn the_find_text_survives_closing_and_closing_keeps_the_viewport(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, mut cx) = scrolled_history_terminal(cx);
        let cx = &mut cx;
        terminal.update(cx, |view, _| {
            view.terminal.write_output(b"needle\r\n");
            view.terminal
                .write_output("after\r\n".repeat(400).as_bytes());
        });
        eventually(cx, true, |cx| published(&terminal, cx).history > 250);
        focus_terminal(&terminal, cx);
        type_in_the_find_field(&terminal, "needle", cx);
        eventually(cx, true, |cx| published(&terminal, cx).display_offset > 100);
        assert_eq!(
            terminal.read_with(cx, |view, _| view.search_count_text()),
            Some("1/1".to_owned())
        );
        let found_at = published(&terminal, cx).display_offset;

        cx.dispatch_action(crate::DismissSearch);
        cx.run_until_parked_with_frame();
        assert_eq!(published(&terminal, cx).display_offset, found_at);
        assert!(cx.update(|window, cx| {
            let view = terminal.read(cx);
            !view.search_active && view.focus_handle.is_focused(window)
        }));

        back_to_live_bottom(&terminal, cx);
        eventually(cx, 0, |cx| published(&terminal, cx).display_offset);
        cx.dispatch_action(crate::ToggleSearch);
        eventually(cx, Some("1/1".to_owned()), |cx| {
            cx.update(|window, cx| window.draw(cx));
            terminal.read_with(cx, |view, _| view.search_count_text())
        });
        assert_eq!(
            terminal.read_with(cx, |view, cx| view.search_input.read(cx).value()),
            "needle"
        );
        assert_eq!(
            published(&terminal, cx).display_offset,
            0,
            "opening the bar again does not move the terminal"
        );
    }

    #[gpui::test]
    fn an_open_find_bar_leaves_the_keyboard_to_a_focused_terminal(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        cx.update(|_window, cx| {
            cx.bind_keys([gpui::KeyBinding::new(
                "enter",
                crate::SearchPrev,
                Some("SearchField"),
            )]);
        });
        focus_terminal(&terminal, cx);
        type_in_the_find_field(&terminal, "nothing-has-this", cx);
        assert_eq!(
            terminal.read_with(cx, |view, _| view.search_count_text()),
            Some("0/0".to_owned())
        );
        let in_field = cx.update(|window, _| window.context_stack());
        assert!(
            in_field
                .iter()
                .any(|context| context.contains("SearchField"))
        );

        focus_terminal(&terminal, cx);
        cx.update(|window, cx| window.draw(cx));
        let in_terminal = cx.update(|window, _| window.context_stack());
        assert!(terminal.read_with(cx, |view, _| view.search_active));
        assert!(in_terminal.iter().any(|context| context.contains("Search")));
        assert!(
            !in_terminal
                .iter()
                .any(|context| context.contains("SearchField")),
            "Enter belongs to the shell again"
        );
    }

    #[gpui::test]
    fn a_find_text_dims_the_terminal_until_the_bar_closes(cx: &mut gpui::TestAppContext) {
        use crate::terminal::element::{PaintStep, take_paint_steps};
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        let dimmed = |cx: &mut gpui::VisualTestContext| {
            terminal.update(cx, |_, cx| cx.notify());
            take_paint_steps();
            cx.update(|window, cx| window.draw(cx));
            let steps = take_paint_steps();
            let at = |step| steps.iter().rposition(|painted| *painted == step);
            assert!(at(PaintStep::Glyphs).is_some());
            at(PaintStep::SearchDim) > at(PaintStep::Glyphs)
        };
        focus_terminal(&terminal, cx);
        cx.dispatch_action(crate::ToggleSearch);
        assert!(!dimmed(cx), "an empty field leaves the terminal as it is");
        cx.simulate_input("z");
        assert!(dimmed(cx), "one letter dims it, even without a match");
        cx.dispatch_action(crate::DismissSearch);
        assert!(!dimmed(cx));
    }

    #[gpui::test]
    fn the_find_bar_moves_to_the_terminal_that_takes_the_focus(cx: &mut gpui::TestAppContext) {
        let (first, _first_host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        focus_terminal(&first, cx);
        type_in_the_find_field(&first, "needle", cx);

        let (second, _second_host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        assert!(!second.read_with(cx, |view, _| view.search_active));
        focus_terminal(&second, cx);
        cx.update(|window, cx| window.draw(cx));
        cx.run_until_parked_with_frame();

        assert!(!first.read_with(cx, |view, _| view.search_active));
        assert!(cx.update(|window, cx| {
            let view = second.read(cx);
            view.search_active
                && view.search_input.read(cx).value() == "needle"
                && view.focus_handle.is_focused(window)
        }));
    }

    #[gpui::test]
    fn edit_paste_and_copy_with_the_search_field_focused_act_on_the_field(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        focus_terminal(&terminal, cx);
        cx.dispatch_action(crate::ToggleSearch);
        cx.platform().write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string("needle".to_owned()),
        );

        cx.dispatch_action(crate::TerminalPaste);
        assert_eq!(
            terminal.read_with(cx, |view, cx| view.search_input.read(cx).value()),
            "needle"
        );

        cx.platform().write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string("untouched".to_owned()),
        );
        cx.dispatch_action(crate::TerminalCopy);
        assert_eq!(
            cx.platform()
                .read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|item| item.text()),
            Some("untouched".to_owned()),
            "copy without a field selection leaves the clipboard alone"
        );
    }

    #[gpui::test]
    fn a_key_that_reveals_the_cursor_notifies_the_terminal_view(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        focus_terminal(&terminal, cx);
        terminal.update(cx, |view, _cx| view.cursor_visible = false);
        let probe = watch_notifications(&terminal, cx);
        probe.reset();

        cx.simulate_keystrokes("shift");

        assert!(terminal.read_with(cx, |view, _| view.cursor_visible));
        assert!(
            probe.hits() > 0,
            "revealing the cursor must repaint the terminal view"
        );
    }

    fn record_events(
        view: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
    ) -> (
        std::rc::Rc<std::cell::RefCell<Vec<String>>>,
        gpui::Subscription,
    ) {
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = events.clone();
        let subscription = cx.update(|_window, cx| {
            cx.subscribe(view, move |_view, event: &TerminalEvent, _cx| {
                let label = match event {
                    TerminalEvent::Notice(message) => format!("notice:{message}"),
                    TerminalEvent::SelectionCopied => "copied".to_owned(),
                    TerminalEvent::OpenCodePath {
                        path, alternate, ..
                    } => {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        if *alternate {
                            format!("open-alternate:{name}")
                        } else {
                            format!("open:{name}")
                        }
                    }
                    TerminalEvent::PickCodePath { query, .. } => format!("pick:{query}"),
                    TerminalEvent::TreeFileDropped { path, root, .. } => {
                        format!("dropped:{}:{}", root.display(), path.display())
                    }
                    _ => return,
                };
                sink.borrow_mut().push(label);
            })
        });
        (events, subscription)
    }

    fn settle_until(
        cx: &mut gpui::VisualTestContext,
        what: &str,
        mut done: impl FnMut(&mut gpui::VisualTestContext) -> bool,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        loop {
            cx.run_until_parked_with_frame();
            cx.update(|window, cx| {
                window.draw(cx);
                window.run_next_frame_callbacks(cx);
            });
            if done(cx) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    static HOVER_RESOLVER_RELEASED: std::sync::Mutex<bool> = std::sync::Mutex::new(false);
    static HOVER_RESOLVER_RELEASE: std::sync::Condvar = std::sync::Condvar::new();
    static HOVER_RESOLVER_RETURNED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    fn resolve_once_released(
        _line_text: &str,
        line: Line,
        _char_to_column: &[usize],
        _cwd: Option<&std::path::Path>,
    ) -> Vec<HyperlinkZone> {
        let released = HOVER_RESOLVER_RELEASED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        drop(
            HOVER_RESOLVER_RELEASE
                .wait_timeout_while(released, std::time::Duration::from_secs(30), |released| {
                    !*released
                })
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        HOVER_RESOLVER_RETURNED.store(true, std::sync::atomic::Ordering::SeqCst);
        vec![code_path_zone(line)]
    }

    fn release_the_hover_resolver() {
        *HOVER_RESOLVER_RELEASED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        HOVER_RESOLVER_RELEASE.notify_all();
    }

    fn resolve_immediately(
        _line_text: &str,
        line: Line,
        _char_to_column: &[usize],
        _cwd: Option<&std::path::Path>,
    ) -> Vec<HyperlinkZone> {
        vec![code_path_zone(line)]
    }

    fn code_path_zone(line: Line) -> HyperlinkZone {
        HyperlinkZone {
            uri: resolved_stub_path().to_string_lossy().into_owned(),
            start: Point::new(line.0, 0),
            end: Point::new(line.0, 40),
            is_openable: true,
            source: crate::terminal::types::HyperlinkSource::CodePath,
            line: None,
            col: None,
        }
    }

    fn resolved_stub_path() -> std::path::PathBuf {
        std::env::temp_dir()
            .join("paneflow-link-stub")
            .join("main.rs")
    }

    fn resolve_ambiguously(
        _line_text: &str,
        line: Line,
        _char_to_column: &[usize],
        _cwd: Option<&std::path::Path>,
    ) -> Vec<HyperlinkZone> {
        vec![HyperlinkZone {
            uri: "src/main.rs".to_owned(),
            ..code_path_zone(line)
        }]
    }

    fn link_test_terminal(
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<TerminalView>,
        Entity<TerminalHost>,
        gpui::VisualTestContext,
    ) {
        let (terminal, host, mut cx) = hosted_terminal(cx);
        focus_terminal(&terminal, &mut cx);
        terminal.update(&mut cx, |view, _cx| {
            view.hover_link_resolver = resolve_immediately;
            view.terminal
                .write_output(b"see src/main.rs:12 for the details of this failure\r\n");
        });
        settle_until(&mut cx, "the output", |cx| {
            terminal.read_with(cx, |view, _| {
                view.terminal
                    .session_backend()
                    .line_text_at(Point::new(0, 0))
                    .is_some_and(|line| line.text.contains("main.rs"))
            })
        });
        (terminal, host, cx)
    }

    fn click_link(
        terminal: &Entity<TerminalView>,
        modifiers: gpui::Modifiers,
        cx: &mut gpui::VisualTestContext,
    ) {
        let (cell_width, line_height) = terminal.read_with(cx, |view, _| {
            (view.cell_width.as_f32(), view.line_height.as_f32())
        });
        let origin = terminal.read_with(cx, |view, _| {
            *view
                .element_origin
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        });
        let at = gpui::point(
            origin.x + gpui::px(3.5 * cell_width),
            origin.y + gpui::px(0.5 * line_height),
        );
        cx.simulate_mouse_move(at, None, modifiers);
        settle_until(cx, "the hovered link", |cx| {
            terminal.read_with(cx, |view, _| view.ctrl_hovered_link.is_some())
        });
        cx.simulate_mouse_down(at, MouseButton::Left, modifiers);
        cx.simulate_mouse_up(at, MouseButton::Left, modifiers);
        cx.run_until_parked_with_frame();
    }

    #[gpui::test]
    fn a_plain_link_click_asks_for_the_default_target_and_shift_for_the_other(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, _host, mut cx) = link_test_terminal(cx);
        let cx = &mut cx;
        let (events, _subscription) = record_events(&terminal, cx);
        click_link(&terminal, link_modifiers(), cx);
        assert_eq!(*events.borrow(), vec!["open:main.rs".to_owned()]);

        events.borrow_mut().clear();
        click_link(
            &terminal,
            gpui::Modifiers {
                shift: true,
                ..link_modifiers()
            },
            cx,
        );
        assert_eq!(*events.borrow(), vec!["open-alternate:main.rs".to_owned()]);
    }

    #[cfg(windows)]
    #[gpui::test]
    fn hovering_and_clicking_a_local_path_never_visits_the_share_it_hides(
        cx: &mut gpui::TestAppContext,
    ) {
        let planted = paneflow_git::fixture::LinkToAShare::planted();
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        focus_terminal(&terminal, cx);
        for name in ["code.rs", "notes.md"] {
            let link = planted.at(name);
            let shown = link.display().to_string();
            let columns: Vec<usize> = (0..shown.chars().count()).collect();
            let visits = planted.share.visits_during(|| {
                drop(resolve_hover_links(&shown, Line(0), &columns, None));
            });
            assert_eq!(visits, 0, "looking for links in {shown}");
            terminal.update(cx, |view, _cx| {
                view.terminal
                    .write_output(format!("\x1b[2J\x1b[H{shown}\r\n").as_bytes());
            });
            settle_until(cx, "the output", |cx| {
                terminal.read_with(cx, |view, _| {
                    view.terminal
                        .session_backend()
                        .line_text_at(Point::new(0, 0))
                        .is_some_and(|line| line.text.contains(name))
                })
            });
            let clicked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let sink = clicked.clone();
            let _subscription = cx.update(|_window, cx| {
                cx.subscribe(&terminal, move |_, event: &TerminalEvent, _| {
                    if let TerminalEvent::OpenCodePath { path, .. }
                    | TerminalEvent::OpenMarkdownPath(path) = event
                    {
                        sink.borrow_mut().push(path.clone());
                    }
                })
            });
            let visits = planted
                .share
                .visits_during(|| click_link(&terminal, link_modifiers(), cx));
            assert_eq!((visits, clicked.take()), (0, vec![link]));
        }
    }

    #[gpui::test]
    fn a_path_shown_by_another_host_is_never_looked_for_on_this_one(cx: &mut gpui::TestAppContext) {
        fn look_here(
            _line_text: &str,
            _line: Line,
            _char_to_column: &[usize],
            _cwd: Option<&std::path::Path>,
        ) -> Vec<HyperlinkZone> {
            panic!("a path of another host was looked for here");
        }
        let there = paneflow_config::schema::SurfaceDefinition {
            host: Some("host:lab".to_owned()),
            ..Default::default()
        };
        assert!(SurfaceStart::from(&there).on_another_host);
        let (terminal, _host, mut cx) = link_test_terminal(cx);
        let cx = &mut cx;
        terminal.update(cx, |view, _cx| {
            view.terminal.on_another_host = true;
            view.hover_link_resolver = look_here;
            view.hover_link_cache = None;
        });
        terminal.update(cx, |view, cx| {
            view.link_modifier_held = true;
            view.resolve_links_at_hover(Point::new(0, 5), cx);
        });
        cx.run_until_parked_with_frame();
        terminal.update_in(cx, |view, window, cx| {
            view.open_path_picker(window, cx);
            assert!(view.path_picker.is_none());
            assert!(view.ctrl_hovered_link.is_none());
        });
    }

    #[gpui::test]
    fn a_path_with_several_candidates_asks_for_the_file_picker(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = link_test_terminal(cx);
        let cx = &mut cx;
        terminal.update(cx, |view, _cx| {
            view.hover_link_resolver = resolve_ambiguously;
            view.hover_link_cache = None;
        });
        let (events, _subscription) = record_events(&terminal, cx);
        click_link(&terminal, link_modifiers(), cx);
        assert_eq!(*events.borrow(), vec!["pick:src/main.rs".to_owned()]);
    }

    #[gpui::test]
    fn a_tree_file_dropped_on_a_live_terminal_is_reported_and_an_ended_one_ignores_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        let (events, _subscription) = record_events(&terminal, cx);
        let drag = crate::app::drag::FileTreeDrag {
            path: std::path::PathBuf::from("/w/src/main.rs"),
            root: std::path::PathBuf::from("/w"),
            label: "main.rs".into(),
            icon: None,
        };
        cx.update(|window, cx| {
            window.draw(cx);
        });
        assert!(cx.debug_bounds("terminal-tree-drop").is_some());
        terminal.update_in(cx, |view, window, cx| {
            assert!(view.accepts_prefill());
            view.handle_tree_drop(&drag, window, cx);
        });
        cx.run_until_parked_with_frame();
        assert_eq!(
            *events.borrow(),
            vec!["dropped:/w:/w/src/main.rs".to_owned()]
        );

        events.borrow_mut().clear();
        terminal.update_in(cx, |view, window, cx| {
            view.terminal.exited = Some(0);
            assert!(!view.accepts_prefill());
            view.handle_tree_drop(&drag, window, cx);
            assert_eq!(
                view.prefill("@src/main.rs ", |_, _, _| {}, window, cx),
                Err(INPUT_REJECTED)
            );
            cx.notify();
        });
        cx.run_until_parked_with_frame();
        cx.update(|window, cx| {
            window.draw(cx);
        });
        assert!(events.borrow().is_empty());
        assert!(cx.debug_bounds("terminal-tree-drop").is_none());
    }

    #[gpui::test]
    fn a_confirmed_multiline_prefill_settles_after_the_terminal_is_released(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        let settled = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        for answer in ["Paste", "Cancel"] {
            let seen = settled.clone();
            let reader = terminal.downgrade();
            let started = terminal.update_in(cx, |view, window, cx| {
                view.prefill(
                    "src/main.rs:5-7\n\nrename these",
                    move |outcome, _window, cx| {
                        let live = reader
                            .upgrade()
                            .is_some_and(|terminal| terminal.read(cx).accepts_prefill());
                        seen.borrow_mut().push((outcome, live));
                    },
                    window,
                    cx,
                )
            });
            assert_eq!(started, Ok(crate::terminal::Prefill::Confirming));
            assert!(cx.platform().has_pending_prompt());
            cx.platform().simulate_prompt_answer(answer);
            cx.run_until_parked_with_frame();
        }
        assert_eq!(
            *settled.borrow(),
            vec![
                (Ok(()), true),
                (Err(crate::terminal::input::PREFILL_CANCELLED), true)
            ]
        );
    }

    #[gpui::test]
    fn a_link_hovered_after_scrolling_back_fifty_lines_is_read_from_the_displayed_line(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        focus_terminal(&terminal, cx);
        terminal.update(cx, |view, _cx| {
            let lines: String = (0..200)
                .map(|index| format!("n{index:03} https://example.com/n{index:03}\r\n"))
                .collect();
            view.terminal.write_output(lines.as_bytes());
        });
        settle_until(cx, "the output", |cx| {
            terminal.read_with(cx, |view, _| {
                view.terminal
                    .session_backend()
                    .grid_metrics()
                    .topmost_line
                    .0
                    < -100
            })
        });
        terminal.update(cx, |view, _cx| {
            view.terminal.session_backend().scroll_delta(50);
        });
        settle_until(cx, "the scroll", |cx| {
            terminal.read_with(cx, |view, _| {
                view.terminal
                    .session_backend()
                    .grid_metrics()
                    .display_offset
                    == 50
            })
        });

        cx.simulate_mouse_move(
            gpui::point(gpui::px(120.0), gpui::px(120.0)),
            None,
            link_modifiers(),
        );
        settle_until(cx, "the hovered link", |cx| {
            terminal.read_with(cx, |view, _| view.ctrl_hovered_link.is_some())
        });

        let (hovered, link, metrics) = terminal.read_with(cx, |view, _| {
            (
                view.hovered_cell.expect("a hovered cell"),
                view.ctrl_hovered_link.clone().expect("a hovered link"),
                view.terminal.session_backend().grid_metrics(),
            )
        });
        assert_eq!(metrics.display_offset, 50);
        let viewport_row = hovered.line.0 + 50;
        let bottom_line = 199 - (i32::try_from(metrics.screen_lines).unwrap() - 2);
        let displayed = bottom_line - 50 + viewport_row;
        assert_eq!(link.uri, format!("https://example.com/n{displayed:03}"));
        assert_eq!(link.start.line, hovered.line);
    }

    #[gpui::test]
    fn a_hover_path_resolver_that_blocks_never_stalls_a_frame(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        terminal.update(cx, |view, _cx| {
            view.terminal
                .write_output(b"see src/main.rs:12 for details\r\n");
        });
        settle_until(cx, "the output", |cx| {
            terminal.read_with(cx, |view, _| {
                view.terminal
                    .session_backend()
                    .line_text_at(Point::new(0, 0))
                    .is_some_and(|line| line.text.contains("main.rs"))
            })
        });
        let hovered = Point::new(0, 6);
        let moved = Point::new(1, 6);

        terminal.update(cx, |view, cx| {
            view.hover_link_resolver = resolve_once_released;
            view.link_modifier_held = true;
            view.hovered_cell = Some(hovered);
            view.resolve_links_at_hover(hovered, cx);
        });
        cx.update(|window, cx| {
            window.draw(cx);
            window.run_next_frame_callbacks(cx);
        });
        assert!(
            !HOVER_RESOLVER_RETURNED.load(std::sync::atomic::Ordering::SeqCst),
            "hover and frame waited for the blocked resolver"
        );

        terminal.update(cx, |view, _cx| view.hovered_cell = Some(moved));
        release_the_hover_resolver();
        cx.run_until_parked_with_frame();
        assert!(
            terminal.read_with(cx, |view, _| view.ctrl_hovered_link.is_none()),
            "a result for a cell the pointer left is never applied"
        );

        terminal.update(cx, |view, cx| {
            view.hover_link_cache = None;
            view.hover_link_resolver = resolve_immediately;
            view.hovered_cell = Some(hovered);
            view.resolve_links_at_hover(hovered, cx);
        });
        cx.run_until_parked_with_frame();
        assert_eq!(
            terminal.read_with(cx, |view, _| view
                .ctrl_hovered_link
                .clone()
                .map(|link| link.uri)),
            Some(resolved_stub_path().to_string_lossy().into_owned())
        );
    }

    #[gpui::test]
    fn a_drag_started_on_a_link_selects_text_and_never_opens_the_link(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        focus_terminal(&terminal, cx);
        terminal.update(cx, |view, _cx| {
            view.hover_link_resolver = resolve_immediately;
            view.terminal
                .write_output(b"see src/main.rs:12 for the details of this failure\r\n");
        });
        settle_until(cx, "the output", |cx| {
            terminal.read_with(cx, |view, _| {
                view.terminal
                    .session_backend()
                    .line_text_at(Point::new(0, 0))
                    .is_some_and(|line| line.text.contains("main.rs"))
            })
        });
        let (events, _subscription) = record_events(&terminal, cx);
        let (cell_width, line_height) = terminal.read_with(cx, |view, _| {
            (view.cell_width.as_f32(), view.line_height.as_f32())
        });
        let origin = terminal.read_with(cx, |view, _| {
            *view
                .element_origin
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        });
        let at_column = |column: f32| {
            gpui::point(
                origin.x + gpui::px((column + 0.5) * cell_width),
                origin.y + gpui::px(0.5 * line_height),
            )
        };

        cx.simulate_mouse_move(at_column(2.0), None, link_modifiers());
        settle_until(cx, "the hovered link", |cx| {
            terminal.read_with(cx, |view, _| view.ctrl_hovered_link.is_some())
        });
        cx.simulate_mouse_down(at_column(2.0), MouseButton::Left, link_modifiers());
        cx.simulate_mouse_move(at_column(20.0), Some(MouseButton::Left), link_modifiers());
        cx.simulate_mouse_up(at_column(20.0), MouseButton::Left, link_modifiers());
        settle_until(cx, "the copied selection", |_cx| {
            events.borrow().iter().any(|event| event == "copied")
        });
        assert!(
            !events
                .borrow()
                .iter()
                .any(|event| event.starts_with("open:")),
            "{:?}",
            events.borrow()
        );

        events.borrow_mut().clear();
        cx.simulate_mouse_move(at_column(3.0), None, link_modifiers());
        settle_until(cx, "the hovered link", |cx| {
            terminal.read_with(cx, |view, _| view.ctrl_hovered_link.is_some())
        });
        cx.simulate_mouse_down(at_column(3.0), MouseButton::Left, link_modifiers());
        cx.simulate_mouse_up(at_column(3.0), MouseButton::Left, link_modifiers());
        cx.run_until_parked_with_frame();
        assert_eq!(*events.borrow(), vec!["open:main.rs".to_owned()]);
    }

    #[gpui::test]
    fn a_copy_over_the_selection_limit_shows_a_notice_and_keeps_the_selection(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        focus_terminal(&terminal, cx);
        let row = "\u{20ac}".repeat(79);
        terminal.update(cx, |view, _cx| {
            let text: String = (0..3_000).map(|_| format!("{row}\r\n")).collect();
            view.terminal.write_output(text.as_bytes());
        });
        settle_until(cx, "the output", |cx| {
            terminal.read_with(cx, |view, _| {
                view.terminal
                    .session_backend()
                    .grid_metrics()
                    .topmost_line
                    .0
                    < -2_500
            })
        });
        let (events, _subscription) = record_events(&terminal, cx);
        terminal.update(cx, |view, _cx| {
            let backend = view.terminal.session_backend();
            let _ = backend.scroll_to_viewport_row(0);
        });
        let top = |view: &TerminalView| view.terminal.session_backend().grid_metrics().topmost_line;
        settle_until(cx, "the top of the history", |cx| {
            terminal.read_with(cx, |view, _| {
                let offset = view
                    .terminal
                    .session_backend()
                    .grid_metrics()
                    .display_offset;
                top(view).0 == -(offset as i32)
            })
        });
        terminal.update(cx, |view, _cx| {
            let backend = view.terminal.session_backend();
            let geometry =
                backend.selection_geometry(view.cell_width.as_f32(), view.line_height.as_f32());
            backend.press_selection(
                crate::terminal::types::SelectionKind::Simple,
                geometry.pointer_at((0.0, 0.0)),
                backend.published_rows().cell_at(top(view).0, 0),
            );
            backend.scroll_to_bottom();
        });
        settle_until(cx, "the bottom of the history", |cx| {
            terminal.read_with(cx, |view, _| {
                view.terminal
                    .session_backend()
                    .grid_metrics()
                    .display_offset
                    == 0
            })
        });
        terminal.update(cx, |view, _cx| {
            let backend = view.terminal.session_backend();
            let bottom = backend.grid_metrics().bottommost_line.0;
            let geometry =
                backend.selection_geometry(view.cell_width.as_f32(), view.line_height.as_f32());
            let bottom_right = (
                (geometry.columns as f32 - 0.1) * geometry.cell_width,
                geometry.height() - geometry.line_height / 2.0,
            );
            backend.drag_selection(
                geometry.pointer_at(bottom_right),
                geometry,
                false,
                backend
                    .published_rows()
                    .cell_at(bottom, geometry.columns - 1),
            );
        });
        settle_until(cx, "the selection", |cx| {
            terminal.read_with(cx, |view, _| {
                view.terminal.session_backend().selection_range().is_some()
            })
        });

        let release = gpui::MouseUpEvent {
            button: MouseButton::Left,
            position: gpui::point(gpui::px(-10.0), gpui::px(-10.0)),
            modifiers: gpui::Modifiers::default(),
            click_count: 1,
        };
        let started = std::time::Instant::now();
        cx.update(|window, cx| {
            terminal.update(cx, |view, cx| view.handle_mouse_up(&release, window, cx));
        });
        let dispatch = started.elapsed();
        assert!(
            events.borrow().is_empty(),
            "the copy runs off the UI thread"
        );
        assert!(
            dispatch < std::time::Duration::from_millis(50),
            "mouse-up took {dispatch:?}"
        );

        cx.run_until_parked_with_frame();
        assert_eq!(
            *events.borrow(),
            vec![format!(
                "notice:{}",
                crate::terminal::input::selection_too_large_notice(400_000)
            )]
        );
        assert!(
            terminal.read_with(cx, |view, _| {
                view.terminal.session_backend().selection_range().is_some()
            }),
            "a refused copy keeps the selection"
        );

        cx.platform().write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string("kept".to_owned()),
        );
        events.borrow_mut().clear();
        cx.dispatch_action(crate::TerminalCopy);
        assert_eq!(
            *events.borrow(),
            vec![format!(
                "notice:{}",
                crate::terminal::input::selection_too_large_notice(400_000)
            )],
            "the copy key reports the limit too"
        );
        assert_eq!(
            cx.platform()
                .read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|item| item.text()),
            Some("kept".to_owned())
        );
    }

    #[gpui::test]
    fn a_word_selected_in_the_history_while_the_program_prints_is_the_word_copied(
        cx: &mut gpui::TestAppContext,
    ) {
        let printed = "first\r\npicked\r\n\r\n\r\n".to_owned() + &"later\r\n".repeat(200);
        let (terminal, _host, mut cx) = terminal_printing(cx, &printed);
        let cx = &mut cx;
        terminal.read_with(cx, |view, _| {
            let _ = view.terminal.session_backend().scroll_to_viewport_row(0);
        });
        settle_until(cx, "the top of the history", |cx| {
            terminal.read_with(cx, |view, _| {
                let backend = view.terminal.session_backend();
                let top = backend.grid_metrics().display_offset as i32;
                backend
                    .line_text_at(Point::new(1 - top, 0))
                    .is_some_and(|line| line.text.starts_with("picked"))
            })
        });
        redraw(cx);
        let at = |cx: &mut gpui::VisualTestContext, column: f32| {
            terminal.read_with(cx, |view, _| {
                let origin = *view.element_origin.lock().unwrap();
                gpui::point(
                    origin.x + view.cell_width * column,
                    origin.y + view.line_height * 1.5,
                )
            })
        };
        let (start, end) = (at(cx, 0.1), at(cx, 6.3));
        let none = gpui::Modifiers::default();
        cx.platform().write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string("kept".to_owned()),
        );

        let held = terminal.read_with(cx, |view, _| {
            let backend = view.terminal.session_backend();
            let held = backend.hold_runtime_for_test();
            backend.queue_output_for_test(b"late\r\nlate\r\n");
            held
        });
        cx.simulate_mouse_down(start, MouseButton::Left, none);
        cx.simulate_mouse_move(end, Some(MouseButton::Left), none);
        assert!(held.still_held());
        held.release();
        cx.simulate_mouse_up(end, MouseButton::Left, none);
        cx.run_until_parked_with_frame();
        assert_eq!(
            cx.platform()
                .read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|item| item.text()),
            Some("picked".to_owned())
        );
    }

    fn publish_without_drawing(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
        output: &[u8],
    ) {
        terminal.read_with(cx, |view, _| {
            let backend = view.terminal.session_backend();
            let drawn = backend.grid_metrics().topmost_line;
            backend.queue_output_for_test(output);
            let deadline = std::time::Instant::now() + SharedTerminal::PATIENCE;
            while backend.grid_metrics().topmost_line == drawn {
                assert!(
                    std::time::Instant::now() < deadline,
                    "nothing was published"
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        });
    }

    fn drawn_row(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
        text: &str,
    ) -> gpui::Point<gpui::Pixels> {
        let mut row = 0;
        settle_until(cx, "the row on screen", |cx| {
            terminal.read_with(cx, |view, _| {
                let backend = view.terminal.session_backend();
                let shown = |row: &i32| {
                    backend
                        .line_text_at(Point::new(*row, 0))
                        .is_some_and(|line| line.text.starts_with(text))
                };
                view.terminal.write_output(b"");
                let found = (0..backend.grid_metrics().screen_lines as i32).find(shown);
                row = found.unwrap_or_default();
                found.is_some() && *view.painted_rows.lock().unwrap() == backend.published_rows()
            })
        });
        terminal.read_with(cx, |view, _| {
            let origin = *view.element_origin.lock().unwrap();
            gpui::point(
                origin.x + view.cell_width * 2.5,
                origin.y + view.line_height * (row as f32 + 0.5),
            )
        })
    }

    #[gpui::test]
    fn a_double_click_selects_the_word_drawn_before_newer_output(cx: &mut gpui::TestAppContext) {
        let printed =
            "later\r\n".repeat(200) + "picked\r\nother1\r\nother2\r\n" + &"end\r\n".repeat(10);
        let (terminal, _host, mut cx) = terminal_printing(cx, &printed);
        let cx = &mut cx;
        for late in [&b""[..], b"late\r\nlate\r\n"] {
            let position = drawn_row(&terminal, cx, "picked");
            if !late.is_empty() {
                publish_without_drawing(&terminal, cx, late);
            }
            cx.simulate_event(gpui::MouseDownEvent {
                position,
                modifiers: gpui::Modifiers::default(),
                button: MouseButton::Left,
                click_count: 2,
                first_mouse: false,
            });
            assert_eq!(selected_text(&terminal, cx).as_deref(), Some("picked"));
        }
    }

    fn pumped_terminal_printing(
        cx: &mut gpui::TestAppContext,
        text: &str,
    ) -> (
        Entity<TerminalView>,
        Entity<TerminalHost>,
        gpui::VisualTestContext,
    ) {
        cx.executor().allow_parking();
        let (terminal, host, mut cx) =
            hosted_terminal_built_by(cx, TerminalView::pumped_display_only_for_test);
        wait_for_the_grid(&terminal, &mut cx);
        focus_terminal(&terminal, &mut cx);
        terminal.update(&mut cx, |view, _| {
            view.terminal.write_output(text.as_bytes())
        });
        (terminal, host, cx)
    }

    fn links(uris: std::ops::Range<usize>) -> String {
        uris.map(|uri| format!("\x1b]8;;https://example.com/{uri}\x1b\\open\x1b]8;;\x1b\\\r\n"))
            .collect()
    }

    fn hovered_uri(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
    ) -> Option<String> {
        settle_until(cx, "the hovered link", |cx| {
            terminal.read_with(cx, |view, _| view.ctrl_hovered_link.is_some())
        });
        terminal.read_with(cx, |view, _| {
            view.ctrl_hovered_link.clone().map(|link| link.uri)
        })
    }

    #[gpui::test]
    fn a_hovered_link_is_the_one_drawn_before_newer_output(cx: &mut gpui::TestAppContext) {
        let printed = "later\r\n".repeat(200) + "marker\r\n" + &links(0..20);
        let (terminal, _host, mut cx) = pumped_terminal_printing(cx, &printed);
        let cx = &mut cx;
        let marker = drawn_row(&terminal, cx, "marker");
        let below = terminal.read_with(cx, |view, _| view.line_height * 5.0);
        publish_without_drawing(&terminal, cx, links(20..22).as_bytes());
        cx.simulate_mouse_move(
            gpui::point(marker.x, marker.y + below),
            None,
            link_modifiers(),
        );
        let deadline = std::time::Instant::now() + SharedTerminal::PATIENCE;
        let link = loop {
            cx.run_until_parked_with_frame();
            if let Some(link) = terminal.read_with(cx, |view, _| view.ctrl_hovered_link.clone()) {
                break link;
            }
            assert!(std::time::Instant::now() < deadline, "no link was found");
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert_eq!(link.uri, "https://example.com/4");
    }

    #[gpui::test]
    fn a_link_that_scrolled_away_from_the_pointer_is_not_pressed(cx: &mut gpui::TestAppContext) {
        let printed = "later\r\n".repeat(200) + "marker\r\n" + &links(0..20);
        let (terminal, _host, mut cx) = pumped_terminal_printing(cx, &printed);
        let cx = &mut cx;
        let marker = drawn_row(&terminal, cx, "marker");
        let below = terminal.read_with(cx, |view, _| view.line_height * 5.0);
        let at = gpui::point(marker.x, marker.y + below);
        cx.simulate_mouse_move(at, None, link_modifiers());
        assert_eq!(
            hovered_uri(&terminal, cx).as_deref(),
            Some("https://example.com/4")
        );

        publish_without_drawing(&terminal, cx, links(20..22).as_bytes());
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx);
        });
        cx.simulate_mouse_down(at, MouseButton::Left, link_modifiers());
        let pressed = |cx: &mut gpui::VisualTestContext| {
            terminal.read_with(cx, |view, _| {
                view.mouse_down_link.clone().map(|link| link.uri)
            })
        };
        assert_eq!(pressed(cx), None);
        cx.simulate_mouse_up(at, MouseButton::Left, link_modifiers());

        redraw(cx);
        assert_eq!(
            hovered_uri(&terminal, cx).as_deref(),
            Some("https://example.com/6")
        );
        cx.simulate_mouse_down(at, MouseButton::Left, link_modifiers());
        assert_eq!(pressed(cx).as_deref(), Some("https://example.com/6"));
    }

    #[gpui::test]
    fn a_link_in_a_fixed_footer_stays_usable_while_the_program_prints(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, _host, mut cx) = pumped_terminal_printing(cx, &"later\r\n".repeat(200));
        let cx = &mut cx;
        drawn_row(&terminal, cx, "later");
        let footer = format!(
            "\x1b[1;7r\x1b[9;1Hfooter\x1b[10;1H{}\x1b[7;1H",
            links(0..1).trim_end()
        );
        terminal.update(cx, |view, _| view.terminal.write_output(footer.as_bytes()));
        let footer = drawn_row(&terminal, cx, "footer");
        let below = terminal.read_with(cx, |view, _| view.line_height);
        let at = gpui::point(footer.x, footer.y + below);
        cx.simulate_mouse_move(at, None, link_modifiers());
        for _ in 0..3 {
            publish_without_drawing(&terminal, cx, b"\r\nnew a\r\nnew b");
            redraw(cx);
            assert_eq!(
                hovered_uri(&terminal, cx).as_deref(),
                Some("https://example.com/0")
            );
        }
        cx.simulate_mouse_down(at, MouseButton::Left, link_modifiers());
        terminal.read_with(cx, |view, _| {
            let pressed = view.mouse_down_link.clone().map(|link| link.uri);
            assert_eq!(pressed.as_deref(), Some("https://example.com/0"));
        });
    }

    fn publish_a_change(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
        output: &[u8],
    ) {
        terminal.read_with(cx, |view, _| {
            let backend = view.terminal.session_backend();
            let painted = view.painted_rows.lock().unwrap().clone();
            backend.queue_output_for_test(output);
            let deadline = std::time::Instant::now() + SharedTerminal::PATIENCE;
            while backend.published_rows() == painted {
                assert!(
                    std::time::Instant::now() < deadline,
                    "nothing was published"
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        });
    }

    fn side_by_side(
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<TerminalView>,
        Entity<TerminalHost>,
        gpui::Point<gpui::Pixels>,
        gpui::VisualTestContext,
    ) {
        let (terminal, host, mut cx) = terminal_printing(cx, &"later\r\n".repeat(60));
        terminal.update(&mut cx, |view, _| {
            view.terminal
                .write_output(b"\x1b[2J\x1b[3;1Hpicked text\x1b[3;40H| 1\x1b[5;40H| 1")
        });
        let position = drawn_row(&terminal, &mut cx, "picked");
        (terminal, host, position, cx)
    }

    #[gpui::test]
    fn a_double_click_selects_the_word_while_the_rest_of_the_row_changes(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, _host, position, mut cx) = side_by_side(cx);
        let cx = &mut cx;
        for change in [&b"\x1b[5;42H2"[..], b"\x1b[3;42H2"] {
            publish_a_change(&terminal, cx, change);
            cx.simulate_event(gpui::MouseDownEvent {
                position,
                modifiers: gpui::Modifiers::default(),
                button: MouseButton::Left,
                click_count: 2,
                first_mouse: false,
            });
            assert_eq!(selected_text(&terminal, cx).as_deref(), Some("picked"));
            redraw(cx);
        }
    }

    #[gpui::test]
    fn a_drag_selects_text_while_the_rest_of_the_row_changes(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, position, mut cx) = side_by_side(cx);
        let cx = &mut cx;
        let none = gpui::Modifiers::default();
        let cell = terminal.read_with(cx, |view, _| view.cell_width);
        let start = gpui::point(position.x - cell * 2.4, position.y);
        let end = gpui::point(position.x + cell * 8.9, position.y);
        publish_a_change(&terminal, cx, b"\x1b[3;42H2");
        cx.simulate_mouse_down(start, MouseButton::Left, none);
        redraw(cx);
        publish_a_change(&terminal, cx, b"\x1b[3;42H3");
        cx.simulate_mouse_move(end, Some(MouseButton::Left), none);
        assert_eq!(selected_text(&terminal, cx).as_deref(), Some("picked text"));
    }

    #[gpui::test]
    fn a_drag_above_the_pane_selects_even_when_the_top_row_just_left(
        cx: &mut gpui::TestAppContext,
    ) {
        for late in [&b""[..], b"late\r\n"] {
            let printed: String = (0..300).map(|row| format!("row {row}\r\n")).collect();
            let (terminal, _host, mut cx) = terminal_printing(cx, &printed);
            let cx = &mut cx;
            let start = drawn_row(&terminal, cx, "row 280");
            let none = gpui::Modifiers::default();
            cx.simulate_mouse_down(start, MouseButton::Left, none);
            drawn_row(&terminal, cx, "row 280");
            if !late.is_empty() {
                publish_without_drawing(&terminal, cx, late);
            }
            let above = gpui::point(start.x, gpui::px(-5.0));
            cx.simulate_mouse_move(above, Some(MouseButton::Left), none);
            let selected = selected_text(&terminal, cx).unwrap_or_default();
            assert!(
                selected.contains("row 279"),
                "after {} new bytes: {selected:?}",
                late.len()
            );
        }
    }

    #[gpui::test]
    fn a_link_stays_usable_while_the_rest_of_its_row_changes(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = pumped_terminal_printing(cx, &"later\r\n".repeat(60));
        let cx = &mut cx;
        let shown = format!("\x1b[2J\x1b[3;1H{}\x1b[3;40H| 1", links(0..1).trim_end());
        terminal.update(cx, |view, _| view.terminal.write_output(shown.as_bytes()));
        let at = drawn_row(&terminal, cx, "open");
        cx.simulate_mouse_move(at, None, link_modifiers());
        assert_eq!(
            hovered_uri(&terminal, cx).as_deref(),
            Some("https://example.com/0")
        );
        publish_a_change(&terminal, cx, b"\x1b[3;42H2");
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx);
        });
        cx.simulate_mouse_down(at, MouseButton::Left, link_modifiers());
        terminal.read_with(cx, |view, _| {
            let pressed = view.mouse_down_link.clone().map(|link| link.uri);
            assert_eq!(pressed.as_deref(), Some("https://example.com/0"));
        });
    }

    #[gpui::test]
    fn copying_blank_cells_leaves_the_clipboard_alone(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = terminal_printing(cx, "copy me\r\n");
        let cx = &mut cx;
        drag_over(&terminal, cx, 5, 2..12);
        settle_until(cx, "the selection of blank cells", |cx| {
            terminal.read_with(cx, |view, _| {
                view.terminal.session_backend().has_selection()
            })
        });
        cx.platform().write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string("kept".to_owned()),
        );
        cx.dispatch_action(crate::TerminalCopy);
        assert_eq!(
            cx.platform()
                .read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|item| item.text()),
            Some("kept".to_owned())
        );
    }

    #[gpui::test]
    fn a_page_key_clears_the_selection_only_when_the_program_receives_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, _host, mut cx) = terminal_printing(cx, "copy me\r\n");
        let cx = &mut cx;
        select_word(&terminal, cx, "copy");
        cx.dispatch_action(crate::ScrollPageUp);
        cx.dispatch_action(crate::ScrollPageDown);
        assert_eq!(selected_text(&terminal, cx).as_deref(), Some("copy"));

        terminal.update(cx, |view, _| {
            view.terminal.write_output(b"\x1b[?1049h\x1b[Hpage me");
        });
        select_word(&terminal, cx, "page");
        cx.dispatch_action(crate::ScrollPageUp);
        assert_eq!(selected_text(&terminal, cx), None);
        select_word(&terminal, cx, "page");
        cx.dispatch_action(crate::ScrollPageDown);
        assert_eq!(selected_text(&terminal, cx), None);
    }

    #[gpui::test]
    fn a_paste_sent_to_the_program_clears_the_selection(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = terminal_printing(cx, "copy me\r\n");
        let cx = &mut cx;
        select_word(&terminal, cx, "copy");

        cx.platform().write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string("one\ntwo".to_owned()),
        );
        cx.dispatch_action(crate::TerminalPaste);
        cx.platform().simulate_prompt_answer("Cancel");
        cx.run_until_parked_with_frame();
        assert_eq!(selected_text(&terminal, cx).as_deref(), Some("copy"));

        cx.update(|window, cx| {
            terminal.update(cx, |view, cx| {
                view.paste_with_confirmation(
                    "copy",
                    paneflow_terminal_ghostty::ClipboardLocation::Primary,
                    window,
                    cx,
                );
            });
        });
        assert_eq!(
            selected_text(&terminal, cx).as_deref(),
            Some("copy"),
            "a middle click pastes the selection and keeps it"
        );

        cx.platform().write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string("pasted".to_owned()),
        );
        cx.dispatch_action(crate::TerminalPaste);
        assert_eq!(selected_text(&terminal, cx), None);
    }

    #[gpui::test]
    fn a_copied_selection_stays_lit_until_the_next_keystroke(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let shared = SharedTerminal::start();
        let (terminal, _host, mut cx) = hosted_terminal_built_by(cx, shared.viewer());
        let cx = &mut cx;
        SharedTerminal::wait_attached(&terminal, cx);
        focus_terminal(&terminal, cx);
        echo_through(&terminal, cx, "PF_COPIED");
        let (events, _subscription) = record_events(&terminal, cx);
        select_word(&terminal, cx, "PF_COPIED");

        let release = gpui::MouseUpEvent {
            button: MouseButton::Left,
            position: gpui::point(gpui::px(-10.0), gpui::px(-10.0)),
            modifiers: gpui::Modifiers::default(),
            click_count: 1,
        };
        cx.update(|window, cx| {
            terminal.update(cx, |view, cx| view.handle_mouse_up(&release, window, cx));
        });
        cx.run_until_parked_with_frame();
        assert_eq!(*events.borrow(), vec!["copied".to_owned()]);
        terminal.read_with(cx, |view, _| {
            assert!(
                view.terminal.session_backend().selection_range().is_some(),
                "the copied selection stays on screen"
            );
            assert!(
                view.copy_flash_started.is_some(),
                "the copy starts its flash"
            );
        });

        cx.simulate_keystrokes("x");
        settle_until(cx, "the selection to clear", |cx| {
            terminal.read_with(cx, |view, _| {
                view.terminal.session_backend().selection_range().is_none()
            })
        });
        redraw(cx);
        terminal.read_with(cx, |view, _| {
            assert!(view.copy_flash_started.is_none());
        });
        drop(terminal);
        cx.run_until_parked_with_frame();
        shared.stop();
    }

    #[gpui::test]
    fn a_composition_clears_the_selection_when_it_starts(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = terminal_printing(cx, "copy me\r\n");
        let cx = &mut cx;
        select_word(&terminal, cx, "copy");
        terminal.update(cx, |view, cx| view.set_marked_text(String::new(), cx));
        assert_eq!(selected_text(&terminal, cx).as_deref(), Some("copy"));
        terminal.update(cx, |view, cx| view.set_marked_text("に".into(), cx));
        assert_eq!(selected_text(&terminal, cx), None);

        terminal.update(cx, |view, cx| view.set_marked_text(String::new(), cx));
        select_word(&terminal, cx, "copy");
        terminal.update(cx, |view, _| {
            view.terminal.write_output("\r\n".repeat(200).as_bytes());
        });
        settle_until(cx, "the selection to leave the screen", |cx| {
            terminal.read_with(cx, |view, _| {
                !view.terminal.session_backend().has_selection()
            })
        });
        assert_eq!(selected_text(&terminal, cx).as_deref(), Some("copy"));
        terminal.update(cx, |view, cx| view.set_marked_text("に".into(), cx));
        assert_eq!(selected_text(&terminal, cx), None);
    }

    #[gpui::test]
    fn a_hovered_link_notifies_the_terminal_view(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        focus_terminal(&terminal, cx);
        cx.simulate_mouse_move(
            gpui::point(gpui::px(120.0), gpui::px(120.0)),
            None,
            gpui::Modifiers::default(),
        );
        cx.run_until_parked_with_frame();
        let probe = watch_notifications(&terminal, cx);
        probe.reset();

        cx.simulate_modifiers_change(link_modifiers());
        cx.run_until_parked_with_frame();

        assert!(
            terminal.read_with(cx, |view, _| view.link_modifier_held),
            "hovered link: the open-link modifier must be recorded"
        );
        assert!(
            probe.hits() > 0,
            "hovered link: the terminal view must notify itself"
        );
    }

    #[gpui::test]
    fn native_search_counts_and_reaches_matches_above_and_below_the_viewport(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        terminal.update(cx, |view, cx| {
            let text = format!(
                "offscreen-marker top\r\n{}offscreen-marker middle\r\n{}offscreen-marker bottom\r\n",
                "filler\r\n".repeat(1_000),
                "filler\r\n".repeat(1_000),
            );
            view.terminal.write_output(text.as_bytes());
            view.arm_search("offscreen-marker", cx);
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            cx.run_until_parked_with_frame();
            cx.update(|window, cx| {
                window.draw(cx);
                window.run_next_frame_callbacks(cx);
            });
            if terminal.read_with(cx, |view, _| {
                view.search_match_count() == 3
                    && view
                        .search_native_snapshot
                        .as_ref()
                        .is_some_and(|state| state.complete)
            }) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "full-history search did not finish"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        for expected in [2, 3, 1] {
            terminal.update(cx, |view, cx| view.search_older(cx));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                cx.run_until_parked_with_frame();
                cx.update(|window, cx| {
                    window.draw(cx);
                    window.run_next_frame_callbacks(cx);
                });
                if terminal.read_with(cx, |view, _| {
                    view.search_native_navigation_in_flight.is_none()
                }) {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "offscreen navigation did not finish"
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            terminal.read_with(cx, |view, _| {
                assert_eq!(view.search_match_count(), 3);
                assert_eq!(view.search_position(), expected);
                let search = view.search_native_snapshot.as_ref().unwrap();
                let selected = search.selected_match.as_ref().unwrap();
                assert!(
                    search.viewport_matches.iter().any(|found| {
                        found.start == selected.start && found.end == selected.end
                    })
                );
                let metrics = view.terminal.session_backend().grid_metrics();
                let row = selected.start.line.0 + metrics.display_offset as i32;
                assert!(row >= 0);
            });
        }
    }

    #[gpui::test]
    fn native_search_queues_repeated_navigation_until_each_frame_acknowledges_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        terminal.update(cx, |view, cx| {
            view.terminal
                .write_output("marker\r\n".repeat(30).as_bytes());
            view.search_active = true;
            view.search_query = "marker".into();
            assert!(view.terminal.session_backend().set_native_search(
                "marker".into(),
                paneflow_terminal_ghostty::InitialSelection::Newest
            ));
            cx.notify();
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            terminal.update(cx, |view, cx| view.sync_search_with_terminal(cx));
            if terminal.read_with(cx, |view, _| view.search_match_count() == 30) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "search did not finish"
            );
            cx.run_until_parked_with_frame();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        terminal.update(cx, |view, cx| {
            for previous in [true, true, true, false, true, false] {
                if previous {
                    view.search_older(cx);
                } else {
                    view.search_newer(cx);
                }
            }
            assert!(view.search_native_navigation_in_flight.is_some());
            assert_eq!(view.search_native_navigation_queue.len(), 5);
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            cx.run_until_parked_with_frame();
            cx.update(|window, cx| {
                window.draw(cx);
                window.run_next_frame_callbacks(cx);
            });
            let done = terminal.read_with(cx, |view, _| {
                view.search_native_navigation_in_flight.is_none()
                    && view.search_native_navigation_queue.is_empty()
            });
            if done {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "navigation did not drain"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        terminal.read_with(cx, |view, _| {
            assert_eq!(view.search_position(), 3);
            assert_eq!(view.search_match_count(), 30);
        });
    }

    #[gpui::test]
    fn a_caret_phase_change_notifies_the_focused_terminal_view(cx: &mut gpui::TestAppContext) {
        let phase = install_blink_phase(cx);
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        focus_terminal(&terminal, cx);
        terminal.update(cx, |view, _cx| {
            view.cursor_blink_mode = paneflow_config::schema::CursorBlinkConfig::On;
            view.cursor_visible = true;
        });
        let probe = watch_notifications(&terminal, cx);
        probe.reset();

        cx.update(|_window, cx| {
            phase.update(cx, |phase, cx| {
                phase.visible = false;
                cx.notify();
            })
        });
        cx.run_until_parked_with_frame();

        assert!(
            !terminal.read_with(cx, |view, _| view.cursor_visible),
            "caret phase: the focused view must follow the blink phase"
        );
        assert!(
            probe.hits() > 0,
            "caret phase: the terminal view must notify itself"
        );
    }

    #[gpui::test]
    fn a_terminal_in_an_inactive_window_does_not_redraw_for_the_blink(
        cx: &mut gpui::TestAppContext,
    ) {
        let phase = install_blink_phase(cx);
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        focus_terminal(&terminal, cx);
        terminal.update(cx, |view, _cx| {
            view.cursor_blink_mode = paneflow_config::schema::CursorBlinkConfig::On;
        });
        cx.deactivate_window();
        cx.update(|window, _cx| window.refresh());
        cx.run_until_parked_with_frame();
        let probe = watch_notifications(&terminal, cx);
        probe.reset();

        for frame in 0..8 {
            cx.update(|_window, cx| {
                phase.update(cx, |phase, cx| {
                    phase.visible = frame % 2 == 1;
                    cx.notify();
                })
            });
            cx.run_until_parked_with_frame();
        }

        assert!(
            !terminal.read_with(cx, |view, _| view.was_focused),
            "inactive window: the terminal must not count as focused"
        );
        assert_eq!(
            probe.hits(),
            0,
            "inactive window: the blink must not redraw the terminal"
        );
    }

    #[gpui::test]
    fn a_theme_change_notifies_the_terminal_view(cx: &mut gpui::TestAppContext) {
        cx.update(crate::theme::install_theme_signal);
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        let probe = watch_notifications(&terminal, cx);
        probe.reset();

        cx.update(|_window, cx| {
            crate::theme::invalidate_theme_cache();
            crate::theme::publish_theme_generation(cx);
        });
        cx.run_until_parked_with_frame();

        assert!(
            probe.hits() > 0,
            "theme change: the terminal view must notify itself"
        );
    }

    #[gpui::test]
    fn an_idle_unfocused_terminal_stays_silent_across_sixty_frames(cx: &mut gpui::TestAppContext) {
        let phase = install_blink_phase(cx);
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        let probe = watch_notifications(&terminal, cx);
        probe.reset();

        for frame in 0..60 {
            cx.update(|_window, cx| {
                phase.update(cx, |phase, cx| {
                    phase.visible = frame % 2 == 0;
                    cx.notify();
                })
            });
            cx.run_until_parked_with_frame();
        }

        assert!(
            !terminal.read_with(cx, |view, _| view.was_focused),
            "idle terminal: the view must stay unfocused"
        );
        assert_eq!(
            probe.hits(),
            0,
            "idle terminal: an unfocused terminal without output or hover must not notify"
        );
    }

    fn open_path_picker(terminal: &Entity<TerminalView>, cx: &mut gpui::VisualTestContext) {
        focus_terminal(terminal, cx);
        cx.dispatch_action(crate::InsertPath);
        cx.run_until_parked_with_frame();
        let picker = terminal
            .read_with(cx, |view, _| {
                view.path_picker.as_ref().map(|slot| slot.picker.clone())
            })
            .expect("insert_path must open the picker");
        cx.update(|window, cx| {
            assert!(
                picker.read(cx).focus_handle(cx).is_focused(window),
                "the picker field takes the focus"
            );
        });
    }

    #[gpui::test]
    fn escape_closes_the_path_picker_and_refocuses_the_terminal(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        open_path_picker(&terminal, cx);

        cx.simulate_keystrokes("escape");
        cx.run_until_parked_with_frame();

        terminal.read_with(cx, |view, _| assert!(view.path_picker.is_none()));
        cx.update(|window, cx| {
            assert!(terminal.read(cx).focus_handle.is_focused(window));
        });
    }

    #[gpui::test]
    fn a_picked_path_erases_the_typed_word_then_types_the_path(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = hosted_terminal_built_by(cx, |workspace, cx| {
            let (state, _pending) = TerminalState::new_pending(80, 24);
            TerminalView::from_state_for_test(workspace, state, cx)
        });
        let cx = &mut cx;
        open_path_picker(&terminal, cx);

        terminal.update(cx, |view, cx| {
            let picker = view.path_picker.as_ref().map(|slot| slot.picker.clone());
            picker.expect("open picker").update(cx, |_, cx| {
                cx.emit(PathPickerEvent::Picked(
                    crate::terminal::path_picker::Insertion {
                        erased: 2,
                        text: "'my docs/'".to_owned(),
                    },
                ));
            });
        });
        cx.run_until_parked_with_frame();

        terminal.read_with(cx, |view, _| {
            assert_eq!(view.terminal.queued_input_text(), "\u{7f}\u{7f}'my docs/'");
        });
    }

    #[gpui::test]
    fn the_path_picker_shortcut_closes_an_open_picker(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        cx.update(|_, cx| {
            cx.bind_keys([gpui::KeyBinding::new(
                "ctrl-shift-i",
                crate::InsertPath,
                Some("Terminal"),
            )]);
        });
        open_path_picker(&terminal, cx);

        cx.simulate_keystrokes("ctrl-shift-i");
        cx.run_until_parked_with_frame();

        terminal.read_with(cx, |view, _| assert!(view.path_picker.is_none()));
        cx.update(|window, cx| {
            assert!(terminal.read(cx).focus_handle.is_focused(window));
        });
    }

    #[gpui::test]
    fn the_text_before_the_cursor_follows_a_line_wrapped_by_the_terminal(
        cx: &mut gpui::TestAppContext,
    ) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        let (columns, _) = requested_grid(&terminal, cx);
        let typed = format!("$ cat {}", "a".repeat(columns));
        terminal.update(cx, |view, _| {
            view.terminal
                .write_output(format!("done\r\n{typed}").as_bytes());
        });
        settle_until(cx, "the text before the cursor", |cx| {
            terminal.update(cx, |view, _| {
                view.terminal.process_backend_wakeup();
                view.text_before_cursor() == typed
            })
        });
    }

    #[gpui::test]
    fn moving_the_focus_away_closes_the_path_picker(cx: &mut gpui::TestAppContext) {
        let (terminal, _host, mut cx) = hosted_terminal(cx);
        let cx = &mut cx;
        open_path_picker(&terminal, cx);

        cx.update(|window, cx| {
            let elsewhere = cx.focus_handle();
            window.focus(&elsewhere, cx);
        });
        cx.run_until_parked_with_frame();

        terminal.read_with(cx, |view, _| assert!(view.path_picker.is_none()));
        cx.update(|window, cx| {
            assert!(
                !terminal.read(cx).focus_handle.is_focused(window),
                "a blur must not pull the focus back to the terminal"
            );
        });
    }

    #[test]
    fn cursor_blink_override_resolves_correctly() {
        use paneflow_config::schema::CursorBlinkConfig as M;
        assert!(resolve_cursor_visible(M::On, false, true));
        assert!(!resolve_cursor_visible(M::On, false, false));
        assert!(resolve_cursor_visible(M::Off, true, false));
        assert!(!resolve_cursor_visible(M::TerminalControlled, true, false));
        assert!(resolve_cursor_visible(M::TerminalControlled, true, true));
        assert!(resolve_cursor_visible(M::TerminalControlled, false, false));
    }

    use crate::terminal::find_bar::{FindBarParts, find_bar_placement, find_bar_shell};

    struct FindBarHarness {
        width: f32,
    }

    impl Render for FindBarHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            use gpui::px;
            let square = |name: &'static str| {
                div()
                    .flex_none()
                    .size(px(24.))
                    .debug_selector(move || name.into())
                    .into_any_element()
            };
            div().size_full().child(
                div()
                    .relative()
                    .w(px(self.width))
                    .h(px(120.))
                    .debug_selector(|| "pane".into())
                    .child(find_bar_placement(find_bar_shell(
                        FindBarParts {
                            input: div()
                                .w_full()
                                .h(px(20.))
                                .debug_selector(|| "input".into())
                                .into_any_element(),
                            count: Some(
                                div()
                                    .flex_none()
                                    .w(px(34.))
                                    .h(px(16.))
                                    .debug_selector(|| "count".into())
                                    .into_any_element(),
                            ),
                            buttons: [square("previous"), square("next"), square("close")],
                        },
                        crate::theme::active_palette(),
                    ))),
            )
        }
    }

    #[gpui::test]
    fn the_find_bar_keeps_its_field_and_buttons_inside_a_narrow_pane(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::px;
        for width in [190.0, 200.0, 210.0, 260.0, 600.0] {
            let (_view, mut cx) = cx.add_window_view(move |_, _| FindBarHarness { width });
            let cx = &mut cx;
            cx.simulate_resize(gpui::size(px(800.), px(300.)));
            cx.update(|window, cx| window.draw(cx));
            let mut bounds = |name: &'static str| {
                cx.debug_bounds(name)
                    .unwrap_or_else(|| panic!("{name} was not painted at {width}"))
            };
            let pane = bounds("pane");
            let input = bounds("input");
            let close = bounds("close");
            assert!(
                input.left() >= pane.left() + px(8.) && close.right() <= pane.right(),
                "at {width} px the overlay leaves the pane: field from {:?}, close button to {:?}, pane {:?}",
                input.left(),
                close.right(),
                pane
            );
            assert!(
                input.size.width >= px(40.),
                "at {width} px the query field is only {:?} wide",
                input.size.width
            );
            let count = bounds("count");
            assert!(
                count.top() >= close.bottom()
                    || (count.left() >= input.right() && count.right() <= close.left()),
                "at {width} px the count overlaps the field or the buttons: {count:?}"
            );
            if width >= 600.0 {
                assert_eq!(pane.right() - close.right(), px(16. + 6.));
                assert_eq!(close.top() - pane.top(), px(10. + 6.));
                assert!(
                    count.top() < close.bottom(),
                    "a wide pane shows the match count"
                );
            }
        }
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn a_replayed_notch_leaves_the_same_display_offset_as_the_view_handler(
        cx: &mut gpui::TestAppContext,
    ) {
        use paneflow_api::methods::debug::{
            ReplayDeltaKind, ReplayEvent, ReplayPhase, ReplaySource,
        };

        let notch = ReplayEvent {
            t_us: 0,
            kind: ReplayDeltaKind::Lines,
            dx: 0.0,
            dy: 3.0,
            phase: ReplayPhase::Moved,
            source: ReplaySource::Wheel,
        };
        let display_offset = |terminal: &Entity<TerminalView>, cx: &mut gpui::VisualTestContext| {
            terminal.read_with(cx, |view, _| {
                view.terminal
                    .session_backend()
                    .grid_metrics()
                    .display_offset
            })
        };

        let (handled, mut handled_cx) = scrolled_history_terminal(cx);
        let handled_cx = &mut handled_cx;
        let center = handled
            .read_with(handled_cx, |view, _| view.scroll_replay_point())
            .expect("the hosted terminal has been drawn");
        let event = crate::scroll_probe::replay_scroll_event(&notch, center);
        handled_cx.update(|window, cx| {
            handled.update(cx, |view, cx| view.handle_scroll_wheel(&event, window, cx));
        });
        eventually(handled_cx, 3, |cx| {
            cx.update(|window, _| window.refresh());
            display_offset(&handled, cx)
        });

        handled.update(handled_cx, |view, cx| {
            view.return_to_live_bottom_for_replay(cx)
        });
        eventually(handled_cx, 0, |cx| display_offset(&handled, cx));
        let replayed = crate::scroll_probe::replay_scroll_event(&notch, center);
        handled_cx.update(|window, cx| {
            window.dispatch_event(gpui::PlatformInput::Scroll(replayed), cx);
        });
        eventually(handled_cx, 3, |cx| {
            cx.update(|window, _| window.refresh());
            display_offset(&handled, cx)
        });
    }

    struct SplitHost {
        left: Entity<TerminalView>,
        right: Entity<TerminalView>,
    }

    impl Render for SplitHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .flex_row()
                .child(div().w(gpui::px(400.0)).h_full().child(self.left.clone()))
                .child(div().w(gpui::px(400.0)).h_full().child(self.right.clone()))
        }
    }

    const IN_LEFT_PANE: (f32, f32) = (30.0, 30.0);
    const IN_RIGHT_PANE: (f32, f32) = (450.0, 30.0);

    fn at((x, y): (f32, f32)) -> gpui::Point<gpui::Pixels> {
        gpui::point(gpui::px(x), gpui::px(y))
    }

    fn split_panes(
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<TerminalView>,
        Entity<TerminalView>,
        gpui::VisualTestContext,
    ) {
        let captured = std::rc::Rc::new(std::cell::RefCell::new(None));
        let sink = captured.clone();
        let (_host, mut cx) = cx.add_window_view(move |_window, cx| {
            let left = cx.new(|cx| TerminalView::display_only_for_test(1, cx));
            let right = cx.new(|cx| TerminalView::display_only_for_test(2, cx));
            *sink.borrow_mut() = Some((left.clone(), right.clone()));
            SplitHost { left, right }
        });
        cx.update(|window, _cx| window.activate_window());
        cx.simulate_resize(gpui::size(gpui::px(HOST_WINDOW_W), gpui::px(HOST_WINDOW_H)));
        cx.run_until_parked_with_frame();
        let (left, right) = captured
            .borrow()
            .clone()
            .expect("the host builds both panes");
        for view in [&left, &right] {
            view.update(&mut cx, |view, _| {
                view.terminal
                    .write_output(b"hello world line one\r\nsecond line here\r\n")
            });
        }
        cx.run_until_parked_with_frame();
        redraw(&mut cx);
        (left, right, cx)
    }

    pub(crate) fn redraw(cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx);
            window.run_next_frame_callbacks(cx);
        });
    }

    fn selects_within_two_seconds(
        view: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
    ) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if view.read_with(cx, |view, _| {
                view.terminal.session_backend().has_selection()
            }) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            cx.run_until_parked_with_frame();
        }
        false
    }

    fn selects_once_settled(view: &Entity<TerminalView>, cx: &mut gpui::VisualTestContext) -> bool {
        cx.run_until_parked_with_frame();
        view.read_with(cx, |view, _| {
            let _ = view.terminal.session_backend().selection_for_copy();
        });
        cx.run_until_parked_with_frame();
        view.read_with(cx, |view, _| {
            view.terminal.session_backend().has_selection()
        })
    }

    fn click(cx: &mut gpui::VisualTestContext, point: (f32, f32)) {
        let none = gpui::Modifiers::default();
        cx.simulate_mouse_down(at(point), gpui::MouseButton::Left, none);
        cx.simulate_mouse_up(at(point), gpui::MouseButton::Left, none);
    }

    fn drag_within_the_left_pane(cx: &mut gpui::VisualTestContext) {
        let none = gpui::Modifiers::default();
        cx.simulate_mouse_down(at(IN_LEFT_PANE), gpui::MouseButton::Left, none);
        for x in [60.0, 120.0, 200.0, 300.0] {
            cx.simulate_mouse_move(at((x, 200.0)), gpui::MouseButton::Left, none);
        }
        cx.simulate_mouse_up(at((300.0, 200.0)), gpui::MouseButton::Left, none);
    }

    #[gpui::test]
    fn a_drag_in_one_pane_leaves_a_pane_clicked_earlier_unselected(cx: &mut gpui::TestAppContext) {
        let (left, right, mut cx) = split_panes(cx);
        let cx = &mut cx;
        click(cx, IN_RIGHT_PANE);
        assert!(
            !selects_once_settled(&right, cx),
            "a click alone selects nothing"
        );
        drag_within_the_left_pane(cx);
        assert!(
            selects_within_two_seconds(&left, cx),
            "the dragged pane selects"
        );
        assert!(
            !selects_once_settled(&right, cx),
            "the pane clicked earlier must not select during a drag in another pane"
        );
    }

    #[gpui::test]
    fn a_drag_in_one_pane_leaves_a_never_clicked_pane_unselected(cx: &mut gpui::TestAppContext) {
        let (left, right, mut cx) = split_panes(cx);
        let cx = &mut cx;
        drag_within_the_left_pane(cx);
        assert!(
            selects_within_two_seconds(&left, cx),
            "the dragged pane selects"
        );
        assert!(!selects_once_settled(&right, cx));
    }

    #[gpui::test]
    fn a_press_outside_every_pane_leaves_a_pane_clicked_earlier_unselected(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_left, right, mut cx) = split_panes(cx);
        let cx = &mut cx;
        click(cx, IN_RIGHT_PANE);
        let none = gpui::Modifiers::default();
        cx.simulate_mouse_move(at((450.0, -10.0)), gpui::MouseButton::Left, none);
        cx.simulate_mouse_move(at((452.0, -9.0)), gpui::MouseButton::Left, none);
        assert!(
            !selects_once_settled(&right, cx),
            "a press that started outside the pane must not select in it"
        );
    }

    #[gpui::test]
    fn a_selection_dragged_past_its_pane_edge_keeps_extending_after_a_redraw(
        cx: &mut gpui::TestAppContext,
    ) {
        let (left, right, mut cx) = split_panes(cx);
        let cx = &mut cx;
        let none = gpui::Modifiers::default();
        cx.simulate_mouse_down(at(IN_LEFT_PANE), gpui::MouseButton::Left, none);
        redraw(cx);
        cx.simulate_mouse_move(at((600.0, 30.0)), gpui::MouseButton::Left, none);
        assert!(
            selects_within_two_seconds(&left, cx),
            "the pane that owns the press follows the pointer past its edge"
        );
        cx.simulate_mouse_up(at((600.0, 30.0)), gpui::MouseButton::Left, none);
        assert!(!selects_once_settled(&right, cx));
    }

    #[gpui::test]
    fn a_click_that_clears_a_selection_keeps_it_cleared_when_the_pane_prints(
        cx: &mut gpui::TestAppContext,
    ) {
        let (left, _right, mut cx) = split_panes(cx);
        let cx = &mut cx;
        let none = gpui::Modifiers::default();
        cx.simulate_mouse_down(at(IN_LEFT_PANE), gpui::MouseButton::Left, none);
        for x in [60.0, 120.0, 200.0] {
            cx.simulate_mouse_move(at((x, 60.0)), gpui::MouseButton::Left, none);
        }
        cx.simulate_mouse_up(at((200.0, 60.0)), gpui::MouseButton::Left, none);
        assert!(selects_within_two_seconds(&left, cx), "the drag selects");
        click(cx, (100.0, 300.0));
        eventually(cx, false, |cx| {
            left.read_with(cx, |view, _| {
                view.terminal.session_backend().has_selection()
            })
        });
        left.update(cx, |view, _| view.terminal.write_output(b"x"));
        eventually(cx, true, |cx| {
            left.read_with(cx, |view, _| {
                view.terminal
                    .session_backend()
                    .line_text_at(Point::new(2, 0))
                    .is_some_and(|line| line.text.contains('x'))
            })
        });
        assert!(
            !selects_once_settled(&left, cx),
            "the cleared selection must not come back with the next published frame"
        );
    }
}
