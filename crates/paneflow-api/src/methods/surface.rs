use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    EnvMap, HOST_FALLBACK, ManagedWorktreeSpec, NO_FALLBACK, NoParams, SpaceRef, SurfaceProfile,
    WINDOW, WorktreeRequestSpec, WriteScope,
};
use crate::descriptor::{Audience, Reply, ScopeRule};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListParams {
    #[schemars(description = "List this workspace instead of the shown one")]
    pub workspace_id: Option<u64>,
    #[schemars(description = "List the workspace that holds this session")]
    pub scope_session: Option<String>,
    #[schemars(
        description = "\"all\" covers every workspace instead of the workspace of the calling pane"
    )]
    pub scope: Option<WriteScope>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SurfaceRow {
    pub surface_id: u64,
    pub name: String,
    pub title: String,
    pub cwd: Option<String>,
    pub cmd: Option<String>,
    pub workspace_id: Option<u64>,
    pub workspace: Option<usize>,
    pub scope: String,
    pub tab_id: Option<u64>,
    pub tab_title: Option<String>,
    pub space: Option<SpaceRef>,
    #[serde(default)]
    #[schemars(
        description = "True when the pane runs in a Paneflow sandbox (an agent profile with `sandbox: \"paneflow\"`)."
    )]
    pub sandboxed: bool,
    #[serde(default)]
    #[schemars(
        description = "True when the surface runs outside every tab; surface.place shows it"
    )]
    pub detached: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The host the surface runs on, as the ID of a record from hosts.list. Left out when it runs on this server"
    )]
    pub host: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SurfaceList {
    pub pane_count: usize,
    pub workspace: usize,
    pub scope_workspace_id: Option<u64>,
    pub surfaces: Vec<SurfaceRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReadParams {
    #[schemars(
        description = "The surface to read; the first surface of the shown tab when absent"
    )]
    pub surface_id: Option<u64>,
    #[schemars(description = "Pick the surface by its unique name instead of its id")]
    pub name: Option<String>,
    #[schemars(
        description = "Trailing lines to return, clamped to 1..4000",
        extend("default" = 200)
    )]
    pub lines: Option<usize>,
    #[schemars(
        description = "Lines to skip back from the end of the buffer",
        extend("default" = 0)
    )]
    pub offset: Option<usize>,
    pub workspace_id: Option<u64>,
    pub scope_session: Option<String>,
    #[schemars(
        description = "\"all\" covers every workspace instead of the workspace of the calling pane"
    )]
    pub scope: Option<WriteScope>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SurfaceText {
    pub text: String,
    pub lines: usize,
    pub total_lines: usize,
    pub eof: bool,
    pub output_generation: u64,
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SearchParams {
    pub surface_id: Option<u64>,
    pub name: Option<String>,
    #[schemars(description = "Substring or pattern to find, at most 512 bytes")]
    pub pattern: String,
    #[schemars(description = "Matches to return, clamped to 1..1000", extend("default" = 50))]
    pub max_matches: Option<usize>,
    pub workspace_id: Option<u64>,
    pub scope_session: Option<String>,
    #[schemars(
        description = "\"all\" covers every workspace instead of the workspace of the calling pane"
    )]
    pub scope: Option<WriteScope>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchMatch {
    pub line: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchResult {
    pub matches: Vec<SearchMatch>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TargetParams {
    pub surface_id: Option<u64>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SurfaceStatus {
    pub surface_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_seq: Option<u64>,
    pub hooked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_ms: Option<u64>,
    pub output_generation: u64,
    pub session: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FleetRow {
    pub pid: Option<u32>,
    pub tool: String,
    pub state: String,
    pub hooked: bool,
    pub reason: Option<String>,
    pub surface_id: Option<u64>,
    pub surface_name: Option<String>,
    pub workspace: usize,
    pub active_tool_name: Option<String>,
    pub message: Option<String>,
    pub last_result: Option<String>,
    pub waiting_ms: Option<u64>,
    pub idle_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Fleet {
    pub agents: Vec<FleetRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RenameParams {
    pub surface_id: Option<u64>,
    #[schemars(description = "The new name; an absent or empty name clears the custom name")]
    pub name: Option<String>,
    #[schemars(description = "Alias of name")]
    pub new_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Renamed {
    pub renamed: bool,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FocusParams {
    #[schemars(required)]
    pub surface_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "When given, the workspace that must hold the surface")]
    pub workspace_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Focused {
    pub focused: bool,
    pub surface_id: u64,
    pub workspace: usize,
    pub scope: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SendTextParams {
    pub surface_id: Option<u64>,
    #[schemars(description = "Text to write; required unless submit is true. At most 64 KiB")]
    pub text: Option<String>,
    #[schemars(
        description = "Submit with a carriage return after the text",
        extend("default" = false)
    )]
    pub submit: Option<bool>,
    #[schemars(
        description = "Force or refuse bracketed paste; decided from the target when absent"
    )]
    pub paste: Option<bool>,
    #[schemars(
        description = "Write even when the agent waits for a decision; the write is logged"
    )]
    pub force: Option<bool>,
    pub scope: Option<WriteScope>,
    #[schemars(
        description = "The calling pane's session; accepted, and does not limit which pane the call reaches"
    )]
    pub scope_session: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SubmitMode {
    DeferredPasteCr,
    InlineCr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SentText {
    pub sent: bool,
    pub length: usize,
    pub submitted: bool,
    pub paste: bool,
    pub submit_mode: Option<SubmitMode>,
    pub agent_target: bool,
    pub agent_tool: Option<String>,
    pub terminal_bracketed_paste: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SendKeystrokeParams {
    pub surface_id: Option<u64>,
    #[schemars(
        description = "Dash-separated key such as escape, ctrl-c or alt-f; required, and never one that submits a line"
    )]
    pub keystroke: Option<String>,
    #[schemars(description = "Key event: press (default), repeat or release")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<crate::client_key::KeyAction>,
    pub scope: Option<WriteScope>,
    pub scope_session: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Sent {
    pub sent: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SplitDirection {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SplitParams {
    #[schemars(description = "horizontal stacks the panes, vertical puts them side by side")]
    pub direction: SplitDirection,
    #[schemars(
        description = "Split the pane holding this surface; the focused pane of tab_id, or of the shown tab, when absent"
    )]
    pub surface_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Divide the whole area of this split, the new pane on one side and everything it holds on the other. Exclusive with surface_id and tab_id"
    )]
    pub split_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Split the focused pane of this tab. Exclusive with surface_id")]
    pub tab_id: Option<u64>,
    pub cwd: Option<String>,
    pub command: Option<String>,
    pub prompt: Option<String>,
    pub env: Option<EnvMap>,
    pub profile: Option<SurfaceProfile>,
    pub label: Option<String>,
    #[schemars(description = "Alias of label")]
    pub name: Option<String>,
    pub managed_worktree: Option<ManagedWorktreeSpec>,
    #[schemars(
        description = "Create or reuse a Paneflow worktree for the new pane, which then starts in it; exclusive with managed_worktree"
    )]
    pub worktree: Option<WorktreeRequestSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = crate::retry::KEY_DESCRIPTION)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitDone {
    #[schemars(
        description = "true when the new pane sits beside an existing pane, false when it opened its own tab"
    )]
    pub split: bool,
    #[schemars(
        description = "true when the new pane opened a tab of its own, as a pane bound to another worktree than the anchor's tab does"
    )]
    pub new_tab: bool,
    #[schemars(description = "The tab that holds the new pane")]
    pub tab_id: u64,
    pub direction: String,
    pub panes: usize,
    pub surface_id: u64,
    #[serde(default)]
    #[schemars(
        description = "The surface or the split that was divided; null when the new pane opened its own tab"
    )]
    pub anchor_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
}

