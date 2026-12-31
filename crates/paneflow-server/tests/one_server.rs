#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::child;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use paneflow_host::HostClient;
use paneflow_host::protocol::ClientHello;
use paneflow_wire::client::{Control, Opened};
use serde_json::json;

pub(crate) const PATIENCE: Duration = Duration::from_secs(30);

pub(crate) fn server_executable() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_paneflow-server"))
}

pub(crate) struct Server {
    pub(crate) home: PathBuf,
    pub(crate) child: Option<Child>,
}

impl Server {
    fn id(&self) -> u32 {
        self.child.as_ref().map_or(0, Child::id)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(child) = self.child.take() {
            stop_child(&self.home, child);
        }
    }
}

fn start_server(home: &Path) -> Server {
    start_from(home, &server_executable())
}

fn start_from(home: &Path, executable: &Path) -> Server {
    serve(home, executable, &[])
}

pub(crate) fn serve(home: &Path, executable: &Path, flags: &[&str]) -> Server {
    serve_logging_to(home, executable, flags, Stdio::null())
}

pub(crate) fn serve_logging_to(
    home: &Path,
    executable: &Path,
    flags: &[&str],
    log: Stdio,
) -> Server {
    let child = Command::new(executable)
        .arg("--home")
        .arg(home)
        .arg("serve")
        .args(flags)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .expect("the server starts");
    Server {
        home: home.to_path_buf(),
        child: Some(child),
    }
}

pub(crate) fn host_identity(home: &Path) -> paneflow_host::protocol::HostIdentity {
    let endpoint = paneflow_home::host_endpoint_path(home);
    let deadline = Instant::now() + PATIENCE;
    loop {
        match HostClient::connect(&endpoint, &ClientHello::local("one-server-test")) {
            Ok(client) => return client.identity().clone(),
            Err(error) if Instant::now() < deadline => {
                let _ = error;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => panic!("the host endpoint never answered: {error}"),
        }
    }
}

fn worker_identity(home: &Path) -> paneflow_serve::protocol::WorkerIdentity {
    let endpoint = paneflow_home::host_endpoint_path(home);
    let deadline = Instant::now() + PATIENCE;
    loop {
        match paneflow_serve::bootstrap::probe(home, &endpoint) {
            paneflow_serve::bootstrap::Probe::Running(identity) => return *identity,
            other if Instant::now() < deadline => {
                let _ = other;
                std::thread::sleep(Duration::from_millis(50));
            }
            other => panic!("the worker API never answered: {other:?}"),
        }
    }
}

pub(crate) fn control(home: &Path) -> Box<Control> {
    let endpoint = paneflow_home::host_endpoint_path(home);
    let deadline = Instant::now() + PATIENCE;
    let opened = loop {
        match Control::open(
            &endpoint,
            &paneflow_wire::client::hello(
                paneflow_api::history::API_REVISION,
                paneflow_api::history::API_MIN_REVISION,
                None,
            ),
            PATIENCE,
        ) {
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ) && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            other => break other.expect("the control upgrade answers"),
        }
    };
    match opened {
        Opened::Welcome(control) => control,
        Opened::Closed(reason) => panic!("the server closed the control connection: {reason:?}"),
        Opened::Refused(response) => panic!("the server refused /api/control: {}", response.status),
        Opened::Dropped => panic!("the server dropped the control connection"),
    }
}

pub(crate) fn stop_server(mut server: Server) {
    let child = server.child.take().expect("a running server");
    if !stop_child(&server.home, child) {
        panic!("the server did not exit after host.shutdown");
    }
}

