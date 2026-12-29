#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "workspace_view/closed_worktrees.rs"]
mod closed_worktrees;
#[path = "workspace_view/detached.rs"]
mod detached;
#[path = "workspace_view/groups.rs"]
mod groups;
#[path = "workspace_view/key_sequences.rs"]
mod key_sequences;
#[path = "workspace_view/labels_and_limits.rs"]
mod labels_and_limits;
#[path = "workspace_view/launch_input.rs"]
mod launch_input;
#[path = "workspace_view/navigation.rs"]
mod navigation;
#[path = "workspace_view/owners.rs"]
mod owners;
#[path = "workspace_view/repeated_creation.rs"]
mod repeated_creation;
#[path = "workspace_view/replaced_session.rs"]
mod replaced_session;
#[path = "workspace_view/round_trip.rs"]
mod round_trip;
#[path = "workspace_view/script_surfaces.rs"]
mod script_surfaces;
#[path = "workspace_view/set_aside.rs"]
mod set_aside;
#[path = "workspace_view/targets.rs"]
mod targets;
#[path = "workspace_view/terminal_reads.rs"]
mod terminal_reads;
#[path = "workspace_view/undo.rs"]
mod undo;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use paneflow_host::protocol::ClientHello;
use paneflow_host::{HostClient, HostClientError};
use paneflow_wire::client::{Control, Opened};
use paneflow_wire::link::{Link, LinkError, LinkEvent, LinkHello};
use serde_json::{Value, json};

const PATIENCE: Duration = Duration::from_secs(30);
const PLACEHOLDER: u64 = 1 << 52;

struct Server {
    home: PathBuf,
    child: Option<Child>,
}

impl Server {
    fn endpoint(&self) -> PathBuf {
        paneflow_home::host_endpoint_path(&self.home)
    }

    fn answering_client(&self) -> Result<HostClient, HostClientError> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let hello = ClientHello::local("workspace-view-test");
            match HostClient::connect(&self.endpoint(), &hello) {
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                connected => return connected,
            }
        }
    }

    fn stop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        let shutdown = self
            .answering_client()
            .and_then(|mut client| client.shut_down(json!({"force": true})));
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
        if !std::thread::panicking() {
            panic!("server still running after {PATIENCE:?}, shutdown result: {shutdown:?}");
        }
    }
}

impl Server {
    fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn configured_home() -> tempfile::TempDir {
    let home = tempfile::tempdir().expect("a home");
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
    home
}

fn start_server(home: &Path) -> Server {
    start_server_with(home, &[])
}

fn start_server_with(home: &Path, inherited: &[(&str, &str)]) -> Server {
    serve(home, inherited, &[])
}

fn restart_server(home: &Path) -> Server {
    serve(home, &[], &["--restore"])
}

fn serve(home: &Path, inherited: &[(&str, &str)], options: &[&str]) -> Server {
    let child = Command::new(PathBuf::from(env!("CARGO_BIN_EXE_paneflow-server")))
        .arg("--home")
        .arg(home)
        .arg("serve")
        .args(options)
        .env("PANEFLOW_TEST_LAUNCH_RESPONSE_BUDGET_MS", "25000")
        .envs(inherited.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the server starts");
    let server = Server {
        home: home.to_path_buf(),
        child: Some(child),
    };
    server
        .answering_client()
        .unwrap_or_else(|error| panic!("the server never answered: {error}"));
    server
}

fn open_link(server: &Server, kind: &str) -> (Link, Receiver<LinkEvent>) {
    Link::open_with_channel(
        &server.endpoint(),
        LinkHello::new(kind, "workspace-view-test", "0"),
    )
    .expect("the link opens")
}

fn call(link: &Link, method: &str, params: Value) -> Value {
    link.call(method, params, PATIENCE)
        .unwrap_or_else(|error| panic!("{method} failed: {error}"))
}

fn wait_for_init_lua(link: &Link) {
    let deadline = Instant::now() + PATIENCE;
    while !call(link, "config.status", json!({}))["loaded_at_ms"].is_u64() {
        assert!(Instant::now() < deadline, "init.lua never loaded");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn refusal(link: &Link, method: &str, params: Value) -> LinkError {
    link.call(method, params, PATIENCE)
        .expect_err(&format!("{method} should fail"))
}

fn fixture() -> String {
    PathBuf::from(env!("CARGO_BIN_EXE_paneflow-session-fixture"))
        .display()
        .to_string()
}

fn create_workspace(link: &Link, name: &str, command: Option<String>) -> u64 {
    let mut params = json!({"name": name, "cwd": std::env::temp_dir().display().to_string()});
    if let Some(command) = command {
        params["layout"] = json!({"type": "pane", "surfaces": [{"command": command}]});
    }
    call(link, "workspace.create", params);
    let listed = call(link, "workspace.list", json!({}));
    listed["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["title"] == name)
        .and_then(|row| row["workspace_id"].as_u64())
        .unwrap_or_else(|| panic!("workspace.list names no {name}: {listed}"))
}

fn view(link: &Link, workspace: u64) -> Value {
    call(link, "workspace.view", json!({"workspace_id": workspace}))
}

fn revision(link: &Link, workspace: u64) -> u64 {
    view(link, workspace)["revision"]
        .as_u64()
        .expect("a revision")
}

fn first_surface(view: &Value) -> u64 {
    view["tabs"][0]["panes"][0]["surface"]["surface_id"]
        .as_u64()
        .unwrap_or_else(|| panic!("the view holds no surface: {view}"))
}

fn first_pane(view: &Value) -> u64 {
    view["tabs"][0]["panes"][0]["pane_id"]
        .as_u64()
        .unwrap_or_else(|| panic!("the view holds no pane: {view}"))
}

fn focused_slot(view: &Value) -> u64 {
    let tab = &view["tabs"][0];
    tab["panes"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|pane| pane["pane_id"] == tab["focused_pane_id"])
        .and_then(|pane| pane["slot_id"].as_u64())
        .unwrap_or_else(|| panic!("no pane is focused: {view}"))
}

fn bound_session(link: &Link, workspace: u64) -> String {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let view = view(link, workspace);
        if let Some(session) = view["tabs"][0]["panes"][0]["surface"]["session"].as_str() {
            return session.to_string();
        }
        assert!(Instant::now() < deadline, "no session was bound: {view}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn next_event(
    received: &Receiver<LinkEvent>,
    mut wanted: impl FnMut(&str, &Value) -> bool,
) -> Value {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "the awaited event never arrived");
        if let Ok(LinkEvent::Event {
            event_type,
            payload,
        }) = received.recv_timeout(left)
            && wanted(&event_type, &payload)
        {
            return payload;
        }
    }
}

fn events_until(
    received: &Receiver<LinkEvent>,
    last: impl Fn(&str, &Value) -> bool,
) -> Vec<(String, Value)> {
    let deadline = Instant::now() + PATIENCE;
    let mut seen = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "the awaited event never arrived: {seen:?}");
        if let Ok(LinkEvent::Event {
            event_type,
            payload,
        }) = received.recv_timeout(left)
        {
            let done = last(&event_type, &payload);
            seen.push((event_type, payload));
            if done {
                return seen;
            }
        }
    }
}

fn quiet_for(received: &Receiver<LinkEvent>, wait: Duration) -> Vec<(String, Value)> {
    let deadline = Instant::now() + wait;
    let mut seen = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return seen;
        }
        if let Ok(LinkEvent::Event {
            event_type,
            payload,
        }) = received.recv_timeout(left)
        {
            seen.push((event_type, payload));
        }
    }
}

