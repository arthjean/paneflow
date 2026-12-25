use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use paneflow_config::schema::SessionId;
use paneflow_files::{Budget, remove_tree_counted};
use paneflow_home::held::Folder;

const MOST_BATCHES: usize = 1000;
const ROOT: &str = "terminal-files";

fn folder_of(parent: &Folder, name: &OsStr) -> io::Result<Folder> {
    match parent.new_private_folder(name) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => parent.movable_folder(name),
        made => made,
    }
}

pub(super) struct Root {
    home: PathBuf,
    run: OsString,
}

impl Root {
    pub(super) fn of(home: &Path) -> Self {
        Self {
            home: std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf()),
            run: uuid::Uuid::new_v4().simple().to_string().into(),
        }
    }

    pub(super) fn left_by_an_earlier_server(&self) -> Vec<PathBuf> {
        let runs = std::fs::read_dir(self.home.join(ROOT));
        runs.into_iter()
            .flatten()
            .flatten()
            .filter(|run| run.file_name() != self.run)
            .map(|run| run.path())
            .collect()
    }

    fn opened(&self) -> io::Result<Folder> {
        let home = Folder::at(&self.home)?;
        folder_of(&folder_of(&home, OsStr::new(ROOT))?, &self.run)
    }

    pub(super) fn new_folder(
        &self,
        session: &SessionId,
        budget: Arc<Budget>,
    ) -> io::Result<KeptFolder> {
        let parent = folder_of(&self.opened()?, OsStr::new(session.as_str()))?;
        let name = OsString::from(uuid::Uuid::new_v4().simple().to_string());
        drop(parent.new_private_folder(&name)?);
        let folder = parent.movable_folder(&name)?;
        Ok(KeptFolder {
            parent,
            name,
            folder,
            budget,
            kept: AtomicBool::new(false),
        })
    }

    pub(super) fn forget(&self, session: &SessionId, budget: &Arc<Budget>) {
        let folder = self.home.join(ROOT).join(&self.run).join(session.as_str());
        remove(&folder, budget);
    }
}

fn remove_folder(folder: &Path, budget: &Arc<Budget>) -> io::Result<()> {
    let (Some(parent), Some(name)) = (folder.parent(), folder.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    remove_tree_counted(&Folder::at(parent)?, name, budget)
}

pub(super) fn remove(folder: &Path, budget: &Arc<Budget>) {
    if let Err(error) = remove_folder(folder, budget)
        && error.kind() != io::ErrorKind::NotFound
    {
        log::warn!(
            "paneflow-host: files sent to a terminal stay at {}: {error}",
            folder.display()
        );
    }
}

pub(super) struct KeptFolder {
    parent: Folder,
    name: OsString,
    folder: Folder,
    budget: Arc<Budget>,
    kept: AtomicBool,
}

impl KeptFolder {
    pub(super) fn folder(&self) -> &Folder {
        &self.folder
    }

    pub(super) fn keep(&self) {
        self.kept.store(true, Ordering::Release);
    }
}

impl Drop for KeptFolder {
    fn drop(&mut self) {
        if !self.kept.load(Ordering::Acquire)
            && let Err(error) = remove_tree_counted(&self.parent, &self.name, &self.budget)
        {
            log::warn!(
                "paneflow-host: a part of files sent to a terminal stays at {}: {error}",
                self.folder.path().display()
            );
        }
    }
}

#[derive(Default)]
pub(super) struct Kept(Mutex<VecDeque<(PathBuf, u64)>>);

impl Kept {
    pub(super) fn add(&self, folder: PathBuf, size: u64, most: u64, budget: &Arc<Budget>) {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        kept.push_back((folder, size));
        let mut held: u64 = kept.iter().map(|(_, size)| *size).sum();
        while kept.len() > 1 && (held > most || kept.len() > MOST_BATCHES) {
            if let Some((oldest, size)) = kept.pop_front() {
                remove(&oldest, budget);
                held -= size;
            }
        }
    }
}
