mod tls;
mod transport;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use paneflow_api::methods::host::PairingRequest;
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
pub(crate) struct Service(Mutex<Option<Listener>>);

struct Listener {
    configured: Vec<String>,
    stop: std::sync::mpsc::Sender<()>,
    accept: Option<std::thread::JoinHandle<()>>,
    addresses: String,
    pin: Hash,
    state: Arc<Mutex<Option<Window>>>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = None;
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
}

impl Service {
    pub(crate) fn open(&self, home: &Path, name: &str) -> Result<String, ApiError> {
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
        if !valid_name(name) {
            return Err(ApiError::new(ErrorCode::BadRequest, "Invalid server name."));
        }
        let listener = match slot.as_ref() {
            Some(listener) => listener,
            None => slot.insert(Listener::bind(configured).map_err(|_| {
                ApiError::new(ErrorCode::Internal, "Could not bind server.pairing.listen.")
            })?),
        };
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
        });
        let name: String = url::form_urlencoded::byte_serialize(name.as_bytes()).collect();
        Ok(format!(
            "paneflow://pair?a={}&k={}&n={name}&t={}",
            listener.addresses,
            BASE64.encode(listener.pin),
            BASE64.encode(token)
        ))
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
    stream: &mut (impl Read + Write),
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
    let reply = {
        let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
        match guard.as_mut() {
            Some(w) if Instant::now() < w.expires && bool::from(token.ct_eq(&w.token)) => {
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
    send(stream, reply)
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
        let mut stream = transport::connect(&field("a")?, pin)?;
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
        Ok(PairingRequest {
            device_id: device_id(key),
            name: name.into(),
            code: code(pin, key, nonce, server, token),
        })
    }
}

#[cfg(test)]
mod tests;
