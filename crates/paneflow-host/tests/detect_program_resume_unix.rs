#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(unix)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use paneflow_host::host::ResumeRequest;
use paneflow_host::manifest::{manifest_path, read_manifest};
use paneflow_host::{ClientHello, CreateSession, HostClient, SessionId, SessionSummary};
use paneflow_program_resume::rules::{Fact, ParentKind};
use paneflow_program_resume::{Record, RecordId, RecordSource};

use crate::resumed::accepted_resume;

const OUTCOME_DEADLINE: Duration = Duration::from_secs(60);
const WAITING_SCRIPT: &str = "waiting-script";

fn built(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_paneflow-server"))
        .parent()
        .unwrap()
        .join(name);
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

fn kill_process(pid: u32) {
    let pid = libc::pid_t::try_from(pid).unwrap();
    let _ = unsafe { libc::kill(pid, libc::SIGKILL) };
}

struct Bench {
    program: &'static str,
    home: PathBuf,
    _state: tempfile::TempDir,
    _outside: tempfile::TempDir,
    helpers: PathBuf,
    tools: PathBuf,
    installed: PathBuf,
    work: PathBuf,
    host: Option<std::process::Child>,
}

impl Bench {
    fn new(program: &'static str) -> Self {
        let state = tempfile::tempdir().unwrap();
        let home = state.path().to_path_buf();
        Self::with_home(program, state, home)
    }

    fn with_home_behind_a_symlink(program: &'static str) -> Self {
        let state = tempfile::tempdir().unwrap();
        let real = state.path().join("real");
        let home = state.path().join("home");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &home).unwrap();
        Self::with_home(program, state, home)
    }

    fn with_home(program: &'static str, state: tempfile::TempDir, home: PathBuf) -> Self {
        let helpers = home
            .join("cache")
            .join("bin")
            .join(paneflow_host::helpers::HELPER_VERSION);
        std::fs::create_dir_all(&helpers).unwrap();
        for name in ["paneflow-resume", "paneflow-ai-hook"] {
            std::fs::copy(built(name), helpers.join(name)).unwrap();
        }
        std::fs::copy(built("paneflow-shim"), helpers.join(program)).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let tools = outside.path().join("tools");
        let work = outside.path().join("work");
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::copy(
            env!("CARGO_BIN_EXE_paneflow-session-fixture"),
            tools.join(program),
        )
        .unwrap();
        std::fs::write(home.join("paneflow.json"), "{}").unwrap();
        let installed = tools.join(program);
        let mut bench = Self {
            program,
            home,
            _state: state,
            _outside: outside,
            helpers,
            tools,
            installed,
            work,
            host: None,
        };
        bench.start_host();
        bench
    }

    fn behind_a_wrapper_script(program: &'static str) -> Self {
        let mut bench = Self::new(program);
        let real = bench.move_the_program_aside();
        bench.write_waiting_script(&format!("exec '{}' \"$@\"", real.display()));
        bench.installed = real;
        bench
    }

    fn behind_a_script_that_installs_over_itself(program: &'static str) -> Self {
        let bench = Self::new(program);
        let real = bench.move_the_program_aside();
        bench.write_waiting_script(&format!(
            "mv '{}' \"$0\"\nexec \"$0\" \"$@\"",
            real.display()
        ));
        bench
    }

    fn move_the_program_aside(&self) -> PathBuf {
        let real = self.tools.join("downloaded").join(self.program);
        std::fs::create_dir(real.parent().unwrap()).unwrap();
        std::fs::rename(self.tools.join(self.program), &real).unwrap();
        real
    }

    fn write_waiting_script(&self, start_the_program: &str) {
        let script = self.tools.join(self.program);
        std::fs::write(
            &script,
            format!(
                "#!/bin/bash\nif [ ! -e '{}' ]; then\nprintf '\\033]7501;state=idle:app={WAITING_SCRIPT}\\007'\nread -r _\nfi\n{start_the_program}\n",
                self.script_release().display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    }

    fn release_the_script_after_a_scan_read_it(&self, session: &SessionId, folder: &Path) {
        self.summary_until(
            session,
            "a scan reading the job of the waiting script",
            |summary| {
                summary
                    .manifest
                    .declared_status
                    .as_ref()
                    .is_some_and(|status| status.app == WAITING_SCRIPT)
            },
        );
        std::fs::write(self.script_release(), "").unwrap();
        self.type_line(session, "go");
        self.started(folder);
        self.type_line(session, "typed after the exec");
    }

    fn script_release(&self) -> PathBuf {
        self.work.join("released")
    }

    fn start_host(&mut self) {
        let process = std::process::Command::new(env!("CARGO_BIN_EXE_paneflow-server"))
            .arg("--home")
            .arg(&self.home)
            .arg("serve")
            .env("HOME", &self.home)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        self.host = Some(process);
    }

    fn kill_host(&mut self) {
        let mut process = self.host.take().unwrap();
        kill_process(process.id());
        process.wait().unwrap();
    }

    fn client(&self) -> HostClient {
        let endpoint = paneflow_host::endpoint::host_endpoint_path(&self.home);
        let hello = ClientHello::local("detect-program-resume-unix-test");
        wait_for("the host answering", || {
            HostClient::connect(&endpoint, &hello).ok()
        })
    }

    fn create_bash(&self, cwd: &Path) -> SessionId {
        let mut env = HashMap::new();
        let args = paneflow_launch::shell::setup_shell_integration(
            Some(&self.home.join("shell")),
            "bash",
            &mut env,
        );
        let mut env: std::collections::BTreeMap<String, String> = env.into_iter().collect();
        env.insert("HOME".into(), self.home.display().to_string());
        env.insert(
            "PATH".into(),
            format!(
                "{}:{}:/usr/bin:/bin",
                self.helpers.display(),
                self.tools.display()
            ),
        );
        env.insert(
            paneflow_host::program_resume::HELPER_DIR_ENV.into(),
            self.helpers.display().to_string(),
        );
        env.insert("PANEFLOW_FIXTURE_IMPERSONATE".into(), "1".into());
        let session = self
            .client()
            .create(&CreateSession {
                shell: Some("bash".to_owned()),
                args,
                env,
                cwd: Some(cwd.display().to_string()),
                cols: Some(160),
                rows: Some(40),
                ..CreateSession::default()
            })
            .unwrap()
            .manifest
            .session;
        self.summary_until(&session, "the bash pane going live", |summary| summary.live);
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
            .input(session, generation, format!("{line}\n").as_bytes())
            .unwrap();
    }

    fn started(&self, folder: &Path) -> (Vec<String>, u32) {
        let dump = wait_for("the fake program's argv dump", || {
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

    fn detected_on_disk(&self, session: &SessionId, pid: u32) -> Vec<Record> {
        let manifest = manifest_path(&self.home, session);
        wait_for("the detected program reaching the manifest on disk", || {
            let records = read_manifest(&manifest)
                .ok()?
                .program_resume
                .records()
                .to_vec();
            records
                .iter()
                .any(|record| record.owner.pid == pid)
                .then_some(records)
        })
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

fn assert_a_shimmed_program_is_detected_and_restored(
    program: &'static str,
    typed: &[&str],
    restored: &[&str],
) {
    assert_the_shim_of_the_bench_is_detected_and_restored(Bench::new(program), typed, restored);
}

fn assert_the_shim_of_the_bench_is_detected_and_restored(
    bench: Bench,
    typed: &[&str],
    restored: &[&str],
) {
    let folder = bench.work.join("shimmed");
    let session = type_the_program(&bench, &folder, typed);
    assert_the_running_program_is_detected_and_restored(bench, &session, &folder, typed, restored);
}

fn type_the_program(bench: &Bench, folder: &Path, typed: &[&str]) -> SessionId {
    std::fs::create_dir_all(folder).unwrap();
    let session = bench.create_bash(folder);
    bench.type_line(&session, &[&[bench.program][..], typed].concat().join(" "));
    session
}

fn assert_the_running_program_is_recorded_once(
    bench: &Bench,
    session: &SessionId,
    folder: &Path,
    typed: &[&str],
) -> (RecordId, u32) {
    let program = bench.program;
    let (argv, pid) = bench.started(folder);
    assert_eq!(argv[1..], *typed);

    let records = bench.detected_on_disk(session, pid);
    assert_eq!(
        records.len(),
        1,
        "only the program the shim starts is recorded: {records:?}"
    );
    let record = &records[0];
    assert_eq!(record.source, RecordSource::Detected);
    assert_eq!(record.owner.pid, pid);
    assert_eq!(record.argv[1..], *typed);
    match &record.facts.executable {
        Fact::Known(executable) => assert_eq!(
            std::fs::canonicalize(executable).unwrap(),
            std::fs::canonicalize(&bench.installed).unwrap()
        ),
        Fact::Unreadable => panic!("the detected {program}'s executable was not read"),
    }
    assert_eq!(
        record.facts.parents,
        Fact::Known(vec![ParentKind::Paneflow, ParentKind::Shell])
    );
    (record.id, pid)
}

fn assert_the_running_program_is_detected_and_restored(
    mut bench: Bench,
    session: &SessionId,
    folder: &Path,
    typed: &[&str],
    restored: &[&str],
) {
    let program = bench.program;
    let (id, pid) = assert_the_running_program_is_recorded_once(&bench, session, folder, typed);

    let (chosen, resumed) = lose_and_restore(&mut bench, session, folder, pid, restored);
    assert_eq!(chosen, id);
    let records = bench.detected_on_disk(session, resumed);
    assert_eq!(
        records.len(),
        1,
        "the restarted shim hands its record to the program it starts: {records:?}"
    );
    assert_eq!(records[0].id, id);
    match &records[0].facts.executable {
        Fact::Known(executable) => assert_eq!(
            std::fs::canonicalize(executable).unwrap(),
            std::fs::canonicalize(&bench.installed).unwrap()
        ),
        Fact::Unreadable => panic!("the resumed {program}'s executable was not read"),
    }

    bench.type_line(session, "typed after the resume");
    let manifest = manifest_path(&bench.home, session);
    wait_for("the typed line settling the resume attempt", || {
        let records = read_manifest(&manifest)
            .ok()?
            .program_resume
            .records()
            .to_vec();
        records
            .iter()
            .any(|record| record.owner.pid == resumed && record.settled())
            .then_some(())
    });

    let (_, again) = lose_and_restore(&mut bench, session, folder, resumed, restored);
    kill_process(again);
}

fn lose_and_restore(
    bench: &mut Bench,
    session: &SessionId,
    folder: &Path,
    running: u32,
    restored: &[&str],
) -> (RecordId, u32) {
    bench.kill_host();
    kill_process(running);
    for name in ["argv.dump", "argv.pid"] {
        let _ = std::fs::remove_file(folder.join(name));
    }
    bench.start_host();
    let lost = bench.summary_until(session, "the host noticing the lost pane", |summary| {
        !summary.live && !summary.pending_launch
    });
    let candidate = lost
        .resume_candidate
        .expect("the lost pane offers the detected program");
    assert_eq!(candidate.blocked, None, "{candidate:?}");
    let id = candidate.record;

    let restarted = bench
        .client()
        .restart_resuming(session, None, &ResumeRequest { record: Some(id) })
        .unwrap();
    accepted_resume(&restarted);
    let (argv, resumed) = bench.started(folder);
    assert_eq!(argv[1..], *restored);
    (id, resumed)
}

#[test]
fn a_grok_that_a_launcher_execs_in_place_is_detected_under_the_launchers_pid() {
    let mut bench = Bench::new("grok");
    let folder = bench.work.join("launched");
    std::fs::create_dir_all(&folder).unwrap();
    let session = bench.create_bash(&folder);
    let shell = bench
        .summary(&session)
        .manifest
        .process
        .map(|process| process.pid);
    let grok = bench.tools.join("grok");
    bench.type_line(
        &session,
        &format!("bash -c 'read -r _; exec {} --model x'", grok.display()),
    );
    let launcher = bench
        .summary_until(
            &session,
            "a scan reading the launcher before its exec",
            |summary| {
                summary
                    .manifest
                    .facts
                    .foreground
                    .as_ref()
                    .is_some_and(|foreground| {
                        Some(foreground.pid) != shell && foreground.argv0.as_deref() == Some("bash")
                    })
            },
        )
        .manifest
        .facts
        .foreground
        .unwrap()
        .pid;

    bench.type_line(&session, "exec");
    let (argv, pid) = bench.started(&folder);
    assert_eq!(pid, launcher, "the launcher execs in place");
    assert_eq!(argv[1..], ["--model", "x"]);
    bench.type_line(&session, "typed after the exec");

    let records = bench.detected_on_disk(&session, pid);
    assert_eq!(
        records.len(),
        1,
        "only the program the launcher became is recorded: {records:?}"
    );
    let record = &records[0];
    assert_eq!(record.source, RecordSource::Detected);
    assert_eq!(record.argv[1..], ["--model", "x"]);
    assert_eq!(
        record.facts.parents,
        Fact::Known(vec![ParentKind::Shell]),
        "{record:?}"
    );
    let id = record.id;

    let (chosen, resumed) = lose_and_restore(&mut bench, &session, &folder, pid, &["--continue"]);
    assert_eq!(chosen, id);
    kill_process(resumed);
}

#[test]
fn a_grok_started_through_the_paneflow_shim_is_recorded_as_grok_and_comes_back_with_continue() {
    assert_a_shimmed_program_is_detected_and_restored("grok", &["--model", "x"], &["--continue"]);
}

#[test]
fn an_opencode_that_sends_no_report_is_detected_through_the_shim_and_comes_back_with_continue() {
    assert_a_shimmed_program_is_detected_and_restored(
        "opencode",
        &["--standalone"],
        &["--continue"],
    );
}

#[test]
fn a_grok_started_through_the_shim_of_a_symlinked_state_home_comes_back_with_continue() {
    assert_the_shim_of_the_bench_is_detected_and_restored(
        Bench::with_home_behind_a_symlink("grok"),
        &["--model", "x"],
        &["--continue"],
    );
}

#[test]
fn a_grok_that_a_wrapper_script_execs_after_a_scan_read_that_script_is_recorded_once() {
    let bench = Bench::behind_a_wrapper_script("grok");
    let folder = bench.work.join("shimmed");
    let session = type_the_program(&bench, &folder, &["--model", "x"]);
    bench.release_the_script_after_a_scan_read_it(&session, &folder);
    let (_, pid) =
        assert_the_running_program_is_recorded_once(&bench, &session, &folder, &["--model", "x"]);
    kill_process(pid);
}

#[test]
fn a_grok_that_its_installer_script_execs_after_a_scan_read_that_script_comes_back_with_continue() {
    let bench = Bench::behind_a_script_that_installs_over_itself("grok");
    let folder = bench.work.join("shimmed");
    let session = type_the_program(&bench, &folder, &["--model", "x"]);
    bench.release_the_script_after_a_scan_read_it(&session, &folder);
    assert_the_running_program_is_detected_and_restored(
        bench,
        &session,
        &folder,
        &["--model", "x"],
        &["--continue"],
    );
}

#[test]
fn a_grok_that_its_installer_script_execs_at_once_comes_back_with_continue() {
    let bench = Bench::behind_a_script_that_installs_over_itself("grok");
    std::fs::write(bench.script_release(), "").unwrap();
    assert_the_shim_of_the_bench_is_detected_and_restored(
        bench,
        &["--model", "x"],
        &["--continue"],
    );
}
