mod client;
mod clock;
mod confidential;
mod front;
mod joining;
mod obstacle;
mod quic;
mod registry;
mod relay;
mod tls;
mod transport;
mod tunnels;

pub(crate) use client::DIAL_PATH;
pub use client::{Device, Entry, Pending};
pub use confidential::{ConfidentialLogger, log_through};
pub use joining::{Joined, ask, invited_by, name_for_the_relay, spaced};
pub(crate) use tunnels::{Tunnels, stopping};

use crate::server::network::Network;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use clock::Deadline;
use front::Front;
use paneflow_api::methods::host::{
    PairedDevices, PairingOpenResult, PairingRequest, PairingState, PairingStatus, RelayState,
    RelayStatus,
};
use paneflow_api::methods::hosts::{PAIRED_PREFIX, label_from_name};
use paneflow_relay_protocol::{Identity, InvalidAddress, PairingSecret, RelayAddress};
use paneflow_wire::{ApiError, ErrorCode};
use quic::Paths;
use registry::Registry;
use relay::Relay;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use subtle::ConstantTimeEq;

const LIFETIME: Duration = Duration::from_secs(300);
const STEP: Duration = Duration::from_secs(10);
const OPENING: Duration = Duration::from_secs(25);
const LOOK_AT_THE_CLOCK: Duration = Duration::from_secs(1);
const ABANDONED_AFTER: Duration = Duration::from_secs(15);
const HOST_NAME_BYTES: usize = 64;
const LONGEST_MESSAGE: usize = 2048;
const NO_RELAY: &str = "Set a relay first, so that other devices can reach this computer. Paneflow does not provide one: enter the address of a relay you host in Settings, Devices, or with paneflow pair relay ADDRESS. To pair on your own network only, set server.pairing.listen in paneflow.json.";
type Hash = [u8; 32];
type Token = [u8; 16];

fn commitment(key: Hash, nonce: Hash) -> Hash {
    Sha256::new()
        .chain_update(b"paneflow-pair-commit")
        .chain_update(key)
        .chain_update(nonce)
        .finalize()
        .into()
}

fn code(pin: Hash, key: Hash, device: Hash, server: Hash, token: Token) -> String {
    let digest = Sha256::new()
        .chain_update(b"paneflow-pair-code")
        .chain_update(pin)
        .chain_update(key)
        .chain_update(device)
        .chain_update(server)
        .chain_update(token)
        .finalize();
    let mut first = [0; 8];
    first.copy_from_slice(&digest[..8]);
    format!("{:06}", u64::from_le_bytes(first) % 1_000_000)
}

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut value = [0; N];
    getrandom::fill(&mut value).map_err(|_| io::Error::other("Randomness unavailable"))?;
    Ok(value)
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
}

struct Window {
    token: Token,
    expires: Deadline,
    until: String,
    guest: Option<Guest>,
    refused: Vec<Hash>,
}

struct Guest {
    key: Hash,
    waiting: Option<(PairingRequest, std::sync::mpsc::Sender<()>)>,
}

impl Guest {
    fn request(&self) -> Option<&PairingRequest> {
        self.waiting.as_ref().map(|(request, _)| request)
    }
}

impl Window {
    fn is_open(&self) -> bool {
        !self.expires.is_past()
    }

    fn hosts(&self, token: Token, key: Hash) -> bool {
        self.token == token && self.guest.as_ref().is_some_and(|guest| guest.key == key)
    }

    fn request(&self) -> Option<&PairingRequest> {
        self.guest.as_ref().and_then(Guest::request)
    }
}

#[derive(Default)]
pub(crate) struct Service {
    listener: Mutex<Option<Listener>>,
    problem: Mutex<Option<String>>,
    network: Arc<Network>,
}

#[derive(Default, PartialEq, Eq)]
struct Configured {
    listen: Vec<String>,
    relay: Option<String>,
}

impl Configured {
    fn read(home: &Path) -> Self {
        let config =
            paneflow_config::loader::read_config_string(&paneflow_home::config_path_in(home))
                .ok()
                .flatten()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                .unwrap_or_default();
        let pairing = &config["server"]["pairing"];
        Self {
            listen: serde_json::from_value(pairing["listen"].clone()).unwrap_or_default(),
            relay: pairing["relay"]
                .as_str()
                .filter(|address| !address.is_empty())
                .map(str::to_owned),
        }
    }
}

fn wrong_address(error: &InvalidAddress) -> &'static str {
    match error {
        InvalidAddress::Malformed => {
            "This is not a relay address. It looks like https://relay.example.com/."
        }
        InvalidAddress::Plaintext => {
            "A relay address must start with https://. Plain http:// is accepted only for a relay on this computer."
        }
    }
}

