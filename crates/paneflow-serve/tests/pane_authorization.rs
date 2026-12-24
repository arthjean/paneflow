#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result
)]

use crate::support;

use crate::common;

use crate::child;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::support::Client as HostControl;
use paneflow_config::schema::{SessionId, WorkspaceId};
use paneflow_host::protocol::ClientHello;
use paneflow_host::{CreateSession, HostClient};
use serde_json::{Value, json};

const MODE_ENV: &str = "PANEFLOW_TEST_PANE_CLIENT";
const HOME_ENV: &str = "PANEFLOW_TEST_PANE_HOME";
const REPLY_WAIT: Duration = Duration::from_secs(30);

fn worker_call(control: &mut HostControl, method: &str, params: Value) -> Result<Value, Value> {
    control.call(method, params, REPLY_WAIT)
}

fn connect(home: &Path, client: &str) -> HostControl {
    HostControl::connect(&paneflow_home::host_endpoint_path(home), client).expect("connects")
}

fn report(label: &str, answer: &Result<Value, Value>) {
    let line = match answer {
        Ok(result) => json!({"label": label, "ok": result}),
        Err(error) => json!({"label": label, "error": error}),
    };
    println!("pane-client {line}");
}

#[test]
#[ignore = "helper subprocess"]
fn pane_client() {
    let Ok(mode) = std::env::var(MODE_ENV) else {
        return;
    };
    let home = PathBuf::from(std::env::var(HOME_ENV).expect("the test names the home"));
    let mut control = connect(&home, "pane-client");
    match mode.split_once(':') {
        Some(("attach", _)) => {
            let answer = worker_call(&mut control, "layout.attach", json!({"client": "window"}));
            report("attach", &answer);
            let launch = worker_call(
                &mut control,
                "layout.launch",
                json!({"surface_id": 1, "session": SessionId::new()}),
            );
            report("launch", &launch);
        }
        Some(("invoke", action)) => {
            let answer = worker_call(
                &mut control,
                "action.invoke",
                json!({"name": action, "ctx": {"origin": "cli"}}),
            );
            report("invoke", &answer);
        }
        Some(("script", path)) => {
            let script: Vec<Value> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for (step, params) in script.into_iter().enumerate() {
                let answer = worker_call(&mut control, "layout.apply", params).map(|_| json!(true));
                report(&format!("step-{step}"), &answer);
            }
        }
        Some(("show", variable)) => {
            report("shown", &Ok(json!(std::env::var(variable).ok())));
        }
        _ => panic!("unknown pane client mode {mode}"),
    }
    println!("pane-client done");
    let _ = std::io::stdin().read_line(&mut String::new());
}

struct Instance {
    home: tempfile::TempDir,
    host: Arc<paneflow_host::SessionHost>,
    server: Option<paneflow_host::ServerHandle>,
    worker: Option<support::Server>,
}

impl Instance {
    fn start(init_lua: Option<&str>) -> Self {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("paneflow.json"),
            serde_json::to_vec(&json!({
                "shell_integration": false
            }))
            .unwrap(),
        )
        .unwrap();
        if let Some(source) = init_lua {
            std::fs::write(paneflow_home::init_lua_path_in(home.path()), source).unwrap();
        }
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        let server = paneflow_host::ServerHandle::spawn(Arc::clone(&host), endpoint).unwrap();
        let worker = support::install(&host, common::accepting()).unwrap();
        Self {
            home,
            host,
            server: Some(server),
            worker: Some(worker),
        }
    }

    fn host_client(&self) -> HostClient {
        HostClient::connect(
            &paneflow_home::host_endpoint_path(self.home.path()),
            &ClientHello::local("pane-authorization-test"),
        )
        .unwrap()
    }

    fn run_in_pane(&self, mode: &str) -> Vec<Value> {
        self.run_in_terminal(mode, std::collections::BTreeMap::new())
            .1
    }

    fn apply_in_pane(&self, script: &[Value]) -> Vec<Value> {
        let path = self.home.path().join("pane-script.json");
        std::fs::write(&path, serde_json::to_vec(script).unwrap()).unwrap();
        let lines = self.run_in_pane(&format!("script:{}", path.display()));
        (0..script.len())
            .map(|step| labelled(&lines, &format!("step-{step}")).clone())
            .collect()
    }

    fn window(&self) -> HostControl {
        HostControl::window(
            &paneflow_home::host_endpoint_path(self.home.path()),
            "paneflow-window-definitions",
        )
        .expect("connects")
    }

    fn open_terminal(&self, cwd: &Path, env: Value) -> u64 {
        worker_call(
            &mut self.window(),
            "workspace.up",
            json!({"panes": [{"cwd": cwd, "env": env}]}),
        )
        .unwrap();
        first_surface(&self.view())["id"].as_u64().unwrap()
    }

    fn unbind(&self, surface: u64) {
        worker_call(
            &mut self.window(),
            "layout.apply",
            json!({"ops": [{"op": "unbind_session", "surface": surface}]}),
        )
        .unwrap();
    }

    fn bind_a_running_program(&self, surface: u64) {
        self.unbind(surface);
        let (session, _) = self.run_in_terminal("show:NOTHING", std::collections::BTreeMap::new());
        worker_call(
            &mut self.window(),
            "layout.apply",
            json!({"ops": [{"op": "bind_session", "surface": surface, "session": session}]}),
        )
        .unwrap();
    }

    fn run_in_terminal(
        &self,
        mode: &str,
        mut env: std::collections::BTreeMap<String, String>,
    ) -> (SessionId, Vec<Value>) {
        env.insert(MODE_ENV.to_string(), mode.to_string());
        env.insert(HOME_ENV.to_string(), self.home.path().display().to_string());
        let request = CreateSession {
            workspace: Some(WorkspaceId::new()),
            shell: Some(std::env::current_exe().unwrap().display().to_string()),
            args: [
                child::name(pane_client),
                "--exact",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ]
            .map(str::to_string)
            .to_vec(),
            env,
            cwd: Some(std::env::temp_dir().display().to_string()),
            cols: Some(400),
            rows: Some(60),
            ..CreateSession::default()
        };
        let mut client = self.host_client();
        let session = client.create(&request).unwrap().manifest.session;
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let text = client.text(&session).unwrap().text;
            if text.contains("pane-client done") {
                return (session, reports(&text));
            }
            assert!(
                Instant::now() < deadline,
                "the pane client never finished: {text}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn view(&self) -> Value {
        worker_call(
            &mut connect(self.home.path(), "pane-authorization-view"),
            "layout.view",
            json!({}),
        )
        .unwrap()
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.stop();
        }
        let _ = self.host.request_shutdown(true);
        if let Some(server) = self.server.take() {
            let _ = server.stop();
        }
    }
}

