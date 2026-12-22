use std::path::{Path, PathBuf};
use std::time::Duration;

use super::*;
use crate::fixture;
use crate::worktree::{self, test_support::scoped_root};

const EVENTS: [&str; 3] = [
    "post-checkout",
    "post-index-change",
    "reference-transaction",
];

struct Bench {
    dir: tempfile::TempDir,
}

impl Bench {
    fn new() -> Self {
        let bench = Self {
            dir: tempfile::tempdir().unwrap(),
        };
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
        worktree::switch_branch_command(&repo, "other").unwrap_err(),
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
    let command = worktree::switch_branch_command(&repo, "other").unwrap();
    bench.plant_commands_in(&repo.join(".git"));

    let output = crate::command::run(command, Duration::from_secs(30), 4096).unwrap();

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
    bench.plant_commands_in(&nested.join(".git"));
    std::fs::write(nested.join("a.txt"), "b\n").unwrap();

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
fn a_probe_never_fetches_a_missing_object_for_a_repository_a_sandbox_can_write() {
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
    let probe = || {
        let mut command = git(GitProfile::Probe, ["cat-file", "-e", missing]);
        command.current_dir(&repo);
        let _ = crate::command::run(command, Duration::from_secs(30), 4096).unwrap();
    };
    probe();
    assert_eq!(bench.ran(), ["fetched"], "git fetches it by itself");
    std::fs::remove_file(bench.at("ran")).unwrap();

    bench.give_to_a_sandbox(&repo);
    probe();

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
        ("local", "core.bare\nfalse"),
    ]))
    .unwrap();
    assert_eq!(configured.filters, BTreeSet::from(["a.b".to_string()]));
    assert_eq!(configured.hooks, BTreeSet::from(["mine".to_string()]));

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
