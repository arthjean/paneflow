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

const GOOSE: &str = "org.aaif.goose";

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
        let script = bin.path().join("goose-status.sh");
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

    fn start_goose(&mut self) {
        let line = format!("bash -c 'exec -a goose bash {}'", self.script);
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

    fn declared_status(&mut self) -> Value {
        let summary = self.owner.inspect(&self.session).expect("inspect");
        serde_json::to_value(summary.manifest.declared_status).unwrap()
    }

    fn wait_for_declared(&mut self, what: &str, mut check: impl FnMut(&Value) -> bool) {
        let until = Instant::now() + Duration::from_secs(15);
        loop {
            let declared = self.declared_status();
            if check(&declared) {
                return;
            }
            assert!(Instant::now() < until, "{what}: {declared}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn assert_no_goose_for_a_while(&mut self, what: &str) {
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until {
            let row = self.row();
            assert_ne!(row["foreground_runtime_id"], GOOSE, "{what}: {row}");
            std::thread::sleep(Duration::from_millis(100));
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

    fn assert_no_notice_for_a_while(&mut self, what: &str) {
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until {
            let line = match self.follower.read_stream_line(Duration::from_millis(200)) {
                Ok(Some(line)) => line,
                Ok(None) => panic!("{what}: the follow stream closed"),
                Err(error) if error.kind() == std::io::ErrorKind::TimedOut => continue,
                Err(error) => panic!("{what}: the follow stream failed: {error}"),
            };
            let frame: Value = serde_json::from_str(&line).expect("a JSON frame");
            if frame["type"] == "event" && frame["session"] == self.session.to_string() {
                assert!(frame["notify"].is_null(), "{what}: {frame}");
            }
        }
    }

    fn confirmed_idle(&mut self) -> Value {
        self.start_goose();
        self.type_line("state=idle:app=goose");
        self.wait_for_row("the idle report confirms goose", is_goose)
    }

    fn stop(mut self) {
        self.owner.stop(&self.session, None).ok();
        unsafe { std::env::remove_var(paneflow_home::HOME_ENV) };
    }
}

fn is_goose(row: &Value) -> bool {
    row["foreground_runtime_id"] == GOOSE
}

#[test]
fn a_goose_idle_report_confirms_the_runtime_without_a_notice() {
    let mut pane = Pane::open("worker-goose-idle");
    let row = pane.confirmed_idle();
    assert_eq!(row["status"], "idle", "{row}");
    pane.assert_no_notice_for_a_while("a first idle report raises no notice");
    pane.stop();
}

#[test]
fn a_goose_turn_shows_thinking_then_one_finished_notice() {
    let mut pane = Pane::open("worker-goose-done");
    pane.confirmed_idle();
    pane.type_line("state=working:app=goose");
    let busy = pane.next_status("busy");
    assert_eq!(busy["runtime_id"], GOOSE, "{busy}");
    assert_eq!(busy["activity_source"], "declared", "{busy}");
    assert_eq!(busy["agent"]["state"], "thinking", "{busy}");
    pane.type_line("state=done:app=goose");
    let finished = pane.next_status("idle");
    assert_eq!(finished["notify"]["kind"], "finished", "{finished}");
    assert_eq!(finished["notify"]["runtime_label"], "goose", "{finished}");
    pane.assert_no_notice_for_a_while("one done report raises one notice");
    pane.stop();
}

#[test]
fn a_goose_permission_prompt_raises_attention() {
    let mut pane = Pane::open("worker-goose-permission");
    pane.confirmed_idle();
    pane.type_line("state=working:app=goose");
    pane.next_status("busy");
    pane.type_line("state=blocked:kind=permission:app=goose:msg=c2hlbGw=");
    let blocked = pane.next_status("attention");
    assert_eq!(blocked["runtime_id"], GOOSE, "{blocked}");
    assert_eq!(blocked["agent"]["state"], "waiting_for_input", "{blocked}");
    pane.stop();
}

#[test]
fn a_cancelled_goose_turn_returns_to_idle_without_a_notice() {
    let mut pane = Pane::open("worker-goose-cancelled");
    pane.confirmed_idle();
    pane.type_line("state=working:app=goose");
    pane.next_status("busy");
    pane.type_line("state=idle:app=goose");
    let idle = pane.next_status("idle");
    assert!(idle["notify"].is_null(), "{idle}");
    pane.assert_no_notice_for_a_while("a cancelled turn raises no notice");
    pane.stop();
}

#[test]
fn a_goose_error_report_shows_errored_and_one_notice() {
    let mut pane = Pane::open("worker-goose-error");
    pane.confirmed_idle();
    pane.type_line("state=working:app=goose");
    pane.next_status("busy");
    pane.type_line("state=error:app=goose");
    let errored = pane.next_status("errored");
    assert_eq!(errored["runtime_id"], GOOSE, "{errored}");
    assert_eq!(errored["notify"]["kind"], "errored", "{errored}");
    pane.assert_no_notice_for_a_while("one error report raises one notice");
    pane.stop();
}

#[test]
fn a_goose_process_without_a_report_is_not_the_agent() {
    let mut pane = Pane::open("worker-goose-silent");
    pane.start_goose();
    pane.assert_no_goose_for_a_while("a goose process that reports nothing");
    pane.stop();
}

#[test]
fn a_goose_process_reporting_another_app_is_not_the_agent() {
    let mut pane = Pane::open("worker-goose-other");
    pane.start_goose();
    pane.type_line("state=working:app=other");
    pane.wait_for_declared("the foreign report reaches the host", |declared| {
        declared["app"] == "other"
    });
    pane.assert_no_goose_for_a_while("a foreign app does not confirm goose");
    pane.stop();
}
