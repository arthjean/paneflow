#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(windows)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use paneflow_host::manifest::{manifest_path, read_manifest};
use paneflow_host::{ClientHello, CreateSession, HostClient, SessionId};
use paneflow_program_resume::Record;

const OUTCOME_DEADLINE: Duration = Duration::from_secs(60);
const CONVERSATION: &str = "89169f59-ed6b-4397-b314-c3cea259fb35";
const ACCEPT_ELEVATED: &str = r#"{"terminal": {"program_resume": {"accept_elevated": true}}}"#;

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
    shims: PathBuf,
    real: PathBuf,
    work: PathBuf,
    reporter: PathBuf,
    host: std::process::Child,
}

impl Bench {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let helpers = home
            .join("cache")
            .join("bin")
            .join(paneflow_host::helpers::HELPER_VERSION);
        let shims = root.path().join("shims");
        let real = root.path().join("real");
        let work = root.path().join("work");
        for directory in [&helpers, &shims, &real, &work] {
            std::fs::create_dir_all(directory).unwrap();
        }
        for stem in ["paneflow-resume", "paneflow-ai-hook"] {
            std::fs::copy(built(stem), helpers.join(format!("{stem}.exe"))).unwrap();
        }
        std::fs::copy(built("paneflow-shim"), shims.join("claude.exe")).unwrap();
        std::fs::copy(
            built("paneflow-ai-hook"),
            shims.join("paneflow-ai-hook.exe"),
        )
        .unwrap();
        std::fs::copy(
            env!("CARGO_BIN_EXE_paneflow-session-fixture"),
            real.join("claude.exe"),
        )
        .unwrap();
        std::fs::write(home.join("paneflow.json"), ACCEPT_ELEVATED).unwrap();
        let host = std::process::Command::new(env!("CARGO_BIN_EXE_paneflow-server"))
            .arg("--home")
            .arg(&home)
            .arg("serve")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        Self {
            _root: root,
            home,
            shims,
            real,
            work,
            reporter: built("paneflow-resume"),
            host,
        }
    }

    fn client(&self) -> HostClient {
        let endpoint = paneflow_host::endpoint::host_endpoint_path(&self.home);
        let hello = ClientHello::local("hook-program-resume-windows-test");
        wait_for("the host answering", || {
            HostClient::connect(&endpoint, &hello).ok()
        })
    }

    fn create_cmd(&self) -> SessionId {
        let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let env = BTreeMap::from([
            (
                "PATH".to_owned(),
                format!(
                    "{};{};{system_root}\\System32;{system_root}",
                    self.shims.display(),
                    self.real.display()
                ),
            ),
            (
                "PANEFLOW_FIXTURE_HOOK_REPORTER".to_owned(),
                self.reporter.display().to_string(),
            ),
            (
                "PANEFLOW_FIXTURE_HOOK_SESSION".to_owned(),
                CONVERSATION.to_owned(),
            ),
        ]);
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
        wait_for("the cmd pane going live", || {
            self.client()
                .inspect(&session)
                .ok()
                .filter(|summary| summary.live)
        });
        session
    }

    fn type_line(&self, session: &SessionId, line: &str) {
        let mut client = self.client();
        let generation = client.inspect(session).unwrap().manifest.generation;
        client
            .input(session, generation, format!("{line}\r").as_bytes())
            .unwrap();
    }

    fn record(&self, session: &SessionId) -> Record {
        let manifest = manifest_path(&self.home, session);
        wait_for("the hook's record reaching the manifest", || {
            read_manifest(&manifest)
                .ok()?
                .program_resume
                .records()
                .first()
                .cloned()
        })
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = self.host.kill();
        let _ = self.host.wait();
    }
}

#[test]
fn a_hook_run_without_a_console_reports_through_the_shims_console() {
    let bench = Bench::new();
    let session = bench.create_cmd();
    bench.type_line(&session, r#"claude --model opus "fix it""#);
    let record = bench.record(&session);
    assert_eq!(
        record.argv,
        ["claude", "--resume", CONVERSATION, "--model", "opus"],
        "{record:?}"
    );
    assert_eq!(
        Path::new(&record.cwd),
        bench.work.as_path(),
        "the record keeps the cwd the hook reported"
    );
}
