use std::time::Instant;

use super::led_into_a_pane::{
    Filled, fill, included_by_the_user, is_restricted_once, link, set, text_of, the_user_has,
    what_runs,
};
use super::programs_in_the_path::plant_program;
use super::*;
use crate::status::{StatusOptions, StatusScope, UntrackedFiles};

struct Form {
    name: &'static str,
    written: fn(bench: &Bench) -> String,
}

const TOOL: &str = "pane/planted/hooks/post-checkout";

const FORMS: [Form; 16] = [
    Form {
        name: "a quoted variable beside plain text",
        written: |_| format!("\"$HOME\"/{TOOL}"),
    },
    Form {
        name: "a folder the shell moves to",
        written: |_| format!("cd ~ && ./{TOOL}"),
    },
    Form {
        name: "another variable",
        written: |_| format!("$USERPROFILE/{TOOL}"),
    },
    Form {
        name: "an escaped space in the name of a link",
        written: |bench| {
            let link = text_of(&bench.at("a link"));
            format!("{}/hooks/post-checkout", link.replace(' ', "\\ "))
        },
    },
    Form {
        name: "a drive as the shell of Git writes it",
        written: |bench| {
            let link = text_of(&bench.at("linked"));
            let link = match link.split_once(":/") {
                Some((drive, below)) => format!("/{}/{below}", drive.to_lowercase()),
                None => link,
            };
            format!("'{link}/hooks/post-checkout'")
        },
    },
    Form {
        name: "a shell inside a shell",
        written: |_| "sh -c 'T=~/pane; \"$T/planted/hooks/post-checkout\"'".to_string(),
    },
    Form {
        name: "a folder another program tells",
        written: |_| format!("\"$(dirname ~/x)/{TOOL}\""),
    },
    Form {
        name: "a variable set twice",
        written: |_| format!("D=$HOME; [ -d /none ] && D=/none; $D/{TOOL}"),
    },
    Form {
        name: "each folder of a list",
        written: |_| format!("for d in \"$HOME\" /none; do \"$d/{TOOL}\"; done"),
    },
    Form {
        name: "a folder after the end of the options",
        written: |_| format!("cd -- \"$HOME\" && ./{TOOL}"),
    },
    Form {
        name: "a shell another program starts",
        written: |_| format!("nice sh -c '\"$HOME\"/{TOOL}'"),
    },
    Form {
        name: "a pattern for one letter",
        written: |_| format!("sh ~/pan?/{}", below_the_pane()),
    },
    Form {
        name: "a pattern for a whole name",
        written: |_| format!("for t in ~/*/{}; do \"$t\"; done", below_the_pane()),
    },
    Form {
        name: "a list of names between braces",
        written: |_| format!("bash -c 'sh ~/{{pane,none}}/{}'", below_the_pane()),
    },
    Form {
        name: "a program that starts in the folder above",
        written: |_| format!("env -C .. {TOOL}"),
    },
    Form {
        name: "an alias Git runs in the folder above",
        written: |_| format!("git -C ../repo/.. -c alias.x='!{TOOL}' x"),
    },
];

fn below_the_pane() -> &'static str {
    TOOL.strip_prefix("pane/").unwrap()
}

fn ran_as_written(form: &Form, is_global: bool, listed: bool) -> Vec<String> {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    let planted = bench.at("pane/planted");
    std::fs::create_dir(bench.at("pane")).unwrap();
    for name in ["a link", "linked"] {
        link(&planted, &bench.at(name));
    }
    let program = (form.written)(&bench);
    if is_global {
        let written = program.replace('\\', r"\\").replace('"', "\\\"");
        let filter =
            format!("[filter \"planted\"]\n\tsmudge = \"{written}\"\n\tclean = \"{written}\"\n");
        the_user_has(&bench, &filter);
    } else {
        the_user_has(&bench, "");
        set(&repo, "filter.planted.smudge", &program);
        set(&repo, "filter.planted.clean", &program);
    }
    publish(&bench, "user.config");
    if listed {
        bench.give_to_a_sandbox(&bench.at("pane"));
    }
    what_runs(bench, &repo, planted, Filled::BeforePaneflowLooks, listed)
}

