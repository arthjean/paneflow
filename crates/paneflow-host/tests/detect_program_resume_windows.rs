#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(windows)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use paneflow_host::host::{AttemptOutcome, ResumeRequest};
use paneflow_host::manifest::{manifest_path, read_manifest};
use paneflow_host::protocol::METHOD_AGENT_SNAPSHOT;
use paneflow_host::viewport_scan::FACTS_READS_AFTER_ACTIVITY;
use paneflow_host::{ClientHello, CreateSession, HostClient, SessionId, SessionSummary};
use paneflow_program_resume::rules::{Fact, ParentKind};
use paneflow_program_resume::{Record, RecordId, RecordSource};

use crate::resumed::accepted_resume;

const OUTCOME_DEADLINE: Duration = Duration::from_secs(60);
const GROK_RUNTIME: &str = "ai.x.grok-cli";
const FIXTURE_NAME: &str = "paneflow-session-fixture";
const EXIT_GRACE_ENV: &str = "PANEFLOW_TEST_RESUME_EXIT_GRACE_MS";
const SHORT_EXIT_GRACE: Duration = Duration::from_millis(200);
const SCAN_INTERVAL_ENV: &str = "PANEFLOW_TEST_VIEWPORT_SCAN_INTERVAL_MS";
const FACTS_REFRESH_ENV: &str = "PANEFLOW_TEST_FACTS_REFRESH_MS";
const SHORT_READ_PERIOD: Duration = Duration::from_millis(50);
const QUIET_SCANS: u64 = 8 * FACTS_READS_AFTER_ACTIVITY as u64;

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

const ACCEPT_ELEVATED: &str = r#"{"terminal": {"program_resume": {"accept_elevated": true}}}"#;

fn same_path(left: &str, right: &Path) -> bool {
    left.eq_ignore_ascii_case(&right.display().to_string())
}

struct Bench {
    _root: tempfile::TempDir,
    home: PathBuf,
    tools: PathBuf,
    work: PathBuf,
    timings: Vec<(&'static str, Duration)>,
    host: Option<std::process::Child>,
}

impl Bench {
    fn new() -> Self {
        Self::started(Vec::new())
    }

    fn with_exit_grace(grace: Duration) -> Self {
        Self::started(vec![(EXIT_GRACE_ENV, grace)])
    }

    fn reading_panes_often() -> Self {
        Self::started(vec![
            (SCAN_INTERVAL_ENV, SHORT_READ_PERIOD),
            (FACTS_REFRESH_ENV, SHORT_READ_PERIOD),
        ])
    }

    fn started(timings: Vec<(&'static str, Duration)>) -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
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
        std::fs::write(home.join("paneflow.json"), ACCEPT_ELEVATED).unwrap();
        for name in ["grok", "npx", "sudo", FIXTURE_NAME] {
            std::fs::copy(
                env!("CARGO_BIN_EXE_paneflow-session-fixture"),
                tools.join(format!("{name}.exe")),
            )
            .unwrap();
        }
        let mut bench = Self {
            _root: root,
            home,
            tools,
            work,
            timings,
            host: None,
        };
        bench.start_host();
        bench
    }

    fn start_host(&mut self) {
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.home.join("host-test.log"))
            .unwrap();
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_paneflow-server"));
        command
            .arg("--home")
            .arg(&self.home)
            .arg("serve")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(log);
        for (name, period) in &self.timings {
            command.env(name, period.as_millis().to_string());
        }
        self.host = Some(command.spawn().unwrap());
    }

    fn kill_host(&mut self) {
        let mut process = self.host.take().unwrap();
        process.kill().unwrap();
        process.wait().unwrap();
    }

    fn client(&self) -> HostClient {
        let endpoint = paneflow_host::endpoint::host_endpoint_path(&self.home);
        let hello = ClientHello::local("detect-program-resume-test");
        wait_for("the host answering", || {
            HostClient::connect(&endpoint, &hello).ok()
        })
    }

