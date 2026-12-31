use gpui::Action;

use crate::{
    CheckForUpdates, FontSizeDecrease, FontSizeIncrease, FontSizeReset, OpenSettings,
    ToggleFleetSearch,
};
use crate::{
    ClearScrollHistory, ClosePane, CloseTab, CloseWorkspace, CopyWorkspacePath, DismissSearch,
    FocusBack, FocusDown, FocusForward, FocusLeft, FocusNextPane, FocusPreviousPane, FocusRight,
    FocusUp, JumpNextPrompt, JumpNextWaiting, JumpPrevPrompt, LayoutEvenHorizontal,
    LayoutEvenVertical, LayoutMainVertical, LayoutTiled, MarkdownCopy, MarkdownFindDismiss,
    MarkdownFindNext, MarkdownFindOpen, MarkdownFindPrev, MarkdownScrollPageDown,
    MarkdownScrollPageUp, MinimizeFloatingWindow, MinimizeFloatingWindows, NewFloatingPane, NewTab,
    NewWorkspace, NextTab, NextWorkspace, OpenWorkspaceInCursor, OpenWorkspaceInVsCode,
    OpenWorkspaceInWebStorm, OpenWorkspaceInZed, PreviousTab, Quit, ResetTerminal,
    RevealWorkspaceInFileManager, ScrollPageDown, ScrollPageUp, SearchNext, SearchPrev,
    SelectWorkspace1, SelectWorkspace2, SelectWorkspace3, SelectWorkspace4, SelectWorkspace5,
    SelectWorkspace6, SelectWorkspace7, SelectWorkspace8, SelectWorkspace9, SplitEqualize,
    SplitHorizontally, SplitVertically, StopSession, TerminalCopy, TerminalPaste,
    TerminalSelectAll, ToggleFloatingPane, ToggleSearch, ToggleZoom, UndoClosePane,
};
use crate::{MoveWorkspaceToSpace, NewSession, NewSpace, NextSpace, PreviousSpace};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShortcutGroup {
    Panes,
    Workspaces,
    Tabs,
    Terminal,
    Search,
    Diff,
    Markdown,
    Agents,
    Application,
    Lua,
}

impl ShortcutGroup {
    pub const ALL: &'static [ShortcutGroup] = &[
        ShortcutGroup::Panes,
        ShortcutGroup::Workspaces,
        ShortcutGroup::Tabs,
        ShortcutGroup::Terminal,
        ShortcutGroup::Search,
        ShortcutGroup::Diff,
        ShortcutGroup::Markdown,
        ShortcutGroup::Agents,
        ShortcutGroup::Application,
        ShortcutGroup::Lua,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ShortcutGroup::Panes => "Panes & splits",
            ShortcutGroup::Workspaces => "Workspaces",
            ShortcutGroup::Tabs => "Tabs",
            ShortcutGroup::Terminal => "Terminal",
            ShortcutGroup::Search => "Search",
            ShortcutGroup::Diff => "Git diff",
            ShortcutGroup::Markdown => "Markdown",
            ShortcutGroup::Agents => "Agents & cockpit",
            ShortcutGroup::Application => "Application",
            ShortcutGroup::Lua => "init.lua",
        }
    }
}

pub(super) struct ActionMeta {
    pub(super) name: &'static str,
    pub(super) factory: fn() -> Box<dyn Action>,
    pub(super) description: &'static str,
    pub(super) group: ShortcutGroup,
}

