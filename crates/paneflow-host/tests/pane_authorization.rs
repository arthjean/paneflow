#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use paneflow_config::schema::WorkspaceId;
use paneflow_host::protocol::ClientHello;
use paneflow_host::server::ServerHandle;
use paneflow_host::{CreateSession, HostClient, SessionHost, SessionId};
use serde_json::{Value, json};

static NEXT_ENDPOINT: AtomicU64 = AtomicU64::new(0);

fn endpoint_in(home: &Path) -> PathBuf {
    let unique = format!(
        "{}-{}",
        std::process::id(),
        NEXT_ENDPOINT.fetch_add(1, Ordering::Relaxed)
    );
    #[cfg(windows)]
    {
        let _ = home;
        PathBuf::from(format!(r"\\.\pipe\paneflow-authorization-test-{unique}"))
    }
    #[cfg(unix)]
    {
        home.join(format!("a{unique}.sock"))
    }
}

struct Host {
    home: tempfile::TempDir,
    host: Arc<SessionHost>,
    server: Option<ServerHandle>,
    endpoint: PathBuf,
}

impl Host {
    fn start() -> Self {
        let home = tempfile::tempdir().unwrap();
        let endpoint = endpoint_in(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).unwrap();
        Self {
            home,
            host,
            server: Some(server),
            endpoint,
        }
    }

    fn client(&self, hello: &ClientHello) -> HostClient {
        HostClient::connect(&self.endpoint, hello).unwrap()
    }

    fn session(&self, workspace: &WorkspaceId, args: Vec<String>) -> SessionId {
        let request = CreateSession {
            workspace: Some(workspace.clone()),
            shell: Some(env!("CARGO_BIN_EXE_paneflow-session-fixture").to_string()),
            args,
            cwd: Some(std::env::temp_dir().display().to_string()),
            cols: Some(240),
            rows: Some(40),
            ..CreateSession::default()
        };
        self.client(&ClientHello::local("authorization-test"))
            .create(&request)
            .unwrap()
            .manifest
            .session
    }

    fn idle(&self, workspace: &WorkspaceId) -> SessionId {
        let session = self.session(workspace, vec!["idle".into()]);
        self.screen_until(&session, "fixture idle");
        session
    }

    fn call_from_pane(
        &self,
        workspace: &WorkspaceId,
        hello: &str,
        method: &str,
        params: Value,
    ) -> (SessionId, String) {
        let args = [
            "call",
            "host",
            &self.endpoint.display().to_string(),
            hello,
            method,
            &params.to_string(),
        ]
        .map(str::to_string)
        .to_vec();
        let session = self.session(workspace, args);
        let screen = self.screen_until(&session, "call done");
        (session, screen)
    }

