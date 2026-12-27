use super::*;

fn run(link: &Link, shell: &str, args: &[&str], size: (u16, u16)) -> String {
    let created = call(
        link,
        "session.create",
        json!({"shell": shell, "args": args, "cols": size.0, "rows": size.1}),
    );
    created["session"].as_str().expect("a session").to_string()
}

fn run_fixture(link: &Link, args: &[&str]) -> String {
    run(link, &fixture(), args, (40, 12))
}

#[track_caller]
fn read_until(
    link: &Link,
    method: &str,
    params: &Value,
    mut wanted: impl FnMut(&Value) -> bool,
) -> Value {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let read = call(link, method, params.clone());
        if wanted(&read) {
            return read;
        }
        assert!(Instant::now() < deadline, "{method} last gave {read}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn text_until(link: &Link, session: &str, wanted: &str) -> String {
    let asked = json!({"session": session, "unwrap": true, "trim": true});
    read_until(link, "terminal.format", &asked, |read| {
        read["content"].as_str().unwrap().contains(wanted)
    })["content"]
        .as_str()
        .unwrap()
        .to_string()
}

fn counted_past(link: &Link, session: &str, number: u64) {
    let asked = json!({"session": session, "trim": true});
    read_until(link, "terminal.format", &asked, |read| {
        read["content"]
            .as_str()
            .unwrap()
            .lines()
            .filter(|line| line.len() == 8)
            .filter_map(|line| line.parse::<u64>().ok())
            .any(|counted| counted > number)
    });
}

fn send_line(link: &Link, session: &str, line: &str) {
    call(
        link,
        "surface.send_text",
        json!({"session": session, "text": line, "submit": true}),
    );
}

fn screen_of(vt: &str) -> (Vec<paneflow_terminal_ghostty::Cell>, String) {
    use paneflow_terminal_ghostty as ghostty;
    let size = ghostty::WindowSize::new(40, 12, 8, 16).expect("a size");
    let mut terminal =
        ghostty::DisplayTerminal::new(size, 1_000, ghostty::TerminalAppearance::default())
            .expect("a terminal");
    terminal.feed(vt.as_bytes()).expect("the output is read");
    let text = terminal
        .format(ghostty::FormatterOptions::plain_text())
        .expect("text");
    (terminal.snapshot().expect("a screen").cells.to_vec(), text)
}

#[test]
fn one_terminal_is_read_as_text_html_and_escapes_whole_and_by_area() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "cli");
    let picture = home.path().join("picture");
    let drawn = "\x1b[31mred <b>&\x1b[0m\r\n\
         \x1b]8;;https://paneflow.dev/a?b&c\x1b\\site\x1b]8;;\x1b\\ \
         \x1b]8;;javascript:alert(1)\x1b\\trap\x1b]8;;\x1b\\\r\n\
         日本 wide\r\n\
         0123456789012345678901234567890123456789wrapped\r\nend";
    std::fs::write(&picture, drawn).unwrap();
    let session = run_fixture(&link, &["show", &picture.display().to_string()]);
    let text = text_until(&link, &session, "end");
    assert_eq!(
        text.trim_end(),
        "red <b>&\nsite trap\n日本 wide\n0123456789012345678901234567890123456789wrapped\nend"
    );
    let format = |extra: Value| {
        let mut params = json!({"session": session, "trim": true, "unwrap": true});
        params
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        call(&link, "terminal.format", params)["content"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let html = format(json!({"format": "html"}));
    assert!(html.contains("red &lt;b&gt;&amp;"), "{html}");
    assert!(
        html.contains("href=\"https://paneflow.dev/a?b&amp;c\""),
        "{html}"
    );
    assert!(
        html.contains("&#26085;&#26412; wide") && html.contains("trap"),
        "{html}"
    );
    assert!(
        !html.contains("javascript") && !html.contains("<b>"),
        "{html}"
    );

    let first_rows = json!({"from": {"space": "screen", "x": 4, "y": 0},
        "to": {"space": "screen", "x": 3, "y": 1}});
    assert_eq!(format(json!({"area": first_rows})).trim_end(), "<b>&\nsite");
    let html = format(json!({"area": first_rows, "format": "html"}));
    assert!(
        html.contains("&lt;b&gt;&amp;") && !html.contains("red"),
        "{html}"
    );
    let vt = format(json!({"area": first_rows, "format": "vt"}));
    assert_eq!(screen_of(&vt).1.trim_end(), "<b>&\nsite");
    assert!(vt.contains("https://paneflow.dev/a?b&c"), "{vt:?}");

    let replayed = call(
        &link,
        "terminal.format",
        json!({"session": session, "replay": true}),
    );
    let replayed = replayed["content"].as_str().unwrap();
    let (cells, shown) = screen_of(replayed);
    assert_eq!(shown.trim_end(), text.trim_end());
    assert!(cells == screen_of(drawn).0, "{replayed:?}");
    let outside = refusal(
        &link,
        "terminal.format",
        json!({"session": session, "area": {"from": {"space": "active", "x": 40, "y": 0}}}),
    );
    assert_eq!(outside.code, "bad_request", "{outside}");
    let modes = call(&link, "terminal.modes", json!({"session": session}));
    assert_eq!(modes["screen"], "primary", "{modes}");
    let wraps = json!({"name": "wraparound", "number": 7, "set": true, "default": true});
    assert!(
        modes["modes"].as_array().unwrap().contains(&wraps),
        "{modes}"
    );
    link.close();
}

#[test]
fn a_long_output_is_read_in_parts_of_one_moment_while_the_program_prints() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "cli");
    let session = run_fixture(&link, &["count"]);
    counted_past(&link, &session, 9_999);
    let first = call(
        &link,
        "terminal.format",
        json!({"session": session, "max_bytes": 5000}),
    );
    assert_eq!(first["eof"], false, "{first}");
    let id = first["id"].as_u64().expect("an id");
    let total = first["total"].as_u64().unwrap() as usize;
    let mut whole = first["content"].as_str().unwrap().to_string();
    assert_eq!(whole.len() + whole.matches('\n').count(), 5000);
    loop {
        let part = call(
            &link,
            "terminal.blob_read",
            json!({"session": session, "id": id, "offset": whole.len()}),
        );
        whole.push_str(part["data"].as_str().unwrap());
        assert_eq!(part["total"], total, "{part}");
        if part["eof"] == true {
            break;
        }
    }
    assert_eq!(whole.len(), total);
    let numbers: Vec<u64> = whole
        .lines()
        .map(str::trim)
        .filter(|line| line.len() == 8)
        .map(|line| line.parse().expect("a number"))
        .collect();
    assert!(numbers.len() > 5_000, "{}", numbers.len());
    assert!(
        numbers.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "the parts come from several moments"
    );
    counted_past(&link, &session, numbers.last().unwrap() + 1_000);

    let asked = json!({"session": session, "id": id}).to_string();
    let pane = run(
        &link,
        &fixture(),
        &[
            "call",
            "host",
            &server.endpoint().display().to_string(),
            "control",
            "terminal.blob_read",
            &asked,
        ],
        (200, 12),
    );
    let refused = text_until(&link, &pane, "call done");
    assert!(refused.contains("no longer has this output"), "{refused}");
    call(
        &link,
        "terminal.blob_read",
        json!({"session": session, "id": id}),
    );
    let past = json!({"session": session, "id": id, "offset": total + 1});
    assert_eq!(
        refusal(&link, "terminal.blob_read", past).code,
        "bad_request"
    );
    link.close();
}

