#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::child;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use paneflow_ipc_client::call_lane::{CallFailure, call_once};
use paneflow_wire::link::{Link, LinkHello};
use serde_json::{Value, json};

const PATIENCE: Duration = Duration::from_secs(60);
const ANSWERS_DIR: &str = "PANEFLOW_TEST_ANSWERS_DIR";
const NEIGHBOR: &str = "PANEFLOW_TEST_NEIGHBOR";
const MESSAGE: &str = "PANEFLOW_TEST_MESSAGE";
const FORGED: &str = "forged";
const OWN: &str = "own";
const SERVER_LOG: &str = "server-stderr.log";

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

fn announce(endpoint: &Path, session: &str, message: &str) -> Value {
    let event = json!({
        "session": session,
        "runtime_generation": 1,
        "kind": "ai.notification",
        "tool": "claude",
        "hook_payload": {"hook_event_name": "Notification", "message": message},
    });
    match call_once(endpoint, "agent.event", &event, PATIENCE) {
        Ok(result) => json!({"result": result}),
        Err(CallFailure::Refused(refusal)) => json!({"refused": refusal.message}),
        Err(failure) => panic!("{message}: {failure}"),
    }
}

fn run_the_hook_as_a_subprocess(message: &str) {
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            child::name(announce_as_a_hook_of_the_pane),
            "--ignored",
            "--nocapture",
        ])
        .env(MESSAGE, message)
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
#[ignore = "helper subprocess"]
fn announce_as_a_hook_of_the_pane() {
    let Some(dir) = std::env::var_os(ANSWERS_DIR).map(PathBuf::from) else {
        return;
    };
    let Ok(message) = std::env::var(MESSAGE) else {
        run_the_hook_as_a_subprocess(FORGED);
        run_the_hook_as_a_subprocess(OWN);
        std::thread::sleep(PATIENCE);
        return;
    };
    let named_by = if message == FORGED {
        NEIGHBOR
    } else {
        "PANEFLOW_SESSION_ID"
    };
    let session = std::env::var(named_by).unwrap();
    let endpoint = PathBuf::from(std::env::var_os("PANEFLOW_HOST_ENDPOINT").unwrap());
    let repeats = if message == FORGED { 3 } else { 1 };
    let answers: Vec<Value> = (0..repeats)
        .map(|_| announce(&endpoint, &session, &message))
        .collect();
    let answer = answers.last().unwrap();
    std::fs::write(dir.join(message), answer.to_string()).unwrap();
}

struct Server {
    child: Child,
    endpoint: PathBuf,
    window: Option<Link>,
}

impl Server {
    fn start(home: &Path) -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_paneflow-server"))
            .arg("--home")
            .arg(home)
            .arg("serve")
            .env("RUST_LOG", "info")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(home.join(SERVER_LOG)).unwrap())
            .spawn()
            .unwrap();
        let endpoint = paneflow_home::host_endpoint_path(home);
        let window = wait_for("the server's answer", || {
            Link::open_with_channel(&endpoint, LinkHello::new("app", "own-agent-events", "0")).ok()
        })
        .0;
        let server = Self {
            child,
            endpoint,
            window: Some(window),
        };
        let status = wait_for("the loading of init.lua", || {
            let status = server.call("config.status", json!({}));
            status["loaded_at_ms"].is_u64().then_some(status)
        });
        assert_eq!(status["problems"], json!([]), "{status}");
        server
    }

    fn call(&self, method: &str, params: Value) -> Value {
        self.window
            .as_ref()
            .unwrap()
            .call(method, params, PATIENCE)
            .unwrap_or_else(|error| panic!("{method}: {}", error.message))
    }

    fn open_pane(&self, name: &str, cwd: &Path, surface: Value) -> String {
        self.call(
            "workspace.create",
            json!({
                "name": name,
                "cwd": cwd,
                "layout": {"type": "pane", "surfaces": [surface]},
            }),
        );
        let workspace = self.call("workspace.list", json!({}))["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["title"] == name)
            .and_then(|row| row["workspace_id"].as_u64())
            .unwrap();
        wait_for("the pane's session", || {
            let view = self.call("workspace.view", json!({"workspace_id": workspace}));
            view["tabs"][0]["panes"][0]["surfaces"][0]["session"]
                .as_str()
                .map(str::to_string)
        })
    }

    fn heard_by_the_users_handler(&self) -> Vec<(String, String)> {
        let answer = self.call("action.invoke", json!({"name": "heard"}));
        answer["result"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|heard| {
                (
                    heard["session"].as_str().unwrap().to_string(),
                    heard["message"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    fn wait_until_the_users_handler_hears(&self, session: &str, message: &str) {
        let expected = (session.to_string(), message.to_string());
        wait_for(message, || {
            self.heard_by_the_users_handler()
                .contains(&expected)
                .then_some(())
        });
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(window) = self.window.take() {
            let _ = window.call("host.shutdown", json!({"force": true}), PATIENCE);
            window.close();
        }
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_pane_announces_its_own_agent_and_never_the_one_of_another_pane() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    std::fs::write(
        home.path().join("paneflow.json"),
        json!({"default_shell": shell, "shell_integration": false}).to_string(),
    )
    .unwrap();
    std::fs::write(
        home.path().join("init.lua"),
        "local heard = {}\n\
         paneflow.on('agent.projection', function(ctx, ev)\n\
         if ev.kind == 'ai.notification' then\n\
         heard[#heard + 1] = { session = ev.session, message = ev.hook_payload.message }\n\
         end end)\n\
         paneflow.action{ name = 'heard', title = 'Heard', run = function() return heard end }",
    )
    .unwrap();
    let server = Server::start(home.path());
    let neighbor = server.open_pane("neighbor", work.path(), json!({"cwd": work.path()}));
    let hook = format!(
        "{} --exact {} --ignored --nocapture",
        std::env::current_exe().unwrap().display(),
        child::name(announce_as_a_hook_of_the_pane),
    );
    let pane = server.open_pane(
        "announcing",
        work.path(),
        json!({
            "cwd": work.path(),
            "command": hook,
            "env": {ANSWERS_DIR: work.path(), NEIGHBOR: neighbor},
        }),
    );

    server.wait_until_the_users_handler_hears(&pane, OWN);
    let heard = server.heard_by_the_users_handler();
    let answer = |message: &str| {
        wait_for("the hook's answer", || {
            let text = std::fs::read_to_string(work.path().join(message)).ok()?;
            serde_json::from_str::<Value>(&text).ok()
        })
    };
    let forged = answer(FORGED);
    assert_eq!(
        heard,
        [(pane.clone(), OWN.to_string())],
        "a pane announced an event of another pane's agent: {forged}"
    );
    assert_eq!(
        forged["refused"], "agent.event refused: session must be the calling pane's own session",
        "{forged}"
    );
    assert_eq!(answer(OWN)["result"]["accepted"], true);
    let log = std::fs::read_to_string(home.path().join(SERVER_LOG)).unwrap();
    let reported: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("agent event rejected"))
        .collect();
    assert_eq!(reported.len(), 1, "one warning for three refusals: {log}");
    assert!(reported[0].contains("WARN"), "{reported:?}");
    assert!(reported[0].contains(&pane), "{reported:?}");
    assert!(reported[0].contains(&neighbor), "{reported:?}");
    assert!(!reported[0].contains(FORGED), "{reported:?}");

    let outside = "from a shared daemon outside every pane";
    let accepted = announce(&server.endpoint, &neighbor, outside);
    assert_eq!(accepted["result"]["accepted"], true, "{accepted}");
    server.wait_until_the_users_handler_hears(&neighbor, outside);
}
