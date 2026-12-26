use std::sync::Barrier;
use std::time::{Duration, Instant};

use paneflow_host::protocol::ClientHello;
use paneflow_host::{CreateSession, HostClient};
use paneflow_wire::link::{Link, LinkHello};
use serde_json::{Value, json};

use crate::cli_headless::{command, configured_home};
use crate::support::InProcessServer;

const WAIT: Duration = Duration::from_secs(10);

#[test]
fn saved_host_edits_merge_by_id_and_an_edit_cannot_recreate_a_deleted_record() {
    let profile = configured_home(json!({}));
    let server = InProcessServer::start(profile.path());
    let endpoint = server.endpoint();
    let open = |name| {
        Link::open_with_channel(endpoint.as_path(), LinkHello::new("cli", name, "1")).unwrap()
    };
    let (first, _first_events) = open("initial-saver");
    let (second, _second_events) = open("endpoint-editor");
    let saved = first
        .call(
            "hosts.put",
            json!({"host":{"label":"lab","endpoints":["ws://127.0.0.1:7654"],"icon":"flask"}}),
            WAIT,
        )
        .unwrap();
    let id = saved["host"]["id"].as_str().unwrap();
    let list = |client: &Link| client.call("hosts.list", json!({}), WAIT).unwrap();
    let snapshot = list(&first);
    assert_eq!(list(&second), snapshot);
    assert_eq!(snapshot["hosts"][0]["added_from"], "initial-saver");

    let ready = Barrier::new(2);
    std::thread::scope(|scope| {
        let rename = scope.spawn(|| {
            ready.wait();
            first.call("hosts.patch", json!({"id":id,"label":"renamed"}), WAIT)
        });
        ready.wait();
        let endpoint = second.call(
            "hosts.patch",
            json!({"id":id,"endpoints":["ws://127.0.0.1:7655","ssh://127.0.0.1:7656"]}),
            WAIT,
        );
        rename.join().unwrap().unwrap();
        endpoint.unwrap();
    });
    let merged = list(&first);
    assert_eq!(list(&second), merged);
    assert_eq!(merged["hosts"][0]["id"], id);
    assert_eq!(merged["hosts"][0]["label"], "renamed");
    assert_eq!(
        merged["hosts"][0]["endpoints"],
        json!(["ws://127.0.0.1:7655", "ssh://127.0.0.1:7656"])
    );
    assert_eq!(merged["hosts"][0]["icon"], "flask");
    assert_eq!(merged["hosts"][0]["added_from"], "initial-saver");
    assert!(merged["hosts"][0].get("source").is_none());
    assert_ne!(merged["hash"], snapshot["hash"]);
    let unchanged = second.call("hosts.patch", json!({"id":id}), WAIT).unwrap();
    assert_eq!(unchanged["hash"], merged["hash"]);

    let invalid = second.call("hosts.patch", json!({"id":id,"endpoints":[]}), WAIT);
    assert_eq!(invalid.unwrap_err().code, "bad_request");
    assert_eq!(list(&first), merged);
    let taken = first
        .call(
            "hosts.put",
            json!({"host":{"label":"taken","endpoints":["ws://127.0.0.1:7658"]}}),
            WAIT,
        )
        .unwrap();
    let before_collision = list(&first);
    let collision = second.call("hosts.patch", json!({"id":id,"label":"TAKEN"}), WAIT);
    assert_eq!(collision.unwrap_err().code, "conflict");
    assert_eq!(list(&first), before_collision);
    first
        .call("hosts.remove", json!({"id":taken["host"]["id"]}), WAIT)
        .unwrap();

    let mut child = HostClient::connect(&endpoint, &ClientHello::local("pane-fixture")).unwrap();
    let session = child
        .create(&CreateSession {
            workspace: Some(paneflow_config::schema::WorkspaceId::new()),
            shell: Some(crate::paneflow_executable().to_owned()),
            args: vec![
                "api".to_owned(),
                "call".to_owned(),
                "hosts.patch".to_owned(),
                "--args".to_owned(),
                json!({"id":id,"label":"denied"}).to_string(),
            ],
            cwd: Some(profile.path().display().to_string()),
            cols: Some(200),
            ..CreateSession::default()
        })
        .unwrap()
        .manifest
        .session;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let text = child.text(&session).unwrap().text;
        if text.contains("hosts.patch does not answer a caller identified as pane") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the pane did not observe the refusal: {text}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(list(&first), merged);

    let edited = command(profile.path(), &["hosts", "edit", "renamed", "--icon", ""])
        .output()
        .unwrap();
    assert!(
        edited.status.success(),
        "{}",
        String::from_utf8_lossy(&edited.stderr)
    );
    let edited: Value = serde_json::from_slice(&edited.stdout).unwrap();
    assert_eq!(edited["host"]["id"], id);
    assert_eq!(edited["host"]["endpoints"], merged["hosts"][0]["endpoints"]);
    assert!(edited["host"].get("icon").is_none());

    second.call("hosts.remove", json!({"id":id}), WAIT).unwrap();
    let replacement = second
        .call(
            "hosts.put",
            json!({"host":{"label":"renamed","endpoints":["ws://127.0.0.1:7657"]}}),
            WAIT,
        )
        .unwrap();
    assert_ne!(replacement["host"]["id"], id);
    let stale = first.call("hosts.patch", json!({"id":id,"label":"stale"}), WAIT);
    assert_eq!(stale.unwrap_err().code, "not_found");
    assert_eq!(list(&first)["hosts"], json!([replacement["host"]]));
}
