#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;

use paneflow_scroll::metrics::{Expectation, InputMark, RestRule, Targets};
use paneflow_scroll::{DeltaKind, InputRecord, Phase, Source};
use paneflow_scroll::{FrameRecord, score, write_jsonl};
use serde_json::Value;

const ROW: f64 = 17.0;

fn frame(t_ms: u64, painted: f64) -> FrameRecord {
    FrameRecord {
        t_us: t_ms * 1_000,
        surface: "terminal:1".into(),
        target: painted,
        painted,
        quantum: ROW,
        overscan_above: 3,
        overscan_below: 3,
        clamped: false,
        requested: false,
        scale: 1.0,
    }
}

fn expect(inputs: &[(u64, f64)]) -> Expectation {
    Expectation {
        start: 0.0,
        inputs: inputs
            .iter()
            .map(|&(t_ms, distance)| InputMark {
                t_us: t_ms * 1_000,
                distance,
            })
            .collect(),
        surface: None,
        from_us: None,
        until_us: None,
        targets: Targets::default(),
        rest: RestRule::Nearest,
    }
}

fn glide(positions: &[f64]) -> Vec<FrameRecord> {
    positions
        .iter()
        .enumerate()
        .map(|(index, &painted)| frame(16 * (index as u64 + 1), painted))
        .collect()
}

#[test]
fn a_clean_glide_meets_every_target() {
    let log = glide(&[20.0, 35.0, 45.0, 50.0, 51.0]);
    let verdict = score(&log, &expect(&[(0, 3.0 * ROW)]));
    assert!(verdict.pass, "{:?}", verdict.failures);
    assert_eq!(
        (verdict.m1, verdict.m5, verdict.m6, verdict.m7, verdict.m8),
        (0, 0, Some(1), 0, 0)
    );
    assert_eq!(verdict.m3, Some(0.0));
    assert_eq!(verdict.m4, Some(0.0));
}

#[test]
fn a_frame_moving_against_the_input_counts_in_m1_with_its_index() {
    let log = glide(&[20.0, 35.0, 30.0, 51.0]);
    let verdict = score(&log, &expect(&[(0, 3.0 * ROW)]));
    assert_eq!(verdict.m1, 1);
    assert_eq!(verdict.m1_frames, [2]);
    assert!(!verdict.pass);
}

#[test]
fn a_hitch_in_the_steady_window_costs_regret_and_an_even_ramp_costs_none() {
    let inputs: Vec<(u64, f64)> = (0..10).map(|notch| (notch * 40, 10.0)).collect();
    let mut positions: Vec<f64> = (1..=24).map(|frame| frame as f64 * 4.0).collect();
    positions[10] = positions[9];
    for later in positions.iter_mut().skip(11) {
        *later -= 4.0;
    }
    let log = glide(&positions);
    let verdict = score(&log, &expect(&inputs));
    assert!(verdict.m2_steady_frames > 0);
    let regret = verdict.m2.unwrap();
    assert!(regret > 0.1, "{regret}");
    assert!(verdict.m2_variation.unwrap() > verdict.m2_oracle.unwrap());

    let even: Vec<f64> = (1..=24).map(|frame| frame as f64 * 4.0).collect();
    let verdict = score(&glide(&even), &expect(&inputs));
    assert!(verdict.m2.unwrap() <= 1e-9, "{:?}", verdict.m2);
}

#[test]
fn a_rest_one_pixel_off_the_row_reports_one_pixel_in_m4() {
    let log = glide(&[20.0, 40.0, 52.0]);
    let verdict = score(&log, &expect(&[(0, 3.0 * ROW)]));
    assert_eq!(verdict.m4, Some(1.0));
    assert_eq!(verdict.m3, Some(1.0));
}

#[test]
fn a_requested_frame_after_rest_counts_in_m5() {
    let mut log = glide(&[20.0, 40.0, 51.0, 51.0]);
    log[3].requested = true;
    let verdict = score(&log, &expect(&[(0, 3.0 * ROW)]));
    assert_eq!(verdict.rest_frame, Some(2));
    assert_eq!(verdict.m5, 1);
}

#[test]
fn a_frame_that_does_not_move_delays_the_response_in_m6() {
    let log = glide(&[0.0, 0.0, 51.0]);
    assert_eq!(score(&log, &expect(&[(0, 3.0 * ROW)])).m6, Some(3));
}

