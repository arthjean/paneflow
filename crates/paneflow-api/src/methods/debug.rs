use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{NO_FALLBACK, WINDOW, WriteScope};
use crate::descriptor::{Audience, Gate, Reply, ScopeRule};

pub const SCROLL_REPLAY_MAX_EVENTS: usize = 10_000;
pub const SCROLL_REPLAY_MAX_DURATION_US: u64 = 60_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReplayDeltaKind {
    Lines,
    Pixels,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReplayPhase {
    Started,
    Moved,
    Ended,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReplaySource {
    Wheel,
    Touchpad,
    Touchscreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReplayEvent {
    #[schemars(description = "Microseconds after the first event")]
    pub t_us: u64,
    pub kind: ReplayDeltaKind,
    pub dx: f32,
    pub dy: f32,
    pub phase: ReplayPhase,
    pub source: ReplaySource,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ScrollReplayParams {
    pub surface_id: u64,
    #[schemars(description = "An input trace: at most 10,000 events spanning at most 60 s")]
    pub events: Vec<ReplayEvent>,
    #[schemars(
        description = "Return the surface to its live bottom before the first event",
        extend("default" = false)
    )]
    pub from_bottom: Option<bool>,
    pub scope: Option<WriteScope>,
    #[schemars(description = "The calling pane's session; replays stay in its workspace")]
    pub scope_session: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScrollReplayed {
    pub surface_id: u64,
    pub dispatched: usize,
    #[schemars(
        description = "Microseconds on the scroll probe clock when the first event was dispatched"
    )]
    pub started_us: u64,
    #[schemars(
        description = "Microseconds on the scroll probe clock when the last event was dispatched"
    )]
    pub finished_us: u64,
}

method! {
    ScrollReplay {
        name: "debug.scroll_replay",
        summary: "Debug builds only: dispatch an input trace of scroll events at the center of a terminal surface, at the trace's times.",
        owner: WINDOW,
        fallback: NO_FALLBACK,
        gate: Gate::Scripting {
            refusal: "debug.scroll_replay disabled; set PANEFLOW_IPC_SCRIPTING=1 to enable",
        },
        audience: Audience::Anyone,
        scope: ScopeRule::WorkspaceUnlessAll,
        reply: Reply::Async,
        params: ScrollReplayParams,
        result: ScrollReplayed,
        examples: [({"surface_id": 7, "events": [
            {"t_us": 0, "kind": "lines", "dx": 0.0, "dy": 3.0, "phase": "moved", "source": "wheel"}
        ]} => {"surface_id": 7, "dispatched": 1, "started_us": 1200000, "finished_us": 1200000})],
    }
}

pub fn declarations() -> Vec<crate::descriptor::Descriptor> {
    vec![crate::descriptor::Descriptor::of::<ScrollReplay>()]
}
