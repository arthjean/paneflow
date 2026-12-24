use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::NO_FALLBACK;
use crate::descriptor::{Audience, Owner, Reply};

pub const TCP: &str = "tcp";

pub const OK: &str = "ok";
pub const PARTIAL: &str = "partial";
pub const UNSUPPORTED: &str = "unsupported";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PortsParams {
    pub surface_id: Option<u64>,
    pub name: Option<String>,
    #[schemars(description = "Name the session instead of the surface that shows it")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Read the stored list a truncated reply named with its id, instead of the ports of now"
    )]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "With id: how many ports of the stored list you already hold")]
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListeningPort {
    pub port: u16,
    #[schemars(
        description = "The IP address the socket is bound to, without brackets. 127.0.0.1 and ::1 are reached from that machine only, 0.0.0.0 and :: on all its addresses. A link-local address keeps the index of its interface where the system tells it, as in fe80::1%4"
    )]
    pub address: String,
    #[schemars(description = "tcp. Skip an entry whose protocol you do not know")]
    pub protocol: String,
    #[schemars(
        description = "When the server first saw this process hold this port. A port that closes and opens again gets a new time"
    )]
    pub first_seen_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The process that holds the port, the one that started first when several share it; absent when it cannot be told"
    )]
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListeningProcess {
    pub pid: u32,
    #[schemars(
        description = "The name of its executable. This name and every other text here come from the program: show them as plain text"
    )]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The path of its executable")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The first argument it was started with")]
    pub argv0: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The script an interpreter such as node or python runs. The other arguments are never sent: they can hold a secret"
    )]
    pub script: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The directory it worked in when its first port was found")]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TerminalPorts {
    #[schemars(
        description = "ok: the list is complete. partial: ports may be missing, because a process could not be read, a program runs in WSL, or the search failed. unsupported: no program runs, or this system cannot be searched. Read a status you do not know as partial"
    )]
    pub status: String,
    #[schemars(description = "Sorted by port, then by address")]
    pub ports: Vec<ListeningPort>,
    #[schemars(
        description = "Each process a pid of ports names, once, sorted by pid. One that could not be described is absent"
    )]
    pub processes: Vec<ListeningProcess>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(description = "True when ports were left out to keep the message small")]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "On a truncated list: names the whole one. Send it back with offset to read on; it is kept for about five minutes after the list was last sent"
    )]
    pub id: Option<String>,
}

impl TerminalPorts {
    pub fn tells_what_closed(&self) -> bool {
        !self.truncated && [OK, UNSUPPORTED].contains(&self.status.as_str())
    }
}

pub(super) fn example() -> TerminalPorts {
    TerminalPorts {
        status: OK.into(),
        ports: vec![ListeningPort {
            port: 5173,
            address: "127.0.0.1".into(),
            protocol: TCP.into(),
            first_seen_at_ms: 1_763_600_000_000,
            pid: Some(4242),
        }],
        processes: vec![ListeningProcess {
            pid: 4242,
            name: "node".into(),
            path: Some("/usr/bin/node".into()),
            argv0: Some("node".into()),
            script: Some("/home/me/app/node_modules/.bin/vite".into()),
            cwd: Some("/home/me/app".into()),
        }],
        truncated: false,
        id: None,
    }
}

method! {
    Ports {
        name: "surface.ports",
        summary: "List the TCP ports the programs of a terminal listen on, on the machine the terminal runs on.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        capabilities: true,
        notes: &[
            "A program in a container, or behind another service that opens the port for it, is not in the terminal: its port is not listed. Neither is, on macOS, that of a program that detached from the terminal before the server saw it.",
            "terminal.ports_changed sends the same object when the server sees the list change. A port opened without any output in an idle terminal can take up to 5 minutes to be announced, and one opened and closed between two looks sends no event. This method looks at once: call it when you need the ports of now."
        ],
        params: PortsParams,
        result: TerminalPorts,
        examples: [({"surface_id": 7} => {
            "status": "ok",
            "ports": [{"port": 5173, "address": "127.0.0.1", "protocol": "tcp", "first_seen_at_ms": 1_763_600_000_000_u64, "pid": 4242}],
            "processes": [{"pid": 4242, "name": "node", "path": "/usr/bin/node", "argv0": "node", "script": "/home/me/app/node_modules/.bin/vite", "cwd": "/home/me/app"}]
        })],
    }
}
