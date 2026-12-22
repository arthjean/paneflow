use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use crate::{read_regular_capped, write_atomically};

const SANDBOXED_FOLDERS_FILE_NAME: &str = "sandboxed-folders";

const MAX_SANDBOXED_FOLDERS_BYTES: u64 = 4 * 1024 * 1024;

const SEPARATOR: char = '\0';

pub fn sandboxed_folders_path_in(home: &Path) -> PathBuf {
    home.join(SANDBOXED_FOLDERS_FILE_NAME)
}

pub fn sandboxed_folders_in(home: &Path) -> io::Result<Vec<PathBuf>> {
    let path = sandboxed_folders_path_in(home);
    let listed = match read_regular_capped(&path, MAX_SANDBOXED_FOLDERS_BYTES) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        read => read.and_then(|bytes| {
            String::from_utf8(bytes)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
        }),
    }
    .map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "Paneflow cannot read the list of folders sandboxed panes can write, {}: {error}. Restore that file, or delete it to start a new list",
                path.display()
            ),
        )
    })?;
    Ok(listed
        .split(SEPARATOR)
        .filter(|folder| !folder.is_empty())
        .map(PathBuf::from)
        .collect())
}

pub fn sandbox_can_write(home: &Path, path: &Path) -> io::Result<bool> {
    let folders = sandboxed_folders_in(home)?;
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    Ok(folders.iter().any(|folder| path.starts_with(folder)))
}

pub fn record_sandboxed_folder(home: &Path, folder: &Path) -> io::Result<()> {
    static WRITING: Mutex<()> = Mutex::new(());
    let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let folder = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    let mut folders = sandboxed_folders_in(home)?;
    if folders.iter().any(|known| folder.starts_with(known)) {
        return Ok(());
    }
    folders.retain(|known| !known.starts_with(&folder));
    folders.push(folder);
    let mut listed = String::new();
    for folder in &folders {
        let folder = folder.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not UTF-8", folder.display()),
            )
        })?;
        listed.push_str(folder);
        listed.push(SEPARATOR);
    }
    write_atomically(&sandboxed_folders_path_in(home), listed.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recorded_folder_is_listed_once_and_outlives_the_folder() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(
            sandboxed_folders_in(home.path()).unwrap(),
            Vec::<PathBuf>::new()
        );
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let expected = vec![
            first.path().canonicalize().unwrap(),
            second.path().canonicalize().unwrap(),
        ];
        for folder in [first.path(), second.path(), first.path()] {
            record_sandboxed_folder(home.path(), folder).unwrap();
        }
        let inside = second.path().join("inside");
        std::fs::create_dir(&inside).unwrap();
        assert!(sandbox_can_write(home.path(), &inside).unwrap());
        assert!(!sandbox_can_write(home.path(), home.path()).unwrap());
        drop(first);
        assert_eq!(sandboxed_folders_in(home.path()).unwrap(), expected);
    }

    #[test]
    fn a_folder_inside_a_recorded_one_needs_no_entry_of_its_own() {
        let home = tempfile::tempdir().unwrap();
        let outer = tempfile::tempdir().unwrap();
        let inner = outer.path().join("inner");
        let beside = tempfile::tempdir().unwrap();
        std::fs::create_dir(&inner).unwrap();
        for folder in [&inner, beside.path(), outer.path(), &inner] {
            record_sandboxed_folder(home.path(), folder).unwrap();
        }
        assert_eq!(
            sandboxed_folders_in(home.path()).unwrap(),
            [beside.path(), outer.path()].map(|folder| folder.canonicalize().unwrap())
        );
    }

    #[test]
    fn a_list_paneflow_cannot_read_is_an_error_and_never_an_empty_list() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(sandboxed_folders_path_in(home.path()), [0xff, 0xfe]).unwrap();
        let error = sandboxed_folders_in(home.path()).unwrap_err().to_string();
        let path = sandboxed_folders_path_in(home.path()).display().to_string();
        assert!(
            error.contains(&path) && error.contains("delete it"),
            "{error}"
        );
        assert!(sandbox_can_write(home.path(), home.path()).is_err());
        assert!(record_sandboxed_folder(home.path(), home.path()).is_err());
    }
}
