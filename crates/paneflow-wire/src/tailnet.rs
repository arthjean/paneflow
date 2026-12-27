use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::num::{NonZeroU16, NonZeroU64};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, de::DeserializeOwned};

use crate::{Endpoint, client::exchange, transport::TcpLink};

#[cfg(windows)]
pub const SOCKET: &str = r"\\.\pipe\ProtectedPrefix\Administrators\Tailscale\tailscaled";
#[cfg(target_os = "macos")]
pub const SOCKET: &str = "/var/run/tailscaled.socket";
#[cfg(all(unix, not(target_os = "macos")))]
pub const SOCKET: &str = "/var/run/tailscale/tailscaled.sock";

pub fn local_api_path(path: &Path) -> bool {
    #[cfg(unix)]
    return path.is_absolute();
    #[cfg(windows)]
    return path.to_str().is_some_and(|text| {
        text.split_at_checked(r"\\.\pipe\".len())
            .is_some_and(|(prefix, name)| {
                prefix.eq_ignore_ascii_case(r"\\.\pipe\") && !name.is_empty() && !name.contains('/')
            })
    });
}

fn get<T: DeserializeOwned>(socket: &Path, route: &str, timeout: Duration) -> io::Result<T> {
    let request = format!(
        "GET /localapi/v0/{route} HTTP/1.0\r\nHost: local-tailscaled.sock\r\nConnection: close\r\n\r\n"
    );
    let response = exchange(socket, request.as_bytes(), timeout)?
        .filter(|reply| reply.status == 200)
        .ok_or_else(|| io::Error::other("tailscaled could not verify the node"))?;
    Ok(serde_json::from_slice(&response.body)?)
}

#[derive(Deserialize)]
struct Status {
    #[serde(rename = "BackendState")]
    state: String,
    #[serde(rename = "Self")]
    local: Node,
    #[serde(rename = "Peer")]
    peers: Option<HashMap<String, serde_json::Value>>,
}

#[derive(Deserialize, PartialEq, Eq)]
pub struct Node {
    #[serde(rename = "ID")]
    id: String,
    #[serde(rename = "UserID")]
    owner: NonZeroU64,
    #[serde(rename = "DNSName")]
    dns: String,
    #[serde(rename = "TailscaleIPs")]
    addresses: Vec<IpAddr>,
    #[serde(rename = "Tags")]
    tags: Option<Vec<String>>,
    #[serde(rename = "Expired", default)]
    expired: bool,
}

fn tailnet_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => matches!(ip.octets(), [100, 64..=127, _, _]),
        IpAddr::V6(ip) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Caller {
    ThisNode,
    Device(Device),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Access {
    #[default]
    Owner,
    Identified,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: Option<String>,
    pub user_id: String,
    pub login_name: Option<String>,
    pub tags: Vec<String>,
}

impl Node {
    pub fn addresses(&self) -> impl Iterator<Item = IpAddr> + '_ {
        self.addresses.iter().filter(|ip| tailnet_ip(ip)).copied()
    }

    fn valid(&self) -> bool {
        self.active() && !self.tagged()
    }

    fn active(&self) -> bool {
        !self.id.is_empty() && !self.expired
    }

    fn tagged(&self) -> bool {
        self.tags.as_ref().is_some_and(|tags| !tags.is_empty())
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        let fqdn = self.dns.trim_end_matches('.');
        [fqdn, fqdn.split('.').next().unwrap_or_default()]
            .into_iter()
            .filter(|name| !name.is_empty())
    }

    pub fn local(socket: &Path, access: Access) -> io::Result<Self> {
        let status: Status = get(socket, "status?peers=false", Duration::from_secs(2))?;
        if status.state != "Running"
            || !status.local.active()
            || (access == Access::Owner && status.local.tagged())
            || status.local.addresses().next().is_none()
        {
            return Err(io::Error::other(match access {
                Access::Owner => "tailscaled needs an active, untagged node",
                Access::Identified => "tailscaled needs an active node",
            }));
        }
        Ok(status.local)
    }

    pub fn caller(&self, socket: &Path, peer: SocketAddr, access: Access) -> Option<Caller> {
        if !tailnet_ip(&peer.ip()) || Self::local(socket, access).ok()? != *self {
            return None;
        }
        if self.addresses.contains(&peer.ip()) {
            return Some(Caller::ThisNode);
        }
        let route = format!("whois?proto=tcp&addr={peer}");
        let who: WhoIs = get(socket, &route, Duration::from_secs(2)).ok()?;
        let address = format!("{}/{}", peer.ip(), if peer.is_ipv4() { 32 } else { 128 });
        let tagged = !who.node.tags.is_empty();
        let individual = who
            .profile
            .as_ref()
            .is_some_and(|profile| profile.id == who.node.user);
        let allowed = match access {
            Access::Owner => individual && !tagged && who.node.user == self.owner,
            Access::Identified => tagged || individual,
        };
        (allowed
            && !who.node.id.is_empty()
            && !who.node.expired
            && who.node.addresses.contains(&address))
        .then(|| {
            if who.node.id == self.id {
                Caller::ThisNode
            } else {
                Caller::Device(who.device())
            }
        })
    }
}

#[derive(Deserialize)]
struct WhoIs {
    #[serde(rename = "Node")]
    node: CallingNode,
    #[serde(rename = "UserProfile")]
    profile: Option<Profile>,
}

impl WhoIs {
    fn device(self) -> Device {
        let named = |name: String| Some(name).filter(|name| !name.is_empty());
        let profile = self.profile.filter(|_| self.node.tags.is_empty());
        Device {
            id: self.node.id,
            name: named(self.node.name.trim_end_matches('.').to_string()),
            user_id: profile
                .as_ref()
                .map(|account| account.id.to_string())
                .unwrap_or_default(),
            login_name: profile.and_then(|account| named(account.login)),
            tags: self.node.tags,
        }
    }
}

#[derive(Deserialize)]
struct CallingNode {
    #[serde(rename = "StableID")]
    id: String,
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "User")]
    user: NonZeroU64,
    #[serde(rename = "Tags", default)]
    tags: Vec<String>,
    #[serde(rename = "Addresses")]
    addresses: Vec<String>,
    #[serde(rename = "Expired", default)]
    expired: bool,
}

