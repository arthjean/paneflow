use super::obstacle::Obstacle;
use super::quic::{self, Entrance, Paths, Stream};
use super::registry;
use super::relay::{host, http};
use super::*;
use iroh::Endpoint;
use iroh::endpoint::Connection;
use paneflow_relay_protocol::{Identity, PairingSecret, REFUSED_PAIRING_GUEST, RelayAddress};
use paneflow_wire::client::{HttpResponse, Tunnel, Tunnelled, tunnel};
use paneflow_wire::transport::RemoteStream;
use std::path::PathBuf;
use std::sync::Mutex;

pub(crate) const DIAL_PATH: &str = "/api/pairing/dial";
pub(super) const DISCOVERY_PORT: u16 = 7842;
const LOOKS_AGAIN: Duration = Duration::from_secs(1);
const RELAY_SCHEME: &str = "relay://";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Route {
    pub(super) address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) discovery: Option<u16>,
}

impl Route {
    pub(super) fn by_default(address: String) -> Self {
        Self {
            address,
            discovery: Some(DISCOVERY_PORT),
        }
    }

    pub(super) fn relay(&self) -> io::Result<RelayAddress> {
        self.address
            .parse()
            .map_err(|_| io::ErrorKind::InvalidData.into())
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Credentials {
    pub(super) addresses: String,
    pub(super) pin: Hash,
    pub(super) name: String,
    pub(super) key: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) server: Option<Hash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) relay: Option<Route>,
}

