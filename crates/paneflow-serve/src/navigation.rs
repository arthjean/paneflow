use std::sync::Arc;

use paneflow_api::methods::navigation::{
    FocusDirection, FocusDirectionParams, FocusMoved, FocusStepParams, FocusTabParams,
    ReverseParams, Reversed,
};
use paneflow_layout::{Op, SlotId, State, Step, SurfaceId, Tab, TabId, Toward, Workspace};
use serde_json::{Value, json};

use crate::focus_history::{Place, Walk};
use crate::layout_authority::{ConnectionId, Requester};
use crate::registry::{Call, ServeError};
use crate::server::{Worker, to_value, workspace_not_found};
use crate::structural::{not_found, requested_by};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Motion {
    Toward(Toward),
    Pane(Step),
}

impl Worker {
    fn lock_focus_history(&self) -> std::sync::MutexGuard<'_, crate::focus_history::FocusHistory> {
        self.focus_history
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn visited_by(&self, client: Option<ConnectionId>) -> Vec<SurfaceId> {
        client
            .and_then(|connection| self.user_of(connection))
            .map(|user| self.lock_focus_history().newest_first(&user))
            .unwrap_or_default()
    }

    pub(crate) fn noting_visits<T>(
        &self,
        client: Option<ConnectionId>,
        act: impl FnOnce() -> T,
    ) -> T {
        let Some(user) = client.and_then(|connection| self.user_of(connection)) else {
            return act();
        };
        let left = self.layout.shown_place();
        let done = act();
        let reached = self.layout.shown_place();
        if left != reached {
            let moved: Vec<Place> = left.into_iter().chain(reached).collect();
            let mut history = self.lock_focus_history();
            if !history.ends_with(&user, &moved) {
                history.record(&user, moved);
            }
        }
        done
    }

    pub(crate) fn slot_reached(
        &self,
        client: Option<ConnectionId>,
        tab: &Tab,
        from: SlotId,
        motion: Motion,
        wrap: bool,
    ) -> Option<SlotId> {
        match motion {
            Motion::Pane(step) => tab.slot_after(from, step, wrap),
            Motion::Toward(toward) => {
                let user = client.and_then(|connection| self.user_of(connection));
                let history = self.lock_focus_history();
                tab.slot_toward(from, toward, wrap, |slot| {
                    let user = user.as_deref()?;
                    let visits = tab.slot(slot)?.surfaces();
                    let last = visits.filter_map(|surface| history.last_visit(user, surface.id));
                    last.max().and_then(|seq| usize::try_from(seq).ok())
                })
            }
        }
    }

    pub(crate) fn walk_of(&self, client: ConnectionId) -> Option<Walk> {
        let user = self.user_of(client)?;
        let shown = self.layout.shown_place()?.surface;
        self.lock_focus_history().walk_from(&user, shown)
    }

    pub(crate) fn walk_on(&self, client: ConnectionId, walk: Walk) {
        if let Some(user) = self.user_of(client) {
            self.lock_focus_history().walk_on(&user, walk);
        }
    }
}

pub(crate) fn show_pane(pane: SlotId, motion: Motion) -> Op {
    Op::ShowPane {
        pane,
        raise: matches!(motion, Motion::Toward(_)),
    }
}

fn named_workspace(state: &State, named: Option<u64>) -> Result<&Workspace, ServeError> {
    let held = match named {
        Some(id) => state.workspaces.iter().find(|held| held.id.get() == id),
        None => state.workspaces.get(state.active_workspace),
    };
    held.ok_or_else(|| match named {
        Some(id) => workspace_not_found(id),
        None => not_found("no workspace is shown".to_string()),
    })
}

fn shown_tab(workspace: &Workspace) -> Result<&Tab, ServeError> {
    workspace
        .active_tab()
        .ok_or_else(|| not_found(format!("workspace {} shows no tab", workspace.id.get())))
}

fn go(
    worker: &Arc<Worker>,
    requester: Requester<'_>,
    workspace: &Workspace,
    op: Option<Op>,
) -> Result<Value, ServeError> {
    let before = worker.layout.shown_place();
    if let Some(op) = op {
        worker.apply_layout_op(requester, json!(op), None)?;
    }
    let state = worker.layout.current_state();
    let workspace = state
        .workspace(workspace.id)
        .ok_or_else(|| workspace_not_found(workspace.id.get()))?;
    let tab = shown_tab(workspace)?;
    let surface = tab
        .slot_with_the_focus()
        .and_then(|slot| tab.slot(slot)?.active_surface())
        .map(|surface| surface.id.get());
    to_value(FocusMoved {
        changed: worker.layout.shown_place() != before,
        revision: worker.layout.view_revision(workspace.id),
        tab_id: tab.id.get(),
        surface_id: surface,
    })
}

fn move_focus<P>(
    worker: &Arc<Worker>,
    call: &Call<'_, P>,
    workspace: Option<u64>,
    motion: Motion,
    wrap: bool,
) -> Result<Value, ServeError> {
    let state = worker.layout.current_state();
    let workspace = named_workspace(&state, workspace)?;
    let tab = shown_tab(workspace)?;
    let reached = tab
        .slot_with_the_focus()
        .and_then(|from| worker.slot_reached(call.authority.client, tab, from, motion, wrap));
    let op = reached.map(|slot| show_pane(slot, motion));
    go(worker, requested_by(call), workspace, op)
}

