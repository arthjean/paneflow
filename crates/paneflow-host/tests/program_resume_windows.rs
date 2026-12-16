#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use paneflow_host::manifest::manifest_path;
use paneflow_host::{CreateSession, SessionHost, SessionId};
use paneflow_program_resume::{Action, Record, Report, Token};

const OUTCOME_DEADLINE: Duration = Duration::from_secs(60);
const NEOVIM_ARGV: [&str; 3] = [
    "nvim",
    "-S",
    "/home/user/.local/state/nvim/sessions/8f2c1d.vim",
];
const RESUME_WRAP_ARGV: [&str; 3] = ["resume-wrap", "ssh", "devbox"];
const LAZYGIT_CWD: &str = r"C:\Users\user\src\project";
const SPECIFICATION_TIME: u64 = 1_795_543_200;

const ACCEPT_ELEVATED: &str = r#"{"terminal": {"program_resume": {"accept_elevated": true}}}"#;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_paneflow-session-fixture"))
}

fn windows_powershell() -> String {
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    format!(r"{system_root}\System32\WindowsPowerShell\v1.0\powershell.exe")
}

struct Host {
    home: tempfile::TempDir,
    host: Arc<SessionHost>,
}

impl Host {
    fn start() -> Self {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("paneflow.json"), ACCEPT_ELEVATED).unwrap();
        let endpoint = home.path().join("host.sock");
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        Self { home, host }
    }

    fn create(&self, shell: &str, args: &[&str]) -> SessionId {
        self.host
            .create(CreateSession {
                shell: Some(shell.to_owned()),
                args: args.iter().map(|arg| (*arg).to_owned()).collect(),
                cwd: Some(std::env::temp_dir().display().to_string()),
                cols: Some(200),
                rows: Some(50),
                ..CreateSession::default()
            })
            .unwrap()
            .manifest
            .session
    }

    fn powershell(&self) -> SessionId {
        self.create(&windows_powershell(), &["-NoLogo", "-NoProfile"])
    }

    fn type_line(&self, session: &SessionId, line: &str) {
        self.host
            .input(session, None, format!("{line}\r").into_bytes())
            .unwrap();
    }

    fn run_fixture(&self, session: &SessionId, steps: &[&str]) {
        let quoted: Vec<String> = steps.iter().map(|step| format!("'{step}'")).collect();
        self.type_line(
            session,
            &format!(
                "& '{}' resume-report {}",
                fixture().display(),
                quoted.join(" ")
            ),
        );
    }

    fn screen_until(&self, session: &SessionId, marker: &str) -> String {
        let deadline = Instant::now() + OUTCOME_DEADLINE;
        loop {
            let text = self.host.text(session).unwrap().text;
            if text.contains(marker) {
                return text;
            }
            assert!(
                Instant::now() < deadline,
                "{marker} never appeared in the pane: {text}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn records_until(
        &self,
        session: &SessionId,
        mut done: impl FnMut(&[Record]) -> bool,
    ) -> Vec<Record> {
        let deadline = Instant::now() + OUTCOME_DEADLINE;
        loop {
            let records = self
                .host
                .inspect(session)
                .unwrap()
                .manifest
                .program_resume
                .records()
                .to_vec();
            if done(&records) {
                return records;
            }
            assert!(
                Instant::now() < deadline,
                "the records never reached the expected state: {records:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn token_line(&self, session: &SessionId, echo: &str) -> String {
        self.type_line(session, echo);
        let deadline = Instant::now() + OUTCOME_DEADLINE;
        loop {
            let text = self.host.text(session).unwrap().text;
            if let Some(value) = text
                .lines()
                .filter(|line| !line.contains("echo"))
                .filter_map(|line| line.trim().strip_prefix("tok["))
                .filter_map(|rest| rest.strip_suffix(']'))
                .next_back()
            {
                return value.to_owned();
            }
            assert!(Instant::now() < deadline, "no token line: {text}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.host.request_shutdown(true);
    }
}

fn argv(record: &Record) -> Vec<&str> {
    record.argv.iter().map(String::as_str).collect()
}

#[test]
fn a_powershell_pane_carries_the_four_specification_reports_through_conpty_byte_for_byte() {
    let host = Host::start();
    let session = host.powershell();
    let token = host.token_line(&session, "Write-Output \"tok[$env:OSC7577_TOKEN]\"");
    assert_eq!(token.len(), 43, "{token}");
    let manifest = std::fs::read_to_string(manifest_path(host.home.path(), &session)).unwrap();
    assert!(!manifest.contains(&token));

    host.run_fixture(
        &session,
        &[
            &format!("report:{}", NEOVIM_ARGV.join(",")),
            "await",
            &format!("report:{}", RESUME_WRAP_ARGV.join(",")),
            "await",
            &format!("cwd:{LAZYGIT_CWD}"),
            "report:lazygit",
            "await",
            "clear",
            "exit",
        ],
    );
    let records = host.records_until(&session, |records| {
        records
            .first()
            .is_some_and(|record| argv(record) == NEOVIM_ARGV)
    });
    assert_eq!(records.len(), 1);
    let owner = records[0].owner.pid;

    host.type_line(&session, "");
    let records = host.records_until(&session, |records| {
        records
            .first()
            .is_some_and(|record| argv(record) == RESUME_WRAP_ARGV)
    });
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].owner.pid, owner);

    host.type_line(&session, "");
    let records = host.records_until(&session, |records| {
        records
            .first()
            .is_some_and(|record| argv(record) == ["lazygit"])
    });
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].cwd, LAZYGIT_CWD);
    assert_eq!(records[0].owner.pid, owner);

    host.type_line(&session, "");
    host.screen_until(&session, "fixture step 8 exit");
    host.records_until(&session, <[Record]>::is_empty);
}

#[test]
fn a_report_of_4000_bytes_crosses_conpty_whole_and_is_accepted() {
    let host = Host::start();
    let session = host.powershell();
    host.run_fixture(&session, &["sized:4000", "await", "exit"]);
    let records = host.records_until(&session, |records| !records.is_empty());
    let record = &records[0];
    assert_eq!(record.argv[0], "nvim");
    assert!(record.argv[1].len() > 2_800);
    assert!(record.argv[1].bytes().all(|byte| byte == b'a'));
    assert!(record.argv[2..].iter().all(String::is_empty));
    let body = paneflow_program_resume::signed_body(
        &Report {
            pid: record.owner.pid,
            time: SPECIFICATION_TIME,
            action: Action::Argv(record.argv.clone()),
            cwd: None,
        },
        &Token::new("dummy-token-replace-me").unwrap(),
    );
    assert_eq!(
        paneflow_program_resume::OSC_NUMBER.len() + 1 + body.len(),
        4000
    );
    host.type_line(&session, "");
    host.screen_until(&session, "fixture step 2 exit");
}

#[test]
fn a_wsl_pane_gets_the_token_like_any_other_pane() {
    let host = Host::start();
    let shells = tempfile::tempdir().unwrap();
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let wsl = shells.path().join("wsl.exe");
    std::fs::copy(Path::new(&system_root).join(r"System32\cmd.exe"), &wsl).unwrap();
    let session = host.create(&wsl.display().to_string(), &["/Q", "/D"]);
    assert_eq!(
        host.token_line(&session, "echo tok[%OSC7577_TOKEN%]").len(),
        43
    );
    let cmd = host.create("cmd.exe", &["/Q", "/D"]);
    assert_eq!(host.token_line(&cmd, "echo tok[%OSC7577_TOKEN%]").len(), 43);
}

#[test]
fn a_fixture_named_opencode_exe_reports_opencode_through_conpty() {
    let host = Host::start();
    let tools = tempfile::tempdir().unwrap();
    let opencode = tools.path().join("opencode.exe");
    std::fs::copy(fixture(), &opencode).unwrap();
    let session = host.powershell();
    host.type_line(
        &session,
        &format!(
            "& '{}' resume-report 'report:opencode' 'await' 'exit'",
            opencode.display()
        ),
    );
    let records = host.records_until(&session, |records| {
        records
            .first()
            .is_some_and(|record| argv(record) == ["opencode"])
    });
    assert_eq!(records.len(), 1);
    host.type_line(&session, "");
    host.screen_until(&session, "fixture step 2 exit");
}
