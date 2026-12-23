use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::snapshot::{
    GITLINK_TYPE, IndexEntry, IndexSnapshot, MODE_TYPE_MASK, names_a_place_outside,
};
use crate::worktree_content::path_from_bytes;

const REGULAR_FILE: u32 = 0o100_644;

const COMPARES_NAMES_WITHOUT_CASE: bool = cfg!(any(windows, target_os = "macos"));

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Listed {
    mode: u32,
    oid: String,
}

impl Listed {
    pub(crate) fn is_gitlink(&self) -> bool {
        self.mode & MODE_TYPE_MASK == GITLINK_TYPE
    }
}

pub(crate) type Files = BTreeMap<Vec<u8>, Listed>;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Seed {
    pub staged: Files,
    pub followed: Files,
    pub absent_by_choice: Vec<Vec<u8>>,
}

impl Seed {
    pub(crate) fn read(
        checkout: &Path,
        committed: &Files,
        left_out: &[String],
        restricted: bool,
        patience: Duration,
    ) -> Result<Self, String> {
        let index = IndexSnapshot::take(checkout, Instant::now() + patience)?;
        let mut seed = Self::default();
        let mut inside = Inside::of(checkout, left_out, restricted)?;
        for entry in one_per_path(index.entries()) {
            let listed = Listed {
                mode: entry.mode,
                oid: entry.oid.clone(),
            };
            if matches!(entry.stage, 0 | 2) && !entry.intent_to_add() {
                seed.staged.insert(entry.path.clone(), listed.clone());
            }
            if !inside.holds(&entry.path)? {
                continue;
            }
            if entry.skips_worktree() && !is_on_disk(checkout, &entry.path)? {
                seed.absent_by_choice.push(entry.path.clone());
            }
            seed.followed.insert(entry.path.clone(), listed);
        }
        let known: HashSet<Vec<u8>> = index
            .entries()
            .iter()
            .map(|entry| name_to_compare(&entry.path))
            .collect();
        for (path, listed) in committed {
            if names_a_place_outside(path)
                || known.contains(&name_to_compare(path))
                || !inside.holds(path)?
                || !is_on_disk(checkout, path)?
            {
                continue;
            }
            if listed.is_gitlink() {
                refuse_a_repository_of_its_own(checkout, path)?;
                continue;
            }
            seed.followed.insert(path.clone(), listed.clone());
        }
        Ok(seed)
    }

    pub(crate) fn with_submodules_at_their_commit(
        &self,
        checkout: &Path,
        deadline: Instant,
    ) -> Result<Files, String> {
        let mut files = self.followed.clone();
        let submodules = files
            .iter_mut()
            .filter(|(path, listed)| listed.is_gitlink() && !self.absent_by_choice.contains(path));
        for (path, listed) in submodules {
            let folder = checkout.join(path_from_bytes(path));
            let is_a_folder = is_on_disk(checkout, path)?
                && folder
                    .symlink_metadata()
                    .map_err(|error| crate::work_tree::unreadable(&folder, &error))?
                    .is_dir();
            if !is_a_folder {
                listed.mode = REGULAR_FILE;
            } else if let Some(commit) =
                crate::submodules::checked_out_commit(checkout, &folder, deadline)?
            {
                listed.oid = commit;
            }
        }
        Ok(files)
    }

    pub(crate) fn refuse_new_repositories_in(
        &self,
        checkout: &Path,
        stored: &Files,
    ) -> Result<(), String> {
        stored
            .iter()
            .filter(|(path, listed)| {
                listed.is_gitlink() && !self.followed.get(*path).is_some_and(Listed::is_gitlink)
            })
            .try_for_each(|(path, _)| refuse_a_repository_of_its_own(checkout, path))
    }

    pub(crate) fn staged_with_the_submodule_commits_of(&self, stored: &Files) -> Files {
        let mut staged = self.staged.clone();
        for (path, listed) in staged.iter_mut().filter(|(_, listed)| listed.is_gitlink()) {
            if let Some(moved) = stored.get(path).filter(|stored| stored.is_gitlink()) {
                *listed = moved.clone();
            }
        }
        staged
    }
}

pub(crate) fn one_per_path(entries: &[IndexEntry]) -> impl Iterator<Item = &IndexEntry> {
    entries
        .chunk_by(|left, right| left.path == right.path)
        .filter_map(|stages| {
            [0, 2, 3, 1]
                .iter()
                .find_map(|wanted| stages.iter().find(|entry| entry.stage == *wanted))
        })
}

pub(crate) fn name_to_compare(path: &[u8]) -> Vec<u8> {
    if COMPARES_NAMES_WITHOUT_CASE {
        String::from_utf8_lossy(path).to_lowercase().into_bytes()
    } else {
        path.to_vec()
    }
}

