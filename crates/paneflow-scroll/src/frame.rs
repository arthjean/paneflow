use serde::{Deserialize, Serialize};

fn one() -> f32 {
    1.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameRecord {
    pub t_us: u64,
    pub surface: String,
    pub target: f64,
    pub painted: f64,
    pub quantum: f64,
    pub overscan_above: u32,
    pub overscan_below: u32,
    pub clamped: bool,
    #[serde(default)]
    pub requested: bool,
    #[serde(default = "one")]
    pub scale: f32,
}
