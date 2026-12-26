use crate::pairing::Entry;
use crate::ssh::Questions;
use paneflow_api::methods::hosts::{Host, PAIRED_PREFIX, local_address, remote_endpoint};
use paneflow_wire::Endpoint;
use std::path::Path;

pub fn connect<T>(
    host: &Host,
    home: &Path,
    questions: &Questions,
    open: impl FnMut(Endpoint) -> Result<T, String>,
) -> Result<(T, String, Vec<String>), String> {
    connect_observing(host, home, questions, open, |_, _| {})
}

pub fn connect_observing<T>(
    host: &Host,
    home: &Path,
    questions: &Questions,
    mut open: impl FnMut(Endpoint) -> Result<T, String>,
    observe: impl FnMut(&str, Option<&str>),
) -> Result<(T, String, Vec<String>), String> {
    let entry = host
        .id
        .strip_prefix(PAIRED_PREFIX)
        .map(|pin| {
            Entry::load(home, pin)
                .map_err(|_| format!("{} down: missing pairing credentials", host.label))
        })
        .transpose()?;
    if let Some(entry) = &entry
        && entry.addresses() != host.endpoints
    {
        return Err(format!(
            "{} down: pairing addresses have changed",
            host.label
        ));
    }
    let relay = entry.as_ref().and_then(Entry::relay_address);
    let mut addresses = host.endpoints.clone();
    addresses.extend(relay.filter(|relay| !host.endpoints.contains(relay)));
    let connected = first_available(
        &host.label,
        &addresses,
        questions,
        |address| {
            let endpoint = match &entry {
                Some(entry) => entry.endpoint_for(address).map_err(|e| e.to_string())?,
                None => endpoint_in(home, address, questions)?,
            };
            open(endpoint)
        },
        observe,
    );
    questions.settle();
    connected
}

pub fn address_endpoint(address: &str, questions: &Questions) -> Result<Endpoint, String> {
    if paneflow_api::methods::hosts::network_plugin(address).is_some()
        || crate::server::network_plugins::embedded::tailnet_address(address).is_some()
    {
        let home =
            paneflow_home::paneflow_home().ok_or("Cannot resolve the Paneflow state home.")?;
        return endpoint_in(&home, address, questions);
    }
    established_endpoint(address, questions)
}

fn endpoint_in(home: &Path, address: &str, questions: &Questions) -> Result<Endpoint, String> {
    if let Some((host, port, secure)) =
        crate::server::network_plugins::embedded::tailnet_address(address)
    {
        return crate::server::network_plugins::embedded::endpoint(
            home, address, &host, port, secure,
        )
        .map_err(|error| error.to_string());
    }
    if paneflow_api::methods::hosts::network_plugin(address).is_some() {
        crate::server::network_plugins::endpoint(home, address).map_err(|error| error.to_string())
    } else {
        established_endpoint(address, questions)
    }
}

fn established_endpoint(address: &str, questions: &Questions) -> Result<Endpoint, String> {
    if address.starts_with("ssh://") {
        return crate::ssh::endpoint(address, questions.clone()).map_err(|error| error.to_string());
    }
    if local_address(address) {
        let native = address.starts_with("npipe://") == cfg!(windows);
        return paneflow_home::server_endpoint_from_url(address)
            .filter(|_| native)
            .map(|path| Endpoint::from(&path))
            .ok_or_else(|| "this address works only on another operating system".into());
    }
    if !remote_endpoint(address) {
        return Err("invalid remote server address".into());
    }
    if let Some(authority) = address.strip_prefix("ws://")
        && let Ok(socket) = authority.parse::<std::net::SocketAddr>()
        && socket.ip().is_loopback()
    {
        return Endpoint::websocket(&socket.to_string(), socket).map_err(|error| error.to_string());
    }
    if let Some(authority) = address.strip_prefix("ws://") {
        return paneflow_wire::tailnet::endpoint(authority).map_err(|error| error.to_string());
    }
    Err("remote transport unavailable in this build".into())
}

