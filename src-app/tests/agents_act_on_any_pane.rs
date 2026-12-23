use std::path::Path;
use std::time::{Duration, Instant};

use paneflow_host::HostClient;
use paneflow_host::protocol::ClientHello;
use serde_json::{Value, json};

use crate::support::ServerProcess;

const PATIENCE: Duration = Duration::from_secs(60);
const LINES: usize = 200;

fn wait_for<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(50));
    }
}

struct Machine {
    client: std::cell::RefCell<HostClient>,
    folder: tempfile::TempDir,
    _server: ServerProcess,
    _home: tempfile::TempDir,
}

struct Target {
    workspace: u64,
    pane: u64,
    surface: u64,
    session: String,
}

impl Machine {
    fn start() -> Self {
        let home = tempfile::tempdir().unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        std::fs::write(
            home.path().join("paneflow.json"),
            json!({"default_shell": shell, "shell_integration": false}).to_string(),
        )
        .unwrap();
        let server = ServerProcess::start(home.path());
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let client = HostClient::connect(&endpoint, &ClientHello::local("any-pane")).unwrap();
        Self {
            client: std::cell::RefCell::new(client),
            folder: tempfile::tempdir().unwrap(),
            _server: server,
            _home: home,
        }
    }

    fn try_call(&self, method: &str, params: Value) -> Result<Value, String> {
        self.client
            .borrow_mut()
            .call(method, params)
            .map_err(|error| error.to_string())
    }

    fn call(&self, method: &str, params: Value) -> Value {
        self.try_call(method, params)
            .unwrap_or_else(|error| panic!("{method}: {error}"))
    }

    fn text(&self, session: &str) -> String {
        self.call("session.text", json!({"session": session}))["text"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn inspect(&self, session: &str) -> Value {
        self.call("session.inspect", json!({"session": session}))
    }

    fn open_target(&self, name: &str, folder: &Path) -> Target {
        self.call(
            "workspace.up",
            json!({"name": name, "panes": [{"cwd": folder, "label": name}]}),
        );
        let listed = self.call("workspace.list", json!({}));
        let workspace = listed["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["title"] == name)
            .and_then(|row| row["workspace_id"].as_u64())
            .unwrap();
        let target = wait_for("the session of the target", || {
            let pane = self.first_pane_of(workspace);
            Some(Target {
                workspace,
                pane: pane["pane_id"].as_u64()?,
                surface: pane["surfaces"][0]["surface_id"].as_u64()?,
                session: pane["surfaces"][0]["session"].as_str()?.to_string(),
            })
        });
        wait_for("the prompt of the target", || {
            self.text(&target.session)
                .trim_end()
                .ends_with(['>', '$', '#', '%'])
                .then_some(())
        });
        target
    }

    fn first_pane_of(&self, workspace: u64) -> Value {
        let view = self.call("workspace.view", json!({"workspace_id": workspace}));
        view["tabs"][0]["panes"][0].clone()
    }

    fn agent_runs(&self, sandbox: bool, args: &[&str]) {
        let created = self.call(
            "session.create",
            json!({
                "workspace": paneflow_config::schema::WorkspaceId::new(),
                "shell": env!("CARGO_BIN_EXE_paneflow"),
                "args": args,
                "cwd": self.folder.path(),
                "cols": 240,
                "rows": 60,
                "sandbox": sandbox,
            }),
        );
        let session = created["session"].as_str().unwrap();
        let ended = wait_for("the end of the command", || {
            let inspected = self.inspect(session);
            (inspected["lifecycle"]["state"] == "exited").then_some(inspected)
        });
        assert_eq!(
            ended["lifecycle"]["code"],
            0,
            "paneflow {args:?}: {ended} {}",
            self.text(session)
        );
    }

    fn starts_sandboxed_panes(&self) -> bool {
        let started = self.try_call(
            "session.create",
            json!({
                "shell": env!("CARGO_BIN_EXE_paneflow"),
                "args": ["--version"],
                "cwd": self.folder.path(),
                "sandbox": true,
            }),
        );
        if let Err(reason) = &started {
            assert!(
                reason.contains("bwrap")
                    && std::env::var_os("PANEFLOW_SANDBOX_REQUIRED")
                        .is_none_or(|required| required != "1"),
                "{reason}"
            );
            eprintln!("skipped: this machine starts no sandboxed pane: {reason}");
        }
        started.is_ok()
    }
}

fn counting() -> String {
    if cfg!(windows) {
        format!("for /L %i in (1,1,{LINES}) do @echo line-%i-")
    } else {
        format!("for i in $(seq {LINES}); do echo line-$i-; done")
    }
}

fn acts_on(machine: &Machine, target: &Target, act: impl Fn(&str, Value)) {
    let session = json!({"session": target.session});
    act("type", json!(counting()));
    wait_for("the lines of the typed command", || {
        let shown = machine.text(&target.session);
        (shown.contains("line-1-") && shown.contains(&format!("line-{LINES}-"))).then_some(())
    });

    act("session.clear_history", session.clone());
    let left = machine.text(&target.session);
    assert!(!left.contains("line-1-"), "{left}");

    act(
        "surface.rename",
        json!({"surface_id": target.surface, "name": "renamed"}),
    );
    let pane = machine.first_pane_of(target.workspace);
    assert_eq!(pane["surfaces"][0]["name"], "renamed", "{pane}");

    let before = machine.inspect(&target.session);
    act("session.stop", session.clone());
    wait_for("the end of the target", || {
        (machine.inspect(&target.session)["live"] == false).then_some(())
    });
    act("session.restart", session);
    let after = machine.inspect(&target.session);
    assert_eq!(after["live"], true, "{after}");
    assert_ne!(after["generation"], before["generation"]);

    act(
        "layout.apply",
        json!({"op": {"op": "close_pane", "pane": target.pane, "keep_undo": false}}),
    );
    let layout = machine.call("layout.view", json!({})).to_string();
    assert!(!layout.contains(&target.session), "{layout}");
}

fn acts_through_the_cli_and_lua(sandbox: bool) {
    let machine = Machine::start();
    if sandbox && !machine.starts_sandboxed_panes() {
        return;
    }
    let folder = tempfile::tempdir().unwrap();

    let by_name = machine.open_target("by-the-cli", folder.path());
    acts_on(&machine, &by_name, |action, params| match action {
        "type" => machine.agent_runs(
            sandbox,
            &["send", "by-the-cli", params.as_str().unwrap(), "--submit"],
        ),
        method => machine.agent_runs(
            sandbox,
            &["api", "call", method, "--args", &params.to_string()],
        ),
    });

    let by_lua = machine.open_target("by-lua", folder.path());
    acts_on(&machine, &by_lua, |action, params| {
        let (method, params) = match action {
            "type" => (
                "surface.send_text",
                json!({"surface_id": by_lua.surface, "text": params, "submit": true}),
            ),
            method => (method, params),
        };
        let chunk =
            format!("assert(paneflow.call('{method}', paneflow.json.decode([==[{params}]==])))");
        machine.agent_runs(sandbox, &["do", "-e", &chunk]);
    });
}

#[test]
fn an_ordinary_agent_acts_on_any_pane_through_the_cli_and_lua() {
    acts_through_the_cli_and_lua(false);
}

#[test]
fn a_sandboxed_agent_acts_on_any_pane_through_the_cli_and_lua() {
    acts_through_the_cli_and_lua(true);
}
