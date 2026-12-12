use super::super::*;
use crate::schema::*;
use std::collections::{BTreeMap, HashMap};

#[test]
fn test_serialization_roundtrip() {
    let config = PaneFlowConfig {
        shortcuts: {
            let mut m = HashMap::new();
            m.insert("ctrl+n".to_string(), "new_window".to_string());
            m
        },
        default_shell: Some("/bin/fish".to_string()),
        theme: Some("One Dark".to_string()),
        theme_mode: Some("dark".to_string()),
        light_theme: Some("Alpine Milk".to_string()),
        dark_theme: Some("Basalt Shore".to_string()),
        commands: vec![CommandDefinition {
            name: "test".to_string(),
            description: Some("A test command".to_string()),
            keywords: vec!["test".to_string()],
            target: CommandTarget::Shell {
                command: "echo hello".to_string(),
            },
        }],
        window_decorations: None,
        background_style: None,
        window_backdrop: None,
        windows_terminal_material: None,
        windows_chrome_material: None,
        windows_material_veil: None,
        macos_chrome_material: None,
        linux_terminal_material: None,
        linux_chrome_material: None,
        unfocused_pane_opacity: None,
        reduce_motion: None,
        comfortable_density: None,
        interface_style: None,
        app_icon: None,
        sidebar_show: SidebarShow {
            status: Some(false),
            ..SidebarShow::default()
        },
        sidebar_group_by: None,
        workspace_icon: None,
        editor: EditorDisplayConfig::default(),
        language_servers: Default::default(),
        automation: AutomationConfig::default(),
        worktrees: WorktreesConfig::default(),
        line_height: None,
        cell_width: None,
        font_family: None,
        font_fallbacks: None,
        font_size: None,
        font_weight: None,
        option_as_meta: None,
        shell_integration: None,
        submit_paste_delay_ms: None,
        claude_code_bypass_permissions: None,
        ai_unrestricted: None,
        ai_injection_fence: None,
        ipc: Some(serde_json::json!({"scripting": true})),
        on_quit: None,
        agent_prompts: Some(crate::schema::AgentPrompts::Paneflow),
        agent_button_visibility: BTreeMap::new(),
        telemetry: None,
        terminal: None,
        agent_panel: None,
        agents: None,
        usage: None,
        external_editor: None,
        agent_profiles: Vec::new(),
        spaces: Vec::new(),
    };

    let json = serde_json::to_string_pretty(&config).unwrap();
    let reparsed = parse_and_validate(&json);
    assert_eq!(config, reparsed);
}

#[test]
fn sidebar_show_status_loads_from_a_file_and_an_invalid_value_takes_its_default() {
    let dir = tempfile::tempdir().unwrap();
    let hidden = dir.path().join("hidden.json");
    let invalid = dir.path().join("invalid.json");
    std::fs::write(
        &hidden,
        r#"{"sidebar_show": {"status": false, "pr": true}}"#,
    )
    .unwrap();
    std::fs::write(
        &invalid,
        r#"{"theme": "One Dark", "sidebar_show": {"status": "yes", "pr": true}}"#,
    )
    .unwrap();

    let loaded = load_config_from_path(&hidden);
    assert_eq!(loaded.sidebar_show.status, Some(false));
    assert!(!loaded.sidebar_show.status_enabled());
    assert!(loaded.sidebar_show.pr_enabled());
    let json = serde_json::to_string_pretty(&loaded).unwrap();
    assert_eq!(try_parse_and_validate(&json).unwrap(), loaded);

    let tolerant = load_config_from_path(&invalid);
    assert_eq!(tolerant.sidebar_show.status, None);
    assert!(tolerant.sidebar_show.status_enabled());
    assert!(tolerant.sidebar_show.pr_enabled());
    assert_eq!(tolerant.theme.as_deref(), Some("One Dark"));
}

#[test]
fn test_nary_layout_roundtrip() {
    let make_pane = |name: &str| LayoutNode::Pane {
        surfaces: vec![SurfaceDefinition {
            surface_type: Some("terminal".to_string()),
            name: Some(name.to_string()),
            ..Default::default()
        }],
    };

    let top_row = LayoutNode::Split {
        direction: "vertical".to_string(),
        ratio: None,
        ratios: Some(vec![0.33, 0.33, 0.34]),
        children: vec![make_pane("A"), make_pane("B"), make_pane("C")],
    };
    let bottom_row = LayoutNode::Split {
        direction: "vertical".to_string(),
        ratio: None,
        ratios: Some(vec![0.33, 0.33, 0.34]),
        children: vec![make_pane("D"), make_pane("E"), make_pane("F")],
    };
    let root = LayoutNode::Split {
        direction: "horizontal".to_string(),
        ratio: None,
        ratios: Some(vec![0.5, 0.5]),
        children: vec![top_row, bottom_row],
    };

    let json = serde_json::to_string_pretty(&root).unwrap();
    let deserialized: LayoutNode = serde_json::from_str(&json).unwrap();
    assert_eq!(root, deserialized);
}

