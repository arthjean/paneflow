use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::availability::Availability;
use super::surface::SplitDirection;
use super::{NO_FALLBACK, NoParams};
use crate::descriptor::{Audience, Owner, Reply};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OpenRank {
    #[default]
    Default,
    Fallback,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenFormat {
    #[schemars(
        description = "Media types such as text/csv, image/*, or */*. Existing file extension claims are also accepted."
    )]
    pub types: Vec<String>,
    #[serde(default)]
    #[schemars(description = "Default claims come before fallback claims of the same specificity")]
    pub rank: OpenRank,
    #[serde(default)]
    #[schemars(description = "Whether one surface opens several files at once")]
    pub many: bool,
}

pub const MAX_OPEN_ITEMS: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OpenKind {
    File,
    Directory,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenItem {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<OpenKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenParams {
    #[schemars(length(min = 1, max = 4096))]
    pub items: Vec<OpenItem>,
    #[serde(default)]
    pub index: usize,
    #[schemars(description = "The visible surface to split. Uses the focused pane when absent.")]
    pub surface_id: Option<u64>,
    #[schemars(description = "The workspace to open in, or the active workspace when absent.")]
    pub workspace_id: Option<u64>,
    #[schemars(description = "Only try this variant, even without a matching type claim.")]
    pub with: Option<String>,
    pub direction: Option<SplitDirection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = crate::retry::KEY_DESCRIPTION)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Opened {
    pub surface_id: u64,
    pub variant: String,
    pub mime: String,
    pub revision: u64,
}

method! {
    OpenItems {
        name: "surface.open",
        summary: "Open files or directories in a surface chosen by media type.",
        owner: Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Async,
        ordered: true,
        notes: &["Only the selected item needs a readable absolute path. The winning surface is placed beside the opener and takes focus."],
        params: OpenParams,
        result: Opened,
        examples: [({"surface_id": 7, "items": [{"path": "/home/me/report.csv"}]} => {
            "surface_id": 9, "variant": "viewer.file", "mime": "text/csv", "revision": 45
        })],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SurfaceVariant {
    #[schemars(description = "Short name, unique in its type")]
    pub name: String,
    #[schemars(description = "Full name, <type>.<name>: what surface.create takes")]
    pub variant: String,
    pub title: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "JSON Schema of the options surface.create takes; absent when there are none"
    )]
    pub options_schema: Option<Value>,
    #[schemars(
        description = "The interfaces a client can show the surface with, the preferred one first. A client uses the first it knows, and a placeholder when it knows none"
    )]
    pub ui: Vec<String>,
    #[schemars(description = "What can be dragged out of the surface")]
    pub drag: Vec<String>,
    #[schemars(description = "What can be dropped on the surface, such as file or directory")]
    pub drop: Vec<String>,
    #[schemars(description = "The files the variant opens")]
    pub open: Vec<OpenFormat>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DragCell {
    #[schemars(description = "Column in the pane, starting at zero")]
    pub column: u16,
    #[schemars(description = "Row in the pane, starting at zero")]
    pub row: u16,
}

pub const ERR_DRAG_REFUSED: i64 = -32064;
pub const INLINE_DATA: &str = "Small content such as text, base64 encoded. At most 64 KiB in total for all the items of one drag, once decoded";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DragParams {
    pub at: DragCell,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DragItem {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Absolute path. Pass this to a target only if its host_id matches the source's"
    )]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = INLINE_DATA)]
    pub data: Option<String>,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "One-use source reference for data.connect. This reference is private to the source"
    )]
    pub reference: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Dragged {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<DragItem>,
}

