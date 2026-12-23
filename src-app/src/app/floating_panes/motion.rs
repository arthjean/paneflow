use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{Bounds, Pixels};
use paneflow_layout::LayerId;

use crate::app::pane_motion::{PANE_ARRIVAL_FADE, PANE_ARRIVAL_SCALE, scaled_about_center};
use crate::app::pane_rearrange::{lerp_bounds, motion_progress};

const TASKBAR_TRIP: Duration = Duration::from_millis(200);
const RESTORE_SCALE: f32 = 0.96;

fn share(elapsed: Duration, whole: Duration, reduce_motion: bool) -> f32 {
    if reduce_motion {
        return 1.;
    }
    (elapsed.as_secs_f32() / whole.as_secs_f32()).clamp(0., 1.)
}

fn trip(elapsed: Duration, reduce_motion: bool) -> f32 {
    crate::ui_primitives::ease_out_cubic(share(elapsed, TASKBAR_TRIP, reduce_motion))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SeenWindow {
    pub(super) id: LayerId,
    pub(super) frame: Bounds<Pixels>,
    pub(super) minimized: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Entrance {
    Arrival,
    Restore,
}

#[derive(Clone, Copy)]
struct Departure {
    from: Bounds<Pixels>,
    started: Instant,
}

#[derive(Clone, Copy)]
struct Zoom {
    window: LayerId,
    from: f32,
    target: f32,
    started: Instant,
}

impl Zoom {
    fn value(&self, now: Instant, reduce_motion: bool) -> f32 {
        let t = motion_progress(now.saturating_duration_since(self.started), reduce_motion);
        self.from + (self.target - self.from) * t
    }
}

#[derive(Default)]
pub(super) struct WindowMotion {
    tab: Option<u64>,
    known: Vec<SeenWindow>,
    entrances: HashMap<LayerId, (Entrance, Instant)>,
    departures: HashMap<LayerId, Departure>,
    zoomed: Option<LayerId>,
    zoom: Option<Zoom>,
}

impl WindowMotion {
    pub(super) fn advance(
        &mut self,
        tab: u64,
        windows: Vec<SeenWindow>,
        zoomed: Option<LayerId>,
        now: Instant,
        reduce_motion: bool,
    ) {
        if self.tab != Some(tab) {
            *self = Self {
                tab: Some(tab),
                known: windows,
                zoomed,
                ..Self::default()
            };
            return;
        }
        for window in &windows {
            let before = self.known.iter().find(|known| known.id == window.id);
            match before.map(|known| (known.minimized, known.frame)) {
                None if !window.minimized => {
                    self.entrances.insert(window.id, (Entrance::Arrival, now));
                }
                Some((true, _)) if !window.minimized => {
                    self.departures.remove(&window.id);
                    self.entrances.insert(window.id, (Entrance::Restore, now));
                }
                Some((false, from)) if window.minimized => {
                    self.entrances.remove(&window.id);
                    self.departures
                        .insert(window.id, Departure { from, started: now });
                }
                _ => {}
            }
        }
        if zoomed != self.zoomed {
            let current = self.zoom_value(now, reduce_motion);
            self.zoom = match zoomed {
                Some(window) => Some(Zoom {
                    window,
                    from: current
                        .filter(|(shown, _)| *shown == window)
                        .map_or(0., |(_, value)| value),
                    target: 1.,
                    started: now,
                }),
                None => current.map(|(window, value)| Zoom {
                    window,
                    from: value,
                    target: 0.,
                    started: now,
                }),
            };
            self.zoomed = zoomed;
        }
        self.known = windows;
        self.settle(now, reduce_motion);
    }

    fn settle(&mut self, now: Instant, reduce_motion: bool) {
        let since = |started: Instant| now.saturating_duration_since(started);
        let known = &self.known;
        let here = |id: &LayerId| known.iter().any(|window| window.id == *id);
        self.entrances.retain(|id, (kind, started)| {
            here(id)
                && match kind {
                    Entrance::Arrival => motion_progress(since(*started), reduce_motion) < 1.,
                    Entrance::Restore => trip(since(*started), reduce_motion) < 1.,
                }
        });
        self.departures
            .retain(|id, departure| here(id) && trip(since(departure.started), reduce_motion) < 1.);
        if self
            .zoom
            .is_some_and(|zoom| motion_progress(since(zoom.started), reduce_motion) >= 1.)
        {
            self.zoom = None;
        }
    }

    pub(super) fn animating(&self) -> bool {
        !self.entrances.is_empty() || !self.departures.is_empty() || self.zoom.is_some()
    }

    pub(super) fn zoom_value(&self, now: Instant, reduce_motion: bool) -> Option<(LayerId, f32)> {
        match self.zoom {
            Some(zoom) => Some((zoom.window, zoom.value(now, reduce_motion))),
            None => self.zoomed.map(|window| (window, 1.)),
        }
    }

    pub(super) fn shown(
        &self,
        id: LayerId,
        frame: Bounds<Pixels>,
        now: Instant,
        reduce_motion: bool,
    ) -> (Bounds<Pixels>, f32) {
        let Some((kind, started)) = self.entrances.get(&id) else {
            return (frame, 1.);
        };
        let elapsed = now.saturating_duration_since(*started);
        let (from, progress, opacity) = match kind {
            Entrance::Arrival => (
                PANE_ARRIVAL_SCALE,
                motion_progress(elapsed, reduce_motion),
                share(elapsed, PANE_ARRIVAL_FADE, reduce_motion),
            ),
            Entrance::Restore => {
                let progress = trip(elapsed, reduce_motion);
                (RESTORE_SCALE, progress, progress)
            }
        };
        (
            scaled_about_center(frame, from + (1. - from) * progress),
            opacity,
        )
    }

    pub(super) fn departing(
        &self,
        id: LayerId,
        capsule: Bounds<Pixels>,
        now: Instant,
        reduce_motion: bool,
    ) -> Option<(Bounds<Pixels>, f32)> {
        let departure = self.departures.get(&id)?;
        let t = trip(
            now.saturating_duration_since(departure.started),
            reduce_motion,
        );
        Some((lerp_bounds(departure.from, capsule, t), t))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{point, px, size};

    use super::*;

    const WINDOW: LayerId = LayerId(4);

    fn frame(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(x), px(y)),
            size: size(px(width), px(height)),
        }
    }

    fn seen(minimized: bool) -> Vec<SeenWindow> {
        vec![SeenWindow {
            id: WINDOW,
            frame: frame(100., 100., 400., 300.),
            minimized,
        }]
    }

    fn after(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn a_new_window_grows_in_but_a_switched_tab_shows_its_windows_at_once() {
        let start = Instant::now();
        let rest = frame(100., 100., 400., 300.);
        let mut motion = WindowMotion::default();
        motion.advance(1, seen(false), None, start, false);
        assert!(!motion.animating());
        let mut motion = WindowMotion::default();
        motion.advance(1, Vec::new(), None, start, false);
        motion.advance(1, seen(false), None, start, false);
        assert_eq!(
            motion.shown(WINDOW, rest, start, false),
            (scaled_about_center(rest, 0.87), 0.)
        );
        assert_eq!(
            motion.shown(WINDOW, rest, after(start, 180), false),
            (rest, 1.)
        );
        motion.advance(1, seen(false), None, after(start, 200), false);
        assert!(!motion.animating());
    }

    #[test]
    fn a_minimized_window_travels_to_its_capsule_and_fades_back_in() {
        let start = Instant::now();
        let rest = frame(100., 100., 400., 300.);
        let capsule = frame(780., 552., 200., 36.);
        let mut motion = WindowMotion::default();
        motion.advance(1, seen(false), None, start, false);
        motion.advance(1, seen(true), None, start, false);
        assert_eq!(
            motion.departing(WINDOW, capsule, start, false),
            Some((rest, 0.))
        );
        motion.advance(1, seen(true), None, after(start, 200), false);
        assert_eq!(
            motion.departing(WINDOW, capsule, after(start, 200), false),
            None
        );
        motion.advance(1, seen(false), None, after(start, 300), false);
        assert_eq!(
            motion.shown(WINDOW, rest, after(start, 300), false),
            (scaled_about_center(rest, 0.96), 0.)
        );
        assert_eq!(
            motion.shown(WINDOW, rest, after(start, 500), false),
            (rest, 1.)
        );
    }

    #[test]
    fn reduce_motion_skips_every_trip() {
        let start = Instant::now();
        let mut motion = WindowMotion::default();
        motion.advance(1, seen(false), None, start, true);
        motion.advance(1, seen(true), None, start, true);
        assert!(!motion.animating());
        motion.advance(1, seen(false), Some(WINDOW), start, true);
        assert!(!motion.animating());
        assert_eq!(motion.zoom_value(start, true), Some((WINDOW, 1.)));
    }
}
