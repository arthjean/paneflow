use crate::app::sidebar::view::SidebarView;
use crate::*;

pub(crate) const PRIMARY_SIDEBAR_MIN_ANIMATION_DELTA: f32 = 0.5;

#[derive(Clone, Copy)]
pub(crate) struct SidebarWidthAnimation {
    pub(crate) from_width: f32,
    pub(crate) to_width: f32,
    pub(crate) started_at: std::time::Instant,
}

#[cfg(debug_assertions)]
fn scroll_input_recorder() -> Option<gpui::AnyElement> {
    crate::scroll_probe::inputs_enabled()
        .then(|| crate::scroll_probe::input_recorder_layer().into_any_element())
}

#[cfg(not(debug_assertions))]
fn scroll_input_recorder() -> Option<gpui::AnyElement> {
    None
}

impl SidebarWidthAnimation {
    pub(crate) fn width_at(self, now: std::time::Instant) -> f32 {
        let duration = crate::app::sidebar::SIDEBAR_MOTION;
        let progress = (now.duration_since(self.started_at).as_secs_f32() / duration.as_secs_f32())
            .clamp(0., 1.);
        let eased = 1. - (1. - progress).powi(3);
        self.from_width + (self.to_width - self.from_width) * eased
    }

    pub(crate) fn finishes_at(self) -> std::time::Instant {
        self.started_at + crate::app::sidebar::SIDEBAR_MOTION
    }

    pub(crate) fn is_finished(self, now: std::time::Instant) -> bool {
        now.duration_since(self.started_at) >= crate::app::sidebar::SIDEBAR_MOTION
    }
}

impl PaneFlowApp {
    fn render_window_controls_card(
        &mut self,
        backdrop: crate::window_chrome::veil::Backdrop,
        rounded_window_corners: gpui::Corners<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use crate::app::constants::ROUNDED_TITLE_ROW_HEIGHT;
        let ui = crate::theme::active_palette();
        let card = crate::window_chrome::title_bar::ControlsCard {
            background: backdrop.terminal_card(crate::theme::active_palette().background),
            border: ui.divider_color,
            top_right_radius: crate::window_chrome::title_band::trailing_strip_top_right_radius(
                rounded_window_corners,
            ),
        };
        let height = px(ROUNDED_TITLE_ROW_HEIGHT);
        let trailing = self.title_bar.update(cx, |title_bar, cx| {
            title_bar.render_trailing_sized(height, Some(card), window, cx)
        });
        div()
            .id("window-controls-row")
            .absolute()
            .top_0()
            .right_0()
            .h(height)
            .flex()
            .flex_row()
            .occlude()
            .child(trailing)
            .into_any_element()
    }

    fn sidebar_view(&mut self, cx: &mut Context<Self>) -> Entity<SidebarView> {
        if let Some(view) = &self.sidebar_view {
            return view.clone();
        }
        let app = cx.entity();
        let view = cx.new(|cx| SidebarView::new(&app, cx));
        self.sidebar_view = Some(view.clone());
        view
    }

    fn primary_sidebar_expanded_width(&self) -> f32 {
        if self.settings_section.is_some() {
            crate::settings::chrome::SETTINGS_NAV_WIDTH
        } else {
            self.sidebar_width()
        }
    }

    fn primary_sidebar_width_at(&self, now: std::time::Instant) -> f32 {
        if self.settings_section.is_some() {
            return crate::settings::chrome::SETTINGS_NAV_WIDTH;
        }
        if let Some(animation) = self.primary_sidebar_animation {
            animation.width_at(now)
        } else if self.primary_sidebar_visible() {
            self.primary_sidebar_expanded_width()
        } else {
            0.
        }
    }

    fn rendered_primary_sidebar_width(&mut self, window: &mut Window) -> f32 {
        if self.settings_section.is_some() {
            self.primary_sidebar_animation = None;
            return crate::settings::chrome::SETTINGS_NAV_WIDTH;
        }

        let now = std::time::Instant::now();
        if let Some(animation) = self.primary_sidebar_animation {
            if animation.is_finished(now) {
                self.primary_sidebar_animation = None;
                animation.to_width
            } else {
                window.request_animation_frame();
                animation.width_at(now)
            }
        } else if self.primary_sidebar_visible() {
            self.primary_sidebar_expanded_width()
        } else {
            0.
        }
    }

    fn rendered_pane_density(&mut self, window: &mut Window) -> crate::layout::PaneDensity {
        let target = if self.flush_shell() {
            crate::layout::PaneDensity::COMPACT
        } else {
            crate::layout::PaneDensity::from_config(&self.cached_config)
        };
        let now = std::time::Instant::now();
        if let Some(previous) = self.density_target
            && previous != target
        {
            let from = self
                .density_animation
                .map_or(previous.comfort(), |animation| animation.width_at(now));
            self.density_animation =
                (!crate::ui_primitives::reduce_motion()).then_some(SidebarWidthAnimation {
                    from_width: from,
                    to_width: target.comfort(),
                    started_at: now,
                });
        }
        self.density_target = Some(target);
        match self.density_animation {
            Some(animation)
                if !animation.is_finished(now) && !crate::ui_primitives::reduce_motion() =>
            {
                window.request_animation_frame();
                crate::layout::PaneDensity::blended(animation.width_at(now))
            }
            _ => {
                self.density_animation = None;
                target
            }
        }
    }

    pub(crate) fn toggle_primary_sidebar(&mut self, cx: &mut Context<Self>) {
        if self.primary_sidebar_visible() {
            self.commit_rename(cx);
        }
        let from_width = self.primary_sidebar_width_at(std::time::Instant::now());
        if self.settings_section.is_some() {
            self.close_settings(cx);
        }
        let collapse = self.primary_sidebar_visible();
        self.sidebar_resize.set_collapsed(collapse);
        self.reveal_primary_sidebar_from(from_width);
        self.save_primary_sidebar(cx);
        cx.notify();
    }

