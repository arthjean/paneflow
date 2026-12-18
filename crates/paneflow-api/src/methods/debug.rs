use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{NO_FALLBACK, WINDOW, WriteScope};
use crate::descriptor::{Audience, Gate, Reply, ScopeRule};

pub const SCROLL_REPLAY_MAX_EVENTS: usize = 10_000;
pub const SCROLL_REPLAY_MAX_DURATION_US: u64 = 20_000_000;
pub const SCROLL_REPLAY_RETURN_TO_BOTTOM_SETTLE: Duration = Duration::from_millis(250);
pub const SCROLL_REPLAY_VIEW_READY_TIMEOUT: Duration = Duration::from_secs(8);
pub const SCROLL_REPLAY_VIEW_READY_POLL: Duration = Duration::from_millis(50);
pub const SCROLL_REPLAY_VIEW_READY_SETTLE: Duration = Duration::from_millis(600);
pub const SCROLL_REPLAY_ANSWER_MARGIN: Duration = Duration::from_secs(1);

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReplayView {
    #[default]
    Terminal,
    Markdown,
    Diff,
    Code,
    Files,
    Settings,
    Shortcuts,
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
    #[schemars(
        description = "An input trace: at most 10,000 events spanning at most 20 s, and short enough to replay within the wait of the client.perform that carries it"
    )]
    pub events: Vec<ReplayEvent>,
    #[schemars(
        description = "Return the view to its end before the first event: the live bottom of a terminal, the last line elsewhere",
        extend("default" = false)
    )]
    pub from_bottom: Option<bool>,
    #[schemars(
        description = "The view under the replay, in the surface's window: the surface's terminal by default",
        extend("default" = "terminal")
    )]
    pub view: Option<ReplayView>,
    #[schemars(
        description = "What the view shows, opened before the replay when it is not shown: a markdown file, a file for the code editor, a repository for the diff, a settings section for settings"
    )]
    pub open: Option<String>,
    pub scope: Option<WriteScope>,
    #[schemars(description = "The calling pane's session; replays stay in its workspace")]
    pub scope_session: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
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
    #[schemars(description = "The surface name of the view's frames in the scroll probe log")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_surface: Option<String>,
    #[schemars(
        description = "The view's scroll offset in logical pixels when the first event was dispatched; absent for a terminal"
    )]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_px: Option<f64>,
    #[schemars(
        description = "The distance of one wheel line in the view, in logical pixels; absent for a terminal"
    )]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_px: Option<f64>,
}

impl ScrollReplayParams {
    pub fn span(&self) -> Duration {
        Duration::from_micros(
            self.events
                .iter()
                .map(|event| event.t_us)
                .max()
                .unwrap_or(0),
        )
    }

    pub fn longest_answer(&self) -> Duration {
        let mut longest = self.span() + SCROLL_REPLAY_ANSWER_MARGIN;
        if self.from_bottom == Some(true) {
            longest += SCROLL_REPLAY_RETURN_TO_BOTTOM_SETTLE;
        }
        if self.view.unwrap_or_default() != ReplayView::Terminal {
            longest += SCROLL_REPLAY_VIEW_READY_TIMEOUT
                + SCROLL_REPLAY_VIEW_READY_POLL
                + SCROLL_REPLAY_VIEW_READY_SETTLE;
        }
        longest
    }
}

method! {
    ScrollReplay {
        name: "debug.scroll_replay",
        summary: "Debug builds only: dispatch an input trace of scroll events at the center of a terminal surface, or of another scrolling view in its window, at the trace's times.",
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
