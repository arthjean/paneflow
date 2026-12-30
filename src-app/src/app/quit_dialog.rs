use std::collections::HashSet;

use gpui::{
    AnyElement, AsyncApp, ClickEvent, Context, CursorStyle, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Pixels, Styled, Window, div, prelude::*, px, svg,
};
use paneflow_config::schema::OnQuit;

use crate::PaneFlowApp;
use crate::ai_types::AgentState;
use crate::app::unsaved_dialog::UnsavedContinuation;
use crate::settings::components::{
    MODAL_PADDING, destructive_button, menu_panel, modal_backdrop, modal_card, modal_footer,
    modal_header, secondary_button, solid_button, switch_blue,
};
use crate::terminal::host_link::{self, HostLinkState, StopAllOutcome};
use crate::ui_primitives::AccessibleControlExt as _;
use crate::ui_primitives::{BODY, LABEL_SM};
use crate::update;

const PROGRAMS_KEEP_RUNNING: &str = "Paneflow cannot stop everything before it reaches the server. \
                                     If you quit now, your programs keep running.";
const STOPPING_ENDS_ALL: &str = "This ends every agent, terminal, and process. If you keep them \
                                 running, you find them again when you reopen Paneflow.";
const DIALOG_WIDTH: Pixels = px(460.);
const QUIET_STOP: std::time::Duration = std::time::Duration::from_secs(1);
const CARD_RADIUS: Pixels = crate::app::constants::PANE_CARD_RADIUS;

pub(crate) use crate::app::hosted_sessions::StopTarget;

