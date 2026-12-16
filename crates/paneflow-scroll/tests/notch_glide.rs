#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use paneflow_scroll::evaluate::{Variant, evaluate};
use paneflow_scroll::suite::{FRAME_RATES_HZ, frame_clocks};
use paneflow_scroll::{
    DeltaKind, Expectation, Family, FrameClock, FrameRecord, Grid, InputRecord, NotchGlide,
    NotchTuning, Phase, Platform, PreciseTuning, Replay, Scroller, Source, replay, score, suite,
};

const ROW: f64 = 17.0;
const TAU_US: f64 = 60_000.0;
const SETTLE: f64 = 0.5;
const ROOMY: f64 = 1_000_000.0;
const SEEDS: u64 = 100;
const REGRET_MEAN_BY_JITTER: [(f64, f64); 3] = [(0.0, 0.05), (0.25, 0.15), (0.5, 0.25)];
const STROKE_REGRET_MEAN_MAX: f64 = 0.05;

fn wayland(position: f64) -> Scroller {
    Scroller::new(Grid::rows(ROW, 1.0), Platform::LinuxWayland, position)
}

fn setup(max: f64) -> Replay {
    Replay {
        line_px: ROW,
        max,
        sign: 1.0,
        surface: "terminal:1".into(),
    }
}

fn notch(t_us: u64, lines: f32) -> InputRecord {
    InputRecord {
        t_us,
        kind: DeltaKind::Lines,
        dx: 0.0,
        dy: lines,
        phase: Phase::Moved,
        source: Source::Wheel,
    }
}

fn run(events: &[InputRecord], hz: f64, max: f64) -> Vec<FrameRecord> {
    replay(&mut wayland(0.0), events, FrameClock { hz }, &setup(max))
}

fn notch_traces() -> Vec<paneflow_scroll::SuiteTrace> {
    suite()
        .into_iter()
        .filter(|trace| matches!(trace.family, Family::LoneNotch | Family::NotchTrain))
        .collect()
}

#[test]
fn a_notch_at_rest_follows_the_first_order_glide_until_it_rests() {
    let distance = 3.0 * ROW;
    let mut glide = NotchGlide::new(Grid::rows(ROW, 1.0), 0.0);
    let t0 = 10_000;
    glide.notch(t0, distance, ROOMY);
    let mut rested_at = None;
    for t_us in (t0..t0 + 400_000).step_by(250) {
        let sample = glide.sample(t_us, ROOMY);
        if !sample.moving {
            rested_at = Some(t_us);
            assert_eq!(sample.position, distance);
            break;
        }
        let expected = distance - distance * (-((t_us - t0) as f64) / TAU_US).exp();
        assert!(
            (sample.position - expected).abs() <= 0.01,
            "t {t_us}: {} against {expected}",
            sample.position
        );
    }
    let bound_us = TAU_US * (distance / SETTLE).ln() + 250.0;
    let rested = rested_at.expect("the glide rests") - t0;
    assert!(rested as f64 <= bound_us, "rested after {rested} us");
}

#[test]
fn a_lone_notch_moves_on_the_first_frame_at_every_rate() {
    let lone = suite()
        .into_iter()
        .find(|trace| trace.family == Family::LoneNotch)
        .unwrap();
    for clock in frame_clocks() {
        let log = run(&lone.events, clock.hz, ROOMY);
        let verdict = score(&log, &Expectation::from_trace(&lone.events, ROW, 1.0, 1.0));
        assert_eq!(verdict.m6, Some(1), "{} Hz", clock.hz);
        assert!(verdict.pass, "{} Hz: {:?}", clock.hz, verdict.failures);
    }
}

