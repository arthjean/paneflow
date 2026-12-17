pub(super) use paneflow_api::default_bindings::{DEFAULTS, PLATFORM_DEFAULTS};

#[cfg(test)]
mod tests {
    use paneflow_api::default_bindings::*;

    #[test]
    fn default_bindings_cover_all_core_actions() {
        let action_names: Vec<&str> = DEFAULTS.iter().map(|d| d.action_name).collect();
        for name in &[
            "split_horizontally",
            "split_vertically",
            "close_pane",
            "next_workspace",
            "focus_left",
            "focus_right",
            "focus_up",
            "focus_down",
            "terminal_copy",
            "terminal_paste",
            "toggle_zoom",
            "toggle_search",
            "split_equalize",
            "undo_close_pane",
            "toggle_files_sidebar",
            "insert_path",
        ] {
            assert!(
                action_names.contains(name),
                "Action '{name}' missing from DEFAULTS"
            );
        }
    }

    #[test]
    fn us009_migrated_defaults_use_secondary() {
        let migrated = [
            "split_horizontally",
            "split_vertically",
            "close_pane",
            "new_workspace",
            "close_workspace",
            "select_workspace_1",
            "select_workspace_2",
            "select_workspace_3",
            "select_workspace_4",
            "select_workspace_5",
            "select_workspace_6",
            "select_workspace_7",
            "select_workspace_8",
            "select_workspace_9",
        ];
        for action in migrated {
            let entry = DEFAULTS
                .iter()
                .find(|d| d.action_name == action)
                .unwrap_or_else(|| panic!("missing DEFAULTS entry for {action}"));
            assert!(
                entry.key.starts_with("secondary-"),
                "action `{action}` still uses `{}` - US-009 requires `secondary-` prefix",
                entry.key,
            );
        }
    }

    #[test]
    fn no_macos_default_uses_cmd_tab_or_cmd_space() {
        for binding in DEFAULTS.iter().chain(MACOS_PLATFORM_DEFAULTS.iter()) {
            let keystroke = gpui::Keystroke::parse_with_os(binding.key, gpui::OperatingSystem::Mac)
                .expect("a default parses on macOS");
            let (modifiers, key) = (keystroke.modifiers, keystroke.key.as_str());
            assert!(
                !(key == "tab" && modifiers.platform),
                "`{}` ({}) resolves to Cmd+Tab on macOS, which the app switcher swallows",
                binding.key,
                binding.action_name,
            );
            assert!(
                !(key == "space" && modifiers == gpui::Modifiers::command()),
                "`{}` ({}) resolves to Cmd+Space on macOS, which Spotlight swallows",
                binding.key,
                binding.action_name,
            );
        }
    }

