use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::clients::ConnectionState;
use super::server::{CallerIdentity, ListenerStatus, LoadedConfig};
use super::{NO_FALLBACK, WriteScope};
use crate::descriptor::{Audience, Owner, Reply};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ServerStatusResult {
    pub pid: u32,
    pub version: String,
    pub build_id: String,
    pub api_revision: u32,
    pub api_min_revision: u32,
    pub endpoint: String,
    pub uptime_ms: u64,
    pub counters: serde_json::Value,
    #[serde(default)]
    #[schemars(description = "Changes every time the server starts")]
    pub instance_id: String,
    #[serde(default)]
    #[schemars(description = "When the server started, as an RFC 3339 time in UTC")]
    pub started_at: String,
    #[serde(default)]
    #[schemars(
        description = "Whether the server stops by itself once no program runs and no client is connected"
    )]
    pub exit_empty: bool,
    #[serde(default)]
    #[schemars(description = "How many sessions run a program")]
    pub session_count: usize,
    #[serde(default)]
    #[schemars(
        description = "How many of these sessions sleep: their program runs, their contents are in an encrypted file until the next use"
    )]
    pub asleep_count: usize,
    #[serde(default)]
    #[schemars(
        description = "How long a terminal stays idle before it sleeps, in milliseconds, and up to 32 times that when it keeps waking; 0 means it never sleeps"
    )]
    pub sleep_after_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<LoadedConfig>,
    #[serde(default)]
    #[schemars(description = "Every address the server listens on")]
    pub listeners: Vec<ListenerStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<LayoutLimits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The paired devices and the open pairing link. Left out for a caller that may not manage pairing"
    )]
    pub pairing: Option<PairingStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Identifies the machine and account the server runs as. Servers that see the same files report the same value"
    )]
    pub host_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<ServerPluginStatus>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub plugins_generation: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network_plugins: Vec<NetworkPluginStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailscale: Option<super::tailscale::Status>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NetworkPluginStatus {
    pub network: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<String>,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_info: Option<NetworkInfo>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NetworkInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The provider's account ID. Visible only to a local caller")]
    pub owner_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The provider's account login. Visible only to a local caller")]
    pub owner_login: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listening: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub listen_on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ServerPluginStatus {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub availability: Option<super::availability::Availability>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub restarts: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<ServerPluginError>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub creators: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub update_pending: bool,
}

fn is_zero(number: &u64) -> bool {
    *number == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ServerPluginError {
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_message: Option<String>,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ServerPluginRestartParams {
    pub name: String,
}

method! {
    ServerPluginRestart {
        name: "server.plugin_restart",
        summary: "Restart a plugin declared in the server configuration. Only callers on this machine may restart a plugin.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: ServerPluginRestartParams,
        result: super::NoParams,
        examples: [({"name": "counter"} => {})],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "How many of each the server holds before it refuses a new one, as set when it started; 0 means no limit"
)]
pub struct LayoutLimits {
    pub workspaces: usize,
    #[schemars(description = "Surfaces in every workspace together, detached ones included")]
    pub surfaces: usize,
    pub tabs_per_workspace: usize,
    #[schemars(description = "Panes on screen in one tab; a group counts for one")]
    pub panes_per_tab: usize,
    #[schemars(description = "Panes a group holds before it refuses one more")]
    pub panes_per_group: usize,
    #[schemars(
        description = "Panes a group may be opened with at once. Equal to panes_per_group when --max-group-panes is given"
    )]
    pub panes_per_new_group: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PairingRequest {
    pub device_id: String,
    pub name: String,
    #[schemars(description = "The six digits the person compares with those on the device")]
    pub code: String,
    #[serde(default)]
    #[schemars(description = "When the device asked, as an RFC 3339 time in UTC")]
    pub requested_at: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PairingState {
    #[default]
    Off,
    Starting,
    On,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PairedDevice {
    pub id: String,
    #[schemars(description = "The name the device gave when it paired")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "When the device paired, as an RFC 3339 time in UTC. Left out for a device paired before the server kept it"
    )]
    pub paired_at: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(description = "Whether the device has a connection open")]
    pub connected: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PairingStatus {
    #[schemars(
        description = "off when no device is paired and no link is open, starting while pairing comes online, on when devices can connect"
    )]
    pub state: PairingState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Why devices can't connect, or can't connect through the relay")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Until when a new device can ask to pair, as an RFC 3339 time in UTC. Left out when no link is open"
    )]
    pub open_until: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The device that waits for an answer")]
    pub request: Option<PairingRequest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(description = "The paired devices, oldest first")]
    pub devices: Vec<PairedDevice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The relay that devices on other networks go through. Left out when none is set"
    )]
    pub relay: Option<RelayStatus>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "Whether server.pairing.listen lets devices connect without the relay"
    )]
    pub accepts_direct: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RelayState {
    #[default]
    Idle,
    Connecting,
    Ready,
    Connected,
    Retrying,
    NotAllowed,
    Failed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RelayStatus {
    #[schemars(description = "The address in server.pairing.relay, as written there")]
    pub address: String,
    #[schemars(
        description = "idle when the server has had no reason to contact the relay, connecting, ready when the relay answered and no link is open and no device is paired, connected while devices can use it, retrying after a failure that may pass, not_allowed when the relay does not list this server, failed for any other reason. The server stops trying in the last two states until the relay is set again or a link is opened"
    )]
    pub state: RelayState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Why the relay can't be used")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The identity that the relay must allow, for paneflow-relay allow. Left out until the server has used this address"
    )]
    pub server_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetRelayParams {
    #[schemars(
        description = "An https:// address, or an http:// address on this machine. null removes the relay"
    )]
    pub address: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PairingChange {
    pub device_id: String,
    #[schemars(description = "The complete pairing status after the call")]
    pub pairing: PairingStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PairingClosed {
    #[schemars(description = "The complete pairing status after the call")]
    pub pairing: PairingStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PairingOpenParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "What the link calls the server. The machine's host name when left out"
    )]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PairingOpenResult {
    #[schemars(description = "Holds one-time secrets. Do not log it")]
    pub link: String,
    #[schemars(description = "The complete pairing status after the call")]
    pub pairing: PairingStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeviceId {
    pub device_id: String,
}

method! {
    PairingConfirm {
        name: "server.pairing.confirm",
        summary: "Pair the waiting device and close the pairing link. Call it only after the person has checked that the device shows the same code.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Ready,
        local: true,
        params: DeviceId,
        result: PairingChange,
        examples: [({"device_id":"ed25519:0000000000000000000000000000000000000000000000000000000000000000"} => {"device_id":"ed25519:0000000000000000000000000000000000000000000000000000000000000000","pairing":{"state":"on","devices":[{"id":"ed25519:0000000000000000000000000000000000000000000000000000000000000000","name":"Laptop","paired_at":"2026-12-24T09:30:00Z"}]}})],
    }
}

method! {
    PairingReject {
        name: "server.pairing.reject",
        summary: "Turn the waiting device away. The device is told so, and cannot ask again with the same key through this link. The link works until `open_until`, so that another device can ask. Close it with server.pairing.close.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Ready,
        local: true,
        params: DeviceId,
        result: PairingChange,
        examples: [({"device_id":"ed25519:0000000000000000000000000000000000000000000000000000000000000000"} => {"device_id":"ed25519:0000000000000000000000000000000000000000000000000000000000000000","pairing":{"state":"on","open_until":"2026-12-24T09:35:00Z"}})],
    }
}

method! {
    PairingClose {
        name: "server.pairing.close",
        summary: "Close the pairing link, so that no new device can ask. Paired devices stay paired.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Ready,
        local: true,
        params: super::NoParams,
        result: PairingClosed,
        examples: [({} => {"pairing":{"state":"off"}})],
    }
}

method! {
    PairingSetRelay {
        name: "server.pairing.set_relay",
        summary: "Save the relay in server.pairing.relay and contact it once. Allow 30 seconds for the call. An address that is not valid is refused and nothing is saved; a relay that cannot be reached is saved, and the status says why. Setting the same address again checks the relay again. Changing or removing the relay closes the pairing link and cuts the devices connected through it.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Ready,
        local: true,
        params: SetRelayParams,
        result: PairingClosed,
        examples: [
            ({"address":"https://relay.example.com/"} => {"pairing":{"state":"off","relay":{"address":"https://relay.example.com/","state":"ready","server_id":"ed25519:0000000000000000000000000000000000000000000000000000000000000000"}}}),
            ({"address":null} => {"pairing":{"state":"off"}})
        ],
    }
}

method! {
    PairingRemove {
        name: "server.pairing.remove",
        summary: "Unpair a device and close its open connections at once, over the network and through the relay.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Ready,
        local: true,
        params: DeviceId,
        result: PairingChange,
        examples: [({"device_id":"ed25519:0000000000000000000000000000000000000000000000000000000000000000"} => {"device_id":"ed25519:0000000000000000000000000000000000000000000000000000000000000000","pairing":{"state":"off"}})],
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PairedDevices {
    pub devices: std::collections::BTreeMap<String, String>,
}

method! {
    PairingList {
        name: "server.pairing.list",
        summary: "List paired devices by public key and name on the local server.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Ready,
        local: true,
        params: super::NoParams,
        result: PairedDevices,
        examples: [({} => {"devices":{}})],
    }
}

method! {
    PairingOpen {
        name: "server.pairing.open",
        summary: "Open a link that lets one device ask to pair for five minutes. It replaces the earlier link and discards its request. Allow 30 seconds for the call: the server first joins the relay set in server.pairing.relay.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Ready,
        local: true,
        params: PairingOpenParams,
        result: PairingOpenResult,
        examples: [({"name":"Studio"} => {"link":"paneflow://pair?a=localhost:443&k=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA&n=Studio&t=AAAAAAAAAAAAAAAAAAAAAA","pairing":{"state":"on","open_until":"2026-12-24T09:35:00Z"}})],
    }
}

method! {
    ServerStatus {
        name: "server.status",
        summary: "Report the running server's identity, supported API revisions, listeners, configuration, plugins, sessions, uptime, and work counters.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: super::NoParams,
        result: ServerStatusResult,
        examples: [({} => {"pid": 4242, "version": "0.19.0", "build_id": "abc123", "api_revision": 1, "api_min_revision": 1, "endpoint": "paneflow.sock", "uptime_ms": 60000, "counters": {"process_listings": 0, "snapshot_broadcasts": 0}, "instance_id": "123e4567-e89b-42d3-a456-426614174000", "started_at": "2026-12-24T09:30:00Z", "exit_empty": false, "session_count": 2, "asleep_count": 1, "sleep_after_ms": 60000, "config": {"generation": 1, "hash": ""}, "listeners": [{"endpoint": "paneflow.sock", "addresses": ["paneflow.sock"], "transport": "unix", "admission": "peer_credentials", "primary": true}], "limits": {"workspaces": 0, "surfaces": 0, "tabs_per_workspace": 32, "panes_per_tab": 32, "panes_per_group": 8, "panes_per_new_group": 64}})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PaneWriteParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Accepted from earlier clients and ignored")]
    pub source_session: Option<String>,
    #[schemars(description = "The session to write into")]
    pub session: String,
    #[schemars(description = "Text to type")]
    pub text: String,
    pub submit: Option<bool>,
    pub scope: Option<WriteScope>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PaneWritten {
    #[schemars(description = "written")]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submit_mode: Option<String>,
}

method! {
    PaneWrite {
        name: "pane.write",
        summary: "Type text into a session, as surface.send_text does. Kept for clients released before every caller could type into any pane; new clients use surface.send_text.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: PaneWriteParams,
        result: PaneWritten,
        examples: [({
            "session": "223e4567-e89b-42d3-a456-426614174000",
            "text": "the tests pass on main"
        } => {"status": "written", "bytes": 21, "submitted": false})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DataConnectParams {
    #[schemars(description = "Session to stream; give this or surface_id")]
    pub session: Option<String>,
    #[schemars(
        description = "Surface to stream. With ref, its id in the layout; without ref, a terminal's connection-local alias from surface.list"
    )]
    pub surface_id: Option<u64>,
    #[schemars(
        description = "Workspace the surface must be in; a surface anywhere else is not_found"
    )]
    pub workspace_id: Option<u64>,
    #[serde(rename = "ref")]
    #[schemars(
        description = "Stream of the surface to open, named by the surface itself: 1 to 256 bytes of text. Leave it out for the bytes of a terminal"
    )]
    pub reference: Option<String>,
    #[schemars(
        description = "Subprotocol the data connection will use, such as paneflow.data.terminal.v1; when set, the ticket works only on a connection that uses it"
    )]
    pub subprotocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The channel nonce the data connection will have, as a decimal number from 1 to 18446744073709551615. Leave it out and the server picks one"
    )]
    pub channel_nonce: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IssuedTicket {
    #[schemars(description = "The ticket, which is also in the result")]
    pub ticket: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The ref the ticket opens; left out for the bytes of a terminal")]
    pub data_ref_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The subprotocol the ticket is bound to, if any")]
    pub subprotocol: Option<String>,
    pub expires_in_ms: u64,
    #[schemars(
        description = "The channel nonce the data connection opened with the ticket will have, as a decimal number from 1 to 18446744073709551615"
    )]
    pub channel_nonce: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DataTicket {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<u64>,
    #[schemars(
        description = "One-time ticket: 16 bytes as 22 base64url characters. It opens one data connection, for the caller that asked"
    )]
    pub ticket: String,
    #[schemars(description = "How long the ticket stays valid, in milliseconds")]
    pub expires_in_ms: u64,
}

