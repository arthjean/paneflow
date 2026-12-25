use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use paneflow_home::held::{Folder, Held};

use crate::budget::Budget;
use crate::rename::while_it_is_held;

const PREFIX: &str = ".paneflow-copy-";
const NAME_LENGTH: usize = PREFIX.len() + 32;

pub(crate) fn is_staging(name: &str) -> bool {
    name.len() == NAME_LENGTH
        && name.strip_prefix(PREFIX).is_some_and(|id| {
            id.bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
}

pub(crate) fn remove_tree(delete: impl Fn(bool) -> io::Result<()>) -> io::Result<()> {
    match delete(false) {
        Err(error)
            if !matches!(
                error.kind(),
                io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::OutOfMemory
            ) =>
        {
            while_it_is_held(|| delete(true))
        }
        deleted => deleted,
    }
}

pub fn remove_tree_counted(parent: &Folder, name: &OsStr, budget: &Arc<Budget>) -> io::Result<()> {
    remove_tree(|unlocking| {
        let share = budget.share().map_err(io::Error::other)?;
        parent.delete_whole_named_in(name, unlocking, &|bytes| share.take(bytes).is_ok())
    })
}

#[derive(Debug)]
pub(crate) struct Closed {
    parent: Arc<Folder>,
    name: OsString,
    noted: Option<PathBuf>,
}

#[derive(Debug)]
pub(crate) struct Staging {
    closed: Closed,
    folder: Arc<Folder>,
}

fn forget(noted: Option<&Path>) {
    if let Some(noted) = noted {
        let _ = fs::remove_file(noted);
    }
}

fn note(journal: &Path, id: &str, folder: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(journal)?;
    let noted = journal.join(id);
    fs::write(&noted, folder.as_os_str().as_encoded_bytes())?;
    Ok(noted)
}

#[cfg(unix)]
fn noted_folder(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;

    Some(std::ffi::OsString::from_vec(bytes).into())
}

#[cfg(not(unix))]
fn noted_folder(bytes: Vec<u8>) -> Option<PathBuf> {
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

impl Staging {
    pub(crate) fn beside(parent: Arc<Folder>, journal: Option<&Path>) -> io::Result<Self> {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let name = OsString::from(format!("{PREFIX}{id}"));
        let noted = journal
            .map(|journal| note(journal, &id, &parent.path().join(&name)))
            .transpose()?;
        let folder = parent
            .new_hidden_folder(&name)
            .and_then(|made| {
                drop(made);
                parent.movable_folder(&name)
            })
            .inspect_err(|_| forget(noted.as_deref()))?;
        Ok(Self {
            closed: Closed {
                parent,
                name,
                noted,
            },
            folder: Arc::new(folder),
        })
    }

    pub(crate) fn folder(&self) -> &Arc<Folder> {
        &self.folder
    }

    pub(crate) fn close(self) -> Closed {
        self.closed
    }
}

impl Closed {
    pub(crate) fn open(self) -> io::Result<Staging> {
        let folder = self.parent.movable_folder(&self.name)?;
        Ok(Staging {
            closed: self,
            folder: Arc::new(folder),
        })
    }
}

impl Drop for Closed {
    fn drop(&mut self) {
        match remove_tree(|unlocking| {
            self.parent
                .delete_whole_named_in(&self.name, unlocking, &|_| true)
        }) {
            Ok(()) => forget(self.noted.as_deref()),
            Err(error) => log::warn!(
                "paneflow-files: a folder of a copy that ended stays at {}: {error}",
                self.parent.path().join(&self.name).display()
            ),
        }
    }
}

pub fn left_behind(journal: &Path) -> Vec<PathBuf> {
    let noted = fs::read_dir(journal).into_iter().flatten().flatten();
    noted.map(|entry| entry.path()).collect()
}

pub fn sweep(left_behind: Vec<PathBuf>, budget: &Arc<Budget>) {
    for noted in left_behind {
        let Some(folder) = fs::read(&noted).ok().and_then(noted_folder) else {
            continue;
        };
        if let (Some(parent), Some(name)) = (folder.parent(), folder.file_name())
            && name.to_str().is_some_and(is_staging)
        {
            let Ok(Some(parent)) = Folder::to_write_in(parent) else {
                continue;
            };
            let is_a_folder = matches!(parent.kind_of(name), Ok(Some(Held::Folder)));
            if is_a_folder && let Err(error) = remove_tree_counted(&parent, name, budget) {
                log::warn!(
                    "paneflow-files: the folder of an interrupted copy stays at {}: {error}",
                    folder.display()
                );
                continue;
            }
        }
        let _ = fs::remove_file(noted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(folder: &Path) -> Arc<Folder> {
        Arc::new(crate::local::opened(folder).unwrap())
    }

    #[test]
    fn a_copy_cut_by_a_crash_is_swept_at_the_next_start_and_nothing_else_is() {
        let folder = tempfile::tempdir().unwrap();
        let journal = folder.path().join("journal");
        let staging = Staging::beside(opened(folder.path()), Some(&journal)).unwrap();
        let left = staging.folder().path().to_path_buf();
        fs::create_dir(left.join("tree")).unwrap();
        fs::write(left.join("tree/half"), "ha").unwrap();
        #[cfg(unix)]
        fs::set_permissions(
            left.join("tree"),
            std::os::unix::fs::PermissionsExt::from_mode(0o500),
        )
        .unwrap();
        std::mem::forget(staging);

        let mine = folder.path().join("mine");
        fs::create_dir(&mine).unwrap();
        fs::write(mine.join("file"), "kept").unwrap();
        fs::write(journal.join("forged"), mine.as_os_str().as_encoded_bytes()).unwrap();
        let away = folder
            .path()
            .join("unplugged")
            .join(left.file_name().unwrap());
        fs::write(journal.join("away"), away.as_os_str().as_encoded_bytes()).unwrap();

        sweep(left_behind(&journal), &Arc::default());
        assert!(!left.exists());
        assert_eq!(fs::read(mine.join("file")).unwrap(), b"kept");
        let kept: Vec<_> = fs::read_dir(&journal)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(kept, ["away"]);
    }

    #[test]
    fn a_staging_folder_leaves_with_its_copy() {
        let folder = tempfile::tempdir().unwrap();
        let journal = folder.path().join("journal");
        let staging = Staging::beside(opened(folder.path()), Some(&journal)).unwrap();
        let name = staging.folder().path().file_name().unwrap().to_owned();
        assert!(is_staging(name.to_str().unwrap()));
        assert!(!is_staging(".paneflow-copy-notes"));
        drop(staging);
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&journal).unwrap().count(), 0);
    }
}
