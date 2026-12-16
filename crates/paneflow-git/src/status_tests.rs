use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use super::*;
use crate::command::{GitProfile, git};
use crate::fixture;

const DEADLINE: Duration = Duration::from_secs(60);

fn deadline() -> Instant {
    Instant::now() + DEADLINE
}

fn options(scope: StatusScope) -> StatusOptions {
    StatusOptions {
        untracked: UntrackedFiles::All,
        ignore_submodules: None,
        scope,
        output_cap: 64 * 1024 * 1024,
    }
}

fn real_status(cwd: &Path, extra: &[&str]) -> Vec<(String, String)> {
    let mut args = vec![
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--no-renames",
    ];
    args.extend_from_slice(extra);
    let mut command = git(GitProfile::Probe, &args);
    command.current_dir(cwd);
    let output = crate::command::run(command, DEADLINE, 64 * 1024 * 1024).expect("git status");
    assert!(
        output.status.success(),
        "git status failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut entries: Vec<(String, String)> = output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
        .map(|record| {
            let text = String::from_utf8_lossy(record).into_owned();
            (text[..2].to_string(), text[3..].to_string())
        })
        .collect();
    entries.sort();
    entries
}

fn composed(cwd: &Path, options: &StatusOptions) -> Vec<(String, String)> {
    let status = status(cwd, options, deadline()).expect("composed status");
    let mut entries: Vec<(String, String)> = status
        .entries
        .iter()
        .map(|entry| {
            (
                String::from_utf8_lossy(&entry.code).into_owned(),
                String::from_utf8_lossy(&entry.path).into_owned(),
            )
        })
        .collect();
    entries.sort();
    entries
}

fn assert_parity(root: &Path, label: &str) {
    assert_eq!(
        composed(root, &options(StatusScope::Repository)),
        real_status(root, &[]),
        "{label}: the composed status differs from git status"
    );
}

fn write(root: &Path, name: &str, content: &[u8]) {
    let path = root.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent");
    }
    std::fs::write(path, content).expect("write");
}

fn set_mtime(path: &Path, when: SystemTime) {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("open for mtime")
        .set_modified(when)
        .expect("set mtime");
}

fn index_path(root: &Path) -> std::path::PathBuf {
    root.join(".git").join("index")
}

fn repo(root: &Path) {
    fixture::committed_repo(
        root,
        &[
            ("same.txt", "aaaa\n"),
            ("grow.txt", "short\n"),
            ("touch.txt", "touch\n"),
            ("gone.txt", "gone\n"),
            ("src/deep/file.rs", "fn main() {}\n"),
            ("src/keep.rs", "keep\n"),
            (".gitignore", "*.log\nignored-dir/\n"),
        ],
    );
}

#[test]
fn a_clean_repository_has_no_entries_in_either_status() {
    let tmp = tempfile::tempdir().expect("tempdir");
    repo(tmp.path());
    assert_parity(tmp.path(), "clean");
    assert!(composed(tmp.path(), &options(StatusScope::Repository)).is_empty());
}

#[test]
fn worktree_edits_deletions_and_untracked_files_match_git_status() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    repo(root);
    let old = SystemTime::now() - Duration::from_secs(3600);
    write(root, "same.txt", b"bbbb\n");
    write(root, "grow.txt", b"much longer now\n");
    write(root, "touch.txt", b"touch\n");
    set_mtime(&root.join("touch.txt"), old);
    std::fs::remove_file(root.join("gone.txt")).expect("delete");
    write(root, "new.txt", b"new\n");
    write(root, "fresh/dir/a.txt", b"a\n");
    write(root, "debug.log", b"ignored\n");
    write(root, "ignored-dir/x.txt", b"ignored\n");
    assert_parity(root, "worktree edits");
}

