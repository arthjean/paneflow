use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use paneflow_home::FolderPlace;

use crate::hardening::{Located, SANDBOX_REACHES_IT, listed_folders};
use crate::work_tree::{Hidden, first_readable_link_in, readable, shown};

const POINTER_CAP: u64 = 64 * 1024;

const MOST_LINKS: usize = 64;

const MOST_ALTERNATES: usize = 64;

const SCAN_PATIENCE: Duration = Duration::from_secs(5);

pub(crate) fn read(pointer: &Path) -> Result<Option<String>, String> {
    read_up_to(POINTER_CAP, pointer)
}

pub(crate) fn read_up_to(cap: u64, pointer: &Path) -> Result<Option<String>, String> {
    refuse_a_way_to_a_share(pointer)?;
    match paneflow_home::read_regular_string_capped(pointer, cap) {
        Ok(content) => Ok(Some(content)),
        Err(error) if is_absent(&error) => Ok(None),
        Err(error) => Err(cannot_read(pointer, &error)),
    }
}

pub(crate) fn place_named_in(
    pointer: &Path,
    base: &Path,
    named: impl AsRef<Path>,
) -> Result<PathBuf, String> {
    let named = named.as_ref();
    let place = base.join(named);
    let written = named.to_string_lossy();
    let folders = Folders::known();
    if folders.may_be_planted() {
        for path in [Path::new(written.trim()), named, &place] {
            folders.refuse_a_share(pointer, path)?;
        }
        folders.refuse_a_way_to_a_share(&place)?;
    }
    Ok(place)
}

pub(crate) fn refuse_a_way_to_a_share(path: &Path) -> Result<(), String> {
    Folders::known().refuse_a_way_to_a_share(path)
}

pub(crate) fn leads_to_a_planted_share(link: &Path, target: &Path) -> bool {
    Folders::known().refuse_a_share(link, target).is_err()
}

pub(crate) fn canonical(path: &Path) -> std::io::Result<PathBuf> {
    refuse_a_way_to_a_share(path).map_err(std::io::Error::other)?;
    std::fs::canonicalize(path)
}

pub(crate) fn is_there(path: &Path) -> Result<bool, String> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(cannot_read(path, &error)),
    }
}

pub(crate) fn folder_entries(path: &Path) -> Result<Vec<PathBuf>, String> {
    let listed = std::fs::read_dir(path).and_then(|entries| {
        entries
            .map(|entry| entry.map(|entry| entry.path()))
            .collect()
    });
    match listed {
        Err(error) if is_absent(&error) => Ok(Vec::new()),
        listed => listed.map_err(|error| cannot_read(path, &error)),
    }
}

pub(crate) fn refuse_shares_git_would_read(located: &Located) -> Result<(), String> {
    let folders = Folders::known();
    if !folders.may_be_planted() {
        return Ok(());
    }
    let deadline = Instant::now() + SCAN_PATIENCE;
    let objects = located.common_dir.join("objects");
    let read_by_git = [&located.git_dir, &located.common_dir, &objects];
    for path in read_by_git.into_iter().map(|folder| folder_entries(folder)) {
        for path in path? {
            match path.symlink_metadata() {
                Ok(found) if found.is_symlink() => folders.refuse_a_way_to_a_share(&path)?,
                Err(error) if !is_absent(&error) => {
                    refuse_if_a_pane_could_hide(Hidden::new(&path, &error))?;
                }
                _ => {}
            }
        }
    }
    folders.refuse_shares_in_the_alternates_of(objects, deadline)?;
    for worktree in folder_entries(&located.common_dir.join("worktrees"))? {
        still_in_time(deadline)?;
        for pointer in ["gitdir", "commondir"] {
            let pointer = worktree.join(pointer);
            if let Some(named) = read(&pointer)? {
                place_named_in(&pointer, &worktree, without_line_end(&named))?;
            }
        }
    }
    Ok(())
}

pub(crate) fn without_line_end(content: &str) -> &str {
    content.trim_end_matches(['\r', '\n'])
}

struct Folders(Option<Vec<PathBuf>>);

impl Folders {
    fn known() -> Self {
        if cfg!(windows) {
            Self(listed_folders().ok())
        } else {
            Self(Some(Vec::new()))
        }
    }

    fn may_be_planted(&self) -> bool {
        self.0.as_ref().is_none_or(|folders| !folders.is_empty())
    }