#[test]
fn the_input_mode_tells_that_a_password_is_being_typed() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "cli");
    let session = run_fixture(&link, &["ask-password"]);
    text_until(&link, &session, "Password:");
    let asked = json!({"session": session});
    assert_eq!(
        call(&link, "terminal.input_mode", asked.clone()),
        json!({"echo": false, "canonical": true, "signals": true})
    );
    send_line(&link, &session, "hunter2");
    let text = text_until(&link, &session, "unlocked");
    assert!(!text.contains("hunter2"), "{text}");
    assert_eq!(
        call(&link, "terminal.input_mode", asked),
        json!({"echo": true, "canonical": true, "signals": true})
    );
    link.close();
}

#[test]
fn a_process_is_given_with_its_parents_and_never_its_arguments() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "cli");
    let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    let session = run(&link, shell, &[], (120, 30));
    let asked = json!({"session": session});
    send_line(
        &link,
        &session,
        &format!("{} idle --token=hunter2", fixture()),
    );
    let read = read_until(&link, "terminal.process", &asked, |read| {
        read["foreground"]["name"]
            .as_str()
            .is_some_and(|name| name.starts_with("paneflow-session-fixture"))
    });
    assert!(!read.to_string().contains("hunter2"), "{read}");
    assert!(read.get("last_exit").is_none(), "{read}");
    let (child, foreground) = (&read["child"], &read["foreground"]);
    assert_ne!(child["pid"], foreground["pid"]);
    assert_eq!(read["ancestors"], json!([child]), "{read}");
    for process in [child, foreground] {
        assert!(Path::new(process["path"].as_str().unwrap()).is_file());
        assert!(!process["user"].as_str().unwrap().is_empty(), "{read}");
        assert!(process["cwd"].is_string(), "{read}");
        assert_eq!(process["user_id"].is_u64(), cfg!(unix), "{read}");
    }
    assert!(foreground["argv0"].is_string(), "{read}");
    assert!(foreground["invoked_path"].is_string(), "{read}");
    assert!(Path::new(read["home"].as_str().unwrap()).is_dir(), "{read}");

    let wrapped = run(&link, shell, &[], (120, 30));
    let quote = if cfg!(windows) { '"' } else { '\'' };
    let command = fixture().replace('\\', "/");
    send_line(
        &link,
        &wrapped,
        &format!("git -c {quote}alias.hold=!{command} idle --token=hunter2{quote} hold"),
    );
    let read = read_until(
        &link,
        "terminal.process",
        &json!({"session": wrapped}),
        |read| {
            read["foreground"]["name"]
                .as_str()
                .is_some_and(|name| name.starts_with("paneflow-session-fixture"))
        },
    );
    assert!(!read.to_string().contains("hunter2"), "{read}");
    let above = read["ancestors"].as_array().unwrap();
    assert!(
        above
            .iter()
            .any(|process| process["name"].as_str().unwrap().starts_with("git")),
        "{read}"
    );
    assert_eq!(above.last(), Some(&read["child"]), "{read}");

    let ended = run_fixture(&link, &["delayed-exit", "0", "7"]);
    let read = read_until(
        &link,
        "terminal.process",
        &json!({"session": ended}),
        |read| read.get("last_exit").is_some(),
    );
    assert_eq!(read["last_exit"], json!({"code": 7}), "{read}");
    assert!(read.get("child").is_none(), "{read}");
    link.close();
}

