use gpui::{AppContext, Context};

use crate::telemetry;
use crate::terminal::blink::{BlinkPhase, BlinkPhaseGlobal, step_blink, until_next_blink};
use crate::window_chrome::title_bar;
use crate::{PaneFlowApp, ipc, keybindings, update};

const SURFACE_BROADCAST_INTERVAL: std::time::Duration = std::time::Duration::from_millis(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Startup {
    Desktop,
    #[cfg(test)]
    Conformance,
}

impl Startup {
    fn runs_desktop_services(self) -> bool {
        matches!(self, Self::Desktop)
    }
}

impl PaneFlowApp {
    pub(crate) fn spawn_telemetry_flusher(
        telemetry: std::sync::Arc<telemetry::client::TelemetryClient>,
        cx: &mut Context<Self>,
    ) {
        cx.background_spawn(async move {
            loop {
                smol::Timer::after(std::time::Duration::from_secs(5)).await;
                let client = std::sync::Arc::clone(&telemetry);
                if !client.is_active() {
                    break;
                }
                smol::unblock(move || client.poll_flush()).await;
            }
        })
        .detach();
    }

    fn follow_keyboard_layout(cx: &mut Context<Self>) {
        let mut layout_id = cx.keyboard_layout().id().to_string();
        let this = cx.weak_entity();
        cx.on_keyboard_layout_change(move |cx| {
            if keybindings::keyboard_layout_changed(&mut layout_id, cx) {
                let _ = this.update(cx, |app, cx| {
                    keybindings::apply_keybindings(cx, &app.cached_config.shortcuts);
                });
            }
        })
        .detach();
    }

    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self::start(Startup::Desktop, cx)
    }

    pub(crate) fn start(startup: Startup, cx: &mut Context<Self>) -> Self {
        let title_bar = cx.new(title_bar::TitleBar::new);
        cx.subscribe(&title_bar, Self::handle_title_bar_event)
            .detach();
        let (ipc_rx, ipc_status, event_bus) = ipc::start_server();
        crate::startup_trace::mark("ipc_server_started");
        cx.on_app_quit(|_, cx| {
            ipc::release_own_socket();
            let language_servers =
                crate::app::diff_dock::code::language_server::client_for_quit(cx);
            async move {
                if let Some(client) = language_servers {
                    smol::unblock(move || {
                        client.shutdown_all(
                            crate::app::diff_dock::code::language_server::QUIT_BUDGET,
                        );
                    })
                    .await;
                }
            }
        })
        .detach();
        let (app_wake, wake_rx) = super::wake::AppWake::channel();
        Self::spawn_ipc_dispatch(ipc_rx, cx);
        Self::spawn_surface_broadcast(event_bus.subscription_signal(), cx);
        if startup.runs_desktop_services() {
            cx.spawn(
                async |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                    smol::unblock(crate::agent_launcher::refresh_installed_binaries).await;
                    let _ = this.update(cx, |_app: &mut Self, cx: &mut Context<Self>| cx.notify());
                },
            )
            .detach();
        }

        let blink_phase = cx.new(|_| BlinkPhase::default());
        cx.set_global(BlinkPhaseGlobal(blink_phase.clone()));
        crate::theme::install_theme_signal(cx);
        Self::spawn_cursor_blink(cx);

        let (pending_config, running_config_watcher) = if startup.runs_desktop_services() {
            Self::start_config_watcher(app_wake.clone())
        } else {
            (std::sync::Arc::new(std::sync::Mutex::new(None)), None)
        };

        let cached_config = paneflow_config::loader::load_config();
        crate::config_snapshot::publish(&cached_config, cx);
        crate::terminal::element::apply_font_config(&cached_config);
        let (saved_session, session_corruption) = Self::load_session();
        let session_restore_failed = session_corruption.is_some();
        crate::startup_trace::mark("session_loaded");

        let file_revision = saved_session
            .as_ref()
            .and_then(|session| session.layout_revision)
            .unwrap_or(0);
        let pending_detached_panes = crate::app::detached_panes::persistence::pending_placements(
            crate::window_state::loaded_detached(),
            saved_session
                .as_ref()
                .map(|session| session.detached_panes.clone())
                .unwrap_or_default(),
        );

        let (workspaces, active_idx, active_space, session_restored) = match saved_session {
            Some(session) => {
                log::info!(
                    "restoring session: {} workspace(s)",
                    session.workspaces.len()
                );
                let (workspaces, active_idx, active_space) =
                    Self::restore_workspaces(&session, &cached_config, cx);
                if workspaces.is_empty() {
                    log::info!(
                        "session restore: no restorable workspace; opening the welcome screen"
                    );
                    (workspaces, 0, active_space, false)
                } else {
                    (workspaces, active_idx, active_space, true)
                }
            }
            None => (Vec::new(), 0, None, false),
        };
        crate::startup_trace::mark("workspaces_restored");
        crate::app::spaces::publish_space_directories(&workspaces, &cached_config);

        let (git_watcher, git_events, git_watch_counts) = Self::start_git_watcher(&workspaces);

        Self::spawn_git_event_refresh(git_events, cx);
        Self::spawn_wake_dispatch(wake_rx, running_config_watcher, cx);
        Self::spawn_git_poll(cx);
        Self::spawn_kept_worktrees_load(cx);
        Self::spawn_stale_pid_sweep(cx);
        Self::spawn_port_rescans(cx);

        let install_method = update::install_method::detect();
        #[cfg(target_os = "linux")]
        if startup.runs_desktop_services() {
            update::migrations::run_startup_migrations(&install_method);
        }
        #[cfg(target_os = "windows")]
        if startup.runs_desktop_services() {
            cx.background_spawn(smol::unblock(
                update::windows::msi::remove_stale_relay_copies,
            ))
            .detach();
        }

        let (posthog_api_key, posthog_host) = super::telemetry_events::posthog_endpoint();
        let telemetry_config_snapshot = cached_config.clone();
        let telemetry_enabled_last = telemetry_config_snapshot
            .telemetry
            .as_ref()
            .and_then(|t| t.enabled);
        let telemetry_consent = if startup.runs_desktop_services() {
            telemetry::client::TelemetryConsent::from_config(telemetry_enabled_last)
        } else {
            telemetry::client::TelemetryConsent::Declined
        };
        let (telemetry_client, is_first_run_for_telemetry) =
            telemetry::client::TelemetryClient::from_consent(
                telemetry_consent,
                posthog_api_key,
                posthog_host,
                telemetry::id::telemetry_id_with_first_run,
            );
        let telemetry = std::sync::Arc::new(telemetry_client);
        if telemetry_config_snapshot.ai_unrestricted_enabled() {
            tracing::debug!(
                "ai.unrestricted is ON; same-UID callers may auto-submit prompts to agent panes without PANEFLOW_IPC_SCRIPTING (toggle in Settings -> Agents)"
            );
        }
        let (pending_update, check_trigger) = if startup.runs_desktop_services() {
            let checker =
                update::checker::spawn_check(std::sync::Arc::clone(&telemetry), app_wake.clone());
            Self::spawn_telemetry_flusher(std::sync::Arc::clone(&telemetry), cx);
            #[cfg(target_os = "linux")]
            Self::schedule_coexistence_toast(&install_method, cx);
            Self::schedule_release_toast(cx);
            checker
        } else {
            update::checker::idle_check()
        };
        Self::follow_keyboard_layout(cx);

        cx.observe_self(|this, cx| this.sync_terminal_visibility(cx))
            .detach();

        let agents_filter_input =
            cx.new(|cx| crate::widgets::text_input::TextInput::new("", "Search threads", cx));
        cx.observe(&agents_filter_input, |_, _, cx| cx.notify())
            .detach();
        let files_sidebar = cx.new(crate::app::files_sidebar::FilesSidebar::new);
        cx.subscribe(&files_sidebar, Self::handle_files_event)
            .detach();
        let settings_search_input =
            cx.new(|cx| crate::widgets::text_input::TextInput::new("", "Search settings…", cx));
        cx.observe(&settings_search_input, |this: &mut Self, _, cx| {
            this.follow_settings_search(cx);
            if this.settings_section == Some(crate::SettingsSection::Shortcuts) {
                this.seed_shortcut_search(cx);
            }
            cx.notify();
        })
        .detach();
        let browser_custom_search_input = cx.new(|cx| {
            crate::widgets::text_input::TextInput::new("", "https://example.com/search?q=%s", cx)
                .with_accessible_name("Search address")
        });
        cx.observe(&browser_custom_search_input, |this: &mut Self, _, cx| {
            this.browser_custom_search_edited(cx);
            cx.notify();
        })
        .detach();
        crate::browser::omnibox::start(cx);
        crate::browser::zoom::start(cx);
        cx.observe_global::<crate::browser::kept::Store<crate::browser::omnibox::History>>(
            |this: &mut Self, cx| {
                if this.settings_section == Some(crate::SettingsSection::Browser) {
                    cx.notify();
                }
            },
        )
        .detach();
        cx.observe_global::<crate::browser::kept::Store<crate::browser::zoom::SiteZooms>>(
            |this: &mut Self, cx| {
                if this.settings_section == Some(crate::SettingsSection::Browser) {
                    cx.notify();
                }
            },
        )
        .detach();
        let shortcut_search_input = cx.new(|cx| {
            crate::widgets::text_input::TextInput::new(
                "",
                crate::settings::tabs::shortcuts::SEARCH_PLACEHOLDER,
                cx,
            )
            .with_accessible_name("Search shortcuts")
        });
        cx.observe(&shortcut_search_input, |this: &mut Self, _, cx| {
            if this.settings_section == Some(crate::SettingsSection::Shortcuts) {
                this.shortcut_search_changed(cx);
            }
        })
        .detach();
        let workspace_template_name_input = cx.new(|cx| {
            crate::widgets::text_input::TextInput::new("", "Template name", cx)
                .with_accessible_name("Template name")
        });
        cx.observe(&workspace_template_name_input, |_, _, cx| cx.notify())
            .detach();
        let workspace_template_project_input =
            cx.new(|cx| crate::widgets::text_input::TextInput::new("", "Project folder", cx));
        cx.observe(&workspace_template_project_input, |_, _, cx| cx.notify())
            .detach();
        let workspace_pane_name_input = cx.new(|cx| {
            crate::widgets::text_input::TextInput::new("", "Optional", cx)
                .with_accessible_name("Pane name")
        });
        cx.observe(&workspace_pane_name_input, |_, _, cx| cx.notify())
            .detach();
        let workspace_pane_cwd_input = cx.new(|cx| {
            crate::widgets::text_input::TextInput::new("", "Project folder", cx)
                .with_accessible_name("Pane folder")
        });
        cx.observe(&workspace_pane_cwd_input, |_, _, cx| cx.notify())
            .detach();
        let workspace_pane_command_input = cx.new(|cx| {
            crate::widgets::text_input::TextInput::new("", "bun dev", cx)
                .with_accessible_name("Pane command")
        });
        cx.observe(&workspace_pane_command_input, |_, _, cx| cx.notify())
            .detach();
        let workspace_pane_prompt_input = cx.new(|cx| {
            crate::widgets::text_input::TextInput::new("", "Optional", cx)
                .with_accessible_name("Prompt to prefill")
        });
        cx.observe(&workspace_pane_prompt_input, |_, _, cx| cx.notify())
            .detach();

        let agent_profile_name_input = cx.new(|cx| {
            crate::widgets::text_input::TextInput::new("", "Claude perso", cx)
                .with_accessible_name("Launch preset name")
        });
        cx.observe(&agent_profile_name_input, |_, _, cx| cx.notify())
            .detach();
        let agent_account_name_input = cx.new(|cx| {
            crate::widgets::text_input::TextInput::new("", "work", cx)
                .with_accessible_name("Account folder name")
        });
        cx.observe(&agent_account_name_input, |_, _, cx| cx.notify())
            .detach();
        let agent_sign_in_code_input = cx.new(|cx| {
            crate::widgets::text_input::TextInput::new(
                "",
                "Paste the code shown after you sign in",
                cx,
            )
            .with_accessible_name("Sign-in code")
        });
        cx.observe(&agent_sign_in_code_input, |_, _, cx| cx.notify())
            .detach();
        let space_name_input = cx.new(|cx| {
            crate::widgets::text_input::TextInput::new("", "Space name", cx)
                .with_accessible_name("Space name")
        });
        cx.observe(&space_name_input, |_, _, cx| cx.notify())
            .detach();
        let agent_profile_args_input = cx.new(|cx| {
            crate::widgets::text_input::TextInput::new("", "--model opus", cx)
                .with_accessible_name("Extra arguments")
        });
        cx.observe(&agent_profile_args_input, |_, _, cx| cx.notify())
            .detach();

        let rename_input = cx.new(|cx| crate::widgets::text_input::TextInput::new("", "Name", cx));
        let sidebar_filter_input =
            cx.new(|cx| crate::widgets::text_input::TextInput::new("", "Filter", cx));
        let command_palette_input =
            cx.new(|cx| crate::widgets::text_input::TextInput::new("", "Search commands…", cx));
        cx.observe(
            &command_palette_input,
            |this: &mut PaneFlowApp, input, cx| {
                let value = input.read(cx).value();
                if this.command_palette_open && value != this.command_palette_query_seen {
                    this.command_palette_query_seen = value;
                    this.command_palette_selected = 0;
                    this.command_palette_scroll
                        .scroll_to_item(0, gpui::ScrollStrategy::Nearest);
                }
                cx.notify();
            },
        )
        .detach();
        cx.observe(&sidebar_filter_input, |_, _, cx| cx.notify())
            .detach();
        cx.observe(&rename_input, |_, _, cx| cx.notify()).detach();
        let prompt_input = cx.new(|cx| crate::widgets::text_input::TextInput::new("", "", cx));
        cx.observe(&prompt_input, |this: &mut PaneFlowApp, _, cx| {
            this.prompt_query_changed(cx);
            cx.notify();
        })
        .detach();
        let file_finder_input = cx.new(|cx| {
            crate::widgets::text_input::TextInput::new("", "Search files…", cx)
                .with_accessible_name("Search files")
        });
        cx.observe(&file_finder_input, |this: &mut PaneFlowApp, input, cx| {
            let query = input.read(cx).value();
            this.file_finder_query_changed(query, cx);
        })
        .detach();

        crate::workspace::worktree::set_worktrees_root(cached_config.worktrees.dir_path());
        let effective_shortcuts = keybindings::effective_shortcuts(&cached_config.shortcuts);
        let theme_mode = crate::ThemeMode::from_config(
            cached_config.theme_mode.as_deref(),
            cached_config.theme.as_deref(),
        );

        crate::startup_trace::mark("app_fields_prepared");
        let mut app = Self {
            pending_detached_panes,
            workspaces,
            active_idx,
            active_space,
            space_last_shown: Default::default(),
            renaming_tab: None,
            sidebar_focus: cx.focus_handle(),
            sidebar_cursor: None,
            sidebar_cursor_bounds: Default::default(),
            rename_input,
            sidebar_filter_input,
            sidebar_filter_hovered: false,
            sidebar_row_motion: std::cell::RefCell::new(Default::default()),
            sidebar_selection: crate::app::sidebar::SidebarSelectionState::new(cx.focus_handle()),
            agents_section: std::cell::RefCell::new(crate::app::sidebar::AgentsSection::restored(
                crate::window_state::agents_section(),
            )),
            agents_resize_focus: cx.focus_handle(),
            rename_focus_live: false,
            pending_config,
            save_seq: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            session_restore_failed,
            session_exit_pending: false,
            session_save_error_shown: false,
            cached_config,
            ipc_gates: paneflow_api::Gates::CLOSED,
            ipc_caller: paneflow_api::Principal::Window,
            app_wake,
            ipc_status,
            event_bus,
            last_broadcast_gen: std::collections::HashMap::new(),
            tmux_teams: crate::tmux_compat::teams::TmuxTeams::default(),
            deferred_submits: std::collections::HashMap::new(),
            title_bar,
            primary_sidebar_visible: true,
            primary_sidebar_animation: None,
            sidebar_resize: crate::app::sidebar::SidebarResize::restored(
                crate::window_state::sidebar_width(),
            ),
            density_target: None,
            density_animation: None,
            title_bar_files_menu_open: None,
            title_bar_help_menu_open: None,
            git_watcher,
            git_watch_counts,
            git_probed_at: std::collections::HashMap::new(),
            settings_section: None,
            settings_scroll: gpui::ScrollHandle::new(),
            settings_glide: crate::widgets::smooth_scroll::SmoothScroll::named("settings"),
            settings_search_input,
            settings_search_motion: Default::default(),
            terminal_dropdown: None,
            general_dropdown: None,
            browser_dropdown: None,
            browser_clear_span: 0,
            browser_custom_search_input,
            workspace_template_dropdown: None,
            workspace_template_selected: None,
            workspace_template_detail_open: false,
            workspace_template_selected_pane: 0,
            workspace_template_notice: None,
            workspace_template_delete_armed: false,
            workspace_template_name_input,
            workspace_template_project_input,
            workspace_pane_name_input,
            workspace_pane_cwd_input,
            workspace_pane_command_input,
            workspace_pane_prompt_input,
            agent_profile_editor: None,
            agent_account_namer: None,
            app_icon_picker: Default::default(),
            integration_status: None,
            integration_busy: None,
            integration_errors: std::collections::HashMap::new(),
            agent_settings_dialog: None,
            agent_profile_menu: None,
            worktree_snapshot_delete_armed: None,
            private_reveals: Default::default(),
            agent_account_adding: None,
            agent_sign_in: None,
            space_account_menu: None,
            agent_sign_in_code_input,
            agent_dialog_focus: cx.focus_handle(),
            agent_update_menu_open: None,
            agent_updates: std::collections::HashMap::new(),
            agent_profile_name_input,
            agent_account_name_input,
            space_name_input,
            space_name_editor: None,
            space_delete_armed: None,
            space_detail: None,
            space_env_editor: None,
            space_integrations: Default::default(),
            space_avatar_import: Default::default(),
            agent_profile_args_input,
            sidebar_scroll: gpui::ScrollHandle::new(),
            effective_shortcuts,
            recording_shortcut: None,
            pending_settings: std::collections::HashMap::new(),
            background_style_save_sequence: 0,
            quit_choice_write: None,
            shortcut_conflict: None,
            shortcut_search_input,
            shortcut_key_search: false,
            shortcut_filter: Default::default(),
            shortcut_rows: Vec::new(),
            shortcut_motion: Default::default(),
            shortcut_cursor: None,
            shortcut_list: crate::settings::tabs::shortcuts::new_shortcut_list_state(),
            shortcut_scroll: crate::widgets::smooth_scroll::SmoothScroll::named("shortcuts"),
            settings_focus: cx.focus_handle(),
            mono_font_names: Vec::new(),
            font_dropdown_open: false,
            theme_dropdown_open: false,
            font_search: String::new(),
            theme_mode,
            workspace_menu_open: None,
            worktree_states: crate::app::tab_worktree::WorktreeStates::default(),
            kept_worktrees: Vec::new(),
            branch_checkout_pending: std::collections::HashMap::new(),
            cwd_probes: Default::default(),
            pr_states: crate::app::pull_request::PrStates::default(),
            sidebar_customize_menu_open: false,
            sidebar_new_tab_menu_open: false,
            sidebar_space_menu_open: false,
            agents_display_menu_open: false,
            tab_menu_open: None,
            pane_menu_open: None,
            pending_pane_focus: None,
            agent_sessions: crate::AgentSessionsState {
                sessions_sidebar_open: false,
                sessions_sidebar_animation: None,
                sessions_by_agent: std::array::from_fn(|_| Vec::new()),
                sessions_omitted: [0; crate::agent_sessions::SESSION_AGENT_COUNT],
                sessions_cwd: None,
                sessions_surface_id: None,
                sessions_scroll: gpui::ScrollHandle::new(),
                sessions_scan_generation: 0,
                sessions_selected: 0,
                sessions_focus: cx.focus_handle(),
                sessions_group_collapsed: [false; crate::agent_sessions::SESSION_AGENT_COUNT],
                sessions_group_show_all: [false; crate::agent_sessions::SESSION_AGENT_COUNT],
                sessions_scanning: [false; crate::agent_sessions::SESSION_AGENT_COUNT],
                sessions_in_flight: std::array::from_fn(|_| None),
            },
            files_sidebar_open: false,
            files_tree_width: crate::window_state::files_tree_width()
                .unwrap_or(crate::app::files_sidebar::FILES_TREE_DEFAULT_WIDTH),
            files_tree_resize: None,
            files_tree_resize_focus: cx.focus_handle(),
            file_finder: None,
            file_finder_input,
            dock_file_opens: Default::default(),
            files_sidebar_animation: None,
            files_sidebar,
            files_sidebar_root: None,
            files_sidebar_workspace: None,
            files_menu_open: None,
            terminal_link_menu: None,
            comment_agents: std::collections::HashMap::new(),
            comment_offer: None,
            toast: None,
            toast_queue: std::collections::VecDeque::new(),
            _toast_task: None,
            sidebar_view: None,
            backdrop: crate::window_chrome::veil::Backdrop::THEMED,
            #[cfg(target_os = "windows")]
            windows_backdrop_light: None,
            #[cfg(target_os = "windows")]
            windows_backdrop_acrylic: None,
            #[cfg(target_os = "macos")]
            macos_appearance: Default::default(),
            #[cfg(target_os = "macos")]
            macos_traffic_lights: Default::default(),
            jump_cursor: None,
            layout: crate::app::layout_bridge::LayoutBridge::default(),
            owned_sessions: Default::default(),
            resume_batch: None,
            conversation_restore: Default::default(),
            unsaved_dialog: None,
            unsaved_dialog_focus: cx.focus_handle(),
            worktree_remove_dialog: None,
            worktree_remove_focus: cx.focus_handle(),
            host_agents: Default::default(),
            lua_config: Default::default(),
            prompts: Default::default(),
            prompt_input,
            usage: crate::app::usage::UsagePanel::new(cx),
            write_approvals: Default::default(),
            about_dialog: None,
            system_info_dialog: None,
            quit_dialog: None,
            quit_dialog_focus: cx.focus_handle(),
            fleet_search: None,
            fleet_search_generation: 0,
            fleet_search_focus: cx.focus_handle(),
            fleet_search_pending_focus: false,
            branch_prompt: None,
            branch_prompt_focus: cx.focus_handle(),
            recent_workspaces: crate::app::recents::load(),
            star_prompt: crate::app::star_prompt::load(),
            welcome_focus: cx.focus_handle(),
            clone_repo: None,
            clone_job: None,
            clone_repo_focus: cx.focus_handle(),
            command_palette_open: false,
            command_palette_input,
            command_palette_selected: 0,
            command_palette_query_seen: String::new(),
            command_palette_scroll: gpui::UniformListScrollHandle::new(),
            command_palette_scope: None,
            command_palette_section: None,
            command_palette_lua_category: None,
            command_palette_context: Default::default(),
            command_palette_restore_focus: None,
            pane_palette: None,
            pane_palette_focus: cx.focus_handle(),
            pending_palette_focus: false,
            self_update: crate::SelfUpdateState {
                pending_update,
                check_trigger,
                manual_check: None,
                update_status: None,
                self_update_status: update::SelfUpdateStatus::default(),
                install_method,
                update_attempt_count: 0,
                download_generation: 0,
                dismissed_version: None,
                staged_msi: None,
                restart_requested: false,
            },
            custom_buttons_modal: None,
            custom_buttons_modal_focus: cx.focus_handle(),
            telemetry,
            launch_instant: std::time::Instant::now(),
            telemetry_enabled_last,
            diff_dock: crate::DiffDockState {
                open: false,
                data: None,
                collapsed: std::collections::HashSet::new(),
                expanded_folds: std::collections::HashSet::new(),
                split: true,
                generation: 0,
                scroll: gpui::ScrollHandle::new(),
                smooth: crate::widgets::smooth_scroll::SmoothScroll::named("diff")
                    .with_layout_line(),
                tab_scroll: gpui::ScrollHandle::new(),
                tab_strip_width: std::rc::Rc::default(),
                diff_options_menu_open: false,
                diff_options: crate::diff::DiffOptions::default(),
                diff_new_tab_menu_open: false,
                picker: false,
                picked: false,
                picker_focus: cx.focus_handle(),
                picker_focus_pending: false,
                deferred_snapshot: None,
                picker_focus_return: None,
                picker_highlight: None,
                changes_tree_open: false,
                changes_tree_folded: std::collections::HashSet::new(),
                changes_tree_selected: None,
                changes_tree_scroll: gpui::ScrollHandle::new(),
                owner: None,
                parked: std::collections::HashMap::new(),
                diff_tabs: Vec::new(),
                diff_active_tab: 0,
                diff_tab_close_armed: None,
                diff_branch_menu: None,
                width: crate::app::diff_dock::DIFF_DOCK_PANEL_WIDTH,
                maximized: None,
                focus_after_restore: None,
                maximize_animation: None,
                reveal_animation: None,
                pane_grid_width: std::rc::Rc::default(),
                title_bar_zone_left: None,
                resize: None,
                h_scroll_drag: None,
                vertical_scrollbar: Default::default(),
                h_offsets: std::rc::Rc::new(Vec::new()),
                hover: None,
                header_hover: None,
                tab_menu: None,
                closed_files: Default::default(),
                file_positions: Default::default(),
                crumb_menu: None,
                crumb_generation: 0,
                crumb_scroll: gpui::ScrollHandle::new(),
                crumb_scroll_pending: false,
                restoring: std::collections::HashMap::new(),
            },
            sidebar_order_cache: std::cell::RefCell::new(Default::default()),
        };

        if session_restored {
            let restored_paths =
                crate::app::recents::restored_session_paths(&app.workspaces, app.active_idx);
            app.record_recent_workspaces(&restored_paths, cx);
            let restored_terminals = app.attached_terminals(cx);
            app.track_resume_batch(restored_terminals, cx);
            app.plan_conversation_restore(cx);
        }

        app.note_layout_file_revision(file_revision);
        app.restore_dock_sessions(cx);
        if startup.runs_desktop_services() {
            app.spawn_restore_probe(cx);
            app.spawn_recents_prune(cx);
            app.refresh_pull_requests(cx);
            app.refresh_owned_sessions(cx);
            app.refresh_space_integrations_at_launch(cx);
            app.start_host_agent_stream();
            app.start_lua_config_stream();
            app.start_prompt_stream();
            app.start_layout_client();
            app.refresh_usage_inventory(false, cx);
            app.start_usage_auto_refresh(cx);
            app.start_write_approval_stream();

            app.emit_app_started(is_first_run_for_telemetry);
            if let Some(info) = session_corruption {
                app.emit_session_corrupted(&info);
            }
        }

        crate::ui_primitives::set_reduce_motion(app.cached_config.reduce_motion_enabled(), cx);
        crate::ui_primitives::interface_style::set_interface_style(
            app.cached_config.resolved_interface_style(),
            cx,
        );
        if startup.runs_desktop_services() {
            crate::app_icon::apply(app.cached_config.resolved_app_icon(), cx);
        }
        crate::app::diff_dock::code::controls::set_editor_display(
            crate::app::diff_dock::code::controls::EditorDisplay::from_config(
                &app.cached_config.editor,
            ),
            cx,
        );

        app.adopt_layout(cx);
        app
    }

    fn spawn_cursor_blink(cx: &mut Context<Self>) {
        cx.spawn(
            async |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                loop {
                    let executor = cx.background_executor().clone();
                    executor.timer(until_next_blink(executor.now())).await;
                    let result = cx.update(|cx| {
                        this.update(cx, |_app: &mut Self, cx: &mut Context<Self>| {
                            step_blink(crate::agents::notifications::window_active(), cx);
                        })
                    });
                    if result.is_err() {
                        break;
                    }
                }
            },
        )
        .detach();
    }

    fn start_config_watcher(
        wake: super::wake::AppWake,
    ) -> (
        std::sync::Arc<std::sync::Mutex<Option<paneflow_config::schema::PaneFlowConfig>>>,
        Option<paneflow_config::watcher::RunningConfigWatcher>,
    ) {
        let pending_config = std::sync::Arc::new(std::sync::Mutex::new(
            None::<paneflow_config::schema::PaneFlowConfig>,
        ));
        let pending_config_writer = std::sync::Arc::clone(&pending_config);
        let running_config_watcher = paneflow_config::watcher::ConfigWatcher::new(
            std::sync::Arc::new(move |cfg: paneflow_config::schema::PaneFlowConfig| {
                *pending_config_writer
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(cfg);
                wake.notify();
            }),
        )
        .and_then(|config_watcher| match config_watcher.start() {
            Ok(running) => Some(running),
            Err(error) => {
                log::warn!("config watcher failed to start: {error}; config hot-reload disabled");
                None
            }
        });
        (pending_config, running_config_watcher)
    }

    fn spawn_ipc_dispatch(
        requests: smol::channel::Receiver<crate::ipc::IpcRequest>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                let end = super::ipc_handler::serve_ipc_requests(&requests, |batch| {
                    cx.update(|cx| {
                        this.update(cx, |app: &mut Self, cx: &mut Context<Self>| {
                            app.process_ipc_requests(batch, cx);
                        })
                    })
                    .is_ok()
                })
                .await;
                if end == super::ipc_handler::IpcServeEnd::Closed {
                    log::error!(
                        "paneflow: the IPC server stopped feeding requests; scripting and CLI requests are no longer served"
                    );
                }
            },
        )
        .detach();
    }

    fn spawn_wake_dispatch(
        wake: smol::channel::Receiver<()>,
        running_config_watcher: Option<paneflow_config::watcher::RunningConfigWatcher>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                let _config_watcher = running_config_watcher;
                loop {
                    let result = cx.update(|cx| {
                        this.update(cx, |app: &mut Self, cx: &mut Context<Self>| {
                            app.process_host_agent_frames(cx);
                            app.process_lua_config_frames(cx);
                            app.process_prompt_frames(cx);
                            app.process_write_approval_frames(cx);
                            app.process_layout_client(cx);
                            app.process_config_changes(cx);
                            app.process_update_check(cx);
                        })
                    });
                    if result.is_err() || wake.recv().await.is_err() {
                        break;
                    }
                }
            },
        )
        .detach();
    }

    fn spawn_surface_broadcast(subscribed: smol::channel::Receiver<()>, cx: &mut Context<Self>) {
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                loop {
                    let active = cx.update(|cx| {
                        this.update(cx, |app: &mut Self, _: &mut Context<Self>| {
                            app.event_bus.has_subscribers()
                        })
                    });
                    match active {
                        Ok(true) => {
                            smol::Timer::after(SURFACE_BROADCAST_INTERVAL).await;
                            let result = cx.update(|cx| {
                                this.update(cx, |app: &mut Self, cx: &mut Context<Self>| {
                                    app.broadcast_surface_changes(cx);
                                })
                            });
                            if result.is_err() {
                                break;
                            }
                        }
                        Ok(false) => {
                            if subscribed.recv().await.is_err() {
                                break;
                            }
                        }
                        _ => break,
                    }
                }
            },
        )
        .detach();
    }
}

pub(crate) fn warn_if_legacy_run_install() {
    let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else {
        return;
    };
    let app_dir = home.join(".local/paneflow.app");
    let legacy_bin = home.join(".local/bin/paneflow");

    let legacy_bin_is_regular_file = legacy_bin
        .symlink_metadata()
        .map(|m| m.file_type().is_file())
        .unwrap_or(false);

    if !app_dir.exists() && legacy_bin_is_regular_file {
        log::warn!(
            "legacy .run install detected at {} - see README for migration \
             to the .tar.gz / .deb / .AppImage formats",
            legacy_bin.display()
        );
    }
}
