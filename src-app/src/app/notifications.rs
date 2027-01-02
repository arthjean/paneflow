use gpui::{
    Animation, AnimationExt, AnyElement, AsyncApp, ClickEvent, Context, CursorStyle, IntoElement,
    MouseButton, ParentElement, SharedString, Styled, WeakEntity, deferred, div, ease_in_out,
    prelude::*, px, svg,
};

use crate::app::constants::{
    CLOSED_TAB_TOAST_MS, TOAST_ENTER_MS, TOAST_EXIT_MS, TOAST_HOLD_MS, UPDATE_TOAST_HOLD_MS,
};
use crate::app::sidebar::sidebar_tab_surface;
use crate::settings::components::{
    floating_shadow, inverse_fill, raised_button, select_menu_surface, surface_edge, with_alpha,
};
use crate::theme::ColorPalette;
use crate::ui_primitives::AccessibleControlExt as _;
use crate::ui_primitives::interface_style::{CLASSIC_CONTAINER, classic};
use crate::{PaneFlowApp, StartSelfUpdate, update};

const TOAST_QUEUE_LIMIT: usize = 5;
const STANDING_TOAST_ID: u64 = 0;

static NEXT_TOAST_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_toast_id() -> u64 {
    NEXT_TOAST_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[derive(Clone)]
pub(crate) struct Toast {
    pub(crate) id: u64,
    pub(crate) message: String,
    pub(crate) actions: Vec<ToastAction>,
    pub(crate) hold_ms: u64,
    kind: Option<ToastKind>,
    sticky: bool,
    dismissable: bool,
    about_updates: bool,
    takes_over: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToastKind {
    Info,
    Busy,
    Update,
    Success,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UpdateToast {
    Checking,
    UpToDate,
    Available,
    CheckFailed(String),
    Downloading,
    Installed,
}

impl UpdateToast {
    fn toast(self) -> Toast {
        let (kind, message, action) = match self {
            Self::Checking => (ToastKind::Busy, "Checking for updates…".to_string(), None),
            Self::UpToDate => (ToastKind::Info, "Paneflow is up to date".to_string(), None),
            Self::Available => (
                ToastKind::Update,
                "An update is available".to_string(),
                Some(ToastAction::DownloadUpdate),
            ),
            Self::CheckFailed(reason) => (
                ToastKind::Error,
                format!("Update failed\nCouldn't check for updates: {reason}"),
                Some(ToastAction::CheckForUpdates),
            ),
            Self::Downloading => (ToastKind::Busy, "Downloading update…".to_string(), None),
            Self::Installed => (
                ToastKind::Success,
                "Update installed.".to_string(),
                Some(ToastAction::RelaunchNow),
            ),
        };
        let mut toast = Toast::new(message, action.into_iter().collect(), UPDATE_TOAST_HOLD_MS);
        toast.kind = Some(kind);
        toast.sticky = kind != ToastKind::Info;
        toast.dismissable = kind != ToastKind::Busy;
        toast.about_updates = true;
        toast
    }
}

impl Toast {
    fn new(message: String, actions: Vec<ToastAction>, hold_ms: u64) -> Self {
        Self {
            id: next_toast_id(),
            message,
            actions,
            hold_ms,
            kind: None,
            sticky: false,
            dismissable: false,
            about_updates: false,
            takes_over: false,
        }
    }

    pub(crate) fn standing(message: String) -> Self {
        Self {
            id: STANDING_TOAST_ID,
            ..Self::new(message, Vec::new(), 0)
        }
    }

    fn repeats(&self, other: &Self) -> bool {
        self.message == other.message && self.actions == other.actions
    }
}

fn queue_toast(
    queue: &mut std::collections::VecDeque<Toast>,
    showing: Option<&Toast>,
    toast: Toast,
) -> bool {
    if queue
        .back()
        .or(showing)
        .is_some_and(|last| last.repeats(&toast))
    {
        return false;
    }
    while queue.len() >= TOAST_QUEUE_LIMIT {
        queue.pop_front();
    }
    queue.push_back(toast);
    true
}

fn next_in_line(queue: &mut std::collections::VecDeque<Toast>) -> Option<Toast> {
    let brief = queue.iter().position(|toast| !toast.sticky);
    queue.remove(brief.unwrap_or(0))
}

#[derive(Clone, PartialEq)]
pub(crate) enum ToastAction {
    RetryUpdate,
    CheckForUpdates,
    DownloadUpdate,
    RelaunchNow,
    OpenReleasesPage(String),
    OpenReleaseNotes(String),
    ReopenTab(u64),
    CopyCommand(String),
    ShowSpace(Option<paneflow_config::schema::SpaceId>),
    ShowInFolder(std::path::PathBuf),
    OpenAnyway(crate::app::remote_files::Unopened),
    OpenConfig {
        path: std::path::PathBuf,
        root: std::path::PathBuf,
        line: Option<u32>,
        failed: bool,
    },
    CheckoutInWorktree {
        ws_id: u64,
        tab_id: u64,
        branch: String,
    },
}

impl ToastAction {
    fn reports_failure(&self) -> bool {
        match self {
            Self::OpenConfig { failed, .. } => *failed,
            Self::DownloadUpdate
            | Self::RelaunchNow
            | Self::ReopenTab(_)
            | Self::OpenReleaseNotes(_)
            | Self::ShowSpace(_)
            | Self::ShowInFolder(_) => false,
            Self::RetryUpdate
            | Self::CheckForUpdates
            | Self::OpenReleasesPage(_)
            | Self::CopyCommand(_)
            | Self::OpenAnyway(_)
            | Self::CheckoutInWorktree { .. } => true,
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::RetryUpdate | Self::CheckForUpdates => "Retry",
            Self::DownloadUpdate => "Download",
            Self::RelaunchNow => "Relaunch Now",
            Self::OpenReleasesPage(_) => "Open releases",
            Self::OpenReleaseNotes(_) => "View release notes",
            Self::ReopenTab(_) => "Undo",
            Self::CopyCommand(_) => "Copy command",
            Self::ShowSpace(_) => "Show",
            Self::ShowInFolder(_) => "Show in folder",
            Self::OpenAnyway(_) => "Open anyway",
            Self::OpenConfig { .. } => "Open",
            Self::CheckoutInWorktree { .. } => "Create worktree",
        }
    }

    fn button_id(&self, idx: usize) -> String {
        let slug = match self {
            Self::RetryUpdate => "retry",
            Self::CheckForUpdates => "check-for-updates",
            Self::DownloadUpdate => "download-update",
            Self::RelaunchNow => "relaunch-now",
            Self::OpenReleasesPage(_) => "releases",
            Self::OpenReleaseNotes(_) => "release-notes",
            Self::ReopenTab(_) => "undo",
            Self::CopyCommand(_) => "copy-command",
            Self::ShowSpace(_) => "show-space",
            Self::ShowInFolder(_) => "show-in-folder",
            Self::OpenAnyway(_) => "open-anyway",
            Self::OpenConfig { .. } => "open-config",
            Self::CheckoutInWorktree { .. } => "checkout-in-worktree",
        };
        format!("toast-{slug}-{idx}")
    }
}

const FRAMED_TOAST_ICON_SIZE: f32 = 16.;
const ROUNDED_TOAST_ICON_SIZE: f32 = 15.;
const TOAST_ICON_GAP: f32 = 9.;

pub(crate) fn toast_padding(has_actions: bool) -> (f32, f32, f32) {
    match (classic(), has_actions) {
        (true, _) => (14., 14., 10.),
        (false, true) => (18., 8., 8.),
        (false, false) => (18., 18., 12.),
    }
}

fn capsule_extra_padding(height: f32, has_icon: bool, has_actions: bool) -> gpui::Pixels {
    let (left, _, vertical) = toast_padding(has_actions);
    let radius = height / 2.;
    let text_clearance = 4.;
    let depth = vertical - text_clearance;
    let inset = radius - (depth * (height - depth)).sqrt();
    let available = if has_icon && has_actions {
        left + ROUNDED_TOAST_ICON_SIZE + TOAST_ICON_GAP
    } else {
        left
    };
    px((inset - available).max(0.).ceil())
}

fn toast_message(message: SharedString, framed: bool, ui: ColorPalette) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .text_size(px(12.5))
        .when(framed, |message| {
            message.font_weight(gpui::FontWeight::MEDIUM)
        })
        .text_color(ui.text_color)
        .debug_selector(|| message.to_string())
        .child(message)
}

pub(crate) fn toast_surface(
    frame: gpui::Stateful<gpui::Div>,
    ui: ColorPalette,
    glass: bool,
) -> gpui::Stateful<gpui::Div> {
    let frame = frame
        .text_sm()
        .text_color(ui.text_color)
        .cursor(CursorStyle::Arrow)
        .shadow(floating_shadow());
    if classic() {
        frame
            .rounded(CLASSIC_CONTAINER)
            .bg(select_menu_surface(ui))
            .when(!glass, |frame| {
                frame.border_1().border_color(surface_edge(ui))
            })
            .when(glass, |frame| {
                frame.p(px(1.)).child(crate::pane_group::glass_card_edge(
                    CLASSIC_CONTAINER,
                    ui.appearance,
                ))
            })
    } else {
        frame.rounded_full().child(sidebar_tab_surface(ui, glass))
    }
}

pub(crate) fn rounded_toast_button(
    id: impl Into<SharedString>,
    label: &'static str,
    ui: ColorPalette,
) -> gpui::Stateful<gpui::Div> {
    let id: SharedString = id.into();
    div()
        .id(id)
        .h(px(26.))
        .px(px(10.))
        .flex()
        .items_center()
        .text_color(ui.text_color)
        .text_size(px(12.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .rounded_full()
        .bg(with_alpha(ui.text_color, 0.08))
        .child(crate::ui_primitives::button_hover())
        .role(gpui::accesskit::Role::Button)
        .aria_label(label)
        .child(label)
}

impl PaneFlowApp {
    pub(crate) fn open_external_url(&mut self, url: String, cx: &mut Context<Self>) {
        #[cfg(test)]
        if cx.has_global::<crate::external_open::OpenedPages>() {
            cx.global_mut::<crate::external_open::OpenedPages>()
                .0
                .push(url);
            return;
        }
        cx.spawn(async move |this, cx| {
            let Err(err) = crate::external_open::open_url_off_thread(url).await else {
                return;
            };
            log::warn!("open URL failed: {err}");
            let _ = this.update(cx, |app, cx| {
                app.show_toast(crate::external_open::open_url_failure_message(&err), cx);
            });
        })
        .detach();
    }

    pub(crate) fn show_toast(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.push_toast(message.into(), Vec::new(), TOAST_HOLD_MS, cx);
    }

    pub(crate) fn show_unsaved_toast(
        &mut self,
        notice: impl Into<String>,
        missing: Option<paneflow_home::MissingRights>,
        cx: &mut Context<Self>,
    ) {
        let notice = notice.into();
        let Some(missing) = missing else {
            self.show_toast(notice, cx);
            return;
        };
        let told = (missing.file, crate::config_writer::saves());
        if self.told_unsaved.as_ref() == Some(&told) {
            self.show_toast(notice, cx);
            return;
        }
        self.told_unsaved = Some(told);
        let (advice, actions) = match missing.remedy {
            paneflow_home::Remedy::Command(command) => (
                "Copy the command that gives it access, then run it in a terminal opened with Run as administrator".to_owned(),
                vec![ToastAction::CopyCommand(command)],
            ),
            paneflow_home::Remedy::Words(words) => {
                (format!("To give it access, {words}"), Vec::new())
            }
        };
        self.push_toast(
            format!("{notice}. {}. {advice}.", missing.reason),
            actions,
            TOAST_HOLD_MS * 4,
            cx,
        );
    }

    pub(crate) fn show_release_notes_toast(&mut self, version: &str, cx: &mut Context<Self>) {
        let url = crate::update::release_notes::changelog_url(version);
        self.push_toast(
            format!("Updated to Paneflow {version}"),
            vec![ToastAction::OpenReleaseNotes(url)],
            TOAST_HOLD_MS * 4,
            cx,
        );
    }

    pub(crate) fn show_tab_closed_toast(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let message = match self.shortcut_for_action("undo_close_pane") {
            Some(key) => format!("Tab closed. Press {key} to reopen it."),
            None => "Tab closed".to_string(),
        };
        let actions = vec![ToastAction::ReopenTab(tab_id)];
        if let Some(toast) = self.toast.as_mut()
            && toast
                .actions
                .iter()
                .any(|action| matches!(action, ToastAction::ReopenTab(_)))
        {
            toast.message = message;
            toast.actions = actions;
            cx.notify();
            return;
        }
        self.push_toast(message, actions, CLOSED_TAB_TOAST_MS, cx);
    }

    pub(crate) fn show_bulk_closed_toast(&mut self, message: String, cx: &mut Context<Self>) {
        let reopens_one_tab = |toast: &Toast| {
            toast
                .actions
                .iter()
                .any(|action| matches!(action, ToastAction::ReopenTab(_)))
        };
        self.toast_queue.retain(|toast| !reopens_one_tab(toast));
        if let Some(toast) = self.toast.as_mut()
            && reopens_one_tab(toast)
        {
            toast.message = message;
            toast.actions.clear();
            cx.notify();
            return;
        }
        self.push_toast(message, Vec::new(), TOAST_HOLD_MS, cx);
    }

    pub(crate) fn show_update_error_toast(
        &mut self,
        err: &update::UpdateError,
        cx: &mut Context<Self>,
    ) {
        let actions = if *err == update::UpdateError::ReleaseUnsigned {
            Vec::new()
        } else {
            vec![ToastAction::RetryUpdate]
        };
        self.withdraw_update_toast(cx);
        self.push_toast(err.user_message(), actions, TOAST_HOLD_MS * 4, cx);
    }

    pub(crate) fn show_update_toast(&mut self, update: UpdateToast, cx: &mut Context<Self>) {
        self.toast_queue.retain(|toast| !toast.about_updates);
        let mut toast = update.toast();
        if self.toast.as_ref().is_some_and(|shown| shown.about_updates) {
            toast.takes_over = true;
            self.show_next_toast(toast, cx);
            return;
        }
        self.place_toast(toast, cx);
    }

    pub(crate) fn withdraw_update_toast(&mut self, cx: &mut Context<Self>) {
        self.toast_queue.retain(|toast| !toast.about_updates);
        if self.toast.as_ref().is_some_and(|shown| shown.about_updates) {
            self.dismiss_toast(cx);
        }
    }

    pub(crate) fn tell_a_check_is_running(&mut self, cx: &mut Context<Self>) {
        let mut toast = Toast::new(
            "Already checking for updates".to_string(),
            Vec::new(),
            UPDATE_TOAST_HOLD_MS,
        );
        toast.kind = Some(ToastKind::Info);
        self.place_toast(toast, cx);
    }

    pub(crate) fn push_toast(
        &mut self,
        message: String,
        actions: Vec<ToastAction>,
        hold_ms: u64,
        cx: &mut Context<Self>,
    ) {
        self.place_toast(Toast::new(message, actions, hold_ms), cx);
    }

    fn place_toast(&mut self, toast: Toast, cx: &mut Context<Self>) {
        if self.toast.as_ref().is_some_and(|shown| shown.sticky) {
            self.toast_queue.extend(self.toast.take());
        }
        if self.toast.is_some() {
            if queue_toast(&mut self.toast_queue, self.toast.as_ref(), toast) {
                cx.notify();
            }
            return;
        }
        self.show_next_toast(toast, cx);
    }

    fn show_next_toast(&mut self, toast: Toast, cx: &mut Context<Self>) {
        let total = TOAST_ENTER_MS + toast.hold_ms + TOAST_EXIT_MS;
        let sticky = toast.sticky;
        self.toast = Some(toast);
        cx.notify();
        if sticky {
            self._toast_task = None;
            return;
        }

        self._toast_task = Some(cx.spawn(
            async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                smol::Timer::after(std::time::Duration::from_millis(total)).await;
                let _ = cx.update(|cx| {
                    this.update(cx, |app: &mut Self, cx: &mut Context<Self>| {
                        app.dismiss_toast(cx);
                    })
                });
            },
        ));
    }

    pub(crate) fn withdraw_toast(&mut self, message: &str, cx: &mut Context<Self>) {
        self.toast_queue.retain(|toast| toast.message != message);
        if self
            .toast
            .as_ref()
            .is_some_and(|toast| toast.message == message)
        {
            self.dismiss_toast(cx);
        }
    }

    pub(crate) fn dismiss_toast(&mut self, cx: &mut Context<Self>) {
        if let Some(next) = next_in_line(&mut self.toast_queue) {
            self.show_next_toast(next, cx);
        } else {
            self.toast = None;
            self._toast_task = None;
            cx.notify();
        }
    }

    pub(crate) fn run_toast_action(
        &mut self,
        action: &ToastAction,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ToastAction::RetryUpdate => {
                window.dispatch_action(Box::new(StartSelfUpdate), cx);
            }
            ToastAction::CheckForUpdates => self.request_update_check(cx),
            ToastAction::DownloadUpdate | ToastAction::RelaunchNow => {
                self.withdraw_update_toast(cx);
                self.kickoff_self_update_install(cx);
            }
            ToastAction::OpenReleasesPage(url) => {
                self.open_external_url(url.clone(), cx);
            }
            ToastAction::OpenReleaseNotes(url) => {
                self.open_external_url(url.clone(), cx);
                self.dismiss_toast(cx);
            }
            ToastAction::ReopenTab(tab_id) => {
                self.reopen_closed_tab(*tab_id, window, cx);
                self.dismiss_toast(cx);
            }
            ToastAction::CopyCommand(command) => {
                crate::user_clipboard::copy(cx, gpui::ClipboardItem::new_string(command.clone()));
                self.dismiss_toast(cx);
            }
            ToastAction::ShowSpace(space) => {
                self.activate_space(space.clone(), Some(window), cx);
                self.dismiss_toast(cx);
            }
            ToastAction::ShowInFolder(path) => {
                self.show_in_folder(path.clone(), cx);
                self.dismiss_toast(cx);
            }
            ToastAction::OpenAnyway(unopened) => {
                self.dismiss_toast(cx);
                self.open_anyway(unopened.clone(), cx);
            }
            ToastAction::OpenConfig {
                path, root, line, ..
            } => {
                self.open_code_link_in_dock(
                    path.clone(),
                    root.clone(),
                    crate::app::terminal_links::link_reveal(*line, None),
                    window,
                    cx,
                );
                self.dismiss_toast(cx);
            }
            ToastAction::CheckoutInWorktree {
                ws_id,
                tab_id,
                branch,
            } => {
                if let Some((ws_idx, tab_idx)) = self.tab_position(*ws_id, *tab_id) {
                    self.bind_tab_to_branch(ws_idx, tab_idx, branch.clone(), cx);
                }
                self.dismiss_toast(cx);
            }
        }
    }

    fn render_toast_action(
        &self,
        idx: usize,
        action: &ToastAction,
        ui: ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = action.label();
        let button_id = action.button_id(idx);
        let action = action.clone();
        let on_click = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.run_toast_action(&action, window, cx);
        });
        if classic() {
            let (fill, ink) = inverse_fill(ui);
            return raised_button(button_id, label, fill, ink)
                .flex_none()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_activate(on_click)
                .into_any_element();
        }
        rounded_toast_button(button_id, label, ui)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_activate(on_click)
            .into_any_element()
    }

    fn toast_body(
        &self,
        toast: &Toast,
        ui: ColorPalette,
        is_error: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let framed = classic();
        let has_actions = !toast.actions.is_empty() || toast.dismissable;
        let icon_size = px(if framed {
            FRAMED_TOAST_ICON_SIZE
        } else {
            ROUNDED_TOAST_ICON_SIZE
        });
        let icon = |path: &'static str, color: gpui::Hsla| {
            svg()
                .size(icon_size)
                .flex_none()
                .path(path)
                .text_color(color)
                .into_any_element()
        };
        let glyph = match toast.kind {
            Some(ToastKind::Info) => Some(icon("icons/info.svg", ui.text_color)),
            Some(ToastKind::Busy) => Some(crate::ui_primitives::comet_spinner(
                icon_size,
                ui.text_color,
            )),
            Some(ToastKind::Update) => Some(icon("icons/download.svg", ui.accent_color)),
            Some(ToastKind::Success) => Some(icon("icons/circle-check.svg", ui.added_color)),
            Some(ToastKind::Error) => Some(icon("icons/triangle-alert.svg", ui.danger_color)),
            None => is_error.then(|| icon("icons/triangle-alert.svg", ui.danger_color)),
        };

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(TOAST_ICON_GAP))
            .flex_1()
            .min_w_0()
            .children(glyph)
            .child(toast_message(
                SharedString::from(toast.message.clone()),
                framed,
                ui,
            ));

        let (left, right, vertical) = toast_padding(has_actions);
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .pl(px(left))
            .pr(px(right))
            .py(px(vertical))
            .child(header)
            .when(has_actions, |body| {
                let buttons = toast
                    .actions
                    .iter()
                    .enumerate()
                    .map(|(idx, action)| self.render_toast_action(idx, action, ui, cx));
                body.child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .children(buttons)
                        .when(toast.dismissable, |row| {
                            row.child(
                                crate::ui_primitives::dismiss_button(
                                    "toast-dismiss",
                                    "Dismiss",
                                    ui.text_muted_color,
                                    ui.text_color,
                                )
                                .debug_selector(|| "toast-dismiss".into())
                                .on_activate(cx.listener(
                                    |this, _: &ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.dismiss_toast(cx);
                                    },
                                )),
                            )
                        }),
                )
            })
    }

    pub(crate) fn render_toast(
        &self,
        toast: &Toast,
        ui: ColorPalette,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let framed = classic();
        let glass = self.cached_config.glass_panes_enabled();
        let is_error = toast.actions.iter().any(ToastAction::reports_failure)
            || toast_message_reads_like_error(&toast.message);
        let has_icon = is_error || toast.kind.is_some();
        let has_buttons = !toast.actions.is_empty() || toast.dismissable;
        let max_w = if has_icon || has_buttons {
            px(440.)
        } else {
            px(340.)
        };
        let extra = if framed {
            px(0.)
        } else {
            let size = self
                .toast_body(toast, ui, is_error, cx)
                .font_family("Geist")
                .text_sm()
                .w(max_w)
                .into_any_element()
                .layout_as_root(gpui::AvailableSpace::min_size(), window, cx);
            capsule_extra_padding(size.height.as_f32(), has_icon, has_buttons)
        };

        let hold_ms = toast.hold_ms;
        let sticky = toast.sticky;
        let takes_over = toast.takes_over;
        let over_a_dialog = self.about_dialog.is_some();
        let static_motion =
            toast.id == STANDING_TOAST_ID || (sticky && takes_over) || toast_motion_is_static(cx);
        let rest = 20.0 + self.clone_bubble_clearance();
        let frame = div()
            .id(SharedString::from(format!("copy-toast-{}", toast.id)))
            .debug_selector(|| "toast-frame".into())
            .when(over_a_dialog, |toast_el| toast_el.occlude())
            .when(
                toast.id == STANDING_TOAST_ID || toast.about_updates,
                |toast_el| {
                    toast_el
                        .role(gpui::Role::Status)
                        .aria_label(SharedString::from(toast.message.clone()))
                },
            )
            .absolute()
            .right(px(18.))
            .bottom(px(18.))
            .max_w((max_w + extra * 2.).min(window.viewport_size().width - px(36.)))
            .px(extra)
            .min_w(px(220.));
        let toast_el =
            toast_surface(frame, ui, glass).child(self.toast_body(toast, ui, is_error, cx));
        let toast_el = if static_motion {
            let (opacity, lift) = toast_frame(TOAST_HOLD_STAGE, 0.0);
            toast_el
                .opacity(opacity)
                .bottom(px(rest + lift))
                .into_any_element()
        } else {
            toast_el
                .with_animations(
                    SharedString::from(format!("copy-toast-anim-{}", toast.id)),
                    toast_stages(hold_ms, sticky),
                    move |toast_el, stage, delta| {
                        let stage = if takes_over && stage == 0 {
                            TOAST_HOLD_STAGE
                        } else {
                            stage
                        };
                        let (opacity, lift) = toast_frame(stage, delta);
                        toast_el.opacity(opacity).bottom(px(rest + lift))
                    },
                )
                .into_any_element()
        };
        deferred(toast_el)
            .with_priority(if over_a_dialog {
                TOAST_OVER_DIALOG_PRIORITY
            } else {
                TOAST_PRIORITY
            })
            .into_any_element()
    }
}

