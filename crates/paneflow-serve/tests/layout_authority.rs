#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result
)]

use crate::support;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::support::Client as HostControl;
use paneflow_api::methods::layout::LEASE_SIZE;
use paneflow_config::schema::{
    DetachedSurfaceSession, FloatingLayerSession, LayoutNode, SESSION_SCHEMA_VERSION, SessionId,
    SessionState, SurfaceDefinition, TabLayoutIds, TabSession, WorkspaceSession,
};
use serde_json::{Value, json};

use crate::common;

use common::open_starting_terminals;

const REPLY_WAIT: Duration = Duration::from_secs(30);
const SETTLE: Duration = Duration::from_secs(15);

struct Client {
    control: HostControl,
}

impl Client {
    fn connect(endpoint: &Path) -> Self {
        Self {
            control: HostControl::connect(endpoint, "layout-authority-test").expect("connects"),
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        self.control.call(method, params, REPLY_WAIT)
    }

    fn ok(&mut self, method: &str, params: Value) -> Value {
        self.call(method, params)
            .unwrap_or_else(|error| panic!("{method} failed: {error}"))
    }
}

fn terminal(name: &str) -> SurfaceDefinition {
    SurfaceDefinition {
        surface_type: Some("terminal".into()),
        name: Some(name.into()),
        cwd: Some("/work".into()),
        focus: Some(true),
        ..SurfaceDefinition::default()
    }
}

fn session_file(title: &str, revision: u64) -> SessionState {
    SessionState {
        version: SESSION_SCHEMA_VERSION,
        active_workspace: 0,
        workspaces: vec![WorkspaceSession {
            id: None,
            layout_id: Some(10),
            title: title.into(),
            cwd: "/work".into(),
            tabs: vec![TabSession {
                title: "shell".into(),
                layout: Some(LayoutNode::Pane {
                    surfaces: vec![terminal("a")],
                }),
                layout_ids: Some(TabLayoutIds {
                    tab: 11,
                    slots: vec![12],
                    panes: Vec::new(),
                    surfaces: vec![vec![13]],
                }),
                ..TabSession::default()
            }],
            active_tab: 0,
            detached: Vec::new(),
            legacy_layout: None,
            custom_buttons: Vec::new(),
            expanded_paths: Vec::new(),
            managed_worktrees: Vec::new(),
            sidebar_collapsed: false,
            muted: false,
            space: None,
        }],
        active_space: None,
        next_layout_id: Some(20),
        layout_revision: Some(revision),
    }
}

fn write_session(home: &Path, state: &SessionState) {
    std::fs::write(
        home.join("session.json"),
        serde_json::to_vec_pretty(state).expect("encodes"),
    )
    .expect("the session file is written");
}

fn read_session(home: &Path) -> Option<SessionState> {
    let bytes = std::fs::read(home.join("session.json")).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + SETTLE;
    while !done() {
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn endpoint(home: &Path) -> PathBuf {
    paneflow_home::host_endpoint_path(home)
}

fn rename_op(surface: u64, name: &str) -> Value {
    json!({"op": "rename_surface", "surface": surface, "name": name})
}

fn split_op(target: u64, pane: u64, surface: u64) -> Value {
    json!({
        "op": "split",
        "target": target,
        "direction": "vertical",
        "edge": "after",
        "pane": {
            "id": pane,
            "surfaces": [{"id": surface, "definition": {"surface_type": "terminal", "name": "b", "command": null, "cwd": "/work", "env": null, "focus": null, "scrollback": null}}],
            "active": 0
        },
        "focus": true
    })
}

fn surface_names(view: &Value) -> Vec<String> {
    let mut names = Vec::new();
    for ws in view["view"]["state"]["workspaces"].as_array().unwrap() {
        for tab in ws["tabs"].as_array().unwrap() {
            collect_names(&tab["root"], &mut names);
        }
    }
    names
}

fn pane_name(pane: &Value) -> String {
    let definition = &pane["surface"]["definition"];
    definition["custom_name"]
        .as_str()
        .or(definition["name"].as_str())
        .unwrap_or_default()
        .to_string()
}

fn collect_names(node: &Value, names: &mut Vec<String>) {
    match node["kind"].as_str() {
        Some("pane") => names.push(pane_name(node)),
        Some("group") => names.extend(node["panes"].as_array().unwrap().iter().map(pane_name)),
        Some("split") => {
            for child in node["children"].as_array().unwrap() {
                collect_names(&child["node"], names);
            }
        }
        _ => {}
    }
}

#[test]
fn the_worker_loads_the_session_file_and_serves_its_view_and_revision() {
    let home = tempfile::tempdir().unwrap();
    write_session(home.path(), &session_file("alpha", 7));
    let worker = support::open(home.path()).unwrap();
    let mut client = Client::connect(&endpoint(home.path()));
    let view = client.ok("layout.view", json!({}));
    assert_eq!(view["revision"], 7);
    assert_eq!(view["view"]["revision"], 7);
    assert_eq!(view["attached"], false);
    assert_eq!(view["view"]["state"]["workspaces"][0]["title"], "alpha");
    assert_eq!(view["view"]["state"]["workspaces"][0]["id"], 10);
    assert_eq!(surface_names(&view), ["a"]);
    worker.stop();
}

#[test]
fn the_worker_restores_a_minimized_layer_with_its_ids_and_sessions_on_restart() {
    let home = tempfile::tempdir().unwrap();
    let mut before = session_file("alpha", 7);
    let id = paneflow_config::schema::WorkspaceId::new();
    let session = SessionId::new();
    let workspace = &mut before.workspaces[0];
    workspace.id = Some(id.clone());
    let layer = FloatingLayerSession {
        layer: Some(19),
        x: 0.2,
        y: 0.1,
        width: 0.5,
        height: 0.6,
        minimized: true,
        layout: LayoutNode::Pane {
            surfaces: vec![
                SurfaceDefinition {
                    focus: Some(false),
                    ..terminal("first")
                },
                SurfaceDefinition {
                    cwd: Some("/work/floating".into()),
                    session: Some(session.clone()),
                    ..terminal("second")
                },
            ],
        },
        slots: vec![20],
        panes: vec![vec![23, 24]],
        surfaces: vec![vec![21, 22]],
    };
    workspace.tabs[0].floating = vec![layer.clone()];
    let mut beta = session_file("beta", 7).workspaces.remove(0);
    beta.layout_id = Some(15);
    beta.tabs[0].layout_ids = Some(TabLayoutIds {
        tab: 16,
        slots: vec![17],
        panes: Vec::new(),
        surfaces: vec![vec![18]],
    });
    before.workspaces.push(beta);
    before.next_layout_id = Some(30);
    write_session(home.path(), &before);

    let first = support::open(home.path()).unwrap();
    let mut client = Client::connect(&endpoint(home.path()));
    client.ok("layout.apply", json!({"op": rename_op(18, "kept")}));
    let initial = client.ok("layout.view", json!({}));
    drop(client);
    first.stop();

    let saved = read_session(home.path()).unwrap();
    assert_eq!(saved.layout_revision, Some(8));
    let alpha = &saved.workspaces[0];
    assert_eq!(alpha.id.as_ref(), Some(&id));
    assert_eq!(alpha.tabs[0].floating, [layer]);
    assert!(saved.workspaces[1].tabs[0].floating.is_empty());

    let second = support::open(home.path()).unwrap();
    let mut client = Client::connect(&endpoint(home.path()));
    let restored = client.ok("layout.view", json!({}));
    let restored = &restored["view"]["state"]["workspaces"];
    let initial = &initial["view"]["state"]["workspaces"];
    assert_eq!(restored, initial);
    let restored = &restored[0]["tabs"][0]["floating"][0];
    assert_eq!(restored["id"], 19);
    assert_eq!(restored["minimized"], true);
    assert_eq!(restored["root"]["active"], 1);
    drop(client);
    second.stop();
}

#[test]
fn an_attached_client_is_recorded_until_its_connection_closes() {
    let home = tempfile::tempdir().unwrap();
    write_session(home.path(), &session_file("alpha", 3));
    let worker = support::open(home.path()).unwrap();
    let endpoint = endpoint(home.path());
    let mut window = Client::connect(&endpoint);
    let attached = window.ok("layout.attach", json!({"client": "window"}));
    assert_eq!(attached["revision"], 3);
    assert!(!attached["epoch"].as_str().unwrap().is_empty());
    assert_eq!(attached["view"]["state"]["workspaces"][0]["title"], "alpha");
    let mut observer = Client::connect(&endpoint);
    let status = observer.ok("worker.status", json!({}));
    assert_eq!(status["layout"]["attached"], json!(["window"]));
    assert_eq!(observer.ok("layout.view", json!({}))["attached"], true);
    drop(window);
    wait_for("the attachment ends with its connection", || {
        observer.ok("worker.status", json!({}))["layout"]["attached"] == json!([])
    });
    worker.stop();
}

#[test]
fn an_applied_op_returns_its_revision_and_events_and_a_refusal_is_typed() {
    let home = tempfile::tempdir().unwrap();
    write_session(home.path(), &session_file("alpha", 3));
    let worker = support::open(home.path()).unwrap();
    let mut client = Client::connect(&endpoint(home.path()));
    let applied = client.ok("layout.apply", json!({"op": rename_op(13, "build")}));
    assert_eq!(applied["revision"], 4);
    let kinds: Vec<&str> = applied["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["type"].as_str().unwrap())
        .collect();
    assert!(kinds.contains(&"surface.renamed"), "{kinds:?}");
    let refused = client
        .call("layout.apply", json!({"op": rename_op(999, "x")}))
        .expect_err("an unknown surface is refused");
    assert_eq!(refused["code"], "not_found");
    assert_eq!(refused["data"]["reason"], "not_found");
    let malformed = client
        .call("layout.apply", json!({"op": {"op": "no_such_op"}}))
        .expect_err("an unknown op is refused");
    assert_eq!(malformed["code"], "bad_request");
    assert_eq!(client.ok("layout.view", json!({}))["revision"], 4);
    worker.stop();
}

#[test]
fn a_float_batch_is_all_or_none_and_every_client_reads_the_new_layer() {
    let home = tempfile::tempdir().unwrap();
    write_session(home.path(), &session_file("alpha", 3));
    let worker = support::open(home.path()).unwrap();
    let address = endpoint(home.path());
    let mut client = Client::connect(&address);
    let mut observer = Client::connect(&address);
    let mut legacy = HostControl::connect_revision(&address, "legacy-layout-test", 1).unwrap();
    let bounds = json!({"x": 0.25, "y": 0.125, "width": 0.5, "height": 0.5});
    let float = |pane: u64| json!({"op": "float_pane", "pane": pane, "bounds": bounds});
    let before = client.ok("layout.view", json!({}));
    let workspace_key = json!({"workspace_id": 10});
    assert_eq!(
        legacy
            .call("layout.apply", json!({"ops": [float(12)]}), REPLY_WAIT)
            .unwrap_err()["code"],
        "revision_too_low"
    );
    observer.ok("workspace.attach", workspace_key.clone());
    let tiled = observer.ok("workspace.view", workspace_key.clone());
    assert_eq!(tiled["tabs"][0]["floating"], json!([]));

    let refused = client
        .call("layout.apply", json!({"ops": [float(12), float(999)]}))
        .expect_err("a batch naming an absent pane is refused");
    assert_eq!(refused["data"]["reason"], "not_found");
    assert_eq!(client.ok("layout.view", json!({})), before);

    let applied = client.ok("layout.apply", json!({"ops": [float(12)]}));
    assert!(applied["events"].as_array().unwrap().iter().all(|event| {
        !matches!(
            event["type"].as_str(),
            Some("pane.closed" | "surface.closed")
        )
    }));
    let view = observer.ok("workspace.view", workspace_key.clone());
    let tab = &view["tabs"][0];
    assert_eq!(tab["root"], Value::Null);
    assert_eq!(tab["floating"][0]["bounds"], bounds);
    assert_eq!(tab["floating"][0]["minimized"], false);
    assert_eq!(
        tab["floating"][0]["root"],
        json!({"kind": "pane", "slot_id": 12, "pane_id": tab["panes"][0]["pane_id"], "rect": bounds})
    );
    assert_eq!(tab["panes"][0]["surface"]["surface_id"], 13);
    assert!(view["revision"].as_u64() > tiled["revision"].as_u64());
    let deadline = Instant::now() + REPLY_WAIT;
    loop {
        let event = observer
            .control
            .frame(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        if event["type"] == "workspace_view_changed"
            && event["data"]["revision"] == view["revision"]
        {
            assert_eq!(event["workspace_id"], 10);
            break;
        }
        assert!(Instant::now() < deadline);
    }

    let layer = &tab["floating"][0]["layer_id"];
    let refused = client
        .call(
            "layout.apply",
            json!({"ops": [{"op": "minimize_layer", "layer": layer}]}),
        )
        .expect_err("the last visible layer stays on screen");
    assert_eq!(refused["data"]["reason"], "invalid");
    client.ok(
        "layout.apply",
        json!({"ops": [{"op": "dock_pane", "pane": 12}]}),
    );
    let docked = observer.ok("workspace.view", workspace_key);
    assert_eq!(docked["tabs"][0]["root"], tiled["tabs"][0]["root"]);
    assert_eq!(docked["tabs"][0]["floating"], json!([]));
    worker.stop();
}

#[test]
fn a_worker_nobody_attached_to_or_changed_never_writes_the_session_file() {
    let home = tempfile::tempdir().unwrap();
    let original = serde_json::to_vec_pretty(&session_file("alpha", 3)).unwrap();
    std::fs::write(home.path().join("session.json"), &original).unwrap();
    let worker = support::open(home.path()).unwrap();
    let mut client = Client::connect(&endpoint(home.path()));
    client.ok("layout.view", json!({}));
    std::thread::sleep(paneflow_serve::layout_authority::SAVE_DEBOUNCE * 2);
    let status = client.ok("worker.status", json!({}));
    assert_eq!(status["layout"]["writes"], 0);
    assert_eq!(status["layout"]["pending_write"], false);
    worker.stop();
    assert_eq!(
        std::fs::read(home.path().join("session.json")).unwrap(),
        original
    );
}

#[test]
fn an_accepted_op_reaches_the_file_after_the_debounce_and_a_clean_stop_flushes_the_last_one() {
    let home = tempfile::tempdir().unwrap();
    write_session(home.path(), &session_file("alpha", 3));
    let worker = support::open(home.path()).unwrap();
    let mut client = Client::connect(&endpoint(home.path()));
    client.ok("layout.apply", json!({"op": rename_op(13, "first")}));
    wait_for("the debounced write", || {
        read_session(home.path()).is_some_and(|state| {
            state.layout_revision == Some(4)
                && state.workspaces[0].tabs[0]
                    .layout
                    .as_ref()
                    .is_some_and(|layout| format!("{layout:?}").contains("first"))
        })
    });
    client.ok("layout.apply", json!({"op": rename_op(13, "last")}));
    drop(client);
    worker.stop();
    let saved = read_session(home.path()).expect("the file reads back");
    assert_eq!(saved.layout_revision, Some(5));
    assert!(format!("{:?}", saved.workspaces[0].tabs[0].layout).contains("last"));
    let restarted = support::open(home.path()).unwrap();
    let mut client = Client::connect(&endpoint(home.path()));
    assert_eq!(client.ok("layout.view", json!({}))["revision"], 5);
    restarted.stop();
}

#[cfg(unix)]
#[test]
fn a_failed_write_keeps_the_model_in_memory_and_reports_the_failure() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let worker = support::open(home.path()).unwrap();
    std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
    let client = support::LaneClient::historical(&worker);
    let attached = client.ok("layout.attach", json!({"client": "window"}));
    assert_eq!(attached["view"]["state"]["workspaces"], json!([]));
    let mut model = paneflow_layout::Model::new();
    let lease = client.ok("layout.lease_ids", json!({}));
    let leased = paneflow_layout::IdBlock {
        start: lease["start"].as_u64().unwrap(),
        end: lease["end"].as_u64().unwrap(),
    };
    model
        .ids()
        .adopt(&paneflow_layout::IdSource::leased(&[leased], leased.start));
    let pane = model.reserve_pane(vec![SurfaceDefinition::default()], 0);
    let workspace = paneflow_layout::WorkspaceId(model.reserve());
    let tab = paneflow_layout::TabId(model.reserve());
    let ids_from = model.next_id();
    let op = paneflow_layout::Op::CreateWorkspace {
        workspace: paneflow_layout::NewWorkspace {
            id: workspace,
            title: "kept".into(),
            cwd: "/work".into(),
            space: None,
            durable_id: None,
            custom_buttons: Vec::new(),
            managed_worktrees: Vec::new(),
            tabs: vec![paneflow_layout::NewTab {
                id: tab,
                name: None,
                worktree: None,
                root: Some(paneflow_layout::NewNode::Pane(pane)),
            }],
            active_tab: 0,
        },
        select: true,
    };
    client.ok(
        "layout.apply",
        json!({"op": serde_json::to_value(&op).unwrap(), "ids_from": ids_from}),
    );
    wait_for("the write failure is reported", || {
        client.ok("worker.status", json!({}))["layout"]["write_error"].is_string()
    });
    let view = client.ok("layout.view", json!({}));
    assert_eq!(view["view"]["state"]["workspaces"][0]["title"], "kept");
    std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    wait_for(
        "the next attempt writes once the home is writable again",
        || read_session(home.path()).is_some(),
    );
    worker.stop();
}

#[test]
fn an_unreadable_session_file_starts_an_empty_model_and_is_kept_aside_before_the_first_write() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("session.json"), b"{ not json").unwrap();
    let worker = support::open(home.path()).unwrap();
    let client = support::LaneClient::historical(&worker);
    let view = client.ok("layout.view", json!({}));
    assert_eq!(view["view"]["state"]["workspaces"], json!([]));
    assert_eq!(
        std::fs::read(home.path().join("session.json")).unwrap(),
        b"{ not json"
    );
    client.ok("layout.attach", json!({}));
    let empty = paneflow_layout::Model::new().snapshot();
    client.ok(
        "layout.adopt",
        json!({"view": serde_json::to_value(&empty).unwrap(), "acknowledged": 0}),
    );
    wait_for("the first write", || read_session(home.path()).is_some());
    let kept: Vec<PathBuf> = std::fs::read_dir(home.path())
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.to_string_lossy().contains("unreadable"))
        .collect();
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(std::fs::read(&kept[0]).unwrap(), b"{ not json");
    worker.stop();

    let missing = tempfile::tempdir().unwrap();
    let worker = support::open(missing.path()).unwrap();
    let client = support::LaneClient::historical(&worker);
    assert_eq!(
        client.ok("layout.view", json!({}))["view"]["state"]["workspaces"],
        json!([])
    );
    worker.stop();
    assert!(!missing.path().join("session.json").exists());
}

#[test]
fn a_lease_is_a_contiguous_block_and_only_its_unused_ids_create_elements() {
    let home = tempfile::tempdir().unwrap();
    write_session(home.path(), &session_file("alpha", 3));
    let worker = open_starting_terminals(home.path());
    let client = support::LaneClient::historical(&worker);
    let first = client.ok("layout.lease_ids", json!({}));
    let start = first["start"].as_u64().unwrap();
    assert_eq!(first["end"].as_u64().unwrap() - start, LEASE_SIZE);
    assert!(start >= 20 + LEASE_SIZE, "the start skips a block: {start}");

    let outside = client
        .call(
            "layout.apply",
            json!({"op": split_op(12, start + LEASE_SIZE + 5, start + LEASE_SIZE + 6)}),
        )
        .expect_err("ids outside the lease are refused");
    assert_eq!(outside["data"]["reason"], "invalid");

    let other = support::LaneClient::historical(&worker);
    let foreign = other
        .call(
            "layout.apply",
            json!({"op": split_op(12, start, start + 1)}),
        )
        .expect_err("another connection cannot use this lease");
    assert_eq!(foreign["data"]["reason"], "invalid");

    client.ok(
        "layout.apply",
        json!({"op": split_op(12, start, start + 1), "ids_from": start + 2}),
    );
    let reused = client
        .call(
            "layout.apply",
            json!({"op": split_op(12, start, start + 1), "ids_from": start + 4}),
        )
        .expect_err("a used id cannot create a second element");
    assert_eq!(reused["data"]["reason"], "invalid");

    let second = client.ok("layout.lease_ids", json!({}));
    let second_start = second["start"].as_u64().unwrap();
    assert!(second_start >= first["end"].as_u64().unwrap());
    client.ok(
        "layout.apply",
        json!({"op": split_op(start, second_start, second_start + 1), "ids_from": second_start + 2}),
    );
    client.ok(
        "layout.apply",
        json!({"op": split_op(12, start + 10, start + 11), "ids_from": start + 12}),
    );
    drop(client);
    drop(other);
    worker.stop();

    let persisted = read_session(home.path()).unwrap();
    let next = persisted.next_layout_id.unwrap();
    assert!(next >= second["end"].as_u64().unwrap(), "{next}");
    let restarted = open_starting_terminals(home.path());
    let client = support::LaneClient::historical(&restarted);
    let after = client.ok("layout.lease_ids", json!({}));
    assert!(
        after["start"].as_u64().unwrap() >= next + LEASE_SIZE,
        "a restarted worker advances one full block past the persisted counter"
    );
    restarted.stop();
}

#[test]
fn adopt_takes_the_client_model_unless_the_worker_moved_past_the_acknowledged_revision() {
    let home = tempfile::tempdir().unwrap();
    write_session(home.path(), &session_file("alpha", 3));
    let worker = support::open(home.path()).unwrap();
    let window = support::LaneClient::window(&worker);
    let attached = window.ok("layout.attach", json!({"client": "window"}));
    let mut snapshot: paneflow_layout::Snapshot =
        serde_json::from_value(attached["view"].clone()).unwrap();
    snapshot.state.workspaces[0].title = "from-the-window".into();
    let adopted = window.ok(
        "layout.adopt",
        json!({"view": serde_json::to_value(&snapshot).unwrap(), "acknowledged": 3}),
    );
    assert_eq!(adopted["accepted"], true);
    let revision = adopted["revision"].as_u64().unwrap();
    assert!(revision > 3);

    let cli = support::LaneClient::historical(&worker);
    cli.ok("layout.apply", json!({"op": rename_op(13, "moved")}));
    snapshot.state.workspaces[0].title = "stale".into();
    let refused = window.ok(
        "layout.adopt",
        json!({"view": serde_json::to_value(&snapshot).unwrap(), "acknowledged": revision}),
    );
    assert_eq!(refused["accepted"], false);
    assert_eq!(
        refused["view"]["state"]["workspaces"][0]["title"],
        "from-the-window"
    );
    worker.stop();
}

#[test]
fn a_window_that_does_not_know_the_detached_surfaces_cannot_drop_one() {
    let home = tempfile::tempdir().unwrap();
    let mut state = session_file("alpha", 3);
    let aside = terminal("aside");
    let session = SessionId::new();
    state.workspaces[0].detached = vec![DetachedSurfaceSession {
        surface: Some(90),
        definition: SurfaceDefinition {
            session: Some(session.clone()),
            ..aside
        },
    }];
    write_session(home.path(), &state);
    let worker = support::open(home.path()).unwrap();
    let window = support::LaneClient::window(&worker);
    let attached = window.ok("layout.attach", json!({"client": "window"}));
    let mut known = attached["view"].clone();
    let workspace = known["state"]["workspaces"][0].as_object_mut().unwrap();
    workspace.remove("detached");
    workspace.insert("title".into(), json!("from-the-window"));
    let adopted = window.ok("layout.adopt", json!({"view": known, "acknowledged": 3}));
    assert_eq!(adopted["accepted"], true, "{adopted}");
    let view = window.ok("layout.view", json!({}));
    let workspace = &view["view"]["state"]["workspaces"][0];
    assert_eq!(workspace["title"], "from-the-window");
    assert_eq!(workspace["detached"][0]["id"], 90, "{workspace}");
    assert_eq!(
        workspace["detached"][0]["definition"]["session"],
        session.to_string()
    );
    worker.stop();
    let saved = read_session(home.path()).unwrap();
    assert_eq!(saved.workspaces[0].detached[0].surface, Some(90));
}

#[test]
fn a_session_file_rewritten_behind_the_worker_is_read_again_before_a_window_attaches() {
    let home = tempfile::tempdir().unwrap();
    write_session(home.path(), &session_file("alpha", 3));
    let worker = support::open(home.path()).unwrap();
    let client = support::LaneClient::historical(&worker);
    client.ok("layout.apply", json!({"op": rename_op(13, "moved")}));
    client.ok("layout.apply", json!({"op": rename_op(13, "again")}));
    assert_eq!(client.ok("layout.view", json!({}))["revision"], 5);
    wait_for("the worker's own write of revision 5", || {
        let layout = &client.ok("worker.status", json!({}))["layout"];
        layout["written_revision"] == 5 && layout["pending_write"] == false
    });
    std::thread::sleep(std::time::Duration::from_millis(20));
    write_session(home.path(), &session_file("rewritten", 1));

    let window = support::LaneClient::window(&worker);
    let attached = window.ok("layout.attach", json!({"client": "window"}));

    assert_eq!(attached["revision"], 1);
    assert_eq!(
        attached["view"]["state"]["workspaces"][0]["title"],
        "rewritten"
    );
    let view = attached["view"].clone();
    let adopted = window.ok("layout.adopt", json!({"view": view, "acknowledged": 1}));
    assert_eq!(adopted["accepted"], true, "{adopted}");
    worker.stop();
}

#[test]
fn a_session_file_rewritten_behind_an_unattached_worker_is_read_again_before_an_op_or_a_lease() {
    let home = tempfile::tempdir().unwrap();
    write_session(home.path(), &session_file("alpha", 3));
    let worker = support::open(home.path()).unwrap();
    let client = support::LaneClient::historical(&worker);
    assert_eq!(
        client.ok("layout.view", json!({}))["view"]["state"]["workspaces"][0]["title"],
        "alpha"
    );

    write_session(home.path(), &session_file("written-by-the-old-window", 9));
    client.ok("layout.apply", json!({"op": rename_op(13, "cli")}));
    let view = client.ok("layout.view", json!({}));
    assert_eq!(
        view["view"]["state"]["workspaces"][0]["title"],
        "written-by-the-old-window"
    );
    assert_eq!(surface_names(&view), ["cli"]);
    wait_for("the op reaching the file", || {
        read_session(home.path()).is_some_and(|state| {
            state.workspaces[0].title == "written-by-the-old-window"
                && state.layout_revision > Some(9)
        })
    });

    write_session(home.path(), &session_file("written-again", 20));
    client.ok("layout.lease_ids", json!({}));
    assert_eq!(
        read_session(home.path()).unwrap().workspaces[0].title,
        "written-again",
        "a lease must not write the model the worker held before the file changed"
    );
    worker.stop();
}

#[test]
fn a_model_a_window_handed_over_is_not_replaced_by_the_file_after_an_earlier_refusal() {
    let home = tempfile::tempdir().unwrap();
    write_session(home.path(), &session_file("alpha", 3));
    let worker = support::open(home.path()).unwrap();
    let cli = support::LaneClient::historical(&worker);
    cli.ok("layout.apply", json!({"op": rename_op(13, "cli")}));

    let window = support::LaneClient::window(&worker);
    let attached = window.ok("layout.attach", json!({"client": "window"}));
    let mut view = attached["view"].clone();
    view["state"]["workspaces"][0]["title"] = json!("handed-over");
    let adopted = window.ok(
        "layout.adopt",
        json!({"view": view, "acknowledged": attached["revision"]}),
    );
    assert_eq!(adopted["accepted"], true, "{adopted}");
    window.ok("layout.apply", json!({"op": rename_op(13, "kept")}));

    let held = window.ok("layout.view", json!({}));
    assert_eq!(
        held["view"]["state"]["workspaces"][0]["title"], "handed-over",
        "the op after the handover reloaded session.json over the window's model"
    );
    assert_eq!(surface_names(&held), ["kept"]);
    worker.stop();
}

#[test]
fn the_worker_keeps_only_the_tab_names_a_human_gave_when_it_reads_an_older_session() {
    let home = tempfile::tempdir().unwrap();
    let tab = |fields: Value| {
        let mut tab = json!({"layout": {"type": "pane", "surfaces": [{"surface_type": "terminal", "name": "a"}]}});
        for (key, value) in fields.as_object().unwrap() {
            tab[key] = value.clone();
        }
        tab
    };
    let session = json!({
        "version": SESSION_SCHEMA_VERSION,
        "active_workspace": 0,
        "workspaces": [{
            "title": "alpha",
            "cwd": "/work",
            "tabs": [
                tab(json!({"title": "review", "title_source": "user"})),
                tab(json!({"title": "Worktree deflake", "title_source": "summarized"})),
                tab(json!({"title": "fix the parser", "title_source": "prompt"})),
                tab(json!({"title": "sprint 3"})),
                tab(json!({"title": "Claude Code"})),
            ],
            "active_tab": 0,
        }],
    });
    std::fs::write(home.path().join("session.json"), session.to_string()).unwrap();
    let worker = support::open(home.path()).unwrap();
    let mut client = Client::connect(&endpoint(home.path()));
    let view = client.ok("layout.view", json!({}));
    let names: Vec<Option<String>> = view["view"]["state"]["workspaces"][0]["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tab| tab.get("name").and_then(Value::as_str).map(str::to_string))
        .collect();
    assert_eq!(
        names,
        [
            Some("review".to_string()),
            None,
            None,
            Some("sprint 3".to_string()),
            None,
        ]
    );
    worker.stop();
}

#[test]
fn a_session_file_rewritten_behind_the_worker_is_read_again_only_once_it_keeps_every_held_tab() {
    let home = tempfile::tempdir().unwrap();
    write_session(home.path(), &session_file("alpha", 3));
    let worker = support::open(home.path()).unwrap();
    let window = support::LaneClient::window(&worker);
    window.ok("layout.attach", json!({"client": "window"}));
    assert_eq!(
        window.ok(
            "layout.hold_unsaved",
            json!({"tabs": [{"tab_id": 11, "files": ["draft.txt"]}]})
        ),
        json!({"held": 1})
    );
    let mut rewritten = session_file("rewritten", 1);
    rewritten.workspaces[0].tabs[0].layout_ids = Some(TabLayoutIds {
        tab: 31,
        slots: vec![32],
        panes: Vec::new(),
        surfaces: vec![vec![33]],
    });
    write_session(home.path(), &rewritten);

    let attached = window.ok("layout.attach", json!({"client": "window"}));
    let workspace = &attached["view"]["state"]["workspaces"][0];
    assert_eq!(workspace["title"], "alpha", "{workspace}");
    assert_eq!(workspace["tabs"][0]["id"], 11, "the held tab stays");

    assert_eq!(
        window.ok("layout.hold_unsaved", json!({"tabs": []})),
        json!({"held": 0})
    );
    let attached = window.ok("layout.attach", json!({"client": "window"}));
    let workspace = &attached["view"]["state"]["workspaces"][0];
    assert_eq!(workspace["title"], "rewritten", "{workspace}");
    assert_eq!(workspace["tabs"][0]["id"], 31);
    worker.stop();
}

const SAVED_BY_0_20: &str = include_str!("fixtures/session_0_20.json");

fn kept_older_files(home: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(home)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.to_string_lossy().contains("session.json.v3-"))
        .collect()
}

fn tab_bars(node: &Value, bars: &mut Vec<(Vec<String>, u64)>) {
    match node["kind"].as_str() {
        Some("split") => {
            for child in node["children"].as_array().unwrap() {
                tab_bars(&child["node"], bars);
            }
        }
        _ => {
            let mut names = Vec::new();
            collect_names(node, &mut names);
            bars.push((names, node["active"].as_u64().unwrap_or(0)));
        }
    }
}

fn shown_tab_bars(view: &Value) -> Vec<(Vec<String>, u64)> {
    let mut bars = Vec::new();
    let tab = &view["view"]["state"]["workspaces"][0]["tabs"][0];
    tab_bars(&tab["root"], &mut bars);
    bars
}

fn tab_bars_saved_by_0_20() -> Vec<(Vec<String>, u64)> {
    let saved: Value = serde_json::from_str(SAVED_BY_0_20).unwrap();
    let panes = &saved["workspaces"][0]["tabs"][0]["layout"]["children"];
    panes
        .as_array()
        .unwrap()
        .iter()
        .map(|pane| {
            let surfaces = pane["surfaces"].as_array().unwrap();
            let names = surfaces
                .iter()
                .map(|surface| surface["name"].as_str().unwrap().to_owned())
                .collect();
            let active = surfaces
                .iter()
                .position(|surface| surface["focus"] == true)
                .unwrap();
            (names, active as u64)
        })
        .collect()
}

#[test]
fn a_0_20_session_keeps_every_tab_and_its_file_stays_beside_the_new_one() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("session.json");
    std::fs::write(&path, SAVED_BY_0_20).unwrap();
    let expected = tab_bars_saved_by_0_20();
    assert_eq!(expected.len(), 5);
    assert!(expected.iter().all(|(names, _)| names.len() == 8));

