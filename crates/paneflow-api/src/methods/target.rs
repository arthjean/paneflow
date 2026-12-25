use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::NO_FALLBACK;
use crate::descriptor::{Audience, Owner, Reply};

pub const NAMED_BY_SESSION: &str = "name a session outside the layout by session:<id>";

const FORMS: &str = "A query is tried in this order and stops at the first step that matches: the exact id, the label ignoring case, the start of a label, then the last 4 to 32 hexadecimal digits of the id of a session or a client. A label found in any workspace comes before the start of one. A query made only of digits is an id, else a whole label, and nothing else: 13 never means 1300 rows once the surface 13 is gone.";
const EXPLICIT: &str = "workspace:3, tab:4, surface:5, session:<id> and client:<id> are only tried as full ids. position:2 is only a position, counted from 1. cmdline:<text> and cwd:<path> name surfaces by their program and their folder.";
const NUMBERS: &str = "The surface_id surface.list gives a session outside the layout is only its place in that list. It names nothing here: use session:<id>.";
const POSITIONS: &str = "A workspace is counted in the list of workspaces, a tab in one workspace, a surface in one tab: those of the scope, else those of the caller, else those shown.";
const PLACES: &str = "At each step, a caller with a workspace finds what is there first, then what is in the other workspaces. With scope, nothing outside it is searched.";
const REFUSED: &str = "Fails with bad_request when kinds is empty, repeats a kind or mixes client with another kind, when scope is sent with the kind workspace, when scope.tab is sent with a kind other than surface, or when a text contains a control character.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    Workspace,
    Tab,
    Surface,
    Client,
}

impl TargetKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::Tab => "tab",
            Self::Surface => "surface",
            Self::Client => "client",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TargetStatus {
    Resolved,
    NotFound,
    Ambiguous,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TargetForm {
    Label,
    Position,
    Id,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TargetContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The workspace of the caller, used when surface_id is absent or names nothing"
    )]
    pub workspace_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The surface of the caller. Its workspace is the workspace of the caller"
    )]
    pub surface_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The client of the caller, which an empty client query selects")]
    pub client_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TargetScope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The only workspace to search, named like a query. The full id of a surface or a session names the workspace that holds it. Empty for the workspace of the caller, or for every workspace when the caller has none. Clients are limited to those attached to it"
    )]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The only tab to search, named like a query. Empty for the tab of the caller, or for the tab shown"
    )]
    pub tab: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResolveParams {
    #[schemars(
        description = "What a query may name. client is only allowed alone",
        length(min = 1)
    )]
    pub kinds: Vec<TargetKind>,
    #[schemars(
        description = "The names to look up. An empty one asks for the default: the surface of the caller, its tab or its workspace, or without a caller what is shown"
    )]
    pub queries: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Where the caller is. When absent, the pane the server knows the caller runs in. An empty object means nowhere, so every workspace counts the same. Ids that no longer exist are ignored"
    )]
    pub context: Option<TargetContext>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<TargetScope>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TargetCandidate {
    pub kind: TargetKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The workspace, or the one that holds the tab or the surface. Absent for a client and for a session of no workspace"
    )]
    pub workspace_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The tab, or the one that holds the surface. Absent for a detached surface"
    )]
    pub tab_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The floating window that holds the surface; absent in the tiled layout"
    )]
    pub layer_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The surface. Absent for a session outside the layout, which session names"
    )]
    pub surface_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The session a surface shows; absent while it runs nothing")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[schemars(description = "Its label, empty when it has none")]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Its position from 1 in what holds it; absent when it has none")]
    pub ordinal: Option<u64>,
    #[serde(rename = "where")]
    #[schemars(
        description = "Where it is, to show to a person: tab 2 of api, or the program of a client. Not meant to be parsed, and may be empty"
    )]
    pub place: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TargetResult {
    #[schemars(description = "The query exactly as it was sent")]
    pub query: String,
    pub status: TargetStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "What the query names, only when status is resolved")]
    pub target: Option<TargetCandidate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Why nothing was chosen, to show to a person")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(description = "Every match, when status is ambiguous")]
    pub candidates: Vec<TargetCandidate>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResolveResult {
    #[schemars(description = "One result for each query, in the order of queries")]
    pub results: Vec<TargetResult>,
}

method! {
    Resolve {
        name: "target.resolve",
        summary: "Look up workspaces, tabs, surfaces or clients by id, label or position; each query says whether it names one thing, nothing or several.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        notes: &[FORMS, EXPLICIT, NUMBERS, POSITIONS, PLACES, REFUSED],
        params: ResolveParams,
        result: ResolveResult,
        examples: [
            ({"kinds": ["surface"], "queries": ["tests"]} => {"results": [{"query": "tests", "status": "resolved", "target": {"kind": "surface", "workspace_id": 3, "tab_id": 4, "surface_id": 7, "session": "123e4567-e89b-42d3-a456-426614174000", "label": "tests", "ordinal": 2, "where": "tab 1 of api"}}]}),
            ({"kinds": ["tab"], "queries": ["position:9"], "scope": {"workspace": "api"}} => {"results": [{"query": "position:9", "status": "not_found", "reason": "no tab is at position 9"}]}),
        ],
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CompleteParams {
    #[schemars(
        description = "What to complete, with the rules of target.resolve. Completions come in this order",
        length(min = 1)
    )]
    pub kinds: Vec<TargetKind>,
    #[serde(default)]
    #[schemars(
        description = "The text typed so far, ignoring case for labels. Empty for everything"
    )]
    pub prefix: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Where the caller is, as in target.resolve. Without a scope, only its workspace offers tabs and surfaces"
    )]
    pub context: Option<TargetContext>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<TargetScope>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TargetCompletion {
    #[schemars(description = "The text to offer, which target.resolve accepts")]
    pub value: String,
    pub form: TargetForm,
    pub target: TargetCandidate,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CompleteResult {
    #[schemars(description = "Every match; empty when nothing matches or a scope names nothing")]
    pub completions: Vec<TargetCompletion>,
}

method! {
    Complete {
        name: "target.complete",
        summary: "List the labels, positions and ids that start with a text, to complete a name as someone types it.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        notes: &[
            "Within a kind, labels come first in alphabetical order, then positions, then ids. One thing can appear once for each form.",
            "The id offered for a session outside the layout or a client is its last six hexadecimal digits, or more when those are only digits.",
            REFUSED,
        ],
        params: CompleteParams,
        result: CompleteResult,
        examples: [({"kinds": ["workspace"], "prefix": "a"} => {"completions": [{"value": "api", "form": "label", "target": {"kind": "workspace", "workspace_id": 3, "label": "api", "ordinal": 1, "where": ""}}]})],
    }
}
