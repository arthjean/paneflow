use gpui::{Bounds, Pixels, Point, Size, point, px, size};
use paneflow_layout::{Direction, Edge, Node, Op, PaneId, Tab};

use super::geometry::{dock_anchor, floated, frame_of};

const ASSUMED_TAB: Size<Pixels> = Size {
    width: px(1280.),
    height: px(800.),
};

fn collect_frames(node: &Node, frame: Bounds<Pixels>, frames: &mut Vec<(PaneId, Bounds<Pixels>)>) {
    let split = match node {
        Node::Pane(pane) => {
            frames.push((pane.id, frame));
            return;
        }
        Node::Split(split) => split,
    };
    let total: f32 = split.children.iter().map(|child| child.ratio).sum();
    let mut at = frame.origin;
    for child in &split.children {
        let share = child.ratio / total.max(f32::EPSILON);
        let part = match split.direction {
            Direction::Vertical => size(frame.size.width * share, frame.size.height),
            Direction::Horizontal => size(frame.size.width, frame.size.height * share),
        };
        collect_frames(
            &child.node,
            Bounds {
                origin: at,
                size: part,
            },
            frames,
        );
        at = match split.direction {
            Direction::Vertical => point(at.x + part.width, at.y),
            Direction::Horizontal => point(at.x, at.y + part.height),
        };
    }
}

pub(crate) fn toggle_op(tab: &Tab, pane: PaneId) -> Option<Op> {
    let mut tiled = Vec::new();
    if let Some(root) = &tab.root {
        let whole = Bounds {
            origin: Point::default(),
            size: ASSUMED_TAB,
        };
        collect_frames(root, whole, &mut tiled);
    }
    if let Some(layer) = tab.layer_of(pane) {
        return Some(
            match dock_anchor(frame_of(layer.bounds, ASSUMED_TAB), &tiled) {
                Some((target, direction)) => Op::MovePane {
                    pane,
                    target: *target,
                    direction,
                    edge: Edge::After,
                },
                None => Op::DockPane { pane },
            },
        );
    }
    if tiled.len() < 2 {
        return None;
    }
    let (_, frame) = tiled.iter().find(|(known, _)| *known == pane)?;
    let taken = tab
        .floating
        .iter()
        .filter(|layer| !layer.minimized)
        .map(|layer| layer.bounds);
    Some(Op::FloatPane {
        pane,
        bounds: floated(*frame, ASSUMED_TAB, taken),
    })
}
