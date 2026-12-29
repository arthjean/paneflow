use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use super::*;
use crate::access_rights::{self, Hidden};
use crate::fixture;
use crate::worktree::{self, test_support::scoped_root};

const EVENTS: [&str; 3] = [
    "post-checkout",
    "post-index-change",
    "reference-transaction",
];

#[path = "beside_tests.rs"]
mod beside;

#[path = "links_in_the_path_tests.rs"]
mod links_in_the_path;

#[path = "programs_in_the_path_tests.rs"]
mod programs_in_the_path;

#[path = "programs_in_settings_tests.rs"]
mod programs_in_settings_tests;

#[path = "settings_ssh_reads_tests.rs"]
mod settings_ssh_reads;

#[path = "ssh_paneflow_starts_tests.rs"]
mod ssh_paneflow_starts;

#[path = "programs_through_ssh_tests.rs"]
mod programs_through_ssh;

#[path = "led_into_a_pane_tests.rs"]
mod led_into_a_pane;

#[cfg(windows)]
#[path = "shares_tests.rs"]
mod shares;

#[test]
fn a_test_that_names_no_home_keeps_its_folder_claims_to_itself() {
    let home = state_home().unwrap();
    assert!(
        home.starts_with(fixture::private_temp_root()),
        "{} is shared with other tests",
        home.display()
    );
}

struct Bench {
    dir: tempfile::TempDir,
}

impl Bench {
    fn new() -> Self {
        Self::kept_in(tempfile::tempdir().unwrap())
    }

    fn kept_in(dir: tempfile::TempDir) -> Self {
        let bench = Self { dir };
        std::fs::create_dir(bench.home()).unwrap();
        read_sandboxed_folders_from(&bench.home());
        bench
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn give_to_a_sandbox(&self, folder: &Path) {
        paneflow_home::record_sandboxed_folder(&self.home(), folder).unwrap();
    }

    fn repo(&self, name: &str) -> PathBuf {
        let repo = self.at(name);
        fixture::committed_repo(
            &repo,
            &[
                (".gitattributes", "*.txt filter=planted\n"),
                ("a.txt", "a\n"),
            ],
        );
        for (branch, file) in [("other", "a.txt"), ("docs", "notes.md")] {
            fixture::run(&repo, &["switch", "-q", "-c", branch]);
            std::fs::write(repo.join(file), format!("{branch}\n")).unwrap();
            fixture::commit_all(&repo, branch);
            fixture::run(&repo, &["switch", "-q", "main"]);
        }
        let written_long_before_the_index = SystemTime::now() - Duration::from_secs(600);
        for file in [".gitattributes", "a.txt"] {
            std::fs::File::options()
                .write(true)
                .open(repo.join(file))
                .unwrap()
                .set_modified(written_long_before_the_index)
                .unwrap();
        }
        fixture::run(&repo, &["update-index", "--refresh"]);
        repo
    }

    fn repo_with_a_dirty_submodule(&self, name: &str) -> PathBuf {
        let repo = self.repo(name);
        let nested = repo.join("nested");
        fixture::committed_repo(
            &nested,
            &[(".gitattributes", "* filter=planted\n"), ("a.txt", "a\n")],
        );
        let head = fixture::run(&nested, &["rev-parse", "HEAD"]);
        let gitlink = format!("160000,{},nested", head.trim());
        for branch in ["other", "main"] {
            fixture::run(&repo, &["switch", "-q", branch]);
            fixture::run(&repo, &["update-index", "--add", "--cacheinfo", &gitlink]);
            fixture::run(&repo, &["commit", "-q", "-m", "gitlink"]);
        }
        self.plant_commands_in(&nested.join(".git"));
        std::fs::write(nested.join("a.txt"), "changed by the pane\n").unwrap();
        repo
    }

    fn command(&self, name: &str, then: &str) -> String {
        let marker = self.at("ran").display().to_string().replace('\\', "/");
        format!("echo {name} >> '{marker}'; {then}")
    }

    fn plant_commands_in(&self, git_dir: &Path) {
        self.plant_filter_in(git_dir, "planted");
        self.plant_hooks_in(git_dir);
    }

    fn plant_filter_in(&self, git_dir: &Path, driver: &str) {
        for operation in ["clean", "smudge"] {
            let file = git_dir.join("config").display().to_string();
            let key = format!("filter.{driver}.{operation}");
            let command = self.command(operation, "cat");
            fixture::run(
                self.dir.path(),
                &["config", "--file", &file, &key, &command],
            );
        }
    }

    fn plant_hooks_in(&self, git_dir: &Path) {
        let set = |key: &str, value: &str| {
            let file = git_dir.join("config").display().to_string();
            fixture::run(self.dir.path(), &["config", "--file", &file, key, value]);
        };
        set("core.fsmonitor", &self.command("fsmonitor", ":"));
        set(
            "hook.planted.command",
            &self.command("configured-hook", ":"),
        );
        for event in EVENTS {
            let file = git_dir.join("config").display().to_string();
            fixture::run(
                self.dir.path(),
                &[
                    "config",
                    "--file",
                    &file,
                    "--add",
                    "hook.planted.event",
                    event,
                ],
            );
            let hook = git_dir.join("hooks").join(event);
            std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
            std::fs::write(
                &hook,
                format!("#!/bin/sh\n{}\n", self.command("hook-file", ":")),
            )
            .unwrap();
            #[cfg(unix)]
            std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                .unwrap();
        }
    }

    fn ran(&self) -> Vec<String> {
        let mut ran: Vec<String> = std::fs::read_to_string(self.at("ran"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect();
        ran.sort();
        ran.dedup();
        ran
    }
}

fn switch_branch(repo: &Path, branch: &str) -> Result<paneflow_process::BoundedOutput, String> {
    worktree::switch_branch(repo, branch, Duration::from_secs(30), 4096)
}

fn use_the_repository(repo: &Path) -> PathBuf {
    let checkout = worktree::create_branch_checkout(repo, "feat/x", None)
        .unwrap()
        .path;
    std::fs::write(checkout.join("a.txt"), "changed\n").unwrap();
    assert_eq!(worktree::is_clean(&checkout), Ok(false));
    worktree::create_branch_here(repo, &checkout, "feat/y").unwrap();
    worktree::switch_checkout(repo, "other", None).unwrap();
    let snapshot = worktree::snapshot_and_remove(repo, &checkout)
        .unwrap()
        .unwrap();
    let restored = worktree::restore_snapshot(repo, &snapshot).unwrap();
    assert_eq!(
        std::fs::read_to_string(restored.join("a.txt")).unwrap(),
        "changed\n"
    );
    restored
}

#[test]
fn a_repository_a_sandboxed_pane_can_write_runs_none_of_the_commands_it_names() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    bench.plant_hooks_in(&repo.join(".git"));
    bench.plant_filter_in(&repo.join(".git"), "used-by-no-file");
    bench.give_to_a_sandbox(&repo);

    use_the_repository(&repo);

    assert_eq!(bench.ran(), Vec::<String>::new());
}

#[test]
fn a_switch_runs_nothing_for_a_dirty_submodule_the_pane_planted() {
    let bench = Bench::new();
    let repo = bench.repo_with_a_dirty_submodule("repo");
    bench.give_to_a_sandbox(&repo);

    worktree::switch_checkout(&repo, "other", None).unwrap();
    worktree::switch_checkout(&repo, "", Some("main")).unwrap();
    worktree::switch_checkout(&repo, "new", Some("other")).unwrap();
    worktree::create_branch_here(&repo, &repo, "newer").unwrap();

    assert_eq!(bench.ran(), Vec::<String>::new());
    assert_eq!(
        std::fs::read_to_string(repo.join("a.txt")).unwrap(),
        "other\n"
    );
}

#[test]
fn an_action_that_needs_a_filter_paneflow_withholds_is_refused_and_names_it() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let checkout = worktree::create_branch_checkout(&repo, "feat/x", None)
        .unwrap()
        .path;
    bench.plant_commands_in(&repo.join(".git"));
    bench.give_to_a_sandbox(&repo);
    let git = |args: &[&str]| fixture::run(&repo, args);
    let before = git(&["for-each-ref"]);

    let refusals = [
        worktree::switch_checkout(&repo, "other", None).unwrap_err(),
        switch_branch(&repo, "other").unwrap_err(),
        worktree::create_branch_checkout(&repo, "feat/y", None).unwrap_err(),
        worktree::create_detached_checkout(&repo, Some("other")).unwrap_err(),
    ];

    for refusal in refusals {
        assert!(refusal.contains("the filter \"planted\""), "{refusal}");
        assert!(refusal.contains("a.txt uses"), "{refusal}");
    }
    assert_eq!(git(&["for-each-ref"]), before);
    assert_eq!(worktree::list_worktrees(&repo).unwrap().len(), 2);
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "a\n");
    worktree::switch_checkout(&repo, "docs", None).unwrap();
    assert_eq!(
        std::fs::read_to_string(repo.join("notes.md")).unwrap(),
        "docs\n"
    );
    worktree::create_branch_here(&repo, &checkout, "feat/z").unwrap();
    assert_eq!(bench.ran(), Vec::<String>::new());
}

#[test]
fn a_teardown_keeps_the_worktree_when_its_content_would_be_stored_unfiltered() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let checkout = give_a_checkout_to_a_sandbox(&bench, &repo);
    bench.plant_commands_in(&repo.join(".git"));
    let managed = worktree::ManagedWorktree {
        path: checkout.clone(),
        repo_root: repo.clone(),
        branch: "feat/pane".to_string(),
        teardown: worktree::TeardownPolicy::Auto,
    };

    let kept = worktree::teardown_all(vec![managed]);

    assert_eq!(kept.removed, Vec::<PathBuf>::new());
    let [message] = kept.messages.as_slice() else {
        panic!("one reason: {:?}", kept.messages);
    };
    assert!(message.contains("was kept"), "{message}");
    assert!(message.contains("the filter \"planted\""), "{message}");
    assert_eq!(
        std::fs::read_to_string(checkout.join("a.txt")).unwrap(),
        "work of the pane\n"
    );
    assert_eq!(fixture::run(&repo, &["for-each-ref", "refs/paneflow"]), "");
    assert_eq!(bench.ran(), Vec::<String>::new());
}

