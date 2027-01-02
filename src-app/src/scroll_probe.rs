use std::io::Write as _;
use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use gpui::{
    DispatchPhase, IntoElement, Pixels, Point, ScrollDelta, ScrollEvent, ScrollSource, Styled,
    TouchPhase, canvas, point, px,
};
use paneflow_api::methods::debug::{ReplayDeltaKind, ReplayEvent, ReplayPhase, ReplaySource};
use paneflow_scroll::{DeltaKind, FrameRecord, InputRecord, Phase, Source};

pub(crate) const FRAME_LOG_ENV: &str = "PANEFLOW_SCROLL_PROBE_OUT";
pub(crate) const INPUT_TRACE_ENV: &str = "PANEFLOW_SCROLL_TRACE_OUT";
const TARGET: &str = "paneflow::scroll_probe";

pub(crate) fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

pub(crate) fn since_epoch_us(at: Instant) -> u64 {
    u64::try_from(at.saturating_duration_since(epoch()).as_micros()).unwrap_or(u64::MAX)
}

struct Sink {
    lines: Mutex<Sender<String>>,
    #[cfg(test)]
    failed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Sink {
    fn open(variable: &'static str) -> Option<Self> {
        let path = PathBuf::from(std::env::var_os(variable)?);
        epoch();
        Self::writing_to(path, variable)
    }

    fn writing_to(path: PathBuf, variable: &'static str) -> Option<Self> {
        let (lines, received) = channel::<String>();
        let failed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer_failed = failed.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("scroll-probe-{}", variable.to_lowercase()))
            .spawn(move || {
                let mut file = None;
                for line in received {
                    if writer_failed.load(std::sync::atomic::Ordering::Relaxed) {
                        continue;
                    }
                    let opened = file.get_or_insert_with(|| {
                        std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(&path)
                    });
                    let written = match opened {
                        Ok(file) => file.write_all(line.as_bytes()),
                        Err(error) => Err(std::io::Error::new(error.kind(), error.to_string())),
                    };
                    if let Err(error) = written {
                        log::warn!(
                            target: TARGET,
                            "{variable}={} cannot be written ({error}); scroll records are dropped",
                            path.display()
                        );
                        writer_failed.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                }
            });
        if let Err(error) = spawned {
            log::warn!(target: TARGET, "{variable}: the writer thread did not start ({error})");
            return None;
        }
        #[cfg(not(test))]
        drop(failed);
        Some(Self {
            lines: Mutex::new(lines),
            #[cfg(test)]
            failed,
        })
    }

    fn send(&self, line: String) {
        let sender = self
            .lines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = sender.send(line);
    }
}

fn frame_sink() -> Option<&'static Sink> {
    static SINK: OnceLock<Option<Sink>> = OnceLock::new();
    SINK.get_or_init(|| Sink::open(FRAME_LOG_ENV)).as_ref()
}

fn trace_sink() -> Option<&'static Sink> {
    static SINK: OnceLock<Option<Sink>> = OnceLock::new();
    SINK.get_or_init(|| Sink::open(INPUT_TRACE_ENV)).as_ref()
}

pub(crate) fn frames_enabled() -> bool {
    frame_sink().is_some()
}

pub(crate) fn inputs_enabled() -> bool {
    trace_sink().is_some()
}

pub(crate) fn record_frame(record: &FrameRecord) {
    if let Some(sink) = frame_sink()
        && let Some(line) = paneflow_scroll::jsonl::line_of(record)
    {
        sink.send(line);
    }
}

pub(crate) fn input_record(event: &ScrollEvent, at: Instant) -> Option<InputRecord> {
    let (kind, dx, dy) = match event.delta {
        ScrollDelta::Lines(lines) => (DeltaKind::Lines, lines.x, lines.y),
        ScrollDelta::Pixels(pixels) => {
            (DeltaKind::Pixels, f32::from(pixels.x), f32::from(pixels.y))
        }
        ScrollDelta::Pages(_) => return None,
    };
    let phase = match event.touch_phase {
        TouchPhase::Started => Phase::Started,
        TouchPhase::Moved => Phase::Moved,
        TouchPhase::Ended => Phase::Ended,
        TouchPhase::Cancelled => Phase::Cancelled,
    };
    let source = match (event.source, kind) {
        (ScrollSource::Touch, _) => Source::Touchscreen,
        (ScrollSource::Pointer, DeltaKind::Lines) => Source::Wheel,
        (ScrollSource::Pointer, DeltaKind::Pixels) => Source::Touchpad,
    };
    Some(InputRecord {
        t_us: since_epoch_us(at),
        kind,
        dx,
        dy,
        phase,
        source,
    })
}

