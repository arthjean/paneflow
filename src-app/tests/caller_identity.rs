#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use paneflow_host::protocol::ClientHello;
use paneflow_host::{CreateSession, HostClient, SessionId};
use serde_json::Value;

#[path = "support/server.rs"]
mod support;
use support::{InProcessServer, ServerProcess};

fn paneflow(home: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_paneflow"));
    command
        .args(args)
        .env(paneflow_home::HOME_ENV, home)
        .env_remove(paneflow_home::SERVER_ENV)
        .env_remove("PANEFLOW_SOCKET_PATH")
        .env_remove("PANEFLOW_ALLOW_SOCKET_OVERRIDE");
    for key in paneflow_host::env::PANE_CONTEXT_ENV {
        command.env_remove(key);
    }
    command.output().expect("the paneflow CLI runs")
}

fn answer(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("a JSON result")
}

fn pane_running(client: &mut HostClient, args: &[&str]) -> SessionId {
    let request = CreateSession {
        workspace: Some(paneflow_config::schema::WorkspaceId::new()),
        shell: Some(env!("CARGO_BIN_EXE_paneflow").to_string()),
        args: args.iter().map(|arg| arg.to_string()).collect(),
        cwd: Some(std::env::temp_dir().display().to_string()),
        cols: Some(200),
        rows: Some(40),
        ..CreateSession::default()
    };
    client.create(&request).unwrap().manifest.session
}

fn pane_text_with(client: &mut HostClient, session: &SessionId, marker: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let text = client.text(session).unwrap().text;
        if text.contains(marker) && text.contains('}') {
            return text;
        }
        assert!(
            Instant::now() < deadline,
            "the pane never printed {marker}: {text}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn whoami_answers_pane_from_a_pane_and_external_outside_on_the_server() {
    let home = tempfile::tempdir().expect("a temporary home");
    let server = InProcessServer::start(home.path());
    let mut client =
        HostClient::connect(&server.endpoint(), &ClientHello::local("caller-identity")).unwrap();

    let outside = answer(&paneflow(home.path(), &["api", "call", "system.whoami"]));
    assert_eq!(outside, serde_json::json!({"principal": "external"}));

    let session = pane_running(&mut client, &["api", "call", "system.whoami"]);
    let text = pane_text_with(&mut client, &session, "\"principal\"");
    assert!(text.contains("\"principal\": \"pane\""), "{text}");
    assert!(
        text.contains(&format!("\"session\": \"{session}\"")),
        "{text}"
    );

    drop(client);
    server.stop();
}

fn attach_as_window_then_whoami_and_sweep(
    home: &Path,
) -> (Value, Result<Value, paneflow_host::HostClientError>) {
    let endpoint = paneflow_home::host_endpoint_path(home);
    let mut control = HostClient::connect(&endpoint, &ClientHello::local("window")).unwrap();
    control
        .call("layout.attach", serde_json::json!({"client": "window"}))
        .expect("layout.attach answers");
    let whoami = control
        .call("system.whoami", serde_json::json!({}))
        .expect("system.whoami answers");
    let sweep = control.call("layout.sweep", serde_json::json!({"live": false}));
    (whoami, sweep)
}

#[test]
fn a_process_that_is_not_paneflow_attaching_as_the_window_stays_external_on_the_worker() {
    let home = tempfile::tempdir().expect("a temporary home");
    let started = paneflow(home.path(), &["serve", "start"]);
    let _server = ServerProcess::adopt(home.path());
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    let (whoami, sweep) = attach_as_window_then_whoami_and_sweep(home.path());
    assert_eq!(whoami, serde_json::json!({"principal": "external"}));
    let refused = sweep.expect_err("layout.sweep belongs to the attached window");
    let paneflow_host::HostClientError::Rpc {
        data: Some(data), ..
    } = refused
    else {
        panic!("unexpected refusal: {refused}");
    };
    assert_eq!(data["principal"], "external", "{data}");
    assert_eq!(data["reason"], "principal_refused", "{data}");
}

#[test]
fn a_worker_in_this_process_lets_this_executable_attach_as_the_window() {
    let home = tempfile::tempdir().expect("a temporary home");
    let server = InProcessServer::start(home.path());
    let (whoami, sweep) = attach_as_window_then_whoami_and_sweep(home.path());
    assert_eq!(whoami, serde_json::json!({"principal": "window"}));
    sweep.expect("the attached window may sweep");
    server.stop();
}