    pub(crate) fn reveal_primary_sidebar_from(&mut self, from_width: f32) {
        let to_width = if self.primary_sidebar_visible() {
            self.primary_sidebar_expanded_width()
        } else {
            0.
        };
        self.primary_sidebar_animation = (!crate::ui_primitives::reduce_motion()
            && (from_width - to_width).abs() > PRIMARY_SIDEBAR_MIN_ANIMATION_DELTA)
            .then_some(SidebarWidthAnimation {
                from_width,
                to_width,
                started_at: std::time::Instant::now(),
            });
    }

    fn menu_bar_actions(content: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        content
            .on_action(cx.listener(Self::handle_new_workspace))
            .on_action(cx.listener(Self::handle_close_workspace))
            .on_action(cx.listener(Self::handle_next_workspace))
            .on_action(cx.listener(|this: &mut Self, _: &Quit, _window, cx| {
                this.request_quit(cx);
            }))
            .on_action(cx.listener(|this: &mut Self, _: &About, window, cx| {
                this.open_about_dialog(window, cx);
            }))
            .on_action(cx.listener(|_this: &mut Self, _: &Copy, _window, cx| {
                cx.dispatch_action(&TerminalCopy);
            }))
            .on_action(cx.listener(|_this: &mut Self, _: &Paste, _window, cx| {
                cx.dispatch_action(&TerminalPaste);
            }))
            .on_action(cx.listener(|_this: &mut Self, _: &SelectAll, _window, cx| {
                cx.dispatch_action(&TerminalSelectAll);
            }))
            .on_action(
                cx.listener(|this: &mut Self, _: &ShowSystemInfo, window, cx| {
                    this.open_system_info_dialog(window, cx);
                }),
            )
            .on_action(cx.listener(|this: &mut Self, _: &OpenHelp, _window, cx| {
                this.open_documentation(cx);
            }))
            .on_action(
                cx.listener(|this: &mut Self, _: &OpenSettings, window, cx| {
                    this.open_settings_window(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this: &mut Self, _: &CheckForUpdates, _window, cx| {
                    this.request_update_check(cx);
                }),
            )
    }
}

impl Render for PaneFlowApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::work_counters::count(&crate::work_counters::ROOT_RENDERS);
        startup_trace::on_app_render(window);
        self.lua_config.window = Some(window.window_handle());
        self.settle_key_modes(cx);
        self.status_alerts.badge.follow(window);
        self.sync_taskbar_badge(cx);
        let sidebar_view = self.sidebar_view(cx);
        self.watch_worker_boot(cx);
        crate::terminal::link_fallback::sync_workspace_roots(
            self.workspaces
                .iter()
                .map(|workspace| (workspace.id, std::path::PathBuf::from(&workspace.cwd))),
            cx,
        );
        let ui = crate::theme::active_palette();
        let theme = crate::theme::active_palette();
        let backdrop = if self.settings_section == Some(crate::SettingsSection::Agents) {
            crate::window_chrome::veil::Backdrop::THEMED
        } else {
            crate::window_chrome::frame_backdrop(&self.cached_config, window)
        };
        self.backdrop = backdrop;
        crate::window_chrome::veil::note_frame_backdrop(backdrop);
        #[cfg(target_os = "windows")]
        {
            let is_light = theme.background.l > 0.5;
            if self.windows_backdrop_light != Some(is_light) {
                crate::window_chrome::backdrop::sync_native_theme(window, is_light);
                self.windows_backdrop_light = Some(is_light);
            }
            let acrylic = backdrop.is_blended();
            if self.windows_backdrop_acrylic != Some(acrylic) {
                if crate::app::constants::windows_supports_system_backdrop() {
                    crate::window_chrome::backdrop::sync_system_backdrop(window, acrylic);
                }
                self.windows_backdrop_acrylic = Some(acrylic);
            }
        }
        #[cfg(target_os = "macos")]
        self.macos_appearance.sync(window, backdrop);
        let title_bar_h = crate::app::constants::title_bar_height(window.rem_size());
        let content_top = crate::app::constants::title_bar_content_top(window.rem_size());
        let content_frame = crate::window_chrome::csd::client_content_frame(
            crate::window_chrome::csd::decorations(window),
        );
        crate::window_chrome::csd::set_window_outline(crate::window_chrome::csd::window_outline(
            crate::window_chrome::csd::decorations(window),
        ));
        let content_left = f32::from(content_frame.left);
        let content_width =
            f32::from(window.viewport_size().width - content_frame.left - content_frame.right);
        let settings_open = self.settings_section.is_some();
        let sessions_sidebar_width = self.rendered_sessions_sidebar_width(window);
        let sessions_sidebar_mounted = self.agent_sessions.sessions_sidebar_open
            || self.agent_sessions.sessions_sidebar_animation.is_some();
        let sessions_sidebar_opacity = (sessions_sidebar_width
            / crate::app::sessions_sidebar::SESSIONS_SIDEBAR_WIDTH.max(1.))
        .clamp(0., 1.);
        let right_rail_width = if sessions_sidebar_mounted {
            sessions_sidebar_width
        } else {
            0.
        };
        let sidebar_ceiling = crate::app::sidebar::SidebarResize::ceiling_for(
            content_width,
            right_rail_width,
            self.main_panel_floor(),
        );
        if self.sidebar_resize.begin_frame(
            std::time::Instant::now(),
            sidebar_ceiling,
            !crate::ui_primitives::reduce_motion(),
        ) {
            window.request_animation_frame();
        }
        let terminal_surface_mounted = self
            .active_workspace()
            .is_some_and(|ws| ws.active_tab().has_panes());
        let is_window_active = window.is_window_active();
        let shell_color = if is_window_active {
            theme.title_bar_color
        } else {
            theme.title_bar_inactive_color
        };
        let app_backdrop_bg =
            crate::app::constants::cockpit_shell_background(shell_color, backdrop);
        let panel_bg = if settings_open {
            crate::settings::components::settings_page_color(ui, backdrop)
        } else {
            gpui::transparent_black()
        };
        let panel_corner_mask_bg =
            crate::app::constants::cockpit_backdrop_background(shell_color, backdrop);
        let flush_shell = self.flush_shell();
        let panel_inset = if flush_shell {
            0.
        } else {
            crate::app::constants::PANEL_INSET
        };
        let panel_radius = if flush_shell {
            px(0.)
        } else {
            crate::app::constants::PANEL_CORNER_RADIUS
        };
        let primary_sidebar_width = self.rendered_primary_sidebar_width(window);
        let title_bar_rail_width = self.primary_sidebar_expanded_width();
        let compact_rail_width = (!settings_open
            && self.primary_sidebar_visible()
            && crate::app::sidebar::sidebar_is_compact(self.sidebar_width()))
        .then(|| self.sidebar_width());
        let primary_sidebar_mounted = self.settings_section.is_some()
            || self.primary_sidebar_visible()
            || self.primary_sidebar_animation.is_some();
        let primary_sidebar_resizable =
            self.settings_section.is_none() && self.primary_sidebar_animation.is_none();
        let primary_sidebar_resize_dragging =
            primary_sidebar_resizable && self.sidebar_resize.dragging();
        let primary_sidebar_opacity = if self.settings_section.is_some() {
            1.
        } else {
            (primary_sidebar_width / self.primary_sidebar_expanded_width().max(1.)).clamp(0., 1.)
        };
        let panel_edge_share = 1. - primary_sidebar_opacity;
        let app_icon_share =
            if !settings_open && crate::app::sidebar::sidebar_is_compact(self.sidebar_width()) {
                0.
            } else {
                primary_sidebar_opacity
            };
        let leading_controls_h =
            title_bar_h - (title_bar_h - content_top) * primary_sidebar_opacity;
        #[cfg(target_os = "macos")]
        self.macos_traffic_lights.sync(window, leading_controls_h);
        let main_panel_left_inset = panel_inset * panel_edge_share;
        let density = self.rendered_pane_density(window);
        let pane_grid_left_gutter = density.outer_gutter_px() * panel_edge_share;
        let comfortable_right_gutter = if self.diff_dock_visible() {
            (crate::layout::PANE_GUTTER_PX + crate::app::constants::PANE_OUTER_GUTTER) / 2.
        } else {
            crate::app::constants::PANE_OUTER_GUTTER
        };
        let pane_grid_right_gutter = comfortable_right_gutter * density.comfort();
        let welcome_left_gutter = crate::app::constants::PANE_OUTER_GUTTER * panel_edge_share;
        let grid_edges = crate::layout::grid_edges(!self.diff_dock_beside_grid());
        let panes_in_title_band = !settings_open && terminal_surface_mounted;
        let rounded_panes_up = panes_in_title_band && !flush_shell;
        let settings_panel_up = settings_open && !flush_shell;
        let panel_in_title_band = panes_in_title_band || settings_panel_up;
        let panel_up = rounded_panes_up || settings_panel_up;
        let panel_top = if panel_up {
            px(panel_inset)
        } else {
            content_top
        };
        let pane_grid_top_gutter = if rounded_panes_up {
            crate::app::constants::PANE_OUTER_GUTTER
        } else {
            0.
        };
        let window_controls_card = !flush_shell && self.title_bar.read(cx).has_trailing(window);
        let rounded_window_corners = crate::window_chrome::csd::rounded_window_corners(
            crate::window_chrome::csd::decorations(window),
        );
        let flush_window_corners = crate::window_chrome::title_band::window_corners_under_the_panel(
            rounded_window_corners,
            crate::window_chrome::title_band::OpenWindowEdges {
                top: panel_in_title_band,
                left: primary_sidebar_width <= 0.,
                right: right_rail_width <= 0.,
            },
        );
        let flush_panel_radius = |at_window_corner: bool| {
            if flush_shell && at_window_corner {
                crate::app::constants::WINDOW_CORNER_RADIUS
                    - crate::app::constants::WINDOW_BORDER_SIZE
            } else {
                panel_radius
            }
        };
        let main_panel_corner_mask_bg = panel_corner_mask_bg;
        let main_panel_width = content_width
            - primary_sidebar_width
            - right_rail_width
            - main_panel_left_inset
            - panel_inset;
        #[cfg(target_os = "linux")]
        crate::window_chrome::linux_backdrop::sync_window_backdrop(
            window,
            backdrop.is_blended(),
            cx,
        );

        if let Some(page) = self.remote_hosts.render(window, cx) {
            self.sync_window_title(window, cx);
            #[cfg(any(target_os = "macos", test))]
            self.sync_native_menu(window, cx);
            let width = self.sidebar_width();
            self.title_bar.update(cx, |bar, _| {
                bar.workspace_name = None;
                bar.app_icon_share = app_icon_share;
                bar.sidebar_hidden_share = 0.;
                bar.panes_beside_menu = false;
                bar.diff_dock_open = Some(false);
            });
            let mut content = div()
                .relative()
                .size_full()
                .flex()
                .flex_col()
                .font_family("Geist")
                .child(
                    div()
                        .h(content_top)
                        .flex_none()
                        .child(self.title_bar.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .when(self.primary_sidebar_visible(), |row| {
                            row.child(SidebarView::faded_column(
                                sidebar_view.into(),
                                width,
                                width,
                                1.,
                                px(0.),
                            ))
                        })
                        .child(page),
                );
            if self.quit_dialog.is_some() {
                content = content.child(self.render_quit_dialog(window, cx));
            }
            if self.unsaved_dialog.is_some() {
                content = content.child(self.render_unsaved_dialog(window, cx));
            }
            content = content.children(self.render_set_aside_dialog(window, cx));
            if self.sidebar_selection.dialog_open() {
                content = content.child(self.render_selection_close_dialog(window, cx));
            }
            if let Some(menu) = self.detached_menu_shown() {
                content = content.child(self.render_detached_menu(menu, window, cx));
            }
            content = content.children(self.render_key_mode_badge(ui));
            if let Some(toast) = self.shown_toast(self.primary_sidebar_visible()) {
                content = content.child(self.render_toast(&toast, ui, cx));
            }
            let content = Self::menu_bar_actions(content, cx)
                .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                    this.window_touched = true;
                    this.handle_client_shortcut(event, window, cx);
                }))
                .capture_key_up(cx.listener(|this, event: &gpui::KeyUpEvent, _, cx| {
                    this.handle_client_key_up(event, cx);
                }));
            return crate::window_chrome::csd::client_side_window_shell(
                content,
                window,
                app_backdrop_bg,
                ui.divider_color,
            )
            .into_any_element();
        }
        self.settle_dock_restore_focus(window, cx);
        self.settle_diff_dock_picker_focus(window, cx);
        self.settle_layout_focus(window, cx);
        if std::mem::take(&mut self.user_moved_focus) {
            self.claim_the_focused_terminal(window, cx);
        }
        self.window_size = Some(window.bounds().size);
        if self.note_layout_focus(window, cx)
            && let Some(sidebar) = self.sidebar_view.clone()
        {
            sidebar.update(cx, |_, cx| cx.notify());
        }
        self.sync_window_title(window, cx);
        #[cfg(any(target_os = "macos", test))]
        self.sync_native_menu(window, cx);
        self.mark_viewed_records_seen(window.is_window_active(), cx);
        self.withdraw_viewed_toasts(cx);
        if std::mem::take(&mut self.pending_palette_focus) {
            if let Some(palette) = self.pane_palette.as_mut() {
                palette.restore_focus.capture_once(window, cx);
            }
            window.focus(&self.pane_palette_focus, cx);
        }
        if let Some(idx) = self.take_pane_palette_pending_launch() {
            self.pane_palette_launch(idx, window, cx);
        }
        let rename_focus = self.rename_input.read(cx).focus_handle.clone();
        let rename_live = self.renaming_tab.is_some();
        if rename_live != self.rename_focus_live {
            self.rename_focus_live = rename_live;
            if rename_live {
                window.focus(&rename_focus, cx);
            } else if rename_focus.is_focused(window)
                && let Some(ws) = self.active_workspace()
            {
                ws.focus_first(window, cx);
            }
        } else if rename_live && !rename_focus.is_focused(window) {
            self.commit_rename(cx);
            self.rename_focus_live = false;
        }
        self.prune_stale_split_palette(cx);
        self.ensure_pane_palette_for_empty_workspace(cx);
        if self.active_workspace().is_none()
            && self.settings_section.is_none()
            && window.focused(cx).is_none()
        {
            window.focus(&self.welcome_focus, cx);
        }
        let rearranged_grid = if self.settings_section.is_none() {
            let rearranged = self.rearranged_pane_grid(density, grid_edges, window, cx);
            let animated = self.animated_pane_grid(density, grid_edges, window, cx);
            rearranged.or(animated)
        } else {
            None
        };
        let pane_dragging = self.pane_drag_in_progress();
        let floating_windows = if self.settings_section.is_none() {
            self.render_floating_windows(window, cx)
        } else {
            Vec::new()
        };
        let main_content = if self.settings_section.is_some() {
            div()
                .flex()
                .flex_col()
                .size_full()
                .when(settings_panel_up, |page| {
                    page.child(div().flex_none().h(content_top - px(panel_inset)))
                })
                .child(self.render_settings_content_panel(window, cx))
                .into_any_element()
        } else if let Some(ws) = self.active_workspace() {
            if ws.active_tab().has_panes() {
                let root = ws.active_tab().root.as_ref();
                let app_weak = cx.weak_entity();
                let on_resize_end = std::rc::Rc::new(move |split: usize, cx: &mut App| {
                    let _ = app_weak.update(cx, |app, cx| app.divider_drag_ended(split, cx));
                });
                crate::layout::sync_unfocused_dim(&ws.active_tab().shown_panes(), window, cx);
                let split_palette = self
                    .pending_split_palette()
                    .filter(|(target, _)| root.is_some_and(|root| root.contains_leaf(target)));
                let palette_frame = if rearranged_grid.is_none()
                    && let Some(root) = root
                {
                    root.sync_card_frames(
                        density,
                        grid_edges,
                        split_palette
                            .as_ref()
                            .map(|(target, direction)| (target, *direction)),
                        cx,
                    )
                } else {
                    density.frame(grid_edges)
                };
                let outer = div()
                    .flex()
                    .size_full()
                    .pt(px(pane_grid_top_gutter))
                    .pl(px(pane_grid_left_gutter))
                    .pr(px(pane_grid_right_gutter))
                    .pb(px(density.outer_gutter_px()));
                let preview =
                    split_palette.map(|(target, direction)| crate::layout::SplitPreview {
                        target,
                        direction,
                        element: std::cell::RefCell::new(Some(
                            self.render_pane_palette(palette_frame, cx),
                        )),
                    });
                let grid = match (rearranged_grid, root) {
                    (Some(grid), _) => grid,
                    (None, None) => div().size_full().into_any_element(),
                    (None, Some(root)) => root.render_with_preview(
                        window,
                        cx,
                        Some(on_resize_end),
                        preview.as_ref(),
                        density,
                    ),
                };
                outer
                    .child(crate::app::pane_rearrange::pane_grid_frame(
                        grid,
                        density,
                        pane_dragging,
                        self.pane_grid_bounds.clone(),
                        floating_windows,
                        cx,
                    ))
                    .into_any_element()
            } else if self
                .pane_palette
                .as_ref()
                .is_some_and(|palette| palette.ws_id == ws.id)
            {
                div()
                    .flex()
                    .size_full()
                    .pt(px(pane_grid_top_gutter))
                    .pl(px(pane_grid_left_gutter))
                    .pr(px(pane_grid_right_gutter))
                    .pb(px(density.outer_gutter_px()))
                    .child(self.render_pane_palette(density.frame(grid_edges), cx))
                    .into_any_element()
            } else {
                div().size_full().into_any_element()
            }
        } else {
            div()
                .flex()
                .size_full()
                .pl(px(welcome_left_gutter))
                .pr(px(comfortable_right_gutter))
                .pb(px(crate::app::constants::PANE_OUTER_GUTTER))
                .child(self.render_welcome(cx))
                .into_any_element()
        };
        let (brand_extent, trailing_origin, trailing_origin_in_window) = {
            let title_bar = self.title_bar.read(cx);
            (
                compact_rail_width.map_or_else(
                    || title_bar.brand_extent.get() - content_left,
                    |rail| crate::window_chrome::title_bar::compact_menu_extent(rail, window),
                ),
                title_bar.trailing_origin.get() - content_left,
                title_bar.trailing_origin.get(),
            )
        };
        let trailing_controls_left = if trailing_origin_in_window > 0. && window_controls_card {
            trailing_origin_in_window + f32::from(crate::app::constants::TITLE_BAR_EDGE_INSET)
        } else {
            trailing_origin_in_window
        };
        let dock_header_trailing_inset = if rounded_panes_up && window_controls_card {
            let (dock_bar_right, _) = self.diff_dock.tab_bar_edges.get();
            if dock_bar_right > 0. {
                crate::window_chrome::title_band::actions_trailing_inset(
                    trailing_controls_left,
                    dock_bar_right,
                    crate::app::diff_dock::DOCK_ACTION_SIZE,
                    crate::app::diff_dock::DOCK_ACTION_GAP,
                )
            } else {
                2. + crate::window_chrome::title_band::trailing_inset(
                    trailing_origin,
                    content_width - right_rail_width,
                )
            }
        } else {
            0.
        };
        let dock_top = if flush_shell && panes_in_title_band {
            title_bar_h
        } else if rounded_panes_up {
            px(pane_grid_top_gutter)
        } else {
            px(0.)
        };
        let dock_toolbar_clearance = if rounded_panes_up && window_controls_card {
            let (_, dock_bar_bottom) = self.diff_dock.tab_bar_edges.get();
            if dock_bar_bottom > 0. {
                (f32::from(title_bar_h) - dock_bar_bottom).max(0.)
            } else {
                0.
            }
        } else {
            0.
        };
        let main_content = self.wrap_cli_diff_dock(
            main_content,
            crate::app::cli_diff_dock::DockSlot {
                available_width: main_panel_width,
                left_gutter: pane_grid_left_gutter,
                top: dock_top,
                toolbar_clearance: dock_toolbar_clearance,
                header_trailing_inset: dock_header_trailing_inset,
            },
            density,
            window,
            cx,
        );
        let dock_zone_x = self
            .diff_dock
            .title_bar_zone_left
            .map(|left| primary_sidebar_width + main_panel_left_inset + left);
        let title_band = (flush_shell || rounded_panes_up).then(|| {
            crate::window_chrome::title_band::TitleBand {
                height: flush_shell.then_some(f32::from(title_bar_h)),
                leading_inset: crate::window_chrome::title_band::leading_inset(
                    brand_extent,
                    primary_sidebar_width
                        + main_panel_left_inset
                        + pane_grid_left_gutter
                        + crate::pane_group::unified_tab_bar_inset(),
                ),
                trailing_inset: if flush_shell || window_controls_card {
                    crate::window_chrome::title_band::band_trailing_inset(
                        trailing_origin,
                        content_width - right_rail_width,
                        dock_zone_x,
                    )
                } else {
                    0.
                },
                trailing_controls_left: if flush_shell || window_controls_card {
                    trailing_controls_left
                } else {
                    0.
                },
                window_corners: flush_window_corners,
            }
        });
        if crate::window_chrome::title_band::set(title_band) {
            cx.refresh_windows();
        }
        let ws_name = if self.settings_section.is_some() || rounded_panes_up {
            None
        } else {
            self.active_workspace().map(|ws| ws.title.clone())
        };
        let update_pill = self.update_pill();
        let diff_dock_toggle = self
            .diff_dock_toggle_available()
            .then_some(self.diff_dock.open);
        self.title_bar.update(cx, |tb, _| {
            tb.workspace_name = ws_name;
            tb.app_icon_share = app_icon_share;
            tb.sidebar_hidden_share = panel_edge_share;
            tb.panes_beside_menu = panes_in_title_band;
            tb.diff_dock_open = diff_dock_toggle;
            tb.left_rail_width = title_bar_rail_width;
            tb.compact_rail_width = compact_rail_width;
            tb.main_menu_open =
                self.title_bar_menu_open.is_some() || self.title_bar_customize_menu.is_some();
            tb.update_pill = update_pill;
            tb.cockpit = true;
            tb.cockpit_material_active = backdrop.is_blended();
            tb.detached = true;
        });

        let mut app_content = Self::menu_bar_actions(div(), cx)
            .font_family("Geist")
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .cursor(CursorStyle::Arrow)
            .on_action(cx.listener(|this, _: &FontSizeIncrease, _, cx| {
                if let Some(terminal) = this.focused_terminal(cx) {
                    terminal.update(cx, |view, cx| view.font_zoom_step(1., cx));
                }
            }))
            .on_action(cx.listener(|this, _: &FontSizeDecrease, _, cx| {
                if let Some(terminal) = this.focused_terminal(cx) {
                    terminal.update(cx, |view, cx| view.font_zoom_step(-1., cx));
                }
            }))
            .on_action(cx.listener(|this, _: &FontSizeReset, _, cx| {
                if let Some(terminal) = this.focused_terminal(cx) {
                    terminal.update(cx, |view, cx| view.font_zoom_reset(cx));
                }
            }))
            .on_action(cx.listener(Self::handle_split_h))
            .on_action(cx.listener(Self::handle_split_v))
            .on_action(cx.listener(Self::handle_fork_conversation))
            .on_action(cx.listener(Self::handle_close_pane))
            .on_action(cx.listener(Self::handle_stop_session))
            .on_action(cx.listener(Self::handle_new_tab))
            .on_action(cx.listener(Self::handle_close_tab))
            .on_action(cx.listener(Self::handle_next_tab))
            .on_action(cx.listener(Self::handle_previous_tab))
            .on_action(cx.listener(Self::handle_focus_left))
            .on_action(cx.listener(Self::handle_focus_right))
            .on_action(cx.listener(Self::handle_focus_up))
            .on_action(cx.listener(Self::handle_focus_down))
            .on_action(cx.listener(Self::handle_focus_next_pane))
            .on_action(cx.listener(Self::handle_focus_previous_pane))
            .on_action(cx.listener(Self::handle_focus_back))
            .on_action(cx.listener(Self::handle_focus_forward))
            .on_action(cx.listener(Self::handle_jump_next_waiting))
            .on_action(cx.listener(Self::handle_copy_workspace_path))
            .on_action(cx.listener(Self::handle_reveal_workspace_in_file_manager))
            .on_action(cx.listener(Self::handle_open_workspace_in_zed))
            .on_action(cx.listener(Self::handle_open_workspace_in_cursor))
            .on_action(cx.listener(Self::handle_open_workspace_in_vscode))
            .on_action(cx.listener(Self::handle_open_workspace_in_webstorm))
            .on_action(cx.listener(|this: &mut Self, _: &NextSpace, window, cx| {
                this.cycle_space(true, window, cx);
            }))
            .on_action(
                cx.listener(|this: &mut Self, _: &PreviousSpace, window, cx| {
                    this.cycle_space(false, window, cx);
                }),
            )
            .on_action(cx.listener(|this: &mut Self, _: &NewSpace, window, cx| {
                this.new_space_in_settings(window, cx);
            }))
            .on_action(
                cx.listener(|this: &mut Self, _: &MoveWorkspaceToSpace, window, cx| {
                    this.open_move_workspace_to_space_palette(window, cx);
                }),
            )
            .on_action(cx.listener(Self::handle_toggle_zoom))
            .on_action(cx.listener(Self::handle_toggle_floating_pane))
            .on_action(cx.listener(Self::handle_new_floating_pane))
            .on_action(cx.listener(Self::handle_minimize_floating_window))
            .on_action(cx.listener(Self::handle_minimize_floating_windows))
            .on_action(cx.listener(Self::handle_layout_even_h))
            .on_action(cx.listener(Self::handle_layout_even_v))
            .on_action(cx.listener(Self::handle_layout_main_v))
            .on_action(cx.listener(Self::handle_layout_tiled))
            .on_action(cx.listener(Self::handle_split_equalize))
            .on_action(cx.listener(Self::handle_undo_close_pane))
            .on_action(cx.listener(Self::handle_ws1))
            .on_action(cx.listener(Self::handle_ws2))
            .on_action(cx.listener(Self::handle_ws3))
            .on_action(cx.listener(Self::handle_ws4))
            .on_action(cx.listener(Self::handle_ws5))
            .on_action(cx.listener(Self::handle_ws6))
            .on_action(cx.listener(Self::handle_ws7))
            .on_action(cx.listener(Self::handle_ws8))
            .on_action(cx.listener(Self::handle_ws9))
            .on_action(cx.listener(Self::handle_start_self_update))
            .on_action(cx.listener(Self::handle_dismiss_update))
            .on_action(cx.listener(Self::handle_toggle_files_sidebar))
            .on_action(cx.listener(Self::handle_focus_workspaces_sidebar))
            .on_action(cx.listener(Self::handle_toggle_workspaces_sidebar))
            .on_action(cx.listener(Self::handle_toggle_diff_dock))
            .on_action(cx.listener(Self::handle_toggle_diff_dock_maximize))
            .on_action(cx.listener(Self::handle_open_command_palette))
            .on_action(cx.listener(Self::handle_open_terminal_host_picker))
            .on_action(cx.listener(Self::handle_clone_repository))
            .on_action(cx.listener(Self::handle_diff_new_file_tab))
            .on_action(cx.listener(Self::handle_open_file_finder))
            .on_action(cx.listener(Self::handle_diff_new_terminal_tab))
            .capture_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, window, cx| {
                this.window_touched = true;
                if cx.has_active_drag() && e.keystroke.key == "escape" {
                    this.cancel_sidebar_tab_drag(cx);
                    cx.stop_active_drag(window);
                    cx.stop_propagation();
                } else if e.keystroke.key == "escape" && this.cancel_floating_drag(cx) {
                    cx.stop_propagation();
                } else {
                    this.handle_client_shortcut(e, window, cx);
                }
            }))
            .capture_key_up(cx.listener(|this, event: &gpui::KeyUpEvent, _, cx| {
                this.handle_client_key_up(event, cx);
            }))
            .capture_any_mouse_down(
                cx.listener(|this, _e: &gpui::MouseDownEvent, _window, _cx| {
                    this.window_touched = true;
                    this.sidebar_tab_drag.forget_press();
                }),
            )
            .capture_any_mouse_up(cx.listener(|this, _e: &gpui::MouseUpEvent, window, cx| {
                this.release_sidebar_tab(window, cx);
            }))
            .on_mouse_move(|_e, _, cx| cx.stop_propagation())
            .children(scroll_input_recorder())
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .h(content_top)
                    .overflow_hidden()
                    .child(self.title_bar.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .overflow_hidden()
                    .relative()
                    .when(primary_sidebar_mounted, |row| {
                        if self.settings_section.is_some() {
                            return row.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .h_full()
                                    .w(px(primary_sidebar_width))
                                    .flex_shrink_0()
                                    .overflow_hidden()
                                    .pt(content_top)
                                    .child(self.render_settings_nav(window, cx))
                                    .into_any_element(),
                            );
                        }
                        row.child(SidebarView::faded_column(
                            sidebar_view.clone().into(),
                            self.sidebar_width(),
                            primary_sidebar_width,
                            primary_sidebar_opacity,
                            content_top,
                        ))
                    })
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .overflow_hidden()
                            .relative()
                            .flex()
                            .flex_col()
                            .when(!panel_in_title_band, |column| {
                                column.child(div().h(content_top).flex_none())
                            })
                            .child(
                                div()
                                    .debug_selector(|| "main-panel".into())
                                    .flex_1()
                                    .min_h_0()
                                    .relative()
                                    .flex()
                                    .flex_col()
                                    .overflow_hidden()
                                    .bg(panel_bg)
                                    .when(panel_up, |panel| panel.mt(px(panel_inset)))
                                    .ml(px(main_panel_left_inset))
                                    .mr(px(panel_inset))
                                    .mb(px(panel_inset))
                                    .rounded_tl(flush_panel_radius(flush_window_corners.top_left))
                                    .rounded_tr(flush_panel_radius(flush_window_corners.top_right))
                                    .rounded_br(flush_panel_radius(
                                        flush_window_corners.bottom_right,
                                    ))
                                    .rounded_bl(flush_panel_radius(
                                        flush_window_corners.bottom_left,
                                    ))
                                    .child(main_content),
                            )
                            .when(!flush_shell, |panel_shell| {
                                panel_shell
                                    .child(
                                        div()
                                            .absolute()
                                            .left(px(main_panel_left_inset))
                                            .top(panel_top)
                                            .size(panel_radius)
                                            .child(panel_corner_mask(
                                                PanelCorner::TopLeft,
                                                main_panel_corner_mask_bg,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .absolute()
                                            .right(px(panel_inset))
                                            .top(panel_top)
                                            .size(panel_radius)
                                            .child(panel_corner_mask(
                                                PanelCorner::TopRight,
                                                main_panel_corner_mask_bg,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .absolute()
                                            .left(px(main_panel_left_inset))
                                            .bottom(px(panel_inset))
                                            .size(panel_radius)
                                            .child(panel_corner_mask(
                                                PanelCorner::BottomLeft,
                                                main_panel_corner_mask_bg,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .absolute()
                                            .right(px(panel_inset))
                                            .bottom(px(panel_inset))
                                            .size(panel_radius)
                                            .child(panel_corner_mask(
                                                PanelCorner::BottomRight,
                                                main_panel_corner_mask_bg,
                                            )),
                                    )
                            }),
                    )
                    .when(sessions_sidebar_mounted, |row| {
                        row.child(
                            div()
                                .flex()
                                .flex_col()
                                .h_full()
                                .w(px(sessions_sidebar_width))
                                .flex_shrink_0()
                                .overflow_hidden()
                                .opacity(sessions_sidebar_opacity)
                                .pt(content_top)
                                .child(self.render_sessions_sidebar(cx))
                                .into_any_element(),
                        )
                    })
                    .when(primary_sidebar_resizable, |row| {
                        row.child(self.render_primary_sidebar_resize_handle(
                            primary_sidebar_width,
                            content_top,
                            cx,
                        ))
                    }),
            );

        if flush_shell {
            let zone_x = dock_zone_x;
            if !panes_in_title_band {
                let top_line_right = zone_x.unwrap_or(content_width - right_rail_width);
                app_content = app_content.child(
                    div()
                        .absolute()
                        .top(title_bar_h)
                        .left(px(primary_sidebar_width))
                        .w(px((top_line_right - primary_sidebar_width).max(0.)))
                        .h(px(1.))
                        .bg(ui.divider_color),
                );
            }
            if primary_sidebar_mounted {
                app_content = app_content.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px(primary_sidebar_width))
                        .w(px(1.))
                        .bg(ui.divider_color)
                        .opacity(primary_sidebar_opacity),
                );
            }
            if sessions_sidebar_mounted {
                app_content = app_content.child(
                    div()
                        .absolute()
                        .top(title_bar_h)
                        .bottom_0()
                        .right(px(sessions_sidebar_width))
                        .w(px(1.))
                        .bg(ui.divider_color)
                        .opacity(sessions_sidebar_opacity),
                );
            }
            if let Some(zone_x) = zone_x {
                let strip = self.render_diff_dock_title_strip(ui, cx);
                let trailing = self
                    .title_bar
                    .update(cx, |title_bar, cx| title_bar.render_trailing(window, cx));
                app_content = app_content.child(
                    div()
                        .absolute()
                        .top_0()
                        .left(px(zone_x))
                        .right_0()
                        .h(title_bar_h)
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_end()
                        .bg(self.diff_dock_card_background(ui))
                        .rounded_tr(
                            crate::window_chrome::title_band::trailing_strip_top_right_radius(
                                rounded_window_corners,
                            ),
                        )
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .bottom_0()
                                .w(px(1.))
                                .bg(ui.divider_color),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .pl(px(crate::window_chrome::title_band::leading_inset(
                                    brand_extent,
                                    zone_x,
                                )))
                                .children(strip),
                        )
                        .child(trailing),
                );
            } else {
                let trailing = self
                    .title_bar
                    .update(cx, |title_bar, cx| title_bar.render_trailing(window, cx));
                app_content = app_content.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .h(title_bar_h)
                        .flex()
                        .flex_row()
                        .items_center()
                        .child(trailing),
                );
            }
        } else if window_controls_card {
            app_content = app_content.child(self.render_window_controls_card(
                backdrop,
                rounded_window_corners,
                window,
                cx,
            ));
        }
        {
            let brand = self
                .title_bar
                .update(cx, |title_bar, cx| title_bar.render_brand(window, cx));
            app_content = app_content.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .h(leading_controls_h)
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(brand),
            );
        }

        if primary_sidebar_mounted && !settings_open {
            app_content = app_content.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px(primary_sidebar_width))
                    .h(leading_controls_h)
                    .pr(px(crate::app::constants::SIDEBAR_TITLE_ACTIONS_INSET))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .opacity(primary_sidebar_opacity)
                    .child(self.render_sidebar_title_actions(ui, cx)),
            );
        }

        if primary_sidebar_resize_dragging {
            app_content = app_content.child(self.render_primary_sidebar_resize_veil(cx));
        }

        if self.clone_job.is_some() {
            app_content = app_content.child(self.render_clone_bubble(window, cx));
        }
        app_content = app_content.children(self.render_key_mode_badge(ui));
        if let Some(toast) =
            self.shown_toast(self.primary_sidebar_visible() && self.settings_section.is_none())
        {
            app_content = app_content.child(self.render_toast(&toast, ui, cx));
        }

        if let Some(anchor) = self.title_bar_menu_open {
            app_content = app_content.child(self.render_title_bar_menu(anchor, window, cx));
        }
        if let Some(anchor) = self.title_bar_customize_menu {
            app_content =
                app_content.child(self.render_title_bar_customize_menu(anchor, window, cx));
        }

        if self.branch_prompt.is_some() {
            app_content = app_content.child(self.render_branch_prompt(cx));
        }
        if self.fleet_search.is_some() {
            if std::mem::take(&mut self.fleet_search_pending_focus) {
                if let Some(state) = self.fleet_search.as_mut() {
                    state.return_focus.capture_once(window, cx);
                }
                self.fleet_search_focus.focus(window, cx);
            }
            app_content = app_content.child(self.render_fleet_search(cx));
        }

        if self.clone_repo.is_some() {
            app_content = app_content.child(self.render_clone_repo(window, cx));
        }
        if self.command_palette_open {
            app_content = app_content.child(self.render_command_palette(window, cx));
        }
        self.show_next_prompt(window, cx);
        if self.prompts.shown.is_some() {
            app_content = app_content.child(self.render_prompt(window, cx));
        }
        if self.custom_buttons_modal.is_some() {
            app_content = app_content.child(self.render_custom_buttons_modal(cx));
        }

        let agent_dialog_shown = match self.settings_section {
            Some(crate::SettingsSection::Agents) => self.agent_dialog_is_open(),
            Some(crate::SettingsSection::Spaces) => self.agent_account_namer.is_some(),
            _ => false,
        };
        if agent_dialog_shown {
            app_content = app_content.child(self.render_agent_dialogs(cx));
        }

        if self.settings_section == Some(crate::SettingsSection::Shells)
            && self.shells_page.dialog.is_some()
        {
            app_content = app_content.child(self.render_shell_dialog(cx));
        }

        if self.about_dialog.is_some() {
            app_content = app_content.child(self.render_about_dialog(cx));
        }

        app_content = app_content.children(self.render_set_aside_dialog(window, cx));
        app_content = app_content.children(self.render_surface_creator(window, cx));

        if self.system_info_dialog.is_some() {
            app_content = app_content.child(self.render_system_info_dialog(cx));
        }

        if self.quit_dialog.is_some() {
            app_content = app_content.child(self.render_quit_dialog(window, cx));
        }

        if self.server_restart.is_some() {
            app_content = app_content.child(self.render_server_restart(window, cx));
        }

        if self.unsaved_dialog.is_some() {
            app_content = app_content.child(self.render_unsaved_dialog(window, cx));
        }

        if self.worktree_remove_dialog.is_some() {
            app_content = app_content.child(self.render_worktree_remove_dialog(window, cx));
        }

        if self.sidebar_selection.dialog_open() {
            app_content = app_content.child(self.render_selection_close_dialog(window, cx));
        }

        if let Some(position) = self.sidebar_selection.menu() {
            app_content =
                app_content.child(self.render_sidebar_selection_menu(position, window, cx));
        }

        if let Some(menu) = self.workspace_menu_open
            && menu.idx < self.workspaces.len()
        {
            app_content =
                app_content.child(self.render_workspace_context_menu(menu, ui, window, cx));
        }

        if let Some(menu) = self.tab_menu_open
            && menu.tab.resolve(&self.workspaces).is_some()
        {
            app_content = app_content.child(self.render_tab_context_menu(menu, ui, window, cx));
        }

        if let Some(menu) = self.detached_menu_shown() {
            app_content = app_content.child(self.render_detached_menu(menu, window, cx));
        }

        if self.pane_menu_open.as_ref().is_some_and(|menu| {
            menu.pane.upgrade().is_none_or(|pane| {
                !self
                    .workspaces
                    .iter()
                    .any(|ws| ws.any_pane(|leaf| *leaf == pane))
            })
        }) {
            self.pane_menu_open = None;
        }
        if let Some(menu) = self.pane_menu_open.clone() {
            app_content = app_content.child(self.render_pane_context_menu(menu, ui, window, cx));
        }

        if let Some(menu) = self.pane_buttons_menu_open {
            app_content = app_content.child(self.render_pane_buttons_menu(menu, window, cx));
        }

        if let Some(menu) = self.files_menu_open.clone() {
            app_content = app_content.child(self.render_files_context_menu(menu, ui, window, cx));
        }

        if let Some(offer) = self.comment_offer.clone() {
            app_content = app_content.child(self.render_comment_agent_menu(offer, window, cx));
        }

        if let Some(menu) = self.diff_dock.tab_menu
            && menu
                .target
                .is_none_or(|index| index < self.diff_dock.diff_tabs.len())
        {
            app_content = app_content.child(self.render_diff_tab_menu(menu, window, cx));
        }

        if let Some(menu) = self.diff_dock.crumb_menu.clone() {
            app_content = app_content.child(self.render_crumb_menu(&menu, window, cx));
        }

        if self.file_finder.is_some() {
            app_content = app_content.child(self.render_file_finder(window, cx));
        }

        let shell = crate::window_chrome::csd::client_side_window_shell(
            app_content,
            window,
            app_backdrop_bg,
            ui.divider_color,
        );
        startup_trace::on_app_render_built();
        shell.into_any_element()
    }
}