fn busy_agent_counts<'a>(
    agents: impl Iterator<Item = &'a crate::ai_types::AgentSession>,
) -> (usize, usize) {
    let mut by_surface = std::collections::HashMap::new();
    let mut unbound = Vec::new();
    for agent in agents {
        match agent.surface_id {
            Some(surface) => {
                by_surface.insert(surface, agent.state);
            }
            None => unbound.push(agent.state),
        }
    }
    by_surface
        .into_values()
        .chain(unbound)
        .fold((0, 0), |(working, waiting), state| match state {
            AgentState::Thinking => (working + 1, waiting),
            AgentState::WaitingForInput => (working, waiting + 1),
            AgentState::Finished | AgentState::Errored => (working, waiting),
        })
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Running {
    sessions: usize,
    detached: usize,
}

fn quit_summary(running: Running, working: usize, waiting: usize) -> String {
    let Running { sessions, detached } = running;
    let mut text = if detached > 0 && detached == sessions {
        let count = super::plural(detached, "detached session is", "detached sessions are");
        format!("{count} running outside any tab.")
    } else {
        let count = super::plural(sessions, "session is", "sessions are");
        match detached {
            0 => format!("{count} running."),
            _ => format!("{count} running, {detached} of them detached."),
        }
    };
    match (working, waiting) {
        (0, 0) => {}
        (w, 0) => text.push_str(&format!(
            " {} working.",
            super::plural(w, "agent is", "agents are")
        )),
        (0, i) => text.push_str(&format!(
            " {} waiting for input.",
            super::plural(i, "agent is", "agents are")
        )),
        (w, i) => text.push_str(&format!(
            " {} working and {} waiting for input.",
            super::plural(w, "agent is", "agents are"),
            super::plural(i, "is", "are")
        )),
    }
    text
}

pub(crate) struct QuitDialog {
    running: Running,
    working: usize,
    waiting: usize,
    stopping: bool,
    stop_step: Option<String>,
    focused: bool,
    return_focus: crate::FocusReturn,
    server_step: Option<&'static str>,
    failure: Option<StopAllOutcome>,
    details_open: bool,
    selected: Option<QuitAction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuitFailure {
    None,
    OutOfReach,
    Unresolved,
    DurabilityOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuitAction {
    ToggleDetails,
    Cancel,
    KeepSessions,
    StopEverything,
    RetrySave,
    QuitUnsaved,
}

#[derive(Debug, PartialEq, Eq)]
struct QuitFooter {
    leading: Option<QuitAction>,
    trailing: [QuitAction; 2],
    default: QuitAction,
}

impl QuitFooter {
    fn for_exit(failure: QuitFailure) -> Self {
        use QuitAction::*;
        match failure {
            QuitFailure::OutOfReach => Self {
                leading: None,
                trailing: [Cancel, KeepSessions],
                default: KeepSessions,
            },
            QuitFailure::DurabilityOnly => Self {
                leading: Some(QuitUnsaved),
                trailing: [Cancel, RetrySave],
                default: RetrySave,
            },
            _ => Self {
                leading: Some(StopEverything),
                trailing: [Cancel, KeepSessions],
                default: KeepSessions,
            },
        }
    }

    fn focus_order(&self, body_toggle: Option<QuitAction>) -> Vec<QuitAction> {
        body_toggle
            .into_iter()
            .chain(self.leading)
            .chain(self.trailing)
            .collect()
    }
}

fn quit_action_label(action: QuitAction, failure: QuitFailure) -> &'static str {
    match (action, failure) {
        (QuitAction::ToggleDetails, _) => "Show details",
        (QuitAction::Cancel, _) => "Cancel",
        (QuitAction::KeepSessions, QuitFailure::OutOfReach) => "Quit anyway",
        (QuitAction::KeepSessions, _) => "Keep running and quit",
        (QuitAction::StopEverything, QuitFailure::None) => "Stop everything and quit",
        (QuitAction::StopEverything, _) => "Retry stopping",
        (QuitAction::RetrySave, _) => "Retry save",
        (QuitAction::QuitUnsaved, _) => "Quit anyway",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayQuit {
    StopsTheServer,
    LeavesTheServer,
}

impl PaneFlowApp {
    pub(crate) fn request_quit(&mut self, cx: &mut Context<Self>) {
        if self.quit_dialog.is_some() || self.session_exit_pending {
            return;
        }
        let unsaved = self.all_unsaved_views(cx);
        if self.ask_about_unsaved(unsaved, UnsavedContinuation::Quit, cx) {
            return;
        }
        self.request_quit_checked(cx);
    }

    pub(crate) fn request_quit_checked(&mut self, cx: &mut Context<Self>) {
        if self.quit_dialog.is_some() || self.session_exit_pending {
            return;
        }
        if self.cached_config.resolved_on_quit() == OnQuit::Keep {
            self.quit_keeping_sessions(cx);
        } else {
            self.request_stopping_everything(cx);
        }
    }

    fn request_stopping_everything(&mut self, cx: &mut Context<Self>) {
        let running = self.running_sessions(&self.live_session_targets(cx));
        if running.sessions == 0 && crate::worker_bootstrap::server_is_out_of_reach() {
            match crate::worker_bootstrap::step_of_a_server_not_stopping() {
                Some(step) => self.warn_of_programs_left(step, cx),
                None => self.quit_keeping_sessions(cx),
            }
            return;
        }
        let asks = self.cached_config.resolved_on_quit() == OnQuit::Stop
            && self.busy_agent_counts() != (0, 0);
        if !asks {
            self.exit_stopping_everything(cx);
        } else {
            self.open_exit_dialog(running, cx);
        }
    }

    pub(crate) fn request_quit_from_the_tray(&mut self, quit: TrayQuit, cx: &mut Context<Self>) {
        if self.quit_dialog.is_some() || self.session_exit_pending {
            return;
        }
        let unsaved = self.all_unsaved_views(cx);
        if self.ask_about_unsaved(unsaved, UnsavedContinuation::QuitFromTheTray(quit), cx) {
            return;
        }
        self.request_quit_from_the_tray_checked(quit, cx);
    }

    pub(crate) fn request_quit_from_the_tray_checked(
        &mut self,
        quit: TrayQuit,
        cx: &mut Context<Self>,
    ) {
        if self.quit_dialog.is_some() || self.session_exit_pending {
            return;
        }
        match quit {
            TrayQuit::StopsTheServer => self.request_stopping_everything(cx),
            TrayQuit::LeavesTheServer => {
                crate::tray::dismiss();
                self.quit_keeping_sessions(cx);
            }
        }
    }

    pub(crate) fn confirm_stopping_everything(&mut self, cx: &mut Context<Self>) {
        if self.quit_dialog.is_none() && !self.session_exit_pending {
            let running = self.running_sessions(&self.live_session_targets(cx));
            self.open_exit_dialog(running, cx);
        }
    }

    pub(crate) fn asks_before_it_quits(&self) -> bool {
        self.quit_dialog.is_some() || self.unsaved_dialog.is_some()
    }

    pub(crate) fn request_update_restart(&mut self, cx: &mut Context<Self>) {
        if self.quit_dialog.is_some() || self.session_exit_pending {
            return;
        }
        let unsaved = self.all_unsaved_views(cx);
        if self.ask_about_unsaved(unsaved, UnsavedContinuation::UpdateRestart, cx) {
            return;
        }
        self.request_update_restart_checked(cx);
    }

    pub(crate) fn request_update_restart_checked(&mut self, cx: &mut Context<Self>) {
        if self.quit_dialog.is_some() || self.session_exit_pending {
            return;
        }
        self.save_session_before_exit(cx, |app, cx| {
            app.session_exit_pending = true;
            app.finish_update_restart(cx);
        });
    }

    fn open_exit_dialog(&mut self, running: Running, cx: &mut Context<Self>) {
        let (working, waiting) = self.busy_agent_counts();
        self.quit_dialog = Some(QuitDialog {
            running,
            working,
            waiting,
            stopping: false,
            stop_step: None,
            focused: false,
            return_focus: crate::FocusReturn::default(),
            server_step: None,
            failure: None,
            details_open: false,
            selected: None,
        });
        cx.notify();
    }

    fn warn_of_programs_left(&mut self, step: &'static str, cx: &mut Context<Self>) {
        self.open_exit_dialog(Running::default(), cx);
        if let Some(dialog) = self.quit_dialog.as_mut() {
            dialog.server_step = Some(step);
        }
    }

    fn show_stop_step(&mut self, running: Running, step: String, cx: &mut Context<Self>) {
        if self.quit_dialog.is_none() {
            self.open_exit_dialog(running, cx);
            if let Some(dialog) = self.quit_dialog.as_mut() {
                dialog.stopping = true;
            }
        }
        if let Some(dialog) = self.quit_dialog.as_mut().filter(|dialog| dialog.stopping) {
            dialog.stop_step = Some(step);
            cx.notify();
        }
    }

    fn follow_stop_steps(
        &self,
        running: Running,
        steps: smol::channel::Receiver<String>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            cx.background_executor().timer(QUIET_STOP).await;
            while !steps.is_closed()
                && let Ok(step) = steps.recv().await
            {
                let shown = this.update(cx, |app, cx| app.show_stop_step(running, step, cx));
                if shown.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    fn report_stop_failure(&mut self, outcome: StopAllOutcome, cx: &mut Context<Self>) {
        log::warn!(
            "paneflow: the stop-everything exit could not be confirmed: {}",
            outcome.detail()
        );
        self.session_exit_pending = false;
        self.stopping_everything = None;
        let running = self.running_sessions(&self.live_session_targets(cx));
        let (working, waiting) = self.busy_agent_counts();
        let (details_open, return_focus) = self
            .quit_dialog
            .as_ref()
            .map_or((false, crate::FocusReturn::default()), |dialog| {
                (dialog.details_open, dialog.return_focus.clone())
            });
        self.quit_dialog = Some(QuitDialog {
            running,
            working,
            waiting,
            stopping: false,
            stop_step: None,
            focused: false,
            return_focus,
            server_step: None,
            failure: Some(outcome),
            details_open,
            selected: None,
        });
        cx.notify();
    }

    fn quit_with_unsaved_final_state(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.quit_dialog.as_ref() else {
            return;
        };
        if !dialog
            .failure
            .as_ref()
            .is_some_and(StopAllOutcome::durability_only)
        {
            return;
        }
        self.stopping_everything = Some(host_link::StoppingEverything::begin());
        self.finish_quit(cx);
    }

    fn finish_update_restart(&mut self, cx: &mut Context<Self>) {
        crate::tray::dismiss();
        match self.self_update.staged_msi.clone() {
            Some(staged) => {
                let executor = cx.background_executor().clone();
                cx.spawn(async move |this, cx: &mut AsyncApp| {
                    let result = executor
                        .spawn(async move { update::windows::msi::spawn_relay(staged) })
                        .await;
                    let _ = this.update(cx, |app, cx| match result {
                        Ok(()) => {
                            app.self_update.staged_msi = None;
                            log::info!(
                                "self-update/msi: relay spawned, quitting the app for installation"
                            );
                            app.self_update.self_update_status =
                                update::SelfUpdateStatus::Installing;
                            app.finish_quit(cx);
                        }
                        Err(err) => {
                            app.session_exit_pending = false;
                            app.quit_dialog = None;
                            app.record_update_failure("msi-relay", &err, cx);
                        }
                    });
                })
                .detach();
            }
            None => {
                log::info!("self-update: restarting the app");
                cx.restart();
            }
        }
    }

    pub(crate) fn close_quit_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.session_exit_pending
            && matches!(self.quit_dialog.as_ref(), Some(dialog) if !dialog.stopping)
        {
            if let Some(dialog) = self.quit_dialog.take() {
                self.return_focus(&dialog.return_focus, window, cx);
            }
            cx.notify();
        }
    }

    pub(super) fn busy_agent_counts(&self) -> (usize, usize) {
        busy_agent_counts(
            self.workspaces
                .iter()
                .flat_map(|ws| ws.agent_sessions.values()),
        )
    }

    pub(crate) fn live_session_targets(&self, cx: &gpui::App) -> Vec<StopTarget> {
        let mut seen = HashSet::new();
        let mut targets = Vec::new();
        for terminal in self.attached_terminals(cx) {
            let state = &terminal.read(cx).terminal;
            let Some(hosted) = state.hosted.as_ref() else {
                continue;
            };
            let live = state.exited.is_none()
                && matches!(
                    state.host_link,
                    HostLinkState::Attaching
                        | HostLinkState::Attached
                        | HostLinkState::CatchingUp
                        | HostLinkState::Reconnecting
                        | HostLinkState::WaitingForAnotherPane
                );
            if live && seen.insert(state.session_id.clone()) {
                targets.push((
                    hosted.endpoint.clone(),
                    state.session_id.clone(),
                    hosted.generation,
                ));
            }
        }
        let held = self.layout_held_sessions();
        if let Some(target) = host_link::host_endpoint() {
            for listed in self.live_owned_sessions() {
                if !held.contains(&listed.session) && seen.insert(listed.session.clone()) {
                    targets.push((
                        target.endpoint.clone(),
                        listed.session.clone(),
                        listed.generation,
                    ));
                }
            }
        }
        targets
    }

    fn running_sessions(&self, targets: &[StopTarget]) -> Running {
        let detached = self.live_detached_sessions();
        let unlisted = detached
            .iter()
            .filter(|session| targets.iter().all(|(_, target, _)| target != *session))
            .count();
        Running {
            sessions: targets.len() + unlisted,
            detached: detached.len(),
        }
    }

    fn quit_keeping_sessions(&mut self, cx: &mut Context<Self>) {
        let held = self.release_undo_window_sessions();
        if held.is_empty() {
            self.quit_now(cx);
            return;
        }
        self.session_exit_pending = true;
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            executor
                .spawn(async move { crate::app::hosted_sessions::stop_and_forget(held) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.session_exit_pending = false;
                app.quit_now(cx);
            });
        })
        .detach();
    }

    fn exit_stopping_everything(&mut self, cx: &mut Context<Self>) {
        self.save_session_before_exit(cx, move |app, cx| {
            let mut targets = app.live_session_targets(cx);
            let running = app.running_sessions(&targets);
            let endpoint = host_link::host_endpoint().map(|target| target.endpoint);
            app.session_exit_pending = true;
            app.stopping_everything = Some(host_link::StoppingEverything::begin());
            if let Some(dialog) = app.quit_dialog.as_mut() {
                dialog.stopping = true;
                dialog.stop_step = None;
                dialog.running = running;
            }
            let (step, steps) = smol::channel::unbounded();
            app.follow_stop_steps(running, steps, cx);
            targets.extend(app.release_undo_window_sessions());
            cx.notify();
            let executor = cx.background_executor().clone();
            cx.spawn(async move |this, cx: &mut AsyncApp| {
                let outcome = executor
                    .spawn(async move {
                        host_link::stop_sessions_and_shutdown(targets, endpoint, move |shown| {
                            let _ = step.try_send(shown);
                        })
                    })
                    .await;
                let _ = this.update(cx, |app, cx| {
                    if !outcome.confirmed() {
                        app.report_stop_failure(outcome, cx);
                        return;
                    }
                    app.session_exit_pending = false;
                    app.save_stopped_session_before_exit(cx, move |app, cx| {
                        app.session_exit_pending = true;
                        app.finish_quit(cx);
                    });
                    if !app.session_exit_pending {
                        app.stopping_everything = None;
                    }
                });
            })
            .detach();
        });
    }

    fn quit_now(&mut self, cx: &mut Context<Self>) {
        self.save_session_before_exit(cx, |app, cx| app.finish_quit(cx));
    }

    fn finish_quit(&mut self, cx: &mut Context<Self>) {
        if self.stopping_everything.is_some() || !self.cached_config.tray_icon_kept_on_quit() {
            crate::tray::dismiss();
        }
        self.emit_app_exited_and_flush();
        if let Some(stopping) = self.stopping_everything.take() {
            stopping.until_the_process_ends();
        }
        cx.quit();
    }

    fn quit_dialog_footer_state(&self) -> Option<(QuitFooter, Vec<QuitAction>, QuitAction)> {
        let dialog = self.quit_dialog.as_ref()?;
        let footer = QuitFooter::for_exit(quit_failure(dialog));
        let order = footer.focus_order(quit_body_toggle(dialog));
        let selected = dialog
            .selected
            .filter(|action| order.contains(action))
            .unwrap_or(footer.default);
        Some((footer, order, selected))
    }

    fn handle_quit_dialog_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(
            self.quit_dialog.as_ref(),
            None | Some(QuitDialog { stopping: true, .. })
        ) {
            return;
        }
        let Some((_, order, selected)) = self.quit_dialog_footer_state() else {
            return;
        };
        let position = order
            .iter()
            .position(|action| *action == selected)
            .unwrap_or(0);
        let backward = event.keystroke.modifiers.shift;
        let step = match event.keystroke.key.as_str() {
            "escape" => {
                self.close_quit_dialog(window, cx);
                cx.stop_propagation();
                return;
            }
            "enter" | "space" => {
                self.activate_quit_action(selected, window, cx);
                cx.stop_propagation();
                return;
            }
            "tab" if backward => order.len() - 1,
            "tab" | "right" => 1,
            "left" => order.len() - 1,
            _ => return,
        };
        if let Some(dialog) = self.quit_dialog.as_mut() {
            dialog.selected = Some(order[(position + step) % order.len()]);
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn activate_quit_action(
        &mut self,
        action: QuitAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quit_dialog.is_none() {
            return;
        };
        match action {
            QuitAction::ToggleDetails => {
                if let Some(dialog) = self.quit_dialog.as_mut() {
                    dialog.details_open = !dialog.details_open;
                    dialog.selected = Some(QuitAction::ToggleDetails);
                    cx.notify();
                }
            }
            QuitAction::Cancel => self.close_quit_dialog(window, cx),
            QuitAction::KeepSessions => self.quit_keeping_sessions(cx),
            QuitAction::StopEverything | QuitAction::RetrySave => self.exit_stopping_everything(cx),
            QuitAction::QuitUnsaved => self.quit_with_unsaved_final_state(cx),
        }
    }

    pub(crate) fn render_quit_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(dialog) = self.quit_dialog.as_mut() else {
            return div().into_any_element();
        };
        if !dialog.focused {
            dialog.focused = true;
            dialog.return_focus.capture_once(window, cx);
            self.quit_dialog_focus.focus(window, cx);
        }
        let shown_now = self.running_sessions(&self.live_session_targets(cx));
        let agents_now = self.busy_agent_counts();
        let Some(dialog) = self.quit_dialog.as_ref() else {
            return div().into_any_element();
        };
        let (running, (working, waiting)) = if dialog.failure.is_none() {
            (shown_now, agents_now)
        } else {
            (dialog.running, (dialog.working, dialog.waiting))
        };
        let ui = crate::theme::active_palette();
        let stopping = dialog.stopping;
        let failure = dialog.failure.clone();
        let durability_only = failure
            .as_ref()
            .is_some_and(StopAllOutcome::durability_only);
        let (question, explanation_text): (&str, String) = match &failure {
            _ if stopping && dialog.stop_step.is_some() => (
                "Quit Paneflow?",
                dialog.stop_step.clone().unwrap_or_default(),
            ),
            None if dialog.server_step.is_some() => {
                ("Quit Paneflow?", PROGRAMS_KEEP_RUNNING.to_string())
            }
            None => ("Stop everything and quit?", STOPPING_ENDS_ALL.to_string()),
            Some(outcome) if durability_only => (
                "Unable to save session state",
                format!("{} Retry, or quit anyway.", outcome.summary()),
            ),
            Some(outcome) => (
                "Some sessions may still be running",
                format!(
                    "{} Retry, or quit and leave them running.",
                    outcome.summary()
                ),
            ),
        };
        let summary = if stopping && dialog.running.sessions == 0 {
            "Stopping the server...".to_string()
        } else if stopping {
            format!(
                "Stopping {}...",
                super::plural(dialog.running.sessions, "session", "sessions")
            )
        } else if durability_only {
            "All sessions stopped.".to_string()
        } else if let Some(step) = dialog.server_step {
            step.to_string()
        } else if failure.is_none() && running.sessions == 0 {
            "Programs are still running.".to_string()
        } else {
            quit_summary(running, working, waiting)
        };

        let header =
            modal_header(ui, question, summary.clone()).debug_selector(move || summary.clone());

        let explanation = div()
            .px(MODAL_PADDING)
            .pb(px(14.))
            .text_size(BODY)
            .line_height(px(18.))
            .text_color(ui.text_muted_color)
            .debug_selector(|| explanation_text.clone())
            .child(explanation_text);

        let failure_state = quit_failure(dialog);
        let Some((footer_actions, _, selected)) = self.quit_dialog_footer_state() else {
            return div().into_any_element();
        };
        let details_open = dialog.details_open;
        let details = failure
            .as_ref()
            .filter(|_| quit_details_shown(dialog))
            .map(|outcome| {
                let trigger = div()
                    .id(quit_action_id(QuitAction::ToggleDetails))
                    .relative()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .cursor(CursorStyle::Arrow)
                    .text_size(LABEL_SM)
                    .text_color(ui.text_muted_color)
                    .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.activate_quit_action(QuitAction::ToggleDetails, window, cx);
                        cx.stop_propagation();
                    }))
                    .child(
                        svg()
                            .path(if details_open {
                                "icons/chevron-down.svg"
                            } else {
                                "icons/chevron-right.svg"
                            })
                            .size(px(12.))
                            .flex_none()
                            .text_color(ui.text_muted_color),
                    )
                    .child(if details_open {
                        "Hide details"
                    } else {
                        quit_action_label(QuitAction::ToggleDetails, failure_state)
                    })
                    .when(selected == QuitAction::ToggleDetails, |row| {
                        row.child(quit_focus_ring(px(QUIT_DETAILS_TRIGGER_RADIUS), ui))
                    });
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(8.))
                    .px(MODAL_PADDING)
                    .pb(px(14.))
                    .child(trigger)
                    .when(details_open, |block| {
                        block.child(
                            menu_panel(div().id("quit-dialog-details-text"), ui)
                                .w_full()
                                .max_h(QUIT_DETAILS_MAX_HEIGHT)
                                .overflow_x_hidden()
                                .overflow_y_scroll()
                                .children(outcome.detail_lines().into_iter().map(|line| {
                                    div()
                                        .min_w_0()
                                        .px(px(3.))
                                        .font_family(QUIT_DETAILS_FONT)
                                        .text_size(LABEL_SM)
                                        .line_height(QUIT_DETAILS_LINE_HEIGHT)
                                        .text_color(ui.text_color)
                                        .child(line)
                                })),
                        )
                    })
            });

        let mut button = |action: QuitAction| {
            let label = quit_action_label(action, failure_state);
            let id = quit_action_id(action);
            let on_click = cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.activate_quit_action(action, window, cx);
                cx.stop_propagation();
            });
            let control = if action == footer_actions.default && action != QuitAction::Cancel {
                solid_button(id, label, switch_blue())
                    .on_activate(on_click)
                    .into_any_element()
            } else if matches!(action, QuitAction::StopEverything | QuitAction::QuitUnsaved) {
                destructive_button(id, label)
                    .on_activate(on_click)
                    .into_any_element()
            } else {
                secondary_button(id, label, ui, on_click).into_any_element()
            };
            div()
                .relative()
                .flex_none()
                .debug_selector(|| id.to_string())
                .child(control)
                .when(selected == action, |slot| {
                    slot.child(quit_focus_ring(crate::ui_primitives::ROW_RADIUS, ui))
                })
                .into_any_element()
        };
        let leading = footer_actions.leading.map(&mut button);
        let trailing = footer_actions.trailing.map(&mut button);
        let footer = modal_footer().when(!stopping, |footer| {
            footer
                .children(leading)
                .child(div().flex_1())
                .children(trailing)
        });

        let card = modal_card(
            "quit-dialog",
            DIALOG_WIDTH,
            CARD_RADIUS,
            ui,
            div()
                .child(header)
                .child(explanation)
                .children(details)
                .child(footer),
        )
        .track_focus(&self.quit_dialog_focus)
        .on_key_down(cx.listener(Self::handle_quit_dialog_key_down));

        modal_backdrop(
            "quit-dialog-backdrop",
            card,
            cx.listener(|this, _, window, cx| {
                this.close_quit_dialog(window, cx);
            }),
        )
    }
}

