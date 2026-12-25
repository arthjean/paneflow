use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, BoxShadow, Context, DispatchPhase, DragMoveEvent, Edges, Entity,
    EntityId, InteractiveElement, IntoElement, MouseButton, MouseUpEvent, ParentElement, Pixels,
    Point, Size, Styled, Window, canvas, div, point, prelude::FluentBuilder, px,
};

use crate::PaneFlowApp;
use crate::layout::{LayoutTree, PaneDensity};
use crate::pane_drag::{DropEdge, PaneDrag, pane_drop_edge};
use crate::pane_group::PaneGroup;

pub(crate) const PANE_REARRANGE_MOTION: Duration = Duration::from_millis(180);
const LIFTED_MIN_RADIUS: f32 = 6.;
const LIFTED_SHADOW_OFFSET: f32 = 6.;
const LIFTED_SHADOW_BLUR: f32 = 18.;
const LIFTED_SHADOW_ALPHA: f32 = 0.35;
const SLOT_FILL_ALPHA: f32 = 0.08;
const SLOT_BORDER_ALPHA: f32 = 0.55;
const SLOT_BORDER_PX: f32 = 1.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Dragging,
    Settling,
}

pub(crate) struct PaneRearrange {
    dragged: Entity<PaneGroup>,
    grab: Point<Pixels>,
    pointer: Point<Pixels>,
    grid: Bounds<Pixels>,
    target: Option<(EntityId, Option<DropEdge>)>,
    predicted: Option<LayoutTree>,
    from: HashMap<EntityId, Bounds<Pixels>>,
    started: Instant,
    phase: Phase,
}

pub(crate) fn motion_progress(elapsed: Duration, reduce_motion: bool) -> f32 {
    if reduce_motion {
        return 1.;
    }
    let linear = (elapsed.as_secs_f32() / PANE_REARRANGE_MOTION.as_secs_f32()).clamp(0., 1.);
    crate::ui_primitives::ease_out_cubic(linear)
}

pub(crate) fn lerp_bounds(from: Bounds<Pixels>, to: Bounds<Pixels>, t: f32) -> Bounds<Pixels> {
    let lerp = |a: Pixels, b: Pixels| a + (b - a) * t;
    Bounds {
        origin: point(
            lerp(from.origin.x, to.origin.x),
            lerp(from.origin.y, to.origin.y),
        ),
        size: Size {
            width: lerp(from.size.width, to.size.width),
            height: lerp(from.size.height, to.size.height),
        },
    }
}

pub(crate) fn lifted_bounds(
    pointer: Point<Pixels>,
    grab: Point<Pixels>,
    slot: Size<Pixels>,
) -> Bounds<Pixels> {
    Bounds {
        origin: point(
            pointer.x - grab.x - slot.width / 2.,
            pointer.y - grab.y - slot.height / 2.,
        ),
        size: slot,
    }
}

pub(crate) fn drop_target(
    frames: &[(EntityId, Bounds<Pixels>)],
    dragged: EntityId,
    pointer: Point<Pixels>,
) -> Option<(EntityId, Option<DropEdge>)> {
    let (target, frame) = frames
        .iter()
        .find(|(id, frame)| *id != dragged && frame.contains(&pointer))?;
    let edge = pane_drop_edge(
        frame.size.width.as_f32(),
        frame.size.height.as_f32(),
        (pointer.x - frame.origin.x).as_f32(),
        (pointer.y - frame.origin.y).as_f32(),
    );
    Some((*target, edge))
}

fn shown(
    frames: &[(Entity<PaneGroup>, Bounds<Pixels>)],
    from: &HashMap<EntityId, Bounds<Pixels>>,
    t: f32,
) -> Vec<(Entity<PaneGroup>, Bounds<Pixels>)> {
    frames
        .iter()
        .map(|(pane, to)| {
            let frame = from
                .get(&pane.entity_id())
                .map_or(*to, |from| lerp_bounds(*from, *to, t));
            (pane.clone(), frame)
        })
        .collect()
}

