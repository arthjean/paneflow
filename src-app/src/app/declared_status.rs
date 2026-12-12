use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::{Context, Entity, SharedString};
use paneflow_host::program_status::DeclaredStatus;

use crate::PaneFlowApp;
use crate::app::attention::AttentionLevel;
use crate::app::host_agents::{HostAgentRow, host_observed_agent};
use crate::terminal::TerminalView;
use crate::workspace::Workspace;

pub(crate) const NOTIFICATION_INTERVAL: Duration = Duration::from_secs(10);

const CHIP_MAX_CHARS: usize = 48;

const LINE_MAX_CHARS: usize = 512;

const UNNAMED_PROGRAM: &str = "A program";

const BLOCKED_WITHOUT_MESSAGE: &str = "Needs input";

const ERROR_WITHOUT_MESSAGE: &str = "Failed";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeclaredState {
    Idle,
    Working,
    Blocked,
    Done,
    Error,
}

impl DeclaredState {
    pub(crate) fn of(status: &DeclaredStatus) -> Option<Self> {
        match status.state.as_str() {
            "idle" => Some(Self::Idle),
            "working" => Some(Self::Working),
            "blocked" => Some(Self::Blocked),
            "done" => Some(Self::Done),
            "error" => Some(Self::Error),
            _ => None,
        }
    }

