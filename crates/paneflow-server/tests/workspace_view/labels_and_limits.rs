use super::*;

fn applied(link: &Link, op: Value) -> Value {
    call(link, "layout.apply", json!({"ops": [op]}))
}

fn empty_tab(workspace: u64, name: &str) -> Value {
    json!({"op": "open_tab", "workspace": workspace, "fill_empty_active": false, "focus": false,
        "tab": {"id": PLACEHOLDER, "name": name, "worktree": null, "root": null}})
}

fn labels(view: &Value) -> Value {
    let tabs = view["tabs"].as_array().unwrap();
    let names: Vec<&Value> = tabs.iter().map(|tab| &tab["name"]).collect();
    json!([view["title"], names, tabs[0]["panes"][0]["surface"]["name"]])
}

fn everything_held(link: &Link) -> Value {
    let listed = call(link, "workspace.list", json!({}));
    let views: Vec<Value> = listed["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| view(link, row["workspace_id"].as_u64().unwrap()))
        .collect();
    let sessions = call(link, "session.list", json!({}));
    let mut sessions: Vec<String> = sessions
        .as_array()
        .or_else(|| sessions["sessions"].as_array())
        .unwrap()
        .iter()
        .map(|row| row["session"].as_str().unwrap().to_owned())
        .collect();
    sessions.sort();
    json!([views, sessions])
}

fn tab_names(view: &Value) -> Vec<String> {
    view["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tab| tab["name"].as_str().unwrap_or_default().to_owned())
        .collect()
}

#[test]
fn a_label_one_client_changes_reaches_another_and_survives_a_restart() {
    let home = configured_home();
    let mut server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let (other, received) = open_link(&server, "app");
    let workspace = create_workspace(&link, "generated", None);
    bound_session(&link, workspace);
    call(&other, "workspace.attach_all", json!({}));
    applied(&link, empty_tab(workspace, "given at creation"));
    let before = view(&link, workspace);
    assert_eq!(before["tabs"][1]["name"], "given at creation", "{before}");
    let surface = first_surface(&before);
    let tabs = [0, 1].map(|index| before["tabs"][index]["tab_id"].clone());

    for op in [
        json!({"op": "rename_tab", "tab": tabs[0], "name": "first tab"}),
        json!({"op": "rename_tab", "tab": tabs[1], "name": "second tab"}),
        json!({"op": "rename_workspace", "workspace": workspace, "title": "typed workspace"}),
        json!({"op": "rename_surface", "surface": surface, "name": "build"}),
    ] {
        applied(&link, op);
    }
    let last = call(
        &link,
        "surface.rename",
        json!({"surface_id": surface, "name": "build logs"}),
    );
    assert_eq!(last["name"], "build logs", "{last}");
    let renamed = json!(["typed workspace", ["first tab", "second tab"], "build logs"]);
    let reached = revision(&link, workspace);
    next_event(&received, |kind, payload| {
        kind == "workspace_view_changed" && payload["data"]["revision"].as_u64() == Some(reached)
    });
    assert_eq!(labels(&view(&other, workspace)), renamed);
    link.close();
    other.close();
    server.stop();

    let restarted = restart_server(home.path());
    let (link, _events) = open_link(&restarted, "app");
    assert_eq!(labels(&view(&link, workspace)), renamed);

    for op in [
        json!({"op": "rename_tab", "tab": tabs[0], "name": " "}),
        json!({"op": "rename_workspace", "workspace": workspace, "title": ""}),
        json!({"op": "rename_surface", "surface": surface, "name": ""}),
    ] {
        applied(&link, op);
    }
    let cleared = view(&link, workspace);
    let folder = std::env::temp_dir();
    let folder = folder.file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(cleared["title"], folder, "{cleared}");
    assert_eq!(cleared["tabs"][0]["name"], Value::Null, "{cleared}");
    assert_ne!(
        cleared["tabs"][0]["panes"][0]["surface"]["name"], "build logs",
        "{cleared}"
    );
    link.close();
}

#[test]
fn each_limit_given_at_start_refuses_by_name_and_creates_nothing() {
    let split = |workspace: &Value| {
        json!({"op": "split", "target": focused_slot(workspace), "direction": "vertical",
            "edge": "after", "focus": false, "pane": {"id": PLACEHOLDER, "active": 0,
            "surfaces": [{"id": PLACEHOLDER + 1, "definition": {"surface_type": "terminal"}}]}})
    };
    let group = |workspace: &Value| {
        json!({"op": "add_surface", "pane": focused_slot(workspace),
            "surface": {"id": PLACEHOLDER, "definition": {"surface_type": "terminal"}}})
    };
    let tab = |workspace: &Value| empty_tab(workspace["workspace_id"].as_u64().unwrap(), "over");
    let created = |_: &Value| {
        json!({"op": "create_workspace", "select": false, "workspace": {"id": PLACEHOLDER,
            "title": "over", "cwd": "", "space": null, "durable_id": null, "custom_buttons": [],
            "managed_worktrees": [], "tabs": [], "active_tab": 0}})
    };
    type Attempt<'a> = &'a dyn Fn(&Value) -> Value;
    let cases: [(&str, &str, &str, Attempt<'_>); 6] = [
        (
            "--max-workspaces",
            "workspaces",
            "workspace_limit",
            &created,
        ),
        ("--max-surfaces", "surfaces", "total_surface_limit", &split),
        ("--max-surfaces", "surfaces", "total_surface_limit", &group),
        ("--max-tabs", "tabs_per_workspace", "tab_limit", &tab),
        ("--max-panes", "panes_per_tab", "pane_limit", &split),
        (
            "--max-group-panes",
            "panes_per_group",
            "surface_limit",
            &group,
        ),
    ];
    for (option, field, reason, attempt) in cases {
        let home = configured_home();
        let server = serve(home.path(), &[], &[option, "1"]);
        let (link, _events) = open_link(&server, "app");
        let status = call(&link, "server.status", json!({}));
        assert_eq!(status["limits"][field], 1, "{option}: {status}");
        let workspace = create_workspace(&link, "only", None);
        bound_session(&link, workspace);
        let held = everything_held(&link);
        let error = refusal(
            &link,
            "layout.apply",
            json!({"ops": [attempt(&view(&link, workspace))]}),
        );
        assert_eq!(error.reason(), Some(reason), "{option}: {error}");
        let message = error.to_string();
        assert!(
            message.contains("holds 1 ") && message.contains(option),
            "{option}: {message}"
        );
        assert_eq!(everything_held(&link), held, "{option}");
        link.close();
    }
}

#[test]
fn the_methods_that_open_panes_name_the_limit_they_pass_and_create_nothing() {
    let home = configured_home();
    let limits = ["--max-workspaces", "1", "--max-panes", "2"];
    let server = serve(home.path(), &[], &limits);
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "only", None);
    bound_session(&link, workspace);
    let held = everything_held(&link);
    let pane = json!({"type": "pane", "surfaces": [{"surface_type": "terminal"}]});
    let three = json!({"type": "split", "direction": "vertical", "children": [pane, pane, pane]});
    for (method, params, option) in [
        (
            "workspace.create",
            json!({"name": "over"}),
            "--max-workspaces",
        ),
        ("workspace.create", json!({"layout": three}), "--max-panes"),
        (
            "workspace.restore_layout",
            json!({"layout": three}),
            "--max-panes",
        ),
        (
            "workspace.up",
            json!({"panes": [{}, {}, {}]}),
            "--max-panes",
        ),
        ("workspace.up", json!({"panes": [{}]}), "--max-workspaces"),
    ] {
        let message = refusal(&link, method, params).to_string();
        assert!(message.contains(option), "{method}: {message}");
        assert_eq!(everything_held(&link), held, "{method}");
    }
    let surface = first_surface(&view(&link, workspace));
    let split = json!({"surface_id": surface, "direction": "horizontal"});
    call(&link, "surface.split", split.clone());
    let held = everything_held(&link);
    let message = refusal(&link, "surface.split", split).to_string();
    assert!(message.contains("--max-panes"), "{message}");
    assert_eq!(everything_held(&link), held);
    link.close();
}

#[test]
fn a_server_restarted_with_lower_limits_closes_nothing_and_refuses_only_more() {
    let home = configured_home();
    let mut server = serve(home.path(), &[], &["--max-tabs", "0"]);
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "many", None);
    let second = create_workspace(&link, "second", None);
    bound_session(&link, workspace);
    let surface = first_surface(&view(&link, workspace));
    call(
        &link,
        "surface.split",
        json!({"surface_id": surface, "direction": "horizontal"}),
    );
    for index in 1..40 {
        applied(&link, empty_tab(workspace, &format!("tab {index}")));
    }
    let before = view(&link, workspace);
    let names = tab_names(&before);
    assert_eq!(names.len(), 40, "{before}");
    let panes = before["tabs"][0]["panes"].as_array().unwrap().len();
    assert_eq!(panes, 2, "{before}");
    link.close();
    server.stop();

    let lowered: Vec<&str> = [
        "--max-workspaces",
        "--max-surfaces",
        "--max-tabs",
        "--max-panes",
        "--max-group-panes",
    ]
    .into_iter()
    .flat_map(|option| [option, "1"])
    .chain(["--restore"])
    .collect();
    for options in [&lowered[..], &["--restore"], &lowered[..]] {
        let mut server = serve(home.path(), &[], options);
        let (link, _events) = open_link(&server, "app");
        let after = view(&link, workspace);
        assert_eq!(tab_names(&after), names, "{options:?}");
        assert_eq!(
            after["tabs"][0]["panes"].as_array().unwrap().len(),
            panes,
            "{options:?}: {after}"
        );
        assert_eq!(view(&link, second)["title"], "second");
        let error = refusal(
            &link,
            "layout.apply",
            json!({"ops": [empty_tab(workspace, "over")]}),
        );
        assert_eq!(error.reason(), Some("tab_limit"), "{options:?}: {error}");
        applied(
            &link,
            json!({"op": "select_tab", "tab": after["tabs"][39]["tab_id"]}),
        );
        link.close();
        server.stop();
    }
}

#[test]
fn an_imported_session_file_keeps_more_tabs_than_the_default_limit() {
    let home = configured_home();
    let tabs: Vec<Value> = (0..40)
        .map(|index| json!({"name": format!("saved {index}"), "title": format!("saved {index}")}))
        .collect();
    let saved = json!({"version": 4, "active_workspace": 0, "workspaces": [
        {"title": "imported", "cwd": home.path(), "tabs": tabs, "active_tab": 39}
    ]});
    std::fs::write(
        paneflow_home::session_path_in(home.path()),
        saved.to_string(),
    )
    .unwrap();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let listed = call(&link, "workspace.list", json!({}));
    let workspace = listed["workspaces"][0]["workspace_id"].as_u64().unwrap();
    let shown = view(&link, workspace);
    let names = tab_names(&shown);
    assert_eq!(names.len(), 40, "{shown}");
    assert_eq!(names[39], "saved 39");
    link.close();
}

fn stored_labels(view: &Value) -> Vec<Value> {
    let tabs = view["tabs"].as_array().unwrap();
    tabs.iter()
        .flat_map(|tab| tab["panes"].as_array().unwrap())
        .map(|pane| pane["surface"]["name"].clone())
        .collect()
}

#[test]
fn an_answer_gives_the_name_that_was_stored_and_labels_stay_unique_once_cut() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let cwd = std::env::temp_dir();
    let long = "é".repeat(200);
    let cut = "é".repeat(128);
    let folder = cwd.file_name().unwrap().to_string_lossy().into_owned();
    let numbered = |number: &str| format!("{}{number}", "é".repeat(126));
    for (typed, shown) in [
        (long.as_str(), cut.as_str()),
        ("a\u{7}b", "ab"),
        ("\u{7} x", "x"),
        (" ", folder.as_str()),
    ] {
        let created = call(
            &link,
            "workspace.create",
            json!({"name": typed, "cwd": cwd}),
        );
        assert_eq!(created["title"], shown, "{created}");
        let id = created["workspace_id"].as_u64().unwrap();
        assert_eq!(view(&link, id)["title"], shown);

        let pane = json!({"cwd": cwd, "label": typed});
        let up = call(
            &link,
            "workspace.up",
            json!({"name": typed, "panes": [pane, pane, pane]}),
        );
        assert_eq!(up["title"], shown, "{up}");
        let index = up["index"].as_u64().unwrap() as usize;
        let row = &call(&link, "workspace.list", json!({}))["workspaces"][index];
        let id = row["workspace_id"].as_u64().unwrap();
        let shown_view = view(&link, id);
        assert_eq!(shown_view["title"], shown);
        let labels = match typed {
            " " => json!([null, null, null]),
            _ if typed == long => json!([cut, numbered("-2"), numbered("-3")]),
            _ => json!([shown, format!("{shown}-2"), format!("{shown}-3")]),
        };
        assert_eq!(up["labels"], labels, "{up}");
        assert_eq!(json!(stored_labels(&shown_view)), labels);
        let surface = up["surface_ids"][0].as_u64().unwrap();
        let renamed = call(
            &link,
            "surface.rename",
            json!({"surface_id": surface, "name": typed}),
        );
        assert_eq!(renamed["name"], labels[0], "{renamed}");
        assert_eq!(stored_labels(&view(&link, id))[0], labels[0]);
    }
    link.close();
}

