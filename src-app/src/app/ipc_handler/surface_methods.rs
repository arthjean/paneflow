use super::*;

pub(crate) fn find_first_terminal(
    node: &LayoutTree,
    cx: &App,
) -> Option<gpui::Entity<TerminalView>> {
    match node {
        LayoutTree::Leaf(pane) => pane.read(cx).active_terminal_opt().cloned(),
        LayoutTree::Container { children, .. } => children
            .iter()
            .find_map(|child| find_first_terminal(&child.node, cx)),
    }
}

pub(crate) struct SurfaceLocation {
    pub workspace_idx: usize,
    pub pane: gpui::Entity<Pane>,
}

pub(crate) struct SurfaceMeta {
    pub surface_id: u64,
    pub name: String,
    pub workspace_id: Option<u64>,
}

struct SurfaceEntry {
    entity: Entity<TerminalView>,
    custom_name: Option<String>,
    title: String,
    cwd: Option<String>,
    cmd: Option<String>,
    agent: Option<String>,
    workspace_idx: usize,
}

fn workspace_surface_entries(workspaces: &[Workspace], cx: &App) -> Vec<SurfaceEntry> {
    let mut entries = Vec::new();
    for (ws_idx, ws) in workspaces.iter().enumerate() {
        for pane in ws.collect_panes() {
            for entity in pane.read(cx).terminals() {
                entries.push(surface_entry_for(entity.clone(), ws_idx, cx));
            }
        }
    }
    entries
}

fn surface_entry_for(entity: Entity<TerminalView>, workspace_idx: usize, cx: &App) -> SurfaceEntry {
    let ts = &entity.read(cx).terminal;
    SurfaceEntry {
        custom_name: ts.custom_name.as_deref().and_then(sanitize_pane_name),
        title: ts.title.clone(),
        cwd: ts.current_cwd.clone(),
        cmd: ts.foreground_command(),
        agent: crate::workspace::surface_naming::agent_for_surface_name(
            ts.detected_agent.map(|agent| agent.binary()),
            ts.agent_confirmed,
            ts.agent_declared_until,
            std::time::Instant::now(),
        )
        .map(str::to_string),
        workspace_idx,
        entity,
    }
}

fn requested_workspace_id(params: &serde_json::Value) -> Result<Option<u64>, JsonRpcError> {
    let Some(value) = params.get("workspace_id") else {
        return Ok(None);
    };
    value.as_u64().map(Some).ok_or_else(|| {
        JsonRpcError::invalid_params("'workspace_id' must be a non-negative integer")
    })
}

fn session_workspace_id(workspaces: &[Workspace], session: &str, cx: &App) -> Option<u64> {
    workspace_surface_entries(workspaces, cx)
        .iter()
        .find(|entry| entry.entity.read(cx).terminal.session_id.to_string() == session)
        .and_then(|entry| workspaces.get(entry.workspace_idx))
        .map(|workspace| workspace.id)
}

fn surfaces_named<'a>(
    surfaces: &'a [SurfaceMeta],
    name: &str,
    own_workspace: Option<u64>,
) -> Vec<&'a SurfaceMeta> {
    let named = || surfaces.iter().filter(|surface| surface.name == name);
    let own: Vec<_> = named()
        .filter(|surface| own_workspace.is_some() && surface.workspace_id == own_workspace)
        .collect();
    if own.is_empty() {
        named().collect()
    } else {
        own
    }
}

pub(crate) use paneflow_ipc_client::scrollback::fit_read_to_ipc_frame;

fn surface_read_value(
    text: String,
    returned: usize,
    total: usize,
    eof: bool,
    output_generation: u64,
    truncated: bool,
) -> serde_json::Value {
    serde_json::json!({
        "text": text,
        "lines": returned,
        "total_lines": total,
        "eof": eof,
        "output_generation": output_generation,
        "truncated": truncated,
    })
}

const RUNTIME_READ_TIMEOUT: Duration = Duration::from_secs(3);

const DEFAULT_READ_LINES: usize = 200;

const MAX_READ_LINES: usize = 4000;

pub(super) struct SurfaceReadRequest {
    pub(super) surface_id: u64,
    pub(super) lines: usize,
    pub(super) offset: usize,
    pub(super) fenced: bool,
    pub(super) output_generation: u64,
}

