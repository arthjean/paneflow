use std::time::{Duration, Instant};

use paneflow_program_resume::rules::{Fact, OwnerFacts, ParentKind};
use paneflow_program_resume::{
    Action, Admission, CwdSource, Outcome, ProcessStamp, RecordCwd, Report,
};

use super::*;

const OUTCOME_DEADLINE: Duration = Duration::from_secs(30);

fn tool() -> String {
    if cfg!(windows) {
        format!(r"{}\System32\cmd.exe", std::env::var("SystemRoot").unwrap())
    } else {
        "/bin/bash".to_owned()
    }
}

fn argv(word: &str) -> Vec<String> {
    vec![tool(), word.to_owned()]
}

fn rules() -> String {
    serde_json::json!({"terminal": {"program_resume": {"rules": {
        "first": {"command": argv("first")},
        "second": {"command": argv("second")},
        "third": {"command": argv("third"), "detect": true}
    }}}})
    .to_string()
}

fn wait_for<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + OUTCOME_DEADLINE;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn open_host(home: &Path, timings: HostTimings) -> Arc<SessionHost> {
    let host = wait_for("the home being free for a host", || {
        SessionHost::open(home, &home.join("host.sock"), timings).ok()
    });
    host.elevated.store(false, Ordering::Release);
    host
}

fn long_running() -> std::process::Child {
    #[cfg(windows)]
    let mut command = {
        let mut command = std::process::Command::new("cmd");
        command.args(["/D", "/C", "pause"]);
        command
    };
    #[cfg(unix)]
    let mut command = std::process::Command::new("cat");
    command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap()
}

struct Program {
    child: std::process::Child,
    stamp: ProcessStamp,
}