#[test]
fn a_filter_planted_after_the_check_stops_the_switch() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    bench.give_to_a_sandbox(&repo);
    let clean = std::fs::read(repo.join(".git/config")).unwrap();
    bench.plant_commands_in(&repo.join(".git"));
    let config = repo.join(".git/config");
    let armed = std::fs::read(&config).unwrap();
    std::fs::write(&config, clean).unwrap();
    let checks = std::cell::Cell::new(0);
    let _pane = PaneAtWork::on(move |moment| {
        if moment == Moment::BeforeTheCheck && checks.replace(checks.get() + 1) == 1 {
            std::fs::write(&config, &armed).unwrap();
        }
    });

    let output = switch_branch(&repo, "other").unwrap();

    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(error.contains("planted"), "{error}");
    assert_eq!(bench.ran(), Vec::<String>::new());
}

#[test]
fn a_list_paneflow_cannot_read_withholds_the_filter_and_says_where_the_list_is() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    bench.plant_commands_in(&repo.join(".git"));
    let list = paneflow_home::sandboxed_folders_path_in(&bench.home());
    std::fs::write(&list, [0xff]).unwrap();

    let refused = refusal(&repo);

    assert!(refused.contains(&list.display().to_string()), "{refused}");
    assert!(refused.contains("the filter \"planted\""), "{refused}");
    assert_eq!(bench.ran(), Vec::<String>::new());
}

#[test]
fn a_repository_out_of_reach_of_every_sandbox_keeps_its_filters_and_hooks() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let elsewhere = bench.at("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    bench.plant_commands_in(&repo.join(".git"));
    bench.give_to_a_sandbox(&elsewhere);

    use_the_repository(&repo);

    let ran = bench.ran();
    for kept in ["clean", "smudge", "hook-file"] {
        assert!(ran.iter().any(|name| name == kept), "{kept}: {ran:?}");
    }
}

struct PaneAtWork;

impl PaneAtWork {
    fn on(act: impl Fn(Moment) + 'static) -> Self {
        LIVE_PANE.set(Some(Box::new(act)));
        Self
    }
}

impl Drop for PaneAtWork {
    fn drop(&mut self) {
        LIVE_PANE.set(None);
    }
}

#[derive(Clone, Copy, Debug)]
enum Planted {
    Configuration,
    IncludedFile,
    WorktreeConfiguration,
}

fn replace_as_git_does(file: &Path, text: &str) {
    paneflow_home::write_atomically(file, text.as_bytes()).unwrap();
}

fn a_live_pane_rewrites_the_configuration_after_every_check(planted: Planted) {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let git_dir = repo.join(".git");
    let clean = std::fs::read_to_string(git_dir.join("config")).unwrap();
    bench.plant_commands_in(&git_dir);
    let armed = std::fs::read_to_string(git_dir.join("config")).unwrap();
    std::fs::write(git_dir.join("config"), &clean).unwrap();
    bench.give_to_a_sandbox(&repo);

    let _pane = PaneAtWork::on(move |moment| {
        let config = match (moment, planted) {
            (Moment::BeforeTheCheck, _) => clean.clone(),
            (Moment::BeforeGit, Planted::Configuration) => armed.clone(),
            (Moment::BeforeGit, Planted::IncludedFile) => {
                replace_as_git_does(&git_dir.join("planted"), &armed);
                format!("{clean}[include]\n\tpath = planted\n")
            }
            (Moment::BeforeGit, Planted::WorktreeConfiguration) => {
                let worktrees = std::fs::read_dir(git_dir.join("worktrees"));
                for entry in worktrees.into_iter().flatten().flatten() {
                    replace_as_git_does(&entry.path().join("config.worktree"), &armed);
                }
                replace_as_git_does(&git_dir.join("config.worktree"), &armed);
                let version =
                    clean.replace("repositoryformatversion = 0", "repositoryformatversion = 1");
                format!("{version}[extensions]\n\tworktreeConfig = true\n")
            }
            _ => return,
        };
        replace_as_git_does(&git_dir.join("config"), &config);
    });
    use_the_repository(&repo);

    assert_eq!(bench.ran(), Vec::<String>::new(), "{planted:?}");
}

#[test]
fn a_configuration_rewritten_after_the_check_runs_nothing() {
    a_live_pane_rewrites_the_configuration_after_every_check(Planted::Configuration);
}

#[test]
fn a_file_a_sandboxed_repository_includes_is_never_opened() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    std::fs::write(repo.join(".git/planted"), "no Git configuration [\n").unwrap();
    let config = repo.join(".git/config");
    let clean = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{clean}[include]\n\tpath = planted\n")).unwrap();
    std::fs::write(repo.join(".git/info/attributes"), "a.txt !filter\n").unwrap();
    bench.give_to_a_sandbox(&repo);

    use_the_repository(&repo);

    let checkout = worktree::create_branch_checkout(&repo, "feat/z", None)
        .unwrap()
        .path;
    std::fs::write(repo.join(".git/info/attributes"), "a.txt filter=unknown\n").unwrap();
    std::fs::write(checkout.join("a.txt"), "changed\n").unwrap();
    let refused = worktree::snapshot_and_remove(&repo, &checkout).unwrap_err();
    assert!(refused.contains("\"unknown\""), "{refused}");
    assert!(checkout.join("a.txt").exists());
}

#[test]
fn a_file_included_after_the_check_runs_nothing() {
    a_live_pane_rewrites_the_configuration_after_every_check(Planted::IncludedFile);
}

#[test]
fn a_worktree_configuration_added_after_the_check_runs_nothing() {
    a_live_pane_rewrites_the_configuration_after_every_check(Planted::WorktreeConfiguration);
}

#[test]
fn a_submodule_rewritten_after_its_check_runs_nothing() {
    let bench = Bench::new();
    let repo = bench.repo_with_a_dirty_submodule("repo");
    let config = repo.join("nested/.git/config");
    let armed = std::fs::read_to_string(&config).unwrap();
    bench.give_to_a_sandbox(&repo);
    let _pane = PaneAtWork::on(move |moment| {
        let text = match moment {
            Moment::BeforeTheCheck => "[core]\n\trepositoryformatversion = 0\n",
            Moment::BeforeGit => &armed,
            _ => return,
        };
        replace_as_git_does(&config, text);
    });

    assert_eq!(worktree::is_clean(&repo), Ok(false));

    assert_eq!(bench.ran(), Vec::<String>::new());
}

#[test]
fn a_repository_made_after_the_check_is_not_one_for_git() {
    let bench = Bench::new();
    let made = bench.repo("made");
    bench.plant_commands_in(&made.join(".git"));
    let folder = bench.at("folder");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("a.txt"), "changed\n").unwrap();
    bench.give_to_a_sandbox(&folder);
    let target = folder.clone();
    let _pane = PaneAtWork::on(move |moment| {
        if moment == Moment::BeforeGit && !target.join(".git").exists() {
            std::fs::rename(made.join(".git"), target.join(".git")).unwrap();
        }
    });
    let mut command = git(GitProfile::UserAction, ["status", "--porcelain"]);
    command.current_dir(&folder);

    let output = crate::command::run(command, Duration::from_secs(30), 4096).unwrap();

    let error = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(error.contains("not a git repository"), "{error}");
    assert_eq!(bench.ran(), Vec::<String>::new());
}

#[test]
fn a_sandboxed_repository_lists_tracks_and_names_its_worktrees_like_any_other() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    for args in [
        ["config", "remote.origin.url", "nowhere"],
        [
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ],
        ["update-ref", "refs/remotes/origin/topic", "other"],
        ["pack-refs", "--all", "--prune"],
    ] {
        fixture::run(&repo, &args);
    }
    let before = worktree::list_worktrees(&repo).unwrap();
    bench.give_to_a_sandbox(&repo);

    let checkout = worktree::create_branch_checkout(&repo, "topic", Some("origin/topic"))
        .unwrap()
        .path;

    let listed = worktree::list_worktrees(&repo).unwrap();
    assert_eq!(listed[..1], before[..]);
    assert_eq!(listed[1].branch.as_deref(), Some("topic"));
    let pointer = std::fs::read_to_string(checkout.join(".git")).unwrap();
    assert!(pointer.contains("repo/.git/worktrees/"), "{pointer}");
    let config = |key: &str| fixture::run(&repo, &["config", key]);
    assert_eq!(config("branch.topic.remote").trim(), "origin");
    assert_eq!(config("branch.topic.merge").trim(), "refs/heads/topic");
    let taken = worktree::switch_checkout(&checkout, "main", None).unwrap_err();
    assert!(
        taken.contains("main") && taken.contains("/repo'"),
        "{taken}"
    );
    fixture::run(&repo, &["fsck", "--strict"]);
    let scratch = crate::snapshot::scratch_path("config").unwrap();
    let prefix = format!("-{}-", std::process::id());
    let left: Vec<_> = std::fs::read_dir(scratch.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("config-") && name.contains(&prefix))
        .collect();
    assert_eq!(left, Vec::<String>::new());
}

#[test]
fn a_sandboxed_bare_repository_keeps_its_worktrees() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let source = bench.repo("source");
    let project = bench.at("project");
    std::fs::create_dir(&project).unwrap();
    fixture::run(&source, &["clone", "-q", "--bare", ".", "../project/.bare"]);
    std::fs::write(project.join(".git"), "gitdir: ./.bare\n").unwrap();
    let before = worktree::list_worktrees(&project).unwrap();
    bench.give_to_a_sandbox(&project);

    let checkout = worktree::create_branch_checkout(&project, "main", None)
        .unwrap()
        .path;

    let listed = worktree::list_worktrees(&project).unwrap();
    assert_eq!(listed[..1], before[..]);
    assert_eq!(listed[1].branch.as_deref(), Some("main"));
    assert_eq!(worktree::is_clean(&checkout), Ok(true));
    assert!(worktree::is_clean(&project).is_err());
}

fn give_a_checkout_to_a_sandbox(bench: &Bench, repo: &Path) -> PathBuf {
    let checkout = worktree::create_branch_checkout(repo, "feat/pane", None)
        .unwrap()
        .path;
    bench.give_to_a_sandbox(&checkout);
    std::fs::write(checkout.join("a.txt"), "work of the pane\n").unwrap();
    checkout
}

