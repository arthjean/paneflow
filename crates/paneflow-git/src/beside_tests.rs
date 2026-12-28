use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::*;
use crate::worktree::PreparedCheckout;
use crate::worktree_plan::{self, Plan, Request};
use paneflow_home::links::{link_directory, unlink_directory};

type Creation = (
    &'static str,
    fn(&Path, &str) -> Result<PreparedCheckout, String>,
);

const CREATIONS: [Creation; 3] = [
    ("a new branch", |repo, name| {
        worktree::create_branch_checkout(repo, name, None)
    }),
    ("an existing branch", |repo, _| {
        worktree::prepare_branch_checkout(repo, "other")
    }),
    ("a detached commit", |repo, _| {
        worktree::create_detached_checkout(repo, None)
    }),
];

fn open_a_pane_in(bench: &Bench, folder: &Path) -> paneflow_home::FolderClaim {
    bench.give_to_a_sandbox(folder);
    claim_as_a_pane(&bench.home(), folder)
}

pub(super) fn claim_as_a_pane(home: &Path, folder: &Path) -> paneflow_home::FolderClaim {
    let pane = paneflow_home::Claimant::SandboxedPane {
        session: "pane",
        folder_sid: None,
    };
    let folder = folder.canonicalize().unwrap();
    paneflow_home::claim_folders_placed_by(
        paneflow_home::FolderPlace::of,
        home,
        pane,
        &[folder],
        Duration::ZERO,
    )
    .unwrap()
}

fn everything_in(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut left = vec![folder.to_path_buf()];
    while let Some(at) = left.pop() {
        for entry in std::fs::read_dir(&at).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let name = path.strip_prefix(folder).unwrap().display().to_string();
            let kind = entry.file_type().unwrap();
            let contents = if kind.is_file() {
                std::fs::read(&path).unwrap()
            } else {
                Vec::new()
            };
            found.insert(name, contents);
            if kind.is_dir() {
                left.push(path);
            }
        }
    }
    found
}

fn what_a_worktree_adds_to(repo: &Path) -> (String, BTreeMap<String, Vec<u8>>) {
    let git_dir = repo.join(".git");
    let kept = ["refs", "logs", "worktrees", "config"];
    let mut found = everything_in(&git_dir);
    found.retain(|name, _| {
        kept.iter().any(|kept| name.starts_with(kept)) || name.ends_with(".lock")
    });
    (fixture::run(repo, &["for-each-ref"]), found)
}

fn scratch_left() -> Vec<String> {
    let scratch = crate::snapshot::scratch_path("worktree").unwrap();
    let prefix = format!("-{}-", std::process::id());
    std::fs::read_dir(scratch.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("worktree-") && name.contains(&prefix))
        .collect()
}

fn checkouts_in(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|of_a_repo| std::fs::read_dir(of_a_repo.path()).into_iter().flatten())
        .flatten()
        .map(|entry| entry.path())
        .collect()
}

fn at_each_step(act: impl Fn(usize) + 'static) -> PaneAtWork {
    let step = Cell::new(0);
    PaneAtWork::on(move |moment| {
        if moment == Moment::WhilePublishing {
            step.set(step.get() + 1);
            act(step.get());
        }
    })
}

fn once_checked_out(checkouts: PathBuf, act: impl Fn() + 'static) -> PaneAtWork {
    let done = Cell::new(false);
    let already = checkouts_in(&checkouts).len();
    PaneAtWork::on(move |moment| {
        if moment == Moment::BeforeGit
            && checkouts_in(&checkouts).len() > already
            && !done.replace(true)
        {
            act();
        }
    })
}

#[test]
fn a_worktree_is_created_beside_an_open_sandboxed_pane_and_standard_git_uses_it() {
    for (kind, create) in CREATIONS {
        let bench = Bench::new();
        let _root = scoped_root(bench.at("worktrees"));
        let repo = bench.repo("repo");
        fixture::run(&repo, &["pack-refs", "--all", "--prune"]);
        std::fs::write(repo.join(".env"), "KEY=value\n").unwrap();
        bench.plant_commands_in(&repo.join(".git"));
        fixture::run(&repo, &["config", "--remove-section", "filter.planted"]);
        let _pane = open_a_pane_in(&bench, &repo);

        let made = create(&repo, "feat/x").unwrap_or_else(|error| panic!("{kind}: {error}"));

        assert!(made.created, "{kind}");
        assert_eq!(made.include_failures, Vec::<String>::new(), "{kind}");
        assert_eq!(bench.ran(), Vec::<String>::new(), "{kind}");
        assert_eq!(scratch_left(), Vec::<String>::new(), "{kind}");
        let (branch, text) = match kind {
            "a new branch" => ("feat/x", "a\n"),
            "an existing branch" => ("other", "other\n"),
            _ => ("", "a\n"),
        };
        let read = |name: &str| std::fs::read_to_string(made.path.join(name)).unwrap();
        assert_eq!(read("a.txt"), text, "{kind}");
        assert_eq!(read(".env"), "KEY=value\n", "{kind}");
        assert!(worktree::is_owned_worktree(&repo, &made.path), "{kind}");
        for key in ["core.fsmonitor", "hook.planted.command"] {
            fixture::run(&repo, &["config", "--unset", key]);
        }
        fixture::run(&repo, &["config", "--unset-all", "hook.planted.event"]);
        std::fs::remove_dir_all(repo.join(".git/hooks")).unwrap();
        let git = |args: &[&str]| fixture::run(&made.path, args);
        assert_eq!(git(&["branch", "--show-current"]).trim(), branch, "{kind}");
        assert_eq!(
            git(&["status", "--porcelain", "--untracked-files=no"]),
            "",
            "{kind}"
        );
        git(&["reflog", "show", "HEAD"]);
        fixture::run(&repo, &["fsck", "--strict"]);
        let listed = fixture::run(&repo, &["worktree", "list", "--porcelain"]);
        assert_eq!(listed.matches("worktree ").count(), 2, "{kind}: {listed}");
        assert!(!listed.contains("locked"), "{kind}: {listed}");
        assert!(!listed.contains("prunable"), "{kind}: {listed}");
        std::fs::write(made.path.join("b.txt"), "b\n").unwrap();
        fixture::commit_all(&made.path, "in the worktree");
        std::fs::remove_file(made.path.join(".env")).ok();
        let path = made.path.display().to_string();
        fixture::run(&repo, &["worktree", "remove", "--force", &path]);
        assert!(!made.path.exists(), "{kind}");
        fixture::run(&repo, &["fsck", "--strict"]);
        let (_, left) = what_a_worktree_adds_to(&repo);
        let locks: Vec<_> = left.keys().filter(|name| name.contains("lock")).collect();
        assert_eq!(locks, Vec::<&String>::new(), "{kind}");
    }
}

#[test]
fn a_branch_created_beside_a_pane_tracks_and_is_logged_like_any_other() {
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
    ] {
        fixture::run(&repo, &args);
    }
    let _pane = open_a_pane_in(&bench, &repo);

    let made = worktree::create_branch_checkout(&repo, "topic", Some("origin/topic")).unwrap();

    let git = |args: &[&str]| fixture::run(&repo, args).trim().to_string();
    assert_eq!(git(&["config", "branch.topic.remote"]), "origin");
    assert_eq!(git(&["config", "branch.topic.merge"]), "refs/heads/topic");
    assert_eq!(git(&["config", "remote.origin.url"]), "nowhere");
    assert_eq!(git(&["reflog", "show", "topic"]).lines().count(), 1);
    assert_eq!(
        std::fs::read_to_string(made.path.join("a.txt")).unwrap(),
        "other\n"
    );
}

#[test]
fn the_settings_and_filters_of_the_user_shape_a_worktree_made_beside_a_pane() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    fixture::run(&repo, &["config", "--unset", "core.autocrlf"]);
    std::fs::write(repo.join(".git/info/attributes"), "notes.md filter=mine\n").unwrap();
    std::fs::write(repo.join("notes.md"), "stored\n").unwrap();
    fixture::commit_all(&repo, "notes");
    let conditional = bench.at("conditional");
    std::fs::write(&conditional, "[core]\n\tautocrlf = true\n").unwrap();
    let global = bench.at("global");
    let conditional = conditional.display().to_string().replace('\\', "/");
    let filtered_by = |program: &str| {
        let settings = format!(
            "[filter \"mine\"]\n\tsmudge = \"{program}\"\n\
             [includeIf \"gitdir:**/repo/.git\"]\n\tpath = {conditional}\n"
        );
        std::fs::write(&global, settings).unwrap();
    };
    let named = (
        "GIT_CONFIG_GLOBAL".to_string(),
        global.display().to_string(),
    );
    let plain = crate::repo::canonicalize_or(&repo);
    crate::directory_env::publish(vec![(plain, vec![named])]);
    let _pane = open_a_pane_in(&bench, &repo);

    filtered_by("sh tools/x.sh");
    let refusal = worktree::create_branch_checkout(&repo, "feat/x", None).unwrap_err();
    for part in ["your own Git settings", "Settings, Worktrees", "notes.md"] {
        assert!(refusal.contains(part), "{refusal}");
    }

    filtered_by("tr a-z A-Z");
    let made = worktree::create_branch_checkout(&repo, "feat/x", None).unwrap();

    let read = |name: &str| std::fs::read_to_string(made.path.join(name)).unwrap();
    assert_eq!(read("a.txt"), "a\r\n");
    assert_eq!(read("notes.md").trim_end(), "STORED");
}

