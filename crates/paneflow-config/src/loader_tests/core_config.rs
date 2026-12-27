use super::super::*;
use crate::schema::*;

#[test]
fn test_missing_file_returns_defaults() {
    let config = load_config_from_path(std::path::Path::new("/nonexistent/path/config.json"));
    assert_eq!(config, PaneFlowConfig::default());
}

#[test]
fn test_invalid_json_returns_defaults() {
    let config = parse_and_validate("this is not json {{{");
    assert_eq!(config, PaneFlowConfig::default());
}

#[test]
fn test_non_object_root_is_a_typed_parse_error() {
    assert!(try_parse_and_validate("[]").is_err());
    assert!(try_parse_and_validate("null").is_err());
    assert!(try_parse_and_validate(r#""text""#).is_err());
}

#[test]
fn test_unknown_terminal_enum_falls_back_not_wipes_config() {
    let json = r#"{
        "theme": "One Dark",
        "default_shell": "/bin/zsh",
        "terminal": { "cursor_shape": "squiggle", "cursor_blink": "blinky" }
    }"#;
    let config = parse_and_validate(json);

    assert_eq!(config.theme.as_deref(), Some("One Dark"));
    assert_eq!(config.default_shell.as_deref(), Some("/bin/zsh"));

    let term = config
        .terminal
        .expect("terminal block must survive unknown enum values");
    assert_eq!(term.cursor_shape, Some(CursorShapeConfig::Block));
    assert_eq!(
        term.cursor_blink,
        Some(CursorBlinkConfig::TerminalControlled)
    );
}

#[test]
fn test_empty_json_object_returns_defaults() {
    let config = parse_and_validate("{}");
    assert_eq!(config, PaneFlowConfig::default());
}

#[test]
fn test_valid_minimal_config() {
    let json = r#"{
        "default_shell": "/bin/zsh",
        "shortcuts": {"ctrl+t": "new_tab"},
        "commands": []
    }"#;
    let config = parse_and_validate(json);
    assert_eq!(config.default_shell, Some("/bin/zsh".to_string()));
    assert_eq!(config.shortcuts.get("ctrl+t"), Some(&"new_tab".to_string()));
    assert!(config.commands.is_empty());
}

#[test]
fn test_blank_name_skipped() {
    let json = r#"{
        "commands": [
            {"name": "", "keywords": []},
            {"name": "  ", "keywords": []},
            {"name": "valid", "keywords": ["test"], "command": "echo valid"}
        ]
    }"#;
    let config = parse_and_validate(json);
    assert_eq!(config.commands.len(), 1);
    assert_eq!(config.commands[0].name, "valid");
}

#[test]
fn test_malformed_command_entry_does_not_drop_valid_siblings_or_config() {
    let json = r#"{
        "theme": "One Dark",
        "commands": [
            {"description": "missing name", "command": "bad"},
            {"name": "valid", "keywords": ["test"], "command": "echo ok"}
        ]
    }"#;

    let config = parse_and_validate(json);

    assert_eq!(config.theme.as_deref(), Some("One Dark"));
    assert_eq!(config.commands.len(), 1);
    assert_eq!(config.commands[0].name, "valid");
}

#[test]
fn test_command_requires_exactly_one_payload() {
    let config = parse_and_validate(
        r#"{
            "commands": [
                {"name": "missing"},
                {"name": "both", "command": "echo bad", "workspace": {}},
                {"name": "blank", "command": "   "},
                {"name": "valid", "command": "echo ok"}
            ]
        }"#,
    );
    assert_eq!(config.commands.len(), 1);
    assert_eq!(config.commands[0].name, "valid");
}

#[test]
fn test_command_with_workspace() {
    let json = r#"{
        "commands": [{
            "name": "dev",
            "description": "Development workspace",
            "keywords": ["dev", "work"],
            "workspace": {
                "name": "Dev Workspace",
                "cwd": "/home/user/projects",
                "color": "ff6600",
                "layout": {
                    "type": "split",
                    "direction": "horizontal",
                    "ratio": 0.5,
                    "children": [
                        {
                            "type": "pane",
                            "surfaces": [{"surface_type": "terminal", "command": "vim"}]
                        },
                        {
                            "type": "pane",
                            "surfaces": [{"surface_type": "terminal", "command": "cargo watch"}]
                        }
                    ]
                }
            }
        }]
    }"#;
    let config = parse_and_validate(json);
    assert_eq!(config.commands.len(), 1);
    let cmd = &config.commands[0];
    assert_eq!(cmd.name, "dev");
    assert_eq!(cmd.description.as_deref(), Some("Development workspace"));

    let ws = cmd.workspace().unwrap();
    assert_eq!(ws.name.as_deref(), Some("Dev Workspace"));
    assert_eq!(ws.color.as_deref(), Some("ff6600"));

    match ws.layout.as_ref().unwrap() {
        LayoutNode::Split {
            direction,
            ratio,
            children,
            ..
        } => {
            assert_eq!(direction, "horizontal");
            assert_eq!(*ratio, Some(0.5));
            assert_eq!(children.len(), 2);
        }
        _ => panic!("expected split layout"),
    }
}