pub(super) const ACTIONS: &[ActionMeta] = &[
    ActionMeta {
        name: "split_horizontally",
        factory: || Box::new(SplitHorizontally),
        description: "Split horizontal",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "split_vertically",
        factory: || Box::new(SplitVertically),
        description: "Split vertical",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "close_pane",
        factory: || Box::new(ClosePane),
        description: "Close pane (stops its sessions)",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "stop_session",
        factory: || Box::new(StopSession),
        description: "Stop the session of this pane (keeps the pane)",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "new_session",
        factory: || Box::new(NewSession),
        description: "New session",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "new_workspace",
        factory: || Box::new(NewWorkspace),
        description: "Open folder",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "close_workspace",
        factory: || Box::new(CloseWorkspace),
        description: "Close workspace (stops its sessions)",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "copy_workspace_path",
        factory: || Box::new(CopyWorkspacePath),
        description: "Copy path",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "reveal_workspace_in_file_manager",
        factory: || Box::new(RevealWorkspaceInFileManager),
        description: "Reveal in file manager",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "open_workspace_in_zed",
        factory: || Box::new(OpenWorkspaceInZed),
        description: "Open in Zed",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "open_workspace_in_cursor",
        factory: || Box::new(OpenWorkspaceInCursor),
        description: "Open in Cursor",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "open_workspace_in_vscode",
        factory: || Box::new(OpenWorkspaceInVsCode),
        description: "Open in VS Code",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "open_workspace_in_webstorm",
        factory: || Box::new(OpenWorkspaceInWebStorm),
        description: "Open in WebStorm",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "next_workspace",
        factory: || Box::new(NextWorkspace),
        description: "Next workspace",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "next_space",
        factory: || Box::new(NextSpace),
        description: "Next space",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "previous_space",
        factory: || Box::new(PreviousSpace),
        description: "Previous space",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "new_space",
        factory: || Box::new(NewSpace),
        description: "New space",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "move_workspace_to_space",
        factory: || Box::new(MoveWorkspaceToSpace),
        description: "Move workspace to space",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "focus_left",
        factory: || Box::new(FocusLeft),
        description: "Focus left",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "focus_right",
        factory: || Box::new(FocusRight),
        description: "Focus right",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "focus_up",
        factory: || Box::new(FocusUp),
        description: "Focus up",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "focus_down",
        factory: || Box::new(FocusDown),
        description: "Focus down",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "focus_next_pane",
        factory: || Box::new(FocusNextPane),
        description: "Focus next pane",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "focus_previous_pane",
        factory: || Box::new(FocusPreviousPane),
        description: "Focus previous pane",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "focus_back",
        factory: || Box::new(FocusBack),
        description: "Go back to the last visited pane",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "focus_forward",
        factory: || Box::new(FocusForward),
        description: "Go forward to the pane you came back from",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "jump_next_waiting",
        factory: || Box::new(JumpNextWaiting),
        description: "Jump to next waiting agent",
        group: ShortcutGroup::Agents,
    },
    ActionMeta {
        name: "select_workspace_1",
        factory: || Box::new(SelectWorkspace1),
        description: "Select workspace 1",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "select_workspace_2",
        factory: || Box::new(SelectWorkspace2),
        description: "Select workspace 2",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "select_workspace_3",
        factory: || Box::new(SelectWorkspace3),
        description: "Select workspace 3",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "select_workspace_4",
        factory: || Box::new(SelectWorkspace4),
        description: "Select workspace 4",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "select_workspace_5",
        factory: || Box::new(SelectWorkspace5),
        description: "Select workspace 5",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "select_workspace_6",
        factory: || Box::new(SelectWorkspace6),
        description: "Select workspace 6",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "select_workspace_7",
        factory: || Box::new(SelectWorkspace7),
        description: "Select workspace 7",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "select_workspace_8",
        factory: || Box::new(SelectWorkspace8),
        description: "Select workspace 8",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "select_workspace_9",
        factory: || Box::new(SelectWorkspace9),
        description: "Select workspace 9",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "new_tab",
        factory: || Box::new(NewTab),
        description: "New tab",
        group: ShortcutGroup::Tabs,
    },
    ActionMeta {
        name: "close_tab",
        factory: || Box::new(CloseTab),
        description: "Close tab (stops its sessions)",
        group: ShortcutGroup::Tabs,
    },
    ActionMeta {
        name: "next_tab",
        factory: || Box::new(NextTab),
        description: "Next tab",
        group: ShortcutGroup::Tabs,
    },
    ActionMeta {
        name: "previous_tab",
        factory: || Box::new(PreviousTab),
        description: "Previous tab",
        group: ShortcutGroup::Tabs,
    },
    ActionMeta {
        name: "terminal_copy",
        factory: || Box::new(TerminalCopy),
        description: "Copy",
        group: ShortcutGroup::Terminal,
    },
    ActionMeta {
        name: "terminal_paste",
        factory: || Box::new(TerminalPaste),
        description: "Paste",
        group: ShortcutGroup::Terminal,
    },
    ActionMeta {
        name: "terminal_select_all",
        factory: || Box::new(TerminalSelectAll),
        description: "Select all",
        group: ShortcutGroup::Terminal,
    },
    ActionMeta {
        name: "scroll_page_up",
        factory: || Box::new(ScrollPageUp),
        description: "Scroll up",
        group: ShortcutGroup::Terminal,
    },
    ActionMeta {
        name: "scroll_page_down",
        factory: || Box::new(ScrollPageDown),
        description: "Scroll down",
        group: ShortcutGroup::Terminal,
    },
    ActionMeta {
        name: "jump_prev_prompt",
        factory: || Box::new(JumpPrevPrompt),
        description: "Jump to previous prompt",
        group: ShortcutGroup::Terminal,
    },
    ActionMeta {
        name: "jump_next_prompt",
        factory: || Box::new(JumpNextPrompt),
        description: "Jump to next prompt",
        group: ShortcutGroup::Terminal,
    },
    ActionMeta {
        name: "toggle_zoom",
        factory: || Box::new(ToggleZoom),
        description: "Toggle zoom",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "toggle_floating_pane",
        factory: || Box::new(ToggleFloatingPane),
        description: "Float or dock pane",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "new_floating_pane",
        factory: || Box::new(NewFloatingPane),
        description: "New floating pane",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "minimize_floating_window",
        factory: || Box::new(MinimizeFloatingWindow),
        description: "Minimize or show floating window",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "minimize_floating_windows",
        factory: || Box::new(MinimizeFloatingWindows),
        description: "Minimize or show all floating windows",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "layout_even_horizontal",
        factory: || Box::new(LayoutEvenHorizontal),
        description: "Layout even horizontal",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "layout_even_vertical",
        factory: || Box::new(LayoutEvenVertical),
        description: "Layout even vertical",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "layout_main_vertical",
        factory: || Box::new(LayoutMainVertical),
        description: "Layout main vertical",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "layout_tiled",
        factory: || Box::new(LayoutTiled),
        description: "Layout tiled",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "split_equalize",
        factory: || Box::new(SplitEqualize),
        description: "Equalize panes",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "undo_close_pane",
        factory: || Box::new(UndoClosePane),
        description: "Undo close pane",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "toggle_search",
        factory: || Box::new(ToggleSearch),
        description: "Find in this pane",
        group: ShortcutGroup::Search,
    },
    ActionMeta {
        name: "quick_look",
        factory: || Box::new(crate::QuickLook),
        description: "Quick Look at the file links on screen",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "font_size_increase",
        factory: || Box::new(FontSizeIncrease),
        description: "Increase pane font size",
        group: ShortcutGroup::Terminal,
    },
    ActionMeta {
        name: "font_size_decrease",
        factory: || Box::new(FontSizeDecrease),
        description: "Decrease pane font size",
        group: ShortcutGroup::Terminal,
    },
    ActionMeta {
        name: "font_size_reset",
        factory: || Box::new(FontSizeReset),
        description: "Reset pane font size",
        group: ShortcutGroup::Terminal,
    },
    ActionMeta {
        name: "toggle_fleet_search",
        factory: || Box::new(ToggleFleetSearch),
        description: "Search across all panes",
        group: ShortcutGroup::Search,
    },
    ActionMeta {
        name: "search_next",
        factory: || Box::new(SearchNext),
        description: "Find next match, toward newer output",
        group: ShortcutGroup::Search,
    },
    ActionMeta {
        name: "search_prev",
        factory: || Box::new(SearchPrev),
        description: "Find previous match, toward older output",
        group: ShortcutGroup::Search,
    },
    ActionMeta {
        name: "dismiss_search",
        factory: || Box::new(DismissSearch),
        description: "Close find",
        group: ShortcutGroup::Search,
    },
    ActionMeta {
        name: "insert_path",
        factory: || Box::new(crate::InsertPath),
        description: "Insert a path at the cursor",
        group: ShortcutGroup::Terminal,
    },
    ActionMeta {
        name: "fork_conversation",
        factory: || Box::new(crate::ForkConversation),
        description: "Fork the agent conversation into a split",
        group: ShortcutGroup::Terminal,
    },
    ActionMeta {
        name: "clear_scroll_history",
        factory: || Box::new(ClearScrollHistory),
        description: "Clear scroll history",
        group: ShortcutGroup::Terminal,
    },
    ActionMeta {
        name: "reset_terminal",
        factory: || Box::new(ResetTerminal),
        description: "Reset terminal",
        group: ShortcutGroup::Terminal,
    },
    ActionMeta {
        name: "quit",
        factory: || Box::new(Quit),
        description: "Quit",
        group: ShortcutGroup::Application,
    },
    ActionMeta {
        name: "markdown_scroll_page_up",
        factory: || Box::new(MarkdownScrollPageUp),
        description: "Markdown: scroll up one page",
        group: ShortcutGroup::Markdown,
    },
    ActionMeta {
        name: "markdown_scroll_page_down",
        factory: || Box::new(MarkdownScrollPageDown),
        description: "Markdown: scroll down one page",
        group: ShortcutGroup::Markdown,
    },
    ActionMeta {
        name: "markdown_find_open",
        factory: || Box::new(MarkdownFindOpen),
        description: "Markdown: open find bar",
        group: ShortcutGroup::Markdown,
    },
    ActionMeta {
        name: "markdown_copy",
        factory: || Box::new(MarkdownCopy),
        description: "Markdown: copy selection / current match",
        group: ShortcutGroup::Markdown,
    },
    ActionMeta {
        name: "markdown_find_next",
        factory: || Box::new(MarkdownFindNext),
        description: "Markdown: jump to next match",
        group: ShortcutGroup::Markdown,
    },
    ActionMeta {
        name: "markdown_find_prev",
        factory: || Box::new(MarkdownFindPrev),
        description: "Markdown: jump to previous match",
        group: ShortcutGroup::Markdown,
    },
    ActionMeta {
        name: "markdown_find_dismiss",
        factory: || Box::new(MarkdownFindDismiss),
        description: "Markdown: close find bar",
        group: ShortcutGroup::Markdown,
    },
    ActionMeta {
        name: "focus_workspaces_sidebar",
        factory: || Box::new(crate::FocusWorkspacesSidebar),
        description: "Focus Workspaces sidebar",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "toggle_workspaces_sidebar",
        factory: || Box::new(crate::ToggleWorkspacesSidebar),
        description: "Toggle Workspaces sidebar",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "toggle_files_sidebar",
        factory: || Box::new(crate::ToggleFilesSidebar),
        description: "Toggle Files sidebar",
        group: ShortcutGroup::Diff,
    },
    ActionMeta {
        name: "toggle_diff_dock",
        factory: || Box::new(crate::ToggleDiffDock),
        description: "Toggle the Changes dock",
        group: ShortcutGroup::Diff,
    },
    ActionMeta {
        name: "toggle_diff_dock_maximize",
        factory: || Box::new(crate::ToggleDiffDockMaximize),
        description: "Maximize or restore the Changes dock",
        group: ShortcutGroup::Diff,
    },
    ActionMeta {
        name: "diff_new_file_tab",
        factory: || Box::new(crate::DiffNewFileTab),
        description: "Diff dock: open a file tab",
        group: ShortcutGroup::Diff,
    },
    ActionMeta {
        name: "diff_new_terminal_tab",
        factory: || Box::new(crate::DiffNewTerminalTab),
        description: "Diff dock: open a terminal tab",
        group: ShortcutGroup::Diff,
    },
    ActionMeta {
        name: "open_file_finder",
        factory: || Box::new(crate::OpenFileFinder),
        description: "Open a project file",
        group: ShortcutGroup::Diff,
    },
    ActionMeta {
        name: "open_command_palette",
        factory: || Box::new(crate::OpenCommandPalette),
        description: "Command palette",
        group: ShortcutGroup::Application,
    },
    ActionMeta {
        name: "open_terminal_host_picker",
        factory: || Box::new(crate::OpenTerminalHostPicker),
        description: "New terminal on a machine",
        group: ShortcutGroup::Panes,
    },
    ActionMeta {
        name: "forward_port",
        factory: || Box::new(crate::ForwardPort),
        description: "Forward a port of the remote host",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "close_port_forward",
        factory: || Box::new(crate::ClosePortForward),
        description: "Close a port forward",
        group: ShortcutGroup::Workspaces,
    },
    ActionMeta {
        name: "open_settings",
        factory: || Box::new(OpenSettings),
        description: "Settings",
        group: ShortcutGroup::Application,
    },
    ActionMeta {
        name: "check_for_updates",
        factory: || Box::new(CheckForUpdates),
        description: "Check for updates",
        group: ShortcutGroup::Application,
    },
    ActionMeta {
        name: "clone_repository",
        factory: || Box::new(crate::CloneRepository),
        description: "Clone repository",
        group: ShortcutGroup::Workspaces,
    },
];

