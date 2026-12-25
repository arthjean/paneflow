use paneflow_wire::client::{Received, hello};

use super::*;

fn idle() -> String {
    format!("{} idle", fixture())
}

fn pid(link: &Link, session: &str) -> u64 {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let known = call(link, "session.inspect", json!({"session": session}));
        if known["live"] == true
            && let Some(pid) = known["process"]["pid"].as_u64()
        {
            return pid;
        }
        assert!(Instant::now() < deadline, "no live process: {known}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn create_detached(link: &Link, workspace: u64, command: &str) -> Value {
    call(
        link,
        "surface.create",
        json!({"variant": "terminal", "detached": true, "workspace_id": workspace,
            "label": "aside", "options": {"command": command}}),
    )
}

fn row(link: &Link, workspace: u64, surface: u64) -> Option<Value> {
    let listed = call(
        link,
        "workspace.list_surfaces",
        json!({"workspace_id": workspace}),
    );
    listed["surfaces"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["surface_id"] == surface)
        .cloned()
}

fn placement(link: &Link, workspace: u64, surface: u64) -> Value {
    row(link, workspace, surface).expect("the surface is listed")["placement"].clone()
}

fn sweep_as_a_window_that_opens(link: &Link) {
    call(link, "layout.attach", json!({"client": "window"}));
    for params in [json!({"live": true}), json!({"live": true, "keep": []})] {
        assert_eq!(call(link, "layout.sweep", params)["stopped"], json!([]));
    }
}

#[test]
fn a_terminal_outside_a_tab_keeps_its_program_through_every_placement() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "aside", None);
    let shown = view(&link, workspace);
    let anchor = first_surface(&shown);

    let created = create_detached(&link, workspace, &idle());
    let surface = created["surface_id"].as_u64().unwrap();
    let session = created["session"].as_str().unwrap().to_string();
    assert!(
        created.get("pane_id").is_none_or(Value::is_null),
        "{created}"
    );
    assert!(
        created.get("tab_id").is_none_or(Value::is_null),
        "{created}"
    );
    assert!(
        created["revision"].as_u64() > shown["revision"].as_u64(),
        "{created}"
    );
    let process = pid(&link, &session);

    let listed = row(&link, workspace, surface).unwrap();
    assert_eq!(listed["placement"], "detached", "{listed}");
    assert_eq!(listed["label"], "aside", "{listed}");
    assert!(listed.get("tab_id").is_none_or(Value::is_null), "{listed}");
    let seen = view(&link, workspace);
    assert_eq!(seen["revision"], created["revision"], "{seen}");
    assert_eq!(seen["tabs"], shown["tabs"], "{seen}");
    assert_eq!(seen["layout"]["detached"][0]["id"], surface, "{seen}");
    let host = call(&link, "surface.list", json!({}));
    let host_row = host["surfaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["session"] == session)
        .unwrap();
    assert_eq!(host_row["detached"], true, "{host_row}");

    for round in 0..2 {
        let (window, _) = open_link(&server, "app");
        sweep_as_a_window_that_opens(&window);
        window.close();

        let placed = call(
            &link,
            "surface.place",
            json!({"surface_id": surface, "beside": anchor, "direction": "horizontal"}),
        );
        assert!(placed["tab_id"].is_u64(), "{placed}");
        assert_eq!(placed["workspace_id"], workspace, "{placed}");
        let shown = row(&link, workspace, surface).unwrap();
        assert_eq!(shown["placement"], "tiled", "{shown}");
        assert_eq!(shown["tab_id"], placed["tab_id"], "{shown}");
        assert!(view(&link, workspace).to_string().contains(&session));
        assert_eq!(pid(&link, &session), process, "round {round}");

        let detached = call(&link, "surface.detach", json!({"surface_id": surface}));
        assert_eq!(detached["workspace_id"], workspace, "{detached}");
        let again = call(&link, "surface.detach", json!({"surface_id": surface}));
        assert_eq!(again["revision"], detached["revision"], "{again}");
        assert_eq!(placement(&link, workspace, surface), "detached");
        assert_eq!(pid(&link, &session), process, "round {round}");
    }

    let placed = call(&link, "surface.place", json!({"surface_id": surface}));
    assert!(placed["pane_id"].is_u64(), "{placed}");
    assert_eq!(pid(&link, &session), process);
    let unknown = json!({"surface_id": 987_654_321});
    assert_eq!(refusal(&link, "surface.detach", unknown).code, "not_found");
    link.close();
}

