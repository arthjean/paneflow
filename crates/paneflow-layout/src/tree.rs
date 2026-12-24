use crate::ids::{SlotId, SplitId};
use crate::model::{Child, Direction, Group, Node, Pane, Slot, Split};

pub(crate) fn normalize_ratios(children: &mut [Child]) {
    let sum: f32 = children.iter().map(|child| child.ratio).sum();
    if sum > 0.0 && (sum - 1.0).abs() > f32::EPSILON {
        for child in children {
            child.ratio /= sum;
        }
    }
}

pub const MIN_RATIO: f32 = 0.01;

pub(crate) fn floored_ratios(ratios: &[f32]) -> Vec<f32> {
    let n = ratios.len();
    if n == 0 {
        return Vec::new();
    }
    let floor = MIN_RATIO.min(1.0 / n as f32);
    let mut values: Vec<f32> = ratios
        .iter()
        .map(|ratio| {
            if ratio.is_finite() {
                ratio.max(0.0)
            } else {
                0.0
            }
        })
        .collect();
    let mut pinned = vec![false; n];
    loop {
        let pinned_total = pinned.iter().filter(|pinned| **pinned).count() as f32 * floor;
        let free_total: f32 = values
            .iter()
            .zip(&pinned)
            .filter(|(_, pinned)| !**pinned)
            .map(|(value, _)| *value)
            .sum();
        let budget = 1.0 - pinned_total;
        let free = pinned.iter().filter(|pinned| !**pinned).count();
        let mut changed = false;
        for (value, pinned) in values.iter_mut().zip(pinned.iter_mut()) {
            if *pinned {
                *value = floor;
                continue;
            }
            let scaled = if free_total > 0.0 {
                *value / free_total * budget
            } else {
                budget / free as f32
            };
            if scaled < floor {
                *pinned = true;
                changed = true;
            }
            *value = scaled;
        }
        if !changed {
            break;
        }
    }
    values
}

pub(crate) fn redistribute_equal(children: &mut [Child], removed_ratio: f32) {
    if children.is_empty() {
        return;
    }
    let share = removed_ratio / children.len() as f32;
    for child in children {
        child.ratio += share;
    }
}

fn insert_sibling(children: &mut Vec<Child>, idx: usize, added: Group) {
    let Some(target) = children.get_mut(idx) else {
        return;
    };
    let half = if target.ratio.is_finite() {
        target.ratio / 2.0
    } else {
        0.5
    };
    target.ratio = half;
    children.insert(
        idx + 1,
        Child {
            node: added.into_node(),
            ratio: half,
        },
    );
}

pub(crate) fn new_split(id: SplitId, direction: Direction, first: Node, second: Node) -> Node {
    Node::Split(Split {
        id,
        direction,
        children: vec![
            Child {
                node: first,
                ratio: 0.5,
            },
            Child {
                node: second,
                ratio: 0.5,
            },
        ],
    })
}

pub(crate) fn equal_split(id: SplitId, direction: Direction, slots: Vec<Group>) -> Option<Node> {
    match slots.len() {
        0 => None,
        1 => slots.into_iter().next().map(Group::into_node),
        n => {
            let ratio = 1.0 / n as f32;
            Some(Node::Split(Split {
                id,
                direction,
                children: slots
                    .into_iter()
                    .map(|slot| Child {
                        node: slot.into_node(),
                        ratio,
                    })
                    .collect(),
            }))
        }
    }
}

pub(crate) fn main_vertical(
    main: Group,
    others: Vec<Group>,
    mut next_split: impl FnMut() -> SplitId,
) -> Node {
    if others.is_empty() {
        return main.into_node();
    }
    let right_id = next_split();
    let Some(right) = equal_split(right_id, Direction::Horizontal, others) else {
        return main.into_node();
    };
    Node::Split(Split {
        id: next_split(),
        direction: Direction::Vertical,
        children: vec![
            Child {
                node: main.into_node(),
                ratio: 0.5,
            },
            Child {
                node: right,
                ratio: 0.5,
            },
        ],
    })
}

