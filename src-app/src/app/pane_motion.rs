use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, Bounds, Context, Edges, EntityId, IntoElement, ParentElement, Pixels, Size, Styled,
    Window, div, point,
};

use crate::PaneFlowApp;
use crate::app::pane_rearrange::{ids_of, lerp_bounds, placed};
use crate::layout::{LayoutTree, PaneDensity};

pub(crate) const PANE_ARRIVAL_SCALE: f32 = 0.87;
pub(crate) const PANE_ARRIVAL_FADE: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ShownPane {
    pub(crate) id: EntityId,
    pub(crate) frame: Bounds<Pixels>,
    pub(crate) opacity: f32,
}

struct Transition {
    from: HashMap<EntityId, Bounds<Pixels>>,
    started: Instant,
}

#[derive(Clone, Copy)]
struct ZoomMotion {
    pane: EntityId,
    from: f32,
    target: f32,
    started: Instant,
}

pub(crate) struct PaneMotion {
    tab: u64,
    grid: Bounds<Pixels>,
    slots: Vec<(EntityId, Bounds<Pixels>)>,
    zoomed: Option<EntityId>,
    transition: Option<Transition>,
    arrivals: HashMap<EntityId, Instant>,
    zoom: Option<ZoomMotion>,
}

fn eased(elapsed: Duration, reduce_motion: bool) -> f32 {
    crate::app::pane_rearrange::motion_progress(elapsed, reduce_motion)
}

fn faded_in(elapsed: Duration, reduce_motion: bool) -> f32 {
    if reduce_motion {
        return 1.;
    }
    (elapsed.as_secs_f32() / PANE_ARRIVAL_FADE.as_secs_f32()).clamp(0., 1.)
}

pub(crate) fn scaled_about_center(frame: Bounds<Pixels>, scale: f32) -> Bounds<Pixels> {
    let size = Size {
        width: frame.size.width * scale,
        height: frame.size.height * scale,
    };
    Bounds {
        origin: point(
            frame.origin.x + (frame.size.width - size.width) / 2.,
            frame.origin.y + (frame.size.height - size.height) / 2.,
        ),
        size,
    }
}

impl ZoomMotion {
    fn value(&self, now: Instant, reduce_motion: bool) -> f32 {
        let t = eased(now.saturating_duration_since(self.started), reduce_motion);
        self.from + (self.target - self.from) * t
    }
}

impl PaneMotion {
    pub(crate) fn settled(
        tab: u64,
        grid: Bounds<Pixels>,
        slots: Vec<(EntityId, Bounds<Pixels>)>,
        zoomed: Option<EntityId>,
    ) -> Self {
        Self {
            tab,
            grid,
            slots,
            zoomed,
            transition: None,
            arrivals: HashMap::new(),
            zoom: None,
        }
    }

    fn zoom_value(&self, now: Instant, reduce_motion: bool) -> Option<(EntityId, f32)> {
        match self.zoom {
            Some(zoom) => Some((zoom.pane, zoom.value(now, reduce_motion))),
            None => self.zoomed.map(|pane| (pane, 1.)),
        }
    }

    fn slot_shown(
        &self,
        id: EntityId,
        slot: Bounds<Pixels>,
        now: Instant,
        reduce_motion: bool,
    ) -> Bounds<Pixels> {
        let Some(transition) = &self.transition else {
            return slot;
        };
        let t = eased(
            now.saturating_duration_since(transition.started),
            reduce_motion,
        );
        transition
            .from
            .get(&id)
            .map_or(slot, |from| lerp_bounds(*from, slot, t))
    }

    pub(crate) fn advance(
        previous: Option<Self>,
        tab: u64,
        grid: Bounds<Pixels>,
        slots: Vec<(EntityId, Bounds<Pixels>)>,
        zoomed: Option<EntityId>,
        now: Instant,
        reduce_motion: bool,
    ) -> Self {
        let Some(mut motion) = previous.filter(|motion| motion.tab == tab && motion.grid == grid)
        else {
            return Self::settled(tab, grid, slots, zoomed);
        };
        if slots != motion.slots {
            let from = motion
                .slots
                .iter()
                .map(|(id, slot)| (*id, motion.slot_shown(*id, *slot, now, reduce_motion)))
                .collect();
            if zoomed.is_none() && !motion.slots.is_empty() {
                for (id, _) in &slots {
                    if !motion.slots.iter().any(|(known, _)| known == id) {
                        motion.arrivals.insert(*id, now);
                    }
                }
            }
            motion.transition = Some(Transition { from, started: now });
        }
        if zoomed != motion.zoomed {
            let current = motion.zoom_value(now, reduce_motion);
            motion.zoom = match zoomed {
                Some(pane) => Some(ZoomMotion {
                    pane,
                    from: current
                        .filter(|(shown, _)| *shown == pane)
                        .map_or(0., |(_, value)| value),
                    target: 1.,
                    started: now,
                }),
                None => current.map(|(pane, value)| ZoomMotion {
                    pane,
                    from: value,
                    target: 0.,
                    started: now,
                }),
            };
        }
        motion.slots = slots;
        motion.zoomed = zoomed;
        motion.settle(now, reduce_motion);
        motion
    }

