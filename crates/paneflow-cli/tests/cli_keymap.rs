use std::io::Write as _;
use std::process::Stdio;

use serde_json::{Value, json};

use crate::cli_headless::{command, configured_home};
use crate::support::ServerProcess;

#[test]
fn keymap_renders_shortcuts_and_evaluates_requests_from_a_file_or_stdin() {
    let home = configured_home(json!({}));
    let server = ServerProcess::start(home.path());
    let request = json!({
        "defaults": [],
        "overrides": [{
            "name": "review",
            "bindings": [{"keys":["f12"],"action":"new_tab"}]
        }]
    });
    let request_path = home.path().join("keymap-request.json");
    std::fs::write(&request_path, request.to_string()).unwrap();

    let default = command(home.path(), &["keymap", "--json"])
        .output()
        .unwrap();
    assert!(default.status.success(), "{:?}", default.stderr);
    let default: Value = serde_json::from_slice(&default.stdout).unwrap();
    assert!(default["bindings"].is_array());

    let from_file = command(home.path(), &["keymap", "--request"])
        .arg(&request_path)
        .output()
        .unwrap();
    assert!(from_file.status.success(), "{:?}", from_file.stderr);
    let text = String::from_utf8(from_file.stdout).unwrap();
    assert!(text.contains("f12\tnew_tab\treview"), "{text}");

    let mut child = command(home.path(), &["keymap", "--request", "-", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.to_string().as_bytes())
        .unwrap();
    let from_stdin = child.wait_with_output().unwrap();
    assert!(from_stdin.status.success(), "{:?}", from_stdin.stderr);
    let rendered: Value = serde_json::from_slice(&from_stdin.stdout).unwrap();
    let bindings = rendered["bindings"].as_array().unwrap();
    assert!(
        bindings.iter().any(|binding| {
            binding["key"] == "f12"
                && binding["action"] == "new_tab"
                && binding["source"] == "review"
        }),
        "{rendered}"
    );
    assert!(
        !default["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|binding| binding["source"] == "review")
    );

    std::fs::write(&request_path, "{").unwrap();
    let invalid = command(home.path(), &["keymap", "--request"])
        .arg(&request_path)
        .output()
        .unwrap();
    assert!(!invalid.status.success());
    assert!(
        String::from_utf8(invalid.stderr)
            .unwrap()
            .contains("invalid keymap request")
    );
    server.stop();
}
