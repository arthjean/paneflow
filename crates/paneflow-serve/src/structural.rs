use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use paneflow_api::methods::{ManagedWorktreeSpec, closing, surface, workspace};
use paneflow_config::schema::{LayoutNode, SpaceId, SurfaceDefinition};
use paneflow_layout::{
    Direction, Edge, NewNode, NewPane, NewSurface, NewTab, NewWorkspace, Op, Preset, SlotId, State,
    SurfaceId, TabId, WorkspaceId,
};
use serde_json::{Value, json};

use crate::authority::Authority;
use crate::closed_worktrees::listed_by_a_workspace;
use crate::layout_authority::{ConnectionId, Requester};
use crate::registry::{Call, ServeError};
use crate::server::{Worker, to_value};
use crate::typing::Typed;
use paneflow_host::host::{CreatedSession, InheritedSandbox};

const DEFAULT_SPACE_NAME: &str = "Default";

pub(crate) fn load_config(worker: &Worker) -> paneflow_config::schema::PaneFlowConfig {
    paneflow_config::loader::load_config_from_path(&paneflow_home::config_path_in(&worker.home))
}

fn invalid(message: impl Into<String>) -> ServeError {
    ServeError::invalid_params(message)
}

fn strip_invisible(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !matches!(
                *c as u32,
                0x200B..=0x200F | 0x202A..=0x202E | 0x2066..=0x2069 | 0xFEFF
            )
        })
        .collect()
}

pub fn sanitize_pane_name(raw: &str) -> Option<String> {
    paneflow_layout::explicit_name(Some(strip_invisible(raw)))
}

fn label_of(label: Option<&String>, name: Option<&String>) -> Option<String> {
    label.or(name).and_then(|raw| sanitize_pane_name(raw))
}

pub fn canonical_cwd(raw: &str) -> Result<PathBuf, ServeError> {
    paneflow_launch::cwd::canonical_dir(raw).map_err(invalid)
}

fn canonical_dir(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path)
        .ok()
        .map(paneflow_launch::cwd::strip_verbatim_prefix)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
    pub record: paneflow_config::schema::ManagedWorktreeDef,
}

fn worktree_of(spec: Option<&ManagedWorktreeSpec>) -> Option<Worktree> {
    let spec = spec?;
    let record = paneflow_git::worktree::record(
        spec.path.as_deref()?,
        spec.repo_root.as_deref().unwrap_or_default(),
        spec.branch.as_deref().unwrap_or_default(),
        spec.teardown.as_deref().unwrap_or_default(),
    )?;
    Some(Worktree {
        record: paneflow_config::schema::ManagedWorktreeDef {
            path: record.path.display().to_string(),
            repo_root: record.repo_root.display().to_string(),
            branch: record.branch.clone(),
            teardown: record.teardown.to_string(),
        },
        path: record.path,
        branch: record.branch,
    })
}