fn find(name: &str) -> Option<&'static ActionMeta> {
    ACTIONS.iter().find(|a| a.name == name)
}

pub(super) fn action_from_name(name: &str) -> Option<Box<dyn Action>> {
    find(name).map(|meta| (meta.factory)())
}

#[cfg(test)]
pub(super) fn context_for_action(name: &str) -> Option<&'static str> {
    match name {
        "terminal_copy"
        | "terminal_paste"
        | "terminal_select_all"
        | "scroll_page_up"
        | "scroll_page_down"
        | "jump_prev_prompt"
        | "jump_next_prompt"
        | "toggle_search"
        | "insert_path"
        | "quick_look"
        | "clear_scroll_history"
        | "reset_terminal" => Some("Terminal"),
        "toggle_fleet_search" | "search_next" | "search_prev" | "dismiss_search" => {
            Some(paneflow_api::default_bindings::FIND_BAR)
        }
        "markdown_scroll_page_up"
        | "markdown_scroll_page_down"
        | "markdown_find_open"
        | "markdown_copy" => Some("Markdown"),
        "markdown_find_next" | "markdown_find_prev" | "markdown_find_dismiss" => {
            Some(paneflow_api::default_bindings::MARKDOWN_FIND_FIELD)
        }
        "diff_new_file_tab" | "diff_new_terminal_tab" => {
            Some("!Terminal && !TextInput && !CodeEditor")
        }
        "open_file_finder" => Some("!Terminal && !TextInput"),
        _ => None,
    }
}