    fn settle(&mut self, now: Instant, reduce_motion: bool) {
        let done =
            |started: Instant| eased(now.saturating_duration_since(started), reduce_motion) >= 1.;
        if self
            .transition
            .as_ref()
            .is_some_and(|transition| done(transition.started))
        {
            self.transition = None;
        }
        let slots = &self.slots;
        self.arrivals.retain(|id, started| {
            slots.iter().any(|(known, _)| known == id)
                && !(done(*started)
                    && faded_in(now.saturating_duration_since(*started), reduce_motion) >= 1.)
        });
        if self.zoom.is_some_and(|zoom| done(zoom.started)) {
            self.zoom = None;
        }
    }

    pub(crate) fn animating(&self) -> bool {
        self.transition.is_some() || !self.arrivals.is_empty() || self.zoom.is_some()
    }

    pub(crate) fn shown(&self, now: Instant, reduce_motion: bool) -> Vec<ShownPane> {
        let zoom = self.zoom_value(now, reduce_motion);
        let mut shown = Vec::with_capacity(self.slots.len());
        let mut on_top = None;
        for (id, slot) in &self.slots {
            let mut frame = self.slot_shown(*id, *slot, now, reduce_motion);
            let mut opacity = 1.;
            if let Some(started) = self.arrivals.get(id) {
                let elapsed = now.saturating_duration_since(*started);
                let scale =
                    PANE_ARRIVAL_SCALE + (1. - PANE_ARRIVAL_SCALE) * eased(elapsed, reduce_motion);
                frame = scaled_about_center(frame, scale);
                opacity = faded_in(elapsed, reduce_motion);
            }
            match zoom {
                Some((pane, value)) if pane == *id => {
                    on_top = Some(ShownPane {
                        id: *id,
                        frame: lerp_bounds(frame, self.grid, value),
                        opacity,
                    });
                    continue;
                }
                Some((_, value)) => opacity *= 1. - value,
                None => {}
            }
            shown.push(ShownPane {
                id: *id,
                frame,
                opacity,
            });
        }
        shown.extend(on_top);
        shown
    }
}

fn zoomed_pane(root: Option<&LayoutTree>) -> Option<EntityId> {
    match root? {
        LayoutTree::Leaf(pane) => Some(pane.entity_id()),
        LayoutTree::Container { .. } => None,
    }
}

impl PaneFlowApp {
    pub(crate) fn animated_pane_grid(
        &mut self,
        density: PaneDensity,
        grid_edges: Edges<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let previous = self.pane_motion.take();
        let grid = self.pane_grid_bounds.get()?;
        if self.settings_section.is_some() || self.pending_split_palette().is_some() {
            return None;
        }
        let tab = self.active_workspace()?.active_tab();
        let full = tab.saved_layout.as_ref().or(tab.root.as_ref())?;
        let zoomed = tab
            .saved_layout
            .as_ref()
            .and_then(|_| zoomed_pane(tab.root.as_ref()));
        let still = self.pane_rearrange.is_some()
            || full.divider_drag_active()
            || tab
                .root
                .as_ref()
                .is_some_and(LayoutTree::divider_drag_active);
        let tab_id = tab.id;
        let panes = full.pane_frames(grid, density.divider_px(), cx);
        let slots = ids_of(&panes);
        let reduce_motion = crate::ui_primitives::reduce_motion();
        let now = Instant::now();
        let motion = if still {
            PaneMotion::settled(tab_id, grid, slots, zoomed)
        } else {
            PaneMotion::advance(previous, tab_id, grid, slots, zoomed, now, reduce_motion)
        };
        if !motion.animating() {
            self.pane_motion = Some(motion);
            return None;
        }
        window.request_animation_frame();
        full.sync_card_frames(density, grid_edges, None, cx);
        let mut element = div().relative().size_full();
        for shown in motion.shown(now, reduce_motion) {
            let Some((pane, _)) = panes.iter().find(|(pane, _)| pane.entity_id() == shown.id)
            else {
                continue;
            };
            element = element.child(
                placed(shown.frame, grid.origin)
                    .opacity(shown.opacity)
                    .child(pane.clone()),
            );
        }
        self.pane_motion = Some(motion);
        Some(element.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use gpui::{px, size};

    use super::*;

    fn frame(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(x), px(y)),
            size: size(px(w), px(h)),
        }
    }

    fn id(n: u64) -> EntityId {
        EntityId::from(n)
    }

