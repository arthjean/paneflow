use std::time::Instant;

use super::*;
use crate::terminal::program_resume::{
    RESUME_OUTCOME_DEADLINE, RESUME_OUTCOME_POLL, ResumePolicy, ResumeState, restore_state,
};

impl TerminalView {
    #[cfg(test)]
    pub(crate) fn program_resume(&self) -> &ResumeState {
        &self.program_resume
    }

    pub(super) fn plan_program_resume(
        &mut self,
        recover: bool,
        end: &host_link::HostLinkEnd,
        cx: &mut Context<Self>,
    ) {
        if !recover {
            self.program_resume = std::mem::take(&mut self.program_resume).after_attempt(None);
            return;
        }
        let policy = ResumePolicy::from_config(&crate::config_snapshot::current(cx));
        self.apply_restore_state(restore_state(policy, end));
    }

    pub(crate) fn apply_restore_state(&mut self, state: ResumeState) {
        if state.yields_conversation() {
            self.conversation_yield_to_program_resume();
        }
        self.program_resume = state;
    }

    pub(super) fn resume_request_for(
        &self,
        intent: SessionIntent,
    ) -> Option<paneflow_host::host::ResumeRequest> {
        match intent {
            SessionIntent::Restart { expected: Some(_) } => self.program_resume.restart_request(),
            SessionIntent::Create
            | SessionIntent::Reattach
            | SessionIntent::Restart { expected: None } => None,
        }
    }

    pub(super) fn program_resume_attached(
        &mut self,
        report: Option<&paneflow_host::host::ResumeAttemptReport>,
        cx: &mut Context<Self>,
    ) {
        self.program_resume = std::mem::take(&mut self.program_resume).after_attempt(report);
        if self.program_resume.awaited_attempt().is_some() {
            self.watch_resume_attempt(cx);
        }
    }

    pub(crate) fn note_resume_attempt(
        &mut self,
        report: &paneflow_host::host::ResumeAttemptReport,
    ) -> bool {
        if !self.program_resume.settled_outcome(report) {
            return false;
        }
        self.program_resume = std::mem::take(&mut self.program_resume).after_attempt(Some(report));
        true
    }