pub(crate) fn record_input(event: &ScrollEvent) {
    if let Some(sink) = trace_sink()
        && let Some(record) = input_record(event, Instant::now())
        && let Some(line) = paneflow_scroll::jsonl::line_of(&record)
    {
        sink.send(line);
    }
}

pub(crate) fn input_recorder_layer() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |_, _, window, _| {
            window.on_mouse_event(|event: &ScrollEvent, phase, _, _| {
                if phase == DispatchPhase::Capture {
                    record_input(event);
                }
            });
        },
    )
    .absolute()
    .size_0()
}

pub(crate) fn replay_scroll_event(event: &ReplayEvent, at: Point<Pixels>) -> ScrollEvent {
    ScrollEvent {
        position: at,
        delta: match event.kind {
            ReplayDeltaKind::Lines => ScrollDelta::Lines(point(event.dx, event.dy)),
            ReplayDeltaKind::Pixels => ScrollDelta::Pixels(point(px(event.dx), px(event.dy))),
        },
        modifiers: gpui::Modifiers::default(),
        touch_phase: match event.phase {
            ReplayPhase::Started => TouchPhase::Started,
            ReplayPhase::Moved => TouchPhase::Moved,
            ReplayPhase::Ended => TouchPhase::Ended,
            ReplayPhase::Cancelled => TouchPhase::Cancelled,
        },
        source: match event.source {
            ReplaySource::Touchscreen => ScrollSource::Touch,
            ReplaySource::Wheel | ReplaySource::Touchpad => ScrollSource::Pointer,
        },
    }
}

pub(crate) fn replay_bounds(events: &[ReplayEvent]) -> Result<(), String> {
    use paneflow_api::methods::debug::{SCROLL_REPLAY_MAX_DURATION_US, SCROLL_REPLAY_MAX_EVENTS};
    if events.len() > SCROLL_REPLAY_MAX_EVENTS {
        return Err(format!(
            "the trace holds {} events; debug.scroll_replay takes at most {SCROLL_REPLAY_MAX_EVENTS}",
            events.len()
        ));
    }
    if let Some(late) = events
        .iter()
        .find(|event| event.t_us > SCROLL_REPLAY_MAX_DURATION_US)
    {
        return Err(format!(
            "the trace reaches {} us; debug.scroll_replay spans at most {SCROLL_REPLAY_MAX_DURATION_US} us",
            late.t_us
        ));
    }
    Ok(())
}

const POSITION_EPSILON: f64 = 1e-3;
const STALE_AFTER_US: u64 = 500_000;

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct TerminalTrack {
    armed: bool,
    last_painted: Option<f64>,
    still_since_us: u64,
}

impl TerminalTrack {
    pub(crate) fn arm(&mut self) {
        if !self.armed {
            *self = Self {
                armed: true,
                ..Self::default()
            };
        }
    }

    pub(crate) fn armed(&self) -> bool {
        self.armed
    }

    pub(crate) fn painted(&mut self, painted: f64, target: f64, in_motion: bool, at_us: u64) {
        let still = self
            .last_painted
            .is_some_and(|last| (last - painted).abs() <= POSITION_EPSILON);
        if !still {
            self.still_since_us = at_us;
        }
        let on_target = (painted - target).abs() <= POSITION_EPSILON;
        let stale = at_us.saturating_sub(self.still_since_us) >= STALE_AFTER_US;
        if still && ((on_target && !in_motion) || stale) {
            self.armed = false;
        }
        self.last_painted = Some(painted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px};

    fn settled(sink: &Sink) {
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while !sink.failed.load(std::sync::atomic::Ordering::Relaxed) && Instant::now() < deadline {
            std::thread::yield_now();
        }
    }

    fn notch_at(t_us: u64) -> ReplayEvent {
        ReplayEvent {
            t_us,
            kind: ReplayDeltaKind::Lines,
            dx: 0.0,
            dy: 3.0,
            phase: ReplayPhase::Moved,
            source: ReplaySource::Wheel,
        }
    }

    #[test]
    fn a_replay_within_the_bounds_is_accepted_and_one_beyond_them_is_refused() {
        let most: Vec<ReplayEvent> = (0..10_000).map(notch_at).collect();
        assert_eq!(replay_bounds(&most), Ok(()));
        let over: Vec<ReplayEvent> = (0..10_001).map(notch_at).collect();
        assert_eq!(
            replay_bounds(&over),
            Err("the trace holds 10001 events; debug.scroll_replay takes at most 10000".into())
        );
        assert_eq!(replay_bounds(&[notch_at(20_000_000)]), Ok(()));
        assert!(replay_bounds(&[notch_at(20_000_001)]).is_err());
    }

    #[test]
    fn an_unset_variable_opens_no_sink() {
        assert!(Sink::open("PANEFLOW_SCROLL_PROBE_NEVER_SET_IN_TESTS").is_none());
    }

    #[test]
    fn an_unwritable_path_marks_the_sink_failed_and_drops_later_records() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("missing").join("frames.jsonl");
        let sink = Sink::writing_to(path.clone(), FRAME_LOG_ENV).expect("sink");
        sink.send("{}\n".into());
        sink.send("{}\n".into());
        settled(&sink);
        assert!(sink.failed.load(std::sync::atomic::Ordering::Relaxed));
        assert!(!path.exists());
    }

