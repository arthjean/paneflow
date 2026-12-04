use crate::frame::FrameRecord;
use crate::generate::FrameClock;
use crate::policy::InputKind;
use crate::scroller::{ScrollInput, Scroller};
use crate::trace::{DeltaKind, InputRecord};

pub const FRAME_PHASE_US: u64 = 1_000;
pub const SETTLE_ALLOWANCE_US: u64 = 5_000_000;

#[derive(Debug, Clone, PartialEq)]
pub struct Replay {
    pub line_px: f64,
    pub max: f64,
    pub sign: f64,
    pub surface: String,
}

pub fn scroll_input(event: &InputRecord, replay: &Replay) -> ScrollInput {
    ScrollInput {
        t_us: event.t_us,
        distance: event.vertical_px(replay.line_px) * replay.sign,
        kind: match event.kind {
            DeltaKind::Lines => InputKind::Notch,
            DeltaKind::Pixels => InputKind::Precise,
        },
        phase: event.phase,
        program_reads_wheel: false,
    }
}

pub fn replay(
    scroller: &mut Scroller,
    events: &[InputRecord],
    clock: FrameClock,
    replay: &Replay,
) -> Vec<FrameRecord> {
    let mut log = Vec::new();
    let Some(last) = events.last() else {
        return log;
    };
    let mut next = 0;
    let mut awake = false;
    let quantum = scroller.grid().quantum;
    for tick in clock.ticks(last.t_us + SETTLE_ALLOWANCE_US) {
        let tick = tick + FRAME_PHASE_US;
        while let Some(event) = events.get(next).filter(|event| event.t_us < tick) {
            scroller.input(scroll_input(event, replay), replay.max);
            awake = true;
            next += 1;
        }
        if !awake {
            if next >= events.len() {
                break;
            }
            continue;
        }
        let sample = scroller.sample(tick, replay.max);
        log.push(FrameRecord {
            t_us: tick,
            surface: replay.surface.clone(),
            target: sample.position,
            painted: sample.position,
            quantum,
            overscan_above: 0,
            overscan_below: 0,
            clamped: false,
            requested: sample.moving,
            scale: 1.0,
        });
        awake = sample.moving;
    }
    log
}
