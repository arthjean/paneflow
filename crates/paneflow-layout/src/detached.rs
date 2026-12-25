use serde::{Deserialize, Serialize};

use crate::ids::{LayerId, PaneId, SlotId, SurfaceId, TabId, WorkspaceId};
use crate::model::{Bounds, Direction, Group, Layer, Pane, State, Surface, Tab};
use crate::ops::{
    Edge, Lifted, NewSurface, Reflow, Scratch, build_surface, check_split_target, consume,
    edit_slot, lift_slot, place_tab, remove_tab, split_with, tab_mut, tab_of_slot, workspace_mut,
};
use crate::session::empty_tab;
use crate::undo::ClosedDetached;
use crate::{Effect, OpError};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "at", rename_all = "snake_case")]
pub enum Place {
    Beside {
        target: SlotId,
        direction: Direction,
        edge: Edge,
        slot: SlotId,
    },
    Group {
        target: SlotId,
    },
    NewTab {
        workspace: WorkspaceId,
        tab: TabId,
        slot: SlotId,
    },
    Floating {
        tab: TabId,
        slot: SlotId,
        bounds: Bounds,
    },
}

impl Place {
    pub(crate) fn new_ids(&self) -> Vec<u64> {
        match self {
            Self::Beside { slot, .. } | Self::Floating { slot, .. } => vec![slot.0],
            Self::Group { .. } => Vec::new(),
            Self::NewTab { tab, slot, .. } => vec![tab.0, slot.0],
        }
    }

    pub(crate) fn target_mut(&mut self) -> Option<&mut SlotId> {
        match self {
            Self::Beside { target, .. } | Self::Group { target } => Some(target),
            Self::NewTab { .. } | Self::Floating { .. } => None,
        }
    }

    fn workspace(&self, state: &State) -> Option<WorkspaceId> {
        let index = match self {
            Self::Beside { target, .. } | Self::Group { target } => state.find_slot(*target)?.0,
            Self::NewTab { workspace, .. } => state.workspace_index(*workspace)?,
            Self::Floating { tab, .. } => state.find_tab(*tab)?.0,
        };
        Some(state.workspaces.get(index)?.id)
    }
}

pub(crate) fn surface_mut(state: &mut State, id: SurfaceId) -> Option<&mut Surface> {
    state
        .workspaces
        .iter_mut()
        .flat_map(|ws| &mut ws.detached)
        .find(|surface| surface.id == id)
}

pub(crate) fn close(state: &mut State, id: SurfaceId) -> Option<ClosedDetached> {
    state.workspaces.iter_mut().find_map(|ws| {
        let index = ws.detached.iter().position(|surface| surface.id == id)?;
        Some(ClosedDetached {
            workspace: ws.id,
            index,
            surface: ws.detached.remove(index),
        })
    })
}

pub(crate) fn take(state: &mut State, id: SurfaceId) -> Option<Surface> {
    close(state, id).map(|closed| closed.surface)
}

pub(crate) fn create(
    s: &mut Scratch,
    workspace: WorkspaceId,
    new: NewSurface,
) -> Result<(), OpError> {
    let surface = build_surface(s, new)?;
    workspace_mut(&mut s.state, workspace)?
        .detached
        .push(surface);
    Ok(())
}

pub(crate) fn detach(s: &mut Scratch, surface: SurfaceId) -> Result<(), OpError> {
    if s.state.is_detached(surface) {
        return Ok(());
    }
    let at = s.state.find_surface(surface).ok_or(OpError::NotFound)?;
    let tab = &mut s.state.workspaces[at.workspace_index].tabs[at.tab_index];
    let group = tab.slot(at.slot).ok_or(OpError::NotFound)?;
    let held = group.panes.len();
    let (taken, had_the_focus, next_focus) = if held > 1 {
        let had_the_focus = tab.focused == Some(at.slot) && group.active == at.index;
        let taken = tab
            .edit_slot(at.slot, |group| group.take(at.index))
            .ok_or(OpError::NotFound)?;
        (taken, had_the_focus, None)
    } else {
        let Lifted {
            mut slot,
            neighbor,
            was_focused,
            ..
        } = lift_slot(tab, at.slot, Reflow::ShareSpace)?;
        let taken = slot.panes.pop().ok_or(OpError::NotFound)?;
        (taken, was_focused, neighbor)
    };
    let emptied = tab.holds_no_pane();
    s.state.workspaces[at.workspace_index]
        .detached
        .push(*taken.surface);
    if emptied {
        return remove_tab(s, at.workspace_index, at.tab_index, None);
    }
    if had_the_focus {
        s.give_the_focus_back(at.tab, next_focus);
    }
    Ok(())
}

pub(crate) fn place(
    s: &mut Scratch,
    surface: SurfaceId,
    place: Place,
    focus: bool,
) -> Result<(), OpError> {
    let destination = place.workspace(&s.state).ok_or(OpError::NotFound)?;
    if s.state.find_surface(surface).is_some() {
        return Err(OpError::Invalid);
    }
    let home = s
        .state
        .workspace_of_surface(surface)
        .ok_or(OpError::NotFound)?
        .id;
    let taken = take(&mut s.state, surface).ok_or(OpError::NotFound)?;
    if home != destination
        && let Some(session) = taken.session()
    {
        s.effects.push(Effect::Rehome {
            session: session.clone(),
            workspace: destination,
        });
    }
    let pane = |s: &Scratch, slot: SlotId| Pane {
        id: PaneId(s.counter.allocate()),
        slot,
        surface: Box::new(taken),
    };
    let shown = match place {
        Place::Beside {
            target,
            direction,
            edge,
            slot,
        } => {
            check_split_target(tab_of_slot(&mut s.state, target)?, target)?;
            consume(s, slot.0)?;
            let added = Group::alone(pane(s, slot));
            let Scratch { state, counter, .. } = s;
            split_with(
                tab_of_slot(state, target)?,
                target,
                direction,
                edge,
                0.5,
                added.into_node(),
                counter,
            )?;
            slot
        }
        Place::Group { target } => {
            let held = s.state.slot(target).ok_or(OpError::NotFound)?;
            s.check_group_of(held.panes.len() + 1)?;
            let active = held.active;
            let added = pane(s, target);
            edit_slot(&mut s.state, target, |group| {
                group.push(added);
                if !focus {
                    group.active = active;
                }
            })?;
            target
        }
        Place::NewTab {
            workspace,
            tab,
            slot,
        } => {
            consume(s, tab.0)?;
            consume(s, slot.0)?;
            let added = Tab {
                root: Some(Group::alone(pane(s, slot)).into_node()),
                focused: Some(slot),
                ..empty_tab(tab)
            };
            let ws = workspace_mut(&mut s.state, workspace)?;
            let active = ws.active_tab;
            let alone = ws.is_empty_shell();
            place_tab(ws, added);
            if !focus && !alone {
                ws.active_tab = active;
            }
            slot
        }
        Place::Floating { tab, slot, bounds } => {
            if !bounds.fits_the_tab() {
                return Err(OpError::Invalid);
            }
            consume(s, slot.0)?;
            let layer = Layer {
                id: LayerId(s.counter.allocate()),
                root: Group::alone(pane(s, slot)).into_node(),
                bounds,
                minimized: false,
            };
            tab_mut(&mut s.state, tab)?.floating.push(layer);
            slot
        }
    };
    let first = tab_of_slot(&mut s.state, shown)?.focused.is_none();
    if focus || first {
        s.focus(Some(shown));
    }
    Ok(())
}
