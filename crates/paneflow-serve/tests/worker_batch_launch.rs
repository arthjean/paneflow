#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result
)]

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use paneflow_api::methods::events::PublishedEvent;
use paneflow_api::methods::layout::HOST_UNREACHABLE;
use paneflow_config::schema::SessionId;
use paneflow_host::protocol::{ClientHello, METHOD_AGENT_EVENT};
use paneflow_host::{CreateSession, HostClient, HostTimings, ServerHandle, SessionHost};
use paneflow_serve::launcher::{HostStarter, LaunchError, SessionLink, SessionStarter};
use paneflow_serve::layout_authority::{ConnectionId, PLACEHOLDER_FLOOR};
use paneflow_serve::server::Worker;
use serde_json::{Value, json};

use crate::support::{self, Client};

const PATIENCE: Duration = Duration::from_secs(30);
const TIME_TO_OVERTAKE: Duration = Duration::from_millis(500);
const WORKSPACE: u64 = 10;
const TAB: u64 = 11;
const PANE: u64 = 12;

enum Moment {
    Ordinary,
    Before(Box<dyn FnOnce() + Send>),
    LostReply,
}

type Moments = Arc<Mutex<VecDeque<Moment>>>;

struct StagedStarter {
    host: Arc<dyn SessionStarter>,
    moments: Moments,
}

struct StagedLink {
    host: Box<dyn SessionLink>,
    moments: Moments,
}

impl SessionStarter for StagedStarter {
    fn connect(&self) -> Result<Box<dyn SessionLink>, LaunchError> {
        Ok(Box::new(StagedLink {
            host: self.host.connect()?,
            moments: Arc::clone(&self.moments),
        }))
    }
}

impl SessionLink for StagedLink {
    fn exists(&mut self, session: &SessionId) -> Result<bool, LaunchError> {
        self.host.exists(session)
    }

    fn create(&mut self, request: &CreateSession) -> Result<(), LaunchError> {
        let moment = self.moments.lock().unwrap().pop_front();
        match moment.unwrap_or(Moment::Ordinary) {
            Moment::Ordinary => self.host.create(request),
            Moment::Before(act) => {
                act();
                self.host.create(request)
            }
            Moment::LostReply => {
                self.host.create(request)?;
                Err(LaunchError::Unreachable("the reply was lost".to_string()))
            }
        }
    }
}

struct Stage {
    home: tempfile::TempDir,
    moments: Moments,
    worker: Option<support::Server>,
    listener: Option<ServerHandle>,
}

