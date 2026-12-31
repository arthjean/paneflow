use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{NO_FALLBACK, NoParams, WINDOW};
use crate::descriptor::{Audience, Owner, Reply};

const WORKER: Owner = Owner::Worker;

pub const CONFIG_RELOADED: &str = "config.reloaded";

pub const KEYMAP_CHANGED: &str = "keymap_changed";
pub const CONFIG_ERROR: &str = "config_error";

pub const SLOW_REPLY_METHODS: &[&str] = &[
    "config.reload",
    "prompt.request",
    "prompt.wait",
    "action.wait",
];

pub const MAX_ACTION_WAIT_MS: u64 = 25_000;

pub const SLOW_REPLY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(45);

pub const WORKTREE_REPLY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(600);

pub const ACTION_INVOKE: &str = "action.invoke";

pub const ACTION_REPLY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(
    2 * super::prompt::MAX_TIMEOUT_SECS + SLOW_REPLY_DEADLINE.as_secs(),
);

fn creates_a_worktree(method: &str, params: &Value) -> bool {
    let asks_for_one = |request: &Value| request.get("worktree").is_some_and(|it| !it.is_null());
    match method {
        "surface.split" => asks_for_one(params),
        "workspace.up" => params
            .get("panes")
            .and_then(Value::as_array)
            .is_some_and(|panes| panes.iter().any(asks_for_one)),
        _ => false,
    }
}

pub const INPUT_METHODS: &[&str] = &[
    "client.key",
    "client.keys",
    "session.input",
    "surface.send_keystroke",
    "surface.send_text",
    "terminal.input",
];

const INPUT_REPLY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);
const INPUT_BYTES_A_SECOND: usize = 16 * 1024;

fn input_reply_deadline(params: &Value) -> std::time::Duration {
    let sent = params.to_string().len() / INPUT_BYTES_A_SECOND;
    INPUT_REPLY_DEADLINE
        + std::time::Duration::from_secs(u64::try_from(sent).unwrap_or(u64::MAX / 2))
}

pub fn reply_deadline(
    method: &str,
    params: &Value,
    default: std::time::Duration,
) -> std::time::Duration {
    if method == ACTION_INVOKE {
        ACTION_REPLY_DEADLINE
    } else if method == super::prompt::AGENT_PROMPT_RESOLVE {
        std::time::Duration::from_secs(
            super::prompt::AGENT_PROMPT_DEADLINE_SECS + SLOW_REPLY_DEADLINE.as_secs(),
        )
    } else if creates_a_worktree(method, params) {
        WORKTREE_REPLY_DEADLINE
    } else if SLOW_REPLY_METHODS.contains(&method) {
        SLOW_REPLY_DEADLINE
    } else if INPUT_METHODS.contains(&method) {
        input_reply_deadline(params)
    } else {
        default
    }
}

