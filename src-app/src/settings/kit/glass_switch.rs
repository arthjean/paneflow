use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    AnyElement, App, Bounds, BoxShadow, ClickEvent, Div, ElementId, Entity, Hsla,
    InteractiveElement, IntoElement, MouseButton, MouseClickEvent, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Path, PathBuilder, Pixels, RenderOnce, SharedString, Stateful,
    StyleRefinement, Styled, Window, canvas, div, point, prelude::*, px, rgb,
};

use super::Ink;
use crate::settings::components::with_alpha;
use crate::ui_primitives::{AccessibleControlExt, AnimatedHoverExt, lerp_color, reduce_motion};

const WIDTH: f32 = 40.;
const HEIGHT: f32 = 20.;
const THUMB_WIDTH: f32 = 24.;
const THUMB_HEIGHT: f32 = 16.;
const THUMB_INSET: f32 = 2.;
const GLASS_WIDTH: f32 = 36.;
const GLASS_HEIGHT: f32 = 24.;
const CENTER_OFF: f32 = 14.;
const CENTER_ON: f32 = 26.;
const CENTER_COMMIT: f32 = 20.;
const DRAG_THRESHOLD: f32 = 3.;

const SPRING_FREQUENCY: f32 = 26.19;
const SPRING_REST_DISTANCE: f32 = 0.005;
const SPRING_REST_SPEED: f32 = 0.05;

const LENS_OFFSET: f32 = -2.;
const LENS_ON_ALPHA: f32 = 0.35;
const LENS_ROWS: usize = 48;
const TRACK_ON: u32 = 0x00bc7d;
const LENS_ON: u32 = 0x00c778;
const TRACK_OFF_LIGHT: u32 = 0xe5e5e5;
const TRACK_OFF_DARK: u32 = 0xfafafa;
const TRACK_OFF_DARK_ALPHA: f32 = 0.15;
const LENS_OFF_DARK_SHARE: f32 = 0.55;

const GLASS_FILL_ALPHA: f32 = 0.15;
const GLASS_RING_ALPHA: f32 = 0.42;
const GLASS_LEFT_ALPHA: f32 = 0.95;
const GLASS_RIGHT: u32 = 0x7dd3fc;
const GLASS_RIGHT_ALPHA: f32 = 0.45;
const GLASS_BOTTOM_ALPHA: f32 = 0.18;
const THUMB_SHADOW_ALPHA: f32 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    glass: f32,
}

impl Pose {
    fn resting(on: bool) -> Self {
        let center = resting_center(on);
        Self {
            x: center - THUMB_WIDTH / 2.,
            y: THUMB_INSET,
            width: THUMB_WIDTH,
            height: THUMB_HEIGHT,
            glass: 0.,
        }
    }

    fn pressed_at(center: f32) -> Self {
        Self {
            x: center - GLASS_WIDTH / 2.,
            y: (HEIGHT - GLASS_HEIGHT) / 2.,
            width: GLASS_WIDTH,
            height: GLASS_HEIGHT,
            glass: 1.,
        }
    }

    fn values(self) -> [f32; 5] {
        [self.x, self.y, self.width, self.height, self.glass]
    }

    fn from_values([x, y, width, height, glass]: [f32; 5]) -> Self {
        Self {
            x,
            y,
            width,
            height,
            glass,
        }
    }
}

fn resting_center(on: bool) -> f32 {
    if on { CENTER_ON } else { CENTER_OFF }
}

#[derive(Clone, Copy)]
struct Spring {
    from: Pose,
    speed: [f32; 5],
    target: Pose,
    started_at: Instant,
}

impl Spring {
    fn resting_at(target: Pose, now: Instant) -> Self {
        Self {
            from: target,
            speed: [0.; 5],
            target,
            started_at: now,
        }
    }

    fn sample(&self, now: Instant) -> ([f32; 5], [f32; 5], bool) {
        let elapsed = now.saturating_duration_since(self.started_at).as_secs_f32();
        let decay = (-SPRING_FREQUENCY * elapsed).exp();
        let (from, target) = (self.from.values(), self.target.values());
        let mut values = target;
        let mut speeds = [0.; 5];
        let mut moving = false;
        for index in 0..values.len() {
            let distance = from[index] - target[index];
            let drive = self.speed[index] + SPRING_FREQUENCY * distance;
            let left = (distance + drive * elapsed) * decay;
            let speed = drive * decay - SPRING_FREQUENCY * left;
            if left.abs() > SPRING_REST_DISTANCE || speed.abs() > SPRING_REST_SPEED {
                values[index] += left;
                speeds[index] = speed;
                moving = true;
            }
        }
        (values, speeds, moving)
    }

