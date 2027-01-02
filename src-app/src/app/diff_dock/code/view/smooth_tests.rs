use std::time::{Duration, Instant};

use gpui::{Entity, Modifiers, TestAppContext, TouchPhase, VisualTestContext, point};
use paneflow_scroll::Platform;

use super::tests::*;
use super::*;

fn numbered(lines: usize) -> String {
    (0..lines)
        .map(|row| format!("line number {row}\n"))
        .collect()
}

fn notch(lines: f32) -> ScrollEvent {
    ScrollEvent {
        position: point(VIEWPORT.x / 2., VIEWPORT.y / 2.),
        delta: ScrollDelta::Lines(point(0.0, lines)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        ..Default::default()
    }
}

fn gliding(cx: &mut TestAppContext, name: &str) -> (Entity<CodeView>, VisualTestContext) {
    let (view, cx) = scrolled(cx, name, &numbered(2_000));
    view.read_with(&cx, |view, _| {
        view.smooth.clone().on_platform(Platform::LinuxX11);
        view.smooth.force_reduce_motion(false);
    });
    (view, cx)
}

fn settle_after(view: &Entity<CodeView>, cx: &mut VisualTestContext, wait: Duration) {
    cx.update(|window, cx| {
        let view = view.read(cx);
        view.smooth
            .advance_at(&view.scroll, Instant::now() + wait, window.scale_factor());
    });
}

#[gpui::test]
fn a_notch_through_apply_wheel_glides_and_rests_on_a_device_pixel(cx: &mut TestAppContext) {
    let (view, mut cx) = gliding(cx, "/nonexistent/glide.txt");
    let cx = &mut cx;
    cx.simulate_event(notch(-3.0));
    let first = view.read_with(cx, |view, _| view.scroll_offset_y());
    assert!(
        first < 3.0 * CODE_ROW_HEIGHT,
        "a notch glides instead of jumping: {first}"
    );
    assert!(view.read_with(cx, |view, _| view.smooth.is_moving()));
    settle_after(&view, cx, Duration::from_millis(30));
    let mid = view.read_with(cx, |view, _| view.scroll_offset_y());
    assert!(
        mid > first && mid < 3.0 * CODE_ROW_HEIGHT,
        "{first} then {mid}"
    );
    settle_after(&view, cx, Duration::from_secs(5));
    let rest = view.read_with(cx, |view, _| view.scroll_offset_y());
    assert_eq!(rest, 3.0 * CODE_ROW_HEIGHT);
    let scale = cx.update(|window, _| window.scale_factor());
    assert_eq!(rest * scale, (rest * scale).round());
    assert!(!view.read_with(cx, |view, _| view.smooth.is_moving()));
}

#[gpui::test]
fn a_reveal_during_a_glide_moves_the_view_at_once(cx: &mut TestAppContext) {
    let (view, mut cx) = gliding(cx, "/nonexistent/reveal-glide.txt");
    let cx = &mut cx;
    cx.simulate_event(notch(-30.0));
    settle_after(&view, cx, Duration::from_millis(16));
    assert!(view.read_with(cx, |view, _| view.smooth.is_moving()));
    view.update(cx, |view, cx| view.reveal(FileReveal::line(1_500), cx));
    cx.run_until_parked_with_frame();
    frame(&view, cx);
    let revealed = view.read_with(cx, |view, _| view.scroll_rows());
    assert!(revealed > 1_000.0, "the reveal lands at once: {revealed}");
    assert!(!view.read_with(cx, |view, _| view.smooth.is_moving()));
    settle_after(&view, cx, Duration::from_secs(5));
    assert_eq!(view.read_with(cx, |view, _| view.scroll_rows()), revealed);
}

#[gpui::test]
fn a_caret_move_during_a_glide_moves_the_view_at_once(cx: &mut TestAppContext) {
    let (view, mut cx) = gliding(cx, "/nonexistent/caret-glide.txt");
    let cx = &mut cx;
    cx.simulate_event(notch(-30.0));
    settle_after(&view, cx, Duration::from_millis(16));
    assert!(view.read_with(cx, |view, _| view.smooth.is_moving()));
    view.update(cx, |view, cx| view.set_cursor_row(1_800, cx));
    cx.run_until_parked_with_frame();
    frame(&view, cx);
    let revealed = view.read_with(cx, |view, _| view.scroll_rows());
    assert!(
        revealed > 1_700.0,
        "the caret is revealed at once: {revealed}"
    );
    assert!(!view.read_with(cx, |view, _| view.smooth.is_moving()));
    settle_after(&view, cx, Duration::from_secs(5));
    assert_eq!(view.read_with(cx, |view, _| view.scroll_rows()), revealed);
}

#[gpui::test]
fn reduce_motion_makes_the_editor_jump(cx: &mut TestAppContext) {
    let (view, mut cx) = gliding(cx, "/nonexistent/reduce.txt");
    let cx = &mut cx;
    view.read_with(cx, |view, _| view.smooth.force_reduce_motion(true));
    cx.simulate_event(notch(-3.0));
    assert_eq!(
        view.read_with(cx, |view, _| view.scroll_offset_y()),
        3.0 * CODE_ROW_HEIGHT
    );
    assert!(!view.read_with(cx, |view, _| view.smooth.is_moving()));
}
