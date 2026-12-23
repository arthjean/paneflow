#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result
)]

use crate::support;

use std::path::Path;
use std::sync::{Arc, Mutex};
#[cfg(unix)]
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;

use paneflow_api::methods::layout::{HOST_UNREACHABLE, LAUNCH_FAILED};
use paneflow_config::schema::{
    LayoutNode, SESSION_SCHEMA_VERSION, SessionId, SessionState, SurfaceDefinition, TabLayoutIds,
    TabSession, WorkspaceSession,
};
use paneflow_host::CreateSession;
use paneflow_host::host::CreatedSession;
use paneflow_serve::launcher::{LaunchError, SessionLink, SessionStarter};
use paneflow_serve::layout_authority::{ConnectionId, LayoutAuthority};
use serde_json::{Value, json};
use support::LaneClient;

#[cfg(unix)]
const SETTLE: Duration = Duration::from_secs(20);

#[derive(Default)]
struct Recorded {
    created: Vec<CreateSession>,
    refuse: Option<String>,
}

#[derive(Clone, Default)]
struct FakeStarter(Arc<Mutex<Recorded>>);

impl FakeStarter {
    fn refusing(message: &str) -> Self {
        let starter = Self::default();
        starter.0.lock().unwrap().refuse = Some(message.to_string());
        starter
    }

    fn created(&self) -> Vec<CreateSession> {
        self.0.lock().unwrap().created.clone()
    }
}

struct FakeLink(Arc<Mutex<Recorded>>);

struct Unreachable;

impl SessionStarter for Unreachable {
    fn connect(&self) -> Result<Box<dyn SessionLink>, LaunchError> {
        Err(LaunchError::Unreachable(
            "the host endpoint does not answer".to_string(),
        ))
    }
}

impl SessionStarter for FakeStarter {
    fn connect(&self) -> Result<Box<dyn SessionLink>, LaunchError> {
        Ok(Box::new(FakeLink(Arc::clone(&self.0))))
    }
}

impl SessionLink for FakeLink {
    fn exists(&mut self, session: &SessionId) -> Result<bool, LaunchError> {
        let recorded = self.0.lock().unwrap();
        Ok(recorded
            .created
            .iter()
            .any(|request| request.session.as_ref() == Some(session)))
    }

    fn create(&mut self, request: &CreateSession) -> Result<Option<CreatedSession>, LaunchError> {
        let mut recorded = self.0.lock().unwrap();
        if let Some(message) = &recorded.refuse {
            return Err(LaunchError::Refused(message.clone()));
        }
        recorded.created.push(request.clone());
        Ok(None)
    }
}

fn session_file(cwd: &Path) -> SessionState {
    SessionState {
        version: SESSION_SCHEMA_VERSION,
        active_workspace: 0,
        workspaces: vec![WorkspaceSession {
            id: None,
            layout_id: Some(10),
            title: "alpha".into(),
            cwd: cwd.display().to_string(),
            tabs: vec![TabSession {
                title: "shell".into(),
                layout: Some(LayoutNode::Pane {
                    surfaces: vec![SurfaceDefinition {
                        surface_type: Some("terminal".into()),
                        name: Some("a".into()),
                        focus: Some(true),
                        ..SurfaceDefinition::default()
                    }],
                }),
                layout_ids: Some(TabLayoutIds {
                    tab: 11,
                    panes: vec![12],
                    surfaces: vec![vec![13]],
                }),
                ..TabSession::default()
            }],
            detached: Vec::new(),
            active_tab: 0,
            legacy_layout: None,
            custom_buttons: Vec::new(),
            expanded_paths: Vec::new(),
            managed_worktrees: Vec::new(),
            sidebar_collapsed: false,
            muted: false,
            space: None,
        }],
        detached_panes: Vec::new(),
        active_space: None,
        next_layout_id: Some(20),
        layout_revision: Some(1),
    }
}

fn prepare_home(home: &Path, cwd: &Path) {
    std::fs::write(
        home.join("session.json"),
        serde_json::to_vec_pretty(&session_file(cwd)).unwrap(),
    )
    .unwrap();
}