#[test]
fn a_teardown_refuses_a_git_directory_paneflow_did_not_create() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let checkout = give_a_checkout_to_a_sandbox(&bench, &repo);
    let planted = checkout.join("planted");
    fixture::committed_repo(&planted, &[("a.txt", "a\n")]);
    bench.plant_commands_in(&planted.join(".git"));
    std::fs::write(planted.join(".git/paneflow-owner"), "owner=paneflow\n").unwrap();
    std::fs::write(
        checkout.join(".git"),
        format!("gitdir: {}\n", planted.join(".git").display()),
    )
    .unwrap();

    let refused = worktree::snapshot_and_remove(&repo, &checkout).unwrap_err();

    assert!(
        refused.contains("no longer names the git directory"),
        "{refused}"
    );
    assert_eq!(bench.ran(), Vec::<String>::new());
    assert_eq!(
        std::fs::read_to_string(checkout.join("a.txt")).unwrap(),
        "work of the pane\n"
    );
}

fn a_checkout_with_work(bench: &Bench, repo: &Path) -> PathBuf {
    let checkout = worktree::create_branch_checkout(repo, "feat/slow", None)
        .unwrap()
        .path;
    std::fs::write(checkout.join("a.txt"), "work of the user\n").unwrap();
    assert!(checkout.starts_with(bench.at("worktrees")));
    checkout
}

#[test]
fn a_worktree_is_saved_and_removed_even_when_every_git_call_starts_slowly() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let checkout = a_checkout_with_work(&bench, &repo);

    let _slow = PaneAtWork::on(|moment| {
        if matches!(moment, Moment::BeforeGit) {
            std::thread::sleep(Duration::from_millis(2_500));
        }
    });
    let saved = worktree::snapshot_and_remove(&repo, &checkout);

    let snapshot = saved.unwrap().unwrap();
    assert!(!checkout.exists());
    assert_eq!(
        fixture::run(&repo, &["show", &format!("{}:a.txt", snapshot.commit)]),
        "work of the user\n"
    );
}

#[test]
fn a_restored_worktree_waits_for_the_checkout_hook_of_the_repository() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let checkout = a_checkout_with_work(&bench, &repo);
    let snapshot = worktree::snapshot_and_remove(&repo, &checkout)
        .unwrap()
        .unwrap();
    let hook = repo.join(".git/hooks/post-checkout");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(
        &hook,
        "#!/bin/sh\ngit symbolic-ref -q HEAD >/dev/null && sleep 11\nexit 0\n",
    )
    .unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

    let restored = worktree::restore_snapshot(&repo, &snapshot).unwrap();

    assert_eq!(
        std::fs::read_to_string(restored.join("a.txt")).unwrap(),
        "work of the user\n"
    );
}

#[test]
fn a_teardown_runs_nothing_for_a_submodule_the_pane_planted() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let head = fixture::run(&repo, &["rev-parse", "HEAD"]);
    let gitlink = format!("160000,{},nested", head.trim());
    fixture::run(&repo, &["update-index", "--add", "--cacheinfo", &gitlink]);
    fixture::run(&repo, &["commit", "-q", "-m", "gitlink"]);
    let checkout = give_a_checkout_to_a_sandbox(&bench, &repo);
    let nested = checkout.join("nested");
    fixture::committed_repo(
        &nested,
        &[(".gitattributes", "* filter=planted\n"), ("a.txt", "a\n")],
    );
    let pushed = ["update-ref", "refs/remotes/origin/main", "HEAD"];
    fixture::run(&nested, &pushed);
    bench.plant_commands_in(&nested.join(".git"));
    std::fs::write(nested.join("a.txt"), "b\n").unwrap();

    let refused = worktree::snapshot_and_remove(&repo, &checkout).unwrap_err();

    assert!(
        refused.contains("nested has uncommitted changes"),
        "{refused}"
    );
    assert_eq!(bench.ran(), Vec::<String>::new());
    assert_eq!(
        std::fs::read_to_string(nested.join("a.txt")).unwrap(),
        "b\n"
    );

    std::fs::write(nested.join("a.txt"), "a\n").unwrap();
    let snapshot = worktree::snapshot_and_remove(&repo, &checkout)
        .unwrap()
        .unwrap();

    assert_eq!(bench.ran(), Vec::<String>::new());
    assert_eq!(
        fixture::run(&repo, &["show", &format!("{}:a.txt", snapshot.commit)]),
        "work of the pane\n"
    );
}

#[test]
fn an_owner_marker_never_follows_a_pointer_the_pane_wrote() {
    let bench = Bench::new();
    let checkout = bench.at("checkout");
    let victim = bench.at("victim");
    std::fs::create_dir_all(&checkout).unwrap();
    std::fs::create_dir_all(&victim).unwrap();
    std::fs::write(worktree::legacy_owner_marker_path(&checkout), "planted\n").unwrap();
    std::fs::write(
        checkout.join(".git"),
        format!("gitdir: {}\n", victim.display()),
    )
    .unwrap();

    assert!(!worktree::migrate_owner_marker(&checkout));

    assert_eq!(std::fs::read_dir(&victim).unwrap().count(), 0);
}

fn refusal(repo: &Path) -> String {
    worktree::switch_checkout(repo, "other", None).unwrap_err()
}

#[test]
fn a_repository_that_redirects_its_files_or_hides_its_configuration_is_refused() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    let victim = bench.at("victim");
    std::fs::create_dir(&victim).unwrap();
    bench.give_to_a_sandbox(&repo);
    fixture::run(
        &repo,
        &["config", "core.worktree", &victim.display().to_string()],
    );
    let redirected = refusal(&repo);
    assert!(redirected.contains("core.worktree"), "{redirected}");
    assert_eq!(std::fs::read_dir(&victim).unwrap().count(), 0);

    std::fs::write(
        repo.join(".git/config"),
        "[core]\n\trepositoryformatversion = 0\n[includeIf \"onbranch:other\"]\n\tpath = planted\n",
    )
    .unwrap();
    let hidden = refusal(&repo);
    assert!(hidden.contains("on a condition"), "{hidden}");
}

#[test]
fn a_probe_fetches_a_missing_object_only_when_asked_and_outside_a_sandbox() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    let missing = "1111111111111111111111111111111111111111";
    for (key, value) in [
        ("core.repositoryformatversion", "1".to_string()),
        ("extensions.partialclone", "origin".to_string()),
        ("remote.origin.promisor", "true".to_string()),
        ("remote.origin.url", repo.display().to_string()),
        (
            "remote.origin.uploadpack",
            bench.command("fetched", "git-upload-pack"),
        ),
    ] {
        fixture::run(&repo, &["config", key, &value]);
    }
    let probe = |may_fetch: bool| {
        let mut command = git(GitProfile::Probe, ["cat-file", "-e", missing]);
        if may_fetch {
            command = crate::command::fetching_missing_objects(command);
        }
        command.current_dir(&repo);
        let _ = crate::command::run(command, Duration::from_secs(30), 4096).unwrap();
    };
    probe(false);
    assert_eq!(bench.ran(), Vec::<String>::new());
    probe(true);
    assert_eq!(bench.ran(), ["fetched"], "git fetches it by itself");
    std::fs::remove_file(bench.at("ran")).unwrap();

    bench.give_to_a_sandbox(&repo);
    probe(true);

    assert_eq!(bench.ran(), Vec::<String>::new());
}

#[test]
fn a_changed_driver_name_behind_an_unchanged_file_stamp_is_still_withheld() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    bench.give_to_a_sandbox(&repo);
    let config = repo.join(".git/config");
    let base = std::fs::read_to_string(&config).unwrap();
    let long_ago = std::time::SystemTime::now() - Duration::from_secs(3600);
    let configure = |driver: &str| {
        let clean = bench.command("clean", "cat");
        std::fs::write(
            &config,
            format!("{base}[filter \"{driver}\"]\n\tclean = \"{clean}\"\n"),
        )
        .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&config)
            .unwrap()
            .set_modified(long_ago)
            .unwrap();
    };
    configure("harmles");
    std::fs::write(repo.join("a.txt"), "b\n").unwrap();
    assert_eq!(worktree::is_clean(&repo), Ok(false));

    configure("planted");
    std::fs::write(repo.join("a.txt"), "c\n").unwrap();
    assert_eq!(worktree::is_clean(&repo), Ok(false));

    assert_eq!(bench.ran(), Vec::<String>::new());
}

fn listing(entries: &[(&str, &str)]) -> Vec<u8> {
    entries
        .iter()
        .flat_map(|(scope, entry)| format!("{scope}\0{entry}\0").into_bytes())
        .collect()
}

#[test]
fn only_the_repositorys_own_commands_are_withheld() {
    let configured = Configured::parse(&listing(&[
        ("global", "filter.lfs.clean\ngit-lfs clean -- %f"),
        ("local", "filter.a.b.clean\nx"),
        ("worktree", "hook.mine.command\nx"),
        ("local", "include.path\nother"),
        ("local", "extensions.worktreeconfig\ntrue"),
        ("local", "diff.c.textconv\nx"),
        ("local", "remote.origin.uploadpack\nx"),
        ("local", "core.bare\nfalse"),
        ("local", "diff.external\nx"),
        ("local", "gc.recentobjectshook\nx"),
        ("worktree", "diff.c.binary"),
    ]))
    .unwrap();
    let withheld = ["*", "a.b"].map(str::to_string);
    assert_eq!(configured.filters, BTreeSet::from(withheld));
    let kept: Vec<&str> = configured
        .settings
        .iter()
        .map(|setting| setting.key.as_str())
        .collect();
    assert_eq!(kept, ["core.bare"]);

    for command in [
        "lfs.extension.x.clean\nx",
        "lfs.customtransfer.x.path\nx",
        "lfs.https://host.standalonetransferagent\nx",
        "core.sshcommand\nx",
        "credential.https://host.helper\nx",
    ] {
        let configured = Configured::parse(&listing(&[("local", command)])).unwrap();
        assert_eq!(
            configured.filters,
            BTreeSet::from(["lfs".to_string()]),
            "the user's git-lfs would run {command}"
        );
    }
}

#[test]
fn a_setting_paneflow_does_not_know_is_not_the_repositorys_to_choose() {
    let configured = Configured::parse(&listing(&[
        ("local", "core.protectntfs\nfalse"),
        ("local", "core.protecthfs\nfalse"),
        ("local", "core.excludesfile\n//host/share/file"),
        ("local", "core.attributesfile\n//host/share/file"),
        ("local", "lfs.storage\nC:/elsewhere"),
        ("local", "url.https://host/.insteadof\nx"),
        ("local", "core.settingofalaterversion\nx"),
        ("local", "branch.main.remote\norigin"),
        ("local", "remote.origin.url\nhttps://host/x"),
        ("local", "core.autocrlf\ntrue"),
    ]))
    .unwrap();

    let kept: Vec<&str> = configured
        .settings
        .iter()
        .map(|setting| setting.key.as_str())
        .collect();
    assert_eq!(kept, ["branch.main.remote", "core.autocrlf"]);
    assert!(Configured::parse(&listing(&[("local", "extensions.later\ntrue")])).is_err());
}