const QUIT_FOCUS_RING_GAP: f32 = 3.;
const QUIT_DETAILS_TRIGGER_RADIUS: f32 = 4.;
const QUIT_DETAILS_MAX_HEIGHT: Pixels = px(160.);
const QUIT_DETAILS_LINE_HEIGHT: Pixels = px(16.);
const QUIT_DETAILS_FONT: &str = "Geist Mono";

fn quit_failure(dialog: &QuitDialog) -> QuitFailure {
    match &dialog.failure {
        None if dialog.server_step.is_some() => QuitFailure::OutOfReach,
        None => QuitFailure::None,
        Some(outcome) if outcome.durability_only() => QuitFailure::DurabilityOnly,
        Some(_) => QuitFailure::Unresolved,
    }
}

fn quit_details_shown(dialog: &QuitDialog) -> bool {
    !dialog.stopping && dialog.failure.is_some()
}

fn quit_body_toggle(dialog: &QuitDialog) -> Option<QuitAction> {
    quit_details_shown(dialog).then_some(QuitAction::ToggleDetails)
}

fn quit_action_id(action: QuitAction) -> &'static str {
    match action {
        QuitAction::ToggleDetails => "quit-dialog-details",
        QuitAction::Cancel => "quit-dialog-cancel",
        QuitAction::KeepSessions => "quit-dialog-keep",
        QuitAction::StopEverything => "quit-dialog-stop",
        QuitAction::RetrySave => "quit-dialog-retry-save",
        QuitAction::QuitUnsaved => "quit-dialog-unsaved",
    }
}

