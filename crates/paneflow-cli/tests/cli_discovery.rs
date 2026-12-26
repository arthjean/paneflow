use std::path::Path;
use std::process::{Command, Output};

use paneflow_api::history::{API_MIN_REVISION, API_REVISION};
use serde_json::{Value, json};

use crate::support::InProcessServer;

fn paneflow(home: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(crate::paneflow_executable());
    command
        .args(args)
        .env(paneflow_home::HOME_ENV, home)
        .env("PANEFLOW_AUTOSTART", "false")
        .env_remove(paneflow_home::SERVER_ENV)
        .env_remove("PANEFLOW_SOCKET_PATH");
    for key in paneflow_host::env::PANE_CONTEXT_ENV {
        command.env_remove(key);
    }
    command.output().expect("the paneflow CLI runs")
}

fn stdout(output: &Output) -> &str {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    std::str::from_utf8(&output.stdout).expect("UTF-8 output")
}

fn reply(home: &Path, args: &[&str]) -> Value {
    serde_json::from_str(stdout(&paneflow(home, args))).expect("a JSON reply")
}

#[test]
fn cli_version_reports_its_own_version_and_revision_bounds_without_a_server() {
    let disposable = tempfile::tempdir().expect("a temporary directory");
    let home = disposable.path().join("unopened");
    let reported = reply(&home, &["version", "--json"]);
    assert_eq!(
        reported,
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "api_revision": API_REVISION,
            "api_min_revision": API_MIN_REVISION,
        })
    );
    let output = paneflow(&home, &["version"]);
    assert_eq!(
        stdout(&output).lines().collect::<Vec<_>>(),
        [
            format!("paneflow {}", env!("CARGO_PKG_VERSION")),
            format!("API revisions: {API_MIN_REVISION} to {API_REVISION}"),
        ]
    );
    for flag in ["--version", "-v"] {
        let old = paneflow(&home, &[flag]);
        assert_eq!(
            stdout(&old).trim(),
            format!("paneflow {}", env!("CARGO_PKG_VERSION"))
        );
    }
    assert!(!home.exists(), "version created {}", home.display());
}

#[test]
fn cli_whoami_combines_server_assigned_identity_and_running_server_information() {
    let home = tempfile::tempdir().expect("a temporary home");
    let server = InProcessServer::start(home.path());
    let status = reply(home.path(), &["server", "status"]);
    let identity = reply(home.path(), &["whoami", "--json"]);
    assert_eq!(identity["principal"], "external");
    assert_eq!(identity["identity"]["kind"], "process");
    assert!(identity.get("session").is_none(), "{identity}");
    for field in [
        "version",
        "api_revision",
        "api_min_revision",
        "pid",
        "instance_id",
        "started_at",
    ] {
        assert!(status.get(field).is_some(), "{field}: {status}");
        assert_eq!(identity[field], status[field], "{field}");
    }
    assert!(identity["endpoint"].as_str().is_some_and(|s| !s.is_empty()));
    let output = paneflow(home.path(), &["whoami"]);
    let text = stdout(&output);
    assert!(text.contains("Principal: external"), "{text}");
    assert!(text.contains("Server API revisions:"), "{text}");
    server.stop();
}

#[test]
fn api_list_quiet_prints_the_names_from_the_live_catalog() {
    let home = tempfile::tempdir().expect("a temporary home");
    let server = InProcessServer::start(home.path());
    let listed = reply(home.path(), &["api", "list", "--json"]);
    let expected: Vec<_> = listed
        .as_array()
        .expect("catalog array")
        .iter()
        .map(|entry| entry["name"].as_str().expect("a catalog name"))
        .collect();
    assert!(expected.contains(&"system.whoami"));
    let output = paneflow(home.path(), &["api", "list", "--quiet"]);
    assert_eq!(stdout(&output).lines().collect::<Vec<_>>(), expected);
    let refused = paneflow(home.path(), &["api", "list", "--quiet", "--json"]);
    assert_eq!(refused.status.code(), Some(2));
    server.stop();
}

#[test]
fn saved_host_list_aliases_read_back_the_icon_and_address_order() {
    let home = tempfile::tempdir().expect("a temporary home");
    let server = InProcessServer::start(home.path());
    let addresses = ["ws://127.0.0.1:3101", "ws://127.0.0.1:3102"];
    let added = reply(
        home.path(),
        &[
            "hosts",
            "add",
            "Studio",
            addresses[0],
            addresses[1],
            "--icon",
            "server",
        ],
    );
    assert_eq!(added["host"]["label"], "Studio");
    assert_eq!(added["host"]["icon"], "server");
    assert_eq!(added["host"]["endpoints"], json!(addresses));
    let canonical = reply(home.path(), &["api", "call", "hosts.list"]);
    for args in [
        &["hosts", "--json"][..],
        &["hosts", "list", "--json"],
        &["hosts", "ls"],
    ] {
        let saved = reply(home.path(), args);
        assert_eq!(saved, canonical);
        assert_eq!(saved["hosts"][0], added["host"]);
    }
    let listing = paneflow(home.path(), &["hosts", "list"]);
    assert_eq!(
        stdout(&listing).trim(),
        "Studio  ws://127.0.0.1:3101, ws://127.0.0.1:3102"
    );
    server.stop();
}
