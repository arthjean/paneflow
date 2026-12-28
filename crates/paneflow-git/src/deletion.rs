use std::{
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use paneflow_home::{
    FolderIdentity,
    held::{Folder, InUse, KnownFiles, is_unknown},
};

use crate::{pointers, private_config::printed};

const SET_ASIDE: &str = ".paneflow-removed-";
const REMOVED: &str = "worktree";
const PROOF: &str = "paneflow-renamed";
const GIT_DIRECTORY: &str = "paneflow-git-directory";
const SAVED: &str = "paneflow-saved";
const SETTINGS_NO_SNAPSHOT_HOLDS: &str = "config.worktree";
const HEAD: &str = "HEAD";
const PLACE: &str = "gitdir";
const NEXT_PLACE: &str = "gitdir.paneflow";
const LONGEST_PROOF: u64 = 256;
const LONGEST_LIST: u64 = 1 << 30;
const ATTEMPTS: usize = 6;
const RETRY_DELAY: Duration = Duration::from_millis(250);

const NAMES_TO_TRY: usize = 1000;

pub(crate) fn delete_folder(folder: &Path) -> io::Result<()> {
    Folder::delete_whole_at(folder)
}

fn retried(act: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    crate::worktree::retry_while_held(ATTEMPTS, RETRY_DELAY, act)
}

pub(crate) fn files_of(checkout: &Path, git_dir: &Path) -> io::Result<KnownFiles> {
    let mut files = KnownFiles::default();
    files.add_files_in(&Folder::at(checkout)?, REMOVED)?;
    files.add_files_in(&Folder::at(git_dir)?, GIT_DIRECTORY)?;
    files.leave_out(SETTINGS_NO_SNAPSHOT_HOLDS, GIT_DIRECTORY);
    Ok(files)
}

#[derive(Debug)]
pub(crate) struct GitDirectory {
    folder: PathBuf,
    name: OsString,
    identity: FolderIdentity,
}

impl GitDirectory {
    pub(crate) fn at(path: &Path, identity: FolderIdentity) -> io::Result<Self> {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        Ok(Self {
            folder: parent.to_path_buf(),
            name: name.to_os_string(),
            identity,
        })
    }

    fn opened(&self) -> io::Result<Folder> {
        Folder::at(&self.folder)?.known_folder(&self.name, &self.identity)
    }

    pub(crate) fn refuse_unsaved_files(&self, files: &KnownFiles) -> io::Result<()> {
        let folder = self.opened()?;
        refuse_unknown_files_in(&folder, files, GIT_DIRECTORY, " in its Git directory")
    }

    fn stop_answering(&self, files: &KnownFiles) -> io::Result<()> {
        retried(|| {
            self.opened()?
                .delete_file_among(HEAD.as_ref(), files, GIT_DIRECTORY)
        })
    }

    pub(crate) fn register_at(&self, worktree: &Path) -> io::Result<()> {
        let folder = self.opened()?;
        delete_if_there(&folder, NEXT_PLACE)?;
        let place = [&printed(worktree)[..], b"/.git\n"].concat();
        let next = folder.new_file(NEXT_PLACE.as_ref(), &place)?;
        folder
            .publish(&next, PLACE.as_ref(), true)
            .inspect_err(|_| {
                let _ = folder.discard(&next);
            })
    }

    pub(crate) fn delete_if_saved(&self, files: &KnownFiles) -> io::Result<()> {
        match self.refuse_unsaved_files(files) {
            Err(error) if is_about_unsaved_work(&error) => Ok(()),
            checked => checked.and_then(|()| self.delete(files)),
        }
    }

    fn delete(&self, files: &KnownFiles) -> io::Result<()> {
        retried(|| {
            Folder::at(&self.folder)?.delete_whole_among(
                &self.name,
                &self.identity,
                files,
                GIT_DIRECTORY,
            )
        })
    }
}

#[derive(Debug)]
pub(crate) enum Kept {
    Whole(io::Error),
    InPart(io::Error),
}

pub(crate) struct Left {
    pub(crate) set_aside: Vec<SetAside>,
    pub(crate) cleared_some: bool,
}

#[derive(Debug)]
pub(crate) struct SetAside {
    parent: Folder,
    name: OsString,
    identity: FolderIdentity,
    checkout: FolderIdentity,
}

impl SetAside {
    pub(crate) fn take(
        checkout: &Path,
        known: &FolderIdentity,
        git_dir: &FolderIdentity,
        files: &KnownFiles,
    ) -> io::Result<Self> {
        let (Some(parent), Some(name)) = (checkout.parent(), checkout.file_name()) else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let parent = Folder::at(parent)?;
        let (aside, inside) = new_private_folder_in(&parent)?;
        let set_aside = Self {
            identity: inside.identity()?,
            checkout: *known,
            name: aside,
            parent,
        };
        let proof = format!("{} {known}", set_aside.identity);
        let renamed = inside
            .new_file(SAVED.as_ref(), &files.to_bytes())
            .and_then(|_| inside.new_file(GIT_DIRECTORY.as_ref(), git_dir.to_string().as_bytes()))
            .and_then(|_| inside.new_file(PROOF.as_ref(), proof.as_bytes()))
            .and_then(|_| {
                set_aside
                    .parent
                    .rename_known(name, known, &inside, REMOVED.as_ref())
            });
        drop(inside);
        if let Err(error) = renamed {
            let _ = set_aside.delete_what_proves_it();
            return Err(error);
        }
        Ok(set_aside)
    }

    pub(crate) fn left_in(parent: &Path) -> Result<Left, String> {
        let mut left = Left {
            set_aside: Vec::new(),
            cleared_some: false,
        };
        for entry in pointers::folder_entries(parent)? {
            let Some(name) = entry.file_name().filter(|name| is_a_name_it_takes(name)) else {
                continue;
            };
            match Self::proven_at(parent, name) {
                Ok(Some(found)) => left.set_aside.push(found),
                Ok(None) => match Self::clear_one_never_filled(parent, name) {
                    Ok(cleared) => left.cleared_some |= cleared,
                    Err(error) => log::warn!("git: an empty folder is left: {error}"),
                },
                Err(error) => log::warn!("git: a removed worktree is left as it is: {error}"),
            }
        }
        Ok(left)
    }

    fn clear_one_never_filled(parent: &Path, name: &OsStr) -> io::Result<bool> {
        let parent = Folder::at(parent)?;
        let inside = parent.movable_folder(name)?;
        let identity = inside.identity()?;
        if !delete_the_proof_in(&inside)? {
            return Ok(false);
        }
        drop(inside);
        parent.delete_known_if_empty(name, &identity).map(|()| true)
    }

    fn proven_at(parent: &Path, name: &OsStr) -> io::Result<Option<Self>> {
        let parent = Folder::at(parent)?;
        let inside = parent.folder(name)?;
        let Some(proof) = inside.read(PROOF.as_ref(), LONGEST_PROOF)? else {
            return Ok(None);
        };
        let proof = String::from_utf8_lossy(&proof);
        let identities = proof
            .split_once(' ')
            .and_then(|(itself, checkout)| Some((itself.parse().ok()?, checkout.parse().ok()?)));
        let itself = inside.identity()?;
        drop(inside);
        Ok(identities
            .filter(|(named, _)| *named == itself)
            .map(|(identity, checkout)| Self {
                parent,
                name: name.to_os_string(),
                identity,
                checkout,
            }))
    }

    pub(crate) fn path(&self) -> PathBuf {
        self.parent.path().join(&self.name)
    }

    pub(crate) fn checkout_path(&self) -> PathBuf {
        self.path().join(REMOVED)
    }

    pub(crate) fn is_reached_by(&self, path: &Path) -> bool {
        let folder_at = |path: &Path| pointers::look(path, FolderIdentity::of).ok();
        let is_one_of_its_folders = folder_at(path).is_some_and(|found| {
            [self.path(), self.checkout_path()]
                .iter()
                .any(|own| folder_at(own) == Some(found))
        });
        is_one_of_its_folders
            || pointers::canonical(&self.path()).is_ok_and(|private| {
                pointers::canonical(path).is_ok_and(|real| real.starts_with(private))
            })
    }

    pub(crate) fn was_in(&self) -> &Path {
        self.parent.path()
    }

    pub(crate) fn saved_files(&self) -> io::Result<KnownFiles> {
        let listed = self.inside()?.read(SAVED.as_ref(), LONGEST_LIST)?;
        Ok(KnownFiles::from_bytes(&listed.unwrap_or_default()))
    }

    pub(crate) fn put_back(&self, name: &OsStr) -> io::Result<()> {
        let inside = self.inside()?;
        retried(|| inside.rename_known(REMOVED.as_ref(), &self.checkout, &self.parent, name))?;
        drop(inside);
        if let Err(error) = self.delete_what_proves_it() {
            log::warn!("git: an empty folder is left: {error}");
        }
        Ok(())
    }

    pub(crate) fn delete_what_is_saved(
        &self,
        git_dir: Option<&GitDirectory>,
        files: &KnownFiles,
    ) -> Result<(), Kept> {
        self.refuse_unsaved_files(files)
            .and_then(|()| match git_dir {
                Some(git_dir) => git_dir
                    .refuse_unsaved_files(files)
                    .and_then(|()| git_dir.stop_answering(files)),
                None => Ok(()),
            })
            .map_err(Kept::Whole)?;
        #[cfg(test)]
        crate::hardening::act_as_a_live_pane(crate::hardening::Moment::BeforeTheGitDirectoryGoes);
        if let Some(git_dir) = git_dir {
            git_dir.delete(files).map_err(Kept::InPart)?;
        }
        self.forget_the_git_directory().map_err(Kept::InPart)?;
        #[cfg(test)]
        crate::hardening::act_as_a_live_pane(crate::hardening::Moment::BeforeTheFilesGo);
        retried(|| self.delete(files)).map_err(Kept::InPart)
    }

    fn refuse_unsaved_files(&self, files: &KnownFiles) -> io::Result<()> {
        let inside = self.inside()?;
        if !self.holds_the_checkout(&inside)? {
            return Ok(());
        }
        let checkout = inside.known_folder(REMOVED.as_ref(), &self.checkout)?;
        refuse_unknown_files_in(&checkout, files, REMOVED, "")
    }

    fn inside(&self) -> io::Result<Folder> {
        let inside = self.parent.folder(&self.name)?;
        if inside.identity()? == self.identity {
            Ok(inside)
        } else {
            Err(io::Error::other(format!(
                "{} is no longer the folder it was",
                self.path().display()
            )))
        }
    }

    pub(crate) fn git_directory_to_delete(&self) -> io::Result<Option<FolderIdentity>> {
        let inside = self.inside()?;
        if !self.holds_the_checkout(&inside)? {
            return Ok(None);
        }
        let named = inside.read(GIT_DIRECTORY.as_ref(), LONGEST_PROOF)?;
        Ok(named.and_then(|named| String::from_utf8_lossy(&named).parse().ok()))
    }

    fn holds_the_checkout(&self, inside: &Folder) -> io::Result<bool> {
        match inside.movable_folder(REMOVED.as_ref()) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            found => Ok(found?.identity()? == self.checkout),
        }
    }

    fn forget_the_git_directory(&self) -> io::Result<()> {
        delete_if_there(&self.inside()?, GIT_DIRECTORY)
    }

    fn delete(&self, files: &KnownFiles) -> io::Result<()> {
        let inside = self.inside()?;
        if self.holds_the_checkout(&inside)? {
            inside.delete_whole_among(REMOVED.as_ref(), &self.checkout, files, REMOVED)?;
        }
        drop(inside);
        self.delete_what_proves_it()
    }

    fn delete_what_proves_it(&self) -> io::Result<()> {
        let inside = self.inside()?;
        if !delete_the_proof_in(&inside)? {
            return Err(io::Error::other(format!(
                "{} holds something else",
                self.path().display()
            )));
        }
        drop(inside);
        self.parent
            .delete_known_if_empty(&self.name, &self.identity)
    }
}

