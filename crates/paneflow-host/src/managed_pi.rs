use std::path::{Component, Path, PathBuf};

pub(crate) const RUNTIME: &str = "dev.mariozechner.pi";

pub(crate) fn launcher_for_entry(entry: &Path) -> Option<PathBuf> {
    if !entry.is_absolute() || entry.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    let mut path = entry;
    for name in [
        "cli.js",
        "bundle",
        "dist",
        "pi-coding-agent",
        "@earendil-works",
        "node_modules",
    ] {
        path = parent_of(path, name)?;
    }
    let version = path.file_name()?.to_str()?;
    if version.is_empty()
        || matches!(version, "." | "..")
        || !version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._+-".contains(&byte))
    {
        return None;
    }
    let install = parent_of(path.parent()?, "releases")?;
    let agent = parent_of(install, "install")?;
    parent_of(parent_of(agent, "agent")?, ".pi")?;
    Some(agent.join("bin").join("pi-launcher.js"))
}

pub(crate) fn launcher_for_program(program: &Path, entry: &Path) -> Option<PathBuf> {
    let name = program.file_name()?.to_str()?.to_ascii_lowercase();
    if !program.is_absolute() || !matches!(name.as_str(), "pi" | "pi.cmd" | "pi.ps1") {
        return None;
    }
    launcher_for_entry(entry)?;
    let expected = launcher_for_entry(&entry.canonicalize().ok()?)?;
    let sibling = program.parent()?.join("pi-launcher.js");
    crate::resume_rules::same_path(&expected, &sibling).then_some(expected)
}

fn parent_of<'a>(path: &'a Path, name: &str) -> Option<&'a Path> {
    let file = path.file_name()?.to_str()?;
    if file.eq_ignore_ascii_case(name) {
        path.parent()
    } else {
        None
    }
}