method! {
    DataConnect {
        name: "data.connect",
        summary: "Get a one-time ticket for a data connection at /api/data: the bytes of a terminal, or, with ref, a two-way byte stream with another surface.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Inline,
        notes: &[
            "Give session or surface_id. Give surface_id and ref for a two-way stream.",
            "An unknown ref is told on the data connection, which closes with 1008.",
        ],
        params: DataConnectParams,
        result: DataTicket,
        examples: [({"surface_id": 1, "subprotocol": "paneflow.data.terminal.v1"} => {"ticket": "q2l0LWEtZGF0YS10aWNrZXQ", "expires_in_ms": 60000})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PeerClassifyParams {
    #[schemars(description = "PID of the process to classify")]
    pub pid: u32,
    #[schemars(
        description = "Start time the caller read for that PID, in the host's process clock"
    )]
    pub started_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PeerClass {
    #[schemars(description = "True when the process runs inside one of the host's panes")]
    pub in_pane: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "True when the PID no longer names the process the caller read")]
    pub stale: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Why membership could not be decided")]
    pub unverified: Option<String>,
}

method! {
    PeerClassify {
        name: "peer.classify",
        summary: "Say whether a process runs inside one of the host's panes, and which one.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Ready,
        params: PeerClassifyParams,
        result: PeerClass,
        examples: [
            ({"pid": 4242, "started_at": 9876543} => {"in_pane": true, "session": "123e4567-e89b-42d3-a456-426614174000", "workspace": "223e4567-e89b-42d3-a456-426614174000"}),
            ({"pid": 4242, "started_at": 9876543} => {"in_pane": false, "stale": true})
        ],
    }
}

