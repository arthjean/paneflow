use std::collections::{HashSet, VecDeque};

use gpui::App;
use paneflow_config::schema::NotificationsConfig;
use paneflow_host::pane_facts::ProgramRecord;
use serde::{Deserialize, Serialize};

use crate::pane_group::PaneGroup;
use crate::terminal::TerminalState;
use crate::workspace::{Tab, Workspace};

pub(crate) const MAX_SEEN_RECEIPTS: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub(crate) enum PaneState {
    #[default]
    Idle,
    Done,
    Working,
    Error,
    Blocked,
}

impl PaneState {
    pub(crate) fn of_record(state: &str) -> Self {
        match state {
            "done" => Self::Done,
            "working" => Self::Working,
            "error" => Self::Error,
            "blocked" => Self::Blocked,
            _ => Self::Idle,
        }
    }

    pub(crate) fn wire(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Done => "done",
            Self::Working => "working",
            Self::Error => "error",
            Self::Blocked => "blocked",
        }
    }

    pub(crate) fn stays_until_seen(self) -> bool {
        matches!(self, Self::Done | Self::Error)
    }

    pub(crate) fn can_be_marked_unread(self) -> bool {
        matches!(self, Self::Done | Self::Error | Self::Blocked)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct Receipt {
    pub(crate) session_id: String,
    pub(crate) record_id: String,
    pub(crate) updated_at_ms: u64,
}

impl Receipt {
    pub(crate) fn of(session_id: &str, record: &ProgramRecord) -> Self {
        Self {
            session_id: session_id.to_string(),
            record_id: record.id.clone(),
            updated_at_ms: record.updated_at_ms,
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct SeenFile {
    #[serde(default)]
    receipts: Vec<Receipt>,
}

#[derive(Debug, Default)]
pub(crate) struct SeenRecords {
    receipts: VecDeque<Receipt>,
    index: HashSet<Receipt>,
    held_unread: HashSet<(String, String)>,
}

impl gpui::Global for SeenRecords {}

impl SeenRecords {
    pub(crate) fn from_receipts(receipts: impl IntoIterator<Item = Receipt>) -> Self {
        let mut seen = Self::default();
        for receipt in receipts {
            seen.insert(receipt);
        }
        seen
    }

    pub(crate) fn load() -> Self {
        paneflow_home::seen_records_path().map_or_else(Self::default, |path| Self::load_from(&path))
    }

    pub(crate) fn load_from(path: &std::path::Path) -> Self {
        let Ok(bytes) = std::fs::read(path) else {
            return Self::default();
        };
        match serde_json::from_slice::<SeenFile>(&bytes) {
            Ok(file) => Self::from_receipts(file.receipts),
            Err(error) => {
                log::warn!("ignoring the unreadable {}: {error}", path.display());
                Self::default()
            }
        }
    }

    pub(crate) fn is_seen(&self, session_id: &str, record: &ProgramRecord) -> bool {
        !self.is_held(session_id, &record.id)
            && self.index.contains(&Receipt::of(session_id, record))
    }

    fn is_held(&self, session_id: &str, record_id: &str) -> bool {
        self.held_unread
            .contains(&(session_id.to_string(), record_id.to_string()))
    }

    fn insert(&mut self, receipt: Receipt) -> bool {
        if !self.index.insert(receipt.clone()) {
            return false;
        }
        self.receipts.push_back(receipt);
        while self.receipts.len() > MAX_SEEN_RECEIPTS {
            if let Some(oldest) = self.receipts.pop_front() {
                self.index.remove(&oldest);
            }
        }
        true
    }

    pub(crate) fn mark_viewed(&mut self, session_id: &str, records: &[ProgramRecord]) -> bool {
        let mut changed = false;
        for record in records {
            if PaneState::of_record(&record.state).stays_until_seen()
                && !self.is_held(session_id, &record.id)
            {
                changed |= self.insert(Receipt::of(session_id, record));
            }
        }
        changed
    }

    pub(crate) fn mark_unread(&mut self, session_id: &str, records: &[ProgramRecord]) -> bool {
        let marked: HashSet<&str> = records
            .iter()
            .filter(|record| PaneState::of_record(&record.state).can_be_marked_unread())
            .map(|record| record.id.as_str())
            .collect();
        if marked.is_empty() {
            return false;
        }
        self.receipts.retain(|receipt| {
            !(receipt.session_id == session_id && marked.contains(receipt.record_id.as_str()))
        });
        self.index = self.receipts.iter().cloned().collect();
        for record_id in &marked {
            self.held_unread
                .insert((session_id.to_string(), (*record_id).to_string()));
        }
        true
    }

    pub(crate) fn release_holds_outside(&mut self, viewed_sessions: &HashSet<String>) -> bool {
        let before = self.held_unread.len();
        self.held_unread
            .retain(|(session_id, _)| viewed_sessions.contains(session_id));
        before != self.held_unread.len()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.receipts.len()
    }

    pub(crate) fn file_bytes(&self, keep: impl Fn(&Receipt) -> bool) -> Vec<u8> {
        let file = SeenFile {
            receipts: self.receipts.iter().filter(|r| keep(r)).cloned().collect(),
        };
        serde_json::to_vec_pretty(&file).unwrap_or_default()
    }
}

pub(crate) fn state_of(
    records: &[ProgramRecord],
    progress: bool,
    shown: impl Fn(PaneState) -> bool,
    seen: impl Fn(&ProgramRecord) -> bool,
) -> PaneState {
    records
        .iter()
        .map(|record| {
            let state = PaneState::of_record(&record.state);
            if state.stays_until_seen() && seen(record) {
                PaneState::Idle
            } else {
                state
            }
        })
        .chain(progress.then_some(PaneState::Working))
        .filter(|state| shown(*state))
        .max()
        .unwrap_or_default()
}

pub(crate) fn of_terminal_with(
    terminal: &TerminalState,
    notifications: &NotificationsConfig,
    seen: Option<&SeenRecords>,
) -> PaneState {
    let session_id = terminal.session_id.as_str();
    state_of(
        &terminal.pane_facts.program_records,
        terminal.progress.is_some(),
        |state| crate::app::status_alerts::status_shown(notifications, state),
        |record| seen.is_some_and(|seen| seen.is_seen(session_id, record)),
    )
}

pub(crate) fn of_terminal(terminal: &TerminalState, cx: &App) -> PaneState {
    let notifications = crate::config_snapshot::current(cx).notifications;
    of_terminal_with(terminal, &notifications, cx.try_global::<SeenRecords>())
}

pub(crate) fn of_pane(pane: &PaneGroup, cx: &App) -> PaneState {
    pane.terminals()
        .map(|terminal| of_terminal(&terminal.read(cx).terminal, cx))
        .max()
        .unwrap_or_default()
}

pub(crate) fn of_tab(tab: &Tab, cx: &App) -> PaneState {
    tab.collect_panes()
        .iter()
        .map(|pane| of_pane(pane.read(cx), cx))
        .max()
        .unwrap_or_default()
}

pub(crate) fn surface_states(workspace: &Workspace, cx: &App) -> Vec<(u64, PaneState)> {
    workspace
        .collect_panes()
        .iter()
        .flat_map(|pane| {
            pane.read(cx)
                .terminals()
                .map(|terminal| {
                    let view = terminal.read(cx);
                    (view.surface_id(), of_terminal(&view.terminal, cx))
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

pub(crate) fn unseen_done_surfaces(workspace: &Workspace, cx: &App) -> Vec<u64> {
    surface_states(workspace, cx)
        .into_iter()
        .filter(|(_, state)| *state == PaneState::Done)
        .map(|(surface_id, _)| surface_id)
        .collect()
}

pub(crate) fn surface_state(workspace: &Workspace, surface_id: u64, cx: &App) -> PaneState {
    workspace
        .collect_panes()
        .iter()
        .find_map(|pane| {
            pane.read(cx)
                .terminals()
                .find(|terminal| terminal.read(cx).surface_id() == surface_id)
                .map(|terminal| of_terminal(&terminal.read(cx).terminal, cx))
        })
        .unwrap_or_default()
}

pub(crate) fn has_unseen_result(workspace: &Workspace, cx: &App) -> bool {
    workspace.collect_panes().iter().any(|pane| {
        pane.read(cx).terminals().any(|terminal| {
            let state = &terminal.read(cx).terminal;
            let seen = cx.try_global::<SeenRecords>();
            state.pane_facts.program_records.iter().any(|record| {
                PaneState::of_record(&record.state).stays_until_seen()
                    && !seen.is_some_and(|seen| seen.is_seen(state.session_id.as_str(), record))
            })
        })
    })
}

#[cfg(test)]
fn terminal_of(
    workspace: &Workspace,
    surface_id: u64,
    cx: &App,
) -> gpui::Entity<crate::terminal::TerminalView> {
    workspace
        .collect_panes()
        .iter()
        .find_map(|pane| {
            pane.read(cx)
                .terminals()
                .find(|terminal| terminal.read(cx).surface_id() == surface_id)
                .cloned()
        })
        .expect("the workspace holds the surface")
}

#[cfg(test)]
pub(crate) fn declare_for_test(
    workspace: &Workspace,
    surface_id: u64,
    state: &str,
    updated_at_ms: u64,
    cx: &mut App,
) {
    let record: ProgramRecord = serde_json::from_value(serde_json::json!({
        "id": "",
        "state": state,
        "updated_at_ms": updated_at_ms,
    }))
    .expect("a program record");
    terminal_of(workspace, surface_id, cx).update(cx, |view, _| {
        view.terminal.pane_facts.program_records = vec![record];
    });
}

#[cfg(test)]
pub(crate) fn see_for_test(workspace: &Workspace, surface_id: u64, cx: &mut App) {
    let terminal = terminal_of(workspace, surface_id, cx);
    let (session, records) = {
        let state = &terminal.read(cx).terminal;
        (
            state.session_id.as_str().to_string(),
            state.pane_facts.program_records.clone(),
        )
    };
    cx.default_global::<SeenRecords>()
        .mark_viewed(&session, &records);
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
    fn pane_state_orders_idle_done_working_error_blocked() {
        assert!(PaneState::Idle < PaneState::Done);
        assert!(PaneState::Done < PaneState::Working);
        assert!(PaneState::Working < PaneState::Error);
        assert!(PaneState::Error < PaneState::Blocked);
    }

    #[test]
    fn a_receipt_hides_only_the_report_it_names() {
        let mut seen = SeenRecords::default();
        let done = record("", "done", 5);
        assert!(seen.mark_viewed("s", std::slice::from_ref(&done)));
        assert!(seen.is_seen("s", &done));
        assert!(!seen.is_seen("s", &record("", "done", 6)));
        assert!(!seen.is_seen("t", &done));
    }

    #[test]
    fn the_oldest_receipt_leaves_past_the_cap() {
        let mut seen =
            SeenRecords::from_receipts((0..MAX_SEEN_RECEIPTS as u64).map(|at| Receipt {
                session_id: "s".into(),
                record_id: "r".into(),
                updated_at_ms: at,
            }));
        assert_eq!(seen.len(), MAX_SEEN_RECEIPTS);
        seen.mark_viewed("s", &[record("r", "done", 99_999)]);
        assert_eq!(seen.len(), MAX_SEEN_RECEIPTS);
        assert!(!seen.is_seen("s", &record("r", "done", 0)));
        assert!(seen.is_seen("s", &record("r", "done", 1)));
        assert!(seen.is_seen("s", &record("r", "done", 99_999)));
        let file: serde_json::Value =
            serde_json::from_slice(&seen.file_bytes(|_| true)).expect("the seen file is JSON");
        assert_eq!(
            file["receipts"].as_array().map(Vec::len),
            Some(MAX_SEEN_RECEIPTS)
        );
    }

    #[test]
    fn a_held_record_stays_unseen_while_viewed_and_is_seen_after_release() {
        let mut seen = SeenRecords::default();
        let done = [record("", "done", 5)];
        seen.mark_viewed("s", &done);
        assert!(seen.mark_unread("s", &done));
        assert!(!seen.mark_viewed("s", &done));
        assert!(!seen.is_seen("s", &done[0]));
        let viewed: HashSet<String> = ["s".to_string()].into();
        assert!(!seen.release_holds_outside(&viewed));
        assert!(seen.release_holds_outside(&HashSet::new()));
        assert!(seen.mark_viewed("s", &done));
        assert!(seen.is_seen("s", &done[0]));
    }

    #[test]
    fn idle_and_working_records_cannot_be_marked_unread() {
        let mut seen = SeenRecords::default();
        assert!(!seen.mark_unread("s", &[record("a", "idle", 1), record("b", "working", 2)]));
    }
}
