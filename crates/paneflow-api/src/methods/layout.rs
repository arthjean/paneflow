use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::NO_FALLBACK;
use super::events::PublishedEvent;
use crate::descriptor::{Audience, Owner, Reply};

const WORKER: Owner = Owner::Worker;

pub const ERR_LAYOUT_REFUSED: i64 = -32070;
pub const NOT_ATTACHED: &str = "not_attached";
pub const LAUNCH_FAILED: &str = "launch_failed";
pub const HOST_UNREACHABLE: &str = "host_unreachable";
pub const LEASE_SIZE: u64 = 1_024;
pub const ERR_UNSAVED_CHANGES: i64 = -32005;
pub const UNSAVED: &str = "unsaved";
pub const NO_CONNECTION: &str = "no_connection";
pub const NOT_SAVED: &str = "not_saved";
pub const SHUTTING_DOWN: &str = "shutting_down";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LayoutSnapshot(pub Map<String, Value>);

impl JsonSchema for LayoutSnapshot {
    fn schema_name() -> Cow<'static, str> {
        "LayoutSnapshot".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "object",
            "description": "The layout model as plain data: {revision, state: {version, workspaces, active_workspace, active_space}}, every workspace, tab, slot, pane, split and surface carrying its stable id; a node is a pane, a group of panes at one place, or a split"
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LayoutOp(pub Map<String, Value>);

impl JsonSchema for LayoutOp {
    fn schema_name() -> Cow<'static, str> {
        "LayoutOp".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "object",
            "description": "One layout operation, named by its op field: split, close_pane, focus_pane, rename_surface, set_ratios, bind_session and the others of paneflow-layout, with the ids it acts on. A pane field takes a slot id, which names everything at that place, or the id of one pane; the pane a client creates names a new slot, and each surface it lists becomes one pane of it"
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ViewParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The revision the client holds; when it is still the worker's, view is null"
    )]
    pub unless_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct View {
    #[schemars(
        description = "Names this worker start; a client that sees another epoch fetches the view again"
    )]
    pub epoch: String,
    #[schemars(description = "Increases by one for every change of the model")]
    pub revision: u64,
    #[schemars(description = "Whether a window is attached as a layout client")]
    pub attached: bool,
    #[schemars(description = "The model, or null when unless_revision names the current revision")]
    pub view: Option<LayoutSnapshot>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttachParams {
    #[schemars(description = "A name for the client in worker.status")]
    pub client: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Attached {
    pub epoch: String,
    pub revision: u64,
    pub view: LayoutSnapshot,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LeaseParams {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Lease {
    #[schemars(description = "First id of the block")]
    pub start: u64,
    #[schemars(description = "One past the last id of the block")]
    pub end: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplyParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "One op, applied with ids the client leased; exclusive with ops")]
    pub op: Option<LayoutOp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Ops applied in order, all or none. The server assigns every new id: name each element an op creates with its own placeholder id of 2^52 or more, which later ops of the request may name, and read the ids the server gave in the answer's ids"
    )]
    pub ops: Option<Vec<LayoutOp>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "With ops, require surfaces the batch closes or renames to still be in their requested workspaces or tabs"
    )]
    pub guards: Vec<LayoutGuard>,
    #[schemars(
        description = "The client's next id when it applied the op; ids the op allocates are taken from the client's leases from here"
    )]
    pub ids_from: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = crate::retry::KEY_DESCRIPTION)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LayoutGuard {
    pub surface_id: u64,
    pub workspace_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ZoomResult {
    #[schemars(description = "The pane on screen at the place the op zoomed or restored")]
    pub pane_id: u64,
    #[schemars(description = "Whether that place now fills the tab")]
    pub zoomed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpResult {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(description = "The panes the op added to the layout, in layout order")]
    pub created_pane_ids: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "The slots the op added, such as the one a pane takes when it leaves its group"
    )]
    pub created_slot_ids: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "The splits the op added, the one beside the target first and then those of the given layout; a pane placed along an existing split of the same direction joins that split and adds none"
    )]
    pub created_split_ids: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(description = "The splits the op removed because one child was left")]
    pub removed_split_ids: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(description = "The floating layers the op added")]
    pub created_layer_ids: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "What a zoom op left")]
    pub zoom: Option<ZoomResult>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AppliedOp {
    pub revision: u64,
    pub events: Vec<PublishedEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "For ops: the view revision of each workspace the request touched, by workspace id"
    )]
    pub revisions: Option<std::collections::BTreeMap<String, u64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "For ops: the id the server gave each placeholder, by placeholder")]
    pub ids: Option<std::collections::BTreeMap<String, u64>>,
    #[serde(default)]
    #[schemars(description = "What each op created, removed or zoomed, in the order of the ops")]
    pub results: Vec<OpResult>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AdoptParams {
    pub view: LayoutSnapshot,
    #[schemars(description = "The last revision the worker acknowledged to this client")]
    pub acknowledged: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Adopted {
    #[schemars(
        description = "True when the worker took the client's model; false when its own revision was greater than the acknowledged one"
    )]
    pub accepted: bool,
    pub revision: u64,
    #[schemars(description = "The worker's view when it refused the client's model")]
    pub view: Option<LayoutSnapshot>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SweepParams {
    #[serde(default)]
    #[schemars(
        description = "Also stop the live sessions this host started that nothing holds, as the first sweep after a restore does"
    )]
    pub live: bool,
    #[serde(default)]
    #[schemars(
        description = "Sessions the client holds outside the layout, such as dock terminals, which the sweep must keep"
    )]
    pub keep: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Swept {
    #[schemars(description = "Ended sessions whose record was removed")]
    pub forgotten: Vec<String>,
    #[schemars(description = "Live sessions that were stopped")]
    pub stopped: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LaunchParams {
    #[schemars(description = "The terminal surface to start")]
    pub surface_id: u64,
    #[schemars(description = "The session id the client chose for the new terminal")]
    pub session: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The working directory the client asks for")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "A worktree the working directory must stay inside; a cwd outside it starts at the worktree"
    )]
    pub confine_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The directory used when cwd no longer exists")]
    pub fallback: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Variables for this terminal, above the global and space ones")]
    pub env: Option<std::collections::BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Initial width in cells; 120 when absent")]
    pub cols: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Initial height in cells; 40 when absent")]
    pub rows: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The colors the terminal answers color queries with: {foreground, background, cursor, palette of 256 [r, g, b], dark}"
    )]
    pub appearance: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The cell size in pixels: {width, height}")]
    pub cell: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Launched {
    pub revision: u64,
    pub events: Vec<PublishedEvent>,
    #[schemars(
        description = "Lines to show in the new terminal: a missing default_shell, a config directory that could not be created"
    )]
    pub notices: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnsavedTab {
    #[schemars(description = "The tab's stable id")]
    pub tab_id: u64,
    #[schemars(description = "The names of the files the window holds unsaved in this tab")]
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HoldUnsavedParams {
    #[schemars(
        description = "Every tab whose files the window holds unsaved; it replaces what the connection reported before, and an empty list releases every tab"
    )]
    pub tabs: Vec<UnsavedTab>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HeldUnsaved {
    #[schemars(description = "How many tabs the connection now holds")]
    pub held: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HoldLayerParams {
    #[schemars(description = "The floating layer the user drags or resizes")]
    pub layer_id: u64,
    #[schemars(
        description = "Where the layer is now, as fractions of the tab; null shows its saved place again"
    )]
    pub bounds: Option<super::workspace::ViewBounds>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HeldLayer {
    #[schemars(
        description = "Whether the connection now holds the layer away from its saved place"
    )]
    pub held: bool,
}