pub const PERFORM_DEFAULT_TIMEOUT_MS: u64 = 10_000;
pub const PERFORM_MAX_TIMEOUT_MS: u64 = 30_000;
#[cfg(debug_assertions)]
pub const PERFORM_ACTIONS: &[(&str, &str)] = &[
    ("counters", "system.counters"),
    ("scroll_replay", "debug.scroll_replay"),
    ("list_actions", "client.list_actions"),
    ("surface_read", "surface.read"),
    ("dispatch_action", "client.dispatch_action"),
    ("open_url", "client.open_url"),
];
#[cfg(not(debug_assertions))]
pub const PERFORM_ACTIONS: &[(&str, &str)] = &[
    ("counters", "system.counters"),
    ("list_actions", "client.list_actions"),
    ("surface_read", "surface.read"),
    ("dispatch_action", "client.dispatch_action"),
    ("open_url", "client.open_url"),
];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientListParams {
    #[schemars(
        description = "List only the clients of these kinds, such as app; a client whose hello named no kind matches none"
    )]
    pub kinds: Option<Vec<String>>,
    #[schemars(
        description = "List only the clients whose hello named this client.perform action, such as counters, and whose connection is not lost"
    )]
    pub performs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "List only the clients attached to this workspace")]
    pub workspace_id: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClientDescription {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "What sort of program the client is, such as app or cli")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The client.perform actions the client said it runs")]
    pub actions: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListedClient {
    #[schemars(
        description = "The id client.perform takes; it stays the same when the client reconnects"
    )]
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "What the client said about itself in its hello; left out when it said nothing"
    )]
    pub info: Option<ClientDescription>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The process the server read on the client's local connection, shown to a caller on the same computer; left out for a remote caller, a remote client or an unread peer"
    )]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Who the server knows the client to be. A caller on another computer reads only the kind and transport of the other clients"
    )]
    pub identity: Option<CallerIdentity>,
    #[serde(default)]
    #[schemars(description = "When the client first connected, as an RFC 3339 time in UTC")]
    pub connected_at: String,
    #[serde(default)]
    #[schemars(
        description = "lost while the server waits, for up to 60 seconds, for the client to come back"
    )]
    pub connection_state: ConnectionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "When the connection was lost; absent while it is connected")]
    pub connection_lost_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The workspaces the client is attached to, sorted; absent when it is attached to every workspace"
    )]
    pub workspace_ids: Option<Vec<u64>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClientList {
    #[schemars(
        description = "Every client, in the order they first connected. client.perform reaches only those whose hello named an action"
    )]
    pub clients: Vec<ListedClient>,
}