pub fn drag_method() -> SurfaceMethod {
    SurfaceMethod {
        description: "Prepare the displayed file or folder under a cell for a drag.".into(),
        input_schema: serde_json::json!(schemars::schema_for!(DragParams)),
        output_schema: serde_json::json!(schemars::schema_for!(Dragged)),
        actions: Vec::new(),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SurfaceAction {
    #[schemars(description = "Name of the action, unique in its method")]
    pub name: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Words a search also matches, separated by spaces")]
    pub keywords: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The arguments the action gives its method; absent when none")]
    pub args: Option<Map<String, Value>>,
    #[serde(default)]
    #[schemars(description = "Whether holding the key repeats the action")]
    pub repeats: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SurfaceMethod {
    pub description: String,
    #[schemars(description = "JSON Schema of the args of surface.call")]
    pub input_schema: Value,
    #[schemars(description = "JSON Schema of what surface.call returns")]
    pub output_schema: Value,
    #[schemars(description = "What a person can run from a menu or a key with this method")]
    pub actions: Vec<SurfaceAction>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SurfaceApi {
    pub methods: BTreeMap<String, SurfaceMethod>,
    #[schemars(
        description = "The JSON Schema of the payload of each event a surface sends, by event name"
    )]
    pub events: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SurfaceType {
    pub name: String,
    pub title: String,
    pub description: String,
    #[schemars(
        description = "Whether a surface of this type is a process the server runs. Without one, the type says when the surface ends"
    )]
    pub process: bool,
    #[schemars(
        description = "Whether a sandboxed pane may create one, which then stays in the same sandbox. When false such a pane is refused"
    )]
    pub sandbox: bool,
    #[schemars(description = "Optional abilities of the type, by name")]
    pub features: Vec<String>,
    #[schemars(description = "The ways to create the type; the first one is the default")]
    pub variants: Vec<SurfaceVariant>,
    pub api: SurfaceApi,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The configured plugin that offers the type, when a plugin provides it"
    )]
    pub plugin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Why the type can make no surface now; absent while it can. Its surfaces keep their place and come back with it"
    )]
    pub availability: Option<Availability>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SurfaceTypeList {
    #[schemars(
        description = "Rises by one each time a type is added, replaced or removed, or its availability changes"
    )]
    pub generation: u64,
    pub types: Vec<SurfaceType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Identifies the machine and account the surfaces run as. Servers that see the same files report the same value. Left out when it is not known"
    )]
    pub host_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateParams {
    #[schemars(
        description = "Full name of the variant, such as terminal.shell; a type name alone means its first variant"
    )]
    pub variant: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Checked against the options_schema of the variant. For terminal.shell, command can be a line of shell input or a list of the program and its arguments. Choose shell none to run the list directly."
    )]
    pub options: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Name of the surface, cut after 64 characters")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Create it beside this surface; the shown tab's first pane when absent"
    )]
    pub surface_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Split the pane this way: horizontal stacks the panes, vertical puts them side by side. Absent adds a pane to the group of the other surface"
    )]
    pub direction: Option<SplitDirection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = crate::retry::KEY_DESCRIPTION)]
    pub idempotency_key: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "Create it outside every tab: it runs and is listed, and surface.place shows it. Exclusive with direction"
    )]
    pub detached: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The workspace of a detached surface; the one of surface_id, else the active one, when absent. Only with detached"
    )]
    pub workspace_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The host to run the surface on, as the ID of a record from hosts.list. The surface appears in this layout and the host's server runs it. Leave it out to run it on this server"
    )]
    pub host: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Created {
    pub surface_id: u64,
    #[schemars(description = "The new pane; null for a detached surface")]
    pub pane_id: Option<u64>,
    #[schemars(description = "The tab that shows it; null for a detached surface")]
    pub tab_id: Option<u64>,
    pub workspace_id: u64,
    #[schemars(description = "The revision of the workspace's view once the surface exists")]
    pub revision: u64,
    #[serde(rename = "type")]
    pub type_name: String,
    #[schemars(description = "Full name of the variant")]
    pub variant: String,
    #[schemars(description = "The terminal session bound to the surface, or null")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The host the surface runs on, as the ID of a record from hosts.list. Left out when it runs on this server"
    )]
    pub host: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SurfaceIdParams {
    pub surface_id: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CallParams {
    pub surface_id: u64,
    #[schemars(description = "Name of a method of the surface's type, such as send_text")]
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Checked against the input_schema of the method")]
    pub args: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The run this call is meant for, as surface.describe gave it. When the surface runs a later program, the call is refused with reason program_replaced and nothing runs"
    )]
    pub run: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DetachParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "When given, the workspace that must hold the surface")]
    pub workspace_id: Option<u64>,
    pub surface_id: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Detached {
    pub surface_id: u64,
    pub workspace_id: u64,
    #[schemars(description = "The revision of the workspace's view without the surface")]
    pub revision: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlaceParams {
    #[schemars(description = "A detached surface")]
    pub surface_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Show it beside this surface; in a new tab when absent. Exclusive with workspace_id"
    )]
    pub beside: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Split the pane of beside this way: horizontal stacks the panes, vertical puts them side by side. Absent adds a pane to its group"
    )]
    pub direction: Option<SplitDirection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The workspace of the new tab; the surface's own workspace when absent"
    )]
    pub workspace_id: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(description = "Also give it the focus of its tab")]
    pub focus: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Placed {
    pub surface_id: u64,
    pub pane_id: u64,
    pub tab_id: u64,
    pub workspace_id: u64,
    #[schemars(description = "The revision of the workspace's view with the surface")]
    pub revision: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SurfaceDetailsList {
    #[schemars(
        description = "The surfaces of the tabs in order, then the detached ones, the oldest first"
    )]
    pub surfaces: Vec<SurfaceDetails>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    #[default]
    Tiled,
    Floating,
    Detached,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SurfaceDetails {
    pub surface_id: u64,
    pub workspace_id: u64,
    #[schemars(
        description = "Where the surface is: in the split tree of a tab, in a floating window, or detached, outside every tab. A detached surface keeps running and is saved with its workspace until it is closed or placed"
    )]
    pub placement: Placement,
    #[schemars(description = "The tab that shows it; null when it is detached")]
    pub tab_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The floating window that holds the pane; absent when it is tiled")]
    pub layer_id: Option<u64>,
    #[schemars(description = "The pane's place in the split tree; null when it is detached")]
    pub slot_id: Option<u64>,
    #[schemars(description = "The pane that holds it; null when it is detached")]
    pub pane_id: Option<u64>,
    #[serde(rename = "type")]
    pub type_name: String,
    #[schemars(description = "Full name of the variant")]
    pub variant: String,
    #[schemars(
        description = "The name of the surface, or the short name of its variant when it has none"
    )]
    pub label: String,
    pub ui: Vec<String>,
    pub drag: Vec<String>,
    pub drop: Vec<String>,
    #[schemars(description = "Whether the surface runs or is starting")]
    pub live: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Why the surface cannot take calls or input now; absent while it can. Keep it in its place and show the reason"
    )]
    pub availability: Option<Availability>,
    #[schemars(description = "The client that owns the surface's size, or null")]
    pub owner: Option<String>,
    #[schemars(description = "The terminal session bound to the surface, or null")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The host the surface runs on, as the ID of a record from hosts.list. Left out when it runs on this server"
    )]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Identifies the machine and account the surface runs as. When it equals the host_id of your local server, the surface sees the same files you do. Left out when it is not known"
    )]
    pub host_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Described {
    pub surface: SurfaceDetails,
    pub api: SurfaceApi,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Names the program that runs the surface now and changes each time it starts again. Left out for a terminal and while nothing runs"
    )]
    pub run: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AvailableAction {
    #[schemars(description = "The method surface.call runs for this action")]
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Map<String, Value>>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(description = "The keys that run it now")]
    pub keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "For an option that is on or off, its state")]
    pub checked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Why the action cannot run now; absent when it can")]
    pub disabled_reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AvailableActions {
    pub actions: Vec<AvailableAction>,
}

