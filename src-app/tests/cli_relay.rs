#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(unix)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use paneflow_config::schema::{SessionId, WorkspaceId};
use paneflow_host::protocol::ClientHello;
use paneflow_host::{CreateSession, HostClient, ServerHandle, SessionHost};
use serde_json::{Value, json};

const PATIENCE: Duration = Duration::from_secs(90);

const INIT_LUA: &str = "paneflow.action{ name = 'quick', title = 'Quick', agents = true,\n\
   run = function() return { done = true } end }\n\
 paneflow.action{ name = 'slow', title = 'Slow', agents = true,\n\
   run = function() paneflow.sleep(2.1) return 'slept' end }\n\
 paneflow.action{ name = 'secret', title = 'Secret', run = function() return 'hidden' end }\n";

struct Instance {
    home: tempfile::TempDir,
    scripts: tempfile::TempDir,
    core: Arc<SessionHost>,
    server: Option<ServerHandle>,
    worker: Option<paneflow_serve::worker::RunningWorker>,
    owner: HostClient,
    agent: PathBuf,
}

impl Instance {
    fn open(with_worker: bool) -> Self {
        let home = tempfile::tempdir().unwrap();
        for (name, contents) in [
            ("paneflow.json", "{}"),
            ("session.json", "{}"),
            ("window-state.json", "{}"),
        ] {
            std::fs::write(home.path().join(name), contents).unwrap();
        }
        std::fs::write(paneflow_home::init_lua_path_in(home.path()), INIT_LUA).unwrap();
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let core = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        let worker = with_worker.then(|| {
            let worker =
                paneflow_serve::open_with(&core, paneflow_serve::Launching::default()).unwrap();
            core.serve_worker_lane(worker.control_lane());
            worker
        });
        let server = ServerHandle::spawn(Arc::clone(&core), endpoint.clone()).unwrap();
        let owner = HostClient::connect(&endpoint, &ClientHello::local("cli-relay-test")).unwrap();
        let scripts = tempfile::tempdir().unwrap();
        let agent = scripts.path().join("claude");
        std::os::unix::fs::symlink("/bin/sh", &agent).unwrap();
        Self {
            home,
            scripts,
            core,
            server: Some(server),
            worker,
            owner,
            agent,
        }
    }

    fn home(&self) -> &Path {
        self.home.path()
    }

    fn script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.scripts.path().join(name);
        let body = body.replace(
            "paneflow ",
            &format!("'{}' ", env!("CARGO_BIN_EXE_paneflow")),
        );
        std::fs::write(&path, body).unwrap();
        path
    }

    fn pane(&mut self, title: &str, workspace: &WorkspaceId, body: &str) -> SessionId {
        let script = self.script(&format!("{title}.sh"), &format!("{body}\nsleep 120\n"));
        self.start(title, workspace, &script)
    }

    fn agent_pane(&mut self, title: &str, workspace: &WorkspaceId, body: &str) -> SessionId {
        let inner = self.script(&format!("{title}-agent.sh"), body);
        let outer = format!(
            "'{}' '{}'\nsleep 120\n",
            self.agent.display(),
            inner.display()
        );
        let script = self.script(&format!("{title}.sh"), &outer);
        self.start(title, workspace, &script)
    }

    fn start(&mut self, title: &str, workspace: &WorkspaceId, script: &Path) -> SessionId {
        let mut env = BTreeMap::new();
        env.insert(
            paneflow_home::HOME_ENV.to_string(),
            self.home().display().to_string(),
        );
        let request = CreateSession {
            workspace: Some(workspace.clone()),
            shell: Some("/bin/sh".to_string()),
            args: vec![script.display().to_string()],
            env,
            cwd: Some(std::env::temp_dir().display().to_string()),
            cols: Some(240),
            rows: Some(60),
            title: Some(title.to_string()),
            ..CreateSession::default()
        };
        self.owner.create(&request).unwrap().manifest.session
    }

    fn text(&self, session: &SessionId) -> String {
        self.core
            .text(session)
            .map(|text| text.text.replace("\r\n", "\n"))
            .unwrap_or_default()
    }

    fn until(&self, session: &SessionId, needle: &str) -> String {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let text = self.text(session);
            if text.contains(needle) {
                return text;
            }
            assert!(
                Instant::now() < deadline,
                "{needle} never appeared in the pane:\n{text}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn window(&self) -> Receiver<Value> {
        let frames = follow(
            &paneflow_home::host_endpoint_path(self.home()),
            "prompt.follow",
            json!({"kinds": ["input", "pick"]}),
        );
        let header = frames.recv_timeout(PATIENCE).unwrap();
        assert_eq!(header["type"], "following");
        frames
    }

    fn reply(&self, shown: &Value, answer: Value) {
        HostClient::connect(
            &paneflow_home::host_endpoint_path(self.home()),
            &ClientHello::local("reply"),
        )
        .unwrap()
        .call(
            "prompt.reply",
            json!({"id": shown["id"], "token": shown["token"], "answer": answer}),
        )
        .unwrap();
    }

    fn stop(mut self) {
        if let Some(worker) = self.worker.take() {
            worker.stop();
        }
        let _ = self.core.request_shutdown(true);
        if let Some(server) = self.server.take() {
            let _ = server.stop();
        }
    }
}