impl Stage {
    fn open() -> Self {
        let home = tempfile::tempdir().unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        std::fs::write(
            home.path().join("paneflow.json"),
            serde_json::to_vec(&json!({
                "default_shell": shell,
                "shell_integration": false,
                "ipc": {"orchestration": true, "scripting": true},
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            home.path().join("session.json"),
            serde_json::to_vec(&json!({
                "version": paneflow_config::schema::SESSION_SCHEMA_VERSION,
                "active_workspace": 0,
                "workspaces": [{
                    "layout_id": WORKSPACE, "title": "alpha", "cwd": home.path(), "active_tab": 0,
                    "tabs": [{
                        "title": "shell",
                        "layout": {"type": "pane", "surfaces": [{"type": "terminal"}]},
                        "layout_ids": {"tab": TAB, "panes": [PANE], "surfaces": [[13]]},
                    }],
                }],
                "next_layout_id": 20,
                "layout_revision": 1,
            }))
            .unwrap(),
        )
        .unwrap();
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let host = SessionHost::open(home.path(), &endpoint, HostTimings::default()).unwrap();
        let listener = ServerHandle::spawn(Arc::clone(&host), endpoint).unwrap();
        let moments = Moments::default();
        let starter = StagedStarter {
            host: HostStarter::shared(paneflow_serve::core::Core::new(Arc::clone(&host))),
            moments: Arc::clone(&moments),
        };
        let worker = support::install(
            &host,
            paneflow_serve::Launching {
                starter: Some(Arc::new(starter)),
                ..Default::default()
            },
        )
        .unwrap();
        Self {
            home,
            moments,
            worker: Some(worker),
            listener: Some(listener),
        }
    }

    fn endpoint(&self) -> PathBuf {
        paneflow_home::host_endpoint_path(self.home.path())
    }

    fn client(&self) -> Client {
        Client::connect(&self.endpoint(), "batch-launch-test").unwrap()
    }

    fn worker(&self) -> Arc<Worker> {
        Arc::clone(self.worker.as_ref().unwrap().worker())
    }

    fn stage(&self, moments: impl IntoIterator<Item = Moment>) {
        self.moments.lock().unwrap().extend(moments);
    }

    fn all_moments_happened(&self) -> bool {
        self.moments.lock().unwrap().is_empty()
    }

    fn host(&self) -> HostClient {
        HostClient::connect(&self.endpoint(), &ClientHello::control("batch-launch-test")).unwrap()
    }

    fn sessions(&self) -> BTreeSet<String> {
        self.host()
            .list(None)
            .unwrap()
            .into_iter()
            .map(|row| row.session.to_string())
            .collect()
    }

    fn wait_until_only_these_sessions_exist(&self, expected: &BTreeSet<String>) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let known = self.sessions();
            if known == *expected {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the host holds {known:?}, the layout shows {expected:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn assert_ran_once(&self, session: &str, marker: &str) {
        let session: SessionId = session.parse().unwrap();
        let mut host = self.host();
        wait_until_printed(&mut host, &session, marker);
        let generation = host.inspect(&session).unwrap().manifest.generation;
        host.input(
            &session,
            generation,
            format!("{}\r", printing("probe")).as_bytes(),
        )
        .unwrap();
        let text = wait_until_printed(&mut host, &session, "probe");
        assert_eq!(times_printed(&text, marker), 1, "{marker}: {text}");
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if let Ok(mut host) = HostClient::connect(
            &self.endpoint(),
            &ClientHello::control("batch-launch-cleanup"),
        ) {
            for row in host.list(None).unwrap_or_default() {
                let _ = host.stop(&row.session, None);
            }
        }
        drop(self.worker.take());
        if let Some(listener) = self.listener.take() {
            let _ = listener.stop();
        }
    }
}

fn printing(marker: &str) -> String {
    if cfg!(windows) {
        format!("echo pf-^{marker}")
    } else {
        format!("echo pf-\"\"{marker}")
    }
}

fn times_printed(screen: &str, marker: &str) -> usize {
    let printed = format!("pf-{marker}");
    screen
        .lines()
        .filter(|line| line.trim_end() == printed)
        .count()
}

fn wait_until_printed(host: &mut HostClient, session: &SessionId, marker: &str) -> String {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let text = host
            .text(session)
            .map(|reply| reply.text)
            .unwrap_or_default();
        if times_printed(&text, marker) > 0 {
            return text;
        }
        assert!(
            Instant::now() < deadline,
            "the terminal never printed {marker}: {text:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn terminals(node: &Value, found: &mut Vec<(u64, Option<String>)>) {
    for surface in node["surfaces"].as_array().into_iter().flatten() {
        found.push((
            surface["id"].as_u64().unwrap(),
            surface["definition"]["session"]
                .as_str()
                .map(str::to_string),
        ));
    }
    for child in node["children"].as_array().into_iter().flatten() {
        terminals(&child["node"], found);
    }
}

fn shown_terminals(view: &Value) -> Vec<(u64, Option<String>)> {
    let mut found = Vec::new();
    for workspace in view["view"]["state"]["workspaces"].as_array().unwrap() {
        for tab in workspace["tabs"].as_array().unwrap() {
            terminals(&tab["root"], &mut found);
        }
    }
    found
}

fn layout(client: &mut Client) -> Vec<(u64, Option<String>)> {
    shown_terminals(&client.request("layout.view", json!({})).unwrap())
}

fn workspace_extras(client: &mut Client, workspace: u64) -> Value {
    let view = client.request("layout.view", json!({})).unwrap();
    view["view"]["state"]["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|known| known["id"] == workspace)
        .map(|known| known["extras"].clone())
        .unwrap_or_else(|| panic!("workspace {workspace} is not in {view}"))
}

fn bound(shown: &[(u64, Option<String>)]) -> BTreeSet<String> {
    shown
        .iter()
        .filter_map(|(_, session)| session.clone())
        .collect()
}

fn session_of(shown: &[(u64, Option<String>)], surface: u64) -> String {
    shown
        .iter()
        .find(|(id, _)| *id == surface)
        .and_then(|(_, session)| session.clone())
        .unwrap_or_else(|| panic!("terminal {surface} shows no session: {shown:?}"))
}

fn a_window_connects_and_starts_every_terminal_without_a_session(endpoint: &Path) {
    let mut window = Client::window(endpoint, "batch-launch-window").unwrap();
    let attached = window
        .request("layout.attach", json!({"client": "window"}))
        .unwrap();
    for (surface, session) in shown_terminals(&attached) {
        if session.is_some() {
            continue;
        }
        let own = SessionId::new();
        let bind = json!({"op": "bind_session", "surface": surface, "session": own});
        window
            .request("layout.apply", json!({"ops": [bind]}))
            .unwrap();
        window
            .request(
                "layout.launch",
                json!({"surface_id": surface, "session": own}),
            )
            .unwrap();
    }
}

fn window_connects(stage: &Stage) -> Moment {
    let endpoint = stage.endpoint();
    Moment::Before(Box::new(move || {
        a_window_connects_and_starts_every_terminal_without_a_session(&endpoint);
    }))
}

fn another_client_applies(stage: &Stage, op: Value) -> Moment {
    let endpoint = stage.endpoint();
    Moment::Before(Box::new(move || {
        Client::connect(&endpoint, "batch-launch-other")
            .unwrap()
            .request("layout.apply", json!({"ops": [op]}))
            .unwrap();
    }))
}

fn another_client_closes(stage: &Stage, pane: u64) -> Moment {
    another_client_applies(
        stage,
        json!({"op": "close_pane", "pane": pane, "keep_undo": false}),
    )
}

fn next_frame(follower: &mut Client, what: &str, wanted: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + PATIENCE;
    while Instant::now() < deadline {
        let frame = follower
            .frame(PATIENCE)
            .unwrap_or_else(|error| panic!("the stream ended before {what}: {error}"));
        if wanted(&frame) {
            return frame;
        }
    }
    panic!("{what} never arrived");
}

fn the_running_session_reports_prompts(stage: &Stage, prompts: &'static [u64]) -> Moment {
    let endpoint = stage.endpoint();
    Moment::Before(Box::new(move || {
        let mut published = Client::connect(&endpoint, "batch-launch-reports").unwrap();
        published.request("agent.follow", json!({})).unwrap();
        let mut host =
            HostClient::connect(&endpoint, &ClientHello::control("batch-launch-agent")).unwrap();
        let running = host.list(None).unwrap();
        assert_eq!(running.len(), 1, "only the first terminal runs");
        for emitted_at_ms in prompts {
            host.call(
                METHOD_AGENT_EVENT,
                json!({
                    "session": running[0].session,
                    "kind": "ai.prompt_submit",
                    "tool": "claude",
                    "emitted_at_ms": emitted_at_ms,
                    "runtime_generation": running[0].generation,
                    "hook_payload": {"hook_event_name": "UserPromptSubmit"},
                }),
            )
            .unwrap();
            next_frame(&mut published, "the report", |frame| {
                frame["emitted_at_ms"] == *emitted_at_ms
            });
        }
    }))
}

fn terminal(id: u64, marker: &str) -> Value {
    json!({"id": id, "definition": {"surface_type": "terminal", "command": printing(marker)}})
}

fn split(target: u64, pane: u64, marker: &str) -> Value {
    json!({"op": "split", "target": target, "direction": "horizontal", "edge": "after",
        "focus": false,
        "pane": {"id": pane, "active": 0, "surfaces": [terminal(pane + 1, marker)]}})
}

fn new_workspace(id: u64, marker: &str) -> Value {
    json!({"op": "create_workspace", "select": false, "workspace": {
        "id": id, "title": "beta", "cwd": std::env::temp_dir(),
        "custom_buttons": [], "managed_worktrees": [], "active_tab": 0,
        "tabs": [{"id": id + 1, "root": {"kind": "pane", "id": id + 2, "active": 0,
            "surfaces": [terminal(id + 3, marker)]}}]}})
}

fn placeholder(offset: u64) -> u64 {
    PLACEHOLDER_FLOOR + offset
}

fn assigned(ids: &Value, offset: u64) -> u64 {
    ids[placeholder(offset).to_string()]
        .as_u64()
        .unwrap_or_else(|| panic!("no id for placeholder {offset}: {ids}"))
}

fn log_once_the_worker_tried_to_publish_its_reports(
    worker: &Arc<Worker>,
    events: &[PublishedEvent],
) {
    let (published, attempt) = std::sync::mpsc::channel();
    let pump = Arc::clone(worker);
    std::thread::spawn(move || {
        pump.absorb_state_events();
        let _ = published.send(());
    });
    let _ = attempt.recv_timeout(TIME_TO_OVERTAKE);
    worker.append_layout_events(events.to_vec());
}

fn assert_the_surface_is_announced_before_its_report(follower: &mut Client, surface: u64) {
    let first = next_frame(follower, "an event of the first terminal", |event| {
        event["surface_id"] == surface && event["type"] != "layout.changed"
    });
    assert_eq!(first["type"], "surface.created", "{first}");
    next_frame(follower, "its report", |event| {
        event["type"] == "agent.projection" && event["surface_id"] == surface
    });
}

#[test]
fn a_window_that_connects_while_a_batch_starts_takes_none_of_its_terminals() {
    let stage = Stage::open();
    let mut cli = stage.client();
    stage.stage([window_connects(&stage)]);

    let applied = cli
        .request(
            "layout.apply",
            json!({"ops": [
                split(PANE, placeholder(0), "first"),
                split(placeholder(0), placeholder(10), "second"),
                new_workspace(placeholder(20), "third"),
            ]}),
        )
        .expect("the window takes no terminal of the batch");

    assert!(stage.all_moments_happened());
    let shown = layout(&mut cli);
    assert_eq!(shown.len(), 4, "{shown:?}");
    for (offset, marker) in [(1, "first"), (11, "second"), (23, "third")] {
        let session = session_of(&shown, assigned(&applied["ids"], offset));
        stage.assert_ran_once(&session, marker);
    }
    stage.wait_until_only_these_sessions_exist(&bound(&shown));
}

#[test]
fn a_batch_refused_once_its_terminals_run_leaves_no_session() {
    let stage = Stage::open();
    let mut cli = stage.client();
    stage.stage([
        Moment::Ordinary,
        another_client_closes(&stage, PANE),
        Moment::Ordinary,
    ]);

    let refused = cli
        .call(
            "layout.apply",
            json!({"ops": [
                new_workspace(placeholder(20), "first"),
                split(PANE, placeholder(0), "second"),
                split(placeholder(0), placeholder(10), "third"),
            ]}),
            PATIENCE,
        )
        .expect_err("the pane to split is gone");

    assert_eq!(refused["data"]["reason"], "not_found", "{refused}");
    assert!(stage.all_moments_happened());
    assert_eq!(layout(&mut cli), [], "a refused batch changes nothing");
    stage.wait_until_only_these_sessions_exist(&BTreeSet::new());
}

#[test]
fn a_batch_names_the_terminal_that_did_not_start_and_runs_the_others() {
    let stage = Stage::open();
    let mut cli = stage.client();
    stage.stage([Moment::Ordinary, Moment::LostReply]);

    let incomplete = cli
        .call(
            "layout.apply",
            json!({"ops": [
                split(PANE, placeholder(0), "first"),
                split(placeholder(0), placeholder(10), "second"),
                split(placeholder(10), placeholder(20), "third"),
            ]}),
            PATIENCE,
        )
        .expect_err("the caller learns that a terminal did not start");

    let ids = &incomplete["data"]["ids"];
    let missing = assigned(ids, 11);
    assert_eq!(incomplete["data"]["reason"], HOST_UNREACHABLE);
    assert_eq!(incomplete["data"]["surface_ids"], json!([missing]));
    let message = incomplete["message"].as_str().unwrap();
    assert!(
        message.contains(&format!("terminal {missing} did not start"))
            && message.contains("the reply was lost"),
        "{message}"
    );
    let shown = layout(&mut cli);
    assert!(
        shown.contains(&(missing, None)),
        "the terminal keeps its place without a session: {shown:?}"
    );
    for (offset, marker) in [(1, "first"), (21, "third")] {
        stage.assert_ran_once(&session_of(&shown, assigned(ids, offset)), marker);
    }
    stage.wait_until_only_these_sessions_exist(&bound(&shown));
}

#[test]
fn a_restored_layout_that_needs_one_more_terminal_starts_it_before_a_window_sees_it() {
    let stage = Stage::open();
    let mut cli = stage.client();
    let applied = cli
        .request(
            "layout.apply",
            json!({"ops": [split(PANE, placeholder(0), "closed")]}),
        )
        .unwrap();
    let reused = assigned(&applied["ids"], 0);
    stage.stage([
        another_client_closes(&stage, reused),
        window_connects(&stage),
    ]);
    let pane = |marker: &str| json!({"type": "pane", "surfaces": [{"type": "terminal", "command": printing(marker)}]});

    cli.request(
        "workspace.restore_layout",
        json!({"layout": {"type": "split", "direction": "vertical",
            "children": [pane("kept"), pane("late"), pane("ahead")]}}),
    )
    .expect("the window takes no terminal of the restored layout");

    assert!(stage.all_moments_happened());
    let shown = layout(&mut cli);
    assert_eq!(shown.len(), 3, "{shown:?}");
    for ((surface, _), marker) in shown[1..].iter().zip(["late", "ahead"]) {
        stage.assert_ran_once(&session_of(&shown, *surface), marker);
    }
    stage.wait_until_only_these_sessions_exist(&bound(&shown));
}

#[test]
fn a_report_made_while_the_other_terminals_start_reaches_a_workspace_follower_with_its_surface() {
    const PROMPTS: &[u64] = &[1_000, 2_000];
    let stage = Stage::open();
    let mut cli = stage.client();
    let mut follower = stage.client();
    follower
        .request("events.follow", json!({"workspace_id": WORKSPACE}))
        .unwrap();
    stage.stage([
        Moment::Ordinary,
        the_running_session_reports_prompts(&stage, PROMPTS),
    ]);

    let applied = cli
        .request(
            "layout.apply",
            json!({"ops": [
                split(PANE, placeholder(0), "first"),
                split(placeholder(0), placeholder(10), "second"),
            ]}),
        )
        .unwrap();

    assert!(stage.all_moments_happened());
    let surface = assigned(&applied["ids"], 1);
    let session = session_of(&layout(&mut cli), surface);
    next_frame(&mut follower, "the new terminal", |event| {
        event["type"] == "surface.created" && event["surface_id"] == surface
    });
    for emitted_at_ms in PROMPTS {
        let report = next_frame(&mut follower, "the report of the first terminal", |event| {
            event["type"] == "agent.projection" && event["data"]["emitted_at_ms"].is_u64()
        });
        assert_eq!(report["data"]["emitted_at_ms"], *emitted_at_ms, "{report}");
        assert_eq!(report["session"], session, "{report}");
        assert_eq!(report["surface_id"], surface, "{report}");
    }
}

#[test]
fn a_batch_announces_its_terminals_before_the_reports_held_for_them() {
    let stage = Stage::open();
    let worker = stage.worker();
    let mut follower = stage.client();
    follower
        .request("events.follow", json!({"workspace_id": WORKSPACE}))
        .unwrap();
    stage.stage([
        Moment::Ordinary,
        the_running_session_reports_prompts(&stage, &[1_000]),
    ]);

    let outcome = worker
        .layout
        .apply_batch(
            ConnectionId::INTERNAL,
            vec![
                split(PANE, placeholder(0), "first"),
                split(placeholder(0), placeholder(10), "second"),
            ],
            0,
            true,
            &|events| log_once_the_worker_tried_to_publish_its_reports(&worker, events),
        )
        .unwrap();

    assert!(stage.all_moments_happened());
    let surface = outcome.ids[&placeholder(1).to_string()];
    assert_the_surface_is_announced_before_its_report(&mut follower, surface);
}

#[test]
fn a_single_op_announces_its_terminals_before_the_reports_held_for_them() {
    let stage = Stage::open();
    let worker = stage.worker();
    let mut follower = stage.client();
    follower
        .request("events.follow", json!({"workspace_id": WORKSPACE}))
        .unwrap();
    stage.stage([
        Moment::Ordinary,
        the_running_session_reports_prompts(&stage, &[1_000]),
    ]);
    let [pane, first, second] = std::array::from_fn(|_| worker.layout.reserve_id());

    worker
        .layout
        .apply(
            ConnectionId::INTERNAL,
            json!({"op": "split", "target": PANE, "direction": "horizontal", "edge": "after",
                "focus": false, "pane": {"id": pane, "active": 0,
                    "surfaces": [terminal(first, "first"), terminal(second, "second")]}}),
            None,
            0,
            true,
            &|events| log_once_the_worker_tried_to_publish_its_reports(&worker, events),
        )
        .unwrap();

    assert!(stage.all_moments_happened());
    assert_the_surface_is_announced_before_its_report(&mut follower, first);
}

#[test]
fn terminals_whose_tab_moves_while_they_start_belong_to_the_workspace_that_shows_them() {
    let stage = Stage::open();
    let mut cli = stage.client();
    let beta = cli
        .request(
            "layout.apply",
            json!({"ops": [new_workspace(placeholder(0), "beta")]}),
        )
        .unwrap();
    let beta = assigned(&beta["ids"], 0);
    let owner = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6";
    let mut extras = workspace_extras(&mut cli, beta);
    extras["durable_id"] = json!(owner);
    cli.request(
        "layout.apply",
        json!({"ops": [{"op": "update_workspace", "workspace": beta, "space": null,
            "extras": extras, "tabs": []}]}),
    )
    .unwrap();
    stage.stage([
        Moment::Ordinary,
        another_client_applies(
            &stage,
            json!({"op": "move_tab", "tab": TAB, "workspace": beta, "index": null}),
        ),
    ]);

    let applied = cli
        .request(
            "layout.apply",
            json!({"ops": [
                split(PANE, placeholder(0), "first"),
                split(placeholder(0), placeholder(10), "second"),
            ]}),
        )
        .unwrap();

    assert!(stage.all_moments_happened());
    let shown = layout(&mut cli);
    let mut host = stage.host();
    for offset in [1, 11] {
        let session: SessionId = session_of(&shown, assigned(&applied["ids"], offset))
            .parse()
            .unwrap();
        let deadline = Instant::now() + PATIENCE;
        loop {
            let workspace = host.inspect(&session).unwrap().manifest.workspace;
            if workspace.as_ref().is_some_and(|id| id.as_str() == owner) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "terminal {offset} still belongs to {workspace:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
