use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::fixture;
use crate::status::{StatusOptions, StatusScope, UntrackedFiles, status};
use crate::worktree::{self, test_support::scoped_root};

const DEADLINE: Duration = Duration::from_secs(60);
const CAP: u64 = 1 << 20;

fn configure(repo: &Path, settings: &[(&str, &str)]) {
    for (key, value) in settings {
        fixture::run(repo, &["config", key, value]);
    }
}

fn read(file: PathBuf) -> String {
    std::fs::read_to_string(file).unwrap()
}

#[test]
fn a_new_worktree_and_a_switch_run_the_filters_and_hooks_of_the_repository() {
    let bench = tempfile::tempdir().unwrap();
    let _root = scoped_root(bench.path().join("worktrees"));
    let repo = bench.path().join("repo");
    fixture::committed_repo(
        &repo,
        &[(".gitattributes", "*.txt filter=shout\n"), ("a.txt", "a\n")],
    );
    fixture::run(&repo, &["switch", "-q", "-c", "other"]);
    std::fs::write(repo.join("a.txt"), "other\n").unwrap();
    fixture::commit_all(&repo, "other");
    fixture::run(&repo, &["switch", "-q", "main"]);
    configure(
        &repo,
        &[
            ("filter.shout.clean", "tr A-Z a-z"),
            ("filter.shout.smudge", "tr a-z A-Z"),
        ],
    );
    let hook = repo.join(".git/hooks/post-checkout");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho ran > hooked\n").unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let left_by_the_hook = |checkout: &Path| {
        let left = checkout.join("hooked");
        assert_eq!(read(left.clone()), "ran\n");
        std::fs::remove_file(left).unwrap();
    };

    let made = worktree::create_branch_checkout(&repo, "feat/x", None).unwrap();
    assert_eq!(read(made.path.join("a.txt")), "A\n");
    left_by_the_hook(&made.path);

    worktree::switch_checkout(&repo, "other", None).unwrap();
    assert_eq!(read(repo.join("a.txt")), "OTHER\n");
    left_by_the_hook(&repo);

    let switched = worktree::switch_branch(&repo, "main", DEADLINE, CAP).unwrap();
    assert!(switched.status.success());
    assert_eq!(read(repo.join("a.txt")), "A\n");
    left_by_the_hook(&repo);
}

#[test]
fn a_switch_and_a_new_branch_run_no_filter_of_a_modified_submodule() {
    let bench = tempfile::tempdir().unwrap();
    let repo = bench.path().join("repo");
    let nested = repo.join("nested");
    fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
    fixture::committed_repo(
        &nested,
        &[(".gitattributes", "* filter=marked\n"), ("a.txt", "a\n")],
    );
    let head = fixture::run(&nested, &["rev-parse", "HEAD"]);
    let gitlink = format!("160000,{},nested", head.trim());
    fixture::run(&repo, &["update-index", "--add", "--cacheinfo", &gitlink]);
    fixture::run(&repo, &["commit", "-q", "-m", "submodule"]);
    fixture::run(&repo, &["branch", "other"]);
    let marker = bench.path().join("ran");
    let marked = format!(
        "echo ran >> '{}'; cat",
        marker.display().to_string().replace('\\', "/")
    );
    configure(&nested, &[("filter.marked.clean", &marked)]);
    std::fs::write(nested.join("a.txt"), "changed\n").unwrap();

    worktree::switch_checkout(&repo, "other", None).unwrap();
    worktree::switch_checkout(&repo, "", Some("main")).unwrap();
    worktree::switch_checkout(&repo, "new", Some("other")).unwrap();
    worktree::create_branch_here(&repo, &repo, "newer").unwrap();

    assert_eq!(
        fixture::run(&repo, &["branch", "--show-current"]).trim(),
        "newer"
    );
    assert!(!marker.exists());
    assert_eq!(read(nested.join("a.txt")), "changed\n");
}

#[test]
fn a_tracked_file_named_nul_hides_no_other_change() {
    let bench = tempfile::tempdir().unwrap();
    let repo = bench.path().join("repo");
    fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
    configure(&repo, &[("core.protectNTFS", "false")]);
    let blob = fixture::run(&repo, &["hash-object", "-w", "a.txt"]);
    let entry = format!("100644,{},nul", blob.trim());
    fixture::run(&repo, &["update-index", "--add", "--cacheinfo", &entry]);
    fixture::run(&repo, &["commit", "-q", "-m", "nul"]);
    std::fs::write(repo.join("a.txt"), "changed\n").unwrap();

    let options = StatusOptions {
        untracked: UntrackedFiles::All,
        ignore_submodules: None,
        scope: StatusScope::Repository,
        output_cap: CAP,
    };
    let status = status(&repo, &options, Instant::now() + DEADLINE).unwrap();
    assert!(
        status.entries.iter().any(|entry| entry.path == b"a.txt"),
        "{status:?}"
    );
    let listed =
        crate::worktree_diff::name_status_listing(&repo, "HEAD", Instant::now() + DEADLINE, CAP)
            .unwrap();
    let listed = String::from_utf8_lossy(&listed);
    assert!(listed.contains("M\0a.txt\0"), "{listed:?}");
}

#[test]
fn an_old_scratch_folder_that_may_hold_commits_is_never_swept() {
    let bench = tempfile::tempdir().unwrap();
    let kept = ["config-1-1-0", "worktree-1-1-1"];
    for name in kept.iter().chain(&["renames-1-1-2"]) {
        std::fs::create_dir_all(bench.path().join(name).join(".git/objects/ab")).unwrap();
    }
    std::fs::write(bench.path().join("index-1-1-3"), "").unwrap();

    crate::snapshot::sweep_stale(bench.path(), u64::MAX);

    let mut left: Vec<String> = std::fs::read_dir(bench.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, kept);
}
