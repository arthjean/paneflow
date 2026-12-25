use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::availability::Availability;
use super::{
    EnvMap, LayoutDocument, ManagedWorktreeSpec, NO_FALLBACK, NoParams, SpaceRef, SurfaceProfile,
    WINDOW, WorktreeRequestSpec,
};
use crate::descriptor::{Audience, Reply};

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = crate::retry::KEY_DESCRIPTION)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Created {
    pub workspace_id: u64,
    pub index: usize,
    pub title: String,
    pub panes: usize,
    #[schemars(description = "The tabs the workspace opens with, as workspace.view gives them")]
    pub tabs: Vec<ViewTab>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct IndexParams {
    #[schemars(description = "Zero-based workspace index, unless workspace_id is given")]
    pub index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The workspace, wherever it moved. Send either this or index, not both"
    )]
    pub workspace_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Selected {
    pub selected: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloseParams {
    #[schemars(required, description = "Zero-based workspace index")]
    pub index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = super::closing::UNDOABLE_DESCRIPTION)]
    pub undoable_for_secs: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Closed {
    pub closed: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RestoreLayoutParams {
    #[schemars(
        required,
        description = "Holds at least one pane, and no more than the panes_per_tab limit of server.status"
    )]
    pub layout: Option<LayoutDocument>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = crate::retry::KEY_DESCRIPTION)]
    pub idempotency_key: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = crate::retry::KEY_DESCRIPTION)]
    pub idempotency_key: Option<String>,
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
        audience: Audience::Anyone,
        reply: Reply::Async,
        capabilities: true,
        params: CreateParams,
        result: Created,
        examples: [({"name": "review"} => {
            "workspace_id": 12,
            "index": 1,
            "title": "review",
            "panes": 1,
            "tabs": [{"tab_id": 13, "name": null, "focused_pane_id": 16, "zoomed_pane_id": null, "zoomed_floating_pane_id": null,
                "root": {"kind": "pane", "slot_id": 14, "pane_id": 16, "rect": {"x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0}}, "floating": [],
                "panes": [{"pane_id": 16, "slot_id": 14,
                    "surface": {"surface_id": 15, "type": "terminal", "variant": "terminal.shell", "name": null, "owner": null, "session": null, "ui": ["terminal"], "drag": [], "drop": ["file", "directory"]}}]}]
        })],
    }
}

method! {
    Select {
        name: "workspace.select",
        summary: "Show a workspace, given by its id or its index.",
        owner: crate::descriptor::Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        capabilities: true,
        ordered: true,
        params: IndexParams,
        result: Selected,
        examples: [({"workspace_id": 3} => {"selected": 1})],
    }
}

method! {
    Close {
        name: "workspace.close",
        summary: "Close the workspace at an index; the last workspace cannot be closed. Fails conflict with data {reason: unsaved, tab_ids, files} when a Paneflow window holds unsaved files in one of its tabs, and nothing closes. Its programs stop, detached ones included, unless undoable_for_secs keeps them for client.undo_close.",
        owner: crate::descriptor::Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        capabilities: true,
        ordered: true,
        params: CloseParams,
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
            "description": "The workspace as the layout model holds it, with every tab, split, group, pane and surface definition, and under detached the surfaces that run outside every tab; a client that renders the workspace reads it. Its focused, zoomed and floating_zoomed fields name slots"
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewSurface {
    pub surface_id: u64,
    #[serde(rename = "type")]
    #[schemars(description = "Name of the surface's type, as surface_type.list gives it")]
    pub type_name: String,
    #[schemars(description = "Full name of the variant, such as terminal.shell")]
    pub variant: String,
    #[schemars(description = "The name the user gave the surface, or null")]
    pub name: Option<String>,
    #[schemars(description = "The client that owns the surface's size, or null")]
    pub owner: Option<String>,
    #[schemars(description = "The terminal session bound to the surface, or null")]
    pub session: Option<String>,
    #[schemars(
        description = "The interfaces a client can show the surface with, the preferred one first. A client uses the first it knows, and a placeholder when it knows none"
    )]
    pub ui: Vec<String>,
    #[schemars(description = "What can be dragged out of the surface")]
    pub drag: Vec<String>,
    #[schemars(description = "What can be dropped on the surface, such as file or directory")]
    pub drop: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Whether the surface runs or is starting; absent when it is a process, whose state terminal events and agent.snapshot give"
    )]
    pub live: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Why the surface cannot take calls or input now; absent while it can. Keep it in its place and show the reason"
    )]
    pub availability: Option<Availability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The host the surface runs on, as the ID of a record from hosts.list. Left out when it runs on this server"
    )]
    pub host: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewPane {
    pub pane_id: u64,
    #[schemars(
        description = "The pane's place in the split tree, which the panes of a group share"
    )]
    pub slot_id: u64,
    #[schemars(description = "The one surface the pane holds")]
    pub surface: ViewSurface,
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
    #[schemars(description = "A place that holds one pane")]
    Pane {
        slot_id: u64,
        pane_id: u64,
        #[serde(default)]
        rect: ViewBounds,
    },
    #[schemars(
        description = "A place that several panes share as a row of tabs; one of them is on screen, and the group counts for one pane in the panes_per_tab limit of server.status"
    )]
    Group {
        slot_id: u64,
        #[schemars(description = "The panes of the group, in tab order")]
        pane_ids: Vec<u64>,
        #[schemars(description = "The pane on screen")]
        active_pane_id: u64,
        #[serde(default)]
        rect: ViewBounds,
    },
    Split {
        split_id: u64,
        #[schemars(description = "horizontal or vertical")]
        direction: String,
        children: Vec<ViewChild>,
        #[serde(default)]
        rect: ViewBounds,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(
    description = "An area of the tab as fractions of it. The rect of a node is where its part of the split tree sits, inside the bounds of its layer when it floats, whether or not a pane is zoomed"
)]
pub struct ViewBounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewLayer {
    pub layer_id: u64,
    #[schemars(description = "Where the layer sits over the tab, as fractions of the tab")]
    pub bounds: ViewBounds,
    #[schemars(description = "Whether the layer is out of sight; its terminals keep running")]
    pub minimized: bool,
    #[schemars(description = "The split tree of the layer")]
    pub root: ViewNode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewTab {
    pub tab_id: u64,
    pub name: Option<String>,
    pub focused_pane_id: Option<u64>,
    #[schemars(description = "The tiled pane that fills the tab, or null")]
    pub zoomed_pane_id: Option<u64>,
    #[schemars(description = "The floating pane that fills the tab, or null")]
    pub zoomed_floating_pane_id: Option<u64>,
    #[schemars(description = "The split tree of the tiled panes, or null when none is tiled")]
    pub root: Option<ViewNode>,
    #[schemars(description = "The floating layers, from the one at the back to the one in front")]
    pub floating: Vec<ViewLayer>,
    #[schemars(
        description = "Every pane of the tab, tiled and floating; the panes of a group follow each other in tab order"
    )]
    pub panes: Vec<ViewPane>,
}

