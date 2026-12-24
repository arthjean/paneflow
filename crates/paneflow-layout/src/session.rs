use std::collections::HashSet;

use paneflow_config::schema::{
    DetachedSurfaceSession, FloatingLayerSession, LayoutNode, SessionState, SurfaceDefinition,
    TabLayoutIds, TabSession, WorkspaceSession,
};

use crate::ids::{IdSource, LayerId, PaneId, SlotId, SplitId, SurfaceId, TabId, WorkspaceId};
use crate::model::{
    Bounds, Child, Direction, Group, Layer, MAX_TABS_PER_WORKSPACE, Node, Pane, Slot, Split, State,
    Surface, Tab, TabExtras, Workspace, WorkspaceExtras,
};
use crate::{Model, UndoHistory};

#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    pub model: Model,
    pub reassigned: usize,
}

struct Claims {
    seen: HashSet<u64>,
    highest: u64,
    reassigned: usize,
}

impl Claims {
    fn claim(&mut self, stated: Option<u64>) -> u64 {
        match stated {
            Some(id) if id != 0 && self.seen.insert(id) => {
                self.highest = self.highest.max(id);
                id
            }
            Some(_) => {
                self.reassigned += 1;
                0
            }
            None => 0,
        }
    }
}

pub fn load(session: &SessionState) -> Loaded {
    let mut claims = Claims {
        seen: HashSet::new(),
        highest: 0,
        reassigned: 0,
    };
    let mut workspaces: Vec<Workspace> = session
        .workspaces
        .iter()
        .map(|ws| load_workspace(ws, &mut claims))
        .collect();
    let floor = session.next_layout_id.unwrap_or(0).max(claims.highest + 1);
    let counter = IdSource::starting_at(floor);
    for ws in &mut workspaces {
        fill_workspace(ws, &counter);
    }
    if claims.reassigned > 0 {
        tracing::warn!(
            reassigned = claims.reassigned,
            "session load: corrupt or duplicated layout ids received fresh ids"
        );
    }
    let state = State {
        version: session.version,
        active_workspace: session.active_workspace,
        active_space: session.active_space.clone(),
        workspaces,
    };
    let mut model = Model::from_parts(state, counter, UndoHistory::default());
    model.set_revision(session.layout_revision.unwrap_or(0));
    Loaded {
        model,
        reassigned: claims.reassigned,
    }
}

fn load_workspace(ws: &WorkspaceSession, claims: &mut Claims) -> Workspace {
    let mut tabs: Vec<Tab> = ws
        .tabs
        .iter()
        .take(MAX_TABS_PER_WORKSPACE)
        .map(|tab| load_tab(tab, claims))
        .collect();
    if ws.tabs.len() > MAX_TABS_PER_WORKSPACE {
        tracing::warn!(
            tabs = ws.tabs.len(),
            cap = MAX_TABS_PER_WORKSPACE,
            "session load: workspace holds too many tabs, keeping the first ones"
        );
    }
    if tabs.is_empty() {
        tabs.push(empty_tab(TabId(0)));
    }
    let active_tab = ws.active_tab.min(tabs.len().saturating_sub(1));
    Workspace {
        id: WorkspaceId(claims.claim(ws.layout_id)),
        title: ws.title.clone(),
        cwd: ws.cwd.clone(),
        space: ws.space.clone(),
        tabs,
        active_tab,
        detached: ws
            .detached
            .iter()
            .map(|saved| Surface {
                id: SurfaceId(claims.claim(saved.surface)),
                definition: saved.definition.clone(),
            })
            .collect(),
        extras: WorkspaceExtras {
            durable_id: ws.id.clone(),
            legacy_layout: ws.legacy_layout.clone(),
            custom_buttons: ws.custom_buttons.clone(),
            expanded_paths: ws.expanded_paths.clone(),
            managed_worktrees: ws.managed_worktrees.clone(),
            sidebar_collapsed: ws.sidebar_collapsed,
            muted: ws.muted,
        },
    }
}

pub(crate) fn empty_tab(id: TabId) -> Tab {
    Tab {
        id,
        name: None,
        root: None,
        focused: None,
        zoomed: None,
        floating: Vec::new(),
        floating_zoomed: None,
        focus_order: Vec::new(),
        worktree: None,
        extras: TabExtras::default(),
    }
}

