use crate::ui_primitives::TooltipDelayExt;
use gpui::{
    AnyElement, ClickEvent, Context, FontWeight, Hsla, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Pixels, SharedString, Styled, Window, div, prelude::*, px, rgb,
    svg,
};

use crate::PaneFlowApp;
use crate::agent_sessions::{SessionAgent, SessionMeta, format_relative_time};
use crate::pane_drag::{DragPreview, SessionDrag};
use crate::ui_primitives::AccessibleControlExt as _;
use crate::ui_primitives::{AnimatedHoverExt, lerp_color};

pub(crate) const SESSIONS_SIDEBAR_WIDTH: f32 = 300.;
const ROW_HEIGHT: Pixels = px(30.);

impl PaneFlowApp {
    pub(crate) fn open_sessions_sidebar_for_pane(
        &mut self,
        pane: &gpui::Entity<crate::pane::Pane>,
        focus_window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let terminal = pane.read(cx).active_terminal_opt();
        let surface_id = terminal.as_ref().map(|tv| tv.read(cx).surface_id());
        let cwd_str = terminal.as_ref().and_then(|tv| {
            let view = tv.read(cx);
            view.terminal.current_cwd.clone().or_else(|| {
                view.terminal
                    .cwd_now()
                    .map(|p| p.to_string_lossy().into_owned())
            })
        });

        self.dismiss_transient_surfaces();

        self.set_sessions_sidebar_open(true, cx);
        self.agent_sessions.sessions_cwd = cwd_str.clone();
        self.agent_sessions.sessions_surface_id = surface_id;
        for sessions in &mut self.agent_sessions.sessions_by_agent {
            sessions.clear();
        }
        self.agent_sessions.sessions_omitted = [0; crate::agent_sessions::SESSION_AGENT_COUNT];
        self.agent_sessions.sessions_group_collapsed =
            [false; crate::agent_sessions::SESSION_AGENT_COUNT];
        self.agent_sessions.sessions_group_show_all =
            [false; crate::agent_sessions::SESSION_AGENT_COUNT];
        self.agent_sessions.sessions_scanning = [false; crate::agent_sessions::SESSION_AGENT_COUNT];
        self.agent_sessions.sessions_selected = 0;
        self.agent_sessions.sessions_scan_generation =
            self.agent_sessions.sessions_scan_generation.wrapping_add(1);
        let scan_generation = self.agent_sessions.sessions_scan_generation;
        let enabled_agents =
            crate::agent_sessions::enabled_session_agents_from_config(&self.cached_config);
        let space = self
            .workspaces
            .iter()
            .find(|workspace| workspace.any_pane(|candidate| candidate == pane))
            .and_then(|workspace| workspace.space.clone());
        let claude = crate::space_env::claude_paths(&self.cached_config, space.as_ref());
        self.agent_sessions.sessions_scroll = gpui::ScrollHandle::new();

        if let Some(window) = focus_window {
            self.agent_sessions.sessions_focus.focus(window, cx);
        }

        if let Some(cwd) = cwd_str {
            for agent in enabled_agents {
                self.spawn_sessions_scan(agent, cwd.clone(), claude.clone(), scan_generation, cx);
            }
        }
        cx.notify();
    }

