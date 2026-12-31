use std::collections::{HashMap, HashSet};

use paneflow_config::schema::SessionId;
use paneflow_host::pane_facts::ProgramRecord;

use gpui::{App, AppContext as _, BorrowAppContext as _, Context, Entity};

use crate::PaneFlowApp;
use crate::pane_state::{Receipt, SeenRecords};
use crate::terminal::TerminalView;

impl PaneFlowApp {
    pub(crate) fn viewed_terminals(
        &self,
        main_window_active: bool,
        cx: &App,
    ) -> Vec<Entity<TerminalView>> {
        if !main_window_active || self.settings_section.is_some() {
            return Vec::new();
        }
        self.active_workspace()
            .into_iter()
            .flat_map(|ws| ws.active_tab().shown_panes())
            .filter_map(|pane| pane.read(cx).active_terminal_opt().cloned())
            .collect()
    }

    pub(crate) fn mark_viewed_records_seen(
        &mut self,
        main_window_active: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !cx.has_global::<SeenRecords>() {
            return false;
        }
        let viewed = self.viewed_terminals(main_window_active, cx);
        let viewed_elsewhere = if main_window_active && self.settings_section.is_none() {
            self.remote_hosts.records_on_screen()
        } else {
            Vec::new()
        };
        let marked = cx.update_global::<SeenRecords, _>(|seen, cx| {
            let mut sessions = HashSet::with_capacity(viewed.len());
            let mut marked = false;
            for terminal in &viewed {
                let state = &terminal.read(cx).terminal;
                let session = state.session_id.as_str();
                marked |= seen.mark_viewed(session, &state.pane_facts.program_records);
                sessions.insert(session.to_string());
            }
            for (session, records) in &viewed_elsewhere {
                marked |= seen.mark_viewed(session.as_str(), records);
                sessions.insert(session.to_string());
            }
            seen.release_holds_outside(&sessions);
            marked
        });
        if marked {
            self.save_seen_records(cx);
            if let Some(sidebar) = self.sidebar_view.clone() {
                sidebar.update(cx, |_, cx| cx.notify());
            }
        }
        marked
    }

    pub(crate) fn mark_tab_unread(
        &mut self,
        ws_idx: usize,
        tab_idx: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self
            .workspaces
            .get(ws_idx)
            .and_then(|workspace| workspace.tabs().get(tab_idx))
        else {
            return;
        };
        let terminals: Vec<Entity<TerminalView>> = tab
            .collect_panes()
            .iter()
            .flat_map(|pane| pane.read(cx).terminals().cloned().collect::<Vec<_>>())
            .collect();
        self.mark_terminals_unread(&terminals, cx);
    }

    pub(crate) fn mark_terminals_unread(
        &mut self,
        terminals: &[Entity<TerminalView>],
        cx: &mut Context<Self>,
    ) {
        if !cx.has_global::<SeenRecords>() {
            return;
        }
        let marked = cx.update_global::<SeenRecords, _>(|seen, cx| {
            let mut marked = false;
            for terminal in terminals {
                let state = &terminal.read(cx).terminal;
                marked |=
                    seen.mark_unread(state.session_id.as_str(), &state.pane_facts.program_records);
            }
            marked
        });
        if marked {
            self.seen_records_changed(cx);
        }
    }

    pub(crate) fn mark_records(
        &mut self,
        sessions: &[(SessionId, Vec<ProgramRecord>)],
        unread: bool,
        cx: &mut Context<Self>,
    ) {
        if !cx.has_global::<SeenRecords>() {
            return;
        }
        let marked = cx.update_global::<SeenRecords, _>(|seen, _| {
            sessions.iter().fold(false, |marked, (session, records)| {
                let session = session.as_str();
                marked
                    | if unread {
                        seen.mark_unread(session, records)
                    } else {
                        seen.mark_viewed(session, records)
                    }
            })
        });
        if marked {
            self.seen_records_changed(cx);
        }
    }

