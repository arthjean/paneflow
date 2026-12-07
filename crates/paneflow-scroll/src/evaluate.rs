use crate::generate::FrameClock;
use crate::metrics::{Expectation, score};
use crate::motion::Grid;
use crate::notch::{NotchGlide, NotchTuning};
use crate::policy::Platform;
use crate::precise::{PreciseTracker, PreciseTuning};
use crate::scroller::Scroller;
use crate::simulate::{Replay, replay};
use crate::suite::{FRAME_RATES_HZ, Family, JITTER_LEVELS, suite_seeded};

pub const ROW_PX: f64 = 17.0;
pub const ROOMY_PX: f64 = 1_000_000.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Variant {
    pub name: String,
    pub notch: NotchTuning,
    pub precise: PreciseTuning,
}

impl Default for Variant {
    fn default() -> Self {
        Self {
            name: "default".into(),
            notch: NotchTuning::default(),
            precise: PreciseTuning::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub variant: String,
    pub family: &'static str,
    pub jitter: f64,
    pub runs: usize,
    pub lag_p95_ms: f64,
    pub lag_p95_worst_ms: f64,
    pub lag_max_ms: f64,
    pub variation_p95: f64,
    pub variation_oracle_p95: f64,
    pub regret_mean: f64,
    pub regret_worst: f64,
    pub backward_runs: usize,
    pub off_quantum_runs: usize,
    pub unrested_runs: usize,
    pub conservation_runs: usize,
}

impl Row {
    pub const HEADER: &'static str = "variant,family,jitter,runs,lag_p95_ms,lag_p95_worst_ms,lag_max_ms,variation_p95,variation_oracle_p95,regret_mean,regret_worst,backward_runs,off_quantum_runs,unrested_runs,conservation_runs";

    pub fn csv(&self) -> String {
        format!(
            "{},{},{},{},{:.2},{:.2},{:.2},{:.4},{:.4},{:.4},{:.4},{},{},{},{}",
            self.variant,
            self.family,
            self.jitter,
            self.runs,
            self.lag_p95_ms,
            self.lag_p95_worst_ms,
            self.lag_max_ms,
            self.variation_p95,
            self.variation_oracle_p95,
            self.regret_mean,
            self.regret_worst,
            self.backward_runs,
            self.off_quantum_runs,
            self.unrested_runs,
            self.conservation_runs
        )
    }
}

#[derive(Default)]
struct Tally {
    lags: Vec<f64>,
    lag_max_ms: f64,
    variations: Vec<f64>,
    oracle_variations: Vec<f64>,
    regrets: Vec<f64>,
    backward: usize,
    off_quantum: usize,
    unrested: usize,
    conservation: usize,
    runs: usize,
}

fn p95(values: &mut [f64]) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    values.sort_by(f64::total_cmp);
    let rank = ((values.len() - 1) as f64 * 0.95).round() as usize;
    values[rank]
}

fn platform_for(family: Family) -> Platform {
    match family {
        Family::Stroke => Platform::Windows,
        _ => Platform::LinuxWayland,
    }
}

fn jitter_of(name: &str) -> u32 {
    JITTER_LEVELS
        .iter()
        .map(|level| (level * 100.0).round() as u32)
        .find(|percent| name.ends_with(&format!("jitter{percent}")))
        .unwrap_or(0)
}

pub fn evaluate(variant: &Variant, seeds: std::ops::Range<u64>) -> Vec<Row> {
    let grid = Grid::rows(ROW_PX, 1.0);
    let mut cells: Vec<((&'static str, u32), Tally)> = Vec::new();
    for seed in seeds {
        for trace in suite_seeded(seed) {
            if trace.family == Family::LoneNotch {
                continue;
            }
            let key = (trace.family.label(), jitter_of(&trace.name));
            let expectation = Expectation::from_trace(&trace.events, ROW_PX, 1.0, 1.0);
            for hz in FRAME_RATES_HZ {
                let mut scroller = Scroller::with_models(
                    grid,
                    platform_for(trace.family),
                    NotchGlide::with_tuning(grid, variant.notch, 0.0),
                    PreciseTracker::with_tuning(grid, variant.precise, 0.0),
                );
                let setup = Replay {
                    line_px: ROW_PX,
                    max: ROOMY_PX,
                    sign: 1.0,
                    surface: trace.name.clone(),
                };
                let log = replay(&mut scroller, &trace.events, FrameClock { hz }, &setup);
                let verdict = score(&log, &expectation);
                let index = match cells.iter().position(|(cell, _)| *cell == key) {
                    Some(index) => index,
                    None => {
                        cells.push((key, Tally::default()));
                        cells.len() - 1
                    }
                };
                let tally = &mut cells[index].1;
                tally.runs += 1;
                tally.backward += usize::from(verdict.m1 > 0);
                tally.off_quantum += usize::from(verdict.m4.is_some_and(|m4| m4 > 1e-6));
                tally.unrested += usize::from(verdict.rest_frame.is_none());
                tally.conservation += usize::from(verdict.m3.is_some_and(|m3| m3.abs() > 1e-6));
                if let Some(lag) = verdict.lag_p95_us {
                    tally.lags.push(lag as f64 / 1_000.0);
                }
                if let Some(lag) = verdict.lag_max_us {
                    tally.lag_max_ms = tally.lag_max_ms.max(lag as f64 / 1_000.0);
                }
                if let (Some(regret), Some(variation), Some(oracle)) =
                    (verdict.m2, verdict.m2_variation, verdict.m2_oracle)
                {
                    tally.regrets.push(regret);
                    tally.variations.push(variation);
                    tally.oracle_variations.push(oracle);
                }
            }
        }
    }
    cells
        .into_iter()
        .map(|((family, jitter), mut tally)| Row {
            variant: variant.name.clone(),
            family,
            jitter: f64::from(jitter) / 100.0,
            runs: tally.runs,
            lag_p95_ms: p95(&mut tally.lags),
            lag_p95_worst_ms: tally.lags.iter().copied().fold(0.0, f64::max),
            lag_max_ms: tally.lag_max_ms,
            variation_p95: p95(&mut tally.variations),
            variation_oracle_p95: p95(&mut tally.oracle_variations),
            regret_mean: tally.regrets.iter().sum::<f64>() / tally.regrets.len().max(1) as f64,
            regret_worst: tally.regrets.iter().copied().fold(0.0, f64::max),
            backward_runs: tally.backward,
            off_quantum_runs: tally.off_quantum,
            unrested_runs: tally.unrested,
            conservation_runs: tally.conservation,
        })
        .collect()
}
