#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use paneflow_config::schema::{SessionGeneration, SessionId};
use paneflow_host::protocol::ClientHello;
use paneflow_host::{HostClient, SessionSummary};
use paneflow_ipc_client::host_control::{HostControl, METHOD_AGENT_FOLLOW, METHOD_AGENT_SNAPSHOT};
use serde_json::{Value, json};

const VIBE: &str = "ai.mistral.vibe";

static PROCESS_HOME: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn claim_process_home(home: &Path) -> std::sync::MutexGuard<'static, ()> {
    let claimed = PROCESS_HOME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    unsafe { std::env::set_var(paneflow_home::HOME_ENV, home) };
    claimed
}

struct Pane {
    _home: tempfile::TempDir,
    _bin: tempfile::TempDir,
    _process_home: std::sync::MutexGuard<'static, ()>,
    _core_server: paneflow_host::ServerHandle,
    _worker: paneflow_serve::worker::RunningWorker,
    owner: HostClient,
    session: SessionId,
    generation: SessionGeneration,
    snapshots: HostControl,
    follower: HostControl,
    script: String,
}

impl Pane {
    fn open(name: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let process_home = claim_process_home(home.path());
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let core = paneflow_host::SessionHost::open(home.path(), &endpoint).expect("a core opens");
        let core_server = paneflow_host::ServerHandle::spawn(Arc::clone(&core), endpoint.clone())
            .expect("the core serves its endpoint");
        let mut owner = HostClient::connect(&endpoint, &ClientHello::local(name))
            .expect("the core accepts a controller");
        let created: SessionSummary = serde_json::from_value(
            owner
                .call(
                    "session.create",
                    json!({
                        "shell": "/bin/sh",
                        "args": [],
                        "cwd": std::env::temp_dir().display().to_string(),
                        "cols": 100,
                        "rows": 24,
                    }),
                )
                .expect("a session starts"),
        )
        .unwrap();
        let worker = paneflow_serve::open(home.path()).expect("the worker takes the home");
        let worker_endpoint = paneflow_home::serve_endpoint_path(home.path());
        let snapshots =
            HostControl::connect(&worker_endpoint, name).expect("a Controller connects");
        let mut follower =
            HostControl::connect(&worker_endpoint, name).expect("a follower connects");
        follower
            .request(METHOD_AGENT_FOLLOW, json!({}))
            .expect("agent.follow");
        let bin = tempfile::tempdir().unwrap();
        let script = bin.path().join("vibe-status.sh");
        std::fs::write(
            &script,
            concat!(
                "while IFS= read -r line; do\n",
                "  case \"$line\" in\n",
                "    quit) exit 0 ;;\n",
                "    title\\ *) printf '\\033]2;%s\\007' \"${line#title }\" ;;\n",
                "    *) printf '\\033]7501;%s\\033\\\\' \"$line\" ;;\n",
                "  esac\n",
                "done\n",
            ),
        )
        .unwrap();
        Self {
            _home: home,
            _bin: bin,
            _process_home: process_home,
            _core_server: core_server,
            _worker: worker,
            owner,
            session: created.manifest.session,
            generation: created.manifest.generation,
            snapshots,
            follower,
            script: script.display().to_string(),
        }
    }

    fn type_line(&mut self, line: &str) {
        self.owner
            .input(
                &self.session,
                self.generation,
                format!("{line}\n").as_bytes(),
            )
            .expect("the line reaches the PTY");
    }

    fn start_as(&mut self, process_name: &str) {
        let line = format!("bash -c 'exec -a {process_name} bash {}'", self.script);
        self.type_line(&line);
    }

    fn row(&mut self) -> Value {
        let snapshot = self
            .snapshots
            .request(METHOD_AGENT_SNAPSHOT, json!({}))
            .expect("agent.snapshot");
        snapshot["sessions"]
            .as_array()
            .expect("sessions")
            .iter()
            .find(|row| row["session"] == self.session.to_string())
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn wait_for_row(&mut self, what: &str, mut check: impl FnMut(&Value) -> bool) -> Value {
        let until = Instant::now() + Duration::from_secs(15);
        loop {
            let row = self.row();
            if check(&row) {
                return row;
            }
            assert!(Instant::now() < until, "{what}: {row}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn next_status(&mut self, status: &str) -> Value {
        let until = Instant::now() + Duration::from_secs(15);
        while Instant::now() < until {
            let line = self
                .follower
                .read_stream_line(Duration::from_secs(5))
                .expect("the follow stream stays readable")
                .expect("the follow stream stays open");
            let frame: Value = serde_json::from_str(&line).expect("a JSON frame");
            if frame["type"] == "event"
                && frame["session"] == self.session.to_string()
                && frame["status"] == status
            {
                return frame;
            }
        }
        panic!("the session never projected {status}");
    }

    fn stop(mut self) {
        self.owner.stop(&self.session, None).ok();
        unsafe { std::env::remove_var(paneflow_home::HOME_ENV) };
    }
}

fn is_vibe(row: &Value) -> bool {
    row["foreground_runtime_id"] == VIBE
}

#[test]
fn a_foreground_vibe_rs_process_is_the_mistral_vibe_runtime() {
    let mut pane = Pane::open("worker-vibe-foreground");
    pane.start_as("vibe-rs");
    pane.type_line("title plain output");
    let row = pane.wait_for_row("the vibe-rs process names Mistral Vibe", is_vibe);
    assert!(row["declared_status"].is_null(), "{row}");
    assert_eq!(row["foreground_runtime_id"], VIBE, "{row}");
    pane.stop();
}

#[test]
fn a_vibe_working_report_shows_mistral_vibe_thinking() {
    let mut pane = Pane::open("worker-vibe-working");
    pane.start_as("vibe-rs");
    pane.type_line("state=idle:app=vibe");
    pane.wait_for_row("the idle report names Mistral Vibe", is_vibe);
    pane.type_line("state=working:app=vibe");
    let busy = pane.next_status("busy");
    assert_eq!(busy["runtime_id"], VIBE, "{busy}");
    assert_eq!(busy["activity_source"], "declared", "{busy}");
    assert_eq!(busy["agent"]["state"], "thinking", "{busy}");
    pane.type_line("state=done:app=vibe");
    let finished = pane.next_status("idle");
    assert_eq!(finished["notify"]["kind"], "finished", "{finished}");
    assert_eq!(
        finished["notify"]["runtime_label"], "Mistral Vibe",
        "{finished}"
    );
    pane.stop();
}