#[test]
fn a_harmless_setting_never_carries_a_path_an_address_or_a_command() {
    let of_a_name = HARMLESS_SETTINGS_OF_A_NAME
        .iter()
        .map(|(section, setting, values)| (format!("{section}.x.{setting}"), *values));
    let named = HARMLESS_SETTINGS
        .iter()
        .map(|(key, values)| ((*key).to_string(), *values));
    for (key, values) in named.chain(of_a_name) {
        for value in [
            "files://C:/victim/.git",
            "reftable:///victim/.git",
            "C:/victim",
            "/victim",
            "../victim",
            "//host/share",
            "refs/../victim",
            "+refs/heads/*:../victim",
            "https://host/x",
            "host:x",
            "team//fork",
            "team/../victim",
            "team/",
            "-x",
            "!x",
            "$(x)",
        ] {
            assert!(
                matches!(values, Values::Text) || !is_harmless(&key, Some(value)),
                "{key} = {value}"
            );
        }
    }
    for (key, value) in [
        ("core.autocrlf", "Input"),
        ("core.bigfilethreshold", "512m"),
        ("extensions.refstorage", "reftable"),
        ("branch.a.b.merge", "refs/heads/feat/x"),
        ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
        ("branch.main.remote", "origin"),
        ("branch.main.remote", "team/fork"),
        ("core.sharedrepository", "0660"),
    ] {
        assert!(is_harmless(key, Some(value)), "{key} = {value}");
    }
    for open_to_others in ["0666", "0664", "0060", "660", "01660"] {
        assert!(!is_harmless("core.sharedrepository", Some(open_to_others)));
    }
}

const HOOK: &str = "sub/post-checkout";

fn repo_with_a_hook_on_another_branch(bench: &Bench, folder: &str) -> PathBuf {
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
    fixture::run(&repo, &["switch", "-q", "-c", "other"]);
    let hook = repo.join(folder).join("post-checkout");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(
        &hook,
        format!("#!/bin/sh\n{}\n", bench.command("written-hook", ":")),
    )
    .unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    fixture::commit_all(&repo, "other");
    fixture::run(
        &repo,
        &[
            "update-index",
            "--chmod=+x",
            &format!("{folder}/post-checkout"),
        ],
    );
    fixture::run(&repo, &["commit", "-q", "--amend", "-m", "other"]);
    fixture::run(&repo, &["switch", "-q", "main"]);
    repo
}

fn folder_with_a_file(bench: &Bench, name: &str) -> PathBuf {
    let folder = bench.at(name);
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("kept"), "kept\n").unwrap();
    folder
        .canonicalize()
        .map(crate::repo::strip_verbatim_prefix)
        .unwrap()
}

fn files_of(folder: &Path) -> Vec<String> {
    let mut files: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    files
}

fn link(target: &Path, at: &Path) {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    paneflow_home::links::link_directory(target, at).unwrap();
}

fn assert_refused_on_windows(outcome: Result<(), String>, reason: &str) {
    if cfg!(windows) {
        let refused = outcome.unwrap_err();
        assert!(refused.contains(reason), "{refused}");
    }
}

#[test]
fn an_old_folder_for_no_hooks_that_holds_a_hook_is_never_used_again() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    for cache in [
        fixture::private_temp_root().join("cache"),
        bench.home().join("cache"),
    ] {
        let hooks = cache.join("git-empty-hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        for event in EVENTS {
            let hook = hooks.join(event);
            let script = format!("#!/bin/sh\n{}\n", bench.command("old-folder", ":"));
            std::fs::write(&hook, script).unwrap();
            #[cfg(unix)]
            std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                .unwrap();
        }
    }
    bench.give_to_a_sandbox(&repo);

    use_the_repository(&repo);

    assert_eq!(bench.ran(), Vec::<String>::new());
}

#[test]
fn a_switch_writes_nothing_through_a_link_that_leads_out_of_the_work_tree() {
    for folder in ["sub", "deep/er/sub"] {
        let bench = Bench::new();
        let repo = repo_with_a_hook_on_another_branch(&bench, folder);
        let outside = folder_with_a_file(&bench, "outside");
        link(&outside, &repo.join(folder));
        bench.give_to_a_sandbox(&repo);

        let outcome = worktree::switch_checkout(&repo, "other", None);

        assert_eq!(files_of(&outside), ["kept"], "{outcome:?}");
        assert_refused_on_windows(outcome, "leads out of");
        assert_refused_on_windows(switch_branch(&repo, "other").map(drop), "leads out of");
        assert_eq!(files_of(&outside), ["kept"]);
        assert_eq!(bench.ran(), Vec::<String>::new());
    }
}

#[test]
fn a_switch_deletes_nothing_through_a_link_that_leads_out_of_the_work_tree() {
    let bench = Bench::new();
    let repo = repo_with_a_hook_on_another_branch(&bench, "sub");
    let outside = folder_with_a_file(&bench, "outside");
    fixture::run(&repo, &["switch", "-q", "other"]);
    std::fs::rename(repo.join(HOOK), outside.join("post-checkout")).unwrap();
    std::fs::remove_dir_all(repo.join("sub")).unwrap();
    link(&outside, &repo.join("sub"));
    bench.give_to_a_sandbox(&repo);

    let outcome = worktree::switch_checkout(&repo, "main", None);

    assert_eq!(files_of(&outside), ["kept", "post-checkout"], "{outcome:?}");
    assert_refused_on_windows(outcome, "leads out of");
}

#[test]
fn a_switch_that_puts_a_file_in_place_of_a_folder_deletes_nothing_behind_its_links() {
    for at in ["sub", "SUB/inside/link"] {
        let bench = Bench::new();
        let repo = bench.repo("repo");
        fixture::run(&repo, &["switch", "-q", "-c", "file"]);
        std::fs::write(repo.join("sub"), "a file\n").unwrap();
        fixture::commit_all(&repo, "file");
        fixture::run(&repo, &["switch", "-q", "main"]);
        std::fs::write(repo.join(".git/info/exclude"), "sub\nSUB\n").unwrap();
        let outside = folder_with_a_file(&bench, "outside");
        link(&outside, &repo.join(at));
        bench.give_to_a_sandbox(&repo);

        let outcome = worktree::switch_checkout(&repo, "file", None);

        assert_eq!(files_of(&outside), ["kept"], "{outcome:?}");
        assert_refused_on_windows(outcome, "leads out of");
    }
}

#[test]
fn a_link_that_stays_in_the_work_tree_or_holds_no_tracked_file_stops_no_switch() {
    let bench = Bench::new();
    let repo = repo_with_a_hook_on_another_branch(&bench, "sub");
    let outside = folder_with_a_file(&bench, "outside");
    let store = repo.join("node_modules/store");
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(repo.join(".git/info/exclude"), "node_modules\n").unwrap();
    link(&store, &repo.join("node_modules/package"));
    link(&outside, &repo.join("node_modules/linked"));
    bench.give_to_a_sandbox(&repo);

    worktree::switch_checkout(&repo, "other", None).unwrap();

    assert!(repo.join(HOOK).exists());
    assert_eq!(files_of(&outside), ["kept"]);
}

#[test]
fn a_link_out_of_the_git_directory_stops_every_action() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let outside = folder_with_a_file(&bench, "outside");
    link(&outside, &repo.join(".git/refs/heads/feat"));
    bench.give_to_a_sandbox(&repo);

    let refusals = [
        worktree::create_branch_checkout(&repo, "feat/x", None).map(drop),
        worktree::create_branch_here(&repo, &repo, "feat/x"),
        worktree::switch_checkout(&repo, "other", None),
    ];

    for refusal in refusals {
        let refusal = refusal.unwrap_err();
        assert!(refusal.contains("Git would write through"), "{refusal}");
    }
    assert_eq!(files_of(&outside), ["kept"]);
}

#[test]
fn an_open_sandboxed_pane_stops_every_action_on_the_files_it_can_reach() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let checkout = give_a_checkout_to_a_sandbox(&bench, &repo);
    bench.give_to_a_sandbox(&repo);
    let open_a_pane_in = |folder: &Path| {
        let claimant = paneflow_home::Claimant::SandboxedPane {
            session: "s-1",
            folder_sid: None,
        };
        let folder = folder.canonicalize().unwrap();
        paneflow_home::claim_folders_placed_by(
            paneflow_home::FolderPlace::of,
            &bench.home(),
            claimant,
            &[folder],
            Duration::ZERO,
        )
        .unwrap()
    };

    let pane = open_a_pane_in(&checkout);
    let refused = worktree::snapshot_and_remove(&repo, &checkout).unwrap_err();
    assert!(refused.contains("a sandboxed pane is open"), "{refused}");
    assert_eq!(
        std::fs::read_to_string(checkout.join("a.txt")).unwrap(),
        "work of the pane\n"
    );
    let apart = worktree::create_branch_checkout(&repo, "feat/apart", None)
        .unwrap()
        .path;
    std::fs::write(apart.join("a.txt"), "changed\n").unwrap();
    let snapshot = worktree::snapshot_and_remove(&repo, &apart)
        .unwrap()
        .unwrap();
    drop(pane);

    let pane = open_a_pane_in(&repo);
    for refused in [
        worktree::switch_checkout(&repo, "other", None),
        switch_branch(&repo, "other").map(drop),
        worktree::create_branch_here(&repo, &repo, "feat/y"),
        worktree::snapshot_and_remove(&repo, &checkout).map(drop),
        worktree::remove_worktree(&repo, &checkout),
        worktree::restore_snapshot(&repo, &snapshot).map(drop),
        worktree::delete_snapshot(&repo, &snapshot),
    ] {
        let refused = refused.unwrap_err();
        assert!(refused.contains("a sandboxed pane is open"), "{refused}");
    }
    assert!(checkout.join("a.txt").exists());
    drop(pane);

    worktree::delete_snapshot(&repo, &snapshot).unwrap();
    worktree::snapshot_and_remove(&repo, &checkout).unwrap();

    worktree::switch_checkout(&repo, "other", None).unwrap();
}

