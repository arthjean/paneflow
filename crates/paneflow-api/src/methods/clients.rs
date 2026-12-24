use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::NO_FALLBACK;
use super::config::{ClientDeclaredAction, ConfigProblem, KeyBindingRow};
use super::host::{ClientDescription, ListedClient};
use super::server::CallerIdentity;
use crate::descriptor::{Audience, Owner, Reply};

pub const MAX_LABEL_BYTES: usize = 64;
pub const MAX_SCRIPTS: usize = 16;
pub const MAX_SCRIPT_BYTES: usize = 512 * 1024;
pub const MAX_SCRIPT_NAME_BYTES: usize = 128;
pub const SCRIPT_REFUSED: &str = "script_refused";

pub fn read_label(label: &str) -> Result<Option<String>, String> {
    let label = label.trim();
    if label.len() > MAX_LABEL_BYTES {
        return Err(format!(
            "the label is {} bytes, and the limit is {MAX_LABEL_BYTES}",
            label.len()
        ));
    }
    if label.chars().any(char::is_control) {
        return Err("the label holds a control character".to_string());
    }
    Ok((!label.is_empty()).then(|| label.to_string()))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    #[default]
    Connected,
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceClient {
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "What the client said about itself")]
    pub info: Option<ClientDescription>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Who the server knows the client to be")]
    pub identity: Option<CallerIdentity>,
    #[schemars(description = "When the client attached to the workspace, as an RFC 3339 time")]
    pub connected_at: String,
    pub connection_state: ConnectionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "When the connection was lost; absent while it is connected")]
    pub connection_lost_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceClientsParams {
    pub workspace_id: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceClients {
    #[schemars(
        description = "The clients attached to the workspace, in the order they attached, with those attached to every workspace"
    )]
    pub clients: Vec<WorkspaceClient>,
}

method! {
    WorkspaceListClients {
        name: "workspace.list_clients",
        summary: "List the clients attached to one workspace, in the order they attached. A client whose connection was lost stays listed for up to 60 seconds, while it may still come back.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: WorkspaceClientsParams,
        result: WorkspaceClients,
        examples: [({"workspace_id": 1} => {"clients": [{"client_id": "client:6f1c2b9e-3d4a-4b8c-9e2f-0a1b2c3d4e5f", "info": {"kind": "app"}, "connected_at": "2026-12-24T09:30:00Z", "connection_state": "connected"}]})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InspectClientParams {
    #[schemars(description = "The client_id client.list names")]
    pub client_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InspectedClient {
    pub client: ListedClient,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The actions the client performs itself, as its latest client.keymap call that listed any gave them; absent when it never did"
    )]
    pub actions: Option<Vec<ClientDeclaredAction>>,
}

method! {
    ClientInspect {
        name: "client.inspect",
        summary: "Read one client: what client.list says about it, and the actions it performs itself.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        notes: &["An unknown client_id is not_found."],
        params: InspectClientParams,
        result: InspectedClient,
        examples: [({"client_id": "client:6f1c2b9e-3d4a-4b8c-9e2f-0a1b2c3d4e5f"} => {"client": {"client_id": "client:6f1c2b9e-3d4a-4b8c-9e2f-0a1b2c3d4e5f", "info": {"kind": "app", "label": "Desk"}, "connected_at": "2026-12-24T09:30:00Z", "connection_state": "connected", "workspace_ids": [1]}, "actions": [{"name": "open_settings"}]})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetLabelParams {
    #[schemars(
        description = "A short name for a person to tell the clients apart, at most 64 bytes without control characters. Spaces around it are removed, and an empty label removes it"
    )]
    pub label: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LabelSet {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The label the client now has; absent when it has none")]
    pub label: Option<String>,
}

method! {
    ClientSetLabel {
        name: "client.set_label",
        summary: "Name the calling client. The label shows in client.list and client.inspect until the client leaves.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        notes: &["Call it on a control connection: a single HTTP call has no client to name."],
        params: SetLabelParams,
        result: LabelSet,
        examples: [({"label": "Desk"} => {"label": "Desk"})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientScriptSource {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The name errors and bindings give as their source, such as keys.lua; client.lua by default"
    )]
    pub name: Option<String>,
    #[schemars(description = "Lua source text; bytecode is refused")]
    pub source: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetScriptParams {
    #[schemars(
        description = "The scripts to load, in order, in one Lua state: at most 16, of 512 KiB together. They replace the scripts given before, and an empty list removes them"
    )]
    pub scripts: Vec<ClientScriptSource>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ScriptSet {
    #[schemars(
        description = "What the scripts bind a Lua function to. Send these keys with client.key"
    )]
    pub bindings: Vec<KeyBindingRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Would tell the client to send every key. Never sent by this server: a script binds the keys it wants"
    )]
    pub all_keys: Option<bool>,
    #[schemars(description = "Problems in the scripts that did not stop them from loading")]
    pub diagnostics: Vec<ConfigProblem>,
}

method! {
    ClientSetScript {
        name: "client.set_script",
        summary: "Give the server Lua scripts that apply to the calling client only, in every workspace it is attached to. Their shortcuts come above the configuration of the server and beneath the client's own overrides in client.keymap. They run in a process of their own, without files, programs, environment or network, within limits of time and memory, and call the API as the client that gave them. They end when the client leaves.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        ordered: true,
        notes: &[
            "Call it on a control connection: a single HTTP call has no client to keep the scripts for.",
            "When a script fails to load, the call is a bad_request whose data has reason script_refused and diagnostics, and the scripts given before stay.",
            "Read client.keymap again after it.",
            "A script cannot call client.set_script, declare a server or change a setting, and the actions it declares are not offered.",
        ],
        params: SetScriptParams,
        result: ScriptSet,
        examples: [({"scripts": [{"name": "keys.lua", "source": "paneflow.bind('ctrl-alt-h', function() return true end)"}]} => {"bindings": [{"key": "ctrl-alt-h", "keys": ["ctrl-alt-h"], "action": "client.key.forward", "source": "keys.lua:1", "target": "function"}], "diagnostics": []})],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_is_trimmed_short_and_printable() {
        assert_eq!(read_label("  Desk \n"), Ok(Some("Desk".into())));
        assert_eq!(read_label(" "), Ok(None));
        assert!(read_label(&"a".repeat(MAX_LABEL_BYTES)).is_ok());
        assert!(read_label(&"a".repeat(MAX_LABEL_BYTES + 1)).is_err());
        assert!(read_label("a\u{1b}[31m").is_err());
    }
}