#[test]
fn a_sparse_or_bare_repository_gets_its_worktree_beside_a_pane() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let sparse = bench.at("sparse");
    let files = [("a.txt", "a\n"), ("in/b.txt", "b\n"), ("out/c.txt", "c\n")];
    fixture::committed_repo(&sparse, &files);
    fixture::run(&sparse, &["sparse-checkout", "set", "--sparse-index", "in"]);
    let bare = bench.at("bare");
    std::fs::create_dir(&bare).unwrap();
    fixture::run(&sparse, &["clone", "-q", "--bare", ".", "../bare/.bare"]);
    std::fs::write(bare.join(".git"), "gitdir: ./.bare\n").unwrap();
    let _panes = [&sparse, &bare].map(|folder| open_a_pane_in(&bench, folder));

    let made = worktree::create_branch_checkout(&sparse, "feat/x", None).unwrap();

    assert!(made.path.join("in/b.txt").exists());
    assert!(!made.path.join("out").exists());
    assert_eq!(fixture::run(&made.path, &["status", "--porcelain"]), "");
    fixture::run(&made.path, &["sparse-checkout", "reapply"]);
    assert!(!made.path.join("out").exists());

    let made = worktree::create_branch_checkout(&bare, "main", None).unwrap();

    assert!(made.path.join("out/c.txt").exists());
    assert_eq!(fixture::run(&made.path, &["status", "--porcelain"]), "");
    let refused = worktree::remove_worktree(&bare, &made.path).unwrap_err();
    assert!(refused.contains("a sandboxed pane is open"), "{refused}");
}

#[test]
fn what_paneflow_cannot_establish_is_refused_with_its_reason_and_leaves_nothing() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    let refused = {
        let _root = scoped_root(repo.join("worktrees"));
        let _pane = open_a_pane_in(&bench, &repo);
        CREATIONS.map(|(_, create)| create(&repo, "feat/x").unwrap_err())
    };
    for refused in refused {
        assert!(
            refused.contains("Choose another worktrees folder"),
            "{refused}"
        );
    }
    assert!(!repo.join("worktrees").exists());

    let _root = scoped_root(bench.at("worktrees"));
    let before = what_a_worktree_adds_to(&repo);
    let _pane = open_a_pane_in(&bench, &repo);
    fixture::run(&repo, &["branch", "feat"]);
    let refused = worktree::create_branch_checkout(&repo, "feat/x", None).unwrap_err();
    assert!(refused.contains("cannot exist beside 'feat'"), "{refused}");
    fixture::run(&repo, &["branch", "-D", "feat"]);
    let refused = worktree::add_worktree(&repo, &bench.at("main"), "main", false, None);
    assert!(refused.unwrap_err().contains("already used by worktree at"));
    bench.plant_commands_in(&repo.join(".git"));
    let refused = worktree::create_branch_checkout(&repo, "feat/x", None).unwrap_err();
    assert!(refused.contains("sets the filter \"planted\""), "{refused}");
    fixture::run(&repo, &["config", "--remove-section", "filter.planted"]);

    assert_eq!(bench.ran(), Vec::<String>::new());
    assert_eq!(before.0, fixture::run(&repo, &["for-each-ref"]));
    assert_eq!(checkouts_in(&bench.at("worktrees")), Vec::<PathBuf>::new());
    assert!(!bench.at("main").exists());

    let table = bench.at("table");
    fixture::run(
        &repo,
        &["clone", "-q", "--ref-format=reftable", ".", "../table"],
    );
    let _pane = open_a_pane_in(&bench, &table);
    for (kind, create) in [CREATIONS[0], CREATIONS[2]] {
        let refused = create(&table, "feat/x").unwrap_err();
        assert!(refused.contains("reftable"), "{kind}: {refused}");
        assert!(refused.contains("Close the sandboxed pane"), "{refused}");
    }
}

fn a_folder_swapped_before_each_step_is_never_written_through(swapped: &str) {
    for step in 0..=5 {
        let bench = Bench::new();
        let _root = scoped_root(bench.at("worktrees"));
        let repo = bench.repo("repo");
        fixture::run(&repo, &["worktree", "add", "-q", "--detach", "../first"]);
        let folder: PathBuf = repo.join(".git").join(swapped).components().collect();
        let outside = bench.at("outside");
        copy_folder(&folder, &outside);
        let untouched = everything_in(&outside);
        let before = what_a_worktree_adds_to(&repo);
        let _pane = open_a_pane_in(&bench, &repo);
        let aside = bench.at("repo/aside");
        let swap = {
            let (folder, aside, outside) = (folder.clone(), aside.clone(), outside.clone());
            move || {
                if std::fs::rename(&folder, &aside).is_ok() {
                    link_directory(&outside, &folder).unwrap();
                }
            }
        };
        let created = {
            let _at_work = if step == 0 {
                once_checked_out(bench.at("worktrees"), swap)
            } else {
                at_each_step(move |now| {
                    if now == step {
                        swap();
                    }
                })
            };
            worktree::create_branch_checkout(&repo, "feat/x", None)
        };
        if aside.exists() {
            unlink_directory(&folder).unwrap();
            std::fs::rename(&aside, &folder).unwrap();
        }

        let case = format!("{swapped:?} at step {step}: {created:?}");
        assert_eq!(everything_in(&outside), untouched, "{case}");
        match created {
            Ok(made) => {
                assert_eq!(fixture::run(&made.path, &["status", "--porcelain"]), "");
                fixture::run(&repo, &["fsck", "--strict"]);
            }
            Err(_) => {
                assert_eq!(what_a_worktree_adds_to(&repo), before, "{case}");
                let left = checkouts_in(&bench.at("worktrees"));
                assert_eq!(left, Vec::<PathBuf>::new(), "{case}");
            }
        }
    }
}

#[test]
fn a_worktrees_folder_swapped_for_a_link_is_never_written_through() {
    a_folder_swapped_before_each_step_is_never_written_through("worktrees");
}

#[test]
fn a_folder_of_references_swapped_for_a_link_is_never_written_through() {
    a_folder_swapped_before_each_step_is_never_written_through("refs");
}

#[test]
fn a_folder_of_branches_swapped_for_a_link_is_never_written_through() {
    a_folder_swapped_before_each_step_is_never_written_through("refs/heads");
}

#[test]
fn a_folder_of_logs_swapped_for_a_link_is_never_written_through() {
    a_folder_swapped_before_each_step_is_never_written_through("logs");
}

#[test]
fn a_folder_of_objects_swapped_for_a_link_is_never_written_through() {
    a_folder_swapped_before_each_step_is_never_written_through("objects");
}

#[test]
fn a_git_directory_swapped_for_a_link_is_never_written_through() {
    a_folder_swapped_before_each_step_is_never_written_through("");
}

fn put_back(from: &Path, to: &Path) -> std::io::Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            put_back(&entry.path(), &target)?;
        } else {
            std::fs::rename(entry.path(), target)?;
        }
    }
    std::fs::remove_dir(from)
}

struct Swapper {
    stop: Arc<AtomicBool>,
    swaps: Arc<AtomicUsize>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Swapper {
    fn at_work(repo: &Path, outside: &Path) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let swaps = Arc::new(AtomicUsize::new(0));
        let (stopped, count) = (Arc::clone(&stop), Arc::clone(&swaps));
        let (git_dir, outside) = (repo.join(".git"), outside.to_path_buf());
        let aside = repo.join("aside");
        let thread = std::thread::spawn(move || {
            let names = ["worktrees", "refs", "refs/heads", "logs", "refs/heads/feat"];
            for (turn, name) in names.iter().cycle().enumerate() {
                if stopped.load(Ordering::Relaxed) {
                    return;
                }
                let folder = git_dir.join(name);
                if std::fs::rename(&folder, &aside).is_err() {
                    continue;
                }
                if link_directory(&outside.join(name), &folder).is_ok() {
                    count.fetch_add(1, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_micros((turn as u64 * 37) % 700));
                    unlink_directory(&folder).unwrap();
                }
                let deadline = std::time::Instant::now() + Duration::from_secs(60);
                while put_back(&aside, &folder).is_err() {
                    assert!(std::time::Instant::now() < deadline, "{name} is lost");
                }
                std::thread::sleep(Duration::from_millis(turn as u64 % 5 * 20));
            }
        });
        Self {
            stop,
            swaps,
            thread: Some(thread),
        }
    }