    fn folder(&self, name: &str) -> PathBuf {
        let folder = self.work.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn create_cmd(&self, cwd: &Path) -> SessionId {
        let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let env = BTreeMap::from([
            (
                "PATH".to_owned(),
                format!(
                    "{};{system_root}\\System32;{system_root}",
                    self.tools.display()
                ),
            ),
            ("PANEFLOW_FIXTURE_IMPERSONATE".to_owned(), "1".to_owned()),
        ]);
        let session = self
            .client()
            .create(&CreateSession {
                shell: Some("cmd.exe".to_owned()),
                env,
                cwd: Some(cwd.display().to_string()),
                cols: Some(160),
                rows: Some(40),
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

    fn type_line(&self, session: &SessionId, line: &str) {
        let generation = self.summary(session).manifest.generation;
        self.client()
            .input(session, generation, format!("{line}\r").as_bytes())
            .unwrap();
    }

    fn started_grok(&self, folder: &Path) -> (Vec<String>, u32) {
        let dump = wait_for("the fake grok's argv dump", || {
            std::fs::read(folder.join("argv.pid")).ok()?;
            std::fs::read(folder.join("argv.dump")).ok()
        });
        let pid = std::fs::read_to_string(folder.join("argv.pid"))
            .unwrap()
            .parse()
            .unwrap();
        let mut elements: Vec<String> = dump
            .split(|byte| *byte == 0)
            .map(|element| String::from_utf8(element.to_vec()).unwrap())
            .collect();
        assert_eq!(elements.pop().as_deref(), Some(""));
        (elements, pid)
    }

    fn forget_dump(&self, folder: &Path) {
        for name in ["argv.dump", "argv.pid"] {
            let _ = std::fs::remove_file(folder.join(name));
        }
    }

    fn scans(&self) -> u64 {
        self.client()
            .call("host.status", serde_json::json!({}))
            .unwrap()["counters"]["viewport_scans"]
            .as_u64()
            .unwrap()
    }

    fn activity(&self, session: &SessionId) -> [serde_json::Value; 2] {
        let snapshot = self
            .client()
            .call(METHOD_AGENT_SNAPSHOT, serde_json::json!({}))
            .unwrap();
        let entry = snapshot["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["session"] == session.as_str())
            .unwrap();
        ["output_changed_at_ms", "input_at_ms"].map(|signal| entry[signal].clone())
    }

    fn wait_for_a_quiet_pane_running(&self, session: &SessionId, program: &str) {
        self.summary_until(session, "the pane running the gate", |summary| {
            summary
                .manifest
                .facts
                .foreground
                .as_ref()
                .is_some_and(|process| process.name.eq_ignore_ascii_case(program))
        });
        let mut activity = self.activity(session);
        let mut quiet_since = self.scans();
        wait_for("the reads after the last output being spent", || {
            let now = self.activity(session);
            if now != activity {
                activity = now;
                quiet_since = self.scans();
            }
            (self.scans() >= quiet_since + QUIET_SCANS).then_some(())
        });
    }

    fn observed_until(&self, session: &SessionId, pid: u32) -> SessionSummary {
        self.summary_until(session, "the host observing grok in the pane", |summary| {
            summary
                .manifest
                .runtime
                .as_ref()
                .and_then(|runtime| runtime.current_observation.as_ref())
                .is_some_and(|observed| observed.id == GROK_RUNTIME && observed.pid == pid)
        })
    }

    fn detected_until(&self, session: &SessionId, pid: u32) -> Record {
        let summary =
            self.summary_until(session, "the host recording the detected grok", |summary| {
                summary
                    .manifest
                    .program_resume
                    .records()
                    .iter()
                    .any(|record| record.owner.pid == pid)
            });
        let id = summary
            .manifest
            .program_resume
            .records()
            .iter()
            .find(|record| record.owner.pid == pid)
            .unwrap()
            .id;
        let manifest = manifest_path(&self.home, session);
        wait_for("the detected grok reaching the manifest on disk", || {
            read_manifest(&manifest)
                .ok()?
                .program_resume
                .records()
                .iter()
                .find(|record| record.id == id)
                .cloned()
        })
    }

    fn restart_with(&self, session: &SessionId, record: RecordId) -> SessionSummary {
        self.client()
            .restart_resuming(
                session,
                None,
                &ResumeRequest {
                    record: Some(record),
                },
            )
            .unwrap()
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

fn kill_process(pid: u32) {
    let status = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "taskkill of {pid} failed");
}

#[test]
fn a_grok_with_listed_flags_is_recorded_as_detected_and_removed_once_it_exits() {
    let bench = Bench::with_exit_grace(SHORT_EXIT_GRACE);
    let folder = bench.folder("listed");
    let session = bench.create_cmd(&folder);
    bench.type_line(&session, "grok --model x");
    let (argv, pid) = bench.started_grok(&folder);
    assert_eq!(argv[1..], ["--model", "x"]);

    let record = bench.detected_until(&session, pid);
    assert_eq!(record.source, RecordSource::Detected);
    assert_eq!(record.argv[1..], ["--model", "x"]);
    assert!(same_path(&record.cwd, &folder), "{}", record.cwd);
    match &record.facts.executable {
        Fact::Known(executable) => {
            assert!(
                same_path(executable, &bench.tools.join("grok.exe")),
                "{executable}"
            );
        }
        Fact::Unreadable => panic!("the detected grok's executable was not read"),
    }
    assert_eq!(record.facts.parents, Fact::Known(vec![ParentKind::Shell]));
    assert!(record.facts.path.known().is_some());
    assert!(matches!(record.user, Fact::Known(_)));

    let listed = bench
        .client()
        .call(
            "session.resume_records",
            serde_json::json!({"session": session.as_str()}),
        )
        .unwrap();
    let row = &listed["records"][0];
    assert_eq!(row["source"], "detected");
    assert_eq!(row["rule"], "grok.detect");
    assert_eq!(row["trusted"], true, "{row}");
    assert_eq!(row["command"], serde_json::json!(["grok", "--continue"]));

    kill_process(pid);
    bench.summary_until(
        &session,
        "the detected record leaving after its exit",
        |summary| summary.manifest.program_resume.records().is_empty(),
    );
}

#[test]
fn a_grok_started_with_a_prompt_is_listed_as_refused_without_its_text_and_never_chosen() {
    let bench = Bench::new();
    let folder = bench.folder("prompted");
    let session = bench.create_cmd(&folder);
    bench.type_line(&session, "grok secret");
    let (_, pid) = bench.started_grok(&folder);
    bench.detected_until(&session, pid);
    let listed = bench
        .client()
        .call(
            "session.resume_records",
            serde_json::json!({"session": session.as_str()}),
        )
        .unwrap();
    let row = &listed["records"][0];
    assert_eq!(row["source"], "detected", "{listed}");
    assert_eq!(row["trusted"], false, "{listed}");
    assert_eq!(row["untrusted_reason"], "extra_argument", "{listed}");
    assert_eq!(row["rule"], "grok.detect", "{listed}");
    assert_eq!(row["command"], serde_json::json!(["grok"]), "{listed}");
    assert_eq!(row["chosen"], false, "{listed}");
    assert!(!listed.to_string().contains("secret"), "{listed}");
    kill_process(pid);
}

#[test]
fn a_wrapped_grok_or_one_with_an_unlisted_argument_is_observed_and_never_recorded() {
    let bench = Bench::reading_panes_often();
    for (name, line) in [("npx", "npx grok"), ("unlisted", "grok --frobnicate")] {
        let folder = bench.folder(name);
        let session = bench.create_cmd(&folder);
        bench.type_line(
            &session,
            &format!("{FIXTURE_NAME} await-file --announce go && {line}"),
        );
        bench.wait_for_a_quiet_pane_running(&session, &format!("{FIXTURE_NAME}.exe"));
        std::fs::write(folder.join("go"), b"").unwrap();
        let (_, pid) = bench.started_grok(&folder);
        let summary = bench.observed_until(&session, pid);
        assert!(
            summary.manifest.program_resume.records().is_empty(),
            "{line}: {:?}",
            summary.manifest.program_resume.records()
        );
        kill_process(pid);
    }
}

#[test]
fn a_reported_record_is_chosen_over_a_detected_grok_in_the_same_pane() {
    let bench = Bench::new();
    let folder = bench.folder("both");
    let session = bench.create_cmd(&folder);
    bench.type_line(&session, "start /b grok --model x");
    let (_, grok) = bench.started_grok(&folder);
    bench.detected_until(&session, grok);
    bench.type_line(
        &session,
        &format!("{FIXTURE_NAME} resume-report report:nvim await"),
    );
    let summary = bench.summary_until(&session, "the reported one in front chosen", |summary| {
        let store = &summary.manifest.program_resume;
        store.records().len() == 2
            && store.candidate().map(|record| record.source) == Some(RecordSource::Reported)
    });
    let reported = summary
        .manifest
        .program_resume
        .records()
        .iter()
        .find(|record| record.source == RecordSource::Reported)
        .expect("a reported record")
        .id;
    assert_eq!(
        summary
            .manifest
            .program_resume
            .candidate()
            .map(|record| record.id),
        Some(reported)
    );
    let listed = bench
        .client()
        .call(
            "session.resume_records",
            serde_json::json!({"session": session.as_str()}),
        )
        .unwrap();
    let chosen: Vec<&serde_json::Value> = listed["records"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["chosen"] == true)
        .collect();
    assert_eq!(chosen.len(), 1);
    assert_eq!(chosen[0]["source"], "report");
    kill_process(grok);
}

#[test]
fn a_detected_grok_comes_back_as_grok_continue_and_an_unlisted_one_as_a_plain_shell() {
    let mut bench = Bench::new();
    let unlisted_folder = bench.folder("unlisted-restore");
    let unlisted = bench.create_cmd(&unlisted_folder);
    bench.type_line(&unlisted, "grok --frobnicate");
    let (_, unlisted_pid) = bench.started_grok(&unlisted_folder);
    bench.observed_until(&unlisted, unlisted_pid);
    let folder = bench.folder("restore");
    let session = bench.create_cmd(&folder);
    bench.type_line(&session, "grok --model x --no-alt-screen");
    let (_, pid) = bench.started_grok(&folder);
    let record = bench.detected_until(&session, pid).id;

    bench.kill_host();
    for owner in [pid, unlisted_pid] {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &owner.to_string(), "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    bench.forget_dump(&folder);
    bench.forget_dump(&unlisted_folder);
    bench.start_host();
    bench.summary_until(&session, "the host noticing the lost pane", |summary| {
        !summary.live && !summary.pending_launch
    });
    let lost = bench.summary_until(&unlisted, "the host noticing the lost pane", |summary| {
        !summary.live && !summary.pending_launch
    });
    assert_eq!(lost.resume_candidate, None);
    let plain = bench
        .client()
        .restart_resuming(&unlisted, None, &ResumeRequest::default())
        .unwrap();
    assert_ne!(
        plain.resume_attempt.map(|attempt| attempt.outcome),
        Some(AttemptOutcome::Prepared)
    );
    bench.summary_until(&unlisted, "the plain cmd pane going live", |summary| {
        summary.live
    });
    assert!(
        !unlisted_folder.join("argv.dump").exists(),
        "no grok ran again"
    );

    let restarted = bench.restart_with(&session, record);
    accepted_resume(&restarted);
    let (argv, _) = bench.started_grok(&folder);
    assert!(
        same_path(&argv[0], &bench.tools.join("grok.exe")),
        "the launcher runs the resolved program_path: {argv:?}"
    );
    assert_eq!(argv[1..], ["--continue"]);
}

#[test]
fn a_grok_pane_comes_back_once_the_pane_it_shared_a_folder_with_runs_no_grok() {
    let mut bench = Bench::new();
    let folder = bench.folder("shared-then-alone");
    let mut lost = Vec::new();
    for _ in 0..2 {
        let session = bench.create_cmd(&folder);
        bench.forget_dump(&folder);
        bench.type_line(&session, "grok");
        let (_, pid) = bench.started_grok(&folder);
        lost.push((session.clone(), bench.detected_until(&session, pid).id, pid));
    }
    bench.kill_host();
    for (_, _, pid) in &lost {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    bench.forget_dump(&folder);
    bench.start_host();
    for (session, record, _) in &lost {
        bench.summary_until(session, "the host noticing the lost pane", |summary| {
            !summary.live && !summary.pending_launch
        });
        let restarted = bench.restart_with(session, *record);
        let attempt = restarted.resume_attempt.unwrap();
        assert_eq!(attempt.outcome, AttemptOutcome::Refused, "{attempt:?}");
        assert_eq!(attempt.reason.as_deref(), Some("shared_folder"));
        let summary = bench.summary_until(session, "the plain cmd pane going live", |summary| {
            summary.live
        });
        assert!(summary.manifest.launch.args.is_empty());
    }
    assert!(!folder.join("argv.dump").exists(), "no grok ran again");

    let (alone, _, _) = lost[0].clone();
    let (idle, _, _) = lost[1].clone();
    bench.type_line(&alone, "grok");
    let (_, pid) = bench.started_grok(&folder);
    let record = bench.detected_until(&alone, pid).id;
    bench.kill_host();
    let _ = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    bench.forget_dump(&folder);
    bench.start_host();
    let idle_lost = bench.summary_until(&idle, "the host noticing the lost pane", |summary| {
        !summary.live && !summary.pending_launch
    });
    assert_eq!(
        idle_lost.resume_candidate, None,
        "the pane that came back as a plain shell holds no grok to resume"
    );
    bench.summary_until(&alone, "the host noticing the lost pane", |summary| {
        !summary.live && !summary.pending_launch
    });
    let restarted = bench.restart_with(&alone, record);
    accepted_resume(&restarted);
    let (argv, _) = bench.started_grok(&folder);
    assert_eq!(argv[1..], ["--continue"]);
}
