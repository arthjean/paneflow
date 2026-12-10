use std::time::{Duration, Instant};

use paneflow_config::schema::{AgentSessionRef, PaneFlowConfig};
use paneflow_host::host::{AttemptOutcome, ResumeAttemptReport, ResumeRequest};
use paneflow_program_resume::AttemptId;

use super::*;
use crate::agent_launcher::TerminalAgent;
use crate::agent_resume::ConversationTemplate;
use crate::terminal::host_link::HostLinkEndKind;
use crate::terminal::types::ShellQuoting;

pub(crate) const RESUME_SETTLE_QUIET: Duration = Duration::from_millis(300);
pub(crate) const RESUME_SETTLE_CAP: Duration = Duration::from_secs(5);
pub(crate) const RESUME_FAILURE_WINDOW: Duration = Duration::from_secs(15);
const RESUME_SETTLE_POLL: Duration = Duration::from_millis(50);
const RESUME_FAILURE_POLL: Duration = Duration::from_millis(500);
const SIGNAL_TERMINATED_REASON: &str = "other";
const READLINE_LINE_RESET: &[u8] = b"\x15";
const CONSOLE_LINE_RESET: &[u8] = b"\x1b[F\x1b[1;5H";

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
            .is_some_and(|agent| crate::agent_resume::accepts_recorded_session(agent, &recorded.id))
    })
}

pub(crate) fn line_reset_for(quoting: ShellQuoting) -> &'static [u8] {
    match quoting {
        ShellQuoting::Posix | ShellQuoting::Wsl => READLINE_LINE_RESET,
        ShellQuoting::PowerShell if !cfg!(windows) => READLINE_LINE_RESET,
        ShellQuoting::PowerShell | ShellQuoting::Cmd => CONSOLE_LINE_RESET,
    }
}

pub(crate) fn resume_input(quoting: ShellQuoting, command: &str) -> Vec<u8> {
    let reset = line_reset_for(quoting);
    let mut bytes = Vec::with_capacity(reset.len() + command.len() + 1);
    bytes.extend_from_slice(reset);
    bytes.extend_from_slice(command.as_bytes());
    bytes.push(b'\r');
    bytes
}

pub(crate) fn conversation_resume_request(
    recorded: &AgentSessionRef,
    config: &PaneFlowConfig,
) -> Option<ResumeRequest> {
    let agent = TerminalAgent::from_runtime_id(&recorded.runtime)?;
    let argv = crate::agent_resume::conversation_argv(
        agent,
        ConversationTemplate::Resume,
        &recorded.id,
        config,
    )?;
    Some(ResumeRequest {
        argv: Some(argv),
        cwd: recorded.cwd.clone(),
        ..ResumeRequest::default()
    })
}

