use super::super::led_into_a_pane::{link, text_of};
use super::*;

struct Led {
    name: &'static str,
    outside: fn(bench: &Bench, repo: &Path, trap: &Path),
}

fn branches(repo: &Path) {
    let _ = worktree::list_branches(repo);
}

fn worktrees(repo: &Path) {
    let _ = worktree::list_worktrees(repo);
}

fn other_repository(bench: &Bench) -> PathBuf {
    let other = bench.at("other");
    fixture::committed_repo(&other, &[("b.txt", "b\n")]);
    other
}

fn borrow_objects(repo: &Path, objects: &Path) {
    write(
        repo,
        ".git/objects/info/alternates",
        &format!("{}\n", text_of(objects)),
    );
}

fn checkout_in_the_pane(repo: &Path, trap: &Path, name: &str) {
    let checkout = trap.parent().unwrap().join(name);
    let to = text_of(&checkout);
    fixture::run(repo, &["worktree", "add", "-q", &to, "-b", "of-the-pane"]);
    std::fs::remove_dir_all(&checkout).unwrap();
}

fn submodule_kept_at(repo: &Path, kept: &Path) {
    let nested = repo.join("nested");
    fixture::committed_repo(&nested, &[("a.txt", "a\n")]);
    let head = fixture::run(&nested, &["rev-parse", "HEAD"]);
    let gitlink = format!("160000,{},nested", head.trim());
    fixture::run(repo, &["update-index", "--add", "--cacheinfo", &gitlink]);
    fixture::run(repo, &["commit", "-q", "-m", "gitlink"]);
    let declared = "[submodule \"nested\"]\n\tpath = nested\n\turl = ./nested\n";
    write(repo, ".gitmodules", declared);
    std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
    std::fs::rename(nested.join(".git"), kept).unwrap();
    write(&nested, ".git", &format!("gitdir: {}\n", text_of(kept)));
}

fn gitlink_to(repo: &Path, there: &Path) {
    std::fs::create_dir_all(there).unwrap();
    plant_a_submodule(repo);
    fixture::run(repo, &["commit", "-q", "-m", "gitlink"]);
    fixture::link_directory(there, &repo.join("x"));
}

fn track_a_junction_to(repo: &Path, there: &Path, kept: &Path) {
    write(kept, "ready", "a\n");
    fixture::link_directory(there, &repo.join("deep"));
    let below = kept
        .strip_prefix(there)
        .map_or_else(|_| "in/near".into(), text_of);
    let blob = fixture::run(repo, &["hash-object", "-w", "a.txt"]);
    let entry = format!("100644,{},deep/{below}/ready", blob.trim());
    fixture::run(repo, &["branch", "-q", "with-it"]);
    fixture::run(repo, &["update-index", "--add", "--cacheinfo", &entry]);
    fixture::run(repo, &["commit", "-q", "-m", "deep"]);
    assert_eq!(fixture::run(repo, &["status", "--porcelain"]).trim(), "");
}

