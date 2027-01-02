use gpui::TestBackgroundExecutorExt as _;
mod accounts;
mod activity;
mod create_close;
mod groups;
#[cfg(windows)]
mod hidden_shares;
mod ids;
mod key_modes;
mod keyboard_copy;
mod lua;
mod onboarding;
mod ownership;
#[cfg(windows)]
mod pane_restarts;
mod pane_status;
mod parity;
mod prompts;
mod read_scope;
mod rearrange;
mod relaunches;
mod server_restart;
mod server_wait;
mod settings_writes;
mod sidebar;
mod surfaces;
mod tab_hover_card;
mod tab_placement;
mod team_tokens;
mod update_failures;
mod worker;
mod worktree_flows;
mod worktrees;

use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AppContext as _, Context, Entity, Focusable as _, TestAppContext, VisualTestContext, Window,
};
use paneflow_config::schema::{LayoutNode, SessionId, SessionState};
use serde_json::Value;

use crate::PaneFlowApp;
use crate::app::bootstrap::Startup;
use crate::app::fake_host::{FakeHost, HostRequest};
use crate::pane_group::{PaneEvent, PaneGroup};
use crate::terminal::TerminalView;
use crate::terminal::view::DisplayOnlyTerminals;
use crate::workspace::{Workspace, next_workspace_id_in};

const CHILD_ENV: &str = "PANEFLOW_LAYOUT_PINS_CHILD";
const IPC_WAIT: Duration = Duration::from_secs(30);
const PUMP_INTERVAL: Duration = Duration::from_millis(2);

pub(crate) fn isolated_child(home: &std::path::Path, args: &[&str]) -> Command {
    let mut command = Command::new(std::env::current_exe().expect("the test binary"));
    command
        .args(args)
        .env(CHILD_ENV, "1")
        .env(paneflow_home::HOME_ENV, home)
        .env("PANEFLOW_ALLOW_MULTIPLE", "1")
        .env_remove("PANEFLOW_SOCKET_PATH")
        .env_remove("PANEFLOW_SURFACE_ID")
        .env_remove("PANEFLOW_SESSION_ID");
    command
}

pub(crate) fn ran_in_its_own_home<R>(pin: impl FnOnce() -> R) -> bool {
    ran_in_a_home_named("", pin)
}

pub(crate) fn ran_in_a_home_named<R>(folder: &str, pin: impl FnOnce() -> R) -> bool {
    if std::env::var_os(CHILD_ENV).is_some() {
        return false;
    }
    let name = std::any::type_name_of_val(&pin)
        .strip_prefix(concat!(env!("CARGO_CRATE_NAME"), "::"))
        .expect("a pin of this crate");
    let home = tempfile::tempdir().expect("a pin home");
    let home_of_the_pin = home.path().join(folder);
    std::fs::create_dir_all(&home_of_the_pin).expect("the named home");
    let output = isolated_child(&home_of_the_pin, &["--exact", name, "--nocapture"])
        .output()
        .expect("the pin runner starts");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "the layout pin {name} failed: {}\n--- stdout\n{stdout}\n--- stderr\n{stderr}",
        output.status
    );
    true
}

pub(super) fn draw_the_window_controls_in_the_app() -> bool {
    #[cfg(target_os = "linux")]
    crate::window_chrome::csd::override_decorations_for_test(Some(gpui::Decorations::Client {
        tiling: gpui::Tiling::tiled(),
    }));
    !cfg!(target_os = "macos")
}

fn put_the_tabs_in_a_classic_sidebar() {
    let path = paneflow_config::loader::config_path().expect("a config path");
    if path.exists() {
        return;
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).expect("the config directory");
    }
    let layout = serde_json::json!({ "interface_style": "classic", "tab_placement": "left" });
    std::fs::write(path, layout.to_string()).expect("the config is written");
}

