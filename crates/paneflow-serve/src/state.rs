use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use paneflow_agent_config::runtime_catalog::{Runtime, runtime_by_id};
use paneflow_agent_config::usage::accounts::{UsageAgent, session_account_dir};
use paneflow_api::methods::events::{
    self, EventData, TerminalBellRung, TerminalCwd, TerminalEnd, TerminalForeground,
    TerminalProgramStatus, TerminalStart, TerminalTitle,
};
use paneflow_api::methods::facts::{AgentRow, ProcessRef, ProjectionFrame, ProjectionTag};
use paneflow_api::methods::ports::{TerminalPorts, UNSUPPORTED};
use paneflow_config::schema::{SessionGeneration, SessionId, WorkspaceId};
use paneflow_host::agent::{AgentEvent, AgentEventKind, TerminalSignals};
use paneflow_host::manifest::{SessionLifecycle, SessionManifest};
use paneflow_host::program_status::DeclaredStatus;
use paneflow_host::runtime_observer::RuntimeObservation;
use paneflow_host::{ProcessIdentity, ProcessVerdict};
use paneflow_ipc_client::agent::{AgentState, next_waiting_since};
use serde_json::{Value, json};

use crate::activity::{
    AgentDecision, AgentSummary, apply_event, declared as declared_agent, reconcile_adopted,
};
use crate::notifications::{ActivityLog, Notice, Notification, notification_for};
use crate::program_feeds::ProgramFeeds;
use crate::protocol::restart_recommendation;
use crate::usage::ledger::{LedgerAccount, TurnInput, TurnSignal};

pub const DECLARED_WORKING: &str = "working";
pub const DECLARED_BLOCKED: &str = "blocked";
pub const DECLARED_DONE: &str = "done";
pub const DECLARED_ERROR: &str = "error";

pub const OUTCOME_COMPLETED: &str = "completed";
pub const OUTCOME_FAILED: &str = "failed";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivitySource {
    Declared,
    None,
}

impl ActivitySource {
    pub fn wire_str(self) -> &'static str {
        match self {
            Self::Declared => "declared",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Busy,
    Idle,
    Attention,
    Errored,
}

impl Status {
    pub fn wire_str(self) -> &'static str {
        match self {
            Self::Busy => "busy",
            Self::Idle => "idle",
            Self::Attention => "attention",
            Self::Errored => "errored",
        }
    }

    fn agent_state(self) -> AgentState {
        match self {
            Self::Busy => AgentState::Thinking,
            Self::Idle => AgentState::Finished,
            Self::Attention => AgentState::WaitingForInput,
            Self::Errored => AgentState::Errored,
        }
    }

    fn in_turn(self) -> bool {
        matches!(self, Self::Busy | Self::Attention)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Live,
    Stopped,
    NonResumable,
}

impl Health {
    pub fn wire_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Stopped => "stopped",
            Self::NonResumable => "non_resumable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalFacts {
    pub cwd: Option<String>,
    pub title: Option<String>,
    pub bell_at_ms: Option<u64>,
    pub bell_known: bool,
    pub running: bool,
    unverified: bool,
    title_owner: Option<ProcessRef>,
    signals: TerminalSignals,
    foreground_changes: u64,
}

impl TerminalFacts {
    fn from_manifest(manifest: &SessionManifest) -> Self {
        Self {
            cwd: Some(manifest.folder().into_shown()),
            title: manifest.title.clone(),
            bell_at_ms: None,
            bell_known: false,
            running: manifest.lifecycle.is_running(),
            unverified: is_unverified(&manifest.lifecycle),
            title_owner: manifest.facts.title_owner.clone(),
            signals: TerminalSignals::default(),
            foreground_changes: 0,
        }
    }

    fn from_core_row(
        raw: &Value,
        held: Option<&TerminalFacts>,
    ) -> (Self, Option<SessionLifecycle>) {
        let lifecycle: Option<SessionLifecycle> =
            serde_json::from_value(raw["lifecycle"].clone()).ok();
        let facts = Self {
            cwd: raw["cwd"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| held.and_then(|facts| facts.cwd.clone())),
            title: raw["title"].as_str().map(str::to_owned),
            bell_at_ms: raw["bell_at_ms"].as_u64(),
            bell_known: true,
            running: lifecycle.as_ref().map_or_else(
                || held.is_some_and(|facts| facts.running),
                SessionLifecycle::is_running,
            ),
            unverified: lifecycle
                .as_ref()
                .map_or_else(|| held.is_some_and(|facts| facts.unverified), is_unverified),
            title_owner: serde_json::from_value(raw["facts"]["title_owner"].clone()).ok(),
            signals: serde_json::from_value(raw["terminal"].clone()).unwrap_or_default(),
            foreground_changes: held.map_or(0, |facts| facts.foreground_changes),
        };
        (facts, lifecycle)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StateEvent {
    pub session: SessionId,
    pub data: EventData,
}

impl StateEvent {
    pub(crate) fn new(session: &SessionId, data: EventData) -> Self {
        Self {
            session: session.clone(),
            data,
        }
    }

    pub const fn kind(&self) -> &'static str {
        self.data.kind()
    }
}

fn is_unverified(lifecycle: &SessionLifecycle) -> bool {
    matches!(lifecycle, SessionLifecycle::Unverified { .. })
}

fn terminal_events(
    session: &SessionId,
    before: &TerminalFacts,
    after: &TerminalFacts,
    lifecycle: Option<&SessionLifecycle>,
) -> Vec<StateEvent> {
    let mut events = Vec::new();
    if after.cwd != before.cwd
        && let Some(cwd) = after.cwd.clone()
    {
        events.push(EventData::TerminalCwdChanged(TerminalCwd {
            cwd,
            owner: after.signals.cwd_owner.clone(),
        }));
    }
    if after.title != before.title {
        events.push(EventData::TerminalTitleChanged(TerminalTitle {
            title: after.title.clone().unwrap_or_default(),
            owner: after.title_owner.clone(),
        }));
    }
    if let (Some(before), Some(after)) = (&before.signals.size, &after.signals.size)
        && !before.same_dimensions(after)
    {
        events.push(EventData::TerminalSizeChanged(after.clone()));
    }
    if before.bell_known
        && after.bell_at_ms != before.bell_at_ms
        && let Some(bell_at_ms) = after.bell_at_ms
    {
        events.push(EventData::TerminalBell(TerminalBellRung { bell_at_ms }));
    }
    let just_ended = before.running && !after.running;
    let end_just_known = before.unverified && !after.unverified && !after.running;
    if (just_ended || end_just_known)
        && let Some(lifecycle) = lifecycle
    {
        let (exit_code, signal) = match lifecycle {
            SessionLifecycle::Exited { code, signal } => (Some(*code), signal.clone()),
            _ => (None, None),
        };
        events.push(EventData::TerminalExited(TerminalEnd {
            lifecycle: lifecycle.stage(),
            exit_code,
            signal,
        }));
    }
    events
        .into_iter()
        .map(|data| StateEvent::new(session, data))
        .collect()
}

fn unsettled_launch(lifecycle: &SessionLifecycle) -> Option<&'static str> {
    matches!(
        lifecycle,
        SessionLifecycle::Starting | SessionLifecycle::Unverified { .. }
    )
    .then(|| lifecycle.label())
}

fn launch_event(
    session: &SessionId,
    held: Option<&SessionEntry>,
    raw: &Value,
    lifecycle: Option<&SessionLifecycle>,
) -> Option<StateEvent> {
    let lifecycle = lifecycle.filter(|lifecycle| **lifecycle != SessionLifecycle::Starting)?;
    let generation: SessionGeneration = serde_json::from_value(raw["generation"].clone()).ok()?;
    let launched = held.is_none_or(|held| {
        let moved_on = generation == held.generation
            && held
                .unsettled_launch
                .is_some_and(|state| state != lifecycle.label());
        generation > held.generation || moved_on
    });
    let starts = held.is_none() || generation == SessionGeneration::FIRST;
    let unsure = starts && matches!(lifecycle, SessionLifecycle::Unverified { .. });
    (launched && !unsure).then(|| {
        let start = TerminalStart {
            generation: generation.get(),
            lifecycle: lifecycle.stage(),
        };
        let data = if starts {
            EventData::TerminalStarted(start)
        } else {
            EventData::TerminalRestarted(start)
        };
        StateEvent::new(session, data)
    })
}

pub fn newest_of_each_kind(events: Vec<StateEvent>) -> Vec<StateEvent> {
    let mut kept: Vec<StateEvent> = Vec::with_capacity(events.len());
    for event in events {
        if !matches!(
            event.data,
            EventData::TerminalExited(_)
                | EventData::TerminalBell(_)
                | EventData::TerminalDesktopNotification(_)
                | EventData::TerminalProgramRecordChanged(_)
                | EventData::TerminalProgramRecordRemoved(_)
                | EventData::TerminalProgramResumeChanged(_)
        ) {
            kept.retain(|held| held.kind() != event.kind() || held.session != event.session);
        }
        kept.push(event);
    }
    kept
}

#[derive(Debug, Clone)]
pub struct SessionEntry {
    read_order: u64,
    pub hook_revision: u64,
    pub session: SessionId,
    pub generation: SessionGeneration,
    pub workspace: Option<WorkspaceId>,
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub lifecycle: SessionLifecycle,
    unsettled_launch: Option<&'static str>,
    pub process: Option<ProcessIdentity>,
    pub drawn: bool,
    on_another_host: bool,
    pub core_protocol: u32,
    pub core_build_id: String,
    pub activity: Option<AgentSummary>,
    declared_activity: bool,
    pub activity_source: ActivitySource,
    pub status: Status,
    pub outcome: Option<String>,
    pub health: Health,
    pub declared_status: Option<DeclaredStatus>,
    pub program_status_capable: bool,
    pub program_status_reported: bool,
    pub pane_facts: paneflow_host::pane_facts::PaneFacts,
    pub observed_runtime: Option<RuntimeObservation>,
    pub foreground_runtime: Option<&'static str>,
    pub account_env: BTreeMap<String, String>,
    pub state_seq: u64,
    pub updated_at_ms: u64,
    pub terminal: TerminalFacts,
    notified: ReportedEndings,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ReportedEndings {
    turns: u64,
    finished: u64,
    errors: u64,
}

impl ReportedEndings {
    fn of(declared: Option<&DeclaredStatus>) -> Self {
        declared.map_or_else(Self::default, |declared| Self {
            turns: declared.turns,
            finished: declared.finished,
            errors: declared.errors,
        })
    }
}

impl SessionEntry {
    fn from_manifest(manifest: SessionManifest) -> Self {
        let terminal = TerminalFacts::from_manifest(&manifest);
        let observed_runtime = manifest
            .runtime
            .and_then(|runtime| runtime.current_observation);
        let mut entry = Self {
            read_order: 0,
            hook_revision: 0,
            session: manifest.session,
            generation: manifest.generation,
            unsettled_launch: unsettled_launch(&manifest.lifecycle),
            workspace: manifest.workspace,
            title: manifest.title,
            cwd: terminal.cwd.clone(),
            lifecycle: manifest.lifecycle,
            process: manifest.process,
            drawn: manifest.launch.drawn,
            on_another_host: manifest.launch.host.is_some(),
            core_protocol: manifest.host_protocol_version,
            core_build_id: manifest.host_build_id,
            activity: manifest
                .last_hook
                .as_ref()
                .map(|hook| declared_agent(&hook.tool, manifest.updated_at_ms)),
            declared_activity: false,
            activity_source: ActivitySource::None,
            status: Status::Idle,
            outcome: None,
            health: Health::NonResumable,
            declared_status: manifest.declared_status,
            program_status_capable: manifest.program_status_capable,
            program_status_reported: manifest.program_status_reported,
            pane_facts: manifest.facts,
            foreground_runtime: foreground_runtime_id(observed_runtime.as_ref()),
            observed_runtime,
            account_env: paneflow_host::agent::account_env(&manifest.launch.env),
            state_seq: 0,
            updated_at_ms: manifest.updated_at_ms,
            terminal,
            notified: ReportedEndings::default(),
        };
        entry.notified = ReportedEndings::of(entry.declared_status.as_ref());
        entry.adopt_declared_verdict();
        entry.refresh_health();
        entry
    }

    fn was_read_after(&self, raw: &Value) -> bool {
        read_order_of(raw).is_some_and(|read_order| read_order < self.read_order)
    }

    fn adopt_declared_verdict(&mut self) {
        let (status, source) = self.declared_verdict();
        self.status = status;
        self.activity_source = source;
        self.outcome = self
            .agent_declaration()
            .and_then(|declared| declared_outcome(declared, None));
    }

    fn agent_declaration(&self) -> Option<&DeclaredStatus> {
        self.runtime().and(self.declared_status.as_ref())
    }

    fn missed_a_declared_turn(&self, before: Option<&DeclaredStatus>) -> bool {
        let Some(declared) = self.agent_declaration() else {
            return false;
        };
        let turns_before = before.map_or(0, |before| before.turns);
        declared.turns > turns_before
            && self.status != Status::Busy
            && self.declared_verdict().0 != Status::Busy
    }

