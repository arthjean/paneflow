#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use paneflow_scroll::suite::{FRAME_RATES_HZ, os_momentum_strokes};
use paneflow_scroll::{
    Behavior, Expectation, Family, FrameClock, Grid, InputKind, Phase, Platform, Replay,
    ScrollInput, Scroller, replay, score, suite,
};

const ROW: f64 = 17.0;
const ROOMY: f64 = 1_000_000.0;

fn setup() -> Replay {
    Replay {
        line_px: ROW,
        max: ROOMY,
        sign: 1.0,
        surface: "terminal:1".into(),
    }
}

fn input(t_us: u64, distance: f64, kind: InputKind, phase: Phase) -> ScrollInput {
    ScrollInput {
        t_us,
        distance,
        kind,
        phase,
        program_reads_wheel: false,
    }
}

#[test]
fn reduce_motion_paints_no_intermediate_frame_for_any_suite_trace() {
    for platform in Platform::ALL {
        for trace in suite() {
            let mut scroller = Scroller::new(Grid::rows(ROW, 1.0), platform, 0.0);
            scroller.set_reduce_motion(true, ROOMY);
            let log = replay(
                &mut scroller,
                &trace.events,
                FrameClock { hz: 144.0 },
                &setup(),
            );
            assert!(
                log.iter().all(|frame| !frame.requested),
                "{} on {platform:?}",
                trace.name
            );
            assert!(
                log.iter()
                    .all(|frame| frame.painted == (frame.painted / ROW).round() * ROW),
                "{} on {platform:?}",
                trace.name
            );
        }
    }
}

#[test]
fn turning_reduce_motion_on_mid_glide_lands_on_the_target_at_once() {
    let mut scroller = Scroller::new(Grid::rows(ROW, 1.0), Platform::LinuxWayland, 0.0);
    scroller.input(input(0, 6.0 * ROW, InputKind::Notch, Phase::Moved), ROOMY);
    assert!(scroller.sample(16_000, ROOMY).moving);
    scroller.set_reduce_motion(true, ROOMY);
    let sample = scroller.sample(17_000, ROOMY);
    assert_eq!(sample.position, 6.0 * ROW);
    assert!(!sample.moving);
}

#[test]
fn x11_finger_input_moves_exactly_like_wayland() {
    let stroke = suite()
        .into_iter()
        .find(|trace| trace.family == Family::Stroke)
        .unwrap();
    let log = |platform| {
        let mut scroller = Scroller::new(Grid::rows(ROW, 1.0), platform, 0.0);
        replay(
            &mut scroller,
            &stroke.events,
            FrameClock { hz: 60.0 },
            &setup(),
        )
    };
    let x11 = log(Platform::LinuxX11);
    assert!(!x11.is_empty());
    assert_eq!(x11, log(Platform::LinuxWayland));
    let rest = x11.last().unwrap().painted;
    assert_eq!(rest, (rest / ROW).round() * ROW);
}

#[test]
fn macos_notches_move_at_once() {
    let mut scroller = Scroller::new(Grid::rows(ROW, 1.0), Platform::MacOs, 0.0);
    scroller.input(input(0, 3.0 * ROW, InputKind::Notch, Phase::Moved), ROOMY);
    let sample = scroller.sample(1_000, ROOMY);
    assert_eq!(sample.position, 3.0 * ROW);
    assert!(!sample.moving);
}

#[test]
fn a_wheel_the_program_reads_leaves_the_view_where_it_is() {
    let mut scroller = Scroller::new(Grid::rows(ROW, 1.0), Platform::LinuxWayland, 4.0 * ROW);
    let mut forwarded = input(0, 3.0 * ROW, InputKind::Notch, Phase::Moved);
    forwarded.program_reads_wheel = true;
    assert_eq!(scroller.input(forwarded, ROOMY), Behavior::ForwardToProgram);
    let sample = scroller.sample(16_000, ROOMY);
    assert_eq!(sample.position, 4.0 * ROW);
    assert!(!sample.moving);
}

#[test]
fn a_touchpad_stroke_takes_over_a_running_glide_from_where_it_is() {
    let mut scroller = Scroller::new(Grid::rows(ROW, 1.0), Platform::LinuxWayland, 0.0);
    scroller.input(input(0, 6.0 * ROW, InputKind::Notch, Phase::Moved), ROOMY);
    let gliding = scroller.sample(30_000, ROOMY).position;
    scroller.input(
        input(31_000, 0.0, InputKind::Precise, Phase::Started),
        ROOMY,
    );
    assert_eq!(scroller.position(), gliding);
    scroller.input(input(40_000, 10.0, InputKind::Precise, Phase::Moved), ROOMY);
    assert_eq!(scroller.target(), gliding + 10.0);
}