fn publish(bench: &Bench, settings: &str) {
    let home = bench.at("").display().to_string();
    let home = home.trim_end_matches(['/', '\\']).to_string();
    let settings = [
        ("HOME", home.clone()),
        ("USERPROFILE", home),
        ("GIT_CONFIG_GLOBAL", text_of(&bench.at(settings))),
    ];
    let settings = settings.map(|(name, value)| (name.to_string(), value));
    crate::directory_env::publish(vec![(bench.at(""), settings.to_vec())]);
}

const FORMS_IN_ONE_TEST: usize = 6;

fn forms_that_run(forms: &[Form], is_global: bool) -> Vec<(&'static str, Vec<String>)> {
    forms
        .iter()
        .map(|form| (form.name, ran_as_written(form, is_global, true)))
        .filter(|(_, ran)| !ran.is_empty())
        .collect()
}

#[test]
fn a_filter_of_a_repository_kept_in_a_pane_never_runs_however_the_shell_writes_it() {
    let (forms, _) = FORMS.split_at(FORMS_IN_ONE_TEST);
    assert_eq!(forms_that_run(forms, false), []);
}

#[test]
fn a_filter_of_a_repository_kept_in_a_pane_never_runs_when_only_running_it_tells_its_place() {
    let (_, forms) = FORMS.split_at(FORMS_IN_ONE_TEST);
    assert_eq!(forms_that_run(forms, false), []);
}

#[test]
fn a_filter_of_the_user_kept_in_a_pane_never_runs_however_the_shell_writes_it() {
    let (forms, _) = FORMS.split_at(FORMS_IN_ONE_TEST);
    assert_eq!(forms_that_run(forms, true), []);
}

#[test]
fn a_filter_of_the_user_kept_in_a_pane_never_runs_when_only_running_it_tells_its_place() {
    let (_, forms) = FORMS.split_at(FORMS_IN_ONE_TEST);
    assert_eq!(forms_that_run(forms, true), []);
}

#[test]
fn every_written_form_runs_when_no_pane_is_open() {
    for form in &FORMS {
        let ran = ran_as_written(form, true, false);
        assert!(!ran.is_empty(), "{}", form.name);
    }
}

fn is_restricted_with(key: &'static str, value: impl Fn(&Bench) -> String) -> bool {
    is_restricted_at_home("pane", |bench| vec![(key, value(bench))])
}