fn split_op(pane: u64, surface: u64, definition: Value) -> Value {
    json!({
        "op": "split",
        "target": 12,
        "direction": "vertical",
        "edge": "after",
        "pane": {
            "id": pane,
            "surfaces": [{"id": surface, "definition": definition}],
            "active": 0
        },
        "focus": true
    })
}

fn terminal_definition() -> Value {
    json!({"surface_type": "terminal", "name": "b"})
}

fn surfaces(view: &Value) -> Vec<Value> {
    fn walk(node: &Value, found: &mut Vec<Value>) {
        match node["kind"].as_str() {
            Some("pane") => found.extend(node["surfaces"].as_array().unwrap().iter().cloned()),
            Some("split") => {
                for child in node["children"].as_array().unwrap() {
                    walk(&child["node"], found);
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    for ws in view["view"]["state"]["workspaces"].as_array().unwrap() {
        for tab in ws["tabs"].as_array().unwrap() {
            walk(&tab["root"], &mut found);
        }
    }
    found
}

fn session_of(view: &Value, surface: u64) -> Option<String> {
    surfaces(view)
        .into_iter()
        .find(|known| known["id"].as_u64() == Some(surface))
        .and_then(|known| known["definition"]["session"].as_str().map(str::to_owned))
}

fn open_worker(home: &Path, starter: &FakeStarter) -> support::Server {
    support::open_with(
        home,
        paneflow_serve::Launching {
            support: paneflow_serve::launcher::LaunchSupport::default(),
            starter: Some(Arc::new(starter.clone())),
            ..Default::default()
        },
    )
    .expect("the worker opens")
}

fn split_terminal(endpoint: &Path) -> (Value, Value, u64) {
    let mut cli = support::Client::connect(endpoint, "worker-launch-test").unwrap();
    let start = paneflow_serve::layout_authority::PLACEHOLDER_FLOOR;
    let applied = cli
        .request(
            "layout.apply",
            json!({"ops":[split_op(start,start+1,terminal_definition())]}),
        )
        .unwrap();
    let surface = applied["ids"][(start + 1).to_string()].as_u64().unwrap();
    assert!(surface < start);
    let view = cli.request("layout.view", json!({})).unwrap();
    (applied, view, surface)
}

#[test]
fn an_op_from_a_client_with_no_window_starts_its_terminal_and_binds_the_session() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    prepare_home(home.path(), cwd.path());
    let starter = FakeStarter::default();
    let worker = open_worker(home.path(), &starter);
    let (applied, view, surface) = split_terminal(&paneflow_home::host_endpoint_path(home.path()));
    let created = starter.created();
    assert_eq!(created.len(), 1, "one session for the one new terminal");
    let request = &created[0];
    assert_eq!(
        request.env.get("PANEFLOW_SURFACE_ID").map(String::as_str),
        Some(surface.to_string().as_str())
    );
    assert_eq!(request.cwd.as_deref(), Some(cwd.path().to_str().unwrap()));
    assert_eq!((request.cols, request.rows), (Some(120), Some(40)));
    assert_eq!(
        session_of(&view, surface),
        request.session.as_ref().map(ToString::to_string),
        "the worker applied bind_session with the session it created"
    );
    assert_eq!(view["revision"], applied["revision"]);
    worker.stop();
}

#[test]
fn a_batch_that_opens_then_detaches_launches_in_the_original_worktree() {
    let home = tempfile::tempdir().unwrap();
    let worktree = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let updated_cwd = worktree.path().join("updated");
    std::fs::create_dir(&updated_cwd).unwrap();
    prepare_home(home.path(), outside.path());
    let starter = FakeStarter::default();
    let worker = open_worker(home.path(), &starter);
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let mut cli = support::Client::connect(&endpoint, "detach-batch-test").unwrap();
    let tab = paneflow_serve::layout_authority::PLACEHOLDER_FLOOR;
    let pane = tab + 1;
    let surface = tab + 2;
    let outcome = cli
        .request(
            "layout.apply",
            json!({"ops": [
                {"op": "open_tab", "workspace": 10, "fill_empty_active": false, "tab": {
                    "id": tab, "worktree": worktree.path(), "root": {
                        "kind": "pane", "id": pane, "active": 0, "surfaces": [{
                            "id": surface, "definition": {"surface_type": "terminal", "cwd": outside.path()}
                        }]
                    }
                }},
                {"op": "detach_pane", "pane": pane},
                {"op": "update_surface", "surface": surface, "definition": {"cwd": updated_cwd}}
            ]}),
        )
        .unwrap();
    let inventory = cli
        .request("workspace.detached", json!({"workspace_id": 10}))
        .unwrap();
    let entry = &inventory["panes"][0];
    assert_eq!(entry["pane_id"], outcome["ids"][pane.to_string()]);
    assert_eq!(
        entry["surfaces"][0]["surface_id"],
        outcome["ids"][surface.to_string()]
    );
    let requests = starter.created();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(
        std::fs::canonicalize(request.cwd.as_ref().unwrap()).unwrap(),
        updated_cwd.canonicalize().unwrap()
    );
    assert_eq!(
        entry["surfaces"][0]["session"],
        request.session.as_ref().unwrap().as_str()
    );
    worker.stop();
}

#[test]
fn a_new_surface_that_names_a_live_session_shows_it_without_starting_another() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    prepare_home(home.path(), cwd.path());
    let starter = FakeStarter::default();
    let worker = open_worker(home.path(), &starter);
    let cli = LaneClient::historical(&worker);
    let start = cli.lease();
    cli.ok(
        "layout.apply",
        json!({"op": split_op(start, start + 1, terminal_definition()), "ids_from": start + 2}),
    );
    let live = session_of(&cli.ok("layout.view", json!({})), start + 1).expect("a bound session");

    let applied = cli.ok(
        "layout.apply",
        json!({
            "op": split_op(
                start + 10,
                start + 11,
                json!({"surface_type": "terminal", "session": live}),
            ),
            "ids_from": start + 12
        }),
    );

    assert_eq!(starter.created().len(), 1, "no second session is started");
    let view = cli.ok("layout.view", json!({}));
    assert_eq!(session_of(&view, start + 11), Some(live));
    assert_eq!(view["revision"], applied["revision"]);
    worker.stop();
}

#[test]
fn a_refused_create_keeps_the_surface_without_a_session_and_reports_the_host_message() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    prepare_home(home.path(), cwd.path());
    let starter = FakeStarter::refusing("the pty pool is exhausted");
    let worker = open_worker(home.path(), &starter);
    let cli = LaneClient::historical(&worker);
    let start = cli.lease();

    let error = cli
        .call(
            "layout.apply",
            json!({"op": split_op(start, start + 1, terminal_definition()), "ids_from": start + 2}),
        )
        .expect_err("the caller learns the launch failed");
    assert_eq!(error["data"]["reason"], LAUNCH_FAILED);
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("the pty pool is exhausted"),
        "{error}"
    );
    let view = cli.ok("layout.view", json!({}));
    assert!(
        surfaces(&view)
            .iter()
            .any(|known| known["id"].as_u64() == Some(start + 1)),
        "the surface stays in the layout"
    );
    assert_eq!(session_of(&view, start + 1), None);
    worker.stop();
}

