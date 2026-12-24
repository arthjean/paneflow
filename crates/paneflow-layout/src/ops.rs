use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};

use paneflow_config::schema::{
    ButtonCommand, DOCUMENT_SURFACE, LayoutNode, ManagedWorktreeDef, SessionId, SpaceId,
    SurfaceDefinition,
};

use crate::detached::{self, Place};
use crate::ids::{IdSource, LayerId, PaneId, SlotId, SplitId, SurfaceId, TabId, WorkspaceId};
use crate::model::{
    Bounds, Child, Direction, Group, Layer, MAX_PANE_SURFACES, MAX_PANES, MAX_TABS_PER_WORKSPACE,
    Node, Pane, Slot, Split, State, Surface, Tab, TabExtras, Workspace, WorkspaceExtras,
};
use crate::session::{empty_tab, export_node};
use crate::tree;
use crate::undo::{
    CLOSED_SESSION_GRACE_MS, ClosedLayer, ClosedPane, ClosedRecord, ClosedTab, ClosedWorkspace,
    GroupedAt, UndoHistory,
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

impl From<NewPane> for NewNode {
    fn from(pane: NewPane) -> Self {
        Self::Pane(pane)
    }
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
        #[serde(deserialize_with = "pane_or_split")]
        pane: NewNode,
        focus: bool,
        #[serde(default)]
        ratio: Option<f32>,
    },
    AddSurface {
        pane: SlotId,
        surface: Box<NewSurface>,
    },
    CreateDetached {
        workspace: WorkspaceId,
        surface: Box<NewSurface>,
    },
    DetachSurface {
        surface: SurfaceId,
    },
    PlaceSurface {
        surface: SurfaceId,
        place: Place,
        focus: bool,
    },
    SelectSurface {
        surface: SurfaceId,
    },
    OpenTab {
        workspace: WorkspaceId,
        tab: NewTab,
        fill_empty_active: bool,
        #[serde(default = "taken")]
        focus: bool,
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
        #[serde(default)]
        ratio: Option<f32>,
    },
    ReorderPane {
        pane: SlotId,
        to: usize,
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
        #[serde(default)]
        to: Option<usize>,
        #[serde(default)]
        before: Option<WorkspaceId>,
    },
    ResizePane {
        before: SlotId,
        after: SlotId,
        direction: Direction,
        ratio: f32,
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
    ZoomPane {
        #[serde(default)]
        pane: Option<SlotId>,
        #[serde(default)]
        tab: Option<TabId>,
        #[serde(default)]
        zoom: Option<bool>,
    },
    FloatPane {
        pane: SlotId,
        bounds: Bounds,
    },
    OpenFloating {
        #[serde(default)]
        tab: Option<TabId>,
        #[serde(deserialize_with = "pane_or_split")]
        pane: NewNode,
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
        #[serde(default)]
        above: Option<LayerId>,
    },
    LowerLayer {
        layer: LayerId,
        #[serde(default)]
        below: Option<LayerId>,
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

fn taken() -> bool {
    true
}

#[derive(Deserialize)]
struct NodeFields {
    kind: Option<String>,
    id: Option<SlotId>,
    surfaces: Option<Vec<NewSurface>>,
    active: Option<usize>,
    direction: Option<Direction>,
    ratios: Option<Vec<f32>>,
    children: Option<Vec<NewNode>>,
}

fn pane_or_split<'de, D: serde::Deserializer<'de>>(from: D) -> Result<NewNode, D::Error> {
    use serde::de::Error;

    fn given<T, E: Error>(field: Option<T>, name: &'static str) -> Result<T, E> {
        field.ok_or_else(|| E::missing_field(name))
    }

    let fields = NodeFields::deserialize(from)?;
    match fields.kind.as_deref() {
        None | Some("pane") => Ok(NewNode::Pane(NewPane {
            id: given(fields.id, "id")?,
            surfaces: given(fields.surfaces, "surfaces")?,
            active: given(fields.active, "active")?,
        })),
        Some("split") => Ok(NewNode::Split {
            direction: given(fields.direction, "direction")?,
            ratios: given(fields.ratios, "ratios")?,
            children: given(fields.children, "children")?,
        }),
        Some(other) => Err(D::Error::unknown_variant(other, &["pane", "split"])),
    }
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
                node_ids(pane, &mut ids);
            }
            Self::AddSurface { surface, .. } | Self::CreateDetached { surface, .. } => {
                ids.push(surface.id.0);
            }
            Self::PlaceSurface { place, .. } => ids.extend(place.new_ids()),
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
            Self::CreateDetached { .. } => "create_detached",
            Self::DetachSurface { .. } => "detach_surface",
            Self::PlaceSurface { .. } => "place_surface",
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
            Self::ReorderPane { .. } => "reorder_pane",
            Self::MoveSurface { .. } => "move_surface",
            Self::MovePaneToNewTab { .. } => "move_pane_to_new_tab",
            Self::MoveTab { .. } => "move_tab",
            Self::ReorderTab { .. } => "reorder_tab",
            Self::ReorderWorkspace { .. } => "reorder_workspace",
            Self::SetRatios { .. } => "set_ratios",
            Self::ResizePane { .. } => "resize_pane",
            Self::Equalize { .. } => "equalize",
            Self::ApplyPreset { .. } => "apply_preset",
            Self::SetZoom { .. } => "set_zoom",
            Self::ZoomPane { .. } => "zoom_pane",
            Self::FloatPane { .. } => "float_pane",
            Self::OpenFloating { .. } => "open_floating",
            Self::DockPane { .. } => "dock_pane",
            Self::PlaceLayer { .. } => "place_layer",
            Self::RaiseLayer { .. } => "raise_layer",
            Self::LowerLayer { .. } => "lower_layer",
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
    pub(crate) zoom: Option<(SlotId, bool)>,
    pub(crate) now_ms: u64,
}

impl Scratch {
    pub(crate) fn focus(&mut self, pane: Option<SlotId>) {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Named {
    Place(SlotId),
    Grouped { slot: SlotId, index: usize },
}

impl Named {
    fn slot(self) -> SlotId {
        match self {
            Self::Place(slot) | Self::Grouped { slot, .. } => slot,
        }
    }

    fn is_grouped(self) -> bool {
        matches!(self, Self::Grouped { .. })
    }
}

fn named(state: &State, id: SlotId) -> Named {
    if state.find_slot(id).is_some() {
        return Named::Place(id);
    }
    let pane = PaneId(id.0);
    match state.slot_of_pane(pane) {
        Some(slot) if slot.panes.len() > 1 => Named::Grouped {
            slot: slot.id,
            index: slot.pane_index(pane).unwrap_or(0),
        },
        Some(slot) => Named::Place(slot.id),
        None => Named::Place(id),
    }
}

fn address_slots(state: &State, op: &mut Op) {
    let places: Vec<&mut SlotId> = match op {
        Op::Split { target, .. } | Op::MoveSurface { target, .. } | Op::MovePane { target, .. } => {
            vec![target]
        }
        Op::AddSurface { pane, .. } | Op::FocusPane { pane } => vec![pane],
        Op::ResizePane { before, after, .. } => vec![before, after],
        Op::SetZoom { pane, .. } => pane.iter_mut().collect(),
        Op::PlaceSurface { place, .. } => place.target_mut().into_iter().collect(),
        _ => Vec::new(),
    };
    for place in places {
        *place = named(state, *place).slot();
    }
}

fn bring_forward(s: &mut Scratch, pane: SlotId) -> Result<(), OpError> {
    match named(&s.state, pane) {
        Named::Grouped { slot, index } => {
            edit_slot(&mut s.state, slot, |group| group.active = index)
        }
        Named::Place(_) => Ok(()),
    }
}

pub(crate) fn run(s: &mut Scratch, mut op: Op) -> Result<(), OpError> {
    if let Op::FocusPane { pane }
    | Op::SetZoom {
        pane: Some(pane), ..
    } = op
    {
        bring_forward(s, pane)?;
    }
    address_slots(&s.state, &mut op);
    match op {
        Op::Split {
            target,
            direction,
            edge,
            pane,
            focus,
            ratio,
        } => split(s, target, direction, edge, pane, focus, ratio),
        Op::AddSurface { pane, surface } => add_surface(s, pane, *surface),
        Op::CreateDetached { workspace, surface } => detached::create(s, workspace, *surface),
        Op::DetachSurface { surface } => detached::detach(s, surface),
        Op::PlaceSurface {
            surface,
            place,
            focus,
        } => detached::place(s, surface, place, focus),
        Op::SelectSurface { surface } => select_surface(s, surface),
        Op::OpenTab {
            workspace,
            tab,
            fill_empty_active,
            focus,
        } => open_tab(s, workspace, tab, fill_empty_active, focus),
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
            ratio,
        } => move_pane(s, pane, target, direction, edge, ratio),
        Op::ReorderPane { pane, to } => reorder_pane(s, pane, to),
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
        Op::ReorderWorkspace {
            workspace,
            to,
            before,
        } => reorder_workspace(s, workspace, to, before),
        Op::ResizePane {
            before,
            after,
            direction,
            ratio,
        } => resize_pane(s, before, after, direction, ratio),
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
        Op::ZoomPane { pane, tab, zoom } => zoom_pane(s, pane, tab, zoom),
        Op::FloatPane { pane, bounds } => float_pane(s, pane, bounds),
        Op::OpenFloating {
            tab,
            pane,
            bounds,
            focus,
        } => open_floating(s, tab, pane, bounds, focus),
        Op::DockPane { pane } => dock_pane(s, pane),
        Op::PlaceLayer { layer, bounds } => place_layer(s, layer, bounds),
        Op::RaiseLayer { layer, above } => restack(s, layer, above, Edge::After),
        Op::LowerLayer { layer, below } => restack(s, layer, below, Edge::Before),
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

pub(crate) fn workspace_mut(state: &mut State, id: WorkspaceId) -> Result<&mut Workspace, OpError> {
    state
        .workspaces
        .iter_mut()
        .find(|ws| ws.id == id)
        .ok_or(OpError::NotFound)
}

pub(crate) fn tab_mut(state: &mut State, id: TabId) -> Result<&mut Tab, OpError> {
    let (ws, tab) = state.find_tab(id).ok_or(OpError::NotFound)?;
    state.workspaces[ws]
        .tabs
        .get_mut(tab)
        .ok_or(OpError::NotFound)
}

pub(crate) fn tab_of_slot(state: &mut State, pane: SlotId) -> Result<&mut Tab, OpError> {
    let (ws, tab) = state.find_slot(pane).ok_or(OpError::NotFound)?;
    state.workspaces[ws]
        .tabs
        .get_mut(tab)
        .ok_or(OpError::NotFound)
}

fn surface_mut(s: &mut Scratch, id: SurfaceId) -> Result<&mut Surface, OpError> {
    if s.state.is_detached(id) {
        return detached::surface_mut(&mut s.state, id).ok_or(OpError::NotFound);
    }
    let location = s.state.find_surface(id).ok_or(OpError::NotFound)?;
    s.state.workspaces[location.workspace_index].tabs[location.tab_index]
        .roots_mut()
        .flat_map(Node::panes_mut)
        .map(|pane| pane.surface.as_mut())
        .find(|surface| surface.id == id)
        .ok_or(OpError::NotFound)
}

pub(crate) fn edit_slot<T>(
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

pub(crate) fn consume(s: &mut Scratch, id: u64) -> Result<(), OpError> {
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

pub(crate) fn build_surface(s: &mut Scratch, new: NewSurface) -> Result<Surface, OpError> {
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
            let shares = tree::chosen_shares(&ratios).ok_or(OpError::Invalid)?;
            for (child, ratio) in children.into_iter().zip(shares) {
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

pub(crate) fn stop_all(s: &mut Scratch, sessions: Vec<SessionId>) {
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
    new: NewNode,
    focus: bool,
    ratio: Option<f32>,
) -> Result<(), OpError> {
    let share = share_of_before(ratio)?;
    let tab = tab_of_slot(&mut s.state, target)?;
    if tab.zoom_covering(target).is_some() {
        return Err(OpError::Zoomed);
    }
    if tab.slot_count() + new_node_leaves(&new) > MAX_PANES {
        return Err(OpError::PaneLimit);
    }
    let added = build_node(s, new)?;
    let first = first_placed(&added);
    let Scratch { state, counter, .. } = s;
    let tab = tab_of_slot(state, target)?;
    split_with(tab, target, direction, edge, share, added, counter)?;
    if focus {
        s.focus(first);
    }
    Ok(())
}

fn share_of_before(ratio: Option<f32>) -> Result<f32, OpError> {
    match ratio {
        None => Ok(0.5),
        Some(ratio) if ratio > 0.0 && ratio < 1.0 => {
            Ok(ratio.clamp(tree::MIN_RATIO, 1.0 - tree::MIN_RATIO))
        }
        Some(_) => Err(OpError::Invalid),
    }
}

pub(crate) fn check_split_target(tab: &Tab, target: SlotId) -> Result<(), OpError> {
    if tab.zoom_covering(target).is_some() {
        return Err(OpError::Zoomed);
    }
    if tab.slot_count() >= MAX_PANES {
        return Err(OpError::PaneLimit);
    }
    Ok(())
}

pub(crate) fn split_with(
    tab: &mut Tab,
    target: SlotId,
    direction: Direction,
    edge: Edge,
    share: f32,
    added: Node,
    counter: &IdSource,
) -> Result<(), OpError> {
    let cut = tree::Cut {
        direction,
        edge,
        share,
    };
    tab.root_of_mut(target)
        .ok_or(OpError::NotFound)?
        .split_at_slot(target, cut, added, &mut next_split(counter))
        .map_err(|_| OpError::NotFound)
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
    focus: bool,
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
    let shown = ws.active_tab;
    let fills_the_workspace = ws.is_empty_shell();
    place_tab(ws, tab)?;
    if !focus && !fills_the_workspace {
        ws.active_tab = shown;
    }
    Ok(())
}

pub(crate) fn place_tab(ws: &mut Workspace, tab: Tab) -> Result<(), OpError> {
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
        detached: Vec::new(),
    });
    if select {
        let idx = s.state.workspaces.len() - 1;
        point_at(&mut s.state, idx);
    }
    Ok(())
}

fn close_surface(s: &mut Scratch, surface: SurfaceId) -> Result<(), OpError> {
    if let Some(closed) = detached::take(&mut s.state, surface) {
        stop_all(s, closed.session().cloned().into_iter().collect());
        return Ok(());
    }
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
pub(crate) enum Reflow {
    GiveSpaceToNeighbor,
    ShareSpace,
}

pub(crate) struct Lifted {
    pub(crate) slot: Group,
    pub(crate) neighbor: Option<SlotId>,
    layer: Option<(LayerId, Bounds)>,
    pub(crate) was_focused: bool,
}

pub(crate) fn lift_slot(tab: &mut Tab, pane: SlotId, reflow: Reflow) -> Result<Lifted, OpError> {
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
    let pane = match named(&s.state, pane) {
        Named::Grouped { slot, index } => return close_grouped(s, slot, index, keep_undo),
        Named::Place(slot) => slot,
    };
    let (ws_idx, tab_idx) = s.state.find_slot(pane).ok_or(OpError::NotFound)?;
    if s.state.workspaces[ws_idx].tabs[tab_idx].slot_count() == 1 {
        return remove_tab(s, ws_idx, tab_idx, keep_undo);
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
        slot: place,
        neighbor,
        layer,
        was_focused,
    } = lift_slot(tab, pane, reflow)?;
    if keep_undo && layer.is_none() {
        tab.zoomed = None;
    }
    if was_focused || (keep_undo && layer.is_none()) {
        s.focus(neighbor);
    }
    if keep_undo {
        record_close(
            s,
            ClosedRecord::Pane(ClosedPane {
                workspace: ws_id,
                tab: tab_id,
                worktree,
                place,
                grouped: None,
                layer,
            }),
        );
    } else {
        stop_all(s, sessions_of(&place));
    }
    Ok(())
}

fn close_grouped(
    s: &mut Scratch,
    slot: SlotId,
    index: usize,
    keep_undo: bool,
) -> Result<(), OpError> {
    let (ws_idx, tab_idx) = s.state.find_slot(slot).ok_or(OpError::NotFound)?;
    let workspace = s.state.workspaces[ws_idx].id;
    let tab = &mut s.state.workspaces[ws_idx].tabs[tab_idx];
    let (removed, active) = tab
        .edit_slot(slot, |group| {
            let active = group.active == index;
            (group.take(index), active)
        })
        .ok_or(OpError::NotFound)?;
    if !keep_undo {
        stop_all(s, pane_session(&removed).into_iter().collect());
        return Ok(());
    }
    let record = ClosedRecord::Pane(ClosedPane {
        workspace,
        tab: tab.id,
        worktree: tab.worktree.clone(),
        place: Group::alone(removed),
        grouped: Some(GroupedAt { index, active }),
        layer: tab.layer_of(slot).map(|layer| (layer.id, layer.bounds)),
    });
    record_close(s, record);
    Ok(())
}

fn record_close(s: &mut Scratch, record: ClosedRecord) {
    let held = record.sessions();
    let superseded: HashSet<SessionId> = held.iter().cloned().collect();
    s.undo.superseded_by(&superseded);
    let evicted = s.undo.push(record);
    for session in evicted {
        s.effects.push(Effect::Stop { session });
    }
    let until_ms = s.now_ms.saturating_add(CLOSED_SESSION_GRACE_MS);
    for session in held {
        s.undo.hold(session.clone(), until_ms);
        s.effects.push(Effect::Hold { session, until_ms });
    }
}

fn close_tab(s: &mut Scratch, tab: TabId, keep_sessions: bool) -> Result<(), OpError> {
    let (ws_idx, tab_idx) = s.state.find_tab(tab).ok_or(OpError::NotFound)?;
    remove_tab(s, ws_idx, tab_idx, keep_sessions)
}

pub(crate) fn remove_tab(
    s: &mut Scratch,
    ws_idx: usize,
    tab_idx: usize,
    keep_undo: bool,
) -> Result<(), OpError> {
    let shown = shown_index(&s.state) == Some(ws_idx);
    let ws = &mut s.state.workspaces[ws_idx];
    let ws_id = ws.id;
    let removed = ws.tabs.remove(tab_idx);
    if !ws.detached.is_empty() {
        keep_a_tab(ws, &s.counter);
    }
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
    let places: Vec<Group> = removed
        .slots()
        .map(|slot| Group {
            id: slot.id,
            panes: slot.panes.to_vec(),
            active: slot.active,
        })
        .collect();
    if !keep_undo {
        stop_all(s, places.iter().flat_map(sessions_of).collect());
        return Ok(());
    }
    record_close(
        s,
        ClosedRecord::Tab(ClosedTab {
            workspace: ws_id,
            tab: removed.id,
            index: tab_idx,
            name: removed.name.clone(),
            worktree: removed.worktree.clone(),
            layout,
            floating,
            places,
            removed_workspace: removed_workspace.map(Box::new),
        }),
    );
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
    let sessions: Vec<SessionId> = removed
        .surfaces()
        .filter_map(|surface| surface.session().cloned())
        .collect();
    stop_all(s, sessions);
    for record in s.undo.take_workspace(workspace) {
        give_up(s, record.places());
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

type Spot = (SlotId, Option<usize>);

fn swap_panes(s: &mut Scratch, a: SlotId, b: SlotId) -> Result<(), OpError> {
    let (first, second) = (named(&s.state, a), named(&s.state, b));
    let at_a = s.state.find_slot(first.slot()).ok_or(OpError::NotFound)?;
    let at_b = s.state.find_slot(second.slot()).ok_or(OpError::NotFound)?;
    if first == second {
        return Err(OpError::Invalid);
    }
    let covered = |(ws, tab): (usize, usize), slot| {
        let tab: &Tab = &s.state.workspaces[ws].tabs[tab];
        tab.zoom_covering(slot).is_some()
    };
    if covered(at_a, first.slot()) || covered(at_b, second.slot()) {
        return Err(OpError::Zoomed);
    }
    let (a_in_use, b_in_use) = (
        in_use(&s.state, at_a, first),
        in_use(&s.state, at_b, second),
    );
    if at_a.0 != at_b.0 {
        let (home_a, home_b) = (s.state.workspaces[at_a.0].id, s.state.workspaces[at_b.0].id);
        let (from_a, from_b) = (
            sessions_named(&s.state, first),
            sessions_named(&s.state, second),
        );
        rehome(s, from_a, home_b);
        rehome(s, from_b, home_a);
    }
    let (a_now, b_now) = if first.is_grouped() || second.is_grouped() {
        exchange_panes(&mut s.state, first, second)?
    } else {
        exchange_places(&mut s.state, first.slot(), second.slot())?
    };
    let ((slot, index), (ws, tab)) = match (at_a == at_b || a_in_use, b_in_use) {
        (true, _) => (a_now, at_b),
        (false, true) => (b_now, at_a),
        (false, false) => return Ok(()),
    };
    if let Some(index) = index {
        edit_slot(&mut s.state, slot, |group| group.active = index)?;
    }
    if at_a != at_b {
        show_tab(&mut s.state, ws, tab);
    }
    s.focus(Some(slot));
    Ok(())
}

fn has_focus(tab: &Tab, held: Named) -> bool {
    tab.focused == Some(held.slot())
        && match held {
            Named::Place(_) => true,
            Named::Grouped { slot, index } => {
                tab.slot(slot).is_some_and(|slot| slot.active == index)
            }
        }
}

fn in_use(state: &State, (ws, tab): (usize, usize), held: Named) -> bool {
    shown_index(state) == Some(ws)
        && state.workspaces[ws].active_tab == tab
        && has_focus(&state.workspaces[ws].tabs[tab], held)
}

fn sessions_named(state: &State, held: Named) -> Vec<SessionId> {
    let panes = state.slot(held.slot()).map_or(&[][..], |slot| slot.panes);
    match held {
        Named::Place(_) => panes.iter().filter_map(pane_session).collect(),
        Named::Grouped { index, .. } => panes
            .get(index)
            .and_then(pane_session)
            .into_iter()
            .collect(),
    }
}

fn show_tab(state: &mut State, ws: usize, tab: usize) {
    state.workspaces[ws].active_tab = tab;
    point_at(state, ws);
}

fn exchange_places(state: &mut State, a: SlotId, b: SlotId) -> Result<(Spot, Spot), OpError> {
    let spots = ((a, None), (b, None));
    let at_a = state.find_slot(a).ok_or(OpError::NotFound)?;
    let at_b = state.find_slot(b).ok_or(OpError::NotFound)?;
    if at_a == at_b {
        tree::swap_slots(tab_of_slot(state, a)?.roots_mut(), a, b);
        return Ok(spots);
    }
    let placed = |slot: Slot<'_>| Group {
        id: slot.id,
        panes: slot.panes.to_vec(),
        active: slot.active,
    };
    let from_a = placed(state.slot(a).ok_or(OpError::NotFound)?);
    let from_b = placed(state.slot(b).ok_or(OpError::NotFound)?);
    let tab_a = tab_of_slot(state, a)?;
    tab_a.edit_slot(a, |group| *group = from_b);
    tab_a.follow_renamed_slot(a, b);
    let tab_b = &mut state.workspaces[at_b.0].tabs[at_b.1];
    tab_b.edit_slot(b, |group| *group = from_a);
    tab_b.follow_renamed_slot(b, a);
    Ok(spots)
}

fn exchange_panes(state: &mut State, a: Named, b: Named) -> Result<(Spot, Spot), OpError> {
    let spot = |held: Named| match held {
        Named::Grouped { slot, index } => Ok((slot, index)),
        Named::Place(slot) => match state.slot(slot) {
            Some(held) if held.panes.len() == 1 => Ok((slot, 0)),
            _ => Err(OpError::Invalid),
        },
    };
    let ((slot_a, index_a), (slot_b, index_b)) = (spot(a)?, spot(b)?);
    if slot_a == slot_b {
        edit_slot(state, slot_a, |group| group.panes.swap(index_a, index_b))?;
    } else {
        let from_a = state.slot(slot_a).ok_or(OpError::NotFound)?.panes[index_a].clone();
        let from_b = edit_slot(state, slot_b, |group| {
            std::mem::replace(&mut group.panes[index_b], from_a)
        })?;
        edit_slot(state, slot_a, |group| group.panes[index_a] = from_b)?;
    }
    Ok(((slot_b, Some(index_b)), (slot_a, Some(index_a))))
}

struct Taken {
    place: Group,
    was_focused: bool,
    neighbor: Option<SlotId>,
}

struct Left {
    was_focused: bool,
    neighbor: Option<SlotId>,
}

impl Taken {
    fn left(&self) -> Left {
        Left {
            was_focused: self.was_focused,
            neighbor: self.neighbor,
        }
    }
}

fn take_named(
    tab: &mut Tab,
    held: Named,
    reflow: Reflow,
    new_slot: impl FnOnce() -> SlotId,
) -> Result<Taken, OpError> {
    let was_focused = has_focus(tab, held);
    match held {
        Named::Place(slot) => {
            let lifted = lift_slot(tab, slot, reflow)?;
            Ok(Taken {
                place: lifted.slot,
                was_focused,
                neighbor: lifted.neighbor,
            })
        }
        Named::Grouped { slot, index } => {
            let pane = tab
                .edit_slot(slot, |group| group.take(index))
                .ok_or(OpError::NotFound)?;
            Ok(Taken {
                place: Group::alone(Pane {
                    slot: new_slot(),
                    ..pane
                }),
                was_focused,
                neighbor: Some(slot),
            })
        }
    }
}

fn move_pane(
    s: &mut Scratch,
    pane: SlotId,
    target: SlotId,
    direction: Direction,
    edge: Edge,
    ratio: Option<f32>,
) -> Result<(), OpError> {
    let share = share_of_before(ratio)?;
    let held = named(&s.state, pane);
    let from = s.state.find_slot(held.slot()).ok_or(OpError::NotFound)?;
    let to = s.state.find_slot(target).ok_or(OpError::NotFound)?;
    if held == Named::Place(target) {
        return Err(OpError::Invalid);
    }
    check_move(&s.state, held, from, target, to, held.is_grouped())?;
    let follows = in_use(&s.state, from, held);
    if from.0 != to.0 {
        let home = s.state.workspaces[to.0].id;
        let moved = sessions_named(&s.state, held);
        rehome(s, moved, home);
    }
    let Scratch { state, counter, .. } = s;
    let source = &mut state.workspaces[from.0].tabs[from.1];
    let taken = take_named(source, held, Reflow::ShareSpace, || {
        SlotId(counter.allocate())
    })?;
    let (place, taken_from) = (taken.place.id, taken.left());
    let dest = &mut state.workspaces[to.0].tabs[to.1];
    let added = taken.place.into_node();
    split_with(dest, target, direction, edge, share, added, counter)?;
    settle_move(s, from, to, place, follows, &taken_from);
    Ok(())
}

fn check_move(
    state: &State,
    held: Named,
    from: (usize, usize),
    target: SlotId,
    to: (usize, usize),
    adds_a_place: bool,
) -> Result<(), OpError> {
    let source = &state.workspaces[from.0].tabs[from.1];
    let dest = &state.workspaces[to.0].tabs[to.1];
    if source
        .zoom_covering(held.slot())
        .or(dest.zoom_covering(target))
        .is_some()
    {
        return Err(OpError::Zoomed);
    }
    if (from != to || adds_a_place) && dest.slot_count() >= MAX_PANES {
        return Err(OpError::PaneLimit);
    }
    Ok(())
}

fn settle_move(
    s: &mut Scratch,
    from: (usize, usize),
    to: (usize, usize),
    place: SlotId,
    follows: bool,
    left: &Left,
) {
    if from == to {
        s.focus(Some(place));
        return;
    }
    let source_ws = &mut s.state.workspaces[from.0];
    let source = &mut source_ws.tabs[from.1];
    if left.was_focused
        && let Some(neighbor) = left.neighbor.filter(|slot| source.contains(*slot))
    {
        source.remember_focus(neighbor);
    }
    if source.holds_no_pane() {
        source_ws.tabs.remove(from.1);
        settle_active_tab(source_ws, from.1);
        keep_a_tab(source_ws, &s.counter);
    }
    if follows && let Some((ws, tab)) = s.state.find_slot(place) {
        show_tab(&mut s.state, ws, tab);
        s.focus(Some(place));
    }
}

fn reorder_pane(s: &mut Scratch, pane: SlotId, to: usize) -> Result<(), OpError> {
    match named(&s.state, pane) {
        Named::Grouped { slot, index } => edit_slot(&mut s.state, slot, |group| {
            let active = group.panes[group.active.min(group.panes.len() - 1)].id;
            let moved = group.panes.remove(index);
            group.panes.insert(to.min(group.panes.len()), moved);
            group.active = group
                .panes
                .iter()
                .position(|pane| pane.id == active)
                .unwrap_or(0);
        }),
        Named::Place(slot) => match s.state.slot(slot).ok_or(OpError::NotFound)?.panes.len() {
            1 => Ok(()),
            _ => Err(OpError::Invalid),
        },
    }
}

fn move_surface(
    s: &mut Scratch,
    surface: SurfaceId,
    target: SlotId,
    split: Option<(Direction, Edge, SlotId)>,
) -> Result<(), OpError> {
    let location = s.state.find_surface(surface).ok_or(OpError::NotFound)?;
    let from = (location.workspace_index, location.tab_index);
    let to = s.state.find_slot(target).ok_or(OpError::NotFound)?;
    let source_count = s
        .state
        .slot(location.slot)
        .map_or(0, |slot| slot.panes.len());
    let held = if source_count > 1 {
        Named::Grouped {
            slot: location.slot,
            index: location.index,
        }
    } else {
        Named::Place(location.slot)
    };
    if held == Named::Place(target) || (split.is_none() && location.slot == target) {
        return Err(OpError::Invalid);
    }
    let tab = &s.state.workspaces[to.0].tabs[to.1];
    match split {
        None => {
            if s.state.workspaces[from.0].tabs[from.1]
                .zoom_covering(location.slot)
                .or(tab.zoom_covering(target))
                .is_some()
            {
                return Err(OpError::Zoomed);
            }
            if tab
                .slot(target)
                .is_some_and(|slot| slot.panes.len() >= PANE_TAB_CAP)
            {
                return Err(OpError::SurfaceLimit);
            }
        }
        Some((_, _, new_slot)) => {
            check_move(&s.state, held, from, target, to, held.is_grouped())?;
            consume(s, new_slot.0)?;
        }
    }
    let follows = in_use(&s.state, from, held);
    if from.0 != to.0 {
        let home = s.state.workspaces[to.0].id;
        let moved = sessions_named(&s.state, held);
        rehome(s, moved, home);
    }
    let Scratch { state, counter, .. } = s;
    let source = &mut state.workspaces[from.0].tabs[from.1];
    let mut taken = take_named(source, held, Reflow::ShareSpace, || location.slot)?;
    let taken_from = taken.left();
    let dest = &mut state.workspaces[to.0].tabs[to.1];
    let place = match split {
        None => {
            dest.edit_slot(target, |group| {
                let on_screen = group.active;
                taken
                    .place
                    .panes
                    .into_iter()
                    .for_each(|pane| group.push(pane));
                if from != to && !follows {
                    group.active = on_screen;
                }
            })
            .ok_or(OpError::NotFound)?;
            target
        }
        Some((direction, edge, new_slot)) => {
            taken.place.id = new_slot;
            let added = taken.place.into_node();
            split_with(dest, target, direction, edge, 0.5, added, counter)?;
            new_slot
        }
    };
    settle_move(s, from, to, place, follows, &taken_from);
    Ok(())
}

fn rehome(s: &mut Scratch, sessions: Vec<SessionId>, workspace: WorkspaceId) {
    for session in sessions {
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
    let held = named(&s.state, pane);
    let (src_ws, src_tab) = s.state.find_slot(held.slot()).ok_or(OpError::NotFound)?;
    let dest_ws = s
        .state
        .workspace_index(workspace)
        .ok_or(OpError::NotFound)?;
    let source_panes = s.state.workspaces[src_ws].tabs[src_tab].slot_count();
    if source_panes <= 1 && src_ws == dest_ws && !held.is_grouped() {
        return Err(OpError::Invalid);
    }
    if !s.state.workspaces[dest_ws].is_empty_shell()
        && s.state.workspaces[dest_ws].tabs.len() >= MAX_TABS_PER_WORKSPACE
    {
        return Err(OpError::TabLimit);
    }
    consume(s, tab_id.0)?;
    let Scratch { state, counter, .. } = s;
    let source = &mut state.workspaces[src_ws].tabs[src_tab];
    source.zoomed = None;
    let moved = take_named(source, held, Reflow::ShareSpace, || {
        SlotId(counter.allocate())
    })?
    .place;
    if !held.is_grouped() {
        source.focused = source.first_shown_slot();
    }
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
    rehome(s, sessions_of(&moved), target);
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
    rehome(s, moved.panes().filter_map(pane_session).collect(), target);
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

fn reorder_workspace(
    s: &mut Scratch,
    workspace: WorkspaceId,
    to: Option<usize>,
    before: Option<WorkspaceId>,
) -> Result<(), OpError> {
    let from = s
        .state
        .workspace_index(workspace)
        .ok_or(OpError::NotFound)?;
    let to = match (to, before) {
        (Some(_), Some(_)) => return Err(OpError::Invalid),
        (Some(to), None) => to,
        (None, None) => s.state.workspaces.len(),
        (None, Some(before)) if before == workspace => return Err(OpError::Invalid),
        (None, Some(before)) => {
            let next = s.state.workspace_index(before).ok_or(OpError::NotFound)?;
            next - usize::from(from < next)
        }
    };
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
    let shares = tree::chosen_shares(&ratios).ok_or(OpError::Invalid)?;
    for (child, ratio) in target.children.iter_mut().zip(shares) {
        child.ratio = ratio;
    }
    Ok(())
}

fn resize_pane(
    s: &mut Scratch,
    before: SlotId,
    after: SlotId,
    direction: Direction,
    ratio: f32,
) -> Result<(), OpError> {
    let share = share_of_before(Some(ratio))?;
    s.state.find_slot(after).ok_or(OpError::NotFound)?;
    let root = tab_of_slot(&mut s.state, before)?
        .root_of_mut(before)
        .ok_or(OpError::NotFound)?;
    let (split, first, last) = root
        .split_between(before, after)
        .filter(|(split, first, last)| split.direction == direction && first < last)
        .ok_or(OpError::Invalid)?;
    let mut ratios: Vec<f32> = split.children.iter().map(|child| child.ratio).collect();
    let total: f32 = ratios[first..=last].iter().sum();
    let rest = total - ratios[first];
    for ratio in &mut ratios[first + 1..=last] {
        *ratio = if rest > 0.0 {
            *ratio / rest * total * (1.0 - share)
        } else {
            total * (1.0 - share) / (last - first) as f32
        };
    }
    ratios[first] = total * share;
    for (child, ratio) in split.children.iter_mut().zip(tree::floored_ratios(&ratios)) {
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
    let Some(pane) = pane else {
        let zoomed = tab.floating_zoomed.take().or_else(|| tab.zoomed.take());
        s.zoom = zoomed.map(|slot| (slot, false));
        s.focus(zoomed);
        return Ok(());
    };
    if tab.layer_of(pane).is_some() {
        tab.floating_zoomed = Some(pane);
    } else {
        let root = tab.root.as_ref().ok_or(OpError::NotFound)?;
        if !root.contains(pane) {
            return Err(OpError::NotFound);
        }
        if root.leaf_count() <= 1 {
            return Err(OpError::Invalid);
        }
        tab.zoomed = Some(pane);
    }
    s.zoom = Some((pane, true));
    s.focus(Some(pane));
    Ok(())
}

fn active_tab_id(state: &State) -> Option<TabId> {
    let ws = &state.workspaces[shown_index(state)?];
    Some(ws.active_tab()?.id)
}

fn zoom_pane(
    s: &mut Scratch,
    pane: Option<SlotId>,
    tab: Option<TabId>,
    zoom: Option<bool>,
) -> Result<(), OpError> {
    let held = match (pane, tab) {
        (Some(_), Some(_)) => return Err(OpError::Invalid),
        (Some(pane), None) => named(&s.state, pane),
        (None, tab) => {
            let tab = tab
                .or_else(|| active_tab_id(&s.state))
                .ok_or(OpError::NotFound)?;
            let tab = tab_mut(&mut s.state, tab)?;
            Named::Place(tab.focused.ok_or(OpError::Invalid)?)
        }
    };
    let slot = held.slot();
    let (ws_idx, tab_idx) = s.state.find_slot(slot).ok_or(OpError::NotFound)?;
    let tab = &mut s.state.workspaces[ws_idx].tabs[tab_idx];
    let fills_the_tab = tab.is_zoomed_slot(slot);
    let on_screen = match held {
        Named::Place(_) => true,
        Named::Grouped { index, .. } => tab.slot(slot).is_some_and(|held| held.active == index),
    };
    if zoom.unwrap_or(!(fills_the_tab && on_screen)) {
        if let Some(pane) = pane {
            bring_forward(s, pane)?;
            show_tab(&mut s.state, ws_idx, tab_idx);
        }
        let tab = s.state.workspaces[ws_idx].tabs[tab_idx].id;
        return set_zoom(s, tab, Some(slot));
    }
    if tab.floating_zoomed == Some(slot) {
        tab.floating_zoomed = None;
    }
    if tab.zoomed == Some(slot) {
        tab.zoomed = None;
    }
    s.zoom = Some((slot, false));
    if pane.is_some() && fills_the_tab {
        show_tab(&mut s.state, ws_idx, tab_idx);
        s.focus(Some(slot));
    }
    Ok(())
}

fn float_pane(s: &mut Scratch, pane: SlotId, bounds: Bounds) -> Result<(), OpError> {
    if !bounds.fits_the_tab() {
        return Err(OpError::Invalid);
    }
    let held = named(&s.state, pane);
    let Scratch { state, counter, .. } = s;
    let tab = tab_of_slot(state, held.slot())?;
    if tab.layer_of(held.slot()).is_some() {
        return Err(OpError::Invalid);
    }
    if held.is_grouped() && tab.slot_count() >= MAX_PANES {
        return Err(OpError::PaneLimit);
    }
    let taken = take_named(tab, held, Reflow::GiveSpaceToNeighbor, || {
        SlotId(counter.allocate())
    })?;
    let place = taken.place.id;
    tab.floating.push(Layer {
        id: LayerId(counter.allocate()),
        root: taken.place.into_node(),
        bounds,
        minimized: false,
    });
    s.focus(Some(place));
    Ok(())
}

fn open_floating(
    s: &mut Scratch,
    tab: Option<TabId>,
    new: NewNode,
    bounds: Bounds,
    focus: bool,
) -> Result<(), OpError> {
    if !bounds.fits_the_tab() {
        return Err(OpError::Invalid);
    }
    let tab = tab
        .or_else(|| active_tab_id(&s.state))
        .ok_or(OpError::NotFound)?;
    if tab_mut(&mut s.state, tab)?.slot_count() + new_node_leaves(&new) > MAX_PANES {
        return Err(OpError::PaneLimit);
    }
    let root = build_node(s, new)?;
    let opened = first_placed(&root);
    let layer = LayerId(s.counter.allocate());
    let tab = tab_mut(&mut s.state, tab)?;
    let first = tab.holds_no_pane();
    tab.floating.push(Layer {
        id: layer,
        root,
        bounds,
        minimized: false,
    });
    if focus || first {
        s.focus(opened);
    }
    Ok(())
}

fn dock_pane(s: &mut Scratch, pane: SlotId) -> Result<(), OpError> {
    let held = named(&s.state, pane);
    let Scratch { state, counter, .. } = s;
    let tab = tab_of_slot(state, held.slot())?;
    if tab.root.is_some() || tab.layer_of(held.slot()).is_none() {
        return Err(OpError::Invalid);
    }
    if held.is_grouped() && tab.slot_count() >= MAX_PANES {
        return Err(OpError::PaneLimit);
    }
    let taken = take_named(tab, held, Reflow::GiveSpaceToNeighbor, || {
        SlotId(counter.allocate())
    })?;
    let place = taken.place.id;
    tab.root = Some(taken.place.into_node());
    s.focus(Some(place));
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

fn restack(
    s: &mut Scratch,
    layer: LayerId,
    beside: Option<LayerId>,
    side: Edge,
) -> Result<(), OpError> {
    let (tab, index) = floating_layer(&mut s.state, layer)?;
    if beside.is_some_and(|other| other == layer || tab.layer(other).is_none()) {
        return Err(OpError::Invalid);
    }
    let moved = tab.floating.remove(index);
    let front = tab.floating.len();
    let at = match beside.and_then(|other| tab.floating.iter().position(|held| held.id == other)) {
        Some(other) => other + usize::from(side == Edge::After),
        None if side == Edge::After => front,
        None => 0,
    };
    tab.floating.insert(at, moved);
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
            let shares = tree::chosen_shares(&ratios).ok_or(OpError::Invalid)?;
            for (child, ratio) in children.into_iter().zip(shares) {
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
        .flat_map(Workspace::surfaces)
        .filter_map(|surface| surface.session().cloned())
        .collect()
}

fn give_up(s: &mut Scratch, places: &[Group]) {
    for session in places.iter().flat_map(sessions_of) {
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

fn reopen_place(s: &mut Scratch, shown: &HashSet<SessionId>, closed: Group) -> Option<Group> {
    let front = closed.as_slot().active_pane().map(|pane| pane.id);
    let mut panes = Vec::with_capacity(closed.panes.len());
    let mut active = 0;
    for pane in closed.panes {
        let was_front = Some(pane.id) == front;
        let kept = reopen_pane(s, shown, pane);
        if was_front {
            active = panes.len();
        }
        panes.extend(kept);
    }
    (!panes.is_empty()).then(|| Group {
        id: closed.id,
        active: active.min(panes.len() - 1),
        panes,
    })
}

fn undo_pane(s: &mut Scratch, record: ClosedPane) -> Result<bool, OpError> {
    let Some(ws_idx) = s.state.workspace_index(record.workspace) else {
        give_up(s, std::slice::from_ref(&record.place));
        return Ok(false);
    };
    if let Some(at) = record.grouped
        && let Some((home_ws, home_tab)) = s.state.find_slot(record.place.id)
        && home_ws == ws_idx
        && s.state.workspaces[ws_idx].tabs[home_tab].worktree == record.worktree
        && s.state
            .slot(record.place.id)
            .is_some_and(|slot| slot.panes.len() < PANE_TAB_CAP)
    {
        return Ok(rejoin_group(s, (home_ws, home_tab), record.place, at));
    }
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
    let Some(mut reopened) = reopen_place(s, &shown, record.place) else {
        return Ok(false);
    };
    if record.grouped.is_some() {
        reopened.id = SlotId(s.counter.allocate());
    }
    let restored = reopened.id;
    let pane = reopened.into_node();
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
                        root: pane,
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
                        let cut = tree::Cut {
                            direction: Direction::Horizontal,
                            edge: Edge::After,
                            share: 0.5,
                        };
                        if let Err(pane) = root.split_at_slot(anchor, cut, pane, &mut alloc) {
                            root.split_first_leaf(Direction::Horizontal, pane, &mut alloc);
                        }
                    }
                    None => root.split_first_leaf(Direction::Horizontal, pane, &mut alloc),
                },
                None => tab.root = Some(pane),
            }
        }
        None => {
            let tab = Tab {
                root: Some(pane),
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

fn rejoin_group(
    s: &mut Scratch,
    (ws_idx, tab_idx): (usize, usize),
    closed: Group,
    at: GroupedAt,
) -> bool {
    let slot = closed.id;
    let shown = shown_sessions(&s.state);
    let Some(pane) = reopen_place(s, &shown, closed).and_then(|mut place| place.panes.pop()) else {
        return false;
    };
    show_tab(&mut s.state, ws_idx, tab_idx);
    let tab = &mut s.state.workspaces[ws_idx].tabs[tab_idx];
    if tab.layer_of(slot).is_none() && tab.zoomed != Some(slot) {
        tab.zoomed = None;
    }
    tab.edit_slot(slot, |group| {
        let index = at.index.min(group.panes.len());
        group.panes.insert(index, pane);
        if at.active {
            group.active = index;
        } else if index <= group.active {
            group.active += 1;
        }
    });
    s.focus(Some(slot));
    true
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
        places,
        removed_workspace,
    } = record;
    let exists = s.state.workspace_index(workspace);
    if exists.is_none() && removed_workspace.is_none() {
        give_up(s, &places);
        return Ok(false);
    }
    let shown = shown_sessions(&s.state);
    let mut places: Vec<Option<Group>> = places
        .into_iter()
        .map(|place| reopen_place(s, &shown, place))
        .collect();
    if places.iter().all(Option::is_none) {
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
                    detached: Vec::new(),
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
    places.reverse();
    let root = layout.and_then(|layout| rebuild_from_layout(s, &layout, &mut places));
    let floating = floating
        .into_iter()
        .filter_map(|layer| {
            Some(Layer {
                id: layer.id,
                root: rebuild_from_layout(s, &layer.layout, &mut places)?,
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
    places: &mut Vec<Option<Group>>,
) -> Option<Node> {
    match layout {
        LayoutNode::Pane { .. } => places.pop().flatten().map(Group::into_node),
        LayoutNode::Split {
            direction,
            children,
            ..
        } => {
            let resolved = layout.resolved_ratios();
            let count = children.len().max(1);
            let mut kept: Vec<Child> = Vec::new();
            for (i, child) in children.iter().enumerate() {
                if let Some(node) = rebuild_from_layout(s, child, places) {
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
