use std::path::Path;
use std::time::{Duration, Instant};

use paneflow_api::history::{API_MIN_REVISION, API_REVISION};
use paneflow_wire::client::{Control, Opened, hello};
use serde_json::{Value, json};

use crate::one_server::{PATIENCE, host_identity, serve, server_executable, stop_server};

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
    let pressed = call(
        &mut client,
        "surface.event",
        json!({
            "workspace_id": workspace, "surface_id": surface,
            "attachment": {"session": session_id, "generation": generation},
            "event": {"type": "mouse", "payload": {
                "action": "press", "button": "left", "x_px": 15, "y_px": 70, "mods": ""
            }}
        }),
    );
    assert_eq!(pressed["sent"], true);
    shown(&mut client, &session_id, "> Linus");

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
            let view = call(
                &mut client,
                "workspace.view",
                json!({"workspace_id": workspace}),
            );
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
