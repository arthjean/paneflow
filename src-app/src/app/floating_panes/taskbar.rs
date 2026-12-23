use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use gpui::{Bounds, Pixels, Point, Size, point, px};
use paneflow_config::schema::TaskbarCorner;
use paneflow_layout::LayerId;

use super::geometry::corner_at;

const STIFFNESS: f32 = 31.6228;
const LONGEST_STEP: Duration = Duration::from_millis(50);
const REST_DISTANCE: f32 = 0.25;
const REST_SPEED: f32 = 10.;
const DRAG_START: f32 = 4.;
const STACK_STEP: f32 = 5.;
const STACK_DEPTH: usize = 3;
const VELOCITY_WINDOW: Duration = Duration::from_millis(100);
const VELOCITY_SAMPLES: usize = 16;
const THROW_SPEED: f32 = 300.;
const THROW_REACH: f32 = 0.15;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Spring {
    at: Point<f32>,
    speed: Point<f32>,
}

fn sprung(at: f32, speed: f32, target: f32, response: f32, step: f32) -> (f32, f32) {
    let rate = STIFFNESS / response;
    let distance = at - target;
    let drive = speed + rate * distance;
    let decay = (-rate * step).exp();
    (
        target + (distance + drive * step) * decay,
        (speed - rate * drive * step) * decay,
    )
}

impl Spring {
    fn resting(at: Point<f32>) -> Self {
        Self {
            at,
            speed: point(0., 0.),
        }
    }

    fn toward(self, target: Point<f32>, response: f32, step: f32) -> Self {
        let (x, speed_x) = sprung(self.at.x, self.speed.x, target.x, response, step);
        let (y, speed_y) = sprung(self.at.y, self.speed.y, target.y, response, step);
        let rests = (x - target.x).hypot(y - target.y) < REST_DISTANCE
            && speed_x.hypot(speed_y) < REST_SPEED;
        if rests {
            return Self::resting(target);
        }
        Self {
            at: point(x, y),
            speed: point(speed_x, speed_y),
        }
    }
}

struct Grab {
    window: LayerId,
    offset: Point<f32>,
    pressed: Point<Pixels>,
    pointer: Point<Pixels>,
    samples: VecDeque<(Instant, Point<Pixels>)>,
    moving: bool,
}

#[derive(Clone, Copy)]
struct Landing {
    leader: LayerId,
    started: Instant,
}

#[derive(Default)]
pub(super) struct Taskbar {
    springs: HashMap<LayerId, Spring>,
    content: Size<Pixels>,
    drawn_at: Option<Instant>,
    grab: Option<Grab>,
    landing: Option<Landing>,
    chosen: Option<TaskbarCorner>,
}

fn unit(at: Point<Pixels>) -> Point<f32> {
    point(at.x.as_f32(), at.y.as_f32())
}

fn velocity(samples: &VecDeque<(Instant, Point<Pixels>)>, now: Instant) -> Point<f32> {
    let recent = |at: &Instant| now.saturating_duration_since(*at) <= VELOCITY_WINDOW;
    let first = samples.iter().find(|(at, _)| recent(at));
    let last = samples.back().filter(|(at, _)| recent(at));
    let (Some((from_at, from)), Some((to_at, to))) = (first, last) else {
        return point(0., 0.);
    };
    let seconds = to_at.saturating_duration_since(*from_at).as_secs_f32();
    if seconds <= f32::EPSILON {
        return point(0., 0.);
    }
    point(
        (to.x - from.x).as_f32() / seconds,
        (to.y - from.y).as_f32() / seconds,
    )
}

impl Taskbar {
    pub(super) fn corner(&mut self, configured: TaskbarCorner) -> TaskbarCorner {
        if self.chosen == Some(configured) {
            self.chosen = None;
        }
        self.chosen.unwrap_or(configured)
    }

    pub(super) fn grabbed(&self) -> bool {
        self.grab.is_some()
    }

    pub(super) fn moving(&self) -> bool {
        self.grab.as_ref().is_some_and(|grab| grab.moving)
    }

    pub(super) fn leads(&self, window: LayerId) -> bool {
        self.grab
            .as_ref()
            .is_some_and(|grab| grab.moving && grab.window == window)
    }

    pub(super) fn grab(&mut self, window: LayerId, pointer: Point<Pixels>, origin: Point<Pixels>) {
        let at = self
            .springs
            .get(&window)
            .map_or(point(0., 0.), |spring| spring.at);
        let local = unit(pointer - origin);
        self.grab = Some(Grab {
            window,
            offset: point(local.x - at.x, local.y - at.y),
            pressed: pointer,
            pointer,
            samples: VecDeque::from([(Instant::now(), pointer)]),
            moving: false,
        });
    }

