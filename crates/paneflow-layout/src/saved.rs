use std::collections::HashSet;

use crate::ids::{IdSource, SlotId, TabId};
use crate::model::{Node, State, Tab, Workspace};
use crate::session::empty_tab;
use crate::{Model, UndoHistory, highest_id};

#[derive(Debug, Clone, PartialEq)]
pub struct Resumed {
    pub model: Model,
    pub dropped: usize,
}

pub fn resume(mut state: State, next_id: u64, revision: u64) -> Resumed {
    let mut seen = HashSet::new();
    let mut dropped = 0;
    let active = state
        .workspaces
        .get(state.active_workspace)
        .map(|workspace| workspace.id);
    state.workspaces.retain_mut(|workspace| {
        let known = workspace.id.get() != 0 && seen.insert(workspace.id.get());
        if known {
            dropped += keep_sound_tabs(workspace, &mut seen);
            let detached = workspace.detached.len();
            workspace
                .detached
                .retain(|surface| surface.id.get() != 0 && seen.insert(surface.id.get()));
            dropped += detached - workspace.detached.len();
        } else {
            dropped += 1;
        }
        known
    });
    state.active_workspace = state
        .workspaces
        .iter()
        .position(|workspace| Some(workspace.id) == active)
        .unwrap_or(0);
    let counter = IdSource::starting_at(next_id.max(highest_id(&state).saturating_add(1)));
    for workspace in &mut state.workspaces {
        if workspace.tabs.is_empty() {
            workspace.tabs.push(empty_tab(TabId(counter.allocate())));
        }
    }
    let mut model = Model::from_parts(state, counter, UndoHistory::default());
    model.set_revision(revision);
    Resumed { model, dropped }
}

fn keep_sound_tabs(workspace: &mut Workspace, seen: &mut HashSet<u64>) -> usize {
    let before = workspace.tabs.len();
    let active = workspace.tabs.get(workspace.active_tab).map(|tab| tab.id);
    workspace.tabs.retain_mut(|tab| {
        let ids = tab_ids(tab);
        let distinct: HashSet<u64> = ids.iter().copied().collect();
        let sound = distinct.len() == ids.len()
            && !distinct.contains(&0)
            && distinct.is_disjoint(seen)
            && tab.roots().all(holds_panes);
        if sound {
            seen.extend(distinct);
            settle(tab);
        }
        sound
    });
    workspace.active_tab = workspace
        .tabs
        .iter()
        .position(|tab| Some(tab.id) == active)
        .unwrap_or(0);
    before - workspace.tabs.len()
}

fn tab_ids(tab: &Tab) -> Vec<u64> {
    let mut ids = vec![tab.id.get()];
    ids.extend(tab.floating.iter().map(|layer| layer.id.get()));
    for root in tab.roots() {
        ids.extend(root.split_ids().into_iter().map(|split| split.get()));
    }
    for slot in tab.slots() {
        ids.push(slot.id.get());
        for pane in slot.panes {
            ids.extend([pane.id.get(), pane.surface.id.get()]);
        }
    }
    ids
}

fn holds_panes(node: &Node) -> bool {
    match node {
        Node::Pane(_) => true,
        Node::Group(group) => {
            !group.panes.is_empty() && group.panes.iter().all(|pane| pane.slot == group.id)
        }
        Node::Split(split) => {
            !split.children.is_empty()
                && split.children.iter().all(|child| holds_panes(&child.node))
        }
    }
}

fn clamp_active(node: &mut Node) {
    match node {
        Node::Pane(_) => {}
        Node::Group(group) => group.active = group.active.min(group.panes.len() - 1),
        Node::Split(split) => {
            for child in &mut split.children {
                clamp_active(&mut child.node);
            }
        }
    }
}

fn settle(tab: &mut Tab) {
    for root in tab.roots_mut() {
        clamp_active(root);
    }
    let slots: HashSet<SlotId> = tab.slots().map(|slot| slot.id).collect();
    tab.focus_order.retain(|slot| slots.contains(slot));
    tab.show_a_layer_when_nothing_is_tiled();
    if let Some(zoomed) = tab.zoomed
        && !tab.root.as_ref().is_some_and(|root| root.contains(zoomed))
    {
        tab.zoomed = None;
    }
    if let Some(zoomed) = tab.floating_zoomed
        && !tab.layer_of(zoomed).is_some_and(|layer| !layer.minimized)
    {
        tab.floating_zoomed = None;
    }
    if !tab.focused.is_some_and(|slot| tab.shows(slot)) {
        tab.focused = tab.first_shown_slot();
    }
}