method! {
    ClientListing {
        name: "client.list",
        summary: "List the connected clients, with the ids client.perform takes and the actions each one runs.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        params: ClientListParams,
        result: ClientList,
        examples: [({"performs": "counters"} => {"clients": [{"client_id": "client:6f1c2b9e-3d4a-4b8c-9e2f-0a1b2c3d4e5f", "info": {"kind": "app", "name": "paneflow-desktop", "version": "0.20.0", "platform": "windows", "actions": ["counters", "list_actions", "surface_read", "dispatch_action"]}, "pid": 4242, "identity": {"kind": "process", "transport": "named_pipe", "pid": 4242}, "connected_at": "2026-12-24T09:30:00Z", "connection_state": "connected", "workspace_ids": [1]}]})],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PerformParams {
    #[schemars(
        description = "The client_id client.list names, or that a client received in its welcome"
    )]
    pub client_id: String,
    #[schemars(
        description = "The client action to run: counters, list_actions, surface_read, dispatch_action or open_url, plus scroll_replay in a debug build, each authorized as the method it stands for"
    )]
    pub action: String,
    pub args: Option<serde_json::Value>,
    #[schemars(
        description = "How long to wait for the answer, 10000 by default and 30000 at most"
    )]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "What the request comes from, told to the client; api by default")]
    pub origin: Option<PerformOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The workspace the action is about, told to the client")]
    pub workspace_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The surface the action is about, told to the client")]
    pub surface_id: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PerformOrigin {
    Key,
    Palette,
    #[default]
    Api,
    Cli,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Performed {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "What the client answered; absent when it answered nothing")]
    pub result: Option<serde_json::Value>,
    #[schemars(description = "The client that ran the action")]
    pub performed_by: String,
}

