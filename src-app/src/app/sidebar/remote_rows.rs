use gpui::{Pixels, Point, Stateful};
use paneflow_layout::{Slot, TabId, Workspace as RemoteLayout};

use super::context_menu::{CLOSE_OTHER_WORKSPACES, COPY_WORKSPACE_LINK};
use super::detached::REMOTE_NOT_CONNECTED;
use super::drag_row::DragSpot;
use super::drop::GroupKey;
use super::*;
use crate::app::layout_bridge::sync::{RemoteChange, RemoteHost, RemoteTabKey, RemoteWorkspace};
use crate::app::menu_icons as icon;
use crate::pane_state::{PaneState, SeenRecords};
use crate::tab_text::TabText;
use crate::ui_primitives::action_menu::{ActionMenu, MenuItem};
use crate::ui_primitives::interface_style;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemoteRow {
    at: RemoteWorkspace,
    tab: Option<TabId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemoteRowMenu {
    row: RemoteRow,
    position: Point<Pixels>,
}

#[derive(Default)]
pub(crate) struct RemoteRows {
    pub(crate) menu: Option<RemoteRowMenu>,
    pub(crate) renaming: Option<RemoteRow>,
}

impl RemoteRow {
    fn tab(at: &RemoteWorkspace, tab: TabId) -> Self {
        Self {
            at: at.clone(),
            tab: Some(tab),
        }
    }
}

impl RemoteRows {
    pub(super) fn renames_tab(&self, at: &RemoteWorkspace, tab: TabId) -> bool {
        self.renaming
            .as_ref()
            .is_some_and(|row| row.at == *at && row.tab == Some(tab))
    }

    fn renames_session(&self, at: &RemoteWorkspace) -> bool {
        self.renaming
            .as_ref()
            .is_some_and(|row| row.at == *at && row.tab.is_none())
    }
}

#[derive(Clone, Debug, PartialEq)]
enum RemoteRowAction {
    Change(RemoteChange),
    Rename,
    MarkUnread,
    MarkRead,
    CloseSession,
    CloseOtherSessions,
    CopyLink,
}

fn named_pane(tab: &paneflow_layout::Tab) -> Option<Slot<'_>> {
    tab.focused
        .and_then(|slot| tab.slot(slot))
        .or_else(|| tab.slots().next())
}

fn slots_by_last_use(tab: &paneflow_layout::Tab) -> Vec<Slot<'_>> {
    let mut ordered: Vec<Slot<'_>> = Vec::new();
    let recent = tab.focus_order.iter().rev().copied();
    let remembered = tab.focused.into_iter().chain(recent);
    for slot in remembered
        .filter_map(|slot| tab.slot(slot))
        .chain(tab.slots())
    {
        if ordered.iter().all(|known| known.id != slot.id) {
            ordered.push(slot);
        }
    }
    ordered
}

pub(super) fn remote_tab_text(
    item: &RemoteHost,
    tab: &paneflow_layout::Tab,
    prefer_generated_titles: bool,
) -> TabText {
    let label = match &tab.name {
        Some(name) => crate::pane_text::PaneText::plain(name),
        None => named_pane(tab)
            .and_then(|slot| slot.active_surface())
            .map_or_else(
                || crate::pane_text::PaneText::plain(crate::tab_text::EMPTY_TAB_TEXT),
                |surface| {
                    crate::pane_text::of_surface(
                        surface,
                        item.program_of(surface),
                        prefer_generated_titles,
                    )
                },
            ),
    };
    TabText::from_label(label)
}

fn lane_state_of(state: PaneState) -> Option<SidebarAgentState> {
    match state {
        PaneState::Blocked => Some(SidebarAgentState::NeedsInput),
        PaneState::Error => Some(SidebarAgentState::Errored),
        PaneState::Done => Some(SidebarAgentState::Finished),
        PaneState::Working => Some(SidebarAgentState::Thinking),
        PaneState::Idle => None,
    }
}

fn move_items(
    at: usize,
    count: usize,
    what: &str,
    change: impl Fn(usize) -> RemoteChange,
) -> [MenuItem<RemoteRowAction>; 2] {
    let item = |label: String, to: Option<usize>| match to {
        Some(to) => MenuItem::new(label, RemoteRowAction::Change(change(to))),
        None => MenuItem::disabled(label),
    };
    let below = (at + 1 < count).then_some(at + 1);
    [
        item(format!("Move {what} Up"), at.checked_sub(1)).id("remote-menu-move-up"),
        item(format!("Move {what} Down"), below).id("remote-menu-move-down"),
    ]
}