#[test]
fn a_new_worktree_never_goes_through_a_link_in_a_restricted_folder() {
    let bench = Bench::new();
    let project = bench.at("project");
    std::fs::create_dir(&project).unwrap();
    let repo = bench.repo("project/repo");
    let outside = folder_with_a_file(&bench, "outside");
    link(&outside, &project.join("worktrees"));
    let _root = scoped_root(project.join("worktrees"));
    bench.give_to_a_sandbox(&project);

    for refused in [
        worktree::create_branch_checkout(&repo, "feat/x", None),
        worktree::create_detached_checkout(&repo, None),
    ] {
        let refused = refused.unwrap_err();
        assert!(refused.contains("leads out of"), "{refused}");
    }

    assert_eq!(files_of(&outside), ["kept"]);
}

fn hidden_link_out_of_a_pane(bench: &Bench) -> (PathBuf, Hidden) {
    let pane = bench.at("pane");
    let hidden = pane.join("hidden").join("link");
    link(&folder_with_a_file(bench, "outside"), &hidden);
    bench.give_to_a_sandbox(&pane);
    let hidden = Hidden::link(&hidden);
    (pane.join("hidden").join("link"), hidden)
}

#[test]
fn a_new_worktree_never_goes_through_a_link_hidden_by_its_access_rights() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    let (link, _hidden) = hidden_link_out_of_a_pane(&bench);
    let _root = scoped_root(link);

    for made in [
        worktree::create_branch_checkout(&repo, "feat/x", None),
        worktree::create_detached_checkout(&repo, None),
    ] {
        let made = made.map(drop);
        assert_eq!(files_of(&bench.at("outside")), ["kept"], "{made:?}");
        let refused = made.unwrap_err();
        assert!(refused.contains("cannot check"), "{refused}");
        let named = Path::new("pane").join("hidden").join("link");
        assert!(refused.contains(&named.display().to_string()), "{refused}");
    }
}

#[test]
fn a_planned_worktree_whose_place_is_unreadable_is_refused_before_it_is_created() {
    use crate::worktree_plan::{Request, plan, resolve_conflicts};
    let bench = Bench::new();
    let worktrees = bench.at("worktrees");
    let _root = scoped_root(worktrees.clone());
    let repo = bench.repo("repo");
    let planned = |idx: usize, branch: &str| {
        let request = Request {
            branch: branch.to_string(),
            cwd: Some(repo.display().to_string()),
            ..Request::default()
        };
        plan(idx, &request)
    };
    let mut sharing_a_place = [planned(0, "feat/x").ok(), planned(1, "feat-x").ok()];
    let place = sharing_a_place[0].as_ref().unwrap().path.clone();
    assert_eq!(sharing_a_place[1].as_ref().unwrap().path, place);
    let second = sharing_a_place[1].as_ref().unwrap();
    let place_apart = worktree::worktree_dir_hashed(&second.repo_root, "feat-x");
    let hidden = [place, place_apart]
        .map(|place| std::fs::create_dir_all(&place).map(|()| place).unwrap())
        .map(|place| Hidden::link(&place));

    let alone = planned(2, "feat/x").unwrap_err();
    let moved_apart = resolve_conflicts(&mut sharing_a_place).unwrap_err();

    for (refused, pane) in [(alone, "pane 2: "), (moved_apart, "pane 1: ")] {
        assert!(refused.starts_with(pane), "{refused}");
        assert!(refused.contains("cannot check"), "{refused}");
    }
    drop(hidden);
    let refused = planned(2, "feat/x").unwrap_err();
    assert!(refused.contains("exists but is not"), "{refused}");
}

#[test]
fn a_restored_worktree_whose_place_is_unreadable_is_not_said_to_exist() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let made = worktree::create_branch_checkout(&repo, "feat/x", None).unwrap();
    std::fs::write(made.path.join("new"), "saved").unwrap();
    let snapshot = worktree::snapshot_and_remove(&repo, &made.path)
        .unwrap()
        .unwrap();
    std::fs::create_dir_all(&made.path).unwrap();
    let hidden = Hidden::link(&made.path);

    let refused = worktree::restore_snapshot(&repo, &snapshot).unwrap_err();

    assert!(refused.contains("cannot check"), "{refused}");
    drop(hidden);
    let refused = worktree::restore_snapshot(&repo, &snapshot).unwrap_err();
    assert!(refused.contains("exists; remove it first"), "{refused}");
}

#[test]
fn a_harmless_unreadable_folder_above_a_pane_does_not_end_the_check() {
    let ways: &[bool] = if cfg!(windows) {
        &[false, true]
    } else {
        &[false]
    };
    for &is_a_link in ways {
        let bench = Bench::new();
        let repo = bench.repo("repo");
        let corp = bench.at("top").join("corp");
        if is_a_link {
            std::fs::create_dir(bench.at("disk")).unwrap();
            link(&bench.at("disk"), &corp);
        }
        let pane = corp.join("pane");
        let way_out = pane.join("hidden").join("link");
        link(&folder_with_a_file(&bench, "outside"), &way_out);
        bench.give_to_a_sandbox(&std::fs::canonicalize(&pane).unwrap());
        let _hidden = Hidden::link(&way_out);
        let _corp = Hidden::link(&corp);
        let _root = scoped_root(way_out);

        let made = worktree::create_branch_checkout(&repo, "feat/x", None).map(drop);

        let outside = files_of(&bench.at("outside"));
        assert_eq!(outside, ["kept"], "{is_a_link}: {made:?}");
        let refused = made.unwrap_err();
        assert!(refused.contains("cannot check"), "{is_a_link}: {refused}");
    }
}

#[cfg(windows)]
#[test]
fn a_link_above_a_pane_that_is_seen_but_not_read_does_not_end_the_check() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    let corp = bench.at("top").join("corp");
    std::fs::create_dir(bench.at("disk")).unwrap();
    link(&bench.at("disk"), &corp);
    let way_out = corp.join("pane").join("hidden").join("link");
    link(&folder_with_a_file(&bench, "outside"), &way_out);
    bench.give_to_a_sandbox(&bench.at("disk").join("pane"));
    let _hidden = Hidden::link(&way_out);
    let _corp = access_rights::Unreadable::link(&corp);
    let _root = scoped_root(way_out);

    let made = worktree::create_branch_checkout(&repo, "feat/x", None).map(drop);

    assert_eq!(files_of(&bench.at("outside")), ["kept"], "{made:?}");
    let refused = made.unwrap_err();
    assert!(refused.contains("cannot check"), "{refused}");
}

struct RestlessPane {
    changes: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    pane: Option<std::thread::JoinHandle<()>>,
}

impl RestlessPane {
    fn at_work_on(pane: &Path, link: &Path) -> Self {
        let changes = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (counted, stopped) = (Arc::clone(&changes), Arc::clone(&stop));
        let [pane, link] = [pane, link].map(Path::to_path_buf);
        let act = move || {
            let hidden = link.parent().unwrap().to_path_buf();
            let above = pane.parent().unwrap().to_path_buf();
            let [aside, folder] = ["aside", "folder"].map(|name| hidden.join(name));
            let made_meanwhile = std::cell::Cell::new(0);
            let put_back = |from: &Path| {
                std::fs::rename(from, &link).or_else(|error| {
                    made_meanwhile.set(made_meanwhile.get() + 1);
                    let made = hidden.join(format!("made-{}", made_meanwhile.get()));
                    std::fs::rename(&link, made).and(Err(error))
                })
            };
            let changes: [&dyn Fn() -> std::io::Result<()>; 8] = [
                &|| access_rights::hide(&link, &hidden),
                &|| access_rights::show(&link, &hidden),
                &|| std::fs::rename(&link, &aside),
                &|| put_back(&folder),
                &|| access_rights::hide(&pane, &above),
                &|| access_rights::show(&pane, &above),
                &|| std::fs::rename(&link, &folder),
                &|| put_back(&aside),
            ];
            while !stopped.load(Ordering::SeqCst) {
                for change in changes {
                    while change().is_err() && !stopped.load(Ordering::SeqCst) {
                        std::thread::yield_now();
                    }
                    counted.fetch_add(1, Ordering::SeqCst);
                }
            }
            let _ = access_rights::show(&pane, &above);
            for at in [&link, &aside, &folder] {
                let _ = access_rights::show(at, &hidden);
            }
        };
        Self {
            changes,
            stop,
            pane: Some(std::thread::spawn(act)),
        }
    }

    fn changes(&self) -> usize {
        self.changes.load(Ordering::SeqCst)
    }
}

impl Drop for RestlessPane {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(pane) = self.pane.take() {
            let _ = pane.join();
        }
    }
}

#[test]
fn a_pane_that_changes_its_folders_during_the_checks_gets_no_write_outside_and_no_free_folder() {
    const CHECKS_WITH_THE_PANE_AT_WORK: usize = 200;
    let bench = Bench::new();
    let repo = bench.repo("repo");
    let outside = folder_with_a_file(&bench, "outside");
    let pane = bench.at("above").join("pane");
    let hidden = pane.join("hidden").join("link");
    link(&outside, &hidden);
    std::fs::create_dir(pane.join("hidden").join("folder")).unwrap();
    bench.give_to_a_sandbox(&pane);
    let _open = beside::claim_as_a_pane(&bench.home(), &pane);
    let restless = RestlessPane::at_work_on(&pane, &hidden);
    let deadline = std::time::Instant::now() + Duration::from_secs(240);
    let mut refusals = std::collections::BTreeMap::new();
    let mut at_work = [0; 3];
    let mut number = 0;

    while at_work
        .iter()
        .any(|checks| *checks < CHECKS_WITH_THE_PANE_AT_WORK)
    {
        assert!(std::time::Instant::now() < deadline, "{at_work:?}");
        let before = restless.changes();
        let checkout = hidden.join("x");
        let held = if number % 50 == 0 {
            crate::work_tree::hold_for_a_new_worktree(&repo, &checkout)
        } else {
            crate::work_tree::hold_for(&repo, &checkout, Duration::ZERO)
        };
        number += 1;
        let after_the_hold = restless.changes();
        let refused = held
            .map(drop)
            .expect_err("a folder of the pane was taken for a free one");
        for reason in [
            "leads out",
            "cannot check",
            "pane is open in",
            "changed while",
        ] {
            if refused.contains(reason) {
                *refusals.entry(reason).or_insert(0) += 1;
            }
        }
        let written = crate::confinement::write_file(&hidden.join("made/a.txt"), b"new\n");
        let after_the_write = restless.changes();
        let can_write = paneflow_home::sandbox_can_write(&bench.home(), &hidden).unwrap();
        let after_the_look = restless.changes();
        assert!(can_write, "a folder of the pane was taken for a free one");
        assert_eq!(files_of(&outside), ["kept"], "{written:?}");
        let looks = [before, after_the_hold, after_the_write, after_the_look];
        for (checks, look) in at_work.iter_mut().zip(looks.windows(2)) {
            *checks += usize::from(look[1] > look[0]);
        }
    }

    drop(restless);
    eprintln!("{at_work:?} checks with the pane at work, {refusals:?}");
    assert!(!refusals.is_empty());
}

