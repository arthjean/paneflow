use super::*;
use gpui::{AppContext as _, Bounds, Point};
use paneflow_scroll::Expectation;
use paneflow_scroll::{DeltaKind, Family, FrameRecord, InputRecord, score, suite};
use std::cell::Cell;
use std::time::Duration;

const NOTCH: f64 = 60.;
const TAU_MS: f64 = 60.;
const SETTLED_PX: f64 = 0.5;

const PAGE: f32 = 240.;

#[derive(Clone, Default)]
struct Fake(Rc<(Cell<f32>, Cell<f32>)>);

impl Fake {
    fn new(offset: f32, max: f32) -> Self {
        let fake = Self::default();
        fake.0.0.set(offset);
        fake.0.1.set(max);
        fake
    }

    fn shrink_to(&self, max: f32) {
        self.0.1.set(max);
        self.0.0.set(self.0.0.get().min(max));
    }

    fn at(&self) -> f64 {
        f64::from(self.0.0.get())
    }
}

impl ScrollableHandle for Fake {
    fn viewport(&self) -> Bounds<Pixels> {
        Bounds {
            size: gpui::size(px(PAGE), px(PAGE)),
            ..Default::default()
        }
    }

    fn max_offset(&self) -> Point<Pixels> {
        point(px(0.), px(self.0.1.get()))
    }

    fn offset(&self) -> Point<Pixels> {
        point(px(0.), px(-self.0.0.get()))
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let max = self.0.1.get();
        self.0.0.set((-f32::from(offset.y)).clamp(0., max));
    }
}

fn notch(lines: f32) -> ScrollEvent {
    ScrollEvent {
        delta: ScrollDelta::Lines(point(0., lines)),
        ..Default::default()
    }
}

fn stroke(dy: f32, phase: TouchPhase) -> ScrollEvent {
    ScrollEvent {
        delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
        touch_phase: phase,
        ..Default::default()
    }
}

fn smooth(platform: Platform) -> SmoothScroll {
    let scroll = SmoothScroll::named("test").on_platform(platform);
    scroll.force_reduce_motion(false);
    scroll
}

fn after(start: Instant, us: u64) -> Instant {
    start + Duration::from_micros(us)
}

fn previous_glide(start: f64, distance: f64, elapsed_ms: f64) -> f64 {
    let target = start + distance;
    let position = target - distance * (-elapsed_ms / TAU_MS).exp();
    if (target - position).abs() <= SETTLED_PX {
        target
    } else {
        position
    }
}

fn rest(scroll: &SmoothScroll, handle: &Fake, from: Instant, scale: f32) -> f64 {
    let mut t = 0;
    while scroll.is_moving() {
        t += 8_000;
        assert!(t < 5_000_000, "the glide never rests");
        scroll.step(handle, after(from, t), scale);
    }
    handle.at()
}

#[test]
fn a_lone_notch_follows_the_previous_settings_glide_within_half_a_pixel() {
    for hz in [60_u64, 120, 144] {
        for scale in [1.0_f32, 2.0] {
            let handle = Fake::new(200., 10_000.);
            let scroll = smooth(Platform::LinuxX11);
            let start = Instant::now();
            scroll.step(&handle, start, scale);
            assert!(scroll.wheel_at(&handle, &notch(-3.), start));
            let frame_us = 1_000_000 / hz;
            for frame in 1..=(hz / 2) {
                let t = frame * frame_us;
                scroll.step(&handle, after(start, t), scale);
                let expected = previous_glide(200., NOTCH, t as f64 / 1_000.);
                assert!(
                    (handle.at() - expected).abs() <= SETTLED_PX,
                    "{hz} Hz at scale {scale}, frame {frame}: {} against {expected}",
                    handle.at()
                );
            }
            assert_eq!(handle.at(), 260.);
            assert!(!scroll.is_moving());
        }
    }
}