#[test]
fn test_command_with_shell_command() {
    let json = r#"{
        "commands": [{
            "name": "htop",
            "keywords": ["monitor"],
            "command": "htop"
        }]
    }"#;
    let config = parse_and_validate(json);
    assert_eq!(config.commands.len(), 1);
    assert_eq!(config.commands[0].shell_command(), Some("htop"));
    assert!(config.commands[0].workspace().is_none());
}

#[test]
fn test_retired_keys_load_as_if_absent() {
    let without = r#"{
        "theme": "One Dark",
        "agent_panel": {"notify_when_agent_waiting": "AllScreens"},
        "sidebar_show": {"agent_logo": false}
    }"#;
    let with = r#"{
        "theme": "One Dark",
        "agent_panel": {
            "notify_when_agent_waiting": "AllScreens",
            "max_content_width": 900,
            "thinking_display": "Preview",
            "profiles": {"Write": {"agent": "codex", "tools": ["read"]}},
            "default_profile": "Write"
        },
        "tool_permissions": {"read": {"always_allow": ["src/"], "always_deny": ["secrets/"]}},
        "sidebar_ended_sessions": 5,
        "ai_injection_fence": false,
        "sidebar_show": {"agent_logo": false, "agent_status": false}
    }"#;
    let dir = tempfile::tempdir().unwrap();
    let with_path = dir.path().join("with.json");
    let without_path = dir.path().join("without.json");
    std::fs::write(&with_path, with).unwrap();
    std::fs::write(&without_path, without).unwrap();

    let expected = try_parse_and_validate(without).unwrap();
    assert_eq!(try_parse_and_validate(with).unwrap(), expected);
    assert_eq!(load_config_from_path(&with_path), expected);
    assert_eq!(load_config_from_path(&without_path), expected);
    assert_ne!(expected, PaneFlowConfig::default());
}

#[test]
fn test_retired_all_screens_value_loads_as_primary_screen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("paneflow.json");
    std::fs::write(
        &path,
        r#"{"agent_panel": {"notify_when_agent_waiting": "AllScreens"}}"#,
    )
    .unwrap();
    let config = load_config_from_path(&path);
    assert_eq!(
        config
            .agent_panel
            .expect("agent_panel block")
            .notify_when_agent_waiting,
        Some(crate::schema::NotifyWhenAgentWaiting::PrimaryScreen)
    );
}

#[test]
fn old_glass_interface_style_resolves_to_an_independent_glass_switch() {
    use crate::schema::{BackgroundStyle, InterfaceStyle};

    for (json, glass) in [
        (
            r#"{"interface_style":"glass","background_style":"blended"}"#,
            true,
        ),
        (
            r#"{"interface_style":"glass","background_style":"blended","glass_panes":false}"#,
            false,
        ),
    ] {
        let config = try_parse_and_validate(json).unwrap();
        assert_eq!(config.resolved_interface_style(), InterfaceStyle::Rounded);
        assert_eq!(config.glass_panes_enabled(), glass);
        assert_eq!(config.resolved_background_style(), BackgroundStyle::Blended);
    }
}

#[cfg(windows)]
#[test]
fn a_config_lock_made_by_an_administrator_still_locks() {
    if paneflow_process::rights::ran_with_ordinary_rights(
        a_config_lock_made_by_an_administrator_still_locks,
    )
    .unwrap()
    {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("paneflow.json");
    drop(lock_config_write(&path).unwrap());
    let lock = home.path().join(".paneflow.json.lock");
    let _restored = crate::administrator_files::made_by_an_administrator(&lock);

    let _held = lock_config_write(&path).unwrap();
    let second = std::fs::File::open(&lock).unwrap();
    assert!(matches!(
        second.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
}
