use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    App, DispatchPhase, HitboxBehavior, IntoElement, OngoingScroll, Pixels, ScrollDelta,
    ScrollEvent, Styled, TouchPhase, Window, canvas, point, px,
};
use paneflow_scroll::{Grid, InputKind, Phase, Platform, ScrollInput, Scroller};

use super::scrollbar::ScrollableHandle;

type SidewaysWheel = dyn Fn(&ScrollEvent, &mut Window, &mut App);

pub(crate) const WHEEL_LINE: Pixels = px(20.);
const MOVED_ELSEWHERE_PX: f64 = 0.5;

#[derive(Debug)]
struct State {
    scroller: Option<Scroller>,
    platform: Option<Platform>,
    epoch: Instant,
    scale: f32,
    line: Pixels,
    line_from_layout: bool,
    placed: Option<f64>,
    stale: bool,
    probe_pending: bool,
    #[cfg(test)]
    forced_reduce_motion: Option<bool>,
    #[cfg(debug_assertions)]
    probe_surface: String,
}

impl State {
    fn named(kind: &str) -> Self {
        #[cfg(debug_assertions)]
        static NEXT_PROBE_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        #[cfg(not(debug_assertions))]
        let _ = kind;
        Self {
            scroller: None,
            platform: cfg!(test).then_some(Platform::Other),
            epoch: Instant::now(),
            scale: 1.0,
            line: WHEEL_LINE,
            line_from_layout: false,
            placed: None,
            stale: false,
            probe_pending: false,
            #[cfg(test)]
            forced_reduce_motion: None,
            #[cfg(debug_assertions)]
            probe_surface: format!(
                "{kind}:{}",
                NEXT_PROBE_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ),
        }
    }

    fn reduce_motion(&self) -> bool {
        #[cfg(test)]
        if let Some(forced) = self.forced_reduce_motion {
            return forced;
        }
        crate::ui_primitives::reduce_motion()
    }

    fn now_us(&self, at: Instant) -> u64 {
        u64::try_from(at.saturating_duration_since(self.epoch).as_micros()).unwrap_or(u64::MAX)
    }

    fn grid(&self) -> Grid {
        Grid::device_pixels(f64::from(self.scale))
    }

    fn reach<H: ScrollableHandle + ?Sized>(&self, handle: &H) -> f64 {
        let scale = if self.scale > 0.0 {
            f64::from(self.scale)
        } else {
            1.0
        };
        (f64::from(furthest(handle)) * scale).floor() / scale
    }

