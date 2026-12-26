use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::config::ConfigProblem;
use super::{NO_FALLBACK, NoParams};
use crate::descriptor::{Audience, Owner, Reply};

pub const PAIRED_PREFIX: &str = "paired:";
pub const LABEL_MAX_CHARS: usize = 64;
pub const ADDRESS_MARK: &str = "://";
pub const ICON_MAX_CHARS: usize = 64;
pub const ADDED_FROM_MAX_CHARS: usize = 64;
pub const ID_MAX_CHARS: usize = 128;
pub const DECLARED_MAX: usize = 256;
pub const DECLARED_ADDRESSES_MAX: usize = 8;
pub const ADDRESS_MAX_BYTES: usize = 512;
const BARE_NAME_PORT: &str = "80";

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

pub fn tailnet_dns(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    host.len() <= 253
        && host.rsplit_once('.').is_some_and(|(prefix, suffix)| {
            suffix.eq_ignore_ascii_case("net")
                && prefix
                    .rsplit_once('.')
                    .is_some_and(|(_, label)| label.eq_ignore_ascii_case("ts"))
        })
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

pub fn paired_endpoint(address: &str) -> bool {
    valid_endpoint(address, true)
}

pub fn remote_address(address: &str) -> Option<String> {
    if address.len() > ADDRESS_MAX_BYTES {
        return None;
    }
    if remote_endpoint(address) {
        return Some(address.to_string());
    }
    let (host, port) = host_port(address)?;
    let named = host.starts_with('[')
        || host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    if !named || port.is_some_and(|port| port.starts_with('+')) {
        return None;
    }
    Some(format!("ws://{host}:{}", port.unwrap_or(BARE_NAME_PORT)))
}

pub fn local_address(address: &str) -> bool {
    let target = match address.split_once(ADDRESS_MARK) {
        Some(("unix", path)) => path.strip_prefix('/'),
        Some(("npipe", name)) => (!name.contains(['/', '\\'])).then_some(name),
        _ => None,
    };
    address.len() <= ADDRESS_MAX_BYTES
        && target.is_some_and(|target| !target.is_empty() && !target.chars().any(char::is_control))
}

pub fn label_fault(label: &str) -> Option<String> {
    if label.contains(ADDRESS_MARK) {
        return Some(format!("{ADDRESS_MARK} is reserved for server addresses"));
    }
    if label.chars().any(char::is_control) {
        return Some("control characters are not allowed".to_string());
    }
    (label.is_empty() || label.trim() != label || label.chars().count() > LABEL_MAX_CHARS).then(
        || format!("expected 1 to {LABEL_MAX_CHARS} characters without surrounding whitespace"),
    )
}

pub fn without_controls(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            let escaped = c.is_control().then(|| c.escape_unicode());
            let plain = escaped.is_none().then_some(c);
            escaped.into_iter().flatten().chain(plain)
        })
        .collect()
}

pub fn display_text_fault(text: &str, most: usize) -> Option<String> {
    (text.trim() != text || text.chars().any(char::is_control) || text.chars().count() > most).then(
        || format!("expected at most {most} characters without control characters or surrounding whitespace"),
    )
}

fn valid_endpoint(address: &str, paired: bool) -> bool {
    let Some((scheme, authority)) = address.split_once("://") else {
        return false;
    };
    if scheme == "ssh" && !paired {
        return ssh_address(address).is_some();
    }
    if scheme == "tailscale" && !paired {
        return host_port(authority).is_some()
            && authority
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-:[]".contains(&byte));
    }
    if !paired && network_plugin(address).is_some() {
        return true;
    }
    if authority.contains(['/', '\\', '?', '#'])
        || authority
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    if paired {
        return match scheme {
            "wss" => matches!(host_port(authority), Some((_, Some(_)))),
            "relay" => host_port(authority).is_some(),
            _ => false,
        };
    }
    if scheme == "https" {
        return host_port(authority).is_some_and(|(host, _)| tailnet_dns(host));
    }
    matches!(
        (scheme, host_port(authority)),
        ("ws", Some((_, Some(_)))) | ("wss", Some((_, None)))
    )
}

