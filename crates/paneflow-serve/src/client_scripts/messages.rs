use std::io::{self, BufRead, Read};

use paneflow_api::methods::clients::ClientScriptSource;
use paneflow_api::methods::config::{ConfigProblem, InvokeContext, Keymap};
use paneflow_api::methods::host::ActionServer;
use paneflow_script::config::{ActionFailure, KeyPress};
use paneflow_script::{CallError, Queued};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(super) const MAX_MESSAGE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum ToScript {
    Load(Vec<ClientScriptSource>),
    Call {
        id: u64,
        index: usize,
        press: Box<KeyPress>,
        context: Box<InvokeContext>,
        server: Option<String>,
        servers: Vec<ActionServer>,
    },
    Answer {
        id: u64,
        result: Result<Value, CallError>,
    },
    Event(Value),
    Ping,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum FromScript {
    Ready {
        build: String,
    },
    Loaded(Box<Loaded>),
    Called {
        id: u64,
        result: Result<bool, ActionFailure>,
    },
    Ask {
        id: u64,
        asked: Asked,
    },
    NextEvent,
    Pong,
    Log {
        level: String,
        message: String,
    },
    Report(String),
    Ended(String),
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Loaded {
    pub ok: bool,
    pub error: Option<String>,
    keymap: Keymap,
    functions: Vec<Option<usize>>,
    removed_one: Vec<bool>,
    pub problems: Vec<ConfigProblem>,
}

impl Loaded {
    pub fn new(
        ok: bool,
        error: Option<String>,
        keymap: Keymap,
        problems: Vec<ConfigProblem>,
    ) -> Self {
        Self {
            ok,
            error,
            functions: keymap.bindings.iter().map(|row| row.function).collect(),
            removed_one: keymap.unbound.iter().map(|key| key.removed_one).collect(),
            keymap,
            problems,
        }
    }

    pub fn keymap(&mut self) -> Keymap {
        let mut keymap = std::mem::take(&mut self.keymap);
        for (row, function) in keymap.bindings.iter_mut().zip(&self.functions) {
            row.function = *function;
            row.of_the_client = true;
        }
        for (key, removed_one) in keymap.unbound.iter_mut().zip(&self.removed_one) {
            key.removed_one = *removed_one;
        }
        keymap
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            error: Some(message.into()),
            ..Self::default()
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum Asked {
    Call {
        method: String,
        params: Value,
    },
    Prompt {
        method: String,
        params: Value,
        grant: Option<String>,
    },
    Queue(Queued),
    CheckQueue(Queued),
    Session(String),
    WindowAttached,
}

impl Asked {
    pub fn is_quick(&self) -> bool {
        matches!(
            self,
            Self::CheckQueue(_) | Self::Session(_) | Self::WindowAttached
        )
    }
}

pub(super) fn written(message: &impl Serialize) -> Option<Vec<u8>> {
    let mut line = serde_json::to_vec(message).ok()?;
    line.push(b'\n');
    (line.len() <= MAX_MESSAGE_BYTES).then_some(line)
}

pub(super) fn read<T: DeserializeOwned>(from: &mut impl BufRead) -> io::Result<Option<T>> {
    let mut line = Vec::new();
    let limit = MAX_MESSAGE_BYTES as u64;
    from.by_ref().take(limit).read_until(b'\n', &mut line)?;
    if line.is_empty() {
        return Ok(None);
    }
    if line.last() != Some(&b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "a message is cut or too large",
        ));
    }
    serde_json::from_slice(&line)
        .map(Some)
        .map_err(io::Error::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_too_large_or_cut_is_refused_without_being_read_whole() {
        assert!(written(&FromScript::Report("a".repeat(MAX_MESSAGE_BYTES))).is_none());
        let endless = io::repeat(b'a');
        assert!(read::<FromScript>(&mut io::BufReader::new(endless)).is_err());
        assert!(read::<FromScript>(&mut &b"\"Pong\""[..]).is_err());
        assert!(matches!(
            read(&mut &b"\"Pong\"\n"[..]),
            Ok(Some(FromScript::Pong))
        ));
        assert!(matches!(read::<FromScript>(&mut &b""[..]), Ok(None)));
    }
}