    fn stop(mut self) -> usize {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap();
        self.swaps.load(Ordering::Relaxed)
    }
}

#[test]
fn folders_swapped_all_along_never_lead_a_new_worktree_out_of_the_repository() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    fixture::run(&repo, &["worktree", "add", "-q", "--detach", "../first"]);
    fixture::run(&repo, &["branch", "feat/kept"]);
    let outside = bench.at("outside");
    copy_folder(&repo.join(".git"), &outside);
    let untouched = everything_in(&outside);
    let _pane = open_a_pane_in(&bench, &repo);
    let swapper = Swapper::at_work(&repo, &outside);

    let outcomes: Vec<(String, Result<PathBuf, String>)> = (0..16)
        .map(|number| {
            let branch = format!("feat/{number}");
            let made = worktree::create_branch_checkout(&repo, &branch, None);
            (branch, made.map(|made| made.path))
        })
        .collect();
    let swaps = swapper.stop();

    assert_eq!(everything_in(&outside), untouched);
    let made = outcomes.iter().filter(|(_, made)| made.is_ok()).count();
    eprintln!("{swaps} swaps, {made} of {} created", outcomes.len());
    assert!(swaps > 0);
    let branches = fixture::run(&repo, &["for-each-ref", "--format=%(refname:short)"]);
    let branches: Vec<&str> = branches.lines().collect();
    let listed = fixture::run(&repo, &["worktree", "list", "--porcelain"]);
    for (branch, outcome) in &outcomes {
        let is_listed = listed.contains(&format!("branch refs/heads/{branch}\n"));
        match outcome {
            Ok(path) => {
                assert!(is_listed, "{branch}: {listed}");
                assert_eq!(fixture::run(path, &["status", "--porcelain"]), "");
            }
            Err(reason) if reason.contains("could not undo everything") => {}
            Err(reason) => {
                assert!(!is_listed, "{branch}: {reason}");
                assert!(!branches.contains(&branch.as_str()), "{branch}: {reason}");
                let path = worktree::worktree_dir(&repo, branch);
                assert!(!path.exists(), "{branch}: {reason}");
            }
        }
    }
    fixture::run(&repo, &["fsck", "--strict"]);
}

#[test]
fn a_branch_the_user_makes_or_moves_meanwhile_is_kept_as_the_user_left_it() {
    let refused = [
        ("feat/x", "other", "already exists"),
        ("feat/x/y", "other", "cannot exist beside"),
        ("feat", "other", "cannot exist beside"),
        ("other", "docs", "moved while"),
    ];
    for (branch, target, reason) in refused {
        let bench = Bench::new();
        let _root = scoped_root(bench.at("worktrees"));
        let repo = bench.repo("repo");
        let _pane = open_a_pane_in(&bench, &repo);
        let users = repo.clone();
        let _user = once_checked_out(bench.at("worktrees"), move || {
            fixture::run(&users, &["branch", "-f", branch, target]);
        });

        let created = if branch == "other" {
            worktree::prepare_branch_checkout(&repo, "other")
        } else {
            worktree::create_branch_checkout(&repo, "feat/x", None)
        };

        let refused = created.unwrap_err();
        assert!(refused.contains(reason), "{branch}: {refused}");
        let commit = |name: &str| fixture::run(&repo, &["rev-parse", name]);
        assert_eq!(commit(branch), commit(target), "{branch}");
        assert_eq!(checkouts_in(&bench.at("worktrees")), Vec::<PathBuf>::new());
        assert!(!repo.join(".git").join("worktrees").exists(), "{branch}");
        assert!(!repo.join(".git/refs/heads/feat/x.lock").exists());
    }
}

#[test]
fn standard_git_running_during_the_creation_is_kept_out_or_respected() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let _pane = open_a_pane_in(&bench, &repo);
    let users = bench.at("user/feat-x");
    let ran = Rc::new(Cell::new(false));
    let checkout = {
        let (repo, users, ran) = (repo.clone(), users.clone(), Rc::clone(&ran));
        let _user = at_each_step(move |step| {
            if step == 2 {
                let path = users.display().to_string();
                assert!(!fixture::git_succeeds(&repo, &["branch", "feat/x"]));
                fixture::run(&repo, &["worktree", "add", "-q", "-b", "users", &path]);
                fixture::run(&repo, &["worktree", "prune"]);
                ran.set(true);
            }
            if step >= 3 {
                fixture::run(&repo, &["worktree", "prune"]);
            }
        });
        worktree::create_branch_checkout(&bench.at("repo"), "feat/x", None).unwrap()
    };
    assert!(ran.get());
    for path in [&checkout.path, &users] {
        assert_eq!(fixture::run(path, &["status", "--porcelain"]), "");
    }
    fixture::run(&repo, &["fsck", "--strict"]);

    let taken = bench.at("user/other");
    let path = taken.display().to_string();
    let refused = {
        let repo = repo.clone();
        let _user = once_checked_out(bench.at("worktrees"), move || {
            fixture::run(&repo, &["worktree", "add", "-q", &path, "other"]);
        });
        worktree::prepare_branch_checkout(&bench.at("repo"), "other").unwrap_err()
    };
    assert!(refused.contains("was just checked out at"), "{refused}");
    assert_eq!(fixture::run(&taken, &["status", "--porcelain"]), "");
    let listed = fixture::run(&repo, &["worktree", "list", "--porcelain"]);
    assert_eq!(listed.matches("worktree ").count(), 4, "{listed}");
    fixture::run(&repo, &["branch", "-f", "docs", "main"]);
}

#[test]
fn a_failure_at_any_step_leaves_nothing_behind() {
    for (kind, create) in CREATIONS {
        for step in 2..=5 {
            let bench = Bench::new();
            let _root = scoped_root(bench.at("worktrees"));
            let repo = bench.repo("repo");
            let before = what_a_worktree_adds_to(&repo);
            let _pane = open_a_pane_in(&bench, &repo);
            let checkouts = bench.at("worktrees");
            let refused = {
                let _broken = at_each_step(move |now| {
                    if now == step {
                        for checkout in checkouts_in(&checkouts) {
                            std::fs::remove_file(checkout.join(".git")).unwrap();
                        }
                    }
                });
                create(&repo, "feat/x").unwrap_err()
            };
            assert!(
                !refused.contains("could not undo"),
                "{kind} at {step}: {refused}"
            );
            assert_eq!(what_a_worktree_adds_to(&repo), before, "{kind} at {step}");
            assert_eq!(checkouts_in(&bench.at("worktrees")), Vec::<PathBuf>::new());
            assert_eq!(scratch_left(), Vec::<String>::new());
        }
    }
}

#[cfg(windows)]
#[test]
fn what_a_pane_keeps_paneflow_from_undoing_is_named() {
    use std::os::windows::fs::OpenOptionsExt as _;
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let _pane = open_a_pane_in(&bench, &repo);
    let (git_dir, checkouts) = (repo.join(".git"), bench.at("worktrees"));
    let kept_open = std::cell::RefCell::new(None);
    let refused = {
        let _at_work = at_each_step(move |step| {
            if step == 5 {
                let index = git_dir.join("worktrees/feat-x/index");
                let opened = std::fs::OpenOptions::new()
                    .read(true)
                    .share_mode(0)
                    .open(index);
                kept_open.replace(Some(opened.unwrap()));
                for checkout in checkouts_in(&checkouts) {
                    std::fs::remove_file(checkout.join(".git")).unwrap();
                }
            }
        });
        worktree::create_branch_checkout(&repo, "feat/x", None).unwrap_err()
    };

    assert!(refused.contains("could not undo everything"), "{refused}");
    assert!(refused.contains("feat-x is left"), "{refused}");
    assert_eq!(checkouts_in(&bench.at("worktrees")), Vec::<PathBuf>::new());
}

#[test]
fn a_file_to_copy_is_never_read_through_a_link() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let outside = folder_with_a_file(&bench, "outside");
    std::fs::create_dir_all(repo.join("copied/inside")).unwrap();
    std::fs::write(repo.join("copied/inside/file"), "copied\n").unwrap();
    link(&outside, &repo.join("link"));
    link(&outside, &repo.join("folder"));
    std::fs::write(repo.join("folder.txt"), "beside\n").unwrap();
    std::fs::write(
        repo.join(".worktreeinclude"),
        "copied/\nlink\nfolder/kept\nmissing/file\nfolder.txt\n",
    )
    .unwrap();
    let _pane = open_a_pane_in(&bench, &repo);

    let made = worktree::create_branch_checkout(&repo, "feat/x", None).unwrap();

    assert_eq!(made.include_failures.len(), 2, "{made:?}");
    let read = |name: &str| std::fs::read_to_string(made.path.join(name)).unwrap();
    assert_eq!(read("copied/inside/file"), "copied\n");
    assert_eq!(read("folder.txt"), "beside\n");
    assert!(made.path.join("link").symlink_metadata().is_err());
    assert!(!made.path.join("folder/kept").exists());
}

