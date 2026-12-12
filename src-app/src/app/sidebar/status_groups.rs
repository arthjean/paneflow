use gpui::{App, deferred};
use paneflow_config::schema::SidebarGroupBy;

use super::agents_section::{AgentGroupStatus, StatusGroupKind, render_status_group_header};
use super::*;
use crate::ui_primitives::AccessibleControlExt as _;
use crate::ui_primitives::action_menu::{ActionMenu, MenuItem};

const NEW_TAB_DIGIT_MNEMONICS: &[char] = &['1', '2', '3', '4', '5', '6', '7', '8', '9'];
const NEW_TAB_MENU_TOP: f32 = 32.;
const NEW_TAB_ICON: &str = "icons/plus.svg";
const NEW_TAB_WORKSPACE_ICON: &str = "icons/folder.svg";
const STATUS_ROWS_EMPTY_HEIGHT: f32 = 32.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TabStatusGroup {
    pub(super) status: AgentGroupStatus,
    pub(super) tabs: Vec<(usize, usize)>,
}

pub(super) fn tab_group_status(summary: Option<SidebarAgentSummary>) -> AgentGroupStatus {
    match summary.map(|summary| summary.state) {
        Some(SidebarAgentState::NeedsInput) => AgentGroupStatus::NeedYou,
        Some(SidebarAgentState::Errored) => AgentGroupStatus::Error,
        Some(SidebarAgentState::Finished) => AgentGroupStatus::Done,
        Some(SidebarAgentState::Thinking) => AgentGroupStatus::Working,
        None => AgentGroupStatus::Idle,
    }
}

pub(super) fn group_tabs_by_status(
    tabs: impl IntoIterator<Item = (AgentGroupStatus, usize, usize)>,
) -> Vec<TabStatusGroup> {
    let tabs: Vec<_> = tabs.into_iter().collect();
    AgentGroupStatus::ORDER
        .into_iter()
        .filter_map(|status| {
            let members: Vec<(usize, usize)> = tabs
                .iter()
                .filter(|(held, _, _)| *held == status)
                .map(|&(_, workspace, tab)| (workspace, tab))
                .collect();
            (!members.is_empty()).then_some(TabStatusGroup {
                status,
                tabs: members,
            })
        })
        .collect()
}

pub(super) fn status_row_list_child(groups: &[TabStatusGroup], row: SidebarRow) -> Option<usize> {
    let SidebarRow::Tab(workspace, tab) = row else {
        return None;
    };
    let mut child = 0;
    for group in groups {
        child += 1;
        for &member in &group.tabs {
            if member == (workspace, tab) {
                return Some(child);
            }
            child += 1;
        }
    }
    None
}

fn tab_surfaces(tab: &Tab, cx: &App) -> std::collections::HashSet<u64> {
    tab.collect_panes()
        .iter()
        .flat_map(|pane| {
            pane.read(cx)
                .terminals()
                .map(|terminal| terminal.read(cx).surface_id())
                .collect::<Vec<_>>()
        })
        .collect()
}

pub(super) fn tab_row_workspace_suffix(workspace: &str) -> String {
    format!(" \u{b7} {workspace}")
}

impl PaneFlowApp {
    pub(crate) fn grouped_by_status(&self) -> bool {
        self.cached_config.resolved_sidebar_group_by() == SidebarGroupBy::Status
    }

    pub(super) fn agents_section_shown(&self) -> bool {
        self.cached_config.sidebar_show.agents_enabled() && !self.grouped_by_status()
    }

    pub(super) fn tab_status_groups(&self, query: &str, cx: &App) -> Vec<TabStatusGroup> {
        let order = self.sidebar_display_order();
        group_tabs_by_status(order.into_iter().flat_map(|ws_idx| {
            let ws = &self.workspaces[ws_idx];
            let tabs = if ws.is_empty_shell() {
                Vec::new()
            } else {
                sidebar_matching_tabs(ws, query, |tab| self.tab_text(tab, cx).shown)
                    .unwrap_or_default()
            };
            tabs.into_iter().map(move |tab_idx| {
                let surfaces = tab_surfaces(&ws.tabs()[tab_idx], cx);
                let summary = tab_row_agent_summary(
                    TreeStatus::Shown,
                    ws,
                    &surfaces,
                    &crate::pane_state::unseen_done_surfaces(ws, cx),
                );
                (tab_group_status(summary), ws_idx, tab_idx)
            })
        }))
    }

    pub(super) fn status_row_child(&self, row: SidebarRow, cx: &App) -> Option<usize> {
        let query = self
            .sidebar_filter_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        status_row_list_child(&self.tab_status_groups(&query, cx), row)
    }