fn outside_worktree(cwd: &Path, worktree: &Path) -> ServeError {
    invalid(format!(
        "cwd {} is outside the worktree {} bound to this tab",
        cwd.display(),
        worktree.display()
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Tab(TabId),
    NewTab(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub target: Target,
    pub cwd: Option<PathBuf>,
}

pub fn worktree_request_cwd(
    explicit: Option<&str>,
    anchor_worktree: Option<&str>,
    workspace_cwd: &str,
) -> Option<String> {
    explicit
        .filter(|cwd| !cwd.is_empty())
        .or(anchor_worktree)
        .or_else(|| (!workspace_cwd.is_empty()).then_some(workspace_cwd))
        .map(str::to_owned)
}

pub fn decide_split(
    cwd: Option<&str>,
    worktree: Option<&Path>,
    anchor_tab: TabId,
    tabs: &[(TabId, Option<PathBuf>)],
    fallback: Option<PathBuf>,
) -> Result<Decision, ServeError> {
    let explicit = cwd.map(canonical_cwd).transpose()?;
    if let Some(worktree) = worktree {
        let root = canonical_dir(worktree).ok_or_else(|| {
            invalid(format!(
                "managed_worktree path {} does not exist",
                worktree.display()
            ))
        })?;
        if let Some(cwd) = &explicit
            && !cwd.starts_with(&root)
        {
            return Err(outside_worktree(cwd, worktree));
        }
        let target = tabs
            .iter()
            .find(|(_, bound)| bound.as_deref().and_then(canonical_dir).as_ref() == Some(&root))
            .map_or_else(
                || Target::NewTab(worktree.to_path_buf()),
                |(id, _)| Target::Tab(*id),
            );
        return Ok(Decision {
            target,
            cwd: Some(explicit.unwrap_or_else(|| worktree.to_path_buf())),
        });
    }
    let anchor = Target::Tab(anchor_tab);
    let bound = tabs
        .iter()
        .find(|(id, _)| *id == anchor_tab)
        .and_then(|(_, worktree)| worktree.clone());
    let Some(bound) = bound else {
        return Ok(Decision {
            target: anchor,
            cwd: explicit.or(fallback),
        });
    };
    let root = canonical_dir(&bound);
    let inside = |cwd: &Path| root.as_ref().is_some_and(|root| cwd.starts_with(root));
    match explicit {
        Some(cwd) if inside(&cwd) => Ok(Decision {
            target: anchor,
            cwd: Some(cwd),
        }),
        Some(cwd) => Err(outside_worktree(&cwd, &bound)),
        None => Ok(Decision {
            target: anchor,
            cwd: Some(bound),
        }),
    }
}

pub fn target_space(
    config: &paneflow_config::schema::PaneFlowConfig,
    active: Option<&SpaceId>,
    requested: Option<&str>,
) -> Result<Option<SpaceId>, ServeError> {
    let Some(value) = requested else {
        return Ok(active.cloned());
    };
    let folded = value.trim().to_lowercase();
    if folded == DEFAULT_SPACE_NAME.to_lowercase() {
        return Ok(None);
    }
    config
        .spaces
        .iter()
        .find(|space| {
            space.id.as_str() == value.trim() || space.name.trim().to_lowercase() == folded
        })
        .map(|space| Some(space.id.clone()))
        .ok_or_else(|| invalid(format!("unknown space: {value}")))
}

pub(crate) fn terminal_definition(
    cwd: Option<&Path>,
    env: Option<HashMap<String, String>>,
    command: Option<String>,
    prompt: Option<String>,
    name: Option<String>,
) -> SurfaceDefinition {
    SurfaceDefinition {
        surface_type: Some("terminal".to_string()),
        cwd: cwd.map(|cwd| cwd.display().to_string()),
        env: env.filter(|env| !env.is_empty()),
        command: command.filter(|text| !text.is_empty()),
        prompt: prompt.filter(|text| !text.is_empty()),
        custom_name: name,
        ..SurfaceDefinition::default()
    }
}

fn env_map(env: Option<paneflow_api::methods::EnvMap>) -> Option<HashMap<String, String>> {
    env.map(|env| env.into_iter().collect())
}

pub fn inherit_sandbox(
    sandbox: Option<&InheritedSandbox>,
    env: Option<HashMap<String, String>>,
) -> Option<HashMap<String, String>> {
    let Some(inherited) = sandbox else {
        return env;
    };
    let mut env = env.unwrap_or_default();
    let key = paneflow_config::schema::SANDBOX_REQUEST_ENV;
    let stronger = env
        .get(key)
        .is_some_and(|asked| asked == paneflow_config::schema::SANDBOX_REQUEST_PANEFLOW_UNIX_SCOPE);
    if !stronger {
        env.insert(
            key.to_string(),
            inherited.profile.request_value().to_string(),
        );
    }
    env.insert(
        paneflow_config::schema::SANDBOX_FOLDER_ENV.to_string(),
        inherited.folder_request(),
    );
    Some(env)
}

pub(crate) fn cwd_or_sandbox_folder(
    sandbox: Option<&InheritedSandbox>,
    cwd: Option<String>,
) -> Option<String> {
    cwd.filter(|cwd| !cwd.trim().is_empty())
        .or_else(|| sandbox?.default_cwd())
}

fn confine_layout(
    worker: &Worker,
    authority: &crate::authority::Authority,
    node: LayoutNode,
) -> Result<LayoutNode, ServeError> {
    Ok(match node {
        LayoutNode::Pane { surfaces } => {
            let surfaces = if surfaces.is_empty() {
                vec![terminal_definition(None, None, None, None, None)]
            } else {
                surfaces
            };
            LayoutNode::Pane {
                surfaces: surfaces
                    .into_iter()
                    .map(|definition| worker.confined(authority, definition))
                    .collect::<Result<_, _>>()?,
            }
        }
        LayoutNode::Split {
            direction,
            ratio,
            ratios,
            children,
        } => LayoutNode::Split {
            direction,
            ratio,
            ratios,
            children: children
                .into_iter()
                .map(|child| confine_layout(worker, authority, child))
                .collect::<Result<_, _>>()?,
        },
    })
}

pub(crate) struct Built {
    pub(crate) state: State,
    pub(crate) created: HashMap<SurfaceId, CreatedSession>,
    pub(crate) launch_error: Option<ServeError>,
}

pub(crate) fn answer(launch_error: Option<ServeError>, value: Value) -> Result<Value, ServeError> {
    match launch_error {
        Some(error) => Err(error),
        None => Ok(value),
    }
}

fn index_out_of_bounds(index: usize, len: usize) -> ServeError {
    invalid(format!("index {index} is out of bounds ({len} workspaces)"))
}

pub(crate) fn apply(worker: &Arc<Worker>, op: Op) -> Result<Built, ServeError> {
    apply_for_launch(worker, op, None)
}

pub(crate) fn apply_for_launch(
    worker: &Arc<Worker>,
    op: Op,
    authority: Option<&Authority>,
) -> Result<Built, ServeError> {
    let value = serde_json::to_value(&op)
        .map_err(|error| ServeError::internal(format!("the op does not encode: {error}")))?;
    let requester = Requester {
        authority,
        ..crate::layout_authority::ConnectionId::INTERNAL.into()
    };
    let outcome = worker.apply_layout_op(requester, value, None)?;
    Ok(Built {
        state: worker.layout.current_state(),
        created: outcome.created.into_iter().collect(),
        launch_error: outcome.launch_error,
    })
}

pub(crate) fn type_into(
    worker: &Arc<Worker>,
    created: &HashMap<SurfaceId, CreatedSession>,
    surface: SurfaceId,
    command: Option<String>,
    prompt: Option<String>,
) {
    let Some(created) = created.get(&surface) else {
        return;
    };
    if let Some(typed) = Typed::new(command, prompt) {
        crate::typing::type_when_settled(worker.core.clone(), created.clone(), typed);
    }
}

pub(crate) fn not_found(message: String) -> ServeError {
    ServeError {
        code: paneflow_host::worker_lane::ERR_NOT_FOUND,
        message,
        data: Some(json!({"reason": "not_found"})),
    }
}

fn not_in_a_tab(state: &State, surface: u64) -> ServeError {
    if state.is_detached(SurfaceId(surface)) {
        return invalid(format!(
            "surface {surface} is detached; surface.place shows it in a tab"
        ));
    }
    invalid(format!("surface_id {surface} not found"))
}

pub(crate) fn anchor_slot(
    state: &State,
    surface: Option<u64>,
) -> Result<(usize, TabId, Option<SlotId>), ServeError> {
    if let Some(surface) = surface {
        let location = state
            .find_surface(SurfaceId(surface))
            .ok_or_else(|| not_in_a_tab(state, surface))?;
        return Ok((location.workspace_index, location.tab, Some(location.slot)));
    }
    let index = state.active_workspace;
    let ws = state
        .workspaces
        .get(index)
        .ok_or_else(|| invalid("No active workspace"))?;
    let tab = ws
        .active_tab()
        .ok_or_else(|| invalid("No active workspace"))?;
    let pane = tab.focused.or_else(|| tab.first_shown_slot());
    Ok((index, tab.id, pane))
}

fn divided(
    state: &State,
    params: &surface::SplitParams,
) -> Result<(usize, TabId, Option<SlotId>), ServeError> {
    match (params.surface_id, params.split_id, params.tab_id) {
        (surface, None, None) => anchor_slot(state, surface),
        (None, Some(id), None) => {
            let (ws, tab) = state
                .find_split(paneflow_layout::SplitId(id))
                .ok_or_else(|| not_found(format!("split {id} not found")))?;
            Ok((ws, state.workspaces[ws].tabs[tab].id, Some(SlotId(id))))
        }
        (None, None, Some(id)) => {
            let (ws, tab) = state
                .find_tab(TabId(id))
                .ok_or_else(|| not_found(format!("tab {id} not found")))?;
            let tab = &state.workspaces[ws].tabs[tab];
            Ok((ws, tab.id, tab.slot_with_the_focus()))
        }
        _ => Err(invalid("surface_id, split_id and tab_id are exclusive")),
    }
}

fn anchor_id(state: &State, target: SlotId) -> u64 {
    state
        .slot(target)
        .and_then(|slot| slot.active_surface())
        .map_or(target.get(), |surface| surface.id.get())
}

pub(crate) fn tab_worktrees(
    workspace: &paneflow_layout::Workspace,
) -> Vec<(TabId, Option<PathBuf>)> {
    workspace
        .tabs
        .iter()
        .map(|tab| (tab.id, tab.worktree.as_ref().map(PathBuf::from)))
        .collect()
}

fn workspace_pane_count(state: &State, index: usize) -> usize {
    state.workspaces.get(index).map_or(0, |ws| {
        ws.tabs.iter().map(paneflow_layout::Tab::slot_count).sum()
    })
}

pub(crate) fn surface_split(
    worker: &Arc<Worker>,
    call: Call<'_, surface::SplitParams>,
) -> Result<Value, ServeError> {
    split(worker, call.params, call.authority, false)
}

pub(crate) fn split_by_key(
    worker: &Arc<Worker>,
    principal: &paneflow_api::Principal,
    surface_id: u64,
    direction: surface::SplitDirection,
) -> Result<Value, ServeError> {
    let descriptor = paneflow_api::Descriptor::of::<surface::Split>();
    let mut raw = json!({"surface_id":surface_id, "direction":direction});
    let authority = crate::authority::authorize_call(worker, principal, &descriptor, &mut raw)?;
    let params = serde_json::from_value(raw).map_err(|error| invalid(error.to_string()))?;
    split(worker, params, &authority, true)
}

fn split(
    worker: &Arc<Worker>,
    params: surface::SplitParams,
    authority: &crate::authority::Authority,
    focus: bool,
) -> Result<Value, ServeError> {
    let (direction, direction_name) = match params.direction {
        surface::SplitDirection::Horizontal => (Direction::Horizontal, "horizontal"),
        surface::SplitDirection::Vertical => (Direction::Vertical, "vertical"),
    };
    if params.worktree.is_some() && params.managed_worktree.is_some() {
        return Err(invalid("worktree and managed_worktree are exclusive"));
    }
    if params.worktree.is_some() || params.managed_worktree.is_some() {
        authority.refuse_in_sandbox("a worktree")?;
    }
    let state = worker.layout.current_state();
    let (ws_index, anchor_tab, anchor) = divided(&state, &params)?;
    let ws = &state.workspaces[ws_index];
    let request = params.worktree.clone().map(|request| {
        let anchor_worktree = ws
            .tabs
            .iter()
            .find(|tab| tab.id == anchor_tab)
            .and_then(|tab| tab.worktree.as_deref());
        crate::worktrees::request_of(
            request,
            worktree_request_cwd(params.cwd.as_deref(), anchor_worktree, &ws.cwd),
        )
    });
    let mut prepared = crate::worktrees::prepare(
        &load_config(worker),
        &state,
        ws.space.as_ref(),
        vec![request],
    )?;
    let created = match prepared.plans.first().and_then(Option::as_ref) {
        Some(plan) => Some((created_worktree(plan)?, created_worktree_cwd(plan)?)),
        None => None,
    };
    let worktree = match &created {
        Some((worktree, _)) => Some(worktree.clone()),
        None => worktree_of(params.managed_worktree.as_ref()),
    };
    let split_cwd = match &created {
        Some((_, cwd)) => Some(cwd.display().to_string()),
        None => cwd_or_sandbox_folder(authority.sandbox.as_ref(), params.cwd.clone()),
    };
    let fallback = (!ws.cwd.is_empty()).then(|| PathBuf::from(&ws.cwd));
    let decision = decide_split(
        split_cwd.as_deref(),
        worktree.as_ref().map(|worktree| worktree.path.as_path()),
        anchor_tab,
        &tab_worktrees(ws),
        fallback,
    )?;
    let workspace_id = ws.id;
    let surface = SurfaceId(worker.layout.reserve_id());
    let pane = SlotId(worker.layout.reserve_id());
    let definition = terminal_definition(
        decision.cwd.as_deref(),
        inherit_sandbox(authority.sandbox.as_ref(), env_map(params.env)),
        params.command.clone(),
        None,
        label_of(params.label.as_ref(), params.name.as_ref()),
    );
    let new_pane = NewPane {
        id: pane,
        surfaces: vec![NewSurface {
            id: surface,
            definition,
        }],
        active: 0,
    };
    let new_tab = matches!(decision.target, Target::NewTab(_));
    let mut anchor_answered = None;
    let (placed_tab, op) = match decision.target {
        Target::Tab(tab) => {
            let target = match anchor.filter(|_| tab == anchor_tab) {
                Some(pane) => pane,
                None => state
                    .tab(tab)
                    .and_then(|tab| tab.focused.or_else(|| tab.first_shown_slot()))
                    .ok_or_else(|| invalid("the target tab holds no pane"))?,
            };
            anchor_answered = Some(anchor_id(&state, target));
            (
                tab,
                Op::Split {
                    target,
                    direction,
                    edge: Edge::After,
                    pane: new_pane.into(),
                    focus,
                    ratio: None,
                },
            )
        }
        Target::NewTab(path) => {
            let placed_tab = TabId(worker.layout.reserve_id());
            let op = Op::OpenTab {
                workspace: workspace_id,
                tab: NewTab {
                    id: placed_tab,
                    name: None,
                    worktree: Some(path.display().to_string()),
                    root: Some(NewNode::Pane(new_pane)),
                },
                fill_empty_active: false,
                focus: true,
            };
            (placed_tab, op)
        }
    };
    let mut built = apply(worker, op)?;
    prepared.keep();
    if let Some(worktree) = &worktree {
        record_unlisted_worktree(worker, workspace_id, &worktree.record);
    }
    let launch_error = built.launch_error.take();
    type_into(
        worker,
        &built.created,
        surface,
        params.command,
        params.prompt,
    );
    let ws_index = built
        .state
        .workspace_index(workspace_id)
        .unwrap_or(ws_index);
    let mut done = json!({
        "split": !new_tab,
        "new_tab": new_tab,
        "tab_id": placed_tab.get(),
        "direction": direction_name,
        "panes": workspace_pane_count(&built.state, ws_index),
        "surface_id": surface.get(),
        "anchor_id": anchor_answered,
    });
    if !prepared.notices.is_empty() {
        done["notices"] = json!(std::mem::take(&mut prepared.notices));
    }
    answer(launch_error, done)
}

fn surface_or_focused(state: &State, surface: Option<u64>) -> Result<SurfaceId, ServeError> {
    if let Some(surface) = surface {
        return state
            .surface(SurfaceId(surface))
            .map(|known| known.id)
            .ok_or_else(|| invalid(format!("surface_id {surface} not found")));
    }
    let (_, tab, slot) = anchor_slot(state, None)?;
    slot.and_then(|slot| state.slot(slot))
        .or_else(|| state.tab(tab)?.slots().next())
        .and_then(|slot| slot.active_surface())
        .map(|surface| surface.id)
        .ok_or_else(|| invalid("no surface is focused"))
}

pub(crate) fn surface_rename(
    worker: &Arc<Worker>,
    call: Call<'_, surface::RenameParams>,
) -> Result<Value, ServeError> {
    let state = worker.layout.current_state();
    let surface = surface_or_focused(&state, call.params.surface_id)?;
    let name = call
        .params
        .name
        .as_deref()
        .or(call.params.new_name.as_deref())
        .and_then(sanitize_pane_name);
    apply(
        worker,
        Op::RenameSurface {
            surface,
            name: name.clone(),
        },
    )?;
    Ok(json!({"renamed": true, "name": name}))
}

pub(crate) fn team_split(
    worker: &Arc<Worker>,
    leader: &paneflow_api::Principal,
    leader_sandbox: Option<InheritedSandbox>,
    params: surface::SplitParams,
) -> Result<Value, ServeError> {
    let authority = crate::authority::Authority {
        principal: leader.clone(),
        sandbox: leader_sandbox,
        client: None,
        ticket_issuer: None,
        launch_output: None,
    };
    let raw = Value::Null;
    surface_split(
        worker,
        Call {
            params,
            raw: &raw,
            connection: crate::server::next_connection(),
            authority: &authority,
        },
    )
}

pub(crate) fn team_rename(
    worker: &Arc<Worker>,
    surface: u64,
    name: &str,
) -> Result<(), ServeError> {
    let state = worker.layout.current_state();
    let surface = surface_or_focused(&state, Some(surface))?;
    apply(
        worker,
        Op::RenameSurface {
            surface,
            name: sanitize_pane_name(name),
        },
    )
    .map(drop)
}

pub(crate) fn team_close(worker: &Arc<Worker>, surface: u64) -> Result<(), ServeError> {
    let state = worker.layout.current_state();
    let surface = surface_or_focused(&state, Some(surface))?;
    apply(
        worker,
        Op::CloseSurface {
            surface,
            keep_last: false,
            undoable_for_secs: 0,
        },
    )
    .map(drop)
}

pub(crate) fn requested_by<'a, P>(call: &Call<'a, P>) -> Requester<'a> {
    Requester {
        connection: call.connection,
        authority: Some(call.authority),
        client: call.authority.client,
        visited: &[],
        guards: &[],
    }
}

fn surface_named(
    state: &State,
    params: &closing::CloseSurfaceParams,
) -> Result<(SurfaceId, WorkspaceId), ServeError> {
    let surface = match (params.surface_id, params.tab_id) {
        (Some(surface), None) => SurfaceId(surface),
        (None, Some(id)) => {
            let tab = state
                .tab(TabId(id))
                .ok_or_else(|| not_found(format!("tab {id} not found")))?;
            tab.slot_in_front()
                .or_else(|| tab.first_shown_slot())
                .and_then(|slot| tab.slot(slot)?.active_surface())
                .map(|surface| surface.id)
                .ok_or_else(|| not_found(format!("tab {id} shows no surface")))?
        }
        _ => return Err(invalid("surface.close takes surface_id or tab_id")),
    };
    let workspace = state
        .workspace_of_surface(surface)
        .map(|held| held.id)
        .filter(|held| params.workspace_id.is_none_or(|asked| held.get() == asked))
        .ok_or_else(|| not_found(format!("surface {} not found", surface.get())))?;
    Ok((surface, workspace))
}

pub(crate) fn surface_close(
    worker: &Arc<Worker>,
    call: Call<'_, closing::CloseSurfaceParams>,
) -> Result<Value, ServeError> {
    let (surface, workspace) = surface_named(&worker.layout.current_state(), &call.params)?;
    let op = Op::CloseSurface {
        surface,
        keep_last: call.params.keep_last,
        undoable_for_secs: call.params.undoable_for_secs.unwrap_or_default(),
    };
    worker.apply_layout_op(requested_by(&call), json!(op), None)?;
    to_value(closing::ClosedSurface {
        surface_id: surface.get(),
        workspace_id: workspace.get(),
        revision: worker.layout.view_revision(workspace),
    })
}

pub(crate) fn undo_close(
    worker: &Arc<Worker>,
    call: Call<'_, paneflow_api::methods::NoParams>,
) -> Result<Value, ServeError> {
    let op = json!(Op::UndoClose { tab: None });
    let outcome = worker.apply_layout_op(requested_by(&call), op, None)?;
    let back = outcome
        .returned
        .ok_or_else(|| ServeError::internal("the undo named nothing it brought back"))?
        .place;
    to_value(closing::Reopened {
        workspace_id: back.workspace.get(),
        tab_id: back.tab.map(TabId::get),
        surface_id: back.surface.map(SurfaceId::get),
        revision: worker.layout.view_revision(back.workspace),
    })
}

pub(crate) fn surface_focus(
    worker: &Arc<Worker>,
    call: Call<'_, surface::FocusParams>,
) -> Result<Value, ServeError> {
    let Some(sid) = call.params.surface_id else {
        return Err(invalid("missing 'surface_id' parameter"));
    };
    let state = worker.layout.current_state();
    let location = state
        .find_surface(SurfaceId(sid))
        .ok_or_else(|| not_in_a_tab(&state, sid))?;
    if call
        .params
        .workspace_id
        .is_some_and(|named| named != location.workspace.get())
    {
        return Err(not_found(format!("surface {sid} not found")));
    }
    let tab = location.tab;
    let mut ops = vec![
        Op::SelectWorkspace {
            workspace: location.workspace,
            focus: true,
        },
        Op::SelectTab { tab },
    ];
    let held = state.tab(tab);
    let hidden_by_a_tile = held.is_some_and(|tab| {
        tab.zoom_covering(location.slot)
            .is_some_and(|zoomed| zoomed != location.slot)
    });
    if let Some(layer) = held.and_then(|tab| tab.layer_of(location.slot)) {
        ops.push(Op::RaiseLayer {
            layer: layer.id,
            above: None,
        });
    } else if hidden_by_a_tile {
        ops.push(Op::FocusPane {
            pane: location.slot,
        });
        ops.push(Op::SetZoom { tab, pane: None });
    }
    ops.push(Op::FocusPane {
        pane: location.slot,
    });
    ops.push(Op::SelectSurface {
        surface: SurfaceId(sid),
    });
    for op in ops {
        apply(worker, op)?;
    }
    Ok(json!({
        "focused": true,
        "surface_id": sid,
        "workspace": location.workspace_index,
        "scope": "workspace",
    }))
}

pub(crate) fn workspace_select(
    worker: &Arc<Worker>,
    call: Call<'_, workspace::IndexParams>,
) -> Result<Value, ServeError> {
    let state = worker.layout.current_state();
    let index = match (call.params.index, call.params.workspace_id) {
        (Some(index), None) => index,
        (None, Some(id)) => state
            .workspace_index(WorkspaceId(id))
            .ok_or_else(|| invalid(format!("workspace {id} not found")))?,
        (None, None) => return Err(invalid("missing 'index' parameter")),
        (Some(_), Some(_)) => return Err(invalid("send either index or workspace_id, not both")),
    };
    let ws = state
        .workspaces
        .get(index)
        .ok_or_else(|| index_out_of_bounds(index, state.workspaces.len()))?;
    apply(
        worker,
        Op::SelectWorkspace {
            workspace: ws.id,
            focus: true,
        },
    )?;
    Ok(json!({"selected": index}))
}

pub(crate) fn workspace_close(
    worker: &Arc<Worker>,
    call: Call<'_, workspace::CloseParams>,
) -> Result<Value, ServeError> {
    let Some(index) = call.params.index else {
        return Err(invalid("missing 'index' parameter"));
    };
    let state = worker.layout.current_state();
    if state.workspaces.len() <= 1 {
        return Err(invalid("Cannot close the last workspace"));
    }
    let ws = state
        .workspaces
        .get(index)
        .ok_or_else(|| index_out_of_bounds(index, state.workspaces.len()))?;
    let requester = Requester {
        connection: ConnectionId::INTERNAL,
        ..requested_by(&call)
    };
    let op = Op::CloseWorkspace {
        workspace: ws.id,
        focus: true,
        undoable_for_secs: call.params.undoable_for_secs.unwrap_or_default(),
    };
    worker.apply_layout_op(requester, json!(op), None)?;
    Ok(json!({"closed": index}))
}

pub(crate) fn record_unlisted_worktree(
    worker: &Arc<Worker>,
    workspace: WorkspaceId,
    record: &paneflow_config::schema::ManagedWorktreeDef,
) {
    if listed_by_a_workspace(&worker.layout.current_state(), &record.path) {
        return;
    }
    if let Err(error) = apply(
        worker,
        Op::RecordWorktree {
            workspace,
            worktree: record.clone(),
        },
    ) {
        log::warn!(
            "paneflow-serve: cannot record the worktree {}: {}",
            record.path,
            error.message
        );
    }
}

fn layout_param(
    raw: Option<paneflow_api::methods::LayoutDocument>,
) -> Result<Option<LayoutNode>, ServeError> {
    raw.map(|document| {
        serde_json::from_value::<LayoutNode>(Value::Object(document.0))
            .map_err(|error| invalid(format!("invalid layout: {error}")))
    })
    .transpose()
}

fn check_pane_count(worker: &Worker, needed: usize) -> Result<(), ServeError> {
    let limit = worker.layout.limits().panes_per_tab;
    if needed == 0 {
        return Err(invalid("layout must hold at least one pane"));
    }
    if !paneflow_layout::Limits::allows(limit, needed) {
        return Err(invalid(format!(
            "layout must hold between 1 and {limit} panes, the limit that --max-panes sets"
        )));
    }
    Ok(())
}

pub struct Planted {
    pub node: NewNode,
    pub terminals: Vec<(SurfaceId, Option<String>, Option<String>)>,
}

pub fn plant(node: &LayoutNode, next: &mut dyn FnMut() -> u64) -> Planted {
    let mut terminals = Vec::new();
    let node = plant_into(node, next, &mut terminals);
    Planted { node, terminals }
}

fn plant_into(
    node: &LayoutNode,
    next: &mut dyn FnMut() -> u64,
    terminals: &mut Vec<(SurfaceId, Option<String>, Option<String>)>,
) -> NewNode {
    match node {
        LayoutNode::Pane { surfaces } => {
            let definitions: Vec<SurfaceDefinition> = if surfaces.is_empty() {
                vec![terminal_definition(None, None, None, None, None)]
            } else {
                surfaces.clone()
            };
            let pane = SlotId(next());
            let active = definitions
                .iter()
                .position(|definition| definition.focus == Some(true))
                .unwrap_or(0);
            let surfaces = definitions
                .into_iter()
                .map(|mut definition| {
                    definition.session = None;
                    let id = SurfaceId(next());
                    if definition.is_terminal() {
                        terminals.push((id, definition.command.clone(), definition.prompt.clone()));
                    }
                    NewSurface { id, definition }
                })
                .collect();
            NewNode::Pane(NewPane {
                id: pane,
                surfaces,
                active,
            })
        }
        LayoutNode::Split {
            direction,
            children,
            ..
        } => NewNode::Split {
            direction: Direction::from_layout_str(direction),
            ratios: node
                .resolved_ratios()
                .into_iter()
                .map(|ratio| ratio as f32)
                .collect(),
            children: children
                .iter()
                .map(|child| plant_into(child, next, terminals))
                .collect(),
        },
    }
}

fn type_planted(
    worker: &Arc<Worker>,
    created: &HashMap<SurfaceId, CreatedSession>,
    terminals: Vec<(SurfaceId, Option<String>, Option<String>)>,
) {
    for (surface, command, prompt) in terminals {
        type_into(worker, created, surface, command, prompt);
    }
}

pub(crate) fn workspace_create(
    worker: &Arc<Worker>,
    call: Call<'_, workspace::CreateParams>,
) -> Result<Value, ServeError> {
    let params = call.params;
    let name = params.name.unwrap_or_else(|| "Terminal".to_string());
    let layout = layout_param(params.layout)?;
    let layout = layout
        .map(|layout| confine_layout(worker, call.authority, layout))
        .transpose()?;
    let cwd = cwd_or_sandbox_folder(call.authority.sandbox.as_ref(), params.cwd)
        .as_deref()
        .map(canonical_cwd)
        .transpose()?;
    let config = load_config(worker);
    let state = worker.layout.current_state();
    let space = target_space(
        &config,
        state.active_space.as_ref(),
        params.space.as_deref(),
    )?;
    let mut next = || worker.layout.reserve_id();
    let planted = match &layout {
        Some(layout) => {
            check_pane_count(worker, layout.leaf_count()).map_err(|error| {
                invalid(format!("layout could not be applied: {}", error.message))
            })?;
            plant(layout, &mut next)
        }
        None => plant(
            &LayoutNode::Pane {
                surfaces: vec![terminal_definition(
                    cwd.as_deref(),
                    inherit_sandbox(call.authority.sandbox.as_ref(), None),
                    None,
                    None,
                    None,
                )],
            },
            &mut next,
        ),
    };
    let workspace_id = WorkspaceId(worker.layout.reserve_id());
    let tab = TabId(worker.layout.reserve_id());
    let workspace_cwd = cwd.unwrap_or_else(paneflow_launch::cwd::implicit_launch_cwd);
    let mut built = apply(
        worker,
        Op::CreateWorkspace {
            workspace: NewWorkspace {
                id: workspace_id,
                title: name,
                cwd: workspace_cwd.display().to_string(),
                space,
                durable_id: Some(paneflow_config::schema::WorkspaceId::new()),
                custom_buttons: Vec::new(),
                managed_worktrees: Vec::new(),
                tabs: vec![NewTab {
                    id: tab,
                    name: None,
                    worktree: None,
                    root: Some(planted.node),
                }],
                active_tab: 0,
            },
            select: false,
        },
    )?;
    let index = built
        .state
        .workspace_index(workspace_id)
        .ok_or_else(|| ServeError::internal("the new workspace is missing from the model"))?;
    let panes = if layout.is_some() {
        workspace_pane_count(&built.state, index)
    } else {
        1
    };
    let launch_error = built.launch_error.take();
    type_planted(worker, &built.created, planted.terminals);
    answer(
        launch_error,
        crate::server::to_value(workspace::Created {
            workspace_id: workspace_id.get(),
            index,
            title: built.state.workspaces[index].title.clone(),
            panes,
            tabs: worker
                .layout
                .workspace_view(workspace_id.get())
                .0
                .map(|view| view.tabs)
                .unwrap_or_default(),
        })?,
    )
}

pub(crate) fn workspace_restore_layout(
    worker: &Arc<Worker>,
    call: Call<'_, workspace::RestoreLayoutParams>,
) -> Result<Value, ServeError> {
    let Some(layout) = layout_param(call.params.layout)? else {
        return Err(invalid("missing 'layout' parameter"));
    };
    let mut layout = confine_layout(worker, call.authority, layout)?;
    layout.adopt_surface_names();
    check_pane_count(worker, layout.leaf_count())?;
    let state = worker.layout.current_state();
    let index = state.active_workspace;
    let tab = state
        .workspaces
        .get(index)
        .and_then(paneflow_layout::Workspace::active_tab)
        .map(|tab| tab.id)
        .ok_or_else(|| invalid("No active workspace"))?;
    let mut next = || worker.layout.reserve_id();
    let planted = plant(&layout, &mut next);
    let mut built = apply(
        worker,
        Op::RestoreLayout {
            tab,
            layout: planted.node,
        },
    )?;
    let launch_error = built.launch_error.take();
    type_planted(worker, &built.created, planted.terminals);
    answer(
        launch_error,
        json!({"restored": true, "panes": workspace_pane_count(&built.state, index)}),
    )
}

struct PlannedPane {
    cwd: Option<PathBuf>,
    command: Option<String>,
    prompt: Option<String>,
    env: Option<HashMap<String, String>>,
    focus: bool,
    label: Option<String>,
    worktree: Option<Worktree>,
}

fn claim_unique(taken: &mut HashSet<String>, label: &str) -> String {
    if taken.insert(label.to_string()) {
        return label.to_string();
    }
    let mut suffix = 2;
    loop {
        let candidate = paneflow_layout::numbered_label(label, suffix);
        if taken.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

fn equal_node(direction: Direction, panes: Vec<NewPane>) -> Option<NewNode> {
    match panes.len() {
        0 => None,
        1 => panes.into_iter().next().map(NewNode::Pane),
        count => Some(NewNode::Split {
            direction,
            ratios: vec![1.0 / count as f32; count],
            children: panes.into_iter().map(NewNode::Pane).collect(),
        }),
    }
}

pub(crate) fn workspace_up(
    worker: &Arc<Worker>,
    call: Call<'_, workspace::UpParams>,
) -> Result<Value, ServeError> {
    let params = call.params;
    let name = params.name.unwrap_or_else(|| "Workspace".to_string());
    let preset = params.layout.unwrap_or_else(|| "even_h".to_string());
    if params.panes.is_empty() {
        return Err(invalid("`panes` must be a non-empty array"));
    }
    check_pane_count(worker, params.panes.len())?;
    worker.layout.room_for_workspace(params.panes.len())?;
    let mut taken = HashSet::new();
    let mut planned = Vec::with_capacity(params.panes.len());
    let mut requests = Vec::with_capacity(params.panes.len());
    for (i, spec) in params.panes.into_iter().enumerate() {
        if spec.worktree.is_some() && spec.managed_worktree.is_some() {
            return Err(invalid(format!(
                "pane {i}: worktree and managed_worktree are exclusive"
            )));
        }
        if spec.worktree.is_some() || spec.managed_worktree.is_some() {
            call.authority.refuse_in_sandbox("a worktree")?;
        }
        requests.push(
            spec.worktree
                .clone()
                .map(|request| crate::worktrees::request_of(request, spec.cwd.clone())),
        );
        let cwd = cwd_or_sandbox_folder(call.authority.sandbox.as_ref(), spec.cwd)
            .as_deref()
            .filter(|_| spec.worktree.is_none())
            .map(canonical_cwd)
            .transpose()
            .map_err(|error| invalid(format!("pane {i}: {}", error.message)))?;
        let label = label_of(spec.label.as_ref(), spec.name.as_ref()).map(|label| {
            let unique = claim_unique(&mut taken, &label);
            if unique != label {
                log::warn!("workspace.up: duplicate label '{label}' in batch, using '{unique}'");
            }
            unique
        });
        planned.push(PlannedPane {
            cwd,
            command: spec.command,
            prompt: spec.prompt,
            env: inherit_sandbox(call.authority.sandbox.as_ref(), env_map(spec.env)),
            focus: spec.focus.unwrap_or(false),
            label,
            worktree: worktree_of(spec.managed_worktree.as_ref()),
        });
    }
    let config = load_config(worker);
    let state = worker.layout.current_state();
    let space = target_space(
        &config,
        state.active_space.as_ref(),
        params.space.as_deref(),
    )?;
    let mut prepared = crate::worktrees::prepare(&config, &state, space.as_ref(), requests)?;
    for (i, plan) in prepared.plans.iter().enumerate() {
        let Some(plan) = plan else {
            continue;
        };
        planned[i].cwd = Some(created_worktree_cwd(plan)?);
        planned[i].worktree = Some(created_worktree(plan)?);
    }
    let labels: Vec<Value> = planned
        .iter()
        .map(|pane| pane.label.clone().map_or(Value::Null, Value::String))
        .collect();
    let requested_focus = planned.iter().position(|pane| pane.focus);
    let focus_index = requested_focus.unwrap_or(0);
    let mut groups: Vec<(Option<Worktree>, Vec<usize>)> = Vec::new();
    for (i, pane) in planned.iter().enumerate() {
        match &pane.worktree {
            None => match groups.iter_mut().find(|(worktree, _)| worktree.is_none()) {
                Some((_, members)) => members.push(i),
                None => groups.insert(0, (None, vec![i])),
            },
            Some(worktree) => match groups.iter_mut().find(|(known, _)| {
                known
                    .as_ref()
                    .is_some_and(|known| known.path == worktree.path)
            }) {
                Some((_, members)) => members.push(i),
                None => groups.push((Some(worktree.clone()), vec![i])),
            },
        }
    }
    let managed_worktrees: Vec<paneflow_config::schema::ManagedWorktreeDef> = groups
        .iter()
        .filter_map(|(worktree, _)| worktree.as_ref().map(|worktree| worktree.record.clone()))
        .filter(|record| !listed_by_a_workspace(&state, &record.path))
        .collect();
    let surfaces: Vec<SurfaceId> = planned
        .iter()
        .map(|_| SurfaceId(worker.layout.reserve_id()))
        .collect();
    let panes: Vec<SlotId> = planned
        .iter()
        .map(|_| SlotId(worker.layout.reserve_id()))
        .collect();
    let mut tabs = Vec::with_capacity(groups.len());
    let mut active_tab = 0;
    let mut presets = Vec::new();
    for (tab_index, (worktree, members)) in groups.iter().enumerate() {
        if members.contains(&focus_index) {
            active_tab = tab_index;
        }
        let group: Vec<NewPane> = members
            .iter()
            .map(|i| {
                let pane = &planned[*i];
                NewPane {
                    id: panes[*i],
                    surfaces: vec![NewSurface {
                        id: surfaces[*i],
                        definition: terminal_definition(
                            pane.cwd.as_deref(),
                            pane.env.clone(),
                            pane.command.clone(),
                            None,
                            pane.label.clone(),
                        ),
                    }],
                    active: 0,
                }
            })
            .collect();
        let direction = if preset == "even_v" {
            Direction::Horizontal
        } else {
            Direction::Vertical
        };
        let root = equal_node(direction, group)
            .ok_or_else(|| invalid("could not build layout from panes"))?;
        let tab = TabId(worker.layout.reserve_id());
        let local_focus = members
            .iter()
            .find(|i| **i == focus_index)
            .or_else(|| members.first())
            .map(|i| panes[*i]);
        match preset.as_str() {
            "tiled" => presets.push((tab, Preset::Tiled, local_focus)),
            "main_vertical" => presets.push((tab, Preset::MainVertical, local_focus)),
            _ => {}
        }
        tabs.push(NewTab {
            id: tab,
            name: worktree.as_ref().map(|worktree| worktree.branch.clone()),
            worktree: worktree
                .as_ref()
                .map(|worktree| worktree.path.display().to_string()),
            root: Some(root),
        });
    }
    let workspace_cwd = groups
        .iter()
        .find(|(worktree, _)| worktree.is_none())
        .and_then(|(_, members)| members.iter().find_map(|i| planned[*i].cwd.clone()))
        .or_else(|| planned.iter().find_map(|pane| pane.cwd.clone()))
        .unwrap_or_else(paneflow_launch::cwd::implicit_launch_cwd);
    let workspace_id = WorkspaceId(worker.layout.reserve_id());
    let Built {
        created,
        launch_error,
        ..
    } = apply(
        worker,
        Op::CreateWorkspace {
            workspace: NewWorkspace {
                id: workspace_id,
                title: name,
                cwd: workspace_cwd.display().to_string(),
                space,
                durable_id: Some(paneflow_config::schema::WorkspaceId::new()),
                custom_buttons: Vec::new(),
                managed_worktrees,
                tabs,
                active_tab,
            },
            select: false,
        },
    )?;
    prepared.keep();
    for (tab, preset, focus) in presets {
        if let Some(pane) = focus {
            apply(worker, Op::FocusPane { pane })?;
        }
        apply(worker, Op::ApplyPreset { tab, preset })?;
    }
    apply(
        worker,
        Op::SelectWorkspace {
            workspace: workspace_id,
            focus: true,
        },
    )?;
    let focused = requested_focus.map(|i| panes[i]);
    let built = match focused {
        Some(pane) => apply(worker, Op::FocusPane { pane })?,
        None => Built {
            state: worker.layout.current_state(),
            created: HashMap::new(),
            launch_error: None,
        },
    };
    let index = built
        .state
        .workspace_index(workspace_id)
        .ok_or_else(|| ServeError::internal("the new workspace is missing from the model"))?;
    for (i, pane) in planned.into_iter().enumerate() {
        type_into(worker, &created, surfaces[i], pane.command, pane.prompt);
    }
    let mut opened = json!({
        "index": index,
        "title": built.state.workspaces[index].title,
        "panes": workspace_pane_count(&built.state, built.state.active_workspace),
        "surface_ids": surfaces.iter().map(|surface| surface.get()).collect::<Vec<_>>(),
        "labels": labels,
    });
    if !prepared.notices.is_empty() {
        opened["notices"] = json!(std::mem::take(&mut prepared.notices));
    }
    answer(launch_error, opened)
}

fn created_worktree_cwd(plan: &paneflow_git::worktree_plan::Plan) -> Result<PathBuf, ServeError> {
    canonical_cwd(&plan.path.display().to_string())
        .map_err(|error| invalid(format!("pane {}: {}", plan.pane_idx, error.message)))
}

fn created_worktree(plan: &paneflow_git::worktree_plan::Plan) -> Result<Worktree, ServeError> {
    worktree_of(Some(&ManagedWorktreeSpec {
        path: Some(plan.path.display().to_string()),
        repo_root: Some(plan.repo_root.display().to_string()),
        branch: Some(plan.branch.clone()),
        teardown: Some(plan.teardown.clone()),
    }))
    .ok_or_else(|| {
        ServeError::internal(format!(
            "pane {}: the worktree at {} carries no Paneflow owner marker",
            plan.pane_idx,
            plan.path.display()
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_trimmed_stripped_of_controls_and_invisibles_and_capped() {
        assert_eq!(
            sanitize_pane_name("  build logs  ").as_deref(),
            Some("build logs")
        );
        assert_eq!(
            sanitize_pane_name("ab\ncd\u{7}ef").as_deref(),
            Some("abcdef")
        );
        assert_eq!(
            sanitize_pane_name("build\u{202E}codex\u{200D}").as_deref(),
            Some("buildcodex")
        );
        assert_eq!(sanitize_pane_name("\u{7} x").as_deref(), Some("x"));
        assert_eq!(sanitize_pane_name("   "), None);
        assert_eq!(
            sanitize_pane_name(&"x".repeat(200)).map(|name| name.len()),
            Some(128)
        );
    }

    #[test]
    fn a_cwd_outside_the_tab_worktree_is_refused_and_a_missing_cwd_starts_in_it() {
        let root = tempfile::tempdir().unwrap();
        let worktree = root.path().join("tree");
        let outside = root.path().join("other");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let tabs = vec![(TabId(1), Some(worktree.clone()))];
        let refused = decide_split(outside.to_str(), None, TabId(1), &tabs, None)
            .expect_err("outside the worktree");
        assert!(
            refused.message.contains("is outside the worktree"),
            "{}",
            refused.message
        );
        let inside = decide_split(None, None, TabId(1), &tabs, None).unwrap();
        assert_eq!(inside.target, Target::Tab(TabId(1)));
        assert_eq!(inside.cwd, Some(worktree.clone()));
        let elsewhere = decide_split(None, Some(&outside), TabId(1), &tabs, None).unwrap();
        assert_eq!(elsewhere.target, Target::NewTab(outside.clone()));
        let bound = decide_split(None, Some(&worktree), TabId(1), &tabs, None).unwrap();
        assert_eq!(bound.target, Target::Tab(TabId(1)));
    }

    #[test]
    fn a_planted_layout_gets_fresh_ids_and_drops_sessions() {
        let layout: LayoutNode = serde_json::from_value(json!({
            "type": "split", "direction": "vertical", "children": [
                {"type": "pane", "surfaces": [{"type": "terminal", "command": "make", "session": "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6"}]},
                {"type": "pane", "surfaces": []}
            ]
        }))
        .unwrap();
        let mut counter = 100;
        let planted = plant(&layout, &mut || {
            counter += 1;
            counter
        });
        let NewNode::Split {
            children,
            direction,
            ..
        } = &planted.node
        else {
            panic!("a split")
        };
        assert_eq!(*direction, Direction::Vertical);
        assert_eq!(children.len(), 2);
        assert_eq!(planted.terminals.len(), 2);
        assert_eq!(planted.terminals[0].1.as_deref(), Some("make"));
        let NewNode::Pane(first) = &children[0] else {
            panic!("a pane")
        };
        assert_eq!(first.surfaces[0].definition.session, None);
    }
}
