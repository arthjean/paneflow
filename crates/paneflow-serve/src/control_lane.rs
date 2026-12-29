mod builtin;
mod targets;

pub use builtin::{runs_on_server, server_actions, starts_at_the_focused_pane};

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Instant;

use paneflow_api::Principal;
use paneflow_api::methods::clients::{ClientScriptSource, ScriptSet};
use paneflow_api::methods::config::KeyBindingRow;
use paneflow_api::methods::host::{ClientActionParams, LayoutLimits, PerformOrigin};
use paneflow_host::worker_lane::{
    BindingOutcome, BindingRequest, FrameSink, LaneCaller, LaneError, ScriptStopped,
    SurfaceTicketIssuer, TeamSplit, Voice, WorkerLane,
};
use paneflow_wire::OrderHold;
use serde_json::Value;

use crate::client_scripts::Script;
use crate::config_runtime::Shortcuts;
use crate::layout_authority::ConnectionId;
use crate::server::Worker;
use crate::surface_types::Running;
use crate::surface_types::callers::Asking;

pub struct ControlLane {
    build_id: String,
    worker: Weak<Worker>,
    clients: Mutex<Clients>,
}

#[derive(Default)]
struct Clients {
    connections: HashMap<String, ConnectionId>,
    departed: VecDeque<String>,
}

const DEPARTED_REMEMBERED: usize = 1024;
const ONE_CALL_CLIENT: &str = "call:";

impl Clients {
    fn stays_connected(&self, client: &str) -> bool {
        !client.starts_with(ONE_CALL_CLIENT) && !self.departed.iter().any(|gone| gone == client)
    }

    fn depart(&mut self, client: &str) -> Option<ConnectionId> {
        if self.stays_connected(client) {
            self.departed.push_back(client.to_string());
            if self.departed.len() > DEPARTED_REMEMBERED {
                self.departed.pop_front();
            }
        }
        self.connections.remove(client)
    }
}

impl ControlLane {
    pub fn new(worker: &Arc<Worker>) -> Self {
        Self {
            build_id: crate::server_copy::running_build_id(&worker.home)
                .unwrap_or_else(|| worker.identity.build_id.clone()),
            worker: Arc::downgrade(worker),
            clients: Mutex::default(),
        }
    }

    fn connection_of(&self, worker: &Worker, caller: &LaneCaller<'_>) -> ConnectionId {
        let mut clients = self.clients.lock().unwrap_or_else(PoisonError::into_inner);
        let known = clients.connections.get(caller.client_id).copied();
        if let Some(connection) = known
            && (matches!(caller.principal, Principal::Unverified { .. })
                || !matches!(
                    worker.principal_of(connection),
                    Principal::Unverified { .. }
                ))
        {
            return connection;
        }
        let connection = known.unwrap_or_else(crate::server::next_connection);
        worker.admit_connection(
            connection,
            caller.principal.clone(),
            caller.client_id,
            caller.peer,
            caller.user.as_deref(),
        );
        if known.is_none() && clients.stays_connected(caller.client_id) {
            worker.layout.arrive(connection);
        }
        clients
            .connections
            .insert(caller.client_id.to_string(), connection);
        connection
    }

    fn dispatch(
        &self,
        caller: &LaneCaller<'_>,
        method: &str,
        params: Value,
        capabilities: (
            Option<SurfaceTicketIssuer>,
            Option<Arc<paneflow_host::stream::LaunchOutput>>,
        ),
    ) -> Result<Value, LaneError> {
        let worker = self.worker()?;
        if WORKSPACE_READS.contains(&method) {
            return read_workspaces(&worker, caller.principal, method);
        }
        let connection = self.connection_of(&worker, caller);
        crate::registry::registry()
            .and_then(|registry| registry.reply(&worker, method, &params, connection, capabilities))
            .map_err(lane_error)
    }
}

pub const WORKSPACE_READS: &[&str] = &["workspace.list", "workspace.current"];

fn workspace_value(
    index: usize,
    workspace: &paneflow_layout::Workspace,
    config: &paneflow_config::schema::PaneFlowConfig,
) -> Value {
    let panes: usize = workspace
        .tabs
        .iter()
        .map(paneflow_layout::Tab::slot_count)
        .sum();
    let space = workspace
        .space
        .as_ref()
        .and_then(|id| config.space(id))
        .map_or(
            Value::Null,
            |space| serde_json::json!({"id": space.id, "name": space.name}),
        );
    serde_json::json!({
        "workspace_id": workspace.id.get(),
        "index": index,
        "title": workspace.title,
        "cwd": workspace.cwd,
        "panes": panes,
        "space": space,
    })
}

