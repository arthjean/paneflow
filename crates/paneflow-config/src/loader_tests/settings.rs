use super::*;
use crate::schema::*;

#[test]
fn test_telemetry_missing_block() {
    let config = parse_and_validate(r#"{"default_shell": "/bin/sh"}"#);
    assert!(config.telemetry.is_none());
}

#[test]
fn test_telemetry_enabled_null_and_empty() {
    let via_null = parse_and_validate(r#"{"telemetry": {"enabled": null}}"#);
    let via_empty = parse_and_validate(r#"{"telemetry": {}}"#);

    assert_eq!(via_null.telemetry, Some(TelemetryConfig { enabled: None }));
    assert_eq!(via_empty.telemetry, Some(TelemetryConfig { enabled: None }));
    assert_eq!(via_null.telemetry, via_empty.telemetry);
}

#[test]
fn test_telemetry_enabled_true() {
    let config = parse_and_validate(r#"{"telemetry": {"enabled": true}}"#);
    assert_eq!(
        config.telemetry,
        Some(TelemetryConfig {
            enabled: Some(true)
        })
    );

    let json = serde_json::to_string(&config).unwrap();
    let reparsed = parse_and_validate(&json);
    assert_eq!(reparsed.telemetry, config.telemetry);
}

#[test]
fn test_telemetry_enabled_false() {
    let config = parse_and_validate(r#"{"telemetry": {"enabled": false}}"#);
    assert_eq!(
        config.telemetry,
        Some(TelemetryConfig {
            enabled: Some(false)
        })
    );

    let json = serde_json::to_string(&config).unwrap();
    let reparsed = parse_and_validate(&json);
    assert_eq!(reparsed.telemetry, config.telemetry);
}

#[test]
fn test_terminal_block_missing_defaults_off() {
    let config = parse_and_validate(r#"{"default_shell": "/bin/sh"}"#);
    assert!(config.terminal.is_none());
}

#[test]
fn test_terminal_ligatures_default_when_block_empty() {
    let from_empty = parse_and_validate(r#"{"terminal": {}}"#);
    let from_null = parse_and_validate(r#"{"terminal": {"ligatures": null}}"#);
    assert_eq!(
        from_empty.terminal,
        Some(TerminalConfig {
            ligatures: None,
            integrated_glyphs: None,
            color_emoji: None,
            cursor_color: None,
            scrollback_lines: None,
            cursor_shape: None,
            cursor_blink: None,
            env: None,
            scroll_multiplier: None,
            minimum_contrast: None,
            scrollbar: None,
            osc52_clipboard: None,
            open_links_in: None,
            xt_checksum_report: None,
            xt_checksum_extension: None,
            prefer_generated_titles: None,
            program_resume: None,
        })
    );
    assert_eq!(
        from_null.terminal,
        Some(TerminalConfig {
            ligatures: None,
            integrated_glyphs: None,
            color_emoji: None,
            cursor_color: None,
            scrollback_lines: None,
            cursor_shape: None,
            cursor_blink: None,
            env: None,
            scroll_multiplier: None,
            minimum_contrast: None,
            scrollbar: None,
            osc52_clipboard: None,
            open_links_in: None,
            xt_checksum_report: None,
            xt_checksum_extension: None,
            prefer_generated_titles: None,
            program_resume: None,
        })
    );
}

#[test]
fn test_terminal_ligatures_true() {
    let config = parse_and_validate(r#"{"terminal": {"ligatures": true}}"#);
    assert_eq!(
        config.terminal,
        Some(TerminalConfig {
            ligatures: Some(true),
            integrated_glyphs: None,
            color_emoji: None,
            cursor_color: None,
            scrollback_lines: None,
            cursor_shape: None,
            cursor_blink: None,
            env: None,
            scroll_multiplier: None,
            minimum_contrast: None,
            scrollbar: None,
            osc52_clipboard: None,
            open_links_in: None,
            xt_checksum_report: None,
            xt_checksum_extension: None,
            prefer_generated_titles: None,
            program_resume: None,
        })
    );

    let json = serde_json::to_string(&config).unwrap();
    let reparsed = parse_and_validate(&json);
    assert_eq!(reparsed.terminal, config.terminal);
}

#[test]
fn test_terminal_ligatures_false() {
    let config = parse_and_validate(r#"{"terminal": {"ligatures": false}}"#);
    assert_eq!(
        config.terminal,
        Some(TerminalConfig {
            ligatures: Some(false),
            integrated_glyphs: None,
            color_emoji: None,
            cursor_color: None,
            scrollback_lines: None,
            cursor_shape: None,
            cursor_blink: None,
            env: None,
            scroll_multiplier: None,
            minimum_contrast: None,
            scrollbar: None,
            osc52_clipboard: None,
            open_links_in: None,
            xt_checksum_report: None,
            xt_checksum_extension: None,
            prefer_generated_titles: None,
            program_resume: None,
        })
    );
}

#[test]
fn test_terminal_integrated_glyphs_default_on_and_false_opt_out() {
    let absent = parse_and_validate(r#"{"terminal": {}}"#);
    assert!(
        absent
            .terminal
            .as_ref()
            .expect("terminal block present")
            .resolved_integrated_glyphs(),
        "absent terminal.integrated_glyphs resolves to enabled"
    );

    let disabled = parse_and_validate(r#"{"terminal": {"integrated_glyphs": false}}"#);
    assert_eq!(
        disabled.terminal,
        Some(TerminalConfig {
            ligatures: None,
            integrated_glyphs: Some(false),
            color_emoji: None,
            cursor_color: None,
            scrollback_lines: None,
            cursor_shape: None,
            cursor_blink: None,
            env: None,
            scroll_multiplier: None,
            minimum_contrast: None,
            scrollbar: None,
            osc52_clipboard: None,
            open_links_in: None,
            xt_checksum_report: None,
            xt_checksum_extension: None,
            prefer_generated_titles: None,
            program_resume: None,
        })
    );
    assert!(
        !disabled
            .terminal
            .as_ref()
            .expect("terminal block present")
            .resolved_integrated_glyphs(),
        "explicit false disables integrated glyphs"
    );
}

#[test]
fn test_terminal_color_emoji_default_on_and_false_opt_out() {
    let absent = parse_and_validate(r#"{"terminal": {}}"#);
    assert!(
        absent
            .terminal
            .as_ref()
            .expect("terminal block present")
            .resolved_color_emoji(),
        "absent terminal.color_emoji resolves to enabled"
    );

    let disabled = parse_and_validate(r#"{"terminal": {"color_emoji": false}}"#);
    assert_eq!(
        disabled.terminal,
        Some(TerminalConfig {
            ligatures: None,
            integrated_glyphs: None,
            color_emoji: Some(false),
            cursor_color: None,
            scrollback_lines: None,
            cursor_shape: None,
            cursor_blink: None,
            env: None,
            scroll_multiplier: None,
            minimum_contrast: None,
            scrollbar: None,
            osc52_clipboard: None,
            open_links_in: None,
            xt_checksum_report: None,
            xt_checksum_extension: None,
            prefer_generated_titles: None,
            program_resume: None,
        })
    );
    assert!(
        !disabled
            .terminal
            .as_ref()
            .expect("terminal block present")
            .resolved_color_emoji(),
        "explicit false disables color emoji"
    );
}

#[test]
fn test_terminal_scrollback_lines_resolves_to_default_when_absent() {
    let config = parse_and_validate(r#"{"terminal": {}}"#);
    let tc = config.terminal.expect("terminal block present");
    assert_eq!(
        tc.resolved_scrollback_lines(),
        TerminalConfig::DEFAULT_SCROLLBACK_LINES
    );
}

#[test]
fn test_terminal_scrollback_lines_clamps_out_of_range() {
    let tc = TerminalConfig {
        ligatures: None,
        integrated_glyphs: None,
        color_emoji: None,
        cursor_color: None,
        scrollback_lines: Some(50),
        cursor_shape: None,
        cursor_blink: None,
        env: None,
        scroll_multiplier: None,
        minimum_contrast: None,
        scrollbar: None,
        osc52_clipboard: None,
        open_links_in: None,
        xt_checksum_report: None,
        xt_checksum_extension: None,
        prefer_generated_titles: None,
        program_resume: None,
    };
    assert_eq!(
        tc.resolved_scrollback_lines(),
        TerminalConfig::MIN_SCROLLBACK_LINES
    );
    let tc = TerminalConfig {
        ligatures: None,
        integrated_glyphs: None,
        color_emoji: None,
        cursor_color: None,
        scrollback_lines: Some(20_000_000),
        cursor_shape: None,
        cursor_blink: None,
        env: None,
        scroll_multiplier: None,
        minimum_contrast: None,
        scrollbar: None,
        osc52_clipboard: None,
        open_links_in: None,
        xt_checksum_report: None,
        xt_checksum_extension: None,
        prefer_generated_titles: None,
        program_resume: None,
    };
    assert_eq!(
        tc.resolved_scrollback_lines(),
        TerminalConfig::MAX_SCROLLBACK_LINES
    );
}

#[test]
fn test_terminal_env_round_trip() {
    let config = parse_and_validate(
        r#"{"terminal": {"env": {"RUST_LOG": "debug", "ANTHROPIC_API_KEY": "sk-x"}}}"#,
    );
    let env = config
        .terminal
        .as_ref()
        .and_then(|t| t.env.as_ref())
        .expect("terminal.env must parse");
    assert_eq!(env.get("RUST_LOG").map(String::as_str), Some("debug"));
    assert_eq!(
        env.get("ANTHROPIC_API_KEY").map(String::as_str),
        Some("sk-x")
    );

    let json = serde_json::to_string(&config).unwrap();
    let reparsed = parse_and_validate(&json);
    assert_eq!(reparsed.terminal, config.terminal);
}

#[test]
fn test_terminal_env_absent_is_none() {
    let config = parse_and_validate(r#"{"terminal": {}}"#);
    assert!(
        config
            .terminal
            .expect("terminal block present")
            .env
            .is_none(),
        "US-014: absent terminal.env must be None"
    );
}

#[test]
fn test_scroll_multiplier_resolver_default_and_clamp() {
    assert_eq!(
        TerminalConfig::default().resolved_scroll_multiplier(),
        1.0,
        "absent → default 1.0"
    );
    assert_eq!(
        TerminalConfig {
            scroll_multiplier: Some(0.01),
            ..Default::default()
        }
        .resolved_scroll_multiplier(),
        TerminalConfig::MIN_SCROLL_MULTIPLIER,
        "below min → clamped"
    );
    assert_eq!(
        TerminalConfig {
            scroll_multiplier: Some(99.0),
            ..Default::default()
        }
        .resolved_scroll_multiplier(),
        TerminalConfig::MAX_SCROLL_MULTIPLIER,
        "above max → clamped"
    );
    assert_eq!(
        TerminalConfig {
            scroll_multiplier: Some(2.5),
            ..Default::default()
        }
        .resolved_scroll_multiplier(),
        2.5,
        "in range → unchanged"
    );
}

#[test]
fn test_minimum_contrast_resolver_default_clamp_and_non_finite() {
    use crate::schema::MinimumContrast;

    assert_eq!(
        TerminalConfig::default().minimum_contrast(),
        MinimumContrast::Automatic,
        "absent → automatic"
    );
    assert_eq!(
        TerminalConfig::default().resolved_minimum_contrast(),
        TerminalConfig::DEFAULT_MINIMUM_CONTRAST,
        "automatic → Lc 60"
    );
    assert_eq!(
        TerminalConfig {
            minimum_contrast: Some(45.0),
            ..Default::default()
        }
        .resolved_minimum_contrast(),
        45.0
    );
    assert_eq!(
        TerminalConfig {
            minimum_contrast: Some(0.0),
            ..Default::default()
        }
        .resolved_minimum_contrast(),
        0.0,
        "an explicit zero is the only off switch"
    );
    assert_eq!(
        TerminalConfig {
            minimum_contrast: Some(500.0),
            ..Default::default()
        }
        .resolved_minimum_contrast(),
        TerminalConfig::MAX_MINIMUM_CONTRAST,
        "above max → clamped"
    );
    for rejected in [-5.0, f32::NAN, f32::INFINITY] {
        let config = TerminalConfig {
            minimum_contrast: Some(rejected),
            ..Default::default()
        };
        assert!(
            matches!(config.minimum_contrast(), MinimumContrast::Rejected(_)),
            "{rejected} must be rejected rather than clamped"
        );
        assert_eq!(
            config.resolved_minimum_contrast(),
            TerminalConfig::DEFAULT_MINIMUM_CONTRAST,
            "{rejected} → automatic"
        );
    }
    let parsed: TerminalConfig = serde_json::from_str(r#"{"minimum_contrast": "abc"}"#).unwrap();
    assert_eq!(
        parsed.minimum_contrast, None,
        "lenient parse drops a string"
    );
    assert_eq!(
        parsed.resolved_minimum_contrast(),
        TerminalConfig::DEFAULT_MINIMUM_CONTRAST,
        "a dropped string falls back to automatic"
    );
}

#[test]
fn test_minimum_contrast_survives_an_absent_terminal_block() {
    let config = parse_and_validate(r#"{}"#);
    assert!(config.terminal.is_none());
    assert_eq!(
        config.terminal.as_ref().map_or_else(
            || TerminalConfig::default().resolved_minimum_contrast(),
            TerminalConfig::resolved_minimum_contrast,
        ),
        TerminalConfig::DEFAULT_MINIMUM_CONTRAST,
        "a fresh install with no terminal block still gets the automatic default"
    );
}

#[test]
fn test_scroll_multiplier_serde_roundtrip() {
    let config = parse_and_validate(r#"{"terminal": {"scroll_multiplier": 3.0}}"#);
    let tc = config.terminal.expect("terminal block present");
    assert_eq!(tc.scroll_multiplier, Some(3.0));
    assert_eq!(tc.resolved_scroll_multiplier(), 3.0);

    let absent = parse_and_validate(r#"{"terminal": {}}"#);
    let tc = absent.terminal.expect("terminal block present");
    assert!(tc.scroll_multiplier.is_none());
    assert_eq!(tc.resolved_scroll_multiplier(), 1.0);
}

#[test]
fn test_terminal_ligatures_wrong_type_falls_back_to_defaults() {
    let config = parse_and_validate(
        r#"{"theme": "One Dark", "terminal": {"ligatures": "yes", "color_emoji": false}}"#,
    );
    assert_eq!(config.theme.as_deref(), Some("One Dark"));
    let terminal = config.terminal.expect("terminal block survives");
    assert_eq!(terminal.ligatures, None);
    assert_eq!(terminal.color_emoji, Some(false));
}

#[test]
fn checksum_reports_are_off_by_default_and_opt_in() {
    let defaults = TerminalConfig::default();
    assert!(!defaults.resolved_xt_checksum_report());
    assert_eq!(defaults.resolved_xt_checksum_extension(), 0);

    let config = parse_and_validate(
        r#"{"terminal": {"xt_checksum_report": true, "xt_checksum_extension": 31}}"#,
    );
    let terminal = config.terminal.unwrap();
    assert!(terminal.resolved_xt_checksum_report());
    assert_eq!(terminal.resolved_xt_checksum_extension(), 31);
}

#[test]
#[tracing_test::traced_test]
fn an_out_of_range_checksum_extension_drops_only_its_own_key() {
    for invalid in ["32", "-1", "1.5", "\"4\""] {
        let dir = tempfile::TempDir::new().expect("scratch config directory");
        let path = dir.path().join("paneflow.json");
        std::fs::write(
            &path,
            format!(
                r#"{{"theme": "One Dark", "terminal": {{"xt_checksum_report": true, "xt_checksum_extension": {invalid}}}}}"#
            ),
        )
        .expect("config file");
        let config = load_config_from_path(&path);
        assert_eq!(config.theme.as_deref(), Some("One Dark"), "{invalid}");
        let terminal = config.terminal.expect("terminal block survives");
        assert_eq!(terminal.xt_checksum_extension, None, "{invalid}");
        assert_eq!(terminal.resolved_xt_checksum_extension(), 0, "{invalid}");
        assert!(terminal.resolved_xt_checksum_report(), "{invalid}");
        assert!(
            logs_contain(&format!(
                "terminal.xt_checksum_extension must be an integer from 0 to 31, ignoring value and using 0 value={invalid}"
            )),
            "{invalid}"
        );
    }
}

#[test]
#[tracing_test::traced_test]
fn the_largest_checksum_extension_applies_without_a_warning() {
    let config = parse_and_validate(r#"{"terminal": {"xt_checksum_extension": 31}}"#);
    assert_eq!(
        config
            .terminal
            .expect("terminal block")
            .resolved_xt_checksum_extension(),
        31
    );
    assert!(!logs_contain("xt_checksum_extension"));
}

#[test]
#[tracing_test::traced_test]
fn a_config_that_still_holds_the_legacy_backdrop_keys_loads_without_a_warning() {
    let mut root = serde_json::Map::new();
    for key in PaneFlowConfig::LEGACY_BACKGROUND_STYLE_KEYS {
        root.insert(key.to_string(), serde_json::Value::Bool(true));
    }
    root.insert(
        PaneFlowConfig::LEGACY_WINDOW_BACKDROP_KEY.to_string(),
        serde_json::Value::String("blurred".to_string()),
    );
    let json = serde_json::to_string(&serde_json::Value::Object(root)).unwrap();

    let config = try_parse_and_validate(&json).expect("the legacy keys still load");

    let expected = if cfg!(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "linux"
    )) {
        BackgroundStyle::Blended
    } else {
        BackgroundStyle::Themed
    };
    assert_eq!(config.resolved_background_style(), expected);
    assert!(!logs_contain("WARN"));
}

#[test]
fn prefer_generated_titles_defaults_on_and_a_bad_value_is_named_and_ignored() {
    assert!(TerminalConfig::default().resolved_prefer_generated_titles());
    let off = parse_and_validate(r#"{"terminal": {"prefer_generated_titles": false}}"#);
    assert!(!off.terminal.unwrap().resolved_prefer_generated_titles());

    let json = r#"{"terminal": {"prefer_generated_titles": "yes"}}"#;
    let root: serde_json::Map<String, serde_json::Value> = serde_json::from_str(json).unwrap();
    let errors = crate::loader::terminal_toggle_errors(&root);
    assert_eq!(errors.len(), 1);
    assert!(
        errors[0].contains("`terminal.prefer_generated_titles`"),
        "{}",
        errors[0]
    );
    let config = parse_and_validate(json);
    assert!(config.terminal.unwrap().resolved_prefer_generated_titles());
}
