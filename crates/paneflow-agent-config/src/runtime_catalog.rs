#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimePlatform {
    Linux,
    Macos,
    Windows,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeHookAdapter {
    Claude,
    Codex,
    None,
}

#[derive(Debug, Clone, Copy)]
pub struct RuntimeDisplay {
    pub order: u16,
    pub tint: Option<u32>,
    pub icon_asset_path: &'static str,
    pub icon_multicolor: bool,
    pub badge_tile: Option<u32>,
    pub badge_logo: Option<u32>,
    pub badge_icon: Option<RuntimeBadgeIcon>,
    pub visibility_config_key: &'static str,
    pub status_since: RuntimeStatusSince,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeStatusSince {
    Unknown,
    Everywhere(&'static str),
    PerPlatform {
        linux: Option<&'static str>,
        macos: Option<&'static str>,
        windows: Option<&'static str>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeStatusSupport {
    Unknown,
    Since(&'static str),
    NotReported,
}

impl RuntimeStatusSince {
    pub fn on(self, platform: RuntimePlatform) -> RuntimeStatusSupport {
        match self {
            Self::Unknown => RuntimeStatusSupport::Unknown,
            Self::Everywhere(version) => RuntimeStatusSupport::Since(version),
            Self::PerPlatform {
                linux,
                macos,
                windows,
            } => match platform {
                RuntimePlatform::Linux => linux,
                RuntimePlatform::Macos => macos,
                RuntimePlatform::Windows => windows,
            }
            .map_or(
                RuntimeStatusSupport::NotReported,
                RuntimeStatusSupport::Since,
            ),
        }
    }
}

impl RuntimePlatform {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Linux => "Linux",
            Self::Macos => "macOS",
            Self::Windows => "Windows",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeBadgeIcon {
    pub light: &'static str,
    pub dark: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct RuntimeDetection {
    pub command_aliases: &'static [&'static str],
    pub process_aliases: &'static [&'static str],
    pub script_path_signatures: &'static [&'static str],
    pub status_app: Option<&'static str>,
}

#[derive(Debug, Clone, Copy)]
pub struct RuntimeEnvironment {
    pub strip_inherited: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeSkillsDir {
    Claude,
    Agents,
}

#[derive(Debug, Clone, Copy)]
pub struct RuntimeIntegration {
    pub summary: &'static str,
    pub post_install_step: Option<&'static str>,
    pub hook_adapter: RuntimeHookAdapter,
    pub skills_dir: Option<RuntimeSkillsDir>,
    pub program_resume: Option<RuntimeProgramResume>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeProgramResume {
    Native,
    Hook,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeProgramResumeHookConfig {
    Antigravity,
    Claude,
    Codex,
}

#[derive(Debug, Clone, Copy)]
pub struct RuntimeProgramResumeHook {
    pub config: RuntimeProgramResumeHookConfig,
    pub events: &'static [&'static str],
    pub session_id_field: &'static str,
    pub ignored_cwds: &'static [&'static str],
}

pub const SESSION_ID_PLACEHOLDER: &str = "{session_id}";

#[derive(Debug, Clone, Copy)]
pub struct RuntimeResume {
    pub session_argv: &'static [&'static str],
    pub continue_argv: Option<&'static [&'static str]>,
    pub fork_argv: Option<&'static [&'static str]>,
    pub session_id_pattern: &'static str,
    pub exec_into: &'static [&'static str],
}

#[derive(Debug, Clone, Copy)]
pub struct RuntimeTrustRule {
    pub runtime_id: &'static str,
    pub name: &'static str,
    pub platforms: &'static [RuntimePlatform],
    pub detect: bool,
    pub spec: &'static str,
}

