use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use super::*;
use crate::fixture;

const DEADLINE: Duration = Duration::from_secs(60);
const CAP: u64 = 64 * 1024 * 1024;

fn real(cwd: &Path, args: &[&str]) -> Vec<u8> {
    let mut command = git(GitProfile::Probe, args);
    command.current_dir(cwd);
    let output = crate::command::run(command, DEADLINE, CAP).expect("git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn shown(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace('\0', " | ")
}

fn assert_name_status_parity(root: &Path, base: &str, label: &str) {
    let composed = name_status_listing(root, base, Instant::now() + DEADLINE, CAP)
        .expect("composed name-status");
    let expected = real(
        root,
        &["diff", "--name-status", "-M", "-z", "--no-color", base],
    );
    assert_eq!(shown(&composed), shown(&expected), "{label}: dock listing");
}

fn assert_diff_stat_parity(root: &Path, base: &str, label: &str) {
    let composed = diff_stat_listing(root, base, Instant::now() + DEADLINE, CAP)
        .expect("composed raw listing");
    assert!(!composed.truncated);
    let expected = real(root, &["diff-index", "--raw", "-z", base, "--"]);
    assert_eq!(
        shown(&composed.raw_z),
        shown(&expected),
        "{label}: badge listing"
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

fn body(seed: &str) -> String {
    (0..60)
        .map(|line| format!("{seed} line {line}\n"))
        .collect()
}

fn repo(root: &Path) {
    let files: Vec<(String, String)> = ["a.txt", "b.txt", "c.txt", "dir/d.txt", "dir/e.txt"]
        .iter()
        .map(|name| (name.to_string(), body(name)))
        .collect();
    let borrowed: Vec<(&str, &str)> = files
        .iter()
        .map(|(name, content)| (name.as_str(), content.as_str()))
        .collect();
    fixture::committed_repo(root, &borrowed);
}

#[test]
fn edits_deletions_and_staged_changes_list_like_git() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    repo(root);
    write(root, "a.txt", b"rewritten\n");
    std::fs::remove_file(root.join("b.txt")).expect("delete");
    write(root, "new.txt", b"staged new\n");
    fixture::run(root, &["add", "new.txt"]);
    write(root, "ita.txt", b"intent\n");
    fixture::run(root, &["add", "-N", "ita.txt"]);
    set_mtime(
        &root.join("c.txt"),
        SystemTime::now() - Duration::from_secs(60),
    );
    assert_name_status_parity(root, "HEAD", "edits");
    assert_diff_stat_parity(root, "HEAD", "edits");
}

#[test]
fn renames_pair_like_git_whether_staged_or_left_in_the_worktree() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    repo(root);
    std::fs::create_dir_all(root.join("moved")).expect("create moved");
    fixture::run(root, &["mv", "a.txt", "moved/a.txt"]);
    let mut edited = body("dir/d.txt");
    edited.push_str("one more line\n");
    std::fs::remove_file(root.join("dir/d.txt")).expect("delete");
    write(root, "renamed-d.txt", edited.as_bytes());
    fixture::run(root, &["add", "-N", "renamed-d.txt"]);
    write(
        root,
        "moved/a.txt",
        body("a.txt").replace("line 3", "LINE 3").as_bytes(),
    );
    std::fs::remove_file(root.join("c.txt")).expect("delete");
    assert_name_status_parity(root, "HEAD", "renames");
    assert_diff_stat_parity(root, "HEAD", "renames");
}

#[test]
fn a_racy_entry_is_settled_by_its_content_like_git_settles_it() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    repo(root);
    let racy = SystemTime::now() - Duration::from_secs(600);
    let same_size = body("a.txt").replace("line 1\n", "LINE 1\n");
    write(root, "a.txt", body("a.txt").as_bytes());
    set_mtime(&root.join("a.txt"), racy);
    fixture::run(root, &["add", "a.txt"]);
    write(root, "a.txt", same_size.as_bytes());
    set_mtime(&root.join("a.txt"), racy);
    write(root, "b.txt", body("b.txt").as_bytes());
    set_mtime(&root.join("b.txt"), racy);
    fixture::run(root, &["add", "b.txt"]);
    set_mtime(&root.join("b.txt"), racy);
    set_mtime(&root.join(".git").join("index"), racy);
    assert_name_status_parity(root, "HEAD", "racy");
    assert_diff_stat_parity(root, "HEAD", "racy");
}

#[test]
fn an_unborn_repository_diffs_against_the_empty_tree_like_git() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    fixture::init(root);
    write(root, "first.txt", b"first\n");
    write(root, "second.txt", b"second\n");
    fixture::run(root, &["add", "."]);
    write(root, "first.txt", b"edited\n");
    let empty = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
    assert_name_status_parity(root, empty, "unborn");
    assert_diff_stat_parity(root, empty, "unborn");
}

#[test]
fn merge_conflicts_list_like_git() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    repo(root);
    fixture::run(root, &["checkout", "-q", "-b", "side"]);
    write(root, "a.txt", b"side\n");
    fixture::commit_all(root, "side");
    fixture::run(root, &["checkout", "-q", "main"]);
    write(root, "a.txt", b"main\n");
    fixture::commit_all(root, "main");
    assert!(!fixture::git_succeeds(root, &["merge", "-q", "side"]));
    assert_name_status_parity(root, "HEAD", "conflicts");
    assert_diff_stat_parity(root, "HEAD", "conflicts");
}