pub(crate) fn read_workspaces(
    worker: &Worker,
    principal: &paneflow_api::Principal,
    method: &str,
) -> Result<Value, LaneError> {
    let (state, revisions, events) = worker.layout.listed();
    worker.append_layout_events(events);
    let config = paneflow_config::loader::load_config_from_path(&paneflow_home::config_path_in(
        &worker.home,
    ));
    if method == "workspace.list" {
        let list: Vec<Value> = state
            .workspaces
            .iter()
            .enumerate()
            .map(|(index, workspace)| {
                let mut value = workspace_value(index, workspace, &config);
                value["active"] = Value::Bool(index == state.active_workspace);
                value["revision"] = Value::from(
                    revisions
                        .get(&workspace.id.get())
                        .copied()
                        .unwrap_or_default(),
                );
                value
            })
            .collect();
        return Ok(serde_json::json!({"workspaces": list}));
    }
    let index = match principal {
        paneflow_api::Principal::Pane { workspace, .. } => state
            .workspaces
            .iter()
            .position(|candidate| {
                candidate
                    .extras
                    .durable_id
                    .as_ref()
                    .map(ToString::to_string)
                    .as_ref()
                    == workspace.as_ref()
            })
            .ok_or_else(|| LaneError {
                code: paneflow_host::worker_lane::ERR_NOT_FOUND,
                message: format!(
                    "the workspace of this pane ({}) is not in the server's layout",
                    workspace.as_deref().unwrap_or("none")
                ),
                data: None,
            })?,
        _ => state.active_workspace,
    };
    Ok(state
        .workspaces
        .get(index)
        .map_or(Value::Null, |workspace| {
            workspace_value(index, workspace, &config)
        }))
}

fn lane_error(error: crate::registry::ServeError) -> LaneError {
    LaneError {
        code: error.code,
        message: error.message,
        data: error.data,
    }
}

fn origin_name(origin: PerformOrigin) -> &'static str {
    match origin {
        PerformOrigin::Key => "key",
        PerformOrigin::Palette => "palette",
        PerformOrigin::Api => "api",
        PerformOrigin::Cli => "cli",
    }
}

fn type_without_a_process(
    worker: &Worker,
    surface: u64,
    asked: Option<u64>,
) -> Option<(u64, String)> {
    worker
        .layout
        .type_without_a_session(paneflow_layout::SurfaceId(surface))
        .filter(|(workspace, type_name)| {
            asked.is_none_or(|asked| asked == *workspace) && !worker.surfaces.is_process(type_name)
        })
}

fn ready_in(
    worker: &Worker,
    surface: u64,
    asked: Option<u64>,
) -> Result<Option<(u64, Running)>, crate::registry::ServeError> {
    let Some((workspace, type_name)) = type_without_a_process(worker, surface, asked) else {
        return Ok(None);
    };
    match worker.surfaces.ready(surface, &type_name) {
        Ok(running) => Ok(Some((workspace, running))),
        Err(error) if error.code == paneflow_host::protocol::ERR_SESSION_NOT_LIVE => Ok(None),
        Err(error) => Err(error),
    }
}

impl ControlLane {
    fn known_connection(&self, client_id: &str) -> Option<ConnectionId> {
        self.clients
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .connections
            .get(client_id)
            .copied()
    }

    fn script_of(&self, worker: &Worker, client_id: &str) -> Option<(Arc<Script>, Arc<Shortcuts>)> {
        let connection = self.known_connection(client_id)?;
        let script = worker.config.scripts.of(connection)?;
        let shortcuts = worker.config.shortcuts_with(&script, connection);
        Some((script, shortcuts))
    }

    fn worker(&self) -> Result<Arc<Worker>, LaneError> {
        self.worker.upgrade().ok_or_else(|| LaneError {
            code: crate::protocol::ERR_INTERNAL,
            message: "the Paneflow server is stopping".to_string(),
            data: None,
        })
    }

    fn run_binding(
        &self,
        worker: &Arc<Worker>,
        caller: &LaneCaller<'_>,
        (workspace, surface): (u64, u64),
        revision: u64,
        binding: paneflow_api::methods::config::KeyBindingRow,
        asked: Option<&ClientActionParams>,
    ) -> Result<BindingOutcome, LaneError> {
        use paneflow_api::methods::config::{
            BindingTarget, InvokeContext, InvokeParams, RunStatus,
        };
        use serde_json::json;

        if surface == 0
            && *caller.principal != paneflow_api::Principal::Window
            && !(binding.target == BindingTarget::Builtin && builtin::is_client(&binding.action))
        {
            return Err(LaneError {
                code: paneflow_host::worker_lane::ERR_NOT_FOUND,
                message: "a server action requires a terminal surface".into(),
                data: None,
            });
        }
        if binding.target == BindingTarget::Builtin {
            let client = self.connection_of(worker, caller);
            let at = (workspace, surface);
            return builtin::dispatch(worker, caller.principal, client, at, binding);
        }
        let connection = self.connection_of(worker, caller);
        let origin = asked
            .and_then(|asked| asked.origin)
            .unwrap_or(PerformOrigin::Key);
        let servers = asked.map(|asked| asked.servers.clone()).unwrap_or_default();
        let params = InvokeParams {
            name: binding.action,
            args: binding.args,
            ctx: Some(InvokeContext {
                origin: Some(origin_name(origin).into()),
                workspace_id: Some(workspace),
                surface_id: Some(surface).filter(|surface| *surface != 0),
                client_id: (!servers.is_empty()).then(|| caller.client_id.to_string()),
                server: asked.and_then(|asked| asked.server.clone()),
                servers,
                ..InvokeContext::default()
            }),
            wait_ms: None,
        };
        match worker.run_action(
            params,
            &worker.principal_of(connection),
            connection,
            (origin == PerformOrigin::Key).then_some(revision),
        ) {
            Ok(result) if result.status == Some(RunStatus::RateLimited) => Err(LaneError {
                code: crate::config_runtime::ERR_ACTION_FAILED,
                message: "agent action rate limit reached".into(),
                data: Some(json!({"reason":"rate_limited"})),
            }),
            Ok(result) => Ok(result
                .result
                .map_or(BindingOutcome::Handled, BindingOutcome::Returned)),
            Err(error) => Err(key_failed(worker, binding.source, binding.key, error)),
        }
    }

