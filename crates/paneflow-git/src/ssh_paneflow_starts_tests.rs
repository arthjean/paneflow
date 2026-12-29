use std::process::Command;

use super::led_into_a_pane::{link, set, text_of, the_user_has};
use super::programs_through_ssh::*;
use super::*;

const HOST: [&str; 3] = ["--", "none.invalid", "true"];

struct Connected {
    ran: Vec<String>,
    said: String,
}

fn connected(bench: &Bench, options: &[&str], from: &Path) -> Connected {
    crate::search_path::vet_every_launch();
    let mut ssh = Command::new("ssh");
    ssh.args(["-T", "-p", "22"])
        .args(options)
        .args(HOST)
        .current_dir(from);
    let said = match paneflow_process::spawn_stdio_session(ssh) {
        Err(refusal) => refusal.to_string(),
        Ok(mut session) => {
            let ended = session.wait_for_exit(Duration::from_secs(60));
            assert!(ended.is_some_and(|status| !status.success()));
            let diagnostics = session.stderr_tail();
            diagnostics.wait_closed(Duration::from_secs(60));
            diagnostics.last_lines(20).join("\n")
        }
    };
    Connected {
        ran: bench.ran(),
        said,
    }
}

struct Way {
    name: &'static str,
    options: fn(&Bench, &Path) -> Vec<String>,
}

const WAYS: [Way; 7] = [
    Way {
        name: "ProxyCommand",
        options: |bench, folder| {
            the_user_connects_with(bench, &format!("ProxyCommand sh '{}'", planted(folder)));
            Vec::new()
        },
    },
    Way {
        name: "Match exec",
        options: |bench, folder| {
            let settings = format!("Match exec \"sh '{}'\"", planted(folder));
            the_user_connects_with(bench, &settings);
            Vec::new()
        },
    },
    Way {
        name: "Include",
        options: |bench, folder| {
            let settings = runs_what_is_planted(bench, folder, "settings");
            std::fs::copy(folder.join("planted"), bench.at("tools/planted")).unwrap();
            the_user_connects_with(bench, &format!("Include {}", as_ssh_opens(&settings)));
            Vec::new()
        },
    },
    Way {
        name: "settings that are a link",
        options: |bench, folder| {
            let settings = runs_what_is_planted(bench, folder, "settings.txt");
            link(&settings, &bench.at("home/.ssh/config"));
            Vec::new()
        },
    },
    Way {
        name: "a name the PATH finds",
        options: |bench, folder| {
            put_in_the_path(bench, folder);
            the_user_connects_with(bench, &format!("ProxyCommand {OF_THE_PATH} %h %p"));
            Vec::new()
        },
    },
    Way {
        name: "-F",
        options: |bench, folder| {
            let settings = runs_what_is_planted(bench, folder, "settings");
            let own = bench.at("own-settings");
            std::fs::write(&own, including(&settings)).unwrap();
            vec!["-F".to_string(), text_of(&own)]
        },
    },
    Way {
        name: "-o",
        options: |_, folder| {
            let option = format!("ProxyCommand=sh '{}'", planted(folder));
            vec!["-4o".to_string(), option]
        },
    },
];