pub const NOT_SUPPORTED: &str = "not_supported";
pub const MAX_CLIENT_ERROR_BYTES: usize = 4096;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClientCallError {
    #[schemars(
        description = "A short name for the kind of error, such as failed, not_found or not_supported"
    )]
    pub code: String,
    #[schemars(description = "Text to show a person; the server keeps its first 4096 bytes")]
    pub message: String,
}

impl ClientCallError {
    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            code: "failed".to_string(),
            message: message.into(),
        }
    }

    pub fn clipped(mut self) -> Self {
        const MAX_CODE_BYTES: usize = 64;
        for (text, limit) in [
            (&mut self.code, MAX_CODE_BYTES),
            (&mut self.message, MAX_CLIENT_ERROR_BYTES),
        ] {
            if text.len() > limit {
                text.truncate(text.floor_char_boundary(limit));
                text.push('\u{2026}');
            }
        }
        self
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReplyParams {
    #[schemars(
        description = "The request_id of the client.perform or client_call_requested event being answered"
    )]
    pub request_id: String,
    pub result: Option<serde_json::Value>,
    #[schemars(description = "Why the client could not run the action or make the call")]
    pub error: Option<ClientCallError>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReplyTaken {
    pub delivered: bool,
}

method! {
    ClientPerform {
        name: "client.perform",
        summary: "Ask a connected client to run one of its own actions and return its answer.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Deferred,
        notes: &[
            "client_id must name a connected client.",
            "dispatch_action reaches only the client that started the run.",
            "An action too large for one event fails with too_large at once.",
            "An error the client answers is a conflict whose data has its code as client_error.",
        ],
        params: PerformParams,
        result: Performed,
        examples: [({"client_id": "c-3", "action": "counters"} => {"result": {"counters": {"root_renders": 12}}, "performed_by": "c-3"})],
    }
}