impl RuntimeTrustRule {
    pub fn supports_current_platform(&self) -> bool {
        self.platforms.contains(&current_platform())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuntimeSessionReader {
    Claude,
    Codex,
    OpenCode,
    Pi,
    Gemini,
    Grok,
    Vibe,
    Goose,
    Fx,
}

impl RuntimeSessionReader {
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Pi => "pi",
            Self::Gemini => "gemini",
            Self::Grok => "grok",
            Self::Vibe => "vibe",
            Self::Goose => "goose",
            Self::Fx => "fx",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RuntimeSessions {
    pub reader: RuntimeSessionReader,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeSuggestedPreset {
    pub id: &'static str,
    pub command: &'static str,
    pub name: Option<&'static str>,
    pub platforms: Option<&'static [RuntimePlatform]>,
    pub tmux_compat: bool,
    pub env: &'static [(&'static str, &'static str)],
}

impl RuntimeSuggestedPreset {
    pub fn supports_current_platform(&self) -> bool {
        self.platforms
            .is_none_or(|platforms| platforms.contains(&current_platform()))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Runtime {
    pub id: &'static str,
    pub slug: &'static str,
    pub label: &'static str,
    pub platforms: &'static [RuntimePlatform],
    pub display: RuntimeDisplay,
    pub detection: RuntimeDetection,
    pub environment: RuntimeEnvironment,
    pub integration: RuntimeIntegration,
    pub program_resume_hook: Option<RuntimeProgramResumeHook>,
    pub sessions: Option<RuntimeSessions>,
    pub update: RuntimeUpdate,
    pub suggested_presets: &'static [RuntimeSuggestedPreset],
}

#[derive(Debug, Clone, Copy)]
pub struct RuntimeUpdate {
    pub npm_package: Option<&'static str>,
    pub pypi_package: Option<&'static str>,
    pub self_update: Option<&'static [&'static str]>,
    pub curl_script: Option<&'static str>,
    pub powershell_script: Option<&'static str>,
    pub npm_postinstall: bool,
    pub min_version: Option<&'static str>,
    pub latest_argv: Option<&'static [&'static str]>,
    pub latest_json_pointer: Option<&'static str>,
}

include!(concat!(env!("OUT_DIR"), "/runtime_catalog.rs"));

pub fn current_platform() -> RuntimePlatform {
    if cfg!(target_os = "windows") {
        RuntimePlatform::Windows
    } else if cfg!(target_os = "macos") {
        RuntimePlatform::Macos
    } else {
        RuntimePlatform::Linux
    }
}

impl Runtime {
    pub fn supports_current_platform(&self) -> bool {
        self.supports(current_platform())
    }

    pub fn supports(&self, platform: RuntimePlatform) -> bool {
        self.platforms.contains(&platform)
    }

    pub fn needs_identity_confirmation(&self) -> bool {
        self.detection.status_app.is_some()
    }

    pub fn confirms_identity(&self, status_app: Option<&str>) -> bool {
        self.detection
            .status_app
            .is_none_or(|expected| status_app == Some(expected))
    }

    pub fn has_launch_shim(&self) -> bool {
        !self.needs_identity_confirmation()
    }
}

pub fn launcher_runtimes(
    explicit_visibility: impl Fn(&str) -> Option<bool>,
    installed: impl Fn(&Runtime) -> bool,
) -> Vec<&'static Runtime> {
    let mut runtimes = RUNTIMES
        .iter()
        .filter(|runtime| runtime.supports_current_platform())
        .filter(|runtime| {
            explicit_visibility(runtime.display.visibility_config_key)
                .unwrap_or_else(|| installed(runtime))
        })
        .collect::<Vec<_>>();
    runtimes.sort_by_key(|runtime| runtime.display.order);
    runtimes
}

pub fn visibility_config_keys() -> impl Iterator<Item = &'static str> {
    RUNTIMES
        .iter()
        .map(|runtime| runtime.display.visibility_config_key)
}

pub fn runtime_by_id(id: &str) -> Option<&'static Runtime> {
    RUNTIMES.iter().find(|runtime| runtime.id == id)
}

pub fn is_runtime_label(text: &str) -> bool {
    RUNTIMES.iter().any(|runtime| runtime.label == text)
}

pub fn runtime_by_slug(slug: &str) -> Option<&'static Runtime> {
    RUNTIMES.iter().find(|runtime| runtime.slug == slug)
}

pub fn runtime_by_preset_id(id: &str) -> Option<&'static Runtime> {
    RUNTIMES.iter().find(|runtime| {
        runtime
            .suggested_presets
            .first()
            .is_some_and(|preset| preset.id == id)
    })
}

pub fn runtime_by_status_app(app: &str) -> Option<&'static Runtime> {
    RUNTIMES
        .iter()
        .find(|runtime| runtime.detection.status_app == Some(app))
}

pub fn runtime_by_command_alias(alias: &str) -> Option<&'static Runtime> {
    RUNTIMES
        .iter()
        .find(|runtime| runtime.detection.command_aliases.contains(&alias))
}

