use std::net::SocketAddr;
use std::sync::LazyLock;

use paneflow_api::methods::server::{CallerIdentity, CallerKind, NetworkPeer, Transport};
use paneflow_peer::PeerIdentity;
use paneflow_wire::tailnet::Device;

static OWN_ACCOUNT: LazyLock<Option<String>> = LazyLock::new(paneflow_peer::own_account_name);

pub(super) fn own_account() -> Option<String> {
    OWN_ACCOUNT.clone()
}

fn account_name(process: &PeerIdentity) -> Option<String> {
    #[cfg(unix)]
    if let Some(uid) = process.account().uid
        && uid != unsafe { libc::geteuid() }
    {
        return Some(format!("uid {uid}"));
    }
    let _ = process;
    own_account()
}

fn route(steps: &[&str]) -> Vec<String> {
    steps.iter().map(ToString::to_string).collect()
}

pub(super) fn of_process(process: &PeerIdentity, transport: Transport) -> CallerIdentity {
    let account = process.account();
    CallerIdentity {
        display: account_name(process),
        uid: account.uid,
        gid: account.gid,
        sid: account.sid.clone(),
        pid: Some(process.pid()),
        path: route(&[
            match transport {
                Transport::Unix => "unix",
                Transport::NamedPipe => "named_pipe",
                _ => "tcp",
            },
            "process",
        ]),
        ..CallerIdentity::new(CallerKind::Process, transport)
    }
}

pub(super) fn local(process: Option<&PeerIdentity>, sandboxed: bool) -> CallerIdentity {
    let mut identity = process.map_or_else(
        || CallerIdentity::new(CallerKind::Anonymous, Transport::LOCAL),
        |process| of_process(process, Transport::LOCAL),
    );
    if sandboxed {
        identity.path.push("sandboxed_pane_endpoint".to_string());
    }
    identity
}

pub(super) fn of_network_program(
    process: Option<&PeerIdentity>,
    transport: Transport,
    address: SocketAddr,
) -> CallerIdentity {
    let mut identity = process.map_or_else(
        || CallerIdentity {
            display: Some(address.to_string()),
            path: route(&["tcp"]),
            ..CallerIdentity::new(CallerKind::Anonymous, transport)
        },
        |process| of_process(process, transport),
    );
    identity.remote_addr = Some(address.to_string());
    identity
}

pub(super) const THIS_USER: &str = "this user";

pub(super) fn user_of(caller: &CallerIdentity) -> Option<String> {
    let account = || caller.uid.map(|uid| uid.to_string()).or(caller.sid.clone());
    match caller.kind {
        CallerKind::Anonymous => None,
        CallerKind::Process => account().map(|account| format!("account {account}")),
        CallerKind::Tailnet => caller
            .user_id
            .as_ref()
            .map(|user| format!("tailnet {user}")),
        CallerKind::PairedDevice => caller.device_id.as_ref().map(|id| format!("device {id}")),
        CallerKind::NetworkPlugin => caller.device_id.clone(),
    }
}

pub(super) fn of_network_plugin(
    network: &str,
    caller: String,
    network_peer: Option<NetworkPeer>,
) -> CallerIdentity {
    CallerIdentity {
        device_id: Some(format!("network:{network}:{caller}")),
        display: network_peer
            .as_ref()
            .and_then(|peer| peer.display_name.clone())
            .or(Some(caller)),
        remote_addr: network_peer.as_ref().and_then(|peer| peer.address.clone()),
        path: vec![network.into()],
        network_peer,
        ..CallerIdentity::new(CallerKind::NetworkPlugin, Transport::NetworkPlugin)
    }
}

pub(super) fn of_tailnet_device(device: Device, address: SocketAddr) -> CallerIdentity {
    let display = match (&device.login_name, &device.name) {
        (Some(login), Some(name)) => format!("{login} on {name}"),
        (Some(known), None) | (None, Some(known)) => known.clone(),
        (None, None) => device.id.clone(),
    };
    CallerIdentity {
        display: Some(display),
        remote_addr: Some(address.to_string()),
        user_id: Some(device.user_id).filter(|user| !user.is_empty()),
        login_name: device.login_name,
        node: device.name,
        tags: device.tags,
        device_id: Some(device.id),
        path: route(&["tcp", "tailscale_whois"]),
        ..CallerIdentity::new(CallerKind::Tailnet, Transport::Tailnet)
    }
}

pub(crate) fn of_paired_device(
    id: String,
    name: Option<String>,
    address: Option<SocketAddr>,
) -> CallerIdentity {
    let path: &[&str] = match address {
        Some(_) => &["tcp", "tls", "device_key"],
        None => &["relay", "quic", "device_key"],
    };
    CallerIdentity {
        display: Some(name.unwrap_or_else(|| id.clone())),
        remote_addr: address.map(|address| address.to_string()),
        device_id: Some(id),
        path: route(path),
        ..CallerIdentity::new(CallerKind::PairedDevice, Transport::Pairing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_known_account_or_device_is_a_user() {
        let of = |kind| CallerIdentity::new(kind, Transport::LOCAL);
        assert_eq!(user_of(&of(CallerKind::Anonymous)), None);
        assert_eq!(user_of(&of(CallerKind::Process)), None);
        let claimed = CallerIdentity {
            uid: Some(1000),
            ..of(CallerKind::Anonymous)
        };
        assert_eq!(user_of(&claimed), None);
        let known = CallerIdentity {
            uid: Some(1000),
            ..of(CallerKind::Process)
        };
        assert_eq!(user_of(&known).as_deref(), Some("account 1000"));
    }

    #[test]
    fn a_tailnet_device_is_named_with_its_user_its_node_and_its_tags() {
        let address = "100.70.1.2:5179".parse().unwrap();
        let known = of_tailnet_device(
            Device {
                id: "phone".into(),
                name: Some("phone.lab.ts.net".into()),
                user_id: "42".into(),
                login_name: Some("me@example.com".into()),
                tags: vec!["tag:test".into()],
            },
            address,
        );
        assert_eq!(
            serde_json::to_value(known).unwrap(),
            serde_json::json!({
                "kind": "tailnet",
                "transport": "tailnet",
                "display": "me@example.com on phone.lab.ts.net",
                "remote_addr": "100.70.1.2:5179",
                "user_id": "42",
                "login_name": "me@example.com",
                "node": "phone.lab.ts.net",
                "tags": ["tag:test"],
                "device_id": "phone",
                "path": ["tcp", "tailscale_whois"],
            })
        );
        let bare = of_tailnet_device(
            Device {
                id: "phone".into(),
                user_id: "42".into(),
                ..Device::default()
            },
            address,
        );
        let bare = serde_json::to_value(bare).unwrap();
        for absent in ["login_name", "node", "tags", "pid", "uid", "sid"] {
            assert!(bare.get(absent).is_none(), "{absent} is invented: {bare}");
        }
    }
}