    fn offer_to_functions(
        &self,
        worker: &Arc<Worker>,
        caller: &LaneCaller<'_>,
        (workspace, surface): (u64, u64),
        revision: u64,
        (functions, script): (Vec<KeyBindingRow>, Option<&Script>),
        event: &paneflow_api::client_key::ClientKey,
    ) -> Result<BindingOutcome, LaneError> {
        let connection = self.connection_of(worker, caller);
        let principal = worker.principal_of(connection);
        for mut binding in functions {
            let (Some(index), Some(keybinding)) = (binding.function, binding.keys.pop()) else {
                continue;
            };
            let press = paneflow_script::config::KeyPress {
                physical_keybinding: paneflow_host::client_key::physical_spelling(event)
                    .unwrap_or_else(|| keybinding.clone()),
                event: event.clone(),
                keybinding,
                prefix: binding.keys,
            };
            let context = paneflow_api::methods::config::InvokeContext {
                origin: Some("key".into()),
                workspace_id: Some(workspace),
                surface_id: Some(surface),
                ..Default::default()
            };
            let ran = if binding.of_the_client {
                script.map_or(Ok(false), |script| {
                    worker.run_script_function(script, index, press, context, connection)
                })
            } else {
                worker.run_key_function(index, press, context, &principal, connection, revision)
            };
            let taken =
                ran.map_err(|error| key_failed(worker, binding.source, binding.key, error))?;
            if taken {
                return Ok(BindingOutcome::Handled);
            }
        }
        Ok(BindingOutcome::Unbound)
    }
}

fn key_failed(
    worker: &Worker,
    source: String,
    key: String,
    error: crate::registry::ServeError,
) -> LaneError {
    use paneflow_api::methods::config::ShortcutProblem;
    use paneflow_api::methods::events::{EventData, EventIds};
    let (file, line) = paneflow_script::config::split_location(&source);
    worker.events.append(
        EventIds::default(),
        &EventData::ConfigError(ShortcutProblem {
            source,
            file,
            line,
            key,
            message: error.message.clone(),
        }),
    );
    let mut error = lane_error(error);
    if error.code == crate::config_runtime::ERR_ACTION_TIMEOUT {
        error.code = paneflow_host::protocol::ERR_DEADLINE;
    }
    error
}

impl WorkerLane for ControlLane {
    fn plugin_notice(&self, notice: paneflow_host::worker_lane::PluginNotice) {
        if let Some(worker) = self.worker.upgrade() {
            worker.plugins.notice(notice);
        }
    }

    fn layout_status(&self) -> Value {
        self.worker
            .upgrade()
            .map_or(Value::Null, |worker| worker.layout.saved_status())
    }

    fn layout_limits(&self) -> Option<LayoutLimits> {
        let limits = self.worker.upgrade()?.layout.limits();
        Some(LayoutLimits {
            workspaces: limits.workspaces,
            surfaces: limits.surfaces,
            tabs_per_workspace: limits.tabs_per_workspace,
            panes_per_tab: limits.panes_per_tab,
            panes_per_group: limits.panes_per_group,
            panes_per_new_group: limits.panes_per_new_group,
        })
    }

    fn note_layout_notices_shown(&self) {
        if let Some(worker) = self.worker.upgrade() {
            worker.layout.note_notices_shown();
        }
    }

    fn layouts(&self) -> paneflow_api::history::Layouts {
        self.worker
            .upgrade()
            .map(|worker| worker.layout.layouts().current())
            .unwrap_or_default()
    }

    fn target_places(&self) -> paneflow_api::targets::LayoutPlaces {
        self.worker
            .upgrade()
            .map(|worker| targets::places_of(&worker.layout.current_state()))
            .unwrap_or_default()
    }

    fn terminal_address(&self, session: &str) -> Option<(u64, u64)> {
        self.worker.upgrade()?.layout.terminal_address(session)
    }

    fn remote_availability(
        &self,
        session: &paneflow_config::schema::SessionId,
        availability: Option<paneflow_api::methods::availability::Availability>,
    ) {
        if let Some(worker) = self.worker.upgrade()
            && let Some((_, surface)) = worker.layout.terminal_address(session.as_str())
            && worker.surfaces.set_remote_outage(surface, availability)
        {
            worker.show_availability();
        }
    }

    fn is_detached(&self, session: &paneflow_config::schema::SessionId) -> bool {
        self.worker.upgrade().is_some_and(|worker| {
            worker
                .layout
                .terminal_address(session.as_str())
                .is_some_and(|(_, surface)| worker.layout.is_detached(surface))
        })
    }

    fn remote_is_lost(&self, shown: paneflow_host::worker_lane::LostRemote<'_>) {
        if let Some(worker) = self.worker.upgrade() {
            worker.close_lost_remote(shown);
        }
    }

