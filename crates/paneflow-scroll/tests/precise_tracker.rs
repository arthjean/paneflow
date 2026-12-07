#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use paneflow_scroll::evaluate::{Variant, evaluate};
use paneflow_scroll::suite::{FRAME_RATES_HZ, STROKE_VELOCITY_PX_S};
use paneflow_scroll::{
    Expectation, Family, FrameClock, FrameRecord, Grid, InputKind, Phase, Platform, PreciseTracker,
    PreciseTuning, Release, Replay, ScrollInput, Scroller, SuiteTrace, replay, score, suite,
};

const ROW: f64 = 17.0;
const ROOMY: f64 = 1_000_000.0;
const SETTLE: f64 = 0.5;
const SETTLE_TAU_US: f64 = 60_000.0;
const SEEDS: u64 = 100;
const REGRET_MEAN_MAX: f64 = 0.05;

fn windows() -> Scroller {
    Scroller::new(Grid::rows(ROW, 1.0), Platform::Windows, 0.0)
}

fn setup() -> Replay {
    Replay {
        line_px: ROW,
        max: ROOMY,
        sign: 1.0,
        surface: "terminal:1".into(),
    }
}

fn strokes() -> Vec<SuiteTrace> {
    suite()
        .into_iter()
        .filter(|trace| trace.family == Family::Stroke)
        .collect()
}

fn released_at(trace: &SuiteTrace) -> u64 {
    trace
        .events
        .iter()
        .find(|event| event.phase == Phase::Ended)
        .unwrap()
        .t_us
}

fn tracking_part(log: &[FrameRecord], trace: &SuiteTrace) -> Vec<FrameRecord> {
    let released = released_at(trace);
    log.iter()
        .filter(|frame| frame.t_us <= released)
        .cloned()
        .collect()
}

#[test]
fn every_stroke_moves_on_the_first_frame_and_waits_at_most_the_delay_bound() {
    let bound_us = PreciseTuning::default().delay_max_us as u64;
    for trace in strokes() {
        for hz in FRAME_RATES_HZ {
            let log = replay(&mut windows(), &trace.events, FrameClock { hz }, &setup());
            let verdict = score(&log, &Expectation::from_trace(&trace.events, ROW, 1.0, 1.0));
            assert_eq!(verdict.m6, Some(1), "{} at {hz} Hz", trace.name);
            let lag = verdict.lag_max_us.unwrap();
            assert!(lag <= bound_us, "{} at {hz} Hz: lag {lag} us", trace.name);
        }
    }
}

#[test]
fn strokes_stay_near_the_smoothest_path_at_every_jitter_level_across_seeds() {
    let rows: Vec<_> = evaluate(&Variant::default(), 0..SEEDS)
        .into_iter()
        .filter(|row| row.family == Family::Stroke.label())
        .collect();
    assert_eq!(rows.len(), 3);
    for row in rows {
        assert!(row.regret_mean <= REGRET_MEAN_MAX, "{row:?}");
        assert!(
            row.lag_max_ms <= PreciseTuning::default().delay_max_us / 1_000.0,
            "{row:?}"
        );
        assert_eq!(
            (
                row.backward_runs,
                row.off_quantum_runs,
                row.unrested_runs,
                row.conservation_runs
            ),
            (0, 0, 0, 0),
            "{row:?}"
        );
    }
}

#[test]
fn strokes_never_step_back_while_the_fingers_move() {
    for trace in strokes() {
        for hz in FRAME_RATES_HZ {
            let log = replay(&mut windows(), &trace.events, FrameClock { hz }, &setup());
            let tracking = tracking_part(&log, &trace);
            let verdict = score(
                &tracking,
                &Expectation::from_trace(&trace.events, ROW, 1.0, 1.0),
            );
            assert_eq!(
                verdict.m1, 0,
                "{} at {hz} Hz: {:?}",
                trace.name, verdict.m1_frames
            );
        }
    }
}

#[test]
fn the_applied_position_lags_the_received_one_by_at_most_the_delay_bound() {
    let bound_us = PreciseTuning::default().delay_max_us;
    for trace in strokes() {
        for hz in FRAME_RATES_HZ {
            let mut tracker = PreciseTracker::new(Grid::rows(ROW, 1.0), 0.0);
            let mut next = 0;
            for tick in (FrameClock { hz }).ticks(released_at(&trace)) {
                while let Some(event) = trace.events.get(next).filter(|event| event.t_us < tick) {
                    tracker.moved(event.t_us, f64::from(event.dy), ROOMY);
                    next += 1;
                }
                let applied = tracker.sample(tick, ROOMY).position;
                let lag = tracker.received() - applied;
                let allowed = STROKE_VELOCITY_PX_S * bound_us / 1_000_000.0 + 1.0;
                assert!(
                    lag <= allowed,
                    "{} at {hz} Hz, {tick} us: lag {lag}",
                    trace.name
                );
                assert!(lag >= 0.0);
            }
        }
    }
}

fn rest_frame_position(log: &[FrameRecord], index: usize) -> f64 {
    log[index].painted
}