#[derive(Deserialize)]
struct Profile {
    #[serde(rename = "ID")]
    id: NonZeroU64,
    #[serde(rename = "LoginName", default)]
    login: String,
}

impl Status {
    fn resolve(self, name: &str) -> io::Result<IpAddr> {
        let mut matches = self
            .peers
            .into_iter()
            .flat_map(HashMap::into_values)
            .filter_map(|value| serde_json::from_value::<Node>(value).ok())
            .filter(|peer| peer.names().any(|dns| dns.eq_ignore_ascii_case(name)));
        let peer = matches
            .next()
            .filter(|peer| {
                self.state == "Running"
                    && self.local.valid()
                    && peer.valid()
                    && peer.owner == self.local.owner
                    && matches.next().is_none()
            })
            .ok_or_else(|| io::Error::other("no unique MagicDNS peer owned by this user"))?;
        peer.addresses()
            .find(|ip| {
                self.local
                    .addresses()
                    .any(|local| local.is_ipv4() == ip.is_ipv4())
            })
            .ok_or_else(|| io::Error::other("no matching Tailscale address"))
    }
}

pub fn endpoint(authority: &str) -> io::Result<Endpoint> {
    let (name, port) = parse_authority(authority)?;
    Endpoint::remote(&format!("{name}:{port}"), move |timeout| {
        dial(&name, port, timeout)
    })
}

fn parse_authority(authority: &str) -> io::Result<(String, NonZeroU16)> {
    let (name, port) = authority
        .rsplit_once(':')
        .and_then(|(name, port)| {
            port.parse::<NonZeroU16>()
                .ok()
                .map(|port| (name.trim_end_matches('.').to_ascii_lowercase(), port))
        })
        .ok_or_else(|| io::Error::other("expected a MagicDNS name and port"))?;
    Ok((name, port))
}

pub fn connect(authority: &str, timeout: std::time::Duration) -> io::Result<TcpLink> {
    let (name, port) = parse_authority(authority)?;
    dial(&name, port, timeout)
}

fn dial(name: &str, port: NonZeroU16, timeout: std::time::Duration) -> io::Result<TcpLink> {
    let status: Status = get(Path::new(SOCKET), "status", timeout)?;
    let ip = status.resolve(name)?;
    let stream = TcpStream::connect_timeout(&SocketAddr::new(ip, port.get()), timeout)?;
    stream.set_nodelay(true)?;
    TcpLink::new(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_tailnet_device_keeps_the_names_tailscale_gives_and_invents_none() {
        let device =
            |who: serde_json::Value| serde_json::from_value::<WhoIs>(who).unwrap().device();
        assert_eq!(
            device(json!({
                "Node": {
                    "StableID": "phone", "Name": "phone.lab.ts.net.", "User": 42,
                    "Tags": ["tag:test"], "Addresses": ["100.70.1.2/32"],
                },
                "UserProfile": {"ID": 42, "LoginName": "me@example.com"},
            })),
            Device {
                id: "phone".into(),
                name: Some("phone.lab.ts.net".into()),
                tags: vec!["tag:test".into()],
                ..Device::default()
            }
        );
        assert_eq!(
            device(json!({
                "Node": {"StableID": "phone", "User": 42, "Addresses": []},
                "UserProfile": {"ID": 42, "LoginName": "me@example.com"},
            })),
            Device {
                id: "phone".into(),
                user_id: "42".into(),
                login_name: Some("me@example.com".into()),
                ..Device::default()
            }
        );
        assert_eq!(
            device(json!({
                "Node": {"StableID": "phone", "User": 42, "Addresses": []},
                "UserProfile": {"ID": 42},
            })),
            Device {
                id: "phone".into(),
                user_id: "42".into(),
                ..Device::default()
            }
        );
    }

    #[test]
    fn magicdns_requires_a_unique_owned_peer_on_the_tailnet() {
        let mut status = json!({
            "BackendState":"Running",
            "Self":{"ID":"local","UserID":42,"DNSName":"desk.lab.ts.net.","TailscaleIPs":["100.70.1.1"]},
            "Peer":{"a":{"ID":"peer","UserID":42,"DNSName":"lab.example.ts.net.","TailscaleIPs":["192.0.2.1","100.70.1.2"]}}
        });
        let resolve = |value: &serde_json::Value, name| {
            serde_json::from_value::<Status>(value.clone())
                .unwrap()
                .resolve(name)
        };
        for name in ["lab", "lab.example.ts.net"] {
            assert_eq!(
                resolve(&status, name).unwrap(),
                IpAddr::from([100, 70, 1, 2])
            );
        }
        assert!(resolve(&status, "foreign.lab").is_err());
        status["Peer"]["b"] = status["Peer"]["a"].clone();
        assert!(resolve(&status, "lab").is_err());
        status["Peer"]["b"] = json!(null);
        status["Peer"]["a"]["UserID"] = json!(17);
        assert!(resolve(&status, "lab").is_err());
        status["Peer"]["a"]["UserID"] = json!(42);
        status["Peer"]["a"]["Tags"] = json!(["tag:test"]);
        assert!(resolve(&status, "lab").is_err());
    }
}
