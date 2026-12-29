use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use paneflow_api::history::{API_MIN_REVISION, API_REVISION};
use paneflow_terminal_ghostty::{DisplayTerminal, TerminalAppearance, UnderlineStyle, WindowSize};
use paneflow_wire::client::{Control, Opened, hello};
use paneflow_wire::link::{Link, LinkEvent, LinkHello};
use serde_json::{Value, json};

use crate::one_server::{
    PATIENCE, Server, host_identity, serve, serve_logging_to, server_executable, stop_server,
};

const LIST: &str = include_str!("../../paneflow-script/examples/surface_list.lua");

fn connect(home: &Path) -> Box<Control> {
    host_identity(home);
    let endpoint = paneflow_home::host_endpoint_path(home);
    let mut ask = hello(API_REVISION, API_MIN_REVISION, None);
    ask["client"]["name"] = json!("lua-surface-test");
    ask["client"]["kind"] = json!("app");
    let Opened::Welcome(client) = Control::open(&endpoint, &ask, PATIENCE).unwrap() else {
        panic!("no control client");
    };
    client
}

fn call(client: &mut Control, method: &str, body: Value) -> Value {
    let response = client.call(method, body).unwrap();
    assert!(response.get("error").is_none(), "{method}: {response}");
    response["payload"].clone()
}

