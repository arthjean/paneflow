use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{File, Metadata};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use paneflow_home::StagedWrite;

use crate::hardening::listed_folders;
use crate::work_tree::{Way, shown};
use paneflow_home::held::{Folder, NewFile};

#[derive(Debug)]
pub enum Refusal {
    LeadsOut(String),
    Io(io::Error),
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LeadsOut(reason) => formatter.write_str(reason),
            Self::Io(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for Refusal {}

impl From<io::Error> for Refusal {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

enum Stage {
    ByPath(StagedWrite),
    InItsFolder(Temporary),
}

pub struct Staged(Stage);

impl Staged {
    pub fn metadata(&self) -> io::Result<Metadata> {
        match &self.0 {
            Stage::ByPath(staged) => staged.metadata(),
            Stage::InItsFolder(temporary) => temporary.file().metadata(),
        }
    }

    pub fn commit(&mut self) -> io::Result<()> {
        match &mut self.0 {
            Stage::ByPath(staged) => staged.commit(),
            Stage::InItsFolder(temporary) => temporary.replace(),
        }
    }
}

struct Temporary {
    folder: Folder,
    file: NewFile,
    name: OsString,
    in_place: bool,
}

impl Temporary {
    fn in_a(folder: Folder, name: &OsStr) -> io::Result<Self> {
        loop {
            let temporary = OsString::from(paneflow_home::temporary_name_for(name));
            match folder.new_private_file(&temporary) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                file => {
                    return Ok(Self {
                        file: file?,
                        folder,
                        name: name.to_os_string(),
                        in_place: false,
                    });
                }
            }
        }
    }

    fn file(&self) -> &File {
        self.file.file()
    }

    fn replace(&mut self) -> io::Result<()> {
        if !self.in_place {
            self.folder.publish(&self.file, &self.name, true)?;
            self.in_place = true;
        }
        Ok(())
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        if !self.in_place {
            let _ = self.folder.discard(&self.file);
        }
    }
}

pub fn refuse_a_way_out(path: &Path) -> Result<(), String> {
    real_path_in_a_restricted_folder(path).map(drop)
}

pub fn stage_write(path: &Path, contents: &[u8]) -> Result<Staged, Refusal> {
    let Some(real) = real_path_in_a_restricted_folder(path).map_err(Refusal::LeadsOut)? else {
        let staged = paneflow_home::stage_write(path, contents)?;
        return Ok(Staged(Stage::ByPath(staged)));
    };
    let (Some(folder), Some(name)) = (real.parent(), real.file_name()) else {
        return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
    };
    let is_a_link = path
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.file_type().is_symlink());
    if is_a_link && real.symlink_metadata().is_err() {
        return Err(io::Error::from(io::ErrorKind::NotFound).into());
    }
    #[cfg(test)]
    crate::hardening::act_as_a_live_pane(crate::hardening::Moment::BeforeTheFolderIsOpened);
    let folder = opened_where_it_says(folder)?;
    #[cfg(test)]
    crate::hardening::act_as_a_live_pane(crate::hardening::Moment::BeforeTheFileIsWritten);
    let existing = folder.metadata_of(name)?;
    if let Some(existing) = &existing {
        if !existing.is_file() {
            return Err(paneflow_home::not_regular_file(&real).into());
        }
        if cfg!(windows) && existing.permissions().readonly() {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
        }
    }
    let temporary = Temporary::in_a(folder, name)?;
    paneflow_home::fill_temporary(temporary.file(), contents, existing.as_ref())?;
    temporary
        .file()
        .set_modified(std::time::SystemTime::now())?;
    Ok(Staged(Stage::InItsFolder(temporary)))
}

fn opened_where_it_says(folder: &Path) -> Result<Folder, Refusal> {
    Folder::to_write_in(folder)?.ok_or_else(|| {
        Refusal::LeadsOut(format!(
            "A sandboxed pane can write in {}, and that folder changed while Paneflow checked it. Try again.",
            shown(folder)
        ))
    })
}

fn make_folder(folder: &Path) -> Result<(), Refusal> {
    #[cfg(test)]
    crate::hardening::act_as_a_live_pane(crate::hardening::Moment::BeforeTheFolderIsOpened);
    let mut missing = Vec::new();
    let mut at = folder;
    let mut held = loop {
        match (opened_where_it_says(at), at.parent(), at.file_name()) {
            (Err(Refusal::Io(error)), Some(parent), Some(name))
                if error.kind() == io::ErrorKind::NotFound =>
            {
                missing.push(name);
                at = parent;
            }
            (opened, ..) => break opened?,
        }
    };
    while let Some(name) = missing.pop() {
        held = held.folder_made_if_missing(name)?;
    }
    Ok(())
}

fn read_file(path: &Path) -> Result<Vec<u8>, Refusal> {
    let Some(real) = real_path_in_a_restricted_folder(path).map_err(Refusal::LeadsOut)? else {
        return Ok(std::fs::read(path)?);
    };
    let (Some(folder), Some(name)) = (real.parent(), real.file_name()) else {
        return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
    };
    let mut file = opened_where_it_says(folder)?.to_read(name)?;
    if !file.metadata()?.is_file() {
        return Err(paneflow_home::not_regular_file(&real).into());
    }
    let mut contents = Vec::new();
    file.read_to_end(&mut contents)?;
    Ok(contents)
}

pub fn write_file(path: &Path, contents: &[u8]) -> Result<(), Refusal> {
    refuse_a_way_out(path).map_err(Refusal::LeadsOut)?;
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        match real_path_in_a_restricted_folder(parent).map_err(Refusal::LeadsOut)? {
            Some(real) => make_folder(&real)?,
            None => std::fs::create_dir_all(parent)?,
        }
    }
    Ok(stage_write(path, contents)?.commit()?)
}

