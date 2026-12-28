use std::path::{Path, PathBuf};

use crate::fixture;
use crate::worktree::{
    self, Snapshot,
    test_support::{RootGuard, scoped_root},
};

struct Bench {
    _root: RootGuard,
    dir: tempfile::TempDir,
    repo: PathBuf,
}

impl Bench {
    fn with(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        crate::hardening::read_sandboxed_folders_from(&home);
        let repo = dir.path().join("repo");
        fixture::committed_repo(&repo, files);
        Self {
            _root: scoped_root(dir.path().join("worktrees")),
            dir,
            repo,
        }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn checkout(&self) -> PathBuf {
        let checkout = worktree::create_branch_checkout(&self.repo, "feat/x", None)
            .unwrap()
            .path;
        assert!(checkout.starts_with(self.dir.path()));
        checkout
    }

    fn remove(&self, checkout: &Path) -> Option<Snapshot> {
        let snapshot = worktree::snapshot_and_remove(&self.repo, checkout).unwrap();
        assert!(!checkout.exists());
        snapshot
    }

    fn remove_and_restore(&self, checkout: &Path) -> PathBuf {
        let snapshot = self.remove(checkout).expect("the changes are saved");
        worktree::restore_snapshot(&self.repo, &snapshot).unwrap()
    }

    fn refuses_to_remove(&self, checkout: &Path, because: &str) {
        let refused = worktree::snapshot_and_remove(&self.repo, checkout).unwrap_err();
        assert!(refused.contains(because), "{refused}");
        assert_eq!(worktree::list_snapshots(&self.repo).unwrap(), []);
        assert!(checkout.join(".git").exists());
    }
}

fn write(folder: &Path, name: &str, text: &str) {
    let path = folder.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn read(folder: &Path, name: &str) -> String {
    std::fs::read_to_string(folder.join(name)).unwrap_or_else(|error| format!("{name}: {error}"))
}

fn status(checkout: &Path) -> String {
    fixture::run(checkout, &["status", "--porcelain", "--no-renames"])
}

#[test]
fn an_edit_of_a_file_both_tracked_and_ignored_comes_back() {
    let bench = Bench::with(&[("local.env", "committed\n"), ("config/app.toml", "a\n")]);
    write(&bench.repo, ".gitignore", "local.env\nconfig/\n");
    fixture::commit_all(&bench.repo, "ignore");
    let checkout = bench.checkout();
    write(&checkout, "local.env", "edited\n");
    write(&checkout, "config/app.toml", "edited too\n");

    let restored = bench.remove_and_restore(&checkout);

    assert_eq!(read(&restored, "local.env"), "edited\n");
    assert_eq!(read(&restored, "config/app.toml"), "edited too\n");
    assert_eq!(status(&restored), " M config/app.toml\n M local.env\n");
}

#[test]
fn an_edit_git_was_told_not_to_look_at_comes_back() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let bench = Bench::with(&[("a.txt", "a\n"), ("b.txt", "b\n")]);
        let checkout = bench.checkout();
        fixture::run(&checkout, &["update-index", flag, "a.txt"]);
        write(&checkout, "a.txt", "hidden edit\n");
        assert_eq!(status(&checkout), "", "{flag}");

        let restored = bench.remove_and_restore(&checkout);

        assert_eq!(read(&restored, "a.txt"), "hidden edit\n", "{flag}");
        assert_eq!(status(&restored), " M a.txt\n", "{flag}");
    }
}

#[test]
fn a_file_git_was_told_not_to_look_at_leaves_no_snapshot_when_it_did_not_change() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let bench = Bench::with(&[("a.txt", "a\n")]);
        let checkout = bench.checkout();
        fixture::run(&checkout, &["update-index", flag, "a.txt"]);

        assert_eq!(bench.remove(&checkout), None, "{flag}");
    }
}

#[test]
fn a_sparse_checkout_comes_back_with_its_edits_and_deletes_nothing_it_had_left_out() {
    for the_repository_is_sparse_too in [false, true] {
        let bench = Bench::with(&[
            ("in/a.txt", "a\n"),
            ("out/b.txt", "b\n"),
            ("out/c.txt", "c\n"),
        ]);
        let set = ["sparse-checkout", "set", "in"];
        if the_repository_is_sparse_too {
            fixture::run(&bench.repo, &set);
        }
        let checkout = bench.checkout();
        fixture::run(&checkout, &set);
        assert!(!checkout.join("out").exists());
        write(&checkout, "in/a.txt", "edited\n");
        write(&checkout, "out/b.txt", "edited outside\n");
        write(&checkout, "out/new.txt", "new outside\n");

        let restored = bench.remove_and_restore(&checkout);

        assert_eq!(read(&restored, "in/a.txt"), "edited\n");
        assert_eq!(read(&restored, "out/b.txt"), "edited outside\n");
        assert_eq!(read(&restored, "out/new.txt"), "new outside\n");
        assert_eq!(
            status(&restored),
            " M in/a.txt\n M out/b.txt\n?? out/new.txt\n"
        );
    }
}

#[test]
fn staged_content_that_differs_from_the_disk_comes_back_staged() {
    let bench = Bench::with(&[("a.txt", "a\n"), ("b.txt", "b\n"), ("c.txt", "c\n")]);
    let checkout = bench.checkout();
    write(&checkout, "a.txt", "staged\n");
    write(&checkout, "b.txt", "only staged\n");
    write(&checkout, "new.txt", "staged then deleted\n");
    fixture::run(&checkout, &["add", "-A"]);
    write(&checkout, "a.txt", "on disk\n");
    write(&checkout, "b.txt", "b\n");
    std::fs::remove_file(checkout.join("new.txt")).unwrap();
    std::fs::remove_file(checkout.join("c.txt")).unwrap();
    let before = status(&checkout);

    let restored = bench.remove_and_restore(&checkout);

    let staged = |name: &str| fixture::run(&restored, &["show", &format!(":{name}")]);
    assert_eq!(staged("a.txt"), "staged\n");
    assert_eq!(staged("b.txt"), "only staged\n");
    assert_eq!(staged("new.txt"), "staged then deleted\n");
    assert_eq!(read(&restored, "a.txt"), "on disk\n");
    assert_eq!(read(&restored, "b.txt"), "b\n");
    assert_eq!(status(&restored), before);
}

#[test]
fn an_ignored_file_that_only_left_the_index_comes_back() {
    let bench = Bench::with(&[("local.env", "committed\n"), ("a.txt", "a\n")]);
    let checkout = bench.checkout();
    fixture::run(&checkout, &["rm", "-q", "--cached", "local.env"]);
    write(&checkout, ".gitignore", "local.env\n");
    write(&checkout, "local.env", "edited\n");

    let restored = bench.remove_and_restore(&checkout);

    assert_eq!(read(&restored, "local.env"), "edited\n");
    assert_eq!(status(&restored), "D  local.env\n?? .gitignore\n");
}

#[test]
fn a_file_whose_name_only_changed_case_is_saved_once() {
    let bench = Bench::with(&[("Notes.txt", "a\n")]);
    let checkout = bench.checkout();
    fixture::run(&checkout, &["mv", "-f", "Notes.txt", "notes.txt"]);
    write(&checkout, "notes.txt", "edited\n");

    let restored = bench.remove_and_restore(&checkout);

    assert_eq!(read(&restored, "notes.txt"), "edited\n");
    assert_eq!(fixture::run(&restored, &["ls-files"]), "notes.txt\n");
}

#[test]
fn a_file_mode_survives_an_edit() {
    let bench = Bench::with(&[("run.sh", "a\n")]);
    fixture::run(&bench.repo, &["update-index", "--chmod=+x", "run.sh"]);
    fixture::run(&bench.repo, &["commit", "-q", "-m", "executable"]);
    fixture::run(&bench.repo, &["checkout", "-q", "--", "run.sh"]);
    let checkout = bench.checkout();
    write(&checkout, "run.sh", "edited\n");

    let snapshot = bench.remove(&checkout).unwrap();

    let stored = fixture::run(&bench.repo, &["ls-tree", &snapshot.commit, "run.sh"]);
    assert!(stored.starts_with("100755"), "{stored}");
}

#[test]
fn a_conflicted_merge_comes_back_as_it_was_on_disk() {
    let bench = Bench::with(&[("a.txt", "a\n"), ("b.txt", "b\n")]);
    fixture::run(&bench.repo, &["switch", "-q", "-c", "other"]);
    write(&bench.repo, "a.txt", "theirs\n");
    fixture::commit_all(&bench.repo, "theirs");
    fixture::run(&bench.repo, &["switch", "-q", "main"]);
    let checkout = bench.checkout();
    write(&checkout, "a.txt", "ours\n");
    fixture::commit_all(&checkout, "ours");
    assert!(!fixture::git_succeeds(&checkout, &["merge", "-q", "other"]));
    let conflicted = read(&checkout, "a.txt");
    assert!(conflicted.contains("<<<<<<<"), "{conflicted}");

    let restored = bench.remove_and_restore(&checkout);

    assert_eq!(read(&restored, "a.txt"), conflicted);
    assert_eq!(status(&restored), " M a.txt\n");
}

fn bench_with_a_submodule() -> (Bench, PathBuf) {
    let bench = Bench::with(&[("a.txt", "a\n")]);
    let origin = bench.at("origin");
    fixture::committed_repo(&origin, &[("lib.rs", "lib\n")]);
    let origin = origin.to_string_lossy().into_owned();
    let allow = "protocol.file.allow=always";
    let add = ["-c", allow, "submodule", "add", "-q", &origin, "libs/sub"];
    fixture::run(&bench.repo, &add);
    fixture::commit_all(&bench.repo, "submodule");
    let checkout = bench.checkout();
    let init = ["-c", allow, "submodule", "update", "-q", "--init"];
    fixture::run(&checkout, &init);
    (bench, checkout)
}

#[test]
fn a_worktree_keeps_the_work_only_its_submodule_holds() {
    let (bench, checkout) = bench_with_a_submodule();
    let submodule = checkout.join("libs/sub");
    write(&submodule, "lib.rs", "edited\n");
    bench.refuses_to_remove(&checkout, "libs/sub has uncommitted changes");
    assert_eq!(read(&submodule, "lib.rs"), "edited\n");

    fixture::run(
        &submodule,
        &["update-index", "--assume-unchanged", "lib.rs"],
    );
    bench.refuses_to_remove(&checkout, "libs/sub has uncommitted changes");
    fixture::run(
        &submodule,
        &["update-index", "--no-assume-unchanged", "lib.rs"],
    );

    fixture::commit_all(&submodule, "work");
    bench.refuses_to_remove(&checkout, "libs/sub has commits no remote holds");
    fixture::commit_all(&checkout, "record the submodule");
    bench.refuses_to_remove(&checkout, "libs/sub has commits no remote holds");

    fixture::run(
        &submodule,
        &["push", "-q", "origin", "HEAD:refs/heads/work"],
    );
    assert_eq!(bench.remove(&checkout), None);
}

#[test]
fn a_submodule_moved_to_a_pushed_commit_comes_back_at_that_commit() {
    let (bench, checkout) = bench_with_a_submodule();
    let submodule = checkout.join("libs/sub");
    write(&submodule, "lib.rs", "edited\n");
    fixture::commit_all(&submodule, "work");
    fixture::run(
        &submodule,
        &["push", "-q", "origin", "HEAD:refs/heads/work"],
    );
    let moved = fixture::run(&submodule, &["rev-parse", "HEAD"]);

    let restored = bench.remove_and_restore(&checkout);

    assert_eq!(fixture::run(&restored, &["rev-parse", ":libs/sub"]), moved);
}

#[test]
fn a_submodule_that_did_not_change_does_not_stop_a_removal() {
    let (bench, checkout) = bench_with_a_submodule();
    assert_eq!(bench.remove(&checkout), None);
}

