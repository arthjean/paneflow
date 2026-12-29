use std::time::{Duration, Instant};

use paneflow_program_resume::rules::{Fact, OwnerFacts, ParentKind};
use paneflow_program_resume::{
    Action, Admission, AttemptId, CwdSource, Outcome, ProcessStamp, RecordCwd, Report,
};

use super::tests::IMPATIENT_WITH_THE_DISK;
use super::*;

const OUTCOME_DEADLINE: Duration = Duration::from_secs(30);
const UNHURRIED: HostTimings = HostTimings {
    stop_action_budget: OUTCOME_DEADLINE,
    launch_response_budget: OUTCOME_DEADLINE,
    ..HostTimings::DEFAULT
};
const HELD_WRITE: Duration = Duration::from_secs(1);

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

fn endpoint(home: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(format!(
            r"\\.\pipe\paneflow-resume-restart-{}-{}",
            std::process::id(),
            home.file_name().unwrap().to_string_lossy()
        ))
    } else {
        home.join("host.sock")
    }
}

fn open_host(home: &Path, timings: HostTimings) -> Arc<SessionHost> {
    let host = wait_for("the home being free for a host", || {
        SessionHost::open(home, &endpoint(home), timings).ok()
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

pub(crate) struct Pane {
    home: tempfile::TempDir,
    timings: HostTimings,
    host: Option<Arc<SessionHost>>,
    pub(crate) session: SessionId,
}

impl Pane {
    fn that_ran(word: &str) -> Self {
        Self::with_timings(word, UNHURRIED)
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
            {
                let system = PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32");
                let prints_the_file_it_is_given = system.join("sort.exe");
                let stand_in = if stem == "paneflow-resume" {
                    prints_the_file_it_is_given
                } else {
                    system.join("hostname.exe")
                };
                std::fs::copy(stand_in, helper).unwrap();
            }
            #[cfg(unix)]
            std::fs::write(helper, b"").unwrap();
        }
        std::fs::write(
            home.path().join("stub-bashrc"),
            b"[ -z \"$PANEFLOW_RESUME_HANDOFF\" ] || cat \"$PANEFLOW_RESUME_HANDOFF\"\n",
        )
        .unwrap();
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

    pub(crate) fn that_keeps_a_variable(name: &str, value: &str) -> Self {
        let pane = Self::that_ran("first");
        let rules = serde_json::json!({"terminal": {"program_resume": {"rules": {
            "first": {"command": argv("first"), "env": {name: "keep"}}
        }}}});
        std::fs::write(pane.home.path().join("paneflow.json"), rules.to_string()).unwrap();
        pane.change(|manifest| {
            let id = manifest.program_resume.records()[0].id;
            manifest
                .program_resume
                .add_variables(id, [(name.to_owned(), value.to_owned())].into());
        });
        pane
    }

    pub(crate) fn beside_a_pane(&self) -> SessionId {
        self.host()
            .create(CreateSession {
                shell: Some(tool()),
                cwd: Some(self.home.path().display().to_string()),
                ..CreateSession::default()
            })
            .unwrap()
            .manifest
            .session
    }

    pub(crate) fn host(&self) -> &Arc<SessionHost> {
        self.host.as_ref().unwrap()
    }

    fn lose_its_host(&mut self) {
        self.host.take().unwrap().request_shutdown(true).unwrap();
        self.host = Some(open_host(self.home.path(), self.timings));
    }

    fn that_ran_before_a_host_with(word: &str, timings: HostTimings) -> Self {
        let mut pane = Self::that_ran(word);
        pane.timings = timings;
        pane.lose_its_host();
        pane
    }

    fn is_killed_with_its_host_as_the_disk_stands(&mut self) {
        let path = crate::manifest::manifest_path(self.home.path(), &self.session);
        let left_on_disk = std::fs::read(&path).unwrap();
        self.host().set_barrier(Arc::new(|_| {}));
        self.host.take().unwrap().request_shutdown(true).unwrap();
        std::fs::write(&path, left_on_disk).unwrap();
        self.host = Some(open_host(self.home.path(), self.timings));
    }

    fn on_a_broken_disk<T>(&self, act: impl FnOnce(&Self) -> T) -> T {
        self.host().persistence.drain(OUTCOME_DEADLINE).unwrap();
        let sessions = paneflow_home::host_sessions_dir_in(self.home.path());
        let aside = self.home.path().join("sessions-set-aside");
        wait_for("the sessions being set aside", || {
            std::fs::rename(&sessions, &aside).ok()
        });
        std::fs::write(&sessions, b"not a directory").unwrap();
        let outcome = act(self);
        wait_for("the sessions coming back", || {
            let _ = std::fs::remove_file(&sessions);
            std::fs::rename(&aside, &sessions).ok()
        });
        outcome
    }

    fn as_a_crash_leaves_it(&self) -> Self {
        fn copy_what_can_be_read(from: &Path, to: &Path) {
            std::fs::create_dir_all(to).unwrap();
            for entry in std::fs::read_dir(from).unwrap().flatten() {
                let copy = to.join(entry.file_name());
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    copy_what_can_be_read(&entry.path(), &copy);
                } else {
                    let _ = std::fs::copy(entry.path(), copy);
                }
            }
        }
        let home = tempfile::tempdir().unwrap();
        copy_what_can_be_read(self.home.path(), home.path());
        let host = open_host(home.path(), UNHURRIED);
        Self {
            home,
            timings: UNHURRIED,
            host: Some(host),
            session: self.session.clone(),
        }
    }

    fn loses_its_shell(&self) {
        let shell = self
            .home
            .path()
            .join("missing")
            .join(Path::new(&tool()).file_name().unwrap());
        self.change(|manifest| manifest.launch.shell = shell.display().to_string());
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
            facts: OwnerFacts {
                executable: Fact::Known(tool()),
                argv: Fact::Known(argv(word)),
                path: Fact::Known(None),
                pathext: None,
                cwd: Fact::Known(folder),
                parents: Fact::Known(vec![ParentKind::Shell]),
                parent_programs: Vec::new(),
                variables: Default::default(),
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

    fn restarts(&self) {
        if self.restart().unwrap().pending_launch {
            let deadline = Instant::now() + OUTCOME_DEADLINE;
            assert!(self.host().launch_settles(&self.session, deadline));
        }
    }

    fn restart_through_a_patient_client(&self) -> Result<SessionSummary, String> {
        self.ask_patiently(
            "session.restart",
            serde_json::json!({"session": self.session, "resume": self.restart_request()}),
        )
    }

    fn ask_patiently(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<SessionSummary, String> {
        self.ask(|client| client.call_within(method, params, OUTCOME_DEADLINE))
            .map(|answer| serde_json::from_value(answer).unwrap())
    }

    fn ask<T>(
        &self,
        call: impl FnOnce(&mut crate::HostClient) -> Result<T, crate::HostClientError>,
    ) -> Result<T, String> {
        let endpoint = endpoint(self.home.path());
        let server =
            crate::server::ServerHandle::spawn(Arc::clone(self.host()), endpoint.clone()).unwrap();
        let mut client =
            crate::HostClient::connect(&endpoint, &crate::ClientHello::local("restart")).unwrap();
        let answer = call(&mut client).map_err(|error| error.to_string());
        drop(server);
        answer
    }

    fn before_the_write_of_a_failed_launch(
        &self,
        step: impl Fn(&Arc<SessionHost>) + Send + Sync + 'static,
    ) {
        let host = Arc::downgrade(self.host());
        let session = self.session.clone();
        self.host().set_barrier(Arc::new(move |point| {
            let host = host.upgrade().unwrap();
            if point == Barrier::ManifestPersist
                && matches!(
                    host.inspect(&session).unwrap().manifest.lifecycle,
                    SessionLifecycle::Failed { .. }
                )
            {
                step(&host);
            }
        }));
    }

    fn command_the_launcher_receives(&self) -> Option<Vec<String>> {
        let handoffs = self.handoffs();
        assert!(handoffs.len() <= 1, "{handoffs:?}");
        let text = std::fs::read_to_string(handoffs.first()?).unwrap();
        Some(paneflow_resume_handoff::decode(&text).unwrap().argv)
    }

    fn resumed_by_the_next_host(&mut self) -> Option<Vec<String>> {
        self.lose_its_host();
        crate::resume_launch::remove_handoffs_except(
            &self.host().session_data_dir(&self.session),
            None,
        );
        self.restarts();
        self.command_the_launcher_receives()
    }

    fn launcher_prints(&self, word: &str) -> bool {
        let handoff = paneflow_resume_handoff::encode(&paneflow_resume_handoff::Handoff {
            attempt: String::new(),
            cwd: String::new(),
            cwd_source: paneflow_resume_handoff::CwdSource::Owner,
            program_path: None,
            argv: argv(word),
            variables: Vec::new(),
        });
        let printed = handoff.lines().last().unwrap();
        let deadline = Instant::now() + OUTCOME_DEADLINE;
        loop {
            let screen = self
                .host()
                .text(&self.session)
                .map(|text| text.text)
                .unwrap_or_default();
            if screen.lines().any(|line| line.trim() == printed) {
                return true;
            }
            if Instant::now() >= deadline {
                eprintln!("the pane shows:\n{screen}");
                return false;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn type_a_key(&self) {
        self.host()
            .input(&self.session, None, b" ".to_vec())
            .unwrap();
    }

    fn restart_with_a_step_before_its_commit<T: Send + 'static>(
        &self,
        step: impl Fn(&Arc<SessionHost>, &SessionId, &AttemptId) -> T + Send + Sync + 'static,
    ) -> T {
        let seen = Arc::new(Mutex::new(None));
        let kept = Arc::clone(&seen);
        let host = Arc::downgrade(self.host());
        let session = self.session.clone();
        self.host().set_barrier(Arc::new(move |point| {
            if point == Barrier::LaunchCommit {
                let host = host.upgrade().unwrap();
                let attempt = host.inspect(&session).unwrap().resume_attempt.unwrap();
                let stepped = step(&host, &session, &attempt.attempt.unwrap());
                *kept.lock().unwrap() = Some(stepped);
            }
        }));
        self.restarts();
        self.host().set_barrier(Arc::new(|_| {}));
        let stepped = seen.lock().unwrap().take();
        stepped.unwrap()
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

    fn launcher_takes_its_handoff(&self) {
        let handoffs = self.handoffs();
        assert_eq!(handoffs.len(), 1, "{handoffs:?}");
        crate::resume_launch::remove_attempt_files(&handoffs[0]);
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

    fn starts_a_program(&self) -> ProcessStamp {
        let shell = self.started_program();
        self.host()
            .input(&self.session, None, format!("{}\r", tool()).into_bytes())
            .unwrap();
        let target = self.host().live_scan_targets().remove(0);
        wait_for("the program starting in the pane", || {
            let scan = target.runtime.viewport_scan(OUTCOME_DEADLINE).ok()?;
            let found = scan.foreground.filter(|found| found.pid != shell.pid)?;
            if Path::new(&tool()).file_name()? != found.name.as_str() {
                return None;
            }
            let pid = found.pid;
            let started_at = paneflow_peer::process_start_time(pid)?;
            Some(ProcessStamp { pid, started_at })
        })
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
            pane.restarts();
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
    pane.restarts();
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
    pane.restarts();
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
    pane.restarts();
    pane.launcher_takes_its_handoff();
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
    pane.loses_its_shell();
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
fn a_host_killed_once_it_answered_that_a_shell_did_not_start_leaves_the_program_to_the_next() {
    let mut pane = Pane::that_ran("first");
    pane.loses_its_shell();
    pane.before_the_write_of_a_failed_launch(|host| {
        host.persistence.spawn_exclusive(|| {
            std::thread::sleep(HELD_WRITE);
            Ok(())
        });
    });
    let refused = pane.restart();
    let on_disk = pane.words_on_disk();
    pane.is_killed_with_its_host_as_the_disk_stands();
    assert!(
        matches!(refused, Err(HostError::SpawnFailed { .. })),
        "{refused:?}"
    );
    pane.change(|manifest| manifest.launch.shell = tool());
    assert_eq!(
        (pane.resumed_by_the_next_host(), on_disk),
        (command("first"), saved("first", true))
    );
}

#[test]
fn a_host_killed_once_it_answered_that_a_restart_was_undone_leaves_the_program_to_the_next() {
    let mut pane = Pane::that_ran("first");
    let refused = pane.on_a_broken_disk(Pane::restart);
    let on_disk = pane.words_on_disk();
    pane.is_killed_with_its_host_as_the_disk_stands();
    assert!(matches!(refused, Err(HostError::Storage(_))), "{refused:?}");
    assert_eq!(
        (pane.resumed_by_the_next_host(), on_disk),
        (command("first"), saved("first", true))
    );
}

#[test]
fn a_host_lost_while_a_restart_waits_for_the_disk_leaves_the_program_to_the_next() {
    let pane = Pane::that_ran_before_a_host_with("first", super::tests::IMPATIENT_WITH_THE_DISK);
    pane.host().persistence.drain(OUTCOME_DEADLINE).unwrap();
    let start = held_until_released(pane.host());
    let (release_child, child_held) = std::sync::mpsc::channel::<()>();
    let child_held = Mutex::new(child_held);
    pane.host().set_barrier(Arc::new(move |point| {
        if point == Barrier::ChildNotStarted {
            let _ = child_held.lock().unwrap().recv_timeout(OUTCOME_DEADLINE);
        }
    }));
    let before = pane.summary().manifest.generation;
    let started = pane.restart().unwrap();
    assert!(started.pending_launch, "{started:?}");
    let path = crate::manifest::manifest_path(pane.home.path(), &pane.session);
    let generation_on_disk = || {
        crate::manifest::read_manifest(&path)
            .ok()
            .map(|saved| saved.generation)
    };
    assert_eq!(generation_on_disk(), Some(before));
    let mut lost_before_the_write = pane.as_a_crash_leaves_it();
    start.send(()).unwrap();
    wait_for("the record of the restart", || {
        (generation_on_disk()? != before).then_some(())
    });
    let mut lost_before_the_program = pane.as_a_crash_leaves_it();
    assert_eq!(
        [
            lost_before_the_write.resumed_by_the_next_host(),
            lost_before_the_program.resumed_by_the_next_host(),
        ],
        [command("first"), command("first")]
    );
    release_child.send(()).unwrap();
    assert!(
        pane.host()
            .launch_settles(&pane.session, Instant::now() + OUTCOME_DEADLINE)
    );
    assert!(pane.summary().live);
    assert_eq!(pane.command_the_launcher_receives(), command("first"));
}

#[test]
fn a_saved_session_with_fields_this_server_does_not_know_restarts_where_it_was() {
    let mut pane = Pane::that_ran("first");
    let path = crate::manifest::manifest_path(pane.home.path(), &pane.session);
    pane.host.take().unwrap().request_shutdown(true).unwrap();
    let mut saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    saved["launch"]["held_to_a_folder"] = true.into();
    saved["launch"]["folder"] = "elsewhere".into();
    let records = saved["program_resume"]["records"].as_array_mut().unwrap();
    assert_eq!(records.len(), 1);
    records[0]["held_to"] = serde_json::json!({"cwd": "elsewhere"});
    std::fs::write(&path, saved.to_string()).unwrap();
    pane.host = Some(open_host(pane.home.path(), pane.timings));

    let restarted = pane.restart().unwrap();
    assert_eq!(
        Path::new(&restarted.manifest.cwd),
        pane.home.path(),
        "{restarted:?}"
    );
    assert_eq!(pane.command_the_launcher_receives(), command("first"));
}

fn held_until_released(host: &SessionHost) -> std::sync::mpsc::Sender<()> {
    let (release, held) = std::sync::mpsc::channel::<()>();
    host.persistence.spawn_exclusive(move || {
        let _ = held.recv_timeout(OUTCOME_DEADLINE * 2);
        Ok(())
    });
    release
}

#[test]
fn a_program_of_a_session_taken_back_before_its_old_record_is_deleted_runs_again() {
    let pane = Pane::that_ran_before_a_host_with("first", IMPATIENT_WITH_THE_DISK);
    let host = pane.host();
    let (saved_with_its_pane, _) = host.record_to_save(&pane.session).unwrap();
    let ended = pane.summary().manifest;
    host.persistence.drain(OUTCOME_DEADLINE).unwrap();
    let release = held_until_released(host);
    host.trim_terminated_records_at(u64::MAX);
    assert!(host.inspect(&pane.session).is_err());
    host.take_back(saved_with_its_pane).unwrap();
    let back = pane.summary().manifest;
    assert_eq!(back.final_output, ended.final_output);
    assert!(back.updated_at_ms >= ended.updated_at_ms);
    assert!(pane.restart().unwrap().pending_launch);
    release.send(()).unwrap();
    assert!(host.launch_settles(&pane.session, Instant::now() + OUTCOME_DEADLINE));
    host.persistence.drain(OUTCOME_DEADLINE).unwrap();
    assert!(pane.summary().live, "{:?}", pane.summary());
    assert_eq!(pane.command_the_launcher_receives(), command("first"));
}

const SLOW_START: Duration = Duration::from_secs(11);
const SHARED_LIMIT: Duration = Duration::from_secs(20);
const _: () = assert!(
    SHARED_LIMIT.as_secs() < OUTCOME_DEADLINE.as_secs()
        && SLOW_START.as_secs() + SHARED_LIMIT.as_secs() > OUTCOME_DEADLINE.as_secs(),
    "a patient client must read an answer given within the limit, and miss one that adds a full write wait to the slow start"
);

fn a_full_write_wait_after_a_slow_start_outlasts_the_client() -> HostTimings {
    HostTimings {
        launch_admission_deadline: SLOW_START,
        launch_response_budget: SHARED_LIMIT,
        critical_write_deadline: SHARED_LIMIT,
        ..HostTimings::DEFAULT
    }
}

#[test]
fn a_client_reads_that_a_restart_refused_by_a_broken_disk_is_undone_and_not_saved_yet() {
    let mut pane = Pane::that_ran("first");
    let answer = pane.on_a_broken_disk(Pane::restart_through_a_patient_client);
    pane.host().persistence.drain(OUTCOME_DEADLINE).unwrap();
    let attempt = pane.summary().resume_attempt;
    let on_disk = pane.words_on_disk();
    assert_eq!(
        (pane.resumed_by_the_next_host(), on_disk),
        (command("first"), saved("first", true))
    );
    assert_eq!(attempt, None);
    let answer = answer.unwrap_err();
    assert!(
        answer.contains("the previous state is not saved yet"),
        "{answer}"
    );
}

#[test]
fn a_client_reads_why_a_shell_did_not_start_after_a_slow_restart_on_a_stalled_disk() {
    let mut pane = Pane::that_ran_before_a_host_with(
        "first",
        a_full_write_wait_after_a_slow_start_outlasts_the_client(),
    );
    pane.loses_its_shell();
    pane.host().persistence.drain(OUTCOME_DEADLINE).unwrap();
    let release = Arc::new(Mutex::new(None));
    let kept = Arc::clone(&release);
    let host = Arc::downgrade(pane.host());
    let session = pane.session.clone();
    pane.host().set_barrier(Arc::new(move |point| {
        let host = host.upgrade().unwrap();
        if point == Barrier::RestartChecked {
            std::thread::sleep(SLOW_START / 2);
            host.persistence.spawn_exclusive(|| {
                std::thread::sleep(SLOW_START / 2);
                Ok(())
            });
        } else if point == Barrier::ManifestPersist
            && matches!(
                host.inspect(&session).unwrap().manifest.lifecycle,
                SessionLifecycle::Failed { .. }
            )
        {
            *kept.lock().unwrap() = Some(held_until_released(&host));
        }
    }));
    let answer = pane.restart_through_a_patient_client();
    drop(release.lock().unwrap().take());
    pane.host().set_barrier(Arc::new(|_| {}));
    pane.host().persistence.drain(OUTCOME_DEADLINE).unwrap();
    let on_disk = pane.words_on_disk();
    pane.change(|manifest| manifest.launch.shell = tool());
    assert_eq!(
        (pane.resumed_by_the_next_host(), on_disk),
        (command("first"), saved("first", true))
    );
    let answer = answer.unwrap_err();
    assert!(answer.contains("this outcome is not saved yet"), "{answer}");
}

#[test]
fn other_windows_learn_that_a_shell_did_not_start_before_the_disk_takes_it() {
    let pane = Pane::that_ran("first");
    pane.loses_its_shell();
    pane.host().persistence.drain(OUTCOME_DEADLINE).unwrap();
    let release = Arc::new(Mutex::new(None));
    let kept = Arc::clone(&release);
    pane.before_the_write_of_a_failed_launch(move |host| {
        *kept.lock().unwrap() = Some(held_until_released(host));
    });
    let window = pane.host().follow_agents();
    let answer = std::thread::scope(|scope| {
        let restart = scope.spawn(|| pane.restart());
        wait_for("the other window learning of the failure", || {
            let frame = window.frames.recv_timeout(Duration::from_millis(25)).ok()?;
            frame.to_string().contains("\"failed\"").then_some(())
        });
        drop(wait_for("the write being held", || {
            release.lock().unwrap().take()
        }));
        restart.join().unwrap()
    });
    pane.host().unsubscribe_agents(window.id);
    assert!(
        matches!(&answer, Err(HostError::SpawnFailed { reason, .. }) if !reason.contains("not saved yet")),
        "{answer:?}"
    );
}

fn a_pane_running(word: &str, timings: HostTimings) -> Pane {
    let pane = Pane::that_ran_before_a_host_with(word, timings);
    pane.restarts();
    pane.launcher_reports_start();
    pane.type_a_key();
    pane.host().persistence.drain(OUTCOME_DEADLINE).unwrap();
    assert_eq!(pane.words_on_disk(), saved(word, true));
    pane
}

#[test]
fn a_host_killed_once_it_confirmed_a_stop_leaves_the_program_stopped() {
    let mut pane = a_pane_running("first", UNHURRIED);
    let host = Arc::downgrade(pane.host());
    let held = AtomicBool::new(false);
    pane.host().set_barrier(Arc::new(move |point| {
        if point == Barrier::ManifestPersist && !held.swap(true, Ordering::AcqRel) {
            host.upgrade().unwrap().persistence.spawn_exclusive(|| {
                std::thread::sleep(HELD_WRITE);
                Ok(())
            });
        }
    }));
    let stopped = pane.host().stop(&pane.session, None).unwrap();
    pane.is_killed_with_its_host_as_the_disk_stands();
    assert_eq!(stopped.durability_error, None);
    assert_eq!(
        (pane.resumed_by_the_next_host(), pane.words_on_disk()),
        (None, SavedWords::new())
    );
}

fn a_stop_between_the_admission_of_a_program_and_its_record(
    learn_of_the_program: impl FnOnce(&Arc<SessionHost>, &SessionId, ProcessStamp) + Send,
) -> (Resumed, SavedWords) {
    let mut pane = a_pane_running(
        "first",
        HostTimings {
            resume_exit_grace: OUTCOME_DEADLINE * 4,
            ..UNHURRIED
        },
    );
    let program = pane.starts_a_program();
    let (admitted, admission) = std::sync::mpsc::channel::<()>();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(held);
    pane.host().set_barrier(Arc::new(move |point| {
        if point == Barrier::ProgramAdmitted {
            let _ = admitted.send(());
            let _ = held.lock().unwrap().recv_timeout(OUTCOME_DEADLINE);
        }
    }));
    let stopped = std::thread::scope(|scope| {
        let learning = scope.spawn(|| learn_of_the_program(pane.host(), &pane.session, program));
        admission.recv_timeout(OUTCOME_DEADLINE).unwrap();
        let stopped = pane.host().stop(&pane.session, None);
        release.send(()).unwrap();
        learning.join().unwrap();
        stopped.unwrap()
    });
    assert_eq!(stopped.durability_error, None);
    pane.is_killed_with_its_host_as_the_disk_stands();
    let on_disk = pane.words_on_disk();
    (pane.resumed_by_the_next_host(), on_disk)
}

fn a_pane_running_two_programs() -> (Pane, Program, Program) {
    let pane = Pane::with_timings(
        "first",
        HostTimings {
            viewport_scan_interval: OUTCOME_DEADLINE * 120,
            ..UNHURRIED
        },
    );
    pane.host().restart(&pane.session, None).unwrap();
    pane.change(|manifest| {
        let _ = manifest.program_resume.discard_all();
    });
    let first = Program::start();
    let second = Program::start();
    pane.report(first.stamp, &[], "first");
    pane.report(second.stamp, &[], "second");
    pane.host().publish_resume_changes();
    (pane, first, second)
}

fn shows_in_front(pane: &Pane, pid: Option<u32>) {
    shows_in_front_below(pane, pid, &[]);
}

fn shows_in_front_below(pane: &Pane, pid: Option<u32>, wrappers: &[u32]) {
    let target = pane.host().live_scan_targets().remove(0);
    pane.host()
        .commit_scan(&target, wrappers, |manifest| {
            manifest.facts.foreground = pid.map(|pid| crate::pane_facts::ForegroundProcess {
                pid,
                name: "program".into(),
                argv0: None,
                cwd: None,
            });
        })
        .unwrap();
    pane.host().publish_resume_changes();
}

fn chosen_in(rows: impl IntoIterator<Item = (bool, u32)>) -> Vec<u32> {
    rows.into_iter()
        .filter_map(|(chosen, pid)| chosen.then_some(pid))
        .collect()
}

fn listed_choice(pane: &Pane) -> Vec<u32> {
    let rows = pane.host().resume_records(Some(&pane.session)).unwrap();
    let listed = chosen_in(
        rows.iter()
            .map(|row| (row.summary.chosen, row.summary.owner.pid)),
    );
    let offered: Vec<u32> = pane
        .summary()
        .resume_candidate
        .iter()
        .map(|candidate| candidate.owner_pid)
        .collect();
    assert_eq!(listed, offered);
    listed
}

fn told_choice(pane: &Pane) -> (Vec<u32>, String) {
    let told = pane
        .host()
        .program_feed(&pane.session)
        .and_then(|feed| feed.resume)
        .unwrap();
    let chosen = chosen_in(told.records.iter().map(|row| (row.chosen, row.owner.pid)));
    let reason = serde_json::to_value(told.reason).unwrap();
    (chosen, reason.as_str().unwrap().to_owned())
}

#[test]
fn the_program_in_front_is_the_one_a_restart_resumes_after_its_host_is_gone() {
    let (mut pane, first, _second) = a_pane_running_two_programs();
    shows_in_front(&pane, Some(first.stamp.pid));
    assert_eq!(listed_choice(&pane), [first.stamp.pid]);
    pane.lose_its_host();
    assert_eq!(listed_choice(&pane), [first.stamp.pid]);
    let resumed = pane.restart().unwrap();
    let record = resumed.resume_attempt.unwrap().record.unwrap();
    let held = resumed.manifest.program_resume.get(record).unwrap();
    assert_eq!(held.argv, argv("first"));
}

#[test]
fn a_program_that_dies_with_its_pane_is_still_the_one_that_was_in_front() {
    let (mut pane, mut first, _second) = a_pane_running_two_programs();
    let pid = first.stamp.pid;
    shows_in_front(&pane, Some(pid));
    first.child.kill().unwrap();
    first.child.wait().unwrap();
    shows_in_front(&pane, None);
    assert_eq!(listed_choice(&pane), [pid]);
    pane.lose_its_host();
    assert_eq!(listed_choice(&pane), [pid]);
}

#[test]
fn a_program_that_comes_to_the_front_is_told_as_the_chosen_one() {
    let (pane, first, second) = a_pane_running_two_programs();
    let (first, second) = (first.stamp.pid, second.stamp.pid);
    for (front, chosen) in [
        (Some(first), first),
        (Some(second), second),
        (Some(first), first),
        (None, second),
    ] {
        shows_in_front(&pane, front);
        assert_eq!(listed_choice(&pane), [chosen]);
        assert_eq!(told_choice(&pane), (vec![chosen], "foreground".to_owned()));
    }
    let batch = || pane.host().program_feed(&pane.session).unwrap().batch;
    let told = batch();
    shows_in_front(&pane, Some(second));
    assert_eq!(batch(), told, "the choice did not move");
}

#[test]
fn a_program_detected_during_a_stop_stays_stopped_after_the_host_is_killed() {
    let after = a_stop_between_the_admission_of_a_program_and_its_record(|host, _, program| {
        let target = host.live_scan_targets().remove(0);
        host.detect_foreground_programs(
            &target,
            &[crate::runtime_observer::ForegroundCommand {
                pid: program.pid,
                started_at: program.started_at,
                argv: argv("third"),
            }],
        );
    });
    assert_eq!(after, (None, SavedWords::new()));
}

#[test]
fn a_program_reported_during_a_stop_stays_stopped_after_the_host_is_killed() {
    let after =
        a_stop_between_the_admission_of_a_program_and_its_record(|host, session, program| {
            let token = crate::program_resume::PaneToken::generate().unwrap();
            let report = Report {
                pid: program.pid,
                time: now_ms() / 1000,
                action: Action::Argv(argv("second")),
                cwd: None,
            };
            let body = paneflow_program_resume::signed_body(&report, token.token());
            let (manifest, durability, runtime) = {
                let sessions = host.lock_sessions();
                let record = &sessions[session];
                (
                    Arc::clone(&record.manifest),
                    Arc::clone(&record.durability),
                    record.runtime.clone().unwrap(),
                )
            };
            let generation = runtime.generation();
            let origin = resume::pane_origin(&runtime, String::new(), None).unwrap();
            host.ingest_program_resume(
                &manifest,
                &durability,
                generation,
                &token,
                crate::program_resume::ReportSequence {
                    content: format!("7577;{body}").into_bytes(),
                    truncated: false,
                    origin,
                },
            );
        });
    assert_eq!(after, (None, SavedWords::new()));
}

#[test]
fn a_client_reads_that_a_stop_on_a_stalled_disk_is_not_saved_yet() {
    let pane = a_pane_running(
        "first",
        HostTimings {
            stop_action_budget: OUTCOME_DEADLINE / 3,
            ..HostTimings::DEFAULT
        },
    );
    let release = held_until_released(pane.host());
    let answer = pane.ask_patiently("session.stop", serde_json::json!({"session": pane.session}));
    release.send(()).unwrap();
    pane.host().persistence.drain(OUTCOME_DEADLINE).unwrap();
    let unsaved = answer.unwrap().durability_error.unwrap_or_default();
    assert!(unsaved.contains("not saved yet"), "{unsaved:?}");
    assert_eq!(
        (pane.summary().durability_error, pane.words_on_disk()),
        (None, SavedWords::new())
    );
}

#[test]
fn a_stop_that_outlives_its_answer_still_forgets_the_program() {
    let pane = a_pane_running(
        "first",
        HostTimings {
            stop_action_budget: Duration::from_secs(1),
            ..HostTimings::DEFAULT
        },
    );
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(held);
    pane.host().set_barrier(Arc::new(move |point| {
        if point == Barrier::StopCommit {
            let _ = held.lock().unwrap().recv_timeout(OUTCOME_DEADLINE);
        }
    }));
    let answer = pane.host().stop(&pane.session, None);
    assert!(
        matches!(answer, Err(HostError::OwnershipUnresolved { .. })),
        "{answer:?}"
    );
    release.send(()).unwrap();
    wait_for("the program being forgotten on disk", || {
        pane.words_on_disk().is_empty().then_some(())
    });
}

#[test]
fn a_client_reads_that_a_slow_restart_worked_while_the_disk_is_stalled() {
    let pane = Pane::that_ran_before_a_host_with(
        "first",
        HostTimings {
            critical_write_deadline: OUTCOME_DEADLINE * 4,
            ..HostTimings::DEFAULT
        },
    );
    let release = Arc::new(Mutex::new(None));
    let kept = Arc::clone(&release);
    let host = Arc::downgrade(pane.host());
    let session = pane.session.clone();
    pane.host().set_barrier(Arc::new(move |point| {
        if point == Barrier::LaunchCommit {
            let host = host.upgrade().unwrap();
            let attempt = host.inspect(&session).unwrap().resume_attempt.unwrap();
            host.resume_attempt(
                &session,
                &attempt.attempt.unwrap(),
                ReportedAttempt::Started {
                    pid: pane_shell().pid,
                },
            )
            .unwrap();
            *kept.lock().unwrap() = Some(held_until_released(&host));
        }
    }));
    let answer = pane.restart_through_a_patient_client();
    drop(release.lock().unwrap().take());
    let answer = answer.unwrap();
    assert!(answer.live, "{answer:?}");
    pane.host().persistence.drain(OUTCOME_DEADLINE).unwrap();
    assert_eq!(pane.words_on_disk(), saved("first", false));
}

#[test]
fn a_client_reads_whether_a_launch_that_failed_late_is_saved() {
    let pane = Pane::that_ran_before_a_host_with(
        "first",
        HostTimings {
            launch_response_budget: Duration::ZERO,
            ..HostTimings::DEFAULT
        },
    );
    pane.loses_its_shell();
    pane.change(|manifest| {
        manifest
            .launch
            .env
            .insert("PANEFLOW_TEST_SPAWN_DELAY_MS".into(), "500".into());
    });
    let release = Arc::new(Mutex::new(None));
    let kept = Arc::clone(&release);
    pane.before_the_write_of_a_failed_launch(move |host| {
        kept.lock()
            .unwrap()
            .get_or_insert_with(|| held_until_released(host));
    });
    let pending = pane.restart();
    assert!(
        pending.as_ref().is_ok_and(|started| started.pending_launch),
        "{pending:?}"
    );
    let release = wait_for("the write of the failure being held", || {
        release.lock().unwrap().take()
    });
    let shown = || {
        let summary = pane.ask(|client| client.inspect(&pane.session)).unwrap();
        match summary.reconnection(pane.host().instance()) {
            SessionReconnection::Failed { reason } => reason,
            other => panic!("the launch did not fail: {other:?}"),
        }
    };
    let while_held = shown();
    pane.host().set_barrier(Arc::new(|_| {}));
    release.send(()).unwrap();
    pane.host().persistence.drain(OUTCOME_DEADLINE).unwrap();
    let once_saved = shown();
    assert!(while_held.contains("not saved yet"), "{while_held}");
    assert!(!once_saved.contains("not saved yet"), "{once_saved}");
}

#[test]
fn a_relaunch_drops_the_attempt_no_launcher_can_close_so_a_later_program_is_resumed() {
    let mut pane = Pane::that_ran("first");
    pane.restarts();
    assert_eq!(pane.words_on_disk(), saved("first", false));
    pane.launcher_takes_its_handoff();
    assert_eq!(pane.resumed_by_the_next_host(), None);
    let on_disk = pane.words_on_disk();
    let later = Program::start();
    pane.detect(later.stamp, "third");
    assert_eq!(
        (pane.resumed_by_the_next_host(), on_disk),
        (command("third"), SavedWords::new())
    );
}

fn resumed_after_a_stop_during_a_restart(
    before_the_commit: impl Fn(&Arc<SessionHost>, &SessionId) + Send + Sync + 'static,
    stop: impl FnOnce(Arc<SessionHost>, SessionId) + Send + 'static,
) -> Resumed {
    let mut pane = Pane::that_ran("first");
    let (held, reached) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let released = Mutex::new(released);
    let (watched, session) = (Arc::downgrade(pane.host()), pane.session.clone());
    pane.host().set_barrier(Arc::new(move |point| {
        if point == Barrier::LaunchCommit {
            before_the_commit(&watched.upgrade().unwrap(), &session);
            let _ = held.send(());
            let _ = released.lock().unwrap().recv_timeout(OUTCOME_DEADLINE);
        }
    }));
    let request = pane.restart_request();
    let (host, session) = (Arc::clone(pane.host()), pane.session.clone());
    let restart = std::thread::spawn(move || host.restart_with(&session, None, request.as_ref()));
    reached.recv_timeout(OUTCOME_DEADLINE).unwrap();
    let (host, session) = (Arc::clone(pane.host()), pane.session.clone());
    let stopping = std::thread::spawn(move || stop(host, session));
    wait_for("the server stop cancelling the launch", || {
        let cancelled = pane
            .host()
            .lock_sessions()
            .get(&pane.session)
            .and_then(|record| record.launch.as_ref()?.cancelled);
        (cancelled.is_some() && pane.host().is_shutting_down()).then_some(())
    });
    drop(release);
    stopping.join().unwrap();
    let _ = restart.join().unwrap();
    pane.resumed_by_the_next_host()
}

fn stop_the_server(host: Arc<SessionHost>, _: SessionId) {
    host.shut_down(true, true).unwrap();
}

#[test]
fn a_server_stopped_while_a_pane_restarts_resumes_its_program_next_time() {
    assert_eq!(
        resumed_after_a_stop_during_a_restart(|_, _| {}, stop_the_server),
        command("first")
    );
}

#[test]
fn a_server_stopped_before_a_restarted_pane_ran_its_program_resumes_it_next_time() {
    let mut pane = Pane::that_ran("first");
    pane.restarts();
    pane.host().shut_down(true, true).unwrap();
    assert_eq!(pane.resumed_by_the_next_host(), command("first"));
}

fn resumed_after_a_kill_before_the_stop_is_saved(launcher_ran: bool) -> Resumed {
    let mut pane = Pane::that_ran("first");
    pane.restarts();
    if launcher_ran {
        pane.launcher_takes_its_handoff();
    }
    let record = crate::manifest::manifest_path(pane.home.path(), &pane.session);
    let session_dir = pane.host().session_data_dir(&pane.session);
    let on_disk = move || {
        let handoffs: Vec<_> = std::fs::read_dir(&session_dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                crate::resume_launch::is_handoff_file(path.file_name().unwrap().to_str().unwrap())
            })
            .collect();
        handoffs
            .into_iter()
            .chain([record.clone()])
            .map(|path| (path.clone(), std::fs::read(path).unwrap()))
            .collect::<Vec<_>>()
    };
    let killed_at = Arc::new(Mutex::new(None));
    let (seen, host, session) = (
        Arc::clone(&killed_at),
        Arc::downgrade(pane.host()),
        pane.session.clone(),
    );
    pane.host().set_barrier(Arc::new(move |point| {
        let ended = || {
            let host = host.upgrade().unwrap();
            matches!(
                host.inspect(&session).unwrap().manifest.lifecycle,
                SessionLifecycle::Exited { .. }
            )
        };
        if point == Barrier::ManifestPersist && ended() {
            seen.lock().unwrap().get_or_insert_with(&on_disk);
        }
    }));
    pane.host.take().unwrap().shut_down(true, true).unwrap();
    for (path, bytes) in killed_at.lock().unwrap().take().unwrap() {
        std::fs::write(path, bytes).unwrap();
    }
    pane.host = Some(open_host(pane.home.path(), pane.timings));
    pane.restarts();
    pane.command_the_launcher_receives()
}

#[test]
fn a_server_killed_before_it_saves_a_stop_resumes_only_a_program_that_never_ran() {
    assert_eq!(
        (
            resumed_after_a_kill_before_the_stop_is_saved(false),
            resumed_after_a_kill_before_the_stop_is_saved(true)
        ),
        (command("first"), None)
    );
}

#[test]
fn a_launcher_that_takes_its_handoff_while_the_next_server_starts_is_not_run_twice() {
    let mut pane = Pane::that_ran("first");
    pane.restarts();
    let mut manifest = pane.summary().manifest;
    let session_dir = pane.host().session_data_dir(&pane.session);
    let closed = super::resume::close_untaken_attempts(&mut manifest, &session_dir);
    pane.change(|saved| saved.program_resume = manifest.program_resume.clone());
    assert_eq!(pane.words_on_disk(), saved("first", true));
    pane.launcher_takes_its_handoff();
    for attempt in &closed {
        pane.host().withdraw_untaken_handoff(attempt);
    }
    assert_eq!(pane.words_on_disk(), saved("first", false));
    assert_eq!(pane.resumed_by_the_next_host(), None);
}

#[test]
fn a_program_that_may_have_started_before_the_server_stopped_is_not_run_twice() {
    let taken = {
        let mut pane = Pane::that_ran("first");
        pane.restarts();
        pane.launcher_takes_its_handoff();
        pane.host().shut_down(true, true).unwrap();
        pane.resumed_by_the_next_host()
    };
    let announced = resumed_after_a_stop_during_a_restart(
        |host, session| {
            let session_dir = host.session_data_dir(session);
            let attempt = host.inspect(session).unwrap().resume_attempt.unwrap();
            let handoff =
                crate::resume_launch::handoff_path(&session_dir, attempt.attempt.as_ref().unwrap());
            wait_for("the removal of the handoff", || {
                crate::resume_launch::remove_handoffs_except(&session_dir, None);
                (!crate::session_data::holds_file(&handoff)).then_some(())
            });
            host.resume_attempt(
                session,
                &attempt.attempt.unwrap(),
                ReportedAttempt::Started {
                    pid: pane_shell().pid,
                },
            )
            .unwrap();
        },
        stop_the_server,
    );
    assert_eq!((taken, announced), (None, None));
}

#[test]
fn a_pane_stopped_while_it_restarts_forgets_its_program_even_as_the_server_stops() {
    let resumed = resumed_after_a_stop_during_a_restart(
        |_, _| {},
        |host, session| {
            let asked = host.stop(&session, None);
            assert!(
                matches!(asked, Err(HostError::LaunchPending(_))),
                "{asked:?}"
            );
            stop_the_server(host, session);
        },
    );
    assert_eq!(resumed, None);
}

#[test]
fn of_two_restarts_checked_together_the_refused_one_leaves_the_other_its_program() {
    let mut pane = Pane::that_ran("first");
    pane.change(|manifest| {
        manifest
            .launch
            .env
            .insert("PANEFLOW_TEST_SPAWN_DELAY_MS".into(), "1500".into());
    });
    let request = pane.restart_request().unwrap();
    let before = pane.summary().manifest.generation;
    let other = Arc::new(Mutex::new(None));
    let started = Arc::clone(&other);
    let host = Arc::downgrade(pane.host());
    let session = pane.session.clone();
    let once = AtomicBool::new(false);
    pane.host().set_barrier(Arc::new(move |point| {
        if point != Barrier::RestartChecked || once.swap(true, Ordering::AcqRel) {
            return;
        }
        let host = host.upgrade().unwrap();
        let restart = {
            let (host, session, request) = (Arc::clone(&host), session.clone(), request.clone());
            std::thread::spawn(move || host.restart_with(&session, None, Some(&request)))
        };
        wait_for("the other restart being recorded", || {
            (host.inspect(&session).unwrap().manifest.generation != before).then_some(())
        });
        *started.lock().unwrap() = Some(restart);
    }));
    let refused = pane.restart();
    assert!(
        matches!(refused, Err(HostError::GenerationMismatch { .. })),
        "{refused:?}"
    );
    let other = other.lock().unwrap().take().unwrap();
    let accepted = other.join().unwrap().unwrap();
    pane.host().set_barrier(Arc::new(|_| {}));
    let program_came_back = pane.launcher_prints("first");
    let attempt = accepted.resume_attempt.unwrap().attempt.unwrap();
    let own_file =
        crate::resume_launch::handoff_path(&pane.host().session_data_dir(&pane.session), &attempt);
    assert_eq!((program_came_back, pane.handoffs()), (true, vec![own_file]));
    pane.launcher_reports_start();
    pane.type_a_key();
    assert_eq!(pane.resumed_by_the_next_host(), command("first"));
}

#[test]
fn a_restart_refused_after_its_plan_removes_its_file_and_the_next_one_resumes_the_program() {
    let pane = Pane::with_timings(
        "first",
        HostTimings {
            launch_admission_deadline: Duration::ZERO,
            ..HostTimings::DEFAULT
        },
    );
    let stuck = fill_every_launch_slot(pane.host());
    let refused = pane.restart();
    assert!(matches!(refused, Err(HostError::Busy(_))), "{refused:?}");
    let left_behind = pane.handoffs();
    pane.host()
        .lock_sessions()
        .retain(|session, _| !stuck.contains(session));
    pane.restarts();
    assert_eq!(
        (pane.launcher_prints("first"), left_behind),
        (true, Vec::new())
    );
}

#[test]
fn a_start_notice_before_the_launch_is_recorded_is_what_the_next_host_resumes() {
    let mut pane = Pane::that_ran("first");
    let notice = pane.restart_with_a_step_before_its_commit(|host, session, attempt| {
        host.resume_attempt(
            session,
            attempt,
            ReportedAttempt::Started {
                pid: pane_shell().pid,
            },
        )
        .map(|report| report.outcome)
    });
    let attempt = pane.summary().resume_attempt.unwrap();
    let started = pane.started_program().pid;
    pane.type_a_key();
    let on_disk = pane.words_on_disk();
    assert_eq!(
        (pane.resumed_by_the_next_host(), on_disk),
        (command("first"), saved("first", true)),
        "the notice was answered {notice:?}"
    );
    assert_eq!(
        (attempt.outcome, attempt.pid),
        (AttemptOutcome::Started, Some(started))
    );
    assert_eq!(notice.unwrap(), AttemptOutcome::Prepared);
}

#[test]
fn an_early_start_notice_gives_a_pane_only_what_a_later_one_would() {
    let placed = |pid: u32| {
        move |host: &Arc<SessionHost>, session: &SessionId, attempt: &AttemptId, _| {
            host.resume_attempt(session, attempt, ReportedAttempt::Started { pid })
                .is_ok()
        }
    };
    let unplaced = |pid: Option<u32>, caller: Option<ProcessStamp>| {
        move |host: &Arc<SessionHost>,
              session: &SessionId,
              attempt: &AttemptId,
              shell: ProcessStamp| {
            host.resume_start_from_unplaced_caller(
                session,
                attempt,
                pid.unwrap_or(shell.pid),
                caller.unwrap_or(shell),
            )
            .is_some()
        }
    };
    type Notice =
        Box<dyn Fn(&Arc<SessionHost>, &SessionId, &AttemptId, ProcessStamp) -> bool + Send + Sync>;
    let outsider = Program::start();
    let reused = ProcessStamp {
        started_at: outsider.stamp.started_at + 1,
        ..outsider.stamp
    };
    let cases: [(&str, Notice, AttemptOutcome); 5] = [
        (
            "a pane names a process outside of it",
            Box::new(placed(outsider.stamp.pid)),
            AttemptOutcome::Prepared,
        ),
        (
            "an unplaced caller outside of the pane names its shell",
            Box::new(unplaced(None, Some(outsider.stamp))),
            AttemptOutcome::Prepared,
        ),
        (
            "an unplaced caller whose process number was reused names the shell",
            Box::new(unplaced(None, Some(reused))),
            AttemptOutcome::Prepared,
        ),
        (
            "an unplaced caller of the pane names a process outside of it",
            Box::new(unplaced(Some(outsider.stamp.pid), None)),
            AttemptOutcome::Prepared,
        ),
        (
            "an unplaced caller of the pane names its shell",
            Box::new(unplaced(None, None)),
            AttemptOutcome::Started,
        ),
    ];
    for (case, notice, outcome) in cases {
        let pane = Pane::that_ran("first");
        let held = pane.restart_with_a_step_before_its_commit(move |host, session, attempt| {
            let shell = pane_shell();
            let unknown = AttemptId::from_bytes([9; 16]);
            assert!(!notice(host, session, &unknown, shell));
            notice(host, session, attempt, shell)
        });
        let seen = pane.summary();
        assert_eq!(
            (held, seen.resume_attempt.unwrap().outcome),
            (true, outcome),
            "{case}"
        );
        assert_eq!(
            seen.manifest.program_resume.records()[0].owner == pane.started_program(),
            outcome == AttemptOutcome::Started,
            "{case}"
        );
        if outcome == AttemptOutcome::Prepared {
            pane.launcher_reports_start();
        }
    }
}

#[cfg(windows)]
#[test]
fn a_start_notice_sent_long_before_the_launch_is_recorded_is_what_the_next_host_resumes() {
    let mut pane = Pane::that_ran("first");
    let launcher = pane.home.path().join("launcher.ps1");
    std::fs::write(&launcher, LAUNCHER_THAT_LEAVES_BEFORE_ITS_ANSWER).unwrap();
    let powershell = PathBuf::from(std::env::var("SystemRoot").unwrap())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    pane.change(|manifest| {
        manifest.launch.shell = powershell.display().to_string();
        let script = format!(
            "& ([scriptblock]::Create([IO.File]::ReadAllText('{}'))) '{}' 'first'",
            launcher.display(),
            tool()
        );
        manifest.launch.args = ["-NoLogo", "-NoExit", "-Command", &script]
            .map(str::to_owned)
            .to_vec();
    });
    let server =
        crate::server::ServerHandle::spawn(Arc::clone(pane.host()), endpoint(pane.home.path()))
            .unwrap();
    let held = pane.restart_with_a_step_before_its_commit(|host, session, _| {
        let deadline = Instant::now() + OUTCOME_DEADLINE;
        loop {
            let held = host.lock_sessions()[session]
                .launch
                .as_ref()
                .is_some_and(|launch| launch.early_start.is_some());
            if held || Instant::now() >= deadline {
                return held;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    });
    let attempt = pane.summary().resume_attempt.unwrap();
    pane.type_a_key();
    let on_disk = pane.words_on_disk();
    drop(server);
    assert_eq!(
        (pane.resumed_by_the_next_host(), on_disk),
        (command("first"), saved("first", true)),
        "the notice was held: {held}"
    );
    assert_eq!(attempt.outcome, AttemptOutcome::Started);
}

#[cfg(windows)]
const LAUNCHER_THAT_LEAVES_BEFORE_ITS_ANSWER: &str = r#"param($tool, $word)
$start = New-Object Diagnostics.ProcessStartInfo($tool, $word)
$start.UseShellExecute = $false
$program = [Diagnostics.Process]::Start($start)
$handoff = Get-ChildItem $env:PANEFLOW_SESSION_DIR -Filter 'resume-*.handoff'
$attempt = $handoff.BaseName.Substring(7)
$body = @{ method = 'session.resume_attempt'; payload = @{ session = $env:PANEFLOW_SESSION_ID; attempt = $attempt; outcome = 'started'; pid = $program.Id } } | ConvertTo-Json -Compress
$request = "POST /api/call HTTP/1.1`r`nHost: paneflow`r`nContent-Type: application/json`r`nContent-Length: $($body.Length)`r`nConnection: close`r`n`r`n$body"
$pipe = New-Object IO.Pipes.NamedPipeClientStream('.', $env:PANEFLOW_HOST_ENDPOINT.Substring(9), 'InOut')
$pipe.Connect(20000)
$bytes = [Text.Encoding]::ASCII.GetBytes($request)
$pipe.Write($bytes, 0, $bytes.Length)
$pipe.Flush()
Start-Sleep -Milliseconds 350
$pipe.Dispose()
"#;

fn fill_every_launch_slot(host: &SessionHost) -> Vec<SessionId> {
    let mut sessions = host.lock_sessions();
    let settled = sessions
        .values()
        .next()
        .unwrap()
        .manifest
        .lock()
        .unwrap()
        .clone();
    (0..MAX_PENDING_LAUNCHES)
        .map(|index| {
            let session = SessionId::new();
            let mut manifest = settled.clone();
            manifest.session = session.clone();
            let mut record = SessionRecord::fresh(Arc::new(Mutex::new(manifest)));
            record.launch = Some(PendingLaunch {
                operation: u64::MAX - index as u64,
                generation: SessionGeneration::FIRST,
                cancel: None,
                cancelled: None,
                fallback_owner: None,
                early_start: None,
                child: LaunchChild::Starting(None),
                replaced_leader: None,
                late_restore: false,
                replaces_restore: false,
            });
            sessions.insert(session.clone(), record);
            session
        })
        .collect()
}

fn pane_shell() -> ProcessStamp {
    #[cfg(windows)]
    let shells: Vec<u32> = crate::process::windows_process_entries_named()
        .unwrap()
        .into_iter()
        .filter(|entry| entry.parent_pid == std::process::id())
        .filter(|entry| entry.name.eq_ignore_ascii_case("cmd.exe"))
        .map(|entry| entry.pid)
        .collect();
    #[cfg(unix)]
    let shells: Vec<u32> = crate::process::unix_process_entries()
        .unwrap()
        .into_iter()
        .filter(|(_, parent, _)| *parent == std::process::id())
        .map(|(process, _, _)| process.pid)
        .collect();
    shells
        .into_iter()
        .filter_map(|pid| {
            Some(ProcessStamp {
                pid,
                started_at: paneflow_peer::process_start_time(pid)?,
            })
        })
        .max_by_key(|shell| shell.started_at)
        .unwrap()
}
