use paneflow_config::schema::AgentSessionRef;

use super::*;
use crate::agent_launcher::TerminalAgent;

const SIGNAL_TERMINATED_REASON: &str = "other";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentSessionSignal<'a> {
    Started {
        runtime: &'static str,
        id: &'a str,
        cwd: Option<&'a str>,
        has_transcript: bool,
    },
    Ended {
        reason: Option<&'a str>,
    },
    ReturnedToShell,
}

pub(crate) fn next_agent_session(
    current: Option<AgentSessionRef>,
    signal: AgentSessionSignal<'_>,
) -> Option<AgentSessionRef> {
    match signal {
        AgentSessionSignal::Started {
            has_transcript: false,
            ..
        } if current.is_some() => current,
        AgentSessionSignal::Started {
            runtime, id, cwd, ..
        } => Some(AgentSessionRef {
            runtime: runtime.to_string(),
            id: id.to_string(),
            cwd: cwd.map(str::to_string),
        }),
        AgentSessionSignal::Ended {
            reason: Some(SIGNAL_TERMINATED_REASON),
        } => current,
        AgentSessionSignal::Ended { .. } | AgentSessionSignal::ReturnedToShell => None,
    }
}

pub(crate) fn session_start_is_storable(runtime: &str, id: &str) -> bool {
    let accepted = TerminalAgent::from_runtime_id(runtime)
        .is_some_and(|agent| crate::agent_resume::accepts_session_id(agent, id));
    if !accepted {
        tracing::warn!(
            target: "paneflow_app::conversation",
            runtime,
            "ignored a SessionStart id outside the runtime's session_id_pattern"
        );
    }
    accepted
}

pub(crate) fn restorable_agent_session(
    recorded: Option<AgentSessionRef>,
) -> Option<AgentSessionRef> {
    recorded.filter(|recorded| {
        TerminalAgent::from_runtime_id(&recorded.runtime)
            .is_some_and(|agent| crate::agent_resume::accepts_session_id(agent, &recorded.id))
    })
}

#[derive(Default)]
pub(crate) struct Conversation {
    recorded: Option<AgentSessionRef>,
    live: bool,
}

impl TerminalView {
    pub(crate) fn agent_session(&self) -> Option<&AgentSessionRef> {
        self.conversation.recorded.as_ref()
    }

    pub(crate) fn conversation_agent(&self) -> Option<TerminalAgent> {
        self.conversation
            .recorded
            .as_ref()
            .and_then(|recorded| TerminalAgent::from_runtime_id(&recorded.runtime))
    }

    pub(crate) fn conversation_is_live(&self) -> bool {
        self.conversation.live
    }

    pub(crate) fn can_fork_conversation(&self) -> bool {
        let (Some(agent), Some(recorded)) = (self.conversation_agent(), self.agent_session())
        else {
            return false;
        };
        crate::agent_resume::can_fork(agent)
            && crate::agent_resume::accepts_session_id(agent, &recorded.id)
    }

    pub(crate) fn restore_agent_session(&mut self, recorded: Option<AgentSessionRef>) {
        self.conversation.recorded = restorable_agent_session(recorded);
    }

    pub(crate) fn apply_agent_session_signal(
        &mut self,
        signal: AgentSessionSignal<'_>,
        cx: &mut Context<Self>,
    ) {
        if let AgentSessionSignal::Started { runtime, id, .. } = signal {
            if !session_start_is_storable(runtime, id) {
                return;
            }
            self.conversation.live = true;
        }
        if matches!(
            signal,
            AgentSessionSignal::Ended { .. } | AgentSessionSignal::ReturnedToShell
        ) {
            self.conversation.live = false;
        }
        let next = next_agent_session(self.conversation.recorded.clone(), signal);
        self.set_recorded_agent_session(next, cx);
    }