    #[test]
    fn a_writable_path_receives_one_line_per_record() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("frames.jsonl");
        let sink = Sink::writing_to(path.clone(), FRAME_LOG_ENV).expect("sink");
        sink.send("a\n".into());
        sink.send("b\n".into());
        drop(sink);
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while std::fs::read_to_string(&path).map_or(true, |text| text.lines().count() < 2)
            && Instant::now() < deadline
        {
            std::thread::yield_now();
        }
        assert_eq!(std::fs::read_to_string(&path).expect("written"), "a\nb\n");
    }

    #[test]
    fn a_wheel_notch_is_recorded_as_lines_from_the_wheel() {
        let event = ScrollEvent {
            delta: ScrollDelta::Lines(point(0.0, 3.0)),
            ..Default::default()
        };
        let record = input_record(&event, epoch()).expect("a line or pixel scroll is recorded");
        assert_eq!(
            (record.kind, record.dy, record.phase, record.source),
            (DeltaKind::Lines, 3.0, Phase::Moved, Source::Wheel)
        );
        let line = paneflow_scroll::jsonl::line_of(&record).expect("serializes");
        let fields: serde_json::Value = serde_json::from_str(&line).expect("json");
        let mut keys: Vec<&String> = fields.as_object().expect("object").keys().collect();
        keys.sort();
        assert_eq!(keys, ["dx", "dy", "kind", "phase", "source", "t_us"]);
    }

    #[test]
    fn a_touchpad_delta_keeps_its_phase_and_pixels() {
        let event = ScrollEvent {
            delta: ScrollDelta::Pixels(point(px(0.0), px(-12.5))),
            touch_phase: TouchPhase::Ended,
            ..Default::default()
        };
        let record = input_record(&event, epoch()).expect("a line or pixel scroll is recorded");
        assert_eq!(
            (record.kind, record.dy, record.phase, record.source),
            (DeltaKind::Pixels, -12.5, Phase::Ended, Source::Touchpad)
        );
    }

    #[test]
    fn the_track_disarms_once_two_frames_rest_on_the_target() {
        let mut track = TerminalTrack::default();
        track.arm();
        track.painted(68.0, 119.0, false, 16_000);
        assert!(track.armed());
        track.painted(119.0, 119.0, false, 32_000);
        assert!(track.armed(), "the rest frame is recorded before disarming");
        track.painted(119.0, 119.0, false, 48_000);
        assert!(!track.armed());
    }

    #[test]
    fn a_view_held_off_its_target_disarms_once_it_has_been_still_for_a_while() {
        let mut track = TerminalTrack::default();
        track.arm();
        track.painted(0.0, 51.0, false, 0);
        track.painted(0.0, 51.0, false, 100_000);
        assert!(
            track.armed(),
            "an engine that has not published yet is still observed"
        );
        track.painted(0.0, 51.0, false, 600_000);
        assert!(!track.armed());
    }

    #[test]
    fn a_view_still_on_its_target_stays_armed_while_its_motion_is_in_flight() {
        let mut track = TerminalTrack::default();
        track.arm();
        track.painted(119.5, 119.5, true, 16_000);
        track.painted(119.5, 119.5, true, 32_000);
        assert!(
            track.armed(),
            "a stroke waiting out its quiet window, or a row the engine has not published, still owes its rest frame"
        );
        track.painted(119.0, 119.0, false, 48_000);
        track.painted(119.0, 119.0, false, 64_000);
        assert!(!track.armed());
    }
}