    fn watch_resume_attempt(&mut self, cx: &mut Context<Self>) {
        let Some(attempt) = self.program_resume.awaited_attempt().cloned() else {
            return;
        };
        let session = self.terminal.session_id.clone();
        let executor = cx.background_executor().clone();
        let deadline = Instant::now() + RESUME_OUTCOME_DEADLINE;
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                loop {
                    executor.timer(RESUME_OUTCOME_POLL).await;
                    let inspected = session.clone();
                    let report = executor
                        .spawn(async move { host_link::resume_attempt_of(&inspected) })
                        .await;
                    let expired = Instant::now() >= deadline;
                    let done = this
                        .update(cx, |view, cx| {
                            if view.program_resume.awaited_attempt() != Some(&attempt) {
                                return true;
                            }
                            if let Ok(Some(report)) = &report
                                && view.note_resume_attempt(report)
                            {
                                cx.notify();
                                return true;
                            }
                            if expired {
                                view.program_resume = ResumeState::None;
                            }
                            expired
                        })
                        .unwrap_or(true);
                    if done {
                        break;
                    }
                }
            },
        )
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use paneflow_config::schema::{AgentSessionRef, SessionGeneration};
    use paneflow_host::host::{ResumeCandidate, SessionReconnection};
    use paneflow_program_resume::{CwdSource, RecordId};

    use super::*;

    const GROK: &str = "ai.x.grok-cli";

    fn candidate(argv: &[&str]) -> ResumeCandidate {
        ResumeCandidate {
            record: RecordId::from(3),
            argv: argv.iter().map(|item| (*item).to_string()).collect(),
            cwd: "/home/user/project".to_string(),
            cwd_source: CwdSource::Report,
            owner_pid: 4242,
            accepted_at_ms: 1,
            settled: true,
            blocked: None,
        }
    }

    fn lost(candidate: ResumeCandidate) -> host_link::HostLinkEnd {
        host_link::HostLinkEnd::from_reconnection(
            SessionReconnection::Lost,
            SessionGeneration::FIRST,
        )
        .with_resume_candidate(Some(candidate))
    }

    #[gpui::test]
    fn a_record_takes_the_pane_from_its_catalog_conversation(cx: &mut gpui::TestAppContext) {
        let view = cx.update(|cx| cx.new(|cx| TerminalView::display_only_for_test(1, cx)));
        view.update(cx, |view, cx| {
            view.restore_agent_session(
                Some(AgentSessionRef {
                    runtime: GROK.to_string(),
                    id: String::new(),
                    cwd: None,
                }),
                true,
            );
            assert!(view.conversation_restore_pending());
            view.plan_program_resume(true, &lost(candidate(&["pi", "--session", "abc_1"])), cx);
            assert!(
                !view.conversation_restore_pending(),
                "the catalog conversation is not resumed beside the record"
            );
            let request = view
                .resume_request_for(SessionIntent::Restart {
                    expected: Some(SessionGeneration::FIRST),
                })
                .expect("the restart resumes the record");
            assert_eq!(request.record, Some(RecordId::from(3)));
            assert_eq!(view.resume_request_for(SessionIntent::Reattach), None);
        });
    }

    #[gpui::test]
    fn any_record_goes_to_the_host_and_the_pane_paints_no_resume_banner(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{px, size};

        let (view, cx) = cx.add_window_view(|_, cx| TerminalView::display_only_for_test(1, cx));
        view.update(cx, |view, cx| {
            view.plan_program_resume(
                true,
                &lost(candidate(&["/opt/x/htop", "--weird", "$(reboot)"])),
                cx,
            );
            assert!(matches!(
                view.program_resume(),
                ResumeState::Resuming { attempt: None, .. }
            ));
            assert_eq!(
                view.resume_request_for(SessionIntent::Restart {
                    expected: Some(SessionGeneration::FIRST)
                })
                .and_then(|request| request.record),
                Some(RecordId::from(3))
            );
        });
        cx.simulate_resize(size(px(480.), px(400.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            cx.debug_bounds(crate::terminal::view::conversation::BANNER_TEXT)
                .is_none()
        );
        view.update(cx, |view, cx| {
            view.program_resume_attached(None, cx);
            assert_eq!(view.program_resume(), &ResumeState::None);
        });
    }

    #[gpui::test]
    fn restarting_a_pane_its_host_lost_while_it_ran_resumes_its_record(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = cx.update(|cx| cx.new(|cx| TerminalView::display_only_for_test(1, cx)));
        view.update(cx, |view, cx| {
            view.terminal
                .mark_host_link(HostLinkState::Ended(lost(candidate(&[
                    "claude", "--resume", "a",
                ]))));
            let planned = view.plan_user_restart(cx);
            assert_eq!(
                planned,
                Some((
                    SessionIntent::Restart {
                        expected: Some(SessionGeneration::FIRST)
                    },
                    false
                ))
            );
            assert_eq!(
                view.pending_resume
                    .as_ref()
                    .and_then(|request| request.record),
                Some(RecordId::from(3)),
                "the Restart the pane offers carries its record to the host"
            );
        });
    }

    #[gpui::test]
    fn a_pane_not_armed_for_recovery_resumes_nothing(cx: &mut gpui::TestAppContext) {
        let view = cx.update(|cx| cx.new(|cx| TerminalView::display_only_for_test(1, cx)));
        view.update(cx, |view, cx| {
            view.plan_program_resume(false, &lost(candidate(&["htop"])), cx);
            assert_eq!(view.program_resume(), &ResumeState::None);
            assert_eq!(
                view.resume_request_for(SessionIntent::Restart {
                    expected: Some(SessionGeneration::FIRST)
                }),
                None
            );
        });
    }
}
