#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::unwrap_in_result,
        clippy::panic,
        clippy::disallowed_methods
    )
)]

use paneflow_agents::launcher as agent_launcher;
#[cfg(all(test, windows))]
#[path = "../../crates/test_support/administrator_files.rs"]
mod administrator_files;
mod agent_resume;
mod agent_sessions;
mod agent_updates;
mod agents;
use paneflow_agents::session as ai_types;
#[cfg(test)]
mod allocation_probe;
mod app;
mod app_icon;
mod assets;
mod claude_sessions;
mod codex_sessions;
#[cfg(test)]
#[cfg(target_os = "linux")]
mod color_emoji_raster;
mod command_sessions;
mod config_snapshot;
mod config_writer;
mod control_link;
mod device_svg;
mod diff;
mod editor;
use paneflow_launch::env_expand;
mod external_open;
mod file_icons;
mod file_watch;
mod fonts;
mod frame_policy;
mod fs_probe;
use paneflow_git::command as git_command;
#[cfg(test)]
#[path = "git_command_tests.rs"]
mod git_command_tests;
#[cfg(test)]
use paneflow_git::fixture as git_fixture;
mod goose_sessions;
mod grok_sessions;
mod host_bootstrap;
mod instance;
mod keybindings;
mod keys;
mod launch;
mod launch_cwd;
mod layout;
mod layout_ids;
mod limits;
mod login_shell_env;
mod markdown;
mod opencode_sessions;
mod pane;
mod pane_drag;
mod pane_group;
mod pane_state;
mod pane_text;
mod perform_queue;
mod pi_sessions;
mod probe_log;
#[cfg(test)]
mod redraw_guard;
mod runtime_paths;
mod sandbox_panes;
#[cfg(all(test, target_os = "linux"))]
mod scene_export;
#[cfg(debug_assertions)]
mod scroll_probe;
mod tab_text;
#[cfg(not(debug_assertions))]
use paneflow_scroll as _;
mod search;
mod settings;
#[cfg(target_os = "windows")]
mod shell_item;
mod space_avatar;
mod space_env;
mod startup_trace;
mod surface_ui;
mod system_info;
mod tab_stops;
mod telemetry;
mod terminal;
#[cfg(test)]
mod test_cases;
#[cfg(test)]
mod test_server;
#[cfg(test)]
mod text_wrap_probe;
pub mod theme;
use paneflow_host::tmux_compat;
mod ui_primitives;
mod update;
mod user_clipboard;
mod vibe_sessions;
mod widgets;
mod window_chrome;
mod window_state;
mod windows_app_identity;
mod work_counters;
mod worker_bootstrap;
mod workspace;

use crate::window_chrome::title_bar;

use gpui::{
    App, Context, CursorStyle, Entity, FocusHandle, InteractiveElement, IntoElement, Pixels, Point,
    Render, Styled, Window, WindowBounds, WindowDecorations, WindowOptions, div, prelude::*, px,
};
use gpui_platform::application;

use crate::pane::PaneSurface;
use crate::pane_group::PaneGroup;
use crate::terminal::TerminalView;
use crate::workspace::Workspace;
use launch::run;
use window_chrome::{PanelCorner, panel_corner_mask};

pub use app::actions::*;
pub(crate) use app::bootstrap::warn_if_legacy_run_install;
pub(crate) use app::constants::{
    CLOSED_SESSION_GRACE_MS, RESIZE_BORDER, SIDEBAR_WIDTH, TOAST_HOLD_MS,
};
pub(crate) use app::drag::{TabDrag, WorkspaceDrag, WorkspaceDragPreview};
#[cfg(any(target_os = "macos", test))]
pub(crate) use app::macos_menu::install_macos_menu_action_fallbacks;
#[cfg(target_os = "macos")]
pub(crate) use app::macos_menu::install_macos_menu_bar;
pub(crate) use app::notifications::{Toast, ToastAction};
pub(crate) use app::render::{PRIMARY_SIDEBAR_MIN_ANIMATION_DELTA, SidebarWidthAnimation};
pub(crate) use app::window::*;

struct SelfUpdateState {
    pending_update: update::checker::SharedUpdateSlot,
    check_trigger: update::checker::UpdateCheckTrigger,
    manual_check: Option<crate::app::self_update_flow::ManualUpdateCheck>,
    update_status: Option<update::checker::UpdateStatus>,
    self_update_status: update::SelfUpdateStatus,
    install_method: update::install_method::InstallMethod,
    update_attempt_count: u32,
    download_generation: u64,
    dismissed_version: Option<String>,
    staged_msi: Option<update::windows::msi::StagedMsiUpdate>,
    restart_requested: bool,
}

