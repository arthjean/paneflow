use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use super::fuzzy::{self, Pattern};

pub(crate) const PROJECT_FILES_CAP: usize = 100_000;
const SKIPPED_NAME: &str = ".git";
const SEALED_NAME: &str = "node_modules";

pub(crate) struct ProjectFiles {
    pub(crate) root: PathBuf,
    pub(crate) paths: Vec<String>,
    pub(crate) complete: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProjectMatch {
    pub(crate) index: usize,
    pub(crate) score: i32,
    pub(crate) highlights: Vec<Range<usize>>,
}

pub(crate) fn walk_project_files(root: &Path, cancelled: &AtomicBool) -> Option<ProjectFiles> {
    let _shares = paneflow_git::shares::refuse_indirect_shares(root).ok()?;
    let sealed = Mutex::new(HashSet::new());
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .same_file_system(cfg!(unix))
        .filter_entry(move |entry| admit(entry, &sealed))
        .build();
    let mut files = ProjectFiles {
        root: root.to_path_buf(),
        paths: Vec::new(),
        complete: true,
    };
    let mut seen = 0;
    for result in walker {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        let Ok(entry) = result else {
            continue;
        };
        if entry.depth() == 0 {
            continue;
        }
        if seen == PROJECT_FILES_CAP {
            files.complete = false;
            break;
        }
        let Some(path) = entry
            .path()
            .strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .filter(|path| !path.chars().any(char::is_control))
        else {
            continue;
        };
        seen += 1;
        if !entry.file_type().is_some_and(|kind| kind.is_dir()) {
            files.paths.push(path.to_owned());
        }
    }
    Some(files)
}

fn admit(entry: &ignore::DirEntry, sealed: &Mutex<HashSet<PathBuf>>) -> bool {
    let name = entry.file_name();
    if name == SKIPPED_NAME {
        return false;
    }
    let mut sealed = sealed.lock().unwrap_or_else(PoisonError::into_inner);
    if entry
        .path()
        .parent()
        .is_some_and(|parent| sealed.contains(parent))
    {
        return false;
    }
    let is_dir = entry.file_type().is_some_and(|kind| kind.is_dir());
    if is_dir && (name == SEALED_NAME || is_hidden(entry)) {
        sealed.insert(entry.path().to_path_buf());
    }
    true
}

fn is_hidden(entry: &ignore::DirEntry) -> bool {
    entry.file_name().as_encoded_bytes().starts_with(b".") || has_hidden_attribute(entry)
}

#[cfg(windows)]
fn has_hidden_attribute(entry: &ignore::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    entry
        .metadata()
        .is_ok_and(|metadata| metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0)
}

#[cfg(not(windows))]
fn has_hidden_attribute(_entry: &ignore::DirEntry) -> bool {
    false
}

pub(crate) fn rank_project_files(paths: &[String], query: &str, limit: usize) -> Vec<ProjectMatch> {
    let pattern = Pattern::new(query);
    let mut matches: Vec<ProjectMatch> = paths
        .iter()
        .enumerate()
        .filter(|(_, path)| !pattern.excluded_by(fuzzy::mask_of(path)))
        .filter_map(|(index, path)| {
            let found = fuzzy::match_path(path, &pattern)?;
            Some(ProjectMatch {
                index,
                score: found.score,
                highlights: found.highlights,
            })
        })
        .collect();
    matches.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| paths[left.index].len().cmp(&paths[right.index].len()))
            .then_with(|| paths[left.index].cmp(&paths[right.index]))
    });
    matches.truncate(limit);
    matches
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_walk_lists_the_files_of_unopened_folders_relative_to_the_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        std::fs::create_dir_all(root.join("src/deep/er")).expect("dirs");
        std::fs::write(root.join("src/deep/er/needle.rs"), "").expect("file");
        std::fs::write(root.join("README.md"), "").expect("file");
        let cancelled = AtomicBool::new(false);
        let files = walk_project_files(root, &cancelled).expect("walked");
        assert!(files.complete);
        let needle = Path::new("src")
            .join("deep")
            .join("er")
            .join("needle.rs")
            .to_string_lossy()
            .into_owned();
        assert!(files.paths.contains(&needle), "{:?}", files.paths);
        assert!(files.paths.contains(&"README.md".to_string()));
        assert!(
            !files.paths.iter().any(|path| path == "src"),
            "folders are not offered"
        );
    }

    #[test]
    fn hidden_and_dependency_folders_are_not_entered() {
        let dir = tempfile::tempdir().expect("tempdir");
        for relative in [
            "src/main.rs",
            ".npmrc",
            ".github/workflows/ci.yml",
            "node_modules/pkg/index.js",
            "target/debug/app",
            ".git/config",
        ] {
            let file = dir.path().join(relative);
            std::fs::create_dir_all(file.parent().expect("parent")).expect("dirs");
            std::fs::write(file, b"").expect("file");
        }
        std::fs::write(dir.path().join(".ignore"), "target/\n").expect("ignore file");
        let mut paths = walk_project_files(dir.path(), &AtomicBool::new(false))
            .expect("walked")
            .paths;
        paths.sort();
        let main = Path::new("src").join("main.rs");
        assert_eq!(paths, [".ignore", ".npmrc", main.to_str().expect("utf-8")]);
        assert!(walk_project_files(dir.path(), &AtomicBool::new(true)).is_none());
    }

    #[test]
    fn ranking_keeps_the_best_matches_up_to_the_limit_with_their_highlights() {
        let paths: Vec<String> = (0..500)
            .map(|index| format!("src/module_{index}/view.rs"))
            .chain(["src/main.rs".to_string(), "docs/maintenance.md".to_string()])
            .collect();
        let ranked = rank_project_files(&paths, "main", 200);
        assert_eq!(paths[ranked[0].index], "src/main.rs");
        assert_eq!(ranked[0].highlights, vec![4..8]);
        assert!(ranked.len() <= 200);
        let ranked = rank_project_files(&paths, "view", 200);
        assert_eq!(ranked.len(), 200, "the list stops at the limit");
        assert!(rank_project_files(&paths, "zzzz", 200).is_empty());
    }
}