#[test]
fn notch_trains_and_strokes_stay_near_the_smoothest_path_at_every_jitter_level_across_seeds() {
    let tuning = NotchTuning::default();
    let lag_bound_ms = (tuning.delay_max_us + 1_000_000.0 / 60.0) / 1_000.0;
    let evaluated = evaluate(&Variant::default(), 0..SEEDS);
    let rows: Vec<_> = evaluated
        .iter()
        .filter(|row| row.family == Family::NotchTrain.label())
        .collect();
    assert_eq!(rows.len(), REGRET_MEAN_BY_JITTER.len(), "notch trains");
    for (jitter, regret_max) in REGRET_MEAN_BY_JITTER {
        let row = rows.iter().find(|row| row.jitter == jitter).unwrap();
        assert!(row.regret_mean <= regret_max, "notch train {row:?}");
        assert!(row.lag_p95_worst_ms <= lag_bound_ms, "notch train {row:?}");
        assert_eq!(
            (
                row.backward_runs,
                row.off_quantum_runs,
                row.unrested_runs,
                row.conservation_runs
            ),
            (0, 0, 0, 0),
            "notch train {row:?}"
        );
    }
    let strokes: Vec<_> = evaluated
        .iter()
        .filter(|row| row.family == Family::Stroke.label())
        .collect();
    assert_eq!(strokes.len(), 3, "strokes");
    for row in strokes {
        assert!(row.regret_mean <= STROKE_REGRET_MEAN_MAX, "stroke {row:?}");
        assert!(
            row.lag_max_ms <= PreciseTuning::default().delay_max_us / 1_000.0,
            "stroke {row:?}"
        );
        assert_eq!(
            (
                row.backward_runs,
                row.off_quantum_runs,
                row.unrested_runs,
                row.conservation_runs
            ),
            (0, 0, 0, 0),
            "stroke {row:?}"
        );
    }
}

fn one_direction_sequences() -> Vec<Vec<InputRecord>> {
    let mut sequences: Vec<Vec<InputRecord>> = notch_traces()
        .into_iter()
        .map(|trace| trace.events)
        .collect();
    let mut rng = paneflow_scroll::Rng::new(0x0C0F_FEE5);
    for _ in 0..40 {
        let count = 1 + (rng.next_u64() % 12) as usize;
        let mut at = 0;
        let mut sequence = Vec::new();
        for _ in 0..count {
            at += 5_000 + rng.next_u64() % 300_000;
            let lines = 0.25 + rng.unit() as f32 * 4.0;
            sequence.push(notch(at, lines));
        }
        sequences.push(sequence);
    }
    sequences
}

#[test]
fn every_one_direction_sequence_rests_on_the_intended_whole_row() {
    for (index, events) in one_direction_sequences().iter().enumerate() {
        for hz in FRAME_RATES_HZ {
            let log = run(events, hz, ROOMY);
            let verdict = score(&log, &Expectation::from_trace(events, ROW, 1.0, 1.0));
            assert_eq!(verdict.m3, Some(0.0), "sequence {index} at {hz} Hz");
            assert_eq!(verdict.m4, Some(0.0), "sequence {index} at {hz} Hz");
            assert_eq!(verdict.m1, 0, "sequence {index} at {hz} Hz");
            assert_eq!(verdict.m5, 0, "sequence {index} at {hz} Hz");
        }
    }
}

#[test]
fn a_notch_against_the_glide_moves_the_next_frame_its_way() {
    let mut glide = NotchGlide::new(Grid::rows(ROW, 1.0), 10.0 * ROW);
    glide.notch(0, 6.0 * ROW, ROOMY);
    let before = glide.sample(16_000, ROOMY).position;
    assert!(before > 10.0 * ROW);
    glide.notch(20_000, -3.0 * ROW, ROOMY);
    let after = glide.sample(32_000, ROOMY).position;
    assert!(after < before, "{after} after {before}");
}