impl PaneFlowApp {
    pub(super) fn remote_signals(
        &self,
        item: &RemoteHost,
        at: &RemoteWorkspace,
        tab: &paneflow_layout::Tab,
        cx: &gpui::App,
    ) -> tab_row::TabSignals {
        let notifications = &self.cached_config.notifications;
        let reports_activity = notifications.tab_activity_enabled();
        let records_seen = cx.try_global::<SeenRecords>();
        let slots = slots_by_last_use(tab);
        let mut state = PaneState::Idle;
        let mut working = Vec::new();
        for surface in slots.iter().flat_map(Slot::surfaces) {
            let Some(row) = item.program_of(surface).filter(|_| reports_activity) else {
                continue;
            };
            let pane = crate::pane_state::state_of(
                &row.pane_facts.program_records,
                false,
                |state| crate::app::status_alerts::status_shown(notifications, state),
                |record| {
                    records_seen.is_some_and(|seen| seen.is_seen(row.session.as_str(), record))
                },
            );
            state = state.max(pane);
            if pane == PaneState::Working {
                working.push(crate::pane_text::program_of_row(row));
            }
        }
        let key = RemoteTabKey::of(at, tab.id);
        let fan = slots
            .iter()
            .take(pane_fan::FAN_MAX_TILES)
            .map(|slot| pane_fan::FanPane {
                key: key.id(slot.id.get()),
                agent: slot
                    .active_surface()
                    .and_then(|surface| item.program_of(surface))
                    .and_then(crate::pane_text::program_of_row),
            })
            .collect();
        tab_row::TabSignals {
            state,
            working_agents: working,
            fan_panes: fan,
        }
    }

