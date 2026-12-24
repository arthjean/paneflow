use std::path::{Path, PathBuf};
use std::sync::Arc;

use paneflow_api::methods::NoParams;
use paneflow_api::methods::surface::SplitDirection;
use paneflow_api::methods::surface_type::{
    AvailableAction, AvailableActions, CallParams, CreateParams, Created, Described,
    SurfaceDetails, SurfaceIdParams,
};
use paneflow_config::schema::SurfaceDefinition;
use paneflow_host::worker_lane::ERR_NOT_FOUND;
use paneflow_layout::{
    Direction, Edge, NewNode, NewPane, NewSurface, NewTab, Op, SlotId, State, SurfaceId, TabId,
};
use serde_json::{Map, Value};

use super::{Facts, Registered};
use crate::authority::Authority;
use crate::registry::{Call, ServeError};
use crate::server::{Worker, to_value};
use crate::structural::{
    anchor_slot, answer, apply, decide_split, sanitize_pane_name, tab_worktrees, type_into,
};

fn not_found(message: String) -> ServeError {
    ServeError {
        code: ERR_NOT_FOUND,
        message,
        data: None,
    }
}

fn not_running(surface: u64) -> ServeError {
    ServeError {
        code: paneflow_host::protocol::ERR_SESSION_NOT_LIVE,
        message: format!("surface {surface} is not running"),
        data: Some(serde_json::json!({"reason": "surface_not_live"})),
    }
}

fn check(schema: Option<&Value>, given: &Map<String, Value>, what: &str) -> Result<(), ServeError> {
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

fn placement(
    worker: &Worker,
    state: &State,
    surface: SurfaceId,
    definition: SurfaceDefinition,
    beside: (Option<u64>, Option<SplitDirection>),
) -> Result<Op, ServeError> {
    let (anchor, direction) = beside;
    let (index, _, slot) = anchor_slot(state, anchor)?;
    let new = NewSurface {
        id: surface,
        definition,
    };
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
            direction: match direction {
                SplitDirection::Horizontal => Direction::Horizontal,
                SplitDirection::Vertical => Direction::Vertical,
            },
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

pub(crate) fn create(
    worker: &Arc<Worker>,
    call: Call<'_, CreateParams>,
) -> Result<Value, ServeError> {
    let beside = (call.params.surface_id, call.params.direction);
    let (known, mut definition) = defined(worker, call.params, call.authority)?;
    let state = worker.layout.current_state();
    let surface = SurfaceId(worker.layout.reserve_id());
    let mut typed = (None, None);
    if known.described.process {
        let (index, tab, _) = anchor_slot(&state, beside.0)?;
        let workspace = &state.workspaces[index];
        let fallback = (!workspace.cwd.is_empty()).then(|| PathBuf::from(&workspace.cwd));
        let decision = decide_split(
            definition.cwd.as_deref(),
            None,
            tab,
            &tab_worktrees(workspace),
            fallback,
        )?;
        definition.cwd = decision
            .cwd
            .as_deref()
            .map(|cwd: &Path| cwd.display().to_string());
        typed = (definition.command.clone(), definition.prompt.take());
    }
    let op = placement(worker, &state, surface, definition.clone(), beside)?;
    if !known.described.process
        && let Err(error) = worker.start_before_placing(&known, surface.get(), definition)
    {
        worker.surfaces.forget(surface.get());
        return Err(error);
    }
    let built = apply(worker, op).inspect_err(|_| worker.surfaces.forget(surface.get()))?;
    let (command, prompt) = typed;
    type_into(worker, &built.created, surface, command, prompt);
    let created = built
        .state
        .surface(surface)
        .zip(built.state.find_surface(surface))
        .map(|(shown, at)| {
            let facts = worker.surfaces.facts(&shown.definition);
            Created {
                surface_id: surface.get(),
                pane_id: at.pane.get(),
                tab_id: at.tab.get(),
                workspace_id: at.workspace.get(),
                type_name: facts.type_name,
                variant: facts.variant,
                session: shown.session().map(ToString::to_string),
            }
        });
    let value = match created {
        Some(created) => to_value(created)?,
        None if built.launch_error.is_none() => return Err(not_running(surface.get())),
        None => Value::Null,
    };
    answer(built.launch_error, value)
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
    let (held, at) = state
        .surface(surface)
        .zip(state.find_surface(surface))
        .ok_or_else(|| not_found(format!("surface {id} not found")))?;
    let facts = worker.surfaces.facts(&held.definition);
    let known = worker.surfaces.get(&facts.type_name);
    let live = match &known {
        Some(known) if known.described.process => held
            .session()
            .and_then(|session| worker.core.host().inspect(session).ok())
            .is_some_and(|session| session.live),
        Some(_) => worker.surfaces.runs(id, &facts.type_name),
        None => false,
    };
    let shown = facts.clone();
    Ok(Shown {
        details: SurfaceDetails {
            surface_id: id,
            workspace_id: at.workspace.get(),
            tab_id: at.tab.get(),
            layer_id: state
                .tab(at.tab)
                .and_then(|tab| tab.layer_of(at.slot))
                .map(|layer| layer.id.get()),
            slot_id: at.slot.get(),
            pane_id: at.pane.get(),
            type_name: shown.type_name,
            variant: shown.variant,
            label: shown.label,
            ui: shown.ui,
            drag: shown.drag,
            drop: shown.drop,
            live,
            owner: None,
            session: held.session().map(ToString::to_string),
        },
        facts,
        known,
    })
}

pub(crate) fn describe(
    worker: &Arc<Worker>,
    call: Call<'_, SurfaceIdParams>,
) -> Result<Value, ServeError> {
    let shown = shown(worker, call.params.surface_id)?;
    to_value(Described {
        surface: shown.details,
        api: shown
            .known
            .map(|known| known.described.api.clone())
            .unwrap_or_default(),
    })
}

pub(crate) fn actions(
    worker: &Arc<Worker>,
    call: Call<'_, SurfaceIdParams>,
) -> Result<Value, ServeError> {
    let id = call.params.surface_id;
    let shown = shown(worker, id)?;
    let Some(known) = shown.known else {
        return to_value(AvailableActions::default());
    };
    let keymap = worker.config.window_shortcuts().bindings;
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
                disabled_reason: (!shown.details.live)
                    .then(|| "The surface has ended.".to_string()),
            });
        }
    }
    to_value(AvailableActions {
        actions: match worker.surfaces.running(id) {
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
    check(Some(&declared.input_schema), &args, method)?;
    if !shown.details.live {
        return Err(not_running(params.surface_id));
    }
    Ok(Asked { shown, known, args })
}

pub(crate) fn api_call(worker: &Arc<Worker>, params: &Value) -> Option<(&'static str, Value)> {
    let params: CallParams = serde_json::from_value(params.clone()).ok()?;
    let asked = asked(worker, &params).ok()?;
    let method = asked.known.driver.api_method(&params.method)?;
    let mut args = asked.args;
    args.insert("session".into(), asked.shown.details.session?.into());
    Some((method, Value::Object(args)))
}

pub(crate) fn call(worker: &Arc<Worker>, call: Call<'_, CallParams>) -> Result<Value, ServeError> {
    let params = call.params;
    let asked = asked(worker, &params)?;
    worker
        .surfaces
        .running(params.surface_id)
        .ok_or_else(|| not_running(params.surface_id))?
        .call(params.method, asked.args)
}
