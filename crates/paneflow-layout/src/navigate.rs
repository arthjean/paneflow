use crate::ids::SlotId;
use crate::model::{Direction, Node, Tab};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toward {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Next,
    Previous,
}

impl Step {
    pub fn from(self, index: usize, count: usize, wrap: bool) -> Option<usize> {
        let last = count.checked_sub(1)?;
        match self {
            Self::Next if index < last => Some(index + 1),
            Self::Previous if index > 0 => Some((index - 1).min(last)),
            Self::Next if wrap && index != 0 => Some(0),
            Self::Previous if wrap && last != 0 => Some(last),
            _ => None,
        }
    }
}

const ROUNDING: f64 = 1e-6;

#[derive(Debug, Clone, Copy)]
struct Area {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Area {
    const WHOLE_TAB: Self = Self {
        x: 0.0,
        y: 0.0,
        width: 1.0,
        height: 1.0,
    };

    fn gap_to(self, other: Self, toward: Toward) -> f64 {
        match toward {
            Toward::Left => self.x - (other.x + other.width),
            Toward::Right => other.x - (self.x + self.width),
            Toward::Up => self.y - (other.y + other.height),
            Toward::Down => other.y - (self.y + self.height),
        }
    }

    fn is_beside(self, other: Self, toward: Toward) -> bool {
        let overlap = match toward {
            Toward::Left | Toward::Right => {
                (self.y + self.height).min(other.y + other.height) - self.y.max(other.y)
            }
            Toward::Up | Toward::Down => {
                (self.x + self.width).min(other.x + other.width) - self.x.max(other.x)
            }
        };
        overlap > ROUNDING
    }

    fn distance_to(self, other: Self) -> f64 {
        (self.x - other.x).powi(2) + (self.y - other.y).powi(2)
    }

    fn past_the_far_edge(self, toward: Toward) -> Self {
        let (x, y) = match toward {
            Toward::Left => (1.0, 0.0),
            Toward::Right => (-1.0, 0.0),
            Toward::Up => (0.0, 1.0),
            Toward::Down => (0.0, -1.0),
        };
        Self {
            x: self.x + x,
            y: self.y + y,
            ..self
        }
    }
}

fn place(node: &Node, whole: Area, placed: &mut Vec<(SlotId, Area)>) {
    let Node::Split(split) = node else {
        placed.extend(node.as_slot().map(|slot| (slot.id, whole)));
        return;
    };
    let total: f64 = split.children.iter().map(|child| child.ratio as f64).sum();
    let mut taken = 0.0;
    for child in &split.children {
        let share = child.ratio as f64 / total;
        let area = match split.direction {
            Direction::Vertical => Area {
                x: whole.x + whole.width * taken,
                width: whole.width * share,
                ..whole
            },
            Direction::Horizontal => Area {
                y: whole.y + whole.height * taken,
                height: whole.height * share,
                ..whole
            },
        };
        taken += share;
        place(&child.node, area, placed);
    }
}

struct Found {
    slot: SlotId,
    beside: bool,
    gap: f64,
    seen: Option<usize>,
    distance: f64,
}

impl Found {
    fn is_at_least_as_good_as(&self, other: &Self) -> bool {
        if self.beside != other.beside {
            return self.beside;
        }
        if self.beside {
            if (self.gap - other.gap).abs() > ROUNDING {
                return self.gap < other.gap;
            }
            if self.seen != other.seen {
                return self.seen > other.seen;
            }
        }
        self.distance <= other.distance
    }
}

impl Tab {
    fn shown_places(&self) -> Vec<(SlotId, Area)> {
        let mut placed = Vec::new();
        if let Some(root) = &self.root {
            place(root, Area::WHOLE_TAB, &mut placed);
        }
        for layer in self.floating.iter().filter(|layer| !layer.minimized) {
            let bounds = layer.bounds;
            let area = Area {
                x: bounds.x as f64,
                y: bounds.y as f64,
                width: bounds.width as f64,
                height: bounds.height as f64,
            };
            place(&layer.root, area, &mut placed);
        }
        placed
    }

    pub fn slot_toward(
        &self,
        from: SlotId,
        toward: Toward,
        wrap: bool,
        seen: impl Fn(SlotId) -> Option<usize>,
    ) -> Option<SlotId> {
        let placed = self.shown_places();
        let (_, origin) = *placed.iter().find(|(slot, _)| *slot == from)?;
        let nearest = |origin: Area| {
            let mut best: Option<Found> = None;
            for (slot, area) in placed.iter().filter(|(slot, _)| *slot != from) {
                let gap = origin.gap_to(*area, toward);
                if gap < -ROUNDING {
                    continue;
                }
                let found = Found {
                    slot: *slot,
                    beside: origin.is_beside(*area, toward),
                    gap: gap.max(0.0),
                    seen: seen(*slot),
                    distance: origin.distance_to(*area),
                };
                if best
                    .as_ref()
                    .is_none_or(|best| found.is_at_least_as_good_as(best))
                {
                    best = Some(found);
                }
            }
            best.map(|found| found.slot)
        };
        nearest(origin).or_else(|| {
            wrap.then(|| nearest(origin.past_the_far_edge(toward)))
                .flatten()
        })
    }

    pub fn slot_after(&self, from: SlotId, step: Step, wrap: bool) -> Option<SlotId> {
        let placed = self.shown_places();
        let index = placed.iter().position(|(slot, _)| *slot == from)?;
        let next = step.from(index, placed.len(), wrap)?;
        Some(placed[next].0)
    }

    pub fn seen_rank(&self, slot: SlotId) -> Option<usize> {
        self.focus_order.iter().position(|known| *known == slot)
    }
}
