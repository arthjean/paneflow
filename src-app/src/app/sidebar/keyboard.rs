use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, IntoElement, KeyDownEvent, Modifiers, Pixels, Point, Styled,
    Window, canvas, point,
};

use crate::app::drag::TabDrag;
use crate::{FocusWorkspacesSidebar, PaneFlowApp, ToggleWorkspacesSidebar};

use super::{SidebarRow, sidebar_is_compact};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SidebarCursor {
    Tree {
        workspace_id: u64,
        tab_id: Option<u64>,
    },
    Agent {
        surface_id: u64,
    },
}

pub(crate) type SidebarCursorBounds = Rc<Cell<Option<(SidebarCursor, Bounds<Pixels>)>>>;

pub(super) const SIDEBAR_ROW_MENU_SHORTCUT: &str = "Shift+F10";
pub(super) const SIDEBAR_ROW_MENU_HINT: &str = "Shift+F10 opens the context menu";

fn opens_row_menu(key: &str, modifiers: Modifiers) -> bool {
    match key {
        "f10" => modifiers.shift && !modifiers.alt,
        "menu" => !modifiers.alt,
        _ => false,
    }
}

fn row_menu_anchor(row: Bounds<Pixels>) -> Point<Pixels> {
    point(row.left(), row.bottom())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SidebarNavRow {
    Tree(SidebarRow),
    Agent(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CursorMove {
    Previous,
    Next,
    First,
    Last,
}

fn moved_cursor_index(current: Option<usize>, len: usize, step: CursorMove) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match (step, current) {
        (CursorMove::First, _) | (CursorMove::Next, None) => 0,
        (CursorMove::Last, _) | (CursorMove::Previous, None) => len - 1,
        (CursorMove::Previous, Some(index)) => index.saturating_sub(1),
        (CursorMove::Next, Some(index)) => (index + 1).min(len - 1),
    })
}

fn stepped_cursor_index(
    rows: &[SidebarNavRow],
    current: Option<usize>,
    step: CursorMove,
    compact: bool,
) -> Option<usize> {
    let stops: Vec<usize> = (0..rows.len())
        .filter(|&index| {
            !compact || !matches!(rows[index], SidebarNavRow::Tree(SidebarRow::Folder(_)))
        })
        .collect();
    let at = current.and_then(|current| stops.iter().position(|&stop| stop >= current));
    moved_cursor_index(at, stops.len(), step).map(|stop| stops[stop])
}

fn sidebar_nav_order(tree: Vec<SidebarRow>, agents: &[u64]) -> Vec<SidebarNavRow> {
    tree.into_iter()
        .map(SidebarNavRow::Tree)
        .chain(agents.iter().copied().map(SidebarNavRow::Agent))
        .collect()
}

impl PaneFlowApp {
    pub(crate) fn handle_toggle_workspaces_sidebar(
        &mut self,
        _: &ToggleWorkspacesSidebar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sidebar_held_focus = self.sidebar_focus.is_focused(window)
            || self
                .sidebar_filter_input
                .read(cx)
                .focus_handle
                .is_focused(window);
        self.toggle_workspaces_sidebar(cx);
        if sidebar_held_focus && !self.primary_sidebar_visible() {
            self.return_focus_to_active_pane(window, cx);
        }
    }

    pub(crate) fn toggle_workspaces_sidebar(&mut self, cx: &mut Context<Self>) {
        self.toggle_primary_sidebar(cx);
        if self.primary_sidebar_visible() {
            self.title_bar_menu_open = None;
            self.title_bar_customize_menu = None;
        } else {
            self.dismiss_transient_surfaces();
        }
    }

    pub(crate) fn handle_focus_workspaces_sidebar(
        &mut self,
        _: &FocusWorkspacesSidebar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.primary_sidebar_visible() {
            self.toggle_primary_sidebar(cx);
        }
        if self.sidebar_cursor_row(cx).is_none() {
            let compact = sidebar_is_compact(self.sidebar_width());
            self.sidebar_cursor = self.active_workspace().map(|ws| SidebarCursor::Tree {
                workspace_id: ws.id,
                tab_id: compact.then(|| ws.active_tab().id),
            });
        }
        self.sidebar_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn sidebar_cursor_matches(&self, row: SidebarRow) -> bool {
        self.sidebar_cursor
            .is_some_and(|cursor| self.sidebar_cursor_for(row) == Some(cursor))
    }

    pub(super) fn sidebar_agent_cursor(&self) -> Option<u64> {
        match self.sidebar_cursor? {
            SidebarCursor::Agent { surface_id } => Some(surface_id),
            SidebarCursor::Tree { .. } => None,
        }
    }

    pub(super) fn place_sidebar_cursor(
        &mut self,
        row: SidebarRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_cursor = self.sidebar_cursor_for(row);
        self.sidebar_selection.reveal_cursor_ring();
        self.sidebar_focus.focus(window, cx);
    }

    pub(super) fn sidebar_cursor_probe(&self) -> Option<AnyElement> {
        let cursor = self.sidebar_cursor?;
        let bounds = self.sidebar_cursor_bounds.clone();
        Some(
            canvas(
                move |painted, _, _| bounds.set(Some((cursor, painted))),
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0()
            .into_any_element(),
        )
    }

    fn sidebar_cursor_menu_anchor(&self) -> Point<Pixels> {
        match self.sidebar_cursor_bounds.get() {
            Some((cursor, row)) if Some(cursor) == self.sidebar_cursor => row_menu_anchor(row),
            _ => self.sidebar_scroll.bounds().origin,
        }
    }

    fn sidebar_cursor_for(&self, row: SidebarRow) -> Option<SidebarCursor> {
        match row {
            SidebarRow::Folder(ws_idx) => {
                self.workspaces.get(ws_idx).map(|ws| SidebarCursor::Tree {
                    workspace_id: ws.id,
                    tab_id: None,
                })
            }
            SidebarRow::Tab(ws_idx, tab_idx) => {
                let ws = self.workspaces.get(ws_idx)?;
                ws.tabs().get(tab_idx).map(|tab| SidebarCursor::Tree {
                    workspace_id: ws.id,
                    tab_id: Some(tab.id),
                })
            }
        }
    }

    fn sidebar_nav_cursor_for(&self, row: SidebarNavRow) -> Option<SidebarCursor> {
        match row {
            SidebarNavRow::Tree(row) => self.sidebar_cursor_for(row),
            SidebarNavRow::Agent(surface_id) => Some(SidebarCursor::Agent { surface_id }),
        }
    }

    fn sidebar_nav_rows(&self, cx: &Context<Self>) -> Vec<SidebarNavRow> {
        let query = self.sidebar_filter_query(cx);
        sidebar_nav_order(self.sidebar_rows(&query, cx), &self.agents_nav_surfaces(cx))
    }

    fn sidebar_cursor_position(&self, rows: &[SidebarNavRow]) -> Option<usize> {
        let cursor = self.sidebar_cursor?;
        rows.iter()
            .position(|&row| self.sidebar_nav_cursor_for(row) == Some(cursor))
    }

    fn scroll_sidebar_to(&self, rows: &[SidebarNavRow], index: usize, cx: &Context<Self>) {
        match rows.get(index) {
            Some(SidebarNavRow::Agent(surface_id)) => self.scroll_agents_to(*surface_id, cx),
            Some(SidebarNavRow::Tree(_)) => {
                self.sidebar_scroll
                    .scroll_to_item(self.sidebar_child_of_row(index));
            }
            None => {}
        }
    }

    fn move_sidebar_cursor(&mut self, step: CursorMove, cx: &mut Context<Self>) {
        let rows = self.sidebar_nav_rows(cx);
        let current = self.sidebar_cursor_position(&rows);
        let compact = sidebar_is_compact(self.sidebar_width());
        if let Some(index) = stepped_cursor_index(&rows, current, step, compact) {
            self.sidebar_cursor = self.sidebar_nav_cursor_for(rows[index]);
            self.scroll_sidebar_to(&rows, index, cx);
        }
        cx.notify();
    }

    fn extend_sidebar_selection(&mut self, step: CursorMove, cx: &mut Context<Self>) {
        let rows = self.sidebar_nav_rows(cx);
        let current = self.sidebar_cursor_position(&rows);
        let from = current.and_then(|index| match rows[index] {
            SidebarNavRow::Tree(row) => Some(row),
            SidebarNavRow::Agent(_) => None,
        });
        let compact = sidebar_is_compact(self.sidebar_width());
        let Some(index) = stepped_cursor_index(&rows, current, step, compact) else {
            return;
        };
        let SidebarNavRow::Tree(target) = rows[index] else {
            return;
        };
        self.sidebar_cursor = self.sidebar_nav_cursor_for(rows[index]);
        self.scroll_sidebar_to(&rows, index, cx);
        self.select_sidebar_range(from, target, cx);
    }

    fn sidebar_cursor_row(&self, cx: &Context<Self>) -> Option<SidebarNavRow> {
        let rows = self.sidebar_nav_rows(cx);
        let index = self.sidebar_cursor_position(&rows)?;
        rows.get(index).copied()
    }

    pub(super) fn return_focus_to_active_pane(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ws) = self.active_workspace() {
            ws.focus_first(window, cx);
        }
        cx.notify();
    }

    fn sidebar_menu_open(&self) -> bool {
        self.workspace_menu_open.is_some()
            || self.tab_menu_open.is_some()
            || self.sidebar_customize_menu_open
            || self.sidebar_space_menu_open
            || self.sidebar_selection.menu().is_some()
            || self.detached_menu.is_some()
            || self.remote_rows.menu.is_some()
    }

    fn move_cursor_row(&mut self, row: SidebarRow, down: bool, cx: &mut Context<Self>) {
        match row {
            SidebarRow::Tab(ws_idx, tab_idx) => {
                let Some(ws) = self.workspaces.get(ws_idx) else {
                    return;
                };
                let target = if down {
                    tab_idx + 1
                } else {
                    tab_idx.saturating_sub(1)
                };
                if target >= ws.tab_count() || target == tab_idx {
                    return;
                }
                let tab = &ws.tabs()[tab_idx];
                let drag = TabDrag {
                    workspace_id: ws.id,
                    tab_id: tab.id,
                };
                self.reorder_workspace_tab(&drag, ws_idx, target, cx);
            }
            SidebarRow::Folder(ws_idx) => {
                let order =
                    Self::compute_display_order(&self.workspaces, self.active_space.as_ref());
                let Some(position) = order.iter().position(|&index| index == ws_idx) else {
                    return;
                };
                let neighbor = if down {
                    order.get(position + 1)
                } else {
                    position
                        .checked_sub(1)
                        .and_then(|previous| order.get(previous))
                };
                if let Some(&neighbor) = neighbor {
                    let id = self.workspaces[ws_idx].id;
                    self.reorder_workspace(id, neighbor, cx);
                }
            }
        }
        let rows = self.sidebar_nav_rows(cx);
        if let Some(index) = self.sidebar_cursor_position(&rows) {
            self.scroll_sidebar_to(&rows, index, cx);
        }
        cx.notify();
    }

    pub(super) fn handle_sidebar_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sidebar_focus.is_focused(window) || self.is_renaming() {
            return;
        }
        let modifiers = event.keystroke.modifiers;
        if modifiers.control || modifiers.platform || modifiers.function {
            return;
        }
        self.sidebar_selection.reveal_cursor_ring();
        let key = event.keystroke.key.as_str();
        if key == "escape" && !self.sidebar_menu_open() && self.clear_sidebar_selection(cx) {
            cx.stop_propagation();
            return;
        }
        if key == "escape" {
            if self.sidebar_menu_open() {
                self.dismiss_transient_surfaces();
            }
            self.return_focus_to_active_pane(window, cx);
            cx.stop_propagation();
            return;
        }
        if modifiers.alt {
            let down = match key {
                "up" => false,
                "down" => true,
                _ => return,
            };
            if let Some(SidebarNavRow::Tree(row)) = self.sidebar_cursor_row(cx) {
                self.move_cursor_row(row, down, cx);
            }
            cx.stop_propagation();
            return;
        }
        if key == "tab" && !modifiers.shift && self.focus_agents_resize_handle(window, cx) {
            cx.stop_propagation();
            return;
        }
        if modifiers.shift && matches!(key, "up" | "down") {
            let step = if key == "up" {
                CursorMove::Previous
            } else {
                CursorMove::Next
            };
            self.dismiss_transient_surfaces();
            self.extend_sidebar_selection(step, cx);
            cx.stop_propagation();
            return;
        }
        if opens_row_menu(key, modifiers)
            && let Some(SidebarNavRow::Tree(row)) = self.sidebar_cursor_row(cx)
        {
            let anchor = self.sidebar_cursor_menu_anchor();
            self.open_sidebar_row_menu(row, anchor, window, cx);
            cx.stop_propagation();
            return;
        }
        if matches!(key, "delete" | "backspace") && !self.sidebar_selection.is_empty() {
            self.request_close_sidebar_selection(window, cx);
            cx.stop_propagation();
            return;
        }
        let step = match key {
            "up" => Some(CursorMove::Previous),
            "down" => Some(CursorMove::Next),
            "home" => Some(CursorMove::First),
            "end" => Some(CursorMove::Last),
            _ => None,
        };
        if let Some(step) = step {
            self.dismiss_transient_surfaces();
            self.move_sidebar_cursor(step, cx);
            cx.stop_propagation();
            return;
        }
        let row = match self.sidebar_cursor_row(cx) {
            Some(SidebarNavRow::Tree(row)) => row,
            Some(SidebarNavRow::Agent(surface_id)) => {
                if key != "enter" {
                    return;
                }
                self.focus_agent_surface(surface_id, window, cx);
                cx.stop_propagation();
                return;
            }
            None => return,
        };
        let folds = !sidebar_is_compact(self.sidebar_width());
        match (key, row) {
            ("space" | "left" | "right", _) if !folds => {}
            ("enter", SidebarRow::Folder(ws_idx)) => {
                self.select_workspace(ws_idx, window, cx);
            }
            ("enter", SidebarRow::Tab(ws_idx, tab_idx)) => {
                self.select_workspace_tab(ws_idx, tab_idx, window, cx);
            }
            ("space", SidebarRow::Folder(ws_idx)) => {
                self.toggle_workspace_expanded(ws_idx, cx);
            }
            ("right", SidebarRow::Folder(ws_idx)) => {
                if self.workspaces[ws_idx].sidebar_open() {
                    self.move_sidebar_cursor(CursorMove::Next, cx);
                } else {
                    self.toggle_workspace_expanded(ws_idx, cx);
                }
            }
            ("left", SidebarRow::Folder(ws_idx)) => {
                if self.workspaces[ws_idx].sidebar_open() {
                    self.toggle_workspace_expanded(ws_idx, cx);
                }
            }
            ("left", SidebarRow::Tab(ws_idx, _)) => {
                self.sidebar_cursor = self.sidebar_cursor_for(SidebarRow::Folder(ws_idx));
                cx.notify();
            }
            ("f2", SidebarRow::Tab(ws_idx, tab_idx)) => {
                self.begin_tab_rename(ws_idx, tab_idx, cx);
            }
            ("delete", SidebarRow::Tab(ws_idx, tab_idx)) => {
                self.move_sidebar_cursor(CursorMove::Previous, cx);
                self.close_workspace_tab(ws_idx, tab_idx, window, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Bounds, Modifiers, point, px, size};

    use super::{
        CursorMove, SidebarNavRow, SidebarRow, moved_cursor_index, opens_row_menu, row_menu_anchor,
        sidebar_nav_order, stepped_cursor_index,
    };

    #[test]
    fn shift_f10_and_the_menu_key_open_the_row_menu_and_bare_f10_does_not() {
        assert!(opens_row_menu("f10", Modifiers::shift()));
        assert!(opens_row_menu("menu", Modifiers::none()));
        assert!(opens_row_menu("menu", Modifiers::shift()));
        assert!(!opens_row_menu("f10", Modifiers::none()));
        assert!(!opens_row_menu("f10", Modifiers::alt()));
        assert!(!opens_row_menu("f2", Modifiers::shift()));
    }

    #[test]
    fn the_keyboard_row_menu_opens_below_the_row_at_its_left_edge() {
        let row = Bounds::new(point(px(12.), px(80.)), size(px(200.), px(28.)));
        assert_eq!(row_menu_anchor(row), point(px(12.), px(108.)));
    }

    #[test]
    fn a_compact_sidebar_moves_the_cursor_from_tab_to_tab_over_the_dividers() {
        let rows = sidebar_nav_order(
            vec![
                SidebarRow::Folder(0),
                SidebarRow::Tab(0, 0),
                SidebarRow::Folder(1),
                SidebarRow::Tab(1, 0),
            ],
            &[],
        );
        let step = |from, step, compact| stepped_cursor_index(&rows, from, step, compact);
        assert_eq!(step(Some(1), CursorMove::Next, true), Some(3));
        assert_eq!(step(Some(3), CursorMove::Previous, true), Some(1));
        assert_eq!(step(None, CursorMove::Next, true), Some(1));
        assert_eq!(step(Some(1), CursorMove::First, true), Some(1));
        assert_eq!(step(Some(1), CursorMove::Next, false), Some(2));
    }

    #[test]
    fn cursor_moves_clamp_at_both_ends() {
        assert_eq!(
            moved_cursor_index(Some(0), 3, CursorMove::Previous),
            Some(0)
        );
        assert_eq!(moved_cursor_index(Some(2), 3, CursorMove::Next), Some(2));
        assert_eq!(moved_cursor_index(Some(1), 3, CursorMove::Next), Some(2));
    }

    #[test]
    fn cursor_without_position_enters_from_the_matching_end() {
        assert_eq!(moved_cursor_index(None, 4, CursorMove::Next), Some(0));
        assert_eq!(moved_cursor_index(None, 4, CursorMove::Previous), Some(3));
        assert_eq!(moved_cursor_index(Some(1), 4, CursorMove::Last), Some(3));
        assert_eq!(moved_cursor_index(Some(3), 4, CursorMove::First), Some(0));
    }

    #[test]
    fn the_cursor_enters_the_agents_section_past_the_last_tree_row() {
        let rows = sidebar_nav_order(
            vec![SidebarRow::Folder(0), SidebarRow::Tab(0, 0)],
            &[41, 42],
        );
        assert_eq!(
            rows,
            [
                SidebarNavRow::Tree(SidebarRow::Folder(0)),
                SidebarNavRow::Tree(SidebarRow::Tab(0, 0)),
                SidebarNavRow::Agent(41),
                SidebarNavRow::Agent(42),
            ]
        );
        let past_tree = moved_cursor_index(Some(1), rows.len(), CursorMove::Next);
        assert_eq!(
            past_tree.map(|index| rows[index]),
            Some(SidebarNavRow::Agent(41))
        );
        let back = moved_cursor_index(Some(2), rows.len(), CursorMove::Previous);
        assert_eq!(
            back.map(|index| rows[index]),
            Some(SidebarNavRow::Tree(SidebarRow::Tab(0, 0)))
        );
        let last = moved_cursor_index(Some(0), rows.len(), CursorMove::Last);
        assert_eq!(
            last.map(|index| rows[index]),
            Some(SidebarNavRow::Agent(42))
        );
    }

    #[test]
    fn a_hidden_or_collapsed_section_is_skipped_by_the_cursor() {
        let rows = sidebar_nav_order(vec![SidebarRow::Folder(0), SidebarRow::Tab(0, 0)], &[]);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            moved_cursor_index(Some(1), rows.len(), CursorMove::Next),
            Some(1)
        );
        assert_eq!(
            moved_cursor_index(Some(0), rows.len(), CursorMove::Last).map(|index| rows[index]),
            Some(SidebarNavRow::Tree(SidebarRow::Tab(0, 0)))
        );
    }

    #[test]
    fn cursor_has_no_position_in_an_empty_list() {
        assert_eq!(moved_cursor_index(Some(0), 0, CursorMove::Next), None);
    }
}
