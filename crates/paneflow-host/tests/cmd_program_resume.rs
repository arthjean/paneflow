#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(windows)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use paneflow_host::host::{AttemptOutcome, ResumeRefusal, ResumeRequest};
use paneflow_host::manifest::{manifest_path, now_ms, read_manifest, write_manifest};
use paneflow_host::{ClientHello, CreateSession, HostClient, SessionId, SessionSummary};
use paneflow_program_resume::rules::{Fact, OwnerFacts, ParentKind};
use paneflow_program_resume::{
    Action, Admission, AttemptId, CwdSource, Outcome, ProcessStamp, RecordCwd, RecordId, Report,
};

use crate::resumed::accepted_resume;

const OUTCOME_DEADLINE: Duration = Duration::from_secs(60);
const FIXTURE_NAME: &str = "paneflow-session-fixture";
const TRUSTED_WORDS: [&str; 6] = [
    FIXTURE_NAME,
    "argv-dump",
    "$(reboot)",
    "a;b&c",
    "naïve",
    "*",
];
const KEPT_VARIABLE: &str = "FIXTURE_CONFIG_DIR";
const KEPT_VALUE: &str = "C:\\config of naïve & co=1";
const SPACED_FILE: &str = "two words.txt";

fn trusting_rules(work: &Path) -> String {
    let mut command: Vec<serde_json::Value> =
        TRUSTED_WORDS.iter().map(|word| (*word).into()).collect();
    command.push(serde_json::json!({"match": "under", "dir": work.display().to_string()}));
    serde_json::json!({
        "terminal": {
            "program_resume": {
                "accept_elevated": true,
                "rules": {
                    "argv-dump": { "command": command, "env": {KEPT_VARIABLE: "keep", "ABSENT": "keep"} },
                    "again": { "command": [FIXTURE_NAME, "argv-dump", "again"] },
                    "itself": { "command": [FIXTURE_NAME, "resume-report", "report-itself"] },
                    "missing": { "command": ["paneflow-missing-program", "x"] }
                }
            }
        }
    })
    .to_string()
}

fn built(stem: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_paneflow-server"))
        .parent()
        .unwrap()
        .join(format!("{stem}.exe"));
    assert!(
        path.is_file(),
        "{} is missing: build the workspace binaries first (cargo build --workspace, or run the suite with --workspace)",
        path.display()
    );
    path
}

fn wait_for<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + OUTCOME_DEADLINE;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(50));
    }
}

struct Bench {
    _root: tempfile::TempDir,
    home: PathBuf,
    tools: PathBuf,
    work: PathBuf,
    host: Option<std::process::Child>,
}

struct Lost {
    user: Fact<String>,
    cwd: PathBuf,
    unsettled: bool,
}

fn save_layout(home: &std::path::Path, layout: &serde_json::Value) {
    let database = paneflow_home::state_database_path_in(home);
    for file in [database.with_extension("db-wal"), database] {
        match std::fs::remove_file(&file) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("{}: {error}", file.display()),
        }
    }
    std::fs::write(paneflow_home::session_path_in(home), layout.to_string()).unwrap();
}

impl Bench {
    fn new() -> Self {
        Self::under("home")
    }

    fn under(home_name: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join(home_name);
        let helpers = home
            .join("cache")
            .join("bin")
            .join(paneflow_host::helpers::HELPER_VERSION);
        std::fs::create_dir_all(&helpers).unwrap();
        for stem in ["paneflow-resume", "paneflow-ai-hook"] {
            std::fs::copy(built(stem), helpers.join(format!("{stem}.exe"))).unwrap();
        }
        let tools = root.path().join("tools");
        let work = root.path().join("work");
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(home.join("paneflow.json"), trusting_rules(&work)).unwrap();
        std::fs::copy(
            env!("CARGO_BIN_EXE_paneflow-session-fixture"),
            tools.join(format!("{FIXTURE_NAME}.exe")),
        )
        .unwrap();
        let mut bench = Self {
            _root: root,
            home,
            tools,
            work,
            host: None,
        };
        bench.start_host();
        bench
    }

    fn host_log_path(&self) -> PathBuf {
        self.home.join("host-test.log")
    }

    fn host_log(&self) -> String {
        std::fs::read_to_string(self.host_log_path()).unwrap_or_default()
    }