    fn attention(self) -> Option<AttentionLevel> {
        match self {
            Self::Blocked => Some(AttentionLevel::Input),
            Self::Error => Some(AttentionLevel::Error),
            Self::Idle | Self::Working | Self::Done => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DeclaredChip {
    Fallback,
    Hidden,
    Show { label: SharedString, error: bool },
}

pub(crate) fn declared_chip(status: Option<&DeclaredStatus>) -> DeclaredChip {
    let Some((status, state)) =
        status.and_then(|status| Some((status, DeclaredState::of(status)?)))
    else {
        return DeclaredChip::Fallback;
    };
    let Some(base) = state_label(state, status.progress, status.kind.as_deref()) else {
        return DeclaredChip::Hidden;
    };
    let label = match one_line(&status.message).or_else(|| one_line(&status.title)) {
        Some(detail) => format!("{base} · {detail}"),
        None => base,
    };
    DeclaredChip::Show {
        label: truncate_chars(&label, CHIP_MAX_CHARS).into(),
        error: state == DeclaredState::Error,
    }
}

fn state_label(state: DeclaredState, progress: Option<u8>, kind: Option<&str>) -> Option<String> {
    match state {
        DeclaredState::Idle => None,
        DeclaredState::Working => Some(match progress {
            Some(percent) => format!("working {}%", percent.min(100)),
            None => "working".to_string(),
        }),
        DeclaredState::Blocked => Some(match kind_label(kind) {
            Some(kind) => format!("blocked: {kind}"),
            None => "blocked".to_string(),
        }),
        DeclaredState::Done => Some("done".to_string()),
        DeclaredState::Error => Some("error".to_string()),
    }
}

fn kind_label(kind: Option<&str>) -> Option<&'static str> {
    match kind? {
        "permission" => Some("permission"),
        "question" => Some("question"),
        "auth" => Some("auth"),
        _ => None,
    }
}

fn is_hidden_control(c: char) -> bool {
    paneflow_host::program_status::is_format_character(c) || matches!(c, '\u{2028}' | '\u{2029}')
}

pub(crate) fn one_line(raw: &str) -> Option<String> {
    let visible: String = raw.chars().filter(|c| !is_hidden_control(*c)).collect();
    let line: String = visible
        .split(['\n', '\r'])
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(LINE_MAX_CHARS)
        .collect();
    let line = line.trim();
    (!line.is_empty()).then(|| line.to_string())
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut kept: String = text.chars().take(max.saturating_sub(1)).collect();
    kept.truncate(kept.trim_end().len());
    kept.push('…');
    kept
}

pub(crate) fn declared_attention(status: Option<&DeclaredStatus>) -> Option<AttentionLevel> {
    DeclaredState::of(status?)?.attention()
}

pub(crate) fn blocked_notification_text(
    status: &DeclaredStatus,
    pane_title: &str,
) -> (String, String) {
    let program = one_line(&status.app).unwrap_or_else(|| UNNAMED_PROGRAM.to_string());
    let summary = match one_line(pane_title) {
        Some(pane) => format!("{program} needs input in {pane}"),
        None => format!("{program} needs input"),
    };
    let body = one_line(&status.message).unwrap_or_else(|| BLOCKED_WITHOUT_MESSAGE.to_string());
    (summary, body)
}

fn error_notification_text(status: &DeclaredStatus, pane_title: &str) -> (String, String) {
    let program = one_line(&status.app).unwrap_or_else(|| UNNAMED_PROGRAM.to_string());
    let summary = match one_line(pane_title) {
        Some(pane) => format!("{program} failed in {pane}"),
        None => format!("{program} failed"),
    };
    let body = one_line(&status.message).unwrap_or_else(|| ERROR_WITHOUT_MESSAGE.to_string());
    (summary, body)
}

fn attention_notification_text(
    status: &DeclaredStatus,
    pane_title: &str,
) -> Option<(String, String)> {
    match DeclaredState::of(status)? {
        DeclaredState::Blocked => Some(blocked_notification_text(status, pane_title)),
        DeclaredState::Error => Some(error_notification_text(status, pane_title)),
        DeclaredState::Idle | DeclaredState::Working | DeclaredState::Done => None,
    }
}

fn declared_attention_seen(visible: Option<&HashSet<u64>>, surface_id: u64, muted: bool) -> bool {
    crate::app::agent_status::completion_was_seen(visible, Some(surface_id)) || muted
}

pub(crate) fn surface_has_agent(
    workspace: &Workspace,
    surface_id: u64,
    row: Option<&HostAgentRow>,
) -> bool {
    host_observed_agent(row).is_some()
        || workspace
            .agent_sessions
            .values()
            .any(|session| session.surface_id == Some(surface_id))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum NotificationKind {
    Finished,
    NeedsInput,
    Errored,
}

impl NotificationKind {
    fn of(state: DeclaredState) -> Option<Self> {
        match state {
            DeclaredState::Blocked => Some(Self::NeedsInput),
            DeclaredState::Error => Some(Self::Errored),
            DeclaredState::Idle | DeclaredState::Working | DeclaredState::Done => None,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct NotificationLimiter {
    last: HashMap<(u64, NotificationKind), Instant>,
}

impl NotificationLimiter {
    pub(crate) fn allow(&mut self, surface_id: u64, kind: NotificationKind, now: Instant) -> bool {
        let last = self.last.entry((surface_id, kind));
        match last {
            std::collections::hash_map::Entry::Occupied(mut held)
                if now.saturating_duration_since(*held.get()) >= NOTIFICATION_INTERVAL =>
            {
                held.insert(now);
                true
            }
            std::collections::hash_map::Entry::Occupied(_) => false,
            std::collections::hash_map::Entry::Vacant(free) => {
                free.insert(now);
                true
            }
        }
    }

    fn retain(&mut self, live: &HashSet<u64>) {
        self.last
            .retain(|(surface_id, _), _| live.contains(surface_id));
    }
}

#[derive(Debug)]
struct Watched {
    state: Option<DeclaredState>,
    since: Instant,
}

#[derive(Debug, Default)]
pub(crate) struct DeclaredWatch {
    surfaces: HashMap<u64, Watched>,
}

impl DeclaredWatch {
    pub(crate) fn observe(
        &mut self,
        surface_id: u64,
        state: Option<DeclaredState>,
        notifiable: bool,
        now: Instant,
    ) -> Option<NotificationKind> {
        let watched = self.surfaces.entry(surface_id).or_insert(Watched {
            state: None,
            since: now,
        });
        let entered = watched.state != state;
        if entered {
            watched.state = state;
            watched.since = now;
        }
        state
            .and_then(NotificationKind::of)
            .filter(|_| entered && notifiable)
    }

    pub(crate) fn since(&self, surface_id: u64) -> Option<Instant> {
        self.surfaces
            .get(&surface_id)
            .filter(|watched| watched.state.is_some())
            .map(|watched| watched.since)
    }

    fn retain(&mut self, live: &HashSet<u64>) {
        self.surfaces
            .retain(|surface_id, _| live.contains(surface_id));
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PaneHostFacts {
    declared_status: Option<paneflow_host::program_status::DeclaredStatus>,
    program_status_reported: bool,
    program_title: Option<String>,
    pane_facts: paneflow_host::pane_facts::PaneFacts,
}

impl PaneHostFacts {
    pub(crate) fn from_row(row: Option<&HostAgentRow>) -> Self {
        row.map(|row| Self {
            declared_status: row.declared_status.clone(),
            program_status_reported: row.program_status_reported,
            program_title: row.program_title.clone(),
            pane_facts: row.pane_facts.clone(),
        })
        .unwrap_or_default()
    }

    fn of(terminal: &crate::terminal::TerminalState) -> Self {
        Self {
            declared_status: terminal.declared_status.clone(),
            program_status_reported: terminal.program_status_reported,
            program_title: terminal.program_title.clone(),
            pane_facts: terminal.pane_facts.clone(),
        }
    }

    fn shows_the_same(&self, other: &Self) -> bool {
        self.declared_status == other.declared_status
            && self.program_status_reported == other.program_status_reported
            && self.pane_facts == other.pane_facts
    }

    pub(crate) fn apply(self, terminal: &mut crate::terminal::TerminalState) {
        terminal.declared_status = self.declared_status;
        terminal.program_status_reported = self.program_status_reported;
        terminal.program_title = self.program_title;
        terminal.pane_facts = self.pane_facts;
    }
}

impl PaneFlowApp {
    pub(crate) fn refresh_declared_status(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let mut live = HashSet::new();
        let mut attention = Vec::new();
        let prefer_generated_titles = crate::pane_text::prefer_generated_titles(cx);
        let mut row_text_changed = false;
        for ws_idx in 0..self.workspaces.len() {
            for pane in self.workspaces[ws_idx].collect_panes() {
                let terminals: Vec<Entity<TerminalView>> =
                    pane.read(cx).terminals().cloned().collect();
                let mut pane_changed = false;
                let mut text_changed = false;
                for terminal in terminals {
                    let surface_id = terminal.read(cx).surface_id();
                    live.insert(surface_id);
                    let row = self.host_agents.row(&terminal.read(cx).terminal.session_id);
                    let published = PaneHostFacts::from_row(row);
                    let state = published
                        .declared_status
                        .as_ref()
                        .and_then(DeclaredState::of);
                    let agentless = !surface_has_agent(&self.workspaces[ws_idx], surface_id, row);
                    if let Some(kind) = self
                        .host_agents
                        .declared_watch
                        .observe(surface_id, state, agentless, now)
                        && self
                            .host_agents
                            .notification_limiter
                            .allow(surface_id, kind, now)
                    {
                        attention.push((ws_idx, surface_id, terminal.clone()));
                    }
                    let held = PaneHostFacts::of(&terminal.read(cx).terminal);
                    if held != published {
                        let text_before = crate::pane_text::of_terminal(
                            &terminal.read(cx).terminal,
                            prefer_generated_titles,
                        );
                        pane_changed |= !held.shows_the_same(&published);
                        terminal.update(cx, |view, _| published.apply(&mut view.terminal));
                        text_changed |= crate::pane_text::of_terminal(
                            &terminal.read(cx).terminal,
                            prefer_generated_titles,
                        ) != text_before;
                    }
                }
                if pane_changed || text_changed {
                    pane.update(cx, |_, cx| cx.notify());
                }
                row_text_changed |= text_changed && self.pane_names_a_row(&pane);
            }
        }
        if row_text_changed {
            cx.notify();
        }
        self.host_agents.declared_watch.retain(&live);
        self.host_agents.notification_limiter.retain(&live);
        for (ws_idx, surface_id, terminal) in attention {
            self.notify_declared_attention(ws_idx, surface_id, &terminal, cx);
        }
    }

    fn notify_declared_attention(
        &self,
        ws_idx: usize,
        surface_id: u64,
        terminal: &Entity<TerminalView>,
        cx: &mut Context<Self>,
    ) {
        let Some(status) = terminal.read(cx).terminal.declared_status.clone() else {
            return;
        };
        let Some(workspace) = self.workspaces.get(ws_idx) else {
            return;
        };
        let pane_title = crate::pane::Pane::terminal_surface_title(terminal, cx);
        let Some((summary, body)) = attention_notification_text(&status, &pane_title) else {
            return;
        };
        let seen = declared_attention_seen(
            self.surfaces_under_user_eye(workspace.id, cx).as_ref(),
            surface_id,
            workspace.surface_is_muted(surface_id, cx),
        );
        crate::agents::notifications::fire_desktop_notification_for_session(
            crate::agents::notifications::program_notification(summary, body, &pane_title),
            &self.cached_config,
            seen,
            Some(surface_id),
            cx,
        );
    }

    pub(crate) fn declared_since(&self, surface_id: u64) -> Option<Instant> {
        self.host_agents.declared_watch.since(surface_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_program_title_alone_is_no_new_status_and_a_new_record_is() {
        let row = |title: &str, state: &str| {
            crate::app::host_agents::row_from_snapshot(&serde_json::json!({
                "session": paneflow_host::SessionId::new().to_string(),
                "live": true,
                "title": title,
                "facts": {"program_records": [{"id": "", "state": state, "updated_at_ms": 1}]},
            }))
        };
        let spinner = PaneHostFacts::from_row(row("\u{280b} tui", "working").as_ref());
        let stepped = PaneHostFacts::from_row(row("\u{2819} tui", "working").as_ref());
        let finished = PaneHostFacts::from_row(row("\u{2819} tui", "done").as_ref());

        assert_ne!(spinner, stepped);
        assert!(spinner.shows_the_same(&stepped));
        assert!(!stepped.shows_the_same(&finished));
    }

    fn status(state: &str) -> DeclaredStatus {
        DeclaredStatus {
            state: state.to_string(),
            kind: None,
            progress: None,
            app: String::new(),
            title: String::new(),
            message: String::new(),
            ..DeclaredStatus::default()
        }
    }

    type LabelCase = (
        DeclaredState,
        Option<u8>,
        Option<&'static str>,
        Option<&'static str>,
    );

    fn shown(chip: DeclaredChip) -> (String, bool) {
        match chip {
            DeclaredChip::Show { label, error } => (label.to_string(), error),
            other => panic!("expected a shown chip, got {other:?}"),
        }
    }

    #[test]
    fn every_declared_state_maps_to_its_own_label() {
        let table: &[LabelCase] = &[
            (DeclaredState::Working, None, None, Some("working")),
            (DeclaredState::Working, Some(40), None, Some("working 40%")),
            (
                DeclaredState::Working,
                Some(250),
                None,
                Some("working 100%"),
            ),
            (DeclaredState::Blocked, None, None, Some("blocked")),
            (
                DeclaredState::Blocked,
                None,
                Some("permission"),
                Some("blocked: permission"),
            ),
            (
                DeclaredState::Blocked,
                None,
                Some("question"),
                Some("blocked: question"),
            ),
            (
                DeclaredState::Blocked,
                None,
                Some("auth"),
                Some("blocked: auth"),
            ),
            (
                DeclaredState::Blocked,
                None,
                Some("telepathy"),
                Some("blocked"),
            ),
            (DeclaredState::Done, None, None, Some("done")),
            (DeclaredState::Error, None, None, Some("error")),
            (DeclaredState::Idle, None, None, None),
        ];
        for (state, progress, kind, expected) in table {
            assert_eq!(
                state_label(*state, *progress, *kind).as_deref(),
                *expected,
                "{state:?} {progress:?} {kind:?}"
            );
        }
    }

    #[test]
    fn every_wire_state_parses_and_an_unknown_one_does_not() {
        for (wire, state) in [
            ("idle", Some(DeclaredState::Idle)),
            ("working", Some(DeclaredState::Working)),
            ("blocked", Some(DeclaredState::Blocked)),
            ("done", Some(DeclaredState::Done)),
            ("error", Some(DeclaredState::Error)),
            ("clear", None),
            ("", None),
            ("WORKING", None),
        ] {
            assert_eq!(DeclaredState::of(&status(wire)), state, "{wire:?}");
        }
    }

    #[test]
    fn the_chip_names_the_state_and_why_it_is_blocked() {
        let mut blocked = status("blocked");
        blocked.kind = Some("permission".to_string());
        blocked.message = "Apply the plan?".to_string();
        assert_eq!(
            shown(declared_chip(Some(&blocked))),
            ("blocked: permission · Apply the plan?".to_string(), false)
        );

        let mut failed = status("error");
        failed.title = "cargo test".to_string();
        assert_eq!(
            shown(declared_chip(Some(&failed))),
            ("error · cargo test".to_string(), true)
        );

        let mut long = status("working");
        long.message = "x".repeat(200);
        let (label, _) = shown(declared_chip(Some(&long)));
        assert_eq!(label.chars().count(), CHIP_MAX_CHARS);
        assert!(label.ends_with('…'));
    }

    #[test]
    fn a_session_without_a_declared_status_keeps_the_progress_chip() {
        assert_eq!(declared_chip(None), DeclaredChip::Fallback);
    }

    #[test]
    fn an_absent_or_unknown_state_falls_back_to_the_progress_chip() {
        for wire in ["", "paused", "clear"] {
            assert_eq!(
                declared_chip(Some(&status(wire))),
                DeclaredChip::Fallback,
                "{wire:?}"
            );
        }
        let absent: DeclaredStatus =
            serde_json::from_value(serde_json::json!({"message": "no state"})).unwrap();
        assert_eq!(declared_chip(Some(&absent)), DeclaredChip::Fallback);
    }

    #[test]
    fn a_declared_idle_hides_the_progress_chip_instead_of_falling_back() {
        assert_eq!(declared_chip(Some(&status("idle"))), DeclaredChip::Hidden);
    }

    #[test]
    fn displayed_text_drops_every_hidden_control_range_then_keeps_one_line() {
        let ranges: &[(u32, u32)] = &[
            (0x202A, 0x202E),
            (0x2066, 0x2069),
            (0x200B, 0x200F),
            (0x2028, 0x2028),
            (0x2029, 0x2029),
            (0x206A, 0x206F),
        ];
        for (start, end) in ranges {
            for code in *start..=*end {
                let hidden = char::from_u32(code).unwrap();
                assert_eq!(
                    one_line(&format!("Ap{hidden}ply")).as_deref(),
                    Some("Apply"),
                    "U+{code:04X}"
                );
            }
        }
        assert_eq!(
            one_line("first line\nsecond line").as_deref(),
            Some("first line")
        );
        assert_eq!(one_line("first\r\nsecond").as_deref(), Some("first"));
        assert_eq!(one_line("\u{1b}[31mred").as_deref(), Some("[31mred"));
        assert_eq!(one_line("  \u{202E}  "), None);
        assert_eq!(
            one_line(&"é".repeat(LINE_MAX_CHARS + 10)).map(|line| line.chars().count()),
            Some(LINE_MAX_CHARS)
        );
    }

    #[test]
    fn only_blocked_and_error_raise_attention() {
        for (wire, level) in [
            ("working", None),
            ("idle", None),
            ("done", None),
            ("blocked", Some(AttentionLevel::Input)),
            ("error", Some(AttentionLevel::Error)),
            ("bogus", None),
        ] {
            assert_eq!(declared_attention(Some(&status(wire))), level, "{wire}");
        }
        assert_eq!(declared_attention(None), None);
    }

    #[test]
    fn the_blocked_notification_names_the_pane_and_carries_the_clean_message() {
        let mut blocked = status("blocked");
        blocked.app = "terraform".to_string();
        blocked.message = "Apply \u{202E}the plan?".to_string();

        assert_eq!(
            blocked_notification_text(&blocked, "infra\u{2066}"),
            (
                "terraform needs input in infra".to_string(),
                "Apply the plan?".to_string()
            )
        );
        assert_eq!(
            blocked_notification_text(&status("blocked"), ""),
            (
                "A program needs input".to_string(),
                BLOCKED_WITHOUT_MESSAGE.to_string()
            )
        );
    }

    fn sent(
        watch: &mut DeclaredWatch,
        limiter: &mut NotificationLimiter,
        surface_id: u64,
        state: DeclaredState,
        now: Instant,
    ) -> bool {
        watch
            .observe(surface_id, Some(state), true, now)
            .is_some_and(|kind| limiter.allow(surface_id, kind, now))
    }

    #[test]
    fn a_blocked_entry_notifies_once_and_the_watch_forgets_a_removed_record() {
        let mut watch = DeclaredWatch::default();
        let start = Instant::now();
        assert_eq!(
            watch.observe(7, Some(DeclaredState::Working), true, start),
            None
        );
        assert_eq!(
            watch.observe(7, Some(DeclaredState::Blocked), true, start),
            Some(NotificationKind::NeedsInput)
        );
        assert_eq!(
            watch.observe(7, Some(DeclaredState::Blocked), true, start),
            None,
            "a status that does not change never notifies again"
        );
        assert_eq!(watch.since(7), Some(start));

        let later = start + Duration::from_secs(1);
        assert_eq!(watch.observe(7, None, true, later), None);
        assert_eq!(
            watch.since(7),
            None,
            "a removed record no longer raises attention"
        );
    }

    #[test]
    fn two_notifications_of_one_kind_for_one_pane_three_seconds_apart_send_one() {
        let mut limiter = NotificationLimiter::default();
        let start = Instant::now();
        let three_seconds = start + Duration::from_secs(3);

        assert!(limiter.allow(1, NotificationKind::Finished, start));
        assert!(!limiter.allow(1, NotificationKind::Finished, three_seconds));
        assert!(limiter.allow(1, NotificationKind::Finished, start + NOTIFICATION_INTERVAL));
        assert!(
            limiter.allow(2, NotificationKind::Finished, three_seconds),
            "another pane keeps its own budget"
        );
    }

    #[test]
    fn a_finished_and_a_needs_input_for_one_pane_three_seconds_apart_both_show() {
        let mut limiter = NotificationLimiter::default();
        let start = Instant::now();

        assert!(limiter.allow(1, NotificationKind::Finished, start));
        assert!(limiter.allow(
            1,
            NotificationKind::NeedsInput,
            start + Duration::from_secs(3)
        ));
        assert!(limiter.allow(1, NotificationKind::Errored, start + Duration::from_secs(3)));
    }

    #[test]
    fn a_hundred_alternations_in_one_second_send_one_notification_and_keep_the_final_state() {
        let mut watch = DeclaredWatch::default();
        let mut limiter = NotificationLimiter::default();
        let start = Instant::now();
        let mut count = 0;
        let mut last = None;
        for flip in 0..200_u64 {
            let state = if flip % 2 == 0 {
                DeclaredState::Blocked
            } else {
                DeclaredState::Working
            };
            last = Some(state);
            let now = start + Duration::from_millis(flip * 5);
            count += usize::from(sent(&mut watch, &mut limiter, 3, state, now));
        }
        assert_eq!(count, 1);
        assert_eq!(
            watch.surfaces.get(&3).and_then(|watched| watched.state),
            last,
            "attention reads the final state"
        );
    }

    #[test]
    fn an_agent_pane_is_tracked_but_never_notified_by_the_program_path() {
        let now = Instant::now();
        for state in [
            DeclaredState::Idle,
            DeclaredState::Working,
            DeclaredState::Blocked,
            DeclaredState::Done,
            DeclaredState::Error,
        ] {
            let mut watch = DeclaredWatch::default();
            assert_eq!(watch.observe(5, Some(state), false, now), None, "{state:?}");
            assert_eq!(watch.since(5), Some(now));
        }
    }

    #[test]
    fn only_blocked_and_error_notify_when_a_program_enters_them() {
        for (state, kind) in [
            (DeclaredState::Idle, None),
            (DeclaredState::Working, None),
            (DeclaredState::Blocked, Some(NotificationKind::NeedsInput)),
            (DeclaredState::Done, None),
            (DeclaredState::Error, Some(NotificationKind::Errored)),
        ] {
            let mut watch = DeclaredWatch::default();
            assert_eq!(
                watch.observe(1, Some(state), true, Instant::now()),
                kind,
                "{state:?}"
            );
        }
    }

    #[test]
    fn the_error_notification_says_the_program_failed_and_names_the_pane() {
        let mut failed = status("error");
        failed.app = "car\u{202E}go".to_string();
        failed.message = "3 tests \u{2066}failed\nsee log".to_string();
        assert_eq!(
            attention_notification_text(&failed, "build"),
            Some((
                "cargo failed in build".to_string(),
                "3 tests failed".to_string()
            ))
        );
        assert_eq!(
            attention_notification_text(&status("error"), ""),
            Some((
                "A program failed".to_string(),
                ERROR_WITHOUT_MESSAGE.to_string()
            ))
        );

        let mut blocked = status("blocked");
        blocked.app = "terraform".to_string();
        blocked.message = "Apply the plan?".to_string();
        assert_eq!(
            attention_notification_text(&blocked, "infra"),
            Some((
                "terraform needs input in infra".to_string(),
                "Apply the plan?".to_string()
            ))
        );
        assert_eq!(
            attention_notification_text(&blocked, "infra"),
            Some(blocked_notification_text(&blocked, "infra"))
        );
        for wire in ["working", "idle", "done", "bogus"] {
            assert_eq!(attention_notification_text(&status(wire), "build"), None);
        }
    }

    #[test]
    fn a_declared_notification_is_held_when_its_pane_is_seen_muted_or_disabled() {
        use crate::agents::notifications::should_fire_desktop_notification;
        use paneflow_config::schema::NotifyWhenAgentWaiting;

        let watching_it = HashSet::from([9_u64]);
        let watching_another = HashSet::from([8_u64]);
        let cases: &[(Option<&HashSet<u64>>, bool, bool)] = &[
            (Some(&watching_it), false, false),
            (Some(&watching_another), true, false),
            (Some(&watching_another), false, true),
            (None, false, true),
            (None, true, false),
        ];
        for (visible, muted, fires) in cases {
            let seen = declared_attention_seen(*visible, 9, *muted);
            assert_eq!(
                should_fire_desktop_notification(NotifyWhenAgentWaiting::PrimaryScreen, seen),
                *fires,
                "{visible:?} muted={muted}"
            );
            assert!(
                !should_fire_desktop_notification(NotifyWhenAgentWaiting::Never, seen),
                "notify_when_agent_waiting = Never holds every declared notification"
            );
        }
    }

    #[test]
    fn fifty_errors_in_one_second_send_one_notification_and_keep_the_error() {
        let mut watch = DeclaredWatch::default();
        let mut limiter = NotificationLimiter::default();
        let start = Instant::now();
        let mut count = 0;
        for step in 0..50_u64 {
            let now = start + Duration::from_millis(step * 20);
            watch.observe(6, Some(DeclaredState::Working), true, now);
            count += usize::from(sent(&mut watch, &mut limiter, 6, DeclaredState::Error, now));
        }
        assert_eq!(count, 1);
        assert_eq!(
            declared_attention(Some(&status("error"))),
            Some(AttentionLevel::Error)
        );
    }

    #[test]
    fn an_error_seen_without_input_keeps_its_attention_and_its_chip() {
        let mut watch = DeclaredWatch::default();
        let mut failed = status("error");
        failed.title = "cargo test".to_string();
        watch.observe(7, Some(DeclaredState::Error), true, Instant::now());

        assert_eq!(
            declared_attention(Some(&failed)),
            Some(AttentionLevel::Error)
        );
        assert_eq!(
            declared_chip(Some(&failed)),
            DeclaredChip::Show {
                label: "error · cargo test".into(),
                error: true,
            }
        );
        let source = include_str!("declared_status.rs");
        let production = source
            .split("#[cfg(test)]")
            .next()
            .expect("production part");
        assert!(
            !production.contains("acknowledge_seen"),
            "no path acknowledges a record by sight"
        );
    }

    #[test]
    fn a_message_of_format_characters_only_shows_the_state_wording() {
        let mut blocked = status("blocked");
        blocked.app = "\u{2060}cargo\u{FEFF}".to_string();
        blocked.message = "\u{061C}\u{FEFF}\u{2060}\u{2064}\u{202E}\u{200D}".to_string();

        let (summary, body) = blocked_notification_text(&blocked, "");

        assert_eq!(summary, "cargo needs input");
        assert_eq!(body, BLOCKED_WITHOUT_MESSAGE);
        assert_eq!(
            declared_chip(Some(&blocked)),
            DeclaredChip::Show {
                label: "blocked".into(),
                error: false,
            }
        );
    }

    #[test]
    fn the_declared_status_path_never_writes_to_a_pty() {
        let source = include_str!("declared_status.rs");
        let production = source
            .split("#[cfg(test)]")
            .next()
            .expect("the module has a production part");
        for writer in [
            "write_program_injected_text",
            "send_text",
            "write_text",
            "write_program_text",
            "send_command",
            "send_keystroke",
            "write_to_pty",
            "write_program_input",
            "write_conversation_resume",
            "submit",
            "paste",
            "input(",
        ] {
            assert!(
                !production.contains(writer),
                "the declared status path must never write to a PTY: found {writer}"
            );
        }
    }
}