    fn set_recorded_agent_session(
        &mut self,
        next: Option<AgentSessionRef>,
        cx: &mut Context<Self>,
    ) {
        if next != self.conversation.recorded {
            self.conversation.recorded = next;
            cx.emit(TerminalEvent::AgentSessionChanged);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::host_link::HostLinkEndKind;

    const CLAUDE: &str = "com.anthropic.claude-code";
    const CODEX: &str = "com.openai.codex";
    const CLAUDE_STARTUP_ID: &str = "3922faec-860a-47b1-8f2d-e6b9488c467c";
    const CLAUDE_CLEAR_ID: &str = "8b0c4f6e-2d1a-4f3b-9c7e-5a6d7e8f9a0b";
    const CODEX_THREAD_ID: &str = "01a0f952-1fa0-7e91-a35c-899b9dbfe97e";
    const CODEX_MEMORY_ID: &str = "01a10351-2773-7c02-9e8f-de826357e767";

    fn started<'a>(runtime: &'static str, id: &'a str) -> AgentSessionSignal<'a> {
        AgentSessionSignal::Started {
            runtime,
            id,
            cwd: Some("C:\\dev\\paneflow"),
            has_transcript: true,
        }
    }

    fn recorded(runtime: &str, id: &str) -> Option<AgentSessionRef> {
        Some(AgentSessionRef {
            runtime: runtime.to_string(),
            id: id.to_string(),
            cwd: Some("C:\\dev\\paneflow".to_string()),
        })
    }

    #[test]
    fn a_new_session_start_replaces_the_recorded_conversation_for_claude_and_codex() {
        let first = next_agent_session(None, started(CLAUDE, CLAUDE_STARTUP_ID));
        assert_eq!(first, recorded(CLAUDE, CLAUDE_STARTUP_ID));
        let cleared = next_agent_session(first, started(CLAUDE, CLAUDE_CLEAR_ID));
        assert_eq!(cleared, recorded(CLAUDE, CLAUDE_CLEAR_ID));
        let codex = next_agent_session(None, started(CODEX, CODEX_THREAD_ID));
        assert_eq!(codex, recorded(CODEX, CODEX_THREAD_ID));
    }

    #[test]
    fn a_session_start_without_a_transcript_never_replaces_a_recorded_conversation() {
        let memory_consolidation = AgentSessionSignal::Started {
            runtime: CODEX,
            id: CODEX_MEMORY_ID,
            cwd: Some("/home/arthur/.codex/memories"),
            has_transcript: false,
        };
        let current = recorded(CODEX, CODEX_THREAD_ID);
        assert_eq!(
            next_agent_session(current.clone(), memory_consolidation),
            current
        );
        let shim_preassigned = AgentSessionSignal::Started {
            runtime: CLAUDE,
            id: CLAUDE_STARTUP_ID,
            cwd: Some("C:\\dev\\paneflow"),
            has_transcript: false,
        };
        assert_eq!(
            next_agent_session(None, shim_preassigned),
            recorded(CLAUDE, CLAUDE_STARTUP_ID)
        );
    }

    #[test]
    fn a_voluntary_exit_forgets_the_conversation_but_losing_the_host_keeps_it() {
        let current = recorded(CLAUDE, CLAUDE_STARTUP_ID);
        for reason in [Some("prompt_input_exit"), Some("logout"), None] {
            assert_eq!(
                next_agent_session(current.clone(), AgentSessionSignal::Ended { reason }),
                None,
                "{reason:?}"
            );
        }
        assert_eq!(
            next_agent_session(current.clone(), AgentSessionSignal::ReturnedToShell),
            None
        );
        assert_eq!(
            next_agent_session(
                current.clone(),
                AgentSessionSignal::Ended {
                    reason: Some("other")
                }
            ),
            current,
            "a runtime terminated by a signal with its host is not a voluntary exit"
        );
    }

    #[tracing_test::traced_test]
    #[test]
    fn a_session_start_id_outside_the_runtime_pattern_is_refused_with_a_warning() {
        assert!(session_start_is_storable(CLAUDE, CLAUDE_STARTUP_ID));
        assert!(session_start_is_storable(CODEX, CODEX_THREAD_ID));
        assert!(!session_start_is_storable(CLAUDE, "ses_not_a_uuid"));
        assert!(!session_start_is_storable(
            CODEX,
            "--dangerously-skip-permissions"
        ));
        assert!(logs_contain("WARN"));
        assert!(logs_contain(
            "ignored a SessionStart id outside the runtime's session_id_pattern"
        ));
    }

    #[test]
    fn only_a_session_the_host_lost_triggers_a_reopen() {
        assert!(HostLinkEndKind::Missing.lost_by_the_host());
        assert!(HostLinkEndKind::Lost.lost_by_the_host());
        assert!(HostLinkEndKind::HostReplaced.lost_by_the_host());
        assert!(
            !HostLinkEndKind::Exited {
                code: 0,
                signal: None
            }
            .lost_by_the_host(),
            "a shell the user exited cleanly is not a lost conversation"
        );
        assert!(
            HostLinkEndKind::Exited {
                code: 0xC000_013Au32 as i32,
                signal: None
            }
            .lost_by_the_host(),
            "host stop --force and a Windows shutdown end the shell with STATUS_CONTROL_C_EXIT"
        );
        assert!(
            HostLinkEndKind::Exited {
                code: 0,
                signal: Some("SIGHUP".to_string())
            }
            .lost_by_the_host()
        );
        assert!(!HostLinkEndKind::Incompatible.lost_by_the_host());
    }

    fn view(cx: &mut gpui::TestAppContext) -> gpui::Entity<TerminalView> {
        cx.update(|cx| cx.new(|cx| TerminalView::display_only_for_test(1, cx)))
    }

    fn count_changes(
        view: &gpui::Entity<TerminalView>,
        cx: &mut gpui::TestAppContext,
    ) -> (std::rc::Rc<std::cell::Cell<usize>>, gpui::Subscription) {
        let hits = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let sink = hits.clone();
        let subscription = cx.update(|cx| {
            cx.subscribe(view, move |_, event: &TerminalEvent, _| {
                if matches!(event, TerminalEvent::AgentSessionChanged) {
                    sink.set(sink.get() + 1);
                }
            })
        });
        (hits, subscription)
    }

    #[gpui::test]
    fn a_pane_records_its_own_session_start_and_forgets_it_when_the_agent_exits(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        let (changes, _subscription) = count_changes(&view, cx);
        view.update(cx, |view, cx| {
            assert_eq!(
                view.agent_session(),
                None,
                "a new pane never inherits an id"
            );
            view.apply_agent_session_signal(started(CODEX, CODEX_THREAD_ID), cx);
            assert_eq!(
                view.agent_session().cloned(),
                recorded(CODEX, CODEX_THREAD_ID)
            );
            assert!(view.conversation_is_live());
            view.apply_agent_session_signal(started(CODEX, CODEX_THREAD_ID), cx);
            view.apply_agent_session_signal(started(CLAUDE, "--resume"), cx);
            assert_eq!(
                view.agent_session().cloned(),
                recorded(CODEX, CODEX_THREAD_ID)
            );
            view.apply_agent_session_signal(
                AgentSessionSignal::Ended {
                    reason: Some("other"),
                },
                cx,
            );
            assert_eq!(
                view.agent_session().cloned(),
                recorded(CODEX, CODEX_THREAD_ID)
            );
            view.apply_agent_session_signal(AgentSessionSignal::ReturnedToShell, cx);
            assert_eq!(view.agent_session(), None);
        });
        cx.run_until_parked_with_frame();
        assert_eq!(
            changes.get(),
            2,
            "one save for the record, one for the exit"
        );
    }

    #[gpui::test]
    fn a_restored_hook_session_is_kept_for_fork_but_never_resumed_by_the_desktop(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        view.update(cx, |view, _cx| {
            view.restore_agent_session(recorded(CLAUDE, CLAUDE_STARTUP_ID));
            assert_eq!(
                view.agent_session().cloned(),
                recorded(CLAUDE, CLAUDE_STARTUP_ID)
            );
            assert!(view.can_fork_conversation());
            assert_eq!(view.pending_resume, None);

            view.restore_agent_session(recorded(CLAUDE, "-rf"));
            assert_eq!(view.agent_session(), None);
            assert!(!view.can_fork_conversation());

            view.restore_agent_session(recorded(GROK, "01a256a2-dd66-7080-8100-6db67b2217f8"));
            assert!(view.can_fork_conversation());
            assert_eq!(view.pending_resume, None);
        });
    }

    #[gpui::test]
    fn a_pane_recorded_by_the_old_observation_in_session_json_is_not_resumed_from_that_entry(
        cx: &mut gpui::TestAppContext,
    ) {
        for runtime in [GROK, "sh.fx.cli", "ai.opencode.cli"] {
            let surface: paneflow_config::schema::SurfaceDefinition =
                serde_json::from_value(serde_json::json!({
                    "type": "terminal",
                    "cwd": "C:\\dev\\paneflow",
                    "agent_session": {"runtime": runtime, "id": "", "cwd": "C:\\dev\\paneflow"},
                }))
                .expect("a session.json surface written before EP-006");
            assert!(surface.agent_session.is_some(), "{runtime}");
            assert_eq!(
                restorable_agent_session(surface.agent_session.clone()),
                None,
                "{runtime}"
            );
            let view = view(cx);
            view.update(cx, |view, _cx| {
                view.restore_agent_session(surface.agent_session.clone());
                assert_eq!(view.agent_session(), None, "{runtime}");
                assert!(!view.can_fork_conversation(), "{runtime}");
                assert_eq!(view.pending_resume, None, "{runtime}");
                assert!(view.terminal.queued_raw_input_for_test().is_empty());
            });
        }
    }

    const GROK: &str = "ai.x.grok-cli";
}