#[test]
fn clamped_frames_count_in_m7_and_a_paint_that_strays_from_the_model_in_m8() {
    let mut log = glide(&[17.0, 34.0, 51.0]);
    log[1].clamped = true;
    log[1].target = 40.0;
    let verdict = score(&log, &expect(&[(0, 3.0 * ROW)]));
    assert_eq!(verdict.m7, 1);
    assert_eq!(verdict.m8_frames, [1, 2]);
}

#[test]
fn the_window_and_surface_filters_select_one_replay() {
    let mut log = glide(&[17.0, 34.0, 51.0]);
    let mut other = frame(40, 999.0);
    other.surface = "terminal:2".into();
    log.push(other);
    let mut expectation = expect(&[(0, 3.0 * ROW)]);
    expectation.surface = Some("terminal:1".into());
    expectation.until_us = Some(100_000);
    let verdict = score(&log, &expectation);
    assert_eq!(verdict.frames, 3);
    assert!(verdict.pass, "{:?}", verdict.failures);
}

fn tool() -> Command {
    Command::new(env!("CARGO_BIN_EXE_scroll-metrics"))
}

fn scratch(name: &str, text: &str) -> std::path::PathBuf {
    let directory = std::env::temp_dir().join(format!("paneflow-scroll-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join(name);
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn the_tool_prints_a_json_verdict_and_exits_zero_when_every_target_holds() {
    let log = scratch("pass.jsonl", &write_jsonl(&glide(&[20.0, 35.0, 51.0])));
    let output = tool()
        .arg(&log)
        .arg("--expect")
        .arg(r#"{"inputs":[{"t_us":0,"distance":51.0}]}"#)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let verdict: Value = serde_json::from_slice(&output.stdout).unwrap();
    for metric in ["m1", "m2", "m3", "m4", "m5", "m6", "m7", "m8"] {
        assert!(verdict.get(metric).is_some(), "{metric} in {verdict}");
    }
    assert_eq!(verdict["pass"], true);
}

#[test]
fn the_tool_exits_one_when_a_target_fails() {
    let log = scratch("fail.jsonl", &write_jsonl(&glide(&[20.0, 10.0, 51.0])));
    let output = tool()
        .arg(&log)
        .arg("--expect")
        .arg(r#"{"inputs":[{"t_us":0,"distance":51.0}]}"#)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let verdict: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(verdict["m1_frames"], serde_json::json!([1]));
}

#[test]
fn the_tool_derives_inputs_from_a_recorded_trace() {
    let log = scratch("traced.jsonl", &write_jsonl(&glide(&[20.0, 35.0, 51.0])));
    let trace = scratch(
        "trace.jsonl",
        "{\"t_us\":0,\"kind\":\"lines\",\"dx\":0,\"dy\":3,\"phase\":\"moved\",\"source\":\"wheel\"}\n",
    );
    let spec = serde_json::json!({"trace": trace, "sign": 1.0}).to_string();
    let output = tool().arg(&log).arg("--expect").arg(spec).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn the_tool_names_the_line_that_is_not_json() {
    let log = scratch(
        "broken.jsonl",
        &(write_jsonl(&glide(&[20.0])) + "{\"t_us\": oops}\n"),
    );
    let output = tool().arg(&log).arg("--expect").arg("{}").output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("line 2"), "{stderr}");
}

#[test]
fn frames_that_move_and_frames_off_a_row_are_counted() {
    let log = glide(&[17.0, 17.0, 25.5, 51.0]);
    let verdict = score(&log, &expect(&[(0, 3.0 * ROW)]));
    assert_eq!(verdict.moving_frames, 3);
    assert_eq!(verdict.off_quantum_frames, 1);
    let instant = score(&glide(&[51.0, 51.0]), &expect(&[(0, 3.0 * ROW)]));
    assert_eq!(instant.moving_frames, 1);
    assert_eq!(instant.off_quantum_frames, 0);
}

#[test]
fn the_tool_adds_the_os_momentum_strokes_only_when_asked() {
    let names = |extra: &[&str]| {
        let listed = tool().args(["suite", "list"]).args(extra).output().unwrap();
        assert!(listed.status.success());
        String::from_utf8_lossy(&listed.stdout).into_owned()
    };
    let plain = names(&[]);
    assert!(!plain.contains("stroke-momentum-"), "{plain}");
    let with_momentum = names(&["--os-momentum"]);
    assert!(
        with_momentum
            .lines()
            .any(|name| name == "stroke-momentum-125hz-jitter50"),
        "{with_momentum}"
    );
    assert!(with_momentum.lines().any(|name| name == "notch-lone"));
    let travel = |extra: &[&str]| -> f64 {
        let output = tool()
            .args(["suite", "travel-px", "--line-px", "17"])
            .args(extra)
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .unwrap()
    };
    assert!(travel(&["--os-momentum"]) > travel(&[]));
}

#[test]
fn the_tool_lists_and_writes_the_suite() {
    let listed = tool().args(["suite", "list"]).output().unwrap();
    assert!(listed.status.success());
    let names = String::from_utf8_lossy(&listed.stdout);
    assert!(names.lines().any(|name| name == "notch-lone"), "{names}");
    assert!(
        names.lines().any(|name| name == "stroke-125hz-jitter50"),
        "{names}"
    );
    let directory =
        std::env::temp_dir().join(format!("paneflow-scroll-suite-{}", std::process::id()));
    let written = tool()
        .args(["suite", "write"])
        .arg(&directory)
        .output()
        .unwrap();
    assert!(written.status.success());
    assert!(directory.join("notch-lone.jsonl").is_file());
    let travel = tool()
        .args(["suite", "travel-px", "--line-px", "17"])
        .output()
        .unwrap();
    let travel: f64 = String::from_utf8_lossy(&travel.stdout)
        .trim()
        .parse()
        .unwrap();
    assert!(travel >= 30.0 * 17.0, "{travel}");
}

#[test]
fn the_regret_window_opens_at_the_second_input() {
    let inputs: Vec<(u64, f64)> = (0..6).map(|notch| (notch * 150, 30.0)).collect();
    let mut positions = vec![10.0, 14.0, 15.0, 15.5, 15.7, 15.8, 15.9, 15.95];
    let mut at = 16.0;
    for _ in 0..40 {
        at += 3.0;
        positions.push(at);
    }
    let log: Vec<FrameRecord> = positions
        .iter()
        .enumerate()
        .map(|(index, &painted)| frame(5 + 20 * index as u64, painted))
        .collect();
    let verdict = score(&log, &expect(&inputs));
    assert!(verdict.m2.unwrap() <= 1e-9, "{:?}", verdict.m2);
}

fn record(kind: DeltaKind, dy: f32) -> InputRecord {
    InputRecord {
        t_us: 0,
        source: Source::Wheel,
        kind,
        phase: Phase::Moved,
        dx: 0.0,
        dy,
    }
}

#[test]
fn a_touchpad_trace_rests_onward_and_a_wheel_trace_rests_on_the_nearest_row() {
    assert_eq!(
        RestRule::for_trace(&[record(DeltaKind::Pixels, 600.0)]),
        RestRule::Onward
    );
    assert_eq!(
        RestRule::for_trace(&[record(DeltaKind::Lines, 3.0)]),
        RestRule::Nearest
    );
    assert_eq!(RestRule::Nearest.expected(600.0, ROW), 35.0 * ROW);
    assert_eq!(RestRule::Onward.expected(600.0, ROW), 36.0 * ROW);
    assert_eq!(RestRule::Onward.expected(-600.0, ROW), -36.0 * ROW);
    assert_eq!(RestRule::Onward.expected(35.0 * ROW, ROW), 35.0 * ROW);
}

#[test]
fn a_fling_rest_past_the_received_distance_loses_nothing_but_a_rest_short_of_it_does() {
    let mut beyond = expect(&[(0, 3.0 * ROW)]);
    beyond.rest = RestRule::Beyond;
    let flung = score(&glide(&[30.0, 60.0, 80.0, 6.0 * ROW]), &beyond);
    assert_eq!(flung.m3, Some(0.0), "{:?}", flung.failures);
    let short = score(&glide(&[20.0, 2.0 * ROW]), &beyond);
    assert_eq!(short.m3, Some(-ROW));
    let mut onward = expect(&[(0, 3.0 * ROW)]);
    onward.rest = RestRule::Onward;
    let overshoot = score(&glide(&[30.0, 60.0, 80.0, 6.0 * ROW]), &onward);
    assert_eq!(overshoot.m3, Some(3.0 * ROW));
    assert_eq!(RestRule::Beyond.expected(-600.0, ROW), -36.0 * ROW);
    assert_eq!(RestRule::Beyond.shortfall(-40.0 * ROW, -36.0 * ROW), 0.0);
    assert_eq!(
        RestRule::Beyond.shortfall(-30.0 * ROW, -36.0 * ROW),
        6.0 * ROW
    );
}