    pub(super) fn follow(&mut self, pointer: Point<Pixels>, now: Instant) -> bool {
        let Some(grab) = self.grab.as_mut() else {
            return false;
        };
        grab.pointer = pointer;
        grab.samples.push_back((now, pointer));
        while grab.samples.len() > VELOCITY_SAMPLES {
            grab.samples.pop_front();
        }
        let travelled = unit(pointer - grab.pressed);
        if !grab.moving && travelled.x.hypot(travelled.y) >= DRAG_START {
            grab.moving = true;
            self.landing = None;
        }
        grab.moving
    }

    pub(super) fn cancel(&mut self) -> bool {
        let Some(grab) = self.grab.take() else {
            return false;
        };
        if grab.moving {
            self.landing = Some(Landing {
                leader: grab.window,
                started: Instant::now(),
            });
        }
        true
    }

    pub(super) fn release(
        &mut self,
        pointer: Point<Pixels>,
        grid: Bounds<Pixels>,
        now: Instant,
    ) -> Option<TaskbarCorner> {
        let grab = self.grab.take()?;
        if !grab.moving {
            return None;
        }
        self.landing = Some(Landing {
            leader: grab.window,
            started: now,
        });
        let speed = velocity(&grab.samples, now);
        let mut at = pointer - grid.origin;
        if speed.x.hypot(speed.y) >= THROW_SPEED {
            at.x += px(speed.x * THROW_REACH);
            at.y += px(speed.y * THROW_REACH);
        }
        let corner = corner_at(at, grid.size);
        self.chosen = Some(corner);
        Some(corner)
    }

    pub(super) fn advance(
        &mut self,
        slots: &[(LayerId, Bounds<Pixels>)],
        grid: Bounds<Pixels>,
        now: Instant,
        reduce_motion: bool,
    ) -> bool {
        let step = self
            .drawn_at
            .replace(now)
            .map_or(Duration::ZERO, |last| now.saturating_duration_since(last))
            .min(LONGEST_STEP)
            .as_secs_f32();
        let resized = self.content != grid.size;
        self.content = grid.size;
        self.springs
            .retain(|id, _| slots.iter().any(|(known, _)| known == id));
        if self
            .grab
            .as_ref()
            .is_some_and(|grab| !slots.iter().any(|(id, _)| *id == grab.window))
        {
            self.grab = None;
        }
        let leader = self
            .grab
            .as_ref()
            .filter(|grab| grab.moving)
            .map(|grab| {
                let local = unit(grab.pointer - grid.origin);
                (
                    grab.window,
                    point(local.x - grab.offset.x, local.y - grab.offset.y),
                )
            })
            .or_else(|| self.landing.map(|landing| (landing.leader, point(0., 0.))));
        let ranks = ranked(slots, leader.map(|(id, _)| id));
        let mut unsettled = false;
        for (id, slot) in slots {
            let home = unit(slot.origin);
            let rank = ranks.get(id).copied().unwrap_or(0);
            let spring = self
                .springs
                .get(id)
                .copied()
                .unwrap_or_else(|| Spring::resting(home));
            let next = match (&self.grab, leader) {
                (Some(grab), Some((leader, at))) if grab.moving => {
                    if *id == leader {
                        Spring::resting(at)
                    } else {
                        let stacked = point(at.x, at.y + STACK_STEP * rank.min(STACK_DEPTH) as f32);
                        if reduce_motion {
                            Spring::resting(stacked)
                        } else {
                            spring.toward(stacked, 1.5 + 0.4 * rank.min(6) as f32, step)
                        }
                    }
                }
                _ if reduce_motion || (resized && self.landing.is_none()) => Spring::resting(home),
                _ => {
                    let waits = self.landing.is_some_and(|landing| {
                        now.saturating_duration_since(landing.started).as_secs_f32()
                            < (rank as f32 * 0.025).min(0.15)
                    });
                    if waits {
                        spring
                    } else {
                        spring.toward(home, 1., step)
                    }
                }
            };
            unsettled |= next.at != home;
            self.springs.insert(*id, next);
        }
        if !unsettled {
            self.landing = None;
        }
        unsettled
    }

    pub(super) fn origin(&self, window: LayerId) -> Option<Point<Pixels>> {
        self.springs
            .get(&window)
            .map(|spring| point(px(spring.at.x), px(spring.at.y)))
    }
}