impl Program {
    fn start() -> Self {
        let child = long_running();
        let pid = child.id();
        Self {
            child,
            stamp: ProcessStamp {
                pid,
                started_at: paneflow_peer::process_start_time(pid).unwrap(),
            },
        }
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Pane {
    home: tempfile::TempDir,
    timings: HostTimings,
    host: Option<Arc<SessionHost>>,
    session: SessionId,
}

impl Pane {
    fn that_ran(word: &str) -> Self {
        Self::with_timings(word, HostTimings::default())
    }

    fn with_timings(word: &str, timings: HostTimings) -> Self {
        let home = tempfile::tempdir().unwrap();
        let helpers = home
            .path()
            .join("cache")
            .join("bin")
            .join(crate::helpers::HELPER_VERSION);
        std::fs::create_dir_all(&helpers).unwrap();
        for stem in ["paneflow-ai-hook", "paneflow-resume"] {
            let helper = helpers.join(crate::helpers::file_name(stem));
            #[cfg(windows)]
            std::fs::copy(
                PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\hostname.exe"),
                helper,
            )
            .unwrap();
            #[cfg(unix)]
            std::fs::write(helper, b"").unwrap();
        }
        std::fs::write(home.path().join("stub-bashrc"), b"").unwrap();
        std::fs::write(home.path().join("paneflow.json"), rules()).unwrap();
        let host = open_host(home.path(), timings);
        #[cfg(windows)]
        let args = Vec::new();
        #[cfg(unix)]
        let args = vec![
            "--rcfile".to_owned(),
            home.path().join("stub-bashrc").display().to_string(),
        ];
        let session = host
            .create(CreateSession {
                shell: Some(tool()),
                args,
                cwd: Some(home.path().display().to_string()),
                cols: Some(200),
                rows: Some(50),
                ..CreateSession::default()
            })
            .unwrap()
            .manifest
            .session;
        let mut pane = Self {
            home,
            timings,
            host: Some(host),
            session,
        };
        let gone = ProcessStamp {
            pid: 4_000_000,
            started_at: 1,
        };
        pane.report(gone, &[], word);
        pane.lose_its_host();
        pane
    }

    fn host(&self) -> &Arc<SessionHost> {
        self.host.as_ref().unwrap()
    }

    fn lose_its_host(&mut self) {
        self.host.take().unwrap().request_shutdown(true).unwrap();
        self.host = Some(open_host(self.home.path(), self.timings));
    }

    fn summary(&self) -> SessionSummary {
        self.host().inspect(&self.session).unwrap()
    }

    fn change(&self, apply: impl FnOnce(&mut SessionManifest)) {
        let (manifest, durability) = {
            let sessions = self.host().lock_sessions();
            let record = sessions.get(&self.session).unwrap();
            (Arc::clone(&record.manifest), Arc::clone(&record.durability))
        };
        assert!(
            self.host()
                .commit(&manifest, &durability, None, WriteClass::Critical, apply)
        );
    }

    fn admission(&self, owner: ProcessStamp, ancestors: &[ProcessStamp], word: &str) -> Admission {
        let folder = self.home.path().display().to_string();
        Admission {
            started_at: owner.started_at,
            ancestors: ancestors.to_vec(),
            first_process: false,
            fallback_cwd: RecordCwd {
                path: folder.clone(),
                source: CwdSource::Owner,
            },
            sandbox: None,
            facts: OwnerFacts {
                executable: Fact::Known(tool()),
                argv: Fact::Known(argv(word)),
                path: Fact::Known(None),
                pathext: None,
                cwd: Fact::Known(folder),
                parents: Fact::Known(vec![ParentKind::Shell]),
                parent_programs: Vec::new(),
            },
            user: crate::owner_facts::user(std::process::id()),
        }
    }

    fn report(&self, owner: ProcessStamp, ancestors: &[ProcessStamp], word: &str) {
        let admission = self.admission(owner, ancestors, word);
        let report = Report {
            pid: owner.pid,
            time: now_ms() / 1000,
            action: Action::Argv(argv(word)),
            cwd: None,
        };
        self.change(|manifest| {
            assert!(manifest.program_resume.apply(
                Outcome::Accepted(report),
                |_| Some(admission),
                paneflow_peer::process_start_time,
                now_ms(),
            ));
        });
    }

    fn detect(&self, owner: ProcessStamp, word: &str) {
        let admission = self.admission(owner, &[], word);
        self.change(|manifest| {
            assert!(
                manifest
                    .program_resume
                    .detect(owner, argv(word), admission, now_ms(),)
            );
        });
    }

    fn restart_request(&self) -> Option<ResumeRequest> {
        self.summary()
            .resume_candidate
            .filter(|candidate| candidate.settled && candidate.blocked.is_none())
            .map(|candidate| ResumeRequest {
                record: Some(candidate.record),
            })
    }

    fn restart(&self) -> Result<SessionSummary, HostError> {
        self.host()
            .restart_with(&self.session, None, self.restart_request().as_ref())
    }

    fn command_the_launcher_receives(&self) -> Option<Vec<String>> {
        let handoffs = self.handoffs();
        assert!(handoffs.len() <= 1, "{handoffs:?}");
        let text = std::fs::read_to_string(handoffs.first()?).unwrap();
        Some(paneflow_resume_handoff::decode(&text).unwrap().argv)
    }

    fn resumed_by_the_next_host(&mut self) -> Option<Vec<String>> {
        self.lose_its_host();
        crate::resume_launch::remove_handoffs(&self.host().session_data_dir(&self.session));
        self.restart().unwrap();
        self.command_the_launcher_receives()
    }

    fn handoffs(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.host().session_data_dir(&self.session))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(crate::resume_launch::is_handoff_file)
            })
            .collect()
    }

    fn launcher_reports_start(&self) {
        let summary = self.summary();
        let process = summary.manifest.process.unwrap();
        let attempt = summary.resume_attempt.unwrap().attempt.unwrap();
        self.host()
            .resume_attempt(
                &self.session,
                &attempt,
                ReportedAttempt::Started { pid: process.pid },
            )
            .unwrap();
    }

    fn started_program(&self) -> ProcessStamp {
        let process = self.summary().manifest.process.unwrap();
        ProcessStamp {
            pid: process.pid,
            started_at: process.started_at.unwrap(),
        }
    }

    fn words_on_disk(&self) -> Vec<(String, bool)> {
        crate::manifest::read_manifest(&crate::manifest::manifest_path(
            self.home.path(),
            &self.session,
        ))
        .unwrap()
        .program_resume
        .records()
        .iter()
        .map(|record| (record.argv[1].clone(), record.settled()))
        .collect()
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        if let Some(host) = self.host.take() {
            let _ = host.request_shutdown(true);
        }
    }
}

type Resumed = Option<Vec<String>>;
type SavedWords = Vec<(String, bool)>;

fn command(word: &str) -> Resumed {
    Some(argv(word))
}

fn saved(word: &str, settled: bool) -> SavedWords {
    vec![(word.to_owned(), settled)]
}

#[test]
fn a_child_that_reports_before_or_after_the_start_notice_is_what_the_next_host_resumes() {
    let mut seen = Vec::new();
    let mut expected = Vec::new();
    for child_first in [false, true] {
        for typed in [false, true] {
            let mut pane = Pane::that_ran("first");
            pane.restart().unwrap();
            assert_eq!(pane.command_the_launcher_receives(), command("first"));
            let child = Program::start();
            let resumed = pane.started_program();
            if child_first {
                pane.report(child.stamp, &[resumed], "second");
                pane.launcher_reports_start();
            } else {
                pane.launcher_reports_start();
                pane.report(child.stamp, &[resumed], "second");
            }
            if typed {
                pane.host()
                    .input(&pane.session, None, b" ".to_vec())
                    .unwrap();
            }
            let on_disk = pane.words_on_disk();
            let order = (child_first, typed);
            seen.push((order, pane.resumed_by_the_next_host(), on_disk));
            expected.push((order, command("second"), saved("second", true)));
        }
    }
    assert_eq!(seen, expected);
}