#[test]
fn workspace_view_returns_the_structure_with_a_revision_that_rises_with_each_layout_change() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, received) = open_link(&server, "app");
    let workspace = create_workspace(&link, "viewed", None);

    let first = view(&link, workspace);
    assert_eq!(first["workspace_id"], workspace, "{first}");
    assert_eq!(first["title"], "viewed", "{first}");
    let tab = &first["tabs"][0];
    assert_eq!(first["active_tab_id"], tab["tab_id"], "{first}");
    assert_eq!(tab["root"]["kind"], "pane", "{first}");
    assert_eq!(
        tab["root"]["pane_id"], tab["panes"][0]["pane_id"],
        "{first}"
    );
    assert_eq!(
        tab["focused_pane_id"], tab["panes"][0]["pane_id"],
        "{first}"
    );
    assert!(tab["zoomed_pane_id"].is_null(), "{first}");
    assert!(tab.get("name").is_some(), "{first}");
    let surface = &tab["panes"][0]["surface"];
    assert_eq!(surface["type"], "terminal", "{first}");
    assert!(
        surface.get("owner").is_some() && surface.get("name").is_some(),
        "{first}"
    );
    assert_eq!(
        tab["panes"][0]["slot_id"], tab["root"]["slot_id"],
        "{first}"
    );
    let listed = call(&link, "workspace.list", json!({}));
    let row = listed["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["workspace_id"] == workspace)
        .cloned()
        .unwrap();
    assert_eq!(row["title"], "viewed", "{listed}");
    assert!(row["revision"].as_u64().is_some(), "{listed}");
    bound_session(&link, workspace);

    let attached = call(
        &link,
        "workspace.attach",
        json!({"workspace_id": workspace}),
    );
    assert_eq!(attached["workspace_ids"], json!([workspace]), "{attached}");
    let before = revision(&link, workspace);
    call(
        &link,
        "surface.split",
        json!({"surface_id": first_surface(&first), "direction": "vertical"}),
    );
    let announced = next_event(&received, |kind, payload| {
        kind == "workspace_view_changed"
            && payload["workspace_id"] == workspace
            && payload["data"]["revision"].as_u64() > Some(before)
    });
    assert!(
        announced.get("tabs").is_none() && announced["data"].get("view").is_none(),
        "the announcement carries no view: {announced}"
    );
    let after = view(&link, workspace);
    assert!(after["revision"].as_u64() > Some(before), "{after}");
    assert_eq!(
        after["tabs"][0]["focused_pane_id"],
        first["tabs"][0]["focused_pane_id"]
    );
    let split = &after["tabs"][0]["root"];
    assert_eq!(split["kind"], "split", "{after}");
    assert_eq!(split["direction"], "vertical", "{after}");
    assert!(split["split_id"].as_u64().is_some(), "{after}");
    let ratios: Vec<f64> = split["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|child| child["ratio"].as_f64().unwrap())
        .collect();
    assert_eq!(ratios.len(), 2, "{after}");

    let unknown = refusal(
        &link,
        "workspace.view",
        json!({"workspace_id": 987_654_321}),
    );
    assert_eq!(unknown.code, "not_found", "{unknown}");
    link.close();
}

#[test]
fn a_terminal_title_or_agent_state_change_raises_no_revision() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _received) = open_link(&server, "app");
    let command = format!(
        "{} emit --after=500 \"0;pf-view-title\" \"7501;state=working\"",
        fixture()
    );
    let workspace = create_workspace(&link, "titled", Some(command));
    let session = bound_session(&link, workspace);
    let deadline = Instant::now() + PATIENCE;
    loop {
        let read = call(&link, "surface.read", json!({"session": session}));
        if read["text"]
            .as_str()
            .is_some_and(|text| text.contains("fixture emit"))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the fixture never started: {read}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let before = revision(&link, workspace);
    let deadline = Instant::now() + PATIENCE;
    loop {
        let listed = call(&link, "surface.list", json!({}));
        let titled = listed.to_string().contains("pf-view-title");
        if titled {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the title never reached the server: {listed}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(revision(&link, workspace), before);
    link.close();
}

#[test]
fn workspaces_changed_announces_an_added_renamed_or_removed_workspace() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, received) = open_link(&server, "app");
    let first = create_workspace(&link, "kept", None);
    let attached = call(&link, "workspace.attach_all", json!({}));
    assert_eq!(attached["event_scope"], "workspace", "{attached}");
    assert!(attached["workspace_ids"].is_null(), "{attached}");
    assert_eq!(attached["workspaces"][0]["workspace_id"], first);
    assert_eq!(attached["workspaces"].as_array().map(Vec::len), Some(1));

    let second = create_workspace(&link, "added", None);
    next_event(&received, |kind, _| kind == "workspaces_changed");
    let mut rename = json!({"op": "rename_workspace", "workspace": second, "title": "renamed"});
    call(&link, "layout.apply", json!({"ops": [rename.take()]}));
    next_event(&received, |kind, _| kind == "workspaces_changed");
    call(
        &link,
        "layout.apply",
        json!({"ops": [{"op": "close_workspace", "workspace": second, "focus": false}]}),
    );
    next_event(&received, |kind, _| kind == "workspaces_changed");
    let listed = call(&link, "workspace.list", json!({}));
    let ids: Vec<u64> = listed["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["workspace_id"].as_u64())
        .collect();
    assert_eq!(ids, vec![first], "{listed}");
    link.close();
}

#[test]
fn a_guarded_layout_batch_refuses_a_surface_moved_by_another_window() {
    let home = configured_home();
    let server = start_server(home.path());
    let (first, _) = open_link(&server, "app");
    let (second, _) = open_link(&server, "app");
    let from = call(
        &first,
        "workspace.create",
        json!({"name":"origin","cwd":home.path()}),
    );
    let into = call(
        &first,
        "workspace.create",
        json!({"name":"destination","cwd":home.path()}),
    );
    let tab = &from["tabs"][0]["tab_id"];
    let surface = &from["tabs"][0]["panes"][0]["surface"]["surface_id"];
    call(
        &second,
        "layout.apply",
        json!({"ops":[{"op":"move_tab","tab":tab,"workspace":into["workspace_id"]}]}),
    );
    let request = |workspace: &Value| {
        json!({
            "ops":[{"op":"rename_surface","surface":surface,"name":"guarded"}],
            "guards":[{"surface_id":surface,"workspace_id":workspace,"tab_id":tab}],
        })
    };
    let error = first
        .call("layout.apply", request(&from["workspace_id"]), PATIENCE)
        .unwrap_err();
    let message = error.to_string();
    assert!(
        message.contains("no longer in the requested workspace or tab"),
        "{message}"
    );
    let current = || call(&first, "surface.describe", json!({"surface_id":surface}));
    assert_ne!(current()["surface"]["label"], "guarded");
    assert_eq!(current()["surface"]["workspace_id"], into["workspace_id"]);
    call(&first, "layout.apply", request(&into["workspace_id"]));
    assert_eq!(current()["surface"]["label"], "guarded");
}

#[test]
fn a_restarted_server_serves_revisions_above_every_revision_served_before() {
    let home = configured_home();
    let mut server = start_server(home.path());
    let (link, _received) = open_link(&server, "cli");
    let workspace = create_workspace(&link, "durable", None);
    let first = view(&link, workspace);
    call(
        &link,
        "surface.split",
        json!({"surface_id": first_surface(&first), "direction": "horizontal"}),
    );
    let served = revision(&link, workspace);
    link.close();
    server.stop();

    let restarted = start_server(home.path());
    let (link, _received) = open_link(&restarted, "cli");
    let listed = call(&link, "workspace.list", json!({}));
    let again = listed["workspaces"][0]["workspace_id"].as_u64().unwrap();
    assert_eq!(again, workspace, "{listed}");
    assert!(revision(&link, workspace) > served);
    link.close();
}

#[test]
fn surface_ownership_does_not_follow_a_tab_to_an_unattached_workspace() {
    let home = configured_home();
    let server = start_server(home.path());
    let (a, _events) = open_link(&server, "app");
    let (b, _other_events) = open_link(&server, "app");
    let source = create_workspace(&a, "source", None);
    let destination = create_workspace(&b, "destination", None);
    let session = bound_session(&a, source);
    let tab = view(&a, source)["tabs"][0]["tab_id"].clone();
    call(&a, "workspace.attach", json!({"workspace_id":source}));
    call(&b, "workspace.attach", json!({"workspace_id":destination}));
    call(&a, "surface.own", json!({"session":session,"mode":"take"}));
    call(
        &a,
        "layout.apply",
        json!({"ops":[{"op":"move_tab","tab":tab,"workspace":destination}]}),
    );
    let resize = json!({"session":session,"cols":98,"rows":27});
    assert_eq!(
        refusal(&a, "terminal.resize", resize.clone()).code,
        "refused"
    );
    assert_eq!(
        call(
            &b,
            "surface.own",
            json!({"session":session,"mode":"request"})
        )["owner"],
        b.client_id()
    );
    assert_eq!(call(&b, "terminal.resize", resize)["cols"], 98);
}

#[test]
fn a_restarted_terminal_stays_with_the_window_that_owned_it() {
    let home = configured_home();
    let server = start_server(home.path());
    let (owner, _events) = open_link(&server, "app");
    let (other, _other_events) = open_link(&server, "app");
    let workspace = create_workspace(&owner, "shared", None);
    let session = bound_session(&owner, workspace);
    for link in [&owner, &other] {
        call(link, "workspace.attach", json!({"workspace_id":workspace}));
    }
    let own = json!({
        "session":session, "mode":"take", "preferred_size":{"cols":101,"rows":31}
    });
    call(&owner, "surface.own", own);
    call(&owner, "session.stop", json!({"session":session}));
    call(&owner, "session.restart", json!({"session":session}));

    let resize = json!({"session":session,"cols":72,"rows":21});
    assert_eq!(
        call(&other, "terminal.resize", resize.clone())["owner"],
        owner.client_id()
    );
    assert_eq!(refusal(&other, "session.resize", resize).code, "refused");
    let known = call(&owner, "session.inspect", json!({"session":session}));
    assert_eq!(known["generation"], 2, "{known}");
    assert_eq!(known["launch"]["cols"], 101, "{known}");
    let resize = json!({"session":session,"cols":102,"rows":32});
    call(&owner, "terminal.resize", resize);
    let known = call(&owner, "session.inspect", json!({"session":session}));
    assert_eq!(known["launch"]["cols"], 102, "{known}");
    owner.close();
    other.close();
}

#[test]
fn surface_ownership_needs_the_target_workspace_even_when_named_by_session() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "owned", None);
    let session = bound_session(&link, workspace);
    let surface = first_surface(&view(&link, workspace));
    let target = json!({"workspace_id":workspace,"surface_id":surface,"mode":"take"});
    call(&link, "workspace.attach_all", json!({"event_scope":"all"}));
    assert_eq!(
        refusal(&link, "surface.own", target.clone()).code,
        "bad_request"
    );
    assert_eq!(
        refusal(&link, "surface.own", json!({"session":session})).code,
        "bad_request"
    );
    call(&link, "workspace.attach", json!({"workspace_id":workspace}));
    assert_eq!(
        call(&link, "surface.own", target.clone())["owner"],
        link.client_id()
    );
    call(
        &link,
        "client.unfollow",
        json!({"method":"workspace.attach"}),
    );
    assert_eq!(refusal(&link, "surface.own", target).code, "bad_request");
    let resize = json!({"session":session, "cols":94, "rows":30});
    assert_eq!(refusal(&link, "terminal.resize", resize).code, "refused");
    link.close();
}

#[test]
fn workspace_attach_delivers_one_workspace_and_attach_all_with_scope_all_adds_terminal_events() {
    let home = configured_home();
    let server = start_server(home.path());
    let (setup, _) = open_link(&server, "cli");
    let watched = create_workspace(&setup, "watched", None);
    let other = create_workspace(&setup, "other", None);
    let watched_view = view(&setup, watched);
    let other_view = view(&setup, other);

    let (one, one_events) = open_link(&server, "app");
    call(&one, "workspace.attach", json!({"workspace_id": watched}));
    call(
        &setup,
        "surface.split",
        json!({"surface_id": first_surface(&other_view), "direction": "vertical"}),
    );
    call(
        &setup,
        "surface.split",
        json!({"surface_id": first_surface(&watched_view), "direction": "vertical"}),
    );
    let seen = events_until(&one_events, |kind, payload| {
        kind == "workspace_view_changed" && payload["workspace_id"] == watched
    });
    assert!(
        seen.iter().all(|(_, payload)| payload["workspace_id"]
            .as_u64()
            .is_none_or(|id| id == watched)),
        "an event of another workspace reached a client attached to one: {seen:?}"
    );
    assert!(
        seen.iter().any(|(kind, _)| kind == "pane.created"),
        "{seen:?}"
    );
    let unknown = refusal(
        &one,
        "workspace.attach",
        json!({"workspace_id": 987_654_321}),
    );
    assert_eq!(unknown.code, "not_found", "{unknown}");

    let (all, all_events) = open_link(&server, "app");
    let attached = call(&all, "workspace.attach_all", json!({"event_scope": "all"}));
    assert_eq!(attached["event_scope"], "all", "{attached}");
    let (structural, structural_events) = open_link(&server, "app");
    call(&structural, "workspace.attach_all", json!({}));
    let command = format!("{} emit --after=500 \"0;pf-scope-title\"", fixture());
    let titled = create_workspace(&setup, "titled", Some(command));
    next_event(&all_events, |kind, payload| {
        kind == "workspace_view_changed" && payload["workspace_id"] == titled
    });
    let terminal = next_event(&all_events, |kind, payload| {
        kind == "surface_event" && payload["payload"]["title"] == "pf-scope-title"
    });
    assert!(terminal["session"].as_str().is_some(), "{terminal}");
    let mut seen = events_until(&structural_events, |kind, payload| {
        kind == "workspace_view_changed" && payload["workspace_id"] == titled
    });
    seen.extend(quiet_for(&structural_events, Duration::from_millis(500)));
    assert!(
        seen.iter()
            .all(|(kind, _)| !kind.starts_with("terminal.") && kind != "surface_event"),
        "the workspace scope sent terminal events: {seen:?}"
    );
    for open in [setup, one, all, structural] {
        open.close();
    }
}