#[test]
fn a_notch_shorter_than_a_row_against_the_glide_moves_the_next_frame_its_way() {
    for (start_rows, ahead_rows) in [(10.0, 6.0), (10.37, 6.0), (10.2, -6.0), (3.0, -2.0)] {
        for back_rows in [0.03, 0.1, 0.3, 0.45, 0.6, 1.0] {
            for frame_us in [8_000_u64, 16_000, 24_000, 40_000, 60_000] {
                let mut glide = NotchGlide::new(Grid::rows(ROW, 1.0), start_rows * ROW);
                glide.notch(0, ahead_rows * ROW, ROOMY);
                let before = glide.sample(frame_us, ROOMY).position;
                let back = -back_rows * ROW * ahead_rows.signum();
                glide.notch(frame_us + 1_000, back, ROOMY);
                let after = glide.sample(frame_us + 9_000, ROOMY).position;
                assert!(
                    (after - before) * back > 0.0,
                    "start {start_rows}, back {back_rows} rows at {frame_us} us: {before} then {after}"
                );
                let rest = loop {
                    let sample = glide.sample(frame_us + 2_000_000, ROOMY);
                    if !sample.moving {
                        break sample.position;
                    }
                };
                assert_eq!(rest, (rest / ROW).round() * ROW);
            }
        }
    }
}

#[test]
fn a_target_beyond_the_content_rests_on_the_bound() {
    let max = 10.0 * ROW;
    for (start, lines) in [(8.0 * ROW, 9.0_f32), (2.0 * ROW, -9.0)] {
        let mut scroller = wayland(start);
        let events = [notch(0, lines), notch(40_000, lines), notch(80_000, lines)];
        let log = replay(
            &mut scroller,
            &events,
            FrameClock { hz: 144.0 },
            &setup(max),
        );
        for frame in &log {
            assert!((0.0..=max).contains(&frame.painted), "{}", frame.painted);
        }
        let rest = log.last().unwrap();
        assert!(!rest.requested);
        assert_eq!(rest.painted, if lines > 0.0 { max } else { 0.0 });
    }
}

#[test]
fn the_same_train_at_60_and_144_hz_agrees_at_common_times() {
    for trace in notch_traces() {
        let slow = run(&trace.events, 60.0, ROOMY);
        let fast = run(&trace.events, 144.0, ROOMY);
        let mut compared = 0;
        for frame in &slow {
            if let Some(twin) = fast.iter().find(|twin| twin.t_us == frame.t_us) {
                assert!(
                    (frame.painted - twin.painted).abs() <= SETTLE,
                    "{} at {} us: {} against {}",
                    trace.name,
                    frame.t_us,
                    frame.painted,
                    twin.painted
                );
                compared += 1;
            }
        }
        assert!(compared > 0, "{}", trace.name);
    }
}

#[test]
fn a_delta_that_is_not_finite_leaves_the_state_unchanged() {
    let mut glide = NotchGlide::new(Grid::rows(ROW, 1.0), 0.0);
    glide.notch(0, 3.0 * ROW, ROOMY);
    glide.sample(16_000, ROOMY);
    let before = glide.clone();
    for delta in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        glide.notch(20_000, delta, ROOMY);
        assert_eq!(glide, before);
    }
}

#[test]
fn a_sample_earlier_than_the_previous_one_does_not_move() {
    let mut glide = NotchGlide::new(Grid::rows(ROW, 1.0), 0.0);
    glide.notch(0, 3.0 * ROW, ROOMY);
    let at = glide.sample(32_000, ROOMY).position;
    assert_eq!(glide.sample(16_000, ROOMY).position, at);
    assert_eq!(glide.sample(0, ROOMY).position, at);
}

#[test]
fn a_half_row_intent_rounds_away_from_its_start_in_either_direction() {
    for direction in [1.0, -1.0] {
        let start = 100.0 * ROW;
        let mut glide = NotchGlide::new(Grid::rows(ROW, 1.0), start);
        glide.notch(0, direction * 1.5 * ROW, ROOMY);
        let lone = glide.sample(2_000_000, ROOMY).position;
        assert_eq!(lone, start + direction * 2.0 * ROW, "direction {direction}");
        glide.notch(3_000_000, direction * 1.5 * ROW, ROOMY);
        let pair = glide.sample(5_000_000, ROOMY).position;
        assert_eq!(pair, start + direction * 3.0 * ROW, "direction {direction}");
    }
}