const TOAST_HOLD_STAGE: usize = 1;
const TOAST_PRIORITY: usize = 2;
const TOAST_OVER_DIALOG_PRIORITY: usize = 11;

fn toast_stages(hold_ms: u64, sticky: bool) -> Vec<Animation> {
    let stage = |ms| Animation::new(std::time::Duration::from_millis(ms));
    let enter = stage(TOAST_ENTER_MS).with_easing(ease_in_out);
    if sticky {
        return vec![enter];
    }
    vec![
        enter,
        stage(hold_ms),
        stage(TOAST_EXIT_MS).with_easing(ease_in_out),
    ]
}

fn toast_motion_is_static(cx: &gpui::App) -> bool {
    cx.reduce_motion() || crate::ui_primitives::reduce_motion()
}

fn toast_frame(stage: usize, delta: f32) -> (f32, f32) {
    match stage {
        0 => (delta, 8.0 * (1.0 - delta)),
        TOAST_HOLD_STAGE => (1.0, 0.0),
        _ => (1.0 - delta, 8.0 * delta),
    }
}

fn without_quoted_names(message: &str) -> String {
    let mut parts = message.split('“');
    let first = parts.next().unwrap_or_default().to_owned();
    parts.fold(first, |kept, part| {
        kept + part.split_once('”').map_or(part, |(_, rest)| rest)
    })
}

