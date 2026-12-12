use gpui::{App, Bounds, Entity, Pixels, point, px, size};

use crate::pane::Pane;

use super::tree::{LayoutTree, MIN_PANE_SIZE, SplitDirection};

pub(crate) fn flex_sizes(main: f32, ratios: &[f32], gap: f32, min: f32) -> Vec<f32> {
    let count = ratios.len();
    if count == 0 {
        return Vec::new();
    }
    let total: f32 = ratios.iter().sum();
    let bases: Vec<f32> = ratios
        .iter()
        .map(|ratio| {
            if total > 0.0 {
                ratio / total * main
            } else {
                main / count as f32
            }
        })
        .collect();
    let inner = main - gap * count.saturating_sub(1) as f32;
    let mut sizes = bases.clone();
    let mut frozen = vec![false; count];
    while frozen.iter().any(|frozen| !frozen) {
        let fixed: f32 = (0..count).filter(|&i| frozen[i]).map(|i| sizes[i]).sum();
        let open: Vec<usize> = (0..count).filter(|&i| !frozen[i]).collect();
        let flexible: f32 = open.iter().map(|&i| bases[i]).sum();
        let free = inner - fixed - flexible;
        let mut violation = 0.0;
        for &i in &open {
            let target = if free >= 0.0 {
                bases[i] + free / open.len() as f32
            } else if flexible > 0.0 {
                bases[i] + free * bases[i] / flexible
            } else {
                bases[i]
            };
            let clamped = target.max(min);
            violation += clamped - target;
            sizes[i] = clamped;
        }
        if violation > f32::EPSILON {
            for &i in &open {
                if sizes[i] <= min {
                    frozen[i] = true;
                }
            }
        } else {
            break;
        }
    }
    sizes
}

impl LayoutTree {
    pub(crate) fn pane_frames(
        &self,
        bounds: Bounds<Pixels>,
        divider_px: f32,
        cx: &App,
    ) -> Vec<(Entity<Pane>, Bounds<Pixels>)> {
        let mut frames = Vec::new();
        self.collect_frames(bounds, divider_px, cx, &mut frames);
        frames
    }

    fn collect_frames(
        &self,
        bounds: Bounds<Pixels>,
        divider_px: f32,
        cx: &App,
        frames: &mut Vec<(Entity<Pane>, Bounds<Pixels>)>,
    ) {
        if !self.has_docked_panes(cx) {
            return;
        }
        match self {
            LayoutTree::Leaf(pane) => frames.push((pane.clone(), bounds)),
            LayoutTree::Container {
                direction,
                children,
                ..
            } => {
                let docked: Vec<_> = children
                    .iter()
                    .filter(|child| child.node.has_docked_panes(cx))
                    .collect();
                let ratios: Vec<f32> = docked.iter().map(|child| child.ratio.get()).collect();
                let main = match direction {
                    SplitDirection::Vertical => bounds.size.width.as_f32(),
                    SplitDirection::Horizontal => bounds.size.height.as_f32(),
                };
                let sizes = flex_sizes(main, &ratios, divider_px, MIN_PANE_SIZE);
                let mut offset = 0.0;
                for (child, extent) in docked.iter().zip(sizes) {
                    let frame = match direction {
                        SplitDirection::Vertical => Bounds {
                            origin: point(bounds.origin.x + px(offset), bounds.origin.y),
                            size: size(px(extent), bounds.size.height),
                        },
                        SplitDirection::Horizontal => Bounds {
                            origin: point(bounds.origin.x, bounds.origin.y + px(offset)),
                            size: size(bounds.size.width, px(extent)),
                        },
                    };
                    child.node.collect_frames(frame, divider_px, cx, frames);
                    offset += extent + divider_px;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(actual: &[f32], expected: &[f32]) -> bool {
        actual.len() == expected.len()
            && actual
                .iter()
                .zip(expected)
                .all(|(actual, expected)| (actual - expected).abs() < 0.01)
    }

    #[test]
    fn flex_sizes_share_the_space_left_by_the_dividers_in_proportion_to_the_ratios() {
        let sizes = flex_sizes(1008.0, &[0.5, 0.25, 0.25], 8.0, 80.0);
        assert!(close(&sizes, &[496.0, 248.0, 248.0]), "{sizes:?}");
    }

    #[test]
    fn flex_sizes_hold_a_child_at_the_minimum_and_shrink_the_others() {
        let sizes = flex_sizes(400.0, &[0.9, 0.1], 0.0, 80.0);
        assert!(close(&sizes, &[320.0, 80.0]), "{sizes:?}");
    }

    #[test]
    fn flex_sizes_of_unnormalized_ratios_match_their_normalized_share() {
        let sizes = flex_sizes(600.0, &[1.0, 2.0], 0.0, 80.0);
        assert!(close(&sizes, &[200.0, 400.0]), "{sizes:?}");
    }

    #[test]
    fn flex_sizes_of_no_child_is_empty() {
        assert!(flex_sizes(600.0, &[], 8.0, 80.0).is_empty());
    }
}