    fn aim(&mut self, target: Pose, now: Instant) {
        if target == self.target {
            return;
        }
        let (values, speed, _) = self.sample(now);
        *self = Self {
            from: Pose::from_values(values),
            speed,
            target,
            started_at: now,
        };
    }

    fn pose_at(&self, now: Instant) -> (Pose, bool) {
        let (values, _, moving) = self.sample(now);
        (Pose::from_values(values), moving)
    }
}

struct Grip {
    down: MouseDownEvent,
    offset: f32,
    start: f32,
    center: f32,
    dragged: bool,
}

impl Grip {
    fn new(down: MouseDownEvent, pointer: f32, on: bool) -> Self {
        let center = resting_center(on);
        Self {
            down,
            offset: pointer - center,
            start: center,
            center,
            dragged: false,
        }
    }

    fn follow(&mut self, pointer: f32) {
        self.center = (pointer - self.offset).clamp(CENTER_OFF, CENTER_ON);
        self.dragged |= (self.center - self.start).abs() > DRAG_THRESHOLD;
    }

    fn released(&self, on: bool) -> bool {
        if self.dragged {
            self.center >= CENTER_COMMIT
        } else {
            !on
        }
    }
}

struct SwitchState {
    spring: Spring,
    grip: Option<Grip>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl SwitchState {
    fn new(on: bool) -> Self {
        Self {
            spring: Spring::resting_at(Pose::resting(on), Instant::now()),
            grip: None,
            bounds: Rc::default(),
        }
    }

    fn pointer(&self, x: Pixels) -> f32 {
        f32::from(x - self.bounds.get().left())
    }

    fn target(&self, on: bool) -> Pose {
        self.grip
            .as_ref()
            .map_or(Pose::resting(on), |grip| Pose::pressed_at(grip.center))
    }
}

type Activate = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub(crate) struct Switch {
    id: ElementId,
    base: Stateful<Div>,
    on: bool,
    ink: Ink,
    activate: Option<Activate>,
    overlays: Vec<AnyElement>,
}

pub(crate) fn switch(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    ink: Ink,
) -> Switch {
    let id: ElementId = id.into();
    Switch {
        base: div()
            .id(id.clone())
            .relative()
            .flex_none()
            .w(px(WIDTH))
            .h(px(HEIGHT))
            .focusable()
            .cursor(gpui::CursorStyle::Arrow)
            .role(gpui::accesskit::Role::Switch)
            .aria_label(label.into())
            .aria_toggled(if on {
                gpui::accesskit::Toggled::True
            } else {
                gpui::accesskit::Toggled::False
            }),
        id,
        on,
        ink,
        activate: None,
        overlays: Vec::new(),
    }
}

impl Switch {
    pub(crate) fn on_activate(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.activate = Some(Rc::new(handler));
        self
    }
}

impl Styled for Switch {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for Switch {
    fn interactivity(&mut self) -> &mut gpui::Interactivity {
        self.base.interactivity()
    }
}

impl ParentElement for Switch {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.overlays.extend(elements);
    }
}

impl RenderOnce for Switch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            base,
            on,
            ink,
            activate,
            overlays,
        } = self;
        let state = window.use_keyed_state((id.clone(), "state"), cx, |_, _| SwitchState::new(on));
        let now = Instant::now();
        let (pose, target, moving) = state.update(cx, |state, _| {
            let target = state.target(on);
            if reduce_motion() {
                state.spring = Spring::resting_at(target, now);
            } else {
                state.spring.aim(target, now);
            }
            let (pose, moving) = state.spring.pose_at(now);
            (pose, target, moving)
        });
        if moving {
            window.request_animation_frame();
        }

        let press = state.clone();
        base.on_mouse_down(MouseButton::Left, move |event, _, cx| {
            cx.stop_propagation();
            press.update(cx, |state, cx| {
                let pointer = state.pointer(event.position.x);
                state.grip = Some(Grip::new(event.clone(), pointer, on));
                cx.notify();
            });
        })
        .when_some(activate.clone(), |base, activate| {
            base.on_activate(move |event, window, cx| {
                if event.is_keyboard() {
                    activate(event, window, cx);
                }
            })
        })
        .child(track((id, "track").into(), on, ink))
        .when(pose.glass < 1., |base| base.child(thumb(pose)))
        .when(pose.glass > 0., |base| {
            base.child(glass_ring(pose))
                .child(glass(pose, target.x, on, ink))
        })
        .child(pointer_probe(state, on, activate))
        .children(overlays)
    }
}

