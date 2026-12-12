use serde_json::Value;

use super::{PaneFlowConfig, TerminalConfig};

pub const PROGRAM_RESUME_KEY: &str = "terminal.program_resume";
pub const PROGRAM_RESUME_RULES_KEY: &str = "terminal.program_resume.rules";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProgramResumeMode {
    #[default]
    On,
    Off,
}

impl ProgramResumeMode {
    pub const ACCEPTED: &'static str = "on, off";

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "on" => Some(Self::On),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
        }
    }

    pub fn advertises(self) -> bool {
        self != Self::Off
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramResumeSettings {
    pub mode: ProgramResumeMode,
    pub defaults: bool,
    pub accept_elevated: bool,
    pub rules: Option<Value>,
    errors: Vec<String>,
}

impl Default for ProgramResumeSettings {
    fn default() -> Self {
        Self {
            mode: ProgramResumeMode::default(),
            defaults: true,
            accept_elevated: false,
            rules: None,
            errors: Vec::new(),
        }
    }
}

impl ProgramResumeSettings {
    pub fn from_value(value: Option<&Value>) -> Self {
        let mut settings = Self::default();
        let Some(value) = value.filter(|value| !value.is_null()) else {
            return settings;
        };
        let Some(fields) = value.as_object() else {
            settings.errors.push(format!(
                "invalid config key {PROGRAM_RESUME_KEY}: expected an object; resume stays on with the built-in rules"
            ));
            return settings;
        };
        match fields.get("mode") {
            None | Some(Value::Null) => {}
            Some(Value::String(raw)) if ProgramResumeMode::parse(raw).is_some() => {
                settings.mode = ProgramResumeMode::parse(raw).unwrap_or_default();
            }
            Some(Value::String(raw)) if raw == "ask" || raw == "auto" => {
                settings.errors.push(format!(
                    "config key {PROGRAM_RESUME_KEY}.mode: \"{raw}\" is read as \"on\": a program comes back only when a rule in {PROGRAM_RESUME_RULES_KEY} trusts its command, and untrusted commands no longer run"
                ));
            }
            Some(other) => settings.errors.push(format!(
                "invalid config key {PROGRAM_RESUME_KEY}.mode: {other} is not one of {}; using on",
                ProgramResumeMode::ACCEPTED
            )),
        }
        match fields.get("defaults") {
            None | Some(Value::Null) => {}
            Some(Value::Bool(defaults)) => settings.defaults = *defaults,
            Some(other) => settings.errors.push(format!(
                "invalid config key {PROGRAM_RESUME_KEY}.defaults: {other} is not true or false; the built-in rules stay on"
            )),
        }
        match fields.get("accept_elevated") {
            None | Some(Value::Null) => {}
            Some(Value::Bool(accept)) => settings.accept_elevated = *accept,
            Some(other) => settings.errors.push(format!(
                "invalid config key {PROGRAM_RESUME_KEY}.accept_elevated: {other} is not true or false; an elevated Paneflow accepts no report"
            )),
        }
        if fields.contains_key("trusted_programs") {
            settings.errors.push(format!(
                "config key {PROGRAM_RESUME_KEY}.trusted_programs is ignored: write a rule in {PROGRAM_RESUME_RULES_KEY} for each program that should come back"
            ));
        }
        match fields.get("rules") {
            None | Some(Value::Null) => {}
            Some(rules) => settings.rules = Some(rules.clone()),
        }
        settings
    }

    pub fn errors(&self) -> &[String] {
        &self.errors
    }
}

impl TerminalConfig {
    pub fn program_resume_settings(&self) -> ProgramResumeSettings {
        ProgramResumeSettings::from_value(self.program_resume.as_ref())
    }
}

impl PaneFlowConfig {
    pub fn program_resume_settings(&self) -> ProgramResumeSettings {
        self.terminal
            .as_ref()
            .map(TerminalConfig::program_resume_settings)
            .unwrap_or_default()
    }

    pub fn agent_launch_flags(&self, runtime_id: &str) -> Vec<&'static str> {
        if runtime_id == "com.anthropic.claude-code"
            && self.claude_code_bypass_permissions.unwrap_or(false)
        {
            vec!["--permission-mode", "bypassPermissions"]
        } else {
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn load(json: &str) -> ProgramResumeSettings {
        crate::loader::try_parse_and_validate(json)
            .expect("config loads")
            .program_resume_settings()
    }

    #[test]
    fn accept_elevated_is_off_unless_set_to_true() {
        assert!(!load("{}").accept_elevated);
        let accepted = load(r#"{"terminal": {"program_resume": {"accept_elevated": true}}}"#);
        assert!(accepted.accept_elevated);
        assert!(accepted.errors().is_empty());
        let invalid = load(r#"{"terminal": {"program_resume": {"accept_elevated": "yes"}}}"#);
        assert!(!invalid.accept_elevated);
        assert!(invalid.errors()[0].contains("accept_elevated"));
    }

    #[test]
    fn no_setting_is_on_with_the_built_in_rules() {
        let settings = load("{}");
        assert_eq!(settings.mode, ProgramResumeMode::On);
        assert!(settings.defaults);
        assert_eq!(settings.rules, None);
        assert!(settings.errors().is_empty());
        assert_eq!(
            load(r#"{"terminal": {}}"#),
            ProgramResumeSettings::default()
        );
    }

    #[test]
    fn on_and_off_resolve_from_the_terminal_block() {
        for (raw, mode) in [
            ("on", ProgramResumeMode::On),
            ("off", ProgramResumeMode::Off),
        ] {
            let settings = load(&format!(
                r#"{{"terminal": {{"program_resume": {{"mode": "{raw}"}}}}}}"#
            ));
            assert_eq!(settings.mode, mode, "{raw}");
            assert!(settings.errors().is_empty(), "{raw}");
        }
        assert!(!ProgramResumeMode::Off.advertises());
    }

    #[tracing_test::traced_test]
    #[test]
    fn ask_and_auto_are_read_as_on_with_one_warning_that_untrusted_commands_no_longer_run() {
        for raw in ["ask", "auto"] {
            let settings = load(&format!(
                r#"{{"terminal": {{"program_resume": {{"mode": "{raw}"}}}}}}"#
            ));
            assert_eq!(settings.mode, ProgramResumeMode::On, "{raw}");
            assert_eq!(settings.errors().len(), 1, "{raw}");
            assert!(
                settings.errors()[0].contains("untrusted commands no longer run"),
                "{raw}: {:?}",
                settings.errors()
            );
            assert!(settings.errors()[0].contains(&format!("\"{raw}\" is read as \"on\"")));
        }
        assert!(logs_contain("untrusted commands no longer run"));
    }

    #[tracing_test::traced_test]
    #[test]
    fn trusted_programs_is_ignored_with_a_warning_naming_the_rules_key() {
        let settings = load(r#"{"terminal": {"program_resume": {"trusted_programs": ["nvim"]}}}"#);
        assert_eq!(settings.rules, None);
        assert_eq!(
            settings.errors(),
            [
                "config key terminal.program_resume.trusted_programs is ignored: write a rule in terminal.program_resume.rules for each program that should come back"
            ]
        );
        assert!(logs_contain("terminal.program_resume.rules"));
    }

    #[tracing_test::traced_test]
    #[test]
    fn an_unknown_mode_is_reported_naming_the_key_and_falls_back_to_on() {
        let config = crate::loader::try_parse_and_validate(
            r#"{"theme": "One Dark", "terminal": {"program_resume": {"mode": "sometimes"}}}"#,
        )
        .expect("the rest of the config still loads");
        assert_eq!(config.theme.as_deref(), Some("One Dark"));
        let settings = config.program_resume_settings();
        assert_eq!(settings.mode, ProgramResumeMode::On);
        assert_eq!(
            settings.errors(),
            [
                "invalid config key terminal.program_resume.mode: \"sometimes\" is not one of on, off; using on"
            ]
        );
        assert!(logs_contain(
            "invalid config key terminal.program_resume.mode: \"sometimes\""
        ));
    }

    #[test]
    fn rules_and_defaults_are_read_as_written() {
        let settings = ProgramResumeSettings::from_value(Some(&json!({
            "defaults": false,
            "rules": {"nvim": {"command": ["nvim"]}}
        })));
        assert!(!settings.defaults);
        assert_eq!(settings.rules, Some(json!({"nvim": {"command": ["nvim"]}})));
        assert!(settings.errors().is_empty());
        let invalid = ProgramResumeSettings::from_value(Some(&json!({"defaults": "no"})));
        assert!(invalid.defaults);
        assert!(invalid.errors()[0].contains("defaults"));
    }

    #[test]
    fn a_malformed_block_stays_on() {
        for value in [json!(true), json!({"mode": 3})] {
            let settings = ProgramResumeSettings::from_value(Some(&value));
            assert_eq!(settings.mode, ProgramResumeMode::On, "{value}");
            assert_eq!(settings.errors().len(), 1, "{value}");
        }
    }

    #[test]
    fn only_claude_code_gets_the_bypass_flags_and_only_when_asked() {
        let mut config = PaneFlowConfig::default();
        assert!(config
            .agent_launch_flags("com.anthropic.claude-code")
            .is_empty());
        config.claude_code_bypass_permissions = Some(true);
        assert_eq!(
            config.agent_launch_flags("com.anthropic.claude-code"),
            ["--permission-mode", "bypassPermissions"]
        );
        assert!(config.agent_launch_flags("com.openai.codex").is_empty());
    }
}