pub(super) fn answer_surface_read(
    backend: &crate::terminal::TerminalSessionBackend,
    request: &SurfaceReadRequest,
    timeout: Duration,
) -> serde_json::Value {
    let window = match backend.read_rows(request.lines, request.offset, timeout) {
        Ok(window) => window,
        Err(error) => return JsonRpcError::runtime_query(&error).into_value(),
    };
    let total = window.total_lines;
    if request.offset > total {
        return JsonRpcError::invalid_params(format!(
            "offset {} out of range (total_lines={total})",
            request.offset
        ))
        .into_value();
    }
    let header = request.fenced.then(|| {
        format!(
            "source=\"surface:{}\" total_lines=\"{total}\"",
            request.surface_id
        )
    });
    let page = fit_read_to_ipc_frame(
        window.lines.join("\n"),
        window.lines.len(),
        window.eof,
        header.as_deref(),
    );
    surface_read_value(
        page.text,
        page.lines,
        total,
        page.eof,
        request.output_generation,
        page.truncated,
    )
}

pub(super) fn surface_read_job(
    terminal: &Entity<TerminalView>,
    lines: usize,
    offset: usize,
    fenced: bool,
    cx: &App,
) -> IpcJob {
    let state = &terminal.read(cx).terminal;
    let backend = state.session_backend();
    let request = SurfaceReadRequest {
        surface_id: terminal.read(cx).surface_id(),
        lines,
        offset,
        fenced,
        output_generation: state.output_generation,
    };
    Box::new(move || answer_surface_read(&backend, &request, RUNTIME_READ_TIMEOUT))
}

pub(crate) fn sanitize_pane_name(raw: &str) -> Option<String> {
    const MAX_NAME_LEN: usize = 64;
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_LEN)
        .collect();
    let cleaned = crate::markdown::strip_bidi_zero_width(cleaned)
        .trim()
        .to_string();
    (!cleaned.is_empty()).then_some(cleaned)
}

pub(crate) struct WsFleet<'a> {
    pub(crate) idx: usize,
    pub(crate) sessions: &'a HashMap<u32, AgentSession>,
    pub(crate) detected: &'a HashSet<String>,
}