    fn start_host(&mut self) {
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.host_log_path())
            .unwrap();
        let process = std::process::Command::new(env!("CARGO_BIN_EXE_paneflow-server"))
            .arg("--home")
            .arg(&self.home)
            .arg("serve")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();
        self.host = Some(process);
    }

    fn kill_host(&mut self) {
        let mut process = self.host.take().unwrap();
        process.kill().unwrap();
        process.wait().unwrap();
    }

    fn restore(&mut self, session: &SessionId) {
        let layout = serde_json::json!({
            "version": 3, "active_workspace": 0,
            "workspaces": [{"title": "restore", "cwd": self.work, "tabs": [
                {"layout": {"type": "pane", "surfaces": [{"surface_type": "terminal", "session": session}]}}
            ]}]
        });
        save_layout(&self.home, &layout);
        let process = std::process::Command::new(env!("CARGO_BIN_EXE_paneflow-server"))
            .arg("--home")
            .arg(&self.home)
            .args(["serve", "--restore"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        self.host = Some(process);
        self.summary_until(session, "the restored cmd pane going live", |summary| {
            summary.live
        });
    }

    fn type_line(&self, session: &SessionId, line: &str) {
        let generation = self.summary(session).manifest.generation;
        self.client()
            .input(session, generation, format!("{line}\r").as_bytes())
            .unwrap();
    }

    fn client(&self) -> HostClient {
        let endpoint = paneflow_host::endpoint::host_endpoint_path(&self.home);
        let hello = ClientHello::local("cmd-program-resume-test");
        wait_for("the host answering", || {
            HostClient::connect(&endpoint, &hello).ok()
        })
    }

    fn trusted_argv(&self) -> Vec<String> {
        TRUSTED_WORDS
            .iter()
            .map(|word| (*word).to_owned())
            .chain([self.work.join(SPACED_FILE).display().to_string()])
            .collect()
    }

    fn search_path(&self) -> String {
        format!("{};{}", self.tools.display(), Self::system_path())
    }

    fn system_path() -> String {
        let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        format!("{system_root}\\System32;{system_root}")
    }

    fn create_cmd(&self) -> SessionId {
        self.create_cmd_with_path(&self.search_path())
    }

    fn create_cmd_with_path(&self, path: &str) -> SessionId {
        let env = BTreeMap::from([("PATH".to_owned(), path.to_owned())]);
        let session = self
            .client()
            .create(&CreateSession {
                shell: Some("cmd.exe".to_owned()),
                env,
                cwd: Some(self.work.display().to_string()),
                cols: Some(200),
                rows: Some(50),
                ..CreateSession::default()
            })
            .unwrap()
            .manifest
            .session;
        self.summary_until(&session, "the cmd pane going live", |summary| summary.live);
        session
    }

    fn create_powershell(&self, shell: &Path) -> SessionId {
        let session = self
            .client()
            .create(&CreateSession {
                shell: Some(shell.display().to_string()),
                args: vec!["-NoLogo".into(), "-NoProfile".into()],
                env: BTreeMap::from([("PATH".to_owned(), self.search_path())]),
                cwd: Some(self.work.display().to_string()),
                cols: Some(200),
                rows: Some(50),
                ..CreateSession::default()
            })
            .unwrap()
            .manifest
            .session;
        self.summary_until(&session, "the PowerShell pane going live", |summary| {
            summary.live
        });
        session
    }

    fn summary(&self, session: &SessionId) -> SessionSummary {
        self.client().inspect(session).unwrap()
    }

    fn summary_until(
        &self,
        session: &SessionId,
        what: &str,
        mut done: impl FnMut(&SessionSummary) -> bool,
    ) -> SessionSummary {
        wait_for(what, || {
            let summary = self.summary(session);
            done(&summary).then_some(summary)
        })
    }

    fn lose_with_record<S: AsRef<str>>(&mut self, session: &SessionId, argv: &[S]) -> RecordId {
        let user = paneflow_host::owner_facts::user(std::process::id());
        let cwd = self.work.clone();
        self.lose_with_record_of(
            session,
            argv,
            Lost {
                user,
                cwd,
                unsettled: false,
            },
        )
    }

    fn lose_with_record_of<S: AsRef<str>>(
        &mut self,
        session: &SessionId,
        argv: &[S],
        lost: Lost,
    ) -> RecordId {
        let Lost {
            user,
            cwd,
            unsettled,
        } = lost;
        self.kill_host();
        let path = manifest_path(&self.home, session);
        let mut manifest = read_manifest(&path).unwrap();
        let report = Report {
            pid: 4_000_000,
            time: now_ms() / 1000,
            action: Action::Argv(
                argv.iter()
                    .map(|element| element.as_ref().to_owned())
                    .collect(),
            ),
            cwd: Some(cwd.display().to_string()),
        };
        let admission = Admission {
            started_at: 1,
            ancestors: Vec::new(),
            first_process: false,
            fallback_cwd: RecordCwd {
                path: cwd.display().to_string(),
                source: CwdSource::Spawn,
            },
            facts: OwnerFacts {
                executable: Fact::Known(
                    self.tools
                        .join(format!("{}.exe", argv[0].as_ref()))
                        .display()
                        .to_string(),
                ),
                argv: Fact::Known(
                    argv.iter()
                        .map(|element| element.as_ref().to_owned())
                        .collect(),
                ),
                path: Fact::Known(Some(self.search_path())),
                pathext: None,
                cwd: Fact::Known(cwd.display().to_string()),
                parents: Fact::Known(vec![ParentKind::Shell]),
                parent_programs: Vec::new(),
                variables: BTreeMap::from([(KEPT_VARIABLE.to_owned(), KEPT_VALUE.to_owned())]),
            },
            user,
        };
        assert!(manifest.program_resume.apply(
            Outcome::Accepted(report),
            |_| Some(admission),
            paneflow_peer::process_start_time,
            now_ms()
        ));
        let record = manifest.program_resume.records()[0].id;
        if unsettled {
            manifest
                .program_resume
                .begin_attempt(record, AttemptId::from_bytes([7; 16]))
                .unwrap();
        }
        write_manifest(&self.home, &manifest).unwrap();
        self.start_host();
        self.summary_until(session, "the host noticing the lost pane", |summary| {
            !summary.live && !summary.pending_launch
        });
        record
    }

    fn data_dir(&self, session: &SessionId) -> PathBuf {
        paneflow_home::host_session_data_dir_in(&self.home, session.as_str())
    }

    fn cmd_scripts(&self, session: &SessionId) -> Vec<PathBuf> {
        std::fs::read_dir(self.data_dir(session))
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| {
                        path.file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(paneflow_host::resume_launch::is_cmd_script_file)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn dump(&self) -> (Vec<String>, u32) {
        let dump = wait_for("the resumed program's argv dump", || {
            std::fs::read(self.work.join("argv.pid")).ok()?;
            std::fs::read(self.work.join("argv.dump")).ok()
        });
        let pid = std::fs::read_to_string(self.work.join("argv.pid"))
            .unwrap()
            .parse()
            .unwrap();
        let mut elements: Vec<String> = dump
            .split(|byte| *byte == 0)
            .map(|element| String::from_utf8(element.to_vec()).unwrap())
            .collect();
        assert_eq!(
            elements.pop().as_deref(),
            Some(""),
            "the dump ends with a NUL"
        );
        (elements, pid)
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        if let Some(mut process) = self.host.take() {
            let endpoint = paneflow_host::endpoint::host_endpoint_path(&self.home);
            let hello = ClientHello::local("cmd-program-resume-test");
            if let Ok(mut host) = HostClient::connect(&endpoint, &hello) {
                let _ = host.call("host.shutdown", serde_json::json!({"force": true}));
            }
            let _ = process.kill();
            let _ = process.wait();
        }
    }
}

fn parent_of(pid: u32) -> u32 {
    paneflow_host::process::windows_process_entries_named()
        .unwrap()
        .into_iter()
        .find(|entry| entry.pid == pid)
        .map(|entry| entry.parent_pid)
        .unwrap_or_else(|| panic!("process {pid} is not running"))
}

fn assert_exact_dump<S: AsRef<str>>(dump: &[String], expected: &[S]) {
    let program = Path::new(&dump[0]);
    assert!(program.is_absolute(), "{dump:?}");
    assert_eq!(
        program.file_stem().and_then(|stem| stem.to_str()),
        Some(FIXTURE_NAME)
    );
    let expected: Vec<&str> = expected[1..].iter().map(AsRef::as_ref).collect();
    assert_eq!(&dump[1..], expected.as_slice());
}

fn assert_cmd_ran_the_attempt_script(
    bench: &Bench,
    session: &SessionId,
    program: u32,
    attempt: &str,
) {
    let launcher = parent_of(program);
    let cmd = parent_of(launcher);
    let cmd_argv = paneflow_host::process::process_argv(cmd).unwrap();
    assert!(
        Path::new(&cmd_argv[0])
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("cmd.exe")),
        "{cmd_argv:?}"
    );
    let script = bench
        .data_dir(session)
        .join(format!("resume-{attempt}.cmd"));
    assert_eq!(
        cmd_argv[1..],
        ["/k".to_owned(), script.display().to_string()]
    );
    assert!(!cmd_argv.iter().any(|arg| arg.eq_ignore_ascii_case("/d")));
}

#[test]
fn failed_restore_keeps_the_trusted_record_for_a_repaired_retry() {
    let mut bench = Bench::new();
    let first = bench.create_cmd();
    let second = bench.create_cmd();
    let record = bench.lose_with_record(&first, &bench.trusted_argv());
    bench.kill_host();
    let own_shell = bench.home.join("cmd.exe");
    std::fs::write(&own_shell, "not a program").unwrap();
    let layout = serde_json::json!({
        "version":3, "active_workspace":0,
        "workspaces":[{"title":"restore","cwd":bench.work,"tabs":[
            {"layout":{"type":"pane","surfaces":[
                {"surface_type":"terminal","session":first,"shell":own_shell}]}},
            {"layout":{"type":"pane","surfaces":[{"surface_type":"terminal","session":second}]}}
        ]}]
    });
    save_layout(&bench.home, &layout);
    let path = manifest_path(&bench.home, &first);
    paneflow_host::cold_text::write(&bench.home, &first, "prior output").unwrap();
    let mut restore = std::process::Command::new(env!("CARGO_BIN_EXE_paneflow-server"));
    restore
        .arg("--home")
        .arg(&bench.home)
        .args(["serve", "--restore"])
        .stdin(std::process::Stdio::null());
    bench.host = Some(restore.spawn().unwrap());
    bench.summary_until(&second, "the healthy pane going live", |summary| {
        summary.live
    });
    let given_up = bench.summary_until(&first, "the broken pane being given up", |summary| {
        !summary.live && !summary.pending_launch
    });
    assert!(
        given_up
            .manifest
            .program_resume
            .get(record)
            .unwrap()
            .settled()
    );
    assert!(bench.summary(&second).live);
    bench.kill_host();
    let kept = read_manifest(&path).unwrap();
    assert!(kept.program_resume.get(record).unwrap().settled());
    assert_eq!(
        paneflow_host::cold_text::read(&bench.home, &first).as_deref(),
        Some("prior output")
    );
    assert!(!bench.work.join("argv.pid").exists());
    std::fs::copy(std::env::var("ComSpec").unwrap(), &own_shell).unwrap();
    bench.host = Some(restore.spawn().unwrap());
    for session in [&first, &second] {
        bench.summary_until(session, "the repaired pane going live", |summary| {
            summary.live
        });
    }
    let (dump, _) = bench.dump();
    assert_exact_dump(&dump, &bench.trusted_argv());
}

#[test]
fn a_lost_cmd_pane_resumes_its_record_through_a_script_with_its_exact_argv() {
    let mut bench = Bench::new();
    let session = bench.create_cmd();
    let record = bench.lose_with_record(&session, &bench.trusted_argv());
    let lost = bench.summary(&session);
    let candidate = lost
        .resume_candidate
        .expect("a lost cmd pane offers its record");
    assert_eq!(candidate.record, record);
    assert_eq!(candidate.blocked, None);
    assert!(candidate.settled);

    let restarted = bench
        .client()
        .restart_resuming(
            &session,
            None,
            &ResumeRequest {
                record: Some(record),
            },
        )
        .unwrap();
    let attempt = accepted_resume(&restarted);
    assert!(restarted.manifest.launch.args.is_empty());
    let attempt = attempt.attempt.unwrap().to_string();

    let (dump, pid) = bench.dump();
    assert_exact_dump(&dump, &bench.trusted_argv());
    assert_eq!(
        std::fs::read_to_string(bench.work.join("kept.txt")).unwrap(),
        KEPT_VALUE,
        "the variable the rule keeps comes back"
    );
    assert_cmd_ran_the_attempt_script(&bench, &session, pid, &attempt);
    let summary = bench.summary_until(
        &session,
        "the record moving to the resumed program",
        |summary| {
            summary
                .manifest
                .program_resume
                .records()
                .first()
                .is_some_and(|record| record.owner.pid == pid)
        },
    );
    assert_eq!(
        summary.resume_attempt.unwrap().outcome,
        AttemptOutcome::Started
    );
    wait_for("the started attempt's script leaving the session", || {
        bench.cmd_scripts(&session).is_empty().then_some(())
    });
}

#[test]
fn an_agent_comes_back_when_the_default_shell_was_one_that_cannot_resume_it() {
    for former_shell in ["nu.exe", "sh.exe"] {
        let mut bench = Bench::new();
        let session = bench.create_cmd();
        bench.lose_with_record(&session, &bench.trusted_argv());
        bench.kill_host();
        let path = manifest_path(&bench.home, &session);
        let mut manifest = read_manifest(&path).unwrap();
        former_shell.clone_into(&mut manifest.launch.shell);
        write_manifest(&bench.home, &manifest).unwrap();
        let config = paneflow_home::config_path_in(&bench.home);
        let mut settings: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
        settings["default_shell"] = "cmd.exe".into();
        std::fs::write(&config, settings.to_string()).unwrap();

        bench.restore(&session);

        let (dump, _) = bench.dump();
        assert_exact_dump(&dump, &bench.trusted_argv());
    }
}

#[test]
fn a_cmd_pane_under_a_home_with_a_space_and_an_accent_resumes_its_record() {
    let mut bench = Bench::under("Jérôme Dupré");
    let session = bench.create_cmd();
    let record = bench.lose_with_record(&session, &bench.trusted_argv());
    let restarted = bench
        .client()
        .restart_resuming(
            &session,
            None,
            &ResumeRequest {
                record: Some(record),
            },
        )
        .unwrap();
    let attempt = restarted
        .resume_attempt
        .expect("the restart names its attempt")
        .attempt
        .unwrap()
        .to_string();
    let (dump, pid) = bench.dump();
    assert_exact_dump(&dump, &bench.trusted_argv());
    assert_cmd_ran_the_attempt_script(&bench, &session, pid, &attempt);
}

#[test]
fn a_trusted_record_starts_from_its_program_path_when_the_launchers_own_path_lacks_it() {
    let mut bench = Bench::new();
    let pane_path = Bench::system_path();
    assert!(!pane_path.contains(&bench.tools.display().to_string()));
    let session = bench.create_cmd_with_path(&pane_path);
    let record = bench.lose_with_record(&session, &bench.trusted_argv());
    let restarted = bench
        .client()
        .restart_resuming(
            &session,
            None,
            &ResumeRequest {
                record: Some(record),
            },
        )
        .unwrap();
    assert_eq!(
        restarted.manifest.launch.env.get("PATH"),
        Some(&pane_path),
        "the restarted pane, and the launcher it starts, search only the system folders"
    );
    let attempt = restarted
        .resume_attempt
        .expect("the restart names its attempt")
        .attempt
        .unwrap()
        .to_string();
    let (dump, pid) = bench.dump();
    assert_exact_dump(&dump, &bench.trusted_argv());
    assert!(
        Path::new(&dump[0]).starts_with(&bench.tools),
        "the program ran from the recorded PATH: {dump:?}"
    );
    assert_cmd_ran_the_attempt_script(&bench, &session, pid, &attempt);
}

#[test]
fn a_cmd_attempt_that_fails_leaves_no_script_and_a_plain_cmd_pane() {
    let mut bench = Bench::new();
    let session = bench.create_cmd();
    let record = bench.lose_with_record(&session, &["paneflow-missing-program", "x"]);
    let restarted = bench
        .client()
        .restart_resuming(
            &session,
            None,
            &ResumeRequest {
                record: Some(record),
            },
        )
        .unwrap();
    let attempt = restarted.resume_attempt.unwrap();
    assert_eq!(attempt.outcome, AttemptOutcome::Refused);
    assert_eq!(attempt.reason.as_deref(), Some("program_not_found"));
    let summary = bench.summary_until(&session, "the plain cmd pane going live", |summary| {
        summary.live
    });
    assert!(summary.manifest.launch.args.is_empty());
    assert!(bench.cmd_scripts(&session).is_empty());
}

#[test]
fn a_cmd_pane_whose_script_path_cmd_would_interpret_gets_no_delivery() {
    let mut bench = Bench::under("a&b");
    let session = bench.create_cmd();
    let record = bench.lose_with_record(&session, &bench.trusted_argv());
    let candidate = bench.summary(&session).resume_candidate.unwrap();
    assert_eq!(candidate.record, record);
    assert_eq!(candidate.blocked, Some(ResumeRefusal::ShellUnsupported));
    let restarted = bench
        .client()
        .restart_resuming(
            &session,
            None,
            &ResumeRequest {
                record: Some(record),
            },
        )
        .unwrap();
    let attempt = restarted.resume_attempt.unwrap();
    assert_eq!(attempt.outcome, AttemptOutcome::Refused);
    assert_eq!(attempt.reason.as_deref(), Some("shell_unsupported"));
    assert!(bench.cmd_scripts(&session).is_empty());
    assert!(!bench.work.join("argv.dump").exists());
}

#[test]
fn resume_records_shows_each_verdict_with_its_rule_and_command() {
    let mut bench = Bench::new();
    let trusted = bench.create_cmd();
    let argv = bench.trusted_argv();
    let trusted_record = bench.lose_with_record(&trusted, &argv);
    let missing = bench.create_cmd();
    let missing_record = bench.lose_with_record(&missing, &["paneflow-missing-program", "x"]);

    let listed = bench
        .client()
        .call("session.resume_records", serde_json::json!({}))
        .unwrap();
    let records = listed["records"].as_array().unwrap();
    assert_eq!(records.len(), 2, "{listed}");
    let of = |session: &SessionId| {
        records
            .iter()
            .find(|record| record["session"] == session.as_str())
            .unwrap()
    };
    let fixture = bench
        .tools
        .join(format!("{FIXTURE_NAME}.exe"))
        .display()
        .to_string();
    let shown = of(&trusted);
    for field in [
        "owner",
        "program",
        "program_path",
        "cwd",
        "reported_at",
        "chosen",
        "trusted",
        "rule",
        "command",
        "untrusted_reason",
        "source",
    ] {
        assert!(shown.get(field).is_some(), "{field} is missing: {shown}");
    }
    assert_eq!(shown["record"], serde_json::json!(trusted_record));
    assert_eq!(
        shown["owner"],
        serde_json::json!({"pid": 4_000_000, "name": format!("{FIXTURE_NAME}.exe")})
    );
    assert_eq!(
        shown["env"],
        serde_json::json!([format!("{KEPT_VARIABLE}={KEPT_VALUE}")])
    );
    assert_eq!(shown["program"], FIXTURE_NAME);
    assert!(
        shown["program_path"]
            .as_str()
            .unwrap()
            .eq_ignore_ascii_case(&fixture),
        "{shown}"
    );
    assert_eq!(shown["cwd"], bench.work.display().to_string());
    assert_eq!(shown["chosen"], true);
    assert_eq!(shown["trusted"], true);
    assert_eq!(shown["rule"], "argv-dump");
    assert_eq!(shown["command"], serde_json::json!(argv));
    assert!(shown.get("reported_command").is_none(), "{shown}");
    assert_eq!(shown["untrusted_reason"], serde_json::Value::Null);
    assert_eq!(shown["source"], "report");

    let refused = of(&missing);
    assert_eq!(refused["record"], serde_json::json!(missing_record));
    assert_eq!(refused["trusted"], false);
    assert_eq!(refused["rule"], "missing");
    assert_eq!(
        refused["command"],
        serde_json::json!(["paneflow-missing-program"]),
        "an untrusted record a rule names shows only its program name"
    );
    assert_eq!(
        refused["reported_command"],
        serde_json::json!(["paneflow-missing-program", "x"])
    );
    assert_eq!(refused["untrusted_reason"], "program_not_found");
    assert!(refused.get("env").is_none(), "{refused}");
    assert_eq!(refused["program_path"], serde_json::Value::Null);

    let only = bench
        .client()
        .call(
            "session.resume_records",
            serde_json::json!({"session": missing.as_str()}),
        )
        .unwrap();
    assert_eq!(only["records"].as_array().unwrap().len(), 1);
}

fn session_log_lines(log: &str, session: &SessionId) -> Vec<String> {
    log.lines()
        .filter(|line| line.contains(session.as_str()))
        .map(str::to_owned)
        .collect()
}

fn restart_with_record(bench: &Bench, session: &SessionId, record: RecordId) -> SessionSummary {
    bench
        .client()
        .restart_resuming(
            session,
            None,
            &ResumeRequest {
                record: Some(record),
            },
        )
        .unwrap()
}

#[test]
fn a_restore_logs_the_program_and_its_rule_never_the_command() {
    let mut bench = Bench::new();
    let trusted = bench.create_cmd();
    let argv = bench.trusted_argv();
    let trusted_record = bench.lose_with_record(&trusted, &argv);
    restart_with_record(&bench, &trusted, trusted_record);
    bench.dump();
    let missing = bench.create_cmd();
    let missing_record = bench.lose_with_record(&missing, &["paneflow-missing-program", "x"]);
    restart_with_record(&bench, &missing, missing_record);
    let log = wait_for("the host logging both restores", || {
        let log = bench.host_log();
        (log.contains("comes back as a shell") && log.contains(" resuming ")).then_some(log)
    });
    let resumed = session_log_lines(&log, &trusted);
    assert!(
        resumed
            .iter()
            .any(|line| line.ends_with(&format!("resuming {FIXTURE_NAME} under rule argv-dump"))),
        "{resumed:?}"
    );
    let refused = session_log_lines(&log, &missing);
    assert!(
        refused.iter().any(|line| line
            .ends_with("paneflow-missing-program comes back as a shell: program_not_found")),
        "{refused:?}"
    );
    for line in resumed.iter().chain(&refused) {
        for word in ["$(reboot)", "a;b&c", "naïve", SPACED_FILE, "program x"] {
            assert!(!line.contains(word), "{word} reached the log: {line}");
        }
    }
}

#[test]
fn a_record_of_another_user_comes_back_as_a_plain_shell_and_logs_user_differs() {
    let mut bench = Bench::new();
    let session = bench.create_cmd();
    let argv = bench.trusted_argv();
    let record = bench.lose_with_record_of(
        &session,
        &argv,
        Lost {
            user: Fact::Known("S-1-5-21-0-0-0-4242".to_owned()),
            cwd: bench.work.clone(),
            unsettled: false,
        },
    );
    let restarted = restart_with_record(&bench, &session, record);
    let attempt = restarted.resume_attempt.unwrap();
    assert_eq!(attempt.outcome, AttemptOutcome::Refused);
    assert_eq!(attempt.reason.as_deref(), Some("user_differs"));
    let summary = bench.summary_until(&session, "the plain cmd pane going live", |summary| {
        summary.live
    });
    assert!(summary.manifest.launch.args.is_empty());
    assert!(bench.cmd_scripts(&session).is_empty());
    let log = wait_for("the host logging the refusal", || {
        let log = bench.host_log();
        log.contains("user_differs").then_some(log)
    });
    assert!(
        session_log_lines(&log, &session)
            .iter()
            .any(|line| line.ends_with(&format!(
                "{FIXTURE_NAME} comes back as a shell: user_differs"
            ))),
        "{log}"
    );
}

fn assert_plain_shell_logging(bench: &Bench, session: &SessionId, reason: &str) -> SessionSummary {
    let summary = bench.summary_until(session, "the plain cmd pane going live", |summary| {
        summary.live
    });
    assert!(summary.manifest.launch.args.is_empty());
    assert!(bench.cmd_scripts(session).is_empty());
    let log = wait_for("the host logging the refusal", || {
        let log = bench.host_log();
        log.contains(reason).then_some(log)
    });
    assert!(
        session_log_lines(&log, session)
            .iter()
            .any(|line| line.ends_with(&format!("comes back as a shell: {reason}"))),
        "{log}"
    );
    summary
}

#[test]
fn a_record_whose_attempt_never_settled_is_dropped_and_logs_already_tried() {
    let mut bench = Bench::new();
    let session = bench.create_cmd();
    let argv = bench.trusted_argv();
    let user = paneflow_host::owner_facts::user(std::process::id());
    let record = bench.lose_with_record_of(
        &session,
        &argv,
        Lost {
            user,
            cwd: bench.work.clone(),
            unsettled: true,
        },
    );
    let restarted = restart_with_record(&bench, &session, record);
    assert_eq!(
        restarted.resume_attempt.unwrap().reason.as_deref(),
        Some("already_tried")
    );
    let summary = assert_plain_shell_logging(&bench, &session, "already_tried");
    assert!(summary.manifest.program_resume.records().is_empty());
}

#[test]
fn a_record_whose_directory_is_gone_comes_back_in_the_spawn_directory_and_logs_dir_gone() {
    let mut bench = Bench::new();
    let session = bench.create_cmd();
    let argv = bench.trusted_argv();
    let gone = bench.work.join("gone");
    std::fs::create_dir_all(&gone).unwrap();
    let user = paneflow_host::owner_facts::user(std::process::id());
    let record = bench.lose_with_record_of(
        &session,
        &argv,
        Lost {
            user,
            cwd: gone.clone(),
            unsettled: false,
        },
    );
    std::fs::remove_dir(&gone).unwrap();
    let restarted = restart_with_record(&bench, &session, record);
    assert_eq!(
        restarted.resume_attempt.unwrap().reason.as_deref(),
        Some("dir_gone")
    );
    assert_plain_shell_logging(&bench, &session, "dir_gone");
    assert!(!gone.exists());
}

#[test]
fn a_child_that_reports_before_the_start_notice_is_the_program_the_next_server_resumes() {
    let mut bench = Bench::new();
    let session = bench.create_cmd();
    let record = bench.lose_with_record(&session, &bench.trusted_argv());
    bench
        .client()
        .restart_resuming(&session, None, &ResumeRequest::default())
        .unwrap();
    bench.summary_until(&session, "the plain cmd pane going live", |summary| {
        summary.live
    });
    let prepared = bench
        .client()
        .prepare_resume(
            &session,
            &ResumeRequest {
                record: Some(record),
            },
        )
        .unwrap();
    bench.type_line(
        &session,
        &format!(
            "start \"\" /b cmd /d /c {FIXTURE_NAME} resume-report \"cwd:{}\" \"report:{FIXTURE_NAME},argv-dump,again\" wait:600000",
            bench.work.display()
        ),
    );
    let reported = bench.summary_until(&session, "the child's report", |summary| {
        summary
            .manifest
            .program_resume
            .records()
            .iter()
            .any(|record| record.argv.last().is_some_and(|word| word == "again"))
    });
    assert_eq!(
        reported.resume_attempt.unwrap().outcome,
        AttemptOutcome::Prepared
    );
    let child = reported
        .manifest
        .program_resume
        .records()
        .last()
        .unwrap()
        .owner;
    let endpoint = paneflow_host::endpoint::host_endpoint_path(&bench.home);
    bench.type_line(
        &session,
        &format!(
            r#"start "" /b {FIXTURE_NAME} call host "{}" control session.resume_attempt "{{\"attempt\":\"{}\",\"outcome\":\"started\",\"pid\":{}}}""#,
            endpoint.display(),
            prepared.attempt,
            parent_of(child.pid)
        ),
    );
    bench.summary_until(&session, "the start notice", |summary| {
        summary
            .resume_attempt
            .as_ref()
            .is_some_and(|attempt| attempt.outcome != AttemptOutcome::Prepared)
    });
    wait_for("the start notice reaching the disk", || {
        let saved = read_manifest(&manifest_path(&bench.home, &session)).ok()?;
        saved
            .program_resume
            .records()
            .iter()
            .all(|record| record.settled())
            .then_some(())
    });
    bench.kill_host();
    wait_for("the child ending with its pane", || {
        (paneflow_peer::process_start_time(child.pid) != Some(child.started_at)).then_some(())
    });
    let saved = read_manifest(&manifest_path(&bench.home, &session)).unwrap();
    let saved: Vec<_> = saved
        .program_resume
        .records()
        .iter()
        .map(|record| (record.owner, record.settled()))
        .collect();
    assert_eq!(saved, [(child, true)]);

    bench.restore(&session);
    let (dump, _) = bench.dump();
    assert_exact_dump(&dump, &[FIXTURE_NAME, "argv-dump", "again"]);
}

fn store_powershell() -> Option<PathBuf> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    Some(local.join(r"Microsoft\WindowsApps\Microsoft.PowerShell_8wekyb3d8bbwe\pwsh.exe"))
        .filter(|alias| std::fs::symlink_metadata(alias).is_ok())
}

#[test]
fn a_program_of_the_store_powershell_comes_back_after_every_lost_server() {
    let Some(shell) = store_powershell() else {
        println!("skipped: the Microsoft Store PowerShell is not installed on this machine");
        return;
    };
    let mut bench = Bench::new();
    let home = bench.home.clone();
    let session = bench.create_powershell(&shell);
    bench.type_line(
        &session,
        &format!("{FIXTURE_NAME} resume-report report-itself"),
    );
    let reported_by_another = |former: Option<ProcessStamp>| {
        wait_for("the report of the program in its pane", || {
            let saved = read_manifest(&manifest_path(&home, &session)).ok()?;
            let [record] = saved.program_resume.records() else {
                return None;
            };
            (Some(record.owner) != former && record.settled()).then_some(record.owner)
        })
    };
    let mut program = reported_by_another(None);

    for _ in 0..3 {
        bench.kill_host();
        wait_for("the program ending with its pane", || {
            (paneflow_peer::process_start_time(program.pid) != Some(program.started_at))
                .then_some(())
        });
        bench.restore(&session);
        program = reported_by_another(Some(program));
    }
}

#[test]
fn a_store_powershell_pane_takes_no_program_of_another_pane_or_of_no_pane() {
    let Some(shell) = store_powershell() else {
        println!("skipped: the Microsoft Store PowerShell is not installed on this machine");
        return;
    };
    let bench = Bench::new();
    let recorded_programs = |session: &SessionId| -> Vec<u32> {
        bench
            .summary(session)
            .manifest
            .program_resume
            .records()
            .iter()
            .map(|record| record.owner.pid)
            .collect()
    };
    let [neighbor, session] = [(); 2].map(|()| bench.create_powershell(&shell));
    bench.type_line(
        &neighbor,
        &format!("{FIXTURE_NAME} resume-report report-itself"),
    );
    let program_of_the_neighbor = wait_for("the report of the neighbor", || {
        recorded_programs(&neighbor).first().copied()
    });
    let shell_of_the_neighbor = parent_of(program_of_the_neighbor);
    let program_of_no_pane = std::process::id();

    bench.type_line(
        &session,
        &format!(
            "{FIXTURE_NAME} resume-report pid:{program_of_the_neighbor} report:a pid:{shell_of_the_neighbor} report:b pid:{program_of_no_pane} report:c pid:own report-itself"
        ),
    );
    let recorded = wait_for("the report of the program itself", || {
        Some(recorded_programs(&session)).filter(|programs| !programs.is_empty())
    });

    let [program] = recorded[..] else {
        panic!("only the program itself is recorded: {recorded:?}");
    };
    assert!(
        ![
            program_of_the_neighbor,
            shell_of_the_neighbor,
            program_of_no_pane
        ]
        .contains(&program)
    );
    let shell_of_the_session = parent_of(program);
    assert_ne!(shell_of_the_session, shell_of_the_neighbor);
    assert_eq!(recorded_programs(&neighbor), [program_of_the_neighbor]);
}

#[test]
fn a_restart_whose_shell_does_not_start_leaves_the_program_for_the_next_server() {
    let mut bench = Bench::new();
    let session = bench.create_cmd();
    let record = bench.lose_with_record(&session, &bench.trusted_argv());
    bench.kill_host();
    let path = manifest_path(&bench.home, &session);
    let mut manifest = read_manifest(&path).unwrap();
    let shell = std::mem::replace(
        &mut manifest.launch.shell,
        bench
            .work
            .join("missing")
            .join("cmd.exe")
            .display()
            .to_string(),
    );
    write_manifest(&bench.home, &manifest).unwrap();
    bench.start_host();
    let failed = bench.client().restart_resuming(
        &session,
        None,
        &ResumeRequest {
            record: Some(record),
        },
    );
    assert!(failed.is_err(), "{failed:?}");
    let attempt = bench.summary(&session).resume_attempt.unwrap();
    assert_eq!(attempt.outcome, AttemptOutcome::Failed, "{attempt:?}");
    bench.kill_host();
    let mut manifest = read_manifest(&path).unwrap();
    assert!(manifest.program_resume.get(record).unwrap().settled());
    manifest.launch.shell = shell;
    write_manifest(&bench.home, &manifest).unwrap();

    bench.restore(&session);
    let (dump, _) = bench.dump();
    assert_exact_dump(&dump, &bench.trusted_argv());
}

fn windowed_copy(program: &Path, copy: &Path) {
    const HEADER_AT: usize = 0x3c;
    const SUBSYSTEM_AFTER_HEADER: usize = 0x5c;
    const WINDOWED: u8 = 2;
    const CONSOLE: u8 = 3;
    let mut image = std::fs::read(program).unwrap();
    let header = u32::from_le_bytes(image[HEADER_AT..HEADER_AT + 4].try_into().unwrap()) as usize;
    assert_eq!(image[header + SUBSYSTEM_AFTER_HEADER], CONSOLE);
    image[header + SUBSYSTEM_AFTER_HEADER] = WINDOWED;
    std::fs::write(copy, image).unwrap();
}

fn open_at_the_root(bench: &Bench, program: &Path, args: &[&str]) {
    let created = bench
        .client()
        .create(&CreateSession {
            shell: Some(program.display().to_string()),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            cwd: Some(bench.work.display().to_string()),
            ..CreateSession::default()
        })
        .unwrap();
    let name = paneflow_peer::pane_job_name(
        created.manifest.session.as_str(),
        created.manifest.generation.get(),
    );
    wait_for("the program let go by the server", || {
        paneflow_peer::PaneJob::open(&name)
            .unwrap()
            .is_none_or(|job| !job.ends_its_programs().unwrap())
            .then_some(())
    });
}

#[test]
fn a_program_in_a_pane_cannot_leave_its_job() {
    let bench = Bench::new();
    let program = Path::new(env!("CARGO_BIN_EXE_paneflow-session-fixture"));
    open_at_the_root(&bench, program, &["leave-job", "answer"]);
    let answer = wait_for("the answer of the program", || {
        std::fs::read_to_string(bench.work.join("answer"))
            .ok()
            .filter(|answer| !answer.is_empty())
    });
    assert_eq!(answer, "refused Some(5)");
}

#[test]
fn a_windowed_program_at_the_root_of_a_pane_outlives_a_killed_server() {
    let mut bench = Bench::new();
    let program = bench.tools.join("windowed.exe");
    windowed_copy(
        Path::new(env!("CARGO_BIN_EXE_paneflow-session-fixture")),
        &program,
    );
    open_at_the_root(&bench, &program, &["answer-file", "request", "answer"]);

    bench.kill_host();
    std::fs::write(bench.work.join("request"), "").unwrap();
    wait_for("the answer of the program", || {
        bench.work.join("answer").exists().then_some(())
    });
}

#[test]
fn a_program_at_the_root_of_a_pane_finishes_its_save_when_the_server_is_killed() {
    let mut bench = Bench::new();
    let program = Path::new(env!("CARGO_BIN_EXE_paneflow-session-fixture"));
    open_at_the_root(&bench, program, &["save-on-close", "ready", "saved"]);
    wait_for("the program waiting for the close", || {
        bench.work.join("ready").exists().then_some(())
    });

    bench.kill_host();
    wait_for("the save of the program", || {
        bench.work.join("saved").exists().then_some(())
    });
}
