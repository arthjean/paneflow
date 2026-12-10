use std::time::Duration;

use gpui::{Context, Entity, Window};
use paneflow_ipc_client::ai_hook::{METHOD_SESSION_END, METHOD_SESSION_START};
use serde_json::Value;

use crate::PaneFlowApp;
use crate::agent_resume::ConversationTemplate;
use crate::app::workspace_ops::SurfaceLaunch;
use crate::layout::SplitDirection;
use crate::terminal::TerminalView;
use crate::terminal::view::conversation::AgentSessionSignal;

pub(crate) const RESUME_SPACING: Duration = Duration::from_millis(250);
pub(crate) const FORK_TOOLTIP: &str =
    "Opens a branch of this conversation in a split; both conversations share the same files";

fn hook_text<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params
        .get("hook_payload")
        .and_then(|hook| hook.get(key))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

pub(crate) fn conversation_signal<'a>(
    method: &str,
    params: &'a Value,
    fallback_cwd: Option<&'a str>,
) -> Option<AgentSessionSignal<'a>> {
    let tool = params
        .get("tool")
        .and_then(Value::as_str)
        .and_then(crate::agent_launcher::TerminalAgent::from_binary);
    match method {
        METHOD_SESSION_START => match (tool, hook_text(params, "session_id")) {
            (Some(tool), Some(id)) => Some(AgentSessionSignal::Started {
                runtime: tool.runtime().id,
                id,
                cwd: hook_text(params, "cwd").or(fallback_cwd),
                has_transcript: hook_text(params, "transcript_path").is_some(),
            }),
            _ => None,
        },
        METHOD_SESSION_END => Some(AgentSessionSignal::Ended {
            reason: hook_text(params, "reason"),
        }),
        _ => None,
    }
}

impl PaneFlowApp {
    pub(crate) fn apply_conversation_signal(
        &mut self,
        method: &str,
        params: &Value,
        surface_id: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(terminal) = self.terminal_for_surface(surface_id) else {
            return;
        };
        terminal.update(cx, |view, cx| {
            let fallback_cwd = view.terminal.current_cwd.clone();
            if let Some(signal) = conversation_signal(method, params, fallback_cwd.as_deref()) {
                view.apply_agent_session_signal(signal, cx);
            }
        });
    }

    pub(crate) fn conversation_returned_to_shell(
        &mut self,
        terminal: &Entity<TerminalView>,
        agent_reaped: bool,
        cx: &mut Context<Self>,
    ) {
        terminal.update(cx, |view, cx| {
            if agent_reaped || view.conversation_is_live() {
                view.apply_agent_session_signal(AgentSessionSignal::ReturnedToShell, cx);
            }
        });
    }

    pub(crate) fn fork_conversation_in(
        &mut self,
        pane: Entity<crate::pane::Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(terminal) = pane.read(cx).active_terminal_opt().cloned() else {
            return;
        };
        let (agent, id, launch_env) = {
            let view = terminal.read(cx);
            let (Some(agent), Some(recorded)) = (view.conversation_agent(), view.agent_session())
            else {
                return;
            };
            (agent, recorded.id.clone(), view.launch_env())
        };
        let config = self.cached_config.clone();
        let Some(command) = crate::agent_resume::conversation_command(
            agent,
            ConversationTemplate::Fork,
            &id,
            &config,
        ) else {
            return;
        };
        match self.split_with_target(
            pane,
            SplitDirection::Vertical,
            paneflow_config::schema::TerminalSurfaceProfile::Normal,
            SurfaceLaunch {
                command: Some(command),
                env: launch_env,
                cwd: None,
            },
            window,
            cx,
        ) {
            Ok(_) => {}
            Err(message) => self.show_toast(message, cx),
        }
    }