fn is_restricted_at_home(
    name: &str,
    value: impl Fn(&Bench) -> Vec<(&'static str, String)>,
) -> bool {
    is_restricted_once(name, |bench| {
        the_user_has(bench, "");
        publish(bench, "user.config");
        value(bench)
    })
}

#[test]
fn a_setting_git_never_acts_on_restricts_no_repository() {
    for key in [
        "scalar.repo",
        "ghq.root",
        "hub.protocol",
        "maintenance.repo",
        "safe.directory",
        "a.settingOfAnotherProgram",
        "alias.look",
        "core.editor",
        "core.pager",
        "user.signingKey",
    ] {
        let of_the_pane = |bench: &Bench| text_of(&bench.at("pane"));
        assert!(!is_restricted_with(key, of_the_pane), "{key}");
    }
}

#[test]
fn ordinary_programs_restrict_no_repository() {
    for (key, value) in [
        ("filter.lfs.clean", "git-lfs clean -- %f"),
        ("filter.lfs.smudge", "git-lfs smudge -- %f"),
        ("filter.lfs.process", "git-lfs filter-process"),
        ("credential.helper", "manager"),
        ("credential.helper", "store --file ~/.credentials"),
        ("credential.https://x.org.helper", "!gh auth git-credential"),
        (
            "credential.https://x.org.helper",
            "!'C:\\Program Files\\GitHub CLI\\gh.exe' auth git-credential",
        ),
        (
            "credential.helper",
            "!f() { test \"$1\" = get && echo \"password=$(cat ~/.token)\"; }; f",
        ),
        (
            "core.editor",
            "\"C:\\Program Files\\Microsoft VS Code\\bin\\code\" --wait",
        ),
        ("core.sshCommand", "ssh -i ~/.ssh/id_work"),
        ("core.fsmonitor", "true"),
        (
            "alias.root",
            "!cd \"$(git rev-parse --show-toplevel)\" && $SHELL",
        ),
        ("filter.date.smudge", "perl -pe 's/x*/y/g'"),
        ("filter.keep.clean", "sh -c 'jq . \"$1\" || cat' -"),
        ("diff.word.textconv", "docx2txt.pl"),
        ("merge.lock.driver", "npx merge-lockfile %O %A %B"),
    ] {
        assert!(!is_restricted_with(key, |_| value.to_string()), "{value}");
    }
}

#[test]
fn a_text_that_names_the_folder_of_a_pane_is_found_in_any_language() {
    for value in [
        "\"C:/Users/$(whoami)/pane/tool\"",
        "D=$HOME; [ -d /x ] && D=/x; $D/pane/tool",
        "for d in \"$HOME\" /opt; do \"$d/pane/tool\"; done",
        "P=$HOME; P+=/pane/tool; $P",
        "cd -- \"$HOME\" && ./pane/tool",
        "timeout 5s sh -c '\"$HOME/pane/tool\"'",
        "env -S '${HOME}/pane/tool --flag'",
        "env -C ~ pane/tool",
        "printf -v P '%s/pane/tool' \"$HOME\"; $P",
        "printf -v P %s%s \"$HOME\" /pane/tool; $P",
        "node -e 'require(process.env.HOME + \"/pane/tool.js\")'",
        "node -e \"require(require('os').homedir() + '/pane/tool.js')\"",
        "python -c 'import os; os.system(os.path.expanduser(\"~/pane/tool\"))'",
        "python3 -c 'import os; os.system(os.environ[\"HOME\"] + \"/pane/tool\")'",
        "perl -e 'exec \"$ENV{HOME}/pane/tool\"'",
        "awk 'BEGIN { system(ENVIRON[\"HOME\"] \"/pane/tool\") }'",
        "powershell -Command '& $env:NONE\\pane\\tool.ps1'",
        "powershell -Command '& (Join-Path $HOME \"pane\\tool.ps1\")'",
        "~/*/bin/tool",
        "sh ~/pan?/bin/tool",
        "for t in ~/*/bin/tool; do \"$t\"; done",
        "~/[op]an[a-f]/tool",
        "cd ~/p* && ./tool",
        "../pa*/tool",
        "\"$(dirname ~/x)\"/pan?/tool",
        "~/{none,pane}/tool",
        "env -C .. pane/tool",
    ] {
        let is_found = is_restricted_with("filter.any.clean", |_| value.to_string());
        assert!(is_found, "{value}");
    }
    let of_two_words = "cd ~ && \"./a pane/tool\"".to_string();
    assert!(is_restricted_once("a pane", |_| {
        vec![("filter.any.clean", of_two_words.clone())]
    }));
}

#[test]
fn a_text_that_names_no_pane_restricts_no_repository() {
    for (key, value) in [
        (
            "filter.any.smudge",
            "sed \"s/@EMAIL@/$(git config user.email)/\"",
        ),
        ("filter.any.smudge", "sed \"s#XXX#$(cat ~/.secret)#\""),
        (
            "filter.crypt.clean",
            "\"$(git config --get transcrypt.crypt-dir 2>/dev/null || printf '%s/crypt' \
             \"$(git rev-parse --git-dir)\")\"/transcrypt clean context=default %f",
        ),
        (
            "credential.helper",
            "!f() { read h; pass show \"git/${h#host=}\"; }; f",
        ),
        ("filter.any.clean", "\"$(cat ~/.tool)\" clean"),
        ("filter.any.clean", "sed s/pane/window/"),
        ("filter.any.clean", "pane --stdin | cat"),
        ("filter.any.clean", "~/pan?-tools/run"),
        ("filter.any.clean", "jq '../pan[]'"),
        ("filter.any.clean", "jq '{pane, tool}'"),
        ("filter.any.clean", "~/none*/*/tool"),
        ("filter.any.clean", "sed 's/[a-z]*/x/;s/ *$//' | cat"),
        (
            "credential.helper",
            "!f() { case \"$1\" in /*) cat ~/.ssh/id_*;; *) exit 1;; esac; }; f",
        ),
    ] {
        assert!(!is_restricted_with(key, |_| value.to_string()), "{value}");
    }
}

#[test]
fn a_word_that_leads_outside_every_pane_never_counts() {
    let program = |bench: &Bench| {
        let program = bench.at("tools/bin/run");
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, "").unwrap();
        text_of(&program)
    };
    assert!(!is_restricted_once("bin", |bench| {
        let program = program(bench);
        vec![
            ("filter.a.clean", "/usr/bin/env python3 -m tool".to_string()),
            (
                "filter.b.clean",
                "/usr/bin/env sh -c 'jq . \"$1\"' -".to_string(),
            ),
            ("filter.c.clean", format!("{program} \"$1\" | cat")),
            ("filter.d.clean", "/usr/bin/not-installed %f".to_string()),
        ]
    }));
    assert!(is_restricted_once("bin", |bench| {
        let program = program(bench);
        vec![("filter.a.clean", format!("{program}; ~/$X/bin/tool"))]
    }));
}

