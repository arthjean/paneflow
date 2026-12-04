use crate::trace::{DeltaKind, Phase};

pub const PIXEL_FACTOR: f32 = 3.0;
pub const VALUE120_PER_DETENT: f32 = 120.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxisSource {
    Wheel,
    Finger,
    Continuous,
    WheelTilt,
}

impl AxisSource {
    fn reports_gestures(self) -> bool {
        matches!(self, Self::Finger | Self::Continuous)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    Vertical,
    Horizontal,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxisEvent {
    pub kind: DeltaKind,
    pub dx: f32,
    pub dy: f32,
    pub phase: Phase,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Pending {
    x: f32,
    y: f32,
}

impl Pending {
    fn add(&mut self, axis: Axis, value: f32) {
        match axis {
            Axis::Vertical => self.y += value,
            Axis::Horizontal => self.x += value,
        }
    }

    fn moves(&self) -> bool {
        self.x != 0.0 || self.y != 0.0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AxisInterpreter {
    lines_per_detent: f32,
    source: AxisSource,
    pixels: Option<Pending>,
    lines: Option<Pending>,
    stop: bool,
    gesture: bool,
}

fn routed(axis: Axis, shift: bool) -> Axis {
    if shift { Axis::Horizontal } else { axis }
}

impl AxisInterpreter {
    pub fn new(lines_per_detent: f32) -> Self {
        Self {
            lines_per_detent,
            source: AxisSource::Wheel,
            pixels: None,
            lines: None,
            stop: false,
            gesture: false,
        }
    }

    pub fn gesture_under_way(&self) -> bool {
        self.gesture
    }

    pub fn axis_source(&mut self, source: AxisSource) {
        self.source = source;
    }

    pub fn axis(&mut self, axis: Axis, value: f64, shift: bool) {
        if self.source == AxisSource::Wheel {
            return;
        }
        self.pixels
            .get_or_insert_default()
            .add(routed(axis, shift), value as f32 * PIXEL_FACTOR);
    }

    pub fn axis_discrete(&mut self, axis: Axis, discrete: i32, shift: bool) {
        if discrete == 0 {
            return;
        }
        self.lines
            .get_or_insert_default()
            .add(routed(axis, shift), discrete as f32 * self.lines_per_detent);
    }

    pub fn axis_value120(&mut self, axis: Axis, value120: i32, shift: bool) {
        if value120 == 0 {
            return;
        }
        self.lines.get_or_insert_default().add(
            routed(axis, shift),
            value120 as f32 / VALUE120_PER_DETENT * self.lines_per_detent,
        );
    }

    pub fn axis_stop(&mut self) {
        self.stop = true;
    }

    pub fn reset(&mut self) {
        self.pixels = None;
        self.lines = None;
        self.stop = false;
        self.gesture = false;
    }

    pub fn frame(&mut self) -> impl Iterator<Item = AxisEvent> + use<> {
        let stop = std::mem::take(&mut self.stop);
        let pixels = self.pixels.take();
        let lines = self.lines.take();
        let motion = match (pixels, lines) {
            (Some(pixels), _) if pixels.moves() => Some((DeltaKind::Pixels, pixels)),
            (Some(_), _) => None,
            (None, Some(lines)) if lines.moves() => Some((DeltaKind::Lines, lines)),
            (None, _) => None,
        };
        let mut events = [None, None];
        if let Some((kind, delta)) = motion {
            let phase = if self.source.reports_gestures() && !self.gesture {
                self.gesture = true;
                Phase::Started
            } else {
                Phase::Moved
            };
            events[0] = Some(AxisEvent {
                kind,
                dx: delta.x,
                dy: delta.y,
                phase,
            });
        }
        if stop && self.gesture {
            self.gesture = false;
            match &mut events[0] {
                Some(event) if event.phase == Phase::Moved => event.phase = Phase::Ended,
                _ => {
                    events[1] = Some(AxisEvent {
                        kind: DeltaKind::Pixels,
                        dx: 0.0,
                        dy: 0.0,
                        phase: Phase::Ended,
                    });
                }
            }
        }
        events.into_iter().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(interpreter: &mut AxisInterpreter) -> Vec<AxisEvent> {
        interpreter.frame().collect()
    }

    fn finger(interpreter: &mut AxisInterpreter, value: f64) -> Vec<AxisEvent> {
        interpreter.axis_source(AxisSource::Finger);
        interpreter.axis(Axis::Vertical, value, false);
        frame(interpreter)
    }

    fn event(kind: DeltaKind, dx: f32, dy: f32, phase: Phase) -> AxisEvent {
        AxisEvent {
            kind,
            dx,
            dy,
            phase,
        }
    }

    #[test]
    fn wheel_value120_frames_yield_lines_scaled_per_detent_with_phase_moved() {
        let mut interpreter = AxisInterpreter::new(3.0);
        for value120 in [120, -120, 60, 240] {
            interpreter.axis_source(AxisSource::Wheel);
            interpreter.axis(Axis::Vertical, 15.0, false);
            interpreter.axis_value120(Axis::Vertical, value120, false);
            assert_eq!(
                frame(&mut interpreter),
                vec![event(
                    DeltaKind::Lines,
                    0.0,
                    value120 as f32 / 120.0 * 3.0,
                    Phase::Moved
                )]
            );
        }
        assert!(!interpreter.gesture_under_way());
    }

    #[test]
    fn wheel_axis_discrete_frames_yield_lines_as_before_value120() {
        let mut interpreter = AxisInterpreter::new(3.0);
        interpreter.axis_source(AxisSource::Wheel);
        interpreter.axis(Axis::Vertical, 10.0, false);
        interpreter.axis_discrete(Axis::Vertical, -2, false);
        assert_eq!(
            frame(&mut interpreter),
            vec![event(DeltaKind::Lines, 0.0, -6.0, Phase::Moved)]
        );
    }

    #[test]
    fn first_finger_or_continuous_frame_starts_a_gesture_with_pixels_times_three() {
        for source in [AxisSource::Finger, AxisSource::Continuous] {
            let mut interpreter = AxisInterpreter::new(3.0);
            interpreter.axis_source(source);
            interpreter.axis(Axis::Vertical, 2.5, false);
            assert_eq!(
                frame(&mut interpreter),
                vec![event(DeltaKind::Pixels, 0.0, 7.5, Phase::Started)]
            );
            assert!(interpreter.gesture_under_way());
        }
    }

    #[test]
    fn later_frames_of_the_same_gesture_are_moved() {
        let mut interpreter = AxisInterpreter::new(3.0);
        finger(&mut interpreter, 1.0);
        for value in [2.0, -1.0, 4.0] {
            assert_eq!(
                finger(&mut interpreter, value),
                vec![event(
                    DeltaKind::Pixels,
                    0.0,
                    value as f32 * 3.0,
                    Phase::Moved
                )]
            );
        }
    }

    #[test]
    fn a_frame_with_axis_stop_ends_the_finger_gesture() {
        let mut interpreter = AxisInterpreter::new(3.0);
        finger(&mut interpreter, 1.0);
        finger(&mut interpreter, 1.0);
        interpreter.axis_stop();
        assert_eq!(
            frame(&mut interpreter),
            vec![event(DeltaKind::Pixels, 0.0, 0.0, Phase::Ended)]
        );
        assert!(!interpreter.gesture_under_way());
    }

    #[test]
    fn a_stop_frame_that_still_carries_motion_ends_with_that_motion() {
        let mut interpreter = AxisInterpreter::new(3.0);
        finger(&mut interpreter, 1.0);
        interpreter.axis(Axis::Vertical, 2.0, false);
        interpreter.axis_stop();
        assert_eq!(
            frame(&mut interpreter),
            vec![event(DeltaKind::Pixels, 0.0, 6.0, Phase::Ended)]
        );
    }

    #[test]
    fn a_single_frame_stroke_starts_then_ends() {
        let mut interpreter = AxisInterpreter::new(3.0);
        interpreter.axis_source(AxisSource::Finger);
        interpreter.axis(Axis::Vertical, 1.0, false);
        interpreter.axis_stop();
        assert_eq!(
            frame(&mut interpreter),
            vec![
                event(DeltaKind::Pixels, 0.0, 3.0, Phase::Started),
                event(DeltaKind::Pixels, 0.0, 0.0, Phase::Ended),
            ]
        );
    }

    #[test]
    fn a_finger_frame_after_an_end_starts_a_new_gesture() {
        let mut interpreter = AxisInterpreter::new(3.0);
        finger(&mut interpreter, 1.0);
        interpreter.axis_stop();
        frame(&mut interpreter);
        assert_eq!(finger(&mut interpreter, -1.0)[0].phase, Phase::Started);
    }

    #[test]
    fn vertical_and_horizontal_values_in_one_frame_yield_one_event() {
        let mut interpreter = AxisInterpreter::new(3.0);
        interpreter.axis_source(AxisSource::Finger);
        interpreter.axis(Axis::Vertical, 1.0, false);
        interpreter.axis(Axis::Horizontal, -2.0, false);
        assert_eq!(
            frame(&mut interpreter),
            vec![event(DeltaKind::Pixels, -6.0, 3.0, Phase::Started)]
        );

        interpreter.axis_source(AxisSource::Wheel);
        interpreter.axis_value120(Axis::Vertical, 120, false);
        interpreter.axis_value120(Axis::Horizontal, -120, false);
        assert_eq!(
            frame(&mut interpreter),
            vec![event(DeltaKind::Lines, -3.0, 3.0, Phase::Moved)]
        );
    }

    #[test]
    fn shift_routes_vertical_values_horizontally() {
        let mut interpreter = AxisInterpreter::new(3.0);
        interpreter.axis_source(AxisSource::Wheel);
        interpreter.axis_value120(Axis::Vertical, 120, true);
        assert_eq!(
            frame(&mut interpreter),
            vec![event(DeltaKind::Lines, 3.0, 0.0, Phase::Moved)]
        );
        interpreter.axis_source(AxisSource::Finger);
        interpreter.axis(Axis::Vertical, 1.0, true);
        interpreter.axis(Axis::Horizontal, 1.0, true);
        assert_eq!(
            frame(&mut interpreter),
            vec![event(DeltaKind::Pixels, 6.0, 0.0, Phase::Started)]
        );
    }

    #[test]
    fn an_axis_stop_with_no_gesture_under_way_emits_nothing() {
        let mut interpreter = AxisInterpreter::new(3.0);
        interpreter.axis_source(AxisSource::Finger);
        interpreter.axis_stop();
        assert!(frame(&mut interpreter).is_empty());

        interpreter.axis_source(AxisSource::Wheel);
        interpreter.axis_value120(Axis::Vertical, 120, false);
        interpreter.axis_stop();
        assert_eq!(frame(&mut interpreter)[0].phase, Phase::Moved);
        assert!(frame(&mut interpreter).is_empty());
    }

    #[test]
    fn a_frame_with_no_axis_data_emits_nothing() {
        let mut interpreter = AxisInterpreter::new(3.0);
        assert!(frame(&mut interpreter).is_empty());
        finger(&mut interpreter, 1.0);
        assert!(frame(&mut interpreter).is_empty());
        assert!(interpreter.gesture_under_way());
    }

    #[test]
    fn a_zero_value120_or_zero_discrete_emits_nothing() {
        let mut interpreter = AxisInterpreter::new(3.0);
        interpreter.axis_source(AxisSource::Wheel);
        interpreter.axis_value120(Axis::Vertical, 0, false);
        assert!(frame(&mut interpreter).is_empty());
        interpreter.axis_discrete(Axis::Vertical, 0, false);
        assert!(frame(&mut interpreter).is_empty());
    }

    #[test]
    fn zero_finger_values_neither_start_nor_emit() {
        let mut interpreter = AxisInterpreter::new(3.0);
        assert!(finger(&mut interpreter, 0.0).is_empty());
        assert!(!interpreter.gesture_under_way());
    }

    #[test]
    fn finger_pixels_win_over_lines_in_the_same_frame() {
        let mut interpreter = AxisInterpreter::new(3.0);
        interpreter.axis_source(AxisSource::Finger);
        interpreter.axis(Axis::Vertical, 1.0, false);
        interpreter.axis_discrete(Axis::Vertical, 1, false);
        assert_eq!(
            frame(&mut interpreter),
            vec![event(DeltaKind::Pixels, 0.0, 3.0, Phase::Started)]
        );
    }

    #[test]
    fn wheel_tilt_values_keep_phase_moved() {
        let mut interpreter = AxisInterpreter::new(3.0);
        interpreter.axis_source(AxisSource::WheelTilt);
        interpreter.axis(Axis::Horizontal, 5.0, false);
        interpreter.axis_stop();
        assert_eq!(
            frame(&mut interpreter),
            vec![event(DeltaKind::Pixels, 15.0, 0.0, Phase::Moved)]
        );
    }

    #[test]
    fn without_any_axis_source_the_source_stays_wheel_as_upstream() {
        let mut interpreter = AxisInterpreter::new(3.0);
        interpreter.axis(Axis::Vertical, 10.0, false);
        assert!(frame(&mut interpreter).is_empty());
        interpreter.axis_discrete(Axis::Vertical, 1, false);
        assert_eq!(
            frame(&mut interpreter),
            vec![event(DeltaKind::Lines, 0.0, 3.0, Phase::Moved)]
        );
    }

    #[test]
    fn reset_drops_the_gesture_so_the_next_stroke_starts_again() {
        let mut interpreter = AxisInterpreter::new(3.0);
        finger(&mut interpreter, 1.0);
        interpreter.axis(Axis::Vertical, 1.0, false);
        interpreter.reset();
        assert!(frame(&mut interpreter).is_empty());
        assert_eq!(finger(&mut interpreter, 1.0)[0].phase, Phase::Started);
    }

    #[test]
    fn lines_per_detent_comes_from_the_platform_layer() {
        let mut interpreter = AxisInterpreter::new(5.0);
        interpreter.axis_value120(Axis::Vertical, 240, false);
        assert_eq!(frame(&mut interpreter)[0].dy, 10.0);
    }
}