method! {
    ClientReply {
        name: "client.reply",
        summary: "Answer a client.perform or client_call_requested event this client received.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Inline,
        params: ReplyParams,
        result: ReplyTaken,
        examples: [({"request_id": "p-1", "result": {"counters": {"root_renders": 12}}} => {"delivered": true})],
    }
}

pub const FOLLOWABLE: &[&str] = &["events.follow", "agent.follow", "prompt.follow"];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FollowParams {
    #[schemars(
        description = "The stream to follow on this connection: events.follow, agent.follow, or prompt.follow, authorized as that method"
    )]
    pub method: String,
    #[schemars(description = "The stream's own parameters, as its method describes them")]
    pub params: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UnfollowParams {
    #[schemars(description = "The stream client.follow named")]
    pub method: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Unfollowed {
    #[schemars(description = "True when this connection was following the stream")]
    pub followed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientKeyParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_id: Option<u64>,
    pub workspace_id: u64,
    #[serde(default)]
    #[schemars(
        description = "The terminal the key is typed in; the one in front of the workspace by default. A surface whose ui lists document before terminal takes no key, unless attachment names the session of the terminal the client draws for it"
    )]
    pub surface_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment: Option<SurfaceAttachment>,
    pub key: crate::client_key::ClientKey,
    #[serde(default)]
    pub option_as_meta: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "Run the shortcut the key is bound to, if any, and never write the key to the program"
    )]
    pub shortcut_only: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "The keys pressed before this one when it ends a key sequence, in order, such as [\"ctrl-b\"]. The key then reaches only the binding of that exact sequence. The server remembers no key between requests"
    )]
    pub prefix: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Run the binding client.keymap lists under this key, instead of matching the key itself. For a client that resolved a mode, a sequence or a keyboard layout"
    )]
    pub binding: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "Write the key to the program without looking for a shortcut, as for the keys of a sequence that was abandoned"
    )]
    pub program_only: bool,
}

