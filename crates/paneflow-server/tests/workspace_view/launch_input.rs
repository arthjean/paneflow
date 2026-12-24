use super::*;

fn printing(marker: &str) -> String {
    if cfg!(windows) {
        format!("echo pf-^{marker}")
    } else {
        format!("echo pf-\"\"{marker}")
    }
}

fn screen(link: &Link, session: &str) -> String {
    let params = json!({"session": session, "lines": 1000});
    match link.call("surface.read", params, PATIENCE) {
        Ok(read) => read["text"].as_str().unwrap_or_default().to_string(),
        Err(error) if error.message.contains("is still starting") => String::new(),
        Err(error) => panic!("surface.read failed: {error}"),
    }
}

fn times_printed(screen: &str, marker: &str) -> usize {
    let printed = format!("pf-{marker}");
    screen
        .lines()
        .filter(|line| line.trim_end() == printed)
        .count()
}

fn at_a_prompt(screen: &str) -> bool {
    screen.trim_end().ends_with(['$', '#', '>'])
}

fn wait_for_screen(link: &Link, session: &str, what: &str, shown: impl Fn(&str) -> bool) -> String {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let text = screen(link, session);
        if shown(&text) {
            return text;
        }
        assert!(
            Instant::now() < deadline,
            "the terminal never showed {what}: {text}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn wait_until_printed(link: &Link, session: &str, marker: &str) -> String {
    wait_for_screen(link, session, marker, |text| {
        times_printed(text, marker) > 0
    })
}

fn apply(link: &Link, ops: Value) -> Value {
    call(link, "layout.apply", json!({"ops": ops}))
}

fn assigned(applied: &Value, placeholder: u64) -> u64 {
    applied["ids"][placeholder.to_string()]
        .as_u64()
        .unwrap_or_else(|| panic!("no id for {placeholder}: {applied}"))
}

fn terminal(id: u64, marker: &str) -> Value {
    json!({"id": id, "definition": {"surface_type": "terminal", "command": printing(marker)}})
}

fn pane_node(id: u64, surface: Value) -> Value {
    json!({"kind": "pane", "id": id, "active": 0, "surfaces": [surface]})
}

fn split(target: u64, id: u64, surface: Value) -> Value {
    json!({"op": "split", "target": target, "direction": "horizontal", "edge": "after",
        "focus": false, "pane": {"id": id, "active": 0, "surfaces": [surface]}})
}

fn probe(link: &Link, session: &str) -> String {
    let echo_probe = if cfg!(windows) {
        "ZWNobyBwZi1ecHJvYmUN"
    } else {
        "ZWNobyBwZi0iInByb2JlDQ=="
    };
    wait_for_screen(link, session, "its prompt", at_a_prompt);
    call(
        link,
        "session.input",
        json!({"session": session, "data": echo_probe}),
    );
    wait_until_printed(link, session, "probe")
}

fn after_the_next_launch(link: &Link, workspace: u64, target: u64, id: u64, marker: &str) {
    let applied = apply(link, json!([split(target, id, terminal(id + 1, marker))]));
    let session = surface_session(link, workspace, assigned(&applied, id + 1));
    wait_until_printed(link, &session, marker);
}

#[test]
fn layout_apply_runs_the_command_of_every_terminal_it_starts_once_with_no_window() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "cli");
    let workspace = create_workspace(&link, "launch", None);
    let pane = first_pane(&view(&link, workspace));
    let id = |offset: u64| PLACEHOLDER + offset;
    let applied = apply(
        &link,
        json!([
            split(pane, id(0), terminal(id(1), "split")),
            {"op": "add_surface", "pane": id(0), "surface": terminal(id(2), "added")},
            {"op": "open_tab", "workspace": workspace, "fill_empty_active": false,
                "tab": {"id": id(10), "root": pane_node(id(11), terminal(id(12), "tab"))}},
            {"op": "restore_layout", "tab": id(10), "layout": {"kind": "split",
                "direction": "vertical", "ratios": [0.5, 0.5], "children": [
                    pane_node(id(20), terminal(id(21), "reused")),
                    pane_node(id(22), terminal(id(23), "restored"))]}},
            {"op": "create_workspace", "select": false, "workspace": {
                "id": id(40), "title": "second", "cwd": std::env::temp_dir(),
                "custom_buttons": [], "managed_worktrees": [], "active_tab": 1,
                "tabs": [{"id": id(41), "root": pane_node(id(42), terminal(id(43), "workspace"))},
                    {"id": id(44)}]}},
            {"op": "launch_template", "workspace": id(40),
                "root": pane_node(id(30), terminal(id(31), "template"))}
        ]),
    );
    let second = assigned(&applied, id(40));
    let started = [
        (workspace, id(1), "split"),
        (workspace, id(2), "added"),
        (workspace, id(12), "tab"),
        (workspace, id(23), "restored"),
        (second, id(31), "template"),
        (second, id(43), "workspace"),
    ]
    .map(|(workspace, placeholder, marker)| {
        let surface = assigned(&applied, placeholder);
        (surface_session(&link, workspace, surface), marker)
    });
    for (session, marker) in &started {
        wait_until_printed(&link, session, marker);
    }
    for (session, marker) in &started {
        let text = probe(&link, session);
        assert_eq!(times_printed(&text, marker), 1, "{marker}: {text}");
    }
    link.close();
}