method! {
    List {
        name: "surface.list",
        summary: "List the surfaces of the shown workspace, or of one workspace, with their identity.",
        owner: WINDOW,
        fallback: HOST_FALLBACK,
        audience: Audience::Anyone,
        scope: ScopeRule::WorkspaceUnlessAll,
        reply: Reply::Ready,
        capabilities: true,
        params: ListParams,
        result: SurfaceList,
        examples: [({} => {
            "pane_count": 1,
            "workspace": 0,
            "scope_workspace_id": null,
            "surfaces": [{
                "surface_id": 7,
                "name": "shell",
                "title": "~/dev",
                "cwd": "/home/me/dev",
                "cmd": "zsh",
                "workspace_id": 1,
                "workspace": 0,
                "scope": "workspace",
                "tab_id": 1,
                "tab_title": "Terminal",
                "space": null,
                "sandboxed": false,
                "detached": false
            }]
        })],
    }
}

method! {
    Read {
        name: "surface.read",
        summary: "Read a surface's trailing scrollback lines.",
        owner: WINDOW,
        fallback: HOST_FALLBACK,
        audience: Audience::Anyone,
        scope: ScopeRule::WorkspaceUnlessAll,
        reply: Reply::Deferred,
        capabilities: true,
        params: ReadParams,
        result: SurfaceText,
        examples: [({"surface_id": 7, "lines": 2} => {
            "text": "cargo test\nok",
            "lines": 2,
            "total_lines": 40,
            "eof": false,
            "output_generation": 12,
            "truncated": false
        })],
    }
}

