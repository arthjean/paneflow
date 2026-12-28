use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::program_records::{ProgramRecordsParams, ProgramRecordsResult, ResumeRecordsResult};
use super::{EnvMap, NO_FALLBACK, NoParams, WriteScope};
use crate::descriptor::{Audience, Owner, Reply};

const HOST: Owner = Owner::Host;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Fields(pub Map<String, Value>);

impl JsonSchema for Fields {
    fn schema_name() -> Cow<'static, str> {
        "Fields".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "object"})
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HelloParams {
    #[schemars(description = "Name of the connecting client")]
    pub client: String,
    #[schemars(description = "Host protocol version the client speaks")]
    pub protocol: u32,
    #[schemars(
        description = "Terminal engine the client decodes; only the Paneflow window declares one"
    )]
    pub engine: Option<Fields>,
    pub build: Option<String>,
}

method! {
    HostHello {
        name: "host.hello",
        summary: "Open a host connection: the first request on every connection to the terminal host.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: HelloParams,
        result: Fields,
        examples: [({"client": "paneflow-cli", "protocol": 1} => {"pid": 4242, "host_instance": "h-1"})],
    }
}

method! {
    HostStatus {
        name: "host.status",
        summary: "Report the terminal host's resources and work counters.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: NoParams,
        result: Fields,
        examples: [({} => {"resources": {"live_runtimes": 2}, "counters": {}})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ShutdownParams {
    #[schemars(
        description = "Stop the live sessions instead of refusing while some run",
        extend("default" = false)
    )]
    pub force: Option<bool>,
    #[schemars(
        description = "Save the layout and live session manifests before a forced shutdown"
    )]
    pub save: Option<bool>,
}

method! {
    HostShutdown {
        name: "host.shutdown",
        summary: "Stop the terminal host, refusing while live sessions remain unless forced.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::PaneflowOnly,
        reply: Reply::Ready,
        params: ShutdownParams,
        result: Fields,
        examples: [({"force": true} => {"stopping": true, "host_instance": "h-1", "ended_sessions": 2, "unresolved": []})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionListParams {
    #[schemars(description = "List only the sessions of this workspace")]
    pub workspace: Option<String>,
}

method! {
    SessionList {
        name: "session.list",
        summary: "List the sessions the terminal host records.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: SessionListParams,
        result: Fields,
        examples: [({} => {"sessions": []})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CreateParams {
    #[schemars(description = crate::retry::KEY_DESCRIPTION)]
    pub idempotency_key: Option<String>,
    #[schemars(
        description = "The id of the new session, a UUID of your choice; the call is refused when a session already has it"
    )]
    pub session: Option<String>,
    pub workspace: Option<String>,
    pub cwd: Option<String>,
    #[schemars(description = "Program to run instead of the default shell")]
    pub shell: Option<String>,
    pub args: Option<Vec<String>>,
    pub env: Option<EnvMap>,
    pub cols: Option<u16>,
    pub rows: Option<u16>,
    pub title: Option<String>,
    pub appearance: Option<Fields>,
    pub cell: Option<Fields>,
    #[schemars(
        description = "normal, agent or cached: agent keeps at most 10,000 lines of history and cached 1,000, whatever terminal.scrollback_lines allows"
    )]
    pub profile: Option<String>,
    #[schemars(
        description = "Start the shell with a resume handoff for this argv and cwd; only the Paneflow window or worker may send it"
    )]
    pub resume: Option<ResumeParams>,
    #[schemars(
        description = "The terminal surface this session replaces: the layout names the session before the call answers, and the call is refused while the surface shows a running session; only the Paneflow window or worker may send it"
    )]
    pub surface_id: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ResumeParams {
    #[schemars(description = "The OSC 7577 record to resume")]
    pub record: Option<u64>,
    #[schemars(description = "A catalog command to resume, element by element")]
    pub argv: Option<Vec<String>>,
    #[schemars(description = "The absolute directory of the catalog command")]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RestartParams {
    #[schemars(description = "The session id")]
    pub session: String,
    #[schemars(description = "Refuse the call unless the session runs this launch generation")]
    pub generation: Option<u64>,
    #[schemars(
        description = "Start the shell with a resume handoff; only the Paneflow window or worker may send it"
    )]
    pub resume: Option<ResumeParams>,
    #[schemars(
        description = "The terminal surface that will show the session, as in session.create; without it, the surface the layout already gives the session; only the Paneflow window or worker may send it"
    )]
    pub surface_id: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PrepareResumeParams {
    #[schemars(description = "The session id")]
    pub session: String,
    #[schemars(description = "The OSC 7577 record to resume")]
    pub record: Option<u64>,
    #[schemars(description = "A catalog command to resume, element by element")]
    pub argv: Option<Vec<String>>,
    #[schemars(description = "The absolute directory of the catalog command")]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ResumeRecordsParams {
    #[schemars(description = "List only the records of this session")]
    pub session: Option<String>,
}