    fn remote_starts_again(&self, session: &paneflow_config::schema::SessionId) {
        if let Some(worker) = self.worker.upgrade() {
            worker.start_remote_again(session);
        }
    }

    fn handle_binding(
        &self,
        caller: &LaneCaller<'_>,
        workspace: u64,
        surface: u64,
        request: BindingRequest<'_>,
    ) -> Result<BindingOutcome, LaneError> {
        let worker = self.worker()?;
        let at = (workspace, surface);
        let (script, shortcuts) = match self.script_of(&worker, caller.client_id) {
            Some((script, shortcuts)) => (Some(script), Some(shortcuts)),
            None => (None, None),
        };
        let mut asked = None;
        let (revision, binding) = match request {
            BindingRequest::Action(params) => {
                let named = worker.config.action_binding(
                    &params.action,
                    params.key.as_deref(),
                    shortcuts.as_deref(),
                );
                let Some((revision, mut binding)) = named else {
                    return Ok(BindingOutcome::Unbound);
                };
                if params.args.is_some() {
                    binding.args.clone_from(&params.args);
                }
                asked = Some(params);
                (revision, binding)
            }
            BindingRequest::Key(typed) => {
                let (revision, bindings) = match &shortcuts {
                    Some(shortcuts) => (shortcuts.revision, shortcuts.lookup(&typed)),
                    None => worker.config.key_bindings(&typed),
                };
                let Some(first) = bindings.first() else {
                    return Ok(BindingOutcome::Unbound);
                };
                let repeated = typed.event.as_ref().is_some_and(|event| {
                    matches!(event.action, paneflow_api::client_key::KeyAction::Repeat)
                });
                if repeated && !first.repeats {
                    return Ok(BindingOutcome::Handled);
                }
                if first.binding.function.is_some() {
                    let Some(event) = &typed.event else {
                        return Ok(BindingOutcome::Unbound);
                    };
                    let functions = bindings.into_iter().map(|row| row.binding).collect();
                    return self
                        .offer_to_functions(
                            &worker,
                            caller,
                            at,
                            revision,
                            (functions, script.as_deref()),
                            event,
                        )
                        .map_err(LaneError::of_action);
                }
                (revision, first.binding.clone())
            }
        };
        self.run_binding(&worker, caller, at, revision, binding, asked)
            .map_err(LaneError::of_action)
    }

    fn surface_session(
        &self,
        workspace: u64,
        surface: u64,
    ) -> Option<paneflow_config::schema::SessionId> {
        self.worker
            .upgrade()?
            .layout
            .surface_session(workspace, paneflow_layout::SurfaceId(surface))
    }

    fn a_window_draws_the_document(&self, surface: u64) -> bool {
        self.worker.upgrade().is_some_and(|worker| {
            worker
                .layout
                .a_window_draws_the_document(paneflow_layout::SurfaceId(surface))
        })
    }

    fn workspace_terminals(
        &self,
        workspace: u64,
    ) -> Option<Vec<(u64, paneflow_config::schema::SessionId)>> {
        self.worker.upgrade()?.layout.workspace_terminals(workspace)
    }

    fn detached_sessions(&self) -> std::collections::HashSet<paneflow_config::schema::SessionId> {
        self.worker
            .upgrade()
            .map(|worker| worker.layout.detached_sessions())
            .unwrap_or_default()
    }

    fn owners_changed(&self, changes: Vec<(paneflow_config::schema::SessionId, Option<String>)>) {
        if let Some(worker) = self.worker.upgrade() {
            worker
                .layout
                .owners_changed(changes, &|events| worker.log_layout_events(events));
        }
    }

    fn drawing_of(
        &self,
        session: &paneflow_config::schema::SessionId,
    ) -> Option<paneflow_host::drawn::DrawnProgram> {
        self.worker.upgrade()?.layout.drawing_of(session)
    }

    fn shell_to_reopen(
        &self,
        session: &paneflow_config::schema::SessionId,
        ran: &paneflow_host::manifest::SessionLaunch,
    ) -> Option<paneflow_host::manifest::SessionLaunch> {
        self.worker.upgrade()?.layout.shell_to_reopen(session, ran)
    }

    fn surface_types(&self) -> paneflow_api::methods::surface_type::SurfaceTypeList {
        self.worker
            .upgrade()
            .map(|worker| worker.surfaces.list())
            .unwrap_or_default()
    }

    fn surface_api_call(&self, params: &Value) -> Option<(&'static str, Value)> {
        crate::surface_types::methods::api_call(&self.worker.upgrade()?, params)
    }