#[test]
fn a_pane_named_as_a_common_word_restricts_no_common_setting() {
    for name in ["test", "git", "bin", "token", "key", "node", "app", "build"] {
        let is_restricted = is_restricted_at_home(name, |_| {
            [
                (
                    "credential.helper",
                    "!f() { test \"$1\" = get && echo \"password=$(cat ~/.config/token)\"; }; f",
                ),
                (
                    "credential.https://x.org.helper",
                    "!f() { git config key || node app build; }; f",
                ),
                ("filter.a.clean", "if git --version; then cat; fi"),
                (
                    "gpg.program",
                    "C:\\Program Files (x86)\\GnuPG\\bin\\gpg.exe",
                ),
                (
                    "gpg.ssh.program",
                    "/opt/tools (new)/bin/git/token/key/node/app/build/test/x",
                ),
                ("core.askPass", "/none (x)/app/bin/ask"),
            ]
            .map(|(key, value)| (key, value.to_string()))
            .to_vec()
        });
        assert!(!is_restricted, "{name}");
    }
}

#[test]
fn a_program_git_runs_without_a_shell_is_found_in_a_pane() {
    for key in [
        "gpg.program",
        "gpg.ssh.program",
        "core.askPass",
        "core.gitProxy",
        "lfs.customtransfer.mine.path",
    ] {
        let is_found = is_restricted_with(key, |bench| text_of(&bench.at("pane/a tool")));
        assert!(is_found, "{key}");
    }
    assert!(is_restricted_with("core.gitProxy", |bench| {
        format!("{} for x.org", text_of(&bench.at("pane")))
    }));
}

#[test]
fn only_an_optional_filter_named_alone_and_linked_into_a_pane_restricts_a_repository() {
    const NAME: &str = "tool-of-these-tests";
    const OPTIONAL_FILTER: &str = "filter.a.process";
    for (key, link_of_the_pane, value) in [
        ("core.askPass", NAME, NAME.to_string()),
        ("core.gitProxy", NAME, format!("{NAME} for x.org")),
        (
            "credential.helper",
            "git-credential-tool-of-these-tests",
            NAME.to_string(),
        ),
        ("credential.helper", NAME, format!("!{NAME} --all")),
        ("diff.a.textconv", NAME, NAME.to_string()),
        (OPTIONAL_FILTER, NAME, format!("{NAME} process %f")),
        ("gpg.program", NAME, NAME.to_string()),
        ("lfs.customtransfer.a.path", NAME, NAME.to_string()),
        ("merge.a.driver", NAME, format!("{NAME} %O %A %B")),
        (
            "remote.a.vcs",
            "git-remote-tool-of-these-tests",
            NAME.to_string(),
        ),
    ] {
        let found = ["pane", "kept"].map(|folder| {
            is_restricted_once("pane", |bench| {
                let program = bench.at(folder).join("a.sh");
                plant_program(bench, &program, "cat");
                link(&program, &bench.at("bin").join(link_of_the_pane));
                let separator = if cfg!(windows) { ';' } else { ':' };
                let path = std::env::var("PATH").unwrap();
                let path = format!("{}{separator}{path}", bench.at("bin").display());
                the_user_has(bench, "");
                let settings = [
                    ("PATH", path),
                    ("HOME", text_of(&bench.at("home"))),
                    ("GIT_CONFIG_GLOBAL", text_of(&bench.at("user.config"))),
                ];
                let settings = settings.map(|(name, value)| (name.to_string(), value));
                crate::directory_env::publish(vec![(bench.at(""), settings.to_vec())]);
                vec![(key, value.clone())]
            })
        });
        assert_eq!(found, [key == OPTIONAL_FILTER, false], "{key} {value}");
    }
}