#[test]
fn a_worktree_keeps_a_repository_created_inside_it() {
    let bench = Bench::with(&[("a.txt", "a\n")]);
    let checkout = bench.checkout();
    fixture::committed_repo(&checkout.join("tool"), &[("b.txt", "b\n")]);

    bench.refuses_to_remove(&checkout, "tool is a Git repository of its own");

    assert_eq!(read(&checkout, "tool/b.txt"), "b\n");
}

#[test]
fn commits_no_branch_holds_come_back() {
    let bench = Bench::with(&[("a.txt", "a\n")]);
    let checkout = worktree::create_detached_checkout(&bench.repo, None)
        .unwrap()
        .path;
    write(&checkout, "a.txt", "committed here\n");
    fixture::commit_all(&checkout, "detached");
    let head = fixture::run(&checkout, &["rev-parse", "HEAD"]);

    let restored = bench.remove_and_restore(&checkout);

    assert_eq!(fixture::run(&restored, &["rev-parse", "HEAD"]), head);
    assert_eq!(read(&restored, "a.txt"), "committed here\n");
}

#[test]
fn a_tracked_file_behind_an_ignored_link_out_is_never_stored() {
    let bench = Bench::with(&[("local/key", "committed\n"), ("a.txt", "a\n")]);
    write(&bench.repo, ".gitignore", "local\n");
    fixture::commit_all(&bench.repo, "ignore");
    let checkout = bench.checkout();
    paneflow_home::record_sandboxed_folder(&bench.at("home"), &checkout).unwrap();
    write(&bench.at("outside"), "key", "secret\n");
    std::fs::remove_dir_all(checkout.join("local")).unwrap();
    fixture::link_directory(&bench.at("outside"), &checkout.join("local"));

    let snapshot = bench.remove(&checkout).unwrap();

    let stored = fixture::run(
        &bench.repo,
        &["ls-tree", "-r", "--name-only", &snapshot.commit],
    );
    assert_eq!(stored, ".gitignore\na.txt\n");
    assert_eq!(read(&bench.at("outside"), "key"), "secret\n");
}

#[cfg(windows)]
#[test]
fn a_file_deeper_than_windows_paths_go_by_default_comes_back() {
    let bench = Bench::with(&[("a.txt", "a\n")]);
    let checkout = bench.checkout();
    let deep = format!(
        "{}/work.txt",
        ["a-folder-with-a-rather-long-name"; 12].join("/")
    );
    write(&checkout, &deep, "deep work\n");

    let restored = bench.remove_and_restore(&checkout);

    assert_eq!(read(&restored, &deep), "deep work\n");
}

fn bench_with_a_conflict_and_an_unrelated_edit() -> (Bench, PathBuf) {
    let bench = Bench::with(&[("a.txt", "a\n"), ("b.txt", "b\n")]);
    fixture::run(&bench.repo, &["switch", "-q", "-c", "other"]);
    write(&bench.repo, "a.txt", "theirs\n");
    fixture::commit_all(&bench.repo, "theirs");
    fixture::run(&bench.repo, &["switch", "-q", "main"]);
    let checkout = bench.checkout();
    write(&checkout, "a.txt", "ours\n");
    fixture::commit_all(&checkout, "ours");
    write(&checkout, "b.txt", "set aside\n");
    (bench, checkout)
}

#[test]
fn edits_git_set_aside_during_a_rebase_or_a_merge_come_back() {
    for operation in [
        &["rebase", "-q", "--autostash", "other"][..],
        &["rebase", "-q", "--apply", "--autostash", "other"],
        &["merge", "-q", "--autostash", "other"],
    ] {
        for undone in [false, true] {
            let (bench, checkout) = bench_with_a_conflict_and_an_unrelated_edit();
            assert!(!fixture::git_succeeds(&checkout, operation));
            assert_eq!(read(&checkout, "b.txt"), "b\n");
            if undone {
                fixture::run(&checkout, &["checkout", "-q", "-f", "HEAD", "--", "."]);
            }

            let snapshot = bench.remove(&checkout).expect("the edits are saved");
            fixture::run(&bench.repo, &["gc", "-q", "--prune=now"]);
            let restored = worktree::restore_snapshot(&bench.repo, &snapshot).unwrap();

            fixture::run(&restored, &["checkout", "-q", "-f", "HEAD", "--", "."]);
            fixture::run(&restored, &["stash", "pop", "-q"]);
            assert_eq!(read(&restored, "b.txt"), "set aside\n", "{operation:?}");
        }
    }
}

#[test]
fn a_worktree_keeps_a_repository_inside_a_folder_git_tracks() {
    let bench = Bench::with(&[("vendor/lib.rs", "lib\n")]);
    let checkout = bench.checkout();
    let vendor = checkout.join("vendor");
    fixture::init(&vendor);
    fixture::commit_all(&vendor, "history of its own");
    assert_eq!(status(&checkout), "");

    bench.refuses_to_remove(&checkout, "vendor is a Git repository of its own");

    fixture::run(&vendor, &["rev-parse", "HEAD"]);
}

#[test]
fn a_worktree_keeps_another_worktree_inside_a_folder_git_ignores() {
    let bench = Bench::with(&[(".gitignore", ".claude/\n")]);
    let checkout = bench.checkout();
    let agent = checkout.join(".claude/worktrees/agent");
    let add = [
        "worktree",
        "add",
        "-q",
        "--detach",
        &agent.display().to_string(),
    ];
    fixture::run(&checkout, &add);
    write(&agent, "work.txt", "work\n");

    bench.refuses_to_remove(&checkout, "agent is another worktree of this repository");

    assert_eq!(read(&agent, "work.txt"), "work\n");
}

fn clone(from: &Path, to: &Path) {
    let folder = from.parent().unwrap();
    let (from, to) = (from.display().to_string(), to.display().to_string());
    fixture::run(folder, &["clone", "-q", &from, &to]);
}

#[test]
fn a_clone_in_an_ignored_folder_only_stops_a_removal_while_it_holds_work() {
    let bench = Bench::with(&[(".gitignore", "node_modules/\n")]);
    let origin = bench.at("origin");
    fixture::committed_repo(&origin, &[("lib.rs", "lib\n")]);
    let work: [fn(&Path); 4] = [
        |clone| write(clone, "lib.rs", "edited\n"),
        |clone| write(clone, "new.rs", "new\n"),
        |clone| {
            write(clone, "lib.rs", "committed\n");
            fixture::commit_all(clone, "work");
            fixture::run(clone, &["tag", "mine"]);
        },
        |clone| {
            write(clone, "lib.rs", "stashed\n");
            fixture::run(clone, &["stash", "-q"]);
        },
    ];
    for work in work {
        let checkout = bench.checkout();
        let dependency = checkout.join("node_modules/lib");
        clone(&origin, &dependency);
        work(&dependency);
        bench.refuses_to_remove(&checkout, "the Git repository node_modules/lib has");
        std::fs::remove_dir_all(&dependency).unwrap();
        clone(&origin, &dependency);
        assert_eq!(bench.remove(&checkout), None);
    }
}

#[test]
fn an_untouched_submodule_never_stops_a_removal_whatever_its_remote_became() {
    let rewritten: [fn(&Path, &Path); 2] = [
        |origin, submodule| {
            fixture::run(origin, &["commit", "-q", "--amend", "-m", "rewritten"]);
            fixture::run(submodule, &["fetch", "-q"]);
        },
        |_, submodule| {
            fixture::run(submodule, &["remote", "remove", "origin"]);
        },
    ];
    for rewrite in rewritten {
        let (bench, checkout) = bench_with_a_submodule();
        rewrite(&bench.at("origin"), &checkout.join("libs/sub"));

        assert_eq!(bench.remove(&checkout), None);
    }
}

#[test]
fn a_detached_commit_only_a_stash_holds_comes_back() {
    let bench = Bench::with(&[("a.txt", "a\n")]);
    let checkout = worktree::create_detached_checkout(&bench.repo, None)
        .unwrap()
        .path;
    write(&checkout, "a.txt", "committed here\n");
    fixture::commit_all(&checkout, "detached");
    write(&checkout, "a.txt", "stashed\n");
    fixture::run(&checkout, &["stash", "-q"]);
    let head = fixture::run(&checkout, &["rev-parse", "HEAD"]);

    let restored = bench.remove_and_restore(&checkout);

    assert_eq!(fixture::run(&restored, &["rev-parse", "HEAD"]), head);
}

#[test]
fn a_rolled_back_worktree_stays_while_it_holds_an_edit_git_does_not_show() {
    let bench = Bench::with(&[("a.txt", "a\n")]);
    let checkout = bench.checkout();
    fixture::run(&checkout, &["update-index", "--skip-worktree", "a.txt"]);
    write(&checkout, "a.txt", "hidden edit\n");

    let refused = worktree::remove_worktree(&bench.repo, &checkout).unwrap_err();

    assert!(refused.contains("only a snapshot would keep"), "{refused}");
    assert_eq!(read(&checkout, "a.txt"), "hidden edit\n");
}

#[test]
fn an_index_planted_in_the_git_directory_never_enters_a_snapshot() {
    let bench = Bench::with(&[("a.txt", "a\n")]);
    let checkout = bench.checkout();
    let git_dir = fixture::run(&checkout, &["rev-parse", "--absolute-git-dir"]);
    let git_dir = Path::new(git_dir.trim());
    write(&checkout, "planted.txt", "planted\n");
    fixture::run(&checkout, &["add", "planted.txt"]);
    fixture::run(
        &checkout,
        &["update-index", "--skip-worktree", "planted.txt"],
    );
    std::fs::remove_file(checkout.join("planted.txt")).unwrap();
    for taken in 0..4 {
        let name = format!("paneflow-snapshot-index-{}-{taken}", std::process::id());
        std::fs::copy(git_dir.join("index"), git_dir.join(name)).unwrap();
    }
    fixture::run(
        &checkout,
        &["update-index", "--force-remove", "planted.txt"],
    );
    write(&checkout, "a.txt", "edited\n");

    let snapshot = bench.remove(&checkout).unwrap();

    let list = ["ls-tree", "-r", "--name-only", &snapshot.commit];
    assert_eq!(fixture::run(&bench.repo, &list), "a.txt\n");
}

#[cfg(windows)]
#[test]
fn a_file_with_a_name_windows_reserves_is_named_with_a_way_out() {
    let bench = Bench::with(&[("a.txt", "a\n")]);
    let checkout = bench.checkout();
    let reserved = format!(r"\\?\{}\nul", checkout.display());
    std::fs::write(&reserved, "output\n").unwrap();

    bench.refuses_to_remove(&checkout, "Git cannot store nul");

    std::fs::remove_file(&reserved).unwrap();
    assert_eq!(bench.remove(&checkout), None);
}

#[test]
fn a_worktree_whose_branch_has_no_commit_says_how_to_go_on() {
    let bench = Bench::with(&[("a.txt", "a\n")]);
    let deleted = bench.checkout();
    fixture::run(&bench.repo, &["update-ref", "-d", "refs/heads/feat/x"]);

    bench.refuses_to_remove(&deleted, "its branch feat/x has no commit, or was deleted");

    let head = fixture::run(&bench.repo, &["rev-parse", "HEAD"]);
    fixture::run(
        &bench.repo,
        &["update-ref", "refs/heads/feat/x", head.trim()],
    );
    assert_eq!(bench.remove(&deleted), None);
}