    fn scroller_at(&mut self, current: f64) -> &mut Scroller {
        let grid = self.grid();
        let platform = *self
            .platform
            .get_or_insert_with(crate::terminal::platform_of_this_session);
        if self
            .scroller
            .as_ref()
            .is_some_and(|scroller| scroller.grid() != grid)
        {
            self.scroller = None;
        }
        let placed = self.placed;
        let scroller = self
            .scroller
            .get_or_insert_with(|| Scroller::new(grid, platform, current));
        let last = if scroller.is_moving() {
            placed.unwrap_or(current)
        } else {
            scroller.position()
        };
        if (last - current).abs() > MOVED_ELSEWHERE_PX {
            scroller.place(current);
        }
        self.placed = Some(current);
        scroller
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Step {
    position: f64,
    moving: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct SmoothScroll(Rc<RefCell<State>>);

impl Default for SmoothScroll {
    fn default() -> Self {
        Self::named("smooth")
    }
}

fn scrolled<H: ScrollableHandle + ?Sized>(handle: &H) -> f32 {
    -f32::from(handle.offset().y)
}

fn furthest<H: ScrollableHandle + ?Sized>(handle: &H) -> f32 {
    f32::from(handle.max_offset().y).max(0.)
}

fn place<H: ScrollableHandle + ?Sized>(handle: &H, position: f64) {
    handle.set_offset(point(handle.offset().x, px(-(position as f32))));
}

fn takes_the_wheel(event: &ScrollEvent, line: Pixels, viewport: gpui::Size<Pixels>) -> bool {
    event.delta.pixel_delta(line, viewport).y != px(0.)
        || (event.delta.precise() && event.touch_phase != TouchPhase::Moved)
}

fn phase_of(phase: TouchPhase) -> Phase {
    match phase {
        TouchPhase::Started => Phase::Started,
        TouchPhase::Moved => Phase::Moved,
        TouchPhase::Ended => Phase::Ended,
        TouchPhase::Cancelled => Phase::Cancelled,
    }
}

impl SmoothScroll {
    pub(crate) fn named(kind: &str) -> Self {
        Self(Rc::new(RefCell::new(State::named(kind))))
    }

    pub(crate) fn with_line(self, line: Pixels) -> Self {
        self.0.borrow_mut().line = line;
        self
    }

    pub(crate) fn with_layout_line(self) -> Self {
        self.0.borrow_mut().line_from_layout = true;
        self
    }

    #[cfg(test)]
    pub(crate) fn on_platform(self, platform: Platform) -> Self {
        self.0.borrow_mut().platform = Some(platform);
        self
    }

    #[cfg(test)]
    pub(crate) fn force_reduce_motion(&self, reduce_motion: bool) {
        self.0.borrow_mut().forced_reduce_motion = Some(reduce_motion);
    }

    #[cfg(debug_assertions)]
    pub(crate) fn probe_surface(&self) -> String {
        self.0.borrow().probe_surface.clone()
    }

    #[cfg(debug_assertions)]
    pub(crate) fn rest_at_end(&self, handle: &dyn ScrollableHandle) {
        let mut state = self.0.borrow_mut();
        let end = state.reach(handle);
        state.scroller = None;
        state.placed = Some(end);
        drop(state);
        place(handle, end);
    }

    #[cfg(debug_assertions)]
    pub(crate) fn line_px(&self) -> f64 {
        f64::from(f32::from(self.0.borrow().line))
    }

    #[cfg(debug_assertions)]
    pub(crate) fn position(handle: &dyn ScrollableHandle) -> f64 {
        f64::from(scrolled(handle))
    }

    #[cfg(test)]
    pub(crate) fn is_moving(&self) -> bool {
        self.0
            .borrow()
            .scroller
            .as_ref()
            .is_some_and(Scroller::is_moving)
    }

    pub(crate) fn content_replaced(&self) {
        let mut state = self.0.borrow_mut();
        state.scroller = None;
        state.stale = true;
    }

    #[cfg(test)]
    pub(crate) fn painted(&self) {
        self.0.borrow_mut().stale = false;
    }

    fn painted_in(&self, window: &Window) {
        let mut state = self.0.borrow_mut();
        state.stale = false;
        if state.line_from_layout {
            state.line = window.line_height();
        }
    }

    pub(crate) fn settle<H: ScrollableHandle>(&self, handle: &H, window: &Window) {
        self.settle_at(handle, Instant::now(), window);
    }

    pub(crate) fn settle_at<H: ScrollableHandle>(&self, handle: &H, now: Instant, window: &Window) {
        let Some(step) = self.step(handle, now, window.scale_factor()) else {
            return;
        };
        #[cfg(debug_assertions)]
        self.probe_frame(handle, step.position, step.moving, window);
        if step.moving {
            window.request_animation_frame();
        }
    }

    #[cfg(test)]
    pub(crate) fn advance_at<H: ScrollableHandle>(&self, handle: &H, now: Instant, scale: f32) {
        self.step(handle, now, scale);
    }

    fn step<H: ScrollableHandle>(&self, handle: &H, now: Instant, scale: f32) -> Option<Step> {
        let step = {
            let mut guard = self.0.borrow_mut();
            let state = &mut *guard;
            state.scale = scale;
            let max = state.reach(handle);
            let now_us = state.now_us(now);
            let probe_pending = std::mem::take(&mut state.probe_pending);
            let reduce_motion = state.reduce_motion();
            let current = f64::from(scrolled(handle));
            let placed = state
                .placed
                .map(|placed| placed.clamp(0.0, f64::from(furthest(handle))));
            let scroller = state.scroller.as_mut()?;
            let step = if scroller.is_moving() {
                if placed.is_some_and(|placed| (placed - current).abs() > MOVED_ELSEWHERE_PX) {
                    scroller.place(current);
                    state.placed = Some(current);
                    return None;
                }
                scroller.set_reduce_motion(reduce_motion, max);
                let sample = scroller.sample(now_us, max);
                Step {
                    position: sample.position,
                    moving: sample.moving,
                }
            } else if probe_pending {
                Step {
                    position: scroller.position(),
                    moving: false,
                }
            } else {
                return None;
            };
            state.placed = Some(step.position);
            step
        };
        place(handle, step.position);
        Some(step)
    }

    #[cfg(debug_assertions)]
    fn probe_frame<H: ScrollableHandle>(
        &self,
        handle: &H,
        model: f64,
        moving: bool,
        window: &Window,
    ) {
        if !crate::scroll_probe::frames_enabled() {
            return;
        }
        let scale = window.scale_factor().max(1.0);
        let surface = self.0.borrow().probe_surface.clone();
        crate::scroll_probe::record_frame(&paneflow_scroll::FrameRecord {
            t_us: crate::scroll_probe::since_epoch_us(Instant::now()),
            surface,
            target: model,
            painted: f64::from(scrolled(handle)),
            quantum: 1.0 / f64::from(scale),
            overscan_above: 0,
            overscan_below: 0,
            clamped: false,
            requested: moving,
            scale,
        });
    }

    pub(crate) fn wheel<H: ScrollableHandle>(&self, handle: &H, event: &ScrollEvent) -> bool {
        self.wheel_at(handle, event, Instant::now())
    }

    fn wheel_at<H: ScrollableHandle>(&self, handle: &H, event: &ScrollEvent, now: Instant) -> bool {
        let mut state = self.0.borrow_mut();
        let viewport = handle.viewport().size;
        let delta = event.delta.pixel_delta(state.line, viewport).y;
        let phase = phase_of(event.touch_phase);
        let kind = match event.delta {
            ScrollDelta::Lines(_) | ScrollDelta::Pages(_) => InputKind::Notch,
            ScrollDelta::Pixels(_) => InputKind::Precise,
        };
        if !takes_the_wheel(event, state.line, viewport) || state.stale {
            return false;
        }
        let max = state.reach(handle);
        let now_us = state.now_us(now);
        let reduce_motion = state.reduce_motion();
        let scroller = state.scroller_at(f64::from(scrolled(handle)));
        scroller.set_reduce_motion(reduce_motion, max);
        let behavior = scroller.input(
            ScrollInput {
                t_us: now_us,
                distance: -f64::from(f32::from(delta)),
                kind,
                phase,
                program_reads_wheel: false,
            },
            max,
        );
        let position = scroller.position();
        let moving = scroller.is_moving();
        let before = f64::from(scrolled(handle));
        if !behavior.animates() {
            state.probe_pending = true;
            state.placed = Some(position);
            drop(state);
            place(handle, position);
        }
        moving || (position - before).abs() > f64::EPSILON
    }

    pub(crate) fn line(&self) -> Pixels {
        self.0.borrow().line
    }

    pub(crate) fn ease<H: ScrollableHandle>(&self, handle: &H, jump: impl FnOnce()) {
        let (stale, flight) = {
            let state = self.0.borrow();
            let flight = state
                .scroller
                .as_ref()
                .filter(|scroller| scroller.is_moving())
                .map(|scroller| (scroller.position(), scroller.target()));
            (state.stale, flight)
        };
        if stale {
            jump();
            return;
        }
        let current = flight.map_or_else(|| f64::from(scrolled(handle)), |(position, _)| position);
        if let Some((_, aim)) = flight {
            place(handle, aim);
        }
        let aim = scrolled(handle);
        jump();
        let to = scrolled(handle);
        if to == aim {
            if flight.is_some() {
                place(handle, current);
            }
            return;
        }
        let mut state = self.0.borrow_mut();
        let max = state.reach(handle);
        let now_us = state.now_us(Instant::now());
        let smooth = !state.reduce_motion();
        let scroller = state.scroller_at(current);
        scroller.set_reduce_motion(!smooth, max);
        if smooth {
            scroller.glide_to(now_us, f64::from(to), max);
            let position = scroller.position();
            state.placed = Some(position);
            drop(state);
            place(handle, position);
        } else {
            scroller.place(f64::from(to));
            state.placed = Some(f64::from(to));
        }
    }

    pub(crate) fn wheel_layer<H: ScrollableHandle + 'static>(&self, handle: H) -> impl IntoElement {
        self.layer(handle, None)
    }

    pub(crate) fn wheel_layer_restricted<H: ScrollableHandle + 'static>(
        &self,
        handle: H,
        sideways: impl Fn(&ScrollEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        self.layer(handle, Some(Rc::new(sideways)))
    }

    fn layer<H: ScrollableHandle + 'static>(
        &self,
        handle: H,
        sideways: Option<Rc<SidewaysWheel>>,
    ) -> impl IntoElement {
        let this = self.clone();
        let gesture = Rc::new(RefCell::new(OngoingScroll::default()));
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                this.painted_in(window);
                let view = window.current_view();
                let this = this.clone();
                let sideways = sideways.clone();
                let gesture = gesture.clone();
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx: &mut App| {
                    if phase != DispatchPhase::Capture || !hitbox.should_handle_scroll(window) {
                        return;
                    }
                    let Some(sideways) = &sideways else {
                        if takes_the_wheel(event, this.line(), handle.viewport().size) {
                            cx.stop_propagation();
                        }
                        if this.wheel(&handle, event) {
                            cx.notify(view);
                        }
                        return;
                    };
                    let mut vertical = event.clone();
                    vertical.delta = match event.delta {
                        ScrollDelta::Pixels(mut delta) => {
                            gesture.borrow_mut().filter(&mut delta, event.touch_phase);
                            ScrollDelta::Pixels(point(px(0.), delta.y))
                        }
                        ScrollDelta::Lines(lines) => ScrollDelta::Lines(point(0., lines.y)),
                        ScrollDelta::Pages(pages) => ScrollDelta::Pages(point(0., pages.y)),
                    };
                    cx.stop_propagation();
                    if this.wheel(&handle, &vertical) {
                        cx.notify(view);
                    }
                    sideways(event, window, cx);
                });
            },
        )
        .absolute()
        .top_0()
        .right_0()
        .bottom_0()
        .left_0()
    }
}

#[cfg(test)]
mod tests;
