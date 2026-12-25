use std::collections::HashSet;

use paneflow_config::schema::SessionId;

use crate::ids::{LayerId, PaneId, SlotId, SplitId, SurfaceId, TabId, WorkspaceId};
use crate::model::{Node, State, Tab};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Zoomed {
    pub pane: PaneId,
    pub zoomed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reopened {
    pub workspace: WorkspaceId,
    pub tab: Option<TabId>,
    pub surface: Option<SurfaceId>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    pub created_panes: Vec<PaneId>,
    pub created_slots: Vec<SlotId>,
    pub created_splits: Vec<SplitId>,
    pub removed_splits: Vec<SplitId>,
    pub created_layers: Vec<LayerId>,
    pub zoom: Option<Zoomed>,
    pub reopened: Option<Reopened>,
    pub transferred: Vec<SessionId>,
}

impl Outcome {
    pub(crate) fn between(before: &State, after: &State, zoom: Option<(SlotId, bool)>) -> Self {
        Self {
            created_panes: missing_from(&panes(before), panes(after)),
            created_slots: missing_from(&slots(before), slots(after)),
            created_splits: missing_from(&splits(before), splits(after)),
            removed_splits: missing_from(&splits(after), splits(before)),
            created_layers: missing_from(&layers(before), layers(after)),
            zoom: zoom.and_then(|(slot, zoomed)| {
                Some(Zoomed {
                    pane: after.slot(slot)?.active_pane()?.id,
                    zoomed,
                })
            }),
            reopened: None,
            transferred: Vec::new(),
        }
    }
}

fn missing_from<T: Copy + Eq + std::hash::Hash>(known: &[T], held: Vec<T>) -> Vec<T> {
    let known: HashSet<T> = known.iter().copied().collect();
    held.into_iter().filter(|id| !known.contains(id)).collect()
}

fn tabs(state: &State) -> impl Iterator<Item = &Tab> {
    state.workspaces.iter().flat_map(|ws| &ws.tabs)
}

fn panes(state: &State) -> Vec<PaneId> {
    tabs(state)
        .flat_map(Tab::panes)
        .map(|pane| pane.id)
        .collect()
}

fn slots(state: &State) -> Vec<SlotId> {
    tabs(state)
        .flat_map(Tab::slots)
        .map(|slot| slot.id)
        .collect()
}

fn splits(state: &State) -> Vec<SplitId> {
    tabs(state)
        .flat_map(Tab::roots)
        .flat_map(Node::split_ids)
        .collect()
}

fn layers(state: &State) -> Vec<LayerId> {
    tabs(state)
        .flat_map(|tab| &tab.floating)
        .map(|layer| layer.id)
        .collect()
}
