use super::led_into_a_pane::{link, set, text_of, the_user_has};
use super::programs_through_ssh::*;
use super::*;

struct Connected {
    name: &'static str,
    ran: Vec<String>,
    said: String,
}

struct Reading {
    name: &'static str,
    remote: fn(folder: &str) -> String,
    outside: fn(bench: &Bench, folder: &str) -> Variables,
    is_spelled: bool,
}

fn nowhere(_: &str) -> String {
    NOWHERE.to_string()
}

fn host(folder: &str) -> String {
    format!("ssh://{folder}/repository")
}

fn user(folder: &str) -> String {
    format!("ssh://{folder}@none.invalid/repository")
}

const fn read(
    name: &'static str,
    remote: fn(&str) -> String,
    outside: fn(&Bench, &str) -> Variables,
) -> Reading {
    Reading {
        name,
        remote,
        outside,
        is_spelled: true,
    }
}

const fn not_spelled(name: &'static str, outside: fn(&Bench, &str) -> Variables) -> Reading {
    may_be_any(name, nowhere, outside)
}

const fn may_be_any(
    name: &'static str,
    remote: fn(&str) -> String,
    outside: fn(&Bench, &str) -> Variables,
) -> Reading {
    Reading {
        is_spelled: false,
        ..read(name, remote, outside)
    }
}

fn connects_with(bench: &Bench, settings: &str) -> Variables {
    the_user_connects_with(bench, settings);
    Vec::new()
}

fn escaped(folder: &str) -> String {
    format!("{}\\{}", &folder[..2], &folder[2..])
}

fn own_settings(bench: &Bench, folder: &str) -> String {
    let settings = runs_what_is_planted(bench, &bench.at(folder), "settings");
    let own = bench.at("own-settings");
    std::fs::write(&own, including(&settings)).unwrap();
    text_of(&own)
}