    fn spawn_sessions_scan(
        &mut self,
        agent: SessionAgent,
        cwd: String,
        claude: Option<paneflow_agent_config::ClaudePaths>,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let idx = agent_index(agent);
        self.agent_sessions.sessions_scanning[idx] = true;
        if !claim_scan(
            &mut self.agent_sessions.sessions_in_flight[idx],
            &cwd,
            generation,
        ) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let scan_cwd = cwd.clone();
            let started = std::time::Instant::now();
            let (sessions, omitted) = smol::unblock(move || {
                crate::agent_sessions::read_sessions_for_cwd_with_omitted(
                    agent,
                    &scan_cwd,
                    claude.as_ref(),
                )
            })
            .await;
            let elapsed = started.elapsed();
            let retained = sessions.len();
            log::debug!(
                "agent sessions scan {:?} cwd={} retained={} omitted={} elapsed={:?}",
                agent,
                cwd,
                retained,
                omitted,
                elapsed
            );
            let _ = this.update(cx, |app, cx| {
                let Some(generation) =
                    finish_scan(&mut app.agent_sessions.sessions_in_flight[idx], &cwd)
                else {
                    return;
                };
                if should_apply_scan_result(
                    app.agent_sessions.sessions_sidebar_open,
                    app.agent_sessions.sessions_cwd.as_deref(),
                    &cwd,
                    app.agent_sessions.sessions_scan_generation,
                    generation,
                ) {
                    *app.sessions_for_mut(agent) = sessions;
                    app.agent_sessions.sessions_omitted[idx] = omitted;
                    app.agent_sessions.sessions_scanning[idx] = false;
                    app.clamp_sessions_selection();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn render_sessions_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let ui = crate::theme::active_palette();
        let theme = crate::theme::active_palette();
        div()
            .id("sessions-sidebar")
            .flex()
            .flex_col()
            .w(px(SESSIONS_SIDEBAR_WIDTH))
            .flex_shrink_0()
            .h_full()
            .track_focus(&self.agent_sessions.sessions_focus)
            .on_key_down(cx.listener(Self::handle_sessions_sidebar_key_down))
            .bg(crate::app::constants::cockpit_chrome_background(
                theme.title_bar_color,
                self.backdrop.is_blended(),
            ))
            .child(self.sessions_sidebar_header(ui, cx))
            .child(self.sessions_sidebar_body(ui, cx))
            .into_any_element()
    }

    fn sessions_sidebar_header(
        &self,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .h(px(46.))
            .flex_none()
            .px(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(2.))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .overflow_x_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ui.text_color)
                            .child("Agent sessions"),
                    )
                    .when_some(self.agent_sessions.sessions_cwd.as_deref(), |d, cwd| {
                        d.child(
                            div()
                                .id("sessions-sidebar-cwd")
                                .overflow_x_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(10.))
                                .text_color(ui.text_muted_color)
                                .delayed_tooltip(crate::ui_primitives::text_tooltip(
                                    cwd.to_string(),
                                ))
                                .child(compact_cwd_label(cwd)),
                        )
                    }),
            )
            .child(
                div()
                    .id("sessions-sidebar-close")
                    .group("sessions-sidebar-close")
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .rounded(crate::ui_primitives::icon_button_radius(px(22.)))
                    .text_color(ui.text_muted_color)
                    .animated_hover(move |style, delta| {
                        let fill = crate::app::constants::icon_button_background();
                        style
                            .bg(lerp_color(fill.opacity(0.0), fill, delta))
                            .text_color(lerp_color(ui.text_muted_color, ui.text_color, delta));
                    })
                    .on_activate(cx.listener(|this, _: &ClickEvent, _window, cx| {
                        this.close_sessions_sidebar(cx);
                        cx.stop_propagation();
                    }))
                    .accessible_control(gpui::accesskit::Role::Button, "Close")
                    .child(
                        gpui::svg()
                            .path("icons/close.svg")
                            .size(px(12.))
                            .flex_none()
                            .text_color(ui.text_muted_color)
                            .group_hover("sessions-sidebar-close", move |style| {
                                style.text_color(ui.text_color)
                            }),
                    ),
            )
            .into_any_element()
    }

    fn sessions_sidebar_body(
        &self,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.agent_sessions.sessions_cwd.is_none() {
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .p(px(14.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(ui.text_muted_color)
                        .child("Could not detect the terminal's working directory."),
                )
                .into_any_element();
        }

        let enabled =
            crate::agent_sessions::enabled_session_agents_from_config(&self.cached_config);
        if enabled.is_empty() {
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .p(px(14.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(ui.text_muted_color)
                        .child("No agents enabled. Enable one in Settings → Agents."),
                )
                .into_any_element();
        }

        let mut body = div()
            .id("sessions-sidebar-body")
            .flex()
            .flex_col()
            .flex_1()
            .py(px(6.))
            .overflow_x_hidden()
            .overflow_y_scroll()
            .track_scroll(&self.agent_sessions.sessions_scroll);

        let selected = self.selected_session_target();
        let mut groups_rendered = 0usize;
        let mut scanning_any = false;
        for agent in enabled {
            let idx = agent_index(agent);
            let scanning = self.agent_sessions.sessions_scanning[idx];
            scanning_any |= scanning;
            if scanning || !self.sessions_for(agent).is_empty() {
                groups_rendered += 1;
                body = body.child(self.sessions_group(agent, ui, selected, cx));
            }
        }
        if groups_rendered == 0 {
            let message = if scanning_any {
                "Scanning sessions..."
            } else {
                "No sessions for this directory yet."
            };
            body = body.child(
                div()
                    .p(px(14.))
                    .text_size(px(12.))
                    .text_color(ui.text_muted_color)
                    .child(message),
            );
        }
        body.into_any_element()
    }

    fn sessions_group(
        &self,
        agent: SessionAgent,
        ui: crate::theme::ColorPalette,
        selected: Option<SessionNavTarget<'_>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let idx = agent_index(agent);
        let collapsed = self.agent_sessions.sessions_group_collapsed[idx];
        let show_all = self.agent_sessions.sessions_group_show_all[idx];
        let scanning = self.agent_sessions.sessions_scanning[idx];
        let sessions = self.sessions_for(agent);
        let omitted = self.sessions_omitted_for(agent);
        let chevron = if collapsed {
            "icons/chevron-right.svg"
        } else {
            "icons/chevron-down.svg"
        };

        let header = div()
            .id(SharedString::from(format!(
                "sessions-group-{}",
                agent_id_prefix(agent)
            )))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(14.))
            .pt(px(12.))
            .pb(px(4.))
            .on_activate(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.agent_sessions.sessions_focus.focus(window, cx);
                this.agent_sessions.sessions_group_collapsed[idx] =
                    !this.agent_sessions.sessions_group_collapsed[idx];
                this.clamp_sessions_selection();
                cx.notify();
            }))
            .child(agent_icon_element(agent, px(14.), ui))
            .child(
                div()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui.text_muted_color)
                    .child(agent_label(agent)),
            )
            .child(
                svg()
                    .size(px(12.))
                    .flex_none()
                    .path(chevron)
                    .text_color(ui.text_muted_color),
            );

        let mut group = div().flex().flex_col().child(header);

        if collapsed {
            return group.into_any_element();
        }

        if sessions.is_empty() {
            let msg: SharedString = if scanning {
                SharedString::from("Scanning\u{2026}")
            } else {
                empty_message(agent)
            };
            group = group.child(
                div()
                    .mx(px(14.))
                    .px(px(8.))
                    .py(px(6.))
                    .text_size(px(11.))
                    .text_color(ui.text_muted_color.opacity(0.8))
                    .child(msg),
            );
        } else {
            let (visible, remaining) = visible_window(sessions.len(), show_all, CAP);
            for session in sessions.iter().take(visible) {
                group = group.child(self.sessions_row(
                    session,
                    ui,
                    selected.is_some_and(|target| {
                        target.agent == agent && target.session_id == session.session_id
                    }),
                    cx,
                ));
            }
            if sessions.len() > CAP {
                let hover_background = crate::app::constants::sidebar_tab_hover_background();
                let label: SharedString = if show_all {
                    SharedString::from("Show less")
                } else {
                    format!("Show {remaining} more").into()
                };
                group = group.child(
                    div()
                        .id(SharedString::from(format!(
                            "{}-show-more",
                            agent_id_prefix(agent)
                        )))
                        .mx(px(6.))
                        .px(px(8.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ui.text_muted_color)
                        .animated_hover(move |style, delta| {
                            style
                                .bg(lerp_color(
                                    hover_background.opacity(0.0),
                                    hover_background,
                                    delta,
                                ))
                                .text_color(lerp_color(ui.text_muted_color, ui.text_color, delta));
                        })
                        .on_activate(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.agent_sessions.sessions_focus.focus(window, cx);
                            this.agent_sessions.sessions_group_show_all[idx] =
                                !this.agent_sessions.sessions_group_show_all[idx];
                            this.clamp_sessions_selection();
                            cx.notify();
                        }))
                        .child(label),
                );
            }
            if let Some(note) = hidden_sessions_note(omitted) {
                group = group.child(
                    div()
                        .mx(px(14.))
                        .px(px(8.))
                        .py(px(4.))
                        .text_size(px(10.))
                        .text_color(ui.text_muted_color.opacity(0.8))
                        .child(note),
                );
            }
        }

        group.into_any_element()
    }

    fn sessions_for(&self, agent: SessionAgent) -> &[SessionMeta] {
        &self.agent_sessions.sessions_by_agent[agent_index(agent)]
    }

    fn sessions_for_mut(&mut self, agent: SessionAgent) -> &mut Vec<SessionMeta> {
        &mut self.agent_sessions.sessions_by_agent[agent_index(agent)]
    }

    fn sessions_omitted_for(&self, agent: SessionAgent) -> usize {
        self.agent_sessions.sessions_omitted[agent_index(agent)]
    }

    fn sessions_row(
        &self,
        session: &SessionMeta,
        ui: crate::theme::ColorPalette,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let agent = session.agent;
        let session_id = session.session_id.clone();
        let row_id = SharedString::from(format!("{}-session-{session_id}", agent_id_prefix(agent)));
        let hover_background = crate::app::constants::sidebar_tab_hover_background();
        let resting_background = if selected {
            hover_background
        } else {
            hover_background.opacity(0.0)
        };
        let when = SharedString::from(format_relative_time(&session.timestamp));
        let title: SharedString = session
            .summary
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| short_session_id(&session_id))
            .into();

        let drag_payload = SessionDrag {
            agent,
            session_id: session_id.clone(),
            cwd: session.cwd.clone(),
            title: title.clone(),
            icon: SharedString::from(agent_icon_path(agent)),
        };

        div()
            .id(row_id)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .h(ROW_HEIGHT)
            .mx(px(8.))
            .my(px(1.))
            .px(px(8.))
            .rounded(px(6.))
            .on_drag(drag_payload, |drag, _offset, _window, cx| {
                cx.new(|_| DragPreview {
                    title: drag.title.clone(),
                    icon: drag.icon.clone(),
                })
            })
            .bg(resting_background)
            .animated_hover(move |style, delta| {
                style.bg(lerp_color(resting_background, hover_background, delta));
            })
            .on_activate(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.agent_sessions.sessions_focus.focus(window, cx);
                this.select_session_row(agent, &session_id);
                this.resume_session_from_sidebar(agent, &session_id, cx);
                cx.stop_propagation();
            }))
            .child(agent_icon_element(agent, px(13.), ui))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(ui.text_color)
                    .overflow_x_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(title),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(10.))
                    .text_color(ui.text_muted_color)
                    .child(when),
            )
            .into_any_element()
    }

    fn resume_session_from_sidebar(
        &mut self,
        agent: SessionAgent,
        session_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(command) = resume_command(agent, session_id, &self.cached_config) else {
            self.show_toast("Could not resume session - invalid session id", cx);
            return;
        };
        match self.send_command_to_sessions_surface(&command, cx) {
            ResumeSendResult::Sent => cx.notify(),
            ResumeSendResult::Missing => {
                self.show_toast("Could not resume session - target terminal is gone", cx);
            }
            ResumeSendResult::WrongCwd => {
                self.show_toast(
                    "Could not resume session - target terminal changed directory",
                    cx,
                );
            }
        }
    }

    fn send_command_to_sessions_surface(
        &self,
        command: &str,
        cx: &mut Context<Self>,
    ) -> ResumeSendResult {
        let Some(surface_id) = self.agent_sessions.sessions_surface_id else {
            return ResumeSendResult::Missing;
        };
        let Some(expected_cwd) = self.agent_sessions.sessions_cwd.as_deref() else {
            return ResumeSendResult::Missing;
        };
        let Some(loc) = self.locate_surface(surface_id) else {
            return ResumeSendResult::Missing;
        };
        let Some(terminal) = loc.pane.read(cx).active_terminal_opt().cloned() else {
            return ResumeSendResult::Missing;
        };
        let current_cwd = {
            let view = terminal.read(cx);
            view.terminal.current_cwd.clone().or_else(|| {
                view.terminal
                    .cwd_now()
                    .map(|p| p.to_string_lossy().into_owned())
            })
        };
        if !current_cwd
            .as_deref()
            .is_some_and(|cwd| crate::agent_sessions::cwd_matches(cwd, expected_cwd))
        {
            return ResumeSendResult::WrongCwd;
        }
        terminal.read(cx).send_command(command);
        terminal.update(cx, |view, _cx| view.declare_agent_from_command(command));
        ResumeSendResult::Sent
    }

    fn handle_sessions_sidebar_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let len = self.sessions_nav_len();
        match event.keystroke.key.as_str() {
            "escape" => self.close_sessions_sidebar(cx),
            "enter" | "space" if len > 0 => {
                let selected = self.agent_sessions.sessions_selected.min(len - 1);
                if let Some(target) = self.sessions_nav_target_at(selected) {
                    let agent = target.agent;
                    let session_id = target.session_id.to_string();
                    self.resume_session_from_sidebar(agent, &session_id, cx);
                }
            }
            "up" if len > 0 => {
                self.agent_sessions.sessions_selected = moved_session_selection(
                    self.agent_sessions.sessions_selected,
                    len,
                    SessionSelectionMove::Previous,
                );
                cx.notify();
            }
            "down" if len > 0 => {
                self.agent_sessions.sessions_selected = moved_session_selection(
                    self.agent_sessions.sessions_selected,
                    len,
                    SessionSelectionMove::Next,
                );
                cx.notify();
            }
            "home" if len > 0 => {
                self.agent_sessions.sessions_selected = moved_session_selection(
                    self.agent_sessions.sessions_selected,
                    len,
                    SessionSelectionMove::First,
                );
                cx.notify();
            }
            "end" if len > 0 => {
                self.agent_sessions.sessions_selected = moved_session_selection(
                    self.agent_sessions.sessions_selected,
                    len,
                    SessionSelectionMove::Last,
                );
                cx.notify();
            }
            _ => {}
        }
    }

    fn sessions_nav_len(&self) -> usize {
        let mut len = 0;
        for agent in crate::agent_sessions::enabled_session_agents_from_config(&self.cached_config)
        {
            let idx = agent_index(agent);
            if self.agent_sessions.sessions_group_collapsed[idx] {
                continue;
            }
            let sessions = self.sessions_for(agent);
            let (visible, _) = visible_window(
                sessions.len(),
                self.agent_sessions.sessions_group_show_all[idx],
                CAP,
            );
            len += visible;
        }
        len
    }

    fn sessions_nav_target_at(&self, index: usize) -> Option<SessionNavTarget<'_>> {
        let mut cursor = 0usize;
        for agent in crate::agent_sessions::enabled_session_agents_from_config(&self.cached_config)
        {
            let idx = agent_index(agent);
            if self.agent_sessions.sessions_group_collapsed[idx] {
                continue;
            }
            let sessions = self.sessions_for(agent);
            let (visible, _) = visible_window(
                sessions.len(),
                self.agent_sessions.sessions_group_show_all[idx],
                CAP,
            );
            if index < cursor + visible {
                let session = &sessions[index - cursor];
                return Some(SessionNavTarget {
                    agent,
                    session_id: &session.session_id,
                });
            }
            cursor += visible;
        }
        None
    }

    fn selected_session_target(&self) -> Option<SessionNavTarget<'_>> {
        let len = self.sessions_nav_len();
        if len == 0 {
            return None;
        }
        self.sessions_nav_target_at(self.agent_sessions.sessions_selected.min(len - 1))
    }

    fn select_session_row(&mut self, agent: SessionAgent, session_id: &str) {
        let mut cursor = 0usize;
        for row_agent in
            crate::agent_sessions::enabled_session_agents_from_config(&self.cached_config)
        {
            let idx = agent_index(row_agent);
            if self.agent_sessions.sessions_group_collapsed[idx] {
                continue;
            }
            let sessions = self.sessions_for(row_agent);
            let (visible, _) = visible_window(
                sessions.len(),
                self.agent_sessions.sessions_group_show_all[idx],
                CAP,
            );
            for session in sessions.iter().take(visible) {
                if row_agent == agent && session.session_id == session_id {
                    self.agent_sessions.sessions_selected = cursor;
                    return;
                }
                cursor += 1;
            }
        }
    }

    fn clamp_sessions_selection(&mut self) {
        let len = self.sessions_nav_len();
        if len == 0 {
            self.agent_sessions.sessions_selected = 0;
        } else if self.agent_sessions.sessions_selected >= len {
            self.agent_sessions.sessions_selected = len - 1;
        }
    }

    fn sessions_sidebar_width_at(&self, now: std::time::Instant) -> f32 {
        if let Some(animation) = self.agent_sessions.sessions_sidebar_animation {
            animation.width_at(now)
        } else if self.agent_sessions.sessions_sidebar_open {
            SESSIONS_SIDEBAR_WIDTH
        } else {
            0.
        }
    }

    pub(crate) fn rendered_sessions_sidebar_width(&mut self, window: &mut Window) -> f32 {
        let now = std::time::Instant::now();
        if let Some(animation) = self.agent_sessions.sessions_sidebar_animation {
            if animation.is_finished(now) {
                self.agent_sessions.sessions_sidebar_animation = None;
                if !self.agent_sessions.sessions_sidebar_open {
                    self.clear_sessions_sidebar_state();
                }
                animation.to_width
            } else {
                window.request_animation_frame();
                animation.width_at(now)
            }
        } else if self.agent_sessions.sessions_sidebar_open {
            SESSIONS_SIDEBAR_WIDTH
        } else {
            0.
        }
    }

    fn set_sessions_sidebar_open(&mut self, open: bool, cx: &mut Context<Self>) {
        let now = std::time::Instant::now();
        let from_width = self.sessions_sidebar_width_at(now);
        self.agent_sessions.sessions_sidebar_open = open;
        let to_width = if open { SESSIONS_SIDEBAR_WIDTH } else { 0. };

        self.agent_sessions.sessions_sidebar_animation =
            if (from_width - to_width).abs() > crate::PRIMARY_SIDEBAR_MIN_ANIMATION_DELTA {
                Some(crate::SidebarWidthAnimation {
                    from_width,
                    to_width,
                    started_at: now,
                })
            } else {
                None
            };

        if !open && self.agent_sessions.sessions_sidebar_animation.is_none() {
            self.clear_sessions_sidebar_state();
        }
        cx.notify();
    }

    fn clear_sessions_sidebar_state(&mut self) {
        for sessions in &mut self.agent_sessions.sessions_by_agent {
            sessions.clear();
        }
        self.agent_sessions.sessions_omitted = [0; crate::agent_sessions::SESSION_AGENT_COUNT];
        self.agent_sessions.sessions_cwd = None;
        self.agent_sessions.sessions_surface_id = None;
        self.agent_sessions.sessions_selected = 0;
        self.agent_sessions.sessions_group_collapsed =
            [false; crate::agent_sessions::SESSION_AGENT_COUNT];
        self.agent_sessions.sessions_group_show_all =
            [false; crate::agent_sessions::SESSION_AGENT_COUNT];
        self.agent_sessions.sessions_scanning = [false; crate::agent_sessions::SESSION_AGENT_COUNT];
    }

    pub(crate) fn close_sessions_sidebar(&mut self, cx: &mut Context<Self>) {
        self.agent_sessions.sessions_scan_generation =
            self.agent_sessions.sessions_scan_generation.wrapping_add(1);
        self.set_sessions_sidebar_open(false, cx);
    }
}

