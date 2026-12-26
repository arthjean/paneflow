use std::collections::HashSet;

use gpui::{App, Context, Entity, Window};
use paneflow_config::schema::NotificationsConfig;
use paneflow_host::pane_facts::ProgramRecord;

use crate::PaneFlowApp;
use crate::app::status_alerts::status_shown;
use crate::pane_state::{PaneState, Receipt, SeenRecords};
use crate::terminal::TerminalView;

pub(crate) const NOTHING_NEEDS_YOU: &str = "Nothing needs you";

pub(crate) const ACTIVITY_GROUPS: [PaneState; 4] = [
    PaneState::Blocked,
    PaneState::Error,
    PaneState::Working,
    PaneState::Done,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActivityRow {
    pub(crate) surface_id: u64,
    pub(crate) state: PaneState,
    pub(crate) receipt: Receipt,
    pub(crate) label: String,
    pub(crate) detail: String,
    pub(crate) focused: bool,
}

impl ActivityRow {
    pub(crate) fn age(&self, now_ms: u64) -> String {
        age_label(now_ms.saturating_sub(self.receipt.updated_at_ms) / 1_000)
    }
}

pub(crate) fn heading(state: PaneState) -> &'static str {
    match state {
        PaneState::Blocked => "Blocked",
        PaneState::Error => "Failed",
        PaneState::Working => "Working",
        PaneState::Done => "Done",
        PaneState::Idle => "Idle",
    }
}

pub(crate) fn state_wording(state: PaneState) -> &'static str {
    match state {
        PaneState::Blocked => "Needs input",
        PaneState::Error => "Failed",
        PaneState::Working => "Working",
        PaneState::Done => "Done",
        PaneState::Idle => "Idle",
    }
}

pub(crate) fn age_label(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3_600 => format!("{}m", seconds / 60),
        3_600..86_400 => format!("{}h", seconds / 3_600),
        _ => format!("{}d", seconds / 86_400),
    }
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

pub(crate) fn headline<'a>(
    records: &'a [ProgramRecord],
    notifications: &NotificationsConfig,
    seen: impl Fn(&ProgramRecord) -> bool,
    kept: impl Fn(&ProgramRecord) -> bool,
) -> Option<(&'a ProgramRecord, PaneState)> {
    let needs_you = records
        .iter()
        .filter_map(|record| {
            let state = PaneState::of_record(&record.state);
            let hidden = state == PaneState::Idle
                || !status_shown(notifications, state)
                || (state.stays_until_seen() && seen(record) && !kept(record));
            (!hidden).then_some((record, state))
        })
        .max_by_key(|(record, state)| (*state, record.updated_at_ms));
    needs_you.or_else(|| {
        records
            .iter()
            .filter(|record| PaneState::of_record(&record.state) <= PaneState::Done)
            .max_by_key(|record| record.updated_at_ms)
            .filter(|_| notifications.idle_in_activity_enabled())
            .map(|record| (record, PaneState::Idle))
    })
}

pub(crate) fn detail_of(record: &ProgramRecord, state: PaneState) -> String {
    paneflow_host::program_status::one_line(&record.message)
        .unwrap_or_else(|| state_wording(state).to_string())
}

pub(crate) fn sort_rows(rows: &mut [ActivityRow]) {
    rows.sort_by(|a, b| {
        b.state
            .cmp(&a.state)
            .then(b.receipt.updated_at_ms.cmp(&a.receipt.updated_at_ms))
    });
}

#[derive(Default)]
pub(crate) struct ActivityView {
    pub(crate) open: bool,
    pub(crate) kept: HashSet<Receipt>,
    pub(crate) age_refresh: Option<gpui::Task<()>>,
}

impl PaneFlowApp {
    pub(crate) fn activity_view_open(&self) -> bool {
        self.activity.borrow().open && self.cached_config.notifications.tab_activity_enabled()
    }

    pub(crate) fn focused_terminal(&self, cx: &App) -> Option<Entity<TerminalView>> {
        let workspace = self.workspaces.get(self.shown_workspace_idx()?)?;
        let tab = workspace.active_tab();
        let pane = crate::tab_text::shown_pane(tab, self.layout.focused_pane_of_app_tab(tab.id))?;
        pane.read(cx).active_terminal_opt().cloned()
    }

    pub(crate) fn activity_rows(&self, cx: &App) -> Vec<ActivityRow> {
        let notifications = &self.cached_config.notifications;
        if !notifications.tab_activity_enabled() {
            return Vec::new();
        }
        let seen = cx.try_global::<SeenRecords>();
        let activity = self.activity.borrow();
        let prefer_generated = crate::pane_text::prefer_generated_titles(cx);
        let focused = self.focused_terminal(cx);
        let mut rows = Vec::new();
        for workspace in &self.workspaces {
            for pane in workspace.collect_panes() {
                for terminal in pane.read(cx).terminals() {
                    let view = terminal.read(cx);
                    let state = &view.terminal;
                    let session = state.session_id.as_str();
                    let Some((record, row_state)) = headline(
                        &state.pane_facts.program_records,
                        notifications,
                        |record| seen.is_some_and(|seen| seen.is_seen(session, record)),
                        |record| activity.kept.contains(&Receipt::of(session, record)),
                    ) else {
                        continue;
                    };
                    rows.push(ActivityRow {
                        surface_id: view.surface_id(),
                        state: row_state,
                        receipt: Receipt::of(session, record),
                        label: crate::pane_text::of_terminal(state, prefer_generated).text,
                        detail: detail_of(record, row_state),
                        focused: focused.as_ref() == Some(terminal),
                    });
                }
            }
        }
        sort_rows(&mut rows);
        rows
    }

