use std::collections::{HashMap, HashSet};
use std::time::Instant;

use gpui::AppContext as _;
use gpui::{Context, Entity, SharedString};
use paneflow_host::program_status::{DeclaredStatus, one_line};

use crate::PaneFlowApp;
use crate::app::attention::AttentionLevel;
use crate::terminal::TerminalView;
use crate::workspace::Workspace;
use paneflow_agents::host_row::{HostAgentRow, host_observed_agent};

const CHIP_MAX_CHARS: usize = 48;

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

pub(crate) fn is_hidden_control(c: char) -> bool {
    paneflow_host::program_status::is_format_character(c) || matches!(c, '\u{2028}' | '\u{2029}')
}

pub(crate) fn truncate_chars(text: &str, max: usize) -> String {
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
    pub(crate) fn observe(&mut self, surface_id: u64, state: Option<DeclaredState>, now: Instant) {
        let watched = self.surfaces.entry(surface_id).or_insert(Watched {
            state: None,
            since: now,
        });
        if watched.state != state {
            watched.state = state;
            watched.since = now;
        }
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

    pub(crate) fn show(self, view: &mut TerminalView, cx: &mut Context<TerminalView>) {
        let new_foreground = view.terminal.pane_facts.foreground != self.pane_facts.foreground;
        self.apply(&mut view.terminal);
        if new_foreground && cfg!(target_os = "linux") {
            read_the_full_command(&view.terminal, paneflow_host::process::full_command, cx);
        }
    }

    pub(crate) fn apply(self, terminal: &mut crate::terminal::TerminalState) {
        terminal.declared_status = self.declared_status;
        terminal.program_status_reported = self.program_status_reported;
        terminal.program_title = self.program_title;
        terminal.pane_facts = self.pane_facts;
    }
}

pub(crate) fn read_the_full_command(
    terminal: &crate::terminal::TerminalState,
    read: fn(u32) -> Option<String>,
    cx: &mut Context<TerminalView>,
) {
    let Some((pid, name)) = terminal.foreground_to_read() else {
        return;
    };
    let line = cx.background_spawn(async move { read(pid) });
    cx.spawn(async move |view, cx| {
        let line = line.await;
        let _ = view.update(cx, |view, _| {
            view.terminal.foreground_was_read(pid, name, line);
        });
    })
    .detach();
}

impl PaneFlowApp {
    pub(crate) fn refresh_declared_status(
        &mut self,
        hearing: crate::app::status_alerts::Hearing,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        let mut live = HashSet::new();
        let mut reported = Vec::new();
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
                    self.host_agents
                        .declared_watch
                        .observe(surface_id, state, now);
                    reported.push((surface_id, published.pane_facts.program_records.clone()));
                    let held = PaneHostFacts::of(&terminal.read(cx).terminal);
                    if held != published {
                        let text_before = crate::pane_text::of_terminal(
                            &terminal.read(cx).terminal,
                            prefer_generated_titles,
                        );
                        pane_changed |= !held.shows_the_same(&published);
                        terminal.update(cx, |view, cx| published.show(view, cx));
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
        self.take_program_status(&reported, &live, hearing, cx);
        self.sync_taskbar_badge(cx);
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
            paneflow_agents::host_row::row_from_snapshot(&serde_json::json!({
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
    fn the_watch_dates_each_state_and_forgets_a_removed_record() {
        let mut watch = DeclaredWatch::default();
        let start = Instant::now();
        let later = start + std::time::Duration::from_secs(1);
        watch.observe(7, Some(DeclaredState::Blocked), start);
        watch.observe(7, Some(DeclaredState::Blocked), later);
        assert_eq!(watch.since(7), Some(start));
        watch.observe(7, Some(DeclaredState::Working), later);
        assert_eq!(watch.since(7), Some(later));
        watch.observe(7, None, later);
        assert_eq!(watch.since(7), None);
    }

    #[test]
    fn a_message_of_format_characters_only_shows_the_state_wording() {
        let mut blocked = status("blocked");
        blocked.app = "\u{2060}cargo\u{FEFF}".to_string();
        blocked.message = "\u{061C}\u{FEFF}\u{2060}\u{2064}\u{202E}\u{200D}".to_string();

        assert_eq!(
            declared_chip(Some(&blocked)),
            DeclaredChip::Show {
                label: "blocked".into(),
                error: false,
            }
        );
    }
}
