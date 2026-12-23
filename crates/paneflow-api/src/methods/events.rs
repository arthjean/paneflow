use std::collections::BTreeSet;
use std::sync::LazyLock;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::NO_FALLBACK;
use crate::descriptor::{Audience, Owner, Reply};

pub const LAYOUT_EVENT_TYPES: &[&str] = &[
    "workspace.created",
    "workspace.closed",
    "workspace.renamed",
    "workspace.selected",
    "tab.created",
    "tab.closed",
    "tab.renamed",
    "tab.selected",
    "pane.created",
    "pane.closed",
    "pane.focused",
    "surface.created",
    "surface.closed",
    "surface.renamed",
    "layout.changed",
    "layout.resync",
];

pub const WORKSPACE_VIEW_CHANGED: &str = "workspace_view_changed";
pub const WORKSPACES_CHANGED: &str = "workspaces_changed";

pub fn is_structural_event_type(kind: &str) -> bool {
    is_layout_event_type(kind) || matches!(kind, WORKSPACE_VIEW_CHANGED | WORKSPACES_CHANGED)
}

pub const TERMINAL_EVENT_TYPES: &[&str] = &[
    "terminal.cwd_changed",
    "terminal.title_changed",
    "terminal.bell",
    "terminal.exited",
    "terminal.started",
    "terminal.restarted",
    "terminal.foreground_changed",
    "terminal.program_status_changed",
    "terminal.resume_record_changed",
];

pub const AGENT_PROJECTION: &str = "agent.projection";
pub const USAGE_CHANGED: &str = "usage.changed";
pub const AGENT_EVENT_TYPES: &[&str] = &["agent.state_changed", AGENT_PROJECTION];

pub const CLIENT_PERFORM: &str = "client.perform";
pub const CLIENT_ACTION: &str = "client_action";
pub const CLIENT_SHOWN: &str = "client_shown";
pub const HOSTS_CHANGED: &str = "hosts_changed";
pub const SURFACE_OWNER_CHANGED: &str = "surface_owner_changed";
pub const EVENT_DROPPED: &str = "event_dropped";
pub const SURFACE_EVENT: &str = "surface_event";
pub const AGENT_CHANGED: &str = "agent_changed";

const SERVER_EVENT_TYPES: &[&str] = &[
    CLIENT_PERFORM,
    CLIENT_ACTION,
    CLIENT_SHOWN,
    HOSTS_CHANGED,
    SURFACE_OWNER_CHANGED,
    EVENT_DROPPED,
];
const FOLLOW_END: &str = "end";
const AGENT_FOLLOW_FRAMES: &[&str] = &["snapshot", "event", "usage", FOLLOW_END];
const PROMPT_FOLLOW_FRAMES: &[&str] = &["requested", "ended", FOLLOW_END];

fn logged_event_types() -> impl Iterator<Item = &'static str> {
    [
        LAYOUT_EVENT_TYPES,
        &[WORKSPACE_VIEW_CHANGED, WORKSPACES_CHANGED, USAGE_CHANGED],
        TERMINAL_EVENT_TYPES,
        AGENT_EVENT_TYPES,
        super::config::CONFIG_EVENT_TYPES,
    ]
    .into_iter()
    .flatten()
    .copied()
}

pub fn is_logged_event_type(kind: &str) -> bool {
    logged_event_types().any(|logged| logged == kind)
}

pub fn attached_event_name(logged: &str) -> &str {
    if logged.starts_with("terminal.") {
        SURFACE_EVENT
    } else if AGENT_EVENT_TYPES.contains(&logged) {
        AGENT_CHANGED
    } else {
        logged
    }
}

pub fn client_events() -> BTreeSet<(&'static str, Option<&'static str>)> {
    let attached = logged_event_types().map(|logged| (attached_event_name(logged), Some(logged)));
    let followed = [
        ("agent.follow", AGENT_FOLLOW_FRAMES),
        ("prompt.follow", PROMPT_FOLLOW_FRAMES),
    ]
    .into_iter()
    .flat_map(|(stream, frames)| frames.iter().map(move |frame| (stream, Some(*frame))));
    let logged = logged_event_types()
        .chain([FOLLOW_END])
        .map(|logged| ("events.follow", Some(logged)));
    SERVER_EVENT_TYPES
        .iter()
        .map(|name| (*name, None))
        .chain(attached)
        .chain(followed)
        .chain(logged)
        .collect()
}

pub fn is_client_event(name: &str, payload: &serde_json::Value) -> bool {
    static EVENTS: LazyLock<BTreeSet<(&str, Option<&str>)>> = LazyLock::new(client_events);
    EVENTS.contains(&(name, payload["type"].as_str())) || EVENTS.contains(&(name, None))
}

pub fn is_layout_event_type(kind: &str) -> bool {
    LAYOUT_EVENT_TYPES.contains(&kind)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EventIds {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The terminal session id the host assigned")]
    pub session: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Event {
    #[schemars(
        description = "Position in the worker's log: consecutive from 1 for a worker start"
    )]
    pub seq: u64,
    #[schemars(description = "Milliseconds since the Unix epoch when the worker appended it")]
    pub ts: u64,
    #[serde(rename = "type")]
    #[schemars(description = "A dotted event type, such as terminal.exited or pane.created")]
    pub kind: String,
    #[serde(flatten)]
    pub ids: EventIds,
    pub data: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FollowParams {
    #[schemars(
        description = "Replay the events after this seq first; refused with an evicted error when they left the ring"
    )]
    pub since: Option<u64>,
    #[schemars(
        description = "The epoch since belongs to; a different epoch is refused with an evicted error"
    )]
    pub epoch: Option<String>,
    #[schemars(description = "Only send these types: exact names or a family such as terminal.*")]
    pub types: Option<Vec<String>>,
    #[schemars(description = "Only send events about this layout workspace id")]
    pub workspace_id: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FollowingKind {
    Following,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FollowHeader {
    #[serde(rename = "type")]
    pub kind: FollowingKind,
    #[schemars(
        description = "The seq of the last event appended before the stream opened, 0 when none"
    )]
    pub seq: u64,
    #[schemars(description = "Names this worker start; a new epoch restarts seq at 1")]
    pub epoch: String,
}

method! {
    Follow {
        name: "events.follow",
        summary: "Stream the worker's numbered event log: a following header, then every event with consecutive seq values, keepalive frames when quiet, and an end frame when the worker closes the stream. A since that left the ring, or an epoch from another worker start, is refused with -32040 and data {reason: evicted, seq, epoch}.",
        owner: Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Stream,
        params: FollowParams,
        result: FollowHeader,
        examples: [({"types": ["terminal.*", "pane.closed"]} => {"type": "following", "seq": 41, "epoch": "1a2b-19a7c3f0e00-0"})],
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PublishedEvent {
    #[serde(rename = "type")]
    #[schemars(
        description = "A layout event type: workspace.*, tab.*, pane.*, surface.* or layout.*"
    )]
    pub kind: String,
    #[serde(flatten)]
    pub ids: EventIds,
    #[serde(default)]
    pub data: serde_json::Map<String, serde_json::Value>,
}
