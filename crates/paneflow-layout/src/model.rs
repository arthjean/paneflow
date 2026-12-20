use paneflow_config::schema::{
    ButtonCommand, DockSession, LayoutNode, ManagedWorktreeDef, PullRequestSession, SessionId,
    SpaceId, SurfaceDefinition,
};
use serde::{Deserialize, Serialize};

use crate::ids::{PaneId, SplitId, SurfaceId, TabId, WorkspaceId};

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
    pub worktree: Option<String>,
    pub extras: TabExtras,
}

impl Tab {
    pub fn is_empty_shell(&self) -> bool {
        self.name.is_none() && self.root.is_none()
    }

    pub fn pane_count(&self) -> usize {
        self.root.as_ref().map_or(0, Node::leaf_count)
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
    #[serde(default)]
    pub detached: Vec<Pane>,
    pub extras: WorkspaceExtras,
}

impl Workspace {
    pub fn active_tab(&self) -> Option<&Tab> {
        self.tabs
            .get(self.active_tab.min(self.tabs.len().saturating_sub(1)))
    }

    pub fn detached_index(&self, id: PaneId) -> Option<usize> {
        self.detached.iter().position(|pane| pane.id == id)
    }

    pub fn panes(&self) -> impl Iterator<Item = &Pane> {
        self.tabs
            .iter()
            .filter_map(|tab| tab.root.as_ref())
            .flat_map(Node::panes)
            .chain(&self.detached)
    }

    fn placement_of(&self, id: PaneId) -> Option<Placement> {
        self.tabs
            .iter()
            .position(|tab| tab.root.as_ref().is_some_and(|root| root.contains(id)))
            .map(Placement::Tab)
            .or_else(|| self.detached_index(id).map(Placement::Detached))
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

    pub fn find_pane(&self, id: PaneId) -> Option<PaneLocation> {
        self.workspaces.iter().enumerate().find_map(|(ws_idx, ws)| {
            ws.placement_of(id).map(|placement| PaneLocation {
                workspace: ws.id,
                workspace_index: ws_idx,
                placement,
            })
        })
    }

    pub fn find_placed_pane(&self, id: PaneId) -> Option<(usize, usize)> {
        let location = self.find_pane(id)?;
        Some((location.workspace_index, location.tab_index()?))
    }

    pub fn pane(&self, id: PaneId) -> Option<&Pane> {
        let location = self.find_pane(id)?;
        let ws = self.workspaces.get(location.workspace_index)?;
        match location.placement {
            Placement::Tab(tab) => ws.tabs.get(tab)?.root.as_ref()?.pane(id),
            Placement::Detached(index) => ws.detached.get(index),
        }
    }

    pub fn pane_mut(&mut self, id: PaneId) -> Option<&mut Pane> {
        let location = self.find_pane(id)?;
        let ws = self.workspaces.get_mut(location.workspace_index)?;
        match location.placement {
            Placement::Tab(tab) => ws.tabs.get_mut(tab)?.root.as_mut()?.pane_mut(id),
            Placement::Detached(index) => ws.detached.get_mut(index),
        }
    }

    pub fn find_surface(&self, id: SurfaceId) -> Option<SurfaceLocation> {
        self.workspaces.iter().enumerate().find_map(|(ws_idx, ws)| {
            let placed = ws.tabs.iter().enumerate().flat_map(|(tab_idx, tab)| {
                tab.root
                    .as_ref()
                    .map(Node::panes)
                    .unwrap_or_default()
                    .into_iter()
                    .map(move |pane| (Some((tab_idx, tab.id)), pane))
            });
            let detached = ws.detached.iter().map(|pane| (None, pane));
            placed.chain(detached).find_map(|(tab, pane)| {
                pane.surface_index(id).map(|index| SurfaceLocation {
                    workspace: ws.id,
                    tab: tab.map(|(_, id)| id),
                    pane: pane.id,
                    index,
                    workspace_index: ws_idx,
                    tab_index: tab.map(|(idx, _)| idx),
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
    pub tab: Option<TabId>,
    pub pane: PaneId,
    pub index: usize,
    pub workspace_index: usize,
    pub tab_index: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "index", rename_all = "snake_case")]
pub enum Placement {
    Tab(usize),
    Detached(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneLocation {
    pub workspace: WorkspaceId,
    pub workspace_index: usize,
    pub placement: Placement,
}

impl PaneLocation {
    pub fn tab_index(&self) -> Option<usize> {
        match self.placement {
            Placement::Tab(index) => Some(index),
            Placement::Detached(_) => None,
        }
    }

    pub fn is_detached(&self) -> bool {
        matches!(self.placement, Placement::Detached(_))
    }
}
