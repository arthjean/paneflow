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

fn spoil(home: &Path, session: &str, whole_file: bool) {
    let path = home.join("session.json");
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let tabs = saved["workspaces"][0]["tabs"].as_array_mut().unwrap();
    let tab = tabs
        .iter_mut()
        .find(|tab| tab.to_string().contains(session))
        .expect("the tab is saved");
    tab["layout"]["type"] = json!("panel");
    let mut text = saved.to_string();
    if whole_file {
        text.push('}');
    }
    std::fs::write(path, text).unwrap();
}

fn files_aside(home: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(home)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.contains(".partial-") || name.contains(".unreadable-")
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

fn wait_until(what: &str, mut holds: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !holds() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn a_layout_set_aside_keeps_its_programs(whole_file: bool) {
    let home = configured_home();
    let mut server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "aside", None);
    bound_session(&link, workspace);
    let running = open_tab(&link, workspace, PLACEHOLDER + 10);
    let ended = open_tab(&link, workspace, PLACEHOLDER + 20);
    let saved = home.path().join("session.json");
    wait_until("the layout is saved", || {
        std::fs::read_to_string(&saved)
            .is_ok_and(|text| text.contains(&running) && text.contains(&ended))
            && call(&link, "worker.status", json!({}))["layout"]["pending_write"] == false
    });
    let pid = session_row(&link, &running).unwrap()["pid"].clone();
    link.close();
    spoil(home.path(), &running, whole_file);

    let (link, _events) = open_link(&server, "app");
    let attached = call(&link, "layout.attach", json!({"client": "window"}));
    assert!(!attached.to_string().contains(&running), "{attached}");
    call(&link, "session.stop", json!({"session": ended}));
    wait_until("the program ends", || {
        session_row(&link, &ended).is_none_or(|row| row["live"] == false)
    });
    let nothing = json!({"forgotten": [], "stopped": []});
    for live in [false, true] {
        assert_eq!(sweep(&link, live), nothing, "live {live}");
    }
    assert_named(&link, &running);

    create_workspace(&link, "written after", None);
    wait_until("the replaced file is kept", || {
        files_aside(home.path()).len() == 1
    });
    for live in [false, true] {
        assert_eq!(sweep(&link, live), nothing, "after the write, live {live}");
    }
    let row = session_row(&link, &running).expect("the program is still listed");
    assert_eq!((&row["live"], &row["pid"]), (&json!(true), &pid), "{row}");
    link.close();
    server.stop();

    let server = restart_server(home.path());
    let (link, _events) = open_link(&server, "app");
    call(&link, "layout.attach", json!({"client": "window"}));
    for live in [false, true] {
        assert_eq!(sweep(&link, live), nothing, "after a restart, live {live}");
    }
    assert_named(&link, &running);
    assert!(session_row(&link, &running).is_some());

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
fn a_detached_terminal_set_aside_keeps_its_program_until_its_file_is_moved_away() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "aside", None);
    bound_session(&link, workspace);
    let detached = || {
        let created = call(
            &link,
            "surface.create",
            json!({"variant": "terminal", "detached": true, "workspace_id": workspace}),
        );
        created["session"].as_str().unwrap().to_string()
    };
    let (unreadable, readable) = (detached(), detached());
    let path = home.path().join("session.json");
    wait_until("the layout is saved", || {
        std::fs::read_to_string(&path)
            .is_ok_and(|text| text.contains(&unreadable) && text.contains(&readable))
            && call(&link, "worker.status", json!({}))["layout"]["pending_write"] == false
    });
    let pid = |link: &Link, session: &str| {
        let row = session_row(link, session).expect("the program is listed");
        assert_eq!(row["live"], true, "{row}");
        row["pid"].clone()
    };
    let before = [&unreadable, &readable].map(|session| pid(&link, session));
    link.close();
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let part = saved["workspaces"][0]["detached"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|part| part.to_string().contains(&unreadable))
        .unwrap();
    part["surface"] = json!("broken");
    std::fs::write(&path, saved.to_string()).unwrap();

    let (link, _events) = open_link(&server, "app");
    let attached = call(&link, "layout.attach", json!({"client": "window"}));
    assert!(!attached.to_string().contains(&unreadable), "{attached}");
    let nothing = json!({"forgotten": [], "stopped": []});
    for live in [false, true] {
        assert_eq!(sweep(&link, live), nothing, "live {live}");
    }
    assert_named(&link, &unreadable);
    create_workspace(&link, "written after", None);
    wait_until("the replaced file is kept", || {
        files_aside(home.path()).len() == 1
    });
    for live in [false, true] {
        assert_eq!(sweep(&link, live), nothing, "after the write, live {live}");
    }
    let after = [&unreadable, &readable].map(|session| pid(&link, session));
    assert_eq!(after, before);

    for file in files_aside(home.path()) {
        std::fs::remove_file(file).unwrap();
    }
    assert_eq!(sweep(&link, true)["stopped"], json!([unreadable]));
    assert_eq!(pid(&link, &readable), before[1]);
    link.close();
}
