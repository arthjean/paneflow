use paneflow_home::NoStateHome;
use paneflow_relay_protocol::RelayAddress;
use serde::Deserialize;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

const CONFIG_ENV: &str = "PANEFLOW_RELAY_CONFIG";
const SYSTEM_PATH: &str = "/etc/paneflow-relay/relay.toml";
const DISCOVERY_PORT: u16 = iroh_relay::defaults::DEFAULT_RELAY_QUIC_PORT;
const BYTES_PER_SECOND: u32 = 4_000_000;
const LEAST_BYTES_PER_SECOND: u32 = 16 * 1024;
const MAX_CONFIG_BYTES: u64 = 64 * 1024;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    address: String,
    certificate: Option<PathBuf>,
    private_key: Option<PathBuf>,
    servers: Option<PathBuf>,
    listen: Option<Vec<SocketAddr>>,
    discovery: Option<Vec<SocketAddr>>,
    bytes_per_second: Option<u32>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Places {
    Every(u16),
    Listed(Vec<SocketAddr>),
}

#[derive(Debug)]
pub struct Config {
    pub(crate) address: RelayAddress,
    pub(crate) tls: Option<(PathBuf, PathBuf)>,
    pub(crate) servers: PathBuf,
    pub(crate) listen: Places,
    pub(crate) discovery: Places,
    pub(crate) bytes_per_second: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum InvalidConfig {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Toml(#[from] toml::de::Error),
    #[error("address: {0}")]
    Address(#[from] paneflow_relay_protocol::InvalidAddress),
    #[error("certificate and private_key: an https:// address needs both files")]
    NoCertificate,
    #[error("listen: an http:// address is served on this machine only, on a loopback address")]
    Exposed,
    #[error("listen: at least one address is needed")]
    Nowhere,
    #[error("bytes_per_second: the lowest accepted value is {LEAST_BYTES_PER_SECOND}")]
    TooSlow,
}

pub fn default_path() -> Result<PathBuf, NoStateHome> {
    let system = Path::new(SYSTEM_PATH);
    match std::env::var_os(CONFIG_ENV) {
        Some(path) => Ok(path.into()),
        None if cfg!(unix) && system.exists() => Ok(system.into()),
        None => match paneflow_home::refused_home() {
            Some(refused) => Err(NoStateHome::Refused(refused)),
            None => Ok(paneflow_home::state_home()?.join("relay/relay.toml")),
        },
    }
}

impl Config {
    pub fn read(path: &Path) -> Result<Self, InvalidConfig> {
        let text = paneflow_home::read_regular_string_capped(path, MAX_CONFIG_BYTES)?;
        Self::parse(&text, path.parent().unwrap_or(Path::new("")))
    }

    pub fn servers(&self) -> &Path {
        &self.servers
    }

    fn parse(text: &str, folder: &Path) -> Result<Self, InvalidConfig> {
        let file: File = toml::from_str(text)?;
        let address: RelayAddress = file.address.parse()?;
        let bytes_per_second = file.bytes_per_second.unwrap_or(BYTES_PER_SECOND);
        if bytes_per_second < LEAST_BYTES_PER_SECOND {
            return Err(InvalidConfig::TooSlow);
        }
        if file.listen.as_ref().is_some_and(Vec::is_empty) {
            return Err(InvalidConfig::Nowhere);
        }
        let (tls, listen, discovery) = if address.is_encrypted() {
            let tls = file
                .certificate
                .zip(file.private_key)
                .map(|(chain, key)| (folder.join(chain), folder.join(key)))
                .ok_or(InvalidConfig::NoCertificate)?;
            let listen = file.listen.map(Places::Listed);
            let discovery = file.discovery.map(Places::Listed);
            (
                Some(tls),
                listen.unwrap_or(Places::Every(address.port())),
                discovery.unwrap_or(Places::Every(DISCOVERY_PORT)),
            )
        } else {
            let listen = file.listen.unwrap_or_else(|| {
                let host = address.ip().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
                vec![SocketAddr::new(host, address.port())]
            });
            if listen.iter().any(|place| !place.ip().is_loopback()) {
                return Err(InvalidConfig::Exposed);
            }
            (None, Places::Listed(listen), Places::Listed(Vec::new()))
        };
        Ok(Self {
            address,
            tls,
            servers: folder.join(file.servers.unwrap_or_else(|| "servers".into())),
            listen,
            discovery,
            bytes_per_second,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Config, InvalidConfig> {
        Config::parse(text, Path::new("relay"))
    }

    const HTTPS: &str = "address = 'https://relay.example.com:8443/'
certificate = 'chain.crt'
private_key = 'tls.key'
";

    #[test]
    fn a_short_file_is_enough_and_its_paths_start_beside_it() {
        let config = parse(HTTPS).unwrap();
        assert_eq!(config.listen, Places::Every(8443));
        assert_eq!(config.discovery, Places::Every(7842));
        assert_eq!(config.servers, Path::new("relay").join("servers"));
        assert_eq!(config.tls.unwrap().0, Path::new("relay").join("chain.crt"));
    }

    #[test]
    fn a_relay_without_encryption_never_leaves_the_machine() {
        let config = parse("address = 'http://127.0.0.1:8080/'").unwrap();
        assert_eq!(
            config.listen,
            Places::Listed(vec!["127.0.0.1:8080".parse().unwrap()])
        );
        assert_eq!(config.discovery, Places::Listed(Vec::new()));
        assert!(matches!(
            parse("address = 'http://127.0.0.1:8080/'\nlisten = ['0.0.0.0:8080']"),
            Err(InvalidConfig::Exposed)
        ));
        assert!(matches!(
            parse("address = 'http://relay.example.com/'"),
            Err(InvalidConfig::Address(_))
        ));
        assert!(matches!(
            parse("address = 'https://relay.example.com/'"),
            Err(InvalidConfig::NoCertificate)
        ));
    }

    #[test]
    fn a_mistake_is_refused_rather_than_ignored() {
        for (added, expected) in [
            ("bytes_per_seconds = 5", "bytes_per_seconds"),
            ("bytes_per_second = 5", "bytes_per_second"),
            ("listen = []", "listen"),
            ("listen = ['443']", "listen"),
        ] {
            let error = parse(&format!("{HTTPS}{added}")).unwrap_err().to_string();
            assert!(error.contains(expected), "{added}: {error}");
        }
    }
}
