use std::path::{Path, PathBuf};

use crate::generate::{Direction, FrameClock, MomentumStroke, NotchTrain, OsMomentum, Stroke};
use crate::jsonl::read_jsonl;
use crate::trace::InputRecord;

pub const JITTER_LEVELS: [f64; 3] = [0.0, 0.25, 0.5];
pub const NOTCH_GAPS_MS: [f64; 6] = [25.0, 40.0, 60.0, 80.0, 100.0, 120.0];
pub const STROKE_RATES_HZ: [f64; 3] = [60.0, 90.0, 125.0];
pub const FRAME_RATES_HZ: [f64; 3] = [60.0, 120.0, 144.0];
pub const LINES_PER_NOTCH: f32 = 3.0;
pub const NOTCHES_PER_TRAIN: u32 = 10;
pub const STROKE_DURATION_MS: f64 = 500.0;
pub const STROKE_VELOCITY_PX_S: f64 = 1_200.0;
pub const SUITE_SEED: u64 = 0x5C20_11D0_2026_1203;
pub const OS_MOMENTUM: OsMomentum = OsMomentum {
    rate_hz: 60.0,
    decay_per_ms: 0.998,
    stop_px_s: 20.0,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    LoneNotch,
    NotchTrain,
    Stroke,
    StrokeMomentum,
    Real,
}

impl Family {
    pub fn label(self) -> &'static str {
        match self {
            Self::LoneNotch => "lone_notch",
            Self::NotchTrain => "notch_train",
            Self::Stroke => "stroke",
            Self::StrokeMomentum => "stroke_momentum",
            Self::Real => "real",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SuiteTrace {
    pub name: String,
    pub family: Family,
    pub events: Vec<InputRecord>,
}

impl SuiteTrace {
    pub fn duration_us(&self) -> u64 {
        self.events.last().map_or(0, |event| event.t_us)
    }

    pub fn travel_px(&self, line_px: f64) -> f64 {
        self.events
            .iter()
            .map(|event| event.vertical_px(line_px).abs())
            .sum()
    }
}

pub fn seed_for(name: &str) -> u64 {
    seed_in(SUITE_SEED, name)
}

pub fn seed_in(base: u64, name: &str) -> u64 {
    name.bytes()
        .fold(base ^ 0xCBF2_9CE4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3)
        })
}

fn percent(jitter: f64) -> u32 {
    (jitter * 100.0).round() as u32
}

pub fn suite() -> Vec<SuiteTrace> {
    suite_seeded(SUITE_SEED)
}

pub fn suite_seeded(base: u64) -> Vec<SuiteTrace> {
    let seed_for = |name: &str| seed_in(base, name);
    let mut traces = Vec::new();
    let lone = NotchTrain {
        gap_ms: 0.0,
        jitter: 0.0,
        count: 1,
        lines_per_notch: LINES_PER_NOTCH,
        direction: Direction::IntoHistory,
    };
    let name = "notch-lone".to_string();
    traces.push(SuiteTrace {
        events: lone.generate(seed_for(&name)),
        name,
        family: Family::LoneNotch,
    });
    for gap_ms in NOTCH_GAPS_MS {
        for jitter in JITTER_LEVELS {
            let name = format!(
                "notch-train-gap{}ms-jitter{}",
                gap_ms as u32,
                percent(jitter)
            );
            let train = NotchTrain {
                gap_ms,
                jitter,
                count: NOTCHES_PER_TRAIN,
                lines_per_notch: LINES_PER_NOTCH,
                direction: Direction::IntoHistory,
            };
            traces.push(SuiteTrace {
                events: train.generate(seed_for(&name)),
                name,
                family: Family::NotchTrain,
            });
        }
    }
    for rate_hz in STROKE_RATES_HZ {
        for jitter in JITTER_LEVELS {
            let name = format!("stroke-{}hz-jitter{}", rate_hz as u32, percent(jitter));
            let stroke = Stroke {
                rate_hz,
                jitter,
                duration_ms: STROKE_DURATION_MS,
                velocity_px_s: STROKE_VELOCITY_PX_S,
                direction: Direction::IntoHistory,
            };
            traces.push(SuiteTrace {
                events: stroke.generate(seed_for(&name)),
                name,
                family: Family::Stroke,
            });
        }
    }
    traces
}

pub fn os_momentum_strokes() -> Vec<SuiteTrace> {
    let mut traces = Vec::new();
    for rate_hz in STROKE_RATES_HZ {
        for jitter in JITTER_LEVELS {
            let name = format!(
                "stroke-momentum-{}hz-jitter{}",
                rate_hz as u32,
                percent(jitter)
            );
            let stroke = MomentumStroke {
                stroke: Stroke {
                    rate_hz,
                    jitter,
                    duration_ms: STROKE_DURATION_MS,
                    velocity_px_s: STROKE_VELOCITY_PX_S,
                    direction: Direction::IntoHistory,
                },
                momentum: OS_MOMENTUM,
            };
            traces.push(SuiteTrace {
                events: stroke.generate(seed_for(&name)),
                name,
                family: Family::StrokeMomentum,
            });
        }
    }
    traces
}

pub fn frame_clocks() -> Vec<FrameClock> {
    FRAME_RATES_HZ.iter().map(|&hz| FrameClock { hz }).collect()
}

pub fn largest_travel_px(traces: &[SuiteTrace], line_px: f64) -> f64 {
    traces
        .iter()
        .map(|trace| trace.travel_px(line_px))
        .fold(0.0, f64::max)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealTraceError {
    pub file: PathBuf,
    pub reason: String,
}

impl std::fmt::Display for RealTraceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.file.display(), self.reason)
    }
}

impl std::error::Error for RealTraceError {}

pub fn real_trace(file: &Path, text: &str) -> Result<SuiteTrace, RealTraceError> {
    let fail = |reason: String| RealTraceError {
        file: file.to_path_buf(),
        reason,
    };
    let events: Vec<InputRecord> = read_jsonl(text).map_err(|error| fail(error.to_string()))?;
    if !events.iter().any(InputRecord::carries_motion) {
        return Err(fail("the trace holds no scroll event".into()));
    }
    let stem = file
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(SuiteTrace {
        name: format!("real-{stem}"),
        family: Family::Real,
        events,
    })
}

pub fn real_traces(directory: &Path) -> Result<Vec<SuiteTrace>, RealTraceError> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Ok(Vec::new());
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "jsonl")
        })
        .collect();
    files.sort();
    files
        .iter()
        .map(|file| {
            let text = std::fs::read_to_string(file).map_err(|error| RealTraceError {
                file: file.clone(),
                reason: error.to_string(),
            })?;
            real_trace(file, &text)
        })
        .collect()
}

pub fn real_fixture_directory() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/real")
}

pub fn full_suite() -> Result<Vec<SuiteTrace>, RealTraceError> {
    let mut traces = suite();
    traces.extend(real_traces(&real_fixture_directory())?);
    Ok(traces)
}
