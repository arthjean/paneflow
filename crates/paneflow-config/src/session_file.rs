use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const MAX_SESSION_FILE_BYTES: u64 = 64 * 1024 * 1024;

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