pub(crate) fn ids_of(
    frames: &[(Entity<PaneGroup>, Bounds<Pixels>)],
) -> Vec<(EntityId, Bounds<Pixels>)> {
    frames
        .iter()
        .map(|(pane, frame)| (pane.entity_id(), *frame))
        .collect()
}

fn lifted_radius() -> Pixels {
    px(f32::from(crate::app::constants::PANE_RADIUS).max(LIFTED_MIN_RADIUS))
}

pub(crate) fn placed(frame: Bounds<Pixels>, origin: Point<Pixels>) -> gpui::Div {
    div()
        .absolute()
        .left(frame.origin.x - origin.x)
        .top(frame.origin.y - origin.y)
        .w(frame.size.width)
        .h(frame.size.height)
}

impl PaneFlowApp {
    fn rearrangeable_root(&self) -> Option<&LayoutTree> {
        if self.settings_section.is_some() || self.pending_split_palette().is_some() {
            return None;
        }
        let tab = self.active_workspace()?.active_tab();
        if tab.saved_layout.is_some() {
            return None;
        }
        tab.root.as_ref()
    }

    fn rearrange_frames(
        &self,
        state: &PaneRearrange,
        divider_px: f32,
    ) -> Option<Vec<(Entity<PaneGroup>, Bounds<Pixels>)>> {
        let tree = match &state.predicted {
            Some(tree) => tree,
            None => self.rearrangeable_root()?,
        };
        Some(tree.pane_frames(state.grid, divider_px))
    }

    fn shown_rearrange_frames(
        &self,
        state: &PaneRearrange,
        divider_px: f32,
        now: Instant,
    ) -> Vec<(Entity<PaneGroup>, Bounds<Pixels>)> {
        let t = motion_progress(
            now.saturating_duration_since(state.started),
            crate::ui_primitives::reduce_motion(),
        );
        self.rearrange_frames(state, divider_px)
            .map(|frames| shown(&frames, &state.from, t))
            .unwrap_or_default()
    }

    pub(crate) fn pane_drag_moved(
        &mut self,
        pane_id: u64,
        pointer: Point<Pixels>,
        grid: Bounds<Pixels>,
        density: PaneDensity,
        cx: &mut Context<Self>,
    ) {
        let divider_px = density.divider_px();
        let now = Instant::now();
        let Some(real) = self
            .rearrangeable_root()
            .map(|root| root.pane_frames(grid, divider_px))
        else {
            self.pane_rearrange = None;
            return;
        };
        let previous = self.pane_rearrange.take();
        let mut state = match previous {
            Some(state) if state.phase == Phase::Dragging => state,
            previous => {
                let Some((dragged, frame)) = real
                    .iter()
                    .find(|(pane, _)| pane.entity_id().as_u64() == pane_id)
                    .cloned()
                else {
                    return;
                };
                let pressed = dragged.read(cx).header_pressed_at().unwrap_or(pointer);
                let from = previous
                    .map(|settling| {
                        ids_of(&self.shown_rearrange_frames(&settling, divider_px, now))
                            .into_iter()
                            .collect()
                    })
                    .unwrap_or_default();
                PaneRearrange {
                    dragged,
                    grab: pressed - frame.center(),
                    pointer,
                    grid,
                    target: None,
                    predicted: None,
                    from,
                    started: now,
                    phase: Phase::Dragging,
                }
            }
        };
        state.pointer = pointer;
        state.grid = grid;
        let target = drop_target(&ids_of(&real), state.dragged.entity_id(), pointer);
        if target != state.target {
            let from = ids_of(&self.shown_rearrange_frames(&state, divider_px, now))
                .into_iter()
                .collect();
            let predicted = target.and_then(|(target, edge)| {
                let target = real
                    .iter()
                    .find(|(pane, _)| pane.entity_id() == target)
                    .map(|(pane, _)| pane.clone())?;
                self.preview_pane_move(&state.dragged, &target, edge, cx)
            });
            state.target = target;
            state.predicted = predicted;
            state.from = from;
            state.started = now;
        }
        self.pane_rearrange = Some(state);
        cx.notify();
    }

