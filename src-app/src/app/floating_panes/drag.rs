use std::time::{Duration, Instant};

use gpui::{Bounds, CursorStyle, Edges, MouseDownEvent, Pixels, Point, Size};
use paneflow_layout::{Bounds as Share, LayerId};

use super::geometry::{moved, resized, same_place, share_of};

const HOLD_TRAVEL: f32 = 4.;
const SHOW_EVERY: Duration = Duration::from_nanos(1_000_000_000 / 30);
const HOLD_FOR: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Grip {
    Move,
    Resize(Edges<bool>),
}

impl Grip {
    pub(super) fn cursor(self) -> CursorStyle {
        match self {
            Self::Move => CursorStyle::ClosedHand,
            Self::Resize(edges) => resize_cursor(edges),
        }
    }
}

pub(super) fn resize_cursor(edges: Edges<bool>) -> CursorStyle {
    let across = edges.left || edges.right;
    let along = edges.top || edges.bottom;
    match (across, along) {
        (true, false) => CursorStyle::ResizeLeftRight,
        (false, _) => CursorStyle::ResizeUpDown,
        (true, true) if edges.left == edges.top => CursorStyle::ResizeUpLeftDownRight,
        (true, true) => CursorStyle::ResizeUpRightDownLeft,
    }
}

pub(super) struct WindowDrag {
    pub(super) window: LayerId,
    pub(super) grip: Grip,
    pressed: Point<Pixels>,
    start: (Share, Bounds<Pixels>),
    held_click: Option<MouseDownEvent>,
    swallowed: bool,
    placed: Option<Share>,
    shown: Option<(Share, Instant)>,
}

pub(super) struct Dropped {
    pub(super) window: LayerId,
    pub(super) place: Option<Share>,
    pub(super) click: Option<MouseDownEvent>,
    pub(super) swallowed: bool,
}

impl WindowDrag {
    pub(super) fn new(
        window: LayerId,
        grip: Grip,
        pressed: Point<Pixels>,
        start: (Share, Bounds<Pixels>),
        held_click: Option<MouseDownEvent>,
        swallowed: bool,
    ) -> Self {
        Self {
            window,
            grip,
            pressed,
            start,
            held_click,
            swallowed,
            placed: None,
            shown: None,
        }
    }

    pub(super) fn start(&self) -> Share {
        self.start.0
    }

    pub(super) fn moving(&self) -> bool {
        self.placed.is_some()
    }

    pub(super) fn follow(&mut self, pointer: Point<Pixels>, content: Size<Pixels>) -> bool {
        let by = pointer - self.pressed;
        if self.placed.is_none() {
            let needed = if self.held_click.is_some() {
                HOLD_TRAVEL
            } else {
                f32::EPSILON
            };
            if by.x.as_f32().hypot(by.y.as_f32()) < needed {
                return false;
            }
        }
        let frame = match self.grip {
            Grip::Move => moved(self.start.1, by, content),
            Grip::Resize(edges) => resized(self.start.1, edges, by, content),
        };
        self.placed = Some(share_of(frame, content));
        true
    }

    pub(super) fn placed(&self) -> Option<Share> {
        self.placed
    }

    pub(super) fn due(&mut self, now: Instant) -> Option<Share> {
        let place = self.placed?;
        let waits = self.shown.is_some_and(|(known, at)| {
            known == place || now.saturating_duration_since(at) < SHOW_EVERY
        });
        if waits {
            return None;
        }
        self.shown = Some((place, now));
        Some(place)
    }

    pub(super) fn drop(self) -> Dropped {
        Dropped {
            window: self.window,
            swallowed: self.swallowed,
            place: self.placed,
            click: self.held_click.filter(|_| self.placed.is_none()),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct HeldPlace {
    pub(super) window: LayerId,
    pub(super) place: Share,
    since: Instant,
}

impl HeldPlace {
    pub(super) fn new(window: LayerId, place: Share, now: Instant) -> Self {
        Self {
            window,
            place,
            since: now,
        }
    }

    pub(super) fn confirmed(&self, known: Share, now: Instant) -> bool {
        same_place(self.place, known) || now.saturating_duration_since(self.since) >= HOLD_FOR
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, MouseButton, point, px, size};

    use super::*;

    const CONTENT: Size<Pixels> = Size {
        width: px(1000.),
        height: px(600.),
    };

    fn drag(held_click: Option<MouseDownEvent>) -> WindowDrag {
        let frame = Bounds {
            origin: point(px(200.), px(100.)),
            size: size(px(400.), px(300.)),
        };
        WindowDrag::new(
            LayerId(3),
            Grip::Move,
            point(px(300.), px(120.)),
            (share_of(frame, CONTENT), frame),
            held_click,
            false,
        )
    }

    fn press() -> MouseDownEvent {
        MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(300.), px(120.)),
            modifiers: Modifiers::control(),
            click_count: 1,
            first_mouse: false,
        }
    }

    #[test]
    fn a_held_click_becomes_a_move_after_four_pixels_and_is_given_back_before() {
        let mut held = drag(Some(press()));
        assert!(!held.follow(point(px(303.), px(120.)), CONTENT));
        let dropped = held.drop();
        assert!(dropped.place.is_none());
        assert!(dropped.click.is_some());

        let mut held = drag(Some(press()));
        assert!(held.follow(point(px(304.), px(120.)), CONTENT));
        let dropped = held.drop();
        assert_eq!(
            dropped.place.map(|place| place.x),
            Some(0.204),
            "the window follows the pointer from its press"
        );
        assert!(dropped.click.is_none());
    }

    #[test]
    fn the_places_shown_are_spaced_and_the_drop_always_gives_the_last_one() {
        let start = Instant::now();
        let mut held = drag(None);
        assert!(held.follow(point(px(350.), px(120.)), CONTENT));
        assert!(held.due(start).is_some());
        assert!(held.follow(point(px(360.), px(120.)), CONTENT));
        assert!(held.due(start + Duration::from_millis(10)).is_none());
        assert!(held.due(start + Duration::from_millis(40)).is_some());
        assert!(held.due(start + Duration::from_millis(90)).is_none());
        assert!(held.follow(point(px(370.), px(120.)), CONTENT));
        assert_eq!(held.drop().place.map(|place| place.x), Some(0.27));

        let mut held = drag(None);
        assert!(held.follow(point(px(350.), px(120.)), CONTENT));
        assert_eq!(held.due(start), held.placed());
        assert_eq!(held.drop().place.map(|place| place.x), Some(0.25));
    }

    #[test]
    fn a_dropped_window_holds_its_place_until_the_server_agrees() {
        let now = Instant::now();
        let place = Share {
            x: 0.2,
            y: 0.1,
            width: 0.4,
            height: 0.5,
        };
        let held = HeldPlace::new(LayerId(3), place, now);
        let elsewhere = Share { x: 0.5, ..place };
        assert!(!held.confirmed(elsewhere, now));
        assert!(held.confirmed(place, now));
        assert!(held.confirmed(elsewhere, now + Duration::from_secs(1)));
    }
}