fn planned(repo: &Path, branch: &str, base: Option<&str>) -> Result<Plan, String> {
    worktree_plan::plan(
        0,
        &Request {
            branch: branch.to_string(),
            cwd: Some(repo.display().to_string()),
            base: base.map(str::to_string),
            ..Request::default()
        },
    )
}

fn has_branch(repo: &Path, branch: &str) -> bool {
    let reference = format!("refs/heads/{branch}");
    fixture::git_succeeds(repo, &["show-ref", "--verify", "-q", &reference])
}

#[test]
fn a_rollback_deletes_the_branch_it_made_and_nothing_else() {
    for restricted in [false, true] {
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
        ] {
            fixture::run(&repo, &args);
        }
        if restricted {
            bench.give_to_a_sandbox(&repo);
        }
        let config = std::fs::read(repo.join(".git/config")).unwrap();
        for pack in [false, true] {
            let refs = fixture::run(&repo, &["for-each-ref"]);
            let new = planned(&repo, "topic", Some("origin/topic")).unwrap();
            let existing = planned(&repo, "other", None).unwrap();
            for plan in [&new, &existing] {
                worktree_plan::execute(plan).unwrap();
            }
            assert_eq!(
                fixture::run(&repo, &["config", "branch.topic.remote"]).trim(),
                "origin"
            );
            if pack {
                fixture::run(&repo, &["pack-refs", "--all", "--prune"]);
            }

            let notices = worktree_plan::rollback(&[&new, &existing]);

            let case = format!("restricted {restricted}, packed {pack}");
            assert_eq!(notices, Vec::<String>::new(), "{case}");
            assert_eq!(fixture::run(&repo, &["for-each-ref"]), refs, "{case}");
            assert_eq!(std::fs::read(repo.join(".git/config")).unwrap(), config);
            assert_eq!(checkouts_in(&bench.at("worktrees")), Vec::<PathBuf>::new());
        }
    }
}

#[test]
fn a_rollback_names_the_branch_it_leaves() {
    check_the_branches_a_rollback_leaves(false);
}

#[test]
fn a_rollback_in_a_sandboxed_folder_names_the_branch_it_leaves() {
    check_the_branches_a_rollback_leaves(true);
}

fn check_the_branches_a_rollback_leaves(restricted: bool) {
    type Change = fn(&Path, &Path, &Path);
    let changes: [(&str, Change); 5] = [
        ("no longer points to", |repo, _, _| {
            fixture::run(repo, &["update-ref", "refs/heads/feat/x", "other"]);
        }),
        ("is checked out at", |repo, made, elsewhere| {
            let elsewhere = elsewhere.display().to_string();
            fixture::run(made, &["switch", "-q", "--detach"]);
            fixture::run(repo, &["worktree", "add", "-q", &elsewhere, "feat/x"]);
        }),
        ("a rebase or a bisect uses it", |repo, made, elsewhere| {
            let elsewhere_name = elsewhere.display().to_string();
            fixture::run(made, &["switch", "-q", "--detach"]);
            fixture::run(repo, &["worktree", "add", "-q", &elsewhere_name, "feat/x"]);
            fixture::run(elsewhere, &["bisect", "start"]);
            fixture::run(elsewhere, &["switch", "-q", "--detach"]);
        }),
        ("a rebase or a bisect uses it", |repo, _, _| {
            let state = repo.join(".git/rebase-merge");
            std::fs::create_dir(&state).unwrap();
            std::fs::write(state.join("head-name"), "refs/heads/feat/x\n").unwrap();
        }),
        ("could not roll back worktree", |_, made, _| {
            std::fs::write(made.join("a.txt"), "work\n").unwrap();
        }),
    ];
    for (reason, change) in changes {
        let bench = Bench::new();
        let _root = scoped_root(bench.at("worktrees"));
        let repo = bench.repo("repo");
        if restricted {
            bench.give_to_a_sandbox(&repo);
        }
        let plan = planned(&repo, "feat/x", None).unwrap();
        worktree_plan::execute(&plan).unwrap();
        change(&repo, &plan.path, &bench.at("elsewhere"));

        let notices = worktree_plan::rollback(&[&plan]).join("; ");

        assert!(notices.contains(reason), "{reason}: {notices}");
        assert!(notices.contains("'feat/x' is left"), "{reason}: {notices}");
        assert!(has_branch(&repo, "feat/x"), "{reason}");
    }
}

#[test]
fn a_rollback_beside_a_pane_names_what_it_leaves_and_works_once_the_pane_is_closed() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let pane = open_a_pane_in(&bench, &repo);
    let plan = planned(&repo, "feat/x", None).unwrap();
    worktree_plan::execute(&plan).unwrap();

    let notices = worktree_plan::rollback(&[&plan]).join("; ");

    assert!(notices.contains("a sandboxed pane is open"), "{notices}");
    assert!(notices.contains("'feat/x' is left"), "{notices}");
    drop(pane);
    let notices = worktree_plan::rollback(&[&plan]);
    assert_eq!(notices, Vec::<String>::new());
    assert!(!has_branch(&repo, "feat/x"));
}

#[test]
fn a_worktree_made_beside_a_pane_is_removed_like_any_other() {
    for (kind, create) in CREATIONS {
        let bench = Bench::new();
        let _root = scoped_root(bench.at("worktrees"));
        let repo = bench.repo("repo");
        std::fs::write(repo.join(".gitignore"), "deps/\n").unwrap();
        fixture::commit_all(&repo, "ignore");
        fixture::run(&repo, &["branch", "-f", "other"]);
        let pane = open_a_pane_in(&bench, &repo);
        let made = create(&repo, "feat/x").unwrap().path;
        drop(pane);
        let clone = made.join("deps/tool");
        fixture::committed_repo(&clone, &[("work.txt", "work\n")]);

        let refused = worktree::snapshot_and_remove(&repo, &made).unwrap_err();
        assert!(
            refused.contains("deps/tool has commits"),
            "{kind}: {refused}"
        );
        std::fs::remove_dir_all(&clone).unwrap();
        fixture::run(&made, &["update-index", "--skip-worktree", "a.txt"]);
        std::fs::write(made.join("a.txt"), "hidden edit\n").unwrap();
        let snapshot = worktree::snapshot_and_remove(&repo, &made).unwrap();
        assert!(!made.exists(), "{kind}");
        let restored = worktree::restore_snapshot(&repo, &snapshot.expect(kind)).unwrap();

        let edit = std::fs::read_to_string(restored.join("a.txt")).unwrap();
        assert_eq!(edit, "hidden edit\n", "{kind}");
    }
}

#[test]
fn a_rollback_of_a_worktree_made_beside_a_pane_keeps_an_edit_git_does_not_show() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let pane = open_a_pane_in(&bench, &repo);
    let plan = planned(&repo, "feat/x", None).unwrap();
    worktree_plan::execute(&plan).unwrap();
    drop(pane);
    let edited = plan.path.join("a.txt");
    let committed = std::fs::read(&edited).unwrap();
    fixture::run(&plan.path, &["update-index", "--skip-worktree", "a.txt"]);
    std::fs::write(&edited, "hidden edit\n").unwrap();

    let notices = worktree_plan::rollback(&[&plan]).join("; ");

    assert!(notices.contains("only a snapshot would keep"), "{notices}");
    assert!(notices.contains("'feat/x' is left"), "{notices}");
    assert_eq!(std::fs::read(&edited).unwrap(), b"hidden edit\n");
    assert!(has_branch(&repo, "feat/x"));
    std::fs::write(&edited, committed).unwrap();
    fixture::run(&plan.path, &["update-index", "--no-skip-worktree", "a.txt"]);
    assert_eq!(worktree_plan::rollback(&[&plan]), Vec::<String>::new());
    assert!(!plan.path.exists());
    assert!(!has_branch(&repo, "feat/x"));
}

#[test]
fn a_plan_never_follows_a_pointer_the_repository_does_not_name_back() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let victim = bench.repo("victim");
    fixture::run(&victim, &["worktree", "add", "-q", "-b", "own", "../own"]);
    let pane = bench.at("pane");
    std::fs::create_dir_all(pane.join("inside")).unwrap();
    bench.give_to_a_sandbox(&pane);
    let own = bench.at("own");
    let pointers = [victim.join(".git"), victim.join(".git/worktrees/own")];

    for pointer in pointers {
        let pointer = format!("gitdir: {}\n", pointer.display());
        std::fs::write(pane.join(".git"), pointer).unwrap();
        for folder in [pane.clone(), pane.join("inside")] {
            let refused = planned(&folder, "feat/x", None).unwrap_err();
            assert!(
                refused.contains("does not name this folder back"),
                "{refused}"
            );
        }
    }

    bench.give_to_a_sandbox(&own);
    let plan = planned(&own, "feat/x", None).unwrap();
    assert!(paneflow_home::is_the_same_folder(&plan.repo_root, &victim));
}