    fn surface_event(
        &self,
        client: &str,
        workspace: u64,
        surface: u64,
        event: &paneflow_api::methods::surface::SurfaceEvent,
        run: Option<&str>,
    ) -> Option<Result<bool, LaneError>> {
        let worker = self.worker.upgrade()?;
        let (_, type_name) = type_without_a_process(&worker, surface, Some(workspace))?;
        use crate::surface_types::methods::{RemoteSurface, remote_error, remote_surface};
        let remote = remote_surface(&worker, surface);
        if let Some(RemoteSurface::NotBackYet(error)) = remote {
            return Some(Err(lane_error(error)));
        }
        if let Some(RemoteSurface::Block(block)) = remote {
            if let Some(order) = OrderHold::current() {
                order.release();
            }
            paneflow_wire::step_aside();
            let request = paneflow_host::far::FarSurfaceRequest::Event {
                event: event.clone(),
                run: run.map(str::to_owned),
            };
            return Some(
                block
                    .request(Some(client), request)
                    .map(|response| response["sent"].as_bool().unwrap_or(false))
                    .map_err(|error| lane_error(remote_error(error))),
            );
        }
        let sent = worker
            .surfaces
            .callers
            .join(surface, Asking::Event)
            .and_then(|turn| {
                let until = Instant::now() + worker.surfaces.event_patience(&type_name);
                if let Some(order) = OrderHold::current() {
                    order.release();
                }
                turn.wait_for_its_turn(until)?;
                match ready_in(&worker, surface, Some(workspace))? {
                    Some((_, running)) => running
                        .check_run(run)
                        .and_then(|()| {
                            running.event(event.clone(), until, &|running| {
                                worker.surfaces.still_runs(surface, running)
                            })
                        })
                        .map(Some),
                    None => Ok(None),
                }
            });
        sent.transpose().map(|sent| sent.map_err(lane_error))
    }

    fn streaming_workspace(&self, surface: u64) -> Result<Option<u64>, LaneError> {
        use crate::surface_types::availability::not_back_yet;
        use crate::surface_types::methods::{RemoteSurface, remote_surface};
        let worker = self.worker()?;
        let state = worker.layout.current_state();
        let id = paneflow_layout::SurfaceId(surface);
        let Some(shown) = state.surface(id) else {
            return Ok(None);
        };
        let type_name = shown.type_name();
        if worker.surfaces.is_process(type_name) {
            return Ok(None);
        }
        let workspace = state
            .workspace_of_surface(id)
            .map(|workspace| workspace.id.get());
        if shown.definition.host.is_some() {
            return match remote_surface(&worker, surface) {
                Some(RemoteSurface::Drawn(_)) => {
                    match worker.surfaces.unfinished_restore(surface) {
                        Some(availability) => Err(lane_error(not_back_yet(surface, &availability))),
                        None => Ok(workspace),
                    }
                }
                Some(RemoteSurface::Block(_)) => Ok(workspace),
                Some(RemoteSurface::NotBackYet(error)) => Err(lane_error(error)),
                None => Ok(None),
            };
        }
        match worker.surfaces.ready(surface, type_name) {
            Ok(_) => Ok(workspace),
            Err(error) if error.code == paneflow_host::protocol::ERR_SESSION_NOT_LIVE => Ok(None),
            Err(error) => Err(lane_error(error)),
        }
    }

    fn serve_stream(
        &self,
        surface: u64,
        link: paneflow_wire::bytes::StreamLink,
        stream: paneflow_host::worker_lane::SurfaceStream,
    ) {
        let Some(worker) = self.worker.upgrade() else {
            link.end(paneflow_wire::bytes::EndCode::Aborted);
            return;
        };
        use crate::surface_types::methods::{RemoteSurface, remote_surface};
        match remote_surface(&worker, surface) {
            Some(RemoteSurface::Drawn(session)) => {
                let host = Arc::clone(worker.core.host());
                let comes_back = worker.surfaces.unfinished_restore(surface).is_some();
                worker.surfaces.serve_remote_stream(
                    &worker,
                    surface,
                    link,
                    stream,
                    move |stream| host.stream_far_surface(&session, stream, comes_back),
                );
            }
            Some(RemoteSurface::Block(block)) => {
                worker
                    .surfaces
                    .serve_remote_stream(&worker, surface, link, stream, move |stream| {
                        block.stream(stream)
                    })
            }
            Some(RemoteSurface::NotBackYet(_)) => stream
                .bytes
                .end(paneflow_wire::bytes::EndCode::ReconnectRequired),
            None => worker.surfaces.serve_stream(surface, link, stream),
        }
    }

    fn surface_in_front(&self, workspace: u64) -> Option<u64> {
        builtin::shown_surface(
            &*self.worker.upgrade()?,
            paneflow_layout::WorkspaceId(workspace),
        )
    }

    fn start_in_surface(
        &self,
        surface: u64,
        session: &paneflow_config::schema::SessionId,
        start: &mut dyn FnMut() -> Result<paneflow_host::SessionSummary, paneflow_host::HostError>,
    ) -> Result<paneflow_host::SessionSummary, paneflow_host::HostError> {
        self.worker
            .upgrade()
            .ok_or(paneflow_host::HostError::ShuttingDown)?
            .start_in_surface(paneflow_layout::SurfaceId(surface), session, start)
    }

    fn why_not_known_yet(
        &self,
        session: &paneflow_config::schema::SessionId,
    ) -> Option<paneflow_host::HostError> {
        self.worker.upgrade()?.surfaces.why_not_known_yet(session)
    }

    fn work_counters(&self) -> Option<Value> {
        self.worker.upgrade().map(|worker| worker.work_counters())
    }

    fn plugins(&self) -> (u64, Vec<paneflow_api::methods::host::ServerPluginStatus>) {
        self.worker
            .upgrade()
            .map_or_else(|| (0, Vec::new()), |worker| worker.plugins.status())
    }