    let worker = support::open(home.path()).unwrap();
    let client = support::LaneClient::historical(&worker);
    let view = client.ok("layout.view", json!({}));
    assert_eq!(shown_tab_bars(&view), expected);
    let workspace = view["view"]["state"]["workspaces"][0]["id"]
        .as_u64()
        .unwrap();
    assert_eq!(kept_older_files(home.path()), Vec::<PathBuf>::new());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), SAVED_BY_0_20);

    client.ok(
        "layout.apply",
        json!({"op": {"op": "rename_workspace", "workspace": workspace, "title": "renamed"}}),
    );
    wait_for("the new format is written", || {
        read_session(home.path()).is_some_and(|saved| saved.version == SESSION_SCHEMA_VERSION)
    });
    let kept = kept_older_files(home.path());
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(std::fs::read_to_string(&kept[0]).unwrap(), SAVED_BY_0_20);
    worker.stop();

    let worker = support::open(home.path()).unwrap();
    let client = support::LaneClient::historical(&worker);
    let view = client.ok("layout.view", json!({}));
    assert_eq!(shown_tab_bars(&view), expected);
    client.ok(
        "layout.apply",
        json!({"op": {"op": "rename_workspace", "workspace": workspace, "title": "again"}}),
    );
    worker.stop();
    assert_eq!(kept_older_files(home.path()), kept);
}