pub fn network_plugin(address: &str) -> Option<&str> {
    let (scheme, address) = address.split_once("://")?;
    let valid_name = !scheme.is_empty()
        && scheme.len() <= 32
        && scheme.as_bytes()[0].is_ascii_lowercase()
        && scheme
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    (valid_name
        && !matches!(
            scheme,
            "http"
                | "https"
                | "tcp"
                | "ws"
                | "wss"
                | "ssh"
                | "unix"
                | "npipe"
                | "relay"
                | "tailnet"
                | "tailnet-serve"
                | "tailscale"
                | "login-server"
        )
        && !address.is_empty()
        && address.len() <= 4096
        && !address.chars().any(|c| c.is_control() || c.is_whitespace()))
    .then_some(scheme)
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

pub fn folded_label(label: &str) -> String {
    unicase::UniCase::new(label).to_folded_case()
}

pub fn labels_match(left: &str, right: &str) -> bool {
    unicase::eq(left, right)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Host {
    #[schemars(
        description = "A stable ID the server chooses when hosts.put or init.lua gives none"
    )]
    pub id: String,
    #[schemars(description = "The name shown for the server, unique ignoring case")]
    pub label: String,
    #[schemars(description = "The addresses of the server, in the order to try them")]
    pub endpoints: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The name of an icon clients can show next to the label. The server does not interpret it"
    )]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The device or client that added the server. For display only: the client chooses it. Omitted for a server init.lua declares, which has a source instead"
    )]
    pub added_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "When the server saved this entry or last saw its declaration change, as an RFC 3339 date in UTC. Omitted for an entry last saved before this field existed"
    )]
    pub updated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Where the configuration declares the server, such as init.lua:12. Omitted for a server hosts.put saved"
    )]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The host_id the server gave when this server last connected to it. Compare it with the host_id of a server to tell whether this record is that server"
    )]
    pub host_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HostList {
    #[schemars(
        description = "Saved and declared servers, sorted by label ignoring case, then by ID"
    )]
    pub hosts: Vec<Host>,
    #[schemars(description = "Changes whenever hosts changes. It does not cover diagnostics")]
    pub hash: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Why a server init.lua declares is missing from hosts. Omitted when there is nothing to report"
    )]
    pub diagnostics: Vec<ConfigProblem>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The name of an icon to show next to the label. Omit it to keep the saved one, or send an empty string to remove it"
    )]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The device or client adding the server, for display. Omit it to keep the saved one; a new server then gets the name of the calling client"
    )]
    pub added_from: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Stored {
    pub host: Host,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PatchParams {
    #[schemars(description = "ID of an existing server returned by hosts.list")]
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Replacement addresses in connection order; omit to keep them")]
    pub endpoints: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Replacement icon; omit to keep it or send an empty string to remove it"
    )]
    pub icon: Option<String>,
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
        summary: "List the servers saved with hosts.put and the ones init.lua declares with paneflow.host, with their endpoints in connection order. Each server keeps its own list.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Inline,
        ordered: true,
        notes: &[
            "A saved server wins over a declared one with the same ID or label. diagnostics gives the file and line of each declaration left out, and why.",
            "Fields that do not apply are omitted: source for a saved server, added_from for a declared one.",
        ],
        params: NoParams,
        result: HostList,
        examples: [({} => {"hosts":[{"id":"host:lab","label":"lab","endpoints":["ssh://lab"],"icon":"flask","updated_at":"2026-12-24T09:30:00Z","source":"init.lua:4"},{"id":"host:1","label":"studio","endpoints":["ssh://studio"],"icon":"server","added_from":"laptop","updated_at":"2026-12-24T09:30:00Z"}],"hash":"v1","diagnostics":[{"file":"init.lua","line":9,"severity":"warning","message":"paneflow.host: endpoint is missing, so this server is left out"}]})],
    }
}