pub const MAX_KEYS_PER_CALL: usize = 256;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientKeysParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_id: Option<u64>,
    pub workspace_id: u64,
    #[schemars(
        description = "The terminal the keys are typed in. A surface whose ui lists document before terminal takes no key, unless attachment names the session of the terminal the client draws for it"
    )]
    pub surface_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment: Option<SurfaceAttachment>,
    #[serde(default)]
    pub option_as_meta: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Start no key once the server's clock_ms has reached this value. Compute it from the clock_ms of an earlier answer, plus the time the caller still gives this call"
    )]
    pub run_by: Option<u64>,
    #[schemars(description = "The keys in the order they were typed, at most 256")]
    pub keys: Vec<KeyInCall>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeyInCall {
    pub key: crate::client_key::ClientKey,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "Run the shortcut the key is bound to, if any, and never write the key to the program"
    )]
    pub shortcut_only: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "For a release: write it only when an earlier press of the same key in this call went to the program, and not to a shortcut"
    )]
    pub with_its_press: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "The keys pressed before this one when it ends a key sequence, in order, such as [\"ctrl-b\"]. The key then reaches only the binding of that exact sequence. The server remembers no key between requests"
    )]
    pub prefix: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Run the binding client.keymap lists under this key, instead of matching the key itself. For a client that resolved a mode, a sequence or a keyboard layout"
    )]
    pub binding: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "Write the key to the program without looking for a shortcut, as for the keys of a sequence that was abandoned"
    )]
    pub program_only: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SurfaceAttachment {
    pub session: String,
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "For a terminal of another host: the program shown when the input was typed, as the facts of its data stream give it. When another program has replaced it, the input is refused with reason program_replaced"
    )]
    pub remote_generation: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ActionResult {
    pub handled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "What an action of init.lua returned; absent when it returned nothing"
    )]
    pub result: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The id of the request this connection ran just before this one, among the methods that run in order, such as client.key; absent when there was none"
    )]
    pub ordered_after: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ActionServer {
    #[schemars(
        description = "The name the action uses in paneflow.client.server and reads in ctx.server; unique in the call and not empty"
    )]
    pub name: String,
    #[schemars(description = "Any text that is not empty, given back in client_call_requested")]
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct KeyResult {
    pub handled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "True when a shortcut took the key; the client then keeps the key's release to itself"
    )]
    pub bound: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "True when the key wrote bytes to the program; absent when a shortcut took the key or the terminal's modes encode nothing for it"
    )]
    pub written: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct KeysResult {
    #[schemars(
        description = "One answer per key the server went through, in order. When it is shorter than keys, the server did not touch the keys that are left"
    )]
    pub answers: Vec<KeyAnswer>,
    #[schemars(
        description = "Milliseconds since the server started counting, read when it answered. A call without keys only reads it"
    )]
    pub clock_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct KeyAnswer {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(description = "True when a shortcut took the key")]
    pub bound: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(description = "True when the key wrote bytes to the program")]
    pub written: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The client that owns the terminal, when one does")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The error client.key would have answered for this key")]
    pub error: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientActionParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Accepted from earlier windows and ignored: the server authorizes what a Lua shortcut's run does"
    )]
    pub grant: Option<String>,
    pub action: String,
    pub key: Option<String>,
    pub workspace_id: Option<u64>,
    pub surface_id: Option<u64>,
    pub window_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The action's arguments, instead of those of its shortcut")]
    pub args: Option<serde_json::Map<String, serde_json::Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "What started the action, read in ctx.origin; key by default")]
    pub origin: Option<PerformOrigin>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "The other servers this client is connected to. An action of init.lua can call one with paneflow.client.server: the server then sends this client client_call_requested"
    )]
    pub servers: Vec<ActionServer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The name, among servers, of the server the client shows; the action reads it in ctx.server"
    )]
    pub server: Option<String>,
}