fn wheel_trace(events: &[InputRecord]) -> Vec<(u64, ScrollEvent)> {
    events
        .iter()
        .map(|event| {
            let delta = match event.kind {
                DeltaKind::Lines => ScrollDelta::Lines(point(event.dx, event.dy)),
                DeltaKind::Pixels => ScrollDelta::Pixels(point(px(event.dx), px(event.dy))),
            };
            let touch_phase = match event.phase {
                Phase::Started => TouchPhase::Started,
                Phase::Moved => TouchPhase::Moved,
                Phase::Ended => TouchPhase::Ended,
                Phase::Cancelled => TouchPhase::Cancelled,
            };
            (
                event.t_us,
                ScrollEvent {
                    delta,
                    touch_phase,
                    ..Default::default()
                },
            )
        })
        .collect()
}

fn replay_through_the_widget(
    events: &[InputRecord],
    platform: Platform,
    hz: u64,
    scale: f32,
) -> (Vec<FrameRecord>, f64) {
    let start_at = 100_000.;
    let handle = Fake::new(start_at as f32, 200_000.);
    let scroll = smooth(platform);
    let epoch = Instant::now();
    scroll.step(&handle, epoch, scale);
    let mut inputs = wheel_trace(events).into_iter().peekable();
    let frame_us = 1_000_000 / hz;
    let mut frames = Vec::new();
    let mut t = 0;
    while t < 5_000_000 {
        t += frame_us;
        while let Some((_, event)) = inputs.next_if(|(at, _)| *at <= t) {
            scroll.wheel_at(
                &handle,
                &event,
                after(epoch, t.saturating_sub(frame_us / 2)),
            );
        }
        if let Some(step) = scroll.step(&handle, after(epoch, t), scale) {
            frames.push(FrameRecord {
                t_us: t,
                surface: "test".into(),
                target: step.position,
                painted: handle.at(),
                quantum: 1.0 / f64::from(scale),
                overscan_above: 0,
                overscan_below: 0,
                clamped: false,
                requested: step.moving,
                scale: scale.max(1.0),
            });
        }
        if inputs.peek().is_none() && !scroll.is_moving() {
            break;
        }
    }
    (frames, start_at)
}

#[test]
fn every_suite_notch_train_glides_evenly_and_rests_on_a_device_pixel_through_the_widget() {
    for trace in suite()
        .into_iter()
        .filter(|trace| trace.family == Family::NotchTrain)
    {
        for (hz, scale) in [(60, 1.0_f32), (144, 2.0)] {
            let (frames, start) =
                replay_through_the_widget(&trace.events, Platform::LinuxX11, hz, scale);
            let mut expectation =
                Expectation::from_trace(&trace.events, f64::from(f32::from(WHEEL_LINE)), -1.0, 1.0);
            expectation.start = start;
            let verdict = score(&frames, &expectation);
            let context = format!("{} at {hz} Hz, scale {scale}: {verdict:?}", trace.name);
            assert_eq!(verdict.m1, 0, "{context}");
            assert!(verdict.m2.is_none_or(|m2| m2 <= 0.35), "{context}");
            assert_eq!(verdict.m3, Some(0.0), "{context}");
            assert_eq!(verdict.m4, Some(0.0), "{context}");
            assert_eq!(verdict.m5, 0, "{context}");
            assert_eq!(verdict.m6, Some(1), "{context}");
            assert_eq!(verdict.m8, 0, "{context}");
        }
    }
}

#[test]
fn a_glide_rests_on_a_whole_device_pixel_at_scale_one_and_two() {
    for scale in [1.0_f32, 2.0] {
        let handle = Fake::new(10.3, 10_000.);
        let scroll = smooth(Platform::Windows);
        let start = Instant::now();
        scroll.step(&handle, start, scale);
        scroll.wheel_at(&handle, &notch(-1.), start);
        let at = rest(&scroll, &handle, start, scale);
        let device = at * f64::from(scale);
        assert_eq!(device, device.round(), "scale {scale} rests at {at}");

        let handle = Fake::new(0., 10_000.);
        let scroll = smooth(Platform::LinuxX11);
        scroll.step(&handle, start, scale);
        scroll.ease(&handle, || handle.set_offset(point(px(0.), px(-333.77))));
        let at = rest(&scroll, &handle, start, scale);
        let device = at * f64::from(scale);
        assert_eq!(
            device,
            device.round(),
            "scale {scale}: a reveal rests at {at}"
        );
    }
}

