#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

use serde_json::Value;

#[path = "support/server.rs"]
mod support;
use support::{InProcessServer, ServerProcess};

fn paneflow(home: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_paneflow"));
    command
        .args(args)
        .env(paneflow_home::HOME_ENV, home)
        .env_remove("PANEFLOW_SOCKET_PATH")
        .env_remove("PANEFLOW_ALLOW_SOCKET_OVERRIDE");
    for key in paneflow_host::env::PANE_CONTEXT_ENV {
        command.env_remove(key);
    }
    command.output().expect("the paneflow CLI runs")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn help(server: &InProcessServer) -> Value {
    paneflow_wire::client::get(
        &server.endpoint(),
        paneflow_api::help::HELP_PATH,
        Duration::from_secs(10),
    )
    .expect("the server answers GET /api/help")
    .json()
    .expect("the help is JSON")
}

#[test]
fn api_list_prints_every_method_the_server_describes_with_its_description_and_no_owner() {
    let home = tempfile::tempdir().expect("a temporary home");
    let server = InProcessServer::start(home.path());
    let described = help(&server);
    let methods = described["methods"].as_array().expect("methods");

    let listed = paneflow(home.path(), &["api", "list"]);
    assert!(listed.status.success(), "{}", stderr(&listed));
    let text = stdout(&listed);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), methods.len(), "{text}");
    for method in methods {
        let name = method["name"].as_str().expect("a name");
        let description = method["description"].as_str().expect("a description");
        let line = lines
            .iter()
            .find(|line| line.split_whitespace().next() == Some(name))
            .unwrap_or_else(|| panic!("{name} is not listed:\n{text}"));
        assert_eq!(
            line.split_once(name).map(|(_, rest)| rest.trim()),
            Some(description),
            "{line}"
        );
    }
    for line in &lines {
        let second = line.split_whitespace().nth(1);
        assert!(
            !matches!(second, Some("window" | "worker" | "host")),
            "a line names an owner process: {line}"
        );
    }

    let as_json = paneflow(home.path(), &["api", "list", "--json"]);
    let rows: Value = serde_json::from_slice(&as_json.stdout).expect("JSON descriptors");
    assert_eq!(rows, described["methods"]);
    assert!(
        rows.as_array()
            .unwrap()
            .iter()
            .all(|row| row.get("owner").is_none())
    );
    server.stop();
}

#[test]
fn api_describe_prints_the_argument_and_result_schemas_of_api_help() {
    let home = tempfile::tempdir().expect("a temporary home");
    let server = InProcessServer::start(home.path());
    let described = help(&server);
    let read = described["methods"]
        .as_array()
        .unwrap()
        .iter()
        .find(|method| method["name"] == "surface.read")
        .expect("surface.read is described")
        .clone();

    let output = paneflow(home.path(), &["api", "describe", "surface.read"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("Parameters:"), "{text}");
    assert!(text.contains("Result fields:"), "{text}");
    for field in read["params"]["properties"]
        .as_object()
        .expect("argument properties")
        .keys()
    {
        assert!(
            text.contains(field.as_str()),
            "{field} missing from\n{text}"
        );
    }
    for field in read["result"]["properties"]
        .as_object()
        .expect("result properties")
        .keys()
    {
        assert!(
            text.contains(field.as_str()),
            "{field} missing from\n{text}"
        );
    }

    let as_json = paneflow(home.path(), &["api", "describe", "surface.read", "--json"]);
    let printed: Value = serde_json::from_slice(&as_json.stdout).expect("JSON description");
    assert_eq!(printed["params"], read["params"]);
    assert_eq!(printed["result"], read["result"]);
    server.stop();
}

#[test]
fn api_call_prints_the_result_and_reports_refusals_with_their_code() {
    let home = tempfile::tempdir().expect("a temporary home");
    let server = InProcessServer::start(home.path());

    let created = paneflow(
        home.path(),
        &[
            "api",
            "call",
            "workspace.create",
            "--args",
            r#"{"name": "from-args"}"#,
            "name=from-pair",
        ],
    );
    assert_eq!(created.status.code(), Some(0), "{}", stderr(&created));
    let created: Value = serde_json::from_slice(&created.stdout).expect("JSON result");
    let listed = paneflow(home.path(), &["api", "call", "workspace.list"]);
    assert_eq!(listed.status.code(), Some(0), "{}", stderr(&listed));
    let listed: Value = serde_json::from_slice(&listed.stdout).expect("JSON result");
    let titles: Vec<&str> = listed["workspaces"]
        .as_array()
        .expect("workspaces")
        .iter()
        .filter_map(|workspace| workspace["title"].as_str())
        .collect();
    assert!(
        titles.contains(&"from-pair") && !titles.contains(&"from-args"),
        "the pair overrides the --args key: {listed} (created {created})"
    );

    let unknown = paneflow(home.path(), &["api", "call", "surface.teleport"]);
    assert_ne!(unknown.status.code(), Some(0));
    assert!(
        stderr(&unknown).contains("method_not_found"),
        "{}",
        stderr(&unknown)
    );
    assert!(unknown.stdout.is_empty());

    let missing = paneflow(
        home.path(),
        &[
            "api",
            "call",
            "session.stop",
            "session=00000000-0000-4000-8000-000000000000",
        ],
    );
    assert_ne!(missing.status.code(), Some(0));
    let message = stderr(&missing);
    assert!(message.contains("not_found"), "{message}");
    assert!(missing.stdout.is_empty());

    let mistyped = paneflow(home.path(), &["api", "call", "surface.read", "lines=many"]);
    assert_ne!(mistyped.status.code(), Some(0));
    assert!(
        stderr(&mistyped).contains("'lines'"),
        "{}",
        stderr(&mistyped)
    );
    server.stop();
}

#[test]
fn with_no_server_running_a_command_starts_the_server_through_the_app_start_path() {
    let home = tempfile::tempdir().expect("a temporary home");
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    assert!(
        paneflow_host::HostClient::connect(
            &endpoint,
            &paneflow_host::protocol::ClientHello::local("cli-api-test")
        )
        .is_err(),
        "no server runs before the command"
    );
    let listed = paneflow(home.path(), &["api", "list"]);
    let started = ServerProcess::adopt(home.path());
    assert!(listed.status.success(), "{}", stderr(&listed));
    assert!(!stdout(&listed).is_empty());
    let record = paneflow_host::bootstrap::read_instance_record(home.path())
        .expect("the started server wrote its instance record");
    assert_ne!(record.pid, std::process::id());
    let ls = paneflow(home.path(), &["ls", "--raw"]);
    assert!(ls.status.success(), "{}", stderr(&ls));
    started.stop();
}