#[test]
fn a_tab_event_arrives_before_the_view_change_and_attachments_survive_a_resumed_connection() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, received) = open_link(&server, "app");
    let workspace = create_workspace(&link, "tabs", None);
    call(
        &link,
        "workspace.attach",
        json!({"workspace_id": workspace}),
    );
    let first_id = link.client_id();

    let open_tab = json!({"ops": [{"op": "open_tab", "workspace": workspace,
        "tab": {"id": PLACEHOLDER, "name": "second", "worktree": null, "root": null},
        "fill_empty_active": false}]});
    let applied = call(&link, "layout.apply", open_tab);
    let tab = applied["ids"][PLACEHOLDER.to_string()].as_u64().unwrap();
    let seen = events_until(&received, |kind, _| kind == "workspace_view_changed");
    let created = seen
        .iter()
        .position(|(kind, payload)| kind == "tab.created" && payload["tab_id"] == tab);
    assert!(
        created.is_some(),
        "no tab.created before the view change: {seen:?}"
    );

    let original = view(&link, workspace)["tabs"][0]["tab_id"]
        .as_u64()
        .unwrap();
    assert_ne!(original, tab);
    for op in [
        json!({"op": "rename_tab", "tab": tab, "name": "renamed"}),
        json!({"op": "select_tab", "tab": original}),
        json!({"op": "close_tab", "tab": tab}),
    ] {
        let kind_wanted = match op["op"].as_str().unwrap() {
            "rename_tab" => "tab.renamed",
            "select_tab" => "tab.selected",
            _ => "tab.closed",
        };
        call(&link, "layout.apply", json!({"ops": [op]}));
        let seen = events_until(&received, |kind, _| kind == "workspace_view_changed");
        let kinds: Vec<&str> = seen.iter().map(|(kind, _)| kind.as_str()).collect();
        let event = kinds.iter().position(|kind| *kind == kind_wanted);
        assert!(
            event.is_some_and(|at| at < kinds.len() - 1),
            "{kind_wanted} did not come before the view change: {kinds:?}"
        );
    }

    link.drop_connection_for_test();
    let deadline = Instant::now() + PATIENCE;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "the link never reconnected");
        if let Ok(LinkEvent::Connected {
            client_id, resumed, ..
        }) = received.recv_timeout(left)
        {
            assert_eq!((client_id, resumed), (first_id.clone(), true));
            break;
        }
    }
    let before = revision(&link, workspace);
    call(
        &link,
        "layout.apply",
        json!({"ops": [{"op": "rename_workspace", "workspace": workspace, "title": "resumed"}]}),
    );
    next_event(&received, |kind, payload| {
        kind == "workspace_view_changed"
            && payload["workspace_id"] == workspace
            && payload["data"]["revision"].as_u64() > Some(before)
    });
    link.close();
}

#[test]
fn client_bootstrap_returns_status_list_view_and_tickets_and_falls_back_to_the_active_workspace() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _received) = open_link(&server, "app");
    let first = create_workspace(&link, "first", None);
    let second = create_workspace(&link, "second", None);
    let session = bound_session(&link, second);
    bound_session(&link, first);

    let booted = call(
        &link,
        "client.bootstrap",
        json!({"preferred_workspace_id": second}),
    );
    assert!(booted["status"].is_object(), "{booted}");
    assert_eq!(
        booted["workspaces"].as_array().map(Vec::len),
        Some(2),
        "{booted}"
    );
    assert_eq!(booted["view"]["workspace_id"], second, "{booted}");
    let tickets = booted["tickets"].as_array().unwrap();
    assert_eq!(tickets.len(), 1, "{booted}");
    assert_eq!(tickets[0]["session"], session, "{booted}");
    assert_eq!(
        tickets[0]["ticket"].as_str().map(str::len),
        Some(22),
        "{booted}"
    );

    let active = booted["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["active"] == true)
        .and_then(|row| row["workspace_id"].as_u64())
        .unwrap();
    let fallback = call(
        &link,
        "client.bootstrap",
        json!({"preferred_workspace_id": 987_654_321}),
    );
    assert_eq!(fallback["view"]["workspace_id"], active, "{fallback}");
    link.close();
}

#[test]
fn layout_apply_runs_ops_in_order_assigns_every_new_id_and_is_all_or_nothing() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _received) = open_link(&server, "app");
    let workspace = create_workspace(&link, "applied", None);
    let before = view(&link, workspace);
    let target = first_pane(&before);
    let pane = PLACEHOLDER + 1;
    let surface = PLACEHOLDER + 2;

    let applied = call(
        &link,
        "layout.apply",
        json!({"ops": [
            {"op": "split", "target": target, "direction": "vertical", "edge": "after",
             "pane": {"id": pane, "surfaces": [{"id": surface, "definition": {"surface_type": "terminal"}}], "active": 0},
             "focus": false},
            {"op": "focus_pane", "pane": pane},
        ]}),
    );
    let new_pane = applied["ids"][pane.to_string()].as_u64().unwrap();
    let new_surface = applied["ids"][surface.to_string()].as_u64().unwrap();
    assert!(
        new_pane < PLACEHOLDER && new_surface < PLACEHOLDER,
        "{applied}"
    );
    let revision_after = applied["revisions"][workspace.to_string()]
        .as_u64()
        .unwrap();
    assert!(
        revision_after > before["revision"].as_u64().unwrap(),
        "{applied}"
    );
    let after = view(&link, workspace);
    assert_eq!(focused_slot(&after), new_pane, "{after}");
    assert!(
        after["tabs"][0]["panes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["slot_id"] == new_pane
                && entry["surface"]["surface_id"] == new_surface),
        "{after}"
    );

    let unchanged = revision(&link, workspace);
    let failed = refusal(
        &link,
        "layout.apply",
        json!({"ops": [
            {"op": "focus_pane", "pane": target},
            {"op": "focus_pane", "pane": 987_654_321},
        ]}),
    );
    assert_eq!(failed.code, "not_found", "{failed}");
    let kept = view(&link, workspace);
    assert_eq!(kept["revision"], unchanged, "{kept}");
    assert_eq!(focused_slot(&kept), new_pane, "{kept}");

    let chosen = refusal(
        &link,
        "layout.apply",
        json!({"ops": [{"op": "split", "target": target, "direction": "vertical", "edge": "after",
            "pane": {"id": 5, "surfaces": [{"id": 6, "definition": {"surface_type": "terminal"}}], "active": 0},
            "focus": false}]}),
    );
    assert_eq!(
        chosen.code, "refused",
        "a client-chosen id is refused: {chosen}"
    );

    for retired in ["layout.lease_ids", "layout.adopt"] {
        let error = refusal(&link, retired, json!({}));
        assert_eq!(error.code, "method_not_found", "{retired}: {error}");
    }
    link.close();
}

#[test]
fn back_to_back_requests_on_one_connection_apply_in_order_and_two_clients_converge() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _received) = open_link(&server, "app");
    let workspace = create_workspace(&link, "ordered", None);
    let target = first_pane(&view(&link, workspace));
    let placeholder = PLACEHOLDER + 7;
    let split = json!({"ops": [{"op": "split", "target": target, "direction": "horizontal",
        "edge": "after",
        "pane": {"id": placeholder, "surfaces": [{"id": placeholder + 1, "definition": {"surface_type": "terminal"}}], "active": 0},
        "focus": false}]});
    let applied = call(&link, "layout.apply", split);
    let created = applied["ids"][placeholder.to_string()].as_u64().unwrap();
    let hello = LinkHello::new("app", "workspace-view-test", "0").message(None);
    let Opened::Welcome(mut pipelined) =
        Control::open(&server.endpoint(), &hello, PATIENCE).expect("the control upgrade answers")
    else {
        panic!("the control connection was not welcomed");
    };
    let focus = pipelined
        .send_request(
            "layout.apply",
            json!({"ops": [{"op": "focus_pane", "pane": created}]}),
        )
        .expect("the focus is sent");
    let close = pipelined
        .send_request(
            "layout.apply",
            json!({"ops": [{"op": "close_pane", "pane": created}]}),
        )
        .expect("the close is sent");
    let focused = pipelined.response(&focus).expect("the focus is answered");
    let closed = pipelined.response(&close).expect("the close is answered");
    assert!(
        focused.get("error").is_none(),
        "the focus ran before the close: {focused}"
    );
    assert!(
        closed.get("error").is_none(),
        "the close ran after the focus: {closed}"
    );
    let applied_at = |answer: &Value| {
        answer["payload"]["revisions"][workspace.to_string()]
            .as_u64()
            .unwrap_or_else(|| panic!("no workspace revision in {answer}"))
    };
    assert!(
        applied_at(&focused) < applied_at(&closed),
        "the server applied them in send order: {focused} then {closed}"
    );
    pipelined.close();
    let after = view(&link, workspace);
    assert_eq!(
        after["tabs"][0]["panes"].as_array().map(Vec::len),
        Some(1),
        "{after}"
    );

    let (other, _other_events) = open_link(&server, "app");
    let first = link.call(
        "layout.apply",
        json!({"ops": [{"op": "rename_workspace", "workspace": workspace, "title": "first"}]}),
        PATIENCE,
    );
    let second = other.call(
        "layout.apply",
        json!({"ops": [{"op": "rename_workspace", "workspace": workspace, "title": "second"}]}),
        PATIENCE,
    );
    let first = first.expect("the first rename applies");
    let second = second.expect("the second rename applies");
    assert!(
        second["revisions"][workspace.to_string()].as_u64()
            > first["revisions"][workspace.to_string()].as_u64(),
        "arrival order: {first} then {second}"
    );
    assert_eq!(view(&link, workspace), view(&other, workspace));
    assert_eq!(view(&other, workspace)["title"], "second");
    link.close();
    other.close();
}