method! {
    HostsPut {
        name: "hosts.put",
        summary: "Save a remote server or replace it by ID. Labels must be unique ignoring case, with 1 to 64 characters and no surrounding whitespace. Labels cannot contain :// or control characters. Supply at least one SSH or WebSocket address; a bare name such as studio:8080 means ws://studio:8080, and port 80 when it gives none. IDs starting with paired: require local control and the exact TLS addresses saved during pairing.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Inline,
        ordered: true,
        notes: &[
            "host.endpoints needs at least one address, and host.label must be unique ignoring case.",
            "An id that starts with paired: is accepted only over the local socket or pipe, with the TLS addresses saved during pairing.",
            "Unix sockets and named pipes are refused, because their paths work only on their own machine. Declare them in init.lua with paneflow.host.",
            "The server sets updated_at and source and ignores the values sent. Saving the ID of a server init.lua declares with other details replaces it in the list, and saving the same label and addresses shows the declaration again. The file is not changed.",
        ],
        params: PutParams,
        result: Stored,
        examples: [({"host":{"id":"host:1","label":"studio","endpoints":["ssh://studio"],"icon":"server","added_from":"laptop"}} => {"host":{"id":"host:1","label":"studio","endpoints":["ssh://studio"],"icon":"server","added_from":"laptop","updated_at":"2026-12-24T09:30:00Z"},"hash":"v1"})],
    }
}

method! {
    HostsPatch {
        name: "hosts.patch",
        summary: "Edit selected fields of an existing server by ID without replacing fields another caller changed.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Inline,
        ordered: true,
        notes: &[
            "The ID must still exist. Omitted fields retain their current values and a removed server cannot be recreated with this method.",
            "Editing uses the same validation, paired-server permissions, and provenance as hosts.put. The config file for a declared server is not changed.",
        ],
        params: PatchParams,
        result: Stored,
        examples: [({"id":"host:1","icon":"flask"} => {"host":{"id":"host:1","label":"studio","endpoints":["ssh://studio"],"icon":"flask","added_from":"laptop","updated_at":"2026-12-24T09:30:00Z"},"hash":"v2"})],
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
            "Removing a server init.lua declares hides it and does not change the file. It comes back when its declaration changes or is written again, or when hosts.put saves the same label and addresses.",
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
    fn a_bare_name_is_a_websocket_address_and_a_password_is_never_one() {
        for (given, address) in [
            ("studio", Some("ws://studio:80")),
            (
                "studio.lab.ts.net:8080",
                Some("ws://studio.lab.ts.net:8080"),
            ),
            ("[::1]:9000", Some("ws://[::1]:9000")),
            ("ssh://dev@lab:22", Some("ssh://dev@lab:22")),
            ("wss://lab", Some("wss://lab")),
            (
                "https://studio.lab.ts.net",
                Some("https://studio.lab.ts.net"),
            ),
            (
                "https://Studio.Lab.TS.NET:443",
                Some("https://Studio.Lab.TS.NET:443"),
            ),
            ("https://not-a-tailnet.example.com", None),
            ("https://-studio.lab.ts.net", None),
            ("https://studio.lab.ts.net/connect", None),
            ("https://alice@studio.lab.ts.net", None),
            ("", None),
            ("-oProxyCommand", None),
            ("studio:0", None),
            ("studio:+80", None),
            ("studio/path", None),
            ("two words", None),
            ("dev:secret@lab", None),
            ("dev@lab:22", None),
            ("ssh://dev:secret@lab", None),
            ("ws://dev:secret@lab:80", None),
            ("unix:///run/lab.sock", None),
            ("npipe://lab", None),
            (r"\\.\pipe\lab", None),
        ] {
            assert_eq!(remote_address(given).as_deref(), address, "{given}");
        }
    }

    #[test]
    fn a_local_address_is_an_absolute_socket_path_or_a_pipe_name() {
        for (address, local) in [
            ("unix:///run/lab.sock", true),
            ("npipe://paneflow-lab", true),
            ("unix://run/lab.sock", false),
            ("unix:///", false),
            ("npipe://", false),
            ("npipe://a/b", false),
            ("unix:///run/\n", false),
            ("ssh://lab", false),
        ] {
            assert_eq!(local_address(address), local, "{address}");
        }
    }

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
