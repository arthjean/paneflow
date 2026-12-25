#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use paneflow_api::Principal;
use paneflow_api::methods::surface_type::{SurfaceType, SurfaceVariant};
use paneflow_config::schema::{
    SANDBOX_FOLDER_ENV, SANDBOX_REQUEST_ENV, SANDBOX_REQUEST_PANEFLOW,
    SANDBOX_REQUEST_PANEFLOW_UNIX_SCOPE, SessionId, SurfaceDefinition,
};
use paneflow_host::host::InheritedSandbox;
use paneflow_host::manifest::SessionLaunch;
use paneflow_host::worker_lane::LaneCaller;
use paneflow_host::{CreateSession, HostError, HostTimings, SessionHost};
use paneflow_serve::layout_authority::PLACEHOLDER_FLOOR;
use paneflow_serve::registry::ServeError;
use paneflow_serve::surface_types::{RunningSurface, Starting, SurfaceDriver};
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
    lane: Option<Arc<dyn paneflow_host::worker_lane::WorkerLane>>,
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
            lane: None,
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
        self.lane = self.server.as_ref().map(support::Server::lane);
    }

    fn call(&self, principal: &Principal, method: &str, params: Value) -> Result<Value, String> {
        self.lane
            .as_ref()
            .unwrap()
            .call(
                &LaneCaller {
                    client_id: &format!("{principal:?}"),
                    principal,
                    peer: None,
                    user: None,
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

    fn launch_in_a_sandbox(&self, unix_scope: bool) -> SessionId {
        let session = self.launch(true, unix_scope);
        assert!(
            self.running().contains(&session),
            "this needs a sandbox: on Linux, install bubblewrap"
        );
        session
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
        let parent = bench.launch_in_a_sandbox(unix_scope);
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
    assert!(
        bench.running().contains(&parent),
        "this needs a sandbox: on Linux, install bubblewrap"
    );
    let shown = &held["surface"]["definition"]["session"];
    assert_eq!(*shown, json!(parent), "{view}");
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
    let recorded_folder = launched.launch.sandbox_folder;
    let folder = recorded_folder
        .clone()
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
    let record = paneflow_host::manifest::manifest_path(bench.home.path(), &shown);
    bench.close_core();
    std::fs::remove_file(&record).unwrap();
    bench.open_core();
    bench.open_worker();
    let taken_back = bench.core().inspect(&shown).unwrap().manifest.launch;
    assert!(taken_back.sandbox);
    assert_eq!(taken_back.sandbox_folder, recorded_folder);
    bench.close_core();
    std::fs::remove_file(&record).unwrap();
    std::fs::remove_dir_all(paneflow_home::surface_states_dir_in(bench.home.path())).unwrap();
    bench.open_core();
    bench.open_worker();
    assert!(bench.core().inspect(&shown).is_err());
    let reopened = bench
        .call(&Principal::Window, "layout.view", json!({}))
        .unwrap();
    assert_eq!(surface_showing(&reopened, &shown)["env"], asked);
}

type Started = Arc<Mutex<Vec<(u64, Option<String>)>>>;

#[derive(Clone, Default)]
struct Gauge {
    name: &'static str,
    sandbox: bool,
    confines: bool,
    started: Started,
}

struct Shown;

impl RunningSurface for Shown {}

impl Gauge {
    fn has_started(&self, count: usize) -> Vec<(u64, Option<String>)> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            let started = self.started.lock().unwrap().clone();
            if started.len() >= count {
                return started;
            }
            assert!(std::time::Instant::now() < deadline, "only {started:?}");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

impl SurfaceDriver for Gauge {
    fn describe(&self) -> SurfaceType {
        SurfaceType {
            name: self.name.into(),
            sandbox: self.sandbox,
            variants: vec![SurfaceVariant {
                name: "plain".into(),
                variant: format!("{}.plain", self.name),
                ..SurfaceVariant::default()
            }],
            ..SurfaceType::default()
        }
    }

    fn confine(
        &self,
        _: &InheritedSandbox,
        definition: SurfaceDefinition,
    ) -> Option<SurfaceDefinition> {
        self.confines.then(|| SurfaceDefinition {
            prompt: Some("confined".into()),
            ..definition
        })
    }

    fn start(&self, starting: Starting) -> Result<Arc<dyn RunningSurface>, ServeError> {
        self.started
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((starting.surface, starting.definition.prompt));
        Ok(Arc::new(Shown))
    }
}

#[test]
fn a_surface_created_by_a_sandboxed_pane_stays_in_the_sandbox_or_is_refused() {
    let mut bench = Bench::new();
    let parent = bench.launch_in_a_sandbox(true);
    bench.open_worker_with_a_plain_workspace();
    let worker = bench.server.as_ref().unwrap().worker();
    for (name, sandbox, confines) in [
        ("silent", false, false),
        ("undeclared", false, true),
        ("unable", true, false),
        ("confined", true, true),
    ] {
        worker
            .register_surface_type(Arc::new(Gauge {
                name,
                sandbox,
                confines,
                ..Gauge::default()
            }))
            .unwrap();
    }
    let notes = bench.tools.path().join("notes.md");
    std::fs::write(&notes, "# Notes\n").unwrap();
    let create = |principal: &Principal, variant: &str| {
        let options = match variant {
            "document.markdown" => json!({"path": notes}),
            "terminal.shell" => json!({"cwd": bench.tools.path()}),
            _ => json!({}),
        };
        bench.call(
            principal,
            "surface.create",
            json!({"variant": variant, "options": options}),
        )
    };
    let state = || {
        bench
            .call(&Principal::Window, "layout.view", json!({}))
            .unwrap()["view"]["state"]
            .take()
    };
    let before = state();
    for variant in [
        "document.markdown",
        "silent.plain",
        "undeclared.plain",
        "unable.plain",
    ] {
        let refused = create(&pane(&parent), variant).unwrap_err();
        assert!(
            refused.contains("not available to a sandboxed pane"),
            "{variant}: {refused}"
        );
    }
    assert_eq!(state(), before);
    for variant in ["document.markdown", "silent.plain"] {
        create(&Principal::Window, variant).unwrap();
    }

    create(&pane(&parent), "confined.plain").unwrap();
    assert!(state().to_string().contains(r#""prompt":"confined""#));

    let known = bench.sessions();
    let answer = create(&pane(&parent), "terminal.shell");
    let started: Vec<SessionId> = bench.sessions().difference(&known).cloned().collect();
    let [child] = started.as_slice() else {
        panic!("one terminal starts, not {started:?}: {answer:?}");
    };
    let child = bench.launched_with(child);
    assert_eq!((child.sandbox, child.sandbox_unix_scope), (true, true));
}

fn window(bench: &Bench, method: &str, params: Value) -> Value {
    bench
        .call(&Principal::Window, method, params)
        .unwrap_or_else(|error| panic!("{method}: {error}"))
}

fn register(bench: &Bench, gauge: &Gauge) {
    let worker = bench.server.as_ref().unwrap().worker();
    worker
        .register_surface_type(Arc::new(gauge.clone()))
        .unwrap();
}

fn beside(bench: &Bench, principal: &Principal, variant: &str) -> Result<(u64, Value), String> {
    let made = bench.call(
        principal,
        "surface.create",
        json!({"variant": variant, "direction": "vertical"}),
    )?;
    let surface = made["surface_id"].as_u64().unwrap();
    let shown = window(bench, "surface.describe", json!({"surface_id": surface}));
    Ok((surface, shown["surface"]["slot_id"].clone()))
}

fn layout_state(bench: &Bench) -> Value {
    window(bench, "layout.view", json!({}))["view"]["state"].take()
}

#[test]
fn a_sandboxed_pane_cannot_bring_back_a_surface_it_may_not_create() {
    let mut bench = Bench::new();
    let parent = pane(&bench.launch(true, true));
    bench.open_worker_with_a_plain_workspace();
    let silent = Gauge {
        name: "silent",
        ..Gauge::default()
    };
    register(&bench, &silent);
    let (surface, slot) = beside(&bench, &Principal::Window, "silent.plain").unwrap();
    let close = json!({"op": "close_pane", "pane": slot, "undoable_for_secs": 60});
    bench
        .call(&parent, "layout.apply", json!({"op": close}))
        .unwrap();
    beside(&bench, &parent, "silent.plain").unwrap_err();
    let before = layout_state(&bench);
    let undo = json!({"op": "undo_close", "tab": null});
    for params in [json!({"op": undo}), json!({"ops": [undo]})] {
        let refused = bench.call(&parent, "layout.apply", params).unwrap_err();
        assert!(
            refused.contains("not available to a sandboxed pane"),
            "{refused}"
        );
    }
    assert_eq!(layout_state(&bench), before);
    assert_eq!(*silent.started.lock().unwrap(), [(surface, None)]);
    let of_another = bench
        .call(&Principal::Window, "layout.apply", json!({"op": undo}))
        .unwrap_err();
    assert!(of_another.contains("not_found"), "{of_another}");
}

#[test]
fn a_surface_created_in_a_sandbox_starts_again_only_in_it() {
    let mut bench = Bench::new();
    let parent = pane(&bench.launch(true, true));
    bench.open_worker_with_a_plain_workspace();
    let gauge = Gauge {
        name: "gauge",
        sandbox: true,
        confines: true,
        ..Gauge::default()
    };
    register(&bench, &gauge);
    let plain = layout_state(&bench)["workspaces"][0]["tabs"][0]["root"]["id"].clone();
    let (surface, slot) = beside(&bench, &parent, "gauge.plain").unwrap();
    let confined = (surface, Some("confined".to_string()));
    for (principal, op) in [
        (
            &parent,
            json!({"op": "close_pane", "pane": slot, "undoable_for_secs": 60}),
        ),
        (&parent, json!({"op": "undo_close", "tab": null})),
    ] {
        bench
            .call(principal, "layout.apply", json!({"op": op}))
            .unwrap();
    }
    assert_eq!(
        *gauge.started.lock().unwrap(),
        std::slice::from_ref(&confined),
        "a held surface keeps running until its undo"
    );

    for confines in [false, true] {
        bench.close_core();
        bench.open_core();
        bench.open_worker();
        let later = Gauge {
            name: "gauge",
            sandbox: confines,
            confines,
            ..Gauge::default()
        };
        register(&bench, &later);
        later.has_started(usize::from(confines));
        let slot = window(&bench, "surface.describe", json!({"surface_id": surface}))["surface"]
            ["slot_id"]
            .clone();
        for op in [
            json!({"op": "float_pane", "pane": slot,
                "bounds": {"x": 0.1, "y": 0.1, "width": 0.5, "height": 0.5}}),
            json!({"op": "move_pane", "pane": slot, "target": plain, "direction": "vertical", "edge": "after"}),
            json!({"op": "close_pane", "pane": slot, "undoable_for_secs": 60}),
            json!({"op": "undo_close", "tab": null}),
        ] {
            window(&bench, "layout.apply", json!({"op": op}));
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while window(&bench, "surface.describe", json!({"surface_id": surface}))["surface"]["live"]
            != confines
        {
            assert!(
                std::time::Instant::now() < deadline,
                "live is not {confines}"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let expected = if confines {
            vec![confined.clone()]
        } else {
            Vec::new()
        };
        assert_eq!(later.has_started(expected.len()), expected);
    }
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
    let parent = bench.launch_in_a_sandbox(true);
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

#[test]
fn a_sandboxed_pane_reaches_no_file_through_the_files_service() {
    let mut bench = Bench::new();
    let sandboxed = bench.launch(true, true);
    let plain = bench.launch(false, false);
    bench.open_worker_with_a_plain_workspace();
    let create = json!({"variant": "files", "detached": true,
        "options": {"cwd": bench.tools.path()}});
    let refused = |answer: Result<Value, String>| {
        assert!(
            answer
                .as_ref()
                .is_err_and(|refused| refused.contains("not available to a sandboxed pane")),
            "{answer:?}"
        );
    };
    refused(bench.call(&pane(&sandboxed), "surface.create", create.clone()));
    let made = bench
        .call(&Principal::Window, "surface.create", create)
        .unwrap();
    let make = |name: &str| json!({"surface_id": made["surface_id"], "method": "create", "args": {"path": name}});
    refused(bench.call(&pane(&sandboxed), "surface.call", make("escaped")));
    assert!(!bench.tools.path().join("escaped").exists());
    bench
        .call(&pane(&plain), "surface.call", make("made"))
        .unwrap();
    assert!(bench.tools.path().join("made").exists());
}