#[test]
fn attached_clients_receive_surface_events_with_the_newest_value_and_agent_changes() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, received) = open_link(&server, "app");
    call(&link, "workspace.attach_all", json!({"event_scope": "all"}));
    let command = format!(
        "{} emit --after=1500 \"0;pf-first\" \"0;pf-newest\" \"7501;state=working\"",
        fixture()
    );
    let workspace = create_workspace(&link, "evented", Some(command));
    let session = bound_session(&link, workspace);
    let surface = first_surface(&view(&link, workspace));
    let listed = call(&link, "session.list", json!({}));
    let generation = listed
        .as_array()
        .or_else(|| listed["sessions"].as_array())
        .into_iter()
        .flatten()
        .find(|row| row["session"] == session.as_str())
        .and_then(|row| row["generation"].as_u64())
        .unwrap_or_else(|| panic!("session.list names no {session}: {listed}"));
    let hook = paneflow_ipc_client::call_lane::call_once(
        &server.endpoint(),
        "agent.event",
        &json!({"session": session, "kind": "ai.session_start", "tool": "claude",
            "runtime_generation": generation}),
        PATIENCE,
    );
    assert_eq!(
        hook.as_ref()
            .ok()
            .and_then(|answer| answer["accepted"].as_bool()),
        Some(true),
        "{hook:?}"
    );
    let mut seen = Vec::new();
    let titled = next_event(&received, |kind, payload| {
        seen.push((kind.to_string(), payload.clone()));
        kind == "surface_event" && payload["payload"]["title"] == "pf-newest"
    });
    assert_eq!(titled["surface_id"], surface, "{titled}");
    assert_eq!(titled["session"], session.as_str(), "{titled}");
    assert_eq!(titled["payload"]["title"], "pf-newest", "{titled}");
    seen.extend(quiet_for(&received, Duration::from_millis(800)));
    assert!(
        seen.iter()
            .all(|(_, payload)| payload["payload"]["title"] != "pf-first"),
        "an older title of the same flush was sent: {seen:?}"
    );
    assert!(
        seen.iter().all(|(kind, _)| !kind.starts_with("terminal.")),
        "a raw terminal event reached the client: {seen:?}"
    );
    assert!(
        seen.iter().all(|(_, payload)| {
            !payload["type"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("terminal.program_record"))
        }),
        "a per-task event reached an attached client: {seen:?}"
    );

    if !seen
        .iter()
        .any(|(kind, payload)| kind == "agent_changed" && payload["payload"]["state"] == "busy")
    {
        seen.extend(events_until(&received, |kind, payload| {
            kind == "agent_changed" && payload["payload"]["state"] == "busy"
        }));
    }
    let agent = seen
        .iter()
        .find(|(kind, payload)| kind == "agent_changed" && payload["payload"]["state"] == "busy")
        .map(|(_, payload)| payload.clone())
        .unwrap();
    assert_eq!(agent["surface_id"], surface, "{agent}");
    let program = seen
        .iter()
        .find(|(kind, payload)| {
            kind == "surface_event" && payload["type"] == "terminal.program_status_changed"
        })
        .map(|(_, payload)| payload.clone())
        .unwrap_or_else(|| panic!("no program status event: {seen:?}"));
    assert_eq!(program["surface_id"], surface, "{program}");
    assert_eq!(
        program["payload"]["declared_status"]["state"], "working",
        "{program}"
    );
    link.close();
}

#[test]
fn a_server_killed_right_after_a_confirmed_change_restarts_with_it() {
    let home = configured_home();
    let listed = |link: &Link| -> Vec<String> {
        call(link, "workspace.list", json!({}))["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|row| row["title"].as_str().map(str::to_string))
            .collect()
    };
    let mut confirmed = Vec::new();
    for round in 0..4 {
        let mut server = start_server(home.path());
        let (link, _events) = open_link(&server, "app");
        assert_eq!(listed(&link), confirmed, "round {round}");
        if round == 3 {
            break;
        }
        let name = format!("round {round}");
        call(
            &link,
            "workspace.create",
            json!({"name": name, "cwd": std::env::temp_dir().display().to_string()}),
        );
        server.kill();
        confirmed.push(name);
    }
}

fn forget_the_saved_layout(home: &Path) {
    let database = paneflow_home::state_database_path_in(home);
    let _ = std::fs::remove_file(database.with_extension("db-wal"));
    std::fs::remove_file(database).unwrap();
}

fn session_row(link: &Link, session: &str) -> Option<Value> {
    let listed = call(link, "session.list", json!({}));
    listed
        .as_array()
        .or_else(|| listed["sessions"].as_array())
        .into_iter()
        .flatten()
        .find(|row| row["session"] == session)
        .cloned()
}

#[test]
fn the_app_forgets_a_lost_record_no_surface_holds_and_a_script_may_not() {
    let home = configured_home();
    let mut server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "dropped", None);
    let session = bound_session(&link, workspace);
    link.close();
    server.stop();
    forget_the_saved_layout(home.path());
    let server = start_server(home.path());
    let (script, _script_events) = open_link(&server, "cli");
    assert!(
        session_row(&script, &session).is_some_and(|row| row["live"] == false),
        "the record of the session outlives its server"
    );
    let refused = refusal(&script, "layout.sweep", json!({"live": false}));
    assert_eq!(refused.reason(), Some("principal_refused"), "{refused:?}");
    assert!(session_row(&script, &session).is_some());

    let (app, _app_events) = open_link(&server, "app");
    let swept = call(&app, "layout.sweep", json!({"live": false}));
    assert_eq!(swept["forgotten"], json!([session]), "{swept}");
    assert!(session_row(&app, &session).is_none());
    script.close();
    app.close();
}

