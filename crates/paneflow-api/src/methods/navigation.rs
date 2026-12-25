use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::NO_FALLBACK;
use crate::descriptor::{Audience, Owner, Reply};

const WORKSPACE: &str = "The workspace to move in; the shown one when absent";
const WRAP: &str = "Go on from the other end when nothing is left on this side";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FocusDirection {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FocusDirectionParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = WORKSPACE)]
    pub workspace_id: Option<u64>,
    pub direction: FocusDirection,
    #[serde(default)]
    #[schemars(description = WRAP)]
    pub wrap: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FocusStepParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = WORKSPACE)]
    pub workspace_id: Option<u64>,
    #[serde(default)]
    #[schemars(description = WRAP)]
    pub wrap: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FocusTabParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "When given, the workspace that must hold the tab")]
    pub workspace_id: Option<u64>,
    pub tab_id: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FocusMoved {
    #[schemars(description = "Whether the focus moved; false when nothing is left on that side")]
    pub changed: bool,
    #[schemars(description = "The revision of the workspace's view")]
    pub revision: u64,
    #[schemars(description = "The tab the workspace now shows")]
    pub tab_id: u64,
    #[schemars(description = "The surface that now has the focus; null when the tab is empty")]
    pub surface_id: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReverseParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Only go back to a pane of this workspace")]
    pub workspace_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Skip the panes of this workspace")]
    pub not_workspace_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Only go back to a pane of this tab")]
    pub tab_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Skip the panes of this tab")]
    pub not_tab_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The cursor of the last answer, to go further back than it did. Without one, two calls in a row go to the last pane and back"
    )]
    pub cursor: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reversed {
    #[schemars(description = "Whether the focus went back; the other fields are absent when not")]
    pub reversed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Pass it to the next call to go one pane further back")]
    pub cursor: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The surface that has the focus again")]
    pub surface_id: Option<u64>,
}

macro_rules! step {
    ($name:ident, $method:literal, $summary:literal, $note:literal) => {
        method! {
            $name {
                name: $method,
                summary: $summary,
                owner: Owner::Worker,
                fallback: NO_FALLBACK,
                audience: Audience::Anyone,
                reply: Reply::Ready,
                ordered: true,
                notes: &[$note],
                params: FocusStepParams,
                result: FocusMoved,
                examples: [({"wrap": true} => {"changed": true, "revision": 48, "tab_id": 3, "surface_id": 9})],
            }
        }
    };
}

step!(
    FocusNextPane,
    "workspace.focus_next_pane",
    "Focus the pane after the focused one, in the tab the workspace shows.",
    "The tiled panes come first, in layout order, then the floating ones from back to front, without the minimized ones. A group counts as one pane, the one in front."
);
step!(
    FocusPreviousPane,
    "workspace.focus_previous_pane",
    "Focus the pane before the focused one, in the tab the workspace shows.",
    "It follows the order of workspace.focus_next_pane backwards."
);
step!(
    FocusNextTab,
    "workspace.focus_next_tab",
    "Show the tab after the shown one, with the pane that had its focus.",
    "The order is the one of the tab bar."
);
step!(
    FocusPreviousTab,
    "workspace.focus_previous_tab",
    "Show the tab before the shown one, with the pane that had its focus.",
    "The order is the one of the tab bar."
);

method! {
    FocusTab {
        name: "workspace.focus_tab",
        summary: "Show a tab, with the pane that had its focus.",
        owner: Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        ordered: true,
        params: FocusTabParams,
        result: FocusMoved,
        examples: [({"tab_id": 3} => {"changed": true, "revision": 48, "tab_id": 3, "surface_id": 9})],
    }
}

method! {
    FocusToward {
        name: "workspace.focus_direction",
        summary: "Focus the pane displayed on one side of the focused one, in the tab the workspace shows.",
        owner: Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        ordered: true,
        notes: &[
            "Floating panes count where they are drawn, without the minimized ones. The nearest pane that faces the focused one wins, then the one the caller visited last, then the one whose top left corner is closest. A pane that does not face it is taken only when none does.",
            "Moving to a pane that a zoomed one hides ends the zoom, and a floating pane comes to the front.",
        ],
        params: FocusDirectionParams,
        result: FocusMoved,
        examples: [({"direction": "left"} => {"changed": true, "revision": 48, "tab_id": 3, "surface_id": 7})],
    }
}

method! {
    Reverse {
        name: "focus_history.reverse",
        summary: "Focus the pane this user visited before the focused one, in any tab or workspace.",
        owner: Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        ordered: true,
        notes: &[
            "The server keeps the last 64 panes each user visited, until it stops. Every connection of one account, or of one paired device, shares them.",
            "A pane that closed is passed over. Going back counts as a visit too, so keep the cursor while the user repeats a key, and drop it as soon as they do anything else.",
        ],
        params: ReverseParams,
        result: Reversed,
        examples: [({} => {"reversed": true, "cursor": 12, "workspace_id": 1, "tab_id": 3, "surface_id": 7}), ({"cursor": 1} => {"reversed": false})],
    }
}
