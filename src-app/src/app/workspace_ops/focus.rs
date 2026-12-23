use gpui::{App, Context, Focusable as _, Window};

use crate::PaneFlowApp;
use crate::layout::{FocusDirection, FocusNav, focus_in_direction};
use crate::workspace::{Tab, Workspace};
use crate::{FocusDown, FocusLeft, FocusReturn, FocusRight, FocusUp, JumpNextWaiting};

impl PaneFlowApp {
    pub(crate) fn shown_tab(&self) -> Option<&Tab> {
        self.active_workspace().map(Workspace::active_tab)
    }

    pub(crate) fn pane_grid_mounted(&self) -> bool {
        !self.remote_hosts.active()
            && self.settings_section.is_none()
            && self.diff_dock.maximized.is_none()
            && self.shown_tab().is_some_and(Tab::has_panes)
    }

    pub(crate) fn focus_active_pane(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pane_grid_mounted()
            && let Some(ws) = self.active_workspace()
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
        dir: FocusDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.shown_tab().filter(|tab| tab.has_panes()) {
            if matches!(
                focus_in_direction(&tab.placed_trees(), dir, window, cx),
                FocusNav::Moved
            ) {
                self.user_moved_focus |= crate::keybindings::a_user_acts();
                if let Some(pane) = self
                    .shown_tab()
                    .and_then(|tab| tab.focused_pane(window, cx))
                {
                    self.raise_floating_window_of(&pane, cx);
                }
            } else {
                self.show_toast("No pane in that direction", cx);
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
        self.handle_focus(FocusDirection::Left, w, cx);
    }
    pub(crate) fn handle_focus_right(
        &mut self,
        _: &FocusRight,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.handle_focus(FocusDirection::Right, w, cx);
    }
    pub(crate) fn handle_focus_up(&mut self, _: &FocusUp, w: &mut Window, cx: &mut Context<Self>) {
        self.handle_focus(FocusDirection::Up, w, cx);
    }
    pub(crate) fn handle_focus_down(
        &mut self,
        _: &FocusDown,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.handle_focus(FocusDirection::Down, w, cx);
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
