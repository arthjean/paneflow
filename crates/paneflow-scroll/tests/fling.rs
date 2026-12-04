#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use paneflow_scroll::{
    Direction, FlingTuning, FrameClock, Grid, InputKind, Phase, Platform, PreciseTracker, Release,
    ScrollInput, Scroller, Stroke,
};

const ROW: f64 = 17.0;
const ROOMY: f64 = 1_000_000.0;
const SETTLE: f64 = 0.5;

fn wayland(position: f64) -> Scroller {
    Scroller::new(Grid::rows(ROW, 1.0), Platform::LinuxWayland, position)
}

fn precise(t_us: u64, distance: f64, phase: Phase) -> ScrollInput {
    ScrollInput {
        t_us,
        distance,
        kind: InputKind::Precise,
        phase,
        program_reads_wheel: false,
    }
}

fn flick(velocity_px_s: f64) -> Vec<ScrollInput> {
    Stroke {
        rate_hz: 90.0,
        jitter: 0.25,
        duration_ms: 300.0,
        velocity_px_s,
        direction: Direction::IntoHistory,
    }
    .generate(0xF11C)
    .iter()
    .map(|event| precise(event.t_us, f64::from(event.dy), event.phase))
    .collect()
}

fn feed(scroller: &mut Scroller, inputs: &[ScrollInput], max: f64) -> u64 {
    for input in inputs {
        scroller.input(*input, max);
    }
    inputs.last().unwrap().t_us
}

fn rest(scroller: &mut Scroller, from_us: u64, hz: f64, max: f64) -> (f64, Vec<(u64, f64)>) {
    let mut path = Vec::new();
    for tick in (FrameClock { hz }).ticks(5_000_000) {
        let at = from_us + tick;
        let sample = scroller.sample(at, max);
        path.push((at, sample.position));
        if !sample.moving {
            return (sample.position, path);
        }
    }
    panic!("the fling never rested");
}

#[test]
fn the_release_velocity_is_the_recent_distance_over_the_time_it_spans() {
    let mut tracker = PreciseTracker::new(Grid::rows(ROW, 1.0), 0.0);
    tracker.begin(0, ROOMY);
    for (t_us, delta) in [
        (10_000, 5.0),
        (100_000, 7.0),
        (160_000, 9.0),
        (200_000, 11.0),
        (250_000, 13.0),
    ] {
        tracker.moved(t_us, delta, ROOMY);
    }
    let velocity = tracker.release_velocity(260_000).unwrap();
    let expected = (9.0 + 11.0 + 13.0) / 0.090;
    assert!(
        (velocity - expected).abs() < 1e-9,
        "{velocity} against {expected}"
    );
}

#[test]
fn a_fast_release_decays_exponentially_with_a_quarter_second_time_constant() {
    let mut scroller = wayland(0.0);
    let released = feed(&mut scroller, &flick(1_500.0), ROOMY);
    let (rest_at, path) = rest(&mut scroller, released, 144.0, ROOMY);
    let tau = FlingTuning::default().tau_us;
    let (t0, p0) = path[0];
    for &(t, p) in path
        .iter()
        .skip(1)
        .filter(|(_, p)| (rest_at - p).abs() > SETTLE)
    {
        let expected = (rest_at - p0) * (-((t - t0) as f64) / tau).exp();
        assert!(((rest_at - p) - expected).abs() < 1e-6, "{t}: {p}");
    }
    assert!(rest_at > 600.0);
}

#[test]
fn a_fling_rests_on_the_nearest_row_within_half_a_row_of_its_natural_stop() {
    for velocity in [60.0, 400.0, 1_500.0, 4_000.0] {
        let mut tracker = PreciseTracker::new(Grid::rows(ROW, 1.0), 0.0);
        tracker.begin(0, ROOMY);
        let mut t_us = 0;
        for _ in 0..20 {
            t_us += 11_000;
            tracker.moved(t_us, velocity * 0.011, ROOMY);
        }
        let release_velocity = tracker.release_velocity(t_us + 11_000).unwrap();
        tracker.release(t_us + 11_000, Release::Fling, ROOMY);
        assert!(tracker.is_flinging(), "{velocity}");
        let natural = tracker.received() + release_velocity * FlingTuning::default().tau_us / 1e6;
        let mut at = t_us + 11_000;
        let position = loop {
            at += 8_000;
            let sample = tracker.sample(at, ROOMY);
            if !sample.moving {
                break sample.position;
            }
        };
        assert_eq!(position, (position / ROW).round() * ROW, "{velocity}");
        assert!(
            (position - natural).abs() <= ROW / 2.0,
            "{velocity}: {position} for {natural}"
        );
    }
}