pub const ACTION_ORIGINS: &[&str] = &[
    "key", "palette", "cli", "api", "script", "agent", "timer", "event",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConfigProblem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The file the problem is in, such as init.lua or lua/dev.lua")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    pub severity: Severity,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The action the problem is about, as written")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The key the problem is about, a sequence with its keys joined by spaces, such as ctrl-b c"
    )]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The key mode the problem is about")]
    pub mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConfigReloaded {
    pub ok: bool,
    #[schemars(description = "Whether the file existed")]
    pub found: bool,
    #[schemars(description = "Absolute path of the init.lua the worker reads")]
    pub path: String,
    pub actions: usize,
    pub bindings: usize,
    #[schemars(description = "How many problems are errors")]
    pub errors: usize,
    #[schemars(description = "How many problems are warnings")]
    pub warnings: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The first problem; config.status lists them all")]
    pub problem: Option<ConfigProblem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShortcutProblem {
    #[schemars(description = "Where the shortcut is written, such as init.lua:12")]
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Set when the action a shortcut runs failed")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    pub key: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConfigStatus {
    #[schemars(description = "Absolute path of the init.lua the worker reads")]
    pub path: String,
    #[schemars(description = "Whether the file existed at the last load")]
    pub found: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Milliseconds since the Unix epoch when the active configuration loaded"
    )]
    pub loaded_at_ms: Option<u64>,
    #[schemars(
        description = "False when the last load failed and the previous configuration stayed active"
    )]
    pub ok: bool,
    pub actions: usize,
    pub bindings: usize,
    pub handlers: usize,
    pub timers: usize,
    #[schemars(description = "Errors raised by event handlers of the active configuration")]
    pub handler_errors: u64,
    #[schemars(description = "Errors raised by timers of the active configuration")]
    pub timer_errors: u64,
    pub problems: Vec<ConfigProblem>,
    #[serde(default)]
    #[schemars(description = "How many times the server loaded init.lua, failed loads included")]
    pub generation: u64,
    #[serde(default)]
    #[schemars(
        description = "The SHA-256 of the active keymap in hexadecimal; empty when there is no init.lua"
    )]
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ActionSummary {
    pub name: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub category: String,
    pub keywords: Vec<String>,
    #[schemars(
        description = "JSON Schema of the arguments, an object with one property per argument"
    )]
    pub args: Value,
    #[schemars(description = "Whether agents may run the action")]
    pub agents: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Whether holding its key down runs the action again. Absent when the action does not say: then a key alone repeats it, and a key sequence or a key of a mode does not"
    )]
    pub repeats: Option<bool>,
    #[schemars(description = "Where the action is declared, such as init.lua:12")]
    pub source: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ActionList {
    pub actions: Vec<ActionSummary>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InvokeContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "What started the run: key, palette, cli, api, script, agent, timer or event; api by default. Informational: the run acts with the principal of the connection that invokes it, whatever the origin"
    )]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The client the run belongs to, so client.queue reaches its window. The server sets it to the id of the window connection that invokes the run; a caller may name only its own id, and another id is refused"
    )]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "An opaque token the worker gives every run it starts; the calls the run makes carry it so the server authorizes them as the run's principal. A value sent with the request is replaced. Never shown to Lua"
    )]
    pub grant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "For origin agent, the Paneflow session of the agent; the worker replaces it with the caller's own session when the caller runs in a pane"
    )]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "For origin agent, the agent's name; the worker keeps it only when it names a known agent"
    )]
    pub agent: Option<String>,
    #[serde(skip)]
    pub server: Option<String>,
    #[serde(skip)]
    pub servers: Vec<super::host::ActionServer>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InvokeParams {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The action's arguments, checked against its declared schema")]
    pub args: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ctx: Option<InvokeContext>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Milliseconds to wait for the run to end, at most 25000; past it the reply is {status: running, run_id} and action.wait keeps waiting. Absent waits for the end"
    )]
    pub wait_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Done,
    Running,
    RateLimited,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Invoked {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "What run returned; absent when it returned nothing, nil or true")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Set when the call waited with wait_ms: done, running (then run_id names the run), or rate_limited for an agent running more than 3 actions in a burst or more than 1 per second after it"
    )]
    pub status: Option<RunStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

impl Invoked {
    pub fn done(result: Option<Value>) -> Self {
        Self {
            result,
            status: Some(RunStatus::Done),
            run_id: None,
        }
    }

    pub fn running(run_id: String) -> Self {
        Self {
            result: None,
            status: Some(RunStatus::Running),
            run_id: Some(run_id),
        }
    }