    fn grid() -> Bounds<Pixels> {
        frame(0., 0., 1000., 600.)
    }

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn a_split_moves_the_old_pane_and_grows_the_new_one_from_87_percent() {
        let start = Instant::now();
        let before = PaneMotion::settled(7, grid(), vec![(id(1), grid())], None);
        let left = frame(0., 0., 496., 600.);
        let right = frame(504., 0., 496., 600.);
        let motion = PaneMotion::advance(
            Some(before),
            7,
            grid(),
            vec![(id(1), left), (id(2), right)],
            None,
            start,
            false,
        );
        assert!(motion.animating());
        let first = motion.shown(start, false);
        assert_eq!(first[0].frame, grid());
        assert_eq!(first[1].frame, scaled_about_center(right, 0.87));
        assert_eq!(first[1].opacity, 0.);
        let half = motion.shown(at(start, 50), false);
        assert!((half[1].opacity - 0.5).abs() < 1e-4, "{}", half[1].opacity);
        let end = motion.shown(at(start, 180), false);
        assert_eq!(end[0].frame, left);
        assert_eq!(end[1].frame, right);
        assert_eq!(end[1].opacity, 1.);
    }

    #[test]
    fn a_closed_pane_vanishes_and_its_neighbour_fills_the_space() {
        let start = Instant::now();
        let left = frame(0., 0., 496., 600.);
        let right = frame(504., 0., 496., 600.);
        let before = PaneMotion::settled(7, grid(), vec![(id(1), left), (id(2), right)], None);
        let motion = PaneMotion::advance(
            Some(before),
            7,
            grid(),
            vec![(id(2), grid())],
            None,
            start,
            false,
        );
        let first = motion.shown(start, false);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].frame, right);
        assert_eq!(first[0].opacity, 1.);
        assert_eq!(motion.shown(at(start, 180), false)[0].frame, grid());
    }

    #[test]
    fn maximizing_grows_the_pane_to_the_grid_and_fades_the_others() {
        let start = Instant::now();
        let left = frame(0., 0., 496., 600.);
        let right = frame(504., 0., 496., 600.);
        let slots = vec![(id(1), left), (id(2), right)];
        let before = PaneMotion::settled(7, grid(), slots.clone(), None);
        let motion = PaneMotion::advance(
            Some(before),
            7,
            grid(),
            slots.clone(),
            Some(id(2)),
            start,
            false,
        );
        assert!(motion.animating());
        let first = motion.shown(start, false);
        assert_eq!(first.last().map(|shown| shown.id), Some(id(2)));
        assert_eq!(first[1].frame, right);
        assert_eq!(first[0].opacity, 1.);
        let half = motion.shown(at(start, 90), false);
        assert!(
            (half[0].opacity - 0.125).abs() < 1e-4,
            "{}",
            half[0].opacity
        );
        let end = motion.shown(at(start, 180), false);
        assert_eq!(end[1].frame, grid());
        assert_eq!(end[0].opacity, 0.);
        let settled = PaneMotion::advance(
            Some(motion),
            7,
            grid(),
            slots,
            Some(id(2)),
            at(start, 200),
            false,
        );
        assert!(!settled.animating());
    }

    #[test]
    fn restoring_shrinks_the_pane_back_and_fades_the_others_in_without_an_arrival() {
        let start = Instant::now();
        let left = frame(0., 0., 496., 600.);
        let right = frame(504., 0., 496., 600.);
        let slots = vec![(id(1), left), (id(2), right)];
        let zoomed = PaneMotion::settled(7, grid(), slots.clone(), Some(id(2)));
        let motion = PaneMotion::advance(Some(zoomed), 7, grid(), slots, None, start, false);
        let first = motion.shown(start, false);
        assert_eq!(first[1].frame, grid());
        assert_eq!(first[0].opacity, 0.);
        assert_eq!(first[0].frame, left);
        let end = motion.shown(at(start, 180), false);
        assert_eq!(end[1].frame, right);
        assert_eq!(end[0].opacity, 1.);
    }

    #[test]
    fn a_new_tab_a_resized_window_or_reduce_motion_never_animate() {
        let start = Instant::now();
        let before = || PaneMotion::settled(7, grid(), vec![(id(1), grid())], None);
        let split = vec![
            (id(1), frame(0., 0., 496., 600.)),
            (id(2), frame(504., 0., 496., 600.)),
        ];
        let other_tab =
            PaneMotion::advance(Some(before()), 8, grid(), split.clone(), None, start, false);
        assert!(!other_tab.animating());
        let resized = PaneMotion::advance(
            Some(before()),
            7,
            frame(0., 0., 1200., 600.),
            split.clone(),
            None,
            start,
            false,
        );
        assert!(!resized.animating());
        let reduced = PaneMotion::advance(Some(before()), 7, grid(), split, None, start, true);
        assert!(!reduced.animating());
    }

    #[test]
    fn the_first_pane_of_an_empty_tab_does_not_arrive() {
        let start = Instant::now();
        let empty = PaneMotion::settled(7, grid(), Vec::new(), None);
        let motion = PaneMotion::advance(
            Some(empty),
            7,
            grid(),
            vec![(id(1), grid())],
            None,
            start,
            false,
        );
        assert_eq!(motion.shown(start, false)[0].opacity, 1.);
        assert_eq!(motion.shown(start, false)[0].frame, grid());
    }
}
