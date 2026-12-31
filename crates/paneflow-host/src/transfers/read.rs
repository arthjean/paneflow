use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use paneflow_api::methods::terminal_files::{
    DOWNLOAD, DirEntry, DirListing, DirStatus, DownloadParams, DownloadReady, ListDirParams,
    MOST_ENTRIES_LISTED,
};
use paneflow_config::schema::{SessionGeneration, SessionId};
use paneflow_files::{Problem, shown};
use paneflow_wire::{ApiError, ErrorCode};
use sha2::{Digest as _, Sha256};

use super::shell::{Shown, home_folder};
use super::{Asker, Expected, Target, Transfers, Waiting, bad, host_failed, refused};
use crate::host::SessionHost;

const MAY_STILL_BE_WRITTEN: Duration = Duration::from_secs(1);
const VERSION_BYTES: usize = 16;

pub fn without_the_slash_of_a_url(path: &str) -> &str {
    match path.strip_prefix('/') {
        Some(rest)
            if cfg!(windows)
                && rest.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                && rest.as_bytes().get(1) == Some(&b':') =>
        {
            rest
        }
        _ => path,
    }
}

fn resolve(
    host: &SessionHost,
    session: &SessionId,
    generation: Option<SessionGeneration>,
    given: &str,
) -> Result<PathBuf, ApiError> {
    let given = without_the_slash_of_a_url(given);
    let home = home_folder().ok_or_else(|| {
        ApiError::new(
            ErrorCode::Internal,
            "the server's account has no home folder",
        )
    })?;
    let shown = Shown::read(host, session, generation).map_err(host_failed)?;
    let starts_alone = Path::new(given).is_absolute() || given == "~" || given.starts_with("~/");
    let base = match shown.folder_to_read(host, session) {
        Some(folder) => folder,
        None if starts_alone => home.clone(),
        None => {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                "the folder of this terminal is unknown; give a full path",
            ));
        }
    };
    paneflow_files::resolve(&base, &home, given).map_err(refused)
}

pub(crate) fn list_dir(
    host: &SessionHost,
    session: &SessionId,
    generation: Option<SessionGeneration>,
    asked: &ListDirParams,
) -> Result<DirListing, ApiError> {
    let folder = resolve(
        host,
        session,
        generation,
        asked.path.as_deref().unwrap_or_default(),
    )?;
    let most = asked.limit.unwrap_or(MOST_ENTRIES_LISTED);
    if most == 0 || most > MOST_ENTRIES_LISTED {
        return Err(bad(format!(
            "limit must be from 1 to {MOST_ENTRIES_LISTED}"
        )));
    }
    let mut listing = DirListing {
        path: shown(&folder),
        home: home_folder().map(|home| shown(&home)),
        ..DirListing::default()
    };
    let prefix = asked.prefix.as_deref().unwrap_or_default().to_lowercase();
    let read = match std::fs::read_dir(&folder) {
        Ok(read) => read,
        Err(error) => {
            listing.status = match error.kind() {
                io::ErrorKind::PermissionDenied => DirStatus::Denied,
                io::ErrorKind::NotADirectory => DirStatus::NotDir,
                _ if folder.exists() && !folder.is_dir() => DirStatus::NotDir,
                _ => DirStatus::Missing,
            };
            return Ok(listing);
        }
    };
    let entries = read
        .flatten()
        .filter_map(|entry| entry_of(&entry, &prefix, asked.files == Some(true)));
    for entry in entries {
        if listing.entries.len() == most as usize {
            listing.truncated = true;
            break;
        }
        listing.entries.push(entry);
    }
    Ok(listing)
}

fn entry_of(entry: &std::fs::DirEntry, prefix: &str, files: bool) -> Option<DirEntry> {
    let name = entry.file_name().into_string().ok()?;
    if !name.to_lowercase().starts_with(prefix) {
        return None;
    }
    let symlink = entry.file_type().ok()?.is_symlink();
    let folder = if symlink {
        std::fs::metadata(entry.path()).ok()?.is_dir()
    } else {
        entry.file_type().ok()?.is_dir()
    };
    (folder || files).then_some(DirEntry {
        name,
        symlink,
        file: !folder,
    })
}

