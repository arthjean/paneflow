mod registry;
mod tls;
use registry::Registry;
mod transport;

use crate::server::network::Network;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use paneflow_api::methods::host::PairingRequest;
use paneflow_api::methods::hosts::{PAIRED_PREFIX, label_from_name};
use paneflow_wire::{ApiError, ErrorCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;

const LIFETIME: Duration = Duration::from_secs(300);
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

#[derive(Default)]
pub(crate) struct Service(Mutex<Option<Listener>>, Arc<Network>);

struct Listener {
    registry: Arc<Mutex<Registry>>,
    configured: Vec<String>,
    listening: Vec<paneflow_api::methods::server::ListenerStatus>,
    stop: std::sync::mpsc::Sender<()>,
    accept: Option<std::thread::JoinHandle<()>>,
    addresses: String,
    pin: Hash,
    state: Arc<Mutex<Option<Window>>>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .revoke_all();
        let _ = self.stop.send(());
        if let Some(thread) = self.accept.take() {
            let _ = thread.join();
        }
    }
}

struct Window {
    token: Token,
    expires: Instant,
    claimed: bool,
    pending: Option<PairingRequest>,
    answer: Option<std::sync::mpsc::Sender<()>>,
}

impl Service {
    pub(crate) fn on(network: Arc<Network>) -> Self {
        Self(Mutex::default(), network)
    }

    pub(crate) fn configure(
        &self,
        home: &Path,
        target: Option<registry::Target>,
    ) -> Result<(), ApiError> {
        if self.1.allowed().is_err() {
            return Err(ApiError::new(
                ErrorCode::NotSupported,
                "A server started with --elevated cannot pair, because it listens only on its named pipe. Start it without administrator rights to pair.",
            ));
        }
        let configured =
            paneflow_config::loader::read_config_string(&paneflow_home::config_path_in(home))
                .ok()
                .flatten()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                .and_then(|v| {
                    serde_json::from_value::<Vec<String>>(
                        v.pointer("/server/pairing/listen")?.clone(),
                    )
                    .ok()
                })
                .unwrap_or_default();
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if slot
            .as_ref()
            .is_some_and(|listener| listener.configured != configured)
        {
            *slot = None;
        }
        if configured.is_empty() {
            return Err(ApiError::new(
                ErrorCode::NotSupported,
                "Set server.pairing.listen to enable pairing.",
            ));
        }
        match slot.as_ref() {
            Some(listener) => listener,
            None => slot.insert(Listener::bind(&self.1, configured, home, target).map_err(
                |_| ApiError::new(ErrorCode::Internal, "Could not bind server.pairing.listen."),
            )?),
        };
        Ok(())
    }

    pub(crate) fn open(
        &self,
        home: &Path,
        name: &str,
        target: Option<registry::Target>,
    ) -> Result<String, ApiError> {
        self.configure(home, target)?;
        if !valid_name(name) {
            return Err(ApiError::new(ErrorCode::BadRequest, "Invalid server name."));
        }
        let slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let listener = slot.as_ref().ok_or_else(missing)?;
        let token = random()
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Could not issue pairing link."))?;
        *listener
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Window {
            token,
            expires: Instant::now() + LIFETIME,
            claimed: false,
            pending: None,
            answer: None,
        });
        let name: String = url::form_urlencoded::byte_serialize(name.as_bytes()).collect();
        Ok(format!(
            "paneflow://pair?a={}&k={}&n={name}&t={}",
            listener.addresses,
            BASE64.encode(listener.pin),
            BASE64.encode(token)
        ))
    }

    pub(crate) fn listeners(&self) -> Vec<paneflow_api::methods::server::ListenerStatus> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|listener| listener.listening.clone())
            .unwrap_or_default()
    }

    pub(crate) fn stop(&self) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
    }
    pub(crate) fn decide(&self, home: &Path, method: &str, id: &str) -> Result<(), ApiError> {
        let slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(listener) = slot.as_ref() else {
            return if method == "server.pairing.remove" {
                Registry::remove_offline(home, id)
            } else {
                Err(missing())
            };
        };
        let mut state = listener
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut registry = listener
            .registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if method == "server.pairing.remove" {
            return registry.remove(id);
        }
        let window = state
            .as_ref()
            .filter(|w| Instant::now() < w.expires)
            .ok_or_else(missing)?;
        let request = window
            .pending
            .as_ref()
            .filter(|r| r.device_id == id)
            .ok_or_else(missing)?;
        if method == "server.pairing.confirm" {
            registry.add(request)?;
            if let Some(answer) = &window.answer {
                let _ = answer.send(());
            }
        }
        *state = None;
        Ok(())
    }

    pub(crate) fn devices(
        home: &Path,
    ) -> Result<paneflow_api::methods::host::PairedDevices, ApiError> {
        Ok(paneflow_api::methods::host::PairedDevices {
            devices: Registry::devices(home)?,
        })
    }

    pub(crate) fn pending(&self) -> Option<PairingRequest> {
        let slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let state = slot
            .as_ref()?
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state
            .as_ref()
            .filter(|w| Instant::now() < w.expires)?
            .pending
            .clone()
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
}

fn receive(stream: &mut impl Read) -> io::Result<Message> {
    let mut size = [0; 2];
    stream.read_exact(&mut size)?;
    let mut frame = [0; 2048];
    let body = frame
        .get_mut(..usize::from(u16::from_be_bytes(size)))
        .ok_or(io::ErrorKind::InvalidData)?;
    stream.read_exact(body)?;
    Ok(serde_json::from_slice(body)?)
}