fn refuse_unknown_files_in(
    folder: &Folder,
    files: &KnownFiles,
    called: &str,
    where_it_is: &str,
) -> io::Result<()> {
    let Some(unsaved) = files.first_unknown_in(folder, called)? else {
        return Ok(());
    };
    let shown = unsaved.strip_prefix(folder.path()).unwrap_or(&unsaved);
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "{}{where_it_is} changed after it was saved",
            shown.display()
        ),
    ))
}

pub(crate) fn is_about_unsaved_work(error: &io::Error) -> bool {
    is_unknown(error)
}

fn delete_the_proof_in(folder: &Folder) -> io::Result<bool> {
    const WRITTEN_LAST_FIRST: [&str; 3] = [PROOF, GIT_DIRECTORY, SAVED];
    let is_of_the_proof = |name: &OsString| WRITTEN_LAST_FIRST.iter().any(|file| name == file);
    if !folder.names()?.iter().all(is_of_the_proof) {
        return Ok(false);
    }
    for file in WRITTEN_LAST_FIRST {
        delete_if_there(folder, file)?;
    }
    Ok(true)
}

fn new_private_folder_in(parent: &Folder) -> io::Result<(OsString, Folder)> {
    let mut number = 0;
    loop {
        let name = OsString::from(format!("{SET_ASIDE}{number}"));
        match parent.new_private_folder(&name) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && number < NAMES_TO_TRY => {
                number += 1;
            }
            made => return made.map(|folder| (name, folder)),
        }
    }
}

