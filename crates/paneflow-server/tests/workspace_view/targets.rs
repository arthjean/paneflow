use super::*;

fn resolved(link: &Link, params: Value) -> Value {
    call(link, "target.resolve", params)["results"][0].clone()
}

fn labeled(server: &Server, label: &str) -> (Link, Receiver<LinkEvent>) {
    let (link, events) = open_link(server, "app");
    call(&link, "client.set_label", json!({"label": label}));
    (link, events)
}

fn id_of(link: &Link) -> Value {
    let listed = call(link, "client.list", json!({}));
    listed["clients"].as_array().unwrap().last().unwrap()["client_id"].clone()
}

#[test]
fn the_server_names_what_its_layout_holds_and_says_where_it_is() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let api = create_workspace(&link, "api", None);
    let web = create_workspace(&link, "web", None);
    let shown = view(&link, api);
    let (tab, surface) = (shown["tabs"][0]["tab_id"].clone(), first_surface(&shown));
    let web_surface = first_surface(&view(&link, web));
    let aside = call(
        &link,
        "surface.create",
        json!({"variant": "terminal", "detached": true, "workspace_id": api, "label": "aside"}),
    );
    for (surface, name) in [(surface, "Tests"), (web_surface, "tests")] {
        call(
            &link,
            "surface.rename",
            json!({"surface_id": surface, "name": name}),
        );
    }

    let whole = resolved(
        &link,
        json!({"kinds": ["surface"], "queries": ["tests"], "scope": {"workspace": "API"}}),
    );
    assert_eq!(whole["query"], "tests", "{whole}");
    assert_eq!(whole["status"], "resolved", "{whole}");
    let target = &whole["target"];
    assert_eq!(target["kind"], "surface", "{whole}");
    assert_eq!(target["workspace_id"], api, "{whole}");
    assert_eq!(target["tab_id"], tab, "{whole}");
    assert_eq!(target["surface_id"], surface, "{whole}");
    assert!(target["session"].is_string(), "{whole}");
    assert_eq!(target["label"], "Tests", "{whole}");
    assert_eq!(target["ordinal"], 1, "{whole}");
    assert_eq!(target["where"], "tab 1 of api", "{whole}");
    assert!(target.get("layer_id").is_none(), "{whole}");

    let detached = resolved(&link, json!({"kinds": ["surface"], "queries": ["aside"]}));
    assert_eq!(detached["target"]["surface_id"], aside["surface_id"]);
    assert_eq!(detached["target"]["where"], "detached in api");
    assert!(detached["target"].get("tab_id").is_none(), "{detached}");

    let both = resolved(&link, json!({"kinds": ["surface"], "queries": ["tests"]}));
    assert_eq!(both["status"], "ambiguous", "{both}");
    assert!(both.get("target").is_none(), "{both}");
    let ids: Vec<&Value> = both["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|candidate| &candidate["surface_id"])
        .collect();
    assert_eq!(ids, [surface, web_surface], "{both}");
    let from_web = json!({"kinds": ["surface"], "queries": ["tests"],
        "context": {"surface_id": web_surface}});
    assert_eq!(
        resolved(&link, from_web)["target"]["surface_id"],
        web_surface
    );
    let first = json!({"kinds": ["surface"], "queries": ["position:1"],
        "context": {"workspace_id": api}});
    assert_eq!(resolved(&link, first)["target"]["surface_id"], surface);

    let nothing = resolved(&link, json!({"kinds": ["tab"], "queries": ["nope"]}));
    assert_eq!(nothing["status"], "not_found", "{nothing}");
    assert!(nothing["reason"].as_str().unwrap().contains("nope"));

    for params in [
        json!({"kinds": [], "queries": ["x"]}),
        json!({"kinds": ["client", "tab"], "queries": ["x"]}),
        json!({"kinds": ["workspace"], "queries": ["x"], "scope": {}}),
        json!({"kinds": ["tab"], "queries": ["x"], "scope": {"tab": "1"}}),
        json!({"kinds": ["tab"], "queries": ["x\u{1b}"]}),
    ] {
        let refused = refusal(&link, "target.resolve", params.clone());
        assert_eq!(refused.code, "bad_request", "{params}: {refused}");
    }
    link.close();
}

#[test]
fn a_floating_window_is_named_by_the_surface_it_holds() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "api", None);
    let anchor = first_surface(&view(&link, workspace));
    let split = call(
        &link,
        "surface.split",
        json!({"direction": "vertical", "surface_id": anchor}),
    );
    let surface = split["surface_id"].as_u64().unwrap();
    let pane = view(&link, workspace)["tabs"][0]["panes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pane| pane["surface"]["surface_id"] == surface)
        .unwrap()["slot_id"]
        .clone();
    call(
        &link,
        "layout.apply",
        json!({"ops": [{"op": "float_pane", "pane": pane,
            "bounds": {"x": 0.2, "y": 0.2, "width": 0.4, "height": 0.4}}]}),
    );
    let found = resolved(
        &link,
        json!({"kinds": ["surface"], "queries": [format!("surface:{surface}")]}),
    );
    assert!(found["target"]["layer_id"].is_u64(), "{found}");
    assert_eq!(found["target"]["ordinal"], 2, "{found}");
    link.close();
}