    fn network_plugins_changed(
        &self,
        plugins: Vec<paneflow_api::methods::host::NetworkPluginStatus>,
    ) {
        use paneflow_api::methods::events::{EventData, EventIds, NetworkPluginsChanged};
        if let Some(worker) = self.worker.upgrade() {
            worker.events.append(
                EventIds::default(),
                &EventData::NetworkPluginsChanged(NetworkPluginsChanged {
                    network_plugins: plugins,
                }),
            );
        }
    }

    fn tailscale_status_changed(&self, status: paneflow_api::methods::tailscale::Status) {
        use paneflow_api::methods::events::{EventData, EventIds};
        if let Some(worker) = self.worker.upgrade() {
            worker.events.append(
                EventIds::default(),
                &EventData::TailscaleStatusChanged(status),
            );
        }
    }

    fn restart_plugin(&self, name: &str) -> Result<(), paneflow_wire::ApiError> {
        let worker = self.worker.upgrade().ok_or_else(|| {
            paneflow_wire::ApiError::new(
                paneflow_wire::ErrorCode::Conflict,
                "The session worker stopped.",
            )
        })?;
        worker.plugins.restart(&worker, name)
    }

    fn loaded_config(&self) -> paneflow_api::methods::server::LoadedConfig {
        self.worker
            .upgrade()
            .map_or_else(Default::default, |worker| {
                let status = worker.config.status();
                paneflow_api::methods::server::LoadedConfig {
                    generation: status.generation,
                    hash: status.hash,
                }
            })
    }

    fn server_build_id(&self) -> &str {
        &self.build_id
    }

    fn follow(
        &self,
        caller: &LaneCaller<'_>,
        method: &str,
        params: Value,
        sink: FrameSink,
    ) -> Result<Value, LaneError> {
        let worker = self.worker()?;
        let connection = self.connection_of(&worker, caller);
        let principal = worker.principal_of(connection);
        crate::control_follow::follow(
            &worker,
            method,
            &params,
            &crate::prompts::Caller {
                principal: &principal,
                connection,
            },
            sink,
        )
        .map_err(lane_error)
    }

    fn team_split(&self, split: TeamSplit<'_>) -> Result<u64, LaneError> {
        let worker = self.worker()?;
        let params = paneflow_api::methods::surface::SplitParams {
            direction: if split.side_by_side {
                paneflow_api::methods::surface::SplitDirection::Vertical
            } else {
                paneflow_api::methods::surface::SplitDirection::Horizontal
            },
            surface_id: Some(split.anchor),
            split_id: None,
            tab_id: None,
            cwd: split.cwd,
            command: Some(split.command),
            prompt: None,
            env: Some(split.env),
            profile: None,
            label: None,
            name: split.name,
            managed_worktree: None,
            worktree: None,
            idempotency_key: None,
        };
        crate::structural::team_split(&worker, split.leader, params)
            .map_err(lane_error)?
            .get("surface_id")
            .and_then(Value::as_u64)
            .ok_or_else(|| LaneError {
                code: crate::protocol::ERR_INTERNAL,
                message: "the split created no surface".to_string(),
                data: None,
            })
    }

    fn team_rename(&self, surface: u64, name: &str) -> Result<(), LaneError> {
        crate::structural::team_rename(&self.worker()?, surface, name).map_err(lane_error)
    }

    fn team_close(&self, surface: u64) -> Result<(), LaneError> {
        crate::structural::team_close(&self.worker()?, surface).map_err(lane_error)
    }

    fn call(
        &self,
        caller: &LaneCaller<'_>,
        method: &str,
        params: Value,
    ) -> Result<Value, LaneError> {
        self.dispatch(caller, method, params, (None, None))
    }

    fn call_with_launch_output(
        &self,
        caller: &LaneCaller<'_>,
        method: &str,
        params: Value,
        output: Arc<paneflow_host::stream::LaunchOutput>,
    ) -> Result<Value, LaneError> {
        self.dispatch(caller, method, params, (None, Some(output)))
    }

    fn call_with_tickets(
        &self,
        caller: &LaneCaller<'_>,
        method: &str,
        params: Value,
        issuer: SurfaceTicketIssuer,
    ) -> Result<Value, LaneError> {
        self.dispatch(caller, method, params, (Some(issuer), None))
    }

    fn set_script(
        &self,
        caller: &LaneCaller<'_>,
        scripts: Vec<ClientScriptSource>,
        voice: Voice,
        stopped: ScriptStopped,
    ) -> Result<ScriptSet, LaneError> {
        let worker = self.worker()?;
        let connection = self.connection_of(&worker, caller);
        worker
            .config
            .scripts
            .set(
                &worker,
                connection,
                caller.client_id,
                scripts,
                voice,
                stopped,
            )
            .map_err(lane_error)
    }

    fn script_event(&self, client_id: &str, frame: &Value) -> Option<String> {
        let connection = self.known_connection(client_id)?;
        self.worker
            .upgrade()?
            .config
            .scripts
            .hear(connection, frame)
    }

    fn client_interrupted(&self, client_id: &str) {
        let interrupted = self.known_connection(client_id);
        if let (Some(connection), Some(worker)) = (interrupted, self.worker.upgrade()) {
            worker.acting.end_surface_actions(connection);
            worker
                .layout
                .release_holds(connection, &|events| worker.log_layout_events(events));
        }
    }