pub(super) fn builtin_actions() -> impl Iterator<Item = (&'static str, &'static str, &'static str)>
{
    ACTIONS
        .iter()
        .map(|meta| (meta.name, meta.description, meta.group.label()))
}

pub(super) fn action_description(name: &str) -> &'static str {
    find(name).map(|meta| meta.description).unwrap_or("Unknown")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_group_appears_in_all() {
        for meta in ACTIONS {
            assert!(
                ShortcutGroup::ALL.contains(&meta.group),
                "{:?} is missing from ShortcutGroup::ALL, so {} would never render",
                meta.group,
                meta.name
            );
        }
    }

    #[test]
    fn action_from_name_known_actions() {
        assert!(action_from_name("split_horizontally").is_some());
        assert!(action_from_name("close_pane").is_some());
        assert!(action_from_name("toggle_zoom").is_some());
        assert!(action_from_name("undo_close_pane").is_some());
        assert!(action_from_name("split_equalize").is_some());
        assert!(action_from_name("toggle_files_sidebar").is_some());
    }

    #[test]
    fn context_for_terminal_actions() {
        assert_eq!(context_for_action("terminal_copy"), Some("Terminal"));
        assert_eq!(context_for_action("toggle_search"), Some("Terminal"));
        assert_eq!(context_for_action("insert_path"), Some("Terminal"));
        assert_eq!(context_for_action("split_horizontally"), None);
        assert_eq!(context_for_action("toggle_files_sidebar"), None);
    }

    #[test]
    fn server_knows_the_context_of_every_builtin_action() {
        for meta in ACTIONS {
            assert_eq!(
                paneflow_api::default_bindings::context_for(meta.name),
                Some(context_for_action(meta.name)),
                "{}",
                meta.name
            );
        }
    }

    #[test]
    fn registry_has_unique_action_names() {
        let mut seen = std::collections::HashSet::new();
        for meta in ACTIONS {
            assert!(
                seen.insert(meta.name),
                "duplicate action name `{}` in ACTIONS",
                meta.name
            );
        }
    }

    #[test]
    fn us012_quit_action_name_resolves() {
        assert!(action_from_name("quit").is_some());
    }
}
