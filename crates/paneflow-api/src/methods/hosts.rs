use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{NO_FALLBACK, NoParams};
use crate::descriptor::{Audience, Owner, Reply};

pub const PAIRED_PREFIX: &str = "paired:";
pub const LABEL_MAX_CHARS: usize = 64;
pub const ADDRESS_MARK: &str = "://";

pub struct SshAddress<'a> {
    pub destination: String,
    pub port: Option<&'a str>,
}

fn host_port(target: &str) -> Option<(&str, Option<&str>)> {
    let (host, port) = if target.ends_with(']') {
        (target, None)
    } else {
        target
            .rsplit_once(':')
            .map_or((target, None), |(host, port)| (host, Some(port)))
    };
    if let Some(port) = port {
        port.parse::<std::num::NonZeroU16>().ok()?;
    }
    if host.starts_with('[') {
        host.strip_prefix('[')?
            .strip_suffix(']')?
            .parse::<std::net::Ipv6Addr>()
            .ok()?;
    } else if host.is_empty() || host.starts_with('-') || host.contains([':', '@', '[', ']']) {
        return None;
    }
    Some((host, port))
}

pub fn ssh_address(address: &str) -> Option<SshAddress<'_>> {
    let authority = address.strip_prefix("ssh://")?;
    let valid = |name: &str| {
        !name.is_empty()
            && !name.starts_with('-')
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    let (user, target) = match authority.split_once('@') {
        Some((user, target)) if valid(user) => (Some(user), target),
        Some(_) => return None,
        None => (None, authority),
    };
    let (host, port) = host_port(target)?;
    if !host.starts_with('[') && !valid(host) || port.is_some_and(|p| p.starts_with('+')) {
        return None;
    }
    let host = host.trim_matches(['[', ']']);
    let destination = match user {
        Some(user) => format!("{user}@{host}"),
        None => host.to_string(),
    };
    Some(SshAddress { destination, port })
}

pub fn remote_endpoint(address: &str) -> bool {
    valid_endpoint(address, false)
}

pub fn paired_endpoint(address: &str) -> bool {
    valid_endpoint(address, true)
}

fn valid_endpoint(address: &str, paired: bool) -> bool {
    let Some((scheme, authority)) = address.split_once("://") else {
        return false;
    };
    if scheme == "ssh" && !paired {
        return ssh_address(address).is_some();
    }
    if authority.contains(['/', '\\', '?', '#'])
        || authority
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    if paired {
        return scheme == "wss" && matches!(host_port(authority), Some((_, Some(_))));
    }
    matches!(
        (scheme, host_port(authority)),
        ("ws", Some((_, Some(_)))) | ("wss", Some((_, None)))
    )
}

pub fn label_from_name(name: &str) -> String {
    let label: String = name
        .trim()
        .replace(ADDRESS_MARK, "-")
        .chars()
        .take(LABEL_MAX_CHARS)
        .collect();
    label.trim_end().to_string()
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
        summary: "Save a remote server or replace it by ID. Labels must be unique ignoring case, with 1 to 64 characters and no surrounding whitespace. Labels cannot contain ://. Supply at least one SSH or WebSocket address. IDs starting with paired: require local control and the exact TLS addresses saved during pairing.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Inline,
        ordered: true,
        notes: &[
            "host.endpoints needs at least one address, and host.label must be unique ignoring case.",
            "An id that starts with paired: is accepted only over the local socket or pipe, with the TLS addresses saved during pairing.",
        ],
        params: PutParams,
        result: Stored,
        examples: [({"host":{"id":"host:1","label":"studio","endpoints":["ssh://studio"]}} => {"host":{"id":"host:1","label":"studio","endpoints":["ssh://studio"]},"hash":"v1"})],
    }
}

method! {
    HostsRemove {
        name: "hosts.remove",
        summary: "Remove a saved server by ID. Paired servers require local control.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Inline,
        ordered: true,
        notes: &[
            "An id that starts with paired: is accepted only over the local socket or pipe.",
        ],
        params: RemoveParams,
        result: Removed,
        examples: [({"id":"host:1"} => {"removed":true,"hash":"v2"})],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_becomes_a_label_the_host_list_accepts() {
        let at_the_limit = "m".repeat(LABEL_MAX_CHARS);
        let accented = "é".repeat(LABEL_MAX_CHARS + 1);
        let space_at_the_cut = format!("{} tail", "m".repeat(LABEL_MAX_CHARS - 1));
        for (name, label) in [
            ("Studio", "Studio"),
            (" Studio ", "Studio"),
            ("wss://studio", "wss-studio"),
            ("://", "-"),
            ("://://", "--"),
            (&at_the_limit, &at_the_limit),
            (&accented, &"é".repeat(LABEL_MAX_CHARS)),
            (&space_at_the_cut, &"m".repeat(LABEL_MAX_CHARS - 1)),
        ] {
            assert_eq!(label_from_name(name), label);
        }
    }
}