method! {
    ViewMethod {
        name: "layout.view",
        summary: "Return the layout model the worker holds, with its revision and the worker's epoch.",
        owner: WORKER,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: ViewParams,
        result: View,
        examples: [({} => {"epoch": "1a2b-19a7c3f0e00-0", "revision": 12, "attached": true, "view": {"revision": 12, "state": {"version": 4, "workspaces": [], "active_workspace": 0, "active_space": null}}})],
    }
}

method! {
    Attach {
        name: "layout.attach",
        summary: "Attach this connection as a layout client until it closes, and return the view, its revision and the worker's epoch.",
        owner: WORKER,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Ready,
        params: AttachParams,
        result: Attached,
        examples: [({"client": "window"} => {"epoch": "1a2b-19a7c3f0e00-0", "revision": 12, "view": {"revision": 12, "state": {"version": 4, "workspaces": [], "active_workspace": 0, "active_space": null}}})],
    }
}

method! {
    LeaseIds {
        name: "layout.lease_ids",
        summary: "Grant this connection a contiguous block of 1,024 ids for the elements it creates; the worker never grants an id twice, across restarts included.",
        owner: WORKER,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: LeaseParams,
        result: Lease,
        examples: [({} => {"start": 4097, "end": 5121})],
    }
}

method! {
    Apply {
        name: "layout.apply",
        summary: "Apply layout ops to the server's model in order, all or none, and return the view revisions and assigned ids. API revision 2 adds the floating layers of a tab: float_pane {pane, bounds} lifts a tiled pane into a layer of its own in front, open_floating {tab, pane, bounds, focus} opens a new pane in one, place_layer {layer, bounds} moves and resizes a layer, raise_layer {layer} brings it to the front, minimize_layer {layer} hides it while its terminals keep running, show_layer {layer, focus} shows it again, and close_layer {layer} closes its panes. Every pane holds one surface: the tabs of a pane are a group of panes that share a slot, add_surface adds a pane to the slot. An op whose pane field names a slot acts on the whole group. With the id of one pane of a group, close_pane, move_pane, float_pane, dock_pane and move_pane_to_new_tab take only that pane out, swap_panes trades it alone, and focus_pane, set_zoom and zoom_pane bring it to the front; every other op acts on its group. A group left with one pane becomes a plain pane, and one holds 8 panes at most unless the server was started with another --max-group-panes. undo_close gives a closed group back with its panes, their order and the one on screen, and puts a pane closed alone back at its rank. API revision 9 adds the ops and fields that follow. reorder_pane {pane, to} moves one pane to a rank of its group. lower_layer {layer, below} sends a layer to the back, or right behind the layer below names; raise_layer {layer, above} brings it to the front, or right in front of the layer above names; a layer of another tab is refused invalid. resize_pane {before, after, direction, ratio} moves the border between two panes that a split of that direction separates, where ratio is the share of the part that holds before. zoom_pane {pane, tab, zoom} zooms a pane, or the focused pane of the tab or of the shown tab; without zoom it toggles. split and move_pane take ratio, the share of the part before the new border, above 0, below 1 and 0.5 when absent. The pane of split and open_floating may be a whole layout {kind: split, direction, ratios, children}, whose leaves are {kind: pane, id, surfaces, active}; open_floating without tab opens in the shown tab, and open_tab with focus false leaves the shown tab in place. reorder_workspace {workspace, before} places a workspace before another, or last without before and to. move_pane, move_surface and swap_panes work across tabs and workspaces: when the pane in use moves, the focus and the shown tab follow it; any other pane leaves them in place. A tab left empty closes. move_pane_to_new_tab always shows the tab it places, and so does move_tab below revision 27. API revision 27: move_tab {tab, workspace, index or before, focus} moves a tab with its panes, floating ones included, its zoom, its focused pane and its programs, right before the tab before names, at index, or last; it leaves the shown workspace and tab in place unless focus is true. The client that moves a tab to another workspace owns its terminals if it is attached there; otherwise a client attached there that waits for one gets it, else nobody owns it. show_pane {pane, raise} shows the tab of a pane and focuses it, ends the zoom that hides it, and with raise brings its floating layer to the front. The target of split may be a split, which is then divided whole. API revision 14 adds create_detached, detach_surface and place_surface, the ops behind surface.create with detached, surface.detach and surface.place. API revision 22 adds undoable_for_secs to close_surface, close_pane, close_layer, close_tab, close_workspace and launch_template, for the tab it replaces: the seconds, 600 at most, in which undo_close, or client.undo_close, brings it back with its programs, for the connection that closed it only. Without it the programs stop at once. Before, keep_undo and keep_sessions kept them 60 seconds. close_tab {workspace} without tab closes the shown tab, and close_surface with keep_last is refused last_pane for the only pane of a tab. Ratios are finite and not negative, and are scaled to a sum of 1 with at least 0.01 each; bounds stay inside the tab; anything else fails refused with reason invalid. results tells what each op created, removed or zoomed. Bounds {x, y, width, height} are fractions of the tab and stay inside it. move_pane docks a floating pane beside a tiled one; dock_pane {pane} fills a tab that has no tiled pane. In each terminal the server starts for the request, it types the definition's command and submits it, then types the prompt without submitting it, once. From a sandboxed pane, only the ops that select, name, move, resize, float, reopen or close what already exists run: surface.split, workspace.create and workspace.up open panes in its sandbox. A surface that names a session, a reused, moved, placed or reopened pane, and a later restart type nothing. The server starts the new terminals before it publishes the layout, so no client sees one of them without its session. If some do not start, the layout is kept and the others run: the call fails with data {reason, surface_ids, ids}, where surface_ids names the terminals that did not start and ids holds the assigned ids; they stay in the layout without a session, and their command and prompt are not typed. A failure without surface_ids changed nothing and leaves no terminal running. The server answers once the change is on its disk: a change it cannot save is refused with data {reason: not_saved} and the cause in the message, and one sent while it stops fails conflict with data {reason: shutting_down}. A missing id returns not_found. rename_surface, rename_tab and rename_workspace trim the name, drop its control characters and keep its first 128 characters; an empty name gives a surface or a tab its generated name back, and a workspace the name of its folder. Going past a limit of the server is refused with nothing created, the message names the limit, its value and the option that sets it, and data {reason, limit} holds the reason and the value: pane_limit for the panes of a tab, tab_limit for the tabs of a workspace, surface_limit for the panes of a group, workspace_limit for the workspaces and total_surface_limit for the surfaces of the server. server.status shows the limits as limits. A server restarted with a lower limit keeps everything it holds. Other model refusals include last_pane, zoomed, ids_exhausted, and invalid, which minimizing the only visible layer of a tab without tiled panes returns. Ops that would remove a tab another connection holds with layout.hold_unsaved fail conflict with data {reason: unsaved, tab_ids, files}, and nothing changes.",
        owner: WORKER,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        ordered: true,
        notes: &[
            "Give op or ops, never both; ids_from goes with op only.",
        ],
        params: ApplyParams,
        result: AppliedOp,
        examples: [({"ops": [{"op": "focus_pane", "pane": 5}]} => {"revision": 13, "events": [{"type": "pane.focused", "workspace_id": 1, "tab_id": 2, "slot_id": 8, "pane_id": 5, "data": {"same_slot": false}}, {"type": "layout.changed", "workspace_id": 1, "tab_id": 2, "data": {"revision": 13}}], "revisions": {"1": 42}, "ids": {}, "results": [{}]}), ({"ops": [{"op": "zoom_pane", "pane": 5}]} => {"revision": 14, "events": [{"type": "layout.changed", "workspace_id": 1, "tab_id": 2, "data": {"revision": 14}}], "revisions": {"1": 43}, "ids": {}, "results": [{"zoom": {"pane_id": 5, "zoomed": true}}]})],
    }
}