pub(crate) fn tiled(slots: Vec<Group>, mut next_split: impl FnMut() -> SplitId) -> Option<Node> {
    let n = slots.len();
    match n {
        0 => return None,
        1 => return slots.into_iter().next().map(Group::into_node),
        _ => {}
    }
    let mut rows = 1usize;
    let mut cols = 1usize;
    while rows * cols < n {
        if cols <= rows {
            cols += 1;
        } else {
            rows += 1;
        }
    }
    if rows == 1 {
        return equal_split(next_split(), Direction::Vertical, slots);
    }
    let row_ratio = 1.0 / rows as f32;
    let mut remaining = slots.into_iter();
    let mut row_children = Vec::with_capacity(rows);
    for row in 0..rows {
        let in_row = if row < rows - 1 {
            cols
        } else {
            n - cols * (rows - 1)
        };
        let row_slots: Vec<Group> = remaining.by_ref().take(in_row).collect();
        let row_id = next_split();
        if let Some(node) = equal_split(row_id, Direction::Vertical, row_slots) {
            row_children.push(Child {
                node,
                ratio: row_ratio,
            });
        }
    }
    Some(Node::Split(Split {
        id: next_split(),
        direction: Direction::Horizontal,
        children: row_children,
    }))
}

pub(crate) fn swap_slots<'a>(roots: impl Iterator<Item = &'a mut Node>, a: SlotId, b: SlotId) {
    let mut leaves = Vec::new();
    for root in roots {
        root.collect_leaves_mut(&mut leaves);
    }
    let mut swapped = leaves
        .into_iter()
        .filter(|leaf| leaf.is_slot(a) || leaf.is_slot(b));
    if let (Some(first), Some(second)) = (swapped.next(), swapped.next()) {
        std::mem::swap(first, second);
    }
}

pub(crate) struct Closed {
    pub(crate) node: Option<Node>,
    pub(crate) closed: bool,
    pub(crate) focus: Option<SlotId>,
    pub(crate) slot: Option<Group>,
}

impl Node {
    pub fn leaf_count(&self) -> usize {
        match self {
            Node::Pane(_) | Node::Group(_) => 1,
            Node::Split(split) => split.children.iter().map(|c| c.node.leaf_count()).sum(),
        }
    }

    pub fn contains(&self, id: SlotId) -> bool {
        self.slot(id).is_some()
    }

