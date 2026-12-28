use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use super::{ANY_ROOM, Folder, Room, replaced};
use crate::FolderIdentity;

const MARK_LENGTH: usize = 16;

type Mark = [u8; MARK_LENGTH];

pub(super) type FileCheck<'a> = &'a mut dyn FnMut(&Path, &FileState) -> io::Result<()>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FileState {
    pub(super) kind: u64,
    pub(super) size: u64,
    pub(super) written: i128,
    pub(super) changed: Option<i128>,
    pub(super) file: u128,
}

pub(super) struct Walk<'a> {
    pub(super) unlocking: bool,
    pub(super) room: Room<'a>,
    #[cfg(unix)]
    pub(super) same_mount: bool,
    pub(super) deletes: bool,
    pub(super) check: Option<FileCheck<'a>>,
}

impl Walk<'_> {
    pub(super) fn to_delete() -> Self {
        Self {
            unlocking: false,
            room: ANY_ROOM,
            #[cfg(unix)]
            same_mount: false,
            deletes: true,
            check: None,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct KnownFiles {
    marks: BTreeSet<Mark>,
}

impl KnownFiles {
    pub fn to_bytes(&self) -> Vec<u8> {
        self.marks.iter().flatten().copied().collect()
    }

    pub fn from_bytes(bytes: &[u8]) -> Self {
        let (marks, _) = bytes.as_chunks::<MARK_LENGTH>();
        Self {
            marks: marks.iter().copied().collect(),
        }
    }

    pub fn leave_out(&mut self, name: &str, called: &str) {
        self.marks.insert(mark_of_any(called, name));
    }

    pub fn add_files_in(&mut self, folder: &Folder, called: &str) -> io::Result<()> {
        folder.see_each_file(&mut |path, state| {
            self.marks
                .insert(mark_of(folder.path(), called, path, state));
            Ok(())
        })
    }

    pub fn first_unknown_in(&self, folder: &Folder, called: &str) -> io::Result<Option<PathBuf>> {
        let mut unknown = None;
        let walked = folder.see_each_file(&mut |path, state| {
            self.check(folder.path(), called, path, state)
                .inspect_err(|_| unknown = Some(path.to_path_buf()))
        });
        match unknown {
            Some(unknown) => Ok(Some(unknown)),
            None => walked.map(|()| None),
        }
    }

    fn check(&self, root: &Path, called: &str, path: &Path, state: &FileState) -> io::Result<()> {
        let is_left_out = path.parent() == Some(root)
            && path
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| self.marks.contains(&mark_of_any(called, name)));
        let had_other_names = FileState {
            changed: None,
            ..*state
        };
        let is_as_it_was = [state, &had_other_names]
            .iter()
            .any(|state| self.marks.contains(&mark_of(root, called, path, state)));
        if is_left_out || is_as_it_was {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} changed after its folder was saved", super::shown(path)),
        ))
    }
}

pub fn is_unknown(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::InvalidData
}

fn mark_of_any(called: &str, name: &str) -> Mark {
    let mut digest = Sha256::new();
    digest.update(format!("{called}\0any\0{name}"));
    let mut mark = Mark::default();
    mark.copy_from_slice(&digest.finalize()[..MARK_LENGTH]);
    mark
}

fn mark_of(root: &Path, called: &str, path: &Path, state: &FileState) -> Mark {
    let from_root = path.as_os_str().as_encoded_bytes();
    let from_root = from_root.get(root.as_os_str().len()..).unwrap_or(from_root);
    let mut digest = Sha256::new();
    digest.update(called);
    digest.update([0]);
    digest.update(from_root);
    digest.update([0]);
    digest.update(state.kind.to_le_bytes());
    digest.update(state.size.to_le_bytes());
    digest.update(state.written.to_le_bytes());
    digest.update([u8::from(state.changed.is_some())]);
    digest.update(state.changed.unwrap_or_default().to_le_bytes());
    digest.update(state.file.to_le_bytes());
    let mut mark = Mark::default();
    mark.copy_from_slice(&digest.finalize()[..MARK_LENGTH]);
    mark
}

impl Folder {
    fn see_each_file(&self, see: FileCheck) -> io::Result<()> {
        self.walk(&mut Walk {
            deletes: false,
            check: Some(see),
            ..Walk::to_delete()
        })
    }

    pub fn known_folder(&self, name: &OsStr, known: &FolderIdentity) -> io::Result<Self> {
        let folder = self.movable_folder(name)?;
        if folder.identity()? != *known {
            return Err(replaced(folder.path()));
        }
        Ok(folder)
    }

    pub fn delete_file_among(
        &self,
        name: &OsStr,
        files: &KnownFiles,
        called: &str,
    ) -> io::Result<()> {
        self.delete_file_if(name, &mut |path, state| {
            files.check(self.path(), called, path, state)
        })
    }

    pub fn delete_whole_among(
        &self,
        name: &OsStr,
        known: &FolderIdentity,
        files: &KnownFiles,
        called: &str,
    ) -> io::Result<()> {
        if cfg!(unix) {
            let _ = self.unlock(name);
        }
        let Some(folder) = self.known_to_delete(name, known)? else {
            return Ok(());
        };
        let root = folder.path().to_path_buf();
        self.delete_opened_in(
            folder,
            &mut Walk {
                unlocking: cfg!(unix),
                check: Some(&mut |path, state| files.check(&root, called, path, state)),
                ..Walk::to_delete()
            },
        )
    }
}
