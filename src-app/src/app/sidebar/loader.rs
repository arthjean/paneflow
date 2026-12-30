use std::f32::consts::{FRAC_PI_2, PI, SQRT_2, TAU};
use std::time::Duration;

use gpui::{
    AnyElement, App, Bounds, ElementId, Hsla, InteractiveElement, IntoElement, LineCap,
    ParentElement, Path, PathBuilder, Pixels, Point, RenderOnce, Styled, Window, canvas, div,
    point, px, rgb,
};
use paneflow_config::schema::{PaneFlowConfig, SidebarLoader};

use super::lane::{self, SpinnerClock};
use crate::agent_launcher::TerminalAgent;
use crate::ui_primitives::{animation_clock, reduce_motion, stroke};

const LOADER_BOX: f32 = 14.;
const LOADER_FRAME: Duration = Duration::from_millis(animation_clock::ANIMATION_STEP_MS / 3);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LoaderLook {
    pub(crate) style: SidebarLoader,
    pub(crate) tinted: bool,
}

impl LoaderLook {
    pub(crate) const DEFAULT: Self = Self {
        style: SidebarLoader::Waltz,
        tinted: false,
    };

    pub(crate) fn of(config: &PaneFlowConfig) -> Self {
        Self {
            style: config.resolved_sidebar_loader(),
            tinted: config.sidebar_loader_tint_enabled(),
        }
    }

    pub(super) fn color(self, accent: Option<u32>, neutral: Hsla) -> Hsla {
        accent
            .filter(|_| self.tinted)
            .map_or(neutral, |accent| rgb(accent).into())
    }
}

pub(super) fn shared_accent(tools: impl IntoIterator<Item = Option<TerminalAgent>>) -> Option<u32> {
    let mut tools = tools.into_iter();
    let first = tools.next()??;
    tools
        .all(|tool| tool == Some(first))
        .then(|| first.accent())
        .flatten()
}

pub(super) fn loader_height(style: SidebarLoader) -> f32 {
    match style {
        SidebarLoader::Dots => lane::WORKING_DOT_SIZE,
        SidebarLoader::Matrix => super::SIDEBAR_LANE_GLYPH_SIZE,
        _ => LOADER_BOX,
    }
}

pub(super) fn ask_for_clock(style: SidebarLoader) {
    if !reduce_motion() {
        lane::mark_spinner_drawn(match style {
            SidebarLoader::Dots | SidebarLoader::Matrix => {
                Duration::from_millis(animation_clock::ANIMATION_STEP_MS)
            }
            _ => LOADER_FRAME,
        });
    }
}

pub(super) fn render_loader(style: SidebarLoader, color: Hsla) -> AnyElement {
    let glyph = match style {
        SidebarLoader::Dots => lane::render_working_dots(color),
        SidebarLoader::Matrix => lane::render_comet_trail_loader(color),
        _ => {
            let elapsed = if reduce_motion() {
                resting_pose(style)
            } else {
                ask_for_clock(style);
                animation_clock::animation_epoch().elapsed()
            };
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    for mark in marks(style, elapsed) {
                        if let Some(path) = mark.path(bounds) {
                            window.paint_path(path, color.opacity(mark.alpha));
                        }
                    }
                },
            )
            .size(px(LOADER_BOX))
            .into_any_element()
        }
    };
    div()
        .flex_none()
        .debug_selector(move || format!("sidebar-loader-{}", style.wire_str()))
        .child(glyph)
        .into_any_element()
}

#[derive(IntoElement)]
pub(crate) struct LoaderPreview {
    id: ElementId,
    style: SidebarLoader,
    color: Hsla,
}

impl LoaderPreview {
    pub(crate) fn new(id: impl Into<ElementId>, style: SidebarLoader, color: Hsla) -> Self {
        Self {
            id: id.into(),
            style,
            color,
        }
    }
}