#[test]
fn a_touchpad_stroke_tracks_and_settles_on_a_device_pixel() {
    let handle = Fake::new(0., 10_000.);
    let scroll = smooth(Platform::Windows);
    let start = Instant::now();
    scroll.step(&handle, start, 1.0);
    scroll.wheel_at(&handle, &stroke(-7.4, TouchPhase::Started), start);
    for frame in 1..=6 {
        scroll.wheel_at(
            &handle,
            &stroke(-7.4, TouchPhase::Moved),
            after(start, frame * 8_000),
        );
    }
    scroll.wheel_at(
        &handle,
        &stroke(0., TouchPhase::Ended),
        after(start, 56_000),
    );
    let at = rest(&scroll, &handle, start, 1.0);
    assert_eq!(at, at.round());
    assert!((52.0..=53.0).contains(&at), "{at}");
}

#[test]
fn reduce_motion_moves_a_notch_and_a_stroke_at_once() {
    let handle = Fake::new(10., 10_000.);
    let scroll = smooth(Platform::LinuxWayland);
    scroll.force_reduce_motion(true);
    let start = Instant::now();
    assert!(scroll.wheel_at(&handle, &notch(-3.), start));
    assert_eq!(handle.at(), 10. + NOTCH);
    assert!(!scroll.is_moving());
    scroll.wheel_at(&handle, &stroke(-5., TouchPhase::Moved), start);
    assert_eq!(handle.at(), 10. + NOTCH + 5.);
    assert!(!scroll.is_moving());
    scroll.ease(&handle, || handle.set_offset(point(px(0.), px(-300.))));
    assert_eq!((handle.at(), scroll.is_moving()), (300., false));
}

#[test]
fn turning_reduce_motion_on_mid_glide_lands_on_the_next_frame() {
    let handle = Fake::new(0., 10_000.);
    let scroll = smooth(Platform::LinuxX11);
    let start = Instant::now();
    scroll.step(&handle, start, 1.0);
    scroll.wheel_at(&handle, &notch(-3.), start);
    scroll.step(&handle, after(start, 16_000), 1.0);
    assert!(handle.at() > 0. && handle.at() < NOTCH);
    scroll.force_reduce_motion(true);
    scroll.step(&handle, after(start, 32_000), 1.0);
    assert_eq!((handle.at(), scroll.is_moving()), (NOTCH, false));
}

#[test]
fn content_replaced_during_a_glide_makes_the_next_ease_jump() {
    let handle = Fake::new(0., 10_000.);
    let scroll = smooth(Platform::LinuxX11);
    let start = Instant::now();
    scroll.step(&handle, start, 1.0);
    scroll.wheel_at(&handle, &notch(-3.), start);
    scroll.step(&handle, after(start, 16_000), 1.0);
    assert!(scroll.is_moving());
    scroll.content_replaced();
    assert!(!scroll.is_moving());
    scroll.ease(&handle, || handle.set_offset(point(px(0.), px(-500.))));
    assert_eq!((handle.at(), scroll.is_moving()), (500., false));
    assert!(
        !scroll.wheel_at(&handle, &notch(-3.), start),
        "a stale view ignores the wheel until it is painted"
    );
    assert_eq!(handle.at(), 500.);
    scroll.painted();
    scroll.wheel_at(&handle, &notch(-3.), after(start, 40_000));
    assert!(scroll.is_moving());
}