#[test]
fn test_legacy_binary_still_works() {
    let json = r#"{
        "type": "split",
        "direction": "horizontal",
        "ratio": 0.6,
        "children": [
            {"type": "pane", "surfaces": [{"surface_type": "terminal"}]},
            {"type": "pane", "surfaces": [{"surface_type": "terminal"}]}
        ]
    }"#;
    let node: LayoutNode = serde_json::from_str(json).unwrap();
    match &node {
        LayoutNode::Split {
            ratio,
            ratios,
            children,
            ..
        } => {
            assert_eq!(*ratio, Some(0.6));
            assert!(ratios.is_none());
            assert_eq!(children.len(), 2);
        }
        _ => panic!("expected split"),
    }
}

#[test]
fn test_layout_node_leaf_count() {
    let single = LayoutNode::Pane {
        surfaces: vec![Default::default()],
    };
    assert_eq!(single.leaf_count(), 1);

    let flat = LayoutNode::Split {
        direction: "vertical".to_string(),
        ratio: None,
        ratios: Some(vec![0.33, 0.33, 0.34]),
        children: vec![
            LayoutNode::Pane {
                surfaces: vec![Default::default()],
            },
            LayoutNode::Pane {
                surfaces: vec![Default::default()],
            },
            LayoutNode::Pane {
                surfaces: vec![Default::default()],
            },
        ],
    };
    assert_eq!(flat.leaf_count(), 3);

    let nested = LayoutNode::Split {
        direction: "horizontal".to_string(),
        ratio: None,
        ratios: Some(vec![0.5, 0.5]),
        children: vec![flat.clone(), flat],
    };
    assert_eq!(nested.leaf_count(), 6);
}

#[test]
fn test_resolved_ratios_nary() {
    let node = LayoutNode::Split {
        direction: "vertical".to_string(),
        ratio: None,
        ratios: Some(vec![0.25, 0.25, 0.5]),
        children: vec![
            LayoutNode::Pane {
                surfaces: vec![Default::default()],
            },
            LayoutNode::Pane {
                surfaces: vec![Default::default()],
            },
            LayoutNode::Pane {
                surfaces: vec![Default::default()],
            },
        ],
    };
    assert_eq!(node.resolved_ratios(), vec![0.25, 0.25, 0.5]);
}

#[test]
fn test_resolved_ratios_legacy_binary() {
    let node = LayoutNode::Split {
        direction: "horizontal".to_string(),
        ratio: Some(0.6),
        ratios: None,
        children: vec![
            LayoutNode::Pane {
                surfaces: vec![Default::default()],
            },
            LayoutNode::Pane {
                surfaces: vec![Default::default()],
            },
        ],
    };
    let rs = node.resolved_ratios();
    assert_eq!(rs.len(), 2);
    assert!((rs[0] - 0.6).abs() < f64::EPSILON);
    assert!((rs[1] - 0.4).abs() < f64::EPSILON);
}

#[test]
fn test_resolved_ratios_rejects_nan_and_negative() {
    let node = LayoutNode::Split {
        direction: "vertical".to_string(),
        ratio: None,
        ratios: Some(vec![f64::NAN, -0.5, 2.0]),
        children: vec![
            LayoutNode::Pane {
                surfaces: vec![Default::default()],
            },
            LayoutNode::Pane {
                surfaces: vec![Default::default()],
            },
            LayoutNode::Pane {
                surfaces: vec![Default::default()],
            },
        ],
    };
    let rs = node.resolved_ratios();
    assert_eq!(rs.len(), 3);
    assert!(rs
        .iter()
        .all(|&r| r.is_finite() && (0.01 - 1e-9..=1.0).contains(&r)));
    let sum: f64 = rs.iter().sum();
    assert!(
        (sum - 1.0).abs() < 0.05,
        "ratios must stay near 1.0, got {sum}"
    );
}

#[test]
fn test_resolved_ratios_floor_respected_after_normalize() {
    let node = LayoutNode::Split {
        direction: "vertical".to_string(),
        ratio: None,
        ratios: Some(vec![1.0, 0.005]),
        children: vec![
            LayoutNode::Pane {
                surfaces: vec![Default::default()],
            },
            LayoutNode::Pane {
                surfaces: vec![Default::default()],
            },
        ],
    };
    let rs = node.resolved_ratios();
    assert_eq!(rs.len(), 2);
    assert!(
        rs.iter().all(|&r| r >= 0.01 - 1e-9),
        "every ratio must stay at/above the 0.01 floor after normalize, got {rs:?}"
    );
}