fn send(stream: &mut impl Write, message: Message) -> io::Result<()> {
    let bytes = serde_json::to_vec(&message)?;
    let len = u16::try_from(bytes.len()).map_err(io::Error::other)?;
    stream.write_all(&len.to_be_bytes())?;
    stream.write_all(&bytes)?;
    stream.flush()
}

fn exchange(
    stream: &mut rustls::StreamOwned<rustls::ServerConnection, transport::Socket>,
    peer: Option<Hash>,
    state: &Mutex<Option<Window>>,
    pin: Hash,
) -> io::Result<()> {
    let Message::Commit {
        token,
        key,
        name,
        commitment: claimed,
    } = receive(stream)?
    else {
        return send(stream, Message::Refused);
    };
    if peer != Some(key) {
        return send(stream, Message::Refused);
    }
    let admission = {
        let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
        match guard.as_mut() {
            Some(w)
                if Instant::now() < w.expires
                    && bool::from(token.ct_eq(&w.token))
                    && valid_name(&name) =>
            {
                if w.claimed {
                    Some(Message::Conflict)
                } else {
                    w.claimed = true;
                    None
                }
            }
            _ => Some(Message::Refused),
        }
    };
    if let Some(reply) = admission {
        return send(stream, reply);
    }
    let server = random()?;
    send(stream, Message::Challenge(server))?;
    let Message::Reveal { nonce, challenge } = receive(stream)? else {
        return send(stream, Message::Refused);
    };
    if challenge != server || commitment(key, nonce) != claimed {
        return send(stream, Message::Refused);
    }
    let (answer, decision) = std::sync::mpsc::channel();
    let reply = {
        let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
        match guard.as_mut() {
            Some(w) if Instant::now() < w.expires && bool::from(token.ct_eq(&w.token)) => {
                w.answer = Some(answer);
                w.pending = Some(PairingRequest {
                    device_id: device_id(key),
                    name,
                    code: code(pin, key, nonce, server, token),
                });
                Message::Pending
            }
            _ => Message::Refused,
        }
    };
    if !matches!(reply, Message::Pending) {
        return send(stream, reply);
    }
    send(stream, reply)?;
    let confirmed = decision.recv_timeout(LIFETIME).is_ok();
    stream.sock.extend();
    send(
        stream,
        if confirmed {
            Message::Confirmed
        } else {
            Message::Refused
        },
    )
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

pub struct Device(rcgen::KeyPair);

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
        let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
        let url = url::Url::parse(link).map_err(|_| invalid())?;
        if url.scheme() != "paneflow" || url.host_str() != Some("pair") || !valid_name(name) {
            return Err(invalid());
        }
        let field = |k: &str| {
            url.query_pairs()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.into_owned())
                .ok_or_else(invalid)
        };
        let decode = |k: &str| BASE64.decode(field(k)?).map_err(|_| invalid());
        let pin = decode("k")?.try_into().map_err(|_| invalid())?;
        let token = decode("t")?.try_into().map_err(|_| invalid())?;
        let key = self.0.public_key_raw().try_into().map_err(|_| invalid())?;
        let addresses = field("a")?;
        let server_name = field("n")?;
        if !valid_name(&server_name) {
            return Err(invalid());
        }
        let mut stream = transport::connect(&addresses, pin, &self.0, true, LIFETIME)?;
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
        Ok(Pending {
            stream,
            entry: Credentials {
                addresses,
                pin,
                name: server_name,
                key: self.0.serialize_der(),
            },
            request: PairingRequest {
                device_id: device_id(key),
                name: name.into(),
                code: code(pin, key, nonce, server, token),
            },
        })
    }
}

pub struct Pending {
    pub request: PairingRequest,
    stream: rustls::StreamOwned<rustls::ClientConnection, transport::Socket>,
    entry: Credentials,
}

impl Pending {
    pub fn wait(mut self, home: &Path) -> io::Result<Entry> {
        self.stream.sock.wait();
        if !matches!(receive(&mut self.stream)?, Message::Confirmed) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        registry::save(home, &BASE64.encode(self.entry.pin), &self.entry)?;
        Ok(Entry(self.entry))
    }
}

#[derive(Serialize, Deserialize)]
struct Credentials {
    addresses: String,
    pin: Hash,
    name: String,
    key: Vec<u8>,
}

pub struct Entry(Credentials);

impl Entry {
    pub fn name(&self) -> &str {
        &self.0.name
    }
    pub fn label(&self) -> String {
        label_from_name(self.name())
    }
    pub fn fingerprint(&self) -> String {
        BASE64.encode(self.0.pin)
    }
    pub fn load(home: &Path, fingerprint: &str) -> io::Result<Self> {
        let pin: Hash = BASE64
            .decode(fingerprint)
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or(io::ErrorKind::InvalidInput)?;
        let entry: Credentials = registry::load(home, &BASE64.encode(pin))?;
        if entry.pin != pin {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self(entry))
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
        self.0
            .addresses
            .split(',')
            .map(|addr| format!("wss://{addr}"))
            .collect()
    }

    pub fn endpoint(&self) -> io::Result<paneflow_wire::Endpoint> {
        self.endpoint_for(&self.0.addresses)
    }

    pub(crate) fn endpoint_for(&self, address: &str) -> io::Result<paneflow_wire::Endpoint> {
        let addresses = address.to_owned();
        let pin = self.0.pin;
        let key = rcgen::KeyPair::try_from(self.0.key.as_slice()).map_err(io::Error::other)?;
        let destination = format!("wss://{}@{addresses}", self.fingerprint());
        paneflow_wire::Endpoint::remote_at(&destination, "pair.invalid", move |timeout| {
            transport::api(&addresses, pin, &key, timeout)
        })
    }
}

#[cfg(test)]
mod tests;