#[test]
fn a_start_notice_after_the_child_report_settles_the_attempt_under_the_child() {
    let pane = Pane::that_ran("first");
    pane.restart().unwrap();
    let child = Program::start();
    pane.report(child.stamp, &[pane.started_program()], "second");
    pane.launcher_reports_start();
    let attempt = pane.summary().resume_attempt.unwrap();
    assert_eq!(
        (attempt.outcome, attempt.pid),
        (AttemptOutcome::Settled, Some(child.stamp.pid))
    );
}

#[test]
fn a_program_detected_before_its_start_notice_keeps_the_command_it_reported() {
    let mut pane = Pane::that_ran("first");
    pane.restart().unwrap();
    pane.detect(pane.started_program(), "third");
    pane.launcher_reports_start();
    pane.host()
        .input(&pane.session, None, b" ".to_vec())
        .unwrap();
    let on_disk = pane.words_on_disk();
    assert_eq!(
        (pane.resumed_by_the_next_host(), on_disk),
        (command("first"), saved("first", true))
    );
}

#[test]
fn a_host_lost_between_the_child_report_and_the_start_notice_resumes_only_the_child() {
    let mut pane = Pane::that_ran("first");
    pane.restart().unwrap();
    let child = Program::start();
    pane.report(child.stamp, &[pane.started_program()], "second");
    assert_eq!(
        (pane.resumed_by_the_next_host(), pane.words_on_disk()),
        (command("second"), saved("second", false))
    );
}

#[test]
fn a_launch_that_fails_closes_its_attempt_and_the_next_host_resumes_the_program() {
    let mut pane = Pane::that_ran("first");
    let shell = pane
        .home
        .path()
        .join("missing")
        .join(Path::new(&tool()).file_name().unwrap());
    pane.change(|manifest| manifest.launch.shell = shell.display().to_string());
    let failed = pane.restart();
    assert!(
        matches!(failed, Err(HostError::SpawnFailed { .. })),
        "{failed:?}"
    );
    pane.host().persistence.drain(OUTCOME_DEADLINE).unwrap();
    let attempt = pane.summary().resume_attempt.unwrap();
    let on_disk = pane.words_on_disk();
    let handoffs = pane.handoffs();
    pane.change(|manifest| manifest.launch.shell = tool());
    assert_eq!(
        (pane.resumed_by_the_next_host(), on_disk),
        (command("first"), saved("first", true))
    );
    assert_eq!(attempt.outcome, AttemptOutcome::Failed, "{attempt:?}");
    assert_eq!(attempt.reason.as_deref(), Some("shell_not_started"));
    assert_eq!(handoffs, Vec::<PathBuf>::new());
}

#[test]
fn a_restart_whose_write_fails_closes_its_attempt_and_the_next_host_resumes_the_program() {
    let mut pane = Pane::with_timings(
        "first",
        HostTimings {
            critical_write_deadline: Duration::from_secs(2),
            ..HostTimings::DEFAULT
        },
    );
    pane.host().persistence.drain(OUTCOME_DEADLINE).unwrap();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    pane.host().persistence.spawn_exclusive(move || {
        let _ = release_rx.recv_timeout(OUTCOME_DEADLINE);
        Ok(())
    });
    let failed = pane.restart();
    assert!(matches!(failed, Err(HostError::Storage(_))), "{failed:?}");
    release_tx.send(()).unwrap();
    pane.host().persistence.drain(OUTCOME_DEADLINE).unwrap();
    let attempt = pane.summary().resume_attempt;
    let on_disk = pane.words_on_disk();
    assert_eq!(
        (pane.resumed_by_the_next_host(), on_disk),
        (command("first"), saved("first", true))
    );
    assert_eq!(attempt, None);
}

#[test]
fn a_relaunch_drops_the_attempt_no_launcher_can_close_so_a_later_program_is_resumed() {
    let mut pane = Pane::that_ran("first");
    pane.restart().unwrap();
    assert_eq!(pane.words_on_disk(), saved("first", false));
    assert_eq!(pane.resumed_by_the_next_host(), None);
    let on_disk = pane.words_on_disk();
    let later = Program::start();
    pane.detect(later.stamp, "third");
    assert_eq!(
        (pane.resumed_by_the_next_host(), on_disk),
        (command("third"), SavedWords::new())
    );
}
