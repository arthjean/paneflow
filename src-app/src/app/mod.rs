pub mod about_dialog;
pub mod actions;
pub(crate) mod activity;
pub(crate) mod agent_send;
pub mod agent_status;
pub mod attention;
pub mod bootstrap;
pub mod branch_prompt;
pub mod cli_diff_dock;
pub mod clone_bubble;
pub mod clone_repo;
pub mod close_policy;
pub mod command_palette;
pub mod constants;
pub(crate) mod conversation_restore;
pub mod custom_buttons_modal;
pub(crate) mod declared_status;
pub mod diff_dock;
pub mod drag;
pub mod event_handlers;
#[cfg(test)]
pub(crate) mod fake_host;
pub mod file_finder;
pub mod files_git;
pub mod files_sidebar;
pub mod files_tree;
pub mod fleet_search;
pub(crate) mod floating_panes;
pub(crate) mod host_agents;
pub(crate) mod hosted_sessions;
pub mod ipc_handler;
pub(crate) mod kept_worktrees;
pub(crate) mod key_modes;
pub(crate) mod layout_bridge;
#[cfg(test)]
pub(crate) mod layout_pins;
pub(crate) mod lua_config;
#[cfg(any(target_os = "macos", test))]
pub mod macos_menu;
pub(crate) mod menu_icons;
pub mod notifications;
pub(crate) mod onboarding;
pub(crate) mod opened_pages;
pub(crate) mod pane_motion;
pub mod pane_palette;
pub(crate) mod pane_rearrange;
pub(crate) mod pane_seen;
pub(crate) mod port_forwards;
pub(crate) mod prompts;
pub mod pull_request;
pub(crate) mod quick_look;
pub mod quit_dialog;
pub mod recents;
pub(crate) mod remote_files;
pub(crate) mod remote_hosts;
pub mod render;
pub mod self_update_flow;
pub mod server_restart;
pub mod server_wait;
pub mod session;
pub(crate) mod set_aside_dialog;
pub mod settings;
pub(crate) mod shells;
pub mod sidebar;
pub mod sidebar_actions_menu;
pub(crate) mod spaces;
pub(crate) mod star_prompt;
pub(crate) mod status_alerts;
pub(crate) mod surface_creator;
pub mod system_info_dialog;
pub mod tab_worktree;
pub(crate) mod taskbar_badge;
pub mod telemetry_events;
pub(crate) mod terminal_links;
pub mod theme_selection;
pub mod title_bar_menus;
mod tray_commands;
pub mod unsaved_dialog;
pub(crate) mod usage;
pub(crate) mod wake;
pub mod welcome;
pub mod win_timer;
pub mod window;
pub mod workspace_links;
pub mod workspace_ops;
pub mod worktree_remove;

pub(crate) fn plural(count: usize, one: &str, many: &str) -> String {
    if count == 1 {
        format!("{count} {one}")
    } else {
        format!("{count} {many}")
    }
}
