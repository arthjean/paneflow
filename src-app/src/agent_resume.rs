use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use paneflow_agent_config::{
    RuntimeHookAdapter, RuntimeResume, SESSION_ID_PLACEHOLDER, runtime_resume,
};
use paneflow_config::schema::PaneFlowConfig;

use crate::agent_launcher::{AgentCommandSpec, TerminalAgent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConversationTemplate {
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

pub(crate) fn accepts_session_id(agent: TerminalAgent, session_id: &str) -> bool {
    let Some(resume) = runtime_resume_of(agent) else {
        return false;
    };
    crate::agent_sessions::is_valid_session_id(session_id)
        && compiled_pattern(resume.session_id_pattern)
            .is_some_and(|pattern| pattern.is_match(session_id))
}

pub(crate) fn continues_by_observation(agent: TerminalAgent) -> bool {
    agent.runtime().integration.hook_adapter == RuntimeHookAdapter::None
        && runtime_resume_of(agent).is_some_and(|resume| resume.continue_argv.is_some())
}

pub(crate) fn accepts_recorded_session(agent: TerminalAgent, session_id: &str) -> bool {
    if session_id.is_empty() {
        continues_by_observation(agent)
    } else {
        accepts_session_id(agent, session_id)
    }
}

pub(crate) fn conversation_spec(
    agent: TerminalAgent,
    template: ConversationTemplate,
    session_id: &str,
    config: &PaneFlowConfig,
) -> Option<AgentCommandSpec> {
    let resume = runtime_resume_of(agent)?;
    let continues = template == ConversationTemplate::Resume
        && session_id.is_empty()
        && continues_by_observation(agent);
    let argv = match template {
        ConversationTemplate::Resume if continues => resume.continue_argv?,
        ConversationTemplate::Resume => resume.session_argv,
        ConversationTemplate::Fork => resume.fork_argv?,
    };
    if !continues && !accepts_session_id(agent, session_id) {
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

pub(crate) fn conversation_argv(
    agent: TerminalAgent,
    template: ConversationTemplate,
    session_id: &str,
    config: &PaneFlowConfig,
) -> Option<Vec<String>> {
    conversation_spec(agent, template, session_id, config).map(|spec| spec.argv())
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "019dc9ea-38d7-7372-9cc4-253ce944d41b";

    #[test]
    fn the_resume_argv_holds_the_same_elements_as_the_typed_command() {
        let config = PaneFlowConfig::default();
        for agent in [
            TerminalAgent::ClaudeCode,
            TerminalAgent::Codex,
            TerminalAgent::Opencode,
        ] {
            let id = match agent {
                TerminalAgent::Opencode => "ses_abc",
                _ => UUID,
            };
            let argv = conversation_argv(agent, ConversationTemplate::Resume, id, &config)
                .expect("a resumable runtime");
            let command = conversation_command(agent, ConversationTemplate::Resume, id, &config)
                .expect("a resumable runtime");
            assert_eq!(argv.join(" "), command, "{agent:?}");
            assert!(argv.iter().any(|element| element == id), "{agent:?}");
        }
        assert_eq!(
            conversation_argv(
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
    fn a_recorded_fx_conversation_without_an_id_resumes_with_continue_and_hooked_runtimes_never_do()
    {
        let config = PaneFlowConfig::default();
        assert!(continues_by_observation(TerminalAgent::Fx));
        assert!(accepts_recorded_session(TerminalAgent::Fx, ""));
        assert_eq!(
            conversation_command(TerminalAgent::Fx, ConversationTemplate::Resume, "", &config),
            Some("fx --continue".to_string())
        );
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
            conversation_command(TerminalAgent::Fx, ConversationTemplate::Fork, "", &config),
            None
        );
        for hooked in [TerminalAgent::ClaudeCode, TerminalAgent::Codex] {
            assert!(!continues_by_observation(hooked));
            assert!(!accepts_recorded_session(hooked, ""));
            assert_eq!(
                conversation_command(hooked, ConversationTemplate::Resume, "", &config),
                None
            );
        }
        assert!(!accepts_recorded_session(TerminalAgent::Amp, ""));
    }

    #[test]
    fn a_recorded_grok_conversation_without_an_id_resumes_with_continue() {
        let config = PaneFlowConfig::default();
        let id = "01a256a2-dd66-7080-8100-6db67b2217f8";
        assert!(continues_by_observation(TerminalAgent::Grok));
        assert!(accepts_recorded_session(TerminalAgent::Grok, ""));
        assert!(can_fork(TerminalAgent::Grok));
        assert_eq!(
            conversation_command(
                TerminalAgent::Grok,
                ConversationTemplate::Resume,
                "",
                &config
            ),
            Some("grok --continue".to_string())
        );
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
        assert_eq!(
            conversation_command(TerminalAgent::Grok, ConversationTemplate::Fork, "", &config),
            None
        );
        for refused in ["my-title", "01a256a2dd6670808100-6db67b2217f8"] {
            assert!(
                !accepts_recorded_session(TerminalAgent::Grok, refused),
                "{refused}"
            );
            assert_eq!(
                conversation_command(
                    TerminalAgent::Grok,
                    ConversationTemplate::Resume,
                    refused,
                    &config
                ),
                None,
                "{refused}"
            );
        }
    }

    #[test]
    fn a_recorded_opencode_conversation_without_an_id_resumes_with_continue() {
        let config = PaneFlowConfig::default();
        assert!(continues_by_observation(TerminalAgent::Opencode));
        assert!(accepts_recorded_session(TerminalAgent::Opencode, ""));
        assert_eq!(
            conversation_command(
                TerminalAgent::Opencode,
                ConversationTemplate::Resume,
                "",
                &config
            ),
            Some("opencode --continue".to_string())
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
