#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::support::Client as HostControl;
use paneflow_config::schema::{SessionGeneration, SessionId};
use paneflow_host::protocol::ClientHello;
use paneflow_host::{HostClient, SessionSummary};
use paneflow_ipc_client::host_control::{METHOD_AGENT_FOLLOW, METHOD_AGENT_SNAPSHOT};
use serde_json::{Value, json};

const FX: &str = "sh.fx.cli";
const GOOSE: &str = "org.aaif.goose";
const OPENCODE: &str = "ai.opencode.cli";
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
    _worker: support::Server,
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
        let core = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("a core opens");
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
        let worker =
            support::install(&core, Default::default()).expect("the worker takes the home");
        let worker_endpoint = paneflow_home::host_endpoint_path(home.path());
        let snapshots =
            HostControl::connect(&worker_endpoint, name).expect("a Controller connects");
        let mut follower =
            HostControl::connect(&worker_endpoint, name).expect("a follower connects");
        follower
            .request(METHOD_AGENT_FOLLOW, json!({}))
            .expect("agent.follow");
        let bin = tempfile::tempdir().unwrap();
        let script = bin.path().join("agent-status.sh");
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

    fn assert_no_fx_once_scanned(&mut self, what: &str, previous_fx: &Value) {
        let row = self.wait_for_row("a scan records the new fx process", |row| {
            let foreground = &row["facts"]["foreground"];
            foreground["argv0"] == "fx" && foreground["pid"] != *previous_fx
        });
        assert_ne!(row["foreground_runtime_id"], FX, "{what}: {row}");
    }

    fn next_status(&mut self, status: &str) -> Value {
        let until = Instant::now() + Duration::from_secs(15);
        while Instant::now() < until {
            let frame = self
                .follower
                .frame(Duration::from_secs(5))
                .expect("a follow event arrives");
            if frame["type"] == "event"
                && frame["session"] == self.session.to_string()
                && frame["status"] == status
            {
                return frame;
            }
        }
        panic!("the session never projected {status}");
    }

    fn assert_no_notice_until_retitled(&mut self, what: &str) {
        let marker = "pf-notice-barrier";
        self.type_line(&format!("title {marker}"));
        let until = Instant::now() + Duration::from_secs(15);
        loop {
            assert!(Instant::now() < until, "{what}: the retitle never arrived");
            let frame = self
                .follower
                .frame(Duration::from_secs(5))
                .expect("a follow event arrives");
            if frame["type"] == "event" && frame["session"] == self.session.to_string() {
                assert!(frame["notify"].is_null(), "{what}: {frame}");
                if frame["title"] == marker {
                    return;
                }
            }
        }
    }

    fn confirmed_idle(&mut self) -> Value {
        self.start_as("goose");
        self.type_line("state=idle:app=goose");
        self.wait_for_row("the idle report confirms goose", is_goose)
    }

    fn stop(mut self) {
        self.owner.stop(&self.session, None).ok();
        unsafe { std::env::remove_var(paneflow_home::HOME_ENV) };
    }
}

fn is_fx(row: &Value) -> bool {
    row["foreground_runtime_id"] == FX
}

fn is_goose(row: &Value) -> bool {
    row["foreground_runtime_id"] == GOOSE
}

fn is_opencode(row: &Value) -> bool {
    row["foreground_runtime_id"] == OPENCODE
}

fn is_vibe(row: &Value) -> bool {
    row["foreground_runtime_id"] == VIBE
}

const FIX_THE_PARSER: &str = "Rml4IHRoZSBwYXJzZXI=";