#[test]
fn staged_changes_combine_with_worktree_changes_like_git_status() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    repo(root);
    write(root, "same.txt", b"staged\n");
    fixture::run(root, &["add", "same.txt"]);
    write(root, "same.txt", b"then edited again\n");
    write(root, "added.txt", b"added\n");
    fixture::run(root, &["add", "added.txt"]);
    fixture::run(root, &["rm", "-q", "--cached", "gone.txt"]);
    write(root, "staged-then-deleted.txt", b"x\n");
    fixture::run(root, &["add", "staged-then-deleted.txt"]);
    std::fs::remove_file(root.join("staged-then-deleted.txt")).expect("delete");
    fixture::run(root, &["rm", "-q", "src/keep.rs"]);
    write(root, "ita.txt", b"intent\n");
    fixture::run(root, &["add", "-N", "ita.txt"]);
    assert_parity(root, "staged");
}

#[test]
fn a_same_second_rewrite_of_the_same_size_is_found_like_git_status_finds_it() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    repo(root);
    let racy = SystemTime::now() - Duration::from_secs(600);
    write(root, "same.txt", b"cccc\n");
    set_mtime(&root.join("same.txt"), racy);
    fixture::run(root, &["add", "same.txt"]);
    write(root, "same.txt", b"dddd\n");
    set_mtime(&root.join("same.txt"), racy);
    set_mtime(&index_path(root), racy);
    let entries = composed(root, &options(StatusScope::Repository));
    assert!(
        entries.contains(&("MM".to_string(), "same.txt".to_string())),
        "the racy rewrite must read as modified, got {entries:?}"
    );
    assert_parity(root, "racy rewrite");

    write(root, "same.txt", b"cccc\n");
    set_mtime(&root.join("same.txt"), racy);
    assert_parity(root, "racy but unchanged");
}

#[test]
fn a_smudged_entry_of_size_zero_is_hashed_like_git_status_hashes_it() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    repo(root);
    let now = SystemTime::now();
    set_mtime(&root.join("same.txt"), now);
    fixture::run(root, &["update-index", "--add", "same.txt"]);
    set_mtime(&index_path(root), now);
    fixture::run(root, &["update-index", "--add", "grow.txt"]);
    assert_parity(root, "smudged");
}

#[test]
fn skip_worktree_and_assume_unchanged_entries_stay_hidden_like_git_status() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    repo(root);
    fixture::run(root, &["update-index", "--skip-worktree", "same.txt"]);
    fixture::run(root, &["update-index", "--assume-unchanged", "grow.txt"]);
    write(root, "same.txt", b"zzzz\n");
    write(root, "grow.txt", b"changed and longer\n");
    assert_parity(root, "skip-worktree");
}

#[test]
fn line_ending_conversion_decides_like_git_status() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    fixture::init(root);
    write(root, ".gitattributes", b"*.txt text eol=lf\n");
    write(root, "doc.txt", b"one\ntwo\n");
    write(root, "raw.bin", b"one\r\ntwo\r\n");
    fixture::commit_all(root, "init");
    let old = SystemTime::now() - Duration::from_secs(3600);
    write(root, "doc.txt", b"one\r\ntwo");
    set_mtime(&root.join("doc.txt"), old);
    assert_parity(root, "crlf, same size, converted");
    write(root, "doc.txt", b"one\r\ntwo\r\n");
    assert_parity(root, "crlf only");
    std::fs::remove_file(root.join(".gitattributes")).expect("delete attributes");
    assert_parity(root, "attributes deleted from the worktree");
    fixture::run(root, &["config", "core.autocrlf", "true"]);
    write(root, "raw.bin", b"one\ntwo\n\n");
    assert_parity(root, "autocrlf");
}