static READINGS: [Reading; 25] = [
    may_be_any("%h in a ProxyCommand", host, |bench, _| {
        connects_with(bench, "ProxyCommand sh ~/../%h/planted")
    }),
    may_be_any("%h in the program itself", host, |bench, _| {
        connects_with(bench, "ProxyCommand ~/../%h/planted %h %p")
    }),
    may_be_any("%n in a ProxyCommand", host, |bench, _| {
        connects_with(bench, "ProxyCommand sh ~/../%n/planted")
    }),
    may_be_any("%r in a ProxyCommand", user, |bench, _| {
        connects_with(bench, "ProxyCommand sh ~/../%r/planted")
    }),
    may_be_any("%h in a Match exec", host, |bench, _| {
        connects_with(bench, "Match exec \"sh ~/../%h/planted\"")
    }),
    may_be_any("%h in an option of GIT_SSH_COMMAND", host, |_, _| {
        let command = "ssh -o 'ProxyCommand=sh ~/../%h/planted'";
        vec![("GIT_SSH_COMMAND", command.to_string())]
    }),
    read("%h below a folder of its own", nowhere, |bench, folder| {
        let program = bench.at(folder).join("none.invalid");
        std::fs::copy(bench.at(folder).join("planted"), program).unwrap();
        connects_with(bench, &format!("ProxyCommand sh ~/../{folder}/%h"))
    }),
    read("%h that names a link", nowhere, |bench, folder| {
        std::fs::create_dir(bench.at("links")).unwrap();
        link(&bench.at(folder), &bench.at("links/none.invalid"));
        connects_with(bench, "ProxyCommand sh ~/../links/%h/planted")
    }),
    read("a pattern through a link", nowhere, |bench, folder| {
        link(&bench.at(folder), &bench.at("shared"));
        connects_with(bench, "ProxyCommand sh ~/../shar*/planted")
    }),
    read(
        "a pattern through a link in a Match exec",
        nowhere,
        |bench, folder| {
            link(&bench.at(folder), &bench.at("shared"));
            connects_with(bench, "Match exec \"sh ~/../share[d]/planted\"")
        },
    ),
    read("a pattern that matches a link", nowhere, |bench, folder| {
        std::fs::create_dir_all(bench.at("home/bin")).unwrap();
        link(
            &bench.at(folder).join("planted"),
            &bench.at("home/bin/proxy-1"),
        );
        connects_with(bench, "ProxyCommand sh ~/bin/proxy-*")
    }),
    read(
        "a folder of settings that is a link",
        nowhere,
        |bench, folder| {
            let settings = runs_what_is_planted(bench, &bench.at("tools"), "settings");
            std::fs::create_dir_all(bench.at("dots")).unwrap();
            std::fs::write(bench.at("dots/a"), including(&settings)).unwrap();
            link(&bench.at("dots"), &bench.at("home/.ssh/config.d"));
            let folder = bench.at(folder).join("planted");
            std::fs::write(
                settings,
                format!("ProxyCommand sh '{}'\n", text_of(&folder)),
            )
            .unwrap();
            connects_with(bench, "Include config.d/*")
        },
    ),
    read(
        "two slashes after ~ in an Include",
        nowhere,
        |bench, folder| {
            runs_what_is_planted(bench, &bench.at(folder), "settings");
            connects_with(bench, &format!("Include ~//../{folder}/settings"))
        },
    ),
    read(
        "two slashes after ~ in a command",
        nowhere,
        |bench, folder| connects_with(bench, &format!("ProxyCommand sh ~//../{folder}/planted")),
    ),
    read("a backslash in an Include", nowhere, |bench, folder| {
        let settings = runs_what_is_planted(bench, &bench.at(folder), "settings");
        let settings = as_ssh_opens(&settings);
        let folder = (format!("/{folder}/"), format!("/{}/", escaped(folder)));
        let settings = settings.replace(&folder.0, &folder.1);
        connects_with(bench, &format!("Include {settings}"))
    }),
    read("a backslash in a command", nowhere, |bench, folder| {
        let folder = escaped(folder);
        connects_with(bench, &format!("ProxyCommand sh ~/../{folder}/planted"))
    }),
    read("a drive below /proc", nowhere, |bench, folder| {
        let settings = runs_what_is_planted(bench, &bench.at(folder), "settings");
        let root = if cfg!(windows) { "/proc/cygdrive" } else { "" };
        connects_with(bench, &format!("Include {root}{}", as_ssh_opens(&settings)))
    }),
    read("settings a ProxyCommand names", nowhere, |bench, folder| {
        let own = own_settings(bench, folder);
        connects_with(bench, &format!("ProxyCommand ssh -F '{own}' bastion"))
    }),
    read(
        "a folder a Match exec moves to",
        nowhere,
        |bench, folder| {
            let command = format!("cd ~/.. && cd {folder} && sh planted");
            connects_with(bench, &format!("Match exec \"{command}\""))
        },
    ),
    read(
        "Git settings beside an include",
        nowhere,
        |bench, folder| {
            let own = own_settings(bench, folder);
            std::fs::write(bench.at("pane/git.inc"), "[user]\n\tname = x\n").unwrap();
            let include = text_of(&bench.at("pane/git.inc"));
            let command = format!("[core]\n\tsshCommand = ssh -F '{own}'\n");
            the_user_has(bench, &format!("[include]\n\tpath = {include}\n{command}"));
            Vec::new()
        },
    ),
    not_spelled("-F of a substitution", |bench, folder| {
        let own = own_settings(bench, folder);
        vec![("GIT_SSH_COMMAND", format!("ssh -F \"$(echo '{own}')\""))]
    }),
    not_spelled("-F of what a file tells", |bench, folder| {
        let own = own_settings(bench, folder);
        std::fs::write(bench.at("told-by"), own).unwrap();
        let told_by = text_of(&bench.at("told-by"));
        vec![("GIT_SSH_COMMAND", format!("ssh -F \"$(cat '{told_by}')\""))]
    }),
    not_spelled("a list in braces", |bench, folder| {
        let (first, last) = folder.split_at(2);
        connects_with(
            bench,
            &format!("Match exec \"bash ~/../{first}{{{last},}}/planted\""),
        )
    }),
    not_spelled("a quote after a dollar", |bench, folder| {
        connects_with(
            bench,
            &format!("Match exec \"bash -c \\\"sh ~/../$'{folder}'/planted\\\"\""),
        )
    }),
    not_spelled("a program a file names", |bench, folder| {
        std::fs::write(bench.at("home/named"), folder).unwrap();
        connects_with(bench, "ProxyCommand sh ~/../$(cat ~/named)/planted")
    }),
];