fn next_requested(follower: &Receiver<Value>, title: &str) -> Value {
    let deadline = Instant::now() + PATIENCE;
    loop {
        assert!(Instant::now() < deadline, "{title} was never asked");
        let frame = follower
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        if frame["type"] == "requested" && frame["spec"]["title"] == title {
            return frame;
        }
    }
}

fn after<'t>(text: &'t str, marker: &str) -> &'t str {
    text.split(marker).nth(1).unwrap_or_default()
}

fn code(text: &str, name: &str) -> Option<i32> {
    after(text, &format!("{name}="))
        .split_whitespace()
        .next()
        .and_then(|code| code.parse().ok())
}

fn unwrapped(text: &str) -> String {
    text.lines().map(str::trim_end).collect::<Vec<_>>().join("")
}

fn outside(home: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_paneflow"));
    command
        .args(args)
        .env(paneflow_home::HOME_ENV, home)
        .env_remove("PANEFLOW_SOCKET_PATH");
    for key in paneflow_host::env::PANE_CONTEXT_ENV {
        command.env_remove(key);
    }
    command.output().unwrap()
}

fn follow(owner_endpoint: &Path, method: &'static str, params: Value) -> Receiver<Value> {
    let (frames, received) = channel();
    use paneflow_wire::link::{Link, LinkEvent, LinkHello};
    let (watcher, events) = Link::open_with_channel(
        owner_endpoint,
        LinkHello::new("app", "cli-relay-window", env!("CARGO_PKG_VERSION")),
    )
    .unwrap();
    frames
        .send(watcher.follow(method, params).unwrap())
        .unwrap();
    std::thread::spawn(move || {
        while let Ok(event) = events.recv() {
            match event {
                LinkEvent::Event {
                    event_type,
                    payload,
                } if event_type == method => {
                    if payload["type"] == "end" || frames.send(payload).is_err() {
                        break;
                    }
                }
                LinkEvent::Disconnected => break,
                _ => {}
            }
        }
        watcher.close();
    });
    received
}

#[test]
fn ask_shows_the_question_from_the_agent_and_prints_the_answer() {
    let mut instance = Instance::open(true);
    let window = instance.window();
    let workspace = WorkspaceId::new();

    let lingering = instance.agent_pane(
        "lingering-pane",
        &workspace,
        "PANEFLOW_TEST_ASK_WAIT_MS=500 paneflow ask 'Anyone there?'\necho \"rc_default=$?\"",
    );
    let body = "paneflow ask 'Deploy now?' --option yes --option no --timeout 60s\necho \"rc_pick=$?\"\n\
                sleep 1.2\n\
                paneflow ask 'Branch name?' --timeout 60s\necho \"rc_input=$?\"\n\
                sleep 1.2\n\
                out=$(paneflow ask 'Later?' --timeout 1s); rc=$?\necho \"left:$out rc_pending=$rc\"\n\
                paneflow ask --resume \"${out#pending }\" --timeout 60s\necho \"rc_resume=$?\"\n\
                echo asker-done";
    let asker = instance.agent_pane("asker-pane", &workspace, body);

    let pick = next_requested(&window, "Deploy now?");
    assert_eq!(pick["spec"]["kind"], "pick");
    assert_eq!(pick["spec"]["items"], json!(["yes", "no"]));
    assert_eq!(pick["origin"]["kind"], "agent", "{pick}");
    assert_eq!(pick["origin"]["agent"], "Claude Code", "{pick}");
    assert_eq!(pick["origin"]["session"], asker.to_string(), "{pick}");
    instance.reply(&pick, json!("yes"));
    let text = instance.until(&asker, "rc_pick=");
    assert_eq!(code(&text, "rc_pick"), Some(0), "{text}");
    assert!(text.lines().any(|line| line == "yes"), "{text}");

    let input = next_requested(&window, "Branch name?");
    assert_eq!(input["spec"]["kind"], "input");
    instance.reply(&input, json!("feature/relay"));
    let text = instance.until(&asker, "rc_input=");
    assert_eq!(code(&text, "rc_input"), Some(0), "{text}");
    assert!(text.lines().any(|line| line == "feature/relay"), "{text}");

    let later = next_requested(&window, "Later?");
    let text = instance.until(&asker, "rc_pending=");
    assert_eq!(code(&text, "rc_pending"), Some(4), "{text}");
    assert!(
        text.contains(&format!("left:pending {} ", later["id"])),
        "{text}"
    );

    let intruder = instance.agent_pane(
        "intruder-pane",
        &workspace,
        &format!(
            "paneflow ask --resume {} --timeout 1s\necho \"rc_foreign=$?\"",
            later["id"]
        ),
    );
    let refused = instance.until(&intruder, "rc_foreign=");
    assert_eq!(code(&refused, "rc_foreign"), Some(1), "{refused}");
    assert!(
        unwrapped(&refused).contains(&format!("no prompt with id {}", later["id"])),
        "{refused}"
    );

    instance.reply(&later, json!("tomorrow"));
    let text = instance.until(&asker, "asker-done");
    assert_eq!(code(&text, "rc_resume"), Some(0), "{text}");
    assert!(
        after(&text, "rc_pending=")
            .lines()
            .any(|line| line == "tomorrow"),
        "{text}"
    );

    let text = instance.until(&lingering, "rc_default=");
    assert_eq!(code(&text, "rc_default"), Some(4), "{text}");
    assert!(
        text.lines().any(|line| line.starts_with("pending ")),
        "{text}"
    );

    let burst = instance.agent_pane(
        "burst-pane",
        &workspace,
        "for n in 1 2 3 4 5 6 7 8; do ( out=$(paneflow ask \"burst $n\" --timeout 0s); echo \"burst:$out rc=$?\" ) & done\nwait\necho burst-done",
    );
    let text = instance.until(&burst, "burst-done");
    let limited = text.matches("burst:rate_limited rc=1").count();
    assert!(limited >= 1, "{text}");
    assert_eq!(
        limited + text.matches("rc=4").count(),
        8,
        "every ask is either pending or rate limited: {text}"
    );

    instance.stop();
}