fn surface_session(link: &Link, workspace: u64, surface: u64) -> String {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let view = view(link, workspace);
        let bound = view["tabs"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|tab| tab["panes"].as_array().into_iter().flatten())
            .map(|pane| &pane["surface"])
            .find(|known| known["surface_id"] == surface)
            .and_then(|known| known["session"].as_str().map(str::to_string));
        if let Some(session) = bound {
            return session;
        }
        assert!(
            Instant::now() < deadline,
            "surface {surface} took no session: {view}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn split_running_idle(link: &Link, workspace: u64, target: u64, placeholder: u64) -> (u64, u64) {
    let definition = json!({"surface_type": "terminal", "command": format!("{} idle", fixture())});
    let (pane, surface) = split_defined(link, target, placeholder, definition);
    let session = surface_session(link, workspace, surface);
    let deadline = Instant::now() + PATIENCE;
    loop {
        let read = call(link, "surface.read", json!({"session": session}));
        if read["text"]
            .as_str()
            .is_some_and(|text| text.lines().any(|line| line.trim_end() == "fixture idle"))
        {
            return (pane, surface);
        }
        assert!(
            Instant::now() < deadline,
            "the idle program never started: {read}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn split_shell(link: &Link, target: u64, placeholder: u64) -> (u64, u64) {
    let definition = json!({"surface_type": "terminal"});
    split_defined(link, target, placeholder, definition)
}

fn split_defined(link: &Link, target: u64, placeholder: u64, definition: Value) -> (u64, u64) {
    let applied = call(
        link,
        "layout.apply",
        json!({"ops": [{"op": "split", "target": target, "direction": "horizontal", "edge": "after",
            "pane": {"id": placeholder, "surfaces": [{"id": placeholder + 1, "definition": definition}], "active": 0},
            "focus": false}]}),
    );
    let pane = applied["ids"][placeholder.to_string()].as_u64().unwrap();
    let surface = applied["ids"][(placeholder + 1).to_string()]
        .as_u64()
        .unwrap();
    (pane, surface)
}

fn shown_sessions(link: &Link, workspace: u64) -> Vec<String> {
    let view = view(link, workspace);
    view["tabs"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|tab| tab["panes"].as_array().into_iter().flatten())
        .map(|pane| &pane["surface"])
        .filter_map(|surface| surface["session"].as_str().map(str::to_string))
        .collect()
}

#[test]
fn surface_event_from_non_owner_uses_its_own_grid_without_resizing() {
    let home = configured_home();
    let server = start_server(home.path());
    let (owner, _events) = open_link(&server, "app");
    let (link, _other_events) = open_link(&server, "app");
    let workspace = create_workspace(
        &owner,
        "reports",
        Some(format!("{} pointer-reports", fixture())),
    );
    let surface = first_surface(&view(&owner, workspace));
    let session = surface_session(&owner, workspace, surface);
    for client in [&owner, &link] {
        call(
            client,
            "workspace.attach",
            json!({"workspace_id":workspace}),
        );
    }
    let claim = |client, cols, rows, width, height| {
        call(
            client,
            "surface.own",
            json!({"session":session,"mode":"request",
            "preferred_size":{"cols":cols,"rows":rows,"cell":{"width":width,"height":height}}}),
        )
    };
    let first = claim(&owner, 120, 40, 1, 1);
    assert_eq!(claim(&link, 74, 32, 10, 23)["owner"], first["owner"]);
    wait_for_input_marker(&link, &session, "pointer ready");
    let generation = session_row(&link, &session).unwrap()["generation"]
        .as_u64()
        .unwrap();
    let send = |kind: &str, payload: Value| {
        let mut params = json!({"workspace_id":workspace,"surface_id":surface,
            "attachment":{"session":session,"generation":generation+1},"event":{"type":kind,"payload":payload}});
        assert_eq!(
            refusal(&link, "surface.event", params.clone()).code,
            "not_found"
        );
        params["attachment"]["generation"] = json!(generation);
        call(&link, "surface.event", params);
    };
    for marker in ["pixel ready", "pointer received"] {
        for action in ["press", "release"] {
            send(
                "mouse",
                json!({"action":action,"button":"left","x_px":518,"y_px":382,"mods":""}),
            );
        }
        send(
            "wheel",
            json!({"delta_x":0,"delta_y":23,"unit":"pixels","x_px":518,"y_px":382,"mods":""}),
        );
        wait_for_input_marker(&link, &session, marker);
    }
    let row = call(&link, "session.inspect", json!({"session":session}));
    assert_eq!(row["launch"]["cols"], 120);
    assert_eq!(row["launch"]["rows"], 40);
    let remembered = call(
        &link,
        "terminal.resize",
        json!({"session":session,"cols":74,"rows":32}),
    );
    assert_eq!(remembered["owner"], first["owner"], "{remembered}");
    let row = call(&link, "session.inspect", json!({"session":session}));
    assert_eq!(
        (&row["launch"]["cols"], &row["launch"]["rows"]),
        (&json!(120), &json!(40)),
        "a non-owner's resize waits for ownership"
    );
}

#[cfg(unix)]
#[test]
fn surface_event_writes_reports_to_the_program_in_order_as_modes_change() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(
        &link,
        "reports",
        Some(format!("{} input-reports", fixture())),
    );
    let surface = first_surface(&view(&link, workspace));
    let session = surface_session(&link, workspace, surface);
    let send = |kind: &str, payload: Value| {
        let params = json!({"workspace_id":workspace,"surface_id":surface,"event":{"type":kind,"payload":payload}});
        assert_eq!(call(&link, "surface.event", params)["sent"], true);
    };
    let click = |x: u32, y: u32| {
        send(
            "mouse",
            json!({"action":"press","button":"left","x_px":x,"y_px":y,"mods":""}),
        )
    };
    wait_for_input_marker(&link, &session, "reports ready");
    click(1, 1);
    send(
        "wheel",
        json!({"delta_x":0,"delta_y":1,"unit":"lines","x_px":1,"y_px":1,"mods":""}),
    );
    send("focus", json!({"action":"in"}));
    send("paste", json!({"text":"a\nb"}));
    wait_for_input_marker(&link, &session, "pixel mode");
    click(22, 35);
    send("paste", json!({"text":"one\r\ntwo\n"}));
    wait_for_input_marker(&link, &session, "reports received");
}

fn wait_for_input_marker(link: &Link, session: &str, marker: &str) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let read = call(link, "surface.read", json!({"session":session}));
        if read["text"]
            .as_str()
            .is_some_and(|text| text.contains(marker))
        {
            break;
        }
        assert!(Instant::now() < deadline, "missing {marker}: {read}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn surface_event_rejects_stale_pastes_before_they_reach_the_program() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "paste", Some(format!("{} echo", fixture())));
    let surface = first_surface(&view(&link, workspace));
    let session = surface_session(&link, workspace, surface);
    wait_for_input_marker(&link, &session, "fixture echo");
    let generation = session_row(&link, &session).unwrap()["generation"]
        .as_u64()
        .unwrap();
    let paste = |id: &str, generation: u64, text: &str| {
        json!({
            "workspace_id": workspace, "surface_id": surface,
            "attachment": {"session":id, "generation":generation},
            "event":{"type":"paste","payload":{"text":text}}
        })
    };
    let stale = [
        paste("previous-session", generation, "stale-session\n"),
        paste(&session, generation + 1, "stale-generation\n"),
    ]
    .map(|params| link.call("surface.event", params, PATIENCE));
    let current = paste(&session, generation, "current-paste\n");
    assert_eq!(call(&link, "surface.event", current)["sent"], true);
    wait_for_input_marker(&link, &session, "current-paste");
    let screen = call(&link, "surface.read", json!({"session":session}));
    assert!(
        !screen["text"].as_str().unwrap().contains("stale-"),
        "{screen}"
    );
    for result in stale {
        assert_eq!(result.unwrap_err().code, "not_found");
    }
}

#[test]
fn surface_event_targets_a_live_layout_surface_and_rejects_malformed_input() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "input", Some(format!("{} echo", fixture())));
    let initial = view(&link, workspace);
    let pane = first_pane(&initial);
    let surface = first_surface(&initial);
    let session = surface_session(&link, workspace, surface);
    wait_for_input_marker(&link, &session, "fixture echo");
    let params = |kind: &str, payload: Value| json!({"workspace_id":workspace,"surface_id":surface,"event":{"type":kind,"payload":payload}});
    for bad in [
        params("unknown", json!({})),
        params(
            "mouse",
            json!({"action":"press","button":"left","y_px":15,"mods":""}),
        ),
    ] {
        assert_eq!(refusal(&link, "surface.event", bad).code, "bad_request");
    }
    let guarded = params(
        "paste",
        json!({"text":"pf-unconfirmed\nsecond\n","require_bracketed":true}),
    );
    let refused = call(&link, "surface.event", guarded);
    let paste = params("paste", json!({"text":"pf-event-test\n"}));
    let mut wrong = paste.clone();
    wrong["workspace_id"] = json!(workspace + 1);
    assert_eq!(refusal(&link, "surface.event", wrong).code, "not_found");
    assert_eq!(call(&link, "surface.event", paste.clone())["sent"], true);
    wait_for_input_marker(&link, &session, "pf-event-test");
    let screen = call(&link, "surface.read", json!({"session":session}));
    assert!(
        !screen["text"].as_str().unwrap().contains("pf-unconfirmed"),
        "{screen}"
    );
    assert_eq!(refused["sent"], false);
    split_running_idle(&link, workspace, pane, PLACEHOLDER + 20);
    call(
        &link,
        "layout.apply",
        json!({"ops":[{"op":"close_pane","pane":pane, "undoable_for_secs": 60}]}),
    );
    assert_eq!(refusal(&link, "surface.event", paste).code, "not_found");
}

#[test]
fn undo_skips_a_close_whose_program_ended_and_a_held_session_shows_nowhere_else() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "undo", Some(format!("{} idle", fixture())));
    let anchor = first_pane(&view(&link, workspace));
    let (kept, kept_surface) = split_running_idle(&link, workspace, anchor, PLACEHOLDER + 20);
    let (ending, ending_surface) = split_running_idle(&link, workspace, anchor, PLACEHOLDER + 30);
    let kept_session = surface_session(&link, workspace, kept_surface);
    let ending_session = surface_session(&link, workspace, ending_surface);
    for pane in [kept, ending] {
        call(
            &link,
            "layout.apply",
            json!({"ops": [{"op": "close_pane", "pane": pane, "undoable_for_secs": 60}]}),
        );
    }

    let shown_elsewhere = refusal(
        &link,
        "layout.apply",
        json!({"ops": [{"op": "split", "target": anchor, "direction": "vertical", "edge": "after",
            "pane": {"id": PLACEHOLDER + 40, "surfaces": [{"id": PLACEHOLDER + 41, "definition": {"surface_type": "terminal", "session": kept_session}}], "active": 0},
            "focus": false}]}),
    );
    assert!(
        shown_elsewhere.code == "not_found" || shown_elsewhere.reason() == Some("not_found"),
        "{shown_elsewhere:?}"
    );

    call(&link, "session.stop", json!({"session": ending_session}));
    let deadline = Instant::now() + PATIENCE;
    while session_row(&link, &ending_session).is_some_and(|row| row["live"] == true) {
        assert!(
            Instant::now() < deadline,
            "the program never ended: {:?}",
            session_row(&link, &ending_session)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    call(
        &link,
        "layout.apply",
        json!({"ops": [{"op": "undo_close"}]}),
    );
    let shown = shown_sessions(&link, workspace);
    assert!(shown.contains(&kept_session), "{shown:?}");
    assert!(!shown.contains(&ending_session), "{shown:?}");
    assert_eq!(shown.len(), 2, "{shown:?}");

    let nothing = refusal(
        &link,
        "layout.apply",
        json!({"ops": [{"op": "undo_close"}]}),
    );
    assert!(
        nothing.code == "not_found" || nothing.reason() == Some("not_found"),
        "{nothing:?}"
    );
    assert_eq!(shown_sessions(&link, workspace).len(), 2);
    link.close();
}

#[test]
fn layout_apply_refuses_a_surface_that_is_neither_a_terminal_nor_a_document_with_a_path() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "documents", Some(format!("{} idle", fixture())));
    let target = first_pane(&view(&link, workspace));
    let document = home.path().join("notes.md");
    std::fs::write(&document, "# Notes\n").unwrap();
    let split = |placeholder: u64, definition: Value| {
        json!({"ops": [{"op": "split", "target": target, "direction": "vertical", "edge": "after",
            "pane": {"id": placeholder, "surfaces": [{"id": placeholder + 1, "definition": definition}], "active": 0},
            "focus": false}]})
    };
    let unchanged = revision(&link, workspace);
    for definition in [
        json!({"surface_type": "markdown"}),
        json!({"surface_type": "spreadsheet", "path": document}),
    ] {
        let refused = refusal(
            &link,
            "layout.apply",
            split(PLACEHOLDER + 40, definition.clone()),
        );
        assert_eq!(refused.code, "refused", "{definition}: {refused}");
        assert_eq!(
            refused.data.as_ref().map(|data| &data["reason"]),
            Some(&json!("invalid")),
            "{definition}: {refused}"
        );
    }
    assert_eq!(revision(&link, workspace), unchanged);

    let applied = call(
        &link,
        "layout.apply",
        split(
            PLACEHOLDER + 50,
            json!({"surface_type": "markdown", "path": document}),
        ),
    );
    let surface = applied["ids"][(PLACEHOLDER + 51).to_string()]
        .as_u64()
        .unwrap();
    let shown = view(&link, workspace);
    let entry = shown["tabs"][0]["panes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pane| &pane["surface"])
        .find(|entry| entry["surface_id"] == surface)
        .cloned()
        .unwrap();
    assert_eq!(entry["type"], "document", "{shown}");
    assert_eq!(entry["ui"], json!(["document", "terminal"]), "{shown}");
    assert!(entry["session"].is_string(), "{shown}");
    link.close();
}

fn set_shortcuts(home: &Path, shortcuts: Value) {
    let path = home.join("paneflow.json");
    let mut config: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    config["shortcuts"] = shortcuts;
    std::fs::write(path, serde_json::to_vec(&config).unwrap()).unwrap();
}

