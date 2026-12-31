use gpui::{Context, Entity};
use paneflow_layout::{Op, OpError, Preset, TabId};

use crate::PaneFlowApp;
use crate::layout::LayoutTree;
use crate::pane_group::PaneGroup;

impl PaneFlowApp {
    fn model_tab(&mut self, tab: u64, cx: &mut Context<Self>) -> Option<TabId> {
        self.adopt_layout(cx);
        self.layout.tab_id(tab)
    }

    fn model_shown_tab(&mut self, cx: &mut Context<Self>) -> Option<TabId> {
        let tab = self.shown_tab()?.id;
        self.model_tab(tab, cx)
    }

    fn model_zoomed_pane(&self, tab: TabId) -> Option<Entity<PaneGroup>> {
        let state = self.layout.state_of(tab.0);
        let (ws, idx) = state.find_tab(tab)?;
        let tab = &state.workspaces[ws].tabs[idx];
        tab.floating_zoomed
            .or(tab.zoomed)
            .and_then(|pane| self.layout.pane(pane))
    }

    pub(crate) fn zoom_pane_through_model(
        &mut self,
        tab: u64,
        pane: &Entity<PaneGroup>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab) = self.model_tab(tab, cx) else {
            return false;
        };
        let Some(pane) = self.layout.pane_id(pane) else {
            return false;
        };
        self.apply_layout_op(
            Op::SetZoom {
                tab,
                pane: Some(pane),
            },
            cx,
        )
        .is_ok()
    }

    pub(crate) fn exit_zoom_through_model(
        &mut self,
        tab: u64,
        cx: &mut Context<Self>,
    ) -> Option<Entity<PaneGroup>> {
        let tab = self.model_tab(tab, cx)?;
        let zoomed = self.model_zoomed_pane(tab)?;
        self.apply_layout_op(Op::SetZoom { tab, pane: None }, cx)
            .ok()?;
        Some(zoomed)
    }

    pub(crate) fn divider_drag_ended(&mut self, split: usize, cx: &mut Context<Self>) {
        let Some(id) = self.layout.split_ids.get(&split).copied() else {
            return;
        };
        let ratios = self.grids().find_map(|ws| {
            ws.tabs()
                .iter()
                .find_map(|tab| tab.trees().find_map(|root| root.split_ratios(split)))
        });
        let Some(ratios) = ratios else {
            return;
        };
        self.layout.resizing = Some(split);
        let applied = self.apply_layout_op(Op::SetRatios { split: id, ratios }, cx);
        self.layout.resizing = None;
        if let Err(error) = applied {
            log::debug!("layout: a divider drag was refused: {error}");
            self.project_layout(cx);
            cx.notify();
        }
    }

    pub(crate) fn cancel_divider_drags(&mut self, cx: &mut Context<Self>) {
        let dragging = self.workspaces.iter().any(|ws| {
            ws.tabs()
                .iter()
                .any(|tab| tab.trees().any(LayoutTree::cancel_resize))
        });
        if dragging {
            self.project_layout(cx);
        }
        let dragging_there = self
            .shown_remote_workspace()
            .is_some_and(|ws| ws.active_tab().trees().any(LayoutTree::cancel_resize));
        if dragging_there {
            self.remote_hosts.draw_again();
            self.draw_the_remote_grid(cx);
        }
    }

    pub(crate) fn reveal_pane_through_model(
        &mut self,
        ws_idx: usize,
        pane: &Entity<PaneGroup>,
        cx: &mut Context<Self>,
    ) -> bool {
        let holding_tab = self.workspaces.get(ws_idx).and_then(|ws| {
            ws.tabs()
                .iter()
                .position(|tab| tab.contains_pane(pane))
                .filter(|&tab_idx| tab_idx != ws.active_tab_idx())
        });
        if let Some(tab_idx) = holding_tab {
            let pending = self.pending_pane_focus.clone();
            self.select_tab_through_model(ws_idx, tab_idx, cx);
            self.pending_pane_focus = pending;
        }
        let hidden = self.workspaces.get(ws_idx).is_some_and(|ws| {
            let tab = ws.active_tab();
            tab.is_zoomed() && tab.layer_of(pane).is_none() && !tab.shows_pane(pane)
        });
        let Some(tab) = self.workspaces.get(ws_idx).map(|ws| ws.active_tab().id) else {
            return hidden;
        };
        if hidden {
            self.exit_zoom_through_model(tab, cx);
        }
        self.reveal_floating_window(ws_idx, pane, cx) || hidden
    }

    pub(crate) fn apply_preset_through_model(
        &mut self,
        preset: Preset,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab) = self.model_shown_tab(cx) else {
            return false;
        };
        self.apply_layout_op(Op::ApplyPreset { tab, preset }, cx)
            .is_ok()
    }

    pub(crate) fn equalize_through_model(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.model_shown_tab(cx) {
            let _ = self.apply_layout_op(Op::Equalize { tab }, cx);
        }
    }

    pub(crate) fn launch_template_through_model(
        &mut self,
        ws_idx: usize,
        tree: &LayoutTree,
        focus: Option<&Entity<PaneGroup>>,
        cwd: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<(), OpError> {
        self.adopt_layout(cx);
        let workspace = self
            .workspaces
            .get(ws_idx)
            .and_then(|ws| self.layout.workspace_id(ws.id))
            .ok_or(OpError::NotFound)?;
        let replaced = {
            let state = self.layout.model.state();
            state
                .workspace_index(workspace)
                .and_then(|idx| state.workspaces[idx].active_tab())
                .filter(|tab| !tab.holds_no_pane())
                .map(|tab| tab.id)
        };
        let root = self.layout.stage_tree(tree, cx);
        let focus = focus.and_then(|pane| self.layout.pane_id(pane));
        self.apply_layout_op(
            Op::LaunchTemplate {
                workspace,
                root,
                focus,
                cwd,
                undoable_for_secs: paneflow_layout::WINDOW_UNDOABLE_SECS,
            },
            cx,
        )?;
        if let Some(closed) =
            replaced.filter(|tab| self.layout.model.state().find_tab(*tab).is_none())
        {
            self.prune_parked_diff_docks(cx);
            self.prune_worktree_states();
            self.show_tab_closed_toast(closed.get(), cx);
        }
        Ok(())
    }
}