    pub fn rate_limited() -> Self {
        Self {
            result: None,
            status: Some(RunStatus::RateLimited),
            run_id: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WaitRunParams {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Milliseconds to wait, 0 by default, at most 25000")]
    pub wait_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BindingTarget {
    Lua,
    Builtin,
    Function,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct KeyBindingRow {
    #[schemars(
        description = "The key as written, in the syntax of paneflow.json shortcuts: ctrl-b>c for a sequence, resize/left for a key of the mode resize"
    )]
    pub key: String,
    #[serde(default)]
    #[schemars(
        description = "The keys to press, in order and in their standard spelling: one for a key alone, more for a sequence"
    )]
    pub keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The mode the binding belongs to; it applies only while that mode is active"
    )]
    pub mode: Option<String>,
    #[schemars(
        description = "The action's name; client.key.forward when a Lua function takes the key, which only client.key can run"
    )]
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Map<String, Value>>,
    pub source: String,
    #[schemars(
        description = "lua for an action of init.lua, function for a Lua function bound to the key, builtin for a name the window resolves"
    )]
    pub target: BindingTarget,
    #[serde(skip)]
    pub function: Option<usize>,
    #[serde(skip)]
    pub of_the_client: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UnboundKey {
    #[schemars(description = "Empty with mode set when the whole mode was removed")]
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The one action taken off the key; absent when the key is cleared")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The mode that was removed with everything bound in it")]
    pub mode: Option<String>,
    pub source: String,
    #[serde(skip)]
    pub removed_one: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Keymap {
    pub bindings: Vec<KeyBindingRow>,
    #[schemars(description = "Keys init.lua unbound, for the window to drop their defaults")]
    pub unbound: Vec<UnboundKey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(description = "The key modes init.lua declared with paneflow.mode")]
    pub modes: Vec<DeclaredMode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeclaredMode {
    pub name: String,
    pub exclusive: bool,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BuiltinAction {
    pub name: String,
    pub description: String,
    pub group: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BuiltinActions {
    pub actions: Vec<BuiltinAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DispatchParams {
    #[schemars(description = "A name from client.list_actions, such as toggle_zoom")]
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Dispatched {
    pub dispatched: bool,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenUrlParams {
    #[schemars(
        description = "An http, https or mailto address, a paneflow://workspace link, or the file:// address of a file on the machine the terminal runs on"
    )]
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The port a sign-in page comes back to. A window on another computer listens on the same port until the sign-in is over; a window on this computer ignores it"
    )]
    pub forward: Option<ReturnPort>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReturnPort {
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The loopback address the program listens on; localhost by default")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The process that listens on the port, when it is known")]
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OpenedUrl {
    pub opened: bool,
}

method! {
    Status {
        name: "config.status",
        summary: "Read the state of init.lua: its path, whether it was found, when it loaded, what it declared and its load problems.",
        owner: WORKER,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: NoParams,
        result: ConfigStatus,
        examples: [({} => {
            "path": "/home/me/.paneflow/init.lua",
            "found": true,
            "loaded_at_ms": 1763600000000_u64,
            "ok": false,
            "actions": 2,
            "bindings": 1,
            "handlers": 1,
            "timers": 0,
            "handler_errors": 0,
            "timer_errors": 0,
            "problems": [{"file": "init.lua", "line": 7, "severity": "error", "message": "unexpected symbol near 'end'"}],
            "generation": 3,
            "hash": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        })],
    }
}

method! {
    Reload {
        name: "config.reload",
        summary: "Load init.lua again now and return the status; a failed load keeps the previous configuration active.",
        owner: WORKER,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        local: true,
        params: NoParams,
        result: ConfigStatus,
        examples: [({} => {
            "path": "/home/me/.paneflow/init.lua",
            "found": false,
            "ok": true,
            "actions": 0,
            "bindings": 0,
            "handlers": 0,
            "timers": 0,
            "handler_errors": 0,
            "timer_errors": 0,
            "problems": [],
            "generation": 4,
            "hash": ""
        })],
    }
}

method! {
    ListActions {
        name: "action.list",
        summary: "List the actions init.lua declared, with their titles, argument schemas and sources.",
        owner: WORKER,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: NoParams,
        result: ActionList,
        examples: [({} => {"actions": [{
            "name": "dev_layout",
            "title": "Dev layout",
            "category": "Actions",
            "keywords": ["split"],
            "args": {"type": "object", "properties": {"file": {"type": "string"}}, "required": ["file"], "additionalProperties": false},
            "agents": false,
            "source": "init.lua:3"
        }]})],
    }
}

method! {
    InvokeAction {
        name: "action.invoke",
        summary: "Run an action of init.lua with arguments and return what it returned. Arguments are checked against its schema first; a run is stopped after 30 seconds. With wait_ms, a run still going past it answers {status: running, run_id} for action.wait. With ctx.origin agent, only an action declared with agents = true runs.",
        owner: WORKER,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        ordered: true,
        params: InvokeParams,
        result: Invoked,
        examples: [({"name": "dev_layout", "args": {"file": "app.log"}, "ctx": {"origin": "cli"}} => {"result": {"surface_id": 12}})],
    }
}

method! {
    WaitAction {
        name: "action.wait",
        summary: "Keep waiting on an action run that action.invoke returned as {status: running, run_id}: the run's result with status done, the same running status, or the action's error.",
        owner: WORKER,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: WaitRunParams,
        result: Invoked,
        examples: [({"run_id": "6f1c0e9a2b7d4c3e8f5a1b2c3d4e5f60", "wait_ms": 20000} => {"result": {"surface_id": 12}, "status": "done"})],
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ClientBinding {
    #[serde(flatten)]
    pub binding: KeyBindingRow,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default = "by_default")]
    #[schemars(description = "Whether holding the last key down runs the binding again")]
    pub repeats: bool,
}

fn by_default() -> bool {
    true
}

pub const FORWARD_KEY: &str = "client.key.forward";
pub const ENTER_MODE: &str = "enter_mode";
pub const EXIT_MODE: &str = "exit_mode";
pub const EXIT_ALL_MODES: &str = "exit_all_modes";

pub fn is_a_mode_action(name: &str) -> bool {
    matches!(name, ENTER_MODE | EXIT_MODE | EXIT_ALL_MODES)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KeymapMode {
    #[schemars(description = "The name enter_mode takes as its name argument")]
    pub name: String,
    #[schemars(
        description = "True when a key the mode does not bind is ignored while it is active; false when it does what it does outside the mode"
    )]
    pub exclusive: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Keys that do nothing while the mode is active, unless the mode binds them; each is a list of keys, like the keys of a binding"
    )]
    pub blocked: Vec<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KeymapConfig {
    #[schemars(description = "Absolute path of init.lua, whether or not it exists")]
    pub path: String,
    #[schemars(description = "Whether the file existed when the server last read it")]
    pub exists: bool,
    #[schemars(description = "How many times this server has read its configuration")]
    pub generation: u64,
    #[schemars(description = "Another value means the server restarted")]
    pub instance_id: String,
    #[schemars(
        description = "SHA-256 of init.lua and the modules it requires while it loads, in lowercase hexadecimal; empty without a file"
    )]
    pub hash: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    Lua,
    Server,
    Client,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct KeymapAction {
    pub name: String,
    #[schemars(
        description = "What runs it: lua for an action of init.lua, server for an action of the server, client for one the client declared"
    )]
    pub kind: ActionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "JSON Schema of the arguments; absent when it takes none")]
    pub args: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Whether holding its key down runs it again")]
    pub repeats: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Where it is declared, such as init.lua:12")]
    pub source: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ClientKeymap {
    pub revision: u64,
    #[schemars(
        description = "The bindings, a later one above an earlier one. A binding that can never run is left out and named in diagnostics"
    )]
    pub bindings: Vec<ClientBinding>,
    #[serde(default)]
    #[schemars(
        description = "Every key mode, sorted by name. The client decides which one is active"
    )]
    pub modes: Vec<KeymapMode>,
    #[serde(default)]
    #[schemars(
        description = "Problems to show the user, such as two bindings that cannot both run"
    )]
    pub diagnostics: Vec<ConfigProblem>,
    #[serde(default)]
    #[schemars(description = "The actions of init.lua, then those the server runs itself")]
    pub actions: Vec<KeymapAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The configuration file the keymap came from")]
    pub config: Option<KeymapConfig>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LayerBinding {
    #[schemars(
        description = "The keys to press, one element per key, such as [\"ctrl-b\", \"c\"]; an element is never split at >"
    )]
    pub keys: Vec<String>,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The mode the binding belongs to")]
    pub mode: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeymapRemoval {
    #[serde(default)]
    #[schemars(description = "The keys to clear; empty with mode set removes the whole mode")]
    pub keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The one action to take off the keys; absent clears them")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The mode to remove the keys from. Without an action, the keys are also blocked in the mode"
    )]
    pub mode: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeymapLayer {
    #[schemars(
        description = "The source its bindings report; unique in the request, without a colon"
    )]
    pub name: String,
    #[serde(default)]
    pub bindings: Vec<LayerBinding>,
    #[serde(default)]
    #[schemars(description = "What the layer takes off the layers beneath it, never its own")]
    pub removals: Vec<KeymapRemoval>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientDeclaredAction {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Whether holding its key down runs it again")]
    pub repeats: Option<bool>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ServerActions {
    #[default]
    All,
    Configured,
    None,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientKeymapParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The actions the client performs itself. With them, a binding of any layer to an action nobody has is reported in diagnostics"
    )]
    pub actions: Option<Vec<ClientDeclaredAction>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Which actions the answer lists: all by default, configured for those of init.lua, or none"
    )]
    pub server_actions: Option<ServerActions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The client's own default layers, lowest first, instead of the defaults of the Paneflow window. They sit beneath init.lua"
    )]
    pub defaults: Option<Vec<KeymapLayer>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Layers above init.lua, paneflow.json and the scripts this client gave with client.set_script, lowest first"
    )]
    pub overrides: Option<Vec<KeymapLayer>>,
}