#[test]
fn merge_conflicts_report_the_same_codes_as_git_status() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    repo(root);
    fixture::run(root, &["checkout", "-q", "-b", "side"]);
    write(root, "same.txt", b"side\n");
    write(root, "both-added.txt", b"side\n");
    std::fs::remove_file(root.join("gone.txt")).expect("delete");
    write(root, "grow.txt", b"side change\n");
    fixture::commit_all(root, "side");
    fixture::run(root, &["checkout", "-q", "main"]);
    write(root, "same.txt", b"main\n");
    write(root, "both-added.txt", b"main\n");
    write(root, "gone.txt", b"main edit\n");
    std::fs::remove_file(root.join("grow.txt")).expect("delete");
    fixture::commit_all(root, "main");
    assert!(!fixture::git_succeeds(root, &["merge", "-q", "side"]));
    assert_parity(root, "conflicts");
}

#[test]
fn an_unborn_repository_lists_its_staged_files_like_git_status() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    fixture::init(root);
    write(root, "first.txt", b"first\n");
    fixture::run(root, &["add", "first.txt"]);
    write(root, "first.txt", b"edited\n");
    write(root, "untracked.txt", b"u\n");
    assert_parity(root, "unborn");
}

#[test]
fn a_nested_repository_and_a_file_replaced_by_a_directory_match_git_status() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    repo(root);
    fixture::init(&root.join("nested"));
    write(&root.join("nested"), "inner.txt", b"inner\n");
    std::fs::remove_file(root.join("touch.txt")).expect("delete");
    write(root, "touch.txt/inside.txt", b"inside\n");
    assert_parity(root, "nested");
}

#[test]
fn a_split_index_reads_through_the_private_copy() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    repo(root);
    fixture::run(root, &["config", "core.splitIndex", "true"]);
    fixture::run(root, &["update-index", "--split-index"]);
    write(root, "same.txt", b"eeee\n");
    write(root, "added.txt", b"added\n");
    fixture::run(root, &["add", "added.txt"]);
    assert_parity(root, "split index");
}

#[test]
fn the_working_directory_scope_matches_git_status_limited_to_dot() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    repo(root);
    write(root, "src/keep.rs", b"changed\n");
    write(root, "src/deep/new.rs", b"new\n");
    write(root, "same.txt", b"ffff\n");
    let sub = root.join("src");
    let status = status(&sub, &options(StatusScope::WorkingDirectory), deadline()).expect("status");
    assert_eq!(status.prefix, b"src/".to_vec());
    let mut scoped: Vec<(String, String)> = status
        .entries
        .iter()
        .map(|entry| {
            (
                String::from_utf8_lossy(&entry.code).into_owned(),
                String::from_utf8_lossy(&entry.path).into_owned(),
            )
        })
        .collect();
    scoped.sort();
    assert_eq!(scoped, real_status(&sub, &["--", "."]));
}

#[test]
fn submodule_states_and_ignore_settings_match_git_status_and_git_diff() {
    use crate::worktree_diff::tests::{add_submodule, assert_name_status_parity};
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    repo(root);
    for name in ["clean", "modified", "untracked", "moved", "ignored"] {
        add_submodule(root, name);
    }
    fixture::commit_all(root, "submodules");
    write(&root.join("modified"), "inner.txt", b"edited inside\n");
    write(&root.join("untracked"), "loose.txt", b"loose\n");
    write(&root.join("moved"), "next.txt", b"next\n");
    fixture::commit_all(&root.join("moved"), "advance");
    write(&root.join("ignored"), "inner.txt", b"hidden edit\n");
    fixture::run(root, &["config", "submodule.ignored.ignore", "all"]);
    assert_parity(root, "submodules");
    assert_name_status_parity(root, "HEAD", "git diff: submodules");
    fixture::run(root, &["config", "submodule.untracked.ignore", "none"]);
    assert_name_status_parity(
        root,
        "HEAD",
        "git diff: a submodule that counts untracked content",
    );
    fixture::run(root, &["config", "--unset", "submodule.untracked.ignore"]);
    fixture::run(root, &["config", "diff.ignoreSubmodules", "none"]);
    assert_name_status_parity(root, "HEAD", "git diff: diff.ignoreSubmodules none");
    fixture::run(root, &["config", "diff.ignoreSubmodules", "dirty"]);
    assert_name_status_parity(root, "HEAD", "git diff: diff.ignoreSubmodules dirty");
    fixture::run(root, &["config", "--unset", "diff.ignoreSubmodules"]);

    fixture::run(root, &["config", "submodule.untracked.ignore", "untracked"]);
    fixture::run(root, &["config", "submodule.modified.ignore", "dirty"]);
    assert_parity(root, "submodule ignore settings");

    fixture::run(root, &["config", "diff.ignoreSubmodules", "dirty"]);
    fixture::run(root, &["config", "--unset", "submodule.untracked.ignore"]);
    assert_parity(root, "diff.ignoreSubmodules");

    let forced = StatusOptions {
        ignore_submodules: Some(IgnoreSubmodules::None),
        ..options(StatusScope::Repository)
    };
    assert_eq!(
        composed(root, &forced),
        real_status(root, &["--ignore-submodules=none"]),
        "an explicit --ignore-submodules=none overrides every setting"
    );
}

