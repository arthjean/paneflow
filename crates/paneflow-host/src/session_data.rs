use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::time::Duration;

use paneflow_home::held::{Folder, NewFile};

const MOST_PUBLISH_TRIES: usize = 6;

const BETWEEN_PUBLISH_TRIES: Duration = Duration::from_millis(20);

pub fn folder(session_dir: &Path) -> io::Result<Folder> {
    let (root, session) = split(session_dir)?;
    Folder::led_to(root)?.movable_folder(session)
}

pub fn replace(path: &Path, contents: &[u8], durable: bool) -> io::Result<()> {
    replace_pausing(path, contents, durable, || {
        std::thread::sleep(BETWEEN_PUBLISH_TRIES);
    })
}

fn replace_pausing(
    path: &Path,
    contents: &[u8],
    durable: bool,
    pause: impl FnMut(),
) -> io::Result<()> {
    let (folder, name) = held(path)?;
    let temporary = paneflow_home::temporary_name_for(name);
    let file = folder.new_private_file_holding(OsStr::new(&temporary), contents)?;
    let published = if durable {
        file.file().sync_all()
    } else {
        Ok(())
    }
    .and_then(|()| publish(&folder, &file, name, pause));
    if let Err(error) = published {
        let _ = folder.discard(&file);
        return Err(error);
    }
    if durable {
        let _ = folder.sync();
    }
    Ok(())
}

fn publish(
    folder: &Folder,
    file: &NewFile,
    name: &OsStr,
    mut pause: impl FnMut(),
) -> io::Result<()> {
    let mut tries = 1;
    loop {
        match folder.publish(file, name, true) {
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::ResourceBusy
                ) && tries < MOST_PUBLISH_TRIES =>
            {
                tries += 1;
                pause();
            }
            published => return published,
        }
    }
}

pub fn create(path: &Path, contents: &[u8]) -> io::Result<()> {
    let (folder, name) = held(path)?;
    let file = folder.new_private_file_holding(name, contents)?;
    file.file().sync_all().inspect_err(|_| {
        let _ = folder.discard(&file);
    })
}

pub fn read(path: &Path, cap: u64) -> io::Result<Option<Vec<u8>>> {
    let (folder, name) = held(path)?;
    folder.read(name, cap)
}

pub fn holds_file(path: &Path) -> bool {
    held(path)
        .and_then(|(folder, name)| folder.metadata_of(name))
        .is_ok_and(|found| found.is_some_and(|metadata| metadata.is_file()))
}

pub fn remove(path: &Path) -> io::Result<()> {
    let (folder, name) = held(path)?;
    folder.delete_file(name)
}

fn held(path: &Path) -> io::Result<(Folder, &OsStr)> {
    let (session_dir, name) = split(path)?;
    Ok((folder(session_dir)?, name))
}

fn split(path: &Path) -> io::Result<(&Path, &OsStr)> {
    path.parent().zip(path.file_name()).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not in a session folder", path.display()),
        )
    })
}

#[cfg(all(test, windows))]
mod tests {
    use std::fs::File;
    use std::os::windows::fs::OpenOptionsExt as _;

    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

    use super::*;
    use crate::cold_text::FINAL_OUTPUT_FILE;
    use crate::manifest::LAST_HOOK_EVENT_FILE;

    const WRITES: [(&str, bool); 2] = [(FINAL_OUTPUT_FILE, false), (LAST_HOOK_EVENT_FILE, true)];

    fn hold_open(path: &Path) -> File {
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)
            .unwrap()
    }

    #[test]
    fn a_file_released_after_the_first_try_takes_the_new_contents_on_the_second() {
        for (name, durable) in WRITES {
            let session = tempfile::tempdir().unwrap();
            let path = session.path().join(name);
            std::fs::write(&path, "old").unwrap();
            let mut held = Some(hold_open(&path));
            let mut pauses = 0;

            let replaced = replace_pausing(&path, b"new", durable, || {
                pauses += 1;
                held.take();
            });

            assert!(replaced.is_ok(), "{name}: {replaced:?}");
            assert_eq!(pauses, 1, "{name}");
            assert_eq!(std::fs::read(&path).unwrap(), b"new", "{name}");
        }
    }

    #[test]
    fn a_file_never_released_keeps_its_contents_and_leaves_no_temporary_file() {
        for (name, durable) in WRITES {
            let session = tempfile::tempdir().unwrap();
            let path = session.path().join(name);
            std::fs::write(&path, "old").unwrap();
            let held = hold_open(&path);
            let mut pauses = 0;

            let replaced = replace_pausing(&path, b"new", durable, || pauses += 1);

            assert!(replaced.is_err(), "{name}");
            assert_eq!(pauses, MOST_PUBLISH_TRIES - 1, "{name}");
            drop(held);
            assert_eq!(std::fs::read(&path).unwrap(), b"old", "{name}");
            let left: Vec<_> = std::fs::read_dir(session.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            assert_eq!(left, [name]);
        }
    }
}
