use super::client::Invitation;
use super::{BASE64, Device, PAIRED_PREFIX, Pending, label_from_name};
use base64::Engine;
use paneflow_wire::ErrorCode;
use paneflow_wire::link::{Link, LinkError};
use serde_json::Value;
use std::io;
use std::path::Path;

pub(super) const EXPIRED: &str =
    "This pairing link has expired or was already used. Create a new one on the other computer.";
pub(super) const OCCUPIED: &str =
    "Another device is waiting for an answer on the other computer. Try again in a moment.";
pub(super) const NO_ANSWER: &str = "The other computer did not answer. It may be off, or this pairing link may have expired. Create a new one there and try again.";

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct Told(String);

pub(super) fn told(kind: io::ErrorKind, message: impl Into<String>) -> io::Error {
    io::Error::new(kind, Told(message.into()))
}

fn reason(error: &io::Error) -> String {
    let told = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<Told>());
    if let Some(Told(message)) = told {
        return message.clone();
    }
    match error.kind() {
        io::ErrorKind::InvalidInput => {
            "This is not a valid pairing link. Copy it again from the other computer."
        }
        io::ErrorKind::AlreadyExists => OCCUPIED,
        io::ErrorKind::PermissionDenied => EXPIRED,
        _ => {
            "Could not connect to the other computer. It may be off, or on another network without a relay."
        }
    }
    .to_owned()
}

pub fn ask(link: &str, name: &str) -> Result<Pending, String> {
    Device::generate()
        .map_err(|_| "Could not create a key for this device.".to_owned())?
        .begin(link.trim(), name)
        .map_err(|error| reason(&error))
}

pub fn spaced(code: &str) -> String {
    match code.split_at_checked(3) {
        Some((left, right)) => format!("{left} {right}"),
        None => code.to_owned(),
    }
}

pub fn name_for_the_relay() -> String {
    super::this_computer()
        .chars()
        .map(|letter| match letter {
            letter if letter.is_ascii_alphanumeric() || "._-".contains(letter) => letter,
            _ => '-',
        })
        .collect()
}

pub fn invited_by(link: &str) -> Option<(String, String)> {
    let invitation = Invitation::read(link.trim())?;
    let id = format!("{PAIRED_PREFIX}{}", BASE64.encode(invitation.pin));
    Some((id, label_from_name(&invitation.name)))
}

pub struct Joined {
    pub label: String,
    pub host: Value,
}

impl Pending {
    pub fn join(self, home: &Path, local: &Link, label: Option<&str>) -> Result<Joined, String> {
        let entry = self.wait(home).map_err(|error| match error.get_ref() {
            Some(inner) if inner.is::<Told>() => reason(&error),
            _ => "Paired, but could not save the pairing on this computer.".to_owned(),
        })?;
        let label = label.map_or_else(|| entry.label(), str::to_owned);
        let saved = entry
            .register(local, &label)
            .map_err(|error| not_saved(&error).to_owned())?;
        Ok(Joined { label, host: saved })
    }
}

fn not_saved(error: &LinkError) -> &'static str {
    log::warn!("pairing: could not save the server: {error}");
    if error.is_transport() {
        "Paired, but could not save the server. Could not reach the local server."
    } else if error.code == ErrorCode::Conflict.as_str() {
        "Paired, but could not save the server. Check for a duplicate name."
    } else if error.code == ErrorCode::Internal.as_str() {
        "Paired, but could not save the server. Could not read or update the server list."
    } else {
        "Paired, but could not save the server. The local server refused it."
    }
}