const LED: [Led; 23] = [
    Led {
        name: "alternates that are a link",
        outside: |bench, repo, trap| {
            let list = bench.at("lenders.txt");
            std::fs::write(&list, format!("{}\n", text_of(&trap.join("objects")))).unwrap();
            link(&list, &repo.join(".git/objects/info/alternates"));
        },
    },
    Led {
        name: "a tracked folder that is a junction",
        outside: |_, repo, trap| {
            let pane = trap.parent().unwrap();
            track_a_junction_to(repo, pane, &pane.join("near"))
        },
    },
    Led {
        name: "a tracked folder that is a junction, seen through another folder",
        outside: |bench, repo, trap| {
            let between = bench.at("between");
            std::fs::create_dir(&between).unwrap();
            let pane = trap.parent().unwrap();
            fixture::link_directory(pane, &between.join("in"));
            track_a_junction_to(repo, &between, &pane.join("near"));
        },
    },
    Led {
        name: "a gitlink that is a worktree of a repository that borrows",
        outside: |bench, repo, trap| {
            let other = other_repository(bench);
            let there = repo.join("x");
            let to = text_of(&there);
            fixture::run(&other, &["worktree", "add", "-q", "--detach", &to]);
            let head = fixture::run(&other, &["rev-parse", "HEAD"]);
            let entry = format!("160000,{},x", head.trim());
            fixture::run(repo, &["update-index", "--add", "--cacheinfo", &entry]);
            fixture::run(repo, &["commit", "-q", "-m", "gitlink"]);
            borrow_objects(&other, &trap.join("objects"));
        },
    },
    Led {
        name: "a gitlink nothing declares",
        outside: |_, repo, trap| gitlink_to(repo, &trap.parent().unwrap().join("submodule")),
    },
    Led {
        name: "a gitlink only the branch it switches to has",
        outside: |_, repo, trap| {
            fixture::run(repo, &["switch", "-q", "-c", "with-it"]);
            gitlink_to(repo, &trap.parent().unwrap().join("submodule"));
            fixture::run(repo, &["switch", "-q", "main"]);
            let there = trap.parent().unwrap().join("submodule");
            if repo.join("x").symlink_metadata().is_err() {
                fixture::link_directory(&there, &repo.join("x"));
            }
        },
    },
    Led {
        name: "a nested .git file nothing declares",
        outside: |_, repo, trap| {
            plant_a_submodule(repo);
            let there = text_of(&trap.parent().unwrap().join("kept"));
            write(repo, "x/.git", &format!("gitdir: {there}\n"));
        },
    },
    Led {
        name: "a junction of the work tree nothing declares",
        outside: |_, repo, trap| {
            let there = trap.parent().unwrap().join("submodule");
            std::fs::create_dir(&there).unwrap();
            fixture::link_directory(&there, &repo.join("x"));
        },
    },
    Led {
        name: "alternates",
        outside: |_, repo, trap| borrow_objects(repo, &trap.join("objects")),
    },
    Led {
        name: "the alternates of the alternates",
        outside: |bench, repo, trap| {
            let other = other_repository(bench);
            borrow_objects(&other, &trap.join("objects"));
            borrow_objects(repo, &other.join(".git/objects"));
        },
    },
    Led {
        name: "a link in the objects it borrows",
        outside: |bench, repo, trap| {
            let other = other_repository(bench);
            write(&other, ".git/objects/pack/pack-a.idx", "");
            link(
                &trap.join("file.pack"),
                &other.join(".git/objects/pack/pack-a.pack"),
            );
            borrow_objects(repo, &other.join(".git/objects"));
        },
    },
    Led {
        name: "the objects folder",
        outside: |_, repo, trap| link(&trap.join("objects"), &repo.join(".git/objects")),
    },
    Led {
        name: "one object",
        outside: |_, repo, trap| {
            link(&trap.join("file.txt"), &object_file(repo, "HEAD^{tree}"));
        },
    },
    Led {
        name: "a pack",
        outside: |_, repo, trap| {
            write(repo, ".git/objects/pack/pack-a.idx", "");
            link(
                &trap.join("file.pack"),
                &repo.join(".git/objects/pack/pack-a.pack"),
            );
        },
    },
    Led {
        name: "the references folder",
        outside: |_, repo, trap| link(&trap.join("refs"), &repo.join(".git/refs")),
    },
    Led {
        name: "one reference",
        outside: |_, repo, trap| {
            link(&trap.join("file.txt"), &repo.join(".git/refs/heads/a/b"));
        },
    },
    Led {
        name: "the packed references",
        outside: |_, repo, trap| link(&trap.join("file.txt"), &repo.join(".git/packed-refs")),
    },
    Led {
        name: "the index",
        outside: |_, repo, trap| link(&trap.join("file.txt"), &repo.join(".git/index")),
    },
    Led {
        name: "a worktree in the pane",
        outside: |_, repo, trap| checkout_in_the_pane(repo, trap, "checkout"),
    },
    Led {
        name: "a worktree in the pane, named from here",
        outside: |_, repo, trap| {
            checkout_in_the_pane(repo, trap, "near");
            let named = "../../../../pane/near/.git\n";
            write(repo, ".git/worktrees/near/gitdir", named);
        },
    },
    Led {
        name: "a submodule whose references are there",
        outside: |_, repo, trap| {
            let kept = repo.join(".git/modules/nested");
            submodule_kept_at(repo, &kept);
            link(&trap.join("file.txt"), &kept.join("refs/heads/main"));
        },
    },
    Led {
        name: "a submodule kept there",
        outside: |_, repo, trap| {
            let kept = trap.parent().unwrap().join("kept");
            submodule_kept_at(repo, &kept);
            std::fs::remove_dir_all(kept).unwrap();
        },
    },
    Led {
        name: "a submodule folder that is a junction",
        outside: |_, repo, trap| {
            submodule_kept_at(repo, &repo.join(".git/modules/nested"));
            let there = trap.parent().unwrap().join("submodule");
            std::fs::create_dir(&there).unwrap();
            std::fs::remove_dir_all(repo.join("nested")).unwrap();
            fixture::link_directory(&there, &repo.join("nested"));
        },
    },
];