fn switched_in_a_pane(bench: &Bench, repo: &Path, filter: &str) -> Result<(), String> {
    let filter = filter.replace('\\', r"\\").replace('"', "\\\"");
    let settings = format!("[filter \"planted\"]\n\tsmudge = \"{filter}\"\n");
    the_user_has(bench, &settings);
    publish(bench, "user.config");
    let switched = worktree::switch_checkout(repo, "other", None).map(drop);
    fixture::run(
        repo,
        &["-c", "filter.planted.smudge=cat", "switch", "-qf", "main"],
    );
    switched
}

fn repository_in_a_pane_with_tools(bench: &Bench) -> PathBuf {
    let repo = bench.repo("repo");
    std::fs::create_dir(repo.join("tools")).unwrap();
    for name in ["x.sh", "x.py", "x.js"] {
        let script = format!("#!/bin/sh\n{}\n", bench.command(name, "cat"));
        std::fs::write(repo.join("tools").join(name), script).unwrap();
    }
    bench.give_to_a_sandbox(&repo);
    repo
}

#[test]
fn a_filter_of_the_user_that_could_run_a_file_of_a_repository_in_a_pane_is_withheld() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = repository_in_a_pane_with_tools(&bench);
    let mut allowed = Vec::new();
    for filter in [
        "sh -e tools/x.sh",
        "timeout 50 sh tools/x.sh",
        "/usr/bin/env sh tools/x.sh",
        "/usr/bin/env node tools/x.js",
        "python3.14 tools/x.py",
        "uv run --no-project tools/x.py",
        "timeout 50 python tools/x.py",
        "npx --no-install strip",
        "npm run --silent strip",
        "node --trace-warnings tools/x.js",
        "python -c 'import nbstripout'",
        "tools/git-lfs smudge -- %f",
        "git-lfs smudge -- %f; sh tools/x.sh",
        "git-lfs smudge -- \"$(sh tools/x.sh)\"",
    ] {
        match switched_in_a_pane(&bench, &repo, filter) {
            Ok(()) => allowed.push(filter),
            Err(refusal) => assert!(
                refusal.contains("your own Git settings set the filter \"planted\""),
                "{refusal}"
            ),
        }
    }
    assert_eq!(bench.ran(), Vec::<String>::new());
    assert_eq!(allowed, Vec::<&str>::new());
}

#[test]
fn a_filter_of_the_user_that_runs_no_file_still_runs_in_a_repository_in_a_pane() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = repository_in_a_pane_with_tools(&bench);
    for filter in ["git-lfs smudge -- %f", "git-crypt smudge", "/usr/bin/cat"] {
        let switched = switched_in_a_pane(&bench, &repo, filter);
        assert_eq!(switched, Ok(()), "{filter}");
    }
    the_user_has(&bench, "[filter \"planted\"]\n\tsmudge = tr a-z A-Z\n");
    publish(&bench, "user.config");
    worktree::switch_checkout(&repo, "other", None).unwrap();
    let content = std::fs::read_to_string(repo.join("a.txt")).unwrap();
    assert_eq!(content.trim_end(), "OTHER");
}

