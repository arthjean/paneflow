use crate::fling::{Fling, FlingTuning};
use crate::follow::Follow;
use crate::motion::{Grid, MICROS_PER_SECOND, Sample, clamp_to, sign_of};

const HISTORY: usize = 64;
const AHEAD_STEPS: usize = 64;
const RANK_SLACK: f64 = 1e-6;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreciseTuning {
    pub delay_intervals: f64,
    pub delay_min_us: f64,
    pub delay_max_us: f64,
    pub delay_ramp: f64,
    pub delay_slew: f64,
    pub interval_memory: usize,
    pub quiet_us: u64,
    pub settle_tau_us: f64,
    pub settle_tau_min_us: f64,
    pub fling: FlingTuning,
}

impl Default for PreciseTuning {
    fn default() -> Self {
        Self {
            delay_intervals: 1.1,
            delay_min_us: 4_000.0,
            delay_max_us: 20_000.0,
            delay_ramp: 0.5,
            delay_slew: 0.1,
            interval_memory: 8,
            quiet_us: 50_000,
            settle_tau_us: 60_000.0,
            settle_tau_min_us: 30_000.0,
            fling: FlingTuning::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Release {
    Settle,
    Fling,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Point {
    t_us: u64,
    at: f64,
    delta: f64,
}

const EMPTY: Point = Point {
    t_us: 0,
    at: 0.0,
    delta: 0.0,
};

#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Delay {
    us: f64,
    at_us: u64,
    reached: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Tracking,
    Settling,
    Flinging,
    Rest,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PreciseTracker {
    grid: Grid,
    tuning: PreciseTuning,
    points: [Point; HISTORY],
    head: usize,
    len: usize,
    received: f64,
    settled_intent: Option<f64>,
    position: f64,
    direction: f64,
    follow: Follow,
    phase: Phase,
    delay: Delay,
    last_event_us: Option<u64>,
    clock_us: u64,
}

impl PreciseTracker {
    pub fn new(grid: Grid, position: f64) -> Self {
        Self::with_tuning(grid, PreciseTuning::default(), position)
    }

    pub fn with_tuning(grid: Grid, tuning: PreciseTuning, position: f64) -> Self {
        let position = if position.is_finite() { position } else { 0.0 };
        Self {
            grid,
            tuning,
            points: [EMPTY; HISTORY],
            head: 0,
            len: 0,
            received: position,
            settled_intent: None,
            position,
            direction: 0.0,
            follow: Follow::resting(0, position),
            phase: Phase::Rest,
            delay: Delay::default(),
            last_event_us: None,
            clock_us: 0,
        }
    }

    pub fn position(&self) -> f64 {
        self.position
    }

    pub fn received(&self) -> f64 {
        self.received
    }

    pub fn target(&self) -> f64 {
        self.follow.target()
    }

    pub fn is_moving(&self) -> bool {
        self.phase != Phase::Rest
    }

    pub fn is_flinging(&self) -> bool {
        self.phase == Phase::Flinging
    }

    pub fn place(&mut self, position: f64) {
        if position.is_finite() {
            self.position = position;
            self.received = position;
            self.settled_intent = None;
            self.len = 0;
            self.follow = Follow::resting(self.clock_us, position);
            self.phase = Phase::Rest;
        }
    }

    pub fn land(&mut self, max: f64) {
        let goal = if self.phase == Phase::Flinging {
            self.follow.target()
        } else {
            self.received
        };
        let floor = if (goal - self.position) * self.direction >= 0.0 {
            goal
        } else {
            self.position
        };
        let rest = self.rest_ahead(goal, floor, self.direction, max);
        self.place(rest);
    }

    pub fn begin(&mut self, now_us: u64, max: f64) {
        let now_us = now_us.max(self.clock_us);
        self.sample(now_us, max);
        self.received = self.position;
        self.settled_intent = None;
        self.len = 0;
        self.last_event_us = None;
        self.follow = Follow::resting(now_us, self.position);
        self.phase = Phase::Tracking;
        self.delay = Delay {
            us: 0.0,
            at_us: now_us,
            reached: false,
        };
        self.push_point(now_us, 0.0);
    }

    pub fn moved(&mut self, now_us: u64, delta: f64, max: f64) {
        if !delta.is_finite() || delta == 0.0 {
            return;
        }
        if self.phase != Phase::Tracking {
            let continued = self
                .settled_intent
                .filter(|_| self.direction != 0.0 && sign_of(delta) == self.direction);
            let lead = self.tuning.delay_min_us as u64;
            self.begin(now_us.saturating_sub(lead), max);
            if let Some(intent) = continued {
                self.received = intent;
            }
        }
        let now_us = now_us
            .max(self.clock_us)
            .max(self.last_event_us.unwrap_or(0));
        self.advance(now_us, max);
        self.clock_us = now_us;
        self.received = clamp_to(self.received + delta, max);
        self.direction = sign_of(delta);
        self.push_point(now_us, delta);
    }

    pub fn release(&mut self, now_us: u64, release: Release, max: f64) {
        if self.phase != Phase::Tracking {
            return;
        }
        let now_us = now_us.max(self.clock_us);
        let velocity = self.advance(now_us, max);
        self.clock_us = now_us;
        let fling = match release {
            Release::Fling => self.release_velocity(now_us).and_then(|speed| {
                if speed.abs() < self.tuning.fling.min_speed {
                    return None;
                }
                Fling::launch(
                    now_us,
                    self.position,
                    self.received,
                    speed,
                    self.tuning.fling.tau_us,
                    self.grid,
                    max,
                )
            }),
            Release::Settle => None,
        };
        match fling {
            Some(fling) => {
                let rest = self.rest_ahead(
                    fling.rest(),
                    self.position,
                    sign_of(fling.start_velocity()),
                    max,
                );
                self.follow = Follow::glide(now_us, self.position, rest, self.tuning.fling.tau_us);
                self.phase = Phase::Flinging;
            }
            None => self.settle(now_us, self.received, velocity, max),
        }
    }

    pub fn cancel(&mut self, now_us: u64, max: f64) {
        if !self.is_moving() {
            return;
        }
        let now_us = now_us.max(self.clock_us);
        let velocity = self.advance(now_us, max);
        self.clock_us = now_us;
        self.received = self.position;
        self.settle(now_us, self.position, velocity, max);
        self.settled_intent = None;
    }

    pub fn release_velocity(&self, now_us: u64) -> Option<f64> {
        let since = now_us.saturating_sub(self.tuning.fling.velocity_window_us);
        let mut first = None;
        let mut last = None;
        let mut distance = 0.0;
        let mut events = 0;
        for point in self.history().filter(|point| point.delta != 0.0) {
            if point.t_us < since || point.t_us > now_us {
                continue;
            }
            first.get_or_insert(point.t_us);
            last = Some(point.t_us);
            distance += point.delta;
            events += 1;
        }
        let span = last?.saturating_sub(first?);
        if events < 2 || span == 0 {
            return None;
        }
        Some(distance / span as f64 * MICROS_PER_SECOND)
    }

    pub fn sample(&mut self, now_us: u64, max: f64) -> Sample {
        if now_us >= self.clock_us {
            let velocity = self.advance(now_us, max);
            self.clock_us = now_us;
            let quiet = self.phase == Phase::Tracking
                && self
                    .last_event_us
                    .is_some_and(|last| now_us.saturating_sub(last) >= self.tuning.quiet_us);
            if quiet {
                self.settle(now_us, self.received, velocity, max);
            }
        }
        Sample {
            position: self.position,
            moving: self.is_moving(),
        }
    }

    pub fn rest_ahead(&self, goal: f64, floor: f64, direction: f64, max: f64) -> f64 {
        let mut rest = clamp_to(self.grid.snap(goal), max);
        if direction == 0.0 || self.grid.quantum <= 0.0 {
            return rest;
        }
        for _ in 0..AHEAD_STEPS {
            if (rest - floor) * direction >= -RANK_SLACK {
                break;
            }
            let further = clamp_to(rest + direction * self.grid.quantum, max);
            if further == rest {
                break;
            }
            rest = further;
        }
        rest
    }

    fn settle(&mut self, now_us: u64, goal: f64, velocity: f64, max: f64) {
        let direction = if velocity != 0.0 {
            sign_of(velocity)
        } else {
            self.direction
        };
        let speed = velocity.abs() / MICROS_PER_SECOND;
        let floor = if (goal - self.position) * direction >= 0.0 {
            goal
        } else {
            self.position
        };
        let rest = self.rest_ahead(goal, floor, direction, max);
        self.settled_intent = Some(goal);
        let span = (rest - self.position).abs();
        let tau_us = if speed > 0.0 && sign_of(rest - self.position) == direction {
            (span / speed).clamp(self.tuning.settle_tau_min_us, self.tuning.settle_tau_us)
        } else {
            self.tuning.settle_tau_us
        };
        self.received = rest;
        self.follow = Follow::glide(now_us, self.position, rest, tau_us);
        self.phase = Phase::Settling;
        self.settle_if_close();
    }

    fn settle_if_close(&mut self) {
        if self.phase != Phase::Tracking
            && (self.follow.target() - self.position).abs() <= self.grid.settle
        {
            let rest = self.follow.target();
            self.position = rest;
            self.received = rest;
            self.follow = Follow::resting(self.clock_us, rest);
            self.phase = Phase::Rest;
        }
    }

    fn advance(&mut self, now_us: u64, max: f64) -> f64 {
        if self.phase == Phase::Rest {
            self.position = clamp_to(self.position, max);
            return 0.0;
        }
        if self.phase == Phase::Tracking {
            let delay = self.sampling_delay_us(now_us);
            let at = now_us as f64 - delay;
            let (wanted, slope) = self.received_at(at);
            if (wanted - self.position) * self.direction > 0.0 {
                self.position = clamp_to(wanted, max);
            }
            return slope;
        }
        let state = self.follow.at(now_us);
        self.position = clamp_to(state.position, max);
        self.settle_if_close();
        if self.phase == Phase::Rest {
            0.0
        } else {
            state.velocity
        }
    }

    pub fn delay_us(&self) -> f64 {
        let longest = self
            .history_back()
            .map(|point| point.t_us)
            .collect_gaps(self.tuning.interval_memory);
        let interval = longest.unwrap_or(self.tuning.delay_max_us);
        (interval * self.tuning.delay_intervals)
            .clamp(self.tuning.delay_min_us, self.tuning.delay_max_us)
    }

    fn sampling_delay_us(&mut self, now_us: u64) -> f64 {
        let wanted = self.delay_us();
        let elapsed = now_us.saturating_sub(self.delay.at_us) as f64;
        let slew = if self.delay.reached {
            self.tuning.delay_slew
        } else {
            self.tuning.delay_ramp
        };
        let step = (wanted - self.delay.us).clamp(-slew * elapsed, slew * elapsed);
        self.delay.us += step;
        self.delay.at_us = now_us;
        if (wanted - self.delay.us).abs() <= f64::EPSILON {
            self.delay.reached = true;
        }
        self.delay.us
    }

    fn received_at(&self, at_us: f64) -> (f64, f64) {
        let mut before: Option<Point> = None;
        for point in self.history() {
            if point.t_us as f64 <= at_us {
                before = Some(point);
                continue;
            }
            return match before {
                Some(before) => {
                    let span = point.t_us.saturating_sub(before.t_us) as f64;
                    if span <= 0.0 {
                        return (point.at, 0.0);
                    }
                    let slope = (point.at - before.at) / span;
                    (
                        before.at + slope * (at_us - before.t_us as f64),
                        slope * MICROS_PER_SECOND,
                    )
                }
                None => (point.at - point.delta, 0.0),
            };
        }
        (self.received, 0.0)
    }

    fn history_back(&self) -> impl Iterator<Item = Point> + '_ {
        (0..self.len)
            .rev()
            .map(move |offset| self.points[(self.head + offset) % HISTORY])
    }

    fn history(&self) -> impl Iterator<Item = Point> + '_ {
        (0..self.len).map(move |offset| self.points[(self.head + offset) % HISTORY])
    }

    fn push_point(&mut self, now_us: u64, delta: f64) {
        let point = Point {
            t_us: now_us,
            at: self.received,
            delta,
        };
        if self.len < HISTORY {
            self.points[(self.head + self.len) % HISTORY] = point;
            self.len += 1;
        } else {
            self.points[self.head] = point;
            self.head = (self.head + 1) % HISTORY;
        }
        self.last_event_us = Some(now_us);
    }
}

trait LongestGap {
    fn collect_gaps(self, memory: usize) -> Option<f64>;
}

impl<I: Iterator<Item = u64>> LongestGap for I {
    fn collect_gaps(self, memory: usize) -> Option<f64> {
        let mut longest: Option<u64> = None;
        let mut later: Option<u64> = None;
        for (count, at) in self.enumerate() {
            if count > memory {
                break;
            }
            if let Some(later) = later {
                longest = Some(longest.unwrap_or(0).max(later.saturating_sub(at)));
            }
            later = Some(at);
        }
        longest.map(|gap| gap as f64)
    }
}