method! {
    GetClientKeymap {
        name: "client.keymap",
        summary: "List the active shortcuts after applying init.lua, paneflow.json and the scripts this client gave with client.set_script, with the key modes, the problems found, the actions a key can run and the file they come from. The server keeps no state between keys: the client waits for the next key of a sequence and holds the active modes, then sends the last key of a sequence to client.key with the earlier ones in prefix.",
        owner: WORKER,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: ClientKeymapParams,
        result: ClientKeymap,
        examples: [({} => {
            "revision": 1,
            "bindings": [
                {"key":"ctrl-b>d","keys":["ctrl-b","d"],"action":"dev_layout","source":"init.lua:9","target":"lua","repeats":false},
                {"key":"resize/left","keys":["left"],"mode":"resize","action":"focus_left","source":"init.lua:10","target":"builtin","repeats":true}
            ],
            "modes": [{"name":"resize","exclusive":true}],
            "diagnostics": [{"file":"init.lua","line":3,"severity":"warning","message":"ctrl-b never runs quit: the sequence ctrl-b>d (init.lua:9) is bound over it","action":"quit","key":"ctrl-b"}],
            "actions": [{"name":"dev_layout","kind":"lua","title":"Dev layout","source":"init.lua:1"}],
            "config": {"path":"/home/me/.paneflow/init.lua","exists":true,"generation":2,"instance_id":"e-1a2b","hash":"9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"}
        })],
    }
}

