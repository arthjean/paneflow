#![allow(clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const IN_PROCESS_GIT_CRATES: &[&str] =
    &["git2", "libgit2-sys", "gix", "gitoxide", "git-repository"];

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the crate sits two levels below the repository root")
        .to_path_buf()
}

fn locked_package_names(lockfile: &Path) -> BTreeSet<String> {
    let text = std::fs::read_to_string(lockfile)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", lockfile.display()));
    text.lines()
        .filter_map(|line| line.strip_prefix("name = \""))
        .filter_map(|rest| rest.strip_suffix('"'))
        .map(str::to_string)
        .collect()
}

fn is_in_process_git(name: &str) -> bool {
    IN_PROCESS_GIT_CRATES.contains(&name) || name.starts_with("gix-")
}

#[test]
fn no_lockfile_resolves_an_in_process_git_implementation() {
    let root = repository_root();
    for lockfile in [
        root.join("Cargo.lock"),
        root.join("crates/paneflow-browser-host/Cargo.lock"),
    ] {
        let names = locked_package_names(&lockfile);
        assert!(
            names.contains("serde"),
            "{} lists no package, so the check would pass on nothing",
            lockfile.display()
        );
        let found: Vec<&String> = names
            .iter()
            .filter(|name| is_in_process_git(name))
            .collect();
        assert!(
            found.is_empty(),
            "{} resolves {found:?}: git goes only through the git CLI (RULES.md R1.4)",
            lockfile.display()
        );
    }
}

#[test]
fn the_in_process_git_matcher_recognizes_gitoxide_and_libgit2() {
    assert!(is_in_process_git("gix"));
    assert!(is_in_process_git("gix-status"));
    assert!(is_in_process_git("git2"));
    assert!(is_in_process_git("libgit2-sys"));
    assert!(!is_in_process_git("paneflow-git"));
    assert!(!is_in_process_git("gimli"));
}