#[test]
fn ask_with_no_window_or_a_bad_flag_exits_1() {
    let home = tempfile::tempdir().unwrap();
    let output = outside(home.path(), &["ask", "Which?", "--multiple"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("--option"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let mut instance = Instance::open(true);
    let pane = instance.pane(
        "unseen-pane",
        &WorkspaceId::new(),
        "paneflow ask 'Anyone?'\necho \"rc_unseen=$?\"",
    );
    let text = instance.until(&pane, "rc_unseen=");
    assert_eq!(code(&text, "rc_unseen"), Some(1), "{text}");
    assert!(
        text.contains("no Paneflow window can show the question"),
        "{text}"
    );
    instance.stop();
}

#[test]
fn do_wait_hands_back_a_run_id_and_resume_prints_the_result() {
    let mut instance = Instance::open(true);
    let body = "for _ in $(seq 1 200); do paneflow actions 2>/dev/null | grep -q quick && break; sleep 0.1; done\n\
                paneflow do quick --wait 10s\necho \"rc_quick=$?\"\n\
                sleep 1.2\n\
                out=$(paneflow do slow --wait 100ms); rc=$?\necho \"left:$out rc_running=$rc\"\n\
                paneflow do --resume \"${out#running }\"\necho \"rc_resume=$?\"\n\
                sleep 1.2\n\
                paneflow do slow --wait 60s\necho \"rc_long=$?\"\n\
                paneflow do secret --wait 1s\necho \"rc_secret_wait=$?\"\n\
                paneflow do secret\necho \"rc_secret=$?\"\n\
                paneflow do --resume no-such-run --wait 1s\necho \"rc_unknown=$?\"\n\
                sleep 1.2\n\
                paneflow do quick\necho \"rc_plain=$?\"\n\
                echo runner-done";
    let runner = instance.agent_pane("runner-pane", &WorkspaceId::new(), body);
    let text = instance.until(&runner, "runner-done");

    assert_eq!(code(&text, "rc_quick"), Some(0), "{text}");
    assert!(text.contains("{\"done\":true}"), "{text}");
    assert_eq!(code(&text, "rc_running"), Some(4), "{text}");
    assert!(text.contains("left:running "), "{text}");
    assert_eq!(code(&text, "rc_resume"), Some(0), "{text}");
    assert!(
        after(&text, "rc_running=").lines().nth(1) == Some("\"slept\""),
        "{text}"
    );
    assert_eq!(code(&text, "rc_long"), Some(0), "{text}");
    assert!(after(&text, "rc_resume=").contains("\"slept\""), "{text}");
    assert_eq!(code(&text, "rc_secret_wait"), Some(1), "{text}");
    assert_eq!(code(&text, "rc_secret"), Some(1), "{text}");
    let with_wait = after(&text, "rc_long=")
        .lines()
        .nth(1)
        .unwrap_or_default()
        .to_string();
    let without = after(&text, "rc_secret_wait=")
        .lines()
        .nth(1)
        .unwrap_or_default()
        .to_string();
    assert!(with_wait.contains("no action named 'secret'"), "{text}");
    assert_eq!(with_wait, without, "{text}");
    assert_eq!(code(&text, "rc_unknown"), Some(1), "{text}");
    assert!(after(&text, "rc_secret=").contains("no-such-run"), "{text}");
    assert_eq!(code(&text, "rc_plain"), Some(0), "{text}");
    assert!(
        after(&text, "rc_unknown=").contains("{\"done\":true}"),
        "{text}"
    );

    instance.stop();
}
