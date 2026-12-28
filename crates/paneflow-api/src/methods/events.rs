use std::collections::BTreeMap;
use std::sync::LazyLock;

use schemars::{JsonSchema, SchemaGenerator, generate::SchemaSettings};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::announcements::{ClipboardWritten, DesktopNotification, ProgressReport, ProgressState};
use super::availability::Availability;
use super::clients::ConnectionState;
use super::config::{ConfigProblem, ConfigReloaded, ShortcutProblem};
use super::facts::{
    AgentRow, AgentSummary, DeclaredStatus, ForegroundProcess, LifecycleStage, PaneFacts,
    PlanState, PlanUsage, PlanWindow, ProcessRef, ProjectionFrame, UsageFrame,
};
use super::host::{ClientCallError, ClientDescription, ListedClient, PerformOrigin};
use super::ports::TerminalPorts;
use super::program_records::{
    ProgramRecordChanged, ProgramRecordRemoved, ProgramResumeChanged, ProgramResumeSummary,
    ProgramStatusRecord, RecordChangeReason, RecordRemovalReason, ResumeChangeReason, ResumeSource,
};
use super::prompt::{EndReason, EndedFrame, FrameKind, PromptKind, PromptSpec, RequestedFrame};
use super::selection::{PointerNews, PrivateEvent, SelectionCopied, UrlClicked};
use super::server::CallerIdentity;
use super::terminal::CellPixels;
use super::{NO_FALLBACK, config::Severity};
use crate::descriptor::{Audience, Owner, Reply};
use crate::schema::{closed, validate};

pub const WORKSPACE_VIEW_CHANGED: &str = "workspace_view_changed";
pub const WORKSPACES_CHANGED: &str = "workspaces_changed";
pub const AGENT_STATE_CHANGED: &str = "agent.state_changed";
pub const AGENT_PROJECTION: &str = "agent.projection";
pub const TERMINAL_EXITED: &str = "terminal.exited";
pub const TERMINAL_BELL: &str = "terminal.bell";
pub const TERMINAL_STARTED: &str = "terminal.started";
pub const TERMINAL_RESTARTED: &str = "terminal.restarted";
pub const TERMINAL_PORTS_CHANGED: &str = "terminal.ports_changed";
pub const TERMINAL_PROGRAM_STATUS_CHANGED: &str = "terminal.program_status_changed";
pub const USAGE_CHANGED: &str = "usage.changed";

pub const CLIENT_PERFORM: &str = "client.perform";
pub const CLIENT_ACTION: &str = "client_action";
pub const CLIENT_JOINED: &str = "client_joined";
pub const CLIENT_CHANGED: &str = "client_changed";
pub const CLIENT_LEFT: &str = "client_left";
pub const CLIENT_PERFORMED: &str = "client_performed";
pub const CLIENT_CONNECTED: &str = "client_connected";
pub const CLIENT_CONNECTION_CHANGED: &str = "client_connection_changed";
pub const CLIENT_DISCONNECTED: &str = "client_disconnected";
pub const CLIENT_SCRIPT_EVENTS_DROPPED: &str = "client_script_events_dropped";
pub const CLIENT_SCRIPT_STOPPED: &str = "client_script_stopped";
pub const CLIENT_CALL_REQUESTED: &str = "client_call_requested";
pub const CLIENT_SHOWN: &str = "client_shown";
pub const HOSTS_CHANGED: &str = "hosts_changed";
pub const SURFACE_OWNER_CHANGED: &str = "surface_owner_changed";
pub const EVENT_DROPPED: &str = "event_dropped";
pub const SURFACE_EVENT: &str = "surface_event";
pub const AGENT_CHANGED: &str = "agent_changed";

pub const SURFACE_EMITTED: &str = "surface.emitted";
pub const SURFACE_TYPES_CHANGED: &str = "surface_types_changed";

pub const EVENTS_FOLLOW: &str = "events.follow";
const AGENT_FOLLOW: &str = "agent.follow";
const PROMPT_FOLLOW: &str = "prompt.follow";
const EXAMPLE_SESSION: &str = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6";
const EXAMPLE_TS: u64 = 1_763_600_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Layout,
    Terminal,
    Agent,
    Surface,
    Usage,
    Config,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Subject {
    Nothing,
    Workspace,
    Tab,
    Slot,
    Pane,
    Surface,
    Session,
}

impl Subject {
    const fn id(self) -> Option<&'static str> {
        match self {
            Self::Nothing => None,
            Self::Workspace => Some("workspace_id"),
            Self::Tab => Some("tab_id"),
            Self::Slot => Some("slot_id"),
            Self::Pane => Some("pane_id"),
            Self::Surface => Some("surface_id"),
            Self::Session => Some("session"),
        }
    }

    const fn ids(self) -> &'static [&'static str] {
        match self {
            Self::Nothing => &[],
            Self::Workspace => &["workspace_id"],
            Self::Tab => &["workspace_id", "tab_id"],
            Self::Slot => &["workspace_id", "tab_id", "slot_id"],
            Self::Pane => &["workspace_id", "tab_id", "slot_id", "pane_id"],
            Self::Surface => &[
                "workspace_id",
                "tab_id",
                "slot_id",
                "pane_id",
                "surface_id",
                "session",
            ],
            Self::Session => &["workspace_id", "surface_id", "session"],
        }
    }
}

pub struct LoggedEvent {
    pub kind: &'static str,
    pub summary: &'static str,
    pub family: Family,
    subject: Subject,
    data: fn(&mut SchemaGenerator) -> Value,
    example: fn() -> EventData,
}

macro_rules! logged_events {
    ($($variant:ident($data:ty) = $kind:literal, $family:ident, $subject:ident, $summary:literal, $example:expr;)+) => {
        #[derive(Debug, Clone, PartialEq)]
        pub enum EventData {
            $($variant($data),)+
        }

        impl EventData {
            pub const fn kind(&self) -> &'static str {
                match self {
                    $(Self::$variant(_) => $kind,)+
                }
            }

            pub fn fields(&self) -> Map<String, Value> {
                match self {
                    $(Self::$variant(data) => fields_of(data),)+
                }
            }
        }

        pub const LOGGED_EVENTS: &[LoggedEvent] = &[
            $(LoggedEvent {
                kind: $kind,
                summary: $summary,
                family: Family::$family,
                subject: Subject::$subject,
                data: |generator| generator.subschema_for::<$data>().to_value(),
                example: || EventData::$variant($example),
            },)+
        ];
    };
}

fn fields_of(data: &impl Serialize) -> Map<String, Value> {
    match json!(data) {
        Value::Object(fields) => fields,
        _ => Map::new(),
    }
}

