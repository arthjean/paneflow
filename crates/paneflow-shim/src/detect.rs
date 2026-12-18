use std::env;
use std::path::{Path, PathBuf};

use paneflow_agent_config::command_alias_literal;

pub(crate) fn detect_tool() -> Option<&'static str> {
    detect_tool_from_stem(&invoked_stem()?)
}

pub(crate) fn invoked_stem() -> Option<String> {
    let exe = env::current_exe().ok()?;
    exe.file_stem()?.to_str().map(str::to_owned)
}

pub(crate) fn detect_tool_from_stem(stem: &str) -> Option<&'static str> {
    command_alias_literal(stem)
}

#[cfg(unix)]
pub(crate) fn candidate_names(tool: &str) -> Vec<String> {
    vec![tool.to_owned()]
}

#[cfg(windows)]
pub(crate) fn candidate_names(tool: &str) -> Vec<String> {
    vec![format!("{tool}.exe"), format!("{tool}.cmd")]
}

pub(crate) fn find_real_binary(tool: &str, excluded: &[PathBuf]) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    let self_exe = env::current_exe().ok();
    let self_dir = self_exe
        .as_deref()
        .and_then(|p| p.parent().map(Path::to_path_buf));

    find_real_binary_in(
        tool,
        env::split_paths(&path_var),
        self_dir.as_deref(),
        self_exe.as_deref(),
        excluded,
    )
}

pub(crate) fn find_real_binary_in<I>(
    tool: &str,
    path_entries: I,
    self_dir: Option<&Path>,
    self_exe: Option<&Path>,
    excluded: &[PathBuf],
) -> Option<PathBuf>
where
    I: IntoIterator<Item = PathBuf>,
{
    let self_canon = self_dir.and_then(|d| std::fs::canonicalize(d).ok());
    let self_identity = self_exe.and_then(file_identity);
    let candidates = candidate_names(tool);

    for dir in path_entries {
        if same_canonical_dir(&self_canon, &dir) || is_helper_dir(&dir) {
            continue;
        }
        for name in &candidates {
            let candidate = dir.join(name);
            if !candidate.is_file() {
                continue;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let executable = std::fs::metadata(&candidate)
                    .map(|m| m.permissions().mode() & 0o111 != 0)
                    .unwrap_or(false);
                if !executable {
                    continue;
                }
            }
            if is_same_file_as_shim(&self_identity, &candidate) {
                eprintln!(
                    "paneflow-shim: skipping {} -- matches shim identity (hardlink loop guard)",
                    candidate.display()
                );
                continue;
            }
            if is_excluded(excluded, &candidate) {
                continue;
            }
            return Some(candidate);
        }
    }
    None
}

fn is_excluded(excluded: &[PathBuf], candidate: &Path) -> bool {
    if excluded.is_empty() {
        return false;
    }
    let identity = file_identity(candidate);
    excluded
        .iter()
        .any(|known| known == candidate || is_same_file_as_shim(&identity, known))
}

pub(crate) const HOOK_BINARY_NAME: &str = if cfg!(windows) {
    "paneflow-ai-hook.exe"
} else {
    "paneflow-ai-hook"
};

const SERVER_BINARY_NAMES: [&str; 2] = if cfg!(windows) {
    ["paneflow-server.exe", "paneflow-host.exe"]
} else {
    ["paneflow-server", "paneflow-host"]
};

pub(crate) fn is_helper_dir(dir: &Path) -> bool {
    dir.join(HOOK_BINARY_NAME).is_file()
        && (is_versioned_cache_dir(dir) || is_packaged_bin_dir(dir))
}

fn is_versioned_cache_dir(dir: &Path) -> bool {
    let bin = dir.parent();
    let cache = bin.and_then(Path::parent);
    dir.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(|c: char| c.is_ascii_digit()))
        && bin.and_then(Path::file_name) == Some("bin".as_ref())
        && cache.and_then(Path::file_name) == Some("cache".as_ref())
}

fn is_packaged_bin_dir(dir: &Path) -> bool {
    dir.file_name() == Some("bin".as_ref())
        && dir.parent().is_some_and(|parent| {
            SERVER_BINARY_NAMES
                .iter()
                .any(|name| parent.join(name).is_file())
        })
}

pub(crate) fn launched_as_another_shims_target(
    target: Option<&std::ffi::OsStr>,
    self_exe: Option<&Path>,
) -> bool {
    match (target, self_exe) {
        (Some(target), Some(self_exe)) => {
            let target = Path::new(target);
            target == self_exe || is_same_file_as_shim(&file_identity(self_exe), target)
        }
        _ => false,
    }
}

pub(crate) fn file_identity(path: &Path) -> Option<same_file::Handle> {
    same_file::Handle::from_path(path).ok()
}

pub(crate) fn is_same_file_as_shim(
    self_identity: &Option<same_file::Handle>,
    candidate: &Path,
) -> bool {
    match (self_identity.as_ref(), file_identity(candidate)) {
        (Some(a), Some(b)) => a == &b,
        _ => false,
    }
}

pub(crate) fn same_canonical_dir(self_canon: &Option<PathBuf>, dir: &Path) -> bool {
    match (self_canon, std::fs::canonicalize(dir).ok()) {
        (Some(s), Some(d)) => *s == d,
        _ => false,
    }
}
