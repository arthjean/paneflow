use paneflow_api::history::API_REVISION;
use paneflow_wire::client::hello;

use super::*;

fn open_control(server: &Server, token: Option<&str>, compression: bool) -> Control {
    let hello = hello(API_REVISION, 1, token);
    match Control::open_offering(server.endpoint().as_path(), &hello, compression, PATIENCE)
        .unwrap()
    {
        Opened::Welcome(control) => *control,
        _ => panic!("the server refused the handshake"),
    }
}

fn answered(control: &mut Control, method: &str, params: Value) -> Value {
    let answer = control.call(method, params).unwrap();
    assert!(answer.get("error").is_none(), "{method}: {answer}");
    answer["payload"].clone()
}

#[test]
fn a_creation_sent_again_after_a_cut_makes_one_block_and_gives_the_same_answer() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _received) = open_link(&server, "app");
    let workspace = create_workspace(&link, "kept", None);
    let target = first_surface(&view(&link, workspace));
    let pane = first_pane(&view(&link, workspace));
    let workspaces = || {
        call(&link, "workspace.list", json!({}))["workspaces"]
            .as_array()
            .map_or(0, Vec::len)
    };
    let cwd = std::env::temp_dir().display().to_string();
    let creations = [
        (
            "surface.split",
            json!({"surface_id": target, "direction": "horizontal"}),
        ),
        (
            "surface.create",
            json!({"variant": "terminal", "surface_id": target, "direction": "vertical"}),
        ),
        (
            "layout.apply",
            json!({"ops": [{"op": "split", "target": pane, "direction": "vertical", "edge": "after",
                "pane": {"id": PLACEHOLDER, "surfaces": [{"id": PLACEHOLDER + 1, "definition": {"surface_type": "terminal"}}], "active": 0},
                "focus": false}]}),
        ),
        ("workspace.create", json!({"name": "repeated", "cwd": cwd})),
    ];
    let mut control = open_control(&server, None, true);
    for (method, mut params) in creations {
        let before = (shown_sessions(&link, workspace).len(), workspaces());
        params["idempotency_key"] = json!("the same");
        let first = answered(&mut control, method, params.clone());
        let token = control.reconnect_token().to_string();
        control.into_socket().drop_without_close();

        control = open_control(&server, Some(&token), true);
        let again = answered(&mut control, method, params.clone());
        assert_eq!(first, again, "{method}");
        let after = (shown_sessions(&link, workspace).len(), workspaces());
        assert_eq!(
            (after.0 - before.0) + (after.1 - before.1),
            1,
            "{method} went from {before:?} to {after:?}"
        );
        params["idempotency_key"] = json!("another");
        assert_ne!(answered(&mut control, method, params), first, "{method}");
    }
    link.close();
}

#[test]
fn a_creation_whose_answer_was_never_read_is_saved_once_and_its_repeat_gets_the_answer() {
    let home = configured_home();
    let mut server = start_server(home.path());
    let (link, _received) = open_link(&server, "app");
    let titled = |link: &Link, title: &str| {
        call(link, "workspace.list", json!({}))["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["title"] == title)
            .map(|row| row["workspace_id"].clone())
            .collect::<Vec<Value>>()
    };
    let cwd = std::env::temp_dir().display().to_string();
    let creation =
        |name: &str| json!({"name": name, "cwd": cwd, "idempotency_key": format!("key of {name}")});
    let sent_and_cut = |mut control: Control, name: &str| {
        control
            .send_request("workspace.create", creation(name))
            .unwrap();
        let deadline = Instant::now() + PATIENCE;
        while titled(&link, name).is_empty() {
            assert!(Instant::now() < deadline, "{name} is never created");
            std::thread::sleep(Duration::from_millis(20));
        }
        let token = control.reconnect_token().to_string();
        control.into_socket().drop_without_close();
        token
    };

    let token = sent_and_cut(open_control(&server, None, true), "unread");
    let mut control = open_control(&server, Some(&token), true);
    let repeated = answered(&mut control, "workspace.create", creation("unread"));
    let created = titled(&link, "unread");
    assert_eq!((created.len(), &repeated["title"]), (1, &json!("unread")));
    sent_and_cut(control, "unread before a kill");
    link.close();
    server.kill();

    let server = restart_server(home.path());
    let (link, _received) = open_link(&server, "app");
    assert_eq!(titled(&link, "unread"), created);
    assert_eq!(titled(&link, "unread before a kill").len(), 1);
    link.close();
}

#[test]
fn a_compressed_and_a_plain_client_read_the_same_answers() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _received) = open_link(&server, "app");
    let workspace = create_workspace(&link, "kept", None);
    let mut compressed = open_control(&server, None, true);
    let mut plain = open_control(&server, None, false);
    for (method, params) in [
        ("workspace.list", json!({})),
        ("workspace.view", json!({"workspace_id": workspace})),
    ] {
        assert_eq!(
            answered(&mut compressed, method, params.clone()),
            answered(&mut plain, method, params),
            "{method}"
        );
    }
    link.close();
}