fn save_relay(home: &Path, address: Option<&RelayAddress>) -> Result<(), ApiError> {
    use serde_json::{Map, Value};
    let unsaved = |reason: String| {
        ApiError::new(
            ErrorCode::Conflict,
            format!("Could not save the relay in paneflow.json: {reason}."),
        )
    };
    let not_an_object = |name: &str| unsaved(format!("{name} is not an object"));
    let path = paneflow_home::config_path_in(home);
    let _guard = paneflow_config::loader::lock_config_write(&path)
        .map_err(|error| unsaved(error.to_string()))?;
    let text = paneflow_config::loader::read_config_string(&path)
        .map_err(|error| unsaved(error.to_string()))?;
    let mut config: Value = serde_json::from_str(text.as_deref().unwrap_or("{}"))
        .map_err(|error| unsaved(format!("it is not valid JSON ({error})")))?;
    let saved = config
        .pointer("/server/pairing/relay")
        .and_then(Value::as_str);
    let is_saved = match (saved, address) {
        (Some(saved), Some(address)) => saved.parse().ok().as_ref() == Some(address),
        (saved, address) => saved.is_none() && address.is_none(),
    };
    if is_saved {
        return Ok(());
    }
    let root = config
        .as_object_mut()
        .ok_or_else(|| not_an_object("the file"))?;
    let empty = || Value::Object(Map::new());
    let server = root
        .entry("server")
        .or_insert_with(empty)
        .as_object_mut()
        .ok_or_else(|| not_an_object("server"))?;
    let pairing = server
        .entry("pairing")
        .or_insert_with(empty)
        .as_object_mut()
        .ok_or_else(|| not_an_object("server.pairing"))?;
    match address {
        Some(address) => {
            pairing.insert("relay".into(), address.to_string().into());
        }
        None => {
            pairing.shift_remove("relay");
        }
    }
    if pairing.is_empty() {
        server.shift_remove("pairing");
    }
    if server.is_empty() {
        root.shift_remove("server");
    }
    let is_read_only =
        std::fs::metadata(&path).is_ok_and(|metadata| metadata.permissions().readonly());
    if is_read_only {
        return Err(unsaved("the file is read-only".into()));
    }
    let text = serde_json::to_string_pretty(&config).map_err(|error| unsaved(error.to_string()))?;
    paneflow_home::write_atomically(&path, text.as_bytes())
        .map_err(|error| unsaved(error.to_string()))
}

struct Listener {
    front: Arc<Front>,
    configured: Configured,
    listening: Vec<paneflow_api::methods::server::ListenerStatus>,
    stop: std::sync::mpsc::Sender<()>,
    accept: Option<std::thread::JoinHandle<()>>,
    addresses: String,
    server: Hash,
    relay: Option<Relay>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.front.close();
        let _ = self.stop.send(());
        if let Some(thread) = self.accept.take() {
            let _ = thread.join();
        }
    }
}

impl Listener {
    fn follow_registry(&self) -> Settling {
        self.front.follow_registry();
        self.settling()
    }

    fn settling(&self) -> Settling {
        self.relay
            .as_ref()
            .map(|relay| (relay.waiter(), relay.round()))
    }
}

type Settling = Option<(relay::Waiter, u64)>;

fn settle(settling: Settling, patience: Duration) -> Option<io::Result<relay::Seen>> {
    settling.map(|(waiter, round)| waiter.wait(round, patience))
}

pub fn this_computer() -> String {
    let name = paneflow_terminal_ghostty::osc7::local_hostname().unwrap_or_default();
    let cut = name.floor_char_boundary(HOST_NAME_BYTES.min(name.len()));
    let name = name.get(..cut).unwrap_or_default();
    if valid_name(name) { name } else { "Paneflow" }.to_owned()
}

fn server_name(asked: Option<&str>) -> Result<String, ApiError> {
    if let Some(name) = asked {
        return valid_name(name)
            .then(|| name.to_owned())
            .ok_or_else(|| ApiError::new(ErrorCode::BadRequest, "Invalid server name."));
    }
    Ok(this_computer())
}

pub(crate) fn may_use(network: &Network) -> Result<(), ApiError> {
    network.allowed().map_err(|_| {
        ApiError::new(
            ErrorCode::NotSupported,
            "A server started with --elevated cannot pair, because it listens only on its named pipe. Start it without administrator rights to pair.",
        )
    })
}

impl Service {
    pub(crate) fn on(network: Arc<Network>) -> Self {
        Self {
            network,
            ..Self::default()
        }
    }

