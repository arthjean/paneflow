pub struct DefaultBinding {
    pub key: &'static str,
    pub action_name: &'static str,
    pub context: Option<&'static str>,
}

pub const FIND_BAR: &str = "Search || (Search > TextInput)";
pub const FIND_FIELD: &str = "SearchField > TextInput";
pub const MARKDOWN_FIND_FIELD: &str = "MarkdownSearch || (MarkdownSearch > TextInput)";

pub const DEFAULTS: &[DefaultBinding] = &[
    DefaultBinding {
        key: "secondary-shift-d",
        action_name: "split_horizontally",
        context: None,
    },
    DefaultBinding {
        key: "secondary-shift-e",
        action_name: "split_vertically",
        context: None,
    },
    DefaultBinding {
        key: "secondary-shift-w",
        action_name: "close_pane",
        context: None,
    },
    DefaultBinding {
        key: "secondary-shift-n",
        action_name: "new_workspace",
        context: None,
    },
    DefaultBinding {
        key: "secondary-shift-q",
        action_name: "close_workspace",
        context: None,
    },
    DefaultBinding {
        key: "secondary-q",
        action_name: "quit",
        context: None,
    },
    DefaultBinding {
        key: "ctrl-shift-alt-c",
        action_name: "copy_workspace_path",
        context: None,
    },
    DefaultBinding {
        key: "ctrl-alt-r",
        action_name: "reveal_workspace_in_file_manager",
        context: None,
    },
    DefaultBinding {
        key: "ctrl-alt-z",
        action_name: "open_workspace_in_zed",
        context: None,
    },
    DefaultBinding {
        key: "ctrl-alt-c",
        action_name: "open_workspace_in_cursor",
        context: None,
    },
    DefaultBinding {
        key: "ctrl-alt-v",
        action_name: "open_workspace_in_vscode",
        context: None,
    },
    DefaultBinding {
        key: "ctrl-alt-w",
        action_name: "open_workspace_in_webstorm",
        context: None,
    },
    DefaultBinding {
        key: "ctrl-tab",
        action_name: "next_workspace",
        context: None,
    },
    DefaultBinding {
        key: "alt-left",
        action_name: "focus_left",
        context: None,
    },
    DefaultBinding {
        key: "alt-right",
        action_name: "focus_right",
        context: None,
    },
    DefaultBinding {
        key: "alt-up",
        action_name: "focus_up",
        context: None,
    },
    DefaultBinding {
        key: "alt-down",
        action_name: "focus_down",
        context: None,
    },
    DefaultBinding {
        key: "alt-pagedown",
        action_name: "focus_next_pane",
        context: None,
    },
    DefaultBinding {
        key: "alt-pageup",
        action_name: "focus_previous_pane",
        context: None,
    },
    DefaultBinding {
        key: "ctrl-alt-shift-[",
        action_name: "focus_back",
        context: None,
    },
    DefaultBinding {
        key: "secondary-shift-b",
        action_name: "focus_back",
        context: None,
    },
    DefaultBinding {
        key: "ctrl-alt-shift-]",
        action_name: "focus_forward",
        context: None,
    },
    DefaultBinding {
        key: "secondary-shift-j",
        action_name: "jump_next_waiting",
        context: None,
    },
    DefaultBinding {
        key: "secondary-1",
        action_name: "select_workspace_1",
        context: None,
    },
    DefaultBinding {
        key: "secondary-2",
        action_name: "select_workspace_2",
        context: None,
    },
    DefaultBinding {
        key: "secondary-3",
        action_name: "select_workspace_3",
        context: None,
    },
    DefaultBinding {
        key: "secondary-4",
        action_name: "select_workspace_4",
        context: None,
    },
    DefaultBinding {
        key: "secondary-5",
        action_name: "select_workspace_5",
        context: None,
    },
    DefaultBinding {
        key: "secondary-6",
        action_name: "select_workspace_6",
        context: None,
    },
    DefaultBinding {
        key: "secondary-7",
        action_name: "select_workspace_7",
        context: None,
    },
    DefaultBinding {
        key: "secondary-8",
        action_name: "select_workspace_8",
        context: None,
    },
    DefaultBinding {
        key: "secondary-9",
        action_name: "select_workspace_9",
        context: None,
    },
    DefaultBinding {
        key: "secondary-shift-t",
        action_name: "undo_close_pane",
        context: None,
    },
    DefaultBinding {
        key: "secondary-alt-t",
        action_name: "new_tab",
        context: None,
    },
    DefaultBinding {
        key: "secondary-w",
        action_name: "close_tab",
        context: None,
    },
    DefaultBinding {
        key: "secondary-]",
        action_name: "next_tab",
        context: None,
    },
    DefaultBinding {
        key: "secondary-[",
        action_name: "previous_tab",
        context: None,
    },
    DefaultBinding {
        key: "ctrl-shift-c",
        action_name: "terminal_copy",
        context: Some("Terminal"),
    },
    DefaultBinding {
        key: "ctrl-shift-v",
        action_name: "terminal_paste",
        context: Some("Terminal"),
    },
    DefaultBinding {
        key: "ctrl-shift-a",
        action_name: "terminal_select_all",
        context: Some("Terminal"),
    },
    DefaultBinding {
        key: "shift-pageup",
        action_name: "scroll_page_up",
        context: Some("Terminal"),
    },
    DefaultBinding {
        key: "shift-pagedown",
        action_name: "scroll_page_down",
        context: Some("Terminal"),
    },
    DefaultBinding {
        key: "secondary-shift-up",
        action_name: "jump_prev_prompt",
        context: Some("Terminal"),
    },
    DefaultBinding {
        key: "secondary-shift-down",
        action_name: "jump_next_prompt",
        context: Some("Terminal"),
    },
    DefaultBinding {
        key: "secondary-shift-i",
        action_name: "insert_path",
        context: Some("Terminal"),
    },
    DefaultBinding {
        key: "secondary-shift-k",
        action_name: "clear_scroll_history",
        context: Some("Terminal"),
    },
    DefaultBinding {
        key: "secondary-shift-r",
        action_name: "reset_terminal",
        context: Some("Terminal"),
    },
    DefaultBinding {
        key: "secondary-shift-z",
        action_name: "toggle_zoom",
        context: None,
    },
    DefaultBinding {
        key: "secondary-alt-enter",
        action_name: "toggle_floating_pane",
        context: None,
    },
    DefaultBinding {
        key: "secondary-alt-shift-m",
        action_name: "minimize_floating_window",
        context: None,
    },
    DefaultBinding {
        key: "secondary-alt-shift-enter",
        action_name: "minimize_floating_windows",
        context: None,
    },
    DefaultBinding {
        key: "secondary-alt-1",
        action_name: "layout_even_horizontal",
        context: None,
    },
    DefaultBinding {
        key: "secondary-alt-2",
        action_name: "layout_even_vertical",
        context: None,
    },
    DefaultBinding {
        key: "secondary-alt-3",
        action_name: "layout_main_vertical",
        context: None,
    },
    DefaultBinding {
        key: "secondary-alt-4",
        action_name: "layout_tiled",
        context: None,
    },
    DefaultBinding {
        key: "secondary-shift-=",
        action_name: "split_equalize",
        context: None,
    },
    DefaultBinding {
        key: "ctrl-shift-f",
        action_name: "toggle_search",
        context: Some("Terminal"),
    },
    DefaultBinding {
        key: "f3",
        action_name: "search_prev",
        context: Some(FIND_BAR),
    },
    DefaultBinding {
        key: "shift-f3",
        action_name: "search_next",
        context: Some(FIND_BAR),
    },
    DefaultBinding {
        key: "enter",
        action_name: "search_prev",
        context: Some(FIND_FIELD),
    },
    DefaultBinding {
        key: "shift-enter",
        action_name: "search_next",
        context: Some(FIND_FIELD),
    },
    DefaultBinding {
        key: "up",
        action_name: "search_prev",
        context: Some(FIND_FIELD),
    },
    DefaultBinding {
        key: "down",
        action_name: "search_next",
        context: Some(FIND_FIELD),
    },
    DefaultBinding {
        key: "escape",
        action_name: "dismiss_search",
        context: Some(FIND_BAR),
    },
    DefaultBinding {
        key: "alt-f",
        action_name: "toggle_fleet_search",
        context: Some(FIND_BAR),
    },
    DefaultBinding {
        key: "secondary-=",
        action_name: "font_size_increase",
        context: None,
    },
    DefaultBinding {
        key: "secondary--",
        action_name: "font_size_decrease",
        context: None,
    },
    DefaultBinding {
        key: "secondary-0",
        action_name: "font_size_reset",
        context: None,
    },
    DefaultBinding {
        key: "shift-pageup",
        action_name: "markdown_scroll_page_up",
        context: Some("Markdown"),
    },
    DefaultBinding {
        key: "shift-pagedown",
        action_name: "markdown_scroll_page_down",
        context: Some("Markdown"),
    },
    DefaultBinding {
        key: "ctrl-f",
        action_name: "markdown_find_open",
        context: Some("Markdown"),
    },
    DefaultBinding {
        key: "ctrl-shift-c",
        action_name: "markdown_copy",
        context: Some("Markdown"),
    },
    DefaultBinding {
        key: "enter",
        action_name: "markdown_find_next",
        context: Some(MARKDOWN_FIND_FIELD),
    },
    DefaultBinding {
        key: "shift-enter",
        action_name: "markdown_find_prev",
        context: Some(MARKDOWN_FIND_FIELD),
    },
    DefaultBinding {
        key: "escape",
        action_name: "markdown_find_dismiss",
        context: Some(MARKDOWN_FIND_FIELD),
    },
    DefaultBinding {
        key: "secondary-alt-f",
        action_name: "toggle_files_sidebar",
        context: None,
    },
    DefaultBinding {
        key: "secondary-alt-s",
        action_name: "focus_workspaces_sidebar",
        context: None,
    },
    DefaultBinding {
        key: "secondary-/",
        action_name: "toggle_workspaces_sidebar",
        context: None,
    },
    DefaultBinding {
        key: "secondary-alt-b",
        action_name: "toggle_diff_dock",
        context: None,
    },
    DefaultBinding {
        key: "secondary-alt-m",
        action_name: "toggle_diff_dock_maximize",
        context: None,
    },
    DefaultBinding {
        key: "secondary-g",
        action_name: "diff_new_file_tab",
        context: Some("!Terminal && !TextInput && !CodeEditor"),
    },
    DefaultBinding {
        key: "secondary-j",
        action_name: "diff_new_terminal_tab",
        context: Some("!Terminal && !TextInput && !CodeEditor"),
    },
    DefaultBinding {
        key: "secondary-p",
        action_name: "open_file_finder",
        context: Some("!Terminal && !TextInput"),
    },
    DefaultBinding {
        key: "secondary-shift-p",
        action_name: "open_command_palette",
        context: None,
    },
    DefaultBinding {
        key: "secondary-alt-shift-t",
        action_name: "open_terminal_host_picker",
        context: None,
    },
    DefaultBinding {
        key: "secondary-,",
        action_name: "open_settings",
        context: None,
    },
];

