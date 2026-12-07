use crate::motion::{Grid, MICROS_PER_SECOND, clamp_to};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlingTuning {
    pub velocity_window_us: u64,
    pub min_speed: f64,
    pub tau_us: f64,
}

impl Default for FlingTuning {
    fn default() -> Self {
        Self {
            velocity_window_us: 150_000,
            min_speed: 40.0,
            tau_us: 250_000.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fling {
    from_us: u64,
    from: f64,
    rest: f64,
    tau_us: f64,
}

impl Fling {
    pub fn launch(
        now_us: u64,
        from: f64,
        released: f64,
        velocity: f64,
        tau_us: f64,
        grid: Grid,
        max: f64,
    ) -> Option<Self> {
        if !velocity.is_finite() || !from.is_finite() || !released.is_finite() || tau_us <= 0.0 {
            return None;
        }
        let natural = released + velocity * tau_us / MICROS_PER_SECOND;
        let rest = clamp_to(grid.snap(natural), max);
        Some(Self {
            from_us: now_us,
            from,
            rest,
            tau_us,
        })
    }

    pub fn rest(&self) -> f64 {
        self.rest
    }

    pub fn start_velocity(&self) -> f64 {
        (self.rest - self.from) / self.tau_us * MICROS_PER_SECOND
    }
}