#[test]
fn an_older_client_keeps_editing_what_it_read_when_a_script_opens_a_terminal_outside_a_tab() {
    let home = configured_home();
    let server = start_server(home.path());
    let (script, _events) = open_link(&server, "cli");
    for spoken in [2, 14, 30] {
        let workspace = create_workspace(&script, &format!("older {spoken}"), None);
        bound_session(&script, workspace);
        let Opened::Welcome(mut older) = Control::open(
            server.endpoint().as_path(),
            &hello(spoken, 1, None),
            PATIENCE,
        )
        .unwrap() else {
            panic!("no welcome")
        };
        assert_eq!(older.welcome["api_revision"], spoken);
        let named = json!({"workspace_id": workspace});
        let attached = answered(&mut older, "workspace.attach", named.clone());
        assert!(attached["error"].is_null(), "{attached}");
        let held = answered(&mut older, "workspace.view", named.clone())["payload"].clone();
        let tab = held["tabs"][0]["tab_id"].as_u64().unwrap();

        let created = create_detached(&script, workspace, &idle());
        let session = created["session"].as_str().unwrap();
        assert!(created["revision"].as_u64() > held["revision"].as_u64());
        heard_until(&mut older, |message| {
            shows(message, workspace, &created["revision"])
        });

        let title = format!("renamed by {spoken}");
        let applied = answered(
            &mut older,
            "layout.apply",
            json!({"ops": [{"op": "rename_tab", "tab": tab, "name": title}]}),
        );
        assert!(applied["error"].is_null(), "{applied}");
        let after = answered(&mut older, "workspace.view", named)["payload"].clone();
        assert!(!after.to_string().contains(session), "{after}");
        assert!(after["layout"].get("detached").is_none(), "{after}");
        assert_eq!(after["tabs"][0]["panes"], held["tabs"][0]["panes"]);
        let current = view(&script, workspace);
        assert_eq!(current["tabs"][0]["name"], title, "{current}");
        assert_eq!(
            current["layout"]["detached"][0]["id"], created["surface_id"],
            "{current}"
        );
        older.close();
    }
    script.close();
}

#[test]
fn no_cleanup_ends_a_terminal_outside_a_tab() {
    let home = configured_home();
    let mut server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "kept", None);
    let anchor = first_surface(&view(&link, workspace));
    let created = create_detached(&link, workspace, &idle());
    let surface = created["surface_id"].as_u64().unwrap();
    let session = created["session"].as_str().unwrap().to_string();
    let process = pid(&link, &session);

    let (first, _) = open_link(&server, "app");
    let (second, _) = open_link(&server, "app");
    sweep_as_a_window_that_opens(&first);
    sweep_as_a_window_that_opens(&second);
    assert_eq!(pid(&link, &session), process, "two windows opened");

    let mut older = hello(1, 1, None);
    older["client"]["kind"] = json!("app");
    let Opened::Welcome(mut older) =
        Control::open(server.endpoint().as_path(), &older, PATIENCE).unwrap()
    else {
        panic!("no welcome")
    };
    let attached = older
        .call("layout.attach", json!({"client": "window"}))
        .unwrap();
    assert!(attached["error"].is_null(), "{attached}");
    let swept = older
        .call("layout.sweep", json!({"live": true, "keep": []}))
        .unwrap();
    assert_eq!(swept["payload"]["stopped"], json!([]), "{swept}");
    assert_eq!(placement(&link, workspace, surface), "detached");
    assert_eq!(pid(&link, &session), process, "an older window opened");
    drop(older);

    call(
        &link,
        "surface.place",
        json!({"surface_id": surface, "beside": anchor}),
    );
    let tab = view(&link, workspace)["tabs"][0]["tab_id"].clone();
    call(&link, "surface.detach", json!({"surface_id": surface}));
    call(
        &link,
        "layout.apply",
        json!({"ops": [{"op": "close_tab", "tab": tab}]}),
    );
    assert_eq!(placement(&link, workspace, surface), "detached");
    assert_eq!(pid(&link, &session), process, "its last tab closed");

    for open in [first, second, link] {
        open.close();
    }
    server.stop();
    let server = restart_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let again = row(&link, workspace, surface).expect("the record survives a restart");
    assert_eq!(again["placement"], "detached", "{again}");
    assert_eq!(again["session"], session, "{again}");
    sweep_as_a_window_that_opens(&link);
    assert!(session_row(&link, &session).is_some());

    call(
        &link,
        "layout.apply",
        json!({"ops": [{"op": "close_workspace", "workspace": workspace, "focus": false}]}),
    );
    let deadline = Instant::now() + PATIENCE;
    while session_row(&link, &session).is_some_and(|row| row["live"] == true) {
        assert!(Instant::now() < deadline, "the closed workspace kept it");
        std::thread::sleep(Duration::from_millis(50));
    }
    link.close();
}