pub const PLATFORM_DEFAULTS: &[DefaultBinding] = if cfg!(target_os = "macos") {
    MACOS_PLATFORM_DEFAULTS
} else {
    OTHER_PLATFORM_DEFAULTS
};

pub const MACOS_PLATFORM_DEFAULTS: &[DefaultBinding] = &[
    DefaultBinding {
        key: "cmd-c",
        action_name: "terminal_copy",
        context: Some("Terminal"),
    },
    DefaultBinding {
        key: "cmd-v",
        action_name: "terminal_paste",
        context: Some("Terminal"),
    },
    DefaultBinding {
        key: "cmd-k",
        action_name: "clear_scroll_history",
        context: Some("Terminal"),
    },
    DefaultBinding {
        key: "cmd-f",
        action_name: "toggle_search",
        context: Some("Terminal"),
    },
    DefaultBinding {
        key: "cmd-a",
        action_name: "terminal_select_all",
        context: Some("Terminal"),
    },
    DefaultBinding {
        key: "cmd-alt-right",
        action_name: "next_space",
        context: None,
    },
    DefaultBinding {
        key: "cmd-alt-left",
        action_name: "previous_space",
        context: None,
    },
];

pub const OTHER_PLATFORM_DEFAULTS: &[DefaultBinding] = &[
    DefaultBinding {
        key: "ctrl-v",
        action_name: "terminal_paste",
        context: Some("Terminal"),
    },
    DefaultBinding {
        key: "alt-]",
        action_name: "focus_next_pane",
        context: None,
    },
    DefaultBinding {
        key: "alt-[",
        action_name: "focus_previous_pane",
        context: None,
    },
    DefaultBinding {
        key: "ctrl-alt-pagedown",
        action_name: "next_space",
        context: None,
    },
    DefaultBinding {
        key: "ctrl-alt-pageup",
        action_name: "previous_space",
        context: None,
    },
];