    fn shown_remote_tabs(
        &self,
        item: &RemoteHost,
        layout: &RemoteLayout,
        query: &str,
        cx: &gpui::App,
    ) -> Vec<usize> {
        let prefer_generated_titles = crate::pane_text::prefer_generated_titles(cx);
        let session_matches = remote_session_matches(layout, query);
        layout
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, tab)| {
                session_matches
                    || remote_tab_text(item, tab, prefer_generated_titles)
                        .shown
                        .to_lowercase()
                        .contains(query)
            })
            .map(|(index, _)| index)
            .collect()
    }

    fn remote_detached_rows(
        &self,
        at: &RemoteWorkspace,
        query: &str,
        cx: &gpui::App,
    ) -> Vec<detached::DetachedTerminal> {
        let session_matches = self
            .remote_hosts
            .layout_at(at)
            .is_none_or(|(_, layout)| remote_session_matches(layout, query));
        let mut rows = self.remote_detached_terminals(at, cx);
        rows.retain(|row| session_matches || row.name.to_lowercase().contains(query));
        rows
    }

    pub(super) fn a_remote_row_matches(&self, query: &str, cx: &gpui::App) -> bool {
        self.machines_have_headers()
            && self.remote_hosts.iter().any(|item| {
                item.rows().iter().any(|row| {
                    let at = RemoteWorkspace {
                        host: item.host.id.clone(),
                        workspace: row.workspace_id,
                    };
                    self.remote_session_is_listed(item, &at, &row.title, query, cx)
                })
            })
    }

    fn remote_session_is_listed(
        &self,
        item: &RemoteHost,
        at: &RemoteWorkspace,
        title: &str,
        query: &str,
        cx: &gpui::App,
    ) -> bool {
        query.is_empty()
            || title.to_lowercase().contains(query)
            || item
                .layout(at.workspace)
                .is_some_and(|layout| !self.shown_remote_tabs(item, layout, query, cx).is_empty())
            || !self.remote_detached_rows(at, query, cx).is_empty()
    }

    pub(super) fn render_remote_rows(
        &self,
        item: &RemoteHost,
        ui: crate::theme::ColorPalette,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let query = self.sidebar_filter_query(cx);
        let compact = sidebar_is_compact(self.sidebar_width());
        let mut elements = Vec::new();
        for row in item.rows() {
            let at = RemoteWorkspace {
                host: item.host.id.clone(),
                workspace: row.workspace_id,
            };
            if !self.remote_session_is_listed(item, &at, &row.title, &query, cx) {
                continue;
            }
            let layout = item.layout(at.workspace);
            let folded = !compact
                && query.is_empty()
                && crate::window_state::session_is_folded(&at.host, at.workspace);
            let id = at.id();
            let takes_drops = query.is_empty() && item.is_live();
            let tabs: Vec<_> = layout
                .filter(|layout| compact || !layout.is_empty_shell())
                .map(|layout| {
                    self.shown_remote_tabs(item, layout, &query, cx)
                        .into_iter()
                        .map(|index| (layout, index))
                        .collect()
                })
                .unwrap_or_default();
            let spot = DragSpot {
                key: GroupKey {
                    machine: at.machine_id(),
                    workspace: id,
                },
                tab: None,
                first: elements.is_empty(),
                last: folded || tabs.is_empty(),
                takes_drops,
            };
            let heading = if compact {
                compact_session_divider(item, &at, &row.title, ui, cx)
            } else {
                self.render_remote_heading(item, &at, &row.title, spot.first, ui, cx)
            };
            elements.push(self.draggable_row(heading, spot, cx).into_any_element());
            let mut body = Vec::new();
            let count = tabs.len();
            for (at_row, (layout, index)) in tabs.into_iter().enumerate() {
                let tab = RemoteTabKey::of(&at, layout.tabs[index].id).id(0);
                let content = with_tab_style(self.cached_config.sidebar_tab_style, || {
                    self.render_remote_tab(item, &at, layout, index, ui, cx)
                });
                body.push(self.space_above_a_tab(id, Some(tab)).into_any_element());
                body.push(if folded {
                    content
                } else {
                    let spot = DragSpot {
                        tab: Some(tab),
                        first: false,
                        last: at_row + 1 == count,
                        ..spot
                    };
                    self.draggable_row(content, spot, cx).into_any_element()
                });
            }
            let landing = self.space_above_a_tab(id, None).into_any_element();
            let (shift, moving) = self
                .sidebar_tab_drag
                .drops
                .workspace_offset(id, std::time::Instant::now());
            let detached = self
                .remote_detached_rows(&at, &query, cx)
                .into_iter()
                .map(|held| {
                    let row = self.render_detached_row(held, ui, cx).into_any_element();
                    let row = if moving {
                        gpui::deferred(row)
                            .with_priority(tab_drag::LIFTED_ROW_LAYER)
                            .into_any_element()
                    } else {
                        row
                    };
                    div()
                        .relative()
                        .flex_none()
                        .w_full()
                        .child(div().relative().top(px(shift)).child(row))
                        .child(drag_row::extends_its_group(
                            (takes_drops && !folded).then_some(id),
                            cx,
                        ))
                        .into_any_element()
                });
            if folded {
                body.extend(detached);
                elements.push(landing);
            } else {
                body.push(landing);
                body.extend(detached);
            }
            if compact {
                elements.extend(body);
            } else {
                elements.push(foldable_body(
                    format!("remote-tabs-{}-{}", at.host, at.workspace).into(),
                    folded,
                    item.session_height(at.workspace),
                    body,
                ));
            }
        }
        elements
    }

    fn render_remote_heading(
        &self,
        item: &RemoteHost,
        at: &RemoteWorkspace,
        title: &str,
        first: bool,
        ui: crate::theme::ColorPalette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let layout = item.layout(at.workspace);
        let name = format!("remote-{}-{}", at.host, at.workspace);
        let session: SharedString = title.to_owned().into();
        let has_tabs = layout.is_some_and(|layout| !layout.is_empty_shell());
        let folded = crate::window_state::session_is_folded(&at.host, at.workspace);
        let renaming = self.remote_rows.renames_session(at);
        let ports = item.ports_line(at.workspace);
        let spoken = match &ports {
            Some(ports) => format!("{}: {title}, listening: {ports}", item.host.label),
            None => format!("{}: {title}", item.host.label),
        };
        let group = SharedString::from(format!("{name}-group"));
        let press = at.clone();
        let shell = sidebar_heading_shell(first)
            .id(SharedString::from(name.clone()))
            .debug_selector({
                let name = name.clone();
                move || name
            })
            .role(Role::TreeItem)
            .aria_level(1)
            .aria_label(SharedString::from(spoken))
            .aria_expanded(!folded)
            .aria_selected(self.remote_hosts.selected(&at.host, at.workspace))
            .aria_description(SIDEBAR_ROW_MENU_HINT)
            .when(title.chars().count() > SIDEBAR_TITLE_TOOLTIP_MIN_CHARS, {
                let session = session.clone();
                move |shell| shell.delayed_tooltip(crate::ui_primitives::text_tooltip(session))
            })
            .group(group.clone())
            .when(item.is_live(), |shell| {
                drag_row::drags_a_workspace(shell, at.id(), cx)
            })
            .on_activate(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.dismiss_transient_surfaces();
                let was_renaming = this.is_renaming();
                this.commit_rename(cx);
                this.tab_strip.close_sidebar();
                this.remote_hosts.select(&press.host, press.workspace);
                if !was_renaming {
                    this.toggle_remote_session(&press, cx);
                }
                cx.notify();
            }));
        let shell = remote_rename_keys(
            remote_row_menu(
                shell,
                RemoteRow {
                    at: at.clone(),
                    tab: None,
                },
                cx,
            ),
            cx,
        );
        let title_el = if renaming {
            self.inline_rename_field(ui)
        } else {
            div()
                .flex_initial()
                .max_w_full()
                .min_w_0()
                .overflow_x_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(sidebar_row_title_color(ui, 0.))
                .text_size(px(SIDEBAR_HEADING_TEXT_SIZE))
                .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
                .font_weight(FontWeight::MEDIUM)
                .child(self.sidebar_filter_label(title.to_owned(), cx))
        };
        let ports = ports.filter(|_| !renaming).map(|ports| {
            div()
                .flex_initial()
                .min_w_0()
                .overflow_x_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(SIDEBAR_TAB_TEXT_SIZE))
                .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
                .text_color(ui.text_muted_color)
                .child(ports)
        });
        let title_main = div().child(if renaming {
            title_el
        } else {
            sidebar_title_with_trailing(title_el, ports, SIDEBAR_BRANCH_GAP)
        });
        let summary = layout
            .filter(|_| folded)
            .and_then(|layout| self.remote_summary(item, at, layout, cx));
        let lane = summary.map(|summary| {
            render_lane_slot(
                Some(Lane::Agent(summary)),
                &name,
                |summary| summary.tooltip_state().into(),
                loader::LoaderLook::of(&self.cached_config),
                ui,
            )
        });
        let (opens, folds) = (at.clone(), at.clone());
        let open_new_tab = cx.listener(move |this, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            this.commit_rename(cx);
            this.change_remote(&opens, RemoteChange::NewTab, cx);
        });
        let toggle = cx.listener(move |this, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            this.toggle_remote_session(&folds, cx);
        });
        let (chevron, chevron_label) = if folded {
            ("icons/chevron-right.svg", format!("Expand {title}"))
        } else {
            ("icons/chevron-down.svg", format!("Collapse {title}"))
        };
        let content_width = sidebar_heading_content_width(self.sidebar_width());
        let dragging = cx.has_active_drag();
        let row = sidebar_row_skin(shell, group, SelectionShape::default(), None, None)
            .animated_hover_element(move |row, reveal| {
                let hover = if dragging { 0. } else { reveal };
                let opacity = SIDEBAR_HEADING_BUTTON_OPACITY * hover;
                let new_tab = sidebar_heading_button(
                    format!("remote-new-tab-{name}").into(),
                    "icons/plus.svg",
                    format!("New tab in {session}").into(),
                    opacity,
                    ui,
                    open_new_tab,
                );
                let disclosure = has_tabs.then(|| {
                    sidebar_heading_button(
                        format!("remote-disclosure-{name}").into(),
                        chevron,
                        chevron_label.into(),
                        opacity,
                        ui,
                        toggle,
                    )
                });
                let trailing = div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(SIDEBAR_HEADING_GAP))
                    .pl(px(SIDEBAR_HEADING_GAP))
                    .children(lane.map(|slot| {
                        div()
                            .flex_none()
                            .mr(px(SIDEBAR_TITLE_ROW_GAP + SIDEBAR_HEADING_GAP))
                            .child(slot)
                    }))
                    .children(disclosure)
                    .child(new_tab);
                row.extend([
                    sidebar_title_row(content_width, title_main, trailing).into_any_element()
                ]);
            })
            .with_motion(SIDEBAR_MOTION, crate::ui_primitives::ease_out_cubic);
        div()
            .mx(px(sidebar_row_margin_x(self.sidebar_width())))
            .flex_none()
            .flex()
            .flex_col()
            .child(row)
            .into_any_element()
    }

    fn remote_summary(
        &self,
        item: &RemoteHost,
        at: &RemoteWorkspace,
        layout: &RemoteLayout,
        cx: &gpui::App,
    ) -> Option<SidebarAgentSummary> {
        let signals: Vec<tab_row::TabSignals> = layout
            .tabs
            .iter()
            .map(|tab| self.remote_signals(item, at, tab, cx))
            .collect();
        let state = signals.iter().map(|tab| tab.state).max()?;
        let working = signals
            .iter()
            .flat_map(|tab| tab.working_agents.iter().copied());
        Some(SidebarAgentSummary {
            state: lane_state_of(state)?,
            count: signals.iter().filter(|tab| tab.state == state).count(),
            tint: (state == PaneState::Working)
                .then(|| loader::shared_accent(working))
                .flatten(),
        })
    }

    fn render_remote_tab(
        &self,
        item: &RemoteHost,
        at: &RemoteWorkspace,
        layout: &RemoteLayout,
        index: usize,
        ui: crate::theme::ColorPalette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let row_style = interface_style::shape();
        let tab = &layout.tabs[index];
        let tab_id = tab.id;
        let key = RemoteTabKey::of(at, tab_id);
        let name = format!("{}-{}", at.host, tab_id.get());
        let compact = sidebar_is_compact(self.sidebar_width());
        let renaming = self.remote_rows.renames_tab(at, tab_id);
        let text = remote_tab_text(item, tab, crate::pane_text::prefer_generated_titles(cx));
        let stands_for_session = compact && layout.is_empty_shell();
        let spoken = if stands_for_session {
            layout.title.clone()
        } else {
            text.shown.clone()
        };
        let tab_row::TabSignals {
            state,
            working_agents,
            fan_panes: fan,
        } = self.remote_signals(item, at, tab, cx);
        let drag = &self.sidebar_tab_drag;
        let now = std::time::Instant::now();
        let lifted = drag.drops.workspace_offset(at.id(), now).1
            || drag.is_lifted(key.id(0), cx.has_active_drag(), now);
        let working = state == PaneState::Working;
        let muted = tab.extras.muted && !working;
        let shown = self.remote_hosts.shows_tab(at, tab_id);
        let light = ui.background.l > 0.5;
        let logo =
            (self.cached_config.sidebar_show.agent_icons_enabled() && !fan.is_empty()).then(|| {
                pane_fan::render_pane_fan(
                    key.id(0),
                    &fan,
                    pane_fan::FanAlert::of(state),
                    pane_fan::FanStyle {
                        layout: pane_fan::FanLayout::Column,
                        light,
                        needs_input: crate::app::constants::status_blocked_color(),
                        errored: ui.danger_color,
                        finished: crate::app::constants::status_done_color(),
                        working: (compact && working)
                            .then(crate::app::constants::status_working_color),
                        dot_ring: if light { gpui::white() } else { ui.background },
                        on_screen: shown,
                        animated: self
                            .cached_config
                            .notifications
                            .animate_blocked_tabs_enabled(),
                        flagged: self.cached_config.sidebar_show.status_cards_enabled(),
                        lifted,
                    },
                )
            });
        let raised = shown && !renaming;
        let (resting, hovered) = if renaming || raised {
            (None, None)
        } else {
            sidebar_row_fills(shown)
        };
        let text_color = if shown {
            ui.text_color
        } else {
            ui.text_muted_color
        };
        let group = SharedString::from(format!("remote-tab-group-{name}"));
        let title = if renaming {
            self.inline_rename_field(ui)
        } else {
            div()
                .flex_initial()
                .max_w_full()
                .min_w_0()
                .overflow_x_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(SIDEBAR_TAB_TEXT_SIZE))
                .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
                .text_color(text_color)
                .group_hover(group.clone(), move |style| style.text_color(ui.text_color))
                .child(gpui::StyledText::new(text.shown.clone()).with_highlights(
                    tab_row::tab_title_highlights(&text, &self.sidebar_filter_query(cx)),
                ))
        };
        let indent_guide = self.cached_config.sidebar_show.indent_guide_enabled() && !compact;
        let row_inset = if indent_guide {
            SIDEBAR_FOLDER_SLOT_WIDTH + SIDEBAR_TITLE_ROW_GAP
        } else {
            0.
        };
        let content_width = sidebar_workspace_row_content_width(self.sidebar_width()) - row_inset;
        let (tile, logo) = if compact {
            let tile = div()
                .w_full()
                .h(px(SIDEBAR_ROW_LINE_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .child(logo.unwrap_or_else(|| sidebar_compact_tile_icon(ui)));
            (Some(tile), None)
        } else {
            (None, logo)
        };
        let has_icon = logo.is_some();
        let title_main = div().children(logo).child(if renaming {
            title
        } else {
            sidebar_tab_title(title, None, has_icon)
        });
        let closed = at.clone();
        let close = cx.listener(move |this, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            this.commit_rename(cx);
            this.change_remote(&closed, RemoteChange::CloseTab(tab_id), cx);
        });
        let row_name = format!("remote-tab-{name}");
        let shell = sidebar_row_shell()
            .when(compact, |shell| shell.px_0())
            .ml(px(row_inset))
            .id(SharedString::from(row_name.clone()))
            .debug_selector(move || row_name)
            .role(Role::TreeItem)
            .aria_level(2)
            .aria_label(SharedString::from(spoken))
            .aria_selected(shown)
            .aria_description(SIDEBAR_ROW_MENU_HINT)
            .when(!renaming, |shell| {
                self.with_tab_card(shell, tab_hover_card::CardKey::Remote(key))
            })
            .group(group.clone())
            .when(item.is_live(), |shell| {
                let drag = TabDrag {
                    workspace_id: at.id(),
                    tab_id: key.id(0),
                };
                drag_row::drags_a_tab(shell, drag, |at| at, cx)
            });
        let pointed = RemoteRow {
            at: at.clone(),
            tab: (!stands_for_session).then_some(tab_id),
        };
        let shell = remote_tab_opens(shell, at.clone(), tab_id, !compact, cx);
        let shell = remote_rename_keys(remote_row_menu(shell, pointed, cx), cx);
        let look = loader::LoaderLook::of(&self.cached_config);
        let loader_color = look.color(loader::shared_accent(working_agents), text_color);
        if working {
            loader::ask_for_clock(look.style);
        }
        let shape = SelectionShape::default().for_tab();
        let close_name = SharedString::from(format!("remote-tab-close-{name}"));
        let glass = self.cached_config.glass_panes_enabled();
        let row = sidebar_row_skin(shell, group, shape, resting, None)
            .animated_hover_element(move |row, reveal| {
                let close_button = interface_style::scoped(row_style, || {
                    sidebar_hover_revealed_glyph_button(
                        close_name,
                        "icons/close.svg",
                        "Close tab".into(),
                        reveal,
                        SIDEBAR_GLYPH_EDGE_SPACE,
                        ui,
                        close,
                    )
                });
                let rest = if working {
                    Some(loader::render_loader(
                        look.style,
                        loader_color.opacity(1. - reveal),
                    ))
                } else {
                    muted.then(|| {
                        svg()
                            .flex_none()
                            .path("icons/volume-x.svg")
                            .size(px(SIDEBAR_LANE_GLYPH_SIZE))
                            .text_color(text_color.opacity(1. - reveal))
                            .debug_selector(|| "remote-tab-muted-glyph".into())
                            .into_any_element()
                    })
                };
                let trailing = match rest {
                    Some(rest) => {
                        let slot = div()
                            .relative()
                            .flex_none()
                            .w(px(tab_row::tab_row_status_slot_width()))
                            .h(px(SIDEBAR_ROW_LINE_HEIGHT))
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(rest),
                            )
                            .child(div().absolute().top_0().right_0().child(close_button));
                        sidebar_row_trailing(slot, None, 1.)
                    }
                    None => sidebar_row_trailing(close_button, None, reveal),
                };
                let content = match tile {
                    Some(tile) => tile.into_any_element(),
                    None => {
                        sidebar_title_row(content_width, title_main, trailing).into_any_element()
                    }
                };
                let hovered = hovered.filter(|_| reveal > 0.);
                interface_style::scoped(row_style, || {
                    row.extend(
                        hovered
                            .map(|fill| sidebar_row_hover_fill(shape, fill, reveal))
                            .into_iter()
                            .chain([content]),
                    )
                });
            })
            .with_motion(SIDEBAR_MOTION, crate::ui_primitives::ease_out_cubic);
        let card = div()
            .id(SharedString::from(format!("remote-tab-raise-{name}")))
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .left(px(row_inset))
            .animated_toggle(raised, move |card, lift| {
                card.style().opacity(lift);
                if lift > 0. {
                    card.extend([interface_style::scoped(row_style, || {
                        sidebar_tab_surface(ui, glass)
                    })]);
                }
            })
            .with_motion(SIDEBAR_MOTION, crate::ui_primitives::ease_out_cubic);
        div()
            .mx(px(sidebar_row_margin_x(self.sidebar_width())))
            .flex()
            .flex_col()
            .relative()
            .child(card)
            .when(indent_guide, |slot| {
                slot.child(render_sidebar_indent_guide(ui))
            })
            .child(row)
            .into_any_element()
    }

    pub(super) fn unfold_remote_session(&mut self, at: &RemoteWorkspace, cx: &mut Context<Self>) {
        if crate::window_state::session_is_folded(&at.host, at.workspace) {
            self.toggle_remote_session(at, cx);
        }
    }

    pub(super) fn show_remote_tab(
        &mut self,
        at: &RemoteWorkspace,
        tab: TabId,
        cx: &mut Context<Self>,
    ) {
        if !self.remote_hosts.select_tab(at, tab) {
            self.show_toast(REMOTE_NOT_CONNECTED, cx);
        }
        cx.notify();
    }

    fn toggle_remote_session(&mut self, at: &RemoteWorkspace, cx: &mut Context<Self>) {
        let folded = crate::window_state::session_is_folded(&at.host, at.workspace);
        crate::window_state::record_folded_session(&at.host, at.workspace, !folded);
        self.keep_what_the_window_knows_of_the_hosts(cx);
        cx.notify();
    }

    pub(super) fn change_remote(
        &mut self,
        at: &RemoteWorkspace,
        change: RemoteChange,
        cx: &mut Context<Self>,
    ) {
        if !self.remote_hosts.change(at, change) {
            self.show_toast(REMOTE_NOT_CONNECTED, cx);
        }
        cx.notify();
    }

    fn name_of_remote_row(&self, row: &RemoteRow) -> Option<String> {
        match row.tab {
            Some(tab) => {
                let (_, tab) = self.remote_hosts.tab_at(&row.at, tab)?;
                Some(tab.name.clone().unwrap_or_default())
            }
            None => {
                let (_, layout) = self.remote_hosts.layout_at(&row.at)?;
                Some(layout.title.clone())
            }
        }
    }

    fn begin_remote_rename(&mut self, row: RemoteRow, cx: &mut Context<Self>) {
        self.commit_rename(cx);
        let Some(name) = self.name_of_remote_row(&row) else {
            return;
        };
        self.rename_input
            .update(cx, |input, cx| input.set_value(name, cx));
        self.remote_rows.renaming = Some(row);
        cx.notify();
    }

    pub(crate) fn commit_remote_rename(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.remote_rows.renaming.take() else {
            return;
        };
        let text = self.rename_input.read(cx).value().to_string();
        if self
            .name_of_remote_row(&row)
            .is_none_or(|name| name == text)
        {
            return;
        }
        let change = match row.tab {
            Some(tab) => RemoteChange::RenameTab(tab, Some(text)),
            None => RemoteChange::RenameSession(text),
        };
        self.change_remote(&row.at, change, cx);
    }

    fn remote_tab_menu(
        &self,
        at: &RemoteWorkspace,
        tab_id: TabId,
    ) -> Option<ActionMenu<RemoteRowAction>> {
        let (_, layout) = self.remote_hosts.layout_at(at)?;
        let index = layout.tab_index(tab_id)?;
        let tab = &layout.tabs[index];
        let change = |label: &'static str, change: RemoteChange| {
            MenuItem::new(label, RemoteRowAction::Change(change))
        };
        let when = |enabled: bool, item: MenuItem<RemoteRowAction>, label: &'static str| {
            if enabled {
                item
            } else {
                MenuItem::disabled(label)
            }
        };
        let can_be_unread = self
            .remote_hosts
            .records_in(at, Some(tab_id))
            .iter()
            .flat_map(|(_, records)| records)
            .any(|record| PaneState::of_record(&record.state).can_be_marked_unread());
        Some(
            ActionMenu::new()
                .item(
                    MenuItem::new("Rename Tab\u{2026}", RemoteRowAction::Rename)
                        .id("remote-menu-rename")
                        .mnemonic('r'),
                )
                .item(
                    when(
                        tab.name.is_some(),
                        change("Restore Tab Name", RemoteChange::RenameTab(tab_id, None)),
                        "Restore Tab Name",
                    )
                    .id("remote-menu-restore-name")
                    .mnemonic('n'),
                )
                .separator()
                .item(
                    change("Mute Tab", RemoteChange::MuteTab(tab_id))
                        .id("remote-menu-mute")
                        .toggle(tab.extras.muted)
                        .mnemonic('m'),
                )
                .item(
                    when(
                        can_be_unread,
                        MenuItem::new("Mark as Unread", RemoteRowAction::MarkUnread),
                        "Mark as Unread",
                    )
                    .id("remote-menu-mark-unread")
                    .mnemonic('u'),
                )
                .separator()
                .items(move_items(index, layout.tabs.len(), "Tab", |to| {
                    RemoteChange::MoveTab { tab: tab_id, to }
                }))
                .separator()
                .item(
                    change("Close Tab", RemoteChange::CloseTab(tab_id))
                        .id("remote-menu-close")
                        .describe("Close Tab and stop its sessions")
                        .tooltip("Stops the sessions running in this tab"),
                )
                .item(
                    when(
                        layout.tabs.len() > 1,
                        change("Close Other Tabs", RemoteChange::CloseOtherTabs(tab_id)),
                        "Close Other Tabs",
                    )
                    .id("remote-menu-close-others"),
                )
                .item(
                    change("New Tab", RemoteChange::NewTab)
                        .id("remote-menu-new-tab")
                        .mnemonic('t'),
                ),
        )
    }

    fn remote_session_menu(&self, at: &RemoteWorkspace) -> Option<ActionMenu<RemoteRowAction>> {
        let (item, layout) = self.remote_hosts.layout_at(at)?;
        let rows = item.rows();
        let index = rows
            .iter()
            .position(|row| row.workspace_id == at.workspace)?;
        let mute = if layout.extras.muted {
            "Unmute Notifications"
        } else {
            "Mute Notifications"
        };
        Some(
            ActionMenu::new()
                .item(
                    MenuItem::new("Rename Workspace\u{2026}", RemoteRowAction::Rename)
                        .id("remote-menu-rename")
                        .mnemonic('r'),
                )
                .item(
                    MenuItem::new("New Tab", RemoteRowAction::Change(RemoteChange::NewTab))
                        .id("remote-menu-new-tab")
                        .icon(icon::ADD)
                        .mnemonic('t'),
                )
                .separator()
                .item(
                    MenuItem::new(mute, RemoteRowAction::Change(RemoteChange::MuteSession))
                        .id("remote-menu-mute"),
                )
                .item(
                    MenuItem::new("Mark as Read", RemoteRowAction::MarkRead)
                        .id("remote-menu-mark-read"),
                )
                .separator()
                .items(move_items(index, rows.len(), "Workspace", |to| {
                    RemoteChange::MoveSession { to }
                }))
                .separator()
                .item(
                    MenuItem::new(COPY_WORKSPACE_LINK, RemoteRowAction::CopyLink)
                        .id("remote-menu-copy-link")
                        .icon(icon::COPY)
                        .mnemonic('l'),
                )
                .item(
                    MenuItem::new("Close Workspace", RemoteRowAction::CloseSession)
                        .id("remote-menu-close")
                        .icon(icon::CLOSE),
                )
                .item(
                    if rows.len() > 1 {
                        MenuItem::new(CLOSE_OTHER_WORKSPACES, RemoteRowAction::CloseOtherSessions)
                    } else {
                        MenuItem::disabled(CLOSE_OTHER_WORKSPACES)
                    }
                    .id("remote-menu-close-others"),
                ),
        )
    }

    pub(crate) fn render_remote_row_menu(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let RemoteRowMenu { row, position } = self.remote_rows.menu.clone()?;
        let menu = match row.tab {
            Some(tab) => self.remote_tab_menu(&row.at, tab),
            None => self.remote_session_menu(&row.at),
        }?;
        let handlers = self.menu_handlers(
            cx,
            move |this, action: &RemoteRowAction, _, cx| {
                this.run_remote_row_action(&row, action.clone(), cx);
            },
            |this| this.remote_rows.menu = None,
        );
        Some(context_menu::render_context_menu(
            "remote-row-menu",
            menu,
            position,
            handlers,
            window,
            cx,
        ))
    }

    fn run_remote_row_action(
        &mut self,
        row: &RemoteRow,
        action: RemoteRowAction,
        cx: &mut Context<Self>,
    ) {
        self.remote_rows.menu = None;
        match action {
            RemoteRowAction::Change(change) => self.change_remote(&row.at, change, cx),
            RemoteRowAction::Rename => self.begin_remote_rename(row.clone(), cx),
            RemoteRowAction::MarkUnread | RemoteRowAction::MarkRead => {
                let unread = action == RemoteRowAction::MarkUnread;
                let records = self.remote_hosts.records_in(&row.at, row.tab);
                self.mark_records(&records, unread, cx);
            }
            RemoteRowAction::CopyLink => self.copy_remote_workspace_link(&row.at, cx),
            RemoteRowAction::CloseSession => self.close_remote_workspace(row.at.clone(), cx),
            RemoteRowAction::CloseOtherSessions => {
                self.ask_to_close_the_remote_others(row.at.clone(), cx);
            }
        }
    }
}

