use crate::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SettingsSection {
    General,
    Notifications,
    Interface,
    Appearance,
    Shortcuts,
    Terminal,
    Shells,
    Editor,
    Agents,
    Usage,
    Devices,
    Workspaces,
    Spaces,
    Worktrees,
}

impl SettingsSection {
    pub(crate) fn owns_its_scroll(self) -> bool {
        matches!(self, SettingsSection::Shortcuts)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ThemeMode {
    Light,
    Dark,
    System,
}

impl ThemeMode {
    pub(crate) fn from_config(mode: Option<&str>, theme_name: Option<&str>) -> Self {
        match mode.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("light") => Self::Light,
            Some("dark") => Self::Dark,
            Some("system") => Self::System,
            _ => Self::from_theme_name(theme_name.unwrap_or(crate::theme::DEFAULT_THEME)),
        }
    }

    pub(crate) fn from_theme_name(name: &str) -> Self {
        if crate::theme::theme_name_is_light(name) {
            Self::Light
        } else {
            Self::Dark
        }
    }

    pub(crate) fn as_config_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::System => "system",
        }
    }

    pub(crate) fn palette_appearance(
        self,
        appearance: gpui::WindowAppearance,
    ) -> crate::theme::PaletteAppearance {
        let light = match self {
            Self::Light => true,
            Self::Dark => false,
            Self::System => Self::appearance_is_light(appearance),
        };
        if light {
            crate::theme::PaletteAppearance::Light
        } else {
            crate::theme::PaletteAppearance::Dark
        }
    }

    pub(crate) fn appearance_is_light(appearance: gpui::WindowAppearance) -> bool {
        matches!(
            appearance,
            gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight
        )
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum TerminalDropdown {
    CursorShape,
    CursorShader,
    FontStyle,
    RenderStyles,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum GeneralDropdown {
    Editor,
    Shell,
    SshAgent,
    TaskbarCorner,
    InterfaceStyle,
    SidebarTabStyle,
    ActivityTabStyle,
    SidebarLoader,
    TabPlacement,
    BackgroundStyle,
    Appearance,
    StatusSound(crate::pane_state::PaneState),
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum WorkspaceTemplateDropdown {
    Agent,
}

#[derive(Clone, Copy)]
pub(crate) struct WorkspaceContextMenu {
    pub(crate) idx: usize,
    pub(crate) position: Point<Pixels>,
}

impl WorkspaceContextMenu {
    pub(crate) fn at(idx: usize, position: Point<Pixels>) -> Self {
        Self { idx, position }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TabKey {
    pub(crate) workspace_id: u64,
    pub(crate) tab_id: u64,
}

impl TabKey {
    pub(crate) fn of(workspace: &crate::workspace::Workspace, tab_idx: usize) -> Option<Self> {
        workspace.tabs().get(tab_idx).map(|tab| Self {
            workspace_id: workspace.id,
            tab_id: tab.id,
        })
    }

    pub(crate) fn resolve(
        self,
        workspaces: &[crate::workspace::Workspace],
    ) -> Option<(usize, usize)> {
        let ws_idx = workspaces
            .iter()
            .position(|ws| ws.id == self.workspace_id)?;
        let tab_idx = workspaces[ws_idx]
            .tabs()
            .iter()
            .position(|tab| tab.id == self.tab_id)?;
        Some((ws_idx, tab_idx))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct TabContextMenu {
    pub(crate) tab: TabKey,
    pub(crate) position: Point<Pixels>,
}

#[derive(Clone, Copy)]
pub(crate) struct PaneButtonsMenu {
    pub(crate) position: Point<Pixels>,
}

#[derive(Clone)]
pub(crate) struct PaneContextMenu {
    pub(crate) pane: gpui::WeakEntity<PaneGroup>,
    pub(crate) position: Point<Pixels>,
}

#[derive(Clone, Default)]
pub(crate) struct FocusReturn(Option<gpui::WeakFocusHandle>);

impl FocusReturn {
    pub(crate) fn capture(window: &Window, cx: &App) -> Self {
        Self(window.focused(cx).map(|handle| handle.downgrade()))
    }

    pub(crate) fn capture_once(&mut self, window: &Window, cx: &App) {
        if self.0.is_none() {
            *self = Self::capture(window, cx);
        }
    }

    pub(crate) fn still_holds(&self, window: &Window, cx: &App) -> bool {
        self.0 == window.focused(cx).map(|handle| handle.downgrade())
    }

    pub(crate) fn restore(&self, window: &mut Window, cx: &mut App) -> bool {
        let Some(handle) = self.0.as_ref().and_then(gpui::WeakFocusHandle::upgrade) else {
            return false;
        };
        window.focus(&handle, cx);
        true
    }
}

#[derive(Clone)]
pub(crate) struct FilesContextMenu {
    pub(crate) root: std::path::PathBuf,
    pub(crate) path: std::path::PathBuf,
    pub(crate) position: Point<Pixels>,
    pub(crate) scope: FilesMenuScope,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FilesMenuScope {
    #[default]
    Full,
    OpenWith,
}

impl PaneFlowApp {
    pub(crate) fn create_pane(
        &mut self,
        terminal: Entity<TerminalView>,
        workspace_id: u64,
        cx: &mut Context<Self>,
    ) -> Entity<PaneGroup> {
        cx.subscribe(&terminal, Self::handle_terminal_event)
            .detach();
        let pane = cx.new(|cx| PaneGroup::new(terminal, workspace_id, cx));
        cx.subscribe(&pane, Self::handle_pane_event).detach();
        pane
    }

    pub(crate) fn create_pane_with_surfaces(
        &mut self,
        surfaces: Vec<PaneSurface>,
        active: usize,
        workspace_id: u64,
        cx: &mut Context<Self>,
    ) -> Entity<PaneGroup> {
        let pane = cx.new(|cx| PaneGroup::holding(surfaces, active, workspace_id, cx));
        cx.subscribe(&pane, Self::handle_pane_event).detach();
        pane
    }

    pub(crate) fn create_pane_with_existing_surface(
        &mut self,
        surface: PaneSurface,
        workspace_id: u64,
        cx: &mut Context<Self>,
    ) -> Entity<PaneGroup> {
        self.create_pane_with_surfaces(vec![surface], 0, workspace_id, cx)
    }

    pub(crate) fn record_update_failure(
        &mut self,
        context: &str,
        err: &anyhow::Error,
        cx: &mut Context<Self>,
    ) {
        log::error!("self-update/{context}: {err:#}");
        let tag = update::UpdateError::classify(err);
        self.emit_update_failure(&tag);
        self.self_update.self_update_status = update::SelfUpdateStatus::Errored;
        let quiet = std::mem::take(&mut self.self_update.quiet_retry);
        if tag == update::UpdateError::ReleaseUnsigned {
            self.self_update.version_refused_as_unsigned =
                self.offered_version().map(str::to_string);
        } else if !quiet {
            self.self_update.update_attempt_count =
                self.self_update.update_attempt_count.saturating_add(1);
        }
        if !quiet {
            self.self_update.quiet_retries = 0;
            self.show_update_error_toast(&tag, cx);
        }
        self.self_update.last_failure = Some(tag);
        cx.notify();
    }
}

fn open_the_tab_of_a_clicked_notification(
    view: &Entity<PaneFlowApp>,
    window: &Window,
    cx: &mut App,
) {
    let view = view.downgrade();
    let main_window = window.window_handle();
    crate::agents::notifications::install(
        move |surface_id, cx| {
            let opened = main_window.update(cx, |_, window, cx| {
                window.activate_window();
                view.update(cx, |app, cx| {
                    app.open_surface_from_a_toast(surface_id, window, cx);
                })
            });
            if let Err(error) = opened {
                log::warn!("a notification click found no window to open: {error}");
            }
        },
        cx,
    );
}

pub(crate) fn mount_paneflow_app(window: &mut Window, cx: &mut App) -> Entity<PaneFlowApp> {
    let view = cx.new(PaneFlowApp::new);
    startup_trace::mark("app_state_built");
    open_the_tab_of_a_clicked_notification(&view, window, cx);
    view.update(cx, |_, cx| {
        PaneFlowApp::watch_server_revision(window, cx);
        let weak = cx.weak_entity();
        cx.intercept_keystrokes(move |event, window, cx| {
            let Some(app) = weak.upgrade() else {
                return;
            };
            let state = app.read(cx);
            if state.command_palette_open {
                if state.recording_shortcut.is_some()
                    && state
                        .command_palette_input
                        .read(cx)
                        .focus_handle
                        .is_focused(window)
                {
                    app.update(cx, |this, cx| {
                        this.handle_shortcut_recording(&event.keystroke, window, cx)
                    });
                    cx.stop_propagation();
                }
                return;
            }
            if state.settings_section != Some(SettingsSection::Shortcuts) {
                return;
            }
            let consumed = app.update(cx, |this, cx| {
                this.intercept_shortcut_keystroke(&event.keystroke, window, cx)
            });
            if consumed {
                cx.stop_propagation();
            }
        })
        .detach();
        cx.on_focus_lost(window, |this, window, cx| {
            this.handle_focus_lost(window, cx)
        })
        .detach();
        let subscription = cx.observe_window_bounds(window, |this, window, cx| {
            crate::window_state::record_windowed_size(window);
            this.note_window_bounds(window, cx);
            #[cfg(target_os = "linux")]
            crate::window_chrome::linux_backdrop::sync_window_backdrop(
                window,
                crate::window_chrome::frame_backdrop(&this.cached_config, window).is_blended(),
                cx,
            );
            if this.settings_section.is_some() {
                this.reset_settings_scroll();
                cx.notify();
                cx.on_next_frame(window, |this, _window, cx| {
                    if this.settings_section.is_some() {
                        cx.notify();
                    }
                });
            } else {
                cx.notify();
            }
        });
        subscription.detach();
    });
    window.on_window_should_close(cx, {
        let view = view.clone();
        move |_window, cx| {
            view.update(cx, |app, cx| app.request_quit(cx));
            false
        }
    });
    view.update(cx, |_, cx| {
        let subscription = cx.observe_window_activation(window, |this, window, cx| {
            crate::agents::notifications::set_window_active(
                window.window_handle().window_id(),
                window.is_window_active(),
            );
            crate::terminal::blink::show_cursor(cx);
            if !window.is_window_active() {
                this.key_modes_left_by_the_window(cx);
            }
            if window.is_window_active()
                && let Some(idx) = this.shown_workspace_idx()
            {
                this.probe_workspace_git_now(idx, cx);
            }
            #[cfg(target_os = "linux")]
            crate::window_chrome::linux_backdrop::sync_window_backdrop(
                window,
                crate::window_chrome::frame_backdrop(&this.cached_config, window).is_blended(),
                cx,
            );
            cx.notify();
        });
        subscription.detach();
    });
    crate::agents::notifications::set_window_active(
        window.window_handle().window_id(),
        window.is_window_active(),
    );
    watch_closed_agent_windows(cx);

    view.update(cx, |app, cx| {
        app.sync_active_theme_from_window(window, cx);
        let subscription = cx.observe_window_appearance(window, |this, window, cx| {
            this.sync_active_theme_from_window(window, cx);
            cx.notify();
        });
        subscription.detach();
    });

    view.update(cx, |app, cx| {
        if let Some(ws) = app.active_workspace() {
            ws.focus_first(window, cx);
        }
    });
    startup_trace::mark("app_mounted");
    view
}

fn watch_closed_agent_windows(cx: &mut App) {
    cx.on_window_closed(|_, id| crate::agents::notifications::remove_window(id))
        .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StandIn;

    impl Render for StandIn {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            gpui::div()
        }
    }

    #[gpui::test]
    fn a_window_close_removes_it_from_the_notification_registry(cx: &mut gpui::TestAppContext) {
        cx.update(watch_closed_agent_windows);
        let closing = cx.add_window(|_, _| StandIn);
        let id = closing.window_id();
        crate::agents::notifications::set_window_active(id, true);

        cx.update(|cx| {
            cx.spawn(async move |cx| {
                cx.update(|cx| closing.update(cx, |_, window, _| window.remove_window()))
            })
            .detach();
        });
        assert!(crate::agents::notifications::is_window_active(id));

        cx.run_until_parked_with_frame();
        assert!(!crate::agents::notifications::is_window_active(id));
        assert!(cx.update(|cx| cx.windows().iter().all(|window| window.window_id() != id)));
    }

    #[gpui::test]
    fn a_dismissed_dialog_returns_focus_to_the_pane_it_came_from(cx: &mut gpui::TestAppContext) {
        use gpui::Focusable as _;

        let mut cx = cx.add_empty_window();
        let cx = &mut cx;
        let pane = |cx: &mut gpui::VisualTestContext| {
            let terminal = cx.new(|cx| crate::terminal::TerminalView::display_only_for_test(1, cx));
            cx.new(|cx| crate::pane_group::PaneGroup::new(terminal, 1, cx))
        };
        let (a, b, c) = (pane(cx), pane(cx), pane(cx));
        let dialog = cx.update(|_, cx| cx.focus_handle());
        let handle = |pane: &gpui::Entity<crate::pane_group::PaneGroup>,
                      cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| pane.read(cx).focus_handle(cx))
        };
        let (a_focus, b_focus, c_focus) = (handle(&a, cx), handle(&b, cx), handle(&c, cx));

        let mut origin = FocusReturn::default();
        cx.update(|window, cx| {
            window.focus(&c_focus, cx);
            origin.capture_once(window, cx);
            window.focus(&dialog, cx);
            b_focus.focus(window, cx);
            origin.capture_once(window, cx);
            window.focus(&dialog, cx);
        });

        assert!(cx.update(|window, cx| origin.restore(window, cx)));
        cx.update(|window, _| {
            assert!(c_focus.is_focused(window));
            assert!(!a_focus.is_focused(window));
        });

        let gone = cx.update(|window, cx| {
            let closing = cx.focus_handle();
            window.focus(&closing, cx);
            FocusReturn::capture(window, cx)
        });
        cx.update(|window, cx| window.focus(&dialog, cx));
        assert!(
            !cx.update(|window, cx| gone.restore(window, cx)),
            "a closed origin reports that the active pane must take focus"
        );
    }
}
