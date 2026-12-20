pub(crate) mod inventory;

use gpui::{Context, Entity, Window};
use paneflow_layout::{Op, PaneId};

use crate::app::close_policy::CloseTarget;
use crate::pane::Pane;
use crate::{PaneFlowApp, ToggleDetachedPane};

impl PaneFlowApp {
    pub(crate) fn handle_toggle_detached_pane(
        &mut self,
        _: &ToggleDetachedPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(pane) = self
            .nav_root()
            .and_then(|root| root.focused_pane(window, cx))
        {
            self.toggle_detached_pane(pane, window, cx);
        }
    }

    pub(crate) fn toggle_detached_pane(
        &mut self,
        pane: Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.detachable_pane_id(&pane).is_none() {
            self.show_toast("Connect to a server that supports detached panes", cx);
            return;
        }
        self.request_close(CloseTarget::DetachPane(pane), Some(window), cx);
    }

    pub(crate) fn detach_placed_pane(&mut self, pane: &Entity<Pane>, cx: &mut Context<Self>) {
        let Some(pane) = self.detachable_pane_id(pane) else {
            self.show_toast("Connect to a server that supports detached panes", cx);
            return;
        };
        self.cancel_divider_drags(cx);
        self.dismiss_transient_surfaces();
        if self.apply_layout_op(Op::DetachPane { pane }, cx).is_err() {
            self.show_toast("The pane could not be detached", cx);
        }
    }

    fn detachable_pane_id(&self, pane: &Entity<Pane>) -> Option<PaneId> {
        let pane_id = self.layout_pane_id(pane)?;
        let workspace = self
            .workspaces
            .iter()
            .find(|workspace| workspace.tab_for_pane(pane).is_some())?;
        let workspace = self.layout_workspace_id(workspace.id)?;
        self.layout
            .sync
            .can_detach(workspace.get())
            .then_some(pane_id)
    }
}
