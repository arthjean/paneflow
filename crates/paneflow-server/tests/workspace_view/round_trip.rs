use super::*;
use paneflow_host::data_stream::{InbandScanner, Piece, StreamRead, open_terminal};

#[test]
fn a_client_gets_its_ping_its_key_echo_and_its_layout_change_back() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, events) = open_link(&server, "app");
    assert_eq!(call(&link, "system.ping", json!({}))["pong"], true);

    let workspace = create_workspace(
        &link,
        "round-trip",
        Some(format!("{} echo-enter", fixture())),
    );
    let session = bound_session(&link, workspace);
    let surface = first_surface(&view(&link, workspace));
    let session = serde_json::from_value(json!(session)).expect("client.key needs a session");
    let deadline = Instant::now() + PATIENCE;
    loop {
        let reply = call(&link, "session.text", json!({"session":session,"from":0}));
        if reply["text"]
            .as_str()
            .is_some_and(|text| text.contains("READY-ENTER!"))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "client.key echo fixture never became ready"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let endpoint = link
        .endpoint()
        .local_path()
        .expect("key echo requires a local test server");
    let mut terminal = open_terminal(endpoint, "key-echo", &session, PATIENCE)
        .expect("client.key needs a terminal stream");
    let mut scanner = InbandScanner::new(terminal.stream.nonce());
    scanner.feed(&terminal.pending);
    let marker = "ENTER-0!";
    let reply = call(
        &link,
        "client.key",
        json!({
            "workspace_id": workspace, "surface_id": surface,
            "key":{"key":"enter","mods":"","consumed_mods":"","text":"","unshifted_codepoint":0,"composing":false,"action":"press"}
        }),
    );
    assert_eq!(reply["handled"], true, "client.key was not handled");
    let deadline = Instant::now() + PATIENCE;
    let mut output = Vec::new();
    while !output
        .windows(marker.len())
        .any(|part| part == marker.as_bytes())
    {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "client.key missing echo {marker}");
        match terminal.stream.read(left) {
            StreamRead::Bytes(bytes) => {
                for piece in scanner.feed(&bytes) {
                    if let Piece::Bytes(program) = piece {
                        output.extend(program);
                    }
                }
            }
            StreamRead::Idle => {}
            _ => panic!("client.key stream closed before echo {marker}"),
        }
    }

    call(&link, "workspace.attach", json!({"workspace_id":workspace}));
    let current = revision(&link, workspace);
    let title = format!("after-{current}");
    call(
        &link,
        "layout.apply",
        json!({"ops":[{"op":"rename_workspace","workspace":workspace,"title":title}]}),
    );
    let event = next_event(&events, |kind, payload| {
        kind == "workspace_view_changed"
            && payload["workspace_id"] == workspace
            && payload["data"]["revision"].as_u64() > Some(current)
    });
    let applied = view(&link, workspace);
    assert_eq!(applied["title"], title, "layout.apply missing title");
    assert_eq!(
        applied["revision"], event["data"]["revision"],
        "layout.apply stale view"
    );
    link.close();
}
