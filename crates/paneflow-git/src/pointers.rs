use std::io::{ErrorKind, Result as IoResult};
use std::path::{Path, PathBuf};

use crate::paths::shown;

const POINTER_CAP: u64 = 64 * 1024;

pub(crate) fn read(pointer: &Path) -> Result<Option<String>, String> {
    read_up_to(POINTER_CAP, pointer)
}

pub(crate) fn read_up_to(cap: u64, pointer: &Path) -> Result<Option<String>, String> {
    if_there(
        pointer,
        paneflow_home::read_regular_string_capped(pointer, cap),
    )
}

pub(crate) fn read_bytes_up_to(cap: u64, pointer: &Path) -> Result<Option<Vec<u8>>, String> {
    if_there(pointer, paneflow_home::read_regular_capped(pointer, cap))
}

fn if_there<T>(path: &Path, found: IoResult<T>) -> Result<Option<T>, String> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(error) if is_absent(&error) => Ok(None),
        Err(error) => Err(cannot_read(path, &error)),
    }
}

pub(crate) fn may_exist(path: &Path) -> bool {
    match path.metadata() {
        Ok(_) => true,
        Err(error) => error.kind() == ErrorKind::PermissionDenied,
    }
}

pub(crate) fn refuse_what_exists(path: &Path, what_to_do: &str) -> Result<(), String> {
    match path.metadata() {
        Ok(_) => Err(format!("{} {what_to_do}", path.display())),
        Err(error) if error.kind() == ErrorKind::PermissionDenied => Err(format!(
            "Paneflow cannot check whether {} exists: {error}. Give yourself access to it, then try again",
            path.display()
        )),
        Err(_) => Ok(()),
    }
}

pub(crate) fn is_there(path: &Path) -> Result<bool, String> {
    if_there(path, path.symlink_metadata()).map(|found| found.is_some())
}

pub(crate) fn folder_entries(path: &Path) -> Result<Vec<PathBuf>, String> {
    let listed = std::fs::read_dir(path).and_then(|entries| {
        entries
            .map(|entry| entry.map(|entry| entry.path()))
            .collect()
    });
    if_there(path, listed).map(Option::unwrap_or_default)
}

pub(crate) fn without_line_end(content: &str) -> &str {
    content.trim_end_matches(['\r', '\n'])
}

pub(crate) fn is_on_a_share(path: &Path) -> bool {
    !is_the_null_device(path)
        && (names_a_share(&path.to_string_lossy()) || crate::paths::is_on_a_network_drive(path))
}

pub(crate) fn is_the_null_device(path: &Path) -> bool {
    if path == Path::new("/dev/null") {
        return true;
    }
    let is_named = |name: &std::ffi::OsStr| name.eq_ignore_ascii_case("nul");
    let is_a_device = |path: &Path| {
        let named = path.to_string_lossy().replace('/', r"\");
        let device = [r"\\.\", r"\\?\"]
            .iter()
            .find_map(|prefix| named.strip_prefix(prefix));
        device.is_some_and(|device| device.eq_ignore_ascii_case("nul"))
    };
    let is_a_file_named_so = path.file_name().is_some_and(is_named);
    cfg!(windows)
        && (is_a_device(path) || is_a_file_named_so && !names_a_share(&path.to_string_lossy()))
}

pub(crate) fn is_openly_on_a_share(path: &Path) -> bool {
    let named = path.to_string_lossy().replace('/', r"\");
    let device = [r"\\?\", r"\\.\", r"\??\"]
        .iter()
        .find_map(|prefix| named.strip_prefix(prefix));
    match device {
        Some(device) => {
            device
                .get(..4)
                .is_some_and(|start| start.eq_ignore_ascii_case(r"UNC\"))
                || crate::paths::is_on_a_network_drive(Path::new(device))
        }
        None => is_on_a_share(path),
    }
}

fn names_a_share(path: &str) -> bool {
    let path = path.replace('/', r"\");
    let climbs = |part: &str| part.len() > 1 && part.trim_matches([' ', '.']).is_empty();
    let is_on_a_drive = |path: &str| {
        let mut parts = path.split('\\');
        let drive = parts.next().unwrap_or_default().as_bytes();
        matches!(drive, [letter, b':'] if letter.is_ascii_alphabetic()) && !parts.any(climbs)
    };
    let device = [r"\\?\", r"\\.\", r"\??\"]
        .iter()
        .find_map(|prefix| path.strip_prefix(prefix));
    match device {
        Some(device) => !is_on_a_drive(device),
        None => path.starts_with(r"\\"),
    }
}

pub(crate) fn is_absent(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::InvalidFilename
    )
}

pub(crate) fn cannot_read(path: &Path, why: &std::io::Error) -> String {
    format!("Paneflow cannot read {}: {why}", shown(path))
}

#[cfg(test)]
#[path = "pointers_tests.rs"]
mod tests;
