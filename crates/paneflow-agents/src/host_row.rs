use std::time::Duration;

use paneflow_config::schema::SessionId;
use paneflow_ipc_client::agent::AgentState;
use serde_json::{Value, json};

use crate::launcher::TerminalAgent;
use crate::session::{AgentSession, AgentStateSource};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivitySource {
    Declared,
    None,
}

impl ActivitySource {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw {
            Some("declared") => Self::Declared,
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostAgentRow {
    pub session: SessionId,
    pub tool: Option<TerminalAgent>,
    pub runtime: Option<TerminalAgent>,
    pub state: Option<AgentState>,
    pub message: Option<String>,
    pub last_result: Option<String>,
    pub active_tool_name: Option<String>,
    pub pid: Option<u32>,
    pub waiting_since_ms: Option<u64>,
    pub last_event_at_ms: Option<u64>,
    pub stale: bool,
    pub live: bool,
    pub activity_source: ActivitySource,
    pub hooked: bool,
    pub restart_recommended: bool,
    pub state_seq: u64,
    pub provider_session_id: Option<String>,
    pub declared_status: Option<paneflow_host::program_status::DeclaredStatus>,
    pub program_status_capable: bool,
    pub program_status_reported: bool,
    pub program_title: Option<String>,
    pub pane_facts: paneflow_host::pane_facts::PaneFacts,
}

impl HostAgentRow {
    pub fn shows_the_same(&self, other: &Self) -> bool {
        let mut other = other.clone();
        other.program_title.clone_from(&self.program_title);
        *self == other
    }
}

pub fn host_observed_agent(row: Option<&HostAgentRow>) -> Option<TerminalAgent> {
    row.filter(|row| row.live).and_then(|row| row.runtime)
}

pub fn row_from_event(session: &SessionId, frame: &Value) -> Option<HostAgentRow> {
    row_from_snapshot(&json!({
        "session": session.to_string(),
        "live": true,
        "activity": frame.get("agent").cloned().unwrap_or(Value::Null),
        "activity_source": frame.get("activity_source").cloned().unwrap_or(Value::Null),
        "foreground_runtime_id": frame.get("foreground_runtime_id").cloned().unwrap_or(Value::Null),
        "declared_status": frame.get("declared_status").cloned().unwrap_or(Value::Null),
        "program_status_capable": frame.get("program_status_capable").cloned().unwrap_or(Value::Null),
        "program_status_reported": frame.get("program_status_reported").cloned().unwrap_or(Value::Null),
        "title": frame.get("title").cloned().unwrap_or(Value::Null),
        "facts": frame.get("facts").cloned().unwrap_or(Value::Null),
    }))
}

pub fn row_from_snapshot(entry: &Value) -> Option<HostAgentRow> {
    let session = SessionId::parse(entry.get("session")?.as_str()?).ok()?;
    let live = entry
        .get("live")
        .and_then(Value::as_bool)
        .unwrap_or_default();
    let agent = entry.get("activity").or_else(|| entry.get("agent"));
    Some(HostAgentRow {
        session,
        tool: agent
            .and_then(|agent| agent.get("tool"))
            .and_then(Value::as_str)
            .and_then(TerminalAgent::from_binary),
        runtime: entry
            .get("foreground_runtime_id")
            .and_then(Value::as_str)
            .and_then(TerminalAgent::from_runtime_id),
        state: agent
            .and_then(|agent| agent.get("state"))
            .and_then(Value::as_str)
            .and_then(AgentState::parse),
        message: agent
            .and_then(|agent| agent.get("message"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        last_result: agent
            .and_then(|agent| agent.get("last_result"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        active_tool_name: agent
            .and_then(|agent| agent.get("active_tool_name"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        pid: agent
            .and_then(|agent| agent.get("pid"))
            .and_then(Value::as_u64)
            .and_then(|pid| u32::try_from(pid).ok()),
        waiting_since_ms: agent
            .and_then(|agent| agent.get("waiting_since_ms"))
            .and_then(Value::as_u64),
        last_event_at_ms: agent
            .and_then(|agent| agent.get("last_event_at_ms"))
            .and_then(Value::as_u64),
        stale: agent
            .and_then(|agent| agent.get("stale"))
            .and_then(Value::as_bool)
            .unwrap_or_default(),
        live,
        activity_source: ActivitySource::parse(
            entry.get("activity_source").and_then(Value::as_str),
        ),
        hooked: entry
            .get("hook_revision")
            .and_then(Value::as_u64)
            .is_some_and(|revision| revision > 0),
        restart_recommended: entry.get("restart_recommended").is_some_and(|value| {
            value.get("token").and_then(Value::as_str) == Some(paneflow_serve::RESTART_RECOMMENDED)
        }),
        state_seq: entry
            .get("state_seq")
            .and_then(Value::as_u64)
            .unwrap_or_default(),
        provider_session_id: agent
            .and_then(|agent| agent.get("provider_session_id"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        declared_status: entry
            .get("declared_status")
            .cloned()
            .and_then(|declared| serde_json::from_value(declared).ok()),
        program_status_capable: entry
            .get("program_status_capable")
            .and_then(Value::as_bool)
            .unwrap_or_default(),
        program_status_reported: entry
            .get("program_status_reported")
            .and_then(Value::as_bool)
            .unwrap_or_default(),
        program_title: entry
            .get("title")
            .and_then(Value::as_str)
            .map(str::to_owned),
        pane_facts: entry
            .get("facts")
            .cloned()
            .and_then(|facts| serde_json::from_value(facts).ok())
            .unwrap_or_default(),
    })
}

pub fn waiting_since_instant(waiting_since_ms: Option<u64>) -> std::time::Instant {
    let now = std::time::Instant::now();
    let Some(since_ms) = waiting_since_ms else {
        return now;
    };
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(since_ms);
    now.checked_sub(Duration::from_millis(now_ms.saturating_sub(since_ms)))
        .unwrap_or(now)
}

pub fn projected_session(
    row: &HostAgentRow,
    surface_id: u64,
    previous: Option<&AgentSession>,
) -> Option<AgentSession> {
    let (tool, state) = (row.tool?, row.state?);
    if state == AgentState::Finished && row.runtime.is_none() {
        return None;
    }
    let mut session = previous
        .cloned()
        .unwrap_or_else(|| AgentSession::new(tool, state));
    if session.tool != tool || (session.program_status_capable && !row.program_status_capable) {
        session.started_at = std::time::Instant::now();
    }
    session.tool = tool;
    session.state = state;
    session.source = if row.hooked {
        AgentStateSource::Hook
    } else {
        AgentStateSource::Terminal
    };
    session.active_tool_name = None;
    session.message = row
        .declared_status
        .as_ref()
        .and_then(|declared| paneflow_host::program_status::one_line(&declared.message));
    session.last_event_at_ms = row.last_event_at_ms;
    session.state_seq = row.state_seq;
    session.program_status_capable = row.program_status_capable;
    session.surface_id = Some(surface_id);
    session.waiting_since =
        (state == AgentState::WaitingForInput).then(|| waiting_since_instant(row.waiting_since_ms));
    session.last_activity = std::time::Instant::now();
    Some(session)
}

pub fn seed_projected_session(
    sessions: &mut std::collections::HashMap<u32, AgentSession>,
    row: &HostAgentRow,
    surface_id: u64,
    start_time: impl Fn(u32) -> Option<u64>,
) -> bool {
    let held_key = sessions
        .iter()
        .find(|(_, session)| session.surface_id == Some(surface_id))
        .map(|(key, _)| *key);
    let previous = held_key.and_then(|key| sessions.get(&key));
    let Some(mut session) = projected_session(row, surface_id, previous) else {
        return held_key.and_then(|key| sessions.remove(&key)).is_some();
    };
    let key = row
        .pid
        .filter(|pid| *pid <= i32::MAX as u32)
        .filter(|pid| {
            sessions
                .get(pid)
                .is_none_or(|held| held.surface_id == Some(surface_id))
        })
        .unwrap_or_else(|| crate::session::surface_session_key(surface_id));
    if held_key != Some(key) || session.proc_start.is_none() {
        session.proc_start = (key <= i32::MAX as u32).then(|| start_time(key)).flatten();
    }
    if let Some(old_key) = held_key.filter(|old_key| *old_key != key) {
        sessions.remove(&old_key);
    }
    sessions.insert(key, session);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_retitled_fx_row_recorded_before_us_002_is_dropped_and_after_it_is_finished() {
        let recorded =
            |text: &str| -> Value { serde_json::from_str(text).expect("a recorded row") };
        let before = recorded(include_str!(
            "../tests/fixtures/fx-retitled-worker-row-before-us002.json"
        ));
        let after = recorded(include_str!(
            "../tests/fixtures/fx-retitled-worker-row-after-us002.json"
        ));

        let before_row = row_from_snapshot(&before).expect("the recorded row parses");
        assert_eq!(before_row.runtime, None);
        assert!(
            projected_session(&before_row, 1, None).is_none(),
            "before US-002 the retitled fx row was dropped"
        );

        let after_row = row_from_snapshot(&after).expect("the recorded row parses");
        assert_eq!(
            after_row.runtime,
            TerminalAgent::from_runtime_id("sh.fx.cli")
        );
        let session = projected_session(&after_row, 1, None).expect("an fx row");
        assert_eq!(Some(session.tool), TerminalAgent::from_binary("fx"));
        assert_eq!(session.state, AgentState::Finished);
    }

    #[test]
    fn a_snapshot_row_reads_the_worker_projection_without_inferring_idle() {
        let session = SessionId::new();
        let entry = json!({
            "session": session.to_string(),
            "generation": 1,
            "live": false,
            "lifecycle": {"state": "lost"},
            "status": "busy",
            "activity_source": "declared",
            "hook_revision": 3,
            "activity": {
                "tool": "claude",
                "state": "thinking",
                "source": "hook",
                "stale": true,
                "updated_at_ms": 1,
            },
        });
        let row = row_from_snapshot(&entry).expect("row");
        assert_eq!(row.session, session);
        assert_eq!(row.tool, Some(TerminalAgent::ClaudeCode));
        assert_eq!(row.state, Some(AgentState::Thinking));
        assert!(row.stale);
        assert!(!row.live);
        assert_eq!(row.activity_source, ActivitySource::Declared);
        assert!(row.hooked);
        assert!(!row.restart_recommended);
        assert_eq!(row.waiting_since_ms, None);

        let bare = json!({"session": session.to_string(), "live": true});
        let row = row_from_snapshot(&bare).expect("row");
        assert_eq!(row.state, None, "no record is not an idle record");
        assert!(!row.stale);
        assert!(row.live);
        assert_eq!(row.activity_source, ActivitySource::None);
        assert!(!row.hooked);

        assert!(row_from_snapshot(&json!({"live": true})).is_none());
        assert!(row_from_snapshot(&json!({"session": "not-a-uuid"})).is_none());
    }

    #[test]
    fn a_hosted_codex_pane_yields_one_sidebar_row_from_the_host_observation() {
        let row = HostAgentRow {
            live: true,
            runtime: Some(TerminalAgent::Codex),
            ..projected_row(Some("codex"), Some(4242))
        };
        let observed = host_observed_agent(Some(&row));
        assert_eq!(observed, Some(TerminalAgent::Codex));
        assert_eq!(
            host_observed_agent(Some(&HostAgentRow {
                live: false,
                ..row.clone()
            })),
            None
        );

        let session = projected_session(&row, 9, None).expect("the host row projects a session");
        let detected: std::collections::HashSet<String> = observed
            .map(|agent| agent.binary().to_string())
            .into_iter()
            .collect();
        let status = crate::session::workspace_agent_status([&session], &detected);
        assert_eq!(status.active_labels, vec!["Codex".to_string()]);
        assert!(status.unhooked.is_empty(), "{:?}", status.unhooked);
    }

    #[test]
    fn an_agent_without_hooks_is_observed_from_the_host_runtime_before_any_activity() {
        let row = row_from_snapshot(&json!({
            "session": SessionId::new().to_string(),
            "live": true,
            "activity": null,
            "runtime_id": "com.sourcegraph.amp",
            "foreground_runtime_id": "com.sourcegraph.amp",
        }))
        .expect("row");
        assert_eq!(row.tool, None);
        assert_eq!(host_observed_agent(Some(&row)), Some(TerminalAgent::Amp));
        assert_eq!(
            host_observed_agent(Some(&HostAgentRow {
                runtime: None,
                ..row
            })),
            None
        );
    }

    #[test]
    fn a_claude_session_that_returned_to_the_shell_is_no_longer_observed() {
        let row = row_from_snapshot(&json!({
            "session": SessionId::new().to_string(),
            "live": true,
            "activity": {"tool": "claude", "state": "finished", "source": "hook", "updated_at_ms": 1},
            "runtime_id": "com.anthropic.claude-code",
            "foreground_runtime_id": null,
        }))
        .expect("row");
        assert_eq!(row.tool, Some(TerminalAgent::ClaudeCode));
        assert_eq!(host_observed_agent(Some(&row)), None);
    }

    #[test]
    fn a_worker_event_observes_the_agent_while_it_runs_and_releases_it_once_it_exits() {
        let session = SessionId::new();
        let frame = |foreground: Value| {
            json!({
                "type": "event",
                "session": session.to_string(),
                "agent": {"tool": "claude", "state": "finished", "source": "hook", "updated_at_ms": 1},
                "activity_source": "none",
                "status": "idle",
                "runtime_id": "com.anthropic.claude-code",
                "foreground_runtime_id": foreground,
            })
        };

        let running = row_from_event(&session, &frame(json!("com.anthropic.claude-code")));
        assert_eq!(
            host_observed_agent(running.as_ref()),
            Some(TerminalAgent::ClaudeCode)
        );

        let exited = row_from_event(&session, &frame(Value::Null));
        assert_eq!(host_observed_agent(exited.as_ref()), None);
    }

    #[test]
    fn a_blocked_declaration_from_an_agent_without_hooks_waits_for_input() {
        let home = tempfile::tempdir().expect("home");
        let session = SessionId::new();
        let mut worker = paneflow_serve::state::WorkerState::new(home.path());
        let row = |declared: Option<&str>| {
            let mut row = json!({
                "session": session.to_string(),
                "generation": 1,
                "generation_started_at_ms": 1_000,
                "live": true,
                "lifecycle": paneflow_host::manifest::SessionLifecycle::Running,
                "host_protocol_version": paneflow_host::HOST_PROTOCOL_VERSION,
                "host_build_id": "test-build",
                "observed_runtime": paneflow_host::runtime_observer::RuntimeObservation {
                    id: "com.sourcegraph.amp".to_string(),
                    pid: 40,
                    pid_started_at: Some(7),
                    process_group: 40,
                    process_name: "amp".to_string(),
                    argv: None,
                },
            });
            if let Some(state) = declared {
                row["declared_status"] = json!({"state": state, "message": "Approve?"});
            }
            row
        };
        worker.apply_core_snapshot(&[row(None)]);
        let projection = worker
            .apply_core_snapshot(&[row(Some("blocked"))])
            .into_iter()
            .next()
            .expect("the declaration is announced");
        let sent = json!(projection.session);
        assert_eq!(sent["status"], "attention");
        assert_eq!(sent["activity_source"], "declared");
        let host_row = row_from_snapshot(&sent).expect("row");
        let session = projected_session(&host_row, 9, None).expect("agent session");
        assert_eq!(session.state, AgentState::WaitingForInput);
        assert_eq!(
            session.tool,
            TerminalAgent::from_binary("amp").expect("amp")
        );
        assert_eq!(session.source, AgentStateSource::Terminal);
        assert!(session.state_seq > 0);
        assert!(session.waiting_since.is_some());
    }

    #[test]
    fn a_support_query_then_working_reaches_the_agent_session_as_capable_and_thinking() {
        let home = tempfile::tempdir().expect("home");
        let core_row = json!({
            "session": SessionId::new().to_string(),
            "generation": 1,
            "live": true,
            "lifecycle": paneflow_host::manifest::SessionLifecycle::Running,
            "program_status_capable": true,
            "declared_status": {"state": "working"},
            "observed_runtime": paneflow_host::runtime_observer::RuntimeObservation {
                id: "com.sourcegraph.amp".to_string(),
                pid: 40,
                pid_started_at: Some(7),
                process_group: 40,
                process_name: "amp".to_string(),
                argv: None,
            },
        });
        let mut worker = paneflow_serve::state::WorkerState::new(home.path());
        worker.apply_core_snapshot(&[core_row]);
        let follow_header = json!(worker.snapshot());
        assert_eq!(follow_header[0]["program_status_capable"], true);

        let row = row_from_snapshot(&follow_header[0]).expect("row");
        assert!(row.program_status_capable);
        let agent = projected_session(&row, 9, None).expect("agent session");
        assert!(agent.program_status_capable);
        assert_eq!(agent.state, AgentState::Thinking);
    }

    #[test]
    fn a_row_from_a_host_without_the_capability_field_is_not_capable() {
        let row = row_from_snapshot(&json!({
            "session": SessionId::new().to_string(),
            "live": true,
            "activity": {"tool": "claude", "state": "idle"},
        }))
        .expect("row");
        assert!(!row.program_status_capable);
        assert!(
            !projected_session(&row, 3, None).is_some_and(|session| session.program_status_capable)
        );
        let event_row = row_from_snapshot(&json!({
            "session": SessionId::new().to_string(),
            "live": true,
            "program_status_capable": true,
        }))
        .expect("event row");
        assert!(event_row.program_status_capable);
    }

    #[test]
    fn the_no_status_grace_restarts_only_with_a_new_runtime_generation() {
        let row = |capable: bool| {
            row_from_snapshot(&json!({
                "session": SessionId::new().to_string(),
                "live": true,
                "activity": {"tool": "claude", "state": "finished"},
                "foreground_runtime_id": "com.anthropic.claude-code",
                "program_status_capable": capable,
            }))
            .expect("row")
        };
        let mut held = projected_session(&row(true), 3, None).expect("session");
        let long_ago = std::time::Instant::now() - Duration::from_secs(60);
        held.started_at = long_ago;

        let same = projected_session(&row(true), 3, Some(&held)).expect("session");
        assert_eq!(same.started_at, long_ago, "a later record keeps the start");

        let restarted = projected_session(&row(false), 3, Some(&held)).expect("session");
        assert!(
            restarted.started_at > long_ago,
            "a capability reset marks a new agent process"
        );

        held.program_status_capable = false;
        let still_silent = projected_session(&row(false), 3, Some(&held)).expect("session");
        assert_eq!(still_silent.started_at, long_ago);
    }

    #[test]
    fn a_malformed_declared_status_is_dropped_without_losing_the_row() {
        let session = SessionId::new();
        let row = row_from_snapshot(&json!({
            "session": session.to_string(),
            "live": true,
            "declared_status": "blocked",
        }))
        .expect("row");
        assert_eq!(row.declared_status, None);
    }

    #[test]
    fn a_declared_row_without_hooks_is_named_as_terminal_sourced() {
        let session = SessionId::new();
        let row = row_from_snapshot(&json!({
            "session": session.to_string(),
            "live": true,
            "activity_source": "declared",
            "activity": {"tool": "codex", "state": "thinking", "source": "terminal", "updated_at_ms": 1},
        }))
        .expect("row");
        assert_eq!(row.activity_source, ActivitySource::Declared);
        assert!(!row.hooked);
        assert_eq!(
            row.state,
            Some(AgentState::Thinking),
            "a declared working state animates the spinner"
        );
        let projected = projected_session(&row, 17, None).expect("projected session");
        assert_eq!(projected.state, AgentState::Thinking);
        assert_eq!(projected.source, AgentStateSource::Terminal);
        assert_eq!(projected.surface_id, Some(17));
    }

    #[test]
    fn a_worker_projection_overwrites_the_controller_state_instead_of_reducing_again() {
        let session = SessionId::new();
        let row = row_from_snapshot(&json!({
            "session": session.to_string(),
            "live": true,
            "activity_source": "declared",
            "hook_revision": 1,
            "activity": {
                "tool": "claude",
                "state": "waiting_for_input",
                "source": "hook",
                "active_tool_name": "AskUserQuestion",
                "message": "Pick one",
                "waiting_since_ms": 1,
                "last_event_at_ms": 2,
                "updated_at_ms": 3,
            },
        }))
        .expect("row");
        let mut local = AgentSession::new(TerminalAgent::ClaudeCode, AgentState::Thinking);
        local.source = AgentStateSource::Terminal;
        let projected = projected_session(&row, 19, Some(&local)).expect("projected session");
        assert_eq!(projected.state, AgentState::WaitingForInput);
        assert_eq!(projected.source, AgentStateSource::Hook);
        assert_eq!(
            projected.active_tool_name, None,
            "a hook's tool name never reaches the row"
        );
        assert_eq!(
            projected.message, None,
            "only the record's msg reaches the row"
        );
        assert_eq!(projected.last_event_at_ms, Some(2));
    }

    #[test]
    fn a_session_on_an_older_core_carries_the_restart_recommendation() {
        let session = SessionId::new();
        let row = row_from_snapshot(&json!({
            "session": session.to_string(),
            "live": true,
            "restart_recommended": {
                "token": paneflow_serve::RESTART_RECOMMENDED,
                "required_protocol": 1,
                "core_protocol": 0,
            },
        }))
        .expect("row");
        assert!(row.restart_recommended);
    }

    #[test]
    fn a_host_waiting_stamp_is_carried_back_in_time_not_restarted() {
        let session = SessionId::new();
        let row = row_from_snapshot(&json!({
            "session": session.to_string(),
            "live": true,
            "activity_source": "declared",
            "activity": {
                "tool": "claude",
                "state": "waiting_for_input",
                "source": "terminal",
                "waiting_since_ms": 1_000,
                "updated_at_ms": 1_000,
            },
        }))
        .expect("row");
        assert_eq!(row.waiting_since_ms, Some(1_000));

        let before = std::time::Instant::now();
        let restored = waiting_since_instant(row.waiting_since_ms);
        assert!(
            restored <= before,
            "a wait that started in the past is not restarted on reopen"
        );
        assert!(waiting_since_instant(None) >= before);
    }

    fn projected_row(tool: Option<&str>, pid: Option<u32>) -> HostAgentRow {
        let activity = tool.map(|tool| {
            json!({"tool": tool, "state": "thinking", "source": "hook", "pid": pid, "updated_at_ms": 1})
        });
        row_from_snapshot(&json!({
            "session": SessionId::new().to_string(),
            "live": true,
            "activity": activity,
        }))
        .expect("row")
    }

    fn surfaces_of(sessions: &std::collections::HashMap<u32, AgentSession>) -> Vec<(u32, u64)> {
        let mut held: Vec<(u32, u64)> = sessions
            .iter()
            .filter_map(|(key, session)| session.surface_id.map(|surface| (*key, surface)))
            .collect();
        held.sort_unstable();
        held
    }

    #[test]
    fn two_claude_sessions_keep_two_rows_and_closing_pane_a_leaves_b_on_screen() {
        let mut sessions = std::collections::HashMap::new();
        let start = |pid: u32| Some(u64::from(pid) * 10);
        assert!(seed_projected_session(
            &mut sessions,
            &projected_row(Some("claude"), Some(101)),
            1,
            start
        ));
        assert!(seed_projected_session(
            &mut sessions,
            &projected_row(Some("claude"), Some(102)),
            2,
            start
        ));
        assert_eq!(surfaces_of(&sessions), vec![(101, 1), (102, 2)]);
        assert_eq!(sessions[&101].proc_start, Some(1010));

        assert!(seed_projected_session(
            &mut sessions,
            &projected_row(None, None),
            1,
            start
        ));
        assert_eq!(surfaces_of(&sessions), vec![(102, 2)]);
        assert_eq!(sessions[&102].tool, TerminalAgent::ClaudeCode);
    }

    #[test]
    fn an_agent_that_left_the_foreground_drops_its_session_despite_its_last_hook_state() {
        let session = SessionId::new();
        let row = |foreground: Value, state: &str| {
            row_from_event(
                &session,
                &json!({
                    "type": "event",
                    "session": session.to_string(),
                    "agent": {"tool": "claude", "state": state, "source": "hook", "updated_at_ms": 1},
                    "activity_source": "none",
                    "runtime_id": "com.anthropic.claude-code",
                    "foreground_runtime_id": foreground,
                }),
            )
            .expect("row")
        };
        let mut sessions = std::collections::HashMap::new();
        let start = |_| None;

        assert!(seed_projected_session(
            &mut sessions,
            &row(json!("com.anthropic.claude-code"), "finished"),
            7,
            start
        ));
        assert_eq!(surfaces_of(&sessions).len(), 1);

        seed_projected_session(&mut sessions, &row(Value::Null, "finished"), 7, start);
        assert!(
            sessions.is_empty(),
            "the pane is back at its shell, so the hook's last state names no agent"
        );

        seed_projected_session(&mut sessions, &row(Value::Null, "errored"), 7, start);
        assert_eq!(
            surfaces_of(&sessions).len(),
            1,
            "a crashed agent keeps its error on screen"
        );
    }

    #[test]
    fn a_recycled_pid_on_another_surface_never_replaces_the_row_that_held_it() {
        let mut sessions = std::collections::HashMap::new();
        let probed = std::cell::RefCell::new(Vec::new());
        let start = |pid: u32| {
            probed.borrow_mut().push(pid);
            Some(7)
        };
        seed_projected_session(
            &mut sessions,
            &projected_row(Some("claude"), Some(4242)),
            1,
            start,
        );
        seed_projected_session(
            &mut sessions,
            &projected_row(Some("claude"), Some(4242)),
            2,
            start,
        );

        let band = crate::session::surface_session_key(2);
        assert_eq!(surfaces_of(&sessions), vec![(4242, 1), (band, 2)]);
        assert_eq!(
            sessions[&band].proc_start, None,
            "a surface key is never probed"
        );
        assert_eq!(*probed.borrow(), vec![4242]);

        seed_projected_session(
            &mut sessions,
            &projected_row(Some("claude"), Some(5151)),
            1,
            start,
        );
        assert_eq!(surfaces_of(&sessions), vec![(5151, 1), (band, 2)]);
        assert_eq!(
            *probed.borrow(),
            vec![4242, 5151],
            "a new agent on the surface pins its own start time"
        );
        seed_projected_session(
            &mut sessions,
            &projected_row(Some("claude"), Some(5151)),
            1,
            start,
        );
        assert_eq!(
            probed.borrow().len(),
            2,
            "an unchanged agent is not probed again"
        );
    }
}
