use std::collections::{HashMap, HashSet};

use paneflow_config::schema::SessionId;

use crate::ids::{SlotId, SplitId, TabId};
use crate::model::{
    Child, Direction, Group, Layer, Node, Pane, Split, State, Surface, Tab, Workspace,
};
use crate::ops::{Edge, Scratch, first_placed, next_split, place_tab, point_at};
use crate::outcome::Reopened;
use crate::session::empty_tab;
use crate::tree::{self, Cut};
use crate::undo::{
    ClosedDetached, ClosedLayer, ClosedPane, ClosedRecord, ClosedTab, ClosedWorkspace, FloatedAt,
    Frame, GroupedAt,
};
use crate::{Effect, OpError};

impl Frame {
    pub(crate) fn of(node: &Node) -> Self {
        match node {
            Node::Pane(pane) => Self::Leaf(pane.slot),
            Node::Group(group) => Self::Leaf(group.id),
            Node::Split(split) => Self::Split {
                id: split.id,
                direction: split.direction,
                children: split
                    .children
                    .iter()
                    .map(|child| (Self::of(&child.node), child.ratio))
                    .collect(),
            },
        }
    }

    pub(crate) fn split_ids(&self) -> Vec<SplitId> {
        match self {
            Self::Leaf(_) => Vec::new(),
            Self::Split { id, children, .. } => std::iter::once(*id)
                .chain(children.iter().flat_map(|(child, _)| child.split_ids()))
                .collect(),
        }
    }

    fn leaves(&self) -> Vec<SlotId> {
        match self {
            Self::Leaf(slot) => vec![*slot],
            Self::Split { children, .. } => children
                .iter()
                .flat_map(|(child, _)| child.leaves())
                .collect(),
        }
    }

    fn fill(&self, held: &mut HashMap<SlotId, Node>) -> Option<Node> {
        match self {
            Self::Leaf(slot) => held.remove(slot),
            Self::Split {
                id,
                direction,
                children,
            } => Some(Node::Split(Split {
                id: *id,
                direction: *direction,
                children: children
                    .iter()
                    .map(|(child, ratio)| {
                        Some(Child {
                            node: child.fill(held)?,
                            ratio: *ratio,
                        })
                    })
                    .collect::<Option<_>>()?,
            })),
        }
    }

    fn way_to(&self, slot: SlotId) -> Vec<Step<'_>> {
        let Self::Split {
            id,
            direction,
            children,
        } = self
        else {
            return Vec::new();
        };
        let Some(index) = children
            .iter()
            .position(|(child, _)| child.leaves().contains(&slot))
        else {
            return Vec::new();
        };
        let mut way = children[index].0.way_to(slot);
        way.push(Step {
            id: *id,
            direction: *direction,
            children,
            index,
        });
        way
    }
}

struct Step<'a> {
    id: SplitId,
    direction: Direction,
    children: &'a [(Frame, f32)],
    index: usize,
}

impl Step<'_> {
    fn share(&self) -> f32 {
        self.children[self.index]
            .1
            .clamp(tree::MIN_RATIO, 1.0 - tree::MIN_RATIO)
    }

    fn insert_into(&self, split: &mut Split, place: Node) -> Result<(), Node> {
        let holding = |frame: &Frame| {
            let leaves = frame.leaves();
            split
                .children
                .iter()
                .position(|child| leaves.iter().any(|leaf| child.node.contains(*leaf)))
        };
        let before = self.children[..self.index]
            .iter()
            .rev()
            .find_map(|(frame, _)| holding(frame));
        let after = || {
            self.children[self.index + 1..]
                .iter()
                .find_map(|(frame, _)| holding(frame))
        };
        let Some(at) = before.map(|index| index + 1).or_else(after) else {
            return Err(place);
        };
        let share = self.share();
        for child in &mut split.children {
            child.ratio *= 1.0 - share;
        }
        split.children.insert(
            at,
            Child {
                node: place,
                ratio: share,
            },
        );
        Ok(())
    }

    fn wrap(&self, root: &mut Node, place: Node, id: SplitId) -> Result<(), Node> {
        let surviving = |frames: &[(Frame, f32)]| -> Vec<SlotId> {
            frames
                .iter()
                .flat_map(|(frame, _)| frame.leaves())
                .filter(|slot| root.contains(*slot))
                .collect()
        };
        let before = surviving(&self.children[..self.index]);
        let edge = if before.is_empty() {
            Edge::Before
        } else {
            Edge::After
        };
        let mut neighbors = before;
        neighbors.extend(surviving(&self.children[self.index + 1..]));
        if neighbors.is_empty() {
            return Err(place);
        }
        let share = match edge {
            Edge::Before => self.share(),
            Edge::After => 1.0 - self.share(),
        };
        let cut = Cut {
            direction: self.direction,
            edge,
            share,
        };
        root.smallest_holding(&neighbors).wrap(id, place, cut);
        Ok(())
    }
}

