mod detached;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{AppContext as _, Context, Focusable as _, TestAppContext};
use paneflow_host::{HostClient, protocol::ClientHello};
use paneflow_layout::{Node, Op, Snapshot};
use serde_json::{Value, json};

use super::Rig;
use crate::PaneFlowApp;
use crate::app::layout_bridge::sync::PLACEHOLDER_FLOOR;
use crate::{ClosePane, CloseTab, NewTab, NextTab, SplitVertically, ToggleZoom, UndoClosePane};

const PATIENCE: Duration = Duration::from_secs(60);
const NO_CHANGE: [&str; 0] = [];

fn mount(cx: &mut TestAppContext) -> (PathBuf, Rig<'_>) {
    let rig = Rig::mount(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    (home, rig)
}

type Created = Arc<std::sync::Mutex<Vec<paneflow_host::CreateSession>>>;

#[derive(Clone, Default)]
struct RecordingStarter {
    created: Created,
    refuses: Arc<std::sync::atomic::AtomicBool>,
}

struct RecordingLink(RecordingStarter);

impl paneflow_serve::launcher::SessionStarter for RecordingStarter {
    fn connect(
        &self,
    ) -> Result<Box<dyn paneflow_serve::launcher::SessionLink>, paneflow_serve::launcher::LaunchError>
    {
        Ok(Box::new(RecordingLink(self.clone())))
    }
}

impl paneflow_serve::launcher::SessionLink for RecordingLink {
    fn exists(
        &mut self,
        session: &paneflow_config::schema::SessionId,
    ) -> Result<bool, paneflow_serve::launcher::LaunchError> {
        Ok(self
            .0
            .created
            .lock()
            .expect("the record")
            .iter()
            .any(|created| created.session.as_ref() == Some(session)))
    }

    fn create(
        &mut self,
        request: &paneflow_host::CreateSession,
        _: Option<paneflow_host::drawn::DrawnProgram>,
    ) -> Result<Option<paneflow_host::host::CreatedSession>, paneflow_serve::launcher::LaunchError>
    {
        if self.0.refuses.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(paneflow_serve::launcher::LaunchError::Refused(
                "the shell does not start".to_string(),
            ));
        }
        self.0
            .created
            .lock()
            .expect("the record")
            .push(request.clone());
        Ok(None)
    }
}

pub(super) struct Running {
    server: Option<paneflow_host::ServerHandle>,
    worker: Option<paneflow_serve::worker::RunningWorker>,
    host: Option<Arc<paneflow_host::SessionHost>>,
    endpoint: PathBuf,
    starter: RecordingStarter,
}

impl Running {
    pub(super) fn tell_to_stop(&self) {
        self.host
            .as_ref()
            .expect("the server runs")
            .request_shutdown(true)
            .expect("the server is told to stop");
    }

    pub(super) fn open(home: &Path) -> Self {
        Self::open_at(home, home)
    }

    fn open_at(home: &Path, client_home: &Path) -> Self {
        Self::open_limited(home, client_home, paneflow_layout::Limits::default())
    }

    fn open_limited(home: &Path, client_home: &Path, limits: paneflow_layout::Limits) -> Self {
        let endpoint = paneflow_home::host_endpoint_path(client_home);
        let host = paneflow_host::SessionHost::open(
            home,
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("a host");
        let starter = RecordingStarter::default();
        let worker = paneflow_serve::open_with(
            &host,
            paneflow_serve::Launching {
                support: paneflow_serve::launcher::LaunchSupport::default(),
                starter: Some(Arc::new(starter.clone())),
                limits,
                ..Default::default()
            },
        )
        .expect("the worker part of the server");
        host.serve_worker_lane(worker.control_lane());
        let server = paneflow_host::ServerHandle::spawn(Arc::clone(&host), endpoint.clone())
            .expect("the server endpoint");
        Self {
            server: Some(server),
            worker: Some(worker),
            host: Some(host),
            endpoint,
            starter,
        }
    }

    fn created(&self) -> Vec<paneflow_host::CreateSession> {
        self.starter.created.lock().expect("the record").clone()
    }

    fn refuse_launches(&self) {
        self.starter
            .refuses
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn stop(mut self) {
        self.shut();
    }

    pub(super) fn shut(&mut self) {
        if let Some(server) = self.server.take() {
            let _ = server.stop();
        }
        if let Some(worker) = self.worker.take() {
            worker.stop();
        }
        if let Some(host) = self.host.take() {
            host.retire();
        }
        crate::control_link::forget(&self.endpoint);
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.shut();
    }
}

fn call(home: &Path, method: &str, params: Value) -> Value {
    HostClient::connect(
        &paneflow_home::host_endpoint_path(home),
        &ClientHello::control("layout-pin-server"),
    )
    .expect("the server answers")
    .call_within(method, params, PATIENCE)
    .unwrap_or_else(|error| panic!("{method} failed: {error:?}"))
}

fn call_as_script(
    home: &Path,
    method: &str,
    params: Value,
) -> Result<Value, paneflow_host::HostClientError> {
    HostClient::connect(
        &paneflow_home::host_endpoint_path(home),
        &ClientHello::control("layout-pin-script"),
    )
    .expect("the server answers")
    .call(method, params)
}

fn server_view(home: &Path) -> Snapshot {
    let view = call(home, "layout.view", json!({}));
    serde_json::from_value(view["view"].clone()).expect("the view is a snapshot")
}

fn server_layout_status(home: &Path) -> Value {
    call(home, "worker.status", json!({}))["layout"].clone()
}

fn window_snapshot(rig: &mut Rig<'_>) -> Snapshot {
    rig.cx
        .update(|_, cx| rig.app.read(cx).layout.model().snapshot())
}

fn changes_sent(rig: &mut Rig<'_>) -> Vec<String> {
    rig.cx
        .update(|_, cx| rig.app.read(cx).layout.sync.changes_sent())
}

fn changes_since(rig: &mut Rig<'_>, sent: usize) -> Vec<String> {
    changes_sent(rig).split_off(sent)
}

fn pump(rig: &mut Rig<'_>, what: &str, done: impl Fn(&PaneFlowApp) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        rig.act(|app, _, cx| app.process_layout_client(cx));
        let app = rig.app.clone();
        if rig.cx.update(|_, cx| done(app.read(cx))) {
            return;
        }
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn settled(app: &PaneFlowApp) -> bool {
    app.layout.sync.is_settled()
}

fn assert_converged(rig: &mut Rig<'_>, home: &Path) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        pump(rig, "the window settling with the server", settled);
        let window = window_snapshot(rig).state;
        let server = server_view(home).state;
        if window.workspaces == server.workspaces
            && window.active_workspace == server.active_workspace
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the window never drew the server's layout\nwindow: {window:#?}\nserver: {server:#?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn attach(rig: &mut Rig<'_>) {
    rig.act(|app, _, cx| app.start_layout_client(false, cx));
    pump(rig, "the window attaching", settled);
}

fn finish(rig: &mut Rig<'_>, server: Running) {
    rig.act(|app, _, _| {
        app.session_exit_pending = true;
    });
    server.stop();
    rig.cx.run_until_parked();
}

fn open_alpha(home: &Path) -> Running {
    let server = Running::open(home);
    let opened = call(home, "workspace.create", json!({"name": "alpha"}));
    assert_eq!(opened["panes"], 1, "{opened}");
    server
}

fn shown_panes(app: &PaneFlowApp) -> usize {
    app.shown_workspace_idx()
        .and_then(|idx| app.workspaces.get(idx))
        .and_then(|ws| ws.active_tab().root.as_ref())
        .map_or(0, |root| root.leaf_count())
}

#[gpui::test]
fn pin_the_window_creates_catalog_panes_and_keeps_refused_options(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_window_creates_catalog_panes_and_keeps_refused_options) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    let home = paneflow_home::paneflow_home().unwrap();
    let server = crate::test_server::TestServer::start(&home);
    call(
        &home,
        "workspace.create",
        json!({"name": "alpha", "cwd": home}),
    );
    attach(&mut rig);
    pump(&mut rig, "the creation catalog", |app| {
        app.surface_choices()
            .any(|choice| choice.variant.variant == "files.browser")
    });
    rig.cx
        .update(|_, cx| crate::keybindings::register_editing_keys(cx));
    let active = rig.act(|app, _, _| app.focused_layout_pane().unwrap());
    let pane = active.entity_id().as_u64();
    let plus = Box::leak(format!("pane-{pane}-tab-new").into_boxed_str());
    let point = rig.cx.debug_bounds(plus).unwrap().center();
    rig.cx.simulate_click(point, gpui::Modifiers::default());
    assert_converged(&mut rig, &home);
    rig.act(|app, _, cx| {
        assert_eq!(active.read(cx).panes().len(), 2);
        assert!(app.surface_creator.is_none());
    });

    rig.cx
        .simulate_mouse_down(point, gpui::MouseButton::Right, gpui::Modifiers::default());
    rig.act(|_, _, _| {});
    let browser = rig.act(|app, _, cx| {
        assert!(
            active
                .read(cx)
                .new_tab_menu_preset("File Browser")
                .is_some()
        );
        app.new_tab_presets(0).len()
            + app
                .catalog_presets()
                .position(|preset| preset.label == "File Browser")
                .unwrap()
    });
    let row = Box::leak(format!("pane-{pane}-new-tab-{browser}").into_boxed_str());
    let item = rig.cx.debug_bounds(row).unwrap().center();
    rig.cx.simulate_click(item, gpui::Modifiers::default());
    rig.act(|_, _, _| {});
    assert!(rig.cx.debug_bounds("surface-creator").is_some());

    let fill = |rig: &mut Rig<'_>, name, value: &str| {
        rig.act(|app, _, cx| {
            let input = app
                .surface_creator
                .as_ref()
                .unwrap()
                .option_input(name)
                .unwrap();
            input.update(cx, |input, cx| input.set_value(value.to_owned(), cx));
        });
    };
    let wait = |rig: &mut Rig<'_>, variant: &str| {
        pump(rig, &format!("the new catalog surface {variant}"), |app| {
            if let Some(reason) = app.surface_creator.as_ref().and_then(|draft| draft.error()) {
                panic!("{variant} was refused: {reason}");
            }
            app.layout.model().state().workspaces[0]
                .surfaces()
                .any(|surface| surface.definition.variant.as_deref() == Some(variant))
        });
    };
    fill(&mut rig, "cwd", home.to_str().unwrap());
    let button = rig
        .cx
        .debug_bounds("surface-create-confirm")
        .unwrap()
        .center();
    rig.cx.simulate_click(button, gpui::Modifiers::default());
    wait(&mut rig, "browser");
    pump(&mut rig, "the dismissed options dialog", |app| {
        app.surface_creator.is_none()
    });

    let keyboard_pick = |rig: &mut Rig<'_>, label| {
        rig.act(|app, window, cx| {
            app.open_command_palette(window, cx);
            app.command_palette_filter("new pane", cx);
        });
        rig.cx.simulate_keystrokes("enter");
        rig.act(|app, _, cx| app.command_palette_filter(label, cx));
        rig.cx.simulate_keystrokes("enter");
        rig.act(|_, _, _| {});
    };
    let notes = home.join("example.txt");
    std::fs::write(&notes, "example contents").unwrap();
    keyboard_pick(&mut rig, "File Viewer");
    fill(&mut rig, "path", notes.to_str().unwrap());
    rig.cx.simulate_keystrokes("enter");
    wait(&mut rig, "file");
    pump(&mut rig, "the dismissed viewer dialog", |app| {
        app.surface_creator.is_none()
    });

    keyboard_pick(&mut rig, "Dial Tunnel");
    rig.cx.simulate_keystrokes("enter");
    pump(&mut rig, "the server's option refusal", |app| {
        app.surface_creator
            .as_ref()
            .and_then(|draft| draft.error())
            .is_some_and(|error| error.contains("target port"))
    });
    assert!(rig.cx.debug_bounds("surface-creator").is_some());
    fill(&mut rig, "port", "1");
    rig.cx.simulate_keystrokes("enter");
    wait(&mut rig, "dial");
    pump(&mut rig, "the dismissed tunnel dialog", |app| {
        app.surface_creator.is_none()
    });

    let worker = server.worker();
    worker.register_surface_type(Arc::new(Counter)).unwrap();
    worker
        .withdraw_surface_type(
            "counter",
            paneflow_serve::surface_types::Outage {
                reason: "crashed".into(),
                message: "The counter stopped.".into(),
                retry_at: None,
            },
        )
        .unwrap();
    pump(&mut rig, "the unavailable plugin in the catalog", |app| {
        app.surface_choices()
            .any(|choice| choice.unavailable.as_deref() == Some("The counter stopped."))
    });
    keyboard_pick(&mut rig, "counter.plain");
    rig.act(|app, _, cx| {
        assert!(app.command_palette_is_open());
        assert!(
            app.command_palette_entries(cx)
                .iter()
                .any(|(label, reason)| {
                    label == "Counter" && reason.as_deref() == Some("The counter stopped.")
                })
        );
        assert!(app.surface_creator.is_none());
    });
    rig.act(|app, _, _| app.session_exit_pending = true);
    server.stop();
}