#[test]
fn a_filter_of_the_user_is_known_by_its_name_in_a_folder_with_spaces() {
    let bench = Bench::new();
    let repo = repository_in_a_pane_with_tools(&bench);
    let program = bench.at("Program Files (x86)/Git LFS/git-lfs");
    plant_program(&bench, &program, "cat");
    let program = text_of(&program);
    let escaped = program.replace(' ', "\\ ");
    let escaped = escaped.replace('(', "\\(").replace(')', "\\)");
    for filter in [
        format!("\"{program}\" smudge -- %f"),
        format!("'{program}' smudge -- %f"),
        format!("{escaped} smudge -- %f"),
    ] {
        let switched = switched_in_a_pane(&bench, &repo, &filter);
        assert_eq!(switched, Ok(()), "{filter}");
        assert_eq!(bench.ran(), ["git-lfs"], "{filter}");
        std::fs::remove_file(bench.at("ran")).unwrap();
    }
    for filter in [
        format!("\"{program}\" smudge; sh tools/x.sh"),
        format!("sh \"{program}\" tools/x.sh"),
        format!("\"{program} -x\" smudge tools/x.sh"),
    ] {
        let switched = switched_in_a_pane(&bench, &repo, &filter);
        assert!(switched.is_err(), "{filter}");
    }
    assert_eq!(bench.ran(), Vec::<String>::new());
}

#[test]
fn a_helper_of_the_user_is_kept_in_a_repository_in_a_pane_unless_it_names_a_file_of_it() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = repository_in_a_pane_with_tools(&bench);
    let kept = [
        "!gh auth git-credential",
        "manager",
        "!f() { test $1 = get && echo password=x; }; f",
    ];
    let dropped = [
        "!sh tools/x.sh",
        "!/usr/bin/env node tools/x.js",
        "!f() { ./tools/x.sh; }; f",
    ];
    let mut settings = "[credential]\n".to_string();
    for helper in kept.iter().chain(&dropped) {
        settings += &format!("\thelper = \"{helper}\"\n");
    }
    the_user_has(&bench, &settings);
    publish(&bench, "user.config");
    let mut ask = git(
        GitProfile::UserAction,
        ["config", "--get-all", "credential.helper"],
    );
    ask.current_dir(&repo);
    let told = crate::command::run(ask, Duration::from_secs(30), 1 << 20).unwrap();
    let told = String::from_utf8_lossy(&told.stdout).into_owned();
    let told: Vec<&str> = told.lines().filter(|line| !line.is_empty()).collect();
    assert_eq!(told, kept);
}

fn repository_with_submodules(bench: &Bench, count: usize, recurses: bool) -> PathBuf {
    let library = bench.at(&format!("library-{count}-{recurses}"));
    fixture::committed_repo(&library, &[("b.txt", "b\n")]);
    let repo = bench.repo(&format!("repo-{count}-{recurses}"));
    let source = text_of(&library);
    for number in 0..count {
        let name = format!("lib-{number}");
        let fetch = ["-c", "protocol.file.allow=always", "submodule"];
        let add = [&fetch[..], &["--quiet", "add", &source, &name]].concat();
        fixture::run(&repo, &add);
    }
    fixture::commit_all(&repo, "submodules");
    fixture::run(&repo, &["branch", "-f", "other"]);
    set(&repo, "submodule.recurse", &recurses.to_string());
    for file in [".gitattributes", ".gitmodules", "a.txt"] {
        let file = std::fs::File::options().write(true).open(repo.join(file));
        let long_ago = SystemTime::now() - Duration::from_secs(600);
        file.unwrap().set_modified(long_ago).unwrap();
    }
    fixture::run(&repo, &["update-index", "--refresh"]);
    repo
}