pub fn runtime_by_process_alias(alias: &str) -> Option<&'static Runtime> {
    RUNTIMES
        .iter()
        .find(|runtime| runtime.detection.process_aliases.contains(&alias))
}

pub fn runtime_by_script_path(path: &str) -> Option<&'static Runtime> {
    let normalized = path.replace('\\', "/").to_ascii_lowercase();
    RUNTIMES.iter().find(|runtime| {
        runtime
            .detection
            .script_path_signatures
            .iter()
            .any(|signature| normalized.contains(&signature.to_ascii_lowercase()))
    })
}

pub fn runtime_for_tool(tool: &str) -> Option<&'static Runtime> {
    runtime_by_command_alias(tool)
        .or_else(|| runtime_by_slug(tool))
        .or_else(|| runtime_by_process_alias(tool))
        .or_else(|| runtime_by_id(tool))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_has_sixteen_complete_runtime_packages() {
        assert_eq!(RUNTIMES.len(), 16);
        for runtime in RUNTIMES {
            assert!(
                !runtime.detection.command_aliases.is_empty(),
                "{}",
                runtime.slug
            );
            assert!(!runtime.suggested_presets.is_empty(), "{}", runtime.slug);
        }
    }

    #[test]
    fn generic_interpreters_are_not_runtimes() {
        for false_positive in ["node", "sh", "python"] {
            assert!(
                runtime_by_command_alias(false_positive).is_none(),
                "{false_positive}"
            );
            assert!(
                runtime_by_process_alias(false_positive).is_none(),
                "{false_positive}"
            );
        }
    }

    #[test]
    fn the_fx_alias_names_the_agent_only_when_its_title_confirms_it() {
        let fx = runtime_by_process_alias("fx").expect("fx runtime");
        assert_eq!(fx.slug, "fx");
        assert!(!fx.has_launch_shim());
        assert!(!fx.confirms_identity(None));
        assert!(fx.confirms_identity(Some("fx")));
        assert!(!fx.confirms_identity(Some("jq")));
        assert!(!fx.confirms_identity(Some("")));
        assert_eq!(fx.detection.status_app, Some("fx"));
        assert_eq!(fx.integration.skills_dir, Some(RuntimeSkillsDir::Agents));
        for runtime in RUNTIMES {
            for alias in runtime
                .detection
                .command_aliases
                .iter()
                .chain(runtime.detection.process_aliases)
            {
                if *alias == "fx" {
                    assert!(runtime.detection.status_app.is_some(), "{}", runtime.slug);
                }
            }
        }
        let codex = runtime_by_slug("codex").expect("codex");
        assert!(codex.confirms_identity(None));
        assert!(codex.confirms_identity(Some("jq")));
        assert!(codex.has_launch_shim());
    }

    #[test]
    fn a_status_version_per_platform_reports_only_the_platforms_it_names() {
        let table = RuntimeStatusSince::PerPlatform {
            linux: Some("3.0.0"),
            macos: Some("3.0.0"),
            windows: None,
        };
        assert_eq!(
            table.on(RuntimePlatform::Linux),
            RuntimeStatusSupport::Since("3.0.0")
        );
        assert_eq!(
            table.on(RuntimePlatform::Macos),
            RuntimeStatusSupport::Since("3.0.0")
        );
        assert_eq!(
            table.on(RuntimePlatform::Windows),
            RuntimeStatusSupport::NotReported
        );
        for platform in [
            RuntimePlatform::Linux,
            RuntimePlatform::Macos,
            RuntimePlatform::Windows,
        ] {
            assert_eq!(
                RuntimeStatusSince::Everywhere("0.0.14").on(platform),
                RuntimeStatusSupport::Since("0.0.14")
            );
            assert_eq!(
                RuntimeStatusSince::Unknown.on(platform),
                RuntimeStatusSupport::Unknown
            );
        }
    }

    #[test]
    fn claude_code_names_the_version_that_reports_osc_7501_and_no_version_is_invented() {
        let claude = runtime_by_slug("claude-code").expect("claude");
        assert_eq!(
            claude.display.status_since,
            RuntimeStatusSince::Everywhere("2.1.295")
        );
        let antigravity = runtime_by_slug("antigravity").expect("antigravity");
        assert_eq!(
            antigravity.display.status_since,
            RuntimeStatusSince::Everywhere("1.5.25")
        );
        let codex = runtime_by_slug("codex").expect("codex");
        assert_eq!(codex.display.status_since, RuntimeStatusSince::Unknown);
        let fx = runtime_by_slug("fx").expect("fx");
        assert_eq!(
            fx.display.status_since,
            RuntimeStatusSince::Everywhere("0.0.14")
        );
        let opencode = runtime_by_slug("opencode").expect("opencode");
        assert_eq!(
            opencode.display.status_since,
            RuntimeStatusSince::Everywhere("2.1.0")
        );
        assert!(fx
            .integration
            .summary
            .starts_with("Paneflow shows fx's turn status from the OSC 7501 reports fx sends"));
    }

    #[test]
    fn opencode_runs_on_every_shipping_platform() {
        let opencode = runtime_by_slug("opencode").expect("opencode");
        assert_eq!(opencode.id, "ai.opencode.cli");
        assert!(opencode.supports_current_platform());
    }

    #[test]
    fn opencode_updates_opencode_2_from_its_own_package_and_installer() {
        let update = runtime_by_slug("opencode").expect("opencode").update;
        assert_eq!(update.npm_package, Some("@opencode/cli"));
        assert_eq!(update.curl_script, Some("https://opencode.ai/v2/install"));
        assert_eq!(update.self_update, Some(&["opencode", "upgrade"][..]));
        assert!(update.npm_postinstall);
        assert_eq!(update.powershell_script, None);
        assert_eq!(update.min_version, Some("2.0.0"));
        let codex = runtime_by_slug("codex").expect("codex").update;
        assert!(!codex.npm_postinstall);
        assert_eq!(codex.min_version, None);
    }

    #[test]
    fn antigravity_reports_its_resume_through_its_hook_with_one_trusted_template() {
        let antigravity = runtime_by_slug("antigravity").expect("antigravity");
        assert_eq!(
            antigravity.integration.program_resume,
            Some(RuntimeProgramResume::Hook)
        );
        let hook = antigravity.program_resume_hook.expect("hook table");
        assert_eq!(hook.config, RuntimeProgramResumeHookConfig::Antigravity);
        assert_eq!(hook.events, ["SessionStart", "PreInvocation"]);
        assert_eq!(hook.session_id_field, "conversationId");
        let resume = runtime_resume(antigravity.id).expect("resume");
        assert_eq!(
            resume.session_argv,
            ["agy", "--conversation", "{session_id}"]
        );
        assert_eq!(
            trust_specs("agy"),
            [r#"{"command":["agy","--conversation",{"match":"uuid"}]}"#]
        );
        let pattern = regex::Regex::new(resume.session_id_pattern).expect("pattern");
        assert!(pattern.is_match("89169f59-ed6b-4397-b314-c3cea259fb35"));
        assert!(!pattern.is_match("89169f59"));
        assert!(keeps_program_resume_token("agy"));
    }

    fn trust_specs(program: &str) -> Vec<&'static str> {
        RUNTIME_TRUST_RULES
            .iter()
            .filter(|rule| {
                rule.spec
                    .starts_with(&format!("{{\"command\":[\"{program}\""))
            })
            .map(|rule| rule.spec)
            .collect()
    }

    #[test]
    fn every_trust_rule_is_named_after_its_runtime_slug_in_declaration_order() {
        for runtime in RUNTIMES {
            let names: Vec<&str> = RUNTIME_TRUST_RULES
                .iter()
                .filter(|rule| rule.runtime_id == runtime.id)
                .filter(|rule| !rule.detect)
                .map(|rule| rule.name)
                .collect();
            let expected: Vec<String> = (0..names.len())
                .map(|index| match index {
                    0 => runtime.slug.to_owned(),
                    index => format!("{}.{}", runtime.slug, index + 1),
                })
                .collect();
            assert_eq!(names, expected, "{}", runtime.slug);
        }
        let claude = RUNTIME_TRUST_RULES
            .iter()
            .find(|rule| rule.name == "claude-code")
            .expect("claude-code rule");
        assert!(
            claude
                .spec
                .starts_with(r#"{"command":["claude","--resume",{"match":"uuid"}]"#),
            "{}",
            claude.spec
        );
        let codex = RUNTIME_TRUST_RULES
            .iter()
            .find(|rule| rule.name == "codex")
            .expect("codex rule");
        assert!(
            codex.spec.starts_with(
                r#"{"command":["codex","-c","check_for_update_on_startup=false","resume",{"match":"uuid"}],"flags":{"#
            ),
            "{}",
            codex.spec
        );
    }

    #[test]
    fn fx_resumes_its_own_reports_natively_and_accepts_every_fx_session_id() {
        let fx = runtime_by_slug("fx").expect("fx");
        assert_eq!(
            fx.integration.program_resume,
            Some(RuntimeProgramResume::Native)
        );
        assert_eq!(
            fx.integration.summary,
            "Paneflow shows fx's turn status from the OSC 7501 reports fx sends, and resumes its exact session from fx's OSC 7577 report."
        );
        let resume = runtime_resume(fx.id).expect("fx resume");
        assert_eq!(
            trust_specs("fx"),
            [
                r#"{"command":["fx","--resume",{"dir":"~/.fx/sessions/v2","match":"under"}]}"#,
                r#"{"command":["fx","--resume",{"match":"name"}]}"#,
            ]
        );
        assert!(keeps_program_resume_token("fx"));
        let pattern = regex::Regex::new(resume.session_id_pattern).expect("pattern");
        for id in [
            "9s89xjvfNpIu",
            "a-b_c1234567",
            "_bcdefghijkl",
            "1733750400-1-0123456789abcdef",
        ] {
            assert!(pattern.is_match(id), "{id}");
        }
        for id in ["-bcdefghijkl", "abcdefghijk", "abcdefghijklm"] {
            assert!(!pattern.is_match(id), "{id}");
        }
    }

    #[test]
    fn mistral_vibe_resumes_its_reports_natively_and_names_its_launcher_handoff() {
        let vibe = runtime_by_slug("vibe").expect("vibe");
        assert_eq!(vibe.id, "ai.mistral.vibe");
        assert_eq!(vibe.label, "Mistral Vibe");
        assert_eq!(vibe.display.order, 7);
        assert_eq!(vibe.display.icon_asset_path, "agents/vibe.svg");
        assert_eq!(
            vibe.display.badge_icon,
            Some(RuntimeBadgeIcon {
                light: "icons/tiles/vibe.svg",
                dark: "icons/tiles/vibe-dark.svg",
            })
        );
        assert_eq!(vibe.display.visibility_config_key, "vibe_button_visible");
        assert_eq!(vibe.update.pypi_package, Some("mistral-vibe"));
        assert_eq!(vibe.update.npm_package, None);
        assert_eq!(
            vibe.sessions.map(|sessions| sessions.reader),
            Some(RuntimeSessionReader::Vibe)
        );
        assert_eq!(RuntimeSessionReader::Vibe.name(), "vibe");
        for platform in [
            RuntimePlatform::Linux,
            RuntimePlatform::Macos,
            RuntimePlatform::Windows,
        ] {
            assert!(vibe.supports(platform), "{platform:?}");
        }
        assert_eq!(vibe.detection.command_aliases, &["vibe"]);
        assert_eq!(vibe.detection.process_aliases, &["vibe", "vibe-rs"]);
        assert_eq!(
            runtime_by_process_alias("vibe-rs").map(|runtime| runtime.id),
            Some(vibe.id)
        );
        assert!(vibe.has_launch_shim());
        assert_eq!(vibe.integration.hook_adapter, RuntimeHookAdapter::None);
        assert_eq!(vibe.integration.skills_dir, Some(RuntimeSkillsDir::Agents));
        assert_eq!(
            vibe.integration.program_resume,
            Some(RuntimeProgramResume::Native)
        );
        assert_eq!(
            vibe.display.status_since.on(RuntimePlatform::Linux),
            RuntimeStatusSupport::Since("3.0.0")
        );
        assert_eq!(
            vibe.display.status_since.on(RuntimePlatform::Macos),
            RuntimeStatusSupport::Since("3.0.0")
        );
        assert_eq!(
            vibe.display.status_since.on(RuntimePlatform::Windows),
            RuntimeStatusSupport::NotReported
        );
        let resume = runtime_resume(vibe.id).expect("vibe resume");
        assert_eq!(resume.session_argv, &["vibe", "--resume", "{session_id}"]);
        assert_eq!(resume.continue_argv, None);
        assert_eq!(resume.exec_into, &["vibe-rs"]);
        let pattern = regex::Regex::new(resume.session_id_pattern).expect("pattern");
        assert!(pattern.is_match("0f4b5995-1d01-4a39-9a41-0e025a6f0d88"));
        for id in [
            "0F4B5995-1D01-4A39-9A41-0E025A6F0D88",
            "not-a-uuid",
            "0f4b5995-1d01-4a39-9a41-0e025a6f0d8",
        ] {
            assert!(!pattern.is_match(id), "{id}");
        }
        assert_eq!(trust_specs("vibe").len(), 1);
        assert!(keeps_program_resume_token("vibe"));
        assert!(!keeps_program_resume_token("vibe-rs"));
    }

    #[test]
    fn goose_is_confirmed_by_its_own_status_reports_on_every_platform() {
        let goose = runtime_by_slug("goose").expect("goose");
        assert_eq!(goose.id, "org.aaif.goose");
        assert_eq!(goose.label, "goose");
        for platform in [
            RuntimePlatform::Linux,
            RuntimePlatform::Macos,
            RuntimePlatform::Windows,
        ] {
            assert!(goose.supports(platform), "{platform:?}");
            assert_eq!(
                goose.display.status_since.on(platform),
                RuntimeStatusSupport::Since("1.56.0")
            );
        }
        assert_eq!(goose.detection.command_aliases, &["goose"]);
        assert_eq!(goose.detection.process_aliases, &["goose"]);
        assert_eq!(goose.detection.status_app, Some("goose"));
        assert!(goose.needs_identity_confirmation());
        assert!(!goose.has_launch_shim());
        assert_eq!(goose.integration.hook_adapter, RuntimeHookAdapter::None);
        assert_eq!(
            goose.integration.program_resume,
            Some(RuntimeProgramResume::Native)
        );
        assert_eq!(
            goose.integration.summary,
            "Paneflow shows goose's turn status from the OSC 7501 reports goose sends in its interactive sessions, and resumes its exact session from goose's OSC 7577 report."
        );
        assert_eq!(goose.display.icon_asset_path, "agents/goose.svg");
        assert_eq!(
            goose.display.badge_icon,
            Some(RuntimeBadgeIcon {
                light: "icons/tiles/goose.svg",
                dark: "icons/tiles/goose-dark.svg",
            })
        );
        assert_eq!(goose.display.visibility_config_key, "goose_button_visible");
        let resume = runtime_resume(goose.id).expect("goose resume");
        assert_eq!(
            resume.session_argv,
            &[
                "goose",
                "session",
                "--resume",
                "--session-id",
                "{session_id}"
            ]
        );
        assert_eq!(
            resume.continue_argv,
            Some(&["goose", "session", "--resume"][..])
        );
        let pattern = regex::Regex::new(resume.session_id_pattern).expect("pattern");
        assert!(pattern.is_match("20261211_3"));
        for id in ["2026121_3", "20261211_", "20261211-3", "my-session"] {
            assert!(!pattern.is_match(id), "{id}");
        }
        assert_eq!(
            trust_specs("goose"),
            [r#"{"command":["goose","session","--resume","--session-id",{"match":"id"}]}"#]
        );
        assert!(keeps_program_resume_token("goose"));
        assert_eq!(
            goose.sessions.map(|sessions| sessions.reader),
            Some(RuntimeSessionReader::Goose)
        );
        assert_eq!(RuntimeSessionReader::Goose.name(), "goose");
    }

    #[test]
    fn goose_installs_its_skill_in_the_agents_folder_and_updates_itself() {
        let goose = runtime_by_slug("goose").expect("goose");
        assert_eq!(goose.integration.skills_dir, Some(RuntimeSkillsDir::Agents));
        let update = goose.update;
        assert_eq!(update.self_update, Some(&["goose", "update"][..]));
        assert_eq!(update.npm_package, None);
        assert_eq!(update.pypi_package, None);
        assert_eq!(update.latest_argv, None);
        assert_eq!(update.curl_script, None);
        assert_eq!(update.powershell_script, None);
        assert_eq!(goose.suggested_presets[0].id, "goose");
        assert_eq!(goose.suggested_presets[0].command, "goose");
    }

    #[test]
    fn opencode_resumes_its_reports_natively_and_continues_the_folder_otherwise() {
        let opencode = runtime_by_slug("opencode").expect("opencode");
        assert_eq!(
            opencode.integration.program_resume,
            Some(RuntimeProgramResume::Native)
        );
        assert_eq!(
            opencode.integration.summary,
            "Paneflow shows OpenCode's turn status from its OSC 7501 reports. After a host loss it resumes the session OpenCode reports through OSC 7577, or the folder's latest session when OpenCode sent no report."
        );
        let resume = runtime_resume(opencode.id).expect("opencode resume");
        assert_eq!(resume.continue_argv, Some(&["opencode", "--continue"][..]));
        let specs = trust_specs("opencode");
        assert_eq!(
            specs[..2],
            [
                r#"{"command":["opencode","--session",{"match":"id","prefix":"ses_"}],"flags":{"--standalone":"keep"}}"#,
                r#"{"command":["opencode"]}"#,
            ]
        );
        assert_eq!(specs.len(), 3, "{specs:?}");
        assert!(
            specs[2].starts_with(r#"{"command":["opencode"],"detect":true,"#)
                && specs[2].ends_with(r#""run":["opencode","--continue"]}"#),
            "{}",
            specs[2]
        );
        assert!(keeps_program_resume_token("opencode"));
        assert!(!keeps_program_resume_token("opencode-native"));
    }

    #[test]
    fn fx_runs_on_linux_and_macos_only() {
        let fx = runtime_by_slug("fx").expect("fx");
        assert!(!fx.supports(RuntimePlatform::Windows));
        assert!(fx.supports(RuntimePlatform::Linux) && fx.supports(RuntimePlatform::Macos));
    }

    #[test]
    fn script_signatures_identify_npm_claude_and_codex() {
        assert_eq!(
            runtime_by_script_path(r"C:\Users\a\node_modules\@anthropic-ai\claude-code\cli.js")
                .map(|runtime| runtime.slug),
            Some("claude-code")
        );
        assert_eq!(
            runtime_by_script_path("/usr/lib/node_modules/@openai/codex/bin/codex.js")
                .map(|runtime| runtime.slug),
            Some("codex")
        );
    }

    #[test]
    fn descriptor_policies_match_the_epic_contract() {
        let windows = RUNTIMES
            .iter()
            .filter(|runtime| runtime.platforms.contains(&RuntimePlatform::Windows))
            .map(|runtime| runtime.slug)
            .collect::<Vec<_>>();
        assert_eq!(
            windows,
            vec![
                "claude-code",
                "codex",
                "opencode",
                "grok",
                "amp",
                "vibe",
                "gemini",
                "goose",
                "github-copilot",
                "antigravity"
            ]
        );

        let claude = runtime_by_slug("claude-code").expect("claude");
        assert_eq!(
            claude.environment.strip_inherited,
            &[
                "CLAUDECODE",
                "CLAUDE_CODE_CHILD_SESSION",
                "CLAUDE_CODE_ENTRYPOINT",
                "CLAUDE_CODE_SESSION_ID",
                "CLAUDE_PID",
            ]
        );

        let codex = runtime_by_slug("codex").expect("codex");
        assert_eq!(
            codex.environment.strip_inherited,
            &[
                "CODEX_CI",
                "CODEX_SHELL",
                "CODEX_THREAD_ID",
                "CODEX_TUI_RECORD_SESSION",
                "CODEX_TUI_SESSION_LOG_PATH",
            ]
        );
    }

    #[test]
    fn flat_command_alias_lookups_agree_with_the_runtime_table() {
        for runtime in RUNTIMES {
            for alias in runtime.detection.command_aliases {
                assert_eq!(command_alias_literal(alias), Some(*alias), "{alias}");
            }
        }
        for unknown in ["node", "sh", "python", "claude-code"] {
            assert_eq!(command_alias_literal(unknown), None, "{unknown}");
        }
    }

    #[test]
    fn only_verified_clis_declare_resume_or_fork() {
        let resumable = RUNTIMES
            .iter()
            .filter(|runtime| runtime_resume(runtime.id).is_some())
            .map(|runtime| runtime.slug)
            .collect::<Vec<_>>();
        assert_eq!(
            resumable,
            vec![
                "claude-code",
                "codex",
                "opencode",
                "pi",
                "grok",
                "vibe",
                "gemini",
                "goose",
                "fx",
                "antigravity"
            ]
        );
        let fx = runtime_resume("sh.fx.cli").expect("fx resume");
        assert_eq!(fx.continue_argv, Some(&["fx", "--continue"][..]));
        assert!(runtime_by_slug("fx").is_some_and(|runtime| {
            runtime
                .sessions
                .is_some_and(|sessions| sessions.reader == RuntimeSessionReader::Fx)
        }));
        let forkable = RUNTIMES
            .iter()
            .filter(|runtime| {
                runtime_resume(runtime.id).is_some_and(|resume| resume.fork_argv.is_some())
            })
            .map(|runtime| runtime.slug)
            .collect::<Vec<_>>();
        assert_eq!(forkable, vec!["claude-code", "codex", "grok"]);
        let claude = runtime_resume("com.anthropic.claude-code").expect("claude resume");
        assert_eq!(
            claude.fork_argv,
            Some(
                &[
                    "claude",
                    "--resume",
                    SESSION_ID_PLACEHOLDER,
                    "--fork-session"
                ][..]
            )
        );
        let codex = runtime_resume("com.openai.codex").expect("codex resume");
        assert_eq!(
            codex.session_argv,
            &[
                "codex",
                "-c",
                "check_for_update_on_startup=false",
                "resume",
                SESSION_ID_PLACEHOLDER
            ][..]
        );
        assert_eq!(
            codex.fork_argv,
            Some(
                &[
                    "codex",
                    "-c",
                    "check_for_update_on_startup=false",
                    "fork",
                    SESSION_ID_PLACEHOLDER
                ][..]
            )
        );
    }

    #[test]
    fn grok_runs_on_every_platform_under_its_real_process_names_and_continues_its_folder() {
        let grok = runtime_by_slug("grok").expect("grok");
        assert_eq!(grok.id, "ai.x.grok-cli");
        assert_eq!(
            grok.platforms,
            &[
                RuntimePlatform::Linux,
                RuntimePlatform::Macos,
                RuntimePlatform::Windows
            ]
        );
        assert!(grok.supports_current_platform());
        assert_eq!(
            grok.detection.process_aliases,
            &["grok", "gork", "xai-grok-pager"]
        );
        assert_eq!(grok.detection.command_aliases, &["grok"]);
        assert_eq!(
            grok.integration.summary,
            "A Grok started with only the flags its detect rule lists comes back with grok --continue in its folder. Grok does not report its turn status."
        );
        assert_eq!(grok.integration.program_resume, None);
        assert!(!keeps_program_resume_token("grok"));
        let resume = runtime_resume(grok.id).expect("grok resume");
        assert_eq!(resume.continue_argv, Some(&["grok", "--continue"][..]));
        let detect = RUNTIME_TRUST_RULES
            .iter()
            .find(|rule| rule.name == "grok.detect")
            .expect("grok's detect rule");
        assert_eq!(detect.runtime_id, grok.id);
        assert!(detect.detect);
        let spec: serde_json::Value = serde_json::from_str(detect.spec).expect("a JSON rule");
        assert_eq!(spec["detect"], true);
        assert_eq!(spec["command"], serde_json::json!(["grok"]));
        assert_eq!(spec["run"], serde_json::json!(["grok", "--continue"]));
        assert_eq!(
            resume.fork_argv,
            Some(&["grok", "--resume", SESSION_ID_PLACEHOLDER, "--fork-session"][..])
        );
        let pattern = regex::Regex::new(resume.session_id_pattern).expect("pattern");
        for id in [
            "01a256a2-dd66-7080-8100-6db67b2217f8",
            "01A256A2-DD66-7080-8100-6DB67B2217F8",
        ] {
            assert!(pattern.is_match(id), "{id}");
        }
        for id in ["my-title", "01a256a2dd6670808100-6db67b2217f8", ""] {
            assert!(!pattern.is_match(id), "{id}");
        }
    }

    #[test]
    fn no_runtime_keeps_a_captured_resume_failure() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("runtimes");
        for runtime in RUNTIMES {
            let fixtures = root.join(runtime.slug).join("fixtures");
            assert!(
                !fixtures.join("resume-failure.txt").exists(),
                "{}",
                runtime.slug
            );
            assert!(!fixtures.join("screens").exists(), "{}", runtime.slug);
        }
    }
}