impl Credentials {
    pub(super) fn device(&self) -> io::Result<rcgen::KeyPair> {
        rcgen::KeyPair::try_from(self.key.as_slice()).map_err(io::Error::other)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Unreached {
    Refused,
    Occupied,
    Offline,
    Expired,
    Relay(Obstacle),
    Silent,
}

impl From<Unreached> for io::Error {
    fn from(unreached: Unreached) -> Self {
        let (kind, message) = match unreached {
            Unreached::Relay(obstacle) => {
                return joining::told(
                    io::ErrorKind::NotConnected,
                    format!("Could not reach the relay. {}", obstacle.advice()),
                );
            }
            Unreached::Refused | Unreached::Expired => {
                (io::ErrorKind::PermissionDenied, joining::EXPIRED)
            }
            Unreached::Occupied => (io::ErrorKind::AlreadyExists, joining::OCCUPIED),
            Unreached::Offline | Unreached::Silent => {
                (io::ErrorKind::NotConnected, joining::NO_ANSWER)
            }
        };
        joining::told(kind, message)
    }
}

async fn look_at(http: &reqwest::Client, space: &str) -> Result<(), Unreached> {
    let answer = http
        .get(format!("{space}relay"))
        .send()
        .await
        .map_err(|error| Unreached::Relay(Obstacle::of(&error)))?;
    match answer.status().as_u16() {
        400 => Ok(()),
        404 => Err(Unreached::Offline),
        410 => Err(Unreached::Expired),
        _ => Err(Unreached::Relay(Obstacle::Other)),
    }
}

async fn until_gone(http: &reqwest::Client, space: &str) -> Unreached {
    loop {
        tokio::time::sleep(LOOKS_AGAIN).await;
        if let Err(gone @ (Unreached::Expired | Unreached::Offline)) = look_at(http, space).await {
            return gone;
        }
    }
}

pub(super) async fn reach(
    entrance: &Entrance<'_>,
    server: &Hash,
) -> Result<(Endpoint, Connection), Unreached> {
    let http = http(entrance.paths).map_err(|_| Unreached::Relay(Obstacle::Other))?;
    look_at(&http, entrance.space).await?;
    let target =
        quic::address(server, entrance.space).map_err(|_| Unreached::Relay(Obstacle::Other))?;
    let endpoint = entrance
        .bind()
        .await
        .map_err(|_| Unreached::Relay(Obstacle::Other))?;
    let outcome = tokio::time::timeout(STEP, async {
        tokio::select! {
            connected = endpoint.connect(target, entrance.protocol) => {
                connected.map_err(|_| Unreached::Silent)
            }
            reason = quic::denied(&endpoint) => Err(if reason == REFUSED_PAIRING_GUEST {
                Unreached::Occupied
            } else {
                Unreached::Refused
            }),
            gone = until_gone(&http, entrance.space) => Err(gone),
        }
    })
    .await
    .unwrap_or(Err(Unreached::Silent));
    match outcome {
        Ok(connection) => Ok((endpoint, connection)),
        Err(unreached) => {
            endpoint.close().await;
            if unreached == Unreached::Refused {
                look_at(&http, entrance.space).await?;
            }
            Err(unreached)
        }
    }
}

pub(super) struct Invitation {
    pub(super) addresses: String,
    pub(super) pin: Hash,
    pub(super) name: String,
    token: Token,
    relay: Option<(Hash, Route, PairingSecret)>,
}

impl Invitation {
    pub(super) fn read(link: &str) -> Option<Self> {
        let url = url::Url::parse(link).ok()?;
        if url.scheme() != "paneflow" || url.host_str() != Some("pair") {
            return None;
        }
        let mut fields = std::collections::BTreeMap::new();
        for (name, value) in url.query_pairs() {
            if fields.insert(name, value.into_owned()).is_some() {
                return None;
            }
        }
        let decode = |name| BASE64.decode(fields.get(name)?).ok();
        let pin: Hash = decode("k")?.try_into().ok()?;
        let relay = match (fields.get("r"), fields.get("s")) {
            (None, None) => None,
            (Some(address), Some(secret)) => {
                let server: Hash = decode("e")?.try_into().ok()?;
                let discovery = match fields.get("d") {
                    None => Some(DISCOVERY_PORT),
                    Some(port) => Some(port.parse().ok()?).filter(|port| *port != 0),
                };
                let route = Route {
                    address: address.parse::<RelayAddress>().ok()?.to_string(),
                    discovery,
                };
                if Sha256::digest(server)[..] != pin {
                    return None;
                }
                Some((server, route, PairingSecret::from_token(secret)?))
            }
            _ => return None,
        };
        Some(Self {
            addresses: fields.get("a")?.clone(),
            pin,
            name: fields.get("n").filter(|name| valid_name(name))?.clone(),
            token: decode("t")?.try_into().ok()?,
            relay,
        })
    }

    pub(super) fn open(
        &self,
        key: &rcgen::KeyPair,
        paths: &Paths,
    ) -> io::Result<Box<dyn PairStream>> {
        let direct = transport::connect(&self.addresses, self.pin, key, true, LIFETIME);
        let (server, route, secret) = match (direct, &self.relay) {
            (Ok(stream), _) => return Ok(Box::new(stream)),
            (Err(error), None) => return Err(error),
            (Err(_), Some(relay)) => relay,
        };
        let space = route
            .relay()?
            .pairing_space(&Identity::new(*server), &secret.access());
        let entrance = Entrance {
            seed: quic::seed(key)?,
            space: &space,
            token: Some(&secret.token()),
            discovery: route.discovery,
            protocol: quic::PAIR,
            paths,
            takes_calls: false,
        };
        let (endpoint, connection) = quic::runtime()?
            .block_on(reach(&entrance, server))
            .map_err(|unreached| match (unreached, route.relay()) {
                (Unreached::Relay(obstacle), Ok(relay)) => joining::told(
                    io::ErrorKind::NotConnected,
                    format!(
                        "Could not reach the relay {}. {}",
                        host(&relay),
                        obstacle.advice()
                    ),
                ),
                (unreached, _) => unreached.into(),
            })?;
        Ok(Box::new(Stream::open(connection, STEP)?.through(endpoint)))
    }
}

pub struct Device(pub(super) rcgen::KeyPair);

impl Device {
    pub fn generate() -> io::Result<Self> {
        rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519)
            .map(Self)
            .map_err(io::Error::other)
    }

    pub fn request(&self, link: &str, name: &str) -> io::Result<PairingRequest> {
        Ok(self.begin(link, name)?.request)
    }

    pub fn begin(&self, link: &str, name: &str) -> io::Result<Pending> {
        self.begin_through(link, name, &Paths::default())
    }

    pub(super) fn begin_through(
        &self,
        link: &str,
        name: &str,
        paths: &Paths,
    ) -> io::Result<Pending> {
        let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
        let invitation = Invitation::read(link)
            .filter(|_| valid_name(name))
            .ok_or_else(invalid)?;
        let key = self.0.public_key_raw().try_into().map_err(|_| invalid())?;
        let mut stream = invitation.open(&self.0, paths)?;
        let Invitation {
            addresses,
            pin,
            name: server_name,
            token,
            relay,
        } = invitation;
        let nonce = random()?;
        send(
            &mut stream,
            Message::Commit {
                token,
                key,
                name: name.into(),
                commitment: commitment(key, nonce),
            },
        )?;
        let server = match receive(&mut stream)? {
            Message::Challenge(server) => server,
            Message::Conflict => {
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, "conflict"));
            }
            _ => return Err(io::ErrorKind::PermissionDenied.into()),
        };
        send(
            &mut stream,
            Message::Reveal {
                nonce,
                challenge: server,
            },
        )?;
        if !matches!(receive(&mut stream)?, Message::Pending) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let (full_key, relay) = relay.map(|(key, route, _)| (key, route)).unzip();
        Ok(Pending {
            stream,
            credentials: Credentials {
                addresses,
                pin,
                name: server_name,
                key: self.0.serialize_der(),
                server: full_key,
                relay,
            },
            request: PairingRequest {
                device_id: device_id(key),
                name: name.into(),
                code: code(pin, key, nonce, server, token),
                requested_at: paneflow_api::time::now(),
            },
        })
    }
}

