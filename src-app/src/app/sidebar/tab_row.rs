use super::*;

use crate::ui_primitives::AccessibleControlExt as _;
use crate::ui_primitives::AnimatedHoverExt;

pub(super) fn checkout_diffstat_visible(
    show: paneflow_config::schema::SidebarShow,
    stats: &crate::workspace::GitDiffStats,
) -> bool {
    show.diffstat_enabled() && (stats.insertions > 0 || stats.deletions > 0)
}

pub(super) fn tab_has_own_checkout(
    tab_worktree: Option<&std::path::Path>,
    workspace_root: &std::path::Path,
) -> bool {
    tab_worktree.is_some_and(|path| path != workspace_root)
}

pub(super) fn workspace_checkout(
    ws: &Workspace,
) -> Option<(String, crate::workspace::GitDiffStats)> {
    ws.is_git_repo.then(|| {
        (
            crate::workspace::worktree::checkout_label(
                Some(&ws.git_branch),
                &ws.worktree_root,
                &ws.worktree_root,
            ),
            ws.git_stats.clone(),
        )
    })
}

fn tab_title_shimmers(
    show: paneflow_config::schema::SidebarShow,
    lane: Option<&Lane>,
    reduce_motion: bool,
) -> bool {
    show.shimmer_enabled()
        && !reduce_motion
        && matches!(
            lane,
            Some(Lane::Agent(SidebarAgentSummary {
                state: SidebarAgentState::Thinking,
                ..
            }))
        )
}

impl PaneFlowApp {
    pub(crate) fn tab_text(&self, tab: &Tab, cx: &gpui::App) -> crate::tab_text::TabText {
        crate::tab_text::of(tab, self.layout.focused_pane_of_app_tab(tab.id), cx)
    }

    pub(crate) fn main_window_title(&self, cx: &gpui::App) -> String {
        self.shown_workspace_idx()
            .and_then(|idx| self.workspaces.get(idx))
            .map_or_else(
                || crate::launch::MAIN_WINDOW_TITLE.to_string(),
                |ws| self.tab_text(ws.active_tab(), cx).window_title(),
            )
    }

    pub(crate) fn sync_window_title(&mut self, window: &mut gpui::Window, cx: &gpui::App) {
        let title = self.main_window_title(cx);
        if self.window_title != title {
            window.set_window_title(&title);
            self.window_title = title;
        }
    }

    pub(crate) fn pane_names_a_row(&self, pane: &gpui::Entity<crate::pane::Pane>) -> bool {
        self.workspaces
            .iter()
            .flat_map(|ws| ws.tabs())
            .find(|tab| tab.contains_pane(pane))
            .is_some_and(|tab| {
                tab.name().is_none()
                    && crate::tab_text::shown_pane(tab, self.layout.focused_pane_of_app_tab(tab.id))
                        .as_ref()
                        == Some(pane)
            })
    }

    pub(crate) fn terminal_names_a_row(
        &self,
        terminal: &gpui::Entity<crate::terminal::TerminalView>,
        cx: &gpui::App,
    ) -> bool {
        self.workspaces
            .iter()
            .flat_map(|ws| ws.collect_panes())
            .find(|pane| pane.read(cx).terminals().any(|held| held == terminal))
            .is_some_and(|pane| self.pane_names_a_row(&pane))
    }

