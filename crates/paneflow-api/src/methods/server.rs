use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{NO_FALLBACK, NoParams};
use crate::descriptor::{Audience, Owner, Reply};

pub const SERVER_STOP: &str = "server.stop";
pub const SERVER_VERSION: &str = "server.version";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CallerKind {
    #[schemars(description = "A process of this computer that the operating system identified")]
    Process,
    #[schemars(description = "A device of the owner's Tailscale network")]
    Tailnet,
    #[schemars(description = "A device paired with this server")]
    PairedDevice,
    #[schemars(description = "A caller identified by a configured network plugin")]
    NetworkPlugin,
    #[schemars(description = "Nothing proves who the caller is")]
    Anonymous,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Unix,
    NamedPipe,
    Tcp,
    Tailnet,
    Pairing,
    NetworkPlugin,
}

impl Transport {
    pub const LOCAL: Self = if cfg!(windows) {
        Self::NamedPipe
    } else {
        Self::Unix
    };
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CallerIdentity {
    pub kind: CallerKind,
    #[schemars(description = "How the caller reached the server")]
    pub transport: Transport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "A name to show a person: the account, the device or the address. Never use it to decide what a caller may do"
    )]
    pub display: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The network address and port the connection came from")]
    pub remote_addr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The Unix user ID of the calling process")]
    pub uid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The Unix group ID of the calling process")]
    pub gid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The Windows security identifier of the calling process's account")]
    pub sid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The Tailscale user ID")]
    pub user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The Tailscale login name")]
    pub login_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The name of the calling Tailscale node")]
    pub node: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(description = "The Tailscale tags of the calling node")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The ID of the paired device, or the stable ID of the Tailscale node"
    )]
    pub device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "What the server checked to identify the caller, in order, for troubleshooting"
    )]
    pub path: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Display metadata reported by the network provider for this connection"
    )]
    pub network_peer: Option<NetworkPeer>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NetworkPeer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Provider labels for this connection. The server does not grant API permissions from these labels"
    )]
    pub capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_address: Option<String>,
}

impl CallerIdentity {
    pub fn new(kind: CallerKind, transport: Transport) -> Self {
        Self {
            kind,
            transport,
            display: None,
            remote_addr: None,
            uid: None,
            gid: None,
            pid: None,
            sid: None,
            user_id: None,
            login_name: None,
            node: None,
            tags: Vec::new(),
            device_id: None,
            path: Vec::new(),
            network_peer: None,
        }
    }

    pub fn without_details(&self) -> Self {
        Self::new(self.kind, self.transport)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Admission {
    #[schemars(
        description = "Processes of the user who runs the server, and of the socket's group when --socket-mode lets it in, identified by the system"
    )]
    PeerCredentials,
    #[schemars(description = "Any program of this computer")]
    Anonymous,
    #[schemars(description = "The Tailscale devices of the server's owner")]
    TailnetOwner,
    #[schemars(description = "Devices identified by the system Tailscale service")]
    TailnetIdentified,
    #[schemars(description = "Devices paired with this server")]
    PairedDevice,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListenerStatus {
    #[schemars(description = "The address asked for, such as tcp://127.0.0.1:0")]
    pub endpoint: String,
    #[schemars(description = "The addresses the server really listens on, with the port it got")]
    pub addresses: Vec<String>,
    pub transport: Transport,
    pub admission: Admission,
    #[schemars(description = "Whether this is the local endpoint every program uses by default")]
    pub primary: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LoadedConfig {
    #[schemars(description = "How many times the server loaded init.lua, failed loads included")]
    pub generation: u64,
    #[schemars(
        description = "The SHA-256 of the active keymap in hexadecimal; empty when there is no init.lua"
    )]
    pub hash: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ServerStopParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Refuse with a conflict when a program runs or another client is connected",
        extend("default" = false)
    )]
    pub if_idle: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ServerStopped {}

method! {
    ServerStop {
        name: "server.stop",
        summary: "Save the layout, end every running program and stop the server.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        local: true,
        notes: &["The answer is sent before the server closes the connection."],
        params: ServerStopParams,
        result: ServerStopped,
        examples: [({"if_idle": true} => {})],
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ServerVersionResult {
    pub version: String,
    #[schemars(description = "The operating system and processor, such as linux-x86_64")]
    pub platform: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The commit this server was built from, when the build knew it")]
    pub commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "When this server was built, as an RFC 3339 time in UTC")]
    pub built_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Whether the source had uncommitted changes; left out when the build could not tell"
    )]
    pub dirty: Option<bool>,
    pub api_revision: u32,
    pub api_min_revision: u32,
}

method! {
    ServerVersion {
        name: "server.version",
        summary: "Report the running server's version, platform and build.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: NoParams,
        result: ServerVersionResult,
        examples: [({} => {"version": "0.21.0", "platform": "linux-x86_64", "commit": "0123456789abcdef0123456789abcdef01234567", "built_at": "2026-12-24T09:30:00Z", "dirty": false, "api_revision": 4, "api_min_revision": 1})],
    }
}