pub fn context_for(action: &str) -> Option<Option<&'static str>> {
    match action {
        "stop_session"
        | "new_session"
        | "new_space"
        | "new_floating_pane"
        | "move_workspace_to_space"
        | "fork_conversation"
        | "check_for_updates"
        | "clone_repository"
        | "forward_port"
        | "close_port_forward"
        | crate::methods::config::ENTER_MODE
        | crate::methods::config::EXIT_MODE
        | crate::methods::config::EXIT_ALL_MODES => Some(None),
        "quick_look" => Some(Some("Terminal")),
        _ => DEFAULTS
            .iter()
            .chain(MACOS_PLATFORM_DEFAULTS)
            .chain(OTHER_PLATFORM_DEFAULTS)
            .find(|d| d.action_name == action)
            .map(|d| d.context),
    }
}

pub fn repeats_while_held(action: &str) -> bool {
    matches!(
        action,
        "focus_left"
            | "focus_right"
            | "focus_up"
            | "focus_down"
            | "focus_next_pane"
            | "focus_previous_pane"
            | "focus_back"
            | "focus_forward"
            | "font_size_increase"
            | "font_size_decrease"
            | "scroll_page_up"
            | "scroll_page_down"
            | "markdown_scroll_page_up"
            | "markdown_scroll_page_down"
            | "jump_prev_prompt"
            | "jump_next_prompt"
            | "search_prev"
            | "search_next"
            | "markdown_find_prev"
            | "markdown_find_next"
            | "previous_tab"
            | "next_tab"
            | "next_workspace"
            | "previous_space"
            | "next_space"
    )
}