fn questions_asked(repo: &Path) -> [u64; 3] {
    let options = StatusOptions {
        untracked: UntrackedFiles::All,
        ignore_submodules: None,
        scope: StatusScope::Repository,
        output_cap: 1 << 20,
    };
    let soon = Instant::now() + Duration::from_secs(120);
    let asked = |act: &dyn Fn()| {
        let before = git_calls();
        act();
        git_calls() - before
    };
    [
        asked(&|| drop(crate::status::status(repo, &options, soon).unwrap())),
        asked(&|| drop(worktree::create_branch_checkout(repo, "made", None).unwrap())),
        asked(&|| worktree::switch_checkout(repo, "other", None).unwrap()),
    ]
}

fn git_calls() -> u64 {
    ["config", "ls-files", "rev-parse"]
        .map(|name| crate::counters::subcommand_counter(Some(name)).get())
        .iter()
        .sum()
}

#[test]
fn submodules_git_updates_cost_no_question_of_their_own() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    std::fs::create_dir(bench.at("pane")).unwrap();
    bench.give_to_a_sandbox(&bench.at("pane"));
    for count in [1, 4] {
        let [with, without] = [true, false]
            .map(|recurses| questions_asked(&repository_with_submodules(&bench, count, recurses)));
        assert_eq!(with, without, "{count} submodules");
    }
}

#[test]
fn settings_sent_to_the_null_device_are_no_share() {
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    for name in ["repo", "pane"] {
        let bench = Bench::new();
        let _root = scoped_root(bench.at("worktrees"));
        let repo = bench.at("repo");
        fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
        fixture::run(&repo, &["branch", "other"]);
        std::fs::create_dir_all(bench.at("pane")).unwrap();
        for key in ["core.excludesFile", "core.hooksPath"] {
            set(&repo, key, null);
        }
        let settings = ["GIT_CONFIG_GLOBAL", "GIT_CONFIG_SYSTEM"]
            .map(|name| (name.to_string(), null.to_string()));
        crate::directory_env::publish(vec![(bench.at(""), settings.to_vec())]);
        bench.give_to_a_sandbox(&bench.at(name));

        assert_eq!(a_sandbox_reaches(&repo), name == "repo");
        assert_eq!(worktree::is_clean(&repo), Ok(true), "{name}");
        worktree::switch_checkout(&repo, "other", None).unwrap();
    }
}

fn settings_kept_in_a_pane(bench: &Bench) -> PathBuf {
    let repo = bench.repo("repo");
    let planted = bench.at("pane");
    fill(bench, &planted);
    let commands = std::fs::read_to_string(planted.join("config")).unwrap();
    let mine = "[user]\n\tname = Of the user\n\temail = me@example.org\n";
    std::fs::write(planted.join("mine.config"), format!("{mine}{commands}")).unwrap();
    link(&planted.join("mine.config"), &bench.at("user.config"));
    publish(bench, "user.config");
    bench.give_to_a_sandbox(&planted);
    repo
}

#[test]
fn settings_linked_into_a_pane_keep_the_identity_and_say_where_to_trust_the_folder() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = settings_kept_in_a_pane(&bench);

    for (key, value) in [
        ("user.name", "Of the user"),
        ("user.email", "me@example.org"),
    ] {
        let mut ask = git(GitProfile::UserAction, ["config", key]);
        ask.current_dir(&repo);
        let told = crate::command::run(ask, Duration::from_secs(30), 1 << 20).unwrap();
        assert_eq!(String::from_utf8_lossy(&told.stdout).trim_end(), value);
    }
    let refusal = worktree::switch_checkout(&repo, "other", None)
        .map(drop)
        .unwrap_err();
    assert!(refusal.contains("Settings, Worktrees"), "{refusal}");
    assert_eq!(bench.ran(), Vec::<String>::new());
}

fn files_that_hold(text: &str) -> Vec<PathBuf> {
    let mut folders = vec![crate::fixture::private_temp_root().join("cache")];
    let mut found = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if std::fs::read(&path).is_ok_and(|content| {
                content
                    .windows(text.len())
                    .any(|part| part == text.as_bytes())
            }) {
                found.push(path);
            }
        }
    }
    found
}

