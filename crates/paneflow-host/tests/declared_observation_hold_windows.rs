#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(windows)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use paneflow_host::{ClientHello, CreateSession, HostClient, SessionId, SessionSummary};

const OUTCOME_DEADLINE: Duration = Duration::from_secs(60);
const VIBE_RUNTIME: &str = "ai.mistral.vibe";
const HOLD_WINDOW: Duration = Duration::from_secs(3);
const LISTING_REFRESH: Duration = Duration::from_millis(1_500);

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
    root: tempfile::TempDir,
    home: PathBuf,
    host: Option<std::process::Child>,
}

impl Bench {
    fn new() -> Self {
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
        std::fs::create_dir_all(root.path().join("tools")).unwrap();
        std::fs::create_dir_all(root.path().join("work")).unwrap();
        std::fs::copy(
            env!("CARGO_BIN_EXE_paneflow-session-fixture"),
            root.path().join("tools").join("vibe-rs.exe"),
        )
        .unwrap();
        let log = std::fs::File::create(root.path().join("host-test.log")).unwrap();
        let host = std::process::Command::new(env!("CARGO_BIN_EXE_paneflow-host"))
            .arg("--home")
            .arg(&home)
            .arg("serve")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();
        Self {
            root,
            home,
            host: Some(host),
        }
    }

    fn client(&self) -> HostClient {
        let endpoint = paneflow_host::endpoint::host_endpoint_path(&self.home);
        let hello = ClientHello::local("declared-observation-hold-test");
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
                self.root.path().join("tools").display()
            ),
        )]);
        let session = self
            .client()
            .create(&CreateSession {
                shell: Some("cmd.exe".to_owned()),
                env,
                cwd: Some(self.root.path().join("work").display().to_string()),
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
}

impl Drop for Bench {
    fn drop(&mut self) {
        if let Some(mut process) = self.host.take() {
            let _ = process.kill();
            let _ = process.wait();
        }
    }
}

fn observed(summary: &SessionSummary) -> Option<(String, u32)> {
    summary
        .manifest
        .runtime
        .as_ref()
        .and_then(|runtime| runtime.current_observation.as_ref())
        .map(|observation| (observation.id.clone(), observation.pid))
}

fn declared_state(summary: &SessionSummary) -> Option<&str> {
    summary
        .manifest
        .declared_status
        .as_ref()
        .map(|declared| declared.state.as_str())
}

fn parent_of(pid: u32) -> u32 {
    paneflow_host::process::windows_process_entries_named()
        .unwrap()
        .into_iter()
        .find(|entry| entry.pid == pid)
        .map(|entry| entry.parent_pid)
        .unwrap()
}

fn kill(pid: u32) {
    let status = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "taskkill of {pid} failed");
}

#[test]
fn a_declaring_agent_the_walk_loses_keeps_its_identity_until_it_exits() {
    let bench = Bench::new();
    let session = bench.create_cmd();
    bench.type_line(&session, "cmd /c vibe-rs.exe declare");
    let agent = bench
        .summary_until(&session, "the host observing vibe-rs", |summary| {
            observed(summary).is_some_and(|(id, _)| id == VIBE_RUNTIME)
        })
        .manifest
        .runtime
        .unwrap()
        .current_observation
        .unwrap()
        .pid;
    bench.type_line(&session, "working");
    bench.summary_until(&session, "the working report", |summary| {
        declared_state(summary) == Some("working")
    });
    bench.type_line(&session, "done");
    bench.summary_until(&session, "the done report", |summary| {
        declared_state(summary) == Some("done")
    });

    kill(parent_of(agent));
    std::thread::sleep(LISTING_REFRESH);
    bench.type_line(&session, "working");
    bench.summary_until(
        &session,
        "the working report after the walk lost vibe-rs",
        |summary| declared_state(summary) == Some("working"),
    );
    let deadline = Instant::now() + HOLD_WINDOW;
    while Instant::now() < deadline {
        let summary = bench.summary(&session);
        assert_eq!(
            observed(&summary),
            Some((VIBE_RUNTIME.to_owned(), agent)),
            "the live, declaring vibe-rs lost its identity once the walk no longer reached it"
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    kill(agent);
    bench.type_line(&session, "echo moved");
    bench.summary_until(
        &session,
        "the identity released after vibe-rs exits",
        |summary| observed(summary).is_none(),
    );
}
