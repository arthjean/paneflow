use std::ffi::OsStr;
use std::fs::Metadata;
use std::io;
use std::path::Path;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use unix::{Folder, NewFile};
#[cfg(windows)]
pub use windows::{Folder, NewFile};

const MOST_TRIES: usize = 8;

impl Folder {
    pub fn folder_or_new(&self, name: &OsStr) -> io::Result<(Self, bool)> {
        for _ in 0..MOST_TRIES {
            match self.folder(name) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                opened => return opened.map(|folder| (folder, false)),
            }
            match self.new_folder(name) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                made => return made.map(|folder| (folder, true)),
            }
        }
        Err(changed(&self.path().join(name)))
    }

    pub fn read(&self, name: &OsStr, cap: u64) -> io::Result<Option<Vec<u8>>> {
        Ok(self.read_with_metadata(name, cap)?.map(|(bytes, _)| bytes))
    }

    pub fn read_with_metadata(
        &self,
        name: &OsStr,
        cap: u64,
    ) -> io::Result<Option<(Vec<u8>, Metadata)>> {
        use std::io::Read as _;
        let file = match self.file(name) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            opened => opened?,
        };
        let metadata = file.metadata()?;
        let mut bytes = Vec::new();
        file.take(cap.saturating_add(1)).read_to_end(&mut bytes)?;
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > cap {
            return Err(refused(&self.path().join(name), "is too large"));
        }
        Ok(Some((bytes, metadata)))
    }
}

fn shown(path: &Path) -> String {
    crate::strip_verbatim_prefix(path.to_path_buf())
        .display()
        .to_string()
}

fn refused(path: &Path, reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{} {reason}", shown(path)),
    )
}

fn changed(path: &Path) -> io::Error {
    refused(path, "changed while Paneflow used it")
}

fn failed(path: &Path, error: &io::Error) -> io::Error {
    let kind = if is_in_use(error) {
        io::ErrorKind::ResourceBusy
    } else {
        error.kind()
    };
    io::Error::new(kind, format!("{}: {error}", shown(path)))
}

#[cfg(windows)]
fn is_in_use(error: &io::Error) -> bool {
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
    error.raw_os_error() == Some(ERROR_SHARING_VIOLATION.cast_signed())
}

#[cfg(unix)]
fn is_in_use(_error: &io::Error) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::links::{link_directory, unlink_directory};

    fn real_folder() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let real = crate::strip_verbatim_prefix(dir.path().canonicalize().unwrap());
        (dir, real)
    }

    fn is_empty(folder: &Path) -> bool {
        std::fs::read_dir(folder).unwrap().next().is_none()
    }

    #[test]
    fn a_link_is_never_opened_made_through_or_read() {
        let (_dir, real) = real_folder();
        let outside = real.join("outside");
        std::fs::create_dir_all(real.join("in")).unwrap();
        std::fs::create_dir(&outside).unwrap();
        link_directory(&outside, &real.join("in/link")).unwrap();

        assert!(Folder::at(&real.join("in/link")).is_err());
        let folder = Folder::at(&real.join("in")).unwrap();
        let link = OsStr::new("link");
        assert!(folder.folder(link).is_err());
        assert!(folder.folder_or_new(link).is_err());
        assert!(folder.new_folder(link).is_err());
        assert!(folder.new_file(link, b"written").is_err());
        assert!(folder.read(link, 10).is_err());

        assert!(is_empty(&outside));
    }

    #[test]
    fn a_name_that_is_taken_is_never_written_over() {
        let (_dir, real) = real_folder();
        std::fs::write(real.join("taken"), "kept").unwrap();
        let folder = Folder::at(&real).unwrap();
        let taken = OsStr::new("taken");

        let error = folder.new_file(taken, b"new").err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        let file = folder.new_file(OsStr::new("lock"), b"new").unwrap();
        let error = folder.publish(&file, taken, false).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        folder.discard(&file).unwrap();
        drop(file);

        assert_eq!(std::fs::read(real.join("taken")).unwrap(), b"kept");
        assert_eq!(std::fs::read_dir(&real).unwrap().count(), 1);
        assert!(!folder.delete_file_holding(taken, b"new").unwrap());
        assert!(folder.delete_file_holding(taken, b"kept").unwrap());
        assert!(is_empty(&real));
    }

    #[test]
    fn a_held_folder_turned_into_a_link_is_never_written_through() {
        let (_dir, real) = real_folder();
        let outside = real.join("outside");
        let inside = real.join("inside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::create_dir(&inside).unwrap();
        let folder = Folder::at(&inside).unwrap();

        let swapped = std::fs::remove_dir(&inside)
            .and_then(|()| link_directory(&outside, &inside))
            .is_ok();
        #[cfg(windows)]
        assert!(!swapped);
        #[cfg(windows)]
        crate::links::turn_into_a_link(&inside, &outside).unwrap();
        #[cfg(unix)]
        assert!(swapped);

        assert!(folder.new_file(OsStr::new("file"), b"written").is_err());
        assert!(folder.new_folder(OsStr::new("folder")).is_err());
        assert!(is_empty(&outside));
        drop(folder);
        unlink_directory(&inside).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_file_is_published_in_a_folder_that_refuses_to_be_opened_for_writing() {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ,
        };

        let (_dir, real) = real_folder();
        let folder = Folder::at(&real).unwrap();
        let file = folder.new_file(OsStr::new("lock"), b"new").unwrap();
        let _reader = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&real)
            .unwrap();

        folder.publish(&file, OsStr::new("name"), false).unwrap();
        drop(file);

        assert_eq!(std::fs::read(real.join("name")).unwrap(), b"new");
        assert!(!real.join("lock").exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_held_folder_with_a_held_file_can_neither_move_nor_become_a_link() {
        let (_dir, real) = real_folder();
        let outside = real.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::create_dir_all(real.join("a/b")).unwrap();
        let folder = Folder::at(&real.join("a/b")).unwrap();
        let file = folder.new_file(OsStr::new("lock"), b"").unwrap();

        assert!(std::fs::rename(real.join("a"), real.join("moved")).is_err());
        assert!(std::fs::rename(real.join("a/b"), real.join("moved")).is_err());
        assert!(std::fs::remove_file(real.join("a/b/lock")).is_err());
        assert!(std::fs::write(real.join("a/b/lock"), "planted").is_err());
        assert!(crate::links::turn_into_a_link(&real.join("a/b"), &outside).is_err());

        folder.publish(&file, OsStr::new("n"), false).unwrap();
        assert!(real.join("a/b/n").exists());
    }
}