    pub(crate) fn handle_fork_conversation(
        &mut self,
        _: &crate::ForkConversation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self
            .active_workspace()
            .and_then(|workspace| workspace.active_tab().root.as_ref())
            .and_then(|root| root.focused_pane(window, cx))
        else {
            return;
        };
        self.fork_conversation_in(pane, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE_SESSION_START: &str = r#"{"session_id":"3922faec-860a-47b1-8f2d-e6b9488c467c","transcript_path":"C:\\Users\\Arthur\\.claude\\projects\\C--dev-paneflow\\3922faec-860a-47b1-8f2d-e6b9488c467c.jsonl","cwd":"C:\\dev\\paneflow","scratchpad_dir":"C:\\Users\\Arthur\\AppData\\Local\\Temp\\claude\\C--dev-paneflow\\3922faec-860a-47b1-8f2d-e6b9488c467c\\scratchpad","hook_event_name":"SessionStart","source":"startup","model":"claude-opus-5-5"}"#;

    fn compacted_session_start(tool: &str, raw: &Value) -> Value {
        let mut hook = serde_json::Map::new();
        hook.insert("hook_event_name".into(), Value::from("HookSeen"));
        for key in ["session_id", "cwd", "transcript_path"] {
            if let Some(value) = raw.get(key) {
                hook.insert(key.into(), value.clone());
            }
        }
        let frame = serde_json::json!({
            "type": "event",
            "kind": METHOD_SESSION_START,
            "tool": tool,
            "pid": 37484,
            "hook_payload": Value::Object(hook),
        });
        crate::app::host_agents::legacy_ai_params(&frame, 1, 7).expect("legacy params")
    }

    #[test]
    fn a_captured_claude_session_start_records_its_conversation_and_cwd() {
        let raw: Value = serde_json::from_str(CLAUDE_SESSION_START).expect("captured payload");
        let params = compacted_session_start("claude", &raw);
        assert_eq!(
            conversation_signal(METHOD_SESSION_START, &params, Some("/elsewhere")),
            Some(AgentSessionSignal::Started {
                runtime: "com.anthropic.claude-code",
                id: "3922faec-860a-47b1-8f2d-e6b9488c467c",
                cwd: Some("C:\\dev\\paneflow"),
                has_transcript: true,
            })
        );
    }

    #[test]
    fn a_codex_session_start_without_cwd_falls_back_to_the_pane_cwd() {
        let raw = serde_json::json!({ "session_id": "01a0f952-1fa0-7e91-a35c-899b9dbfe97e" });
        let params = compacted_session_start("codex", &raw);
        assert_eq!(
            conversation_signal(METHOD_SESSION_START, &params, Some("/repo")),
            Some(AgentSessionSignal::Started {
                runtime: "com.openai.codex",
                id: "01a0f952-1fa0-7e91-a35c-899b9dbfe97e",
                cwd: Some("/repo"),
                has_transcript: false,
            })
        );
    }

    #[test]
    fn a_shim_session_start_without_an_id_is_not_a_conversation() {
        let params = compacted_session_start("claude", &serde_json::json!({}));
        assert_eq!(
            conversation_signal(METHOD_SESSION_START, &params, None),
            None
        );
    }

    #[test]
    fn only_session_start_and_end_frames_reach_the_conversation() {
        let end = serde_json::json!({ "tool": "claude", "hook_payload": { "reason": "prompt_input_exit" } });
        assert_eq!(
            conversation_signal(METHOD_SESSION_END, &end, None),
            Some(AgentSessionSignal::Ended {
                reason: Some("prompt_input_exit")
            })
        );
        let exit = serde_json::json!({ "tool": "codex", "exit_code": 1, "hook_payload": {} });
        assert_eq!(
            conversation_signal(paneflow_ipc_client::ai_hook::METHOD_EXIT, &exit, None),
            None,
            "an exit code no longer judges a resume"
        );
        let prompt = serde_json::json!({ "tool": "codex", "hook_payload": {} });
        assert_eq!(conversation_signal("ai.prompt_submit", &prompt, None), None);
    }
}