fn load_tab(tab: &TabSession, claims: &mut Claims) -> Tab {
    let ids = tab.layout_ids.as_ref();
    let id = TabId(claims.claim(ids.map(|ids| ids.tab)));
    let leaf_count = tab.layout.as_ref().map_or(0, LayoutNode::leaf_count);
    let shaped = ids.filter(|ids| ids.slots.len() == leaf_count);
    if ids.is_some() && shaped.is_none() {
        claims.reassigned += 1;
    }
    let mut leaf = 0usize;
    let stated = shaped.map(StatedIds::from);
    let root = tab
        .layout
        .as_ref()
        .map(|layout| load_node(layout, stated, &mut leaf, claims));
    let floating = tab
        .floating
        .iter()
        .map(|layer| load_layer(layer, claims))
        .collect();
    Tab {
        id,
        name: crate::ops::explicit_name(tab.name.clone()),
        root,
        focused: None,
        zoomed: None,
        floating,
        floating_zoomed: None,
        focus_order: Vec::new(),
        worktree: tab.worktree.clone(),
        extras: TabExtras {
            worktree_raw: tab.worktree_raw.clone(),
            muted: tab.muted,
            pull_request: tab.pull_request.clone(),
            dock: tab.dock.clone(),
        },
    }
}

#[derive(Clone, Copy)]
struct StatedIds<'a> {
    slots: &'a [u64],
    panes: &'a [Vec<u64>],
    surfaces: &'a [Vec<u64>],
}

impl<'a> From<&'a TabLayoutIds> for StatedIds<'a> {
    fn from(ids: &'a TabLayoutIds) -> Self {
        Self {
            slots: &ids.slots,
            panes: &ids.panes,
            surfaces: &ids.surfaces,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct StatedSlot<'a> {
    slot: Option<u64>,
    panes: Option<&'a [u64]>,
    surfaces: Option<&'a [u64]>,
}

impl<'a> StatedIds<'a> {
    fn leaf(self, index: usize) -> StatedSlot<'a> {
        StatedSlot {
            slot: self.slots.get(index).copied(),
            panes: self.panes.get(index).map(Vec::as_slice),
            surfaces: self.surfaces.get(index).map(Vec::as_slice),
        }
    }
}

fn load_layer(saved: &FloatingLayerSession, claims: &mut Claims) -> Layer {
    let bounds = Bounds {
        x: saved.x,
        y: saved.y,
        width: saved.width,
        height: saved.height,
    };
    let stated = (saved.slots.len() == saved.layout.leaf_count()).then_some(StatedIds {
        slots: &saved.slots,
        panes: &saved.panes,
        surfaces: &saved.surfaces,
    });
    let mut leaf = 0;
    Layer {
        id: LayerId(claims.claim(saved.layer)),
        root: load_node(&saved.layout, stated, &mut leaf, claims),
        bounds,
        minimized: saved.minimized,
    }
}

fn load_node(
    node: &LayoutNode,
    ids: Option<StatedIds<'_>>,
    leaf: &mut usize,
    claims: &mut Claims,
) -> Node {
    match node {
        LayoutNode::Pane { surfaces } => {
            let index = *leaf;
            *leaf += 1;
            let stated = ids.map(|ids| ids.leaf(index)).unwrap_or_default();
            load_slot(surfaces, stated, claims)
        }
        LayoutNode::Split {
            direction,
            children,
            ..
        } => {
            let resolved = node.resolved_ratios();
            let count = children.len().max(1);
            Node::Split(Split {
                id: SplitId(0),
                direction: Direction::from_layout_str(direction),
                children: children
                    .iter()
                    .enumerate()
                    .map(|(i, child)| Child {
                        ratio: resolved.get(i).copied().unwrap_or(1.0 / count as f64) as f32,
                        node: load_node(child, ids, leaf, claims),
                    })
                    .collect(),
            })
        }
    }
}