fn add_submodule(root: &Path, name: &str) {
    let sub = root.join(name);
    fixture::committed_repo(&sub, &[("inner.txt", "inner\n")]);
    fixture::run(root, &["add", name]);
    let gitmodules = root.join(".gitmodules");
    let mut text = std::fs::read_to_string(&gitmodules).unwrap_or_default();
    text.push_str(&format!(
        "[submodule \"{name}\"]\n\tpath = {name}\n\turl = ./{name}\n"
    ));
    std::fs::write(&gitmodules, text).expect("write .gitmodules");
    fixture::run(root, &["add", ".gitmodules"]);
}

#[test]
fn submodules_list_like_git_diff_under_every_ignore_setting() {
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
    assert_name_status_parity(root, "HEAD", "submodules");
    fixture::run(root, &["config", "submodule.untracked.ignore", "none"]);
    assert_name_status_parity(root, "HEAD", "a submodule that counts untracked content");
    fixture::run(root, &["config", "--unset", "submodule.untracked.ignore"]);
    fixture::run(root, &["config", "diff.ignoreSubmodules", "none"]);
    assert_name_status_parity(root, "HEAD", "diff.ignoreSubmodules none");
    fixture::run(root, &["config", "diff.ignoreSubmodules", "dirty"]);
    assert_name_status_parity(root, "HEAD", "diff.ignoreSubmodules dirty");
}

#[test]
fn a_listing_cut_at_its_cap_is_a_truncated_head_whatever_git_exits_with() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    repo(root);
    let long = "t".repeat(116);
    let names: Vec<String> = (0..1300).map(|i| format!("{long}{i:04}")).collect();
    for name in &names {
        write(root, name, b"a\n");
    }
    fixture::commit_all(root, "seed");
    let past = SystemTime::now() - Duration::from_secs(3600);
    for name in &names {
        write(root, name, b"b\n");
        set_mtime(&root.join(name), past);
    }
    let cap = 4096;
    let listing = diff_stat_listing(root, "HEAD", Instant::now() + DEADLINE, cap)
        .expect("a listing past its cap is a truncated head, not a failure");
    assert!(listing.truncated);
    let records = parse_raw_z(&listing.raw_z, false);
    assert!(!records.is_empty() && records.len() < names.len());
    assert!(listing.raw_z.len() as u64 <= cap);
}

#[test]
fn the_diff_stat_listing_omits_only_the_unchanged_records_of_dirty_submodules() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    repo(root);
    for name in ["dirty", "moved"] {
        add_submodule(root, name);
    }
    fixture::commit_all(root, "submodules");
    write(&root.join("dirty"), "inner.txt", b"edited inside\n");
    write(&root.join("moved"), "next.txt", b"next\n");
    fixture::commit_all(&root.join("moved"), "advance");
    write(root, "a.txt", b"edited\n");
    let composed = diff_stat_listing(root, "HEAD", Instant::now() + DEADLINE, CAP)
        .expect("composed raw listing");
    let expected = real(root, &["diff-index", "--raw", "-z", "HEAD", "--"]);
    let without_unchanged_dirt: Vec<RawRecord> = parse_raw_z(&expected, false)
        .into_iter()
        .filter(|record| !(is_gitlink_mode(record.new_mode) && record.old_oid == record.new_oid))
        .collect();
    assert_eq!(
        shown(&composed.raw_z),
        shown(&render_raw_z(&without_unchanged_dirt))
    );
}

#[test]
fn ambiguous_renames_and_the_rename_limit_pair_like_git() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let names = [
        "x/util.rs",
        "y/util.rs",
        "z/util.rs",
        "lib.rs",
        "mod.rs",
        "big.txt",
    ];
    let files: Vec<(String, String)> = names
        .iter()
        .map(|name| (name.to_string(), body("shared")))
        .collect();
    let borrowed: Vec<(&str, &str)> = files
        .iter()
        .map(|(name, content)| (name.as_str(), content.as_str()))
        .collect();
    fixture::committed_repo(root, &borrowed);
    for (from, to, tweak) in [
        ("x/util.rs", "w/util.rs", "line 5"),
        ("y/util.rs", "v/helpers.rs", "line 9"),
        ("lib.rs", "core.rs", "line 1"),
        ("big.txt", "huge.txt", "line 2"),
    ] {
        std::fs::remove_file(root.join(from)).expect("delete");
        write(
            root,
            to,
            body("shared").replace(tweak, "CHANGED").as_bytes(),
        );
        fixture::run(root, &["add", "-N", to]);
    }
    fixture::run(root, &["mv", "mod.rs", "mods.rs"]);
    assert_name_status_parity(root, "HEAD", "ambiguous renames");
    fixture::run(root, &["config", "diff.renameLimit", "1"]);
    assert_name_status_parity(root, "HEAD", "a rename limit of one");
}

#[test]
fn one_probe_queries_the_filter_drivers_once_when_the_config_cannot_be_cached() {
    use crate::counters::{counted_on_this_thread, subcommand_counter};
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    repo(root);
    fixture::run(root, &["config", "extensions.worktreeConfig", "true"]);
    std::fs::remove_file(root.join("a.txt")).expect("delete");
    write(root, "renamed.txt", body("a.txt").as_bytes());
    fixture::run(root, &["add", "-N", "renamed.txt"]);
    let config = subcommand_counter(Some("config"));
    let before = counted_on_this_thread(config);
    name_status_listing(root, "HEAD", Instant::now() + DEADLINE, CAP).expect("listing");
    assert_eq!(
        counted_on_this_thread(config) - before,
        1,
        "the listing and the rename hashing share one filter query"
    );
}