method! {
    SessionResumeRecords {
        name: "session.resume_records",
        summary: "List every OSC 7577 record with the verdict a restore would reach: trusted or not, the rule, and the command it would run.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: ResumeRecordsParams,
        result: ResumeRecordsResult,
        examples: [({} => {"records": [{"session": "123e4567-e89b-42d3-a456-426614174000", "record": 3, "owner": {"pid": 4242, "name": "claude"}, "program": "claude", "program_path": "/usr/local/bin/claude", "cwd": "/home/u/app", "reported_at": 1, "chosen": true, "trusted": true, "rule": "claude-code", "command": ["claude", "--resume", "0199abcd-0000-4000-8000-000000000000"], "env": ["CLAUDE_CONFIG_DIR=/home/u/.claude-work"], "untrusted_reason": null, "source": "report"}]})],
    }
}

method! {
    SessionProgramRecords {
        name: "session.program_records",
        summary: "List the statuses the programs of a terminal reported with OSC 7501, one per id. events.follow sends their changes as terminal.program_record_changed and terminal.program_record_removed.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: ProgramRecordsParams,
        result: ProgramRecordsResult,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000"} => {"records": [{"id": "build", "state": "working", "app": "cargo", "effective_app": "cargo", "updated_at_ms": 1, "generation": 1000, "owner": {"pid": 4242, "name": "cargo"}}]})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DiscardResumeParams {
    #[schemars(description = "The session id")]
    pub session: String,
    #[schemars(description = "The OSC 7577 record to forget")]
    pub record: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ResumeAttemptParams {
    #[schemars(description = "The calling pane's session id")]
    pub session: Option<String>,
    #[schemars(description = "The attempt id written in the handoff")]
    pub attempt: String,
    #[schemars(description = "started or failed")]
    pub outcome: String,
    #[schemars(description = "The process the launcher became or started")]
    pub pid: Option<u32>,
    #[schemars(description = "not_found, not_executable, cwd_missing or handoff_invalid")]
    pub reason: Option<String>,
}

method! {
    SessionPrepareResume {
        name: "session.prepare_resume",
        summary: "Write a resume handoff for a live session and return the launcher and handoff paths to type.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::PaneflowOnly,
        reply: Reply::Ready,
        params: PrepareResumeParams,
        result: Fields,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000", "record": 3} => {"attempt": "0123456789abcdef0123456789abcdef", "launcher": "/home/u/.paneflow/cache/bin/0.20.0/paneflow-resume", "handoff": "/home/u/.paneflow/sessions/123e4567-e89b-42d3-a456-426614174000/resume-0123456789abcdef0123456789abcdef.handoff", "record": 3})],
    }
}

method! {
    SessionDiscardResume {
        name: "session.discard_resume",
        summary: "Forget one OSC 7577 record of a session.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::PaneflowOnly,
        reply: Reply::Ready,
        params: DiscardResumeParams,
        result: Fields,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000", "record": 3} => {"manifest": {"session": "123e4567-e89b-42d3-a456-426614174000"}})],
    }
}

method! {
    SessionResumeAttempt {
        name: "session.resume_attempt",
        summary: "Report whether the resume launcher of a pane started its program.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::PaneOnly,
        reply: Reply::Ready,
        params: ResumeAttemptParams,
        result: Fields,
        examples: [({"attempt": "0123456789abcdef0123456789abcdef", "outcome": "started", "pid": 4242} => {"outcome": "started", "pid": 4242})],
    }
}

method! {
    SessionCreate {
        name: "session.create",
        summary: "Start a terminal session in the host. The call answers within 10 seconds: a program that is still starting then is answered with `pending_launch` true, and the session goes on starting. A `durability_error` beside it means that the program starts once a slow disk has taken the record of the session. Follow it with session.inspect until `pending_launch` is gone: `live` is then true, or `lifecycle` says why the program did not start. A program that fails to start before the answer is an error with data `{reason: launch_failed, session}`: the session stays listed, and a repeat with the same `idempotency_key` gives the same error.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: CreateParams,
        result: Fields,
        examples: [({"cwd": "/tmp"} => {"manifest": {"session": "123e4567-e89b-42d3-a456-426614174000"}})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionParams {
    #[schemars(description = "The session id")]
    pub session: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GenerationParams {
    #[schemars(description = "The session id")]
    pub session: String,
    #[schemars(description = "Refuse the call unless the session runs this launch generation")]
    pub generation: Option<u64>,
}

macro_rules! session_method {
    ($ty:ident, $name:literal, $summary:literal, $params:ty, $audience:expr, $result:tt) => {
        method! {
            $ty {
                name: $name,
                summary: $summary,
                owner: HOST,
                fallback: NO_FALLBACK,
                audience: $audience,
                reply: Reply::Ready,
                params: $params,
                result: Fields,
                examples: [({"session": "123e4567-e89b-42d3-a456-426614174000"} => $result)],
            }
        }
    };
}

session_method!(
    SessionInspect,
    "session.inspect",
    "Describe one session the host records.",
    SessionParams,
    Audience::Anyone,
    {"manifest": {"session": "123e4567-e89b-42d3-a456-426614174000"}}
);
session_method!(
    SessionStop,
    "session.stop",
    "Stop a live session. A `durability_error` in the reply means that the stop is not saved to disk yet.",
    GenerationParams,
    Audience::Anyone,
    {"manifest": {"session": "123e4567-e89b-42d3-a456-426614174000"}}
);
session_method!(
    SessionRestart,
    "session.restart",
    "Start an ended session again as its next generation. The call answers within 10 seconds: a program that is still starting then is answered with `pending_launch` true, and the session goes on starting. A `durability_error` beside it means that the program starts once a slow disk has taken the record of the session. Follow it with session.inspect until `pending_launch` is gone: `live` is then true, or `lifecycle` says why the program did not start. A program that fails to start before the answer is an error with data `{reason: launch_failed, session}`.",
    RestartParams,
    Audience::Anyone,
    {"manifest": {"session": "123e4567-e89b-42d3-a456-426614174000"}}
);
session_method!(
    SessionRemove,
    "session.remove",
    "Forget an ended session's record.",
    SessionParams,
    Audience::Anyone,
    {"removed": {"session": "123e4567-e89b-42d3-a456-426614174000"}}
);
session_method!(
    SessionClearHistory,
    "session.clear_history",
    "Drop every line above the one the cursor is on, the scrollback included. On Linux and macOS, a prompt of several lines that the shell marks stays whole. Nothing is sent to the program. While it uses the alternate screen or scrolls only part of the screen, the screen stays as it is.",
    GenerationParams,
    Audience::Anyone,
    {}
);
session_method!(
    SessionReset,
    "session.reset",
    "Return a session's terminal to its starting state, in every window that shows it. The program is not told.",
    GenerationParams,
    Audience::Anyone,
    {}
);

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InputParams {
    pub session: String,
    pub generation: Option<u64>,
    #[schemars(description = "Bytes to write, base64 encoded")]
    pub data: String,
    #[schemars(description = "program when the bytes are not typed by a person")]
    pub origin: Option<String>,
    pub scope: Option<WriteScope>,
    pub scope_session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "For a terminal of another host: the program shown when the bytes were typed, as the facts of its data stream give it. When another program has replaced it, the bytes are refused with reason program_replaced"
    )]
    pub remote_generation: Option<u64>,
}

method! {
    SessionInput {
        name: "session.input",
        summary: "Write bytes into a session's terminal.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        ordered: true,
        notes: &[
            "For a terminal of another host, the answer comes once the bytes are queued. When they are lost on their way, the next call of the same caller, unless it is a window, is refused with code conflict and reason input_after_a_loss. So are the pieces that follow it, up to one that ends with Enter and for 5 seconds at most once the connection is back. A caller that connected after the loss may be the same program, so it is refused within the same limit, unless it is known to run in another pane or on another device. For it, trying again is safe.",
        ],
        params: InputParams,
        result: Fields,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000", "data": "bHMK"} => {"accepted_bytes": 3})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BindParams {
    pub session: String,
    pub generation: Option<u64>,
    pub runtime_id: Option<String>,
}

method! {
    SessionRuntimeBind {
        name: "session.runtime.bind",
        summary: "Bind the agent runtime that runs in a session.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::PaneflowOnly,
        reply: Reply::Ready,
        params: BindParams,
        result: Fields,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000", "runtime_id": "claude"} => {"bound": true})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ResizeParams {
    pub session: String,
    pub generation: Option<u64>,
    pub cols: u16,
    pub rows: u16,
    pub cell: Option<Fields>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OwnParams {
    #[schemars(
        description = "The workspace of surface_id or surface_ids. Alone, it means every terminal of the workspace"
    )]
    pub workspace_id: Option<u64>,
    pub session: Option<String>,
    pub surface_id: Option<u64>,
    #[schemars(
        description = "Several terminals of workspace_id at once; an empty list means every terminal of the workspace"
    )]
    pub surface_ids: Option<Vec<u64>>,
    #[schemars(description = "Only with one terminal")]
    pub generation: Option<u64>,
    pub mode: Option<String>,
    #[schemars(description = "Only with one terminal")]
    pub preferred_size: Option<Fields>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DisownParams {
    #[schemars(
        description = "The workspace of surface_id or surface_ids. Alone, it means every terminal of the workspace"
    )]
    pub workspace_id: Option<u64>,
    pub session: Option<String>,
    pub surface_id: Option<u64>,
    #[schemars(
        description = "Several terminals of workspace_id at once; an empty list means every terminal of the workspace"
    )]
    pub surface_ids: Option<Vec<u64>>,
    #[schemars(description = "Only with one terminal")]
    pub generation: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SurfaceOwner {
    #[schemars(
        description = "The surface that shows the terminal, or the id the caller asked for it with; null when it has neither"
    )]
    pub surface_id: Option<u64>,
    pub session: String,
    #[schemars(description = "The client that owns the terminal now, or null")]
    pub owner: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SurfaceOwners {
    #[schemars(description = "The owner of the first terminal of surfaces, or null")]
    pub owner: Option<String>,
    #[schemars(
        description = "Each terminal once, in the order it was asked for, or by surface id when the whole workspace was"
    )]
    pub surfaces: Vec<SurfaceOwner>,
}