fn load_slot(surfaces: &[SurfaceDefinition], stated: StatedSlot<'_>, claims: &mut Claims) -> Node {
    let slot = SlotId(claims.claim(stated.slot));
    let mut shaped = |ids: Option<&'_ [u64]>| -> Vec<Option<u64>> {
        match ids {
            Some(ids) if ids.len() == surfaces.len() => ids.iter().copied().map(Some).collect(),
            Some(_) => {
                claims.reassigned += 1;
                Vec::new()
            }
            None => Vec::new(),
        }
    };
    let (pane_ids, surface_ids) = (shaped(stated.panes), shaped(stated.surfaces));
    let fallback = [SurfaceDefinition::default()];
    let definitions = if surfaces.is_empty() {
        &fallback
    } else {
        surfaces
    };
    let active = definitions
        .iter()
        .position(|surface| surface.focus == Some(true))
        .unwrap_or(0);
    let panes = definitions
        .iter()
        .enumerate()
        .map(|(i, definition)| Pane {
            id: PaneId(claims.claim(pane_ids.get(i).copied().flatten())),
            slot,
            surface: Box::new(Surface {
                id: SurfaceId(claims.claim(surface_ids.get(i).copied().flatten())),
                definition: definition.clone(),
            }),
        })
        .collect();
    Group {
        id: slot,
        panes,
        active,
    }
    .into_node()
}

fn fill_workspace(ws: &mut Workspace, counter: &IdSource) {
    if ws.id.0 == 0 {
        ws.id = WorkspaceId(counter.allocate());
    }
    for surface in &mut ws.detached {
        if surface.id.0 == 0 {
            surface.id = SurfaceId(counter.allocate());
        }
    }
    for tab in &mut ws.tabs {
        if tab.id.0 == 0 {
            tab.id = TabId(counter.allocate());
        }
        for layer in &mut tab.floating {
            if layer.id.0 == 0 {
                layer.id = LayerId(counter.allocate());
            }
        }
        for root in tab.roots_mut() {
            fill_node(root, counter);
        }
        tab.show_a_layer_when_nothing_is_tiled();
        tab.focused = tab.first_shown_slot();
    }
}

fn fill_node(node: &mut Node, counter: &IdSource) {
    match node {
        Node::Pane(pane) => {
            let mut slot = pane.slot;
            fill_slot(&mut slot, std::slice::from_mut(pane), counter);
        }
        Node::Group(group) => fill_slot(&mut group.id, &mut group.panes, counter),
        Node::Split(split) => {
            split.id = SplitId(counter.allocate());
            for child in &mut split.children {
                fill_node(&mut child.node, counter);
            }
        }
    }
}

fn fill_slot(slot: &mut SlotId, panes: &mut [Pane], counter: &IdSource) {
    if slot.0 == 0 {
        *slot = SlotId(counter.allocate());
    }
    for pane in panes {
        pane.slot = *slot;
        if pane.id.0 == 0 {
            pane.id = PaneId(counter.allocate());
        }
        if pane.surface.id.0 == 0 {
            pane.surface.id = SurfaceId(counter.allocate());
        }
    }
}

pub fn export(model: &Model) -> SessionState {
    let state = model.state();
    SessionState {
        version: state.version,
        active_workspace: state.active_workspace,
        active_space: state.active_space.clone(),
        workspaces: state.workspaces.iter().map(export_workspace).collect(),
        next_layout_id: Some(model.next_id()),
        layout_revision: Some(model.revision()),
    }
}

fn export_workspace(ws: &Workspace) -> WorkspaceSession {
    WorkspaceSession {
        id: ws.extras.durable_id.clone(),
        layout_id: Some(ws.id.0),
        title: ws.title.clone(),
        cwd: ws.cwd.clone(),
        tabs: ws.tabs.iter().map(export_tab).collect(),
        active_tab: ws.active_tab,
        detached: ws
            .detached
            .iter()
            .map(|surface| DetachedSurfaceSession {
                surface: Some(surface.id.0),
                definition: surface.definition.clone(),
            })
            .collect(),
        legacy_layout: ws.extras.legacy_layout.clone(),
        custom_buttons: ws.extras.custom_buttons.clone(),
        expanded_paths: ws.extras.expanded_paths.clone(),
        managed_worktrees: ws.extras.managed_worktrees.clone(),
        sidebar_collapsed: ws.extras.sidebar_collapsed,
        muted: ws.extras.muted,
        space: ws.space.clone(),
    }
}