#[cfg(unix)]
#[test]
fn a_configuration_only_its_owner_reads_stays_so() {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o7777;
    for wanted in [0o600, 0o640, 0o664] {
        let bench = Bench::new();
        let _root = scoped_root(bench.at("worktrees"));
        let repo = bench.repo("repo");
        fixture::run(&repo, &["config", "remote.origin.url", "nowhere"]);
        fixture::run(
            &repo,
            &[
                "config",
                "remote.origin.fetch",
                "+refs/heads/*:refs/remotes/origin/*",
            ],
        );
        fixture::run(&repo, &["update-ref", "refs/remotes/origin/topic", "other"]);
        let config = repo.join(".git/config");
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(wanted)).unwrap();
        let _pane = open_a_pane_in(&bench, &repo);

        worktree::create_branch_checkout(&repo, "topic", Some("origin/topic")).unwrap();

        assert_eq!(
            fixture::run(&repo, &["config", "branch.topic.remote"]).trim(),
            "origin"
        );
        assert_eq!(mode(&config), wanted);
    }
}

#[cfg(unix)]
#[test]
fn what_paneflow_copies_of_a_configuration_is_only_read_by_its_owner() {
    use std::os::unix::fs::PermissionsExt as _;
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let _pane = open_a_pane_in(&bench, &repo);
    let seen = Rc::new(std::cell::RefCell::new(BTreeMap::new()));
    let found = Rc::clone(&seen);
    let _at_work = at_each_step(move |_| {
        let scratch = crate::snapshot::scratch_path("worktree").unwrap();
        for name in scratch_left() {
            let root = scratch.parent().unwrap().join(name);
            for inside in ["", ".git/config", "settings-of-the-user"] {
                let mode = root.join(inside).metadata().unwrap().permissions().mode();
                found.borrow_mut().insert(inside, mode & 0o777);
            }
        }
    });

    worktree::create_branch_checkout(&repo, "feat/x", None).unwrap();

    let expected = [
        ("", 0o700),
        (".git/config", 0o600),
        ("settings-of-the-user", 0o600),
    ];
    assert_eq!(*seen.borrow(), BTreeMap::from(expected));
}

#[test]
fn a_server_built_for_tests_sees_the_panes_open_in_the_home_it_serves() {
    let dir = tempfile::tempdir().unwrap();
    let (home, repo) = (dir.path().join("home"), dir.path().join("repo"));
    fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
    paneflow_home::serve_from(&home);
    paneflow_home::record_sandboxed_folder(&home, &repo).unwrap();
    let _pane = claim_as_a_pane(&home, &repo);

    let refused = worktree::switch_checkout(&repo, "topic", Some("HEAD")).unwrap_err();

    assert!(refused.contains("a sandboxed pane is open"), "{refused}");
}

const KILLED: i32 = 86;

const KILL_IN: &str = "PANEFLOW_TEST_KILL_A_CREATION_IN";

const KILL_AT: &str = "PANEFLOW_TEST_KILL_A_CREATION_AT";

#[test]
fn a_creation_another_test_kills() {
    let (Some(dir), Ok(at)) = (std::env::var_os(KILL_IN), std::env::var(KILL_AT)) else {
        return;
    };
    let dir = PathBuf::from(dir);
    let (kind, last) = at.split_once(' ').unwrap();
    let last: usize = last.parse().unwrap();
    read_sandboxed_folders_from(&dir.join("home"));
    let _root = scoped_root(dir.join("worktrees"));
    let repo = dir.join("repo");
    let _pane = claim_as_a_pane(&dir.join("home"), &repo);
    let step = Cell::new(0);
    let _killer = PaneAtWork::on(move |moment| {
        if matches!(moment, Moment::WhilePublishing | Moment::BetweenSteps) {
            step.set(step.get() + 1);
            if step.get() == last {
                std::process::exit(KILLED);
            }
        }
    });
    let (_, create) = CREATIONS[kind.parse::<usize>().unwrap()];
    create(&repo, "topic").unwrap();
}

fn kill_a_creation(dir: &Path, kind: usize, step: usize) -> bool {
    let temporary = dir.join("temporary");
    std::fs::create_dir(&temporary).unwrap();
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "--test-threads=1"])
        .arg("hardening::tests::beside::a_creation_another_test_kills")
        .env(KILL_IN, dir)
        .env(KILL_AT, format!("{kind} {step}"));
    for name in ["TMP", "TEMP", "TMPDIR"] {
        command.env(name, &temporary);
    }
    let output = command.output().unwrap();
    let killed = output.status.code() == Some(KILLED);
    assert!(killed || output.status.success(), "{output:?}");
    killed
}

fn scratch_folders_under(temporary: &Path) -> Vec<PathBuf> {
    let made_by = crate::snapshot::scratch_path("worktree").unwrap();
    let name = made_by.parent().unwrap().file_name().unwrap().to_owned();
    std::fs::read_dir(temporary)
        .unwrap()
        .map(|root| root.unwrap().path().join("cache").join(&name))
        .filter(|folder| folder.is_dir())
        .collect()
}

fn assert_git_finds_no_fault_but_a_worktree_without_head(repo: &Path, case: &str) {
    const REFERENCES_ARE_AT_FAULT: i32 = 8;
    let found = fixture::output(repo, &["fsck", "--strict"]);
    let faults = String::from_utf8_lossy(&found.stderr).into_owned();
    let expected: Vec<String> = std::fs::read_dir(repo.join(".git").join("worktrees"))
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| !entry.path().join("HEAD").exists())
        .map(|entry| {
            let name = entry.file_name().into_string().unwrap();
            format!("error: worktrees/{name}/HEAD: detached HEAD points at nothing")
        })
        .collect();
    assert!(
        faults
            .lines()
            .all(|fault| expected.iter().any(|expected| fault == expected)),
        "{case}: {faults}"
    );
    let code = if faults.is_empty() {
        0
    } else {
        REFERENCES_ARE_AT_FAULT
    };
    assert_eq!(found.status.code(), Some(code), "{case}: {faults}");
}

fn a_creation_killed_at_every_other_step_loses_nothing(kind: usize, first: usize) {
    let template = Bench::new();
    let origin = template.repo("repo");
    for (key, value) in [
        ("remote.origin.url", "nowhere"),
        ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
        ("branch.autoSetupMerge", "always"),
    ] {
        fixture::run(&origin, &["config", key, value]);
    }
    let (mut usable, mut refused) = (0, 0);
    for step in (first..).step_by(2) {
        let bench = Bench::new();
        let _root = scoped_root(bench.at("worktrees"));
        let repo = bench.at("repo");
        copy_folder(&origin, &repo);
        bench.give_to_a_sandbox(&repo);
        if !kill_a_creation(bench.dir.path(), kind, step) {
            break;
        }
        let case = format!("{} killed at step {step}", CREATIONS[kind].0);
        let temporary = bench.at("temporary");
        let scratch = scratch_folders_under(&temporary);
        assert_eq!(scratch.len(), 1, "{case}");
        let checkouts = checkouts_in(&bench.at("worktrees"));
        let mut commits = Vec::new();
        for checkout in &checkouts {
            let pointer = std::fs::read_to_string(checkout.join(".git")).unwrap_or_default();
            let names_the_repository = pointer.replace('\\', "/").contains("/repo/.git/worktrees/");
            assert!(
                pointer.is_empty() || names_the_repository,
                "{case}: {pointer}"
            );
            if !fixture::git_succeeds(checkout, &["status"]) {
                refused += 1;
                assert!(
                    !fixture::git_succeeds(checkout, &["rev-parse", "HEAD"]),
                    "{case}"
                );
                continue;
            }
            usable += 1;
            assert_eq!(
                fixture::run(checkout, &["status", "--porcelain"]),
                "",
                "{case}"
            );
            for lock in what_a_worktree_adds_to(&repo).1.into_keys() {
                if lock.ends_with(".lock") {
                    std::fs::remove_file(repo.join(".git").join(lock)).unwrap();
                }
            }
            std::fs::write(checkout.join("b.txt"), "b\n").unwrap();
            fixture::commit_all(checkout, "after the crash");
            let commit = fixture::run(checkout, &["rev-parse", "HEAD"]);
            let branch = fixture::run(checkout, &["branch", "--show-current"]);
            if !branch.trim().is_empty() {
                let reference = format!("refs/heads/{}", branch.trim());
                assert_eq!(
                    fixture::run(&repo, &["rev-parse", &reference]),
                    commit,
                    "{case}"
                );
            }
            commits.push(commit.trim().to_string());
        }
        for folder in scratch {
            crate::snapshot::sweep_stale(&folder, u64::MAX);
            let left = std::fs::read_dir(&folder).unwrap().count();
            assert_eq!(left, 0, "{case}");
        }
        for commit in commits {
            let commit = format!("{commit}^{{commit}}");
            fixture::run(&repo, &["cat-file", "-e", &commit]);
        }
        for checkout in &checkouts {
            if fixture::git_succeeds(checkout, &["status"]) {
                assert_eq!(
                    fixture::run(checkout, &["status", "--porcelain"]),
                    "",
                    "{case}"
                );
            }
        }
        if let Ok(made) = (CREATIONS[kind].1)(&repo, "topic") {
            assert_eq!(
                fixture::run(&made.path, &["status", "--porcelain"]),
                "",
                "{case}"
            );
            assert_git_finds_no_fault_but_a_worktree_without_head(&repo, &case);
        }
    }
    eprintln!("{usable} left usable, {refused} refused by Git");
    assert!(
        usable > 0 && refused > 0,
        "{usable} usable, {refused} refused"
    );
}

