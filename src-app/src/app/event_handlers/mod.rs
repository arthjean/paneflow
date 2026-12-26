use gpui::{App, AppContext, Context, Entity};
use paneflow_config::schema::TerminalSurfaceProfile;

use crate::app::close_policy::CloseTarget;
use crate::pane::PaneSurface;
use crate::pane_drag::DropEdge;
use crate::pane_group::{PaneEvent, PaneGroup};
use crate::terminal::{self, TerminalView};
use crate::window_chrome::title_bar;
use crate::{PaneFlowApp, ai_types};

mod cwd_tracking;
mod service_ports;
mod session_reaper;

pub(crate) use cwd_tracking::CwdProbeSequence;
use service_ports::merge_service_label;

impl PaneFlowApp {
    pub(crate) fn open_pane_in_new_workspace_tab(
        &mut self,
        ws_idx: usize,
        pane: Entity<PaneGroup>,
        cx: &mut Context<Self>,
    ) -> bool {
        let opened = self
            .open_tab_through_model(
                ws_idx,
                None,
                Some(crate::layout::LayoutTree::Leaf(pane)),
                None,
                false,
                cx,
            )
            .is_ok();
        if !opened {
            self.show_toast("Tab limit reached for this workspace", cx);
        }
        opened
    }

    pub(crate) fn handle_title_bar_event(
        &mut self,
        _title_bar: Entity<title_bar::TitleBar>,
        event: &title_bar::TitleBarEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            title_bar::TitleBarEvent::CloseRequested => {
                self.request_quit(cx);
            }
            title_bar::TitleBarEvent::ToggleDiffDock => {
                if self.remote_hosts.active() {
                    self.remote_hosts.notice(true);
                    cx.notify();
                } else {
                    self.toggle_diff_dock(cx);
                }
            }
            title_bar::TitleBarEvent::ToggleMainMenu { anchor, was_open } => {
                self.dismiss_transient_surfaces();
                self.title_bar_menu_open = (!was_open).then_some(*anchor);
                cx.notify();
            }
        }
    }

    pub(crate) fn new_surface_cwd(
        &self,
        pane: &Entity<PaneGroup>,
        ws_id: u64,
        cx: &Context<Self>,
    ) -> Option<std::path::PathBuf> {
        pane.read(cx)
            .active_terminal_opt()
            .and_then(|terminal| {
                let terminal = terminal.read(cx);
                terminal
                    .terminal
                    .current_cwd
                    .as_deref()
                    .filter(|cwd| !cwd.is_empty())
                    .map(std::path::PathBuf::from)
                    .or_else(|| terminal.terminal.cwd_now())
            })
            .or_else(|| {
                self.workspaces
                    .iter()
                    .find(|ws| ws.id == ws_id)
                    .map(|ws| std::path::PathBuf::from(&ws.cwd))
            })
    }

    pub(crate) fn handle_pane_event(
        &mut self,
        pane: Entity<PaneGroup>,
        event: &PaneEvent,
        cx: &mut Context<Self>,
    ) {
        if let PaneEvent::DropSurfaceMove {
            source_pane_id,
            surface_id,
            edge,
        } = event
        {
            self.move_surface_to_pane(pane, *source_pane_id, *surface_id, *edge, cx);
            return;
        }
        match event {
            PaneEvent::DropSurfaceMove { .. } => {}
            PaneEvent::DropSurfaceOnTab {
                source_pane_id,
                surface_id,
                index,
            } => {
                if pane.entity_id().as_u64() == *source_pane_id {
                    self.reorder_surface_through_model(&pane, *surface_id, *index, cx);
                } else {
                    self.move_surface_to_pane(pane, *source_pane_id, *surface_id, None, cx);
                }
            }
            PaneEvent::ToggleFloating => self.toggle_floating_pane(&pane, cx),
            PaneEvent::MinimizeLayer => self.minimize_layer_of(&pane, cx),
            PaneEvent::GrabHeader { position } => {
                self.grab_floating_header(&pane, *position, cx);
            }
            PaneEvent::OpenButtonsMenu { position } => {
                self.open_pane_buttons_menu(*position, cx);
            }
            PaneEvent::SurfacesChanged => cx.notify(),
            PaneEvent::ActiveSurfaceChanged => {
                self.select_surface_through_model(&pane, cx);
                cx.notify();
            }
            PaneEvent::CloseViewRequested(surface) => {
                let undoable_for_secs = self.undoable_at_the_server();
                self.close_surface_entity_through_model(*surface, undoable_for_secs, cx);
            }
            PaneEvent::CloseRequested => {
                self.request_close(CloseTarget::Pane(pane), None, cx);
            }
            PaneEvent::ToggleZoom => self.toggle_pane_zoom(&pane, cx),
            PaneEvent::CloseSurfaceRequested(terminal) => {
                self.request_close(
                    CloseTarget::Surface {
                        pane: pane.clone(),
                        terminal: terminal.clone(),
                    },
                    None,
                    cx,
                );
            }
            PaneEvent::NewTab => {
                let ws_id = pane.read(cx).workspace_id;
                if !pane.read(cx).can_add_surface() {
                    self.show_toast(
                        crate::layout::group_limit_message(crate::layout::limits().panes_per_group),
                        cx,
                    );
                    return;
                }
                let cwd = self.new_surface_cwd(&pane, ws_id, cx);
                let added = self.add_surface_through_model(
                    &pane,
                    None,
                    Box::new(move |_, ws_id, cx| {
                        crate::app::layout_bridge::subscribed_terminal(
                            cx.new(|cx| TerminalView::with_cwd(ws_id, cwd, None, cx)),
                            cx,
                        )
                    }),
                    cx,
                );
                if added.is_none() {
                    self.show_toast(
                        crate::layout::group_limit_message(crate::layout::limits().panes_per_group),
                        cx,
                    );
                }
            }
            PaneEvent::OpenNewTabMenu => {
                let ws_id = pane.read(cx).workspace_id;
                let Some(ws_idx) = self.workspaces.iter().position(|ws| ws.id == ws_id) else {
                    return;
                };
                let mut presets = self.new_tab_presets(ws_idx);
                presets.extend(self.catalog_presets());
                presets.extend(self.remote_terminal_presets());
                pane.update(cx, |pane, cx| pane.open_new_tab_menu(presets, cx));
            }
            PaneEvent::NewTabPreset(preset) => {
                if let Some(shell) = preset.admin_shell() {
                    let cwd = self.new_surface_cwd(&pane, pane.read(cx).workspace_id, cx);
                    self.open_admin_shell(shell.clone(), cwd, cx);
                    return;
                }
                let ws_id = pane.read(cx).workspace_id;
                if !pane.read(cx).can_add_surface() {
                    self.show_toast(
                        crate::layout::group_limit_message(crate::layout::limits().panes_per_group),
                        cx,
                    );
                    return;
                }
                if let crate::app::pane_palette::PresetSource::RemoteTerminal(host) = &preset.source
                {
                    if let Err(message) = self.open_terminal_in_pane_on(host, &pane, None, cx) {
                        self.show_toast(message, cx);
                    }
                    return;
                }
                if let crate::app::pane_palette::PresetSource::Catalog(choice) = &preset.source {
                    self.pick_surface(&choice.variant.variant, Some(&pane), cx);
                    return;
                }
                let crate::app::pane_palette::PresetLaunch {
                    profile,
                    command,
                    env,
                    shell,
                } = match self.launch_preset(preset) {
                    Ok(launch) => launch,
                    Err(message) => {
                        self.show_toast(message, cx);
                        return;
                    }
                };
                let cwd = self.new_surface_cwd(&pane, ws_id, cx);
                let added = self.add_surface_through_model(
                    &pane,
                    shell.clone(),
                    Box::new(move |_, ws_id, cx| {
                        let start = crate::terminal::view::SurfaceStart {
                            env,
                            shell,
                            ..Default::default()
                        };
                        let view = cx.new(|cx| {
                            TerminalView::with_cwd_env_and_profile(
                                ws_id, cwd, None, start, profile, cx,
                            )
                        });
                        crate::app::layout_bridge::subscribed_terminal(view, cx)
                    }),
                    cx,
                );
                let Some(PaneSurface::Terminal(terminal)) = added else {
                    self.show_toast(
                        crate::layout::group_limit_message(crate::layout::limits().panes_per_group),
                        cx,
                    );
                    return;
                };
                if let Some(command) = command.as_deref() {
                    terminal.read(cx).send_command(command);
                    terminal.update(cx, |view, _cx| view.declare_agent_from_command(command));
                }
            }
            PaneEvent::ToggleAgentSessions => {
                if self.agent_sessions.sessions_sidebar_open {
                    self.close_sessions_sidebar(cx);
                    return;
                }
                self.open_sessions_sidebar_for_pane(&pane, None, cx);
            }
            PaneEvent::OpenPaneMenu { position } => {
                self.dismiss_transient_surfaces();
                self.pane_menu_open = Some(crate::PaneContextMenu {
                    pane: pane.downgrade(),
                    position: *position,
                });
                cx.notify();
            }
            PaneEvent::DropSessionSplit {
                edge,
                agent,
                session_id,
                cwd,
            } => {
                let edge = *edge;
                let agent = *agent;
                let session_id = session_id.clone();
                let cwd = cwd.clone();
                let target = pane.clone();

                let Some((ws_idx, tab_idx)) =
                    self.workspaces.iter().enumerate().find_map(|(idx, ws)| {
                        ws.tab_index_containing_pane(&target).map(|t| (idx, t))
                    })
                else {
                    return;
                };

                if edge.is_some()
                    && self.workspaces[ws_idx]
                        .tabs()
                        .get(tab_idx)
                        .is_some_and(|tab| tab.is_zoomed())
                {
                    self.show_toast("Unzoom before splitting panes", cx);
                    return;
                }
                if edge.is_some()
                    && !self.workspaces[ws_idx]
                        .tabs()
                        .get(tab_idx)
                        .is_some_and(|tab| tab.can_add_pane())
                {
                    return;
                }

                let ws_id = self.workspaces[ws_idx].id;
                let cwd_path = (!cwd.is_empty()).then(|| std::path::PathBuf::from(&cwd));
                let term = cx.new(|cx| {
                    TerminalView::with_cwd_and_profile(
                        ws_id,
                        cwd_path,
                        None,
                        TerminalSurfaceProfile::Agent,
                        cx,
                    )
                });
                if let Some(resume) = crate::app::sessions_sidebar::resume_command(
                    agent,
                    &session_id,
                    &self.cached_config,
                ) {
                    term.read(cx).send_command(&resume);
                    term.update(cx, |view, _cx| {
                        view.declare_launched_agent(agent.terminal_agent())
                    });
                }

                match edge {
                    Some(edge) => {
                        let new_pane = self.create_pane(term, ws_id, cx);
                        if !self.split_with_pane_through_model(&target, edge, &new_pane, cx) {
                            return;
                        }
                    }
                    None => {
                        let new_pane = self.create_pane(term, ws_id, cx);
                        if !self.open_pane_in_new_workspace_tab(ws_idx, new_pane.clone(), cx) {
                            return;
                        }
                        self.pending_pane_focus = Some(new_pane);
                    }
                }
                cx.notify();
            }
            PaneEvent::Split(direction) => {
                if let Err(message) = self.split_pane_through_model(
                    &pane,
                    *direction,
                    TerminalSurfaceProfile::Normal,
                    crate::app::workspace_ops::SurfaceLaunch::default(),
                    cx,
                ) {
                    self.show_toast(message, cx);
                }
            }
        }
    }

    fn move_surface_to_pane(
        &mut self,
        target: Entity<PaneGroup>,
        source_id: u64,
        surface_id: u64,
        edge: Option<DropEdge>,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = crate::workspace::panes_across(&self.workspaces)
            .into_iter()
            .find(|p| p.entity_id().as_u64() == source_id)
        else {
            return;
        };
        let Some(surface) = source
            .read(cx)
            .surfaces()
            .find(|s| s.entity_id() == surface_id)
            .cloned()
        else {
            return;
        };
        let last = source.read(cx).panes().len() == 1;
        if source == target && (edge.is_none() || last) {
            return;
        }
        self.move_surface_through_model(&surface, &target, edge, cx);
    }

    fn close_surface_of_finished_program(
        &mut self,
        terminal: &Entity<TerminalView>,
        cx: &mut Context<Self>,
    ) {
        if !self.session_exit_pending
            && terminal
                .read(cx)
                .exit_closes_pane(self.layout.terminal_exit_policy(terminal.entity_id()))
        {
            self.close_surface_entity_through_model(terminal.entity_id(), 0, cx);
        }
    }

    pub(crate) fn handle_terminal_event(
        &mut self,
        terminal: Entity<TerminalView>,
        event: &terminal::TerminalEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            terminal::TerminalEvent::CwdChanged(new_cwd) => {
                self.handle_cwd_change(&terminal, new_cwd, cx);
                if self.terminal_names_a_row(&terminal, cx) {
                    cx.notify();
                }
            }
            terminal::TerminalEvent::TitleChanged => {
                if self.terminal_names_a_row(&terminal, cx) {
                    cx.notify();
                }
            }
            terminal::TerminalEvent::ServiceDetected(info) => {
                if let Some(ws_idx) = self.workspace_idx_for_terminal(&terminal, cx)
                    && self.speaks_for_its_port(ws_idx, &terminal, info.port, cx)
                {
                    let ws = &mut self.workspaces[ws_idx];
                    let mut terminal_info = info.clone();
                    terminal_info.is_frontend = false;
                    if merge_service_label(&mut ws.service_labels, terminal_info)
                        && self.settings_section.is_none()
                    {
                        cx.notify();
                    }
                }
            }
            terminal::TerminalEvent::SelectionCopied => {
                self.show_toast("Copied", cx);
            }
            terminal::TerminalEvent::Notice(message) => {
                self.push_toast(
                    message.clone(),
                    Vec::new(),
                    crate::app::constants::NOTICE_HOLD_MS,
                    cx,
                );
            }
            terminal::TerminalEvent::NoticeOver(message) => {
                self.withdraw_toast(message, cx);
            }
            terminal::TerminalEvent::OpenMarkdownPath(path) => {
                self.open_markdown_in_pane(&terminal, path.clone(), cx);
            }
            terminal::TerminalEvent::FontZoomChanged => {
                self.save_session(cx);
            }
            terminal::TerminalEvent::FleetSearchRequested { query } => {
                self.start_fleet_search(query.clone(), cx);
            }
            terminal::TerminalEvent::OpenCodePath {
                path,
                line,
                col,
                alternate,
                window,
            } => {
                self.follow_code_link(
                    &terminal,
                    crate::app::terminal_links::CodeLink {
                        path: path.clone(),
                        line: *line,
                        col: *col,
                        alternate: *alternate,
                        window: *window,
                    },
                    cx,
                );
            }
            terminal::TerminalEvent::PickCodePath { query, window } => {
                self.pick_code_link(query.clone(), *window, cx);
            }
            terminal::TerminalEvent::TreeFileDropped { path, root, window } => {
                self.tree_file_dropped(terminal, path.clone(), root.clone(), *window, cx);
            }
            terminal::TerminalEvent::ProgramNotification { title, body } => {
                let surface_id = terminal.read(cx).surface_id();
                let ws_id = self.workspace_id_for_surface(surface_id, cx);
                let seen = ws_id
                    .and_then(|ws_id| self.surfaces_under_user_eye(ws_id, cx))
                    .is_some_and(|visible| visible.contains(&surface_id))
                    || ws_id.is_some_and(|ws_id| self.surface_is_muted(ws_id, surface_id, cx));
                let pane_title = terminal.read(cx).terminal.title.clone();
                crate::agents::notifications::fire_desktop_notification_for_session(
                    crate::agents::notifications::program_notification(
                        title.clone(),
                        body.clone(),
                        &pane_title,
                    ),
                    &self.cached_config,
                    seen,
                    Some(surface_id),
                    cx,
                );
            }
            terminal::TerminalEvent::ShellPromptReady => {
                let child_pid = terminal.read(cx).terminal.child_pid;
                let reaped = self.reap_sessions_at_shell_prompt(
                    terminal.read(cx).surface_id(),
                    child_pid,
                    cx,
                );
                self.conversation_returned_to_shell(&terminal, reaped, cx);
            }
            terminal::TerminalEvent::AgentSessionChanged => {
                self.save_session(cx);
            }
            terminal::TerminalEvent::ChildExited => {
                self.purge_sessions_for_surface(terminal.read(cx).surface_id(), cx);
                self.close_surface_of_finished_program(&terminal, cx);
            }
            terminal::TerminalEvent::RemoteSessionMissing => cx.notify(),
            terminal::TerminalEvent::HostLinkResolved => {
                self.note_host_link_resolved(&terminal, cx);
                self.refresh_owned_sessions(cx);
            }
        }
    }

    pub(crate) fn open_markdown_in_pane(
        &mut self,
        source_terminal: &Entity<TerminalView>,
        path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_idx) = self.workspace_idx_for_terminal(source_terminal, cx) else {
            return;
        };
        let ws_id = self.workspaces[ws_idx].id;
        let markdown = cx.new(|cx: &mut Context<crate::markdown::MarkdownView>| {
            crate::markdown::MarkdownView::open(path, cx)
        });
        let new_pane =
            self.create_pane_with_existing_surface(PaneSurface::Markdown(markdown), ws_id, cx);
        if !self.open_pane_in_new_workspace_tab(ws_idx, new_pane.clone(), cx) {
            return;
        }
        self.pending_pane_focus = Some(new_pane);
        self.save_session(cx);
        cx.notify();
    }

    pub(crate) fn workspace_idx_for_terminal(
        &self,
        terminal: &Entity<TerminalView>,
        cx: &App,
    ) -> Option<usize> {
        self.workspaces
            .iter()
            .position(|ws| ws.any_pane(|pane| pane.read(cx).contains_terminal(terminal)))
    }
}
