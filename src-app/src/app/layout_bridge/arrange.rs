use gpui::{Context, Entity};
use paneflow_layout::{Op, OpError, Preset, TabId};

use crate::PaneFlowApp;
use crate::layout::LayoutTree;
use crate::pane::Pane;

impl PaneFlowApp {
    fn model_active_tab(&mut self, ws_idx: usize, cx: &mut Context<Self>) -> Option<TabId> {
        self.adopt_layout(cx);
        let tab = self.workspaces.get(ws_idx)?.active_tab().id;
        self.layout.tab_id(tab)
    }

    fn model_zoomed_pane(&self, tab: TabId) -> Option<Entity<Pane>> {
        let state = self.layout.model.state();
        let (ws, idx) = state.find_tab(tab)?;
        state.workspaces[ws].tabs[idx]
            .zoomed
            .and_then(|pane| self.layout.pane(pane))
    }

    pub(crate) fn zoom_pane_through_model(
        &mut self,
        ws_idx: usize,
        pane: &Entity<Pane>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab) = self.model_active_tab(ws_idx, cx) else {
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
        ws_idx: usize,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Pane>> {
        let tab = self.model_active_tab(ws_idx, cx)?;
        let zoomed = self.model_zoomed_pane(tab)?;
        self.apply_layout_op(Op::SetZoom { tab, pane: None }, cx)
            .ok()?;
        Some(zoomed)
    }

    pub(crate) fn divider_drag_ended(&mut self, split: usize, cx: &mut Context<Self>) {
        let Some(id) = self.layout.split_ids.get(&split).copied() else {
            return;
        };
        let ratios = self.workspaces.iter().find_map(|ws| {
            ws.tabs().iter().find_map(|tab| {
                [tab.root.as_ref(), tab.saved_layout.as_ref()]
                    .into_iter()
                    .flatten()
                    .find_map(|root| root.split_ratios(split))
            })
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
            ws.tabs().iter().any(|tab| {
                [tab.root.as_ref(), tab.saved_layout.as_ref()]
                    .into_iter()
                    .flatten()
                    .any(LayoutTree::cancel_resize)
            })
        });
        if dragging {
            self.project_layout(cx);
        }
    }

    pub(crate) fn exit_pane_zoom_through_model(
        &mut self,
        pane: &Entity<Pane>,
        cx: &mut Context<Self>,
    ) {
        self.adopt_layout(cx);
        let Some(id) = self.layout.pane_id(pane) else {
            return;
        };
        let state = self.layout.model.state();
        let Some((ws, idx)) = state.find_placed_pane(id) else {
            return;
        };
        let tab = &state.workspaces[ws].tabs[idx];
        if tab.zoomed.is_none() {
            return;
        }
        let tab = tab.id;
        let _ = self.apply_layout_op(Op::SetZoom { tab, pane: None }, cx);
    }

    pub(crate) fn reveal_pane_through_model(
        &mut self,
        ws_idx: usize,
        pane: &Entity<Pane>,
        cx: &mut Context<Self>,
    ) -> bool {
        let holding_tab = self.workspaces.get(ws_idx).and_then(|ws| {
            ws.tabs()
                .iter()
                .position(|tab| {
                    tab.root
                        .as_ref()
                        .is_some_and(|root| root.contains_leaf(pane))
                })
                .filter(|&tab_idx| tab_idx != ws.active_tab_idx())
        });
        if let Some(tab_idx) = holding_tab {
            let pending = self.pending_pane_focus.clone();
            self.select_tab_through_model(ws_idx, tab_idx, cx);
            self.pending_pane_focus = pending;
        }
        let hidden = self.workspaces.get(ws_idx).is_some_and(|ws| {
            let tab = ws.active_tab();
            tab.is_zoomed()
                && !tab
                    .root
                    .as_ref()
                    .is_some_and(|root| root.contains_leaf(pane))
        });
        if hidden {
            self.exit_zoom_through_model(ws_idx, cx);
        }
        hidden
    }

    pub(crate) fn apply_preset_through_model(
        &mut self,
        preset: Preset,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(ws_idx) = self.shown_workspace_idx() else {
            return false;
        };
        let Some(tab) = self.model_active_tab(ws_idx, cx) else {
            return false;
        };
        self.apply_layout_op(Op::ApplyPreset { tab, preset }, cx)
            .is_ok()
    }

    pub(crate) fn equalize_through_model(&mut self, cx: &mut Context<Self>) {
        let Some(ws_idx) = self.shown_workspace_idx() else {
            return;
        };
        if let Some(tab) = self.model_active_tab(ws_idx, cx) {
            let _ = self.apply_layout_op(Op::Equalize { tab }, cx);
        }
    }

    pub(crate) fn launch_template_through_model(
        &mut self,
        ws_idx: usize,
        tree: &LayoutTree,
        focus: Option<&Entity<Pane>>,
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
                .filter(|tab| tab.root.is_some())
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