method! {
    ListKeymap {
        name: "keymap.list",
        summary: "List the key bindings init.lua declared and the keys it unbound, for the window to apply.",
        owner: WORKER,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: NoParams,
        result: Keymap,
        examples: [({} => {
            "bindings": [{"key": "ctrl-alt-d", "action": "dev_layout", "args": {"file": "app.log"}, "keys": ["ctrl-alt-d"], "source": "init.lua:9", "target": "lua"}],
            "unbound": [{"key": "ctrl-shift-w", "source": "init.lua:10"}]
        })],
    }
}

method! {
    ListBuiltinActions {
        name: "client.list_actions",
        summary: "List the window's built-in actions: the names key bindings and client.dispatch_action accept.",
        owner: WINDOW,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Inline,
        params: NoParams,
        result: BuiltinActions,
        examples: [({} => {"actions": [{"name": "toggle_zoom", "description": "Zoom the focused pane", "group": "Panes & splits"}]})],
    }
}

method! {
    DispatchAction {
        name: "client.dispatch_action",
        summary: "Dispatch a built-in action in the window that started the run. Only that window can act on its current focus or use its clipboard. To name a target explicitly, use methods such as surface.send_text or session.stop.",
        owner: WINDOW,
        fallback: NO_FALLBACK,
        audience: Audience::WindowOnly,
        reply: Reply::Async,
        ordered: true,
        params: DispatchParams,
        result: Dispatched,
        examples: [({"name": "toggle_zoom"} => {"dispatched": true, "name": "toggle_zoom"})],
    }
}

method! {
    OpenUrl {
        name: "client.open_url",
        summary: "Open an address or a file on the computer of the window. Address the window with client.perform and name the terminal that asks in surface_id.",
        owner: WINDOW,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Async,
        params: OpenUrlParams,
        result: OpenedUrl,
        examples: [
            ({"url": "https://example.com/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A8976%2Fcallback", "forward": {"port": 8976, "pid": 4242}} => {"opened": true})
        ],
    }
}