    #[test]
    fn spaces_have_two_platform_shortcuts() {
        let keys = |defaults: &[DefaultBinding], action: &str| -> Vec<&'static str> {
            defaults
                .iter()
                .filter(|binding| binding.action_name == action)
                .map(|binding| binding.key)
                .collect()
        };
        assert_eq!(
            keys(MACOS_PLATFORM_DEFAULTS, "next_space"),
            ["cmd-alt-right"]
        );
        assert_eq!(
            keys(MACOS_PLATFORM_DEFAULTS, "previous_space"),
            ["cmd-alt-left"]
        );
        assert_eq!(
            keys(OTHER_PLATFORM_DEFAULTS, "next_space"),
            ["ctrl-alt-pagedown"]
        );
        assert_eq!(
            keys(OTHER_PLATFORM_DEFAULTS, "previous_space"),
            ["ctrl-alt-pageup"]
        );
        for binding in DEFAULTS {
            assert!(
                ![
                    "ctrl-alt-pagedown",
                    "ctrl-alt-pageup",
                    "cmd-alt-right",
                    "cmd-alt-left"
                ]
                .contains(&binding.key),
                "{} already takes a space shortcut",
                binding.action_name
            );
        }
    }

    #[test]
    fn next_workspace_is_ctrl_tab_on_every_platform() {
        let next = DEFAULTS
            .iter()
            .chain(MACOS_PLATFORM_DEFAULTS.iter())
            .chain(OTHER_PLATFORM_DEFAULTS.iter())
            .filter(|d| d.action_name == "next_workspace")
            .map(|d| d.key)
            .collect::<Vec<_>>();
        assert_eq!(next, ["ctrl-tab"]);
    }

    #[test]
    fn us009_terminal_copy_paste_untouched() {
        let copy = DEFAULTS
            .iter()
            .find(|d| d.action_name == "terminal_copy")
            .expect("terminal_copy must be a default");
        assert_eq!(copy.key, "ctrl-shift-c");
        assert_eq!(copy.context, Some("Terminal"));

        let paste = DEFAULTS
            .iter()
            .find(|d| d.action_name == "terminal_paste")
            .expect("terminal_paste must be a default");
        assert_eq!(paste.key, "ctrl-shift-v");
        assert_eq!(paste.context, Some("Terminal"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn us010_cmd_c_cmd_v_bound_on_macos() {
        let copy = PLATFORM_DEFAULTS
            .iter()
            .find(|d| d.key == "cmd-c")
            .expect("cmd-c must be a macOS default");
        assert_eq!(copy.action_name, "terminal_copy");
        assert_eq!(copy.context, Some("Terminal"));

        let paste = PLATFORM_DEFAULTS
            .iter()
            .find(|d| d.key == "cmd-v")
            .expect("cmd-v must be a macOS default");
        assert_eq!(paste.action_name, "terminal_paste");
        assert_eq!(paste.context, Some("Terminal"));
    }

    #[test]
    fn ctrl_shift_a_selects_the_whole_terminal_like_ghostty() {
        let select_all = DEFAULTS
            .iter()
            .find(|d| d.action_name == "terminal_select_all")
            .expect("terminal_select_all must have a default");
        assert_eq!(select_all.key, "ctrl-shift-a");
        assert_eq!(select_all.context, Some("Terminal"));
        assert!(
            DEFAULTS
                .iter()
                .all(|d| d.key != "secondary-shift-a" && d.key != "ctrl-shift-a"
                    || d.action_name == "terminal_select_all"),
            "no other default may claim the select-all chord"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cmd_a_selects_the_whole_terminal_on_macos() {
        let select_all = PLATFORM_DEFAULTS
            .iter()
            .find(|d| d.key == "cmd-a")
            .expect("cmd-a must be a macOS default");
        assert_eq!(select_all.action_name, "terminal_select_all");
        assert_eq!(select_all.context, Some("Terminal"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cmd_f_opens_terminal_search_on_macos() {
        let search = PLATFORM_DEFAULTS
            .iter()
            .find(|d| d.key == "cmd-f")
            .expect("cmd-f must be a macOS default");
        assert_eq!(search.action_name, "toggle_search");
        assert_eq!(search.context, Some("Terminal"));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn non_macos_defaults_bind_ctrl_v_without_cmd_bindings() {
        let paste = PLATFORM_DEFAULTS
            .iter()
            .find(|d| d.key == "ctrl-v")
            .expect("ctrl-v must be a non-macOS default");
        assert_eq!(paste.action_name, "terminal_paste");
        assert_eq!(paste.context, Some("Terminal"));
        assert!(PLATFORM_DEFAULTS.iter().all(|d| !d.key.starts_with("cmd-")));
    }

    #[test]
    fn us010_ctrl_c_never_bound_to_terminal_copy() {
        let leaked_actions: Vec<&'static str> = DEFAULTS
            .iter()
            .chain(PLATFORM_DEFAULTS.iter())
            .filter(|d| super::super::apply::keystrokes_conflict(d.key, "ctrl-c"))
            .map(|d| d.action_name)
            .collect();
        assert!(
            leaked_actions.is_empty(),
            "ctrl-c must not appear in defaults (SIGINT safety); bound to: {leaked_actions:?}"
        );
    }

    #[test]
    fn us012_secondary_q_bound_to_quit_on_every_platform() {
        let quit = DEFAULTS
            .iter()
            .find(|d| d.key == "secondary-q")
            .expect("secondary-q must be a default on every platform");
        assert_eq!(quit.action_name, "quit");
        assert_eq!(
            quit.context, None,
            "the macOS Quit menu item only picks the glyph up from a global binding"
        );
    }

    #[test]
    fn us012_quit_is_not_also_a_platform_default() {
        assert!(PLATFORM_DEFAULTS.iter().all(|d| d.action_name != "quit"));
    }

    #[test]
    fn secondary_comma_opens_settings_on_every_platform() {
        let settings = DEFAULTS
            .iter()
            .find(|d| d.key == "secondary-,")
            .expect("secondary-, must be a default on every platform");
        assert_eq!(settings.action_name, "open_settings");
        assert_eq!(settings.context, None);
        assert!(
            PLATFORM_DEFAULTS
                .iter()
                .all(|d| d.action_name != "open_settings")
        );
    }
}