fn export_tab(tab: &Tab) -> TabSession {
    let ExportedIds {
        slots,
        panes,
        surfaces,
    } = tab.root.as_ref().map(export_ids).unwrap_or_default();
    TabSession {
        name: tab.name.clone(),
        title: tab.name.clone().unwrap_or_default(),
        title_source: None,
        layout: tab.root.as_ref().map(export_node),
        floating: tab.floating.iter().map(export_layer).collect(),
        worktree: tab.worktree.clone(),
        worktree_raw: tab.extras.worktree_raw.clone(),
        muted: tab.extras.muted,
        pull_request: tab.extras.pull_request.clone(),
        dock: tab.extras.dock.clone(),
        layout_ids: Some(TabLayoutIds {
            tab: tab.id.0,
            slots,
            panes,
            surfaces,
        }),
    }
}

#[derive(Default)]
struct ExportedIds {
    slots: Vec<u64>,
    panes: Vec<Vec<u64>>,
    surfaces: Vec<Vec<u64>>,
}

fn export_ids(root: &Node) -> ExportedIds {
    let mut ids = ExportedIds::default();
    for slot in root.slots() {
        ids.slots.push(slot.id.0);
        ids.panes
            .push(slot.panes.iter().map(|pane| pane.id.0).collect());
        ids.surfaces
            .push(slot.surfaces().map(|surface| surface.id.0).collect());
    }
    ids
}

fn export_layer(layer: &Layer) -> FloatingLayerSession {
    let ExportedIds {
        slots,
        panes,
        surfaces,
    } = export_ids(&layer.root);
    FloatingLayerSession {
        layer: Some(layer.id.0),
        x: layer.bounds.x,
        y: layer.bounds.y,
        width: layer.bounds.width,
        height: layer.bounds.height,
        minimized: layer.minimized,
        layout: export_node(&layer.root),
        slots,
        panes,
        surfaces,
    }
}

pub fn export_node(node: &Node) -> LayoutNode {
    match node {
        Node::Pane(_) | Node::Group(_) => LayoutNode::Pane {
            surfaces: node.as_slot().map(export_surfaces).unwrap_or_default(),
        },
        Node::Split(split) => LayoutNode::Split {
            direction: split.direction.as_layout_str().to_string(),
            ratio: None,
            ratios: Some(
                split
                    .children
                    .iter()
                    .map(|child| f64::from(child.ratio))
                    .collect(),
            ),
            children: split
                .children
                .iter()
                .map(|child| export_node(&child.node))
                .collect(),
        },
    }
}

fn export_surfaces(slot: Slot<'_>) -> Vec<SurfaceDefinition> {
    slot.surfaces()
        .enumerate()
        .map(|(index, surface)| SurfaceDefinition {
            focus: Some(index == slot.active),
            ..surface.definition.clone()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use paneflow_config::schema::{
        LayoutNode, SessionState, SurfaceDefinition, TabLayoutIds, TabSession, WorkspaceSession,
    };

    fn workspace(layout_id: Option<u64>, tab: u64) -> WorkspaceSession {
        WorkspaceSession {
            id: None,
            layout_id,
            title: "alpha".into(),
            cwd: "/work".into(),
            tabs: vec![TabSession {
                layout: Some(LayoutNode::Pane {
                    surfaces: vec![SurfaceDefinition::default()],
                }),
                layout_ids: Some(TabLayoutIds {
                    tab,
                    slots: vec![tab + 1],
                    panes: Vec::new(),
                    surfaces: vec![vec![tab + 2]],
                }),
                ..TabSession::default()
            }],
            active_tab: 0,
            detached: Vec::new(),
            legacy_layout: None,
            custom_buttons: Vec::new(),
            expanded_paths: Vec::new(),
            managed_worktrees: Vec::new(),
            sidebar_collapsed: false,
            muted: false,
            space: None,
        }
    }

    #[tracing_test::traced_test]
    #[test]
    fn a_duplicated_id_is_reported_by_one_warning() {
        let state = SessionState {
            version: paneflow_config::schema::SESSION_SCHEMA_VERSION,
            active_workspace: 0,
            workspaces: vec![workspace(Some(1), 10), workspace(Some(1), 20)],
            active_space: None,
            next_layout_id: Some(30),
            layout_revision: None,
        };
        let loaded = super::load(&state);
        assert_eq!(loaded.reassigned, 1);
        assert!(logs_contain("corrupt or duplicated layout ids"));
        logs_assert(
            |lines| match lines.iter().filter(|line| line.contains("WARN")).count() {
                1 => Ok(()),
                n => Err(format!("{n} warnings logged")),
            },
        );
        let second = loaded.model.state().workspaces[1].id.get();
        assert!(second >= 30);
    }
}