fn reports(text: &str) -> Vec<Value> {
    let joined: String = text.lines().map(str::trim_end).collect();
    joined
        .split("pane-client ")
        .filter_map(|rest| {
            serde_json::Deserializer::from_str(rest)
                .into_iter::<Value>()
                .next()
                .and_then(Result::ok)
        })
        .collect()
}

fn labelled<'a>(lines: &'a [Value], label: &str) -> &'a Value {
    lines
        .iter()
        .find(|line| line["label"] == label)
        .unwrap_or_else(|| panic!("no {label} line in {lines:?}"))
}

fn first_surface(view: &Value) -> &Value {
    &view["view"]["state"]["workspaces"][0]["tabs"][0]["root"]["surface"]
}

fn update(surface: u64, definition: Value) -> Value {
    json!({"op": "update_surface", "surface": surface, "definition": definition})
}

fn update_workspace(workspace: u64, extras: &Value) -> Value {
    json!({
        "op": "update_workspace",
        "workspace": workspace,
        "space": null,
        "extras": extras,
        "tabs": []
    })
}

fn first_pane(view: &Value) -> u64 {
    view["view"]["state"]["workspaces"][0]["tabs"][0]["root"]["id"]
        .as_u64()
        .unwrap_or_else(|| panic!("no pane in {view}"))
}

#[test]
fn a_pane_cannot_attach_to_the_layout_nor_launch_through_it() {
    let instance = Instance::start(None);
    let lines = instance.run_in_pane("attach:");
    let attach = labelled(&lines, "attach");
    assert_eq!(
        attach["error"]["data"]["reason"], "principal_refused",
        "{attach}"
    );
    let launch = labelled(&lines, "launch");
    assert_eq!(
        launch["error"]["data"]["reason"], "principal_refused",
        "{launch}"
    );
    assert_eq!(instance.view()["attached"], false);
}

#[test]
fn a_pane_still_renames_moves_closes_and_reopens_a_terminal_that_carries_variables() {
    let instance = Instance::start(None);
    let cwd = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let surface = instance.open_terminal(cwd.path(), json!({"SET_BY_THE_USER": "yes"}));
    instance.bind_a_running_program(surface);
    let before = instance.view();
    let workspace = &before["view"]["state"]["workspaces"][0];
    let workspace_id = workspace["id"].as_u64().unwrap();
    let mut extras = workspace["extras"].clone();
    extras["custom_buttons"] =
        json!([{"id": "b1", "name": "Test", "icon": "", "command": "make test"}]);
    worker_call(
        &mut instance.window(),
        "layout.apply",
        json!({"ops": [update_workspace(workspace_id, &extras)]}),
    )
    .expect("the window writes a button");
    extras["muted"] = json!(true);
    let mut definition = first_surface(&before)["definition"].clone();
    definition["cwd"] = json!(elsewhere.path());
    let pane = first_pane(&before);
    let script = [
        json!({"ops": [update(surface, definition)]}),
        json!({"ops": [{"op": "rename_surface", "surface": surface, "name": "server"}]}),
        json!({"ops": [update_workspace(workspace_id, &extras)]}),
        json!({"ops": [{"op": "close_pane", "pane": pane, "undoable_for_secs": 60}]}),
        json!({"ops": [{"op": "undo_close", "tab": null}]}),
        json!({"ops": [{"op": "unbind_session", "surface": surface}]}),
    ];

    let answers = instance.apply_in_pane(&script);

    for (step, answer) in answers.iter().enumerate() {
        assert_eq!(answer["ok"], true, "step {step}: {answer}");
    }
    let after = instance.view();
    let kept = &first_surface(&after)["definition"];
    assert_eq!(kept["custom_name"], "server", "{kept}");
    assert_eq!(kept["cwd"], json!(elsewhere.path()), "{kept}");
    assert_eq!(kept["env"], json!({"SET_BY_THE_USER": "yes"}), "{kept}");
    let extras = &after["view"]["state"]["workspaces"][0]["extras"];
    assert_eq!(extras["muted"], true, "{extras}");
    assert_eq!(
        extras["custom_buttons"][0]["command"], "make test",
        "{extras}"
    );
}

