use std::time::{Duration, Instant};

use gpui::{Pixels, Point, point, px};

use super::CellGeometry;

const RESPONSE: Duration = Duration::from_millis(100);
const TEMPORARY_HIDE: Duration = Duration::from_millis(100);
const REST_DISTANCE: f64 = 0.001;
const REST_SPEED: f64 = 0.001;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Grid {
    origin: Point<Pixels>,
    cell_width: Pixels,
    line_height: Pixels,
    scale: f32,
}

impl From<&CellGeometry> for Grid {
    fn from(geom: &CellGeometry) -> Self {
        Self {
            origin: geom.origin,
            cell_width: geom.cell_width,
            line_height: geom.line_height,
            scale: geom.scale_factor,
        }
    }
}

#[derive(Default)]
pub(super) struct Motion {
    cursor: Option<CursorMotion>,
    hidden_since: Option<Instant>,
}

struct CursorMotion {
    grid: Grid,
    x: Spring,
    y: Spring,
}

impl Motion {
    pub(super) fn shift(
        &mut self,
        target: Option<Point<Pixels>>,
        grid: Grid,
        enabled: bool,
        now: Instant,
    ) -> (Point<Pixels>, bool) {
        let Some(target) = target else {
            self.hidden_since.get_or_insert(now);
            if !enabled {
                self.cursor = None;
            }
            return (Point::default(), false);
        };
        let hidden_too_long = self
            .hidden_since
            .take()
            .is_some_and(|hidden| now.duration_since(hidden) > TEMPORARY_HIDE);
        let x = f64::from(target.x.as_f32());
        let y = f64::from(target.y.as_f32());
        if !enabled
            || hidden_too_long
            || self
                .cursor
                .as_ref()
                .is_some_and(|cursor| cursor.grid != grid)
        {
            self.cursor = None;
        }
        let cursor = self.cursor.get_or_insert_with(|| CursorMotion {
            grid,
            x: Spring::at_rest(x, now),
            y: Spring::at_rest(y, now),
        });

        let (x, x_moving) = cursor.x.offset_to(x, now);
        let (y, y_moving) = cursor.y.offset_to(y, now);
        (point(px(x as f32), px(y as f32)), x_moving || y_moving)
    }
}

struct Spring {
    target: f64,
    displacement: f64,
    velocity: f64,
    started: Instant,
}

impl Spring {
    fn at_rest(target: f64, now: Instant) -> Self {
        Self {
            target,
            displacement: 0.0,
            velocity: 0.0,
            started: now,
        }
    }

    fn sample(&self, now: Instant) -> (f64, f64) {
        let t = now.duration_since(self.started).as_secs_f64();
        let rate = std::f64::consts::TAU / RESPONSE.as_secs_f64();
        let slope = self.velocity + rate * self.displacement;
        let envelope = (-rate * t).exp();
        let offset = self.displacement + slope * t;
        (offset * envelope, (slope - rate * offset) * envelope)
    }

    fn offset_to(&mut self, target: f64, now: Instant) -> (f64, bool) {
        let (mut displacement, mut velocity) = self.sample(now);
        if displacement.abs() < REST_DISTANCE && velocity.abs() < REST_SPEED {
            displacement = 0.0;
            velocity = 0.0;
        }
        if target != self.target {
            displacement += self.target - target;
            *self = Self {
                target,
                displacement,
                velocity,
                started: now,
            };
        }
        (displacement, displacement != 0.0 || velocity != 0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid() -> Grid {
        Grid {
            origin: point(px(0.), px(0.)),
            cell_width: px(12.),
            line_height: px(24.),
            scale: 1.0,
        }
    }

    #[test]
    fn cursor_spring_preserves_position_and_velocity_when_retargeted() {
        let start = Instant::now();
        let mut spring = Spring::at_rest(0., start);
        assert_eq!(spring.offset_to(12., start), (-12., true));
        let midway = start + RESPONSE / 2;
        let (offset, speed) = spring.sample(midway);
        assert!(speed > 0.);
        assert_eq!(spring.offset_to(24., midway).0 + 24., offset + 12.);
        assert!((spring.sample(midway).1 - speed).abs() < 1e-10);
        assert_eq!(
            spring.offset_to(24., midway + Duration::from_secs(2)),
            (0., false)
        );
    }

    #[test]
    fn a_brief_program_hide_keeps_the_cursor_origin_but_a_long_hide_snaps() {
        let start = Instant::now();
        let mut motion = Motion::default();
        let first = point(px(0.), px(0.));
        let next = point(px(120.), px(24.));
        assert_eq!(
            motion.shift(Some(first), grid(), true, start).0,
            Point::default()
        );
        motion.shift(None, grid(), true, start);
        assert_eq!(
            motion
                .shift(Some(next), grid(), true, start + TEMPORARY_HIDE)
                .0,
            first - next,
        );
        let hidden_at = start + TEMPORARY_HIDE;
        motion.shift(None, grid(), true, hidden_at);
        assert_eq!(
            motion
                .shift(Some(first), grid(), true, hidden_at + TEMPORARY_HIDE * 2)
                .0,
            Point::default(),
        );
    }
}