#[gpui::test]
fn pin_a_saved_machine_opens_from_each_window_entry_point(cx: &mut TestAppContext) {
    use crate::test_server::{Network, TestServer, pair_through, pairing_address};

    if super::ran_in_its_own_home(pin_a_saved_machine_opens_from_each_window_entry_point) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let far_home = tempfile::tempdir().unwrap();
    let address = pairing_address();
    let network = Network::to(address);
    let config = |pairing| {
        json!({
            "default_shell": if cfg!(windows) { "cmd.exe" } else { "/bin/sh" },
            "shell_integration": false,
            "server": {"pairing": {"listen": pairing}},
        })
    };
    std::fs::write(
        paneflow_home::config_path_in(far_home.path()),
        config(vec![address.to_string()]).to_string(),
    )
    .unwrap();
    std::fs::write(
        paneflow_home::config_path_in(&home),
        config(vec![]).to_string(),
    )
    .unwrap();
    let far = TestServer::start(far_home.path());
    let near = TestServer::start(&home);
    let (entry, _) = pair_through(&network, &far, &home);
    let own = crate::control_link::link(&near.endpoint).unwrap();
    entry.register(&own, "Studio").unwrap();
    let workspace = call(
        &home,
        "workspace.create",
        json!({"name": "alpha", "cwd": home}),
    )["workspace_id"]
        .clone();
    attach(&mut rig);
    pump(&mut rig, "the saved machine reaching the window", |app| {
        app.remote_hosts
            .iter()
            .any(|item| item.host.label == "Studio")
    });

    let remote_count = |rig: &mut Rig<'_>| {
        rig.act(|app, _, cx| {
            crate::workspace::panes_across(&app.workspaces)
                .iter()
                .flat_map(|group| group.read(cx).panes())
                .filter(|pane| pane.host_label.as_deref() == Some("Studio"))
                .count()
        })
    };
    let settled_count = |rig: &mut Rig<'_>, count| {
        pump(rig, "the split arriving in the window", |app| {
            shown_panes(app) == count + 1
        });
        assert_eq!(remote_count(rig), count);
        let view = call(&home, "workspace.view", json!({"workspace_id": workspace}));
        assert_eq!(view["tabs"].as_array().unwrap().len(), 1);
        assert_eq!(
            view["tabs"][0]["panes"].as_array().unwrap().len(),
            count + 1
        );
    };
    rig.act(|app, window, cx| {
        app.open_command_palette(window, cx);
        app.command_palette_filter("new terminal on", cx);
        app.command_palette_choose("New terminal on…", window, cx);
        app.command_palette_choose("Studio", window, cx);
    });
    settled_count(&mut rig, 1);
    let remote_row = &call(&home, "workspace.view", json!({"workspace_id": workspace}))["tabs"][0]
        ["panes"][1]["surface"];
    let remote_id = remote_row["surface_id"].as_u64().unwrap();
    let far_sessions = crate::test_server::call(&far.endpoint, "session.list", json!({}), PATIENCE);
    let session = far_sessions["sessions"][0]["session"].as_str().unwrap();
    let session = paneflow_config::schema::SessionId::parse(session).unwrap();
    let fixture = far_home
        .path()
        .join(format!("claude{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(std::env::current_exe().unwrap(), &fixture).unwrap();
    let args = "--exact app::layout_pins::pane_status::an_agent_that_declares_itself_and_waits --nocapture";
    #[cfg(windows)]
    let command = format!(
        "set \"PANEFLOW_TEST_DECLARED_APP=claude\" && set \"PANEFLOW_TEST_DECLARED_STATE=blocked\" && \"{}\" {args}\r",
        fixture.display()
    );
    #[cfg(unix)]
    let command = format!(
        "PANEFLOW_TEST_DECLARED_APP=claude PANEFLOW_TEST_DECLARED_STATE=blocked '{}' {args}\r",
        fixture.display()
    );
    far.host()
        .input(&session, None, command.into_bytes())
        .unwrap();
    let remote_status_selector = Box::leak(format!("agent-status-{remote_id}").into_boxed_str());
    rig.act(|app, _, cx| {
        if !app.primary_sidebar_visible() {
            app.toggle_primary_sidebar(cx);
        }
        app.set_agents_section_collapsed(false, cx);
        app.reread_surface_states(cx);
    });
    let deadline = Instant::now() + PATIENCE;
    loop {
        rig.act(|app, window, cx| {
            app.process_layout_client(cx);
            app.process_host_agent_frames(cx);
            window.refresh();
        });
        if rig.cx.debug_bounds(remote_status_selector).is_some() {
            break;
        }
        if Instant::now() >= deadline {
            let candidates = rig.act(|app, _, cx| {
                crate::app::sidebar::agents::agent_candidates(&app.workspaces, None, cx)
            });
            let near_snapshot = call(&home, "agent.snapshot", json!({}));
            let far_snapshot =
                crate::test_server::call(&far.endpoint, "agent.snapshot", json!({}), PATIENCE);
            panic!(
                "the remote status never reached the sidebar: {remote_row}, {candidates:?}, local snapshot {near_snapshot}, remote snapshot {far_snapshot}"
            );
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    rig.cx.update(|window, cx| {
        crate::keybindings::register_editing_keys(cx);
        window.activate_window();
    });
    rig.act(|app, _, _| app.start_lua_config_stream());
    super::lua::pump_until(&rig.app, rig.cx, "the machine shortcut", |app, _| {
        app.shortcut_for_action("open_terminal_host_picker")
            .is_some()
    });
    rig.act(|app, window, cx| {
        app.handle_focus_workspaces_sidebar(&crate::FocusWorkspacesSidebar, window, cx);
    });
    rig.cx.simulate_keystrokes("secondary-alt-shift-t");
    super::lua::pump_until(&rig.app, rig.cx, "the machine picker shortcut", |app, _| {
        app.command_palette_is_open()
    });
    rig.act(|app, window, cx| app.command_palette_choose("Studio", window, cx));
    settled_count(&mut rig, 2);

    let (local, remote) = rig.act(|app, _, cx| {
        let panes = crate::workspace::panes_across(&app.workspaces);
        let find = |remote| {
            panes
                .iter()
                .find(|pane| pane.read(cx).active_pane().host_label.is_some() == remote)
                .unwrap()
                .clone()
        };
        (find(false), find(true))
    });
    let remote_surface = rig.act(|_, _, cx| remote.read(cx).surface().clone());
    rig.act(|_, _, cx| {
        local.update(cx, |_, cx| {
            cx.emit(crate::pane_group::PaneEvent::DropSurfaceMove {
                source_pane_id: remote.entity_id().as_u64(),
                surface_id: remote_surface.entity_id(),
                edge: None,
            });
        });
    });
    assert_converged(&mut rig, &home);
    rig.act(|_, _, cx| {
        let group = local.read(cx);
        assert_eq!(group.panes().len(), 2);
        assert_eq!(group.panes()[0].host_label, None);
        assert_eq!(group.panes()[1].host_label.as_deref(), Some("Studio"));
    });
    rig.act(|app, _, cx| app.toggle_floating_pane(&local, cx));
    assert_converged(&mut rig, &home);
    rig.act(|_, _, cx| {
        let group = local.read(cx);
        assert!(group.place().floating);
        assert_eq!(group.active_pane().host_label.as_deref(), Some("Studio"));
    });
    rig.act(|_, _, cx| {
        local.update(cx, |_, cx| {
            cx.emit(crate::pane_group::PaneEvent::CloseSurfaceRequested(
                remote_surface.as_terminal().unwrap().clone(),
            ));
        });
    });
    assert_converged(&mut rig, &home);
    assert_eq!(remote_count(&mut rig), 1);
    rig.act(|_, _, cx| {
        let group = local.read(cx);
        assert_eq!(group.panes().len(), 1);
        assert_eq!(group.active_pane().host_label, None);
    });
    rig.act(|_, _, cx| {
        local.update(cx, |_, cx| {
            cx.emit(crate::pane_group::PaneEvent::OpenNewTabMenu)
        });
    });
    let remote_preset = rig.act(|_, _, cx| {
        local
            .read(cx)
            .new_tab_menu_preset("Terminal on Studio")
            .unwrap()
    });
    rig.act(|_, _, cx| {
        local.update(cx, |group, cx| {
            group.close_new_tab_menu(cx);
            cx.emit(crate::pane_group::PaneEvent::NewTabPreset(remote_preset));
        });
    });
    let deadline = Instant::now() + PATIENCE;
    loop {
        let grouped = rig.act(|app, _, cx| {
            app.process_layout_client(cx);
            local.read(cx).panes().len() == 2
        });
        if grouped {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the native menu did not create its remote tab"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    rig.act(|_, _, cx| {
        assert_eq!(
            local.read(cx).active_pane().host_label.as_deref(),
            Some("Studio")
        );
    });

    rig.act(|app, _, _| app.session_exit_pending = true);
    drop(own);
    network.cut();
    near.stop();
    far.stop();
}

fn shown_tabs(app: &PaneFlowApp) -> usize {
    app.shown_workspace_idx()
        .and_then(|idx| app.workspaces.get(idx))
        .map_or(0, |ws| ws.tabs().len())
}

fn model_focus(app: &PaneFlowApp) -> Option<u64> {
    let state = app.layout.model().state();
    let ws = state.workspaces.get(state.active_workspace)?;
    Some(ws.active_tab()?.focused?.0)
}

fn model_active_tab(app: &PaneFlowApp) -> Option<usize> {
    let state = app.layout.model().state();
    Some(state.workspaces.get(state.active_workspace)?.active_tab)
}

fn ratios_of(snapshot: &Snapshot) -> Vec<f32> {
    snapshot
        .state
        .workspaces
        .get(snapshot.state.active_workspace)
        .and_then(|ws| ws.tabs.get(ws.active_tab))
        .and_then(|tab| tab.root.as_ref())
        .map(|root| match root {
            Node::Split(split) => split.children.iter().map(|child| child.ratio).collect(),
            Node::Pane(_) | Node::Group(_) => Vec::new(),
        })
        .unwrap_or_default()
}

fn model_pane(rig: &mut Rig<'_>, name: &str) -> u64 {
    let pane = rig.pane(name);
    rig.cx
        .update(|_, cx| rig.app.read(cx).layout_pane_id(&pane))
        .expect("the pane has a model id")
        .0
}

fn split(rig: &mut Rig<'_>) {
    rig.act(|app, window, cx| app.handle_split_v(&SplitVertically, window, cx));
}

fn gesture<R>(
    rig: &mut Rig<'_>,
    act: impl FnOnce(&mut PaneFlowApp, &mut gpui::Window, &mut Context<PaneFlowApp>),
    shown: impl FnOnce(&PaneFlowApp) -> R,
) -> R {
    rig.act(|app, window, cx| {
        act(app, window, cx);
        shown(app)
    })
}

#[gpui::test]
fn pin_the_first_frame_draws_the_bootstrap_view_and_pane_gestures_wait_for_the_server(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_the_first_frame_draws_the_bootstrap_view_and_pane_gestures_wait_for_the_server,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    rig.act(|app, _, cx| app.start_layout_client(false, cx));
    assert_eq!(
        rig.workspaces(),
        ["*alpha"],
        "the first frame draws the view client.bootstrap returned"
    );
    assert_converged(&mut rig, &home);
    assert_eq!(rig.shape(0, 0), "a");
    assert_eq!(rig.requests(), ["reattach a"], "the server started a");

    rig.focus("a");
    let shown_a = rig.pane("a").entity_id();
    let sent = changes_sent(&mut rig).len();
    let shown = gesture(
        &mut rig,
        |app, window, cx| app.handle_split_v(&SplitVertically, window, cx),
        shown_panes,
    );
    assert_eq!(shown, 1, "a split shows nothing before the server answers");
    assert_eq!(
        changes_since(&mut rig, sent),
        ["split"],
        "a split is one layout.apply"
    );
    assert_converged(&mut rig, &home);
    assert_eq!(changes_since(&mut rig, sent), ["split"]);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
    assert_eq!(
        rig.pane("a").entity_id(),
        shown_a,
        "the view renders into the shown pane, so its motion starts from the displayed rect"
    );
    assert_eq!(
        rig.requests(),
        ["create b"],
        "the window starts the terminal it built"
    );
    assert_eq!(server.created().len(), 1, "the server started only a");
    let b = rig.surface_id("b");
    assert!(b < PLACEHOLDER_FLOOR, "b carries the id the server gave");
    assert!(rig.model_surface_ids().contains(&b));

    rig.focus("b");
    let zoomed = gesture(
        &mut rig,
        |app, window, cx| app.handle_toggle_zoom(&ToggleZoom, window, cx),
        |app| app.workspaces[0].is_zoomed(),
    );
    assert!(!zoomed, "a zoom shows only once the server answers");
    pump(&mut rig, "the zoom", |app| app.workspaces[0].is_zoomed());
    assert_converged(&mut rig, &home);
    rig.act(|app, window, cx| app.handle_toggle_zoom(&ToggleZoom, window, cx));
    pump(&mut rig, "the unzoom", |app| !app.workspaces[0].is_zoomed());

    rig.focus("b");
    let shown = gesture(
        &mut rig,
        |app, window, cx| app.handle_close_pane(&ClosePane, window, cx),
        shown_panes,
    );
    assert_eq!(shown, 2, "a closed pane stays until the server answers");
    assert_converged(&mut rig, &home);
    assert_eq!(rig.shape(0, 0), "a");
    let status = server_layout_status(&home);
    assert_eq!(status["lease_calls"], 0, "{status}");
    assert_eq!(status["adopt_calls"], 0, "{status}");
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_restored_pane_the_server_lays_out_attaches_its_session_once(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_restored_pane_the_server_lays_out_attaches_its_session_once)
    {
        return;
    }
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let session = paneflow_config::schema::SessionId::new();
    let state: paneflow_config::schema::SessionState = serde_json::from_value(json!({
        "version": 3,
        "active_workspace": 0,
        "workspaces": [{
            "title": "alpha",
            "cwd": home.display().to_string(),
            "tabs": [{
                "title": "restored",
                "layout": {
                    "type": "pane",
                    "surfaces": [{"surface_type": "terminal", "session": session}],
                },
            }],
            "active_tab": 0,
        }],
    }))
    .expect("a restorable session");
    let (mut rig, server) = Rig::mount_restored_beside(
        cx,
        &state,
        vec![(session.clone(), "a".into())],
        crate::app::fake_host::FakeHost::default(),
        || Running::open(&home),
    );
    assert_converged(&mut rig, &home);
    assert_eq!(
        rig.requests(),
        ["reattach a"],
        "the window attaches the restored session once"
    );
    let shown = rig.terminal("a");
    let surface = rig.surface_id("a");
    let registered = rig.cx.update(|_, cx| {
        rig.app
            .read(cx)
            .layout
            .surface(paneflow_layout::SurfaceId(surface))
    });
    assert!(
        matches!(registered, Some(crate::pane::PaneSurface::Terminal(view)) if view == shown),
        "the shown terminal is the one the server's layout names"
    );
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_document_of_0_20_is_shown_in_its_pane_before_and_after_the_server_draws_it(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_document_of_0_20_is_shown_in_its_pane_before_and_after_the_server_draws_it,
    ) {
        return;
    }
    cx.executor().allow_parking();
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let markdown = home.join("notes.md");
    std::fs::write(&markdown, "# Kept document\n").expect("a file");
    let state: paneflow_config::schema::SessionState = serde_json::from_value(json!({
        "version": 3,
        "active_workspace": 0,
        "workspaces": [{
            "title": "alpha",
            "cwd": home,
            "tabs": [{"layout": {"type": "pane",
                "surfaces": [{"surface_type": "markdown", "path": markdown}]}}],
            "active_tab": 0,
        }],
    }))
    .expect("a restorable session");
    let (mut rig, server) = Rig::mount_restored_beside(
        cx,
        &state,
        Vec::new(),
        crate::app::fake_host::FakeHost::default(),
        || Running::open(&home),
    );
    pump(&mut rig, "the window settling", settled);
    let shows_the_document = |rig: &mut Rig<'_>| {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let shown = rig.act(|app, _, cx| {
                let panes = app.workspaces[0].tabs()[0].collect_panes();
                let pane = panes.first()?.read(cx);
                let crate::pane::PaneSurface::Markdown(view) = pane.panes().first()?.surface()
                else {
                    return None;
                };
                view.read(cx).rendered_text()
            });
            if shown.is_some_and(|text| text.contains("Kept document")) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the pane never shows the document"
            );
            rig.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    shows_the_document(&mut rig);
    server
        .worker
        .as_ref()
        .expect("the worker runs")
        .worker()
        .restore_sessions(
            paneflow_serve::surface_types::Restored::DrawnByTheServer,
            || (),
        );
    pump(&mut rig, "the document getting its session", |app| {
        let state = app.layout.model().state();
        settled(app) && state.surfaces().all(|surface| surface.session().is_some())
    });
    shows_the_document(&mut rig);
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_refused_resume_of_a_pane_the_server_lays_out_is_named_in_the_resume_toast(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_refused_resume_of_a_pane_the_server_lays_out_is_named_in_the_resume_toast,
    ) {
        return;
    }
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let session = paneflow_config::schema::SessionId::new();
    let state: paneflow_config::schema::SessionState = serde_json::from_value(json!({
        "version": 3,
        "active_workspace": 0,
        "workspaces": [{
            "title": "alpha",
            "cwd": home.display().to_string(),
            "tabs": [{
                "title": "restored",
                "layout": {
                    "type": "pane",
                    "surfaces": [{"surface_type": "terminal", "session": session}],
                },
            }],
            "active_tab": 0,
        }],
    }))
    .expect("a restorable session without surface ids");
    let host = crate::app::fake_host::FakeHost::default();
    host.refuse_reattach(session.clone());
    let (mut rig, server) = Rig::mount_restored_beside(
        cx,
        &state,
        vec![(session.clone(), "a".into())],
        host,
        || Running::open(&home),
    );
    assert_converged(&mut rig, &home);
    rig.cx.run_until_parked();
    assert_eq!(rig.requests(), ["reattach a"]);
    assert_eq!(
        rig.toasts(),
        ["1 of 1 panes could not be resumed"],
        "the resume toast counts the refused pane the window shows"
    );
    finish(&mut rig, server);
}

fn sessions_of(snapshot: &Snapshot) -> Vec<Option<paneflow_config::schema::SessionId>> {
    snapshot
        .state
        .workspaces
        .iter()
        .flat_map(|ws| ws.tabs.iter())
        .filter_map(|tab| tab.root.as_ref())
        .flat_map(Node::slots)
        .flat_map(|slot| slot.surfaces())
        .map(|surface| surface.definition.session.clone())
        .collect()
}