pub(super) fn forget_the_previous_pin() {
    assert_isolated_home();
    put_the_tabs_in_a_classic_sidebar();
    #[cfg(target_os = "linux")]
    crate::window_chrome::csd::override_decorations_for_test(None);
    crate::layout_ids::restart_below_the_placeholders();
    crate::window_state::record_sidebar(None, false);
    if let Some(ledger) = paneflow_home::kept_worktrees_path() {
        let _ = std::fs::remove_file(ledger);
    }
    if let Some(seen) = paneflow_home::seen_records_path() {
        let _ = std::fs::remove_file(seen);
    }
    let Some(session) = paneflow_config::loader::session_path() else {
        return;
    };
    let _ = std::fs::remove_file(paneflow_config::session_file::pending_session_path(
        &session,
    ));
    let _ = std::fs::remove_file(&session);
    let database = session.with_file_name("state.db");
    let _ = std::fs::remove_file(database.with_extension("db-wal"));
    let _ = std::fs::remove_file(database);
}

pub(super) fn perform(
    cx: &mut VisualTestContext,
    action: &str,
    args: Value,
) -> Result<Value, String> {
    let (sent, answered) = std::sync::mpsc::channel();
    let payload = serde_json::json!({"action": action, "args": args});
    std::thread::spawn(move || {
        let _ = sent.send(crate::control_link::perform(&payload));
    });
    let deadline = Instant::now() + IPC_WAIT;
    loop {
        cx.run_until_parked_with_frame();
        if let Ok(answer) = answered.try_recv() {
            cx.run_until_parked_with_frame();
            return answer;
        }
        assert!(
            Instant::now() < deadline,
            "client.perform {action} never answered"
        );
        std::thread::sleep(PUMP_INTERVAL);
    }
}

pub(crate) fn assert_isolated_home() {
    assert_eq!(
        std::env::var(CHILD_ENV).as_deref(),
        Ok("1"),
        "this test runs only in an isolated home"
    );
}

pub(crate) struct Rig {
    pub(crate) cx: VisualTestContext,
    pub(crate) app: Entity<PaneFlowApp>,
    host: FakeHost,
    names: Vec<(SessionId, String)>,
    log: Vec<HostRequest>,
}

impl Rig {
    pub(crate) fn mount(cx: &mut TestAppContext) -> Self {
        forget_the_previous_pin();
        let mut rig = Self::mount_with(cx, FakeHost::default(), Startup::Conformance);
        rig.log.clear();
        rig
    }

    pub(super) fn mount_rendered(cx: &mut TestAppContext) -> Self {
        forget_the_previous_pin();
        Self::mount_window(cx, FakeHost::default(), Startup::Conformance, true)
    }

    pub(super) fn mount_with_the_default_layout(cx: &mut TestAppContext) -> Self {
        forget_the_previous_pin();
        let path = paneflow_config::loader::config_path().expect("a config path");
        std::fs::remove_file(path).expect("the config is removed");
        Self::mount_window(cx, FakeHost::default(), Startup::Conformance, true)
    }

    fn mount_with(cx: &mut TestAppContext, host: FakeHost, startup: Startup) -> Self {
        Self::mount_window(cx, host, startup, false)
    }

    fn mount_window(
        cx: &mut TestAppContext,
        host: FakeHost,
        startup: Startup,
        render: bool,
    ) -> Self {
        assert_isolated_home();
        cx.executor().allow_parking();
        cx.update(|cx| {
            cx.set_global(DisplayOnlyTerminals);
            cx.set_global(host.clone());
        });
        let (app, cx) = if render {
            cx.add_window_view(|_, cx| PaneFlowApp::start(startup, cx))
        } else {
            let mut cx = cx.add_empty_window();
            (cx.new(|cx| PaneFlowApp::start(startup, cx)), cx)
        };
        cx.run_until_parked_with_frame();
        let mut rig = Self {
            cx,
            app,
            host,
            names: Vec::new(),
            log: Vec::new(),
        };
        rig.sync();
        rig
    }

    pub(super) fn mount_restored(
        cx: &mut TestAppContext,
        state: &SessionState,
        names: Vec<(SessionId, String)>,
    ) -> Self {
        Self::mount_restored_on(cx, state, names, FakeHost::default())
    }