#[test]
fn a_terminal_that_ends_outside_a_tab_stays_readable_until_it_is_closed() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "ended", None);
    let command = if cfg!(windows) {
        "echo said-before-the-end& exit"
    } else {
        "echo said-before-the-end; exit"
    };
    let created = create_detached(&link, workspace, command);
    let surface = created["surface_id"].as_u64().unwrap();
    let session = created["session"].as_str().unwrap();
    let deadline = Instant::now() + PATIENCE;
    while call(&link, "session.text", json!({"session": session}))["live"] == true {
        assert!(Instant::now() < deadline, "the program never ended");
        std::thread::sleep(Duration::from_millis(50));
    }
    sweep_as_a_window_that_opens(&link);

    let record = row(&link, workspace, surface).expect("the ended surface is listed");
    assert_eq!(record["placement"], "detached", "{record}");
    assert_eq!(record["session"], session, "{record}");
    let described = call(&link, "surface.describe", json!({"surface_id": surface}));
    assert_eq!(described["surface"]["label"], "aside", "{described}");
    let text = call(&link, "session.text", json!({"session": session}));
    assert_eq!(text["live"], false, "{text}");
    assert!(
        text["text"]
            .as_str()
            .unwrap()
            .contains("said-before-the-end"),
        "{text}"
    );

    call(
        &link,
        "layout.apply",
        json!({"ops": [{"op": "close_surface", "surface": surface}]}),
    );
    assert!(row(&link, workspace, surface).is_none());
    link.close();
}

fn heard_until(control: &mut Control, last: impl Fn(&Value) -> bool) -> Vec<Value> {
    let mut heard = Vec::new();
    loop {
        match control.next_message() {
            Received::Json(message) => {
                let done = last(&message);
                heard.push(message);
                if done {
                    return heard;
                }
            }
            other => panic!("the connection went silent: {other:?}, after {heard:?}"),
        }
    }
}

fn answered(control: &mut Control, method: &str, params: Value) -> Value {
    let id = control.send_request(method, params).unwrap();
    let mut heard = heard_until(control, |message| message["id"] == id);
    heard.pop().unwrap()
}

fn shows(message: &Value, workspace: u64, revision: &Value) -> bool {
    let event = &message["payload"];
    event["type"] == "workspace_view_changed"
        && event["payload"]["workspace_id"] == workspace
        && event["payload"]["data"]["revision"].as_u64() >= revision.as_u64()
}

#[test]
fn a_client_that_leaves_a_workspace_hears_no_more_of_it_and_stays_connected() {
    let home = configured_home();
    let server = start_server(home.path());
    let (setup, _) = open_link(&server, "cli");
    let left = create_workspace(&setup, "left", None);
    let kept = create_workspace(&setup, "kept", None);
    let hello = LinkHello::new("app", "workspace-view-test", "0").message(None);
    let Ok(Opened::Welcome(mut client)) = Control::open(&server.endpoint(), &hello, PATIENCE)
    else {
        panic!("the server refused the client");
    };
    let id = client.client_id().to_owned();
    for workspace in [left, kept] {
        let attached = answered(
            &mut client,
            "workspace.attach",
            json!({"workspace_id": workspace}),
        );
        assert_eq!(attached["payload"]["client_id"], id, "{attached}");
        let shown = &attached["payload"]["view"]["workspace_id"];
        assert_eq!(*shown, workspace, "{attached}");
    }
    for workspace in [left, kept] {
        bound_session(&setup, workspace);
        let owned = answered(
            &mut client,
            "surface.own",
            json!({"workspace_id": workspace}),
        );
        assert!(owned["error"].is_null(), "{owned}");
    }
    let rename = |workspace: u64, title: &str| {
        call(
            &setup,
            "layout.apply",
            json!({"ops": [{"op": "rename_workspace", "workspace": workspace, "title": title}]}),
        );
        let revision = view(&setup, workspace)["revision"].clone();
        assert!(revision.is_u64(), "{revision}");
        revision
    };
    rename(left, "heard or dropped");

    let leave = json!({"workspace_id": left});
    let detached = answered(&mut client, "workspace.detach", leave.clone());
    assert_eq!(detached["payload"]["detached"], true, "{detached}");
    rename(left, "unheard");
    let revision = rename(kept, "heard");
    let after = heard_until(&mut client, |message| shows(message, kept, &revision));
    assert!(
        after
            .iter()
            .all(|message| message["payload"]["payload"]["workspace_id"] != left),
        "{after:?}"
    );

    let again = answered(&mut client, "workspace.detach", leave.clone());
    assert_eq!(again["payload"]["detached"], false, "{again}");
    let owners = [left, kept].map(|workspace| {
        view(&setup, workspace)["tabs"][0]["panes"][0]["surface"]["owner"].clone()
    });
    assert_eq!(owners, [Value::Null, json!(id)]);
    let refused = answered(&mut client, "surface.own", leave.clone());
    assert_eq!(refused["error"]["code"], "bad_request", "{refused}");
    answered(
        &mut client,
        "workspace.detach",
        json!({"workspace_id": kept}),
    );
    answered(&mut client, "workspace.attach", leave);
    let revision = rename(left, "heard again");
    heard_until(&mut client, |message| shows(message, left, &revision));
    client.close();
    setup.close();
}