fn put_back(
    root: Node,
    place: Node,
    (before, after): (Option<&Frame>, Option<&Frame>),
    slot: SlotId,
    is_free: impl Fn(SplitId) -> bool,
    alloc: &mut impl FnMut() -> SplitId,
) -> Node {
    let Some(before) = before else {
        return beside_the_first(root, place, alloc);
    };
    let now = Frame::of(&root);
    let known = now.split_ids();
    let returns = |id: &SplitId| known.contains(id) || is_free(*id);
    if Some(&now) == after && before.split_ids().iter().all(returns) {
        let mut held: HashMap<SlotId, Node> = root
            .clone()
            .into_slots()
            .into_iter()
            .map(|group| (group.id, group.into_node()))
            .collect();
        held.insert(slot, place.clone());
        if let Some(whole) = before.fill(&mut held) {
            return whole;
        }
    }
    let mut root = root;
    let mut place = place;
    for step in before.way_to(slot) {
        let tried = match root.split_mut(step.id) {
            Some(split) => step.insert_into(split, place),
            None => {
                let id = if is_free(step.id) { step.id } else { alloc() };
                step.wrap(&mut root, place, id)
            }
        };
        match tried {
            Ok(()) => return root,
            Err(back) => place = back,
        }
    }
    beside_the_first(root, place, alloc)
}

fn beside_the_first(mut root: Node, place: Node, alloc: &mut impl FnMut() -> SplitId) -> Node {
    let cut = Cut {
        direction: Direction::Horizontal,
        edge: Edge::After,
        share: 0.5,
    };
    let unplaced = match first_placed(&root) {
        Some(anchor) => root.split_at_slot(anchor, cut, place, alloc).err(),
        None => Some(place),
    };
    if let Some(place) = unplaced {
        root.split_first_leaf(Direction::Horizontal, place, alloc);
    }
    root
}

pub(crate) fn undo_close(s: &mut Scratch, tab: Option<TabId>) -> Result<(), OpError> {
    let closer = s.closer.ok_or(OpError::NotFound)?;
    let expired = s.undo.expire(s.now_ms);
    s.stop_freed(expired);
    s.free_the_homeless();
    loop {
        let index = s.undo.newest(closer, tab).ok_or(OpError::NotFound)?;
        if s.undo.needs_its_workspace_first(index, &s.state) {
            return Err(OpError::NotFound);
        }
        let record = s.undo.take(index).ok_or(OpError::NotFound)?;
        let back = match record {
            ClosedRecord::Detached(record) => undo_detached(s, *record),
            ClosedRecord::Pane(record) => undo_pane(s, record)?,
            ClosedRecord::Layer(record) => undo_layer(s, record)?,
            ClosedRecord::Tab(record) => undo_tab(s, record)?,
            ClosedRecord::Workspace(record) => undo_workspace(s, record)?,
        };
        if let Some(back) = back {
            s.reopened = Some(back);
            return Ok(());
        }
        if tab.is_some() {
            return Err(OpError::NotFound);
        }
    }
}