impl RenderOnce for LoaderPreview {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let clock = window.use_keyed_state(self.id, cx, |_, _| SpinnerClock::default());
        let (glyph, step) = lane::spinner_step_of(|| render_loader(self.style, self.color));
        clock.update(cx, |clock, cx| clock.follow_spinner(step, cx));
        div()
            .flex_none()
            .w(px(16.))
            .h(px(LOADER_BOX))
            .flex()
            .items_center()
            .justify_center()
            .child(glyph)
    }
}

type Spot = (f32, f32);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Figure {
    Dot { center: Spot, radius: f32 },
    Rung { from: Spot, to: Spot, width: f32 },
    Arc { start: f32, end: f32, width: f32 },
    Segment { start: f32, end: f32, width: f32 },
    Track { width: f32 },
    Neck([Spot; 8]),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Mark {
    figure: Figure,
    alpha: f32,
}

fn dot(center: Spot, radius: f32, alpha: f32) -> Mark {
    Mark {
        figure: Figure::Dot { center, radius },
        alpha,
    }
}

const RING_RADIUS: f32 = 5.2;
const TRACK_SEGMENTS: usize = 48;

impl Mark {
    fn path(self, bounds: Bounds<Pixels>) -> Option<Path> {
        let scale = bounds.size.width.as_f32() / LOADER_BOX;
        let center = bounds.center();
        let at = |(x, y): Spot| point(center.x + px(x * scale), center.y + px(y * scale));
        let stroked =
            |width: f32| stroke::stroke_with(stroke::round_stroke_options(px(width * scale)));
        let builder = match self.figure {
            Figure::Dot { center, radius } => {
                let mut builder = PathBuilder::fill();
                trace_disc(&mut builder, at(center), radius * scale);
                builder
            }
            Figure::Rung { from, to, width } => {
                let mut builder = stroked(width);
                builder.move_to(at(from));
                builder.line_to(at(to));
                builder
            }
            Figure::Arc { start, end, width } | Figure::Segment { start, end, width } => {
                let mut options = stroke::round_stroke_options(px(width * scale));
                if matches!(self.figure, Figure::Segment { .. }) {
                    options.line_cap = LineCap::Butt;
                }
                let mut builder = stroke::stroke_with(options);
                let radii = point(px(RING_RADIUS * scale), px(RING_RADIUS * scale));
                let on = |angle: f32| at(on_circle(RING_RADIUS, angle));
                let middle = f32::midpoint(start, end);
                builder.move_to(on(start));
                builder.arc_to(radii, px(0.), false, true, on(middle));
                builder.arc_to(radii, px(0.), false, true, on(end));
                builder
            }
            Figure::Track { width } => {
                let mut builder = stroked(width);
                builder.move_to(at(on_infinity(0.)));
                for step in 1..TRACK_SEGMENTS {
                    builder.line_to(at(on_infinity(step as f32 / TRACK_SEGMENTS as f32 * TAU)));
                }
                builder.close();
                builder
            }
            Figure::Neck([a, ha, hb, b, c, hc, hd, d]) => {
                let mut builder = PathBuilder::fill();
                builder.move_to(at(a));
                builder.cubic_bezier_to(at(b), at(ha), at(hb));
                builder.line_to(at(c));
                builder.cubic_bezier_to(at(d), at(hc), at(hd));
                builder.close();
                builder
            }
        };
        builder.build().ok()
    }
}

fn trace_disc(builder: &mut PathBuilder, center: Point<Pixels>, radius: f32) {
    let radii = point(px(radius), px(radius));
    let left = point(center.x - px(radius), center.y);
    let right = point(center.x + px(radius), center.y);
    builder.move_to(left);
    builder.arc_to(radii, px(0.), false, true, right);
    builder.arc_to(radii, px(0.), false, true, left);
    builder.close();
}

fn on_circle(radius: f32, angle: f32) -> Spot {
    (radius * angle.cos(), radius * angle.sin())
}

fn on_infinity(angle: f32) -> Spot {
    let (sin, cos) = angle.sin_cos();
    let spread = 1. + sin * sin;
    (6.3 * cos / spread, 9. * sin * cos / spread)
}

fn period(style: SidebarLoader) -> Duration {
    Duration::from_millis(match style {
        SidebarLoader::Infinity => 1_900,
        SidebarLoader::Wave
        | SidebarLoader::Elastic
        | SidebarLoader::Waltz
        | SidebarLoader::Rain
        | SidebarLoader::Pulse
        | SidebarLoader::Cube => 1_500,
        SidebarLoader::Helix => 2_200,
        SidebarLoader::Droplet => 3_200,
        SidebarLoader::Globe => 5_200,
        SidebarLoader::Saturn => 1_300,
        SidebarLoader::Tornado => 1_600,
        SidebarLoader::Parade => 720,
        SidebarLoader::Halo => 1_200,
        SidebarLoader::Crown => 1_300,
        SidebarLoader::Dots => 1_200,
        SidebarLoader::Matrix => 720,
    })
}

fn resting_pose(style: SidebarLoader) -> Duration {
    period(style).mul_f32(match style {
        SidebarLoader::Wave => 0.5,
        SidebarLoader::Elastic => 0.36,
        SidebarLoader::Droplet => 0.3,
        SidebarLoader::Waltz => 0.08,
        SidebarLoader::Pulse => 0.42,
        SidebarLoader::Cube | SidebarLoader::Parade => 0.,
        _ => 0.62,
    })
}

fn phase(style: SidebarLoader, elapsed: Duration) -> f32 {
    let period = period(style).as_nanos();
    ((elapsed.as_nanos() % period) as f64 / period as f64) as f32
}

fn segment(value: f32, from: f32, to: f32) -> f32 {
    ((value - from) / (to - from)).clamp(0., 1.)
}

fn ease_in_out_cubic(x: f32) -> f32 {
    if x < 0.5 {
        4. * x.powi(3)
    } else {
        1. - (2. - 2. * x).powi(3) / 2.
    }
}

fn ease_out_overshoot(x: f32) -> f32 {
    1. + 2.4 * (x - 1.).powi(3) + 1.4 * (x - 1.).powi(2)
}

fn marks(style: SidebarLoader, elapsed: Duration) -> Vec<Mark> {
    let phase = phase(style, elapsed);
    match style {
        SidebarLoader::Infinity => infinity(phase),
        SidebarLoader::Wave => wave(phase),
        SidebarLoader::Elastic => elastic(phase),
        SidebarLoader::Helix => helix(phase),
        SidebarLoader::Waltz => waltz(phase),
        SidebarLoader::Droplet => droplet(phase),
        SidebarLoader::Rain => rain(phase),
        SidebarLoader::Pulse => pulse(phase),
        SidebarLoader::Cube => cube(phase),
        SidebarLoader::Globe => globe(phase),
        SidebarLoader::Saturn => saturn(phase),
        SidebarLoader::Tornado => tornado(phase),
        SidebarLoader::Parade => parade(phase),
        SidebarLoader::Halo => halo(phase),
        SidebarLoader::Crown => crown(phase),
        SidebarLoader::Dots | SidebarLoader::Matrix => Vec::new(),
    }
}

fn infinity(phase: f32) -> Vec<Mark> {
    const TAIL: usize = 16;
    const TAIL_SHARE: f32 = 0.3;
    let track = Mark {
        figure: Figure::Track { width: 0.8 },
        alpha: 0.16,
    };
    let tail = (0..TAIL).rev().map(|behind| {
        let lag = behind as f32 / TAIL as f32;
        let strength = 1. - lag;
        dot(
            on_infinity((phase - lag * TAIL_SHARE) * TAU),
            0.45 + 1.1 * strength,
            1. - (1. - strength * strength).powf(1.7),
        )
    });
    std::iter::once(track).chain(tail).collect()
}

fn wave(phase: f32) -> Vec<Mark> {
    (0..9)
        .map(|cell| {
            let (row, col) = ((cell / 3) as f32, (cell % 3) as f32);
            let local = (phase - (row + col) * 0.11).rem_euclid(1.);
            let swell = (local * TAU).sin().max(0.).powf(1.4);
            dot(
                ((col - 1.) * 4.5, (row - 1.) * 4.5),
                0.95 + 1.1 * swell,
                0.28 + 0.72 * swell,
            )
        })
        .collect()
}

fn elastic(phase: f32) -> Vec<Mark> {
    const REACH: f32 = TAU * 0.7;
    let turn = phase * TAU * 0.3 - FRAC_PI_2;
    let head = ease_in_out_cubic(segment(phase, 0., 0.55)) * REACH;
    let tail = ease_in_out_cubic(segment(phase, 0.42, 1.)) * REACH;
    let arc = |start, end, alpha| Mark {
        figure: Figure::Arc {
            start,
            end,
            width: 2.,
        },
        alpha,
    };
    vec![
        arc(0., PI, 0.14),
        arc(PI, TAU, 0.14),
        arc(turn + tail, turn + head + 0.35, 1.),
    ]
}

fn helix(phase: f32) -> Vec<Mark> {
    (0..5)
        .flat_map(|column| {
            let (sin, depth) = (phase * TAU + column as f32 * 0.78).sin_cos();
            let (x, y) = ((column as f32 - 2.) * 3., sin * 4.7);
            let rung = (y.abs() > 0.05).then_some(Mark {
                figure: Figure::Rung {
                    from: (x, -y),
                    to: (x, y),
                    width: 0.6,
                },
                alpha: 0.2,
            });
            rung.into_iter().chain([
                dot((x, y), 1.05 + 0.42 * depth, 0.64 + 0.36 * depth),
                dot((x, -y), 1.05 - 0.42 * depth, 0.64 - 0.36 * depth),
            ])
        })
        .collect()
}

fn waltz(phase: f32) -> Vec<Mark> {
    let dancer = |offset: f32| {
        let turn = (phase + offset) * TAU;
        let (sin, cos) = (turn + 0.35 * (2. * turn).sin()).sin_cos();
        (
            sin,
            dot((4.3 * cos, 1.5 * sin), 2.35 + 0.75 * sin, 0.66 + 0.34 * sin),
        )
    };
    let (near, far) = (dancer(0.), dancer(0.5));
    if near.0 < far.0 {
        vec![near.1, far.1]
    } else {
        vec![far.1, near.1]
    }
}

fn droplet(phase: f32) -> Vec<Mark> {
    let half = (phase * 2.).floor();
    let local = phase * 2. - half;
    let split = if local < 0.5 {
        ease_out_overshoot(segment(local, 0.02, 0.42))
    } else {
        1. - ease_in_out_cubic(segment(local, 0.6, 0.94))
    };
    let reach = split.max(0.) * 4.1;
    let angle = (half + ease_in_out_cubic(segment(local, 0.25, 0.8))) * FRAC_PI_2 - 0.6;
    let radius = 3.7 + (2.45 - 3.7) * split.clamp(0., 1.);
    let (x, y) = on_circle(reach, angle);
    let mut drops = vec![dot((x, y), radius, 1.), dot((-x, -y), radius, 1.)];
    let pull = 0.5 * ((7.4 - 2. * reach) / 3.6).clamp(0., 1.);
    drops.extend(neck((-x, -y), (x, y), radius, pull).map(|points| Mark {
        figure: Figure::Neck(points),
        alpha: 1.,
    }));
    drops
}

fn rain(phase: f32) -> Vec<Mark> {
    const COLUMN_STARTS: [f32; 4] = [0., 0.55, 0.22, 0.78];
    COLUMN_STARTS
        .into_iter()
        .zip(0u8..)
        .flat_map(|(start, col)| {
            let front = (phase + start).fract() * 7.6 - 0.6;
            (0u8..4).map(move |row| {
                let behind = front - f32::from(row);
                let glow = if behind < 0. {
                    (1. + behind / 0.6).max(0.)
                } else {
                    (1. - behind / 3.4).max(0.).powf(1.6)
                };
                dot(
                    ((f32::from(col) - 1.5) * 3.6, (f32::from(row) - 1.5) * 3.6),
                    0.85 + 0.6 * glow,
                    0.16 + 0.84 * glow,
                )
            })
        })
        .collect()
}

fn pulse(phase: f32) -> Vec<Mark> {
    (-2i8..=2)
        .flat_map(|row| (-2i8..=2).map(move |col| (row, col)))
        .filter(|(row, col)| row.abs() + col.abs() <= 2)
        .map(|(row, col)| {
            let distance = f32::from(row.abs() + col.abs());
            let beat = ((phase - distance * 0.13) * TAU).sin().max(0.).powf(1.3);
            dot(
                (f32::from(col) * 2.95, f32::from(row) * 2.95),
                0.85 + 0.6 * beat,
                0.2 + 0.8 * beat,
            )
        })
        .collect()
}

fn cube(phase: f32) -> Vec<Mark> {
    const HALF: f32 = 3.3;
    const TILT: f32 = 0.6;
    let turn = ease_in_out_cubic(segment(phase, 0.05, 0.9)) * FRAC_PI_2 + 0.35;
    let corner = |side: f32, quarter: u8| {
        let (across, depth) = (turn + f32::from(quarter) * FRAC_PI_2).sin_cos();
        let y = side * TILT.cos() + depth * SQRT_2 * TILT.sin() * 0.8;
        ((across * SQRT_2 * HALF, y * HALF), depth)
    };
    let edge = |(from, near): (Spot, f32), (to, far): (Spot, f32)| Mark {
        figure: Figure::Rung {
            from,
            to,
            width: 0.7,
        },
        alpha: 0.2 + 0.065 * (near + far + 1.),
    };
    let edges = (0..4).flat_map(|quarter| {
        [
            edge(corner(-1., quarter), corner(-1., quarter + 1)),
            edge(corner(1., quarter), corner(1., quarter + 1)),
            edge(corner(-1., quarter), corner(1., quarter)),
        ]
    });
    let corners = (0..4).flat_map(|quarter| {
        [-1., 1.].map(|side| {
            let (spot, depth) = corner(side, quarter);
            dot(spot, 1.2 + 0.42 * depth, 0.66 + 0.34 * depth)
        })
    });
    edges.chain(corners).collect()
}

fn globe(phase: f32) -> Vec<Mark> {
    const PARALLELS: [(f32, u8); 4] = [(-1.05, 4), (-0.4, 7), (0.4, 7), (1.05, 4)];
    let (tilt_sin, tilt_cos) = 0.35f32.sin_cos();
    PARALLELS
        .into_iter()
        .flat_map(|(latitude, count)| {
            (0..count).map(move |index| {
                let turn = (phase + f32::from(index) / f32::from(count)) * TAU + latitude;
                let (across, toward) = turn.sin_cos();
                let (height, girth) = latitude.sin_cos();
                let depth = height * tilt_sin + girth * toward * tilt_cos;
                let near = f32::midpoint(depth, 1.).clamp(0., 1.);
                dot(
                    (
                        girth * across * 5.9,
                        (height * tilt_cos - girth * toward * tilt_sin) * 5.9,
                    ),
                    0.5 + 0.7 * near,
                    0.1 + 0.9 * near * near,
                )
            })
        })
        .collect()
}

fn saturn(phase: f32) -> Vec<Mark> {
    const MOONS: u8 = 9;
    let (tilt_sin, tilt_cos) = (-0.42f32).sin_cos();
    let (behind, ahead): (Vec<_>, Vec<_>) = (0..MOONS)
        .map(|moon| {
            let turn = (f32::from(moon) + phase * 2.) / f32::from(MOONS) * TAU;
            let (depth, across) = turn.sin_cos();
            let (x, y) = (6.1 * across, 2.1 * depth);
            let spot = (x * tilt_cos - y * tilt_sin, x * tilt_sin + y * tilt_cos);
            (depth, dot(spot, 0.95 + 0.3 * depth, 0.6 + 0.4 * depth))
        })
        .partition(|(depth, _)| *depth < 0.);
    let moons = |side: Vec<(f32, Mark)>| side.into_iter().map(|(_, moon)| moon);
    moons(behind)
        .chain([dot((0., 0.), 2.7, 0.42)])
        .chain(moons(ahead))
        .collect()
}

fn tornado(phase: f32) -> Vec<Mark> {
    (0u8..5)
        .flat_map(|level| {
            let level = f32::from(level);
            [0., 0.5].map(|offset| {
                let (depth, across) = ((phase + offset) * TAU + level * 0.75).sin_cos();
                dot(
                    (
                        across * (5.6 - level * 1.15),
                        (level - 2.) * 2.55 + depth * 0.55,
                    ),
                    1.02 + 0.36 * depth,
                    0.6 + 0.4 * depth,
                )
            })
        })
        .collect()
}

fn parade(phase: f32) -> Vec<Mark> {
    let step = ease_in_out_cubic(phase);
    (-3i8..3)
        .filter_map(|place| {
            let x = (f32::from(place) + step) * 3.9;
            let near = (1. - x.abs() / 7.4).max(0.);
            let size = near * near * (3. - 2. * near);
            (size > 0.001).then(|| dot((x, 0.), 2.35 * size, 0.25 + 0.75 * size))
        })
        .collect()
}

fn halo(phase: f32) -> Vec<Mark> {
    const SEGMENTS: u8 = 24;
    const SWEEP: f32 = 0.82 * TAU;
    const OVERLAP: f32 = 0.012;
    let head = phase * TAU;
    let share = |segment: u8| f32::from(segment) / f32::from(SEGMENTS);
    (0..SEGMENTS)
        .map(|segment| Mark {
            figure: Figure::Segment {
                start: head - SWEEP * (1. - share(segment)),
                end: head - SWEEP * (1. - share(segment + 1)) + OVERLAP,
                width: 2.,
            },
            alpha: share(segment + 1).powf(1.7),
        })
        .chain([dot(on_circle(RING_RADIUS, head), 1., 1.)])
        .collect()
}

fn crown(phase: f32) -> Vec<Mark> {
    const JEWELS: u8 = 10;
    const RISE: f32 = 0.08;
    (0..JEWELS)
        .map(|jewel| {
            let place = f32::from(jewel) / f32::from(JEWELS);
            let since_lit = (phase - place).rem_euclid(1.);
            let glow = if since_lit < RISE {
                since_lit / RISE
            } else {
                (1. - (since_lit - RISE) / (1. - RISE)).powi(2)
            };
            dot(
                on_circle(5.4, place * TAU - FRAC_PI_2),
                0.85 + 0.6 * glow,
                0.15 + 0.85 * glow,
            )
        })
        .collect()
}

fn neck(from: Spot, to: Spot, radius: f32, pull: f32) -> Option<[Spot; 8]> {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let distance = dx.hypot(dy);
    if distance < 0.05 || pull <= 0. {
        return None;
    }
    let overlap = if distance < 2. * radius {
        (distance / (2. * radius)).acos()
    } else {
        0.
    };
    let axis = dy.atan2(dx);
    let spread = overlap + (FRAC_PI_2 - overlap) * pull;
    let away = |(x, y): Spot, angle: f32, length: f32| {
        (x + angle.cos() * length, y + angle.sin() * length)
    };
    let from_top = away(from, axis + spread, radius);
    let from_bottom = away(from, axis - spread, radius);
    let to_top = away(to, axis + PI - spread, radius);
    let to_bottom = away(to, axis - PI + spread, radius);
    let gap = (from_top.0 - to_top.0).hypot(from_top.1 - to_top.1);
    let handle = radius * (pull * 2.4).min(gap / (2. * radius)) * (distance / radius).min(1.);
    Some([
        from_top,
        away(from_top, axis + spread - FRAC_PI_2, handle),
        away(to_top, axis + PI - spread + FRAC_PI_2, handle),
        to_top,
        to_bottom,
        away(to_bottom, axis - PI + spread - FRAC_PI_2, handle),
        away(from_bottom, axis - spread + FRAC_PI_2, handle),
        from_bottom,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRAWN: [SidebarLoader; 15] = [
        SidebarLoader::Infinity,
        SidebarLoader::Wave,
        SidebarLoader::Elastic,
        SidebarLoader::Helix,
        SidebarLoader::Waltz,
        SidebarLoader::Droplet,
        SidebarLoader::Rain,
        SidebarLoader::Pulse,
        SidebarLoader::Cube,
        SidebarLoader::Globe,
        SidebarLoader::Saturn,
        SidebarLoader::Tornado,
        SidebarLoader::Parade,
        SidebarLoader::Halo,
        SidebarLoader::Crown,
    ];

    #[test]
    fn a_fresh_config_draws_the_waltz_loader_in_the_neutral_ink() {
        let look = LoaderLook::of(&PaneFlowConfig::default());
        assert_eq!(look, LoaderLook::DEFAULT);
        assert_eq!(look, LoaderLook::default());
        assert_eq!(look.color(Some(0xd97757), gpui::white()), gpui::white());
    }

    #[test]
    fn a_tinted_loader_takes_the_accent_and_stays_neutral_without_one() {
        let look = LoaderLook {
            tinted: true,
            ..LoaderLook::DEFAULT
        };
        assert_eq!(
            look.color(Some(0xd97757), gpui::white()),
            Hsla::from(rgb(0xd97757))
        );
        assert_eq!(look.color(None, gpui::white()), gpui::white());
    }

    #[test]
    fn only_agents_of_one_runtime_share_an_accent() {
        let claude = Some(TerminalAgent::ClaudeCode);
        let accent = TerminalAgent::ClaudeCode.accent();
        assert!(accent.is_some());
        assert_eq!(shared_accent([claude]), accent);
        assert_eq!(shared_accent([claude, claude]), accent);
        assert_eq!(shared_accent([claude, None]), None);
        assert_eq!(shared_accent([None, claude]), None);
        assert_eq!(shared_accent([]), None);
    }

    #[test]
    fn every_frame_of_every_loader_paints_finite_shapes_within_a_pixel_of_its_box() {
        let bounds = Bounds::new(
            point(px(0.), px(0.)),
            gpui::size(px(LOADER_BOX), px(LOADER_BOX)),
        );
        let limit = LOADER_BOX / 2. + 1.;
        for style in DRAWN {
            for step in 0..400 {
                let elapsed = period(style).mul_f32(step as f32 / 400.);
                let drawn = marks(style, elapsed);
                assert!(!drawn.is_empty(), "{style:?} draws nothing at {elapsed:?}");
                for mark in drawn {
                    assert!(
                        (0. ..=1.).contains(&mark.alpha),
                        "{style:?} at {elapsed:?}: {mark:?}"
                    );
                    if let Figure::Dot {
                        center: (x, y),
                        radius,
                    } = mark.figure
                    {
                        assert!(
                            radius > 0. && x.abs() + radius <= limit && y.abs() + radius <= limit,
                            "{style:?} at {elapsed:?}: {mark:?}"
                        );
                    }
                    assert!(
                        mark.path(bounds).is_some(),
                        "{style:?} at {elapsed:?}: {mark:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn every_loader_closes_its_loop_without_a_jump() {
        let spots = |style, elapsed| -> Vec<Spot> {
            marks(style, elapsed)
                .into_iter()
                .filter_map(|mark| match mark.figure {
                    Figure::Dot { center, .. } => Some(center),
                    Figure::Arc { end, .. } => Some(on_circle(RING_RADIUS, end)),
                    _ => None,
                })
                .collect()
        };
        for style in DRAWN {
            let first = spots(style, period(style));
            for last in spots(style, period(style) - Duration::from_micros(200)) {
                assert!(
                    first
                        .iter()
                        .any(|spot| (last.0 - spot.0).hypot(last.1 - spot.1) < 0.05),
                    "{style:?}: {last:?} jumps away from {first:?}"
                );
            }
        }
    }
}
