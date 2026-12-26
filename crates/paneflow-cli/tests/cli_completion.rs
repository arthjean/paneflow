use std::path::Path;

use paneflow_host::{HostClient, protocol::ClientHello};
use serde_json::{Value, json};

use crate::cli_headless::{command, configured_home};
use crate::support::ServerProcess;

fn cli(home: &Path, args: &[&str]) -> String {
    let result = command(home, args)
        .env_remove(paneflow_home::SERVER_ENV)
        .output()
        .expect("the CLI starts");
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).expect("UTF-8 completion output")
}

fn suggest(home: &Path, words: &[&str]) -> Vec<String> {
    let mut args = vec!["__complete", "--"];
    args.extend(words);
    cli(home, &args).lines().map(str::to_owned).collect()
}

#[test]
fn static_completion_works_without_starting_or_creating_a_home() {
    let fixtures = tempfile::tempdir().unwrap();
    let home = fixtures.path().join("absent");
    assert_eq!(suggest(&home, &["cap"]), ["capture"]);
    assert!(suggest(&home, &["block", ""]).contains(&"capture".to_owned()));
    assert_eq!(suggest(&home, &["capture", "--for"]), ["--format"]);
    assert_eq!(suggest(&home, &["capture", "--format", "h"]), ["html"]);
    assert_eq!(suggest(&home, &["run", "--split=b"]), ["--split=below"]);
    assert!(suggest(&home, &["run", "--session", ""]).is_empty());
    assert!(suggest(&home, &["capture", "missing"]).is_empty());
    assert!(cli(&home, &["completion"]).contains("bash"));
    assert!(!home.exists(), "completing created the state home");

    for (shell, hook) in [
        ("bash", "complete -F"),
        ("zsh", "compdef"),
        ("fish", "complete -c"),
        ("powershell", "Register-ArgumentCompleter"),
        ("nu", "completions.external.completer"),
    ] {
        let script = cli(&home, &["completion", shell]);
        assert!(
            script.contains(hook) && script.contains("__complete"),
            "{script}"
        );
    }
    assert!(
        !home.exists(),
        "generating completion files created the state home"
    );
    let endpoint = paneflow_home::host_endpoint_path(&home);
    let result = HostClient::connect_within(
        &endpoint,
        &ClientHello::local("completion-no-host-test"),
        std::time::Duration::from_secs(2),
    );
    assert!(result.is_err_and(|error| error.is_endpoint_absent()));
}

#[test]
fn completion_reads_live_workspace_tab_and_surface_names_in_scope() {
    let home = configured_home(json!({}));
    let server = ServerProcess::start(home.path());
    let create = |workspace: &str, tab: &str, surface: &str| {
        let view: Value =
            serde_json::from_str(&cli(home.path(), &["new", "--name", workspace])).unwrap();
        let tab_id = &view["tabs"][0]["tab_id"];
        let surface_id = &view["tabs"][0]["panes"][0]["surface"]["surface_id"];
        let ops = json!({"ops":[{"op":"rename_tab","tab":tab_id,"name":tab},
            {"op":"rename_surface","surface":surface_id,"name":surface}]})
        .to_string();
        cli(
            home.path(),
            &["api", "call", "layout.apply", "--args", &ops],
        );
    };
    create("Workspace Alpha", "Window Alpha", "Block Alpha");
    create("Workspace Beta", "Window Beta", "Block Beta");
    assert_eq!(
        suggest(home.path(), &["run", "--session", "Workspace B"]),
        ["Workspace Beta"]
    );
    assert_eq!(
        suggest(
            home.path(),
            &["run", "--session=Workspace Alpha", "--window", "Window"]
        ),
        ["Window Alpha"]
    );
    assert_eq!(
        suggest(
            home.path(),
            &[
                "block",
                "capture",
                "-s",
                "Workspace Beta",
                "-w",
                "Window Beta",
                "-b",
                "Block"
            ]
        ),
        ["Block Beta"]
    );
    assert_eq!(
        suggest(home.path(), &["select", "Workspace A"]),
        ["Workspace Alpha"]
    );
    server.stop();
    assert!(suggest(home.path(), &["run", "--session", "Workspace"]).is_empty());
    assert!(suggest(home.path(), &["run", "--wa"]).contains(&"--wait".to_owned()));
}