pub(crate) fn handed_off_attempt(report: Option<&ResumeAttemptReport>) -> Option<AttemptId> {
    report
        .filter(|report| report.outcome == AttemptOutcome::Prepared && report.record.is_none())
        .and_then(|report| report.attempt.clone())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AttemptVerdict {
    Pending,
    Started,
    Failed(String),
}

pub(crate) fn attempt_verdict(
    report: Option<&ResumeAttemptReport>,
    attempt: &AttemptId,
) -> AttemptVerdict {
    let Some(report) = report.filter(|report| report.attempt.as_ref() == Some(attempt)) else {
        return AttemptVerdict::Pending;
    };
    match report.outcome {
        AttemptOutcome::Prepared => AttemptVerdict::Pending,
        AttemptOutcome::Started | AttemptOutcome::Settled => AttemptVerdict::Started,
        AttemptOutcome::Failed | AttemptOutcome::Refused => {
            let program = report.program.as_deref().map_or_else(
                || "the agent".to_string(),
                paneflow_program_resume::escape_for_display,
            );
            let reason = report.reason.as_deref().unwrap_or_default();
            AttemptVerdict::Failed(format!(
                "could not start {program}: {}",
                crate::terminal::program_resume::failure_wording(reason)
            ))
        }
    }
}

pub(crate) fn typed_resume_input(
    quoting: ShellQuoting,
    prepared: Result<&paneflow_host::host::PreparedResume, &str>,
    command: &str,
) -> Vec<u8> {
    match prepared {
        Ok(prepared) => crate::terminal::program_resume::launcher_input(
            quoting,
            &prepared.launcher,
            &prepared.handoff,
            true,
        ),
        Err(_) => resume_input(quoting, command),
    }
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConversationBanner {
    AlreadyResumed { location: String },
    OfferResume,
    FolderMissing { path: String },
    ResumeFailed { reason: String },
    SharedFolder { agent: &'static str },
}

impl ConversationBanner {
    pub(crate) fn message(&self) -> String {
        match self {
            Self::AlreadyResumed { location } => {
                format!("Conversation already resumed in {location}")
            }
            Self::OfferResume => {
                "Input was typed before the conversation could be resumed".to_string()
            }
            Self::SharedFolder { agent } => {
                format!("Several {agent} panes share this folder, so none resumed on its own")
            }
            Self::FolderMissing { path } => format!("Folder not found: {path}"),
            Self::ResumeFailed { reason } => format!("Resume failed: {reason}"),
        }
    }

    pub(crate) fn resumes_on_accept(&self) -> bool {
        matches!(self, Self::OfferResume | Self::SharedFolder { .. })
    }

    pub(crate) fn primary_label(&self) -> Option<&'static str> {
        match self {
            Self::OfferResume | Self::SharedFolder { .. } => Some("Resume conversation"),
            Self::ResumeFailed { .. } => Some("New session"),
            Self::AlreadyResumed { .. } | Self::FolderMissing { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ResumeWrite {
    Skip,
    Offer(ConversationBanner),
    Type,
    Handoff,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RestorePhase {
    AwaitingHost { duplicate_of: Option<String> },
    AwaitingFreshShell,
    AwaitingTurn,
    Launching,
    Settling,
    Ready,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SettleClock {
    attached_at: Instant,
    quiet_since: Instant,
    generation: u64,
}

impl SettleClock {
    pub(crate) fn new(now: Instant, generation: u64) -> Self {
        Self {
            attached_at: now,
            quiet_since: now,
            generation,
        }
    }

    pub(crate) fn observe(&mut self, now: Instant, generation: u64, has_geometry: bool) -> bool {
        if generation != self.generation || !has_geometry {
            self.generation = generation;
            self.quiet_since = now;
        }
        let quiet = has_geometry && now.duration_since(self.quiet_since) >= RESUME_SETTLE_QUIET;
        quiet || now.duration_since(self.attached_at) >= RESUME_SETTLE_CAP
    }
}

#[derive(Debug, Clone)]
pub(crate) struct FailureWatch {
    agent: TerminalAgent,
    started_at: Instant,
    baseline: usize,
    markers: &'static [&'static str],
    transition_seen: bool,
}

impl FailureWatch {
    pub(crate) fn new(started_at: Instant, baseline: usize, agent: TerminalAgent) -> Self {
        Self {
            agent,
            started_at,
            baseline,
            markers: crate::agent_resume::runtime_resume_of(agent)
                .map_or(&[], |resume| resume.failure_markers),
            transition_seen: false,
        }
    }

    pub(crate) fn expired(&self, now: Instant) -> bool {
        now.duration_since(self.started_at) > RESUME_FAILURE_WINDOW
    }

    pub(crate) fn marker_in(&self, now: Instant, text: &str) -> Option<&'static str> {
        if self.expired(now) {
            return None;
        }
        let fresh = text.get(self.baseline..).unwrap_or(text);
        self.markers
            .iter()
            .copied()
            .find(|marker| fresh.contains(marker))
    }

    pub(crate) fn exit_failed(&self, now: Instant, code: i32) -> bool {
        code != 0 && !self.transition_seen && !self.expired(now)
    }

    pub(crate) fn note_transition(&mut self) {
        self.transition_seen = true;
    }
}

#[derive(Default)]
pub(crate) struct Conversation {
    recorded: Option<AgentSessionRef>,
    live: bool,
    restore: Option<RestorePhase>,
    banner: Option<ConversationBanner>,
    write_request: Option<WriteRequest>,
    watch: Option<FailureWatch>,
    watch_epoch: u64,
    failed_agent: Option<TerminalAgent>,
    shared_folder: bool,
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

    pub(crate) fn conversation_banner(&self) -> Option<&ConversationBanner> {
        self.conversation.banner.as_ref()
    }

    pub(crate) fn can_fork_conversation(&self) -> bool {
        let (Some(agent), Some(recorded)) = (self.conversation_agent(), self.agent_session())
        else {
            return false;
        };
        crate::agent_resume::can_fork(agent)
            && crate::agent_resume::accepts_session_id(agent, &recorded.id)
    }

    pub(crate) fn restore_agent_session(
        &mut self,
        recorded: Option<AgentSessionRef>,
        restore_conversations: bool,
    ) {
        let recorded = restorable_agent_session(recorded);
        self.conversation.restore = (restore_conversations && recorded.is_some())
            .then_some(RestorePhase::AwaitingHost { duplicate_of: None });
        self.conversation.recorded = recorded;
    }

    pub(crate) fn record_observed_conversation(
        &mut self,
        agent: TerminalAgent,
        cx: &mut Context<Self>,
    ) {
        if !crate::agent_resume::continues_by_observation(agent) {
            return;
        }
        let runtime = agent.runtime().id;
        if self
            .conversation
            .recorded
            .as_ref()
            .is_some_and(|recorded| recorded.runtime == runtime && recorded.continues_latest())
        {
            return;
        }
        self.conversation.live = true;
        let cwd = self.terminal.current_cwd.clone();
        self.set_recorded_agent_session(
            Some(AgentSessionRef {
                runtime: runtime.to_string(),
                id: String::new(),
                cwd,
            }),
            cx,
        );
    }

    pub(crate) fn mark_conversation_shared_folder(&mut self) {
        if self.conversation.restore.is_some() {
            self.conversation.shared_folder = true;
        }
    }

    pub(crate) fn expect_fresh_shell_for_conversation(&mut self) {
        if let Some(RestorePhase::AwaitingHost { duplicate_of: None }) = self.conversation.restore {
            self.conversation.restore = Some(RestorePhase::AwaitingFreshShell);
        }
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
            if let Some(watch) = self.conversation.watch.as_mut() {
                watch.note_transition();
            }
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

    pub(crate) fn mark_conversation_duplicate(&mut self, location: String, cx: &mut Context<Self>) {
        if let Some(RestorePhase::AwaitingHost { duplicate_of }) =
            self.conversation.restore.as_mut()
        {
            *duplicate_of = Some(location);
        } else if self.conversation.restore == Some(RestorePhase::AwaitingFreshShell) {
            self.mark_conversation_live_owner(location, cx);
        }
    }

    pub(super) fn conversation_yield_to_program_resume(&mut self) {
        self.conversation.restore = None;
        self.conversation.shared_folder = false;
    }

    pub(crate) fn conversation_restore_pending(&self) -> bool {
        self.conversation.restore.is_some()
    }

    pub(crate) fn conversation_restore_ready(&self) -> bool {
        matches!(
            self.conversation.restore,
            Some(RestorePhase::Ready | RestorePhase::AwaitingTurn)
        )
    }

    pub(super) fn conversation_host_attached(
        &mut self,
        report: Option<&ResumeAttemptReport>,
        cx: &mut Context<Self>,
    ) {
        match self.conversation.restore {
            Some(RestorePhase::AwaitingHost { .. }) => self.conversation.restore = None,
            Some(RestorePhase::AwaitingFreshShell) => {
                self.check_recorded_cwd(Self::fresh_shell_checked, cx);
            }
            Some(RestorePhase::Launching) => match handed_off_attempt(report) {
                Some(attempt) => self.conversation_started_by_handoff(attempt, cx),
                None => {
                    self.conversation.restore = Some(RestorePhase::Settling);
                    self.spawn_resume_settle(cx);
                }
            },
            _ => {}
        }
    }

    fn conversation_started_by_handoff(&mut self, attempt: AttemptId, cx: &mut Context<Self>) {
        self.conversation.restore = None;
        let Some(agent) = self.conversation_agent() else {
            return;
        };
        let epoch = self.next_watch_epoch();
        self.declare_launched_agent(agent);
        cx.emit(TerminalEvent::AgentDeclared);
        self.conversation.live = true;
        tracing::info!(
            target: "paneflow_app::conversation",
            runtime = agent.runtime().id,
            "resumed a recorded conversation through the launcher handoff"
        );
        self.arm_failure_watch(agent, 0, epoch, cx);
        self.watch_conversation_attempt(attempt, epoch, cx);
    }

    fn watch_conversation_attempt(
        &mut self,
        attempt: AttemptId,
        epoch: u64,
        cx: &mut Context<Self>,
    ) {
        let session = self.terminal.session_id.clone();
        let executor = cx.background_executor().clone();
        let deadline = Instant::now() + crate::terminal::program_resume::RESUME_OUTCOME_DEADLINE;
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                loop {
                    executor
                        .timer(crate::terminal::program_resume::RESUME_OUTCOME_POLL)
                        .await;
                    let inspected = session.clone();
                    let report = executor
                        .spawn(async move { host_link::resume_attempt_of(&inspected) })
                        .await
                        .ok()
                        .flatten();
                    let expired = Instant::now() >= deadline;
                    let done = this
                        .update(cx, |view, cx| {
                            if view.conversation.watch_epoch != epoch {
                                return true;
                            }
                            view.apply_attempt_verdict(
                                attempt_verdict(report.as_ref(), &attempt),
                                cx,
                            ) || expired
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

    pub(crate) fn apply_attempt_verdict(
        &mut self,
        verdict: AttemptVerdict,
        cx: &mut Context<Self>,
    ) -> bool {
        match verdict {
            AttemptVerdict::Pending => false,
            AttemptVerdict::Started => true,
            AttemptVerdict::Failed(reason) => {
                self.fail_conversation_start(reason, cx);
                true
            }
        }
    }

    pub(super) fn conversation_host_ended(
        &mut self,
        kind: &HostLinkEndKind,
        cx: &mut Context<Self>,
    ) {
        if self.conversation.restore == Some(RestorePhase::Launching) {
            self.conversation.restore = None;
            return;
        }
        let Some(RestorePhase::AwaitingHost { duplicate_of }) = self.conversation.restore.clone()
        else {
            return;
        };
        if !kind.lost_by_the_host() {
            self.conversation.restore = None;
            return;
        }
        if let Some(location) = duplicate_of {
            self.conversation.restore = None;
            self.conversation.banner = Some(ConversationBanner::AlreadyResumed { location });
            self.set_recorded_agent_session(None, cx);
            self.start_hosted_session(SessionIntent::Create, true, cx);
            return;
        }
        self.check_recorded_cwd(Self::reopen_for_conversation, cx);
    }

    fn check_recorded_cwd(
        &mut self,
        then: fn(&mut Self, Option<std::path::PathBuf>, bool, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) {
        let recorded_cwd = self
            .conversation
            .recorded
            .as_ref()
            .and_then(|recorded| recorded.cwd.clone())
            .map(std::path::PathBuf::from);
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                let checked = recorded_cwd.clone();
                let exists = smol::unblock(move || checked.is_none_or(|cwd| cwd.is_dir())).await;
                let _ = this.update(cx, |view, cx| then(view, recorded_cwd, exists, cx));
            },
        )
        .detach();
    }

    fn forget_conversation_of_missing_folder(
        &mut self,
        cwd: &std::path::Path,
        cx: &mut Context<Self>,
    ) {
        self.conversation.restore = None;
        self.conversation.banner = Some(ConversationBanner::FolderMissing {
            path: cwd.display().to_string(),
        });
        self.set_recorded_agent_session(None, cx);
        cx.notify();
    }

    fn fresh_shell_checked(
        &mut self,
        recorded_cwd: Option<std::path::PathBuf>,
        exists: bool,
        cx: &mut Context<Self>,
    ) {
        if self.conversation.restore != Some(RestorePhase::AwaitingFreshShell) {
            return;
        }
        match recorded_cwd {
            Some(cwd) if !exists => self.forget_conversation_of_missing_folder(&cwd, cx),
            _ => {
                self.conversation.restore = Some(RestorePhase::Settling);
                self.spawn_resume_settle(cx);
            }
        }
    }

    fn reopen_for_conversation(
        &mut self,
        recorded_cwd: Option<std::path::PathBuf>,
        exists: bool,
        cx: &mut Context<Self>,
    ) {
        if self.plan_reopen(recorded_cwd, exists, cx) {
            self.start_hosted_session(SessionIntent::Create, true, cx);
        }
    }

    fn plan_reopen(
        &mut self,
        recorded_cwd: Option<std::path::PathBuf>,
        exists: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !matches!(
            self.conversation.restore,
            Some(RestorePhase::AwaitingHost { .. })
        ) {
            return false;
        }
        self.launch.confine_to = None;
        self.launch.fallback_to = None;
        match recorded_cwd {
            Some(cwd) if !exists => {
                self.forget_conversation_of_missing_folder(&cwd, cx);
                self.launch.cwd = dirs::home_dir();
                return true;
            }
            Some(cwd) => self.launch.cwd = Some(cwd),
            None => {}
        }
        self.conversation.restore = Some(RestorePhase::AwaitingTurn);
        cx.emit(TerminalEvent::ConversationReady);
        false
    }

    fn spawn_resume_settle(&mut self, cx: &mut Context<Self>) {
        let mut clock = SettleClock::new(Instant::now(), self.terminal.output_generation);
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                loop {
                    smol::Timer::after(RESUME_SETTLE_POLL).await;
                    let settled = this.update(cx, |view, cx| {
                        if view.conversation.restore != Some(RestorePhase::Settling) {
                            return true;
                        }
                        let ready = clock.observe(
                            Instant::now(),
                            view.terminal.output_generation,
                            view.recorded_window_size().is_some(),
                        );
                        if ready {
                            view.conversation.restore = Some(RestorePhase::Ready);
                            cx.emit(TerminalEvent::ConversationReady);
                        }
                        ready
                    });
                    if !matches!(settled, Ok(false)) {
                        break;
                    }
                }
            },
        )
        .detach();
    }

    pub(crate) fn write_conversation_resume(&mut self, cx: &mut Context<Self>) {
        let needs_shell = self.awaits_its_turn_to_launch();
        match self.take_resume_write() {
            ResumeWrite::Skip => {}
            ResumeWrite::Offer(banner) => {
                self.conversation.banner = Some(banner);
                cx.notify();
            }
            ResumeWrite::Type => self.type_conversation_resume(cx),
            ResumeWrite::Handoff => self.stage_conversation_handoff(cx),
        }
        if needs_shell {
            self.start_hosted_session(SessionIntent::Create, true, cx);
        }
    }

    fn awaits_its_turn_to_launch(&self) -> bool {
        self.conversation.restore == Some(RestorePhase::AwaitingTurn)
            && matches!(self.terminal.host_link, HostLinkState::Ended(_))
    }

    fn stage_conversation_handoff(&mut self, cx: &gpui::App) {
        let config = crate::config_snapshot::current(cx);
        self.pending_resume = self
            .conversation
            .recorded
            .as_ref()
            .and_then(|recorded| conversation_resume_request(recorded, &config));
        if self.pending_resume.is_some() {
            self.conversation.restore = Some(RestorePhase::Launching);
        }
    }

    fn take_resume_write(&mut self) -> ResumeWrite {
        let needs_shell = self.awaits_its_turn_to_launch();
        if self.conversation.restore.take().is_none() {
            return ResumeWrite::Skip;
        }
        if std::mem::take(&mut self.conversation.shared_folder)
            && let Some(agent) = self.conversation_agent()
        {
            return ResumeWrite::Offer(ConversationBanner::SharedFolder {
                agent: agent.display_name(),
            });
        }
        if self.terminal.input_sent() {
            return ResumeWrite::Offer(ConversationBanner::OfferResume);
        }
        if needs_shell {
            return ResumeWrite::Handoff;
        }
        ResumeWrite::Type
    }

    fn conversation_resume_command(&self, cx: &gpui::App) -> Option<(TerminalAgent, String)> {
        let agent = self.conversation_agent()?;
        let recorded = self.conversation.recorded.as_ref()?;
        let config = crate::config_snapshot::current(cx);
        let command = crate::agent_resume::conversation_command(
            agent,
            ConversationTemplate::Resume,
            &recorded.id,
            &config,
        )?;
        Some((agent, command))
    }

    fn conversation_handoff_target(&self, cx: &gpui::App) -> Option<(Vec<String>, String)> {
        let recorded = self.conversation.recorded.as_ref()?;
        let request = conversation_resume_request(recorded, &crate::config_snapshot::current(cx))?;
        let cwd = request
            .cwd
            .or_else(|| self.terminal.current_cwd.clone())
            .or_else(|| {
                self.launch
                    .cwd
                    .as_ref()
                    .map(|cwd| cwd.display().to_string())
            })?;
        Some((request.argv?, cwd))
    }

    fn type_conversation_resume(&mut self, cx: &mut Context<Self>) {
        let Some((agent, command)) = self.conversation_resume_command(cx) else {
            return;
        };
        let target = self.conversation_handoff_target(cx);
        let epoch = self.next_watch_epoch();
        let backend = self.terminal.session_backend();
        let session = self.terminal.session_id.clone();
        let executor = cx.background_executor().clone();
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                let baseline = smol::unblock(move || backend.screen_text())
                    .await
                    .map_or(0, |text| text.len());
                let prepared = match target {
                    Some((argv, cwd)) => executor
                        .spawn(
                            async move { host_link::prepare_command_resume(&session, argv, cwd) },
                        )
                        .await,
                    None => Err(String::new()),
                };
                let _ = this.update(cx, |view, cx| {
                    if view.conversation.watch_epoch != epoch {
                        return;
                    }
                    view.terminal.write_to_pty(typed_resume_input(
                        view.terminal.shell_quoting,
                        prepared.as_ref().map_err(String::as_str),
                        &command,
                    ));
                    view.declare_launched_agent(agent);
                    cx.emit(TerminalEvent::AgentDeclared);
                    view.conversation.live = true;
                    tracing::info!(
                        target: "paneflow_app::conversation",
                        runtime = agent.runtime().id,
                        handoff = prepared.is_ok(),
                        "typed the resume of a recorded conversation"
                    );
                    view.arm_failure_watch(agent, baseline, epoch, cx);
                    if let Ok(prepared) = prepared {
                        view.watch_conversation_attempt(prepared.attempt, epoch, cx);
                    }
                });
            },
        )
        .detach();
    }

    pub(crate) fn mark_conversation_live_owner(
        &mut self,
        location: String,
        cx: &mut Context<Self>,
    ) {
        let needs_shell = self.awaits_its_turn_to_launch();
        self.conversation.restore = None;
        self.conversation.banner = Some(ConversationBanner::AlreadyResumed { location });
        self.set_recorded_agent_session(None, cx);
        if needs_shell {
            self.start_hosted_session(SessionIntent::Create, true, cx);
        }
        cx.notify();
    }

    pub(crate) fn watch_conversation_start(
        &mut self,
        agent: TerminalAgent,
        cx: &mut Context<Self>,
    ) {
        let epoch = self.next_watch_epoch();
        self.arm_failure_watch(agent, 0, epoch, cx);
    }

    fn next_watch_epoch(&mut self) -> u64 {
        self.conversation.watch_epoch = self.conversation.watch_epoch.wrapping_add(1);
        self.conversation.watch = None;
        self.conversation.watch_epoch
    }

    fn arm_failure_watch(
        &mut self,
        agent: TerminalAgent,
        baseline: usize,
        epoch: u64,
        cx: &mut Context<Self>,
    ) {
        self.conversation.watch = Some(FailureWatch::new(Instant::now(), baseline, agent));
        let backend = self.terminal.session_backend();
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                loop {
                    smol::Timer::after(RESUME_FAILURE_POLL).await;
                    let scan_backend = backend.clone();
                    let text = smol::unblock(move || scan_backend.screen_text())
                        .await
                        .unwrap_or_default();
                    let done = this.update(cx, |view, cx| {
                        if view.conversation.watch_epoch != epoch {
                            return true;
                        }
                        let Some(watch) = view.conversation.watch.as_ref() else {
                            return true;
                        };
                        let now = Instant::now();
                        if let Some(marker) = watch.marker_in(now, &text) {
                            view.fail_conversation_start(marker.to_string(), cx);
                            return true;
                        }
                        if watch.expired(now) {
                            view.conversation.watch = None;
                            return true;
                        }
                        false
                    });
                    if !matches!(done, Ok(false)) {
                        break;
                    }
                }
            },
        )
        .detach();
    }

    pub(crate) fn note_conversation_transition(&mut self) {
        if let Some(watch) = self.conversation.watch.as_mut() {
            watch.note_transition();
        }
    }

    pub(crate) fn note_conversation_exit(&mut self, code: i32, cx: &mut Context<Self>) {
        if self
            .conversation
            .watch
            .as_ref()
            .is_some_and(|watch| watch.exit_failed(Instant::now(), code))
        {
            self.fail_conversation_start(format!("exit code {code}"), cx);
        }
    }

    fn fail_conversation_start(&mut self, reason: String, cx: &mut Context<Self>) {
        self.conversation.failed_agent = self
            .conversation
            .watch
            .take()
            .map(|watch| watch.agent)
            .or_else(|| self.conversation_agent());
        self.conversation.live = false;
        self.conversation.banner = Some(ConversationBanner::ResumeFailed { reason });
        self.set_recorded_agent_session(None, cx);
        cx.notify();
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
        if self.decide_write_request(true, cx) {
            return;
        }
        match self.conversation.banner.take() {
            Some(banner) if banner.resumes_on_accept() => self.type_conversation_resume(cx),
            Some(ConversationBanner::ResumeFailed { .. }) => self.start_new_agent_session(cx),
            other => self.conversation.banner = other,
        }
        cx.notify();
    }

    pub(crate) fn dismiss_conversation_banner(&mut self, cx: &mut Context<Self>) {
        if self.decide_write_request(false, cx) {
            return;
        }
        if self.conversation.banner.take().is_some() {
            cx.notify();
        }
    }

    fn start_new_agent_session(&mut self, cx: &mut Context<Self>) {
        let Some(agent) = self
            .conversation
            .failed_agent
            .take()
            .or(self.terminal.detected_agent)
        else {
            return;
        };
        let config = crate::config_snapshot::current(cx);
        let wants_sandbox = crate::agent_launcher::AgentLaunch::Builtin(agent).sandbox(&config);
        let sandboxed = crate::ipc_panes::is_sandboxed(self.terminal.session_id.as_str());
        if !matches!(wants_sandbox, Ok(None)) && !sandboxed {
            let reason = match wants_sandbox {
                Err(reason) => reason,
                _ => format!(
                    "{} runs only in a sandboxed pane; open it from the new pane menu",
                    agent.display_name()
                ),
            };
            cx.emit(TerminalEvent::Notice(reason));
            return;
        }
        let command = agent.launch_command(&config);
        self.terminal
            .write_to_pty(resume_input(self.terminal.shell_quoting, &command));
        self.declare_launched_agent(agent);
        cx.emit(TerminalEvent::AgentDeclared);
    }

    pub(super) fn render_conversation_banner(
        &self,
        ui: crate::theme::UiColors,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if let Some(request) = self.conversation.write_request.as_ref() {
            return Some(write_request_banner(
                request.message(),
                ui,
                cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                    this.decide_write_request(true, cx);
                }),
                cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                    this.decide_write_request(false, cx);
                }),
            ));
        }
        if let Some(banner) = self.render_program_resume_banner(ui, cx) {
            return Some(banner);
        }
        let banner = self.conversation.banner.as_ref()?;
        let mut buttons = Vec::with_capacity(2);
        buttons.push(banner_button(
            "conversation-banner-dismiss",
            "Dismiss",
            crate::settings::kit::Tone::Secondary,
            ui,
            cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                this.dismiss_conversation_banner(cx);
            }),
        ));
        if let Some(label) = banner.primary_label() {
            buttons.push(banner_button(
                "conversation-banner-action",
                label,
                crate::settings::kit::Tone::Accent,
                ui,
                cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                    this.accept_conversation_banner(cx);
                }),
            ));
        }
        Some(banner_frame(banner_bar(banner.message(), ui, buttons), ui))
    }
}

