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
use paneflow_host::host::CreatedSession;
use paneflow_host::protocol::{ClientHello, METHOD_AGENT_EVENT};
use paneflow_host::{
    CreateSession, HostClient, HostError, HostTimings, ServerHandle, SessionHost, SessionSummary,
};
use paneflow_layout::SurfaceId;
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

    fn create(
        &mut self,
        request: &CreateSession,
        drawn: Option<paneflow_host::drawn::DrawnProgram>,
    ) -> Result<Option<CreatedSession>, LaunchError> {
        let moment = self.moments.lock().unwrap().pop_front();
        match moment.unwrap_or(Moment::Ordinary) {
            Moment::Ordinary => self.host.create(request, drawn),
            Moment::Before(act) => {
                act();
                self.host.create(request, drawn)
            }
            Moment::LostReply => {
                self.host.create(request, drawn)?;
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
    let grouped = node["panes"].as_array().into_iter().flatten();
    for surface in grouped.chain([node]).filter_map(|pane| pane.get("surface")) {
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
    another_client_applies(stage, json!({"op": "close_pane", "pane": pane}))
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

const SURFACE: u64 = 13;

fn shell_in(stage: &Stage, session: &SessionId) -> CreateSession {
    let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    CreateSession {
        session: Some(session.clone()),
        shell: Some(shell.to_string()),
        cwd: Some(stage.home.path().display().to_string()),
        ..CreateSession::default()
    }
}

fn replace(
    stage: &Stage,
    session: &SessionId,
    after: impl Fn(),
) -> Result<SessionSummary, HostError> {
    let worker = stage.worker();
    worker.layout.start_in_surface(
        SurfaceId(SURFACE),
        session,
        &mut || {
            let started = worker.core.host().create(shell_in(stage, session));
            after();
            started
        },
        &|_| {},
    )
}

fn sweep(stage: &Stage) -> Vec<String> {
    let mut window = Client::window(&stage.endpoint(), "batch-launch-sweep").unwrap();
    let swept = window
        .request("layout.sweep", json!({"live": true}))
        .unwrap();
    serde_json::from_value(swept["stopped"].clone()).unwrap()
}

#[test]
fn a_program_that_replaces_another_is_never_swept_while_it_starts() {
    let stage = Stage::open();
    let session = SessionId::new();
    let started = replace(&stage, &session, || {
        assert_eq!(sweep(&stage), Vec::<String>::new())
    })
    .expect("the program starts");
    assert_eq!(started.manifest.session, session);
    let shown = layout(&mut stage.client());
    assert_eq!(session_of(&shown, SURFACE), session.to_string());
    assert_eq!(sweep(&stage), Vec::<String>::new());
    assert!(stage.host().inspect(&session).unwrap().live);
}

#[test]
fn a_program_whose_surface_closes_while_it_starts_does_not_keep_running() {
    let stage = Stage::open();
    let session = SessionId::new();
    let endpoint = stage.endpoint();
    let refused = replace(&stage, &session, || {
        Client::connect(&endpoint, "batch-launch-other")
            .unwrap()
            .request(
                "layout.apply",
                json!({"ops": [{"op": "close_pane", "pane": PANE}]}),
            )
            .unwrap();
    });
    assert!(
        matches!(refused, Err(HostError::SurfaceGone(SURFACE))),
        "{refused:?}"
    );
    stage.wait_until_only_these_sessions_exist(&BTreeSet::new());
}

#[test]
fn a_program_whose_surface_took_another_while_it_starts_does_not_keep_running() {
    let stage = Stage::open();
    let winner = SessionId::new();
    stage
        .worker()
        .core
        .host()
        .create(shell_in(&stage, &winner))
        .unwrap();
    let endpoint = stage.endpoint();
    let refused = replace(&stage, &SessionId::new(), || {
        let bind = json!({"op": "bind_session", "surface": SURFACE, "session": winner});
        Client::connect(&endpoint, "batch-launch-other")
            .unwrap()
            .request("layout.apply", json!({"ops": [bind]}))
            .unwrap();
    });
    assert!(
        matches!(&refused, Err(HostError::SurfaceTaken { session, .. }) if *session == winner),
        "{refused:?}"
    );
    stage.wait_until_only_these_sessions_exist(&BTreeSet::from([winner.to_string()]));
}

#[test]
fn a_program_that_cannot_start_leaves_the_surface_as_it_was() {
    let stage = Stage::open();
    let failed = stage.worker().layout.start_in_surface(
        SurfaceId(SURFACE),
        &SessionId::new(),
        &mut || Err(HostError::ShuttingDown),
        &|_| {},
    );
    assert!(matches!(failed, Err(HostError::ShuttingDown)), "{failed:?}");
    assert_eq!(layout(&mut stage.client()), [(SURFACE, None)]);
    let session = SessionId::new();
    replace(&stage, &session, || {}).expect("a later start is accepted");
}

#[test]
fn a_program_that_failed_to_start_is_the_one_its_surface_restarts() {
    let stage = Stage::open();
    let shell = stage.home.path().join("shell.exe");
    std::fs::write(&shell, "not a program").unwrap();
    let session = SessionId::new();
    let worker = stage.worker();
    let failed = worker.layout.start_in_surface(
        SurfaceId(SURFACE),
        &session,
        &mut || {
            worker.core.host().create(CreateSession {
                shell: Some(shell.display().to_string()),
                ..shell_in(&stage, &session)
            })
        },
        &|_| {},
    );
    assert!(
        matches!(failed, Err(HostError::SpawnFailed { .. })),
        "{failed:?}"
    );
    let shown = layout(&mut stage.client());
    assert_eq!(session_of(&shown, SURFACE), session.to_string());

    let retried = SessionId::new();
    replace(&stage, &retried, || {}).expect("another session may take a surface that runs nothing");
    let shown = layout(&mut stage.client());
    assert_eq!(session_of(&shown, SURFACE), retried.to_string());
}

#[test]
fn a_program_still_starting_when_the_host_answers_is_in_the_layout() {
    let stage = Stage::open();
    let session = SessionId::new();
    let worker = stage.worker();
    let pending = worker.layout.start_in_surface(
        SurfaceId(SURFACE),
        &session,
        &mut || {
            let started = worker.core.host().create(shell_in(&stage, &session))?;
            Ok(paneflow_host::host::SessionSummary {
                pending_launch: true,
                ..started
            })
        },
        &|_| {},
    );
    assert!(
        pending
            .as_ref()
            .is_ok_and(|starting| starting.pending_launch && starting.manifest.session == session),
        "{pending:?}"
    );
    let shown = layout(&mut stage.client());
    assert_eq!(session_of(&shown, SURFACE), session.to_string());
    assert_eq!(sweep(&stage), Vec::<String>::new());
    assert!(stage.host().inspect(&session).unwrap().live);
}

fn ended_program_of_the_surface(stage: &Stage) -> SessionId {
    let session = SessionId::new();
    replace(stage, &session, || {}).unwrap();
    stage.host().stop(&session, None).unwrap();
    session
}

#[test]
fn a_restart_during_a_replacement_waits_for_it_then_shows_its_program() {
    let stage = Stage::open();
    let old = ended_program_of_the_surface(&stage);
    let new = SessionId::new();
    let restart = || {
        Client::window(&stage.endpoint(), "batch-launch-restart")
            .unwrap()
            .request(
                "session.restart",
                json!({"session": old, "surface_id": SURFACE}),
            )
            .unwrap_err()
            .to_string()
    };
    replace(&stage, &new, || {
        let refused = restart();
        assert!(
            refused.contains(new.as_str()) && refused.contains("still starting"),
            "{refused}"
        );
    })
    .expect("the replacement starts");
    let refused = restart();
    assert!(refused.contains(new.as_str()), "{refused}");
    let mut host = stage.host();
    assert!(host.inspect(&new).unwrap().live);
    assert!(host.inspect(&old).is_ok_and(|known| !known.live));
}

#[test]
fn a_replacement_after_a_restart_leaves_the_restarted_program_running() {
    let stage = Stage::open();
    let old = ended_program_of_the_surface(&stage);
    stage.host().restart(&old, None).unwrap();
    let refused = replace(&stage, &SessionId::new(), || {});
    assert!(
        matches!(&refused, Err(HostError::SurfaceTaken { session, .. }) if *session == old),
        "{refused:?}"
    );
    assert!(stage.host().inspect(&old).unwrap().live);
    let shown = layout(&mut stage.client());
    assert_eq!(session_of(&shown, SURFACE), old.to_string());
}

#[test]
fn a_session_another_surface_shows_is_not_given_to_a_second_one() {
    let stage = Stage::open();
    let applied = stage
        .client()
        .request(
            "layout.apply",
            json!({"ops": [split(PANE, placeholder(0), "beside")]}),
        )
        .unwrap();
    let beside = session_of(&layout(&mut stage.client()), assigned(&applied["ids"], 1));
    let refused = replace(&stage, &beside.parse().unwrap(), || {});
    assert!(
        matches!(refused, Err(HostError::InvalidRequest(_))),
        "{refused:?}"
    );
    assert!(stage.host().inspect(&beside.parse().unwrap()).unwrap().live);
}

#[test]
fn a_refused_restart_leaves_the_layout_as_it_was() {
    let stage = Stage::open();
    let earlier = SessionId::new();
    let mut host = stage.host();
    let first = host.create(&shell_in(&stage, &earlier)).unwrap();
    host.stop(&earlier, None).unwrap();
    let newer = ended_program_of_the_surface(&stage);
    let restart = |generation| {
        Client::window(&stage.endpoint(), "batch-launch-restart")
            .unwrap()
            .request(
                "session.restart",
                json!({"session": earlier, "surface_id": SURFACE, "generation": generation}),
            )
            .map_err(|error| error.to_string())
    };
    let known = first.manifest.generation;
    let refused = restart(known.next()).unwrap_err();
    assert!(refused.contains("generation"), "{refused}");
    let shown = layout(&mut stage.client());
    assert_eq!(session_of(&shown, SURFACE), newer.to_string());
    restart(known).unwrap();
    let shown = layout(&mut stage.client());
    assert_eq!(session_of(&shown, SURFACE), earlier.to_string());
}

#[cfg(windows)]
struct LeftRunning(paneflow_host::process::ProcessIdentity);

#[cfg(windows)]
impl LeftRunning {
    fn named_in(file: &Path) -> Self {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let named = std::fs::read_to_string(file)
                .ok()
                .and_then(|text| text.trim().parse().ok());
            if let Some(pid) = named {
                return Self(paneflow_host::process::ProcessIdentity::capture(pid));
            }
            assert!(Instant::now() < deadline, "{} never came", file.display());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_until_gone(&self) {
        let deadline = Instant::now() + PATIENCE;
        while self.0.is_provably_live() {
            assert!(Instant::now() < deadline, "{:?} still runs", self.0);
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[cfg(windows)]
impl Drop for LeftRunning {
    fn drop(&mut self) {
        if self.0.is_provably_live() {
            let _ = paneflow_host::process::terminate_windows_process_tree(
                self.0.pid,
                Instant::now() + PATIENCE,
            );
        }
    }
}

#[cfg(windows)]
#[test]
fn a_surface_keeps_a_session_whose_processes_may_still_run() {
    let stage = Stage::open();
    let session = SessionId::new();
    let worker = stage.worker();
    let folder = tempfile::tempdir().unwrap();
    let at = |name: &str| folder.path().join(name);
    std::fs::write(
        at("launcher.ps1"),
        "function Name-Process($id, $file) {\r\n\
             Set-Content \"$PSScriptRoot\\$file.part\" $id\r\n\
             Move-Item \"$PSScriptRoot\\$file.part\" \"$PSScriptRoot\\$file\"\r\n\
         }\r\n\
         Name-Process $PID 'launcher'\r\n\
         $tries = 0\r\n\
         while (-not (Test-Path \"$PSScriptRoot\\go\")) {\r\n\
             if (++$tries -gt 2400) { exit }\r\n\
             Start-Sleep -Milliseconds 50\r\n\
         }\r\n\
         $program = Start-Process ping -ArgumentList '-n 300 127.0.0.1' -WindowStyle Hidden -PassThru\r\n\
         Name-Process $program.Id 'program'\r\n",
    )
    .unwrap();
    std::fs::write(
        at("shell.ps1"),
        "Start-Process powershell.exe -WindowStyle Hidden -ArgumentList \
         '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', \"`\"$PSScriptRoot\\launcher.ps1`\"\"\r\n",
    )
    .unwrap();
    worker
        .layout
        .start_in_surface(
            SurfaceId(SURFACE),
            &session,
            &mut || {
                worker.core.host().create(CreateSession {
                    shell: Some("powershell.exe".into()),
                    args: ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]
                        .map(str::to_string)
                        .into_iter()
                        .chain([at("shell.ps1").display().to_string()])
                        .collect(),
                    ..shell_in(&stage, &session)
                })
            },
            &|_| {},
        )
        .unwrap();
    let mut host = stage.host();
    let launcher = LeftRunning::named_in(&at("launcher"));
    let deadline = Instant::now() + PATIENCE;
    loop {
        let known = host.inspect(&session).unwrap();
        if !known.live && known.descendants_unresolved > 0 {
            break;
        }
        assert!(Instant::now() < deadline, "the shell left no process");
        std::thread::sleep(Duration::from_millis(50));
    }
    std::fs::write(at("go"), "").unwrap();
    let program = LeftRunning::named_in(&at("program"));
    launcher.wait_until_gone();
    let watched_until = Instant::now() + TIME_TO_OVERTAKE * 8;
    while Instant::now() < watched_until {
        let known = host.inspect(&session).unwrap();
        assert!(program.0.is_provably_live());
        assert!(
            known.descendants_unresolved > 0,
            "the program the survivor started still runs: {known:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let refused = replace(&stage, &SessionId::new(), || {});
    assert!(
        matches!(&refused, Err(HostError::SurfaceTaken { session: shown, .. }) if *shown == session),
        "{refused:?}"
    );
    let shown = layout(&mut stage.client());
    assert_eq!(session_of(&shown, SURFACE), session.to_string());
    assert!(program.0.is_provably_live());
    host.stop(&session, None).unwrap();
    assert!(
        !program.0.is_provably_live(),
        "the program ends with its session"
    );
}