fn first_available<T>(
    label: &str,
    addresses: &[String],
    questions: &Questions,
    mut try_address: impl FnMut(&str) -> Result<T, String>,
    mut observe: impl FnMut(&str, Option<&str>),
) -> Result<(T, String, Vec<String>), String> {
    let mut failures = Vec::new();
    for address in addresses {
        if questions.stopped().is_some() {
            break;
        }
        match try_address(address) {
            Ok(value) => {
                observe(address, None);
                return Ok((value, address.clone(), failures));
            }
            Err(error) => {
                observe(address, Some(&error));
                failures.push(format!("{address}: {error}"));
            }
        }
    }
    Err(format!("{label} down: {}", failures.join("; ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loopback_websocket_requires_a_literal_local_socket() {
        let unattended = Questions::unattended();
        for authority in ["127.0.0.1:8080", "[::1]:8080"] {
            let endpoint = address_endpoint(&format!("ws://{authority}"), &unattended).unwrap();
            assert_eq!(endpoint.to_string(), authority);
            assert!(endpoint.local_path().is_none());
        }
        assert!(address_endpoint("ws://127.0.0.1", &unattended).is_err());
        assert_eq!(
            address_endpoint("ws://Lab.tail.ts.net:8080", &unattended)
                .unwrap()
                .to_string(),
            "lab.tail.ts.net:8080"
        );
        assert!(address_endpoint("tcp://127.0.0.1:8080", &unattended).is_err());
    }

    #[test]
    fn a_local_address_opens_only_where_its_transport_exists() {
        let unattended = Questions::unattended();
        let socket = "unix:///run/lab.sock";
        let pipe = "npipe://lab";
        let (native, foreign, path) = if cfg!(windows) {
            (pipe, socket, r"\\.\pipe\lab")
        } else {
            (socket, pipe, "/run/lab.sock")
        };
        let endpoint = address_endpoint(native, &unattended).unwrap();
        assert_eq!(endpoint.local_path(), Some(Path::new(path)));
        assert!(address_endpoint(foreign, &unattended).is_err());
    }

    #[test]
    fn dialing_an_address_again_reaches_the_same_destination_and_no_other() {
        let unattended = Questions::unattended();
        let addresses = [
            "ssh://dev@lab",
            "ssh://dev@lab:2222",
            "ssh://ops@lab",
            "ws://[::1]:8080",
            "ws://lab.tail.ts.net:8080",
        ];
        let dial = || {
            addresses.map(|address| {
                let endpoint = address_endpoint(address, &unattended).unwrap();
                endpoint.destination().unwrap().to_owned()
            })
        };
        let first = dial();
        assert_eq!(first, dial());
        let distinct: std::collections::HashSet<_> = first.iter().collect();
        assert_eq!(distinct.len(), addresses.len());
    }

    #[test]
    fn mixed_hosts_keep_the_successful_endpoint_for_data() {
        let home = tempfile::tempdir().unwrap();
        let host = Host {
            label: "lab".into(),
            endpoints: [
                "ssh://dev@lab:22",
                "ws://[::1]:8080",
                "ws://Lab.tail.ts.net:8080",
            ]
            .map(String::from)
            .into(),
            ..Host::default()
        };
        let mut attempts = Vec::new();
        let (endpoint, address, failures) =
            connect(&host, home.path(), &Questions::unattended(), |endpoint| {
                attempts.push(endpoint.to_string());
                if attempts.len() == 3 {
                    Ok(endpoint)
                } else {
                    Err("offline".into())
                }
            })
            .unwrap();
        assert_eq!(address, host.endpoints[2]);
        assert_eq!(attempts, ["paneflow", "[::1]:8080", "lab.tail.ts.net:8080"]);
        assert_eq!(endpoint.to_string(), attempts[2]);
        assert_eq!(failures.len(), 2);
    }

    #[test]
    fn saved_addresses_stop_at_the_first_available_transport() {
        let host = Host {
            label: "lab".into(),
            endpoints: ["ssh://dev@lab:22", "ws://[::1]:8080", "wss://lab"]
                .map(String::from)
                .into(),
            ..Host::default()
        };
        let mut attempted = Vec::new();
        let result = first_available(
            &host.label,
            &host.endpoints,
            &Questions::unattended(),
            |address| {
                assert!(remote_endpoint(address));
                attempted.push(address.to_owned());
                match address {
                    "ssh://dev@lab:22" => Err("offline".into()),
                    _ => Ok(42),
                }
            },
            |_, _| {},
        );
        let (connection, address, failures) = result.expect("second endpoint connects");
        assert_eq!(connection, 42);
        assert_eq!(address, host.endpoints[1]);
        assert_eq!(attempted, host.endpoints[..2]);
        assert_eq!(failures, ["ssh://dev@lab:22: offline"]);
    }
}
