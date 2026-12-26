use std::io::Read;

use paneflow_wire::bytes::EndCode;

use super::*;
use crate::surface_streams;

const PYTHON_EXAMPLE: &str = include_str!("../../../paneflow-plugin/examples/counter.py");

#[test]
fn the_python_example_draws_interacts_streams_and_restores() {
    let home = saved::new_home();
    let script = home.path().join("counter.py");
    std::fs::write(&script, PYTHON_EXAMPLE).unwrap();
    let program = python();
    check_example(&home, &program, Some(&script), "python_counter");
}

#[cfg(feature = "test-plugin")]
#[test]
fn the_rust_example_draws_interacts_streams_and_restores() {
    let home = saved::new_home();
    let program = Path::new(env!("CARGO_BIN_EXE_plugin-example"));
    check_example(&home, program, None, "rust_counter");
}

fn check_example(home: &tempfile::TempDir, program: &Path, script: Option<&Path>, kind: &str) {
    let command = match script {
        Some(script) => format!(
            "{:?}, {:?}",
            program.to_str().unwrap(),
            script.to_str().unwrap()
        ),
        None => format!("{:?}", program.to_str().unwrap()),
    };
    std::fs::write(
        home.path().join("init.lua"),
        format!("paneflow.plugin{{ name = 'example', command = {{{command}}}, settings = {{ record_notices = true }} }}\n"),
    )
    .unwrap();
    let server = support::open(home.path()).unwrap();
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let mut client = Client::window(&endpoint, "plugin-example").unwrap();
    assert_eq!(loaded(&mut client)["problems"], json!([]));
    let (workspace, terminal) = saved::terminal(home.path(), &mut client);
    let catalog = ok(&mut client, "surface_type.list", json!({}));
    let advertised = described(&catalog, kind);
    assert_eq!(advertised["features"], json!(["data_streams"]));
    let claimed = advertised["variants"][0]["open"][0]["types"]
        .as_array()
        .unwrap();
    for extension in ["txt", "md"] {
        assert!(claimed.contains(&json!(extension)), "{claimed:?}");
    }
    assert_eq!(advertised["variants"][0]["open"][0]["rank"], "fallback");
    let surface = ok(
        &mut client,
        "surface.create",
        json!({"surface_id": terminal, "variant": format!("{kind}.plain"), "direction": "vertical"}),
    )["surface_id"].as_u64().unwrap();
    let notices = home.path().join("plugins/example/state/notices.jsonl");
    let event = notice(&notices, "block_created", |_| true);
    assert_eq!(event["block_id"], surface.to_string());
    let event = notice(&notices, "session_attached", |_| true);
    assert_eq!(event["block_id"], surface.to_string());
    assert_eq!(event["session_id"], workspace.to_string());
    let session = find_session(&mut client, surface);
    shows(&mut client, &session, "Count 0");
    shows(&mut client, &session, "Tick 1");
    let key = ok(
        &mut client,
        "surface.send_keystroke",
        json!({"session": session, "keystroke": "x"}),
    );
    assert_eq!(key["sent"], true);
    shows(&mut client, &session, "Count 1");
    ok(
        &mut client,
        "workspace.attach",
        json!({"workspace_id": workspace}),
    );
    let attached = notice(&notices, "client_connected", |_| true)["client_id"].clone();
    assert!(attached.as_str().is_some_and(|id| !id.is_empty()));
    ok(
        &mut client,
        "surface.own",
        json!({"session": session, "mode": "take",
        "preferred_size": {"cols": 47, "rows": 13, "cell": {"width": 10, "height": 20}}}),
    );
    ok(
        &mut client,
        "session.appearance",
        json!({"session": session, "appearance": {
            "foreground": [10, 10, 10], "background": [250, 250, 250], "cursor": [5, 6, 7],
            "palette": vec![[0, 0, 0]; 256], "dark": false
        }}),
    );
    shows(&mut client, &session, "Size 47x13 light");
    let owner = notice(&notices, "owner_changed", |event| {
        event["owner"] == attached
    });
    assert_eq!(owner["block_id"], surface.to_string());
    assert!(owner["reason"].as_str().is_some_and(|why| !why.is_empty()));
    assert!(owner.get("previous").is_some());
    reconcile_owner_without_a_notification(&server, &notices, &session, &attached);
    reconnect_example_client(&endpoint, &notices, workspace);
    let generation =
        ok(&mut client, "session.inspect", json!({"session": session}))["generation"].clone();
    let click = ok(
        &mut client,
        "surface.event",
        json!({
            "workspace_id": workspace, "surface_id": surface,
            "attachment": {"session": session, "generation": generation},
            "event": {"type": "mouse", "payload": {
                "action": "press", "button": "left", "x_px": 15, "y_px": 15, "mods": ""
            }}
        }),
    );
    assert_eq!(click["sent"], true);
    shows(&mut client, &session, "Count 2");
    let ticket = surface_streams::ticket(&mut client, surface, "count");
    let stream = surface_streams::open(&*endpoint, ticket).unwrap();
    stream.write_all(b"++").unwrap();
    stream.finish_writing();
    let mut answer = String::new();
    (&stream).read_to_string(&mut answer).unwrap();
    assert_eq!(answer, "4");
    assert_eq!(stream.wait_for_the_end(), EndCode::Ok);
    shows(&mut client, &session, "Count 4");
    let ticket = surface_streams::ticket(&mut client, surface, "absent");
    let stream = surface_streams::open(&*endpoint, ticket).unwrap();
    assert_eq!(stream.wait_for_the_end(), EndCode::RefNotFound);
    let asked = ok(
        &mut client,
        "data.connect",
        json!({
            "surface_id": surface, "ref": "details", "channel_nonce": "90210"
        }),
    );
    let ticket = paneflow_wire::data::Ticket::decode(asked["ticket"].as_str().unwrap()).unwrap();
    let stream = surface_streams::open(&*endpoint, ticket).unwrap();
    let mut details = String::new();
    (&stream).read_to_string(&mut details).unwrap();
    let details: Value = serde_json::from_str(&details).unwrap();
    assert_eq!(details["block_id"], surface.to_string());
    assert!(details["stream_id"].as_u64().unwrap() > 0);
    assert_eq!(details["client_id"], attached);
    assert_eq!(details["nonce"], 90210);
    assert_eq!(
        details["subprotocol"],
        paneflow_wire::bytes::BYTES_SUBPROTOCOL
    );
    ok(
        &mut client,
        "workspace.detach",
        json!({"workspace_id": workspace}),
    );
    notice(&notices, "client_disconnected", |event| {
        event["client_id"] == attached
    });
    drop(client);
    server.stop();

    let server = support::open(home.path()).unwrap();
    server
        .worker()
        .restore_sessions(Restored::Everything, || ());
    let mut client = saved::client(home.path());
    assert_eq!(loaded(&mut client)["problems"], json!([]));
    let restored = find_session(&mut client, surface);
    shows(&mut client, &restored, "Count 4");
    std::fs::write(&notices, "").unwrap();
    close(&mut client, surface);
    let block_id = surface.to_string();
    notice(&notices, "block_closed", |event| {
        event["block_id"] == block_id
    });
    drop(client);
    server.stop();
}