#[test]
fn a_new_branch_killed_at_each_odd_step_loses_nothing() {
    a_creation_killed_at_every_other_step_loses_nothing(0, 1);
}

#[test]
fn a_new_branch_killed_at_each_even_step_loses_nothing() {
    a_creation_killed_at_every_other_step_loses_nothing(0, 2);
}

#[test]
fn an_existing_branch_killed_at_each_odd_step_loses_nothing() {
    a_creation_killed_at_every_other_step_loses_nothing(1, 1);
}

#[test]
fn an_existing_branch_killed_at_each_even_step_loses_nothing() {
    a_creation_killed_at_every_other_step_loses_nothing(1, 2);
}

#[test]
fn a_detached_commit_killed_at_each_odd_step_loses_nothing() {
    a_creation_killed_at_every_other_step_loses_nothing(2, 1);
}

#[test]
fn a_detached_commit_killed_at_each_even_step_loses_nothing() {
    a_creation_killed_at_every_other_step_loses_nothing(2, 2);
}

#[test]
fn a_private_repository_that_may_hold_work_is_never_swept() {
    let bench = Bench::new();
    let scratch = bench.at("scratch");
    let make = |name: &str| {
        let git_dir = scratch.join(name).join(".git");
        std::fs::create_dir_all(git_dir.join("objects/info")).unwrap();
        std::fs::create_dir_all(git_dir.join("worktrees/named")).unwrap();
        git_dir
    };
    make("worktree-1-1-0");
    let with_objects = make("worktree-1-1-1").join("objects/ab");
    std::fs::create_dir(&with_objects).unwrap();
    let named = make("worktree-1-1-2").join("worktrees/named");
    let checkout = bench.at("checkout");
    std::fs::create_dir(&checkout).unwrap();
    let pointer = checkout.join(".git");
    std::fs::write(&pointer, format!("gitdir: {}\n", named.display())).unwrap();
    std::fs::write(named.join("gitdir"), format!("{}\n", pointer.display())).unwrap();
    let outside = folder_with_a_file(&bench, "outside");
    let view = make("config-1-1-3");
    std::fs::remove_dir_all(view.join("objects")).unwrap();
    link_directory(&outside, &view.join("objects")).unwrap();
    std::fs::write(scratch.join("index-1-1-4"), "").unwrap();
    let left = || {
        let mut names: Vec<String> = std::fs::read_dir(&scratch)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };

    crate::snapshot::sweep_stale(&scratch, u64::MAX);

    assert_eq!(left(), ["worktree-1-1-1", "worktree-1-1-2"]);
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
    std::fs::remove_file(&pointer).unwrap();
    crate::snapshot::sweep_stale(&scratch, u64::MAX);
    assert_eq!(left(), ["worktree-1-1-1"]);
}

#[test]
fn an_empty_folder_receives_a_worktree_and_stays_when_the_creation_fails() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    let _pane = open_a_pane_in(&bench, &repo);
    let place = bench.at("place");
    std::fs::create_dir(&place).unwrap();

    let refused = {
        let broken = place.clone();
        let _broken = at_each_step(move |step| {
            if step == 5 {
                std::fs::remove_file(broken.join(".git")).unwrap();
            }
        });
        worktree::add_worktree(&repo, &place, "feat/x", true, None).unwrap_err()
    };
    assert!(!refused.contains("could not undo"), "{refused}");
    assert_eq!(everything_in(&place), BTreeMap::new());

    worktree::add_worktree(&repo, &place, "feat/x", true, None).unwrap();
    assert_eq!(fixture::run(&place, &["status", "--porcelain"]), "");
    let refused = worktree::add_worktree(&repo, &place, "feat/y", true, None).unwrap_err();
    assert!(refused.contains("cannot be created"), "{refused}");
    assert_eq!(fixture::run(&place, &["status", "--porcelain"]), "");
}

#[test]
fn a_lock_a_crash_left_is_named_with_what_to_do() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let _pane = open_a_pane_in(&bench, &repo);
    let lock = repo.join(".git/refs/heads/topic.lock");
    std::fs::write(&lock, "").unwrap();

    let refused = worktree::create_branch_checkout(&repo, "topic", None).unwrap_err();

    assert!(
        refused.contains("topic.lock: delete that file"),
        "{refused}"
    );
    std::fs::remove_file(&lock).unwrap();
    worktree::create_branch_checkout(&repo, "topic", None).unwrap();
}

#[test]
fn a_creation_that_fails_leaves_and_names_what_the_user_added_meanwhile() {
    for (is_new, failing_step) in [(false, 2), (true, 2), (false, 5), (true, 5)] {
        let bench = Bench::new();
        let repo = bench.repo("repo");
        std::fs::create_dir_all(repo.join("in/deep")).unwrap();
        std::fs::write(repo.join("in/deep/c.txt"), "c\n").unwrap();
        std::fs::write(repo.join("in/d.txt"), "d\n").unwrap();
        fixture::commit_all(&repo, "deep");
        let before = what_a_worktree_adds_to(&repo);
        let _pane = open_a_pane_in(&bench, &repo);
        let outside = folder_with_a_file(&bench, "outside");
        let place = bench.at("place");
        if !is_new {
            std::fs::create_dir(&place).unwrap();
        }
        let refused = {
            let (users, outside) = (place.clone(), outside.clone());
            let _user = at_each_step(move |step| {
                if step == failing_step {
                    std::fs::write(users.join("mine"), "mine\n").unwrap();
                    std::fs::write(users.join("in/deep/mine"), "mine\n").unwrap();
                    std::fs::write(users.join("a.txt"), "changed by the user\n").unwrap();
                    link(&outside, &users.join("link"));
                    std::fs::remove_file(users.join(".git")).unwrap();
                }
            });
            worktree::add_worktree(&repo, &place, "feat/x", true, None).unwrap_err()
        };

        let case = format!("new {is_new} at {failing_step}: {refused}");
        let left = everything_in(&place);
        let files: Vec<String> = left.keys().map(|name| name.replace('\\', "/")).collect();
        let expected = ["a.txt", "in", "in/deep", "in/deep/mine", "link", "mine"];
        assert_eq!(files, expected, "{case}");
        assert_eq!(left["a.txt"], b"changed by the user\n", "{case}");
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1, "{case}");
        for name in ["a.txt", "mine", "link"] {
            assert!(refused.contains(name), "{case}");
        }
        assert!(!refused.contains("d.txt"), "{case}");
        assert_eq!(what_a_worktree_adds_to(&repo), before, "{case}");
    }
}

#[test]
fn a_failure_before_the_files_are_written_leaves_a_file_the_user_added() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    let _pane = open_a_pane_in(&bench, &repo);
    let place = bench.at("place");
    std::fs::create_dir(&place).unwrap();
    let refused = {
        let users = place.clone();
        let _user = at_each_step(move |step| {
            if step == 1 {
                std::fs::write(users.join("a.txt"), "a\n").unwrap();
                std::fs::write(users.join(".git"), "mine\n").unwrap();
            }
        });
        worktree::add_worktree(&repo, &place, "feat/x", true, None).unwrap_err()
    };

    let kept = everything_in(&place);
    assert_eq!(kept["a.txt"], b"a\n", "{refused}");
    assert_eq!(kept[".git"], b"mine\n", "{refused}");
    assert!(refused.contains(".git, a.txt"), "{refused}");
}

