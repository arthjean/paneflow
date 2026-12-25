use std::io;

use paneflow_home::held;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    NotFound,
    AccessDenied,
    Exists,
    BadName,
    BadPath,
    Unsupported,
    Changed,
    NoSpace,
    Busy,
    #[serde(other)]
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct Problem {
    pub reason: Reason,
    pub message: String,
}

impl Problem {
    pub fn new(reason: Reason, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }

    pub fn of(error: &io::Error, what: &str) -> Self {
        let error = held::cause(error);
        let reason = match error.kind() {
            io::ErrorKind::NotFound => Reason::NotFound,
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                Reason::AccessDenied
            }
            io::ErrorKind::AlreadyExists => Reason::Exists,
            io::ErrorKind::InvalidFilename => Reason::BadName,
            io::ErrorKind::StorageFull
            | io::ErrorKind::QuotaExceeded
            | io::ErrorKind::FileTooLarge => Reason::NoSpace,
            io::ErrorKind::Unsupported => Reason::Unsupported,
            _ => Reason::Failed,
        };
        Self::new(reason, format!("{what}: {error}"))
    }
}

pub(crate) fn is_full(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
    )
}