fn track_off(ink: Ink) -> Hsla {
    if ink.light {
        Hsla::from(rgb(TRACK_OFF_LIGHT))
    } else {
        with_alpha(Hsla::from(rgb(TRACK_OFF_DARK)), TRACK_OFF_DARK_ALPHA)
    }
}

fn lens_off(ink: Ink) -> Hsla {
    if ink.light {
        track_off(ink)
    } else {
        with_alpha(
            Hsla::from(rgb(TRACK_OFF_DARK)),
            TRACK_OFF_DARK_ALPHA * LENS_OFF_DARK_SHARE,
        )
    }
}

fn track(id: ElementId, on: bool, ink: Ink) -> AnyElement {
    let (off, lit) = (track_off(ink), Hsla::from(rgb(TRACK_ON)));
    div()
        .id(id)
        .absolute()
        .inset_0()
        .rounded_full()
        .animated_toggle(on, move |track, delta| {
            track.style().bg(lerp_color(off, lit, delta));
            track.extend([div()
                .absolute()
                .inset_0()
                .rounded_full()
                .bg(lit.opacity(delta))
                .into_any_element()]);
        })
        .into_any_element()
}

fn placed(pose: Pose, outset: f32) -> Div {
    div()
        .absolute()
        .left(px(pose.x - outset))
        .top(px(pose.y - outset))
        .w(px(pose.width + 2. * outset))
        .h(px(pose.height + 2. * outset))
        .rounded_full()
}

fn thumb(pose: Pose) -> Div {
    let shade = gpui::black().opacity(THUMB_SHADOW_ALPHA);
    placed(pose, 0.)
        .opacity(1. - pose.glass)
        .bg(gpui::white())
        .shadow(vec![
            BoxShadow::new(px(0.), px(1.), shade).blur_radius(px(3.)),
            BoxShadow::new(px(0.), px(1.), shade)
                .blur_radius(px(2.))
                .spread_radius(px(-1.)),
        ])
}

fn glass_ring(pose: Pose) -> Div {
    placed(pose, 1.)
        .opacity(pose.glass)
        .border_1()
        .border_color(gpui::white().opacity(GLASS_RING_ALPHA))
}