#[test]
fn a_checkout_that_stops_midway_takes_back_the_files_it_wrote() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    std::fs::write(repo.join("z.txt"), "z\n").unwrap();
    std::fs::write(repo.join(".gitattributes"), "z.txt filter=broken\n").unwrap();
    fixture::commit_all(&repo, "broken");
    let global = bench.at("global");
    let broken = "[filter \"broken\"]\n\tsmudge = false\n\tclean = cat\n\trequired = true\n";
    std::fs::write(&global, broken).unwrap();
    let named = (
        "GIT_CONFIG_GLOBAL".to_string(),
        global.display().to_string(),
    );
    let plain = crate::repo::canonicalize_or(&repo);
    crate::directory_env::publish(vec![(plain, vec![named])]);
    let _pane = open_a_pane_in(&bench, &repo);
    let place = bench.at("place");

    let refused = worktree::add_worktree(&repo, &place, "feat/x", true, None).unwrap_err();

    assert!(refused.contains("smudge filter broken failed"), "{refused}");
    assert!(!refused.contains("could not undo"), "{refused}");
    assert!(!place.exists(), "{refused}");
}

#[test]
fn a_commit_the_user_made_in_the_new_worktree_is_never_undone() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    let _pane = open_a_pane_in(&bench, &repo);
    let (place, second) = (bench.at("place"), bench.at("second"));
    let refused = {
        let (users, made, second) = (repo.clone(), place.clone(), second.clone());
        let done = Cell::new(false);
        let _user = PaneAtWork::on(move |moment| {
            let is_usable = users.join(".git/worktrees/place/HEAD").exists();
            if moment == Moment::BetweenSteps && is_usable && !done.replace(true) {
                let second = second.display().to_string();
                fixture::run(&users, &["worktree", "add", "-q", "-f", &second, "feat/x"]);
                std::fs::write(made.join("b.txt"), "b\n").unwrap();
                fixture::commit_all(&made, "by the user");
            }
        });
        worktree::add_worktree(&repo, &place, "feat/x", true, None).unwrap_err()
    };

    assert!(refused.contains("was just checked out at"), "{refused}");
    assert!(refused.contains("already on another commit"), "{refused}");
    assert_eq!(fixture::run(&place, &["status", "--porcelain"]), "");
    let subject = fixture::run(&repo, &["log", "-1", "--format=%s", "feat/x"]);
    assert_eq!(subject.trim(), "by the user");
}

#[test]
fn a_git_that_runs_out_of_time_is_never_taken_for_an_answer() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    let _slow = crate::command::OutOfTime::from_now();
    for refused in [
        worktree::validate_branch_name(&repo, "feat/x").unwrap_err(),
        worktree::resolve_base_commit(&repo, None).unwrap_err(),
        worktree::branch_exists(&repo, "main").unwrap_err(),
    ] {
        assert!(refused.contains("exceeded its deadline"), "{refused}");
    }
}

#[test]
fn a_commit_the_user_made_is_kept_when_git_runs_out_of_time() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    let _pane = open_a_pane_in(&bench, &repo);
    let place = bench.at("place");
    let refused = {
        let (users, made) = (repo.clone(), place.clone());
        let slow = std::cell::RefCell::new(None);
        let _user = PaneAtWork::on(move |moment| {
            let is_usable = users.join(".git/worktrees/place/HEAD").exists();
            if moment == Moment::BetweenSteps && is_usable && slow.borrow().is_none() {
                std::fs::write(made.join("b.txt"), "b\n").unwrap();
                fixture::commit_all(&made, "by the user");
                *slow.borrow_mut() = Some(crate::command::OutOfTime::from_now());
            }
        });
        worktree::add_worktree(&repo, &place, "feat/x", true, None).unwrap_err()
    };

    assert!(refused.contains("cannot tell whether"), "{refused}");
    assert_eq!(fixture::run(&place, &["status", "--porcelain"]), "");
    let subject = fixture::run(&repo, &["log", "-1", "--format=%s", "feat/x"]);
    assert_eq!(subject.trim(), "by the user");
}

#[test]
fn a_commit_the_user_made_is_kept_when_git_cannot_read_it() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let _pane = open_a_pane_in(&bench, &repo);
    let aside = bench.at("aside");
    let made = Rc::new(RefCell::new(None));
    let refused = {
        let (users, aside, made) = (repo.clone(), aside.clone(), Rc::clone(&made));
        let slow = RefCell::new(None);
        let _user = PaneAtWork::on(move |moment| {
            if moment != Moment::BetweenSteps || slow.borrow().is_some() {
                return;
            }
            let Some(entry) = std::fs::read_dir(users.join(".git/worktrees"))
                .ok()
                .and_then(|mut entries| entries.next())
                .map(|entry| entry.unwrap().path())
                .filter(|entry| entry.join("HEAD").exists())
            else {
                return;
            };
            let pointer = std::fs::read_to_string(entry.join("gitdir")).unwrap();
            let place = Path::new(pointer.trim()).parent().unwrap().to_path_buf();
            std::fs::write(place.join("b.txt"), "b\n").unwrap();
            fixture::commit_all(&place, "by the user");
            let commit = fixture::run(&place, &["rev-parse", "HEAD"]);
            let (folder, file) = commit.trim().split_at(2);
            let object = users.join(".git/objects").join(folder).join(file);
            std::fs::rename(&object, &aside).unwrap();
            *made.borrow_mut() = Some((place, object));
            *slow.borrow_mut() = Some(crate::command::OutOfTime::once_after(0));
        });
        worktree::create_detached_checkout(&repo, None).unwrap_err()
    };
    let (place, object) = made.take().unwrap();
    std::fs::rename(&aside, &object).unwrap();

    assert!(refused.contains("exceeded its deadline"), "{refused}");
    let kept = fixture::run(&repo, &["log", "--all", "--format=%s"]);
    assert!(kept.contains("by the user"), "{kept}{refused}");
    assert_eq!(fixture::run(&place, &["status", "--porcelain"]), "");
    assert!(refused.contains("already on another commit"), "{refused}");
}

#[test]
fn a_commit_the_user_made_is_kept_when_the_git_directory_becomes_a_link() {
    for (kind, create) in CREATIONS {
        let bench = Bench::new();
        let _root = scoped_root(bench.at("worktrees"));
        let repo = bench.repo("repo");
        let _pane = open_a_pane_in(&bench, &repo);
        let (git_dir, aside) = (repo.join(".git"), repo.join("aside"));
        let outside = bench.at("outside");
        copy_folder(&git_dir, &outside);
        let untouched = everything_in(&outside);
        let place = Rc::new(RefCell::new(None));
        let refused = {
            let (git_dir, aside, outside) = (git_dir.clone(), aside.clone(), outside.clone());
            let (checkouts, place) = (bench.at("worktrees"), Rc::clone(&place));
            let slow = RefCell::new(None);
            let _user = PaneAtWork::on(move |moment| {
                if moment != Moment::BetweenSteps || slow.borrow().is_some() {
                    return;
                }
                let Some(made) = checkouts_in(&checkouts).pop() else {
                    return;
                };
                let pointer = std::fs::read_to_string(made.join(".git")).unwrap_or_default();
                let entry = pointer.trim().trim_start_matches("gitdir: ");
                if entry.is_empty() || !Path::new(entry).join("HEAD").exists() {
                    return;
                }
                fixture::run(&made, &["checkout", "-q", "--detach"]);
                std::fs::write(made.join("b.txt"), "b\n").unwrap();
                fixture::commit_all(&made, "by the user");
                if std::fs::rename(&git_dir, &aside).is_ok() {
                    link_directory(&outside, &git_dir).unwrap();
                }
                *place.borrow_mut() = Some(made);
                *slow.borrow_mut() = Some(crate::command::OutOfTime::once_after(0));
            });
            create(&repo, "feat/x").unwrap_err()
        };
        if aside.exists() {
            unlink_directory(&git_dir).unwrap();
            std::fs::rename(&aside, &git_dir).unwrap();
        }
        let place = place.take().unwrap();

        assert_eq!(everything_in(&outside), untouched, "{kind}: {refused}");
        let subject = fixture::run(&place, &["log", "-1", "--format=%s"]);
        assert_eq!(subject.trim(), "by the user", "{kind}: {refused}");
        assert_eq!(fixture::run(&place, &["status", "--porcelain"]), "");
        let named = format!(
            "The worktree at {} is left",
            crate::work_tree::shown(&crate::repo::canonicalize_or(&place))
        );
        assert!(refused.contains(&named), "{kind}: {refused}");
    }
}

#[test]
fn a_leftover_is_refused_with_how_to_clear_it_and_no_name_in_a_command() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let made = worktree::create_branch_checkout(&repo, "feat/planted", None).unwrap();
    std::fs::remove_file(made.path.join(".git")).unwrap();
    let place = made.path.display().to_string();

    let refused = worktree::prepare_branch_checkout(&repo, "feat/planted").unwrap_err();

    assert!(refused.starts_with(&place), "{refused}");
    let (_, how) = refused.split_once("To clear it").unwrap();
    assert!(how.contains("'git worktree unlock <path>'"), "{refused}");
    assert!(how.contains("'git worktree prune'"), "{refused}");
    assert!(!how.contains("planted"), "{refused}");
    std::fs::remove_dir_all(&made.path).unwrap();
    fixture::run(&repo, &["worktree", "prune"]);
    let again = worktree::prepare_branch_checkout(&repo, "feat/planted").unwrap();
    assert!(again.created);
}