fn until<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let limit = Instant::now() + PATIENCE;
    loop {
        if let Some(value) = found() {
            return value;
        }
        assert!(Instant::now() < limit, "never found {what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn list_plugin(client: &mut Control) -> Value {
    call(client, "server.status", json!({}))["plugins"]
        .as_array()
        .and_then(|plugins| plugins.iter().find(|row| row["name"] == "list"))
        .cloned()
        .unwrap_or(Value::Null)
}

fn shown(client: &mut Control, session: &str, wanted: &str) {
    until(wanted, || {
        let response = client
            .call("surface.read", json!({"session": session}))
            .unwrap();
        response["payload"]["text"]
            .as_str()
            .filter(|text| text.contains(wanted))
            .map(str::to_string)
    });
}

fn text(client: &mut Control, session: &str) -> String {
    call(client, "surface.read", json!({"session": session}))["text"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn press(client: &mut Control, session: &str, key: &str) {
    let sent = call(
        client,
        "surface.send_keystroke",
        json!({"session": session, "keystroke": key}),
    );
    assert_eq!(sent["sent"], true);
}

fn serve_with_a_log(home: &Path) -> Server {
    let log = std::fs::File::create(home.join("log.txt")).unwrap();
    serve_logging_to(home, &server_executable(), &[], log.into())
}

fn logged(home: &Path, wanted: &str) {
    until(wanted, || {
        std::fs::read_to_string(home.join("log.txt"))
            .ok()?
            .lines()
            .find(|line| line.contains(wanted))
            .map(str::to_owned)
    });
}

fn session(client: &mut Control, surface: u64) -> String {
    until("the Lua terminal session", || {
        call(client, "surface.describe", json!({"surface_id": surface}))["surface"]["session"]
            .as_str()
            .map(str::to_string)
    })
}

fn create(client: &mut Control, beside: u64, variant: &str) -> u64 {
    call(
        client,
        "surface.create",
        json!({"surface_id": beside, "variant": variant, "direction": "vertical"}),
    )["surface_id"]
        .as_u64()
        .unwrap()
}

fn workspace(client: &mut Control, home: &Path) -> (u64, u64) {
    call(
        client,
        "workspace.create",
        json!({"name": "list", "cwd": home}),
    );
    let view = call(client, "layout.view", json!({}));
    let workspace = view["view"]["state"]["workspaces"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    (
        workspace["id"].as_u64().unwrap(),
        workspace["tabs"][0]["root"]["surface"]["id"]
            .as_u64()
            .unwrap(),
    )
}

fn setup(contents: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    std::fs::write(
        home.path().join("paneflow.json"),
        json!({"default_shell": shell, "shell_integration": false}).to_string(),
    )
    .unwrap();
    let lua = home.path().join("lua");
    std::fs::create_dir(&lua).unwrap();
    let module = lua.join("list.lua");
    std::fs::write(&module, contents).unwrap();
    std::fs::write(
        home.path().join("init.lua"),
        "paneflow.plugin { name = 'list', module = 'list' }\n",
    )
    .unwrap();
    (home, module)
}

fn lua_helper(home: &Path, module: &Path) -> Child {
    let mut command = Command::new(server_executable());
    command
        .args(["__internal", paneflow_script::lua_plugin::COMMAND, "--root"])
        .arg(home)
        .arg("--file")
        .arg(module)
        .current_dir(home)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if cfg!(windows)
        && let Some(root) = std::env::var_os("SystemRoot")
    {
        command.env("SystemRoot", root);
    }
    command.spawn().unwrap()
}

fn lua_helper_frames(child: Child) -> Vec<Value> {
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn the_internal_lua_helper_negotiates_and_serves_calls_over_standard_streams() {
    let (home, module) = setup(
        r#"
        paneflow.surface_type {
            name = 'control_only',
            create = function(self) self.state.label = settings.label end,
            methods = { read = function(self, args) return self.state.label .. args.suffix end },
            draw = function() end,
        }
    "#,
    );
    let mut child = lua_helper(home.path(), &module);
    let mut input = child.stdin.take().unwrap();
    let frames = [
        json!({"type":"hello", "api_revision":4, "api_min_revision":3, "name":"control-fixture", "paneflow_version":"test", "state_dir":home.path(), "scratch_dir":home.path(), "settings":{"label":"control"}}),
        json!({"type":"block.create", "id":1, "timeout_ms":1000, "block_id":"one", "session_id":"test", "creator":"control_only", "flavor":"plain", "options":{}}),
        json!({"type":"block.call", "id":2, "timeout_ms":1000, "block_id":"one", "method":"read", "args":{"suffix":" through stdin"}}),
        json!({"type":"block.close", "id":3, "timeout_ms":1000, "block_id":"one"}),
        json!({"type":"shutdown", "grace_ms":1000}),
    ];
    let written = frames
        .iter()
        .try_for_each(|frame| writeln!(input, "{frame}"));
    drop(input);
    let responses = lua_helper_frames(child);
    written.unwrap();
    assert_eq!(responses[0]["type"], "welcome");
    assert_eq!(responses[0]["creators"][0]["name"], "control_only");
    let replies: Vec<_> = responses
        .iter()
        .filter(|frame| frame["type"] == "reply")
        .collect();
    assert_eq!(replies.len(), 3);
    for (index, reply) in replies.iter().enumerate() {
        assert_eq!(reply["id"], index + 1);
        assert!(reply.get("error").is_none(), "{reply}");
    }
    assert_eq!(replies[1]["result"], "control through stdin");
    assert_eq!(responses.last().unwrap()["type"], "stopping");
}

fn lua_paint(listener: &TcpListener, stream_id: u64, text: &str) -> BufReader<TcpStream> {
    let stream = until("the Lua drawing channel", || match listener.accept() {
        Ok((stream, _)) => Some(stream),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => None,
        Err(error) => panic!("the Lua drawing channel: {error}"),
    });
    stream.set_nonblocking(false).unwrap();
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    let mut stream = BufReader::new(stream);
    let mut opening = String::new();
    stream.read_line(&mut opening).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&opening).unwrap()["stream_id"],
        stream_id
    );
    loop {
        let (kind, content) = lua_packet(&mut stream);
        assert_eq!(kind, 1, "{}", String::from_utf8_lossy(&content));
        if String::from_utf8_lossy(&content).contains(text) {
            return stream;
        }
    }
}

fn lua_packet(stream: &mut impl Read) -> (u8, Vec<u8>) {
    let mut header = [0; 5];
    stream.read_exact(&mut header).unwrap();
    let count = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
    assert!(count <= 1024 * 1024);
    let mut bytes = vec![0; count];
    stream.read_exact(&mut bytes).unwrap();
    (header[0], bytes)
}

#[test]
fn lua_close_runs_once_before_acknowledgement_and_after_a_restore_on_shutdown() {
    let (home, module) = setup(
        r#"
        paneflow.surface_type {
            name = 'closing',
            create = function(self, start)
                self.state.label = self.state.label or 'saved value'
                self.cache.kind = start.restored and 'restored' or 'created'
            end,
            close = function(self)
                if self.options.busy then while true do end end
                self:emit('cleanup', { kind = self.cache.kind, label = self.state.label })
                self.state.label = 'too late to save'
                if self.cache.kind == 'created' then error('cleanup callback failed') end
            end,
            draw = function(self, frame)
                frame:print(1, 1, self.cache.kind .. ': ' .. self.state.label)
            end,
        }
    "#,
    );
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let saved = home.path().join("snapshot");
    std::fs::create_dir(&saved).unwrap();
    let mut helper = lua_helper(home.path(), &module);
    let mut input = helper.stdin.take().unwrap();
    let mut send = |frame: Value| writeln!(input, "{frame}").unwrap();
    let terminal_open = |id, stream_id| {
        json!({
            "type":"terminal.open", "id": id, "timeout_ms":5000, "block_id":"one",
            "stream_id":stream_id, "token":"drawing-fixture", "size":{"columns":40,"rows":8,"cell_width":10,"cell_height":20}
        })
    };
    send(
        json!({"type":"hello", "api_revision":4, "api_min_revision":3, "name":"cleanup-fixture", "paneflow_version":"test", "state_dir":home.path(), "scratch_dir":home.path(), "data_endpoint":listener.local_addr().unwrap()}),
    );
    send(
        json!({"type":"block.create", "id":1, "timeout_ms":5000, "block_id":"one", "session_id":"test", "creator":"closing", "flavor":"plain"}),
    );
    send(terminal_open(2, 1));
    let first = lua_paint(&listener, 1, "created: saved value");
    send(
        json!({"type":"block.snapshot", "id":3, "timeout_ms":5000, "block_id":"one", "dir":saved}),
    );
    send(
        json!({"type":"block.snapshot", "id":10, "timeout_ms":5000, "block_id":"one", "dir":saved.join("missing")}),
    );
    send(json!({"type":"block.close", "id":4, "timeout_ms":5000, "block_id":"one"}));
    send(json!({"type":"block.close", "id":7, "timeout_ms":5000, "block_id":"one"}));
    send(
        json!({"type":"block.create", "id":8, "timeout_ms":5000, "block_id":"busy", "session_id":"test", "creator":"closing", "flavor":"plain", "options":{"busy":true}}),
    );
    send(json!({"type":"block.close", "id":9, "timeout_ms":5000, "block_id":"busy"}));
    send(
        json!({"type":"block.restore", "id":5, "timeout_ms":5000, "block_id":"one", "session_id":"test", "creator":"closing", "flavor":"plain", "dir":saved}),
    );
    send(terminal_open(6, 2));
    let restored = lua_paint(&listener, 2, "restored: saved value");
    send(json!({"type":"shutdown", "grace_ms":5000}));
    drop(input);
    let responses = lua_helper_frames(helper);
    let reports: Vec<_> = responses
        .iter()
        .enumerate()
        .filter(|(_, frame)| {
            frame["type"] == "block.action" && frame["action"]["payload"]["name"] == "cleanup"
        })
        .map(|(index, frame)| (index, &frame["action"]["payload"]["payload"]))
        .collect();
    assert_eq!(reports.len(), 2, "{responses:?}");
    let (closed_at, closed) = responses
        .iter()
        .enumerate()
        .find(|(_, frame)| frame["type"] == "reply" && frame["id"] == 4)
        .unwrap();
    assert!(reports[0].0 < closed_at);
    assert!(
        closed["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cleanup callback failed")
    );
    let reply = |id| {
        responses
            .iter()
            .find(|frame| frame["type"] == "reply" && frame["id"] == id)
            .unwrap_or_else(|| panic!("missing reply {id}: {responses:?}"))
    };
    assert!(reply(3).get("error").is_none());
    assert_eq!(reply(10)["error"]["code"], "storage_error");
    assert!(reply(7).get("error").is_none());
    assert!(
        reply(9)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("deadline")
    );
    assert_eq!(
        reports[0].1,
        &json!({"kind":"created", "label":"saved value"})
    );
    assert_eq!(
        reports[1].1,
        &json!({"kind":"restored", "label":"saved value"})
    );
    for mut stream in [first, restored] {
        loop {
            let (kind, content) = lua_packet(&mut stream);
            if kind == 2 {
                let event: Value = serde_json::from_slice(&content).unwrap();
                assert_eq!(event["type"], "closed");
                assert_eq!(event["payload"]["code"], "ok");
                break;
            }
        }
    }
}

#[test]
fn keys_that_cross_the_close_of_a_lua_surface_cost_neither_its_end_nor_its_sibling() {
    let (home, module) = setup(
        r#"
        paneflow.surface_type {
            name = 'leaver',
            draw = function(self, frame) frame:print(1, 1, 'ready') end,
            key = function(self) self:close() end,
            methods = { read = function() return 'still here' end },
        }
    "#,
    );
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut helper = lua_helper(home.path(), &module);
    let mut input = helper.stdin.take().unwrap();
    let mut send = |frame: Value| writeln!(input, "{frame}").unwrap();
    send(
        json!({"type":"hello", "api_revision":4, "api_min_revision":3, "name":"crossing-fixture", "paneflow_version":"test", "state_dir":home.path(), "scratch_dir":home.path(), "data_endpoint":listener.local_addr().unwrap()}),
    );
    let mut open = |id: u64| {
        let block = format!("block-{id}");
        send(
            json!({"type":"block.create", "id":id * 10, "timeout_ms":5000, "block_id":block, "session_id":"test", "creator":"leaver", "flavor":"plain"}),
        );
        send(
            json!({"type":"terminal.open", "id":id * 10 + 1, "timeout_ms":5000, "block_id":block, "stream_id":id, "token":"drawing-fixture", "size":{"columns":40,"rows":8,"cell_width":10,"cell_height":20}}),
        );
        lua_paint(&listener, id, "ready")
    };
    let sibling = open(1);
    for id in 2..8 {
        let mut leaver = open(id);
        for _ in 0..40 {
            let _ = leaver.get_mut().write_all(&[1, 0, 0, 0, 1, b'x']);
            std::thread::sleep(Duration::from_millis(2));
        }
        let closed = loop {
            let (kind, content) = lua_packet(&mut leaver);
            if kind == 2 {
                break serde_json::from_slice::<Value>(&content).unwrap();
            }
        };
        assert_eq!(closed["type"], "closed");
        assert_eq!(closed["payload"]["code"], "ok");
    }
    send(
        json!({"type":"block.call", "id":100, "timeout_ms":5000, "block_id":"block-1", "method":"read", "args":{}}),
    );
    send(json!({"type":"shutdown", "grace_ms":5000}));
    drop(input);
    let responses = lua_helper_frames(helper);
    let answer = responses.iter().find(|frame| frame["id"] == 100).unwrap();
    assert_eq!(answer["result"], "still here", "{answer}");
    drop(sibling);
}

#[test]
fn a_lua_surface_draws_columns_hints_and_the_visible_text_range() {
    let (home, _) = setup(
        r#"
        local view = paneflow.tui.text_view { text = 'first\nsecond\nthird', line_numbers = true }
        local wrapped = paneflow.tui.text_view { text = 'abcde界wxyz\nnext', wrap = true }
        local items = {{'Ada', '7', 'one'}, {'Grace', '23', 'through'}, {'Linus', '4', 'end'}}
        local function row(item) return item end
        paneflow.surface_type {
            name = 'widgets',
            keys = { j = function() wrapped:key('down') end, c = function(self)
                items[2][1] = 'Grace2'
                self.cache.cache_test = 'redrawn'
            end, r = function(self)
                self.cache.list:move(1)
                self.cache.list:scroll(1)
                wrapped:scroll(1)
                self.cache.version = 2
            end },
            draw = function(self, frame)
                local list_frame, rest = frame:cut_top(4)
                local view_frame, rest = rest:cut_top(2)
                local hint_frame, rest = rest:cut_top(1)
                local list = list_frame:list {
                    items = items, selected = not self.cache.list and 2 or nil, last = self.cache.list,
                    columns = {{title = 'Name', width = 8}, {title = 'S', width = 'auto', min_width = 5, align = 'right'}, { title = 'Tag', max_width = 3 }},
                    selected_style = { fg = '#1389f0' },
                    row = row,
                    row_version = function() return self.cache.version or 1 end,
                }
                self.cache.list = list
                local left, remaining = view_frame:cut_left(12)
                local narrow, _ = remaining:cut_left(5)
                left:text_view(view)
                narrow:text_view(wrapped)
                local narrowed, _ = hint_frame:cut_left(8)
                local hints = narrowed:hints {{ key = 'x', label = 'Extra', priority = 0 }, { key = 'q', label = 'Close', priority = 1 }}
                rest:print(1, 1, ('list=%d,%d,%d hit=%d hints=%s text=%d-%d'):format(
                    list.top, list.height, list.selected, list:at(3), hints:at(1,7), view.first, view.last))
                rest:print(1, 2, ('n=%d numbers=%s wrap=%s text=%s'):format(view.line_count, tostring(view.line_numbers), tostring(wrapped.wrap), view.text:sub(1, 5)))
                rest:print(1, 3, self.cache.cache_test or '')
            end,
        }
    "#,
    );
    let server = serve(home.path(), &server_executable(), &[]);
    let mut client = connect(home.path());
    until("the widgets plugin", || {
        list_plugin(&mut client)["pid"].as_u64()
    });
    let (_, terminal) = workspace(&mut client, home.path());
    let surface = create(&mut client, terminal, "widgets.plain");
    let session_id = session(&mut client, surface);
    for wanted in [
        "Name         S Tag",
        "Grace       23 thr",
        "2 second",
        "abcde",
        "界wxy",
        "q",
        "Close",
        "list=1,3,2 hit=2 hints=q text=1-2",
        "n=3 numbers=true wrap=true text=first",
    ] {
        shown(&mut client, &session_id, wanted);
    }
    let html = call(
        &mut client,
        "terminal.format",
        json!({"session": session_id, "format": "html"}),
    );
    assert!(
        html["content"]
            .as_str()
            .unwrap()
            .contains("rgb(19, 137, 240)")
    );
    call(
        &mut client,
        "surface.send_keystroke",
        json!({"session": session_id, "keystroke": "c"}),
    );
    shown(&mut client, &session_id, "redrawn");
    shown(&mut client, &session_id, "Grace       23 thr");
    call(
        &mut client,
        "surface.send_keystroke",
        json!({"session": session_id, "keystroke": "r"}),
    );
    shown(&mut client, &session_id, "Grace2      23");
    shown(&mut client, &session_id, "2 second    z");
    shown(
        &mut client,
        &session_id,
        "list=2,3,3 hit=3 hints=q text=1-2",
    );
    call(
        &mut client,
        "surface.send_keystroke",
        json!({"session": session_id, "keystroke": "j"}),
    );
    shown(&mut client, &session_id, "2 second    next");
    drop(client);
    stop_server(server);
}

#[test]
fn a_lua_key_opens_a_prompt_and_copies_only_its_answer() {
    let (home, _) = setup(
        r#"
        paneflow.surface_type {
            name = 'prompt_example', title = 'Prompt example',
            options = { label = { type = 'string', required = true } },
            keys = {
                f = function(self)
                    local text = self:input { title = 'Filter names', text = self.options.label }
                    self.state.answer = text or 'Dismissed'
                    if text then self:copy(text) end
                end,
            },
            draw = function(self, frame) frame:print(1, 1, self.state.answer or 'Ready') end,
        }
    "#,
    );
    let server = serve(home.path(), &server_executable(), &[]);
    let mut client = connect(home.path());
    until("the prompt plugin", || {
        list_plugin(&mut client)["pid"].as_u64()
    });
    let catalog = call(&mut client, "surface_type.list", json!({}));
    let surface_type = catalog["types"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "prompt_example")
        .unwrap();
    assert_eq!(
        surface_type["variants"][0]["options_schema"]["properties"]["label"]["type"],
        "string"
    );
    let (_, terminal) = workspace(&mut client, home.path());
    let surface = call(
        &mut client,
        "surface.create",
        json!({
            "surface_id": terminal, "variant": "prompt_example.plain", "options": {"label": "Ada"}
        }),
    )["surface_id"]
        .as_u64()
        .unwrap();
    let session_id = session(&mut client, surface);
    shown(&mut client, &session_id, "Ready");
    let key = |client: &mut Control, keystroke| {
        call(
            client,
            "surface.send_keystroke",
            json!({"session": session_id, "keystroke": keystroke}),
        )
    };
    key(&mut client, "f");
    shown(&mut client, &session_id, "Filter names");
    shown(&mut client, &session_id, "Ada");
    key(&mut client, "escape");
    shown(&mut client, &session_id, "Dismissed");
    key(&mut client, "f");
    shown(&mut client, &session_id, "Filter names");
    call(
        &mut client,
        "surface.send_text",
        json!({"session": session_id, "text": "o", "submit": true}),
    );
    shown(&mut client, &session_id, "Adao");
    let copied = until("the copy made by the Lua terminal", || {
        let response = client
            .call("terminal.clipboard_read", json!({"session": session_id}))
            .unwrap();
        response["payload"]["data"].as_str().map(str::to_owned)
    });
    assert_eq!(copied, "Adao");
    drop(client);
    stop_server(server);
}

#[test]
fn a_lua_scope_receives_its_description_behind_ordinary_events() {
    let (home, module) = setup(
        r#"
        paneflow.surface_type {
            name = 'scoped',
            draw = function() end,
            close = function(self) self:emit('cleanup', { heard = self.cache.heard }) end,
            on = { focus = function(self) self.cache.heard = (self.cache.heard or 0) + 1 end },
            methods = { inspect = function()
                local result, reason = paneflow.call('surface.describe')
                return result or { reason = reason }
            end, queued = function() return 'queued' end },
        }
    "#,
    );
    let mut child = lua_helper(home.path(), &module);
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let frames = [
        json!({"type":"hello","api_revision":4,"api_min_revision":3,"name":"event-fixture","paneflow_version":"test","state_dir":home.path(),"scratch_dir":home.path()}),
        json!({"type":"block.create","id":1,"timeout_ms":5000,"block_id":"one","session_id":"fixture","creator":"scoped","flavor":"plain"}),
        json!({"type":"block.call","id":2,"timeout_ms":5000,"block_id":"one","method":"inspect","args":{},"caller":{"client_id":"fixture","principal":{"kind":"local"}}}),
    ];
    for frame in frames {
        writeln!(input, "{frame}").unwrap();
    }
    let mut line = String::new();
    let action = loop {
        line.clear();
        assert_ne!(output.read_line(&mut line).unwrap(), 0);
        let frame: Value = serde_json::from_str(&line).unwrap();
        assert!(frame.get("error").is_none(), "{frame}");
        if frame["type"] == "block.action" {
            break frame;
        }
    };
    assert_eq!(action["action"]["payload"]["method"], "surface.describe");
    let call_id = action["action"]["payload"]["id"].as_u64().unwrap();
    let event_credit = 256_u64;
    let request_credit = 32_u64;
    for seq in 1..=event_credit {
        let frame = json!({
            "type":"block.event", "block_id":"one", "seq":seq,
            "event":{"type":"focus","payload":{"focused":seq % 2 == 0}}
        });
        writeln!(input, "{frame}").unwrap();
    }
    for id in 3..=request_credit {
        let frame = json!({
            "type":"block.call","id":id,"timeout_ms":5000,"block_id":"one","method":"queued","args":{}
        });
        writeln!(input, "{frame}").unwrap();
    }
    let close_id = request_credit + 1;
    let frame = json!({"type":"block.close","id":close_id,"timeout_ms":5000,"block_id":"one"});
    writeln!(input, "{frame}").unwrap();
    let frame = json!({
        "type":"block.event", "block_id":"one", "seq":0,
        "event":{"type":"api_response","payload":{"id":call_id,"result":{"label":"Scoped fixture"}}}
    });
    writeln!(input, "{frame}").unwrap();
    let later_id = close_id + 1;
    let frame = json!({"type":"block.call","id":later_id,"timeout_ms":5000,"block_id":"one","method":"queued","args":{}});
    writeln!(input, "{frame}").unwrap();
    let frame = json!({
        "type":"block.event", "block_id":"one", "seq":event_credit + 1,
        "event":{"type":"focus","payload":{"focused":true}}
    });
    writeln!(input, "{frame}").unwrap();
    let frame = json!({"type":"shutdown","grace_ms":5000});
    writeln!(input, "{frame}").unwrap();
    drop(input);
    let frames: Vec<Value> = output
        .lines()
        .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
        .collect();
    assert!(child.wait().unwrap().success());
    let call = frames.iter().find(|frame| frame["id"] == 2).unwrap();
    assert_eq!(
        call["result"],
        json!({"label":"Scoped fixture"}),
        "{frames:?}"
    );
    let acknowledgements: Vec<_> = frames
        .iter()
        .filter(|frame| frame["type"] == "ack")
        .map(|frame| frame["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(acknowledgements, (1..=event_credit + 1).collect::<Vec<_>>());
    let calls: Vec<_> = frames
        .iter()
        .filter(|frame| frame["type"] == "reply")
        .collect();
    let ids: Vec<_> = calls
        .iter()
        .map(|frame| frame["id"].as_u64().unwrap())
        .collect();
    assert_eq!(ids, (2..=later_id).collect::<Vec<_>>());
    assert!(
        calls[1..request_credit as usize - 1]
            .iter()
            .all(|frame| frame["result"] == "queued")
    );
    let cleanup = frames
        .iter()
        .position(|frame| frame["action"]["payload"]["name"] == "cleanup")
        .unwrap();
    assert_eq!(
        frames[cleanup]["action"]["payload"]["payload"],
        json!({"heard": event_credit})
    );
    let queued = frames
        .iter()
        .position(|frame| frame["id"] == request_credit)
        .unwrap();
    let closed = frames
        .iter()
        .position(|frame| frame["id"] == close_id)
        .unwrap();
    assert!(queued < cleanup && cleanup < closed, "{frames:?}");
    assert!(
        calls.last().unwrap()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unknown block one")
    );
}

#[test]
fn a_lua_module_can_only_describe_its_own_surface_during_a_call() {
    let (home, _) = setup(
        r#"
        local function describe()
            return paneflow.call('surface.describe')
        end
        paneflow.surface_type {
            name = 'scoped',
            create = function(self)
                local value, reason
                if paneflow.call then value, reason = describe() end
                self.cache.creation = not value and reason or 'missing scope enforcement'
            end,
            draw = function(self, frame)
                frame:print(1, 1, self.cache.outside or 'waiting for focus')
            end,
            on = { focus = function(self)
                local value, reason = describe()
                self.cache.outside = value and 'unexpected access' or reason
            end },
            methods = { inspect = { args = { other = 'number' }, run = function(self, args, caller)
                local own = describe()
                local general, general_reason = paneflow.call('server.status')
                local other, other_reason = paneflow.call('surface.describe', { surface_id = args.other })
                return {
                    surface = own and own.surface,
                    caller = caller,
                    creation = self.cache.creation,
                    general_refused = not general and type(general_reason) == 'string',
                    other_refused = not other and type(other_reason) == 'string',
                }
            end } },
        }
    "#,
    );
    let server = serve(home.path(), &server_executable(), &[]);
    let mut creator = connect(home.path());
    let mut caller = connect(home.path());
    assert_ne!(creator.client_id(), caller.client_id());
    until("the scoped plugin", || {
        list_plugin(&mut creator)["pid"].as_u64()
    });
    let (workspace, terminal) = workspace(&mut creator, home.path());
    let surface = create(&mut creator, terminal, "scoped.plain");
    let session_id = session(&mut creator, surface);
    shown(&mut caller, &session_id, "waiting for focus");
    call(
        &mut creator,
        "workspace.attach",
        json!({"workspace_id": workspace}),
    );
    call(
        &mut creator,
        "surface.own",
        json!({"session":session_id, "mode":"take", "preferred_size":{"cols":60,"rows":12,"cell":{"width":10,"height":20}}}),
    );
    let expected = call(
        &mut caller,
        "surface.describe",
        json!({"surface_id": surface}),
    );
    let identity = call(&mut caller, "system.whoami", json!({}));
    let result = call(
        &mut caller,
        "surface.call",
        json!({"surface_id": surface, "method":"inspect", "args":{"other":terminal}}),
    );
    assert_eq!(result["caller"]["client_id"], caller.client_id());
    assert_eq!(result["caller"]["principal"]["kind"], identity["principal"]);
    assert_eq!(result["surface"], expected["surface"]);
    assert_eq!(result["general_refused"], true);
    assert_eq!(result["other_refused"], true);
    assert_eq!(
        result["creation"],
        "no authenticated surface call is active"
    );
    let event = call(
        &mut creator,
        "surface.event",
        json!({"workspace_id":workspace,"surface_id":surface,"event":{"type":"focus","payload":{"action":"in"}}}),
    );
    assert_eq!(event["sent"], true);
    shown(
        &mut caller,
        &session_id,
        "no authenticated surface call is active",
    );
    stop_server(server);
}

#[test]
fn a_lua_module_that_asks_for_the_surface_types_is_refused_and_keeps_working() {
    let (home, _) = setup(
        r#"
        local list = paneflow.surface_type.list
        local value, reason, code = paneflow.surface_type.list()
        local loading = { given = value ~= nil, reason = reason, code = code }
        paneflow.surface_type {
            name = 'curious',
            draw = function(self, frame) frame:print(1, 1, 'still drawn') end,
            methods = { types = function()
                local value, reason, code = list({})
                return { loading = loading, given = value ~= nil, reason = reason, code = code }
            end },
        }
    "#,
    );
    let server = serve(home.path(), &server_executable(), &[]);
    let mut client = connect(home.path());
    until("the curious plugin", || {
        let plugin = list_plugin(&mut client);
        assert!(plugin["last_error"].is_null(), "{plugin}");
        plugin["pid"].as_u64()
    });
    let (_, terminal) = workspace(&mut client, home.path());
    let surface = create(&mut client, terminal, "curious.plain");
    let session_id = session(&mut client, surface);
    shown(&mut client, &session_id, "still drawn");
    let answer = call(
        &mut client,
        "surface.call",
        json!({"surface_id": surface, "method": "types"}),
    );
    assert_eq!(
        answer,
        json!({
            "loading": {
                "given": false, "code": -32000,
                "reason": "no authenticated surface call is active",
            },
            "given": false, "code": -32601,
            "reason": "only surface.describe of this block is available during the call",
        })
    );
    client.close();
    stop_server(server);
}

#[test]
fn a_lua_surface_invokes_only_configured_actions_until_its_caller_or_view_closes() {
    let (home, _) = setup(
        r#"
        paneflow.surface_type {
            name = 'invoker',
            create = function(self)
                local _, reason = paneflow.invoke('describe_invocation', { label = 'create' })
                self.cache.creation = reason
            end,
            draw = function() end,
            methods = {
                invoke = function(self, args)
                    local result, reason = paneflow.invoke(args.name, args.values)
                    return { result = result, reason = reason, creation = self.cache.creation }
                end,
            }
        }
    "#,
    );
    std::fs::write(
        home.path().join("init.lua"),
        r#"
        paneflow.action {
            name = 'describe_invocation', title = 'Describe invocation', args = { label = 'string' },
            run = function(ctx, args)
                return { client = ctx.client_id, surface = ctx.surface_id, workspace = ctx.workspace_id,
                         origin = ctx.origin, label = args.label }
            end,
        }
        paneflow.action { name = 'outside_grant', title = 'Outside the grant', run = function() return 'not granted' end }
        paneflow.action {
            name = 'watch_invocation', title = 'Watch invocation', args = { witness = 'integer', trigger = 'integer' },
            run = function(ctx, args)
                local changed, reason = paneflow.surface.rename { surface_id = args.witness, name = 'active action' }
                assert(changed, reason)
                local event = paneflow.wait('surface.renamed', { surface_id = args.trigger })
                if event then
                    paneflow.surface.rename { surface_id = args.witness, name = 'late action' }
                end
                return 'completed'
            end,
        }
        paneflow.plugin {
            name = 'list', module = 'list', invoke_actions = { 'describe_invocation', 'watch_invocation' },
        }
    "#,
    )
    .unwrap();
    let server = serve(home.path(), &server_executable(), &[]);
    let mut owner = connect(home.path());
    let mut requester = connect(home.path());
    assert_ne!(owner.client_id(), requester.client_id());
    assert_eq!(
        call(&mut requester, "system.whoami", json!({}))["principal"],
        "window"
    );
    until("the configured action plugin", || {
        list_plugin(&mut owner)["pid"].as_u64()
    });
    let (workspace, terminal) = workspace(&mut owner, home.path());
    let surface = create(&mut owner, terminal, "invoker.plain");
    let witness = create(&mut owner, terminal, "invoker.plain");
    let trigger = create(&mut owner, terminal, "invoker.plain");
    let invoke = |client: &mut Control, name: &str, values: Value| {
        call(
            client,
            "surface.call",
            json!({"surface_id":surface,"method":"invoke","args":{"name":name,"values":values}}),
        )
    };
    let allowed = invoke(
        &mut requester,
        "describe_invocation",
        json!({"label":"first"}),
    );
    assert_eq!(
        allowed["result"],
        json!({"client":requester.client_id(),"surface":surface,"workspace":workspace,"origin":"script","label":"first"}),
        "{allowed}"
    );
    assert_eq!(
        allowed["creation"],
        "no authenticated surface call is active"
    );
    assert!(allowed.get("run_id").is_none());
    let refused = invoke(&mut requester, "outside_grant", json!({}));
    assert_eq!(
        refused["reason"],
        "this Lua plugin has not been granted that action"
    );
    let invalid = invoke(&mut requester, "describe_invocation", json!({"label":1}));
    assert!(
        invalid["result"].is_null() && invalid["reason"].is_string(),
        "{invalid}"
    );

    let watch = || {
        json!({"surface_id":surface,"method":"invoke","args":{
            "name":"watch_invocation","values":{"witness":witness,"trigger":trigger}
        }})
    };
    let title = |client: &mut Control| {
        call(client, "surface.describe", json!({"surface_id":witness}))["surface"]["label"].clone()
    };
    let change = |client: &mut Control, surface, name| {
        call(
            client,
            "surface.rename",
            json!({"surface_id":surface,"name":name}),
        );
    };
    let running = std::thread::spawn({
        let args = watch();
        move || call(&mut requester, "surface.call", args)
    });
    until("the action's first change", || {
        (title(&mut owner) == "active action").then_some(())
    });
    call(
        &mut owner,
        "surface.close",
        json!({"surface_id":surface,"undoable_for_secs":60}),
    );
    change(&mut owner, trigger, "after close");
    let revoked = running.join().unwrap();
    assert_eq!(revoked["reason"], "the surface action ended", "{revoked}");
    assert!(revoked["result"].is_null());
    assert_eq!(title(&mut owner), "active action");

    assert_eq!(
        call(&mut owner, "client.undo_close", json!({}))["surface_id"],
        surface
    );
    let restored = invoke(
        &mut owner,
        "describe_invocation",
        json!({"label":"restored"}),
    );
    assert_eq!(restored["result"]["client"], owner.client_id());
    assert_eq!(restored["result"]["label"], "restored");

    change(&mut owner, witness, "waiting for a window");
    let departed = std::sync::Arc::new(
        Link::open(
            &paneflow_home::host_endpoint_path(home.path()),
            LinkHello::new("app", "window leaving a scoped action", "1"),
            |_, _| {},
        )
        .unwrap(),
    );
    let departing_id = departed.client_id();
    assert_eq!(
        departed.call("system.whoami", json!({}), PATIENCE).unwrap()["principal"],
        "window"
    );
    let abandoned = std::thread::spawn({
        let link = departed.clone();
        let args = watch();
        move || link.call("surface.call", args, PATIENCE)
    });
    until("the departing window's action", || {
        (title(&mut owner) == "active action").then_some(())
    });
    departed.close();
    assert!(abandoned.join().unwrap().is_err());
    until("the window's departure", || {
        let listed = call(&mut owner, "client.list", json!({}));
        listed["clients"]
            .as_array()
            .unwrap()
            .iter()
            .all(|client| {
                client["client_id"] != departing_id || client["connection_state"] != "connected"
            })
            .then_some(())
    });
    change(&mut owner, trigger, "after departure");
    let later = invoke(
        &mut owner,
        "describe_invocation",
        json!({"label":"after departure"}),
    );
    assert_eq!(later["result"]["client"], owner.client_id());
    assert_eq!(title(&mut owner), "active action");
    stop_server(server);
}

#[test]
fn a_lua_surface_invokes_only_named_actions_of_its_own_creator() {
    let (home, _) = setup(
        r#"
        local function probe(self, args, caller)
            self.cache.hits = (self.cache.hits or 0) + 1
            local _, nested = paneflow.call('surface.describe')
            return { block = self.id, client = caller.client_id, message = args.message, nested = nested }
        end
        paneflow.surface_type {
            name = 'list',
            create = function(self)
                local _, reason = paneflow.invoke('list.inspect')
                self.cache.creation = reason
            end,
            draw = function() end,
            methods = {
                read = {
                    args = { message = 'string' },
                    actions = {
                        { name = 'inspect', title = 'Inspect', args = { message = 'fixed' } },
                        { name = 'invalid', title = 'Invalid', args = { message = 3 } },
                        { name = 'denied', title = 'Denied' },
                    },
                    run = probe,
                },
                count = {
                    actions = { { name = 'count', title = 'Count' } },
                    run = function(self) return { count = self.cache.hits or 0 } end,
                },
                invoke = function(self, args)
                    local action, reason = paneflow.invoke(args.name, args.values)
                    local described = paneflow.call('surface.describe')
                    return { action = action, reason = reason, hits = self.cache.hits or 0,
                             creation = self.cache.creation,
                             described = described and described.surface.surface_id }
                end,
            },
        }
        paneflow.surface_type {
            name = 'other',
            draw = function() end,
            methods = {
                read = {
                    args = { message = 'string' },
                    actions = { { name = 'inspect', title = 'Inspect', args = { message = 'other' } } },
                    run = probe,
                },
                hits = function(self) return { count = self.cache.hits or 0 } end,
            },
        }
    "#,
    );
    std::fs::write(
        home.path().join("init.lua"),
        r#"
        paneflow.plugin {
            name = 'list', module = 'list',
            invoke_creator_actions = { 'list.inspect', 'list.count', 'list.invalid', 'list.Inspect',
                                       'list.read', 'other.inspect' },
        }
    "#,
    )
    .unwrap();
    let server = serve(home.path(), &server_executable(), &[]);
    let mut owner = connect(home.path());
    let mut requester = connect(home.path());
    assert_ne!(owner.client_id(), requester.client_id());
    until("the creator action plugin", || {
        list_plugin(&mut owner)["pid"].as_u64()
    });
    let (_, terminal) = workspace(&mut owner, home.path());
    let surface = create(&mut owner, terminal, "list.plain");
    let other = create(&mut owner, terminal, "other.plain");
    let invoke = |client: &mut Control, name: &str, values: Value| {
        call(
            client,
            "surface.call",
            json!({"surface_id":surface,"method":"invoke","args":{"name":name,"values":values}}),
        )
    };
    let fixed = invoke(&mut requester, "list.inspect", json!(null));
    assert_eq!(
        fixed["action"],
        json!({"block":surface.to_string(),"client":requester.client_id(),"message":"fixed",
               "nested":"no authenticated surface call is active"})
    );
    assert_eq!(fixed["creation"], "no authenticated surface call is active");
    assert_eq!(fixed["described"], surface);
    assert_eq!(fixed["hits"], 1);
    let counted = invoke(&mut requester, "list.count", json!(null));
    assert_eq!(counted["action"]["count"], 1);
    assert_eq!(counted["hits"], 1);

    for (name, args, reason) in [
        (
            "list.inspect",
            json!({"message":"override"}),
            "fixed arguments",
        ),
        ("list.count", json!({"extra":true}), "fixed arguments"),
        ("list.invalid", json!(null), "message"),
        ("other.inspect", json!(null), "this block's creator"),
        ("list.Inspect", json!(null), "unknown action"),
        ("list.read", json!(null), "unknown action"),
        ("list.denied", json!(null), "not been granted"),
    ] {
        let refused = invoke(&mut requester, name, args);
        assert!(refused["action"].is_null(), "{refused}");
        assert!(
            refused["reason"].as_str().unwrap().contains(reason),
            "{refused}"
        );
        assert_eq!(refused["hits"], 1);
    }
    assert_eq!(
        call(
            &mut owner,
            "surface.call",
            json!({"surface_id":other,"method":"hits"})
        )["count"],
        0
    );
    call(
        &mut owner,
        "surface.close",
        json!({"surface_id":surface,"undoable_for_secs":60}),
    );
    let closed = requester
        .call(
            "surface.call",
            json!({"surface_id":surface,"method":"invoke","args":{"name":"list.inspect"}}),
        )
        .unwrap();
    assert!(closed["error"].is_object(), "{closed}");
    assert_eq!(
        call(&mut owner, "client.undo_close", json!({}))["surface_id"],
        surface
    );
    assert_eq!(invoke(&mut owner, "list.inspect", Value::Null)["hits"], 2);
    stop_server(server);
}

#[test]
fn lua_own_surface_projection_is_autonomous_coherent_and_revocable() {
    let (home, _) = setup(
        r#"
        if settings.fail then error('the replacement module cannot start') end
        local function announce(self, phase, view, denial)
            local _, scoped = paneflow.call('surface.describe')
            self:emit('projection_checked', {
                phase = phase, source = view and view.surface_id or 0,
                workspace = view and view.workspace_id or 0, tab = view and view.tab_id or 0,
                label = view and view.label or '', placement = view and view.placement or '',
                denial = denial or '', scoped = scoped or '',
            })
        end
        paneflow.surface_type {
            name = settings.creator,
            draw = function() end,
            create = function(self)
                local view, why = paneflow.own_surface()
                self.cache.creation = view and 'unexpected access' or why
            end,
            events = { projection_checked = { fields = {
                phase = 'string', source = 'integer', workspace = 'integer',
                tab = 'integer', label = 'string', placement = 'string',
                denial = 'string', scoped = 'string',
            } } },
            on = { ['surface.renamed'] = function(self)
                local view, denial = paneflow.own_surface()
                announce(self, 'renamed', view, denial)
            end },
            methods = {
                inspect = function(self, args)
                    local view, reason
                    if args.selector then
                        view, reason = paneflow.own_surface(args.selector)
                    else
                        view, reason = paneflow.own_surface()
                    end
                    return { view = view, reason = reason, creation = self.cache.creation }
                end,
                watch_close = function(self)
                    self.cache.close_watch = self:every(0.01, function(self)
                        local view, denial = paneflow.own_surface()
                        if denial then
                            self.cache.close_watch:stop()
                            announce(self, 'closed', view, denial)
                        end
                    end)
                    return { armed = true }
                end,
            },
        }
    "#,
    );
    let common = r#"
        paneflow.plugin {
            name = 'silent', module = 'list', settings = { creator = 'silent' },
            subscribe_events = { 'surface.renamed' },
        }
    "#;
    let write = |declaration: &str| {
        std::fs::write(
            home.path().join("init.lua"),
            format!("{common}\n{declaration}"),
        )
        .unwrap();
    };
    write(
        r#"
        paneflow.plugin {
            name = 'list', module = 'list', settings = { creator = 'projection' },
            subscribe_events = { 'surface.renamed' }, describe_own_surface = true,
        }
    "#,
    );
    let server = serve(home.path(), &server_executable(), &[]);
    let mut owner = connect(home.path());
    let (observer, events) = Link::open_with_channel(
        &paneflow_home::host_endpoint_path(home.path()),
        LinkHello::new("test", "observes Lua surface projections", "1"),
    )
    .unwrap();
    observer
        .follow("events.follow", json!({"types":["surface.emitted"]}))
        .unwrap();
    let pid = until("the Lua projection plugin", || {
        list_plugin(&mut owner)["pid"].as_u64()
    });
    until("the Lua plugin without projection consent", || {
        call(&mut owner, "server.status", json!({}))["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|plugin| plugin["name"] == "silent" && plugin["pid"].is_u64())
            .then_some(())
    });
    let (workspace, terminal) = workspace(&mut owner, home.path());
    let surface = create(&mut owner, terminal, "projection.plain");
    let silent = create(&mut owner, terminal, "silent.plain");
    let rename = |client: &mut Control, id, label| {
        call(
            client,
            "surface.rename",
            json!({"surface_id":id,"name":label}),
        );
    };
    let next = |id: u64, phase: &str| {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let frame = events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("the Lua callback announces a projection result");
            if let LinkEvent::Event { payload, .. } = frame
                && payload["surface_id"] == id
                && payload["data"]["name"] == "projection_checked"
                && payload["data"]["payload"]["phase"] == phase
            {
                return payload["data"]["payload"].clone();
            }
        }
    };
    let shown = call(
        &mut owner,
        "surface.describe",
        json!({"surface_id":surface}),
    );
    rename(&mut owner, surface, "first projection");
    let observed = next(surface, "renamed");
    assert_eq!(
        observed,
        json!({"phase":"renamed","source":surface,"workspace":workspace,"tab":shown["surface"]["tab_id"],
               "label":"first projection","placement":"tiled","denial":"","scoped":"no authenticated surface call is active"})
    );
    rename(&mut owner, silent, "without permission");
    let denied = next(silent, "renamed");
    assert_eq!(denied["source"], 0);
    assert_eq!(
        denied["denial"],
        "this Lua plugin has not been granted its surface projection"
    );

    let inspected = call(
        &mut owner,
        "surface.call",
        json!({"surface_id":surface,"method":"inspect"}),
    );
    assert_eq!(inspected["creation"], "the surface instance is not ready");
    assert_eq!(
        inspected["view"],
        json!({"surface_id":surface,"workspace_id":workspace,"placement":"tiled",
               "tab_id":shown["surface"]["tab_id"],"slot_id":shown["surface"]["slot_id"],
               "pane_id":shown["surface"]["pane_id"],"type":"projection","variant":"projection.plain",
               "label":"first projection"})
    );
    let targeted = call(
        &mut owner,
        "surface.call",
        json!({"surface_id":surface,"method":"inspect","args":{"selector":silent}}),
    );
    assert_eq!(targeted["reason"], "own_surface takes no arguments");
    assert!(targeted["view"].is_null());

    call(&mut owner, "surface.detach", json!({"surface_id":surface}));
    rename(&mut owner, surface, "detached projection");
    let detached = next(surface, "renamed");
    assert_eq!(detached["label"], "detached projection");
    assert_eq!(detached["workspace"], workspace);
    assert_eq!(detached["placement"], "detached");
    assert_eq!(detached["tab"], 0);
    call(
        &mut owner,
        "surface.place",
        json!({"surface_id":surface,"beside":terminal,"direction":"vertical"}),
    );

    assert_eq!(
        call(
            &mut owner,
            "surface.call",
            json!({"surface_id":surface,"method":"watch_close"})
        )["armed"],
        true
    );
    call(
        &mut owner,
        "surface.close",
        json!({"surface_id":surface,"undoable_for_secs":60}),
    );
    let closed = next(surface, "closed");
    assert_eq!(closed["source"], 0);
    assert_eq!(
        closed["denial"],
        "the surface is not currently in the layout"
    );
    assert_eq!(
        call(&mut owner, "client.undo_close", json!({}))["surface_id"],
        surface
    );
    rename(&mut owner, surface, "restored projection");
    assert_eq!(next(surface, "renamed")["label"], "restored projection");

    write(
        r#"
        paneflow.plugin {
            name = 'list', module = 'list', settings = { creator = 'projection', fail = true },
            subscribe_events = { 'surface.renamed' },
        }
    "#,
    );
    let replacement = call(&mut owner, "config.reload", json!({}));
    assert!(
        replacement["problems"].to_string().contains("plugin list"),
        "{replacement}"
    );
    assert_eq!(list_plugin(&mut owner)["pid"], pid);
    rename(&mut owner, surface, "after withdrawal");
    let revoked = next(surface, "renamed");
    assert_eq!(revoked["source"], 0);
    assert_eq!(
        revoked["denial"],
        "this Lua plugin has not been granted its surface projection"
    );
    observer.close();
    stop_server(server);
}

#[test]
fn lua_creator_method_grants_validate_arguments_and_can_be_withdrawn() {
    let (home, _) = setup(
        r#"
        if settings.fail then error('the replacement module cannot start') end
        local function report(self, args, caller)
            self.cache.hits = (self.cache.hits or 0) + 1
            local _, nested = paneflow.call('surface.describe')
            return { id = self.id, label = args.label, client = caller.client_id, nested = nested }
        end
        paneflow.surface_type {
            name = 'method_owner',
            draw = function() end,
            create = function(self)
                local _, denied = paneflow.invoke('method_owner.report', { label = 'create' })
                self.cache.creation = denied
            end,
            methods = {
                report = {
                    args = { label = 'string' },
                    actions = { { name = 'shadow', title = 'Shadow', args = { label = 'fixed' } } },
                    run = report,
                },
                shadow = function() return 'unexpected method' end,
                retained = function() return 'still granted' end,
                invoke = function(self, params)
                    local action, denial = paneflow.invoke(params.name, params.values)
                    return { action = action, denial = denial, hits = self.cache.hits or 0,
                             creation = self.cache.creation }
                end,
            },
        }
        paneflow.surface_type {
            name = 'neighbor_creator',
            draw = function() end,
            methods = {
                report = { args = { label = 'string' }, run = report },
                hits = function(self) return { count = self.cache.hits or 0 } end,
            },
        }
    "#,
    );
    let config = home.path().join("init.lua");
    std::fs::write(
        &config,
        r#"
        paneflow.plugin {
            name = 'list', module = 'list',
            invoke_creator_methods = { 'method_owner.report', 'method_owner.retained',
                                       'method_owner.shadow', 'neighbor_creator.report' },
        }
    "#,
    )
    .unwrap();
    let server = serve(home.path(), &server_executable(), &[]);
    let mut owner = connect(home.path());
    let mut requester = connect(home.path());
    let server_pid = until("the Lua creator method plugin", || {
        list_plugin(&mut owner)["pid"].as_u64()
    });
    let (_, terminal) = workspace(&mut owner, home.path());
    let surface = create(&mut owner, terminal, "method_owner.plain");
    let neighbor = create(&mut owner, terminal, "neighbor_creator.plain");
    let request = |name: &str, values: Value| json!({"surface_id":surface,"method":"invoke","args":{"name":name,"values":values}});
    let invoke = |client: &mut Control, name: &str, values: Value| {
        call(client, "surface.call", request(name, values))
    };
    let allowed = invoke(
        &mut requester,
        "method_owner.report",
        json!({"label":"input"}),
    );
    assert_eq!(
        allowed["action"],
        json!({"id":surface.to_string(),"label":"input","client":requester.client_id(),
               "nested":"no authenticated surface call is active"})
    );
    assert_eq!(
        allowed["creation"],
        "no authenticated surface call is active"
    );
    assert_eq!(allowed["hits"], 1);
    for (name, args, denial) in [
        ("method_owner.report", json!({"label":23}), "label"),
        ("method_owner.shadow", Value::Null, "named creator action"),
        (
            "neighbor_creator.report",
            json!({"label":"elsewhere"}),
            "this block's creator",
        ),
    ] {
        let refused = invoke(&mut requester, name, args);
        assert!(refused["action"].is_null(), "{refused}");
        assert!(
            refused["denial"].as_str().unwrap().contains(denial),
            "{refused}"
        );
        assert_eq!(refused["hits"], 1);
    }
    assert_eq!(
        call(
            &mut owner,
            "surface.call",
            json!({"surface_id":neighbor,"method":"hits"})
        )["count"],
        0
    );
    let command = Link::open(
        &paneflow_home::host_endpoint_path(home.path()),
        LinkHello::new("cli", "creator method consumer", "1"),
        |_, _| {},
    )
    .unwrap();
    let unprivileged = command
        .call(
            "surface.call",
            request("method_owner.report", json!({"label":"outside"})),
            PATIENCE,
        )
        .unwrap();
    assert_eq!(
        unprivileged["denial"],
        "only a window can authorize this surface action"
    );
    assert_eq!(unprivileged["hits"], 1);
    command.close();

    call(
        &mut owner,
        "surface.close",
        json!({"surface_id":surface,"undoable_for_secs":60}),
    );
    let closed = requester
        .call(
            "surface.call",
            request("method_owner.report", json!({"label":"closed"})),
        )
        .unwrap();
    assert!(closed["error"].is_object(), "{closed}");
    assert_eq!(
        call(&mut owner, "client.undo_close", json!({}))["surface_id"],
        surface
    );
    assert_eq!(
        invoke(
            &mut owner,
            "method_owner.report",
            json!({"label":"restored"})
        )["hits"],
        2
    );

    std::fs::write(
        config,
        r#"
        paneflow.plugin {
            name = 'list', module = 'list', settings = { fail = true },
            invoke_creator_methods = { 'method_owner.retained' },
        }
    "#,
    )
    .unwrap();
    let failed = call(&mut owner, "config.reload", json!({}));
    assert!(
        failed["problems"].to_string().contains("plugin list"),
        "{failed}"
    );
    assert_eq!(list_plugin(&mut owner)["pid"], server_pid);
    let revoked = invoke(
        &mut requester,
        "method_owner.report",
        json!({"label":"revoked"}),
    );
    assert_eq!(
        revoked["denial"],
        "this Lua plugin has not been granted that action"
    );
    assert_eq!(revoked["hits"], 2);
    let retained = invoke(&mut requester, "method_owner.retained", Value::Null);
    assert_eq!(retained["action"], "still granted");
    assert_eq!(retained["hits"], 2);
    stop_server(server);
}

#[test]
fn lua_rename_subscriptions_are_local_to_each_surface_and_follow_owner_consent() {
    let (home, _) = setup(
        r#"
        if settings.fail then error('the replacement module cannot start') end
        paneflow.surface_type {
            name = settings.creator,
            draw = function() end,
            events = { seen_rename = { fields = {
                block = 'string', source = 'integer', seq = 'integer', denied = 'string',
            } } },
            methods = { observed = function(self)
                return { count = self.cache.count or 0 }
            end },
            on = { ['surface.renamed'] = function(self, event)
                local _, denied = paneflow.call('surface.describe')
                self.cache.count = (self.cache.count or 0) + 1
                self:emit('seen_rename', {
                    block = self.id, source = event.surface_id, seq = event.seq, denied = denied or 'allowed',
                })
            end },
        }
    "#,
    );
    let head = r#"
        paneflow.plugin {
            name = 'silent', module = 'list', settings = { creator = 'silent' },
        }
        paneflow.plugin {
            name = 'witness', module = 'list', settings = { creator = 'witness' },
            subscribe_events = { 'surface.renamed' },
        }
    "#;
    let write = |declaration: &str| {
        std::fs::write(
            home.path().join("init.lua"),
            format!("{head}\n{declaration}"),
        )
        .unwrap();
    };
    write(
        r#"
        paneflow.plugin {
            name = 'list', module = 'list', settings = { creator = 'local_notice' },
            subscribe_events = { 'surface.renamed' },
        }
    "#,
    );
    let server = serve(home.path(), &server_executable(), &[]);
    let mut owner = connect(home.path());
    let (observer, events) = Link::open_with_channel(
        &paneflow_home::host_endpoint_path(home.path()),
        LinkHello::new("test", "observes Lua rename subscriptions", "1"),
    )
    .unwrap();
    observer
        .follow("events.follow", json!({"types":["surface.emitted"]}))
        .unwrap();
    let pid = until("the Lua subscription plugin", || {
        list_plugin(&mut owner)["pid"].as_u64()
    });
    until("the peer and the ungranted Lua plugin", || {
        let status = call(&mut owner, "server.status", json!({}));
        let ready = status["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|plugin| {
                plugin["pid"].is_u64()
                    && matches!(plugin["name"].as_str(), Some("silent" | "witness"))
            });
        (ready.count() == 2).then_some(())
    });
    let (_, terminal) = workspace(&mut owner, home.path());
    let own = create(&mut owner, terminal, "local_notice.plain");
    let other = create(&mut owner, terminal, "local_notice.plain");
    let silent = create(&mut owner, terminal, "silent.plain");
    let witness = create(&mut owner, terminal, "witness.plain");
    let rename = |client: &mut Control, surface, name| {
        assert_eq!(
            call(
                client,
                "surface.rename",
                json!({"surface_id":surface,"name":name})
            )["renamed"],
            true
        );
    };
    let next_notice = |expected: u64| -> u64 {
        let until = Instant::now() + PATIENCE;
        loop {
            let frame = events
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .expect("the Lua callback announces a rename");
            if let LinkEvent::Event { payload, .. } = frame
                && payload["data"]["name"] == "seen_rename"
            {
                assert_eq!(payload["surface_id"], expected, "{payload}");
                let event = &payload["data"]["payload"];
                assert_eq!(event["block"], expected.to_string(), "{event}");
                assert_eq!(event["source"], expected, "{event}");
                assert_eq!(event["denied"], "no authenticated surface call is active");
                return event["seq"].as_u64().unwrap();
            }
        }
    };
    let count = |client: &mut Control, surface| {
        call(
            client,
            "surface.call",
            json!({"surface_id":surface,"method":"observed"}),
        )["count"]
            .clone()
    };

    rename(&mut owner, silent, "without consent");
    rename(&mut owner, own, "first");
    let first = next_notice(own);
    rename(&mut owner, other, "peer");
    next_notice(other);
    assert_eq!(count(&mut owner, silent), 0);
    assert_eq!(count(&mut owner, own), 1);
    assert_eq!(count(&mut owner, other), 1);

    call(
        &mut owner,
        "surface.close",
        json!({"surface_id":own,"undoable_for_secs":60}),
    );
    let closed = owner
        .call(
            "surface.rename",
            json!({"surface_id":own,"name":"while closed"}),
        )
        .unwrap();
    assert!(closed["error"].is_object(), "{closed}");
    rename(&mut owner, other, "peer while closed");
    next_notice(other);
    assert_eq!(
        call(&mut owner, "client.undo_close", json!({}))["surface_id"],
        own
    );
    rename(&mut owner, own, "restored");
    assert!(next_notice(own) > first);
    assert_eq!(count(&mut owner, own), 2);

    write(
        r#"
        paneflow.plugin {
            name = 'list', module = 'list', settings = { creator = 'local_notice' },
            subscribe_events = { 'surface.*' },
        }
    "#,
    );
    let invalid = call(&mut owner, "config.reload", json!({}));
    assert!(
        invalid["problems"].to_string().contains("subscribe_events"),
        "{invalid}"
    );
    rename(&mut owner, own, "invalid config keeps consent");
    next_notice(own);
    assert_eq!(count(&mut owner, own), 3);

    write(
        r#"
        paneflow.plugin {
            name = 'list', module = 'list', settings = { creator = 'local_notice', fail = true },
        }
    "#,
    );
    let replacement = call(&mut owner, "config.reload", json!({}));
    assert!(
        replacement["problems"].to_string().contains("plugin list"),
        "{replacement}"
    );
    assert_eq!(list_plugin(&mut owner)["pid"], pid);
    rename(&mut owner, own, "owner withdrew consent");
    rename(&mut owner, witness, "active witness");
    next_notice(witness);
    assert_eq!(count(&mut owner, own), 3);
    assert_eq!(count(&mut owner, witness), 1);
    observer.close();
    stop_server(server);
}

#[test]
fn a_lua_event_wait_observes_only_its_live_surface() {
    let (home, _) = setup(
        r#"
        paneflow.surface_type {
            name = 'watching',
            create = function(self)
                local _, reason = paneflow.wait('surface.renamed', nil, 0.1)
                self.cache.creation = reason
            end,
            draw = function() end,
            events = { waiting = { fields = { purpose = 'string' } } },
            methods = {
                watch = function(self, args)
                    self:emit('waiting', { purpose = args.purpose })
                    local event, reason = paneflow.wait('surface.renamed', nil, 0.8)
                    return { event = event, reason = reason }
                end,
                refused = function(self, args)
                    local _, kind = paneflow.wait('workspace.created', nil, 0.1)
                    local _, target = paneflow.wait('surface.renamed', { surface_id = args.other }, 0.1)
                    local _, quiet = paneflow.wait('surface.renamed', nil, 0.05)
                    return { kind = kind, target = target, quiet = quiet, creation = self.cache.creation }
                end,
            }
        }
    "#,
    );
    let server = serve(home.path(), &server_executable(), &[]);
    let mut owner = connect(home.path());
    let (observer, events) = Link::open_with_channel(
        &paneflow_home::host_endpoint_path(home.path()),
        LinkHello::new("test", "surface wait events", "1"),
    )
    .expect("follow the fixture events");
    observer.follow("events.follow", json!({})).unwrap();
    until("the watching plugin", || {
        list_plugin(&mut owner)["pid"].as_u64()
    });
    let (_, terminal) = workspace(&mut owner, home.path());
    let surface = create(&mut owner, terminal, "watching.plain");
    let other = create(&mut owner, terminal, "watching.plain");
    let rename = |client: &mut Control, target, name| {
        assert_eq!(
            call(
                client,
                "surface.rename",
                json!({"surface_id":target,"name":name})
            )["renamed"],
            true
        );
    };
    let watch = |purpose: &'static str| {
        let home = home.path().to_path_buf();
        std::thread::spawn(move || {
            let mut caller = connect(&home);
            call(
                &mut caller,
                "surface.call",
                json!({"surface_id":surface,"method":"watch","args":{"purpose":purpose}}),
            )
        })
    };
    let wait_for_marker = |purpose: &str| {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let frame = events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            if let LinkEvent::Event { payload, .. } = frame
                && payload["type"] == "surface.emitted"
                && payload["surface_id"] == surface
                && payload["data"]["payload"]["purpose"] == purpose
            {
                break;
            }
        }
    };
    let watching = watch("rename");
    wait_for_marker("rename");
    let mut index = 0;
    until("the description of the renamed surface", || {
        if watching.is_finished() {
            return Some(());
        }
        index += 1;
        rename(&mut owner, other, format!("neighbor {index}"));
        rename(&mut owner, surface, format!("local {index}"));
        None
    });
    let observed = watching.join().unwrap();
    assert_eq!(observed["event"]["type"], "surface.renamed", "{observed}");
    assert_eq!(observed["event"]["surface_id"], surface);
    let refusal = call(
        &mut owner,
        "surface.call",
        json!({"surface_id":surface,"method":"refused","args":{"other":other}}),
    );
    assert_eq!(
        refusal,
        json!({
            "kind":"only surface.renamed of this block is available during the call",
            "target":"surface.renamed is filtered to the current block",
            "quiet":"timeout",
            "creation":"no authenticated surface call is active"
        })
    );
    let closing = watch("close");
    wait_for_marker("close");
    rename(&mut owner, other, String::from("still outside the scope"));
    call(
        &mut owner,
        "surface.close",
        json!({"surface_id":surface,"undoable_for_secs":60}),
    );
    let closed = closing.join().unwrap();
    assert!(closed["event"].is_null(), "{closed}");
    assert_eq!(
        closed["reason"], "the surface subscription ended",
        "{closed}"
    );
    let later = owner
        .call(
            "surface.call",
            json!({"surface_id":surface,"method":"watch","args":{}}),
        )
        .unwrap();
    assert!(later.get("error").is_some(), "{later}");
    let restored = call(&mut owner, "client.undo_close", json!({}));
    assert_eq!(restored["surface_id"], surface);
    let fresh = call(
        &mut owner,
        "surface.call",
        json!({"surface_id":surface,"method":"refused","args":{"other":other}}),
    );
    assert_eq!(fresh["quiet"], "timeout");
    stop_server(server);
}

#[test]
fn a_lua_surface_reports_callbacks_events_styles_and_catalogued_actions() {
    let (home, _) = setup(
        r#"
        paneflow.surface_type {
            name = 'contract', title = 'Contract', description = 'Surface metadata',
            create = function(self)
                local cancelled = self:after(0.01, function() self.cache.cancelled = true end)
                cancelled:stop()
                self:after(0.01, function() self.cache.timer = self.cache.cancelled and 'cancelled' or 'tick' end)
                self:set_title(settings.title)
                self.cache.field = paneflow.tui.field { text = 'é', limit = 3 }
            end,
            keys = { q = function(self) self:close() end, x = function(self, ev)
                local field = self.cache.field
                field:key('left')
                field:key(ev)
                field:key('end')
                field:insert('界extra')
            end },
            events = { reported = { fields = { message = 'string' } } },
            actions = { inspect = { title = 'Inspect', category = 'Lab', description = 'Read a label', keywords = 'probe', repeats = true, args = { message = 'probe' } } },
            methods = { inspect = {
                description = 'Read a label from the plugin', args = { message = 'string' }, actions = {'inspect'},
                run = function(self, args, caller)
                    self:emit('reported', { message = args.message })
                    return { id = self.id, caller = caller, callbacks = paneflow.profile.callbacks() }
                end,
            } },
            on = {
                resize = function(self, ev) self.cache.size = ev.width .. 'x' .. ev.height end,
                mouse = function(self, ev) self.cache.mouse = ev.kind .. ':' .. ev.button .. ':' .. ev.x .. ':' .. ev.mods .. ':' .. ev.dy end,
                focus = function(self, ev) self.cache.focus = tostring(ev.focused) end,
                paste = function(self, ev) self.cache.paste = ev.text end,
            },
            draw = function(self, frame)
                local header, contents = frame:cut_top(1)
                local left, right = header:cut_left(9)
                local suffix, middle = right:cut_right(7)
                middle:fill('~')
                left:print(1, 1, 'prefix-longer-than-its-frame')
                left:print(1, 1, 'p', { reverse = true })
                local base = paneflow.tui.style { fg = { dark = '#aabbcc', light = '#112233' }, bg = '#303030', bold = true, dim = true }
                local marks = paneflow.tui.style { italic = true, reverse = true, strikethrough = true, underline = 'single', link = 'https://example.test/lab' }
                suffix:print_right(1, 'link', marks:over(base))
                suffix:apply { reverse = false }
                contents:row(1, {'caption', contents.width .. 'x' .. contents.height})
                local _, field = contents:cut_top(1)
                local line, rest = field:cut_top(1)
                line:field(self.cache.field)
                rest:print(1, 1, self.cache.timer or '')
                rest:print(1, 2, self.cache.size or '')
                rest:print(1, 3, self.cache.mouse or '')
                rest:print(1, 4, 'focus=' .. (self.cache.focus or 'unknown'))
                rest:print(1, 5, self.cache.paste or '')
            end,
        }
    "#,
    );
    std::fs::write(home.path().join("init.lua"), "paneflow.plugin { name = 'list', module = 'list', settings = { title = 'Lua contract title' } }\n").unwrap();
    let server = serve(home.path(), &server_executable(), &[]);
    let mut client = connect(home.path());
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let (observer, events) = Link::open_with_channel(
        &endpoint,
        LinkHello::new("test", "lua contract events", "1"),
    )
    .unwrap();
    observer.follow("events.follow", json!({})).unwrap();
    until("the contract plugin", || {
        list_plugin(&mut client)["pid"].as_u64()
    });
    let (workspace, terminal) = workspace(&mut client, home.path());
    let surface = create(&mut client, terminal, "contract.plain");
    let session_id = session(&mut client, surface);
    shown(&mut client, &session_id, "prefix-lo");
    shown(&mut client, &session_id, "tick");
    call(
        &mut client,
        "workspace.attach",
        json!({"workspace_id": workspace}),
    );
    call(
        &mut client,
        "surface.own",
        json!({"session": session_id, "mode": "take", "preferred_size": {"cols": 47, "rows": 13, "cell": {"width": 10, "height": 20}}}),
    );
    shown(&mut client, &session_id, "47x13");
    shown(&mut client, &session_id, "caption 47x12");
    shown(&mut client, &session_id, "~~~");
    let set_theme = |client: &mut Control, dark| {
        call(
            client,
            "session.appearance",
            json!({"session": session_id, "appearance": {"foreground": [220,220,220], "background": [0,0,0], "cursor": [200,200,200], "palette": vec![[0,0,0]; 256], "dark": dark}}),
        )
    };
    for (dark, rgb) in [(true, "rgb(170, 187, 204)"), (false, "rgb(17, 34, 51)")] {
        set_theme(&mut client, dark);
        let output = until("the themed cell", || {
            let html = call(
                &mut client,
                "terminal.format",
                json!({"session": session_id, "format": "html"}),
            );
            html["content"]
                .as_str()
                .filter(|s| s.to_lowercase().contains(rgb))
                .map(str::to_string)
        });
        assert!(output.contains("https://example.test/lab"), "{output}");
        assert!(output.contains("rgb(48, 48, 48)"), "{output}");
        assert!(output.contains("font-weight: bold;"), "{output}");
    }
    let vt = call(
        &mut client,
        "terminal.format",
        json!({"session": session_id, "format": "vt"}),
    );
    let size = WindowSize::new(47, 13, 10, 20).unwrap();
    let mut rendered = DisplayTerminal::new(size, 0, TerminalAppearance::default()).unwrap();
    rendered
        .feed(vt["content"].as_str().unwrap().as_bytes())
        .unwrap();
    let cells = rendered.snapshot().unwrap().cells;
    let link = cells
        .iter()
        .find(|cell| cell.character == 'l' && cell.hyperlink)
        .unwrap();
    assert!(
        link.flags.bold() && link.flags.dim() && link.flags.italic() && link.flags.strikethrough(),
        "{link:?}"
    );
    assert_eq!(link.flags.underline(), UnderlineStyle::Single);
    assert!(!link.flags.inverse());
    assert!(
        cells
            .iter()
            .any(|cell| cell.character == 'p' && cell.flags.inverse())
    );
    call(
        &mut client,
        "surface.send_keystroke",
        json!({"session": session_id, "keystroke": "x"}),
    );
    shown(&mut client, &session_id, "xé界");
    for (event, wanted) in [
        (
            json!({"type":"focus", "payload":{"action":"in"}}),
            "focus=true",
        ),
        (
            json!({"type":"paste", "payload":{"text":"pasted été", "require_bracketed":true}}),
            "pasted été",
        ),
        (
            json!({"type":"mouse", "payload":{"action":"press", "button":"left", "x_px":15,"y_px":35,"mods":"alt"}}),
            "press:left:2:alt:0",
        ),
        (
            json!({"type":"mouse", "payload":{"action":"press", "button":"eight", "x_px":15,"y_px":35,"mods":""}}),
            "press:eight:2::0",
        ),
        (
            json!({"type":"wheel", "payload":{"delta_x":0,"delta_y":1,"unit":"lines","x_px":15,"y_px":35,"mods":""}}),
            "wheel:left:2::-1",
        ),
    ] {
        let outcome = call(
            &mut client,
            "surface.event",
            json!({"workspace_id": workspace, "surface_id": surface, "event": event}),
        );
        assert_eq!(outcome["sent"], true);
        shown(&mut client, &session_id, wanted);
    }
    let catalog = call(&mut client, "surface_type.list", json!({}));
    let shape = catalog["types"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "contract")
        .unwrap();
    assert_eq!(shape["title"], "Contract");
    assert_eq!(shape["description"], "Surface metadata");
    let method = &shape["api"]["methods"]["inspect"];
    assert_eq!(method["description"], "Read a label from the plugin");
    assert_eq!(
        method["input_schema"]["properties"]["message"]["type"],
        "string"
    );
    assert_eq!(
        method["actions"][0],
        json!({"name":"inspect", "title":"Inspect", "category":"Lab", "description":"Read a label", "keywords":"probe", "repeats":true, "args":{"message":"probe"}})
    );
    assert_eq!(
        shape["api"]["events"]["reported"]["properties"]["message"]["type"],
        "string"
    );
    let response = call(
        &mut client,
        "surface.call",
        json!({"surface_id":surface,"method":"inspect","args":{"message":"sample"}}),
    );
    let actual = call(&mut client, "system.whoami", json!({}));
    assert_eq!(response["id"], surface.to_string());
    assert_eq!(response["caller"]["principal"]["kind"], actual["principal"]);
    assert_eq!(response["caller"]["client_id"], client.client_id());
    assert!(
        response["callbacks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["callback"] == "block_type:draw" && row["calls"].as_u64().unwrap() > 0)
    );
    let deadline = Instant::now() + PATIENCE;
    let mut title = false;
    let mut emitted = false;
    while !(title && emitted) {
        let event = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        let LinkEvent::Event { payload, .. } = event else {
            continue;
        };
        match payload["type"].as_str() {
            Some("terminal.title_changed") if payload["data"]["title"] == "Lua contract title" => {
                title = true
            }
            Some("surface.emitted") => {
                assert_eq!(payload["data"]["payload"]["message"], "sample");
                emitted = true;
            }
            _ => {}
        }
    }
    call(
        &mut client,
        "surface.send_keystroke",
        json!({"session": session_id, "keystroke": "q"}),
    );
    until("the Lua surface to close itself", || {
        let current = call(
            &mut client,
            "workspace.list_surfaces",
            json!({"workspace_id": workspace}),
        );
        current["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .all(|known| known["surface_id"] != surface)
            .then_some(())
    });
    drop(client);
    observer.close();
    stop_server(server);
}

#[test]
fn a_lua_surface_draws_takes_input_reloads_and_retains_its_state() {
    let (home, module) = setup(LIST);
    let server = serve(home.path(), &server_executable(), &[]);
    let mut client = connect(home.path());
    let old = until("the Lua plugin", || {
        list_plugin(&mut client)["pid"].as_u64()
    });
    let (workspace, terminal) = workspace(&mut client, home.path());
    let surface = create(&mut client, terminal, "example_list.plain");
    let session_id = session(&mut client, surface);
    shown(&mut client, &session_id, "> Ada");
    shown(&mut client, &session_id, "Tick 1");
    let key = call(
        &mut client,
        "surface.send_keystroke",
        json!({"session": session_id, "keystroke": "down"}),
    );
    assert_eq!(key["sent"], true);
    shown(&mut client, &session_id, "> Grace");
    call(
        &mut client,
        "workspace.attach",
        json!({"workspace_id": workspace}),
    );
    call(
        &mut client,
        "surface.own",
        json!({
            "session": session_id, "mode": "take",
            "preferred_size": {"cols": 47, "rows": 13, "cell": {"width": 10, "height": 20}}
        }),
    );
    call(
        &mut client,
        "session.appearance",
        json!({
            "session": session_id,
            "appearance": {"foreground": [10, 10, 10], "background": [250, 250, 250],
                "cursor": [5, 6, 7], "palette": vec![[0, 0, 0]; 256], "dark": false}
        }),
    );
    shown(&mut client, &session_id, "light");
    let generation = call(
        &mut client,
        "session.inspect",
        json!({"session": session_id}),
    )["generation"]
        .clone();
    for row in [0, 12, 3] {
        let pressed = call(
            &mut client,
            "surface.event",
            json!({
                "workspace_id": workspace, "surface_id": surface,
                "attachment": {"session": session_id, "generation": generation},
                "event": {"type": "mouse", "payload": {
                    "action": "press", "button": "left", "x_px": 15, "y_px": row * 20 + 10,
                    "mods": ""
                }}
            }),
        );
        assert_eq!(pressed["sent"], true, "row {row}");
    }
    shown(&mut client, &session_id, "> Linus");
    assert!(!text(&mut client, &session_id).contains("failed"));

    std::fs::write(&module, "paneflow.surface_type {").unwrap();
    until("the rejected update", || {
        list_plugin(&mut client)["last_error"]
            .is_object()
            .then_some(())
    });
    assert_eq!(list_plugin(&mut client)["pid"], old);
    shown(&mut client, &session_id, "> Linus");
    let fresh = create(&mut client, terminal, "example_list.plain");
    let fresh_session = session(&mut client, fresh);
    shown(&mut client, &fresh_session, "> Ada");

    std::fs::write(&module, LIST.replace("Linus", "Linus edited")).unwrap();
    until("a replacement Lua plugin", || {
        list_plugin(&mut client)["pid"]
            .as_u64()
            .filter(|pid| *pid != old)
    });
    let replaced = session(&mut client, surface);
    shown(&mut client, &replaced, "> Linus edited");
    client.close();
    stop_server(server);

    let server = serve(home.path(), &server_executable(), &[]);
    let mut client = connect(home.path());
    let restored = session(&mut client, surface);
    shown(&mut client, &restored, "> Linus edited");
    client.close();
    stop_server(server);
}

#[test]
fn a_lua_surface_whose_drawing_failed_is_drawn_again_by_the_corrected_module() {
    const BROKEN: &str = "paneflow.surface_type { name = 'mended', draw = function(self, frame) error('a mistake') end }";
    let (home, module) = setup(BROKEN);
    let server = serve(home.path(), &server_executable(), &[]);
    let mut client = connect(home.path());
    until("the Lua plugin", || {
        list_plugin(&mut client)["pid"].as_u64()
    });
    let (_, terminal) = workspace(&mut client, home.path());
    let surface = create(&mut client, terminal, "mended.plain");
    let session_id = session(&mut client, surface);
    for round in 0..5 {
        shown(&mut client, &session_id, "a mistake");
        let mended = format!("mended {round}");
        std::fs::write(
            &module,
            BROKEN.replace(
                "error('a mistake')",
                &format!("frame:print(1, 1, '{mended}')"),
            ),
        )
        .unwrap();
        shown(&mut client, &session_id, &mended);
        std::fs::write(&module, BROKEN).unwrap();
    }
    client.close();
    stop_server(server);
}

#[test]
fn a_lua_callback_that_fails_is_shown_in_its_surface_which_goes_on() {
    const SHAKY: &str = r#"
paneflow.surface_type {
  name = "shaky",
  create = function(self) self.state.count = 0 end,
  key = function(self, event)
    if event.key == "x" then error("a wrong turn") end
    if event.key == "d" then self.cache.lost = true end
    if event.key == "f" then self.cache.lost = false end
    self.state.count = self.state.count + 1
  end,
  draw = function(self, frame)
    if self.cache.lost then error("a lost drawing") end
    frame:print(1, 1, "Count " .. self.state.count)
  end,
}
"#;
    let (home, _module) = setup(SHAKY);
    let server = serve_with_a_log(home.path());
    let mut client = connect(home.path());
    until("the Lua plugin", || {
        list_plugin(&mut client)["pid"].as_u64()
    });
    let (_, terminal) = workspace(&mut client, home.path());
    let surface = create(&mut client, terminal, "shaky.plain");
    let session_id = session(&mut client, surface);
    shown(&mut client, &session_id, "Count 0");

    press(&mut client, &session_id, "x");
    shown(&mut client, &session_id, "key failed");
    let screen = text(&mut client, &session_id);
    assert!(screen.contains("Count 0"), "{screen}");
    assert!(screen.contains("list.lua:6: a wrong turn"), "{screen}");
    logged(home.path(), "key failed: ");
    logged(home.path(), "list.lua:6: a wrong turn");

    press(&mut client, &session_id, "a");
    shown(&mut client, &session_id, "Count 1");
    until("the surface without its failure", || {
        (!text(&mut client, &session_id).contains("failed")).then_some(())
    });

    press(&mut client, &session_id, "d");
    shown(&mut client, &session_id, "draw failed");
    shown(&mut client, &session_id, "a lost drawing");
    press(&mut client, &session_id, "f");
    shown(&mut client, &session_id, "Count 3");
    client.close();
    stop_server(server);
}

#[test]
fn a_lua_file_that_fails_to_load_says_why_in_the_status_and_the_log() {
    let (home, module) = setup("local missing = nil\nmissing.name = 1\n");
    let server = serve_with_a_log(home.path());
    let mut client = connect(home.path());
    let refused = until("the refusal", || {
        let error = list_plugin(&mut client)["last_error"].clone();
        error.is_object().then_some(error)
    });
    assert_eq!(refused["message"], "The plugin refused to start.");
    let said = refused["plugin_message"].as_str().unwrap();
    assert!(said.contains("list.lua:2: "), "{said}");
    assert!(said.contains("missing"), "{said}");
    assert!(!said.contains("traceback"), "{said}");
    logged(home.path(), "list.lua:2: ");

    std::fs::write(&module, LIST).unwrap();
    until("the corrected plugin", || {
        list_plugin(&mut client)["pid"].as_u64()
    });
    client.close();
    stop_server(server);
}

fn surface_failure(client: &mut Control, workspace: u64, surface: u64) -> Option<Value> {
    let view = call(client, "workspace.view", json!({"workspace_id": workspace}));
    view["tabs"]
        .as_array()?
        .iter()
        .filter_map(|tab| tab["panes"].as_array())
        .flatten()
        .map(|pane| &pane["surface"])
        .filter(|pane| pane["surface_id"] == surface)
        .map(|pane| &pane["availability"])
        .find(|availability| availability["reason"] == "plugin_block_failed")
        .cloned()
}

#[test]
fn lua_drawing_deadlines_stop_only_the_affected_surfaces() {
    let source = format!(
        "{LIST}\n{}",
        r#"
local function no_return()
  while true do end
end
paneflow.surface_type {name = "direct_deadline", draw = no_return}
paneflow.surface_type {name = "protected_deadline", draw = function() pcall(no_return) end}
"#
    );
    let (home, _module) = setup(&source);
    let server = serve(home.path(), &server_executable(), &[]);
    let mut client = connect(home.path());
    let pid = until("the Lua plugin", || {
        list_plugin(&mut client)["pid"].as_u64()
    });
    let (workspace, terminal) = workspace(&mut client, home.path());
    let healthy = create(&mut client, terminal, "example_list.plain");
    let healthy_session = session(&mut client, healthy);
    for kind in ["direct_deadline.plain", "protected_deadline.plain"] {
        let surface = create(&mut client, terminal, kind);
        let availability = until("the Lua surface deadline in the workspace view", || {
            surface_failure(&mut client, workspace, surface)
        });
        let message = availability["message"].as_str().unwrap();
        let (_, source_line) = message.split_once("list.lua:").expect(message);
        let (line, _) = source_line.split_once(':').expect(message);
        let source = source.lines().nth(line.parse::<usize>().unwrap() - 1);
        assert_eq!(
            source.map(str::trim),
            Some("while true do end"),
            "{message}"
        );
        assert_eq!(list_plugin(&mut client)["pid"], pid);
        shown(&mut client, &healthy_session, "> Ada");
    }
    client.close();
    stop_server(server);
}

#[test]
fn a_lua_timer_that_never_returns_stops_its_surface_beside_one_that_works() {
    const TIMERS: &str = r#"
paneflow.surface_type {
  name = "clock",
  create = function(self)
    self:every(0.01, function() end)
    self:every(0.02, function()
      while true do end
    end)
  end,
  draw = function(self, frame) frame:print(1, 1, "Clock") end,
}
"#;
    let (home, _module) = setup(TIMERS);
    let server = serve_with_a_log(home.path());
    let mut client = connect(home.path());
    until("the Lua plugin", || {
        list_plugin(&mut client)["pid"].as_u64()
    });
    let (workspace, terminal) = workspace(&mut client, home.path());
    let surface = create(&mut client, terminal, "clock.plain");
    let stopped = until("the stopped surface in the workspace view", || {
        surface_failure(&mut client, workspace, surface)
    });
    let message = stopped["message"].as_str().unwrap();
    assert!(message.contains("list.lua:7: "), "{message}");
    logged(home.path(), ": timer made at ");
    logged(home.path(), "list.lua:6 was stopped: ");
    client.close();
    stop_server(server);
}

#[test]
fn a_lua_surface_holds_1024_timers_and_the_next_one_is_refused() {
    const TIMERS: &str = r#"
local function nothing() end
local function refusal(call)
  local made, said = pcall(call)
  return made and "made" or tostring(said):match("self:[^\n]*")
end
paneflow.surface_type {
  name = "clock",
  create = function(self)
    local first = self:after(3600, nothing)
    for _ = 1, 1022 do self:after(3600, nothing) end
    self:after(0.01, function()
      self.cache.within = refusal(function() self:after(3600, nothing) end)
      self:redraw()
    end)
    self.cache.full = refusal(function() self:every(3600, nothing) end)
    first:stop()
    self.cache.freed = refusal(function() self:every(3600, nothing) end)
  end,
  draw = function(self, frame)
    frame:print(1, 1, self.cache.full)
    frame:print(1, 2, "freed: " .. self.cache.freed)
    frame:print(1, 3, "within: " .. (self.cache.within or ""))
  end,
}
"#;
    let (home, _module) = setup(TIMERS);
    let server = serve(home.path(), &server_executable(), &[]);
    let mut client = connect(home.path());
    until("the Lua plugin", || {
        list_plugin(&mut client)["pid"].as_u64()
    });
    let (_, terminal) = workspace(&mut client, home.path());
    let surface = create(&mut client, terminal, "clock.plain");
    let session_id = session(&mut client, surface);
    for text in [
        "self:every: too many timers: a surface may have at most 1024 at once",
        "freed: made",
        "within: self:after: too many timers",
    ] {
        shown(&mut client, &session_id, text);
    }
    client.close();
    stop_server(server);
}

#[test]
fn an_init_file_can_declare_and_draw_a_lua_surface() {
    let (home, _module) = setup(LIST);
    let contents = format!(
        "local style = paneflow.tui.style {{ bold = true }}\n{}",
        LIST.replace("\"People\")", "\"People\", style)")
    );
    std::fs::write(home.path().join("init.lua"), contents).unwrap();
    let server = serve(home.path(), &server_executable(), &[]);
    let mut client = connect(home.path());
    until("the Lua init file", || {
        call(&mut client, "server.status", json!({}))["plugins"]
            .as_array()?
            .iter()
            .find(|plugin| plugin["name"] == "lua-init")?["pid"]
            .as_u64()
    });
    let (_, terminal) = workspace(&mut client, home.path());
    let surface = create(&mut client, terminal, "example_list.plain");
    let session_id = session(&mut client, surface);
    shown(&mut client, &session_id, "> Ada");
    client.close();
    stop_server(server);
}
