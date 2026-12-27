use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use paneflow_home::held::{Folder, Held};

use crate::budget::Budget;
use crate::local::{opened, shown};
use crate::names::check_name;
use crate::problem::Problem;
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

fn sync_tree(folder: &Folder, is_kept: &dyn Fn() -> bool) -> io::Result<()> {
    for name in folder.list()?.iter() {
        if !is_kept() {
            return Ok(());
        }
        let synced = match folder.kind_of(name) {
            Ok(Some(Held::Folder)) => folder
                .movable_folder(name)
                .and_then(|folder| sync_tree(&folder, is_kept)),
            _ => folder.sync_file(name),
        };
        if let Err(error) = synced {
            log::debug!("paneflow-files: a received entry is not synced: {error}");
        }
    }
    folder.sync()
}

#[derive(Debug)]
pub struct Closed {
    parent: Arc<Folder>,
    name: OsString,
    noted: Option<PathBuf>,
    stays: AtomicBool,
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
                stays: AtomicBool::new(false),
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
    pub fn left_in(home: &Path, journal: &Path, id: &str) -> Result<Option<Self>, Problem> {
        let name = format!("{PREFIX}{id}");
        if !is_staging(&name) {
            return Ok(None);
        }
        let parent = opened(home)?;
        let name = OsString::from(name);
        let kind = parent
            .kind_of(&name)
            .map_err(|error| Problem::of(&error, &shown(&parent.path().join(&name))))?;
        Ok((kind == Some(Held::Folder)).then(|| Self {
            parent: Arc::new(parent),
            name,
            noted: Some(journal.join(id)),
            stays: AtomicBool::new(true),
        }))
    }

    pub(crate) fn tree(&self) -> io::Result<Folder> {
        self.parent.movable_folder(&self.name)
    }

    pub fn names(&self) -> Result<Vec<OsString>, Problem> {
        self.tree()
            .and_then(|folder| folder.names())
            .map_err(|error| Problem::of(&error, &shown(&self.parent.path().join(&self.name))))
    }

    pub(crate) fn holding(&self, name: &str) -> Result<Option<(Folder, Held)>, Problem> {
        if check_name(name).is_err() {
            return Ok(None);
        }
        let failed =
            |error: io::Error| Problem::of(&error, &shown(&self.parent.path().join(&self.name)));
        let folder = self.tree().map_err(failed)?;
        let kind = folder.kind_of(OsStr::new(name)).map_err(failed)?;
        Ok(kind.map(|kind| (folder, kind)))
    }

    pub fn sync(&self) -> io::Result<bool> {
        sync_tree(&self.tree()?, &|| self.stays())?;
        if !self.stays() {
            return Ok(false);
        }
        if let Some(journal) = self.noted.as_deref().and_then(Path::parent) {
            Folder::led_to(journal)?.sync()?;
        }
        self.parent.sync()?;
        Ok(true)
    }

    pub fn id(&self) -> &str {
        let name = self.name.to_str().unwrap_or_default();
        name.strip_prefix(PREFIX).unwrap_or_default()
    }

    pub fn stay(&self, stays: bool) {
        self.stays.store(stays, Ordering::Release);
    }

    pub fn stays(&self) -> bool {
        self.stays.load(Ordering::Acquire)
    }

    pub(crate) fn open(self) -> io::Result<Staging> {
        let folder = self.tree()?;
        Ok(Staging {
            closed: self,
            folder: Arc::new(folder),
        })
    }
}

impl Drop for Closed {
    fn drop(&mut self) {
        if *self.stays.get_mut() {
            return;
        }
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
    fn a_staging_folder_that_stays_is_found_again_by_its_id_alone() {
        let folder = tempfile::tempdir().unwrap();
        let journal = folder.path().join("journal");
        let staging = Staging::beside(opened(folder.path()), Some(&journal)).unwrap();
        fs::write(staging.folder().path().join("file"), "kept").unwrap();
        let closed = staging.close();
        let id = closed.id().to_owned();
        closed.stay(true);
        drop(closed);
        let found = |id: &str| Closed::left_in(folder.path(), &journal, id).unwrap();
        let again = found(&id).unwrap();
        assert!(matches!(
            again.holding("file").unwrap(),
            Some((_, Held::Other))
        ));
        for other in ["", "..", "../file", "missing"] {
            assert!(again.holding(other).unwrap().is_none(), "{other}");
        }
        fs::create_dir(folder.path().join("mine")).unwrap();
        for other in ["", "../mine", "mine", &"0".repeat(32)] {
            assert!(found(other).is_none(), "{other}");
        }
        again.stay(false);
        drop(again);
        assert!(found(&id).is_none());
        assert_eq!(fs::read_dir(&journal).unwrap().count(), 0);
    }

    #[test]
    fn the_sync_of_a_folder_ends_as_soon_as_nobody_keeps_it() {
        let folder = tempfile::tempdir().unwrap();
        let staging = Staging::beside(opened(folder.path()), None).unwrap();
        for file in ["a", "b", "c"] {
            fs::write(staging.folder().path().join(file), file).unwrap();
        }
        let closed = staging.close();
        closed.stay(true);
        assert!(closed.sync().unwrap());
        closed.stay(false);
        assert!(!closed.sync().unwrap());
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