    pub(super) fn render_tab_row(
        &self,
        ws_idx: usize,
        tab_idx: usize,
        cursor: bool,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let ws = &self.workspaces[ws_idx];
        let ws_id = ws.id;
        let tab = &ws.tabs()[tab_idx];
        let tab_id = tab.id;
        let tab_text = self.tab_text(tab, cx);
        let title = tab_text.shown.clone();
        let is_active_tab = tab_idx == ws.active_tab_idx();
        let is_active_workspace = self.shown_workspace_idx() == Some(ws_idx);
        let tab_key = TabKey {
            workspace_id: ws_id,
            tab_id,
        };
        let is_renaming = self.renaming_tab == Some(tab_key);
        let pick = SidebarPick::Tab(tab_key);
        let shape = self.sidebar_pick_shape(pick);
        let picked = shape.picked;

        let panes = tab.collect_panes();
        let detached_panes: Vec<_> = panes
            .iter()
            .filter(|pane| pane.read(cx).is_detached())
            .cloned()
            .collect();
        let mut surfaces: std::collections::HashSet<u64> =
            std::collections::HashSet::with_capacity(panes.len());
        let mut tab_agents: std::collections::HashSet<String> = std::collections::HashSet::new();
        let focused_pane = panes
            .first()
            .and_then(|pane| self.layout.focused_pane_of_tab_holding(pane));
        let mut fan_panes = Vec::with_capacity(panes.len());
        for pane in &panes {
            let key = pane.entity_id().as_u64();
            let focused = focused_pane == Some(pane.entity_id());
            let pane = pane.read(cx);
            let mut alert = None;
            for terminal in pane.terminals() {
                let surface_id = terminal.read(cx).surface_id();
                surfaces.insert(surface_id);
                let unread = ws
                    .agent_completion_notification
                    .is_unread_surface(surface_id);
                let surface_alert = ws
                    .agent_sessions
                    .values()
                    .filter(|session| session.surface_id == Some(surface_id))
                    .filter_map(|session| {
                        pane_fan::FanAlert::of(super::agents::AgentRank::of(session, unread))
                    })
                    .chain(unread.then_some(pane_fan::FanAlert::Finished))
                    .min();
                alert = alert.into_iter().chain(surface_alert).min();
                if let Some(agent) = terminal.read(cx).terminal.detected_agent {
                    tab_agents.insert(agent.binary().to_string());
                }
            }
            fan_panes.push(pane_fan::FanPane {
                key,
                agent: pane
                    .active_terminal_opt()
                    .and_then(|active| active.read(cx).terminal.detected_agent),
                focused,
                alert,
            });
        }
        let light = ui.background.l > 0.5;
        let tab_logo = (self.cached_config.sidebar_show.agent_icons_enabled()
            && !fan_panes.is_empty())
        .then(|| {
            pane_fan::render_pane_fan(
                tab_id,
                &fan_panes,
                pane_fan::FanStyle {
                    light,
                    needs_input: crate::app::constants::sidebar_needs_input_color(),
                    errored: ui.danger_color,
                    finished: crate::app::constants::sidebar_finished_color(),
                    dot_ring: if light { gpui::white() } else { ui.background },
                    on_screen: is_active_tab && is_active_workspace,
                    flagged: self.cached_config.sidebar_show.status_cards_enabled(),
                    lifted: self.sidebar_tab_drag.is_lifted(
                        tab_id,
                        cx.has_active_drag(),
                        std::time::Instant::now(),
                    ),
                },
            )
        });
        let tab_sessions = || tab_row_sessions(ws.agent_sessions.values(), &surfaces);
        let row_agent_status = tab_row_agent_summary(self.tree_status(), ws, &surfaces);
        let agent_status = ai_types::workspace_agent_status(tab_sessions(), &tab_agents);
        let lane = infer_lane(row_agent_status, None);
        let focused_tab = is_active_tab && is_active_workspace;
        let raised = focused_tab && !is_renaming && picked <= 0.;
        let (resting_bg, hovered_bg) = if is_renaming || raised {
            (None, None)
        } else {
            sidebar_row_fills(focused_tab)
        };
        let text_color = if focused_tab {
            ui.text_color
        } else {
            ui.text_muted_color
        };
        let tab_group = SharedString::from(format!("tab-row-group-{tab_id}"));
        let shimmer_title = !is_renaming
            && self.sidebar_filter_input.read(cx).value().trim().is_empty()
            && tab_title_shimmers(
                self.cached_config.sidebar_show,
                lane.as_ref(),
                crate::ui_primitives::reduce_motion(),
            );

        let title_el = if is_renaming {
            self.inline_rename_field(ui)
        } else {
            let title_text = div()
                .flex_initial()
                .max_w_full()
                .min_w_0()
                .overflow_x_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(14.))
                .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
                .font_weight(FontWeight::NORMAL);
            if shimmer_title {
                lane::mark_shimmer_drawn();
                let (resting, glint) = crate::ui_primitives::shimmer::working_title_shimmer(ui);
                title_text
                    .text_color(resting)
                    .child(crate::ui_primitives::shimmer::shimmer_text(
                        SharedString::from(title.clone()),
                        resting,
                        glint,
                        SharedString::from(title.clone()),
                    ))
            } else {
                title_text
                    .text_color(text_color)
                    .group_hover(tab_group.clone(), move |style| {
                        style.text_color(ui.text_color)
                    })
                    .child(self.sidebar_filter_label(title.clone(), cx))
            }
        };