#[test]
fn client_keymap_resolves_sources_and_reports_invalid_entries_on_reload() {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, events) = open_link(&server, "app");
    let (other, _) = open_link(&server, "app");
    call(&link, "workspace.attach_all", json!({}));
    let list = || call(&other, "client.keymap", json!({}));
    let defaults = list();
    let bindings = defaults["bindings"].as_array().unwrap();
    use paneflow_api::default_bindings::{DEFAULTS, PLATFORM_DEFAULTS};
    assert_eq!(bindings.len(), DEFAULTS.len() + PLATFORM_DEFAULTS.len());
    for d in DEFAULTS.iter().chain(PLATFORM_DEFAULTS) {
        assert!(bindings.iter().any(|b| b["key"] == d.key
            && b["action"] == d.action_name
            && b["source"] == "default"));
    }
    std::fs::write(
        home.path().join("init.lua"),
        "paneflow.bind('shift+secondary+d','quit')",
    )
    .unwrap();
    call(&link, "config.reload", json!({}));
    let lua = list();
    assert!(
        lua["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["key"] == "shift+secondary+d"
                && b["action"] == "quit"
                && b["source"].as_str().unwrap().ends_with("init.lua:1"))
    );
    let key = if cfg!(target_os = "macos") {
        "cmd-shift-d"
    } else {
        "ctrl-shift-d"
    };
    set_shortcuts(
        home.path(),
        json!({(key):"new_workspace","secondary-shift-e":"none","oops-":"quit"}),
    );
    let error = next_event(&events, |kind, _| kind == "config_error");
    assert_eq!(error["data"]["key"], "oops-");
    let changed = next_event(&events, |kind, _| kind == "keymap_changed");
    let settings = list();
    assert_eq!(changed["data"]["revision"], settings["revision"]);
    assert!(settings["revision"].as_u64().unwrap() > lua["revision"].as_u64().unwrap());
    assert_eq!(settings, call(&link, "client.keymap", json!({})));
    let rows = settings["bindings"].as_array().unwrap();
    assert!(rows.iter().any(|b| b["key"] == key
        && b["action"] == "new_workspace"
        && b["source"] == "paneflow.json"));
    assert!(!rows.iter().any(|b| matches!(
        b["key"].as_str(),
        Some(
            "secondary-shift-d"
                | "secondary-shift-e"
                | "shift+secondary+d"
                | "secondary-shift-n"
                | "oops-"
        )
    )));
    link.close();
    other.close();
}

#[test]
fn client_key_runs_lua_and_consumes_failures_without_stopping_other_keys() {
    let home = configured_home();
    let source = r#"local count = 0
paneflow.action{ name = 'count', title = 'Count', args = { step = 'integer' }, run = function(ctx,args)
    assert(ctx.origin == 'key' and ctx.surface_id and ctx.workspace_id)
    count = count + args.step
end }
paneflow.action{ name = 'broken', title = 'Broken', run = function() error('count is ' .. count) end }
paneflow.action{ name = 'spin', title = 'Spin', run = function() while true do end end }
paneflow.bind('x','count',{step = 2})
paneflow.bind('y','broken')
paneflow.bind('z','spin')
paneflow.action{ name = 'finalize', title = 'Finalize', run = function()
    setmetatable({}, { __gc = function() for i = 1, 1000000 do count = count + 1 end end })
    collectgarbage()
end }
paneflow.bind('g','finalize')"#;
    std::fs::write(home.path().join("init.lua"), source).unwrap();
    let server = start_server(home.path());
    let (link, events) = open_link(&server, "app");
    wait_for_init_lua(&link);
    call(&link, "workspace.attach_all", json!({}));
    let workspace = create_workspace(&link, "keys", Some(format!("{} echo", fixture())));
    let session = bound_session(&link, workspace);
    let surface = view(&link, workspace)["tabs"][0]["panes"][0]["surface"]["surface_id"].clone();
    let key = |code: &str, text: &str| {
        json!({
            "workspace_id": workspace, "surface_id": surface,
            "key": {"key":code,"mods":"","consumed_mods":"","text":text,"unshifted_codepoint":0,"composing":false,"action":"press"}
        })
    };
    let bound = json!({"handled":true,"bound":true});
    let written = json!({"handled":true,"written":true});
    for (letter, message, line) in [
        ("y", "count is 2", 9),
        ("z", "5 s", 10),
        ("g", "__gc", 15),
        ("y", "count is 8", 9),
    ] {
        assert_eq!(call(&link, "client.key", key("key_x", "x")), bound);
        let error = refusal(&link, "client.key", key(&format!("key_{letter}"), letter));
        assert!(error.message.contains(message), "{error:?}");
        if letter == "z" {
            assert_eq!(error.code, "timeout");
        }
        let event = next_event(&events, |kind, _| kind == "config_error");
        let data = &event["data"];
        assert_eq!(data["key"], letter);
        assert!(data["file"].as_str().unwrap().ends_with("init.lua"));
        assert_eq!(data["line"], line);
        assert_eq!(data["message"], error.message);
    }
    assert_eq!(call(&link, "client.key", key("key_q", "q")), written);
    assert_eq!(call(&link, "client.key", key("enter", "")), written);
    assert_only_q_echoed(&link, &session);
    link.close();
}