method! {
    ClientAction {
        name: "client.action",
        summary: "Run an action from the current keymap. Window actions return to the caller as client_action events with action, args, window_id, user, which is true only when the caller has the window principal, and repeat, which is true only when client.key matched a held key's repeat. A server action that brings a terminal into view (new_tab, next_tab, previous_tab, undo_close_pane, toggle_zoom) returns a client_shown event with surface_id, window_id, and the same user flag.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        ordered: true,
        params: ClientActionParams,
        result: ActionResult,
        examples: [({"action":"open_settings"} => {"handled":true})],
    }
}

method! {
    ClientKey {
        name: "client.key",
        summary: "Match a shortcut or encode the key using the terminal modes of a workspace surface. A shortcut bound to a window action, or to a server action that brings a terminal into view, returns to the caller as a client_action or client_shown event, as for client.action. The answer has bound set to true whenever a shortcut took the key. An encoded key returns written, which is true when it wrote bytes to the program, and the client that owns the terminal, when one does. A Lua function bound to the key runs first; when it does not return true, the next function bound to the key runs, then the key goes to the program. An error whose data has action_failed set to true comes from the action the shortcut ran: the key itself was received. API revision 33: when an attachment is given and its terminal is now in another workspace, the not_found refusal has moved_to in its data, the id of that workspace; nothing was written, so the same key can be sent there.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        ordered: true,
        notes: &[super::terminal::LOST_ON_ITS_WAY, super::terminal::PROGRAM_HAS_ENDED],
        params: ClientKeyParams,
        result: KeyResult,
        examples: [({"workspace_id": 1, "surface_id": 3, "key": {"key": "arrow_up", "mods": "", "consumed_mods": "", "text": "", "unshifted_codepoint": 0, "composing": false, "action": "press"}} => {"handled": true, "written": true, "owner": "client:9f1c"})],
    }
}

method! {
    ClientKeys {
        name: "client.keys",
        summary: "Type several keys into one workspace surface, in order, as if each had its own client.key call. A key that does not reach the program ends the call, and the keys after it are not typed, so what the program receives never has a piece missing. A shortcut whose action fails does not end the call. A call that takes too long stops between two keys: send the keys left without an answer again.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        ordered: true,
        notes: &[super::terminal::LOST_ON_ITS_WAY, super::terminal::PROGRAM_HAS_ENDED],
        params: ClientKeysParams,
        result: KeysResult,
        examples: [({"workspace_id": 1, "surface_id": 3, "keys": [{"key": {"key": "arrow_up", "mods": "", "consumed_mods": "", "text": "", "unshifted_codepoint": 0, "composing": false, "action": "press"}}, {"key": {"key": "arrow_up", "mods": "", "consumed_mods": "", "text": "", "unshifted_codepoint": 0, "composing": false, "action": "release"}, "with_its_press": true}]} => {"answers": [{"written": true}, {}], "clock_ms": 81250})],
    }
}

method! {
    ClientFollow {
        name: "client.follow",
        summary: "Follow one of the server's streams on this control connection: the stream's header answers the call, then each frame arrives as an event named after the stream. Following a stream again replaces the earlier follow; without since, the events the earlier follow had not delivered yet are lost.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        notes: &[
            "method must be events.follow, agent.follow or prompt.follow.",
        ],
        params: FollowParams,
        result: serde_json::Value,
        examples: [({"method": "events.follow", "params": {"types": ["pane.*"]}} => {"type": "following", "seq": 41, "epoch": "e-1a2b", "replay": []})],
    }
}

method! {
    ClientUnfollow {
        name: "client.unfollow",
        summary: "Stop following a stream that client.follow started on this connection.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Inline,
        params: UnfollowParams,
        result: Unfollowed,
        examples: [({"method": "events.follow"} => {"followed": true})],
    }
}