const CAP: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SessionNavTarget<'a> {
    agent: SessionAgent,
    session_id: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionSelectionMove {
    First,
    Last,
    Previous,
    Next,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResumeSendResult {
    Sent,
    Missing,
    WrongCwd,
}

fn moved_session_selection(current: usize, len: usize, movement: SessionSelectionMove) -> usize {
    if len == 0 {
        return 0;
    }
    match movement {
        SessionSelectionMove::First => 0,
        SessionSelectionMove::Last => len - 1,
        SessionSelectionMove::Previous => current.saturating_sub(1),
        SessionSelectionMove::Next => (current + 1).min(len - 1),
    }
}

fn should_apply_scan_result(
    sidebar_open: bool,
    current_cwd: Option<&str>,
    expected_cwd: &str,
    current_generation: u64,
    expected_generation: u64,
) -> bool {
    sidebar_open && current_cwd == Some(expected_cwd) && current_generation == expected_generation
}

fn claim_scan(in_flight: &mut Option<(String, u64)>, cwd: &str, generation: u64) -> bool {
    match in_flight {
        Some((running_cwd, running_generation)) if running_cwd == cwd => {
            *running_generation = generation;
            false
        }
        _ => {
            *in_flight = Some((cwd.to_string(), generation));
            true
        }
    }
}

fn finish_scan(in_flight: &mut Option<(String, u64)>, cwd: &str) -> Option<u64> {
    in_flight
        .take_if(|(running_cwd, _)| running_cwd == cwd)
        .map(|(_, generation)| generation)
}

pub(crate) fn agent_index(agent: SessionAgent) -> usize {
    agent.index()
}

fn visible_window(len: usize, show_all: bool, cap: usize) -> (usize, usize) {
    if show_all || len <= cap {
        (len, 0)
    } else {
        (cap, len - cap)
    }
}

fn hidden_sessions_note(omitted: usize) -> Option<SharedString> {
    (omitted > 0).then(|| older_sessions_hidden_label(omitted))
}

fn older_sessions_hidden_label(omitted: usize) -> SharedString {
    if omitted == 1 {
        SharedString::from("1 older session hidden")
    } else {
        format!("{omitted} older sessions hidden").into()
    }
}

fn compact_cwd_label(cwd: &str) -> SharedString {
    let trimmed = cwd.trim_end_matches(['/', '\\']);
    let label = trimmed
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(trimmed);
    if label.is_empty() {
        cwd.into()
    } else {
        label.into()
    }
}

fn empty_message(agent: SessionAgent) -> SharedString {
    format!("No {} sessions for this directory yet.", agent_label(agent)).into()
}

fn short_session_id(id: &str) -> String {
    id.split('-').next().unwrap_or(id).to_string()
}

fn agent_id_prefix(agent: SessionAgent) -> &'static str {
    agent.terminal_agent().tag()
}