#[test]
fn a_move_made_elsewhere_during_a_glide_stops_it_where_it_was_put() {
    let handle = Fake::new(0., 10_000.);
    let scroll = smooth(Platform::LinuxX11);
    let start = Instant::now();
    scroll.step(&handle, start, 1.0);
    scroll.wheel_at(&handle, &notch(-30.), start);
    scroll.step(&handle, after(start, 16_000), 1.0);
    handle.set_offset(point(px(0.), px(-4_000.)));
    scroll.step(&handle, after(start, 32_000), 1.0);
    assert!(!scroll.is_moving());
    scroll.step(&handle, after(start, 48_000), 1.0);
    assert_eq!(handle.at(), 4_000.);
}

#[test]
fn content_that_shrinks_under_a_glide_clamps_it_without_panicking() {
    let handle = Fake::new(0., 10_000.);
    let scroll = smooth(Platform::LinuxX11);
    let start = Instant::now();
    scroll.step(&handle, start, 1.0);
    scroll.wheel_at(&handle, &notch(-30.), start);
    scroll.step(&handle, after(start, 16_000), 1.0);
    handle.shrink_to(120.);
    let at = rest(&scroll, &handle, start, 1.0);
    assert!(at <= 120., "{at}");
    handle.shrink_to(0.);
    scroll.wheel_at(&handle, &notch(-3.), after(start, 9_000_000));
    rest(&scroll, &handle, after(start, 9_000_000), 1.0);
    assert_eq!(handle.at(), 0.);
}

#[test]
fn a_notch_mid_glide_continues_from_the_glide() {
    let handle = Fake::new(0., 10_000.);
    let scroll = smooth(Platform::LinuxX11);
    let start = Instant::now();
    scroll.step(&handle, start, 1.0);
    scroll.wheel_at(&handle, &notch(-3.), start);
    scroll.step(&handle, after(start, 16_000), 1.0);
    let lagging = handle.at();
    scroll.wheel_at(&handle, &notch(-3.), after(start, 20_000));
    scroll.step(&handle, after(start, 24_000), 1.0);
    assert!(handle.at() >= lagging);
    assert_eq!(rest(&scroll, &handle, start, 1.0), 2. * NOTCH);
}

struct Wheeled {
    list: gpui::ListState,
    scroll: SmoothScroll,
}

impl gpui::Render for Wheeled {
    fn render(&mut self, window: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        use gpui::ParentElement as _;
        self.scroll.settle(&self.list, window);
        gpui::div()
            .relative()
            .size_full()
            .child(
                gpui::list(self.list.clone(), |_, _, _| {
                    gpui::div().h(px(100.)).w_full().into_any_element()
                })
                .size_full(),
            )
            .child(self.scroll.wheel_layer(self.list.clone()))
    }
}

fn wheeled(
    cx: &mut gpui::TestAppContext,
    scroll: SmoothScroll,
) -> (gpui::ListState, gpui::VisualTestContext) {
    let mut cx = cx.add_empty_window();
    let list = gpui::ListState::new(10, gpui::ListAlignment::Top, px(0.)).measure_all();
    let state = list.clone();
    cx.draw(
        point(px(0.), px(0.)),
        gpui::size(px(200.), px(200.)),
        |_, cx| {
            cx.new(|_| Wheeled {
                list: state,
                scroll,
            })
            .into_any_element()
        },
    );
    (list, cx)
}

fn wheel(cx: &mut gpui::VisualTestContext, delta: ScrollDelta) {
    cx.simulate_event(ScrollEvent {
        position: point(px(50.), px(50.)),
        delta,
        ..Default::default()
    });
}

#[gpui::test]
fn the_layer_takes_the_wheel_from_the_list(cx: &mut gpui::TestAppContext) {
    let scroll = smooth(Platform::LinuxX11);
    let (list, mut cx) = wheeled(cx, scroll.clone());
    let cx = &mut cx;
    wheel(cx, ScrollDelta::Lines(point(0., -3.)));
    assert!(
        scrolled(&list) < 3. * f32::from(WHEEL_LINE),
        "a notch must not jump: the list's own handler never sees it"
    );
    assert!(scroll.is_moving());
    cx.update(|window, _| scroll.settle_at(&list, Instant::now() + Duration::from_secs(5), window));
    assert_eq!(scrolled(&list), 3. * f32::from(WHEEL_LINE));
}