    fn listener(&self) -> std::sync::MutexGuard<'_, Option<Listener>> {
        self.listener.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn problem(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.problem.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn configure(
        &self,
        home: &Path,
        target: Option<registry::Target>,
    ) -> Result<(), ApiError> {
        let paths = Paths {
            network: Arc::clone(&self.network),
            ..Paths::default()
        };
        self.configure_through(home, target, paths)
    }

    fn configure_through(
        &self,
        home: &Path,
        target: Option<registry::Target>,
        paths: Paths,
    ) -> Result<(), ApiError> {
        may_use(&self.network)?;
        let mut slot = self.listener();
        let configured = Configured::read(home);
        if slot
            .as_ref()
            .is_some_and(|listener| listener.configured != configured)
        {
            *slot = None;
        }
        *self.problem() = None;
        if configured == Configured::default() {
            return Err(ApiError::new(ErrorCode::NotSupported, NO_RELAY));
        }
        if slot.is_none() {
            match Listener::start(&self.network, configured, home, target, paths) {
                Ok(listener) => *slot = Some(listener),
                Err(error) => {
                    *self.problem() = Some(error.message.clone());
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    pub(crate) fn set_relay(
        &self,
        home: &Path,
        address: Option<&str>,
        target: Option<registry::Target>,
    ) -> Result<PairingStatus, ApiError> {
        may_use(&self.network)?;
        let address = address
            .map(|address| address.trim().parse::<RelayAddress>())
            .transpose()
            .map_err(|error| ApiError::new(ErrorCode::BadRequest, wrong_address(&error)))?;
        save_relay(home, address.as_ref())?;
        if let Err(error) = self.configure(home, target)
            && error.code != ErrorCode::NotSupported
        {
            return Err(error);
        }
        let settling = self.listener().as_ref().and_then(|listener| {
            listener.relay.as_ref()?;
            listener.front.wanted.send_modify(|wanted| {
                wanted.round += 1;
                wanted.checked_in = Some(wanted.round);
            });
            listener.settling()
        });
        let _ = settle(settling, OPENING);
        Ok(self.status(home))
    }

    pub(crate) fn open(
        &self,
        home: &Path,
        name: Option<&str>,
        target: Option<registry::Target>,
    ) -> Result<PairingOpenResult, ApiError> {
        self.configure(home, target)?;
        let link = self.invite(name, OPENING)?;
        Ok(PairingOpenResult {
            link,
            pairing: self.status(home),
        })
    }

    fn invite(&self, name: Option<&str>, patience: Duration) -> Result<String, ApiError> {
        let name = server_name(name)?;
        let unlucky = |_| ApiError::new(ErrorCode::Internal, "Could not issue pairing link.");
        let token: Token = random().map_err(unlucky)?;
        let secret = PairingSecret::generate().map_err(unlucky)?;
        let (front, addresses, server, relay, settling) = {
            let slot = self.listener();
            let listener = slot.as_ref().ok_or_else(missing)?;
            let expires = listener.front.clock.after(LIFETIME);
            *listener.front.window() = Some(Window {
                token,
                expires: expires.clone(),
                until: paneflow_api::time::rfc3339(
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |now| (now + LIFETIME).as_secs()),
                ),
                guest: None,
                refused: Vec::new(),
            });
            if listener.relay.is_some() {
                listener.front.wanted.send_modify(|wanted| {
                    wanted.round += 1;
                    wanted.invite = Some(relay::Invite {
                        token,
                        secret: secret.clone(),
                        expires,
                    });
                });
            }
            (
                Arc::clone(&listener.front),
                listener.addresses.clone(),
                listener.server,
                listener.relay.as_ref().map(|relay| relay.address.clone()),
                listener.settling(),
            )
        };
        let name: String = url::form_urlencoded::byte_serialize(name.as_bytes()).collect();
        let mut link = format!(
            "paneflow://pair?a={addresses}&k={}&n={name}&t={}",
            BASE64.encode(front.pin),
            BASE64.encode(token)
        );
        let problem = match (relay, settle(settling, patience)) {
            (Some(address), Some(Ok(seen))) if seen.joined => {
                let address: String =
                    url::form_urlencoded::byte_serialize(address.to_string().as_bytes()).collect();
                link.push_str(&format!(
                    "&e={}&r={address}&s={}",
                    BASE64.encode(server),
                    secret.token()
                ));
                if seen.discovery != Some(client::DISCOVERY_PORT) {
                    link.push_str(&format!("&d={}", seen.discovery.unwrap_or(0)));
                }
                return Ok(link);
            }
            (Some(_), Some(Ok(seen))) => ApiError::new(
                ErrorCode::Conflict,
                seen.problem
                    .unwrap_or_else(|| "Another pairing link was opened.".into()),
            ),
            (Some(_), _) => ApiError::new(ErrorCode::Timeout, "The relay did not answer in time."),
            (None, _) => return Ok(link),
        };
        if !addresses.is_empty() {
            return Ok(link);
        }
        let mut window = front.window();
        if window.as_ref().is_some_and(|window| window.token == token) {
            *window = None;
        }
        drop(window);
        front.withdraw(&token);
        Err(problem)
    }

    pub(crate) fn listeners(&self) -> Vec<paneflow_api::methods::server::ListenerStatus> {
        self.listener()
            .as_ref()
            .map(|listener| listener.listening.clone())
            .unwrap_or_default()
    }

    pub(crate) fn stop(&self) {
        self.listener().take();
    }

    pub(crate) fn remove(&self, home: &Path, id: &str) -> Result<(), ApiError> {
        match self.listener().as_ref() {
            None => Registry::remove_offline(home, id),
            Some(listener) => {
                listener.front.registry().remove(id)?;
                listener.follow_registry();
                Ok(())
            }
        }
    }

    pub(crate) fn decide(&self, id: &str, confirms: bool) -> Result<(), ApiError> {
        let (answer, settling) = {
            let slot = self.listener();
            let listener = slot.as_ref().ok_or_else(missing)?;
            let mut window = listener.front.window();
            let request = window
                .as_ref()
                .filter(|window| window.is_open())
                .and_then(Window::request)
                .filter(|request| request.device_id == id)
                .ok_or_else(missing)?;
            if !confirms {
                if let Some(window) = window.as_mut()
                    && let Some(guest) = window.guest.take()
                {
                    window.refused.push(guest.key);
                }
                return Ok(());
            }
            listener.front.registry().add(request)?;
            let guest = window.take().and_then(|window| window.guest);
            drop(window);
            (
                guest.and_then(|guest| guest.waiting),
                listener.follow_registry(),
            )
        };
        let _ = settle(settling, STEP);
        if let Some((_, answer)) = answer {
            let _ = answer.send(());
        }
        Ok(())
    }

    pub(crate) fn close(&self) {
        if let Some(listener) = self.listener().as_ref()
            && let Some(window) = listener.front.window().take()
            && window.guest.is_none()
        {
            listener.front.withdraw(&window.token);
        }
    }

    pub(crate) fn devices(home: &Path) -> Result<PairedDevices, ApiError> {
        Ok(PairedDevices {
            devices: Registry::devices(home)?,
        })
    }

    pub(crate) fn status(&self, home: &Path) -> PairingStatus {
        let slot = self.listener();
        let Some(listener) = slot.as_ref() else {
            let (devices, unread) = match Registry::offline(home) {
                Ok(devices) => (devices, None),
                Err(error) => (Vec::new(), Some(error.message)),
            };
            let problem = self.problem().clone();
            let configured = Configured::read(home);
            let relay = configured.relay.map(|address| RelayStatus {
                error: match address.parse::<RelayAddress>() {
                    Err(error) => Some(wrong_address(&error).to_owned()),
                    Ok(_) => problem.clone(),
                },
                address,
                ..RelayStatus::default()
            });
            return PairingStatus {
                accepts_direct: !configured.listen.is_empty(),
                relay: relay.map(|relay| RelayStatus {
                    state: if relay.error.is_some() {
                        RelayState::Failed
                    } else {
                        RelayState::Idle
                    },
                    ..relay
                }),
                state: if problem.is_some() && !devices.is_empty() {
                    PairingState::Starting
                } else {
                    PairingState::Off
                },
                error: problem.or(unread),
                devices,
                ..PairingStatus::default()
            };
        };
        let (open_until, request) = listener
            .front
            .window()
            .as_ref()
            .filter(|window| window.is_open())
            .map(|window| (window.until.clone(), window.request().cloned()))
            .unzip();
        let devices = listener.front.registry().paired();
        let relay = listener.relay.as_ref().map(Relay::seen).unwrap_or_default();
        PairingStatus {
            accepts_direct: !listener.configured.listen.is_empty(),
            relay: listener.relay.as_ref().map(|route| RelayStatus {
                address: route.address.to_string(),
                state: route.state(),
                error: relay.problem.clone(),
                server_id: Some(Identity::new(listener.server).to_string()),
            }),
            state: if devices.is_empty() && open_until.is_none() {
                PairingState::Off
            } else if relay.joined || !listener.addresses.is_empty() {
                PairingState::On
            } else {
                PairingState::Starting
            },
            error: relay.problem,
            open_until,
            request: request.flatten(),
            devices,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
enum Message {
    Commit {
        token: Token,
        key: Hash,
        name: String,
        commitment: Hash,
    },
    Challenge(Hash),
    Reveal {
        nonce: Hash,
        challenge: Hash,
    },
    Pending,
    Confirmed,
    Conflict,
    Refused,
    Expired,
}

fn receive(stream: &mut (impl Read + ?Sized)) -> io::Result<Message> {
    let mut size = [0; 2];
    stream.read_exact(&mut size)?;
    let mut frame = [0; LONGEST_MESSAGE];
    let body = frame
        .get_mut(..usize::from(u16::from_be_bytes(size)))
        .ok_or(io::ErrorKind::InvalidData)?;
    stream.read_exact(body)?;
    Ok(serde_json::from_slice(body)?)
}

fn framed(message: &Message) -> io::Result<Vec<u8>> {
    let bytes = serde_json::to_vec(message)?;
    let len = u16::try_from(bytes.len()).map_err(io::Error::other)?;
    Ok([&len.to_be_bytes()[..], &bytes].concat())
}

fn send(stream: &mut (impl Write + ?Sized), message: Message) -> io::Result<()> {
    stream.write_all(&framed(&message)?)?;
    stream.flush()
}

trait PairStream: Read + Write + Send {
    fn allow(&mut self, wait: Duration);

    fn is_gone(&mut self) -> bool;
}

fn objection(window: Option<&Window>, first: &Message, peer: Option<Hash>) -> Option<Message> {
    match (first, window) {
        (
            Message::Commit {
                token, key, name, ..
            },
            Some(window),
        ) if window.is_open()
            && peer == Some(*key)
            && bool::from(token.ct_eq(&window.token))
            && valid_name(name) =>
        {
            if window.refused.contains(key) {
                Some(Message::Refused)
            } else {
                window.guest.is_some().then_some(Message::Conflict)
            }
        }
        _ => Some(Message::Refused),
    }
}

fn exchange(
    front: &Front,
    stream: &mut dyn PairStream,
    token: Token,
    key: Hash,
    name: String,
    claimed: Hash,
) -> io::Result<()> {
    let server = random()?;
    send(stream, Message::Challenge(server))?;
    let Message::Reveal { nonce, challenge } = receive(stream)? else {
        return send(stream, Message::Refused);
    };
    if challenge != server || commitment(key, nonce) != claimed {
        return send(stream, Message::Refused);
    }
    let (answer, decision) = std::sync::mpsc::channel();
    let request = PairingRequest {
        device_id: device_id(key),
        name,
        code: code(front.pin, key, nonce, server, token),
        requested_at: paneflow_api::time::now(),
    };
    let admitted = front
        .window()
        .as_mut()
        .filter(|window| window.is_open() && window.hosts(token, key))
        .and_then(|window| {
            window.guest.as_mut()?.waiting = Some((request, answer));
            Some(window.expires.clone())
        });
    let Some(expires) = admitted else {
        return send(stream, Message::Refused);
    };
    send(stream, Message::Pending)?;
    let mut forgotten_at: Option<Deadline> = None;
    let answer = loop {
        match decision.recv_timeout(expires.left().min(LOOK_AT_THE_CLOCK)) {
            Err(RecvTimeoutError::Timeout) if !expires.is_past() => {}
            answer => break answer,
        }
        if forgotten_at.is_none() && stream.is_gone() {
            forgotten_at = Some(front.clock.after(ABANDONED_AFTER));
        }
        if forgotten_at.as_ref().is_some_and(Deadline::is_past) {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
    };
    let verdict = match answer {
        Ok(()) => Message::Confirmed,
        Err(RecvTimeoutError::Disconnected) => Message::Refused,
        Err(RecvTimeoutError::Timeout) => {
            let expired = front.window().take_if(|window| window.hosts(token, key));
            let is_undecided = expired.is_some();
            drop(expired);
            match decision.recv() {
                Ok(()) => Message::Confirmed,
                Err(_) if is_undecided => Message::Expired,
                Err(_) => Message::Refused,
            }
        }
    };
    stream.allow(STEP);
    send(stream, verdict)
}

fn missing() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Unknown device or pairing request.")
}

fn device_id(key: Hash) -> String {
    use std::fmt::Write;
    let mut id = String::from("ed25519:");
    for byte in key {
        let _ = write!(id, "{byte:02x}");
    }
    id
}

#[cfg(test)]
mod relay_tests;
#[cfg(test)]
mod tests;
