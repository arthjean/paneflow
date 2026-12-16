use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use thiserror::Error;

use crate::schema::SessionState;

pub const MAX_SESSION_FILE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum SessionWriteError {
    #[error("Could not create the session directory")]
    Directory(#[source] io::Error),
    #[error("Could not encode the session")]
    Encode(#[source] serde_json::Error),
    #[error("The session exceeds the size that Paneflow can restore")]
    TooLarge,
    #[error("Could not write the new session")]
    Stage(#[source] io::Error),
    #[error("Could not stage the session for recovery")]
    Promote(#[source] io::Error),
    #[error("Could not replace {}. The new session is preserved at {}", target.display(), recovery.display())]
    Replace {
        target: PathBuf,
        recovery: PathBuf,
        #[source]
        source: io::Error,
    },
}

impl SessionWriteError {
    pub fn cause(&self) -> String {
        let kind = match self {
            Self::Directory(error)
            | Self::Stage(error)
            | Self::Promote(error)
            | Self::Replace { source: error, .. } => format!("{:?}", error.kind()),
            Self::Encode(_) => "encode".to_string(),
            Self::TooLarge => "too_large".to_string(),
        };
        let step = match self {
            Self::Directory(_) => "directory",
            Self::Encode(_) => "encode",
            Self::TooLarge => "size",
            Self::Stage(_) => "stage",
            Self::Promote(_) => "promote",
            Self::Replace { .. } => "replace",
        };
        format!("{step}:{kind}")
    }
}

pub fn pending_session_path(path: &Path) -> PathBuf {
    paneflow_home::resolve_write_target(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .with_extension("json.pending")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionIoRetry {
    pub retries: u32,
    pub pause: Duration,
}

impl Default for SessionIoRetry {
    fn default() -> Self {
        Self {
            retries: 3,
            pause: Duration::from_millis(50),
        }
    }
}

pub fn retry_session_io<T>(
    retry: SessionIoRetry,
    mut operation: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    let mut attempt = 0;
    loop {
        match operation() {
            Err(error)
                if attempt < retry.retries
                    && matches!(
                        error.kind(),
                        io::ErrorKind::PermissionDenied
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                    ) =>
            {
                attempt += 1;
                std::thread::sleep(retry.pause);
            }
            result => return result,
        }
    }
}

pub fn write_session_file(path: &Path, state: &SessionState) -> Result<(), SessionWriteError> {
    if let Some(parent) = path.parent() {
        paneflow_home::create_private_dir_all(parent).map_err(SessionWriteError::Directory)?;
    }
    let json = serde_json::to_vec_pretty(state).map_err(SessionWriteError::Encode)?;
    if json.len() as u64 > MAX_SESSION_FILE_BYTES {
        return Err(SessionWriteError::TooLarge);
    }
    let mut staged = paneflow_home::stage_write(path, &json).map_err(SessionWriteError::Stage)?;
    let target = staged.target().to_path_buf();
    let recovery = pending_session_path(&target);
    retry_session_io(SessionIoRetry::default(), || staged.promote(&recovery))
        .map_err(SessionWriteError::Promote)?;
    retry_session_io(SessionIoRetry::default(), || {
        std::fs::rename(&recovery, &target)
    })
    .map_err(|source| SessionWriteError::Replace {
        target,
        recovery,
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_session_io_retry_keeps_its_bound_and_pause() {
        assert_eq!(
            SessionIoRetry::default(),
            SessionIoRetry {
                retries: 3,
                pause: Duration::from_millis(50),
            }
        );
    }

    #[test]
    fn transient_session_io_errors_are_retried_with_a_bound() {
        let retry = SessionIoRetry {
            pause: Duration::from_millis(1),
            ..SessionIoRetry::default()
        };
        let mut attempts = 0;
        let value = retry_session_io(retry, || {
            attempts += 1;
            if attempts < 3 {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            } else {
                Ok(42)
            }
        })
        .expect("transient error clears");
        assert_eq!(value, 42);
        assert_eq!(attempts, 3);
        attempts = 0;
        let result = retry_session_io::<()>(retry, || {
            attempts += 1;
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        });
        assert!(result.is_err());
        assert_eq!(attempts, 4);
    }
}