fn open_a_file(path: &Path) -> Result<(std::fs::File, std::fs::Metadata), ApiError> {
    let failed = |error: &io::Error| refused(Problem::of(error, &shown(path)));
    let not_a_file = || bad(format!("{} is not a file", shown(path)));
    if !std::fs::metadata(path)
        .map_err(|error| failed(&error))?
        .is_file()
    {
        return Err(not_a_file());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = options.open(path).map_err(|error| failed(&error))?;
    let told = file.metadata().map_err(|error| failed(&error))?;
    if !told.is_file() {
        return Err(not_a_file());
    }
    Ok((file, told))
}

fn version_of(path: &Path, told: &std::fs::Metadata) -> Option<String> {
    let modified = told.modified().ok()?;
    if SystemTime::now().duration_since(modified).ok()? < MAY_STILL_BE_WRITTEN {
        return None;
    }
    let nanos = |time: SystemTime| {
        time.duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos())
    };
    let mut digest = Sha256::new();
    digest.update(path.as_os_str().as_encoded_bytes());
    digest.update([0]);
    digest.update(told.len().to_le_bytes());
    digest.update(nanos(modified).to_le_bytes());
    digest.update(told.created().map_or(0, nanos).to_le_bytes());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        digest.update(told.dev().to_le_bytes());
        digest.update(told.ino().to_le_bytes());
        digest.update(told.ctime().to_le_bytes());
        digest.update(told.ctime_nsec().to_le_bytes());
    }
    Some(
        digest
            .finalize()
            .iter()
            .take(VERSION_BYTES)
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    )
}

pub(crate) fn download_begin(
    host: &Arc<SessionHost>,
    asker: &Asker,
    target: &Target,
    asked: DownloadParams,
) -> Result<DownloadReady, ApiError> {
    if asked.path.is_empty() {
        return Err(bad("path must name a file"));
    }
    let transfers = host.transfers();
    transfers
        .table()
        .check_ref(&asked.reference, DOWNLOAD, &asker.client_id)?;
    let path = resolve(host, &target.session, Some(target.generation), &asked.path)?;
    let (file, told) = open_a_file(&path)?;
    let version = version_of(&path, &told);
    let mut ready = DownloadReady {
        path: shown(&path),
        name: path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        size: told.len(),
        modified_at: told
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|since| paneflow_api::time::rfc3339(since.as_secs())),
        not_modified: version.is_some() && version == asked.if_none_match,
        version,
        expires_in_ms: None,
    };
    if ready.not_modified {
        return Ok(ready);
    }
    let share = super::share_for(transfers, super::KEPT_BESIDE_A_NAME)?;
    let mut table = transfers.table();
    table.check_ref(&asked.reference, DOWNLOAD, &asker.client_id)?;
    table.waiting.insert(
        asked.reference,
        Waiting {
            client: asker.client_id.clone(),
            session: target.session.clone(),
            surface: target.surface,
            until: Instant::now() + transfers.limits().waits,
            expected: Expected::File {
                file,
                size: told.len(),
                share,
            },
        },
    );
    Transfers::watch(host, &mut table);
    ready.expires_in_ms = Some(transfers.waits_ms());
    Ok(ready)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_from_a_link_to_a_windows_file_loses_its_slash() {
        let expected = if cfg!(windows) { "C:/x" } else { "/C:/x" };
        assert_eq!(without_the_slash_of_a_url("/C:/x"), expected);
        assert_eq!(without_the_slash_of_a_url("/etc/x"), "/etc/x");
    }

    #[test]
    fn a_file_that_may_still_be_written_has_no_version() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a");
        std::fs::write(&path, "one").unwrap();
        let version = || version_of(&path, &std::fs::metadata(&path).unwrap());
        assert_eq!(version(), None);
        let set = |ago| {
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(ago))
                .unwrap();
        };
        set(100);
        let first = version().unwrap();
        assert_eq!(version().as_ref(), Some(&first));
        set(50);
        assert_ne!(version().unwrap(), first);
    }
}
