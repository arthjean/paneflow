use super::*;

fn open_tab(link: &Link, workspace: u64, placeholder: u64) -> String {
    let applied = call(
        link,
        "layout.apply",
        json!({"ops": [{"op": "open_tab", "workspace": workspace, "fill_empty_active": false,
            "tab": {"id": placeholder, "name": null, "worktree": null, "root": {
                "kind": "pane", "id": placeholder + 1, "active": 0,
                "surfaces": [{"id": placeholder + 2, "definition": {"surface_type": "terminal"}}]}}}]}),
    );
    let surface = applied["ids"][(placeholder + 2).to_string()].as_u64();
    surface_session(link, workspace, surface.unwrap())
}

pub(super) fn spoil(home: &Path, session: &str, whole_file: bool) {
    let path = home.join("state.db");
    let mut saved = std::fs::read(&path).unwrap();
    if whole_file {
        saved[..16].fill(b'?');
    } else {
        let quoted = format!("\"{session}\"").into_bytes();
        let places: Vec<usize> = saved
            .windows(quoted.len())
            .enumerate()
            .filter(|(_, found)| *found == quoted)
            .map(|(place, _)| place)
            .collect();
        assert!(!places.is_empty(), "the tab is saved");
        for place in places {
            saved[place] = b' ';
        }
    }
    std::fs::write(path, saved).unwrap();
}

fn files_aside(home: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(home)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with("state.db.damaged-") && !name.ends_with("-wal")
        })
        .collect()
}

fn sweep(link: &Link, live: bool) -> Value {
    call(link, "layout.sweep", json!({"live": live}))
}

fn assert_named(link: &Link, session: &str) {
    let status = call(link, "worker.status", json!({}));
    let aside = status["layout"]["set_aside"].as_array().unwrap();
    assert!(
        aside.iter().any(|part| part["sessions"]
            .as_array()
            .unwrap()
            .contains(&json!(session))),
        "{status}"
    );
}

fn a_layout_set_aside_keeps_its_programs(whole_file: bool) {
    let home = configured_home();
    let mut server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "aside", None);
    bound_session(&link, workspace);
    let running = open_tab(&link, workspace, PLACEHOLDER + 10);
    let other = open_tab(&link, workspace, PLACEHOLDER + 20);
    link.close();
    server.stop();
    spoil(home.path(), &running, whole_file);

    for start in ["after the damage", "after another restart"] {
        let mut server = restart_server(home.path());
        assert_eq!(files_aside(home.path()).len(), 1, "{start}");
        let (link, _events) = open_link(&server, "app");
        let attached = call(&link, "layout.attach", json!({"client": "window"}));
        assert!(!attached.to_string().contains(&running), "{attached}");
        assert_eq!(attached.to_string().contains(&other), !whole_file);
        let nothing = json!({"forgotten": [], "stopped": []});
        for live in [false, true] {
            assert_eq!(sweep(&link, live), nothing, "{start}, live {live}");
        }
        assert_named(&link, &running);
        assert!(session_row(&link, &running).is_some(), "{start}");
        create_workspace(&link, start, None);
        link.close();
        server.stop();
    }

    let server = restart_server(home.path());
    let (link, _events) = open_link(&server, "app");
    call(&link, "layout.attach", json!({"client": "window"}));
    for file in files_aside(home.path()) {
        std::fs::remove_file(file).unwrap();
    }
    let swept = sweep(&link, true);
    let forgotten = swept["forgotten"].as_array().unwrap();
    assert!(forgotten.contains(&json!(running)), "{swept}");
    let status = call(&link, "worker.status", json!({}));
    assert_eq!(status["layout"]["set_aside"], json!([]), "{status}");
    link.close();
}

#[test]
fn a_tab_set_aside_keeps_its_programs_until_its_file_is_moved_away() {
    a_layout_set_aside_keeps_its_programs(false);
}

#[test]
fn a_whole_layout_set_aside_keeps_its_programs_until_its_file_is_moved_away() {
    a_layout_set_aside_keeps_its_programs(true);
}

#[test]
fn a_detached_terminal_set_aside_costs_only_itself_and_keeps_its_record() {
    let home = configured_home();
    let mut server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "aside", None);
    let shown = bound_session(&link, workspace);
    let detached = || {
        let created = call(
            &link,
            "surface.create",
            json!({"variant": "terminal", "detached": true, "workspace_id": workspace}),
        );
        created["session"].as_str().unwrap().to_string()
    };
    let (unreadable, readable) = (detached(), detached());
    link.close();
    server.stop();
    spoil(home.path(), &unreadable, false);

    for start in ["after the damage", "after another restart"] {
        let mut server = restart_server(home.path());
        assert_eq!(files_aside(home.path()).len(), 1, "{start}");
        let (link, _events) = open_link(&server, "app");
        let attached = call(&link, "layout.attach", json!({"client": "window"}));
        let kept = &attached["view"]["state"]["workspaces"][0]["detached"];
        assert_eq!(kept.as_array().unwrap().len(), 1, "{attached}");
        assert_eq!(kept[0]["definition"]["session"], readable, "{attached}");
        assert!(attached.to_string().contains(&shown), "{attached}");
        let nothing = json!({"forgotten": [], "stopped": []});
        for live in [false, true] {
            assert_eq!(sweep(&link, live), nothing, "{start}, live {live}");
        }
        assert_named(&link, &unreadable);
        assert!(session_row(&link, &unreadable).is_some(), "{start}");
        link.close();
        server.stop();
    }

    for file in files_aside(home.path()) {
        std::fs::remove_file(file).unwrap();
    }
    let server = restart_server(home.path());
    let (link, _events) = open_link(&server, "app");
    call(&link, "layout.attach", json!({"client": "window"}));
    assert_eq!(sweep(&link, true)["forgotten"], json!([unreadable]));
    assert!(session_row(&link, &readable).is_some());
    link.close();
}