#[test]
fn layout_apply_runs_a_command_once_while_a_window_is_attached() {
    let home = configured_home();
    let server = start_server(home.path());
    let (window, _window_events) = open_link(&server, "app");
    let workspace = create_workspace(&window, "attached", None);
    call(&window, "layout.attach", json!({"client": "window"}));
    let (cli, _events) = open_link(&server, "cli");
    let pane = first_pane(&view(&cli, workspace));
    let applied = apply(
        &cli,
        json!([split(
            pane,
            PLACEHOLDER,
            terminal(PLACEHOLDER + 1, "attached")
        )]),
    );
    let surface = assigned(&applied, PLACEHOLDER + 1);
    let session = surface_session(&window, workspace, surface);
    wait_until_printed(&window, &session, "attached");
    let text = probe(&window, &session);
    assert_eq!(times_printed(&text, "attached"), 1, "{text}");
    cli.close();
    window.close();
}

#[test]
fn layout_apply_leaves_the_prompt_typed_after_the_command_without_submitting_it() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "cli");
    let workspace = create_workspace(&link, "prompt", None);
    let pane = first_pane(&view(&link, workspace));
    let prompt = printing("asked");
    let surface = json!({"id": PLACEHOLDER + 1, "definition": {
        "surface_type": "terminal", "command": printing("ran"), "prompt": prompt}});
    let applied = apply(&link, json!([split(pane, PLACEHOLDER, surface)]));
    let session = surface_session(&link, workspace, assigned(&applied, PLACEHOLDER + 1));
    let waiting = wait_for_screen(&link, &session, "the prompt", |text| {
        text.lines().any(|line| line.trim_end().ends_with(&prompt))
    });
    assert_eq!(times_printed(&waiting, "ran"), 1, "{waiting}");
    assert_eq!(times_printed(&waiting, "asked"), 0, "{waiting}");
    call(
        &link,
        "session.input",
        json!({"session": session, "data": "DQ=="}),
    );
    let text = wait_until_printed(&link, &session, "asked");
    assert_eq!(times_printed(&text, "asked"), 1, "{text}");
    assert_eq!(times_printed(&text, "ran"), 1, "{text}");
    link.close();
}