pub(crate) fn stop_child(home: &Path, mut server: Child) -> bool {
    let endpoint = paneflow_home::host_endpoint_path(home);
    if let Ok(mut client) = HostClient::connect(&endpoint, &ClientHello::local("one-server-test")) {
        let _ = client.call("host.shutdown", json!({"force": true}));
    }
    let deadline = Instant::now() + PATIENCE;
    while Instant::now() < deadline {
        if matches!(server.try_wait(), Ok(Some(_))) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = server.kill();
    let _ = server.wait();
    false
}

#[test]
fn one_server_process_serves_host_and_worker_on_api_control() {
    let home = tempfile::tempdir().expect("a home");
    let server = start_server(home.path());

    let host = host_identity(home.path());
    let worker = worker_identity(home.path());
    assert_eq!(worker.endpoint, host.endpoint);
    let foreign = tempfile::tempdir().unwrap();
    assert!(
        matches!(paneflow_serve::bootstrap::probe(foreign.path(), &paneflow_home::host_endpoint_path(home.path())),paneflow_serve::bootstrap::Probe::Faulted(message) if message.contains("instead of"))
    );
    assert!(paneflow_host::bootstrap::legacy_host(home.path()).is_none());
    let response = control(home.path())
        .call("session.list", json!({}))
        .expect("session.list answers on /api/control");

    assert_eq!(
        host.pid,
        server.id(),
        "the host endpoint is served by the server"
    );
    assert_eq!(
        worker.pid,
        server.id(),
        "the worker API is served by the server"
    );
    assert!(
        worker.in_server,
        "the worker identity says it runs in the server"
    );
    assert_eq!(response.get("error"), None, "{response}");
    assert!(response["payload"]["sessions"].is_array(), "{response}");
    stop_server(server);
}

#[test]
fn a_starting_server_deletes_only_the_unfinished_writes_a_crash_left() {
    let home = tempfile::tempdir().expect("a home");
    let old = std::time::SystemTime::now() - Duration::from_secs(24 * 60 * 60);
    let place = |name: &str, is_old: bool| {
        let path = home.path().join(name);
        let file = std::fs::File::create(&path).expect("a file");
        if is_old {
            file.set_modified(old).expect("an old file");
        }
        path
    };
    let left_by_a_crash = place(".session.json.12.0.tmp", true);
    let kept = [
        place(".session.json.12.1.tmp", false),
        place("notes.12.0.tmp", true),
    ];

    let server = start_server(home.path());
    worker_identity(home.path());
    let deadline = Instant::now() + PATIENCE;
    while left_by_a_crash.exists() {
        assert!(
            Instant::now() < deadline,
            "the file of a crash is still there"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    assert!(kept.iter().all(|path| path.exists()));
    stop_server(server);
}

#[test]
fn a_second_server_on_the_same_home_exits_non_zero_naming_the_running_server() {
    let home = tempfile::tempdir().expect("a home");
    let first = start_server(home.path());
    let running = host_identity(home.path());

    let second = Command::new(server_executable())
        .arg("--home")
        .arg(home.path())
        .arg("serve")
        .stdin(Stdio::null())
        .output()
        .expect("the second server runs");

    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(!second.status.success(), "{stderr}");
    assert!(
        stderr.contains(&format!("pid {}", running.pid)),
        "the refusal names the running server: {stderr}"
    );
    stop_server(first);
}

#[test]
fn the_worker_part_of_a_server_refuses_to_stop_alone() {
    let home = tempfile::tempdir().expect("a home");
    let server = start_server(home.path());
    let worker = worker_identity(home.path());

    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let mut control = HostClient::connect(&endpoint, &ClientHello::control("one-server-test"))
        .expect("worker hello");
    let refused = control
        .call(paneflow_serve::protocol::METHOD_WORKER_SHUTDOWN, json!({}))
        .expect_err("the worker part refuses worker.shutdown")
        .to_string();
    drop(control);

    assert!(
        refused.contains(&format!("pid {}", worker.pid)),
        "the refusal names the server: {refused}"
    );
    assert_eq!(worker_identity(home.path()).pid, server.id());
    stop_server(server);
}

fn own_process_connections(home: &Path) -> u64 {
    let endpoint = paneflow_home::host_endpoint_path(home);
    let mut client =
        HostClient::connect(&endpoint, &ClientHello::local("one-server-test")).expect("host hello");
    let status = client.call("host.status", json!({})).expect("host.status");
    status["counters"]["own_process_connections"]
        .as_u64()
        .unwrap_or_else(|| panic!("host.status reports no own_process_connections: {status}"))
}

#[test]
fn a_confirmed_restart_restores_both_workspaces() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    std::fs::write(
        home.join("paneflow.json"),
        json!({
            "default_shell": shell, "shell_integration": false,
            "terminal": {"program_resume": {"accept_elevated": true}}
        })
        .to_string(),
    )
    .unwrap();
    let mut server = start_server(home);
    worker_identity(home);
    let endpoint = paneflow_home::host_endpoint_path(home);
    let mut window =
        HostClient::connect(&endpoint, &ClientHello::local("one-server-test")).unwrap();
    for name in ["alpha", "beta"] {
        let cwd = home.join(name);
        std::fs::create_dir(&cwd).unwrap();
        HostClient::connect(
            &paneflow_home::host_endpoint_path(home),
            &ClientHello::control("one-server-test"),
        )
        .unwrap()
        .call("workspace.create", json!({"name": name, "cwd": cwd}))
        .unwrap();
    }
    let before = window.list(None).unwrap();
    assert_eq!(before.len(), 2);
    let reporter = &before[0];
    let command = format!(
        "\"{}\" resume-report report:paneflow-unknown-tool await\r",
        env!("CARGO_BIN_EXE_paneflow-session-fixture")
    );
    window
        .input(&reporter.session, reporter.generation, command.as_bytes())
        .unwrap();
    let deadline = Instant::now() + PATIENCE;
    let record = loop {
        let row = window.inspect(&reporter.session).unwrap();
        if let Some(record) = row.manifest.program_resume.records().first() {
            break record.id;
        }
        assert!(Instant::now() < deadline, "missing OSC 7577 report");
        std::thread::sleep(Duration::from_millis(50));
    };
    drop(window);
    let failed = paneflow_host::bootstrap::restart_host_with(home, "one-server-test", || {
        Ok(home.join("missing-successor"))
    });
    assert!(
        matches!(
            failed,
            Err(paneflow_host::bootstrap::BootstrapError::SpawnFailed { .. }
                | paneflow_host::bootstrap::BootstrapError::BreakawayDenied(_))
        ),
        "{failed:?}"
    );
    assert!(server.child.take().unwrap().wait().unwrap().success());
    let manifest = paneflow_host::manifest::manifest_path(home, &reporter.session);
    let persisted = paneflow_host::manifest::read_manifest(&manifest).unwrap();
    assert_eq!(
        persisted.program_resume.get(record).unwrap().argv,
        ["paneflow-unknown-tool"]
    );
    let successor = serve(home, &server_executable(), &["--restore"]);
    assert_eq!(host_identity(home).pid, successor.id());
    let mut window =
        HostClient::connect(&endpoint, &ClientHello::local("one-server-test")).unwrap();
    let deadline = Instant::now() + PATIENCE;
    while !before
        .iter()
        .all(|prior| window.inspect(&prior.session).unwrap().live)
    {
        assert!(Instant::now() < deadline, "a terminal never came back");
        std::thread::sleep(Duration::from_millis(50));
    }
    let resumed = window.inspect(&reporter.session).unwrap();
    assert!(
        resumed
            .resume_attempt
            .is_none_or(|attempt| attempt.outcome == paneflow_host::host::AttemptOutcome::Refused)
    );
    for prior in before {
        let row = window.inspect(&prior.session).unwrap();
        assert!(row.live);
        assert_eq!(row.manifest.generation, prior.generation.next());
        assert_eq!(Some(row.manifest.cwd.as_str()), prior.folder.here());
    }
    let mut link = control(home);
    let views = link.call("workspace.list", json!({})).unwrap();
    let rows = views["payload"]["workspaces"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        let view = link
            .call(
                "workspace.view",
                json!({"workspace_id": row["workspace_id"]}),
            )
            .unwrap();
        assert!(view["payload"]["workspace_id"].is_number(), "{view}");
    }
    stop_server(successor);
}

#[test]
fn a_layout_launch_creates_its_terminal_without_the_server_connecting_to_itself() {
    let home = tempfile::tempdir().expect("a home");
    let work = tempfile::tempdir().expect("a working directory");
    let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    std::fs::write(
        home.path().join("paneflow.json"),
        serde_json::to_vec(&json!({
            "default_shell": shell,
            "shell_integration": false,
        }))
        .unwrap(),
    )
    .unwrap();
    let server = start_server(home.path());
    worker_identity(home.path());

    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let mut control = HostClient::connect(&endpoint, &ClientHello::control("one-server-test"))
        .expect("worker hello");
    let created = control
        .call(
            "workspace.create",
            json!({"name": "launched", "cwd": work.path().display().to_string()}),
        )
        .expect("workspace.create answers");
    drop(control);
    let deadline = Instant::now() + PATIENCE;
    let sessions = loop {
        let mut client = HostClient::connect(
            &paneflow_home::host_endpoint_path(home.path()),
            &ClientHello::local("one-server-test"),
        )
        .expect("host hello");
        let rows = client.list(None).expect("session.list");
        if !rows.is_empty() || Instant::now() >= deadline {
            break rows;
        }
        std::thread::sleep(Duration::from_millis(50));
    };

    assert_eq!(created["title"], "launched", "{created}");
    assert_eq!(sessions.len(), 1, "the layout launch created one terminal");
    assert!(sessions[0].live, "the launched terminal runs");
    assert_eq!(
        own_process_connections(home.path()),
        0,
        "the server reached its own host through no endpoint"
    );
    stop_server(server);
}

#[test]
fn callers_on_both_public_connections_are_classified_in_process_with_no_peer_classify_request() {
    let home = tempfile::tempdir().expect("a home");
    let server = start_server(home.path());
    worker_identity(home.path());

    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let on_worker = HostClient::connect(&endpoint, &ClientHello::control("one-server-test"))
        .expect("worker hello")
        .call("system.whoami", json!({}))
        .expect("system.whoami answers on the worker API");
    let on_control = control(home.path())
        .call("system.whoami", json!({}))
        .expect("system.whoami answers on /api/control");

    assert_eq!(on_worker["principal"], "external", "{on_worker}");
    assert_eq!(
        on_control["payload"]["principal"], "external",
        "{on_control}"
    );
    assert_eq!(
        own_process_connections(home.path()),
        0,
        "classifying a caller sent no peer.classify to the server's own host"
    );
    stop_server(server);
}

const CONTROL_ONLY: &[&str] = &[
    "host.hello",
    "client.perform",
    "client.reply",
    "data.connect",
    "surface.own",
    "terminal.resize",
    "client.follow",
    "client.unfollow",
    "hosts.list",
    "hosts.put",
    "hosts.remove",
    "client.bootstrap",
    "workspace.attach",
    "workspace.attach_all",
    "layout.lease_ids",
    "layout.adopt",
];

const ENDS_THE_SERVER: &str = "server.stop";

fn control_outcome(response: &serde_json::Value) -> Result<(), String> {
    match response.get("error") {
        Some(error) => Err(error["message"].as_str().unwrap_or_default().to_string()),
        None => Ok(()),
    }
}

fn one_shot_outcome(home: &Path, method: &str) -> Result<(), String> {
    let response = paneflow_wire::client::call_once(
        &paneflow_home::host_endpoint_path(home),
        &json!({
            "api_revision": paneflow_api::history::API_REVISION,
            "method": method,
            "payload": {}
        }),
        Duration::from_secs(10),
    )
    .map_err(|error| format!("POST /api/call did not answer: {error}"))?;
    let body = response
        .json()
        .ok_or_else(|| "POST /api/call answered no JSON".to_string())?;
    control_outcome(&body)
}

#[test]
fn every_host_and_worker_request_agrees_on_api_control_and_api_call() {
    let home = tempfile::tempdir().expect("a home");
    let server = start_server(home.path());
    worker_identity(home.path());
    let catalog = paneflow_api::host_catalog().expect("the catalog builds");
    let mut lane = control(home.path());
    let mut compared = Vec::new();

    for descriptor in catalog.iter() {
        let method = descriptor.name();
        let owner = descriptor.spec.owner;
        if !matches!(
            owner,
            paneflow_api::Owner::Host | paneflow_api::Owner::Worker
        ) || descriptor.spec.reply == paneflow_api::Reply::Stream
            || CONTROL_ONLY.contains(&method)
            || method == ENDS_THE_SERVER
        {
            continue;
        }
        let over_control = control_outcome(&lane.call(method, json!({})).expect("a reply"));
        let over_call = one_shot_outcome(home.path(), method);
        if method == "server.status" {
            assert_eq!(over_control, Ok(()));
            assert_eq!(over_call, Ok(()));
            continue;
        }
        if matches!(
            method,
            "client.key"
                | "client.keys"
                | "client.action"
                | "surface.event"
                | "server.pairing.open"
                | "server.pairing.confirm"
                | "server.pairing.reject"
                | "server.pairing.remove"
        ) {
            assert_ne!(over_control, Err(format!("method not found: {method}")));
            assert!(over_control.is_err());
            assert_eq!(over_call, over_control);
            continue;
        }
        if let Err(message) = &over_control {
            assert_ne!(message, &format!("method not found: {method}"));
        }
        assert_eq!(over_call, over_control, "{method} on POST /api/call");
        compared.push(method);
    }

    assert!(compared.len() >= 50, "{compared:?}");
    assert!(compared.contains(&"workspace.view"));
    stop_server(server);
}

#[test]
fn streams_on_api_control_name_the_connection_that_carries_them() {
    let home = tempfile::tempdir().expect("a home");
    let server = start_server(home.path());
    worker_identity(home.path());
    let mut lane = control(home.path());

    for (method, instead) in [
        ("session.attach", "data.connect"),
        ("session.output", "data.connect"),
        ("agent.follow", "workspace.attach"),
        ("events.follow", "workspace.attach"),
    ] {
        let response = lane.call(method, json!({})).expect("a reply");
        assert_eq!(response["error"]["code"], "not_supported", "{response}");
        let message = response["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains(instead), "{method}: {message}");
    }
    stop_server(server);
}

const PANE_CLIENT_ENV: &str = "PANEFLOW_TEST_CONTROL_PANE_ENDPOINT";
const PANE_METHOD_ENV: &str = "PANEFLOW_TEST_CONTROL_PANE_METHOD";
const PANE_PARAMS_ENV: &str = "PANEFLOW_TEST_CONTROL_PANE_PARAMS";

#[test]
#[ignore = "helper subprocess"]
fn control_pane_client() {
    let Some(endpoint) = std::env::var_os(PANE_CLIENT_ENV) else {
        return;
    };
    let mut hello = paneflow_wire::client::hello(1, 1, None);
    hello["client"]["kind"] = json!("app");
    let answer = match Control::open(Path::new(&endpoint), &hello, Duration::from_secs(10)) {
        Ok(Opened::Welcome(mut control)) => control
            .call(
                &std::env::var(PANE_METHOD_ENV).unwrap_or_else(|_| "system.whoami".to_string()),
                std::env::var(PANE_PARAMS_ENV)
                    .ok()
                    .and_then(|raw| serde_json::from_str(&raw).ok())
                    .unwrap_or_else(|| json!({})),
            )
            .unwrap_or_else(|error| json!({"error": error.to_string()})),
        _ => json!({"error": "the control connection did not open"}),
    };
    println!("control-whoami {answer}");
    std::thread::sleep(Duration::from_secs(30));
}

#[test]
fn a_caller_in_a_pane_is_the_pane_principal_on_api_control_even_when_it_claims_the_app() {
    let home = tempfile::tempdir().expect("a home");
    std::fs::write(
        home.path().join("paneflow.json"),
        serde_json::to_vec(&json!({
            "shell_integration": false,

        }))
        .unwrap(),
    )
    .unwrap();
    let server = start_server(home.path());
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    host_identity(home.path());
    let mut client =
        HostClient::connect(&endpoint, &ClientHello::local("one-server-test")).expect("host hello");
    let request = paneflow_host::CreateSession {
        shell: Some(std::env::current_exe().unwrap().display().to_string()),
        args: [
            child::name(control_pane_client),
            "--exact",
            "--ignored",
            "--nocapture",
        ]
        .map(str::to_string)
        .to_vec(),
        env: [(PANE_CLIENT_ENV.to_string(), endpoint.display().to_string())]
            .into_iter()
            .collect(),
        cwd: Some(std::env::temp_dir().display().to_string()),
        cols: Some(400),
        rows: Some(40),
        ..paneflow_host::CreateSession::default()
    };
    let session = client
        .create(&request)
        .expect("the pane starts")
        .manifest
        .session;
    let deadline = Instant::now() + PATIENCE;
    let line = loop {
        let text = client.text(&session).expect("session.text").text;
        if let Some(line) = text.lines().find(|line| line.contains("control-whoami ")) {
            break line.to_string();
        }
        assert!(Instant::now() < deadline, "the pane never answered: {text}");
        std::thread::sleep(Duration::from_millis(50));
    };

    let reply: serde_json::Value = serde_json::from_str(
        line.split_once("control-whoami ")
            .map(|(_, reply)| reply.trim())
            .unwrap_or_default(),
    )
    .unwrap_or_else(|error| panic!("{error}: {line}"));
    assert_eq!(reply["payload"]["principal"], "pane", "{reply}");
    assert_eq!(reply["payload"]["session"], session.to_string(), "{reply}");
    stop_server(server);
}

fn pane_answer(
    client: &mut HostClient,
    endpoint: &Path,
    workspace: Option<paneflow_config::schema::WorkspaceId>,
    method: &str,
) -> serde_json::Value {
    pane_answer_with(client, endpoint, workspace, method, &json!({}))
}

fn pane_answer_with(
    client: &mut HostClient,
    endpoint: &Path,
    workspace: Option<paneflow_config::schema::WorkspaceId>,
    method: &str,
    params: &serde_json::Value,
) -> serde_json::Value {
    let request = paneflow_host::CreateSession {
        shell: Some(std::env::current_exe().unwrap().display().to_string()),
        args: [
            child::name(control_pane_client),
            "--exact",
            "--ignored",
            "--nocapture",
        ]
        .map(str::to_string)
        .to_vec(),
        env: [
            (PANE_CLIENT_ENV.to_string(), endpoint.display().to_string()),
            (PANE_METHOD_ENV.to_string(), method.to_string()),
            (PANE_PARAMS_ENV.to_string(), params.to_string()),
        ]
        .into_iter()
        .collect(),
        cwd: Some(std::env::temp_dir().display().to_string()),
        workspace,
        cols: Some(400),
        rows: Some(40),
        ..paneflow_host::CreateSession::default()
    };
    let session = client
        .create(&request)
        .expect("the pane starts")
        .manifest
        .session;
    let deadline = Instant::now() + PATIENCE;
    let line = loop {
        let text = client.text(&session).expect("session.text").text;
        if let Some(line) = text.lines().find(|line| line.contains("control-whoami ")) {
            break line.to_string();
        }
        assert!(Instant::now() < deadline, "the pane never answered: {text}");
        std::thread::sleep(Duration::from_millis(50));
    };
    serde_json::from_str(
        line.split_once("control-whoami ")
            .map(|(_, reply)| reply.trim())
            .unwrap_or_default(),
    )
    .unwrap_or_else(|error| panic!("{error}: {line}"))
}

#[test]
fn with_no_window_open_the_server_answers_every_read_from_its_own_state() {
    let home = tempfile::tempdir().expect("a home");
    let work = tempfile::tempdir().expect("a working directory");
    let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    std::fs::write(
        home.path().join("paneflow.json"),
        serde_json::to_vec(&json!({
            "default_shell": shell,
            "shell_integration": false,

        }))
        .unwrap(),
    )
    .unwrap();
    let server = start_server(home.path());
    worker_identity(home.path());
    HostClient::connect(
        &paneflow_home::host_endpoint_path(home.path()),
        &ClientHello::control("one-server-test"),
    )
    .expect("worker hello")
    .call(
        "workspace.create",
        json!({"name": "served", "cwd": work.path().display().to_string()}),
    )
    .expect("workspace.create answers");
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let mut client =
        HostClient::connect(&endpoint, &ClientHello::local("one-server-test")).expect("host hello");
    let deadline = Instant::now() + PATIENCE;
    let launched = loop {
        if let Some(row) = client.list(None).expect("session.list").into_iter().next() {
            break row;
        }
        assert!(
            Instant::now() < deadline,
            "the workspace launched no terminal"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    let session = launched.session.to_string();
    let mut lane = control(home.path());
    let mut call = |method: &str, params: serde_json::Value| {
        let reply = lane.call(method, params).expect("a reply");
        assert!(reply.get("error").is_none(), "{method}: {reply}");
        reply["payload"].clone()
    };

    let listed = call("surface.list", json!({}));
    assert!(listed.to_string().contains(&session), "{listed}");
    let deadline = Instant::now() + PATIENCE;
    let read = loop {
        let read = call("surface.read", json!({"session": session}));
        if read["text"]
            .as_str()
            .is_some_and(|text| text.contains("Microsoft") || text.contains('$'))
            || Instant::now() >= deadline
        {
            break read;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(read["text"].is_string(), "{read}");
    let found = call(
        "surface.search",
        json!({"session": session, "pattern": "."}),
    );
    assert!(found.is_object(), "{found}");
    let status = call("surface.status", json!({"session": session}));
    assert!(status.to_string().contains(&session), "{status}");
    let fleet = call("fleet.list", json!({}));
    assert!(fleet.is_object() || fleet.is_array(), "{fleet}");
    let workspaces = call("workspace.list", json!({}));
    assert_eq!(
        workspaces["workspaces"][0]["title"], "served",
        "{workspaces}"
    );
    assert_eq!(workspaces["workspaces"][0]["panes"], 1, "{workspaces}");

    let unknown = lane
        .call(
            "surface.read",
            json!({"session": paneflow_config::schema::SessionId::new().to_string()}),
        )
        .expect("a reply");
    assert_eq!(unknown["error"]["code"], "not_found", "{unknown}");

    let current = pane_answer(
        &mut client,
        &endpoint,
        launched.workspace.clone(),
        "workspace.current",
    );
    assert_eq!(current["payload"]["title"], "served", "{current}");
    assert_eq!(
        own_process_connections(home.path()),
        0,
        "the server answered from its own state"
    );
    stop_server(server);
}

fn server_with_a_terminal() -> (tempfile::TempDir, Server, String) {
    server_with_a_terminal_and_init(None)
}

fn surface_in_the_layout(lane: &mut Control, session: &str) -> u64 {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let listed = lane
            .call("workspace.list", json!({}))
            .expect("workspace.list answers");
        let workspace = listed["payload"]["workspaces"][0]["workspace_id"].clone();
        let view = lane
            .call("workspace.view", json!({"workspace_id": workspace}))
            .expect("workspace.view answers");
        let shown = &view["payload"]["tabs"][0]["panes"][0]["surfaces"][0];
        if shown["session"] == session
            && let Some(surface) = shown["surface_id"].as_u64()
        {
            return surface;
        }
        assert!(
            Instant::now() < deadline,
            "no surface shows {session}: {listed} {view}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn server_with_a_terminal_and_init(init_lua: Option<&str>) -> (tempfile::TempDir, Server, String) {
    let home = tempfile::tempdir().expect("a home");
    if let Some(source) = init_lua {
        std::fs::write(paneflow_home::init_lua_path_in(home.path()), source).unwrap();
    }
    let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    std::fs::write(
        home.path().join("paneflow.json"),
        serde_json::to_vec(&json!({
            "default_shell": shell,
            "shell_integration": false,
        }))
        .unwrap(),
    )
    .unwrap();
    let server = start_server(home.path());
    worker_identity(home.path());
    HostClient::connect(
        &paneflow_home::host_endpoint_path(home.path()),
        &ClientHello::control("one-server-test"),
    )
    .expect("worker hello")
    .call(
        "workspace.create",
        json!({"name": "typed", "cwd": std::env::temp_dir().display().to_string()}),
    )
    .expect("workspace.create answers");
    let mut client = HostClient::connect(
        &paneflow_home::host_endpoint_path(home.path()),
        &ClientHello::local("one-server-test"),
    )
    .expect("host hello");
    let deadline = Instant::now() + PATIENCE;
    let session = loop {
        if let Some(row) = client.list(None).expect("session.list").into_iter().next() {
            break row.session.to_string();
        }
        assert!(
            Instant::now() < deadline,
            "the workspace launched no terminal"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    (home, server, session)
}

fn file_of(home: &Path, word: &str) -> PathBuf {
    home.join(format!("{word}.written"))
}

fn into_its_file(home: &Path, word: &str) -> String {
    format!(">\"{}\"", file_of(home, word).display())
}

fn command_writing(home: &Path, word: &str) -> String {
    format!("echo {word}{}", into_its_file(home, word))
}

fn wait_until_written(home: &Path, word: &str, mut screen: impl FnMut() -> serde_json::Value) {
    let deadline = Instant::now() + PATIENCE;
    while std::fs::read_to_string(file_of(home, word)).map_or(true, |seen| seen.trim() != word) {
        assert!(
            Instant::now() < deadline,
            "the terminal never ran the command that writes {word}: {}",
            screen()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn with_no_window_open_the_server_writes_text_and_keystrokes_to_the_pty() {
    let (home, server, session) = server_with_a_terminal();
    let mut lane = control(home.path());
    let mut call = |method: &str, params: serde_json::Value| {
        let reply = lane.call(method, params).expect("a reply");
        assert!(reply.get("error").is_none(), "{method}: {reply}");
        reply["payload"].clone()
    };
    call(
        "surface.send_text",
        json!({"session": session, "text": "echo pf-ke"}),
    );
    call(
        "surface.send_keystroke",
        json!({"session": session, "keystroke": "y"}),
    );
    call(
        "surface.send_text",
        json!({"session": session, "text": into_its_file(home.path(), "pf-key"), "submit": true}),
    );
    wait_until_written(home.path(), "pf-key", || {
        call("surface.read", json!({"session": session}))
    });
    stop_server(server);
}

const GESTURE_ACTIONS: &str = r#"local function try(method, params)
  local answer, message = paneflow.call(method, params)
  return { done = answer ~= nil, message = message }
end
paneflow.action{ name = 'type_it', title = 'Type it', args = { surface_id = 'integer', text = 'string' }, run = function(ctx, args)
  return {
    text = try('surface.send_text', { surface_id = args.surface_id, text = args.text, submit = true }),
    keystroke = try('surface.send_keystroke', { surface_id = args.surface_id, keystroke = 'backspace' }),
  }
end }
paneflow.action{ name = 'replay', title = 'Replay', run = function()
  return { replay = try('debug.scroll_replay', { surface_id = 1, events = {} }) }
end }"#;

fn app_link(home: &Path) -> Box<Control> {
    let mut hello = paneflow_wire::client::hello(1, 1, None);
    hello["client"]["kind"] = json!("app");
    match Control::open(&paneflow_home::host_endpoint_path(home), &hello, PATIENCE)
        .expect("the control upgrade answers")
    {
        Opened::Welcome(control) => control,
        _ => panic!("the server refused the app link"),
    }
}

fn init_loaded(link: &mut Control) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let status = link
            .call("config.status", json!({}))
            .expect("config.status answers");
        if status["payload"]["loaded_at_ms"].is_u64() {
            assert_eq!(status["payload"]["problems"], json!([]), "{status}");
            return;
        }
        assert!(Instant::now() < deadline, "init.lua never loaded: {status}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_lua_run_types_for_any_caller_and_performs_only_in_the_window_that_started_it() {
    let (home, server, session) = server_with_a_terminal_and_init(Some(GESTURE_ACTIONS));
    let mut window = app_link(home.path());
    let whoami = window
        .call("system.whoami", json!({}))
        .expect("whoami answers");
    assert_eq!(whoami["payload"]["principal"], "window", "{whoami}");
    init_loaded(&mut window);
    let surface = surface_in_the_layout(&mut window, &session);
    let mut outside = control(home.path());

    let typed = |word: String| command_writing(home.path(), &word);

    for origin in ["key", "palette"] {
        let claimed = outside
            .call(
                "action.invoke",
                json!({"name": "type_it", "args": {"surface_id": surface, "text": typed(format!("pf-outside-{origin}"))},
                       "ctx": {"origin": origin, "grant": "g-123"}}),
            )
            .expect("action.invoke answers");
        for write in ["text", "keystroke"] {
            let attempt = &claimed["payload"]["result"][write];
            assert_eq!(attempt["done"], true, "{origin} {write}: {claimed}");
        }
        let replayed = outside
            .call(
                "action.invoke",
                json!({"name": "replay", "ctx": {"origin": origin}}),
            )
            .expect("action.invoke answers");
        assert_eq!(
            replayed["payload"]["result"]["replay"]["done"], false,
            "{origin}: {replayed}"
        );
        let foreign = outside
            .call(
                "action.invoke",
                json!({"name": "replay", "ctx": {"origin": origin, "client_id": window.client_id()}}),
            )
            .expect("action.invoke answers");
        assert_eq!(foreign["error"]["code"], "refused", "{origin}: {foreign}");
    }

    for origin in ["key", "palette"] {
        let ran = window
            .call(
                "action.invoke",
                json!({"name": "type_it", "args": {"surface_id": surface, "text": typed(format!("pf-gesture-{origin}"))},
                       "ctx": {"origin": origin}}),
            )
            .expect("action.invoke answers");
        for write in ["text", "keystroke"] {
            assert_eq!(
                ran["payload"]["result"][write]["done"], true,
                "{origin} {write}: {ran}"
            );
        }
    }
    for word in [
        "pf-outside-key",
        "pf-outside-palette",
        "pf-gesture-key",
        "pf-gesture-palette",
    ] {
        wait_until_written(home.path(), word, || {
            window
                .call("surface.read", json!({"session": session}))
                .expect("surface.read answers")
        });
    }
    window.set_timeout(Duration::from_millis(500));
    let quiet_until = Instant::now() + Duration::from_secs(2);
    while let (true, Ok(event)) = (Instant::now() < quiet_until, window.event()) {
        assert_ne!(
            event["payload"]["type"], "client.perform",
            "an outside run reached the window: {event}"
        );
    }
    outside.close();
    window.close();
    stop_server(server);
}

const DEFERRED_ACTIONS: &str = r#"local late = nil
local function write(args)
  local answer, message = paneflow.call('surface.send_text', { surface_id = args.surface_id, text = args.text, submit = true })
  return { done = answer ~= nil, message = message }
end
paneflow.action{ name = 'defer_write', title = 'Defer write', args = { surface_id = 'integer', text = 'string' }, run = function(ctx, args)
  local outcome = nil
  paneflow.after(0, function() outcome = write(args) end)
  while outcome == nil do paneflow.sleep(0.05) end
  return outcome
end }
paneflow.action{ name = 'write_later', title = 'Write later', args = { surface_id = 'integer', text = 'string' }, run = function(ctx, args)
  late = nil
  paneflow.after(0.3, function() late = write(args) end)
  return { started = true }
end }
paneflow.action{ name = 'late_outcome', title = 'Late outcome', run = function()
  return late or { pending = true }
end }
local handed, booted = nil, nil
paneflow.every(0.1, function()
  if handed then booted = write(handed); handed = nil end
end)
paneflow.action{ name = 'hand_to_init_timer', title = 'Hand to init timer', args = { surface_id = 'integer', text = 'string' }, run = function(ctx, args)
  booted = nil
  handed = args
  return { started = true }
end }
paneflow.action{ name = 'init_timer_outcome', title = 'Init timer outcome', run = function()
  return booted or { pending = true }
end }"#;

struct DeferredRig {
    server: Server,
    home: tempfile::TempDir,
    session: String,
    surface: u64,
    window: Box<Control>,
}

impl DeferredRig {
    fn start() -> Self {
        let (home, server, session) = server_with_a_terminal_and_init(Some(DEFERRED_ACTIONS));
        let mut window = app_link(home.path());
        init_loaded(&mut window);
        let surface = surface_in_the_layout(&mut window, &session);
        Self {
            home,
            server,
            session,
            surface,
            window,
        }
    }

    fn invoke_from_window(&mut self, name: &str, text: &str) -> serde_json::Value {
        invoke_deferred(&mut self.window, self.surface, name, text)
    }

    fn invoke_from_outside(&self, name: &str, text: &str) -> serde_json::Value {
        let mut outside = control(self.home.path());
        let answer = invoke_deferred(&mut outside, self.surface, name, text);
        outside.close();
        answer
    }

    fn outcome_of(&mut self, action: &str) -> serde_json::Value {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let outcome = self
                .window
                .call("action.invoke", json!({"name": action}))
                .expect("action.invoke answers");
            if outcome["payload"]["result"]["pending"] != true {
                return outcome;
            }
            assert!(Instant::now() < deadline, "{action} never settled");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn typing(&self, word: &str) -> String {
        command_writing(self.home.path(), word)
    }

    fn wait_until_written(&mut self, word: &str) {
        let (window, session) = (&mut self.window, &self.session);
        wait_until_written(self.home.path(), word, || {
            window
                .call("surface.read", json!({"session": session}))
                .expect("surface.read answers")
        });
    }

    fn stop(self) {
        self.window.close();
        stop_server(self.server);
    }
}

fn invoke_deferred(link: &mut Control, surface: u64, name: &str, text: &str) -> serde_json::Value {
    link.call(
        "action.invoke",
        json!({"name": name, "args": {"surface_id": surface, "text": text}, "ctx": {"origin": "palette"}}),
    )
    .expect("action.invoke answers")
}

fn written_by_the_window_after(rig: &mut DeferredRig, refused: &str) {
    let command = rig.typing("pf-deferred-window");
    let written = rig.invoke_from_window("defer_write", &command);
    assert_eq!(written["payload"]["result"]["done"], true, "{written}");
    rig.wait_until_written("pf-deferred-window");
    assert!(!file_of(rig.home.path(), refused).exists(), "{refused} ran");
}

#[test]
fn a_deferred_write_of_a_run_an_outside_caller_started_still_writes() {
    let mut rig = DeferredRig::start();
    let deferred = rig.invoke_from_outside("defer_write", &rig.typing("pf-deferred-outside"));
    assert_eq!(deferred["payload"]["result"]["done"], true, "{deferred}");
    rig.wait_until_written("pf-deferred-outside");
    rig.stop();
}

#[test]
fn a_deferred_write_of_a_live_window_run_still_writes() {
    let mut rig = DeferredRig::start();
    written_by_the_window_after(&mut rig, "pf-never-sent");
    rig.stop();
}

#[test]
fn a_deferred_write_that_fires_after_its_run_ended_does_not_write() {
    let mut rig = DeferredRig::start();
    let command = rig.typing("pf-deferred-late");
    let started = rig.invoke_from_window("write_later", &command);
    assert_eq!(started["payload"]["result"]["started"], true, "{started}");
    let late = rig.outcome_of("late_outcome");
    assert_eq!(late["payload"]["result"]["done"], false, "{late}");
    written_by_the_window_after(&mut rig, "pf-deferred-late");
    rig.stop();
}

#[test]
fn an_init_timer_no_run_started_writes_as_any_local_program_does() {
    let mut rig = DeferredRig::start();
    let command = rig.typing("pf-deferred-init");
    let handed = rig.invoke_from_window("hand_to_init_timer", &command);
    assert_eq!(handed["payload"]["result"]["started"], true, "{handed}");
    let booted = rig.outcome_of("init_timer_outcome");
    assert_eq!(booted["payload"]["result"]["done"], true, "{booted}");
    rig.wait_until_written("pf-deferred-init");
    rig.stop();
}

fn plain_home() -> tempfile::TempDir {
    let home = tempfile::tempdir().expect("a home");
    std::fs::write(
        home.path().join("paneflow.json"),
        serde_json::to_vec(&json!({
            "shell_integration": false,
        }))
        .unwrap(),
    )
    .unwrap();
    home
}

fn trace_of(span_us: u64) -> serde_json::Value {
    json!([
        {"t_us": 0, "kind": "lines", "dx": 0.0, "dy": 1.0, "phase": "moved", "source": "wheel"},
        {"t_us": span_us, "kind": "lines", "dx": 0.0, "dy": 1.0, "phase": "moved", "source": "wheel"},
    ])
}

fn answering_window(
    mut window: Box<Control>,
    performs: usize,
) -> std::thread::JoinHandle<Vec<serde_json::Value>> {
    std::thread::spawn(move || {
        window.set_timeout(PATIENCE);
        let mut asked = Vec::new();
        while asked.len() < performs
            && let Ok(event) = window.event()
        {
            if event["payload"]["type"] != "client.perform" {
                continue;
            }
            let perform = event["payload"]["payload"].clone();
            window
                .call(
                    "client.reply",
                    json!({"request_id": perform["request_id"], "result": {"replayed": true}}),
                )
                .expect("client.reply answers");
            asked.push(perform);
        }
        asked
    })
}

#[test]
fn a_replay_its_client_perform_cannot_wait_for_is_refused_before_it_reaches_the_window() {
    let home = plain_home();
    let server = start_server(home.path());
    worker_identity(home.path());
    let window = control(home.path());
    let window_id = window.client_id().to_string();
    let answered = answering_window(window, 1);
    let mut caller = control(home.path());
    let mut replay = |span_us: u64, timeout_ms: u64| {
        caller
            .call(
                "client.perform",
                json!({"client_id": window_id, "action": "scroll_replay", "timeout_ms": timeout_ms,
                       "args": {"surface_id": 1, "events": trace_of(span_us)}}),
            )
            .expect("client.perform answers")
    };

    let past_the_wait = replay(2_000_000, 1_000);
    assert_eq!(
        past_the_wait["error"]["code"], "bad_request",
        "{past_the_wait}"
    );
    assert!(
        past_the_wait["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("timeout_ms"),
        "{past_the_wait}"
    );
    let past_any_wait = replay(25_000_000, 30_000);
    assert_eq!(
        past_any_wait["error"]["code"], "bad_request",
        "{past_any_wait}"
    );
    assert!(
        past_any_wait["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("at most 20000 ms"),
        "{past_any_wait}"
    );
    let within = replay(1_000_000, 5_000);
    assert_eq!(
        within["payload"],
        json!({"result": {"replayed": true}, "performed_by": window_id}),
        "{within}"
    );

    let asked = answered.join().expect("the window thread ends");
    assert_eq!(
        asked[0]["args"]["events"][1]["t_us"], 1_000_000,
        "only the replay that fits reached the window: {asked:?}"
    );
    stop_server(server);
}

#[test]
fn a_window_action_a_pane_asks_for_reaches_the_window_and_a_read_names_the_pane() {
    let home = plain_home();
    let server = start_server(home.path());
    worker_identity(home.path());
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let window = control(home.path());
    let performs = [
        json!({"client_id": window.client_id(), "action": "scroll_replay",
               "args": {"surface_id": 1, "events": []}}),
        json!({"client_id": window.client_id(), "action": "surface_read",
               "args": {"surface_id": 1}}),
    ];
    let answered = answering_window(window, 2 * performs.len());
    let mut client =
        HostClient::connect(&endpoint, &ClientHello::local("one-server-test")).expect("host hello");

    for perform in &performs {
        let workspace_less =
            pane_answer_with(&mut client, &endpoint, None, "client.perform", perform);
        assert_eq!(
            workspace_less["payload"],
            json!({"replayed": true}),
            "{workspace_less}"
        );
        let in_a_workspace = pane_answer_with(
            &mut client,
            &endpoint,
            Some(paneflow_config::schema::WorkspaceId::new()),
            "client.perform",
            perform,
        );
        assert_eq!(
            in_a_workspace["payload"],
            json!({"replayed": true}),
            "{in_a_workspace}"
        );
    }

    let asked = answered.join().expect("the window thread ends");
    assert_eq!(asked.len(), 2 * performs.len(), "{asked:?}");
    let sessions: Vec<String> = client
        .list(None)
        .expect("session.list")
        .into_iter()
        .map(|row| row.session.to_string())
        .collect();
    for perform in asked
        .iter()
        .filter(|perform| perform["action"] == "surface_read")
    {
        let scope = perform["args"]["scope_session"]
            .as_str()
            .unwrap_or_default();
        assert!(sessions.iter().any(|session| session == scope), "{perform}");
    }
    stop_server(server);
}

#[test]
fn client_perform_reaches_the_named_client_and_returns_its_reply() {
    let home = tempfile::tempdir().expect("a home");
    let server = start_server(home.path());
    worker_identity(home.path());
    let mut target = control(home.path());
    let target_id = target.client_id().to_string();
    let answering = std::thread::spawn(move || {
        let event = target.event().expect("the perform event arrives");
        let asked = event["payload"]["payload"].clone();
        assert_eq!(event["payload"]["type"], "client.perform", "{event}");
        assert_eq!(asked["action"], "counters", "{event}");
        let replied = target
            .call(
                "client.reply",
                json!({"request_id": asked["request_id"], "result": {"root_renders": 7}}),
            )
            .expect("client.reply answers");
        assert_eq!(replied["payload"]["delivered"], true, "{replied}");
        target
    });

    let mut caller = control(home.path());
    let performed = caller
        .call(
            "client.perform",
            json!({"client_id": target_id, "action": "counters", "args": {}, "timeout_ms": 20000}),
        )
        .expect("client.perform answers");
    assert_eq!(
        performed["payload"],
        json!({"result": {"root_renders": 7}, "performed_by": target_id}),
        "{performed}"
    );
    let target = answering.join().expect("the target answered");

    let unknown = caller
        .call(
            "client.perform",
            json!({"client_id": "nobody", "action": "counters"}),
        )
        .expect("a reply");
    assert_eq!(unknown["error"]["code"], "not_found", "{unknown}");
    let writing = caller
        .call(
            "client.perform",
            json!({"client_id": target.client_id(), "action": "close_workspace"}),
        )
        .expect("a reply");
    assert_eq!(writing["error"]["code"], "not_supported", "{writing}");
    stop_server(server);
}

#[test]
fn a_client_that_never_answers_times_out_at_the_wait_its_caller_asked() {
    let home = tempfile::tempdir().expect("a home");
    let server = start_server(home.path());
    worker_identity(home.path());
    let silent = control(home.path());
    let mut caller = control(home.path());
    let reply = caller
        .call(
            "client.perform",
            json!({"client_id": silent.client_id(), "action": "counters", "timeout_ms": 200}),
        )
        .expect("a reply");
    assert_eq!(reply["error"]["code"], "timeout", "{reply}");
    let message = reply["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("200 ms"), "{message}");
    drop(silent);
    stop_server(server);
}

#[test]
fn with_no_window_open_the_server_answers_the_system_methods_itself() {
    let home = tempfile::tempdir().expect("a home");
    let server = start_server(home.path());
    worker_identity(home.path());
    let mut lane = control(home.path());
    let mut call = |method: &str, params: serde_json::Value| {
        let reply = lane.call(method, params).expect("a reply");
        assert!(reply.get("error").is_none(), "{method}: {reply}");
        reply["payload"].clone()
    };
    assert_eq!(call("system.ping", json!({})), json!({"pong": true}));
    let identity = call("system.identify", json!({}));
    assert_eq!(identity["name"], "Paneflow server", "{identity}");
    let capabilities = call("system.capabilities", json!({}));
    let methods = capabilities["methods"].to_string();
    for served in [
        "client.perform",
        "workspace.list",
        "surface.read",
        "session.create",
    ] {
        assert!(methods.contains(served), "{served}: {capabilities}");
    }
    let described = call("system.describe", json!({"method": "workspace.current"}));
    assert_eq!(described["callable"], true, "{described}");
    let whoami = call("system.whoami", json!({}));
    assert_eq!(whoami["principal"], "external", "{whoami}");
    stop_server(server);
}

const TEAM_STEPS_ENV: &str = "PANEFLOW_TEST_TEAM_STEPS";
const TEAM_GO_ENV: &str = "PANEFLOW_TEST_TEAM_GO";

#[test]
#[ignore = "helper subprocess"]
fn tmux_team_pane_client() {
    let (Some(endpoint), Some(steps)) = (
        std::env::var_os(PANE_CLIENT_ENV),
        std::env::var(TEAM_STEPS_ENV).ok(),
    ) else {
        return;
    };
    let team = std::env::var("PANEFLOW_TMUX_TEAM").unwrap_or_default();
    let surface: u64 = std::env::var("PANEFLOW_SURFACE_ID")
        .ok()
        .and_then(|raw| raw.parse().ok())
        .unwrap_or_default();
    let mut hello = paneflow_wire::client::hello(1, 1, None);
    hello["client"]["kind"] = json!("app");
    let Ok(Opened::Welcome(mut control)) =
        Control::open(Path::new(&endpoint), &hello, Duration::from_secs(10))
    else {
        println!("tmux-answer failed to open");
        return;
    };
    let steps: Vec<Vec<String>> = serde_json::from_str(&steps).unwrap_or_default();
    for (index, argv) in steps.into_iter().enumerate() {
        if argv.first().is_some_and(|verb| verb == "wait-for-go") {
            let go = std::env::var_os(TEAM_GO_ENV).map(std::path::PathBuf::from);
            let deadline = Instant::now() + PATIENCE;
            while go.as_ref().is_some_and(|go| !go.exists()) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
            continue;
        }
        if argv.first().is_some_and(|verb| verb == "whoami") {
            println!(
                "tmux-whoami {}",
                control.call("system.whoami", json!({})).unwrap_or_default()
            );
            continue;
        }
        let answer = control
            .call(
                "tmux.compat",
                json!({"team": team, "surface_id": surface, "argv": argv}),
            )
            .unwrap_or_else(|error| json!({"error": error.to_string()}));
        println!("tmux-answer {index} {answer}");
    }
    std::thread::sleep(Duration::from_secs(30));
}

fn live_launches(client: &mut HostClient) -> Vec<(String, BTreeMap<String, String>)> {
    let rows = client.list(None).unwrap_or_default();
    rows.into_iter()
        .filter_map(|row| client.inspect(&row.session).ok())
        .filter(|summary| summary.live)
        .map(|summary| {
            (
                summary.manifest.session.to_string(),
                summary.manifest.launch.env,
            )
        })
        .collect()
}

fn session_of_surface(client: &mut HostClient, surface: u64) -> Option<String> {
    live_launches(client)
        .into_iter()
        .find(|(_, env)| env.get("PANEFLOW_SURFACE_ID") == Some(&surface.to_string()))
        .map(|(session, _)| session)
}

fn team_members(client: &mut HostClient) -> Vec<u64> {
    live_launches(client)
        .into_iter()
        .filter(|(_, env)| env.get("PANEFLOW_TMUX_TEAM").map(String::as_str) == Some("team-alpha"))
        .filter_map(|(_, env)| env.get("PANEFLOW_SURFACE_ID")?.parse().ok())
        .collect()
}

fn tmux_answers(text: &str) -> BTreeMap<usize, serde_json::Value> {
    text.lines()
        .filter_map(|line| line.split_once("tmux-answer ").map(|(_, rest)| rest))
        .filter_map(|rest| rest.split_once(' '))
        .filter_map(|(index, reply)| {
            Some((
                index.parse().ok()?,
                serde_json::from_str(reply.trim()).ok()?,
            ))
        })
        .collect()
}

fn wait_for_answers(
    read: &mut dyn FnMut() -> String,
    count: usize,
) -> BTreeMap<usize, serde_json::Value> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let screen = read();
        let answers = tmux_answers(&screen);
        if answers.len() >= count {
            return answers;
        }
        assert!(Instant::now() < deadline, "the leader stopped: {screen}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn with_no_window_open_a_team_pane_drives_tmux_through_the_server() {
    let home = tempfile::tempdir().expect("a home");
    let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    std::fs::write(
        home.path().join("paneflow.json"),
        serde_json::to_vec(&json!({
            "default_shell": shell,
            "shell_integration": false,

        }))
        .unwrap(),
    )
    .unwrap();
    let server = start_server(home.path());
    worker_identity(home.path());
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    HostClient::connect(
        &paneflow_home::host_endpoint_path(home.path()),
        &ClientHello::control("one-server-test"),
    )
    .expect("worker hello")
    .call(
        "workspace.create",
        json!({"name": "team", "cwd": std::env::temp_dir().display().to_string()}),
    )
    .expect("workspace.create answers");
    let mut lane = control(home.path());
    let go = home.path().join("go");
    let steps = json!([
        ["whoami"],
        ["select-pane", "-T", "team-lead"],
        ["display-message", "-p", "#{pane_title}"],
        ["split-window", "-h", "-P", "-F", "#{pane_id}", "sleep 30"],
        ["list-panes", "-F", "#{pane_id}"],
        ["send-keys", "-t", "%1", "echo pf-team", "Enter"],
        ["wait-for-go"],
        ["kill-pane", "-t", "%1"],
        ["choose-tree"],
    ]);
    let client = format!(
        "{} {} --exact --ignored --nocapture",
        std::env::current_exe().unwrap().display(),
        child::name(tmux_team_pane_client)
    );
    let split = lane
        .call(
            "surface.split",
            json!({
                "direction": "vertical",
                "command": client,
                "env": {
                    "PANEFLOW_TMUX_TEAM": "team-alpha",
                    (PANE_CLIENT_ENV): endpoint.display().to_string(),
                    (TEAM_STEPS_ENV): steps.to_string(),
                    (TEAM_GO_ENV): go.display().to_string(),
                },
            }),
        )
        .expect("surface.split answers");
    let leader = split["payload"]["surface_id"]
        .as_u64()
        .unwrap_or_else(|| panic!("the leader did not split: {split}"));
    let mut sessions =
        HostClient::connect(&endpoint, &ClientHello::local("one-server-test")).expect("host hello");
    let mut read = |surface: u64| {
        let Some(session) = session_of_surface(&mut sessions, surface) else {
            return String::new();
        };
        lane.call("surface.read", json!({"session": session}))
            .map(|reply| {
                reply["payload"]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            })
            .unwrap_or_default()
    };

    let answers = wait_for_answers(&mut || read(leader), 5);
    assert_eq!(answers[&1]["payload"]["exit"], 0, "{}", answers[&1]);
    assert_eq!(
        answers[&2]["payload"]["stdout"], "team-lead",
        "{}",
        answers[&2]
    );
    let view = control(home.path())
        .call("layout.view", json!({}))
        .expect("layout.view answers");
    assert!(
        view.to_string().contains("team-lead"),
        "select-pane renamed nothing: {view}"
    );

    let mut members =
        HostClient::connect(&endpoint, &ClientHello::local("one-server-test")).expect("host hello");
    if cfg!(unix) {
        assert_eq!(answers[&3]["payload"]["stdout"], "%1", "{}", answers[&3]);
        assert_eq!(
            answers[&4]["payload"]["stdout"], "%0\n%1",
            "{}",
            answers[&4]
        );
        assert_eq!(answers[&5]["payload"]["exit"], 0, "{}", answers[&5]);
        let teammate = team_members(&mut members)
            .into_iter()
            .find(|surface| *surface != leader)
            .unwrap_or_else(|| panic!("the team split no pane"));
        let deadline = Instant::now() + PATIENCE;
        while !read(teammate).contains("pf-team") {
            assert!(
                Instant::now() < deadline,
                "send-keys never reached %1: {}",
                read(teammate)
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        std::fs::write(&go, b"go").expect("the go file");
        let answers = wait_for_answers(&mut || read(leader), 7);
        assert_eq!(answers[&7]["payload"]["exit"], 0, "{}", answers[&7]);
        assert_eq!(
            answers[&8]["error"]["code"], "not_supported",
            "{}",
            answers[&8]
        );
        let deadline = Instant::now() + PATIENCE;
        while team_members(&mut members).contains(&teammate) {
            assert!(Instant::now() < deadline, "kill-pane left %1 running");
            std::thread::sleep(Duration::from_millis(100));
        }
    } else {
        let refused = answers[&3]["payload"]["stderr"]
            .as_str()
            .unwrap_or_default();
        assert!(refused.contains("a shell would expand"), "{}", answers[&3]);
        assert_eq!(answers[&4]["payload"]["stdout"], "%0", "{}", answers[&4]);
        assert_eq!(team_members(&mut members), vec![leader]);
        std::fs::write(&go, b"go").expect("the go file");
        let answers = wait_for_answers(&mut || read(leader), 7);
        assert_eq!(
            answers[&8]["error"]["code"], "not_supported",
            "{}",
            answers[&8]
        );
    }
    stop_server(server);
}

#[test]
fn the_versioned_server_keeps_its_helpers_after_the_package_is_replaced() {
    use paneflow_host::helpers::file_name;

    let home = tempfile::tempdir().unwrap();
    let package = tempfile::tempdir().unwrap();
    let copy = package_copy(home.path(), package.path());
    let dir = copy.parent().unwrap();
    assert_eq!(
        dir.parent().unwrap(),
        paneflow_home::server_dir_in(home.path())
    );
    let old = paneflow_home::server_build_dir_in(home.path(), "0.1.0", &"1".repeat(64));
    std::fs::create_dir(&old).unwrap();
    std::fs::write(old.join(file_name("paneflow-host")), b"retired").unwrap();
    std::fs::write(old.join("server.lock"), b"").unwrap();
    let server = start_from(home.path(), &copy);
    assert_eq!(host_identity(home.path()).pid, server.id());
    assert!(!old.exists());
    package.close().unwrap();

    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let response = control(home.path())
        .call("server.status", json!({}))
        .unwrap();
    let identity = &response["payload"];
    let history = paneflow_api::history::History::shipped();
    assert_eq!(identity["pid"], server.id(), "{response}");
    use paneflow_host::work_counters::{HOST_COUNTERS, WORKER_COUNTERS};
    for name in HOST_COUNTERS.iter().chain(WORKER_COUNTERS) {
        assert!(identity["counters"][*name].is_u64(), "{name}: {identity}");
    }
    assert_eq!(identity["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(identity["api_revision"], history.newest());
    assert_eq!(identity["api_min_revision"], history.min());
    assert_eq!(identity["endpoint"], endpoint.display().to_string());
    assert_eq!(
        dir,
        paneflow_home::server_build_dir_in(
            home.path(),
            env!("CARGO_PKG_VERSION"),
            identity["build_id"].as_str().unwrap()
        )
    );
    assert!(identity["uptime_ms"].as_u64().is_some());
    let mut client =
        HostClient::connect(&endpoint, &ClientHello::local("one-server-test")).unwrap();
    let status = client.call("host.status", json!({})).unwrap();
    let helpers = dir.join("bin").canonicalize().unwrap();
    assert_eq!(
        Path::new(status["helpers"]["ai_hook_dir"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        helpers
    );
    let work = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let command = {
        std::fs::write(
            work.path().join("probe.cmd"),
            "paneflow-shim.exe argv-dump \"%PANEFLOW_BIN_DIR%\"\r\n",
        )
        .unwrap();
        ("cmd.exe", vec!["/d", "/c", ".\\probe.cmd"])
    };
    #[cfg(unix)]
    let command = (
        "/bin/sh",
        vec!["-c", "exec paneflow-shim argv-dump \"$PANEFLOW_BIN_DIR\""],
    );
    let session = client
        .create(&paneflow_host::CreateSession {
            shell: Some(command.0.into()),
            args: command.1.into_iter().map(String::from).collect(),
            cwd: Some(work.path().display().to_string()),
            ..Default::default()
        })
        .unwrap()
        .manifest
        .session;
    let pid = work.path().join("argv.pid");
    let deadline = Instant::now() + PATIENCE;
    while !pid.exists() {
        assert!(
            Instant::now() < deadline,
            "the probe wrote no argv dump: {:?}",
            client.text(&session).map(|screen| screen.text)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let argv = std::fs::read_to_string(work.path().join("argv.dump")).unwrap();
    assert_eq!(
        Path::new(argv.split('\0').nth(2).unwrap())
            .canonicalize()
            .unwrap(),
        helpers
    );
    let pid: u32 = std::fs::read_to_string(pid).unwrap().parse().unwrap();
    let facts = paneflow_host::owner_facts::read(pid, Default::default());
    let shim = facts
        .executable
        .known()
        .unwrap_or_else(|| panic!("the shim's image is unreadable: {argv:?}"));
    assert_eq!(
        Path::new(shim).canonicalize().unwrap(),
        helpers.join(file_name("paneflow-shim")),
        "argv {argv:?}"
    );
    stop_server(server);
}

#[test]
#[ignore = "helper subprocess"]
fn installed_controller() {
    let home = std::env::current_dir().unwrap();
    if let Some(copy) = std::env::var_os("PANEFLOW_TEST_COPY") {
        let server = start_from(&home, Path::new(&copy));
        assert_eq!(host_identity(&home).pid, server.id());
        let next = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                child::name(installed_controller),
                "--nocapture",
            ])
            .env_remove("PANEFLOW_TEST_COPY")
            .output()
            .unwrap();
        stop_server(server);
        assert!(next.status.success(), "{next:?}");
        return;
    }
    let endpoint = paneflow_home::host_endpoint_path(&home);
    let mut client =
        HostClient::connect(&endpoint, &ClientHello::local("paneflow-desktop")).unwrap();
    let host = client.call("system.whoami", json!({})).unwrap();
    let mut worker = HostClient::connect(
        &paneflow_home::host_endpoint_path(&home),
        &ClientHello::local("paneflow-desktop"),
    )
    .unwrap();
    worker
        .call("layout.attach", json!({"client":"window"}))
        .unwrap();
    let layout = worker.call("system.whoami", json!({})).unwrap();
    assert_eq!(
        (&host["principal"], &layout["principal"]),
        (&json!("window"), &json!("window"))
    );
}

#[test]
fn the_versioned_server_recognizes_the_next_window_of_its_installation() {
    let home = tempfile::tempdir().unwrap();
    let package = tempfile::tempdir().unwrap();
    let controller = package
        .path()
        .join(paneflow_host::genuine::WINDOW_EXECUTABLE_FILE_NAME);
    std::fs::copy(std::env::current_exe().unwrap(), &controller).unwrap();
    let copy = package_copy(home.path(), package.path());
    let first = Command::new(&controller)
        .args([
            "--ignored",
            "--exact",
            child::name(installed_controller),
            "--nocapture",
        ])
        .current_dir(home.path())
        .envs([("PANEFLOW_TEST_COPY", copy)])
        .output()
        .unwrap();
    assert!(first.status.success(), "{first:?}");
}

fn package_copy(home: &Path, package: &Path) -> PathBuf {
    use paneflow_host::helpers::file_name;
    let host = package.join(paneflow_host::bootstrap::SERVER_EXECUTABLE_FILE_NAME);
    std::fs::copy(server_executable(), &host).unwrap();
    let alias = paneflow_agent_config::RUNTIMES
        .iter()
        .find(|r| r.has_launch_shim())
        .unwrap()
        .detection
        .command_aliases[0];
    for helper in ["paneflow-ai-hook", "paneflow-resume", alias] {
        std::fs::copy(
            env!("CARGO_BIN_EXE_paneflow-session-fixture"),
            package.join(file_name(helper)),
        )
        .unwrap();
    }
    paneflow_serve::server_copy::publish(home, &host, package).unwrap()
}

#[test]
fn pairing_requires_local_configuration_and_reports_the_same_device_and_code() {
    use paneflow_host::pairing::Device;
    let home = tempfile::tempdir().unwrap();
    let server = start_server(home.path());
    let mut client = control(home.path());
    let open = || json!({"name":"Studio & 1"});
    let denied = client.call("server.pairing.open", open()).unwrap();
    assert_eq!(denied["error"]["code"], "not_supported", "{denied}");
    assert!(
        denied["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("Set a relay first")
    );
    std::fs::write(
        home.path().join("paneflow.json"),
        r#"{"server":{"pairing":{"listen":["127.0.0.1:0"]}}}"#,
    )
    .unwrap();
    let link = || {
        control(home.path())
            .call("server.pairing.open", open())
            .unwrap()["payload"]["link"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let first = link();
    assert!(first.starts_with("paneflow://pair?a=127.0.0.1:"));
    assert!(first.contains("&n=Studio+%26+1&t="));
    let device = Device::generate().unwrap();
    let request = device.request(&first, "Laptop").unwrap();
    assert_eq!(request.name, "Laptop");
    assert!(request.device_id.starts_with("ed25519:"));
    assert_eq!(request.device_id.len(), 72);
    assert_eq!(request.code.len(), 6);
    assert!(request.code.bytes().all(|b| b.is_ascii_digit()));
    assert_eq!(
        Device::generate()
            .unwrap()
            .request(&first, "Other")
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::AlreadyExists
    );
    let status = || {
        control(home.path())
            .call("server.status", json!({}))
            .unwrap()["payload"]["pairing"]
            .clone()
    };
    assert_eq!(status()["request"]["code"], json!(request.code));
    assert_eq!(status()["request"]["device_id"], json!(request.device_id));
    assert!(status()["request"]["requested_at"].is_string());
    let second = link();
    assert_ne!(first, second);
    assert!(status()["request"].is_null());
    assert!(status()["open_until"].is_string());
    assert_eq!(
        device.request(&first, "Laptop").unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert!(device.request(&second, "Laptop").is_ok());
    drop(client);
    stop_server(server);
}

#[test]
fn pairing_survives_restart_and_removal_cuts_off_live_and_resumed_control() {
    use paneflow_host::pairing::{Device, Entry};
    use paneflow_wire::client::{call_once, hello};
    let home = tempfile::tempdir().unwrap();
    let laptop = tempfile::tempdir().unwrap();
    let addr = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    std::fs::write(
        home.path().join("paneflow.json"),
        json!({"server":{"pairing":{"listen":[addr.to_string()]}}}).to_string(),
    )
    .unwrap();
    let server = start_server(home.path());
    let open = || {
        control(home.path())
            .call("server.pairing.open", json!({"name":"Studio"}))
            .unwrap()["payload"]["link"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let device = Device::generate().unwrap();
    let pending = device.begin(&open(), "Laptop").unwrap();
    let id = json!({"device_id":pending.request.device_id});
    let mut local = control(home.path());
    assert_eq!(
        local.call("server.pairing.unknown", id.clone()).unwrap()["error"]["code"],
        "method_not_found"
    );
    let rejected = local.call("server.pairing.reject", id.clone()).unwrap();
    assert_eq!(rejected["payload"]["device_id"], id["device_id"]);
    let still_open = &rejected["payload"]["pairing"];
    assert!(still_open["open_until"].is_string(), "{still_open}");
    assert_eq!(still_open["request"], json!(null));
    assert!(pending.wait(laptop.path()).is_err());
    local.call("server.pairing.close", json!({})).unwrap();
    assert_eq!(
        local.call("server.status", json!({})).unwrap()["payload"]["pairing"],
        json!({"state": "off", "accepts_direct": true})
    );
    let link = open();
    let pending = device.begin(&link, "Laptop").unwrap();
    assert_eq!(
        local
            .call(
                "server.pairing.confirm",
                json!({"device_id": format!("ed25519:{}", "0".repeat(64))})
            )
            .unwrap()["error"]["code"],
        "not_found"
    );
    assert_eq!(
        local
            .call("server.pairing.confirm", json!({"device_id":"other"}))
            .unwrap()["error"]["code"],
        "bad_request"
    );
    let confirmed = local.call("server.pairing.confirm", id.clone()).unwrap();
    let device = &confirmed["payload"]["pairing"]["devices"][0];
    assert_eq!(device["id"], id["device_id"]);
    assert!(device["paired_at"].is_string() && device["connected"].is_null());
    let entry = pending.wait(laptop.path()).unwrap();
    assert_eq!(entry.name(), "Studio");
    assert_eq!(
        Device::generate()
            .unwrap()
            .request(&link, "Other")
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::PermissionDenied
    );
    let fingerprint = entry.fingerprint();
    drop(local);
    stop_server(server);
    let server = start_server(home.path());
    let mut local = control(home.path());
    let endpoint = Entry::load(laptop.path(), &fingerprint)
        .unwrap()
        .endpoint()
        .unwrap();
    let connect = |token| Control::open(endpoint.clone(), &hello(1, 1, token), PATIENCE).unwrap();
    let Opened::Welcome(mut remote) = connect(None) else {
        panic!("expected a paired client")
    };
    let token = remote.reconnect_token().to_owned();
    let _other = Device::generate().unwrap().begin(&open(), "Other").unwrap();
    assert!(
        local.call("server.status", json!({})).unwrap()["payload"]["pairing"]["request"]
            .is_object()
    );
    let status = remote.call("server.status", json!({})).unwrap();
    assert!(status["payload"]["pid"].is_number() && status["payload"].get("pairing").is_none());
    for verb in [
        "open",
        "close",
        "confirm",
        "reject",
        "remove",
        "list",
        "set_relay",
    ] {
        let body = json!({"api_revision":paneflow_api::history::API_REVISION,"method":format!("server.pairing.{verb}"),"payload":id});
        assert_eq!(
            call_once(endpoint.clone(), &body, PATIENCE).unwrap().status,
            403
        );
    }
    let restart = json!({
        "api_revision": paneflow_api::history::API_REVISION,
        "method": "server.plugin_restart",
        "payload": {"name": "counter"},
    });
    assert_eq!(
        call_once(endpoint.clone(), &restart, PATIENCE)
            .unwrap()
            .status,
        403
    );
    let connected = local.call("server.status", json!({})).unwrap();
    assert_eq!(
        connected["payload"]["pairing"]["devices"][0]["connected"],
        true
    );
    let closed = local.call("server.pairing.close", json!({})).unwrap();
    assert!(closed["payload"]["pairing"]["open_until"].is_null());
    let removed = local.call("server.pairing.remove", id.clone()).unwrap();
    assert_eq!(removed["payload"]["device_id"], id["device_id"]);
    assert_eq!(removed["payload"]["pairing"]["state"], "off");
    assert!(remote.call("server.status", json!({})).is_err());
    for resume in [None, Some(token.as_str())] {
        assert!(matches!(connect(resume),Opened::Refused(r) if r.status==403));
    }
    drop(local);
    stop_server(server);
}

#[test]
fn pairing_removal_while_listening_is_disabled_survives_reactivation() {
    use paneflow_host::pairing::Device;
    use paneflow_wire::client::hello;
    let home = tempfile::tempdir().unwrap();
    let laptop = tempfile::tempdir().unwrap();
    let addr = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let config = home.path().join("paneflow.json");
    let enabled = json!({"server":{"pairing":{"listen":[addr.to_string()]}}}).to_string();
    std::fs::write(&config, &enabled).unwrap();
    let server = start_server(home.path());
    let mut local = control(home.path());
    let opened = local
        .call("server.pairing.open", json!({"name":"Studio"}))
        .unwrap();
    let pending = Device::generate()
        .unwrap()
        .begin(opened["payload"]["link"].as_str().unwrap(), "Laptop")
        .unwrap();
    let id = json!({"device_id":pending.request.device_id});
    assert_eq!(
        local.call("server.pairing.confirm", id.clone()).unwrap()["payload"]["device_id"],
        id["device_id"]
    );
    let endpoint = pending.wait(laptop.path()).unwrap().endpoint().unwrap();
    let connect = || Control::open(endpoint.clone(), &hello(1, 1, None), PATIENCE).unwrap();
    assert!(matches!(connect(), Opened::Welcome(_)));
    drop(local);
    stop_server(server);

    std::fs::write(&config, "{}").unwrap();
    let server = start_server(home.path());
    let mut local = control(home.path());
    assert!(std::net::TcpStream::connect(addr).is_err());
    let removal = local.call("server.pairing.remove", id.clone()).unwrap();
    drop(local);
    stop_server(server);

    std::fs::write(&config, &enabled).unwrap();
    let server = start_server(home.path());
    drop(control(home.path()));
    assert!(
        matches!(connect(),Opened::Refused(r) if r.status==403),
        "expected HTTP 403 after removal, got {removal}"
    );
    assert_eq!(removal["payload"]["device_id"], id["device_id"]);
    stop_server(server);
}