    fn client_ended(&self, client_id: &str) {
        let ended = self
            .clients
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .depart(client_id);
        if let (Some(connection), Some(worker)) = (ended, self.worker.upgrade()) {
            worker.acting.end_surface_actions(connection);
            worker
                .layout
                .disconnect(connection, &|events| worker.log_layout_events(events));
            worker.forget_connection(connection);
        }
    }
}

#[cfg(test)]
mod tests {
    use paneflow_api::Principal;
    use serde_json::json;

    use super::*;

    const DECISION_TABLE: &str = include_str!("../../paneflow-api/tests/decision_table.txt");

    const AUTHORIZATION_REASONS: &[&str] =
        &["principal_refused", "unverified_caller", "source_mismatch"];

    fn start_calling_pane(host: &paneflow_host::SessionHost, cwd: &std::path::Path) -> Principal {
        let workspace = paneflow_config::schema::WorkspaceId::new();
        Principal::Pane {
            session: crate::test_host::start_plain_pane(host, &workspace, cwd).to_string(),
            workspace: Some(workspace.to_string()),
        }
    }

    fn table_principal(kind: &str, pane: &Principal) -> Principal {
        match kind {
            "window" => Principal::Window,
            "pane" => pane.clone(),
            "external" => Principal::External,
            "unverified" => Principal::Unverified {
                reason: "the peer exited".into(),
            },
            "worker" => Principal::Worker,
            other => panic!("the decision table names an unknown principal {other}"),
        }
    }

    fn decided(answer: &Result<Value, LaneError>) -> String {
        let reason = answer
            .as_ref()
            .err()
            .and_then(|error| error.data.as_ref())
            .and_then(|data| data["reason"].as_str());
        match reason {
            Some(reason) if AUTHORIZATION_REASONS.contains(&reason) => format!("refused:{reason}"),
            _ => "allowed".to_string(),
        }
    }