struct Reopening<'a> {
    shown: HashSet<SessionId>,
    effects: &'a mut Vec<Effect>,
}

impl<'a> Reopening<'a> {
    fn new(state: &State, effects: &'a mut Vec<Effect>) -> Self {
        Self {
            shown: state
                .surfaces()
                .filter_map(|surface| surface.session().cloned())
                .collect(),
            effects,
        }
    }

    fn takes(&mut self, surface: &Surface) -> bool {
        if !surface.has_session() {
            return true;
        }
        let Some(session) = surface.session() else {
            return false;
        };
        if self.shown.contains(session) {
            return false;
        }
        self.effects.push(Effect::Reattach {
            surface: surface.id,
            session: session.clone(),
        });
        true
    }

    fn place(&mut self, closed: Group) -> Option<Group> {
        let front = closed.as_slot().active_pane().map(|pane| pane.id);
        let mut panes: Vec<Pane> = Vec::with_capacity(closed.panes.len());
        let mut active = 0;
        for pane in closed.panes {
            if Some(pane.id) == front {
                active = panes.len();
            }
            if self.takes(&pane.surface) {
                panes.push(pane);
            }
        }
        (!panes.is_empty()).then(|| Group {
            id: closed.id,
            active: active.min(panes.len() - 1),
            panes,
        })
    }

    fn node(&mut self, node: Node) -> Option<Node> {
        let Node::Split(split) = node else {
            let place = node.into_slots().pop()?;
            return self.place(place).map(Group::into_node);
        };
        let count = split.children.len();
        let mut kept: Vec<Child> = split
            .children
            .into_iter()
            .filter_map(|child| {
                Some(Child {
                    node: self.node(child.node)?,
                    ratio: child.ratio,
                })
            })
            .collect();
        if kept.len() < 2 {
            return kept.pop().map(|child| child.node);
        }
        if kept.len() < count {
            tree::normalize_ratios(&mut kept);
        }
        Some(Node::Split(Split {
            children: kept,
            ..split
        }))
    }

    fn tab(&mut self, mut tab: Tab) -> Option<Tab> {
        let held = !tab.holds_no_pane();
        tab.root = tab.root.take().and_then(|root| self.node(root));
        tab.floating = std::mem::take(&mut tab.floating)
            .into_iter()
            .filter_map(|layer| {
                Some(Layer {
                    root: self.node(layer.root)?,
                    ..layer
                })
            })
            .collect();
        if held && tab.holds_no_pane() {
            return None;
        }
        tab.keep_to_what_it_holds();
        tab.show_a_layer_when_nothing_is_tiled();
        Some(tab)
    }
}

fn reopened(state: &State, workspace: usize, tab: usize) -> Option<Reopened> {
    let ws = state.workspaces.get(workspace)?;
    let tab = ws.tabs.get(tab)?;
    let front = tab.slot_in_front().or_else(|| tab.first_shown_slot());
    Some(Reopened {
        workspace: ws.id,
        tab: Some(tab.id),
        surface: front
            .and_then(|slot| tab.slot(slot)?.active_surface())
            .map(|surface| surface.id),
    })
}

fn show(s: &mut Scratch, ws: usize, tab: usize, slot: Option<SlotId>) -> Option<Reopened> {
    s.state.workspaces[ws].active_tab = tab;
    point_at(&mut s.state, ws);
    let held = &s.state.workspaces[ws].tabs[tab];
    let slot = slot
        .or(held.focused)
        .filter(|slot| held.contains(*slot))
        .or_else(|| held.first_shown_slot());
    s.focus(slot);
    reopened(&s.state, ws, tab)
}

fn show_in_a_new_tab(s: &mut Scratch, ws: usize, tab: Tab) -> Result<Option<Reopened>, OpError> {
    place_tab(&mut s.state.workspaces[ws], tab);
    let last = s.state.workspaces[ws].tabs.len() - 1;
    Ok(show(s, ws, last, None))
}