method! {
    Search {
        name: "surface.search",
        summary: "Find the scrollback lines of a surface that contain a pattern.",
        owner: WINDOW,
        fallback: HOST_FALLBACK,
        audience: Audience::Anyone,
        scope: ScopeRule::WorkspaceUnlessAll,
        reply: Reply::Deferred,
        capabilities: true,
        params: SearchParams,
        result: SearchResult,
        examples: [({"surface_id": 7, "pattern": "error"} => {
            "matches": [{"line": 31, "text": "error[E0308]: mismatched types"}],
            "truncated": false
        })],
    }
}

method! {
    Status {
        name: "surface.status",
        summary: "Read a surface's agent state, hook status and output generation.",
        owner: WINDOW,
        fallback: HOST_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        capabilities: true,
        params: TargetParams,
        result: SurfaceStatus,
        examples: [({"surface_id": 7} => {
            "surface_id": 7,
            "state": "thinking",
            "state_seq": 4,
            "hooked": true,
            "tool": "claude",
            "active_tool_name": "Bash",
            "message": null,
            "last_result": null,
            "waiting_ms": null,
            "idle_ms": 1200,
            "output_generation": 12,
            "session": "123e4567-e89b-42d3-a456-426614174000"
        })],
    }
}

method! {
    FleetList {
        name: "fleet.list",
        summary: "List the agents running in every workspace.",
        owner: WINDOW,
        fallback: HOST_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        capabilities: true,
        params: NoParams,
        result: Fleet,
        examples: [({} => {"agents": [{
            "pid": 4242,
            "tool": "claude",
            "state": "waiting_for_input",
            "hooked": true,
            "reason": null,
            "surface_id": 7,
            "surface_name": "claude",
            "workspace": 0,
            "active_tool_name": null,
            "message": "needs a decision",
            "last_result": null,
            "waiting_ms": 3000,
            "idle_ms": 3000
        }]})],
    }
}

method! {
    Rename {
        name: "surface.rename",
        summary: "Give a surface a custom name, or clear it.",
        owner: crate::descriptor::Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        capabilities: true,
        params: RenameParams,
        result: Renamed,
        examples: [({"surface_id": 7, "name": "tests"} => {"renamed": true, "name": "tests"})],
    }
}

method! {
    Focus {
        name: "surface.focus",
        summary: "Reveal a surface and give it the keyboard focus.",
        owner: crate::descriptor::Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        capabilities: true,
        ordered: true,
        params: FocusParams,
        result: Focused,
        examples: [({"surface_id": 7} => {"focused": true, "surface_id": 7, "workspace": 0, "scope": "workspace"})],
    }
}

method! {
    SendText {
        name: "surface.send_text",
        summary: "Write text into a surface, submitting it only when asked.",
        owner: WINDOW,
        fallback: HOST_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        capabilities: true,
        ordered: true,
        notes: &[super::terminal::LOST_ON_ITS_WAY],
        params: SendTextParams,
        result: SentText,
        examples: [({"surface_id": 7, "text": "cargo test"} => {
            "sent": true,
            "length": 10,
            "submitted": false,
            "paste": false,
            "submit_mode": null,
            "agent_target": false,
            "agent_tool": null,
            "terminal_bracketed_paste": false
        })],
    }
}