logged_events! {
    WorkspaceCreated(CreatedWorkspace) = "workspace.created", Layout, Workspace,
        "A workspace was added, at the end of the list unless a workspace.moved follows.",
        CreatedWorkspace { title: "api".into(), space: None };
    WorkspaceClosed(NoData) = "workspace.closed", Layout, Workspace,
        "A workspace was removed.", NoData {};
    WorkspaceRenamed(WorkspaceTitle) = "workspace.renamed", Layout, Workspace,
        "A workspace has another title.", WorkspaceTitle { title: "api".into() };
    WorkspaceMoved(WorkspacePlace) = "workspace.moved", Layout, Workspace,
        "A workspace has another place in the list. When several moved at once, applying the events in order gives the new list.",
        WorkspacePlace { before_workspace_id: Some(2) };
    WorkspaceSelected(NoData) = "workspace.selected", Layout, Workspace,
        "A workspace became the active one.", NoData {};
    TabCreated(TabName) = "tab.created", Layout, Tab,
        "A tab was added to a workspace.", TabName { name: Some("tests".into()) };
    TabClosed(NoData) = "tab.closed", Layout, Tab, "A tab was removed.", NoData {};
    TabRenamed(TabName) = "tab.renamed", Layout, Tab,
        "A tab has another name, or none.", TabName { name: Some("tests".into()) };
    TabSelected(NoData) = "tab.selected", Layout, Tab,
        "Another tab became the active one of its workspace.", NoData {};
    SlotCreated(NoData) = "slot.created", Layout, Slot,
        "A place was added to a tab: it holds one pane, or a group of panes.", NoData {};
    SlotClosed(NoData) = "slot.closed", Layout, Slot, "A place was removed from a tab.", NoData {};
    PaneCreated(NoData) = "pane.created", Layout, Pane, "A pane was added to a place.", NoData {};
    PaneClosed(NoData) = "pane.closed", Layout, Pane, "A pane was removed.", NoData {};
    PaneFocused(PaneFocus) = "pane.focused", Layout, Pane,
        "Another pane of the tab has the focus.", PaneFocus { same_slot: false };
    SurfaceCreated(CreatedSurface) = "surface.created", Layout, Surface,
        "A surface was added to a pane.",
        CreatedSurface {
            type_name: "terminal".into(),
            variant: "terminal.shell".into(),
            label: "tests".into(),
            layer_id: None,
            ui: vec!["terminal".into()],
            drag: Vec::new(),
            drop: vec!["file".into(), "directory".into()],
            host: None,
        };
    SurfaceClosed(ClosedSurface) = "surface.closed", Layout, Surface,
        "A surface was removed.",
        ClosedSurface {
            type_name: "terminal".into(),
            variant: "terminal.shell".into(),
            label: "tests".into(),
            layer_id: None,
            reason: CloseReason::Exit,
            host: None,
        };
    SurfaceEmitted(EmittedEvent) = "surface.emitted", Surface, Surface,
        "A surface sent one of the events its type declares.",
        EmittedEvent { type_name: "meter".into(), name: "crossed".into(), payload: json!({"value": 12}) };
    SurfaceAvailabilityChanged(ChangedAvailability) = "surface.availability_changed", Surface, Surface,
        "A surface became unavailable, starts again, or can be used again. The view of its workspace has a new revision too.",
        ChangedAvailability {
            availability: Some(Availability {
                retry_at: Some("2026-12-24T15:04:05Z".into()),
                ..Availability::unavailable("restore_failed", "The surface could not start again.")
            }),
        };
    SurfaceRenamed(NoData) = "surface.renamed", Layout, Surface,
        "A surface has another name.", NoData {};
    LayoutChanged(ChangedRevision) = "layout.changed", Layout, Tab,
        "The panes of a tab are arranged another way.", ChangedRevision { revision: 13 };
    WorkspaceViewChanged(ChangedRevision) = "workspace_view_changed", Layout, Workspace,
        "A workspace's view changed. data.revision is its new revision, not the view: a client holding a lower revision reads workspace.view. Titles, program status and agent state never send it.",
        ChangedRevision { revision: 1_763_600_000_000_042 };
    WorkspacesChanged(NoData) = "workspaces_changed", Layout, Nothing,
        "A workspace was added, removed, renamed, reordered or made active: read workspace.list.",
        NoData {};
    TerminalCwdChanged(TerminalCwd) = "terminal.cwd_changed", Terminal, Session,
        "The program in a terminal works in another directory.",
        TerminalCwd { cwd: "/home/me/project".into(), owner: Some(ProcessRef { pid: 4242, name: "zsh".into() }) };
    TerminalTitleChanged(TerminalTitle) = "terminal.title_changed", Terminal, Session,
        "The program in a terminal set another title.",
        TerminalTitle { title: "cargo build".into(), owner: Some(ProcessRef { pid: 4242, name: "cargo".into() }) };
    TerminalSizeChanged(TerminalSizeChange) = "terminal.size_changed", Terminal, Session,
        "A terminal has another size.",
        TerminalSizeChange { cols: 120, rows: 40, cell: CellPixels { width: 9, height: 18 }, owner: Some("client:1".into()), client_id: Some("client:1".into()) };
    TerminalBell(TerminalBellRung) = "terminal.bell", Terminal, Session,
        "The program in a terminal rang the bell.",
        TerminalBellRung { bell_at_ms: EXAMPLE_TS };
    TerminalClipboardWritten(ClipboardWritten) = "terminal.clipboard_written", Terminal, Session,
        "A program in a terminal copied text with OSC 52. The server writes no clipboard: each client decides. When a program copies many times in quick succession some copies send no event, but the last one always does.",
        ClipboardWritten::of(EXAMPLE_TS, "copied");
    TerminalDesktopNotification(DesktopNotification) = "terminal.desktop_notification", Terminal, Session,
        "A program in a terminal asked to notify the user, with OSC 9 or 777. A terminal sends at most three a minute, and the same text once. Every client gets the event: take the notification with surface.announcements before showing it.",
        DesktopNotification { id: EXAMPLE_TS, title: "cargo".into(), body: "Build finished".into() };
    TerminalProgressReport(ProgressReport) = "terminal.progress_report", Terminal, Session,
        "A program in a terminal reported its progress with OSC 9;4. Quick reports arrive as one event with the last of them, and one that repeats itself is sent every five seconds.",
        ProgressReport { state: ProgressState::Set, progress: Some(40), id: EXAMPLE_TS };
    TerminalExited(TerminalEnd) = "terminal.exited", Terminal, Session,
        "The program in a terminal ended, or the server lost it. An end the server could not verify has lifecycle unverified, and a second event follows once the server knows it.",
        TerminalEnd { lifecycle: LifecycleStage::Exited, exit_code: Some(0), signal: None };
    TerminalStarted(TerminalStart) = "terminal.started", Terminal, Session,
        "A session runs for the first time. A window can name a session in the layout before it starts it: this event tells when to attach.",
        TerminalStart { generation: 1, lifecycle: LifecycleStage::Running };
    TerminalRestarted(TerminalStart) = "terminal.restarted", Terminal, Session,
        "A session runs again under the same id.",
        TerminalStart { generation: 2, lifecycle: LifecycleStage::Running };
    TerminalForegroundChanged(TerminalForeground) = "terminal.foreground_changed", Terminal, Session,
        "Another process runs in the foreground of a terminal.",
        TerminalForeground {
            generation: 3,
            foreground: Some(ForegroundProcess { pid: 4242, name: "cargo".into(), argv0: Some("cargo".into()), cwd: None }),
            ancestors: vec![ProcessRef { pid: 4200, name: "zsh".into() }],
        };
    TerminalPortsChanged(TerminalPorts) = "terminal.ports_changed", Terminal, Session,
        "The ports the programs of a terminal listen on changed: the same object surface.ports returns, at most once a second for a terminal. After a cut, read surface.ports once.",
        super::ports::example();
    TerminalProgramStatusChanged(TerminalProgramStatus) = "terminal.program_status_changed", Terminal, Session,
        "The status a program declares for itself changed.",
        TerminalProgramStatus {
            declared_status: Some(DeclaredStatus { state: "working".into(), app: "claude".into(), turns: 1, ..DeclaredStatus::default() }),
            program_status_capable: true,
            program_status_reported: true,
        };
    TerminalResumeRecordChanged(TerminalResumeRecord) = "terminal.resume_record_changed", Terminal, Surface,
        "The conversation a surface would resume changed, or there is none left.",
        TerminalResumeRecord { agent_session: Some(ResumeRecord { runtime: "claude".into(), id: "7d0c".into(), cwd: Some("/home/me/project".into()) }) };
    TerminalProgramRecordChanged(Box<ProgramRecordChanged>) = "terminal.program_record_changed", Terminal, Session,
        "A program reported one of its statuses with OSC 7501. Every report of an id sends one, identical ones included. A terminal that sends more than 64 in a burst, or 32 a second, gets its waiting changes merged by id: the newest state of each id always arrives. An id removed and reported again while it waits sends only its new state, with a higher generation.",
        Box::new(ProgramRecordChanged {
            id: "build/test".into(),
            record: example_program_record(),
            reason: RecordChangeReason::Report,
        });
    TerminalProgramRecordRemoved(ProgramRecordRemoved) = "terminal.program_record_removed", Terminal, Session,
        "Statuses reported with OSC 7501 are gone, with the reason. An id that comes and goes while a terminal's changes wait to be merged sends nothing.",
        ProgramRecordRemoved { ids: vec!["build".into(), "build/test".into()], reason: RecordRemovalReason::Prompt };
    TerminalProgramResumeChanged(ProgramResumeChanged) = "terminal.program_resume_changed", Terminal, Session,
        "The programs a terminal would restart, reported with OSC 7577 or detected, changed. The list is read when the event is sent, so quick changes can arrive as one event with the last reason.",
        ProgramResumeChanged { records: vec![example_resume_summary()], reason: ResumeChangeReason::Report };
    AgentStateChanged(AgentState) = "agent.state_changed", Agent, Session,
        "The agent in a terminal changed state.",
        AgentState { tool: Some("claude".into()), previous: "busy".into(), state: "attention".into() };
    AgentProjection(Box<ProjectionFrame>) = "agent.projection", Agent, Session,
        "One reduced agent transition, the same frame agent.follow sends.",
        Box::new(example_projection());
    UsageChanged(UsageChange) = "usage.changed", Usage, Nothing,
        "The plan limits or the activity ledger changed.",
        UsageChange { usage: example_usage() };
    PluginsChanged(PluginsChanged) = "plugins_changed", Config, Nothing,
        "The list of configured plugins changed",
        PluginsChanged { generation: 3 };
    NetworkPluginsChanged(NetworkPluginsChanged) = "network_plugins_changed", Config, Nothing,
        "Network plugin states changed. Read server.status on the local socket for a sign-in link.",
        NetworkPluginsChanged { network_plugins: Vec::new() };
    TailscaleStatusChanged(TailscaleStatusChanged) = "tailscale_status_changed", Config, Nothing,
        "The built-in Tailscale status changed. Read server.status on the local socket for a sign-in link.",
        super::tailscale::Status::disabled(None);
    SurfaceTypesChanged(ChangedTypes) = "surface_types_changed", Config, Nothing,
        "Types of surface were added, replaced, removed, stopped or started again: read surface_type.list. Changes close together come as one event.",
        ChangedTypes { generation: 3, types: vec!["meter".into()] };
    ConfigReloaded(ConfigReloaded) = "config.reloaded", Config, Nothing,
        "init.lua was loaded again. When ok is false the previous configuration stayed active.",
        ConfigReloaded {
            ok: false,
            found: true,
            path: "/home/me/.paneflow/init.lua".into(),
            actions: 2,
            bindings: 1,
            errors: 1,
            warnings: 0,
            problem: Some(ConfigProblem { file: Some("init.lua".into()), line: Some(7), severity: Severity::Error, message: "unexpected symbol near 'end'".into(), action: None, key: None, mode: None }),
        };
    KeymapChanged(KeymapChange) = "keymap_changed", Config, Nothing,
        "The key bindings changed: read client.keymap unless you already hold this revision.",
        KeymapChange {
            revision: 4,
            generation: 2,
            hash: "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08".into(),
        };
    ConfigError(ShortcutProblem) = "config_error", Config, Nothing,
        "A shortcut could not be read, or the action it runs failed.",
        ShortcutProblem { source: "init.lua:12".into(), file: Some("init.lua".into()), line: Some(12), key: "ctrl-alt-d".into(), message: "no action named dev".into() };
}

