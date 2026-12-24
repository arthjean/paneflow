#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use paneflow_api::Principal;
use paneflow_config::schema::{
    SANDBOX_FOLDER_ENV, SANDBOX_REQUEST_ENV, SANDBOX_REQUEST_PANEFLOW,
    SANDBOX_REQUEST_PANEFLOW_UNIX_SCOPE, SessionId,
};
use paneflow_host::manifest::SessionLaunch;
use paneflow_host::worker_lane::LaneCaller;
use paneflow_host::{CreateSession, HostError, HostTimings, SessionHost};
use paneflow_serve::layout_authority::PLACEHOLDER_FLOOR;
use serde_json::{Value, json};

pub fn stand_in_helper(dir: &Path) -> PathBuf {
    #[cfg(windows)]
    let (name, script) = (
        "paneflow-server.cmd",
        "@echo off\r\n:next\r\nif \"%~1\"==\"--\" goto run\r\nshift\r\ngoto next\r\n:run\r\nshift\r\n%1 %2 %3 %4\r\n",
    );
    #[cfg(unix)]
    let (name, script) = (
        "paneflow-server",
        "#!/bin/sh\nwhile [ \"$1\" != \"--\" ]; do shift; done\nshift\nexec \"$@\"\n",
    );
    let helper = dir.join(name);
    std::fs::write(&helper, script).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&helper, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    helper
}

struct Bench {
    home: tempfile::TempDir,
    tools: tempfile::TempDir,
    core: Option<Arc<SessionHost>>,
    server: Option<support::Server>,
}

impl Bench {
    fn new() -> Self {
        let home = tempfile::Builder::new().prefix("pfi").tempdir().unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        std::fs::write(
            home.path().join("paneflow.json"),
            json!({"default_shell": shell, "shell_integration": false}).to_string(),
        )
        .unwrap();
        let mut bench = Self {
            home,
            tools: tempfile::tempdir().unwrap(),
            core: None,
            server: None,
        };
        bench.open_core();
        bench
    }

    fn open_core(&mut self) {
        let core = SessionHost::open(
            self.home.path(),
            &paneflow_home::host_endpoint_path(self.home.path()),
            HostTimings::default(),
        )
        .unwrap();
        core.use_sandbox_helper(stand_in_helper(self.tools.path()));
        self.core = Some(core);
    }

    fn close_core(&mut self) {
        if let Some(server) = self.server.take() {
            server.stop();
        }
        if let Some(core) = self.core.take() {
            let _ = core.request_shutdown(true);
        }
    }

    fn core(&self) -> &Arc<SessionHost> {
        self.core.as_ref().unwrap()
    }

    fn open_worker(&mut self) {
        if let Some(server) = self.server.take() {
            server.stop();
        }
        self.server = Some(support::Server::running(
            paneflow_serve::open_with(self.core(), Default::default()).unwrap(),
        ));
    }

    fn call(&self, principal: &Principal, method: &str, params: Value) -> Result<Value, String> {
        self.server
            .as_ref()
            .unwrap()
            .lane()
            .call(
                &LaneCaller {
                    client_id: "sandbox-inheritance",
                    principal,
                    peer: None,
                },
                method,
                params,
            )
            .map_err(|error| error.message)
    }

    fn open_worker_with_a_plain_workspace(&mut self) {
        self.open_worker();
        self.call(
            &Principal::Window,
            "workspace.create",
            json!({"name": "plain", "cwd": self.tools.path()}),
        )
        .unwrap();
    }

    fn launch(&self, sandbox: bool, unix_scope: bool) -> SessionId {
        self.launch_as(SessionId::new(), sandbox, unix_scope)
    }

    fn launch_as(&self, session: SessionId, sandbox: bool, unix_scope: bool) -> SessionId {
        let launched = self.core().create(CreateSession {
            session: Some(session.clone()),
            cwd: Some(self.tools.path().display().to_string()),
            shell: Some(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.into()),
            sandbox,
            sandbox_unix_scope: unix_scope,
            ..CreateSession::default()
        });
        match launched {
            Ok(_) => {}
            Err(HostError::SpawnFailed { reason, .. }) if sandbox => {
                eprintln!("the sandboxed pane is recorded but did not start here: {reason}");
            }
            Err(error) => panic!("unexpected launch error: {error}"),
        }
        assert_eq!(self.launched_with(&session).sandbox, sandbox);
        session
    }

    fn launched_with(&self, session: &SessionId) -> SessionLaunch {
        self.core().inspect(session).unwrap().manifest.launch
    }

    fn sessions(&self) -> BTreeSet<SessionId> {
        self.core()
            .list(None)
            .into_iter()
            .map(|summary| summary.manifest.session)
            .collect()
    }