    pub(super) fn render_status_rows(
        &self,
        mut list: gpui::Stateful<gpui::Div>,
        edge_fade: &crate::ui_primitives::scroll_edge_fade::EdgeFadeLine,
        query: &str,
        ui: crate::theme::ColorPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let groups = self.tab_status_groups(query, cx);
        let keyboard_focused = self.sidebar_focus.is_focused(window);
        let workspaces_shown = self
            .workspaces
            .iter()
            .any(|ws| crate::app::spaces::in_space(ws, self.active_space.as_ref()));
        if groups.is_empty() && !query.is_empty() {
            return list.child(sidebar_no_match_message(query, ui));
        }
        if groups.is_empty() && workspaces_shown {
            return list.child(
                div()
                    .flex_none()
                    .h(px(STATUS_ROWS_EMPTY_HEIGHT))
                    .flex()
                    .items_center()
                    .px(px(SIDEBAR_ROW_MARGIN_X + SIDEBAR_ROW_PADDING_X))
                    .text_size(crate::ui_primitives::BODY_EMPHASIS)
                    .text_color(ui.text_muted_color)
                    .child("No tabs open"),
            );
        }
        let seam = |index: usize, tabs: &[(usize, usize)]| {
            let (above_ws, above_tab) = *tabs.get(index.checked_sub(1)?)?;
            let (ws_idx, tab_idx) = tabs[index];
            self.sidebar_selection_seam(
                SidebarRow::Tab(above_ws, above_tab),
                SidebarRow::Tab(ws_idx, tab_idx),
                Some(0.),
            )
        };
        let seams: Vec<_> = groups
            .iter()
            .flat_map(|group| (0..group.tabs.len()).map(|index| seam(index, &group.tabs)))
            .collect();
        self.join_sidebar_selection(&seams);
        for (group_index, group) in groups.iter().enumerate() {
            list = list.child(crate::ui_primitives::scroll_edge_fade::edge_faded(
                render_status_group_header(
                    group.status,
                    group.tabs.len(),
                    StatusGroupKind::Tabs,
                    group_index == 0,
                    ui,
                ),
                edge_fade,
            ));
            for (index, &(ws_idx, tab_idx)) in group.tabs.iter().enumerate() {
                let cursor = keyboard_focused
                    && self.sidebar_cursor_matches(SidebarRow::Tab(ws_idx, tab_idx));
                let spacing = if index > 0 { SIDEBAR_ROW_SPACING } else { 0. };
                let gap = div()
                    .relative()
                    .flex_none()
                    .h(px(spacing))
                    .children(self.render_sidebar_seam(seam(index, &group.tabs), ui));
                let row = div()
                    .flex_none()
                    .w_full()
                    .child(gap)
                    .child(self.render_tab_row(ws_idx, tab_idx, cursor, ui, cx));
                list = list.child(
                    if self.sidebar_row_leaving(SidebarRow::Tab(ws_idx, tab_idx)) {
                        let tab_id = self.workspaces[ws_idx].tabs()[tab_idx].id;
                        sidebar_leaving_row(tab_id, row, spacing)
                    } else {
                        crate::ui_primitives::scroll_edge_fade::edge_faded(row, edge_fade)
                            .into_any_element()
                    },
                );
            }
        }
        list
    }

    fn open_new_tab_in(&mut self, ws_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_new_tab_menu_open = false;
        if let Some(ws_idx) = self.workspaces.iter().position(|ws| ws.id == ws_id) {
            self.open_shell_tab(ws_idx, window, cx);
        }
        cx.notify();
    }

    fn press_sidebar_new_tab(
        &mut self,
        was_open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let targets = self.sidebar_display_order();
        match targets.as_slice() {
            [] => self.create_workspace_with_picker(window, cx),
            [only] => {
                let ws_id = self.workspaces[*only].id;
                self.open_new_tab_in(ws_id, window, cx);
            }
            _ => self.sidebar_new_tab_menu_open = !was_open,
        }
        cx.notify();
    }

    pub(super) fn render_sidebar_new_tab_button(
        &self,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.sidebar_new_tab_menu_open;
        sidebar_header_button("sidebar-new-tab", "sidebar-new-tab-group", open)
            .role(Role::Button)
            .aria_label("New tab")
            .aria_expanded(open)
            .delayed_tooltip(crate::ui_primitives::text_tooltip("New tab"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_activate(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.press_sidebar_new_tab(open, window, cx);
            }))
            .child(
                gpui::svg()
                    .path(NEW_TAB_ICON)
                    .size(px(SIDEBAR_HEADER_ICON_WIDTH))
                    .flex_none()
                    .text_color(if open {
                        ui.text_color
                    } else {
                        ui.text_muted_color
                    })
                    .group_hover("sidebar-new-tab-group", move |style| {
                        style.text_color(ui.text_color)
                    }),
            )
            .when(open, |trigger| {
                trigger.child(self.render_sidebar_new_tab_menu(ui, cx))
            })
            .into_any_element()
    }

