use super::*;

fn is_interrupt_lifecycle_event(params: &serde_json::Value) -> bool {
    LifecycleEventSource::from_wire_params(params) == Some(LifecycleEventSource::Interrupt)
}

fn attention_surfaces<'a>(
    sessions: impl Iterator<Item = &'a AgentSession>,
) -> (HashSet<u64>, HashSet<u64>) {
    let mut waiting = HashSet::new();
    let mut errored = HashSet::new();
    for session in sessions {
        let Some(sid) = session.surface_id else {
            continue;
        };
        match session.state {
            ai_types::AgentState::WaitingForInput => {
                waiting.insert(sid);
            }
            ai_types::AgentState::Errored => {
                errored.insert(sid);
            }
            _ => {}
        }
    }
    (waiting, errored)
}

fn read_tool(params: &serde_json::Value) -> Option<crate::agent_launcher::TerminalAgent> {
    let tool_name = AiToolName::from_wire_params(params).ok()?;
    crate::agent_launcher::TerminalAgent::from_binary(tool_name.as_str())
}

impl PaneFlowApp {
    pub(crate) fn apply_projected_agent_metadata(
        &mut self,
        method: &str,
        params: &serde_json::Value,
        workspace_id: u64,
        surface_id: u64,
        cx: &mut Context<Self>,
    ) {
        self.apply_conversation_signal(method, params, surface_id, cx);
        let session_key = self
            .workspaces
            .iter()
            .find(|workspace| workspace.id == workspace_id)
            .and_then(|workspace| {
                workspace
                    .agent_sessions
                    .iter()
                    .find(|(_, session)| session.surface_id == Some(surface_id))
                    .map(|(key, _)| *key)
            });
        let Some(tool) = read_tool(params) else {
            return;
        };
        match method {
            METHOD_SESSION_START => {
                if let Some(terminal) = self.terminal_for_surface(surface_id) {
                    terminal.update(cx, |view, cx| {
                        view.declare_agent(tool);
                        cx.notify();
                    });
                    cx.notify();
                }
            }
            METHOD_STOP if !is_interrupt_lifecycle_event(params) => {
                let Some(session_key) = session_key else {
                    return;
                };
                if let (None, Some(path)) = read_stop_summary(params) {
                    Self::schedule_transcript_turn_end(
                        Some((workspace_id, session_key)),
                        path,
                        None,
                        cx,
                    );
                }
            }
            _ => {}
        }
    }

    pub(crate) fn sync_attention(&self, cx: &mut Context<Self>) {
        let (waiting, errored) = attention_surfaces(
            self.workspaces
                .iter()
                .flat_map(|ws| ws.agent_sessions.values()),
        );
        for ws in &self.workspaces {
            for pane in ws.collect_panes() {
                let sid = pane
                    .read(cx)
                    .active_terminal_opt()
                    .map(|t| t.read(cx).surface_id());
                let attention = sid.is_some_and(|sid| waiting.contains(&sid));
                let is_errored = sid.is_some_and(|sid| errored.contains(&sid));
                pane.update(cx, |p, cx| {
                    p.set_attention(attention, cx);
                    p.set_errored(is_errored, cx);
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_waiting_agent_without_a_message_still_raises_attention() {
        let mut silent = AgentSession::new(
            crate::agent_launcher::TerminalAgent::ClaudeCode,
            ai_types::AgentState::WaitingForInput,
        );
        silent.surface_id = Some(7);
        silent.message = None;
        let mut asking = silent.clone();
        asking.surface_id = Some(8);
        asking.message = Some("Approve?".into());
        let mut errored = silent.clone();
        errored.surface_id = Some(9);
        errored.state = ai_types::AgentState::Errored;

        let (waiting, failed) = attention_surfaces([&silent, &asking, &errored].into_iter());
        assert_eq!(waiting, HashSet::from([7, 8]));
        assert_eq!(failed, HashSet::from([9]));
    }

    #[test]
    fn interrupt_lifecycle_event_can_be_top_level_or_hook_payload() {
        let p = serde_json::json!({"event_source": "interrupt"});
        assert!(super::is_interrupt_lifecycle_event(&p));

        let p = serde_json::json!({"hook_payload": {"event_source": "interrupt"}});
        assert!(super::is_interrupt_lifecycle_event(&p));

        let p = serde_json::json!({"event_source": "natural"});
        assert!(!super::is_interrupt_lifecycle_event(&p));
    }
}