    pub fn as_slot(&self) -> Option<Slot<'_>> {
        match self {
            Node::Pane(pane) => Some(Slot {
                id: pane.slot,
                panes: std::slice::from_ref(pane),
                active: 0,
            }),
            Node::Group(group) => Some(group.as_slot()),
            Node::Split(_) => None,
        }
    }

    fn is_slot(&self, id: SlotId) -> bool {
        self.as_slot().is_some_and(|slot| slot.id == id)
    }

    pub fn slot(&self, id: SlotId) -> Option<Slot<'_>> {
        match self {
            Node::Split(split) => split.children.iter().find_map(|c| c.node.slot(id)),
            leaf => leaf.as_slot().filter(|slot| slot.id == id),
        }
    }

    fn slot_node_mut(&mut self, id: SlotId) -> Option<&mut Node> {
        if self.is_slot(id) {
            return Some(self);
        }
        match self {
            Node::Split(split) => split
                .children
                .iter_mut()
                .find_map(|c| c.node.slot_node_mut(id)),
            Node::Pane(_) | Node::Group(_) => None,
        }
    }

    fn take_node(&mut self) -> Node {
        std::mem::replace(
            self,
            Node::Split(Split {
                id: SplitId(0),
                direction: Direction::Horizontal,
                children: Vec::new(),
            }),
        )
    }

    pub(crate) fn edit_slot<T>(
        &mut self,
        id: SlotId,
        edit: impl FnOnce(&mut Group) -> T,
    ) -> Option<T> {
        let held = self.slot_node_mut(id)?;
        let mut group = match held.take_node() {
            Node::Pane(pane) => Group::alone(pane),
            Node::Group(group) => group,
            split @ Node::Split(_) => {
                *held = split;
                return None;
            }
        };
        let edited = edit(&mut group);
        *held = group.into_node();
        Some(edited)
    }

    pub fn slots(&self) -> Vec<Slot<'_>> {
        let mut out = Vec::new();
        self.collect_slots(&mut out);
        out
    }

    fn collect_slots<'a>(&'a self, out: &mut Vec<Slot<'a>>) {
        match self {
            Node::Split(split) => {
                for child in &split.children {
                    child.node.collect_slots(out);
                }
            }
            leaf => out.extend(leaf.as_slot()),
        }
    }

    pub(crate) fn panes_mut(&mut self) -> Vec<&mut Pane> {
        let mut out = Vec::new();
        self.collect_panes_mut(&mut out);
        out
    }

    fn collect_panes_mut<'a>(&'a mut self, out: &mut Vec<&'a mut Pane>) {
        match self {
            Node::Pane(pane) => out.push(pane),
            Node::Group(group) => out.extend(&mut group.panes),
            Node::Split(split) => {
                for child in &mut split.children {
                    child.node.collect_panes_mut(out);
                }
            }
        }
    }

    pub fn slot_ids(&self) -> Vec<SlotId> {
        self.slots().into_iter().map(|slot| slot.id).collect()
    }

    pub fn first_slot(&self) -> Option<Slot<'_>> {
        match self {
            Node::Split(split) => split.children.first().and_then(|c| c.node.first_slot()),
            leaf => leaf.as_slot(),
        }
    }

    pub fn last_slot(&self) -> Option<Slot<'_>> {
        match self {
            Node::Split(split) => split.children.last().and_then(|c| c.node.last_slot()),
            leaf => leaf.as_slot(),
        }
    }

    pub fn split(&self, id: SplitId) -> Option<&Split> {
        match self {
            Node::Pane(_) | Node::Group(_) => None,
            Node::Split(split) if split.id == id => Some(split),
            Node::Split(split) => split.children.iter().find_map(|c| c.node.split(id)),
        }
    }

    pub fn split_mut(&mut self, id: SplitId) -> Option<&mut Split> {
        if matches!(self, Node::Split(split) if split.id == id) {
            return match self {
                Node::Split(split) => Some(split),
                Node::Pane(_) | Node::Group(_) => None,
            };
        }
        match self {
            Node::Pane(_) | Node::Group(_) => None,
            Node::Split(split) => split.children.iter_mut().find_map(|c| c.node.split_mut(id)),
        }
    }

    pub fn split_ids(&self) -> Vec<SplitId> {
        let mut out = Vec::new();
        self.collect_split_ids(&mut out);
        out
    }

    fn collect_split_ids(&self, out: &mut Vec<SplitId>) {
        if let Node::Split(split) = self {
            out.push(split.id);
            for child in &split.children {
                child.node.collect_split_ids(out);
            }
        }
    }

    pub(crate) fn into_slots(self) -> Vec<Group> {
        let mut out = Vec::new();
        self.drain_slots(&mut out);
        out
    }

    fn drain_slots(self, out: &mut Vec<Group>) {
        match self {
            Node::Pane(pane) => out.push(Group::alone(pane)),
            Node::Group(group) => out.push(group),
            Node::Split(split) => {
                for child in split.children {
                    child.node.drain_slots(out);
                }
            }
        }
    }

    pub(crate) fn split_at_slot(
        &mut self,
        target: SlotId,
        direction: Direction,
        added: Group,
        next_split: &mut impl FnMut() -> SplitId,
    ) -> Result<(), Group> {
        if self.is_slot(target) {
            let old = self.take_node();
            *self = new_split(next_split(), direction, old, added.into_node());
            return Ok(());
        }
        let Node::Split(split) = self else {
            return Err(added);
        };
        if split.direction == direction
            && let Some(idx) = split.children.iter().position(|c| c.node.is_slot(target))
        {
            insert_sibling(&mut split.children, idx, added);
            return Ok(());
        }
        let mut carried = added;
        for child in &mut split.children {
            match child
                .node
                .split_at_slot(target, direction, carried, next_split)
            {
                Ok(()) => return Ok(()),
                Err(back) => carried = back,
            }
        }
        Err(carried)
    }

    pub(crate) fn split_first_leaf(
        &mut self,
        direction: Direction,
        added: Group,
        next_split: &mut impl FnMut() -> SplitId,
    ) {
        let Node::Split(split) = self else {
            let old = self.take_node();
            *self = new_split(next_split(), direction, old, added.into_node());
            return;
        };
        if split.direction == direction
            && split
                .children
                .first()
                .is_some_and(|c| c.node.as_slot().is_some())
        {
            insert_sibling(&mut split.children, 0, added);
            return;
        }
        if let Some(first) = split.children.first_mut() {
            first.node.split_first_leaf(direction, added, next_split);
        }
    }

    fn collect_leaves_mut<'a>(&'a mut self, out: &mut Vec<&'a mut Node>) {
        match self {
            Node::Split(split) => {
                for child in &mut split.children {
                    child.node.collect_leaves_mut(out);
                }
            }
            leaf => out.push(leaf),
        }
    }

    pub(crate) fn close_slot(self, target: SlotId) -> Closed {
        match self {
            leaf @ (Node::Pane(_) | Node::Group(_)) if leaf.is_slot(target) => Closed {
                node: None,
                closed: true,
                focus: None,
                slot: leaf.into_slots().pop(),
            },
            leaf @ (Node::Pane(_) | Node::Group(_)) => Closed {
                node: Some(leaf),
                closed: false,
                focus: None,
                slot: None,
            },
            Node::Split(Split {
                id,
                direction,
                children,
            }) => {
                let mut kept: Vec<Child> = Vec::with_capacity(children.len());
                let mut closed = false;
                let mut closed_idx = None;
                let mut removed_ratio = 0.0_f32;
                let mut focus = None;
                let mut removed_slot = None;
                for (i, child) in children.into_iter().enumerate() {
                    if closed {
                        kept.push(child);
                        continue;
                    }
                    let ratio = child.ratio;
                    let result = child.node.close_slot(target);
                    if result.closed {
                        closed = true;
                        closed_idx = Some(i);
                        focus = result.focus;
                        removed_slot = result.slot;
                        match result.node {
                            Some(node) => kept.push(Child { node, ratio }),
                            None => removed_ratio = ratio,
                        }
                    } else if let Some(node) = result.node {
                        kept.push(Child { node, ratio });
                    }
                }
                if !closed {
                    return Closed {
                        node: Some(Node::Split(Split {
                            id,
                            direction,
                            children: kept,
                        })),
                        closed: false,
                        focus: None,
                        slot: None,
                    };
                }
                if focus.is_none()
                    && let Some(idx) = closed_idx
                {
                    focus = if idx > 0 {
                        kept.get(idx - 1)
                            .and_then(|c| c.node.last_slot())
                            .map(|slot| slot.id)
                    } else {
                        kept.first()
                            .and_then(|c| c.node.first_slot())
                            .map(|slot| slot.id)
                    };
                }
                match kept.len() {
                    0 => Closed {
                        node: None,
                        closed: true,
                        focus: None,
                        slot: removed_slot,
                    },
                    1 => Closed {
                        node: kept.into_iter().next().map(|c| c.node),
                        closed: true,
                        focus,
                        slot: removed_slot,
                    },
                    _ => {
                        if removed_ratio > 0.0 {
                            redistribute_equal(&mut kept, removed_ratio);
                        } else {
                            normalize_ratios(&mut kept);
                        }
                        Closed {
                            node: Some(Node::Split(Split {
                                id,
                                direction,
                                children: kept,
                            })),
                            closed: true,
                            focus,
                            slot: removed_slot,
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn remove_slot(self, target: SlotId) -> (Option<Node>, Option<Group>) {
        match self {
            leaf @ (Node::Pane(_) | Node::Group(_)) if leaf.is_slot(target) => {
                (None, leaf.into_slots().pop())
            }
            leaf @ (Node::Pane(_) | Node::Group(_)) => (Some(leaf), None),
            Node::Split(Split {
                id,
                direction,
                children,
            }) => {
                let mut kept = Vec::with_capacity(children.len());
                let mut removed_ratio = 0.0_f32;
                let mut removed = None;
                for child in children {
                    let ratio = child.ratio;
                    let (node, slot) = child.node.remove_slot(target);
                    if slot.is_some() {
                        removed = slot;
                    }
                    match node {
                        Some(node) => kept.push(Child { node, ratio }),
                        None => removed_ratio += ratio,
                    }
                }
                if removed.is_none() {
                    return (
                        Some(Node::Split(Split {
                            id,
                            direction,
                            children: kept,
                        })),
                        None,
                    );
                }
                let node = match kept.len() {
                    0 => None,
                    1 => kept.into_iter().next().map(|c| c.node),
                    _ => {
                        if removed_ratio > 0.0 {
                            redistribute_equal(&mut kept, removed_ratio);
                        } else {
                            normalize_ratios(&mut kept);
                        }
                        Some(Node::Split(Split {
                            id,
                            direction,
                            children: kept,
                        }))
                    }
                };
                (node, removed)
            }
        }
    }

    pub(crate) fn equalize(&mut self) {
        if let Node::Split(split) = self {
            let n = split.children.len();
            let equal = 1.0 / n as f32;
            for (i, child) in split.children.iter_mut().enumerate() {
                child.ratio = if i == n - 1 {
                    1.0 - equal * (n - 1) as f32
                } else {
                    equal
                };
                child.node.equalize();
            }
        }
    }
}