    fn refuse_a_share(&self, named_in: &Path, named: &Path) -> Result<(), String> {
        if !self.may_be_planted() || !names_a_share(&named.to_string_lossy()) {
            return Ok(());
        }
        let share = server_and_share(named);
        let parent = named_in.parent().unwrap_or(named_in);
        let is_planted = match (&self.0, self.refuse_a_way_to_a_share(parent)) {
            (Some(folders), Ok(())) => {
                let parent = std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
                let parent = FolderPlace::of(&parent);
                folders.iter().any(|folder| {
                    FolderPlace::of(folder).holds(&parent) && server_and_share(folder) != share
                })
            }
            _ => true,
        };
        if is_planted {
            return Err(format!(
                "{SANDBOX_REACHES_IT}, and {} names a folder on another computer: {}. Paneflow \
                 does not open it",
                shown(named_in),
                readable(&named.to_string_lossy())
            ));
        }
        Ok(())
    }

    fn refuse_a_way_to_a_share(&self, path: &Path) -> Result<(), String> {
        if !self.may_be_planted() {
            return Ok(());
        }
        let mut way = path.to_path_buf();
        for _ in 0..MOST_LINKS {
            let found = first_readable_link_in(&way).map_err(|hidden| hidden.refusal())?;
            let Some((link, target, below)) = found else {
                return Ok(());
            };
            self.refuse_a_share(&link, &target)?;
            let parent = link.parent().unwrap_or(&link);
            way = parent.join(target).join(below);
        }
        Err(format!(
            "Paneflow follows no more than {MOST_LINKS} links to reach {}",
            shown(path)
        ))
    }

    fn refuse_shares_in_the_alternates_of(
        &self,
        objects: PathBuf,
        deadline: Instant,
    ) -> Result<(), String> {
        let mut known = vec![objects];
        let mut at = 0;
        while let Some(folder) = known.get(at).cloned() {
            still_in_time(deadline)?;
            at += 1;
            let list = folder.join("info").join("alternates");
            let named = read(&list)?.unwrap_or_default();
            let named = named.split('\n').filter(|line| {
                let line = line.trim_end_matches('\r');
                !line.is_empty() && !line.starts_with('#')
            });
            for line in named {
                if line.starts_with('"') {
                    return Err(format!(
                        "{SANDBOX_REACHES_IT}, and {} quotes a path, which Paneflow does not follow",
                        shown(&list)
                    ));
                }
                let place = place_named_in(&list, &folder, line)?;
                let place = crate::repo::normalize_lexically(&place);
                if known.contains(&place) {
                    continue;
                }
                if known.len() >= MOST_ALTERNATES {
                    return Err(format!(
                        "{SANDBOX_REACHES_IT}, and it shares the objects of more than \
                         {MOST_ALTERNATES} repositories"
                    ));
                }
                known.push(place);
            }
        }
        Ok(())
    }
}

pub(crate) fn refuse_if_a_pane_could_hide(hidden: Hidden) -> Result<(), String> {
    hidden
        .if_a_pane_could_hide_it()
        .map_or(Ok(()), |hidden| Err(hidden.refusal()))
}

fn still_in_time(deadline: Instant) -> Result<(), String> {
    if Instant::now() < deadline {
        return Ok(());
    }
    Err(format!(
        "{SANDBOX_REACHES_IT}, and it names too many folders to check in time"
    ))
}

fn server_and_share(path: &Path) -> Option<OsString> {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => Some(prefix.as_os_str().to_os_string()),
        _ => None,
    }
}

fn names_a_share(path: &str) -> bool {
    let path = path.replace('/', r"\");
    let climbs = |part: &str| part.len() > 1 && part.trim_matches([' ', '.']).is_empty();
    let is_on_a_drive = |path: &str| {
        let mut parts = path.split('\\');
        let drive = parts.next().unwrap_or_default().as_bytes();
        matches!(drive, [letter, b':'] if letter.is_ascii_alphabetic()) && !parts.any(climbs)
    };
    let device = [r"\\?\", r"\\.\", r"\??\"]
        .iter()
        .find_map(|prefix| path.strip_prefix(prefix));
    match device {
        Some(device) => !is_on_a_drive(device),
        None => path.starts_with(r"\\"),
    }
}

pub(crate) fn is_absent(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::InvalidFilename
    )
}

pub(crate) fn cannot_read(path: &Path, why: &std::io::Error) -> String {
    format!("Paneflow cannot read {}: {why}", shown(path))
}

#[cfg(test)]
#[path = "pointers_tests.rs"]
mod tests;