    pub(crate) fn pane_drag_released(
        &mut self,
        pointer: Point<Pixels>,
        density: PaneDensity,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.pane_rearrange.take() else {
            return;
        };
        if state.phase != Phase::Dragging {
            self.pane_rearrange = Some(state);
            return;
        }
        let commit = state.predicted.is_some().then_some(state.target).flatten();
        self.settle_pane_drag(state, pointer, commit, density, cx);
    }

    fn settle_pane_drag(
        &mut self,
        mut state: PaneRearrange,
        pointer: Point<Pixels>,
        commit: Option<(EntityId, Option<DropEdge>)>,
        density: PaneDensity,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        let shown = self.shown_rearrange_frames(&state, density.divider_px(), now);
        let dragged = state.dragged.entity_id();
        let mut from: HashMap<EntityId, Bounds<Pixels>> = ids_of(&shown).into_iter().collect();
        if let Some(slot) = from.get(&dragged).copied() {
            from.insert(dragged, lifted_bounds(pointer, state.grab, slot.size));
        }
        if let Some((target, edge)) = commit
            && let Some(target) = shown
                .iter()
                .find(|(pane, _)| pane.entity_id() == target)
                .map(|(pane, _)| pane.clone())
        {
            self.move_pane_through_model(&state.dragged, &target, edge, cx);
        }
        state.pointer = pointer;
        state.target = None;
        state.predicted = None;
        state.from = from;
        state.started = now;
        state.phase = Phase::Settling;
        self.pane_rearrange = Some(state);
        cx.notify();
    }

    pub(crate) fn rearranged_pane_grid(
        &mut self,
        density: PaneDensity,
        grid_edges: Edges<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.pane_rearrange.take()?;
        self.rearrangeable_root()?;
        if state.phase == Phase::Dragging && !cx.has_active_drag() {
            let pointer = state.pointer;
            self.settle_pane_drag(state, pointer, None, density, cx);
            return self.rearranged_pane_grid(density, grid_edges, window, cx);
        }
        let now = Instant::now();
        let t = motion_progress(
            now.saturating_duration_since(state.started),
            crate::ui_primitives::reduce_motion(),
        );
        if state.phase == Phase::Settling && t >= 1. {
            return None;
        }
        if t < 1. {
            window.request_animation_frame();
        }
        let frames = self.shown_rearrange_frames(&state, density.divider_px(), now);
        match &state.predicted {
            Some(tree) => tree.sync_card_frames(density, grid_edges, None, cx),
            None => self
                .rearrangeable_root()?
                .sync_card_frames(density, grid_edges, None, cx),
        };
        let element = self.rearranged_element(&state, &frames);
        self.pane_rearrange = Some(state);
        Some(element)
    }

    fn rearranged_element(
        &self,
        state: &PaneRearrange,
        frames: &[(Entity<PaneGroup>, Bounds<Pixels>)],
    ) -> AnyElement {
        let origin = state.grid.origin;
        let dragged = state.dragged.entity_id();
        let radius = lifted_radius();
        let mut grid = div().relative().size_full();
        let mut dragged_frame = None;
        for (pane, frame) in frames {
            if pane.entity_id() == dragged {
                dragged_frame = Some(*frame);
                continue;
            }
            grid = grid.child(placed(*frame, origin).child(pane.clone()));
        }
        let Some(slot) = dragged_frame else {
            return grid.into_any_element();
        };
        match state.phase {
            Phase::Settling => grid.child(placed(slot, origin).child(state.dragged.clone())),
            Phase::Dragging => {
                let accent = crate::theme::active_palette().accent_color;
                let lifted = lifted_bounds(state.pointer, state.grab, slot.size);
                grid.child(
                    placed(slot, origin)
                        .rounded(radius)
                        .bg(accent.opacity(SLOT_FILL_ALPHA))
                        .border(px(SLOT_BORDER_PX))
                        .border_color(accent.opacity(SLOT_BORDER_ALPHA)),
                )
                .child(
                    placed(lifted, origin)
                        .rounded(radius)
                        .bg(crate::theme::active_palette().background)
                        .shadow(vec![BoxShadow {
                            color: gpui::black().opacity(LIFTED_SHADOW_ALPHA),
                            offset: point(px(0.), px(LIFTED_SHADOW_OFFSET)),
                            blur_radius: px(LIFTED_SHADOW_BLUR),
                            spread_radius: px(0.),
                            inset: false,
                        }])
                        .child(state.dragged.clone()),
                )
            }
        }
        .into_any_element()
    }
}