    fn pane_split_by(&self, parent: &SessionId) -> SessionLaunch {
        let before = self.sessions();
        let answer = self.call(
            &pane(parent),
            "surface.split",
            json!({"direction": "vertical", "cwd": self.tools.path()}),
        );
        let started: Vec<SessionId> = self.sessions().difference(&before).cloned().collect();
        let [child] = started.as_slice() else {
            panic!("the split starts one pane, not {started:?}: {answer:?}");
        };
        self.launched_with(child)
    }

    fn assert_split_opens_only_a_sandboxed_pane_that_does_not_start(
        &self,
        parent: &SessionId,
        sandbox: &str,
    ) {
        let running = self.running();
        let refused = self
            .call(
                &pane(parent),
                "surface.split",
                json!({"direction": "vertical", "cwd": self.tools.path()}),
            )
            .unwrap_err();
        assert!(
            refused.contains("a sandboxed pane cannot open in")
                && refused.contains("does not know the folder of the pane that asked for it"),
            "{refused}"
        );
        let view = self
            .call(&Principal::Window, "layout.view", json!({}))
            .unwrap();
        let panes = &view["view"]["state"]["workspaces"][0]["tabs"][0]["root"]["children"];
        let [_, opened] = panes.as_array().unwrap().as_slice() else {
            panic!("the split opens one pane: {view}");
        };
        let opened = &opened["node"]["surface"]["definition"];
        assert_eq!(opened["env"][SANDBOX_REQUEST_ENV], sandbox, "{opened}");
        assert_eq!(opened["session"], Value::Null, "{opened}");
        assert_eq!(
            self.running(),
            running,
            "no program starts for the refused pane"
        );
    }

    fn running(&self) -> BTreeSet<SessionId> {
        self.core()
            .list(None)
            .into_iter()
            .filter(|summary| summary.live)
            .map(|summary| summary.manifest.session)
            .collect()
    }

    fn assert_refused_as_sandboxed(&self, parent: &SessionId) {
        for (method, params) in [
            ("layout.apply", json!({"op": {"op": "split"}})),
            ("layout.adopt", json!({})),
            ("action.invoke", json!({"name": "anything"})),
        ] {
            let answer = self.call(&pane(parent), method, params);
            assert!(
                answer
                    .as_ref()
                    .is_err_and(|refused| refused.contains("not available to a sandboxed pane")),
                "{method}: {answer:?}"
            );
        }
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        self.close_core();
    }
}

fn pane(session: &SessionId) -> Principal {
    Principal::Pane {
        session: session.to_string(),
        workspace: None,
    }
}

#[test]
fn a_sandboxed_pane_whose_endpoint_is_closed_still_starts_only_sandboxed_panes() {
    let mut bench = Bench::new();
    for unix_scope in [false, true] {
        let parent = bench.launch(true, unix_scope);
        bench.core().close_pane_endpoint(&parent);
        bench.open_worker_with_a_plain_workspace();
        let child = bench.pane_split_by(&parent);
        assert_eq!(
            (child.sandbox, child.sandbox_unix_scope),
            (true, unix_scope),
            "the split pane keeps the confinement its parent was launched with"
        );
        let announced = bench.core().agent_snapshot();
        let announced = announced
            .iter()
            .find(|entry| entry.session == parent)
            .unwrap();
        assert_eq!(
            (announced.sandboxed, announced.sandbox_unix_scope),
            (true, unix_scope)
        );
        bench.assert_refused_as_sandboxed(&parent);
    }
}

#[test]
fn a_sandboxed_pane_whose_endpoint_never_opened_still_starts_only_sandboxed_panes() {
    let mut bench = Bench::new();
    let session = SessionId::new();
    let endpoint = paneflow_home::pane_endpoint_path(bench.home.path(), session.as_str());
    #[cfg(windows)]
    let occupied = paneflow_host::server::bind_owner_only(&endpoint, "occupied").unwrap();
    #[cfg(unix)]
    let occupied = {
        let panes = endpoint.parent().and_then(Path::parent).unwrap();
        std::fs::write(panes, b"").unwrap();
        panes.to_path_buf()
    };
    let parent = bench.launch_as(session, true, false);
    let failed = bench.core().inspect(&parent).unwrap();
    assert!(!failed.live, "{:?}", failed.manifest.lifecycle);
    #[cfg(windows)]
    drop(occupied);
    #[cfg(unix)]
    std::fs::remove_file(occupied).unwrap();
    bench.open_worker_with_a_plain_workspace();
    bench.assert_split_opens_only_a_sandboxed_pane_that_does_not_start(
        &parent,
        SANDBOX_REQUEST_PANEFLOW,
    );
    bench.assert_refused_as_sandboxed(&parent);
}

