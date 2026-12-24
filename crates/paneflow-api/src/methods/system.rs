use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::server::CallerIdentity;
use super::{HOST_FALLBACK, NO_FALLBACK, NoParams, WINDOW};
use crate::descriptor::{Audience, Reply};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Pong {
    pub pong: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub name: String,
    pub version: String,
    pub protocol: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CapabilitySet {
    #[schemars(
        description = "Always true; kept for clients released before every local caller could write"
    )]
    pub scripting: bool,
    #[schemars(
        description = "Always true; kept for clients released before every local caller could launch commands"
    )]
    pub orchestration: bool,
    pub methods: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitSpawns {
    pub total: u64,
    pub probe: u64,
    pub user_action: u64,
    pub by_subcommand: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProcessIdentity {
    pub pid: u64,
    pub started_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CounterSet {
    pub root_renders: u64,
    pub sidebar_renders: u64,
    pub host_agent_snapshots_applied: u64,
    pub session_list_calls: u64,
    pub git_spawns: GitSpawns,
    pub process_spawns: u64,
    pub process_identity: ProcessIdentity,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkCounters {
    pub counters: CounterSet,
}

method! {
    Ping {
        name: "system.ping",
        summary: "Check that the endpoint answers.",
        owner: WINDOW,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Inline,
        capabilities: true,
        params: NoParams,
        result: Pong,
        examples: [({} => {"pong": true})],
    }
}

method! {
    Identify {
        name: "system.identify",
        summary: "Name the running app, its version and its wire protocol.",
        owner: WINDOW,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Inline,
        capabilities: true,
        params: NoParams,
        result: Identity,
        examples: [({} => {"name": "PaneFlow", "version": "0.20.0", "protocol": "jsonrpc-2.0"})],
    }
}

method! {
    Counters {
        name: "system.counters",
        summary: "Read the app's work counters: renders, git spawns, process spawns.",
        owner: WINDOW,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Inline,
        capabilities: true,
        params: NoParams,
        result: WorkCounters,
        examples: [({} => {"counters": {
            "root_renders": 120,
            "sidebar_renders": 40,
            "host_agent_snapshots_applied": 3,
            "session_list_calls": 2,
            "git_spawns": {"total": 5, "probe": 4, "user_action": 1, "by_subcommand": {"status": 4, "other": 1}},
            "process_spawns": 7,
            "process_identity": {"pid": 4242, "started_at": 1763600000000_u64}
        }})],
    }
}

method! {
    Capabilities {
        name: "system.capabilities",
        summary: "List the methods this endpoint serves.",
        owner: WINDOW,
        fallback: HOST_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        capabilities: true,
        params: NoParams,
        result: CapabilitySet,
        examples: [({} => {"scripting": true, "orchestration": true, "methods": ["system.ping", "surface.list"]})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DescribeParams {
    #[schemars(description = "Describe only this method")]
    pub method: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExampleDescription {
    pub params: serde_json::Value,
    pub result: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MethodDescription {
    pub name: String,
    pub summary: String,
    #[schemars(
        description = "Where the method runs: host or worker inside the server, or window for a method a connected Paneflow window answers when the server relays it through client.perform"
    )]
    pub owner: String,
    #[schemars(description = "The process that answers when the owner is not running")]
    pub fallback: Option<String>,
    #[schemars(description = "inline, ready, deferred, async or stream")]
    pub reply: String,
    pub stream: bool,
    #[schemars(description = "Whether system.capabilities lists the method")]
    pub in_capabilities: bool,
    #[schemars(description = "Whether the endpoint that answered serves the method itself")]
    pub callable: bool,
    #[schemars(description = "JSON Schema 2020-12 of the params object")]
    pub params: serde_json::Value,
    #[schemars(description = "JSON Schema 2020-12 of the result")]
    pub result: serde_json::Value,
    pub examples: Vec<ExampleDescription>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MethodList {
    pub methods: Vec<MethodDescription>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Description {
    All(MethodList),
    One(Box<MethodDescription>),
}

method! {
    Describe {
        name: "system.describe",
        summary: "Describe every method, or one: owner, params and result schemas, examples.",
        owner: WINDOW,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Inline,
        params: DescribeParams,
        result: Description,
        examples: [({"method": "system.ping"} => {
            "name": "system.ping",
            "summary": "Check that the endpoint answers.",
            "owner": "window",
            "fallback": null,
            "reply": "inline",
            "stream": false,
            "in_capabilities": true,
            "callable": true,
            "params": {"type": "object"},
            "result": {"type": "object", "properties": {"pong": {"type": "boolean"}}},
            "examples": [{"params": {}, "result": {"pong": true}}]
        })],
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WhoAmIResult {
    #[schemars(description = "window, worker, pane, external or unverified")]
    pub principal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The pane's session, for a pane principal")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The pane's workspace, for a pane principal")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Why the calling process could not be identified")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Who the server knows the caller to be; a field the server could not learn is left out"
    )]
    pub identity: Option<CallerIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The system account the server runs as")]
    pub account: Option<String>,
}

method! {
    WhoAmI {
        name: "system.whoami",
        summary: "Say how the answering process identifies the caller: window, worker, pane, external or unverified, with the account, process or device behind it.",
        owner: WINDOW,
        fallback: HOST_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Inline,
        params: NoParams,
        result: WhoAmIResult,
        examples: [
            ({} => {"principal": "pane", "session": "123e4567-e89b-42d3-a456-426614174000", "workspace": "223e4567-e89b-42d3-a456-426614174000"}),
            ({} => {"principal": "external", "identity": {"kind": "process", "transport": "unix", "display": "me", "uid": 1000, "gid": 1000, "pid": 4242, "path": ["unix", "process"]}, "account": "me"})
        ],
    }
}