#[test]
fn every_generated_suite_trace_meets_every_target_at_every_frame_rate() {
    for trace in suite() {
        let platform = match trace.family {
            Family::Stroke => Platform::Windows,
            _ => Platform::LinuxWayland,
        };
        for hz in FRAME_RATES_HZ {
            let mut scroller = Scroller::new(Grid::rows(ROW, 1.0), platform, 0.0);
            let log = replay(&mut scroller, &trace.events, FrameClock { hz }, &setup());
            let verdict = score(&log, &Expectation::from_trace(&trace.events, ROW, 1.0, 1.0));
            assert!(
                verdict.pass,
                "{} at {hz} Hz: {:?}",
                trace.name, verdict.failures
            );
            assert_eq!(verdict.m6, Some(1), "{} at {hz} Hz", trace.name);
        }
    }
}

#[test]
fn os_momentum_strokes_meet_every_target_and_rest_on_a_row_under_the_macos_and_windows_policies() {
    for platform in [Platform::MacOs, Platform::Windows] {
        for trace in os_momentum_strokes() {
            for hz in FRAME_RATES_HZ {
                let mut scroller = Scroller::new(Grid::rows(ROW, 1.0), platform, 0.0);
                let log = replay(&mut scroller, &trace.events, FrameClock { hz }, &setup());
                let verdict = score(&log, &Expectation::from_trace(&trace.events, ROW, 1.0, 1.0));
                assert!(
                    verdict.pass,
                    "{platform:?} {} at {hz} Hz: {:?}",
                    trace.name, verdict.failures
                );
                assert_eq!(verdict.m1, 0);
                assert_eq!(verdict.m4, Some(0.0));
                let received: f64 = trace.events.iter().map(|event| f64::from(event.dy)).sum();
                let rest = verdict.rest_position.unwrap();
                assert!(
                    rest >= received - 0.01 && rest < received + ROW,
                    "{platform:?} {} at {hz} Hz: rest {rest} for {received} received, no own fling",
                    trace.name
                );
            }
        }
    }
}

#[test]
fn turning_reduce_motion_on_mid_stroke_lands_on_a_row_without_stepping_back() {
    for received in [3.0, 9.0, 14.0, 20.0, 26.0] {
        let mut scroller = Scroller::new(Grid::rows(ROW, 1.0), Platform::LinuxWayland, 0.0);
        scroller.input(input(0, 0.0, InputKind::Precise, Phase::Started), ROOMY);
        scroller.input(
            input(1_000, received, InputKind::Precise, Phase::Moved),
            ROOMY,
        );
        let before = scroller.sample(30_000, ROOMY).position;
        scroller.set_reduce_motion(true, ROOMY);
        let sample = scroller.sample(31_000, ROOMY);
        assert!(!sample.moving, "{received}");
        assert!(
            sample.position >= before,
            "{received}: {before} then {}",
            sample.position
        );
        assert!(
            sample.position >= received,
            "{received}: {}",
            sample.position
        );
        assert_eq!(sample.position, (sample.position / ROW).round() * ROW);
    }
}

#[test]
fn a_glide_to_a_destination_from_rest_follows_the_lone_notch_exponential() {
    let mut scroller = Scroller::new(Grid::device_pixels(1.0), Platform::LinuxX11, 100.0);
    scroller.glide_to(0, 400.0, ROOMY);
    for ms in [8_u64, 16, 33, 50, 100] {
        let sample = scroller.sample(ms * 1_000, ROOMY);
        let expected = 400.0 - 300.0 * (-(ms as f64) / 60.0).exp();
        assert!(
            (sample.position - expected).abs() <= 0.5,
            "{ms} ms: {} against {expected}",
            sample.position
        );
    }
    let rest = scroller.sample(2_000_000, ROOMY);
    assert_eq!((rest.position, rest.moving), (400.0, false));
}

#[test]
fn a_glide_to_rests_on_a_whole_device_pixel_within_the_content() {
    let mut scroller = Scroller::new(Grid::device_pixels(2.0), Platform::Windows, 0.0);
    scroller.glide_to(0, 123.37, 500.0);
    assert_eq!(scroller.sample(2_000_000, 500.0).position, 123.5);
    scroller.glide_to(2_000_000, 9_999.0, 500.0);
    assert_eq!(scroller.sample(4_000_000, 500.0).position, 500.0);
}

#[test]
fn a_glide_to_under_reduce_motion_lands_at_once() {
    let mut scroller = Scroller::new(Grid::device_pixels(1.0), Platform::LinuxWayland, 0.0);
    scroller.set_reduce_motion(true, ROOMY);
    scroller.glide_to(0, 250.0, ROOMY);
    assert_eq!((scroller.position(), scroller.is_moving()), (250.0, false));
}

#[test]
fn a_glide_to_mid_glide_keeps_moving_its_way_without_a_backward_frame() {
    let mut scroller = Scroller::new(Grid::device_pixels(1.0), Platform::LinuxX11, 0.0);
    scroller.glide_to(0, 300.0, ROOMY);
    let before = scroller.sample(16_000, ROOMY).position;
    scroller.glide_to(20_000, 600.0, ROOMY);
    let after = scroller.sample(33_000, ROOMY).position;
    assert!(after > before, "{before} then {after}");
}
