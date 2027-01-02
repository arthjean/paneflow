use gpui::{Context, Entity, Window};

use crate::PaneFlowApp;
use crate::app::diff_dock::code::view::CodeView;
use crate::app::hosted_sessions::{pane_terminals, tab_terminals};
use crate::app::unsaved_dialog::UnsavedContinuation;
use crate::pane_group::PaneGroup;
use crate::terminal::TerminalView;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CloseIntent {
    Stop,
    Hold,
}

#[derive(Clone)]
pub(crate) enum CloseTarget {
    Pane(Entity<PaneGroup>),
    FocusedPane(Entity<PaneGroup>),
    FloatingWindow(paneflow_layout::LayerId),
    Surface {
        pane: Entity<PaneGroup>,
        terminal: Entity<TerminalView>,
    },
    Tab {
        ws_idx: usize,
        tab_idx: usize,
    },
    Workspace(usize),
    DiffTerminal(usize),
}

pub(crate) const STALE_CLOSE_MESSAGE: &str =
    "Nothing was closed: the tabs changed while the dialog was open";

pub(crate) fn close_target_tabs(
    workspaces: &[crate::workspace::Workspace],
    target: &CloseTarget,
) -> Vec<u64> {
    match target {
        CloseTarget::FloatingWindow(layer) => floating_window(workspaces.iter(), *layer)
            .filter(|(tab, _)| tab.tiled().is_none() && tab.floating.len() == 1)
            .map(|(tab, _)| vec![tab.id])
            .unwrap_or_default(),
        CloseTarget::Tab { ws_idx, tab_idx } => workspaces
            .get(*ws_idx)
            .and_then(|ws| ws.tabs().get(*tab_idx))
            .map(|tab| vec![tab.id])
            .unwrap_or_default(),
        CloseTarget::Workspace(idx) => workspaces
            .get(*idx)
            .map(|ws| ws.tabs().iter().map(|tab| tab.id).collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

pub(crate) fn floating_window<'a>(
    workspaces: impl IntoIterator<Item = &'a crate::workspace::Workspace>,
    layer: paneflow_layout::LayerId,
) -> Option<(
    &'a crate::workspace::Tab,
    &'a crate::workspace::FloatingLayer,
)> {
    workspaces
        .into_iter()
        .flat_map(|ws| ws.tabs())
        .find_map(|tab| {
            tab.floating
                .iter()
                .find(|held| held.id == layer)
                .map(|held| (tab, held))
        })
}

fn discard_unsaved(views: Vec<Entity<CodeView>>, cx: &mut gpui::App) {
    for view in views {
        view.update(cx, |view, _| view.discard_unsaved());
    }
}

impl PaneFlowApp {
    pub(crate) fn close_target_terminals(
        &self,
        target: &CloseTarget,
        cx: &gpui::App,
    ) -> Vec<Entity<TerminalView>> {
        match target {
            CloseTarget::FloatingWindow(layer) => floating_window(self.grids(), *layer)
                .map(|(_, window)| window.tree.collect_leaves())
                .unwrap_or_default()
                .iter()
                .flat_map(|pane| pane_terminals(pane, cx))
                .collect(),
            CloseTarget::Pane(pane) | CloseTarget::FocusedPane(pane) => pane_terminals(pane, cx),
            CloseTarget::Surface { terminal, .. } => vec![terminal.clone()],
            CloseTarget::Tab { ws_idx, tab_idx } => self
                .workspaces
                .get(*ws_idx)
                .and_then(|ws| ws.tabs().get(*tab_idx))
                .map(|tab| tab_terminals(tab, cx))
                .unwrap_or_default(),
            CloseTarget::Workspace(idx) => self
                .workspaces
                .get(*idx)
                .map(|ws| {
                    ws.collect_panes()
                        .iter()
                        .flat_map(|pane| pane_terminals(pane, cx))
                        .collect()
                })
                .unwrap_or_default(),
            CloseTarget::DiffTerminal(index) => match self.diff_dock.diff_tabs.get(*index) {
                Some(crate::app::diff_dock::DiffDockTab::Terminal(terminal)) => {
                    vec![terminal.clone()]
                }
                _ => Vec::new(),
            },
        }
    }

    pub(crate) fn request_close(
        &mut self,
        target: CloseTarget,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.unsaved_dialog.is_some() {
            return;
        }
        if let CloseTarget::Workspace(idx) = &target
            && self.ask_about_detached(*idx, cx)
        {
            return;
        }
        let unsaved = self.unsaved_views_for_close(&target, cx);
        if self.ask_about_unsaved(unsaved, UnsavedContinuation::Close(target.clone()), cx) {
            return;
        }
        self.request_close_checked(target, Vec::new(), window, cx);
    }

    pub(crate) fn request_close_checked(
        &mut self,
        target: CloseTarget,
        discard: Vec<Entity<CodeView>>,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        discard_unsaved(discard, cx);
        self.perform_close(target, CloseIntent::Hold, window, cx);
    }

    pub(crate) fn perform_close(
        &mut self,
        target: CloseTarget,
        intent: CloseIntent,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if let CloseTarget::DiffTerminal(_) = target {
            let terminals = self.close_target_terminals(&target, cx);
            self.stop_terminals(terminals, cx);
        }
        let undoable_for_secs = if intent == CloseIntent::Hold {
            self.undoable_at_the_server()
        } else {
            0
        };
        if let Some(window) = window.as_deref() {
            self.note_layout_focus(window, cx);
        }
        match target {
            CloseTarget::FloatingWindow(layer) => self.close_floating_window(layer, cx),
            CloseTarget::Pane(pane) => {
                self.close_pane_through_model(&pane, undoable_for_secs, cx);
            }
            CloseTarget::FocusedPane(pane) => {
                if let Some(window) = window {
                    self.remove_focused_pane(pane, window, cx);
                }
            }
            CloseTarget::Surface { pane, terminal } => {
                self.close_surface_through_model(&pane, &terminal, undoable_for_secs, cx);
            }
            CloseTarget::Tab { ws_idx, tab_idx } => {
                if let Some(window) = window {
                    let keep_sessions = intent == CloseIntent::Hold;
                    self.remove_workspace_tab(ws_idx, tab_idx, keep_sessions, window, cx);
                }
            }
            CloseTarget::Workspace(idx) => {
                self.remove_workspace(idx, undoable_for_secs, window, cx);
            }
            CloseTarget::DiffTerminal(index) => {
                self.remove_diff_tab(index, cx);
                if let Some(window) = window {
                    self.focus_diff_tab(self.diff_dock.diff_active_tab, window, cx);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn a_close_target_resolves_to_other_tabs_once_the_indices_shift(cx: &mut gpui::TestAppContext) {
        use crate::workspace::{Tab, Workspace};
        use gpui::AppContext as _;

        let mut cx = cx.add_empty_window();
        let cx = &mut cx;
        let mut workspaces: Vec<Workspace> = (1..=2)
            .map(|id| {
                let terminal = cx.new(|cx| TerminalView::display_only_for_test(id, cx));
                let pane = cx.new(|cx| PaneGroup::new(terminal, id, cx));
                Workspace::with_id(id, format!("ws{id}"), pane)
            })
            .collect();
        let mut tabs = workspaces[0].take_tabs();
        tabs.push(Tab::new("second", None));
        workspaces[0].project_tabs(tabs, 1);
        let tab = CloseTarget::Tab {
            ws_idx: 0,
            tab_idx: 1,
        };
        let workspace = CloseTarget::Workspace(1);
        let tab_seen = close_target_tabs(&workspaces, &tab);
        let workspace_seen = close_target_tabs(&workspaces, &workspace);
        assert_eq!(tab_seen.len(), 1);
        assert_eq!(workspace_seen.len(), 1);

        let mut tabs = workspaces[0].take_tabs();
        tabs.remove(0);
        workspaces[0].project_tabs(tabs, 0);
        assert_ne!(
            close_target_tabs(&workspaces, &tab),
            tab_seen,
            "a closed neighbor shifts the tab index to another tab"
        );

        workspaces.remove(0);
        assert_ne!(
            close_target_tabs(&workspaces, &workspace),
            workspace_seen,
            "a removed workspace shifts the workspace index"
        );
    }
}