pub(crate) const BANNER_TEXT: &str = "conversation-banner-text";
pub(crate) const BANNER_BUTTONS: &str = "conversation-banner-buttons";
pub(crate) const BANNER_DETAIL: &str = "conversation-banner-detail";
pub(crate) const WRITE_ALLOW_BUTTON: &str = "write-request-allow";
pub(crate) const WRITE_DENY_BUTTON: &str = "write-request-deny";
const BANNER_TEXT_LINES: usize = 3;
const BANNER_HEADLINE_LINES: usize = 2;
const BANNER_BUTTON_HEIGHT: f32 = 28.0;
const BANNER_BUTTON_RADIUS: f32 = BANNER_BUTTON_HEIGHT / 2.0;
const BANNER_BUTTON_LABEL_INSET: f32 = 12.0;
const BANNER_PADDING: f32 = 16.0;
const BANNER_TEXT_TO_ACTIONS: f32 = 14.0;
const BANNER_WIDTH: f32 = 340.0;
const BANNER_PANE_INSET: f32 = 16.0;

pub(crate) fn write_request_banner(
    message: String,
    ui: crate::theme::UiColors,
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
    ui: crate::theme::UiColors,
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
    ui: crate::theme::UiColors,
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

pub(super) fn banner_bar_with_detail(
    headline: String,
    detail: String,
    ui: crate::theme::UiColors,
    buttons: Vec<gpui::Stateful<gpui::Div>>,
) -> gpui::Div {
    banner_row(
        div()
            .flex()
            .flex_col()
            .gap(gpui::px(4.0))
            .min_w_0()
            .child(
                div()
                    .min_w_0()
                    .text_size(crate::ui_primitives::BODY_EMPHASIS)
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(crate::settings::kit::Ink::of(ui).primary)
                    .line_clamp(BANNER_HEADLINE_LINES)
                    .text_ellipsis()
                    .debug_selector(|| BANNER_TEXT.into())
                    .child(headline),
            )
            .child(
                div()
                    .min_w_0()
                    .text_size(crate::ui_primitives::BODY)
                    .text_color(crate::settings::kit::Ink::of(ui).secondary)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis_start()
                    .debug_selector(|| BANNER_DETAIL.into())
                    .child(detail),
            ),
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

pub(super) fn banner_frame(bar: gpui::Div, ui: crate::theme::UiColors) -> gpui::AnyElement {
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
    fn the_resume_write_clears_the_line_for_each_shell_family_then_submits() {
        let command = format!("claude --resume {CLAUDE_STARTUP_ID}");
        let powershell_reset = if cfg!(windows) {
            CONSOLE_LINE_RESET
        } else {
            READLINE_LINE_RESET
        };
        for (quoting, reset) in [
            (ShellQuoting::Posix, READLINE_LINE_RESET),
            (ShellQuoting::Wsl, READLINE_LINE_RESET),
            (ShellQuoting::PowerShell, powershell_reset),
            (ShellQuoting::Cmd, CONSOLE_LINE_RESET),
        ] {
            let bytes = resume_input(quoting, &command);
            assert!(bytes.starts_with(reset), "{quoting:?}");
            assert!(
                !reset.ends_with(b"\x1b"),
                "a trailing lone ESC merges with the command into an Alt chord under ConPTY"
            );
            assert_eq!(
                &bytes[reset.len()..bytes.len() - 1],
                command.as_bytes(),
                "{quoting:?}"
            );
            assert_eq!(bytes.last(), Some(&b'\r'), "{quoting:?}");
        }
    }

    #[test]
    fn the_resume_waits_for_geometry_and_300_ms_of_quiet_but_never_beyond_5_s() {
        let start = Instant::now();
        let mut clock = SettleClock::new(start, 0);
        assert!(!clock.observe(start + Duration::from_millis(400), 0, false));
        assert!(!clock.observe(start + Duration::from_millis(500), 0, true));
        assert!(!clock.observe(start + Duration::from_millis(700), 1, true));
        assert!(!clock.observe(start + Duration::from_millis(900), 1, true));
        assert!(clock.observe(start + Duration::from_millis(1000), 1, true));

        let mut noisy = SettleClock::new(start, 0);
        for step in 1..100u64 {
            let now = start + Duration::from_millis(step * 50);
            let ready = noisy.observe(now, step, true);
            assert_eq!(
                ready,
                now.duration_since(start) >= RESUME_SETTLE_CAP,
                "{step}"
            );
        }
        let mut headless = SettleClock::new(start, 0);
        assert!(headless.observe(start + RESUME_SETTLE_CAP, 0, false));
    }

    fn fixture(slug: &str) -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("runtimes")
            .join(slug)
            .join("fixtures")
            .join("resume-failure.txt");
        std::fs::read_to_string(path).expect("resume failure fixture")
    }

    #[test]
    fn captured_resume_failures_raise_the_banner_within_15_s() {
        let start = Instant::now();
        for (agent, slug) in [
            (TerminalAgent::ClaudeCode, "claude-code"),
            (TerminalAgent::Codex, "codex"),
            (TerminalAgent::Fx, "fx"),
        ] {
            let watch = FailureWatch::new(start, 0, agent);
            let screen = fixture(slug);
            let marker = watch
                .marker_in(start + Duration::from_secs(2), &screen)
                .expect("captured failure is recognized");
            assert!(screen.contains(marker), "{slug}");
            let banner = ConversationBanner::ResumeFailed {
                reason: marker.to_string(),
            };
            assert_eq!(banner.message(), format!("Resume failed: {marker}"));
            assert_eq!(banner.primary_label(), Some("New session"));
        }
    }

    #[test]
    fn each_captured_grok_failure_raises_the_banner() {
        let start = Instant::now();
        let screen = fixture("grok");
        let markers = crate::agent_resume::runtime_resume_of(TerminalAgent::Grok)
            .expect("grok resume")
            .failure_markers;
        assert_eq!(markers.len(), 2);
        for marker in markers {
            assert!(screen.contains(marker), "{marker}");
            let alone = screen
                .lines()
                .filter(|line| {
                    line.contains(marker) || !markers.iter().any(|other| line.contains(other))
                })
                .collect::<Vec<_>>()
                .join("\r\n");
            let watch = FailureWatch::new(start, 0, TerminalAgent::Grok);
            assert_eq!(
                watch.marker_in(start + Duration::from_secs(2), &alone),
                Some(*marker)
            );
        }
    }

    #[test]
    fn a_marker_after_15_s_or_before_the_command_never_raises_the_banner() {
        let start = Instant::now();
        let screen = fixture("claude-code");
        let late = FailureWatch::new(start, 0, TerminalAgent::ClaudeCode);
        assert_eq!(
            late.marker_in(
                start + RESUME_FAILURE_WINDOW + Duration::from_millis(1),
                &screen
            ),
            None
        );
        let history = format!("{screen}$ claude --resume {CLAUDE_STARTUP_ID}\r\n");
        let fresh = FailureWatch::new(start, screen.len(), TerminalAgent::ClaudeCode);
        assert_eq!(fresh.marker_in(start, &history), None);
    }

    #[test]
    fn a_non_zero_exit_fails_only_before_any_state_transition() {
        let start = Instant::now();
        let mut watch = FailureWatch::new(start, 0, TerminalAgent::Codex);
        let soon = start + Duration::from_secs(1);
        assert!(watch.exit_failed(soon, 1));
        assert!(!watch.exit_failed(soon, 0));
        assert!(!watch.exit_failed(start + Duration::from_secs(16), 1));
        watch.note_transition();
        assert!(!watch.exit_failed(soon, 1));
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
    fn a_restored_surface_keeps_its_conversation_and_queues_a_resume_only_when_enabled(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        view.update(cx, |view, _cx| {
            view.restore_agent_session(recorded(CLAUDE, CLAUDE_STARTUP_ID), true);
            assert_eq!(
                view.agent_session().cloned(),
                recorded(CLAUDE, CLAUDE_STARTUP_ID)
            );
            assert!(view.conversation_restore_pending());
            assert!(view.can_fork_conversation());

            view.restore_agent_session(recorded(CLAUDE, CLAUDE_STARTUP_ID), false);
            assert_eq!(
                view.agent_session().cloned(),
                recorded(CLAUDE, CLAUDE_STARTUP_ID)
            );
            assert!(!view.conversation_restore_pending());

            view.restore_agent_session(recorded(CLAUDE, "-rf"), true);
            assert_eq!(view.agent_session(), None);
            assert!(!view.conversation_restore_pending());
            assert!(!view.can_fork_conversation());

            view.restore_agent_session(recorded("ai.opencode.cli", "ses_abc"), true);
            assert!(view.conversation_restore_pending());
            assert!(
                !view.can_fork_conversation(),
                "OpenCode declares no fork_argv"
            );
        });
    }

    #[gpui::test]
    fn input_typed_before_the_resume_write_offers_a_banner_instead_of_typing(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.restore_agent_session(recorded(CLAUDE, CLAUDE_STARTUP_ID), true);
            view.conversation.restore = Some(RestorePhase::Ready);
            view.terminal.write_to_pty(b"ls".to_vec());
            view.write_conversation_resume(cx);
            assert_eq!(
                view.conversation_banner(),
                Some(&ConversationBanner::OfferResume)
            );
            assert!(!view.conversation_restore_pending());
            assert_eq!(
                view.terminal.queued_raw_input_for_test(),
                vec![b"ls".to_vec()]
            );
            view.dismiss_conversation_banner(cx);
            assert_eq!(view.conversation_banner(), None);
        });
    }

    #[gpui::test]
    fn a_failed_resume_forgets_the_conversation_and_new_session_types_the_launch_command(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        let (changes, _subscription) = count_changes(&view, cx);
        view.update(cx, |view, cx| {
            view.restore_agent_session(recorded(CLAUDE, CLAUDE_STARTUP_ID), true);
            view.conversation.watch = Some(FailureWatch::new(
                Instant::now(),
                0,
                TerminalAgent::ClaudeCode,
            ));
            view.note_conversation_exit(1, cx);
            assert_eq!(view.agent_session(), None);
            assert_eq!(
                view.conversation_banner(),
                Some(&ConversationBanner::ResumeFailed {
                    reason: "exit code 1".to_string()
                })
            );
            view.accept_conversation_banner(cx);
            assert_eq!(view.conversation_banner(), None);
            let typed = view.terminal.queued_raw_input_for_test();
            let config = crate::config_snapshot::current(cx);
            let launch = TerminalAgent::ClaudeCode.launch_command(&config);
            assert_eq!(
                typed,
                vec![resume_input(view.terminal.shell_quoting, &launch)]
            );
        });
        cx.run_until_parked();
        assert_eq!(changes.get(), 1);
    }

    #[gpui::test]
    fn the_failure_watch_reads_the_pane_without_selecting_its_content(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let view = view(cx);
        let backend = view.read_with(cx, |view, _| view.terminal.session_backend());
        backend.write_output_for_test(
            format!(
                "claude --resume\r\nNo conversation found with session ID: 0000\r\n{}",
                "filler\r\n".repeat(60)
            )
            .as_bytes(),
        );
        view.update(cx, |view, cx| {
            view.restore_agent_session(recorded(CLAUDE, CLAUDE_STARTUP_ID), true);
            view.watch_conversation_start(TerminalAgent::ClaudeCode, cx);
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while view.read_with(cx, |view, _| view.conversation_banner().is_none()) {
            assert!(
                Instant::now() < deadline,
                "the failure watch never read the pane"
            );
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            view.read_with(cx, |view, _| view.conversation_banner().cloned()),
            Some(ConversationBanner::ResumeFailed {
                reason: "No conversation found with session ID".to_string()
            })
        );
        assert_eq!(
            backend.selection_range(),
            None,
            "reading the pane must not leave its whole content selected"
        );
    }

    #[gpui::test]
    fn a_new_session_from_the_banner_announces_the_agent_it_declares(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        let declared = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let sink = declared.clone();
        let _subscription = cx.update(|cx| {
            cx.subscribe(&view, move |_, event: &TerminalEvent, _| {
                if matches!(event, TerminalEvent::AgentDeclared) {
                    sink.set(sink.get() + 1);
                }
            })
        });
        view.update(cx, |view, cx| {
            view.restore_agent_session(recorded(CLAUDE, CLAUDE_STARTUP_ID), true);
            view.conversation.watch = Some(FailureWatch::new(
                Instant::now(),
                0,
                TerminalAgent::ClaudeCode,
            ));
            view.note_conversation_exit(1, cx);
            view.terminal.detected_agent = None;
            view.accept_conversation_banner(cx);
            assert_eq!(
                view.terminal.detected_agent,
                Some(TerminalAgent::ClaudeCode)
            );
        });
        cx.run_until_parked();
        assert_eq!(declared.get(), 1);
    }

    const ATTEMPT: &str = "0123456789abcdef0123456789abcdef";

    fn attempt() -> AttemptId {
        AttemptId::parse(ATTEMPT).expect("a 32-hex attempt id")
    }

    fn report(outcome: AttemptOutcome, reason: Option<&str>) -> ResumeAttemptReport {
        ResumeAttemptReport {
            attempt: Some(attempt()),
            record: None,
            outcome,
            reason: reason.map(str::to_string),
            program: Some("claude".to_string()),
            pid: None,
        }
    }

    fn lost_end() -> host_link::HostLinkEnd {
        host_link::HostLinkEnd::from_reconnection(
            paneflow_host::host::SessionReconnection::Lost,
            paneflow_config::schema::SessionGeneration::FIRST,
        )
    }

    fn count_ready(
        view: &gpui::Entity<TerminalView>,
        cx: &mut gpui::TestAppContext,
    ) -> (std::rc::Rc<std::cell::Cell<usize>>, gpui::Subscription) {
        let hits = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let sink = hits.clone();
        let subscription = cx.update(|cx| {
            cx.subscribe(view, move |_, event: &TerminalEvent, _| {
                if matches!(event, TerminalEvent::ConversationReady) {
                    sink.set(sink.get() + 1);
                }
            })
        });
        (hits, subscription)
    }

    #[gpui::test]
    fn a_lost_claude_conversation_waits_its_turn_then_stages_a_create_handoff_and_types_nothing(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        let (ready, _subscription) = count_ready(&view, cx);
        let folder = tempfile::tempdir().expect("a conversation folder");
        let cwd = folder.path().display().to_string();
        view.update(cx, |view, cx| {
            view.restore_agent_session(
                Some(AgentSessionRef {
                    runtime: CLAUDE.to_string(),
                    id: CLAUDE_STARTUP_ID.to_string(),
                    cwd: Some(cwd.clone()),
                }),
                true,
            );
            view.terminal
                .mark_host_link(HostLinkState::Ended(lost_end()));
            assert!(
                !view.plan_reopen(Some(folder.path().to_path_buf()), true, cx),
                "no shell starts before the conversation's turn"
            );
            assert_eq!(view.conversation.restore, Some(RestorePhase::AwaitingTurn));
            assert!(view.conversation_restore_ready());
            assert_eq!(view.launch.cwd.as_deref(), Some(folder.path()));
            assert!(view.awaits_its_turn_to_launch());
            assert_eq!(view.take_resume_write(), ResumeWrite::Handoff);
            view.conversation.restore = Some(RestorePhase::AwaitingTurn);
            view.stage_conversation_handoff(cx);
            let config = crate::config_snapshot::current(cx);
            let argv = crate::agent_resume::conversation_argv(
                TerminalAgent::ClaudeCode,
                ConversationTemplate::Resume,
                CLAUDE_STARTUP_ID,
                &config,
            )
            .expect("Claude resumes by id");
            assert_eq!(argv[..3], ["claude", "--resume", CLAUDE_STARTUP_ID]);
            assert_eq!(
                view.pending_resume,
                Some(ResumeRequest {
                    argv: Some(argv),
                    cwd: Some(cwd.clone()),
                    ..ResumeRequest::default()
                })
            );
            assert_eq!(view.conversation.restore, Some(RestorePhase::Launching));
            assert!(view.terminal.queued_raw_input_for_test().is_empty());
        });
        cx.run_until_parked();
        assert_eq!(ready.get(), 1, "the pane asks the queue for its turn once");
    }

    #[gpui::test]
    fn a_missing_conversation_folder_shows_folder_missing_and_stages_no_handoff(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        let missing = std::path::PathBuf::from("/gone/project");
        view.update(cx, |view, cx| {
            view.restore_agent_session(recorded(CLAUDE, CLAUDE_STARTUP_ID), true);
            assert!(
                view.plan_reopen(Some(missing.clone()), false, cx),
                "a plain shell starts at once"
            );
            assert_eq!(
                view.conversation_banner(),
                Some(&ConversationBanner::FolderMissing {
                    path: missing.display().to_string()
                })
            );
            assert!(!view.conversation_restore_pending());
            assert_eq!(view.agent_session(), None);
            assert_eq!(view.pending_resume, None);
        });
    }

    #[gpui::test]
    fn a_handed_off_resume_skips_the_quiet_wait_and_still_catches_a_missing_conversation(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let view = view(cx);
        let backend = view.read_with(cx, |view, _| view.terminal.session_backend());
        view.update(cx, |view, cx| {
            view.restore_agent_session(recorded(CLAUDE, CLAUDE_STARTUP_ID), true);
            view.conversation.restore = Some(RestorePhase::Launching);
            view.terminal.detected_agent = None;
            view.conversation_host_attached(Some(&report(AttemptOutcome::Prepared, None)), cx);
            assert_eq!(
                view.conversation.restore, None,
                "the launcher starts at the first prompt, so nothing settles or waits"
            );
            assert!(view.conversation_is_live());
            assert_eq!(
                view.terminal.detected_agent,
                Some(TerminalAgent::ClaudeCode)
            );
            assert!(
                view.conversation.watch.is_some(),
                "the failure watch is armed"
            );
            assert!(view.terminal.queued_raw_input_for_test().is_empty());
        });
        backend.write_output_for_test(
            b"No conversation found with session ID: 3922faec-860a-47b1-8f2d-e6b9488c467c\r\n",
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while view.read_with(cx, |view, _| view.conversation_banner().is_none()) {
            assert!(Instant::now() < deadline, "the failure watch never fired");
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            view.read_with(cx, |view, _| view.conversation_banner().cloned()),
            Some(ConversationBanner::ResumeFailed {
                reason: "No conversation found with session ID".to_string()
            })
        );
    }

    #[gpui::test]
    fn a_refused_handoff_falls_back_to_the_typed_command_once_the_shell_settles(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.restore_agent_session(recorded(CLAUDE, CLAUDE_STARTUP_ID), true);
            view.conversation.restore = Some(RestorePhase::Launching);
            let refused = ResumeAttemptReport {
                attempt: None,
                reason: Some("shell_unsupported".to_string()),
                program: None,
                ..report(AttemptOutcome::Refused, None)
            };
            view.conversation_host_attached(Some(&refused), cx);
            assert_eq!(view.conversation.restore, Some(RestorePhase::Settling));
            view.conversation.restore = Some(RestorePhase::Ready);
            assert!(!view.awaits_its_turn_to_launch());
            assert_eq!(view.take_resume_write(), ResumeWrite::Type);
        });
    }

    #[gpui::test]
    fn a_launcher_failure_forgets_the_conversation_like_a_failed_resume(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.restore_agent_session(recorded(CLAUDE, CLAUDE_STARTUP_ID), true);
            assert!(!view.apply_attempt_verdict(
                attempt_verdict(Some(&report(AttemptOutcome::Prepared, None)), &attempt()),
                cx
            ));
            assert_eq!(view.conversation_banner(), None);
            let failed = report(AttemptOutcome::Failed, Some("not_found"));
            assert!(view.apply_attempt_verdict(attempt_verdict(Some(&failed), &attempt()), cx));
            assert_eq!(
                view.conversation_banner(),
                Some(&ConversationBanner::ResumeFailed {
                    reason: "could not start claude: not found".to_string()
                })
            );
            assert_eq!(view.agent_session(), None);
            assert_eq!(
                view.conversation_banner()
                    .and_then(ConversationBanner::primary_label),
                Some("New session")
            );
        });
    }

    #[test]
    fn an_attempt_verdict_ignores_other_attempts_and_counts_a_settled_start_as_started() {
        let other = ResumeAttemptReport {
            attempt: AttemptId::parse("ffffffffffffffffffffffffffffffff").ok(),
            ..report(AttemptOutcome::Failed, Some("not_found"))
        };
        assert_eq!(
            attempt_verdict(Some(&other), &attempt()),
            AttemptVerdict::Pending
        );
        assert_eq!(attempt_verdict(None, &attempt()), AttemptVerdict::Pending);
        for outcome in [AttemptOutcome::Started, AttemptOutcome::Settled] {
            assert_eq!(
                attempt_verdict(Some(&report(outcome, None)), &attempt()),
                AttemptVerdict::Started
            );
        }
        assert_eq!(
            handed_off_attempt(Some(&report(AttemptOutcome::Prepared, None))),
            Some(attempt())
        );
        let program_record = ResumeAttemptReport {
            record: Some(paneflow_program_resume::RecordId::from(3)),
            ..report(AttemptOutcome::Prepared, None)
        };
        assert_eq!(handed_off_attempt(Some(&program_record)), None);
        assert_eq!(handed_off_attempt(None), None);
    }

    #[test]
    fn the_offered_resume_types_the_launcher_and_handoff_paths_never_the_conversation_id() {
        let command = format!("claude --resume {CLAUDE_STARTUP_ID}");
        let prepared = paneflow_host::host::PreparedResume {
            attempt: attempt(),
            launcher: "/home/u/.paneflow/bin/paneflow-resume".to_string(),
            handoff: "/home/u/.paneflow/sessions/s/handoff-ab".to_string(),
            record: None,
        };
        let typed = typed_resume_input(ShellQuoting::Posix, Ok(&prepared), &command);
        let text = String::from_utf8(typed.clone()).expect("UTF-8 input");
        assert!(
            typed.starts_with(READLINE_LINE_RESET),
            "the line is reset first"
        );
        assert!(text.contains(&prepared.launcher) && text.contains(&prepared.handoff));
        assert!(!text.contains(CLAUDE_STARTUP_ID), "{text}");
        assert!(!text.contains("--resume"), "{text}");
        assert_eq!(
            typed_resume_input(ShellQuoting::Posix, Err("shell_unsupported"), &command),
            resume_input(ShellQuoting::Posix, &command),
            "a shell the host cannot hand off to keeps today's typed command"
        );
    }

    const FX: &str = "sh.fx.cli";

    #[gpui::test]
    fn an_observed_fx_is_recorded_as_a_conversation_to_continue_until_it_returns_to_the_shell(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        let (changes, _subscription) = count_changes(&view, cx);
        view.update(cx, |view, cx| {
            view.terminal.current_cwd = Some("/home/u/project".to_string());
            view.record_observed_conversation(TerminalAgent::Fx, cx);
            view.record_observed_conversation(TerminalAgent::Fx, cx);
            assert_eq!(
                view.agent_session().cloned(),
                Some(AgentSessionRef {
                    runtime: FX.to_string(),
                    id: String::new(),
                    cwd: Some("/home/u/project".to_string()),
                })
            );
            assert!(view.conversation_is_live());
            assert!(!view.can_fork_conversation());
            view.record_observed_conversation(TerminalAgent::Amp, cx);
            assert_eq!(
                view.agent_session()
                    .map(|recorded| recorded.runtime.as_str()),
                Some(FX),
                "a runtime without continue_argv records nothing"
            );
            view.apply_agent_session_signal(AgentSessionSignal::ReturnedToShell, cx);
            assert_eq!(view.agent_session(), None);
        });
        cx.run_until_parked();
        assert_eq!(changes.get(), 2);
    }

    #[gpui::test]
    fn a_lone_fx_restored_after_a_host_loss_types_fx_continue(cx: &mut gpui::TestAppContext) {
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.restore_agent_session(recorded(FX, ""), true);
            assert!(view.conversation_restore_pending());
            assert_eq!(
                view.conversation_resume_command(cx),
                Some((TerminalAgent::Fx, "fx --continue".to_string()))
            );
            view.conversation.restore = Some(RestorePhase::Ready);
            assert_eq!(view.take_resume_write(), ResumeWrite::Type);
            assert!(!view.conversation_restore_pending());
        });
    }

    #[gpui::test]
    fn an_fx_sharing_its_folder_offers_the_banner_and_types_only_when_accepted(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.restore_agent_session(recorded(FX, ""), true);
            view.mark_conversation_shared_folder();
            view.conversation.restore = Some(RestorePhase::Ready);
            view.write_conversation_resume(cx);
            let banner = ConversationBanner::SharedFolder { agent: "fx" };
            assert_eq!(view.conversation_banner(), Some(&banner));
            assert!(!view.conversation_restore_pending());
            assert!(view.terminal.queued_raw_input_for_test().is_empty());
            assert!(banner.resumes_on_accept());
            assert_eq!(banner.primary_label(), Some("Resume conversation"));
            assert_eq!(
                view.conversation_resume_command(cx),
                Some((TerminalAgent::Fx, "fx --continue".to_string()))
            );
        });
    }

    const OPENCODE: &str = "ai.opencode.cli";

    #[gpui::test]
    fn an_opencode_seen_by_the_host_is_recorded_as_the_latest_session_of_its_folder(
        cx: &mut gpui::TestAppContext,
    ) {
        let session = paneflow_config::schema::SessionId::new();
        let row = crate::app::host_agents::row_from_snapshot(&serde_json::json!({
            "session": session.to_string(),
            "live": true,
            "foreground_runtime_id": OPENCODE,
        }))
        .expect("a worker row");
        let observed = crate::app::host_agents::host_observed_agent(Some(&row));
        assert_eq!(observed, Some(TerminalAgent::Opencode));
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.terminal.current_cwd = Some("/home/u/project".to_string());
            view.record_observed_conversation(observed.expect("opencode"), cx);
            assert_eq!(
                view.agent_session().cloned(),
                Some(AgentSessionRef {
                    runtime: OPENCODE.to_string(),
                    id: String::new(),
                    cwd: Some("/home/u/project".to_string()),
                })
            );
        });
    }

    #[gpui::test]
    fn a_lone_opencode_restored_after_a_host_loss_types_opencode_continue(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.restore_agent_session(recorded(OPENCODE, ""), true);
            assert!(view.conversation_restore_pending());
            assert_eq!(
                view.conversation_resume_command(cx),
                Some((TerminalAgent::Opencode, "opencode --continue".to_string()))
            );
            view.conversation.restore = Some(RestorePhase::Ready);
            assert_eq!(view.take_resume_write(), ResumeWrite::Type);
        });
    }

    #[gpui::test]
    fn an_opencode_sharing_its_folder_shows_the_banner_and_types_nothing(
        cx: &mut gpui::TestAppContext,
    ) {
        let plan = crate::app::conversation_restore::plan_restore_order(
            [1, 2]
                .into_iter()
                .map(
                    |surface| crate::app::conversation_restore::RestoreCandidate {
                        surface,
                        runtime: OPENCODE.to_string(),
                        id: String::new(),
                        cwd: Some("/repo".to_string()),
                        location: format!("pane {surface} of main"),
                    },
                )
                .collect(),
        );
        assert!(plan.order.is_empty());
        assert_eq!(plan.shared_folder, vec![1, 2]);
        for _ in plan.shared_folder {
            let view = view(cx);
            view.update(cx, |view, cx| {
                view.restore_agent_session(recorded(OPENCODE, ""), true);
                view.mark_conversation_shared_folder();
                view.conversation.restore = Some(RestorePhase::Ready);
                view.write_conversation_resume(cx);
                assert_eq!(
                    view.conversation_banner(),
                    Some(&ConversationBanner::SharedFolder { agent: "OpenCode" })
                );
                assert!(view.terminal.queued_raw_input_for_test().is_empty());
            });
        }
    }

    #[gpui::test]
    fn an_opencode_record_with_conversation_restore_off_types_nothing(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.restore_agent_session(recorded(OPENCODE, ""), false);
            assert!(!view.conversation_restore_pending());
            view.write_conversation_resume(cx);
            assert!(view.terminal.queued_raw_input_for_test().is_empty());
        });
    }

    const GROK: &str = "ai.x.grok-cli";

    #[gpui::test]
    fn a_grok_seen_by_the_host_is_recorded_as_the_latest_session_of_its_folder(
        cx: &mut gpui::TestAppContext,
    ) {
        let session = paneflow_config::schema::SessionId::new();
        let row = crate::app::host_agents::row_from_snapshot(&serde_json::json!({
            "session": session.to_string(),
            "live": true,
            "foreground_runtime_id": GROK,
        }))
        .expect("a worker row");
        let observed = crate::app::host_agents::host_observed_agent(Some(&row));
        assert_eq!(observed, Some(TerminalAgent::Grok));
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.terminal.current_cwd = Some("/home/u/project".to_string());
            view.record_observed_conversation(observed.expect("grok"), cx);
            assert_eq!(
                view.agent_session().cloned(),
                Some(AgentSessionRef {
                    runtime: GROK.to_string(),
                    id: String::new(),
                    cwd: Some("/home/u/project".to_string()),
                })
            );
        });
    }

    #[gpui::test]
    fn a_lone_grok_restored_after_a_host_loss_types_grok_continue(cx: &mut gpui::TestAppContext) {
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.restore_agent_session(recorded(GROK, ""), true);
            assert!(view.conversation_restore_pending());
            assert_eq!(
                view.conversation_resume_command(cx),
                Some((TerminalAgent::Grok, "grok --continue".to_string()))
            );
            view.conversation.restore = Some(RestorePhase::Ready);
            assert_eq!(view.take_resume_write(), ResumeWrite::Type);
        });
    }

    #[gpui::test]
    fn a_grok_pane_offers_fork_only_once_it_knows_its_session_id(cx: &mut gpui::TestAppContext) {
        let view = view(cx);
        view.update(cx, |view, _cx| {
            view.restore_agent_session(recorded(GROK, ""), true);
            assert!(!view.can_fork_conversation());
            view.restore_agent_session(
                recorded(GROK, "01a256a2-dd66-7080-8100-6db67b2217f8"),
                true,
            );
            assert!(view.can_fork_conversation());
        });
    }

    #[gpui::test]
    fn two_grok_panes_sharing_a_folder_show_the_banner_and_type_nothing(
        cx: &mut gpui::TestAppContext,
    ) {
        let plan = crate::app::conversation_restore::plan_restore_order(
            [1, 2]
                .into_iter()
                .map(
                    |surface| crate::app::conversation_restore::RestoreCandidate {
                        surface,
                        runtime: GROK.to_string(),
                        id: String::new(),
                        cwd: Some("/repo".to_string()),
                        location: format!("pane {surface} of main"),
                    },
                )
                .collect(),
        );
        assert!(plan.order.is_empty());
        assert_eq!(plan.shared_folder, vec![1, 2]);
        for _ in plan.shared_folder {
            let view = view(cx);
            view.update(cx, |view, cx| {
                view.restore_agent_session(recorded(GROK, ""), true);
                view.mark_conversation_shared_folder();
                view.conversation.restore = Some(RestorePhase::Ready);
                view.write_conversation_resume(cx);
                assert_eq!(
                    view.conversation_banner(),
                    Some(&ConversationBanner::SharedFolder { agent: "Grok" })
                );
                assert!(view.terminal.queued_raw_input_for_test().is_empty());
            });
        }
    }

    #[gpui::test]
    fn a_duplicate_conversation_is_not_resumed_twice(cx: &mut gpui::TestAppContext) {
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.restore_agent_session(recorded(CLAUDE, CLAUDE_STARTUP_ID), true);
            view.mark_conversation_duplicate("pane 1 of main".to_string(), cx);
            assert_eq!(
                view.conversation.restore,
                Some(RestorePhase::AwaitingHost {
                    duplicate_of: Some("pane 1 of main".to_string())
                })
            );
        });
    }

    #[gpui::test]
    fn a_duplicate_restored_after_a_host_stop_opens_a_shell_without_resuming(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.restore_agent_session(recorded(CLAUDE, CLAUDE_STARTUP_ID), true);
            view.expect_fresh_shell_for_conversation();
            view.mark_conversation_duplicate("pane 1 of main".to_string(), cx);
            assert!(!view.conversation_restore_pending());
            assert_eq!(view.agent_session(), None);
            assert_eq!(
                view.conversation_banner(),
                Some(&ConversationBanner::AlreadyResumed {
                    location: "pane 1 of main".to_string()
                })
            );
        });
    }

    #[gpui::test]
    fn a_missing_folder_after_a_host_stop_skips_the_resume_and_says_so(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        let missing = std::path::PathBuf::from("/gone/project");
        view.update(cx, |view, cx| {
            view.restore_agent_session(recorded(CLAUDE, CLAUDE_STARTUP_ID), true);
            view.expect_fresh_shell_for_conversation();
            view.fresh_shell_checked(Some(missing.clone()), false, cx);
            assert!(!view.conversation_restore_pending());
            assert_eq!(view.agent_session(), None);
            assert_eq!(
                view.conversation_banner(),
                Some(&ConversationBanner::FolderMissing {
                    path: missing.display().to_string()
                })
            );
        });
    }

    #[gpui::test]
    fn a_write_request_takes_the_notice_actions_until_the_human_decides(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.conversation.banner = Some(ConversationBanner::OfferResume);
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
            assert_eq!(
                view.conversation_banner(),
                Some(&ConversationBanner::OfferResume),
                "a decision leaves the resume notice in place"
            );

            view.show_write_request(Some(request(8)), cx);
            view.accept_conversation_banner(cx);
            assert_eq!(view.write_request(), None, "accepting allows the write");
            assert_eq!(
                view.conversation_banner(),
                Some(&ConversationBanner::OfferResume)
            );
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