#[cfg(unix)]
#[test]
fn symlinks_and_executable_bits_match_git_status() {
    use std::os::unix::fs::PermissionsExt as _;
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    repo(root);
    std::os::unix::fs::symlink("same.txt", root.join("link")).expect("symlink");
    std::os::unix::fs::symlink("grow.txt", root.join("relink")).expect("symlink");
    fixture::commit_all(root, "links");
    std::fs::remove_file(root.join("relink")).expect("unlink");
    std::os::unix::fs::symlink("touch.txt", root.join("relink")).expect("symlink");
    std::fs::set_permissions(
        root.join("src/keep.rs"),
        std::fs::Permissions::from_mode(0o755),
    )
    .expect("chmod");
    std::fs::remove_file(root.join("same.txt")).expect("delete");
    std::os::unix::fs::symlink("grow.txt", root.join("same.txt")).expect("symlink");
    assert_parity(root, "symlinks");
}

fn seeded(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

#[test]
fn random_worktree_and_index_operations_keep_parity_with_git_status() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    repo(root);
    let names = [
        "same.txt",
        "grow.txt",
        "touch.txt",
        "gone.txt",
        "src/keep.rs",
        "src/deep/file.rs",
        "extra/one.txt",
        "extra/two.txt",
    ];
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let base = SystemTime::now() - Duration::from_secs(7200);
    for step in 0..30 {
        let name = names[(seeded(&mut seed) % names.len() as u64) as usize];
        let path = root.join(name);
        match seeded(&mut seed) % 8 {
            0 | 1 => write(
                root,
                name,
                format!("{:04}\n", seeded(&mut seed) % 10_000).as_bytes(),
            ),
            2 => write(root, name, format!("grown {step}\n").as_bytes()),
            3 => {
                let _ = std::fs::remove_file(&path);
            }
            4 => {
                let _ = fixture::git_succeeds(root, &["add", "-A", "--", name]);
            }
            5 => {
                if path.exists() {
                    set_mtime(&path, base + Duration::from_secs(step));
                }
            }
            6 => {
                let _ = fixture::git_succeeds(root, &["reset", "-q", "--", name]);
            }
            _ => {
                if path.exists() {
                    let racy = base + Duration::from_secs(5000 + step);
                    set_mtime(&path, racy);
                    let _ = fixture::git_succeeds(root, &["add", "--", name]);
                    write(
                        root,
                        name,
                        format!("{:04}\n", seeded(&mut seed) % 10_000).as_bytes(),
                    );
                    set_mtime(&path, racy);
                    set_mtime(&index_path(root), racy);
                }
            }
        }
        assert_parity(root, &format!("step {step}"));
    }
}