#[test]
fn a_bootstrap_attaches_the_named_workspaces_and_gives_the_asked_tickets() {
    let home = configured_home();
    let server = start_server(home.path());
    let (setup, _) = open_link(&server, "cli");
    let created = call(&setup, "workspace.create", json!({"name": "first"}));
    let first = created["workspace_id"].as_u64().unwrap();
    assert_eq!(created["tabs"].as_array().unwrap().len(), 1, "{created}");
    assert!(created["tabs"][0]["tab_id"].is_u64(), "{created}");
    let second = create_workspace(&setup, "second", None);
    let sessions = [first, second].map(|workspace| bound_session(&setup, workspace));

    let (link, received) = open_link(&server, "app");
    let too_many = vec![json!({"type": "terminal"}); 9];
    for data_tickets in [json!(too_many), json!([{"type": ""}])] {
        let refused = refusal(
            &link,
            "client.bootstrap",
            json!({"attach_workspace_ids": [first], "data_tickets": data_tickets}),
        );
        assert_eq!(refused.code, "bad_request", "{refused}");
    }
    let own = json!({"workspace_id": first});
    assert_eq!(
        refusal(&link, "surface.own", own.clone()).code,
        "bad_request"
    );

    let booted = call(
        &link,
        "client.bootstrap",
        json!({"preferred_workspace_id": second, "event_scope": "workspace",
        "attach_workspace_ids": [first, 987_654_321, second, first],
        "data_tickets": [
            {"type": "terminal", "subprotocol": "paneflow.data.terminal.v1"},
            {"type": "terminal", "data_ref_id": "elsewhere"},
            {"type": "document"}
        ]}),
    );
    assert_eq!(booted["client_id"], link.client_id(), "{booted}");
    assert_eq!(booted["workspace"]["workspace_id"], second, "{booted}");
    let attached: Vec<_> = booted["attached_workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            assert_eq!(
                entry["workspace"]["workspace_id"], entry["view"]["workspace_id"],
                "{entry}"
            );
            entry["view"]["workspace_id"].as_u64().unwrap()
        })
        .collect();
    assert_eq!(attached, [first, second], "{booted}");
    let tickets = booted["tickets"].as_array().unwrap();
    let mut given: Vec<_> = tickets
        .iter()
        .map(|ticket| {
            assert_eq!(ticket["subprotocol"], "paneflow.data.terminal.v1");
            assert!(ticket["expires_in_ms"].as_u64().unwrap() > 0, "{ticket}");
            assert!(ticket["data_ref_id"].is_null(), "{ticket}");
            (
                ticket["workspace_id"].as_u64().unwrap(),
                ticket["session"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    given.sort();
    let mut expected: Vec<_> = [first, second].into_iter().zip(sessions).collect();
    expected.sort();
    assert_eq!(given, expected, "{booted}");
    assert_eq!(call(&link, "surface.own", own)["owner"], link.client_id());

    create_workspace(&setup, "third", None);
    next_event(&received, |kind, _| kind == "workspaces_changed");

    let (none, _) = open_link(&server, "app");
    let booted = call(
        &none,
        "client.bootstrap",
        json!({"attach_workspace_ids": [], "data_tickets": []}),
    );
    assert_eq!(booted["attached_workspaces"], json!([]), "{booted}");
    assert_eq!(booted["tickets"], json!([]), "{booted}");
    assert!(booted["view"].is_object(), "{booted}");
    for open in [setup, link, none] {
        open.close();
    }
}
