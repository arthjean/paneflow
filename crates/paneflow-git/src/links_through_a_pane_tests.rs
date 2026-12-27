use super::*;

fn link_folder(target: impl AsRef<Path>, at: &Path) {
    std::os::windows::fs::symlink_dir(target, at)
        .unwrap_or_else(|error| panic!("turn on Developer Mode to make links: {error}"));
}

fn junction(target: &Path, at: &Path) {
    paneflow_home::links::link_directory(target, at).unwrap();
}

fn turn(link: &Path, target: impl AsRef<Path>) {
    let _ = std::fs::remove_dir(link);
    link_folder(target, link);
}

#[derive(Clone, Copy)]
enum LeadsTo {
    TheFolderGitStartsIn,
    AGitDirectoryNamedInFull,
    AGitDirectoryBehindALink,
}

struct Road {
    name: &'static str,
    leads_to: LeadsTo,
    question: fn(&Bench, &Path) -> std::process::Command,
}

fn question_in(folder: &Path) -> std::process::Command {
    let mut question = crate::command::git(GitProfile::Probe, ["rev-parse", "HEAD"]);
    question.current_dir(folder);
    question
}

const ROADS: [Road; 9] = [
    Road {
        name: "a junction",
        leads_to: LeadsTo::TheFolderGitStartsIn,
        question: |bench, inner| {
            junction(inner, &bench.at("alias"));
            question_in(&bench.at("alias"))
        },
    },
    Road {
        name: "a symbolic link",
        leads_to: LeadsTo::TheFolderGitStartsIn,
        question: |bench, inner| {
            link_folder(inner, &bench.at("alias"));
            question_in(&bench.at("alias"))
        },
    },
    Road {
        name: "a relative link",
        leads_to: LeadsTo::TheFolderGitStartsIn,
        question: |bench, _| {
            link_folder(r"pane\inner", &bench.at("alias"));
            question_in(&bench.at("alias"))
        },
    },
    Road {
        name: "links one after the other",
        leads_to: LeadsTo::TheFolderGitStartsIn,
        question: |bench, inner| {
            junction(inner, &bench.at("last"));
            link_folder("last", &bench.at("middle"));
            junction(&bench.at("middle"), &bench.at("first"));
            question_in(&bench.at("first"))
        },
    },
    Road {
        name: "a link on a parent folder",
        leads_to: LeadsTo::TheFolderGitStartsIn,
        question: |bench, inner| {
            junction(inner.parent().unwrap(), &bench.at("alias"));
            question_in(&bench.at("alias").join("inner"))
        },
    },
    Road {
        name: "a git directory the command names",
        leads_to: LeadsTo::AGitDirectoryNamedInFull,
        question: |bench, inner| {
            junction(inner, &bench.at("alias"));
            let mut question = question_in(bench.dir.path());
            question.env("GIT_DIR", bench.at("alias"));
            question
        },
    },
    Road {
        name: "a git directory a file names",
        leads_to: LeadsTo::AGitDirectoryNamedInFull,
        question: |bench, inner| {
            let named = format!("gitdir: {}\n", inner.display());
            write(&bench.at("checkout"), ".git", &named);
            question_in(&bench.at("checkout"))
        },
    },
    Road {
        name: "a git directory that is a link",
        leads_to: LeadsTo::AGitDirectoryBehindALink,
        question: |bench, inner| {
            std::fs::create_dir(bench.at("checkout")).unwrap();
            junction(inner, &bench.at("checkout").join(".git"));
            question_in(&bench.at("checkout"))
        },
    },
    Road {
        name: "a common directory a file names",
        leads_to: LeadsTo::AGitDirectoryBehindALink,
        question: |bench, inner| {
            let git_dir = bench.at("checkout").join(".git");
            write(&git_dir, "HEAD", "ref: refs/heads/main\n");
            write(&git_dir, "commondir", &format!("{}\n", inner.display()));
            question_in(&bench.at("checkout"))
        },
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Turned {
    BeforePaneflowLooks,
    AfterEveryCheck,
}

fn visits_along(road: &Road, turned: Turned, restricted: bool) -> usize {
    let bench = bench_outside_the_profile_that_file_indexers_follow();
    let repo = bench.at("elsewhere");
    fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
    let pane = bench.at("pane");
    std::fs::create_dir(&pane).unwrap();
    if restricted {
        bench.give_to_a_sandbox(&pane);
    }
    let share = match road.leads_to {
        LeadsTo::AGitDirectoryNamedInFull => WatchedShare::with_child("HEAD"),
        _ => WatchedShare::open(),
    };
    let on_the_share = PathBuf::from(share.path().replace('/', r"\"));
    let (folder_on_the_share, name) = (
        on_the_share.parent().unwrap().to_path_buf(),
        on_the_share.file_name().unwrap(),
    );
    let (elsewhere, trap) = match road.leads_to {
        LeadsTo::TheFolderGitStartsIn => (repo, folder_on_the_share),
        LeadsTo::AGitDirectoryNamedInFull => (repo.join(".git"), folder_on_the_share),
        LeadsTo::AGitDirectoryBehindALink => {
            let trap = pane.join("trap");
            fixture::init(&trap);
            link_to(&share.path(), &trap.join(".git/refs/heads/main"));
            (repo.join(".git"), trap.join(".git"))
        }
    };
    let inner = pane.join("inner");
    link_folder(&elsewhere, &inner);
    let mut question = (road.question)(&bench, &inner);
    if matches!(road.leads_to, LeadsTo::TheFolderGitStartsIn) {
        question.env("GIT_CONFIG_GLOBAL", name);
    }
    let _pane = match turned {
        Turned::BeforePaneflowLooks => {
            turn(&inner, trap);
            None
        }
        Turned::AfterEveryCheck => Some(PaneAtWork::on(move |moment| {
            if moment == Moment::BeforeGit {
                turn(&inner, &trap);
            }
        })),
    };
    share.visits_during(|| {
        let _ = crate::command::run(question, Duration::from_secs(60), 4096);
    })
}

#[test]
fn git_started_through_a_link_into_a_pane_never_visits_a_share() {
    if !WatchedShare::open().this_computer_serves_it() {
        eprintln!("skipped: this computer does not serve its own shares");
        return;
    }
    let mut visited = Vec::new();
    let mut expected = Vec::new();
    for road in &ROADS {
        for turned in [Turned::BeforePaneflowLooks, Turned::AfterEveryCheck] {
            let visits = |restricted| visits_along(road, turned, restricted) > 0;
            visited.push((road.name, turned, visits(false), visits(true)));
            expected.push((road.name, turned, true, false));
        }
    }
    assert_eq!(
        visited, expected,
        "(road, turned, visited, visited when restricted)"
    );
}

type PaneflowAct = (&'static str, fn(&Path, &Path));

const ACTS: [PaneflowAct; 8] = [
    ("looks whether a pane reaches it", |_, alias| {
        a_sandbox_reaches(alias);
    }),
    ("reads the status", |_, alias| status(alias)),
    ("lists the branches", |_, alias| {
        let _ = worktree::list_branches(alias);
    }),
    ("adds a worktree of it", |_, alias| {
        let _ = worktree::create_branch_checkout(alias, "new", None);
    }),
    ("adds a worktree in it", |repo, alias| {
        let _ = worktree::add_worktree(repo, &alias.join("new"), "new", true, None);
    }),
    ("switches it", |_, alias| {
        let _ = worktree::switch_checkout(alias, "new", None);
    }),
    ("holds it", |repo, alias| {
        let _ = crate::work_tree::hold_for(repo, alias, Duration::ZERO);
    }),
    ("removes it", |repo, alias| {
        let _ = worktree::snapshot_and_remove(repo, alias);
    }),
];

#[test]
fn paneflow_never_visits_a_share_behind_a_link_into_a_pane() {
    let share = WatchedShare::open();
    if !share.this_computer_serves_it() {
        eprintln!("skipped: this computer does not serve its own shares");
        return;
    }
    let mut visited = Vec::new();
    for (name, act) in ACTS {
        let bench = bench_outside_the_profile_that_file_indexers_follow();
        let _root = scoped_root(bench.at("worktrees"));
        let repo = bench.at("repo");
        fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
        let pane = bench.at("pane");
        std::fs::create_dir(&pane).unwrap();
        bench.give_to_a_sandbox(&pane);
        let inner = pane.join("inner");
        junction(&inner, &bench.at("alias"));
        link_folder(share.path().replace('/', r"\"), &inner);
        let visits = share.visits_during(|| act(&repo, &bench.at("alias")));
        visited.push((name, visits));
    }
    assert_eq!(visited, ACTS.map(|(name, _)| (name, 0)));
}

struct Held {
    repo: PathBuf,
    work_tree: PathBuf,
    swapped: PathBuf,
}

type HeldThroughAPane = (&'static str, fn(&Bench, &Path) -> Held);

fn new_worktree_in_the_pane(bench: &Bench, repo: PathBuf, name: &Path) -> Held {
    let swapped = bench.at("pane").join("inner");
    std::fs::create_dir_all(swapped.join(name)).unwrap();
    junction(&swapped, &bench.at("alias"));
    Held {
        repo,
        work_tree: bench.at("alias").join(name),
        swapped,
    }
}

fn repository_outside(bench: &Bench) -> PathBuf {
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
    repo
}

const HELD_THROUGH_A_PANE: [HeldThroughAPane; 4] = [
    ("a worktree in a pane", |bench, name| {
        new_worktree_in_the_pane(bench, repository_outside(bench), name)
    }),
    (
        "a worktree in a pane, of a repository on a share",
        |bench, name| {
            let repo = repository_outside(bench).display().to_string();
            let repo = PathBuf::from(format!(r"\\localhost\{}$\{}", &repo[..1], &repo[3..]));
            assert!(repo.is_dir(), "this computer does not share its drives");
            new_worktree_in_the_pane(bench, repo, name)
        },
    ),
    ("a worktree whose repository is in a pane", |bench, name| {
        let swapped = bench.at("pane").join("main");
        fixture::committed_repo(&swapped, &[("a.txt", "a\n")]);
        let git_dir = swapped.join(name);
        std::fs::rename(swapped.join(".git"), &git_dir).unwrap();
        let checkout = bench.at("checkout");
        let git_dir = format!("--git-dir={}", git_dir.display());
        fixture::run(
            bench.dir.path(),
            &[
                &git_dir,
                "worktree",
                "add",
                "-q",
                checkout.to_str().unwrap(),
            ],
        );
        Held {
            repo: checkout.clone(),
            work_tree: checkout,
            swapped,
        }
    }),
    (
        "a repository whose git directory is a link into a pane",
        |bench, name| {
            let checkout = repository_outside(bench);
            let swapped = bench.at("pane").join("main");
            std::fs::create_dir_all(&swapped).unwrap();
            std::fs::rename(checkout.join(".git"), swapped.join(name)).unwrap();
            junction(&swapped.join(name), &checkout.join(".git"));
            Held {
                repo: checkout.clone(),
                work_tree: checkout,
                swapped,
            }
        },
    ),
];

type HoldingAct = (&'static str, fn(&Path, &Path));

const HOLDING_ACTS: [HoldingAct; 2] = [
    ("holds it", |repo, work_tree| {
        let _ = crate::work_tree::hold_for(repo, work_tree, Duration::ZERO);
    }),
    ("switches it", |_, work_tree| {
        let _ = worktree::switch_checkout(work_tree, "", None);
    }),
];

#[test]
fn a_folder_swapped_for_a_link_to_a_share_while_paneflow_waits_is_never_visited() {
    if !WatchedShare::open().this_computer_serves_it() {
        eprintln!("skipped: this computer does not serve its own shares");
        return;
    }
    let mut visited = Vec::new();
    let mut expected = Vec::new();
    for (held, build) in HELD_THROUGH_A_PANE {
        for (act, run) in HOLDING_ACTS {
            let share = WatchedShare::open();
            let bench = bench_outside_the_profile_that_file_indexers_follow();
            std::fs::create_dir(bench.at("pane")).unwrap();
            bench.give_to_a_sandbox(&bench.at("pane"));
            let on_the_share = PathBuf::from(share.path().replace('/', r"\"));
            let Held {
                repo,
                work_tree,
                swapped,
            } = build(&bench, Path::new(on_the_share.file_name().unwrap()));
            let aside = bench.at("aside");
            let _pane = swap_while_claiming(move || {
                std::fs::rename(&swapped, &aside).unwrap();
                link_folder(on_the_share.parent().unwrap(), &swapped);
            });
            let visits = share.visits_during(|| run(&repo, &work_tree));
            visited.push((held, act, visits));
            expected.push((held, act, 0));
        }
    }
    assert_eq!(visited, expected);
}

#[test]
fn a_place_in_use_swapped_for_a_link_to_a_share_is_never_visited() {
    use std::os::windows::fs::OpenOptionsExt as _;
    let share = WatchedShare::open();
    if !share.this_computer_serves_it() {
        eprintln!("skipped: this computer does not serve its own shares");
        return;
    }
    let bench = bench_outside_the_profile_that_file_indexers_follow();
    let pane = bench.at("pane");
    let on_the_share = PathBuf::from(share.path().replace('/', r"\"));
    let used = pane.join("used");
    let file = used.join(on_the_share.file_name().unwrap());
    std::fs::create_dir_all(&used).unwrap();
    std::fs::write(&file, "").unwrap();
    let mut opening = std::fs::OpenOptions::new();
    let opened = opening.read(true).share_mode(0).open(&file);
    let real = used.canonicalize().unwrap();
    let refused = paneflow_home::held::Folder::delete_whole_at(&real, None).unwrap_err();
    let place = paneflow_home::held::InUse::told_by(&refused).unwrap();
    bench.give_to_a_sandbox(&pane);
    assert!(worktree::is_still_in_use(&place));

    drop(opened);
    std::fs::rename(&used, bench.at("aside")).unwrap();
    link_folder(on_the_share.parent().unwrap(), &used);
    let mut still_in_use = true;
    let visits = share.visits_during(|| still_in_use = worktree::is_still_in_use(&place));

    assert_eq!((visits, still_in_use), (0, false));
}

#[test]
fn a_repository_reached_through_a_pane_still_answers() {
    let bench = Bench::new();
    let repo = bench.repo("elsewhere");
    let head = fixture::run(&repo, &["rev-parse", "HEAD"]);
    let pane = bench.at("pane");
    std::fs::create_dir(&pane).unwrap();
    bench.give_to_a_sandbox(&pane);
    link_folder(&repo, &pane.join("inner"));
    junction(&pane.join("inner"), &bench.at("alias"));

    let answer = crate::command::run(
        question_in(&bench.at("alias")),
        Duration::from_secs(60),
        4096,
    )
    .unwrap();

    assert!(a_sandbox_reaches(&bench.at("alias")));
    assert!(!a_sandbox_reaches(&repo));
    assert_eq!(String::from_utf8_lossy(&answer.stdout), head);
}
