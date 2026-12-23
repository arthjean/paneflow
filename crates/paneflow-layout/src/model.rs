use paneflow_config::schema::{
    ButtonCommand, DockSession, LayoutNode, ManagedWorktreeDef, PullRequestSession, SessionId,
    SpaceId, SurfaceDefinition,
};
use serde::{Deserialize, Serialize};

use crate::ids::{LayerId, PaneId, SplitId, SurfaceId, TabId, WorkspaceId};

pub const MAX_PANES: usize = paneflow_config::schema::MAX_LAYOUT_LEAVES;
pub const MAX_TABS_PER_WORKSPACE: usize = 32;
pub const MAX_PANE_SURFACES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Horizontal,
    Vertical,
}

impl Direction {
    pub fn from_layout_str(value: &str) -> Self {
        match value {
            "vertical" => Self::Vertical,
            _ => Self::Horizontal,
        }
    }

    pub fn as_layout_str(self) -> &'static str {
        match self {
            Self::Horizontal => "horizontal",
            Self::Vertical => "vertical",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceKind {
    Terminal,
    Markdown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Surface {
    pub id: SurfaceId,
    pub definition: SurfaceDefinition,
}

impl Surface {
    pub fn kind(&self) -> SurfaceKind {
        if self.definition.is_terminal() {
            SurfaceKind::Terminal
        } else {
            SurfaceKind::Markdown
        }
    }

    pub fn session(&self) -> Option<&SessionId> {
        match self.kind() {
            SurfaceKind::Terminal => self.definition.session.as_ref(),
            SurfaceKind::Markdown => None,
        }
    }

    pub fn display_name(&self) -> Option<&str> {
        self.definition
            .custom_name
            .as_deref()
            .or(self.definition.name.as_deref())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pane {
    pub id: PaneId,
    pub surfaces: Vec<Surface>,
    pub active: usize,
}

impl Pane {
    pub fn active_surface(&self) -> Option<&Surface> {
        self.surfaces
            .get(self.active.min(self.surfaces.len().saturating_sub(1)))
    }

    pub fn surface_index(&self, id: SurfaceId) -> Option<usize> {
        self.surfaces.iter().position(|surface| surface.id == id)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Child {
    pub node: Node,
    pub ratio: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Split {
    pub id: SplitId,
    pub direction: Direction,
    pub children: Vec<Child>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Node {
    Pane(Pane),
    Split(Split),
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Bounds {
    pub fn fits_the_tab(self) -> bool {
        const ROUNDING: f32 = 1e-4;
        self.x >= 0.0
            && self.y >= 0.0
            && self.width > 0.0
            && self.height > 0.0
            && self.x + self.width <= 1.0 + ROUNDING
            && self.y + self.height <= 1.0 + ROUNDING
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    pub id: LayerId,
    pub root: Node,
    pub bounds: Bounds,
    #[serde(default)]
    pub minimized: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TabExtras {
    pub worktree_raw: Option<Vec<u8>>,
    #[serde(default)]
    pub muted: bool,
    pub pull_request: Option<PullRequestSession>,
    pub dock: Option<DockSession>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    pub id: TabId,
    pub name: Option<String>,
    pub root: Option<Node>,
    pub focused: Option<PaneId>,
    pub zoomed: Option<PaneId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub floating: Vec<Layer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floating_zoomed: Option<PaneId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub focus_order: Vec<PaneId>,
    pub worktree: Option<String>,
    pub extras: TabExtras,
}

impl Tab {
    pub fn is_empty_shell(&self) -> bool {
        self.name.is_none() && self.holds_no_pane()
    }

    pub fn holds_no_pane(&self) -> bool {
        self.root.is_none() && self.floating.is_empty()
    }

    pub fn roots(&self) -> impl Iterator<Item = &Node> {
        self.root
            .iter()
            .chain(self.floating.iter().map(|layer| &layer.root))
    }

    pub fn roots_mut(&mut self) -> impl Iterator<Item = &mut Node> {
        self.root
            .iter_mut()
            .chain(self.floating.iter_mut().map(|layer| &mut layer.root))
    }

    pub fn pane_count(&self) -> usize {
        self.roots().map(Node::leaf_count).sum()
    }

    pub fn panes(&self) -> impl Iterator<Item = &Pane> {
        self.roots().flat_map(Node::panes)
    }

    pub fn contains(&self, id: PaneId) -> bool {
        self.pane(id).is_some()
    }

    pub fn pane(&self, id: PaneId) -> Option<&Pane> {
        self.roots().find_map(|root| root.pane(id))
    }

    pub fn pane_mut(&mut self, id: PaneId) -> Option<&mut Pane> {
        self.roots_mut().find_map(|root| root.pane_mut(id))
    }

    pub fn layer(&self, id: LayerId) -> Option<&Layer> {
        self.floating.iter().find(|layer| layer.id == id)
    }

    pub fn layer_of(&self, pane: PaneId) -> Option<&Layer> {
        self.floating.iter().find(|layer| layer.root.contains(pane))
    }

    pub fn shows(&self, pane: PaneId) -> bool {
        self.root.as_ref().is_some_and(|root| root.contains(pane))
            || self.layer_of(pane).is_some_and(|layer| !layer.minimized)
    }

    pub fn is_zoomed_pane(&self, pane: PaneId) -> bool {
        self.zoomed == Some(pane) || self.floating_zoomed == Some(pane)
    }

    pub fn first_shown_pane(&self) -> Option<PaneId> {
        self.root
            .iter()
            .chain(
                self.floating
                    .iter()
                    .rev()
                    .filter(|layer| !layer.minimized)
                    .map(|layer| &layer.root),
            )
            .find_map(Node::first_pane)
            .map(|pane| pane.id)
    }

    pub(crate) fn root_of_mut(&mut self, pane: PaneId) -> Option<&mut Node> {
        self.roots_mut().find(|root| root.contains(pane))
    }

    pub fn pane_in_front(&self) -> Option<PaneId> {
        self.floating_zoomed
            .or_else(|| self.focused.filter(|pane| self.layer_of(*pane).is_some()))
            .or(self.zoomed)
            .or(self.focused)
    }

    pub fn zoom_covering(&self, pane: PaneId) -> Option<PaneId> {
        if self.layer_of(pane).is_some() {
            self.floating_zoomed
        } else {
            self.zoomed
        }
    }

    pub(crate) fn show_layer_of(&mut self, pane: PaneId) {
        if let Some(layer) = self
            .floating
            .iter_mut()
            .find(|layer| layer.root.contains(pane))
        {
            layer.minimized = false;
        }
    }

    pub(crate) fn remember_focus(&mut self, pane: PaneId) {
        self.focused = Some(pane);
        self.focus_order.retain(|known| *known != pane);
        self.focus_order.push(pane);
        if self.floating_zoomed.is_some_and(|zoomed| zoomed != pane) {
            self.floating_zoomed = None;
        }
    }

    pub(crate) fn show_a_layer_when_nothing_is_tiled(&mut self) {
        if self.root.is_some() || self.floating.iter().any(|layer| !layer.minimized) {
            return;
        }
        let recent = self
            .focus_order
            .iter()
            .rev()
            .find_map(|pane| self.floating.iter().position(|l| l.root.contains(*pane)));
        let shown = recent.unwrap_or(self.floating.len().saturating_sub(1));
        if let Some(layer) = self.floating.get_mut(shown) {
            layer.minimized = false;
        }
    }

    pub(crate) fn last_focused_among(&self, held: impl Fn(PaneId) -> bool) -> Option<PaneId> {
        self.focus_order
            .iter()
            .rev()
            .copied()
            .find(|pane| self.shows(*pane) && held(*pane))
    }

    pub fn is_zoomed(&self) -> bool {
        self.zoomed.is_some()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceExtras {
    pub durable_id: Option<paneflow_config::schema::WorkspaceId>,
    pub legacy_layout: Option<LayoutNode>,
    pub custom_buttons: Vec<ButtonCommand>,
    pub expanded_paths: Vec<String>,
    pub managed_worktrees: Vec<ManagedWorktreeDef>,
    pub sidebar_collapsed: bool,
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: WorkspaceId,
    pub title: String,
    pub cwd: String,
    pub space: Option<SpaceId>,
    pub tabs: Vec<Tab>,
    pub active_tab: usize,
    pub extras: WorkspaceExtras,
}

impl Workspace {
    pub fn active_tab(&self) -> Option<&Tab> {
        self.tabs
            .get(self.active_tab.min(self.tabs.len().saturating_sub(1)))
    }

    pub fn panes(&self) -> impl Iterator<Item = &Pane> {
        self.tabs.iter().flat_map(Tab::panes)
    }

    pub fn is_empty_shell(&self) -> bool {
        matches!(self.tabs.as_slice(), [tab] if tab.is_empty_shell())
    }

    pub fn tab_index(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub version: u32,
    pub workspaces: Vec<Workspace>,
    pub active_workspace: usize,
    pub active_space: Option<SpaceId>,
}

impl State {
    pub fn workspace_index(&self, id: WorkspaceId) -> Option<usize> {
        self.workspaces.iter().position(|ws| ws.id == id)
    }

    pub fn workspace(&self, id: WorkspaceId) -> Option<&Workspace> {
        self.workspaces.iter().find(|ws| ws.id == id)
    }

    pub fn find_tab(&self, id: TabId) -> Option<(usize, usize)> {
        self.workspaces
            .iter()
            .enumerate()
            .find_map(|(ws_idx, ws)| ws.tab_index(id).map(|tab_idx| (ws_idx, tab_idx)))
    }

    pub fn tab(&self, id: TabId) -> Option<&Tab> {
        let (ws, tab) = self.find_tab(id)?;
        self.workspaces.get(ws)?.tabs.get(tab)
    }

    pub fn find_pane(&self, id: PaneId) -> Option<(usize, usize)> {
        self.workspaces.iter().enumerate().find_map(|(ws, held)| {
            let tab = held.tabs.iter().position(|tab| tab.contains(id))?;
            Some((ws, tab))
        })
    }

    pub fn tab_of_pane(&self, id: PaneId) -> Option<&Tab> {
        let (ws, tab) = self.find_pane(id)?;
        self.workspaces.get(ws)?.tabs.get(tab)
    }

    pub fn tab_of_layer(&self, id: LayerId) -> Option<&Tab> {
        self.workspaces
            .iter()
            .flat_map(|ws| &ws.tabs)
            .find(|tab| tab.layer(id).is_some())
    }

    pub fn pane(&self, id: PaneId) -> Option<&Pane> {
        self.tab_of_pane(id)?.pane(id)
    }

    pub fn pane_mut(&mut self, id: PaneId) -> Option<&mut Pane> {
        let (ws, tab) = self.find_pane(id)?;
        self.workspaces.get_mut(ws)?.tabs.get_mut(tab)?.pane_mut(id)
    }

    pub fn find_surface(&self, id: SurfaceId) -> Option<SurfaceLocation> {
        self.workspaces.iter().enumerate().find_map(|(ws_idx, ws)| {
            ws.tabs.iter().enumerate().find_map(|(tab_idx, tab)| {
                tab.panes().find_map(|pane| {
                    pane.surface_index(id).map(|index| SurfaceLocation {
                        workspace: ws.id,
                        tab: tab.id,
                        pane: pane.id,
                        index,
                        workspace_index: ws_idx,
                        tab_index: tab_idx,
                    })
                })
            })
        })
    }

    pub fn surface(&self, id: SurfaceId) -> Option<&Surface> {
        let location = self.find_surface(id)?;
        self.pane(location.pane)?.surfaces.get(location.index)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceLocation {
    pub workspace: WorkspaceId,
    pub tab: TabId,
    pub pane: PaneId,
    pub index: usize,
    pub workspace_index: usize,
    pub tab_index: usize,
}
