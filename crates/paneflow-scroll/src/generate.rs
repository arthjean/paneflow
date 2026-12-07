use crate::trace::{DeltaKind, InputRecord, Phase, Source};

#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^ (mixed >> 31)
    }

    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn signed(&mut self) -> f64 {
        self.unit() * 2.0 - 1.0
    }

    fn jittered(&mut self, interval_us: f64, jitter: f64) -> f64 {
        (interval_us * (1.0 + jitter * self.signed())).max(1_000.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    IntoHistory,
    TowardEnd,
}

impl Direction {
    pub fn sign(self) -> f32 {
        match self {
            Self::IntoHistory => 1.0,
            Self::TowardEnd => -1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NotchTrain {
    pub gap_ms: f64,
    pub jitter: f64,
    pub count: u32,
    pub lines_per_notch: f32,
    pub direction: Direction,
}

impl NotchTrain {
    pub fn generate(&self, seed: u64) -> Vec<InputRecord> {
        let mut rng = Rng::new(seed);
        let mut at_us = 0.0_f64;
        let mut records = Vec::with_capacity(self.count as usize);
        for index in 0..self.count {
            if index > 0 {
                at_us += rng.jittered(self.gap_ms * 1_000.0, self.jitter);
            }
            records.push(InputRecord {
                t_us: at_us.round() as u64,
                kind: DeltaKind::Lines,
                dx: 0.0,
                dy: self.lines_per_notch * self.direction.sign(),
                phase: Phase::Moved,
                source: Source::Wheel,
            });
        }
        records
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stroke {
    pub rate_hz: f64,
    pub jitter: f64,
    pub duration_ms: f64,
    pub velocity_px_s: f64,
    pub direction: Direction,
}

impl Stroke {
    pub fn generate(&self, seed: u64) -> Vec<InputRecord> {
        let mut rng = Rng::new(seed);
        let interval_us = 1_000_000.0 / self.rate_hz;
        let end_us = self.duration_ms * 1_000.0;
        let sign = f64::from(self.direction.sign());
        let mut records = vec![InputRecord {
            t_us: 0,
            kind: DeltaKind::Pixels,
            dx: 0.0,
            dy: 0.0,
            phase: Phase::Started,
            source: Source::Touchpad,
        }];
        let mut previous_us = 0.0_f64;
        let mut emitted_px = 0.0_f64;
        loop {
            let at_us = previous_us + rng.jittered(interval_us, self.jitter);
            if at_us > end_us {
                break;
            }
            let due_px = self.velocity_px_s * at_us / 1_000_000.0;
            let step = (due_px - emitted_px) as f32;
            emitted_px += f64::from(step);
            records.push(InputRecord {
                t_us: at_us.round() as u64,
                kind: DeltaKind::Pixels,
                dx: 0.0,
                dy: step * sign as f32,
                phase: Phase::Moved,
                source: Source::Touchpad,
            });
            previous_us = at_us;
        }
        records.push(InputRecord {
            t_us: (previous_us + interval_us).round() as u64,
            kind: DeltaKind::Pixels,
            dx: 0.0,
            dy: 0.0,
            phase: Phase::Ended,
            source: Source::Touchpad,
        });
        records
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OsMomentum {
    pub rate_hz: f64,
    pub decay_per_ms: f64,
    pub stop_px_s: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MomentumStroke {
    pub stroke: Stroke,
    pub momentum: OsMomentum,
}

impl MomentumStroke {
    pub fn generate(&self, seed: u64) -> Vec<InputRecord> {
        let mut records = self.stroke.generate(seed);
        let lifted_us = records.last().map_or(0, |record| record.t_us) as f64;
        let sign = self.stroke.direction.sign();
        let interval_us = 1_000_000.0 / self.momentum.rate_hz;
        let decay_per_us = self.momentum.decay_per_ms.ln() / 1_000.0;
        let velocity_at =
            |elapsed_us: f64| self.stroke.velocity_px_s * (decay_per_us * elapsed_us).exp();
        let travelled_at = |elapsed_us: f64| {
            self.stroke.velocity_px_s * ((decay_per_us * elapsed_us).exp() - 1.0)
                / (decay_per_us * 1_000_000.0)
        };
        let mut elapsed_us = 0.0_f64;
        let mut emitted_px = 0.0_f64;
        while velocity_at(elapsed_us) >= self.momentum.stop_px_s {
            elapsed_us += interval_us;
            let step = (travelled_at(elapsed_us) - emitted_px) as f32;
            emitted_px += f64::from(step);
            records.push(InputRecord {
                t_us: (lifted_us + elapsed_us).round() as u64,
                kind: DeltaKind::Pixels,
                dx: 0.0,
                dy: step * sign,
                phase: Phase::Moved,
                source: Source::Touchpad,
            });
        }
        records
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameClock {
    pub hz: f64,
}

impl FrameClock {
    pub fn interval_us(&self) -> f64 {
        1_000_000.0 / self.hz
    }

    pub fn ticks(&self, until_us: u64) -> impl Iterator<Item = u64> + '_ {
        (0u64..)
            .map(move |frame| (frame as f64 * self.interval_us()).round() as u64)
            .take_while(move |at| *at <= until_us)
    }
}