    fn screen_until(&self, session: &SessionId, marker: &str) -> String {
        let mut client = self.client(&ClientHello::local("authorization-reader"));
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let text = client.text(session).unwrap().text;
            if text.contains(marker) {
                return text;
            }
            assert!(
                Instant::now() < deadline,
                "{marker} never appeared in the pane: {text}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.host.request_shutdown(true);
        if let Some(server) = self.server.take() {
            let _ = server.stop();
        }
    }
}

fn line(screen: &str, prefix: &str) -> Option<String> {
    let joined: String = screen
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("");
    let start = joined.find(prefix)? + prefix.len();
    let rest = &joined[start..];
    let end = rest.find("call ").unwrap_or(rest.len());
    Some(rest[..end].trim().to_string())
}

fn live(host: &Host, session: &SessionId) -> bool {
    host.client(&ClientHello::control("authorization-probe"))
        .inspect(session)
        .is_ok_and(|summary| summary.live)
}

#[test]
fn a_pane_that_claims_an_engine_cannot_trust_a_folder() {
    let host = Host::start();
    let (_, screen) = host.call_from_pane(
        &WorkspaceId::new(),
        "engine",
        "sandbox.trust_folder",
        json!({"folder": "anywhere"}),
    );
    assert_eq!(
        line(&screen, "call reason=").as_deref(),
        Some("principal_refused"),
        "{screen}"
    );
}

#[test]
fn a_pane_stops_a_session_of_any_workspace() {
    let host = Host::start();
    let workspace = WorkspaceId::new();
    let foreign = host.idle(&WorkspaceId::new());
    let (_, screen) = host.call_from_pane(
        &workspace,
        "control",
        "session.stop",
        json!({"session": foreign.as_str()}),
    );
    assert!(line(&screen, "call ok=").is_some(), "{screen}");
    let deadline = Instant::now() + Duration::from_secs(30);
    while live(&host, &foreign) {
        assert!(Instant::now() < deadline, "the session never stopped");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_pane_cannot_shut_the_host_down() {
    let host = Host::start();
    let (_, screen) = host.call_from_pane(
        &WorkspaceId::new(),
        "engine",
        "host.shutdown",
        json!({"force": true}),
    );
    assert_eq!(
        line(&screen, "call reason=").as_deref(),
        Some("principal_refused"),
        "{screen}"
    );
    assert!(
        host.client(&ClientHello::control("still-there"))
            .call("host.status", json!({}))
            .is_ok()
    );
}

#[test]
fn the_window_and_the_worker_reach_any_workspace_as_before() {
    let host = Host::start();
    let target = host.idle(&WorkspaceId::new());
    let mut worker = HostClient::in_process(
        Arc::clone(&host.host),
        &ClientHello::control("paneflow-serve-authorization"),
    )
    .unwrap();
    let mut window = host.client(&ClientHello::local("paneflow-desktop"));
    let generation = worker.inspect(&target).unwrap().manifest.generation;
    window
        .call(
            "session.input",
            json!({"session": target.as_str(), "data": "eA==", "generation": generation}),
        )
        .unwrap();
    worker.stop(&target, Some(generation)).unwrap();
    let _ = host.home.path();
}

#[test]
fn a_pane_cannot_move_a_foreign_session_into_its_workspace() {
    let host = Host::start();
    let workspace = WorkspaceId::new();
    let elsewhere = WorkspaceId::new();
    let foreign = host.idle(&elsewhere);
    let (_, screen) = host.call_from_pane(
        &workspace,
        "control",
        "session.workspace",
        json!({"session": foreign.as_str(), "workspace": workspace.as_str()}),
    );
    assert_eq!(
        line(&screen, "call reason=").as_deref(),
        Some("principal_refused"),
        "{screen}"
    );
    let summary = host
        .client(&ClientHello::control("authorization-probe"))
        .inspect(&foreign)
        .unwrap();
    assert_eq!(summary.manifest.workspace.as_ref(), Some(&elsewhere));
}

fn answering_window(endpoint: &Path) -> (String, std::thread::JoinHandle<Value>) {
    let mut hello = paneflow_wire::client::hello(1, 1, None);
    hello["client"]["kind"] = json!("app");
    hello["client"]["actions"] = json!(["counters"]);
    let mut window =
        match paneflow_wire::client::Control::open(endpoint, &hello, Duration::from_secs(10))
            .unwrap()
        {
            paneflow_wire::client::Opened::Welcome(control) => control,
            _ => panic!("the server did not welcome the window"),
        };
    let client_id = window.client_id().to_string();
    let answering = std::thread::spawn(move || {
        loop {
            let event = window.event().unwrap();
            if event["payload"]["type"] == "client.perform" {
                let performed = event["payload"]["payload"].clone();
                let reply = window
                    .call(
                        "client.reply",
                        json!({
                            "request_id": performed["request_id"],
                            "result": {"counters": {"root_renders": 7}},
                        }),
                    )
                    .unwrap();
                assert_eq!(reply["payload"]["delivered"], true, "{reply}");
                return performed;
            }
        }
    });
    (client_id, answering)
}

#[test]
fn a_pane_finds_the_window_through_client_list_and_reads_its_counters() {
    let host = Host::start();
    let (window, answering) = answering_window(&host.endpoint);
    let args = [
        "call",
        "window",
        &host.endpoint.display().to_string(),
        "engine",
        "counters",
        "{}",
    ]
    .map(str::to_string)
    .to_vec();
    let session = host.session(&WorkspaceId::new(), args);
    let screen = host.screen_until(&session, "call done");
    assert!(answering.is_finished(), "{screen}");
    let performed = answering.join().expect("the window answered");
    assert_eq!(performed["action"], "counters", "{performed}");
    assert_eq!(
        line(&screen, "call ok=").as_deref(),
        Some(
            format!(
                r#"{{"result":{{"counters":{{"root_renders":7}}}},"performed_by":"{window}"}}"#
            )
            .as_str()
        ),
        "{screen} (window {window})"
    );
}