#[test]
fn a_creating_op_with_the_host_unreachable_is_refused_and_leaves_the_model_unchanged() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    prepare_home(home.path(), cwd.path());
    let worker = support::open_with(
        home.path(),
        paneflow_serve::Launching {
            starter: Some(Arc::new(Unreachable)),
            ..Default::default()
        },
    )
    .expect("the worker opens");
    let cli = LaneClient::historical(&worker);
    let start = cli.lease();
    let before = cli.ok("layout.view", json!({}));

    let error = cli
        .call(
            "layout.apply",
            json!({"op": split_op(start, start + 1, terminal_definition()), "ids_from": start + 2}),
        )
        .expect_err("no host, no terminal");
    assert_eq!(error["data"]["reason"], HOST_UNREACHABLE, "{error}");
    let after = cli.ok("layout.view", json!({}));
    assert_eq!(after["revision"], before["revision"]);
    assert_eq!(surfaces(&after).len(), 1);

    let renamed = cli.call(
        "layout.apply",
        json!({"op": {"op": "rename_surface", "surface": 13, "name": "kept"}}),
    );
    assert!(renamed.is_ok(), "an op that starts nothing needs no host");
    worker.stop();
}

#[test]
fn an_attached_window_creates_no_session_and_launches_through_the_worker() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    prepare_home(home.path(), cwd.path());
    let starter = FakeStarter::default();
    let worker = open_worker(home.path(), &starter);
    let window = LaneClient::window(&worker);
    window.ok("layout.attach", json!({"client": "window"}));
    let start = window.lease();

    window.ok(
        "layout.apply",
        json!({"op": split_op(start, start + 1, terminal_definition()), "ids_from": start + 2}),
    );
    assert!(
        starter.created().is_empty(),
        "the window's own op leaves the start to the window's launch"
    );
    let session = SessionId::new();
    window.ok(
        "layout.apply",
        json!({"op": {"op": "bind_session", "surface": start + 1, "session": session}}),
    );

    let other = LaneClient::historical(&worker);
    let foreign = other
        .call(
            "layout.launch",
            json!({"surface_id": start + 1, "session": session}),
        )
        .expect_err("only the Paneflow window launches");
    assert_eq!(
        foreign["data"],
        json!({"reason": "principal_refused", "principal": "external"})
    );

    let launched = window.ok(
        "layout.launch",
        json!({"surface_id": start + 1, "session": session, "cwd": cwd.path(), "cols": 90, "rows": 30}),
    );
    assert!(launched["notices"].as_array().unwrap().is_empty());
    let created = starter.created();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].session.as_ref(), Some(&session));
    assert_eq!((created[0].cols, created[0].rows), (Some(90), Some(30)));

    window.ok(
        "layout.launch",
        json!({"surface_id": start + 1, "session": session}),
    );
    assert_eq!(
        starter.created().len(),
        1,
        "a repeated launch of a known session creates nothing"
    );
    if std::env::var_os("PANEFLOW_IPC_ORCHESTRATION").is_none()
        && std::env::var_os("PANEFLOW_IPC_SCRIPTING").is_none()
    {
        let gated = window
            .call(
                "layout.launch",
                json!({"surface_id": start + 1, "session": SessionId::new(), "env": {"BASH_ENV": "/tmp/x"}}),
            )
            .expect_err("variables from an attached client still need the orchestration gate");
        assert_eq!(gated["code"], -32601, "{gated}");
        assert_eq!(starter.created().len(), 1);
    }
    let rebound = window
        .call(
            "layout.launch",
            json!({"surface_id": start + 1, "session": SessionId::new()}),
        )
        .expect_err("a surface bound to another session is not relaunched here");
    assert_eq!(rebound["data"]["reason"], "not_found");
    worker.stop();
}

