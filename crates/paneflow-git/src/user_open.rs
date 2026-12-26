use std::io::{Error, ErrorKind, Result};
use std::path::{Component, Path, PathBuf, Prefix};

use crate::pointers::{is_absent, is_on_a_share};
use crate::shares::{SharesRefused, refuse_indirect_shares};
use crate::work_tree::{
    MOST_LINKS, first_readable_link_in, is_a_plain_name, without_substituted_drives,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenRefused {
    LeadsToAShare,
    CannotBeChecked(String),
}

impl OpenRefused {
    pub fn behind(error: &Error) -> Option<&Self> {
        error.get_ref()?.downcast_ref()
    }
}

impl std::fmt::Display for OpenRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LeadsToAShare => f.write_str(
                "This path is on your computer but leads to a network share, so Paneflow didn't open it.",
            ),
            Self::CannotBeChecked(why) => {
                write!(f, "Paneflow can't check where this path leads: {why}")
            }
        }
    }
}

impl std::error::Error for OpenRefused {}

impl From<OpenRefused> for Error {
    fn from(refused: OpenRefused) -> Self {
        Self::other(refused)
    }
}

pub fn refuse_a_hidden_share(path: &Path) -> Result<Option<SharesRefused>> {
    let shares = refuse_indirect_shares(path).map_err(OpenRefused::CannotBeChecked)?;
    if shares.is_some() {
        end_of_links(path)?;
    }
    Ok(shares)
}

pub fn path_for_another_program(path: &Path) -> Result<PathBuf> {
    let shares = refuse_indirect_shares(path).map_err(OpenRefused::CannotBeChecked)?;
    if shares.is_none() {
        return Ok(path.to_path_buf());
    }
    let named = absolute(path)?;
    let EndOfLinks { at, follows_a_link } = end_of_links(path)?;
    let real = match std::fs::canonicalize(&at) {
        Ok(real) => real,
        Err(error) if is_absent(&error) => return Err(ErrorKind::NotFound.into()),
        Err(_) if is_there_and_not_a_link(&at) => at,
        Err(error) => return Err(OpenRefused::CannotBeChecked(error.to_string()).into()),
    };
    if names_another_computer(&real) {
        return Err(OpenRefused::LeadsToAShare.into());
    }
    let handed = if follows_a_link {
        in_its_usual_form(real)
    } else {
        named
    };
    Ok(refuse_a_name_others_read_differently(handed)?)
}

pub fn place_for_another_program(path: &Path) -> Result<PathBuf> {
    if let Err(error) = path_for_another_program(path)
        && error.kind() != ErrorKind::NotFound
    {
        return Err(error);
    }
    if refuse_indirect_shares(path)
        .map_err(OpenRefused::CannotBeChecked)?
        .is_none()
    {
        return Ok(path.to_path_buf());
    }
    let named = absolute(path)?;
    match (named.parent(), named.file_name()) {
        (Some(folder), Some(name)) => {
            let place = path_for_another_program(folder)?.join(name);
            Ok(refuse_a_name_others_read_differently(place)?)
        }
        _ => Ok(refuse_a_name_others_read_differently(named)?),
    }
}

pub fn in_its_usual_form(path: PathBuf) -> PathBuf {
    let usual = crate::repo::strip_verbatim_prefix(path.clone());
    let is_the_same = std::path::absolute(&usual).is_ok_and(|read| read.as_os_str() == usual);
    if is_the_same { usual } else { path }
}

fn refuse_a_name_others_read_differently(
    path: PathBuf,
) -> std::result::Result<PathBuf, OpenRefused> {
    let is_read_alike = |name: &std::ffi::OsStr| {
        name.to_str()
            .is_some_and(|name| !name.contains('/') && is_a_plain_name(name))
    };
    let are_names_read_alike = path.components().all(|component| match component {
        Component::Normal(name) => is_read_alike(name),
        Component::Prefix(_) | Component::RootDir => true,
        Component::CurDir | Component::ParentDir => false,
    });
    let usual = in_its_usual_form(path.clone());
    let has_a_usual_form =
        is_on_a_volume_without_a_letter(&usual) || !is_written_for_windows_itself(&usual);
    if are_names_read_alike && has_a_usual_form {
        Ok(path)
    } else {
        Err(OpenRefused::CannotBeChecked(
            "it has a name that another program could read as a different file".to_owned(),
        ))
    }
}

fn is_written_for_windows_itself(path: &Path) -> bool {
    path.to_string_lossy().starts_with(r"\\")
}

struct EndOfLinks {
    at: PathBuf,
    follows_a_link: bool,
}

fn end_of_links(path: &Path) -> std::result::Result<EndOfLinks, OpenRefused> {
    let mut at = read_literally(without_substituted_drives(absolute(path)?));
    let mut follows_a_link = false;
    for _ in 0..MOST_LINKS {
        if names_another_computer(&at) {
            return Err(OpenRefused::LeadsToAShare);
        }
        let found = first_readable_link_in(&at)
            .map_err(|hidden| OpenRefused::CannotBeChecked(hidden.refusal()))?;
        let Some((link, target, below)) = found else {
            return Ok(EndOfLinks { at, follows_a_link });
        };
        let target = link.parent().unwrap_or(&link).join(target);
        if names_another_computer(&target) {
            return Err(OpenRefused::LeadsToAShare);
        }
        let below_target = if below.as_os_str().is_empty() {
            target
        } else {
            target.join(below)
        };
        at = read_literally(without_substituted_drives(below_target));
        follows_a_link = true;
    }
    Err(OpenRefused::CannotBeChecked(
        "it goes through too many links".to_owned(),
    ))
}

fn absolute(path: &Path) -> std::result::Result<PathBuf, OpenRefused> {
    std::path::absolute(path).map_err(|error| OpenRefused::CannotBeChecked(error.to_string()))
}

fn read_literally(path: PathBuf) -> PathBuf {
    match path.components().next() {
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)) => {
            let mut literal = std::ffi::OsString::from(r"\\?\");
            literal.push(path);
            literal.into()
        }
        _ => path,
    }
}

fn names_another_computer(path: &Path) -> bool {
    is_on_a_share(path) && !is_on_a_volume_without_a_letter(path)
}

fn is_on_a_volume_without_a_letter(path: &Path) -> bool {
    path.to_str()
        .and_then(|path| path.strip_prefix(r"\\?\Volume{"))
        .is_some_and(|below| !below.split(['\\', '/']).any(|part| part == ".."))
}

fn is_there_and_not_a_link(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|found| !found.is_symlink())
}

#[cfg(all(test, windows))]
#[path = "user_open_tests.rs"]
mod tests;