#[test]
fn a_detached_sandboxed_pane_without_its_endpoint_still_starts_only_sandboxed_panes() {
    let mut bench = Bench::new();
    bench.open_worker_with_a_plain_workspace();
    let before = bench.sessions();
    let _ = bench.call(
        &Principal::Window,
        "surface.split",
        json!({
            "direction": "vertical",
            "cwd": bench.tools.path(),
            "env": {SANDBOX_REQUEST_ENV: SANDBOX_REQUEST_PANEFLOW}
        }),
    );
    let parent = bench.sessions().difference(&before).next().unwrap().clone();
    assert!(bench.launched_with(&parent).sandbox);
    let view = bench
        .call(&Principal::Window, "layout.view", json!({}))
        .unwrap();
    let panes = &view["view"]["state"]["workspaces"][0]["tabs"][0]["root"]["children"];
    let held = panes
        .as_array()
        .unwrap()
        .iter()
        .map(|child| &child["node"])
        .find(|node| {
            let opened = &node["surface"]["definition"];
            opened["env"][SANDBOX_REQUEST_ENV] == SANDBOX_REQUEST_PANEFLOW
        })
        .unwrap_or_else(|| panic!("the sandboxed pane is in {view}"));
    let has_started = bench.running().contains(&parent);
    let shown = &held["surface"]["definition"]["session"];
    assert_eq!(*shown, json!(has_started.then_some(&parent)), "{view}");
    bench
        .call(
            &Principal::Window,
            "layout.apply",
            json!({"ops": [{"op": "float_pane", "pane": held["id"], "bounds":
                {"x": 0.2, "y": 0.2, "width": 0.5, "height": 0.5}}]}),
        )
        .unwrap();
    bench.core().close_pane_endpoint(&parent);
    bench.open_worker();
    assert!(bench.pane_split_by(&parent).sandbox);
    bench.assert_refused_as_sandboxed(&parent);
}

#[test]
fn the_layout_keeps_the_sandbox_of_a_pane_after_its_record_and_its_server_are_gone() {
    let mut bench = Bench::new();
    bench.open_worker_with_a_plain_workspace();
    let shown = bench.launch(true, true);
    let launched = bench.core().inspect(&shown).unwrap().manifest;
    let folder = launched
        .launch
        .sandbox_folder
        .unwrap_or_else(|| PathBuf::from(launched.cwd));
    let view = bench
        .call(&Principal::Window, "layout.view", json!({}))
        .unwrap();
    let beside = &view["view"]["state"]["workspaces"][0]["tabs"][0]["root"]["id"];
    bench
        .call(
            &Principal::Window,
            "layout.apply",
            json!({"ops": [{
                "op": "split",
                "target": beside,
                "direction": "vertical",
                "edge": "after",
                "focus": false,
                "pane": {"id": PLACEHOLDER_FLOOR, "active": 0, "surfaces": [{
                    "id": PLACEHOLDER_FLOOR + 1,
                    "definition": {"surface_type": "terminal", "session": shown}
                }]}
            }]}),
        )
        .unwrap();
    let asked = json!({
        SANDBOX_REQUEST_ENV: SANDBOX_REQUEST_PANEFLOW_UNIX_SCOPE,
        SANDBOX_FOLDER_ENV: folder,
    });
    let answered = bench
        .call(&Principal::Window, "layout.view", json!({}))
        .unwrap();
    assert_eq!(
        surface_showing(&answered, &shown)["env"],
        asked,
        "the layout holds the sandbox as soon as it shows the pane"
    );
    bench.close_core();
    std::fs::remove_file(paneflow_host::manifest::manifest_path(
        bench.home.path(),
        &shown,
    ))
    .unwrap();
    bench.open_core();
    bench.open_worker();
    assert!(bench.core().inspect(&shown).is_err());
    let reopened = bench
        .call(&Principal::Window, "layout.view", json!({}))
        .unwrap();
    assert_eq!(surface_showing(&reopened, &shown)["env"], asked);
}

fn surface_showing(value: &Value, session: &SessionId) -> Value {
    match value {
        Value::Object(fields) if value["session"] == session.as_str() => json!(fields),
        Value::Object(fields) => fields
            .values()
            .map(|field| surface_showing(field, session))
            .find(|found| !found.is_null())
            .unwrap_or_default(),
        Value::Array(items) => items
            .iter()
            .map(|item| surface_showing(item, session))
            .find(|found| !found.is_null())
            .unwrap_or_default(),
        _ => Value::Null,
    }
}

