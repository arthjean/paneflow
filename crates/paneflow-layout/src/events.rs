use std::collections::BTreeMap;

use paneflow_config::schema::SurfaceDefinition;

use crate::ids::{LayerId, PaneId, SlotId, SurfaceId, TabId, WorkspaceId};
use crate::model::{Node, Slot, State, Tab};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    WorkspaceCreated {
        workspace: WorkspaceId,
    },
    WorkspaceClosed {
        workspace: WorkspaceId,
    },
    WorkspaceRenamed {
        workspace: WorkspaceId,
    },
    WorkspaceMoved {
        workspace: WorkspaceId,
        before: Option<WorkspaceId>,
    },
    WorkspaceSelected {
        workspace: WorkspaceId,
    },
    TabCreated {
        workspace: WorkspaceId,
        tab: TabId,
    },
    TabClosed {
        workspace: WorkspaceId,
        tab: TabId,
    },
    TabRenamed {
        tab: TabId,
    },
    TabSelected {
        workspace: WorkspaceId,
        tab: TabId,
    },
    SlotCreated {
        tab: TabId,
        slot: SlotId,
    },
    SlotClosed {
        tab: TabId,
        slot: SlotId,
    },
    PaneCreated {
        slot: SlotId,
        pane: PaneId,
    },
    PaneClosed {
        slot: SlotId,
        pane: PaneId,
    },
    PaneFocused {
        slot: SlotId,
        pane: PaneId,
        same_slot: bool,
    },
    SurfaceCreated {
        pane: Option<PaneId>,
        surface: SurfaceId,
    },
    SurfaceClosed {
        pane: Option<PaneId>,
        surface: SurfaceId,
    },
    SurfaceRenamed {
        surface: SurfaceId,
    },
    LayoutChanged {
        tab: TabId,
    },
}

