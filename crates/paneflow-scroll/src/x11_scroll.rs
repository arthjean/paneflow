use crate::trace::{DeltaKind, Phase};
use crate::wayland_axis::{AxisEvent, PIXEL_FACTOR};

pub const SCROLL_METHODS_AVAILABLE: &str = "libinput Scroll Methods Available";
pub const SCROLL_PIXEL_DISTANCE: &str = "libinput Scrolling Pixel Distance";

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum X11ScrollDevice {
    Steps,
    Finger { pixel_distance: f32 },
}

impl X11ScrollDevice {
    pub fn classify(scroll_methods_available: Option<&[u8]>, pixel_distance: Option<u32>) -> Self {
        let scrolls_with_fingers = scroll_methods_available.is_some_and(|methods| {
            let two_finger = methods.first().is_some_and(|enabled| *enabled != 0);
            let edge = methods.get(1).is_some_and(|enabled| *enabled != 0);
            two_finger || edge
        });
        match pixel_distance {
            Some(distance) if scrolls_with_fingers && distance > 0 => Self::Finger {
                pixel_distance: distance as f32,
            },
            _ => Self::Steps,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct X11ScrollInterpreter {
    device: X11ScrollDevice,
    lines_per_step: f32,
    gesture: bool,
}

impl X11ScrollInterpreter {
    pub fn new(device: X11ScrollDevice, lines_per_step: f32) -> Self {
        Self {
            device,
            lines_per_step,
            gesture: false,
        }
    }

    pub fn device(&self) -> X11ScrollDevice {
        self.device
    }

    pub fn gesture_under_way(&self) -> bool {
        self.gesture
    }

    pub fn reset(&mut self) {
        self.gesture = false;
    }

    pub fn motion(&mut self, steps_x: Option<f32>, steps_y: Option<f32>) -> Option<AxisEvent> {
        if steps_x.is_none() && steps_y.is_none() {
            return None;
        }
        let dx = steps_x.unwrap_or(0.0);
        let dy = steps_y.unwrap_or(0.0);
        let moves = dx != 0.0 || dy != 0.0;
        match self.device {
            X11ScrollDevice::Steps => moves.then_some(AxisEvent {
                kind: DeltaKind::Lines,
                dx: dx * self.lines_per_step,
                dy: dy * self.lines_per_step,
                phase: Phase::Moved,
            }),
            X11ScrollDevice::Finger { pixel_distance } => {
                if !moves {
                    return std::mem::take(&mut self.gesture).then_some(AxisEvent {
                        kind: DeltaKind::Pixels,
                        dx: 0.0,
                        dy: 0.0,
                        phase: Phase::Ended,
                    });
                }
                let phase = if std::mem::replace(&mut self.gesture, true) {
                    Phase::Moved
                } else {
                    Phase::Started
                };
                let scale = pixel_distance * PIXEL_FACTOR;
                Some(AxisEvent {
                    kind: DeltaKind::Pixels,
                    dx: dx * scale,
                    dy: dy * scale,
                    phase,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINES: f32 = 3.0;

    fn finger(distance: f32) -> X11ScrollInterpreter {
        X11ScrollInterpreter::new(
            X11ScrollDevice::Finger {
                pixel_distance: distance,
            },
            LINES,
        )
    }

    fn pixels(dy: f32, phase: Phase) -> Option<AxisEvent> {
        Some(AxisEvent {
            kind: DeltaKind::Pixels,
            dx: 0.0,
            dy,
            phase,
        })
    }

    #[test]
    fn a_libinput_touchpad_scrolls_with_fingers_and_a_mouse_in_steps() {
        assert_eq!(
            X11ScrollDevice::classify(Some(&[1, 1, 0]), Some(15)),
            X11ScrollDevice::Finger {
                pixel_distance: 15.0
            }
        );
        assert_eq!(
            X11ScrollDevice::classify(Some(&[0, 1, 0]), Some(10)),
            X11ScrollDevice::Finger {
                pixel_distance: 10.0
            },
            "edge scrolling is finger scrolling too"
        );
        assert_eq!(
            X11ScrollDevice::classify(Some(&[0, 0, 1]), Some(15)),
            X11ScrollDevice::Steps,
            "a mouse or a trackpoint scrolls with a button"
        );
    }

    #[test]
    fn a_device_without_libinput_properties_keeps_scrolling_in_steps() {
        assert_eq!(
            X11ScrollDevice::classify(None, None),
            X11ScrollDevice::Steps
        );
        assert_eq!(
            X11ScrollDevice::classify(Some(&[1, 0, 0]), None),
            X11ScrollDevice::Steps,
            "no pixel distance, no way back to pixels"
        );
        assert_eq!(
            X11ScrollDevice::classify(Some(&[1, 0, 0]), Some(0)),
            X11ScrollDevice::Steps
        );
        assert_eq!(
            X11ScrollDevice::classify(Some(&[]), Some(15)),
            X11ScrollDevice::Steps
        );
    }

    #[test]
    fn steps_become_lines_and_a_motion_without_movement_is_dropped() {
        let mut steps = X11ScrollInterpreter::new(X11ScrollDevice::Steps, LINES);
        assert_eq!(
            steps.motion(None, Some(-1.0)),
            Some(AxisEvent {
                kind: DeltaKind::Lines,
                dx: 0.0,
                dy: -3.0,
                phase: Phase::Moved,
            })
        );
        assert_eq!(steps.motion(Some(0.0), Some(0.0)), None);
        assert_eq!(steps.motion(None, None), None);
        assert!(!steps.gesture_under_way());
    }

    #[test]
    fn a_finger_stroke_starts_moves_and_ends_on_the_motion_that_does_not_move() {
        let mut pad = finger(15.0);
        let step = 84.1323 / 120.0;
        assert_eq!(
            pad.motion(None, Some(-step)),
            pixels(-step * 45.0, Phase::Started)
        );
        assert!(pad.gesture_under_way());
        assert_eq!(
            pad.motion(None, Some(-step)),
            pixels(-step * 45.0, Phase::Moved)
        );
        assert_eq!(pad.motion(None, Some(0.0)), pixels(0.0, Phase::Ended));
        assert!(!pad.gesture_under_way());
        assert_eq!(
            pad.motion(None, Some(0.0)),
            None,
            "a second stop outside a stroke is nothing"
        );
        assert_eq!(
            pad.motion(None, Some(-step)),
            pixels(-step * 45.0, Phase::Started)
        );
    }

    #[test]
    fn the_stop_motion_carries_every_scroll_axis_unmoved() {
        let mut pad = finger(15.0);
        pad.motion(None, Some(-1.0));
        assert_eq!(
            pad.motion(None, Some(0.0)),
            pixels(0.0, Phase::Ended),
            "the horizontal axis appears for the first time on the stop, without a previous value"
        );
        pad.motion(None, Some(-1.0));
        assert_eq!(pad.motion(Some(0.0), Some(0.0)), pixels(0.0, Phase::Ended));
    }

    #[test]
    fn finger_steps_go_back_to_libinput_pixels_times_the_wayland_factor() {
        let mut pad = finger(10.0);
        let event = pad.motion(Some(0.5), Some(-2.0)).expect("moves");
        assert_eq!(event.dx, 0.5 * 10.0 * PIXEL_FACTOR);
        assert_eq!(event.dy, -2.0 * 10.0 * PIXEL_FACTOR);
    }

    #[test]
    fn a_reset_drops_the_stroke_without_an_end() {
        let mut pad = finger(15.0);
        pad.motion(None, Some(-1.0));
        pad.reset();
        assert!(!pad.gesture_under_way());
        assert_eq!(pad.motion(None, Some(0.0)), None);
        assert_eq!(pad.motion(None, Some(-1.0)), pixels(-45.0, Phase::Started));
    }
}