#[cfg(windows)]
fn unreadable_until_dropped(path: &Path) -> impl Drop + use<> {
    use std::os::windows::fs::OpenOptionsExt;
    const SHARE_WRITE_AND_DELETE: u32 = 0x2 | 0x4;
    struct Held(#[expect(dead_code, reason = "its lifetime denies the reads")] std::fs::File);
    impl Drop for Held {
        fn drop(&mut self) {}
    }
    Held(
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(SHARE_WRITE_AND_DELETE)
            .open(path)
            .unwrap(),
    )
}

#[cfg(unix)]
fn unreadable_until_dropped(path: &Path) -> impl Drop + use<> {
    use std::os::unix::fs::PermissionsExt;
    struct Denied(PathBuf);
    impl Drop for Denied {
        fn drop(&mut self) {
            std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o200)).unwrap();
    Denied(path.to_path_buf())
}

#[test]
fn an_older_session_file_that_cannot_be_copied_is_not_replaced() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("session.json");
    std::fs::write(&path, SAVED_BY_0_20).unwrap();
    let worker = support::open(home.path()).unwrap();
    let client = support::LaneClient::historical(&worker);
    let view = client.ok("layout.view", json!({}));
    let workspace = view["view"]["state"]["workspaces"][0]["id"].clone();
    client.ok("layout.attach", json!({}));
    let denied = unreadable_until_dropped(&path);
    client.ok(
        "layout.apply",
        json!({"op": {"op": "rename_workspace", "workspace": workspace, "title": "renamed"}}),
    );
    wait_for("the refused copy is reported", || {
        client.ok("worker.status", json!({}))["layout"]["write_error"].is_string()
    });
    drop(denied);
    let status = client.ok("worker.status", json!({}));
    assert_eq!(status["layout"]["pending_write"], true, "{status}");
    wait_for("the next attempt keeps the file, then writes", || {
        read_session(home.path()).is_some_and(|saved| saved.version == SESSION_SCHEMA_VERSION)
    });
    let kept = kept_older_files(home.path());
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(std::fs::read_to_string(&kept[0]).unwrap(), SAVED_BY_0_20);
    worker.stop();
}