pub struct Pending {
    pub request: PairingRequest,
    stream: Box<dyn PairStream>,
    credentials: Credentials,
}

impl Pending {
    pub fn wait(mut self, home: &Path) -> io::Result<Entry> {
        self.stream.allow(LIFETIME + STEP * 3);
        let refused = |reason: &str| Err(joining::told(io::ErrorKind::PermissionDenied, reason));
        match receive(&mut self.stream) {
            Ok(Message::Confirmed) => {}
            Ok(Message::Expired) => return refused(joining::EXPIRED),
            Ok(_) => return refused("The other computer declined this request."),
            Err(_) => {
                return Err(joining::told(
                    io::ErrorKind::ConnectionAborted,
                    "The connection to the other computer was lost before it answered.",
                ));
            }
        }
        let entry = Entry {
            home: home.into(),
            credentials: self.credentials,
        };
        registry::save(home, &entry.fingerprint(), &entry.credentials)?;
        Ok(entry)
    }
}

pub struct Entry {
    pub(super) home: PathBuf,
    pub(super) credentials: Credentials,
}

impl Entry {
    pub fn name(&self) -> &str {
        &self.credentials.name
    }

    pub fn label(&self) -> String {
        label_from_name(self.name())
    }

    pub fn fingerprint(&self) -> String {
        BASE64.encode(self.credentials.pin)
    }

    pub fn load(home: &Path, fingerprint: &str) -> io::Result<Self> {
        let pin: Hash = BASE64
            .decode(fingerprint)
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or(io::ErrorKind::InvalidInput)?;
        let credentials: Credentials = registry::load(home, &BASE64.encode(pin))?;
        if credentials.pin != pin {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self {
            home: home.into(),
            credentials,
        })
    }

    pub fn register(
        &self,
        local: &paneflow_wire::link::Link,
        label: &str,
    ) -> Result<serde_json::Value, paneflow_wire::link::LinkError> {
        if local.endpoint().local_path().is_none() {
            return Err(paneflow_wire::link::LinkError::of_response(
                &serde_json::json!({
                    "code": "refused",
                    "message": "Register paired servers on the local server."
                }),
            ));
        }
        local.call(
            "hosts.put",
            serde_json::json!({"host":{
                "id":format!("{PAIRED_PREFIX}{}", self.fingerprint()),
                "label":label,
                "endpoints":self.addresses(),
            }}),
            Duration::from_secs(30),
        )
    }

    pub(crate) fn addresses(&self) -> Vec<String> {
        if self.credentials.addresses.is_empty() {
            return self.relay_address().into_iter().collect();
        }
        self.credentials
            .addresses
            .split(',')
            .map(|addr| format!("wss://{addr}"))
            .collect()
    }

    pub(crate) fn relay_address(&self) -> Option<String> {
        self.credentials.server?;
        let relay = self.credentials.relay.as_ref()?.relay().ok()?;
        Some(format!("{RELAY_SCHEME}{}", host(&relay)))
    }

    pub fn endpoint(&self) -> io::Result<paneflow_wire::Endpoint> {
        match self.relay_address() {
            Some(address) if self.credentials.addresses.is_empty() => self.endpoint_for(&address),
            _ => self.endpoint_for(&self.credentials.addresses),
        }
    }