type Sighting = Option<Option<SessionId>>;

struct Observing {
    authority: Arc<std::sync::OnceLock<std::sync::Weak<LayoutAuthority>>>,
    surface: Arc<std::sync::OnceLock<paneflow_layout::SurfaceId>>,
    sightings: Arc<Mutex<Vec<(Sighting, SessionId)>>>,
}

struct ObservingLink {
    authority: Arc<std::sync::OnceLock<std::sync::Weak<LayoutAuthority>>>,
    surface: Arc<std::sync::OnceLock<paneflow_layout::SurfaceId>>,
    sightings: Arc<Mutex<Vec<(Sighting, SessionId)>>>,
}

impl SessionStarter for Observing {
    fn connect(&self) -> Result<Box<dyn SessionLink>, LaunchError> {
        Ok(Box::new(ObservingLink {
            authority: Arc::clone(&self.authority),
            surface: Arc::clone(&self.surface),
            sightings: Arc::clone(&self.sightings),
        }))
    }
}

impl SessionLink for ObservingLink {
    fn exists(&mut self, _session: &SessionId) -> Result<bool, LaunchError> {
        Ok(false)
    }

    fn create(&mut self, request: &CreateSession) -> Result<Option<CreatedSession>, LaunchError> {
        let authority = self.authority.get().and_then(std::sync::Weak::upgrade);
        let snapshot = authority.expect("the authority is up").snapshot();
        let surface = *self.surface.get().expect("the surface is reserved");
        let sighting = snapshot
            .state
            .surface(surface)
            .map(|known| known.session().cloned());
        self.sightings
            .lock()
            .unwrap()
            .push((sighting, request.session.clone().expect("a named session")));
        Ok(None)
    }
}

