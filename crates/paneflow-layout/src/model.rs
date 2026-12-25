use paneflow_config::schema::{
    ButtonCommand, DockSession, LayoutNode, ManagedWorktreeDef, PullRequestSession, SessionId,
    SpaceId, SurfaceDefinition,
};
use serde::{Deserialize, Serialize};

use crate::ids::{LayerId, PaneId, SlotId, SplitId, SurfaceId, TabId, WorkspaceId};
use crate::undo::FloatedAt;

pub const MAX_PANES: usize = paneflow_config::schema::MAX_LAYOUT_LEAVES;
pub const MAX_TABS_PER_WORKSPACE: usize = 32;
pub const MAX_GROUP_PANES: usize = 8;

pub const MAX_NEW_GROUP_PANES: usize = 64;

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Surface {
    pub id: SurfaceId,
    pub definition: SurfaceDefinition,
}

impl Surface {
    pub fn type_name(&self) -> &str {
        self.definition.type_name()
    }

    pub fn is_terminal(&self) -> bool {
        self.definition.is_terminal()
    }

    pub fn has_session(&self) -> bool {
        self.definition.has_session()
    }

    pub fn session(&self) -> Option<&SessionId> {
        self.definition
            .session
            .as_ref()
            .filter(|_| self.has_session())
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
    pub slot: SlotId,
    pub surface: Box<Surface>,
}

impl Pane {
    pub fn owned_ids(&self) -> [u64; 3] {
        [self.slot.get(), self.id.get(), self.surface.id.get()]
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub id: SlotId,
    pub panes: Vec<Pane>,
    pub active: usize,
}

impl Group {
    pub(crate) fn alone(pane: Pane) -> Self {
        Self {
            id: pane.slot,
            panes: vec![pane],
            active: 0,
        }
    }

    pub fn as_slot(&self) -> Slot<'_> {
        Slot {
            id: self.id,
            panes: &self.panes,
            active: self.active,
        }
    }

    pub(crate) fn push(&mut self, pane: Pane) {
        self.panes.push(pane);
        self.active = self.panes.len() - 1;
    }

    pub(crate) fn take(&mut self, index: usize) -> Pane {
        let taken = self.panes.remove(index);
        if self.active > index || self.active >= self.panes.len() {
            self.active = self.active.saturating_sub(1);
        }
        taken
    }

