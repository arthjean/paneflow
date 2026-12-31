use gpui::{Context, Entity, Focusable as _, Window};
use paneflow_layout::{Op, SlotId, Step, Toward};

use super::LayoutBridge;
use crate::PaneFlowApp;
use crate::pane_group::PaneGroup;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaneMotion {
    Toward(Toward),
    Step(Step),
}

impl LayoutBridge {
    fn slot_reached(&self, from: SlotId, motion: PaneMotion) -> Option<SlotId> {
        let tab = self.state_of(from.0).tab_of_slot(from)?;
        match motion {
            PaneMotion::Toward(toward) => {
                tab.slot_toward(from, toward, false, |slot| tab.seen_rank(slot))
            }
            PaneMotion::Step(step) => tab.slot_after(from, step, false),
        }
    }
}

impl PaneFlowApp {
    pub(crate) fn move_pane_focus(
        &mut self,
        from: Option<Entity<PaneGroup>>,
        motion: PaneMotion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.adopt_layout(cx);
        let reached = from
            .and_then(|pane| self.layout.pane_id(&pane))
            .and_then(|from| self.layout.slot_reached(from, motion));
        let Some(slot) = reached else {
            return false;
        };
        let raise = matches!(motion, PaneMotion::Toward(_));
        let shown = self
            .layout
            .pane(slot)
            .filter(|pane| self.shown_tab().is_some_and(|tab| tab.shows_pane(pane)));
        match shown {
            Some(pane) => {
                pane.read(cx).focus_handle(cx).focus(window, cx);
                if raise {
                    self.raise_floating_window_of(&pane, cx);
                }
            }
            None => {
                if let Err(error) = self.apply_layout_op(Op::ShowPane { pane: slot, raise }, cx) {
                    log::debug!("layout: the pane to show was refused: {error}");
                    return false;
                }
            }
        }
        true
    }
}
