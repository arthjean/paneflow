#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(windows)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use paneflow_host::host::{AttemptOutcome, ResumeRefusal, ResumeRequest};
use paneflow_host::manifest::{manifest_path, now_ms, read_manifest, write_manifest};
use paneflow_host::{ClientHello, CreateSession, HostClient, SessionId, SessionSummary};
use paneflow_program_resume::{Action, Admission, CwdSource, Outcome, RecordCwd, RecordId, Report};

const OUTCOME_DEADLINE: Duration = Duration::from_secs(60);
const FIXTURE_NAME: &str = "paneflow-session-fixture";
const EXACT_ARGV: [&str; 9] = [
    FIXTURE_NAME,
    "argv-dump",
    "$(reboot)",
    "a; b",
    "two words",
    "",
    "-n",
    "naïve",
    "*",
];

fn built(stem: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_paneflow-host"))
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

    fn start_host(&mut self) {
        let process = std::process::Command::new(env!("CARGO_BIN_EXE_paneflow-host"))
            .arg("--home")
            .arg(&self.home)
            .arg("serve")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        self.host = Some(process);
    }

    fn kill_host(&mut self) {
        let mut process = self.host.take().unwrap();
        process.kill().unwrap();
        process.wait().unwrap();
    }

    fn client(&self) -> HostClient {
        let endpoint = paneflow_host::endpoint::host_endpoint_path(&self.home);
        let hello = ClientHello::local("cmd-program-resume-test");
        wait_for("the host answering", || {
            HostClient::connect(&endpoint, &hello).ok()
        })
    }

    fn create_cmd(&self) -> SessionId {
        let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let env = BTreeMap::from([(
            "PATH".to_owned(),
            format!(
                "{};{system_root}\\System32;{system_root}",
                self.tools.display()
            ),
        )]);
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

    fn lose_with_record(&mut self, session: &SessionId, argv: &[&str]) -> RecordId {
        self.kill_host();
        let path = manifest_path(&self.home, session);
        let mut manifest = read_manifest(&path).unwrap();
        let report = Report {
            pid: 4_000_000,
            time: now_ms() / 1000,
            action: Action::Argv(argv.iter().map(|element| (*element).to_owned()).collect()),
            cwd: Some(self.work.display().to_string()),
        };
        let admission = Admission {
            started_at: 1,
            ancestors: Vec::new(),
            first_process: false,
            fallback_cwd: RecordCwd {
                path: self.work.display().to_string(),
                source: CwdSource::Spawn,
            },
            sandbox: None,
            facts: Default::default(),
            user: Default::default(),
        };
        assert!(manifest.program_resume.apply(
            Outcome::Accepted(report),
            |_| Some(admission),
            paneflow_peer::process_start_time,
            now_ms()
        ));
        let record = manifest.program_resume.records()[0].id;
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

fn assert_exact_dump(dump: &[String]) {
    let program = Path::new(&dump[0]);
    assert!(program.is_absolute(), "{dump:?}");
    assert_eq!(
        program.file_stem().and_then(|stem| stem.to_str()),
        Some(FIXTURE_NAME)
    );
    assert_eq!(&dump[1..], &EXACT_ARGV[1..]);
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
fn a_lost_cmd_pane_resumes_its_record_through_a_script_with_its_exact_argv() {
    let mut bench = Bench::new();
    let session = bench.create_cmd();
    let record = bench.lose_with_record(&session, &EXACT_ARGV);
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
                ..ResumeRequest::default()
            },
        )
        .unwrap();
    let attempt = restarted
        .resume_attempt
        .expect("the restart names its attempt");
    assert_eq!(attempt.outcome, AttemptOutcome::Prepared);
    assert!(restarted.manifest.launch.args.is_empty());
    let attempt = attempt.attempt.unwrap().to_string();

    let (dump, pid) = bench.dump();
    assert_exact_dump(&dump);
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
fn a_cmd_pane_under_a_home_with_a_space_and_an_accent_resumes_its_record() {
    let mut bench = Bench::under("Jérôme Dupré");
    let session = bench.create_cmd();
    let record = bench.lose_with_record(&session, &EXACT_ARGV);
    let restarted = bench
        .client()
        .restart_resuming(
            &session,
            None,
            &ResumeRequest {
                record: Some(record),
                ..ResumeRequest::default()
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
    assert_exact_dump(&dump);
    assert_cmd_ran_the_attempt_script(&bench, &session, pid, &attempt);
}

#[test]
fn a_catalog_conversation_in_a_cmd_pane_resumes_through_the_same_script() {
    let mut bench = Bench::new();
    let session = bench.create_cmd();
    bench.kill_host();
    bench.start_host();
    bench.summary_until(&session, "the host noticing the lost pane", |summary| {
        !summary.live && !summary.pending_launch
    });
    let restarted = bench
        .client()
        .restart_resuming(
            &session,
            None,
            &ResumeRequest {
                argv: Some(
                    EXACT_ARGV
                        .iter()
                        .map(|element| (*element).to_owned())
                        .collect(),
                ),
                cwd: Some(bench.work.display().to_string()),
                ..ResumeRequest::default()
            },
        )
        .unwrap();
    let attempt = restarted
        .resume_attempt
        .expect("the restart names its attempt");
    assert_eq!(attempt.outcome, AttemptOutcome::Prepared);
    let attempt = attempt.attempt.unwrap().to_string();
    let (dump, pid) = bench.dump();
    assert_exact_dump(&dump);
    assert_cmd_ran_the_attempt_script(&bench, &session, pid, &attempt);
    wait_for("the started attempt's script leaving the session", || {
        bench.cmd_scripts(&session).is_empty().then_some(())
    });
}

#[test]
fn a_cmd_attempt_that_fails_leaves_no_script_and_a_plain_cmd_pane() {
    let mut bench = Bench::new();
    let session = bench.create_cmd();
    let record = bench.lose_with_record(&session, &["paneflow-missing-program", "x"]);
    bench
        .client()
        .restart_resuming(
            &session,
            None,
            &ResumeRequest {
                record: Some(record),
                ..ResumeRequest::default()
            },
        )
        .unwrap();
    let failed = bench.summary_until(&session, "the attempt failing", |summary| {
        summary
            .resume_attempt
            .as_ref()
            .is_some_and(|attempt| attempt.outcome == AttemptOutcome::Failed)
    });
    assert_eq!(
        failed.resume_attempt.unwrap().reason.as_deref(),
        Some("not_found")
    );
    assert!(failed.live);
    wait_for("the failed attempt's script leaving the session", || {
        bench.cmd_scripts(&session).is_empty().then_some(())
    });
}

#[test]
fn a_cmd_pane_whose_script_path_cmd_would_interpret_gets_no_delivery() {
    let mut bench = Bench::under("a&b");
    let session = bench.create_cmd();
    let record = bench.lose_with_record(&session, &EXACT_ARGV);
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
                ..ResumeRequest::default()
            },
        )
        .unwrap();
    let attempt = restarted.resume_attempt.unwrap();
    assert_eq!(attempt.outcome, AttemptOutcome::Refused);
    assert_eq!(attempt.reason.as_deref(), Some("shell_unsupported"));
    assert!(bench.cmd_scripts(&session).is_empty());
    assert!(!bench.work.join("argv.dump").exists());
}