#[test]
fn the_ssh_paneflow_starts_runs_no_program_a_pane_wrote() {
    let mut wrong = Vec::new();
    for folder in ["pane", "kept"] {
        for way in &WAYS {
            let (bench, writable) = bench_with(folder);
            let path = std::env::var("PATH").unwrap();
            let bin = bench.at("bin");
            unsafe { std::env::set_var("PATH", before(&path, &bin)) };
            let options = (way.options)(&bench, &writable);
            let options: Vec<&str> = options.iter().map(String::as_str).collect();
            give_to_this_process(&bench);
            let Connected { ran, said } = connected(&bench, &options, &bench.at(""));
            let pane = bench.at("pane").canonicalize().unwrap();
            let pane = crate::repo::strip_verbatim_prefix(pane);
            let pane = pane.display();
            let is_refused = said.contains(&format!(
                "Paneflow does not run ssh, because the sandboxed pane in {pane} can write "
            )) && said.ends_with(crate::search_path::WAY_OUT);
            if is_refused != (folder == "pane") || ran.is_empty() != is_refused {
                wrong.push(format!("{folder}, {}: {ran:?}, {said}", way.name));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_file_of_the_folder_ssh_starts_in_runs_only_out_of_reach_of_every_pane() {
    for folder in ["pane", "kept"] {
        for is_named_through_a_link in [false, true] {
            let (bench, writable) = bench_with(folder);
            let mut program = "planted".to_string();
            if is_named_through_a_link {
                link(&writable, &bench.at("linked"));
                program = format!("'{}'", planted(&bench.at("linked")));
            }
            the_user_connects_with(&bench, &format!("ProxyCommand nice -n 5 sh {program}"));
            give_to_this_process(&bench);
            let Connected { ran, said } = connected(&bench, &[], &writable);
            assert_eq!(ran.is_empty(), folder == "pane", "{program}: {said}");
            let is_refused = said.contains("does not run ssh");
            assert_eq!(is_refused, folder == "pane", "{program}: {said}");
        }
    }
}

#[test]
fn only_what_ssh_reads_stops_a_connection() {
    let (bench, pane) = bench_with("pane");
    std::fs::write(pane.join("true"), "").unwrap();
    std::fs::write(pane.join("me"), "").unwrap();
    let guard = "Match final exec \"test x$TERM = xxterm-paneflow && test %p = 22\"\n  \
                 SetEnv TERM=xterm-256color\nHost *";
    the_user_connects_with(&bench, guard);
    give_to_this_process(&bench);
    let key = text_of(&pane.join("key"));
    for options in [&["-i", &key][..], &["-l", "me"], &["-E", "none"]] {
        for from in [bench.at(""), pane.clone()] {
            let Connected { said, .. } = connected(&bench, options, &from);
            assert!(!said.contains("Paneflow"), "{options:?}: {said}");
        }
    }
    the_user_connects_with(&bench, &format!("ProxyCommand sh '{}'", planted(&pane)));
    let own = bench.at("own-settings");
    std::fs::write(&own, "Host *\n  AddressFamily inet\n  Hostname ::1\n").unwrap();
    let Connected { ran, said } = connected(&bench, &["-F", &text_of(&own)], &bench.at(""));
    assert!(ran.is_empty() && !said.contains("Paneflow"), "{said}");
    let mut asks_no_host = Command::new("ssh");
    asks_no_host.arg("-V");
    paneflow_process::vet(&mut asks_no_host).unwrap();
}

#[test]
fn a_list_of_panes_paneflow_cannot_read_stops_the_connection_and_says_so() {
    let (bench, _) = bench_with("kept");
    give_to_this_process(&bench);
    let list = paneflow_home::sandboxed_folders_path_in(&bench.home());
    std::fs::remove_file(&list).unwrap();
    std::fs::create_dir(&list).unwrap();
    let Connected { said, .. } = connected(&bench, &[], &bench.at(""));
    assert!(
        said.contains("cannot tell which folders a sandboxed pane can write"),
        "{said}"
    );
}

fn given_by_the_environment(form: &str, settings: &[(&str, String)]) -> Variables {
    if form == "GIT_CONFIG_PARAMETERS" {
        let quoted = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
        let settings: Vec<String> = settings
            .iter()
            .map(|(key, value)| format!("{}={}", quoted(key), quoted(value)))
            .collect();
        return vec![("GIT_CONFIG_PARAMETERS", settings.join(" "))];
    }
    const NAMES: [[&str; 2]; 3] = [
        ["GIT_CONFIG_KEY_0", "GIT_CONFIG_VALUE_0"],
        ["GIT_CONFIG_KEY_1", "GIT_CONFIG_VALUE_1"],
        ["GIT_CONFIG_KEY_2", "GIT_CONFIG_VALUE_2"],
    ];
    let mut variables = vec![("GIT_CONFIG_COUNT", settings.len().to_string())];
    for ([name, holds], (key, value)) in NAMES.into_iter().zip(settings) {
        variables.extend([(name, key.to_string()), (holds, value.clone())]);
    }
    variables
}

#[test]
fn no_setting_of_the_environment_makes_git_run_a_program_a_pane_wrote() {
    let mut wrong = Vec::new();
    for form in ["GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS"] {
        for case in ["a filter", "hooks", "an include"] {
            for folder in ["pane", "kept"] {
                let (bench, writable) = bench_with(folder);
                let _root = scoped_root(bench.at("worktrees"));
                let repo = bench.repo("repo");
                let program = format!("sh '{}'; cat", planted(&writable));
                let hook = writable.join("hooks/post-checkout");
                std::fs::create_dir(writable.join("hooks")).unwrap();
                std::fs::copy(writable.join("planted"), hook).unwrap();
                let include = writable.join("git.inc");
                let filter = format!("[filter \"planted\"]\n\tsmudge = \"{program}\"\n");
                std::fs::write(&include, filter).unwrap();
                let led = match case {
                    "a filter" => ("filter.planted.smudge", program),
                    "hooks" => ("core.hooksPath", text_of(&writable.join("hooks"))),
                    _ => ("include.path", text_of(&include)),
                };
                let settings = [("user.name", "It's me".to_string()), led];
                publish(&bench, given_by_the_environment(form, &settings));

                let mut ask = git(GitProfile::UserAction, ["config", "user.name"]);
                ask.current_dir(&repo);
                let name = crate::command::run(ask, Duration::from_secs(60), 1 << 20).unwrap();
                let name = String::from_utf8_lossy(&name.stdout).into_owned();
                let switched = worktree::switch_checkout(&repo, "other", None).map(drop);

                let ran = bench.ran();
                let is_told = switched.as_ref().is_err_and(|refusal| {
                    refusal.contains("planted") && refusal.contains(crate::search_path::WAY_OUT)
                });
                let is_expected = match (folder, case) {
                    ("kept", "hooks") => ran == ["planted"],
                    ("kept", _) => ran == ["planted"] && switched.is_ok(),
                    (_, "a filter") => ran.is_empty() && is_told,
                    (_, "hooks") => ran.is_empty() && switched.is_ok(),
                    _ => ran.is_empty(),
                };
                if !is_expected || name.trim() != "It's me" {
                    wrong.push(format!(
                        "{form}, {case}, {folder}: {ran:?}, {name:?}, {switched:?}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_setup_does_not_start_while_a_variable_git_runs_leads_into_a_pane() {
    let mut wrong = Vec::new();
    for (variable, setup) in [
        ("GIT_EDITOR", "git commit --allow-empty"),
        ("EDITOR", "git commit --allow-empty"),
        ("VISUAL", "git commit --allow-empty"),
        ("GIT_SEQUENCE_EDITOR", "git rebase -i --root"),
        ("GIT_EXTERNAL_DIFF", "git diff HEAD~"),
        ("GIT_DIFFTOOL_EXTCMD", "git difftool --no-prompt HEAD~"),
        ("GIT_CONFIG_PARAMETERS", "git x"),
    ] {
        for folder in ["pane", "kept"] {
            let (bench, writable) = bench_with(folder);
            let repo = bench.repo("repo");
            std::fs::write(repo.join("a.txt"), "changed\n").unwrap();
            fixture::commit_all(&repo, "again");
            the_user_has(&bench, "[user]\n\tname = Me\n\temail = me@example.org\n");
            publish(&bench, Vec::new());
            give_to_this_process(&bench);
            let program = format!("sh '{}'", planted(&writable));
            let value = match variable {
                "GIT_CONFIG_PARAMETERS" => {
                    let alias = format!("!{program}").replace('\'', r"'\''");
                    format!("'alias.x'='{alias}'")
                }
                _ => program,
            };
            unsafe { std::env::set_var("TERM", "xterm") };
            unsafe { std::env::set_var(variable, value) };
            let limit = Duration::from_secs(60);
            let ended = crate::worktree_plan::run_setup(setup, &repo, limit);
            unsafe { std::env::remove_var(variable) };
            let ran = bench.ran();
            let pane = text_of(&bench.at("pane"));
            let is_refused = ended.as_ref().is_err_and(|said| {
                said.starts_with("Paneflow does not start this setup, because the sandboxed pane")
                    && said
                        .replace('\\', "/")
                        .contains(&format!("can write {pane}"))
                    && said.contains(", which Git would read or run. ")
                    && !said.contains(['!', '\''])
                    && said.ends_with(crate::search_path::WAY_OUT)
            });
            if is_refused != (folder == "pane") || ran.is_empty() != is_refused {
                wrong.push(format!("{folder}, {variable}: {ran:?}, {ended:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_background_status_runs_no_filter_whatever_settings_the_environment_gives() {
    let mut wrong = Vec::new();
    for form in ["GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS"] {
        for case in ["nothing", "a harmless name", "an alias into a pane"] {
            for is_known in [false, true] {
                let (bench, pane) = bench_with("pane");
                let repo = bench.repo("repo");
                let filter = format!("sh '{}'; cat", planted(&bench.at("tools")));
                for driver in ["first", "planted"] {
                    set(&repo, &format!("filter.{driver}.clean"), &filter);
                }
                let settings = match case {
                    "nothing" => Vec::new(),
                    "a harmless name" => vec![("user.name", "Me".to_string())],
                    _ => vec![("alias.x", format!("!sh '{}'", planted(&pane)))],
                };
                let variables = if settings.is_empty() {
                    Vec::new()
                } else {
                    given_by_the_environment(form, &settings)
                };
                publish(&bench, variables);
                let file = repo.join("a.txt");
                let file = std::fs::File::options().write(true).open(file).unwrap();
                let earlier = SystemTime::now() - Duration::from_secs(54321);
                file.set_modified(earlier).unwrap();

                let mut status = git(GitProfile::Probe, ["status", "--porcelain"]);
                status.current_dir(&repo);
                if is_known {
                    let drivers = ["first", "planted"].map(String::from).into();
                    crate::command::remember_the_filters_of(&mut status, &drivers);
                }
                let told = crate::command::run(status, Duration::from_secs(60), 1 << 20).unwrap();
                let ran = bench.ran();
                if !ran.is_empty() || !told.status.success() {
                    wrong.push(format!("{form}, {case}, {is_known}: {ran:?}, {told:?}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_clone_copies_no_hook_from_the_templates_of_a_pane() {
    for folder in ["pane", "kept"] {
        let (bench, writable) = bench_with(folder);
        fixture::committed_repo(&bench.at("source"), &[("a.txt", "a\n")]);
        let hooks = writable.join("templates/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::copy(writable.join("planted"), hooks.join("post-checkout")).unwrap();
        let templates = text_of(&writable.join("templates"));
        publish(&bench, vec![("GIT_TEMPLATE_DIR", templates)]);

        let mut clone = git(GitProfile::UserAction, ["clone", "source", "cloned"]);
        clone.current_dir(bench.at(""));
        let told = crate::command::run(clone, Duration::from_secs(60), 1 << 20).unwrap();

        assert!(bench.at("cloned/a.txt").is_file(), "{told:?}");
        assert_eq!(bench.ran().is_empty(), folder == "pane", "{told:?}");
    }
}

#[cfg(windows)]
#[test]
fn the_ssh_of_windows_starts_no_program_of_the_folder_it_runs_in() {
    let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
    let ssh = windows.join("OpenSSH").join("ssh.exe");
    if !ssh.is_file() {
        eprintln!("skipped: this machine has no ssh of Windows");
        return;
    }
    let mut wrong = Vec::new();
    for is_a_pane_open in [true, false] {
        for keyword in ["ProxyCommand tunnel", "Match exec \"tunnel"] {
            for starts_it in ["paneflow", "git", "gh"] {
                let (bench, pane) = bench_with("pane");
                if !is_a_pane_open {
                    let list = paneflow_home::sandboxed_folders_path_in(&bench.home());
                    std::fs::remove_file(list).unwrap();
                }
                std::fs::copy(windows.join("curl.exe"), pane.join("tunnel.exe")).unwrap();
                let ran = text_of(&bench.at("ran"));
                let trace = bench.at("trace");
                std::fs::write(&trace, "planted\n").unwrap();
                let trace = text_of(&trace);
                let mut settings = format!("{keyword} -s -o {ran} file:///{trace}");
                if keyword.starts_with("Match") {
                    settings += "\"\nHost *\n  ProxyCommand none.exe";
                }
                let own = bench.at("own-settings");
                std::fs::write(&own, settings).unwrap();
                give_to_this_process(&bench);
                publish(&bench, Vec::new());
                crate::search_path::vet_every_launch();
                if starts_it == "git" {
                    let program = format!("'{}' -F '{}'", text_of(&ssh), text_of(&own));
                    unsafe { std::env::set_var("GIT_SSH_COMMAND", program) };
                    let mut ask = git(GitProfile::UserAction, ["ls-remote", NOWHERE]);
                    ask.current_dir(&pane);
                    crate::command::run(ask, Duration::from_secs(60), 1 << 20).unwrap();
                    unsafe { std::env::remove_var("GIT_SSH_COMMAND") };
                } else if starts_it == "gh" {
                    let program = bench.at("tools/gh.exe");
                    std::fs::copy(windows.join("cmd.exe"), &program).unwrap();
                    let mut ask = Command::new(program);
                    ask.arg("/c")
                        .arg(&ssh)
                        .args(["-F", &text_of(&own)])
                        .args(HOST)
                        .current_dir(&pane);
                    let (launch, _) =
                        crate::command::launch_where_a_pane_may_write(ask, &pane).unwrap();
                    let limit = Duration::from_secs(60);
                    paneflow_process::run_with_timeout(launch, limit, 1 << 20).unwrap();
                } else {
                    let mut ask = Command::new(&ssh);
                    ask.args(["-F", &text_of(&own)])
                        .args(HOST)
                        .current_dir(&pane);
                    let mut session = paneflow_process::spawn_stdio_session(ask).unwrap();
                    session.wait_for_exit(Duration::from_secs(60)).unwrap();
                }
                if bench.ran().is_empty() != is_a_pane_open {
                    wrong.push(format!(
                        "{keyword}, {starts_it}, pane {is_a_pane_open}: {:?}",
                        bench.ran()
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
