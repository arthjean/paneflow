use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

const CLEARED: StreamMessage = StreamMessage::Clear {
    rows_above_cursor: 0,
};

struct Lane(Box<Control>);

struct Window {
    lane: Lane,
    reader: Reader,
}

impl Harness {
    fn window(&self, session: &SessionId) -> Window {
        let mut lane = Lane::open(&self.endpoint);
        let reply = lane.call(
            "data.connect",
            json!({"session": session, "subprotocol": TERMINAL_SUBPROTOCOL}),
        );
        let ticket = Self::decode_ticket(&reply);
        let mut reader = Reader::new(
            DataStream::hello(&self.endpoint, TERMINAL_SUBPROTOCOL, ticket, PATIENCE)
                .expect("the server welcomes the ticket"),
        );
        reader.attach_replica();
        Window { lane, reader }
    }

    fn record(&mut self) -> (SessionId, SessionGeneration, PathBuf) {
        let log = self._home.path().join("typed.bin");
        let (session, generation) = self.create(&["record-input", &log.display().to_string()]);
        self.wait_text(&session, "recording");
        (session, generation, log)
    }
}

impl Lane {
    fn open(endpoint: &Path) -> Self {
        match Control::open(
            endpoint,
            &paneflow_wire::client::hello(paneflow_api::history::API_REVISION, 1, None),
            PATIENCE,
        )
        .expect("the control upgrade answers")
        {
            Opened::Welcome(control) => Self(control),
            _ => panic!("the control connection was not welcomed"),
        }
    }

    fn ask(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        let mut reply = self.0.call(method, params).expect("an answer");
        if reply["error"].is_null() {
            Ok(reply["payload"].take())
        } else {
            Err(reply["error"].take())
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        self.ask(method, params)
            .unwrap_or_else(|error| panic!("{method} failed: {error}"))
    }
}

impl Window {
    fn id(&self) -> String {
        self.lane.0.client_id().to_string()
    }