    #[test]
    fn lua_classifies_peers_with_the_action_callers_rights() {
        use paneflow_host::{HostClient, ServerHandle, SessionHost, protocol::ClientHello};
        use std::time::{Duration, Instant};

        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            paneflow_home::init_lua_path_in(home.path()),
            r#"paneflow.action{ name = 'classify', title = 'Classify', agents = true, run = function()
                local answer, message = paneflow.call('peer.classify', { pid = 1, started_at = 1 })
                return answer or message
            end }"#,
        )
        .unwrap();
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let host = SessionHost::open(home.path(), &endpoint, Default::default()).unwrap();
        let running = crate::open_with(&host, crate::Launching::default()).unwrap();
        let lane = running.control_lane();
        assert!(host.serve_worker_lane(Arc::clone(&lane)));
        let cwd = tempfile::tempdir().unwrap();
        let calling_pane = start_calling_pane(&host, cwd.path());
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).unwrap();
        let mut cli =
            HostClient::connect(&endpoint, &ClientHello::control("classification-test")).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let status = cli.call("config.status", json!({})).unwrap();
            if status["loaded_at_ms"].is_u64() {
                assert_eq!(status["problems"], json!([]));
                break;
            }
            assert!(Instant::now() < deadline, "{status}");
            std::thread::sleep(Duration::from_millis(50));
        }

        let invoke = json!({"name": "classify", "ctx": {"origin": "cli"}});
        let as_caller = |kind: &str| {
            lane.call(
                &LaneCaller {
                    client_id: kind,
                    principal: &table_principal(kind, &calling_pane),
                    peer: None,
                    user: None,
                },
                "action.invoke",
                invoke.clone(),
            )
        };
        assert_eq!(
            as_caller("unverified").unwrap_err().data.unwrap()["reason"],
            "unverified_caller"
        );
        let pane = as_caller("pane").unwrap();
        assert!(
            pane["result"]
                .as_str()
                .unwrap()
                .contains("does not answer a caller identified as pane"),
            "{pane}"
        );
        let direct = cli
            .call("peer.classify", json!({"pid": 1, "started_at": 1}))
            .unwrap();
        let refused_until_now = lane
            .call(
                &LaneCaller {
                    client_id: "unverified",
                    principal: &Principal::External,
                    peer: None,
                    user: None,
                },
                "action.invoke",
                invoke.clone(),
            )
            .unwrap();
        assert_eq!(refused_until_now["result"], direct);
        let action = cli.call("action.invoke", invoke).unwrap();
        assert_eq!(action["result"], direct);
        drop(cli);
        running.stop();
        host.request_shutdown(true).unwrap();
        server.stop().unwrap();
    }
    #[test]
    fn a_client_without_a_known_user_has_no_history_to_go_back_in() {
        let home = tempfile::tempdir().unwrap();
        let running = crate::test_host::open_worker(home.path(), Default::default());
        let lane = ControlLane::new(running.worker());
        let ask = |user: Option<&str>, method: &str, params: Value| {
            let caller = LaneCaller {
                client_id: user.unwrap_or("someone"),
                principal: &Principal::Window,
                peer: None,
                user: user.map(str::to_string),
            };
            lane.call(&caller, method, params)
                .unwrap_or_else(|error| panic!("{method}: {error:?}"))
        };
        let shown = || crate::focus_history::Place::shown(&running.worker().layout.current_state());
        let landed_after_a_close = |user: Option<&str>| {
            ask(user, "workspace.create", json!({"cwd": home.path()}));
            let first = shown().unwrap().surface.get();
            let split = |beside: u64| {
                let asked =
                    json!({"surface_id": beside, "direction": "vertical", "cwd": home.path()});
                ask(user, "surface.split", asked)["surface_id"]
                    .as_u64()
                    .unwrap()
            };
            let second = split(first);
            let third = split(second);
            for surface in [second, first, third] {
                ask(user, "surface.focus", json!({"surface_id": surface}));
            }
            let went_back = ask(user, "focus_history.reverse", json!({}));
            ask(user, "surface.focus", json!({"surface_id": third}));
            ask(user, "surface.close", json!({"surface_id": third}));
            let landed = shown().unwrap().surface.get();
            (
                went_back["reversed"] == true,
                landed == first,
                landed == second,
            )
        };
        assert_eq!(landed_after_a_close(Some("me")), (true, true, false));
        assert_eq!(landed_after_a_close(None), (false, false, true));

        let left = shown().unwrap().surface.get();
        let state = running.worker().layout.current_state();
        let others = state.surfaces().map(|surface| surface.id.get());
        let other = others.into_iter().find(|surface| *surface != left).unwrap();
        ask(Some("me"), "surface.focus", json!({"surface_id": other}));
        let went_back = ask(Some("me"), "focus_history.reverse", json!({}));
        assert_eq!(
            went_back["surface_id"], left,
            "the pane left counts even when another client showed it: {went_back}"
        );
        running.stop();
    }

    #[test]
    fn builtins_keep_the_callers_authority_and_return_window_actions_to_the_host() {
        use paneflow_host::client_key::Chord;
        let typed = |key: &str| paneflow_host::worker_lane::KeyRequest {
            chords: vec![Chord::parse(key).unwrap()],
            ..Default::default()
        };
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("paneflow.json"),
            r#"{"shortcuts":{"x":"split_horizontally","y":"open_settings"}}"#,
        )
        .unwrap();
        let running = crate::test_host::open_worker(home.path(), Default::default());
        let worker = running.worker();
        let lane = ControlLane::new(worker);
        let before = worker.layout.revision();
        let caller = LaneCaller {
            client_id: "unverified",
            principal: &Principal::Unverified {
                reason: "the peer exited".into(),
            },
            peer: None,
            user: None,
        };
        let refused = lane
            .handle_binding(&caller, 1, 1, BindingRequest::Key(typed("x")))
            .unwrap_err();
        assert_eq!(refused.data.unwrap()["reason"], "unverified_caller");
        assert_eq!(worker.layout.revision(), before);
        let caller = LaneCaller {
            client_id: "window",
            principal: &Principal::Window,
            peer: None,
            user: None,
        };
        assert_eq!(
            lane.handle_binding(&caller, 1, 1, BindingRequest::Key(typed("y")))
                .unwrap(),
            BindingOutcome::Client {
                action: "open_settings".into(),
                args: None
            }
        );
        running.stop();
    }

    #[test]
    fn every_worker_case_of_the_decision_table_decides_the_same_on_api_control() {
        let home = tempfile::tempdir().expect("a temporary home");
        let running = crate::test_host::open_worker(home.path(), Default::default());
        let host = Arc::clone(running.worker().core.host());
        let cwd = tempfile::tempdir().expect("a temporary directory");
        let calling_pane = start_calling_pane(&host, cwd.path());
        let lane = ControlLane::new(running.worker());
        let mut rows: Vec<Vec<&str>> = DECISION_TABLE
            .lines()
            .skip(1)
            .take_while(|row| !row.starts_with('#'))
            .map(|row| row.split_whitespace().collect::<Vec<_>>())
            .filter(|fields| fields.get(1) == Some(&"worker"))
            .collect();
        rows.sort_by_key(|fields| fields[0] == "worker.shutdown");
        let mut checked = 0;
        for claimed in [true, false] {
            for fields in &rows {
                let (method, kind) = (fields[0], fields[2]);
                if method == "worker.shutdown" && claimed {
                    continue;
                }
                let principal = table_principal(kind, &calling_pane);
                let client_id = format!("{kind}-{claimed}");
                let mut params = if claimed {
                    json!({"scope_session": "s-claimed"})
                } else {
                    json!({})
                };
                let column = if claimed { 3 } else { 4 };
                if ["surface.split", "workspace.create"].contains(&method) {
                    params["cwd"] = json!(cwd.path());
                }
                let answer = lane.call(
                    &LaneCaller {
                        client_id: &client_id,
                        principal: &principal,
                        peer: None,
                        user: None,
                    },
                    method,
                    params,
                );
                let expected = if fields[column].starts_with("allowed") {
                    "allowed"
                } else {
                    fields[column]
                };
                assert_eq!(
                    decided(&answer),
                    expected,
                    "{method} as {kind} with a claim {claimed}: {answer:?}"
                );
                checked += 1;
            }
        }
        assert!(checked >= 2 * 4 * 30, "{checked}");
        for opened in host.list(None) {
            assert_eq!(
                std::fs::canonicalize(&opened.manifest.cwd).unwrap(),
                std::fs::canonicalize(cwd.path()).unwrap()
            );
        }
        running.stop();
        host.request_shutdown(true).unwrap();
    }
}
