use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use paneflow_agent_config::{RuntimeResume, SESSION_ID_PLACEHOLDER, runtime_resume};
use paneflow_config::schema::PaneFlowConfig;

use crate::agent_launcher::{AgentCommandSpec, TerminalAgent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConversationTemplate {
    #[cfg(test)]
    Resume,
    Fork,
}

pub(crate) fn runtime_resume_of(agent: TerminalAgent) -> Option<&'static RuntimeResume> {
    runtime_resume(agent.runtime().id)
}

pub(crate) fn can_fork(agent: TerminalAgent) -> bool {
    runtime_resume_of(agent).is_some_and(|resume| resume.fork_argv.is_some())
}

fn compiled_pattern(pattern: &'static str) -> Option<regex::Regex> {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, Option<regex::Regex>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = match cache.lock() {
        Ok(cache) => cache,
        Err(poisoned) => poisoned.into_inner(),
    };
    cache
        .entry(pattern)
        .or_insert_with(|| regex::Regex::new(pattern).ok())
        .clone()
}

const MAX_SESSION_ID_CHARS: usize = 128;

fn is_valid_session_id(id: &str) -> bool {
    if id.is_empty() || id.len() > MAX_SESSION_ID_CHARS {
        return false;
    }
    let mut chars = id.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub(crate) fn accepts_session_id(agent: TerminalAgent, session_id: &str) -> bool {
    let Some(resume) = runtime_resume_of(agent) else {
        return false;
    };
    is_valid_session_id(session_id)
        && compiled_pattern(resume.session_id_pattern)
            .is_some_and(|pattern| pattern.is_match(session_id))
}

pub(crate) fn conversation_spec(
    agent: TerminalAgent,
    template: ConversationTemplate,
    session_id: &str,
    config: &PaneFlowConfig,
) -> Option<AgentCommandSpec> {
    let resume = runtime_resume_of(agent)?;
    let argv = match template {
        #[cfg(test)]
        ConversationTemplate::Resume => resume.session_argv,
        ConversationTemplate::Fork => resume.fork_argv?,
    };
    if !accepts_session_id(agent, session_id) {
        tracing::warn!(
            target: "paneflow_app::agent_resume",
            runtime = agent.runtime().id,
            "refused a session id outside the runtime's session_id_pattern; no command built"
        );
        return None;
    }
    let (program, args) = argv.split_first()?;
    let mut spec = AgentCommandSpec::new(program);
    for arg in args {
        if *arg == SESSION_ID_PLACEHOLDER {
            debug_assert!(crate::agent_launcher::is_plain_shell_token(session_id));
            spec.push_arg(session_id);
        } else {
            spec.push_arg(*arg);
        }
    }
    agent.push_launch_flags(&mut spec, config);
    Some(spec)
}

pub(crate) fn conversation_command(
    agent: TerminalAgent,
    template: ConversationTemplate,
    session_id: &str,
    config: &PaneFlowConfig,
) -> Option<String> {
    conversation_spec(agent, template, session_id, config).map(|spec| spec.render_shell_command())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_session_id_accepts_every_agent_format() {
        assert!(is_valid_session_id("550e8400-e29b-41d4-a716-446655440000"));
        assert!(is_valid_session_id("019dc9ea-38d7-7372-9cc4-253ce944d41b"));
        assert!(is_valid_session_id("ses_1f80d49aeffeaKV4Lq4mc0c3cu"));
        assert!(is_valid_session_id("s"));
        assert!(is_valid_session_id(&"a".repeat(MAX_SESSION_ID_CHARS)));
    }
    #[test]
    fn valid_session_id_rejects_injection_and_control_chars() {
        assert!(!is_valid_session_id(""));
        assert!(!is_valid_session_id("ses_x; rm -rf ~"));
        assert!(!is_valid_session_id("$(reboot)"));
        assert!(!is_valid_session_id("id with space"));
        assert!(!is_valid_session_id("a/b"));
        assert!(!is_valid_session_id("`id`"));
        assert!(!is_valid_session_id("abc\r\nrm -rf ~"));
        assert!(!is_valid_session_id(&"a".repeat(MAX_SESSION_ID_CHARS + 1)));
    }
    #[test]
    fn valid_session_id_rejects_leading_dash_argument_injection() {
        assert!(!is_valid_session_id("--dangerously-skip-permissions"));
        assert!(!is_valid_session_id("-x"));
        assert!(!is_valid_session_id("-"));
        assert!(is_valid_session_id("a-b-c"));
        assert!(is_valid_session_id("_internal"));
    }

    const UUID: &str = "019dc9ea-38d7-7372-9cc4-253ce944d41b";

    #[test]
    fn a_resume_command_holds_its_session_id_and_refuses_one_outside_the_pattern() {
        let config = PaneFlowConfig::default();
        assert_eq!(
            conversation_command(
                TerminalAgent::ClaudeCode,
                ConversationTemplate::Resume,
                UUID,
                &config
            ),
            Some(format!("claude --resume {UUID}"))
        );
        assert_eq!(
            conversation_command(
                TerminalAgent::ClaudeCode,
                ConversationTemplate::Resume,
                "-rf",
                &config
            ),
            None
        );
    }

    #[test]
    fn fork_commands_use_the_verified_cli_flags() {
        let config = PaneFlowConfig::default();
        assert_eq!(
            conversation_command(
                TerminalAgent::ClaudeCode,
                ConversationTemplate::Fork,
                UUID,
                &config
            ),
            Some(format!("claude --resume {UUID} --fork-session"))
        );
        assert_eq!(
            conversation_command(
                TerminalAgent::Codex,
                ConversationTemplate::Fork,
                UUID,
                &config
            ),
            Some(format!(
                "codex -c check_for_update_on_startup=false fork {UUID}"
            ))
        );
        assert_eq!(
            conversation_command(
                TerminalAgent::Gemini,
                ConversationTemplate::Fork,
                UUID,
                &config
            ),
            None
        );
        assert!(can_fork(TerminalAgent::ClaudeCode));
        assert!(!can_fork(TerminalAgent::Opencode));
        assert!(!can_fork(TerminalAgent::Amp));
    }

    #[test]
    fn a_recorded_conversation_without_an_id_builds_no_command_for_any_runtime() {
        let config = PaneFlowConfig::default();
        for agent in [
            TerminalAgent::Fx,
            TerminalAgent::Grok,
            TerminalAgent::Opencode,
            TerminalAgent::ClaudeCode,
            TerminalAgent::Codex,
            TerminalAgent::Amp,
        ] {
            assert!(!accepts_session_id(agent, ""), "{agent:?}");
            for template in [ConversationTemplate::Resume, ConversationTemplate::Fork] {
                assert_eq!(
                    conversation_command(agent, template, "", &config),
                    None,
                    "{agent:?}"
                );
            }
        }
    }

    #[test]
    fn a_grok_session_id_still_opens_and_forks_its_conversation() {
        let config = PaneFlowConfig::default();
        let id = "01a256a2-dd66-7080-8100-6db67b2217f8";
        assert!(can_fork(TerminalAgent::Grok));
        assert_eq!(
            conversation_command(
                TerminalAgent::Grok,
                ConversationTemplate::Resume,
                id,
                &config
            ),
            Some(format!("grok --resume {id}"))
        );
        assert_eq!(
            conversation_command(TerminalAgent::Grok, ConversationTemplate::Fork, id, &config),
            Some(format!("grok --resume {id} --fork-session"))
        );
        for refused in ["my-title", "01a256a2dd6670808100-6db67b2217f8"] {
            assert!(
                !accepts_session_id(TerminalAgent::Grok, refused),
                "{refused}"
            );
        }
        assert_eq!(
            conversation_command(
                TerminalAgent::Fx,
                ConversationTemplate::Resume,
                "9s89xjvfNpIu",
                &config
            ),
            Some("fx --resume 9s89xjvfNpIu".to_string())
        );
        assert_eq!(
            conversation_command(
                TerminalAgent::Opencode,
                ConversationTemplate::Resume,
                "ses_0123456789abABCDEFGHIJKLMN",
                &config
            ),
            Some("opencode --session ses_0123456789abABCDEFGHIJKLMN".to_string())
        );
    }

    #[test]
    fn the_runtime_pattern_applies_on_top_of_the_generic_session_id_check() {
        assert!(accepts_session_id(TerminalAgent::ClaudeCode, UUID));
        assert!(!accepts_session_id(TerminalAgent::ClaudeCode, "ses_abc"));
        assert!(accepts_session_id(TerminalAgent::Opencode, "ses_abc"));
        assert!(!accepts_session_id(TerminalAgent::Opencode, UUID));
        assert!(!accepts_session_id(TerminalAgent::Amp, UUID));
        for agent in [TerminalAgent::Gemini, TerminalAgent::Opencode] {
            assert!(!accepts_session_id(agent, "--dangerously-skip-permissions"));
        }
    }

    #[tracing_test::traced_test]
    #[test]
    fn a_flag_shaped_session_id_builds_no_command_and_logs_a_warning() {
        let config = PaneFlowConfig::default();
        for template in [ConversationTemplate::Resume, ConversationTemplate::Fork] {
            assert_eq!(
                conversation_command(
                    TerminalAgent::ClaudeCode,
                    template,
                    "--dangerously-skip-permissions",
                    &config
                ),
                None
            );
        }
        assert!(logs_contain("WARN"));
        assert!(logs_contain(
            "refused a session id outside the runtime's session_id_pattern"
        ));
    }
}