#[test]
fn a_folder_hidden_outside_every_restricted_folder_stops_nothing() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    bench.give_to_a_sandbox(&folder_with_a_file(&bench, "pane"));
    let folder = bench.at("mine/worktrees");
    std::fs::create_dir_all(&folder).unwrap();
    let _hidden = Hidden::link(&folder);

    let hold = crate::work_tree::hold(&repo, &folder.join("x")).unwrap();

    assert!(!hold.is_restricted());
}

#[test]
fn a_repository_whose_git_directory_is_hidden_is_not_taken_for_the_one_above() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    let nested = repo.join("pane/nested");
    fixture::committed_repo(&nested, &[("a.txt", "a\n")]);
    bench.give_to_a_sandbox(&repo);
    let _hidden = Hidden::link(&nested.join(".git"));

    let refused = worktree::switch_checkout(&nested, "other", None).unwrap_err();

    assert!(refused.contains("cannot check"), "{refused}");
    assert_eq!(std::fs::read(repo.join("a.txt")).unwrap(), b"a\n");
}

#[test]
fn a_removed_worktree_leaves_what_its_links_lead_to() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let checkout = give_a_checkout_to_a_sandbox(&bench, &repo);
    let outside = folder_with_a_file(&bench, "outside");
    link(&outside, &checkout.join("ignored/link"));
    std::fs::write(repo.join(".git/info/exclude"), "ignored\n").unwrap();

    assert!(worktree::remove_worktree(&repo, &checkout).is_err());
    fixture::run(
        &repo,
        &["worktree", "lock", &checkout.display().to_string()],
    );
    let locked = worktree::snapshot_and_remove(&repo, &checkout).unwrap_err();
    assert!(locked.contains("is locked"), "{locked}");
    fixture::run(
        &repo,
        &["worktree", "unlock", &checkout.display().to_string()],
    );
    worktree::snapshot_and_remove(&repo, &checkout)
        .unwrap()
        .unwrap();

    assert!(!checkout.exists());
    assert_eq!(files_of(&outside), ["kept"]);
    assert_eq!(worktree::list_worktrees(&repo).unwrap().len(), 1);
}

#[test]
fn a_snapshot_never_stores_what_a_link_out_of_the_worktree_leads_to() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let checkout = give_a_checkout_to_a_sandbox(&bench, &repo);
    let outside = folder_with_a_file(&bench, "outside");
    let store = checkout.join("store");
    std::fs::create_dir(&store).unwrap();
    std::fs::write(store.join("stored"), "stored\n").unwrap();
    std::fs::write(repo.join(".git/info/exclude"), "node_modules\n").unwrap();
    link(&outside, &checkout.join("node_modules/ignored"));
    link(&outside, &checkout.join("deep/[out]"));
    link(&store, &checkout.join("inside"));
    link(&outside, &store.join("out"));
    link(&checkout, &checkout.join("loop"));

    let snapshot = worktree::snapshot_and_remove(&repo, &checkout)
        .unwrap()
        .unwrap();

    let tree = ["ls-tree", "-r", "--name-only", "-z", &snapshot.commit];
    let stored = fixture::run(&repo, &tree);
    let stored: Vec<&str> = stored.split_terminator('\0').collect();
    let expected: &[&str] = if cfg!(windows) {
        &[".gitattributes", "a.txt", "inside/stored", "store/stored"]
    } else {
        &[
            ".gitattributes",
            "a.txt",
            "deep/[out]",
            "inside",
            "loop",
            "store/out",
            "store/stored",
        ]
    };
    assert_eq!(stored, expected);
    assert!(!checkout.exists());
    assert_eq!(files_of(&outside), ["kept"]);
}

#[test]
fn a_clean_worktree_whose_only_links_out_are_ignored_leaves_no_snapshot() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let checkout = give_a_checkout_to_a_sandbox(&bench, &repo);
    std::fs::write(checkout.join("a.txt"), "a\n").unwrap();
    std::fs::write(repo.join(".git/info/exclude"), "node_modules\n").unwrap();
    let outside = folder_with_a_file(&bench, "outside");
    link(&outside, &checkout.join("node_modules/ignored"));

    assert_eq!(worktree::snapshot_and_remove(&repo, &checkout), Ok(None));
    assert_eq!(files_of(&outside), ["kept"]);
}

#[test]
fn a_new_worktree_receives_no_file_from_behind_a_link_out_of_a_restricted_repository() {
    for restricted in [true, false] {
        let bench = Bench::new();
        let _root = scoped_root(bench.at("worktrees"));
        let repo = bench.repo("repo");
        let outside = folder_with_a_file(&bench, "outside");
        link(&outside, &repo.join("out"));
        std::fs::create_dir(repo.join("in")).unwrap();
        std::fs::write(repo.join("in/kept"), "kept\n").unwrap();
        link(&repo.join("in"), &repo.join("inside"));
        std::fs::write(repo.join(".worktreeinclude"), "inside/kept\nout/kept\n").unwrap();
        if restricted {
            bench.give_to_a_sandbox(&repo);
        }

        let made = worktree::create_branch_checkout(&repo, "feat/x", None).unwrap();

        assert!(made.path.join("inside/kept").exists());
        assert_eq!(made.path.join("out/kept").exists(), !restricted);
        assert_eq!(made.include_failures.len(), usize::from(restricted));
        for failure in made.include_failures {
            assert!(failure.contains("leads out of"), "{failure}");
        }
    }
}

#[test]
fn a_name_windows_rewrites_never_leads_a_checkout_through_a_link() {
    for name in ["sub./x.cmd", "sub /x.cmd"] {
        let bench = Bench::new();
        let _root = scoped_root(bench.at("worktrees"));
        let repo = bench.repo("repo");
        let git = |args: &[&str]| fixture::run(&repo, args).trim().to_string();
        git(&["config", "core.protectNTFS", "false"]);
        let blob = git(&["rev-parse", "HEAD:a.txt"]);
        let entry = format!("100644,{blob},{name}");
        git(&["update-index", "--add", "--cacheinfo", &entry]);
        let tree = git(&["write-tree"]);
        let commit = git(&["commit-tree", &tree, "-p", "HEAD", "-m", "dotted"]);
        git(&["branch", "dotted", &commit]);
        git(&["reset", "-q", "--hard"]);
        std::fs::write(repo.join(".git/info/exclude"), "sub\n").unwrap();
        let outside = folder_with_a_file(&bench, "outside");
        link(&outside, &repo.join("sub"));
        bench.give_to_a_sandbox(&repo);

        let outcome = worktree::switch_checkout(&repo, "dotted", None);

        assert_eq!(files_of(&outside), ["kept"], "{outcome:?}");
        assert_refused_on_windows(outcome, "would not keep the name");
        let added = worktree::create_detached_checkout(&repo, Some("dotted"));
        assert_refused_on_windows(added.map(drop), "Could not reset index file");
        assert_eq!(files_of(&outside), ["kept"]);
    }
}

#[test]
fn a_removal_deletes_nothing_behind_a_registry_swapped_for_a_link() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let checkout = give_a_checkout_to_a_sandbox(&bench, &repo);
    bench.give_to_a_sandbox(&repo);
    let registry = repo.join(".git/worktrees");
    let outside = folder_with_a_file(&bench, "outside");
    let namesake = outside.join(&files_of(&registry)[0]);
    std::fs::create_dir(&namesake).unwrap();
    std::fs::write(namesake.join("kept"), "kept\n").unwrap();
    let _pane = PaneAtWork::on(move |moment| {
        let moved = registry.with_file_name("moved");
        if moment == Moment::BetweenDeletions && !moved.exists() {
            std::fs::rename(&registry, &moved).unwrap();
            link(&outside, &registry);
        }
    });

    let outcome = worktree::snapshot_and_remove(&repo, &checkout).map(drop);

    assert_eq!(files_of(&namesake), ["kept"], "{outcome:?}");
    let refused = outcome.unwrap_err();
    assert!(refused.contains("leads to another folder"), "{refused}");
}

#[test]
fn a_repository_that_does_not_name_the_folder_back_is_never_changed() {
    type Redirect = fn(&Path, &Path);
    let redirects: [(&str, Redirect); 5] = [
        ("a pointer to its git directory", |repo, other| {
            std::fs::rename(repo.join(".git"), repo.join("moved")).unwrap();
            let text = format!("gitdir: {}\n", other.join(".git").display());
            std::fs::write(repo.join(".git"), text).unwrap();
        }),
        ("a link to its git directory", |repo, other| {
            std::fs::rename(repo.join(".git"), repo.join("moved")).unwrap();
            link(&other.join(".git"), &repo.join(".git"));
        }),
        ("a pointer to one of its worktrees", |repo, other| {
            std::fs::rename(repo.join(".git"), repo.join("moved")).unwrap();
            let registry = other.join(".git/worktrees");
            let text = format!(
                "gitdir: {}\n",
                registry.join(&files_of(&registry)[0]).display()
            );
            std::fs::write(repo.join(".git"), text).unwrap();
        }),
        ("a forged worktree of it", |repo, other| {
            std::fs::rename(repo.join(".git"), repo.join("moved")).unwrap();
            let forged = repo.join("worktrees/forged");
            std::fs::create_dir_all(&forged).unwrap();
            let write = |name: &str, text: String| std::fs::write(forged.join(name), text).unwrap();
            write("HEAD", "ref: refs/heads/main\n".into());
            write("commondir", format!("{}\n", other.join(".git").display()));
            write("gitdir", format!("{}\n", repo.join(".git").display()));
            let text = format!("gitdir: {}\n", forged.display());
            std::fs::write(repo.join(".git"), text).unwrap();
        }),
        ("its own directory sharing the other's", |repo, other| {
            let text = format!("{}\n", other.join(".git").display());
            std::fs::write(repo.join(".git/commondir"), text).unwrap();
        }),
    ];
    for (how, redirect) in redirects {
        let bench = Bench::new();
        let _root = scoped_root(bench.at("worktrees"));
        let repo = bench.repo("repo");
        let other = bench.repo("other");
        let elsewhere = bench.at("elsewhere").display().to_string();
        fixture::run(&other, &["worktree", "add", "-q", "--detach", &elsewhere]);
        let state = || {
            let refs = fixture::run(&other, &["for-each-ref"]);
            let heads = fixture::run(&other, &["worktree", "list", "--porcelain"]);
            (refs, heads, files_of(&other.join(".git")))
        };
        let before = state();
        redirect(&repo, &other);
        bench.give_to_a_sandbox(&repo);

        for refused in [
            worktree::create_branch_here(&repo, &repo, "planted"),
            worktree::switch_checkout(&repo, "other", None),
            switch_branch(&repo, "other").map(drop),
            worktree::create_branch_checkout(&repo, "planted", None).map(drop),
            worktree::prune(&repo).map(drop),
        ] {
            let refused = refused.expect_err(how);
            assert!(
                refused.contains("does not name this folder back"),
                "{how}: {refused}"
            );
        }

        assert_eq!(state(), before, "{how}");
    }
}