fn toast_message_reads_like_error(message: &str) -> bool {
    let message = without_quoted_names(message).to_lowercase();
    [
        "could not",
        "couldn't",
        "failed",
        "failure",
        "error",
        "invalid",
        "unavailable",
        "not found",
        "unsupported",
        "corrupt",
        "tampered",
        "timeout",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::{TOAST_QUEUE_LIMIT, Toast, ToastAction, queue_toast};

    fn toast(message: &str) -> Toast {
        Toast::new(message.to_string(), Vec::new(), 1_000)
    }

    fn messages(queue: &std::collections::VecDeque<Toast>) -> Vec<&str> {
        queue.iter().map(|toast| toast.message.as_str()).collect()
    }

    #[test]
    fn every_toast_action_names_its_button_and_its_outcome() {
        let actions = [
            ToastAction::RetryUpdate,
            ToastAction::CheckForUpdates,
            ToastAction::DownloadUpdate,
            ToastAction::RelaunchNow,
            ToastAction::OpenReleasesPage(String::new()),
            ToastAction::OpenReleaseNotes(String::new()),
            ToastAction::ReopenTab(1),
            ToastAction::CopyCommand(String::new()),
            ToastAction::ShowSpace(None),
            ToastAction::ShowInFolder("a.txt".into()),
            ToastAction::OpenAnyway(crate::app::remote_files::Unopened::Here("a.html".into())),
        ];
        let ids: std::collections::BTreeSet<String> =
            actions.iter().map(|action| action.button_id(0)).collect();
        assert_eq!(ids.len(), actions.len());
        for action in &actions {
            assert!(!action.label().trim().is_empty());
        }
        assert_eq!(ToastAction::ReopenTab(7).button_id(2), "toast-undo-2");
    }

    #[test]
    fn a_configuration_toast_reads_as_a_failure_only_for_an_error() {
        let open = |failed| ToastAction::OpenConfig {
            path: "init.lua".into(),
            root: ".".into(),
            line: Some(3),
            failed,
        };
        assert!(open(true).reports_failure());
        assert!(!open(false).reports_failure());
        assert_eq!(open(true).label(), "Open");
    }

    #[test]
    fn the_name_of_a_file_never_makes_a_toast_read_as_a_failure() {
        let reads = super::toast_message_reads_like_error;
        assert!(!reads("Opened a copy of “error.log”"));
        assert!(reads("Could not open “notes.txt”"));
        assert!(reads("“a.html” failed"));
    }

    #[test]
    fn every_toast_gets_its_own_id() {
        let (first, second) = (toast("Saved"), toast("Saved"));
        assert_ne!(first.id, second.id);
    }

    #[test]
    fn consecutive_duplicates_merge_into_one_toast() {
        let showing = toast("Copied");
        let mut queue = std::collections::VecDeque::new();

        assert!(!queue_toast(&mut queue, Some(&showing), toast("Copied")));
        assert!(queue_toast(&mut queue, Some(&showing), toast("Saved")));
        assert!(!queue_toast(&mut queue, Some(&showing), toast("Saved")));
        assert!(queue_toast(&mut queue, Some(&showing), toast("Copied")));
        let retry = Toast::new("Saved".to_string(), vec![ToastAction::RetryUpdate], 1_000);
        assert!(queue_toast(&mut queue, Some(&showing), retry));

        assert_eq!(messages(&queue), vec!["Saved", "Copied", "Saved"]);
    }

    #[test]
    fn the_toast_queue_keeps_the_latest_five() {
        let mut queue = std::collections::VecDeque::new();
        for n in 0..8 {
            assert!(queue_toast(&mut queue, None, toast(&format!("toast {n}"))));
        }
        assert_eq!(queue.len(), TOAST_QUEUE_LIMIT);
        assert_eq!(
            messages(&queue),
            vec!["toast 3", "toast 4", "toast 5", "toast 6", "toast 7"]
        );
    }

    #[gpui::test]
    fn a_toast_stays_visible_when_reduce_motion_reaches_gpui(cx: &mut gpui::TestAppContext) {
        let (last_opacity, _) = super::toast_frame(2, 1.0);
        assert_eq!(
            last_opacity, 0.0,
            "GPUI renders the final stage of a staged animation under reduce motion"
        );
        assert!(!cx.update(|cx| super::toast_motion_is_static(cx)));
        cx.update(|cx| cx.set_reduce_motion(true));
        assert!(cx.update(|cx| super::toast_motion_is_static(cx)));
        let (opacity, lift) = super::toast_frame(super::TOAST_HOLD_STAGE, 0.0);
        assert_eq!((opacity, lift), (1.0, 0.0));
    }

    struct ToastMessageHarness;

    impl gpui::Render for ToastMessageHarness {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{InteractiveElement as _, ParentElement as _, Styled as _};
            gpui::div().w(gpui::px(308.)).flex().flex_row().items_center().child(
                super::toast_message(
                    "The folder of Terminal is gone; new terminals open in your home folder until it comes back.".into(),
                    false,
                    crate::theme::active_palette(),
                )
                .debug_selector(|| "toast-message".into()),
            )
        }
    }

    #[gpui::test]
    fn a_long_toast_message_wraps_instead_of_ending_in_an_ellipsis(cx: &mut gpui::TestAppContext) {
        let (_view, mut cx) = cx.add_window_view(|_, _| ToastMessageHarness);
        let cx = &mut cx;
        cx.simulate_resize(gpui::size(gpui::px(800.), gpui::px(300.)));
        cx.update(|window, cx| window.draw(cx));
        let message = cx.debug_bounds("toast-message").expect("message painted");
        assert!(message.size.width <= gpui::px(308.));
        assert!(
            message.size.height > gpui::px(30.),
            "a message wider than the toast takes a second line, got {:?}",
            message.size.height
        );
    }
}