impl Event {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::WorkspaceCreated { .. } => "workspace.created",
            Self::WorkspaceClosed { .. } => "workspace.closed",
            Self::WorkspaceRenamed { .. } => "workspace.renamed",
            Self::WorkspaceMoved { .. } => "workspace.moved",
            Self::WorkspaceSelected { .. } => "workspace.selected",
            Self::TabCreated { .. } => "tab.created",
            Self::TabClosed { .. } => "tab.closed",
            Self::TabRenamed { .. } => "tab.renamed",
            Self::TabSelected { .. } => "tab.selected",
            Self::SlotCreated { .. } => "slot.created",
            Self::SlotClosed { .. } => "slot.closed",
            Self::PaneCreated { .. } => "pane.created",
            Self::PaneClosed { .. } => "pane.closed",
            Self::PaneFocused { .. } => "pane.focused",
            Self::SurfaceCreated { .. } => "surface.created",
            Self::SurfaceClosed { .. } => "surface.closed",
            Self::SurfaceRenamed { .. } => "surface.renamed",
            Self::LayoutChanged { .. } => "layout.changed",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EventScope {
    pub workspace: Option<WorkspaceId>,
    pub tab: Option<TabId>,
    pub slot: Option<SlotId>,
    pub pane: Option<PaneId>,
    pub surface: Option<SurfaceId>,
    pub session: Option<paneflow_config::schema::SessionId>,
    pub name: Option<String>,
    pub space: Option<paneflow_config::schema::SpaceId>,
    pub layer: Option<LayerId>,
    pub shown: Option<Box<SurfaceDefinition>>,
}

fn tab_workspace(state: &State, tab: TabId) -> Option<WorkspaceId> {
    let (ws, _) = state.find_tab(tab)?;
    Some(state.workspaces.get(ws)?.id)
}

fn tab_name(state: &State, tab: TabId) -> Option<String> {
    let (ws, index) = state.find_tab(tab)?;
    state.workspaces.get(ws)?.tabs.get(index)?.name.clone()
}

fn slot_scope(state: &State, slot: SlotId) -> Option<EventScope> {
    let (ws, tab) = state.find_slot(slot)?;
    let workspace = state.workspaces.get(ws)?;
    Some(EventScope {
        workspace: Some(workspace.id),
        tab: Some(workspace.tabs.get(tab)?.id),
        slot: Some(slot),
        ..EventScope::default()
    })
}

impl Event {
    pub fn scope(&self, before: &State, after: &State) -> EventScope {
        let either =
            |find: &dyn Fn(&State) -> Option<WorkspaceId>| find(after).or_else(|| find(before));
        match *self {
            Self::WorkspaceCreated { workspace } | Self::WorkspaceRenamed { workspace } => {
                let named = after.workspace(workspace);
                EventScope {
                    workspace: Some(workspace),
                    name: named.map(|named| named.title.clone()),
                    space: named.and_then(|named| named.space.clone()),
                    ..EventScope::default()
                }
            }
            Self::WorkspaceClosed { workspace }
            | Self::WorkspaceMoved { workspace, .. }
            | Self::WorkspaceSelected { workspace } => EventScope {
                workspace: Some(workspace),
                ..EventScope::default()
            },
            Self::TabCreated { workspace, tab } => EventScope {
                workspace: Some(workspace),
                tab: Some(tab),
                name: tab_name(after, tab),
                ..EventScope::default()
            },
            Self::TabRenamed { tab } => EventScope {
                workspace: either(&|state| tab_workspace(state, tab)),
                tab: Some(tab),
                name: tab_name(after, tab),
                ..EventScope::default()
            },
            Self::TabClosed { workspace, tab } | Self::TabSelected { workspace, tab } => {
                EventScope {
                    workspace: Some(workspace),
                    tab: Some(tab),
                    ..EventScope::default()
                }
            }
            Self::LayoutChanged { tab } => EventScope {
                workspace: either(&|state| tab_workspace(state, tab)),
                tab: Some(tab),
                ..EventScope::default()
            },
            Self::SlotCreated { tab, slot } | Self::SlotClosed { tab, slot } => EventScope {
                workspace: either(&|state| tab_workspace(state, tab)),
                tab: Some(tab),
                slot: Some(slot),
                ..EventScope::default()
            },
            Self::PaneFocused { slot, pane, .. }
            | Self::PaneCreated { slot, pane }
            | Self::PaneClosed { slot, pane } => EventScope {
                pane: Some(pane),
                ..slot_scope(after, slot)
                    .or_else(|| slot_scope(before, slot))
                    .unwrap_or_default()
            },
            Self::SurfaceCreated { pane, surface } | Self::SurfaceClosed { pane, surface } => {
                surface_scope(before, after, pane, surface)
            }
            Self::SurfaceRenamed { surface } => surface_scope(before, after, None, surface),
        }
    }
}

fn surface_scope(
    before: &State,
    after: &State,
    pane: Option<PaneId>,
    surface: SurfaceId,
) -> EventScope {
    let located = after
        .find_surface(surface)
        .map(|location| (after, location))
        .or_else(|| {
            before
                .find_surface(surface)
                .map(|location| (before, location))
        });
    let pane = pane.or(located.map(|(_, location)| location.pane));
    let owner = pane.and_then(|pane| {
        [after, before]
            .into_iter()
            .find_map(|state| slot_scope(state, state.slot_of_pane(pane)?.id))
    });
    let known = after.surface(surface).or_else(|| before.surface(surface));
    let owner = owner.or_else(|| {
        let workspace = [after, before]
            .into_iter()
            .find_map(|state| state.workspace_of_surface(surface))?;
        Some(EventScope {
            workspace: Some(workspace.id),
            ..EventScope::default()
        })
    });
    let layer = located.and_then(|(state, location)| {
        let layer = state.tab(location.tab)?.layer_of(location.slot)?;
        Some(layer.id)
    });
    EventScope {
        pane,
        surface: Some(surface),
        session: known.and_then(|known| known.session().cloned()),
        name: known.and_then(|known| known.display_name().map(str::to_string)),
        layer,
        shown: known.map(|known| Box::new(known.definition.clone())),
        ..owner.unwrap_or_default()
    }
}

struct Index<'a> {
    workspaces: BTreeMap<WorkspaceId, &'a str>,
    tabs: BTreeMap<TabId, (WorkspaceId, &'a Tab)>,
    slots: BTreeMap<SlotId, TabId>,
    panes: BTreeMap<PaneId, SlotId>,
    surfaces: BTreeMap<SurfaceId, (Option<PaneId>, Option<&'a str>)>,
}

fn index(state: &State) -> Index<'_> {
    let mut out = Index {
        workspaces: BTreeMap::new(),
        tabs: BTreeMap::new(),
        slots: BTreeMap::new(),
        panes: BTreeMap::new(),
        surfaces: BTreeMap::new(),
    };
    for ws in &state.workspaces {
        out.workspaces.insert(ws.id, ws.title.as_str());
        for tab in &ws.tabs {
            out.tabs.insert(tab.id, (ws.id, tab));
            for slot in tab.slots() {
                out.slots.insert(slot.id, tab.id);
            }
        }
        for pane in ws.panes() {
            out.panes.insert(pane.id, pane.slot);
            out.surfaces.insert(
                pane.surface.id,
                (Some(pane.id), pane.surface.display_name()),
            );
        }
        for surface in &ws.detached {
            out.surfaces
                .insert(surface.id, (None, surface.display_name()));
        }
    }
    out
}

fn shown(state: &State) -> Option<WorkspaceId> {
    state
        .workspaces
        .get(state.active_workspace)
        .filter(|ws| ws.space == state.active_space)
        .map(|ws| ws.id)
}

fn kept_in_place(places: &[usize]) -> Vec<bool> {
    let mut lengths = vec![1usize; places.len()];
    for at in 0..places.len() {
        for earlier in 0..at {
            if places[earlier] < places[at] {
                lengths[at] = lengths[at].max(lengths[earlier] + 1);
            }
        }
    }
    let mut wanted = lengths.iter().copied().max().unwrap_or_default();
    let mut limit = usize::MAX;
    let mut kept = vec![false; places.len()];
    for at in (0..places.len()).rev() {
        if wanted > 0 && lengths[at] == wanted && places[at] < limit {
            kept[at] = true;
            limit = places[at];
            wanted -= 1;
        }
    }
    kept
}

fn moves(before: &State, after: &State, created: &[WorkspaceId]) -> Vec<Event> {
    let mut known: BTreeMap<WorkspaceId, usize> = BTreeMap::new();
    for id in before
        .workspaces
        .iter()
        .map(|ws| ws.id)
        .chain(created.iter().copied())
    {
        let place = known.len();
        known.entry(id).or_insert(place);
    }
    let order: Vec<WorkspaceId> = after.workspaces.iter().map(|ws| ws.id).collect();
    let places: Vec<usize> = order
        .iter()
        .map(|id| known.get(id).copied().unwrap_or(usize::MAX))
        .collect();
    let kept = kept_in_place(&places);
    (0..order.len())
        .rev()
        .filter(|at| !kept[*at])
        .map(|at| Event::WorkspaceMoved {
            workspace: order[at],
            before: order.get(at + 1).copied(),
        })
        .collect()
}

fn same_shape(before: &Node, after: &Node) -> bool {
    match (before, after) {
        (Node::Split(old), Node::Split(new)) => {
            old.id == new.id
                && old.direction == new.direction
                && old.children.len() == new.children.len()
                && old.children.iter().zip(&new.children).all(|(old, new)| {
                    old.ratio.to_bits() == new.ratio.to_bits() && same_shape(&old.node, &new.node)
                })
        }
        _ => match (before.as_slot(), after.as_slot()) {
            (Some(old), Some(new)) => same_slot(old, new),
            _ => false,
        },
    }
}

fn same_slot(before: Slot<'_>, after: Slot<'_>) -> bool {
    let held = |slot: Slot<'_>| -> Vec<(PaneId, SurfaceId)> {
        slot.panes
            .iter()
            .map(|pane| (pane.id, pane.surface.id))
            .collect()
    };
    before.id == after.id && before.active == after.active && held(before) == held(after)
}