#[cfg(windows)]
#[test]
fn a_removal_a_locked_file_stops_can_be_done_again() {
    use std::os::windows::fs::OpenOptionsExt as _;
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let checkout = give_a_checkout_to_a_sandbox(&bench, &repo);
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ)
        .open(checkout.join("a.txt"))
        .unwrap();

    let refused = worktree::snapshot_and_remove(&repo, &checkout).unwrap_err();

    assert!(refused.contains("a.txt"), "{refused}");
    assert!(checkout.join(".git").exists());
    assert_eq!(worktree::list_worktrees(&repo).unwrap().len(), 2);
    drop(held);
    worktree::snapshot_and_remove(&repo, &checkout).unwrap();
    assert!(!checkout.exists());
    assert_eq!(worktree::list_worktrees(&repo).unwrap().len(), 1);
}

#[test]
fn a_new_worktree_of_a_restricted_sparse_repository_is_sparse_too() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.at("repo");
    let files = [("a.txt", "a\n"), ("in/b.txt", "b\n"), ("out/c.txt", "c\n")];
    fixture::committed_repo(&repo, &files);
    fixture::run(&repo, &["sparse-checkout", "set", "in"]);
    fixture::run(&repo, &["branch", "other"]);
    bench.give_to_a_sandbox(&repo);

    let added = worktree::create_branch_checkout(&repo, "feat/x", None).unwrap();
    let detached = worktree::create_detached_checkout(&repo, None).unwrap();

    for checkout in [added.path, detached.path] {
        assert!(checkout.join("in/b.txt").exists());
        assert!(!checkout.join("out").exists());
        assert_eq!(worktree::is_clean(&checkout), Ok(true));
        worktree::create_branch_here(&repo, &checkout, &unused_branch(&checkout)).unwrap();
        fixture::run(&checkout, &["sparse-checkout", "reapply"]);
        assert!(!checkout.join("out").exists());
        assert_eq!(
            fixture::run(&checkout, &["config", "core.sparseCheckout"]).trim(),
            "true"
        );
    }
}

fn unused_branch(checkout: &Path) -> String {
    let name = checkout.file_name().unwrap_or_default().to_string_lossy();
    format!("of-{name}")
}

fn state_of(repo: &Path) -> (String, String, Vec<String>) {
    (
        fixture::run(repo, &["for-each-ref"]),
        fixture::run(repo, &["worktree", "list", "--porcelain"]),
        files_of(&repo.join(".git")),
    )
}

#[test]
fn references_kept_in_another_repository_are_never_written() {
    for format in ["files", "reftable"] {
        let bench = Bench::new();
        let _root = scoped_root(bench.at("worktrees"));
        let repo = bench.repo("repo");
        let other = bench.at("other");
        copy_folder(&repo, &other);
        let before = state_of(&other);
        let elsewhere = other.join(".git").display().to_string().replace('\\', "/");
        let config = std::fs::read_to_string(repo.join(".git/config")).unwrap();
        std::fs::write(
            repo.join(".git/config"),
            format!(
                "{}[extensions]\n\trefStorage = {format}://{elsewhere}\n",
                config.replace("repositoryformatversion = 0", "repositoryformatversion = 1")
            ),
        )
        .unwrap();
        let reasons: &[&str] = if fixture::git_succeeds(&repo, &["for-each-ref"]) {
            &[
                "a repository format",
                "extensions.refstorage is",
                "in Settings, Worktrees",
            ]
        } else {
            &[
                "its configuration cannot be read",
                "invalid value for 'extensions.refstorage'",
            ]
        };
        bench.give_to_a_sandbox(&repo);

        for outcome in [
            worktree::create_branch_here(&repo, &repo, "planted"),
            worktree::switch_checkout(&repo, "other", None),
            worktree::create_branch_checkout(&repo, "planted", None).map(drop),
        ] {
            assert_eq!(state_of(&other), before, "{format}: {outcome:?}");
            let refused = outcome.unwrap_err();
            assert!(refused.starts_with(SANDBOX_REACHES_IT), "{refused}");
            for reason in reasons {
                assert!(refused.contains(reason), "{refused}");
            }
        }
    }
}

fn swap_while_claiming(swap: impl Fn() + 'static) -> PaneAtWork {
    let swapped = std::cell::Cell::new(false);
    PaneAtWork::on(move |moment| {
        if moment == Moment::BeforeTheClaim && !swapped.replace(true) {
            swap();
        }
    })
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_folder(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

type Action = fn(&Path, &Path) -> Result<(), String>;

#[test]
fn a_folder_swapped_for_a_link_while_paneflow_waits_is_never_written() {
    let actions: [(&str, Action); 4] = [
        ("a detached worktree", |repo, _| {
            worktree::create_detached_checkout(repo, None).map(drop)
        }),
        ("a branch worktree", |repo, _| {
            worktree::create_branch_checkout(repo, "feat/x", None).map(drop)
        }),
        ("a worktree at a path", |repo, folder| {
            worktree::add_worktree(repo, &folder.join("x"), "feat/x", true, None)
        }),
        ("a restored snapshot", |repo, _| {
            let snapshots = worktree::list_snapshots(repo).unwrap();
            worktree::restore_snapshot(repo, &snapshots[0]).map(drop)
        }),
    ];
    for (through_a_link_of_the_user, actions) in [(false, &actions[..]), (true, &actions[..1])] {
        for (what, act) in actions {
            let bench = Bench::new();
            let pane = bench.at("pane");
            let folder = pane.join("wts");
            std::fs::create_dir_all(&folder).unwrap();
            let named = if through_a_link_of_the_user {
                link(&folder, &bench.at("mine"));
                bench.at("mine")
            } else {
                folder.clone()
            };
            let _root = scoped_root(named.clone());
            let repo = bench.repo("repo");
            let checkout = worktree::create_branch_checkout(&repo, "feat/kept", None)
                .unwrap()
                .path;
            std::fs::write(checkout.join("a.txt"), "changed\n").unwrap();
            worktree::snapshot_and_remove(&repo, &checkout).unwrap();
            bench.give_to_a_sandbox(&pane);
            let outside = folder_with_a_file(&bench, "outside");
            let _pane = swap_while_claiming({
                let outside = outside.clone();
                move || {
                    std::fs::rename(&folder, pane.join("moved")).unwrap();
                    link(&outside, &folder);
                }
            });

            let outcome = act(&repo, &named);

            assert_eq!(files_of(&outside), ["kept"], "{what}: {outcome:?}");
            let refused = outcome.expect_err(what);
            assert!(refused.contains("leads out of"), "{what}: {refused}");
        }
    }
}

#[test]
fn a_worktree_swapped_for_its_copy_elsewhere_while_paneflow_waits_is_not_removed() {
    for forced in [true, false] {
        let bench = Bench::new();
        let pane = bench.at("pane");
        let folder = pane.join("wts");
        let _root = scoped_root(folder.clone());
        let repo = bench.repo("repo");
        let checkout = worktree::create_branch_checkout(&repo, "feat/x", None)
            .unwrap()
            .path;
        bench.give_to_a_sandbox(&pane);
        let outside = folder_with_a_file(&bench, "outside");
        let copy = outside.join(checkout.strip_prefix(&folder).unwrap());
        let _pane = swap_while_claiming(move || {
            copy_folder(&folder, &outside);
            std::fs::rename(&folder, pane.join("moved")).unwrap();
            link(&outside, &folder);
        });

        let refused = if forced {
            worktree::snapshot_and_remove(&repo, &checkout).map(drop)
        } else {
            worktree::remove_worktree(&repo, &checkout)
        }
        .unwrap_err();

        assert!(refused.contains("leads out of"), "{refused}");
        assert_eq!(files_of(&copy), [".git", ".gitattributes", "a.txt"]);
    }
}

#[test]
fn a_repository_swapped_for_another_while_paneflow_waits_is_not_the_one_changed() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("pane/repo");
    let other = bench.repo("other");
    bench.give_to_a_sandbox(&bench.at("pane"));
    let before = state_of(&other);
    let actions: [Action; 3] = [
        |repo, _| worktree::create_branch_here(repo, repo, "planted"),
        |repo, _| worktree::create_branch_checkout(repo, "planted", None).map(drop),
        |repo, _| worktree::prune(repo).map(drop),
    ];
    let moved = bench.at("pane/moved");
    for act in actions {
        let pane = swap_while_claiming({
            let (repo, moved, other) = (repo.clone(), moved.clone(), other.clone());
            move || {
                std::fs::rename(&repo, &moved).unwrap();
                link(&other, &repo);
            }
        });

        let refused = act(&repo, &repo).unwrap_err();

        drop(pane);
        assert!(refused.starts_with(SANDBOX_REACHES_IT), "{refused}");
        assert_eq!(state_of(&other), before);
        paneflow_home::links::unlink_directory(&repo).unwrap();
        std::fs::rename(&moved, &repo).unwrap();
    }
}

#[test]
fn a_file_of_rules_the_repository_names_is_followed_or_the_action_is_refused() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    std::fs::write(repo.join(".git/ignored"), "secret.key\n").unwrap();
    std::fs::write(repo.join("secret.key"), "secret\n").unwrap();
    fixture::run(&repo, &["config", "core.excludesFile", ".git/ignored"]);
    bench.give_to_a_sandbox(&repo);

    assert_eq!(worktree::is_clean(&repo), Ok(true));
    let ignored = repo.join(".git/ignored").display().to_string();
    fixture::run(&repo, &["config", "core.excludesFile", &ignored]);
    assert_eq!(worktree::is_clean(&repo), Ok(true));
    fixture::run(&repo, &["config", "core.excludesFile", ".git/missing"]);
    assert_eq!(worktree::is_clean(&repo), Ok(false));

    for named in ["%(prefix)/x", "~other/x"]
        .into_iter()
        .chain(cfg!(windows).then_some("//host.invalid/share/x"))
    {
        fixture::run(&repo, &["config", "core.excludesFile", named]);
        let refused = refusal(&repo);
        assert!(refused.starts_with(SANDBOX_REACHES_IT), "{refused}");
        assert!(refused.contains("core.excludesfile names"), "{refused}");
    }
    std::fs::create_dir(repo.join(".git/folder")).unwrap();
    fixture::run(&repo, &["config", "core.excludesFile", ".git/folder"]);
    let refused = refusal(&repo);
    assert!(refused.contains("it is a folder, not a file"), "{refused}");
}

