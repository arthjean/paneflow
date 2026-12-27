pub use paneflow_home::strip_verbatim_prefix;

use crate::pointers;

pub fn read_capped(path: &std::path::Path, limit: u64) -> std::io::Result<String> {
    use std::io::Read;
    let file = pointers::look(path, |path| std::fs::File::open(path))?;
    let mut content = String::new();
    file.take(limit).read_to_string(&mut content)?;
    Ok(content)
}

pub fn find_git_dir(cwd: &str) -> Option<std::path::PathBuf> {
    let folders = pointers::Folders::known();
    let mut search_dir = std::path::Path::new(cwd);
    let (git_path, is_a_directory) = loop {
        let candidate = search_dir.join(".git");
        if let Ok(found) = folders.look(&candidate, std::path::Path::symlink_metadata) {
            if found.is_symlink() {
                pointers::refuse_a_way_to_a_share(&candidate).ok()?;
            }
            if let Ok(found) = folders.look(&candidate, std::path::Path::metadata) {
                break (candidate, found.is_dir());
            }
        }
        search_dir = search_dir.parent()?;
    };

    if is_a_directory {
        return Some(git_path);
    }
    let content = pointers::read(&git_path).ok()??;
    let gitdir = content.trim().strip_prefix("gitdir: ")?;
    let base = git_path.parent().unwrap_or(std::path::Path::new(cwd));
    pointers::place_named_in(&git_path, base, gitdir).ok()
}

pub fn canonicalize_or(path: &std::path::Path) -> std::path::PathBuf {
    let real = pointers::look(path, |path| std::fs::canonicalize(path));
    strip_verbatim_prefix(real.unwrap_or_else(|_| path.to_path_buf()))
}

pub fn normalize_lexically(path: &std::path::Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut stack: Vec<Component> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match stack.last() {
                Some(Component::Normal(_)) => {
                    stack.pop();
                }
                _ => stack.push(comp),
            },
            other => stack.push(other),
        }
    }
    let mut out = std::path::PathBuf::new();
    for comp in stack {
        out.push(comp.as_os_str());
    }
    out
}

pub(crate) fn common_dir_named_in(git_dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let content = pointers::read(&git_dir.join("commondir")).ok()??;
    let named = content.trim();
    (!named.is_empty()).then(|| git_dir.join(named))
}

pub fn resolve_main_git_dir(git_dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let commondir_file = git_dir.join("commondir");
    let main_git_dir = match pointers::read(&commondir_file).ok()? {
        Some(content) => {
            let named = std::path::Path::new(content.trim());
            if named.as_os_str().is_empty() {
                return None;
            }
            let named = if named.is_absolute() {
                named.to_path_buf()
            } else {
                normalize_lexically(&git_dir.join(named))
            };
            pointers::place_named_in(&commondir_file, git_dir, named).ok()?
        }
        None => git_dir.to_path_buf(),
    };
    Some(canonicalize_or(&main_git_dir))
}

pub fn resolve_repo_root(git_dir: &std::path::Path) -> (Option<std::path::PathBuf>, bool) {
    let is_worktree = pointers::is_file(&git_dir.join("commondir"));
    let repo_root = resolve_main_git_dir(git_dir)
        .and_then(|main_git| main_git.parent().map(|p| p.to_path_buf()));
    (repo_root, is_worktree)
}
