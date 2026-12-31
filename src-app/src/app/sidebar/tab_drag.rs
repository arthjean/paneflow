use super::*;
use crate::app::layout_bridge::sync::{RemoteChange, RemoteTabKey, RemoteWorkspace};
use gpui::{Pixels, Point};
use std::collections::HashMap;
use std::time::Instant;

pub(super) const LIFTED_ROW_LAYER: usize = 1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RowRect {
    pub(super) top: f32,
    pub(super) height: f32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Glide {
    pub(super) from: f32,
    pub(super) started: Instant,
}

impl Glide {
    pub(super) fn offset_at(self, now: Instant) -> f32 {
        if crate::ui_primitives::reduce_motion() {
            return 0.;
        }
        let progress = (now.duration_since(self.started).as_secs_f32()
            / SIDEBAR_MOTION.as_secs_f32())
        .clamp(0., 1.);
        self.from * (1. - crate::ui_primitives::ease_out_cubic(progress))
    }

    pub(super) fn is_done(self, now: Instant) -> bool {
        crate::ui_primitives::reduce_motion() || now.duration_since(self.started) >= SIDEBAR_MOTION
    }
}

#[derive(Clone, Copy, Debug)]
struct Grip {
    workspace_id: u64,
    tab_id: u64,
    index: usize,
    grab: f32,
    last_y: f32,
    card_top: f32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Home {
    Here(usize),
    There(RemoteWorkspace),
}

struct PendingDrop {
    tab: u64,
    workspace: u64,
    index: usize,
    shift: f32,
}

#[derive(Default)]
pub(crate) struct SidebarTabDrag {
    pub(super) drops: super::drop::SidebarDrops,
    press: Option<(u64, Point<Pixels>)>,
    grip: Option<Grip>,
    preview: Option<(u64, f32)>,
    pending: Option<PendingDrop>,
    order: Vec<u64>,
    settle: Option<(u64, Glide)>,
    slides: HashMap<u64, Glide>,
    origin: HashMap<u64, RowRect>,
    rects: HashMap<u64, RowRect>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SwapStep {
    Stay,
    Down,
    Up,
}

pub(super) fn crossed_drag_threshold(press: Point<Pixels>, position: Point<Pixels>) -> bool {
    let delta = position - press;
    f32::from(delta.x).hypot(f32::from(delta.y)) >= SIDEBAR_DRAG_THRESHOLD
}

pub(super) fn clamp_card_top(pointer_y: f32, grab: f32, group: (f32, f32), height: f32) -> f32 {
    let (top, bottom) = group;
    (pointer_y - grab).clamp(top, (bottom - height).max(top))
}

pub(super) fn swap_step(
    card: RowRect,
    moving_down: bool,
    moving_up: bool,
    above: Option<RowRect>,
    below: Option<RowRect>,
) -> SwapStep {
    let middle = |rect: RowRect| rect.top + rect.height * 0.5;
    if moving_down && below.is_some_and(|below| middle(below) < card.top + card.height) {
        return SwapStep::Down;
    }
    if moving_up && above.is_some_and(|above| card.top < middle(above)) {
        return SwapStep::Up;
    }
    SwapStep::Stay
}

pub(super) fn restacked_tops(order: &[(u64, f32)], group_top: f32, gap: f32) -> Vec<(u64, f32)> {
    let mut cursor = group_top;
    order
        .iter()
        .map(|&(id, height)| {
            let top = cursor;
            cursor += height + gap;
            (id, top)
        })
        .collect()
}

impl SidebarTabDrag {
    pub(super) fn press(&mut self, tab_id: u64, position: Point<Pixels>) {
        self.press = Some((tab_id, position));
    }

    pub(crate) fn forget_press(&mut self) {
        self.pending = None;
        self.drops.reset();
        self.press = None;
        self.grip = None;
        self.preview = None;
        let now = Instant::now();
        self.slides.retain(|_, glide| !glide.is_done(now));
    }

    pub(super) fn record_rect(&mut self, tab_id: u64, rect: RowRect) {
        if self.grip.is_none() && self.pending.is_none() {
            self.rects.insert(tab_id, rect);
        }
    }

    pub(super) fn tab_under(
        &self,
        tabs: impl IntoIterator<Item = u64>,
        at: f32,
        edge: f32,
    ) -> Option<u64> {
        tabs.into_iter().find(|id| {
            self.rects
                .get(id)
                .is_some_and(|rect| at >= rect.top + edge && at < rect.top + rect.height - edge)
        })
    }

    fn slide_offset(&self, tab_id: u64, now: Instant) -> f32 {
        self.slides
            .get(&tab_id)
            .map_or(0., |glide| glide.offset_at(now))
    }

    pub(in crate::app) fn row_offset(
        &self,
        tab_id: u64,
        dragging: bool,
        now: Instant,
    ) -> (f32, bool) {
        if dragging
            && let Some((id, offset)) = self.preview
            && id == tab_id
        {
            return (offset, true);
        }
        if let Some(grip) = self.grip.filter(|grip| dragging && grip.tab_id == tab_id)
            && let Some(rect) = self.origin.get(&tab_id)
        {
            return (grip.card_top - rect.top - self.drops.source_shift(), true);
        }
        if let Some(drop) = &self.pending
            && drop.tab == tab_id
        {
            let offset = self.settle.map_or(0., |(_, glide)| glide.offset_at(now));
            return (drop.shift + offset, true);
        }
        if let Some((id, glide)) = self.settle
            && id == tab_id
            && !glide.is_done(now)
        {
            return (glide.offset_at(now), true);
        }
        let shift = if (self.grip.is_some() || self.pending.is_some())
            && let Some(origin) = self.origin.get(&tab_id)
            && let Some(target) = self.rects.get(&tab_id)
        {
            target.top - origin.top
        } else {
            0.
        };
        (shift + self.slide_offset(tab_id, now), false)
    }

    pub(super) fn is_lifted(&self, tab_id: u64, dragging: bool, now: Instant) -> bool {
        self.row_offset(tab_id, dragging, now).1
    }

    pub(super) fn is_animating(&self, now: Instant) -> bool {
        self.drops.animating(now)
            || self.settle.is_some_and(|(_, glide)| !glide.is_done(now))
            || self.slides.values().any(|glide| !glide.is_done(now))
    }

    fn restack(&mut self, dragged: u64, now: Instant) {
        let order = &self.order;
        let rects: Vec<RowRect> = order
            .iter()
            .filter_map(|id| self.rects.get(id).copied())
            .collect();
        if rects.len() != order.len() || rects.is_empty() {
            return;
        }
        let mut by_top = rects.clone();
        by_top.sort_by(|a, b| a.top.total_cmp(&b.top));
        let group_top = by_top[0].top;
        let gap = by_top
            .get(1)
            .map_or(0., |second| second.top - (by_top[0].top + by_top[0].height))
            .max(0.);
        let heights: Vec<(u64, f32)> = order
            .iter()
            .zip(&rects)
            .map(|(id, rect)| (*id, rect.height))
            .collect();
        for (id, top) in restacked_tops(&heights, group_top, gap) {
            let Some(rect) = self.rects.get(&id).copied() else {
                continue;
            };
            if id != dragged && rect.top != top {
                let shown = rect.top + self.slide_offset(id, now);
                if (shown - top).abs() > 0.5 {
                    self.slides.insert(
                        id,
                        Glide {
                            from: shown - top,
                            started: now,
                        },
                    );
                } else {
                    self.slides.remove(&id);
                }
            }
            self.rects.insert(id, RowRect { top, ..rect });
        }
    }
}

impl PaneFlowApp {
    pub(super) fn home_of(&self, workspace: u64) -> Option<Home> {
        let here = self.workspaces.iter().position(|ws| ws.id == workspace);
        here.map(Home::Here)
            .or_else(|| self.remote_hosts.workspace_with(workspace).map(Home::There))
    }

    pub(super) fn place_of(&self, home: &Home) -> Option<usize> {
        match home {
            Home::Here(at) => Some(*at),
            Home::There(at) => self.remote_hosts.place_of(at),
        }
    }

    pub(super) fn tab_ids_in(&self, home: &Home) -> Vec<u64> {
        match home {
            Home::Here(at) => self
                .workspaces
                .get(*at)
                .map(|ws| ws.tabs().iter().map(|tab| tab.id).collect())
                .unwrap_or_default(),
            Home::There(at) => self
                .remote_hosts
                .tabs_of(at)
                .into_iter()
                .map(|tab| RemoteTabKey::of(at, tab).id(0))
                .collect(),
        }
    }

    pub(super) fn awaits_changes(&self, home: &Home) -> bool {
        match home {
            Home::Here(_) => self.layout.sync.is_live() && !self.layout.sync.holds_every_view(),
            Home::There(at) => self.remote_hosts.awaits_changes(at),
        }
    }

    fn put_tab(
        &mut self,
        drag: &TabDrag,
        to: Option<&Home>,
        at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(from) = self.home_of(drag.workspace_id) else {
            return;
        };
        let Some(place) = self
            .tab_ids_in(&from)
            .iter()
            .position(|tab| *tab == drag.tab_id)
        else {
            return;
        };
        match (from, to) {
            (_, None) if place == at => {}
            (Home::Here(ws), None) => self.reorder_workspace_tab(drag, ws, at, cx),
            (Home::Here(_), Some(Home::Here(ws))) => {
                self.move_tab_to_workspace(drag, *ws, at, window, cx);
            }
            (Home::There(from), to) => {
                let Some(&tab) = self.remote_hosts.tabs_of(&from).get(place) else {
                    return;
                };
                let change = match to {
                    None => RemoteChange::MoveTab { tab, to: at },
                    Some(Home::There(to)) if to.host == from.host => {
                        self.unfold_remote_session(to, cx);
                        let to = to.workspace;
                        RemoteChange::SendTab { tab, to, at }
                    }
                    Some(_) => return,
                };
                self.change_remote(&from, change, cx);
            }
            (Home::Here(_), Some(Home::There(_))) => {}
        }
    }

    pub(super) fn sidebar_tab_position(&self, tab_id: u64) -> Option<(usize, usize)> {
        self.workspaces.iter().enumerate().find_map(|(ws_idx, ws)| {
            ws.tabs()
                .iter()
                .position(|tab| tab.id == tab_id)
                .map(|tab_idx| (ws_idx, tab_idx))
        })
    }

    pub(super) fn drag_sidebar_tab(&mut self, drag: &TabDrag, position: Point<Pixels>) -> bool {
        let pointer_y = f32::from(position.y);
        if self.sidebar_tab_drag.grip.is_none() {
            let Some((pressed, press)) = self.sidebar_tab_drag.press else {
                return false;
            };
            if pressed != drag.tab_id {
                return false;
            }
            let Some(home) = self.home_of(drag.workspace_id) else {
                return false;
            };
            let ids = self.tab_ids_in(&home);
            let Some(index) = ids.iter().position(|id| *id == drag.tab_id) else {
                return false;
            };
            let state = &mut self.sidebar_tab_drag;
            let Some(rect) = state.rects.get(&drag.tab_id).copied() else {
                return false;
            };
            if ids.iter().any(|id| !state.rects.contains_key(id)) {
                return false;
            }
            if !crossed_drag_threshold(press, position) {
                let top = state.rects[&ids[0]].top;
                let last = state.rects[&ids[ids.len() - 1]];
                let offset = clamp_card_top(
                    pointer_y,
                    f32::from(press.y) - rect.top,
                    (top, last.top + last.height),
                    rect.height,
                ) - rect.top;
                state.preview = Some((drag.tab_id, offset));
                return true;
            }
            state.preview = None;
            state.origin = ids
                .iter()
                .filter_map(|id| Some((*id, *state.rects.get(id)?)))
                .collect();
            state.settle = None;
            state.grip = Some(Grip {
                workspace_id: drag.workspace_id,
                tab_id: drag.tab_id,
                index,
                grab: f32::from(press.y) - rect.top,
                last_y: f32::from(press.y),
                card_top: rect.top,
            });
            state.order = ids;
        }
        let state = &mut self.sidebar_tab_drag;
        let Some(mut grip) = state.grip else {
            return false;
        };
        let first = state.rects[&state.order[0]];
        let last = state.rects[&state.order[state.order.len() - 1]];
        let group = (first.top, last.top + last.height);
        let Some(own) = state.rects.get(&drag.tab_id).copied() else {
            return false;
        };
        if state
            .drops
            .target_tab(grip.workspace_id, position, own.height)
        {
            grip.card_top = pointer_y - grip.grab;
            grip.last_y = pointer_y;
            state.grip = Some(grip);
            return true;
        }
        grip.card_top = clamp_card_top(pointer_y, grip.grab, group, own.height);
        let moving_down = pointer_y > grip.last_y;
        let moving_up = pointer_y < grip.last_y;
        grip.last_y = pointer_y;
        let now = Instant::now();
        for _ in 0..state.order.len() {
            let index = grip.index;
            let neighbor = |at: Option<usize>| {
                at.and_then(|at| state.order.get(at))
                    .and_then(|id| state.rects.get(id))
                    .copied()
            };
            let target = match swap_step(
                RowRect {
                    top: grip.card_top,
                    height: own.height,
                },
                moving_down,
                moving_up,
                neighbor(index.checked_sub(1)),
                neighbor(Some(index + 1)),
            ) {
                SwapStep::Stay => break,
                SwapStep::Down => index + 1,
                SwapStep::Up => index - 1,
            };
            state.order.swap(index, target);
            grip.index = target;
            state.restack(drag.tab_id, now);
        }
        state.grip = Some(grip);
        true
    }

    pub(super) fn sync_sidebar_drop(&mut self) {
        self.sync_workspace_drop();
        let Some(drop) = &self.sidebar_tab_drag.pending else {
            return;
        };
        let settled = self.home_of(drop.workspace).is_none_or(|home| {
            self.tab_ids_in(&home).get(drop.index) == Some(&drop.tab) || !self.awaits_changes(&home)
        });
        if settled {
            self.sidebar_tab_drag.pending = None;
            self.sidebar_tab_drag.drops.clear_gap();
        }
    }

    pub(crate) fn release_sidebar_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_workspace_drag(cx);
        let destination = self.gap_position();
        let state = &mut self.sidebar_tab_drag;
        if let Some((id, from)) = state.preview.take() {
            state.settle = Some((
                id,
                Glide {
                    from,
                    started: Instant::now(),
                },
            ));
        }
        if let Some(grip) = state.grip.take() {
            state.press = None;
            let drag = TabDrag {
                workspace_id: grip.workspace_id,
                tab_id: grip.tab_id,
            };
            let (workspace, index, top) = if let Some((workspace, _, index)) = &destination {
                let top = state
                    .drops
                    .landing_top(&state.rects)
                    .unwrap_or(grip.card_top);
                for id in &state.order {
                    state.slides.remove(id);
                }
                state
                    .rects
                    .extend(state.origin.iter().map(|(&id, &rect)| (id, rect)));
                (*workspace, *index, top)
            } else {
                state.drops.clear_gap();
                (grip.workspace_id, grip.index, state.rects[&grip.tab_id].top)
            };
            let shift = top - state.origin[&grip.tab_id].top - state.drops.source_shift();
            let to = destination.as_ref().map(|(_, home, _)| home);
            self.put_tab(&drag, to, index, window, cx);
            let state = &mut self.sidebar_tab_drag;
            state.settle = Some((
                grip.tab_id,
                Glide {
                    from: grip.card_top - top,
                    started: Instant::now(),
                },
            ));
            state.pending = Some(PendingDrop {
                tab: grip.tab_id,
                workspace,
                index,
                shift,
            });
            self.sync_sidebar_drop();
            cx.notify();
            return;
        }
        let Some((tab_id, _)) = state.press.take() else {
            return;
        };
        if !cx.has_active_drag() {
            return;
        }
        if let Some((ws_idx, tab_idx)) = self.sidebar_tab_position(tab_id) {
            self.select_workspace_tab(ws_idx, tab_idx, window, cx);
            cx.notify();
        } else if let Some((at, tab)) = self.remote_hosts.tab_with(tab_id) {
            self.show_remote_tab(&at, tab, cx);
        }
    }

    pub(crate) fn cancel_sidebar_tab_drag(&mut self, cx: &mut Context<Self>) {
        self.sidebar_tab_drag.drops.reset();
        self.sidebar_tab_drag.press = None;
        self.sidebar_tab_drag.preview = None;
        cx.notify();
        let Some(grip) = self.sidebar_tab_drag.grip else {
            return;
        };
        let now = Instant::now();
        let state = &mut self.sidebar_tab_drag;
        let origin = std::mem::take(&mut state.origin);
        for (id, rect) in &origin {
            let Some(current) = state.rects.get(id).copied() else {
                continue;
            };
            let shown = if *id == grip.tab_id {
                grip.card_top
            } else {
                current.top + state.slide_offset(*id, now)
            };
            let glide = Glide {
                from: shown - rect.top,
                started: now,
            };
            if *id == grip.tab_id {
                state.settle = Some((*id, glide));
            } else {
                state.slides.insert(*id, glide);
            }
            state.rects.insert(*id, *rect);
        }
        state.grip = None;
        state.press = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px};

    fn rect(top: f32, height: f32) -> RowRect {
        RowRect { top, height }
    }

    #[test]
    fn a_tab_drag_starts_only_past_twelve_pixels_from_the_press() {
        let press = point(px(10.), px(10.));
        assert!(!crossed_drag_threshold(press, point(px(10.), px(21.))));
        assert!(crossed_drag_threshold(press, point(px(10.), px(22.))));
    }

    #[test]
    fn the_card_follows_the_pointer_inside_its_group_only() {
        assert_eq!(clamp_card_top(150., 10., (100., 300.), 40.), 140.);
        assert_eq!(clamp_card_top(20., 10., (100., 300.), 40.), 100.);
        assert_eq!(clamp_card_top(900., 10., (100., 300.), 40.), 260.);
    }

    #[test]
    fn a_neighbor_yields_once_the_card_edge_passes_its_middle_in_the_direction_of_travel() {
        let above = Some(rect(0., 40.));
        let below = Some(rect(84., 40.));
        assert_eq!(
            swap_step(rect(65., 40.), true, false, above, below),
            SwapStep::Down
        );
        assert_eq!(
            swap_step(rect(64., 40.), true, false, above, below),
            SwapStep::Stay
        );
        assert_eq!(
            swap_step(rect(19., 40.), false, true, above, below),
            SwapStep::Up
        );
        assert_eq!(
            swap_step(rect(20., 40.), false, true, above, below),
            SwapStep::Stay
        );
        assert_eq!(
            swap_step(rect(60., 40.), false, false, above, below),
            SwapStep::Stay
        );
    }

    #[test]
    fn restacking_keeps_the_group_top_and_the_gap_between_rows() {
        let tops = restacked_tops(&[(2, 50.), (1, 30.), (3, 30.)], 100., 2.);
        assert_eq!(tops, vec![(2, 100.), (1, 152.), (3, 184.)]);
    }

    #[test]
    fn a_drop_keeps_the_rows_in_place_until_the_server_order_arrives() {
        let mut drag = SidebarTabDrag::default();
        drag.record_rect(1, rect(100., 30.));
        drag.record_rect(2, rect(132., 30.));
        drag.origin = drag.rects.clone();
        let now = Instant::now();
        drag.order = vec![2, 1];
        drag.restack(1, now);
        drag.pending = Some(PendingDrop {
            tab: 1,
            workspace: 3,
            index: 1,
            shift: 32.,
        });
        drag.settle = Some((
            1,
            Glide {
                from: -10.,
                started: now,
            },
        ));
        assert_eq!(drag.row_offset(1, false, now), (22., true));
        let mid = now + SIDEBAR_MOTION / 2;
        let before = [1, 2].map(|id| drag.origin[&id].top + drag.row_offset(id, false, mid).0);
        drag.pending = None;
        let after = [1, 2].map(|id| drag.rects[&id].top + drag.row_offset(id, false, mid).0);
        assert_eq!(before, after);
        assert_eq!(drag.row_offset(1, false, now + SIDEBAR_MOTION), (0., false));
    }

    #[test]
    fn a_yielding_neighbor_glides_from_its_old_place_to_its_new_one() {
        let mut drag = SidebarTabDrag::default();
        drag.record_rect(1, rect(100., 30.));
        drag.record_rect(2, rect(132., 30.));
        let now = Instant::now();
        drag.order = vec![2, 1];
        drag.restack(1, now);
        assert_eq!(drag.rects[&2].top, 100.);
        assert_eq!(drag.rects[&1].top, 132.);
        let (offset, lifted) = drag.row_offset(2, true, now);
        assert_eq!(offset, 32.);
        assert!(!lifted);
        let (settled, _) = drag.row_offset(2, true, now + SIDEBAR_MOTION);
        assert_eq!(settled, 0.);
    }
}