fn settle_after_release(trace: &SuiteTrace, hz: f64) -> (f64, f64, f64) {
    let mut tracker = PreciseTracker::new(Grid::rows(ROW, 1.0), 0.0);
    let clock = FrameClock { hz };
    let mut next = 0;
    let mut released = None;
    for tick in clock.ticks(released_at(trace) + 2_000_000) {
        while let Some(event) = trace.events.get(next).filter(|event| event.t_us < tick) {
            match event.phase {
                Phase::Started => tracker.begin(event.t_us, ROOMY),
                Phase::Moved => tracker.moved(event.t_us, f64::from(event.dy), ROOMY),
                Phase::Ended | Phase::Cancelled => {
                    tracker.release(event.t_us, Release::Settle, ROOMY);
                    released = Some((event.t_us, tracker.position()));
                }
            }
            next += 1;
        }
        let sample = tracker.sample(tick, ROOMY);
        if let Some((at_us, start)) = released.filter(|_| !sample.moving) {
            return (start, sample.position, (tick - at_us) as f64);
        }
    }
    panic!("{} never rested", trace.name);
}

#[test]
fn everything_received_is_applied_once_the_events_stop_for_the_quiet_window() {
    let quiet = PreciseTuning::default().quiet_us;
    let mut tracker = PreciseTracker::new(Grid::rows(ROW, 1.0), 0.0);
    tracker.begin(0, ROOMY);
    for step in 1..=12_u64 {
        tracker.moved(step * 11_000, 13.0, ROOMY);
        tracker.sample(step * 11_000 + 2_000, ROOMY);
    }
    let last = 12 * 11_000;
    assert_eq!(tracker.sample(last + quiet, ROOMY).position, 156.0);
}

#[test]
fn a_stroke_released_without_a_fling_rests_on_the_first_row_not_short_of_what_was_received() {
    for trace in strokes() {
        for hz in FRAME_RATES_HZ {
            let log = replay(&mut windows(), &trace.events, FrameClock { hz }, &setup());
            let verdict = score(&log, &Expectation::from_trace(&trace.events, ROW, 1.0, 1.0));
            assert_eq!(verdict.m4, Some(0.0), "{} at {hz} Hz", trace.name);
            assert_eq!(verdict.m3, Some(0.0), "{} at {hz} Hz", trace.name);
            assert_eq!(verdict.m5, 0, "{} at {hz} Hz", trace.name);
            let (start, rest, took) = settle_after_release(&trace, hz);
            assert_eq!(rest, rest_frame_position(&log, verdict.rest_frame.unwrap()));
            let distance = (rest - start).abs().max(SETTLE);
            let bound =
                SETTLE_TAU_US * (distance / SETTLE).ln().max(0.0) + (1_000_000.0 / hz).ceil();
            assert!(took <= bound, "{} at {hz} Hz took {took} us", trace.name);
        }
    }
}

fn rest_of(tracker: &mut PreciseTracker, from_us: u64) -> f64 {
    let mut now_us = from_us;
    while tracker.is_moving() {
        now_us += 8_000;
        tracker.sample(now_us, ROOMY);
    }
    tracker.position()
}

#[test]
fn momentum_after_a_settled_release_continues_from_what_was_received_not_from_the_rounded_row() {
    let mut tracker = PreciseTracker::new(Grid::rows(ROW, 1.0), 0.0);
    tracker.begin(0, ROOMY);
    for step in 1..=5 {
        tracker.moved(step * 8_000, 0.3 * ROW, ROOMY);
    }
    tracker.release(48_000, Release::Settle, ROOMY);
    assert_eq!(rest_of(&mut tracker, 48_000), 2.0 * ROW);
    for step in 0..4 {
        tracker.moved(400_000 + step * 16_000, 0.3 * ROW, ROOMY);
    }
    assert_eq!(
        rest_of(&mut tracker, 464_000),
        3.0 * ROW,
        "2.7 rows received in all rest on row 3, not on the settled row 2 plus 1.2 rounded up again"
    );

    let mut fresh = PreciseTracker::new(Grid::rows(ROW, 1.0), 0.0);
    fresh.begin(0, ROOMY);
    fresh.moved(8_000, 0.3 * ROW, ROOMY);
    fresh.release(16_000, Release::Settle, ROOMY);
    assert_eq!(rest_of(&mut fresh, 16_000), ROW);
    fresh.begin(1_000_000, ROOMY);
    fresh.moved(1_008_000, 0.3 * ROW, ROOMY);
    fresh.release(1_016_000, Release::Settle, ROOMY);
    assert_eq!(
        rest_of(&mut fresh, 1_016_000),
        2.0 * ROW,
        "a new gesture with its own start moves a row of its own"
    );
}

#[test]
fn an_event_older_than_the_previous_one_applies_in_arrival_order_without_stepping_back() {
    let mut scroller = windows();
    let mut input = move |t_us: u64, distance: f64, phase: Phase| {
        scroller.input(
            ScrollInput {
                t_us,
                distance,
                kind: InputKind::Precise,
                phase,
                program_reads_wheel: false,
            },
            ROOMY,
        );
        scroller.clone()
    };
    input(0, 0.0, Phase::Started);
    input(10_000, 20.0, Phase::Moved);
    input(20_000, 20.0, Phase::Moved);
    let mut scroller = input(15_000, 20.0, Phase::Moved);
    assert_eq!(scroller.target(), 60.0);
    let mut last = scroller.sample(25_000, ROOMY).position;
    for tick in (26_000..400_000).step_by(4_000) {
        let now = scroller.sample(tick, ROOMY).position;
        assert!(now >= last, "{now} after {last} at {tick}");
        last = now;
    }
    assert_eq!(last, 4.0 * ROW);
}