#[test]
fn a_bad_value_in_the_saved_layout_costs_no_other_workspace() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("session.json");
    let pane = json!({"type": "pane", "surfaces": [{"surface_type": "terminal"}]});
    let tab = |ratio: Value, width: Value| {
        json!({"layout": {"type": "split", "direction": "vertical", "ratios": [ratio, 0.5],
                "children": [pane, pane]},
            "floating": [{"x": 0.1, "y": 0.1, "width": width, "height": 0.5, "layout": pane}]})
    };
    let workspace = |title: &str, tabs: Value| json!({"title": title, "cwd": "", "tabs": tabs});
    let saved = json!({"version": paneflow_config::schema::SESSION_SCHEMA_VERSION,
    "active_workspace": 0, "workspaces": [
        workspace("numbers", json!([tab(Value::Null, Value::Null), tab(json!("wide"), json!(-3.0))])),
        workspace("tab", json!([{"layout": 7}, tab(json!(0.5), json!(0.5))])),
        {"title": 7},
        workspace("sound", json!([tab(json!(0.5), json!(0.5))])),
    ]});
    std::fs::write(&path, saved.to_string()).unwrap();
    let worker = support::open(home.path()).unwrap();
    let mut client = Client::connect(&endpoint(home.path()));
    let listed = client.ok("workspace.list", json!({}));
    let rows = listed["workspaces"].as_array().unwrap();
    let titles: Vec<_> = rows.iter().map(|row| &row["title"]).collect();
    assert_eq!(titles, ["numbers", "tab", "sound"]);
    for (row, tabs) in rows.iter().zip([2, 1, 1]) {
        let view = client.ok(
            "workspace.view",
            json!({"workspace_id": row["workspace_id"]}),
        );
        let shown = view["tabs"].as_array().unwrap();
        assert_eq!(shown.len(), tabs, "{view}");
        for tab in shown {
            assert_eq!(tab["panes"].as_array().unwrap().len(), 3, "{view}");
            let children = tab["root"]["children"].as_array().unwrap();
            let shares = children
                .iter()
                .map(|child| child["ratio"].as_f64().unwrap());
            assert!((shares.sum::<f64>() - 1.0).abs() < 1e-3, "{view}");
            assert!(
                tab["floating"][0]["bounds"]["width"].as_f64().unwrap() > 0.0,
                "{view}"
            );
        }
    }
    let workspace = rows[0]["workspace_id"].clone();
    client.ok(
        "layout.apply",
        json!({"op": {"op": "rename_workspace", "workspace": workspace, "title": "again"}}),
    );
    drop(client);
    worker.stop();
    let kept: Vec<_> = std::fs::read_dir(home.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains("session.json.partial-"))
        .collect();
    assert_eq!(kept.len(), 1, "the file with the lost parts is kept");
    assert_eq!(
        std::fs::read_to_string(&kept[0]).unwrap(),
        saved.to_string()
    );
}