#[test]
fn a_terminal_the_worker_starts_is_never_shown_without_its_session() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    prepare_home(home.path(), cwd.path());
    let cell = Arc::new(std::sync::OnceLock::new());
    let reserved = Arc::new(std::sync::OnceLock::new());
    let sightings = Arc::new(Mutex::new(Vec::new()));
    let authority = Arc::new(LayoutAuthority::open_with(
        home.path(),
        paneflow_serve::core::Core::new(
            paneflow_host::SessionHost::open(
                home.path(),
                &paneflow_home::host_endpoint_path(home.path()),
                paneflow_host::HostTimings::default(),
            )
            .unwrap(),
        ),
        "epoch".to_string(),
        paneflow_serve::launcher::LaunchSupport::default(),
        Arc::new(Observing {
            authority: Arc::clone(&cell),
            surface: Arc::clone(&reserved),
            sightings: Arc::clone(&sightings),
        }),
    ));
    cell.set(Arc::downgrade(&authority)).unwrap();
    let pane = authority.reserve_id();
    let surface = paneflow_layout::SurfaceId(authority.reserve_id());
    reserved.set(surface).unwrap();

    let outcome = authority
        .apply(
            ConnectionId::INTERNAL,
            split_op(pane, surface.get(), terminal_definition()),
            None,
            0,
            true,
            &|_| {},
        )
        .expect("the split applies");

    assert!(outcome.launch_error.is_none());
    let sightings = sightings.lock().unwrap().clone();
    assert_eq!(sightings.len(), 1, "one terminal is started");
    let (sighting, created) = &sightings[0];
    assert!(
        sighting
            .as_ref()
            .is_none_or(|bound| bound.as_ref() == Some(created)),
        "while its terminal starts, the layout shows the surface as {sighting:?}: \
         a window that reads it then starts a second terminal of its own"
    );
    let bound = authority
        .snapshot()
        .state
        .surface(surface)
        .and_then(|known| known.session().cloned());
    assert_eq!(bound.as_ref(), Some(created));
}

#[test]
fn a_refused_bind_names_the_op_and_the_session_the_surface_already_shows() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    prepare_home(home.path(), cwd.path());
    let starter = FakeStarter::default();
    let worker = open_worker(home.path(), &starter);
    let window = LaneClient::window(&worker);
    window.ok("layout.attach", json!({"client": "window"}));
    let start = window.lease();
    window.ok(
        "layout.apply",
        json!({"op": split_op(start, start + 1, terminal_definition()), "ids_from": start + 2}),
    );
    let first = SessionId::new();
    window.ok(
        "layout.apply",
        json!({"op": {"op": "bind_session", "surface": start + 1, "session": first}}),
    );

    let second = SessionId::new();
    let refused = window
        .call(
            "layout.apply",
            json!({"op": {"op": "bind_session", "surface": start + 1, "session": second}}),
        )
        .expect_err("a surface binds one session");

    assert_eq!(refused["data"]["reason"], "invalid");
    assert_eq!(refused["data"]["op"], "bind_session");
    let message = refused["message"].as_str().unwrap();
    assert!(
        message.contains("bind_session") && message.contains(&first.to_string()),
        "the refusal says which op failed and why: {message}"
    );
    worker.stop();
}