fn is_on_disk(checkout: &Path, path: &[u8]) -> Result<bool, String> {
    crate::pointers::is_there(&checkout.join(path_from_bytes(path)))
}

pub(crate) fn refuse_a_repository_of_its_own(checkout: &Path, path: &[u8]) -> Result<(), String> {
    let folder = checkout.join(path_from_bytes(path));
    crate::pointers::refuse_a_way_to_a_share(&folder)?;
    let is_empty = std::fs::read_dir(&folder).is_ok_and(|mut inside| inside.next().is_none());
    if is_empty {
        return Ok(());
    }
    Err(format!(
        "{} is a Git repository of its own, which a snapshot cannot save. Move it out of the \
         worktree or delete it, then try again",
        String::from_utf8_lossy(path)
    ))
}

pub(crate) struct Inside<'a> {
    checkout: &'a Path,
    left_out: &'a [String],
    real_root: Option<PathBuf>,
    folders: HashMap<PathBuf, bool>,
}

impl<'a> Inside<'a> {
    pub(crate) fn of(
        checkout: &'a Path,
        left_out: &'a [String],
        restricted: bool,
    ) -> Result<Self, String> {
        let real_root = restricted
            .then(|| std::fs::canonicalize(checkout))
            .transpose()
            .map_err(|error| crate::work_tree::unreadable(checkout, &error))?;
        Ok(Self {
            checkout,
            left_out,
            real_root,
            folders: HashMap::new(),
        })
    }

    pub(crate) fn holds(&mut self, path: &[u8]) -> Result<bool, String> {
        let behind = |link: &String| {
            path.strip_prefix(link.as_bytes())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(b"/"))
        };
        if self.left_out.iter().any(behind) {
            return Ok(false);
        }
        let Some(real_root) = &self.real_root else {
            return Ok(true);
        };
        let relative = path_from_bytes(path);
        let folder = relative.parent().unwrap_or(Path::new("")).to_path_buf();
        if let Some(known) = self.folders.get(&folder) {
            return Ok(*known);
        }
        let named = self.checkout.join(&folder);
        if let Some(hidden) = crate::work_tree::Way::to(&named).hidden {
            return Err(hidden.refusal());
        }
        let leads_to_a_share = crate::pointers::refuse_a_way_to_a_share(&named).is_err();
        let is_inside = !leads_to_a_share
            && match std::fs::canonicalize(&named) {
                Ok(real) => real.starts_with(real_root),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
                {
                    true
                }
                Err(error) => return Err(crate::work_tree::unreadable(&named, &error)),
            };
        self.folders.insert(folder, is_inside);
        Ok(is_inside)
    }
}

pub(crate) fn index_records(files: &Files) -> Vec<u8> {
    let mut records = Vec::new();
    for (path, listed) in files {
        records.extend_from_slice(format!("{:06o} {} 0\t", listed.mode, listed.oid).as_bytes());
        records.extend_from_slice(path);
        records.push(0);
    }
    records
}

pub(crate) fn parse_listing(listing: &[u8]) -> Result<Files, String> {
    listing
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
        .map(|record| {
            let parsed = || {
                let tab = record.iter().position(|byte| *byte == b'\t')?;
                let fields = std::str::from_utf8(&record[..tab]).ok()?;
                let mut fields = fields.split(' ');
                let mode = u32::from_str_radix(fields.next()?, 8).ok()?;
                let oid = fields.find(|field| field.len() >= 40).map(str::to_string)?;
                Some((record[tab + 1..].to_vec(), Listed { mode, oid }))
            };
            parsed().ok_or_else(|| {
                format!(
                    "git listed a file Paneflow cannot read: {}",
                    String::from_utf8_lossy(record)
                )
            })
        })
        .collect()
}

pub(crate) fn hides_files_from_status(checkout: &Path, patience: Duration) -> Result<bool, String> {
    let index = IndexSnapshot::take(checkout, Instant::now() + patience)?;
    hides_files(&index)
}

pub(crate) fn hides_files(index: &IndexSnapshot) -> Result<bool, String> {
    let toplevel = &index.location().toplevel;
    let mut hidden = index
        .entries()
        .iter()
        .filter(|entry| entry.skips_worktree() || entry.assumed_unchanged())
        .peekable();
    if hidden.peek().is_none() {
        return Ok(false);
    }
    let mut inside = Inside::of(toplevel, &[], crate::hardening::a_sandbox_reaches(toplevel))?;
    for entry in hidden {
        if !inside.holds(&entry.path)? || is_on_disk(toplevel, &entry.path)? {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
#[path = "saved_files_tests.rs"]
mod tests;