#[test]
fn a_pane_opens_with_as_many_surfaces_as_before_unless_the_option_is_given() {
    let layout = |count: usize| {
        let page = json!({"surface_type": "document", "path": "notes.md"});
        json!({"type": "pane", "surfaces": vec![page; count]})
    };
    let grouped = |count: usize| {
        let surfaces: Vec<Value> = (0..count)
            .map(|index| {
                json!({"id": PLACEHOLDER + 10 + index as u64,
                    "definition": {"surface_type": "document", "path": "notes.md"}})
            })
            .collect();
        json!({"id": PLACEHOLDER + 1, "active": 0, "surfaces": surfaces})
    };
    let beside_the_first = |count: usize| json!({"type": "split", "direction": "vertical", "children": [layout(1), layout(count)]});
    for (options, grown, largest) in [
        (&[][..], 8, 64),
        (&["--max-group-panes", "8"][..], 8, 8),
        (&["--max-group-panes", "9"][..], 9, 9),
        (&["--max-group-panes", "70"][..], 70, 70),
    ] {
        let home = configured_home();
        let server = serve(home.path(), &[], options);
        let (link, _events) = open_link(&server, "app");
        let workspace = create_workspace(&link, "only", None);
        bound_session(&link, workspace);
        let attempts = |count: usize| {
            let mut tab = empty_tab(workspace, "grouped");
            tab["tab"]["root"] = grouped(count);
            tab["tab"]["root"]["kind"] = json!("pane");
            let split = json!({"op": "split", "target": focused_slot(&view(&link, workspace)),
                "direction": "vertical", "edge": "after", "focus": false, "pane": grouped(count)});
            let floating = json!({"op": "open_floating", "pane": grouped(count), "focus": false,
                "bounds": {"x": 0.1, "y": 0.1, "width": 0.5, "height": 0.5}});
            [
                ("layout.apply", json!({"ops": [split]})),
                ("layout.apply", json!({"ops": [tab]})),
                ("layout.apply", json!({"ops": [floating]})),
                ("workspace.create", json!({"layout": layout(count)})),
                (
                    "workspace.restore_layout",
                    json!({"layout": beside_the_first(count)}),
                ),
            ]
        };
        let held = everything_held(&link);
        for (method, params) in attempts(largest + 1) {
            let error = refusal(&link, method, params);
            assert_eq!(error.reason(), Some("surface_limit"), "{method}: {error}");
            let message = error.to_string();
            assert!(message.contains(&format!("{largest} panes")), "{message}");
            assert!(message.contains("--max-group-panes"), "{message}");
            assert_eq!(everything_held(&link), held, "{method}");
        }
        for (method, params) in attempts(largest) {
            call(&link, method, params);
        }
        let limits = &call(&link, "server.status", json!({}))["limits"];
        assert_eq!(limits["panes_per_group"], grown, "{limits}");
        assert_eq!(limits["panes_per_new_group"], largest, "{limits}");
        link.close();
    }
}

#[test]
fn a_server_started_with_no_files_has_no_files_service() {
    for (options, offered) in [(&[][..], true), (&["--no-files"][..], false)] {
        let home = configured_home();
        let server = serve(home.path(), &[], options);
        let (link, _events) = open_link(&server, "app");
        create_workspace(&link, "only", None);
        let listed = call(&link, "surface_type.list", json!({}));
        let types = listed["types"].as_array().unwrap();
        assert_eq!(types.iter().any(|known| known["name"] == "files"), offered);
        let create = json!({"variant": "files", "detached": true});
        if offered {
            call(&link, "surface.create", create);
        } else {
            let message = refusal(&link, "surface.create", create).to_string();
            assert!(message.contains("no surface variant files"), "{message}");
        }
        link.close();
    }
}