struct AgentSessionsState {
    sessions_sidebar_open: bool,
    sessions_sidebar_animation: Option<SidebarWidthAnimation>,
    sessions_by_agent: [Vec<agent_sessions::SessionMeta>; agent_sessions::SESSION_AGENT_COUNT],
    sessions_omitted: [usize; agent_sessions::SESSION_AGENT_COUNT],
    sessions_cwd: Option<String>,
    sessions_surface_id: Option<u64>,
    sessions_scroll: gpui::ScrollHandle,
    sessions_scan_generation: u64,
    sessions_selected: usize,
    sessions_focus: FocusHandle,
    sessions_group_collapsed: [bool; agent_sessions::SESSION_AGENT_COUNT],
    sessions_group_show_all: [bool; agent_sessions::SESSION_AGENT_COUNT],
    sessions_scanning: [bool; agent_sessions::SESSION_AGENT_COUNT],
    sessions_in_flight: [Option<(String, u64)>; agent_sessions::SESSION_AGENT_COUNT],
}

struct DiffDockState {
    pub(crate) open: bool,
    pub(crate) data: Option<crate::app::diff_dock::DiffDockData>,
    pub(crate) collapsed: std::collections::HashSet<String>,
    pub(crate) expanded_folds: std::collections::HashSet<String>,
    pub(crate) split: bool,
    pub(crate) generation: u64,
    pub(crate) scroll: gpui::ScrollHandle,
    pub(crate) smooth: crate::widgets::smooth_scroll::SmoothScroll,
    pub(crate) tab_scroll: gpui::ScrollHandle,
    pub(crate) tab_strip_width: std::rc::Rc<std::cell::Cell<f32>>,
    pub(crate) diff_options_menu_open: bool,
    pub(crate) diff_options: crate::diff::DiffOptions,
    pub(crate) diff_new_tab_menu_open: bool,
    pub(crate) picker: bool,
    pub(crate) picked: bool,
    pub(crate) picker_focus: FocusHandle,
    pub(crate) picker_focus_pending: bool,
    pub(crate) deferred_snapshot: Option<String>,
    pub(crate) picker_focus_return: Option<FocusReturn>,
    pub(crate) picker_highlight: Option<usize>,
    pub(crate) changes_tree_open: bool,
    pub(crate) changes_tree_folded: std::collections::HashSet<String>,
    pub(crate) changes_tree_selected: Option<String>,
    pub(crate) changes_tree_bar: crate::widgets::editor_scrollbar::EditorScrollbar,
    pub(crate) changes_tree_scroll: gpui::ScrollHandle,
    pub(crate) owner: Option<u64>,
    pub(crate) parked: std::collections::HashMap<u64, crate::app::cli_diff_dock::DiffDockSlot>,
    pub(crate) diff_tabs: Vec<crate::app::diff_dock::DiffDockTab>,
    pub(crate) diff_active_tab: usize,
    pub(crate) diff_tab_close_armed: Option<(usize, std::time::Instant)>,
    pub(crate) diff_branch_menu: Option<crate::app::diff_dock::DiffBranchMenuState>,
    pub(crate) width: f32,
    pub(crate) maximized: Option<FocusReturn>,
    pub(crate) focus_after_restore: Option<FocusReturn>,
    pub(crate) maximize_animation: Option<SidebarWidthAnimation>,
    pub(crate) reveal_animation: Option<SidebarWidthAnimation>,
    pub(crate) pane_grid_width: std::rc::Rc<std::cell::Cell<f32>>,
    pub(crate) title_bar_zone_left: Option<f32>,
    pub(crate) header_trailing_inset: f32,
    pub(crate) toolbar_clearance: f32,
    pub(crate) tab_bar_edges: std::rc::Rc<std::cell::Cell<(f32, f32)>>,
    pub(crate) resize: Option<(f32, f32, f32)>,
    pub(crate) h_scroll_drag: Option<crate::app::diff_dock::DiffDockHScrollDrag>,
    pub(crate) vertical_scrollbar: crate::widgets::editor_scrollbar::EditorScrollbar,
    pub(crate) h_offsets: std::rc::Rc<Vec<f32>>,
    pub(crate) hover: Option<crate::app::diff_dock::DiffHover>,
    pub(crate) header_hover: Option<usize>,
    pub(crate) tab_menu: Option<crate::app::diff_dock::DiffTabMenu>,
    pub(crate) closed_files: crate::app::diff_dock::ClosedFileTabs,
    pub(crate) file_positions: crate::app::diff_dock::FilePositions,
    pub(crate) crumb_menu: Option<crate::app::diff_dock::CrumbMenu>,
    pub(crate) crumb_generation: u64,
    pub(crate) crumb_scroll: gpui::ScrollHandle,
    pub(crate) crumb_scroll_pending: bool,
    pub(crate) restoring: std::collections::HashMap<u64, paneflow_config::schema::DockSession>,
}