#[gpui::test]
fn pin_a_layout_saved_by_a_stopping_quit_opens_with_one_new_terminal_per_pane(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_layout_saved_by_a_stopping_quit_opens_with_one_new_terminal_per_pane,
    ) {
        return;
    }
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let folder = tempfile::tempdir().expect("a pane folder");
    let stopped = |name: &str| {
        json!({
            "type": "pane",
            "surfaces": [{
                "surface_type": "terminal",
                "cwd": folder.path(),
                "custom_name": name,
                "env": {"PINNED": name},
            }],
        })
    };
    let state: paneflow_config::schema::SessionState = serde_json::from_value(json!({
        "version": 3,
        "active_workspace": 0,
        "workspaces": [{
            "title": "alpha",
            "cwd": home.display().to_string(),
            "tabs": [
                {
                    "title": "shown",
                    "layout": {
                        "type": "split",
                        "direction": "vertical",
                        "ratios": [0.5, 0.5],
                        "children": [stopped("left"), stopped("right")],
                    },
                },
                {"title": "behind", "layout": stopped("behind")},
            ],
            "active_tab": 0,
        }],
    }))
    .expect("a layout a stopping quit saved");
    let (mut rig, server) = Rig::mount_restored_beside(
        cx,
        &state,
        Vec::new(),
        crate::app::fake_host::FakeHost::default(),
        || Running::open(&home),
    );
    assert_converged(&mut rig, &home);
    assert_eq!(
        rig.requests(),
        ["create a", "create b", "create c"],
        "each saved pane starts one new terminal"
    );
    assert_eq!(
        changes_sent(&mut rig),
        ["bind_session", "bind_session", "bind_session"],
        "the window offers one session for each saved pane"
    );
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
    assert_eq!(rig.shape(0, 1), "c");
    let expected: Vec<_> = ["a", "b", "c"]
        .map(|name| Some(rig.session_of(name)))
        .into();
    assert_eq!(
        sessions_of(&server_view(&home)),
        expected,
        "the server holds the sessions the window shows"
    );
    for (terminal, name) in [("a", "left"), ("b", "right"), ("c", "behind")] {
        let view = rig.terminal(terminal);
        rig.cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.terminal.custom_name.as_deref(), Some(name));
            assert_eq!(
                view.launch_env()
                    .and_then(|env| env.get("PINNED").cloned())
                    .as_deref(),
                Some(name)
            );
            assert!(
                view.launched_under(folder.path()),
                "the new terminal opens in the saved folder"
            );
        });
    }
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_terminal_another_client_started_first_replaces_the_one_the_window_offered(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_terminal_another_client_started_first_replaces_the_one_the_window_offered,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    attach(&mut rig);
    assert_converged(&mut rig, &home);
    assert_eq!(rig.requests(), ["reattach a"]);
    let started = rig.session_of("a");
    let rows: paneflow_api::methods::workspace::WorkspaceList =
        serde_json::from_value(call(&home, "workspace.list", json!({}))).expect("the list");
    let mut before_the_start = call(
        &home,
        "workspace.view",
        json!({"workspace_id": rows.workspaces[0].workspace_id}),
    );
    fn forget_sessions(value: &mut Value) {
        match value {
            Value::Object(object) => {
                object.remove("session");
                object.values_mut().for_each(forget_sessions);
            }
            Value::Array(items) => items.iter_mut().for_each(forget_sessions),
            _ => {}
        }
    }
    forget_sessions(&mut before_the_start);
    let surface = rig.surface_id("a");
    let pane = model_pane(&mut rig, "a");
    rig.act(|app, _, cx| {
        app.layout.drop_placeholders(&[surface, pane]);
        app.handle_layout_incoming(
            crate::app::layout_bridge::client::Incoming::Connected(Box::new(
                crate::app::layout_bridge::client::Connected {
                    server: None,
                    rows: rows.workspaces,
                    views: vec![
                        serde_json::from_value(before_the_start).expect("a view without sessions"),
                    ],
                    limits: Default::default(),
                    notices: Vec::new(),
                    write_error: None,
                },
            )),
            cx,
        );
    });
    assert_converged(&mut rig, &home);
    assert_eq!(
        rig.requests(),
        ["reattach a"],
        "the window attaches the session the server holds and starts none"
    );
    assert_eq!(sessions_of(&server_view(&home)), [Some(started)]);
    assert_eq!(rig.shape(0, 0), "a");
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_terminal_the_server_cannot_start_leaves_the_other_panes_shown(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_a_terminal_the_server_cannot_start_leaves_the_other_panes_shown,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    attach(&mut rig);
    assert_converged(&mut rig, &home);
    server.refuse_launches();
    let target = model_pane(&mut rig, "a");
    let split = json!({
        "op": "split",
        "target": target,
        "direction": "vertical",
        "edge": "after",
        "pane": {
            "id": PLACEHOLDER_FLOOR,
            "surfaces": [{"id": PLACEHOLDER_FLOOR + 1, "definition": {"surface_type": "terminal"}}],
            "active": 0,
        },
        "focus": false,
    });
    let refused = call_as_script(&home, "layout.apply", json!({"ops": [split]}));
    assert!(refused.is_err(), "the terminal did not start: {refused:?}");
    assert_eq!(sessions_of(&server_view(&home)).len(), 2);
    pump(&mut rig, "the window reading the split", |app| {
        shown_surfaces(app) == 2
    });
    assert_converged(&mut rig, &home);
    let app = rig.app.clone();
    assert_eq!(
        rig.cx.update(|_, cx| shown_panes(app.read(cx))),
        1,
        "the pane that runs stays shown"
    );
    assert_eq!(rig.shape(0, 0), "a");
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_split_at_the_pane_limit_never_shows_a_pane_and_names_the_limit(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_a_split_at_the_pane_limit_never_shows_a_pane_and_names_the_limit,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    let first = server_view(&home)
        .state
        .workspaces
        .first()
        .and_then(|ws| ws.tabs.first())
        .and_then(|tab| tab.root.as_ref())
        .and_then(Node::first_slot)
        .and_then(|slot| slot.surfaces().next())
        .map(|surface| surface.id.0)
        .expect("alpha holds a surface");
    let mut anchor = first;
    for _ in 1..paneflow_layout::MAX_PANES {
        let split = call(
            &home,
            "surface.split",
            json!({"surface_id": anchor, "direction": "vertical"}),
        );
        anchor = split["surface_id"].as_u64().expect("the new surface");
    }
    attach(&mut rig);
    assert_converged(&mut rig, &home);
    let full = rig.cx.update(|_, cx| shown_panes(rig.app.read(cx)));
    assert_eq!(full, paneflow_layout::MAX_PANES);
    rig.focus("a");
    let shown = gesture(
        &mut rig,
        |app, window, cx| app.handle_split_v(&SplitVertically, window, cx),
        shown_panes,
    );
    assert_eq!(shown, full);
    let limit = format!(
        "Maximum pane count reached ({})",
        paneflow_layout::MAX_PANES
    );
    let deadline = Instant::now() + PATIENCE;
    while !rig.toasts().contains(&limit) {
        rig.act(|app, _, cx| app.process_layout_client(cx));
        assert_eq!(
            rig.cx.update(|_, cx| shown_panes(rig.app.read(cx))),
            full,
            "the refused split never showed a pane"
        );
        assert!(Instant::now() < deadline, "no toast named the limit");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_converged(&mut rig, &home);
    assert_eq!(rig.cx.update(|_, cx| shown_panes(rig.app.read(cx))), full);
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_the_window_follows_the_limits_its_server_was_started_with(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_window_follows_the_limits_its_server_was_started_with) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let limits = paneflow_layout::Limits {
        tabs_per_workspace: 0,
        panes_per_tab: 2,
        panes_per_group: 9,
        ..Default::default()
    };
    let server = Running::open_limited(&home, &home, limits);
    call(&home, "workspace.create", json!({"name": "alpha"}));
    let workspace = server_view(&home).state.workspaces[0].id;
    for index in 0..39 {
        let tab = json!({"id": PLACEHOLDER_FLOOR, "name": format!("t{index}"), "worktree": null, "root": null});
        let op = json!({"op": "open_tab", "workspace": workspace, "tab": tab,
            "fill_empty_active": false, "focus": false});
        call_as_script(&home, "layout.apply", json!({"ops": [op]})).expect("a tab");
    }
    attach(&mut rig);
    assert_converged(&mut rig, &home);
    assert_eq!(rig.cx.update(|_, cx| shown_tabs(rig.app.read(cx))), 40);
    assert!(rig.cx.update(|_, cx| {
        let app = rig.app.read(cx);
        app.workspaces[0].can_open_tab()
    }));

    rig.focus("a");
    let split = |rig: &mut Rig<'_>| {
        rig.act(|app, window, cx| app.handle_split_v(&SplitVertically, window, cx));
    };
    split(&mut rig);
    pump(&mut rig, "the second pane", |app| shown_panes(app) == 2);
    assert_converged(&mut rig, &home);
    rig.toasts();
    split(&mut rig);
    let refused = "Maximum pane count reached (2)".to_string();
    assert_eq!(rig.toasts().last(), Some(&refused));
    assert_eq!(rig.cx.update(|_, cx| shown_panes(rig.app.read(cx))), 2);
    for surfaces in 3..=10 {
        rig.emit("a", crate::pane_group::PaneEvent::NewTab);
        pump(&mut rig, "another surface of a", |app| {
            shown_surfaces(app) == surfaces
        });
    }
    assert_converged(&mut rig, &home);
    rig.toasts();
    rig.emit("a", crate::pane_group::PaneEvent::NewTab);
    let refused = "Maximum tab count reached (9)".to_string();
    assert_eq!(rig.toasts().last(), Some(&refused));
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_navigation_waits_for_the_server_and_asks_for_no_ids(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_navigation_waits_for_the_server_and_asks_for_no_ids) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    attach(&mut rig);
    rig.focus("a");
    split(&mut rig);
    assert_converged(&mut rig, &home);

    let a = model_pane(&mut rig, "a");
    let b = model_pane(&mut rig, "b");
    assert_eq!(
        rig.cx.update(|_, cx| model_focus(rig.app.read(cx))),
        Some(b)
    );
    rig.act(|app, window, cx| app.handle_focus_left(&crate::FocusLeft, window, cx));
    let focused = gesture(
        &mut rig,
        |app, window, cx| {
            app.note_layout_focus(window, cx);
        },
        model_focus,
    );
    assert_eq!(focused, Some(b), "the model focus waits for the server");
    pump(&mut rig, "the focus reaching the view", |app| {
        model_focus(app) == Some(a)
    });
    assert_converged(&mut rig, &home);
    assert_eq!(rig.requests(), ["reattach a", "create b"]);

    let tabs = gesture(
        &mut rig,
        |app, window, cx| app.handle_new_tab(&NewTab, window, cx),
        shown_tabs,
    );
    assert_eq!(tabs, 1, "a new tab appears once the server answers");
    pump(&mut rig, "the new tab", |app| shown_tabs(app) == 2);
    assert_converged(&mut rig, &home);
    assert_eq!(rig.requests(), ["create c"]);

    let active = gesture(
        &mut rig,
        |app, window, cx| app.handle_next_tab(&NextTab, window, cx),
        model_active_tab,
    );
    assert_eq!(active, Some(1), "a tab activation waits for the server");
    pump(&mut rig, "the tab activation", |app| {
        model_active_tab(app) == Some(0)
    });
    assert_converged(&mut rig, &home);

    let folder = tempfile::tempdir().expect("a workspace folder");
    let named = folder
        .path()
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .expect("a folder name");
    let shown = gesture(
        &mut rig,
        |app, _, cx| app.open_workspace_folders(&[folder.path().to_path_buf()], cx),
        |app| app.workspaces.len(),
    );
    assert_eq!(shown, 1, "a new workspace waits for workspaces_changed");
    pump(&mut rig, "the new workspace in the sidebar", |app| {
        app.workspaces.iter().any(|ws| ws.title == named)
    });
    assert_converged(&mut rig, &home);
    assert_eq!(rig.workspaces(), ["alpha".to_string(), format!("*{named}")]);

    let status = server_layout_status(&home);
    assert_eq!(status["lease_calls"], 0, "{status}");
    assert_eq!(status["adopt_calls"], 0, "{status}");
    assert_eq!(status["attached"], json!([]), "{status}");
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_closed_tab_hides_at_once_and_comes_back_when_the_close_never_lands(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_closed_tab_hides_at_once_and_comes_back_when_the_close_never_lands,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    attach(&mut rig);
    rig.act(|app, window, cx| app.handle_new_tab(&NewTab, window, cx));
    pump(&mut rig, "the second tab", |app| shown_tabs(app) == 2);
    assert_converged(&mut rig, &home);

    let tabs = gesture(
        &mut rig,
        |app, window, cx| app.handle_close_tab(&CloseTab, window, cx),
        shown_tabs,
    );
    assert_eq!(tabs, 1, "a closed tab disappears before the server answers");
    assert_converged(&mut rig, &home);
    assert_eq!(rig.cx.update(|_, cx| shown_tabs(rig.app.read(cx))), 1);

    rig.act(|app, window, cx| app.handle_new_tab(&NewTab, window, cx));
    pump(&mut rig, "another second tab", |app| shown_tabs(app) == 2);
    assert_converged(&mut rig, &home);
    let endpoint = server.endpoint.clone();
    drop(server);
    pump(&mut rig, "the window noticing the server left", |app| {
        !app.layout.sync.is_settled()
    });
    let tabs = gesture(
        &mut rig,
        |app, window, cx| app.handle_close_tab(&CloseTab, window, cx),
        shown_tabs,
    );
    assert_eq!(tabs, 1, "the tab hides at once even with the server away");
    let server = Running::open(&home);
    assert_eq!(server.endpoint, endpoint);
    pump(&mut rig, "the tab coming back", |app| shown_tabs(app) == 2);
    assert_converged(&mut rig, &home);
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_divider_drag_sends_one_request_and_the_released_ratio_reaches_the_server(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_divider_drag_sends_one_request_and_the_released_ratio_reaches_the_server,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    attach(&mut rig);
    rig.focus("a");
    split(&mut rig);
    assert_converged(&mut rig, &home);

    let sent = changes_sent(&mut rig).len();
    let drag = rig.drag_divider(&[], 0.3, 0.7);
    rig.act(|app, _, cx| app.process_layout_client(cx));
    assert_eq!(
        changes_since(&mut rig, sent),
        NO_CHANGE,
        "the divider follows the pointer without a request"
    );
    rig.release_divider(drag);
    assert_eq!(
        changes_since(&mut rig, sent),
        ["set_ratios"],
        "the release sends one request"
    );
    assert_converged(&mut rig, &home);
    assert_eq!(changes_since(&mut rig, sent), ["set_ratios"]);
    let ratios = ratios_of(&server_view(&home));
    assert_eq!(ratios.len(), 2);
    assert!(
        (ratios[0] - 0.3).abs() < 1e-3 && (ratios[1] - 0.7).abs() < 1e-3,
        "the server holds the released ratio: {ratios:?}"
    );
    assert_eq!(rig.shape(0, 0), "V(0.300 a, 0.700 b)");
    finish(&mut rig, server);
}

fn shown_surfaces(app: &PaneFlowApp) -> usize {
    let state = app.layout.model().state();
    state
        .workspaces
        .iter()
        .flat_map(|ws| ws.tabs.iter())
        .filter_map(|tab| tab.root.as_ref())
        .flat_map(Node::slots)
        .map(|slot| slot.panes.len())
        .sum()
}

#[gpui::test]
fn pin_a_surface_drop_sends_one_request_and_a_refused_one_keeps_the_server_view(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_surface_drop_sends_one_request_and_a_refused_one_keeps_the_server_view,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    attach(&mut rig);
    rig.focus("a");
    split(&mut rig);
    assert_converged(&mut rig, &home);
    rig.emit("b", crate::pane_group::PaneEvent::NewTab);
    pump(&mut rig, "the new surface of b", |app| {
        shown_surfaces(app) == 3
    });
    assert_converged(&mut rig, &home);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b+c*)");

    let sent = changes_sent(&mut rig).len();
    let source = rig.pane_id("b");
    let surface = rig.drag_surface_id("c");
    rig.emit(
        "a",
        crate::pane_group::PaneEvent::DropSurfaceMove {
            source_pane_id: source,
            surface_id: surface,
            edge: None,
        },
    );
    assert_eq!(
        changes_since(&mut rig, sent),
        ["move_surface"],
        "a drop is one request"
    );
    assert_converged(&mut rig, &home);
    assert_eq!(changes_since(&mut rig, sent), ["move_surface"]);
    assert_eq!(rig.shape(0, 0), "V(0.500 a+c*, 0.500 b)");

    while rig.cx.update(|_, cx| shown_surfaces(rig.app.read(cx)))
        < 1 + paneflow_layout::MAX_GROUP_PANES + 1
    {
        let before = rig.cx.update(|_, cx| shown_surfaces(rig.app.read(cx)));
        rig.emit("b", crate::pane_group::PaneEvent::NewTab);
        pump(&mut rig, "another surface of b", |app| {
            shown_surfaces(app) == before + 1
        });
    }
    assert_converged(&mut rig, &home);
    rig.toasts();
    let full = rig.shape(0, 0);
    let source = rig.pane_id("a");
    let surface = rig.drag_surface_id("a");
    rig.emit(
        "b",
        crate::pane_group::PaneEvent::DropSurfaceMove {
            source_pane_id: source,
            surface_id: surface,
            edge: None,
        },
    );
    let refused = "This pane holds the most tabs it can".to_string();
    let deadline = Instant::now() + PATIENCE;
    while !rig.toasts().contains(&refused) {
        rig.act(|app, _, cx| app.process_layout_client(cx));
        assert!(
            Instant::now() < deadline,
            "the refused drop showed no toast"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_converged(&mut rig, &home);
    assert_eq!(
        rig.shape(0, 0),
        full,
        "a refused drop leaves the server's view"
    );
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_terminal_another_client_detaches_leaves_the_window_and_comes_back_with_its_session(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_terminal_another_client_detaches_leaves_the_window_and_comes_back_with_its_session,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    attach(&mut rig);
    rig.focus("a");
    split(&mut rig);
    assert_converged(&mut rig, &home);
    let a = rig.surface_id("a");
    let b = rig.surface_id("b");
    let shown = sessions_of(&window_snapshot(&mut rig));
    rig.requests();

    call(&home, "surface.detach", json!({"surface_id": b}));
    pump(&mut rig, "b leaving the window", |app| {
        settled(app) && shown_panes(app) == 1
    });
    rig.act(|app, _, cx| app.save_session(cx));
    pump(&mut rig, "the window settling", settled);
    let asked = rig.requests();
    assert!(
        !asked.iter().any(|request| request.starts_with("stop")),
        "{asked:?}"
    );
    let held = &server_view(&home).state.workspaces[0].detached;
    assert_eq!(held.len(), 1, "{held:?}");
    assert_eq!(held[0].id.0, b);
    assert_eq!(held[0].session(), shown[1].as_ref());

    call(
        &home,
        "surface.place",
        json!({"surface_id": b, "beside": a, "direction": "vertical"}),
    );
    pump(&mut rig, "b coming back to the window", |app| {
        settled(app) && shown_panes(app) == 2
    });
    assert_converged(&mut rig, &home);
    assert_eq!(sessions_of(&window_snapshot(&mut rig)), shown);
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_workspace_the_server_no_longer_holds_leaves_the_window(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_workspace_the_server_no_longer_holds_leaves_the_window) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    call(&home, "workspace.create", json!({"name": "beta"}));
    attach(&mut rig);
    assert_converged(&mut rig, &home);
    assert_eq!(rig.workspaces().len(), 2);
    let beta = rig.cx.update(|_, cx| {
        rig.app
            .read(cx)
            .workspaces
            .iter()
            .position(|ws| ws.title == "beta")
            .expect("beta")
    });
    rig.act(|app, _, cx| {
        call(&home, "workspace.close", json!({"index": beta}));
        app.select_workspace_through_model(beta, cx);
    });
    pump(&mut rig, "beta leaving the window", |app| {
        app.workspaces.iter().all(|ws| ws.title != "beta")
    });
    assert_converged(&mut rig, &home);
    assert_eq!(rig.workspaces(), ["*alpha"]);
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_focus_another_client_sends_moves_the_keyboard_focus_of_the_window(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_focus_another_client_sends_moves_the_keyboard_focus_of_the_window,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    attach(&mut rig);
    rig.focus("a");
    split(&mut rig);
    assert_converged(&mut rig, &home);
    rig.focus("b");
    assert_eq!(rig.focused().as_deref(), Some("b"));
    let a = rig.surface_id("a");

    let focused = call(&home, "surface.focus", json!({"surface_id": a}));
    assert_eq!(focused["focused"], true, "{focused}");
    let deadline = Instant::now() + PATIENCE;
    while rig.focused().as_deref() != Some("a") {
        rig.act(|app, _, cx| app.process_layout_client(cx));
        assert!(
            Instant::now() < deadline,
            "the window never moved the keyboard focus to a"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_converged(&mut rig, &home);
    finish(&mut rig, server);
}

fn focus_lands(rig: &mut Rig<'_>, home: &Path, name: &str, what: &str) {
    let deadline = Instant::now() + PATIENCE;
    while rig.focused().as_deref() != Some(name) {
        rig.act(|app, _, cx| app.process_layout_client(cx));
        assert!(
            Instant::now() < deadline,
            "{what}: the keyboard is in {:?}, not in {name}",
            rig.focused()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    rig.act(|app, window, cx| app.note_layout_focus(window, cx));
    assert_converged(rig, home);
    let pane = model_pane(rig, name);
    let state = server_view(home).state;
    let shown = &state.workspaces[state.active_workspace];
    let seen = shown.tabs[shown.active_tab].slot_with_the_focus();
    assert_eq!(seen.map(|slot| slot.0), Some(pane), "{what} on the server");
}

#[gpui::test]
fn pin_the_window_moves_to_the_next_pane_and_goes_back_past_a_closed_one(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_the_window_moves_to_the_next_pane_and_goes_back_past_a_closed_one,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    attach(&mut rig);
    rig.focus("a");
    split(&mut rig);
    assert_converged(&mut rig, &home);
    rig.focus("b");
    split(&mut rig);
    assert_converged(&mut rig, &home);
    rig.focus("a");
    focus_lands(&mut rig, &home, "a", "the first pane");

    rig.act(|app, window, cx| app.handle_focus_next_pane(&crate::FocusNextPane, window, cx));
    focus_lands(&mut rig, &home, "b", "the next pane");
    rig.act(|app, window, cx| app.handle_focus_right(&crate::FocusRight, window, cx));
    focus_lands(&mut rig, &home, "c", "the pane on the right");
    rig.act(|app, window, cx| app.handle_focus_next_pane(&crate::FocusNextPane, window, cx));
    focus_lands(&mut rig, &home, "c", "no pane after the last one");
    let told = rig.act(|app, _, _| app.toast_messages());
    assert_eq!(told, ["No pane after this one"]);

    rig.act(|app, window, cx| app.handle_focus_back(&crate::FocusBack, window, cx));
    focus_lands(&mut rig, &home, "b", "the pane left last");
    rig.act(|app, window, cx| app.handle_focus_back(&crate::FocusBack, window, cx));
    focus_lands(&mut rig, &home, "a", "the pane left before");

    rig.focus("b");
    focus_lands(&mut rig, &home, "b", "the pane to close");
    rig.focus("c");
    focus_lands(&mut rig, &home, "c", "the pane left open");
    let closed = rig.surface_id("b");
    call(&home, "surface.close", json!({"surface_id": closed}));
    pump(&mut rig, "the close", |app| shown_panes(app) == 2);
    rig.act(|app, window, cx| app.handle_focus_back(&crate::FocusBack, window, cx));
    focus_lands(
        &mut rig,
        &home,
        "a",
        "the pane visited before the closed one",
    );

    rig.act(|app, window, cx| app.handle_toggle_zoom(&crate::ToggleZoom, window, cx));
    assert_converged(&mut rig, &home);
    rig.act(|app, window, cx| app.handle_focus_right(&crate::FocusRight, window, cx));
    focus_lands(&mut rig, &home, "c", "a pane the zoom hid");
    finish(&mut rig, server);
}

fn lands_without_passing_by(rig: &mut Rig<'_>, home: &Path, name: &str, neighbor: &str) {
    let deadline = Instant::now() + PATIENCE;
    while rig.focused().as_deref() != Some(name) {
        assert_ne!(
            rig.focused().as_deref(),
            Some(neighbor),
            "a key typed now would go to {neighbor}"
        );
        assert!(Instant::now() < deadline, "the focus never reached {name}");
        rig.act(|app, _, cx| app.process_layout_client(cx));
    }
    focus_lands(rig, home, name, "after the close");
}

#[gpui::test]
fn pin_closing_goes_back_to_the_last_pane_or_tab_visited_and_types_nowhere_else(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_closing_goes_back_to_the_last_pane_or_tab_visited_and_types_nowhere_else,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    attach(&mut rig);
    for (beside, opened) in [("a", "b"), ("b", "c")] {
        rig.focus(beside);
        split(&mut rig);
        focus_lands(&mut rig, &home, opened, "a new pane");
    }
    for name in ["a", "c"] {
        rig.focus(name);
        focus_lands(&mut rig, &home, name, "a visit");
    }
    rig.act(|app, window, cx| app.handle_close_pane(&ClosePane, window, cx));
    lands_without_passing_by(&mut rig, &home, "a", "b");

    for opened in ["d", "e"] {
        rig.act(|app, window, cx| app.handle_new_tab(&NewTab, window, cx));
        focus_lands(&mut rig, &home, opened, "a new tab");
    }
    for tab in [0, 2] {
        rig.act(|app, window, cx| app.focus_workspace_tab(0, tab, window, cx));
        focus_lands(&mut rig, &home, ["a", "", "e"][tab], "a tab");
    }
    rig.act(|app, window, cx| app.handle_close_tab(&CloseTab, window, cx));
    lands_without_passing_by(&mut rig, &home, "a", "d");
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_workspace_opened_with_no_window_is_drawn_with_the_server_sessions(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_workspace_opened_with_no_window_is_drawn_with_the_server_sessions,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = Running::open(&home);
    let cwd = tempfile::tempdir().expect("a pane directory");
    let opened = call(
        &home,
        "workspace.up",
        json!({"name": "headless", "panes": [{"cwd": cwd.path()}, {"cwd": cwd.path()}]}),
    );
    assert_eq!(opened["panes"], 2, "{opened}");
    let mut created: Vec<_> = server
        .created()
        .into_iter()
        .filter_map(|request| request.session)
        .collect();
    assert_eq!(created.len(), 2, "the server started both terminals");
    attach(&mut rig);
    assert_converged(&mut rig, &home);
    assert_eq!(rig.workspaces(), ["*headless"]);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
    let mut drawn = vec![rig.session_of("a"), rig.session_of("b")];
    drawn.sort();
    created.sort();
    assert_eq!(drawn, created, "the window attached the server's sessions");
    assert_eq!(rig.requests(), ["reattach a", "reattach b"]);
    assert_eq!(server.created().len(), 2, "nobody created another session");
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_an_op_from_another_client_is_drawn_by_the_window(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_an_op_from_another_client_is_drawn_by_the_window) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    attach(&mut rig);
    let workspace = window_snapshot(&mut rig).state.workspaces[0].id;
    let op = serde_json::to_value(Op::RenameWorkspace {
        workspace,
        title: "renamed elsewhere".to_string(),
    })
    .expect("the op encodes");
    let applied = call(&home, "layout.apply", json!({"ops": [op]}));
    assert!(applied["revision"].as_u64().is_some(), "{applied}");
    pump(&mut rig, "the window drawing the foreign op", |app| {
        app.workspaces
            .first()
            .is_some_and(|ws| ws.title == "renamed elsewhere")
    });
    assert_converged(&mut rig, &home);
    assert_eq!(rig.workspaces(), ["*renamed elsewhere"]);
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_the_window_types_no_command_another_client_gives_to_layout_apply(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_the_window_types_no_command_another_client_gives_to_layout_apply,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    attach(&mut rig);
    let target = model_pane(&mut rig, "a");
    call(
        &home,
        "layout.apply",
        json!({"ops": [{"op": "split", "target": target, "direction": "vertical",
            "edge": "after", "focus": false, "pane": {"id": PLACEHOLDER_FLOOR, "active": 0,
                "surfaces": [{"id": PLACEHOLDER_FLOOR + 1, "definition": {
                    "surface_type": "terminal", "command": "make test", "prompt": "fix it"}}]}}]}),
    );
    pump(&mut rig, "the window drawing the split", |app| {
        shown_panes(app) == 2 && settled(app)
    });
    assert_converged(&mut rig, &home);
    assert_eq!(
        server.created().len(),
        2,
        "the server alone starts the terminal"
    );
    let app = rig.app.clone();
    let typed: Vec<String> = rig.cx.update(|_, cx| {
        crate::workspace::panes_across(&app.read(cx).workspaces)
            .iter()
            .flat_map(|pane| pane.read(cx).terminals().cloned().collect::<Vec<_>>())
            .map(|terminal| terminal.read(cx).terminal.queued_input_text())
            .collect()
    });
    assert_eq!(
        typed,
        ["", ""],
        "the server types the command, not the window"
    );
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_every_pane_of_a_workspace_another_client_opens_shares_its_durable_id(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_every_pane_of_a_workspace_another_client_opens_shares_its_durable_id,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    attach(&mut rig);
    call(&home, "workspace.create", json!({"name": "remote"}));
    pump(&mut rig, "the window drawing the remote workspace", |app| {
        app.workspaces.iter().any(|ws| ws.title == "remote")
    });
    let app = rig.app.clone();
    let terminals: Vec<usize> = rig.cx.update(|_, cx| {
        let app = app.read(cx);
        let remote = app
            .workspaces
            .iter()
            .find(|ws| ws.title == "remote")
            .expect("the remote workspace");
        crate::workspace::panes_across(std::slice::from_ref(remote))
            .iter()
            .map(|pane| pane.read(cx).terminals().count())
            .collect()
    });
    assert_eq!(terminals, [1], "the remote pane shows its terminal");
    assert_converged(&mut rig, &home);
    let remote = |snapshot: &Snapshot| {
        snapshot
            .state
            .workspaces
            .iter()
            .find(|ws| ws.title == "remote")
            .cloned()
            .expect("the remote workspace")
    };
    let anchor = remote(&server_view(&home))
        .tabs
        .first()
        .and_then(|tab| tab.root.as_ref())
        .and_then(Node::first_slot)
        .and_then(|slot| slot.surfaces().next())
        .map(|surface| surface.id.0)
        .expect("the remote workspace holds a surface");
    let split = call(
        &home,
        "surface.split",
        json!({"surface_id": anchor, "direction": "vertical"}),
    );
    assert_eq!(split["split"], true, "{split}");
    pump(&mut rig, "the window drawing the split", |app| {
        app.workspaces
            .iter()
            .find(|ws| ws.title == "remote")
            .is_some_and(|ws| crate::workspace::panes_across(std::slice::from_ref(ws)).len() == 2)
    });
    assert_converged(&mut rig, &home);
    let window_durable = rig.cx.update(|_, cx| {
        rig.app
            .read(cx)
            .workspaces
            .iter()
            .find(|ws| ws.title == "remote")
            .map(|ws| ws.durable_id.clone())
            .expect("the remote workspace")
    });
    let registered: Vec<_> = server
        .created()
        .into_iter()
        .skip(1)
        .map(|request| request.workspace)
        .collect();
    assert_eq!(
        registered,
        vec![Some(window_durable.clone()), Some(window_durable.clone())],
        "the server registers both panes under the workspace the window shows"
    );
    assert_eq!(
        remote(&server_view(&home)).extras.durable_id,
        Some(window_durable)
    );
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_workspace_another_client_opens_in_a_repository_gets_its_git_location(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_workspace_another_client_opens_in_a_repository_gets_its_git_location,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let repo = tempfile::tempdir().expect("a repository root");
    crate::git_fixture::committed_repo(repo.path(), &[("README.md", "one\n")]);
    let expected = repo.path().canonicalize().expect("a canonical repository");
    let server = open_alpha(&home);
    attach(&mut rig);
    call(
        &home,
        "workspace.create",
        json!({"name": "remote", "cwd": repo.path().display().to_string()}),
    );
    pump(
        &mut rig,
        "the window probing the remote repository",
        |app| {
            app.workspaces
                .iter()
                .find(|ws| ws.title == "remote")
                .is_some_and(|ws| ws.repo_root.is_some() && ws.is_git_repo)
        },
    );
    let app = rig.app.clone();
    let (root, branch) = rig.cx.update(|_, cx| {
        let remote = app
            .read(cx)
            .workspaces
            .iter()
            .find(|ws| ws.title == "remote")
            .expect("the remote workspace");
        (remote.repo_root.clone(), remote.git_branch.clone())
    });
    assert_eq!(
        root.and_then(|root| root.canonicalize().ok()),
        Some(expected),
        "the window knows the repository of the workspace"
    );
    assert!(
        !branch.is_empty(),
        "the window knows the checked out branch"
    );
    assert_converged(&mut rig, &home);
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_worktree_the_server_creates_is_listed_by_the_window_and_removed_when_it_closes(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_worktree_the_server_creates_is_listed_by_the_window_and_removed_when_it_closes,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let repo_dir = tempfile::tempdir().expect("a repository directory");
    let repo = repo_dir.path().join("repo");
    paneflow_git::fixture::committed_repo(&repo, &[("README.md", "init\n")]);
    let server = open_alpha(&home);
    attach(&mut rig);
    call(
        &home,
        "workspace.up",
        json!({"name": "remote", "panes": [{"cwd": repo, "worktree": {"branch": "feat/remote"}}]}),
    );
    pump(&mut rig, "the window drawing the remote workspace", |app| {
        app.workspaces.iter().any(|ws| ws.title == "remote")
    });
    let listed: Vec<(String, PathBuf)> = rig.cx.update(|_, cx| {
        let app = rig.app.read(cx);
        app.managed_worktrees_snapshot()
            .into_iter()
            .filter_map(|(ws_id, wt)| {
                let ws = app.workspaces.iter().find(|ws| Some(ws.id) == ws_id)?;
                Some((ws.title.clone(), wt.path))
            })
            .collect()
    });
    let [(owner, path)] = listed.as_slice() else {
        panic!("the window lists the server's worktree once: {listed:?}");
    };
    assert_eq!(owner, "remote");
    assert!(path.join("README.md").is_file());
    let path = path.clone();
    assert_converged(&mut rig, &home);
    rig.act(|app, window, cx| {
        let idx = app
            .workspaces
            .iter()
            .position(|ws| ws.title == "remote")
            .expect("the remote workspace");
        app.remove_workspace(idx, 0, Some(window), cx);
    });
    let deadline = Instant::now() + PATIENCE;
    while path.exists() {
        assert!(
            Instant::now() < deadline,
            "closing the workspace never removed its worktree: {:?}",
            rig.toasts()
        );
        rig.act(|app, _, cx| app.process_layout_client(cx));
        std::thread::sleep(Duration::from_millis(5));
    }
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_workspace_closed_again_after_an_undo_keeps_its_worktree(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_workspace_closed_again_after_an_undo_keeps_its_worktree) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let repo_dir = tempfile::tempdir().expect("a repository directory");
    let repo = repo_dir.path().join("repo");
    paneflow_git::fixture::committed_repo(&repo, &[("README.md", "init\n")]);
    let server = open_alpha(&home);
    attach(&mut rig);
    call(
        &home,
        "workspace.up",
        json!({"name": "remote", "panes": [{"cwd": repo, "worktree": {"branch": "feat/remote"}}]}),
    );
    let is_open = |app: &PaneFlowApp| app.workspaces.iter().any(|ws| ws.title == "remote");
    pump(&mut rig, "the window drawing the remote workspace", is_open);
    let shown = server_view(&home).state;
    let remote = shown
        .workspaces
        .iter()
        .find(|ws| ws.title == "remote")
        .expect("the remote workspace");
    let path = PathBuf::from(&remote.extras.managed_worktrees[0].path);
    let surface = remote.surfaces().next().expect("a surface").id.0;
    let (shell, args) = if cfg!(windows) {
        ("cmd.exe", vec!["/k".to_string()])
    } else {
        ("/bin/sh", vec!["-c".to_string(), "sleep 600".to_string()])
    };
    let host = Arc::clone(server.host.as_ref().expect("the host part"));
    let running = host
        .create(paneflow_host::CreateSession {
            shell: Some(shell.to_string()),
            args,
            cwd: Some(home.display().to_string()),
            ..paneflow_host::CreateSession::default()
        })
        .expect("a running program")
        .manifest
        .session;
    call(
        &home,
        "layout.apply",
        json!({"ops": [
            {"op": "unbind_session", "surface": surface},
            {"op": "bind_session", "surface": surface, "session": running},
        ]}),
    );
    assert_converged(&mut rig, &home);
    let close = |rig: &mut Rig<'_>| {
        rig.act(|app, window, cx| {
            let idx = app.workspaces.iter().position(|ws| ws.title == "remote");
            let target = crate::app::close_policy::CloseTarget::Workspace(idx.expect("remote"));
            app.request_close(target, Some(window), cx);
        });
        pump(rig, "the workspace closing", |app| {
            settled(app) && !is_open(app)
        });
    };
    let undo = |rig: &mut Rig<'_>| {
        rig.act(|app, window, cx| app.handle_undo_close_pane(&crate::UndoClosePane, window, cx));
        pump(rig, "the workspace coming back", |app| {
            settled(app) && is_open(app)
        });
    };

    close(&mut rig);
    undo(&mut rig);
    rig.cx.executor().advance_clock(Duration::from_secs(40));
    close(&mut rig);
    rig.cx.executor().advance_clock(Duration::from_secs(21));
    let until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < until {
        rig.act(|app, _, cx| app.process_layout_client(cx));
        assert!(
            path.join("README.md").is_file(),
            "the first close removed the folder"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    undo(&mut rig);
    assert!(path.join("README.md").is_file());
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_command_that_opens_a_worktree_waits_for_a_slow_checkout(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_command_that_opens_a_worktree_waits_for_a_slow_checkout) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let repo_dir = tempfile::tempdir().expect("a repository directory");
    let repo = repo_dir.path().join("repo");
    paneflow_git::fixture::committed_repo(&repo, &[("README.md", "init\n")]);
    let hook = repo.join(".git/hooks/post-checkout");
    std::fs::create_dir_all(hook.parent().expect("the hooks folder")).expect("the hooks folder");
    std::fs::write(&hook, "#!/bin/sh\nsleep 32\n").expect("the checkout hook");
    #[cfg(unix)]
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("a hook that runs");
    let server = open_alpha(&home);

    let opened = paneflow_cli::call_server(
        "workspace.up",
        json!({"name": "slow", "panes": [{"cwd": repo, "worktree": {"branch": "feat/slow"}}]}),
    )
    .expect("the command waits for the checkout");

    assert_eq!(
        opened["surface_ids"].as_array().map(Vec::len),
        Some(1),
        "{opened}"
    );
    finish(&mut rig, server);
}

fn shown_name(rig: &mut Rig<'_>, surface: u64) -> Option<String> {
    let app = rig.app.clone();
    rig.cx.update(|_, cx| {
        crate::workspace::panes_across(&app.read(cx).workspaces)
            .iter()
            .flat_map(|pane| pane.read(cx).terminals().cloned().collect::<Vec<_>>())
            .find(|terminal| terminal.read(cx).surface_id() == surface)
            .and_then(|terminal| terminal.read(cx).terminal.custom_name.clone())
    })
}

#[gpui::test]
fn pin_a_surface_another_client_renames_shows_its_name_and_keeps_it_through_a_gesture(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_surface_another_client_renames_shows_its_name_and_keeps_it_through_a_gesture,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    attach(&mut rig);
    let surface = rig.model_surface_ids()[0];
    let renamed = call(
        &home,
        "surface.rename",
        json!({"surface_id": surface, "name": "tests"}),
    );
    assert_eq!(renamed["renamed"], true, "{renamed}");
    pump(&mut rig, "the window drawing the foreign rename", |app| {
        app.layout
            .model()
            .state()
            .surface(paneflow_layout::SurfaceId(surface))
            .is_some_and(|known| known.definition.custom_name.as_deref() == Some("tests"))
    });
    assert_eq!(shown_name(&mut rig, surface).as_deref(), Some("tests"));
    rig.focus("a");
    split(&mut rig);
    assert_converged(&mut rig, &home);
    assert_eq!(shown_name(&mut rig, surface).as_deref(), Some("tests"));
    assert_eq!(
        server_view(&home)
            .state
            .surface(paneflow_layout::SurfaceId(surface))
            .and_then(|known| known.definition.custom_name.clone())
            .as_deref(),
        Some("tests"),
        "a gesture in the window keeps the name another client gave"
    );
    finish(&mut rig, server);
}

struct Counter;

impl paneflow_serve::surface_types::SurfaceDriver for Counter {
    fn describe(&self) -> paneflow_api::methods::surface_type::SurfaceType {
        serde_json::from_value(json!({
            "name": "counter", "title": "Counter", "description": "", "process": false,
            "sandbox": false, "features": [], "api": {"methods": {}, "events": {}},
            "variants": [{"name": "plain", "variant": "counter.plain", "title": "Plain",
                "description": "", "options_schema": null, "ui": ["abacus"], "drag": [],
                "drop": [], "open": []}],
        }))
        .expect("a described type")
    }

    fn start(
        &self,
        _: paneflow_serve::surface_types::Starting,
    ) -> Result<
        Arc<dyn paneflow_serve::surface_types::RunningSurface>,
        paneflow_serve::registry::ServeError,
    > {
        struct Counting;
        impl paneflow_serve::surface_types::RunningSurface for Counting {}
        Ok(Arc::new(Counting))
    }
}

fn told_unavailable(app: &PaneFlowApp, cx: &gpui::App) -> Vec<(u64, Value)> {
    crate::workspace::panes_across(&app.workspaces)
        .iter()
        .flat_map(|pane| {
            let pane = pane.read(cx);
            pane.panes()
                .iter()
                .filter_map(|pane| {
                    let availability = pane.availability()?.to_value();
                    Some((pane.surface().entity_id(), availability))
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

#[gpui::test]
fn pin_a_remote_terminal_asks_to_reconnect_only_when_ssh_needs_an_answer(cx: &mut TestAppContext) {
    use paneflow_api::methods::availability::{Availability, REMOTE_CONNECTION_NEEDS_ANSWER};

    if super::ran_in_its_own_home(
        pin_a_remote_terminal_asks_to_reconnect_only_when_ssh_needs_an_answer,
    ) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let server = open_alpha(&home);
    let worker = server.worker.as_ref().expect("the worker runs").worker();
    let lane = worker.core.host().worker_lane().expect("the worker lane");
    let snapshot = server_view(&home);
    let session = snapshot.state.workspaces[0]
        .panes()
        .next()
        .expect("a terminal pane")
        .surface
        .definition
        .session
        .as_ref()
        .expect("the terminal session");
    attach(&mut rig);

    for (reason, reconnect) in [
        (Some("remote_connection_lost"), false),
        (Some(REMOTE_CONNECTION_NEEDS_ANSWER), true),
        (None, false),
    ] {
        lane.remote_availability(
            session,
            reason.map(|reason| Availability::unavailable(reason, "The connection was lost.")),
        );
        let deadline = Instant::now() + PATIENCE;
        loop {
            rig.act(|app, _, cx| app.process_layout_client(cx));
            rig.cx.update(|window, _| window.refresh());
            rig.cx.run_until_parked();
            let shows_outage = rig.cx.debug_bounds("unavailable-surface").is_some();
            let shows_reconnect = rig.cx.debug_bounds("remote-terminal-reconnect").is_some();
            if shows_outage == reason.is_some() && shows_reconnect == reconnect {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{reason:?}: outage={shows_outage}, reconnect={shows_reconnect}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_surface_whose_type_leaves_keeps_its_pane_and_says_when_it_is_tried_again(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_surface_whose_type_leaves_keeps_its_pane_and_says_when_it_is_tried_again,
    ) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let server = open_alpha(&home);
    let worker = Arc::clone(server.worker.as_ref().expect("the worker runs").worker());
    let offer = || {
        worker
            .register_surface_type(Arc::new(Counter))
            .expect("the type is offered");
    };
    offer();
    let markdown = home.join("notes.md");
    std::fs::write(&markdown, "# Notes").expect("a file");
    let beside = server_view(&home).state.workspaces[0]
        .panes()
        .next()
        .expect("a pane")
        .surface
        .id
        .0;
    let create = |params: Value| {
        call(&home, "surface.create", params)["surface_id"]
            .as_u64()
            .expect("a surface")
    };
    let counter = create(json!({"variant": "counter", "surface_id": beside,
        "direction": "vertical"}));
    let document = create(json!({"variant": "document.markdown", "surface_id": beside,
        "direction": "vertical", "options": {"path": markdown}}));
    attach(&mut rig);
    assert_eq!(rig.act(|app, _, _| shown_panes(app)), 3);
    let app = rig.app.clone();
    let terminal = rig.cx.update(|_, cx| {
        app.read(cx)
            .layout
            .surface(paneflow_layout::SurfaceId(beside))
            .expect("the window holds the terminal")
    });
    let away = paneflow_api::methods::availability::Availability::unavailable("crashed", "");
    assert!(
        !crate::surface_ui::hides_the_view(&terminal, &away),
        "a surface drawn as a terminal says why itself and takes the key that tries again"
    );

    for (surface, type_name) in [(counter, "counter"), (document, "document")] {
        let view = {
            let app = rig.app.clone();
            rig.cx.update(|_, cx| {
                app.read(cx)
                    .layout
                    .surface(paneflow_layout::SurfaceId(surface))
                    .expect("the window holds the surface")
                    .entity_id()
            })
        };
        let told = |rig: &mut Rig<'_>, wanted: &[(u64, Value)]| {
            let deadline = Instant::now() + PATIENCE;
            loop {
                rig.act(|app, _, cx| app.process_layout_client(cx));
                let app = rig.app.clone();
                let told = rig.cx.update(|_, cx| told_unavailable(app.read(cx), cx));
                if told == wanted {
                    return;
                }
                assert!(Instant::now() < deadline, "{told:?} is not {wanted:?}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        told(&mut rig, &[]);
        worker
            .withdraw_surface_type(
                type_name,
                paneflow_serve::surface_types::Outage {
                    reason: "crashed".into(),
                    message: "It stopped.".into(),
                    retry_at: Some(std::time::UNIX_EPOCH + Duration::from_secs(4_102_444_800)),
                },
            )
            .expect("the type leaves");
        let described = call(&home, "surface.describe", json!({"surface_id": surface}));
        let availability = described["surface"]["availability"].clone();
        assert_eq!(availability["retry_at"], "2100-01-01T00:00:00Z");
        told(&mut rig, &[(view, availability)]);
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        let drawn = rig
            .cx
            .debug_bounds("unavailable-surface")
            .expect("the pane draws the reason in its place");
        assert!(drawn.size.width > gpui::px(0.) && drawn.size.height > gpui::px(0.));

        if surface == counter {
            offer();
        } else {
            worker
                .remove_surface_type(type_name)
                .expect("the type is gone");
            let gone = call(&home, "surface.describe", json!({"surface_id": surface}));
            told(&mut rig, &[(view, gone["surface"]["availability"].clone())]);
            continue;
        }
        told(&mut rig, &[]);
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        assert!(rig.cx.debug_bounds("unavailable-surface").is_none());
        assert_eq!(rig.act(|app, _, _| shown_panes(app)), 3);
    }
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_restarted_server_is_drawn_again_and_every_surface_state_is_read_once(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_restarted_server_is_drawn_again_and_every_surface_state_is_read_once,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    attach(&mut rig);
    rig.focus("a");
    split(&mut rig);
    assert_converged(&mut rig, &home);
    let reads = rig
        .cx
        .update(|_, cx| rig.app.read(cx).host_agents.state_reads);
    drop(server);
    pump(&mut rig, "the window noticing the server left", |app| {
        !app.layout.sync.is_settled()
    });
    let server = Running::open(&home);
    assert_converged(&mut rig, &home);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
    assert_eq!(
        rig.cx
            .update(|_, cx| rig.app.read(cx).host_agents.state_reads),
        reads + 1,
        "a resumed window reads every surface's state once"
    );
    finish(&mut rig, server);
}

fn saved_panes(home: &Path) -> usize {
    paneflow_serve::state_store::open(home)
        .expect("the layout a stopped server saved")
        .model
        .state()
        .workspaces
        .iter()
        .map(|workspace| workspace.panes().count())
        .sum()
}

#[gpui::test]
fn pin_the_settings_saved_with_a_layout_come_back_with_it(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_settings_saved_with_a_layout_come_back_with_it) {
        return;
    }
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let folder = tempfile::tempdir().expect("a project");
    let session = paneflow_config::schema::SessionId::new();
    let gone = paneflow_config::schema::SpaceId::new();
    let state: paneflow_config::schema::SessionState = serde_json::from_value(json!({
        "version": 3,
        "active_workspace": 0,
        "active_space": gone,
        "workspaces": [{
            "title": "alpha",
            "cwd": folder.path(),
            "space": gone,
            "sidebar_collapsed": true,
            "muted": true,
            "expanded_paths": ["src", "../outside"],
            "custom_buttons": [
                {"id": "b", "name": "Serve", "icon": "icons/rocket.svg", "command": "serve"}
            ],
            "tabs": [{
                "name": "api",
                "muted": true,
                "dock": {"open": true, "tree": true, "tabs": [], "active": 0},
                "layout": {
                    "type": "pane",
                    "surfaces": [{"surface_type": "terminal", "session": session}],
                },
            }],
            "active_tab": 0,
        }],
    }))
    .expect("a restorable session");
    let (mut rig, server) = Rig::mount_restored_beside(
        cx,
        &state,
        vec![(session, "a".into())],
        crate::app::fake_host::FakeHost::default(),
        || Running::open(&home),
    );
    pump(&mut rig, "the settings reaching the server", |app| {
        settled(app)
    });
    assert_eq!(rig.shape(0, 0), "a");
    rig.act(|app, _, _| {
        assert_eq!(app.active_space, None, "an undeclared space is left");
        let ws = &app.workspaces[0];
        assert_eq!(ws.space, None);
        assert!(!ws.sidebar_expanded && ws.muted);
        assert_eq!(ws.custom_buttons, state.workspaces[0].custom_buttons);
        assert_eq!(ws.files_expanded, [folder.path().join("src")]);
        let tab = &ws.tabs()[0];
        assert_eq!(tab.name(), Some("api"));
        assert!(tab.muted && tab.files_sidebar_open);
    });
    rig.act(|app, _, cx| app.save_session(cx));
    pump(&mut rig, "the saved settings", settled);
    let kept = server_view(&home).state.workspaces.remove(0);
    assert!(kept.extras.sidebar_collapsed && kept.extras.muted);
    assert_eq!(kept.extras.expanded_paths, ["src"]);
    assert_eq!(
        kept.extras.custom_buttons,
        state.workspaces[0].custom_buttons
    );
    assert_eq!(kept.space, None);
    assert!(kept.tabs[0].extras.muted);
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_the_window_says_once_why_the_layout_starts_empty(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_window_says_once_why_the_layout_starts_empty) {
        return;
    }
    super::forget_the_previous_pin();
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let database = paneflow_home::state_database_path_in(&home);
    std::fs::write(&database, "not a database").expect("a damaged database");
    let server = Running::open(&home);
    let mut rig = Rig::mount_window(
        cx,
        crate::app::fake_host::FakeHost::default(),
        crate::app::bootstrap::Startup::ConformanceWithServer,
        true,
    );
    let (title, files) = rig
        .app
        .read_with(rig.cx, |app, _| {
            let notice = app.set_aside_dialog.shown()?;
            Some((notice.title(), notice.told.files.clone()))
        })
        .expect("the window says what happened to the layout");
    assert_eq!(title, "Your previous layout could not be fully restored");
    assert!(files[0].display().to_string().contains(".damaged-"));
    assert!(rig.cx.debug_bounds("set-aside-dialog").is_some());
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("set-aside-dialog").is_none());
    finish(&mut rig, server);

    let server = Running::open(&home);
    let status = server_layout_status(&home);
    assert_eq!(status["pending_write"], false, "{status}");
    pump(&mut rig, "the window back on the server", |app| {
        settled(app)
    });
    assert!(
        rig.cx.debug_bounds("set-aside-dialog").is_none(),
        "a notice is shown only once"
    );
    finish(&mut rig, server);
}

#[cfg(windows)]
#[gpui::test]
fn pin_the_window_says_that_a_change_could_not_be_saved_and_keeps_the_layout(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_the_window_says_that_a_change_could_not_be_saved_and_keeps_the_layout,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    attach(&mut rig);
    rig.focus("a");
    let mut journal = paneflow_home::state_database_path_in(&home).into_os_string();
    journal.push("-wal");
    let journal = std::fs::File::open(journal).expect("the journal of the database");
    journal.lock().expect("the server can no longer write it");
    split(&mut rig);
    let says_it = |rig: &mut Rig<'_>| {
        let toasts = rig.toasts();
        let mut said = toasts.iter();
        said.any(|toast| toast.starts_with("Paneflow cannot save your layout ("))
    };
    let deadline = Instant::now() + PATIENCE;
    while !says_it(&mut rig) {
        rig.act(|app, _, cx| app.process_layout_client(cx));
        assert!(Instant::now() < deadline, "no toast says it");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_converged(&mut rig, &home);
    assert_eq!(rig.cx.update(|_, cx| shown_panes(rig.app.read(cx))), 1);
    assert!(server_layout_status(&home)["write_error"].is_string());
    journal.unlock().expect("the server can write it again");
    split(&mut rig);
    pump(&mut rig, "the split once it can be saved", |app| {
        shown_panes(app) == 2
    });
    assert_converged(&mut rig, &home);
    finish(&mut rig, server);
    assert_eq!(saved_panes(&home), 2);
}

#[gpui::test]
fn pin_only_the_server_writes_the_layout_even_from_another_home(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_only_the_server_writes_the_layout_even_from_another_home) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let elsewhere = tempfile::tempdir().expect("the server's own home");
    let server = Running::open_at(elsewhere.path(), &home);
    call(&home, "workspace.create", json!({"name": "alpha"}));
    attach(&mut rig);
    rig.focus("a");
    split(&mut rig);
    assert_converged(&mut rig, &home);
    rig.act(|app, _, cx| app.save_session(cx));
    finish(&mut rig, server);
    assert_eq!(saved_panes(elsewhere.path()), 2);
    for layout in [
        paneflow_home::session_path_in(&home),
        paneflow_home::state_database_path_in(&home),
    ] {
        assert!(
            !layout.exists(),
            "the window's own home holds no {}",
            layout.display()
        );
    }
}

#[gpui::test]
fn pin_stopping_everything_keeps_the_layout_with_its_panes_and_no_session(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_stopping_everything_keeps_the_layout_with_its_panes_and_no_session,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    attach(&mut rig);
    rig.focus("a");
    split(&mut rig);
    assert_converged(&mut rig, &home);
    let quit = std::rc::Rc::new(std::cell::Cell::new(false));
    let done = quit.clone();
    rig.act(|app, _, cx| app.save_stopped_session_before_exit(cx, move |_, _| done.set(true)));
    pump(&mut rig, "the stopping quit", |_| quit.get());
    let sessions = |home: &Path| -> Vec<Option<paneflow_config::schema::SessionId>> {
        server_view(home)
            .state
            .workspaces
            .iter()
            .flat_map(|ws| ws.tabs.iter())
            .filter_map(|tab| tab.root.as_ref())
            .flat_map(Node::slots)
            .flat_map(|slot| slot.surfaces())
            .map(|surface| surface.definition.session.clone())
            .collect()
    };
    let deadline = Instant::now() + PATIENCE;
    while sessions(&home) != vec![None, None] {
        assert!(
            Instant::now() < deadline,
            "the server never forgot the sessions: {:?}",
            sessions(&home)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    finish(&mut rig, server);
    assert_eq!(saved_panes(&home), 2);
}

#[gpui::test]
fn pin_an_ended_session_no_surface_holds_is_forgotten_once_the_window_attaches(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_an_ended_session_no_surface_holds_is_forgotten_once_the_window_attaches,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    let host = Arc::clone(server.host.as_ref().expect("the host part"));
    let (shell, args) = if cfg!(windows) {
        ("cmd.exe", vec!["/c".to_string(), "exit".to_string()])
    } else {
        ("/bin/sh", vec!["-c".to_string(), "exit 0".to_string()])
    };
    let ended = host
        .create(paneflow_host::CreateSession {
            shell: Some(shell.to_string()),
            args,
            ..paneflow_host::CreateSession::default()
        })
        .expect("a session no surface holds")
        .manifest
        .session;
    let listed = |host: &paneflow_host::SessionHost| {
        host.list(None)
            .into_iter()
            .find(|row| row.manifest.session == ended)
    };
    let deadline = Instant::now() + PATIENCE;
    while listed(&host).is_none_or(|row| row.live) {
        assert!(Instant::now() < deadline, "the program never ended");
        std::thread::sleep(Duration::from_millis(10));
    }
    attach(&mut rig);
    let deadline = Instant::now() + PATIENCE;
    loop {
        rig.act(|app, _, cx| app.process_layout_client(cx));
        rig.cx.run_until_parked();
        if listed(&host).is_none() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the window never forgot the ended session no surface holds"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_undo_close_pane_asks_the_server_whose_history_the_window_does_not_hold(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_undo_close_pane_asks_the_server_whose_history_the_window_does_not_hold,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    attach(&mut rig);
    rig.focus("a");
    split(&mut rig);
    assert_converged(&mut rig, &home);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
    let host = Arc::clone(server.host.as_ref().expect("the host part"));
    let (shell, args) = if cfg!(windows) {
        ("cmd.exe", vec!["/k".to_string()])
    } else {
        ("/bin/sh", vec!["-c".to_string(), "sleep 600".to_string()])
    };
    let running = host
        .create(paneflow_host::CreateSession {
            shell: Some(shell.to_string()),
            args,
            ..paneflow_host::CreateSession::default()
        })
        .expect("a running program")
        .manifest
        .session;
    let pane = model_pane(&mut rig, "b");
    let surface = server_view(&home)
        .state
        .slot(paneflow_layout::SlotId(pane))
        .and_then(|slot| slot.surfaces().next())
        .expect("the server holds the pane")
        .id
        .0;
    call(
        &home,
        "layout.apply",
        json!({"ops": [
            {"op": "unbind_session", "surface": surface},
            {"op": "bind_session", "surface": surface, "session": running},
        ]}),
    );
    assert_converged(&mut rig, &home);
    rig.focus("b");
    rig.act(|app, window, cx| app.handle_close_pane(&ClosePane, window, cx));
    pump(&mut rig, "the close", |app| shown_panes(app) == 1);
    assert_converged(&mut rig, &home);
    let sent = changes_sent(&mut rig).len();
    rig.act(|app, window, cx| app.handle_undo_close_pane(&UndoClosePane, window, cx));
    assert_eq!(
        changes_since(&mut rig, sent),
        ["undo_close"],
        "an undo is one layout.apply to the server that holds the closed pane"
    );
    pump(&mut rig, "the undone close", |app| shown_panes(app) == 2);
    assert_converged(&mut rig, &home);
    assert_eq!(changes_since(&mut rig, sent), ["undo_close"]);
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_moved_tab_keeps_its_pane_when_the_source_view_lands_first(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_moved_tab_keeps_its_pane_when_the_source_view_lands_first) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    attach(&mut rig);
    rig.act(|app, window, cx| app.handle_new_tab(&NewTab, window, cx));
    pump(&mut rig, "the second tab", |app| shown_tabs(app) == 2);
    call(&home, "workspace.create", json!({"name": "beta"}));
    pump(&mut rig, "the beta workspace", |app| {
        app.workspaces.len() == 2
    });
    assert_converged(&mut rig, &home);
    let state = window_snapshot(&mut rig).state;
    let alpha = state
        .workspaces
        .iter()
        .find(|ws| ws.title == "alpha")
        .expect("the alpha workspace");
    let beta = state
        .workspaces
        .iter()
        .find(|ws| ws.title == "beta")
        .expect("the beta workspace")
        .id;
    let moved = &alpha.tabs[1];
    let model_pane = moved
        .root
        .as_ref()
        .expect("the moved tab holds a pane")
        .slots()[0]
        .id;
    let alpha = alpha.id;
    let tab = moved.id;
    let pane = rig
        .cx
        .update(|_, cx| rig.app.read(cx).layout.pane(model_pane))
        .expect("the window shows the pane");
    let terminals_before: Vec<gpui::EntityId> = rig.cx.update(|_, cx| {
        pane.read(cx)
            .terminals()
            .map(gpui::Entity::entity_id)
            .collect()
    });
    call(
        &home,
        "layout.apply",
        json!({"ops": [{"op": "move_tab", "tab": tab.0, "workspace": beta.0, "index": null}]}),
    );
    let viewed = |workspace: u64| {
        let view = call(&home, "workspace.view", json!({"workspace_id": workspace}));
        crate::app::layout_bridge::client::Incoming::Viewed(Box::new(
            serde_json::from_value(view).expect("a workspace view"),
        ))
    };
    let source = viewed(alpha.0);
    let destination = viewed(beta.0);
    rig.act(|app, _, cx| app.handle_layout_incoming(source, cx));
    rig.act(|app, _, cx| app.handle_layout_incoming(destination, cx));
    assert_converged(&mut rig, &home);
    let app = rig.app.clone();
    let (shown, terminals_after) = rig.cx.update(|_, cx| {
        let shown = app
            .read(cx)
            .layout
            .pane(model_pane)
            .expect("the window still shows the moved pane");
        (
            shown == pane,
            shown
                .read(cx)
                .terminals()
                .map(gpui::Entity::entity_id)
                .collect::<Vec<_>>(),
        )
    });
    assert!(
        shown,
        "the window shows the moved pane it held before the move"
    );
    assert_eq!(
        terminals_after, terminals_before,
        "the moved pane keeps its terminals"
    );
    finish(&mut rig, server);
}

#[gpui::test]
#[ignore = "run by the isolated worker shard"]
fn pin_an_update_restarts_only_the_window_even_when_quit_stops_everything(cx: &mut TestAppContext) {
    let mut rig = Rig::mount(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let server = open_alpha(&home);
    attach(&mut rig);
    let host = server.host.as_ref().unwrap();
    let session = host
        .create(paneflow_host::CreateSession {
            shell: Some(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.into()),
            cwd: Some(home.display().to_string()),
            ..Default::default()
        })
        .unwrap()
        .manifest
        .session;

    let restarted = std::rc::Rc::new(std::cell::Cell::new(false));
    rig.act(|app, window, cx| {
        use crate::app::diff_dock::{DiffDockTab, code::view::CodeView};
        use gpui::{AppContext as _, EntityInputHandler as _};

        let signal = restarted.clone();
        gpui::App::on_app_restart(cx, move |_| signal.set(true)).detach();
        app.cached_config.on_quit = Some(paneflow_config::schema::OnQuit::Stop);
        app.self_update.self_update_status = crate::update::SelfUpdateStatus::ReadyToRestart;
        let dirty = cx.new(|cx| CodeView::ready_for_test(home.join("draft.txt"), "draft", cx));
        dirty.update(cx, |view, cx| {
            view.replace_text_in_range(None, "edited ", window, cx);
        });
        app.diff_dock
            .diff_tabs
            .push(DiffDockTab::File(dirty.clone()));
        app.kickoff_self_update_install(cx);
        assert!(app.unsaved_dialog.is_some());
        app.close_unsaved_dialog(window, cx);
        assert!(dirty.read(cx).is_dirty());
        assert!(!app.session_exit_pending && !restarted.get());
        app.diff_dock.diff_tabs.pop();
        app.kickoff_self_update_install(cx);
    });
    pump(&mut rig, "update exit", |app| {
        restarted.get() || !app.session_exit_pending
    });
    assert!(restarted.get(), "the window must restart");
    let reconnect = || {
        use paneflow_wire::client::{Control, Opened};
        let mut hello = paneflow_wire::link::LinkHello::new("app", "updated", "next").message(None);
        let revision = paneflow_api::history::API_REVISION;
        hello["api_revision"] = json!(revision + 1);
        let Opened::Welcome(mut client) =
            Control::open(&server.endpoint, &hello, PATIENCE).unwrap()
        else {
            panic!("the updated client could not attach");
        };
        assert_eq!(client.welcome["api_revision"], revision);
        let reply = client
            .call("host.hello", json!(crate::terminal::host_link::hello()))
            .unwrap();
        assert_eq!(reply["payload"]["pid"], host.identity().pid, "{reply}");
        assert_eq!(reply["payload"]["host_instance"], json!(host.instance()));
        assert!(
            host.list(None)
                .iter()
                .any(|row| row.manifest.session == session && row.live)
        );
    };
    reconnect();
    #[cfg(windows)]
    crate::update::windows::msi::exercise_relay(&home, reconnect);
    host.input(
        &session,
        None,
        b"echo alive > update-proof.txt\rexit\r".to_vec(),
    )
    .unwrap();
    let deadline = Instant::now() + PATIENCE;
    while host
        .list(None)
        .iter()
        .any(|row| row.manifest.session == session && row.live)
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        std::fs::read_to_string(home.join("update-proof.txt"))
            .unwrap()
            .trim(),
        "alive"
    );
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_script_cannot_close_a_workspace_whose_file_the_window_holds_unsaved(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_script_cannot_close_a_workspace_whose_file_the_window_holds_unsaved,
    ) {
        return;
    }
    use crate::app::close_policy::CloseTarget;
    use crate::app::diff_dock::DiffDockTab;
    use gpui::EntityInputHandler as _;

    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    call(&home, "workspace.create", json!({"name": "beta"}));
    attach(&mut rig);
    assert_converged(&mut rig, &home);
    let beta = server_view(&home)
        .state
        .workspaces
        .iter()
        .position(|ws| ws.title == "beta")
        .expect("beta");
    rig.act(|app, _, cx| app.select_workspace_through_model(beta, cx));
    pump(&mut rig, "beta being shown", |app| {
        settled(app) && app.shown_workspace_idx() == Some(beta)
    });
    let draft = home.join("draft.txt");
    std::fs::write(&draft, "draft\n").expect("the draft is written");
    let (view, tab) = rig.act(|app, _, cx| {
        app.sync_diff_dock_session(cx);
        let view = app.new_code_view(draft.clone(), None, false, cx);
        app.diff_dock
            .diff_tabs
            .push(DiffDockTab::File(view.clone()));
        (view, app.active_session_id().expect("beta's tab"))
    });
    let deadline = Instant::now() + PATIENCE;
    while rig.cx.update(|_, cx| view.read(cx).document().is_none()) {
        assert!(Instant::now() < deadline, "the draft never loaded");
        rig.act(|app, _, cx| app.process_layout_client(cx));
        std::thread::sleep(Duration::from_millis(5));
    }
    rig.act(|_, window, cx| {
        view.update(cx, |view, cx| {
            view.replace_text_in_range(None, "edited ", window, cx);
        });
    });
    assert!(rig.cx.update(|_, cx| view.read(cx).is_dirty()));
    pump(
        &mut rig,
        "the window settling with its unsaved draft",
        settled,
    );

    let pane = rig.cx.update(|_, cx| {
        rig.app.read(cx).workspaces[beta]
            .active_tab()
            .root
            .as_ref()
            .and_then(|root| root.first_leaf())
            .expect("beta's only pane")
    });
    let sent = changes_sent(&mut rig).len();
    rig.act(|app, _, cx| app.toggle_floating_pane(&pane, cx));
    assert_eq!(
        changes_since(&mut rig, sent),
        NO_CHANGE,
        "the only pane of a tab stays tiled"
    );

    let refused = call_as_script(&home, "workspace.close", json!({"index": beta}))
        .expect_err("closing beta from a script would lose the unsaved draft");
    let paneflow_host::HostClientError::Rpc {
        message,
        data: Some(data),
        ..
    } = refused
    else {
        panic!("the refusal carries its data: {refused:?}");
    };
    assert_eq!(data["reason"], "unsaved", "{data}");
    assert_eq!(data["files"], json!(["draft.txt"]), "{data}");
    assert!(message.contains("draft.txt"), "{message}");
    assert_converged(&mut rig, &home);
    assert!(
        rig.workspaces().iter().any(|title| title.ends_with("beta")),
        "beta stays open"
    );
    let kept = rig.cx.update(|_, cx| {
        let app = rig.app.read(cx);
        (app.unsaved_views_of_tab(tab, cx), view.read(cx).is_dirty())
    });
    assert_eq!(
        kept,
        (vec![view.clone()], true),
        "the draft stays in beta, unsaved"
    );

    let probe = json!({"ops": [
        {"op": "close_tab", "tab": data["tab_ids"][0]},
        {"op": "close_tab", "tab": 999_999_999u64},
    ]});
    let held = || match call_as_script(&home, "layout.apply", probe.clone()) {
        Err(paneflow_host::HostClientError::Rpc { data, .. }) => {
            data.is_some_and(|data| data["reason"] == "unsaved")
        }
        other => panic!("the probe must fail without closing beta: {other:?}"),
    };
    assert!(held(), "the server holds beta for the window");
    let endpoint = crate::control_link::current_endpoint().expect("the window's server");
    crate::control_link::link(&endpoint)
        .expect("the window's link")
        .drop_connection_for_test();
    let deadline = Instant::now() + PATIENCE;
    while held() {
        assert!(
            Instant::now() < deadline,
            "the window's connection dropped, yet its hold stayed"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    while !held() {
        assert!(
            Instant::now() < deadline,
            "the window reconnected but never reported its unsaved draft again"
        );
        rig.act(|app, _, cx| app.process_layout_client(cx));
        std::thread::sleep(Duration::from_millis(5));
    }

    rig.act(|app, window, cx| {
        app.request_close_checked(
            CloseTarget::Workspace(beta),
            vec![view.clone()],
            Some(window),
            cx,
        );
    });
    pump(&mut rig, "beta closing from the window", |app| {
        settled(app) && app.workspaces.iter().all(|ws| ws.title != "beta")
    });
    assert_converged(&mut rig, &home);
    assert_eq!(
        rig.workspaces(),
        ["*alpha"],
        "the window closes beta after its user discards"
    );
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_returning_local_link_leaves_the_focus_where_the_user_put_it(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_returning_local_link_leaves_the_focus_where_the_user_put_it)
    {
        return;
    }
    use crate::app::layout_bridge::client::{Connected, Incoming};
    let mut rig = Rig::mount_rendered(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let server = open_alpha(&home);
    attach(&mut rig);
    rig.focus("a");
    split(&mut rig);
    assert_converged(&mut rig, &home);
    let panes = [model_pane(&mut rig, "a"), model_pane(&mut rig, "b")];
    let focus_at_the_server = |pane: u64| {
        call(
            &home,
            "layout.apply",
            json!({"ops": [{"op": "focus_pane", "pane": pane}]}),
        );
    };
    let focused = |rig: &mut Rig<'_>| rig.cx.update(|window, cx| window.focused(cx));
    for resumed in [true, false] {
        rig.focus("a");
        pump(&mut rig, "the server hearing of the first pane", |app| {
            settled(app) && model_focus(app) == Some(panes[0])
        });
        rig.act(|app, window, cx| app.open_command_palette(window, cx));
        let palette = focused(&mut rig);
        assert!(palette.is_some());

        rig.act(|app, _, cx| app.handle_layout_incoming(Incoming::Disconnected, cx));
        focus_at_the_server(panes[1]);
        let back = if resumed {
            Incoming::Resumed
        } else {
            let listed: paneflow_api::methods::workspace::WorkspaceList =
                serde_json::from_value(call(&home, "workspace.list", json!({}))).expect("a list");
            let views = listed
                .workspaces
                .iter()
                .map(|row| {
                    let shown = json!({"workspace_id": row.workspace_id});
                    serde_json::from_value(call(&home, "workspace.view", shown)).expect("a view")
                })
                .collect();
            Incoming::Connected(Box::new(Connected {
                server: None,
                rows: listed.workspaces,
                views,
                limits: Default::default(),
                notices: Vec::new(),
                write_error: None,
            }))
        };
        rig.act(|app, _, cx| app.handle_layout_incoming(back, cx));
        pump(&mut rig, "the layout read after the cut", |app| {
            settled(app) && model_focus(app) == Some(panes[1])
        });
        rig.act(|app, _, cx| app.process_layout_client(cx));
        assert_eq!(
            focused(&mut rig),
            palette,
            "the returning link took the focus from the palette (resumed: {resumed})"
        );
        rig.act(|app, window, cx| app.close_command_palette(window, cx));
        assert_eq!(rig.focused().as_deref(), Some("a"));
        pump(&mut rig, "the server told where the user is", |app| {
            settled(app) && model_focus(app) == Some(panes[0])
        });
    }
    focus_at_the_server(panes[1]);
    pump(&mut rig, "a live change of another window", |app| {
        settled(app) && model_focus(app) == Some(panes[1])
    });
    rig.act(|app, _, cx| app.process_layout_client(cx));
    assert_eq!(rig.focused().as_deref(), Some("b"));
    finish(&mut rig, server);
}

fn attach_with_the_keyboard(rig: &mut Rig<'_>, name: &str) {
    rig.cx.update(|window, _| window.activate_window());
    rig.act(|_, window, cx| {
        cx.on_focus_lost(window, |app, window, cx| app.handle_focus_lost(window, cx))
            .detach();
    });
    attach(rig);
    rig.act(|_, window, _| window.refresh());
    rig.focus(name);
    rig.act(|_, window, _| window.refresh());
}

fn open_tabs_beside(rig: &mut Rig<'_>, name: &str, count: usize) {
    for _ in 0..count {
        let before = rig.cx.update(|_, cx| shown_surfaces(rig.app.read(cx)));
        rig.emit(name, crate::pane_group::PaneEvent::NewTab);
        pump(rig, "another tab of the pane", |app| {
            shown_surfaces(app) == before + 1
        });
        rig.act(|_, window, _| window.refresh());
        rig.act(|_, window, _| window.refresh());
    }
}

fn await_the_keyboard(rig: &mut Rig<'_>, name: &str) {
    let deadline = Instant::now() + PATIENCE;
    while rig.focused().as_deref() != Some(name) {
        rig.act(|app, window, cx| {
            app.process_layout_client(cx);
            window.refresh();
        });
        assert!(
            Instant::now() < deadline,
            "the keyboard is in {:?}, not in {name}",
            rig.focused()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn let_the_motion_end(rig: &mut Rig<'_>) {
    std::thread::sleep(Duration::from_millis(250));
    rig.act(|_, window, _| window.refresh());
    rig.act(|_, window, _| window.refresh());
}

fn drop_on_the_band(rig: &mut Rig<'_>, tab: &'static str, band: &'static str) {
    let_the_motion_end(rig);
    super::rearrange::hold_over(rig, tab, band);
    super::rearrange::release_over(rig, band);
}

#[gpui::test]
fn a_tab_or_a_pane_dropped_on_the_sidebar_is_shown_with_the_keyboard(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(a_tab_or_a_pane_dropped_on_the_sidebar_is_shown_with_the_keyboard)
    {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let server = open_alpha(&home);
    attach_with_the_keyboard(&mut rig, "a");
    open_tabs_beside(&mut rig, "a", 2);
    assert_converged(&mut rig, &home);
    await_the_keyboard(&mut rig, "c");

    drop_on_the_band(&mut rig, "pane-tab-0", "drop-band-2");
    pump(&mut rig, "the tab of its own", |app| shown_tabs(app) == 2);
    assert_converged(&mut rig, &home);
    assert_eq!(rig.tabs(0), ["=b+c*", "*=a"]);
    await_the_keyboard(&mut rig, "a");

    split(&mut rig);
    pump(&mut rig, "the split", |app| shown_panes(app) == 2);
    assert_converged(&mut rig, &home);
    let left = rig.pane_id("a");
    rig.focus("d");
    rig.act(|app, window, cx| app.move_pane_to_new_tab(left, 0, 2, window, cx));
    pump(&mut rig, "the pane in a tab", |app| shown_tabs(app) == 3);
    assert_converged(&mut rig, &home);
    assert_eq!(rig.tabs(0), ["=b+c*", "=d", "*=a"]);
    await_the_keyboard(&mut rig, "a");
    finish(&mut rig, server);
}

#[gpui::test]
fn a_tab_dropped_in_another_workspace_is_shown_there_with_the_keyboard(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        a_tab_dropped_in_another_workspace_is_shown_there_with_the_keyboard,
    ) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let server = open_alpha(&home);
    call(&home, "workspace.create", json!({"name": "beta"}));
    attach_with_the_keyboard(&mut rig, "a");
    rig.act(|app, window, cx| app.select_workspace(0, window, cx));
    pump(&mut rig, "alpha being shown", |app| {
        settled(app) && app.shown_workspace_idx() == Some(0)
    });
    rig.act(|_, window, _| window.refresh());
    open_tabs_beside(&mut rig, "a", 1);
    assert_converged(&mut rig, &home);
    let moved = rig.drag_surface_id("a");
    let drag = crate::pane_drag::SurfaceDrag {
        pane_id: rig.pane_id("a"),
        surface_id: moved,
        title: "a".into(),
        icon: "icons/terminal.svg".into(),
    };
    rig.act(|app, window, cx| app.move_surface_to_new_tab(&drag, 1, 1, window, cx));
    pump(&mut rig, "beta being shown", |app| {
        settled(app) && app.shown_workspace_idx() == Some(1) && shown_tabs(app) == 2
    });
    assert_converged(&mut rig, &home);
    assert_eq!(rig.workspaces(), ["alpha", "*beta"]);
    assert_eq!(model_active_tab_of(&mut rig), Some(1));
    await_the_keyboard(&mut rig, "a");
    finish(&mut rig, server);
}

#[gpui::test]
fn the_agent_of_a_tab_another_client_moves_follows_it_to_its_workspace(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        the_agent_of_a_tab_another_client_moves_follows_it_to_its_workspace,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let server = open_alpha(&home);
    call(&home, "workspace.create", json!({"name": "beta"}));
    attach(&mut rig);
    assert_converged(&mut rig, &home);
    let state = server_view(&home).state;
    let moved = &state.workspaces[0].tabs[0];
    let surface = moved.panes().next().expect("a pane").surface.id.0;
    rig.act(|app, _, _| {
        let mut agent = crate::ai_types::AgentSession::new(
            crate::agent_launcher::TerminalAgent::ClaudeCode,
            crate::ai_types::AgentState::Finished,
        );
        agent.surface_id = Some(surface);
        app.workspaces[0].agent_sessions.insert(1, agent);
    });
    let op = json!({"op": "move_tab", "tab": moved.id, "workspace": state.workspaces[1].id});
    call(&home, "layout.apply", json!({"ops": [op]}));
    pump(&mut rig, "beta holding both tabs", |app| {
        settled(app) && app.workspaces[1].tabs().len() == 2
    });
    let held = rig.act(|app, _, _| {
        let agents = app.workspaces.iter().map(|ws| ws.agent_sessions.len());
        agents.collect::<Vec<_>>()
    });
    assert_eq!(held, [0, 1]);
    finish(&mut rig, server);
}

fn model_active_tab_of(rig: &mut Rig<'_>) -> Option<usize> {
    rig.cx.update(|_, cx| model_active_tab(rig.app.read(cx)))
}

#[gpui::test]
fn a_tab_leaves_a_floating_window_for_the_sidebar_and_joins_one_again(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        a_tab_leaves_a_floating_window_for_the_sidebar_and_joins_one_again,
    ) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let server = open_alpha(&home);
    attach_with_the_keyboard(&mut rig, "a");
    split(&mut rig);
    pump(&mut rig, "the split", |app| shown_panes(app) == 2);
    open_tabs_beside(&mut rig, "b", 2);
    assert_converged(&mut rig, &home);
    let floated = rig.pane("b");
    rig.act(|app, _, cx| app.toggle_floating_pane(&floated, cx));
    pump(&mut rig, "the pane floating", |app| {
        app.active_workspace()
            .is_some_and(|ws| ws.active_tab().visible_layers().count() == 1)
    });
    assert_converged(&mut rig, &home);

    drop_on_the_band(&mut rig, "pane-tab-2", "drop-band-2");
    pump(&mut rig, "the tab of its own", |app| shown_tabs(app) == 2);
    assert_converged(&mut rig, &home);
    assert_eq!(rig.tabs(0), ["=a", "*=d"]);
    await_the_keyboard(&mut rig, "d");
    let names = |rig: &mut Rig<'_>| {
        let held = rig.act(|_, _, cx| floated.read(cx).surfaces().len());
        (held, rig.pane("b") == floated, rig.pane("c") == floated)
    };
    assert_eq!(names(&mut rig), (2, true, true));

    rig.act(|app, window, cx| app.select_workspace_tab(0, 0, window, cx));
    pump(&mut rig, "the first tab", |app| {
        settled(app) && model_active_tab(app) == Some(0)
    });
    open_tabs_beside(&mut rig, "a", 3);
    assert_converged(&mut rig, &home);
    let_the_motion_end(&mut rig);
    super::rearrange::hold_over(&mut rig, "pane-tab-3", "pane-tab-1");
    super::rearrange::release_over(&mut rig, "pane-tab-1");
    pump(&mut rig, "the tab joining the floating window", |app| {
        settled(app)
            && app.layout.model().state().workspaces[0].tabs[0].floating[0]
                .root
                .slots()
                .iter()
                .any(|slot| slot.surfaces().count() == 3)
    });
    assert_converged(&mut rig, &home);
    assert_eq!(rig.act(|_, _, cx| floated.read(cx).surfaces().len()), 3);
    await_the_keyboard(&mut rig, "g");
    finish(&mut rig, server);
}

#[gpui::test]
fn two_windows_agree_when_one_closes_the_tab_the_other_drags_onto(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(two_windows_agree_when_one_closes_the_tab_the_other_drags_onto) {
        return;
    }
    use crate::app::bootstrap::Startup;
    let mut rig = Rig::mount_rendered(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let server = open_alpha(&home);
    attach_with_the_keyboard(&mut rig, "a");
    open_tabs_beside(&mut rig, "a", 3);
    assert_converged(&mut rig, &home);
    let other = rig
        .cx
        .new(|cx| PaneFlowApp::start(Startup::Conformance, cx));
    rig.cx.update(|_, cx| {
        other.update(cx, |app, cx| app.start_layout_client(false, cx));
    });
    let both_agree = |rig: &mut Rig<'_>| {
        let deadline = Instant::now() + PATIENCE;
        loop {
            assert_converged(rig, &home);
            rig.cx
                .update(|_, cx| other.update(cx, |app, cx| app.process_layout_client(cx)));
            rig.cx.run_until_parked();
            let (seen, idle) = rig.cx.read(|cx| {
                let app = other.read(cx);
                (app.layout.model().snapshot().state, settled(app))
            });
            if idle && seen.workspaces == window_snapshot(rig).state.workspaces {
                return;
            }
            assert!(Instant::now() < deadline, "the other window differs");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    both_agree(&mut rig);

    let_the_motion_end(&mut rig);
    super::rearrange::hold_over(&mut rig, "pane-tab-0", "pane-tab-3");
    assert!(rig.cx.debug_bounds("tab-landing-line").is_some());
    let closing = rig.surface_id("d");
    rig.cx.update(|_, cx| {
        other.update(cx, |app, cx| {
            let surface = paneflow_layout::SurfaceId(closing);
            let op = paneflow_layout::Op::CloseSurface {
                surface,
                keep_last: true,
                undoable_for_secs: 0,
            };
            app.apply_layout_op(op, cx).expect("the close is sent");
        });
    });
    let at = rig.cx.update(|window, _| window.mouse_position());
    let deadline = Instant::now() + PATIENCE;
    while rig.cx.update(|_, cx| shown_surfaces(rig.app.read(cx))) != 3 {
        rig.cx
            .update(|_, cx| other.update(cx, |app, cx| app.process_layout_client(cx)));
        rig.act(|app, _, cx| app.process_layout_client(cx));
        assert!(Instant::now() < deadline, "the tab never closed");
        std::thread::sleep(Duration::from_millis(5));
    }
    rig.act(|_, window, _| window.refresh());
    assert!(rig.cx.debug_bounds("tab-landing-line").is_none());
    let none = gpui::Modifiers::none();
    rig.cx.simulate_mouse_up(at, gpui::MouseButton::Left, none);
    both_agree(&mut rig);
    assert_eq!(rig.tabs(0), ["*=a+b+c*"]);

    drop_on_the_band(&mut rig, "pane-tab-0", "drop-band-2");
    pump(&mut rig, "the tab of its own", |app| shown_tabs(app) == 2);
    both_agree(&mut rig);
    assert_eq!(rig.tabs(0), ["=b+c*", "*=a"]);
    await_the_keyboard(&mut rig, "a");
    let shown = rig
        .cx
        .read(|cx| (shown_tabs(other.read(cx)), model_active_tab(other.read(cx))));
    assert_eq!(shown, (2, Some(1)));
    rig.cx.update(|_, cx| {
        other.update(cx, |app, _| app.session_exit_pending = true);
    });
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_floated_pane_follows_the_server_through_zoom_drag_minimize_and_dock(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_floated_pane_follows_the_server_through_zoom_drag_minimize_and_dock,
    ) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let server = open_alpha(&home);
    attach(&mut rig);
    rig.focus("a");
    split(&mut rig);
    assert_converged(&mut rig, &home);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
    let a = rig.pane("a");
    rig.focus("a");
    rig.act(|app, window, cx| app.handle_toggle_zoom(&ToggleZoom, window, cx));
    pump(&mut rig, "a being zoomed", |app| {
        app.active_workspace().is_some_and(|ws| ws.is_zoomed())
    });
    rig.act(|app, _, cx| app.toggle_floating_pane(&a, cx));
    pump(&mut rig, "the pane floating", |app| {
        app.active_workspace()
            .is_some_and(|ws| !ws.is_zoomed() && ws.active_tab().visible_layers().count() == 1)
    });
    assert_converged(&mut rig, &home);
    assert_eq!(rig.shape(0, 0), "b");
    assert_eq!(rig.focused().as_deref(), Some("a"));

    let layer = server_view(&home).state.workspaces[0].tabs[0].floating[0].clone();
    let frame: &'static str = Box::leak(format!("floating-window-{}", layer.id.0).into_boxed_str());
    std::thread::sleep(Duration::from_millis(250));
    rig.act(|_, window, _| window.refresh());
    let before = rig.cx.debug_bounds(frame).expect("the window is painted");
    let grab = before.origin + gpui::point(before.size.width / 2., gpui::px(14.));
    let by = gpui::point(gpui::px(60.), gpui::px(40.));
    let none = gpui::Modifiers::none();
    rig.cx
        .simulate_mouse_down(grab, gpui::MouseButton::Left, none);
    rig.cx
        .simulate_mouse_move(grab + by, gpui::MouseButton::Left, none);
    let during = rig.cx.debug_bounds(frame).expect("the dragged window");
    assert_eq!(during.size, before.size);
    assert!(
        (during.origin.x - before.origin.x - by.x).abs() < gpui::px(1.)
            && (during.origin.y - before.origin.y - by.y).abs() < gpui::px(1.),
        "the window follows the pointer: {before:?} {during:?}"
    );
    let workspace = server_view(&home).state.workspaces[0].id.0;
    let shown_by_the_server = || {
        let view = call(&home, "workspace.view", json!({"workspace_id": workspace}));
        let bounds = &view["tabs"][0]["floating"][0]["bounds"];
        ["x", "y", "width", "height"].map(|part| bounds[part].as_f64().expect("a share"))
    };
    let saved_by_the_server = || server_view(&home).state.workspaces[0].tabs[0].floating[0].bounds;
    let share = |bounds: paneflow_layout::Bounds| {
        [bounds.x, bounds.y, bounds.width, bounds.height].map(f64::from)
    };
    let sent = changes_sent(&mut rig).len();
    for step in 1..=6 {
        std::thread::sleep(Duration::from_millis(40));
        let further = gpui::point(by.x + gpui::px(4. * step as f32), by.y);
        rig.cx
            .simulate_mouse_move(grab + further, gpui::MouseButton::Left, none);
    }
    pump(&mut rig, "the server showing the drag", settled);
    let live = shown_by_the_server();
    assert!(live[0] > f64::from(layer.bounds.x), "{live:?}");
    assert_eq!(saved_by_the_server(), layer.bounds, "a drag saves nothing");
    rig.cx
        .simulate_mouse_up(grab + by, gpui::MouseButton::Left, none);
    assert_converged(&mut rig, &home);
    let changes = changes_since(&mut rig, sent);
    let commits = changes.iter().filter(|change| *change == "place_layer");
    assert_eq!(commits.count(), 1, "{changes:?}");
    let moved = saved_by_the_server();
    assert_eq!(shown_by_the_server(), share(moved));

    std::thread::sleep(Duration::from_millis(250));
    rig.act(|_, window, _| window.refresh());
    let placed = rig.cx.debug_bounds(frame).expect("the dropped window");
    let corner = placed.origin + gpui::point(placed.size.width, placed.size.height)
        - gpui::point(gpui::px(2.), gpui::px(2.));
    let sent = changes_sent(&mut rig).len();
    rig.cx
        .simulate_mouse_down(corner, gpui::MouseButton::Left, none);
    for step in 1..=4 {
        std::thread::sleep(Duration::from_millis(40));
        let pull = gpui::px(-6. * step as f32);
        rig.cx.simulate_mouse_move(
            corner + gpui::point(pull, pull),
            gpui::MouseButton::Left,
            none,
        );
    }
    pump(&mut rig, "the server showing the resize", settled);
    assert!(shown_by_the_server()[2] < f64::from(moved.width));
    assert_eq!(saved_by_the_server(), moved, "a resize saves nothing");
    rig.act(|app, _, cx| assert!(app.cancel_floating_drag(cx)));
    assert_converged(&mut rig, &home);
    assert_eq!(shown_by_the_server(), share(moved), "a canceled resize");
    let changes = changes_since(&mut rig, sent);
    assert!(!changes.contains(&"place_layer".to_string()), "{changes:?}");
    rig.cx
        .simulate_mouse_up(corner, gpui::MouseButton::Left, none);
    assert!(
        moved.x > layer.bounds.x && moved.y > layer.bounds.y,
        "the server keeps the place: {:?} {moved:?}",
        layer.bounds
    );

    rig.act(|app, _, cx| app.minimize_layer_of(&a, cx));
    pump(&mut rig, "the window minimizing", |app| {
        app.active_workspace()
            .is_some_and(|ws| ws.active_tab().visible_layers().count() == 0)
    });
    assert_converged(&mut rig, &home);
    assert_eq!(rig.focused().as_deref(), Some("b"));
    rig.act(|_, window, _| window.refresh());
    let capsule: &'static str =
        Box::leak(format!("floating-capsule-{}", layer.id.0).into_boxed_str());
    let at = rig.cx.debug_bounds(capsule).expect("the capsule").center();
    rig.cx.simulate_click(at, none);
    pump(&mut rig, "the window coming back", |app| {
        app.active_workspace()
            .is_some_and(|ws| ws.active_tab().visible_layers().count() == 1)
    });
    assert_converged(&mut rig, &home);
    assert_eq!(rig.focused().as_deref(), Some("a"));

    rig.act(|app, _, cx| app.toggle_floating_pane(&a, cx));
    pump(&mut rig, "the pane docking", |app| {
        app.active_workspace()
            .is_some_and(|ws| ws.active_tab().floating.is_empty())
    });
    assert_converged(&mut rig, &home);
    assert_eq!(rig.shape(0, 0), "V(0.500 b, 0.500 a)");
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_tab_added_to_a_floating_pane_keeps_the_focus_in_it(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_tab_added_to_a_floating_pane_keeps_the_focus_in_it) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    rig.cx.update(|window, _| window.activate_window());
    rig.act(|_, window, cx| {
        cx.on_focus_lost(window, |app, window, cx| app.handle_focus_lost(window, cx))
            .detach();
    });
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let server = open_alpha(&home);
    attach(&mut rig);
    rig.focus("a");
    split(&mut rig);
    assert_converged(&mut rig, &home);
    let b = rig.pane("b");
    rig.act(|app, _, cx| app.toggle_floating_pane(&b, cx));
    pump(&mut rig, "the pane floating", |app| {
        app.active_workspace()
            .is_some_and(|ws| ws.active_tab().visible_layers().count() == 1)
    });
    assert_converged(&mut rig, &home);
    rig.act(|_, window, _| window.refresh());
    rig.act(|_, window, cx| b.read(cx).focus_handle(cx).focus(window, cx));
    rig.act(|_, window, _| window.refresh());

    rig.act(|_, _, cx| b.update(cx, |_, cx| cx.emit(crate::pane_group::PaneEvent::NewTab)));
    let deadline = Instant::now() + PATIENCE;
    while rig.act(|_, _, cx| b.read(cx).terminals().count()) < 2 {
        assert!(Instant::now() < deadline, "the tab never opened");
        rig.act(|app, _, cx| app.process_layout_client(cx));
        std::thread::sleep(Duration::from_millis(5));
    }
    for _ in 0..3 {
        rig.act(|_, window, _| window.refresh());
        assert_converged(&mut rig, &home);
    }
    assert!(
        rig.act(|_, window, cx| b.read(cx).focus_handle(cx).is_focused(window)),
        "the new tab of the floating pane has the keyboard"
    );
    finish(&mut rig, server);
}

fn leave_no_pane_to_stop(rig: &mut Rig<'_>) {
    rig.act(|app, _, cx| {
        for stand_in in app.attached_terminals(cx) {
            stand_in.update(cx, |view, _| {
                view.terminal.host_link = crate::terminal::host_link::HostLinkState::Unavailable(
                    "no session behind it".into(),
                );
            });
        }
    });
}

fn stop_everything_and_quit(rig: &mut Rig<'_>) {
    rig.act(|app, _, cx| {
        app.cached_config.on_quit = Some(paneflow_config::schema::OnQuit::Stop);
        app.request_quit_checked(cx);
    });
}

fn quit_was_given_up(app: &PaneFlowApp) -> bool {
    app.quit_dialog.is_some() && !app.session_exit_pending
}

fn a_reconnecting_pane_starts_a_server() -> bool {
    use crate::terminal::host_link;
    let target = host_link::host_endpoint().expect("the isolated home");
    let started = std::cell::Cell::new(false);
    let joined = host_link::connect_or(&target, || {
        started.set(true);
        Ok(())
    });
    assert!(joined.is_err(), "no server is left to join");
    started.get()
}

#[gpui::test]
fn pin_quitting_after_stopping_everything_starts_no_server_until_the_quit_ends(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_quitting_after_stopping_everything_starts_no_server_until_the_quit_ends,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let mut server = open_alpha(&home);
    attach(&mut rig);
    leave_no_pane_to_stop(&mut rig);
    let (settings_saved, saving) = smol::channel::bounded::<()>(1);
    rig.act(|app, _, cx| {
        app.quit_choice_write =
            Some(cx.background_spawn(async move { saving.recv().await.is_ok() }));
    });
    stop_everything_and_quit(&mut rig);
    pump(&mut rig, "the quit waiting for its last write", |app| {
        assert!(!quit_was_given_up(app), "the stop failed");
        app.quit_choice_write.is_none()
    });
    server.shut();
    let while_saving = a_reconnecting_pane_starts_a_server();
    settings_saved.send_blocking(()).unwrap();
    rig.cx.run_until_parked();
    let once_quit = a_reconnecting_pane_starts_a_server();
    assert_eq!((while_saving, once_quit), (false, false));
}

#[gpui::test]
fn pin_a_quit_that_could_not_stop_everything_lets_panes_start_a_server_again(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_quit_that_could_not_stop_everything_lets_panes_start_a_server_again,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let mut server = open_alpha(&home);
    attach(&mut rig);
    stop_everything_and_quit(&mut rig);
    pump(
        &mut rig,
        "the unreachable pane failing the stop",
        quit_was_given_up,
    );
    server.shut();
    assert!(a_reconnecting_pane_starts_a_server());
}

struct Drawn;

impl paneflow_serve::surface_types::SurfaceDriver for Drawn {
    fn describe(&self) -> paneflow_api::methods::surface_type::SurfaceType {
        use paneflow_api::methods::surface_type::{SurfaceType, SurfaceVariant};
        SurfaceType {
            name: "roster".into(),
            variants: vec![SurfaceVariant {
                name: "plain".into(),
                variant: "roster.plain".into(),
                ui: vec!["terminal".into()],
                ..SurfaceVariant::default()
            }],
            ..SurfaceType::default()
        }
    }
}

#[gpui::test]
fn pin_a_window_shows_a_surface_the_server_draws_as_a_terminal_and_keeps_its_type(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_window_shows_a_surface_the_server_draws_as_a_terminal_and_keeps_its_type,
    ) {
        return;
    }
    let (home, mut rig) = mount(cx);
    let server = open_alpha(&home);
    server
        .worker
        .as_ref()
        .expect("the worker runs")
        .worker()
        .register_surface_type(Arc::new(Drawn))
        .expect("a drawn type");
    attach(&mut rig);
    let made = call(&home, "surface.create", json!({"variant": "roster"}));
    let surface = paneflow_layout::SurfaceId(made["surface_id"].as_u64().expect("a surface"));
    let made = server_view(&home);
    let session = made
        .state
        .surface(surface)
        .and_then(|drawn| drawn.session().cloned())
        .expect("a session");
    let title = rig.act(|app, _, cx| {
        assert!(app.layout.surface(surface).is_none());
        let titled = json!({"session": session.to_string(), "title": "Roster of 3", "facts": {}});
        app.apply_host_agent_event(&titled, cx);
        app.reconcile_layout(made, cx);
        let Some(crate::pane::PaneSurface::Terminal(view)) = app.layout.surface(surface) else {
            panic!("the drawn surface does not show as a terminal");
        };
        crate::pane::Pane::terminal_surface_title(&view, cx)
    });
    assert_eq!(
        title, "Roster of 3",
        "a title told before the pane shows is not lost"
    );
    split(&mut rig);
    assert_converged(&mut rig, &home);
    let kept = server_view(&home)
        .state
        .surface(surface)
        .expect("the surface stays")
        .definition
        .clone();
    assert_eq!(kept.type_name(), "roster");
    assert_eq!(kept.ui, ["terminal"]);
    assert!(kept.session.is_some());
    finish(&mut rig, server);
}