    pub(super) fn mount_restored_with_seen(
        cx: &mut TestAppContext,
        state: &SessionState,
        names: Vec<(SessionId, String)>,
        seen: &[u8],
    ) -> Self {
        Self::mount_restored_from(cx, state, names, FakeHost::default(), Some(seen), false)
    }

    pub(super) fn mount_restored_on(
        cx: &mut TestAppContext,
        state: &SessionState,
        names: Vec<(SessionId, String)>,
        host: FakeHost,
    ) -> Self {
        Self::mount_restored_from(cx, state, names, host, None, false)
    }

    pub(super) fn mount_restored_rendered(cx: &mut TestAppContext, state: &SessionState) -> Self {
        Self::mount_restored_from(cx, state, Vec::new(), FakeHost::default(), None, true)
    }

    fn mount_restored_from(
        cx: &mut TestAppContext,
        state: &SessionState,
        names: Vec<(SessionId, String)>,
        host: FakeHost,
        seen: Option<&[u8]>,
        render: bool,
    ) -> Self {
        forget_the_previous_pin();
        if let Some(seen) = seen {
            let path = paneflow_home::seen_records_path().expect("a seen records path");
            std::fs::write(path, seen).expect("the seen records file is written");
        }
        let mut rig = Self::mount_window(cx, host, Startup::Conformance, render);
        let mut state = state.clone();
        paneflow_config::schema::settle_tab_names(
            &mut state,
            paneflow_agent_config::is_runtime_label,
        );
        let loaded = paneflow_layout::load(&state).model;
        rig.act(|app, _, cx| {
            crate::layout_ids::claim(loaded.next_id().saturating_sub(1));
            app.open_layout_for_test(loaded.snapshot(), cx);
        });
        rig.names = names;
        rig.sync();
        rig.log.clear();
        rig
    }

