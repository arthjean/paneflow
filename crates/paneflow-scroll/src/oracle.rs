use serde::{Deserialize, Serialize};

use crate::frame::FrameRecord;
use crate::metrics::InputMark;

const FEASIBILITY_SLACK: f64 = 1e-6;

pub fn taut_string(lower: &[f64], upper: &[f64], start: f64, end: f64) -> Vec<f64> {
    let count = lower.len().min(upper.len());
    let mut path = vec![start; count];
    if count < 2 {
        return path;
    }
    let bound = |index: usize| -> (f64, f64) {
        if index + 1 == count {
            (end, end)
        } else {
            (lower[index], upper[index])
        }
    };
    let mut anchor = 0;
    let mut anchor_at = start;
    while anchor + 1 < count {
        let mut floor = f64::NEG_INFINITY;
        let mut floor_index = anchor;
        let mut ceiling = f64::INFINITY;
        let mut ceiling_index = anchor;
        let mut bend = None;
        for index in anchor + 1..count {
            let span = (index - anchor) as f64;
            let (low, high) = bound(index);
            let low_slope = (low - anchor_at) / span;
            let high_slope = (high - anchor_at) / span;
            if low_slope > ceiling {
                bend = Some((ceiling_index, ceiling));
                break;
            }
            if high_slope < floor {
                bend = Some((floor_index, floor));
                break;
            }
            if high_slope < ceiling {
                ceiling = high_slope;
                ceiling_index = index;
            }
            if low_slope > floor {
                floor = low_slope;
                floor_index = index;
            }
        }
        let (until, slope) = bend.unwrap_or_else(|| {
            let last = count - 1;
            (last, (end - anchor_at) / (last - anchor) as f64)
        });
        for (offset, slot) in path[anchor..=until].iter_mut().enumerate() {
            *slot = anchor_at + slope * offset as f64;
        }
        anchor_at = path[until];
        anchor = until;
    }
    path
}

#[derive(Debug, Clone, PartialEq)]
pub struct Received {
    start: f64,
    points: Vec<(u64, f64)>,
}

impl Received {
    pub fn from_marks(start: f64, marks: &[InputMark]) -> Self {
        let mut total = start;
        let points = marks
            .iter()
            .filter(|mark| mark.distance != 0.0)
            .map(|mark| {
                total += mark.distance;
                (mark.t_us, total)
            })
            .collect();
        Self { start, points }
    }

    pub fn before(&self, t_us: f64) -> f64 {
        self.points
            .iter()
            .take_while(|(at, _)| (*at as f64) < t_us)
            .last()
            .map_or(self.start, |(_, total)| *total)
    }

    pub fn waiting_us(&self, t_us: u64, shown: f64) -> u64 {
        self.points
            .iter()
            .take_while(|(at, _)| *at < t_us)
            .find(|(_, total)| *total > shown + FEASIBILITY_SLACK)
            .map_or(0, |(at, _)| t_us - at)
    }

    pub fn span(&self) -> Option<(u64, u64)> {
        Some((self.points.first()?.0, self.points.last()?.0))
    }

    pub fn steady_span(&self) -> Option<(u64, u64)> {
        Some((self.points.get(1)?.0, self.points.last()?.0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Assessment {
    pub frames: usize,
    pub lag_p95_us: u64,
    pub lag_max_us: u64,
    pub variation: f64,
    pub variation_oracle: f64,
    pub jump: f64,
    pub jump_oracle: f64,
}

impl Assessment {
    pub fn regret(&self) -> f64 {
        self.variation - self.variation_oracle
    }
}

fn spread(path: &[f64]) -> Option<(f64, f64)> {
    let steps: Vec<f64> = path.windows(2).map(|pair| pair[1] - pair[0]).collect();
    let mean = (path.last()? - path.first()?) / steps.len().max(1) as f64;
    if steps.is_empty() || mean.abs() <= f64::EPSILON {
        return None;
    }
    let variance = steps.iter().map(|step| (step - mean).powi(2)).sum::<f64>() / steps.len() as f64;
    let jump = steps
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f64::max);
    Some((variance.sqrt() / mean.abs(), jump / mean.abs()))
}

fn percentile(values: &mut [u64], share: f64) -> u64 {
    if values.is_empty() {
        return 0;
    }
    values.sort_unstable();
    let rank = ((values.len() - 1) as f64 * share).round() as usize;
    values[rank.min(values.len() - 1)]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    Whole,
    Steady,
}

pub fn assess<'a>(
    log: impl IntoIterator<Item = &'a FrameRecord>,
    received: &Received,
    window: Window,
) -> Option<Assessment> {
    let (first_us, last_us) = match window {
        Window::Whole => received.span()?,
        Window::Steady => received.steady_span()?,
    };
    let window: Vec<&FrameRecord> = log
        .into_iter()
        .filter(|frame| frame.t_us > first_us && frame.t_us <= last_us)
        .collect();
    if window.len() < 3 {
        return None;
    }
    let mut lags: Vec<u64> = window
        .iter()
        .map(|frame| received.waiting_us(frame.t_us, frame.painted))
        .collect();
    let lag_max_us = lags.iter().copied().max().unwrap_or(0);
    let lag_p95_us = percentile(&mut lags, 0.95);
    let shown: Vec<f64> = window.iter().map(|frame| frame.painted).collect();
    let lower: Vec<f64> = window
        .iter()
        .zip(&shown)
        .map(|(frame, &at)| {
            received
                .before(frame.t_us as f64 - lag_max_us as f64)
                .min(at)
        })
        .collect();
    let upper: Vec<f64> = window
        .iter()
        .zip(&shown)
        .map(|(frame, &at)| received.before(frame.t_us as f64).max(at))
        .collect();
    let oracle = taut_string(&lower, &upper, shown[0], shown[shown.len() - 1]);
    let (variation, jump) = spread(&shown)?;
    let (variation_oracle, jump_oracle) = spread(&oracle)?;
    Some(Assessment {
        frames: window.len(),
        lag_p95_us,
        lag_max_us,
        variation,
        variation_oracle,
        jump,
        jump_oracle,
    })
}