#[test]
fn an_fx_row_survives_a_retitle_and_the_end_of_its_records() {
    let mut pane = Pane::open("worker-fx-retitle");
    pane.start_as("fx");
    pane.type_line("title fx v0.0.19 | repo");
    pane.type_line("state=idle:app=fx");
    pane.wait_for_row("the idle report confirms the runtime", is_fx);

    pane.type_line("title Fix the parser");
    pane.type_line("state=done:app=fx");
    pane.wait_for_declared("the done record reaches the host", |declared| {
        declared["state"] == "done"
    });
    let row = pane.wait_for_row("a retitled fx keeps its runtime", is_fx);
    assert_eq!(row["foreground_runtime_id"], FX, "{row}");

    pane.type_line("title Fix the lexer");
    let row = pane.wait_for_row("the typed retitle reaches the worker", |row| {
        row["title"] == "Fix the lexer"
    });
    assert_eq!(row["foreground_runtime_id"], FX, "{row}");
    assert_eq!(
        pane.declared_status()["state"],
        "done",
        "typed input leaves the done record"
    );

    let previous_fx = pane.row()["facts"]["foreground"]["pid"].clone();
    pane.type_line("state=working:app=fx");
    let busy = pane.next_status("busy");
    assert_eq!(busy["runtime_id"], FX, "{busy}");
    assert_eq!(busy["activity_source"], "declared", "{busy}");

    pane.type_line("state=clear");
    pane.type_line("quit");
    pane.wait_for_row("the exited fx leaves the row", |row| !is_fx(row));
    pane.type_line("bash -c 'exec -a fx bash -c \"sleep 30; :\"'");
    pane.assert_no_fx_once_scanned(
        "a new fx process without title or report is not the agent",
        &previous_fx,
    );
    pane.stop();
}

#[test]
fn an_fx_exec_in_place_under_the_launcher_name_is_read_again() {
    let mut pane = Pane::open("worker-fx-exec-in-place");
    let launcher_line = format!("bash -c 'read -r _; exec -a fx bash {}'", pane.script);
    pane.type_line(&launcher_line);
    let launcher = pane.wait_for_row("a scan records the launcher before its exec", |row| {
        row["facts"]["foreground"]["argv0"] == "bash"
    });

    pane.type_line("exec");
    pane.type_line("state=idle:app=fx");
    let row = pane.wait_for_row("the exec under the same name is read again", |row| {
        row["facts"]["foreground"]["argv0"] == "fx" && is_fx(row)
    });
    assert_eq!(
        row["facts"]["foreground"]["pid"], launcher["facts"]["foreground"]["pid"],
        "the exec keeps the pid: {row}"
    );
    pane.stop();
}

#[test]
fn a_blocked_subagent_raises_attention_and_a_needs_input_notice() {
    let mut pane = Pane::open("worker-fx-subagent");
    pane.start_as("fx");
    pane.type_line("state=working:app=fx");
    pane.next_status("busy");
    pane.type_line("state=blocked:kind=permission:id=subagent/a1:msg=UnVuIHRoZSB0ZXN0cz8=");
    let blocked = pane.next_status("attention");
    assert_eq!(blocked["notify"]["kind"], "needs_input", "{blocked}");
    assert_eq!(blocked["runtime_id"], FX, "{blocked}");
    assert_eq!(blocked["agent"]["state"], "waiting_for_input", "{blocked}");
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
    pane.assert_no_notice_until_retitled("one error report raises one notice");
    pane.stop();
}

#[test]
fn an_opencode_turn_goes_busy_then_idle_without_a_finished_notice() {
    let mut pane = Pane::open("worker-opencode-turn");
    pane.start_as("opencode");
    pane.type_line("state=idle:app=opencode");
    pane.wait_for_row("the idle report names OpenCode", is_opencode);

    pane.type_line(&format!(
        "state=working:app=opencode:title={FIX_THE_PARSER}"
    ));
    pane.type_line(&format!(
        "state=working:id=s1:app=opencode:title={FIX_THE_PARSER}"
    ));
    let busy = pane.next_status("busy");
    assert_eq!(busy["runtime_id"], OPENCODE, "{busy}");
    assert_eq!(busy["activity_source"], "declared", "{busy}");
    assert_eq!(busy["agent"]["state"], "thinking", "{busy}");

    pane.type_line("state=idle:app=opencode");
    pane.type_line("state=clear:id=s1");
    let idle = pane.next_status("idle");
    assert_eq!(idle["runtime_id"], OPENCODE, "{idle}");
    assert!(idle["notify"].is_null(), "{idle}");
    pane.stop();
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