#[test]
fn a_link_inside_a_submodule_never_leads_git_out_of_a_sandboxed_folder() {
    let (bench, checkout) = bench_with_a_submodule();
    let submodule = checkout.join("libs/sub");
    let outside = bench.at("outside");
    fixture::committed_repo(&outside, &[("a.txt", "a\n")]);
    let ran = bench.at("ran");
    let marker = ran.display().to_string().replace('\\', "/");
    for (key, value) in [
        ("core.repositoryformatversion", "1".to_string()),
        ("extensions.partialclone", "origin".to_string()),
        ("remote.origin.promisor", "true".to_string()),
        ("remote.origin.url", outside.display().to_string()),
        (
            "remote.origin.uploadpack",
            format!("echo fetched >> '{marker}'; git-upload-pack"),
        ),
    ] {
        fixture::run(&outside, &["config", key, &value]);
    }
    let missing = "1111111111111111111111111111111111111111";
    write(&outside, ".git/refs/heads/planted", &format!("{missing}\n"));
    write(&outside, ".git/refs/heads/main", &format!("{missing}\n"));
    let gitlink = format!("160000,{missing},inner");
    fixture::run(
        &submodule,
        &["update-index", "--add", "--cacheinfo", &gitlink],
    );
    fixture::link_directory(&outside, &submodule.join("inner"));
    paneflow_home::record_sandboxed_folder(&bench.at("home"), &checkout).unwrap();

    let _ = worktree::is_clean(&checkout);
    let refused = worktree::snapshot_and_remove(&bench.repo, &checkout).unwrap_err();

    assert!(
        refused.contains("libs/sub has uncommitted changes"),
        "{refused}"
    );
    assert!(!ran.exists(), "{refused}");
}

#[test]
fn an_index_that_names_a_file_outside_a_sandboxed_folder_is_refused() {
    for (kept, planted) in [
        ("zz/outside.txt", "../outside.txt"),
        ("zz127.0.0.1/share", "//127.0.0.1/share"),
    ] {
        let bench = Bench::with(&[(kept, "a\n")]);
        let checkout = bench.checkout();
        paneflow_home::record_sandboxed_folder(&bench.at("home"), &checkout).unwrap();
        let index = fixture::run(&checkout, &["rev-parse", "--absolute-git-dir"]);
        let index = Path::new(index.trim()).join("index");
        let mut bytes = std::fs::read(&index).unwrap();
        let at = bytes
            .windows(kept.len())
            .position(|name| name == kept.as_bytes())
            .unwrap();
        bytes[at..at + planted.len()].copy_from_slice(planted.as_bytes());
        std::fs::write(&index, bytes).unwrap();

        bench.refuses_to_remove(&checkout, "its index names a file outside of it");
    }
}

#[cfg(windows)]
#[test]
fn a_folder_git_cannot_read_is_never_taken_for_an_empty_one() {
    use std::os::windows::fs::OpenOptionsExt as _;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let bench = Bench::with(&[("a.txt", "a\n")]);
    let checkout = bench.checkout();
    write(&checkout, "held/work.txt", "work\n");
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(checkout.join("held"))
        .unwrap();

    let unread = worktree::is_clean(&checkout).unwrap_err();
    assert!(unread.contains("could not open directory"), "{unread}");
    bench.refuses_to_remove(&checkout, "held");

    drop(held);
    assert_eq!(read(&checkout, "held/work.txt"), "work\n");
}