    fn reported_ending(&mut self) -> Option<Notice> {
        let declared = self.declared_status.as_ref()?;
        let reported = ReportedEndings::of(Some(declared));
        let notified = ReportedEndings {
            turns: self.notified.turns.min(reported.turns),
            finished: self.notified.finished.min(reported.finished),
            errors: self.notified.errors.min(reported.errors),
        };
        self.notified = reported;
        self.runtime()?;
        if reported.errors > notified.errors {
            Some(Notice::Errored)
        } else if reported.finished > notified.finished {
            Some(Notice::Finished)
        } else {
            None
        }
    }

    fn advance_to(&mut self, next: Status) -> StateEvent {
        self.state_seq += 1;
        let tool = self
            .activity
            .as_ref()
            .map(|summary| summary.tool.clone())
            .or_else(|| self.foreground_runtime.map(str::to_owned));
        StateEvent::new(
            &self.session,
            EventData::AgentStateChanged(events::AgentState {
                tool,
                previous: self.status.wire_str().to_string(),
                state: next.wire_str().to_string(),
            }),
        )
    }

    fn declared_verdict(&self) -> (Status, ActivitySource) {
        let Some(declared) = self.agent_declaration() else {
            return (Status::Idle, ActivitySource::None);
        };
        let running = self.lifecycle.is_running();
        let status = match declared.state.as_str() {
            DECLARED_ERROR => Status::Errored,
            DECLARED_WORKING if running => Status::Busy,
            DECLARED_BLOCKED if running => Status::Attention,
            _ => Status::Idle,
        };
        (status, ActivitySource::Declared)
    }

    fn release_crashed_run(&mut self) -> bool {
        let crashed = self
            .activity
            .as_ref()
            .is_some_and(|summary| summary.errored);
        let error_held = self
            .declared_status
            .as_ref()
            .is_some_and(|declared| declared.state == DECLARED_ERROR);
        if !crashed || error_held {
            return false;
        }
        self.activity = None;
        self.declared_activity = false;
        true
    }

    fn reconcile_declared_activity(&mut self, source: ActivitySource, now_ms: u64) -> bool {
        if source == ActivitySource::Declared {
            let local = self
                .observed_runtime
                .as_ref()
                .and_then(|observation| Some((observation.runtime()?, Some(observation.pid))));
            let Some((runtime, pid)) =
                local.or_else(|| self.remote_runtime().map(|runtime| (runtime, None)))
            else {
                return false;
            };
            let Some(tool) = runtime.detection.command_aliases.first() else {
                return false;
            };
            if let Some(summary) = self.activity.as_mut() {
                if !self.declared_activity || (summary.pid == pid && summary.tool == *tool) {
                    return false;
                }
                summary.pid = pid;
                summary.tool = (*tool).to_owned();
                return true;
            }
            let mut summary = declared_agent(tool, now_ms);
            summary.pid = pid;
            self.activity = Some(summary);
            self.declared_activity = true;
            return true;
        }
        if self.declared_activity && self.activity.is_some() {
            self.activity = None;
            self.declared_activity = false;
            return true;
        }
        false
    }

    pub fn refresh_health(&mut self) {
        if self.drawn || self.on_another_host {
            self.health = if self.lifecycle.is_running() {
                Health::Live
            } else {
                Health::Stopped
            };
            return;
        }
        self.health = match self.process.map(|identity| identity.verify()) {
            Some(ProcessVerdict::Live) => Health::Live,
            Some(ProcessVerdict::Gone) => Health::Stopped,
            Some(ProcessVerdict::Unverifiable) | None => Health::NonResumable,
        };
    }

    pub fn live(&self) -> bool {
        self.health == Health::Live && self.lifecycle.is_running()
    }

    pub fn status(&self) -> &'static str {
        self.status.wire_str()
    }

    pub fn runtime(&self) -> Option<&'static Runtime> {
        self.activity
            .as_ref()
            .filter(|_| !(self.on_another_host && self.declared_activity))
            .and_then(|summary| runtime_for_tool(&summary.tool))
            .or_else(|| {
                self.observed_runtime
                    .as_ref()
                    .and_then(RuntimeObservation::runtime)
            })
            .or_else(|| self.remote_runtime())
    }

    fn remote_runtime(&self) -> Option<&'static Runtime> {
        self.on_another_host
            .then_some(self.foreground_runtime)
            .flatten()
            .and_then(runtime_by_id)
    }

    pub fn usage_account(&self) -> Option<LedgerAccount> {
        if self.on_another_host {
            return None;
        }
        let runtime = self.runtime()?;
        let config_dir = match UsageAgent::for_runtime_slug(runtime.slug) {
            Some(agent) => {
                let mut env: BTreeMap<String, String> = paneflow_host::agent::ACCOUNT_ENV_KEYS
                    .iter()
                    .filter_map(|key| {
                        std::env::var(key)
                            .ok()
                            .map(|value| ((*key).to_string(), value))
                    })
                    .collect();
                env.extend(self.account_env.clone());
                session_account_dir(agent, &env, paneflow_agent_config::home_dir().as_deref())?
                    .display()
                    .to_string()
            }
            None => String::new(),
        };
        Some(LedgerAccount {
            agent: runtime.slug.to_string(),
            config_dir,
        })
    }

    pub fn runtime_label(&self) -> String {
        match self.runtime() {
            Some(runtime) => runtime.label.to_string(),
            None => self
                .activity
                .as_ref()
                .map(|summary| summary.tool.clone())
                .unwrap_or_else(|| "Agent".to_string()),
        }
    }

    fn declared_message_for(&self, notice: Notice) -> Option<String> {
        let reporting = match notice {
            Notice::Finished => DECLARED_DONE,
            Notice::NeedsInput => DECLARED_BLOCKED,
            Notice::Errored => DECLARED_ERROR,
        };
        self.declared_status
            .as_ref()
            .filter(|declared| declared.state == reporting)
            .map(|declared| {
                paneflow_host::program_status::without_format_characters(&declared.message)
            })
            .map(|message| message.trim().to_owned())
            .filter(|message| !message.is_empty())
    }

    pub fn row(&self) -> AgentRow {
        AgentRow {
            session: self.session.to_string(),
            generation: self.generation.get(),
            hook_revision: self.hook_revision,
            workspace: self.workspace.as_ref().map(ToString::to_string),
            title: self.title.clone(),
            cwd: self.cwd.clone(),
            lifecycle: Some(self.lifecycle.clone()),
            live: self.live(),
            health: self.health.wire_str().to_string(),
            status: self.status().to_string(),
            state_seq: self.state_seq,
            activity: self.activity.clone(),
            activity_source: self.activity_source.wire_str().to_string(),
            outcome: self.outcome.clone(),
            runtime_id: self.runtime().map(|runtime| runtime.id.to_string()),
            foreground_runtime_id: self.foreground_runtime.map(str::to_owned),
            declared_status: self.declared_status.clone(),
            program_status_capable: self.program_status_capable,
            program_status_reported: self.program_status_reported,
            facts: self.pane_facts.clone(),
            core_protocol: self.core_protocol,
            core_build_id: self.core_build_id.clone(),
            updated_at_ms: self.updated_at_ms,
            restart_recommended: restart_recommendation(self.core_protocol),
        }
    }

    pub fn to_value(&self) -> Value {
        json!(self.row())
    }
}

pub use paneflow_agent_config::runtime_catalog::runtime_for_tool;

fn declared_outcome(declared: &DeclaredStatus, held: Option<&str>) -> Option<String> {
    match declared.state.as_str() {
        DECLARED_DONE => Some(OUTCOME_COMPLETED.to_string()),
        DECLARED_ERROR => Some(match declared.message.trim() {
            "" => OUTCOME_FAILED.to_string(),
            message => format!("{OUTCOME_FAILED}:{}", failure_reason_text(message)),
        }),
        DECLARED_WORKING => None,
        _ => held.map(str::to_owned),
    }
}

fn notice_wording(notice: Notice) -> &'static str {
    match notice {
        Notice::Finished => "Done",
        Notice::NeedsInput => "Needs input",
        Notice::Errored => "Failed",
    }
}

