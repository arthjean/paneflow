use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use paneflow_api::methods::NoParams;
use paneflow_api::methods::surface::SplitDirection;
use paneflow_api::methods::surface_type::{
    AvailableAction, AvailableActions, CallParams, CreateParams, Created, Described, DetachParams,
    Detached, PlaceParams, Placed, Placement, SurfaceDetails, SurfaceDetailsList, SurfaceIdParams,
};
use paneflow_api::methods::workspace::WorkspaceIdParams;
use paneflow_config::schema::{SessionId, SurfaceDefinition};
use paneflow_host::far::{FarBlock, FarError, FarRequest, FarSurfaceRequest};
use paneflow_host::protocol::{ERR_DEADLINE, ERR_LAUNCH_PENDING, ERR_SESSION_NOT_LIVE};
use paneflow_host::worker_lane::ERR_NOT_FOUND;
use paneflow_layout::{
    Direction, Edge, NewNode, NewPane, NewSurface, NewTab, Op, Place, SlotId, State, Surface,
    SurfaceId, TabId, Workspace, WorkspaceId,
};
use paneflow_wire::OrderHold;
use serde_json::{Map, Value};

use super::availability::{not_back_yet, not_running, unavailable};
use super::{Facts, Registered, SurfaceCaller, SurfaceOrigin};
use crate::authority::Authority;
use crate::registry::{Call, ServeError};
use crate::server::{Worker, to_value};
use crate::structural::{
    Built, anchor_slot, answer, apply, canonical_cwd, decide_split, sanitize_pane_name,
    tab_worktrees, type_into,
};

fn not_found(message: String) -> ServeError {
    ServeError {
        code: ERR_NOT_FOUND,
        message,
        data: None,
    }
}

pub(crate) fn remote_error(error: FarError) -> ServeError {
    ServeError {
        code: error.code,
        message: error.message,
        data: error.data,
    }
}

pub(super) fn check(
    schema: Option<&Value>,
    given: &Map<String, Value>,
    what: &str,
) -> Result<(), ServeError> {
    let Some(schema) = schema else {
        return if given.is_empty() {
            Ok(())
        } else {
            Err(ServeError::invalid_params(format!("{what} takes none")))
        };
    };
    paneflow_api::schema::validate(schema, &Value::Object(given.clone()))
        .map_err(|violation| ServeError::invalid_params(format!("{what}: {violation}")))
}

fn validate_inline_drag(items: Option<&Value>) -> Result<(), ServeError> {
    const INLINE_LIMIT: usize = 64 * 1024;

    let mut remaining = INLINE_LIMIT;
    for item in items.and_then(Value::as_array).into_iter().flatten() {
        let Some(data) = item.get("data") else {
            continue;
        };
        let stream = data
            .as_str()
            .ok_or_else(|| ServeError::invalid_params("Drag data must be base64 text."))?;
        let too_large = || ServeError {
            code: paneflow_api::methods::surface_type::ERR_DRAG_REFUSED,
            message: "A drag can include up to 64 KiB of inline data.".into(),
            data: None,
        };
        if stream.len() > remaining.div_ceil(3) * 4 {
            return Err(too_large());
        }
        let bytes = STANDARD
            .decode(stream)
            .map_err(|_| ServeError::invalid_params("Drag data must be valid base64."))?;
        remaining = remaining.checked_sub(bytes.len()).ok_or_else(too_large)?;
    }
    Ok(())
}

pub(crate) fn list(worker: &Arc<Worker>, _: Call<'_, NoParams>) -> Result<Value, ServeError> {
    to_value(worker.surfaces.list())
}

fn defined(
    worker: &Worker,
    params: CreateParams,
    authority: &Authority,
) -> Result<(Arc<Registered>, SurfaceDefinition), ServeError> {
    let asked = params.variant.trim();
    let (type_name, short) = match asked.split_once('.') {
        Some((type_name, short)) => (type_name, Some(short)),
        None => (asked, None),
    };
    let unknown = || not_found(format!("there is no surface variant {asked}"));
    let known = worker.surfaces.get(type_name).ok_or_else(unknown)?;
    known.check_available()?;
    let variant = known
        .described
        .variants
        .iter()
        .find(|variant| short.is_none_or(|short| variant.name == short))
        .ok_or_else(unknown)?;
    if !known.described.sandbox {
        authority.refuse_in_sandbox(&format!("a surface of type {type_name}"))?;
    }
    let options = params.options.unwrap_or_default();
    check(variant.options_schema.as_ref(), &options, "options")?;
    let mut definition = known.driver.define(variant, options)?;
    if let Some(label) = params.label.as_deref().and_then(sanitize_pane_name) {
        definition.custom_name = Some(label);
    }
    let definition = worker.confined(authority, definition)?;
    Ok((known, definition))
}

