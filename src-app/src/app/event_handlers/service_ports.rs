use gpui::{App, Context};

use crate::PaneFlowApp;
use crate::workspace::{PortEntry, Workspace, one_per_port};

pub(in crate::app) fn merge_service_label(
    labels: &mut std::collections::HashMap<u16, crate::terminal::ServiceInfo>,
    info: crate::terminal::ServiceInfo,
) -> bool {
    if labels.get(&info.port) == Some(&info) {
        return false;
    }
    labels.insert(info.port, info);
    true
}

fn may_name<'a>(speaker: &str, mut holders: impl Iterator<Item = &'a str>) -> bool {
    let Some(first) = holders.next() else {
        return true;
    };
    first == speaker || holders.any(|holder| holder == speaker)
}

impl PaneFlowApp {
    pub(in crate::app) fn speaks_for_its_port(
        &self,
        at: usize,
        terminal: &gpui::Entity<crate::terminal::TerminalView>,
        port: u16,
        cx: &App,
    ) -> bool {
        let sessions: Vec<_> = self.workspaces[at]
            .collect_panes()
            .iter()
            .flat_map(|pane| pane.read(cx).terminals())
            .map(|terminal| terminal.read(cx).terminal.session_id.clone())
            .collect();
        let holders = sessions
            .iter()
            .map(|session| session.as_str())
            .filter(|session| {
                let held = self.layout.sync.ports_of(session);
                held.iter().any(|entry| entry.port == port)
            });
        may_name(terminal.read(cx).terminal.session_id.as_str(), holders)
    }

    pub(crate) fn workspace_ports(&self, workspace: &Workspace, cx: &App) -> Vec<PortEntry> {
        let mut entries: Vec<PortEntry> = workspace
            .collect_panes()
            .iter()
            .flat_map(|pane| pane.read(cx).terminals())
            .flat_map(|terminal| {
                let session = &terminal.read(cx).terminal.session_id;
                self.layout.sync.ports_of(session.as_str())
            })
            .cloned()
            .collect();
        one_per_port(&mut entries);
        entries
    }

    pub(in crate::app) fn forget_closed_ports(
        &mut self,
        session: &str,
        closed: &[u16],
        cx: &mut Context<Self>,
    ) {
        for terminal in self.attached_terminals(cx) {
            if terminal.read(cx).terminal.session_id.as_str() != session {
                continue;
            }
            terminal.update(cx, |view, _| view.terminal.forget_reported_ports(closed));
            if let Some(at) = self.workspace_idx_for_terminal(&terminal, cx) {
                let still_open = self.workspace_ports(&self.workspaces[at], cx);
                self.workspaces[at].service_labels.retain(|port, _| {
                    !closed.contains(port) || still_open.iter().any(|entry| entry.port == *port)
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_that_mentions_the_open_port_of_another_does_not_name_it() {
        assert!(!may_name("backend", ["frontend"].into_iter()));
        assert!(may_name("frontend", ["backend", "frontend"].into_iter()));
        assert!(may_name("frontend", std::iter::empty()));
    }
}
