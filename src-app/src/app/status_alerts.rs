use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::{App, Context, Entity, Window};
use paneflow_api::methods::facts::exit_code_text;
use paneflow_config::schema::{NotificationSound, NotificationsConfig};
use paneflow_host::pane_facts::ProgramRecord;
use paneflow_sound::Cue;

use crate::PaneFlowApp;
use crate::agents::notifications::{self as desktop, Toast};
use crate::app::declared_status::{is_hidden_control, truncate_chars};
use crate::pane_state::PaneState;
use crate::terminal::TerminalView;

const WORKING_SOUND_INTERVAL: Duration = Duration::from_secs(2);
const FAILURE_TOLD_FOR: Duration = Duration::from_secs(10);
const TOAST_TEXT_MAX_CHARS: usize = 300;
const UNNAMED_PROGRAM: &str = "A program";
const UNNAMED_TERMINAL: &str = "Terminal";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hearing {
    Announced,
    AlreadyKnown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Reported {
    state: PaneState,
    updated_at_ms: u64,
}

impl Reported {
    fn of(record: &ProgramRecord) -> Self {
        Self {
            state: PaneState::of_record(&record.state),
            updated_at_ms: record.updated_at_ms,
        }
    }

    fn arrives_after(self, before: Option<Self>) -> bool {
        self.state != PaneState::Idle
            && before.is_none_or(|before| {
                before.state != self.state
                    || (self.state == PaneState::Done && before.updated_at_ms != self.updated_at_ms)
            })
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Arrival {
    surface_id: u64,
    state: PaneState,
    record: ProgramRecord,
    speaks_for_the_pane: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToastKind {
    Status(PaneState),
    Terminal,
}

#[derive(Default)]
pub(crate) struct StatusAlerts {
    surfaces: HashMap<u64, HashMap<String, Reported>>,
    toasts: HashMap<u64, ToastKind>,
    working_heard_at: HashMap<u64, Instant>,
    failed_at: HashMap<u64, Instant>,
    finish_step: u8,
    pub(crate) badge: crate::app::taskbar_badge::TaskbarBadge,
}

impl StatusAlerts {
    pub(crate) fn observe(&mut self, surface_id: u64, records: &[ProgramRecord]) -> Vec<Arrival> {
        let has_main_record = records.iter().any(|record| record.id.is_empty());
        let next: HashMap<String, Reported> = records
            .iter()
            .map(|record| (record.id.clone(), Reported::of(record)))
            .collect();
        let held = self.surfaces.insert(surface_id, next).unwrap_or_default();
        records
            .iter()
            .filter(|record| Reported::of(record).arrives_after(held.get(&record.id).copied()))
            .map(|record| Arrival {
                surface_id,
                state: PaneState::of_record(&record.state),
                record: record.clone(),
                speaks_for_the_pane: record.id.is_empty() || !has_main_record,
            })
            .collect()
    }

    fn status_toast_is_over(&self, surface_id: u64, records: &[ProgramRecord]) -> bool {
        let Some(ToastKind::Status(shown)) = self.toasts.get(&surface_id) else {
            return false;
        };
        let now = records
            .iter()
            .filter(|record| record.id.is_empty() || records.iter().all(|r| !r.id.is_empty()))
            .map(|record| PaneState::of_record(&record.state))
            .max()
            .unwrap_or_default();
        now != *shown && !(*shown == PaneState::Done && now == PaneState::Idle)
    }

    fn failure_is_known(&self, surface_id: u64, now: Instant) -> bool {
        self.failed_at
            .get(&surface_id)
            .is_some_and(|at| now.saturating_duration_since(*at) < FAILURE_TOLD_FOR)
            || self.surfaces.get(&surface_id).is_some_and(|records| {
                records
                    .values()
                    .any(|record| record.state == PaneState::Error)
            })
    }

    fn next_finish_step(&mut self) -> u8 {
        let step = self.finish_step;
        self.finish_step = (step + 1) % paneflow_sound::FINISH_STEPS;
        step
    }

    fn working_may_sound(&mut self, surface_id: u64, now: Instant) -> bool {
        let quiet = self
            .working_heard_at
            .get(&surface_id)
            .is_some_and(|at| now.saturating_duration_since(*at) < WORKING_SOUND_INTERVAL);
        if !quiet {
            self.working_heard_at.insert(surface_id, now);
        }
        !quiet
    }
}

pub(crate) fn status_shown(notifications: &NotificationsConfig, state: PaneState) -> bool {
    match state {
        PaneState::Idle => true,
        PaneState::Done => notifications.done_enabled(),
        PaneState::Working => notifications.working_enabled(),
        PaneState::Error => notifications.error_enabled(),
        PaneState::Blocked => notifications.blocked_enabled(),
    }
}

fn status_sound(notifications: &NotificationsConfig, state: PaneState) -> NotificationSound {
    match state {
        PaneState::Idle => NotificationSound::None,
        PaneState::Done => notifications.done_sound(),
        PaneState::Working => notifications.working_sound(),
        PaneState::Error => notifications.error_sound(),
        PaneState::Blocked => notifications.blocked_sound(),
    }
}

fn sound_rank(state: PaneState) -> u8 {
    match state {
        PaneState::Idle => 0,
        PaneState::Working => 1,
        PaneState::Done => 2,
        PaneState::Error => 3,
        PaneState::Blocked => 4,
    }
}

fn cue_of(sound: NotificationSound, finish_step: impl FnOnce() -> u8) -> Option<Cue> {
    Some(match sound {
        NotificationSound::None => return None,
        NotificationSound::Attention => Cue::Attention,
        NotificationSound::Warning => Cue::Warning,
        NotificationSound::Error => Cue::Error,
        NotificationSound::Success => Cue::Finished {
            step: finish_step(),
        },
        NotificationSound::Ready => Cue::Ready,
        NotificationSound::Loading => Cue::Loading,
        NotificationSound::Tap => Cue::Tap,
    })
}

#[cfg(not(test))]
fn play(cue: Cue, volume: f32) {
    paneflow_sound::play(cue, volume);
}

#[cfg(test)]
thread_local! {
    static PLAYED: std::cell::RefCell<Vec<Cue>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn play(cue: Cue, volume: f32) {
    if volume > 0. {
        PLAYED.with(|played| played.borrow_mut().push(cue));
    }
}

#[cfg(test)]
pub(crate) fn take_played_cues() -> Vec<Cue> {
    PLAYED.with(|played| std::mem::take(&mut *played.borrow_mut()))
}

fn is_private_use(c: char) -> bool {
    matches!(u32::from(c), 0xE000..=0xF8FF | 0xF_0000..=0xF_FFFD | 0x10_0000..=0x10_FFFD)
}

fn toast_text(raw: &str) -> Option<String> {
    let visible: String = raw
        .chars()
        .filter(|c| !is_hidden_control(*c) && !is_private_use(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let line = visible.split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty()).then(|| truncate_chars(&line, TOAST_TEXT_MAX_CHARS))
}

fn status_wording(state: PaneState, kind: Option<&str>) -> &'static str {
    match (state, kind) {
        (PaneState::Blocked, Some("permission")) => "Waiting for permission",
        (PaneState::Blocked, Some("question")) => "Waiting for an answer",
        (PaneState::Blocked, Some("auth")) => "Waiting for a password",
        (PaneState::Blocked, _) => "Waiting for you",
        (PaneState::Error, _) => "Failed",
        (PaneState::Done, _) => "Done",
        (PaneState::Working, _) => "Working",
        (PaneState::Idle, _) => "Idle",
    }
}

fn status_toast_text(
    record: &ProgramRecord,
    state: PaneState,
    agent: Option<crate::agent_launcher::TerminalAgent>,
    workspace_title: &str,
    space: Option<&str>,
) -> (String, String) {
    let reported = toast_text(&record.app);
    let program = agent
        .filter(|agent| {
            reported
                .as_deref()
                .is_none_or(|app| app.eq_ignore_ascii_case(agent.binary()))
        })
        .map(|agent| agent.display_name().to_string())
        .or(reported)
        .or_else(|| toast_text(&record.title))
        .unwrap_or_else(|| UNNAMED_PROGRAM.to_string());
    let detail = toast_text(&record.message)
        .or_else(|| toast_text(&record.title).filter(|title| *title != program))
        .or_else(|| toast_text(workspace_title));
    let heading = format!(
        "{program} - {}",
        status_wording(state, record.kind.as_deref())
    );
    (heading, in_space(space, detail))
}

fn in_space(space: Option<&str>, detail: Option<String>) -> String {
    match (space.and_then(toast_text), detail) {
        (Some(space), Some(detail)) => format!("{space} · {detail}"),
        (Some(only), None) | (None, Some(only)) => only,
        (None, None) => String::new(),
    }
}

impl PaneFlowApp {
    fn main_window_active(&self, cx: &App) -> bool {
        cx.windows().into_iter().any(|window| {
            window.downcast::<PaneFlowApp>().is_some()
                && desktop::is_window_active(window.window_id())
        })
    }

    fn surfaces_of_viewed_tab(&self, cx: &App) -> HashSet<u64> {
        if !self.main_window_active(cx) || self.settings_section.is_some() {
            return HashSet::new();
        }
        self.active_workspace()
            .map(|workspace| workspace.active_tab().surface_ids(cx).into_iter().collect())
            .unwrap_or_default()
    }

    fn tab_is_muted(&self, surface_id: u64, cx: &App) -> bool {
        self.workspace_id_for_surface(surface_id, cx)
            .is_some_and(|ws_id| self.surface_is_muted(ws_id, surface_id, cx))
    }

    pub(crate) fn take_program_status(
        &mut self,
        reported: &[(u64, Vec<ProgramRecord>)],
        live: &HashSet<u64>,
        hearing: Hearing,
        cx: &mut Context<Self>,
    ) {
        let mut arrivals = Vec::new();
        for (surface_id, records) in reported {
            arrivals.extend(self.status_alerts.observe(*surface_id, records));
            if self
                .status_alerts
                .status_toast_is_over(*surface_id, records)
            {
                self.withdraw_system_toast(*surface_id, cx);
            }
        }
        let closed: Vec<u64> = self
            .status_alerts
            .toasts
            .keys()
            .filter(|surface_id| !live.contains(surface_id))
            .copied()
            .collect();
        for surface_id in closed {
            self.withdraw_system_toast(surface_id, cx);
        }
        let alerts = &mut self.status_alerts;
        alerts.surfaces.retain(|id, _| live.contains(id));
        alerts.working_heard_at.retain(|id, _| live.contains(id));
        alerts.failed_at.retain(|id, _| live.contains(id));
        if hearing == Hearing::Announced && !arrivals.is_empty() {
            self.announce(&arrivals, cx);
        }
    }

    fn announce(&mut self, arrivals: &[Arrival], cx: &mut Context<Self>) {
        let notifications = self.cached_config.notifications;
        let viewed = self.surfaces_of_viewed_tab(cx);
        let mut loudest: Option<(PaneState, u64)> = None;
        for arrival in arrivals {
            let surface_id = arrival.surface_id;
            if arrival.state == PaneState::Error {
                self.status_alerts
                    .failed_at
                    .insert(surface_id, Instant::now());
            }
            if !status_shown(&notifications, arrival.state) || self.tab_is_muted(surface_id, cx) {
                continue;
            }
            if !viewed.contains(&surface_id)
                && loudest.is_none_or(|(held, _)| sound_rank(arrival.state) > sound_rank(held))
            {
                loudest = Some((arrival.state, surface_id));
            }
            if arrival.speaks_for_the_pane {
                self.toast_status(arrival, cx);
            }
        }
        if let Some((state, surface_id)) = loudest {
            self.sound_status(surface_id, state);
        }
    }

    fn sound_status(&mut self, surface_id: u64, state: PaneState) {
        if state == PaneState::Working
            && !self
                .status_alerts
                .working_may_sound(surface_id, Instant::now())
        {
            return;
        }
        let notifications = self.cached_config.notifications;
        self.play_sound(status_sound(&notifications, state));
    }

    fn play_sound(&mut self, sound: NotificationSound) {
        let volume = self.cached_config.notifications.audible_volume();
        let alerts = &mut self.status_alerts;
        if let Some(cue) = cue_of(sound, || alerts.next_finish_step()) {
            play(cue, volume);
        }
    }

    pub(crate) fn preview_sound(&self, sound: NotificationSound) {
        if let Some(cue) = cue_of(sound, || 0) {
            play(cue, self.cached_config.notifications.audible_volume());
        }
    }

    pub(crate) fn preview_terminal_bell(&self) {
        play(
            Cue::TerminalBell,
            self.cached_config.notifications.audible_volume(),
        );
    }

    fn may_toast(&self) -> bool {
        self.cached_config.system_notifications_enabled() && !desktop::window_active()
    }

    fn toast_status(&mut self, arrival: &Arrival, cx: &mut Context<Self>) {
        if !arrival.state.can_be_marked_unread() || !self.may_toast() {
            return;
        }
        let surface_id = arrival.surface_id;
        let agent = self
            .terminal_for_surface(surface_id)
            .and_then(|terminal| terminal.read(cx).terminal.detected_agent);
        let Some(workspace) = self
            .workspace_id_for_surface(surface_id, cx)
            .and_then(|id| self.workspaces.iter().find(|workspace| workspace.id == id))
        else {
            return;
        };
        let (title, body) = status_toast_text(
            &arrival.record,
            arrival.state,
            agent,
            &workspace.title,
            crate::app::spaces::declared_space_label(&self.cached_config, workspace),
        );
        self.show_system_toast(
            surface_id,
            ToastKind::Status(arrival.state),
            title,
            body,
            cx,
        );
    }

    fn show_system_toast(
        &mut self,
        surface_id: u64,
        kind: ToastKind,
        title: String,
        body: String,
        cx: &App,
    ) {
        self.status_alerts.toasts.insert(surface_id, kind);
        desktop::show(
            Toast {
                tag: desktop::surface_tag(surface_id),
                title,
                body,
                urgent: matches!(
                    kind,
                    ToastKind::Status(PaneState::Blocked | PaneState::Error)
                ),
            },
            cx,
        );
    }

    fn withdraw_system_toast(&mut self, surface_id: u64, cx: &App) {
        if self.status_alerts.toasts.remove(&surface_id).is_some() {
            desktop::withdraw(&desktop::surface_tag(surface_id), cx);
        }
    }

    pub(crate) fn withdraw_viewed_toasts(&mut self, cx: &App) {
        if self.status_alerts.toasts.is_empty() {
            return;
        }
        for surface_id in self.surfaces_of_viewed_tab(cx) {
            self.withdraw_system_toast(surface_id, cx);
        }
    }

    pub(crate) fn announce_worker_status(
        &mut self,
        surface_id: u64,
        state: PaneState,
        runtime_label: &str,
        body: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if state == PaneState::Error {
            self.status_alerts
                .failed_at
                .insert(surface_id, Instant::now());
        }
        if !status_shown(&self.cached_config.notifications, state)
            || self.tab_is_muted(surface_id, cx)
        {
            return;
        }
        if !self.surfaces_of_viewed_tab(cx).contains(&surface_id) {
            self.sound_status(surface_id, state);
        }
        if !self.may_toast() {
            return;
        }
        let Some(workspace) = self
            .workspace_id_for_surface(surface_id, cx)
            .and_then(|id| self.workspaces.iter().find(|workspace| workspace.id == id))
        else {
            return;
        };
        let program = toast_text(runtime_label).unwrap_or_else(|| UNNAMED_PROGRAM.to_string());
        let title = format!("{program} - {}", status_wording(state, None));
        let body = in_space(
            crate::app::spaces::declared_space_label(&self.cached_config, workspace),
            body.and_then(toast_text)
                .or_else(|| toast_text(&workspace.title)),
        );
        self.show_system_toast(surface_id, ToastKind::Terminal, title, body, cx);
    }

    pub(crate) fn announce_agent_exit(
        &mut self,
        agent: crate::agent_launcher::TerminalAgent,
        surface_id: u64,
        exit_code: i32,
        cx: &mut Context<Self>,
    ) {
        let already_failed = self
            .status_alerts
            .failure_is_known(surface_id, Instant::now());
        if already_failed
            || !self.cached_config.notifications.error_enabled()
            || self.tab_is_muted(surface_id, cx)
        {
            return;
        }
        if !self.surfaces_of_viewed_tab(cx).contains(&surface_id) {
            self.sound_status(surface_id, PaneState::Error);
        }
        if !self.may_toast() {
            return;
        }
        let Some(workspace) = self
            .workspace_id_for_surface(surface_id, cx)
            .and_then(|id| self.workspaces.iter().find(|workspace| workspace.id == id))
        else {
            return;
        };
        let origin = in_space(
            crate::app::spaces::declared_space_label(&self.cached_config, workspace),
            toast_text(&workspace.title),
        );
        self.show_system_toast(
            surface_id,
            ToastKind::Terminal,
            format!("{} - Exited unexpectedly", agent.display_name()),
            format!(
                "{origin}: exited with code {}",
                exit_code_text(i64::from(exit_code))
            ),
            cx,
        );
    }

    pub(crate) fn show_terminal_notification(
        &mut self,
        terminal: &Entity<TerminalView>,
        title: &str,
        body: &str,
        cx: &mut Context<Self>,
    ) {
        let surface_id = terminal.read(cx).surface_id();
        if !self
            .cached_config
            .notifications
            .terminal_notifications_enabled()
            || self.tab_is_muted(surface_id, cx)
            || self.surfaces_of_viewed_tab(cx).contains(&surface_id)
        {
            return;
        }
        let title = toast_text(title)
            .or_else(|| toast_text(&crate::pane::Pane::terminal_surface_title(terminal, cx)))
            .unwrap_or_else(|| UNNAMED_TERMINAL.to_string());
        self.play_sound(NotificationSound::Ready);
        self.show_system_toast(
            surface_id,
            ToastKind::Terminal,
            title,
            toast_text(body).unwrap_or_default(),
            cx,
        );
    }

    pub(crate) fn show_remote_notification(
        &mut self,
        (host, surface_id): (&str, u64),
        terminal: &Entity<TerminalView>,
        (title, body): (&str, &str),
        cx: &mut Context<Self>,
    ) {
        let is_viewed = self.main_window_active(cx)
            && self.settings_section.is_none()
            && self.remote_hosts.shown_host() == Some(host);
        if is_viewed
            || self.remote_hosts.shown_tab_is_muted()
            || !self
                .cached_config
                .notifications
                .terminal_notifications_enabled()
        {
            return;
        }
        let title = toast_text(title)
            .or_else(|| toast_text(&crate::pane::Pane::terminal_surface_title(terminal, cx)))
            .unwrap_or_else(|| UNNAMED_TERMINAL.to_string());
        self.play_sound(NotificationSound::Ready);
        desktop::show(
            Toast {
                tag: desktop::remote_surface_tag(host, surface_id),
                title,
                body: toast_text(body).unwrap_or_default(),
                urgent: false,
            },
            cx,
        );
    }

    pub(crate) fn ring_terminal_bell(&mut self, surface_id: u64, cx: &App) {
        if self.cached_config.notifications.terminal_bell_enabled()
            && !self.tab_is_muted(surface_id, cx)
        {
            self.preview_terminal_bell();
        }
    }

    pub(crate) fn progress_started(
        &mut self,
        terminal: &Entity<TerminalView>,
        cx: &mut Context<Self>,
    ) {
        let view = terminal.read(cx);
        let surface_id = view.surface_id();
        let already_working = view
            .terminal
            .pane_facts
            .program_records
            .iter()
            .any(|record| PaneState::of_record(&record.state) == PaneState::Working);
        if already_working
            || !self.cached_config.notifications.working_enabled()
            || self.tab_is_muted(surface_id, cx)
            || self.surfaces_of_viewed_tab(cx).contains(&surface_id)
        {
            return;
        }
        self.sound_status(surface_id, PaneState::Working);
    }

    pub(crate) fn open_surface_from_a_toast(
        &mut self,
        surface_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.status_alerts.toasts.remove(&surface_id);
        if self.settings_section.is_some() {
            self.close_settings(cx);
        }
        self.focus_agent_surface(surface_id, window, cx);
        cx.notify();
    }

    pub(crate) fn tabs_that_need_you(&self, cx: &App) -> usize {
        let viewing = self.main_window_active(cx) && self.settings_section.is_none();
        let shown = self.shown_workspace_idx().filter(|_| viewing);
        self.workspaces
            .iter()
            .enumerate()
            .filter(|(_, workspace)| !workspace.muted)
            .flat_map(|(ws_idx, workspace)| {
                let viewed_tab = (shown == Some(ws_idx)).then(|| workspace.active_tab_idx());
                workspace
                    .tabs()
                    .iter()
                    .enumerate()
                    .filter(move |(tab_idx, tab)| viewed_tab != Some(*tab_idx) && !tab.muted)
                    .map(|(_, tab)| tab)
            })
            .filter(|tab| crate::pane_state::of_tab(tab, cx).can_be_marked_unread())
            .count()
    }

    pub(crate) fn sync_taskbar_badge(&mut self, cx: &App) {
        let count = if self.cached_config.notifications.taskbar_badge_enabled() {
            self.tabs_that_need_you(cx)
        } else {
            0
        };
        self.status_alerts.badge.show(count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_launcher::TerminalAgent;

    fn record(id: &str, state: &str, updated_at_ms: u64) -> ProgramRecord {
        serde_json::from_value(serde_json::json!({
            "id": id, "state": state, "updated_at_ms": updated_at_ms,
        }))
        .expect("a record")
    }

    fn arriving(alerts: &mut StatusAlerts, records: &[ProgramRecord]) -> Vec<PaneState> {
        alerts
            .observe(1, records)
            .iter()
            .map(|arrival| arrival.state)
            .collect()
    }

    #[test]
    fn a_state_arrives_when_it_changes_and_a_finish_when_it_is_newer() {
        let mut alerts = StatusAlerts::default();
        for (state, at, expected) in [
            ("idle", 1, vec![]),
            ("working", 2, vec![PaneState::Working]),
            ("working", 3, vec![]),
            ("blocked", 4, vec![PaneState::Blocked]),
            ("blocked", 5, vec![]),
            ("done", 6, vec![PaneState::Done]),
            ("done", 6, vec![]),
            ("done", 7, vec![PaneState::Done]),
            ("idle", 8, vec![]),
            ("error", 9, vec![PaneState::Error]),
        ] {
            assert_eq!(
                arriving(&mut alerts, &[record("", state, at)]),
                expected,
                "{state} at {at}"
            );
        }
    }

    #[test]
    fn a_helper_record_speaks_for_the_pane_only_without_a_main_record() {
        let speaks = |records: &[ProgramRecord]| {
            StatusAlerts::default()
                .observe(1, records)
                .iter()
                .map(|arrival| arrival.speaks_for_the_pane)
                .collect::<Vec<_>>()
        };
        assert_eq!(speaks(&[record("build", "done", 1)]), [true]);
        assert_eq!(
            speaks(&[record("", "working", 1), record("sub", "done", 1)]),
            [true, false]
        );
    }

    #[test]
    fn the_finish_melody_climbs_one_step_per_finish_and_starts_over() {
        let mut alerts = StatusAlerts::default();
        let steps: Vec<u8> = (0..=paneflow_sound::FINISH_STEPS)
            .map(|_| alerts.next_finish_step())
            .collect();
        assert_eq!(steps, [0, 1, 2, 3, 0]);
    }

    #[test]
    fn a_progress_bar_and_its_working_record_sound_once() {
        let mut alerts = StatusAlerts::default();
        let start = Instant::now();
        assert!(alerts.working_may_sound(1, start));
        assert!(!alerts.working_may_sound(1, start + Duration::from_millis(50)));
        assert!(alerts.working_may_sound(2, start));
        assert!(alerts.working_may_sound(1, start + WORKING_SOUND_INTERVAL));
    }

    #[test]
    fn an_agent_that_reported_its_failure_does_not_announce_its_exit_too() {
        let now = Instant::now();
        let mut alerts = StatusAlerts::default();
        assert!(!alerts.failure_is_known(1, now));
        alerts.observe(1, &[record("", "error", 1)]);
        assert!(alerts.failure_is_known(1, now));
        alerts.observe(1, &[]);
        assert!(!alerts.failure_is_known(1, now));
        alerts.failed_at.insert(1, now);
        assert!(alerts.failure_is_known(1, now));
        assert!(!alerts.failure_is_known(1, now + FAILURE_TOLD_FOR));
    }

    #[test]
    fn a_status_toast_names_the_program_the_reason_and_the_message() {
        let mut asking = record("", "blocked", 1);
        asking.kind = Some("permission".to_string());
        asking.app = "claude".to_string();
        asking.message = "Run \u{202E}`cargo test`?\nIn api\u{E0B0}".to_string();
        assert_eq!(
            status_toast_text(
                &asking,
                PaneState::Blocked,
                Some(TerminalAgent::ClaudeCode),
                "backend",
                Some("Work"),
            ),
            (
                "Claude Code - Waiting for permission".to_string(),
                "Work · Run `cargo test`? In api".to_string()
            )
        );

        let mut build = record("", "done", 1);
        build.title = "make all".to_string();
        assert_eq!(
            status_toast_text(&build, PaneState::Done, None, "backend", None),
            ("make all - Done".to_string(), "backend".to_string())
        );

        let long = ProgramRecord {
            message: "é".repeat(400),
            ..record("", "error", 1)
        };
        let (heading, body) = status_toast_text(&long, PaneState::Error, None, "", None);
        assert_eq!(heading, "A program - Failed");
        assert_eq!(body.chars().count(), TOAST_TEXT_MAX_CHARS);
        assert!(body.ends_with('…'));
    }

    #[test]
    fn a_status_toast_ends_when_its_state_does_except_a_finish_going_idle() {
        let shown = |state| StatusAlerts {
            toasts: HashMap::from([(1, ToastKind::Status(state))]),
            ..StatusAlerts::default()
        };
        let over = |state, records: &[ProgramRecord]| shown(state).status_toast_is_over(1, records);
        assert!(!over(PaneState::Blocked, &[record("", "blocked", 1)]));
        assert!(over(PaneState::Blocked, &[record("", "working", 2)]));
        assert!(over(PaneState::Blocked, &[]));
        assert!(!over(PaneState::Done, &[record("", "idle", 2)]));
        assert!(over(PaneState::Done, &[record("", "working", 2)]));
    }
}