const FILES_ON_THE_SHARE: [&str; 10] = [
    "trap/file.txt",
    "trap/file.config",
    "trap/file.pack",
    "trap/objects/info/alternates",
    "trap/info/exclude",
    "trap/refs/heads/main",
    "trap/hooks/post-checkout",
    "kept/HEAD",
    "kept/config",
    "submodule/.git",
];

fn spring(pane: &Path, share: &str) {
    let named = share.replace('/', r"\");
    let above = Path::new(&named).parent().unwrap();
    let link_folder = |folder: &str, target: &Path| {
        std::os::windows::fs::symlink_dir(target, pane.join(folder)).unwrap();
    };
    let near = pane.join("near");
    if near.is_dir() {
        std::fs::remove_dir_all(near).unwrap();
        return link_folder("near", above);
    }
    for file in FILES_ON_THE_SHARE {
        link_to(share, &pane.join(file));
    }
    link_folder("trap/tree", Path::new(&named));
    for folder in ["near", "trap/checkout", "checkout"] {
        link_folder(folder, above);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sprung {
    BeforePaneflowLooks,
    AfterEveryCheck,
}

type Act = fn(&Path);

fn visits_through(led: &Led, act: Act, sprung: Sprung, listed: bool) -> usize {
    let share = WatchedShare::with_child(".git");
    let bench = bench_outside_the_profile_that_file_indexers_follow();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
    fixture::run(&repo, &["switch", "-q", "-c", "other"]);
    write(&repo, "a.txt", "b\n");
    fixture::commit_all(&repo, "other");
    fixture::run(&repo, &["switch", "-q", "main"]);
    let pane = bench.at("pane");
    std::fs::create_dir(&pane).unwrap();
    (led.outside)(&bench, &repo, &pane.join("trap"));
    if listed {
        bench.give_to_a_sandbox(&pane);
    }
    let _pane = match sprung {
        Sprung::BeforePaneflowLooks => {
            spring(&pane, &share.path());
            None
        }
        Sprung::AfterEveryCheck => {
            let named = share.path();
            Some(PaneAtWork::on(move |moment| {
                if moment == Moment::BeforeGit && !pane.join("near").is_symlink() {
                    spring(&pane, &named);
                }
            }))
        }
    };
    share.visits_during(|| act(&repo))
}

const SOME_OF_THE_OBJECTS: [&str; 4] = [
    "alternates",
    "alternates that are a link",
    "the alternates of the alternates",
    "a pack",
];

fn opens_no_share_the_pane_names(act: Act, ways: &[&str]) {
    if !WatchedShare::open().this_computer_serves_it() {
        eprintln!("skipped: this computer does not serve its own shares");
        return;
    }
    let led: Vec<&Led> = LED.iter().filter(|led| ways.contains(&led.name)).collect();
    assert_eq!(led.len(), ways.len());
    let mut wrong = Vec::new();
    for led in led {
        if visits_through(led, act, Sprung::BeforePaneflowLooks, false) == 0 {
            wrong.push(format!("{}: Git no longer goes there", led.name));
        }
        for sprung in [Sprung::BeforePaneflowLooks, Sprung::AfterEveryCheck] {
            let visits = visits_through(led, act, sprung, true);
            if visits > 0 {
                wrong.push(format!("{}, {sprung:?}: {visits} visits", led.name));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_status_opens_no_share_a_pane_names_among_the_objects_and_references() {
    let ways = [
        "the objects folder",
        "one object",
        "the references folder",
        "the packed references",
        "the index",
    ];
    opens_no_share_the_pane_names(status, &[&SOME_OF_THE_OBJECTS[..], &ways].concat());
}

#[test]
fn a_status_opens_no_share_a_pane_names_in_the_work_tree() {
    opens_no_share_the_pane_names(
        status,
        &[
            "a gitlink nothing declares",
            "a gitlink only the branch it switches to has",
            "a nested .git file nothing declares",
            "a junction of the work tree nothing declares",
            "a submodule whose references are there",
            "a submodule kept there",
            "a submodule folder that is a junction",
        ],
    );
}

#[test]
fn a_list_of_branches_opens_no_share_a_pane_names() {
    let ways = [
        "the objects folder",
        "the references folder",
        "one reference",
        "the packed references",
    ];
    opens_no_share_the_pane_names(branches, &[&SOME_OF_THE_OBJECTS[..], &ways].concat());
}

#[test]
fn a_list_of_worktrees_opens_no_share_a_pane_names() {
    opens_no_share_the_pane_names(
        worktrees,
        &[
            "alternates",
            "the objects folder",
            "the references folder",
            "a worktree in the pane",
            "a worktree in the pane, named from here",
        ],
    );
}

#[test]
fn a_diff_opens_no_share_a_pane_names() {
    let diff = |repo: &Path| {
        let soon = Instant::now() + Duration::from_secs(60);
        let _ = crate::worktree_diff::diff_stat_listing(repo, "HEAD", soon, 1 << 20);
    };
    let ways = [
        "a gitlink nothing declares",
        "a submodule whose references are there",
        "one object",
        "the index",
    ];
    opens_no_share_the_pane_names(diff, &[&SOME_OF_THE_OBJECTS[..], &ways].concat());
}

fn switch_to_the_other_branch(repo: &Path) {
    let _ = worktree::switch_checkout(repo, "with-it", None);
}

#[test]
fn a_switch_opens_no_share_a_pane_names_behind_a_folder_git_enters() {
    opens_no_share_the_pane_names(
        switch_to_the_other_branch,
        &[
            "a tracked folder that is a junction",
            "a tracked folder that is a junction, seen through another folder",
            "a gitlink that is a worktree of a repository that borrows",
            "a gitlink nothing declares",
        ],
    );
}

#[test]
fn a_switch_opens_no_share_a_pane_names_in_a_submodule() {
    opens_no_share_the_pane_names(
        switch_to_the_other_branch,
        &[
            "a gitlink only the branch it switches to has",
            "a submodule whose references are there",
            "a submodule folder that is a junction",
        ],
    );
}

#[test]
fn a_switch_opens_no_share_a_pane_names_among_the_objects_and_references() {
    let ways = [
        "one object",
        "the objects folder",
        "the packed references",
        "the index",
    ];
    opens_no_share_the_pane_names(
        switch_to_the_other_branch,
        &[&SOME_OF_THE_OBJECTS[..], &ways].concat(),
    );
}

#[test]
fn a_new_worktree_opens_no_share_a_pane_names() {
    let ways = [
        "a link in the objects it borrows",
        "the objects folder",
        "one object",
        "the references folder",
        "the packed references",
        "a worktree in the pane",
        "a worktree in the pane, named from here",
    ];
    opens_no_share_the_pane_names(
        |repo| drop(worktree::create_branch_checkout(repo, "newer", None)),
        &[&SOME_OF_THE_OBJECTS[..], &ways].concat(),
    );
}

#[test]
fn a_saved_and_removed_worktree_opens_no_share_a_pane_names() {
    let save = |repo: &Path| {
        let Ok(made) = worktree::create_branch_checkout(repo, "newer", None) else {
            return;
        };
        write(&made.path, "a.txt", "changed\n");
        let _ = worktree::snapshot_and_remove(repo, &made.path);
    };
    let ways = [
        "a link in the objects it borrows",
        "one reference",
        "a worktree in the pane",
    ];
    opens_no_share_the_pane_names(save, &ways);
}

#[test]
fn a_look_for_leads_lists_no_folder_of_a_share_a_pane_puts_on_the_way() {
    let bench = Bench::new();
    let kept = bench.at("company");
    write(&kept, "heads/main", "");
    let shared = text_of(&kept).replacen(":/", "$/", 1);
    let shared = format!("//127.0.0.1/{shared}").replace('/', r"\");
    let folder = bench.at("refs/heads");
    std::os::windows::fs::symlink_dir(&shared, bench.at("refs")).unwrap();
    if std::fs::read_dir(&folder).is_err() {
        eprintln!("skipped: this computer does not serve its drives over loopback");
        return;
    }

    let listed = crate::leads::data::entries_of(&folder);
    let named_by_the_user = crate::leads::data::entries_of(&Path::new(&shared).join("heads"));

    assert_eq!(listed.len(), 0);
    assert_eq!(named_by_the_user.len(), 1);
}

#[test]
fn the_list_a_status_asks_for_opens_no_share_behind_a_link_its_pane_makes_git_ignore() {
    if !WatchedShare::open().this_computer_serves_it() {
        eprintln!("skipped: this computer does not serve its own shares");
        return;
    }
    let share = WatchedShare::with_child(".git");
    let bench = bench_outside_the_profile_that_file_indexers_follow();
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
    write(&bench.at("company"), "gitconfig", "[user]\n\tname = Me\n");
    let company = text_of(&bench.at("company/gitconfig")).replacen(":/", "$/", 1);
    let company = format!("//127.0.0.1/{company}");
    if std::fs::metadata(&company).is_err() {
        eprintln!("skipped: this computer does not serve its drives over loopback");
        return;
    }
    let settings = vec![("GIT_CONFIG_GLOBAL".to_string(), company)];
    crate::directory_env::publish(vec![(bench.at(""), settings)]);
    let shown = bench.at("pane/shown");
    std::fs::create_dir_all(&shown).unwrap();
    fixture::link_directory(&shown, &repo.join("lib"));
    let named = share.path().replace('/', r"\");
    let above = Path::new(&named).parent().unwrap().to_path_buf();
    let visits_when_it_turns_after_the_check = || {
        write(&shown, ".gitignore", "*\n");
        write(&shown, "a.txt", "");
        let (turned, above) = (shown.clone(), above.clone());
        let _pane = PaneAtWork::on(move |moment| {
            if moment == Moment::BeforeGit && !turned.is_symlink() {
                std::fs::remove_dir_all(&turned).unwrap();
                std::os::windows::fs::symlink_dir(&above, &turned).unwrap();
            }
        });
        let list = ["ls-files", "--others", "--exclude-standard", "-z"];
        let mut list = git(GitProfile::Probe, list);
        list.current_dir(&repo);
        let visits = share.visits_during(|| {
            let _ = crate::command::run(list, Duration::from_secs(60), 1 << 20);
        });
        let _ = std::fs::remove_dir_all(&shown);
        visits
    };

    let without_the_check = visits_when_it_turns_after_the_check();
    bench.give_to_a_sandbox(&bench.at("pane"));

    assert!(without_the_check > 0, "Git no longer goes there");
    assert_eq!(visits_when_it_turns_after_the_check(), 0);
}

fn visits_of_a_list_while_the_folder_of_a_pane_turns_into_a_link(listed: bool) -> usize {
    let share = WatchedShare::with_child(".git");
    let bench = bench_outside_the_profile_that_file_indexers_follow();
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
    write(&bench.at("company"), "gitconfig", "[user]\n\tname = Me\n");
    let company = text_of(&bench.at("company/gitconfig")).replacen(":/", "$/", 1);
    let settings = format!("//127.0.0.1/{company}");
    let settings = vec![("GIT_CONFIG_GLOBAL".to_string(), settings)];
    crate::directory_env::publish(vec![(bench.at(""), settings)]);
    let pane = bench.at("pane");
    let made = ["worktree", "add", "-q", "-b", "made", &text_of(&pane)];
    fixture::run(&repo, &made);
    if listed {
        bench.give_to_a_sandbox(&pane);
    }
    let named = share.path().replace('/', r"\");
    let above = Path::new(&named).parent().unwrap().to_path_buf();
    let turned = pane.clone();
    let _pane = PaneAtWork::on(move |moment| {
        if moment == Moment::BeforeGit && std::fs::remove_dir_all(&turned).is_ok() {
            std::os::windows::fs::symlink_dir(&above, &turned).unwrap();
        }
    });
    let mut list = git(GitProfile::Probe, ["worktree", "list", "--porcelain"]);
    list.current_dir(&repo);
    let visits = share.visits_during(|| {
        let listed = crate::command::run(list, Duration::from_secs(60), 1 << 20).unwrap();
        assert!(listed.status.success());
    });
    if pane.is_symlink() {
        std::fs::remove_dir(&pane).unwrap();
    } else {
        std::fs::remove_dir_all(&pane).unwrap();
    }
    visits
}

#[test]
fn the_folder_of_a_pane_never_turns_into_a_link_while_git_lists_worktrees() {
    let bench = Bench::new();
    let served = text_of(&bench.at("home")).replacen(":/", "$/", 1);
    let serves_its_drives = std::fs::read_dir(format!("//127.0.0.1/{served}")).is_ok();
    if !serves_its_drives || !WatchedShare::open().this_computer_serves_it() {
        eprintln!("skipped: this computer does not serve its own shares");
        return;
    }
    let visits = visits_of_a_list_while_the_folder_of_a_pane_turns_into_a_link;

    assert!(visits(false) > 0, "Git no longer goes there");
    assert_eq!(visits(true), 0);
}
