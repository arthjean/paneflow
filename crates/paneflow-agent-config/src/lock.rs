use std::fs::{File, TryLockError};
use std::io::{Error, ErrorKind, Result};
use std::path::Path;
use std::time::{Duration, Instant};

const LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const LOCK_RETRY: Duration = Duration::from_millis(25);

#[must_use = "the config lock is released as soon as this guard is dropped"]
pub struct ConfigLock {
    _file: File,
}

pub fn lock_config(path: &Path) -> Result<ConfigLock> {
    let paneflow_dir = paneflow_home::paneflow_home().ok_or_else(|| {
        Error::new(
            ErrorKind::NotFound,
            "could not resolve the Paneflow home directory",
        )
    })?;
    lock_config_in(&paneflow_dir, path)
}

pub fn lock_config_in(paneflow_dir: &Path, path: &Path) -> Result<ConfigLock> {
    std::fs::create_dir_all(paneflow_dir)?;
    acquire_lock(&paneflow_dir.join("agent-config.lock"), path, LOCK_TIMEOUT)
}

fn acquire_lock(lock_path: &Path, target: &Path, timeout: Duration) -> Result<ConfigLock> {
    let file = paneflow_home::open_lock_file(lock_path)?;
    let deadline = Instant::now() + timeout;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(ConfigLock { _file: file }),
            Err(TryLockError::WouldBlock) => {
                if Instant::now() >= deadline {
                    return Err(Error::new(
                        ErrorKind::TimedOut,
                        format!(
                            "timed out waiting for the Paneflow config lock while editing {}",
                            target.display()
                        ),
                    ));
                }
                std::thread::sleep(LOCK_RETRY);
            }
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_lock_file_made_by_an_administrator_still_locks() {
        if paneflow_process::rights::ran_with_ordinary_rights(
            a_lock_file_made_by_an_administrator_still_locks,
        )
        .unwrap()
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent-config.lock");
        std::fs::write(&path, b"").unwrap();
        let _restored = crate::administrator_files::made_by_an_administrator(&path);

        let _held = lock_config_in(dir.path(), Path::new("settings.json")).unwrap();
        let second = acquire_lock(&path, Path::new("settings.json"), Duration::ZERO);
        assert_eq!(second.err().unwrap().kind(), ErrorKind::TimedOut);
    }

    use std::fs::OpenOptions;
    use std::path::PathBuf;

    #[test]
    fn lock_is_exclusive_and_released_on_drop() {
        let dir = tempfile_path();
        let config = dir.join("settings.json");
        std::fs::create_dir_all(&dir).unwrap();
        let lock_path = dir.join("agent-config.lock");
        let first = acquire_lock(&lock_path, &config, Duration::from_secs(1)).unwrap();
        let contender = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        assert!(matches!(
            contender.try_lock(),
            Err(TryLockError::WouldBlock)
        ));
        drop(first);
        contender.try_lock().unwrap();
        drop(contender);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unlocked_persistent_lockfile_is_recoverable() {
        let dir = tempfile_path();
        let config = dir.join("settings.json");
        std::fs::create_dir_all(&dir).unwrap();
        let lock_path = dir.join("agent-config.lock");
        std::fs::write(&lock_path, b"left by a terminated process").unwrap();
        let first = acquire_lock(&lock_path, &config, Duration::from_secs(1)).unwrap();
        drop(first);
        let second = acquire_lock(&lock_path, &config, Duration::from_secs(1)).unwrap();
        drop(second);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn tempfile_path() -> PathBuf {
        std::env::temp_dir().join(format!(
            "paneflow-agent-config-lock-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ))
    }
}