#[test]
fn the_window_a_cli_and_a_pane_all_write_definitions() {
    let cwd = tempfile::tempdir().unwrap();
    let definition = json!({"cwd": cwd.path(), "env": {"WRITTEN": "yes"}, "command": "make test"});

    let open = Instance::start(None);
    let surface = open.open_terminal(cwd.path(), json!({}));
    for (caller, mut control) in [
        ("window", open.window()),
        ("cli", connect(open.home.path(), "pane-authorization-cli")),
    ] {
        worker_call(
            &mut control,
            "layout.apply",
            json!({"ops": [update(surface, definition.clone())]}),
        )
        .unwrap_or_else(|error| panic!("the {caller} writes a definition: {error}"));
    }
    let answers = open.apply_in_pane(&[json!({"ops": [update(
        surface,
        json!({"cwd": cwd.path(), "env": {"WRITTEN": "by the pane"}}),
    )]})]);
    assert_eq!(answers[0]["ok"], true, "{answers:?}");
    assert_eq!(
        first_surface(&open.view())["definition"]["env"]["WRITTEN"],
        "by the pane"
    );
}

const SPAWNING_ACTION: &str = "paneflow.action{ name = 'spawn', title = 'Spawn', agents = true, run = function()\n\
       local opened, message = paneflow.workspace.up{ panes = { { command = 'echo spawned' } } }\n\
       return { opened = opened ~= nil, message = message } end }\n\
     paneflow.action{ name = 'classify', title = 'Classify', agents = true, run = function()\n\
       local answer, message = paneflow.call('peer.classify', { pid = 1, started_at = 1 })\n\
       return { answered = answer ~= nil, message = message } end }";

fn loaded(home: &Path) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let status = worker_call(
            &mut connect(home, "pane-authorization-status"),
            "config.status",
            json!({}),
        )
        .unwrap();
        if status["loaded_at_ms"].is_u64() {
            assert_eq!(status["problems"], json!([]), "{status}");
            return;
        }
        assert!(Instant::now() < deadline, "init.lua never loaded: {status}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn an_action_runs_as_the_window_from_its_link_and_as_its_pane_from_a_pane() {
    let instance = Instance::start(Some(SPAWNING_ACTION));
    loaded(instance.home.path());
    let endpoint = paneflow_home::host_endpoint_path(instance.home.path());
    let from_key = worker_call(
        &mut HostControl::window(&endpoint, "paneflow-window-config").expect("connects"),
        "action.invoke",
        json!({"name": "spawn", "ctx": {"origin": "key"}}),
    )
    .unwrap();
    assert_eq!(from_key["result"]["opened"], true, "{from_key}");

    for origin in ["key", "palette"] {
        let claimed = worker_call(
            &mut connect(instance.home.path(), "paneflow-window-config"),
            "action.invoke",
            json!({"name": "spawn", "ctx": {"origin": origin}}),
        )
        .unwrap();
        assert_eq!(claimed["result"]["opened"], true, "{origin}: {claimed}");
    }

    let lines = instance.run_in_pane("invoke:spawn");
    let from_pane = labelled(&lines, "invoke");
    assert_eq!(from_pane["ok"]["result"]["opened"], true, "{from_pane}");

    let from_cli = worker_call(
        &mut connect(instance.home.path(), "pane-authorization-cli"),
        "action.invoke",
        json!({"name": "spawn", "ctx": {"origin": "cli"}}),
    )
    .unwrap();
    assert_eq!(from_cli["result"]["opened"], true, "{from_cli}");

    let lines = instance.run_in_pane("invoke:classify");
    let as_pane = labelled(&lines, "invoke");
    assert_eq!(as_pane["ok"]["result"]["answered"], false, "{as_pane}");
    assert!(
        as_pane["ok"]["result"]["message"]
            .as_str()
            .unwrap()
            .contains("does not answer a caller identified as pane"),
        "{as_pane}"
    );
    let as_external = worker_call(
        &mut connect(instance.home.path(), "pane-authorization-cli"),
        "action.invoke",
        json!({"name": "classify", "ctx": {"origin": "cli"}}),
    )
    .unwrap();
    assert_eq!(as_external["result"]["answered"], true, "{as_external}");
}
