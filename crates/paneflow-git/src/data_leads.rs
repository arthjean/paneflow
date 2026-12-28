use std::collections::{HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs::FileType;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use paneflow_home::FolderPlace;

use super::{Lead, Search};
use crate::pointers::{is_on_a_share, place_of, refused_unless_on_a_share, without_line_end};

const MOST_FOLDERS: usize = if cfg!(test) { 600 } else { 100_000 };

const FOLDERS_LOOKED_AT_BEFORE_A_READ: &[&str] = &[
    "",
    "info",
    "logs",
    "objects",
    "objects/info",
    "objects/pack",
    "refs",
    "refs/heads",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    Near,
    Everywhere,
}

pub(crate) struct Data<'a> {
    pub git_dirs: &'a [PathBuf],
    pub work_tree: Option<&'a Path>,
    pub lists_worktrees: bool,
}

pub(crate) type LeftOutOf<'a> = &'a dyn Fn(&Path) -> HashSet<PathBuf>;

impl Search<'_> {
    pub(crate) fn meets_a_share(&mut self, path: &Path) {
        self.share.get_or_insert_with(|| path.to_path_buf());
    }

    pub(crate) fn share_it_needs(&self) -> Option<&Path> {
        self.share.as_deref()
    }

    pub(crate) fn finds_the_shares_near(&mut self, data: &Data<'_>) {
        self.in_the_git_directories(data, Look::Near);
        let nested = data.work_tree.map(folders_of).unwrap_or_default();
        self.in_the_nested_repositories(nested, Look::Near);
    }

    pub(crate) fn in_the_data(
        &mut self,
        data: &Data<'_>,
        enters_the_work_tree: Option<LeftOutOf<'_>>,
    ) -> Option<Lead> {
        let mut lead = self.in_the_git_directories(data, Look::Everywhere);
        if lead.is_none()
            && let Some((left_out_of, root)) = enters_the_work_tree.zip(data.work_tree)
            && let Some(root) = self.goes_to(root, &mut lead)
        {
            let left_out = left_out_of(&root);
            let nested = self.in_the_folders_of(&root, &left_out, &mut lead);
            lead = lead.or_else(|| self.in_the_nested_repositories(nested, Look::Everywhere));
        }
        lead
    }

    fn in_the_folders_of(
        &mut self,
        root: &Path,
        left_out: &HashSet<PathBuf>,
        lead: &mut Option<Lead>,
    ) -> Vec<PathBuf> {
        let mut nested = Vec::new();
        let mut seen = HashSet::new();
        let mut pending = VecDeque::from([(root.to_path_buf(), false)]);
        while let Some((folder, through_a_link)) = pending.pop_front() {
            if seen.len() >= MOST_FOLDERS {
                lead.get_or_insert(Lead::TooManyFolders(root.to_path_buf()));
                break;
            }
            if !seen.insert((folder.clone(), through_a_link)) {
                continue;
            }
            for (kind, name) in entries_of(&folder) {
                let path = folder.join(&name);
                let git_reads_it = is_a_link_git_reads(kind, &name);
                if !through_a_link && left_out.contains(&path) && !git_reads_it {
                    continue;
                }
                if name.eq_ignore_ascii_case(".git") {
                    if folder != root {
                        nested.push(folder.clone());
                    }
                } else if leads_to_a_folder(kind) || git_reads_it {
                    let real = self.goes_to(&path, lead);
                    let real = real.filter(|real| real.is_dir());
                    pending.extend(real.map(|real| (real, true)));
                } else if kind.is_dir() {
                    pending.push_back((path, through_a_link));
                }
            }
        }
        nested
    }

    fn in_the_git_directories(&mut self, data: &Data<'_>, look: Look) -> Option<Lead> {
        let mut lead = self.below(data.git_dirs.to_vec(), look);
        for git_dir in data.git_dirs.iter().filter(|_| data.lists_worktrees) {
            self.in_the_worktrees_of(git_dir, &mut lead);
        }
        lead
    }

    fn below(&mut self, git_dirs: Vec<PathBuf>, look: Look) -> Option<Lead> {
        let mut lead = None;
        let mut seen = HashSet::new();
        let mut pending = VecDeque::new();
        let near = |folder: &Path| {
            let near = FOLDERS_LOOKED_AT_BEFORE_A_READ.iter();
            near.map(|name| folder.join(name)).collect::<Vec<_>>()
        };
        for git_dir in git_dirs {
            if look == Look::Everywhere && !is_on_a_share(&git_dir) {
                pending.push_back(git_dir);
            } else {
                pending.extend(near(&git_dir));
            }
        }
        while let Some(folder) = pending.pop_front() {
            if seen.len() >= MOST_FOLDERS {
                lead.get_or_insert(Lead::TooManyFolders(folder));
                break;
            }
            if !seen.insert(folder.clone()) {
                continue;
            }
            let goes_on = look == Look::Everywhere && !is_on_a_share(&folder);
            for (kind, name) in entries_of(&folder) {
                let path = folder.join(&name);
                if kind.is_symlink() {
                    let real = self.goes_to(&path, &mut lead);
                    pending.extend(real.filter(|real| goes_on && real.is_dir()));
                } else if kind.is_dir() {
                    pending.extend(goes_on.then(|| path.clone()));
                }
                if name == "alternates" && folder.ends_with("info") {
                    let store = folder.parent().unwrap_or(&folder);
                    for lender in self.lenders_named_in(&path, &mut lead) {
                        let lender = store.join(lender);
                        let real = self.goes_to(&lender, &mut lead);
                        let is_shared = real.is_none();
                        let lender = real.unwrap_or(lender);
                        if goes_on && !is_shared {
                            pending.push_back(lender);
                        } else {
                            pending.extend(["", "info", "pack"].map(|name| lender.join(name)));
                        }
                    }
                }
            }
        }
        lead
    }

    fn goes_to(&mut self, path: &Path, lead: &mut Option<Lead>) -> Option<PathBuf> {
        self.go_to(path).unwrap_or_else(|found| {
            lead.get_or_insert(found);
            None
        })
    }

    fn lenders_named_in(&self, list: &Path, lead: &mut Option<Lead>) -> Vec<String> {
        let named = self.text_in(list).ok().flatten().unwrap_or_default();
        let lenders = named
            .lines()
            .map(|line| line.trim_end_matches('\r'))
            .filter(|line| !line.is_empty() && !line.starts_with('#'));
        let (quoted, plain): (Vec<&str>, Vec<&str>) =
            lenders.partition(|line| line.starts_with('"'));
        if !quoted.is_empty() {
            lead.get_or_insert_with(|| Lead::Into(list.to_path_buf()));
        }
        plain.into_iter().map(str::to_string).collect()
    }

    fn in_the_worktrees_of(&mut self, git_dir: &Path, lead: &mut Option<Lead>) {
        for kept in folders_of(&git_dir.join("worktrees")) {
            let named = self.text_in(&kept.join("gitdir")).ok().flatten();
            let pointer = named.map(|named| kept.join(without_line_end(&named)));
            let Some(checkout) = pointer.as_deref().and_then(Path::parent) else {
                continue;
            };
            if self.is_the_folder_of_a_pane(checkout) && self.stays_a_folder(checkout) {
                self.goes_to(checkout.parent().unwrap_or(checkout), lead);
            } else {
                self.goes_to(checkout, lead);
            }
        }
    }

    fn stays_a_folder(&mut self, checkout: &Path) -> bool {
        if self.share_it_needs().is_none() {
            return true;
        }
        let _refused = refused_unless_on_a_share(checkout);
        let folder = paneflow_home::held::Folder::at(checkout);
        let kept = folder.and_then(|folder| folder.file_never_moved(".git".as_ref()));
        kept.is_ok_and(|kept| {
            self.kept_in_place.push(Arc::new(kept));
            true
        })
    }

    fn is_the_folder_of_a_pane(&self, checkout: &Path) -> bool {
        if is_on_a_share(checkout) {
            return false;
        }
        let place = place_of(checkout);
        let is_the_folder = |pane: &FolderPlace| pane.holds(&place) && place.holds(pane);
        self.panes.iter().any(is_the_folder)
            && checkout
                .symlink_metadata()
                .is_ok_and(|found| found.is_dir())
    }

    fn in_the_nested_repositories(&mut self, nested: Vec<PathBuf>, look: Look) -> Option<Lead> {
        let mut lead = None;
        let mut git_dirs = Vec::new();
        for folder in nested {
            let dot_git = folder.join(".git");
            if self.goes_to(&folder, &mut lead).is_none() || dot_git.symlink_metadata().is_err() {
                continue;
            }
            let Some(real) = self.goes_to(&dot_git, &mut lead) else {
                continue;
            };
            let git_dir = if real.is_dir() {
                real
            } else if let Some(named) = crate::worktree::named_in_the_git_file_of(&folder) {
                folder.join(named)
            } else {
                continue;
            };
            if self.goes_to(&git_dir, &mut lead).is_none() {
                continue;
            }
            let own: Vec<PathBuf> = crate::hardening::with_common_dir(git_dir).collect();
            for git_dir in &own {
                self.goes_to(git_dir, &mut lead);
            }
            if look == Look::Everywhere && !own.iter().all(|git_dir| git_dirs.contains(git_dir)) {
                let bases = std::iter::once(folder).chain(own.iter().cloned()).collect();
                let bases = std::mem::replace(&mut self.bases, bases);
                let found = self.in_the_repository(&own).err();
                lead = lead.or(found);
                self.bases = bases;
            }
            for git_dir in own {
                if !git_dirs.contains(&git_dir) {
                    git_dirs.push(git_dir);
                }
            }
        }
        lead.or_else(|| {
            (look == Look::Everywhere)
                .then(|| self.below(git_dirs, look))
                .flatten()
        })
    }
}

pub(crate) fn entries_of(folder: &Path) -> Vec<(FileType, OsString)> {
    let _refused = refused_unless_on_a_share(folder);
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| Some((entry.file_type().ok()?, entry.file_name())))
        .collect()
}

fn folders_of(folder: &Path) -> Vec<PathBuf> {
    let entries = entries_of(folder).into_iter();
    entries
        .filter(|(kind, _)| !kind.is_file())
        .map(|(_, name)| folder.join(name))
        .collect()
}

#[cfg(windows)]
fn leads_to_a_folder(kind: FileType) -> bool {
    use std::os::windows::fs::FileTypeExt as _;
    kind.is_symlink_dir()
}

#[cfg(not(windows))]
fn leads_to_a_folder(kind: FileType) -> bool {
    kind.is_symlink()
}

fn is_a_link_git_reads(kind: FileType, name: &OsStr) -> bool {
    let name = name.to_string_lossy().to_ascii_lowercase();
    kind.is_symlink() && (name.starts_with(".git") || name == ".mailmap")
}