fn notice_between(previous: Status, current: Status) -> Option<Notice> {
    (previous != Status::Attention && current == Status::Attention).then_some(Notice::NeedsInput)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Projection {
    pub session: AgentRow,
    pub hook_event: Option<Value>,
    pub notification: Option<Notification>,
    pub changed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoreRows {
    StreamStart,
    Streamed,
    PolledBesideTheStream,
}

impl CoreRows {
    fn lists_every_session(self) -> bool {
        self != Self::Streamed
    }

    fn stands_in_for_missed_events(self) -> bool {
        self == Self::StreamStart
    }

    fn may_overtake_streamed_events(self) -> bool {
        self == Self::PolledBesideTheStream
    }
}

impl Projection {
    fn with_its_notification_ahead_of_its_hook_event(mut self) -> Vec<Self> {
        let Some(notification) = self.notification.take_if(|_| self.hook_event.is_some()) else {
            return vec![self];
        };
        let notifying = Self {
            session: self.session.clone(),
            hook_event: None,
            notification: Some(notification),
            changed: true,
        };
        vec![notifying, self]
    }

    pub fn to_frame(&self) -> ProjectionFrame {
        let row = self.session.clone();
        let source = self.hook_event.as_ref().unwrap_or(&Value::Null);
        ProjectionFrame {
            frame: ProjectionTag::Event,
            session: row.session,
            title: row.title,
            kind: hook_field(source, "kind"),
            tool: hook_field(source, "tool"),
            pid: hook_field(source, "pid"),
            tool_name: hook_field(source, "tool_name"),
            exit_code: hook_field(source, "exit_code"),
            emitted_at_ms: hook_field(source, "emitted_at_ms"),
            event_source: hook_field(source, "event_source"),
            hook_payload: source["hook_payload"].clone(),
            agent: row.activity,
            activity_source: row.activity_source,
            status: row.status,
            outcome: row.outcome,
            runtime_id: row.runtime_id,
            foreground_runtime_id: row.foreground_runtime_id,
            declared_status: row.declared_status,
            program_status_capable: row.program_status_capable,
            program_status_reported: row.program_status_reported,
            facts: row.facts,
            updated_at_ms: row.updated_at_ms,
            notify: self.notification.as_ref().map(Notification::notice),
        }
    }
}

fn hook_field<T: serde::de::DeserializeOwned>(source: &Value, name: &str) -> Option<T> {
    serde_json::from_value(source[name].clone()).ok()
}

#[derive(Debug)]
pub struct WorkerState {
    home: PathBuf,
    sessions: BTreeMap<SessionId, SessionEntry>,
    log: ActivityLog,
    turn_signals: Vec<TurnSignal>,
    events: Vec<StateEvent>,
    ports: BTreeMap<SessionId, TerminalPorts>,
    knows_the_running_sessions: bool,
    program_feeds: ProgramFeeds,
}

impl WorkerState {
    pub fn new(home: impl Into<PathBuf>) -> Self {
        Self {
            home: home.into(),
            sessions: BTreeMap::new(),
            log: ActivityLog::default(),
            turn_signals: Vec::new(),
            events: Vec::new(),
            ports: BTreeMap::new(),
            knows_the_running_sessions: false,
            program_feeds: ProgramFeeds::default(),
        }
    }

    pub fn drain_events(&mut self) -> Vec<StateEvent> {
        std::mem::take(&mut self.events)
    }

    pub fn drain_turn_signals(&mut self) -> Vec<TurnSignal> {
        std::mem::take(&mut self.turn_signals)
    }

    pub fn running_sessions(&self) -> BTreeSet<String> {
        self.sessions
            .values()
            .filter(|entry| entry.lifecycle.is_running())
            .map(|entry| entry.session.to_string())
            .collect()
    }

    pub fn sessions_in_turn(&self) -> BTreeSet<String> {
        self.sessions
            .values()
            .filter(|entry| entry.lifecycle.is_running() && entry.status.in_turn())
            .map(|entry| entry.session.to_string())
            .collect()
    }

    pub fn running_accounts(&self) -> Vec<LedgerAccount> {
        let mut accounts: Vec<LedgerAccount> = self
            .sessions
            .values()
            .filter(|entry| entry.lifecycle.is_running())
            .filter_map(SessionEntry::usage_account)
            .collect();
        accounts.sort();
        accounts.dedup();
        accounts
    }

    fn push_turn_signal(&mut self, session: &SessionId, input: TurnInput, at_ms: u64, order: u64) {
        let Some(entry) = self.sessions.get(session) else {
            return;
        };
        let Some(account) = entry.usage_account() else {
            return;
        };
        let transcript = (input == TurnInput::Stop)
            .then(|| entry.activity.as_ref()?.transcript_path.clone())
            .flatten();
        if self.turn_signals.len() >= MAX_PENDING_TURN_SIGNALS {
            self.turn_signals.remove(0);
        }
        self.turn_signals.push(TurnSignal {
            session: session.to_string(),
            account,
            input,
            at_ms,
            order,
            transcript,
        });
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    pub fn get(&self, session: &SessionId) -> Option<&SessionEntry> {
        self.sessions.get(session)
    }

    pub fn contains(&self, session: &SessionId) -> bool {
        self.sessions.contains_key(session)
    }

    pub fn activity_log(&self) -> &ActivityLog {
        &self.log
    }

    pub fn snapshot(&self) -> Vec<AgentRow> {
        self.sessions.values().map(SessionEntry::row).collect()
    }

    pub fn rebuild_from_home(&mut self, home: &Path) -> usize {
        self.home = home.to_path_buf();
        let paths = match paneflow_host::manifest::list_manifest_paths(home) {
            Ok(paths) => paths,
            Err(error) => {
                log::warn!("paneflow-serve: cannot list session manifests: {error}");
                return 0;
            }
        };
        let mut rebuilt = BTreeMap::new();
        let mut accepted_events = Vec::new();
        for path in paths {
            let manifest = match paneflow_host::manifest::read_manifest(&path) {
                Ok(manifest) => manifest,
                Err(error) => {
                    log::warn!(
                        "paneflow-serve: skipping manifest {}: {error}",
                        path.display()
                    );
                    continue;
                }
            };
            if let Some(hook) = manifest.last_hook.as_ref() {
                accepted_events.extend(hook.activity_event.clone());
                accepted_events.extend(hook.event.clone());
            }
            let entry = SessionEntry::from_manifest(manifest);
            rebuilt.insert(entry.session.clone(), entry);
        }
        self.sessions = rebuilt;
        for frame in accepted_events {
            self.apply_core_event(&frame);
        }
        self.reconcile_adopted_activity();
        let sessions: Vec<SessionId> = self.sessions.keys().cloned().collect();
        let now = now_ms();
        for session in sessions {
            self.derive(&session, now);
        }
        self.events.clear();
        self.sessions.len()
    }

    fn reconcile_adopted_activity(&mut self) {
        let now = now_ms();
        for entry in self.sessions.values_mut() {
            if let Some(activity) = entry.activity.as_mut().filter(|activity| !activity.stale) {
                reconcile_adopted(activity, &entry.lifecycle, now);
            }
        }
    }

    pub fn refresh_health(&mut self) {
        for entry in self.sessions.values_mut() {
            entry.refresh_health();
            if entry.health == Health::Stopped && entry.lifecycle.is_running() {
                entry.lifecycle = SessionLifecycle::Lost;
                entry.updated_at_ms = now_ms();
            }
        }
    }

    pub fn apply_core_snapshot(&mut self, entries: &[Value]) -> Vec<Projection> {
        self.events.extend(self.program_feeds.catch_up(entries));
        self.apply_core_rows(entries, CoreRows::StreamStart)
    }

    pub fn apply_core_poll(&mut self, entries: &[Value]) -> Vec<Projection> {
        self.apply_core_rows(entries, CoreRows::PolledBesideTheStream)
    }

    pub fn apply_core_session(&mut self, entry: &Value) -> Vec<Projection> {
        self.apply_core_rows(std::slice::from_ref(entry), CoreRows::Streamed)
    }

    pub fn apply_program_news(&mut self, frame: &Value) {
        self.events.extend(self.program_feeds.apply(frame));
    }

    pub fn forget_core_session(&mut self, session: &SessionId) -> bool {
        self.program_feeds.forget(session);
        self.push_turn_signal(session, TurnInput::Vanished, now_ms(), 0);
        self.sessions.remove(session).is_some()
    }

    pub fn apply_ports(&mut self, frame: &Value) {
        let session = frame["session"]
            .as_str()
            .and_then(|id| SessionId::parse(id).ok());
        let ports = serde_json::from_value::<TerminalPorts>(frame["ports"].clone());
        if let (Some(session), Ok(ports)) = (session, ports) {
            self.show_ports(session, ports);
        }
    }

    fn show_ports(&mut self, session: SessionId, ports: TerminalPorts) {
        if self.ports.get(&session) == Some(&ports) {
            return;
        }
        self.events.push(StateEvent::new(
            &session,
            EventData::TerminalPortsChanged(ports.clone()),
        ));
        if ports.status == UNSUPPORTED {
            self.ports.remove(&session);
        } else {
            self.ports.insert(session, ports);
        }
    }

    pub fn apply_ports_snapshot(&mut self, frames: &[Value]) {
        let ended: Vec<SessionId> = self
            .ports
            .iter()
            .filter(|(session, _)| {
                !frames
                    .iter()
                    .any(|frame| frame["session"].as_str() == Some(session.to_string().as_str()))
            })
            .map(|(session, _)| session.clone())
            .collect();
        for session in ended {
            let had_ports = self
                .ports
                .remove(&session)
                .is_some_and(|ports| !ports.ports.is_empty());
            if had_ports {
                let unsupported = TerminalPorts {
                    status: UNSUPPORTED.to_string(),
                    ..TerminalPorts::default()
                };
                self.show_ports(session, unsupported);
            }
        }
        for frame in frames {
            self.apply_ports(frame);
        }
    }

    fn apply_core_rows(&mut self, entries: &[Value], source: CoreRows) -> Vec<Projection> {
        let mut seen = BTreeSet::new();
        let mut discovered = BTreeSet::new();
        let mut recovered: BTreeMap<SessionId, Vec<Projection>> = BTreeMap::new();
        let mut foreground_moved = BTreeSet::new();
        let mut program_status_moved = BTreeSet::new();
        for raw in entries {
            let Some(session) = raw["session"]
                .as_str()
                .and_then(|id| SessionId::parse(id).ok())
            else {
                continue;
            };
            seen.insert(session.clone());
            if let Some(held) = self.sessions.get(&session)
                && raw["generation"].as_u64().is_some_and(|generation| {
                    generation < held.generation.get()
                        || (source.may_overtake_streamed_events()
                            && generation > held.generation.get())
                })
            {
                continue;
            }
            if self
                .sessions
                .get(&session)
                .is_some_and(|held| held.was_read_after(raw))
            {
                recovered.insert(session, self.recover_missed_events(raw, source));
                continue;
            }
            let held = self.sessions.remove(&session);
            let held_generation = held.as_ref().map(|entry| entry.generation);
            if held.is_none() {
                discovered.insert(session.clone());
            }
            let foreground_before = held.as_ref().and_then(|entry| entry.foreground_runtime);
            let declared_before = held
                .as_ref()
                .and_then(|entry| entry.declared_status.clone());
            let capable_before = held
                .as_ref()
                .is_some_and(|entry| entry.program_status_capable);
            let reported_before = held
                .as_ref()
                .is_some_and(|entry| entry.program_status_reported);
            let pane_facts_before = held
                .as_ref()
                .map(|entry| entry.pane_facts.clone())
                .unwrap_or_default();
            let facts_before = held.as_ref().map(|entry| entry.terminal.clone());
            let (facts_after, lifecycle) = TerminalFacts::from_core_row(raw, facts_before.as_ref());
            if held.is_some() || source == CoreRows::Streamed || self.knows_the_running_sessions {
                self.events.extend(launch_event(
                    &session,
                    held.as_ref(),
                    raw,
                    lifecycle.as_ref(),
                ));
            }
            if let Some(before) = &facts_before {
                self.events.extend(terminal_events(
                    &session,
                    before,
                    &facts_after,
                    lifecycle.as_ref(),
                ));
            }
            let title_moved = facts_after.title
                != facts_before
                    .as_ref()
                    .and_then(|before| before.title.clone());
            let mut entry = merge_core_row(session.clone(), raw, held);
            entry.terminal = facts_after;
            if source.lists_every_session() && facts_before.is_none() {
                entry.read_order = 0;
            }
            if facts_before.is_some() {
                if entry.pane_facts.foreground != pane_facts_before.foreground {
                    entry.terminal.foreground_changes += 1;
                    self.events.push(StateEvent::new(
                        &session,
                        EventData::TerminalForegroundChanged(TerminalForeground {
                            generation: entry.terminal.foreground_changes,
                            foreground: entry.pane_facts.foreground.clone(),
                            ancestors: entry.terminal.signals.ancestors.clone(),
                        }),
                    ));
                }
                if entry.declared_status != declared_before
                    || entry.program_status_capable != capable_before
                    || entry.program_status_reported != reported_before
                {
                    self.events.push(StateEvent::new(
                        &session,
                        EventData::TerminalProgramStatusChanged(TerminalProgramStatus {
                            declared_status: entry.declared_status.clone(),
                            program_status_capable: entry.program_status_capable,
                            program_status_reported: entry.program_status_reported,
                        }),
                    ));
                }
            }
            if entry.declared_status != declared_before
                || entry.program_status_capable != capable_before
                || entry.program_status_reported != reported_before
                || pane_facts_before != entry.pane_facts
                || (title_moved && entry.pane_facts.title_owner.is_none())
            {
                program_status_moved.insert(session.clone());
            }
            entry.refresh_health();
            let missed_turn = held_generation == Some(entry.generation)
                && entry.missed_a_declared_turn(declared_before.as_ref());
            self.sessions.insert(entry.session.clone(), entry);
            if missed_turn {
                self.count_missed_turn(&session);
            }
            recovered.insert(session.clone(), self.recover_missed_events(raw, source));
            let foreground_after = self
                .sessions
                .get(&session)
                .and_then(|entry| entry.foreground_runtime);
            if foreground_after != foreground_before {
                foreground_moved.insert(session.clone());
            }
        }
        if source.lists_every_session() {
            self.sessions.retain(|session, _| seen.contains(session));
            self.knows_the_running_sessions = true;
        }
        self.reconcile_adopted_activity();
        let now = now_ms();
        let mut announced = Vec::new();
        for session in seen {
            let mut recoveries = recovered.remove(&session).unwrap_or_default();
            let latest = recoveries.pop();
            announced.extend(
                recoveries
                    .into_iter()
                    .flat_map(Projection::with_its_notification_ahead_of_its_hook_event),
            );
            let Some(mut projection) = self.derive(&session, now) else {
                continue;
            };
            if let Some(latest) = latest {
                projection.changed = true;
                projection.notification = projection.notification.or(latest.notification);
                projection.hook_event = latest.hook_event;
            }
            if projection.hook_event.is_some()
                || (projection.changed && !discovered.contains(&session))
                || projection.notification.is_some()
                || foreground_moved.contains(&session)
                || program_status_moved.contains(&session)
            {
                announced.extend(projection.with_its_notification_ahead_of_its_hook_event());
            }
        }
        announced
    }

    fn recover_missed_events(&mut self, raw: &Value, source: CoreRows) -> Vec<Projection> {
        if !source.stands_in_for_missed_events() {
            return Vec::new();
        }
        ["activity_event", "event"]
            .into_iter()
            .filter_map(|field| self.apply_core_event(&raw["last_hook"][field]))
            .collect()
    }

    fn count_missed_turn(&mut self, session: &SessionId) {
        if let Some(entry) = self.sessions.get_mut(session) {
            entry.state_seq += 2;
        }
        let now = now_ms();
        self.push_turn_signal(session, TurnInput::Working, now, 0);
        self.push_turn_signal(session, TurnInput::Settled, now, 0);
    }

    pub fn sweep(&mut self) -> Vec<Projection> {
        let sessions: Vec<SessionId> = self.sessions.keys().cloned().collect();
        let now = now_ms();
        sessions
            .into_iter()
            .filter_map(|session| {
                let projection = self.derive(&session, now)?;
                (projection.changed || projection.notification.is_some()).then_some(projection)
            })
            .collect()
    }

    pub fn apply_core_event(&mut self, frame: &Value) -> Option<Projection> {
        let event = AgentEvent::from_params(frame).ok()?;
        let entry = self.sessions.get_mut(&event.session)?;
        let revision = frame["revision"].as_u64().unwrap_or(0);
        if (revision > 0 && revision <= entry.hook_revision)
            || (revision == 0 && entry.hook_revision > 0)
        {
            return None;
        }
        if let Some(requested) = event.generation
            && requested != entry.generation
        {
            log::debug!(
                "paneflow-serve: event for {} names generation {requested}, the session is at {}",
                event.session,
                entry.generation
            );
            return None;
        }
        entry.hook_revision = revision;
        let now_ms = frame["received_at_ms"].as_u64().unwrap_or_else(now_ms);
        match apply_event(entry.activity.as_ref(), &event, now_ms) {
            AgentDecision::Stale(reason) => {
                log::debug!(
                    "paneflow-serve: refused an event for {}: {reason}",
                    event.session
                );
                return None;
            }
            AgentDecision::Clear => entry.activity = None,
            AgentDecision::Update(summary) => entry.activity = Some(*summary),
        }
        entry.declared_activity = false;
        entry.updated_at_ms = now_ms;
        let hook_input = match event.kind {
            AgentEventKind::PromptSubmit => Some(TurnInput::Prompt),
            AgentEventKind::Stop => Some(TurnInput::Stop),
            AgentEventKind::Exit | AgentEventKind::SessionEnd => Some(TurnInput::Ended),
            _ => None,
        };
        if let Some(input) = hook_input {
            self.push_turn_signal(&event.session, input, now_ms, revision);
        }
        let mut projection = self.derive(&event.session, now_ms)?;
        projection.changed = true;
        projection.hook_event = Some(frame.clone());
        Some(projection)
    }

    fn derive(&mut self, session: &SessionId, now_ms: u64) -> Option<Projection> {
        let entry = self.sessions.get_mut(session)?;
        let crashed_run_released = entry.release_crashed_run();
        let (status, source) = entry.declared_verdict();
        let ending = entry.reported_ending();
        let notice = notice_between(entry.status, status).or(ending);
        let declared = entry.agent_declaration();
        let outcome = match declared {
            Some(declared) => declared_outcome(declared, entry.outcome.as_deref()),
            None => entry.outcome.clone(),
        };
        let outcome_changed = entry.outcome != outcome;
        let declared_row_changed = entry.reconcile_declared_activity(source, now_ms);
        let state = status.agent_state();
        let settled = !declared_row_changed
            && !crashed_run_released
            && entry.status == status
            && entry.activity_source == source
            && entry.outcome == outcome
            && entry
                .activity
                .as_ref()
                .is_none_or(|summary| summary.state == state.wire_str());
        let turn_input = (entry.status != status)
            .then(|| turn_input_between(entry.status, status))
            .flatten();
        if entry.status != status {
            self.events.push(entry.advance_to(status));
        }
        entry.status = status;
        entry.activity_source = source;
        entry.outcome.clone_from(&outcome);
        if let Some(summary) = entry.activity.as_mut() {
            let previous = AgentState::parse(&summary.state);
            summary.waiting_since_ms = next_waiting_since(
                previous
                    .as_ref()
                    .map(|held| (held, summary.waiting_since_ms)),
                &state,
                now_ms,
            );
            summary.state = state.wire_str().to_string();
            summary.source = source_wire(source).to_string();
            if !settled {
                summary.updated_at_ms = now_ms;
            }
        }
        if !settled {
            entry.updated_at_ms = now_ms;
        }
        let body = notice.map(|notice| {
            entry
                .declared_message_for(notice)
                .unwrap_or_else(|| notice_wording(notice).to_string())
        });
        let notification = notice
            .and_then(|notice| notification_for(notice, &entry.runtime_label(), body.as_deref()));
        if outcome_changed && let Some(outcome) = outcome.as_deref() {
            self.log.record(session, entry.generation, outcome, now_ms);
        }
        let projection = Projection {
            session: entry.row(),
            hook_event: None,
            notification,
            changed: !settled,
        };
        if let Some(input) = turn_input {
            self.push_turn_signal(session, input, now_ms, 0);
        }
        Some(projection)
    }
}

const MAX_PENDING_TURN_SIGNALS: usize = 4096;

fn turn_input_between(before: Status, after: Status) -> Option<TurnInput> {
    match after {
        Status::Busy => Some(TurnInput::Working),
        Status::Attention => Some(TurnInput::Blocked),
        Status::Idle | Status::Errored => before.in_turn().then_some(TurnInput::Settled),
    }
}

fn source_wire(source: ActivitySource) -> &'static str {
    match source {
        ActivitySource::Declared => "terminal",
        ActivitySource::None => "hook",
    }
}

const MAX_FAILURE_REASON_BYTES: usize = 128;

fn failure_reason_text(raw: &str) -> String {
    let mut end = raw.len().min(MAX_FAILURE_REASON_BYTES);
    while !raw.is_char_boundary(end) {
        end -= 1;
    }
    raw[..end].to_string()
}

fn foreground_runtime_id(observation: Option<&RuntimeObservation>) -> Option<&'static str> {
    observation
        .and_then(RuntimeObservation::runtime)
        .map(|runtime| runtime.id)
}

fn read_order_of(raw: &Value) -> Option<u64> {
    raw["read_order"].as_u64()
}

fn merge_core_row(session: SessionId, raw: &Value, held: Option<SessionEntry>) -> SessionEntry {
    let generation =
        serde_json::from_value(raw["generation"].clone()).unwrap_or(SessionGeneration::FIRST);
    let lifecycle =
        serde_json::from_value(raw["lifecycle"].clone()).unwrap_or(SessionLifecycle::Lost);
    let workspace = raw["workspace"]
        .as_str()
        .and_then(|id| WorkspaceId::parse(id).ok());
    let same_generation = held
        .as_ref()
        .filter(|entry| entry.generation == generation)
        .is_some();
    let unsettled_launch = unsettled_launch(&lifecycle);
    let held_activity = same_generation
        .then(|| held.as_ref().and_then(|entry| entry.activity.clone()))
        .flatten();
    let declared_activity =
        held_activity.is_some() && held.as_ref().is_some_and(|entry| entry.declared_activity);
    let process = serde_json::from_value(raw["process"].clone())
        .ok()
        .or_else(|| held.as_ref().and_then(|entry| entry.process));
    let declared = raw["last_hook"]["tool"]
        .as_str()
        .map(|tool| declared_agent(tool, now_ms()));
    let current_observation: Option<RuntimeObservation> =
        serde_json::from_value(raw["observed_runtime"].clone())
            .ok()
            .flatten();
    let on_another_host = raw["on_another_host"]
        .as_bool()
        .unwrap_or_else(|| held.as_ref().is_some_and(|entry| entry.on_another_host));
    let remote_foreground = on_another_host
        .then(|| raw["remote_foreground_runtime_id"].as_str())
        .flatten()
        .and_then(runtime_by_id);
    let mut entry = SessionEntry {
        read_order: read_order_of(raw)
            .or_else(|| held.as_ref().map(|entry| entry.read_order))
            .unwrap_or(0),
        hook_revision: held
            .as_ref()
            .filter(|entry| entry.generation == generation)
            .map_or(0, |entry| entry.hook_revision),
        session,
        generation,
        workspace,
        title: raw["title"].as_str().map(str::to_owned),
        cwd: raw["cwd"].as_str().map(str::to_owned),
        lifecycle,
        unsettled_launch,
        process,
        drawn: raw["drawn"].as_bool().unwrap_or(false),
        on_another_host,
        core_protocol: raw["host_protocol_version"]
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .or_else(|| held.as_ref().map(|entry| entry.core_protocol))
            .unwrap_or(0),
        core_build_id: raw["host_build_id"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| held.as_ref().map(|entry| entry.core_build_id.clone()))
            .unwrap_or_default(),
        activity: held_activity
            .or(declared)
            .or_else(|| serde_json::from_value::<AgentSummary>(raw["agent"].clone()).ok()),
        declared_activity,
        activity_source: ActivitySource::None,
        status: Status::Idle,
        outcome: None,
        health: Health::NonResumable,
        declared_status: serde_json::from_value(raw["declared_status"].clone())
            .ok()
            .flatten(),
        program_status_capable: raw["program_status_capable"].as_bool().unwrap_or(false),
        program_status_reported: raw["program_status_reported"].as_bool().unwrap_or(false),
        pane_facts: serde_json::from_value(raw["facts"].clone()).unwrap_or_default(),
        foreground_runtime: foreground_runtime_id(current_observation.as_ref())
            .or_else(|| remote_foreground.map(|runtime| runtime.id)),
        observed_runtime: current_observation.or_else(|| {
            held.as_ref()
                .and_then(|entry| entry.observed_runtime.clone())
        }),
        account_env: serde_json::from_value(raw["account_env"].clone())
            .ok()
            .filter(|env: &BTreeMap<String, String>| !env.is_empty())
            .or_else(|| held.as_ref().map(|entry| entry.account_env.clone()))
            .unwrap_or_default(),
        state_seq: held.as_ref().map_or(0, |entry| entry.state_seq),
        updated_at_ms: now_ms(),
        terminal: TerminalFacts::from_core_row(raw, held.as_ref().map(|entry| &entry.terminal)).0,
        notified: ReportedEndings::default(),
    };
    match held.filter(|_| same_generation) {
        Some(held) => {
            entry.activity_source = held.activity_source;
            entry.status = held.status;
            entry.outcome = held.outcome;
            entry.notified = held.notified;
        }
        None => {
            entry.notified = ReportedEndings::of(entry.declared_status.as_ref());
            entry.adopt_declared_verdict();
        }
    }
    entry
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TERMINAL_CWD_CHANGED: &str = "terminal.cwd_changed";
    const TERMINAL_TITLE_CHANGED: &str = "terminal.title_changed";
    const TERMINAL_BELL: &str = "terminal.bell";
    const TERMINAL_EXITED: &str = "terminal.exited";
    const TERMINAL_STARTED: &str = "terminal.started";
    const TERMINAL_RESTARTED: &str = "terminal.restarted";
    const TERMINAL_PROGRAM_STATUS_CHANGED: &str = "terminal.program_status_changed";
    const AGENT_STATE_CHANGED: &str = "agent.state_changed";

    fn title(session: &SessionId, title: &str) -> StateEvent {
        let title = title.to_string();
        StateEvent::new(
            session,
            EventData::TerminalTitleChanged(TerminalTitle { title, owner: None }),
        )
    }

    fn bell(session: &SessionId, bell_at_ms: u64) -> StateEvent {
        StateEvent::new(
            session,
            EventData::TerminalBell(TerminalBellRung { bell_at_ms }),
        )
    }
    use crate::notifications::{KIND_ERRORED, KIND_FINISHED, KIND_NEEDS_INPUT};
    use paneflow_config::schema::HostInstanceToken;
    use paneflow_host::manifest::{
        HookRecord, MANIFEST_SCHEMA_VERSION, SessionLaunch, write_manifest,
    };

    const CLAUDE: &str = "com.anthropic.claude-code";
    const LAUNCHED_AT: u64 = 1_000;

    fn observation(id: &str, pid: u32, started_at: u64) -> RuntimeObservation {
        RuntimeObservation {
            id: id.to_string(),
            pid,
            pid_started_at: Some(started_at),
            process_group: pid,
            process_name: "agent".to_string(),
            argv: None,
        }
    }

    fn manifest(session: SessionId, last_hook: Option<HookRecord>) -> SessionManifest {
        SessionManifest {
            schema: MANIFEST_SCHEMA_VERSION,
            session,
            workspace: None,
            generation: SessionGeneration::FIRST,
            host_instance: HostInstanceToken::new(),
            cwd: "/work".to_string(),
            launch: SessionLaunch {
                shell: "/bin/sh".to_string(),
                args: Vec::new(),
                env: Default::default(),
                unset_env: Vec::new(),
                cols: 80,
                rows: 24,
                drawn: false,
                host: None,
                profile: Default::default(),
            },
            lifecycle: SessionLifecycle::Running,
            process: None,
            process_session: None,
            name: None,
            title: None,
            current_cwd: None,
            folder_there: None,
            last_hook,
            hook_revision: 0,
            generation_started_at_ms: Some(LAUNCHED_AT),
            declared_status: None,
            program_status_capable: false,
            program_status_reported: false,
            facts: Default::default(),
            runtime: None,
            final_output: None,
            program_resume: Default::default(),
            host_protocol_version: paneflow_host::HOST_PROTOCOL_VERSION,
            host_build_id: "test-build".to_string(),
            created_at_ms: 1,
            updated_at_ms: 2,
        }
    }

    fn hook(name: &str, generation: SessionGeneration) -> HookRecord {
        HookRecord {
            event: None,
            activity_event: None,
            hook_event_name: name.to_string(),
            tool: "claude".to_string(),
            tool_name: None,
            pid: Some(42),
            runtime_generation: generation,
            provider_session_id: None,
            transcript_path: None,
            emitted_at_ms: Some(LAUNCHED_AT),
            received_at_ms: LAUNCHED_AT,
        }
    }

    fn frame(session: &SessionId, kind: &str, hook_event_name: &str, payload: Value) -> Value {
        let mut hook_payload = json!({"hook_event_name": hook_event_name});
        if let (Some(map), Some(extra)) = (hook_payload.as_object_mut(), payload.as_object()) {
            for (key, value) in extra {
                map.insert(key.clone(), value.clone());
            }
        }
        json!({
            "session": session.to_string(),
            "kind": kind,
            "tool": "claude",
            "pid": 42,
            "hook_payload": hook_payload,
        })
    }

    fn frame_from_pid(session: &SessionId, kind: &str, hook_event_name: &str, pid: u32) -> Value {
        let mut frame = frame(session, kind, hook_event_name, json!({}));
        frame["pid"] = json!(pid);
        frame
    }

    fn core_row(session: &SessionId) -> Value {
        json!({
            "session": session,
            "generation": SessionGeneration::FIRST,
            "generation_started_at_ms": LAUNCHED_AT,
            "live": true,
            "lifecycle": SessionLifecycle::Running,
            "host_protocol_version": paneflow_host::HOST_PROTOCOL_VERSION,
            "host_build_id": "test-build",
        })
    }

    fn agent_row(session: &SessionId) -> Value {
        let mut row = core_row(session);
        row["observed_runtime"] = serde_json::to_value(observation(CLAUDE, 10, 5)).unwrap();
        row
    }

    fn declared(state: &str, message: &str) -> Value {
        json!({
            "state": state,
            "kind": "permission",
            "app": "claude",
            "message": message,
            "finished": u64::from(state == "done"),
            "errors": u64::from(state == "error"),
        })
    }

    fn with_declared(mut raw: Value, state: &str, message: &str) -> Value {
        raw["declared_status"] = declared(state, message);
        raw
    }

    fn exited(mut row: Value) -> Value {
        row["live"] = json!(false);
        row["lifecycle"] = json!(SessionLifecycle::Exited {
            code: 0,
            signal: None,
        });
        row
    }

    fn running_state(home: &Path, session: &SessionId) -> WorkerState {
        write_manifest(home, &manifest(session.clone(), None)).unwrap();
        let mut state = WorkerState::new(home);
        state.rebuild_from_home(home);
        state
    }

    fn notifications(projections: &[Projection]) -> Vec<&'static str> {
        projections
            .iter()
            .filter_map(|projection| projection.notification.as_ref())
            .map(|notification| notification.kind)
            .collect()
    }

    #[test]
    fn the_program_status_capability_is_serialized_from_the_manifest_and_the_core_row() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut record = manifest(session.clone(), None);
        record.program_status_capable = true;
        write_manifest(home.path(), &record).unwrap();
        let mut state = WorkerState::new(home.path());
        state.rebuild_from_home(home.path());
        assert_eq!(json!(state.snapshot())[0]["program_status_capable"], true);

        let older_core = json!({
            "session": session,
            "generation": 1,
            "lifecycle": SessionLifecycle::Running,
        });
        let announced = state.apply_core_snapshot(std::slice::from_ref(&older_core));
        assert_eq!(
            json!(state.snapshot())[0]["program_status_capable"],
            false,
            "a host row without the field reads as not capable"
        );
        assert_eq!(
            announced
                .iter()
                .map(|projection| json!(projection.session)["program_status_capable"].clone())
                .collect::<Vec<_>>(),
            [json!(false)],
            "losing the capability alone reaches the desktop"
        );

        let mut capable_core = older_core;
        capable_core["program_status_capable"] = json!(true);
        let announced = state.apply_core_snapshot(std::slice::from_ref(&capable_core));
        assert_eq!(json!(state.snapshot())[0]["program_status_capable"], true);
        assert_eq!(
            announced
                .iter()
                .map(|projection| json!(projection.session)["program_status_capable"].clone())
                .collect::<Vec<_>>(),
            [json!(true)],
            "an answered query without any record reaches the desktop"
        );

        assert!(
            state.apply_core_snapshot(&[capable_core]).is_empty(),
            "an unchanged capability is not announced again"
        );
    }

    #[test]
    fn one_flush_sends_only_the_newest_title_of_a_session_but_every_bell() {
        let first = SessionId::new();
        let other = SessionId::new();
        let kept = newest_of_each_kind(vec![
            title(&first, "old"),
            bell(&first, 1),
            title(&other, "other"),
            title(&first, "new"),
            bell(&first, 2),
        ]);
        let titles: Vec<(&SessionId, Value)> = kept
            .iter()
            .filter(|event| event.kind() == TERMINAL_TITLE_CHANGED)
            .map(|event| (&event.session, event.data.fields()["title"].clone()))
            .collect();
        assert_eq!(
            titles,
            vec![(&other, json!("other")), (&first, json!("new"))]
        );
        assert_eq!(
            kept.iter()
                .filter(|event| event.kind() == TERMINAL_BELL)
                .count(),
            2
        );
    }

    #[test]
    fn ports_are_told_once_and_a_stream_that_reopens_tells_what_changed_meanwhile() {
        let home = tempfile::tempdir().unwrap();
        let [kept, ended, streamed] = [(); 3].map(|()| SessionId::new());
        let frame = |session: &SessionId, port: u16| {
            json!({"type": "ports", "session": session, "ports": {
                "status": "ok",
                "ports": [{"port": port, "address": "::1", "protocol": "tcp", "first_seen_at_ms": 1}],
                "processes": [],
            }})
        };
        let mut state = WorkerState::new(home.path());
        for session in [&kept, &ended, &streamed, &kept] {
            state.apply_ports(&frame(session, 80));
        }
        assert_eq!(state.drain_events().len(), 3);

        let left_to_the_stream = json!({"session": streamed});
        state.apply_ports_snapshot(&[frame(&kept, 80), left_to_the_stream]);
        let told: Vec<(SessionId, Value)> = state
            .drain_events()
            .into_iter()
            .map(|event| (event.session, Value::Object(event.data.fields())))
            .collect();
        let unsupported = json!({"status": "unsupported", "ports": [], "processes": []});
        assert_eq!(told, [(ended, unsupported)]);

        state.apply_ports_snapshot(&[frame(&kept, 81), frame(&streamed, 80)]);
        let told: Vec<SessionId> = state
            .drain_events()
            .into_iter()
            .map(|event| event.session)
            .collect();
        assert_eq!(told, [kept]);
    }

    #[test]
    fn a_declared_turn_runs_busy_and_its_done_notifies_finished_once() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[agent_row(&session)]);
        assert_eq!(state.get(&session).unwrap().status(), "idle");
        assert_eq!(
            state.get(&session).unwrap().activity_source,
            ActivitySource::None
        );

        let projections =
            state.apply_core_session(&with_declared(agent_row(&session), "working", ""));
        let entry = state.get(&session).unwrap();
        assert_eq!(entry.status(), "busy");
        assert_eq!(entry.activity_source, ActivitySource::Declared);
        assert_eq!(entry.to_value()["activity_source"], "declared");
        let activity = entry.activity.as_ref().expect("the agent gets a row");
        assert_eq!(activity.tool, "claude");
        assert_eq!(activity.state, "thinking");
        assert_eq!(activity.source, "terminal");
        assert!(notifications(&projections).is_empty());

        let projections =
            state.apply_core_session(&with_declared(agent_row(&session), "done", "All set"));
        let entry = state.get(&session).unwrap();
        assert_eq!(entry.status(), "idle");
        assert_eq!(entry.outcome.as_deref(), Some(OUTCOME_COMPLETED));
        assert_eq!(notifications(&projections), [KIND_FINISHED]);
        let notification = projections
            .iter()
            .find_map(|projection| projection.notification.as_ref())
            .unwrap();
        assert_eq!(notification.runtime_label, "Claude Code");
        assert_eq!(notification.body.as_deref(), Some("All set"));
        assert!(
            state
                .activity_log()
                .to_values(1)
                .first()
                .is_some_and(|entry| entry["outcome"] == OUTCOME_COMPLETED)
        );

        let projections =
            state.apply_core_session(&with_declared(agent_row(&session), "done", "All set"));
        assert!(
            notifications(&projections).is_empty(),
            "a held done is quiet"
        );
    }

    fn with_endings(raw: Value, state: &str, message: &str, finished: u64) -> Value {
        let mut raw = with_declared(raw, state, message);
        raw["declared_status"]["finished"] = json!(finished);
        raw
    }

    #[test]
    fn a_done_reported_again_after_a_blocker_is_one_more_counted_ending() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[agent_row(&session)]);
        state.apply_core_session(&with_endings(agent_row(&session), "working", "", 0));
        let finished = state.apply_core_session(&with_endings(agent_row(&session), "done", "", 1));
        assert_eq!(notifications(&finished), [KIND_FINISHED]);

        let blocked =
            state.apply_core_session(&with_endings(agent_row(&session), "blocked", "Run?", 1));
        assert_eq!(notifications(&blocked), [KIND_NEEDS_INPUT]);
        assert_eq!(state.get(&session).unwrap().status(), "attention");

        let held =
            state.apply_core_session(&with_endings(agent_row(&session), "blocked", "Run?", 1));
        assert!(notifications(&held).is_empty(), "a held blocker is quiet");

        let settled = state.apply_core_session(&with_endings(agent_row(&session), "done", "", 2));
        assert_eq!(notifications(&settled), [KIND_FINISHED]);
        let quiet = state.apply_core_session(&with_endings(agent_row(&session), "done", "", 2));
        assert!(
            notifications(&quiet).is_empty(),
            "the same count is not another ending"
        );
    }

    #[test]
    fn a_record_a_key_dropped_never_turns_the_next_report_into_another_ending() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[agent_row(&session)]);
        state.apply_core_session(&with_endings(agent_row(&session), "working", "", 0));
        let finished = state.apply_core_session(&with_endings(agent_row(&session), "done", "", 1));
        assert_eq!(notifications(&finished), [KIND_FINISHED]);

        let acknowledged = state.apply_core_session(&agent_row(&session));
        assert!(notifications(&acknowledged).is_empty());

        let next_turn =
            state.apply_core_session(&with_endings(agent_row(&session), "working", "", 1));
        assert!(
            notifications(&next_turn).is_empty(),
            "the count the host kept is not a new ending: {:?}",
            notifications(&next_turn)
        );
    }

    #[test]
    fn endings_reported_before_an_agent_is_identified_never_notify_for_it() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[core_row(&session)]);
        let plain = state.apply_core_session(&with_endings(core_row(&session), "done", "", 3));
        assert!(notifications(&plain).is_empty());

        let identified =
            state.apply_core_session(&with_endings(agent_row(&session), "working", "", 3));
        assert!(
            notifications(&identified).is_empty(),
            "a program's endings before the agent are not the agent's: {:?}",
            notifications(&identified)
        );
    }

    #[test]
    fn a_turn_ended_before_the_scan_saw_it_never_borrows_the_next_record_message() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[with_endings(agent_row(&session), "working", "", 0)]);

        let projections = state.apply_core_session(&with_endings(
            agent_row(&session),
            "working",
            "Reading the next file",
            1,
        ));

        let notification = projections
            .iter()
            .find_map(|projection| projection.notification.as_ref())
            .expect("the counted ending notifies");
        assert_eq!(notification.kind, KIND_FINISHED);
        assert_eq!(notification.body.as_deref(), Some("Done"));
    }

    #[test]
    fn an_agent_that_declares_error_is_errored_and_failed_until_the_record_goes() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[with_declared(agent_row(&session), "working", "")]);

        let projections = state.apply_core_session(&with_declared(
            agent_row(&session),
            "error",
            "2 tests failed",
        ));
        let entry = state.get(&session).unwrap();
        assert_eq!(entry.status(), "errored");
        assert_eq!(entry.to_value()["activity"]["state"], "errored");
        assert_eq!(entry.outcome.as_deref(), Some("failed:2 tests failed"));
        assert_eq!(notifications(&projections), [KIND_ERRORED]);

        state.apply_core_session(&agent_row(&session));
        let entry = state.get(&session).unwrap();
        assert_eq!(entry.status(), "idle");
        assert_eq!(entry.activity_source, ActivitySource::None);
        assert_eq!(
            entry.outcome.as_deref(),
            Some("failed:2 tests failed"),
            "the last outcome stays readable once the record goes"
        );
    }

    #[test]
    fn a_program_without_an_agent_keeps_its_declared_status_but_never_moves_the_row() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[core_row(&session)]);

        for declared_state in ["working", "blocked", "error", "done"] {
            let projections = state.apply_core_session(&with_declared(
                core_row(&session),
                declared_state,
                "Apply the plan?",
            ));
            let entry = state.get(&session).unwrap();
            assert!(entry.runtime().is_none());
            assert_eq!(
                entry.status(),
                "idle",
                "{declared_state}: a program is not an agent"
            );
            assert_eq!(entry.to_value()["activity"], Value::Null);
            assert_eq!(entry.to_value()["declared_status"]["state"], declared_state);
            assert!(
                projections.iter().any(
                    |projection| json!(projection.session)["declared_status"]["state"]
                        == declared_state
                ),
                "a declared change is announced even when the status does not move"
            );
            assert!(
                notifications(&projections).is_empty(),
                "serve never notifies for a program, the desktop does"
            );
        }

        let projections = state.apply_core_session(&core_row(&session));
        assert_eq!(
            state.get(&session).unwrap().to_value()["declared_status"],
            Value::Null
        );
        assert!(!projections.is_empty(), "a removed record is announced too");
    }

    #[test]
    fn pane_facts_are_relayed_whole_and_each_change_is_announced() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[core_row(&session)]);
        let facts = json!({
            "title_owner": {"pid": 4242, "name": "claude"},
            "foreground": {"pid": 4243, "name": "node", "argv0": "node", "cwd": "/repo"},
            "program_records": [
                {"id": "build", "state": "blocked", "kind": "question", "msg": "compiling",
                 "updated_at_ms": 1_797_000_000_001_u64, "owner_pid": 4242},
            ],
        });
        let mut row = core_row(&session);
        row["facts"] = facts.clone();

        let announced = state.apply_core_session(&row);

        assert_eq!(state.get(&session).unwrap().to_value()["facts"], facts);
        assert_eq!(
            announced
                .iter()
                .map(|projection| json!(projection.session)["facts"].clone())
                .collect::<Vec<_>>(),
            vec![facts.clone()],
            "new facts reach the desktop without any agent"
        );
        assert!(
            state.apply_core_session(&row).is_empty(),
            "unchanged facts are not announced again"
        );
        row["facts"]["foreground"]["cwd"] = json!("/elsewhere");
        assert_eq!(
            state.apply_core_session(&row).len(),
            1,
            "a cwd change is announced"
        );
    }

    #[test]
    fn a_title_no_process_owns_is_announced_at_its_first_sight_and_at_each_change() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        let mut row = core_row(&session);
        let mut announced = |title: &str, facts: Value| {
            row["title"] = json!(title);
            row["facts"] = facts;
            state
                .apply_core_session(&row)
                .iter()
                .map(|projection| json!(projection.session)["title"].clone())
                .collect::<Vec<_>>()
        };

        assert_eq!(announced("Roster of 3", json!({})), [json!("Roster of 3")]);
        assert_eq!(announced("Roster of 4", json!({})), [json!("Roster of 4")]);
        assert!(announced("Roster of 4", json!({})).is_empty());
        let owned = json!({"title_owner": {"pid": 4242, "name": "tui"}});
        assert_eq!(announced("| tui", owned.clone()).len(), 1);
        assert!(
            announced("/ tui", owned).is_empty(),
            "a program that animates its title is not announced at each step"
        );
    }

    #[test]
    fn a_hook_event_carries_metadata_but_never_moves_the_declared_state() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = running_state(home.path(), &session);

        let projection = state
            .apply_core_event(&frame(
                &session,
                "ai.prompt_submit",
                "UserPromptSubmit",
                json!({"session_id": "provider-1", "transcript_path": "/tmp/t.jsonl"}),
            ))
            .expect("the hook projects");
        assert_eq!(json!(projection.session)["status"], "idle");
        assert_eq!(json!(projection.session)["activity_source"], "none");
        assert_eq!(json!(projection.session)["runtime_id"], CLAUDE);
        let activity = state.get(&session).unwrap().activity.clone().unwrap();
        assert_eq!(activity.provider_session_id.as_deref(), Some("provider-1"));
        assert_eq!(activity.transcript_path.as_deref(), Some("/tmp/t.jsonl"));
        assert!(projection.notification.is_none());

        state.apply_core_session(&with_declared(core_row(&session), "working", ""));
        assert_eq!(
            state.get(&session).unwrap().status(),
            "busy",
            "the hook named the agent, the declaration moves it"
        );

        let projection = state
            .apply_core_event(&frame(
                &session,
                "ai.stop",
                "Stop",
                json!({"last_result": "2 files changed"}),
            ))
            .expect("the stop projects");
        assert_eq!(json!(projection.session)["status"], "busy");
        assert!(projection.notification.is_none());

        let projections = state.apply_core_session(&with_declared(core_row(&session), "done", ""));
        let notification = projections
            .iter()
            .find_map(|projection| projection.notification.as_ref())
            .expect("done notifies");
        assert_eq!(notification.kind, KIND_FINISHED);
        assert_eq!(
            notification.body.as_deref(),
            Some("Done"),
            "a hook's last result never speaks for the record"
        );
    }

    #[test]
    fn an_exited_agent_never_holds_attention_or_busy() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[with_declared(agent_row(&session), "blocked", "Apply?")]);
        assert_eq!(state.get(&session).unwrap().status(), "attention");

        let projections = state.apply_core_snapshot(&[exited(with_declared(
            agent_row(&session),
            "blocked",
            "Apply?",
        ))]);
        assert_eq!(state.get(&session).unwrap().status(), "idle");
        assert!(notifications(&projections).is_empty(), "{projections:?}");

        state.apply_core_snapshot(&[exited(with_declared(agent_row(&session), "working", ""))]);
        assert_eq!(state.get(&session).unwrap().status(), "idle");
    }

    fn crash(state: &mut WorkerState, session: &SessionId) {
        for (kind, name, payload) in [
            ("ai.exit", "Exit", json!({"exit_code": 127})),
            ("ai.session_end", "SessionEnd", json!({})),
        ] {
            state.apply_core_event(&frame(session, kind, name, payload));
        }
    }

    #[test]
    fn a_crashed_agent_that_declared_no_error_leaves_no_agent_row() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = running_state(home.path(), &session);
        state
            .apply_core_event(&frame(
                &session,
                "ai.session_start",
                "SessionStart",
                json!({}),
            ))
            .expect("the launch projects");
        assert_eq!(
            state.get(&session).unwrap().to_value()["runtime_id"],
            CLAUDE
        );

        crash(&mut state, &session);

        let entry = state.get(&session).unwrap();
        assert!(entry.runtime().is_none());
        assert_eq!(entry.to_value()["activity"], Value::Null);
        assert_eq!(entry.status(), "idle");
    }

    #[test]
    fn a_crashed_agent_keeps_its_row_only_while_its_declared_error_is_held() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = running_state(home.path(), &session);
        state.apply_core_event(&frame(
            &session,
            "ai.session_start",
            "SessionStart",
            json!({}),
        ));
        state.apply_core_session(&with_declared(core_row(&session), "error", "launcher loop"));

        crash(&mut state, &session);

        let entry = state.get(&session).unwrap();
        assert_eq!(entry.status(), "errored");
        assert_eq!(entry.to_value()["runtime_id"], CLAUDE);
        assert_eq!(entry.outcome.as_deref(), Some("failed:launcher loop"));

        let projections = state.apply_core_session(&core_row(&session));

        let entry = state.get(&session).unwrap();
        assert!(entry.runtime().is_none());
        assert_eq!(entry.to_value()["activity"], Value::Null);
        assert_eq!(entry.status(), "idle");
        assert_eq!(entry.outcome.as_deref(), Some("failed:launcher loop"));
        assert_eq!(projections.len(), 1, "the desktop learns the row is gone");
    }

    #[test]
    fn an_agent_launched_after_a_crash_keeps_its_row_once_the_error_record_goes() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = running_state(home.path(), &session);
        state.apply_core_event(&frame(
            &session,
            "ai.session_start",
            "SessionStart",
            json!({}),
        ));
        state.apply_core_session(&with_declared(core_row(&session), "error", "launcher loop"));
        crash(&mut state, &session);

        state
            .apply_core_event(&frame_from_pid(
                &session,
                "ai.session_start",
                "SessionStart",
                43,
            ))
            .expect("the relaunch projects");
        state.apply_core_session(&core_row(&session));

        assert_eq!(
            state.get(&session).unwrap().to_value()["runtime_id"],
            CLAUDE
        );
    }

    #[test]
    fn a_rebuilt_worker_restores_the_declared_state_without_replaying_its_notification() {
        let home = tempfile::tempdir().unwrap();
        let blocked = SessionId::new();
        let ended = SessionId::new();
        for (session, state, lifecycle) in [
            (&blocked, "blocked", SessionLifecycle::Running),
            (&ended, "working", SessionLifecycle::Lost),
        ] {
            let mut held = manifest(
                session.clone(),
                Some(hook("Stop", SessionGeneration::FIRST)),
            );
            held.lifecycle = lifecycle;
            held.declared_status = serde_json::from_value(declared(state, "Apply?")).ok();
            write_manifest(home.path(), &held).unwrap();
        }

        let mut restarted = WorkerState::new(home.path());
        restarted.rebuild_from_home(home.path());

        assert_eq!(restarted.get(&blocked).unwrap().status(), "attention");
        assert_ne!(restarted.get(&ended).unwrap().status(), "busy");
        let snapshot = restarted.snapshot();
        assert!(
            snapshot
                .iter()
                .any(|row| json!(row)["declared_status"]["state"] == "blocked"),
            "a worker rebuilt from the manifests serves the held status"
        );
        let projections = restarted.apply_core_snapshot(&[with_declared(
            agent_row(&blocked),
            "blocked",
            "Apply?",
        )]);
        assert!(
            notifications(&projections).is_empty(),
            "a status held before the restart is not announced again"
        );
    }

    #[test]
    fn a_session_discovered_mid_turn_takes_its_state_without_a_notification() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());

        let projections =
            state.apply_core_snapshot(&[with_declared(agent_row(&session), "blocked", "Apply?")]);

        assert_eq!(state.get(&session).unwrap().status(), "attention");
        assert!(notifications(&projections).is_empty());
    }

    #[test]
    fn a_declared_activity_ends_when_the_agent_stops_declaring() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[with_declared(agent_row(&session), "working", "")]);
        assert!(state.get(&session).unwrap().activity.is_some());

        state.apply_core_snapshot(&[agent_row(&session)]);

        assert!(state.get(&session).unwrap().activity.is_none());
    }

    #[test]
    fn a_remote_foreground_runtime_projects_status_without_a_local_process_or_account() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        let mut remote = with_declared(core_row(&session), "blocked", "Apply?");
        remote["on_another_host"] = json!(true);
        remote["remote_foreground_runtime_id"] = json!(CLAUDE);
        state.apply_core_snapshot(&[remote.clone()]);

        let held = state.get(&session).unwrap();
        assert_eq!(held.status(), "attention");
        assert_eq!(held.foreground_runtime, Some(CLAUDE));
        assert_eq!(held.activity.as_ref().unwrap().pid, None);
        assert_eq!(held.activity.as_ref().unwrap().state, "waiting_for_input");
        assert!(held.usage_account().is_none());

        remote["remote_foreground_runtime_id"] = Value::Null;
        state.apply_core_snapshot(&[remote]);
        let held = state.get(&session).unwrap();
        assert_eq!(held.status(), "idle");
        assert!(held.activity.is_none());
    }

    #[test]
    fn a_declared_activity_follows_the_agent_relaunched_in_the_same_pane() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        let activity_pid = |state: &WorkerState| {
            state
                .get(&session)
                .and_then(|entry| entry.activity.as_ref())
                .and_then(|summary| summary.pid)
        };
        state.apply_core_snapshot(&[with_declared(agent_row(&session), "working", "")]);
        assert_eq!(activity_pid(&state), Some(10));

        state.apply_core_snapshot(&[with_declared(core_row(&session), "done", "")]);
        let mut relaunched = with_declared(core_row(&session), "working", "");
        relaunched["observed_runtime"] = serde_json::to_value(observation(CLAUDE, 20, 9)).unwrap();
        let projections = state.apply_core_snapshot(&[relaunched]);

        assert_eq!(
            activity_pid(&state),
            Some(20),
            "the row names the process that runs now, not the one stopped with Ctrl-C"
        );
        assert!(
            projections
                .iter()
                .any(|projection| json!(projection.session)["activity"]["pid"] == 20),
            "the new pid is announced to followers"
        );
    }

    #[test]
    fn a_hook_event_takes_over_a_declared_activity() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[with_declared(agent_row(&session), "working", "")]);
        let mut prompt = frame_from_pid(&session, "ai.prompt_submit", "UserPromptSubmit", 10);
        prompt["emitted_at_ms"] = json!(now_ms());
        state.apply_core_event(&prompt).expect("the hook projects");

        state.apply_core_snapshot(&[agent_row(&session)]);

        let entry = state.get(&session).unwrap();
        assert_eq!(entry.activity_source, ActivitySource::None);
        assert!(
            entry.activity.is_some(),
            "a hook-owned activity outlives the declaration"
        );
    }

    #[test]
    fn revisioned_host_snapshots_recover_a_lost_event_and_reject_queued_older_events() {
        let home = tempfile::tempdir().unwrap();
        let host = paneflow_host::host::SessionHost::open(
            home.path(),
            Path::new("hook-recovery"),
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        #[cfg(windows)]
        let (shell, args) = ("cmd.exe", vec!["/Q".to_string(), "/D".to_string()]);
        #[cfg(unix)]
        let (shell, args) = ("/bin/sh", Vec::new());
        let created = host
            .create(paneflow_host::host::CreateSession {
                shell: Some(shell.to_string()),
                args,
                cwd: Some(home.path().display().to_string()),
                ..Default::default()
            })
            .unwrap();
        let session = created.manifest.session;
        let snapshot = || {
            host.agent_snapshot()
                .into_iter()
                .map(|entry| serde_json::to_value(entry).unwrap())
                .collect::<Vec<_>>()
        };
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&snapshot());
        let agents = host.subscribe_agents();
        let accepted = |kind: &str, name: &str, timestamp: u64| {
            let mut raw = frame(&session, kind, name, json!({}));
            raw["runtime_generation"] = json!(1);
            raw["emitted_at_ms"] = json!(timestamp);
            host.ingest_agent_event(&AgentEvent::from_params(&raw).unwrap())
                .unwrap()
        };
        accepted("ai.prompt_submit", "UserPromptSubmit", 10);
        let first = agents.frames.try_recv().unwrap();
        state.apply_core_event(&first).unwrap();
        assert_eq!(state.get(&session).unwrap().hook_revision, 1);
        accepted("ai.notification", "PermissionRequest", 11);
        let second = agents.frames.try_recv().unwrap();

        let projections = state.apply_core_snapshot(&snapshot());
        assert_eq!(
            state.get(&session).unwrap().hook_revision,
            2,
            "the snapshot recovers the event the stream lost"
        );
        assert!(!projections.is_empty());
        assert!(state.apply_core_event(&first).is_none());
        assert!(state.apply_core_event(&second).is_none());
        assert!(state.apply_core_snapshot(&snapshot()).is_empty());

        let mut replacement = WorkerState::new(home.path());
        replacement.rebuild_from_home(home.path());
        assert_eq!(replacement.get(&session).unwrap().hook_revision, 2);
        assert_eq!(
            replacement
                .get(&session)
                .unwrap()
                .activity
                .as_ref()
                .map(|activity| activity.tool.as_str()),
            Some("claude")
        );
        host.stop(&session, None).unwrap();
    }

    #[test]
    fn an_older_generation_snapshot_cannot_roll_back_a_current_worker_row() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[
            json!({"session": session, "generation": 2, "lifecycle": "running"}),
        ]);
        state.apply_core_snapshot(&[
            json!({"session": session, "generation": 1, "lifecycle": "running"}),
        ]);
        assert_eq!(
            state.get(&session).unwrap().generation,
            SessionGeneration::FIRST.next()
        );
    }

    #[test]
    fn a_poll_that_already_shows_the_restarted_pane_keeps_the_queued_event_of_the_previous_run() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[core_row(&session)]);
        let mut restarted = core_row(&session);
        restarted["generation"] = json!(2);
        let mut goodbye = frame(&session, "ai.session_end", "SessionEnd", json!({}));
        goodbye["generation"] = json!(1);
        goodbye["revision"] = json!(1);

        state.apply_core_poll(&[restarted.clone()]);
        let announced = state
            .apply_core_event(&goodbye)
            .expect("the queued event is announced");

        assert_eq!(announced.hook_event, Some(goodbye));
        state.apply_core_session(&restarted);
        assert_eq!(
            state.get(&session).unwrap().generation,
            SessionGeneration::FIRST.next()
        );
    }

    #[test]
    fn an_unverifiable_pid_stays_non_resumable_and_a_recycled_one_is_stopped() {
        let mut entry = SessionEntry::from_manifest(manifest(SessionId::new(), None));
        assert_eq!(entry.health, Health::NonResumable);

        entry.process = Some(ProcessIdentity {
            pid: std::process::id(),
            started_at: None,
        });
        entry.refresh_health();
        assert_eq!(entry.health, Health::NonResumable);

        entry.process = Some(ProcessIdentity::capture(std::process::id()));
        entry.refresh_health();
        assert_eq!(entry.health, Health::Live);

        entry.process = Some(ProcessIdentity {
            pid: std::process::id(),
            started_at: Some(1),
        });
        entry.refresh_health();
        assert_eq!(entry.health, Health::Stopped);
    }

    #[test]
    fn a_stopped_session_is_only_named_when_its_recorded_child_is_provably_absent() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut record = manifest(session.clone(), None);
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        record.process = Some(ProcessIdentity::capture(child.id()));
        assert!(child.wait().unwrap().success());
        write_manifest(home.path(), &record).unwrap();

        let mut state = WorkerState::new(home.path());
        state.rebuild_from_home(home.path());
        state.refresh_health();
        let entry = state.get(&session).expect("rebuilt");
        assert_eq!(entry.health, Health::Stopped);
        assert!(!entry.live());
    }

    #[test]
    fn a_session_served_by_an_older_core_carries_a_restart_token() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut record = manifest(session.clone(), None);
        record.host_protocol_version = crate::protocol::REQUIRED_CORE_PROTOCOL - 1;
        write_manifest(home.path(), &record).unwrap();

        let mut state = WorkerState::new(home.path());
        state.rebuild_from_home(home.path());
        let value = state.get(&session).expect("rebuilt").to_value();
        assert_eq!(
            value["restart_recommended"]["token"],
            crate::protocol::RESTART_RECOMMENDED
        );
    }

    #[test]
    fn a_core_snapshot_adds_a_session_created_after_the_worker_started() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let process = ProcessIdentity::capture(std::process::id());
        let raw = json!({
            "session": session,
            "generation": SessionGeneration::FIRST,
            "generation_started_at_ms": LAUNCHED_AT,
            "live": true,
            "lifecycle": SessionLifecycle::Running,
            "process": process,
            "host_protocol_version": paneflow_host::HOST_PROTOCOL_VERSION,
            "host_build_id": "test-build",
            "last_hook": hook("UserPromptSubmit", SessionGeneration::FIRST),
        });
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[raw]);
        let entry = state
            .get(&session)
            .expect("the new core session is projected");
        assert_eq!(entry.health, Health::Live);
        assert_eq!(entry.status(), "idle");
        assert_eq!(entry.activity_source, ActivitySource::None);
        assert_eq!(entry.activity.as_ref().unwrap().tool, "claude");
    }

    fn adopted_row(session: &SessionId, lifecycle: SessionLifecycle, stale: bool) -> Value {
        let mut agent = declared_agent("claude", 1);
        agent.state = AgentState::Thinking.wire_str().to_string();
        agent.stale = stale;
        json!({
            "session": session,
            "generation": SessionGeneration::FIRST,
            "live": lifecycle.is_running(),
            "lifecycle": lifecycle,
            "agent": agent,
        })
    }

    fn adopted_activity(row: Value, session: &SessionId) -> (AgentSummary, &'static str) {
        let home = tempfile::tempdir().unwrap();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[row]);
        let entry = state.get(session).expect("the adopted session is kept");
        (
            entry
                .activity
                .clone()
                .expect("the adopted activity is kept"),
            entry.status(),
        )
    }

    #[test]
    fn a_snapshot_marks_busy_activity_of_an_ended_session_stale() {
        let session = SessionId::new();
        let (ended, ended_status) = adopted_activity(
            adopted_row(&session, SessionLifecycle::Lost, false),
            &session,
        );
        assert!(ended.stale);
        assert_ne!(ended_status, "busy");

        let (live, _) = adopted_activity(
            adopted_row(&session, SessionLifecycle::Running, false),
            &session,
        );
        assert!(!live.stale);
    }

    #[test]
    fn a_stale_flag_reported_by_an_older_host_is_left_unchanged() {
        let session = SessionId::new();
        for lifecycle in [SessionLifecycle::Running, SessionLifecycle::Lost] {
            let (reported, _) = adopted_activity(adopted_row(&session, lifecycle, true), &session);
            assert!(reported.stale);
        }
    }

    #[test]
    fn two_agents_of_one_tool_keep_their_own_rows_and_closing_one_pane_keeps_the_other() {
        let home = tempfile::tempdir().unwrap();
        let (first, second) = (SessionId::new(), SessionId::new());
        for session in [&first, &second] {
            write_manifest(home.path(), &manifest(session.clone(), None)).unwrap();
        }
        let mut state = WorkerState::new(home.path());
        state.rebuild_from_home(home.path());
        for (session, pid) in [(&first, 101), (&second, 102)] {
            state.apply_core_event(&frame_from_pid(
                session,
                "ai.prompt_submit",
                "UserPromptSubmit",
                pid,
            ));
        }
        state.apply_core_snapshot(&[
            with_declared(core_row(&first), "done", ""),
            with_declared(core_row(&second), "working", ""),
        ]);
        assert_eq!(state.get(&first).unwrap().status(), "idle");
        assert_eq!(state.get(&second).unwrap().status(), "busy");

        state.apply_core_snapshot(&[with_declared(core_row(&second), "working", "")]);
        assert!(state.get(&first).is_none(), "the closed pane's row is gone");
        let kept = state.get(&second).expect("the other pane's row stays");
        assert_eq!(kept.status(), "busy");
        assert_eq!(kept.activity.as_ref().unwrap().pid, Some(102));
    }

    #[test]
    fn a_runtime_observed_without_any_activity_is_announced_once_and_again_when_it_leaves() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = running_state(home.path(), &session);
        let observed_row = |runtime_id: Option<&str>| {
            let mut row = core_row(&session);
            if let Some(runtime_id) = runtime_id {
                row["observed_runtime"] =
                    serde_json::to_value(observation(runtime_id, 40, 7)).unwrap();
            }
            row
        };
        state.apply_core_snapshot(&[observed_row(None)]);

        let observed = state.apply_core_session(&observed_row(Some("com.sourcegraph.amp")));
        let projection = observed
            .iter()
            .find(|projection| json!(projection.session)["session"] == json!(session))
            .expect("the observed runtime reaches the desktop");
        assert_eq!(
            json!(projection.session)["foreground_runtime_id"],
            "com.sourcegraph.amp"
        );
        assert_eq!(json!(projection.session)["activity"], Value::Null);

        assert!(
            state
                .apply_core_session(&observed_row(Some("com.sourcegraph.amp")))
                .is_empty(),
            "an unchanged observation is not announced again"
        );

        let left = state.apply_core_session(&observed_row(None));
        let projection = left
            .iter()
            .find(|projection| json!(projection.session)["session"] == json!(session))
            .expect("the agent leaving reaches the desktop");
        assert_eq!(
            json!(projection.session)["foreground_runtime_id"],
            Value::Null
        );
        assert_eq!(
            json!(projection.session)["runtime_id"],
            "com.sourcegraph.amp",
            "the last observed runtime stays named while only the foreground leaves"
        );
    }

    #[test]
    fn state_seq_counts_each_reduced_state_transition_and_nothing_else() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[agent_row(&session)]);
        let start = state.get(&session).unwrap().state_seq;
        state.apply_core_session(&with_declared(agent_row(&session), "working", ""));
        assert_eq!(state.get(&session).unwrap().state_seq, start + 1);
        state.sweep();
        state.apply_core_session(&with_declared(agent_row(&session), "working", ""));
        assert_eq!(
            state.get(&session).unwrap().state_seq,
            start + 1,
            "a sweep or a repeated declaration is not a transition"
        );
        let projections = state.apply_core_session(&with_declared(agent_row(&session), "done", ""));
        let projection = projections
            .iter()
            .find(|projection| json!(projection.session)["session"] == json!(session))
            .expect("the completion projects");
        assert_eq!(json!(projection.session)["state_seq"], start + 2);
        assert_eq!(json!(projection.session)["status"], "idle");
    }

    fn state_moves(state: &mut WorkerState) -> Vec<(String, String)> {
        state
            .drain_events()
            .into_iter()
            .filter(|event| event.kind() == AGENT_STATE_CHANGED)
            .map(|event| {
                (
                    event.data.fields()["previous"]
                        .as_str()
                        .unwrap()
                        .to_string(),
                    event.data.fields()["state"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    #[test]
    fn a_turn_that_ended_between_two_scans_notifies_once_and_invents_no_busy_state() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        let mut row = with_endings(agent_row(&session), "done", "", 3);
        row["declared_status"]["turns"] = json!(3);
        state.apply_core_snapshot(&[row.clone()]);
        let _ = state.drain_events();
        let seq_before = state.get(&session).unwrap().state_seq;

        row["declared_status"]["turns"] = json!(4);
        row["declared_status"]["finished"] = json!(4);
        let projections = state.apply_core_session(&row);

        assert_eq!(notifications(&projections), [KIND_FINISHED]);
        assert_eq!(
            state.get(&session).unwrap().state_seq,
            seq_before + 2,
            "the missed turn went working then settled, which send --submit reads as a started turn"
        );
        assert!(
            state_moves(&mut state)
                .iter()
                .all(|(previous, next)| previous != "busy" && next != "busy"),
            "the host never published busy"
        );
        assert_eq!(state.get(&session).unwrap().status(), "idle");

        assert!(notifications(&state.apply_core_session(&row)).is_empty());
    }

    #[test]
    fn a_blocker_replaced_before_the_next_scan_raises_no_needs_input() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[with_declared(
            agent_row(&session),
            "blocked",
            "Allow the edit?",
        )]);

        let projections = state.apply_core_session(&with_declared(
            agent_row(&session),
            "blocked",
            "Allow the command?",
        ));

        assert!(notifications(&projections).is_empty());
    }

    #[derive(Clone, Copy)]
    enum Step {
        Hook(&'static str, &'static str),
        Declared(&'static str),
    }

    fn twenty_turn_claude_session() -> (Vec<(u64, Step)>, u64) {
        let mut steps = Vec::new();
        let mut clock = 1_793_430_000_000_u64;
        let mut expected_active_ms = 0;
        for turn in 0..20_u64 {
            steps.push((clock, Step::Hook("ai.prompt_submit", "UserPromptSubmit")));
            clock += 700;
            steps.push((clock, Step::Declared("working")));
            let work = 3_000 + turn * 1_250;
            clock += work;
            expected_active_ms += work;
            steps.push((clock, Step::Hook("ai.tool_use", "PostToolUse")));
            if turn % 4 == 1 {
                steps.push((clock, Step::Declared("blocked")));
                clock += 4_000;
                steps.push((clock, Step::Declared("working")));
                clock += 2_000;
                expected_active_ms += 2_000;
            }
            steps.push((clock, Step::Declared("done")));
            clock += 150;
            steps.push((clock, Step::Hook("ai.stop", "Stop")));
            clock += 9_000 + turn * 300;
        }
        (steps, expected_active_ms)
    }

    #[test]
    fn a_replayed_twenty_turn_claude_session_counts_twenty_turns_and_its_exact_active_time() {
        use crate::usage::ledger::{Calendar, TurnBook, ZoneCalendar};

        let mut state = WorkerState::new(PathBuf::from("home"));
        let session = SessionId::new();
        state.apply_core_snapshot(&[agent_row(&session)]);
        state.drain_turn_signals();
        let calendar = ZoneCalendar(jiff::tz::TimeZone::fixed(
            jiff::tz::Offset::from_seconds(3600).unwrap(),
        ));
        let mut book = TurnBook::default();
        let mut inputs = Vec::new();
        let (steps, expected_active_ms) = twenty_turn_claude_session();
        for (revision, (at_ms, step)) in (1_u64..).zip(steps) {
            match step {
                Step::Hook(kind, name) => {
                    let mut hook = frame(&session, kind, name, json!({}));
                    hook["revision"] = json!(revision);
                    hook["received_at_ms"] = json!(at_ms);
                    state.apply_core_event(&hook);
                }
                Step::Declared(declared_state) => {
                    state.apply_core_session(&with_declared(
                        agent_row(&session),
                        declared_state,
                        "",
                    ));
                }
            }
            for mut signal in state.drain_turn_signals() {
                if !signal.input.from_hook() {
                    signal.at_ms = at_ms;
                }
                inputs.push(signal.input);
                book.apply(&signal, &calendar);
            }
        }
        let account = state
            .get(&session)
            .and_then(SessionEntry::usage_account)
            .expect("a Claude Code account");
        assert_eq!(account.agent, "claude-code");
        let tally = book.tally(calendar.day(1_793_430_000_000), &account);
        assert_eq!(tally.turns, 20, "{inputs:?}");
        assert_eq!(tally.active_ms, expected_active_ms);
        assert_eq!(book.open_turns(), 0);
        assert_eq!(
            inputs
                .iter()
                .filter(|input| **input == TurnInput::Blocked)
                .count(),
            5,
            "each permission prompt pauses its turn"
        );
    }

    #[test]
    fn a_program_that_declares_nothing_and_sends_no_hook_counts_nothing() {
        let mut state = WorkerState::new(PathBuf::from("home"));
        let session = SessionId::new();
        state.apply_core_snapshot(&[core_row(&session)]);
        state.apply_core_session(&with_declared(core_row(&session), "working", ""));
        state.apply_core_session(&with_declared(core_row(&session), "done", ""));
        assert!(state.drain_turn_signals().is_empty());
    }

    fn kinds(events: &[StateEvent]) -> Vec<&'static str> {
        events.iter().map(|event| event.kind()).collect()
    }

    fn shell_row(session: &SessionId, cwd: &str, title: &str, bell: Option<u64>) -> Value {
        let mut row = core_row(session);
        row["cwd"] = json!(cwd);
        row["title"] = json!(title);
        if let Some(bell) = bell {
            row["bell_at_ms"] = json!(bell);
        }
        row
    }

    #[test]
    fn an_end_the_server_could_not_verify_is_announced_again_once_it_is_known() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[shell_row(&session, "/a", "sh", None)]);
        let mut told_at = |lifecycle: SessionLifecycle| {
            let mut row = exited(shell_row(&session, "/a", "sh", None));
            row["lifecycle"] = json!(lifecycle);
            state.apply_core_session(&row);
            state
                .drain_events()
                .into_iter()
                .filter(|event| event.kind() == TERMINAL_EXITED)
                .map(|event| event.data.fields()["lifecycle"].clone())
                .collect::<Vec<_>>()
        };
        let unverified = || SessionLifecycle::Unverified {
            reason: "1 descendant process(es) remain unresolved".into(),
        };
        let exited = || SessionLifecycle::Exited {
            code: 3,
            signal: None,
        };
        assert_eq!(told_at(unverified()), ["unverified"]);
        assert!(told_at(unverified()).is_empty());
        assert_eq!(told_at(exited()), ["exited"]);
        assert!(told_at(exited()).is_empty());
    }

    #[test]
    fn a_plain_shell_that_moves_retitles_rings_and_exits_appends_one_event_per_change() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[shell_row(&session, "/a", "sh", None)]);
        assert!(
            state.drain_events().is_empty(),
            "a session discovered by a snapshot announces no initial state"
        );

        state.apply_core_session(&shell_row(&session, "/b", "sh", None));
        let events = state.drain_events();
        assert_eq!(kinds(&events), [TERMINAL_CWD_CHANGED]);
        assert_eq!(events[0].session, session);
        assert_eq!(events[0].data.fields()["cwd"], "/b");

        state.apply_core_session(&shell_row(&session, "/b", "vim", None));
        let events = state.drain_events();
        assert_eq!(kinds(&events), [TERMINAL_TITLE_CHANGED]);
        assert_eq!(events[0].data.fields()["title"], "vim");

        let mut untitled = shell_row(&session, "/b", "vim", None);
        untitled.as_object_mut().unwrap().remove("title");
        state.apply_core_session(&untitled);
        let events = state.drain_events();
        assert_eq!(kinds(&events), [TERMINAL_TITLE_CHANGED]);
        assert_eq!(events[0].data.fields()["title"], "");
        state.apply_core_session(&shell_row(&session, "/b", "vim", None));
        assert_eq!(kinds(&state.drain_events()), [TERMINAL_TITLE_CHANGED]);

        state.apply_core_session(&shell_row(&session, "/b", "vim", Some(42)));
        let events = state.drain_events();
        assert_eq!(kinds(&events), [TERMINAL_BELL]);
        assert_eq!(events[0].data.fields()["bell_at_ms"], 42);

        state.apply_core_session(&shell_row(&session, "/b", "vim", Some(42)));
        assert!(
            state.drain_events().is_empty(),
            "an unchanged row says nothing"
        );

        let mut gone = exited(shell_row(&session, "/b", "vim", Some(42)));
        gone["lifecycle"] = json!(SessionLifecycle::Exited {
            code: 3,
            signal: None,
        });
        state.apply_core_session(&gone);
        let events = state.drain_events();
        assert_eq!(kinds(&events), [TERMINAL_EXITED]);
        assert_eq!(events[0].data.fields()["exit_code"], 3);
        assert_eq!(events[0].data.fields()["lifecycle"], "exited");

        state.apply_core_session(&gone);
        assert!(state.drain_events().is_empty(), "an exit is announced once");
    }

    #[test]
    fn a_new_session_announces_its_first_program_once() {
        let home = tempfile::tempdir().unwrap();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[]);
        let row = |session: &SessionId, lifecycle: SessionLifecycle| {
            let mut row = shell_row(session, "/a", "sh", None);
            row["live"] = json!(lifecycle.is_running());
            row["lifecycle"] = json!(lifecycle);
            row
        };
        let slow = SessionId::new();
        let mut announced = |row: Value| {
            state.apply_core_session(&row);
            let events = state.drain_events();
            events
                .into_iter()
                .filter(|event| [TERMINAL_STARTED, TERMINAL_RESTARTED].contains(&event.kind()))
                .map(|event| {
                    (
                        event.kind(),
                        event.session,
                        Value::Object(event.data.fields()),
                    )
                })
                .collect::<Vec<_>>()
        };
        let running = json!({"generation": 1, "lifecycle": "running"});
        assert!(announced(row(&slow, SessionLifecycle::Starting)).is_empty());
        assert_eq!(
            announced(row(&slow, SessionLifecycle::Running)),
            [(TERMINAL_STARTED, slow.clone(), running.clone())]
        );
        assert!(announced(row(&slow, SessionLifecycle::Running)).is_empty());
        let quick = SessionId::new();
        assert_eq!(
            announced(row(&quick, SessionLifecycle::Running)),
            [(TERMINAL_STARTED, quick.clone(), running.clone())]
        );

        let unsure = SessionId::new();
        let unverified = SessionLifecycle::Unverified {
            reason: "unknown".to_string(),
        };
        assert!(announced(row(&unsure, unverified)).is_empty());
        assert_eq!(
            announced(row(&unsure, SessionLifecycle::Running)),
            [(TERMINAL_STARTED, unsure.clone(), running.clone())],
            "one start for one program"
        );

        let missed = SessionId::new();
        state.apply_core_snapshot(&[
            row(&slow, SessionLifecycle::Running),
            row(&quick, SessionLifecycle::Running),
            row(&unsure, SessionLifecycle::Running),
            row(&missed, SessionLifecycle::Running),
        ]);
        let events = state.drain_events();
        assert_eq!(
            kinds(&events),
            [TERMINAL_STARTED],
            "a session created while the stream was down is announced by the next snapshot"
        );
        assert_eq!(events[0].session, missed);
    }

    #[test]
    fn a_session_that_runs_again_announces_each_new_program_once() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let row = |generation: u64, lifecycle: SessionLifecycle| {
            let mut row = shell_row(&session, "/a", "sh", None);
            row["generation"] = json!(generation);
            row["live"] = json!(lifecycle.is_running());
            row["lifecycle"] = json!(lifecycle);
            row
        };
        let ended = SessionLifecycle::Exited {
            code: 1,
            signal: None,
        };
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[row(1, SessionLifecycle::Starting)]);
        let mut announced = |row: Value| {
            state.apply_core_session(&row);
            state
                .drain_events()
                .into_iter()
                .filter(|event| event.kind() == TERMINAL_RESTARTED)
                .map(|event| Value::Object(event.data.fields()))
                .collect::<Vec<_>>()
        };
        let none = Vec::<Value>::new();
        assert_eq!(announced(row(1, SessionLifecycle::Running)), none);
        assert_eq!(announced(row(1, ended.clone())), none);
        assert_eq!(announced(row(2, SessionLifecycle::Starting)), none);
        assert_eq!(
            announced(row(2, SessionLifecycle::Running)),
            [json!({"generation": 2, "lifecycle": "running"})]
        );
        assert_eq!(announced(row(2, SessionLifecycle::Running)), none);
        assert_eq!(announced(row(2, ended.clone())), none);
        assert_eq!(
            announced(row(3, ended)),
            [json!({"generation": 3, "lifecycle": "exited"})],
            "a program that ended before anyone saw it run is announced too"
        );

        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut starting = row(4, SessionLifecycle::Starting);
        starting["process"] = json!(ProcessIdentity::capture(child.id()));
        assert!(child.wait().unwrap().success());
        state.apply_core_session(&starting);
        state.refresh_health();
        assert_eq!(
            state.get(&session).unwrap().lifecycle,
            SessionLifecycle::Lost,
            "the health check runs while the new program starts"
        );
        state.apply_core_session(&row(4, SessionLifecycle::Running));
        assert_eq!(kinds(&state.drain_events()), [TERMINAL_RESTARTED]);

        let unverified = SessionLifecycle::Unverified {
            reason: "unknown".to_string(),
        };
        for (lifecycle, announced) in [
            (unverified.clone(), Some("unverified")),
            (unverified, None),
            (SessionLifecycle::Running, Some("running")),
            (SessionLifecycle::Running, None),
        ] {
            state.apply_core_session(&row(5, lifecycle));
            let events = state.drain_events();
            assert_eq!(
                events
                    .first()
                    .map(|event| event.data.fields()["lifecycle"].clone()),
                announced.map(Value::from)
            );
        }
    }

    #[test]
    fn a_fresh_snapshot_after_a_dropped_stream_announces_only_the_fields_that_moved() {
        let home = tempfile::tempdir().unwrap();
        let still = SessionId::new();
        let moved = SessionId::new();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[
            shell_row(&still, "/s", "sh", Some(5)),
            shell_row(&moved, "/m", "sh", Some(5)),
        ]);
        state.drain_events();

        state.apply_core_snapshot(&[
            shell_row(&still, "/s", "sh", Some(5)),
            shell_row(&moved, "/m", "sh", Some(9)),
        ]);
        let events = state.drain_events();
        assert_eq!(kinds(&events), [TERMINAL_BELL]);
        assert_eq!(events[0].session, moved);
    }

    #[test]
    fn a_worker_rebuilt_from_the_manifests_appends_nothing_for_the_initial_state() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut held = manifest(session.clone(), None);
        held.declared_status = serde_json::from_value(declared("working", "")).ok();
        held.title = Some("sh".to_string());
        write_manifest(home.path(), &held).unwrap();

        let mut state = WorkerState::new(home.path());
        state.rebuild_from_home(home.path());
        assert!(state.drain_events().is_empty());

        let mut row = core_row(&session);
        row["cwd"] = json!(held.cwd);
        row["title"] = json!("sh");
        row["bell_at_ms"] = json!(7);
        row["declared_status"] = declared("working", "");
        state.apply_core_snapshot(&[row]);
        assert_eq!(
            kinds(&state.drain_events()),
            Vec::<&str>::new(),
            "the first host snapshot matches the manifests, and a bell rung before the worker started is adopted silently"
        );
    }

    #[test]
    fn an_agent_whose_projected_state_moves_appends_its_tool_and_both_states() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let mut state = WorkerState::new(home.path());
        state.apply_core_snapshot(&[agent_row(&session)]);
        state.drain_events();

        state.apply_core_session(&with_declared(agent_row(&session), "working", ""));
        let events = state.drain_events();
        assert_eq!(
            kinds(&events),
            [TERMINAL_PROGRAM_STATUS_CHANGED, AGENT_STATE_CHANGED]
        );
        assert_eq!(
            events[0].data.fields()["declared_status"]["state"],
            "working"
        );
        assert_eq!(events[1].data.fields()["tool"], "claude");
        assert_eq!(events[1].data.fields()["previous"], "idle");
        assert_eq!(events[1].data.fields()["state"], "busy");

        state.apply_core_session(&with_declared(agent_row(&session), "done", "All set"));
        let events = state.drain_events();
        assert_eq!(
            kinds(&events),
            [TERMINAL_PROGRAM_STATUS_CHANGED, AGENT_STATE_CHANGED]
        );
        assert_eq!(events[1].data.fields()["previous"], "busy");
        assert_eq!(events[1].data.fields()["state"], "idle");
    }
}
