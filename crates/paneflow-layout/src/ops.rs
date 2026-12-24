use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};

use paneflow_config::schema::{
    ButtonCommand, DOCUMENT_SURFACE, LayoutNode, ManagedWorktreeDef, SessionId, SpaceId,
    SurfaceDefinition,
};

use crate::ids::{IdSource, LayerId, PaneId, SlotId, SplitId, SurfaceId, TabId, WorkspaceId};
use crate::model::{
    Bounds, Child, Direction, Group, Layer, MAX_PANE_SURFACES, MAX_PANES, MAX_TABS_PER_WORKSPACE,
    Node, Pane, Split, State, Surface, Tab, TabExtras, Workspace, WorkspaceExtras,
};
use crate::session::{empty_tab, export_node};
use crate::tree;
use crate::undo::{
    CLOSED_SESSION_GRACE_MS, ClosedLayer, ClosedPane, ClosedRecord, ClosedTab, ClosedWorkspace,
    UndoHistory,
};
use crate::{Effect, OpError};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewSurface {
    pub id: SurfaceId,
    pub definition: SurfaceDefinition,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewPane {
    pub id: SlotId,
    pub surfaces: Vec<NewSurface>,
    pub active: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NewNode {
    Pane(NewPane),
    Split {
        direction: Direction,
        ratios: Vec<f32>,
        children: Vec<NewNode>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewTab {
    pub id: TabId,
    pub name: Option<String>,
    pub worktree: Option<String>,
    pub root: Option<NewNode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewWorkspace {
    pub id: WorkspaceId,
    pub title: String,
    pub cwd: String,
    pub space: Option<SpaceId>,
    pub durable_id: Option<paneflow_config::schema::WorkspaceId>,
    pub custom_buttons: Vec<ButtonCommand>,
    pub managed_worktrees: Vec<ManagedWorktreeDef>,
    pub tabs: Vec<NewTab>,
    pub active_tab: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Edge {
    Before,
    After,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    EvenHorizontal,
    EvenVertical,
    Tiled,
    MainVertical,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Split {
        target: SlotId,
        direction: Direction,
        edge: Edge,
        pane: NewPane,
        focus: bool,
    },
    AddSurface {
        pane: SlotId,
        surface: Box<NewSurface>,
    },
    SelectSurface {
        surface: SurfaceId,
    },
    OpenTab {
        workspace: WorkspaceId,
        tab: NewTab,
        fill_empty_active: bool,
    },
    CreateWorkspace {
        workspace: NewWorkspace,
        select: bool,
    },
    CloseSurface {
        surface: SurfaceId,
    },
    ClosePane {
        pane: SlotId,
        keep_undo: bool,
    },
    CloseTab {
        tab: TabId,
        keep_sessions: bool,
    },
    CloseWorkspace {
        workspace: WorkspaceId,
        focus: bool,
    },
    FocusPane {
        pane: SlotId,
    },
    SelectTab {
        tab: TabId,
    },
    SelectWorkspace {
        workspace: WorkspaceId,
        focus: bool,
    },
    RenameSurface {
        surface: SurfaceId,
        name: Option<String>,
    },
    RenameTab {
        tab: TabId,
        name: Option<String>,
    },
    RenameWorkspace {
        workspace: WorkspaceId,
        title: String,
    },
    SetWorkspaceCwd {
        workspace: WorkspaceId,
        cwd: String,
    },
    BindSession {
        surface: SurfaceId,
        session: SessionId,
    },
    UnbindSession {
        surface: SurfaceId,
    },
    UpdateSurface {
        surface: SurfaceId,
        definition: Box<SurfaceDefinition>,
    },
    BindWorktree {
        tab: TabId,
        worktree: Option<String>,
    },
    RecordWorktree {
        workspace: WorkspaceId,
        worktree: ManagedWorktreeDef,
    },
    UpdateWorkspace {
        workspace: WorkspaceId,
        space: Option<SpaceId>,
        extras: Box<WorkspaceExtras>,
        tabs: Vec<(TabId, TabExtras)>,
    },
    SwapPanes {
        a: SlotId,
        b: SlotId,
    },
    MovePane {
        pane: SlotId,
        target: SlotId,
        direction: Direction,
        edge: Edge,
    },
    MoveSurface {
        surface: SurfaceId,
        target: SlotId,
        split: Option<(Direction, Edge, SlotId)>,
    },
    MovePaneToNewTab {
        pane: SlotId,
        workspace: WorkspaceId,
        tab: TabId,
        index: Option<usize>,
    },
    MoveTab {
        tab: TabId,
        workspace: WorkspaceId,
        index: Option<usize>,
    },
    ReorderTab {
        tab: TabId,
        to: usize,
    },
    ReorderWorkspace {
        workspace: WorkspaceId,
        to: usize,
    },
    SetRatios {
        split: SplitId,
        ratios: Vec<f32>,
    },
    Equalize {
        tab: TabId,
    },
    ApplyPreset {
        tab: TabId,
        preset: Preset,
    },
    SetZoom {
        tab: TabId,
        pane: Option<SlotId>,
    },
    FloatPane {
        pane: SlotId,
        bounds: Bounds,
    },
    OpenFloating {
        tab: TabId,
        pane: NewPane,
        bounds: Bounds,
        focus: bool,
    },
    DockPane {
        pane: SlotId,
    },
    PlaceLayer {
        layer: LayerId,
        bounds: Bounds,
    },
    RaiseLayer {
        layer: LayerId,
    },
    MinimizeLayer {
        layer: LayerId,
    },
    ShowLayer {
        layer: LayerId,
        focus: bool,
    },
    CloseLayer {
        layer: LayerId,
        keep_undo: bool,
    },
    RestoreLayout {
        tab: TabId,
        layout: NewNode,
    },
    LaunchTemplate {
        workspace: WorkspaceId,
        root: NewNode,
        focus: Option<SlotId>,
        cwd: Option<String>,
    },
    UndoClose {
        tab: Option<TabId>,
    },
}

fn pane_ids(pane: &NewPane, ids: &mut Vec<u64>) {
    ids.push(pane.id.0);
    ids.extend(pane.surfaces.iter().map(|surface| surface.id.0));
}

fn node_ids(node: &NewNode, ids: &mut Vec<u64>) {
    match node {
        NewNode::Pane(pane) => pane_ids(pane, ids),
        NewNode::Split { children, .. } => {
            for child in children {
                node_ids(child, ids);
            }
        }
    }
}

fn tab_ids(tab: &NewTab, ids: &mut Vec<u64>) {
    ids.push(tab.id.0);
    if let Some(root) = &tab.root {
        node_ids(root, ids);
    }
}

impl Op {
    pub fn new_ids(&self) -> Vec<u64> {
        let mut ids = Vec::new();
        match self {
            Self::Split { pane, .. } | Self::OpenFloating { pane, .. } => {
                pane_ids(pane, &mut ids);
            }
            Self::AddSurface { surface, .. } => ids.push(surface.id.0),
            Self::OpenTab { tab, .. } => tab_ids(tab, &mut ids),
            Self::CreateWorkspace { workspace, .. } => {
                ids.push(workspace.id.0);
                for tab in &workspace.tabs {
                    tab_ids(tab, &mut ids);
                }
            }
            Self::MovePaneToNewTab { tab, .. } => ids.push(tab.0),
            Self::MoveSurface {
                split: Some((_, _, pane)),
                ..
            } => ids.push(pane.0),
            Self::RestoreLayout { layout, .. } => node_ids(layout, &mut ids),
            Self::LaunchTemplate { root, .. } => node_ids(root, &mut ids),
            _ => {}
        }
        ids
    }

    pub fn creates(&self) -> bool {
        !self.new_ids().is_empty()
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Split { .. } => "split",
            Self::AddSurface { .. } => "add_surface",
            Self::SelectSurface { .. } => "select_surface",
            Self::OpenTab { .. } => "open_tab",
            Self::CreateWorkspace { .. } => "create_workspace",
            Self::CloseSurface { .. } => "close_surface",
            Self::ClosePane { .. } => "close_pane",
            Self::CloseTab { .. } => "close_tab",
            Self::CloseWorkspace { .. } => "close_workspace",
            Self::FocusPane { .. } => "focus_pane",
            Self::SelectTab { .. } => "select_tab",
            Self::SelectWorkspace { .. } => "select_workspace",
            Self::RenameSurface { .. } => "rename_surface",
            Self::RenameTab { .. } => "rename_tab",
            Self::RenameWorkspace { .. } => "rename_workspace",
            Self::SetWorkspaceCwd { .. } => "set_workspace_cwd",
            Self::BindSession { .. } => "bind_session",
            Self::UnbindSession { .. } => "unbind_session",
            Self::UpdateSurface { .. } => "update_surface",
            Self::BindWorktree { .. } => "bind_worktree",
            Self::RecordWorktree { .. } => "record_worktree",
            Self::UpdateWorkspace { .. } => "update_workspace",
            Self::SwapPanes { .. } => "swap_panes",
            Self::MovePane { .. } => "move_pane",
            Self::MoveSurface { .. } => "move_surface",
            Self::MovePaneToNewTab { .. } => "move_pane_to_new_tab",
            Self::MoveTab { .. } => "move_tab",
            Self::ReorderTab { .. } => "reorder_tab",
            Self::ReorderWorkspace { .. } => "reorder_workspace",
            Self::SetRatios { .. } => "set_ratios",
            Self::Equalize { .. } => "equalize",
            Self::ApplyPreset { .. } => "apply_preset",
            Self::SetZoom { .. } => "set_zoom",
            Self::FloatPane { .. } => "float_pane",
            Self::OpenFloating { .. } => "open_floating",
            Self::DockPane { .. } => "dock_pane",
            Self::PlaceLayer { .. } => "place_layer",
            Self::RaiseLayer { .. } => "raise_layer",
            Self::MinimizeLayer { .. } => "minimize_layer",
            Self::ShowLayer { .. } => "show_layer",
            Self::CloseLayer { .. } => "close_layer",
            Self::RestoreLayout { .. } => "restore_layout",
            Self::LaunchTemplate { .. } => "launch_template",
            Self::UndoClose { .. } => "undo_close",
        }
    }
}

pub(crate) struct Scratch {
    pub(crate) state: State,
    pub(crate) counter: IdSource,
    pub(crate) reserved: BTreeSet<u64>,
    pub(crate) undo: UndoHistory,
    pub(crate) effects: Vec<Effect>,
    pub(crate) focus: Option<SlotId>,
    pub(crate) now_ms: u64,
}

impl Scratch {
    fn focus(&mut self, pane: Option<SlotId>) {
        let Some(pane) = pane else {
            return;
        };
        if let Some((ws, tab)) = self.state.find_slot(pane) {
            let tab = &mut self.state.workspaces[ws].tabs[tab];
            tab.show_layer_of(pane);
            tab.remember_focus(pane);
            self.focus = Some(pane);
        }
    }

    fn focus_first_of_shown(&mut self) {
        let pane = shown_index(&self.state)
            .and_then(|idx| self.state.workspaces[idx].active_tab())
            .and_then(Tab::first_shown_slot);
        self.focus(pane);
    }
}

fn addressed(state: &State, named: SlotId) -> SlotId {
    if state.find_slot(named).is_some() {
        return named;
    }
    state
        .slot_of_pane(PaneId(named.0))
        .map_or(named, |slot| slot.id)
}

fn address_slots(state: &State, op: &mut Op) {
    let named: Vec<&mut SlotId> = match op {
        Op::Split { target, .. } | Op::MoveSurface { target, .. } => vec![target],
        Op::AddSurface { pane, .. }
        | Op::ClosePane { pane, .. }
        | Op::FocusPane { pane }
        | Op::MovePaneToNewTab { pane, .. }
        | Op::FloatPane { pane, .. }
        | Op::DockPane { pane } => vec![pane],
        Op::SwapPanes { a, b } => vec![a, b],
        Op::MovePane { pane, target, .. } => vec![pane, target],
        Op::SetZoom { pane, .. } => pane.iter_mut().collect(),
        _ => Vec::new(),
    };
    for slot in named {
        *slot = addressed(state, *slot);
    }
}

fn grouped_surface(state: &State, named: SlotId) -> Option<SurfaceId> {
    let slot = state.slot_of_pane(PaneId(named.0))?;
    let index = slot.pane_index(PaneId(named.0))?;
    (slot.panes.len() > 1).then(|| slot.panes[index].surface.id)
}

pub(crate) fn run(s: &mut Scratch, mut op: Op) -> Result<(), OpError> {
    match op {
        Op::ClosePane { pane, .. } => {
            if let Some(surface) = grouped_surface(&s.state, pane) {
                return close_surface(s, surface);
            }
        }
        Op::FocusPane { pane } => {
            if let Some(surface) = grouped_surface(&s.state, pane) {
                select_surface(s, surface)?;
            }
        }
        _ => {}
    }
    address_slots(&s.state, &mut op);
    match op {
        Op::Split {
            target,
            direction,
            edge,
            pane,
            focus,
        } => split(s, target, direction, edge, pane, focus),
        Op::AddSurface { pane, surface } => add_surface(s, pane, *surface),
        Op::SelectSurface { surface } => select_surface(s, surface),
        Op::OpenTab {
            workspace,
            tab,
            fill_empty_active,
        } => open_tab(s, workspace, tab, fill_empty_active),
        Op::CreateWorkspace { workspace, select } => create_workspace(s, workspace, select),
        Op::CloseSurface { surface } => close_surface(s, surface),
        Op::ClosePane { pane, keep_undo } => close_pane(s, pane, keep_undo),
        Op::CloseTab { tab, keep_sessions } => close_tab(s, tab, keep_sessions),
        Op::CloseWorkspace { workspace, focus } => close_workspace(s, workspace, focus),
        Op::FocusPane { pane } => focus_pane(s, pane),
        Op::SelectTab { tab } => select_tab(s, tab),
        Op::SelectWorkspace { workspace, focus } => select_workspace(s, workspace, focus),
        Op::RenameSurface { surface, name } => {
            surface_mut(s, surface)?.definition.custom_name = name;
            Ok(())
        }
        Op::RenameTab { tab, name } => {
            tab_mut(&mut s.state, tab)?.name = explicit_name(name);
            Ok(())
        }
        Op::RenameWorkspace { workspace, title } => {
            workspace_mut(&mut s.state, workspace)?.title = title;
            Ok(())
        }
        Op::SetWorkspaceCwd { workspace, cwd } => {
            workspace_mut(&mut s.state, workspace)?.cwd = cwd;
            Ok(())
        }
        Op::BindSession { surface, session } => bind_session(s, surface, session),
        Op::UnbindSession { surface } => {
            surface_mut(s, surface)?.definition.session = None;
            Ok(())
        }
        Op::UpdateSurface {
            surface,
            definition,
        } => update_surface(s, surface, *definition),
        Op::BindWorktree { tab, worktree } => {
            tab_mut(&mut s.state, tab)?.worktree = worktree;
            Ok(())
        }
        Op::RecordWorktree {
            workspace,
            worktree,
        } => {
            let recorded = &mut workspace_mut(&mut s.state, workspace)?
                .extras
                .managed_worktrees;
            if !recorded.iter().any(|known| known.path == worktree.path) {
                recorded.push(worktree);
            }
            Ok(())
        }
        Op::UpdateWorkspace {
            workspace,
            space,
            extras,
            tabs,
        } => {
            let ws = workspace_mut(&mut s.state, workspace)?;
            ws.space = space;
            ws.extras = *extras;
            for (tab, extras) in tabs {
                if let Some(held) = ws.tabs.iter_mut().find(|held| held.id == tab) {
                    held.extras = extras;
                }
            }
            Ok(())
        }
        Op::SwapPanes { a, b } => swap_panes(s, a, b),
        Op::MovePane {
            pane,
            target,
            direction,
            edge,
        } => move_pane(s, pane, target, direction, edge),
        Op::MoveSurface {
            surface,
            target,
            split,
        } => move_surface(s, surface, target, split),
        Op::MovePaneToNewTab {
            pane,
            workspace,
            tab,
            index,
        } => move_pane_to_new_tab(s, pane, workspace, tab, index),
        Op::MoveTab {
            tab,
            workspace,
            index,
        } => move_tab(s, tab, workspace, index),
        Op::ReorderTab { tab, to } => reorder_tab(s, tab, to),
        Op::ReorderWorkspace { workspace, to } => reorder_workspace(s, workspace, to),
        Op::SetRatios { split, ratios } => set_ratios(s, split, ratios),
        Op::Equalize { tab } => {
            let tab = tab_mut(&mut s.state, tab)?;
            if tab.zoomed.is_none()
                && let Some(root) = &mut tab.root
            {
                root.equalize();
            }
            Ok(())
        }
        Op::ApplyPreset { tab, preset } => apply_preset(s, tab, preset),
        Op::SetZoom { tab, pane } => set_zoom(s, tab, pane),
        Op::FloatPane { pane, bounds } => float_pane(s, pane, bounds),
        Op::OpenFloating {
            tab,
            pane,
            bounds,
            focus,
        } => open_floating(s, tab, pane, bounds, focus),
        Op::DockPane { pane } => dock_pane(s, pane),
        Op::PlaceLayer { layer, bounds } => place_layer(s, layer, bounds),
        Op::RaiseLayer { layer } => raise_layer(s, layer),
        Op::MinimizeLayer { layer } => minimize_layer(s, layer),
        Op::ShowLayer { layer, focus } => show_layer(s, layer, focus),
        Op::CloseLayer { layer, keep_undo } => close_layer(s, layer, keep_undo),
        Op::RestoreLayout { tab, layout } => restore_layout(s, tab, layout),
        Op::LaunchTemplate {
            workspace,
            root,
            focus,
            cwd,
        } => launch_template(s, workspace, root, focus, cwd),
        Op::UndoClose { tab } => undo_close(s, tab),
    }
}

fn workspace_mut(state: &mut State, id: WorkspaceId) -> Result<&mut Workspace, OpError> {
    state
        .workspaces
        .iter_mut()
        .find(|ws| ws.id == id)
        .ok_or(OpError::NotFound)
}

fn tab_mut(state: &mut State, id: TabId) -> Result<&mut Tab, OpError> {
    let (ws, tab) = state.find_tab(id).ok_or(OpError::NotFound)?;
    state.workspaces[ws]
        .tabs
        .get_mut(tab)
        .ok_or(OpError::NotFound)
}

fn tab_of_slot(state: &mut State, pane: SlotId) -> Result<&mut Tab, OpError> {
    let (ws, tab) = state.find_slot(pane).ok_or(OpError::NotFound)?;
    state.workspaces[ws]
        .tabs
        .get_mut(tab)
        .ok_or(OpError::NotFound)
}

fn surface_mut(s: &mut Scratch, id: SurfaceId) -> Result<&mut Surface, OpError> {
    let location = s.state.find_surface(id).ok_or(OpError::NotFound)?;
    s.state.workspaces[location.workspace_index].tabs[location.tab_index]
        .roots_mut()
        .flat_map(Node::panes_mut)
        .map(|pane| pane.surface.as_mut())
        .find(|surface| surface.id == id)
        .ok_or(OpError::NotFound)
}

fn edit_slot<T>(
    state: &mut State,
    slot: SlotId,
    edit: impl FnOnce(&mut Group) -> T,
) -> Result<T, OpError> {
    tab_of_slot(state, slot)?
        .edit_slot(slot, edit)
        .ok_or(OpError::NotFound)
}

fn settle_active_tab(ws: &mut Workspace, removed: usize) {
    if ws.active_tab >= ws.tabs.len() {
        ws.active_tab = ws.tabs.len().saturating_sub(1);
    } else if ws.active_tab > removed {
        ws.active_tab -= 1;
    }
}

fn keep_a_tab(ws: &mut Workspace, counter: &IdSource) {
    if ws.tabs.is_empty() {
        ws.tabs.push(empty_tab(TabId(counter.allocate())));
        ws.active_tab = 0;
    }
}

fn consume(s: &mut Scratch, id: u64) -> Result<(), OpError> {
    if s.reserved.remove(&id) {
        Ok(())
    } else {
        Err(OpError::Invalid)
    }
}

fn next_split(counter: &IdSource) -> impl FnMut() -> SplitId + '_ {
    move || SplitId(counter.allocate())
}

fn build_pane(s: &mut Scratch, new: NewPane) -> Result<Group, OpError> {
    if new.surfaces.is_empty() || new.surfaces.len() > MAX_PANE_SURFACES {
        return Err(OpError::Invalid);
    }
    consume(s, new.id.0)?;
    let mut panes = Vec::with_capacity(new.surfaces.len());
    for surface in new.surfaces {
        panes.push(place_surface(s, new.id, surface)?);
    }
    let active = new.active.min(panes.len() - 1);
    Ok(Group {
        id: new.id,
        panes,
        active,
    })
}

fn place_surface(s: &mut Scratch, slot: SlotId, new: NewSurface) -> Result<Pane, OpError> {
    let surface = build_surface(s, new)?;
    Ok(Pane {
        id: PaneId(s.counter.allocate()),
        slot,
        surface: Box::new(surface),
    })
}

fn build_surface(s: &mut Scratch, new: NewSurface) -> Result<Surface, OpError> {
    consume(s, new.id.0)?;
    let mut definition = new.definition;
    definition.focus = None;
    let surface = Surface {
        id: new.id,
        definition,
    };
    let names_no_file =
        surface.type_name() == DOCUMENT_SURFACE && surface.definition.path.is_none();
    if surface.type_name().trim().is_empty() || names_no_file {
        return Err(OpError::Invalid);
    }
    if surface
        .session()
        .is_some_and(|session| s.undo.holds(session))
    {
        return Err(OpError::NotFound);
    }
    if surface.is_terminal() {
        s.effects.push(Effect::Spawn {
            surface: surface.id,
        });
    }
    Ok(surface)
}

fn build_node(s: &mut Scratch, new: NewNode) -> Result<Node, OpError> {
    match new {
        NewNode::Pane(pane) => build_pane(s, pane).map(Group::into_node),
        NewNode::Split {
            direction,
            ratios,
            children,
        } => {
            if children.len() < 2 || ratios.len() != children.len() {
                return Err(OpError::Invalid);
            }
            let mut built = Vec::with_capacity(children.len());
            for (child, ratio) in children.into_iter().zip(ratios) {
                built.push(Child {
                    node: build_node(s, child)?,
                    ratio,
                });
            }
            Ok(Node::Split(Split {
                id: SplitId(s.counter.allocate()),
                direction,
                children: built,
            }))
        }
    }
}

fn new_node_leaves(node: &NewNode) -> usize {
    match node {
        NewNode::Pane(_) => 1,
        NewNode::Split { children, .. } => children.iter().map(new_node_leaves).sum(),
    }
}

fn first_placed(root: &Node) -> Option<SlotId> {
    root.first_slot().map(|slot| slot.id)
}

fn shown_index(state: &State) -> Option<usize> {
    state
        .workspaces
        .get(state.active_workspace)
        .filter(|ws| ws.space == state.active_space)
        .map(|_| state.active_workspace)
}

fn point_at(state: &mut State, idx: usize) {
    if let Some(ws) = state.workspaces.get(idx) {
        state.active_space = ws.space.clone();
        state.active_workspace = idx;
    }
}

fn pane_session(pane: &Pane) -> Option<SessionId> {
    pane.surface.session().cloned()
}

fn sessions_of(group: &Group) -> Vec<SessionId> {
    group.panes.iter().filter_map(pane_session).collect()
}

fn stop_all(s: &mut Scratch, sessions: Vec<SessionId>) {
    for session in sessions {
        s.undo.release(&session);
        s.effects.push(Effect::Stop { session });
    }
}

fn split(
    s: &mut Scratch,
    target: SlotId,
    direction: Direction,
    edge: Edge,
    new: NewPane,
    focus: bool,
) -> Result<(), OpError> {
    check_split_target(tab_of_slot(&mut s.state, target)?, target)?;
    let pane = build_pane(s, new)?;
    let new_id = pane.id;
    let Scratch { state, counter, .. } = s;
    let tab = tab_of_slot(state, target)?;
    split_with(tab, target, direction, edge, pane, counter)?;
    if focus {
        s.focus(Some(new_id));
    }
    Ok(())
}

fn check_split_target(tab: &Tab, target: SlotId) -> Result<(), OpError> {
    if tab.zoom_covering(target).is_some() {
        return Err(OpError::Zoomed);
    }
    if tab.slot_count() >= MAX_PANES {
        return Err(OpError::PaneLimit);
    }
    Ok(())
}

fn split_with(
    tab: &mut Tab,
    target: SlotId,
    direction: Direction,
    edge: Edge,
    added: Group,
    counter: &IdSource,
) -> Result<(), OpError> {
    let new_id = added.id;
    let root = tab.root_of_mut(target).ok_or(OpError::NotFound)?;
    root.split_at_slot(target, direction, added, &mut next_split(counter))
        .map_err(|_| OpError::NotFound)?;
    if edge == Edge::Before {
        tree::swap_slots(std::iter::once(root), target, new_id);
    }
    Ok(())
}

fn add_surface(s: &mut Scratch, slot: SlotId, new: NewSurface) -> Result<(), OpError> {
    let count = s.state.slot(slot).ok_or(OpError::NotFound)?.panes.len();
    if count >= PANE_TAB_CAP {
        return Err(OpError::SurfaceLimit);
    }
    let pane = place_surface(s, slot, new)?;
    edit_slot(&mut s.state, slot, |group| group.push(pane))?;
    s.focus(Some(slot));
    Ok(())
}

pub const PANE_TAB_CAP: usize = 8;

fn select_surface(s: &mut Scratch, surface: SurfaceId) -> Result<(), OpError> {
    let location = s.state.find_surface(surface).ok_or(OpError::NotFound)?;
    edit_slot(&mut s.state, location.slot, |group| {
        group.active = location.index;
    })
}

fn build_tab(s: &mut Scratch, new: NewTab) -> Result<Tab, OpError> {
    consume(s, new.id.0)?;
    let root = match new.root {
        Some(root) => {
            if new_node_leaves(&root) > MAX_PANES {
                return Err(OpError::PaneLimit);
            }
            Some(build_node(s, root)?)
        }
        None => None,
    };
    let focused = root.as_ref().and_then(first_placed);
    Ok(Tab {
        id: new.id,
        name: explicit_name(new.name),
        root,
        focused,
        worktree: new.worktree,
        ..empty_tab(new.id)
    })
}

fn open_tab(
    s: &mut Scratch,
    workspace: WorkspaceId,
    new: NewTab,
    fill_empty_active: bool,
) -> Result<(), OpError> {
    let tab = build_tab(s, new)?;
    let ws = workspace_mut(&mut s.state, workspace)?;
    if fill_empty_active
        && let Some(active) = ws.tabs.get_mut(ws.active_tab)
        && active.holds_no_pane()
    {
        if tab.name.is_some() {
            active.name = tab.name;
        }
        active.focused = tab.focused;
        active.root = tab.root;
        return Ok(());
    }
    place_tab(ws, tab)
}

fn place_tab(ws: &mut Workspace, tab: Tab) -> Result<(), OpError> {
    if ws.is_empty_shell() {
        ws.tabs[0] = tab;
        ws.active_tab = 0;
        return Ok(());
    }
    if ws.tabs.len() >= MAX_TABS_PER_WORKSPACE {
        return Err(OpError::TabLimit);
    }
    ws.tabs.push(tab);
    ws.active_tab = ws.tabs.len() - 1;
    Ok(())
}

fn create_workspace(s: &mut Scratch, new: NewWorkspace, select: bool) -> Result<(), OpError> {
    consume(s, new.id.0)?;
    let mut tabs = Vec::new();
    for tab in new.tabs.into_iter().take(MAX_TABS_PER_WORKSPACE) {
        tabs.push(build_tab(s, tab)?);
    }
    if tabs.is_empty() {
        tabs.push(empty_tab(TabId(s.counter.allocate())));
    }
    let active_tab = new.active_tab.min(tabs.len() - 1);
    s.state.workspaces.push(Workspace {
        id: new.id,
        title: new.title,
        cwd: new.cwd,
        space: new.space,
        tabs,
        active_tab,
        extras: WorkspaceExtras {
            durable_id: new.durable_id,
            custom_buttons: new.custom_buttons,
            managed_worktrees: new.managed_worktrees,
            ..WorkspaceExtras::default()
        },
    });
    if select {
        let idx = s.state.workspaces.len() - 1;
        point_at(&mut s.state, idx);
    }
    Ok(())
}

fn close_surface(s: &mut Scratch, surface: SurfaceId) -> Result<(), OpError> {
    let location = s.state.find_surface(surface).ok_or(OpError::NotFound)?;
    let count = s
        .state
        .slot(location.slot)
        .map_or(0, |slot| slot.panes.len());
    if count <= 1 {
        return close_pane(s, location.slot, false);
    }
    let removed = edit_slot(&mut s.state, location.slot, |group| {
        group.take(location.index)
    })?;
    stop_all(s, pane_session(&removed).into_iter().collect());
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reflow {
    GiveSpaceToNeighbor,
    ShareSpace,
}

struct Lifted {
    slot: Group,
    neighbor: Option<SlotId>,
    layer: Option<(LayerId, Bounds)>,
    was_focused: bool,
}

fn lift_slot(tab: &mut Tab, pane: SlotId, reflow: Reflow) -> Result<Lifted, OpError> {
    let floating = tab
        .floating
        .iter()
        .position(|layer| layer.root.contains(pane));
    let (root, held) = match floating {
        Some(index) => {
            let layer = tab.floating.remove(index);
            let held = (index, layer.id, layer.bounds, layer.minimized);
            (layer.root, Some(held))
        }
        None => (tab.root.take().ok_or(OpError::NotFound)?, None),
    };
    let (rest, removed, neighbor) = match reflow {
        Reflow::GiveSpaceToNeighbor => {
            let closed = root.close_slot(pane);
            (closed.node, closed.slot, closed.focus)
        }
        Reflow::ShareSpace => {
            let (rest, removed) = root.remove_slot(pane);
            (rest, removed, None)
        }
    };
    let removed = removed.ok_or(OpError::NotFound)?;
    let neighbor = neighbor.or_else(|| rest.as_ref().and_then(first_placed));
    match held {
        Some((index, id, bounds, minimized)) => {
            if let Some(root) = rest {
                tab.floating.insert(
                    index,
                    Layer {
                        id,
                        root,
                        bounds,
                        minimized,
                    },
                );
            }
        }
        None => {
            if tab.zoomed == Some(pane) || rest.as_ref().is_none_or(|rest| rest.leaf_count() < 2) {
                tab.zoomed = None;
            }
            tab.root = rest;
        }
    }
    if tab.floating_zoomed == Some(pane) {
        tab.floating_zoomed = None;
    }
    tab.focus_order.retain(|known| *known != pane);
    tab.show_a_layer_when_nothing_is_tiled();
    let was_focused = tab.focused == Some(pane);
    if was_focused {
        tab.focused = None;
    }
    let neighbor = neighbor
        .filter(|pane| tab.shows(*pane))
        .or_else(|| tab.last_focused_among(|_| true))
        .or_else(|| tab.first_shown_slot());
    Ok(Lifted {
        slot: removed,
        neighbor,
        layer: held.map(|(_, id, bounds, _)| (id, bounds)),
        was_focused,
    })
}

fn close_pane(s: &mut Scratch, pane: SlotId, keep_undo: bool) -> Result<(), OpError> {
    let (ws_idx, tab_idx) = s.state.find_slot(pane).ok_or(OpError::NotFound)?;
    if s.state.workspaces[ws_idx].tabs[tab_idx].slot_count() == 1 {
        let undo = if keep_undo {
            TabUndo::Hold
        } else {
            TabUndo::Forget
        };
        return remove_tab(s, ws_idx, tab_idx, undo);
    }
    let ws_id = s.state.workspaces[ws_idx].id;
    let tab = &mut s.state.workspaces[ws_idx].tabs[tab_idx];
    let tab_id = tab.id;
    let worktree = tab.worktree.clone();
    let reflow = if keep_undo && tab.zoomed.is_none() {
        Reflow::GiveSpaceToNeighbor
    } else {
        Reflow::ShareSpace
    };
    let Lifted {
        slot: mut removed,
        neighbor,
        layer,
        was_focused,
    } = lift_slot(tab, pane, reflow)?;
    if keep_undo && layer.is_none() {
        tab.zoomed = None;
    }
    if !keep_undo {
        stop_all(s, sessions_of(&removed));
    }
    if was_focused || (keep_undo && layer.is_none()) {
        s.focus(neighbor);
    }
    if keep_undo {
        let kept = removed.take(removed.active.min(removed.panes.len() - 1));
        let others = sessions_of(&removed);
        let held = pane_session(&kept).into_iter().collect();
        record_close(
            s,
            ClosedRecord::Pane(ClosedPane {
                workspace: ws_id,
                tab: tab_id,
                worktree,
                pane: kept,
                layer,
            }),
            held,
            others,
        );
    }
    Ok(())
}

fn record_close(
    s: &mut Scratch,
    record: ClosedRecord,
    held: Vec<SessionId>,
    others: Vec<SessionId>,
) {
    let superseded: HashSet<SessionId> = held.iter().cloned().collect();
    s.undo.superseded_by(&superseded);
    let evicted = s.undo.push(record);
    for session in evicted {
        s.effects.push(Effect::Stop { session });
    }
    stop_all(s, others);
    let until_ms = s.now_ms.saturating_add(CLOSED_SESSION_GRACE_MS);
    for session in held {
        s.undo.hold(session.clone(), until_ms);
        s.effects.push(Effect::Hold { session, until_ms });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TabUndo {
    Hold,
    Forget,
}

fn close_tab(s: &mut Scratch, tab: TabId, keep_sessions: bool) -> Result<(), OpError> {
    let (ws_idx, tab_idx) = s.state.find_tab(tab).ok_or(OpError::NotFound)?;
    let undo = if keep_sessions {
        TabUndo::Hold
    } else {
        TabUndo::Forget
    };
    remove_tab(s, ws_idx, tab_idx, undo)
}

fn remove_tab(
    s: &mut Scratch,
    ws_idx: usize,
    tab_idx: usize,
    undo: TabUndo,
) -> Result<(), OpError> {
    let shown = shown_index(&s.state) == Some(ws_idx);
    let ws = &mut s.state.workspaces[ws_idx];
    let ws_id = ws.id;
    let removed = ws.tabs.remove(tab_idx);
    let removed_workspace = if ws.tabs.is_empty() {
        let emptied = s.state.workspaces.remove(ws_idx);
        let active_space = s.state.active_space.clone();
        s.state.active_workspace = active_after_removal(
            &s.state.workspaces,
            s.state.active_workspace,
            ws_idx,
            active_space.as_ref(),
        );
        Some(ClosedWorkspace {
            index: ws_idx,
            title: emptied.title,
            cwd: emptied.cwd,
            space: emptied.space,
            extras: emptied.extras,
        })
    } else {
        settle_active_tab(ws, tab_idx);
        None
    };
    if shown {
        s.focus_first_of_shown();
    }
    if removed.holds_no_pane() {
        return Ok(());
    }
    let layout = removed.root.as_ref().map(export_node);
    let floating = removed
        .floating
        .iter()
        .map(|layer| ClosedLayer {
            id: layer.id,
            bounds: layer.bounds,
            minimized: layer.minimized,
            layout: export_node(&layer.root),
        })
        .collect();
    let mut held = Vec::new();
    let mut others = Vec::new();
    let mut every = Vec::new();
    let mut panes = Vec::new();
    for slot in removed.slots() {
        let active = slot.active_pane().map(|pane| pane.id);
        for pane in slot.panes {
            let kept = Some(pane.id) == active;
            if let Some(session) = pane_session(pane) {
                every.push(session.clone());
                if kept { &mut held } else { &mut others }.push(session);
            }
            if kept {
                panes.push(pane.clone());
            }
        }
    }
    if undo == TabUndo::Forget {
        stop_all(s, every);
        return Ok(());
    }
    let record = ClosedRecord::Tab(ClosedTab {
        workspace: ws_id,
        tab: removed.id,
        index: tab_idx,
        name: removed.name.clone(),
        worktree: removed.worktree.clone(),
        layout,
        floating,
        panes,
        removed_workspace: removed_workspace.map(Box::new),
    });
    if undo == TabUndo::Hold {
        record_close(s, record, held, others);
    } else {
        stop_all(s, every);
        for session in s.undo.push(record) {
            s.effects.push(Effect::Stop { session });
        }
    }
    Ok(())
}

fn close_workspace(s: &mut Scratch, workspace: WorkspaceId, focus: bool) -> Result<(), OpError> {
    let idx = s
        .state
        .workspace_index(workspace)
        .ok_or(OpError::NotFound)?;
    let removed = s.state.workspaces.remove(idx);
    let active_space = s.state.active_space.clone();
    s.state.active_workspace = active_after_removal(
        &s.state.workspaces,
        s.state.active_workspace,
        idx,
        active_space.as_ref(),
    );
    if focus {
        s.focus_first_of_shown();
    }
    let sessions: Vec<SessionId> = removed.panes().filter_map(pane_session).collect();
    stop_all(s, sessions);
    for record in s.undo.take_workspace(workspace) {
        let held: Vec<Pane> = match record {
            ClosedRecord::Pane(closed) => vec![closed.pane],
            ClosedRecord::Tab(closed) => closed.panes,
        };
        give_up(s, &held);
    }
    Ok(())
}

fn active_after_removal(
    remaining: &[Workspace],
    active: usize,
    removed: usize,
    active_space: Option<&SpaceId>,
) -> usize {
    if remaining.is_empty() {
        return 0;
    }
    if active != removed {
        return if active > removed { active - 1 } else { active };
    }
    let split = removed.min(remaining.len());
    let in_space = |ws: &Workspace| ws.space.as_ref() == active_space;
    remaining[split..]
        .iter()
        .position(in_space)
        .map(|offset| split + offset)
        .or_else(|| remaining[..split].iter().rposition(in_space))
        .unwrap_or(split.min(remaining.len() - 1))
}

fn focus_pane(s: &mut Scratch, pane: SlotId) -> Result<(), OpError> {
    let tab = tab_of_slot(&mut s.state, pane)?;
    tab.show_layer_of(pane);
    tab.remember_focus(pane);
    Ok(())
}

fn select_tab(s: &mut Scratch, tab: TabId) -> Result<(), OpError> {
    let (ws_idx, tab_idx) = s.state.find_tab(tab).ok_or(OpError::NotFound)?;
    s.state.workspaces[ws_idx].active_tab = tab_idx;
    if shown_index(&s.state) != Some(ws_idx) {
        point_at(&mut s.state, ws_idx);
    }
    s.focus_first_of_shown();
    Ok(())
}

fn select_workspace(s: &mut Scratch, workspace: WorkspaceId, focus: bool) -> Result<(), OpError> {
    let idx = s
        .state
        .workspace_index(workspace)
        .ok_or(OpError::NotFound)?;
    point_at(&mut s.state, idx);
    if focus {
        s.focus_first_of_shown();
    }
    Ok(())
}

pub fn explicit_name(name: Option<String>) -> Option<String> {
    name.map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
}

fn bind_session(s: &mut Scratch, surface: SurfaceId, session: SessionId) -> Result<(), OpError> {
    if s.undo.holds(&session) {
        return Err(OpError::NotFound);
    }
    let target = surface_mut(s, surface)?;
    if !target.is_terminal() || target.definition.session.is_some() {
        return Err(OpError::Invalid);
    }
    target.definition.session = Some(session);
    Ok(())
}

fn update_surface(
    s: &mut Scratch,
    surface: SurfaceId,
    mut definition: SurfaceDefinition,
) -> Result<(), OpError> {
    let target = surface_mut(s, surface)?;
    definition.focus = None;
    definition.session = target.definition.session.clone();
    definition.surface_type = target.definition.surface_type.clone();
    definition.variant = target.definition.variant.clone();
    definition.options = target.definition.options.clone();
    definition.ui = target.definition.ui.clone();
    target.definition = definition;
    Ok(())
}

fn swap_panes(s: &mut Scratch, a: SlotId, b: SlotId) -> Result<(), OpError> {
    let (ws_a, tab_a) = s.state.find_slot(a).ok_or(OpError::NotFound)?;
    let (ws_b, tab_b) = s.state.find_slot(b).ok_or(OpError::NotFound)?;
    if (ws_a, tab_a) != (ws_b, tab_b) || a == b {
        return Err(OpError::Invalid);
    }
    let tab = &mut s.state.workspaces[ws_a].tabs[tab_a];
    if tab.zoom_covering(a).or(tab.zoom_covering(b)).is_some() {
        return Err(OpError::Zoomed);
    }
    tree::swap_slots(tab.roots_mut(), a, b);
    s.focus(Some(a));
    Ok(())
}

fn move_pane(
    s: &mut Scratch,
    pane: SlotId,
    target: SlotId,
    direction: Direction,
    edge: Edge,
) -> Result<(), OpError> {
    let (ws_a, tab_a) = s.state.find_slot(pane).ok_or(OpError::NotFound)?;
    let (ws_b, tab_b) = s.state.find_slot(target).ok_or(OpError::NotFound)?;
    if (ws_a, tab_a) != (ws_b, tab_b) || pane == target {
        return Err(OpError::Invalid);
    }
    let Scratch { state, counter, .. } = s;
    let tab = &mut state.workspaces[ws_a].tabs[tab_a];
    if tab
        .zoom_covering(pane)
        .or(tab.zoom_covering(target))
        .is_some()
    {
        return Err(OpError::Zoomed);
    }
    let moved = lift_slot(tab, pane, Reflow::ShareSpace)?.slot;
    split_with(tab, target, direction, edge, moved, counter)?;
    s.focus(Some(pane));
    Ok(())
}

fn move_surface(
    s: &mut Scratch,
    surface: SurfaceId,
    target: SlotId,
    split: Option<(Direction, Edge, SlotId)>,
) -> Result<(), OpError> {
    let location = s.state.find_surface(surface).ok_or(OpError::NotFound)?;
    let (ws_t, tab_t) = s.state.find_slot(target).ok_or(OpError::NotFound)?;
    if (location.workspace_index, location.tab_index) != (ws_t, tab_t) {
        return Err(OpError::Invalid);
    }
    let tab = &s.state.workspaces[ws_t].tabs[tab_t];
    if tab
        .zoom_covering(location.slot)
        .or(tab.zoom_covering(target))
        .is_some()
    {
        return Err(OpError::Zoomed);
    }
    let source_count = s
        .state
        .slot(location.slot)
        .map_or(0, |slot| slot.panes.len());
    let target_slot = s.state.slot(target).ok_or(OpError::NotFound)?;
    match split {
        None => {
            if location.slot == target {
                return Err(OpError::Invalid);
            }
            if target_slot.panes.len() >= PANE_TAB_CAP {
                return Err(OpError::SurfaceLimit);
            }
        }
        Some(_) => {
            if location.slot == target && source_count <= 1 {
                return Err(OpError::Invalid);
            }
            if tab.slot_count() >= MAX_PANES && source_count > 1 {
                return Err(OpError::PaneLimit);
            }
        }
    }
    let moved = take_pane(
        &mut s.state.workspaces[ws_t].tabs[tab_t],
        location.slot,
        location.index,
    )?;
    match split {
        None => {
            edit_slot(&mut s.state, target, |group| group.push(moved))?;
            s.focus(Some(target));
        }
        Some((direction, edge, new_slot)) => {
            consume(s, new_slot.0)?;
            let added = Group::alone(Pane {
                slot: new_slot,
                ..moved
            });
            let Scratch { state, counter, .. } = s;
            let tab = &mut state.workspaces[ws_t].tabs[tab_t];
            split_with(tab, target, direction, edge, added, counter)?;
            s.focus(Some(new_slot));
        }
    }
    Ok(())
}

fn take_pane(tab: &mut Tab, slot: SlotId, index: usize) -> Result<Pane, OpError> {
    let held = tab.slot(slot).ok_or(OpError::NotFound)?.panes.len();
    if held > 1 {
        return tab
            .edit_slot(slot, |group| group.take(index))
            .ok_or(OpError::NotFound);
    }
    lift_slot(tab, slot, Reflow::ShareSpace)?
        .slot
        .panes
        .pop()
        .ok_or(OpError::NotFound)
}

fn rehome<'a>(s: &mut Scratch, panes: impl IntoIterator<Item = &'a Pane>, workspace: WorkspaceId) {
    for session in panes.into_iter().filter_map(pane_session) {
        s.effects.push(Effect::Rehome { session, workspace });
    }
}

fn move_pane_to_new_tab(
    s: &mut Scratch,
    pane: SlotId,
    workspace: WorkspaceId,
    tab_id: TabId,
    index: Option<usize>,
) -> Result<(), OpError> {
    let mut index = index;
    let (src_ws, src_tab) = s.state.find_slot(pane).ok_or(OpError::NotFound)?;
    let dest_ws = s
        .state
        .workspace_index(workspace)
        .ok_or(OpError::NotFound)?;
    let source_panes = s.state.workspaces[src_ws].tabs[src_tab].slot_count();
    if source_panes <= 1 && src_ws == dest_ws {
        return Err(OpError::Invalid);
    }
    if !s.state.workspaces[dest_ws].is_empty_shell()
        && s.state.workspaces[dest_ws].tabs.len() >= MAX_TABS_PER_WORKSPACE
    {
        return Err(OpError::TabLimit);
    }
    consume(s, tab_id.0)?;
    let source = &mut s.state.workspaces[src_ws].tabs[src_tab];
    source.zoomed = None;
    let moved = lift_slot(source, pane, Reflow::ShareSpace)?.slot;
    source.focused = source.first_shown_slot();
    if source.holds_no_pane() {
        let ws = &mut s.state.workspaces[src_ws];
        ws.tabs.remove(src_tab);
        settle_active_tab(ws, src_tab);
        keep_a_tab(ws, &s.counter);
        if src_ws == dest_ws {
            index = index.map(|index| if src_tab < index { index - 1 } else { index });
        }
    }
    let target = s.state.workspaces[dest_ws].id;
    rehome(s, &moved.panes, target);
    let tab = Tab {
        focused: Some(moved.id),
        root: Some(moved.into_node()),
        ..empty_tab(tab_id)
    };
    place_tab(&mut s.state.workspaces[dest_ws], tab)?;
    if let Some(index) = index {
        let dest = &mut s.state.workspaces[dest_ws];
        let last = dest.tabs.len().saturating_sub(1);
        reorder_in(dest, last, index.min(last));
    }
    if shown_index(&s.state) != Some(dest_ws) {
        point_at(&mut s.state, dest_ws);
    }
    s.focus_first_of_shown();
    Ok(())
}

fn move_tab(
    s: &mut Scratch,
    tab: TabId,
    workspace: WorkspaceId,
    index: Option<usize>,
) -> Result<(), OpError> {
    let (src_ws, src_tab) = s.state.find_tab(tab).ok_or(OpError::NotFound)?;
    let dest_ws = s
        .state
        .workspace_index(workspace)
        .ok_or(OpError::NotFound)?;
    if src_ws == dest_ws {
        return Err(OpError::Invalid);
    }
    let dest = &s.state.workspaces[dest_ws];
    if !dest.is_empty_shell() && dest.tabs.len() >= MAX_TABS_PER_WORKSPACE {
        return Err(OpError::TabLimit);
    }
    let ws = &mut s.state.workspaces[src_ws];
    let moved = ws.tabs.remove(src_tab);
    settle_active_tab(ws, src_tab);
    keep_a_tab(ws, &s.counter);
    let target = s.state.workspaces[dest_ws].id;
    rehome(s, moved.panes(), target);
    let dest = &mut s.state.workspaces[dest_ws];
    place_tab(dest, moved)?;
    if let Some(index) = index {
        let last = dest.tabs.len() - 1;
        reorder_in(dest, last, index.min(last));
    }
    point_at(&mut s.state, dest_ws);
    s.focus_first_of_shown();
    Ok(())
}

fn reorder_in(ws: &mut Workspace, from: usize, to: usize) -> bool {
    if from >= ws.tabs.len() || to > ws.tabs.len() || from == to {
        return false;
    }
    let active_id = ws.tabs[ws.active_tab.min(ws.tabs.len() - 1)].id;
    let tab = ws.tabs.remove(from);
    let at = to.min(ws.tabs.len());
    ws.tabs.insert(at, tab);
    if let Some(idx) = ws.tabs.iter().position(|tab| tab.id == active_id) {
        ws.active_tab = idx;
    }
    true
}

fn reorder_tab(s: &mut Scratch, tab: TabId, to: usize) -> Result<(), OpError> {
    let (ws, from) = s.state.find_tab(tab).ok_or(OpError::NotFound)?;
    reorder_in(&mut s.state.workspaces[ws], from, to);
    Ok(())
}

fn reorder_workspace(s: &mut Scratch, workspace: WorkspaceId, to: usize) -> Result<(), OpError> {
    let from = s
        .state
        .workspace_index(workspace)
        .ok_or(OpError::NotFound)?;
    let workspaces = &mut s.state.workspaces;
    let space = workspaces[from].space.clone();
    let mut naive: Vec<usize> = (0..workspaces.len()).collect();
    let moved = naive.remove(from);
    naive.insert(to.min(naive.len()), moved);
    let mut members = naive
        .into_iter()
        .filter(|&idx| workspaces[idx].space == space);
    let order: Vec<usize> = (0..workspaces.len())
        .map(|idx| {
            if workspaces[idx].space == space {
                members.next().unwrap_or(idx)
            } else {
                idx
            }
        })
        .collect();
    if order.iter().enumerate().all(|(slot, &idx)| slot == idx) {
        return Ok(());
    }
    let shown = workspaces.get(s.state.active_workspace).map(|ws| ws.id);
    let mut slots: Vec<Option<Workspace>> =
        std::mem::take(workspaces).into_iter().map(Some).collect();
    *workspaces = order
        .into_iter()
        .filter_map(|idx| slots[idx].take())
        .collect();
    if let Some(id) = shown {
        s.state.active_workspace = s.state.workspace_index(id).unwrap_or(0);
    }
    Ok(())
}

fn set_ratios(s: &mut Scratch, split: SplitId, ratios: Vec<f32>) -> Result<(), OpError> {
    let target = s
        .state
        .workspaces
        .iter_mut()
        .flat_map(|ws| ws.tabs.iter_mut())
        .flat_map(Tab::roots_mut)
        .find_map(|root| root.split_mut(split))
        .ok_or(OpError::NotFound)?;
    if ratios.len() != target.children.len() {
        return Err(OpError::Invalid);
    }
    for (child, ratio) in target
        .children
        .iter_mut()
        .zip(tree::floored_ratios(&ratios))
    {
        child.ratio = ratio;
    }
    Ok(())
}

fn apply_preset(s: &mut Scratch, tab: TabId, preset: Preset) -> Result<(), OpError> {
    let Scratch { state, counter, .. } = s;
    let tab = tab_mut(state, tab)?;
    let focused = tab.focused;
    tab.zoomed = None;
    let Some(root) = tab.root.take() else {
        return Ok(());
    };
    if root.leaf_count() <= 1 {
        tab.root = Some(root);
        return Ok(());
    }
    let mut slots = root.into_slots();
    let mut alloc = next_split(counter);
    let rebuilt = match preset {
        Preset::EvenHorizontal => tree::equal_split(alloc(), Direction::Vertical, slots),
        Preset::EvenVertical => tree::equal_split(alloc(), Direction::Horizontal, slots),
        Preset::Tiled => tree::tiled(slots, &mut alloc),
        Preset::MainVertical => {
            let main_idx = focused
                .and_then(|focused| slots.iter().position(|slot| slot.id == focused))
                .unwrap_or(0);
            let main = slots.remove(main_idx);
            Some(tree::main_vertical(main, slots, &mut alloc))
        }
    };
    let focus = match preset {
        Preset::MainVertical => rebuilt
            .as_ref()
            .and_then(Node::first_slot)
            .map(|slot| slot.id),
        _ => rebuilt.as_ref().and_then(first_placed),
    };
    tab.root = rebuilt;
    drop(alloc);
    s.focus(focus);
    Ok(())
}

fn set_zoom(s: &mut Scratch, tab: TabId, pane: Option<SlotId>) -> Result<(), OpError> {
    let tab = tab_mut(&mut s.state, tab)?;
    match pane {
        None => {
            let zoomed = tab.floating_zoomed.take().or_else(|| tab.zoomed.take());
            s.focus(zoomed);
        }
        Some(pane) if tab.layer_of(pane).is_some() => {
            tab.floating_zoomed = Some(pane);
            s.focus(Some(pane));
        }
        Some(pane) => {
            let root = tab.root.as_ref().ok_or(OpError::NotFound)?;
            if !root.contains(pane) {
                return Err(OpError::NotFound);
            }
            if root.leaf_count() <= 1 {
                return Err(OpError::Invalid);
            }
            tab.zoomed = Some(pane);
            s.focus(Some(pane));
        }
    }
    Ok(())
}

fn float_pane(s: &mut Scratch, pane: SlotId, bounds: Bounds) -> Result<(), OpError> {
    if !bounds.fits_the_tab() {
        return Err(OpError::Invalid);
    }
    let Scratch { state, counter, .. } = s;
    let tab = tab_of_slot(state, pane)?;
    if tab.layer_of(pane).is_some() {
        return Err(OpError::Invalid);
    }
    let lifted = lift_slot(tab, pane, Reflow::GiveSpaceToNeighbor)?;
    tab.floating.push(Layer {
        id: LayerId(counter.allocate()),
        root: lifted.slot.into_node(),
        bounds,
        minimized: false,
    });
    s.focus(Some(pane));
    Ok(())
}

fn open_floating(
    s: &mut Scratch,
    tab: TabId,
    new: NewPane,
    bounds: Bounds,
    focus: bool,
) -> Result<(), OpError> {
    if !bounds.fits_the_tab() {
        return Err(OpError::Invalid);
    }
    if tab_mut(&mut s.state, tab)?.slot_count() >= MAX_PANES {
        return Err(OpError::PaneLimit);
    }
    let pane = build_pane(s, new)?;
    let id = pane.id;
    let layer = LayerId(s.counter.allocate());
    let tab = tab_mut(&mut s.state, tab)?;
    let first = tab.holds_no_pane();
    tab.floating.push(Layer {
        id: layer,
        root: pane.into_node(),
        bounds,
        minimized: false,
    });
    if focus || first {
        s.focus(Some(id));
    }
    Ok(())
}

fn dock_pane(s: &mut Scratch, pane: SlotId) -> Result<(), OpError> {
    let tab = tab_of_slot(&mut s.state, pane)?;
    if tab.root.is_some() || tab.layer_of(pane).is_none() {
        return Err(OpError::Invalid);
    }
    let lifted = lift_slot(tab, pane, Reflow::GiveSpaceToNeighbor)?;
    tab.root = Some(lifted.slot.into_node());
    s.focus(Some(pane));
    Ok(())
}

fn floating_layer(state: &mut State, layer: LayerId) -> Result<(&mut Tab, usize), OpError> {
    state
        .workspaces
        .iter_mut()
        .flat_map(|ws| &mut ws.tabs)
        .find_map(|tab| {
            let index = tab.floating.iter().position(|held| held.id == layer)?;
            Some((tab, index))
        })
        .ok_or(OpError::NotFound)
}

fn place_layer(s: &mut Scratch, layer: LayerId, bounds: Bounds) -> Result<(), OpError> {
    if !bounds.fits_the_tab() {
        return Err(OpError::Invalid);
    }
    let (tab, index) = floating_layer(&mut s.state, layer)?;
    tab.floating[index].bounds = bounds;
    Ok(())
}

fn raise_layer(s: &mut Scratch, layer: LayerId) -> Result<(), OpError> {
    let (tab, index) = floating_layer(&mut s.state, layer)?;
    let raised = tab.floating.remove(index);
    tab.floating.push(raised);
    Ok(())
}

fn minimize_layer(s: &mut Scratch, layer: LayerId) -> Result<(), OpError> {
    let (tab, index) = floating_layer(&mut s.state, layer)?;
    let another_shows = tab
        .floating
        .iter()
        .enumerate()
        .any(|(at, held)| at != index && !held.minimized);
    if tab.root.is_none() && !another_shows {
        return Err(OpError::Invalid);
    }
    tab.floating[index].minimized = true;
    if tab.floating_zoomed.is_some_and(|zoomed| !tab.shows(zoomed)) {
        tab.floating_zoomed = None;
    }
    if tab.focused.is_some_and(|focused| !tab.shows(focused)) {
        let next = tab
            .last_focused_among(|_| true)
            .or_else(|| tab.first_shown_slot());
        s.focus(next);
    }
    Ok(())
}

fn show_layer(s: &mut Scratch, layer: LayerId, focus: bool) -> Result<(), OpError> {
    let (tab, index) = floating_layer(&mut s.state, layer)?;
    tab.floating[index].minimized = false;
    if !focus {
        return Ok(());
    }
    let shown = tab.floating.remove(index);
    let first = first_placed(&shown.root);
    tab.floating.push(shown);
    let last = tab.last_focused_among(|pane| {
        tab.layer(layer)
            .is_some_and(|layer| layer.root.contains(pane))
    });
    s.focus(last.or(first));
    Ok(())
}

fn close_layer(s: &mut Scratch, layer: LayerId, keep_undo: bool) -> Result<(), OpError> {
    let (tab, index) = floating_layer(&mut s.state, layer)?;
    for pane in tab.floating[index].root.slot_ids() {
        close_pane(s, pane, keep_undo)?;
    }
    Ok(())
}

fn restore_layout(s: &mut Scratch, tab: TabId, layout: NewNode) -> Result<(), OpError> {
    let needed = new_node_leaves(&layout);
    if needed == 0 {
        return Err(OpError::Invalid);
    }
    if needed > MAX_PANES {
        return Err(OpError::PaneLimit);
    }
    let current = tab_mut(&mut s.state, tab)?;
    current.zoomed = None;
    let focused = current.focused;
    let existing: Vec<Group> = current
        .root
        .take()
        .map(Node::into_slots)
        .unwrap_or_default();
    let mut reused = existing.into_iter();
    let mut kept: Vec<Group> = reused.by_ref().take(needed).collect();
    let surplus: Vec<Group> = reused.collect();
    kept.reverse();
    let root = place_layout(s, layout, &mut kept)?;
    for slot in &surplus {
        stop_all(s, sessions_of(slot));
    }
    let current = tab_mut(&mut s.state, tab)?;
    current.root = Some(root);
    current.focused = focused.filter(|focused| current.contains(*focused));
    Ok(())
}

fn place_layout(s: &mut Scratch, layout: NewNode, reuse: &mut Vec<Group>) -> Result<Node, OpError> {
    match layout {
        NewNode::Pane(fresh) => match reuse.pop() {
            Some(held) => {
                s.reserved.remove(&fresh.id.0);
                for surface in &fresh.surfaces {
                    s.reserved.remove(&surface.id.0);
                }
                Ok(held.into_node())
            }
            None => build_pane(s, fresh).map(Group::into_node),
        },
        NewNode::Split {
            direction,
            ratios,
            children,
        } => {
            if children.len() < 2 || ratios.len() != children.len() {
                return Err(OpError::Invalid);
            }
            let mut built = Vec::with_capacity(children.len());
            for (child, ratio) in children.into_iter().zip(ratios) {
                built.push(Child {
                    node: place_layout(s, child, reuse)?,
                    ratio,
                });
            }
            Ok(Node::Split(Split {
                id: SplitId(s.counter.allocate()),
                direction,
                children: built,
            }))
        }
    }
}

fn launch_template(
    s: &mut Scratch,
    workspace: WorkspaceId,
    root: NewNode,
    focus: Option<SlotId>,
    cwd: Option<String>,
) -> Result<(), OpError> {
    let idx = s
        .state
        .workspace_index(workspace)
        .ok_or(OpError::NotFound)?;
    let ws = &s.state.workspaces[idx];
    if ws.active_tab().is_some_and(Tab::is_zoomed) {
        return Err(OpError::Zoomed);
    }
    if new_node_leaves(&root) > MAX_PANES {
        return Err(OpError::PaneLimit);
    }
    let root = build_node(s, root)?;
    let focus = focus
        .filter(|focus| root.contains(*focus))
        .or_else(|| first_placed(&root));
    let ws = &s.state.workspaces[idx];
    let active = ws.active_tab.min(ws.tabs.len().saturating_sub(1));
    let replaced = ws
        .tabs
        .get(active)
        .filter(|tab| !tab.holds_no_pane())
        .map(|tab| tab.id);
    let fresh = (replaced.is_some() || ws.tabs.is_empty()).then(|| TabId(s.counter.allocate()));
    let ws = &mut s.state.workspaces[idx];
    if let Some(cwd) = cwd {
        ws.cwd = cwd;
    }
    match (replaced, fresh) {
        (Some(replaced), Some(fresh)) => {
            let old = &ws.tabs[active];
            let mut tab = empty_tab(fresh);
            tab.name.clone_from(&old.name);
            tab.worktree.clone_from(&old.worktree);
            tab.root = Some(root);
            ws.tabs.insert(active, tab);
            ws.active_tab = active;
            close_tab(s, replaced, true)?;
        }
        (None, Some(fresh)) => {
            let mut tab = empty_tab(fresh);
            tab.root = Some(root);
            ws.tabs.push(tab);
            ws.active_tab = ws.tabs.len() - 1;
        }
        _ => {
            let tab = &mut ws.tabs[active];
            tab.focused = None;
            tab.root = Some(root);
            tab.zoomed = None;
        }
    }
    if shown_index(&s.state) != Some(idx) {
        point_at(&mut s.state, idx);
    }
    s.focus(focus);
    Ok(())
}

fn undo_close(s: &mut Scratch, tab: Option<TabId>) -> Result<(), OpError> {
    for session in s.undo.expire(s.now_ms) {
        s.effects.push(Effect::Stop { session });
    }
    loop {
        let record = match tab {
            Some(tab) => s.undo.take_tab(tab),
            None => s.undo.pop(),
        }
        .ok_or(OpError::NotFound)?;
        let came_back = match record {
            ClosedRecord::Pane(record) => undo_pane(s, record)?,
            ClosedRecord::Tab(record) => undo_tab(s, record)?,
        };
        if came_back {
            return Ok(());
        }
        if tab.is_some() {
            return Err(OpError::NotFound);
        }
    }
}

fn shown_sessions(state: &State) -> HashSet<SessionId> {
    state
        .workspaces
        .iter()
        .flat_map(Workspace::panes)
        .filter_map(pane_session)
        .collect()
}

fn give_up(s: &mut Scratch, panes: &[Pane]) {
    for session in panes.iter().filter_map(pane_session) {
        if s.undo.release(&session) {
            s.effects.push(Effect::Stop { session });
        }
    }
}

fn reopen_pane(s: &mut Scratch, shown: &HashSet<SessionId>, pane: Pane) -> Option<Pane> {
    if !pane.surface.is_terminal() {
        return Some(pane);
    }
    let session =
        pane_session(&pane).filter(|session| s.undo.holds(session) && !shown.contains(session))?;
    s.undo.release(&session);
    s.effects.push(Effect::Reattach {
        surface: pane.surface.id,
        session,
    });
    Some(pane)
}

fn undo_pane(s: &mut Scratch, record: ClosedPane) -> Result<bool, OpError> {
    let Some(ws_idx) = s.state.workspace_index(record.workspace) else {
        give_up(s, std::slice::from_ref(&record.pane));
        return Ok(false);
    };
    let ws = &s.state.workspaces[ws_idx];
    let place = ws
        .tab_index(record.tab)
        .filter(|idx| ws.tabs[*idx].worktree == record.worktree);
    if let Some(tab_idx) = place
        && ws.tabs[tab_idx].slot_count() >= MAX_PANES
    {
        return Err(OpError::PaneLimit);
    }
    let shown = shown_sessions(&s.state);
    let Some(pane) = reopen_pane(s, &shown, record.pane) else {
        return Ok(false);
    };
    let restored = pane.slot;
    let pane = Group::alone(pane);
    match place {
        Some(tab_idx) => {
            s.state.workspaces[ws_idx].active_tab = tab_idx;
            point_at(&mut s.state, ws_idx);
            let Scratch { state, counter, .. } = s;
            let tab = &mut state.workspaces[ws_idx].tabs[tab_idx];
            let mut alloc = next_split(counter);
            if let Some((id, bounds)) = record.layer {
                tab.floating_zoomed = None;
                match tab.floating.iter_mut().find(|layer| layer.id == id) {
                    Some(layer) => {
                        layer.minimized = false;
                        layer
                            .root
                            .split_first_leaf(Direction::Horizontal, pane, &mut alloc);
                    }
                    None => tab.floating.push(Layer {
                        id,
                        root: pane.into_node(),
                        bounds,
                        minimized: false,
                    }),
                }
                drop(alloc);
                s.focus(Some(restored));
                return Ok(true);
            }
            tab.zoomed = None;
            match tab.root.as_mut() {
                Some(root) => match first_placed(root) {
                    Some(anchor) => {
                        if let Err(pane) =
                            root.split_at_slot(anchor, Direction::Horizontal, pane, &mut alloc)
                        {
                            root.split_first_leaf(Direction::Horizontal, pane, &mut alloc);
                        }
                    }
                    None => root.split_first_leaf(Direction::Horizontal, pane, &mut alloc),
                },
                None => tab.root = Some(pane.into_node()),
            }
        }
        None => {
            let tab = Tab {
                root: Some(pane.into_node()),
                worktree: record.worktree,
                ..empty_tab(TabId(s.counter.allocate()))
            };
            place_tab(&mut s.state.workspaces[ws_idx], tab)?;
            point_at(&mut s.state, ws_idx);
        }
    }
    s.focus(Some(restored));
    Ok(true)
}

fn undo_tab(s: &mut Scratch, record: ClosedTab) -> Result<bool, OpError> {
    let ClosedTab {
        workspace,
        tab,
        index,
        name,
        worktree,
        layout,
        floating,
        panes,
        removed_workspace,
    } = record;
    let exists = s.state.workspace_index(workspace);
    if exists.is_none() && removed_workspace.is_none() {
        give_up(s, &panes);
        return Ok(false);
    }
    let shown = shown_sessions(&s.state);
    let mut panes: Vec<Option<Pane>> = panes
        .into_iter()
        .map(|pane| reopen_pane(s, &shown, pane))
        .collect();
    if panes.iter().all(Option::is_none) {
        return Ok(false);
    }
    let ws_idx = match (exists, removed_workspace) {
        (Some(idx), _) => idx,
        (None, Some(shell)) => {
            let idx = shell.index.min(s.state.workspaces.len());
            s.state.workspaces.insert(
                idx,
                Workspace {
                    id: workspace,
                    title: shell.title,
                    cwd: shell.cwd,
                    space: shell.space,
                    tabs: Vec::new(),
                    active_tab: 0,
                    extras: shell.extras,
                },
            );
            if s.state.active_workspace >= idx && s.state.workspaces.len() > 1 {
                s.state.active_workspace += 1;
            }
            idx
        }
        (None, None) => return Ok(false),
    };
    if s.state.workspaces[ws_idx].tabs.len() >= MAX_TABS_PER_WORKSPACE {
        return Err(OpError::TabLimit);
    }
    panes.reverse();
    let root = layout.and_then(|layout| rebuild_from_layout(s, &layout, &mut panes));
    let floating = floating
        .into_iter()
        .filter_map(|layer| {
            Some(Layer {
                id: layer.id,
                root: rebuild_from_layout(s, &layer.layout, &mut panes)?,
                bounds: layer.bounds,
                minimized: layer.minimized,
            })
        })
        .collect();
    let mut tab = Tab {
        name,
        root,
        floating,
        worktree,
        ..empty_tab(tab)
    };
    if tab.holds_no_pane() {
        return Err(OpError::Invalid);
    }
    tab.show_a_layer_when_nothing_is_tiled();
    let ws = &mut s.state.workspaces[ws_idx];
    place_tab(ws, tab)?;
    let last = ws.tabs.len() - 1;
    reorder_in(ws, last, index.min(last));
    if shown_index(&s.state) != Some(ws_idx) {
        point_at(&mut s.state, ws_idx);
    }
    s.focus_first_of_shown();
    Ok(true)
}

fn rebuild_from_layout(
    s: &mut Scratch,
    layout: &LayoutNode,
    panes: &mut Vec<Option<Pane>>,
) -> Option<Node> {
    match layout {
        LayoutNode::Pane { .. } => panes.pop().flatten().map(Node::Pane),
        LayoutNode::Split {
            direction,
            children,
            ..
        } => {
            let resolved = layout.resolved_ratios();
            let count = children.len().max(1);
            let mut kept: Vec<Child> = Vec::new();
            for (i, child) in children.iter().enumerate() {
                if let Some(node) = rebuild_from_layout(s, child, panes) {
                    kept.push(Child {
                        ratio: resolved.get(i).copied().unwrap_or(1.0 / count as f64) as f32,
                        node,
                    });
                }
            }
            if kept.len() < 2 {
                return kept.pop().map(|child| child.node);
            }
            let total: f32 = kept.iter().map(|child| child.ratio).sum();
            if total > 0.0 {
                for child in &mut kept {
                    child.ratio /= total;
                }
            }
            Some(Node::Split(Split {
                id: SplitId(s.counter.allocate()),
                direction: Direction::from_layout_str(direction),
                children: kept,
            }))
        }
    }
}
