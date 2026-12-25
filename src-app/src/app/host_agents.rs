use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::time::Duration;

use gpui::Context;
use paneflow_agents::host_row::{
    HostAgentRow, host_observed_agent, row_from_event, row_from_snapshot, seed_projected_session,
};
use paneflow_config::schema::SessionId;
use paneflow_ipc_client::agent::AgentState;
use serde_json::{Value, json};

use crate::PaneFlowApp;
use crate::agent_launcher::TerminalAgent;
use crate::app::declared_status::NotificationKind;
use crate::terminal::host_link::LaunchedProgram;

const FRAME_QUEUE_SLOTS: usize = 512;
const STREAM_READ_TIMEOUT: Duration = Duration::from_secs(30);
const DRAIN_MAX_PER_TICK: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HostAgentFrame {
    Snapshot {
        sessions: Vec<Value>,
        capabilities: Vec<String>,
        initial: bool,
    },
    Usage(Box<Value>),
    Read(Option<String>),
}

#[derive(Default)]
pub(crate) struct HostAgentView {
    rows: BTreeMap<SessionId, HostAgentRow>,
    frames: Option<Receiver<HostAgentFrame>>,
    sink: Option<SyncSender<HostAgentFrame>>,
    reading: bool,
    read_again: bool,
    capabilities: Vec<String>,
    connected: bool,
    bootstrapped: bool,
    disconnect_reason: Option<String>,
    applied_snapshot: Option<(paneflow_serve::snapshot_digest::SnapshotDigest, Vec<String>)>,
    pub(crate) declared_watch: crate::app::declared_status::DeclaredWatch,
    pub(crate) notification_limiter: crate::app::declared_status::NotificationLimiter,
    #[cfg(test)]
    pub(crate) state_reads: u64,
}

impl HostAgentView {
    fn accept_snapshot(
        &mut self,
        sessions: &[Value],
        capabilities: &[String],
        initial: bool,
    ) -> bool {
        let digest = paneflow_serve::snapshot_digest::SnapshotDigest::of(sessions);
        let redundant = !initial
            && self.connected
            && self.bootstrapped
            && self
                .applied_snapshot
                .as_ref()
                .is_some_and(|(held, held_capabilities)| {
                    *held == digest && held_capabilities.as_slice() == capabilities
                });
        if !redundant {
            self.applied_snapshot = Some((digest, capabilities.to_vec()));
        }
        !redundant
    }

    fn replace_snapshot(&mut self, entries: &[Value], capabilities: Vec<String>) -> bool {
        let rows: BTreeMap<SessionId, HostAgentRow> = entries
            .iter()
            .filter_map(row_from_snapshot)
            .map(|row| (row.session.clone(), row))
            .collect();
        let changed = !rows_show_the_same(&self.rows, &rows)
            || self.capabilities != capabilities
            || !self.connected
            || !self.bootstrapped
            || self.disconnect_reason.is_some();
        self.rows = rows;
        self.capabilities = capabilities;
        self.connected = true;
        self.disconnect_reason = None;
        self.bootstrapped = true;
        changed
    }

