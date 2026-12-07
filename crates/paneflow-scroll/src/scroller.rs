use crate::motion::{Grid, Sample};
use crate::notch::NotchGlide;
use crate::policy::{Behavior, FlingSource, InputKind, Platform, Situation, behavior};
use crate::precise::{PreciseTracker, Release};
use crate::trace::Phase;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollInput {
    pub t_us: u64,
    pub distance: f64,
    pub kind: InputKind,
    pub phase: Phase,
    pub program_reads_wheel: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Active {
    Glide,
    Tracker,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Scroller {
    grid: Grid,
    platform: Platform,
    reduce_motion: bool,
    glide: NotchGlide,
    tracker: PreciseTracker,
    active: Active,
}

impl Scroller {
    pub fn new(grid: Grid, platform: Platform, position: f64) -> Self {
        Self {
            grid,
            platform,
            reduce_motion: false,
            glide: NotchGlide::new(grid, position),
            tracker: PreciseTracker::new(grid, position),
            active: Active::Glide,
        }
    }

    pub fn with_models(
        grid: Grid,
        platform: Platform,
        glide: NotchGlide,
        tracker: PreciseTracker,
    ) -> Self {
        Self {
            grid,
            platform,
            reduce_motion: false,
            glide,
            tracker,
            active: Active::Glide,
        }
    }

    pub fn grid(&self) -> Grid {
        self.grid
    }

    pub fn platform(&self) -> Platform {
        self.platform
    }

    pub fn reduce_motion(&self) -> bool {
        self.reduce_motion
    }

    pub fn position(&self) -> f64 {
        match self.active {
            Active::Glide => self.glide.position(),
            Active::Tracker => self.tracker.position(),
        }
    }

    pub fn target(&self) -> f64 {
        match self.active {
            Active::Glide => self.glide.target(),
            Active::Tracker => self.tracker.received(),
        }
    }

    pub fn is_moving(&self) -> bool {
        match self.active {
            Active::Glide => self.glide.is_moving(),
            Active::Tracker => self.tracker.is_moving(),
        }
    }

    pub fn behavior_for(&self, kind: InputKind, program_reads_wheel: bool) -> Behavior {
        behavior(Situation {
            platform: self.platform,
            kind,
            reduce_motion: self.reduce_motion,
            program_reads_wheel,
        })
    }

    pub fn set_reduce_motion(&mut self, reduce_motion: bool, max: f64) {
        self.reduce_motion = reduce_motion;
        if reduce_motion {
            self.land(max);
        }
    }

    pub fn place(&mut self, position: f64) {
        self.glide.place(position);
        self.tracker.place(position);
    }

    pub fn land(&mut self, max: f64) {
        match self.active {
            Active::Glide => self.glide.land(max),
            Active::Tracker => self.tracker.land(max),
        }
    }

    pub fn cancel(&mut self, now_us: u64, max: f64) {
        match self.active {
            Active::Glide => self.glide.land(max),
            Active::Tracker => self.tracker.cancel(now_us, max),
        }
    }

    pub fn input(&mut self, input: ScrollInput, max: f64) -> Behavior {
        let behavior = self.behavior_for(input.kind, input.program_reads_wheel);
        match behavior {
            Behavior::ForwardToProgram => {}
            Behavior::Instant | Behavior::Direct => {
                self.hand_to(Active::Glide);
                self.glide.notch(input.t_us, input.distance, max);
                self.glide.land(max);
            }
            Behavior::Glide => {
                self.hand_to(Active::Glide);
                self.glide.notch(input.t_us, input.distance, max);
            }
            Behavior::Resample(fling) => {
                self.hand_to(Active::Tracker);
                self.track(input, fling, max);
            }
        }
        behavior
    }

    pub fn glide_to(&mut self, now_us: u64, destination: f64, max: f64) {
        self.hand_to(Active::Glide);
        self.glide.head_for(now_us, destination, max);
        if self.reduce_motion {
            self.glide.land(max);
        }
    }

    pub fn sample(&mut self, now_us: u64, max: f64) -> Sample {
        match self.active {
            Active::Glide => self.glide.sample(now_us, max),
            Active::Tracker => self.tracker.sample(now_us, max),
        }
    }

    fn track(&mut self, input: ScrollInput, fling: FlingSource, max: f64) {
        match input.phase {
            Phase::Started => {
                self.tracker.begin(input.t_us, max);
                self.tracker.moved(input.t_us, input.distance, max);
            }
            Phase::Moved => self.tracker.moved(input.t_us, input.distance, max),
            Phase::Ended | Phase::Cancelled => {
                self.tracker.moved(input.t_us, input.distance, max);
                let release = match (input.phase, fling) {
                    (Phase::Ended, FlingSource::Paneflow) => Release::Fling,
                    _ => Release::Settle,
                };
                self.tracker.release(input.t_us, release, max);
            }
        }
    }

    fn hand_to(&mut self, active: Active) {
        if self.active == active {
            return;
        }
        let position = self.position();
        match active {
            Active::Glide => self.glide.place(position),
            Active::Tracker => self.tracker.place(position),
        }
        self.active = active;
    }
}