    pub(crate) fn into_node(mut self) -> Node {
        for pane in &mut self.panes {
            pane.slot = self.id;
        }
        match self.panes.pop() {
            Some(pane) if self.panes.is_empty() => Node::Pane(pane),
            last => {
                self.panes.extend(last);
                Node::Group(self)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Slot<'a> {
    pub id: SlotId,
    pub panes: &'a [Pane],
    pub active: usize,
}

impl<'a> Slot<'a> {
    pub fn active_pane(&self) -> Option<&'a Pane> {
        self.panes
            .get(self.active.min(self.panes.len().saturating_sub(1)))
    }

    pub fn active_surface(&self) -> Option<&'a Surface> {
        self.active_pane().map(|pane| pane.surface.as_ref())
    }

    pub fn surfaces(&self) -> impl DoubleEndedIterator<Item = &'a Surface> + use<'a> {
        self.panes.iter().map(|pane| pane.surface.as_ref())
    }

    pub fn surface_index(&self, id: SurfaceId) -> Option<usize> {
        self.panes.iter().position(|pane| pane.surface.id == id)
    }

    pub fn pane_index(&self, id: PaneId) -> Option<usize> {
        self.panes.iter().position(|pane| pane.id == id)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Child {
    pub node: Node,
    #[serde(deserialize_with = "number")]
    pub ratio: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Split {
    pub id: SplitId,
    pub direction: Direction,
    pub children: Vec<Child>,
}

impl Split {
    pub fn areas(&self, whole: Bounds) -> impl Iterator<Item = Bounds> + '_ {
        let mut taken = 0.0;
        self.children.iter().map(move |child| {
            let start = taken;
            taken += child.ratio;
            match self.direction {
                Direction::Vertical => Bounds {
                    x: whole.x + whole.width * start,
                    width: whole.width * child.ratio,
                    ..whole
                },
                Direction::Horizontal => Bounds {
                    y: whole.y + whole.height * start,
                    height: whole.height * child.ratio,
                    ..whole
                },
            }
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Node {
    Pane(Pane),
    Group(Group),
    Split(Split),
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bounds {
    #[serde(deserialize_with = "number")]
    pub x: f32,
    #[serde(deserialize_with = "number")]
    pub y: f32,
    #[serde(deserialize_with = "number")]
    pub width: f32,
    #[serde(deserialize_with = "number")]
    pub height: f32,
}

fn number<'de, D: serde::Deserializer<'de>>(from: D) -> Result<f32, D::Error> {
    paneflow_config::schema::number_or(from, f64::NAN).map(|value| value as f32)
}

impl Bounds {
    pub(crate) const CENTERED: Self = Self {
        x: 0.25,
        y: 0.25,
        width: 0.5,
        height: 0.5,
    };

    pub(crate) fn settle(&mut self) {
        if !self.fits_the_tab() {
            tracing::warn!("a floating layer outside its tab is centered");
            *self = Self::CENTERED;
        }
    }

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
    pub focused: Option<SlotId>,
    pub zoomed: Option<SlotId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub floating: Vec<Layer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floating_zoomed: Option<SlotId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub focus_order: Vec<SlotId>,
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

    pub fn slot_count(&self) -> usize {
        self.roots().map(Node::leaf_count).sum()
    }

    pub fn slots(&self) -> impl Iterator<Item = Slot<'_>> {
        self.roots().flat_map(Node::slots)
    }

    pub fn panes(&self) -> impl Iterator<Item = &Pane> {
        self.slots().flat_map(|slot| slot.panes)
    }

    pub fn contains(&self, id: SlotId) -> bool {
        self.slot(id).is_some()
    }

    pub fn slot(&self, id: SlotId) -> Option<Slot<'_>> {
        self.roots().find_map(|root| root.slot(id))
    }

    pub(crate) fn edit_slot<T>(
        &mut self,
        id: SlotId,
        edit: impl FnOnce(&mut Group) -> T,
    ) -> Option<T> {
        let root = self.root_of_mut(id)?;
        root.edit_slot(id, edit)
    }

    pub fn layer(&self, id: LayerId) -> Option<&Layer> {
        self.floating.iter().find(|layer| layer.id == id)
    }

    pub fn layer_of(&self, slot: SlotId) -> Option<&Layer> {
        self.floating.iter().find(|layer| layer.root.contains(slot))
    }

    pub(crate) fn floated_at(&self, slot: SlotId) -> Option<FloatedAt> {
        let index = self
            .floating
            .iter()
            .position(|layer| layer.root.contains(slot))?;
        let Layer { id, bounds, .. } = self.floating[index];
        Some(FloatedAt { id, index, bounds })
    }

    pub fn shows(&self, slot: SlotId) -> bool {
        self.root.as_ref().is_some_and(|root| root.contains(slot))
            || self.layer_of(slot).is_some_and(|layer| !layer.minimized)
    }

    pub fn is_zoomed_slot(&self, slot: SlotId) -> bool {
        self.zoomed == Some(slot) || self.floating_zoomed == Some(slot)
    }

    pub fn first_shown_slot(&self) -> Option<SlotId> {
        self.root
            .iter()
            .chain(
                self.floating
                    .iter()
                    .rev()
                    .filter(|layer| !layer.minimized)
                    .map(|layer| &layer.root),
            )
            .find_map(Node::first_slot)
            .map(|slot| slot.id)
    }

    pub fn slot_with_the_focus(&self) -> Option<SlotId> {
        self.focused
            .filter(|slot| self.shows(*slot))
            .or_else(|| self.first_shown_slot())
    }

    pub(crate) fn root_of_mut(&mut self, slot: SlotId) -> Option<&mut Node> {
        self.roots_mut().find(|root| root.contains(slot))
    }

    pub fn slot_in_front(&self) -> Option<SlotId> {
        self.floating_zoomed
            .or_else(|| self.focused.filter(|slot| self.layer_of(*slot).is_some()))
            .or(self.zoomed)
            .or(self.focused)
    }

    pub fn zoom_covering(&self, slot: SlotId) -> Option<SlotId> {
        if self.layer_of(slot).is_some() {
            self.floating_zoomed
        } else {
            self.zoomed
        }
    }

    pub(crate) fn hides_behind_a_zoom(&self, slot: SlotId) -> bool {
        let zoomed = match self.layer_of(slot) {
            Some(_) => self.floating_zoomed,
            None => self.floating_zoomed.or(self.zoomed),
        };
        zoomed.is_some_and(|zoomed| zoomed != slot)
    }

    pub(crate) fn show_layer_of(&mut self, slot: SlotId) {
        if let Some(layer) = self
            .floating
            .iter_mut()
            .find(|layer| layer.root.contains(slot))
        {
            layer.minimized = false;
        }
    }

    pub(crate) fn remember_focus(&mut self, slot: SlotId) {
        self.focused = Some(slot);
        self.focus_order.retain(|known| *known != slot);
        self.focus_order.push(slot);
        if self.floating_zoomed.is_some_and(|zoomed| zoomed != slot) {
            self.floating_zoomed = None;
        }
    }

    pub(crate) fn follow_renamed_slot(&mut self, from: SlotId, to: SlotId) {
        self.focused
            .iter_mut()
            .chain(&mut self.focus_order)
            .filter(|known| **known == from)
            .for_each(|known| *known = to);
    }

    pub(crate) fn keep_to_what_it_holds(&mut self) {
        let held: Vec<SlotId> = self.slots().map(|slot| slot.id).collect();
        let tiled = self.root.as_ref().map_or(0, Node::leaf_count);
        self.focus_order.retain(|slot| held.contains(slot));
        self.focused = self.focused.filter(|slot| held.contains(slot));
        self.floating_zoomed = self.floating_zoomed.filter(|slot| held.contains(slot));
        self.zoomed = self.zoomed.filter(|slot| tiled > 1 && held.contains(slot));
    }

    pub(crate) fn show_a_layer_when_nothing_is_tiled(&mut self) {
        if self.root.is_some() || self.floating.iter().any(|layer| !layer.minimized) {
            return;
        }
        let recent = self
            .focus_order
            .iter()
            .rev()
            .find_map(|slot| self.floating.iter().position(|l| l.root.contains(*slot)));
        let shown = recent.unwrap_or(self.floating.len().saturating_sub(1));
        if let Some(layer) = self.floating.get_mut(shown) {
            layer.minimized = false;
        }
    }

    pub(crate) fn last_focused_among(&self, held: impl Fn(SlotId) -> bool) -> Option<SlotId> {
        self.focus_order
            .iter()
            .rev()
            .copied()
            .find(|slot| self.shows(*slot) && held(*slot))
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub detached: Vec<Surface>,
}

impl Workspace {
    pub fn active_tab(&self) -> Option<&Tab> {
        self.tabs
            .get(self.active_tab.min(self.tabs.len().saturating_sub(1)))
    }

    pub fn panes(&self) -> impl Iterator<Item = &Pane> {
        self.tabs.iter().flat_map(Tab::panes)
    }

    pub fn surfaces(&self) -> impl Iterator<Item = &Surface> {
        self.panes()
            .map(|pane| pane.surface.as_ref())
            .chain(&self.detached)
    }

    pub fn slots(&self) -> impl Iterator<Item = Slot<'_>> {
        self.tabs.iter().flat_map(Tab::slots)
    }

    pub fn checkouts(&self) -> impl Iterator<Item = &str> {
        let managed = self.extras.managed_worktrees.iter();
        self.tabs
            .iter()
            .filter_map(|tab| tab.worktree.as_deref())
            .chain(managed.map(|worktree| worktree.path.as_str()))
            .chain(std::iter::once(self.cwd.as_str()))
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

    pub fn find_split(&self, id: SplitId) -> Option<(usize, usize)> {
        self.workspaces.iter().enumerate().find_map(|(ws, held)| {
            let holds = |tab: &Tab| tab.roots().any(|root| root.split(id).is_some());
            Some((ws, held.tabs.iter().position(holds)?))
        })
    }

    pub fn find_slot(&self, id: SlotId) -> Option<(usize, usize)> {
        self.workspaces.iter().enumerate().find_map(|(ws, held)| {
            let tab = held.tabs.iter().position(|tab| tab.contains(id))?;
            Some((ws, tab))
        })
    }

    pub fn tab_of_slot(&self, id: SlotId) -> Option<&Tab> {
        let (ws, tab) = self.find_slot(id)?;
        self.workspaces.get(ws)?.tabs.get(tab)
    }

    pub fn tab_of_layer(&self, id: LayerId) -> Option<&Tab> {
        self.workspaces
            .iter()
            .flat_map(|ws| &ws.tabs)
            .find(|tab| tab.layer(id).is_some())
    }

    pub fn slot(&self, id: SlotId) -> Option<Slot<'_>> {
        self.tab_of_slot(id)?.slot(id)
    }

    pub fn slot_of_pane(&self, id: PaneId) -> Option<Slot<'_>> {
        self.workspaces
            .iter()
            .flat_map(Workspace::slots)
            .find(|slot| slot.pane_index(id).is_some())
    }

    pub fn pane(&self, id: PaneId) -> Option<&Pane> {
        self.workspaces
            .iter()
            .flat_map(Workspace::panes)
            .find(|pane| pane.id == id)
    }

    pub fn find_layer(&self, id: LayerId) -> Option<&Layer> {
        self.workspaces
            .iter()
            .flat_map(|ws| &ws.tabs)
            .flat_map(|tab| &tab.floating)
            .find(|layer| layer.id == id)
    }

    pub fn find_surface(&self, id: SurfaceId) -> Option<SurfaceLocation> {
        self.workspaces.iter().enumerate().find_map(|(ws_idx, ws)| {
            ws.tabs.iter().enumerate().find_map(|(tab_idx, tab)| {
                tab.slots().find_map(|slot| {
                    let index = slot.surface_index(id)?;
                    Some(SurfaceLocation {
                        workspace: ws.id,
                        tab: tab.id,
                        slot: slot.id,
                        pane: slot.panes.get(index)?.id,
                        index,
                        workspace_index: ws_idx,
                        tab_index: tab_idx,
                    })
                })
            })
        })
    }

    pub fn surfaces(&self) -> impl Iterator<Item = &Surface> {
        self.workspaces.iter().flat_map(Workspace::surfaces)
    }

    pub fn workspace_of_surface(&self, id: SurfaceId) -> Option<&Workspace> {
        self.workspaces
            .iter()
            .find(|ws| ws.surfaces().any(|surface| surface.id == id))
    }

    pub fn keep_detached_of(&mut self, previous: &Self) {
        for held in &previous.workspaces {
            for surface in &held.detached {
                let shown = self.surfaces().any(|known| {
                    known.id == surface.id
                        || known.session().is_some() && known.session() == surface.session()
                });
                if !shown && let Some(index) = self.workspace_index(held.id) {
                    self.workspaces[index].detached.push(surface.clone());
                }
            }
        }
    }

    pub fn is_detached(&self, id: SurfaceId) -> bool {
        self.workspaces
            .iter()
            .flat_map(|ws| &ws.detached)
            .any(|surface| surface.id == id)
    }

    pub fn surface(&self, id: SurfaceId) -> Option<&Surface> {
        self.surfaces().find(|surface| surface.id == id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceLocation {
    pub workspace: WorkspaceId,
    pub tab: TabId,
    pub slot: SlotId,
    pub pane: PaneId,
    pub index: usize,
    pub workspace_index: usize,
    pub tab_index: usize,
}

impl State {
    pub(crate) fn holds_only_sound_places(&self) -> bool {
        self.workspaces.iter().flat_map(|ws| &ws.tabs).all(|tab| {
            tab.roots().all(Node::holds_only_shares)
                && tab.floating.iter().all(|layer| layer.bounds.fits_the_tab())
        })
    }

    pub(crate) fn settle_places(&mut self) {
        for tab in self.workspaces.iter_mut().flat_map(|ws| &mut ws.tabs) {
            tab.roots_mut().for_each(Node::settle_shares);
            for layer in &mut tab.floating {
                layer.bounds.settle();
            }
        }
    }
}