fn quit_focus_ring(radius: Pixels, ui: crate::theme::ColorPalette) -> impl IntoElement {
    let gap = px(QUIT_FOCUS_RING_GAP);
    div()
        .absolute()
        .top(-gap)
        .right(-gap)
        .bottom(-gap)
        .left(-gap)
        .child(crate::ui_primitives::squircle::squircle_border(
            radius + gap,
            px(1.),
            ui.outline_color.opacity(0.35),
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running(sessions: usize, detached: usize) -> Running {
        Running { sessions, detached }
    }

    #[test]
    fn an_agent_listed_under_two_workspaces_is_counted_once() {
        let agent = |surface: u64, state: AgentState| {
            let mut session = crate::ai_types::AgentSession::new(
                crate::agent_launcher::TerminalAgent::ClaudeCode,
                state,
            );
            session.surface_id = Some(surface);
            session
        };
        let source = [agent(7, AgentState::Thinking)];
        let dest = [
            agent(7, AgentState::Thinking),
            agent(8, AgentState::WaitingForInput),
        ];
        assert_eq!(busy_agent_counts(source.iter().chain(dest.iter())), (1, 1));
    }

    #[test]
    fn summary_counts_sessions_and_agents_in_plain_words() {
        assert_eq!(quit_summary(running(1, 0), 0, 0), "1 session is running.");
        assert_eq!(
            quit_summary(running(3, 0), 2, 0),
            "3 sessions are running. 2 agents are working."
        );
        assert_eq!(
            quit_summary(running(2, 0), 0, 1),
            "2 sessions are running. 1 agent is waiting for input."
        );
        assert_eq!(
            quit_summary(running(4, 0), 1, 2),
            "4 sessions are running. 1 agent is working and 2 are waiting for input."
        );
        assert_eq!(
            quit_summary(running(3, 1), 0, 0),
            "3 sessions are running, 1 of them detached."
        );
    }

    #[test]
    fn the_enter_default_is_the_emphasized_action_and_the_destructive_one_stands_apart() {
        use QuitAction::*;
        let quit = QuitFooter::for_exit(QuitFailure::Unresolved);
        assert_eq!(quit.leading, Some(StopEverything));
        assert_eq!(quit.trailing, [Cancel, KeepSessions]);
        assert_eq!(quit.default, KeepSessions);
        assert_eq!(
            quit.focus_order(Some(ToggleDetails)),
            vec![ToggleDetails, StopEverything, Cancel, KeepSessions]
        );

        let unsaved = QuitFooter::for_exit(QuitFailure::DurabilityOnly);
        assert_eq!(unsaved.default, RetrySave);
        assert_eq!(
            unsaved.focus_order(Some(ToggleDetails)),
            vec![ToggleDetails, QuitUnsaved, Cancel, RetrySave]
        );
    }

    #[test]
    fn only_a_failure_offers_details_and_they_start_collapsed() {
        let dialog = |stopping, failure: Option<StopAllOutcome>| QuitDialog {
            running: running(1, 0),
            working: 0,
            waiting: 0,
            stopping,
            stop_step: None,
            focused: false,
            return_focus: crate::FocusReturn::default(),
            server_step: None,
            failure,
            details_open: false,
            selected: None,
        };
        let unsaved = StopAllOutcome {
            unsaved: vec![(
                paneflow_config::schema::SessionId::new(),
                "disk full".into(),
            )],
            ..StopAllOutcome::default()
        };
        assert_eq!(quit_body_toggle(&dialog(false, None)), None);

        let failed = dialog(false, Some(unsaved.clone()));
        assert_eq!(quit_body_toggle(&failed), Some(QuitAction::ToggleDetails));
        assert!(!failed.details_open, "details start collapsed");
        assert_eq!(
            quit_body_toggle(&dialog(true, Some(unsaved))),
            None,
            "nothing to toggle while the stop runs"
        );
    }
}