#[gpui::test]
fn reduce_motion_makes_the_layer_jump(cx: &mut gpui::TestAppContext) {
    let scroll = smooth(Platform::LinuxX11);
    scroll.force_reduce_motion(true);
    let (list, mut cx) = wheeled(cx, scroll.clone());
    let cx = &mut cx;
    wheel(cx, ScrollDelta::Lines(point(0., -3.)));
    assert_eq!(scrolled(&list), 3. * f32::from(WHEEL_LINE));
    assert!(!scroll.is_moving());
    wheel(cx, ScrollDelta::Pixels(point(px(0.), px(-5_000.))));
    assert_eq!(scrolled(&list), furthest(&list));
}

struct Restricted {
    scroll: gpui::ScrollHandle,
    smooth: SmoothScroll,
    sideways: Rc<RefCell<Vec<ScrollEvent>>>,
}

impl gpui::Render for Restricted {
    fn render(&mut self, window: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        use gpui::{InteractiveElement as _, ParentElement as _, StatefulInteractiveElement as _};
        self.smooth.settle(&self.scroll, window);
        let mut body = gpui::div()
            .id("restricted-body")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(gpui::div().h(px(4_000.)).w_full());
        body.style().restrict_scroll_to_axis = Some(true);
        let seen = self.sideways.clone();
        gpui::div()
            .relative()
            .size_full()
            .child(body)
            .child(self.smooth.wheel_layer_restricted(
                self.scroll.clone(),
                move |event: &ScrollEvent, _: &mut Window, _: &mut App| {
                    seen.borrow_mut().push(event.clone());
                },
            ))
    }
}

fn restricted(
    cx: &mut gpui::TestAppContext,
) -> (
    gpui::ScrollHandle,
    Rc<RefCell<Vec<ScrollEvent>>>,
    gpui::VisualTestContext,
) {
    let mut cx = cx.add_empty_window();
    let scroll = gpui::ScrollHandle::new();
    let sideways = Rc::new(RefCell::new(Vec::new()));
    let (handle, seen) = (scroll.clone(), sideways.clone());
    cx.draw(
        point(px(0.), px(0.)),
        gpui::size(px(300.), px(300.)),
        |_, cx| {
            cx.new(|_| Restricted {
                scroll: handle,
                smooth: smooth(Platform::Other),
                sideways: seen,
            })
            .into_any_element()
        },
    );
    (scroll, sideways, cx)
}

fn gesture(cx: &mut gpui::VisualTestContext, dx: f32, dy: f32, phase: TouchPhase) {
    cx.simulate_event(ScrollEvent {
        position: point(px(100.), px(100.)),
        delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
        touch_phase: phase,
        ..Default::default()
    });
}

#[gpui::test]
fn a_horizontal_or_shifted_wheel_goes_to_the_sideways_handler_untouched(
    cx: &mut gpui::TestAppContext,
) {
    let (scroll, sideways, mut cx) = restricted(cx);
    let cx = &mut cx;
    let shifted = ScrollEvent {
        position: point(px(100.), px(100.)),
        delta: ScrollDelta::Lines(point(-2., 0.)),
        modifiers: gpui::Modifiers::shift(),
        ..Default::default()
    };
    cx.simulate_event(shifted.clone());
    assert_eq!(
        scrolled(&scroll),
        0.,
        "a horizontal notch never scrolls down"
    );
    let seen = sideways.borrow();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].delta.pixel_delta(WHEEL_LINE, gpui::Size::default()),
        shifted.delta.pixel_delta(WHEEL_LINE, gpui::Size::default())
    );
    assert!(!seen[0].delta.precise());
    assert_eq!(seen[0].modifiers, shifted.modifiers);
}