#[test]
fn test_resolved_ratios_length_mismatch_falls_back() {
    let node = LayoutNode::Split {
        direction: "horizontal".to_string(),
        ratio: None,
        ratios: Some(vec![0.9]),
        children: vec![
            LayoutNode::Pane {
                surfaces: vec![Default::default()],
            },
            LayoutNode::Pane {
                surfaces: vec![Default::default()],
            },
        ],
    };
    let rs = node.resolved_ratios();
    assert_eq!(rs, vec![0.5, 0.5]);
}

#[test]
fn test_resolved_ratios_fallback_equal() {
    let node = LayoutNode::Split {
        direction: "vertical".to_string(),
        ratio: None,
        ratios: None,
        children: vec![
            LayoutNode::Pane {
                surfaces: vec![Default::default()],
            },
            LayoutNode::Pane {
                surfaces: vec![Default::default()],
            },
            LayoutNode::Pane {
                surfaces: vec![Default::default()],
            },
        ],
    };
    let rs = node.resolved_ratios();
    assert_eq!(rs.len(), 3);
    for r in &rs {
        assert!((r - 1.0 / 3.0).abs() < f64::EPSILON);
    }
}

#[test]
fn a_mistral_vibe_visibility_that_is_not_a_boolean_is_reported_and_left_at_its_default() {
    let json = r#"{ "vibe_button_visible": "yes", "fx_button_visible": false }"#;
    let root: serde_json::Map<String, serde_json::Value> = serde_json::from_str(json).unwrap();
    let errors = crate::loader::agent_button_visibility_errors(&root);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("`vibe_button_visible`"), "{errors:?}");
    assert!(errors[0].contains("\"yes\""), "{errors:?}");
    let config = crate::loader::try_parse_and_validate(json).unwrap();
    assert_eq!(config.agent_button_visible("vibe_button_visible"), None);
    assert_eq!(
        config.agent_button_visible("fx_button_visible"),
        Some(false)
    );

    let valid = r#"{ "vibe_button_visible": false, "vibe_button_visible_x": 1 }"#;
    let root: serde_json::Map<String, serde_json::Value> = serde_json::from_str(valid).unwrap();
    assert!(crate::loader::agent_button_visibility_errors(&root).is_empty());
    assert_eq!(
        crate::loader::try_parse_and_validate(valid)
            .unwrap()
            .agent_button_visible("vibe_button_visible"),
        Some(false)
    );
}

#[test]
fn a_goose_visibility_that_is_not_a_boolean_is_reported_and_left_at_its_default() {
    let json = r#"{ "goose_button_visible": "yes" }"#;
    let root: serde_json::Map<String, serde_json::Value> = serde_json::from_str(json).unwrap();
    let errors = crate::loader::agent_button_visibility_errors(&root);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("`goose_button_visible`"), "{errors:?}");
    let config = crate::loader::try_parse_and_validate(json).unwrap();
    assert_eq!(config.agent_button_visible("goose_button_visible"), None);

    let hidden =
        crate::loader::try_parse_and_validate(r#"{ "goose_button_visible": false }"#).unwrap();
    assert_eq!(
        hidden.agent_button_visible("goose_button_visible"),
        Some(false)
    );
}

#[test]
fn agent_button_visibility_reads_any_catalog_key_and_ignores_other_values() {
    let config = crate::loader::try_parse_and_validate(
        r#"{
            "$schema": "https://example.invalid/schema.json",
            "codex_button_visible": false,
            "alpha_button_visible": true,
            "beta_button_visible": "yes",
            "gamma_button_visible": null,
            "font_size": 14
        }"#,
    )
    .unwrap();
    assert_eq!(
        config.agent_button_visible("codex_button_visible"),
        Some(false)
    );
    assert_eq!(
        config.agent_button_visible("alpha_button_visible"),
        Some(true)
    );
    assert_eq!(config.agent_button_visible("beta_button_visible"), None);
    assert_eq!(config.agent_button_visible("gamma_button_visible"), None);
    assert_eq!(config.agent_button_visibility.len(), 2);
    assert_eq!(config.font_size, Some(14.0));
    let reloaded =
        crate::loader::try_parse_and_validate(&serde_json::to_string(&config).unwrap()).unwrap();
    assert_eq!(reloaded, config);
}