fn arranged_alike(before: &Tab, after: &Tab) -> bool {
    let tiled = match (&before.root, &after.root) {
        (Some(before), Some(after)) => same_shape(before, after),
        (None, None) => true,
        _ => false,
    };
    tiled
        && before.zoomed == after.zoomed
        && before.floating_zoomed == after.floating_zoomed
        && before.floating.len() == after.floating.len()
        && before
            .floating
            .iter()
            .zip(&after.floating)
            .all(|(before, after)| {
                before.id == after.id
                    && before.bounds == after.bounds
                    && before.minimized == after.minimized
                    && same_shape(&before.root, &after.root)
            })
}

pub(crate) fn diff(before: &State, after: &State) -> Vec<Event> {
    let old = index(before);
    let new = index(after);
    let mut events = Vec::new();

    for (id, title) in &new.workspaces {
        match old.workspaces.get(id) {
            None => events.push(Event::WorkspaceCreated { workspace: *id }),
            Some(previous) if previous != title => {
                events.push(Event::WorkspaceRenamed { workspace: *id });
            }
            Some(_) => {}
        }
    }
    for (id, (ws, tab)) in &new.tabs {
        match old.tabs.get(id) {
            None => events.push(Event::TabCreated {
                workspace: *ws,
                tab: *id,
            }),
            Some((_, previous)) if previous.name != tab.name => {
                events.push(Event::TabRenamed { tab: *id });
            }
            Some(_) => {}
        }
    }
    for (id, tab) in &new.slots {
        if !old.slots.contains_key(id) {
            events.push(Event::SlotCreated {
                tab: *tab,
                slot: *id,
            });
        }
    }
    for (id, slot) in &new.panes {
        if !old.panes.contains_key(id) {
            events.push(Event::PaneCreated {
                slot: *slot,
                pane: *id,
            });
        }
    }
    for (id, (pane, name)) in &new.surfaces {
        match old.surfaces.get(id) {
            None => events.push(Event::SurfaceCreated {
                pane: *pane,
                surface: *id,
            }),
            Some((_, previous)) if previous != name => {
                events.push(Event::SurfaceRenamed { surface: *id });
            }
            Some(_) => {}
        }
    }
    for (id, (pane, _)) in &old.surfaces {
        if !new.surfaces.contains_key(id) {
            events.push(Event::SurfaceClosed {
                pane: *pane,
                surface: *id,
            });
        }
    }
    for (id, slot) in &old.panes {
        if !new.panes.contains_key(id) {
            events.push(Event::PaneClosed {
                slot: *slot,
                pane: *id,
            });
        }
    }
    for (id, tab) in &old.slots {
        if !new.slots.contains_key(id) {
            events.push(Event::SlotClosed {
                tab: *tab,
                slot: *id,
            });
        }
    }
    for (id, (ws, _)) in &old.tabs {
        if !new.tabs.contains_key(id) {
            events.push(Event::TabClosed {
                workspace: *ws,
                tab: *id,
            });
        }
    }
    for id in old.workspaces.keys() {
        if !new.workspaces.contains_key(id) {
            events.push(Event::WorkspaceClosed { workspace: *id });
        }
    }
    let created: Vec<WorkspaceId> = new
        .workspaces
        .keys()
        .filter(|id| !old.workspaces.contains_key(id))
        .copied()
        .collect();
    events.extend(moves(before, after, &created));
    for (id, (_, tab)) in &new.tabs {
        let Some((_, previous)) = old.tabs.get(id) else {
            continue;
        };
        if !arranged_alike(previous, tab) {
            events.push(Event::LayoutChanged { tab: *id });
        }
        let focused = |tab: &Tab| -> Option<(SlotId, PaneId)> {
            let slot = tab.slot(tab.focused?)?;
            Some((slot.id, slot.active_pane()?.id))
        };
        let (was, is) = (focused(previous), focused(tab));
        if was != is
            && let Some((slot, pane)) = is
        {
            events.push(Event::PaneFocused {
                slot,
                pane,
                same_slot: previous.focused == Some(slot),
            });
        }
    }
    let (old_shown, new_shown) = (shown(before), shown(after));
    if old_shown != new_shown
        && let Some(ws) = new_shown
    {
        events.push(Event::WorkspaceSelected { workspace: ws });
    }
    for ws in &after.workspaces {
        let Some(active) = ws.active_tab() else {
            continue;
        };
        let previous = before
            .workspace(ws.id)
            .and_then(|old| old.active_tab())
            .map(|tab| tab.id);
        if previous.is_some() && previous != Some(active.id) {
            events.push(Event::TabSelected {
                workspace: ws.id,
                tab: active.id,
            });
        }
    }
    events
}