    fn render_sidebar_new_tab_menu(
        &self,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let digits = NEW_TAB_DIGIT_MNEMONICS
            .iter()
            .copied()
            .map(Some)
            .chain(std::iter::repeat(None));
        let rows = self
            .sidebar_display_order()
            .into_iter()
            .zip(digits)
            .map(|(ws_idx, digit)| {
                let ws = &self.workspaces[ws_idx];
                let item = MenuItem::new(ws.title.clone(), ws.id)
                    .id(format!("sidebar-new-tab-in-{}", ws.id))
                    .icon(NEW_TAB_WORKSPACE_ICON)
                    .describe(format!("New tab in {}", ws.title));
                match digit {
                    Some(digit) => item.mnemonic(digit),
                    None => item,
                }
            });
        let menu = ActionMenu::new().heading("New Tab In").items(rows);
        let handlers = self.menu_handlers(
            cx,
            |this, ws_id: &u64, window, cx| this.open_new_tab_in(*ws_id, window, cx),
            |this| this.sidebar_new_tab_menu_open = false,
        );

        deferred(crate::ui_primitives::menu_reveal(
            "sidebar-new-tab-menu-reveal",
            div()
                .absolute()
                .top(px(NEW_TAB_MENU_TOP))
                .right(px(0.))
                .occlude()
                .child(menu.element("sidebar-new-tab-menu", handlers, ui)),
        ))
        .with_priority(3)
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(state: SidebarAgentState) -> Option<SidebarAgentSummary> {
        Some(SidebarAgentSummary {
            state,
            count: 1,
            tint: None,
        })
    }

    #[test]
    fn a_tab_takes_the_group_of_its_most_urgent_agent_and_idle_without_one() {
        assert_eq!(
            [
                tab_group_status(summary(SidebarAgentState::NeedsInput)),
                tab_group_status(summary(SidebarAgentState::Errored)),
                tab_group_status(summary(SidebarAgentState::Finished)),
                tab_group_status(summary(SidebarAgentState::Thinking)),
                tab_group_status(None),
            ],
            [
                AgentGroupStatus::NeedYou,
                AgentGroupStatus::Error,
                AgentGroupStatus::Done,
                AgentGroupStatus::Working,
                AgentGroupStatus::Idle,
            ]
        );
    }

    #[test]
    fn tabs_gather_by_status_in_the_agents_order_and_keep_their_workspace_order() {
        let groups = group_tabs_by_status([
            (AgentGroupStatus::Idle, 0, 0),
            (AgentGroupStatus::Working, 0, 1),
            (AgentGroupStatus::Idle, 1, 0),
            (AgentGroupStatus::NeedYou, 2, 3),
            (AgentGroupStatus::Working, 2, 0),
        ]);
        assert_eq!(
            groups,
            [
                TabStatusGroup {
                    status: AgentGroupStatus::NeedYou,
                    tabs: vec![(2, 3)],
                },
                TabStatusGroup {
                    status: AgentGroupStatus::Working,
                    tabs: vec![(0, 1), (2, 0)],
                },
                TabStatusGroup {
                    status: AgentGroupStatus::Idle,
                    tabs: vec![(0, 0), (1, 0)],
                },
            ]
        );
        assert!(group_tabs_by_status([]).is_empty());
    }

    #[test]
    fn a_row_is_located_among_the_list_children_by_counting_the_status_headers() {
        let groups = group_tabs_by_status([
            (AgentGroupStatus::NeedYou, 2, 3),
            (AgentGroupStatus::Idle, 0, 0),
            (AgentGroupStatus::Idle, 1, 0),
        ]);
        assert_eq!(
            status_row_list_child(&groups, SidebarRow::Tab(2, 3)),
            Some(1)
        );
        assert_eq!(
            status_row_list_child(&groups, SidebarRow::Tab(0, 0)),
            Some(3)
        );
        assert_eq!(
            status_row_list_child(&groups, SidebarRow::Tab(1, 0)),
            Some(4)
        );
        assert_eq!(status_row_list_child(&groups, SidebarRow::Tab(9, 9)), None);
        assert_eq!(status_row_list_child(&groups, SidebarRow::Folder(0)), None);
    }

    #[test]
    fn a_tab_row_names_its_workspace_after_a_middle_dot_as_an_agent_row_does() {
        assert_eq!(tab_row_workspace_suffix("paneflow"), " \u{b7} paneflow");
    }

    #[test]
    fn the_new_tab_button_and_its_menu_point_at_embedded_icons() {
        for icon in [NEW_TAB_ICON, NEW_TAB_WORKSPACE_ICON] {
            assert!(
                crate::assets::Assets::get(icon).is_some(),
                "missing icon {icon}"
            );
        }
    }
}
