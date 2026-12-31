use gpui::{AppContext, Context, KeyDownEvent, ScrollHandle, Window};

use crate::{PaneFlowApp, SettingsSection, config_writer, keybindings};

fn notifications_with(
    held: paneflow_config::schema::NotificationsConfig,
    key: &str,
    value: serde_json::Value,
) -> serde_json::Value {
    let mut block = match serde_json::to_value(held) {
        Ok(serde_json::Value::Object(block)) => block,
        _ => serde_json::Map::new(),
    };
    block.retain(|_, held| !held.is_null());
    block.insert(key.to_string(), value);
    serde_json::Value::Object(block)
}

fn with_missing_rights(
    outcome: config_writer::SettingWrite,
) -> (
    config_writer::SettingWrite,
    Option<paneflow_home::MissingRights>,
) {
    let missing = (outcome == config_writer::SettingWrite::Failed)
        .then(config_writer::missing_rights)
        .flatten();
    (outcome, missing)
}

impl PaneFlowApp {
    pub(crate) fn open_settings_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_at(SettingsSection::General, window, cx);
    }

    pub(crate) fn open_settings_at(
        &mut self,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace_menu_open = None;
        self.tab_strip.close_sidebar();
        self.settings_section = Some(section);
        self.reset_settings_scroll();
        self.terminal_dropdown = None;
        self.general_dropdown = None;
        self.shells_page.close();
        self.workspace_template_dropdown = None;
        self.workspace_template_detail_open = false;
        self.workspace_template_delete_armed = false;
        self.agent_profile_editor = None;
        self.agent_account_namer = None;
        self.agent_settings_dialog = None;
        self.agent_profile_menu = None;
        self.space_name_editor = None;
        self.space_delete_armed = None;
        self.space_detail = None;
        self.space_account_menu = None;
        self.space_avatar_import.error = None;
        self.space_env_editor = None;
        self.font_dropdown_open = false;
        self.font_search.clear();
        self.clear_settings_search(cx);
        self.reset_shortcut_search(cx);
        if section == SettingsSection::Shortcuts {
            self.rebuild_shortcut_rows(cx);
        }
        if section == SettingsSection::Agents {
            self.probe_agent_versions(cx);
            self.refresh_integration_status(cx);
            self.refresh_usage_inventory(true, cx);
            self.check_agent_accounts(cx);
        }
        if section == SettingsSection::Spaces {
            self.refresh_space_integration_status(cx);
            self.refresh_integration_status(cx);
            self.refresh_usage_inventory(true, cx);
            self.check_agent_accounts(cx);
        }
        if section == SettingsSection::Shells {
            self.seed_startup_command(cx);
        }
        if section == SettingsSection::Devices {
            self.open_devices(cx);
        }
        if section == SettingsSection::Usage {
            self.open_usage_page(cx);
        }
        if section == SettingsSection::Worktrees {
            self.refresh_worktree_listings(cx);
        }
        self.settings_focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_section = None;
        self.reset_shortcut_search(cx);
        self.font_dropdown_open = false;
        self.font_search.clear();
        self.terminal_dropdown = None;
        self.general_dropdown = None;
        self.shells_page.close();
        self.workspace_template_dropdown = None;
        self.workspace_template_detail_open = false;
        self.workspace_template_delete_armed = false;
        self.agent_profile_editor = None;
        self.agent_account_namer = None;
        self.agent_settings_dialog = None;
        self.agent_profile_menu = None;
        self.space_name_editor = None;
        self.space_delete_armed = None;
        self.space_detail = None;
        self.space_account_menu = None;
        self.space_avatar_import.error = None;
        self.space_env_editor = None;
        self.clear_settings_search(cx);
        if self.recording_shortcut.is_some() {
            self.cancel_shortcut_recording();
        }
    }

    pub(crate) fn cancel_shortcut_recording(&mut self) {
        self.recording_shortcut = None;
        self.shortcut_conflict = None;
    }

    pub(crate) fn start_shortcut_recording(&mut self, action_name: &'static str) {
        self.recording_shortcut = Some(action_name);
        self.shortcut_conflict = None;
    }

    fn shortcut_owner(&self, key: &str, asking: &str) -> Option<String> {
        self.effective_shortcuts
            .iter()
            .filter(|entry| entry.action_name != asking)
            .find(|entry| {
                entry
                    .raw_key
                    .iter()
                    .chain(entry.extra_raw_keys.iter())
                    .any(|raw| keybindings::keystrokes_conflict(raw, key))
            })
            .map(
                |entry| match self.lua_config.shortcuts.init_lua_source(key) {
                    Some(source) => format!("{} ({source})", entry.description),
                    None => entry.description.clone(),
                },
            )
    }

    pub(crate) fn drop_outdated_shortcut_conflict(&mut self) {
        let (Some(action), Some(conflict)) = (self.recording_shortcut, &self.shortcut_conflict)
        else {
            return;
        };
        if self.shortcut_owner(&conflict.key, action).as_ref() != Some(&conflict.owner) {
            self.shortcut_conflict = None;
        }
    }

    pub(crate) fn persist_shortcut_change(
        &mut self,
        write: impl FnOnce() -> bool + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.cancel_shortcut_recording();
        cx.spawn(async move |this, cx| {
            let saved = smol::unblock(move || {
                if write() {
                    Ok(paneflow_config::loader::load_config())
                } else {
                    Err(config_writer::missing_rights())
                }
            })
            .await;
            let _ = this.update(cx, |app, cx| {
                match saved {
                    Ok(config) => app.apply_saved_shortcuts(config, cx),
                    Err(missing) => app.show_unsaved_toast("Could not save shortcut", missing, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn apply_saved_shortcuts(
        &mut self,
        config: paneflow_config::schema::PaneFlowConfig,
        cx: &mut Context<Self>,
    ) {
        self.cached_config.shortcuts = config.shortcuts;
        crate::config_snapshot::publish(&self.cached_config, cx);
        self.rebuild_shortcut_rows(cx);
    }

    pub(crate) fn reset_settings_scroll(&mut self) {
        self.settings_scroll = ScrollHandle::new();
        self.settings_glide.content_replaced();
    }

    fn clear_settings_search(&mut self, cx: &mut Context<Self>) {
        self.settings_search_input.update(cx, |inp, cx| {
            inp.clear(cx);
        });
    }
}

pub(crate) struct PendingSetting {
    sequence: u64,
    nested: bool,
    key: &'static str,
    value: serde_json::Value,
}

fn pending_setting_slot(nested: bool, key: &str) -> String {
    if nested {
        format!("terminal.{key}")
    } else {
        key.to_string()
    }
}

pub(crate) fn overlay_pending_settings<'a>(
    config: paneflow_config::schema::PaneFlowConfig,
    pending: impl IntoIterator<Item = &'a PendingSetting>,
) -> paneflow_config::schema::PaneFlowConfig {
    let mut pending: Vec<&PendingSetting> = pending.into_iter().collect();
    pending.sort_by_key(|setting| setting.sequence);
    pending.into_iter().fold(config, |config, setting| {
        config_writer::with_field(&config, setting.nested, setting.key, setting.value.clone())
            .unwrap_or(config)
    })
}

pub(crate) fn config_after_background_style_save(
    config: &paneflow_config::schema::PaneFlowConfig,
    style: paneflow_config::schema::BackgroundStyle,
    outcome: config_writer::SettingWrite,
    latest: bool,
) -> Option<paneflow_config::schema::PaneFlowConfig> {
    if outcome != config_writer::SettingWrite::Written || !latest {
        return None;
    }
    let mut next = config.clone();
    next.set_background_style(style);
    Some(next)
}

impl PaneFlowApp {
    pub(crate) fn persist_setting(
        &mut self,
        nested: bool,
        key: &'static str,
        value: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        self.persist_setting_with(nested, key, value, None, cx);
    }

    pub(crate) fn persist_setting_or_revert(
        &mut self,
        nested: bool,
        key: &'static str,
        value: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        let stored = config_writer::stored_field(&self.cached_config, key);
        self.persist_setting_with(nested, key, value, Some(stored), cx);
    }

    fn persist_setting_with(
        &mut self,
        nested: bool,
        key: &'static str,
        value: serde_json::Value,
        revert_to: Option<serde_json::Value>,
        cx: &mut Context<Self>,
    ) {
        let default_shell_changed = !nested
            && key == "default_shell"
            && normalized_shell_setting(self.cached_config.default_shell.as_deref())
                != normalized_shell_setting(value.as_str());
        let next = match config_writer::with_field(&self.cached_config, nested, key, value.clone())
        {
            Ok(next) => next,
            Err(_) => {
                self.show_toast(format!("Could not save setting: {key}"), cx);
                return;
            }
        };
        self.cached_config = next;
        crate::config_snapshot::publish(&self.cached_config, cx);
        self.refresh_usage_inventory(false, cx);
        if crate::terminal::element::apply_font_config(&self.cached_config) {
            for ws in &self.workspaces {
                ws.propagate_config(&self.cached_config, cx);
            }
        }
        self.apply_setting_effects(nested, key, cx);
        if default_shell_changed {
            self.handle_default_shell_changed(cx);
        }
        cx.notify();
        let sequence = config_writer::next_setting_sequence();
        let slot = pending_setting_slot(nested, key);
        self.pending_settings.insert(
            slot.clone(),
            PendingSetting {
                sequence,
                nested,
                key,
                value: value.clone(),
            },
        );
        cx.spawn(async move |this, cx| {
            let (outcome, missing) = smol::unblock(move || {
                with_missing_rights(config_writer::save_setting_ordered(
                    nested, key, value, sequence,
                ))
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .pending_settings
                    .get(&slot)
                    .is_some_and(|pending| pending.sequence == sequence)
                {
                    this.pending_settings.remove(&slot);
                }
                if outcome == config_writer::SettingWrite::Failed {
                    match config_writer::config_after_failed_write(
                        &this.cached_config,
                        nested,
                        key,
                        revert_to,
                    ) {
                        Some(restored) => {
                            log::warn!("settings: failed to persist {key}; kept the stored value");
                            this.cached_config = restored;
                            crate::config_snapshot::publish(&this.cached_config, cx);
                            this.apply_setting_effects(nested, key, cx);
                            cx.notify();
                        }
                        None => log::warn!(
                            "settings: failed to persist {key}; choice is in-memory only this session"
                        ),
                    }
                    this.show_unsaved_toast(
                        format!("Could not save setting: {key}"),
                        missing,
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    fn apply_setting_effects(&mut self, nested: bool, key: &str, cx: &mut Context<Self>) {
        if !nested && matches!(key, "background_style" | "glass_panes" | "interface_style") {
            for ws in &self.workspaces {
                ws.propagate_config(&self.cached_config, cx);
            }
        }
        if nested && terminal_key_repaints_open_terminals(key) {
            for ws in &self.workspaces {
                ws.propagate_config(&self.cached_config, cx);
            }
        }
        if !nested && key == "adaptive_color_palette" {
            crate::theme::publish_theme_generation(cx);
        }
        if !nested && key == "reduce_motion" {
            crate::ui_primitives::set_reduce_motion(self.cached_config.reduce_motion_enabled(), cx);
        }
        if !nested && key == "interface_style" {
            crate::ui_primitives::interface_style::set_interface_style(
                self.cached_config.resolved_interface_style(),
                cx,
            );
        }
        if !nested && key == "show_tray_icon" {
            crate::tray::follow_setting(&self.cached_config);
        }
        if !nested && key == "app_icon" {
            crate::app_icon::apply(self.cached_config.resolved_app_icon(), cx);
        }
        if !nested && key == "editor" {
            self.apply_editor_display(cx);
        }
        if !nested && key == "worktrees" {
            crate::workspace::worktree::set_worktrees_root(self.cached_config.worktrees.dir_path());
        }
    }

    pub(crate) fn persist_background_style(
        &mut self,
        style: paneflow_config::schema::BackgroundStyle,
        cx: &mut Context<Self>,
    ) {
        let sequence = config_writer::next_setting_sequence();
        self.background_style_save_sequence = sequence;
        cx.spawn(async move |this, cx| {
            let (outcome, missing) = smol::unblock(move || {
                with_missing_rights(config_writer::save_background_style_ordered(
                    style, sequence,
                ))
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.finish_background_style_save(style, sequence, outcome, missing, cx);
            });
        })
        .detach();
    }

    fn finish_background_style_save(
        &mut self,
        style: paneflow_config::schema::BackgroundStyle,
        sequence: u64,
        outcome: config_writer::SettingWrite,
        missing: Option<paneflow_home::MissingRights>,
        cx: &mut Context<Self>,
    ) {
        if outcome == config_writer::SettingWrite::Failed {
            log::warn!("settings: failed to persist background_style; keeping the previous style");
            self.show_unsaved_toast("Could not save the background style", missing, cx);
            return;
        }
        let latest = self.background_style_save_sequence == sequence;
        let Some(next) =
            config_after_background_style_save(&self.cached_config, style, outcome, latest)
        else {
            return;
        };
        self.cached_config = next;
        crate::config_snapshot::publish(&self.cached_config, cx);
        self.apply_setting_effects(false, "background_style", cx);
        cx.notify();
    }

    pub(crate) fn handle_default_shell_changed(&mut self, cx: &mut Context<Self>) {
        self.show_toast("Shell updated. New terminals will use it.", cx);
    }

    pub(crate) fn persist_notification_setting(
        &mut self,
        key: &str,
        value: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        let notifications = notifications_with(self.cached_config.notifications, key, value);
        self.persist_setting(false, "notifications", notifications, cx);
    }

    pub(crate) fn handle_settings_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.keystroke.modifiers;
        if self.settings_section == Some(SettingsSection::Usage)
            && event.keystroke.key == "tab"
            && !(modifiers.control || modifiers.alt || modifiers.platform)
        {
            self.step_usage_focus(!modifiers.shift, window, cx);
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key == "tab"
            && !(modifiers.control || modifiers.alt || modifiers.platform)
            && self.recording_shortcut.is_none()
            && !self.font_dropdown_open
        {
            if modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.font_dropdown_open {
            let key = event.keystroke.key.as_str();
            match key {
                "escape" => {
                    self.font_dropdown_open = false;
                    self.font_search.clear();
                    cx.notify();
                }
                "backspace" => {
                    self.font_search.pop();
                    cx.notify();
                }
                "enter" => self.pick_first_matching_font(cx),
                "tab" => {}
                _ => {
                    if let Some(ch) = &event.keystroke.key_char
                        && crate::settings::tabs::terminal::font_search_accepts(ch)
                        && !event.keystroke.modifiers.control
                        && !event.keystroke.modifiers.platform
                    {
                        self.font_search.push_str(ch);
                        cx.notify();
                    }
                }
            }
            return;
        }

        if event.keystroke.key == "escape" && self.recording_shortcut.is_none() {
            match settings_escape_target(SettingsOverlays {
                terminal_dropdown: self.terminal_dropdown.is_some(),
                general_dropdown: self.general_dropdown.is_some(),
                workspace_template_dropdown: self.workspace_template_dropdown.is_some(),
                agent_profile_menu: self.agent_profile_menu.is_some(),
                agent_dialog: self.agent_dialog_is_open(),
                shell_dialog: self.shells_page.dialog.is_some(),
                space_detail: self.settings_section == Some(SettingsSection::Spaces)
                    && self.space_detail.is_some(),
                workspace_template_detail: self.settings_section
                    == Some(SettingsSection::Workspaces)
                    && self.workspace_template_detail_open,
            }) {
                SettingsEscape::TerminalDropdown => self.terminal_dropdown = None,
                SettingsEscape::GeneralDropdown => self.general_dropdown = None,
                SettingsEscape::WorkspaceTemplateDropdown => {
                    self.workspace_template_dropdown = None;
                }
                SettingsEscape::AgentProfileMenu => self.close_agent_profile_menu(cx),
                SettingsEscape::AgentDialog => self.dismiss_agent_dialog_layer(window, cx),
                SettingsEscape::ShellDialog => self.close_shell_dialog(window, cx),
                SettingsEscape::SpaceDetail => self.step_back_from_space_detail(window, cx),
                SettingsEscape::WorkspaceTemplateDetail => {
                    self.step_back_from_workspace_template(window, cx);
                }
                SettingsEscape::CloseSettings => self.close_settings(cx),
            }
            cx.notify();
        }
    }

    fn pick_first_matching_font(&mut self, cx: &mut Context<Self>) {
        use crate::settings::tabs::terminal::{FontMatches, FontPick};

        let default_font = crate::terminal::element::resolve_font_family(None);
        let value = match FontMatches::new(
            &self.terminal_font_names(),
            &default_font,
            &self.font_search,
        )
        .first()
        {
            Some(FontPick::Default) => serde_json::Value::Null,
            Some(FontPick::Named(name)) => serde_json::Value::String(name.to_string()),
            None => return,
        };
        self.font_dropdown_open = false;
        self.font_search.clear();
        self.persist_setting(false, "font_family", value, cx);
    }

    pub(crate) fn intercept_shortcut_keystroke(
        &mut self,
        keystroke: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.settings_section != Some(SettingsSection::Shortcuts) {
            return false;
        }
        if keybindings::is_bare_modifier(keystroke) {
            return false;
        }

        if self.recording_shortcut.is_some() {
            if self
                .settings_search_input
                .read(cx)
                .focus_handle
                .is_focused(window)
                || self.shortcut_search_focused(window, cx)
            {
                self.cancel_shortcut_recording();
                cx.notify();
                return false;
            }
            self.handle_shortcut_recording(keystroke, window, cx);
            cx.notify();
            return true;
        }

        self.handle_shortcut_page_key(keystroke, window, cx)
    }

    pub(crate) fn handle_shortcut_recording(
        &mut self,
        keystroke: &gpui::Keystroke,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(action_name) = self.recording_shortcut else {
            return;
        };

        if keybindings::is_bare_modifier(keystroke) {
            return;
        }

        if keystroke.key == "escape" {
            self.cancel_shortcut_recording();
            cx.notify();
            return;
        }

        if !self
            .effective_shortcuts
            .iter()
            .any(|entry| entry.action_name == action_name)
        {
            self.cancel_shortcut_recording();
            cx.notify();
            return;
        }

        let unassigns = matches!(keystroke.key.as_str(), "backspace" | "delete")
            && !keystroke.modifiers.modified();
        if unassigns {
            let endpoint = crate::control_link::current_endpoint();
            self.persist_shortcut_change(
                move || match super::lua_config::keys_init_lua_gives_to_others(
                    endpoint.as_deref(),
                    action_name,
                ) {
                    Ok(held) => config_writer::unassign_shortcut(action_name, &held),
                    Err(error) => {
                        log::warn!("paneflow: cannot read the shortcuts of init.lua: {error}");
                        false
                    }
                },
                cx,
            );
            return;
        }

        if let Some(lost) = keybindings::digit_shortcut_lost_to_text(keystroke, cx) {
            let shown = keybindings::format_keystroke(&lost.unparse(keybindings::host_os()));
            self.shortcut_conflict = None;
            self.show_toast(
                format!("{shown} types a character on this keyboard. Press another shortcut."),
                cx,
            );
            return;
        }

        let new_key = self
            .lua_config
            .shortcuts
            .name_to_save(&keybindings::TypedShortcut::read(keystroke, cx));
        let confirmed = self
            .shortcut_conflict
            .as_ref()
            .is_some_and(|conflict| keybindings::keystrokes_conflict(&conflict.key, &new_key));
        if !confirmed && let Some(owner) = self.shortcut_owner(&new_key, action_name) {
            self.shortcut_conflict = Some(crate::settings::tabs::shortcuts::ShortcutConflict {
                label: self.lua_config.shortcuts.shown(&new_key, cx),
                key: new_key,
                owner,
            });
            cx.notify();
            return;
        }

        self.persist_shortcut_change(
            move || config_writer::save_shortcut_checked(&new_key, action_name),
            cx,
        );
    }

    pub(crate) fn process_config_changes(&mut self, cx: &mut Context<Self>) {
        let new_config = self
            .pending_config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(config) = new_config {
            let config = overlay_pending_settings(config, self.pending_settings.values());
            if self.recording_shortcut.is_some() {
                self.cancel_shortcut_recording();
            }
            crate::terminal::element::apply_font_config(&config);
            let default_shell_changed =
                super::settings::normalized_shell_setting(
                    self.cached_config.default_shell.as_deref(),
                ) != super::settings::normalized_shell_setting(config.default_shell.as_deref());
            let knows_a_workspace =
                !self.workspaces.is_empty() || !self.recent_workspaces.is_empty();
            let theme_mode = self.onboarding.theme_mode(&config, knows_a_workspace);
            crate::theme::set_active_theme(config.theme.as_deref());
            self.reconcile_telemetry_consent(&config, cx);
            crate::workspace::worktree::set_worktrees_root(config.worktrees.dir_path());
            self.cached_config = config;
            crate::config_snapshot::publish(&self.cached_config, cx);
            self.theme_mode = theme_mode;
            self.sync_active_theme(cx.window_appearance(), cx);
            crate::ui_primitives::set_reduce_motion(self.cached_config.reduce_motion_enabled(), cx);
            crate::ui_primitives::interface_style::set_interface_style(
                self.cached_config.resolved_interface_style(),
                cx,
            );
            crate::app_icon::apply(self.cached_config.resolved_app_icon(), cx);
            crate::tray::follow_setting(&self.cached_config);
            self.apply_editor_display(cx);
            if default_shell_changed {
                self.handle_default_shell_changed(cx);
            }
            for ws in &self.workspaces {
                ws.propagate_config(&self.cached_config, cx);
            }
            self.reconcile_spaces_with_config(cx);
            self.refresh_usage_inventory(false, cx);
            cx.notify();
        }

        crate::theme::publish_theme_generation(cx);
    }

    fn reconcile_telemetry_consent(
        &mut self,
        config: &paneflow_config::schema::PaneFlowConfig,
        cx: &mut Context<Self>,
    ) {
        let new_enabled = config.telemetry.as_ref().and_then(|t| t.enabled);
        let decision = reconcile_telemetry(self.telemetry_enabled_last, new_enabled);
        if !decision.rebuild {
            return;
        }

        let consent = crate::telemetry::client::TelemetryConsent::from_config(new_enabled);
        let (api_key, host) = super::telemetry_events::posthog_endpoint();
        let deactivating_telemetry = std::sync::Arc::clone(&self.telemetry);
        deactivating_telemetry.disable();
        cx.background_spawn(async move {
            smol::unblock(move || deactivating_telemetry.deactivate()).await;
        })
        .detach();
        let (telemetry_client, _) =
            crate::telemetry::client::TelemetryClient::from_consent(consent, api_key, host, || {
                (crate::telemetry::id::telemetry_id(), false)
            });
        let telemetry = std::sync::Arc::new(telemetry_client);
        self.telemetry = std::sync::Arc::clone(&telemetry);
        Self::spawn_telemetry_flusher(telemetry, cx);

        if decision.reenabled {
            self.telemetry
                .capture(crate::telemetry::event::TelemetryEvent::telemetry_reenabled());
        }

        self.telemetry_enabled_last = new_enabled;

        if let Some(msg) = decision.toast_msg {
            self.show_toast(msg, cx);
        }
    }
}

#[derive(Clone, Copy, Default)]
struct SettingsOverlays {
    terminal_dropdown: bool,
    general_dropdown: bool,
    workspace_template_dropdown: bool,
    agent_profile_menu: bool,
    agent_dialog: bool,
    shell_dialog: bool,
    space_detail: bool,
    workspace_template_detail: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsEscape {
    TerminalDropdown,
    GeneralDropdown,
    WorkspaceTemplateDropdown,
    AgentProfileMenu,
    AgentDialog,
    ShellDialog,
    SpaceDetail,
    WorkspaceTemplateDetail,
    CloseSettings,
}

fn settings_escape_target(open: SettingsOverlays) -> SettingsEscape {
    if open.terminal_dropdown {
        SettingsEscape::TerminalDropdown
    } else if open.general_dropdown {
        SettingsEscape::GeneralDropdown
    } else if open.workspace_template_dropdown {
        SettingsEscape::WorkspaceTemplateDropdown
    } else if open.agent_profile_menu {
        SettingsEscape::AgentProfileMenu
    } else if open.agent_dialog {
        SettingsEscape::AgentDialog
    } else if open.shell_dialog {
        SettingsEscape::ShellDialog
    } else if open.space_detail {
        SettingsEscape::SpaceDetail
    } else if open.workspace_template_detail {
        SettingsEscape::WorkspaceTemplateDetail
    } else {
        SettingsEscape::CloseSettings
    }
}

pub(crate) fn normalized_shell_setting(shell: Option<&str>) -> &str {
    shell.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("")
}

fn terminal_key_repaints_open_terminals(key: &str) -> bool {
    matches!(
        key,
        "integrated_glyphs"
            | "color_emoji"
            | "cursor_color"
            | "minimum_contrast"
            | "smooth_cursor_movement"
            | "cursor_rounded"
            | "cursor_shader"
    )
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TelemetryReconciliation {
    pub rebuild: bool,
    pub reenabled: bool,
    pub toast_msg: Option<&'static str>,
}

pub(crate) fn reconcile_telemetry(old: Option<bool>, new: Option<bool>) -> TelemetryReconciliation {
    if old == new {
        return TelemetryReconciliation {
            rebuild: false,
            reenabled: false,
            toast_msg: None,
        };
    }
    let toast_msg = Some(match new {
        Some(true) => "Telemetry enabled",
        Some(false) => "Telemetry disabled",
        None => "Telemetry: you will be asked again at the next launch",
    });
    TelemetryReconciliation {
        rebuild: true,
        reenabled: old == Some(false) && new == Some(true),
        toast_msg,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notification_setting_joins_the_chosen_ones_without_writing_the_defaults() {
        let held = paneflow_config::schema::NotificationsConfig {
            volume: Some(0.7),
            terminal_bell: Some(true),
            ..Default::default()
        };
        let block = notifications_with(held, "terminal_bell", serde_json::json!(false));
        assert_eq!(
            block,
            serde_json::json!({"volume": 0.7, "terminal_bell": false})
        );
        let next = crate::config_writer::with_field(
            &paneflow_config::schema::PaneFlowConfig::default(),
            false,
            "notifications",
            block,
        )
        .expect("a kept block");
        assert_eq!(next.notifications.volume(), 0.7);
        assert!(!next.notifications.terminal_bell_enabled());
    }

    #[test]
    fn a_background_style_reaches_memory_only_after_its_latest_save_is_written() {
        use config_writer::SettingWrite;
        use paneflow_config::schema::{BackgroundStyle, PaneFlowConfig};

        let mut legacy = crate::config_writer::legacy_blended_config();
        legacy.insert("theme".into(), serde_json::json!("One Dark"));
        let current: PaneFlowConfig =
            serde_json::from_value(serde_json::Value::Object(legacy)).unwrap();

        for outcome in [SettingWrite::Failed, SettingWrite::Superseded] {
            for latest in [true, false] {
                assert_eq!(
                    config_after_background_style_save(
                        &current,
                        BackgroundStyle::Themed,
                        outcome,
                        latest
                    ),
                    None,
                    "{outcome:?} must leave the in-memory config unchanged"
                );
            }
        }
        assert_eq!(
            config_after_background_style_save(
                &current,
                BackgroundStyle::Themed,
                SettingWrite::Written,
                false
            ),
            None,
            "a newer pick is still in flight"
        );

        let next = config_after_background_style_save(
            &current,
            BackgroundStyle::Themed,
            SettingWrite::Written,
            true,
        )
        .unwrap();
        assert_eq!(next.resolved_background_style(), BackgroundStyle::Themed);
        assert_eq!(next.background_style, Some(BackgroundStyle::Themed));
        let written = serde_json::to_value(&next).unwrap();
        for key in PaneFlowConfig::LEGACY_BACKGROUND_STYLE_KEYS {
            assert!(written[key].is_null(), "{key} survived: {written}");
        }
        assert_eq!(next.theme.as_deref(), Some("One Dark"));
    }

    #[test]
    fn escape_closes_an_open_dropdown_before_settings() {
        let appearance_open = SettingsOverlays {
            general_dropdown: true,
            ..SettingsOverlays::default()
        };
        assert_eq!(
            settings_escape_target(appearance_open),
            SettingsEscape::GeneralDropdown
        );
        assert_eq!(
            settings_escape_target(SettingsOverlays::default()),
            SettingsEscape::CloseSettings
        );
        let template_open = SettingsOverlays {
            workspace_template_dropdown: true,
            ..SettingsOverlays::default()
        };
        assert_eq!(
            settings_escape_target(template_open),
            SettingsEscape::WorkspaceTemplateDropdown
        );
        let space_open = SettingsOverlays {
            space_detail: true,
            ..SettingsOverlays::default()
        };
        assert_eq!(
            settings_escape_target(space_open),
            SettingsEscape::SpaceDetail
        );
        let template_detail = SettingsOverlays {
            workspace_template_detail: true,
            ..SettingsOverlays::default()
        };
        assert_eq!(
            settings_escape_target(template_detail),
            SettingsEscape::WorkspaceTemplateDetail
        );
        let agent_dialog = SettingsOverlays {
            agent_dialog: true,
            ..SettingsOverlays::default()
        };
        assert_eq!(
            settings_escape_target(agent_dialog),
            SettingsEscape::AgentDialog
        );
        let profile_menu_on_agents = SettingsOverlays {
            agent_profile_menu: true,
            agent_dialog: true,
            ..SettingsOverlays::default()
        };
        assert_eq!(
            settings_escape_target(profile_menu_on_agents),
            SettingsEscape::AgentProfileMenu
        );
        let agent_menu_over_template = SettingsOverlays {
            workspace_template_dropdown: true,
            workspace_template_detail: true,
            ..SettingsOverlays::default()
        };
        assert_eq!(
            settings_escape_target(agent_menu_over_template),
            SettingsEscape::WorkspaceTemplateDropdown
        );
    }

    #[test]
    fn every_hot_reloading_terminal_key_reaches_the_open_terminals() {
        for key in [
            "integrated_glyphs",
            "color_emoji",
            "cursor_color",
            "minimum_contrast",
            "smooth_cursor_movement",
            "cursor_rounded",
            "cursor_shader",
        ] {
            assert!(terminal_key_repaints_open_terminals(key), "{key}");
        }
        assert!(!terminal_key_repaints_open_terminals("cursor_shape"));
        assert!(!terminal_key_repaints_open_terminals("scrollback_lines"));
    }

    #[test]
    fn the_settings_ladder_rewrites_the_resolved_threshold_through_the_config_writer() {
        let config = paneflow_config::schema::PaneFlowConfig::default();
        let off = config_writer::with_field(
            &config,
            true,
            "minimum_contrast",
            crate::settings::tabs::terminal::minimum_contrast_setting(1),
        )
        .expect("a valid contrast step");
        let terminal = off.terminal.clone().unwrap_or_default();
        assert_eq!(terminal.resolved_minimum_contrast(), 0.0);

        let auto = config_writer::with_field(
            &off,
            true,
            "minimum_contrast",
            crate::settings::tabs::terminal::minimum_contrast_setting(0),
        )
        .expect("auto is a valid step");
        assert_eq!(
            auto.terminal
                .clone()
                .unwrap_or_default()
                .resolved_minimum_contrast(),
            paneflow_config::schema::TerminalConfig::DEFAULT_MINIMUM_CONTRAST
        );
    }

    #[test]
    fn a_reload_from_an_older_write_keeps_the_newer_value_in_memory() {
        let on_disk = config_writer::with_field(
            &paneflow_config::schema::PaneFlowConfig::default(),
            false,
            "font_size",
            serde_json::json!(14.0),
        )
        .expect("a font size");
        let pending = [
            PendingSetting {
                sequence: 8,
                nested: false,
                key: "font_size",
                value: serde_json::json!(16.0),
            },
            PendingSetting {
                sequence: 7,
                nested: false,
                key: "font_size",
                value: serde_json::json!(15.0),
            },
        ];

        let merged = overlay_pending_settings(on_disk, pending.iter());

        assert_eq!(
            merged.font_size,
            Some(16.0),
            "the second stepper click still shows after the first write reloads"
        );
    }

    #[test]
    fn identical_state_is_a_noop() {
        for state in [None, Some(false), Some(true)] {
            let r = reconcile_telemetry(state, state);
            assert!(!r.rebuild, "no rebuild for identical {state:?}");
            assert!(!r.reenabled);
            assert!(r.toast_msg.is_none());
        }
    }

    #[test]
    fn none_to_some_true_rebuilds_but_does_not_flag_reenabled() {
        let r = reconcile_telemetry(None, Some(true));
        assert!(r.rebuild);
        assert!(
            !r.reenabled,
            "first-ever consent (None → true) is not a re-enable"
        );
        assert_eq!(r.toast_msg, Some("Telemetry enabled"));
    }

    #[test]
    fn none_to_some_false_rebuilds() {
        let r = reconcile_telemetry(None, Some(false));
        assert!(r.rebuild);
        assert!(!r.reenabled);
        assert_eq!(r.toast_msg, Some("Telemetry disabled"));
    }

    #[test]
    fn some_false_to_some_true_flags_reenabled() {
        let r = reconcile_telemetry(Some(false), Some(true));
        assert!(r.rebuild);
        assert!(
            r.reenabled,
            "opted-out → opted-in is the only transition that emits telemetry_reenabled"
        );
        assert_eq!(r.toast_msg, Some("Telemetry enabled"));
    }

    #[test]
    fn some_true_to_some_false_rebuilds_no_reenabled() {
        let r = reconcile_telemetry(Some(true), Some(false));
        assert!(r.rebuild);
        assert!(!r.reenabled);
        assert_eq!(r.toast_msg, Some("Telemetry disabled"));
    }

    #[test]
    fn some_true_to_none_rebuilds() {
        let r = reconcile_telemetry(Some(true), None);
        assert!(r.rebuild);
        assert!(!r.reenabled);
        assert_eq!(
            r.toast_msg,
            Some("Telemetry: you will be asked again at the next launch")
        );
    }

    #[test]
    fn some_false_to_none_rebuilds_no_reenabled() {
        let r = reconcile_telemetry(Some(false), None);
        assert!(r.rebuild);
        assert!(!r.reenabled);
        assert_eq!(
            r.toast_msg,
            Some("Telemetry: you will be asked again at the next launch")
        );
    }
}