const fn along(direction: SplitDirection) -> Direction {
    match direction {
        SplitDirection::Horizontal => Direction::Horizontal,
        SplitDirection::Vertical => Direction::Vertical,
    }
}

enum Destination {
    Pane(Option<u64>, Option<SplitDirection>),
    Detached(WorkspaceId),
}

impl Destination {
    fn of(state: &State, params: &CreateParams) -> Result<Self, ServeError> {
        if !params.detached {
            if params.workspace_id.is_some() {
                return Err(ServeError::invalid_params(
                    "workspace_id goes with detached; give surface_id to choose a tab",
                ));
            }
            return Ok(Self::Pane(params.surface_id, params.direction));
        }
        if params.direction.is_some() {
            return Err(ServeError::invalid_params(
                "a detached surface has no direction",
            ));
        }
        let beside = params
            .surface_id
            .map(|id| {
                state
                    .workspace_of_surface(SurfaceId(id))
                    .map(|workspace| workspace.id)
                    .ok_or_else(|| not_found(format!("surface {id} not found")))
            })
            .transpose()?;
        match (params.workspace_id, beside) {
            (Some(asked), Some(held)) if asked != held.get() => Err(ServeError::invalid_params(
                format!("workspace {asked} does not hold the surface surface_id names"),
            )),
            (_, Some(held)) => Ok(Self::Detached(held)),
            (Some(asked), None) => Ok(Self::Detached(workspace_named(state, asked)?.id)),
            (None, None) => state
                .workspaces
                .get(state.active_workspace)
                .map(|workspace| Self::Detached(workspace.id))
                .ok_or_else(|| not_found("there is no workspace".to_string())),
        }
    }
}

fn workspace_named(state: &State, id: u64) -> Result<&Workspace, ServeError> {
    state
        .workspace(WorkspaceId(id))
        .ok_or_else(|| not_found(format!("workspace {id} not found")))
}

fn placement(
    worker: &Worker,
    state: &State,
    surface: SurfaceId,
    definition: SurfaceDefinition,
    destination: &Destination,
) -> Result<Op, ServeError> {
    let new = NewSurface {
        id: surface,
        definition,
    };
    let (anchor, direction) = match destination {
        Destination::Pane(anchor, direction) => (*anchor, *direction),
        Destination::Detached(workspace) => {
            return Ok(Op::CreateDetached {
                workspace: *workspace,
                surface: Box::new(new),
            });
        }
    };
    let (index, _, slot) = anchor_slot(state, anchor)?;
    let new_pane = |new| NewPane {
        id: SlotId(worker.layout.reserve_id()),
        surfaces: vec![new],
        active: 0,
    };
    Ok(match (slot, direction) {
        (Some(pane), None) => Op::AddSurface {
            pane,
            surface: Box::new(new),
        },
        (Some(target), Some(direction)) => Op::Split {
            target,
            direction: along(direction),
            edge: Edge::After,
            pane: new_pane(new).into(),
            ratio: None,
            focus: false,
        },
        (None, _) => Op::OpenTab {
            workspace: state.workspaces[index].id,
            tab: NewTab {
                id: TabId(worker.layout.reserve_id()),
                name: None,
                worktree: None,
                root: Some(NewNode::Pane(new_pane(new))),
            },
            fill_empty_active: true,
            focus: true,
        },
    })
}

impl Destination {
    fn workspace(&self, state: &State) -> Result<WorkspaceId, ServeError> {
        match self {
            Self::Pane(anchor, _) => {
                let (index, _, _) = anchor_slot(state, *anchor)?;
                Ok(state.workspaces[index].id)
            }
            Self::Detached(workspace) => Ok(*workspace),
        }
    }
}

pub(crate) fn waits_for_a_host(method: &str, params: &Value) -> bool {
    method == "surface.create" && !params["host"].is_null()
}