pub(crate) fn focus_toward(
    worker: &Arc<Worker>,
    call: Call<'_, FocusDirectionParams>,
) -> Result<Value, ServeError> {
    let toward = match call.params.direction {
        FocusDirection::Left => Toward::Left,
        FocusDirection::Right => Toward::Right,
        FocusDirection::Up => Toward::Up,
        FocusDirection::Down => Toward::Down,
    };
    let (workspace, wrap) = (call.params.workspace_id, call.params.wrap);
    move_focus(worker, &call, workspace, Motion::Toward(toward), wrap)
}

fn step_pane(
    worker: &Arc<Worker>,
    call: &Call<'_, FocusStepParams>,
    step: Step,
) -> Result<Value, ServeError> {
    let (workspace, wrap) = (call.params.workspace_id, call.params.wrap);
    move_focus(worker, call, workspace, Motion::Pane(step), wrap)
}

pub(crate) fn focus_next_pane(
    worker: &Arc<Worker>,
    call: Call<'_, FocusStepParams>,
) -> Result<Value, ServeError> {
    step_pane(worker, &call, Step::Next)
}

pub(crate) fn focus_previous_pane(
    worker: &Arc<Worker>,
    call: Call<'_, FocusStepParams>,
) -> Result<Value, ServeError> {
    step_pane(worker, &call, Step::Previous)
}

fn show_tab(tab: &Tab) -> Op {
    match tab.slot_with_the_focus() {
        Some(pane) => Op::ShowPane { pane, raise: false },
        None => Op::SelectTab { tab: tab.id },
    }
}

fn step_tab(
    worker: &Arc<Worker>,
    call: &Call<'_, FocusStepParams>,
    step: Step,
) -> Result<Value, ServeError> {
    let state = worker.layout.current_state();
    let workspace = named_workspace(&state, call.params.workspace_id)?;
    let reached = step
        .from(workspace.active_tab, workspace.tabs.len(), call.params.wrap)
        .and_then(|index| workspace.tabs.get(index));
    go(worker, requested_by(call), workspace, reached.map(show_tab))
}

pub(crate) fn focus_next_tab(
    worker: &Arc<Worker>,
    call: Call<'_, FocusStepParams>,
) -> Result<Value, ServeError> {
    step_tab(worker, &call, Step::Next)
}

pub(crate) fn focus_previous_tab(
    worker: &Arc<Worker>,
    call: Call<'_, FocusStepParams>,
) -> Result<Value, ServeError> {
    step_tab(worker, &call, Step::Previous)
}

pub(crate) fn focus_tab(
    worker: &Arc<Worker>,
    call: Call<'_, FocusTabParams>,
) -> Result<Value, ServeError> {
    let state = worker.layout.current_state();
    let id = call.params.tab_id;
    let named = call.params.workspace_id;
    let (workspace, tab) = state
        .find_tab(TabId(id))
        .map(|(ws, tab)| (&state.workspaces[ws], tab))
        .filter(|(workspace, _)| named.is_none_or(|named| workspace.id.get() == named))
        .ok_or_else(|| not_found(format!("tab {id} not found")))?;
    let op = show_tab(&workspace.tabs[tab]);
    go(worker, requested_by(&call), workspace, Some(op))
}

fn is_wanted(place: &Place, asked: &ReverseParams) -> bool {
    let (workspace, tab) = (place.workspace.get(), place.tab.get());
    asked.workspace_id.is_none_or(|wanted| wanted == workspace)
        && asked.not_workspace_id != Some(workspace)
        && asked.tab_id.is_none_or(|wanted| wanted == tab)
        && asked.not_tab_id != Some(tab)
}

pub(crate) fn reverse(
    worker: &Arc<Worker>,
    call: Call<'_, ReverseParams>,
) -> Result<Value, ServeError> {
    let user = call
        .authority
        .client
        .and_then(|connection| worker.user_of(connection));
    let Some(user) = user else {
        return to_value(Reversed::default());
    };
    let left = worker.layout.shown_place();
    let visits = {
        let mut history = worker.lock_focus_history();
        history.record(&user, left);
        history.before_the_last(&user, call.params.cursor)
    };
    for visit in visits {
        let state = worker.layout.current_state();
        let place = Place::of(&state, visit.surface)
            .filter(|place| Some(*place) != left && is_wanted(place, &call.params));
        let Some((place, ops)) =
            place.and_then(|place| Some((place, go_to(&state, place.surface)?)))
        else {
            continue;
        };
        match worker.apply_layout_batch(requested_by(&call), ops.to_vec()) {
            Ok(_) => {}
            Err(_) if go_to(&worker.layout.current_state(), place.surface).is_none() => continue,
            Err(error) => return Err(error),
        }
        worker.lock_focus_history().record(&user, [place]);
        return to_value(Reversed {
            reversed: true,
            cursor: Some(visit.seq),
            workspace_id: Some(place.workspace.get()),
            tab_id: Some(place.tab.get()),
            surface_id: Some(place.surface.get()),
        });
    }
    to_value(Reversed::default())
}

pub(crate) fn go_to(state: &State, surface: SurfaceId) -> Option<[Value; 2]> {
    let pane = state.find_surface(surface)?.slot;
    let select = Op::SelectSurface { surface };
    let show = Op::ShowPane { pane, raise: true };
    Some([json!(select), json!(show)])
}
