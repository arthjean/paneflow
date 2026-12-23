use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use paneflow_config::schema::SessionId;
use paneflow_home::held::Folder;

use crate::session_data;

pub const FINAL_OUTPUT_FILE: &str = "final-output.txt";

pub const COLD_TEXT_BUDGET_BYTES: u64 = 64 * 1024 * 1024;

const LARGEST_TEXT: u64 = crate::runtime::FINAL_TEXT_MAX_BYTES as u64;

pub fn path(home: &Path, session: &SessionId) -> PathBuf {
    paneflow_home::host_session_data_dir_in(home, session.as_str()).join(FINAL_OUTPUT_FILE)
}

pub fn write(home: &Path, session: &SessionId, text: &str) -> io::Result<u64> {
    session_data::replace(&path(home, session), text.as_bytes(), false)?;
    Ok(text.len() as u64)
}

pub fn read(home: &Path, session: &SessionId) -> Option<String> {
    read_saved(home, session).ok().flatten()
}

pub fn read_saved(home: &Path, session: &SessionId) -> io::Result<Option<String>> {
    match session_data::read(&path(home, session), LARGEST_TEXT) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        read => read?
            .map(|bytes| {
                String::from_utf8(bytes)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
            })
            .transpose(),
    }
}

struct ColdFile {
    session: OsString,
    bytes: u64,
    modified: SystemTime,
}

fn cold_files(root: &Folder) -> Vec<ColdFile> {
    root.names()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|session| {
            let folder = root.movable_folder(&session).ok()?;
            let metadata = folder
                .metadata_of(OsStr::new(FINAL_OUTPUT_FILE))
                .ok()
                .flatten()
                .filter(std::fs::Metadata::is_file)?;
            Some(ColdFile {
                session,
                bytes: metadata.len(),
                modified: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            })
        })
        .collect()
}

pub fn enforce_budget(
    home: &Path,
    budget_bytes: u64,
    is_a_pane_without_a_sandbox: impl Fn(&OsStr) -> bool,
) -> usize {
    let Ok(root) = Folder::led_to(&paneflow_home::host_session_data_root_in(home)) else {
        return 0;
    };
    let (mut texts, planted): (Vec<_>, Vec<_>) = cold_files(&root)
        .into_iter()
        .partition(|file| file.bytes <= LARGEST_TEXT);
    let mut evicted = planted
        .iter()
        .filter(|file| evict(&root, &file.session))
        .count();
    texts.retain(|file| is_a_pane_without_a_sandbox(&file.session));
    texts.sort_by_key(|file| file.modified);
    let mut total: u64 = texts.iter().map(|file| file.bytes).sum();
    for file in texts {
        if total <= budget_bytes {
            break;
        }
        total -= file.bytes;
        evicted += usize::from(evict(&root, &file.session));
    }
    evicted
}

fn evict(root: &Folder, session: &OsStr) -> bool {
    let evicted = root
        .movable_folder(session)
        .and_then(|folder| folder.delete_file(OsStr::new(FINAL_OUTPUT_FILE)));
    if let Err(error) = &evicted {
        log::warn!("paneflow-host: cannot evict a final output: {error}");
    }
    evicted.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed(home: &Path, session: &SessionId, text: &str) {
        std::fs::create_dir_all(paneflow_home::host_session_data_dir_in(
            home,
            session.as_str(),
        ))
        .unwrap();
        write(home, session, text).unwrap();
    }

    #[test]
    fn eviction_drops_the_oldest_final_output_first_and_keeps_identities() {
        let home = tempfile::tempdir().unwrap();
        let old = SessionId::new();
        let new = SessionId::new();
        seed(home.path(), &old, &"o".repeat(600));
        let old_path = path(home.path(), &old);
        let earlier = SystemTime::now() - std::time::Duration::from_secs(120);
        let file = std::fs::File::options()
            .write(true)
            .open(&old_path)
            .unwrap();
        file.set_modified(earlier).unwrap();
        drop(file);
        seed(home.path(), &new, &"n".repeat(600));
        assert_eq!(enforce_budget(home.path(), 1_000, |_| true), 1);
        assert_eq!(read(home.path(), &old), None);
        assert_eq!(read(home.path(), &new).unwrap().len(), 600);
        assert!(
            paneflow_home::host_session_data_dir_in(home.path(), old.as_str()).is_dir(),
            "evicting text never deletes the session identity"
        );
    }

    #[test]
    fn a_missing_data_directory_refuses_the_write_instead_of_recreating_it() {
        let home = tempfile::tempdir().unwrap();
        let session = SessionId::new();
        let error = write(home.path(), &session, "late").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(!paneflow_home::host_session_data_dir_in(home.path(), session.as_str()).exists());
    }
}