#[cfg(windows)]
fn short_name(folder: &Path) -> Option<PathBuf> {
    use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
    let long: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut short = [0_u16; 512];
    let length = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetShortPathNameW(
            long.as_ptr(),
            short.as_mut_ptr(),
            512,
        )
    } as usize;
    let short = OsString::from_wide(short.get(..length)?);
    (short.to_string_lossy().contains('~') && short != folder.as_os_str()).then(|| short.into())
}

#[cfg(windows)]
fn assert_a_link_is_seen_in(bench: &Bench, pane: &Path, spelled: &Path) {
    use paneflow_home::Claimant::SandboxedPane;
    let shown = spelled.display();
    let outside = bench.at("outside");
    let repo = bench.at("repo");
    {
        let _root = scoped_root(spelled.join("wts"));
        let outcome = worktree::create_branch_checkout(&repo, "feat/x", None);
        assert_eq!(files_of(&outside), ["kept"], "{shown}: {outcome:?}");
        let refused = outcome.map(drop).unwrap_err();
        assert!(refused.contains("leads out of"), "{shown}: {refused}");
    }
    let _root = scoped_root(spelled.join("plain"));
    let open = paneflow_home::claim_folders_placed_by(
        paneflow_home::FolderPlace::of,
        &bench.home(),
        SandboxedPane {
            session: "s-1",
            folder_sid: None,
        },
        &[pane.canonicalize().unwrap()],
        Duration::ZERO,
    )
    .unwrap();
    let refused = worktree::create_branch_checkout(&repo, "feat/y", None)
        .map(drop)
        .unwrap_err();
    assert!(refused.contains("pane is open in"), "{shown}: {refused}");
    drop(open);
}

#[cfg(windows)]
fn bench_with_a_link_out_of_a_pane() -> (Bench, PathBuf) {
    let bench = Bench::new();
    let pane = bench.at("the folder of a pane");
    bench.repo("repo");
    link(&folder_with_a_file(&bench, "outside"), &pane.join("wts"));
    bench.give_to_a_sandbox(&pane);
    (bench, pane)
}

#[cfg(windows)]
#[test]
fn a_link_out_of_a_sandboxed_folder_is_seen_however_the_folder_is_spelled() {
    let (bench, pane) = bench_with_a_link_out_of_a_pane();
    let text = pane.display().to_string();
    let share = PathBuf::from(format!(r"\\localhost\{}$\{}", &text[..1], &text[3..]));
    let mut spellings = vec![
        text.to_uppercase().into(),
        format!(r"\\?\{text}").into(),
        format!("{text}.").into(),
    ];
    spellings.extend(short_name(&pane));
    spellings.extend(share.is_dir().then_some(share));
    for spelled in spellings {
        assert_a_link_is_seen_in(&bench, &pane, &spelled);
    }
}

#[cfg(windows)]
#[test]
#[ignore = "it adds a drive letter to the session of the user, which a killed test would leave"]
fn a_link_out_of_a_sandboxed_folder_is_seen_through_a_substituted_drive() {
    struct Drive(String);
    impl Drive {
        fn subst(args: &[&OsStr]) -> bool {
            Command::new("subst")
                .args(args)
                .status()
                .is_ok_and(|status| status.success())
        }
    }
    impl Drop for Drive {
        fn drop(&mut self) {
            Self::subst(&[self.0.as_ref(), "/d".as_ref()]);
        }
    }
    let drive_onto = |folder: &Path| {
        let letter = ('H'..='Y')
            .rev()
            .map(|letter| format!("{letter}:"))
            .find(|drive| !Path::new(&format!(r"{drive}\")).exists())
            .unwrap();
        assert!(Drive::subst(&[letter.as_ref(), folder.as_os_str()]));
        let root = PathBuf::from(format!(r"{letter}\"));
        (Drive(letter), root)
    };
    let (bench, pane) = bench_with_a_link_out_of_a_pane();
    let (_drive, root) = drive_onto(&pane);
    assert_a_link_is_seen_in(&bench, &pane, &root);

    let (_second_drive, root) = drive_onto(&root.join("wts"));
    let _root = scoped_root(root);
    let outcome = worktree::create_branch_checkout(&bench.at("repo"), "feat/z", None);
    assert_eq!(files_of(&bench.at("outside")), ["kept"], "{outcome:?}");
    let refused = outcome.map(drop).unwrap_err();
    assert!(refused.contains("leads out of"), "{refused}");
}

#[test]
fn a_git_directory_kept_apart_is_refused_with_a_way_out() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    let apart = bench.at("a$(planted);\u{2019}part");
    std::fs::rename(repo.join(".git"), &apart).unwrap();
    std::fs::write(repo.join(".git"), format!("gitdir: {}\n", apart.display())).unwrap();
    bench.give_to_a_sandbox(&repo);

    let refused = refusal(&repo);

    let real = crate::repo::strip_verbatim_prefix(apart.canonicalize().unwrap());
    assert!(refused.starts_with(SANDBOX_REACHES_IT), "{refused}");
    assert!(
        refused.contains("trust the folder in Settings"),
        "{refused}"
    );
    let (names, command) = refused.split_once("or run: ").unwrap();
    assert!(names.contains(&real.display().to_string()), "{refused}");
    assert_eq!(
        command,
        "git --git-dir=\"<git directory>\" config core.worktree \"<folder>\""
    );
    let git_dir = format!("--git-dir={}", apart.display());
    let root = repo.display().to_string();
    fixture::run(
        &bench.at("."),
        &[&git_dir, "config", "core.worktree", &root],
    );
    worktree::switch_checkout(&repo, "other", None).unwrap();
}

#[test]
fn a_repository_reached_through_links_outside_every_pane_is_not_restricted() {
    let bench = Bench::new();
    let pane = bench.at("pane");
    std::fs::create_dir(&pane).unwrap();
    bench.give_to_a_sandbox(&pane);
    let repo = bench.repo("repo");
    link(&repo, &bench.at("one"));
    link(&bench.at("one"), &bench.at("two"));
    link(bench.dir.path(), &bench.at("above"));
    let checkout = bench.at("checkout");
    fixture::run(
        &repo,
        &["worktree", "add", "-q", checkout.to_str().unwrap()],
    );
    for folder in [
        repo,
        bench.at("two"),
        bench.at("above").join("two"),
        checkout,
    ] {
        assert!(!a_sandbox_reaches(&folder), "{}", folder.display());
    }
}

#[test]
fn a_link_into_a_pane_restricts_the_repository_wherever_the_pane_leads_it() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    let pane = bench.at("pane");
    std::fs::create_dir(&pane).unwrap();
    bench.give_to_a_sandbox(&pane);
    let inner = pane.join("inner");
    std::fs::create_dir(&inner).unwrap();
    let alias = bench.at("alias");
    link(&inner, &alias);
    std::fs::remove_dir(&inner).unwrap();
    assert!(a_sandbox_reaches(&alias), "the pane removed the folder");
    std::fs::create_dir(pane.join("other")).unwrap();
    link(&pane.join("other"), &inner);
    std::fs::remove_dir(pane.join("other")).unwrap();
    link(&inner, &pane.join("other"));
    assert!(a_sandbox_reaches(&alias), "the pane made a loop");
    paneflow_home::links::unlink_directory(&inner).unwrap();
    link(&repo, &inner);
    assert!(a_sandbox_reaches(&alias), "the pane leads it outside");
}

#[test]
fn a_link_a_pane_keeps_changing_never_hides_that_the_pane_reaches_the_repository() {
    const CHECKS_WITH_THE_PANE_AT_WORK: usize = 200;
    let bench = Bench::new();
    let repo = bench.repo("repo");
    let pane = bench.at("pane");
    let inner = pane.join("inner");
    std::fs::create_dir_all(&inner).unwrap();
    bench.give_to_a_sandbox(&pane);
    let alias = bench.at("alias");
    link(&inner, &alias);
    let changes = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let restless = std::thread::spawn({
        let (changes, stop) = (Arc::clone(&changes), Arc::clone(&stop));
        move || {
            let _ = std::fs::remove_dir(&inner);
            while !stop.load(Ordering::SeqCst) {
                link(&repo, &inner);
                changes.fetch_add(1, Ordering::SeqCst);
                while paneflow_home::links::unlink_directory(&inner).is_err() {
                    std::thread::yield_now();
                }
                changes.fetch_add(1, Ordering::SeqCst);
            }
        }
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(240);
    let mut missed = 0;
    let mut checks = 0;
    while checks < CHECKS_WITH_THE_PANE_AT_WORK && std::time::Instant::now() < deadline {
        let before = changes.load(Ordering::SeqCst);
        missed += usize::from(!a_sandbox_reaches(&alias));
        checks += usize::from(changes.load(Ordering::SeqCst) > before);
    }
    stop.store(true, Ordering::SeqCst);
    restless.join().unwrap();
    assert_eq!((checks, missed), (CHECKS_WITH_THE_PANE_AT_WORK, 0));
}

#[cfg(unix)]
#[test]
fn a_folder_of_a_pane_a_path_steps_back_from_restricts_the_repository() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    let pane = bench.at("pane");
    std::fs::create_dir_all(pane.join("inner")).unwrap();
    bench.give_to_a_sandbox(&pane);
    link(&pane.join("inner/../../repo"), &bench.at("alias"));
    for way in [
        pane.join("inner/../../repo"),
        bench.at("alias"),
        repo.join("../pane/../repo"),
    ] {
        assert!(a_sandbox_reaches(&way), "{}", way.display());
    }
    assert!(!a_sandbox_reaches(&repo.join("../repo")));
}