    fn sizes_and_colors(&self) -> Vec<StreamMessage> {
        self.reader
            .replica
            .as_ref()
            .expect("a replica")
            .messages()
            .iter()
            .filter(|message| {
                matches!(
                    message,
                    StreamMessage::Resize { .. } | StreamMessage::Theme(_)
                )
            })
            .cloned()
            .collect()
    }
}

fn recorded_until(log: &Path, wanted: &str) -> String {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let typed = String::from_utf8_lossy(&std::fs::read(log).unwrap_or_default()).into_owned();
        if typed.contains(wanted) {
            return typed;
        }
        assert!(
            Instant::now() < deadline,
            "{wanted:?} never reached the program: {typed:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn shown(terminal: &mut ghostty::DisplayTerminal) -> Vec<String> {
    let text = terminal
        .format(ghostty::FormatterOptions::plain_text())
        .expect("the text");
    text.trim_end()
        .lines()
        .map(|line| line.trim_end().to_string())
        .collect()
}

#[test]
fn a_grouped_send_is_never_cut_by_the_typing_of_other_clients() {
    const SENDERS: usize = 3;
    const GROUPS: usize = 40;
    let mut harness = harness();
    let (session, generation, log) = harness.record();
    let done = AtomicBool::new(false);
    let sent = std::thread::scope(|scope| {
        for typed in [b"~", b"^"] {
            let (endpoint, session, done) = (&harness.endpoint, &session, &done);
            scope.spawn(move || {
                let mut client = HostClient::connect(endpoint, &ClientHello::local("typist"))
                    .expect("a second client");
                while !done.load(Ordering::Acquire) {
                    if client.input(session, generation, typed).is_err() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
            });
        }
        for typed in ["~", "^"] {
            recorded_until(&log, typed);
        }
        let senders: Vec<_> = (0..SENDERS)
            .map(|sender| {
                let endpoint = &harness.endpoint;
                let session = &session;
                scope.spawn(move || {
                    let mut lane = Lane::open(endpoint);
                    (0..GROUPS)
                        .map(|group| {
                            let name = format!("{sender}.{group}");
                            let body = "word ".repeat(30);
                            let parts = json!([
                                {"text": format!("<{name}")}, {"key": "x"}, {"paste": body},
                                {"key": "tab"}, {"text": format!("{name}>")},
                            ]);
                            let whole = format!("<{name}x\x1b[200~{body}\x1b[201~\t{name}>");
                            let params = json!({"session": session, "parts": parts});
                            let deadline = Instant::now() + PATIENCE;
                            let answer = loop {
                                match lane.ask("terminal.input", params.clone()) {
                                    Ok(answer) => break answer,
                                    Err(refused) => {
                                        assert_eq!(refused["data"]["reason"], "busy", "{refused}");
                                        assert!(Instant::now() < deadline, "{refused}");
                                        std::thread::sleep(Duration::from_millis(1));
                                    }
                                }
                            };
                            assert_eq!(answer, json!({"bytes_written": whole.len()}));
                            whole
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let sent: Vec<String> = senders
            .into_iter()
            .flat_map(|sender| sender.join().expect("a sender"))
            .collect();
        done.store(true, Ordering::Release);
        sent
    });
    let deadline = Instant::now() + PATIENCE;
    while let Err(error) = harness.client.input(&session, generation, b"the end") {
        assert!(Instant::now() < deadline, "{error}");
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut typed = recorded_until(&log, "the end");
    for whole in &sent {
        assert_eq!(
            typed.matches(whole.as_str()).count(),
            1,
            "{whole:?} was cut"
        );
        typed = typed.replacen(whole.as_str(), "", 1);
    }
    assert!(typed.contains('~') && typed.contains('^'), "nobody typed");
    assert_eq!(typed.trim_matches(['~', '^']), "the end");
}

#[test]
fn one_wrong_part_writes_nothing_of_the_list() {
    let mut harness = harness();
    let (session, _, log) = harness.record();
    let mut window = harness.window(&session);
    for (last, told) in [
        (json!({}), "parts[2] has none of text, paste or key"),
        (
            json!({"text": "c", "key": "c"}),
            "parts[2] has more than one",
        ),
        (json!({"key": "hyper+c"}), "parts[2]: invalid keystroke"),
    ] {
        let parts = json!([{"text": "lost"}, {"paste": "lost"}, last]);
        let refused = window
            .lane
            .ask(
                "terminal.input",
                json!({"session": session, "parts": parts}),
            )
            .expect_err("a wrong part");
        assert_eq!(refused["code"], "bad_request", "{refused}");
        let message = refused["message"].as_str().unwrap();
        assert!(message.starts_with(told), "{message}");
    }
    let empty = json!({"session": session, "parts": []});
    let refused = window
        .lane
        .ask("terminal.input", empty)
        .expect_err("no part");
    assert_eq!(refused["code"], "bad_request", "{refused}");
    let nothing = json!({"session": session, "parts": [{"text": ""}, {"paste": ""}]});
    assert_eq!(
        window.lane.call("terminal.input", nothing),
        json!({"bytes_written": 0})
    );
    let kept = json!({"session": session, "parts": [{"text": "kept"}]});
    window.lane.call("terminal.input", kept);
    assert_eq!(recorded_until(&log, "kept"), "kept");
    let alone = json!({"session": session, "text": " \u{e9}!"});
    let sent = window.lane.call("surface.send_text", alone);
    assert_eq!(sent["length"], 4, "{sent}");
    assert_eq!(recorded_until(&log, "!"), "kept \u{e9}!");
}

#[test]
fn clearing_and_resetting_leave_every_window_with_the_same_screen() {
    let mut harness = harness();
    let picture = harness._home.path().join("picture");
    let lines: Vec<String> = (0..60).map(|line| format!("line {line}")).collect();
    std::fs::write(&picture, format!("{}\r\n\x1b[31mhere", lines.join("\r\n"))).unwrap();
    let (session, _) = harness.create(&["show", &picture.display().to_string()]);
    harness.wait_text(&session, "here");
    let mut first = harness.window(&session);
    let mut second = harness.window(&session);
    let mut late = harness.window(&session);
    late.reader.pump_until_text("here");

    for (method, message, left) in [
        ("session.clear_history", CLEARED, vec!["here"]),
        ("session.reset", StreamMessage::Reset, Vec::new()),
    ] {
        first.lane.call(method, json!({"session": session}));
        for window in [&mut first, &mut second, &mut late] {
            window.reader.pump_until_message(&message);
            matches_server(&mut harness, &session, &mut window.reader);
            let replica = window.reader.replica.as_mut().expect("a replica");
            assert_eq!(shown(replica.terminal()), left, "{method}");
        }
    }
}

#[test]
fn clearing_at_a_prompt_sends_nothing_to_the_program_and_keeps_its_line() {
    let mut harness = harness();
    let log = harness._home.path().join("typed.bin");
    let prompt = "old line\r\n\x1b]133;A\x1b\\$ half\x1b]133;B\x1b\\";
    let (session, _) = harness.create(&["record-input", &log.display().to_string(), prompt]);
    harness.wait_text(&session, "$ half");
    let mut first = harness.window(&session);
    let mut second = harness.window(&session);
    first
        .lane
        .call("session.clear_history", json!({"session": session}));
    let typed = json!({"session": session, "parts": [{"text": "typed"}]});
    first.lane.call("terminal.input", typed);
    assert_eq!(recorded_until(&log, "typed"), "typed");
    for window in [&mut first, &mut second] {
        window.reader.pump_until_message(&CLEARED);
        matches_server(&mut harness, &session, &mut window.reader);
        let replica = window.reader.replica.as_mut().expect("a replica");
        assert_eq!(shown(replica.terminal()), ["$ half"]);
    }
}

#[cfg(unix)]
#[test]
fn a_clear_keeps_a_prompt_of_two_lines_until_a_program_takes_the_terminal() {
    let mut harness = harness();
    let created = harness.client.create(&CreateSession {
        shell: Some("bash".into()),
        args: vec!["--norc".into(), "--noprofile".into(), "-i".into()],
        cwd: Some("/".into()),
        env: std::collections::BTreeMap::from([(
            "PS1".into(),
            r"\[\e]133;A\e\\\]place\nready>".into(),
        )])
        .into_iter()
        .collect(),
        cols: Some(60),
        rows: Some(20),
        cell: Some(CELL),
        ..CreateSession::default()
    });
    let session = created.expect("bash").manifest.session;
    harness.wait_text(&session, "ready>");
    let mut typist = harness.window(&session);
    let mut watcher = harness.window(&session);
    for (typed, wanted, rows_above_cursor, left) in [
        (
            json!([{"text": "echo old"}, {"key": "enter"}, {"text": "echo half"}]),
            "old\nplace\nready>echo half",
            1,
            vec!["place", "ready>echo half"],
        ),
        (
            json!([{"text": "done"}, {"key": "enter"}, {"text": "cat"}, {"key": "enter"}, {"text": "fed"}]),
            "halfdone\nplace\nready>cat\nfed",
            0,
            vec!["fed"],
        ),
    ] {
        let params = json!({"session": session, "parts": typed});
        typist.lane.call("terminal.input", params);
        harness.wait_text(&session, wanted);
        typist
            .lane
            .call("session.clear_history", json!({"session": session}));
        for window in [&mut typist, &mut watcher] {
            window
                .reader
                .pump_until_message(&StreamMessage::Clear { rows_above_cursor });
            matches_server(&mut harness, &session, &mut window.reader);
            let replica = window.reader.replica.as_mut().expect("a replica");
            assert_eq!(shown(replica.terminal()), left);
        }
    }
}

#[cfg(unix)]
#[test]
fn a_clear_changes_neither_what_bash_reads_nor_what_it_runs() {
    let mut harness = harness();
    let created = harness.client.create(&CreateSession {
        shell: Some("bash".into()),
        args: vec!["--norc".into(), "--noprofile".into(), "-i".into()],
        cwd: Some(std::env::temp_dir().display().to_string()),
        env: std::collections::BTreeMap::from([(
            "PS1".into(),
            r"\[\e]133;A\e\\\]ready>\[\e]133;B\e\\\]".into(),
        )])
        .into_iter()
        .collect(),
        cols: Some(100),
        rows: Some(20),
        cell: Some(CELL),
        ..CreateSession::default()
    });
    let session = created.expect("bash").manifest.session;
    harness.wait_text(&session, "ready>");
    let mut window = harness.window(&session);
    let mut type_text = |harness: &mut Harness, parts: Value, wanted: &str| {
        let params = json!({"session": session, "parts": parts});
        window.lane.call("terminal.input", params);
        harness.wait_text(&session, wanted);
    };
    let clear = |harness: &mut Harness| {
        harness
            .window(&session)
            .lane
            .call("session.clear_history", json!({"session": session}));
    };
    let enter = json!({"key": "enter"});
    type_text(
        &mut harness,
        json!([{"text": "echo go; read -r x; printf '<%q>' \"$x\""}, enter]),
        "\ngo",
    );
    type_text(&mut harness, json!([{"text": "yes"}]), "\nyes");
    clear(&mut harness);
    type_text(&mut harness, json!([enter]), "<yes>");
    type_text(
        &mut harness,
        json!([{"text": "set -o vi; echo set"}, enter]),
        "\nset",
    );
    type_text(&mut harness, json!([{"text": "echo half"}]), ">echo half");
    clear(&mut harness);
    type_text(&mut harness, json!([{"text": "done"}, enter]), "\nhalfdone");
}

#[test]
fn a_shell_writes_right_under_the_line_a_clear_kept() {
    if cfg!(windows) {
        a_shell_writes_right_under("cmd.exe", &["/d", "/k", "prompt ready$g"], "");
    } else {
        a_shell_writes_right_under("/bin/sh", &[], "ready>");
    }
}

#[test]
fn a_shell_that_marks_its_prompt_writes_right_under_the_line_a_clear_kept() {
    if cfg!(windows) {
        let prompt = r"prompt $e]133;A$e\$e]133;B$e\ready$g";
        a_shell_writes_right_under("cmd.exe", &["/d", "/k", prompt], "");
    } else {
        let prompt = "\x1b]133;A\x1b\\ready>\x1b]133;B\x1b\\";
        a_shell_writes_right_under("/bin/sh", &[], prompt);
    }
}

fn a_shell_writes_right_under(shell: &str, args: &[&str], prompt: &str) {
    let mut harness = harness();
    let session = harness
        .client
        .create(&CreateSession {
            shell: Some(shell.into()),
            args: args.iter().map(ToString::to_string).collect(),
            cwd: Some(std::env::temp_dir().display().to_string()),
            env: std::collections::BTreeMap::from([("PS1".into(), prompt.into())])
                .into_iter()
                .collect(),
            cols: Some(100),
            rows: Some(20),
            cell: Some(CELL),
            ..CreateSession::default()
        })
        .expect("a shell")
        .manifest
        .session;
    let mut window = harness.window(&session);
    window.reader.pump_until_text("ready>");
    for line in ["one", "two", "three"] {
        let parts = json!([{"text": format!("echo {line}")}, {"key": "enter"}]);
        window.lane.call(
            "terminal.input",
            json!({"session": session, "parts": parts}),
        );
        harness.wait_text(&session, &format!("\n{line}"));
    }
    let settled = |harness: &mut Harness| {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let text = harness.client.text(&session).expect("the text").text;
            if text.trim_end().ends_with("ready>") && !text.trim_end().ends_with("three") {
                return;
            }
            assert!(Instant::now() < deadline, "{text:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    settled(&mut harness);
    window
        .lane
        .call("session.clear_history", json!({"session": session}));
    let parts = json!([{"text": "echo four"}, {"key": "enter"}]);
    window.lane.call(
        "terminal.input",
        json!({"session": session, "parts": parts}),
    );
    harness.wait_text(&session, "\nfour");
    settled(&mut harness);
    let text = harness.client.text(&session).expect("the text").text;
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(lines, ["ready>echo four", "four", "ready>"], "{text:?}");
    assert!(text.starts_with("ready>echo four\nfour\n"), "{text:?}");
    matches_server(&mut harness, &session, &mut window.reader);
}

#[test]
fn a_client_that_does_not_own_the_terminal_changes_its_size_and_colors_once_it_does() {
    let mut harness = harness();
    let (session, _) = harness.create(&["idle"]);
    let mut owner = harness.window(&session);
    let mut other = harness.window(&session);
    let size = |cols: u16, rows: u16| json!({"session": session, "cols": cols, "rows": rows});
    let mut colored = tinted();
    colored.background = [0xaa, 0xbb, 0xcc];
    let resized = |cols: u16, rows: u16, owner: String| StreamMessage::Resize {
        cols,
        rows,
        cell: CELL,
        owner: Some(owner),
    };

    owner.lane.call(
        "surface.own",
        json!({"session": session, "preferred_size": {"cols": 90, "rows": 30, "cell": CELL}}),
    );
    owner.lane.call(
        "session.appearance",
        json!({"session": session, "appearance": tinted()}),
    );
    let own_size = resized(90, 30, owner.id());
    for window in [&mut owner, &mut other] {
        window.reader.pump_until_message(&own_size);
        window
            .reader
            .pump_until_message(&StreamMessage::Theme(tinted()));
    }
    let before = other.sizes_and_colors();

    let mut wanted = size(70, 20);
    wanted["cell"] = json!(CELL);
    other.lane.call("terminal.resize", wanted);
    other.lane.call(
        "session.appearance",
        json!({"session": session, "appearance": colored}),
    );
    let refused = other
        .lane
        .ask("session.resize", size(60, 10))
        .expect_err("another client owns it");
    assert_eq!(refused["code"], "refused", "{refused}");
    owner
        .lane
        .call("session.clear_history", json!({"session": session}));
    other.reader.pump_until_message(&CLEARED);
    assert_eq!(other.sizes_and_colors(), before);
    let known = other
        .lane
        .call("terminal.size", json!({"session": session}));
    assert_eq!([&known["cols"], &known["rows"]], [90, 30], "{known}");
    let kept = known["desired"].as_array().unwrap();
    let kept = kept
        .iter()
        .find(|size| size["client_id"] == other.id())
        .expect("the size the other client asked for");
    assert_eq!([&kept["cols"], &kept["rows"]], [70, 20], "{kept}");
    assert!(kept["updated_at_ms"].as_u64().unwrap() > 0, "{kept}");

    other.lane.call("surface.own", json!({"session": session}));
    let taken = resized(70, 20, other.id());
    for window in [&mut owner, &mut other] {
        window.reader.pump_until_message(&taken);
        window
            .reader
            .pump_until_message(&StreamMessage::Theme(colored.clone()));
    }
    let mut late = harness.window(&session);
    late.reader
        .pump_until_message(&StreamMessage::Theme(colored));
    assert_eq!(late.sizes_and_colors()[0], taken);
}

#[test]
fn a_program_that_does_not_read_its_input_is_told_as_busy() {
    let mut harness = harness();
    let (session, _) = harness.create(&["idle"]);
    let mut window = harness.window(&session);
    let parts = json!([{"text": "unread\n".repeat(100 * 1024)}]);
    let refused = (0..64)
        .find_map(|_| {
            let params = json!({"session": session, "parts": parts});
            window.lane.ask("terminal.input", params).err()
        })
        .expect("a full queue");
    assert_eq!(refused["code"], "conflict", "{refused}");
    assert_eq!(refused["data"]["reason"], "busy", "{refused}");
}
