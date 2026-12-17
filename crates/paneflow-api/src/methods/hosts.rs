use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{NO_FALLBACK, NoParams};
use crate::descriptor::{Audience, Gate, Owner, Reply};

pub fn remote_endpoint(address: &str) -> bool {
    let Some((scheme, authority)) = address.split_once("://") else {
        return false;
    };
    if authority.contains(['/', '\\', '?', '#'])
        || authority
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let target = match authority.split_once('@') {
        Some((user, target))
            if scheme == "ssh"
                && !user.is_empty()
                && !user.contains(':')
                && !user.starts_with('-') =>
        {
            target
        }
        Some(_) => return false,
        None => authority,
    };
    let (host, port) = if target.ends_with(']') {
        (target, None)
    } else {
        target
            .rsplit_once(':')
            .map_or((target, None), |(host, port)| (host, Some(port)))
    };
    if host.starts_with('[') {
        if host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .is_none_or(|ip| ip.parse::<std::net::Ipv6Addr>().is_err())
        {
            return false;
        }
    } else if host.is_empty() || host.starts_with('-') || host.contains([':', '@', '[', ']']) {
        return false;
    }
    match (scheme, port) {
        ("ws" | "ssh", Some(port)) => port.parse::<std::num::NonZeroU16>().is_ok(),
        ("wss" | "ssh", None) => true,
        _ => false,
    }
}

pub fn labels_match(left: &str, right: &str) -> bool {
    unicase::eq(left, right)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Host {
    pub id: String,
    pub label: String,
    pub endpoints: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HostList {
    pub hosts: Vec<Host>,
    pub hash: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PutParams {
    pub host: HostInput,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HostInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub label: String,
    pub endpoints: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Stored {
    pub host: Host,
    pub hash: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemoveParams {
    pub id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Removed {
    pub removed: bool,
    pub hash: String,
}

method! {
    HostsList {
        name: "hosts.list",
        summary: "List saved servers and their endpoints in connection order.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        gate: Gate::Open,
        audience: Audience::Anyone,
        reply: Reply::Inline,
        ordered: true,
        params: NoParams,
        result: HostList,
        examples: [({} => {"hosts":[{"id":"host:1","label":"studio","endpoints":["ssh://studio"]}],"hash":"v1"})],
    }
}

method! {
    HostsPut {
        name: "hosts.put",
        summary: "Save a remote server or replace it by ID. Labels must be unique ignoring case, with 1 to 64 characters and no surrounding whitespace. Labels cannot contain ://. Supply at least one SSH or WebSocket address.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        gate: Gate::Open,
        audience: Audience::NotPane,
        reply: Reply::Inline,
        ordered: true,
        params: PutParams,
        result: Stored,
        examples: [({"host":{"id":"host:1","label":"studio","endpoints":["ssh://studio"]}} => {"host":{"id":"host:1","label":"studio","endpoints":["ssh://studio"]},"hash":"v1"})],
    }
}

method! {
    HostsRemove {
        name: "hosts.remove",
        summary: "Remove a saved server by ID.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        gate: Gate::Open,
        audience: Audience::NotPane,
        reply: Reply::Inline,
        ordered: true,
        params: RemoveParams,
        result: Removed,
        examples: [({"id":"host:1"} => {"removed":true,"hash":"v2"})],
    }
}
