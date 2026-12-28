#![cfg(debug_assertions)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

struct Account {
    _root: tempfile::TempDir,
    user: PathBuf,
    folder: PathBuf,
}

impl Account {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let [user, folder] = ["user", "folder"].map(|name| root.path().join(name));
        std::fs::create_dir(&user).unwrap();
        std::fs::create_dir(&folder).unwrap();
        Self {
            _root: root,
            user,
            folder,
        }
    }

    fn command(&self, program: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(&self.folder)
            .env(paneflow_home::TEST_USER_HOME_ENV, &self.user)
            .env("PANEFLOW_AUTOSTART", "false")
            .env_remove("PANEFLOW_SOCKET_PATH")
            .stdin(Stdio::null());
        for key in paneflow_host::env::PANE_CONTEXT_ENV {
            command.env_remove(key);
        }
        command
    }

    fn run(&self, home: &str, args: &[&str]) -> Output {
        self.command(Path::new(crate::paneflow_executable()), args)
            .env(paneflow_home::HOME_ENV, home)
            .output()
            .unwrap()
    }

    fn assert_untouched(&self, context: &str) {
        for folder in [&self.user, &self.folder] {
            let found: Vec<_> = std::fs::read_dir(folder)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect();
            assert!(found.is_empty(), "{context}: {found:?}");
        }
    }
}

fn said(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_command_refuses_a_relative_home_and_leaves_the_default_one_alone() {
    let account = Account::new();
    for args in [
        &["ls"][..],
        &["new", "--name", "Alpha"],
        &["server", "status"],
        &["server", "logs"],
        &["host", "status"],
        &["config", "check"],
        &["integrations", "list"],
        &["integrations", "install", "codex", "--dry-run"],
        &["__internal", "dial-stdio"],
    ] {
        let refused = account.run("state/home", args);
        let context = format!("{args:?}: {}", said(&refused));
        assert_eq!(refused.status.code(), Some(2), "{context}");
        assert!(
            said(&refused)
                .starts_with("paneflow: PANEFLOW_HOME is \"state/home\", which is not a full path. Set it to the full path of a folder, such as "),
            "{context}"
        );
        assert!(refused.stdout.is_empty(), "{context}");
        account.assert_untouched(&context);
    }
}

#[test]
fn a_command_refuses_a_home_that_cannot_be_a_folder() {
    let account = Account::new();
    let file = account.user.with_file_name("notes.txt");
    std::fs::write(&file, "mine").unwrap();
    for home in [file.clone(), file.join("home")] {
        let home = home.to_str().unwrap();
        let refused = account.run(home, &["ls"]);
        assert_eq!(refused.status.code(), Some(2), "{}", said(&refused));
        assert!(said(&refused).contains(home), "{}", said(&refused));
        assert!(said(&refused).contains("is a file"), "{}", said(&refused));
        account.assert_untouched(home);
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");

    if cfg!(windows) {
        let unmade = account.user.with_file_name("a<b");
        let refused = account.run(unmade.to_str().unwrap(), &["ls"]);
        assert_eq!(refused.status.code(), Some(2), "{}", said(&refused));
        assert!(
            said(&refused).contains("no folder can be made there"),
            "{}",
            said(&refused)
        );
        account.assert_untouched("a name Windows does not allow");
    }
}

#[test]
fn asking_what_paneflow_is_or_completing_a_word_works_under_a_refused_home() {
    let account = Account::new();
    for (args, expected) in [
        (&["--version"][..], "paneflow "),
        (&["version"], "paneflow "),
        (&["--help"], "Verbs:"),
        (&["integrations", "list", "--help"], "Usage: paneflow"),
        (&["__complete", "--", "cap"], "capture"),
        (&["__complete", "--", "select", ""], ""),
    ] {
        let answered = account.run("state", args);
        assert!(answered.status.success(), "{args:?}: {}", said(&answered));
        assert!(
            String::from_utf8_lossy(&answered.stdout).contains(expected),
            "{args:?}"
        );
        account.assert_untouched(&format!("{args:?}"));
    }
}

#[test]
fn the_tmux_stand_in_of_an_agent_names_the_refused_home_and_touches_nothing() {
    let account = Account::new();
    let bin = account.user.with_file_name("bin");
    std::fs::create_dir(&bin).unwrap();
    let tmux = bin.join(format!("tmux{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(crate::paneflow_executable(), &tmux).unwrap();
    let failed = account
        .command(&tmux, &["list-panes"])
        .env(paneflow_home::HOME_ENV, "state")
        .env("PANEFLOW_TMUX_TEAM", "team")
        .env("PANEFLOW_SURFACE_ID", "1")
        .output()
        .unwrap();
    assert_eq!(failed.status.code(), Some(1), "{}", said(&failed));
    assert!(
        said(&failed).contains("PANEFLOW_HOME is \"state\", which is not a full path"),
        "{}",
        said(&failed)
    );
    account.assert_untouched("the tmux stand-in");
}

#[test]
fn a_program_of_a_pane_keeps_the_home_paneflow_gave_it_even_out_of_reach() {
    let account = Account::new();
    let file = account.user.with_file_name("notes.txt");
    std::fs::write(&file, "mine").unwrap();
    let home = file.join("home");
    let session = home.join("host").join("session-data").join("session");
    let mut command = account.command(Path::new(crate::paneflow_executable()), &["ls"]);
    let output = command
        .env(paneflow_home::HOME_ENV, &home)
        .env("PANEFLOW_SESSION_DIR", session)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", said(&output));
    assert!(
        said(&output).contains("no server is running"),
        "{}",
        said(&output)
    );
    account.assert_untouched("a home of the pane");
}

#[test]
fn an_absent_or_empty_home_still_means_the_default_one() {
    for home in [None, Some("")] {
        let account = Account::new();
        let mut command = account.command(Path::new(crate::paneflow_executable()), &["ls"]);
        match home {
            Some(home) => command.env(paneflow_home::HOME_ENV, home),
            None => command.env_remove(paneflow_home::HOME_ENV),
        };
        let output = command.output().unwrap();
        assert!(
            !said(&output).contains("PANEFLOW_HOME"),
            "{}",
            said(&output)
        );
        assert!(
            account.user.join(paneflow_home::HOME_DIR_NAME).is_dir(),
            "{home:?}: {}",
            said(&output)
        );
    }
}