fn undo_pane(s: &mut Scratch, record: ClosedPane) -> Result<Option<Reopened>, OpError> {
    let Some(ws_idx) = s.state.workspace_index(record.workspace) else {
        return Ok(None);
    };
    let slot = record.place.id;
    let home = s.state.find_slot(slot);
    if let Some(at) = record.grouped
        && let Some((home_ws, home_tab)) = home
        && home_ws == ws_idx
        && s.state.workspaces[ws_idx].tabs[home_tab].worktree == record.worktree
        && s.state
            .slot(slot)
            .is_some_and(|held| s.check_group_of(held.panes.len() + 1).is_ok())
    {
        return Ok(rejoin_group(s, (home_ws, home_tab), record.place, at));
    }
    let ws = &s.state.workspaces[ws_idx];
    let origin = ws
        .tab_index(record.tab)
        .filter(|idx| ws.tabs[*idx].worktree == record.worktree);
    let Some(mut place) = Reopening::new(&s.state, &mut s.effects).place(record.place) else {
        return Ok(None);
    };
    if home.is_some() {
        place.id = SlotId(s.counter.allocate());
    }
    let restored = place.id;
    let node = place.into_node();
    let Some(tab_idx) = origin else {
        let tab = Tab {
            root: Some(node),
            worktree: record.worktree,
            ..empty_tab(TabId(s.counter.allocate()))
        };
        return show_in_a_new_tab(s, ws_idx, tab);
    };
    let untouched = s.state.clone();
    let is_free = |id: SplitId| !untouched.contains_id(id.get());
    let frames = (record.before.as_ref(), record.after.as_ref());
    let Scratch { state, counter, .. } = s;
    let mut alloc = next_split(counter);
    let tab = &mut state.workspaces[ws_idx].tabs[tab_idx];
    match record.layer {
        Some(FloatedAt { id, index, bounds }) => {
            tab.floating_zoomed = None;
            match tab.floating.iter_mut().find(|layer| layer.id == id) {
                Some(layer) => {
                    layer.minimized = false;
                    let root = layer.root.take_node();
                    layer.root = put_back(root, node, frames, slot, is_free, &mut alloc);
                }
                None => tab.floating.insert(
                    index.min(tab.floating.len()),
                    Layer {
                        id,
                        root: node,
                        bounds,
                        minimized: false,
                    },
                ),
            }
        }
        None => {
            tab.zoomed = None;
            tab.root = Some(match tab.root.take() {
                Some(root) => put_back(root, node, frames, slot, is_free, &mut alloc),
                None => node,
            });
        }
    }
    drop(alloc);
    Ok(show(s, ws_idx, tab_idx, Some(restored)))
}

fn rejoin_group(
    s: &mut Scratch,
    (ws_idx, tab_idx): (usize, usize),
    closed: Group,
    at: GroupedAt,
) -> Option<Reopened> {
    let slot = closed.id;
    let pane = Reopening::new(&s.state, &mut s.effects)
        .place(closed)?
        .panes
        .pop()?;
    let tab = &mut s.state.workspaces[ws_idx].tabs[tab_idx];
    if tab.layer_of(slot).is_none() && tab.zoomed != Some(slot) {
        tab.zoomed = None;
    }
    let surface = pane.surface.id;
    tab.edit_slot(slot, |group| {
        let index = at.index.min(group.panes.len());
        group.panes.insert(index, pane);
        if at.active {
            group.active = index;
        } else if index <= group.active {
            group.active += 1;
        }
    });
    show(s, ws_idx, tab_idx, Some(slot)).map(|back| Reopened {
        surface: Some(surface),
        ..back
    })
}

fn undo_detached(s: &mut Scratch, record: ClosedDetached) -> Option<Reopened> {
    let ws_idx = s.state.workspace_index(record.workspace)?;
    if !Reopening::new(&s.state, &mut s.effects).takes(&record.surface) {
        return None;
    }
    let surface = record.surface.id;
    let detached = &mut s.state.workspaces[ws_idx].detached;
    detached.insert(record.index.min(detached.len()), record.surface);
    Some(Reopened {
        workspace: record.workspace,
        tab: None,
        surface: Some(surface),
    })
}

