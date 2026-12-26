use super::*;

const WRITE: &str = r#"
paneflow.action{ name = 'act', title = 'Act', args = { surface = 'integer?', text = 'string' }, run = function(ctx, args)
  local at, why = args.surface, {}
  local function kept(name, answer, message)
    why[name] = message
    return answer
  end
  local text = kept('text', paneflow.surface.send_text{ surface_id = at, text = args.text })
  local key = kept('key', paneflow.surface.send_keystroke{ surface_id = at, keystroke = 'z' })
  local submit = kept('submit', paneflow.surface.send_text{ surface_id = at, submit = true })
  return { sent = (text and key and submit) ~= nil, why = why, front = ctx.surface_id }
end }
paneflow.action{ name = 'look', title = 'Look', args = { surface = 'integer?', pattern = 'string' }, run = function(ctx, args)
  local at = args.surface
  local status = assert(paneflow.surface.status{ surface_id = at })
  local ran = assert(paneflow.exec.session(FOLDER, { surface_id = at }))
  return {
    text = assert(paneflow.surface.read{ surface_id = at }).text,
    found = #assert(paneflow.surface.search{ surface_id = at, pattern = args.pattern }).matches,
    ports = assert(paneflow.surface.ports{ surface_id = at }) ~= nil,
    announcements = assert(paneflow.surface.announcements{ surface_id = at }) ~= nil,
    surface = status.surface_id, session = status.session, folder = ran.output,
  }
end }
paneflow.action{ name = 'list', title = 'List', run = function()
  local rows = {}
  for _, row in ipairs(assert(paneflow.surface.list()).surfaces) do
    rows[#rows + 1] = { surface = row.surface_id, session = row.session, workspace = row.workspace_id }
  end
  return { rows = rows }
end }
paneflow.on('agent.projection', function(ctx, ev)
  if ev.kind == 'ai.notification' then
    assert(paneflow.surface.send_text{ surface_id = ctx.surface_id, text = 'heard-in-' .. ctx.surface_id, submit = true })
  end
end)
"#;

struct Lookalikes {
    link: Link,
    events: Receiver<LinkEvent>,
    workspace: u64,
    front: u64,
    front_session: String,
    other: u64,
    other_session: String,
    _server: Server,
    home: tempfile::TempDir,
}

impl Lookalikes {
    fn open() -> Self {
        let home = configured_home();
        let folder = if cfg!(windows) {
            "{ 'cmd.exe', '/d', '/c', 'cd' }"
        } else {
            "{ 'pwd' }"
        };
        std::fs::write(
            home.path().join("init.lua"),
            WRITE.replace("FOLDER", folder),
        )
        .unwrap();
        let elsewhere = home.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let server = start_server(home.path());
        let (link, events) = open_link(&server, "app");
        call(&link, "workspace.attach_all", json!({}));
        wait_for_init_lua(&link);
        let echo = format!("{} echo", fixture());
        let workspace = create_workspace(&link, "lookalikes", Some(echo.clone()));
        let front = first_surface(&view(&link, workspace));
        let front_session = bound_session(&link, workspace);
        let pane = first_pane(&view(&link, workspace));
        let mut opened = Vec::new();
        let (other, other_session) = loop {
            let definition =
                json!({"surface_type": "terminal", "command": echo, "cwd": &elsewhere});
            let turn = opened.len() as u64;
            assert!(turn < 32, "no terminal took the host number {front}");
            let (_, surface) = split_defined(&link, pane, PLACEHOLDER + 2 * turn, definition);
            opened.push((surface, surface_session(&link, workspace, surface)));
            let numbered = host_numbered(&link, front);
            if let Some(found) = opened
                .iter()
                .find(|(_, session)| Some(session) == numbered.as_ref())
            {
                break found.clone();
            }
        };
        let rig = Self {
            link,
            events,
            workspace,
            front,
            front_session,
            other,
            other_session,
            _server: server,
            home,
        };
        rig.shows(&rig.front_session, "fixture echo");
        rig.shows(&rig.other_session, "fixture echo");
        rig
    }

    fn text(&self, session: &str) -> String {
        let read = json!({"session": session, "from": 0});
        call(&self.link, "session.text", read)["text"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn shows(&self, session: &str, marker: &str) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let text = self.text(session);
            if text.contains(marker) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "missing {marker}: {text}\nin front: {}\nthe other: {}",
                self.text(&self.front_session),
                self.text(&self.other_session)
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn act(&self, front: u64, action: &str, args: Value) -> Value {
        let asked = json!({"workspace_id": self.workspace, "surface_id": front,
            "action": action, "args": args});
        call(&self.link, "client.action", asked)["result"].take()
    }

    fn look(&self, args: Value) -> Value {
        let asked = json!({"workspace_id": self.workspace, "surface_id": self.front,
            "action": "look", "args": args});
        let looking = std::thread::spawn({
            let link = self.link.clone();
            move || link.call("client.action", asked, PATIENCE)
        });
        let perform = next_event(&self.events, |kind, _| kind == "client.perform");
        assert_eq!(perform["action"], "surface_read", "{perform}");
        let text = format!("the window reads {}", perform["args"]["surface_id"]);
        let reply = json!({"request_id": perform["request_id"], "result": {"text": text}});
        call(&self.link, "client.reply", reply);
        let looked = looking.join().unwrap();
        looked.unwrap_or_else(|error| panic!("look failed: {error}"))["result"].take()
    }

    fn document(&self) -> (u64, String) {
        let notes = self.home.path().join("notes.md");
        std::fs::write(&notes, "# Notes\n").unwrap();
        let pane = first_pane(&view(&self.link, self.workspace));
        let definition = json!({"surface_type": "markdown", "path": notes});
        let (_, surface) = split_defined(&self.link, pane, PLACEHOLDER + 100, definition);
        let session = surface_session(&self.link, self.workspace, surface);
        self.shows(&session, "Notes");
        (surface, session)
    }
}

fn host_numbered(link: &Link, number: u64) -> Option<String> {
    call(link, "surface.list", json!({}))["surfaces"]
        .as_array()?
        .iter()
        .find(|row| row["surface_id"] == number)
        .and_then(|row| Some(row["session"].as_str()?.to_string()))
}

#[test]
fn a_lua_action_that_names_no_surface_writes_and_reads_in_the_terminal_in_front() {
    let rig = Lookalikes::open();
    let wrote = rig.act(rig.front, "act", json!({"text": "for-the-front"}));
    assert_eq!(wrote["front"], rig.front, "{wrote}");
    assert_eq!(wrote["sent"], true, "{wrote}");
    rig.shows(&rig.front_session, "for-the-frontz");
    assert!(!rig.text(&rig.other_session).contains("for-the-front"));

    let seen = rig.look(json!({"pattern": "for-the-front"}));
    assert_eq!(seen["session"], rig.front_session.as_str(), "{seen}");
    assert_eq!(seen["surface"], rig.front, "{seen}");
    assert_eq!(seen["text"], format!("the window reads {}", rig.front));
    assert_ne!(seen["found"], 0, "{seen}");
    assert_eq!(seen["ports"], true, "{seen}");
    assert_eq!(seen["announcements"], true, "{seen}");
    assert!(
        !seen["folder"].as_str().unwrap().contains("elsewhere"),
        "{seen}"
    );
    rig.link.close();
}

#[test]
fn a_lua_event_handler_writes_in_the_terminal_the_event_is_about() {
    let rig = Lookalikes::open();
    let event = json!({"session": rig.front_session, "runtime_generation": 1,
        "kind": "ai.notification", "tool": "claude",
        "hook_payload": {"hook_event_name": "Notification", "message": "done"}});
    let taken = call(&rig.link, "agent.event", event);
    assert_eq!(taken["accepted"], true, "{taken}");
    rig.shows(&rig.front_session, &format!("heard-in-{}", rig.front));
    assert!(!rig.text(&rig.other_session).contains("heard-in-"));
    rig.link.close();
}

#[test]
fn a_lua_write_to_a_pane_whose_session_left_names_both_and_reaches_no_other() {
    let rig = Lookalikes::open();
    let named = json!({"session": rig.front_session});
    call(&rig.link, "session.stop", named.clone());
    let deadline = Instant::now() + PATIENCE;
    while let Err(error) = rig.link.call("session.remove", named.clone(), PATIENCE) {
        assert!(Instant::now() < deadline, "{error}");
        std::thread::sleep(Duration::from_millis(50));
    }
    let refused = rig.act(rig.front, "act", json!({"text": "for-nobody"}));
    assert_eq!(refused["sent"], false, "{refused}");
    assert_eq!(
        refused["why"]["text"],
        format!(
            "surface.send_text: surface {} (session {}) has left this host",
            rig.front, rig.front_session
        ),
        "{refused}"
    );
    assert!(!rig.text(&rig.other_session).contains("for-nobody"));
    rig.link.close();
}

#[test]
fn a_surface_a_lua_action_names_is_the_one_the_layout_and_the_list_number() {
    let rig = Lookalikes::open();
    let outside = call(&rig.link, "session.create", json!({}))["session"].clone();
    let listed = rig.act(rig.front, "list", json!({}));
    let row = |session: &str| {
        let rows = listed["rows"].as_array().unwrap();
        rows.iter().find(|row| row["session"] == session).cloned()
    };
    for (surface, session) in [
        (rig.front, &rig.front_session),
        (rig.other, &rig.other_session),
    ] {
        let row = row(session).unwrap_or_else(|| panic!("no {session}: {listed}"));
        assert_eq!(row["surface"], surface, "{listed}");
        assert_eq!(row["workspace"], rig.workspace, "{listed}");
    }
    assert!(row(outside.as_str().unwrap()).is_none(), "{listed}");

    let named = json!({"surface": rig.other, "text": "for-the-other"});
    let wrote = rig.act(rig.front, "act", named);
    assert_eq!(wrote["sent"], true, "{wrote}");
    rig.shows(&rig.other_session, "for-the-otherz");
    assert!(!rig.text(&rig.front_session).contains("for-the-other"));
    let look = json!({"surface": rig.other, "pattern": "for-the-other"});
    let seen = rig.look(look);
    assert_eq!(seen["session"], rig.other_session.as_str(), "{seen}");
    assert_eq!(seen["surface"], rig.other, "{seen}");
    assert_eq!(seen["text"], format!("the window reads {}", rig.other));
    assert!(
        seen["folder"].as_str().unwrap().contains("elsewhere"),
        "{seen}"
    );

    let unknown = json!({"surface": 9_999, "text": "for-nobody"});
    let refused = rig.act(rig.front, "act", unknown);
    assert_eq!(refused["sent"], false, "{refused}");
    assert_eq!(
        refused["why"]["text"], "surface.send_text: surface 9999 not found, or it runs no terminal",
        "{refused}"
    );
    rig.link.close();
}

#[test]
fn a_lua_action_writes_nothing_to_a_document_in_front_or_named() {
    let rig = Lookalikes::open();
    let (document, session) = rig.document();
    let before = rig.text(&session);
    for (front, args) in [
        (document, json!({"text": "for-the-document"})),
        (
            rig.front,
            json!({"surface": document, "text": "for-the-document"}),
        ),
    ] {
        let refused = rig.act(front, "act", args);
        assert_eq!(refused["sent"], false, "{refused}");
        for write in ["text", "key", "submit"] {
            let why = refused["why"][write].as_str().unwrap_or_default();
            assert!(why.contains("shows a document"), "{write}: {refused}");
        }
    }
    for row in call(&rig.link, "session.list", json!({}))["sessions"]
        .as_array()
        .unwrap()
    {
        let text = rig.text(row["session"].as_str().unwrap());
        assert!(!text.contains("for-the-document"), "{text}");
    }
    assert_eq!(rig.text(&session), before);
    rig.link.close();
}

#[test]
fn a_client_script_writes_in_the_terminal_in_front_whatever_its_client_listed() {
    let rig = Lookalikes::open();
    let run = |body: String| {
        let source = format!("paneflow.bind('f5', function(ctx) {body} return true end)");
        let scripts = json!({"scripts": [{"name": "keys.lua", "source": source}]});
        call(&rig.link, "client.set_script", scripts);
        let press = json!({"workspace_id": rig.workspace, "surface_id": rig.front,
            "key": {"key": "f5", "mods": "", "consumed_mods": "", "text": "",
                "unshifted_codepoint": 0, "composing": false, "action": "press"}});
        assert_eq!(call(&rig.link, "client.key", press)["bound"], true);
    };
    assert_eq!(
        host_numbered(&rig.link, rig.front).as_deref(),
        Some(rig.other_session.as_str())
    );
    run("assert(paneflow.surface.send_text{ text = 'from-a-script', submit = true })".into());
    rig.shows(&rig.front_session, "from-a-script");
    assert!(!rig.text(&rig.other_session).contains("from-a-script"));

    run(format!(
        "assert(paneflow.surface.status{{}}.surface_id == ctx.surface_id)
         for _, row in ipairs(assert(paneflow.surface.list()).surfaces) do
           if row.surface_id == {} then
             assert(paneflow.surface.send_text{{ surface_id = row.surface_id, text = 'from-the-list', submit = true }})
           end
         end
         assert(paneflow.terminal.input{{ session = '{}', parts = {{ {{ text = 'by-session' }}, {{ key = 'enter' }} }} }})",
        rig.other, rig.other_session
    ));
    for marker in ["from-the-list", "by-session"] {
        rig.shows(&rig.other_session, marker);
        assert!(!rig.text(&rig.front_session).contains(marker));
    }

    let (document, session) = rig.document();
    let before = rig.text(&session);
    run(format!(
        "local sent, why = paneflow.surface.send_text{{ surface_id = {document}, text = 'lost' }}
         assert(not sent and why:find('shows a document', 1, true), tostring(why))
         sent, why = paneflow.terminal.input{{ surface_id = {document}, parts = {{ {{ text = 'lost' }} }} }}
         assert(not sent and why:find('shows a document', 1, true), tostring(why))"
    ));
    assert_eq!(rig.text(&session), before);
    rig.link.close();
}