    pub(super) fn mount_restored_beside<S>(
        cx: &mut TestAppContext,
        state: &SessionState,
        names: Vec<(SessionId, String)>,
        host: FakeHost,
        server: impl FnOnce() -> S,
    ) -> (Self, S) {
        forget_the_previous_pin();
        let path = paneflow_config::loader::session_path().expect("a session path");
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).expect("the session directory");
        }
        std::fs::write(&path, serde_json::to_vec(state).expect("a session file"))
            .expect("the session file is written");
        let started = server();
        let mut rig = Self::mount_with(cx, host, Startup::ConformanceWithServer);
        if !names.is_empty() {
            rig.names = names;
        }
        rig.sync();
        (rig, started)
    }

    pub(super) fn session_of(&self, name: &str) -> SessionId {
        self.session_named(name)
    }

    pub(super) fn names(&self) -> Vec<(SessionId, String)> {
        self.names.clone()
    }

    pub(super) fn model_surface_ids(&mut self) -> Vec<u64> {
        self.cx.update(|_, cx| {
            let state = self.app.read(cx).layout.model().state();
            let mut ids: Vec<u64> = state
                .workspaces
                .iter()
                .flat_map(|ws| ws.tabs.iter())
                .filter_map(|tab| tab.root.as_ref())
                .flat_map(paneflow_layout::Node::slots)
                .flat_map(|slot| slot.surfaces().map(|surface| surface.id.0))
                .collect();
            ids.sort_unstable();
            ids
        })
    }

    pub(super) fn listed_surface_ids(&mut self) -> Vec<u64> {
        let mut ids: Vec<u64> = self.act(|app, _, cx| {
            app.collect_surface_meta(cx)
                .into_iter()
                .map(|surface| surface.surface_id)
                .collect()
        });
        ids.sort_unstable();
        ids
    }

    pub(crate) fn workspace(&mut self, title: &str) -> usize {
        let idx = self.act(|app, _, cx| {
            let ws_id = next_workspace_id_in(None);
            let terminal = cx.new(|cx| TerminalView::new(ws_id, cx));
            let pane = app.create_pane(terminal, ws_id, cx);
            let idx = app.add_workspace_in(Workspace::with_id(ws_id, title, pane), None, cx);
            app.active_idx = idx;
            idx
        });
        self.sync();
        idx
    }

    pub(super) fn programs_spawned_during(&mut self, act: impl FnOnce(&mut Self)) -> Vec<String> {
        let before = paneflow_process::spawned_programs().len();
        act(self);
        paneflow_process::spawned_programs().split_off(before)
    }

    pub(super) fn act<R>(
        &mut self,
        f: impl FnOnce(&mut PaneFlowApp, &mut Window, &mut Context<PaneFlowApp>) -> R,
    ) -> R {
        let app = self.app.clone();
        let result = self.cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.settle_layout_focus(window, cx);
                f(app, window, cx)
            })
        });
        self.cx.run_until_parked_with_frame();
        if !self.has_quit() {
            self.sync();
        }
        result
    }

    pub(super) fn on_the_app<R>(
        &self,
        f: impl FnOnce(&mut PaneFlowApp, &mut Context<PaneFlowApp>) -> R,
    ) -> R {
        TestAppContext::update(&self.cx, |cx| self.app.update(cx, f))
    }

    pub(super) fn has_quit(&self) -> bool {
        self.cx.windows().is_empty()
    }

    pub(super) fn shut_the_app_down(&mut self) {
        TestAppContext::update(&self.cx, gpui::App::shutdown);
    }

    pub(super) fn emit(&mut self, pane: &str, event: PaneEvent) {
        let pane = self.pane(pane);
        self.cx
            .update(|_, cx| pane.update(cx, |_, cx| cx.emit(event)));
        self.cx.run_until_parked_with_frame();
        self.sync();
    }

    pub(super) fn rename_surface_from_the_server(&mut self, name: &str, new_name: Option<&str>) {
        let surface = paneflow_layout::SurfaceId(self.surface_id(name));
        let name = new_name.map(str::to_string);
        self.act(|app, _, cx| {
            let mut server = app.layout.model().clone();
            server
                .apply(paneflow_layout::Op::RenameSurface { surface, name }, 0)
                .expect("the server renames the surface");
            app.reconcile_layout(server.snapshot(), cx);
        });
    }

    pub(super) fn perform(&mut self, action: &str, args: Value) -> Result<Value, String> {
        let answer = perform(&mut self.cx, action, args);
        self.sync();
        answer
    }

    fn settle_pending_focus(&mut self) {
        let app = self.app.clone();
        self.cx.update(|window, cx| {
            let pending = app.update(cx, |app, _| app.pending_pane_focus.take());
            if let Some(pane) = pending {
                pane.read(cx).focus_handle(cx).focus(window, cx);
            }
        });
        self.cx.run_until_parked_with_frame();
    }

    fn sync(&mut self) {
        self.settle_pending_focus();
        for request in self.host.take() {
            if matches!(
                request,
                HostRequest::Create { .. } | HostRequest::Reattach { .. }
            ) && self.name_of(request.session()).is_none()
            {
                let name = ((b'a' + self.names.len() as u8 % 26) as char).to_string();
                self.names.push((request.session().clone(), name));
            }
            self.log.push(request);
        }
    }

    fn name_of(&self, session: &SessionId) -> Option<&str> {
        self.names
            .iter()
            .find(|(known, _)| known == session)
            .map(|(_, name)| name.as_str())
    }

    fn named(&self, session: &SessionId) -> String {
        self.name_of(session)
            .map_or_else(|| format!("?{session}"), str::to_string)
    }

    fn session_named(&self, name: &str) -> SessionId {
        self.names
            .iter()
            .find(|(_, known)| known == name)
            .map(|(session, _)| session.clone())
            .unwrap_or_else(|| panic!("no surface is named {name}"))
    }

    pub(super) fn terminal(&mut self, name: &str) -> Entity<TerminalView> {
        let session = self.session_named(name);
        self.cx.update(|_, cx| {
            let app = self.app.read(cx);
            crate::workspace::panes_across(&app.workspaces)
                .iter()
                .flat_map(|pane| pane.read(cx).terminals().cloned().collect::<Vec<_>>())
                .find(|terminal| terminal.read(cx).terminal.session_id == session)
                .unwrap_or_else(|| panic!("surface {name} is not in the layout"))
        })
    }

    pub(super) fn pane(&mut self, name: &str) -> Entity<PaneGroup> {
        let terminal = self.terminal(name);
        self.cx.update(|_, cx| {
            let app = self.app.read(cx);
            crate::workspace::panes_across(&app.workspaces)
                .into_iter()
                .find(|pane| pane.read(cx).contains_terminal(&terminal))
                .unwrap_or_else(|| panic!("surface {name} has no pane"))
        })
    }

    pub(super) fn surface_id(&mut self, name: &str) -> u64 {
        let terminal = self.terminal(name);
        self.cx.read(|cx| terminal.read(cx).surface_id())
    }

    pub(super) fn drag_surface_id(&mut self, name: &str) -> u64 {
        self.terminal(name).entity_id().as_u64()
    }

    pub(super) fn pane_id(&mut self, name: &str) -> u64 {
        self.pane(name).entity_id().as_u64()
    }

    pub(crate) fn focus(&mut self, name: &str) {
        let pane = self.pane(name);
        let app = self.app.clone();
        self.cx.update(|window, cx| {
            app.update(cx, |app, cx| app.settle_layout_focus(window, cx));
            let handle = pane.read(cx).focus_handle(cx);
            handle.focus(window, cx);
        });
        self.cx.run_until_parked_with_frame();
    }

    pub(super) fn focused(&mut self) -> Option<String> {
        let focused = self.cx.update(|window, cx| {
            let app = self.app.read(cx);
            crate::workspace::panes_across(&app.workspaces)
                .into_iter()
                .find(|pane| pane.read(cx).focus_handle(cx).is_focused(window))
                .and_then(|pane| pane.read(cx).active_terminal_opt().cloned())
                .map(|terminal| terminal.read(cx).terminal.session_id.clone())
        });
        focused.map(|session| self.named(&session))
    }

    pub(super) fn state(&mut self) -> SessionState {
        self.cx
            .update(|_, cx| self.app.read(cx).build_session_state(cx))
    }

    pub(super) fn shape(&mut self, ws: usize, tab: usize) -> String {
        let state = self.state();
        let Some(tab) = state.workspaces.get(ws).and_then(|ws| ws.tabs.get(tab)) else {
            return "no tab".to_string();
        };
        match &tab.layout {
            Some(layout) => self.render(layout),
            None => "empty".to_string(),
        }
    }

    pub(super) fn tabs(&mut self, ws: usize) -> Vec<String> {
        let state = self.state();
        let Some(ws) = state.workspaces.get(ws) else {
            return Vec::new();
        };
        ws.tabs
            .iter()
            .enumerate()
            .map(|(idx, tab)| {
                let marker = if idx == ws.active_tab { "*" } else { "" };
                let layout = tab
                    .layout
                    .as_ref()
                    .map_or_else(|| "empty".to_string(), |layout| self.render(layout));
                format!("{marker}{}={layout}", tab.title)
            })
            .collect()
    }

    pub(super) fn workspaces(&mut self) -> Vec<String> {
        let state = self.state();
        state
            .workspaces
            .iter()
            .enumerate()
            .map(|(idx, ws)| {
                let marker = if idx == state.active_workspace {
                    "*"
                } else {
                    ""
                };
                format!("{marker}{}", ws.title)
            })
            .collect()
    }

    fn render(&self, node: &LayoutNode) -> String {
        match node {
            LayoutNode::Pane { surfaces } => {
                let names: Vec<String> = surfaces
                    .iter()
                    .map(|surface| {
                        let name = surface.session.as_ref().map_or_else(
                            || {
                                surface
                                    .path
                                    .clone()
                                    .unwrap_or_else(|| "unbound".to_string())
                            },
                            |session| self.named(session),
                        );
                        if surfaces.len() > 1 && surface.focus == Some(true) {
                            format!("{name}*")
                        } else {
                            name
                        }
                    })
                    .collect();
                names.join("+")
            }
            LayoutNode::Split {
                direction,
                children,
                ..
            } => {
                let letter = if direction == "vertical" { "V" } else { "H" };
                let ratios = node.resolved_ratios();
                let parts: Vec<String> = children
                    .iter()
                    .zip(ratios)
                    .map(|(child, ratio)| format!("{ratio:.3} {}", self.render(child)))
                    .collect();
                format!("{letter}({})", parts.join(", "))
            }
        }
    }

    pub(super) fn revision(&mut self) -> u64 {
        self.cx
            .update(|_, cx| self.app.read(cx).layout.model().revision())
    }

    pub(super) fn model_shape(&mut self) -> String {
        let node = self.cx.update(|_, cx| {
            let state = self.app.read(cx).layout.model().state();
            state
                .workspaces
                .get(state.active_workspace)
                .and_then(|ws| ws.tabs.get(ws.active_tab))
                .and_then(|tab| tab.root.as_ref())
                .map(paneflow_layout::export_node)
        });
        node.map_or_else(|| "empty".to_string(), |node| self.render(&node))
    }

    pub(super) fn drag_divider(&mut self, path: &[usize], before: f32, after: f32) -> usize {
        let path = path.to_vec();
        self.cx.update(|_, cx| {
            let app = self.app.read(cx);
            let mut node = app
                .active_workspace()
                .and_then(|ws| ws.active_tab().root.as_ref())
                .expect("the active tab has a layout");
            for idx in path {
                let crate::layout::LayoutTree::Container { children, .. } = node else {
                    panic!("the divider path leaves the splits");
                };
                node = &children[idx].node;
            }
            let crate::layout::LayoutTree::Container { children, drag, .. } = node else {
                panic!("the divider path does not end on a split");
            };
            drag.set(Some(crate::layout::DragState {
                divider_idx: 0,
                start_pos: 0.0,
                start_ratio_before: children[0].ratio.get(),
                start_ratio_after: children[1].ratio.get(),
                claimed: false,
            }));
            children[0].ratio.set(before);
            children[1].ratio.set(after);
            Rc::as_ptr(drag) as usize
        })
    }

    pub(super) fn release_divider(&mut self, split: usize) {
        self.act(|app, _, cx| {
            let dragged = app.workspaces.iter().find_map(|ws| {
                ws.tabs()
                    .iter()
                    .filter_map(|tab| tab.root.as_ref())
                    .find_map(|root| root.drag_cell(split))
            });
            if let Some(drag) = dragged {
                drag.set(None);
            }
            app.divider_drag_ended(split, cx);
        });
    }

    pub(super) fn requests(&mut self) -> Vec<String> {
        self.sync();
        let log = std::mem::take(&mut self.log);
        log.iter()
            .map(|request| {
                let name = self.named(request.session());
                match request {
                    HostRequest::Create { .. } => format!("create {name}"),
                    HostRequest::Reattach { .. } => format!("reattach {name}"),
                    HostRequest::Hold { .. } => format!("hold {name}"),
                    HostRequest::Stop { .. } => format!("stop {name}"),
                    HostRequest::Assign { .. } => format!("assign {name}"),
                }
            })
            .collect()
    }

    pub(super) fn toasts(&mut self) -> Vec<String> {
        self.cx.update(|_, cx| {
            let app = self.app.read(cx);
            app.toast
                .iter()
                .chain(app.toast_queue.iter())
                .map(|toast| toast.message.clone())
                .collect()
        })
    }

    pub(super) fn expire_holds(&mut self) {
        self.act(|app, _, cx| {
            app.expire_closed_sessions_at(
                Instant::now() + Duration::from_millis(crate::CLOSED_SESSION_GRACE_MS + 1),
                cx,
            )
        });
    }
}