pub const MAX_WHEEL_LINES: i32 = 256;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EventParams {
    pub workspace_id: u64,
    pub surface_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment: Option<super::host::SurfaceAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "For a surface that is not a terminal: the run this event is meant for, as surface.describe gave it. A later program refuses it with reason program_replaced"
    )]
    pub run: Option<String>,
    pub event: SurfaceEvent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "type",
    content = "payload",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum SurfaceEvent {
    Paste {
        text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        require_bracketed: bool,
    },
    Focus {
        action: FocusAction,
    },
    Mouse {
        action: MouseAction,
        button: MouseButton,
        x_px: f32,
        y_px: f32,
        mods: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(
            description = "The buttons still held after this event. Motion with left held drags. Without it, the server takes button as held, except on a release"
        )]
        buttons: Option<Vec<MouseButton>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(
            description = "On a press: 1 for a single click, 2 for a double, 3 for a triple. Without it, the server counts presses less than half a second apart",
            range(min = 1)
        )]
        click_count: Option<u32>,
    },
    Wheel {
        delta_x: f32,
        delta_y: f32,
        #[serde(default, skip_serializing_if = "is_still")]
        #[schemars(
            description = "Movement on a third axis, for devices that have one. A terminal program has no way to hear it; other surfaces get it as it is"
        )]
        delta_z: f32,
        unit: WheelUnit,
        x_px: f32,
        y_px: f32,
        mods: String,
    },
}

fn is_still(delta: &f32) -> bool {
    *delta == 0.0
}

impl SurfaceEvent {
    pub fn for_revision(mut self, revision: Option<u32>) -> Self {
        if revision.is_some_and(|revision| revision >= crate::history::SERVER_SELECTION_REVISION) {
            return self;
        }
        match &mut self {
            Self::Mouse {
                buttons,
                click_count,
                ..
            } => {
                *buttons = None;
                *click_count = None;
            }
            Self::Wheel { delta_z, .. } => *delta_z = 0.0,
            Self::Paste { .. } | Self::Focus { .. } => {}
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FocusAction {
    In,
    Out,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MouseAction {
    Press,
    Release,
    Motion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    Four,
    Five,
    Six,
    Seven,
    Eight,
    Nine,
    Ten,
    Eleven,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WheelUnit {
    Lines,
    Pixels,
    Pages,
}

method! {
    Event {
        name: "surface.event",
        summary: "Send mouse, wheel, paste, or focus input using the terminal's active modes. API revision 33: when an attachment is given and its terminal is now in another workspace, the not_found refusal has moved_to in its data, the id of that workspace; nothing was written, so the same event can be sent there.",
        owner: crate::descriptor::Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        ordered: true,
        notes: &[
            super::terminal::LOST_ON_ITS_WAY,
            super::terminal::PROGRAM_HAS_ENDED,
            "The server keeps the selection of each client. A left press, motion with left held, then a release select text when the program does not listen to the mouse, or whenever shift is held. A double click selects a word, a triple click a line, and alt during the drag a rectangle.",
            "The release sends terminal.selection_copied to this client alone, in a surface_event. A click that selects nothing on a link sends terminal.url_clicked instead. The server opens no link and touches no clipboard.",
            "sent is false when nothing went to the program, as for a selection.",
            "A surface whose ui lists document before terminal takes no event, unless attachment names the session of the terminal the client draws for it."
        ],
        params: EventParams,
        result: Sent,
        examples: [({"workspace_id": 1, "surface_id": 7, "event": {"type": "paste", "payload": {"text": "hello"}}} => {"sent": true})],
    }
}

method! {
    SendKeystroke {
        name: "surface.send_keystroke",
        summary: "Send a press, repeat or release for a named key to a surface. A release may produce no bytes in the current terminal mode.",
        owner: WINDOW,
        fallback: HOST_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        capabilities: true,
        ordered: true,
        params: SendKeystrokeParams,
        result: Sent,
        examples: [({"surface_id": 7, "keystroke": "ctrl-c"} => {"sent": true})],
    }
}

method! {
    Split {
        name: "surface.split",
        summary: "Split a pane, or the whole area of a split, and start a terminal in the new pane.",
        owner: crate::descriptor::Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Async,
        capabilities: true,
        ordered: true,
        params: SplitParams,
        result: SplitDone,
        examples: [({"surface_id": 7, "direction": "vertical"} => {
            "split": true,
            "new_tab": false,
            "tab_id": 3,
            "direction": "vertical",
            "panes": 2,
            "surface_id": 9,
            "anchor_id": 7
        })],
    }
}