method! {
    ListTypes {
        name: "surface_type.list",
        summary: "List the types of surface the server can create, with their variants, options, methods, events and interfaces.",
        owner: Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: NoParams,
        result: SurfaceTypeList,
        examples: [({} => {
            "generation": 2,
            "types": [{
                "name": "document",
                "title": "Document",
                "description": "Shows a Markdown file.",
                "process": false,
                "sandbox": false,
                "features": [],
                "variants": [{
                    "name": "markdown",
                    "variant": "document.markdown",
                    "title": "Markdown",
                    "description": "Shows a Markdown file and follows its changes.",
                    "options_schema": {"type": "object", "required": ["path"], "properties": {"path": {"type": "string"}}},
                    "ui": ["document", "terminal"],
                    "drag": [],
                    "drop": [],
                    "open": [{"types": ["text/markdown", "md", "markdown"], "rank": "default", "many": false}]
                }],
                "api": {"methods": {}, "events": {}}
            }]
        })],
    }
}

method! {
    Create {
        name: "surface.create",
        summary: "Create a surface of any type in a new pane.",
        owner: Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Async,
        ordered: true,
        notes: &[
            "The answer comes once the surface runs. A surface that cannot start is not created. A type whose availability says it is unavailable refuses with the code surface_unavailable.",
            "A sandboxed pane creates only the types whose sandbox field is true, and brings back only a surface that stays in its sandbox. It cannot create one on a host.",
            "With host, the variant, its options and paths are those of the host. A host that is unknown, cannot be reached or lacks the type creates nothing, and the error says why.",
            "The terminal.shell options also accept initial theme colors. An explicit but invalid working directory falls back to the account directory outside a sandbox or worktree. Strings and numbers set environment variables, while false or null remove a variable before Paneflow supplies its managed environment.",
        ],
        params: CreateParams,
        result: Created,
        examples: [({"variant": "document.markdown", "options": {"path": "/home/me/project/README.md"}, "surface_id": 7, "direction": "vertical"} => {
            "surface_id": 9,
            "pane_id": 10,
            "tab_id": 3,
            "workspace_id": 1,
            "revision": 43,
            "type": "document",
            "variant": "document.markdown",
            "session": "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6"
        })],
    }
}

