use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use crate::{FolderPlace, create_private_dir_all, read_regular_capped};

const CLAIMS_DIR_NAME: &str = "work-tree-claims";

const REGISTRY_FILE_NAME: &str = "registry";

const LOCK_SUFFIX: &str = "lock";

const MAX_RECORD_BYTES: u64 = 256 * 1024;

const SEPARATOR: char = '\0';

const REGISTRY_PATIENCE: Duration = Duration::from_secs(5);

const RETRY_DELAY: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Claimant {
    SandboxedPane,
    GitAction,
}

impl Claimant {
    fn kind(self) -> &'static str {
        match self {
            Self::SandboxedPane => "pane",
            Self::GitAction => "action",
        }
    }

    fn excluded(self) -> Self {
        match self {
            Self::SandboxedPane => Self::GitAction,
            Self::GitAction => Self::SandboxedPane,
        }
    }
}

#[derive(Debug)]
pub enum ClaimError {
    Held(PathBuf),
    Io(io::Error),
}

impl From<io::Error> for ClaimError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Debug)]
pub struct FolderClaim {
    lock: Option<File>,
    record: PathBuf,
    lock_path: PathBuf,
}

impl Drop for FolderClaim {
    fn drop(&mut self) {
        if let Some(lock) = self.lock.take() {
            let _ = lock.unlock();
        }
        forget(&self.record, &self.lock_path);
    }
}

fn forget(record: &Path, lock_path: &Path) {
    let _ = std::fs::remove_file(record);
    let _ = std::fs::remove_file(lock_path);
}

pub fn claim_folders(
    home: &Path,
    claimant: Claimant,
    folders: &[PathBuf],
    patience: Duration,
) -> Result<FolderClaim, ClaimError> {
    let dir = home.join(CLAIMS_DIR_NAME);
    create_private_dir_all(&dir)?;
    let deadline = Instant::now() + patience;
    loop {
        match claim_now(&dir, claimant, folders) {
            Err(ClaimError::Held(_)) if Instant::now() < deadline => {
                std::thread::sleep(RETRY_DELAY);
            }
            claimed => return claimed,
        }
    }
}

fn claim_now(
    dir: &Path,
    claimant: Claimant,
    folders: &[PathBuf],
) -> Result<FolderClaim, ClaimError> {
    let _registry = locked_registry(dir)?;
    let places: Vec<FolderPlace> = folders
        .iter()
        .map(|folder| FolderPlace::of(folder))
        .collect();
    for entry in std::fs::read_dir(dir)? {
        let record = entry?.path();
        if record.extension() == Some(claimant.excluded().kind().as_ref())
            && let Some(held) = folders_held_by(&record)?
            && let Some(folder) = held.into_iter().find(|held| {
                let held = FolderPlace::of(held);
                places
                    .iter()
                    .any(|place| held.holds(place) || place.holds(&held))
            })
        {
            return Err(ClaimError::Held(folder));
        }
    }
    let record = dir.join(format!("{}.{}", new_name(), claimant.kind()));
    let lock_path = lock_path_of(&record);
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&lock_path)?;
    let claim = FolderClaim {
        lock: Some(lock),
        record,
        lock_path,
    };
    if let Some(lock) = &claim.lock {
        lock.try_lock().map_err(io::Error::from)?;
    }
    std::fs::write(&claim.record, rendered(folders)?)?;
    Ok(claim)
}

fn locked_registry(dir: &Path) -> io::Result<File> {
    let registry = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(REGISTRY_FILE_NAME))?;
    let deadline = Instant::now() + REGISTRY_PATIENCE;
    loop {
        match registry.try_lock() {
            Ok(()) => return Ok(registry),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(RETRY_DELAY);
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn lock_path_of(record: &Path) -> PathBuf {
    let mut path = record.as_os_str().to_os_string();
    path.push("-");
    path.push(LOCK_SUFFIX);
    path.into()
}

fn folders_held_by(record: &Path) -> io::Result<Option<Vec<PathBuf>>> {
    let lock_path = lock_path_of(record);
    let abandoned = match File::open(&lock_path) {
        Ok(lock) => match lock.try_lock() {
            Ok(()) => true,
            Err(TryLockError::WouldBlock) => false,
            Err(TryLockError::Error(error)) => return Err(error),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => true,
        Err(error) => return Err(error),
    };
    if abandoned {
        forget(record, &lock_path);
        return Ok(None);
    }
    match read_regular_capped(record, MAX_RECORD_BYTES) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(|text| {
                let folders = text.split(SEPARATOR).filter(|folder| !folder.is_empty());
                Some(folders.map(PathBuf::from).collect())
            })
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn rendered(folders: &[PathBuf]) -> io::Result<String> {
    let mut text = String::new();
    for folder in folders {
        text.push_str(folder.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not UTF-8", folder.display()),
            )
        })?);
        text.push(SEPARATOR);
    }
    Ok(text)
}

fn new_name() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    format!(
        "{}-{now}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim(home: &Path, claimant: Claimant, folder: &str) -> Result<FolderClaim, ClaimError> {
        claim_folders(home, claimant, &[home.join(folder)], Duration::ZERO)
    }

    fn is_held(claimed: &Result<FolderClaim, ClaimError>) -> bool {
        matches!(claimed, Err(ClaimError::Held(_)))
    }

    #[test]
    fn a_pane_and_a_git_action_never_hold_the_same_folder() {
        use Claimant::{GitAction, SandboxedPane};
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        for (first, second) in [(SandboxedPane, GitAction), (GitAction, SandboxedPane)] {
            let held = claim(home, first, "repo").unwrap();
            assert!(is_held(&claim(home, second, "repo")));
            assert!(is_held(&claim(home, second, "repo/inside")));
            assert!(is_held(&claim(home, second, ".")));
            drop(claim(home, second, "repo-beside").unwrap());
            drop(claim(home, first, "repo").unwrap());
            drop(held);
            drop(claim(home, second, "repo").unwrap());
        }
    }

    #[test]
    fn a_claim_whose_process_ended_holds_nothing_and_is_removed() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(CLAIMS_DIR_NAME);
        std::fs::create_dir(&dir).unwrap();
        let record = dir.join("1-1-1.pane");
        let folder = home.path().join("repo");
        std::fs::write(&record, folder.to_str().unwrap()).unwrap();
        std::fs::write(lock_path_of(&record), "").unwrap();

        drop(claim(home.path(), Claimant::GitAction, "repo").unwrap());

        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, [REGISTRY_FILE_NAME]);
    }
}
