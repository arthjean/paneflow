#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use paneflow_scroll::generate::{Direction, NotchTrain, Stroke};
use paneflow_scroll::suite::{
    FRAME_RATES_HZ, Family, JITTER_LEVELS, NOTCH_GAPS_MS, OS_MOMENTUM, STROKE_RATES_HZ,
    STROKE_VELOCITY_PX_S, frame_clocks, os_momentum_strokes, real_trace, suite,
};
use paneflow_scroll::{
    DeltaKind, FrameRecord, InputRecord, Phase, Source, read_jsonl, write_jsonl,
};
use serde_json::Value;

fn keys(line: &str) -> Vec<String> {
    let value: Value = serde_json::from_str(line).unwrap();
    let mut keys: Vec<String> = value.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    keys
}

#[test]
fn an_input_trace_line_holds_time_kind_deltas_phase_and_source() {
    let record = InputRecord {
        t_us: 16_667,
        kind: DeltaKind::Pixels,
        dx: 0.0,
        dy: -12.5,
        phase: Phase::Moved,
        source: Source::Touchpad,
    };
    let text = write_jsonl(&[record]);
    assert_eq!(text.lines().count(), 1);
    assert_eq!(
        keys(text.trim()),
        ["dx", "dy", "kind", "phase", "source", "t_us"]
    );
    assert!(text.contains(r#""kind":"pixels""#), "{text}");
    assert!(text.contains(r#""phase":"moved""#), "{text}");
    assert!(text.contains(r#""source":"touchpad""#), "{text}");
    let back: Vec<InputRecord> = read_jsonl(&text).unwrap();
    assert_eq!(back, [record]);
}

#[test]
fn a_frame_log_line_holds_time_surface_target_painted_quantum_overscan_and_clamp() {
    let record = FrameRecord {
        t_us: 33_334,
        surface: "terminal:7".into(),
        target: 51.0,
        painted: 34.0,
        quantum: 17.0,
        overscan_above: 3,
        overscan_below: 3,
        clamped: false,
        requested: true,
        scale: 2.0,
    };
    let text = write_jsonl(std::slice::from_ref(&record));
    let fields = keys(text.trim());
    for expected in [
        "t_us",
        "surface",
        "target",
        "painted",
        "quantum",
        "overscan_above",
        "overscan_below",
        "clamped",
    ] {
        assert!(
            fields.iter().any(|field| field == expected),
            "{expected} in {fields:?}"
        );
    }
    let back: Vec<FrameRecord> = read_jsonl(&text).unwrap();
    assert_eq!(back, [record]);
}

#[test]
fn a_seeded_notch_train_is_byte_identical_across_runs() {
    let train = NotchTrain {
        gap_ms: 40.0,
        jitter: 0.5,
        count: 12,
        lines_per_notch: 3.0,
        direction: Direction::IntoHistory,
    };
    let first = write_jsonl(&train.generate(42));
    let second = write_jsonl(&train.generate(42));
    assert_eq!(first.as_bytes(), second.as_bytes());
    assert_ne!(
        first,
        write_jsonl(&train.generate(43)),
        "the seed drives the jitter"
    );
    let events: Vec<InputRecord> = read_jsonl(&first).unwrap();
    assert_eq!(events.len(), 12);
    assert!(
        events
            .iter()
            .all(|event| event.kind == DeltaKind::Lines && event.dy == 3.0)
    );
    assert!(events.windows(2).all(|pair| pair[1].t_us > pair[0].t_us));
}

#[test]
fn a_seeded_stroke_is_byte_identical_and_keeps_a_constant_velocity() {
    let stroke = Stroke {
        rate_hz: 90.0,
        jitter: 0.25,
        duration_ms: 500.0,
        velocity_px_s: 1_200.0,
        direction: Direction::IntoHistory,
    };
    let first = stroke.generate(7);
    assert_eq!(write_jsonl(&first), write_jsonl(&stroke.generate(7)));
    let moved: Vec<&InputRecord> = first
        .iter()
        .filter(|event| event.phase == Phase::Moved)
        .collect();
    let last = moved.last().unwrap();
    let travelled: f32 = moved.iter().map(|event| event.dy).sum();
    let expected = 1_200.0 * last.t_us as f32 / 1_000_000.0;
    assert!(
        (travelled - expected).abs() < 0.5,
        "{travelled} vs {expected}"
    );
}

#[test]
fn the_suite_holds_notch_trains_for_every_gap_and_jitter_level() {
    let traces = suite();
    for gap in NOTCH_GAPS_MS {
        for jitter in JITTER_LEVELS {
            let name = format!(
                "notch-train-gap{}ms-jitter{}",
                gap as u32,
                (jitter * 100.0).round() as u32
            );
            let trace = traces
                .iter()
                .find(|trace| trace.name == name)
                .unwrap_or_else(|| panic!("{name} is missing"));
            assert_eq!(trace.family, Family::NotchTrain);
            assert!(
                trace
                    .events
                    .iter()
                    .all(|event| event.source == Source::Wheel)
            );
        }
    }
    assert!(traces.iter().any(|trace| trace.family == Family::LoneNotch));
}

#[test]
fn the_suite_holds_touchpad_strokes_for_every_rate_and_jitter_level_ending_with_ended() {
    let traces = suite();
    for rate in STROKE_RATES_HZ {
        for jitter in JITTER_LEVELS {
            let name = format!(
                "stroke-{}hz-jitter{}",
                rate as u32,
                (jitter * 100.0).round() as u32
            );
            let trace = traces
                .iter()
                .find(|trace| trace.name == name)
                .unwrap_or_else(|| panic!("{name} is missing"));
            assert_eq!(trace.family, Family::Stroke);
            assert_eq!(trace.events.first().unwrap().phase, Phase::Started);
            assert_eq!(trace.events.last().unwrap().phase, Phase::Ended);
        }
    }
}

#[test]
fn os_momentum_strokes_decay_after_the_end_for_every_rate_and_jitter_level() {
    let traces = os_momentum_strokes();
    assert_eq!(traces.len(), STROKE_RATES_HZ.len() * JITTER_LEVELS.len());
    assert!(
        suite()
            .iter()
            .all(|trace| trace.family != Family::StrokeMomentum),
        "Linux never sends an OS momentum tail, so the default suite holds none"
    );
    let tail_interval_us = (1_000_000.0 / OS_MOMENTUM.rate_hz).round() as u64;
    for trace in &traces {
        assert_eq!(trace.family, Family::StrokeMomentum);
        assert!(trace.name.starts_with("stroke-momentum-"), "{}", trace.name);
        assert_eq!(trace.events.first().unwrap().phase, Phase::Started);
        let ended = trace
            .events
            .iter()
            .position(|event| event.phase == Phase::Ended)
            .unwrap_or_else(|| panic!("{} has no end", trace.name));
        let tail = &trace.events[ended + 1..];
        assert!(
            tail.len() > 10,
            "{}: {} momentum events",
            trace.name,
            tail.len()
        );
        for pair in tail.windows(2) {
            assert_eq!(pair[0].phase, Phase::Moved);
            assert!(pair[1].dy <= pair[0].dy + 0.01, "{}", trace.name);
            let gap = pair[1].t_us - pair[0].t_us;
            assert!(
                gap.abs_diff(tail_interval_us) <= 1,
                "{}: gap {gap}",
                trace.name
            );
        }
        let last_step_px_s = f64::from(tail.last().unwrap().dy) * OS_MOMENTUM.rate_hz;
        assert!(
            last_step_px_s < 2.0 * OS_MOMENTUM.stop_px_s,
            "{}",
            trace.name
        );
        let first_step_px_s = f64::from(tail[0].dy) * OS_MOMENTUM.rate_hz;
        assert!(
            first_step_px_s > 0.9 * STROKE_VELOCITY_PX_S && first_step_px_s <= STROKE_VELOCITY_PX_S,
            "{}: the tail starts at the stroke's speed, not {first_step_px_s}",
            trace.name
        );
        assert!(trace.duration_us() <= 3_000_000, "{}", trace.name);
        assert!(trace.events.len() <= 3_000, "{}", trace.name);
    }
    let again = os_momentum_strokes();
    assert_eq!(
        write_jsonl(&traces[4].events),
        write_jsonl(&again[4].events)
    );
}

#[test]
fn the_suite_provides_frame_clocks_at_60_120_and_144_hz() {
    let clocks = frame_clocks();
    let rates: Vec<f64> = clocks.iter().map(|clock| clock.hz).collect();
    assert_eq!(rates, FRAME_RATES_HZ);
    let ticks: Vec<u64> = clocks[2].ticks(20_000).collect();
    assert_eq!(ticks, [0, 6_944, 13_889]);
}

#[test]
fn every_suite_trace_stays_within_the_replay_bounds() {
    for trace in suite() {
        assert!(
            trace.duration_us() <= 2_000_000,
            "{} lasts {}",
            trace.name,
            trace.duration_us()
        );
        assert!(trace.events.len() <= 10_000, "{}", trace.name);
    }
}

#[test]
fn a_line_that_is_not_json_is_refused_with_its_number() {
    let text = "{\"t_us\":0,\"kind\":\"lines\",\"dx\":0,\"dy\":3,\"phase\":\"moved\",\"source\":\"wheel\"}\n\nnot json\n";
    let error = read_jsonl::<InputRecord>(text).unwrap_err();
    assert_eq!(error.line, 3);
    assert!(error.to_string().starts_with("line 3:"), "{error}");
}

#[test]
fn a_trace_line_with_a_foreign_field_is_refused() {
    let text = "{\"t_us\":0,\"kind\":\"lines\",\"dx\":0,\"dy\":3,\"phase\":\"moved\",\"source\":\"wheel\",\"path\":\"/home\"}\n";
    assert_eq!(read_jsonl::<InputRecord>(text).unwrap_err().line, 1);
}

#[test]
fn a_real_trace_without_a_scroll_event_is_refused_naming_its_file() {
    let file = std::path::Path::new("tests/fixtures/real/empty.jsonl");
    let text = "{\"t_us\":0,\"kind\":\"pixels\",\"dx\":0,\"dy\":0,\"phase\":\"started\",\"source\":\"touchpad\"}\n";
    let error = real_trace(file, text).unwrap_err();
    assert!(error.to_string().contains("empty.jsonl"), "{error}");
    let fine = "{\"t_us\":0,\"kind\":\"lines\",\"dx\":0,\"dy\":3,\"phase\":\"moved\",\"source\":\"wheel\"}\n";
    assert_eq!(real_trace(file, fine).unwrap().family, Family::Real);
}

#[test]
fn the_crate_depends_on_serialization_only() {
    let manifest = include_str!("../Cargo.toml");
    let dependencies = manifest
        .split("[dependencies]")
        .nth(1)
        .and_then(|rest| rest.split("\n[").next())
        .unwrap();
    let names: Vec<&str> = dependencies
        .lines()
        .filter_map(|line| line.split(['=', '.']).next())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect();
    assert_eq!(names, ["serde", "serde_json"]);
}