#[test]
fn placing_reopening_and_restarting_a_terminal_never_run_its_command_again() {
    let home = configured_home();
    let mut server = start_server(home.path());
    let (link, _events) = open_link(&server, "cli");
    let workspace = create_workspace(&link, "kept", None);
    let anchor = first_pane(&view(&link, workspace));
    let applied = apply(
        &link,
        json!([split(
            anchor,
            PLACEHOLDER,
            terminal(PLACEHOLDER + 1, "once")
        )]),
    );
    let pane = assigned(&applied, PLACEHOLDER);
    let surface = assigned(&applied, PLACEHOLDER + 1);
    let session = surface_session(&link, workspace, surface);
    wait_until_printed(&link, &session, "once");

    apply(
        &link,
        json!([{"op": "float_pane", "pane": pane, "bounds":
            {"x": 0.2, "y": 0.2, "width": 0.5, "height": 0.5}}]),
    );
    apply(
        &link,
        json!([{"op": "move_pane", "pane": pane, "target": anchor,
            "direction": "vertical", "edge": "after"}]),
    );
    apply(
        &link,
        json!([{"op": "close_pane", "pane": pane, "undoable_for_secs": 60}]),
    );
    apply(&link, json!([{"op": "undo_close"}]));
    assert_eq!(surface_session(&link, workspace, surface), session);
    after_the_next_launch(&link, workspace, anchor, PLACEHOLDER + 10, "moved");
    let text = screen(&link, &session);
    assert_eq!(times_printed(&text, "once"), 1, "{text}");
    link.close();
    server.stop();

    let server = start_server(home.path());
    let (window, _window_events) = open_link(&server, "app");
    let attached = call(&window, "layout.attach", json!({"client": "window"}));
    assert!(
        attached
            .to_string()
            .contains(&printing("once").replace('"', "\\\"")),
        "the definition keeps its command: {attached}"
    );
    let fresh = "0b7c1f2e-5a64-4c39-9d1e-2f8a6b3c7d10";
    apply(
        &window,
        json!([{"op": "unbind_session", "surface": surface}]),
    );
    call(
        &window,
        "layout.launch",
        json!({"surface_id": surface, "session": fresh}),
    );
    apply(
        &window,
        json!([{"op": "bind_session", "surface": surface, "session": fresh}]),
    );
    after_the_next_launch(&window, workspace, anchor, PLACEHOLDER + 20, "restarted");
    let text = probe(&window, fresh);
    assert!(!text.contains(&printing("once")), "{text}");
    window.close();
}

#[test]
fn layout_apply_types_nothing_into_a_running_session_a_definition_names() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "cli");
    let workspace = create_workspace(&link, "named", None);
    let anchor = first_pane(&view(&link, workspace));
    let created = call(
        &link,
        "session.create",
        json!({"shell": if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }, "cwd": std::env::temp_dir()}),
    );
    let session = created["session"].as_str().expect("a session").to_string();
    let applied = apply(
        &link,
        json!([split(
            anchor,
            PLACEHOLDER,
            json!({"id": PLACEHOLDER + 1, "definition": {
            "surface_type": "terminal", "session": session, "command": printing("planted")}})
        )]),
    );
    let surface = assigned(&applied, PLACEHOLDER + 1);
    assert_eq!(surface_session(&link, workspace, surface), session);
    after_the_next_launch(&link, workspace, anchor, PLACEHOLDER + 10, "later");
    let text = probe(&link, &session);
    assert!(!text.contains(&printing("planted")), "{text}");
    link.close();
}

#[test]
fn a_lua_action_runs_the_command_it_gives_to_layout_apply_once() {
    let home = configured_home();
    let source = r#"paneflow.action{ name = 'launch', title = 'Launch', args = { pane = 'number', first = 'number', command = 'string' }, run = function(ctx, args)
    local op = { op = 'split', target = math.tointeger(args.pane), direction = 'horizontal', edge = 'after', focus = false,
        pane = { id = math.tointeger(args.first), active = 0, surfaces = { { id = math.tointeger(args.first) + 1,
            definition = { surface_type = 'terminal', command = args.command } } } } }
    return assert(paneflow.layout.apply{ ops = { op } })
end }"#;
    std::fs::write(home.path().join("init.lua"), source).unwrap();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "cli");
    wait_for_init_lua(&link);
    let workspace = create_workspace(&link, "lua", None);
    let pane = first_pane(&view(&link, workspace));
    let ran = call(
        &link,
        "action.invoke",
        json!({"name": "launch", "args": {
            "pane": pane, "first": PLACEHOLDER, "command": printing("lua")}}),
    );
    let surface = assigned(&ran["result"], PLACEHOLDER + 1);
    let session = surface_session(&link, workspace, surface);
    wait_until_printed(&link, &session, "lua");
    let text = probe(&link, &session);
    assert_eq!(times_printed(&text, "lua"), 1, "{text}");
    link.close();
}
