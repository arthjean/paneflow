use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeltaKind {
    Lines,
    Pixels,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Started,
    Moved,
    Ended,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Wheel,
    Touchpad,
    Touchscreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputRecord {
    pub t_us: u64,
    pub kind: DeltaKind,
    pub dx: f32,
    pub dy: f32,
    pub phase: Phase,
    pub source: Source,
}

impl InputRecord {
    pub fn carries_motion(&self) -> bool {
        self.dx != 0.0 || self.dy != 0.0
    }

    pub fn vertical_px(&self, line_px: f64) -> f64 {
        match self.kind {
            DeltaKind::Lines => f64::from(self.dy) * line_px,
            DeltaKind::Pixels => f64::from(self.dy),
        }
    }
}