method! {
    DetachSurface {
        name: "surface.detach",
        summary: "Take a surface out of its tab without ending it. Its program keeps running, and surface.place shows it again.",
        owner: Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        ordered: true,
        notes: &[
            "A detached surface is saved with its workspace. It ends when it is closed, when its workspace closes, or when its program does; its record then stays until it is closed. Close one with surface.close.",
            "A tab that loses its last surface closes. The workspace stays, even with nothing left to show. Detaching a detached surface changes nothing.",
        ],
        params: DetachParams,
        result: Detached,
        examples: [({"surface_id": 7} => {"surface_id": 7, "workspace_id": 1, "revision": 44})],
    }
}

method! {
    PlaceSurface {
        name: "surface.place",
        summary: "Show a detached surface in a tab: beside another surface, or in a new tab.",
        owner: Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        ordered: true,
        notes: &[
            "A surface that a tab already shows is refused. The place_surface op of layout.apply also places one in a floating window.",
        ],
        params: PlaceParams,
        result: Placed,
        examples: [({"surface_id": 7, "beside": 9, "direction": "vertical"} => {
            "surface_id": 7, "pane_id": 12, "tab_id": 3, "workspace_id": 1, "revision": 45
        })],
    }
}

method! {
    ListWorkspaceSurfaces {
        name: "workspace.list_surfaces",
        summary: "List every surface of one workspace, the detached ones included, with where it is, its type and its owner.",
        owner: Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: super::workspace::WorkspaceIdParams,
        result: SurfaceDetailsList,
        examples: [({"workspace_id": 1} => {"surfaces": [{
            "surface_id": 7,
            "workspace_id": 1,
            "placement": "detached",
            "tab_id": null,
            "slot_id": null,
            "pane_id": null,
            "type": "terminal",
            "variant": "terminal.shell",
            "label": "build",
            "ui": ["terminal"],
            "drag": [],
            "drop": ["file", "directory"],
            "live": true,
            "owner": "client-2",
            "session": "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6"
        }]})],
    }
}

method! {
    CallSurface {
        name: "surface.call",
        summary: "Call a method of a surface, as its type declares it.",
        owner: Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Async,
        notes: &[
            "surface.describe lists the methods of a surface. Calls sent without waiting for an answer may run at the same time.",
            "A call waits for a surface that is starting. One to an unavailable surface fails at once with the code surface_unavailable, and data is its availability.",
            super::terminal::PROGRAM_HAS_ENDED,
            "A type answers a few requests at once. Past that a call is refused with the reason busy, and a call that is not answered in time ends with the code timeout.",
        ],
        params: CallParams,
        result: Value,
        examples: [({"surface_id": 7, "method": "send_keystroke", "args": {"keystroke": "ctrl-c"}} => {"sent": true})],
    }
}

method! {
    DescribeSurface {
        name: "surface.describe",
        summary: "Describe one surface: where it is, its type, and the methods and events it has.",
        owner: Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: SurfaceIdParams,
        result: Described,
        examples: [({"surface_id": 9} => {
            "surface": {
                "surface_id": 9,
                "workspace_id": 1,
                "placement": "tiled",
                "tab_id": 3,
                "slot_id": 11,
                "pane_id": 10,
                "type": "document",
                "variant": "document.markdown",
                "label": "markdown",
                "ui": ["document"],
                "drag": [],
                "drop": [],
                "live": true,
                "owner": null,
                "session": null
            },
            "api": {"methods": {}, "events": {}}
        })],
    }
}

method! {
    ListSurfaceActions {
        name: "surface.actions",
        summary: "List what a person can do in a surface now, with the keys that do it.",
        owner: Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: SurfaceIdParams,
        result: AvailableActions,
        examples: [({"surface_id": 7} => {"actions": [{
            "method": "reset",
            "title": "Reset Terminal",
            "category": "Pane",
            "keys": ["ctrl-shift-r"]
        }]})],
    }
}