method! {
    Adopt {
        name: "layout.adopt",
        summary: "Hand the worker a client's model after an outage. The worker takes it when its own revision is not greater than the revision it last acknowledged to the client, and otherwise returns its own view.",
        owner: WORKER,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: AdoptParams,
        result: Adopted,
        examples: [({"view": {"revision": 14, "state": {"version": 4, "workspaces": [], "active_workspace": 0, "active_space": null}}, "acknowledged": 12} => {"accepted": true, "revision": 14, "view": null})],
    }
}

method! {
    Launch {
        name: "layout.launch",
        summary: "Start the terminal of a surface for the attached layout client that created it: the worker builds the launch from its configuration and the layout and creates the session under the id the client chose, which the client binds with bind_session. The surface must have no session or this one. Fails with -32070 and data {reason}: not_attached, not_found, invalid, host_unreachable or launch_failed with the host's message.",
        owner: WORKER,
        fallback: NO_FALLBACK,
        audience: Audience::PaneflowOnly,
        reply: Reply::Ready,
        params: LaunchParams,
        result: Launched,
        examples: [({"surface_id": 7, "session": "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", "cwd": "/home/me/project"} => {"revision": 15, "events": [{"type": "layout.changed", "workspace_id": 1, "tab_id": 2, "data": {"revision": 15}}], "notices": []})],
    }
}