fn agent_label(agent: SessionAgent) -> &'static str {
    agent.label()
}

fn agent_icon_path(agent: SessionAgent) -> &'static str {
    agent.icon_path()
}

fn agent_brand_color(agent: SessionAgent, ui: crate::theme::ColorPalette) -> Hsla {
    agent
        .terminal_agent()
        .accent()
        .map(|accent| rgb(accent).into())
        .unwrap_or(ui.text_color)
}

fn agent_icon_element(
    agent: SessionAgent,
    size: Pixels,
    ui: crate::theme::ColorPalette,
) -> AnyElement {
    crate::settings::components::render_logo(
        agent_icon_path(agent),
        agent.terminal_agent().icon_multicolor(),
        size,
        agent_brand_color(agent, ui),
    )
}

pub(crate) fn resume_command(
    agent: SessionAgent,
    session_id: &str,
    config: &paneflow_config::schema::PaneFlowConfig,
) -> Option<String> {
    crate::agent_resume::conversation_command(
        agent.terminal_agent(),
        crate::agent_resume::ConversationTemplate::Resume,
        session_id,
        config,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_index_is_stable() {
        for (idx, agent) in SessionAgent::all().enumerate() {
            assert_eq!(agent_index(agent), idx);
        }
    }

    #[test]
    fn resume_command_neutralizes_flag_shaped_session_id() {
        let cfg = paneflow_config::schema::PaneFlowConfig::default();
        for agent in SessionAgent::all() {
            assert_eq!(
                resume_command(agent, "--dangerously-skip-permissions", &cfg),
                None,
                "{agent:?}: a `--`-prefixed id must not build a command"
            );
            assert_eq!(resume_command(agent, "-x", &cfg), None);
            assert_eq!(resume_command(agent, "ses_x; rm -rf ~", &cfg), None);
            assert_eq!(resume_command(agent, "$(reboot)", &cfg), None);
        }
        for agent in SessionAgent::all() {
            assert!(resume_command(agent, valid_session_id(agent), &cfg).is_some());
        }
    }

    fn valid_session_id(agent: SessionAgent) -> &'static str {
        if agent.reader() == paneflow_agent_config::RuntimeSessionReader::OpenCode {
            "ses_1f80d49aeffeaKV4Lq4mc0c3cu"
        } else if agent.reader() == paneflow_agent_config::RuntimeSessionReader::Fx {
            "a-b_c1234567"
        } else if agent.reader() == paneflow_agent_config::RuntimeSessionReader::Goose {
            "20261211_3"
        } else {
            "019dc9ea-38d7-7372-9cc4-253ce944d41b"
        }
    }

    #[test]
    fn a_grok_sidebar_entry_with_a_title_shaped_id_types_nothing() {
        let cfg = paneflow_config::schema::PaneFlowConfig::default();
        let grok =
            crate::agent_sessions::session_agent_of(crate::agent_launcher::TerminalAgent::Grok);
        assert_eq!(resume_command(grok, "my-title", &cfg), None);
        assert_eq!(
            resume_command(grok, "01A256A2-DD66-7080-8100-6DB67B2217F8", &cfg),
            Some("grok --resume 01A256A2-DD66-7080-8100-6DB67B2217F8".to_string())
        );
    }

    #[test]
    fn resume_command_renders_expected_agent_commands() {
        let cfg = paneflow_config::schema::PaneFlowConfig::default();
        let id = "019dc9ea-38d7-7372-9cc4-253ce944d41b";
        let ses = "ses_1f80d49aeffeaKV4Lq4mc0c3cu";

        let cases = [
            (
                crate::agent_sessions::session_agent_of(
                    crate::agent_launcher::TerminalAgent::ClaudeCode,
                ),
                id,
                format!("claude --resume {id}"),
            ),
            (
                crate::agent_sessions::session_agent_of(
                    crate::agent_launcher::TerminalAgent::Codex,
                ),
                id,
                format!("codex -c check_for_update_on_startup=false resume {id}"),
            ),
            (
                crate::agent_sessions::session_agent_of(
                    crate::agent_launcher::TerminalAgent::Opencode,
                ),
                ses,
                format!("opencode --session {ses}"),
            ),
            (
                crate::agent_sessions::session_agent_of(crate::agent_launcher::TerminalAgent::Pi),
                id,
                format!("pi --session {id}"),
            ),
            (
                crate::agent_sessions::session_agent_of(crate::agent_launcher::TerminalAgent::Grok),
                id,
                format!("grok --resume {id}"),
            ),
            (
                crate::agent_sessions::session_agent_of(crate::agent_launcher::TerminalAgent::Vibe),
                id,
                format!("vibe --resume {id}"),
            ),
            (
                crate::agent_sessions::session_agent_of(
                    crate::agent_launcher::TerminalAgent::Gemini,
                ),
                id,
                format!("gemini --resume {id}"),
            ),
            (
                crate::agent_sessions::session_agent_of(
                    crate::agent_launcher::TerminalAgent::Goose,
                ),
                "20261211_3",
                "goose session --resume --session-id 20261211_3".to_string(),
            ),
            (
                crate::agent_sessions::session_agent_of(crate::agent_launcher::TerminalAgent::Fx),
                "a-b_c1234567",
                "fx --resume a-b_c1234567".to_string(),
            ),
        ];

        assert_eq!(
            cases.iter().map(|(agent, _, _)| *agent).collect::<Vec<_>>(),
            SessionAgent::all().collect::<Vec<_>>(),
            "the table written before the catalog migration covers every session agent"
        );
        for (agent, session_id, expected) in cases {
            assert_eq!(resume_command(agent, session_id, &cfg), Some(expected));
        }
    }

    #[test]
    fn resume_command_composes_claude_bypass_as_structured_args() {
        let cfg = paneflow_config::schema::PaneFlowConfig {
            claude_code_bypass_permissions: Some(true),
            ..Default::default()
        };
        let id = "019dc9ea-38d7-7372-9cc4-253ce944d41b";

        assert_eq!(
            resume_command(
                crate::agent_sessions::session_agent_of(
                    crate::agent_launcher::TerminalAgent::ClaudeCode
                ),
                id,
                &cfg
            ),
            Some(format!(
                "claude --resume {id} --permission-mode bypassPermissions"
            ))
        );
    }

    #[test]
    fn visible_window_empty() {
        assert_eq!(visible_window(0, false, CAP), (0, 0));
    }

    #[test]
    fn visible_window_at_cap_has_no_remainder() {
        assert_eq!(visible_window(5, false, CAP), (5, 0));
    }

    #[test]
    fn visible_window_over_cap_caps_and_reports_remainder() {
        assert_eq!(visible_window(6, false, CAP), (5, 1));
        assert_eq!(visible_window(100, false, CAP), (5, 95));
    }

    #[test]
    fn visible_window_show_all_reveals_everything() {
        assert_eq!(visible_window(6, true, CAP), (6, 0));
        assert_eq!(visible_window(100, true, CAP), (100, 0));
    }

    #[test]
    fn older_sessions_hidden_label_pluralizes() {
        assert_eq!(older_sessions_hidden_label(1), "1 older session hidden");
        assert_eq!(older_sessions_hidden_label(2), "2 older sessions hidden");
    }

    fn vibe_store_with_one_session(rejected_folder: bool) -> (tempfile::TempDir, String) {
        let vibe_home = tempfile::TempDir::new().unwrap();
        let workspace = vibe_home
            .path()
            .join("workspace")
            .to_string_lossy()
            .into_owned();
        let store = vibe_home
            .path()
            .join("logs")
            .join("session")
            .join("unified");
        let valid = store.join("valid");
        std::fs::create_dir_all(&valid).unwrap();
        let meta = serde_json::json!({
            "session_id": "5e6f7a8b-0000-4000-8000-000000000001",
            "environment": { "working_directory": workspace },
            "start_time": "2026-11-10T10:00:00.000000+00:00",
        });
        std::fs::write(valid.join("meta.json"), meta.to_string()).unwrap();
        std::fs::write(valid.join("CURRENT"), "{}").unwrap();
        if rejected_folder {
            let broken = store.join("broken");
            std::fs::create_dir_all(&broken).unwrap();
            std::fs::write(broken.join("meta.json"), "{ not json").unwrap();
            std::fs::write(broken.join("CURRENT"), "{}").unwrap();
        }
        (vibe_home, workspace)
    }

    fn vibe_section_note(vibe_home: &tempfile::TempDir, workspace: &str) -> Option<SharedString> {
        let (sessions, omitted) = crate::vibe_sessions::read_sessions_under(
            crate::agent_sessions::session_agent_of(crate::agent_launcher::TerminalAgent::Vibe),
            Some(vibe_home.path().as_os_str().to_owned()),
            None,
            workspace,
            crate::vibe_sessions::MAX_WALK_ENTRIES,
        );
        assert_eq!(sessions.len(), 1);
        hidden_sessions_note(omitted)
    }

    #[test]
    fn a_rejected_vibe_session_folder_is_counted_in_the_hidden_sessions_note() {
        let (vibe_home, workspace) = vibe_store_with_one_session(true);
        assert_eq!(
            vibe_section_note(&vibe_home, &workspace).as_deref(),
            Some("1 older session hidden")
        );
    }

    #[test]
    fn a_vibe_store_with_nothing_left_out_shows_no_hidden_sessions_note() {
        let (vibe_home, workspace) = vibe_store_with_one_session(false);
        assert_eq!(vibe_section_note(&vibe_home, &workspace), None);
    }

    #[test]
    fn reopening_on_the_same_cwd_adopts_the_scan_already_running() {
        let mut in_flight = None;
        assert!(claim_scan(&mut in_flight, "/repo", 1));
        assert!(
            !claim_scan(&mut in_flight, "/repo", 2),
            "a second open for the same agent and cwd starts no second scan"
        );
        let generation = finish_scan(&mut in_flight, "/repo").expect("the running scan");
        assert!(
            should_apply_scan_result(true, Some("/repo"), "/repo", 2, generation),
            "the adopted scan answers the newer open"
        );
        assert!(in_flight.is_none());

        assert!(claim_scan(&mut in_flight, "/repo", 3));
        assert!(claim_scan(&mut in_flight, "/other", 4));
        assert_eq!(
            finish_scan(&mut in_flight, "/repo"),
            None,
            "a scan for a cwd left behind never claims the newer one's slot"
        );
        assert_eq!(finish_scan(&mut in_flight, "/other"), Some(4));
    }

    #[test]
    fn scan_result_requires_matching_generation() {
        assert!(should_apply_scan_result(true, Some("/repo"), "/repo", 2, 2));
        assert!(
            !should_apply_scan_result(true, Some("/repo"), "/repo", 3, 2),
            "a stale same-cwd scan must not overwrite a newer open"
        );
        assert!(!should_apply_scan_result(
            false,
            Some("/repo"),
            "/repo",
            2,
            2
        ));
        assert!(!should_apply_scan_result(
            true,
            Some("/other"),
            "/repo",
            2,
            2
        ));
    }

    #[test]
    fn moved_session_selection_clamps_to_visible_rows() {
        assert_eq!(
            moved_session_selection(0, 3, SessionSelectionMove::Previous),
            0
        );
        assert_eq!(moved_session_selection(0, 3, SessionSelectionMove::Next), 1);
        assert_eq!(moved_session_selection(2, 3, SessionSelectionMove::Next), 2);
        assert_eq!(
            moved_session_selection(1, 3, SessionSelectionMove::First),
            0
        );
        assert_eq!(moved_session_selection(1, 3, SessionSelectionMove::Last), 2);
        assert_eq!(moved_session_selection(7, 0, SessionSelectionMove::Last), 0);
    }

    #[test]
    fn compact_cwd_label_uses_last_path_component() {
        assert_eq!(compact_cwd_label("/home/arthur/paneflow"), "paneflow");
        assert_eq!(compact_cwd_label("/home/arthur/paneflow/"), "paneflow");
        assert_eq!(compact_cwd_label(r"C:\dev\paneflow"), "paneflow");
        assert_eq!(compact_cwd_label("/"), "/");
    }
}