#[test]
fn a_client_is_named_by_its_label_or_the_end_of_its_id_and_completed() {
    let home = configured_home();
    let server = start_server(home.path());
    let (desk, _desk_events) = labeled(&server, "Desk");
    let desk_id = id_of(&desk);
    let (laptop, _laptop_events) = labeled(&server, "laptop");
    let laptop_id = id_of(&laptop);
    let end = |id: &Value| {
        let digits = id
            .as_str()
            .unwrap()
            .rsplit(':')
            .next()
            .unwrap()
            .replace('-', "");
        (6..=32)
            .map(|length| &digits[digits.len() - length..])
            .find(|end| end.contains(|digit: char| digit.is_ascii_alphabetic()))
            .unwrap()
            .to_owned()
    };
    let named = |query: &str| {
        resolved(&desk, json!({"kinds": ["client"], "queries": [query]}))["target"].clone()
    };
    assert_eq!(named("LAPTOP")["client_id"], laptop_id);
    assert_eq!(named(&end(&laptop_id))["client_id"], laptop_id);
    assert_eq!(named(desk_id.as_str().unwrap())["label"], "Desk");
    assert_eq!(named("")["client_id"], desk_id);
    assert_eq!(named("desk")["where"], "workspace-view-test 0");
    let another =
        json!({"kinds": ["client"], "queries": [""], "context": {"client_id": laptop_id}});
    assert_eq!(resolved(&desk, another)["target"]["client_id"], laptop_id);
    let several = json!({"kinds": ["client"], "queries": [""], "context": {}});
    assert_eq!(resolved(&desk, several)["status"], "ambiguous");

    let completed = call(
        &desk,
        "target.complete",
        json!({"kinds": ["client"], "prefix": "d", "context": {}}),
    );
    let first = &completed["completions"][0];
    assert_eq!(first["value"], "Desk", "{completed}");
    assert_eq!(first["form"], "label", "{completed}");
    assert_eq!(first["target"]["client_id"], desk_id, "{completed}");
    laptop.close();
    desk.close();
}

#[test]
fn what_is_typed_is_completed_from_the_scope() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let api = create_workspace(&link, "api", None);
    let web = create_workspace(&link, "web", None);
    let surface = first_surface(&view(&link, api));
    call(
        &link,
        "surface.rename",
        json!({"surface_id": surface, "name": "tests"}),
    );
    let offered = |params: Value| -> Vec<Value> {
        let completed = call(&link, "target.complete", params);
        let offers = completed["completions"].as_array().unwrap();
        offers.iter().map(|offer| offer["value"].clone()).collect()
    };
    assert_eq!(
        offered(json!({"kinds": ["workspace"]})),
        [
            json!("api"),
            json!("web"),
            json!("position:1"),
            json!("position:2"),
            json!(api.to_string()),
            json!(web.to_string()),
        ]
    );
    let scope = json!({"workspace": "api"});
    assert_eq!(
        offered(json!({"kinds": ["surface"], "prefix": "TE", "scope": scope, "context": {}})),
        ["tests"]
    );
    let lost = json!({"kinds": ["surface"], "scope": {"workspace": "nope", "tab": ""}});
    assert!(offered(lost).is_empty());
    let refused = refusal(&link, "target.complete", json!({"kinds": ["tab", "tab"]}));
    assert_eq!(refused.code, "bad_request", "{refused}");
    link.close();
}

#[test]
fn a_workspace_selected_by_its_id_is_shown_wherever_it_moved() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let api = create_workspace(&link, "api", None);
    let web = create_workspace(&link, "web", None);
    let found = resolved(&link, json!({"kinds": ["workspace"], "queries": ["web"]}));
    assert_eq!(found["target"]["workspace_id"], web, "{found}");
    call(&link, "workspace.select", json!({"workspace_id": api}));
    let moved = json!({"ops": [{"op": "reorder_workspace", "workspace": web, "to": 0}]});
    call(&link, "layout.apply", moved);

    let selected = call(&link, "workspace.select", json!({"workspace_id": web}));
    assert_eq!(selected, json!({"selected": 0}));
    let shown = resolved(&link, json!({"kinds": ["workspace"], "queries": [""]}));
    assert_eq!(shown["target"]["workspace_id"], web, "{shown}");
    for params in [
        json!({"workspace_id": 999_999}),
        json!({"workspace_id": web, "index": 0}),
        json!({}),
    ] {
        refusal(&link, "workspace.select", params);
    }
    link.close();
}