pub(super) fn example_program_record() -> ProgramStatusRecord {
    ProgramStatusRecord {
        id: "build/test".into(),
        state: "working".into(),
        kind: None,
        progress: Some(40),
        app: String::new(),
        effective_app: "cargo".into(),
        title: "Tests".into(),
        message: "12 of 30".into(),
        updated_at_ms: EXAMPLE_TS,
        generation: EXAMPLE_TS * 1000,
        owner: Some(ProcessRef {
            pid: 4242,
            name: "cargo".into(),
        }),
    }
}

pub(super) fn example_resume_summary() -> ProgramResumeSummary {
    ProgramResumeSummary {
        record: 3,
        owner: ProcessRef {
            pid: 4242,
            name: "claude".into(),
        },
        program: "claude".into(),
        cwd: "/home/me/project".into(),
        reported_at: EXAMPLE_TS,
        source: ResumeSource::Report,
        chosen: true,
        trusted: true,
        rule: Some("claude-code".into()),
        untrusted_reason: None,
    }
}

fn example_projection() -> ProjectionFrame {
    ProjectionFrame {
        session: EXAMPLE_SESSION.into(),
        kind: Some("ai.stop".into()),
        tool: Some("claude".into()),
        pid: Some(4242),
        emitted_at_ms: Some(EXAMPLE_TS),
        agent: Some(AgentSummary {
            tool: "claude".into(),
            state: "finished".into(),
            source: "terminal".into(),
            active_tool_name: None,
            message: None,
            last_result: Some("Tests pass".into()),
            provider_session_id: Some("7d0c".into()),
            transcript_path: None,
            pid: Some(4242),
            waiting_since_ms: None,
            last_event_at_ms: Some(EXAMPLE_TS),
            errored: false,
            stale: false,
            updated_at_ms: EXAMPLE_TS,
        }),
        activity_source: "declared".into(),
        status: "idle".into(),
        outcome: Some("completed".into()),
        facts: PaneFacts::default(),
        updated_at_ms: EXAMPLE_TS,
        ..ProjectionFrame::default()
    }
}