    pub(crate) fn row(&self, session: &SessionId) -> Option<&HostAgentRow> {
        self.rows.get(session)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WorkerNotificationKind {
    Finished,
    NeedsInput,
    Errored,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorkerNotification {
    pub(crate) kind: WorkerNotificationKind,
    pub(crate) runtime_label: String,
    pub(crate) body: Option<String>,
}

impl WorkerNotification {
    pub(crate) fn from_frame(frame: &Value) -> Option<Self> {
        let notify = frame.get("notify")?;
        let kind = match notify.get("kind").and_then(Value::as_str)? {
            "finished" => WorkerNotificationKind::Finished,
            "needs_input" => WorkerNotificationKind::NeedsInput,
            "errored" => WorkerNotificationKind::Errored,
            _ => return None,
        };
        Some(Self {
            kind,
            runtime_label: notify
                .get("runtime_label")
                .and_then(Value::as_str)
                .unwrap_or("Agent")
                .to_owned(),
            body: notify
                .get("body")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }
}

pub(crate) const LIFECYCLE_EVENTS: [&str; 3] = [
    paneflow_api::methods::events::TERMINAL_STARTED,
    paneflow_api::methods::events::TERMINAL_RESTARTED,
    paneflow_api::methods::events::TERMINAL_EXITED,
];

pub(crate) fn event_keeps_row(frame: &Value) -> bool {
    ["agent", "declared_status", "title"]
        .into_iter()
        .any(|field| frame.get(field).is_some_and(|value| !value.is_null()))
        || frame
            .get("facts")
            .and_then(Value::as_object)
            .is_some_and(|facts| !facts.is_empty())
}

fn rows_show_the_same(
    held: &BTreeMap<SessionId, HostAgentRow>,
    next: &BTreeMap<SessionId, HostAgentRow>,
) -> bool {
    held.len() == next.len()
        && held
            .iter()
            .zip(next)
            .all(|((held_session, held), (next_session, next))| {
                held_session == next_session && held.shows_the_same(next)
            })
}

fn declaration_survives_observation(
    observed: Option<TerminalAgent>,
    declared_until: Option<std::time::Instant>,
    now: std::time::Instant,
) -> bool {
    observed.is_none() && declared_until.is_some_and(|until| now < until)
}

pub(crate) fn legacy_ai_params(frame: &Value, workspace_id: u64, surface_id: u64) -> Option<Value> {
    let kind = frame.get("kind")?.as_str()?;
    let mut params = json!({
        "workspace_id": workspace_id,
        "surface_id": surface_id,
        "tool": frame.get("tool").cloned().unwrap_or(Value::Null),
        "hook_payload": frame.get("hook_payload").cloned().unwrap_or_else(|| json!({})),
    });
    let map = params.as_object_mut()?;
    if map.get("tool").is_some_and(Value::is_null) {
        map.remove("tool");
    }
    for key in [
        "pid",
        "tool_name",
        "exit_code",
        "emitted_at_ms",
        "event_source",
        "activity_source",
    ] {
        match frame.get(key) {
            Some(value) if !value.is_null() => {
                map.insert(key.to_string(), value.clone());
            }
            _ => {}
        }
    }
    let _ = kind;
    Some(params)
}

struct FrameSink {
    tx: SyncSender<HostAgentFrame>,
    wake: crate::app::wake::AppWake,
}

fn send_header(
    tx: &FrameSink,
    header: &Value,
    capabilities: &[String],
    initial: bool,
) -> Result<(), String> {
    let sessions = header
        .get("sessions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    send(
        tx,
        HostAgentFrame::Snapshot {
            sessions,
            capabilities: capabilities.to_vec(),
            initial,
        },
    )?;
    if let Some(usage) = header.get(paneflow_serve::usage::FRAME_TYPE) {
        send(tx, HostAgentFrame::Usage(Box::new(usage.clone())))?;
    }
    Ok(())
}

fn read_agent_snapshot(
    endpoint: &std::path::Path,
    tx: &FrameSink,
    initial: bool,
) -> Result<(), String> {
    let link = crate::control_link::link(endpoint).map_err(|error| error.to_string())?;
    let identity = link
        .call("worker.hello", json!({}), STREAM_READ_TIMEOUT)
        .map_err(|error| error.message)?;
    let capabilities: Vec<String> = identity["capabilities"]
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| entry.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let snapshot = link
        .call("agent.snapshot", json!({}), STREAM_READ_TIMEOUT)
        .map_err(|error| error.message)?;
    send_header(tx, &snapshot, &capabilities, initial)
}

fn send(sink: &FrameSink, frame: HostAgentFrame) -> Result<(), String> {
    let sent = sink.tx.try_send(frame);
    sink.wake.notify();
    match sent {
        Ok(()) => Ok(()),
        Err(TrySendError::Full(_)) => Err("the desktop agent queue is full".to_string()),
        Err(TrySendError::Disconnected(_)) => Err("the desktop stopped reading".to_string()),
    }
}

impl PaneFlowApp {
    pub(crate) fn reread_surface_states(&mut self, _: &mut Context<Self>) {
        self.read_host_agents(true);
    }

    fn read_host_agents(&mut self, initial: bool) {
        if self.host_agents.reading {
            self.host_agents.read_again = true;
            return;
        }
        let Some(endpoint) = crate::control_link::current_endpoint() else {
            return;
        };
        if self.host_agents.frames.is_none() {
            let (tx, rx) = sync_channel(FRAME_QUEUE_SLOTS);
            self.host_agents.frames = Some(rx);
            self.host_agents.sink = Some(tx);
        }
        let Some(tx) = self.host_agents.sink.clone() else {
            return;
        };
        let sink = FrameSink {
            tx,
            wake: self.app_wake.clone(),
        };
        self.host_agents.reading = true;
        #[cfg(test)]
        {
            self.host_agents.state_reads += 1;
        }
        let spawned = std::thread::Builder::new()
            .name("paneflow-agent-snapshot".into())
            .spawn(move || {
                let outcome = read_agent_snapshot(&endpoint, &sink, initial);
                let _ = send(&sink, HostAgentFrame::Read(outcome.err()));
            });
        if let Err(error) = spawned {
            self.host_agents.reading = false;
            log::warn!("paneflow: cannot read the agent snapshot: {error}");
        }
    }

    pub(crate) fn host_agents_disconnected(&mut self, reason: &str, cx: &mut Context<Self>) {
        if !self.host_agents.connected {
            return;
        }
        self.host_agents.connected = false;
        self.host_agents.disconnect_reason = Some(reason.to_string());
        for row in self.host_agents.rows.values_mut() {
            row.stale = true;
        }
        cx.notify();
    }

    pub(crate) fn apply_agent_change(&mut self, event: &Value, cx: &mut Context<Self>) {
        match event.get("type").and_then(Value::as_str) {
            Some(paneflow_api::methods::events::AGENT_PROJECTION) => {
                if let Some(frame) = event.get("payload") {
                    self.apply_host_agent_event(frame, cx);
                }
            }
            Some(_) => self.read_host_agents(false),
            None => {}
        }
    }

    pub(crate) fn live_detached_sessions(&self) -> Vec<SessionId> {
        self.layout
            .detached_sessions()
            .filter(|session| self.host_agents.row(session).is_none_or(|row| row.live))
            .cloned()
            .collect()
    }

    pub(crate) fn apply_surface_event(&mut self, event: &Value, cx: &mut Context<Self>) {
        if let Some((session, launched)) = LaunchedProgram::from_event(event) {
            self.show_launched_programs(&[(session, launched)].into(), true, cx);
            return;
        }
        let kind = event.get("type").and_then(Value::as_str);
        let Some(session) = event
            .get("session")
            .and_then(Value::as_str)
            .and_then(|raw| SessionId::parse(raw).ok())
        else {
            return;
        };
        if kind.is_some_and(|kind| LIFECYCLE_EVENTS.contains(&kind))
            && self.layout.holds_detached(&session)
        {
            self.read_host_agents(false);
            return;
        }
        if kind != Some(paneflow_api::methods::events::TERMINAL_PROGRAM_STATUS_CHANGED) {
            return;
        }
        let declared = event["payload"]
            .get("declared_status")
            .cloned()
            .and_then(|declared| serde_json::from_value(declared).ok());
        let Some(row) = self.host_agents.rows.get_mut(&session) else {
            return;
        };
        if row.declared_status == declared {
            return;
        }
        row.declared_status = declared;
        self.refresh_declared_status(cx);
        cx.notify();
    }

    fn show_launched_programs(
        &mut self,
        launched: &BTreeMap<SessionId, LaunchedProgram>,
        may_have_changed: bool,
        cx: &mut Context<Self>,
    ) {
        for terminal in self.attached_terminals(cx) {
            let session = &terminal.read(cx).terminal.session_id;
            if let Some(launched) = launched.get(session).copied() {
                terminal.update(cx, |view, cx| {
                    view.note_launch(launched, may_have_changed, cx)
                });
            }
        }
    }

    pub(crate) fn process_host_agent_frames(&mut self, cx: &mut Context<Self>) {
        let mut pending = Vec::new();
        if let Some(frames) = self.host_agents.frames.as_ref() {
            while pending.len() < DRAIN_MAX_PER_TICK {
                let Ok(frame) = frames.try_recv() else {
                    break;
                };
                pending.push(frame);
            }
        }
        if pending.len() == DRAIN_MAX_PER_TICK {
            self.app_wake.notify();
        }
        for frame in pending {
            match frame {
                HostAgentFrame::Snapshot {
                    sessions,
                    capabilities,
                    initial,
                } => {
                    if self
                        .host_agents
                        .accept_snapshot(&sessions, &capabilities, initial)
                    {
                        let launched = sessions
                            .iter()
                            .filter_map(|row| {
                                let session = SessionId::parse(row["session"].as_str()?).ok()?;
                                Some((session, LaunchedProgram::from_report(row)?))
                            })
                            .collect();
                        self.apply_host_agent_snapshot(sessions, capabilities, cx);
                        self.show_launched_programs(&launched, initial, cx);
                    }
                }
                HostAgentFrame::Usage(usage) => self.apply_worker_usage(&usage, cx),
                HostAgentFrame::Read(failure) => {
                    self.host_agents.reading = false;
                    if let Some(reason) = failure {
                        log::debug!("paneflow: the agent snapshot read failed: {reason}");
                        self.host_agents_disconnected(&reason, cx);
                    }
                    if std::mem::take(&mut self.host_agents.read_again) {
                        self.read_host_agents(false);
                    }
                }
            }
        }
    }

    fn apply_host_agent_snapshot(
        &mut self,
        entries: Vec<Value>,
        capabilities: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        crate::work_counters::count(&crate::work_counters::HOST_AGENT_SNAPSHOTS_APPLIED);
        let changed = self.host_agents.replace_snapshot(&entries, capabilities);
        self.apply_host_observed_agents(cx);
        self.seed_attached_sessions_from_host(cx);
        self.refresh_declared_status(cx);
        self.refresh_owned_sessions(cx);
        if changed {
            cx.notify();
        }
    }

    fn apply_host_observed_agents(&mut self, cx: &mut Context<Self>) {
        let now = std::time::Instant::now();
        let mut agentless: Vec<(u64, u32)> = Vec::new();
        let mut changed = false;
        for ws_idx in 0..self.workspaces.len() {
            let mut detected = std::collections::HashSet::new();
            for pane in self.workspaces[ws_idx].collect_panes() {
                let terminals: Vec<gpui::Entity<crate::terminal::TerminalView>> =
                    pane.read(cx).terminals().cloned().collect();
                let mut pane_changed = false;
                for tv in terminals {
                    let surface_id = tv.read(cx).surface_id();
                    let observed =
                        host_observed_agent(self.host_agents.row(&tv.read(cx).terminal.session_id));
                    if let Some(agent) = observed {
                        detected.insert(agent.binary().to_string());
                    }
                    tv.update(cx, |view, _cx| {
                        let t = &mut view.terminal;
                        if declaration_survives_observation(observed, t.agent_declared_until, now) {
                            return;
                        }
                        t.agent_declared_until = None;
                        if t.detected_agent != observed || !t.agent_confirmed {
                            if observed.is_none() && t.detected_agent.is_some() {
                                agentless.push((surface_id, t.child_pid));
                            }
                            t.detected_agent = observed;
                            t.agent_confirmed = true;
                            pane_changed = true;
                        }
                    });
                }
                if pane_changed {
                    pane.update(cx, |_, cx| cx.notify());
                    changed = true;
                }
            }
            let ws = &mut self.workspaces[ws_idx];
            if ws.detected_agents != detected {
                ws.detected_agents = detected;
                changed = true;
            }
        }
        self.reap_sessions_without_agent(&agentless, cx);
        if changed {
            cx.notify();
        }
    }

    fn seed_attached_sessions_from_host(&mut self, cx: &mut Context<Self>) {
        let rows: Vec<HostAgentRow> = self.host_agents.rows.values().cloned().collect();
        let mut seeded = 0usize;
        for row in rows {
            let Some((workspace_id, surface_id)) = self.surface_for_session(&row.session, cx)
            else {
                continue;
            };
            if self.seed_session_surface(&row, workspace_id, surface_id) {
                seeded += 1;
            }
        }
        if seeded > 0 {
            self.sync_attention(cx);
        }
    }

    fn seed_session_surface(
        &mut self,
        row: &HostAgentRow,
        workspace_id: u64,
        surface_id: u64,
    ) -> bool {
        self.workspaces
            .iter_mut()
            .find(|ws| ws.id == workspace_id)
            .is_some_and(|ws| {
                seed_projected_session(
                    &mut ws.agent_sessions,
                    row,
                    surface_id,
                    paneflow_host::process::process_start_time,
                )
            })
    }

    pub(crate) fn seed_surface_from_host(
        &mut self,
        session: &SessionId,
        workspace_id: u64,
        surface_id: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.host_agents.row(session).cloned() else {
            return;
        };
        if self.seed_session_surface(&row, workspace_id, surface_id) {
            self.sync_attention(cx);
        }
        self.refresh_declared_status(cx);
    }

    pub(crate) fn surface_for_session(
        &self,
        session: &SessionId,
        cx: &gpui::App,
    ) -> Option<(u64, u64)> {
        self.workspaces.iter().find_map(|ws| {
            ws.collect_panes().iter().find_map(|pane| {
                pane.read(cx)
                    .terminals()
                    .find(|terminal| &terminal.read(cx).terminal.session_id == session)
                    .map(|terminal| (ws.id, terminal.read(cx).surface_id()))
            })
        })
    }

    pub(crate) fn apply_host_agent_event(&mut self, frame: &Value, cx: &mut Context<Self>) {
        let Some(session) = frame
            .get("session")
            .and_then(Value::as_str)
            .and_then(|raw| SessionId::parse(raw).ok())
        else {
            return;
        };
        let row = row_from_event(&session, frame);
        let ended_outside_a_tab = self
            .host_agents
            .row(&session)
            .is_some_and(|held| !held.live)
            && self.layout.holds_detached(&session);
        if let Some(row) = row.as_ref().filter(|_| !ended_outside_a_tab) {
            if event_keeps_row(frame) {
                self.host_agents.rows.insert(session.clone(), row.clone());
            } else {
                self.host_agents.rows.remove(&session);
            }
        }
        self.host_agents.connected = true;
        self.apply_host_observed_agents(cx);
        let Some((workspace_id, surface_id)) = self.surface_for_session(&session, cx) else {
            cx.notify();
            return;
        };
        let previous_state = self
            .workspaces
            .iter()
            .find(|workspace| workspace.id == workspace_id)
            .and_then(|workspace| {
                workspace
                    .agent_sessions
                    .values()
                    .find(|session| session.surface_id == Some(surface_id))
            })
            .map(|session| session.state);
        if let Some(row) = row.as_ref() {
            self.seed_session_surface(row, workspace_id, surface_id);
        }
        self.refresh_declared_status(cx);
        if let Some(decision) = WorkerNotification::from_frame(frame) {
            self.deliver_worker_notification(&decision, workspace_id, surface_id, cx);
        }
        let Some(kind) = frame.get("kind").and_then(Value::as_str).map(str::to_owned) else {
            self.sync_attention(cx);
            cx.notify();
            return;
        };
        if let Some(params) = legacy_ai_params(frame, workspace_id, surface_id) {
            self.apply_projected_agent_metadata(&kind, &params, workspace_id, surface_id, cx);
        }
        let next_state = row.as_ref().and_then(|row| row.state);
        if next_state == Some(AgentState::Errored)
            && previous_state != Some(AgentState::Errored)
            && let Some(exit_code) = frame
                .get("exit_code")
                .and_then(Value::as_i64)
                .and_then(|code| i32::try_from(code).ok())
            && let Some(row) = row.as_ref()
            && let Some(tool) = row.tool
            && let Some(workspace) = self
                .workspaces
                .iter()
                .find(|workspace| workspace.id == workspace_id)
        {
            crate::app::ipc_handler::fire_agent_exit_notification(
                tool,
                workspace,
                exit_code,
                &self.cached_config,
                crate::app::agent_status::completion_was_seen(
                    self.surfaces_under_user_eye(workspace_id, cx).as_ref(),
                    Some(surface_id),
                ) || workspace.surface_is_muted(surface_id, cx),
                cx,
            );
        }
        self.sync_attention(cx);
        cx.notify();
    }

    fn deliver_worker_notification(
        &mut self,
        decision: &WorkerNotification,
        workspace_id: u64,
        surface_id: u64,
        cx: &mut Context<Self>,
    ) {
        let kind = match decision.kind {
            WorkerNotificationKind::Finished => NotificationKind::Finished,
            WorkerNotificationKind::NeedsInput => NotificationKind::NeedsInput,
            WorkerNotificationKind::Errored => NotificationKind::Errored,
        };
        if !self
            .host_agents
            .notification_limiter
            .allow(surface_id, kind, std::time::Instant::now())
        {
            return;
        }
        let visible = self.surfaces_under_user_eye(workspace_id, cx);
        let pane_title = self.surface_pane_title(surface_id, cx);
        let config = self.cached_config.clone();
        let Some(workspace) = self
            .workspaces
            .iter()
            .find(|workspace| workspace.id == workspace_id)
        else {
            return;
        };
        let seen =
            crate::app::agent_status::completion_was_seen(visible.as_ref(), Some(surface_id))
                || workspace.surface_is_muted(surface_id, cx);
        let space = crate::app::spaces::declared_space_label(&config, workspace);
        let notification = match decision.kind {
            WorkerNotificationKind::Finished => {
                crate::agents::notifications::DesktopNotification::turn_finished_for(
                    &decision.runtime_label,
                    &workspace.title,
                    decision.body.as_deref(),
                    space,
                )
            }
            WorkerNotificationKind::NeedsInput => {
                crate::agents::notifications::DesktopNotification::needs_input_for(
                    &decision.runtime_label,
                    &workspace.title,
                    pane_title.as_deref(),
                    decision.body.as_deref(),
                    space,
                )
            }
            WorkerNotificationKind::Errored => {
                crate::agents::notifications::DesktopNotification::failed_for(
                    &decision.runtime_label,
                    &workspace.title,
                    pane_title.as_deref(),
                    decision.body.as_deref(),
                    space,
                )
            }
        };
        crate::app::ipc_handler::fire_worker_notification(
            notification,
            &config,
            seen,
            Some(surface_id),
            cx,
        );
    }

    pub(crate) fn surface_pane_title(&self, surface_id: u64, cx: &gpui::App) -> Option<String> {
        self.workspaces.iter().find_map(|ws| {
            ws.collect_panes().iter().find_map(|pane| {
                pane.read(cx)
                    .terminals()
                    .find(|terminal| terminal.read(cx).surface_id() == surface_id)
                    .map(|terminal| crate::pane::Pane::terminal_surface_title(terminal, cx))
            })
        })
    }

    pub(crate) fn host_agent_row(&self, session: &SessionId) -> Option<&HostAgentRow> {
        self.host_agents.row(session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamped_entry(session: &SessionId, status: &str, updated_at_ms: u64) -> Value {
        json!({
            "session": session.to_string(),
            "live": true,
            "status": status,
            "updated_at_ms": updated_at_ms,
        })
    }

    fn ended_entry(index: usize) -> Value {
        json!({
            "session": format!("00000000-0000-4000-8000-{index:012x}"),
            "workspace": "00000000-0000-4000-8000-000000000001",
            "generation": 1,
            "cwd": format!("/home/user/projects/churn-{index}"),
            "lifecycle": {"state": "exited", "code": 0},
            "live": false,
            "name": null,
            "title": format!("fixture flood {index}"),
            "agent": null,
            "status": "ended",
            "final_output": {"offset": 65_536, "complete": true, "text_bytes": 2_048, "text_available": true},
            "created_at_ms": 1_766_000_000_000_u64 + index as u64,
            "updated_at_ms": 1_766_000_000_500_u64 + index as u64,
        })
    }

    #[test]
    fn accepting_a_snapshot_of_ended_sessions_keeps_no_copy_of_their_rows() {
        const ENDED_SESSIONS: usize = 2_000;
        const RETAINED_LIMIT: i64 = 16 * 1024;
        let capabilities = vec!["agent.follow".to_string()];
        let sessions: Vec<Value> = (0..ENDED_SESSIONS).map(ended_entry).collect();
        let mut view = HostAgentView::default();

        let before = crate::allocation_probe::live_bytes_on_this_thread();
        assert!(view.accept_snapshot(&sessions, &capabilities, true));
        let retained = crate::allocation_probe::live_bytes_on_this_thread() - before;

        assert!(
            retained < RETAINED_LIMIT,
            "the view kept {retained} bytes after accepting {ENDED_SESSIONS} ended sessions"
        );
        assert!(view.applied_snapshot.is_some());
    }

    #[test]
    fn an_identical_snapshot_is_not_applied_again_but_a_reconnection_header_is() {
        let session = SessionId::new();
        let capabilities = vec!["agent.follow".to_string()];
        let mut view = HostAgentView::default();
        let first = vec![stamped_entry(&session, "busy", 1)];
        assert!(view.accept_snapshot(&first, &capabilities, true));
        view.connected = true;
        view.bootstrapped = true;

        let restamped = vec![stamped_entry(&session, "busy", 2)];
        assert!(
            !view.accept_snapshot(&restamped, &capabilities, false),
            "an identical snapshot neither refreshes the session list nor renders"
        );

        let changed = vec![stamped_entry(&session, "idle", 3)];
        assert!(view.accept_snapshot(&changed, &capabilities, false));
        assert!(!view.accept_snapshot(&changed, &capabilities, false));
        assert!(view.accept_snapshot(&changed, &["other".to_string()], false));

        assert!(
            view.accept_snapshot(&changed, &["other".to_string()], true),
            "the header of a resumed follow is applied even when identical"
        );

        view.connected = false;
        assert!(
            view.accept_snapshot(&changed, &["other".to_string()], false),
            "a snapshot after a disconnection is applied"
        );
    }

    #[test]
    fn a_snapshot_that_changes_only_what_no_row_reads_changes_nothing_shown() {
        let session = SessionId::new();
        let capabilities = vec!["agent.follow".to_string()];
        let entry = |updated_at_ms: u64, status: &str| json!({"session": session.to_string(), "live": true, "updated_at_ms": updated_at_ms, "status": status});
        let titled = |title: &str| json!({"session": session.to_string(), "live": true, "updated_at_ms": 2, "status": "busy", "title": title});
        let mut view = HostAgentView::default();
        assert!(view.replace_snapshot(&[entry(1, "busy")], capabilities.clone()));
        assert!(!view.replace_snapshot(&[entry(2, "busy")], capabilities.clone()));
        assert!(
            !view.replace_snapshot(&[titled("\u{280b} tui fixture")], capabilities.clone()),
            "a program title is shown nowhere yet, so a spinner title wakes nothing"
        );
        assert!(!view.replace_snapshot(&[titled("\u{2819} tui fixture")], capabilities.clone()));
        assert_eq!(
            view.row(&session)
                .and_then(|row| row.program_title.as_deref()),
            Some("\u{2819} tui fixture"),
            "the row still holds the latest title for surface.list"
        );
        assert!(view.replace_snapshot(&[], capabilities.clone()));
        assert!(view.replace_snapshot(&[entry(2, "busy")], vec![]));
        view.connected = false;
        view.disconnect_reason = Some("worker restarted".to_string());
        assert!(view.replace_snapshot(&[entry(2, "busy")], vec![]));
        assert!(view.connected && view.disconnect_reason.is_none());
    }

    #[test]
    fn a_declaration_survives_only_absent_observation_before_its_deadline() {
        let now = std::time::Instant::now();
        let future = now.checked_add(std::time::Duration::from_secs(5));
        let past = now.checked_sub(std::time::Duration::from_secs(5));

        assert!(declaration_survives_observation(None, future, now));
        assert!(!declaration_survives_observation(None, past, now));
        assert!(!declaration_survives_observation(None, None, now));
        assert!(!declaration_survives_observation(
            Some(TerminalAgent::ClaudeCode),
            future,
            now
        ));
    }

    #[test]
    fn a_program_without_an_agent_reaches_the_desktop_with_its_declared_status() {
        let home = tempfile::tempdir().expect("home");
        let session = SessionId::new();
        let mut worker = paneflow_serve::state::WorkerState::new(home.path());
        let host_row = json!({
            "session": session.to_string(),
            "generation": 1,
            "live": true,
            "lifecycle": paneflow_host::manifest::SessionLifecycle::Running,
            "declared_status": paneflow_host::program_status::DeclaredStatus {
                state: "blocked".to_string(),
                kind: Some("permission".to_string()),
                progress: None,
                app: "terraform".to_string(),
                title: String::new(),
                message: "Apply the plan?".to_string(),
                ..Default::default()
            },
        });
        worker.apply_core_snapshot(&[host_row]);

        let follow_header = json!(worker.snapshot());
        let row = row_from_snapshot(&follow_header[0]).expect("row");

        assert_eq!(
            row.declared_status
                .as_ref()
                .map(|status| status.state.as_str()),
            Some("blocked")
        );
        assert_eq!(host_observed_agent(Some(&row)), None);
        assert!(
            paneflow_agents::host_row::projected_session(&row, 5, None).is_none(),
            "the surface never becomes an agent session"
        );
        assert_eq!(
            crate::app::declared_status::declared_chip(row.declared_status.as_ref()),
            crate::app::declared_status::DeclaredChip::Show {
                label: "blocked: permission · Apply the plan?".into(),
                error: false,
            }
        );
        assert_eq!(
            crate::app::declared_status::declared_attention(row.declared_status.as_ref()),
            Some(crate::app::attention::AttentionLevel::Input)
        );
    }

    #[test]
    fn an_event_keeps_the_row_of_a_program_that_still_declares_a_status() {
        let declared = json!({"state": "error", "app": "cargo"});
        assert!(event_keeps_row(
            &json!({"agent": null, "declared_status": declared})
        ));
        assert!(event_keeps_row(
            &json!({"agent": {"tool": "claude"}, "declared_status": null})
        ));
        assert!(!event_keeps_row(
            &json!({"agent": null, "declared_status": null})
        ));
        assert!(!event_keeps_row(&json!({})));
    }

    #[test]
    fn a_worker_event_is_replayed_to_the_controller_under_its_own_surface() {
        let frame = json!({
            "type": "event",
            "session": SessionId::new().to_string(),
            "kind": "ai.exit",
            "tool": "codex",
            "pid": 42,
            "exit_code": 1,
            "tool_name": Value::Null,
            "emitted_at_ms": 99,
            "hook_payload": {"summary": "boom"},
        });
        let params = legacy_ai_params(&frame, 7, 11).expect("params");

        assert_eq!(params["workspace_id"], 7);
        assert_eq!(params["surface_id"], 11);
        assert_eq!(params["tool"], "codex");
        assert_eq!(params["pid"], 42);
        assert_eq!(params["exit_code"], 1);
        assert_eq!(params["emitted_at_ms"], 99);
        assert_eq!(params["hook_payload"]["summary"], "boom");
        assert!(
            params.get("tool_name").is_none(),
            "a null field is absent, never a forged value"
        );
        assert!(legacy_ai_params(&json!({}), 7, 11).is_none());
    }

    #[test]
    fn a_declared_verdict_reaches_the_controller_labelled_as_declared() {
        let frame = json!({
            "type": "event",
            "session": SessionId::new().to_string(),
            "kind": "ai.stop",
            "tool": "codex",
            "activity_source": "declared",
            "hook_payload": {},
        });
        let params = legacy_ai_params(&frame, 7, 11).expect("params");
        assert_eq!(params["activity_source"], "declared");
        let undeclared = legacy_ai_params(
            &json!({"kind": "ai.stop", "tool": "claude", "activity_source": "none"}),
            7,
            11,
        )
        .expect("params");
        assert_eq!(undeclared["activity_source"], "none");
        let silent =
            legacy_ai_params(&json!({"kind": "ai.stop", "tool": "claude"}), 7, 11).expect("params");
        assert!(
            silent["activity_source"].is_null(),
            "a frame with no source is never labelled as a hook"
        );
    }

    #[test]
    fn an_interrupt_marker_survives_the_replay_to_the_controller() {
        let frame = json!({
            "type": "event",
            "session": SessionId::new().to_string(),
            "kind": "ai.stop",
            "tool": "claude",
            "event_source": "interrupt",
            "hook_payload": {},
        });
        let params = legacy_ai_params(&frame, 7, 11).expect("params");
        assert_eq!(params["event_source"], "interrupt");
    }

    #[test]
    fn the_controller_delivers_the_workers_decision_and_never_infers_one_of_its_own() {
        let finished = WorkerNotification::from_frame(&json!({
            "status": "idle",
            "activity_source": "declared",
            "notify": {"kind": "finished", "runtime_label": "Claude Code", "body": "2 files changed"},
        }))
        .expect("a worker completion reaches the desktop");
        assert_eq!(finished.kind, WorkerNotificationKind::Finished);
        assert_eq!(finished.runtime_label, "Claude Code");
        assert_eq!(finished.body.as_deref(), Some("2 files changed"));

        let asking = WorkerNotification::from_frame(&json!({
            "notify": {"kind": "needs_input", "runtime_label": "Codex", "body": null},
        }))
        .expect("a worker attention edge reaches the desktop");
        assert_eq!(asking.kind, WorkerNotificationKind::NeedsInput);
        assert_eq!(asking.body, None);

        assert_eq!(
            WorkerNotification::from_frame(&json!({
                "status": "idle",
                "activity_source": "declared",
                "notify": Value::Null,
            })),
            None,
            "a settle without a notification carries no decision, so the desktop stays quiet"
        );
        assert_eq!(
            WorkerNotification::from_frame(&json!({"status": "idle", "outcome": "expired"})),
            None
        );
        assert_eq!(
            WorkerNotification::from_frame(&json!({"notify": {"kind": "alert"}})),
            None
        );
    }
}