pub fn copy_file(from: &Path, to: &Path) -> Result<(), Refusal> {
    if real_path_in_a_restricted_folder(to)
        .map_err(Refusal::LeadsOut)?
        .is_some()
    {
        return write_file(to, &read_file(from)?);
    }
    std::fs::copy(from, to)?;
    Ok(())
}

pub fn delete_canceled_clone(destination: &Path) -> Result<(), String> {
    let deleted = match real_path_in_a_restricted_folder(destination)? {
        Some(real) => crate::deletion::delete_folder(&real, None),
        None => std::fs::remove_dir_all(destination),
    };
    match deleted {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.to_string()),
        _ => Ok(()),
    }
}

fn real_path_in_a_restricted_folder(path: &Path) -> Result<Option<PathBuf>, String> {
    let folders = listed_folders();
    if folders.as_ref().is_ok_and(Vec::is_empty) {
        return Ok(None);
    }
    let way = Way::to(path);
    if let Some(hidden) = way.hidden {
        return Err(hidden.refusal());
    }
    let folders = match folders {
        Ok(folders) => folders,
        Err(error) => {
            return match way.links.first() {
                Some(link) => Err(format!(
                    "{error}. Until then, Paneflow does not follow the link {}.",
                    shown(link)
                )),
                None => Ok(Some(way.real)),
            };
        }
    };
    if let Some((link, folder)) = way.leaves(&folders) {
        return Err(format!(
            "A sandboxed pane can write in {}, and {} leads out of it, to {}. Paneflow does not follow that link. Remove it, or trust the folder in Settings, Worktrees, then try again.",
            shown(folder),
            shown(link),
            shown(&way.real)
        ));
    }
    Ok(way.crosses(&folders).then_some(way.real))
}

#[cfg(not(windows))]
pub(crate) fn links_that_lead_out(
    _checkout: &Path,
    _git_dir: &Path,
) -> Result<Vec<String>, String> {
    Ok(Vec::new())
}

#[cfg(windows)]
pub(crate) use junctions::links_that_lead_out;

#[cfg(windows)]
mod junctions {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use crate::hardening::{TrackedNames, ignored_among};
    use crate::work_tree::{links_and_folders_in, shown, tracked::is_a_junction, unreadable};

    const PATIENCE: Duration = Duration::from_secs(120);

    struct Junction {
        at: PathBuf,
        leads_back_to: Vec<PathBuf>,
    }

    pub(crate) fn links_that_lead_out(
        checkout: &Path,
        git_dir: &Path,
    ) -> Result<Vec<String>, String> {
        let real =
            |path: &Path| std::fs::canonicalize(path).map_err(|error| unreadable(path, &error));
        let root = real(checkout)?;
        let deadline = Instant::now() + PATIENCE;
        let mut ways_out = Vec::new();
        let mut found = junctions_below(checkout, &[], deadline)?;
        while !found.is_empty() {
            let names = found
                .iter()
                .map(|junction| name_in(checkout, &junction.at))
                .collect::<Result<Vec<String>, String>>()?;
            let ignored = ignored_among(checkout, git_dir, &names, TrackedNames::MayBeIgnored)?;
            let mut deeper = Vec::new();
            for (junction, name) in found.into_iter().zip(names) {
                if ignored.contains(&name) {
                    continue;
                }
                let target = crate::pointers::canonical(&junction.at).ok();
                let parent = real(junction.at.parent().unwrap_or(checkout))?;
                let mut passed = junction.leads_back_to;
                passed.push(parent);
                let followed = target.filter(|target| {
                    paneflow_home::folder_holds(&root, target)
                        && !passed
                            .iter()
                            .any(|folder| paneflow_home::folder_holds(target, folder))
                });
                if followed.is_some() {
                    deeper.extend(junctions_below(&junction.at, &passed, deadline)?);
                } else {
                    ways_out.push(name);
                }
            }
            found = deeper;
        }
        ways_out.sort();
        Ok(ways_out)
    }

    fn junctions_below(
        folder: &Path,
        passed: &[PathBuf],
        deadline: Instant,
    ) -> Result<Vec<Junction>, String> {
        let mut found = Vec::new();
        let mut left = vec![folder.to_path_buf()];
        while let Some(folder) = left.pop() {
            if Instant::now() >= deadline {
                return Err(format!(
                    "{} holds too many folders to check for links",
                    shown(&folder)
                ));
            }
            for at in links_and_folders_in(&folder)? {
                let is_a_link = at
                    .symlink_metadata()
                    .map_err(|error| unreadable(&at, &error))?
                    .file_type()
                    .is_symlink();
                if !is_a_link {
                    left.push(at);
                } else if is_a_junction(&at).map_err(|error| unreadable(&at, &error))? {
                    found.push(Junction {
                        at,
                        leads_back_to: passed.to_vec(),
                    });
                }
            }
        }
        Ok(found)
    }

    fn name_in(checkout: &Path, path: &Path) -> Result<String, String> {
        path.strip_prefix(checkout)
            .ok()
            .and_then(Path::to_str)
            .map(|name| name.replace('\\', "/"))
            .ok_or_else(|| format!("Git cannot name the link {}", shown(path)))
    }
}

#[cfg(test)]
#[path = "confinement_tests.rs"]
mod tests;