pub(crate) fn pane_grid_frame(
    grid: AnyElement,
    density: PaneDensity,
    dragging: bool,
    grid_bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    floating: Vec<AnyElement>,
    cx: &mut Context<PaneFlowApp>,
) -> AnyElement {
    let app = cx.weak_entity();
    div()
        .relative()
        .size_full()
        .on_drag_move::<PaneDrag>(cx.listener(
            move |this, e: &DragMoveEvent<PaneDrag>, _window, cx| {
                let pane_id = e.drag(cx).pane_id;
                this.pane_drag_moved(pane_id, e.event.position, e.bounds, density, cx);
            },
        ))
        .child(grid)
        .child(
            canvas(
                move |bounds, _, _| grid_bounds.set(Some(bounds)),
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
        .children(floating)
        .when(dragging, |frame| {
            frame.child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        window.on_mouse_event(
                            move |e: &MouseUpEvent, phase, _window, cx: &mut App| {
                                if phase != DispatchPhase::Bubble || e.button != MouseButton::Left {
                                    return;
                                }
                                let app = app.clone();
                                let pointer = e.position;
                                cx.defer(move |cx| {
                                    let _ = app.update(cx, |app, cx| {
                                        app.pane_drag_released(pointer, density, cx);
                                    });
                                });
                            },
                        );
                    },
                )
                .absolute()
                .size_full(),
            )
        })
        .into_any_element()
}

impl PaneFlowApp {
    pub(crate) fn pane_drag_in_progress(&self) -> bool {
        self.pane_rearrange
            .as_ref()
            .is_some_and(|state| state.phase == Phase::Dragging)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Bounds, EntityId, point, px, size};

    use super::*;

    fn frame(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(x), px(y)),
            size: size(px(w), px(h)),
        }
    }

    #[test]
    fn motion_eases_out_over_180_ms_and_jumps_under_reduce_motion() {
        assert_eq!(motion_progress(Duration::ZERO, false), 0.);
        let half = motion_progress(Duration::from_millis(90), false);
        assert!((half - 0.875).abs() < 1e-4, "{half}");
        assert_eq!(motion_progress(Duration::from_millis(180), false), 1.);
        assert_eq!(motion_progress(Duration::from_secs(5), false), 1.);
        assert_eq!(motion_progress(Duration::ZERO, true), 1.);
    }

    #[test]
    fn lerp_bounds_moves_every_edge_proportionally() {
        let mid = lerp_bounds(frame(0., 0., 100., 50.), frame(100., 50., 300., 150.), 0.5);
        assert_eq!(mid, frame(50., 25., 200., 100.));
    }

    #[test]
    fn the_lifted_pane_keeps_the_grab_offset_and_takes_the_slot_size() {
        let lifted = lifted_bounds(
            point(px(500.), px(300.)),
            point(px(-80.), px(-140.)),
            size(px(400.), px(200.)),
        );
        assert_eq!(lifted, frame(380., 340., 400., 200.));
    }

    #[test]
    fn the_drop_target_ignores_the_dragged_pane_and_reads_the_zone_in_its_frame() {
        let dragged = EntityId::from(1u64);
        let other = EntityId::from(2u64);
        let frames = [
            (dragged, frame(0., 0., 500., 600.)),
            (other, frame(508., 0., 492., 600.)),
        ];
        assert_eq!(
            drop_target(&frames, dragged, point(px(100.), px(300.))),
            None
        );
        assert_eq!(
            drop_target(&frames, dragged, point(px(750.), px(300.))),
            Some((other, None))
        );
        assert_eq!(
            drop_target(&frames, dragged, point(px(540.), px(20.))),
            Some((other, Some(DropEdge::Left)))
        );
        assert_eq!(
            drop_target(&frames, dragged, point(px(750.), px(40.))),
            Some((other, Some(DropEdge::Up)))
        );
        assert_eq!(
            drop_target(&frames, dragged, point(px(504.), px(300.))),
            None
        );
    }
}