fn delete_if_there(folder: &Folder, name: &str) -> io::Result<()> {
    match folder.delete_file(name.as_ref()) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        deleted => deleted,
    }
}

fn is_a_name_it_takes(name: &OsStr) -> bool {
    let number = name.to_str().and_then(|name| name.strip_prefix(SET_ASIDE));
    number.is_some_and(|number| {
        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
    })
}

#[derive(Debug)]
pub(crate) struct NotRemoved {
    pub(crate) why: String,
    pub(crate) in_use: Option<InUse>,
    pub(crate) may_pass: bool,
    pub(crate) is_gone: bool,
}

impl From<String> for NotRemoved {
    fn from(why: String) -> Self {
        Self {
            why,
            in_use: None,
            may_pass: false,
            is_gone: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_goes_whole_and_what_its_links_lead_to_stays() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let folder = real.join("folder");
        let outside = real.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("kept"), "").unwrap();
        for number in 0..2000 {
            let inside = folder.join(format!("{}", number % 7));
            std::fs::create_dir_all(&inside).unwrap();
            std::fs::write(inside.join(format!("a-file-{number}")), "").unwrap();
        }
        let read_only = folder.join("read-only");
        std::fs::write(&read_only, "").unwrap();
        let mut permissions = read_only.metadata().unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&read_only, permissions).unwrap();
        let target = crate::repo::strip_verbatim_prefix(outside.clone());
        paneflow_home::links::link_directory(&target, &folder.join("0/link")).unwrap();

        delete_folder(&folder).unwrap();

        assert!(!folder.exists());
        assert!(outside.join("kept").exists());
        delete_folder(&folder).unwrap();
    }

    #[test]
    fn a_folder_reached_through_a_link_is_not_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let outside = real.join("outside");
        std::fs::create_dir_all(outside.join("named")).unwrap();
        let target = crate::repo::strip_verbatim_prefix(outside.clone());
        paneflow_home::links::link_directory(&target, &real.join("link")).unwrap();

        for folder in [real.join("link"), real.join("link/named")] {
            let error = delete_folder(&folder).unwrap_err().to_string();
            assert!(error.contains("leads to another folder"), "{error}");
        }

        assert!(outside.join("named").exists());
    }
}
