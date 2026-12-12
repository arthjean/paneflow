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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WriteRequest {
    pub(crate) id: u64,
    pub(crate) source: String,
}

impl WriteRequest {
    pub(crate) fn message(&self) -> String {
        format!("{} wants to write into this pane", self.source)
    }
}

pub(crate) const ALLOW_WRITE_LABEL: &str = "Allow for this agent session";
pub(crate) const DENY_WRITE_LABEL: &str = "Deny";

#[derive(Default)]
pub(crate) struct Conversation {
    recorded: Option<AgentSessionRef>,
    live: bool,
    write_request: Option<WriteRequest>,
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

    pub(crate) fn write_request(&self) -> Option<&WriteRequest> {
        self.conversation.write_request.as_ref()
    }

    pub(crate) fn show_write_request(
        &mut self,
        request: Option<WriteRequest>,
        cx: &mut Context<Self>,
    ) {
        if self.conversation.write_request != request {
            self.conversation.write_request = request;
            cx.notify();
        }
    }

    pub(crate) fn decide_write_request(&mut self, allow: bool, cx: &mut Context<Self>) -> bool {
        let Some(request) = self.conversation.write_request.take() else {
            return false;
        };
        crate::app::write_approvals::decide(request.id, allow);
        cx.notify();
        true
    }

    pub(crate) fn accept_conversation_banner(&mut self, cx: &mut Context<Self>) {
        self.decide_write_request(true, cx);
    }

    pub(crate) fn dismiss_conversation_banner(&mut self, cx: &mut Context<Self>) {
        self.decide_write_request(false, cx);
    }

    pub(super) fn render_conversation_banner(
        &self,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let request = self.conversation.write_request.as_ref()?;
        Some(write_request_banner(
            request.message(),
            ui,
            cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                this.decide_write_request(true, cx);
            }),
            cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                this.decide_write_request(false, cx);
            }),
        ))
    }
}

pub(crate) const BANNER_TEXT: &str = "conversation-banner-text";
pub(crate) const BANNER_BUTTONS: &str = "conversation-banner-buttons";
pub(crate) const WRITE_ALLOW_BUTTON: &str = "write-request-allow";
pub(crate) const WRITE_DENY_BUTTON: &str = "write-request-deny";
const BANNER_TEXT_LINES: usize = 3;
const BANNER_BUTTON_HEIGHT: f32 = 28.0;
const BANNER_BUTTON_RADIUS: f32 = BANNER_BUTTON_HEIGHT / 2.0;
const BANNER_BUTTON_LABEL_INSET: f32 = 12.0;
const BANNER_PADDING: f32 = 16.0;
const BANNER_TEXT_TO_ACTIONS: f32 = 14.0;
const BANNER_WIDTH: f32 = 340.0;
const BANNER_PANE_INSET: f32 = 16.0;

pub(crate) fn write_request_banner(
    message: String,
    ui: crate::theme::ColorPalette,
    on_allow: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
    on_deny: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> gpui::AnyElement {
    let buttons = vec![
        banner_button(
            WRITE_DENY_BUTTON,
            DENY_WRITE_LABEL,
            crate::settings::kit::Tone::Secondary,
            ui,
            on_deny,
        ),
        banner_button(
            WRITE_ALLOW_BUTTON,
            ALLOW_WRITE_LABEL,
            crate::settings::kit::Tone::Secondary,
            ui,
            on_allow,
        ),
    ];
    banner_frame(banner_bar(message, ui, buttons), ui)
}

pub(super) fn banner_button(
    id: &'static str,
    label: &'static str,
    tone: crate::settings::kit::Tone,
    ui: crate::theme::ColorPalette,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    use crate::settings::components::KeyboardStopExt;
    use crate::ui_primitives::AccessibleControlExt;
    crate::settings::kit::button_with(
        id,
        label,
        tone,
        crate::settings::kit::Size::Small,
        false,
        true,
        crate::settings::kit::Ink::of(ui),
    )
    .debug_selector(move || id.into())
    .h(gpui::px(BANNER_BUTTON_HEIGHT))
    .px(gpui::px(BANNER_BUTTON_LABEL_INSET))
    .rounded_full()
    .keyboard_stop(gpui::px(BANNER_BUTTON_RADIUS))
    .on_activate(on_click)
    .min_w_0()
    .max_w_full()
}

pub(super) fn banner_bar(
    message: String,
    ui: crate::theme::ColorPalette,
    buttons: Vec<gpui::Stateful<gpui::Div>>,
) -> gpui::Div {
    banner_row(
        div()
            .min_w_0()
            .text_size(crate::ui_primitives::BODY)
            .text_color(crate::settings::kit::Ink::of(ui).secondary)
            .line_clamp(BANNER_TEXT_LINES)
            .text_ellipsis()
            .debug_selector(|| BANNER_TEXT.into())
            .child(message),
        buttons,
    )
}

fn banner_row(text: gpui::Div, buttons: Vec<gpui::Stateful<gpui::Div>>) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(gpui::px(BANNER_TEXT_TO_ACTIONS))
        .p(gpui::px(BANNER_PADDING))
        .min_w_0()
        .child(text)
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_end()
                .gap(gpui::px(8.0))
                .min_w_0()
                .max_w_full()
                .debug_selector(|| BANNER_BUTTONS.into())
                .children(buttons),
        )
}

