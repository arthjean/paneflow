pub const MICROS_PER_SECOND: f64 = 1_000_000.0;
const HALF_TIE_SLACK: f64 = 1e-9;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grid {
    pub quantum: f64,
    pub settle: f64,
}

impl Grid {
    pub fn device_pixels(scale: f64) -> Self {
        let pixel = if scale.is_finite() && scale > 0.0 {
            1.0 / scale
        } else {
            1.0
        };
        Self {
            quantum: pixel,
            settle: pixel * 0.5,
        }
    }

    pub fn rows(row: f64, scale: f64) -> Self {
        Self {
            quantum: row,
            settle: Self::device_pixels(scale).settle,
        }
    }

    pub fn snap_toward(&self, position: f64, direction: f64) -> f64 {
        if self.quantum <= 0.0 {
            return position;
        }
        let quanta = position / self.quantum;
        let below = quanta.floor();
        let tie = (quanta - below - 0.5).abs() <= HALF_TIE_SLACK;
        let snapped = match (tie, direction < 0.0) {
            (true, true) => below,
            (true, false) => below + 1.0,
            (false, _) => quanta.round(),
        };
        snapped * self.quantum
    }

    pub fn snap(&self, position: f64) -> f64 {
        if self.quantum > 0.0 {
            (position / self.quantum).round() * self.quantum
        } else {
            position
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub position: f64,
    pub moving: bool,
}

pub fn clamp_to(position: f64, max: f64) -> f64 {
    position.clamp(0.0, max.max(0.0))
}

pub fn sign_of(value: f64) -> f64 {
    if value > 0.0 {
        1.0
    } else if value < 0.0 {
        -1.0
    } else {
        0.0
    }
}