#[gpui::test]
fn a_vertical_notch_scrolls_once_and_still_reaches_the_sideways_handler(
    cx: &mut gpui::TestAppContext,
) {
    let (scroll, sideways, mut cx) = restricted(cx);
    let cx = &mut cx;
    cx.simulate_event(ScrollEvent {
        position: point(px(100.), px(100.)),
        delta: ScrollDelta::Lines(point(0., -3.)),
        ..Default::default()
    });
    assert_eq!(
        scrolled(&scroll),
        60.,
        "the layer moves the body once; the body's own handler never sees the notch"
    );
    assert_eq!(sideways.borrow().len(), 1);
}

#[gpui::test]
fn a_gesture_locked_sideways_does_not_scroll_the_body(cx: &mut gpui::TestAppContext) {
    let (scroll, sideways, mut cx) = restricted(cx);
    let cx = &mut cx;
    gesture(cx, -20., -4., TouchPhase::Started);
    gesture(cx, -18., -5., TouchPhase::Moved);
    assert_eq!(
        scrolled(&scroll),
        0.,
        "the restriction keeps the body still"
    );
    assert_eq!(sideways.borrow().len(), 2);
    gesture(cx, 0., 0., TouchPhase::Ended);
    gesture(cx, -2., -30., TouchPhase::Started);
    gesture(cx, -3., -30., TouchPhase::Moved);
    assert_eq!(
        scrolled(&scroll),
        60.,
        "a new vertical gesture scrolls the body"
    );
}

struct Styled13 {
    scroll: gpui::ScrollHandle,
    smooth: Option<SmoothScroll>,
}

impl gpui::Render for Styled13 {
    fn render(&mut self, window: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        use gpui::{InteractiveElement as _, ParentElement as _, StatefulInteractiveElement as _};
        if let Some(smooth) = &self.smooth {
            smooth.settle(&self.scroll, window);
        }
        let body = gpui::div()
            .id("styled-body")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(gpui::div().h(px(4_000.)).w_full());
        gpui::div()
            .relative()
            .size_full()
            .text_size(px(13.))
            .child(body)
            .children(
                self.smooth
                    .as_ref()
                    .map(|smooth| smooth.wheel_layer(self.scroll.clone())),
            )
    }
}

fn notch_in_a_13px_view(cx: &mut gpui::TestAppContext, smooth: Option<SmoothScroll>) -> f32 {
    let mut cx = cx.add_empty_window();
    let cx = &mut cx;
    let scroll = gpui::ScrollHandle::new();
    let handle = scroll.clone();
    cx.draw(
        point(px(0.), px(0.)),
        gpui::size(px(300.), px(300.)),
        |_, cx| {
            cx.new(|_| Styled13 {
                scroll: handle,
                smooth,
            })
            .into_any_element()
        },
    );
    wheel(cx, ScrollDelta::Lines(point(0., -3.)));
    scrolled(&scroll)
}

#[gpui::test]
fn a_layout_line_moves_a_notch_as_far_as_the_view_scrolled_before_the_layer(
    cx: &mut gpui::TestAppContext,
) {
    let native = notch_in_a_13px_view(cx, None);
    let smooth = smooth(Platform::LinuxX11).with_layout_line();
    smooth.force_reduce_motion(true);
    let layered = notch_in_a_13px_view(cx, Some(smooth.clone()));
    assert!(
        native > 0. && native != 3. * f32::from(WHEEL_LINE),
        "{native}"
    );
    assert_eq!(smooth.line() * 3., px(native));
    assert_eq!(layered, native.round());
}

#[test]
fn a_page_of_the_wheel_moves_a_list_by_its_viewport() {
    let scroll = smooth(Platform::Windows);
    scroll.force_reduce_motion(true);
    let list = Fake::new(0., 1000.);
    let page = ScrollEvent {
        delta: ScrollDelta::Pages(point(0., -1.)),
        ..Default::default()
    };
    assert!(scroll.wheel_at(&list, &page, Instant::now()));
    assert_eq!(list.at(), f64::from(PAGE));
}