method! {
    Sweep {
        name: "layout.sweep",
        summary: "Remove the records of ended sessions that no surface of the layout, no undo hold and no pending launch names, and with live, also stop the live sessions this host started that nothing holds. Only the Paneflow window, or a Paneflow worker connection attached with layout.attach, may call it; the window calls it after it restores, and the worker runs the host requests. While a part of the saved layout that could not be read is still where it was kept (state.db.damaged-*, state.db.newer-*, session.json.partial-*, session.json.unreadable-*, or a session.json that was not imported whole), it removes and stops nothing; when an older Paneflow changed session.json afterwards, it spares the sessions that file names and those that existed when that was noticed. worker.status lists those files and their sessions under layout.set_aside. Fails with -32070 and data {reason}: principal_refused for any other caller, not_attached for a worker connection that is not attached, or host_unreachable.",
        owner: WORKER,
        fallback: NO_FALLBACK,
        audience: Audience::PaneflowOnly,
        reply: Reply::Ready,
        params: SweepParams,
        result: Swept,
        examples: [({"live": true, "keep": []} => {"forgotten": ["0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6"], "stopped": []})],
    }
}

method! {
    HoldUnsaved {
        name: "layout.hold_unsaved",
        summary: "Report the tabs whose files this window holds unsaved, replacing what this connection reported before; the report ends when the connection closes, drops or resumes, and a window that reconnects reports again. A caller without a connection of its own, such as a Lua script, fails refused with data {reason: no_connection}. While a connection holds a tab, a request from any other caller that would remove it, such as workspace.close or a layout.apply that closes or empties it, fails conflict with data {reason: unsaved, tab_ids, files}, and nothing changes. workspace.restore_layout keeps the tab, so it is never refused, and a session file rewritten outside the server is read again only once it keeps every held tab. With no window connected nothing is held, and a close proceeds.",
        owner: WORKER,
        fallback: NO_FALLBACK,
        audience: Audience::PaneflowOnly,
        reply: Reply::Ready,
        ordered: true,
        params: HoldUnsavedParams,
        result: HeldUnsaved,
        examples: [({"tabs": [{"tab_id": 2, "files": ["main.rs"]}]} => {"held": 1})],
    }
}

method! {
    HoldLayer {
        name: "layout.hold_layer",
        summary: "Show a floating layer where the user drags or resizes it, in every window and without saving it. workspace.view returns the held bounds and workspace_view_changed announces each one; layout.view keeps the saved ones. The hold ends when a layout.apply places the layer, when bounds is null, and when the connection closes, drops or resumes: every window then shows the saved place. A gesture holds the layer while it moves and sends place_layer once, on release. A caller without a connection of its own, such as a Lua script, fails refused with data {reason: no_connection}. A missing layer returns not_found, and bounds outside the tab return invalid.",
        owner: WORKER,
        fallback: NO_FALLBACK,
        audience: Audience::PaneflowOnly,
        reply: Reply::Ready,
        ordered: true,
        params: HoldLayerParams,
        result: HeldLayer,
        examples: [({"layer_id": 9, "bounds": {"x": 0.25, "y": 0.125, "width": 0.5, "height": 0.5}} => {"held": true})],
    }
}