fn undo_layer(s: &mut Scratch, record: ClosedLayer) -> Result<Option<Reopened>, OpError> {
    let Some(ws_idx) = s.state.workspace_index(record.workspace) else {
        return Ok(None);
    };
    let ws = &s.state.workspaces[ws_idx];
    let origin = ws
        .tab_index(record.tab)
        .filter(|idx| ws.tabs[*idx].worktree == record.worktree);
    let Some(root) = Reopening::new(&s.state, &mut s.effects).node(record.layer.root) else {
        return Ok(None);
    };
    let focused = record
        .focused
        .filter(|slot| root.contains(*slot))
        .or_else(|| first_placed(&root));
    let zoomed = record.zoomed.filter(|slot| root.contains(*slot));
    let layer = Layer {
        root,
        minimized: false,
        ..record.layer
    };
    let Some(tab_idx) = origin else {
        let tab = Tab {
            floating: vec![layer],
            focused,
            worktree: record.worktree,
            ..empty_tab(TabId(s.counter.allocate()))
        };
        return show_in_a_new_tab(s, ws_idx, tab);
    };
    let tab = &mut s.state.workspaces[ws_idx].tabs[tab_idx];
    tab.floating
        .insert(record.index.min(tab.floating.len()), layer);
    tab.floating_zoomed = zoomed;
    Ok(show(s, ws_idx, tab_idx, focused))
}

fn undo_tab(s: &mut Scratch, record: ClosedTab) -> Result<Option<Reopened>, OpError> {
    let home = s.state.workspace_index(record.workspace);
    if home.is_none() && record.emptied.is_none() {
        return Ok(None);
    }
    let Some(tab) = Reopening::new(&s.state, &mut s.effects).tab(record.tab) else {
        return Ok(None);
    };
    let ws_idx = match (home, record.emptied) {
        (Some(index), _) => index,
        (None, Some(emptied)) => insert_workspace(&mut s.state, *emptied),
        (None, None) => return Ok(None),
    };
    let ws = &mut s.state.workspaces[ws_idx];
    let tab_idx = if ws.is_empty_shell() {
        ws.tabs[0] = tab;
        0
    } else {
        let index = record.index.min(ws.tabs.len());
        ws.tabs.insert(index, tab);
        index
    };
    Ok(show(s, ws_idx, tab_idx, None))
}

fn insert_workspace(state: &mut State, closed: ClosedWorkspace) -> usize {
    let index = closed.index.min(state.workspaces.len());
    state.workspaces.insert(index, closed.workspace);
    index
}

fn undo_workspace(s: &mut Scratch, record: ClosedWorkspace) -> Result<Option<Reopened>, OpError> {
    let ClosedWorkspace { index, workspace } = record;
    let held = workspace.surfaces().next().is_some();
    let shown = workspace.active_tab().map(|tab| tab.id);
    let mut reopening = Reopening::new(&s.state, &mut s.effects);
    let mut tabs: Vec<Tab> = workspace
        .tabs
        .into_iter()
        .filter_map(|tab| reopening.tab(tab))
        .collect();
    let detached: Vec<Surface> = workspace
        .detached
        .into_iter()
        .filter(|surface| reopening.takes(surface))
        .collect();
    let empty = tabs.iter().all(Tab::holds_no_pane) && detached.is_empty();
    if held && empty {
        return Ok(None);
    }
    if tabs.is_empty() {
        tabs.push(empty_tab(TabId(s.counter.allocate())));
    }
    let active_tab = tabs
        .iter()
        .position(|tab| Some(tab.id) == shown)
        .unwrap_or(0);
    let index = insert_workspace(
        &mut s.state,
        ClosedWorkspace {
            index,
            workspace: Workspace {
                tabs,
                active_tab,
                detached,
                ..workspace
            },
        },
    );
    Ok(show(s, index, active_tab, None))
}