#[test]
fn a_program_started_by_a_wrapper_owns_what_it_reports() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "cli");
    let command = fixture().replace('\\', "/");
    let reports = "'2;wrapped' '7;file://localhost/tmp' '7501;state=working:app=fx'";
    let alias = format!("alias.hold=!{command} emit {reports}");
    let session = run(&link, "git", &["-c", &alias, "hold"], (120, 30));
    let asked = json!({"session": session});
    let records = read_until(&link, "session.program_records", &asked, |read| {
        read["records"][0]["app"] == "fx"
    });
    let process = call(&link, "terminal.process", asked.clone());
    let foreground = &process["foreground"];
    assert!(
        foreground["name"]
            .as_str()
            .unwrap()
            .starts_with("paneflow-session-fixture"),
        "{process}"
    );
    assert_eq!(records["records"][0]["owner"]["pid"], foreground["pid"]);
    for method in ["terminal.title", "terminal.cwd"] {
        let told = call(&link, method, asked.clone());
        assert_eq!(told["owner"]["pid"], foreground["pid"], "{method}: {told}");
    }
    read_until(&link, "session.inspect", &asked, |read| {
        read["facts"]["foreground"]["pid"] == foreground["pid"]
    });
    let kept = call(&link, "session.program_records", asked);
    assert_eq!(kept["records"][0]["state"], "working", "{kept}");
    link.close();
}

#[cfg(target_os = "linux")]
#[test]
fn a_program_never_owns_what_the_next_one_of_its_wrapper_reports() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "cli");
    let command = fixture();
    let short_lived = home.path().join("short-lived");
    std::fs::copy("/bin/bash", &short_lived).unwrap();
    let short_lived = short_lived.display();
    for pause in ["0.02", "0.03", "0.04", "0.05"] {
        let alias = format!(
            "alias.two=!{short_lived} -c \"printf '\\033]2;first\\007'; sleep {pause}\"; \
             {command} emit '2;second' '7501;state=idle:app=fx'"
        );
        let session = run(&link, "git", &["-c", &alias, "two"], (120, 30));
        let asked = json!({"session": session});
        let title = read_until(&link, "terminal.title", &asked, |read| {
            read["title"] == "second"
        });
        let records = read_until(&link, "session.program_records", &asked, |read| {
            read["records"][0]["app"] == "fx"
        });
        let foreground = &call(&link, "terminal.process", asked)["foreground"]["pid"];
        assert_eq!(title["owner"]["pid"], *foreground, "{title}");
        assert_eq!(
            records["records"][0]["owner"]["pid"], *foreground,
            "{records}"
        );
    }
    link.close();
}

