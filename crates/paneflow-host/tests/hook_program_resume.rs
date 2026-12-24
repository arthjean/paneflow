#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(unix)]

use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use paneflow_host::host::{AttemptOutcome, ResumeRequest};
use paneflow_host::manifest::{manifest_path, read_manifest};
use paneflow_host::{ClientHello, CreateSession, HostClient, SessionId, SessionSummary};
use paneflow_program_resume::{CwdSource, Record};

const OUTCOME_DEADLINE: Duration = Duration::from_secs(30);
const CONVERSATION: &str = "89169f59-ed6b-4397-b314-c3cea259fb35";
const EXIT_GRACE_ENV: &str = "PANEFLOW_TEST_RESUME_EXIT_GRACE_MS";
const SHORT_EXIT_GRACE: Duration = Duration::from_millis(200);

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

fn write_executable(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

struct Bench {
    home: tempfile::TempDir,
    _outside: tempfile::TempDir,
    shims: PathBuf,
    real: PathBuf,
    work: PathBuf,
    exit_grace: Option<Duration>,
    host: Option<std::process::Child>,
}

impl Bench {
    fn new(conversation: &str, stays: bool, exit_grace: Option<Duration>) -> Self {
        let home = tempfile::tempdir().unwrap();
        let helpers = home
            .path()
            .join("cache")
            .join("bin")
            .join(paneflow_host::helpers::HELPER_VERSION);
        let outside = tempfile::tempdir().unwrap();
        let shims = outside.path().join("shims");
        let real = outside.path().join("real");
        let work = home.path().join("work");
        for directory in [&helpers, &shims, &real, &work] {
            std::fs::create_dir_all(directory).unwrap();
        }
        std::fs::copy(built("paneflow-resume"), helpers.join("paneflow-resume")).unwrap();
        std::fs::copy(built("paneflow-ai-hook"), helpers.join("paneflow-ai-hook")).unwrap();
        std::fs::copy(built("paneflow-shim"), shims.join("agy")).unwrap();
        std::fs::copy(built("paneflow-ai-hook"), shims.join("paneflow-ai-hook")).unwrap();
        let reporter = built("paneflow-resume");
        let work_text = work.display();
        let keep_alive = if stays { "sleep 600\n" } else { "read line\n" };
        write_executable(
            &real.join("agy"),
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{work_text}/agy.runs'\necho $$ > '{work_text}/agy.pid'\nprintf '{{\"conversationId\":\"%s\",\"cwd\":\"%s\"}}' '{conversation}' '{work_text}' | sh -c \"'{}' program-resume antigravity\"\necho reported\n{keep_alive}",
                reporter.display()
            ),
        );
        let mut bench = Self {
            home,
            _outside: outside,
            shims,
            real,
            work,
            exit_grace,
            host: None,
        };
        bench.start_host();
        bench
    }

    fn start_host(&mut self) {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_paneflow-server"));
        command
            .arg("--home")
            .arg(self.home.path())
            .arg("serve")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if let Some(grace) = self.exit_grace {
            command.env(EXIT_GRACE_ENV, grace.as_millis().to_string());
        }
        self.host = Some(command.spawn().unwrap());
    }

    fn kill_host(&mut self) {
        use std::os::unix::process::ExitStatusExt;
        let mut process = self.host.take().unwrap();
        let pid = libc::pid_t::try_from(process.id()).unwrap();
        assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
        let status = process.wait().unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL), "{status:?}");
    }

    fn client(&self) -> HostClient {
        let endpoint = paneflow_host::endpoint::host_endpoint_path(self.home.path());
        let hello = ClientHello::local("hook-program-resume-test");
        wait_for("the host answering", || {
            HostClient::connect(&endpoint, &hello).ok()
        })
    }

    fn create(&self) -> SessionId {
        let shell = "/bin/bash";
        let mut env = HashMap::new();
        let args = paneflow_launch::shell::setup_shell_integration(
            Some(&self.home.path().join("shell")),
            shell,
            &mut env,
        );
        let mut env: BTreeMap<String, String> = env.into_iter().collect();
        env.insert("HOME".into(), self.home.path().display().to_string());
        env.insert(
            "PANEFLOW_HOOK_LOG".into(),
            self.hook_log().display().to_string(),
        );
        env.insert(
            "PATH".into(),
            format!(
                "{}:{}:/usr/bin:/bin",
                self.shims.display(),
                self.real.display()
            ),
        );
        self.client()
            .create(&CreateSession {
                shell: Some(shell.to_owned()),
                args,
                env,
                cwd: Some(self.home.path().display().to_string()),
                cols: Some(200),
                rows: Some(50),
                ..CreateSession::default()
            })
            .unwrap()
            .manifest
            .session
    }

    fn type_line(&self, session: &SessionId, line: &str) {
        let mut client = self.client();
        let generation = client.inspect(session).unwrap().manifest.generation;
        client
            .input(session, generation, format!("{line}\n").as_bytes())
            .unwrap();
    }

    fn summary(&self, session: &SessionId) -> SessionSummary {
        self.client().inspect(session).unwrap()
    }

    fn record(&self, session: &SessionId) -> Record {
        let manifest = manifest_path(self.home.path(), session);
        wait_for("the hook's record reaching the manifest", || {
            read_manifest(&manifest)
                .ok()?
                .program_resume
                .records()
                .first()
                .cloned()
        })
    }

    fn hook_log(&self) -> PathBuf {
        self.home.path().join("hook.log")
    }

    fn reported(&self, session: &SessionId) -> Option<Record> {
        self.screen_until(session, "reported");
        if cfg!(target_os = "macos") {
            let log = std::fs::read_to_string(self.hook_log()).unwrap_or_default();
            assert!(
                log.contains("the shim's child is not one of the runtime's processes"),
                "{log}"
            );
            assert!(
                self.summary(session)
                    .manifest
                    .program_resume
                    .records()
                    .is_empty()
            );
            return None;
        }
        Some(self.record(session))
    }

    fn runs(&self) -> Vec<String> {
        std::fs::read_to_string(self.work.join("agy.runs"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn agy_pid(&self) -> u32 {
        wait_for("the fake agy's pid", || {
            std::fs::read_to_string(self.work.join("agy.pid"))
                .ok()?
                .trim()
                .parse()
                .ok()
        })
    }

    fn screen_until(&self, session: &SessionId, marker: &str) {
        wait_for(marker, || {
            self.client()
                .text(session)
                .ok()
                .filter(|text| text.text.contains(marker))
        });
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

#[test]
fn an_agy_hook_below_the_shim_records_the_exact_conversation_and_a_script_agy_stays_untrusted() {
    let mut bench = Bench::new(CONVERSATION, true, None);
    let session = bench.create();
    bench.type_line(&session, "agy");
    let Some(record) = bench.reported(&session) else {
        bench.kill_host();
        bench.start_host();
        let lost = bench.summary(&session);
        assert!(!lost.live);
        assert!(lost.resume_candidate.is_none(), "{lost:?}");
        return;
    };
    assert_eq!(record.argv, ["agy", "--conversation", CONVERSATION]);
    assert_eq!(record.owner.pid, bench.agy_pid());
    assert_eq!(record.cwd, bench.work.display().to_string());
    assert_eq!(record.cwd_source, CwdSource::Report);

    bench.kill_host();
    bench.start_host();
    let lost = bench.summary(&session);
    assert!(!lost.live);
    let candidate = lost.resume_candidate.expect("the lost pane offers agy");
    assert_eq!(candidate.argv, ["agy", "--conversation", CONVERSATION]);
    let restarted = bench
        .client()
        .restart_resuming(
            &session,
            None,
            &ResumeRequest {
                record: Some(record.id),
            },
        )
        .unwrap();
    let attempt = restarted.resume_attempt.unwrap();
    assert_eq!(attempt.outcome, AttemptOutcome::Refused);
    assert_eq!(attempt.reason.as_deref(), Some("program_differs"));
    wait_for("the plain shell", || {
        bench.summary(&session).live.then_some(())
    });
    assert_eq!(bench.runs(), [""]);
}

#[test]
fn an_agy_that_exits_on_its_own_leaves_no_record_to_resume() {
    let mut bench = Bench::new(CONVERSATION, false, Some(SHORT_EXIT_GRACE));
    let session = bench.create();
    bench.type_line(&session, "agy");
    let reported = bench.reported(&session);
    bench.type_line(&session, "");
    if let Some(record) = reported {
        assert_eq!(record.owner.pid, bench.agy_pid());
        wait_for("the record leaving the disk with its owner", || {
            let saved = read_manifest(&manifest_path(bench.home.path(), &session)).ok()?;
            saved.program_resume.records().is_empty().then_some(())
        });
    }
    bench.kill_host();
    bench.start_host();
    let lost = bench.summary(&session);
    assert!(!lost.live);
    assert!(lost.resume_candidate.is_none(), "{lost:?}");
}

#[test]
fn an_agy_that_ended_just_before_its_server_was_killed_is_still_offered() {
    let mut bench = Bench::new(CONVERSATION, false, Some(OUTCOME_DEADLINE * 120));
    let session = bench.create();
    bench.type_line(&session, "agy");
    let Some(record) = bench.reported(&session) else {
        return;
    };
    bench.type_line(&session, "");
    let agy = libc::pid_t::try_from(record.owner.pid).unwrap();
    wait_for("the end of agy", || {
        (unsafe { libc::kill(agy, 0) } != 0).then_some(())
    });
    bench.kill_host();
    bench.start_host();
    let candidate = bench.summary(&session).resume_candidate.unwrap();
    assert_eq!(candidate.argv, record.argv);
}