impl ViewNode {
    fn active_pane_of(&self, slot: u64) -> Option<u64> {
        match self {
            Self::Pane {
                slot_id, pane_id, ..
            } => (*slot_id == slot).then_some(*pane_id),
            Self::Group {
                slot_id,
                active_pane_id,
                ..
            } => (*slot_id == slot).then_some(*active_pane_id),
            Self::Split { children, .. } => children
                .iter()
                .find_map(|child| child.node.active_pane_of(slot)),
        }
    }
}

impl ViewTab {
    pub fn active_pane_of(&self, slot: u64) -> Option<&ViewPane> {
        let active = self
            .root
            .iter()
            .chain(self.floating.iter().map(|layer| &layer.root))
            .find_map(|root| root.active_pane_of(slot))?;
        self.panes.iter().find(|pane| pane.pane_id == active)
    }

    pub fn shows(&self, pane: &ViewPane) -> bool {
        self.active_pane_of(pane.slot_id)
            .is_some_and(|active| active.pane_id == pane.pane_id)
    }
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceAttached {
    #[schemars(
        description = "The workspaces this client is now attached to, or null when attached to all"
    )]
    pub workspace_ids: Option<Vec<u64>>,
    pub event_scope: EventScope,
    #[schemars(description = "The caller's id, as client.list and the owner of a surface give it")]
    pub client_id: String,
    #[schemars(description = "The attached workspace, as workspace.view gives it")]
    pub view: WorkspaceView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AllAttached {
    #[schemars(description = "Always null: the client is attached to every workspace")]
    pub workspace_ids: Option<Vec<u64>>,
    pub event_scope: EventScope,
    #[schemars(description = "The caller's id, as client.list and the owner of a surface give it")]
    pub client_id: String,
    #[schemars(description = "The workspaces, as workspace.list gives them")]
    pub workspaces: Vec<WorkspaceRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceDetached {
    #[schemars(description = "Whether the client was attached to the workspace")]
    pub detached: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TicketKind {
    #[serde(rename = "type")]
    #[schemars(description = "Name of a surface type, as surface_type.list gives it")]
    pub type_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Which data stream of the surface. A terminal has a single one, without an id: no ticket comes back for an id it does not have"
    )]
    pub data_ref_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Subprotocol the data connection will use, such as paneflow.data.terminal.v1; when set, the ticket works only on a connection that uses it"
    )]
    pub subprotocol: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BootstrapParams {
    #[schemars(
        description = "The workspace to return the view of; the active workspace when it is absent or names no workspace"
    )]
    pub preferred_workspace_id: Option<u64>,
    #[schemars(
        description = "When given, also follow every workspace, as workspace.attach_all does with this scope"
    )]
    pub event_scope: Option<EventScope>,
    #[schemars(
        description = "The workspaces to attach to, as workspace.attach does; an unknown one is skipped. When absent, the workspace whose view comes back; an empty list attaches to none"
    )]
    pub attach_workspace_ids: Option<Vec<u64>>,
    #[schemars(
        length(max = 8),
        description = "The data tickets wanted for the visible surfaces of the views that come back; one plain ticket for each visible terminal when absent"
    )]
    pub data_tickets: Option<Vec<TicketKind>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BootstrapTicket {
    pub workspace_id: u64,
    pub surface_id: u64,
    pub session: String,
    #[schemars(description = "The data stream asked for, or null")]
    pub data_ref_id: Option<String>,
    #[schemars(description = "The subprotocol the ticket is bound to, or null")]
    pub subprotocol: Option<String>,
    #[schemars(description = "A one-time data ticket for /api/data")]
    pub ticket: String,
    #[schemars(description = "How long the ticket stays valid, in milliseconds")]
    pub expires_in_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AttachedWorkspace {
    #[schemars(description = "The workspace, as workspace.list gives it")]
    pub workspace: WorkspaceRow,
    pub view: WorkspaceView,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Bootstrap {
    #[schemars(description = "The caller's id, as client.list and the owner of a surface give it")]
    pub client_id: String,
    #[schemars(description = "The server's status, as host.status answers it")]
    pub status: serde_json::Value,
    pub workspaces: Vec<WorkspaceRow>,
    #[schemars(description = "The workspace view shows, or null when the server holds none")]
    pub workspace: Option<WorkspaceRow>,
    #[schemars(description = "The preferred workspace's view, or null when the server holds none")]
    pub view: Option<WorkspaceView>,
    #[schemars(description = "Each workspace this call attached the client to")]
    pub attached_workspaces: Vec<AttachedWorkspace>,
    #[schemars(description = "The data tickets of the visible terminals")]
    pub tickets: Vec<BootstrapTicket>,
}

method! {
    View {
        name: "workspace.view",
        summary: "Return one workspace's view: its tabs, split trees, groups, floating layers, panes and surfaces with their ids, and the revision workspace_view_changed announces. Fails not_found for an unknown workspace.",
        owner: crate::descriptor::Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: WorkspaceIdParams,
        result: WorkspaceView,
        examples: [({"workspace_id": 1} => {
            "revision": 42,
            "workspace_id": 1,
            "title": "paneflow",
            "active_tab_id": 2,
            "tabs": [{"tab_id": 2, "name": null, "focused_pane_id": 3, "zoomed_pane_id": null, "zoomed_floating_pane_id": null,
                "root": {"kind": "pane", "slot_id": 5, "pane_id": 3, "rect": {"x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0}}, "floating": [],
                "panes": [{"pane_id": 3, "slot_id": 5,
                    "surface": {"surface_id": 4, "type": "terminal", "variant": "terminal.shell", "name": null, "owner": null, "session": null, "ui": ["terminal"], "drag": [], "drop": ["file", "directory"]}}]}],
            "layout": {"id": 1, "title": "paneflow"}
        })],
    }
}

method! {
    Attach {
        name: "workspace.attach",
        summary: "Send this client the structural events of one workspace until it closes, including view changes, and workspaces_changed. Attachments survive a resumed connection.",
        owner: crate::descriptor::Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: WorkspaceIdParams,
        result: WorkspaceAttached,
        examples: [({"workspace_id": 1} => {
            "workspace_ids": [1],
            "event_scope": "workspace",
            "client_id": "client-1",
            "view": {"revision": 42, "workspace_id": 1, "title": "paneflow", "active_tab_id": null, "tabs": [], "layout": {"id": 1, "title": "paneflow"}}
        })],
    }
}

method! {
    Detach {
        name: "workspace.detach",
        summary: "Stop sending this client the events of one workspace. Its connection and its other attachments stay, and it gives back the terminals of the workspace it owned.",
        owner: crate::descriptor::Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        notes: &[
            "After workspace.attach_all it leaves out this workspace only, until the client attaches to it again.",
        ],
        params: WorkspaceIdParams,
        result: WorkspaceDetached,
        examples: [({"workspace_id": 1} => {"detached": true})],
    }
}

method! {
    AttachAll {
        name: "workspace.attach_all",
        summary: "Send this client the structural events of every workspace, and with event_scope all also every surface's events, until it closes.",
        owner: crate::descriptor::Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: AttachAllParams,
        result: AllAttached,
        examples: [({"event_scope": "all"} => {"workspace_ids": null, "event_scope": "all", "client_id": "client-1", "workspaces": []})],
    }
}

method! {
    ClientBootstrap {
        name: "client.bootstrap",
        summary: "Return in one round trip what a client needs for its first frame: the server's status, the workspace list, the preferred workspace's view (the active one when it names none) and data tickets for the visible terminals. It also attaches the client to that workspace, or to the ones it names.",
        owner: crate::descriptor::Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: BootstrapParams,
        result: Bootstrap,
        examples: [({"preferred_workspace_id": 1} => {
            "client_id": "client-1", "status": {}, "workspaces": [], "workspace": null, "view": null, "attached_workspaces": [], "tickets": []
        })],
    }
}
