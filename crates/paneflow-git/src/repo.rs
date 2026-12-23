use std::path::PathBuf;

use crate::pointers;

pub fn read_capped(path: &std::path::Path, limit: u64) -> std::io::Result<String> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let mut content = String::new();
    file.take(limit).read_to_string(&mut content)?;
    Ok(content)
}

pub fn find_git_dir(cwd: &str) -> Option<std::path::PathBuf> {
    let mut search_dir = std::path::Path::new(cwd);
    let git_path = loop {
        let candidate = search_dir.join(".git");
        if let Ok(found) = candidate.symlink_metadata() {
            if found.is_symlink() {
                pointers::refuse_a_way_to_a_share(&candidate).ok()?;
            }
            if candidate.exists() {
                break candidate;
            }
        }
        search_dir = search_dir.parent()?;
    };

    if git_path.is_dir() {
        return Some(git_path);
    }
    let content = pointers::read(&git_path).ok()??;
    let gitdir = content.trim().strip_prefix("gitdir: ")?;
    let base = git_path.parent().unwrap_or(std::path::Path::new(cwd));
    pointers::place_named_in(&git_path, base, gitdir).ok()
}

pub fn canonicalize_or(path: &std::path::Path) -> std::path::PathBuf {
    strip_verbatim_prefix(std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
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
    let is_worktree = git_dir.join("commondir").is_file();
    let repo_root = resolve_main_git_dir(git_dir)
        .and_then(|main_git| main_git.parent().map(|p| p.to_path_buf()));
    (repo_root, is_worktree)
}

pub fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let stripped = path.to_str().and_then(|s| {
        s.strip_prefix(r"\\?\UNC\")
            .map(|rest| PathBuf::from(format!(r"\\{rest}")))
            .or_else(|| s.strip_prefix(r"\\?\").map(PathBuf::from))
    });
    stripped.unwrap_or(path)
}