fn create_there(
    worker: &Arc<Worker>,
    host: &str,
    params: CreateParams,
    (state, destination): (&State, &Destination),
) -> Result<Value, ServeError> {
    let label = params.label.as_deref().and_then(sanitize_pane_name);
    let asked = FarRequest {
        variant: params.variant.trim().to_owned(),
        options: params.options.unwrap_or_default(),
        label: label.clone(),
    };
    let workspace = state
        .workspace(destination.workspace(state)?)
        .and_then(|workspace| workspace.extras.durable_id.clone());
    let session = SessionId::new();
    worker.layout.await_place(&session);
    if let Some(order) = OrderHold::current() {
        order.release();
    }
    paneflow_wire::step_aside();
    let started = worker
        .core
        .host()
        .create_far(host, &asked, session.clone(), workspace)
        .map_err(|error| {
            worker.layout.give_up_place(&session);
            remote_error(error)
        })?;
    let surface = SurfaceId(worker.layout.reserve_id());
    let remote_variant = started.variant.as_ref();
    let (kind, short) = remote_variant
        .and_then(|variant| variant.variant.split_once('.'))
        .or_else(|| asked.variant.split_once('.'))
        .unwrap_or((&asked.variant, ""));
    let definition = SurfaceDefinition {
        surface_type: (kind != paneflow_config::schema::TERMINAL_SURFACE).then(|| kind.to_owned()),
        variant: (!short.is_empty()).then(|| short.to_owned()),
        ui: remote_variant.map_or_else(Vec::new, |variant| variant.ui.clone()),
        custom_name: label,
        session: started.block.is_none().then(|| session.clone()),
        host: Some(host.to_owned()),
        options: asked
            .options
            .get("exit")
            .map(|exit| Map::from_iter([("exit".into(), exit.clone())])),
        ..SurfaceDefinition::default()
    };
    let has_block = started.block.is_some();
    if let Some((block, variant)) = started.block.as_ref().zip(started.variant.as_ref())
        && let Err(error) = block.save_binding(surface.get(), &variant.variant, &asked)
    {
        worker.layout.give_up_place(&session);
        return Err(ServeError::internal(format!(
            "cannot save the remote surface: {error}"
        )));
    }
    if let Some(variant) = started.variant
        && !definition.is_terminal()
    {
        worker.surfaces.keep_remote_block(
            surface.get(),
            started.block,
            variant,
            host.to_owned(),
            definition.session.clone(),
        );
    }
    let built = placement(
        worker,
        &worker.layout.current_state(),
        surface,
        definition,
        destination,
    )
    .and_then(|op| apply(worker, op));
    worker.layout.give_up_place(&session);
    let built = built.inspect_err(|_| {
        worker.surfaces.forget(surface.get());
        if !has_block && let Err(error) = worker.core.host().stop(&session, None) {
            log::warn!("paneflow-serve: {session} on {host} is not closed: {error}");
        }
    })?;
    if !started.types_its_command
        && let Some(created) = started.created
    {
        let text = |name: &str| {
            asked
                .options
                .get(name)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let created = HashMap::from([(surface, created)]);
        type_into(worker, &created, surface, text("command"), text("prompt"));
    }
    answer_created(worker, &built, surface)
}

pub(crate) fn create(
    worker: &Arc<Worker>,
    mut call: Call<'_, CreateParams>,
) -> Result<Value, ServeError> {
    let state = worker.layout.current_state();
    if call.params.host.is_some() {
        call.authority.refuse_in_sandbox("a surface on a host")?;
    }
    let destination = Destination::of(&state, &call.params)?;
    if let Some(host) = call.params.host.take() {
        return create_there(worker, &host, call.params, (&state, &destination));
    }
    let caller = caller(worker, &call);
    let (known, definition) = defined(worker, call.params, call.authority)?;
    create_local(
        worker,
        &state,
        destination,
        &known,
        definition,
        caller,
        call.authority,
    )
}

fn create_local(
    worker: &Arc<Worker>,
    state: &State,
    destination: Destination,
    known: &Arc<Registered>,
    mut definition: SurfaceDefinition,
    caller: Option<SurfaceCaller>,
    authority: &crate::authority::Authority,
) -> Result<Value, ServeError> {
    let surface = SurfaceId(worker.layout.reserve_id());
    let mut typed = None;
    if known.described.process {
        let account_cwd = definition.is_terminal()
            && definition
                .env
                .as_ref()
                .is_none_or(|env| !env.contains_key(paneflow_config::schema::SANDBOX_REQUEST_ENV));
        let asked_cwd = definition.cwd.as_deref();
        let explicit = match asked_cwd {
            Some(cwd) if account_cwd && cwd.trim().is_empty() => None,
            Some(cwd) => match canonical_cwd(cwd) {
                Ok(cwd) => Some(cwd),
                Err(_) if account_cwd => None,
                Err(error) => return Err(error),
            },
            None => None,
        };
        let account_fallback = asked_cwd.is_some() && explicit.is_none();
        let fallback = |workspace: &Workspace| {
            if account_fallback {
                paneflow_host::host::account_home()
            } else {
                (!workspace.cwd.is_empty()).then(|| PathBuf::from(&workspace.cwd))
            }
        };
        let cwd = match &destination {
            Destination::Pane(anchor, _) => {
                let (index, tab, _) = anchor_slot(state, *anchor)?;
                let workspace = &state.workspaces[index];
                decide_split(
                    explicit.as_deref().and_then(Path::to_str),
                    None,
                    tab,
                    &tab_worktrees(workspace),
                    fallback(workspace),
                )?
                .cwd
            }
            Destination::Detached(workspace) => {
                explicit.or_else(|| state.workspace(*workspace).and_then(fallback))
            }
        };
        definition.cwd = cwd.as_deref().map(|cwd: &Path| cwd.display().to_string());
        let initial_input = if definition.is_terminal() {
            let input = definition
                .options
                .as_mut()
                .and_then(|options| options.remove("initial_input"))
                .and_then(|value| value.as_str().map(str::to_owned));
            if definition.options.as_ref().is_some_and(Map::is_empty) {
                definition.options = None;
            }
            input
        } else {
            None
        };
        typed = crate::typing::Typed::with_initial_input(
            definition.command.clone(),
            definition.prompt.take(),
            initial_input,
        );
    }
    let op = placement(worker, state, surface, definition.clone(), &destination)?;
    if !known.described.process
        && let Err(error) = worker.start_before_placing(
            known,
            surface.get(),
            SurfaceOrigin {
                workspace: Some(destination.workspace(state)?.get()),
                caller,
            },
            definition,
        )
    {
        worker.surfaces.forget(surface.get());
        return Err(error);
    }
    let launch_authority = authority.launch_output.as_ref().map(|_| authority);
    let built = crate::structural::apply_for_launch(worker, op, launch_authority)
        .inspect_err(|_| worker.surfaces.forget(surface.get()))?;
    if let (Some(typed), Some(created)) = (typed, built.created.get(&surface)) {
        crate::typing::type_when_settled(worker.core.clone(), created.clone(), typed);
    }
    answer_created(worker, &built, surface)
}

fn answer_created(worker: &Worker, built: &Built, surface: SurfaceId) -> Result<Value, ServeError> {
    let created = built
        .state
        .surface(surface)
        .zip(built.state.workspace_of_surface(surface))
        .map(|(shown, workspace)| {
            let facts = worker.surfaces.facts_of(surface.get(), &shown.definition);
            let at = built.state.find_surface(surface);
            Created {
                surface_id: surface.get(),
                pane_id: at.map(|at| at.pane.get()),
                tab_id: at.map(|at| at.tab.get()),
                workspace_id: workspace.id.get(),
                revision: worker.layout.view_revision(workspace.id),
                type_name: facts.type_name,
                variant: facts.variant,
                session: shown.session().map(ToString::to_string),
                host: shown.definition.host.clone(),
            }
        });
    let value = match created {
        Some(created) => to_value(created)?,
        None if built.launch_error.is_none() => return Err(not_running(surface.get())),
        None => Value::Null,
    };
    answer(built.launch_error.clone(), value)
}

pub(crate) fn detach(
    worker: &Arc<Worker>,
    call: Call<'_, DetachParams>,
) -> Result<Value, ServeError> {
    let id = call.params.surface_id;
    let surface = SurfaceId(id);
    let state = worker.layout.current_state();
    let workspace = state
        .workspace_of_surface(surface)
        .map(|held| held.id)
        .filter(|held| {
            call.params
                .workspace_id
                .is_none_or(|asked| asked == held.get())
        })
        .ok_or_else(|| not_found(format!("surface {id} not found")))?;
    if !state.is_detached(surface) {
        apply(worker, Op::DetachSurface { surface })?;
    }
    to_value(Detached {
        surface_id: id,
        workspace_id: workspace.get(),
        revision: worker.layout.view_revision(workspace),
    })
}

pub(crate) fn place(
    worker: &Arc<Worker>,
    call: Call<'_, PlaceParams>,
) -> Result<Value, ServeError> {
    let PlaceParams {
        surface_id: id,
        beside,
        direction,
        workspace_id,
        focus,
    } = call.params;
    let surface = SurfaceId(id);
    let state = worker.layout.current_state();
    let home = state
        .workspace_of_surface(surface)
        .ok_or_else(|| not_found(format!("surface {id} not found")))?
        .id;
    if !state.is_detached(surface) {
        return Err(ServeError::invalid_params(format!(
            "surface {id} is already in a tab"
        )));
    }
    let slot = || SlotId(worker.layout.reserve_id());
    let place = match (beside, direction, workspace_id) {
        (Some(_), _, Some(_)) => {
            return Err(ServeError::invalid_params(
                "give beside or workspace_id, not both",
            ));
        }
        (None, Some(_), _) => {
            return Err(ServeError::invalid_params("direction goes with beside"));
        }
        (Some(beside), direction, None) => {
            let target = anchor_slot(&state, Some(beside))?
                .2
                .ok_or_else(|| not_found(format!("surface {beside} not found")))?;
            match direction {
                Some(direction) => Place::Beside {
                    target,
                    direction: along(direction),
                    edge: Edge::After,
                    slot: slot(),
                },
                None => Place::Group { target },
            }
        }
        (None, None, workspace) => Place::NewTab {
            workspace: match workspace {
                Some(asked) => workspace_named(&state, asked)?.id,
                None => home,
            },
            tab: TabId(worker.layout.reserve_id()),
            slot: slot(),
        },
    };
    let built = apply(
        worker,
        Op::PlaceSurface {
            surface,
            place,
            focus,
        },
    )?;
    let at = built
        .state
        .find_surface(surface)
        .ok_or_else(|| not_found(format!("surface {id} not found")))?;
    to_value(Placed {
        surface_id: id,
        pane_id: at.pane.get(),
        tab_id: at.tab.get(),
        workspace_id: at.workspace.get(),
        revision: worker.layout.view_revision(at.workspace),
    })
}

struct Shown {
    facts: Facts,
    details: SurfaceDetails,
    known: Option<Arc<Registered>>,
}

fn shown(worker: &Arc<Worker>, id: u64) -> Result<Shown, ServeError> {
    worker.settle_surfaces();
    let state = worker.layout.current_state();
    let surface = SurfaceId(id);
    let (held, workspace) = state
        .surface(surface)
        .zip(state.workspace_of_surface(surface))
        .ok_or_else(|| not_found(format!("surface {id} not found")))?;
    Ok(shown_in(worker, &state, workspace, held))
}

fn shown_in(worker: &Worker, state: &State, workspace: &Workspace, held: &Surface) -> Shown {
    let id = held.id.get();
    let at = state.find_surface(held.id);
    let layer = at.and_then(|at| state.tab(at.tab)?.layer_of(at.slot));
    let facts = worker.surfaces.facts_of(id, &held.definition);
    let known = worker.surfaces.get(&facts.type_name);
    let live = if held.has_session() && (known.is_some() || held.definition.host.is_some()) {
        held.session()
            .and_then(|session| worker.core.host().inspect(session).ok())
            .is_some_and(|session| session.live)
    } else if held.definition.host.is_some() {
        worker.surfaces.remote_block(id).is_some()
    } else {
        known.is_some() && worker.surfaces.runs(id, &facts.type_name)
    };
    let availability = worker
        .surfaces
        .availability_of_definition(id, &held.definition);
    let shown = facts.clone();
    Shown {
        details: SurfaceDetails {
            surface_id: id,
            workspace_id: workspace.id.get(),
            placement: match (at, layer) {
                (None, _) => Placement::Detached,
                (Some(_), Some(_)) => Placement::Floating,
                (Some(_), None) => Placement::Tiled,
            },
            tab_id: at.map(|at| at.tab.get()),
            layer_id: layer.map(|layer| layer.id.get()),
            slot_id: at.map(|at| at.slot.get()),
            pane_id: at.map(|at| at.pane.get()),
            type_name: shown.type_name,
            variant: shown.variant,
            label: shown.label,
            ui: shown.ui,
            drag: shown.drag,
            drop: shown.drop,
            live,
            availability,
            owner: held
                .session()
                .and_then(|session| worker.layout.owner_of(session)),
            session: held.session().map(ToString::to_string),
            host_id: match &held.definition.host {
                Some(host) => worker.core.host().host_id_of(host),
                None => paneflow_host::machine::host_id().map(str::to_owned),
            },
            host: held.definition.host.clone(),
        },
        facts,
        known,
    }
}

pub(crate) fn list_of_workspace(
    worker: &Arc<Worker>,
    call: Call<'_, WorkspaceIdParams>,
) -> Result<Value, ServeError> {
    worker.settle_surfaces();
    let state = worker.layout.current_state();
    let workspace = workspace_named(&state, call.params.workspace_id)?;
    to_value(SurfaceDetailsList {
        surfaces: workspace
            .surfaces()
            .map(|held| shown_in(worker, &state, workspace, held).details)
            .collect(),
    })
}

pub(crate) fn describe(
    worker: &Arc<Worker>,
    call: Call<'_, SurfaceIdParams>,
) -> Result<Value, ServeError> {
    let shown = shown(worker, call.params.surface_id)?;
    let remote_api = worker
        .surfaces
        .remote_blocks()
        .get(&call.params.surface_id)
        .map(|remote| remote.variant.api.clone());
    let run = match worker.surfaces.remote_block(call.params.surface_id) {
        Some(block) => block.run(),
        None => worker.surfaces.run_of(call.params.surface_id),
    };
    to_value(Described {
        run,
        surface: shown.details,
        api: remote_api
            .or_else(|| shown.known.map(|known| known.described.api.clone()))
            .unwrap_or_default(),
    })
}

pub(crate) fn actions(
    worker: &Arc<Worker>,
    call: Call<'_, SurfaceIdParams>,
) -> Result<Value, ServeError> {
    let id = call.params.surface_id;
    if let Some(remote) = remote_surface(worker, id) {
        call.authority
            .refuse_in_sandbox("actions of a surface on a host")?;
        let client = worker.client_of(call.connection);
        return ask_remote_surface(
            worker,
            id,
            remote,
            client.as_deref(),
            FarSurfaceRequest::Actions,
        );
    }
    let shown = shown(worker, id)?;
    let Some(known) = shown.known else {
        return to_value(AvailableActions::default());
    };
    let keymap = worker.config.window_shortcuts().bindings;
    let running = match worker.surfaces.ready(id, &shown.facts.type_name) {
        Ok(running) => Some(running),
        Err(error) if error.code == ERR_DEADLINE => return Err(error),
        Err(_) => None,
    };
    let availability = worker.surfaces.availability(id, &shown.facts.type_name);
    let disabled = match availability {
        Some(availability) => Some(availability.explanation().to_string()),
        None => {
            (!shown.details.live && running.is_none()).then(|| "The surface has ended.".to_string())
        }
    };
    let mut declared = Vec::new();
    for (name, method) in &known.described.api.methods {
        let run_by = known.driver.key_action(name);
        for action in &method.actions {
            declared.push(AvailableAction {
                method: name.clone(),
                args: action.args.clone(),
                title: action.title.clone(),
                description: action.description.clone(),
                category: action.category.clone(),
                keys: keymap
                    .iter()
                    .map(|bound| &bound.binding)
                    .filter(|bound| run_by == Some(bound.action.as_str()))
                    .map(|bound| bound.key.clone())
                    .collect(),
                checked: None,
                disabled_reason: disabled.clone(),
            });
        }
    }
    to_value(AvailableActions {
        actions: match running {
            Some(running) => running.actions(declared)?,
            None => declared,
        },
    })
}

struct Asked {
    shown: Shown,
    known: Arc<Registered>,
    args: Map<String, Value>,
}

fn asked(worker: &Arc<Worker>, params: &CallParams) -> Result<Asked, ServeError> {
    let shown = shown(worker, params.surface_id)?;
    let type_name = &shown.facts.type_name;
    let method = &params.method;
    if let Some(availability) = &shown.details.availability
        && !availability.is_starting()
    {
        return Err(unavailable(
            &format!("surface {}", params.surface_id),
            availability,
        ));
    }
    let known = shown
        .known
        .clone()
        .ok_or_else(|| not_running(params.surface_id))?;
    let declared = known.described.api.methods.get(method).ok_or_else(|| {
        not_found(format!(
            "a surface of type {type_name} has no method {method}"
        ))
    })?;
    let args = params.args.clone().unwrap_or_default();
    known.driver.check_call(method, &args)?;
    check(Some(&declared.input_schema), &args, method)?;
    if !shown.details.live {
        return Err(not_running(params.surface_id));
    }
    Ok(Asked { shown, known, args })
}

pub(crate) fn api_call(worker: &Arc<Worker>, params: &Value) -> Option<(&'static str, Value)> {
    let params: CallParams = serde_json::from_value(params.clone()).ok()?;
    if remote_surface(worker, params.surface_id).is_some() {
        return None;
    }
    let asked = asked(worker, &params).ok()?;
    let method = asked.known.driver.api_method(&params.method)?;
    let mut args = asked.args;
    args.insert("session".into(), asked.shown.details.session?.into());
    Some((method, Value::Object(args)))
}

pub(super) fn caller<P>(worker: &Worker, call: &Call<'_, P>) -> Option<SurfaceCaller> {
    (call.connection != crate::layout_authority::ConnectionId::INTERNAL).then(|| SurfaceCaller {
        client_id: worker.client_of(call.connection),
        principal: call.authority.principal.clone(),
        connection: call.connection,
        ticket_issuer: call.authority.ticket_issuer.clone(),
    })
}

pub(crate) fn call(worker: &Arc<Worker>, call: Call<'_, CallParams>) -> Result<Value, ServeError> {
    let caller = caller(worker, &call);
    let params = call.params;
    if let Some(remote) = remote_surface(worker, params.surface_id) {
        call.authority
            .refuse_in_sandbox("calling a surface on a host")?;
        return ask_remote_surface(
            worker,
            params.surface_id,
            remote,
            caller
                .as_ref()
                .and_then(|caller| caller.client_id.as_deref()),
            FarSurfaceRequest::Call {
                method: params.method,
                args: params.args,
                run: params.run,
            },
        );
    }
    let asked = asked(worker, &params)?;
    if !asked.known.driver.answers_a_sandboxed_pane() {
        call.authority.refuse_in_sandbox(&format!(
            "the method {} of a surface of type {}",
            params.method, asked.shown.facts.type_name
        ))?;
    }
    let takes_drop = params.method == "drop" && !asked.shown.facts.drop.is_empty();
    let offers_drag = params.method == "drag" && !asked.shown.facts.drag.is_empty();
    if takes_drop {
        validate_inline_drag(asked.args.get("items"))?;
    }
    let running = worker
        .surfaces
        .ready(params.surface_id, &asked.shown.facts.type_name)?;
    running.check_run(params.run.as_deref())?;
    let response = running.call(params.method, asked.args, caller)?;
    if offers_drag {
        validate_inline_drag(response.get("items"))?;
    }
    Ok(response)
}

pub(crate) enum RemoteSurface {
    Drawn(SessionId),
    Block(Arc<FarBlock>),
    NotBackYet(ServeError),
}

pub(crate) fn remote_surface(worker: &Worker, id: u64) -> Option<RemoteSurface> {
    let state = worker.layout.current_state();
    let surface = state
        .surface(SurfaceId(id))
        .filter(|surface| surface.definition.host.is_some() && !surface.definition.is_terminal())?;
    if let Some(session) = surface.session() {
        return Some(RemoteSurface::Drawn(session.clone()));
    }
    let block = || worker.surfaces.remote_block(id).map(RemoteSurface::Block);
    block()
        .or_else(|| {
            worker
                .surfaces
                .availability_of_definition(id, &surface.definition)
                .map(|availability| RemoteSurface::NotBackYet(not_back_yet(id, &availability)))
        })
        .or_else(block)
}

fn ask_remote_surface(
    worker: &Worker,
    surface: u64,
    remote: RemoteSurface,
    client: Option<&str>,
    request: FarSurfaceRequest,
) -> Result<Value, ServeError> {
    if let Some(order) = OrderHold::current() {
        order.release();
    }
    paneflow_wire::step_aside();
    match remote {
        RemoteSurface::Drawn(session) => worker
            .core
            .host()
            .call_far_surface(&session, client, request)
            .map_err(|error| {
                let is_away = matches!(error.code, ERR_SESSION_NOT_LIVE | ERR_LAUNCH_PENDING);
                match worker.surfaces.unfinished_restore(surface) {
                    Some(availability) if is_away => not_back_yet(surface, &availability),
                    _ => remote_error(error),
                }
            }),
        RemoteSurface::Block(block) => block.request(client, request).map_err(remote_error),
        RemoteSurface::NotBackYet(error) => Err(error),
    }
}