fn example_usage() -> UsageFrame {
    UsageFrame {
        plans: vec![PlanUsage {
            agent: "codex".into(),
            config_dir: "/home/me/.codex".into(),
            label: "Default".into(),
            state: PlanState::Reported,
            primary: Some(PlanWindow {
                used_percent: 12.5,
                window_secs: 18_000,
                resets_at: 1_763_610_000,
            }),
            secondary: None,
            received_at_ms: Some(EXAMPLE_TS),
            agent_version: None,
            email: None,
            plan: None,
            updated_at_ms: EXAMPLE_TS,
        }],
        ledger_revision: 3,
        ..UsageFrame::default()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NoData {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CreatedSurface {
    #[serde(rename = "type")]
    pub type_name: String,
    #[schemars(description = "Full name of the variant")]
    pub variant: String,
    #[schemars(
        description = "The name of the surface, or the short name of its variant when it has none"
    )]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The floating window that holds the pane; absent when it is tiled")]
    pub layer_id: Option<u64>,
    #[schemars(description = "The interfaces that can show it, the preferred one first")]
    pub ui: Vec<String>,
    pub drag: Vec<String>,
    pub drop: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The host the surface runs on, as the ID of a record from hosts.list. Left out when it runs on this server"
    )]
    pub host: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CloseReason {
    #[schemars(description = "Someone closed it")]
    Request,
    #[schemars(description = "It ended on its own: its program exited, or it could not start")]
    Exit,
    #[schemars(description = "Its workspace was closed")]
    Workspace,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClosedSurface {
    #[serde(rename = "type")]
    pub type_name: String,
    #[schemars(description = "Full name of the variant")]
    pub variant: String,
    #[schemars(
        description = "The name of the surface, or the short name of its variant when it has none"
    )]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The floating window that holds the pane; absent when it is tiled")]
    pub layer_id: Option<u64>,
    pub reason: CloseReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The host the surface ran on, as the ID of a record from hosts.list, which may no longer list it. Left out when it ran on this server"
    )]
    pub host: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EmittedEvent {
    #[serde(rename = "type")]
    #[schemars(description = "The type of the surface")]
    pub type_name: String,
    #[schemars(description = "Name of the event, as surface.describe lists it")]
    pub name: String,
    #[schemars(description = "In the shape of the schema the type gives for the event")]
    pub payload: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChangedAvailability {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The availability workspace.view and surface.describe now give; absent once the surface can be used"
    )]
    pub availability: Option<Availability>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PluginsChanged {
    pub generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NetworkPluginsChanged {
    pub network_plugins: Vec<super::host::NetworkPluginStatus>,
}

pub type TailscaleStatusChanged = super::tailscale::Status;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChangedTypes {
    #[schemars(description = "The generation surface_type.list now returns")]
    pub generation: u64,
    #[schemars(description = "Names of the types that changed")]
    pub types: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CreatedWorkspace {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The id of the space it is in; absent outside every space")]
    pub space: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceTitle {
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspacePlace {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The workspace it now comes before; absent when it is the last one")]
    pub before_workspace_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TabName {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The name the user gave the tab; absent when it has none and shows a title of its own"
    )]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PaneFocus {
    #[schemars(
        description = "Whether the focus stayed in its place and moved to another pane of the group there"
    )]
    pub same_slot: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChangedRevision {
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KeymapChange {
    pub revision: u64,
    #[schemars(description = "How many times this server has read its configuration")]
    pub generation: u64,
    #[schemars(
        description = "SHA-256 of init.lua and the modules it requires while it loads; empty without a file"
    )]
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TerminalCwd {
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The process in the foreground when the folder was reported")]
    pub owner: Option<ProcessRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TerminalSizeChange {
    pub cols: u16,
    pub rows: u16,
    #[schemars(description = "Size of one cell in pixels")]
    pub cell: CellPixels,
    #[schemars(description = "The client whose size the terminal follows, or null")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The client whose call changed the size; absent when no call did")]
    pub client_id: Option<String>,
}

impl TerminalSizeChange {
    pub fn same_dimensions(&self, other: &Self) -> bool {
        (self.cols, self.rows, self.cell) == (other.cols, other.rows, other.cell)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TerminalTitle {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The process in the foreground when the title was set")]
    pub owner: Option<ProcessRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TerminalBellRung {
    pub bell_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TerminalEnd {
    pub lifecycle: LifecycleStage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Set when lifecycle is exited")]
    pub exit_code: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The signal that ended the program, on Unix")]
    pub signal: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TerminalStart {
    #[schemars(description = "How many times the session was started, from 1")]
    pub generation: u64,
    pub lifecycle: LifecycleStage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TerminalForeground {
    #[schemars(description = "Which change this is, from 1, since the server started")]
    pub generation: u64,
    pub foreground: Option<ForegroundProcess>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "The parents of foreground, the nearest first, up to the program the terminal was started with"
    )]
    pub ancestors: Vec<ProcessRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TerminalProgramStatus {
    #[schemars(description = "What the program last declared; null when it declares nothing")]
    pub declared_status: Option<DeclaredStatus>,
    #[schemars(description = "Whether the program can declare a status")]
    pub program_status_capable: bool,
    #[schemars(description = "Whether it declared one since it started")]
    pub program_status_reported: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResumeRecord {
    #[schemars(description = "The agent runtime, such as claude or codex")]
    pub runtime: String,
    #[schemars(description = "The agent's own conversation id; empty means its latest one")]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TerminalResumeRecord {
    pub agent_session: Option<ResumeRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentState {
    pub tool: Option<String>,
    #[schemars(description = "idle, busy, attention or errored")]
    pub previous: String,
    #[schemars(description = "idle, busy, attention or errored")]
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsageChange {
    pub usage: UsageFrame,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HostsChanged {
    #[schemars(description = "The hash hosts.list now returns")]
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PerformRequest {
    #[schemars(description = "Name it in client.reply")]
    pub request_id: String,
    pub action: String,
    #[schemars(description = "The arguments of client.perform, null when it had none")]
    pub args: Value,
    #[serde(default)]
    pub origin: PerformOrigin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Who called client.perform")]
    pub requester: Option<PerformRequester>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PerformRequester {
    #[schemars(
        description = "A client of client.list, or an id of its own for a single HTTP call or the server's configuration"
    )]
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "What the caller said about itself")]
    pub info: Option<ClientDescription>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Who the server knows the caller to be")]
    pub identity: Option<CallerIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClientJoined {
    pub client: ListedClient,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClientLeft {
    pub client_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PerformOutcome {
    Performed,
    Refused,
    Failed,
    Timeout,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClientPerformed {
    #[schemars(description = "The client that was asked")]
    pub client_id: String,
    pub action: String,
    pub requester: PerformRequester,
    pub outcome: PerformOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Why it was not performed; absent when it was")]
    pub error: Option<ClientCallError>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClientConnected {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Absent when the client attached to every workspace")]
    pub workspace_id: Option<u64>,
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Who the server knows the client to be")]
    pub identity: Option<CallerIdentity>,
    #[schemars(description = "When it attached, as an RFC 3339 time in UTC")]
    pub connected_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClientConnectionChanged {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Absent when the client is attached to every workspace")]
    pub workspace_id: Option<u64>,
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Who the server knows the client to be")]
    pub identity: Option<CallerIdentity>,
    pub connection_state: ConnectionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Absent once the client is connected again")]
    pub connection_lost_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClientDisconnected {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Absent when the client was attached to every workspace")]
    pub workspace_id: Option<u64>,
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Who the server knows the client to be")]
    pub identity: Option<CallerIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClientScriptEventsDropped {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The workspace of the first event its scripts missed")]
    pub workspace_id: Option<u64>,
    pub client_id: String,
    #[schemars(description = "The first event its scripts missed, such as terminal.exited")]
    pub event_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClientScriptStopped {
    pub client_id: String,
    #[schemars(
        description = "Why, in one sentence; empty for a sandboxed program told about another client"
    )]
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClientCallRequested {
    #[schemars(description = "Name it in client.reply")]
    pub request_id: String,
    #[schemars(description = "The id this client gave the server in client.action")]
    pub server: String,
    pub method: String,
    pub args: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClientAction {
    pub action: String,
    pub args: Option<Map<String, Value>>,
    #[schemars(description = "Whether the user pressed the key, not a program")]
    pub user: bool,
    #[schemars(description = "Whether the key was held down")]
    pub repeat: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The window_id the client gave with the key")]
    pub window_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClientShown {
    pub surface_id: u64,
    #[schemars(description = "Whether the user pressed the key, not a program")]
    pub user: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The window_id the client gave with the key")]
    pub window_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SurfaceOwnerChanged {
    #[schemars(description = "The terminal session id the host assigned")]
    pub session: String,
    #[schemars(description = "null while no workspace shows the session")]
    pub workspace_id: Option<u64>,
    #[schemars(
        description = "The surface that shows the session, or the id this client asked for it with"
    )]
    pub surface_id: Option<u64>,
    #[schemars(description = "The client whose size the terminal has; null when nobody owns it")]
    pub owner: Option<String>,
    pub previous_owner: Option<String>,
    #[schemars(
        description = "What moved the ownership: take, request, create, disown, detach, lost, disconnect, restore or undo"
    )]
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EventDropped {
    #[schemars(description = "The name of the event that was not delivered")]
    pub event_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The type inside its payload, such as terminal.title_changed in a surface_event"
    )]
    pub payload_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The terminal session id the host assigned")]
    pub session: Option<String>,
    #[schemars(description = "Bytes of the event's {type, payload} object")]
    pub size: u64,
}

impl EventDropped {
    pub fn of(event_type: &str, payload: &Value) -> Self {
        Self {
            event_type: event_type.to_string(),
            payload_type: payload["type"].as_str().map(str::to_owned),
            workspace_id: payload["workspace_id"].as_u64(),
            surface_id: payload["surface_id"].as_u64(),
            session: payload["session"].as_str().map(str::to_owned),
            size: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EndTag {
    End,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StreamEnd {
    #[serde(rename = "type")]
    pub kind: EndTag,
    pub reason: String,
}

impl StreamEnd {
    pub fn because(reason: impl Into<String>) -> Self {
        Self {
            kind: EndTag::End,
            reason: reason.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UsageTag {
    Usage,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsageNotice {
    #[serde(rename = "type")]
    pub kind: UsageTag,
    pub usage: UsageFrame,
}

impl UsageNotice {
    pub const fn new(usage: UsageFrame) -> Self {
        Self {
            kind: UsageTag::Usage,
            usage,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotTag {
    Snapshot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SnapshotNotice {
    #[serde(rename = "type")]
    pub kind: SnapshotTag,
    #[schemars(description = "One row per session, as agent.snapshot returns them")]
    pub sessions: Vec<AgentRow>,
}

impl SnapshotNotice {
    pub const fn new(sessions: Vec<AgentRow>) -> Self {
        Self {
            kind: SnapshotTag::Snapshot,
            sessions,
        }
    }
}

pub fn logged_event(kind: &str) -> Option<&'static LoggedEvent> {
    LOGGED_EVENTS.iter().find(|event| event.kind == kind)
}

pub fn is_logged_event_type(kind: &str) -> bool {
    logged_event(kind).is_some()
}

pub fn is_structural_event_type(kind: &str) -> bool {
    logged_event(kind).is_some_and(|event| event.family == Family::Layout)
}

const ONLY_FOLLOWED: &[&str] = &[
    "terminal.program_record_changed",
    "terminal.program_record_removed",
    "terminal.program_resume_changed",
];

pub fn reaches_attached_clients(logged: &str) -> bool {
    !ONLY_FOLLOWED.contains(&logged)
}

pub fn attached_event_name(logged: &str) -> &str {
    match logged_event(logged).map(|event| event.family) {
        Some(Family::Terminal) => SURFACE_EVENT,
        Some(Family::Agent) => AGENT_CHANGED,
        _ => logged,
    }
}

struct Variant {
    kind: Option<&'static str>,
    schema: Box<dyn Fn(&mut SchemaGenerator) -> Value + Send + Sync>,
    example: Value,
}

impl Variant {
    fn typed<T: JsonSchema + Serialize>(kind: Option<&'static str>, example: &T) -> Self {
        Self {
            kind,
            schema: Box::new(move |generator| {
                let mut schema = inline_schema::<T>(generator);
                if let Some(kind) = kind {
                    schema["properties"]["type"] = json!({"const": kind});
                }
                schema
            }),
            example: json!(example),
        }
    }

    fn logged(event: &'static LoggedEvent) -> Self {
        Self {
            kind: Some(event.kind),
            schema: Box::new(|generator| {
                let mut schema = inline_schema::<Event>(generator);
                event.narrow(&mut schema, "data", generator);
                schema
            }),
            example: json!(event.example()),
        }
    }

    fn attached(event: &'static LoggedEvent) -> Self {
        Self {
            kind: Some(event.kind),
            schema: Box::new(|generator| {
                let mut schema = inline_schema::<AttachedEvent>(generator);
                event.narrow(&mut schema, "payload", generator);
                schema
            }),
            example: json!(AttachedEvent::from(event.example())),
        }
    }

    fn private(private: &'static PrivateKind) -> Self {
        let kind = (private.example)().kind();
        Self {
            kind: Some(kind),
            schema: Box::new(move |generator| {
                let mut schema = inline_schema::<PrivateEvent>(generator);
                schema["properties"]["type"] = json!({"const": kind});
                schema["properties"]["payload"] = (private.payload)(generator);
                schema
            }),
            example: json!(private.event()),
        }
    }
}

fn inline_schema<T: JsonSchema>(generator: &mut SchemaGenerator) -> Value {
    T::json_schema(generator).to_value()
}

impl LoggedEvent {
    fn example(&self) -> Event {
        let ids = self.subject.ids();
        let id = |name: &str, value: u64| ids.contains(&name).then_some(value);
        let data = (self.example)();
        Event {
            seq: 42,
            ts: EXAMPLE_TS,
            kind: self.kind.to_string(),
            ids: EventIds {
                workspace_id: id("workspace_id", 1),
                tab_id: id("tab_id", 2),
                slot_id: id("slot_id", 4),
                pane_id: id("pane_id", 5),
                surface_id: id("surface_id", 7),
                session: ids
                    .contains(&"session")
                    .then(|| EXAMPLE_SESSION.to_string()),
            },
            data: data.fields(),
        }
    }

    fn narrow(&self, envelope: &mut Value, body: &str, generator: &mut SchemaGenerator) {
        if let Some(fields) = envelope["properties"].as_object_mut() {
            fields.retain(|name, _| !EVENT_ID_NAMES.contains(&name.as_str()) || self.names(name));
            fields.insert("type".into(), json!({"const": self.kind}));
            fields.insert(body.into(), (self.data)(generator));
        }
        if let (Some(id), Some(required)) = (self.subject.id(), envelope["required"].as_array_mut())
        {
            required.push(json!(id));
        }
    }

    fn names(&self, id: &str) -> bool {
        self.subject.ids().contains(&id)
    }
}

pub fn logged_descriptions() -> Vec<Value> {
    LOGGED_EVENTS
        .iter()
        .map(|event| {
            let generator = &mut generator();
            let data = (event.data)(generator);
            json!({
                "name": event.kind,
                "description": event.summary,
                "ids": event.subject.ids(),
                "payload": rooted(data, generator),
                "examples": [event.example()],
            })
        })
        .collect()
}

struct PrivateKind {
    summary: &'static str,
    example: fn() -> PointerNews,
    payload: fn(&mut SchemaGenerator) -> Value,
}

const PRIVATE_KINDS: &[PrivateKind] = &[
    PrivateKind {
        summary: "Your mouse selected text in a terminal. Only the client that selected it is told, and the event is never logged.",
        example: || {
            PointerNews::SelectionCopied(SelectionCopied {
                text: Some("cargo test".into()),
                id: None,
                bytes: 10,
            })
        },
        payload: inline_schema::<SelectionCopied>,
    },
    PrivateKind {
        summary: "Your mouse clicked a link in a terminal. Only the client that clicked is told, and the event is never logged.",
        example: || {
            PointerNews::UrlClicked(UrlClicked {
                url: "https://paneflow.dev/docs".into(),
            })
        },
        payload: inline_schema::<UrlClicked>,
    },
];

impl PrivateKind {
    fn event(&self) -> PrivateEvent {
        PrivateEvent::new(
            EXAMPLE_TS,
            (1, 7),
            EXAMPLE_SESSION.into(),
            &(self.example)(),
        )
    }
}

pub fn private_descriptions() -> Vec<Value> {
    PRIVATE_KINDS
        .iter()
        .map(|private| {
            let generator = &mut generator();
            let payload = (private.payload)(generator);
            json!({
                "name": (private.example)().kind(),
                "description": private.summary,
                "payload": rooted(payload, generator),
            })
        })
        .collect()
}

const EVENT_ID_NAMES: &[&str] = &[
    "workspace_id",
    "tab_id",
    "slot_id",
    "pane_id",
    "surface_id",
    "session",
];

pub struct ClientEvent {
    pub name: &'static str,
    pub summary: String,
    variants: Vec<Variant>,
}

fn generator() -> SchemaGenerator {
    SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator()
}

fn rooted(mut schema: Value, generator: &mut SchemaGenerator) -> Value {
    schema["$schema"] = json!(crate::schema::META_SCHEMA);
    let definitions = generator.take_definitions(true);
    if !definitions.is_empty() {
        schema["$defs"] = Value::Object(definitions);
    }
    schema
}

impl ClientEvent {
    fn new(name: &'static str, summary: impl Into<String>, variants: Vec<Variant>) -> Self {
        Self {
            name,
            summary: summary.into(),
            variants,
        }
    }

    fn sent<T: JsonSchema + Serialize>(name: &'static str, summary: &str, example: &T) -> Self {
        Self::new(name, summary, vec![Variant::typed(None, example)])
    }

    pub fn payload_schema(&self) -> Value {
        let generator = &mut generator();
        let mut forms: Vec<Value> = self
            .variants
            .iter()
            .map(|variant| (variant.schema)(generator))
            .collect();
        let schema = match forms.len() {
            1 => forms.remove(0),
            _ => json!({"oneOf": forms}),
        };
        rooted(schema, generator)
    }

    pub fn examples(&self) -> Vec<Value> {
        self.variants
            .iter()
            .map(|variant| variant.example.clone())
            .collect()
    }

    pub fn types(&self) -> impl Iterator<Item = &'static str> {
        self.variants.iter().filter_map(|variant| variant.kind)
    }

    pub fn is_stream(&self) -> bool {
        [EVENTS_FOLLOW, AGENT_FOLLOW, PROMPT_FOLLOW].contains(&self.name)
    }
}

const FOLLOWED: &str = "Sent after client.follow names the stream of the same name; the payload is one frame of that stream.";
const TO_ITS_WORKSPACE: &str =
    "Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.";
const TO_EVERY_ATTACHED: &str = "Sent to every client attached to a workspace.";
const TO_THOSE_WHO_FOLLOW_SURFACES: &str = "Sent to the clients attached to its workspace with workspace.attach, or with workspace.attach_all and event_scope all.";
const TO_THE_WHOLE_SCOPE: &str =
    "Sent to the clients attached with workspace.attach_all and event_scope all.";

fn audience(event: &LoggedEvent) -> &'static str {
    match event.kind {
        WORKSPACES_CHANGED
        | SURFACE_TYPES_CHANGED
        | super::config::KEYMAP_CHANGED
        | super::config::CONFIG_ERROR => TO_EVERY_ATTACHED,
        _ if event.family == Family::Layout => TO_ITS_WORKSPACE,
        _ if event.family == Family::Surface => TO_THOSE_WHO_FOLLOW_SURFACES,
        _ => TO_THE_WHOLE_SCOPE,
    }
}

const EXAMPLE_CLIENT: &str = "client:6f1c2b9e-3d4a-4b8c-9e2f-0a1b2c3d4e5f";
const EXAMPLE_TIME: &str = "2026-12-24T09:30:00Z";

fn example_description() -> ClientDescription {
    ClientDescription {
        kind: Some("app".into()),
        label: Some("Desk".into()),
        ..ClientDescription::default()
    }
}

fn example_client() -> ListedClient {
    ListedClient {
        client_id: EXAMPLE_CLIENT.into(),
        info: Some(example_description()),
        pid: None,
        identity: None,
        connected_at: EXAMPLE_TIME.into(),
        connection_state: ConnectionState::Connected,
        connection_lost_at: None,
        workspace_ids: Some(vec![1]),
    }
}

fn example_requester() -> PerformRequester {
    PerformRequester {
        client_id: EXAMPLE_CLIENT.into(),
        info: Some(example_description()),
        identity: None,
    }
}

fn server_events() -> Vec<ClientEvent> {
    vec![
        ClientEvent::sent(
            HOSTS_CHANGED,
            "The list of hosts.list changed, because a client saved or removed a server or init.lua loaded again. Call hosts.list unless its last hash matches the hash in this event.",
            &HostsChanged {
                hash: "3f1c0e9a-2b7d-4c3e-8f5a-1b2c3d4e5f60".into(),
            },
        ),
        ClientEvent::sent(
            CLIENT_PERFORM,
            "A client.perform names this client: run the action and answer with client.reply {request_id, result} or {request_id, error}.",
            &PerformRequest {
                request_id: "perform-1".into(),
                action: "surface_read".into(),
                args: json!({"surface_id": 7, "lines": 50}),
                origin: PerformOrigin::Api,
                workspace_id: None,
                surface_id: None,
                requester: Some(example_requester()),
            },
        ),
        ClientEvent::sent(
            CLIENT_CALL_REQUESTED,
            "An action this client started with client.action calls another server the client is connected to. Make the call there and answer with client.reply {request_id, result} or {request_id, error}. Without an answer within 10 seconds, the call fails in the action.",
            &ClientCallRequested {
                request_id: "call-1".into(),
                server: "studio".into(),
                method: "workspace.list".into(),
                args: json!({}),
            },
        ),
        ClientEvent::sent(
            CLIENT_JOINED,
            &format!("A client connected. {TO_THE_WHOLE_SCOPE}"),
            &ClientJoined {
                client: example_client(),
            },
        ),
        ClientEvent::sent(
            CLIENT_CHANGED,
            &format!(
                "What client.list says about a client changed: its label, its connection or its workspaces. {TO_THE_WHOLE_SCOPE}"
            ),
            &ClientJoined {
                client: example_client(),
            },
        ),
        ClientEvent::sent(
            CLIENT_LEFT,
            &format!("A client left, or stayed lost for 60 seconds. {TO_THE_WHOLE_SCOPE}"),
            &ClientLeft {
                client_id: EXAMPLE_CLIENT.into(),
            },
        ),
        ClientEvent::sent(
            CLIENT_PERFORMED,
            &format!("A client.perform ended. {TO_THE_WHOLE_SCOPE}"),
            &ClientPerformed {
                client_id: EXAMPLE_CLIENT.into(),
                action: "surface_read".into(),
                requester: example_requester(),
                outcome: PerformOutcome::Performed,
                error: None,
            },
        ),
        ClientEvent::sent(
            CLIENT_CONNECTED,
            &format!("A client attached to a workspace. {TO_ITS_WORKSPACE}"),
            &ClientConnected {
                workspace_id: Some(1),
                client_id: EXAMPLE_CLIENT.into(),
                identity: None,
                connected_at: EXAMPLE_TIME.into(),
            },
        ),
        ClientEvent::sent(
            CLIENT_CONNECTION_CHANGED,
            &format!(
                "The connection of a client attached to a workspace was lost, or came back. {TO_ITS_WORKSPACE}"
            ),
            &ClientConnectionChanged {
                workspace_id: Some(1),
                client_id: EXAMPLE_CLIENT.into(),
                identity: None,
                connection_state: ConnectionState::Lost,
                connection_lost_at: Some(EXAMPLE_TIME.into()),
            },
        ),
        ClientEvent::sent(
            CLIENT_DISCONNECTED,
            &format!("A client is no longer attached to a workspace. {TO_ITS_WORKSPACE}"),
            &ClientDisconnected {
                workspace_id: Some(1),
                client_id: EXAMPLE_CLIENT.into(),
                identity: None,
            },
        ),
        ClientEvent::sent(
            CLIENT_SCRIPT_EVENTS_DROPPED,
            &format!(
                "The scripts of a client fell too far behind to receive an event. Sent once until they catch up, to the client itself. {TO_THE_WHOLE_SCOPE}"
            ),
            &ClientScriptEventsDropped {
                workspace_id: Some(1),
                client_id: EXAMPLE_CLIENT.into(),
                event_name: "terminal.title_changed".into(),
            },
        ),
        ClientEvent::sent(
            CLIENT_SCRIPT_STOPPED,
            &format!(
                "The scripts of a client ended on their own: they took too much time or memory, or stopped answering. Their shortcuts are gone: read client.keymap again, and give them back with client.set_script. Sent to the client itself. {TO_THE_WHOLE_SCOPE}"
            ),
            &ClientScriptStopped {
                client_id: EXAMPLE_CLIENT.into(),
                reason: "the script was stopped: it took too much memory".into(),
            },
        ),
        ClientEvent::sent(
            CLIENT_ACTION,
            "A key this client sent with client.key, client.keys or client.action runs a window action: run it.",
            &ClientAction {
                action: "toggle_zoom".into(),
                args: None,
                user: true,
                repeat: false,
                window_id: Some(1),
            },
        ),
        ClientEvent::sent(
            CLIENT_SHOWN,
            "A key this client sent showed another surface: bring it into view.",
            &ClientShown {
                surface_id: 7,
                user: true,
                window_id: Some(1),
            },
        ),
        ClientEvent::sent(
            SURFACE_OWNER_CHANGED,
            "Another client, or none, now sets a terminal's size. Sent to the clients that show it.",
            &SurfaceOwnerChanged {
                session: EXAMPLE_SESSION.into(),
                workspace_id: Some(1),
                surface_id: Some(7),
                owner: Some("client-2".into()),
                previous_owner: None,
                reason: "take".into(),
            },
        ),
        ClientEvent::sent(
            EVENT_DROPPED,
            "An event was larger than the message limit; this one takes its place and its seq. Read the state it concerned again. An event that carries a request is never dropped: the request fails with too_large.",
            &EventDropped {
                event_type: SURFACE_EVENT.into(),
                payload_type: Some("terminal.title_changed".into()),
                workspace_id: Some(1),
                surface_id: Some(7),
                session: Some(EXAMPLE_SESSION.into()),
                size: 1_100_000,
            },
        ),
    ]
}

fn attached_events() -> Vec<ClientEvent> {
    let own_name = LOGGED_EVENTS
        .iter()
        .filter(|event| attached_event_name(event.kind) == event.kind)
        .map(|event| {
            ClientEvent::new(
                event.kind,
                format!("{} {}", event.summary, audience(event)),
                vec![Variant::logged(event)],
            )
        });
    let grouped = [
        (
            SURFACE_EVENT,
            "Sent to attached clients when something about a terminal changes: its title, working directory, foreground process, program status, resume record or bell, or when its session starts, runs again or exits. type names the terminal.* event and payload is its newest value; several changes of one kind in one flush send only the newest. terminal.selection_copied and terminal.url_clicked answer the mouse of one client: they go to that client alone, attached or not, and have no seq.",
        ),
        (
            AGENT_CHANGED,
            "Sent to attached clients when the agent in a terminal changes state. type names the agent.* event.",
        ),
    ]
    .into_iter()
    .map(|(name, summary)| {
        let private = PRIVATE_KINDS.iter().filter(|_| name == SURFACE_EVENT);
        let variants = LOGGED_EVENTS
            .iter()
            .filter(|event| {
                attached_event_name(event.kind) == name && reaches_attached_clients(event.kind)
            })
            .map(Variant::attached)
            .chain(private.map(Variant::private))
            .collect();
        ClientEvent::new(name, summary, variants)
    });
    own_name.chain(grouped).collect()
}

fn followed_events() -> Vec<ClientEvent> {
    let end = || Variant::typed(Some("end"), &StreamEnd::because("the worker is stopping"));
    let logged = LOGGED_EVENTS.iter().map(Variant::logged);
    vec![
        ClientEvent::new(EVENTS_FOLLOW, FOLLOWED, logged.chain([end()]).collect()),
        ClientEvent::new(
            AGENT_FOLLOW,
            FOLLOWED,
            vec![
                Variant::typed(Some("snapshot"), &SnapshotNotice::new(Vec::new())),
                Variant::typed(Some("event"), &example_projection()),
                Variant::typed(Some("usage"), &UsageNotice::new(example_usage())),
                end(),
            ],
        ),
        ClientEvent::new(
            PROMPT_FOLLOW,
            FOLLOWED,
            vec![
                Variant::typed(
                    Some("requested"),
                    &RequestedFrame {
                        kind: FrameKind::Requested,
                        id: 3,
                        spec: PromptSpec {
                            kind: PromptKind::Input,
                            title: "Branch name".into(),
                            body: None,
                            placeholder: None,
                            value: None,
                            confirm: None,
                            timeout: None,
                            items: None,
                            multiple: None,
                            allow_other: None,
                        },
                        origin: None,
                        requested_at_ms: EXAMPLE_TS,
                        remaining_ms: 300_000,
                        token: None,
                    },
                ),
                Variant::typed(
                    Some("ended"),
                    &EndedFrame {
                        kind: FrameKind::Ended,
                        id: 3,
                        reason: EndReason::Answered,
                    },
                ),
                end(),
            ],
        ),
    ]
}

pub static CLIENT_EVENTS: LazyLock<Vec<ClientEvent>> = LazyLock::new(|| {
    let mut events = server_events();
    events.extend(attached_events());
    events.extend(followed_events());
    events
});

pub fn client_events() -> impl Iterator<Item = (&'static str, Option<&'static str>)> {
    CLIENT_EVENTS.iter().flat_map(|event| {
        event
            .variants
            .iter()
            .map(|variant| (event.name, variant.kind))
    })
}

type Contract = BTreeMap<(&'static str, Option<&'static str>), Value>;

pub fn check_event(name: &str, payload: &Value) -> Result<(), String> {
    static CONTRACT: LazyLock<Contract> = LazyLock::new(|| {
        CLIENT_EVENTS
            .iter()
            .flat_map(|event| event.variants.iter().map(move |variant| (event, variant)))
            .map(|(event, variant)| {
                let generator = &mut generator();
                let schema = (variant.schema)(generator);
                let named = variant.kind.filter(|_| event.variants.len() > 1);
                ((event.name, named), closed(&rooted(schema, generator)))
            })
            .collect()
    });
    let schema = CONTRACT
        .get(&(name, None))
        .or_else(|| CONTRACT.get(&(name, payload["type"].as_str())))
        .ok_or_else(|| match payload["type"].as_str() {
            Some(kind) => format!("no event {name} of type {kind} is declared"),
            None => format!("no event {name} is declared"),
        })?;
    validate(schema, payload).map_err(|violation| format!("{name}: {violation}"))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EventIds {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The place in the split tree that holds the pane; the panes of a group share it"
    )]
    pub slot_id: Option<u64>,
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
    pub data: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AttachedEvent {
    #[schemars(
        description = "Position in the worker's log: consecutive from 1 for a worker start"
    )]
    pub seq: u64,
    #[schemars(description = "Milliseconds since the Unix epoch when the worker appended it")]
    pub ts: u64,
    #[serde(rename = "type")]
    #[schemars(description = "The logged event, such as terminal.exited")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The terminal session id the host assigned")]
    pub session: Option<String>,
    #[schemars(description = "The data of the logged event")]
    pub payload: Map<String, Value>,
}

impl From<Event> for AttachedEvent {
    fn from(event: Event) -> Self {
        Self {
            seq: event.seq,
            ts: event.ts,
            kind: event.kind,
            workspace_id: event.ids.workspace_id,
            surface_id: event.ids.surface_id,
            session: event.ids.session,
            payload: event.data,
        }
    }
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
        summary: "Stream the worker's numbered event log: a following header, then every event with rising seq values, consecutive when nothing is filtered or hidden from an older API revision, keepalive frames when quiet, and an end frame when the worker closes the stream. A since that left the ring, or an epoch from another worker start, is refused with -32040 and data {reason: evicted, seq, epoch}.",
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
        description = "A layout event type: workspace.*, tab.*, slot.*, pane.*, surface.* or layout.*"
    )]
    pub kind: String,
    #[serde(flatten)]
    pub ids: EventIds,
    #[serde(default)]
    pub data: Map<String, Value>,
}

impl PublishedEvent {
    pub fn new(ids: EventIds, data: &EventData) -> Self {
        Self {
            kind: data.kind().to_string(),
            ids,
            data: data.fields(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{META_SCHEMA, unsupported_keywords};

    #[test]
    fn every_named_kind_is_a_logged_event() {
        for kind in [
            WORKSPACE_VIEW_CHANGED,
            WORKSPACES_CHANGED,
            AGENT_STATE_CHANGED,
            AGENT_PROJECTION,
            TERMINAL_EXITED,
            TERMINAL_BELL,
            TERMINAL_STARTED,
            TERMINAL_RESTARTED,
            TERMINAL_PORTS_CHANGED,
            TERMINAL_PROGRAM_STATUS_CHANGED,
            USAGE_CHANGED,
        ] {
            assert!(is_logged_event_type(kind), "{kind}");
        }
    }

    #[test]
    fn every_event_has_a_description_a_schema_the_validator_reads_and_examples_that_pass_it() {
        for event in CLIENT_EVENTS.iter() {
            assert!(!event.summary.trim().is_empty(), "{}", event.name);
            let schema = event.payload_schema();
            assert_eq!(schema["$schema"], META_SCHEMA, "{}", event.name);
            assert_eq!(
                unsupported_keywords(&schema),
                Vec::<String>::new(),
                "{}",
                event.name
            );
            assert!(!event.examples().is_empty(), "{}", event.name);
            for example in event.examples() {
                assert_eq!(
                    validate(&closed(&schema), &example),
                    Ok(()),
                    "{} {example}",
                    event.name
                );
                assert_eq!(check_event(event.name, &example), Ok(()), "{}", event.name);
            }
        }
    }

    #[test]
    fn each_event_name_is_declared_once() {
        let mut names: Vec<&str> = CLIENT_EVENTS.iter().map(|event| event.name).collect();
        names.sort_unstable();
        let declared = names.len();
        names.dedup();
        assert_eq!(names.len(), declared);
    }

    #[test]
    fn an_undeclared_event_a_missing_field_a_wrong_type_and_an_extra_field_are_refused() {
        let created = json!({
            "seq": 1, "ts": 2, "type": "tab.created", "workspace_id": 1, "tab_id": 2, "data": {"name": "tests"},
        });
        assert_eq!(check_event("tab.created", &created), Ok(()));
        assert_eq!(check_event("events.follow", &created), Ok(()));
        let refused = |name: &str, payload: &Value| {
            check_event(name, payload).expect_err("the payload breaks the contract")
        };
        assert!(refused("tab.invented", &created).contains("no event tab.invented"));
        assert!(refused("surface_event", &created).contains("of type tab.created"));
        let mut broken = created.clone();
        broken["data"]["name"] = json!(5);
        assert!(refused("tab.created", &broken).contains("data.name"));
        let mut broken = created.clone();
        broken["data"]["color"] = json!("red");
        assert!(refused("events.follow", &broken).contains("data.color"));
        let mut broken = created;
        broken.as_object_mut().expect("an object").remove("tab_id");
        assert!(refused("tab.created", &broken).contains("tab_id"));
    }
}
