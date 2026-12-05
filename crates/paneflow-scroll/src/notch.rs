use crate::follow::Follow;
use crate::motion::{Grid, MICROS_PER_SECOND, Sample, clamp_to, sign_of};

const QUANTUM_SLACK: f64 = 1e-9;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NotchTuning {
    pub lone_tau_us: f64,
    pub spin_gap_max_us: f64,
    pub delay_gaps: f64,
    pub delay_min_us: f64,
    pub delay_max_us: f64,
    pub tail_share: f64,
    pub gap_smoothing: f64,
}

impl Default for NotchTuning {
    fn default() -> Self {
        Self {
            lone_tau_us: 60_000.0,
            spin_gap_max_us: 200_000.0,
            delay_gaps: 1.5,
            delay_min_us: 8_000.0,
            delay_max_us: 160_000.0,
            tail_share: 0.3,
            gap_smoothing: 0.3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Cruise {
    from_us: u64,
    from: f64,
    speed: f64,
    tail_us: u64,
    target: f64,
}

impl Cruise {
    fn at(&self, now_us: u64) -> f64 {
        self.from + self.speed * now_us.min(self.tail_us).saturating_sub(self.from_us) as f64
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NotchGlide {
    grid: Grid,
    tuning: NotchTuning,
    follow: Follow,
    cruise: Option<Cruise>,
    moving: bool,
    position: f64,
    carry: f64,
    direction: f64,
    last_notch_us: Option<u64>,
    gap_us: Option<f64>,
    clock_us: u64,
}

impl NotchGlide {
    pub fn new(grid: Grid, position: f64) -> Self {
        Self::with_tuning(grid, NotchTuning::default(), position)
    }

    pub fn with_tuning(grid: Grid, tuning: NotchTuning, position: f64) -> Self {
        let position = if position.is_finite() { position } else { 0.0 };
        Self {
            grid,
            tuning,
            follow: Follow::resting(0, position),
            cruise: None,
            moving: false,
            position,
            carry: 0.0,
            direction: 0.0,
            last_notch_us: None,
            gap_us: None,
            clock_us: 0,
        }
    }

    pub fn position(&self) -> f64 {
        self.position
    }

    pub fn target(&self) -> f64 {
        self.cruise
            .map_or(self.follow.target(), |cruise| cruise.target)
    }

    pub fn is_moving(&self) -> bool {
        self.moving
    }

    pub fn place(&mut self, position: f64) {
        if position.is_finite() {
            self.position = position;
            self.carry = 0.0;
            self.rest_at(position);
        }
    }

    pub fn notch(&mut self, now_us: u64, distance: f64, max: f64) {
        if !distance.is_finite() || distance == 0.0 || !max.is_finite() {
            return;
        }
        let now_us = now_us.max(self.clock_us);
        let direction = sign_of(distance);
        let reversing = self.moving && direction != self.direction;
        let velocity = if reversing {
            self.position = clamp_to(self.position, max);
            0.0
        } else {
            self.advance(now_us, max)
        };
        self.clock_us = now_us;
        let gap = self
            .last_notch_us
            .map(|last| now_us.saturating_sub(last) as f64);
        let onward = self.moving && direction == self.direction;
        let continuing = onward && gap.is_some_and(|gap| gap <= self.tuning.spin_gap_max_us);
        if direction != self.direction {
            self.carry = 0.0;
        }
        let base = if onward { self.target() } else { self.position };
        let mut target = self.retarget(base + self.carry + distance, direction, max);
        if reversing && (target - self.position) * direction <= 0.0 {
            target = self.next_quantum(direction, max);
            self.carry = 0.0;
        }
        self.direction = direction;
        self.cruise = None;
        match (continuing, gap) {
            (true, Some(gap)) => {
                let smoothed = match self.gap_us {
                    Some(previous) => previous + (gap - previous) * self.tuning.gap_smoothing,
                    None => gap,
                };
                self.gap_us = Some(smoothed);
                let delay_us = (smoothed * self.tuning.delay_gaps)
                    .clamp(self.tuning.delay_min_us, self.tuning.delay_max_us);
                let tail = (delay_us * (1.0 - self.tuning.tail_share)).max(0.0);
                self.follow = Follow::resting(now_us, target);
                self.cruise = Some(Cruise {
                    from_us: now_us,
                    from: self.position,
                    speed: (target - self.position) / delay_us,
                    tail_us: now_us + tail as u64,
                    target,
                });
            }
            _ => {
                self.gap_us = None;
                self.follow = if self.moving && direction == sign_of(velocity) {
                    Follow::new(
                        now_us,
                        self.position,
                        velocity,
                        target,
                        self.tuning.lone_tau_us,
                    )
                } else {
                    Follow::glide(now_us, self.position, target, self.tuning.lone_tau_us)
                };
            }
        }
        self.last_notch_us = Some(now_us);
        self.moving = true;
        self.settle_if_close();
    }

    pub fn head_for(&mut self, now_us: u64, destination: f64, max: f64) {
        if !destination.is_finite() || !max.is_finite() {
            return;
        }
        let now_us = now_us.max(self.clock_us);
        let velocity = self.advance(now_us, max);
        self.clock_us = now_us;
        let target = clamp_to(self.grid.snap(destination), max);
        let direction = sign_of(target - self.position);
        self.carry = 0.0;
        self.cruise = None;
        self.gap_us = None;
        self.last_notch_us = None;
        self.follow = if self.moving && direction != 0.0 && direction == sign_of(velocity) {
            Follow::new(
                now_us,
                self.position,
                velocity,
                target,
                self.tuning.lone_tau_us,
            )
        } else {
            Follow::glide(now_us, self.position, target, self.tuning.lone_tau_us)
        };
        self.direction = direction;
        self.moving = true;
        self.settle_if_close();
    }

    pub fn sample(&mut self, now_us: u64, max: f64) -> Sample {
        if now_us >= self.clock_us {
            self.advance(now_us, max);
            self.clock_us = now_us;
        }
        Sample {
            position: self.position,
            moving: self.moving,
        }
    }

    pub fn land(&mut self, max: f64) {
        let target = clamp_to(self.target(), max);
        self.position = target;
        self.rest_at(target);
    }

    fn retarget(&mut self, intent: f64, direction: f64, max: f64) -> f64 {
        let snapped = self.grid.snap_toward(intent, direction);
        let bounded = clamp_to(snapped, max);
        self.carry = if bounded == snapped {
            intent - snapped
        } else {
            0.0
        };
        bounded
    }

    fn next_quantum(&self, direction: f64, max: f64) -> f64 {
        let quantum = self.grid.quantum;
        if quantum <= 0.0 {
            return clamp_to(self.position, max);
        }
        let rows = self.position / quantum;
        let next = if direction > 0.0 {
            (rows + QUANTUM_SLACK).floor() + 1.0
        } else {
            (rows - QUANTUM_SLACK).ceil() - 1.0
        };
        clamp_to(next * quantum, max)
    }

    fn rest_at(&mut self, position: f64) {
        self.follow = Follow::resting(self.clock_us, position);
        self.cruise = None;
        self.moving = false;
        self.gap_us = None;
    }

    fn settle_if_close(&mut self) {
        if (self.target() - self.position).abs() <= self.grid.settle {
            let target = self.target();
            self.position = target;
            self.rest_at(target);
        }
    }

    fn advance(&mut self, now_us: u64, max: f64) -> f64 {
        if !self.moving {
            self.position = clamp_to(self.position, max);
            return 0.0;
        }
        if let Some(cruise) = self.cruise {
            let speed = cruise.speed * MICROS_PER_SECOND;
            if now_us < cruise.tail_us {
                let bounded = clamp_to(cruise.target, max);
                if bounded == cruise.target {
                    self.position = clamp_to(cruise.at(now_us), max);
                    self.settle_if_close();
                    return if self.moving { speed } else { 0.0 };
                }
            }
            let at = clamp_to(cruise.at(now_us), max);
            let target = clamp_to(cruise.target, max);
            let remaining = target - at;
            let start = now_us.min(cruise.tail_us);
            self.cruise = None;
            self.position = at;
            self.follow = if remaining * sign_of(cruise.speed) <= self.grid.settle {
                Follow::resting(start, target)
            } else {
                Follow::new(start, at, speed, target, remaining / cruise.speed)
            };
        }
        let bounded = clamp_to(self.follow.target(), max);
        if bounded != self.follow.target() {
            let state = self.follow.at(now_us);
            self.carry = 0.0;
            self.follow = Follow::new(
                now_us,
                clamp_to(state.position, max),
                state.velocity,
                bounded,
                self.follow.tau_us(),
            );
        }
        let state = self.follow.at(now_us);
        self.position = clamp_to(state.position, max);
        self.settle_if_close();
        if self.moving { state.velocity } else { 0.0 }
    }
}