pub(super) fn banner_frame(bar: gpui::Div, ui: crate::theme::ColorPalette) -> gpui::AnyElement {
    div()
        .absolute()
        .left(gpui::px(BANNER_PANE_INSET))
        .right(gpui::px(BANNER_PANE_INSET))
        .bottom(gpui::px(BANNER_PANE_INSET))
        .flex()
        .justify_end()
        .child(
            crate::settings::kit::floating_card(
                div()
                    .id("conversation-banner")
                    .min_w_0()
                    .w(gpui::px(BANNER_WIDTH))
                    .max_w_full(),
                gpui::px(crate::settings::kit::CARD_RADIUS),
                crate::settings::kit::Ink::of(ui),
            )
            .child(bar),
        )
        .into_any_element()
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
        cx.run_until_parked();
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

    #[gpui::test]
    fn a_missing_conversation_on_screen_neither_fails_the_session_nor_raises_a_banner(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        let backend = view.read_with(cx, |view, _| view.terminal.session_backend());
        view.update(cx, |view, _cx| {
            view.restore_agent_session(recorded(CLAUDE, CLAUDE_STARTUP_ID));
        });
        backend.write_output_for_test(
            format!("No conversation found with session ID: {CLAUDE_STARTUP_ID}\r\n").as_bytes(),
        );
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(
                view.agent_session().cloned(),
                recorded(CLAUDE, CLAUDE_STARTUP_ID),
                "the screen never judges a resume"
            );
            assert_eq!(view.write_request(), None);
            assert_eq!(backend.selection_range(), None);
        });
    }

    const GROK: &str = "ai.x.grok-cli";

    #[gpui::test]
    fn a_write_request_takes_the_notice_actions_until_the_human_decides(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        view.update(cx, |view, cx| {
            let request = |id| WriteRequest {
                id,
                source: "conductor".to_string(),
            };
            view.show_write_request(Some(request(7)), cx);
            assert_eq!(
                view.write_request().map(WriteRequest::message).as_deref(),
                Some("conductor wants to write into this pane")
            );
            view.dismiss_conversation_banner(cx);
            assert_eq!(view.write_request(), None, "dismissing denies the write");

            view.show_write_request(Some(request(8)), cx);
            view.accept_conversation_banner(cx);
            assert_eq!(view.write_request(), None, "accepting allows the write");
            assert!(view.terminal.queued_raw_input_for_test().is_empty());
        });
    }

    #[gpui::test]
    fn in_a_narrow_pane_the_write_request_keeps_allow_and_deny_inside_the_pane(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{Modifiers, px, size};

        let height = px(400.);

        let (view, cx) = cx.add_window_view(|_, cx| TerminalView::display_only_for_test(1, cx));
        for (id, width) in [
            (1, px(crate::layout::MIN_PANE_SIZE)),
            (2, px(240.)),
            (3, px(380.)),
        ] {
            view.update(cx, |view, cx| {
                view.show_write_request(
                    Some(WriteRequest {
                        id,
                        source: "conductor-with-a-long-agent-name".to_string(),
                    }),
                    cx,
                );
            });
            cx.simulate_resize(size(width, height));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let text = cx
                .debug_bounds(BANNER_TEXT)
                .expect("the request text is painted");
            assert!(text.right() <= width, "the text overflows at {width:?}");
            for button in [WRITE_ALLOW_BUTTON, WRITE_DENY_BUTTON] {
                let bounds = cx
                    .debug_bounds(button)
                    .unwrap_or_else(|| panic!("{button} is painted at {width:?}"));
                assert!(
                    bounds.left() >= px(0.) && bounds.right() <= width,
                    "{button} spans {:?}..{:?}, outside the {width:?} pane",
                    bounds.left(),
                    bounds.right()
                );
                assert!(
                    bounds.bottom() <= height,
                    "{button} ends at {:?}, below the {height:?} pane at {width:?}",
                    bounds.bottom()
                );
                assert!(bounds.size.width > px(0.) && bounds.size.height > px(0.));
            }
            let deny = cx.debug_bounds(WRITE_DENY_BUTTON).expect("Deny is painted");
            cx.simulate_click(deny.center(), Modifiers::default());
            cx.run_until_parked();
            view.update(cx, |view, _cx| {
                assert_eq!(
                    view.write_request(),
                    None,
                    "clicking Deny at {width:?} answers the request"
                );
            });
        }
    }
}