        let grouped_by_status = self.grouped_by_status();
        let indent_guide =
            !grouped_by_status && self.cached_config.sidebar_show.indent_guide_enabled();
        let title_indent = SIDEBAR_FOLDER_SLOT_WIDTH + SIDEBAR_TITLE_ROW_GAP;
        let row_inset = if indent_guide { title_indent } else { 0. };
        let content_width = sidebar_workspace_row_content_width(self.sidebar_width()) - row_inset;
        let shows_checkout =
            grouped_by_status || tab_has_own_checkout(tab.worktree.as_deref(), &ws.worktree_root);
        let diffstat = shows_checkout
            .then(|| self.render_tab_diffstat_chip(ws, tab))
            .flatten();
        let branch = (shows_checkout && !is_renaming)
            .then(|| self.render_tab_branch_label(ws, tab, cx))
            .flatten();
        let workspace_suffix = (grouped_by_status && !is_renaming).then(|| {
            div()
                .flex_initial()
                .min_w_0()
                .overflow_x_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(14.))
                .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
                .text_color(ui.text_muted_color)
                .child(self.sidebar_filter_label(tab_row_workspace_suffix(&ws.title), cx))
        });
        let titled = match workspace_suffix {
            Some(suffix) => sidebar_title_with_trailing(title_el, Some(suffix), 0.),
            None => title_el,
        };
        let row_name = if grouped_by_status {
            format!("{title}{}", tab_row_workspace_suffix(&ws.title))
        } else {
            title.clone()
        };
        let close_tab = cx.listener(move |this, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            if let Some((at_ws, at_tab)) = this
                .workspaces
                .iter()
                .position(|ws| ws.id == ws_id)
                .and_then(|at_ws| {
                    this.workspaces[at_ws]
                        .tabs()
                        .iter()
                        .position(|tab| tab.id == tab_id)
                        .map(|at_tab| (at_ws, at_tab))
                })
            {
                this.commit_rename(cx);
                this.close_workspace_tab(at_ws, at_tab, window, cx);
            }
        });
        let title_main = div()
            .when(
                SIDEBAR_FOLDER_DISCLOSURE && !indent_guide && !grouped_by_status,
                |row| row.child(div().flex_none().w(px(SIDEBAR_FOLDER_SLOT_WIDTH))),
            )
            .when_some(tab_logo, |row, logo| row.child(logo))
            .child(if is_renaming {
                titled
            } else {
                sidebar_title_with_trailing(titled, branch, SIDEBAR_BRANCH_GAP)
            })
            .when(!detached_panes.is_empty(), |titled| {
                titled.child(
                    sidebar_action_button(
                        SharedString::from(format!("tab-detached-{tab_id}")),
                        "icons/detach-pane.svg",
                        12.,
                        "Show detached pane".into(),
                        ui,
                    )
                    .my(px(
                        (SIDEBAR_ROW_LINE_HEIGHT - SIDEBAR_ACTION_BUTTON_SIZE) / 2.
                    ))
                    .on_activate(move |_, _, cx| {
                        let current = detached_panes.iter().position(|pane| {
                            pane.read(cx).detached.is_some_and(|placement| {
                                crate::agents::notifications::is_window_active(
                                    placement.window.window_id(),
                                )
                            })
                        });
                        let index = current.map_or(0, |index| (index + 1) % detached_panes.len());
                        PaneFlowApp::focus_pane_window(detached_panes[index].clone(), cx);
                        cx.stop_propagation();
                    }),
                )
            })
            .children(diffstat.map(|chip| div().flex_none().ml_auto().child(chip)));

        let prettified = tab_text.raw != tab_text.shown;
        let title_tooltip = (!is_renaming
            && (prettified || row_name.chars().count() > SIDEBAR_TITLE_TOOLTIP_MIN_CHARS))
            .then(|| {
                SharedString::from(if prettified {
                    tab_text.raw.clone()
                } else {
                    row_name.clone()
                })
            });
        let row_shell = sidebar_row_shell()
            .ml(px(row_inset))
            .id(SharedString::from(format!("tab-row-{tab_id}")))
            .role(Role::TreeItem)
            .aria_level(if grouped_by_status { 1 } else { 2 })
            .aria_label(SharedString::from(if picked >= 0.5 {
                format!("{row_name}, selected")
            } else {
                row_name
            }))
            .aria_selected(is_active_tab && is_active_workspace)
            .aria_description(SIDEBAR_ROW_MENU_HINT)
            .aria_keyshortcuts(SIDEBAR_ROW_MENU_SHORTCUT)
            .when_some(title_tooltip, |shell, title| {
                shell.delayed_tooltip(crate::ui_primitives::text_tooltip(title))
            })
            .group(tab_group.clone())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &gpui::MouseDownEvent, _window, _cx| {
                    this.sidebar_tab_drag.press(tab_id, e.position);
                }),
            )
            .on_drag(
                TabDrag {
                    workspace_id: ws_id,
                    tab_id,
                },
                |_drag, _offset, _window, cx| cx.new(|_| gpui::EmptyView),
            )
            .on_activate(cx.listener(move |this, e: &ClickEvent, window, cx| {
                cx.stop_propagation();
                if this.sidebar_selection_click(
                    SidebarRow::Tab(ws_idx, tab_idx),
                    e.modifiers(),
                    window,
                    cx,
                ) {
                    return;
                }
                let is_double = matches!(e, ClickEvent::Mouse(m) if m.down.click_count == 2);
                if is_double {
                    this.begin_tab_rename(ws_idx, tab_idx, cx);
                } else {
                    this.select_workspace_tab(ws_idx, tab_idx, window, cx);
                }
                cx.notify();
            }))
            .on_aux_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                if e.is_right_click()
                    && let Some(position) = e.mouse_position()
                {
                    cx.stop_propagation();
                    this.open_sidebar_row_menu(
                        SidebarRow::Tab(ws_idx, tab_idx),
                        position,
                        window,
                        cx,
                    );
                }
            }))
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, _window, cx| {
                if this.renaming_tab != Some(tab_key) {
                    return;
                }
                match e.keystroke.key.as_str() {
                    "enter" => {
                        this.commit_rename(cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                    "escape" => {
                        this.renaming_tab = None;
                        cx.stop_propagation();
                        cx.notify();
                    }
                    _ => {}
                }
            }));

        let lane_slot = lane.is_some().then(|| {
            render_lane_slot(
                lane,
                &format!("tab-{tab_id}"),
                |summary| sidebar_agent_status_tooltip(summary, &agent_status),
                ui,
            )
        });
        let close_trailing_space = if lane_slot.is_some() {
            SIDEBAR_TITLE_ROW_GAP
        } else {
            SIDEBAR_GLYPH_EDGE_SPACE
        };

        let row = sidebar_row_skin(row_shell, tab_group, shape, resting_bg, None)
            .animated_hover_element(move |row, reveal| {
                let close_button = sidebar_hover_revealed_glyph_button(
                    SharedString::from(format!("tab-close-{tab_id}")),
                    "icons/close.svg",
                    "Close tab".into(),
                    reveal,
                    close_trailing_space,
                    ui,
                    close_tab,
                );
                let title_row = sidebar_title_row(
                    content_width,
                    title_main,
                    sidebar_row_trailing(close_button, lane_slot, reveal),
                );
                row.extend(
                    hovered_bg
                        .filter(|_| reveal > 0.)
                        .map(|fill| sidebar_row_hover_fill(shape, fill, reveal))
                        .into_iter()
                        .chain([title_row.into_any_element()]),
                );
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
            .id(SharedString::from(format!("tab-drop-{tab_id}")))
            .mx(px(SIDEBAR_ROW_MARGIN_X))
            .flex_none()
            .flex()
            .flex_col()
            .relative()
            .rounded(sidebar_row_radius())
            .gap(px(SIDEBAR_ROW_SPACING))
            .child(
                div()
                    .id(SharedString::from(format!("tab-raise-{tab_id}")))
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .left(px(row_inset))
                    .animated_toggle(raised, move |card, lift| {
                        card.style().opacity(lift);
                        if lift > 0. {
                            card.extend([sidebar_raised_row(ui).into_any_element()]);
                        }
                    })
                    .with_motion(SIDEBAR_MOTION, crate::ui_primitives::ease_out_cubic),
            )
            .when(indent_guide, |el| el.child(render_sidebar_indent_guide(ui)))
            .child(row)
    }

    fn tab_row_checkout(
        &self,
        ws: &Workspace,
        tab: &Tab,
    ) -> Option<(String, crate::workspace::GitDiffStats)> {
        let label = |branch: &str, path: &std::path::Path| {
            crate::workspace::worktree::checkout_label(Some(branch), path, &ws.worktree_root)
        };
        match tab.worktree.as_ref() {
            Some(path) => {
                let git = self.tab_checkout_git(tab)?;
                git.is_repo
                    .then(|| (label(&git.branch, path), git.stats.clone()))
            }
            None => workspace_checkout(ws),
        }
    }

    fn render_tab_diffstat_chip(&self, ws: &Workspace, tab: &Tab) -> Option<AnyElement> {
        let show = self.cached_config.sidebar_show;
        if !show.any_enabled() {
            return None;
        }
        let (_, stats) = self.tab_row_checkout(ws, tab)?;
        if !checkout_diffstat_visible(show, &stats) {
            return None;
        }
        Some(render_diffstat_counts(&stats, crate::theme::active_palette()).into_any_element())
    }

    fn render_tab_branch_label(
        &self,
        ws: &Workspace,
        tab: &Tab,
        cx: &gpui::App,
    ) -> Option<AnyElement> {
        let show = self.cached_config.sidebar_show;
        if !show.branch_enabled() {
            return None;
        }
        let (label, _) = self.tab_row_checkout(ws, tab)?;
        if label.is_empty() {
            return None;
        }

        let pr = self.tab_pull_request(ws, tab);
        Some(self.render_checkout_branch_label(
            SharedString::from(format!("tab-branch-{}", tab.id)),
            label,
            pr,
            cx,
        ))
    }

    pub(super) fn render_checkout_branch_label(
        &self,
        id: SharedString,
        label: String,
        pr: Option<PullRequest>,
        cx: &gpui::App,
    ) -> AnyElement {
        let ui = crate::theme::active_palette();
        let branch_tooltip = match pr {
            Some(pr) => Some(format!("{label}\n{}", lane::pull_request_tooltip(pr))),
            None => {
                (label.chars().count() > SIDEBAR_TITLE_TOOLTIP_MIN_CHARS).then(|| label.clone())
            }
        };

        div()
            .id(id)
            .when_some(branch_tooltip, |branch, text| {
                branch.delayed_tooltip(crate::ui_primitives::text_tooltip(text))
            })
            .flex()
            .flex_row()
            .items_center()
            .gap(px(3.))
            .flex_initial()
            .min_w_0()
            .child(
                svg()
                    .size(px(12.))
                    .flex_none()
                    .path(match pr {
                        Some(pr) => lane::pull_request_glyph(pr.state),
                        None => "icons/git-branch-sidebar.svg",
                    })
                    .text_color(match pr {
                        Some(pr) => pr.state.color(ui),
                        None => ui.text_muted_color,
                    }),
            )
            .child(
                div()
                    .flex_initial()
                    .min_w_0()
                    .overflow_x_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(14.))
                    .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
                    .text_color(ui.text_muted_color)
                    .child(self.sidebar_filter_label(label, cx)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(diffstat: bool) -> paneflow_config::schema::SidebarShow {
        paneflow_config::schema::SidebarShow {
            branch: Some(false),
            diffstat: Some(diffstat),
            pr: Some(false),
            status: None,
            status_cards: None,
            agent_icons: None,
            indent_guide: Some(false),
            agents: None,
            usage: None,
            agent_logo: None,
            agent_workspace: None,
            shimmer: None,
            agent_shimmer: None,
            agent_all_spaces: None,
        }
    }

    fn lane_in(state: SidebarAgentState) -> Lane {
        Lane::Agent(SidebarAgentSummary {
            state,
            count: 1,
            tint: None,
        })
    }

    #[test]
    fn a_working_tab_title_shimmers_unless_the_switch_or_reduce_motion_holds_it_still() {
        let working = lane_in(SidebarAgentState::Thinking);
        let on = paneflow_config::schema::SidebarShow::default();
        let off = paneflow_config::schema::SidebarShow {
            shimmer: Some(false),
            ..Default::default()
        };
        let agents_only = paneflow_config::schema::SidebarShow {
            agent_shimmer: Some(false),
            ..Default::default()
        };
        assert!(tab_title_shimmers(on, Some(&working), false));
        assert!(!tab_title_shimmers(on, Some(&working), true));
        assert!(!tab_title_shimmers(off, Some(&working), false));
        assert!(
            tab_title_shimmers(agents_only, Some(&working), false),
            "the Agents section switch leaves the tree alone"
        );
        assert!(!tab_title_shimmers(on, None, false));
        assert!(!tab_title_shimmers(
            on,
            Some(&lane_in(SidebarAgentState::Finished)),
            false
        ));
    }

    fn dirty() -> crate::workspace::GitDiffStats {
        crate::workspace::GitDiffStats {
            files_changed: 3,
            insertions: 142,
            deletions: 38,
            ..Default::default()
        }
    }

    #[test]
    fn the_diffstat_needs_both_a_switch_and_something_to_report() {
        let clean = crate::workspace::GitDiffStats::default();
        assert!(
            !checkout_diffstat_visible(show(false), &dirty()),
            "the counts are opt-in even on a dirty checkout"
        );
        assert!(
            !checkout_diffstat_visible(show(true), &clean),
            "a clean checkout prints its branch and stops"
        );
        assert!(checkout_diffstat_visible(show(true), &dirty()));
    }

    #[test]
    fn only_a_tab_bound_to_another_worktree_has_a_checkout_of_its_own() {
        let root = std::path::Path::new("repo");
        let worktree = std::path::Path::new("repo.worktrees/feat");
        assert!(!tab_has_own_checkout(None, root));
        assert!(
            !tab_has_own_checkout(Some(root), root),
            "a tab bound to the workspace's checkout repeats the workspace row"
        );
        assert!(tab_has_own_checkout(Some(worktree), root));
    }

    #[test]
    fn a_workspace_row_reads_its_own_checkout_and_none_outside_a_repository() {
        let mut ws = Workspace::empty_with_cwd_and_id(
            1,
            "paneflow".to_string(),
            std::path::PathBuf::from("repo"),
        );
        assert_eq!(workspace_checkout(&ws), None);

        ws.is_git_repo = true;
        ws.git_branch = "main".to_string();
        ws.git_stats = dirty();
        assert_eq!(workspace_checkout(&ws), Some(("main".to_string(), dirty())));
    }

    fn title_and_branch_widths(
        cx: &mut gpui::TestAppContext,
        row_width: f32,
        title_width: f32,
        branch_width: f32,
    ) -> (f32, f32) {
        use gpui::{AvailableSpace, point, size};

        let cx = cx.add_empty_window();
        cx.draw(
            point(px(0.), px(0.)),
            size(
                AvailableSpace::Definite(px(row_width)),
                AvailableSpace::Definite(px(SIDEBAR_ROW_LINE_HEIGHT)),
            ),
            |_, _| {
                div()
                    .flex()
                    .flex_row()
                    .w(px(row_width))
                    .child(sidebar_title_with_trailing(
                        div()
                            .flex_initial()
                            .min_w_0()
                            .debug_selector(|| "title".into())
                            .child(div().flex_none().w(px(title_width)).h(px(10.))),
                        Some(
                            div()
                                .flex_initial()
                                .min_w_0()
                                .debug_selector(|| "branch".into())
                                .child(div().flex_none().w(px(branch_width)).h(px(10.))),
                        ),
                        SIDEBAR_BRANCH_GAP,
                    ))
            },
        );
        let mut width = |selector: &'static str| {
            cx.debug_bounds(selector)
                .map(|bounds| bounds.size.width.as_f32())
                .unwrap_or_default()
        };
        (width("title"), width("branch"))
    }

    #[gpui::test]
    fn a_long_title_gives_way_so_the_branch_stays_whole(cx: &mut gpui::TestAppContext) {
        let (title, branch) = title_and_branch_widths(cx, 240., 400., 50.);
        assert_eq!(branch, 50.);
        assert_eq!(title, 240. - 50. - SIDEBAR_BRANCH_GAP);
    }

    #[gpui::test]
    fn a_long_branch_stops_at_its_share_so_the_title_stays_readable(cx: &mut gpui::TestAppContext) {
        let (title, branch) = title_and_branch_widths(cx, 240., 400., 400.);
        assert_eq!(branch, 240. * SIDEBAR_TRAILING_MAX_SHARE);
        assert_eq!(title, 240. - branch - SIDEBAR_BRANCH_GAP);
    }

    #[gpui::test]
    fn a_short_title_and_branch_keep_their_natural_widths(cx: &mut gpui::TestAppContext) {
        let (title, branch) = title_and_branch_widths(cx, 240., 80., 40.);
        assert_eq!((title, branch), (80., 40.));
    }

    #[gpui::test]
    fn a_branch_longer_than_its_short_title_stays_whole_when_the_row_has_room(
        cx: &mut gpui::TestAppContext,
    ) {
        let (title, branch) = title_and_branch_widths(cx, 240., 20., 60.);
        assert_eq!((title, branch), (20., 60.));
    }

    #[gpui::test]
    fn a_long_branch_takes_the_room_a_short_title_leaves(cx: &mut gpui::TestAppContext) {
        let (title, branch) = title_and_branch_widths(cx, 240., 55., 400.);
        assert_eq!(title, 55.);
        assert_eq!(branch, 240. - 55. - SIDEBAR_BRANCH_GAP);
    }

    #[test]
    fn a_line_one_snapped_pixel_short_of_its_content_truncates_nothing() {
        let (title, branch) = title_line_widths(px(85.2), px(20.), Some(px(60.)), px(6.));
        assert_eq!((title, branch), (px(20.), Some(px(60.))));
        assert_eq!(
            title_line_widths(px(79.5), px(80.), None, px(6.)),
            (px(80.), None)
        );
    }
}