    pub(crate) fn endpoint_for(&self, address: &str) -> io::Result<paneflow_wire::Endpoint> {
        let fingerprint = self.fingerprint();
        if let Some(relay) = address.strip_prefix(RELAY_SCHEME) {
            let destination = format!("{RELAY_SCHEME}{fingerprint}@{relay}");
            let local = paneflow_home::host_endpoint_path(&self.home);
            let path = format!("{DIAL_PATH}?server={fingerprint}");
            return paneflow_wire::Endpoint::remote_at(&destination, "pair.invalid", move |wait| {
                Relayed::open(&local, &path, wait)
            });
        }
        let addresses = address.trim_start_matches("wss://").to_owned();
        let pin = self.credentials.pin;
        let key = self.credentials.device()?;
        let destination = format!("wss://{fingerprint}@{addresses}");
        let home = self.home.clone();
        let known = Mutex::new(self.credentials.clone());
        paneflow_wire::Endpoint::remote_at(&destination, "pair.invalid", move |timeout| {
            let (channel, server) = transport::api(&addresses, pin, &key, timeout)?;
            let mut known = known.lock().unwrap_or_else(PoisonError::into_inner);
            learn(&home, &mut known, server);
            Ok(channel)
        })
    }
}

pub(super) struct Presented {
    pub(super) key: Hash,
    pub(super) relay: Option<String>,
}

fn learn(home: &Path, known: &mut Credentials, server: Presented) {
    let relay = known.relay.as_ref().map(|route| &route.address);
    if known.server == Some(server.key) && relay == server.relay.as_ref() {
        return;
    }
    let keeps_its_relay = relay == server.relay.as_ref();
    known.server = Some(server.key);
    if !keeps_its_relay {
        known.relay = server.relay.map(Route::by_default);
    }
    let name = BASE64.encode(known.pin);
    let is_the_same_pairing = registry::load::<Credentials>(home, &name)
        .is_ok_and(|saved| saved.pin == known.pin && saved.key == known.key);
    if is_the_same_pairing && registry::save(home, &name, known).is_err() {
        log::warn!("paneflow-host: pairing: could not save what a paired server presented");
    }
}

enum Relayed {
    Open(Tunnel),
    Refused(Mutex<Vec<u8>>),
}

impl Relayed {
    fn open(local: &Path, path: &str, timeout: Duration) -> io::Result<Self> {
        match tunnel(local, path, timeout)? {
            Tunnelled::Open(tunnel) => Ok(Self::Open(tunnel)),
            Tunnelled::Refused(answer) if answer.refuses_an_unpaired_device() => {
                Ok(Self::Refused(Mutex::new(written(&answer))))
            }
            Tunnelled::Refused(answer) => {
                let message = answer
                    .json()
                    .and_then(|body| Some(body["error"]["message"].as_str()?.to_owned()))
                    .unwrap_or_else(|| "The local server could not reach the relay.".into());
                Err(io::Error::new(io::ErrorKind::NotConnected, message))
            }
        }
    }
}

fn written(answer: &HttpResponse) -> Vec<u8> {
    let head = format!(
        "HTTP/1.1 {} Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        answer.status,
        answer.body.len()
    );
    [head.as_bytes(), &answer.body].concat()
}

impl RemoteStream for Relayed {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        match self {
            Self::Open(tunnel) => tunnel.recv(buffer, timeout),
            Self::Refused(answer) => {
                let mut left = answer.lock().unwrap_or_else(PoisonError::into_inner);
                let count = left.len().min(buffer.len());
                for (slot, byte) in buffer.iter_mut().zip(left.drain(..count)) {
                    *slot = byte;
                }
                Ok(count)
            }
        }
    }

    fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()> {
        self.send_while(payload, timeout, &|| None)
    }

    fn send_while(
        &self,
        payload: &[u8],
        timeout: Duration,
        waits_longer: &dyn Fn() -> Option<Duration>,
    ) -> io::Result<()> {
        match self {
            Self::Open(tunnel) => tunnel.send_while(payload, timeout, waits_longer),
            Self::Refused(_) => Ok(()),
        }
    }

    fn break_off(&self) {
        if let Self::Open(tunnel) = self {
            tunnel.break_off();
        }
    }
}