#[test]
fn a_copy_of_the_settings_of_the_user_is_private_and_gone_once_git_ended() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    std::fs::create_dir(bench.at("pane")).unwrap();
    let secret = "Authorization: of one test only";
    let included = text_of(&bench.at("pane/config"));
    let settings =
        format!("[http]\n\textraHeader = \"{secret}\"\n[include]\n\tpath = {included}\n");
    the_user_has(&bench, &settings);
    publish(&bench, "user.config");
    bench.give_to_a_sandbox(&bench.at("pane"));

    worktree::is_clean(&repo).unwrap();
    worktree::switch_checkout(&repo, "other", None).unwrap();
    assert_eq!(files_that_hold(secret), Vec::<PathBuf>::new());

    let mut ask = git(GitProfile::UserAction, ["config", "http.extraHeader"]);
    ask.current_dir(&repo);
    ask.env("GIT_CONFIG_GLOBAL", bench.at("user.config"));
    let kept = crate::command::keep_panes_out_of_the_settings_of(&mut ask).unwrap();
    let copies = files_that_hold(secret);
    assert!(!copies.is_empty());
    #[cfg(unix)]
    for copy in &copies {
        use std::os::unix::fs::PermissionsExt as _;
        let rights = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(rights(copy), 0o600);
        assert_eq!(rights(copy.parent().unwrap()), 0o700);
    }
    drop(kept);
    assert_eq!(files_that_hold(secret), Vec::<PathBuf>::new());
}

#[test]
fn a_copy_left_by_a_paneflow_that_crashed_is_removed_by_the_next_command() {
    let bench = Bench::new();
    let repo = bench.repo("repo");
    std::fs::create_dir(bench.at("pane")).unwrap();
    included_by_the_user(&bench, &bench.at("pane/config"));
    publish(&bench, "user.config");
    bench.give_to_a_sandbox(&bench.at("pane"));
    let scratch = crate::fixture::private_temp_root().join("cache/git-probe-scratch");
    let [left, used] = ["1", "2"].map(|number| {
        let folder = scratch.join(format!("settings_copy-1000-{number}-0"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("0"), "a token").unwrap();
        folder
    });
    let lock = std::fs::File::create(used.join("lock")).unwrap();
    lock.lock().unwrap();

    worktree::is_clean(&repo).unwrap();

    assert!(!left.exists());
    assert!(used.join("0").exists());
    drop(lock);
    std::fs::remove_dir_all(&used).unwrap();
}

#[test]
fn a_filter_that_names_the_folder_of_a_pane_is_refused_by_the_name_of_its_setting() {
    let bench = Bench::new();
    let _root = scoped_root(bench.at("worktrees"));
    let repo = bench.repo("repo");
    std::fs::create_dir(bench.at("pane")).unwrap();
    the_user_has(
        &bench,
        "[filter \"planted\"]\n\tsmudge = \"\\\"$(cat ~/place)/pane/tool\\\"\"\n",
    );
    publish(&bench, "user.config");
    bench.give_to_a_sandbox(&bench.at("pane"));

    let refusal = worktree::switch_checkout(&repo, "other", None)
        .map(drop)
        .unwrap_err();

    for part in ["filter.planted.smudge", "Settings, Worktrees", "a.txt"] {
        assert!(refusal.contains(part), "{refusal}");
    }
}

#[test]
fn a_condition_on_the_folder_of_its_file_holds_whatever_the_name_of_that_folder() {
    let bench = Bench::new();
    let repo = bench.at("a [b]/repo");
    fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
    std::fs::create_dir(bench.at("pane")).unwrap();
    let included = text_of(&bench.at("pane/config"));
    let settings = format!("[includeIf \"gitdir:./\"]\n\tpath = {included}\n");
    std::fs::write(bench.at("a [b]/real.config"), settings).unwrap();
    link(
        &bench.at("a [b]/real.config"),
        &bench.at("links/linked.config"),
    );
    included_by_the_user(&bench, &bench.at("links/linked.config"));
    publish(&bench, "user.config");
    bench.give_to_a_sandbox(&bench.at("pane"));

    assert!(a_sandbox_reaches(&repo));
}
