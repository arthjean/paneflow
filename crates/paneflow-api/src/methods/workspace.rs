use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    EnvMap, LayoutDocument, ManagedWorktreeSpec, NO_FALLBACK, NoParams, SpaceRef, SurfaceProfile,
    WINDOW, WorktreeRequestSpec,
};
use crate::descriptor::{Audience, Gate, Reply};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceRow {
    #[serde(default)]
    #[schemars(description = "The workspace's stable id, the one workspace.view takes")]
    pub workspace_id: u64,
    #[serde(default)]
    #[schemars(description = "The revision of the workspace's view, as workspace.view returns it")]
    pub revision: u64,
    pub index: usize,
    pub title: String,
    pub cwd: String,
    pub panes: usize,
    pub active: bool,
    pub space: Option<SpaceRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceList {
    pub workspaces: Vec<WorkspaceRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CurrentWorkspace {
    pub index: usize,
    pub title: String,
    pub cwd: String,
    pub panes: usize,
    pub space: Option<SpaceRef>,
    pub layout: Option<LayoutDocument>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CreateParams {
    #[schemars(description = "Workspace title", extend("default" = "Terminal"))]
    pub name: Option<String>,
    #[schemars(description = "Space by name or id; the active space when absent")]
    pub space: Option<String>,
    #[schemars(description = "Directory of the first pane; it must exist")]
    pub cwd: Option<String>,
    pub layout: Option<LayoutDocument>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Created {
    pub index: usize,
    pub title: String,
    pub panes: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct IndexParams {
    #[schemars(required, description = "Zero-based workspace index")]
    pub index: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Selected {
    pub selected: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Closed {
    pub closed: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RestoreLayoutParams {
    #[schemars(required, description = "Holds between 1 and 32 panes")]
    pub layout: Option<LayoutDocument>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Restored {
    pub restored: bool,
    pub panes: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PaneSpec {
    pub cwd: Option<String>,
    pub command: Option<String>,
    pub prompt: Option<String>,
    pub env: Option<EnvMap>,
    pub profile: Option<SurfaceProfile>,
    pub focus: Option<bool>,
    pub label: Option<String>,
    #[schemars(description = "Alias of label")]
    pub name: Option<String>,
    pub managed_worktree: Option<ManagedWorktreeSpec>,
    #[schemars(
        description = "Create or reuse a Paneflow worktree for this pane, which then starts in it; exclusive with managed_worktree"
    )]
    pub worktree: Option<WorktreeRequestSpec>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UpParams {
    #[schemars(description = "Workspace title", extend("default" = "Workspace"))]
    pub name: Option<String>,
    pub space: Option<String>,
    #[schemars(description = "Layout preset", extend("default" = "even_h"))]
    pub layout: Option<String>,
    #[schemars(length(min = 1))]
    pub panes: Vec<PaneSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Opened {
    pub index: usize,
    pub title: String,
    pub panes: usize,
    pub surface_ids: Vec<u64>,
    pub labels: Vec<Option<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "What preparing the worktrees reported: files copied, a setup that failed"
    )]
    pub notices: Vec<String>,
}

method! {
    List {
        name: "workspace.list",
        summary: "List every workspace with its stable id, the revision of its view, its title, directory, pane count and space.",
        owner: WINDOW,
        fallback: NO_FALLBACK,
        gate: Gate::Open,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        capabilities: true,
        params: NoParams,
        result: WorkspaceList,
        examples: [({} => {"workspaces": [{
            "workspace_id": 1,
            "revision": 42,
            "index": 0,
            "title": "paneflow",
            "cwd": "/home/me/dev/paneflow",
            "panes": 2,
            "active": true,
            "space": null
        }]})],
    }
}

method! {
    Current {
        name: "workspace.current",
        summary: "Describe the shown workspace with its layout document, or null when none is shown.",
        owner: WINDOW,
        fallback: NO_FALLBACK,
        gate: Gate::Open,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        capabilities: true,
        params: NoParams,
        result: Option<CurrentWorkspace>,
        examples: [({} => {
            "index": 0,
            "title": "paneflow",
            "cwd": "/home/me/dev/paneflow",
            "panes": 1,
            "space": null,
            "layout": {"type": "pane", "surfaces": [{"surface_type": "terminal", "name": "shell"}]}
        })],
    }
}

method! {
    Create {
        name: "workspace.create",
        summary: "Open a workspace with one terminal, or with a layout document.",
        owner: crate::descriptor::Owner::Worker,
        fallback: NO_FALLBACK,
        gate: Gate::OrchestrationWhenSpawning,
        audience: Audience::Anyone,
        reply: Reply::Async,
        capabilities: true,
        params: CreateParams,
        result: Created,
        examples: [({"name": "review"} => {"index": 1, "title": "review", "panes": 1})],
    }
}

method! {
    Select {
        name: "workspace.select",
        summary: "Show the workspace at an index.",
        owner: crate::descriptor::Owner::Worker,
        fallback: NO_FALLBACK,
        gate: Gate::Open,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        capabilities: true,
        ordered: true,
        params: IndexParams,
        result: Selected,
        examples: [({"index": 1} => {"selected": 1})],
    }
}

method! {
    Close {
        name: "workspace.close",
        summary: "Close the workspace at an index; the last workspace cannot be closed. Fails conflict with data {reason: unsaved, tab_ids, files} when a Paneflow window holds unsaved files in one of its tabs, and nothing closes.",
        owner: crate::descriptor::Owner::Worker,
        fallback: NO_FALLBACK,
        gate: Gate::Open,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        capabilities: true,
        ordered: true,
        params: IndexParams,
        result: Closed,
        examples: [({"index": 1} => {"closed": 1})],
    }
}

method! {
    RestoreLayout {
        name: "workspace.restore_layout",
        summary: "Conform the shown tab to a layout document, reusing its panes.",
        owner: crate::descriptor::Owner::Worker,
        fallback: NO_FALLBACK,
        gate: Gate::OrchestrationWhenSpawning,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        capabilities: true,
        params: RestoreLayoutParams,
        result: Restored,
        examples: [({"layout": {"type": "split", "direction": "vertical", "children": [
            {"type": "pane", "surfaces": [{}]},
            {"type": "pane", "surfaces": [{}]}
        ]}} => {"restored": true, "panes": 2})],
    }
}

method! {
    Up {
        name: "workspace.up",
        summary: "Open a workspace from pane specs, each with its own directory, command or prompt.",
        owner: crate::descriptor::Owner::Worker,
        fallback: NO_FALLBACK,
        gate: Gate::OrchestrationWhenSpawning,
        audience: Audience::Anyone,
        reply: Reply::Async,
        capabilities: true,
        params: UpParams,
        result: Opened,
        examples: [({"name": "agents", "panes": [{"label": "api"}, {"label": "web"}]} => {
            "index": 1,
            "title": "agents",
            "panes": 2,
            "surface_ids": [11, 12],
            "labels": ["api", "web"]
        })],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceIdParams {
    #[schemars(description = "The workspace's stable id, as workspace.list gives it")]
    pub workspace_id: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModelWorkspace(pub serde_json::Map<String, serde_json::Value>);

impl JsonSchema for ModelWorkspace {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ModelWorkspace".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "object",
            "description": "The workspace as the layout model holds it, with every tab, split, pane and surface definition; a client that renders the workspace reads it"
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewSurface {
    pub surface_id: u64,
    #[schemars(description = "terminal or markdown")]
    pub kind: String,
    #[schemars(description = "The name the user gave the surface, or null")]
    pub name: Option<String>,
    #[schemars(description = "The client that owns the surface's size, or null")]
    pub owner: Option<String>,
    #[schemars(description = "The terminal session bound to the surface, or null")]
    pub session: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewPane {
    pub pane_id: u64,
    pub active_surface_id: Option<u64>,
    #[schemars(description = "Whether the pane belongs to the detached inventory")]
    pub detached: bool,
    pub surfaces: Vec<ViewSurface>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewChild {
    #[schemars(description = "The share of the split this child takes, between 0 and 1")]
    pub ratio: f32,
    pub node: ViewNode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ViewNode {
    Pane {
        pane_id: u64,
    },
    Split {
        split_id: u64,
        #[schemars(description = "horizontal or vertical")]
        direction: String,
        children: Vec<ViewChild>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewTab {
    pub tab_id: u64,
    pub name: Option<String>,
    pub focused_pane_id: Option<u64>,
    pub zoomed_pane_id: Option<u64>,
    #[schemars(description = "The split tree of the tab, or null for an empty tab")]
    pub root: Option<ViewNode>,
    pub panes: Vec<ViewPane>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceView {
    #[schemars(
        description = "Rises with every change of the workspace's structure, above every revision a previous server start served; titles, program status and agent state never raise it"
    )]
    pub revision: u64,
    pub workspace_id: u64,
    pub title: String,
    pub active_tab_id: Option<u64>,
    pub tabs: Vec<ViewTab>,
    pub layout: ModelWorkspace,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DetachedInventory {
    pub workspace_id: u64,
    #[schemars(description = "The inventory revision, independent of the visible workspace view")]
    pub revision: u64,
    pub panes: Vec<ViewPane>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EventScope {
    #[default]
    Workspace,
    All,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttachAllParams {
    #[schemars(
        description = "workspace sends the structural events of every workspace; all also sends every surface's events",
        extend("default" = "workspace")
    )]
    #[serde(default)]
    pub event_scope: EventScope,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceAttached {
    #[schemars(
        description = "The workspaces this client is now attached to, or null when attached to all"
    )]
    pub workspace_ids: Option<Vec<u64>>,
    pub event_scope: EventScope,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BootstrapParams {
    #[schemars(
        description = "The workspace to return the view of; the active workspace when it is absent or names no workspace"
    )]
    pub preferred_workspace_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BootstrapTicket {
    pub surface_id: u64,
    pub session: String,
    #[schemars(description = "A one-time data ticket for /api/data, valid 60 s")]
    pub ticket: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Bootstrap {
    #[schemars(description = "The server's status, as host.status answers it")]
    pub status: serde_json::Value,
    pub workspaces: Vec<WorkspaceRow>,
    #[schemars(description = "The preferred workspace's view, or null when the server holds none")]
    pub view: Option<WorkspaceView>,
    #[schemars(description = "A data ticket for each visible terminal of the view")]
    pub tickets: Vec<BootstrapTicket>,
}

method! {
    View {
        name: "workspace.view",
        summary: "Return one workspace's view: its tabs, split trees, panes and surfaces with their ids, and the revision workspace_view_changed announces. Fails not_found for an unknown workspace.",
        owner: crate::descriptor::Owner::Worker,
        fallback: NO_FALLBACK,
        gate: Gate::Open,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: WorkspaceIdParams,
        result: WorkspaceView,
        examples: [({"workspace_id": 1} => {
            "revision": 42,
            "workspace_id": 1,
            "title": "paneflow",
            "active_tab_id": 2,
            "tabs": [{"tab_id": 2, "name": null, "focused_pane_id": 3, "zoomed_pane_id": null,
                "root": {"kind": "pane", "pane_id": 3},
                "panes": [{"pane_id": 3, "active_surface_id": 4, "detached": false,
                    "surfaces": [{"surface_id": 4, "kind": "terminal", "name": null, "owner": null, "session": null}]}]}],
            "layout": {"id": 1, "title": "paneflow"}
        })],
    }
}

method! {
    Detached {
        name: "workspace.detached",
        summary: "Return the workspace's detached panes and their surfaces. Detached panes run without a placement and have no bootstrap data tickets. An unknown workspace returns not_found.",
        owner: crate::descriptor::Owner::Worker,
        fallback: NO_FALLBACK,
        gate: Gate::Open,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: WorkspaceIdParams,
        result: DetachedInventory,
        examples: [({"workspace_id": 1} => {"workspace_id": 1, "revision": 42, "panes": []})],
    }
}

method! {
    Attach {
        name: "workspace.attach",
        summary: "Send this client the structural events of one workspace until it closes, including visible view and detached inventory changes, and workspaces_changed. Attachments survive a resumed connection.",
        owner: crate::descriptor::Owner::Host,
        fallback: NO_FALLBACK,
        gate: Gate::Open,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: WorkspaceIdParams,
        result: WorkspaceAttached,
        examples: [({"workspace_id": 1} => {"workspace_ids": [1], "event_scope": "workspace"})],
    }
}

method! {
    AttachAll {
        name: "workspace.attach_all",
        summary: "Send this client the structural events of every workspace, and with event_scope all also every surface's events, until it closes.",
        owner: crate::descriptor::Owner::Host,
        fallback: NO_FALLBACK,
        gate: Gate::Open,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: AttachAllParams,
        result: WorkspaceAttached,
        examples: [({"event_scope": "all"} => {"workspace_ids": null, "event_scope": "all"})],
    }
}

method! {
    ClientBootstrap {
        name: "client.bootstrap",
        summary: "Return in one round trip what a client needs for its first frame: the server's status, the workspace list, the preferred workspace's view (the active one when it names none) and a data ticket for each visible terminal of that view.",
        owner: crate::descriptor::Owner::Host,
        fallback: NO_FALLBACK,
        gate: Gate::Open,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: BootstrapParams,
        result: Bootstrap,
        examples: [({"preferred_workspace_id": 1} => {"status": {}, "workspaces": [], "view": null, "tickets": []})],
    }
}