fn reconcile_owner_without_a_notification(
    server: &support::Server,
    notices: &Path,
    session: &str,
    owner: &Value,
) {
    let session: paneflow_config::schema::SessionId = session.parse().unwrap();
    server
        .worker()
        .layout
        .owners_changed(vec![(session.clone(), None)], &|_| ());
    notice(notices, "owner_changed", |event| {
        event["owner"].is_null() && event["previous"] == *owner && event["reason"] == "synchronized"
    });
    server.worker().layout.owners_changed(
        vec![(session, Some(owner.as_str().unwrap().to_string()))],
        &|_| (),
    );
    notice(notices, "owner_changed", |event| {
        event["owner"] == *owner && event["previous"].is_null() && event["reason"] == "synchronized"
    });
}

fn reconnect_example_client(endpoint: &Path, notices: &Path, workspace: u64) {
    use paneflow_api::history::{API_MIN_REVISION, API_REVISION};
    use paneflow_wire::client::{Control, Opened, hello};

    let open = |token: Option<&str>| {
        let mut frame = hello(API_REVISION, API_MIN_REVISION, token);
        frame["client"]["kind"] = json!("app");
        frame["client"]["name"] = json!("plugin example reconnect");
        let Opened::Welcome(client) = Control::open(endpoint, &frame, WAIT).unwrap() else {
            panic!("the client did not connect");
        };
        client
    };
    let mut client = open(None);
    let id = client.client_id().to_string();
    let reply = client
        .call("workspace.attach", json!({"workspace_id": workspace}))
        .unwrap();
    assert!(reply.get("payload").is_some(), "{reply}");
    notice(notices, "client_connected", |event| {
        event["client_id"] == id
    });
    let token = client.reconnect_token().to_string();
    client.into_socket().drop_without_close();
    notice(notices, "client_connection_changed", |event| {
        event["client_id"] == id && event["connection_state"] == "lost"
    });
    let back = open(Some(&token));
    assert_eq!(back.client_id(), id);
    notice(notices, "client_connection_changed", |event| {
        event["client_id"] == id && event["connection_state"] == "connected"
    });
    back.close();
    notice(notices, "client_disconnected", |event| {
        event["client_id"] == id
    });
}

fn notice(path: &Path, kind: &str, check: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let recorded = std::fs::read_to_string(path).unwrap_or_default();
        for line in recorded.lines() {
            if let Ok(event) = serde_json::from_str::<Value>(line)
                && event["type"] == kind
                && check(&event["payload"])
            {
                return event["payload"].clone();
            }
        }
        assert!(Instant::now() < deadline, "missing {kind} in {recorded:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn find_session(client: &mut Client, surface: u64) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        let described = ok(client, "surface.describe", json!({"surface_id": surface}));
        if let Some(session) = described["surface"]["session"].as_str() {
            return session.to_string();
        }
        assert!(
            Instant::now() < deadline,
            "plugin surface has no session: {described}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn shows(client: &mut Client, session: &str, wanted: &str) {
    let deadline = Instant::now() + WAIT;
    loop {
        let result = client.request("surface.read", json!({"session": session}));
        if result.as_ref().is_ok_and(|read| {
            read["text"]
                .as_str()
                .is_some_and(|text| text.contains(wanted))
        }) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "cannot find {wanted:?}: {result:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