#[test]
fn a_sandboxed_pane_resumed_by_a_new_server_still_starts_only_sandboxed_panes() {
    let mut bench = Bench::new();
    let parent = bench.launch(true, true);
    bench.close_core();
    bench.open_core();
    bench.open_worker_with_a_plain_workspace();
    let before_the_resume = bench.pane_split_by(&parent);
    assert!(before_the_resume.sandbox && before_the_resume.sandbox_unix_scope);
    let _ = bench.core().restart(&parent, None);
    let resumed = bench.launched_with(&parent);
    assert!(resumed.sandbox && resumed.sandbox_unix_scope);
    assert!(bench.pane_split_by(&parent).sandbox);
    bench.assert_refused_as_sandboxed(&parent);
}

#[cfg(windows)]
#[test]
fn a_saved_sandboxed_pane_in_the_home_folder_says_why_it_does_not_start_and_keeps_its_place() {
    let user = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("USERPROFILE", user.path());
    }
    let mut bench = Bench::new();
    bench.open_worker_with_a_plain_workspace();
    let before = bench.sessions();
    bench
        .call(
            &Principal::Window,
            "surface.split",
            json!({
                "direction": "vertical",
                "cwd": bench.tools.path(),
                "env": {SANDBOX_REQUEST_ENV: SANDBOX_REQUEST_PANEFLOW}
            }),
        )
        .unwrap();
    let pane = bench.sessions().difference(&before).next().unwrap().clone();
    let placed = |bench: &Bench| {
        bench
            .call(&Principal::Window, "layout.view", json!({}))
            .unwrap()
            .to_string()
            .contains(pane.as_str())
    };
    assert!(placed(&bench));
    bench.close_core();
    let path = paneflow_host::manifest::manifest_path(bench.home.path(), &pane);
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    saved["cwd"] = json!(user.path());
    std::fs::write(&path, saved.to_string()).unwrap();
    for _ in 0..2 {
        bench.open_core();
        bench.open_worker();
        match bench.core().restart(&pane, None) {
            Err(HostError::SpawnFailed { reason, .. }) => {
                assert!(reason.contains("it is your home folder"), "{reason}");
            }
            other => panic!("a sandboxed pane must not start in the home folder: {other:?}"),
        }
        assert!(placed(&bench), "the refused pane left the layout");
        bench.close_core();
    }
}

#[test]
fn no_worker_method_reads_params_that_name_no_field() {
    let mut bench = Bench::new();
    bench.open_worker_with_a_plain_workspace();
    let catalog = paneflow_api::catalog().unwrap();
    let methods: Vec<&str> = catalog
        .owned_by(paneflow_api::Owner::Worker)
        .map(paneflow_api::Descriptor::name)
        .collect();
    assert!(methods.contains(&"workspace.create") && methods.contains(&"action.invoke"));
    for method in methods {
        let refused = bench
            .call(&Principal::Window, method, json!([]))
            .unwrap_err();
        assert!(
            refused.contains("params must be an object"),
            "{method}: {refused}"
        );
    }
}

#[test]
fn a_pane_the_server_no_longer_knows_counts_as_sandboxed() {
    let mut bench = Bench::new();
    bench.open_worker_with_a_plain_workspace();
    let removed = SessionId::new();
    bench.assert_split_opens_only_a_sandboxed_pane_that_does_not_start(
        &removed,
        SANDBOX_REQUEST_PANEFLOW_UNIX_SCOPE,
    );
    bench.assert_refused_as_sandboxed(&removed);
    let created = bench
        .core()
        .confined_as(&pane(&removed), CreateSession::default());
    assert!(created.sandbox && created.sandbox_unix_scope, "{created:?}");
}

#[test]
fn a_pane_stored_by_the_release_that_had_no_sandbox_starts_plain_panes() {
    let mut bench = Bench::new();
    bench.close_core();
    let session = SessionId::new();
    let stored = json!({
        "schema": 1,
        "session": session,
        "generation": 1,
        "host_instance": paneflow_config::schema::HostInstanceToken::new(),
        "cwd": bench.tools.path(),
        "launch": {
            "shell": if cfg!(windows) { "cmd.exe" } else { "/bin/sh" },
            "cols": 80,
            "rows": 24
        },
        "lifecycle": {"state": "lost"},
        "host_protocol_version": 1,
        "created_at_ms": paneflow_serve::state::now_ms(),
        "updated_at_ms": paneflow_serve::state::now_ms()
    });
    let path = paneflow_host::manifest::manifest_path(bench.home.path(), &session);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, stored.to_string()).unwrap();
    bench.open_core();
    bench.open_worker_with_a_plain_workspace();
    assert!(!bench.pane_split_by(&session).sandbox);
    bench.core().restart(&session, None).unwrap();
    assert!(!bench.launched_with(&session).sandbox);
    assert!(!bench.pane_split_by(&session).sandbox);
}