#[cfg(target_os = "linux")]
#[test]
fn a_node_wrapper_that_rewrites_its_name_and_arguments_gives_the_command_it_runs() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "cli");
    let node = home.path().join("node");
    std::fs::copy("/bin/bash", &node).unwrap();
    for title in ["npm run agent", "npm exec fxagent"] {
        let script = format!(
            "printf '{title}' > /proc/$$/comm; {} emit '2;wrapped' '7501;state=idle:app=fx'; :",
            fixture()
        );
        let start = format!("exec -a '{title}' '{}' -c \"$1\"", node.display());
        let session = run(
            &link,
            "/bin/bash",
            &["-c", &start, "bash", &script],
            (120, 30),
        );
        let asked = json!({"session": session});
        let records = read_until(&link, "session.program_records", &asked, |read| {
            read["records"][0]["app"] == "fx"
        });
        let process = call(&link, "terminal.process", asked.clone());
        let foreground = &process["foreground"];
        assert_eq!(foreground["name"], "paneflow-session-fixture", "{process}");
        assert_eq!(records["records"][0]["owner"]["pid"], foreground["pid"]);
        let title = call(&link, "terminal.title", asked);
        assert_eq!(title["owner"]["pid"], foreground["pid"], "{title}");
    }
    link.close();
}

#[test]
fn the_title_folder_and_size_are_told_with_who_set_them() {
    let home = configured_home();
    let server = start_server(home.path());
    let (window, events) = open_link(&server, "app");
    let (other, _other_events) = open_link(&server, "app");
    let folder = home.path().canonicalize().unwrap();
    let address = folder
        .display()
        .to_string()
        .replace(r"\\?\", "/")
        .replace('\\', "/");
    let workspace = create_workspace(
        &window,
        "told",
        Some(format!(
            "{} emit \"2;hello\" \"7;file://localhost{address}\"",
            fixture()
        )),
    );
    let session = bound_session(&window, workspace);
    let asked = json!({"session": session});
    for link in [&window, &other] {
        call(link, "workspace.attach", json!({"workspace_id": workspace}));
    }
    let title = read_until(&window, "terminal.title", &asked, |read| {
        read["title"] == "hello"
    });
    let owner = &title["owner"];
    assert!(
        owner["name"]
            .as_str()
            .unwrap()
            .starts_with("paneflow-sessio"),
        "{title}"
    );
    let cwd = read_until(&window, "terminal.cwd", &asked, |read| {
        read["owner"] == *owner
    });
    assert_eq!(
        Path::new(cwd["cwd"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        folder
    );
    let told = |wanted: &str| {
        next_event(&events, |kind, event| {
            kind == "surface_event" && event["type"] == wanted && event["session"] == *session
        })
    };
    let cell = json!({"width": 9, "height": 18});
    call(
        &window,
        "surface.own",
        json!({"session": session, "mode": "take",
            "preferred_size": {"cols": 101, "rows": 31, "cell": cell}}),
    );
    let sized = told("terminal.size_changed");
    assert_eq!(
        sized["payload"],
        json!({"cols": 101, "rows": 31, "cell": cell,
            "owner": window.client_id(), "client_id": window.client_id()})
    );
    call(
        &other,
        "terminal.resize",
        json!({"session": session, "cols": 72, "rows": 21}),
    );
    let size = call(&window, "terminal.size", asked);
    assert_eq!(size["cols"], 101, "{size}");
    assert_eq!(size["cell"], cell, "{size}");
    assert_eq!(size["owner"], window.client_id(), "{size}");
    let desired: Vec<(String, u64)> = size["desired"]
        .as_array()
        .unwrap()
        .iter()
        .map(|desired| {
            assert!(desired["updated_at_ms"].is_u64(), "{size}");
            (
                desired["client_id"].as_str().unwrap().to_string(),
                desired["cols"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        desired,
        [(other.client_id(), 72), (window.client_id(), 101)]
    );
    let foreground = |wanted: &dyn Fn(&Value) -> bool| {
        next_event(&events, |kind, event| {
            kind == "surface_event"
                && event["type"] == "terminal.foreground_changed"
                && wanted(&event["payload"]["foreground"])
        })["payload"]
            .clone()
    };
    send_line(&window, &session, "exit");
    send_line(&window, &session, &format!("{} idle", fixture()));
    let program =
        foreground(&|process| process["name"] == owner["name"] && process["pid"] != owner["pid"]);
    let shell = call(&window, "terminal.process", json!({"session": session}))["child"].clone();
    let above = program["ancestors"].as_array().unwrap();
    assert_eq!(above.len(), 1, "{program}");
    assert_eq!(above[0]["pid"], shell["pid"], "{program}");
    assert!(above[0]["name"].is_string(), "{program}");
    call(
        &window,
        "surface.send_keystroke",
        json!({"session": session, "keystroke": "ctrl-c"}),
    );
    let back = foreground(&|process| process["pid"] == shell["pid"]);
    assert!(back.get("ancestors").is_none(), "{back}");
    let generation = |event: &Value| event["generation"].as_u64().unwrap();
    assert!(generation(&program) >= 1 && generation(&back) > generation(&program));
    window.close();
    other.close();
}
