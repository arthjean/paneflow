use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::json;

use crate::cli_headless::{command, configured_home};

struct Account {
    dir: tempfile::TempDir,
    home: tempfile::TempDir,
}

impl Account {
    fn beside_a_pane() -> Self {
        let account = Self {
            dir: tempfile::tempdir().unwrap(),
            home: configured_home(json!({})),
        };
        for folder in ["pane", "kept", "account/.ssh"] {
            std::fs::create_dir_all(account.at(folder)).unwrap();
        }
        paneflow_home::record_sandboxed_folder(account.home.path(), &account.at("pane")).unwrap();
        account
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn connects_with_a_program_of(&self, folder: &str) {
        let shown = |path: &Path| path.display().to_string().replace('\\', "/");
        let program = self.at(folder).join("proxy");
        let ran = shown(&self.at("ran"));
        std::fs::write(&program, format!("echo {folder} >> '{ran}'\n")).unwrap();
        let settings = format!(
            "Match exec \"sh '{}'\"\nHost *\n  ProxyCommand false\n",
            shown(&program)
        );
        std::fs::write(self.at("account/.ssh/config"), settings).unwrap();
    }

    fn says(&self, mut command: Command) -> String {
        let output = command
            .env("HOME", self.at("account"))
            .env_remove("NoDefaultCurrentDirectoryInExePath")
            .current_dir(self.dir.path())
            .output()
            .unwrap();
        assert!(!output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stderr).into_owned()
    }

    fn assert_only_a_program_of_no_pane_runs(&self, launch: impl Fn() -> Command) {
        for folder in ["pane", "kept"] {
            self.connects_with_a_program_of(folder);
            let said = self.says(launch());
            let ran = std::fs::read_to_string(self.at("ran")).unwrap_or_default();
            assert_eq!(ran.contains(folder), folder == "kept", "{said}");
            let pane = self
                .at("pane")
                .canonicalize()
                .unwrap()
                .display()
                .to_string();
            let pane = pane.trim_start_matches(r"\\?\");
            let refusal = format!(
                "Paneflow does not run ssh, because the sandboxed pane in {pane} can write"
            );
            assert_eq!(said.contains(&refusal), folder == "pane", "{said}");
            let way_out = "Close that pane, then trust its folder in Settings, Worktrees";
            assert_eq!(said.contains(way_out), folder == "pane", "{said}");
        }
    }
}

#[cfg(windows)]
fn path_with_the_ssh_of_git_first(from: &Path) -> std::ffi::OsString {
    let told = paneflow_git::fixture::run(from, &["--exec-path"]);
    let root = Path::new(told.trim()).ancestors().nth(3).unwrap();
    let programs = root.join("usr").join("bin");
    assert!(programs.join("ssh.exe").is_file(), "{told}");
    let path = std::env::var_os("PATH").unwrap();
    std::env::join_paths(std::iter::once(programs).chain(std::env::split_paths(&path))).unwrap()
}

#[cfg(windows)]
#[test]
fn a_remote_server_is_reached_through_no_program_a_pane_wrote() {
    let account = Account::beside_a_pane();
    account.assert_only_a_program_of_no_pane_runs(|| {
        let args = [
            "--no-prompt",
            "-S",
            "ssh://none.invalid",
            "api",
            "call",
            "server.version",
        ];
        let mut ask = command(account.home.path(), &args);
        ask.env("PATH", path_with_the_ssh_of_git_first(account.dir.path()));
        ask
    });
}

#[cfg(unix)]
#[test]
fn a_terminal_entry_is_installed_on_a_host_through_no_program_a_pane_wrote() {
    let account = Account::beside_a_pane();
    account.assert_only_a_program_of_no_pane_runs(|| {
        command(
            account.home.path(),
            &["terminfo", "host", "install", "none.invalid"],
        )
    });
}