fn same_size_body(generation: usize) -> String {
    format!(
        "{generation:08}\n{}",
        format!("{}\n", "x".repeat(1023)).repeat(480)
    )
}

#[test]
fn a_truncating_agent_write_never_fails_while_the_teardown_cleanliness_check_runs() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    const PROBE_ROUNDS: usize = 40;
    for racy in [false, true] {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("repo");
        fixture::committed_repo(&root, &[("tracked.txt", &same_size_body(99_999_999))]);
        let tracked = root.join("tracked.txt");
        if !racy {
            set_mtime(&tracked, SystemTime::now() - Duration::from_secs(3600));
            fixture::run(&root, &["update-index", "--refresh"]);
        }
        let rounds = Arc::new(AtomicUsize::new(0));
        let probes = {
            let root = root.clone();
            let rounds = rounds.clone();
            std::thread::spawn(move || {
                let mut verdicts = Vec::new();
                for _ in 0..PROBE_ROUNDS {
                    verdicts.push(crate::worktree::is_clean(&root));
                    rounds.fetch_add(1, Ordering::Relaxed);
                }
                verdicts
            })
        };
        let mut writes = 0usize;
        let mut failures: std::collections::BTreeMap<Option<i32>, usize> = Default::default();
        while rounds.load(Ordering::Relaxed) < PROBE_ROUNDS {
            if racy {
                let _ = std::fs::write(&tracked, same_size_body(99_999_999));
                let _ = fixture::git_succeeds(&root, &["add", "tracked.txt"]);
            }
            if let Err(error) = std::fs::write(&tracked, same_size_body(writes)) {
                *failures.entry(error.raw_os_error()).or_default() += 1;
            }
            writes += 1;
        }
        let verdicts = probes.join().expect("probe thread");
        assert!(
            failures.is_empty(),
            "racy={racy}: {failures:?} failed writes out of {writes} (raw OS error 1224 is a mapped section)"
        );
        assert!(
            verdicts.iter().all(Result::is_ok),
            "racy={racy}: every check completes: {verdicts:?}"
        );
    }
}

#[test]
fn a_status_past_its_output_cap_reports_truncation_instead_of_entries() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    fixture::committed_repo(root, &[("tracked.txt", "one\n")]);
    std::fs::write(root.join("tracked.txt"), "two\n").expect("edit");
    std::fs::write(root.join("new.txt"), "new\n").expect("untracked");
    let full = status(root, &options(StatusScope::Repository), deadline()).expect("status");
    assert!(!full.truncated);
    let exact = full.porcelain_v1_z().len() as u64;
    let at_cap = StatusOptions {
        output_cap: exact,
        ..options(StatusScope::Repository)
    };
    assert_eq!(status(root, &at_cap, deadline()).expect("status"), full);
    let below_cap = StatusOptions {
        output_cap: exact - 1,
        ..options(StatusScope::Repository)
    };
    let truncated = status(root, &below_cap, deadline()).expect("status");
    assert!(truncated.truncated);
    assert!(truncated.entries.is_empty());
    let tiny = StatusOptions {
        output_cap: 1,
        ..options(StatusScope::Repository)
    };
    assert!(status(root, &tiny, deadline()).expect("status").truncated);
}

#[test]
fn the_removal_check_calls_a_worktree_with_more_changes_than_its_cap_unclean() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    fixture::committed_repo(root, &[("tracked.txt", "one\n")]);
    assert_eq!(crate::worktree::is_clean_with_cap(root, 1), Ok(true));
    for index in 0..2 {
        std::fs::write(root.join(format!("untracked-{index}.txt")), "x").expect("write");
    }
    let capped = status(
        root,
        &StatusOptions {
            output_cap: 1,
            ..options(StatusScope::Repository)
        },
        deadline(),
    )
    .expect("status");
    assert!(capped.truncated && capped.entries.is_empty());
    assert_eq!(crate::worktree::is_clean_with_cap(root, 1), Ok(false));
}