fn ranked(slots: &[(LayerId, Bounds<Pixels>)], leader: Option<LayerId>) -> HashMap<LayerId, usize> {
    leader
        .into_iter()
        .chain(
            slots
                .iter()
                .map(|(id, _)| *id)
                .filter(|id| Some(*id) != leader),
        )
        .enumerate()
        .map(|(rank, id)| (id, rank))
        .collect()
}

#[cfg(test)]
mod tests {
    use gpui::size;

    use super::*;

    const GRID: Bounds<Pixels> = Bounds {
        origin: Point {
            x: px(100.),
            y: px(50.),
        },
        size: Size {
            width: px(1000.),
            height: px(600.),
        },
    };
    const FIRST: LayerId = LayerId(1);
    const SECOND: LayerId = LayerId(2);

    fn slots() -> Vec<(LayerId, Bounds<Pixels>)> {
        [(FIRST, 788.), (SECOND, 580.)]
            .into_iter()
            .map(|(id, x)| {
                (
                    id,
                    Bounds {
                        origin: point(px(x), px(552.)),
                        size: size(px(200.), px(36.)),
                    },
                )
            })
            .collect()
    }

    fn rested(now: Instant) -> Taskbar {
        let mut taskbar = Taskbar::default();
        assert!(!taskbar.advance(&slots(), GRID, now, false));
        taskbar
    }

    #[test]
    fn a_press_without_travel_keeps_the_corner() {
        let now = Instant::now();
        let mut taskbar = rested(now);
        let press = point(px(950.), px(620.));
        taskbar.grab(FIRST, press, GRID.origin);
        assert!(!taskbar.follow(press + point(px(2.), px(2.)), now));
        assert_eq!(taskbar.release(press, GRID, now), None);
        assert!(!taskbar.grabbed());
    }

    #[test]
    fn a_dragged_capsule_leads_the_others_and_drops_in_the_corner_it_reaches() {
        let start = Instant::now();
        let mut taskbar = rested(start);
        let press = point(px(950.), px(620.));
        taskbar.grab(FIRST, press, GRID.origin);
        let target = point(px(200.), px(120.));
        assert!(taskbar.follow(target, start));
        let mut now = start;
        for _ in 0..80 {
            now += Duration::from_millis(16);
            taskbar.advance(&slots(), GRID, now, false);
        }
        assert_eq!(
            taskbar.origin(FIRST),
            Some(point(px(38.), px(52.))),
            "the grabbed capsule stays under the pointer"
        );
        assert_eq!(
            taskbar.origin(SECOND),
            Some(point(px(38.), px(57.))),
            "the others stack behind it"
        );
        assert_eq!(
            taskbar.release(target, GRID, now),
            Some(TaskbarCorner::TopLeft)
        );
        assert_eq!(
            taskbar.corner(TaskbarCorner::BottomRight),
            TaskbarCorner::TopLeft,
            "the corner holds until the setting catches up"
        );
        assert_eq!(
            taskbar.corner(TaskbarCorner::TopLeft),
            TaskbarCorner::TopLeft
        );
        assert_eq!(
            taskbar.corner(TaskbarCorner::BottomLeft),
            TaskbarCorner::BottomLeft
        );
    }

    #[test]
    fn a_thrown_capsule_lands_where_it_was_heading() {
        let start = Instant::now();
        let mut taskbar = rested(start);
        let press = point(px(1000.), px(620.));
        taskbar.grab(FIRST, press, GRID.origin);
        let mut now = start;
        let mut at = press;
        for _ in 0..5 {
            now += Duration::from_millis(10);
            at.x -= px(50.);
            taskbar.follow(at, now);
        }
        assert_eq!(
            taskbar.release(at, GRID, now),
            Some(TaskbarCorner::BottomLeft)
        );
    }

    #[test]
    fn a_canceled_drag_returns_every_capsule_home() {
        let start = Instant::now();
        let mut taskbar = rested(start);
        taskbar.grab(FIRST, point(px(950.), px(620.)), GRID.origin);
        taskbar.follow(point(px(200.), px(120.)), start);
        taskbar.advance(&slots(), GRID, start, false);
        assert!(taskbar.cancel());
        let mut now = Instant::now();
        let mut frames = 0;
        while taskbar.advance(&slots(), GRID, now, false) {
            now += Duration::from_millis(16);
            frames += 1;
            assert!(frames < 200, "the capsules never settle");
        }
        for (id, slot) in slots() {
            assert_eq!(taskbar.origin(id), Some(slot.origin));
        }
    }
}