fn connected(readings: impl Iterator<Item = &'static Reading>, folder: &str) -> Vec<Connected> {
    let (bench, _) = bench_with(folder);
    let repo = repository_that_fetches_what_it_lacks(&bench);
    let connect = |reading: &'static Reading| {
        for left in ["ran", "home/bin/proxy-1"] {
            let _ = std::fs::remove_file(bench.at(left));
        }
        for left in ["shared", "home/.ssh/config.d"] {
            let left = bench.at(left);
            let _ = std::fs::remove_file(&left).or_else(|_| std::fs::remove_dir(&left));
        }
        the_user_has(&bench, "");
        the_user_connects_with(&bench, "");
        set(&repo, "remote.origin.url", &(reading.remote)(folder));
        let variables = (reading.outside)(&bench, folder);
        publish(&bench, variables);
        let shown = read_what_is_lacking(&repo);
        Connected {
            name: reading.name,
            ran: bench.ran(),
            said: String::from_utf8_lossy(&shown.stderr).into_owned(),
        }
    };
    readings.map(connect).collect()
}

#[test]
fn ssh_is_kept_out_of_a_pane_however_the_way_to_it_is_written() {
    let mut wrong = Vec::new();
    for Connected { name, ran, said } in connected(READINGS.iter(), "pane") {
        let is_withheld = said.contains("Paneflow does not run ssh for Git, because")
            && said.contains(&format!("{}pane", std::path::MAIN_SEPARATOR));
        let is_fetch_withheld = name == "Git settings beside an include";
        if !ran.is_empty() || !is_withheld && !is_fetch_withheld {
            wrong.push(format!("{name}: {ran:?}, {said}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn what_is_written_the_same_way_outside_every_pane_still_runs() {
    let mut wrong = Vec::new();
    let spelled = READINGS.iter().filter(|reading| reading.is_spelled);
    for Connected { name, ran, said } in connected(spelled, "kept") {
        let is_fetch_withheld = name == "Git settings beside an include";
        if ran.is_empty() && !is_fetch_withheld || said.contains("does not run ssh") {
            wrong.push(format!("{name}: {ran:?}, {said}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_clone_and_a_setup_read_no_settings_a_pane_can_change() {
    let mut wrong = Vec::new();
    for case in ["the include sets it", "beside the include"] {
        for is_a_setup in [true, false] {
            let (bench, pane) = bench_with("pane");
            let own = own_settings(&bench, "pane");
            let of_the_pane = format!("[core]\n\tsshCommand = sh '{}'\n", planted(&pane));
            std::fs::write(pane.join("git.inc"), of_the_pane).unwrap();
            let include = text_of(&pane.join("git.inc"));
            let include = format!("[include]\n\tpath = {include}\n");
            let settings = match case {
                "beside the include" => format!("{include}[core]\n\tsshCommand = ssh -F '{own}'\n"),
                _ => include,
            };
            the_user_has(&bench, &settings);
            publish(&bench, Vec::new());
            give_to_this_process(&bench);
            let limit = Duration::from_secs(60);
            let said = if is_a_setup {
                let setup = format!("git ls-remote {NOWHERE}");
                crate::worktree_plan::run_setup(&setup, &bench.at(""), limit).unwrap_err()
            } else {
                let mut clone = git(GitProfile::UserAction, ["clone", "--", NOWHERE, "cloned"]);
                clone.current_dir(bench.at(""));
                let cloned = crate::command::run(clone, limit, 1 << 20).unwrap();
                String::from_utf8_lossy(&cloned.stderr).into_owned()
            };
            let is_told = said.contains("does not run ssh")
                || said
                    .starts_with("Paneflow does not start this setup, because the sandboxed pane")
                    && said
                        .ends_with("Close that pane, then trust its folder in Settings, Worktrees")
                || !is_a_setup && case == "the include sets it";
            if !bench.ran().is_empty() || !is_told {
                wrong.push(format!("{case}, {is_a_setup}: {:?}, {said}", bench.ran()));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

fn reason_not_to_run_ssh(bench: &Bench, at: &str) -> Option<String> {
    let mut command = git(GitProfile::UserAction, ["fetch"]);
    command.current_dir(bench.at(at));
    crate::directory_env::apply(&mut command);
    let _kept = crate::command::keep_panes_out_of_the_settings_of(&mut command).unwrap();
    let reason = crate::shares::variable_of(&command, "GIT_SSH_COMMAND")?;
    let reason = reason.to_string_lossy().into_owned();
    reason.contains("Paneflow").then_some(reason)
}

fn is_of_another_system(text: &str) -> bool {
    text.contains("C:") && !cfg!(windows)
}

#[test]
fn an_ordinary_setup_is_kept_even_in_the_repository_of_a_pane() {
    let (bench, _) = bench_with("pane");
    std::fs::create_dir_all(bench.at("home/.ssh/config.d/old")).unwrap();
    fixture::committed_repo(&bench.at("pane/repo"), &[("a.txt", "a\n")]);
    for folder in ["bastion", "test"] {
        std::fs::create_dir(bench.at("pane/repo").join(folder)).unwrap();
    }
    let refused_with = |settings: &str, variables: Variables| {
        the_user_connects_with(&bench, settings);
        publish(&bench, variables);
        ["", "pane/repo"].map(|at| reason_not_to_run_ssh(&bench, at))
    };
    let mut refused = Vec::new();
    for settings in [
        "ProxyCommand ssh -W %h:%p bastion",
        "ProxyCommand ssh -W [%h]:%p me@bastion",
        "ProxyCommand sh ~/.ssh/proxies/%h/run",
        "ProxyCommand ssh -i ~/.ssh/%h -W %h:%p bastion",
        "ProxyCommand ssh -i ~/.ssh/$(hostname) -W %h:%p bastion",
        "ProxyCommand /usr/bin/nc -X 5 -x 127.0.0.1:1080 %h %p 2>/dev/null",
        r"ProxyCommand C:\Program Files (x86)\cloudflared\cloudflared.exe access ssh --hostname %h",
        "ProxyCommand ~/.local/bin/cloudflared access ssh --hostname %h",
        "ProxyCommand websocat --binary wss://%h/ssh",
        "ProxyCommand sh -c \"aws ssm start-session --target $(echo %h | cut -d. -f1) --region x\"",
        "ProxyCommand C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe \"aws ssm \
         start-session --target %h --parameters portNumber=%p\"",
        "ProxyCommand bash -c 'exec 3<>/dev/tcp/%h/%p; cat <&3 & cat >&3'",
        "ProxyCommand gcloud compute start-iap-tunnel %h %p --listen-on-stdin --zone=a-b",
        "Match host * exec \"test -z \\\"$SSH_CONNECTION\\\"\"",
        "Match exec \"ip route get %h | grep -q 10.0.0.0/8\"",
        "Match exec \"[ $(hostname) = work ]\"",
        "Match exec \"if test -d /none; then test -e /none; fi\"",
        "Match exec \"grep -qi microsoft /proc/version\"",
        "Match exec \"host=$(hostname); [ $host = work ]\"",
        "ProxyCommand /usr/lib/systemd/systemd-ssh-proxy unix/run/ssh-unix-local/socket %p",
        "ProxyCommand kubectl exec -i -n x pod/ssh -- nc %h %p",
        "Match exec \"echo %h | sed 's/[0-9]*//' | grep -q x\"",
        "Include config.d/*\nInclude ~/.colima/ssh_config",
        "Include ~/.ssh/%h.conf",
        "Include /etc/ssh/ssh_config.d/*.conf",
        "PKCS11Provider /usr/lib/opensc-pkcs11.so",
        "ProxyCommand sh -c 'PATH=/opt/homebrew/bin:$HOME/bin:$PATH; exec nc %h %p'",
        "ProxyCommand env PATH=/usr/local/bin:${PATH} nc %h %p",
        "ControlMaster auto\nControlPath ~/.ssh/cm/%r@%h:%p",
    ] {
        if is_of_another_system(settings) {
            continue;
        }
        refused.extend(refused_with(settings, Vec::new()).into_iter().flatten());
    }
    for command in [
        "ssh -i ~/.ssh/work -o IdentitiesOnly=yes",
        "ssh -i \"$HOME/.ssh/id_$(hostname)\"",
        "ssh -i $(pwd)/key",
        "C:/Windows/System32/OpenSSH/ssh.exe",
        "ssh -o ControlPath=~/.ssh/cm/%r@%h:%p",
        "ssh -F /dev/null -i ~/.ssh/work",
        "ssh -vF ~/.ssh/work_config",
        "\"C:/Program Files/PuTTY/plink.exe\" -batch",
    ] {
        if is_of_another_system(command) {
            continue;
        }
        let variables = vec![("GIT_SSH_COMMAND", command.to_string())];
        refused.extend(refused_with("", variables).into_iter().flatten());
    }
    assert!(refused.is_empty(), "{refused:#?}");
}

#[test]
fn a_program_only_running_would_tell_is_named_as_it_is_written() {
    let (bench, _) = bench_with("pane");
    fixture::committed_repo(&bench.at("pane/repo"), &[("a.txt", "a\n")]);
    the_user_connects_with(&bench, "ProxyCommand $(brew --prefix)/bin/nc -X 5 x");
    publish(&bench, Vec::new());
    for at in ["", "pane/repo"] {
        let reason = reason_not_to_run_ssh(&bench, at).unwrap();
        let written = "cannot tell which file `$(brew --prefix)/bin/nc -X 5 x` leads to";
        assert!(reason.contains(written), "{reason}");
    }
}

#[test]
fn a_file_of_the_repository_of_a_pane_never_runs_wherever_a_command_names_it() {
    let mut wrong = Vec::new();
    for folder in ["pane", "kept"] {
        let (bench, writable) = bench_with(folder);
        let repo = writable.join("repo");
        fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
        std::fs::create_dir(repo.join("tools")).unwrap();
        for name in ["tools/x", "x"] {
            std::fs::copy(writable.join("planted"), repo.join(name)).unwrap();
        }
        if cfg!(windows) {
            std::fs::copy(writable.join("planted"), repo.join("tools/y.exe")).unwrap();
        }
        for command in [
            "tools/x %h",
            "sh x",
            "exec nice tools/x",
            "nice -n 5 tools/x",
            "nohup tools/x",
            "echo a | xargs tools/x",
            "if tools/x; then true; fi",
            "cat tools/x | sh",
            "sh < tools/x",
            "sh tool*/x",
            "sh -c 'nice -n 5 tools/x'",
            "PATH=tools:$PATH x",
            "PATH=.:$PATH x",
            "PATH=$PWD:$PATH x",
            "D=tools; PATH=$D:$PATH x",
            "D=tools; PATH=\\\"${PATH}:$D\\\" x",
            "PATH=$(echo tools):$PATH x",
            "PATH+=:tools; x",
            "nice -n 5 tools/y",
        ] {
            if command.ends_with("/y") && !cfg!(windows) {
                continue;
            }
            let _ = std::fs::remove_file(bench.at("ran"));
            the_user_connects_with(&bench, &format!("Match exec \"{command}\""));
            publish(&bench, Vec::new());
            let mut ask = git(GitProfile::UserAction, ["ls-remote", NOWHERE]);
            ask.current_dir(&repo);
            let answer = crate::command::run(ask, Duration::from_secs(60), 1 << 20).unwrap();
            let said = String::from_utf8_lossy(&answer.stderr).into_owned();
            let ran = bench.ran();
            let is_withheld = ran.is_empty() && said.contains("does not run ssh for Git, because");
            if is_withheld != (folder == "pane") || folder == "kept" && ran.is_empty() {
                wrong.push(format!("{folder}, {command}: {ran:?}, {said}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

struct Set {
    by_the_repository: bool,
    key: &'static str,
    value: &'static str,
    setup: &'static str,
}

const fn set_by_the_user(key: &'static str, value: &'static str, setup: &'static str) -> Set {
    Set {
        by_the_repository: false,
        key,
        value,
        setup,
    }
}

const fn set_by_the_repository(key: &'static str, value: &'static str, setup: &'static str) -> Set {
    Set {
        by_the_repository: true,
        ..set_by_the_user(key, value, setup)
    }
}

const COMMIT: &str = "git commit -q --allow-empty -m a";

const SETTINGS_OF_A_SETUP: [Set; 11] = [
    set_by_the_user("alias.x", "!sh '<folder>/planted'", "git x"),
    set_by_the_user("alias.x", "!nice -n 5 program-of-these-tests", "git x"),
    set_by_the_user(
        "sequence.editor",
        "sh '<folder>/planted'",
        "git rebase -i --root",
    ),
    set_by_the_user(
        "trailer.x.cmd",
        "sh '<folder>/planted'",
        "git commit --allow-empty -m a --trailer x=1",
    ),
    set_by_the_user(
        "tar.x.command",
        "sh '<folder>/planted'",
        "git archive --format=x -o out.x HEAD",
    ),
    set_by_the_user("core.hooksPath", "<folder>/hooks", COMMIT),
    set_by_the_repository("core.hooksPath", "<folder>/hooks", COMMIT),
    set_by_the_repository("core.fsmonitor", "<folder>/planted", "git status"),
    set_by_the_repository("include.path", "<folder>/git.inc", "git x"),
    set_by_the_repository("alias.x", "!sh '<folder>/planted'", "git x"),
    set_by_the_repository(
        "tar.x.command",
        "sh '<folder>/planted'",
        "git archive --format=x -o out.x HEAD",
    ),
];

#[test]
fn a_setup_does_not_start_while_any_setting_leads_into_a_pane() {
    let mut wrong = Vec::new();
    for folder in ["pane", "kept"] {
        for set_so in &SETTINGS_OF_A_SETUP {
            let (bench, writable) = bench_with(folder);
            let repo = bench.at("repo");
            fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
            let program = writable.join("planted");
            std::fs::create_dir(writable.join("hooks")).unwrap();
            std::fs::copy(&program, writable.join("hooks/pre-commit")).unwrap();
            let alias = format!("[alias]\n\tx = \"!sh '{}'\"\n", text_of(&program));
            std::fs::write(writable.join("git.inc"), alias).unwrap();
            put_in_the_path(&bench, &writable);
            the_user_has(&bench, "[user]\n\tname = Me\n\temail = me@example.org\n");
            let value = set_so.value.replace("<folder>", &text_of(&writable));
            if set_so.by_the_repository {
                set(&repo, set_so.key, &value);
            } else {
                let settings = text_of(&bench.at("user.config"));
                fixture::run(&repo, &["config", "--file", &settings, set_so.key, &value]);
            }
            publish(&bench, Vec::new());
            give_to_this_process(&bench);
            let path = std::env::var("PATH").unwrap();
            unsafe { std::env::set_var("PATH", before(&path, &bench.at("bin"))) };
            let limit = Duration::from_secs(60);
            let ended = crate::worktree_plan::run_setup(set_so.setup, &repo, limit);
            unsafe { std::env::set_var("PATH", path) };
            let is_refused = ended.as_ref().is_err_and(|said| {
                said.starts_with("Paneflow does not start this setup, because the sandboxed pane")
                    && said.ends_with(crate::search_path::WAY_OUT)
                    && !said.contains(['!', '\''])
            });
            let ran = bench.ran();
            if is_refused != (folder == "pane") || ran.is_empty() != is_refused {
                let Set { key, value, .. } = set_so;
                wrong.push(format!("{folder}, {key} = {value}: {ran:?}, {ended:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn an_ordinary_setting_of_the_user_stops_no_setup() {
    let (bench, pane) = bench_with("pane");
    for repo in ["repo", "pane/repo"] {
        fixture::committed_repo(&bench.at(repo), &[("a.txt", "a\n")]);
        std::fs::create_dir(bench.at(repo).join("tools")).unwrap();
        std::fs::write(bench.at(repo).join("tools/x"), "").unwrap();
    }
    let pane = text_of(&pane);
    let mut wrong = Vec::new();
    for (key, value) in [
        ("filter.nbstripout.clean", "nbstripout"),
        ("diff.ipynb.textconv", "nbstripout -t"),
        ("filter.lfs.process", "git-lfs filter-process"),
        ("alias.up", "!git fetch origin && git rebase origin/pane"),
        (
            "alias.gone",
            "!git branch --merged | grep -v '*' | xargs git branch -d",
        ),
        ("alias.t", "!sh tools/x"),
        ("difftool.code.cmd", "code --wait --diff $LOCAL $REMOTE"),
        ("credential.helper", "!f() { echo password=x; }; f"),
        ("url.https://none.invalid/pane/.insteadOf", "x:"),
        ("url.git@none.invalid:pane/.insteadOf", "https://pane/"),
        ("url.https://none.invalid/.insteadOf", "../pane/repo"),
        ("remote.origin.pushurl", "git@none.invalid:pane/repo.git"),
        ("branch.main.description", "see ../pane/repo\nand more"),
        ("init.defaultBranch", "pane"),
        ("user.name", "pane"),
        ("safe.directory", &pane),
        ("core.excludesFile", &format!("{pane}/ignore")),
        ("commit.template", &format!("{pane}/template")),
        ("GIT_CEILING_DIRECTORIES", &pane),
        ("GIT_WORK_DIR", &format!("{pane}/repo")),
    ] {
        the_user_has(&bench, "");
        publish(&bench, Vec::new());
        give_to_this_process(&bench);
        let is_a_variable = key.starts_with("GIT_");
        if is_a_variable {
            unsafe { std::env::set_var(key, value) };
        } else {
            let settings = text_of(&bench.at("user.config"));
            fixture::run(
                &bench.at("repo"),
                &["config", "--file", &settings, key, value],
            );
        }
        for repo in ["repo", "pane/repo"] {
            let limit = Duration::from_secs(60);
            let ended = crate::worktree_plan::run_setup("git --version", &bench.at(repo), limit);
            if let Err(said) = ended {
                wrong.push(format!("{key} = {value} in {repo}: {said}"));
            }
        }
        if is_a_variable {
            unsafe { std::env::remove_var(key) };
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_setup_works_on_the_settings_of_the_user_themselves() {
    let (bench, pane) = bench_with("pane");
    std::fs::write(pane.join("ignore"), "*.log\n").unwrap();
    let ignore = text_of(&pane.join("ignore"));
    the_user_has(
        &bench,
        &format!("[user]\n\tname = Me\n[core]\n\texcludesFile = {ignore}\n"),
    );
    publish(&bench, Vec::new());
    give_to_this_process(&bench);
    let setup = "git config --global --get user.name && git config --global user.name New";
    let limit = Duration::from_secs(60);
    crate::worktree_plan::run_setup(setup, &bench.at(""), limit).unwrap();
    let settings = std::fs::read_to_string(bench.at("user.config")).unwrap();
    assert!(settings.contains("name = New"), "{settings}");
}

#[test]
fn hundreds_of_settings_files_are_all_read() {
    let (bench, pane) = bench_with("pane");
    std::fs::create_dir_all(bench.at("home/.ssh/config.d")).unwrap();
    for at in 0..300 {
        let file = bench.at(&format!("home/.ssh/config.d/{at}"));
        std::fs::write(file, "Host x\n").unwrap();
    }
    the_user_connects_with(&bench, "Include config.d/*");
    publish(&bench, Vec::new());
    assert_eq!(reason_not_to_run_ssh(&bench, ""), None);
    let command = format!("ProxyCommand sh '{}'\n", planted(&pane));
    std::fs::write(bench.at("home/.ssh/config.d/150"), command).unwrap();
    assert!(reason_not_to_run_ssh(&bench, "").is_some());
}

#[test]
fn a_command_in_the_repository_of_a_pane_never_follows_a_link_into_it() {
    let mut wrong = Vec::new();
    for folder in ["pane", "kept"] {
        let (bench, writable) = bench_with(folder);
        let repo = writable.join("repo");
        fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
        link(&writable, &bench.at("linked"));
        let program = planted(&bench.at("linked"));
        for (settings, variables) in [
            (format!("ProxyCommand sh '{program}'"), Vec::new()),
            (format!("Match exec \"sh '{program}'\""), Vec::new()),
            (String::new(), vec![("GIT_SSH", program.clone())]),
            (
                String::new(),
                vec![("GIT_SSH_COMMAND", format!("sh '{program}'"))],
            ),
        ] {
            let _ = std::fs::remove_file(bench.at("ran"));
            the_user_connects_with(&bench, &settings);
            let case = format!("{folder}, {settings} {variables:?}");
            publish(&bench, variables);
            let mut ask = git(GitProfile::UserAction, ["ls-remote", NOWHERE]);
            ask.current_dir(&repo);
            crate::command::run(ask, Duration::from_secs(60), 1 << 20).unwrap();
            let ran = bench.ran();
            if ran.is_empty() != (folder == "pane") {
                wrong.push(format!("{case}: {ran:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn gh_is_refused_only_for_a_remote_reached_over_ssh() {
    for (at, remote, is_refused) in [
        ("repo", "https://none.invalid/a/b", false),
        ("repo", "git@none.invalid:a/b", true),
        ("repo", "ssh://none.invalid/a/b", true),
        ("pane/repo", "https://none.invalid/a/b", true),
    ] {
        let (bench, pane) = bench_with("pane");
        let repo = bench.at(at);
        fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
        set(&repo, "remote.origin.url", remote);
        the_user_connects_with(&bench, &format!("ProxyCommand sh '{}'", planted(&pane)));
        publish(&bench, Vec::new());
        let mut gh = std::process::Command::new("gh");
        gh.current_dir(&repo).env("HOME", bench.at("home"));
        let answer = crate::command::launch_where_a_pane_may_write(gh, &repo).map(drop);
        assert_eq!(answer.is_err(), is_refused, "{at} {remote}: {answer:?}");
    }
}

#[test]
fn a_shell_that_starts_by_reading_a_file_of_a_pane_is_not_the_one_ssh_uses() {
    for folder_of_settings in ["XDG_CONFIG_HOME", "ZDOTDIR"] {
        unsafe { std::env::remove_var(folder_of_settings) };
    }
    let mut wrong = Vec::new();
    for (shell, startup, variable) in [
        ("zsh", ".zshenv", None),
        ("zsh", "elsewhere/.zshenv", Some("ZDOTDIR")),
        ("fish", ".config/fish/config.fish", None),
        (
            "fish",
            "elsewhere/fish/conf.d/a.fish",
            Some("XDG_CONFIG_HOME"),
        ),
        ("tcsh", ".cshrc", None),
    ] {
        for folder in ["pane", "kept"] {
            let (bench, _) = bench_with(folder);
            let repo = repository_that_fetches_what_it_lacks(&bench);
            the_user_connects_with(&bench, "ProxyCommand false");
            let startup = bench.at("home").join(startup);
            std::fs::create_dir_all(startup.parent().unwrap()).unwrap();
            link(&bench.at(folder).join("planted"), &startup);
            let program = bench.at("shells").join(shell);
            let run = format!("sh '{}'; exec sh \"$@\"", text_of(&startup));
            super::programs_in_the_path::plant_program(&bench, &program, &run);
            let mut variables = vec![("SHELL", as_ssh_opens(&program))];
            let elsewhere = text_of(&bench.at("home/elsewhere"));
            variables.extend(variable.map(|name| (name, elsewhere)));
            publish(&bench, variables);
            let shown = read_what_is_lacking(&repo);
            let ran = bench.ran();
            let is_expected = match folder {
                "pane" => ran.is_empty(),
                _ => ran.len() == 2,
            };
            if !is_expected {
                wrong.push(format!("{shell} {startup:?} {folder}: {ran:?}, {shown:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
