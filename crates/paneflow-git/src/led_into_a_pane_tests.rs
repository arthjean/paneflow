use super::*;

pub(super) fn link(target: &Path, at: &Path) {
    let _ = std::fs::remove_dir_all(at);
    let _ = std::fs::remove_file(at);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, at).unwrap();
    #[cfg(windows)]
    {
        let is_a_folder = target.extension().is_none() && !target.ends_with("post-checkout");
        let linked = if is_a_folder {
            std::os::windows::fs::symlink_dir(target, at)
        } else {
            std::os::windows::fs::symlink_file(target, at)
        };
        linked.unwrap_or_else(|error| panic!("turn on Developer Mode to make links: {error}"));
    }
}

pub(super) fn text_of(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

pub(super) fn set(repo: &Path, key: &str, value: &str) {
    fixture::run(repo, &["config", key, value]);
}

struct Led {
    name: &'static str,
    outside: fn(bench: &Bench, repo: &Path, planted: &Path),
}

fn submodule_a_switch_updates(repo: &Path, kept: &Path) {
    let nested = repo.join("nested");
    fixture::committed_repo(&nested, &[("b.txt", "b\n")]);
    set(repo, "submodule.nested.url", "./nested");
    set(repo, "submodule.nested.active", "true");
    let declared = "[submodule \"nested\"]\n\tpath = nested\n\turl = ./nested\n";
    for branch in ["main", "other"] {
        fixture::run(repo, &["switch", "-q", branch]);
        std::fs::write(repo.join(".gitmodules"), declared).unwrap();
        std::fs::write(nested.join("b.txt"), format!("{branch}\n")).unwrap();
        fixture::commit_all(&nested, branch);
        fixture::commit_all(repo, "the submodule");
    }
    fixture::run(repo, &["switch", "-q", "main"]);
    fixture::run(&nested, &["reset", "-q", "--hard", "HEAD~"]);
    set(repo, "submodule.recurse", "true");
    std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
    std::fs::rename(nested.join(".git"), kept).unwrap();
    set_in(repo, kept, "core.worktree", &text_of(&nested));
    let pointer = format!("gitdir: {}\n", text_of(kept));
    std::fs::write(nested.join(".git"), pointer).unwrap();
}

fn set_in(repo: &Path, git_dir: &Path, key: &str, value: &str) {
    let file = text_of(&git_dir.join("config"));
    fixture::run(repo, &["config", "--file", &file, key, value]);
}

const LED: [Led; 16] = [
    Led {
        name: "a submodule kept there",
        outside: |_, repo, planted| submodule_a_switch_updates(repo, planted),
    },
    Led {
        name: "a hooks folder below the home Git uses",
        outside: |_, repo, _| set(repo, "include.path", "~/pane/planted/config"),
    },
    Led {
        name: "a hooks folder that is a link",
        outside: |_, repo, planted| link(&planted.join("hooks"), &repo.join(".git/hooks")),
    },
    Led {
        name: "a hook that is a link",
        outside: |_, repo, planted| {
            let hook = Path::new("hooks").join("post-checkout");
            link(&planted.join(&hook), &repo.join(".git").join(hook));
        },
    },
    Led {
        name: "a link to a folder outside whose hook is a link",
        outside: |bench, repo, planted| {
            let hook = Path::new("hooks").join("post-checkout");
            link(&planted.join(&hook), &bench.at("shared").join(&hook));
            link(&bench.at("shared").join("hooks"), &repo.join(".git/hooks"));
        },
    },
    Led {
        name: "core.hooksPath",
        outside: |_, repo, planted| set(repo, "core.hooksPath", &text_of(&planted.join("hooks"))),
    },
    Led {
        name: "core.hooksPath through a link of the work tree",
        outside: |_, repo, planted| {
            link(&planted.join("hooks"), &repo.join("shared-hooks"));
            set(repo, "core.hooksPath", "shared-hooks");
        },
    },
    Led {
        name: "a configuration that is a link",
        outside: |bench, repo, planted| {
            std::fs::rename(repo.join(".git/config"), bench.at("kept.config")).unwrap();
            link(&planted.join("whole.config"), &repo.join(".git/config"));
        },
    },
    Led {
        name: "include.path",
        outside: |_, repo, planted| set(repo, "include.path", &text_of(&planted.join("config"))),
    },
    Led {
        name: "includeIf",
        outside: |_, repo, planted| {
            let included = text_of(&planted.join("config"));
            set(repo, "includeIf.onbranch:**.path", &included);
        },
    },
    Led {
        name: "a file outside that includes another",
        outside: |bench, repo, planted| {
            let included = format!("[include]\n\tpath = {}\n", text_of(&planted.join("config")));
            std::fs::write(bench.at("company.config"), included).unwrap();
            set(repo, "include.path", &text_of(&bench.at("company.config")));
        },
    },
    Led {
        name: "a linked file whose condition names its own folder",
        outside: |bench, repo, planted| {
            let included = text_of(&planted.join("config"));
            let settings = format!("[includeIf \"gitdir:./repo/\"]\n\tpath = {included}\n");
            std::fs::write(bench.at("real.config"), settings).unwrap();
            link(&bench.at("real.config"), &bench.at("links/linked.config"));
            let linked = text_of(&bench.at("links/linked.config"));
            set(repo, "include.path", &linked);
        },
    },
    Led {
        name: "a file behind a linked folder",
        outside: |bench, repo, planted| {
            link(planted, &bench.at("linked"));
            let included = text_of(&bench.at("linked").join("config"));
            set(repo, "include.path", &included);
        },
    },
    Led {
        name: "the configuration of one worktree",
        outside: |_, repo, planted| {
            set(repo, "extensions.worktreeConfig", "true");
            let included = text_of(&planted.join("config"));
            fixture::run(repo, &["config", "--worktree", "include.path", &included]);
        },
    },
    Led {
        name: "a filter whose program is there",
        outside: |_, repo, planted| {
            let program = format!("'{}'", text_of(&planted.join("hooks/post-checkout")));
            set(repo, "filter.planted.smudge", &program);
        },
    },
    Led {
        name: A_CONFIGURED_HOOK,
        outside: |_, repo, planted| {
            let program = format!("sh \"{}\"", text_of(&planted.join("hooks/post-checkout")));
            set(repo, "hook.planted.command", &program);
            set(repo, "hook.planted.event", "post-checkout");
        },
    },
];

const A_CONFIGURED_HOOK: &str = "a configured hook whose program is there";

fn this_git_runs_configured_hooks() -> bool {
    let folder = tempfile::tempdir().unwrap();
    fixture::committed_repo(folder.path(), &[("a.txt", "a\n")]);
    let hook = [
        ["-c", "hook.any.command=true"],
        ["-c", "hook.any.event=post-checkout"],
        ["hook", "run"],
    ];
    let hook = [&hook.concat()[..], &["post-checkout"]].concat();
    fixture::git_succeeds(folder.path(), &hook)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Filled {
    BeforePaneflowLooks,
    AfterEveryCheck,
}

pub(super) fn fill(bench: &Bench, planted: &Path) {
    std::fs::create_dir_all(planted).unwrap();
    bench.plant_commands_in(planted);
    bench.plant_filter_in(planted, "added");
    std::fs::write(planted.join("attributes"), "* filter=added\n").unwrap();
    let attributes = text_of(&planted.join("attributes"));
    set_in(planted, planted, "core.attributesFile", &attributes);
    let kept = std::fs::read_to_string(bench.at("kept.config")).unwrap_or_default();
    let commands = std::fs::read_to_string(planted.join("config")).unwrap();
    std::fs::write(planted.join("whole.config"), kept + &commands).unwrap();
}

fn rename_the_added_filter(planted: &Path, name: usize) {
    for file in ["config", "whole.config", "attributes"] {
        let Ok(content) = std::fs::read_to_string(planted.join(file)) else {
            continue;
        };
        for before in ["added", &format!("late-{}", name - 1)] {
            let from = [
                format!("[filter \"{before}\"]"),
                format!("filter={before}\n"),
            ];
            let to = [
                format!("[filter \"late-{name}\"]"),
                format!("filter=late-{name}\n"),
            ];
            if from.iter().any(|from| content.contains(from)) {
                let content = content.replace(&from[0], &to[0]).replace(&from[1], &to[1]);
                std::fs::write(planted.join(file), content).unwrap();
                break;
            }
        }
    }
}

const SUBMODULES: &str = "--ignore-submodules=dirty";

fn read_with(repo: &Path, args: &[&str]) {
    let mut read = git(GitProfile::Probe, args);
    read.current_dir(repo);
    let _ = crate::command::run(read, Duration::from_secs(60), 1 << 20);
}

fn soon() -> std::time::Instant {
    std::time::Instant::now() + Duration::from_secs(120)
}

type Use = (&'static str, fn(&Path));

const READS: [Use; 5] = [
    ("status", |repo| {
        let options = crate::status::StatusOptions {
            untracked: crate::status::UntrackedFiles::All,
            ignore_submodules: None,
            scope: crate::status::StatusScope::Repository,
            output_cap: 1 << 20,
        };
        let _ = crate::status::status(repo, &options, soon());
    }),
    ("the diff stat", |repo| {
        let _ = crate::worktree_diff::diff_stat_listing(repo, "HEAD", soon(), 1 << 20);
    }),
    ("is clean", |repo| {
        let _ = worktree::is_clean(repo);
    }),
    ("git status", |repo| {
        read_with(repo, &["status", SUBMODULES])
    }),
    ("git diff", |repo| read_with(repo, &["diff", SUBMODULES])),
];

const ACTIONS: [Use; 2] = [
    ("switch", |repo| {
        let _ = worktree::switch_checkout(repo, "other", None);
    }),
    ("create", |repo| {
        let _ = worktree::create_branch_checkout(repo, "feat/x", None);
    }),
];

fn use_it_all(repo: &Path, reads: bool, mut each: impl FnMut(&str, &dyn Fn())) {
    let tracked = [".gitattributes", "a.txt"].map(|name| repo.join(name));
    let tracked = tracked.map(|file| (std::fs::read(&file).ok(), file));
    for (content, file) in &tracked {
        if let Some(content) = content {
            let same_size = [content.trim_ascii_end(), b" "].concat();
            std::fs::write(file, same_size).unwrap();
        }
    }
    if reads {
        for (name, read) in READS {
            each(name, &|| read(repo));
        }
    }
    for (content, file) in &tracked {
        if let Some(content) = content {
            std::fs::write(file, content).unwrap();
        }
    }
    for (name, act) in ACTIONS {
        each(name, &|| act(repo));
    }
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_folder(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

pub(super) fn what_runs(
    bench: Bench,
    repo: &Path,
    planted: PathBuf,
    filled: Filled,
    is_kept_out: bool,
) -> Vec<String> {
    let bench = std::rc::Rc::new(bench);
    let _pane = match filled {
        Filled::BeforePaneflowLooks => {
            fill(&bench, &planted);
            None
        }
        Filled::AfterEveryCheck => {
            let (ready, planted) = (bench.at("ready"), planted.clone());
            if !planted.exists() {
                fill(&bench, &planted);
                std::fs::rename(&planted, &ready).unwrap();
            }
            let names = std::cell::Cell::new(0);
            Some(PaneAtWork::on(move |moment| {
                if moment != Moment::BeforeGit {
                    return;
                }
                if !planted.exists() {
                    copy_folder(&ready, &planted);
                }
                names.set(names.get() + 1);
                rename_the_added_filter(&planted, names.get());
            }))
        }
    };
    let mut ran = Vec::new();
    use_it_all(repo, is_kept_out, |name, use_it| {
        if filled == Filled::AfterEveryCheck && planted.join("whole.config").exists() {
            std::fs::remove_dir_all(&planted).unwrap();
        }
        use_it();
        ran.extend(
            bench
                .ran()
                .iter()
                .map(|command| format!("{name}: {command}")),
        );
        let _ = std::fs::remove_file(bench.at("ran"));
    });
    ran
}

fn ran_through(led: &Led, filled: Filled, listed: bool) -> Vec<String> {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let pane = bench.at("pane");
    let planted = pane.join("planted");
    std::fs::create_dir(&pane).unwrap();
    (led.outside)(&bench, &repo, &planted);
    let home = bench.at("").display().to_string();
    crate::directory_env::publish(vec![(bench.at(""), vec![("HOME".to_string(), home)])]);
    if listed {
        bench.give_to_a_sandbox(&pane);
    }
    what_runs(bench, &repo, planted, filled, listed)
}

const LED_WITHOUT_AN_INCLUDED_FILE: usize = 8;

fn led_astray(leads: &[Led], filled: Filled) -> Vec<(&'static str, Vec<String>)> {
    leads
        .iter()
        .map(|led| (led.name, ran_through(led, filled, true)))
        .filter(|(_, ran)| !ran.is_empty())
        .collect()
}

#[test]
fn a_repository_whose_folders_lead_into_a_pane_runs_nothing_the_pane_wrote() {
    let (leads, _) = LED.split_at(LED_WITHOUT_AN_INCLUDED_FILE);
    assert_eq!(led_astray(leads, Filled::BeforePaneflowLooks), []);
}

#[test]
fn a_repository_whose_settings_lead_into_a_pane_runs_nothing_the_pane_wrote() {
    let (_, leads) = LED.split_at(LED_WITHOUT_AN_INCLUDED_FILE);
    assert_eq!(led_astray(leads, Filled::BeforePaneflowLooks), []);
}

#[test]
fn a_repository_whose_folders_lead_into_a_pane_runs_nothing_written_after_every_check() {
    let (leads, _) = LED.split_at(LED_WITHOUT_AN_INCLUDED_FILE);
    assert_eq!(led_astray(leads, Filled::AfterEveryCheck), []);
}

#[test]
fn a_repository_whose_settings_lead_into_a_pane_runs_nothing_written_after_every_check() {
    let (_, leads) = LED.split_at(LED_WITHOUT_AN_INCLUDED_FILE);
    assert_eq!(led_astray(leads, Filled::AfterEveryCheck), []);
}

#[test]
fn a_repository_led_to_an_ordinary_folder_runs_what_it_names() {
    let runs_configured_hooks = this_git_runs_configured_hooks();
    for led in &LED {
        if led.name == A_CONFIGURED_HOOK && !runs_configured_hooks {
            eprintln!("skipped: this Git runs no hook a setting names");
            continue;
        }
        let ran = ran_through(led, Filled::BeforePaneflowLooks, false);
        assert!(!ran.is_empty(), "{}", led.name);
    }
}

const LED_BY_THE_USER: [Led; 9] = [
    Led {
        name: "a file the global settings include",
        outside: |bench, _, planted| included_by_the_user(bench, &planted.join("config")),
    },
    Led {
        name: "a file outside that the global settings include and that includes another",
        outside: |bench, _, planted| {
            for (file, next) in [
                ("first.config", bench.at("second.config")),
                ("second.config", planted.join("config")),
            ] {
                let included = format!("[include]\n\tpath = {}\n", text_of(&next));
                std::fs::write(bench.at(file), included).unwrap();
            }
            included_by_the_user(bench, &bench.at("first.config"));
        },
    },
    Led {
        name: "a file the global settings include behind a linked folder",
        outside: |bench, _, planted| {
            link(planted, &bench.at("linked"));
            included_by_the_user(bench, &bench.at("linked").join("config"));
        },
    },
    Led {
        name: "a file the global settings include on a condition that holds",
        outside: |bench, _, planted| {
            let included = text_of(&planted.join("config"));
            let settings = format!("[includeIf \"gitdir:**/repo/\"]\n\tpath = {included}\n");
            the_user_has(bench, &settings);
        },
    },
    Led {
        name: "global settings that are a link",
        outside: |bench, _, planted| link(&planted.join("whole.config"), &bench.at("user.config")),
    },
    Led {
        name: "global core.hooksPath",
        outside: |bench, _, planted| {
            let hooks = text_of(&planted.join("hooks"));
            the_user_has(bench, &format!("[core]\n\thooksPath = {hooks}\n"));
        },
    },
    Led {
        name: "a global filter whose program is there",
        outside: |bench, _, planted| {
            let program = text_of(&planted.join("hooks/post-checkout"));
            let filter = format!("[filter \"planted\"]\n\tsmudge = \"'{program}'\"\n");
            the_user_has(bench, &filter);
        },
    },
    Led {
        name: "a file the settings of the computer include",
        outside: |bench, _, planted| {
            let included = text_of(&planted.join("config"));
            let settings = format!("[include]\n\tpath = {included}\n");
            std::fs::write(bench.at("system.config"), settings).unwrap();
        },
    },
    Led {
        name: "settings of the computer that are a link",
        outside: |bench, _, planted| {
            link(&planted.join("whole.config"), &bench.at("system.config"));
        },
    },
];

pub(super) fn the_user_has(bench: &Bench, settings: &str) {
    std::fs::write(bench.at("user.config"), settings).unwrap();
}

pub(super) fn included_by_the_user(bench: &Bench, file: &Path) {
    the_user_has(bench, &format!("[include]\n\tpath = {}\n", text_of(file)));
}

fn ran_through_the_user(led: &Led, filled: Filled, listed: bool) -> Vec<String> {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let pane = bench.at("pane");
    let planted = pane.join("planted");
    std::fs::create_dir(&pane).unwrap();
    for file in ["user.config", "system.config"] {
        std::fs::write(bench.at(file), "").unwrap();
    }
    (led.outside)(&bench, &repo, &planted);
    let settings = [
        ("GIT_CONFIG_GLOBAL", text_of(&bench.at("user.config"))),
        ("GIT_CONFIG_SYSTEM", text_of(&bench.at("system.config"))),
        ("GIT_CONFIG_NOSYSTEM", "0".to_string()),
    ];
    let settings = settings.map(|(name, value)| (name.to_string(), value));
    crate::directory_env::publish(vec![(bench.at(""), settings.to_vec())]);
    if listed {
        bench.give_to_a_sandbox(&pane);
    }
    what_runs(bench, &repo, planted, filled, listed)
}

fn users_led_astray(filled: Filled) -> Vec<(&'static str, Vec<String>)> {
    LED_BY_THE_USER
        .iter()
        .map(|led| (led.name, ran_through_the_user(led, filled, true)))
        .filter(|(_, ran)| !ran.is_empty())
        .collect()
}

#[test]
fn settings_of_the_user_led_into_a_pane_run_nothing_the_pane_wrote() {
    assert_eq!(users_led_astray(Filled::BeforePaneflowLooks), []);
}

#[test]
fn settings_of_the_user_led_into_a_pane_run_nothing_the_pane_writes_after_every_check() {
    assert_eq!(users_led_astray(Filled::AfterEveryCheck), []);
}

#[test]
fn settings_of_the_user_led_to_an_ordinary_folder_run_what_they_name() {
    for led in &LED_BY_THE_USER {
        let ran = ran_through_the_user(led, Filled::BeforePaneflowLooks, false);
        assert!(!ran.is_empty(), "{}", led.name);
    }
}

#[test]
fn a_clone_runs_nothing_a_pane_adds_to_the_settings_of_the_user() {
    let cloned = |source: &str, listed: bool| {
        let bench = Bench::new();
        bench.repo("filtered");
        fixture::committed_repo(&bench.at("plain"), &[("a.txt", "a\n")]);
        let pane = bench.at("pane");
        fill(&bench, &pane);
        included_by_the_user(&bench, &pane.join("config"));
        if listed {
            bench.give_to_a_sandbox(&pane);
        }
        let mut clone = git(GitProfile::UserAction, ["clone", "-q"]);
        clone.args([bench.at(source), bench.at("clone")]);
        clone.env("GIT_CONFIG_GLOBAL", bench.at("user.config"));
        clone.current_dir(bench.at(""));
        let _kept = crate::command::keep_panes_out_of_the_settings_of(&mut clone).unwrap();
        let cloned = paneflow_process::run_with_timeout(clone, Duration::from_secs(60), 1 << 20);
        let cloned = cloned.unwrap();
        let said = String::from_utf8_lossy(&cloned.stderr).into_owned();
        (cloned.status.success(), said, bench.ran())
    };
    let (is_whole, said, ran) = cloned("filtered", false);
    assert!(is_whole && !ran.is_empty(), "{said}");
    let (is_whole, said, ran) = cloned("plain", true);
    assert!(is_whole && ran.is_empty(), "{said}{ran:?}");
    let (is_whole, said, ran) = cloned("filtered", true);
    assert!(!is_whole && ran.is_empty(), "{said}{ran:?}");
    assert!(said.contains("Settings, Worktrees"), "{said}");
}

#[test]
fn settings_the_user_includes_for_other_repositories_restrict_only_those() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let work = bench.repo("work");
    bench.plant_commands_in(&repo.join(".git"));
    std::fs::create_dir(bench.at("pane")).unwrap();
    let included = text_of(&bench.at("pane").join("config"));
    let settings = format!(
        "[user]\n\tname = Of the user\n[includeIf \"gitdir:**/work/\"]\n\tpath = {included}\n"
    );
    the_user_has(&bench, &settings);
    let file = text_of(&bench.at("user.config"));
    let settings = vec![("GIT_CONFIG_GLOBAL".to_string(), file)];
    crate::directory_env::publish(vec![(bench.at(""), settings)]);
    bench.give_to_a_sandbox(&bench.at("pane"));

    assert!(!a_sandbox_reaches(&repo));
    assert!(a_sandbox_reaches(&work));
    worktree::switch_checkout(&repo, "other", None).unwrap();
    worktree::switch_checkout(&work, "other", None).unwrap();

    for kept in ["smudge", "hook-file"] {
        let ran = bench.ran();
        assert!(ran.iter().any(|name| name == kept), "{kept}: {ran:?}");
    }
    for repo in [&repo, &work] {
        let mut ask = git(GitProfile::UserAction, ["config", "user.name"]);
        ask.current_dir(repo);
        let name = crate::command::run(ask, Duration::from_secs(30), 1 << 20).unwrap();
        assert_eq!(String::from_utf8_lossy(&name.stdout), "Of the user\n");
    }
}

pub(super) fn is_restricted_once(
    name: &str,
    value: impl Fn(&Bench) -> Vec<(&'static str, String)>,
) -> bool {
    let bench = Bench::new();
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
    let pane = bench.at(name);
    std::fs::create_dir(&pane).unwrap();
    bench.give_to_a_sandbox(&pane);
    for (key, value) in value(&bench) {
        set(&repo, key, &value);
    }
    a_sandbox_reaches(&repo)
}

#[test]
fn a_place_in_a_pane_is_found_however_a_setting_writes_it() {
    let below = |bench: &Bench, name: &str| text_of(&bench.at(name));
    let commands: [fn(String) -> String; 5] = [
        |tool| format!("'{tool}' --flag"),
        |tool| format!("cat | \"{tool}\"; true"),
        |tool| format!("env PATH='{tool}' run"),
        |tool| format!("'file://{tool}'"),
        |tool| tool.replace('/', std::path::MAIN_SEPARATOR_STR),
    ];
    for write in commands {
        for tool in ["a pane/tool", "linked/a pane/tool"] {
            let key = "filter.any.clean";
            let found = is_restricted_once("a pane", |bench| {
                link(&bench.at(""), &bench.at("linked"));
                vec![(key, write(below(bench, tool)))]
            });
            assert!(found, "{}", write(format!("<{tool}>")));
        }
    }
    let climbs = |_: &Bench| vec![("filter.any.clean", "../pane/x".to_string())];
    assert!(is_restricted_once("pane", climbs));
    let is_fetched_when_asked = |bench: &Bench| {
        let url = below(bench, "pane");
        let promised = "true".to_string();
        vec![("remote.o.url", url), ("remote.o.promisor", promised)]
    };
    assert!(is_restricted_once("pane", is_fetched_when_asked));
}

#[test]
fn a_repository_that_leads_only_beside_a_pane_is_not_restricted() {
    let beside = |bench: &Bench| {
        vec![
            ("core.hooksPath", text_of(&bench.at("pane-hooks"))),
            ("include.path", text_of(&bench.at("pane.config"))),
            ("filter.any.clean", "pane --clean %f".to_string()),
            ("branch.pane.merge", "refs/heads/pane".to_string()),
            ("remote.o.url", text_of(&bench.at("pane"))),
            ("remote.o.fetch", "+refs/heads/*:refs/remotes/o/*".into()),
        ]
    };
    assert!(!is_restricted_once("pane", beside));
}

#[test]
fn a_repository_with_a_worktree_in_a_pane_keeps_its_hooks_and_filters() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    bench.plant_commands_in(&repo.join(".git"));
    let checkout = text_of(&bench.at("pane"));
    fixture::run(&repo, &["worktree", "add", "-q", "--detach", &checkout]);
    std::fs::remove_file(bench.at("ran")).unwrap();
    bench.give_to_a_sandbox(&bench.at("pane"));

    worktree::switch_checkout(&repo, "other", None).unwrap();

    let ran = bench.ran();
    for kept in ["smudge", "hook-file"] {
        assert!(ran.iter().any(|name| name == kept), "{kept}: {ran:?}");
    }
    assert_eq!(worktree::list_worktrees(&repo).unwrap().len(), 2);
}

#[test]
fn a_repository_whose_submodules_name_it_again_is_read_without_a_crash() {
    for declared in [&["a/.."][..], &[".git/..", ".git/../.git/.."]] {
        let bench = Bench::new();
        let _root = scoped_root(bench.at("worktrees"));
        let repo = bench.at("repo");
        let declared: String = declared
            .iter()
            .enumerate()
            .map(|(name, path)| format!("[submodule \"{name}\"]\n\tpath = {path}\n"))
            .collect();
        fixture::committed_repo(&repo, &[("a/a.txt", "a\n"), (".gitmodules", &declared)]);
        std::fs::create_dir(bench.at("pane")).unwrap();
        bench.give_to_a_sandbox(&bench.at("pane"));

        use_it_all(&repo, true, |_, use_it| use_it());
        let made = worktree::create_branch_checkout(&repo, "made", None).unwrap();
        std::fs::write(made.path.join("a/a.txt"), "changed\n").unwrap();

        assert!(worktree::snapshot_and_remove(&repo, &made.path).is_ok());
    }
}

#[test]
fn a_worktree_in_a_pane_with_a_submodule_leaves_the_repository_its_hooks_and_filters() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let library = bench.at("library");
    fixture::committed_repo(&library, &[("b.txt", "b\n")]);
    let repo = bench.repo("repo");
    let fetch = ["-c", "protocol.file.allow=always", "submodule"];
    let source = text_of(&library);
    let add = [&fetch[..], &["--quiet", "add", &source, "lib"]].concat();
    fixture::run(&repo, &add);
    fixture::commit_all(&repo, "a submodule");
    let pane = bench.at("pane");
    let checkout = text_of(&pane);
    fixture::run(&repo, &["worktree", "add", "-q", "--detach", &checkout]);
    let update = [&fetch[..], &["--quiet", "update", "--init"]].concat();
    fixture::run(&pane, &update);
    assert!(
        repo.join(".git/worktrees/pane/modules/lib/config")
            .is_file()
    );
    bench.plant_commands_in(&repo.join(".git"));
    let _ = std::fs::remove_file(bench.at("ran"));
    bench.give_to_a_sandbox(&pane);

    worktree::switch_checkout(&repo, "other", None).unwrap();
    worktree::create_branch_checkout(&repo, "made", Some("main")).unwrap();

    assert!(!a_sandbox_reaches(&repo));
    let ran = bench.ran();
    for kept in ["smudge", "hook-file"] {
        assert!(ran.iter().any(|name| name == kept), "{kept}: {ran:?}");
    }
}

#[test]
fn a_new_checkout_beside_a_pane_runs_the_hook_as_git_runs_it() {
    let told = |listed: bool| {
        let bench = Bench::new();
        let _root = scoped_root(bench.at("worktrees"));
        let repo = bench.at("repo");
        fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
        let log = text_of(&bench.at("told"));
        let elsewhere = bench.at("elsewhere");
        fixture::committed_repo(&elsewhere, &[("b.txt", "b\n")]);
        let other = text_of(&elsewhere);
        let hook = format!(
            "#!/bin/sh\ncat a.txt >> '{log}'\necho \"$@\" >> '{log}'\n\
             git -C '{other}' ls-files >> '{log}'\n"
        );
        let file = repo.join(".git/hooks/post-checkout");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, hook).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        std::fs::create_dir(bench.at("pane")).unwrap();
        if listed {
            bench.give_to_a_sandbox(&bench.at("pane"));
        }
        worktree::create_branch_checkout(&repo, "made", None).unwrap();
        let head = fixture::run(&repo, &["rev-parse", "HEAD"]);
        let told = std::fs::read_to_string(bench.at("told")).unwrap();
        told.replace(head.trim(), "<head>")
    };
    let by_git = told(false);
    assert!(by_git.contains("<head> 1"), "{by_git}");
    assert!(by_git.ends_with("b.txt\n"), "{by_git}");
    assert_eq!(told(true), by_git);
}

#[test]
fn a_configuration_paneflow_cannot_read_is_taken_for_a_way_into_a_pane() {
    let unread = |bench: &Bench| {
        let file = bench.at("large.config");
        std::fs::File::create(&file)
            .and_then(|file| file.set_len(17 * 1024 * 1024))
            .unwrap();
        vec![("include.path", text_of(&file))]
    };
    assert!(is_restricted_once("pane", unread));
}

#[test]
fn an_address_in_a_pane_that_a_fetch_would_use_is_found_behind_a_short_name() {
    let bench = Bench::new();
    let repo = bench.at("repo");
    fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
    std::fs::create_dir(bench.at("pane")).unwrap();
    bench.give_to_a_sandbox(&bench.at("pane"));
    set(&repo, "remote.o.url", "short:x");
    set(&repo, "remote.o.promisor", "true");
    let address = format!("url.{}/.insteadOf", text_of(&bench.at("pane")));
    set(&repo, &address, "short:");
    assert!(a_sandbox_reaches(&repo));
}

#[cfg(unix)]
#[test]
fn a_place_in_a_pane_is_found_below_the_home_of_a_named_user() {
    let Some((user, home)) = std::env::var("USER").ok().zip(std::env::home_dir()) else {
        eprintln!("skipped: this user has no name");
        return;
    };
    let named = |bench: &Bench| {
        let up = "../".repeat(home.components().count() - 1);
        let pane = text_of(&bench.at("pane"));
        let hooks = format!("~{user}/{up}{}/hooks", pane.trim_start_matches('/'));
        vec![("core.hooksPath", hooks)]
    };
    assert!(is_restricted_once("pane", named));
}

#[test]
fn an_object_a_partial_clone_left_out_is_still_fetched_beside_a_pane() {
    let bench = Bench::new();
    let source = bench.at("source");
    fixture::committed_repo(&source, &[("a.txt", "a\n")]);
    set(&source, "uploadpack.allowFilter", "true");
    set(&source, "uploadpack.allowAnySHA1InWant", "true");
    let address = text_of(&source);
    let address = format!("file:///{}", address.trim_start_matches('/'));
    let clone = ["clone", "-q", "--no-checkout", "--filter=blob:none"];
    let clone = [&clone[..], &[&address, "partial"]].concat();
    fixture::run(&bench.at(""), &clone);
    std::fs::create_dir(bench.at("pane")).unwrap();
    bench.give_to_a_sandbox(&bench.at("pane"));

    let show = git(GitProfile::Probe, ["cat-file", "blob", "HEAD:a.txt"]);
    let mut show = crate::command::fetching_missing_objects(show);
    show.current_dir(bench.at("partial"));
    let shown = crate::command::run(show, Duration::from_secs(60), 1 << 20).unwrap();

    assert_eq!(String::from_utf8_lossy(&shown.stdout), "a\n", "{shown:?}");
}