pub(crate) fn build_fleet_rows(
    workspaces: &[WsFleet],
    name_by_sid: &HashMap<u64, String>,
    now: std::time::Instant,
) -> Vec<serde_json::Value> {
    let mut rows: Vec<(usize, usize, u32, serde_json::Value)> = Vec::new();
    for ws in workspaces {
        let status = ai_types::workspace_agent_status(ws.sessions.values(), ws.detected);
        for (pid, s) in ws.sessions {
            let surface_name = s
                .surface_id
                .and_then(|sid| name_by_sid.get(&sid).map(String::as_str));
            rows.push((
                ws.idx,
                s.tool.display_rank(),
                *pid,
                serde_json::json!({
                    "pid": ai_types::process_id_of_session_key(*pid),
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
    session.source == crate::ai_types::AgentStateSource::Hook
        && session.tool.runtime().integration.hook_adapter
            != paneflow_agent_config::RuntimeHookAdapter::None
}

pub(crate) fn surface_status_value(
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

impl PaneFlowApp {
    pub(crate) fn collect_surface_meta(&self, cx: &App) -> Vec<SurfaceMeta> {
        let entries = workspace_surface_entries(&self.workspaces, cx);
        let inputs: Vec<(Option<String>, String, Option<String>)> = entries
            .iter()
            .map(|entry| {
                let base = crate::workspace::surface_naming::surface_base_name(
                    entry.agent.as_deref(),
                    entry.cmd.as_deref(),
                    Some(entry.title.as_str()).filter(|t| !t.is_empty()),
                );
                (entry.custom_name.clone(), base, entry.cwd.clone())
            })
            .collect();
        entries
            .iter()
            .zip(crate::workspace::surface_naming::resolve_surface_names(
                &inputs,
            ))
            .map(|(entry, name)| SurfaceMeta {
                surface_id: entry.entity.read(cx).surface_id(),
                name,
                workspace_id: self.workspace_id_for_workspace_idx(entry.workspace_idx),
            })
            .collect()
    }

    fn find_surface_terminal_by_id(&self, surface_id: u64) -> Option<Entity<TerminalView>> {
        self.terminal_for_surface(surface_id)
    }

    fn surface_workspace_idx(&self, surface_id: u64) -> Option<usize> {
        self.locate_surface(surface_id)
            .map(|location| location.workspace_idx)
    }

    pub(crate) fn workspace_id_for_workspace_idx(&self, idx: usize) -> Option<u64> {
        self.workspaces.get(idx).map(|workspace| workspace.id)
    }

    fn resolve_surface_within(
        &self,
        params: &serde_json::Value,
        own_workspace: Option<u64>,
        cx: &App,
    ) -> Result<gpui::Entity<TerminalView>, JsonRpcError> {
        let surface_id = opt_u64(params, "surface_id")?;
        let name = opt_str(params, "name")?;
        if let Some(sid) = surface_id {
            return self.find_surface_terminal_by_id(sid).ok_or_else(|| {
                JsonRpcError::invalid_params(format!("surface_id {sid} not found"))
            });
        }
        if let Some(name) = name.filter(|n| !n.is_empty()) {
            let meta = self.collect_surface_meta(cx);
            let matches = surfaces_named(&meta, name, own_workspace);
            match matches.as_slice() {
                [one] => {
                    let sid = one.surface_id;
                    return self.find_surface_terminal_by_id(sid).ok_or_else(|| {
                        JsonRpcError::invalid_params(format!("surface '{name}' vanished"))
                    });
                }
                [] => {
                    let available: Vec<&str> = meta.iter().map(|m| m.name.as_str()).collect();
                    return Err(JsonRpcError::invalid_params(format!(
                        "no surface named '{name}'; available: [{}]",
                        available.join(", ")
                    )));
                }
                many => {
                    let ids: Vec<String> = many.iter().map(|m| m.surface_id.to_string()).collect();
                    return Err(JsonRpcError::invalid_params(format!(
                        "surface name '{name}' is ambiguous across {} surfaces (ids: {}); pass surface_id",
                        many.len(),
                        ids.join(", ")
                    )));
                }
            }
        }
        if let Some(ws) = self.active_workspace()
            && let Some(root) = &ws.active_tab().root
            && let Some(t) = find_first_terminal(root, cx)
        {
            return Ok(t);
        }
        Err(JsonRpcError::invalid_params("no surface available"))
    }

    fn resolve_readable_surface(
        &self,
        params: &serde_json::Value,
        cx: &App,
    ) -> Result<gpui::Entity<TerminalView>, JsonRpcError> {
        let caller = opt_str(params, "scope_session")?;
        let own_workspace =
            caller.and_then(|session| session_workspace_id(&self.workspaces, session.trim(), cx));
        let terminal = self.resolve_surface_within(params, own_workspace, cx)?;
        if caller.is_none()
            && let Some(expected) = requested_workspace_id(params)?
        {
            let surface_id = terminal.read(cx).surface_id();
            let actual = self
                .surface_workspace_idx(surface_id)
                .and_then(|idx| self.workspace_id_for_workspace_idx(idx));
            if actual != Some(expected) {
                return Err(JsonRpcError::invalid_params(format!(
                    "surface_id {surface_id} not found in workspace_id {expected}"
                )));
            }
        }
        Ok(terminal)
    }

    pub(super) fn surface_read_reply(&self, params: &serde_json::Value, cx: &App) -> IpcReply {
        let (lines, offset, fenced) = match (
            opt_usize(params, "lines"),
            opt_usize(params, "offset"),
            opt_bool(params, "fenced"),
        ) {
            (Ok(lines), Ok(offset), Ok(fenced)) => (lines, offset, fenced),
            (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => {
                return IpcReply::Ready(error.into_value());
            }
        };
        let terminal = match self.resolve_readable_surface(params, cx) {
            Ok(terminal) => terminal,
            Err(error) => return IpcReply::Ready(error.into_value()),
        };
        let lines = lines.map_or(DEFAULT_READ_LINES, |n| n.clamp(1, MAX_READ_LINES));
        let offset = offset.unwrap_or(0);
        let fenced = fenced.unwrap_or_else(|| self.cached_config.ai_injection_fence_enabled());
        IpcReply::Deferred(surface_read_job(&terminal, lines, offset, fenced, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn a_moved_tab_takes_its_session_to_the_destination_workspace(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;

        let cx = cx.add_empty_window();
        let session = paneflow_config::schema::SessionId::new();
        let terminal = cx.new(|cx| TerminalView::display_only_for_test(1, cx));
        terminal.update(cx, |view, _| view.terminal.session_id = session.clone());
        let other = cx.new(|cx| TerminalView::display_only_for_test(1, cx));
        let pane = cx.new(|cx| crate::pane::Pane::new(terminal.clone(), 1, cx));
        let other_pane = cx.new(|cx| crate::pane::Pane::new(other, 1, cx));
        let tab = |name: &str, pane| crate::workspace::Tab::new(name, Some(LayoutTree::Leaf(pane)));

        let before = vec![
            Workspace::restored_with_id(
                1,
                "a",
                Default::default(),
                vec![tab("t", pane.clone())],
                0,
            ),
            Workspace::restored_with_id(
                2,
                "b",
                Default::default(),
                vec![tab("o", other_pane.clone())],
                0,
            ),
        ];
        let workspace = cx.update(|_, cx| session_workspace_id(&before, session.as_str(), cx));
        assert_eq!(workspace, Some(1));

        let after = vec![
            Workspace::restored_with_id(1, "a", Default::default(), vec![], 0),
            Workspace::restored_with_id(
                2,
                "b",
                Default::default(),
                vec![tab("o", other_pane), tab("t", pane)],
                0,
            ),
        ];
        let workspace = cx.update(|_, cx| session_workspace_id(&after, session.as_str(), cx));
        assert_eq!(workspace, Some(2));
    }

    #[gpui::test]
    fn paginate_total_drives_us025_offset_guard(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let terminal = display_terminal(cx);
        write_terminal(&terminal, b"a\nb\nc\n", cx);
        let backend = backend_of(&terminal, cx);
        let read_at = |offset: usize| {
            promote_response(
                answer_surface_read(
                    &backend,
                    &SurfaceReadRequest {
                        offset,
                        ..read_request(2)
                    },
                    Duration::from_secs(5),
                ),
                serde_json::json!(1),
            )
        };
        let total = read_at(0)["result"]["total_lines"]
            .as_u64()
            .expect("total_lines") as usize;
        assert!(total >= 3);

        let at_top = read_at(total);
        assert!(
            at_top.get("error").is_none(),
            "offset == total is in range: {at_top}"
        );
        assert_eq!(at_top["result"]["total_lines"], total);

        let past = read_at(total + 1);
        assert_eq!(past["error"]["code"], -32602, "{past}");
    }

    #[test]
    fn surface_read_value_carries_output_generation() {
        let v = super::surface_read_value("hello\nworld".to_string(), 2, 10, false, 42, false);
        assert_eq!(v["text"], "hello\nworld");
        assert_eq!(v["lines"], 2);
        assert_eq!(v["total_lines"], 10);
        assert_eq!(v["eof"], false);
        assert_eq!(v["output_generation"], 42);
        assert_eq!(v["truncated"], false);
    }

    #[test]
    fn a_name_is_looked_up_in_the_callers_workspace_then_in_every_other_one() {
        let surface = |surface_id, name: &str, workspace_id| super::SurfaceMeta {
            surface_id,
            name: name.to_string(),
            workspace_id: Some(workspace_id),
        };
        let surfaces = [
            surface(1, "shell", 42),
            surface(2, "shell", 43),
            surface(3, "logs", 43),
        ];
        let found = |name, own| {
            super::surfaces_named(&surfaces, name, own)
                .iter()
                .map(|surface| surface.surface_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(found("shell", Some(42)), [1]);
        assert_eq!(found("logs", Some(42)), [3]);
        assert_eq!(found("shell", None), [1, 2]);
        assert_eq!(found("shell", Some(0)), [1, 2]);
        assert!(found("missing", Some(42)).is_empty());
    }

    #[test]
    fn surface_status_value_exposes_last_result() {
        use crate::agent_launcher::TerminalAgent;
        use crate::ai_types::{AgentSession, AgentState};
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
        use crate::agent_launcher::TerminalAgent;
        use crate::ai_types::{AgentSession, AgentState};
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
        use crate::agent_launcher::TerminalAgent;
        use crate::ai_types::{AgentSession, AgentState, surface_session_key};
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
        use crate::agent_launcher::TerminalAgent;
        use crate::ai_types::{AgentSession, AgentState};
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
        use crate::agent_launcher::TerminalAgent;
        use crate::ai_types::{AgentSession, AgentState};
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
        use crate::agent_launcher::TerminalAgent;
        use crate::ai_types::{AgentSession, AgentState, AgentStateSource};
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

    #[gpui::test]
    fn a_refused_pty_write_is_reported_instead_of_sent(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let terminal = display_terminal(cx);
        cx.update(|_, cx| {
            let view = terminal.read(cx);
            assert_eq!(view.write_text("ok"), Ok(()));
            assert_eq!(
                view.write_text(""),
                Err(crate::terminal::view::INPUT_REJECTED)
            );
        });
        terminal.update(cx, |view, _| {
            view.terminal.host_link = crate::terminal::host_link::HostLinkState::Reconnecting;
        });
        cx.update(|_, cx| {
            let view = terminal.read(cx);
            assert_eq!(
                view.write_text("lost"),
                Err(crate::terminal::view::INPUT_REJECTED)
            );
        });
    }

    #[gpui::test]
    fn program_writes_reach_the_host_as_program_input_and_keyboard_text_as_typed(
        cx: &mut gpui::TestAppContext,
    ) {
        use paneflow_host::InputOrigin;
        let cx = cx.add_empty_window();
        let terminal = display_terminal(cx);
        cx.update(|_, cx| {
            let view = terminal.read(cx);
            assert_eq!(view.write_text("typed"), Ok(()));
            assert_eq!(view.write_program_text("sent"), Ok(()));
            view.send_text("\r");
            assert_eq!(
                view.terminal.queued_input_origins_for_test(),
                [
                    InputOrigin::Typed,
                    InputOrigin::Program,
                    InputOrigin::Program,
                ]
            );
        });
    }

    #[gpui::test]
    fn a_pane_carries_the_title_owner_foreground_and_records_the_host_published(
        cx: &mut gpui::TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        let terminal = display_terminal(cx);
        let session = cx.update(|_, cx| terminal.read(cx).terminal.session_id.clone());
        let facts = serde_json::json!({
            "title_owner": {"pid": 4242, "name": "claude"},
            "foreground": {"pid": 4243, "name": "node", "argv0": "node", "cwd": "/repo"},
            "program_records": [
                {"id": "", "state": "idle", "updated_at_ms": 1_797_000_000_000_u64, "owner_pid": 4242},
                {"id": "build", "state": "blocked", "kind": "question", "progress": 40, "app": "cargo",
                 "title": "Build!", "msg": "compiling", "updated_at_ms": 1_797_000_000_001_u64, "owner_pid": 4242},
            ],
        });
        let event = serde_json::json!({
            "type": "event",
            "session": session.to_string(),
            "title": "Claude is thinking",
            "agent": null,
            "declared_status": null,
            "facts": facts,
        });
        let row = crate::app::host_agents::row_from_event(&session, &event).expect("a row");
        assert!(
            crate::app::host_agents::row_from_snapshot(&serde_json::json!({
                "session": session.to_string(),
                "title": "Claude is thinking",
                "facts": facts,
            }))
            .is_some_and(|attached| attached.pane_facts == row.pane_facts
                && attached.program_title == row.program_title),
            "a reattached desktop reads the same facts from the snapshot"
        );

        terminal.update(cx, |view, _| {
            crate::app::declared_status::PaneHostFacts::from_row(Some(&row))
                .apply(&mut view.terminal);
        });

        let (program_title, facts_applied) = cx.update(|_, cx| {
            let terminal = &terminal.read(cx).terminal;
            (
                terminal.program_title.clone(),
                serde_json::to_value(&terminal.pane_facts).expect("facts serialize"),
            )
        });
        assert_eq!(program_title.as_deref(), Some("Claude is thinking"));
        assert_eq!(
            facts_applied["title_owner"],
            serde_json::json!({"pid": 4242, "name": "claude"})
        );
        assert_eq!(
            facts_applied["foreground"],
            serde_json::json!({"pid": 4243, "name": "node", "argv0": "node", "cwd": "/repo"})
        );
        assert_eq!(facts_applied["program_records"], facts["program_records"]);
    }

    fn listed_title(cx: &mut gpui::VisualTestContext, terminal: &Entity<TerminalView>) -> String {
        cx.update(|_, cx| crate::pane::Pane::terminal_surface_title(terminal, cx))
    }

    fn publish_facts(
        cx: &mut gpui::VisualTestContext,
        terminal: &Entity<TerminalView>,
        title: Option<&str>,
        facts: serde_json::Value,
    ) {
        let session = cx.update(|_, cx| terminal.read(cx).terminal.session_id.clone());
        let row = crate::app::host_agents::row_from_snapshot(&serde_json::json!({
            "session": session.to_string(),
            "live": true,
            "title": title,
            "facts": facts,
        }))
        .expect("a row");
        terminal.update(cx, |view, _| {
            view.terminal.reported_cwd = None;
            crate::app::declared_status::PaneHostFacts::from_row(Some(&row))
                .apply(&mut view.terminal);
        });
    }

    fn under_home(parts: &[&str]) -> String {
        let mut path = std::path::PathBuf::from(crate::pane_text::home_text().expect("a home"));
        path.extend(parts);
        path.to_string_lossy().into_owned()
    }

    fn tilde(parts: &[&str]) -> String {
        let separator = std::path::MAIN_SEPARATOR.to_string();
        std::iter::once("~")
            .chain(parts.iter().copied())
            .collect::<Vec<_>>()
            .join(&separator)
    }

    fn shell_name() -> &'static str {
        if cfg!(windows) { "pwsh.exe" } else { "bash" }
    }

    fn set_prefer_generated_titles(cx: &mut gpui::VisualTestContext, value: bool) {
        cx.update(|_, cx| {
            let config = crate::config_writer::with_field(
                &paneflow_config::schema::PaneFlowConfig::default(),
                true,
                "prefer_generated_titles",
                serde_json::json!(value),
            )
            .expect("valid setting");
            crate::config_snapshot::publish(&config, cx);
        });
    }

    #[gpui::test]
    fn a_pane_title_names_a_pane_by_its_user_name_and_ignores_a_blank_one(
        cx: &mut gpui::TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        let terminal = display_terminal(cx);
        publish_facts(cx, &terminal, Some("Exploration"), serde_json::json!({}));
        terminal.update(cx, |view, _| {
            view.terminal.custom_name = Some("api".to_string())
        });
        assert_eq!(listed_title(cx, &terminal), "api");
        terminal.update(cx, |view, _| {
            view.terminal.custom_name = Some("   ".to_string())
        });
        let title = listed_title(cx, &terminal);
        assert_ne!(title.trim(), "");
        assert_eq!(title, "Exploration");
    }

    #[gpui::test]
    fn a_pane_title_shows_a_program_title_even_after_its_owner_exits(
        cx: &mut gpui::TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        let terminal = display_terminal(cx);
        publish_facts(
            cx,
            &terminal,
            Some("Exploration du r\u{e9}sum\u{e9}"),
            serde_json::json!({"title_owner": {"pid": 4242, "name": "claude"},
                               "foreground": {"pid": 4242, "name": "claude"}}),
        );
        assert_eq!(
            listed_title(cx, &terminal),
            "Exploration du r\u{e9}sum\u{e9}"
        );

        let cwd = under_home(&["dev"]);
        publish_facts(
            cx,
            &terminal,
            Some("Exploration du r\u{e9}sum\u{e9}"),
            serde_json::json!({"title_owner": {"pid": 4242, "name": "claude"},
                               "foreground": {"pid": 77, "name": shell_name(), "cwd": cwd}}),
        );
        assert_eq!(
            listed_title(cx, &terminal),
            "Exploration du r\u{e9}sum\u{e9}"
        );
    }

    #[gpui::test]
    fn a_pane_title_hides_a_shell_title_unless_generated_titles_are_not_preferred(
        cx: &mut gpui::TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        let terminal = display_terminal(cx);
        let cwd = under_home(&["dev", "x"]);
        let facts = serde_json::json!({
            "title_owner": {"pid": 77, "name": shell_name()},
            "foreground": {"pid": 77, "name": shell_name(), "cwd": cwd},
        });
        publish_facts(cx, &terminal, Some("PS prompt title"), facts);
        let shell = shell_name().trim_end_matches(".exe");
        assert_eq!(
            listed_title(cx, &terminal),
            format!("{shell} {}", tilde(&["dev", "x"]))
        );
        set_prefer_generated_titles(cx, false);
        assert_eq!(listed_title(cx, &terminal), "PS prompt title");
        set_prefer_generated_titles(cx, true);
        assert_eq!(
            listed_title(cx, &terminal),
            format!("{shell} {}", tilde(&["dev", "x"]))
        );
    }

    #[gpui::test]
    fn a_pane_title_names_a_recognized_program_by_its_catalog_name(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let terminal = display_terminal(cx);
        let claude = crate::agent_launcher::TerminalAgent::from_binary("claude").expect("claude");
        let cwd = under_home(&["web"]);
        publish_facts(
            cx,
            &terminal,
            None,
            serde_json::json!({"foreground": {"pid": 9, "name": "node", "cwd": cwd}}),
        );
        assert_eq!(
            listed_title(cx, &terminal),
            format!("node {}", tilde(&["web"]))
        );
        terminal.update(cx, |view, _| view.terminal.detected_agent = Some(claude));
        assert!(listed_title(cx, &terminal).starts_with("Claude Code "));

        let fx = crate::agent_launcher::TerminalAgent::from_status_app("fx").expect("fx");
        terminal.update(cx, |view, _| view.terminal.detected_agent = None);
        publish_facts(
            cx,
            &terminal,
            None,
            serde_json::json!({"foreground": {"pid": 9, "name": "node", "cwd": cwd},
                               "program_records": [{"id": "", "state": "idle", "app": "fx",
                                                    "updated_at_ms": 1, "owner_pid": 9}]}),
        );
        assert!(listed_title(cx, &terminal).starts_with(&format!("{} ", fx.display_name())));
    }

    #[gpui::test]
    fn a_pane_title_reads_the_reported_directory_then_the_program_s_own(
        cx: &mut gpui::TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        let terminal = display_terminal(cx);
        let web = under_home(&["web"]);
        publish_facts(
            cx,
            &terminal,
            None,
            serde_json::json!({"foreground": {"pid": 9, "name": "node.exe", "cwd": web}}),
        );
        terminal.update(cx, |view, _| {
            view.terminal.current_cwd = Some(under_home(&["dev"]));
        });
        assert_eq!(
            listed_title(cx, &terminal),
            format!("node {}", tilde(&["web"])),
            "the spawn directory is no report: the program's own directory wins"
        );
        terminal.update(cx, |view, _| {
            view.terminal.reported_cwd = Some(under_home(&["dev", "x"]));
        });
        assert_eq!(
            listed_title(cx, &terminal),
            format!("node {}", tilde(&["dev", "x"])),
            "an OSC 7 report wins over the probed working directory"
        );
    }

    #[cfg(windows)]
    #[gpui::test]
    fn a_pane_title_ignores_the_console_s_executable_path_title(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let terminal = display_terminal(cx);
        let dev = under_home(&["dev"]);
        publish_facts(
            cx,
            &terminal,
            Some("C:\\Program Files\\PowerShell\\7\\pwsh.exe"),
            serde_json::json!({"title_owner": {"pid": 5, "name": "starship.exe"},
                               "foreground": {"pid": 4, "name": "pwsh.exe", "cwd": dev}}),
        );
        assert_eq!(
            listed_title(cx, &terminal),
            format!("pwsh {}", tilde(&["dev"]))
        );
    }

    #[gpui::test]
    fn a_pane_title_falls_back_to_the_program_alone_then_to_shell(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let terminal = display_terminal(cx);
        publish_facts(
            cx,
            &terminal,
            None,
            serde_json::json!({"foreground": {"pid": 9, "name": "htop"}}),
        );
        assert_eq!(listed_title(cx, &terminal), "htop");
        publish_facts(cx, &terminal, None, serde_json::json!({}));
        assert_eq!(
            listed_title(cx, &terminal),
            crate::pane_text::NO_PROGRAM_TEXT
        );
    }

    #[gpui::test]
    fn a_pane_title_writes_directories_home_relative_and_wsl_paths_as_linux_paths(
        cx: &mut gpui::TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        let terminal = display_terminal(cx);
        let home = crate::pane_text::home_text().expect("a home").to_string();
        let mut cases = vec![
            (
                if cfg!(windows) {
                    swap_case(&home)
                } else {
                    home.clone()
                },
                " ~".to_string(),
            ),
            (under_home(&["dev", "x"]), tilde(&["dev", "x"])),
        ];
        if cfg!(windows) {
            cases.extend([
                (
                    "\\\\wsl.localhost\\Ubuntu\\home\\a\\x".to_string(),
                    "~/x".to_string(),
                ),
                ("\\\\wsl$\\Ubuntu\\etc".to_string(), "/etc".to_string()),
                ("D:\\work".to_string(), "D:\\work".to_string()),
            ]);
        } else {
            cases.push(("/opt/work".to_string(), "/opt/work".to_string()));
        }
        for (cwd, ending) in cases {
            publish_facts(
                cx,
                &terminal,
                None,
                serde_json::json!({"foreground": {"pid": 9, "name": shell_name(), "cwd": cwd}}),
            );
            let title = listed_title(cx, &terminal);
            assert!(title.ends_with(&ending), "{cwd}: {title}");
        }
    }

    fn swap_case(text: &str) -> String {
        text.chars()
            .map(|c| {
                if c.is_ascii_uppercase() {
                    c.to_ascii_lowercase()
                } else {
                    c.to_ascii_uppercase()
                }
            })
            .collect()
    }

    fn display_terminal(cx: &mut gpui::VisualTestContext) -> Entity<TerminalView> {
        use gpui::AppContext as _;
        cx.new(|cx| TerminalView::display_only_for_test(1, cx))
    }

    fn write_terminal(
        terminal: &Entity<TerminalView>,
        bytes: &[u8],
        cx: &mut gpui::VisualTestContext,
    ) {
        cx.update(|_, cx| terminal.read(cx).terminal.write_output(bytes));
    }

    fn backend_of(
        terminal: &Entity<TerminalView>,
        cx: &mut gpui::VisualTestContext,
    ) -> crate::terminal::TerminalSessionBackend {
        cx.update(|_, cx| terminal.read(cx).terminal.session_backend())
    }

    fn read_request(lines: usize) -> SurfaceReadRequest {
        SurfaceReadRequest {
            surface_id: 1,
            lines,
            offset: 0,
            fenced: false,
            output_generation: 0,
        }
    }

    #[gpui::test]
    fn surface_reads_are_prepared_without_waiting_on_a_stalled_runtime(
        cx: &mut gpui::TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        let terminal = display_terminal(cx);
        write_terminal(&terminal, b"alpha\nbravo needle\ncharlie\n", cx);
        let held = backend_of(&terminal, cx).hold_runtime_for_test();

        let read_job = cx.update(|_, cx| surface_read_job(&terminal, 10, 0, false, cx));
        assert!(
            held.still_held(),
            "the GPUI-thread part waited for the held runtime"
        );

        let (read_tx, read_rx) = std::sync::mpsc::channel();
        answer_off_thread(read_job, read_tx).detach();
        assert!(
            read_rx.try_recv().is_err(),
            "the deferred answer waits for the runtime"
        );
        held.release();
        let read = read_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the deferred read answers once the runtime resumes");

        assert_eq!(read["text"], "alpha\nbravo needle\ncharlie");
        assert_eq!(read["total_lines"], 3);
    }

    #[gpui::test]
    fn a_runtime_timeout_is_a_jsonrpc_error_not_an_empty_result(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let terminal = display_terminal(cx);
        write_terminal(&terminal, b"some output\n", cx);
        let backend = backend_of(&terminal, cx);
        backend.stall_runtime_for_test(Duration::from_millis(700));
        let timeout = Duration::from_millis(100);

        let read = promote_response(
            answer_surface_read(&backend, &read_request(50), timeout),
            serde_json::json!(1),
        );
        assert!(read.get("result").is_none(), "{read}");
        assert_eq!(read["error"]["code"], JsonRpcError::REQUEST_TIMED_OUT);
        assert!(
            read["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("did not answer within 100 ms")),
            "{read}"
        );
    }

    #[gpui::test]
    fn a_deferred_answer_to_a_departed_client_ends_without_panicking(
        cx: &mut gpui::TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        let terminal = display_terminal(cx);
        write_terminal(&terminal, b"output\n", cx);
        backend_of(&terminal, cx).stall_runtime_for_test(Duration::from_millis(200));
        let job = cx.update(|_, cx| surface_read_job(&terminal, 10, 0, false, cx));
        let (response_tx, response_rx) = std::sync::mpsc::channel();
        drop(response_rx);

        smol::block_on(answer_off_thread(job, response_tx));
    }

    #[gpui::test]
    fn the_read_budget_covers_the_serialized_envelope(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let terminal = display_terminal(cx);
        let row = "\"\\".repeat(40);
        let rows = (paneflow_ipc_client::scrollback::MAX_IPC_TEXT_BYTES / row.len()) + 8;
        let output: String = (0..rows).map(|_| format!("{row}\n")).collect();
        write_terminal(&terminal, output.as_bytes(), cx);
        let backend = backend_of(&terminal, cx);

        let value = answer_surface_read(
            &backend,
            &read_request(MAX_READ_LINES),
            Duration::from_secs(5),
        );
        let kept = value["text"]
            .as_str()
            .unwrap()
            .lines()
            .filter(|line| *line == row)
            .count();
        assert!(kept < rows, "the oldest rows were dropped");
        assert_eq!(value["eof"], false);
        assert_eq!(value["lines"], kept);
        let envelope = serde_json::to_string(&promote_response(value, serde_json::json!(5)))
            .expect("serialize");

        assert!(
            envelope.len() < paneflow_ipc_client::MAX_FRAME_BYTES,
            "the envelope is {} bytes",
            envelope.len()
        );
        assert!(envelope.contains("\"truncated\":true"));
    }
}