fn remote_session_matches(layout: &RemoteLayout, query: &str) -> bool {
    query.is_empty()
        || [&layout.title, &layout.cwd]
            .iter()
            .any(|value| value.to_lowercase().contains(query))
}

fn compact_session_divider(
    item: &RemoteHost,
    at: &RemoteWorkspace,
    title: &str,
    ui: crate::theme::ColorPalette,
    cx: &Context<PaneFlowApp>,
) -> AnyElement {
    let name = format!("remote-{}-{}", at.host, at.workspace);
    let named = SharedString::from(format!("{} \u{b7} {title}", item.host.label));
    let divider = sidebar_compact_divider(ui, false)
        .id(SharedString::from(name.clone()))
        .debug_selector(move || name)
        .role(Role::TreeItem)
        .aria_level(1)
        .aria_label(named.clone())
        .delayed_tooltip(crate::ui_primitives::text_tooltip(named));
    let row = RemoteRow {
        at: at.clone(),
        tab: None,
    };
    div()
        .flex_none()
        .pt(px(SIDEBAR_ROW_SPACING))
        .mx(px(sidebar_row_margin_x(0.)))
        .child(remote_row_menu(divider, row, cx))
        .into_any_element()
}

pub(super) fn remote_tab_gestures(
    element: Stateful<gpui::Div>,
    at: &RemoteWorkspace,
    tab: TabId,
    cx: &Context<PaneFlowApp>,
) -> Stateful<gpui::Div> {
    let element = remote_tab_opens(element, at.clone(), tab, true, cx);
    remote_rename_keys(remote_row_menu(element, RemoteRow::tab(at, tab), cx), cx)
}