#[test]
fn two_worktrees_are_created_at_once_beside_a_pane_in_a_repository_without_any() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let _pane = open_a_pane_in(&bench, &repo);
    let worktrees = repo.join(".git").join("worktrees");
    assert!(!worktrees.exists());
    let second = Rc::new(RefCell::new(None));
    let first = {
        let (repo, second) = (repo.clone(), Rc::clone(&second));
        let _meanwhile = PaneAtWork::on(move |moment| {
            if moment == Moment::BetweenSteps && worktrees.exists() && second.borrow().is_none() {
                let repo = repo.clone();
                let made = std::thread::spawn(move || {
                    worktree::create_branch_checkout(&repo, "feat/second", None)
                });
                *second.borrow_mut() = Some(made.join().unwrap());
            }
        });
        worktree::create_branch_checkout(&bench.at("repo"), "feat/first", None)
    };
    let second = second.take().expect("the second creation ran");
    assert!(first.is_ok(), "{first:?}");
    assert!(second.is_ok(), "{second:?}");
}

#[test]
fn a_failed_creation_says_nothing_of_the_folder_another_one_uses() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let _pane = open_a_pane_in(&bench, &repo);
    let worktrees = repo.join(".git").join("worktrees");
    let (go_on, waits) = std::sync::mpsc::channel::<()>();
    let waits = RefCell::new(Some(waits));
    let second = Rc::new(RefCell::new(None));
    let refused = {
        let (repo, second) = (repo.clone(), Rc::clone(&second));
        let _meanwhile = PaneAtWork::on(move |moment| {
            if moment != Moment::BetweenSteps || !worktrees.exists() {
                return;
            }
            let Some(waits) = waits.take() else {
                return;
            };
            let (is_registered, registered) = std::sync::mpsc::channel();
            let (of_the_second, worktrees) = (repo.clone(), worktrees.clone());
            *second.borrow_mut() = Some(std::thread::spawn(move || {
                let waits = Cell::new(Some(waits));
                let _first = PaneAtWork::on(move |moment| {
                    let entries = std::fs::read_dir(&worktrees).map_or(0, Iterator::count);
                    if moment == Moment::BetweenSteps
                        && entries == 2
                        && let Some(waits) = waits.take()
                    {
                        is_registered.send(()).unwrap();
                        waits.recv().unwrap();
                    }
                });
                worktree::create_branch_checkout(&of_the_second, "second", None)
            }));
            registered.recv().unwrap();
            fixture::run(&repo, &["branch", "first"]);
        });
        worktree::create_branch_checkout(&bench.at("repo"), "first", None).unwrap_err()
    };
    go_on.send(()).unwrap();
    let second = second.take().unwrap().join().unwrap();

    assert!(refused.contains("'first' already exists"), "{refused}");
    assert!(!refused.contains("could not undo"), "{refused}");
    assert!(second.is_ok(), "{second:?}");
}

fn a_creation_that_fails_while(
    bench: &Bench,
    repo: &Path,
    act: impl FnOnce(PathBuf) + 'static,
    while_in_use: impl Fn() + 'static,
) -> String {
    let worktrees = crate::repo::canonicalize_or(&repo.join(".git")).join("worktrees");
    let (of_the_user, act) = (repo.to_path_buf(), Cell::new(Some(act)));
    let _meanwhile = PaneAtWork::on(move |moment| {
        if moment == Moment::WhileAFolderIsInUse {
            while_in_use();
        }
        if moment == Moment::BetweenSteps
            && worktrees.exists()
            && let Some(act) = act.take()
        {
            act(worktrees.clone());
            fixture::run(&of_the_user, &["branch", "first"]);
        }
    });
    worktree::create_branch_checkout(&bench.at("repo"), "first", None).unwrap_err()
}

#[cfg(windows)]
#[test]
fn a_failed_creation_names_the_empty_folder_another_program_keeps_open() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let _pane = open_a_pane_in(&bench, &repo);
    let held = Rc::new(RefCell::new(None));
    let holder = Rc::clone(&held);

    let hold = move |worktrees: PathBuf| {
        *holder.borrow_mut() = Some(paneflow_home::held::Folder::at(&worktrees).unwrap());
    };
    let refused = a_creation_that_fails_while(&bench, &repo, hold, || {});

    let worktrees = held.take().unwrap().path().to_path_buf();
    assert!(
        std::fs::read_dir(&worktrees).unwrap().next().is_none(),
        "{refused}"
    );
    let named = format!("a folder is left ({}", crate::work_tree::shown(&worktrees));
    assert!(refused.contains(&named), "{refused}");
}

#[test]
fn a_failed_creation_deletes_its_folder_once_another_program_closes_it() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let _pane = open_a_pane_in(&bench, &repo);
    let held = Rc::new(RefCell::new(None));
    let (holder, closer) = (Rc::clone(&held), Rc::clone(&held));

    let hold = move |worktrees: PathBuf| {
        *holder.borrow_mut() = Some(paneflow_home::held::Folder::at(&worktrees).unwrap());
    };
    let refused = a_creation_that_fails_while(&bench, &repo, hold, move || {
        drop(closer.take());
    });

    assert_eq!(held.borrow().is_none(), cfg!(windows), "{refused}");
    assert!(!refused.contains("could not undo"), "{refused}");
    assert!(!repo.join(".git").join("worktrees").exists(), "{refused}");
}

#[test]
fn a_failed_creation_leaves_what_took_the_place_of_its_folder() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let _pane = open_a_pane_in(&bench, &repo);
    let outside = folder_with_a_file(&bench, "outside");
    let (aside, target) = (bench.at("aside"), outside.clone());
    let moved = Rc::new(Cell::new(false));
    let did_move = Rc::clone(&moved);

    let replace = move |worktrees: PathBuf| {
        if std::fs::rename(&worktrees, &aside).is_ok() {
            link_directory(&target, &worktrees).unwrap();
            did_move.set(true);
        }
    };
    let refused = a_creation_that_fails_while(&bench, &repo, replace, || {});

    assert_eq!(moved.get(), cfg!(unix), "{refused}");
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1, "{refused}");
    assert_eq!(
        refused.contains("a folder is left ("),
        moved.get(),
        "{refused}"
    );
    assert!(!refused.contains("an empty folder"), "{refused}");
}

#[cfg(windows)]
#[test]
fn a_creation_waits_for_a_failed_one_to_finish_deleting_the_shared_folder() {
    use std::os::windows::fs::OpenOptionsExt as _;
    const READ_AND_DELETE: u32 = 0x0001_0001;
    const FOLDER: u32 = 0x0200_0000;

    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let _pane = open_a_pane_in(&bench, &repo);
    let worktrees = repo.join(".git").join("worktrees");
    let deleting = RefCell::new(None);
    let made = {
        let _failed = PaneAtWork::on(move |moment| {
            if moment == Moment::WhileAFolderIsInUse {
                drop(deleting.take());
            }
            if moment == Moment::WhilePublishing && !worktrees.exists() {
                std::fs::create_dir(&worktrees).unwrap();
                *deleting.borrow_mut() = Some(
                    std::fs::OpenOptions::new()
                        .access_mode(READ_AND_DELETE)
                        .custom_flags(FOLDER)
                        .open(&worktrees)
                        .unwrap(),
                );
            }
        });
        worktree::create_branch_checkout(&repo, "first", None)
    };

    assert!(made.is_ok(), "{made:?}");
}

#[test]
fn a_creation_survives_a_failed_one_deleting_each_folder_it_just_opened() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let _pane = open_a_pane_in(&bench, &repo);
    let shared = ["refs/heads/topic", "logs/refs/heads/topic", "worktrees"]
        .map(|name| repo.join(".git").join(name));
    let deleted = Rc::new(RefCell::new(Vec::new()));
    let made = {
        let (shared, deleted) = (shared.clone(), Rc::clone(&deleted));
        let _failed = PaneAtWork::on(move |moment| {
            if moment != Moment::BeforeTheFolderIsUsed {
                return;
            }
            for folder in &shared {
                if !deleted.borrow().contains(folder) && std::fs::remove_dir(folder).is_ok() {
                    deleted.borrow_mut().push(folder.clone());
                }
            }
        });
        worktree::create_branch_checkout(&repo, "topic/first", None)
    };

    assert!(made.is_ok(), "{made:?}");
    assert_eq!(deleted.borrow().len(), if cfg!(unix) { 3 } else { 0 });
    assert!(shared[0].join("first").is_file());
    assert!(shared[1].join("first").is_file());
    assert_eq!(std::fs::read_dir(&shared[2]).unwrap().count(), 1);
}
