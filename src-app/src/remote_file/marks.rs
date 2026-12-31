use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const SAME_DATE: u64 = 1_000_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Origin {
    pub(super) host: String,
    pub(super) cwd: String,
    pub(super) asked: String,
    pub(super) path: String,
    pub(super) version: Option<String>,
    pub(super) size: u64,
    pub(super) modified: u64,
}

pub(super) struct Copy {
    pub(super) path: PathBuf,
    pub(super) origin: Origin,
}

pub(super) fn nanos(date: SystemTime) -> u64 {
    date.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| u64::try_from(since.as_nanos()).ok())
        .unwrap_or_default()
}

impl Origin {
    pub(super) fn modified_at(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_nanos(self.modified)
    }

    fn describes(&self, path: &Path) -> bool {
        let Ok(told) = std::fs::symlink_metadata(path) else {
            return false;
        };
        told.is_file()
            && told.len() == self.size
            && told
                .modified()
                .is_ok_and(|date| nanos(date).abs_diff(self.modified) <= SAME_DATE)
    }
}

pub(super) fn untouched_copies(folder: &Path, host: &str) -> Vec<Copy> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let origin: Origin = serde_json::from_slice(&read_the_origin(&path)?).ok()?;
            (origin.host == host && origin.describes(&path)).then_some(Copy { path, origin })
        })
        .collect()
}

pub(super) fn write(path: &Path, origin: &Origin) {
    let written = write_that_it_came_from_elsewhere(path).and_then(|()| {
        let origin = serde_json::to_vec(origin)?;
        write_the_origin(path, &origin)
    });
    if let Err(error) = written {
        log::info!("marks of a downloaded file: {error}");
    }
}

#[cfg(windows)]
fn stream(path: &Path, name: &str) -> PathBuf {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":");
    stream.push(name);
    stream.into()
}

#[cfg(windows)]
const ORIGIN: &str = "paneflow.remote-file";
#[cfg(unix)]
const ORIGIN: &str = "user.paneflow.remote-file";

#[cfg(windows)]
fn read_the_origin(path: &Path) -> Option<Vec<u8>> {
    std::fs::read(stream(path, ORIGIN)).ok()
}

#[cfg(unix)]
fn read_the_origin(path: &Path) -> Option<Vec<u8>> {
    xattr::get(path, ORIGIN).ok().flatten()
}

#[cfg(windows)]
fn write_the_origin(path: &Path, origin: &[u8]) -> io::Result<()> {
    std::fs::write(stream(path, ORIGIN), origin)
}

#[cfg(unix)]
fn write_the_origin(path: &Path, origin: &[u8]) -> io::Result<()> {
    xattr::set(path, ORIGIN, origin)
}

#[cfg(windows)]
pub(super) fn write_that_it_came_from_elsewhere(path: &Path) -> io::Result<()> {
    std::fs::write(
        stream(path, "Zone.Identifier"),
        "[ZoneTransfer]\r\nZoneId=3\r\n",
    )
}

#[cfg(target_os = "macos")]
fn write_that_it_came_from_elsewhere(path: &Path) -> io::Result<()> {
    let now = nanos(SystemTime::now()) / 1_000_000_000;
    xattr::set(
        path,
        "com.apple.quarantine",
        format!("0081;{now:x};Paneflow;").as_bytes(),
    )
}

#[cfg(not(any(windows, target_os = "macos")))]
fn write_that_it_came_from_elsewhere(_: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_is_found_again_until_it_is_edited() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.txt");
        std::fs::write(&path, "one").unwrap();
        let origin = Origin {
            host: "host:lab".into(),
            cwd: "/srv".into(),
            asked: "a.txt".into(),
            path: "/srv/a.txt".into(),
            version: Some("1".into()),
            size: 3,
            modified: 1_700_000_000_000_000_000,
        };
        write(&path, &origin);
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(origin.modified_at()).unwrap();
        drop(file);
        std::fs::write(folder.path().join("b.txt"), "two").unwrap();

        let found = untouched_copies(folder.path(), "host:lab");
        assert_eq!(found.len(), 1);
        assert_eq!((&found[0].path, &found[0].origin), (&path, &origin));
        assert!(untouched_copies(folder.path(), "host:other").is_empty());

        std::fs::write(&path, "two").unwrap();
        assert!(untouched_copies(folder.path(), "host:lab").is_empty());
    }
}