#[test]
fn a_command_in_a_new_surface_from_a_client_with_no_window_needs_orchestration() {
    if std::env::var_os("PANEFLOW_IPC_ORCHESTRATION").is_some()
        || std::env::var_os("PANEFLOW_IPC_SCRIPTING").is_some()
    {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    prepare_home(home.path(), cwd.path());
    let starter = FakeStarter::default();
    let worker = open_worker(home.path(), &starter);
    let cli = LaneClient::historical(&worker);
    let start = cli.lease();

    let error = cli
        .call(
            "layout.apply",
            json!({
                "op": split_op(start, start + 1, json!({"surface_type": "terminal", "command": "make test"})),
                "ids_from": start + 2
            }),
        )
        .expect_err("a command needs the orchestration gate");
    assert_eq!(error["code"], -32601, "{error}");
    assert!(starter.created().is_empty());
    worker.stop();
}

#[test]
fn an_attached_client_without_the_right_neither_adds_nor_adopts_a_surface_with_variables() {
    if std::env::var_os("PANEFLOW_IPC_ORCHESTRATION").is_some()
        || std::env::var_os("PANEFLOW_IPC_SCRIPTING").is_some()
    {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    prepare_home(home.path(), cwd.path());
    let starter = FakeStarter::default();
    let worker = open_worker(home.path(), &starter);
    let cli = LaneClient::historical(&worker);
    cli.ok("layout.attach", json!({"client": "script"}));
    let start = cli.lease();
    let before = cli.ok("layout.view", json!({}));
    let split = |start: u64| {
        json!({
            "op": split_op(start, start + 1, json!({"surface_type": "terminal", "env": {"PLANTED": "yes"}})),
            "ids_from": start + 2
        })
    };
    let refused = cli
        .call("layout.apply", split(start))
        .expect_err("an attached client launches nothing itself, and still needs the right");
    assert_eq!(refused["code"], -32601, "{refused}");

    let revision = before["revision"].as_u64().unwrap();
    let mut planted = before["view"].clone();
    planted["state"]["workspaces"][0]["tabs"][0]["root"]["surfaces"][0]["definition"]["env"] =
        json!({"PLANTED": "yes"});
    let refused = cli
        .call(
            "layout.adopt",
            json!({"view": planted.clone(), "acknowledged": revision}),
        )
        .expect_err("a whole layout is written under the same right");
    assert_eq!(refused["code"], -32601, "{refused}");
    let after = cli.ok("layout.view", json!({}));
    assert_eq!(after["view"], before["view"]);
    assert_eq!(after["revision"], before["revision"]);

    let adopted = cli.ok(
        "layout.adopt",
        json!({"view": before["view"], "acknowledged": revision}),
    );
    assert_eq!(adopted["accepted"], true, "{adopted}");
    drop(cli);

    let window = LaneClient::window(&worker);
    window.ok("layout.attach", json!({"client": "window"}));
    let adopted = window.ok(
        "layout.adopt",
        json!({"view": planted, "acknowledged": adopted["revision"]}),
    );
    assert_eq!(adopted["accepted"], true, "{adopted}");
    window.ok("layout.apply", split(window.lease()));
    let view = window.ok("layout.view", json!({}));
    assert!(
        surfaces(&view)
            .iter()
            .all(|surface| surface["definition"]["env"]["PLANTED"] == "yes"),
        "{view}"
    );
    worker.stop();
}

#[cfg(unix)]
#[test]
fn a_terminal_started_with_no_window_reads_its_own_surface_id() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    prepare_home(home.path(), cwd.path());
    let shell = home.path().join("report-surface.sh");
    std::fs::write(
        &shell,
        "#!/bin/sh\nprintf 'surface=%s\\n' \"$PANEFLOW_SURFACE_ID\"\nexec sleep 60\n",
    )
    .unwrap();
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        home.path().join("paneflow.json"),
        serde_json::to_vec(&json!({"default_shell": shell, "shell_integration": false})).unwrap(),
    )
    .unwrap();
    let core_endpoint = paneflow_home::host_endpoint_path(home.path());
    let core = paneflow_host::SessionHost::open(
        home.path(),
        &core_endpoint,
        paneflow_host::HostTimings::default(),
    )
    .expect("a host opens");
    let core_server = paneflow_host::ServerHandle::spawn(Arc::clone(&core), core_endpoint.clone())
        .expect("the host serves its endpoint");
    let worker = support::install(&core, Default::default()).expect("the worker opens");
    let (_, view, surface) = split_terminal(&core_endpoint);
    let session: SessionId = session_of(&view, surface)
        .expect("the new surface is bound")
        .parse()
        .unwrap();
    let mut host = paneflow_host::HostClient::connect(
        &core_endpoint,
        &paneflow_host::protocol::ClientHello::control("worker-launch-test"),
    )
    .unwrap();
    let expected = format!("surface={surface}");
    let deadline = Instant::now() + SETTLE;
    loop {
        let text = host
            .text(&session)
            .map(|reply| reply.text)
            .unwrap_or_default();
        if text.contains(&expected) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the terminal never printed {expected}: {text:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let summary = host.inspect(&session).unwrap();
    let _ = host.stop(&session, Some(summary.manifest.generation));
    drop(host);
    worker.stop();
    core_server.stop().unwrap();
}