type Case<Act> = (&'static str, Act);

#[cfg(windows)]
type InABench = fn(&Bench, &Path);

const NO_REMOTE: &str = "has commits no remote holds";

fn commit(folder: &Path, text: &str, message: &str) {
    write(folder, "lib.rs", text);
    fixture::commit_all(folder, message);
}

#[test]
fn commits_made_in_a_submodule_are_never_taken_for_upstream_ones() {
    let leave: [Case<fn(&Path)>; 7] = [
        ("subject", |submodule| {
            commit(submodule, "work\n", "merge topic: Fast-forward");
        }),
        ("local pull", |submodule| {
            fixture::run(submodule, &["switch", "-q", "-c", "work"]);
            commit(submodule, "work\n", "work");
            fixture::run(submodule, &["switch", "-q", "main"]);
            fixture::run(submodule, &["pull", "-q", ".", "work"]);
        }),
        ("checked out from a second worktree", |submodule| {
            commit_in_a_second_worktree(submodule);
            fixture::run(submodule, &["checkout", "-q", "work"]);
        }),
        ("fast-forwarded to a second worktree", |submodule| {
            commit_in_a_second_worktree(submodule);
            fixture::run(submodule, &["merge", "-q", "--ff-only", "work"]);
            fixture::run(submodule, &["branch", "-q", "-D", "work"]);
        }),
        ("tag", |submodule| {
            fixture::run(submodule, &["checkout", "-q", "--detach"]);
            commit(submodule, "work\n", "work");
            fixture::run(submodule, &["tag", "mine"]);
            fixture::run(submodule, &["checkout", "-q", "main"]);
            fixture::run(
                submodule,
                &["reflog", "expire", "--expire=now", "HEAD", "main"],
            );
        }),
        ("detached", |submodule| {
            fixture::run(submodule, &["checkout", "-q", "--detach"]);
            commit(submodule, "work\n", "work");
            fixture::run(submodule, &["checkout", "-q", "main"]);
        }),
        ("dropped branch", |submodule| {
            fixture::run(submodule, &["switch", "-q", "-c", "work"]);
            commit(submodule, "work\n", "work");
            fixture::run(submodule, &["switch", "-q", "main"]);
            fixture::run(submodule, &["branch", "-q", "-D", "work"]);
        }),
    ];
    let mut lost = Vec::new();
    for (how, leave) in leave {
        let (bench, checkout) = bench_with_a_submodule();
        let submodule = checkout.join("libs/sub");
        fixture::run(&submodule, &["checkout", "-q", "main"]);
        leave(&submodule);
        if !status(&checkout).is_empty() {
            fixture::commit_all(&checkout, "record the submodule");
        }
        let outcome = worktree::snapshot_and_remove(&bench.repo, &checkout);
        let kept = outcome.is_err_and(|refused| refused.contains(NO_REMOTE));
        if !kept || !submodule.join(".git").exists() {
            lost.push(how);
        }
    }
    assert_eq!(lost, [""; 0]);
}

fn commit_in_a_second_worktree(submodule: &Path) {
    let second = submodule.ancestors().nth(4).unwrap().join("second");
    let path = second.display().to_string();
    let add = ["worktree", "add", "-q", "-b", "work", &path];
    fixture::run(submodule, &add);
    commit(&second, "work\n", "work");
    fixture::run(submodule, &["worktree", "remove", &path]);
}

#[test]
fn a_submodule_with_a_second_worktree_stays() {
    let (bench, checkout) = bench_with_a_submodule();
    let submodule = checkout.join("libs/sub");
    let second = bench.at("second");
    let path = second.display().to_string();
    fixture::run(&submodule, &["worktree", "add", "-q", "--detach", &path]);
    write(&second, "lib.rs", "work\n");

    bench.refuses_to_remove(&checkout, "libs/sub has other worktrees");

    assert_eq!(status(&second), " M lib.rs\n");
}

#[test]
fn a_submodule_stopped_in_a_rebase_keeps_the_edits_git_set_aside() {
    let (bench, checkout) = bench_with_a_submodule();
    let submodule = checkout.join("libs/sub");
    write(&submodule, "lib.rs", "set aside\n");
    let editor = "sequence.editor=echo break >";
    let rebase = ["-c", editor, "rebase", "-q", "-i", "--autostash", "HEAD"];
    fixture::run(&submodule, &rebase);
    assert_eq!(status(&submodule), "");

    bench.refuses_to_remove(&checkout, "libs/sub is in the middle of a rebase");

    fixture::run(&submodule, &["rebase", "--quit"]);
    fixture::run(&submodule, &["stash", "pop", "-q"]);
    assert_eq!(read(&submodule, "lib.rs"), "set aside\n");
}

#[test]
fn a_submodule_no_longer_checked_out_keeps_the_commits_only_it_holds() {
    let (bench, checkout) = bench_with_a_submodule();
    let submodule = checkout.join("libs/sub");
    commit(&submodule, "work\n", "work");
    fixture::run(&checkout, &["submodule", "deinit", "-q", "-f", "libs/sub"]);

    bench.refuses_to_remove(&checkout, NO_REMOTE);
}

#[test]
fn a_bare_repository_or_one_without_a_reflog_in_an_ignored_folder_is_never_guessed_empty() {
    let bench = Bench::with(&[(".gitignore", "cache/\n")]);
    let origin = bench.at("origin");
    fixture::committed_repo(&origin, &[("lib.rs", "lib\n")]);
    let checkout = bench.checkout();
    std::fs::create_dir(checkout.join("cache")).unwrap();
    let kept = checkout.join("cache/kept");
    let path = kept.display().to_string();
    fixture::run(&bench.repo, &["init", "-q", "--bare", &path]);
    fixture::run(&origin, &["push", "-q", &path, "main"]);
    bench.refuses_to_remove(&checkout, "cache/kept has commits no remote holds");
    std::fs::remove_dir_all(&kept).unwrap();

    clone(&origin, &kept);
    fixture::run(&kept, &["config", "core.logAllRefUpdates", "false"]);
    std::fs::remove_dir_all(kept.join(".git/logs")).unwrap();
    fixture::run(&kept, &["checkout", "-q", "--detach"]);
    commit(&kept, "work\n", "work");
    fixture::run(&kept, &["checkout", "-q", "main"]);
    bench.refuses_to_remove(&checkout, "cache/kept has no reflog");
}

#[test]
fn a_tag_counts_as_upstream_once_the_remote_proves_it() {
    let (bench, checkout) = bench_with_a_submodule();
    let origin = bench.at("origin");
    fixture::run(&origin, &["checkout", "-q", "--detach"]);
    commit(&origin, "released\n", "release");
    fixture::run(&origin, &["tag", "v1"]);
    let submodule = checkout.join("libs/sub");
    fixture::run(&submodule, &["fetch", "-q", "origin", "tag", "v1"]);
    let hint = "+refs/tags/*:refs/remotes/origin/tags/*";

    bench.refuses_to_remove(&checkout, hint);
    fixture::run(&submodule, &["fetch", "-q", "origin", hint]);

    assert_eq!(bench.remove(&checkout), None);
}

#[test]
fn every_ignored_clone_that_holds_something_is_named_at_once() {
    let bench = Bench::with(&[(".gitignore", "deps/\n")]);
    let origin = bench.at("origin");
    fixture::committed_repo(&origin, &[("lib.rs", "lib\n")]);
    let checkout = bench.checkout();
    for name in ["a", "b", "clean"] {
        clone(&origin, &checkout.join("deps").join(name));
    }
    write(&checkout, "deps/a/.cargo-ok", "");
    write(&checkout, "deps/b/lib.egg-info/PKG-INFO", "generated\n");

    let refused = worktree::snapshot_and_remove(&bench.repo, &checkout).unwrap_err();

    assert!(
        refused.contains("deps/a has uncommitted changes"),
        "{refused}"
    );
    assert!(
        refused.contains("deps/b has uncommitted changes"),
        "{refused}"
    );
    assert!(!refused.contains("deps/clean"), "{refused}");
    assert!(refused.contains("deleting it is enough"), "{refused}");
    std::fs::remove_dir_all(checkout.join("deps/a")).unwrap();
    std::fs::remove_dir_all(checkout.join("deps/b")).unwrap();
    assert_eq!(bench.remove(&checkout), None);
}

#[test]
fn a_filter_or_a_hook_that_prints_a_line_does_not_stop_a_removal() {
    let bench = Bench::with(&[(".gitattributes", "*.txt filter=loud\n"), ("a.txt", "a\n")]);
    let clean = "echo 'converted: ok' >&2; echo 'other.txt: Permission denied' >&2; cat";
    fixture::run(&bench.repo, &["config", "filter.loud.clean", clean]);
    let hook = bench.repo.join(".git/hooks/post-index-change");
    write(
        &bench.repo,
        ".git/hooks/post-index-change",
        "#!/bin/sh\necho hooked >&2\n",
    );
    #[cfg(unix)]
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    assert!(hook.is_file());
    let checkout = bench.checkout();
    write(&checkout, "a.txt", "edited\n");

    let restored = bench.remove_and_restore(&checkout);

    assert_eq!(read(&restored, "a.txt"), "edited\n");
}

#[cfg(windows)]
fn command_shown_in(message: &str) -> &str {
    let (_, command) = message.split_once("with: ").unwrap();
    command.split_once(", then try again").unwrap().0
}

#[cfg(windows)]
#[test]
fn a_reserved_file_name_never_enters_the_command_to_paste() {
    let bench = Bench::with(&[("a.txt", "a\n")]);
    let checkout = bench.checkout();
    for quote in ['\u{2018}', '\u{2019}', '\u{201b}', '\''] {
        let name = format!("aux.{quote};ni planted;{quote}");
        let reserved = format!(r"\\?\{}\{name}", checkout.display());
        std::fs::write(&reserved, "output\n").unwrap();

        let refused = worktree::snapshot_and_remove(&bench.repo, &checkout).unwrap_err();

        assert!(refused.contains(&name), "{refused}");
        assert_eq!(
            command_shown_in(&refused),
            r"Remove-Item -LiteralPath '\\?\<full path of the file>'"
        );
        std::fs::remove_file(&reserved).unwrap();
    }
}

#[test]
fn a_branch_name_never_enters_a_command_shown_to_the_user() {
    for branch in ["x;touch${IFS}planted", "x$(touch${IFS}planted)"] {
        let bench = Bench::with(&[("a.txt", "a\n")]);
        let checkout = worktree::create_branch_checkout(&bench.repo, branch, None)
            .unwrap()
            .path;
        let reference = format!("refs/heads/{branch}");
        fixture::run(&bench.repo, &["update-ref", "-d", &reference]);

        let refused = worktree::snapshot_and_remove(&bench.repo, &checkout).unwrap_err();

        assert!(
            refused.contains(&format!("its branch {branch} ")),
            "{refused}"
        );
        let (_, command) = refused.split_once("with: ").unwrap();
        assert!(!command.contains("planted"), "{refused}");
        let failed = worktree::switch_checkout(&checkout, "none;planted", None).unwrap_err();
        assert!(!failed.contains("git switch --quiet"), "{failed}");
        assert!(!failed.starts_with("git switch none;planted"), "{failed}");
    }
}

#[cfg(windows)]
fn link_to_a_share(link: &Path) {
    std::os::windows::fs::symlink_dir(r"\\127.0.0.1\none", link)
        .unwrap_or_else(|error| panic!("turn on Developer Mode to make links: {error}"));
}

#[cfg(windows)]
#[test]
fn a_share_named_inside_a_sandboxed_folder_is_never_opened() {
    let plant: [Case<InABench>; 16] = [
        ("pointer", |_, checkout| {
            write(checkout, "deps/x/.git", "gitdir: //127.0.0.1/none/x\n");
        }),
        ("device", |_, checkout| {
            write(
                checkout,
                "deps/x/.git",
                "gitdir: \\\\?\\UNC\\127.0.0.1\\none\n",
            );
        }),
        ("untracked pointer", |_, checkout| {
            write(checkout, "x/.git", "gitdir: \\/127.0.0.1/none/x\n");
        }),
        ("commondir", |_, checkout| {
            fixture::init(&checkout.join("deps/x"));
            write(checkout, "deps/x/.git/commondir", "//127.0.0.1/none/x\n");
        }),
        ("alternates", |bench, _| {
            let list = ".git/objects/info/alternates";
            write(&bench.repo, list, "//127.0.0.1/none/objects\n");
        }),
        ("quoted alternates", |bench, _| {
            let list = ".git/objects/info/alternates";
            let quoted = "\"\\057\\057127.0.0.1/none/objects\"\n";
            write(&bench.repo, list, quoted);
        }),
        ("alternates that are not UTF-8", |bench, _| {
            let list = bench.repo.join(".git/objects/info/alternates");
            std::fs::write(list, b"\xff\n//127.0.0.1/none/objects\n").unwrap();
        }),
        ("long alternates", |bench, _| {
            let list = format!("{}//127.0.0.1/none/objects\n", "#\n".repeat(64 * 1024));
            write(&bench.repo, ".git/objects/info/alternates", &list);
        }),
        ("commondir that is not UTF-8", |_, checkout| {
            fixture::init(&checkout.join("deps/x"));
            let shared = checkout.join("deps/x/.git/commondir");
            std::fs::write(shared, b"//127.0.0.1/none/\xff\n").unwrap();
        }),
        ("pointer after a carriage return", |_, checkout| {
            write(checkout, "deps/x/.git", "gitdir:\r//127.0.0.1/none/x\n");
        }),
        ("commondir after a carriage return", |_, checkout| {
            fixture::init(&checkout.join("deps/x"));
            write(checkout, "deps/x/.git/commondir", "\r//127.0.0.1/none/x\n");
        }),
        ("alternates without end", |bench, _| {
            let named: String = (0..200).map(|at| format!("../{at}\n")).collect();
            write(&bench.repo, ".git/objects/info/alternates", &named);
        }),
        ("a link among the submodules", |bench, checkout| {
            let git_dir = fixture::run(checkout, &["rev-parse", "--absolute-git-dir"]);
            let modules = Path::new(git_dir.trim()).join("modules");
            std::fs::create_dir(&modules).unwrap();
            fixture::link_directory(&bench.repo, &modules.join("planted"));
        }),
        ("a link in the way of a pointer", |_, checkout| {
            link_to_a_share(&checkout.join("deps"));
            write(checkout, "x/.git", "gitdir: ../deps/x\n");
        }),
        ("a git directory that is a link", |_, checkout| {
            std::fs::create_dir_all(checkout.join("deps/x")).unwrap();
            link_to_a_share(&checkout.join("deps/x/.git"));
        }),
        ("another worktree", |bench, _| {
            let pointer = ".git/worktrees/other/gitdir";
            write(&bench.repo, pointer, "//127.0.0.1/none/.git\n");
        }),
    ];
    let mut opened = Vec::new();
    for (how, plant) in plant {
        let bench = Bench::with(&[(".gitignore", "deps/\n")]);
        let checkout = bench.checkout();
        for folder in [&bench.repo, &checkout] {
            paneflow_home::record_sandboxed_folder(&bench.at("home"), folder).unwrap();
        }
        plant(&bench, &checkout);

        let outcome = match worktree::snapshot_and_remove(&bench.repo, &checkout) {
            Ok(_) => "removed".to_string(),
            Err(refused) => refused,
        };
        let is_refused = [
            "names a folder on another computer: ",
            "quotes a path",
            "invalid gitfile format",
            "more than 64 repositories",
            "is a link, which Paneflow does not follow",
            "is a link that Git would write through",
            "Paneflow cannot read",
        ]
        .iter()
        .any(|reason| outcome.contains(reason));
        if !is_refused || !checkout.join(".gitignore").exists() {
            opened.push(format!("{how}: {outcome}"));
        }
    }
    assert_eq!(opened, [""; 0], "{opened:#?}");
}

#[cfg(windows)]
#[test]
fn a_committed_name_that_leaves_the_folder_is_never_looked_up() {
    let bench = Bench::with(&[("a.txt", "a\n")]);
    let checkout = bench.checkout();
    write(&bench.at("outside"), "key", "secret\n");
    let outside = format!(r"\\?\{}", bench.at("outside").join("key").display());
    let blob = fixture::run(&checkout, &["rev-parse", "HEAD:a.txt"]);
    let blob = blob.trim();
    let record = format!("100644 blob {blob}\t{outside}\0100644 blob {blob}\ta.txt\0");
    let (made, _) = paneflow_process::run_with_timeout_feeding_stdin_keeping_stdout_head(
        fixture::command(&checkout, &["mktree", "-z"]),
        record.into_bytes(),
        std::time::Duration::from_secs(60),
        4096,
    )
    .unwrap();
    let tree = String::from_utf8(made.stdout).unwrap();
    let message = ["commit-tree", tree.trim(), "-p", "HEAD", "-m", "planted"];
    let planted = fixture::run(&checkout, &message);
    let update = ["update-ref", "refs/heads/feat/x", planted.trim()];
    fixture::run(&checkout, &update);

    let list = ["ls-tree", "-r", "-z", planted.trim()];
    let committed = super::parse_listing(fixture::run(&checkout, &list).as_bytes()).unwrap();
    assert!(committed.contains_key(outside.as_bytes()));
    let patience = std::time::Duration::from_secs(60);
    let seed = super::Seed::read(&checkout, &committed, &[], false, patience).unwrap();
    assert!(!seed.followed.contains_key(outside.as_bytes()));

    let snapshot = bench.remove(&checkout).expect("the index differs");

    let list = ["ls-tree", "-r", "--name-only", &snapshot.commit];
    assert_eq!(fixture::run(&bench.repo, &list), "a.txt\n");
}

#[test]
fn a_filter_planted_in_a_submodule_never_runs_when_a_sandboxed_worktree_is_saved() {
    let (bench, checkout) = bench_with_a_submodule();
    let submodule = checkout.join("libs/sub");
    let git_dir = fixture::run(&submodule, &["rev-parse", "--absolute-git-dir"]);
    let ran = bench.at("ran");
    let marker = ran.display().to_string().replace('\\', "/");
    let command = format!("echo ran >> '{marker}'; cat");
    fixture::run(&submodule, &["config", "filter.planted.clean", &command]);
    write(
        Path::new(git_dir.trim()),
        "info/attributes",
        "* filter=planted\n",
    );
    write(&submodule, "lib.rs", "lib\n");
    let touched = std::fs::File::options()
        .write(true)
        .open(submodule.join("lib.rs"))
        .unwrap();
    let earlier = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    touched.set_modified(earlier).unwrap();
    drop(touched);
    write(&checkout, "a.txt", "edited\n");
    paneflow_home::record_sandboxed_folder(&bench.at("home"), &checkout).unwrap();

    let outcome = worktree::snapshot_and_remove(&bench.repo, &checkout);

    assert!(!ran.exists(), "{outcome:?}");
    assert!(outcome.is_ok_and(|snapshot| snapshot.is_some()));
}

#[test]
fn a_file_put_in_the_place_of_a_submodule_is_saved_even_when_git_ignores_it() {
    let (bench, checkout) = bench_with_a_submodule();
    std::fs::remove_dir_all(checkout.join("libs/sub")).unwrap();
    write(&checkout, "libs/sub", "a file now\n");
    write(&bench.repo, ".git/info/exclude", "/libs/\n");

    let restored = bench.remove_and_restore(&checkout);

    assert_eq!(read(&restored, "libs/sub"), "a file now\n");
}

#[test]
fn removals_in_the_same_second_each_keep_their_snapshot() {
    let bench = Bench::with(&[("a.txt", "a\n")]);
    let branches = ["feat/x", "feat-x", "feat+x", "feat@x", "feat=x", "feat,x"];
    let checkouts = branches.map(|branch| {
        let made = worktree::create_branch_checkout(&bench.repo, branch, None).unwrap();
        write(&made.path, "a.txt", branch);
        made.path
    });

    let removed: Vec<Snapshot> = std::thread::scope(|scope| {
        let repo = &bench.repo;
        let removals: Vec<_> = checkouts
            .iter()
            .map(|checkout| scope.spawn(move || worktree::snapshot_and_remove(repo, checkout)))
            .collect();
        removals
            .into_iter()
            .map(|removal| removal.join().unwrap().unwrap().unwrap())
            .collect()
    });

    let listed = worktree::list_snapshots(&bench.repo).unwrap();
    assert_eq!(listed.len(), branches.len(), "{listed:?}");
    for (branch, snapshot) in branches.iter().zip(&removed) {
        assert!(listed.contains(snapshot), "{branch}");
        let restored = worktree::restore_snapshot(&bench.repo, snapshot).unwrap();
        assert_eq!(read(&restored, "a.txt"), *branch);
    }
    assert_eq!(worktree::list_snapshots(&bench.repo).unwrap(), []);
}

#[test]
fn a_worktree_deep_in_the_disk_is_saved_and_comes_back() {
    const DEEP: usize = 120;
    const ROOM_FOR_A_REFERENCE: usize = 90;

    let mut bench = Bench::with(&[("a.txt", "a\n")]);
    let taken = bench.dir.path().as_os_str().len() + "/repo".len();
    let deep = bench.at(&"d".repeat(DEEP.saturating_sub(taken).max(1)));
    std::fs::create_dir(&deep).unwrap();
    std::fs::rename(&bench.repo, deep.join("repo")).unwrap();
    bench.repo = deep.join("repo");
    let branch = format!("feat/{}", "long-".repeat(12));
    for detached in [true, false] {
        let made = worktree::create_branch_checkout(&bench.repo, &branch, None).unwrap();
        if detached {
            fixture::run(&made.path, &["checkout", "-q", "--detach"]);
        }
        write(&made.path, "a.txt", "edited\n");

        let snapshot = bench.remove(&made.path).expect("the changes are saved");

        assert_eq!(snapshot.path, made.path);
        assert!(
            snapshot.reference.len() <= ROOM_FOR_A_REFERENCE,
            "{}",
            snapshot.reference
        );
        let restored = worktree::restore_snapshot(&bench.repo, &snapshot).unwrap();
        assert_eq!(read(&restored, "a.txt"), "edited\n");
        fixture::run(
            &bench.repo,
            &["worktree", "remove", "--force", &restored.to_string_lossy()],
        );
        fixture::run(&bench.repo, &["branch", "-D", "-q", &branch]);
    }
}

#[test]
fn a_snapshot_is_deleted_only_while_its_reference_names_it() {
    let bench = Bench::with(&[("a.txt", "a\n")]);
    let checkout = bench.checkout();
    write(&checkout, "a.txt", "edited\n");
    let snapshot = bench.remove(&checkout).unwrap();
    let mut stale = snapshot.clone();
    stale.commit.clone_from(&snapshot.head);

    worktree::delete_snapshot(&bench.repo, &stale).unwrap_err();
    let listed = worktree::list_snapshots(&bench.repo).unwrap();
    assert_eq!(listed, std::slice::from_ref(&snapshot));

    worktree::delete_snapshot(&bench.repo, &snapshot).unwrap();
    assert_eq!(worktree::list_snapshots(&bench.repo).unwrap(), []);
    worktree::delete_snapshot(&bench.repo, &snapshot).unwrap();
}

#[test]
fn an_untouched_shallow_submodule_behind_its_remote_never_stops_a_removal() {
    let bench = Bench::with(&[("a.txt", "a\n")]);
    let origin = bench.at("origin");
    fixture::committed_repo(&origin, &[("lib.rs", "lib\n")]);
    let url = format!("file://{}", origin.to_string_lossy().replace('\\', "/"));
    let allow = "protocol.file.allow=always";
    let add = ["-c", allow, "submodule", "add", "-q", &url, "libs/sub"];
    fixture::run(&bench.repo, &add);
    fixture::commit_all(&bench.repo, "submodule");
    for newer in ["two\n", "three\n"] {
        write(&origin, "lib.rs", newer);
        fixture::commit_all(&origin, "newer");
    }
    let checkout = bench.checkout();
    let depth = ["update", "-q", "--init", "--depth", "1"];
    let init = [&["-c", allow, "submodule"], &depth[..]].concat();
    fixture::run(&checkout, &init);
    let submodule = checkout.join("libs/sub");
    let asked = ["rev-parse", "--is-shallow-repository"];
    assert_eq!(fixture::run(&submodule, &asked), "true\n");

    assert_eq!(bench.remove(&checkout), None);

    assert_eq!(bench.checkout(), checkout);
    fixture::run(&checkout, &init);
    commit(&submodule, "work\n", "work");
    bench.refuses_to_remove(&checkout, "libs/sub has commits no remote holds");
    fixture::run(&submodule, &["reset", "-q", "--hard", "HEAD~1"]);
    bench.refuses_to_remove(&checkout, "libs/sub has commits no remote holds");
}

#[test]
fn a_clean_submodule_taken_away_never_stops_a_removal() {
    let ways: [Case<fn(&Path)>; 3] = [
        ("git rm", |checkout| {
            fixture::run(checkout, &["rm", "-q", "libs/sub"]);
        }),
        ("by hand", |checkout| {
            std::fs::remove_dir_all(checkout.join("libs/sub")).unwrap();
        }),
        ("by hand with its parent", |checkout| {
            std::fs::remove_dir_all(checkout.join("libs")).unwrap();
        }),
    ];
    for (at, (how, take_away)) in ways.into_iter().enumerate() {
        let (bench, checkout) = bench_with_a_submodule();
        take_away(&checkout);
        if at == 0 {
            paneflow_home::record_sandboxed_folder(&bench.at("home"), &checkout).unwrap();
        }
        let outcome = worktree::snapshot_and_remove(&bench.repo, &checkout);
        assert!(matches!(outcome, Ok(Some(_))), "{how}: {outcome:?}");
        assert!(!checkout.exists(), "{how}");
    }

    let (bench, checkout) = bench_with_a_submodule();
    commit(&checkout.join("libs/sub"), "work\n", "work");
    std::fs::remove_dir_all(checkout.join("libs/sub")).unwrap();
    bench.refuses_to_remove(&checkout, "commits no remote holds");
}

#[test]
fn a_release_tag_outside_every_branch_stops_a_removal_only_when_it_may_be_the_users() {
    let bench = Bench::with(&[("a.txt", "a\n")]);
    let origin = bench.at("origin");
    fixture::committed_repo(&origin, &[("lib.rs", "lib\n")]);
    fixture::run(&origin, &["switch", "-q", "-c", "release"]);
    commit(&origin, "release\n", "release");
    fixture::run(&origin, &["tag", "-a", "-m", "one", "v1"]);
    fixture::run(&origin, &["switch", "-q", "main"]);
    fixture::run(&origin, &["branch", "-q", "-D", "release"]);
    let url = origin.to_string_lossy().into_owned();
    let allow = "protocol.file.allow=always";
    let add = ["-c", allow, "submodule", "add", "-q", &url, "libs/sub"];
    fixture::run(&bench.repo, &add);
    fixture::commit_all(&bench.repo, "submodule");
    let init = ["-c", allow, "submodule", "update", "-q", "--init"];
    let checkout = bench.checkout();
    fixture::run(&checkout, &init);

    assert_eq!(bench.remove(&checkout), None);

    let checkout = bench.checkout();
    fixture::run(&checkout, &init);
    let submodule = checkout.join("libs/sub");
    let made = ["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "mine"];
    let made = fixture::run(&submodule, &made);
    fixture::run(&submodule, &["tag", "mine", made.trim()]);
    bench.refuses_to_remove(&checkout, "libs/sub has commits no remote holds");
    fixture::run(&submodule, &["pack-refs", "--all"]);
    bench.refuses_to_remove(&checkout, "libs/sub has commits no remote holds");

    fixture::run(&submodule, &["tag", "-d", "mine"]);
    bench.refuses_to_remove(
        &checkout,
        "git fetch origin \"+refs/tags/*:refs/remotes/origin/tags/*\"",
    );
    let advised = "+refs/tags/*:refs/remotes/origin/tags/*";
    fixture::run(&submodule, &["fetch", "-q", "origin", advised]);
    assert_eq!(bench.remove(&checkout), None);
}

#[test]
fn a_link_in_an_ignored_folder_is_removed_and_its_target_is_kept() {
    let bench = Bench::with(&[("a.txt", "a\n"), (".gitignore", "node_modules/\n")]);
    let checkout = bench.checkout();
    let package = bench.at("package");
    write(&package, "index.js", "kept\n");
    write(&checkout, "a.txt", "edited\n");
    write(&checkout, "node_modules/other/index.js", "gone\n");
    fixture::link_directory(&package, &checkout.join("node_modules/linked"));

    let restored = bench.remove_and_restore(&checkout);

    assert_eq!(read(&restored, "a.txt"), "edited\n");
    assert_eq!(read(&package, "index.js"), "kept\n");
}

#[test]
fn a_commit_left_behind_on_a_detached_head_is_kept_and_comes_back_in_the_log() {
    let bench = Bench::with(&[("a.txt", "a\n")]);
    let checkout = bench.checkout();
    commit(&checkout, "amended\n", "on the branch");
    fixture::run(&checkout, &["commit", "-q", "--amend", "-m", "again"]);
    assert_eq!(bench.remove(&checkout), None);

    let checkout = bench.checkout();
    let mut left = Vec::new();
    for text in ["one\n", "two\n"] {
        fixture::run(&checkout, &["switch", "-q", "--detach"]);
        commit(&checkout, text, "left behind");
        left.push(fixture::run(&checkout, &["rev-parse", "HEAD"]));
        fixture::run(&checkout, &["switch", "-q", "feat/x"]);
    }
    for sandboxed in [false, true] {
        if sandboxed {
            paneflow_home::record_sandboxed_folder(&bench.at("home"), &checkout).unwrap();
        }
        let snapshot = bench.remove(&checkout).expect("the commits are kept");
        let forget = ["reflog", "expire", "--expire=all", "--all"];
        fixture::run(&bench.repo, &forget);
        fixture::run(&bench.repo, &["gc", "-q", "--prune=now"]);

        let restored = worktree::restore_snapshot(&bench.repo, &snapshot).unwrap();

        assert_eq!(restored, checkout);
        let branch = ["symbolic-ref", "--short", "HEAD"];
        assert_eq!(fixture::run(&restored, &branch), "feat/x\n");
        assert_eq!(status(&restored), "");
        let log = ["log", "--walk-reflogs", "--format=%H", "HEAD"];
        let log = fixture::run(&restored, &log);
        assert!(
            left.iter().all(|commit| log.contains(commit.trim())),
            "{log}"
        );
        assert_eq!(fixture::run(&restored, &["stash", "list"]), "");
    }
}

const FORMATS: [&str; 2] = ["files", "reftable"];

fn bench_that_keeps_its_references_in(format: &str) -> (Bench, PathBuf) {
    let bench = Bench::with(&[("a.txt", "a\n")]);
    std::fs::remove_dir_all(bench.repo.join(".git")).unwrap();
    let format = format!("--ref-format={format}");
    fixture::run(&bench.repo, &["init", "-q", &format]);
    fixture::run(&bench.repo, &["config", "core.autocrlf", "false"]);
    fixture::commit_all(&bench.repo, "init");
    let checkout = bench.checkout();
    (bench, checkout)
}

type Leaves = fn(&Bench, &Path) -> String;

type Sees = fn(&Bench, &str);

type Makes = fn() -> (Bench, PathBuf, PathBuf);

type Spoils = fn(&str) -> Vec<u8>;

type Removes = fn(&Bench, &Path) -> Result<Option<Snapshot>, String>;

const WAYS_TO_REMOVE: [Case<Removes>; 3] = [
    ("by hand", |bench, checkout| {
        worktree::snapshot_and_remove(&bench.repo, checkout)
    }),
    ("by hand without a snapshot", |bench, checkout| {
        worktree::remove_worktree(&bench.repo, checkout).map(|()| None)
    }),
    ("at closing", |bench, checkout| {
        let closed = worktree::ManagedWorktree {
            path: checkout.to_path_buf(),
            repo_root: bench.repo.clone(),
            branch: "feat/x".to_string(),
            teardown: worktree::TeardownPolicy::Auto,
        };
        let seen = worktree::SessionsSeen::NoHost;
        let outcome = worktree::close_teardown(vec![closed], true, seen, Vec::new());
        assert_eq!(outcome.kept.is_empty(), outcome.messages.is_empty());
        match outcome.messages.first() {
            Some(told) => Err(told.clone()),
            None => Ok(None),
        }
    }),
];

fn commit_on_a_detached_head(checkout: &Path) -> String {
    fixture::run(checkout, &["switch", "-q", "--detach"]);
    commit(checkout, "left behind\n", "left behind");
    let commit = fixture::run(checkout, &["rev-parse", "HEAD"]);
    commit.trim().to_string()
}

fn switch_to_a_branch_without_a_commit(checkout: &Path) {
    fixture::run(checkout, &["switch", "-q", "--orphan", "empty"]);
    assert_eq!(status(checkout), "");
}

#[test]
fn a_clean_worktree_on_a_branch_without_a_commit_is_removed_with_its_reflog() {
    for format in FORMATS {
        for (how, remove) in WAYS_TO_REMOVE {
            let (bench, checkout) = bench_that_keeps_its_references_in(format);
            commit(&checkout, "work\n", "on the branch");
            switch_to_a_branch_without_a_commit(&checkout);

            let removed = remove(&bench, &checkout);

            assert_eq!(removed, Ok(None), "{format}, {how}");
            assert!(!checkout.exists(), "{format}, {how}");
            assert_eq!(worktree::list_snapshots(&bench.repo).unwrap(), []);
            let last = ["log", "-1", "--format=%s", "feat/x"];
            let kept = fixture::run(&bench.repo, &last);
            assert_eq!(kept, "on the branch\n", "{format}, {how}");
        }
    }
}

#[test]
fn a_commit_only_the_reflog_holds_keeps_a_worktree_whose_branch_has_no_commit() {
    let states: [Case<Leaves>; 2] = [
        ("a new branch", |_, checkout| {
            let left = commit_on_a_detached_head(checkout);
            switch_to_a_branch_without_a_commit(checkout);
            left
        }),
        ("a branch deleted elsewhere", |bench, checkout| {
            fixture::run(checkout, &["rm", "-q", "a.txt"]);
            fixture::commit_all(checkout, "empty");
            let left = fixture::run(checkout, &["rev-parse", "HEAD"]);
            let delete = ["update-ref", "-d", "refs/heads/feat/x"];
            fixture::run(&bench.repo, &delete);
            assert_eq!(status(checkout), "");
            left.trim().to_string()
        }),
    ];
    for format in FORMATS {
        for (state, leave) in states {
            for (how, remove) in WAYS_TO_REMOVE {
                let (bench, checkout) = bench_that_keeps_its_references_in(format);
                let left = leave(&bench, &checkout);
                let when = format!("{format}, {state}, {how}");

                let refused = remove(&bench, &checkout).expect_err(&when);

                assert!(refused.contains(&left), "{when}: {refused}");
                assert!(refused.contains("git branch <name> <commit>"), "{refused}");
                assert!(checkout.join(".git").exists(), "{when}");
                fixture::run(&bench.repo, &["branch", "kept", &left]);
                assert_eq!(remove(&bench, &checkout), Ok(None), "{when}");
                assert!(!checkout.exists(), "{when}");
            }
        }
    }
}

#[test]
fn a_commit_left_behind_is_saved_when_references_are_kept_in_a_table() {
    let (bench, checkout) = bench_that_keeps_its_references_in("reftable");
    let left = commit_on_a_detached_head(&checkout);
    fixture::run(&checkout, &["switch", "-q", "feat/x"]);

    let snapshot = bench.remove(&checkout).expect("the commit is kept");

    let saved = fixture::run(&bench.repo, &["rev-list", &snapshot.commit]);
    assert!(saved.contains(&left), "{saved}");
}

fn reflog_of(checkout: &Path) -> PathBuf {
    let log = [
        "rev-parse",
        "--path-format=absolute",
        "--git-path",
        "logs/HEAD",
    ];
    PathBuf::from(fixture::run(checkout, &log).trim())
}

#[test]
fn a_commit_only_the_start_of_a_shortened_reflog_names_is_saved() {
    let bench = Bench::with(&[("a.txt", "a\n")]);
    let checkout = bench.checkout();
    let left = commit_on_a_detached_head(&checkout);
    fixture::run(&checkout, &["switch", "-q", "feat/x"]);
    let log = reflog_of(&checkout);
    let whole = std::fs::read_to_string(&log).unwrap();
    let last = whole.lines().last().unwrap();
    assert!(last.starts_with(&left), "{last}");
    std::fs::write(&log, format!("{last}\n")).unwrap();

    let snapshot = bench.remove(&checkout).expect("the commit is kept");

    let saved = fixture::run(&bench.repo, &["rev-list", &snapshot.commit]);
    assert!(saved.contains(&left), "{saved}");
}

#[test]
fn a_damaged_reflog_keeps_the_worktree_whatever_its_head() {
    let damages: [Case<Spoils>; 3] = [
        ("cut in its last line", |log| {
            log.as_bytes()[..log.len() - 30].to_vec()
        }),
        ("a line of zeros", |log| {
            let (first, others) = log.split_once('\n').unwrap();
            let zeros = "\0".repeat(first.len());
            format!("{zeros}\n{others}").into_bytes()
        }),
        ("a commit cut short", |log| {
            log.replacen(' ', "", 1).into_bytes()
        }),
    ];
    let heads: [Case<fn(&Path)>; 3] = [
        ("without a commit", switch_to_a_branch_without_a_commit),
        ("on its branch", |checkout| {
            fixture::run(checkout, &["switch", "-q", "feat/x"]);
        }),
        ("detached", |checkout| {
            fixture::run(checkout, &["switch", "-q", "--detach", "feat/x"]);
        }),
    ];
    for (damage, spoil) in damages {
        for (head, leave) in heads {
            for (how, remove) in WAYS_TO_REMOVE {
                let bench = Bench::with(&[("a.txt", "a\n")]);
                let checkout = bench.checkout();
                commit_on_a_detached_head(&checkout);
                leave(&checkout);
                let log = reflog_of(&checkout);
                let whole = std::fs::read_to_string(&log).unwrap();
                std::fs::write(&log, spoil(&whole)).unwrap();
                let when = format!("{damage}, {head}, {how}");

                let refused = remove(&bench, &checkout).expect_err(&when);

                assert!(refused.contains("is damaged"), "{when}: {refused}");
                assert!(checkout.join(".git").exists(), "{when}");
                assert_eq!(worktree::list_snapshots(&bench.repo).unwrap(), []);
            }
        }
    }
}

#[test]
fn a_reflog_that_names_a_missing_commit_keeps_the_worktree() {
    for (how, remove) in WAYS_TO_REMOVE {
        let bench = Bench::with(&[("a.txt", "a\n")]);
        let checkout = bench.checkout();
        let left = commit_on_a_detached_head(&checkout);
        switch_to_a_branch_without_a_commit(&checkout);
        let log = reflog_of(&checkout);
        let whole = std::fs::read_to_string(&log).unwrap();
        let missing = "1".repeat(left.len());
        std::fs::write(&log, whole.replace(&left, &missing)).unwrap();

        let refused = remove(&bench, &checkout).expect_err(how);

        assert!(refused.contains(&missing), "{how}: {refused}");
        assert!(checkout.join(".git").exists(), "{how}");
    }
}

fn run_days_ago(days: u64, folder: &Path, args: &[&str]) {
    let now = std::time::SystemTime::now();
    let now = now.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let date = format!("{} +0000", now - days * 24 * 60 * 60);
    let done = fixture::command(folder, args)
        .env("GIT_COMMITTER_DATE", date)
        .status();
    assert!(done.unwrap().success(), "{args:?}");
}

#[test]
fn a_commit_amended_before_a_cleanup_by_git_never_stops_a_removal() {
    for format in FORMATS {
        for has_a_commit in [true, false] {
            for (how, remove) in WAYS_TO_REMOVE {
                let (bench, checkout) = bench_that_keeps_its_references_in(format);
                let first = ["commit", "-q", "--allow-empty", "-m", "first"];
                run_days_ago(31, &checkout, &first);
                let amend = ["commit", "-q", "--amend", "--allow-empty", "-m", "second"];
                run_days_ago(29, &checkout, &amend);
                fixture::run(&bench.repo, &["gc", "-q"]);
                if !has_a_commit {
                    switch_to_a_branch_without_a_commit(&checkout);
                }

                let removed = remove(&bench, &checkout);

                let when = format!("{format}, {how}, with a commit: {has_a_commit}");
                assert_eq!(removed, Ok(None), "{when}");
                assert_eq!(worktree::list_snapshots(&bench.repo).unwrap(), [], "{when}");
            }
        }
    }
}

#[test]
fn what_other_reflogs_of_the_repository_name_never_stops_a_removal() {
    let elsewhere: [Case<fn(&Bench)>; 4] = [
        ("stashes", |bench| {
            for text in ["one\n", "two\n"] {
                write(&bench.repo, "a.txt", text);
                fixture::run(&bench.repo, &["stash", "-q"]);
            }
        }),
        ("notes", |bench| {
            for text in ["one", "two"] {
                let log = ["-c", "core.logAllRefUpdates=always"];
                let add = ["notes", "append", "-m", text];
                fixture::run(&bench.repo, &[&log[..], &add].concat());
            }
        }),
        ("a remote branch written again", |bench| {
            for text in ["one", "two"] {
                let made = ["commit-tree", "-m", text, "HEAD^{tree}"];
                let made = fixture::run(&bench.repo, &made);
                let fetched = "refs/remotes/origin/main";
                fixture::run(&bench.repo, &["update-ref", fetched, made.trim()]);
            }
        }),
        ("a detached commit of the repository", |bench| {
            commit_on_a_detached_head(&bench.repo);
            fixture::run(&bench.repo, &["switch", "-q", "main"]);
        }),
    ];
    for format in FORMATS {
        for (what, leave) in elsewhere {
            for has_a_commit in [true, false] {
                let (bench, checkout) = bench_that_keeps_its_references_in(format);
                leave(&bench);
                if !has_a_commit {
                    switch_to_a_branch_without_a_commit(&checkout);
                }

                let removed = worktree::snapshot_and_remove(&bench.repo, &checkout);

                assert_eq!(removed, Ok(None), "{format}, {what}, {has_a_commit}");
            }
        }
    }
}

#[test]
fn a_commit_left_behind_under_a_stash_is_still_saved() {
    for format in FORMATS {
        let (bench, checkout) = bench_that_keeps_its_references_in(format);
        let left = commit_on_a_detached_head(&checkout);
        write(&checkout, "a.txt", "set aside\n");
        fixture::run(&checkout, &["stash", "-q"]);
        fixture::run(&checkout, &["switch", "-q", "feat/x"]);

        let snapshot = bench.remove(&checkout).expect("the commit is kept");

        let saved = fixture::run(&bench.repo, &["rev-list", &snapshot.commit]);
        assert!(saved.contains(&left), "{format}: {saved}");
    }
}

#[test]
fn a_commit_that_only_passing_reflogs_name_too_is_never_lost_unsaid() {
    let seen: [Case<Sees>; 2] = [
        ("looked at from the repository", |bench, left| {
            fixture::run(&bench.repo, &["switch", "-q", "--detach", left]);
            fixture::run(&bench.repo, &["switch", "-q", "main"]);
        }),
        ("pushed, then replaced by force", |bench, left| {
            for pushed in [left, "main"] {
                let update = ["update-ref", "refs/remotes/origin/topic", pushed];
                fixture::run(&bench.repo, &update);
            }
        }),
    ];
    for format in FORMATS {
        for (how, see) in seen {
            let (bench, checkout) = bench_that_keeps_its_references_in(format);
            let left = commit_on_a_detached_head(&checkout);
            see(&bench, &left);
            fixture::run(&checkout, &["switch", "-q", "feat/x"]);

            let snapshot = bench.remove(&checkout);

            let snapshot = snapshot.unwrap_or_else(|| panic!("{format}, {how}: lost"));
            let saved = fixture::run(&bench.repo, &["rev-list", &snapshot.commit]);
            assert!(saved.contains(&left), "{format}, {how}: {saved}");
            let restored = worktree::restore_snapshot(&bench.repo, &snapshot).unwrap();
            switch_to_a_branch_without_a_commit(&restored);
            bench.refuses_to_remove(&restored, &left);
        }
    }
}

#[test]
fn a_stash_looked_at_in_a_worktree_and_still_listed_never_stops_a_removal() {
    for format in FORMATS {
        let (bench, checkout) = bench_that_keeps_its_references_in(format);
        write(&bench.repo, "a.txt", "set aside\n");
        fixture::run(&bench.repo, &["stash", "-q"]);
        fixture::run(&checkout, &["switch", "-q", "--detach", "stash@{0}"]);
        switch_to_a_branch_without_a_commit(&checkout);

        assert_eq!(bench.remove(&checkout), None, "{format}");
    }
}

#[test]
fn every_stash_of_a_repository_inside_counts_until_a_remote_holds_it() {
    let places: [Case<Makes>; 2] = [
        ("a submodule", || {
            let (bench, checkout) = bench_with_a_submodule();
            let inside = checkout.join("libs/sub");
            (bench, checkout, inside)
        }),
        ("an ignored clone", || {
            let bench = Bench::with(&[(".gitignore", "cache/\n")]);
            let origin = bench.at("origin");
            fixture::committed_repo(&origin, &[("lib.rs", "lib\n")]);
            let checkout = bench.checkout();
            let inside = checkout.join("cache/lib");
            std::fs::create_dir(checkout.join("cache")).unwrap();
            clone(&origin, &inside);
            (bench, checkout, inside)
        }),
    ];
    for (place, make) in places {
        let (bench, checkout, inside) = make();
        for text in ["one\n", "two\n", "three\n"] {
            write(&inside, "lib.rs", text);
            fixture::run(&inside, &["stash", "-q"]);
        }
        for told in [
            "commits no remote holds",
            "2 entries of its git stash list",
            "one entry of its git stash list",
        ] {
            bench.refuses_to_remove(&checkout, told);
            let left = ["rev-list", "--walk-reflogs", "refs/stash"];
            let stashes = fixture::run(&inside, &left);
            let is_pushed = |stash: &&str| {
                let holds = ["branch", "--remotes", "--contains", stash];
                !fixture::run(&inside, &holds).is_empty()
            };
            let next = stashes.lines().find(|stash| !is_pushed(stash)).unwrap();
            let push = format!("{next}:refs/heads/saved-{next}");
            fixture::run(&inside, &["push", "-q", "origin", &push]);
        }
        assert_eq!(bench.remove(&checkout), None, "{place}");
    }
}

const PRIVATE_REFERENCES: [&str; 3] = [
    "refs/bisect/bad",
    "refs/rewritten/mine",
    "refs/worktree/mine",
];

#[test]
fn a_commit_only_a_private_reference_holds_is_never_lost_unsaid() {
    for format in FORMATS {
        for reference in PRIVATE_REFERENCES {
            let (bench, checkout) = bench_that_keeps_its_references_in(format);
            let made = ["commit-tree", "-m", "mine", "HEAD^{tree}", "-p", "HEAD"];
            let left = fixture::run(&checkout, &made).trim().to_string();
            fixture::run(&checkout, &["update-ref", reference, &left]);

            let snapshot = bench.remove(&checkout).expect("the commit is kept");
            let saved = fixture::run(&bench.repo, &["rev-list", &snapshot.commit]);
            assert!(saved.contains(&left), "{format}, {reference}: {saved}");
            let restored = worktree::restore_snapshot(&bench.repo, &snapshot).unwrap();

            fixture::run(&restored, &["update-ref", reference, &left]);
            switch_to_a_branch_without_a_commit(&restored);
            for (how, remove) in WAYS_TO_REMOVE {
                let refused = remove(&bench, &restored).expect_err(how);
                assert!(refused.contains(&left), "{format}, {how}: {refused}");
            }
            fixture::run(&bench.repo, &["branch", "kept", &left]);
            assert_eq!(bench.remove(&restored), None, "{format}, {reference}");
        }
    }
}

#[test]
fn a_bisect_or_a_rebase_left_on_commits_a_branch_holds_never_stops_a_removal() {
    for format in FORMATS {
        for has_a_commit in [true, false] {
            let (bench, checkout) = bench_that_keeps_its_references_in(format);
            for text in ["one\n", "two\n", "three\n", "four\n"] {
                commit(&checkout, text, "on the branch");
            }
            fixture::run(&checkout, &["bisect", "start", "HEAD", "HEAD~3"]);
            fixture::run(&checkout, &["update-ref", "refs/rewritten/onto", "HEAD"]);
            fixture::run(
                &checkout,
                &["switch", "-q", "--ignore-other-worktrees", "feat/x"],
            );
            if !has_a_commit {
                switch_to_a_branch_without_a_commit(&checkout);
            }
            let left = ["for-each-ref", "refs/bisect", "refs/rewritten"];
            assert!(fixture::run(&checkout, &left).lines().count() >= 3);

            assert_eq!(bench.remove(&checkout), None, "{format}, {has_a_commit}");
        }
    }
}

#[test]
fn a_private_reference_git_cannot_read_keeps_the_worktree() {
    let missing = "1".repeat(40);
    for (content, because) in [("zeros", "refs/worktree/mine"), (&missing, &missing)] {
        let bench = Bench::with(&[("a.txt", "a\n")]);
        let checkout = bench.checkout();
        fixture::run(&checkout, &["update-ref", "refs/worktree/mine", "HEAD"]);
        let git_dir = fixture::run(&checkout, &["rev-parse", "--absolute-git-dir"]);
        let reference = Path::new(git_dir.trim()).join("refs/worktree/mine");
        std::fs::write(&reference, format!("{content}\n")).unwrap();

        bench.refuses_to_remove(&checkout, because);

        if content == "zeros" {
            std::fs::remove_file(&reference).unwrap();
        } else {
            fixture::run(&checkout, &["update-ref", "-d", "refs/worktree/mine"]);
        }
        assert_eq!(bench.remove(&checkout), None);
    }
}

#[test]
fn what_a_refusal_advises_for_a_missing_commit_of_head_lets_the_removal_pass() {
    for is_detached in [true, false] {
        for (how, remove) in WAYS_TO_REMOVE {
            let bench = Bench::with(&[("a.txt", "a\n")]);
            let checkout = bench.checkout();
            let good = fixture::run(&checkout, &["rev-parse", "HEAD"]);
            let head = if is_detached {
                fixture::run(&checkout, &["switch", "-q", "--detach"]);
                let git_dir = fixture::run(&checkout, &["rev-parse", "--absolute-git-dir"]);
                Path::new(git_dir.trim()).join("HEAD")
            } else {
                bench.repo.join(".git/refs/heads/feat/x")
            };
            let missing = "1".repeat(good.trim().len());
            std::fs::write(head, format!("{missing}\n")).unwrap();

            let refused = remove(&bench, &checkout).expect_err(how);

            assert!(refused.contains(&missing), "{refused}");
            assert!(
                refused.contains("git update-ref HEAD <commit>"),
                "{refused}"
            );
            assert!(!refused.contains("delete"), "{refused}");
            fixture::run(&checkout, &["update-ref", "HEAD", good.trim()]);
            let last = remove(&bench, &checkout).expect_err(how);
            assert!(last.contains("delete that file"), "{last}");
            std::fs::remove_file(reflog_of(&checkout)).unwrap();
            assert_eq!(remove(&bench, &checkout), Ok(None), "{is_detached}, {how}");
        }
    }
}

#[test]
fn a_damaged_table_of_references_keeps_the_worktree() {
    let (bench, checkout) = bench_that_keeps_its_references_in("reftable");
    commit_on_a_detached_head(&checkout);
    switch_to_a_branch_without_a_commit(&checkout);
    let git_dir = fixture::run(&checkout, &["rev-parse", "--absolute-git-dir"]);
    let tables = Path::new(git_dir.trim()).join("reftable");
    let tables = std::fs::read_dir(tables).unwrap();
    let tables = tables.map(|table| table.unwrap().path());
    let table = tables
        .filter(|table| table.extension().is_some_and(|kind| kind == "ref"))
        .max_by_key(|table| table.metadata().unwrap().len())
        .unwrap();
    let mut content = std::fs::read(&table).unwrap();
    let middle = content.len() / 2;
    content[middle..middle + 8].fill(0xff);
    std::fs::remove_file(&table).unwrap();
    std::fs::write(&table, content).unwrap();

    for (how, remove) in WAYS_TO_REMOVE {
        let refused = remove(&bench, &checkout).expect_err(how);

        assert!(refused.contains("reflog"), "{how}: {refused}");
        assert!(checkout.join(".git").exists(), "{how}");
    }
}

fn bench_pinned_away_from_the_branch(shallow: bool) -> (Bench, PathBuf) {
    let bench = Bench::with(&[("a.txt", "a\n")]);
    let origin = bench.at("origin");
    fixture::committed_repo(&origin, &[("lib.rs", "lib\n")]);
    let url = format!("file://{}", origin.to_string_lossy().replace('\\', "/"));
    fixture::run(&origin, &["switch", "-q", "-c", "topic"]);
    commit(&origin, "topic\n", "topic");
    let allow = "protocol.file.allow=always";
    let add = ["-c", allow, "submodule", "add", "-q", &url, "libs/sub"];
    fixture::run(&bench.repo, &add);
    if shallow {
        let shallow = ["submodule.libs/sub.shallow", "true"];
        let set = [&["config", "-f", ".gitmodules"], &shallow[..]].concat();
        fixture::run(&bench.repo, &set);
        fixture::run(&origin, &["switch", "-q", "main"]);
        fixture::run(&origin, &["merge", "-q", "--ff-only", "topic"]);
        commit(&origin, "newer\n", "newer");
    } else {
        fixture::run(&origin, &["switch", "-q", "main"]);
        commit(&origin, "topic\n", "topic, squashed");
    }
    fixture::commit_all(&bench.repo, "submodule");
    fixture::run(&origin, &["branch", "-q", "-D", "topic"]);
    let checkout = bench.checkout();
    check_the_submodule_out(&checkout);
    (bench, checkout)
}

fn check_the_submodule_out(checkout: &Path) {
    let allow = "protocol.file.allow=always";
    let init = ["-c", allow, "submodule", "update", "-q", "--init"];
    fixture::run(checkout, &init);
}

#[test]
fn what_a_refusal_advises_for_a_submodule_lets_the_removal_pass() {
    let (bench, checkout) = bench_pinned_away_from_the_branch(true);
    let submodule = checkout.join("libs/sub");
    bench.refuses_to_remove(&checkout, "git fetch --unshallow");
    fixture::run(&submodule, &["fetch", "-q", "--unshallow"]);
    assert_eq!(bench.remove(&checkout), None);
    drop(bench);

    let (bench, checkout) = bench_pinned_away_from_the_branch(false);
    let submodule = checkout.join("libs/sub");
    let kept = fixture::run(&submodule, &["rev-parse", "--absolute-git-dir"]);
    let kept = PathBuf::from(kept.trim());
    let refused = worktree::snapshot_and_remove(&bench.repo, &checkout).unwrap_err();
    let refused = refused.replace('\\', "/");
    let named = kept.to_string_lossy().replace('\\', "/");
    assert!(refused.contains(&format!("(kept in {named})")), "{refused}");
    std::fs::remove_dir_all(&submodule).unwrap();
    std::fs::remove_dir_all(&kept).unwrap();
    assert!(bench.remove(&checkout).is_some());
}

#[test]
fn a_tag_packed_after_the_clone_is_never_taken_for_a_remote_one_whatever_its_date() {
    let (bench, checkout) = bench_with_a_submodule();
    let submodule = checkout.join("libs/sub");
    let made = ["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "mine"];
    let made = fixture::run(&submodule, &made);
    fixture::run(&submodule, &["tag", "mine", made.trim()]);
    fixture::run(&submodule, &["pack-refs", "--all"]);
    let git_dir = fixture::run(&submodule, &["rev-parse", "--absolute-git-dir"]);
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    for dated in ["packed-refs", "refs/remotes/origin/HEAD"] {
        let dated = Path::new(git_dir.trim()).join(dated);
        let dated = std::fs::File::options().write(true).open(dated).unwrap();
        dated.set_modified(old).unwrap();
    }
    bench.refuses_to_remove(&checkout, "libs/sub has commits no remote holds");
}

#[test]
fn a_program_a_submodule_names_to_check_signatures_never_runs() {
    let (bench, checkout) = bench_with_a_submodule();
    let submodule = checkout.join("libs/sub");
    let ran = bench.at("ran");
    let program = bench.at("gpg.sh");
    let marker = ran.display().to_string().replace('\\', "/");
    let script = format!("#!/bin/sh\necho ran >> '{marker}'\n");
    write(bench.dir.path(), "gpg.sh", &script);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let runs = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(&program, runs).unwrap();
    }
    let program = program.display().to_string().replace('\\', "/");
    commit(&submodule, "work\n", "work");
    let work = fixture::run(&submodule, &["rev-parse", "HEAD"]);
    let tag = format!(
        "object {}\ntype commit\ntag signed\ntagger a <a@example.com> 1 +0000\n\nsigned\n\
         -----BEGIN PGP SIGNATURE-----\n\nnone\n-----END PGP SIGNATURE-----\n",
        work.trim()
    );
    write(&bench.repo, "tag", &tag);
    let tag = bench.repo.join("tag").display().to_string();
    let store = ["hash-object", "-t", "tag", "-w", "--no-filters", &tag];
    let tag = fixture::run(&submodule, &store);
    fixture::run(&submodule, &["update-ref", "refs/tags/signed", tag.trim()]);
    fixture::run(&submodule, &["fetch", "-q", ".", "tag", "signed"]);
    fixture::run(&submodule, &["config", "gpg.program", &program]);
    let verify = fixture::command(&submodule, &["verify-tag", "signed"]).output();
    assert!(ran.exists(), "{verify:?}");
    std::fs::remove_file(&ran).unwrap();

    bench.refuses_to_remove(&checkout, "libs/sub has commits no remote holds");

    assert!(!ran.exists());
}

struct OpenElsewhere {
    #[cfg(windows)]
    _file: std::fs::File,
    #[cfg(unix)]
    folder: PathBuf,
}

impl OpenElsewhere {
    fn at(file: &Path) -> Self {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            const SHARED_BUT_NOT_FOR_DELETION: u32 = 3;
            let mut opening = std::fs::OpenOptions::new();
            opening.read(true).share_mode(SHARED_BUT_NOT_FOR_DELETION);
            Self {
                _file: opening.open(file).unwrap(),
            }
        }
        #[cfg(unix)]
        {
            let is_checked_out = |folder: &&Path| folder.join(".git").exists();
            let checkout = file.ancestors().filter(is_checked_out).last().unwrap();
            let folder = checkout.parent().unwrap().to_path_buf();
            set_mode(&folder, 0o500);
            Self { folder }
        }
    }
}

#[cfg(unix)]
impl Drop for OpenElsewhere {
    fn drop(&mut self) {
        set_mode(&self.folder, 0o700);
    }
}

#[cfg(unix)]
fn set_mode(folder: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn bench_with_repositories_inside() -> (Bench, PathBuf) {
    let bench = Bench::with(&[
        (".gitignore", "/cloned/\n/bare/\n"),
        ("!first/a", "a\n"),
        ("zlast/a", "a\n"),
    ]);
    let origin = bench.at("origin");
    let files = [
        (".gitignore", "*.o\n"),
        ("lib.rs", "lib\n"),
        ("src/a", "a\n"),
    ];
    fixture::committed_repo(&origin, &files);
    let origin = origin.to_string_lossy().into_owned();
    let allow = "protocol.file.allow=always";
    let add = ["-c", allow, "submodule", "add", "-q", &origin, "libs/sub"];
    fixture::run(&bench.repo, &add);
    fixture::commit_all(&bench.repo, "submodule");
    let checkout = bench.checkout();
    let init = ["-c", allow, "submodule", "update", "-q", "--init"];
    fixture::run(&checkout, &init);
    fixture::run(&checkout, &["clone", "-q", &origin, "cloned"]);
    fixture::run(&checkout, &["clone", "-q", "--bare", &origin, "bare"]);
    let remotes = "+refs/heads/*:refs/remotes/origin/*";
    fixture::run(&checkout.join("bare"), &["fetch", "-q", "origin", remotes]);
    (bench, checkout)
}

fn cut_a_removal(bench: &Bench, checkout: &Path, held: &str) {
    let held = OpenElsewhere::at(&checkout.join(held));
    let cut = worktree::snapshot_and_remove(&bench.repo, checkout).expect_err("a file is held");
    assert!(cut.contains("could not be deleted"), "{cut}");
    drop(held);
}

#[test]
fn a_removal_cut_outside_of_the_repositories_inside_is_finished_by_the_next_one() {
    finishes_a_removal_cut_at(&["!first/a", "zlast/a"]);
}

#[test]
fn a_removal_cut_in_a_submodule_is_finished_by_the_next_one() {
    finishes_a_removal_cut_at(&[
        "libs/sub/lib.rs",
        "libs/sub/src/a",
        "libs/sub/.gitignore",
        "libs/sub/.git",
    ]);
}

#[test]
fn a_removal_cut_in_a_clone_is_finished_by_the_next_one() {
    finishes_a_removal_cut_at(&[
        "cloned/src/a",
        "cloned/.gitignore",
        "cloned/.git/HEAD",
        "cloned/.git/config",
        "cloned/.git/refs/remotes/origin/HEAD",
    ]);
}

#[test]
fn a_removal_cut_in_a_bare_repository_is_finished_by_the_next_one() {
    finishes_a_removal_cut_at(&["bare/config", "bare/HEAD"]);
}

fn finishes_a_removal_cut_at(held: &[&str]) {
    for held in held {
        let (bench, checkout) = bench_with_repositories_inside();
        cut_a_removal(&bench, &checkout, held);

        let removed = worktree::snapshot_and_remove(&bench.repo, &checkout);

        assert_eq!(removed, Ok(None), "{held}");
        assert!(!checkout.exists(), "{held}");
        assert_eq!(worktree::list_snapshots(&bench.repo).unwrap(), []);
    }
}

#[test]
fn work_done_in_a_repository_inside_after_a_cut_removal_still_stops_the_next_one() {
    for (held, inside) in [
        ("libs/sub/.gitignore", "libs/sub"),
        ("cloned/.gitignore", "cloned"),
    ] {
        let (bench, checkout) = bench_with_repositories_inside();
        cut_a_removal(&bench, &checkout, held);
        for name in ["lib.rs", "new.rs"] {
            write(&checkout.join(inside), name, "new work\n");
            bench.refuses_to_remove(&checkout, "has uncommitted changes");
            assert_eq!(read(&checkout.join(inside), name), "new work\n");
            std::fs::remove_file(checkout.join(inside).join(name)).unwrap();
        }
        write(&checkout.join(inside), "lib.rs", "lib\n");
        assert_eq!(bench.remove(&checkout), None, "{held}");
    }
}

fn leave_only_a_git_directory_without_its_head(clone: &Path) {
    for entry in std::fs::read_dir(clone).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() && !path.ends_with(".git") {
            std::fs::remove_dir_all(path).unwrap();
        } else if path.is_file() {
            std::fs::remove_file(path).unwrap();
        }
    }
    std::fs::remove_file(clone.join(".git/HEAD")).unwrap();
}

#[test]
fn commits_made_in_a_clone_after_a_cut_removal_are_never_deleted_unsaid() {
    let (bench, checkout) = bench_with_repositories_inside();
    cut_a_removal(&bench, &checkout, "zlast/a");
    let clone = checkout.join("cloned");
    write(&clone, "lib.rs", "never pushed\n");
    fixture::commit_all(&clone, "never pushed");
    let commit = fixture::run(&clone, &["rev-parse", "HEAD"]);
    let commit = commit.trim();
    leave_only_a_git_directory_without_its_head(&clone);

    let removed = worktree::snapshot_and_remove(&bench.repo, &checkout);

    let object = Path::new(".git/objects").join(&commit[..2]);
    let object = clone.join(object).join(&commit[2..]);
    assert!(object.is_file(), "{removed:?}");
    removed.unwrap_err();
}

#[test]
fn a_folder_swapped_for_a_link_during_a_removal_never_costs_the_repository_behind_it() {
    use crate::hardening::{Moment, while_a_live_pane};
    const ONCE_CHECKED: Option<usize> = None;
    for was_emptied in [true, false] {
        for at in [Some(1), Some(6), ONCE_CHECKED] {
            let (bench, checkout) = bench_with_repositories_inside();
            cut_a_removal(&bench, &checkout, "zlast/a");
            if was_emptied {
                leave_only_a_git_directory_without_its_head(&checkout.join("cloned"));
            }
            let outside = bench.at("outside");
            fixture::committed_repo(&outside, &[("kept", "kept\n")]);
            let aside = bench.at("aside");
            let calls = std::cell::Cell::new(0);
            let swap = {
                let (outside, aside) = (outside.clone(), aside.clone());
                let parent = checkout.parent().unwrap().to_path_buf();
                move |moment| {
                    let is_a_check = matches!(moment, Moment::BeforeGit | Moment::BeforeTheClaim);
                    calls.set(calls.get() + usize::from(is_a_check));
                    let is_now = at.map_or(!is_a_check, |at| is_a_check && at == calls.get());
                    if !is_now || aside.exists() {
                        return;
                    }
                    let worktrees = std::fs::read_dir(&parent).unwrap().flatten();
                    let mut clones = worktrees.flat_map(|worktree| {
                        ["cloned", "worktree/cloned"].map(|clone| worktree.path().join(clone))
                    });
                    let clone = clones.find(|clone| clone.is_dir()).unwrap();
                    std::fs::rename(&clone, &aside).unwrap();
                    paneflow_home::links::link_directory(&outside, &clone).unwrap();
                }
            };

            let removed = while_a_live_pane(swap, || {
                worktree::snapshot_and_remove(&bench.repo, &checkout)
            });

            let when = format!("emptied: {was_emptied}, at {at:?}: {removed:?}");
            assert_eq!(read(&outside, "kept"), "kept\n", "{when}");
            assert!(outside.join(".git/HEAD").is_file(), "{when}");
            assert!(was_emptied || aside.exists(), "{when}");
        }
    }
}

#[test]
fn a_moved_submodule_is_saved_once_when_its_removal_is_cut() {
    for held in ["libs/sub/.gitignore", "!first/a", "zlast/a"] {
        let (bench, checkout) = bench_with_repositories_inside();
        let submodule = checkout.join("libs/sub");
        write(&submodule, "lib.rs", "edited\n");
        fixture::commit_all(&submodule, "work");
        let push = ["push", "-q", "origin", "HEAD:refs/heads/work"];
        fixture::run(&submodule, &push);
        let moved = fixture::run(&submodule, &["rev-parse", "HEAD"]);
        cut_a_removal(&bench, &checkout, held);

        let snapshot = bench
            .remove(&checkout)
            .expect("the moved submodule is saved");

        assert_eq!(
            worktree::list_snapshots(&bench.repo).unwrap().len(),
            1,
            "{held}"
        );
        let restored = worktree::restore_snapshot(&bench.repo, &snapshot).unwrap();
        assert_eq!(fixture::run(&restored, &["rev-parse", ":libs/sub"]), moved);
    }
}

#[test]
fn a_gitignore_held_open_leaves_no_snapshot_of_its_line_ends() {
    let bench = Bench::with(&[
        (".gitattributes", "* text eol=crlf\n"),
        (".gitignore", "*.o\n"),
    ]);
    let checkout = bench.checkout();
    assert_eq!(read(&checkout, ".gitignore"), "*.o\r\n");
    cut_a_removal(&bench, &checkout, ".gitignore");

    assert_eq!(bench.remove(&checkout), None);
}
