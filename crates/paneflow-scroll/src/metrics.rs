use serde::{Deserialize, Serialize};

use crate::frame::FrameRecord;
use crate::oracle::{Received, Window, assess};
use crate::trace::{DeltaKind, InputRecord};

pub const REGRET_MAX: f64 = 0.35;
const POSITION_EPSILON: f64 = 1e-3;
const ROW_SLACK: f64 = 1e-9;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct InputMark {
    pub t_us: u64,
    pub distance: f64,
}

impl InputMark {
    pub fn direction(&self) -> f64 {
        if self.distance > 0.0 {
            1.0
        } else if self.distance < 0.0 {
            -1.0
        } else {
            0.0
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestRule {
    #[default]
    Nearest,
    Onward,
    Beyond,
}

impl RestRule {
    pub fn for_trace(events: &[InputRecord]) -> Self {
        if events
            .iter()
            .any(|event| event.kind == DeltaKind::Pixels && event.dy != 0.0)
        {
            Self::Onward
        } else {
            Self::Nearest
        }
    }

    pub fn expected(self, intent: f64, quantum: f64) -> f64 {
        if quantum <= 0.0 {
            return intent;
        }
        let rows = intent / quantum;
        let whole = match self {
            Self::Nearest => rows.round(),
            Self::Onward | Self::Beyond if rows >= 0.0 => (rows - ROW_SLACK).ceil(),
            Self::Onward | Self::Beyond => (rows + ROW_SLACK).floor(),
        };
        whole * quantum
    }

    pub fn shortfall(self, rest: f64, expected: f64) -> f64 {
        let off = rest - expected;
        match self {
            Self::Beyond if off * expected.signum() >= 0.0 => 0.0,
            _ => off,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expectation {
    #[serde(default)]
    pub start: f64,
    #[serde(default)]
    pub inputs: Vec<InputMark>,
    #[serde(default)]
    pub surface: Option<String>,
    #[serde(default)]
    pub from_us: Option<u64>,
    #[serde(default)]
    pub until_us: Option<u64>,
    #[serde(default)]
    pub targets: Targets,
    #[serde(default)]
    pub rest: RestRule,
}

impl Expectation {
    pub fn from_trace(events: &[InputRecord], line_px: f64, sign: f64, multiplier: f64) -> Self {
        Self {
            start: 0.0,
            inputs: marks_from_trace(events, line_px, sign, multiplier),
            surface: None,
            from_us: None,
            until_us: None,
            targets: Targets::default(),
            rest: RestRule::for_trace(events),
        }
    }

    fn holds(&self, t_us: u64) -> bool {
        self.from_us.is_none_or(|from| t_us >= from)
            && self.until_us.is_none_or(|until| t_us < until)
    }
}

pub fn marks_from_trace(
    events: &[InputRecord],
    line_px: f64,
    sign: f64,
    multiplier: f64,
) -> Vec<InputMark> {
    events
        .iter()
        .filter(|event| event.dy != 0.0)
        .map(|event| InputMark {
            t_us: event.t_us,
            distance: event.vertical_px(line_px) * sign * multiplier,
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Targets {
    #[serde(default = "regret_max")]
    pub m2_max: f64,
    #[serde(default = "one_frame")]
    pub m6_max: usize,
}

fn regret_max() -> f64 {
    REGRET_MAX
}

fn one_frame() -> usize {
    1
}

impl Default for Targets {
    fn default() -> Self {
        Self {
            m2_max: REGRET_MAX,
            m6_max: 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Verdict {
    pub frames: usize,
    pub inputs: usize,
    pub m1: usize,
    pub m1_frames: Vec<usize>,
    pub m2: Option<f64>,
    pub m2_variation: Option<f64>,
    pub m2_oracle: Option<f64>,
    pub m2_steady_frames: usize,
    pub lag_p95_us: Option<u64>,
    pub lag_max_us: Option<u64>,
    pub m3: Option<f64>,
    pub m4: Option<f64>,
    pub m5: usize,
    pub m6: Option<usize>,
    pub m7: usize,
    pub m8: usize,
    pub m8_frames: Vec<usize>,
    pub moving_frames: usize,
    pub off_quantum_frames: usize,
    pub rest_frame: Option<usize>,
    pub rest_position: Option<f64>,
    pub expected_distance: Option<f64>,
    pub failures: Vec<String>,
    pub pass: bool,
}

fn quantum_offset(position: f64, quantum: f64) -> f64 {
    if quantum <= 0.0 {
        return 0.0;
    }
    let nearest = (position / quantum).round() * quantum;
    (position - nearest).abs()
}

fn rest_index(frames: &[&FrameRecord]) -> Option<usize> {
    let last = frames.last()?;
    let mut rest = None;
    for (index, frame) in frames.iter().enumerate().rev() {
        if (frame.painted - last.painted).abs() > POSITION_EPSILON {
            break;
        }
        if !frame.requested {
            rest = Some(index);
        }
    }
    rest
}

pub fn score(log: &[FrameRecord], expectation: &Expectation) -> Verdict {
    let frames: Vec<&FrameRecord> = log
        .iter()
        .filter(|frame| expectation.holds(frame.t_us))
        .filter(|frame| {
            expectation
                .surface
                .as_deref()
                .is_none_or(|surface| frame.surface == surface)
        })
        .collect();
    let inputs: Vec<InputMark> = expectation
        .inputs
        .iter()
        .copied()
        .filter(|input| input.distance != 0.0 && expectation.holds(input.t_us))
        .collect();

    let previous = |index: usize| {
        index
            .checked_sub(1)
            .map_or(expectation.start, |before| frames[before].painted)
    };
    let previous_target = |index: usize| {
        index
            .checked_sub(1)
            .map_or(expectation.start, |before| frames[before].target)
    };
    let direction_at = |t_us: u64| {
        inputs
            .iter()
            .rev()
            .find(|input| input.t_us <= t_us)
            .map_or(0.0, InputMark::direction)
    };

    let mut m1_frames = Vec::new();
    let mut m8_frames = Vec::new();
    for (index, frame) in frames.iter().enumerate() {
        let step = frame.painted - previous(index);
        if step * direction_at(frame.t_us) < -POSITION_EPSILON {
            m1_frames.push(index);
        }
        let model_step = frame.target - previous_target(index);
        let scale = f64::from(frame.scale.max(1.0));
        if index > 0 && ((step - model_step).abs() * scale) > 1.0 + POSITION_EPSILON {
            m8_frames.push(index);
        }
    }

    let received = Received::from_marks(expectation.start, &inputs);
    let steady = assess(frames.iter().copied(), &received, Window::Steady);
    let whole = assess(frames.iter().copied(), &received, Window::Whole);
    let m2 = steady.map(|steady| steady.regret().max(0.0));

    let rest = rest_index(&frames);
    let rest_position = rest.map(|index| frames[index].painted);
    let quantum = rest.map_or(0.0, |index| frames[index].quantum);
    let intent: f64 = inputs.iter().map(|input| input.distance).sum();
    let expected_distance = rest.map(|_| expectation.rest.expected(intent, quantum));
    let m3 = rest_position
        .zip(expected_distance)
        .map(|(position, expected)| {
            expectation
                .rest
                .shortfall(position - expectation.start, expected)
        });
    let m4 = rest_position.map(|position| quantum_offset(position, quantum));
    let m5 = rest.map_or(0, |index| {
        frames[index + 1..]
            .iter()
            .filter(|frame| frame.requested)
            .count()
    });

    let m6 = inputs.first().and_then(|first| {
        let before = frames
            .iter()
            .rev()
            .find(|frame| frame.t_us < first.t_us)
            .map_or(expectation.start, |frame| frame.painted);
        frames
            .iter()
            .filter(|frame| frame.t_us >= first.t_us)
            .position(|frame| (frame.painted - before).abs() > POSITION_EPSILON)
            .map(|position| position + 1)
    });
    let m7 = frames.iter().filter(|frame| frame.clamped).count();
    let moving_frames = (0..frames.len())
        .filter(|&index| (frames[index].painted - previous(index)).abs() > POSITION_EPSILON)
        .count();
    let off_quantum_frames = frames
        .iter()
        .filter(|frame| quantum_offset(frame.painted, frame.quantum) > POSITION_EPSILON)
        .count();

    let mut failures = Vec::new();
    if !m1_frames.is_empty() {
        failures.push(format!("M1 = {} (frames {:?})", m1_frames.len(), m1_frames));
    }
    if let Some(m2) = m2.filter(|m2| *m2 > expectation.targets.m2_max) {
        failures.push(format!("M2 = {m2:.3} > {}", expectation.targets.m2_max));
    }
    match m3 {
        Some(m3) if m3.abs() > POSITION_EPSILON => failures.push(format!("M3 = {m3:.3}")),
        None => failures.push("no rest".into()),
        Some(_) => {}
    }
    if let Some(m4) = m4.filter(|m4| *m4 > POSITION_EPSILON) {
        failures.push(format!("M4 = {m4:.3}"));
    }
    if m5 > 0 {
        failures.push(format!("M5 = {m5}"));
    }
    match m6 {
        Some(m6) if m6 > expectation.targets.m6_max => failures.push(format!("M6 = {m6}")),
        None if !inputs.is_empty() => failures.push("M6: no frame moved".into()),
        _ => {}
    }
    if m7 > 0 {
        failures.push(format!("M7 = {m7}"));
    }
    if !m8_frames.is_empty() {
        failures.push(format!("M8 = {} (frames {:?})", m8_frames.len(), m8_frames));
    }

    Verdict {
        frames: frames.len(),
        inputs: inputs.len(),
        m1: m1_frames.len(),
        m1_frames,
        m2,
        m2_variation: steady.map(|steady| steady.variation),
        m2_oracle: steady.map(|steady| steady.variation_oracle),
        m2_steady_frames: steady.map_or(0, |steady| steady.frames),
        lag_p95_us: whole.map(|whole| whole.lag_p95_us),
        lag_max_us: whole.map(|whole| whole.lag_max_us),
        m3,
        m4,
        m5,
        m6,
        m7,
        m8: m8_frames.len(),
        m8_frames,
        moving_frames,
        off_quantum_frames,
        rest_frame: rest,
        rest_position,
        expected_distance,
        pass: failures.is_empty(),
        failures,
    }
}
