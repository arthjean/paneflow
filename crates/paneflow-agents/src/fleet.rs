use std::collections::{HashMap, HashSet};

use crate::session::{self, AgentSession};

pub struct WsFleet<'a> {
    pub idx: usize,
    pub sessions: &'a HashMap<u32, AgentSession>,
    pub detected: &'a HashSet<String>,
}

pub fn build_fleet_rows(
    workspaces: &[WsFleet],
    name_by_sid: &HashMap<u64, String>,
    now: std::time::Instant,
) -> Vec<serde_json::Value> {
    let mut rows: Vec<(usize, usize, u32, serde_json::Value)> = Vec::new();
    for ws in workspaces {
        let status = session::workspace_agent_status(ws.sessions.values(), ws.detected);
        for (pid, s) in ws.sessions {
            let surface_name = s
                .surface_id
                .and_then(|sid| name_by_sid.get(&sid).map(String::as_str));
            rows.push((
                ws.idx,
                s.tool.display_rank(),
                *pid,
                serde_json::json!({
                    "pid": session::process_id_of_session_key(*pid),
                    "tool": s.tool.binary(),
                    "state": s.state.wire_str(),
                    "hooked": session_is_hooked(s),
                    "reason": serde_json::Value::Null,
                    "surface_id": s.surface_id,
                    "surface_name": surface_name,
                    "workspace": ws.idx,
                    "active_tool_name": s.active_tool_name,
                    "message": s.message,
                    "last_result": s.last_result,
                    "waiting_ms": s
                        .waiting_since
                        .map(|w| now.saturating_duration_since(w).as_millis() as u64),
                    "idle_ms": now.saturating_duration_since(s.last_activity).as_millis() as u64,
                }),
            ));
        }
        for tool in status.unhooked {
            rows.push((
                ws.idx,
                tool.display_rank(),
                u32::MAX,
                serde_json::json!({
                    "pid": serde_json::Value::Null,
                    "tool": tool.binary(),
                    "state": "unknown_running",
                    "hooked": false,
                    "reason": "no_hook",
                    "surface_id": serde_json::Value::Null,
                    "surface_name": serde_json::Value::Null,
                    "workspace": ws.idx,
                    "active_tool_name": serde_json::Value::Null,
                    "message": serde_json::Value::Null,
                    "last_result": serde_json::Value::Null,
                    "waiting_ms": serde_json::Value::Null,
                    "idle_ms": serde_json::Value::Null,
                }),
            ));
        }
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    rows.into_iter().map(|(_, _, _, v)| v).collect()
}

fn session_is_hooked(session: &AgentSession) -> bool {
    session.source == session::AgentStateSource::Hook
        && session.tool.runtime().integration.hook_adapter
            != paneflow_agent_config::RuntimeHookAdapter::None
}

pub fn surface_status_value(
    sid: u64,
    session: Option<&AgentSession>,
    output_generation: u64,
    now: std::time::Instant,
    projected_state_seq: Option<u64>,
) -> serde_json::Value {
    match session {
        Some(s) => serde_json::json!({
            "surface_id": sid,
            "state": s.state.wire_str(),
            "state_seq": s.state_seq,
            "hooked": session_is_hooked(s),
            "tool": s.tool.binary(),
            "active_tool_name": s.active_tool_name,
            "message": s.message,
            "last_result": s.last_result,
            "waiting_ms": s
                .waiting_since
                .map(|w| now.saturating_duration_since(w).as_millis() as u64),
            "idle_ms": now.saturating_duration_since(s.last_activity).as_millis() as u64,
            "output_generation": output_generation,
        }),
        None => {
            let mut value = serde_json::json!({
                "surface_id": sid,
                "hooked": false,
                "output_generation": output_generation,
            });
            if let Some(state_seq) = projected_state_seq {
                value["state"] = serde_json::json!("idle");
                value["state_seq"] = serde_json::json!(state_seq);
            }
            value
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_status_value_exposes_last_result() {
        use crate::launcher::TerminalAgent;
        use crate::session::{AgentSession, AgentState};
        let mut s = AgentSession::new(TerminalAgent::ClaudeCode, AgentState::Finished);
        let v = super::surface_status_value(7, Some(&s), 1, std::time::Instant::now(), None);
        assert!(
            v["last_result"].is_null(),
            "absent resolves to null, not missing"
        );
        s.last_result = Some("compiled clean".into());
        let v = super::surface_status_value(7, Some(&s), 1, std::time::Instant::now(), None);
        assert_eq!(v["last_result"], "compiled clean");
    }

    #[test]
    fn build_fleet_rows_empty_is_empty() {
        let sessions = HashMap::new();
        let detected = HashSet::new();
        let fleets = [WsFleet {
            idx: 0,
            sessions: &sessions,
            detected: &detected,
        }];
        let rows = build_fleet_rows(&fleets, &HashMap::new(), std::time::Instant::now());
        assert!(rows.is_empty());
    }

    #[test]
    fn build_fleet_rows_lists_hooked_session_with_surface_name() {
        use crate::launcher::TerminalAgent;
        use crate::session::{AgentSession, AgentState};
        let mut sessions = HashMap::new();
        let mut s = AgentSession::new(TerminalAgent::ClaudeCode, AgentState::WaitingForInput);
        s.surface_id = Some(42);
        sessions.insert(1234u32, s);
        let detected = HashSet::new();
        let fleets = [WsFleet {
            idx: 0,
            sessions: &sessions,
            detected: &detected,
        }];
        let mut names = HashMap::new();
        names.insert(42u64, "backend".to_string());
        let rows = build_fleet_rows(&fleets, &names, std::time::Instant::now());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["pid"], 1234);
        assert_eq!(rows[0]["tool"], "claude");
        assert_eq!(rows[0]["state"], "waiting_for_input");
        assert_eq!(rows[0]["hooked"], true);
        assert_eq!(rows[0]["surface_id"], 42);
        assert_eq!(rows[0]["surface_name"], "backend");
    }

    #[test]
    fn build_fleet_rows_names_no_pid_for_a_session_held_under_its_surface_key() {
        use crate::launcher::TerminalAgent;
        use crate::session::{AgentSession, AgentState, surface_session_key};
        let mut sessions = HashMap::new();
        let mut s = AgentSession::new(TerminalAgent::ClaudeCode, AgentState::Thinking);
        s.surface_id = Some(42);
        sessions.insert(surface_session_key(42), s);
        let detected = HashSet::new();
        let fleets = [WsFleet {
            idx: 0,
            sessions: &sessions,
            detected: &detected,
        }];
        let rows = build_fleet_rows(&fleets, &HashMap::new(), std::time::Instant::now());
        assert_eq!(rows[0]["surface_id"], 42);
        assert_eq!(
            rows[0]["pid"],
            serde_json::Value::Null,
            "a surface key is not a process id"
        );
    }

    #[test]
    fn build_fleet_rows_appends_unhooked_only_when_tool_has_no_session() {
        use crate::launcher::TerminalAgent;
        use crate::session::{AgentSession, AgentState};
        let mut sessions = HashMap::new();
        sessions.insert(
            10u32,
            AgentSession::new(TerminalAgent::ClaudeCode, AgentState::Thinking),
        );
        let mut detected = HashSet::new();
        detected.insert(TerminalAgent::ClaudeCode.binary().to_string());
        detected.insert(TerminalAgent::GithubCopilot.binary().to_string());
        let fleets = [WsFleet {
            idx: 0,
            sessions: &sessions,
            detected: &detected,
        }];
        let rows = build_fleet_rows(&fleets, &HashMap::new(), std::time::Instant::now());
        assert_eq!(rows.len(), 2);
        let hooked: Vec<_> = rows.iter().filter(|r| r["hooked"] == true).collect();
        assert_eq!(hooked.len(), 1);
        assert_eq!(hooked[0]["tool"], "claude");
        let unhooked: Vec<_> = rows.iter().filter(|r| r["hooked"] == false).collect();
        assert_eq!(unhooked.len(), 1);
        assert_eq!(unhooked[0]["tool"], "copilot");
        assert_eq!(unhooked[0]["state"], "unknown_running");
        assert_eq!(unhooked[0]["pid"], serde_json::Value::Null);
        assert_eq!(unhooked[0]["reason"], "no_hook");
        assert_eq!(hooked[0]["reason"], serde_json::Value::Null);
    }

    #[test]
    fn surface_status_value_idle_when_no_session() {
        let v = surface_status_value(7, None, 99, std::time::Instant::now(), Some(4));
        assert_eq!(v["surface_id"], 7);
        assert_eq!(v["state"], "idle");
        assert_eq!(v["state_seq"], 4);
        assert_eq!(v["output_generation"], 99);
        assert!(v.get("tool").is_none());
        assert_eq!(v["hooked"], false);
    }

    #[test]
    fn surface_status_value_names_no_state_without_a_worker_projection() {
        let v = surface_status_value(7, None, 99, std::time::Instant::now(), None);
        assert!(v.get("state").is_none(), "{v}");
        assert!(v.get("state_seq").is_none(), "{v}");
        assert_eq!(v["hooked"], false);
        assert_eq!(v["output_generation"], 99);
    }

    #[test]
    fn surface_status_value_reports_session_state() {
        use crate::launcher::TerminalAgent;
        use crate::session::{AgentSession, AgentState};
        let s = AgentSession::new(TerminalAgent::Codex, AgentState::Thinking);
        let v = surface_status_value(7, Some(&s), 12, std::time::Instant::now(), None);
        assert_eq!(v["state"], "thinking");
        assert_eq!(v["tool"], "codex");
        assert_eq!(v["output_generation"], 12);
        assert_eq!(v["hooked"], true);
        assert_eq!(v["state_seq"], 0);
    }

    #[test]
    fn surface_status_value_is_hooked_only_for_hook_events_from_a_runtime_with_an_installer() {
        use crate::launcher::TerminalAgent;
        use crate::session::{AgentSession, AgentState, AgentStateSource};
        let mut screen = AgentSession::new(TerminalAgent::Gemini, AgentState::WaitingForInput);
        screen.source = AgentStateSource::Terminal;
        screen.state_seq = 5;
        let v = surface_status_value(7, Some(&screen), 3, std::time::Instant::now(), None);
        assert_eq!(v["hooked"], false);
        assert_eq!(v["state_seq"], 5);
        let mut pi = AgentSession::new(TerminalAgent::Pi, AgentState::Thinking);
        pi.source = AgentStateSource::Hook;
        let v = surface_status_value(7, Some(&pi), 3, std::time::Instant::now(), None);
        assert_eq!(
            v["hooked"], false,
            "a runtime without an installer is never hooked"
        );
    }
}
