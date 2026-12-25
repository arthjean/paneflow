use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{NO_FALLBACK, NoParams};
use crate::descriptor::{Audience, Owner, Reply};

pub const MAX_UNDOABLE_SECS: i64 = 600;
pub(crate) const UNDOABLE_DESCRIPTION: &str = "For how many seconds this connection can undo the close, 600 at most; until then the programs keep running, out of sight. Absent, zero or negative: they stop at once";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CloseSurfaceParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "When given, the workspace that must hold the surface")]
    pub workspace_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The surface to close, shown or detached. Exclusive with tab_id")]
    pub surface_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Close the surface in front of this tab")]
    pub tab_id: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "Refuse, with reason last_pane, to close the only pane left in its tab, floating ones counted"
    )]
    pub keep_last: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = UNDOABLE_DESCRIPTION)]
    pub undoable_for_secs: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClosedSurface {
    #[schemars(description = "The surface that closed")]
    pub surface_id: u64,
    pub workspace_id: u64,
    #[schemars(description = "The revision of the workspace's view without the surface")]
    pub revision: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reopened {
    #[schemars(description = "The workspace that shows what came back")]
    pub workspace_id: u64,
    #[schemars(
        description = "The tab that holds it; null for a detached terminal, which comes back detached"
    )]
    pub tab_id: Option<u64>,
    #[schemars(description = "The surface in front of what came back; null when the tab is empty")]
    pub surface_id: Option<u64>,
    #[schemars(description = "The revision of the workspace's view with it")]
    pub revision: u64,
}

method! {
    CloseSurface {
        name: "surface.close",
        summary: "Close one surface: a terminal, a document or any other, shown in a tab or detached.",
        owner: Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        ordered: true,
        notes: &[
            "Its program stops at once, unless undoable_for_secs asks to keep it for client.undo_close. A tab that loses its last surface closes, and so does a workspace that loses its last tab.",
            "When it had the focus, the focus goes back to the pane the closing user visited last in that tab, else to the pane beside it. A tab that closes shows the tab that user visited last in the workspace, else the one beside it.",
            "Only the connection that closed something can undo it. A one-shot call has no connection to undo with, so its close is final.",
        ],
        params: CloseSurfaceParams,
        result: ClosedSurface,
        examples: [({"surface_id": 7, "undoable_for_secs": 60} => {"surface_id": 7, "workspace_id": 1, "revision": 46})],
    }
}

method! {
    UndoClose {
        name: "client.undo_close",
        summary: "Bring back the last thing this connection closed with undoable_for_secs: a pane, a group, a floating window, a detached terminal, a tab or a whole workspace, where it was, with its ids and its running programs.",
        owner: Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        ordered: true,
        notes: &[
            "Each call goes one close further back. It never reopens what another connection closed. Nothing left to undo is not_found.",
            "A connection keeps its last 32 closes. The programs of a close stop when its time ends, when a newer one pushes it out, or when the connection ends for good; a cut that resumes within reconnect_grace_s ends nothing.",
            "What was closed in a tab that is gone comes back in a new tab. A program that ended meanwhile does not come back.",
            "The caller becomes the owner of the terminals that come back, when it is attached to their workspace.",
        ],
        params: NoParams,
        result: Reopened,
        examples: [({} => {"workspace_id": 1, "tab_id": 3, "surface_id": 7, "revision": 47})],
    }
}