fn remote_tab_opens(
    element: Stateful<gpui::Div>,
    at: RemoteWorkspace,
    tab_id: TabId,
    can_rename: bool,
    cx: &Context<PaneFlowApp>,
) -> Stateful<gpui::Div> {
    element.on_activate(cx.listener(move |this, event: &ClickEvent, _, cx| {
        cx.stop_propagation();
        this.dismiss_transient_surfaces();
        let is_double =
            can_rename && matches!(event, ClickEvent::Mouse(mouse) if mouse.down.click_count == 2);
        let row = RemoteRow::tab(&at, tab_id);
        if is_double {
            this.begin_remote_rename(row, cx);
        } else if this.remote_rows.renaming.as_ref() != Some(&row) {
            this.commit_rename(cx);
            this.tab_strip.close_sidebar();
            this.show_remote_tab(&at, tab_id, cx);
        }
        cx.notify();
    }))
}

fn remote_row_menu(
    element: Stateful<gpui::Div>,
    row: RemoteRow,
    cx: &Context<PaneFlowApp>,
) -> Stateful<gpui::Div> {
    element.on_aux_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
        if event.is_right_click()
            && let Some(position) = event.mouse_position()
        {
            cx.stop_propagation();
            this.commit_rename(cx);
            this.dismiss_transient_surfaces();
            this.remote_rows.menu = Some(RemoteRowMenu {
                row: row.clone(),
                position,
            });
            cx.notify();
        }
    }))
}

fn remote_rename_keys(
    element: Stateful<gpui::Div>,
    cx: &Context<PaneFlowApp>,
) -> Stateful<gpui::Div> {
    element.on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
        if this.remote_rows.renaming.is_none() {
            return;
        }
        match event.keystroke.key.as_str() {
            "enter" => this.commit_rename(cx),
            "escape" => this.remote_rows.renaming = None,
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }))
}
