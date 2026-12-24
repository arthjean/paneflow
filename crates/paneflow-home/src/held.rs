use std::ffi::OsStr;
use std::fs::Metadata;
use std::io;
use std::path::Path;

use crate::FolderIdentity;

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
    pub fn delete_whole_at(path: &Path, last: Option<&OsStr>) -> io::Result<()> {
        Self::delete_whole_if(path, last, |_| Ok(true))
    }

    pub fn delete_whole_known(
        path: &Path,
        last: Option<&OsStr>,
        known: &FolderIdentity,
    ) -> io::Result<()> {
        Self::delete_whole_if(path, last, |folder| {
            Ok(FolderIdentity::of_opened(folder)? == *known)
        })
    }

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

fn replaced(path: &Path) -> io::Error {
    refused(path, "is no longer the folder it was")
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
    use std::cell::RefCell;
    use std::path::PathBuf;

    use super::*;
    use crate::links::{link_directory, unlink_directory};

    type Act = Box<dyn FnMut(&Path)>;

    thread_local! {
        static BEFORE_EACH_DELETION: RefCell<Option<Act>> = const { RefCell::new(None) };
    }

    pub(super) fn about_to_delete(path: &Path) {
        BEFORE_EACH_DELETION.with_borrow_mut(|act| {
            if let Some(act) = act {
                act(path);
            }
        });
    }

    fn while_deleting<T>(act: impl FnMut(&Path) + 'static, delete: impl FnOnce() -> T) -> T {
        BEFORE_EACH_DELETION.set(Some(Box::new(act)));
        let deleted = delete();
        BEFORE_EACH_DELETION.set(None);
        deleted
    }

    const FILES: [&str; 6] = [
        "top/above/.git",
        "top/above/folder/.git",
        "top/above/folder/file",
        "top/above/folder/sub/file",
        "top/above/folder/sub/deep/file",
        "top/above/folder/sub/deep/other",
    ];

    fn plant_files_in(root: &Path) {
        for file in FILES {
            let file = root.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "kept").unwrap();
        }
    }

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

    #[test]
    fn a_folder_swapped_for_a_link_during_a_deletion_never_leads_it_outside() {
        let swapped = [
            "top",
            "top/above",
            "top/above/folder",
            "top/above/folder/sub",
            "top/above/folder/sub/deep",
        ];
        let mut swaps = [0; 5];
        for (swapped, swaps) in swapped.into_iter().zip(&mut swaps) {
            for step in 0..8 {
                let (_dir, real) = real_folder();
                let outside = real.join("outside");
                plant_files_in(&outside);
                plant_files_in(&real);
                let folder = real.join(swapped);
                let aside = outside.join("top/above/folder/aside");
                let (target, moved) = (outside.join(swapped), aside.clone());
                let mut now = 0;
                let swap = move |_: &Path| {
                    if now == step && std::fs::rename(&folder, &moved).is_ok() {
                        link_directory(&target, &folder).unwrap();
                    }
                    now += 1;
                };

                let deleted = while_deleting(swap, || {
                    Folder::delete_whole_at(
                        &real.join("top/above/folder"),
                        Some(OsStr::new(".git")),
                    )
                });

                let case = format!("{swapped} at step {step}: {deleted:?}");
                for file in FILES {
                    assert!(outside.join(file).exists(), "{file} is gone, {case}");
                }
                if aside.exists() {
                    *swaps += 1;
                }
            }
        }
        if cfg!(unix) {
            assert!(swaps.iter().all(|swaps| *swaps > 0), "{swaps:?}");
        }
    }

    #[test]
    fn the_file_to_delete_last_outlives_the_others() {
        let (_dir, real) = real_folder();
        plant_files_in(&real);
        let folder = real.join("top/above/folder");
        let last = folder.join(".git");
        let steps = std::rc::Rc::new(RefCell::new(Vec::new()));
        let seen = std::rc::Rc::clone(&steps);

        while_deleting(
            move |path| seen.borrow_mut().push(path.to_path_buf()),
            || Folder::delete_whole_at(&folder, last.file_name()),
        )
        .unwrap();

        assert_eq!(steps.borrow().last(), Some(&last));
        assert!(!real.join("top/above/folder").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_tree_deeper_than_the_files_a_program_may_open_is_deleted() {
        let (_dir, real) = real_folder();
        let name = OsStr::new("d");
        let mut deepest = Folder::at(&real).unwrap().new_folder(name).unwrap();
        for _ in 0..3000 {
            deepest = deepest.new_folder(name).unwrap();
        }
        drop(deepest);

        Folder::delete_whole_at(&real.join(name), None).unwrap();

        assert!(is_empty(&real));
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