    fn live_receipts(&self, cx: &App) -> HashSet<Receipt> {
        let mut live = HashSet::new();
        for workspace in &self.workspaces {
            for pane in workspace.collect_panes() {
                for terminal in pane.read(cx).terminals() {
                    let state = &terminal.read(cx).terminal;
                    let session = state.session_id.as_str();
                    live.extend(
                        state
                            .pane_facts
                            .program_records
                            .iter()
                            .map(|record| Receipt::of(session, record)),
                    );
                }
            }
        }
        live
    }

    pub(crate) fn listed_activity_rows(&self, cx: &App) -> Vec<ActivityRow> {
        let rows = self.activity_rows(cx);
        if self.activity_view_open() {
            let live = self.live_receipts(cx);
            let mut activity = self.activity.borrow_mut();
            activity.kept.retain(|receipt| live.contains(receipt));
            activity.kept.extend(
                rows.iter()
                    .filter(|row| row.state != PaneState::Idle)
                    .map(|row| row.receipt.clone()),
            );
        }
        rows
    }

    pub(crate) fn toggle_activity_view(&mut self, cx: &mut Context<Self>) {
        {
            let mut activity = self.activity.borrow_mut();
            activity.open = !activity.open;
            activity.kept.clear();
        }
        self.sidebar_scroll.set_offset(gpui::Point::default());
        self.notify_sidebar(cx);
    }

    pub(crate) fn clear_activity(&mut self, cx: &mut Context<Self>) {
        self.activity.borrow_mut().kept.clear();
        self.notify_sidebar(cx);
    }

    fn notify_sidebar(&self, cx: &mut Context<Self>) {
        if let Some(sidebar) = self.sidebar_view.clone() {
            sidebar.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    pub(crate) fn open_activity_row(
        &mut self,
        surface_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_agent_surface(surface_id, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, state: &str, updated_at_ms: u64) -> ProgramRecord {
        ProgramRecord {
            id: id.to_string(),
            state: state.to_string(),
            kind: None,
            progress: None,
            app: String::new(),
            title: String::new(),
            message: String::new(),
            updated_at_ms,
            owner_pid: None,
        }
    }

    #[test]
    fn the_headline_is_the_most_urgent_record_and_ties_go_to_the_latest() {
        let records = [
            record("a", "done", 9),
            record("b", "working", 3),
            record("c", "working", 5),
        ];
        let named = |notifications: &NotificationsConfig| {
            headline(&records, notifications, |_| false, |_| false)
                .map(|(record, state)| (record.id.clone(), state))
        };
        assert_eq!(
            named(&NotificationsConfig::default()),
            Some(("c".to_string(), PaneState::Working))
        );
        assert_eq!(
            named(&NotificationsConfig {
                status_working: Some(false),
                ..Default::default()
            }),
            Some(("a".to_string(), PaneState::Done)),
            "a status turned off never leads"
        );
    }

    #[test]
    fn a_seen_result_is_idle_unless_kept_and_idle_panes_follow_their_switch() {
        let records = [record("a", "done", 9), record("b", "idle", 12)];
        let shown = NotificationsConfig::default();
        let hidden = NotificationsConfig {
            idle_in_activity: Some(false),
            ..Default::default()
        };
        assert!(headline(&records, &hidden, |_| true, |_| false).is_none());
        let (idle, state) = headline(&records, &shown, |_| true, |_| false).expect("idle");
        assert_eq!((idle.id.as_str(), state), ("b", PaneState::Idle));
        let (kept, state) = headline(&records, &hidden, |_| true, |_| true).expect("kept");
        assert_eq!((kept.id.as_str(), state), ("a", PaneState::Done));
        assert!(headline(&records[1..], &hidden, |_| false, |_| true).is_none());
        assert!(headline(&[], &shown, |_| false, |_| false).is_none());
    }

    #[test]
    fn an_empty_message_reads_as_the_state_wording() {
        let mut blocked = record("", "blocked", 1);
        assert_eq!(detail_of(&blocked, PaneState::Blocked), "Needs input");
        assert_eq!(
            detail_of(&record("", "error", 1), PaneState::Error),
            "Failed"
        );
        assert_eq!(
            detail_of(&record("", "working", 1), PaneState::Working),
            "Working"
        );
        assert_eq!(detail_of(&record("", "done", 1), PaneState::Done), "Done");
        blocked.message = "Apply \u{202E}the plan?".to_string();
        assert_eq!(detail_of(&blocked, PaneState::Blocked), "Apply the plan?");
    }

    #[test]
    fn an_age_counts_seconds_then_minutes_hours_and_days() {
        assert_eq!(age_label(0), "0s");
        assert_eq!(age_label(59), "59s");
        assert_eq!(age_label(125), "2m");
        assert_eq!(age_label(7_400), "2h");
        assert_eq!(age_label(3 * 86_400 + 5), "3d");
    }
}