    fn seen_records_changed(&mut self, cx: &mut Context<Self>) {
        self.save_seen_records(cx);
        if let Some(sidebar) = self.sidebar_view.clone() {
            sidebar.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    pub(crate) fn mark_active_tab_unread(&mut self, cx: &mut Context<Self>) {
        let Some(ws_idx) = self.shown_workspace_idx() else {
            return;
        };
        let tab_idx = self.workspaces[ws_idx].active_tab_idx();
        self.mark_tab_unread(ws_idx, tab_idx, cx);
    }

    pub(crate) fn tab_can_be_marked_unread(&self, ws_idx: usize, tab_idx: usize, cx: &App) -> bool {
        self.workspaces
            .get(ws_idx)
            .and_then(|workspace| workspace.tabs().get(tab_idx))
            .is_some_and(|tab| {
                tab.collect_panes().iter().any(|pane| {
                    pane.read(cx).terminals().any(|terminal| {
                        terminal
                            .read(cx)
                            .terminal
                            .pane_facts
                            .program_records
                            .iter()
                            .any(|record| {
                                crate::pane_state::PaneState::of_record(&record.state)
                                    .can_be_marked_unread()
                            })
                    })
                })
            })
    }

    pub(crate) fn mark_workspace_seen(&mut self, ws_idx: usize, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspaces.get(ws_idx) else {
            return;
        };
        if !cx.has_global::<SeenRecords>() {
            return;
        }
        let terminals: Vec<Entity<TerminalView>> = workspace
            .collect_panes()
            .iter()
            .flat_map(|pane| pane.read(cx).terminals().cloned().collect::<Vec<_>>())
            .collect();
        let marked = cx.update_global::<SeenRecords, _>(|seen, cx| {
            let mut marked = false;
            for terminal in &terminals {
                let state = &terminal.read(cx).terminal;
                marked |=
                    seen.mark_viewed(state.session_id.as_str(), &state.pane_facts.program_records);
            }
            marked
        });
        if marked {
            self.seen_records_changed(cx);
        }
    }

    pub(crate) fn seen_records_file(&self, cx: &App) -> Vec<u8> {
        let mut reported: HashMap<String, HashSet<(String, u64)>> = HashMap::new();
        let mut unreported: HashSet<String> = HashSet::new();
        for workspace in &self.workspaces {
            for pane in workspace.collect_panes() {
                for terminal in pane.read(cx).terminals() {
                    let state = &terminal.read(cx).terminal;
                    let session = state.session_id.as_str().to_string();
                    if self.host_agents.row(&state.session_id).is_some() {
                        reported.entry(session).or_default().extend(
                            state
                                .pane_facts
                                .program_records
                                .iter()
                                .map(|record| (record.id.clone(), record.updated_at_ms)),
                        );
                    } else {
                        unreported.insert(session);
                    }
                }
            }
        }
        for (session, records) in self.remote_hosts.every_record() {
            reported.entry(session.to_string()).or_default().extend(
                records
                    .iter()
                    .map(|record| (record.id.clone(), record.updated_at_ms)),
            );
        }
        let some_are_unknown = self.remote_hosts.some_sessions_are_unknown();
        let keep = |receipt: &Receipt| match reported.get(&receipt.session_id) {
            Some(records) => records.contains(&(receipt.record_id.clone(), receipt.updated_at_ms)),
            None => some_are_unknown || unreported.contains(&receipt.session_id),
        };
        cx.try_global::<SeenRecords>()
            .map(|seen| seen.file_bytes(keep))
            .unwrap_or_default()
    }

    pub(crate) fn save_seen_records(&self, cx: &mut Context<Self>) {
        let Some(path) = paneflow_home::seen_records_path() else {
            return;
        };
        let bytes = self.seen_records_file(cx);
        cx.background_spawn(async move {
            if let Err(error) = paneflow_home::write_atomically(&path, &bytes) {
                log::warn!("cannot save {}: {error}", path.display());
            }
        })
        .detach();
    }
}
