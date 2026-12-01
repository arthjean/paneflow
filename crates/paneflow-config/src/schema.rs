mod agent_grants;
mod agent_panel;
mod agent_sandbox;
mod config;
mod identity;
mod ipc;
mod language_servers;
mod layout;
mod program_resume;
mod session;
mod space;
mod terminal;

pub use agent_grants::*;
pub use agent_panel::*;
pub use agent_sandbox::*;
pub use config::*;
pub use identity::*;
pub use ipc::*;
pub use language_servers::*;
pub use layout::*;
pub use program_resume::*;
pub use session::*;
pub use space::*;
pub use terminal::*;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet, HashMap};

    fn object_keys(value: &serde_json::Value) -> BTreeSet<String> {
        value
            .as_object()
            .expect("expected JSON object")
            .keys()
            .cloned()
            .collect()
    }

    fn key_set(keys: &[&str]) -> BTreeSet<String> {
        keys.iter().map(|key| (*key).to_string()).collect()
    }

    fn assert_doc_mentions_property_keys(doc: &str, value: &serde_json::Value, context: &str) {
        for key in value
            .as_object()
            .expect("expected schema properties")
            .keys()
        {
            let bare = format!("`{key}`");
            let nested = format!(".{key}`");
            assert!(
                doc.contains(&bare) || doc.contains(&nested),
                "configuration docs do not mention public schema key {context}.{key}"
            );
        }
    }

    #[test]
    fn public_json_schema_covers_every_config_field() {
        let config = PaneFlowConfig {
            shortcuts: HashMap::new(),
            default_shell: Some("sh".to_string()),
            theme: Some("One Dark".to_string()),
            theme_mode: Some("dark".to_string()),
            commands: Vec::new(),
            window_decorations: Some("client".to_string()),
            background_style: Some(BackgroundStyle::Blended),
            window_backdrop: Some("auto".to_string()),
            windows_terminal_material: Some(true),
            windows_chrome_material: Some(true),
            windows_material_veil: Some(true),
            macos_chrome_material: Some(true),
            linux_terminal_material: Some(true),
            linux_chrome_material: Some(true),
            unfocused_pane_opacity: Some(0.7),
            reduce_motion: Some(false),
            comfortable_density: Some(true),
            interface_style: Some(InterfaceStyle::Classic),
            app_icon: Some(AppIcon::Black),
            sidebar_show: SidebarShow {
                branch: Some(true),
                diffstat: Some(true),
                pr: Some(true),
                status: Some(false),
                indent_guide: Some(true),
                agents: Some(false),
                usage: Some(false),
                agent_logo: Some(false),
                agent_workspace: Some(false),
                shimmer: Some(false),
                agent_shimmer: Some(false),
                agent_all_spaces: Some(true),
            },
            sidebar_group_by: Some(SidebarGroupBy::Status),
            workspace_icon: Some(WorkspaceIcon::Pixel),
            editor: EditorDisplayConfig {
                minimap: Some(true),
                scrollbar: Some(false),
                word_wrap: Some(true),
                markdown_rendered: Some(true),
                csv_table: Some(false),
                semantic_tokens: Some(true),
            },
            browser: BrowserConfig {
                open_local_links: Some(true),
                search_engine: Some(SearchEngine::Custom),
                custom_search: Some("https://search.example.com/?q=%s".to_string()),
                default_zoom: Some(125),
                keep_history: Some(false),
                gpu_presentation: Some(false),
            },
            language_servers: LanguageServersConfig(BTreeMap::from([(
                "gopls".to_string(),
                LanguageServerEntry {
                    command: Some("gopls".to_string()),
                    args: Some(Vec::new()),
                    extensions: Some(vec!["go".to_string()]),
                    language_id: Some("go".to_string()),
                    enabled: Some(true),
                    initialization_options: Some(serde_json::json!({})),
                    settings: Some(serde_json::json!({"semanticTokens": true})),
                },
            )])),
            automation: AutomationConfig {
                tab_auto_naming: Some(true),
            },
            worktrees: WorktreesConfig {
                dir: Some("/tmp/worktrees".to_string()),
                auto_remove: Some(true),
                keep_limit: Some(15),
                for_new_branches: Some(true),
            },
            line_height: Some(1.0),
            cell_width: Some(1.0),
            font_family: Some("Geist Mono".to_string()),
            font_fallbacks: Some(vec!["FiraCode Nerd Font Mono".to_string()]),
            font_size: Some(13.0),
            font_weight: Some("normal".to_string()),
            option_as_meta: Some(true),
            shell_integration: Some(true),
            submit_paste_delay_ms: Some(70),
            external_editor: Some("auto".to_string()),
            claude_code_bypass_permissions: Some(false),
            ai_unrestricted: Some(true),
            ai_injection_fence: Some(false),
            ipc: Some(serde_json::json!({"scripting": true, "orchestration": false})),
            on_quit: Some(OnQuit::Stop),
            agent_prompts: Some(AgentPrompts::Paneflow),
            agent_button_visibility: [
                "claude_code_button_visible",
                "codex_button_visible",
                "opencode_button_visible",
                "pi_button_visible",
                "hermes_agent_button_visible",
                "grok_button_visible",
                "amp_button_visible",
                "gemini_button_visible",
                "copilot_button_visible",
                "factory_button_visible",
                "openclaw_button_visible",
                "muse_button_visible",
                "fx_button_visible",
            ]
            .into_iter()
            .map(|key| (key.to_string(), true))
            .collect(),
            telemetry: Some(TelemetryConfig {
                enabled: Some(false),
            }),
            terminal: Some(TerminalConfig {
                ligatures: Some(false),
                integrated_glyphs: Some(true),
                color_emoji: Some(true),
                cursor_color: Some("#007AFF".to_string()),
                scrollback_lines: Some(10_000),
                cursor_shape: Some(CursorShapeConfig::Block),
                cursor_blink: Some(CursorBlinkConfig::TerminalControlled),
                env: Some(HashMap::new()),
                scroll_multiplier: Some(1.0),
                minimum_contrast: Some(0.0),
                scrollbar: Some(true),
                osc52_clipboard: Some(Osc52ClipboardConfig::Copy),
                open_links_in: Some(OpenLinksInConfig::Dock),
                xt_checksum_report: Some(false),
                xt_checksum_extension: Some(0),
                program_resume: None,
            }),
            agent_panel: Some(AgentPanelConfig {
                notify_when_agent_waiting: Some(NotifyWhenAgentWaiting::PrimaryScreen),
            }),
            agents: Some(AgentsConfig {
                restore_conversations: Some(true),
                claude_preassign_session_id: Some(false),
                update_methods: BTreeMap::from([("codex".to_string(), "bun".to_string())]),
                default_accounts: BTreeMap::from([(
                    "claude-code".to_string(),
                    "~/.claude-work".to_string(),
                )]),
                profiles: BTreeMap::new(),
            }),
            usage: Some(UsageConfig {
                plan_limits: Some(true),
                sidebar_agents: Some(vec!["claude-code".to_string()]),
            }),
            agent_profiles: vec![AgentProfileConfig {
                name: "Claude perso".to_string(),
                agent: "claude_code".to_string(),
                env: BTreeMap::from([(
                    "CLAUDE_CONFIG_DIR".to_string(),
                    "~/.claude-perso".to_string(),
                )]),
                args: vec!["--model".to_string(), "opus".to_string()],
            }],
            spaces: vec![SpaceConfig {
                id: SpaceId::new(),
                name: "Work".to_string(),
                color: Some(SpaceColor::Blue),
                avatar: Some("work-0123456789abcdef.png".to_string()),
                env: BTreeMap::from([(
                    "CLAUDE_CONFIG_DIR".to_string(),
                    "~/.claude-work".to_string(),
                )]),
            }],
        };

        let schema_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../schemas/paneflow.schema.json");
        let schema: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(schema_path).unwrap()).unwrap();
        let serialized = serde_json::to_value(&config).unwrap();
        let loaded = crate::loader::try_parse_and_validate(&serialized.to_string()).unwrap();
        assert_eq!(
            loaded, config,
            "every serialized PaneFlowConfig field must be owned by the canonical deserializer"
        );
        let mut schema_top_level = object_keys(&schema["properties"]);
        schema_top_level.remove("$schema");
        schema_top_level.remove("$schemaVersion");

        assert_eq!(
            object_keys(&serialized),
            schema_top_level,
            "top-level PaneFlowConfig and public JSON Schema drifted"
        );
        assert_eq!(
            object_keys(&serialized["sidebar_show"]),
            object_keys(&schema["properties"]["sidebar_show"]["properties"]),
            "SidebarShow and public JSON Schema drifted"
        );
        assert_eq!(
            object_keys(&serialized["editor"]),
            object_keys(&schema["properties"]["editor"]["properties"]),
            "EditorDisplayConfig and public JSON Schema drifted"
        );
        assert_eq!(
            object_keys(&serialized["browser"]),
            object_keys(&schema["properties"]["browser"]["properties"]),
            "BrowserConfig and public JSON Schema drifted"
        );
        assert_eq!(
            object_keys(&serialized["language_servers"]["gopls"]),
            object_keys(&schema["definitions"]["languageServer"]["properties"]),
            "LanguageServerEntry and public JSON Schema drifted"
        );
        assert_eq!(
            object_keys(&serialized["automation"]),
            object_keys(&schema["properties"]["automation"]["properties"]),
            "AutomationConfig and public JSON Schema drifted"
        );
        assert_eq!(
            object_keys(&serialized["worktrees"]),
            object_keys(&schema["properties"]["worktrees"]["properties"]),
            "WorktreesConfig and public JSON Schema drifted"
        );
        assert_eq!(
            object_keys(&serialized["terminal"]),
            object_keys(&schema["properties"]["terminal"]["properties"]),
            "TerminalConfig and public JSON Schema drifted"
        );
        assert_eq!(
            object_keys(&serialized["agent_panel"]),
            object_keys(&schema["properties"]["agent_panel"]["properties"]),
            "AgentPanelConfig and public JSON Schema drifted"
        );
        assert_eq!(
            object_keys(&serialized["agents"]),
            object_keys(&schema["properties"]["agents"]["properties"]),
            "AgentsConfig and public JSON Schema drifted"
        );
        assert_eq!(
            object_keys(&serialized["usage"]),
            object_keys(&schema["properties"]["usage"]["properties"]),
            "UsageConfig and public JSON Schema drifted"
        );
        assert_eq!(
            object_keys(&serialized["agent_profiles"][0]),
            object_keys(&schema["definitions"]["agentProfile"]["properties"]),
            "AgentProfileConfig and public JSON Schema drifted"
        );
        assert_eq!(
            object_keys(&serialized["spaces"][0]),
            object_keys(&schema["definitions"]["space"]["properties"]),
            "SpaceConfig and public JSON Schema drifted"
        );

        let command = CommandDefinition {
            name: "Dev".to_string(),
            description: Some("Open dev workspace".to_string()),
            keywords: vec!["dev".to_string()],
            target: CommandTarget::Workspace {
                workspace: WorkspaceDefinition {
                    name: Some("Dev".to_string()),
                    cwd: Some("~/dev".to_string()),
                    layout_preset: Some("even_h".to_string()),
                    color: Some("007aff".to_string()),
                    layout: Some(LayoutNode::Pane {
                        surfaces: vec![SurfaceDefinition {
                            surface_type: Some("terminal".to_string()),
                            name: Some("Claude".to_string()),
                            custom_name: Some("Agent".to_string()),
                            command: Some("claude".to_string()),
                            prompt: Some("Review this".to_string()),
                            cwd: Some("~/dev/app".to_string()),
                            path: Some("~/dev/app/README.md".to_string()),
                            env: Some(HashMap::new()),
                            focus: Some(true),
                            scrollback: Some("previous output".to_string()),
                            agent: Some("claude_code".to_string()),
                            font_size: Some(13.0),
                            session: Some(SessionId::new()),
                            agent_session: Some(AgentSessionRef {
                                runtime: "com.anthropic.claude-code".to_string(),
                                id: "3922faec-860a-47b1-8f2d-e6b9488c467c".to_string(),
                                cwd: Some("~/dev/app".to_string()),
                            }),
                        }],
                    }),
                },
            },
        };
        let serialized_command = serde_json::to_value(command).unwrap();
        assert_eq!(
            object_keys(&serialized_command),
            object_keys(&schema["definitions"]["commandDefinition"]["properties"]),
            "CommandDefinition and public JSON Schema drifted"
        );
        let command_schema = &schema["definitions"]["commandDefinition"];
        assert_eq!(command_schema["properties"]["name"]["pattern"], "\\S");
        assert_eq!(command_schema["oneOf"].as_array().map(Vec::len), Some(2));
        assert_eq!(
            command_schema["oneOf"][0]["required"],
            serde_json::json!(["workspace"])
        );
        assert_eq!(
            command_schema["oneOf"][0]["properties"]["command"]["type"],
            "null"
        );
        assert_eq!(
            command_schema["oneOf"][1]["required"],
            serde_json::json!(["command"])
        );
        assert_eq!(
            command_schema["oneOf"][1]["properties"]["workspace"]["type"],
            "null"
        );
        assert_eq!(
            command_schema["oneOf"][1]["properties"]["command"]["pattern"],
            "\\S"
        );
        assert_eq!(
            object_keys(&serialized_command["workspace"]),
            object_keys(&schema["definitions"]["workspaceDefinition"]["properties"]),
            "WorkspaceDefinition and public JSON Schema drifted"
        );
        assert_eq!(
            key_set(&["type", "surfaces"]),
            object_keys(&schema["definitions"]["layoutNode"]["oneOf"][0]["properties"]),
            "Pane layout node and public JSON Schema drifted"
        );
        assert_eq!(
            key_set(&["type", "direction", "ratio", "ratios", "children"]),
            object_keys(&schema["definitions"]["layoutNode"]["oneOf"][1]["properties"]),
            "Split layout node and public JSON Schema drifted"
        );
        assert_eq!(
            object_keys(&serialized_command["workspace"]["layout"]["surfaces"][0]),
            object_keys(&schema["definitions"]["surface"]["properties"]),
            "SurfaceDefinition and public JSON Schema drifted"
        );
    }

    #[test]
    fn the_public_schema_describes_every_ipc_switch_the_config_reads() {
        let schema_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../schemas/paneflow.schema.json");
        let schema: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(schema_path).unwrap()).unwrap();
        let ipc = &schema["properties"][IPC_KEY];
        assert!(ipc.is_object(), "the public schema has no `ipc` section");
        assert_eq!(object_keys(&ipc["properties"]), key_set(&IPC_SWITCH_KEYS));
        for name in IPC_SWITCH_KEYS {
            assert_eq!(
                ipc["properties"][name]["type"],
                serde_json::json!(["boolean", "null"]),
                "ipc.{name} is a nullable boolean"
            );
        }
        assert_eq!(
            ipc["additionalProperties"],
            serde_json::json!(true),
            "an unknown ipc key is ignored, not refused"
        );
    }

    #[test]
    fn public_configuration_schema_doc_mentions_schema_keys() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let schema_path = root.join("schemas/paneflow.schema.json");
        let doc_path = root.join("docs/user/configuration/schema.md");
        let schema: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(schema_path).unwrap()).unwrap();
        let doc = std::fs::read_to_string(doc_path).unwrap();

        assert_doc_mentions_property_keys(&doc, &schema["properties"], "top-level");
        assert_doc_mentions_property_keys(
            &doc,
            &schema["properties"]["terminal"]["properties"],
            "terminal",
        );
        assert_doc_mentions_property_keys(
            &doc,
            &schema["properties"]["agent_panel"]["properties"],
            "agent_panel",
        );
        assert_doc_mentions_property_keys(
            &doc,
            &schema["properties"]["agents"]["properties"],
            "agents",
        );
        assert_doc_mentions_property_keys(
            &doc,
            &schema["properties"]["usage"]["properties"],
            "usage",
        );
        assert_doc_mentions_property_keys(
            &doc,
            &schema["properties"]["sidebar_show"]["properties"],
            "sidebar_show",
        );
        assert!(
            schema["properties"]["editor"]["properties"]
                .get("semantic_tokens")
                .is_some()
                && doc.contains("`semantic_tokens`"),
            "the schema and the docs describe editor.semantic_tokens"
        );
        assert_doc_mentions_property_keys(
            &doc,
            &schema["definitions"]["languageServer"]["properties"],
            "languageServer",
        );
        assert!(
            doc.contains("\"gopls\": {")
                && doc.contains("\"settings\": { \"semanticTokens\": true }"),
            "the language_servers docs show a gopls entry with semanticTokens in its settings"
        );
        assert_doc_mentions_property_keys(
            &doc,
            &schema["definitions"]["commandDefinition"]["properties"],
            "commandDefinition",
        );
        assert_doc_mentions_property_keys(
            &doc,
            &schema["definitions"]["workspaceDefinition"]["properties"],
            "workspaceDefinition",
        );
        assert_doc_mentions_property_keys(
            &doc,
            &schema["definitions"]["layoutNode"]["oneOf"][0]["properties"],
            "paneLayoutNode",
        );
        assert_doc_mentions_property_keys(
            &doc,
            &schema["definitions"]["layoutNode"]["oneOf"][1]["properties"],
            "splitLayoutNode",
        );
        assert_doc_mentions_property_keys(
            &doc,
            &schema["definitions"]["surface"]["properties"],
            "surface",
        );

        assert!(
            doc.contains("| `font_size` | number/null | `13.0` |"),
            "configuration docs must publish the runtime font_size default"
        );
        assert!(
            doc.contains("| `line_height` | number/null | `1.0` |"),
            "configuration docs must publish the runtime line_height default"
        );
        assert!(
            doc.contains("Windows: configured -> `pwsh.exe` -> `powershell.exe`"),
            "configuration docs must describe the Windows shell fallback chain"
        );
    }

    #[test]
    fn terminal_scrollback_profiles_resolve_defaults_and_caps() {
        let cfg = TerminalConfig::default();
        assert_eq!(
            cfg.resolved_scrollback_lines_for_profile(TerminalSurfaceProfile::Normal),
            10_000
        );
        assert_eq!(
            cfg.resolved_scrollback_lines_for_profile(TerminalSurfaceProfile::Agent),
            10_000
        );
        assert_eq!(
            cfg.resolved_scrollback_lines_for_profile(TerminalSurfaceProfile::Cached),
            1_000
        );

        let cfg = TerminalConfig {
            scrollback_lines: Some(50_000),
            ..Default::default()
        };
        assert_eq!(
            cfg.resolved_scrollback_lines_for_profile(TerminalSurfaceProfile::Normal),
            50_000
        );
        assert_eq!(
            cfg.resolved_scrollback_lines_for_profile(TerminalSurfaceProfile::Agent),
            10_000
        );

        let cfg = TerminalConfig {
            scrollback_lines: Some(500),
            ..Default::default()
        };
        assert_eq!(
            cfg.resolved_scrollback_lines_for_profile(TerminalSurfaceProfile::Agent),
            500
        );
    }

    #[test]
    fn unfocused_pane_dim_alpha_inverts_clamps_and_disables() {
        assert!(
            PaneFlowConfig::default().resolved_unfocused_pane_dim_alpha() == 0.0,
            "default 1.0 opacity must paint no overlay"
        );
        let cfg = PaneFlowConfig {
            unfocused_pane_opacity: Some(1.0),
            ..Default::default()
        };
        assert_eq!(cfg.resolved_unfocused_pane_dim_alpha(), 0.0);
        let cfg = PaneFlowConfig {
            unfocused_pane_opacity: Some(-4.0),
            ..Default::default()
        };
        assert!((cfg.resolved_unfocused_pane_dim_alpha() - 0.85).abs() < 1e-6);
        let cfg = PaneFlowConfig {
            unfocused_pane_opacity: Some(12.0),
            ..Default::default()
        };
        assert_eq!(cfg.resolved_unfocused_pane_dim_alpha(), 0.0);
        let cfg = PaneFlowConfig {
            unfocused_pane_opacity: Some(f32::NAN),
            ..Default::default()
        };
        assert_eq!(cfg.resolved_unfocused_pane_dim_alpha(), 0.0);
    }

    #[test]
    fn submit_paste_delay_resolves_with_default_and_clamp() {
        assert_eq!(
            PaneFlowConfig::default().resolved_submit_paste_delay_ms(),
            70
        );
        let cfg = PaneFlowConfig {
            submit_paste_delay_ms: Some(0),
            ..Default::default()
        };
        assert_eq!(cfg.resolved_submit_paste_delay_ms(), 10);
        let cfg = PaneFlowConfig {
            submit_paste_delay_ms: Some(u64::MAX),
            ..Default::default()
        };
        assert_eq!(cfg.resolved_submit_paste_delay_ms(), 5_000);
        let cfg = PaneFlowConfig {
            submit_paste_delay_ms: Some(120),
            ..Default::default()
        };
        assert_eq!(cfg.resolved_submit_paste_delay_ms(), 120);
    }

    #[test]
    fn submit_paste_delay_serde_roundtrips() {
        let cfg: PaneFlowConfig =
            serde_json::from_str(r#"{"submit_paste_delay_ms": 90}"#).expect("valid config");
        assert_eq!(cfg.submit_paste_delay_ms, Some(90));
        assert_eq!(cfg.resolved_submit_paste_delay_ms(), 90);
        let cfg: PaneFlowConfig = serde_json::from_str("{}").expect("empty config");
        assert!(cfg.submit_paste_delay_ms.is_none());
        assert_eq!(cfg.resolved_submit_paste_delay_ms(), 70);
    }

    #[test]
    fn ai_access_toggles_default_safe_and_tolerate_garbage() {
        let cfg = PaneFlowConfig::default();
        assert!(!cfg.ai_unrestricted_enabled(), "unrestricted defaults OFF");
        assert!(cfg.ai_injection_fence_enabled(), "fence defaults ON");

        let cfg: PaneFlowConfig =
            serde_json::from_str(r#"{"ai_unrestricted": true, "ai_injection_fence": false}"#)
                .unwrap();
        assert!(cfg.ai_unrestricted_enabled());
        assert!(!cfg.ai_injection_fence_enabled());

        let cfg: PaneFlowConfig = serde_json::from_str(
            r#"{"theme": "One Dark", "ai_unrestricted": "yes", "ai_injection_fence": 0}"#,
        )
        .unwrap();
        assert!(
            !cfg.ai_unrestricted_enabled(),
            "a garbage value must never open the mode"
        );
        assert!(
            cfg.ai_injection_fence_enabled(),
            "a garbage value must never drop the fence"
        );
        assert_eq!(
            cfg.theme.as_deref(),
            Some("One Dark"),
            "siblings survive a malformed AI-access toggle"
        );
    }

    #[test]
    fn sidebar_show_is_off_by_default_and_tolerant() {
        let cfg: PaneFlowConfig = serde_json::from_str(r#"{}"#).unwrap();
        assert!(!cfg.sidebar_show.branch_enabled());
        assert!(!cfg.sidebar_show.diffstat_enabled());
        assert!(!cfg.sidebar_show.pr_enabled());
        assert!(!cfg.sidebar_show.indent_guide_enabled());
        assert!(!cfg.sidebar_show.any_enabled());
        assert!(cfg.sidebar_show.agents_enabled());
        assert!(cfg.sidebar_show.usage_enabled());
        assert!(cfg.sidebar_show.agent_logo_enabled());
        assert!(cfg.sidebar_show.agent_workspace_enabled());
        assert!(!cfg.sidebar_show.agent_all_spaces_enabled());
        assert!(cfg.sidebar_show.status_enabled());

        let cfg: PaneFlowConfig =
            serde_json::from_str(r#"{"sidebar_show": {"status": false}}"#).unwrap();
        assert!(!cfg.sidebar_show.status_enabled());
        assert!(cfg.sidebar_show.agents_enabled());

        let cfg: PaneFlowConfig =
            serde_json::from_str(r#"{"sidebar_show": {"status": "yes", "pr": true}}"#).unwrap();
        assert_eq!(cfg.sidebar_show.status, None);
        assert!(cfg.sidebar_show.status_enabled());
        assert!(cfg.sidebar_show.pr_enabled());

        let cfg: PaneFlowConfig =
            serde_json::from_str(r#"{"sidebar_show": {"agents": false, "usage": false}}"#).unwrap();
        assert!(!cfg.sidebar_show.agents_enabled());
        assert!(!cfg.sidebar_show.usage_enabled());

        let cfg: PaneFlowConfig = serde_json::from_str(
            r#"{"sidebar_show": {"agent_logo": false, "agent_workspace": 0}}"#,
        )
        .unwrap();
        assert!(!cfg.sidebar_show.agent_logo_enabled());
        assert!(cfg.sidebar_show.agent_workspace_enabled());
        assert!(cfg.sidebar_show.shimmer_enabled());
        assert!(cfg.sidebar_show.agent_shimmer_enabled());

        let cfg: PaneFlowConfig =
            serde_json::from_str(r#"{"sidebar_show": {"shimmer": false, "agent_shimmer": "off"}}"#)
                .unwrap();
        assert!(!cfg.sidebar_show.shimmer_enabled());
        assert!(cfg.sidebar_show.agent_shimmer_enabled());

        let cfg: PaneFlowConfig =
            serde_json::from_str(r#"{"sidebar_show": {"agent_all_spaces": true}}"#).unwrap();
        assert!(cfg.sidebar_show.agent_all_spaces_enabled());
        let cfg: PaneFlowConfig =
            serde_json::from_str(r#"{"sidebar_show": {"agent_all_spaces": "every"}}"#).unwrap();
        assert!(!cfg.sidebar_show.agent_all_spaces_enabled());

        let cfg: PaneFlowConfig =
            serde_json::from_str(r#"{"sidebar_show": {"agents": "hidden", "pr": true}}"#).unwrap();
        assert!(cfg.sidebar_show.agents_enabled());
        assert!(cfg.sidebar_show.pr_enabled());

        let cfg: PaneFlowConfig =
            serde_json::from_str(r#"{"sidebar_show": {"branch": true}}"#).unwrap();
        assert!(cfg.sidebar_show.branch_enabled());
        assert!(!cfg.sidebar_show.diffstat_enabled());
        assert!(cfg.sidebar_show.any_enabled());

        let cfg: PaneFlowConfig =
            serde_json::from_str(r#"{"sidebar_show": {"pr": true}}"#).unwrap();
        assert!(cfg.sidebar_show.pr_enabled());
        assert!(!cfg.sidebar_show.any_enabled());

        let cfg: PaneFlowConfig = serde_json::from_str(
            r#"{"theme": "One Dark", "sidebar_show": {"branch": "yes", "diffstat": true}}"#,
        )
        .unwrap();
        assert!(!cfg.sidebar_show.branch_enabled());
        assert!(cfg.sidebar_show.diffstat_enabled());
        assert_eq!(cfg.theme.as_deref(), Some("One Dark"));

        let cfg: PaneFlowConfig =
            serde_json::from_str(r#"{"theme": "One Dark", "sidebar_show": "detailed"}"#).unwrap();
        assert!(!cfg.sidebar_show.any_enabled());
        assert_eq!(cfg.theme.as_deref(), Some("One Dark"));
    }

    #[test]
    fn agent_panel_notifications_are_opt_in_by_default() {
        let cfg: AgentPanelConfig = serde_json::from_str(r#"{}"#).unwrap();
        assert!(cfg.notify_when_agent_waiting.is_none());
        assert_eq!(
            cfg.resolved_notify_when_agent_waiting(),
            NotifyWhenAgentWaiting::Never
        );

        let cfg: AgentPanelConfig =
            serde_json::from_str(r#"{"notify_when_agent_waiting": "Bogus"}"#).unwrap();
        assert_eq!(
            cfg.resolved_notify_when_agent_waiting(),
            NotifyWhenAgentWaiting::Never
        );

        let cfg: AgentPanelConfig =
            serde_json::from_str(r#"{"notify_when_agent_waiting": "PrimaryScreen"}"#).unwrap();
        assert_eq!(
            cfg.resolved_notify_when_agent_waiting(),
            NotifyWhenAgentWaiting::PrimaryScreen
        );
    }

    #[test]
    fn cursor_shape_and_blink_config_serde() {
        assert_eq!(CursorShapeConfig::default(), CursorShapeConfig::Block);
        assert_eq!(
            CursorBlinkConfig::default(),
            CursorBlinkConfig::TerminalControlled
        );

        let cfg: TerminalConfig =
            serde_json::from_str(r#"{"cursor_shape": "beam", "cursor_blink": "off"}"#).unwrap();
        assert_eq!(cfg.cursor_shape, Some(CursorShapeConfig::Beam));
        assert_eq!(cfg.cursor_blink, Some(CursorBlinkConfig::Off));

        let cfg: TerminalConfig = serde_json::from_str(r#"{"cursor_shape": "hollow"}"#).unwrap();
        assert_eq!(cfg.cursor_shape, Some(CursorShapeConfig::Hollow));

        let cfg: TerminalConfig = serde_json::from_str(r#"{"cursor_shape": "vintage"}"#).unwrap();
        assert_eq!(cfg.cursor_shape, Some(CursorShapeConfig::Vintage));

        let cfg: TerminalConfig =
            serde_json::from_str(r#"{"cursor_shape": "double_underline"}"#).unwrap();
        assert_eq!(cfg.cursor_shape, Some(CursorShapeConfig::DoubleUnderline));

        let cfg: TerminalConfig =
            serde_json::from_str(r#"{"cursor_shape": "filled_box"}"#).unwrap();
        assert_eq!(cfg.cursor_shape, Some(CursorShapeConfig::Block));

        let cfg: TerminalConfig = serde_json::from_str(r#"{}"#).unwrap();
        assert!(cfg.cursor_shape.is_none() && cfg.cursor_blink.is_none());
        assert_eq!(
            cfg.cursor_shape.unwrap_or_default(),
            CursorShapeConfig::Block
        );
        assert_eq!(
            cfg.cursor_blink.unwrap_or_default(),
            CursorBlinkConfig::TerminalControlled
        );
    }

    #[test]
    fn unknown_terminal_enum_values_fail_safe_without_dropping_the_document() {
        let typo: PaneFlowConfig = serde_json::from_str(
            r#"{
                "theme": "One Dark",
                "default_shell": "/bin/zsh",
                "shortcuts": {"split_right": "cmd-d"},
                "agent_panel": {"notify_when_agent_waiting": "AllScreens"},
                "terminal": {"cursor_shape": "squiggle", "scrollback_lines": 4321}
            }"#,
        )
        .expect("US-017: an unknown enum value must not fail the document");
        let terminal = typo.terminal.expect("terminal block");
        assert_eq!(terminal.cursor_shape, Some(CursorShapeConfig::Block));
        assert_eq!(terminal.scrollback_lines, Some(4321));
        assert_eq!(typo.theme.as_deref(), Some("One Dark"));
        assert_eq!(typo.default_shell.as_deref(), Some("/bin/zsh"));
        assert_eq!(
            typo.shortcuts.get("split_right").map(String::as_str),
            Some("cmd-d")
        );
        assert_eq!(
            typo.agent_panel
                .expect("agent_panel block")
                .notify_when_agent_waiting,
            Some(NotifyWhenAgentWaiting::PrimaryScreen),
            "the retired AllScreens value loads as PrimaryScreen"
        );
    }

    #[test]
    fn cursor_color_hex_normalizes_and_defaults_to_theme_when_absent() {
        let cfg: TerminalConfig = serde_json::from_str(r##"{"cursor_color": "#0a84ff"}"##).unwrap();
        assert_eq!(cfg.normalized_cursor_color().as_deref(), Some("#0A84FF"));

        let cfg: TerminalConfig = serde_json::from_str(r#"{"cursor_color": "abc"}"#).unwrap();
        assert_eq!(cfg.normalized_cursor_color().as_deref(), Some("#AABBCC"));

        let cfg: TerminalConfig =
            serde_json::from_str(r#"{"cursor_color": "not-a-color"}"#).unwrap();
        assert!(cfg.normalized_cursor_color().is_none());

        let cfg: TerminalConfig = serde_json::from_str(r#"{}"#).unwrap();
        assert!(cfg.cursor_color.is_none());
        assert!(cfg.normalized_cursor_color().is_none());
    }
}