fn assert_only_q_echoed(link: &Link, session: &str) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let frame = call(link, "session.text", json!({"session":session,"from":0}));
        let text = frame["text"].as_str().unwrap();
        if let Some((_, echo)) = text.rsplit_once("fixture echo")
            && echo.contains('q')
        {
            assert_eq!(echo.trim().lines().next(), Some("q"), "{text}");
            break;
        }
        assert!(Instant::now() < deadline, "{frame}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn client_key_reaches_a_new_surface_and_cannot_write_after_close() {
    let home = configured_home();
    set_shortcuts(home.path(), json!({"x":"open_settings"}));
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let described = call(&link, "system.describe", json!({"method":"client.key"}));
    assert_eq!(described["ordered"], true, "{described}");
    let workspace = create_workspace(&link, "keys", Some(format!("{} idle", fixture())));
    let anchor = first_pane(&view(&link, workspace));
    let (pane, surface) = split_shell(&link, anchor, PLACEHOLDER + 10);
    let key = |code: &str, text: &str| {
        json!({
            "workspace_id": workspace, "surface_id": surface,
            "key": {"key":code,"mods":"","consumed_mods":"","text":text,"unshifted_codepoint":0,"composing":false,"action":"press"}
        })
    };
    let handled = json!({"handled":true});
    let written = json!({"handled":true,"written":true});
    let bound = json!({"handled":true,"bound":true});
    let mut without_effect = key("key_x", "");
    without_effect["key"]["mods"] = json!("super");
    let shortcut_only = |code: &str, text: &str| {
        let mut params = key(code, text);
        params["shortcut_only"] = json!(true);
        params
    };
    assert_eq!(call(&link, "client.key", key("key_x", "x")), bound);
    assert_eq!(
        call(&link, "client.key", shortcut_only("key_x", "x")),
        bound
    );
    assert_eq!(
        call(&link, "client.key", shortcut_only("key_j", "j")),
        handled
    );
    assert_eq!(call(&link, "client.key", without_effect), handled);
    assert_eq!(call(&link, "client.key", key("key_q", "q")), written);
    assert_eq!(call(&link, "client.key", key("enter", "")), written);
    let session = surface_session(&link, workspace, surface);
    let wait_for = |marker: &str| {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let frame = call(&link, "session.text", json!({"session":session,"from":0}));
            let text = frame["text"].as_str().unwrap();
            if text.contains(marker) {
                return text.to_string();
            }
            assert!(Instant::now() < deadline, "missing {marker}: {frame}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let fixture_started = "fixture echo";
    let echoed_with = |marker: &str| {
        let text = wait_for(marker);
        let (_, echoed) = text.rsplit_once(fixture_started).unwrap();
        echoed.to_string()
    };
    let start_fixture = format!("{} \"echo\"", fixture());
    assert!(!start_fixture.contains(fixture_started));
    assert_eq!(
        call(&link, "client.key", key("key_v", &start_fixture)),
        written
    );
    assert_eq!(call(&link, "client.key", key("enter", "")), written);
    wait_for(fixture_started);
    let generation = session_row(&link, &session).unwrap()["generation"]
        .as_u64()
        .unwrap();
    let attached = |code: &str, text: &str, id: &str, generation: u64| {
        let mut params = key(code, text);
        params["attachment"] = json!({"session":id,"generation":generation});
        params
    };
    let other = surface_session(&link, workspace, first_surface(&view(&link, workspace)));
    assert_ne!(other, session);
    let stale = [
        attached("key_z", "z", &other, generation),
        attached("key_z", "z", &session, generation + 1),
    ]
    .map(|params| link.call("client.key", params, PATIENCE));
    assert_eq!(
        call(
            &link,
            "client.key",
            attached("key_v", "vvv", &session, generation)
        ),
        written
    );
    assert_eq!(call(&link, "client.key", key("enter", "")), written);
    assert!(!wait_for("q").contains("xq"));
    let output = echoed_with("vvv");
    assert!(!output.contains(['z', 'j']), "{output}");
    for result in stale {
        assert_eq!(result.unwrap_err().code, "not_found");
    }
    let mut wrong = key("key_z", "z");
    wrong["workspace_id"] = json!(workspace + 1);
    assert_eq!(refusal(&link, "client.key", wrong).code, "not_found");
    call(
        &link,
        "layout.apply",
        json!({"ops":[{"op":"close_pane","pane":pane, "undoable_for_secs": 60}]}),
    );
    assert_eq!(
        refusal(&link, "client.key", key("key_z", "z")).code,
        "not_found"
    );
    call(
        &link,
        "session.input",
        json!({"session":session,"data":"ZG9uZQ0="}),
    );
    let text = echoed_with("done");
    assert!(!text.contains('z'), "{text}");
    link.close();
}

fn builtin_key(workspace: u64, surface: u64, letter: &str) -> Value {
    let code = if letter.is_empty() {
        "enter".to_owned()
    } else {
        format!("key_{letter}")
    };
    json!({
        "workspace_id":workspace,"surface_id":surface,
        "key":{"key":code,"mods":"","consumed_mods":"","text":letter,"unshifted_codepoint":0,"composing":false,"action":"press"}
    })
}

fn keys_of(names: &str) -> Vec<Value> {
    names
        .split_whitespace()
        .map(|name| {
            let (name, release) = name
                .strip_prefix('^')
                .map_or((name, false), |name| (name, true));
            let letter = name.len() == 1;
            json!({
                "key": {
                    "key": if letter { format!("key_{name}") } else { name.to_owned() },
                    "mods": "", "consumed_mods": "",
                    "text": if letter && !release { name } else { "" },
                    "unshifted_codepoint": if letter { u32::from(name.as_bytes()[0]) } else { 0 },
                    "composing": false,
                    "action": if release { "release" } else { "press" },
                },
                "with_its_press": release,
            })
        })
        .collect()
}

#[test]
fn client_keys_types_a_line_in_order_and_ends_at_the_first_key_that_is_lost() {
    let home = configured_home();
    let source =
        "paneflow.action{ name = 'broken', title = 'Broken', run = function() error('broken') end }
paneflow.bind('y','broken')";
    std::fs::write(home.path().join("init.lua"), source).unwrap();
    set_shortcuts(home.path(), json!({"x":"open_settings"}));
    let server = start_server(home.path());
    let (link, events) = open_link(&server, "app");
    wait_for_init_lua(&link);
    let described = call(&link, "system.describe", json!({"method":"client.keys"}));
    assert_eq!(described["ordered"], true, "{described}");
    let workspace = create_workspace(&link, "keys", Some(format!("{} echo", fixture())));
    let session = bound_session(&link, workspace);
    let shown = |marker: &str| {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let frame = call(&link, "session.text", json!({"session":session,"from":0}));
            let text = frame["text"].as_str().unwrap().to_owned();
            if text.contains(marker) {
                return text;
            }
            assert!(Instant::now() < deadline, "missing {marker}: {frame}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    shown("fixture echo");
    let surface = first_surface(&view(&link, workspace));
    let typed =
        |keys: Vec<Value>| json!({"workspace_id": workspace, "surface_id": surface, "keys": keys});
    let type_keys = |names: &str| {
        let answers = call(&link, "client.keys", typed(keys_of(names)))["answers"].take();
        let answers: Vec<Value> = serde_json::from_value(answers).unwrap();
        answers
            .into_iter()
            .map(|answer| match &answer["error"] {
                Value::Null if answer["bound"] == true => "bound".to_owned(),
                Value::Null if answer["written"] == true => "written".to_owned(),
                Value::Null => "nothing".to_owned(),
                error => error["code"].as_str().unwrap().to_owned(),
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert_eq!(type_keys(""), "");
    let failed = type_keys("q ^q x ^x w y ^y e enter");
    let failure = failed.split(' ').nth(5).unwrap().to_owned();
    assert_eq!(
        failed,
        format!("written nothing bound nothing written {failure} nothing written written")
    );
    assert_ne!(failure, "bound");
    let action = next_event(&events, |kind, _| kind == "client_action");
    assert_eq!(action["action"], "open_settings");
    assert_eq!(type_keys("r nonsense t enter"), "written bad_request");
    assert_eq!(type_keys("enter"), "written");
    let mut only_shortcuts = keys_of("x t");
    for key in &mut only_shortcuts {
        key["shortcut_only"] = json!(true);
    }
    let shortcuts = call(&link, "client.keys", typed(only_shortcuts));
    assert_eq!(shortcuts["answers"], json!([{"bound": true}, {}]));
    let clock = shortcuts["clock_ms"].as_u64().unwrap();
    let mut given_up = typed(keys_of("x z enter"));
    given_up["run_by"] = json!(clock);
    let refused = call(&link, "client.keys", given_up.clone());
    assert_eq!(refused["answers"], json!([]));
    given_up["keys"] = json!([]);
    let read = call(&link, "client.keys", given_up);
    assert!(read["clock_ms"].as_u64().unwrap() >= refused["clock_ms"].as_u64().unwrap());
    assert_eq!(type_keys("u enter"), "written written");
    let text = shown("\nu");
    let (_, echoed) = text.rsplit_once("fixture echo").unwrap();
    let mut lines: Vec<_> = echoed.split_whitespace().collect();
    lines.dedup();
    assert_eq!(lines, ["qwe", "r", "u"], "{text}");
    let too_many = typed(vec![keys_of("a").remove(0); 257]);
    assert_eq!(refusal(&link, "client.keys", too_many).code, "bad_request");
    let pane = first_pane(&view(&link, workspace));
    split_shell(&link, pane, PLACEHOLDER + 10);
    call(
        &link,
        "layout.apply",
        json!({"ops":[{"op":"close_pane","pane":pane, "undoable_for_secs": 60}]}),
    );
    assert_eq!(type_keys("x q enter"), "not_found");
    link.close();
}

#[test]
fn a_program_that_hears_releases_hears_none_for_a_shortcut() {
    let home = configured_home();
    set_shortcuts(home.path(), json!({"x":"open_settings"}));
    let modes = home.path().join("modes");
    std::fs::write(&modes, b"\x1b[>3u").unwrap();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let command = format!("{} replay {}", fixture(), modes.display());
    let workspace = create_workspace(&link, "keys", Some(command));
    let session = bound_session(&link, workspace);
    let shown = || call(&link, "session.text", json!({"session":session,"from":0}));
    let deadline = Instant::now() + PATIENCE;
    while !shown()["text"]
        .as_str()
        .is_some_and(|text| text.lines().any(|line| line == "fixture replay"))
    {
        assert!(Instant::now() < deadline, "it never started: {}", shown());
        std::thread::sleep(Duration::from_millis(50));
    }
    let surface = first_surface(&view(&link, workspace));
    let type_keys = |keys: Vec<Value>| {
        call(
            &link,
            "client.keys",
            json!({"workspace_id": workspace, "surface_id": surface, "keys": keys}),
        )["answers"]
            .take()
    };
    let written = json!({"written": true});
    let deadline = Instant::now() + PATIENCE;
    while type_keys(keys_of("q ^q")) != json!([written, written]) {
        assert!(
            Instant::now() < deadline,
            "the program never asked for releases: {}",
            shown()
        );
        call(
            &link,
            "client.keys",
            json!({
                "workspace_id": workspace, "surface_id": surface, "keys": keys_of("enter")
            }),
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(
        type_keys(keys_of("q x ^x ^q ^q")),
        json!([written, {"bound": true}, {}, written, {}])
    );
    let mut known_before = keys_of("^q");
    known_before[0]["with_its_press"] = json!(false);
    assert_eq!(type_keys(known_before), json!([written]));
    link.close();
}

#[test]
fn a_pane_never_inherits_the_retired_socket_path() {
    let home = configured_home();
    let retired = if cfg!(windows) {
        r"\\.\pipe\paneflow-retired"
    } else {
        "/tmp/paneflow-retired.sock"
    };
    let server = start_server_with(home.path(), &[("PANEFLOW_SOCKET_PATH", retired)]);
    let (link, _) = open_link(&server, "app");
    let key = "PANEFLOW_SOCKET_PATH";
    let probe = if cfg!(windows) {
        format!(
            "if defined {key} (echo socket^=[set]) else (echo socket^=[unset]) & ping -n 120 127.0.0.1 >nul"
        )
    } else {
        format!(
            "if [ -n \"${{{key}+x}}\" ]; then echo socket=\"\"[set]; else echo socket=\"\"[unset]; fi; sleep 120"
        )
    };
    let workspace = create_workspace(&link, key, Some(probe));
    let session = bound_session(&link, workspace);
    let deadline = Instant::now() + PATIENCE;
    loop {
        let frame = call(
            &link,
            "session.text",
            json!({"session": session, "from": 0}),
        );
        let text = frame["text"].as_str().unwrap_or_default();
        if text.contains("socket=[set]") || text.contains("socket=[unset]") {
            assert!(text.contains("socket=[unset]"), "{key}: {text}");
            break;
        }
        assert!(Instant::now() < deadline, "{key}: {frame}");
        std::thread::sleep(Duration::from_millis(50));
    }
    link.close();
}

#[test]
fn a_lua_queue_reaches_the_client_that_ran_the_action_through_client_perform() {
    let home = configured_home();
    let source = r#"paneflow.action{ name = 'zoom_later', title = 'Zoom later', run = function()
    assert(paneflow.client.queue('toggle_zoom'))
end }
paneflow.action{ name = 'zoom_unattended', title = 'Zoom unattended', run = function()
    local queued, message = pcall(paneflow.client.queue, 'toggle_zoom')
    return { queued = queued, message = tostring(message) }
end }
paneflow.bind('x','zoom_later')"#;
    std::fs::write(home.path().join("init.lua"), source).unwrap();
    let server = start_server(home.path());
    let (link, events) = open_link(&server, "app");
    wait_for_init_lua(&link);
    let (cli, _) = open_link(&server, "cli");
    let workspace = create_workspace(&link, "queue", Some(format!("{} idle", fixture())));
    let surface = first_surface(&view(&link, workspace));
    let pressed = std::thread::spawn({
        let link = link.clone();
        move || link.call("client.key", builtin_key(workspace, surface, "x"), PATIENCE)
    });
    let perform = next_event(&events, |kind, _| kind == "client.perform");
    assert_eq!(perform["action"], "dispatch_action", "{perform}");
    assert_eq!(perform["args"], json!({"name": "toggle_zoom"}), "{perform}");
    call(
        &link,
        "client.reply",
        json!({"request_id": perform["request_id"], "result": {"dispatched": true, "name": "toggle_zoom"}}),
    );
    assert_eq!(
        pressed.join().unwrap().expect("the key runs its action"),
        json!({"handled": true, "bound": true})
    );

    let unattended = call(&cli, "action.invoke", json!({"name": "zoom_unattended"}));
    assert_eq!(unattended["result"]["queued"], false, "{unattended}");
    assert!(
        unattended["result"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("no Paneflow window is attached")),
        "{unattended}"
    );
    cli.close();
    link.close();
}

#[test]
fn a_run_dispatches_only_into_the_client_that_started_it() {
    let home = configured_home();
    let source = r#"paneflow.action{ name = 'zoom_later', title = 'Zoom later', run = function()
    assert(paneflow.client.queue('toggle_zoom'))
end }"#;
    std::fs::write(home.path().join("init.lua"), source).unwrap();
    let server = start_server(home.path());
    let (link, events) = open_link(&server, "app");
    let (cli, _) = open_link(&server, "cli");
    let (gone, _) = open_link(&server, "app");
    let window = link.client_id();
    let stale = gone.client_id();
    gone.close();
    wait_for_init_lua(&link);

    let palette = std::thread::spawn({
        let link = link.clone();
        let window = window.clone();
        move || {
            link.call(
                "action.invoke",
                json!({"name": "zoom_later", "ctx": {"origin": "palette", "client_id": window}}),
                PATIENCE,
            )
        }
    });
    let perform = next_event(&events, |kind, _| kind == "client.perform");
    assert_eq!(perform["action"], "dispatch_action", "{perform}");
    call(
        &link,
        "client.reply",
        json!({"request_id": perform["request_id"], "result": {"dispatched": true, "name": "toggle_zoom"}}),
    );
    palette
        .join()
        .unwrap()
        .expect("a palette run reaches the window that started it");

    for claimed in [&window, &stale] {
        let forged = refusal(
            &cli,
            "action.invoke",
            json!({"name": "zoom_later", "ctx": {"origin": "palette", "client_id": claimed}}),
        );
        assert_eq!(forged.code, "refused", "{claimed}: {forged}");
        let pushed = refusal(
            &cli,
            "client.perform",
            json!({"client_id": claimed, "action": "dispatch_action", "args": {"name": "toggle_zoom"}}),
        );
        assert_eq!(pushed.code, "refused", "{claimed}: {pushed}");
    }
    assert!(
        quiet_for(&events, Duration::from_millis(500))
            .iter()
            .all(|(kind, _)| kind != "client.perform"),
        "another client dispatched into the window"
    );
    cli.close();
    link.close();
}

#[test]
fn a_window_action_whose_event_is_too_large_fails_and_its_sender_never_hears_it() {
    let home = configured_home();
    std::fs::write(
        home.path().join("init.lua"),
        "paneflow.bind('x','open_settings',{section=string.rep('x', 1024 * 1024)})",
    )
    .unwrap();
    let server = start_server(home.path());
    let (link, events) = open_link(&server, "app");
    wait_for_init_lua(&link);
    let refused = refusal(
        &link,
        "client.action",
        json!({"action":"open_settings","key":"x"}),
    );
    assert_eq!(refused.code, "too_large", "{refused:?}");
    let action = json!({"action":"font_size_increase"});
    assert_eq!(call(&link, "client.action", action)["handled"], true);
    let heard = next_event(&events, |kind, _| kind == "client_action");
    assert_eq!(heard["action"], "font_size_increase", "{heard}");
    link.close();
}

#[test]
fn client_actions_return_once_to_the_sender_and_reject_stale_shortcuts() {
    let home = configured_home();
    set_shortcuts(home.path(), json!({"y":"font_size_increase"}));
    std::fs::write(
        home.path().join("init.lua"),
        "paneflow.bind('x','open_settings',{section='general'})",
    )
    .unwrap();
    let server = start_server(home.path());
    let (link, events) = open_link(&server, "app");
    wait_for_init_lua(&link);
    let (other, second) = open_link(&server, "app");
    let workspace = create_workspace(&link, "keys", Some(format!("{} idle", fixture())));
    let surface = first_surface(&view(&other, workspace));
    let mut stale = builtin_key(workspace, surface, "x");
    stale["attachment"] = json!({"session":"stale","generation":1});
    assert_eq!(refusal(&link, "client.key", stale).code, "not_found");
    assert_eq!(
        call(&link, "client.key", builtin_key(workspace, surface, "x")),
        json!({"handled":true,"bound":true})
    );
    assert_eq!(
        next_event(&events, |kind, _| kind == "client_action"),
        json!({"action":"open_settings","args":{"section":"general"},"user":true,"repeat":false})
    );
    let named = json!({"action":"font_size_increase","key":"y","window_id":10});
    assert_eq!(call(&other, "client.action", named)["handled"], true);
    assert_eq!(
        next_event(&second, |kind, _| kind == "client_action"),
        json!({"action":"font_size_increase","args":null,"user":true,"repeat":false,"window_id":10})
    );
    for invalid in [
        json!({"action":"unknown"}),
        json!({"action":"open_settings","key":"y"}),
    ] {
        assert_eq!(refusal(&link, "client.action", invalid).code, "not_found");
    }
    for (client, rx) in [(&link, &events), (&other, &second)] {
        assert_eq!(
            call(
                client,
                "client.action",
                json!({"action":"open_settings","window_id":42})
            )["handled"],
            true
        );
        assert_eq!(
            next_event(rx, |kind, _| kind == "client_action")["window_id"],
            42
        );
        client.close();
    }
}

#[test]
fn new_tab_starts_in_the_source_terminal_folder() {
    let home = configured_home();
    let folder = home.path().join("project");
    std::fs::create_dir(&folder).unwrap();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "keys", Some(format!("{} idle", fixture())));
    let target = first_pane(&view(&link, workspace));
    let (_, source) = split_defined(
        &link,
        target,
        PLACEHOLDER,
        json!({"surface_type": "terminal", "command": format!("{} idle", fixture()), "cwd": folder}),
    );
    surface_session(&link, workspace, source);
    call(
        &link,
        "client.action",
        json!({"action":"new_tab","workspace_id":workspace,"surface_id":source}),
    );
    let opened = view(&link, workspace);
    let tab = &opened["tabs"][1];
    let surface = tab["panes"][0]["surface"]["surface_id"].as_u64().unwrap();
    let session = surface_session(&link, workspace, surface);
    let row = call(&link, "session.inspect", json!({"session":session}));
    let actual = std::path::Path::new(row["cwd"].as_str().unwrap());
    assert_eq!(
        actual.canonicalize().unwrap(),
        folder.canonicalize().unwrap()
    );
}

#[test]
fn client_key_splits_once_for_a_second_client_without_a_window() {
    let home = configured_home();
    set_shortcuts(
        home.path(),
        json!({
            "v":"split_vertically","z":"toggle_zoom","h":"layout_even_horizontal","w":"layout_even_vertical",
            "m":"layout_main_vertical","t":"layout_tiled","e":"split_equalize","u":"undo_close_pane",
            "n":"new_tab","p":"previous_tab","a":"next_tab"
        }),
    );
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let (other, _other_events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "keys", Some(format!("{} idle", fixture())));
    let read = || view(&other, workspace);
    let initial = read();
    let surface = first_surface(&initial);
    let press = |key| {
        assert_eq!(
            call(&link, "client.key", key),
            json!({"handled":true,"bound":true})
        );
        read()
    };
    let mut split = builtin_key(workspace, surface, "d");
    split["key"]["mods"] = json!(if cfg!(target_os = "macos") {
        "shift+super"
    } else {
        "shift+ctrl"
    });
    let after = press(split);
    assert_eq!(
        after["tabs"][0]["panes"].as_array().unwrap().len(),
        2,
        "{after}"
    );
    assert_eq!(after["tabs"][0]["root"]["direction"], "horizontal");
    assert_eq!(
        after["tabs"][0]["focused_pane_id"],
        after["tabs"][0]["panes"][1]["pane_id"]
    );
    let act = |letter: &str| press(builtin_key(workspace, surface, letter));
    assert_eq!(act("z")["tabs"][0]["zoomed_pane_id"], first_pane(&initial));
    assert!(act("z")["tabs"][0]["zoomed_pane_id"].is_null());
    let vertical = act("v");
    assert_eq!(vertical["tabs"][0]["panes"].as_array().unwrap().len(), 3);
    assert_eq!(act("h")["tabs"][0]["root"]["direction"], "vertical");
    assert_eq!(act("w")["tabs"][0]["root"]["direction"], "horizontal");
    for letter in ["m", "t", "e"] {
        assert_eq!(act(letter)["tabs"][0]["panes"].as_array().unwrap().len(), 3);
    }
    let pane = after["tabs"][0]["panes"][1]["pane_id"].clone();
    call(
        &link,
        "layout.apply",
        json!({"ops":[{"op":"close_pane","pane":pane, "undoable_for_secs": 60}]}),
    );
    assert_eq!(read()["tabs"][0]["panes"].as_array().unwrap().len(), 2);
    assert_eq!(act("u")["tabs"][0]["panes"].as_array().unwrap().len(), 3);
    let opened = act("n");
    assert_eq!(opened["tabs"].as_array().unwrap().len(), 2);
    let second = opened["tabs"][1]["panes"][0]["surface"]["surface_id"]
        .as_u64()
        .unwrap();
    surface_session(&other, workspace, second);
    assert_eq!(
        press(builtin_key(workspace, second, "p"))["active_tab_id"],
        initial["active_tab_id"]
    );
    assert_eq!(act("a")["active_tab_id"], opened["tabs"][1]["tab_id"]);
}

#[test]
fn client_key_refused_builtin_leaves_the_view_and_input_intact() {
    let home = configured_home();
    set_shortcuts(
        home.path(),
        json!({"x":"toggle_zoom", "c":"clear_scroll_history","r":"reset_terminal","s":"stop_session"}),
    );
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "keys", Some(format!("{} echo", fixture())));
    let session = bound_session(&link, workspace);
    let deadline = Instant::now() + PATIENCE;
    loop {
        let frame = call(&link, "session.text", json!({"session":session,"from":0}));
        if frame["text"].as_str().unwrap().contains("fixture echo") {
            break;
        }
        assert!(Instant::now() < deadline, "{frame}");
        std::thread::sleep(Duration::from_millis(50));
    }
    let before = view(&link, workspace);
    let surface = first_surface(&before);
    let error = refusal(&link, "client.key", builtin_key(workspace, surface, "x"));
    assert!(error.message.contains("set_zoom"), "{error:?}");
    assert_eq!(view(&link, workspace), before);
    call(&link, "client.key", builtin_key(workspace, surface, "q"));
    let enter = builtin_key(workspace, surface, "");
    call(&link, "client.key", enter);
    assert_only_q_echoed(&link, &session);
    for letter in ["c", "r", "s"] {
        assert_eq!(
            call(&link, "client.key", builtin_key(workspace, surface, letter)),
            json!({"handled":true,"bound":true})
        );
    }
    let deadline = Instant::now() + PATIENCE;
    loop {
        let frame = session_row(&link, &session).unwrap();
        if frame["live"] == false {
            break;
        }
        assert!(Instant::now() < deadline, "{frame}");
        std::thread::sleep(Duration::from_millis(50));
    }
}
