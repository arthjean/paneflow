use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use crate::{FolderPlace, folder_holds, is_the_same_folder, read_regular_capped, write_atomically};

const SANDBOXED_FOLDERS_FILE_NAME: &str = "sandboxed-folders";

const MAX_SANDBOXED_FOLDERS_BYTES: u64 = 4 * 1024 * 1024;

const SEPARATOR: char = '\0';

const TRUSTED_AGAIN: &str = "trusted:";

static WRITING: Mutex<()> = Mutex::new(());

#[derive(Default)]
struct Listed {
    restricted: Vec<PathBuf>,
    trusted: Vec<PathBuf>,
}

pub fn sandboxed_folders_path_in(home: &Path) -> PathBuf {
    home.join(SANDBOXED_FOLDERS_FILE_NAME)
}

fn listed_in(home: &Path) -> io::Result<Listed> {
    let path = sandboxed_folders_path_in(home);
    let text = match read_regular_capped(&path, MAX_SANDBOXED_FOLDERS_BYTES) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Listed::default()),
        read => read.and_then(|bytes| {
            String::from_utf8(bytes)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
        }),
    }
    .map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "Paneflow cannot read the list of folders sandboxed panes can write, {}: {error}. Restore that file, or delete it to start a new list, then restart the Paneflow server",
                path.display()
            ),
        )
    })?;
    let mut listed = Listed::default();
    for entry in text.split(SEPARATOR).filter(|entry| !entry.is_empty()) {
        match entry.strip_prefix(TRUSTED_AGAIN) {
            Some(folder) => listed.trusted.push(folder.into()),
            None => listed.restricted.push(entry.into()),
        }
    }
    Ok(listed)
}

fn write_list(home: &Path, listed: &Listed) -> io::Result<()> {
    let mut text = String::new();
    let restricted = listed.restricted.iter().map(|folder| ("", folder));
    let trusted = listed.trusted.iter().map(|folder| (TRUSTED_AGAIN, folder));
    for (mark, folder) in restricted.chain(trusted) {
        let folder = folder.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not UTF-8", folder.display()),
            )
        })?;
        text.push_str(mark);
        text.push_str(folder);
        text.push(SEPARATOR);
    }
    write_atomically(&sandboxed_folders_path_in(home), text.as_bytes())
}

pub fn sandboxed_folders_in(home: &Path) -> io::Result<Vec<PathBuf>> {
    listed_in(home).map(|listed| listed.restricted)
}

pub fn sandbox_can_write(home: &Path, path: &Path) -> io::Result<bool> {
    let folders = sandboxed_folders_in(home)?;
    if folders.is_empty() {
        return Ok(false);
    }
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let places = [path, &real].map(FolderPlace::of);
    Ok(folders.iter().any(|folder| {
        let folder = FolderPlace::of(folder);
        places.iter().any(|place| folder.holds(place))
    }))
}

pub fn record_sandboxed_folder(home: &Path, folder: &Path) -> io::Result<()> {
    record(home, folder, false)
}

pub fn keep_sandboxed_folder(home: &Path, folder: &Path) -> io::Result<()> {
    record(home, folder, true)
}

fn record(home: &Path, folder: &Path, unless_trusted: bool) -> io::Result<()> {
    let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let folder = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    let mut listed = listed_in(home)?;
    let place = FolderPlace::of(&folder);
    let is_inside = |known: &PathBuf| FolderPlace::of(known).holds(&place);
    let is_apart = |known: &PathBuf| !place.holds(&FolderPlace::of(known));
    if listed.restricted.iter().any(is_inside)
        || (unless_trusted && listed.trusted.iter().any(is_inside))
    {
        return Ok(());
    }
    listed.restricted.retain(is_apart);
    listed.trusted.retain(is_apart);
    listed.restricted.push(folder);
    write_list(home, &listed)
}

pub fn trust_sandboxed_folder(home: &Path, folder: &Path) -> io::Result<()> {
    let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut listed = listed_in(home)?;
    let Some(at) = listed
        .restricted
        .iter()
        .position(|known| is_the_same_folder(known, folder))
    else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} is not a restricted folder", folder.display()),
        ));
    };
    let folder = listed.restricted.remove(at);
    listed.trusted.retain(|known| !folder_holds(&folder, known));
    listed.trusted.push(folder);
    write_list(home, &listed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_folder_named_through_a_share_of_this_computer_is_the_listed_one() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let folder = project.path().canonicalize().unwrap();
        let text = project.path().display().to_string();
        let shared = PathBuf::from(format!(r"\\localhost\{}$\{}", &text[..1], &text[3..]));
        if !shared.is_dir() {
            return;
        }
        record_sandboxed_folder(home.path(), &folder).unwrap();
        assert!(sandbox_can_write(home.path(), &shared).unwrap());
        record_sandboxed_folder(home.path(), &shared).unwrap();
        assert_eq!(sandboxed_folders_in(home.path()).unwrap(), [folder]);
        trust_sandboxed_folder(home.path(), &shared).unwrap();
        assert!(!sandbox_can_write(home.path(), project.path()).unwrap());
    }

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
    fn a_trusted_folder_stays_trusted_until_a_sandboxed_pane_opens_it_again() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let inside = project.path().join("inside");
        std::fs::create_dir(&inside).unwrap();
        let folder = project.path().canonicalize().unwrap();
        let listed = || sandboxed_folders_in(home.path()).unwrap();
        record_sandboxed_folder(home.path(), project.path()).unwrap();
        assert!(trust_sandboxed_folder(home.path(), &inside.canonicalize().unwrap()).is_err());

        trust_sandboxed_folder(home.path(), &folder).unwrap();

        assert_eq!(listed(), Vec::<PathBuf>::new());
        assert!(!sandbox_can_write(home.path(), &inside).unwrap());
        assert!(trust_sandboxed_folder(home.path(), &folder).is_err());
        keep_sandboxed_folder(home.path(), project.path()).unwrap();
        keep_sandboxed_folder(home.path(), &inside).unwrap();
        assert_eq!(listed(), Vec::<PathBuf>::new());
        record_sandboxed_folder(home.path(), project.path()).unwrap();
        assert_eq!(listed(), std::slice::from_ref(&folder));
        std::fs::remove_file(sandboxed_folders_path_in(home.path())).unwrap();
        keep_sandboxed_folder(home.path(), project.path()).unwrap();
        assert_eq!(listed(), [folder]);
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
