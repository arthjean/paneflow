use super::*;

use crate::ui_primitives::AccessibleControlExt as _;
use crate::ui_primitives::AnimatedHoverExt;

const RESTRICTED_FOLDER_TOOLTIP: &str = "Restricted: Paneflow ignores this folder's Git hooks, filters, and agent settings, because a sandboxed pane could write it. Close that pane, then trust the folder in Settings › Worktrees.";

impl PaneFlowApp {
    pub(super) fn render_workspace_row(
        &self,
        i: usize,
        first: bool,
        cursor: bool,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let ws = &self.workspaces[i];

        let title = ws.title.clone();

        let idx = i;
        let ws_id = ws.id;
        let ws_title: SharedString = ws.title.clone().into();
        let group_name = SharedString::from(format!("ws-row-{ws_id}"));
        let has_tabs = !ws.is_empty_shell();
        let is_expanded = ws.sidebar_open();
        let pick = SidebarPick::Workspace(ws_id);
        let shape = self.sidebar_pick_shape(pick);
        let picked = shape.picked;
        let restricted = crate::sandbox_panes::is_restricted(&ws.cwd);
        let row_name: SharedString = format!(
            "{}{}{}",
            ws.title,
            if restricted {
                ", restricted folder"
            } else {
                ""
            },
            if picked >= 0.5 { ", selected" } else { "" }
        )
        .into();

        let title_tooltip =
            (title.chars().count() > SIDEBAR_TITLE_TOOLTIP_MIN_CHARS).then(|| ws_title.clone());
        let drag_preview_width = self.sidebar_width() - 2. * SIDEBAR_ROW_MARGIN_X;
        let compact = sidebar_is_compact(self.sidebar_width());
        let row_shell = if compact {
            sidebar_compact_divider(ui, first)
        } else {
            sidebar_heading_shell(first)
        };
        let compact_tooltip = compact.then(|| ws_title.clone());
        let title_tooltip = if compact { None } else { title_tooltip };
        let row_shell = row_shell
            .id(SharedString::from(format!("ws-{ws_id}")))
            .debug_selector(move || format!("ws-heading-{ws_id}"))
            .role(Role::TreeItem)
            .aria_level(1)
            .aria_label(row_name)
            .aria_expanded(compact || is_expanded)
            .aria_selected(!self.remote_hosts.active() && self.shown_workspace_idx() == Some(i))
            .aria_description(SIDEBAR_ROW_MENU_HINT)
            .aria_keyshortcuts(SIDEBAR_ROW_MENU_SHORTCUT)
            .when_some(title_tooltip.or(compact_tooltip), |shell, title| {
                shell.delayed_tooltip(crate::ui_primitives::text_tooltip(title))
            })
            .group(group_name.clone())
            .when(!compact, |shell| {
                shell.on_drag(
                    WorkspaceDrag {
                        id: ws_id,
                        title: ws_title.clone(),
                    },
                    move |drag, _offset, _window, cx| {
                        cx.new(|_| WorkspaceDragPreview {
                            title: drag.title.clone(),
                            width: drag_preview_width,
                        })
                    },
                )
            })
            .on_activate(cx.listener(move |this, e: &ClickEvent, window, cx| {
                if this.sidebar_selection_click(SidebarRow::Folder(idx), e.modifiers(), window, cx)
                    || compact
                {
                    return;
                }
                this.dismiss_transient_surfaces();
                let was_renaming = this.renaming_tab.is_some();
                this.commit_rename(cx);
                this.select_workspace(idx, window, cx);
                if !was_renaming {
                    this.toggle_workspace_expanded(idx, cx);
                }
                cx.notify();
            }))
            .on_aux_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                if e.is_right_click()
                    && let Some(position) = e.mouse_position()
                {
                    cx.stop_propagation();
                    this.open_sidebar_row_menu(SidebarRow::Folder(idx), position, window, cx);
                }
            }));

        let folder_sessions = || folder_row_sessions(ws.agent_sessions.values(), is_expanded);
        let agent_status = ai_types::workspace_agent_status(folder_sessions(), &ws.detected_agents);
        let row_agent_status = folder_row_agent_summary(
            self.tree_status(),
            ws,
            is_expanded,
            &crate::pane_state::unseen_done_surfaces(ws, cx),
        );
        let lane = infer_lane(
            row_agent_status,
            (!is_expanded)
                .then(|| self.workspace_pull_request(ws))
                .flatten(),
        );
        let title_el = div()
            .flex_initial()
            .max_w_full()
            .min_w_0()
            .overflow_x_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(sidebar_row_title_color(ui, picked))
            .text_size(px(SIDEBAR_HEADING_TEXT_SIZE))
            .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
            .font_weight(FontWeight::MEDIUM)
            .child(self.sidebar_filter_label(title, cx));

        let row_content_width = sidebar_heading_content_width(self.sidebar_width());
        let title_main = div()
            .child(sidebar_title_with_trailing(
                title_el,
                self.render_workspace_branch_label(ws, cx),
                SIDEBAR_BRANCH_GAP,
            ))
            .children(restricted.then(|| {
                div()
                    .id(SharedString::from(format!("ws-restricted-{ws_id}")))
                    .debug_selector(move || format!("ws-restricted-{ws_id}"))
                    .flex_none()
                    .delayed_tooltip(crate::ui_primitives::text_tooltip(
                        RESTRICTED_FOLDER_TOOLTIP,
                    ))
                    .child(crate::pane_group::sandbox_tab_marker(ui.text_muted_color))
            }));
        let diffstat = self.render_workspace_diffstat(ws);
        let has_diffstat = diffstat.is_some();
        let reserve_chevron_slot = has_tabs || !has_diffstat;
        let lane_slot = lane.is_some().then(|| {
            render_lane_slot(
                lane,
                &format!("ws-{ws_id}"),
                |summary| sidebar_agent_status_tooltip(summary, &agent_status),
                ui,
            )
        });
        let open_new_tab = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.open_shell_tab(idx, window, cx);
            cx.stop_propagation();
        });
        let toggle_expanded = cx.listener(move |this, _: &ClickEvent, _window, cx| {
            cx.stop_propagation();
            this.toggle_workspace_expanded(idx, cx);
            cx.notify();
        });
        let (chevron_icon, chevron_label) = if is_expanded {
            ("icons/chevron-down.svg", format!("Collapse {ws_title}"))
        } else {
            ("icons/chevron-right.svg", format!("Expand {ws_title}"))
        };

        let dragging = cx.has_active_drag();
        let row = sidebar_row_skin(row_shell, group_name, shape, None, None)
            .animated_hover_element(move |row, reveal| {
                let hover = if dragging { 0. } else { reveal };
                let new_tab_button = sidebar_heading_button(
                    SharedString::from(format!("ws-new-tab-{ws_id}")),
                    "icons/plus.svg",
                    SharedString::from(format!("New tab in {ws_title}")),
                    SIDEBAR_HEADING_BUTTON_OPACITY * hover,
                    ui,
                    open_new_tab,
                );
                let chevron_slot = div()
                    .flex_none()
                    .size(px(SIDEBAR_HEADING_BUTTON_SIZE))
                    .when(has_tabs && hover > 0., |slot| {
                        slot.child(sidebar_heading_button(
                            SharedString::from(format!("ws-disclosure-{ws_id}")),
                            chevron_icon,
                            SharedString::from(chevron_label),
                            SIDEBAR_HEADING_BUTTON_OPACITY * hover,
                            ui,
                            toggle_expanded,
                        ))
                    });
                let action_width = if reserve_chevron_slot {
                    2. * SIDEBAR_HEADING_BUTTON_SIZE + SIDEBAR_HEADING_GAP
                } else {
                    SIDEBAR_HEADING_BUTTON_SIZE
                };
                let action_reveal = if has_diffstat { hover } else { 1. };
                let actions = div()
                    .flex_none()
                    .flex()
                    .justify_end()
                    .w(px(action_width * action_reveal))
                    .when(has_diffstat, |slot| {
                        slot.ml(px(SIDEBAR_HEADING_GAP * action_reveal))
                    })
                    .when(action_reveal < 1., |slot| slot.overflow_hidden())
                    .when(action_reveal > 0., |slot| {
                        slot.child(
                            div()
                                .flex_none()
                                .flex()
                                .gap(px(SIDEBAR_HEADING_GAP))
                                .child(new_tab_button)
                                .children(reserve_chevron_slot.then_some(chevron_slot)),
                        )
                    });
                let trailing = div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .max_w_full()
                    .pl(px(SIDEBAR_HEADING_GAP))
                    .children(lane_slot.map(|slot| {
                        div()
                            .flex_none()
                            .mr(px(SIDEBAR_TITLE_ROW_GAP + 2. * SIDEBAR_HEADING_GAP))
                            .child(slot)
                    }))
                    .children(diffstat.map(|counts| {
                        div()
                            .flex_initial()
                            .min_w_0()
                            .overflow_x_hidden()
                            .flex()
                            .justify_end()
                            .child(counts)
                    }))
                    .child(actions);
                if !compact {
                    row.extend([sidebar_title_row(row_content_width, title_main, trailing)
                        .into_any_element()]);
                }
            })
            .with_motion(SIDEBAR_MOTION, crate::ui_primitives::ease_out_cubic)
            .when(picked > 0., |row| {
                row.child(sidebar_selection_fill(ui, shape))
            })
            .when(cursor, |row| {
                row.debug_selector(|| "sidebar-cursor-row".into())
                    .children(self.sidebar_cursor_ring_for(shape, ui))
                    .children(self.sidebar_cursor_probe())
            });

        div()
            .id(SharedString::from(format!("ws-drop-{ws_id}")))
            .mx(px(sidebar_row_margin_x(self.sidebar_width())))
            .flex_none()
            .flex()
            .flex_col()
            .rounded(sidebar_row_radius())
            .child(row)
    }

    fn render_workspace_branch_label(&self, ws: &Workspace, cx: &gpui::App) -> Option<AnyElement> {
        if !self.cached_config.sidebar_show.branch_enabled() {
            return None;
        }
        let (label, _) = workspace_checkout(ws)?;
        if label.is_empty() {
            return None;
        }
        Some(self.render_checkout_branch_label(
            SharedString::from(format!("ws-branch-{}", ws.id)),
            label,
            self.workspace_checkout_pull_request(ws),
            cx,
        ))
    }

    fn render_workspace_diffstat(&self, ws: &Workspace) -> Option<AnyElement> {
        let (_, stats) = workspace_checkout(ws)?;
        let ws_id = ws.id;
        checkout_diffstat_visible(self.cached_config.sidebar_show, &stats).then(|| {
            render_diffstat_counts(&stats, crate::theme::active_palette())
                .debug_selector(move || format!("ws-diffstat-{ws_id}"))
                .into_any_element()
        })
    }
}
