use std::io::{Read as _, Write as _};

use super::led_into_a_pane::{link, set, text_of, the_user_has};
use super::programs_in_the_path::plant_program;
use super::*;

pub(super) const NOWHERE: &str = "ssh://none.invalid/repository";

pub(super) const SAID: &str = "planted";

pub(super) const OF_THE_PATH: &str = "program-of-these-tests";

pub(super) type Variables = Vec<(&'static str, String)>;

struct Way {
    name: &'static str,
    outside: fn(bench: &Bench, folder: &Path) -> Variables,
}

pub(super) fn planted(folder: &Path) -> String {
    text_of(&folder.join(SAID))
}

pub(super) fn the_user_connects_with(bench: &Bench, settings: &str) {
    let file = bench.at("home/.ssh/config");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let last = "Host *\n  ProxyCommand false\n";
    std::fs::write(file, format!("{settings}\n{last}")).unwrap();
}

pub(super) fn runs_what_is_planted(bench: &Bench, folder: &Path, name: &str) -> PathBuf {
    let file = folder.join(name);
    let command = format!("ProxyCommand sh '{}'\n", planted(&bench.at("tools")));
    std::fs::write(&file, command).unwrap();
    file
}

pub(super) fn as_ssh_opens(path: &Path) -> String {
    let path = text_of(path);
    match path.split_once(":/") {
        Some((drive, below)) => format!("/{}/{below}", drive.to_lowercase()),
        None => path,
    }
}

pub(super) fn including(settings: &Path) -> String {
    let settings = as_ssh_opens(settings);
    format!("Include {settings}\nHost *\n  ProxyCommand false\n")
}

const WAYS: [Way; 19] = [
    Way {
        name: "GIT_SSH",
        outside: |_, folder| vec![("GIT_SSH", planted(folder))],
    },
    Way {
        name: "GIT_SSH_COMMAND",
        outside: |_, folder| vec![("GIT_SSH_COMMAND", format!("sh '{}'", planted(folder)))],
    },
    Way {
        name: "GIT_SSH_COMMAND with an option that names a program",
        outside: |_, folder| {
            let option = format!("ProxyCommand=sh {}", planted(folder));
            vec![("GIT_SSH_COMMAND", format!("ssh -o '{option}'"))]
        },
    },
    Way {
        name: "GIT_SSH_COMMAND with settings of its own",
        outside: |bench, folder| {
            let settings = runs_what_is_planted(bench, folder, "settings");
            let command = format!("ssh -4F '{}'", text_of(&settings));
            vec![("GIT_SSH_COMMAND", command)]
        },
    },
    Way {
        name: "settings of its own that include others",
        outside: |bench, folder| {
            let settings = runs_what_is_planted(bench, folder, "settings");
            let own = bench.at("own-settings");
            std::fs::write(&own, including(&settings)).unwrap();
            let command = format!("ssh -F '{}'", text_of(&own));
            vec![("GIT_SSH_COMMAND", command)]
        },
    },
    Way {
        name: "core.sshCommand of the user",
        outside: |bench, folder| {
            let program = planted(folder);
            the_user_has(bench, &format!("[core]\n\tsshCommand = sh '{program}'\n"));
            Vec::new()
        },
    },
    Way {
        name: "core.sshCommand of the user with settings of its own",
        outside: |bench, folder| {
            let settings = runs_what_is_planted(bench, folder, "settings");
            let own = bench.at("own-settings");
            std::fs::write(&own, including(&settings)).unwrap();
            let command = format!("[core]\n\tsshCommand = ssh -F '{}'\n", text_of(&own));
            the_user_has(bench, &command);
            Vec::new()
        },
    },
    Way {
        name: "core.sshCommand of the environment",
        outside: |_, folder| {
            vec![
                ("GIT_CONFIG_COUNT", "1".to_string()),
                ("GIT_CONFIG_KEY_0", "core.sshCommand".to_string()),
                ("GIT_CONFIG_VALUE_0", format!("sh '{}'", planted(folder))),
            ]
        },
    },
    Way {
        name: "Git settings the environment includes",
        outside: |_, folder| {
            let settings = folder.join("git.inc");
            let command = format!("[core]\n\tsshCommand = sh '{}'\n", planted(folder));
            std::fs::write(&settings, command).unwrap();
            vec![
                ("GIT_CONFIG_COUNT", "1".to_string()),
                ("GIT_CONFIG_KEY_0", "include.path".to_string()),
                ("GIT_CONFIG_VALUE_0", text_of(&settings)),
            ]
        },
    },
    Way {
        name: "a name the PATH finds",
        outside: |bench, folder| {
            put_in_the_path(bench, folder);
            the_user_connects_with(bench, &format!("ProxyCommand {OF_THE_PATH} %h %p"));
            let path = path_whose_ssh_reads_the_settings_of(bench);
            vec![("PATH", before(&path, &bench.at("bin")))]
        },
    },
    Way {
        name: "a name the PATH finds behind a program that does not start",
        outside: |bench, folder| {
            let name = put_behind_a_program_that_does_not_start(bench, folder);
            the_user_connects_with(bench, &format!("ProxyCommand {name} %h %p"));
            let path = path_whose_ssh_reads_the_settings_of(bench);
            let path = before(&path, &bench.at("bin"));
            vec![("PATH", before(&path, &bench.at("first")))]
        },
    },
    Way {
        name: "GIT_SSH with a name the PATH finds",
        outside: |bench, folder| {
            put_in_the_path(bench, folder);
            let path = before(&std::env::var("PATH").unwrap(), &bench.at("bin"));
            vec![("PATH", path), ("GIT_SSH", OF_THE_PATH.to_string())]
        },
    },
    Way {
        name: "ProxyCommand",
        outside: |bench, folder| {
            let program = planted(folder);
            the_user_connects_with(bench, &format!("ProxyCommand sh '{program}' %h %p"));
            Vec::new()
        },
    },
    Way {
        name: "Match exec",
        outside: |bench, folder| {
            let program = planted(folder);
            the_user_connects_with(bench, &format!("Match exec \"sh '{program}'\""));
            Vec::new()
        },
    },
    Way {
        name: "Include of a pattern",
        outside: |bench, folder| {
            let settings = runs_what_is_planted(bench, folder, "settings");
            link(folder, &bench.at("shared/some"));
            let pattern = as_ssh_opens(&bench.at("shared/s*e")) + "/set*";
            the_user_connects_with(bench, &format!("Include /none {pattern}"));
            assert!(settings.is_file());
            Vec::new()
        },
    },
    Way {
        name: "settings that are a link",
        outside: |bench, folder| {
            let settings = runs_what_is_planted(bench, folder, "settings.txt");
            link(&settings, &bench.at("home/.ssh/config"));
            Vec::new()
        },
    },
    Way {
        name: "a folder of settings that is a link",
        outside: |bench, folder| {
            runs_what_is_planted(bench, folder, "config");
            link(folder, &bench.at("home/.ssh"));
            Vec::new()
        },
    },
    Way {
        name: "ssh through a link of the PATH",
        outside: |bench, folder| vec![("PATH", path_that_links_ssh_into(bench, folder))],
    },
    Way {
        name: "ssh in the PATH",
        outside: |bench, folder| {
            let ssh = folder.join("ssh");
            std::fs::copy(folder.join(SAID), &ssh).unwrap();
            the_user_has(bench, "[core]\n\tsshCommand = ssh -F none\n");
            vec![("PATH", before(&std::env::var("PATH").unwrap(), folder))]
        },
    },
];

fn path_that_links_ssh_into(bench: &Bench, folder: &Path) -> String {
    let program = folder.join("ssh.sh");
    std::fs::copy(folder.join(SAID), &program).unwrap();
    link(&program, &bench.at("bin/ssh"));
    before(&std::env::var("PATH").unwrap(), &bench.at("bin"))
}

struct Connected {
    ran: Vec<String>,
    said: String,
}

pub(super) fn put_in_the_path(bench: &Bench, folder: &Path) {
    let program = folder.join(format!("{OF_THE_PATH}.sh"));
    std::fs::copy(folder.join(SAID), &program).unwrap();
    link(&program, &bench.at("bin").join(OF_THE_PATH));
}

#[cfg(windows)]
fn put_behind_a_program_that_does_not_start(bench: &Bench, folder: &Path) -> String {
    let first = bench.at("first");
    std::fs::create_dir(&first).unwrap();
    std::fs::write(first.join(format!("{OF_THE_PATH}.exe")), "").unwrap();
    let name = format!("{OF_THE_PATH}.cmd");
    let program = folder.join(&name);
    let script = format!("@echo {SAID}>>\"{}\"\r\n", bench.at("ran").display());
    std::fs::write(&program, script).unwrap();
    link(&program, &bench.at("bin").join(&name));
    name
}

#[cfg(unix)]
fn put_behind_a_program_that_does_not_start(bench: &Bench, folder: &Path) -> String {
    let first = bench.at("first");
    std::fs::create_dir(&first).unwrap();
    std::fs::write(first.join(OF_THE_PATH), "").unwrap();
    put_in_the_path(bench, folder);
    OF_THE_PATH.to_string()
}

pub(super) fn before(path: &str, folder: &Path) -> String {
    let separator = if cfg!(windows) { ';' } else { ':' };
    format!("{}{separator}{path}", folder.display())
}

#[cfg(windows)]
fn put_the_ssh_of_git_first() {
    static IS_FIRST: std::sync::Once = std::sync::Once::new();
    IS_FIRST.call_once(|| {
        let programs = fixture::run(&std::env::temp_dir(), &["--exec-path"]);
        let root = Path::new(programs.trim()).ancestors().nth(3).unwrap();
        let programs = root.join("usr").join("bin");
        assert!(programs.join("ssh.exe").is_file(), "{programs:?}");
        let path = before(&std::env::var("PATH").unwrap(), &programs);
        unsafe { std::env::set_var("PATH", path) };
    });
}

pub(super) fn bench_with(folder: &str) -> (Bench, PathBuf) {
    let bench = Bench::new();
    #[cfg(windows)]
    put_the_ssh_of_git_first();
    std::fs::create_dir_all(bench.at("home/.ssh")).unwrap();
    the_user_has(&bench, "");
    the_user_connects_with(&bench, "");
    std::fs::create_dir(bench.at("pane")).unwrap();
    for folder in ["tools", folder] {
        plant_program(&bench, &bench.at(folder).join(SAID), "false");
    }
    bench.give_to_a_sandbox(&bench.at("pane"));
    let folder = bench.at(folder);
    (bench, folder)
}

pub(super) fn publish(bench: &Bench, variables: Variables) {
    #[cfg(unix)]
    crate::leads::ssh::read_ssh_settings_below(&bench.at("home"));
    let mut settings = vec![
        ("HOME", text_of(&bench.at("home"))),
        ("GIT_CONFIG_GLOBAL", text_of(&bench.at("user.config"))),
        ("PATH", path_whose_ssh_reads_the_settings_of(bench)),
    ];
    for (name, value) in variables {
        settings.retain(|(known, _)| *known != name);
        settings.push((name, value));
    }
    let settings = settings
        .into_iter()
        .map(|(name, value)| (name.to_string(), value))
        .collect();
    crate::directory_env::publish(vec![(bench.at(""), settings)]);
}

#[cfg(windows)]
fn path_whose_ssh_reads_the_settings_of(_: &Bench) -> String {
    std::env::var("PATH").unwrap()
}

#[cfg(unix)]
fn path_whose_ssh_reads_the_settings_of(bench: &Bench) -> String {
    let path = std::env::var("PATH").unwrap();
    let ssh = std::env::split_paths(&path)
        .map(|folder| folder.join("ssh"))
        .find(|ssh| ssh.is_file())
        .expect("these tests need the ssh of OpenSSH");
    let own = bench.at("home/.ssh/config");
    let script = format!(
        "#!/bin/sh\ncase \" $* \" in *' -F '*|*' -4F '*) exec '{ssh}' \"$@\";; esac\n\
         exec '{ssh}' -F '{own}' \"$@\"\n",
        ssh = ssh.display(),
        own = own.display()
    );
    let program = bench.at("account/ssh");
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(
        &program,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    format!("{}:{path}", bench.at("account").display())
}

pub(super) fn repository_that_fetches_what_it_lacks(bench: &Bench) -> PathBuf {
    let source = bench.at("source");
    fixture::committed_repo(&source, &[("a.txt", "a\n")]);
    set(&source, "uploadpack.allowFilter", "true");
    set(&source, "uploadpack.allowAnySHA1InWant", "true");
    let address = text_of(&source);
    let address = format!("file:///{}", address.trim_start_matches('/'));
    let clone = ["clone", "-q", "--no-checkout", "--filter=blob:none"];
    let clone = [&clone[..], &[&address, "partial"]].concat();
    fixture::run(&bench.at(""), &clone);
    let partial = bench.at("partial");
    set(&partial, "remote.origin.url", NOWHERE);
    partial
}

pub(super) fn read_what_is_lacking(repo: &Path) -> paneflow_process::BoundedOutput {
    let show = git(GitProfile::Probe, ["cat-file", "blob", "HEAD:a.txt"]);
    let mut show = crate::command::fetching_missing_objects(show);
    show.current_dir(repo);
    crate::command::run(show, Duration::from_secs(60), 1 << 20).unwrap()
}

fn connected_through(way: &Way, folder: &str) -> Connected {
    let (bench, folder) = bench_with(folder);
    let repo = repository_that_fetches_what_it_lacks(&bench);
    let variables = (way.outside)(&bench, &folder);
    publish(&bench, variables);
    let shown = read_what_is_lacking(&repo);
    assert!(!shown.status.success(), "{}", way.name);
    let said = String::from_utf8_lossy(&shown.stderr).into_owned();
    let pane = bench.at("pane");
    let real = crate::work_tree::Way::to(&pane).real.display().to_string();
    let said = said.replace(&real, "<pane>");
    Connected {
        ran: bench.ran(),
        said: said.replace(&pane.display().to_string(), "<pane>"),
    }
}

#[test]
fn git_reaches_no_program_a_pane_wrote_through_ssh() {
    let mut wrong = Vec::new();
    for way in &WAYS {
        let Connected { ran, said } = connected_through(way, "pane");
        if !ran.is_empty() {
            wrong.push(format!("{}: {ran:?}", way.name));
        }
        let last = said.lines().last().unwrap_or_default();
        let is_told = last.starts_with(
            "error: Paneflow does not run ssh for Git, because the sandboxed pane in <pane> can \
             write ",
        ) && last
            .ends_with(" Close that pane, then trust its folder in Settings, Worktrees");
        let was_closed_before =
            ["core.sshCommand of the user", "ssh in the PATH"].contains(&way.name);
        if !is_told && !was_closed_before {
            wrong.push(format!("{} says: {said}", way.name));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn ssh_out_of_reach_of_every_pane_connects_as_before() {
    let mut wrong = Vec::new();
    for way in &WAYS {
        let Connected { ran, said } = connected_through(way, "kept");
        let is_hidden_by_git = cfg!(windows)
            && ["ssh in the PATH", "ssh through a link of the PATH"].contains(&way.name);
        if ran.is_empty() && !is_hidden_by_git || said.contains("Paneflow") {
            wrong.push(format!("{}: {ran:?}, {said}", way.name));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_program_git_starts_instead_of_ssh_runs_while_ssh_is_led_into_a_pane() {
    let (bench, pane) = bench_with("pane");
    let repo = repository_that_fetches_what_it_lacks(&bench);
    let path = path_that_links_ssh_into(&bench, &pane);
    let program = planted(&bench.at("tools"));
    publish(&bench, vec![("PATH", path), ("GIT_SSH", program)]);
    read_what_is_lacking(&repo);
    assert_eq!(bench.ran(), [SAID]);
}

#[test]
fn a_fetch_through_the_ssh_of_the_user_keeps_its_agent_and_its_keys_beside_a_pane() {
    let (bench, kept) = bench_with("kept");
    let repo = repository_that_fetches_what_it_lacks(&bench);
    let told = text_of(&bench.at("told"));
    let source = text_of(&bench.at("source"));
    let ssh = format!(
        "#!/bin/sh\n[ \"$1\" = -G ] && exit 0\n\
         echo \"$SSH_AUTH_SOCK $SSH_SK_PROVIDER ${{SSH_ASKPASS##*/}}\" >> '{told}'\n\
         exec git-upload-pack '{source}'\n"
    );
    std::fs::write(kept.join(SAID), ssh).unwrap();
    let askpass = text_of(&kept.join("askpass"));
    publish(
        &bench,
        vec![
            ("GIT_SSH", planted(&kept)),
            ("SSH_AUTH_SOCK", "agent".to_string()),
            ("SSH_SK_PROVIDER", "internal".to_string()),
            ("SSH_ASKPASS", askpass),
        ],
    );

    let shown = read_what_is_lacking(&repo);

    assert_eq!(String::from_utf8_lossy(&shown.stdout), "a\n", "{shown:?}");
    let told = std::fs::read_to_string(bench.at("told")).unwrap();
    assert!(
        told.lines().all(|line| line == "agent internal askpass"),
        "{told}"
    );
}

pub(super) fn give_to_this_process(bench: &Bench) {
    unsafe { std::env::remove_var("NoDefaultCurrentDirectoryInExePath") };
    #[cfg(unix)]
    crate::leads::ssh::read_ssh_settings_below(&bench.at("home"));
    #[cfg(unix)]
    unsafe {
        std::env::set_var("PATH", path_whose_ssh_reads_the_settings_of(bench));
    }
    unsafe { std::env::set_var("HOME", bench.at("home")) };
    unsafe { std::env::set_var("GIT_CONFIG_GLOBAL", bench.at("user.config")) };
}

#[test]
fn a_setup_that_fetches_reaches_no_program_a_pane_wrote_through_ssh() {
    for (folder, runs) in [("pane", false), ("kept", true)] {
        let (bench, folder) = bench_with(folder);
        let settings = format!("ProxyCommand sh '{}'", planted(&folder));
        the_user_connects_with(&bench, &settings);
        publish(&bench, Vec::new());
        give_to_this_process(&bench);

        let setup = format!("git ls-remote {NOWHERE}");
        let limit = Duration::from_secs(60);
        let error = crate::worktree_plan::run_setup(&setup, &bench.at(""), limit).unwrap_err();

        assert_eq!(!bench.ran().is_empty(), runs, "{error}");
        assert_eq!(
            error.contains("Paneflow does not run ssh"),
            !runs,
            "{error}"
        );
    }
}

#[test]
fn gh_which_asks_ssh_itself_is_refused_only_where_ssh_is_led_into_a_pane() {
    for (folder, is_refused) in [("pane", true), ("kept", false)] {
        let (bench, folder) = bench_with(folder);
        let repo = bench.at("repo");
        fixture::committed_repo(&repo, &[("a.txt", "a\n")]);
        set(&repo, "remote.origin.url", NOWHERE);
        let settings = format!("Match exec \"sh '{}'\"", planted(&folder));
        the_user_connects_with(&bench, &settings);
        publish(&bench, Vec::new());
        let ask = |folder: &Path| {
            let mut gh = std::process::Command::new("gh");
            gh.current_dir(folder).env("HOME", bench.at("home"));
            crate::command::launch_where_a_pane_may_write(gh, folder).map(drop)
        };

        assert_eq!(ask(&bench.at("home")), Ok(()));
        let answer = ask(&repo);
        assert_eq!(answer.is_err(), is_refused, "{answer:?}");
        if let Err(why) = answer {
            assert!(
                why.starts_with("Paneflow does not run gh, because the "),
                "{why}"
            );
        }
    }
}

fn is_led_with(settings: impl Fn(&Bench) -> String) -> bool {
    let (bench, _) = bench_with("pane");
    the_user_connects_with(&bench, &settings(&bench));
    publish(&bench, Vec::new());
    let mut command = git(GitProfile::UserAction, ["fetch"]);
    command.current_dir(bench.at(""));
    crate::directory_env::apply(&mut command);
    let _kept = crate::command::keep_panes_out_of_the_settings_of(&mut command).unwrap();
    crate::shares::variable_of(&command, "GIT_SSH_COMMAND").is_some()
}

#[test]
fn every_setting_of_ssh_that_runs_a_program_is_looked_at() {
    for write in [
        |pane: &str| format!("Host a\n\tLocalCommand {pane}/run %h"),
        |pane: &str| format!("KnownHostsCommand={pane}/run %H"),
        |pane: &str| format!("SecurityKeyProvider {pane}/lib.so"),
        |pane: &str| format!("PKCS11Provider \"{pane}/lib.so\""),
        |pane: &str| format!("XAuthLocation {pane}/xauth"),
        |pane: &str| format!("\"ProxyCommand\" = {pane}/run"),
        |_: &str| "ProxyCommand %d/../pane/run".to_string(),
        |_: &str| "ProxyCommand ~/../pane/run".to_string(),
        |_: &str| "Include ~/../pane/%h".to_string(),
        |_: &str| "Include ../../pane/*.conf".to_string(),
        |_: &str| "Include ${HOME}/../pane/none".to_string(),
        |pane: &str| format!("Match host a !exec \"{pane}/run\""),
        |pane: &str| format!("Match exec \"cd \\\" exec \"sh {pane}/run\" # \""),
    ] {
        let is_led = is_led_with(|bench| write(&text_of(&bench.at("pane"))));
        assert!(is_led, "{}", write("<pane>"));
    }
}

#[test]
fn ordinary_settings_of_ssh_change_nothing_beside_a_pane() {
    for settings in [
        "ProxyCommand ssh -W %h:%p bastion",
        "ProxyCommand nc -X 5 -x 127.0.0.1:1080 %h %p",
        "ProxyCommand /usr/bin/nc %h %p",
        "ProxyCommand cloudflared access ssh --hostname %h",
        "ProxyCommand \"C:/Program Files/Git/usr/bin/connect.exe\" -H proxy:8080 %h %p",
        "ProxyCommand sh -c \"aws ssm start-session --target %h --parameters 'portNumber=%p'\"",
        "ProxyCommand none",
        "ProxyJump bastion",
        "Match host *.pane exec \"nc -z 127.0.0.1 1080\"",
        "Include config.d/*",
        "Include config",
        "Host pane\n  HostName pane\n  User pane\n  IdentityFile ~/.ssh/pane",
        "IdentityAgent ~/.agent/socket",
        "PKCS11Provider opensc-pkcs11.so",
        "SecurityKeyProvider internal",
        "# ProxyCommand ~/../pane/run",
    ] {
        assert!(!is_led_with(|_| settings.to_string()), "{settings}");
    }
}

fn asked_for_a_password(setting: &'static str, folder: &str, is_named_alone: bool) -> Vec<String> {
    let (bench, folder) = bench_with(folder);
    let mut program = planted(&folder);
    let mut variables = Vec::new();
    if is_named_alone {
        put_in_the_path(&bench, &folder);
        program = OF_THE_PATH.to_string();
        let path = std::env::var("PATH").unwrap();
        variables.push(("PATH", before(&path, &bench.at("bin"))));
    }
    if setting == "core.askPass" {
        the_user_has(&bench, &format!("[core]\n\taskPass = {program}\n"));
    } else {
        variables.push((setting, program));
    }
    publish(&bench, variables);
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/repository", server.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let _ = stream.write_all(
                b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"a\"\r\n\
                  Content-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    let mut ask = git(GitProfile::UserAction, ["ls-remote", &address]);
    ask.current_dir(bench.at(""));
    let asked = crate::command::run(ask, Duration::from_secs(60), 1 << 20).unwrap();
    assert!(!asked.status.success());
    bench.ran()
}

#[test]
fn a_password_is_never_asked_by_a_program_a_pane_wrote() {
    let mut wrong = Vec::new();
    for setting in ["GIT_ASKPASS", "SSH_ASKPASS", "core.askPass"] {
        for is_named_alone in [false, true] {
            let ran = ["kept", "pane"]
                .map(|folder| asked_for_a_password(setting, folder, is_named_alone));
            if ran != [vec![SAID.to_string()], Vec::new()] {
                wrong.push(format!("{setting}, {is_named_alone}: {ran:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_program_that_connects_git_is_kept_out_of_a_pane() {
    let mut wrong = Vec::new();
    for setting in ["GIT_PROXY_COMMAND", "core.gitProxy"] {
        for is_named_alone in [false, true] {
            let ran = ["kept", "pane"].map(|folder| {
                let (bench, folder) = bench_with(folder);
                put_in_the_path(&bench, &folder);
                let program = if is_named_alone {
                    OF_THE_PATH.to_string()
                } else {
                    planted(&folder)
                };
                let path = before(&std::env::var("PATH").unwrap(), &bench.at("bin"));
                let mut variables = vec![("PATH", path)];
                if setting == "core.gitProxy" {
                    the_user_has(&bench, &format!("[core]\n\tgitProxy = {program}\n"));
                } else {
                    variables.push((setting, program));
                }
                publish(&bench, variables);
                let mut ask = git(GitProfile::UserAction, ["ls-remote", "git://127.0.0.1:1/a"]);
                ask.current_dir(bench.at(""));
                crate::command::run(ask, Duration::from_secs(60), 1 << 20).unwrap();
                bench.ran()
            });
            if ran != [vec![SAID.to_string()], Vec::new()] {
                wrong.push(format!("{setting}, {is_named_alone}: {ran:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn every_program_ssh_takes_from_a_variable_is_kept_out_of_a_pane() {
    let (bench, pane) = bench_with("pane");
    let kept = bench.at("kept").join(SAID);
    for variable in [
        "SHELL",
        "SSH_PKCS11_HELPER",
        "SSH_SK_HELPER",
        "SSH_SK_PROVIDER",
    ] {
        let given = |program: PathBuf| {
            let mut command = git(GitProfile::UserAction, ["status"]);
            command.current_dir(bench.at("")).env(variable, &program);
            crate::search_path::keep_panes_out_of_the_search_of(&mut command).unwrap();
            crate::shares::variable_of(&command, variable).is_some()
        };
        assert!(given(kept.clone()), "{variable}");
        assert_eq!(given("internal".into()), variable != "SHELL", "{variable}");
        assert!(!given(pane.join(SAID)), "{variable}");
        assert!(!given(Path::new("tools").join(SAID)), "{variable}");
    }
}