fn glass(pose: Pose, target_x: f32, on: bool, ink: Ink) -> Div {
    let (off, lit) = (
        lens_off(ink),
        with_alpha(Hsla::from(rgb(LENS_ON)), LENS_ON_ALPHA),
    );
    let edge = |x: f32, y: f32, color: Hsla| BoxShadow::new(px(x), px(y), color).inset();
    placed(pose, 0.)
        .opacity(pose.glass)
        .bg(gpui::white().opacity(GLASS_FILL_ALPHA))
        .shadow(vec![
            edge(0., -1., gpui::black().opacity(GLASS_BOTTOM_ALPHA)).blur_radius(px(1.)),
            edge(
                -1.,
                0.,
                with_alpha(Hsla::from(rgb(GLASS_RIGHT)), GLASS_RIGHT_ALPHA),
            ),
            edge(1., 0., gpui::white().opacity(GLASS_LEFT_ALPHA)),
        ])
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    if let Some(path) = lens_path(bounds, LENS_OFFSET - target_x) {
                        window.paint_path(path, if on { lit } else { off });
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
}

fn capsule_span(left: f32, top: f32, width: f32, height: f32, y: f32) -> (f32, f32) {
    let radius = height.min(width) / 2.;
    let rise = (y - top - height / 2.).clamp(-radius, radius);
    let inset = radius - (radius * radius - rise * rise).max(0.).sqrt();
    (left + inset, left + width - inset)
}

fn lens_outline(width: f32, height: f32, track_left: f32) -> Vec<(f32, f32)> {
    let bottom = height.min(HEIGHT);
    let rows: Vec<_> = (0..=LENS_ROWS)
        .filter_map(|row| {
            let turn = std::f32::consts::PI * row as f32 / LENS_ROWS as f32;
            let y = bottom * (1. - turn.cos()) / 2.;
            let glass = capsule_span(0., 0., width, height, y);
            let track = capsule_span(track_left, 0., WIDTH, HEIGHT, y);
            let (left, right) = (glass.0.max(track.0), glass.1.min(track.1));
            (left < right).then_some((left, right, y))
        })
        .collect();
    let down = rows.iter().map(|(_, right, y)| (*right, *y));
    let up = rows.iter().rev().map(|(left, _, y)| (*left, *y));
    down.chain(up).collect()
}

fn lens_path(bounds: Bounds<Pixels>, track_left: f32) -> Option<Path> {
    let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let finite = [width, height, track_left]
        .into_iter()
        .chain([bounds.left(), bounds.top()].map(f32::from))
        .all(f32::is_finite);
    if !finite || width <= 0. || height <= 0. {
        return None;
    }
    let outline = lens_outline(width, height, track_left);
    let (first, rest) = outline.split_first()?;
    let place = |(x, y): (f32, f32)| bounds.origin + point(px(x), px(y));
    let mut builder = PathBuilder::fill();
    builder.move_to(place(*first));
    for corner in rest {
        builder.line_to(place(*corner));
    }
    builder.close();
    builder.build().ok()
}

fn pointer_probe(
    state: Entity<SwitchState>,
    on: bool,
    activate: Option<Activate>,
) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            state.read(cx).bounds.set(bounds);
            let drag = state.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if !phase.capture() || drag.read(cx).grip.is_none() {
                    return;
                }
                drag.update(cx, |state, cx| {
                    let pointer = state.pointer(event.position.x);
                    if event.pressed_button != Some(MouseButton::Left) {
                        state.grip = None;
                    } else if let Some(grip) = state.grip.as_mut() {
                        grip.follow(pointer);
                    }
                    cx.notify();
                });
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if !phase.capture()
                    || event.button != MouseButton::Left
                    || state.read(cx).grip.is_none()
                {
                    return;
                }
                let released = state.update(cx, |state, cx| {
                    let pointer = state.pointer(event.position.x);
                    let mut grip = state.grip.take()?;
                    grip.follow(pointer);
                    cx.notify();
                    Some(grip)
                });
                if let Some(grip) = released
                    && grip.released(on) != on
                    && let Some(activate) = activate.as_ref()
                {
                    let click = ClickEvent::Mouse(MouseClickEvent {
                        down: grip.down,
                        up: event.clone(),
                    });
                    activate(&click, window, cx);
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::{Context, Modifiers, Point, Render, TestAppContext, VisualTestContext};

    use super::*;

    struct Harness {
        on: bool,
        activations: usize,
        focus: gpui::FocusHandle,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let ink = Ink::of(crate::theme::active_palette());
            div().size_full().p(px(50.)).child(
                switch("switch", "Switch", self.on, ink)
                    .debug_selector(|| "switch".into())
                    .track_focus(&self.focus)
                    .on_activate(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.on = !this.on;
                        this.activations += 1;
                        cx.notify();
                    })),
            )
        }
    }

    fn harness(
        cx: &mut TestAppContext,
        on: bool,
    ) -> (Entity<Harness>, VisualTestContext, Bounds<Pixels>) {
        let (view, mut cx) = cx.add_window_view(|_, cx| Harness {
            on,
            activations: 0,
            focus: cx.focus_handle(),
        });
        cx.simulate_resize(gpui::size(px(300.), px(200.)));
        cx.update(|window, cx| window.draw(cx));
        let bounds = cx.debug_bounds("switch").expect("the switch is painted");
        (view, cx, bounds)
    }

    fn drag(cx: &mut VisualTestContext, stops: &[Point<Pixels>]) {
        let (first, rest) = stops.split_first().expect("a drag has a start");
        cx.simulate_mouse_down(*first, MouseButton::Left, Modifiers::default());
        for stop in rest {
            cx.simulate_mouse_move(*stop, MouseButton::Left, Modifiers::default());
        }
        let last = stops[stops.len() - 1];
        cx.simulate_mouse_up(last, MouseButton::Left, Modifiers::default());
    }

    fn outcome(view: &Entity<Harness>, cx: &mut VisualTestContext) -> (bool, usize) {
        view.read_with(cx, |view, _| (view.on, view.activations))
    }

    #[gpui::test]
    fn a_click_flips_the_switch_once(cx: &mut TestAppContext) {
        let (view, mut cx, bounds) = harness(cx, false);
        let cx = &mut cx;
        assert_eq!(bounds.size, gpui::size(px(WIDTH), px(HEIGHT)));
        cx.simulate_click(bounds.center(), Modifiers::default());
        assert_eq!(outcome(&view, cx), (true, 1));
        cx.simulate_click(bounds.center(), Modifiers::default());
        assert_eq!(outcome(&view, cx), (false, 2));
    }

    #[gpui::test]
    fn a_drag_commits_the_side_it_ends_on_even_outside_the_switch(cx: &mut TestAppContext) {
        let (view, mut cx, bounds) = harness(cx, false);
        let cx = &mut cx;
        let start = bounds.center();
        drag(cx, &[start, start + point(px(60.), px(40.))]);
        assert_eq!(outcome(&view, cx), (true, 1));
    }

    #[gpui::test]
    fn a_drag_brought_back_to_its_side_changes_nothing(cx: &mut TestAppContext) {
        let (view, mut cx, bounds) = harness(cx, false);
        let cx = &mut cx;
        let start = bounds.center();
        drag(cx, &[start, start + point(px(12.), px(0.)), start]);
        assert_eq!(outcome(&view, cx), (false, 0));
    }

    #[gpui::test]
    fn the_keyboard_flips_a_focused_switch_once(cx: &mut TestAppContext) {
        let (view, mut cx, _) = harness(cx, false);
        let cx = &mut cx;
        let focus = view.read_with(cx, |view, _| view.focus.clone());
        cx.update(|window, cx| {
            window.focus(&focus, cx);
            window.draw(cx);
        });
        let enter = gpui::Keystroke::parse("enter").expect("enter is a key");
        cx.simulate_event(gpui::KeyDownEvent {
            keystroke: enter.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(gpui::KeyUpEvent { keystroke: enter });
        assert_eq!(outcome(&view, cx), (true, 1));
    }

    #[test]
    fn the_thumb_rests_inside_the_track_and_swells_past_it_when_pressed() {
        for on in [false, true] {
            let rest = Pose::resting(on);
            assert_eq!(rest.x, if on { 14. } else { 2. });
            assert_eq!((rest.y, rest.width, rest.height), (2., 24., 16.));
            let pressed = Pose::pressed_at(resting_center(on));
            assert_eq!(pressed.x, if on { 8. } else { -4. });
            assert_eq!((pressed.y, pressed.width, pressed.height), (-2., 36., 24.));
        }
    }

    #[test]
    fn the_spring_settles_on_its_target_and_keeps_its_place_when_retargeted() {
        let start = Instant::now();
        let mut spring = Spring::resting_at(Pose::resting(false), start);
        spring.aim(Pose::pressed_at(CENTER_ON), start);
        let midway = start + Duration::from_millis(40);
        let (before, moving) = spring.pose_at(midway);
        assert!(moving);
        spring.aim(Pose::resting(true), midway);
        let (after, _) = spring.pose_at(midway);
        for (before, after) in before.values().into_iter().zip(after.values()) {
            assert!((before - after).abs() < 0.001, "{before} {after}");
        }
        let settled = spring.pose_at(midway + Duration::from_secs(2));
        assert_eq!(settled, (Pose::resting(true), false));
    }

    #[test]
    fn the_lens_stays_inside_the_glass_and_the_track_copy() {
        for on in [false, true] {
            let track_left = LENS_OFFSET - Pose::pressed_at(resting_center(on)).x;
            let outline = lens_outline(GLASS_WIDTH, GLASS_HEIGHT, track_left);
            assert!(outline.len() > LENS_ROWS);
            for (x, y) in outline {
                assert!((0. ..=HEIGHT).contains(&y));
                assert!(x >= track_left.max(0.) - 0.001);
                assert!(x <= (track_left + WIDTH).min(GLASS_WIDTH) + 0.001);
            }
        }
    }
}
