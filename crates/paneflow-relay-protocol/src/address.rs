use crate::identity::{hex, unhex};
use crate::{DECLARATION_PATH, Identity};
use std::fmt;
use std::net::IpAddr;
use std::str::FromStr;
use url::{Host, Url};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayAddress(Url);

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum InvalidAddress {
    #[error("a relay address looks like https://relay.example.com/")]
    Malformed,
    #[error("a relay address starts with https://, or with http:// on this machine only")]
    Plaintext,
}

impl RelayAddress {
    pub fn is_encrypted(&self) -> bool {
        self.0.scheme() == "https"
    }

    pub fn port(&self) -> u16 {
        self.0.port_or_known_default().unwrap_or(443)
    }

    pub fn ip(&self) -> Option<IpAddr> {
        match self.0.host()? {
            Host::Domain(_) => None,
            Host::Ipv4(address) => Some(address.into()),
            Host::Ipv6(address) => Some(address.into()),
        }
    }

    pub fn declaration(&self) -> String {
        format!("{}{DECLARATION_PATH}", self.0)
    }

    pub fn server_space(&self, server: &Identity) -> String {
        format!("{}{}", self.0, server_path(server))
    }

    pub fn pairing_space(&self, server: &Identity, access: &[u8; 32]) -> String {
        format!("{}{}{}/", self.0, server_path(server), hex(access))
    }

    pub fn parse_space(path: &str) -> Option<(Identity, Option<[u8; 32]>)> {
        let mut parts = path.strip_prefix("s/")?.strip_suffix('/')?.split('/');
        let server = Identity::new(unhex(parts.next()?)?);
        let access = match parts.next() {
            Some(access) => Some(unhex(access)?),
            None => None,
        };
        parts.next().is_none().then_some((server, access))
    }
}

fn server_path(server: &Identity) -> String {
    format!("s/{}/", server.hex())
}

impl FromStr for RelayAddress {
    type Err = InvalidAddress;

    fn from_str(text: &str) -> Result<Self, InvalidAddress> {
        let url = Url::parse(text).map_err(|_| InvalidAddress::Malformed)?;
        let is_local = match url.host().ok_or(InvalidAddress::Malformed)? {
            Host::Domain(name) => name == "localhost",
            Host::Ipv4(address) => address.is_loopback(),
            Host::Ipv6(address) => address.is_loopback(),
        };
        match url.scheme() {
            "https" => {}
            "http" if is_local => {}
            "http" => return Err(InvalidAddress::Plaintext),
            _ => return Err(InvalidAddress::Malformed),
        }
        let is_bare = url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none();
        is_bare
            .then_some(Self(url))
            .ok_or(InvalidAddress::Malformed)
    }
}

impl fmt::Display for RelayAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}
