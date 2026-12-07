use crate::motion::{MICROS_PER_SECOND, sign_of};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Follow {
    from_us: u64,
    from: f64,
    velocity: f64,
    target: f64,
    tau_us: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct State {
    pub position: f64,
    pub velocity: f64,
    pub arrived: bool,
}

impl Follow {
    pub fn resting(at_us: u64, position: f64) -> Self {
        Self {
            from_us: at_us,
            from: position,
            velocity: 0.0,
            target: position,
            tau_us: 1.0,
        }
    }

    pub fn new(at_us: u64, from: f64, velocity: f64, target: f64, tau_us: f64) -> Self {
        Self {
            from_us: at_us,
            from,
            velocity: if velocity.is_finite() { velocity } else { 0.0 },
            target,
            tau_us: tau_us.max(1.0),
        }
    }

    pub fn glide(at_us: u64, from: f64, target: f64, tau_us: f64) -> Self {
        let tau_us = tau_us.max(1.0);
        Self::new(
            at_us,
            from,
            (target - from) / tau_us * MICROS_PER_SECOND,
            target,
            tau_us,
        )
    }

    pub fn target(&self) -> f64 {
        self.target
    }

    pub fn tau_us(&self) -> f64 {
        self.tau_us
    }

    pub fn arrival_us(&self) -> Option<f64> {
        let error = self.from - self.target;
        let pull = self.velocity / MICROS_PER_SECOND + error / self.tau_us;
        if error == 0.0 {
            return (self.velocity != 0.0).then_some(0.0);
        }
        if pull == 0.0 || sign_of(pull) == sign_of(error) {
            return None;
        }
        Some(-error / pull)
    }

    pub fn at(&self, now_us: u64) -> State {
        let elapsed = now_us.saturating_sub(self.from_us) as f64;
        if self.arrival_us().is_some_and(|arrival| elapsed >= arrival) {
            return State {
                position: self.target,
                velocity: 0.0,
                arrived: true,
            };
        }
        let error = self.from - self.target;
        let speed = self.velocity / MICROS_PER_SECOND;
        let pull = speed + error / self.tau_us;
        let decay = (-elapsed / self.tau_us).exp();
        State {
            position: self.target + (error + pull * elapsed) * decay,
            velocity: (speed - pull * elapsed / self.tau_us) * decay * MICROS_PER_SECOND,
            arrived: false,
        }
    }
}
