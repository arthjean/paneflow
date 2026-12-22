#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result
)]

use std::path::Path;
use std::time::Duration;

use crate::support::Client as HostControl;
use serde_json::{Value, json};

use crate::common;

const REPLY_WAIT: Duration = Duration::from_secs(30);

struct Client {
    control: HostControl,
}

impl Client {
    fn connect(home: &Path) -> Self {
        Self {
            control: HostControl::connect(
                &paneflow_home::host_endpoint_path(home),
                "worker-structural-test",
            )
            .expect("connects"),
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

fn surface(view: &Value, id: u64) -> Value {
    surfaces(view)
        .into_iter()
        .find(|known| known["id"].as_u64() == Some(id))
        .unwrap_or_else(|| panic!("surface {id} is in the view"))
}

#[test]
fn the_structural_methods_build_a_layout_with_running_terminals_and_no_window() {
    let home = tempfile::tempdir().unwrap();
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let worker = common::open_starting_terminals(home.path());
    let mut cli = Client::connect(home.path());

    let opened = cli.ok(
        "workspace.up",
        json!({"name": "api", "panes": [
            {"cwd": a.path(), "label": "server"},
            {"cwd": b.path(), "label": "server", "focus": true}
        ]}),
    );
    assert_eq!(opened["title"], "api");
    assert_eq!(opened["panes"], 2);
    assert_eq!(opened["labels"], json!(["server", "server-2"]));
    let ids: Vec<u64> = opened["surface_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_u64().unwrap())
        .collect();
    assert_eq!(ids.len(), 2);
    let index = opened["index"].as_u64().unwrap();

    let view = cli.ok("layout.view", json!({}));
    for id in &ids {
        assert!(
            surface(&view, *id)["definition"]["session"].is_string(),
            "every pane of workspace.up has its terminal"
        );
    }
    assert_eq!(
        view["view"]["state"]["active_workspace"].as_u64(),
        Some(index),
        "workspace.up selects the new workspace"
    );
    let canonical_a =
        paneflow_launch::cwd::strip_verbatim_prefix(std::fs::canonicalize(a.path()).unwrap());
    assert_eq!(
        surface(&view, ids[0])["definition"]["cwd"].as_str(),
        canonical_a.to_str()
    );

    let split = cli.ok(
        "surface.split",
        json!({"surface_id": ids[0], "direction": "horizontal", "label": "logs"}),
    );
    assert_eq!(split["split"], true);
    assert_eq!(split["direction"], "horizontal");
    assert_eq!(split["panes"], 3);
    let logs = split["surface_id"].as_u64().unwrap();
    let view = cli.ok("layout.view", json!({}));
    let made = surface(&view, logs);
    assert!(made["definition"]["session"].is_string());
    assert_eq!(made["definition"]["custom_name"], "logs");
    assert_eq!(
        made["definition"]["cwd"].as_str(),
        canonical_a.to_str(),
        "a split with no cwd starts in the workspace directory"
    );

    let renamed = cli.ok(
        "surface.rename",
        json!({"surface_id": logs, "name": "  tail\u{7}  "}),
    );
    assert_eq!(renamed, json!({"renamed": true, "name": "tail"}));
    let view = cli.ok("layout.view", json!({}));
    assert_eq!(surface(&view, logs)["definition"]["custom_name"], "tail");

    let created = cli.ok(
        "workspace.create",
        json!({"name": "notes", "cwd": b.path()}),
    );
    assert_eq!(created["title"], "notes");
    assert_eq!(created["panes"], 1);
    let notes = created["index"].as_u64().unwrap();
    let view = cli.ok("layout.view", json!({}));
    assert_eq!(
        view["view"]["state"]["active_workspace"].as_u64(),
        Some(index),
        "workspace.create does not select the new workspace"
    );

    let focused = cli.ok("surface.focus", json!({"surface_id": logs}));
    assert_eq!(
        focused,
        json!({"focused": true, "surface_id": logs, "workspace": index, "scope": "workspace"})
    );
    let selected = cli.ok("workspace.select", json!({"index": notes}));
    assert_eq!(selected, json!({"selected": notes}));
    let view = cli.ok("layout.view", json!({}));
    assert_eq!(
        view["view"]["state"]["active_workspace"].as_u64(),
        Some(notes)
    );
    let out_of_bounds = cli
        .call("workspace.select", json!({"index": 40}))
        .expect_err("no workspace 40");
    assert!(
        out_of_bounds["message"]
            .as_str()
            .unwrap()
            .contains("index 40 is out of bounds"),
        "{out_of_bounds}"
    );

    let restored = cli.ok(
        "workspace.restore_layout",
        json!({"layout": {"type": "split", "direction": "vertical", "children": [
            {"type": "pane", "surfaces": [{"type": "terminal"}]},
            {"type": "pane", "surfaces": [{"type": "terminal"}]}
        ]}}),
    );
    assert_eq!(restored, json!({"restored": true, "panes": 2}));

    let closed = cli.ok("workspace.close", json!({"index": notes}));
    assert_eq!(closed, json!({"closed": notes}));
    let view = cli.ok("layout.view", json!({}));
    assert_eq!(
        view["view"]["state"]["workspaces"]
            .as_array()
            .unwrap()
            .len() as u64,
        notes
    );
    worker.stop();
}

#[test]
fn a_surface_name_of_a_restored_layout_names_the_pane_it_opens() {
    let home = tempfile::tempdir().unwrap();
    let worker = common::open_starting_terminals(home.path());
    let mut cli = Client::connect(home.path());
    cli.ok("workspace.up", json!({"name": "api", "panes": [{}]}));
    let before: Vec<u64> = surfaces(&cli.ok("layout.view", json!({})))
        .iter()
        .map(|known| known["id"].as_u64().unwrap())
        .collect();

    let restored = cli.ok(
        "workspace.restore_layout",
        json!({"layout": {"type": "split", "direction": "vertical", "children": [
            {"type": "pane", "surfaces": [{"type": "terminal", "name": "kept-pane"}]},
            {"type": "pane", "surfaces": [{"type": "terminal", "name": "  rl-logs  "}]},
            {"type": "pane", "surfaces": [{"type": "terminal", "name": "title", "custom_name": "chosen"}]},
            {"type": "pane", "surfaces": [{"type": "terminal"}]}
        ]}}),
    );
    assert_eq!(restored["restored"], true, "{restored}");

    let view = cli.ok("layout.view", json!({}));
    let reused = surface(&view, before[0]);
    assert_eq!(reused["definition"]["custom_name"], Value::Null, "{reused}");
    let opened: Vec<Value> = surfaces(&view)
        .into_iter()
        .filter(|known| !before.contains(&known["id"].as_u64().unwrap()))
        .map(|known| known["definition"]["custom_name"].clone())
        .collect();
    assert_eq!(opened, [json!("rl-logs"), json!("chosen"), Value::Null]);
    worker.stop();
}

#[test]
fn a_structural_method_that_carries_a_command_needs_orchestration_with_no_window() {
    let opened_by_the_environment = std::env::var_os("PANEFLOW_IPC_ORCHESTRATION").is_some()
        || std::env::var_os("PANEFLOW_IPC_SCRIPTING").is_some();
    let home = tempfile::tempdir().unwrap();
    let worker = common::open_starting_terminals(home.path());
    let mut cli = Client::connect(home.path());
    for (method, params) in [
        ("workspace.up", json!({"panes": [{"command": "make"}]})),
        ("workspace.up", json!({"panes": [{"env": {"A": "1"}}]})),
        (
            "surface.split",
            json!({"direction": "vertical", "prompt": "review"}),
        ),
        (
            "workspace.create",
            json!({"layout": {"type": "pane", "surfaces": [{"type": "terminal", "command": "make"}]}}),
        ),
    ] {
        match cli.call(method, params) {
            Err(refused) if refused["code"] == "method_not_found" => {
                assert!(
                    !opened_by_the_environment,
                    "{method} was refused although the environment opens orchestration: {refused}"
                );
                assert!(
                    refused["message"]
                        .as_str()
                        .unwrap()
                        .contains("PANEFLOW_IPC_ORCHESTRATION=1"),
                    "{refused}"
                );
            }
            other => assert!(
                opened_by_the_environment,
                "{method} passed the orchestration gate with no switch set: {other:?}"
            ),
        }
    }
    worker.stop();
}

#[test]
fn a_split_with_an_unknown_surface_or_a_missing_cwd_is_refused_like_the_window_does() {
    let home = tempfile::tempdir().unwrap();
    let worker = common::open_starting_terminals(home.path());
    let mut cli = Client::connect(home.path());
    let cwd = tempfile::tempdir().unwrap();
    cli.ok("workspace.up", json!({"panes": [{"cwd": cwd.path()}]}));
    let missing = cli
        .call(
            "surface.split",
            json!({"direction": "vertical", "surface_id": 999_999}),
        )
        .expect_err("no such surface");
    assert!(
        missing["message"]
            .as_str()
            .unwrap()
            .contains("surface_id 999999 not found"),
        "{missing}"
    );
    let bad_cwd = cli
        .call(
            "surface.split",
            json!({"direction": "vertical", "cwd": home.path().join("absent")}),
        )
        .expect_err("a cwd that does not exist");
    assert!(
        bad_cwd["message"]
            .as_str()
            .unwrap()
            .contains("cwd does not exist"),
        "{bad_cwd}"
    );
    worker.stop();
}

#[cfg(unix)]
#[test]
fn a_command_of_workspace_up_is_typed_into_its_terminal_once_the_shell_settles() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("paneflow.json"),
        serde_json::to_vec(&json!({"default_shell": "/bin/sh", "shell_integration": false, "ipc": {"orchestration": true}}))
            .unwrap(),
    )
    .unwrap();
    let core_endpoint = paneflow_home::host_endpoint_path(home.path());
    let core = paneflow_host::SessionHost::open(
        home.path(),
        &core_endpoint,
        paneflow_host::HostTimings::default(),
    )
    .expect("a host opens");
    let core_server =
        paneflow_host::ServerHandle::spawn(std::sync::Arc::clone(&core), core_endpoint.clone())
            .expect("the host serves its endpoint");
    let worker = crate::support::install(&core, Default::default()).expect("the worker opens");
    let mut cli = Client::connect(home.path());

    let opened = cli.ok(
        "workspace.up",
        json!({"panes": [{"cwd": cwd.path(), "command": "echo typed-$PANEFLOW_SURFACE_ID"}]}),
    );
    let surface_id = opened["surface_ids"][0].as_u64().unwrap();
    let view = cli.ok("layout.view", json!({}));
    let made = surface(&view, surface_id);
    assert_eq!(
        made["definition"]["command"], "echo typed-$PANEFLOW_SURFACE_ID",
        "the command is kept so an attaching window declares the agent"
    );
    let session: paneflow_config::schema::SessionId = made["definition"]["session"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let mut host = paneflow_host::HostClient::connect(
        &core_endpoint,
        &paneflow_host::protocol::ClientHello::control("worker-structural-test"),
    )
    .unwrap();
    let expected = format!("typed-{surface_id}");
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let text = host
            .text(&session)
            .map(|reply| reply.text)
            .unwrap_or_default();
        if text.lines().any(|line| line.trim() == expected) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the command never ran: {text:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let generation = host.inspect(&session).unwrap().manifest.generation;
    let _ = host.stop(&session, Some(generation));
    drop(host);
    worker.stop();
    core_server.stop().unwrap();
}

#[cfg(unix)]
#[test]
fn a_command_of_a_layout_is_typed_into_its_terminal_by_create_and_restore_layout() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("paneflow.json"),
        serde_json::to_vec(&json!({"default_shell": "/bin/sh", "shell_integration": false, "ipc": {"orchestration": true}}))
            .unwrap(),
    )
    .unwrap();
    let core_endpoint = paneflow_home::host_endpoint_path(home.path());
    let core = paneflow_host::SessionHost::open(
        home.path(),
        &core_endpoint,
        paneflow_host::HostTimings::default(),
    )
    .expect("a host opens");
    let core_server =
        paneflow_host::ServerHandle::spawn(std::sync::Arc::clone(&core), core_endpoint.clone())
            .expect("the host serves its endpoint");
    let worker = crate::support::install(&core, Default::default()).expect("the worker opens");
    let mut cli = Client::connect(home.path());

    cli.ok(
        "workspace.create",
        json!({"name": "made", "layout": {"type": "pane", "surfaces": [
            {"type": "terminal", "command": "echo created-by-layout"}
        ]}}),
    );
    cli.ok(
        "workspace.restore_layout",
        json!({"layout": {"type": "split", "direction": "vertical", "children": [
            {"type": "pane", "surfaces": [{"type": "terminal"}]},
            {"type": "pane", "surfaces": [{"type": "terminal", "command": "echo restored-by-layout"}]}
        ]}}),
    );
    let view = cli.ok("layout.view", json!({}));
    let session_running = |command: &str| -> paneflow_config::schema::SessionId {
        surfaces(&view)
            .into_iter()
            .find(|known| known["definition"]["command"] == command)
            .unwrap_or_else(|| panic!("a surface carries {command}"))["definition"]["session"]
            .as_str()
            .unwrap_or_else(|| panic!("the surface of {command} has its session"))
            .parse()
            .unwrap()
    };
    let mut host = paneflow_host::HostClient::connect(
        &core_endpoint,
        &paneflow_host::protocol::ClientHello::control("worker-structural-test"),
    )
    .unwrap();
    for (command, expected) in [
        ("echo created-by-layout", "created-by-layout"),
        ("echo restored-by-layout", "restored-by-layout"),
    ] {
        let session = session_running(command);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            let text = host
                .text(&session)
                .map(|reply| reply.text)
                .unwrap_or_default();
            if text.lines().any(|line| line.trim() == expected) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{command} never ran: {text:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        let generation = host.inspect(&session).unwrap().manifest.generation;
        let _ = host.stop(&session, Some(generation));
    }
    drop(host);
    worker.stop();
    core_server.stop().unwrap();
}

fn worktree_of(repo: &Path, name: &str, marked: bool) -> std::path::PathBuf {
    let admin = repo.join(".git").join("worktrees").join(name);
    std::fs::create_dir_all(&admin).unwrap();
    let path = repo.parent().unwrap().join(format!("wt-{name}"));
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
    if marked {
        std::fs::write(admin.join("paneflow-owner"), "owner=paneflow\n").unwrap();
    }
    path
}

#[test]
fn workspace_up_with_no_window_records_only_the_worktrees_paneflow_owns() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let owned = worktree_of(&repo, "feat", true);
    let foreign = worktree_of(&repo, "other", false);
    let worker = common::open_starting_terminals(home.path());
    let mut cli = Client::connect(home.path());
    let opened = cli.ok(
        "workspace.up",
        json!({"name": "wt", "panes": [
            {"cwd": owned, "managed_worktree": {"path": owned, "repo_root": repo, "branch": "feat", "teardown": "auto"}},
            {"cwd": foreign, "managed_worktree": {"path": foreign, "repo_root": repo, "branch": "other", "teardown": "auto"}}
        ]}),
    );
    let index = opened["index"].as_u64().unwrap() as usize;
    let view = cli.ok("layout.view", json!({}));
    let ws = &view["view"]["state"]["workspaces"][index];
    let recorded = ws["extras"]["managed_worktrees"].as_array().unwrap();
    assert_eq!(recorded.len(), 1, "{ws}");
    assert_eq!(recorded[0]["path"].as_str(), owned.to_str());
    assert_eq!(recorded[0]["branch"], "feat");
    assert_eq!(recorded[0]["teardown"], "auto");
    let tabs = ws["tabs"].as_array().unwrap();
    assert!(
        tabs.iter()
            .any(|tab| tab["worktree"].as_str() == owned.to_str()),
        "the owned worktree has its tab: {ws}"
    );
    assert!(
        tabs.iter()
            .all(|tab| tab["worktree"].as_str() != foreign.to_str()),
        "a foreign directory is not bound as a worktree: {ws}"
    );
    worker.stop();
}

struct LaneCaller {
    lane: std::sync::Arc<dyn paneflow_host::worker_lane::WorkerLane>,
    client_id: &'static str,
    principal: paneflow_api::Principal,
}

impl LaneCaller {
    fn call(&self, method: &str, params: Value) -> Result<Value, Value> {
        self.lane
            .call(
                &paneflow_host::worker_lane::LaneCaller {
                    client_id: self.client_id,
                    principal: &self.principal,
                    peer: None,
                },
                method,
                params,
            )
            .map_err(|e| json!({"code": e.code, "message": e.message, "data": e.data}))
    }

    fn ok(&self, method: &str, params: Value) -> Value {
        self.call(method, params)
            .unwrap_or_else(|error| panic!("{method} failed: {error}"))
    }
}

fn workspace_tab(view: &Value, title: &str) -> (u64, u64) {
    let ws = view["view"]["state"]["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|ws| ws["title"] == title)
        .unwrap_or_else(|| panic!("{title} is in the view"));
    let tab = &ws["tabs"][0];
    (
        tab["id"].as_u64().unwrap(),
        tab["root"]["id"].as_u64().unwrap(),
    )
}

fn titles(caller: &LaneCaller) -> Vec<String> {
    caller.ok("layout.view", json!({}))["view"]["state"]["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|ws| ws["title"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_tab_a_window_holds_unsaved_outlives_every_other_caller_until_that_window_lets_it_go() {
    let home = tempfile::tempdir().unwrap();
    let server = common::open_starting_terminals(home.path());
    let lane = server.lane();
    let caller = |client_id, principal| LaneCaller {
        lane: lane.clone(),
        client_id,
        principal,
    };
    let cli = caller("cli", paneflow_api::Principal::External);
    let window = caller("window-a", paneflow_api::Principal::Window);
    let other_window = caller("window-b", paneflow_api::Principal::Window);
    let pane = caller(
        "pane",
        paneflow_api::Principal::Pane {
            session: "s-caller".into(),
            workspace: None,
        },
    );
    for name in ["alpha", "beta", "gamma"] {
        cli.ok("workspace.create", json!({"name": name}));
    }
    let view = cli.ok("layout.view", json!({}));
    let (alpha_tab, _) = workspace_tab(&view, "alpha");
    let (beta_tab, beta_pane) = workspace_tab(&view, "beta");
    let (gamma_tab, _) = workspace_tab(&view, "gamma");
    let hold = json!({"tabs": [
        {"tab_id": alpha_tab, "files": ["notes.md"]},
        {"tab_id": beta_tab, "files": ["main.rs", "lib.rs"]},
        {"tab_id": gamma_tab, "files": ["draft.txt"]},
    ]});
    assert!(
        pane.call("layout.hold_unsaved", hold.clone()).is_err(),
        "only a Paneflow window reports unsaved files"
    );
    assert_eq!(window.ok("layout.hold_unsaved", hold), json!({"held": 3}));

    let refused = cli
        .call("workspace.close", json!({"index": 1}))
        .expect_err("closing beta would lose its unsaved files");
    assert_eq!(
        refused["code"],
        paneflow_api::methods::layout::ERR_UNSAVED_CHANGES
    );
    assert_eq!(
        refused["data"],
        json!({"reason": "unsaved", "tab_ids": [beta_tab], "files": ["lib.rs", "main.rs"]})
    );
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("lib.rs, main.rs"),
        "{refused}"
    );
    let close_tab = json!({"ops": [{"op": "close_tab", "tab": beta_tab, "keep_sessions": false}]});
    let refused = other_window
        .call("layout.apply", close_tab.clone())
        .expect_err("another window cannot close the tab either");
    assert_eq!(refused["data"]["reason"], "unsaved");
    let refused = cli
        .call(
            "layout.apply",
            json!({"ops": [{"op": "close_pane", "pane": beta_pane, "keep_undo": false}]}),
        )
        .expect_err("closing the last pane would empty the tab");
    assert_eq!(refused["data"]["tab_ids"], json!([beta_tab]));
    assert_eq!(titles(&cli), ["alpha", "beta", "gamma"], "nothing closed");

    cli.ok("workspace.select", json!({"index": 1}));
    let restored = cli.ok(
        "workspace.restore_layout",
        json!({"layout": {"type": "split", "direction": "vertical", "children": [
            {"type": "pane", "surfaces": [{}]},
            {"type": "pane", "surfaces": [{}]}
        ]}}),
    );
    assert_eq!(
        restored["panes"], 2,
        "restoring keeps the held tab: {restored}"
    );
    let view = cli.ok("layout.view", json!({}));
    let beta_after = &view["view"]["state"]["workspaces"][1];
    assert_eq!(beta_after["title"], "beta");
    assert_eq!(beta_after["tabs"][0]["id"], beta_tab, "{beta_after}");
    assert_eq!(
        beta_after["tabs"][0]["root"]["kind"], "split",
        "{beta_after}"
    );

    window.ok("layout.apply", close_tab);
    assert_eq!(
        titles(&cli),
        ["alpha", "gamma"],
        "the window closes its own tab after asking its user"
    );
    lane.client_ended("window-a");
    assert_eq!(
        cli.ok("workspace.close", json!({"index": 1})),
        json!({"closed": 1}),
        "the hold ends with the window's connection"
    );
    assert_eq!(titles(&cli), ["alpha"]);
    server.stop();
}

fn held_titles(control: &mut HostControl) -> Vec<String> {
    control.request("layout.view", json!({})).unwrap()["view"]["state"]["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|ws| ws["title"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_hold_ends_as_soon_as_its_window_connection_drops_without_closing() {
    let home = tempfile::tempdir().unwrap();
    let server = common::open_starting_terminals(home.path());
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let mut cli = HostControl::connect(&endpoint, "hold-drop-cli").unwrap();
    for name in ["alpha", "beta", "gamma"] {
        cli.request("workspace.create", json!({"name": name}))
            .unwrap();
    }
    let view = cli.request("layout.view", json!({})).unwrap();
    let (beta_tab, _) = workspace_tab(&view, "beta");
    let (gamma_tab, _) = workspace_tab(&view, "gamma");
    let mut window = HostControl::window(&endpoint, "paneflow-desktop-hold-test").unwrap();
    assert_eq!(
        window
            .request(
                "layout.hold_unsaved",
                json!({"tabs": [
                    {"tab_id": beta_tab, "files": ["main.rs"]},
                    {"tab_id": gamma_tab, "files": ["draft.txt"]},
                ]}),
            )
            .unwrap(),
        json!({"held": 2})
    );
    let refused = cli
        .call("workspace.close", json!({"index": 1}), REPLY_WAIT)
        .expect_err("the window holds beta");
    assert_eq!(refused["data"]["reason"], "unsaved", "{refused}");

    window.drop_without_close();
    let mut relaunched = HostControl::window(&endpoint, "paneflow-desktop-hold-test").unwrap();
    let close_beta = json!({"ops": [{"op": "close_tab", "tab": beta_tab, "keep_sessions": false}]});
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        match relaunched.call("layout.apply", close_beta.clone(), REPLY_WAIT) {
            Ok(_) => break,
            Err(error) => {
                assert_eq!(error["data"]["reason"], "unsaved", "{error}");
                assert!(
                    std::time::Instant::now() < deadline,
                    "the dropped window's hold still refuses its relaunch: {error}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
    assert!(!held_titles(&mut cli).contains(&"beta".to_string()));
    let gamma = held_titles(&mut cli)
        .iter()
        .position(|title| title == "gamma")
        .expect("gamma");
    assert_eq!(
        cli.request("workspace.close", json!({"index": gamma}))
            .unwrap(),
        json!({"closed": 1}),
        "a script closes the dropped window's other tab at once"
    );
    drop(relaunched);
    server.stop();
}
