use gpui::{App, Context, Focusable as _, Window};

use crate::PaneFlowApp;
use paneflow_layout::{Step, Toward};

use crate::app::layout_bridge::PaneMotion;
use crate::workspace::{Tab, Workspace};
use crate::{
    FocusBack, FocusDown, FocusForward, FocusLeft, FocusNextPane, FocusPreviousPane, FocusReturn,
    FocusRight, FocusUp, JumpNextWaiting,
};

impl PaneFlowApp {
    pub(crate) fn shown_tab(&self) -> Option<&Tab> {
        self.shown_workspace().map(Workspace::active_tab)
    }

    pub(crate) fn pane_grid_mounted(&self) -> bool {
        self.settings_section.is_none()
            && self.diff_dock.maximized.is_none()
            && self.shown_tab().is_some_and(Tab::has_panes)
    }

    pub(crate) fn focus_active_pane(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pane_grid_mounted()
            && let Some(ws) = self.shown_workspace()
        {
            ws.focus_first(window, cx);
        }
    }

    pub(crate) fn return_focus(
        &self,
        origin: &FocusReturn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !origin.restore(window, cx) {
            self.focus_active_pane(window, cx);
        }
    }

    pub(crate) fn handle_focus_lost(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match window.focus_lost_restore_target(cx) {
            Some(ancestor) => window.focus(&ancestor, cx),
            None => match self.focused_layout_pane().filter(|pane| {
                self.pane_grid_mounted() && self.shown_tab().is_some_and(|tab| tab.shows_pane(pane))
            }) {
                Some(pane) => pane.read(cx).focus_handle(cx).focus(window, cx),
                None => self.focus_active_pane(window, cx),
            },
        }
    }

    pub(crate) fn handle_focus(
        &mut self,
        motion: PaneMotion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.shown_tab().filter(|tab| tab.has_panes()) {
            let from = tab
                .focused_pane(window, cx)
                .or_else(|| self.focused_layout_pane());
            if self.move_pane_focus(from, motion, window, cx) {
                self.user_moved_focus |= crate::keybindings::a_user_acts();
            } else {
                self.show_toast(
                    match motion {
                        PaneMotion::Toward(_) => "No pane in that direction",
                        PaneMotion::Step(Step::Next) => "No pane after this one",
                        PaneMotion::Step(Step::Previous) => "No pane before this one",
                    },
                    cx,
                );
            }
        }
        cx.notify();
    }

    pub(crate) fn claim_the_focused_terminal(&self, window: &Window, cx: &App) {
        if let Some(terminal) = self
            .shown_tab()
            .and_then(|tab| tab.focused_pane(window, cx))
            .and_then(|pane| pane.read(cx).active_terminal_opt().cloned())
        {
            terminal.read(cx).claim_terminal();
        }
    }

    pub(crate) fn note_window_bounds(&mut self, window: &Window, cx: &App) {
        let size = window.bounds().size;
        let resized = self
            .window_size
            .replace(size)
            .is_some_and(|old| old != size);
        if !resized
            || !self.window_touched
            || !window.is_window_active()
            || !self.pane_grid_mounted()
        {
            return;
        }
        let Some(tab) = self.shown_tab() else {
            return;
        };
        for pane in tab.shown_panes() {
            if let Some(terminal) = pane.read(cx).active_terminal_opt() {
                terminal.read(cx).claim_terminal_on_window_resize();
            }
        }
    }

    pub(crate) fn handle_focus_left(
        &mut self,
        _: &FocusLeft,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.handle_focus(PaneMotion::Toward(Toward::Left), w, cx);
    }
    pub(crate) fn handle_focus_right(
        &mut self,
        _: &FocusRight,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.handle_focus(PaneMotion::Toward(Toward::Right), w, cx);
    }
    pub(crate) fn handle_focus_up(&mut self, _: &FocusUp, w: &mut Window, cx: &mut Context<Self>) {
        self.handle_focus(PaneMotion::Toward(Toward::Up), w, cx);
    }
    pub(crate) fn handle_focus_down(
        &mut self,
        _: &FocusDown,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.handle_focus(PaneMotion::Toward(Toward::Down), w, cx);
    }

    pub(crate) fn handle_focus_next_pane(
        &mut self,
        _: &FocusNextPane,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.handle_focus(PaneMotion::Step(Step::Next), w, cx);
    }

    pub(crate) fn handle_focus_previous_pane(
        &mut self,
        _: &FocusPreviousPane,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.handle_focus(PaneMotion::Step(Step::Previous), w, cx);
    }

    pub(crate) fn handle_focus_back(
        &mut self,
        _: &FocusBack,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.user_moved_focus |= crate::keybindings::a_user_acts();
        self.move_through_the_focus("focus_back", window, cx);
    }

    pub(crate) fn handle_focus_forward(
        &mut self,
        _: &FocusForward,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.user_moved_focus |= crate::keybindings::a_user_acts();
        self.move_through_the_focus("focus_forward", window, cx);
    }

    fn move_through_the_focus(&mut self, action: &str, window: &Window, cx: &mut Context<Self>) {
        if self.remote_hosts.active() {
            self.run_remote_action(action.into(), None, cx);
        } else {
            self.run_server_action(action, window, cx);
        }
    }

    pub(crate) fn handle_jump_next_waiting(
        &mut self,
        _: &JumpNextWaiting,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids: Vec<u64> = crate::app::sidebar::agents::awaiting_agent_surfaces(
            &self.workspaces,
            self.active_space.as_ref(),
            cx,
        )
        .into_iter()
        .filter(|&surface_id| self.locate_surface(surface_id).is_some())
        .collect();
        let Some(next) = next_in_cycle(&ids, self.jump_cursor) else {
            return;
        };
        if self.activate_attention_surface(next, window, cx) {
            self.user_moved_focus |= crate::keybindings::a_user_acts();
        }
    }
}

fn next_in_cycle(order: &[u64], last: Option<u64>) -> Option<u64> {
    if order.is_empty() {
        return None;
    }
    match last.and_then(|l| order.iter().position(|&x| x == l)) {
        Some(pos) => Some(order[(pos + 1) % order.len()]),
        None => Some(order[0]),
    }
}

#[cfg(test)]
mod tests {
    use super::next_in_cycle;

    #[test]
    fn empty_set_is_none() {
        assert_eq!(next_in_cycle(&[], None), None);
        assert_eq!(next_in_cycle(&[], Some(7)), None);
    }

    #[test]
    fn unset_or_stale_cursor_starts_at_first() {
        assert_eq!(next_in_cycle(&[10, 20, 30], None), Some(10));
        assert_eq!(next_in_cycle(&[10, 20, 30], Some(99)), Some(10));
    }

    #[test]
    fn cycles_and_wraps() {
        assert_eq!(next_in_cycle(&[10, 20, 30], Some(10)), Some(20));
        assert_eq!(next_in_cycle(&[10, 20, 30], Some(30)), Some(10));
        assert_eq!(next_in_cycle(&[10], Some(10)), Some(10));
    }
}