struct PaneFlowApp {
    workspaces: Vec<Workspace>,
    active_idx: usize,
    active_space: Option<paneflow_config::schema::SpaceId>,
    space_last_shown: std::collections::HashMap<Option<paneflow_config::schema::SpaceId>, u64>,
    renaming_tab: Option<TabKey>,
    sidebar_tab_drag: app::sidebar::SidebarTabDrag,
    sidebar_focus: FocusHandle,
    sidebar_cursor: Option<app::sidebar::keyboard::SidebarCursor>,
    sidebar_cursor_bounds: app::sidebar::keyboard::SidebarCursorBounds,
    rename_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    sidebar_filter_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    sidebar_filter_hovered: bool,
    sidebar_row_motion: std::cell::RefCell<app::sidebar::SidebarRowMotion>,
    sidebar_selection: app::sidebar::SidebarSelectionState,
    agents_section: std::cell::RefCell<app::sidebar::AgentsSection>,
    agents_resize_focus: FocusHandle,
    rename_focus_live: bool,
    pending_config:
        std::sync::Arc<std::sync::Mutex<Option<paneflow_config::schema::PaneFlowConfig>>>,
    session_exit_pending: bool,
    cached_config: paneflow_config::schema::PaneFlowConfig,
    app_wake: app::wake::AppWake,
    tmux_teams: tmux_compat::teams::TmuxTeams,
    title_bar: Entity<title_bar::TitleBar>,
    primary_sidebar_animation: Option<SidebarWidthAnimation>,
    sidebar_resize: app::sidebar::SidebarResize,
    density_target: Option<layout::PaneDensity>,
    density_animation: Option<SidebarWidthAnimation>,
    pane_rearrange: Option<app::pane_rearrange::PaneRearrange>,
    pane_motion: Option<app::pane_motion::PaneMotion>,
    floating_windows: app::floating_panes::FloatingWindows,
    pane_grid_bounds: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<Pixels>>>>,
    title_bar_menu_open: Option<Point<Pixels>>,
    git_watcher: Option<file_watch::RecommendedWatcher>,
    git_watch_counts: std::collections::HashMap<std::path::PathBuf, usize>,
    git_probed_at: std::collections::HashMap<String, std::time::Instant>,
    devices: settings::tabs::devices::Devices,
    settings_section: Option<SettingsSection>,
    settings_scroll: gpui::ScrollHandle,
    settings_glide: crate::widgets::smooth_scroll::SmoothScroll,
    settings_search_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    settings_search_motion: std::rc::Rc<std::cell::RefCell<crate::settings::search::SearchMotion>>,
    terminal_dropdown: Option<TerminalDropdown>,
    general_dropdown: Option<GeneralDropdown>,
    workspace_template_dropdown: Option<WorkspaceTemplateDropdown>,
    workspace_template_selected: Option<usize>,
    workspace_template_detail_open: bool,
    workspace_template_selected_pane: usize,
    workspace_template_notice: Option<crate::settings::tabs::workspaces::TemplateNotice>,
    workspace_template_delete_armed: bool,
    workspace_template_name_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    workspace_template_project_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    workspace_pane_name_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    workspace_pane_cwd_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    workspace_pane_command_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    workspace_pane_prompt_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    agent_profile_editor: Option<crate::settings::tabs::agents::AgentProfileEditor>,
    agent_account_namer: Option<crate::settings::tabs::agents::AgentAccountNamer>,
    integration_status: Option<Vec<paneflow_agent_integrations::IntegrationStatus>>,
    integration_busy: Option<String>,
    integration_errors: std::collections::HashMap<String, String>,
    agent_settings_dialog: Option<crate::agent_launcher::TerminalAgent>,
    agent_profile_menu: Option<crate::settings::tabs::agents::AgentProfileMenu>,
    worktree_snapshot_delete_armed: Option<String>,
    folder_trust_armed: Option<std::path::PathBuf>,
    private_reveals: crate::settings::private_text::Reveals,
    agent_account_adding: Option<crate::agent_launcher::TerminalAgent>,
    agent_sign_in: Option<crate::settings::tabs::agents::AgentSignIn>,
    space_account_menu: Option<(
        paneflow_config::schema::SpaceId,
        paneflow_agent_config::usage::accounts::UsageAgent,
    )>,
    agent_sign_in_code_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    agent_dialog_focus: FocusHandle,
    shells_page: crate::app::shells::ShellsPage,
    agent_update_menu_open: Option<crate::agent_launcher::TerminalAgent>,
    agent_updates: std::collections::HashMap<
        crate::agent_launcher::TerminalAgent,
        crate::agent_updates::AgentUpdateState,
    >,
    agent_profile_name_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    agent_account_name_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    space_name_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    space_name_editor: Option<crate::settings::tabs::spaces::SpaceNameEditor>,
    space_delete_armed: Option<paneflow_config::schema::SpaceId>,
    space_detail: Option<paneflow_config::schema::SpaceId>,
    space_env_editor: Option<crate::settings::tabs::spaces::SpaceEnvEditor>,
    space_integrations: crate::settings::tabs::spaces::SpaceIntegrations,
    space_avatar_import: crate::settings::tabs::spaces::SpaceAvatarImport,
    agent_profile_args_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    remote_hosts: crate::app::layout_bridge::sync::RemoteHosts,
    sidebar_scroll: gpui::ScrollHandle,
    effective_shortcuts: Vec<keybindings::ShortcutEntry>,
    recording_shortcut: Option<&'static str>,
    key_modes: app::key_modes::KeyModes,
    pending_settings: std::collections::HashMap<String, crate::app::settings::PendingSetting>,
    background_style_save_sequence: u64,
    quit_choice_write: Option<gpui::Task<bool>>,
    worker_boot_watch: Option<gpui::Task<()>>,
    stopping_everything: Option<terminal::host_link::StoppingEverything>,
    shortcut_conflict: Option<crate::settings::tabs::shortcuts::ShortcutConflict>,
    shortcut_search_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    shortcut_key_search: bool,
    shortcut_filter: crate::settings::tabs::shortcuts::ShortcutFilter,
    shortcut_rows: Vec<crate::settings::tabs::shortcuts::ShortcutSection>,
    shortcut_motion: std::cell::RefCell<crate::settings::tabs::shortcuts::ShortcutMotion>,
    shortcut_cursor: Option<crate::settings::tabs::shortcuts::ShortcutCursor>,
    shortcut_list: gpui::ListState,
    shortcut_scroll: crate::widgets::smooth_scroll::SmoothScroll,
    settings_focus: FocusHandle,
    mono_font_names: Vec<String>,
    font_dropdown_open: bool,
    font_search: String,
    font_size_input: String,
    theme_mode: ThemeMode,
    theme_strips: crate::settings::tabs::appearance::ThemeStrips,
    workspace_menu_open: Option<WorkspaceContextMenu>,
    pub(crate) worktree_states: crate::app::tab_worktree::WorktreeStates,
    pub(crate) kept_worktrees: Vec<crate::workspace::worktree::ManagedWorktree>,
    pub(crate) branch_checkout_pending: std::collections::HashMap<u64, String>,
    pub(crate) cwd_probes: crate::app::event_handlers::CwdProbeSequence,
    pub(crate) pr_states: crate::app::pull_request::PrStates,
    pub(crate) sidebar_customize_menu_open: bool,
    title_bar_customize_menu: Option<Point<Pixels>>,
    pub(crate) activity: std::cell::RefCell<crate::app::activity::ActivityView>,
    pub(crate) status_alerts: crate::app::status_alerts::StatusAlerts,
    pub(crate) sidebar_space_menu_open: bool,
    tab_menu_open: Option<TabContextMenu>,
    detached_menu: Option<crate::app::sidebar::detached::DetachedMenu>,
    pane_menu_open: Option<PaneContextMenu>,
    pane_buttons_menu_open: Option<PaneButtonsMenu>,
    pending_pane_focus: Option<Entity<PaneGroup>>,
    user_moved_focus: bool,
    window_touched: bool,
    window_size: Option<gpui::Size<gpui::Pixels>>,
    agent_sessions: AgentSessionsState,
    files_sidebar_open: bool,
    files_sidebar_animation: Option<SidebarWidthAnimation>,
    files_tree_width: f32,
    files_tree_resize: Option<(f32, f32)>,
    files_tree_resize_focus: FocusHandle,
    file_finder: Option<app::file_finder::FileFinderState>,
    file_finder_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    dock_file_opens: app::file_finder::FileOpenHistory,
    files_sidebar: Entity<app::files_sidebar::FilesSidebar>,
    files_sidebar_root: Option<std::path::PathBuf>,
    files_sidebar_workspace: Option<u64>,
    files_menu_open: Option<FilesContextMenu>,
    comment_agents: std::collections::HashMap<u64, u64>,
    comment_offer: Option<app::agent_send::CommentOffer>,
    toast: Option<Toast>,
    toast_queue: std::collections::VecDeque<Toast>,
    _toast_task: Option<gpui::Task<()>>,
    told_unsaved: Option<(std::path::PathBuf, u64)>,
    sidebar_view: Option<Entity<app::sidebar::view::SidebarView>>,
    window_title: String,
    backdrop: window_chrome::veil::Backdrop,
    #[cfg(target_os = "windows")]
    windows_backdrop_light: Option<bool>,
    #[cfg(target_os = "windows")]
    windows_backdrop_acrylic: Option<bool>,
    #[cfg(target_os = "macos")]
    macos_appearance: window_chrome::system_blur::AppliedAppearance,
    #[cfg(target_os = "macos")]
    macos_traffic_lights: window_chrome::traffic_lights::AppliedTrafficLights,
    jump_cursor: Option<u64>,
    layout: crate::app::layout_bridge::LayoutBridge,
    owned_sessions: crate::app::hosted_sessions::OwnedSessions,
    resume_batch: Option<crate::app::hosted_sessions::ResumeBatch>,
    server_restart: Option<crate::app::server_restart::Dialog>,
    server_restart_focus: FocusHandle,
    unsaved_dialog: Option<crate::app::unsaved_dialog::UnsavedDialog>,
    unsaved_dialog_focus: FocusHandle,
    worktree_remove_dialog: Option<crate::app::worktree_remove::WorktreeRemoveDialog>,
    worktree_remove_focus: FocusHandle,
    host_agents: crate::app::host_agents::HostAgentView,
    lua_config: crate::app::lua_config::LuaConfigView,
    prompts: crate::app::prompts::PromptsView,
    prompt_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    usage: crate::app::usage::UsagePanel,
    about_dialog: Option<crate::app::about_dialog::AboutDialog>,
    set_aside_dialog: crate::app::set_aside_dialog::SetAsideDialog,
    system_info_dialog: Option<crate::app::system_info_dialog::SystemInfoDialog>,
    quit_dialog: Option<crate::app::quit_dialog::QuitDialog>,
    quit_dialog_focus: FocusHandle,
    fleet_search: Option<app::fleet_search::FleetSearchState>,
    fleet_search_generation: u64,
    fleet_search_focus: FocusHandle,
    fleet_search_pending_focus: bool,
    branch_prompt: Option<app::branch_prompt::BranchPromptState>,
    branch_prompt_focus: FocusHandle,
    recent_workspaces: Vec<app::recents::RecentWorkspace>,
    star_prompt: app::star_prompt::StarPrompt,
    welcome_focus: FocusHandle,
    clone_repo: Option<app::clone_repo::CloneRepoState>,
    clone_job: Option<app::clone_bubble::CloneJob>,
    clone_repo_focus: FocusHandle,
    command_palette_open: bool,
    command_palette_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    command_palette_selected: usize,
    command_palette_query_seen: String,
    command_palette_pointer: gpui::Point<gpui::Pixels>,
    command_palette_scroll: gpui::UniformListScrollHandle,
    command_palette_scope: Option<crate::app::command_palette::Scope>,
    command_palette_section: Option<crate::app::command_palette::Section>,
    command_palette_lua_category: Option<String>,
    command_palette_context: crate::app::command_palette::PaletteContext,
    command_palette_restore_focus: Option<FocusHandle>,
    pane_palette: Option<app::pane_palette::PanePaletteState>,
    surface_catalog: Vec<paneflow_api::methods::surface_type::SurfaceType>,
    surface_creator: Option<app::surface_creator::SurfaceCreator>,
    pane_palette_focus: FocusHandle,
    pending_palette_focus: bool,
    self_update: SelfUpdateState,
    custom_buttons_modal: Option<app::custom_buttons_modal::CustomButtonsModal>,
    custom_buttons_modal_focus: FocusHandle,
    telemetry: std::sync::Arc<crate::telemetry::client::TelemetryClient>,
    launch_instant: std::time::Instant,
    telemetry_enabled_last: Option<bool>,
    pub(crate) diff_dock: DiffDockState,
    pub(crate) sidebar_order_cache: std::cell::RefCell<crate::app::sidebar::SidebarOrderCache>,
}

fn main() {
    paneflow_git::search_path::vet_every_launch();
    run();
}