#[test]
fn a_release_with_fewer_than_two_recent_events_settles_without_a_fling() {
    let mut scroller = wayland(0.0);
    feed(
        &mut scroller,
        &[
            precise(0, 0.0, Phase::Started),
            precise(10_000, 40.0, Phase::Moved),
            precise(300_000, 40.0, Phase::Moved),
            precise(310_000, 0.0, Phase::Ended),
        ],
        ROOMY,
    );
    let (position, _) = rest(&mut scroller, 310_000, 60.0, ROOMY);
    assert_eq!(position, 5.0 * ROW);
}

#[test]
fn a_slow_release_settles_on_the_row_without_a_fling() {
    let mut scroller = wayland(0.0);
    let released = feed(&mut scroller, &flick(30.0), ROOMY);
    let target = scroller.target();
    let (position, _) = rest(&mut scroller, released, 60.0, ROOMY);
    assert_eq!(position, (target / ROW).round() * ROW);
}

#[test]
fn a_new_stroke_stops_a_running_fling_where_it_is() {
    let mut scroller = wayland(0.0);
    let released = feed(&mut scroller, &flick(1_500.0), ROOMY);
    let moving = scroller.sample(released + 40_000, ROOMY).position;
    scroller.input(precise(released + 50_000, 0.0, Phase::Started), ROOMY);
    let stopped = scroller.position();
    assert!(stopped > moving);
    assert!(scroller.sample(released + 66_000, ROOMY).position <= stopped);
}

#[test]
fn a_cancel_during_a_fling_settles_on_the_first_row_not_behind_where_it_stopped() {
    let mut scroller = wayland(0.0);
    let released = feed(&mut scroller, &flick(1_500.0), ROOMY);
    scroller.sample(released + 40_000, ROOMY);
    scroller.cancel(released + 50_000, ROOMY);
    let cancelled_at = scroller.position();
    let (position, path) = rest(&mut scroller, released + 50_000, 60.0, ROOMY);
    assert_eq!(position, (cancelled_at / ROW).ceil() * ROW);
    for pair in path.windows(2) {
        assert!(pair[1].1 >= pair[0].1, "{pair:?}");
    }
}

#[test]
fn a_fling_into_the_content_bound_stops_on_it_without_overshoot() {
    let max = 40.0 * ROW;
    let mut scroller = wayland(0.0);
    let released = feed(&mut scroller, &flick(1_500.0), max);
    let (position, path) = rest(&mut scroller, released, 144.0, max);
    assert_eq!(position, max);
    assert!(path.iter().all(|&(_, p)| p <= max));
}

#[test]
fn the_same_flick_rests_on_the_same_row_at_60_and_144_hz() {
    let rests: Vec<f64> = [60.0, 144.0]
        .iter()
        .map(|&hz| {
            let mut scroller = wayland(0.0);
            let inputs = flick(1_500.0);
            let mut next = 0;
            let mut at = 0;
            for tick in (FrameClock { hz }).ticks(inputs.last().unwrap().t_us) {
                while let Some(input) = inputs.get(next).filter(|input| input.t_us < tick) {
                    scroller.input(*input, ROOMY);
                    next += 1;
                }
                scroller.sample(tick, ROOMY);
                at = tick;
            }
            for input in &inputs[next..] {
                scroller.input(*input, ROOMY);
            }
            rest(
                &mut scroller,
                at.max(inputs.last().unwrap().t_us),
                hz,
                ROOMY,
            )
            .0
        })
        .collect();
    assert_eq!(rests[0], rests[1]);
}