method! {
    SurfaceOwn {
        name: "surface.own",
        summary: "Take terminals or request them when their owner leaves. Use workspace_id with surface_id, with surface_ids or alone for all of them, a session, or a surface.list alias. A preferred_size with cols, rows, and cell applies once the caller owns the terminal: at once for a take or for a request while nobody owns it, at handoff for any other request.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        ordered: true,
        notes: &[
            "mode is take or request, take when absent.",
            "Without workspace_id, give session or a surface_id from surface.list.",
            "The caller must already show the terminals, through workspace.attach or an open data connection.",
            "One terminal that cannot be claimed fails the whole call, and no owner changes. Only a terminal has an owner: a workspace asked for as a whole skips its other surfaces.",
        ],
        params: OwnParams,
        result: SurfaceOwners,
        examples: [({"workspace_id": 1, "surface_ids": [7], "mode": "request"} => {
            "owner": "client-1",
            "surfaces": [{"surface_id": 7, "session": "123e4567-e89b-42d3-a456-426614174000", "owner": "client-1"}]
        })],
    }
}

method! {
    SurfaceDisown {
        name: "surface.disown",
        summary: "Give terminals back. One the caller owns goes to the client waiting for it with a request, else nobody owns it. One the caller waits for is no longer requested. Any other terminal is left as it is.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        ordered: true,
        notes: &[
            "Terminals are named as in surface.own, under the same conditions.",
        ],
        params: DisownParams,
        result: SurfaceOwners,
        examples: [({"workspace_id": 1} => {
            "owner": null,
            "surfaces": [{"surface_id": 7, "session": "123e4567-e89b-42d3-a456-426614174000", "owner": null}]
        })],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TerminalResizeParams {
    pub workspace_id: Option<u64>,
    pub session: Option<String>,
    pub surface_id: Option<u64>,
    pub generation: Option<u64>,
    pub cols: u16,
    pub rows: u16,
    pub cell: Option<Fields>,
}

method! {
    TerminalResize {
        name: "terminal.resize",
        summary: "Set the size this client wants for an attached terminal. It applies now when this client owns the terminal or nobody does, otherwise when this client becomes the owner. Use workspace_id and surface_id, a session, or a surface.list alias. The reply names the current owner, when there is one.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        ordered: true,
        notes: &[
            "With workspace_id, surface_id is required too. Without it, give session or a surface_id from surface.list.",
        ],
        params: TerminalResizeParams,
        result: Fields,
        examples: [({"surface_id": 1, "cols": 120, "rows": 40} => {"cols": 120, "rows": 40, "owner": "client:1"})],
    }
}

method! {
    SessionResize {
        name: "session.resize",
        summary: "Resize a session's terminal grid.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: ResizeParams,
        result: Fields,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000", "cols": 120, "rows": 40} => {"cols": 120, "rows": 40})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AppearanceParams {
    pub session: String,
    pub generation: Option<u64>,
    pub appearance: Fields,
}

method! {
    SessionAppearance {
        name: "session.appearance",
        summary: "Set the colors a session's terminal reports and a drawn surface uses. They apply now when this client owns the terminal or nobody does, otherwise when this client becomes the owner.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: AppearanceParams,
        result: Fields,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000", "appearance": {}} => {})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceParams {
    pub session: String,
    pub workspace: String,
}

method! {
    SessionWorkspace {
        name: "session.workspace",
        summary: "Record the workspace a session belongs to.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::PaneflowOnly,
        reply: Reply::Ready,
        params: WorkspaceParams,
        result: Fields,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000", "workspace": "223e4567-e89b-42d3-a456-426614174000"} => {})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TextParams {
    pub session: String,
    #[schemars(description = "Byte offset to resume from", extend("default" = 0))]
    pub from: Option<u64>,
}

method! {
    SessionText {
        name: "session.text",
        summary: "Read a session's text, one frame at a time.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: TextParams,
        result: Fields,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000"} => {"text": "$ ", "live": true, "next_offset": null})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StreamParams {
    pub session: String,
    pub generation: Option<u64>,
    pub from: Option<u64>,
}

method! {
    SessionAttach {
        name: "session.attach",
        summary: "Stream a session's checkpoint then its output to a client that decodes the engine.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Stream,
        params: StreamParams,
        result: Fields,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000"} => {"checkpoint": {}})],
    }
}

method! {
    SessionOutput {
        name: "session.output",
        summary: "Stream a session's output from an offset to a client that decodes the engine.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Stream,
        params: StreamParams,
        result: Fields,
        examples: [({"session": "123e4567-e89b-42d3-a456-426614174000", "from": 0} => {"offset": 0})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TrustFolderParams {
    #[schemars(description = "The restricted folder, as Paneflow lists it")]
    pub folder: String,
}

pub const SESSION_CREATE: &str = "session.create";
pub const SESSION_RESTART: &str = "session.restart";
pub const SESSION_RECONNECT: &str = "session.reconnect";

method! {
    Reconnect {
        name: "session.reconnect",
        summary: "Retry a remote terminal connection that needs an SSH answer.",
        owner: Owner::Worker,
        fallback: NO_FALLBACK,
        audience: Audience::WindowOnly,
        reply: Reply::Ready,
        local: true,
        notes: &[
            "An SSH question is shown privately to the window that requests the retry.",
        ],
        params: SessionParams,
        result: Fields,
        examples: [({"session": "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6"} => {"retrying": true})],
    }
}

method! {
    SandboxTrustFolder {
        name: "sandbox.trust_folder",
        summary: "Let Paneflow run the Git hooks, filters, and agent settings of a folder a sandboxed pane could write. Refused while a sandboxed pane is open there, or while a program it left behind still runs.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::WindowOnly,
        reply: Reply::Ready,
        local: true,
        notes: &[
            "Only the Paneflow window may call it.",
        ],
        params: TrustFolderParams,
        result: Fields,
        examples: [({"folder": "/home/me/project"} => {"trusted": true})],
    }
}

method! {
    AgentEvent {
        name: "agent.event",
        summary: "Report an agent hook event from inside a pane.",
        owner: HOST,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: Fields,
        result: Fields,
        examples: [({"kind": "ai.stop", "session": "123e4567-e89b-42d3-a456-426614174000"} => {"accepted": true})],
    }
}
