use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gpui::{EntityId, TestAppContext, VisualTestContext};
use paneflow_api::methods::hosts::{Host, HostList};
use paneflow_config::schema::TabPlacement;
use paneflow_wire::SilenceLimits;
use serde_json::{Value, json};

use super::*;
use crate::app::bootstrap::Startup;
use crate::app::fake_host::FakeHost;
use crate::app::layout_pins::ran_in_its_own_home;
use crate::terminal::host_link::{HostLinkEndKind, HostLinkState};
use crate::terminal::view::DisplayOnlyTerminals;
use crate::test_server::{Relay, TestServer, call, listen_until_a_line_comes};
use crate::workspace::{Workspace as Local, next_workspace_id_in};

mod detached;
mod drags;
mod files;
mod forwards;
mod grid;
mod links;
mod pages;
mod tabs;

const PATIENCE: Duration = Duration::from_secs(60);
const TYPED: &str = "=";
const LAB: &str = "lab";

struct Lab {
    cx: VisualTestContext,
    app: Entity<PaneFlowApp>,
    home: tempfile::TempDir,
    server: Option<TestServer>,
    relay: Arc<Relay>,
    workspace: u64,
}

impl Lab {
    fn open(cx: &mut TestAppContext) -> Self {
        Self::open_with(cx, SilenceLimits::default())
    }

    fn open_with(cx: &mut TestAppContext, limits: SilenceLimits) -> Self {
        cx.executor().allow_parking();
        cx.update(crate::keybindings::register_editing_keys);
        cx.update(|cx| {
            cx.set_global(DisplayOnlyTerminals);
            cx.set_global(FakeHost::default());
        });
        let (app, mut cx) =
            cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
        cx.run_until_parked_with_frame();
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.cached_config.tab_placement = Some(TabPlacement::Left);
                let id = next_workspace_id_in(None);
                let terminal = cx.new(|cx| TerminalView::new(id, cx));
                let pane = app.create_pane(terminal, id, cx);
                let at = app.add_workspace_in(Local::with_id(id, "alpha", pane), None, cx);
                app.select_workspace_through_model(at, cx);
                app.focus_active_pane(window, cx);
            });
            window.activate_window();
        });
        cx.run_until_parked_with_frame();

        let home = tempfile::tempdir().unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        std::fs::write(
            home.path().join("paneflow.json"),
            json!({"default_shell": shell, "shell_integration": false}).to_string(),
        )
        .unwrap();
        let server = TestServer::start(home.path());
        call(
            &server.endpoint,
            "workspace.create",
            json!({"name": "Far", "cwd": home.path()}),
            PATIENCE,
        );
        let relay = Arc::new(Relay::default());
        let (network, far) = (Arc::clone(&relay), server.endpoint.clone());
        app.update(&mut cx, |app, _| {
            let wake = app.app_wake.clone();
            app.remote_hosts.replace(HostList {
                hosts: vec![Host {
                    id: LAB.into(),
                    label: "Lab".into(),
                    endpoints: vec!["ssh://lab".into()],
                    ..Default::default()
                }],
                hash: String::new(),
                ..Default::default()
            });
            app.remote_hosts.toggle_with(LAB, wake, move |_, open| {
                open(network.to(LAB, &far, limits))
            });
        });
        let mut lab = Self {
            cx,
            app,
            home,
            server: Some(server),
            relay,
            workspace: 0,
        };
        lab.pump("the remote workspace", |app, _| {
            let sync = &app.remote_hosts.hosts[0].sync;
            sync.is_settled()
                && sync
                    .views
                    .values()
                    .any(|view| view.tabs[0].panes[0].surface.session.is_some())
        });
        lab.workspace = lab.app.update(&mut lab.cx, |app, cx| {
            let id = app.remote_hosts.hosts[0].rows()[0].workspace_id;
            app.remote_hosts.select(LAB, id);
            cx.notify();
            id
        });
        lab.wait_for_panes(1);
        let first = lab.shown_panes()[0];
        lab.at_the_server(json!({
            "op": "split", "target": first, "direction": "vertical", "edge": "after",
            "focus": false, "pane": serde_json::to_value(terminal_pane(
                PLACEHOLDER_FLOOR, PLACEHOLDER_FLOOR + 1)).unwrap(),
        }));
        lab.wait_for_panes(2);
        lab.pump("the first pane focused", |app, _| {
            app.remote_hosts.hosts[0].sync.is_settled()
        });
        assert_eq!(lab.pane_with_the_focus(), Some(first));
        lab
    }

    fn pump(&mut self, what: &str, done: impl Fn(&PaneFlowApp, &gpui::App) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            self.app.update(&mut self.cx, |app, cx| {
                app.process_layout_client(cx);
                cx.notify();
            });
            self.cx.run_until_parked_with_frame();
            let app = self.app.clone();
            if self.cx.update(|_, cx| done(app.read(cx), cx)) {
                return;
            }
            assert!(Instant::now() < deadline, "{what} never happened");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn pump_a_moment(&mut self) {
        for _ in 0..50 {
            self.pump("a quiet moment", |_, _| true);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_for_panes(&mut self, count: usize) {
        self.pump("every remote pane attached", |app, cx| {
            let host = &app.remote_hosts.hosts[0];
            !host.reconnecting()
                && host.page.terminals.len() == count
                && host
                    .page
                    .terminals
                    .values()
                    .all(|(_, view)| view.read(cx).terminal.host_link == HostLinkState::Attached)
        });
    }

    fn read<R>(&mut self, read: impl FnOnce(&Page, &Window, &gpui::App) -> R) -> R {
        let app = self.app.clone();
        self.cx
            .update(|window, cx| read(&app.read(cx).remote_hosts.hosts[0].page, window, cx))
    }

    fn shown_panes(&mut self) -> Vec<u64> {
        self.read(|page, _, _| {
            let ws = &page.workspace.as_ref().unwrap().1;
            let root = ws.active_tab().unwrap().root.as_ref().unwrap();
            root.slots().iter().map(|slot| slot.id.0).collect()
        })
    }

    fn surface_of(&mut self, pane: u64) -> u64 {
        self.read(|page, _, _| {
            let ws = &page.workspace.as_ref().unwrap().1;
            let root = ws.active_tab().unwrap().root.as_ref().unwrap();
            root.slot(SlotId(pane))
                .unwrap()
                .active_surface()
                .unwrap()
                .id
                .0
        })
    }

    fn terminal_of(&mut self, pane: u64) -> Entity<TerminalView> {
        self.read(|page, _, _| {
            let ws = &page.workspace.as_ref().unwrap().1;
            let root = ws.active_tab().unwrap().root.as_ref().unwrap();
            let surface = root.slot(SlotId(pane)).unwrap().active_surface().unwrap();
            page.terminals[&surface.id].1.clone()
        })
    }

    fn views(&mut self) -> Vec<EntityId> {
        self.shown_panes()
            .into_iter()
            .map(|pane| self.terminal_of(pane).entity_id())
            .collect()
    }

    fn pane_with_the_focus(&mut self) -> Option<u64> {
        self.shown_panes().into_iter().find(|pane| {
            let terminal = self.terminal_of(*pane);
            self.cx
                .update(|window, cx| terminal.read(cx).focus_handle(cx).is_focused(window))
        })
    }

    fn pane_of_the_shortcuts(&mut self) -> Option<u64> {
        self.read(|page, _, _| {
            let ws = &page.workspace.as_ref()?.1;
            Some(ws.active_tab()?.focused?.0)
        })
    }

    fn click_into(&mut self, pane: u64) {
        let terminal = self.terminal_of(pane);
        self.cx
            .update(|window, cx| window.focus(&terminal.read(cx).focus_handle(cx), cx));
        self.cx.run_until_parked_with_frame();
    }

    fn open_the_palette(&mut self) -> gpui::FocusHandle {
        let app = self.app.clone();
        self.cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_command_palette(window, cx));
        });
        self.cx.run_until_parked_with_frame();
        assert_eq!(self.pane_with_the_focus(), None);
        self.focused().expect("the palette has the focus")
    }

    fn focused(&mut self) -> Option<gpui::FocusHandle> {
        self.cx.update(|window, cx| window.focused(cx))
    }

    fn type_text(&mut self, text: &str) {
        for ch in text.chars() {
            let key = match ch {
                ' ' => "space".to_owned(),
                '\n' => "enter".to_owned(),
                ch => ch.to_string(),
            };
            self.cx.simulate_keystrokes(&key);
        }
    }

    fn stop_typing_for_a_while(&mut self) {
        std::thread::sleep(Duration::from_millis(1100));
        self.cx.run_until_parked_with_frame();
    }

    fn one_step(&mut self) {
        self.pump("one step", |_, _| true);
        std::thread::sleep(Duration::from_millis(15));
    }

    fn text_of(&mut self, pane: u64) -> String {
        let terminal = self.terminal_of(pane);
        self.cx
            .update(|_, cx| terminal.read(cx).all_text_for_test())
            .unwrap_or_default()
    }

    fn run_in(&mut self, pane: u64, marker: &str) {
        self.type_text(&format!("echo {marker}\n"));
        let deadline = Instant::now() + PATIENCE;
        while self.text_of(pane).matches(marker).count() < 2 {
            assert!(
                Instant::now() < deadline,
                "{marker} never ran: {}",
                self.text_of(pane)
            );
            self.pump_a_moment();
        }
    }

    fn at_the_server(&mut self, op: Value) {
        call(
            &self.server.as_ref().unwrap().endpoint,
            "layout.apply",
            json!({"ops": [op]}),
            PATIENCE,
        );
    }

    fn grid_of(&mut self, terminal: &Entity<TerminalView>) -> (usize, usize) {
        let grid = self
            .cx
            .update(|_, cx| terminal.read(cx).terminal.session_backend().grid_metrics());
        (grid.columns, grid.screen_lines)
    }

    fn onlooker_of(&mut self, pane: u64) -> (Entity<TerminalView>, paneflow_wire::link::Link) {
        let session = self.session_of(pane);
        let link = paneflow_wire::link::Link::open(
            &*self.server.as_ref().unwrap().endpoint,
            paneflow_wire::link::LinkHello::new("app", "paneflow-test", "test"),
            |_, _| {},
        )
        .unwrap();
        let workspace = self.workspace;
        let onlooker = self.cx.update(|_, cx| {
            cx.new(|cx| {
                TerminalView::attach_existing(
                    workspace,
                    None,
                    None,
                    session,
                    Some((0, link.clone())),
                    cx,
                )
            })
        });
        self.pump("an onlooker attached", |_, cx| {
            onlooker.read(cx).terminal.host_link == HostLinkState::Attached
        });
        (onlooker, link)
    }

    fn session_of(&mut self, pane: u64) -> SessionId {
        let terminal = self.terminal_of(pane);
        self.cx
            .update(|_, cx| terminal.read(cx).terminal.session_id.clone())
    }

    fn end_the_program_of(&self, session: &SessionId) {
        let server = self.server.as_ref().unwrap();
        let killed = if cfg!(windows) {
            "exit -1073741510\r"
        } else {
            "kill -9 $$\r"
        };
        server
            .host()
            .input(session, None, killed.into())
            .expect("the program reads");
        let deadline = Instant::now() + PATIENCE;
        while server.host().inspect(session).unwrap().live {
            assert!(Instant::now() < deadline, "the program never ended");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn end_and_restart_the_program_of(&mut self, session: &SessionId) {
        self.end_the_program_of(session);
        call(
            &self.server.as_ref().unwrap().endpoint,
            "session.restart",
            json!({"session": session}),
            PATIENCE,
        );
    }

    fn announce_beside(&mut self, target: u64, session: &SessionId) -> u64 {
        let before = self.shown_panes();
        self.at_the_server(json!({
            "op": "split", "target": target, "direction": "horizontal", "edge": "after",
            "focus": false, "pane": {"id": PLACEHOLDER_FLOOR, "active": 0, "surfaces": [{
                "id": PLACEHOLDER_FLOOR + 1,
                "definition": {"surface_type": "terminal", "session": session},
            }]},
        }));
        self.pump("the announced pane is shown", |app, _| {
            app.remote_hosts.hosts[0].page.terminals.len() == before.len() + 1
        });
        self.shown_panes()
            .into_iter()
            .find(|pane| !before.contains(pane))
            .unwrap()
    }

    fn start_the_program_of(&self, session: &SessionId) {
        self.server
            .as_ref()
            .unwrap()
            .host()
            .create(paneflow_host::CreateSession {
                session: Some(session.clone()),
                shell: Some(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.into()),
                cwd: Some(self.home.path().display().to_string()),
                ..Default::default()
            })
            .unwrap();
    }

    fn wait_for_the_end_of(&mut self, pane: u64) {
        let terminal = self.terminal_of(pane);
        self.pump("the pane shows its session as ended", |_, cx| {
            matches!(&terminal.read(cx).terminal.host_link, HostLinkState::Ended(end)
                if end.kind == HostLinkEndKind::Missing)
        });
    }

    fn cut_the_control_link(&mut self) {
        self.relay.offline.store(true, Ordering::Release);
        self.app
            .read_with(&self.cx, |app, _| app.remote_hosts.drop_link_for_test(LAB));
        self.pump("the host reconnecting", |app, _| {
            app.remote_hosts.hosts[0].reconnecting()
        });
    }

    fn come_back(&mut self) {
        self.relay.offline.store(false, Ordering::Release);
        self.pump("the host live again", |app, _| {
            app.remote_hosts.hosts[0].sync.is_settled()
        });
    }

    fn print_at_the_server(&self, session: &SessionId, marker: &str) {
        self.server
            .as_ref()
            .unwrap()
            .host()
            .input(session, None, format!("echo {marker}\r").into())
            .expect("the program reads");
    }

    fn wait_for_the_output(&mut self, pane: u64, marker: &str) {
        let terminal = self.terminal_of(pane);
        self.pump("the output of the program", |_, cx| {
            let text = terminal.read(cx).all_text_for_test().unwrap_or_default();
            text.matches(marker).count() >= 2
        });
    }

    fn wait_for_a_reconnecting_pane(&mut self, pane: u64) {
        let terminal = self.terminal_of(pane);
        self.pump("the silent pane shown as reconnecting", |_, cx| {
            terminal.read(cx).terminal.host_link == HostLinkState::Reconnecting
        });
    }

    fn panes_seen_reconnecting(&mut self, panes: &[u64]) -> Rc<RefCell<HashSet<u64>>> {
        let seen = Rc::new(RefCell::new(HashSet::new()));
        for pane in panes.iter().copied() {
            let terminal = self.terminal_of(pane);
            let seen = Rc::clone(&seen);
            self.cx.update(|_, cx| {
                cx.observe(&terminal, move |terminal, cx| {
                    if terminal.read(cx).terminal.host_link == HostLinkState::Reconnecting {
                        seen.borrow_mut().insert(pane);
                    }
                })
                .detach();
            });
        }
        seen
    }

    fn leave(mut self) {
        self.app.update(&mut self.cx, |app, _| {
            app.remote_hosts.replace(HostList::default())
        });
        self.cx.run_until_parked_with_frame();
    }
}

#[gpui::test]
fn a_port_opened_on_the_server_shows_under_its_workspace_and_survives_a_cut(
    cx: &mut TestAppContext,
) {
    if ran_in_its_own_home(a_port_opened_on_the_server_shows_under_its_workspace_and_survives_a_cut)
    {
        return;
    }
    let mut lab = Lab::open(cx);
    let pane = lab.shown_panes()[0];
    let session = lab.session_of(pane);
    let workspace = lab.workspace;
    let line = move |app: &PaneFlowApp| app.remote_hosts.hosts[0].ports_line(workspace);
    let say = |lab: &Lab, text: String| {
        let host = lab.server.as_ref().unwrap().host();
        host.input(&session, None, text.into())
            .expect("the program reads");
    };
    assert_eq!(lab.app.read_with(&lab.cx, |app, _| line(app)), None);

    say(&lab, listen_until_a_line_comes());
    lab.pump("the port under its workspace", |app, _| line(app).is_some());
    let shown = lab.app.read_with(&lab.cx, |app, _| line(app)).unwrap();
    let program = std::env::current_exe().unwrap();
    let program = program.file_stem().unwrap().to_str().unwrap();
    assert!(shown.starts_with(&format!("{program} :")), "{shown}");

    lab.cut_the_control_link();
    lab.come_back();
    lab.pump("the port after the cut", |app, _| {
        line(app).as_ref() == Some(&shown)
    });

    say(&lab, "\r".into());
    lab.pump("the closed port gone", |app, _| line(app).is_none());
    lab.leave();
}

#[gpui::test]
fn a_control_cut_leaves_the_focus_the_panes_and_their_streams_alone(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_control_cut_leaves_the_focus_the_panes_and_their_streams_alone) {
        return;
    }
    let mut lab = Lab::open(cx);
    let pane = lab.pane_with_the_focus().unwrap();
    lab.run_in(pane, "before");
    let terminal = lab.terminal_of(pane);
    terminal.update(&mut lab.cx, |view, _| view.hold_a_selection_for_test());
    let views = lab.views();
    let palette = lab.open_the_palette();
    let dialed = lab.relay.dialed.load(Ordering::Acquire);

    lab.cut_the_control_link();
    assert_eq!(lab.focused(), Some(palette.clone()));
    lab.come_back();
    lab.wait_for_panes(2);
    lab.type_text("palette");
    lab.pump_a_moment();

    assert_eq!(
        lab.focused(),
        Some(palette),
        "the returning link took the focus from the palette"
    );
    assert!(
        !lab.text_of(pane).contains("palette"),
        "text typed in the palette reached the remote shell"
    );
    assert_eq!(lab.views(), views, "the panes were replaced");
    assert!(
        lab.cx
            .update(|_, cx| terminal.read(cx).holds_a_selection_for_test()),
        "the selection was lost"
    );
    assert_eq!(
        lab.relay.dialed.load(Ordering::Acquire) - dialed,
        1,
        "only the control link is dialed again"
    );

    let app = lab.app.clone();
    lab.cx.update(|window, cx| {
        app.update(cx, |app, cx| app.close_command_palette(window, cx));
    });
    assert_eq!(lab.pane_with_the_focus(), Some(pane));
    lab.run_in(pane, "after");
    lab.leave();
}

#[gpui::test]
fn a_control_cut_keeps_the_user_in_the_pane_another_window_left(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_control_cut_keeps_the_user_in_the_pane_another_window_left) {
        return;
    }
    let mut lab = Lab::open(cx);
    let [first, second] = lab.shown_panes()[..] else {
        panic!("two panes");
    };
    let views = lab.views();
    lab.cut_the_control_link();
    lab.at_the_server(json!({
        "op": "split", "target": second, "direction": "horizontal", "edge": "after",
        "focus": true, "pane": serde_json::to_value(terminal_pane(
            PLACEHOLDER_FLOOR, PLACEHOLDER_FLOOR + 1)).unwrap(),
    }));
    lab.type_text("lost");
    lab.come_back();
    lab.wait_for_panes(3);
    lab.pump("the server told where the user is", |app, _| {
        app.remote_hosts.hosts[0].sync.is_settled()
    });

    assert_eq!(
        lab.pane_with_the_focus(),
        Some(first),
        "another window moved the user during the cut"
    );
    assert_eq!(lab.pane_of_the_shortcuts(), Some(first));
    assert_eq!(lab.views()[..2], views[..], "the kept panes were replaced");
    lab.stop_typing_for_a_while();
    lab.run_in(first, "here");
    assert!(!lab.text_of(first).contains("lost"));

    lab.cut_the_control_link();
    lab.click_into(second);
    lab.come_back();
    lab.wait_for_panes(3);
    assert_eq!(
        lab.pane_with_the_focus(),
        Some(second),
        "the returning link undid the click of the user"
    );
    assert_eq!(lab.pane_of_the_shortcuts(), Some(second));

    lab.cut_the_control_link();
    lab.at_the_server(json!({"op": "close_pane", "pane": second}));
    lab.come_back();
    lab.wait_for_panes(2);
    lab.type_text("nowhere");
    lab.pump_a_moment();
    assert_eq!(
        lab.pane_with_the_focus(),
        None,
        "typing goes on in a pane the user never chose"
    );
    for pane in lab.shown_panes() {
        assert!(!lab.text_of(pane).contains("nowhere"));
    }
    lab.leave();
}

#[gpui::test]
fn a_restarted_server_starts_the_panes_over_and_leaves_the_palette_focused(
    cx: &mut TestAppContext,
) {
    if ran_in_its_own_home(a_restarted_server_starts_the_panes_over_and_leaves_the_palette_focused)
    {
        return;
    }
    let mut lab = Lab::open(cx);
    let views = lab.views();
    let palette = lab.open_the_palette();
    lab.relay.offline.store(true, Ordering::Release);
    lab.server.take().unwrap().stop();
    lab.pump("the host reconnecting", |app, _| {
        app.remote_hosts.hosts[0].reconnecting()
    });
    lab.server = Some(TestServer::start(lab.home.path()));
    lab.come_back();
    lab.pump("both panes answered by the new server", |app, cx| {
        let terminals = &app.remote_hosts.hosts[0].page.terminals;
        terminals.len() == 2
            && terminals.values().all(|(_, view)| {
                matches!(
                    view.read(cx).terminal.host_link,
                    HostLinkState::Attached | HostLinkState::Ended(_)
                ) && !views.contains(&view.entity_id())
            })
    });
    lab.type_text("palette");
    lab.pump_a_moment();

    assert_eq!(lab.focused(), Some(palette));
    for pane in lab.shown_panes() {
        assert!(!lab.text_of(pane).contains("palette"));
    }
    lab.leave();
}

#[gpui::test]
fn a_workspace_closed_during_a_cut_does_not_put_the_user_in_a_local_shell(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_workspace_closed_during_a_cut_does_not_put_the_user_in_a_local_shell) {
        return;
    }
    let mut lab = Lab::open(cx);
    lab.cut_the_control_link();
    let workspace = lab.workspace;
    lab.at_the_server(json!({"op": "close_workspace", "workspace": workspace, "focus": true}));
    lab.come_back();
    lab.pump_a_moment();
    assert!(
        lab.app
            .read_with(&lab.cx, |app, _| app.remote_hosts.active()),
        "the window went to a local shell while the user was typing"
    );
    assert!(lab.read(|page, _, _| page.terminals.is_empty()));
    lab.leave();
}

#[gpui::test]
fn a_cut_leaves_the_user_in_the_local_workspace(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_cut_leaves_the_user_in_the_local_workspace) {
        return;
    }
    let mut lab = Lab::open(cx);
    let app = lab.app.clone();
    lab.cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.activate_workspace_at(
                0,
                crate::app::workspace_ops::WorkspaceFocusTarget::FirstPane,
                window,
                cx,
            )
        })
    });
    lab.cx.run_until_parked_with_frame();
    let local = lab.focused().expect("the local pane has the focus");
    lab.cut_the_control_link();
    lab.come_back();
    lab.pump_a_moment();
    assert_eq!(lab.focused(), Some(local));
    lab.leave();
}

#[gpui::test]
fn a_program_restarted_and_a_window_resized_during_a_cut_are_caught_up(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_program_restarted_and_a_window_resized_during_a_cut_are_caught_up) {
        return;
    }
    let mut lab = Lab::open(cx);
    let [first, second] = lab.shown_panes()[..] else {
        panic!("two panes");
    };
    lab.run_in(first, "earlier");
    let views = lab.views();
    let kept = lab.terminal_of(second);
    let before = lab.grid_of(&kept);
    lab.cut_the_control_link();
    let session = lab.session_of(first);
    lab.end_and_restart_the_program_of(&session);
    lab.cx
        .simulate_resize(gpui::size(gpui::px(1400.), gpui::px(500.)));
    lab.pump_a_moment();
    lab.come_back();
    let restarted = lab.terminal_of(first);
    lab.pump("the pane on the restarted program", |_, cx| {
        let shown = restarted.read(cx).all_text_for_test().unwrap_or_default();
        !shown.contains("earlier") && !shown.trim().is_empty()
    });
    lab.wait_for_panes(2);

    assert_eq!(lab.views(), views);
    assert_eq!(lab.pane_with_the_focus(), Some(first));
    lab.run_in(first, "again");
    assert!(
        !lab.text_of(first).contains("earlier"),
        "the pane still shows the program that ended during the cut"
    );
    let (onlooker, link) = lab.onlooker_of(second);
    let deadline = Instant::now() + PATIENCE;
    loop {
        let (shown, held) = (lab.grid_of(&kept), lab.grid_of(&onlooker));
        if shown == held && shown != before {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the resized pane shows {shown:?} and the server holds {held:?}"
        );
        lab.pump_a_moment();
    }
    drop(onlooker);
    link.close();
    lab.leave();
}

#[gpui::test]
fn a_slow_return_never_moves_the_focus_to_the_pane_of_another_window(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_slow_return_never_moves_the_focus_to_the_pane_of_another_window) {
        return;
    }
    let mut lab = Lab::open(cx);
    let [first, second] = lab.shown_panes()[..] else {
        panic!("two panes");
    };
    let workspace = lab.workspace;
    for round in 0..3 {
        lab.cut_the_control_link();
        lab.at_the_server(json!({"op": "focus_pane", "pane": second}));
        lab.relay.lag_ms.store(60, Ordering::Release);
        lab.relay.offline.store(false, Ordering::Release);
        let mut step = 0;
        let mut settled_since = None;
        let deadline = Instant::now() + PATIENCE;
        while settled_since.is_none_or(|at: Instant| at.elapsed() < Duration::from_millis(500)) {
            assert!(Instant::now() < deadline, "the link never settled");
            if step < 60 && step % 4 == 0 {
                lab.at_the_server(json!({
                    "op": "rename_workspace", "workspace": workspace,
                    "title": format!("Far {round} {step}"),
                }));
            }
            lab.one_step();
            lab.type_text(TYPED);
            assert_eq!(
                lab.pane_with_the_focus(),
                Some(first),
                "the return moved the user to the pane of another window"
            );
            step += 1;
            let settled = lab.app.read_with(&lab.cx, |app, _| {
                app.remote_hosts.hosts[0].sync.is_settled()
            });
            if settled && step > 60 && settled_since.is_none() {
                settled_since = Some(Instant::now());
            }
        }
        lab.relay.lag_ms.store(0, Ordering::Release);
        assert_eq!(lab.pane_of_the_shortcuts(), Some(first));
        assert!(!lab.text_of(second).contains(TYPED));
        lab.stop_typing_for_a_while();
    }

    lab.at_the_server(json!({"op": "focus_pane", "pane": second}));
    lab.pump("a live focus change of another window", |app, _| {
        app.remote_hosts.hosts[0].sync.is_settled()
    });
    lab.pump_a_moment();
    assert_eq!(lab.pane_with_the_focus(), Some(second));
    lab.leave();
}

#[gpui::test]
fn closing_the_palette_after_a_cut_gives_the_shortcuts_back_to_the_pane_in_use(
    cx: &mut TestAppContext,
) {
    if ran_in_its_own_home(
        closing_the_palette_after_a_cut_gives_the_shortcuts_back_to_the_pane_in_use,
    ) {
        return;
    }
    let mut lab = Lab::open(cx);
    let [first, second] = lab.shown_panes()[..] else {
        panic!("two panes");
    };
    lab.open_the_palette();
    lab.cut_the_control_link();
    lab.at_the_server(json!({"op": "focus_pane", "pane": second}));
    lab.come_back();
    lab.wait_for_panes(2);
    let app = lab.app.clone();
    lab.cx.update(|window, cx| {
        app.update(cx, |app, cx| app.close_command_palette(window, cx));
    });
    lab.pump_a_moment();
    lab.pump("the server told where the user is", |app, _| {
        app.remote_hosts.hosts[0].sync.is_settled()
    });
    assert_eq!(lab.pane_with_the_focus(), Some(first));
    assert_eq!(lab.pane_of_the_shortcuts(), Some(first));
    let first_view = lab.terminal_of(first);
    let target = lab.cx.update(|_, cx| {
        let target = app.read(cx).remote_hosts.shortcut_target(cx);
        (
            target.map(|target| target.window),
            first_view.read(cx).client_action_target(),
        )
    });
    assert!(target.0.is_some());
    assert_eq!(target.0, target.1, "a shortcut acts on another pane");
    lab.leave();
}

#[gpui::test]
fn a_refused_layout_action_leaves_every_workspace_of_the_server_open(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_refused_layout_action_leaves_every_workspace_of_the_server_open) {
        return;
    }
    let mut lab = Lab::open(cx);
    let first = lab.shown_panes()[0];
    let tab = lab.read(|page, _, _| {
        page.workspace
            .as_ref()
            .unwrap()
            .1
            .active_tab()
            .unwrap()
            .id
            .0
    });
    lab.at_the_server(json!({"op": "set_zoom", "tab": tab, "pane": first}));
    lab.pump("the zoom", |app, _| {
        let host = &app.remote_hosts.hosts[0];
        host.sync.is_settled()
            && host
                .page
                .workspace
                .as_ref()
                .is_some_and(|(_, ws)| ws.active_tab().is_some_and(|tab| tab.zoomed.is_some()))
    });
    let workspace = lab.workspace;
    lab.app.update(&mut lab.cx, |app, _| {
        let route = app.remote_hosts.current.clone().unwrap();
        route.apply(
            &mut app.remote_hosts,
            &split(SlotId(first), Direction::Vertical),
        );
    });
    lab.pump("the refusal", |app, _| app.toast.is_some());
    lab.app.update(&mut lab.cx, |app, _| {
        app.remote_hosts.local();
        app.remote_hosts.select(LAB, workspace);
        assert!(
            app.remote_hosts.selected(LAB, workspace),
            "a refused action closed the server to the user"
        );
    });
    lab.leave();
}

#[gpui::test]
fn typing_across_a_cut_never_finishes_its_line_in_a_program(cx: &mut TestAppContext) {
    if ran_in_its_own_home(typing_across_a_cut_never_finishes_its_line_in_a_program) {
        return;
    }
    let mut lab = Lab::open(cx);
    let [first, second] = lab.shown_panes()[..] else {
        panic!("two panes");
    };
    for (pane, restarted) in [(second, false), (first, true)] {
        lab.click_into(pane);
        lab.pump_a_moment();
        lab.run_in(pane, "earlier");
        let terminal = lab.terminal_of(pane);
        lab.cut_the_control_link();
        if restarted {
            let session = lab.session_of(pane);
            lab.end_and_restart_the_program_of(&session);
        }
        lab.type_text(&TYPED.repeat(3));
        lab.relay.offline.store(false, Ordering::Release);
        let deadline = Instant::now() + PATIENCE;
        let mut back_since = None;
        while back_since.is_none_or(|at: Instant| at.elapsed() < Duration::from_millis(500)) {
            assert!(Instant::now() < deadline, "the pane never came back");
            lab.type_text(TYPED);
            lab.one_step();
            let ready = lab.cx.update(|_, cx| {
                let view = terminal.read(cx);
                view.terminal.host_link == HostLinkState::Attached
                    && (!restarted
                        || view
                            .all_text_for_test()
                            .is_some_and(|text| !text.contains("earlier")))
            });
            if ready && back_since.is_none() {
                back_since = Some(Instant::now());
            }
        }
        lab.pump_a_moment();
        assert!(
            !lab.text_of(pane).contains(TYPED),
            "the end of a line reached the program (restarted: {restarted}): {}",
            lab.text_of(pane)
        );
        lab.stop_typing_for_a_while();
        lab.run_in(pane, "after");
        lab.type_text(TYPED);
        let deadline = Instant::now() + PATIENCE;
        while !lab.text_of(pane).contains(TYPED) {
            assert!(Instant::now() < deadline, "the pane never showed {TYPED}");
            lab.pump_a_moment();
        }
    }
    lab.leave();
}

#[gpui::test]
fn after_a_cut_a_pane_takes_its_size_back_from_another_client(cx: &mut TestAppContext) {
    if ran_in_its_own_home(after_a_cut_a_pane_takes_its_size_back_from_another_client) {
        return;
    }
    let mut lab = Lab::open(cx);
    let first = lab.shown_panes()[0];
    let pane = lab.terminal_of(first);
    lab.run_in(first, "mine");
    let own = lab.grid_of(&pane);
    lab.cut_the_control_link();
    lab.come_back();
    lab.wait_for_panes(2);

    let session = lab.session_of(first);
    let link = paneflow_wire::link::Link::open(
        &*lab.server.as_ref().unwrap().endpoint,
        paneflow_wire::link::LinkHello::new("app", "paneflow-test", "test"),
        |_, _| {},
    )
    .unwrap();
    link.call(
        "workspace.attach",
        json!({"workspace_id": lab.workspace}),
        PATIENCE,
    )
    .unwrap();
    let taken = paneflow_host::HostClient::over_control(
        link.clone(),
        &paneflow_host::ClientHello::local("paneflow-test"),
    )
    .unwrap()
    .take_ownership(
        &session,
        paneflow_config::schema::SessionGeneration::FIRST,
        44,
        12,
        None,
    )
    .unwrap();
    assert!(taken);
    let deadline = Instant::now() + PATIENCE;
    while lab.grid_of(&pane) != (44, 12) {
        assert!(
            Instant::now() < deadline,
            "the other client never sized the pane: {:?}",
            lab.grid_of(&pane)
        );
        lab.pump_a_moment();
    }
    let deadline = Instant::now() + PATIENCE;
    while lab.grid_of(&pane) != own {
        assert!(
            Instant::now() < deadline,
            "typing left the pane at {:?} instead of {own:?}",
            lab.grid_of(&pane)
        );
        lab.type_text("k");
        lab.pump_a_moment();
    }
    link.close();
    lab.leave();
}

#[gpui::test]
fn a_server_restart_does_not_move_a_terminal_search_into_the_pane(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_server_restart_does_not_move_a_terminal_search_into_the_pane) {
        return;
    }
    let mut lab = Lab::open(cx);
    let first = lab.shown_panes()[0];
    lab.click_into(first);
    lab.cx.dispatch_action(crate::ToggleSearch);
    lab.cx.run_until_parked_with_frame();
    assert_eq!(lab.pane_with_the_focus(), None, "the search has the focus");
    let views = lab.views();
    lab.relay.offline.store(true, Ordering::Release);
    lab.server.take().unwrap().stop();
    lab.pump("the host reconnecting", |app, _| {
        app.remote_hosts.hosts[0].reconnecting()
    });
    lab.server = Some(TestServer::start(lab.home.path()));
    lab.come_back();
    lab.pump_a_moment();
    assert!(lab.views().iter().all(|view| !views.contains(view)));
    assert_eq!(
        lab.pane_with_the_focus(),
        None,
        "the text of the search goes on in the pane"
    );
    lab.leave();
}

#[gpui::test]
fn a_terminal_announced_before_it_starts_comes_alive_and_its_removal_stays_shown(
    cx: &mut TestAppContext,
) {
    if ran_in_its_own_home(
        a_terminal_announced_before_it_starts_comes_alive_and_its_removal_stays_shown,
    ) {
        return;
    }
    let mut lab = Lab::open(cx);
    let [first, second] = lab.shown_panes()[..] else {
        panic!("two panes");
    };
    let session = SessionId::new();
    let opened = lab.announce_beside(second, &session);
    lab.wait_for_the_end_of(opened);

    lab.start_the_program_of(&session);
    lab.wait_for_panes(3);
    assert_eq!(
        lab.pane_with_the_focus(),
        Some(first),
        "a terminal opened in another window took the keyboard"
    );
    lab.click_into(opened);
    lab.run_in(opened, "alive");

    for removed in lab
        .server
        .as_ref()
        .unwrap()
        .host()
        .stop_and_remove_all(&[(session, None)])
    {
        removed.unwrap();
    }
    let terminal = lab.terminal_of(opened);
    lab.pump("the pane shows the end", |_, cx| {
        matches!(
            terminal.read(cx).terminal.host_link,
            HostLinkState::Ended(_)
        )
    });
    lab.pump_a_moment();
    let asked = lab.cx.update(|_, cx| terminal.read(cx).attaches_for_test());
    lab.pump_a_moment();
    assert!(matches!(
        lab.cx
            .update(|_, cx| terminal.read(cx).terminal.host_link.clone()),
        HostLinkState::Ended(_)
    ));
    assert_eq!(
        lab.cx.update(|_, cx| terminal.read(cx).attaches_for_test()),
        asked,
        "the pane keeps asking for a removed session"
    );
    lab.leave();
}

#[gpui::test]
fn a_program_that_starts_and_ends_during_a_cut_leaves_its_last_text(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_program_that_starts_and_ends_during_a_cut_leaves_its_last_text) {
        return;
    }
    let mut lab = Lab::open(cx);
    let first = lab.shown_panes()[0];
    let session = SessionId::new();
    let opened = lab.announce_beside(first, &session);
    lab.wait_for_the_end_of(opened);

    lab.cut_the_control_link();
    lab.start_the_program_of(&session);
    let host = lab.server.as_ref().unwrap().host();
    host.input(&session, None, "echo farewell\r".into())
        .expect("the program reads");
    let deadline = Instant::now() + PATIENCE;
    while !host
        .text(&session)
        .is_ok_and(|shown| shown.text.matches("farewell").count() > 1)
    {
        assert!(Instant::now() < deadline, "the program never printed");
        std::thread::sleep(Duration::from_millis(20));
    }
    lab.end_the_program_of(&session);
    lab.come_back();

    let terminal = lab.terminal_of(opened);
    lab.pump("the pane shows how its program ended", |_, cx| {
        let view = terminal.read(cx);
        matches!(&view.terminal.host_link, HostLinkState::Ended(end)
            if end.kind != HostLinkEndKind::Missing)
            && view
                .all_text_for_test()
                .is_some_and(|text| text.contains("farewell"))
    });
    lab.leave();
}

fn quick_to_notice_silence() -> SilenceLimits {
    SilenceLimits {
        ping_after: Duration::from_secs(1),
        probe_after: Duration::from_millis(1500),
        path: Duration::from_secs(4),
        ..SilenceLimits::default()
    }
}

fn a_mute_relay_shows_in_the_panes(cx: &mut TestAppContext, server_refuses_a_held_stream: bool) {
    let mut lab = Lab::open_with(cx, quick_to_notice_silence());
    lab.relay
        .server_refuses_a_held_stream
        .store(server_refuses_a_held_stream, Ordering::Release);
    let panes = lab.shown_panes();
    let sessions: Vec<_> = panes.iter().map(|pane| lab.session_of(*pane)).collect();
    lab.run_in(panes[0], "before");
    let views = lab.views();

    lab.relay.mute.store(true, Ordering::Release);
    for session in &sessions {
        lab.print_at_the_server(session, "meanwhile");
    }
    for pane in &panes {
        lab.wait_for_a_reconnecting_pane(*pane);
        assert!(!lab.text_of(*pane).contains("meanwhile"));
    }
    lab.pump("the host shown as reconnecting", |app, _| {
        app.remote_hosts.hosts[0].reconnecting()
    });

    lab.relay.mute.store(false, Ordering::Release);
    lab.come_back();
    lab.wait_for_panes(2);
    for (pane, session) in panes.iter().zip(&sessions) {
        lab.print_at_the_server(session, "afterwards");
        lab.wait_for_the_output(*pane, "afterwards");
        let text = lab.text_of(*pane);
        assert_eq!(text.matches("meanwhile").count(), 2, "{text}");
        assert_eq!(text.matches("afterwards").count(), 2, "{text}");
    }
    assert_eq!(lab.text_of(panes[0]).matches("before").count(), 2);
    assert_eq!(lab.views(), views, "the panes were replaced");
    lab.relay.tell_the_server_who_hung_up();
    lab.leave();
}

#[gpui::test]
fn a_mute_relay_shows_in_the_panes_which_resume_when_it_returns(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_mute_relay_shows_in_the_panes_which_resume_when_it_returns) {
        return;
    }
    a_mute_relay_shows_in_the_panes(cx, false);
}

#[gpui::test]
fn an_older_server_that_keeps_the_stream_gives_the_panes_a_fresh_screen(cx: &mut TestAppContext) {
    if ran_in_its_own_home(an_older_server_that_keeps_the_stream_gives_the_panes_a_fresh_screen) {
        return;
    }
    a_mute_relay_shows_in_the_panes(cx, true);
}

fn cut_and_catch_up(lab: &mut Lab, marker: &str) {
    let panes = lab.shown_panes();
    let sessions: Vec<_> = panes.iter().map(|pane| lab.session_of(*pane)).collect();
    lab.relay.mute.store(true, Ordering::Release);
    for session in &sessions {
        lab.print_at_the_server(session, marker);
    }
    for pane in &panes {
        lab.wait_for_a_reconnecting_pane(*pane);
    }
    lab.relay.mute.store(false, Ordering::Release);
    for pane in &panes {
        lab.wait_for_the_output(*pane, marker);
        let text = lab.text_of(*pane);
        assert_eq!(text.matches(marker).count(), 2, "{text}");
    }
}

#[gpui::test]
fn a_cut_after_the_control_link_was_replaced_shows_in_the_panes_it_left(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_cut_after_the_control_link_was_replaced_shows_in_the_panes_it_left) {
        return;
    }
    let mut lab = Lab::open_with(cx, quick_to_notice_silence());
    lab.cut_the_control_link();
    lab.come_back();
    lab.wait_for_panes(2);
    cut_and_catch_up(&mut lab, "first-cut");
    lab.come_back();
    lab.relay.tell_the_server_who_hung_up();
    lab.leave();
}

#[gpui::test]
fn every_cut_in_a_row_shows_in_the_panes(cx: &mut TestAppContext) {
    if ran_in_its_own_home(every_cut_in_a_row_shows_in_the_panes) {
        return;
    }
    let mut lab = Lab::open_with(cx, quick_to_notice_silence());
    for marker in ["first-cut", "second-cut", "third-cut"] {
        cut_and_catch_up(&mut lab, marker);
        lab.come_back();
    }
    lab.relay.tell_the_server_who_hung_up();
    lab.leave();
}

#[gpui::test]
fn a_pane_whose_stream_alone_went_silent_catches_up(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_pane_whose_stream_alone_went_silent_catches_up) {
        return;
    }
    let mut lab = Lab::open_with(
        cx,
        SilenceLimits {
            stream: Duration::from_secs(8),
            ..SilenceLimits::default()
        },
    );
    let pane = lab.shown_panes()[0];
    let session = lab.session_of(pane);
    lab.run_in(pane, "before");
    lab.relay.silence_every_wire_but_the_first();
    lab.print_at_the_server(&session, "meanwhile");
    lab.wait_for_the_output(pane, "meanwhile");
    assert!(
        lab.app
            .read_with(&lab.cx, |app, _| !app.remote_hosts.hosts[0].reconnecting()),
        "the control link was never silent"
    );
    let text = lab.text_of(pane);
    assert_eq!(text.matches("meanwhile").count(), 2, "{text}");
    lab.relay.tell_the_server_who_hung_up();
    lab.leave();
}

#[gpui::test]
fn every_pane_catches_up_after_a_short_cut_that_killed_its_connection(cx: &mut TestAppContext) {
    if ran_in_its_own_home(every_pane_catches_up_after_a_short_cut_that_killed_its_connection) {
        return;
    }
    let mut lab = Lab::open_with(
        cx,
        SilenceLimits {
            unanswered: Duration::from_secs(3),
            ..quick_to_notice_silence()
        },
    );
    let panes = lab.shown_panes();
    let sessions: Vec<_> = panes.iter().map(|pane| lab.session_of(*pane)).collect();
    lab.run_in(panes[0], "before");
    let views = lab.views();
    let reconnected = lab.panes_seen_reconnecting(&panes);

    lab.relay.silence_every_open_wire();
    lab.print_at_the_server(&sessions[0], "meanwhile");
    lab.pump("every silent pane shown as reconnecting", |_, _| {
        reconnected.borrow().len() == panes.len()
    });
    lab.wait_for_the_output(panes[0], "meanwhile");
    lab.come_back();
    for (pane, session) in panes.iter().zip(&sessions) {
        lab.print_at_the_server(session, "afterwards");
        lab.wait_for_the_output(*pane, "afterwards");
        let text = lab.text_of(*pane);
        assert_eq!(text.matches("afterwards").count(), 2, "{text}");
    }
    let text = lab.text_of(panes[0]);
    assert_eq!(text.matches("before").count(), 2, "{text}");
    assert_eq!(text.matches("meanwhile").count(), 2, "{text}");
    assert_eq!(lab.views(), views, "the panes were replaced");
    lab.relay.tell_the_server_who_hung_up();
    lab.leave();
}

const GESTURES: &str = "alpha beta delta\r\nabcdef\r\nghijkl\r\nmnopqr\r\n";

struct Gesture {
    from: (f32, f32),
    to: (f32, f32),
    clicks: usize,
    alt: bool,
}

impl Lab {
    fn cell_of(&mut self, pane: u64) -> (gpui::Point<gpui::Pixels>, f32, f32) {
        let terminal = self.terminal_of(pane);
        terminal.read_with(&self.cx, |view, _| view.first_cell_for_test())
    }

    fn selected_in_the_window(&mut self, pane: u64, gesture: &Gesture) -> Option<String> {
        let (origin, width, height) = self.cell_of(pane);
        let at = |(column, row): (f32, f32)| {
            origin + gpui::point(gpui::px(column * width), gpui::px((row + 0.5) * height))
        };
        let (from, to) = (at(gesture.from), at(gesture.to));
        let modifiers = gpui::Modifiers {
            alt: gesture.alt,
            ..Default::default()
        };
        let button = gpui::MouseButton::Left;
        self.cx.simulate_event(gpui::MouseDownEvent {
            position: from,
            modifiers,
            button,
            click_count: gesture.clicks,
            first_mouse: false,
        });
        if from != to {
            self.cx.simulate_mouse_move(to, Some(button), modifiers);
        }
        self.cx.simulate_event(gpui::MouseUpEvent {
            position: to,
            modifiers,
            button,
            click_count: gesture.clicks,
        });
        self.cx.run_until_parked_with_frame();
        let terminal = self.terminal_of(pane);
        terminal.read_with(&self.cx, |view, _| view.selected_text_for_test())
    }
}

struct Pointing {
    link: paneflow_wire::link::Link,
    heard: std::sync::mpsc::Receiver<Value>,
    address: Value,
    cell: (f32, f32),
}

impl Pointing {
    fn at(lab: &mut Lab, pane: u64) -> Self {
        use paneflow_wire::link::{Link, LinkEvent, LinkHello};

        let session = lab.session_of(pane);
        let (tell, heard) = std::sync::mpsc::channel();
        let hello = LinkHello::new("app", "paneflow-test", "test");
        let link = Link::open(
            &*lab.server.as_ref().unwrap().endpoint,
            hello,
            move |_, event| {
                if let LinkEvent::Event { payload, .. } = event {
                    let _ = tell.send(payload);
                }
            },
        )
        .unwrap();
        let ask = |method: &str, params: Value| link.call(method, params, PATIENCE).unwrap();
        ask("workspace.attach", json!({"workspace_id": lab.workspace}));
        let size = ask("terminal.size", json!({"session": session}));
        let cell = |side: &str| size["cell"][side].as_f64().unwrap() as f32;
        Self {
            cell: (cell("width"), cell("height")),
            address: json!({"workspace_id": lab.workspace, "surface_id": lab.surface_of(pane)}),
            link,
            heard,
        }
    }

    fn selected(&self, gesture: &Gesture) -> String {
        let steps = [
            ("press", "left", gesture.from, json!(["left"])),
            ("motion", "none", gesture.to, json!(["left"])),
            ("release", "left", gesture.to, json!([])),
        ];
        for (action, button, (column, row), held) in steps {
            let mut params = self.address.clone();
            let mut payload = json!({
                "action": action, "button": button, "buttons": held,
                "mods": if gesture.alt { "alt" } else { "" },
                "x_px": column * self.cell.0, "y_px": (row + 0.5) * self.cell.1,
            });
            if action == "press" {
                payload["click_count"] = json!(gesture.clicks);
            }
            params["event"] = json!({"type": "mouse", "payload": payload});
            self.link.call("surface.event", params, PATIENCE).unwrap();
        }
        loop {
            let event = self.heard.recv_timeout(PATIENCE).unwrap();
            if event["type"] == "terminal.selection_copied" {
                return event["payload"]["text"].as_str().unwrap().to_owned();
            }
        }
    }
}

#[gpui::test]
fn a_window_selects_during_a_cut_the_text_its_server_gives_for_the_same_gesture(
    cx: &mut TestAppContext,
) {
    if ran_in_its_own_home(
        a_window_selects_during_a_cut_the_text_its_server_gives_for_the_same_gesture,
    ) {
        return;
    }
    let mut lab = Lab::open_with(cx, quick_to_notice_silence());
    let pane = lab.shown_panes()[0];
    let session = lab.session_of(pane);
    let terminal = lab.terminal_of(pane);
    let columns = lab.grid_of(&terminal).0;
    let long: String = ('a'..='z').cycle().take(columns + columns / 2).collect();
    let file = lab.home.path().join("gestures.txt");
    std::fs::write(&file, format!("{GESTURES}{long}\r\ngestures-end\r\n")).unwrap();
    let (clear, show) = if cfg!(windows) {
        ("cls", "type")
    } else {
        ("clear", "cat")
    };
    let line = format!("{clear} && {show} gestures.txt\r");
    let host = lab.server.as_ref().unwrap().host();
    host.input(&session, None, line.into()).unwrap();
    lab.pump("the text of the gestures", |_, cx| {
        let text = terminal.read(cx).all_text_for_test().unwrap_or_default();
        text.contains("gestures-end")
    });
    let screen = lab.text_of(pane);
    let lines: Vec<&str> = screen.lines().collect();
    let first = lines
        .iter()
        .rposition(|line| line.starts_with("alpha beta delta"))
        .unwrap() as f32;
    let server = Pointing::at(&mut lab, pane);

    lab.relay.mute.store(true, Ordering::Release);
    lab.wait_for_a_reconnecting_pane(pane);
    let tail = (long.len() - lab.grid_of(&terminal).0) as f32;
    let gestures = [
        ((7.5, 0.0), (7.5, 0.0), 2, false, "beta".to_owned()),
        (
            (7.5, 0.0),
            (7.5, 0.0),
            3,
            false,
            "alpha beta delta".to_owned(),
        ),
        ((1.1, 1.0), (3.9, 3.0), 1, true, "bcd\nhij\nnop".to_owned()),
        ((3.5, 4.0), (3.5, 4.0), 3, false, long.clone()),
        ((0.1, 4.0), (tail - 0.1, 5.0), 1, false, long),
    ]
    .map(|(from, to, clicks, alt, expected)| {
        let below = |(column, row): (f32, f32)| (column, row + first);
        let gesture = Gesture {
            from: below(from),
            to: below(to),
            clicks,
            alt,
        };
        (gesture, expected)
    });
    for (gesture, expected) in &gestures {
        let shown = lab.selected_in_the_window(pane, gesture);
        assert_eq!(shown.as_ref(), Some(expected), "in the window");
        assert_eq!(server.selected(gesture), *expected, "at the server");
    }
    assert_eq!(
        terminal.read_with(&lab.cx, |view, _| view.terminal.host_link.clone()),
        HostLinkState::Reconnecting
    );

    lab.relay.mute.store(false, Ordering::Release);
    lab.come_back();
    lab.relay.tell_the_server_who_hung_up();
    lab.leave();
}

fn told(lab: &mut Lab) -> Option<String> {
    lab.app.read_with(&lab.cx, |app, _| {
        app.toast.as_ref().map(|toast| toast.message.clone())
    })
}

fn press_close_pane_as_the_page_is_read_again(lab: &mut Lab, pane: u64, patience: Duration) {
    let target = lab.terminal_of(pane).entity_id().as_u64();
    let workspace = lab.workspace;
    lab.app.update(&mut lab.cx, |app, _| {
        let host = &mut app.remote_hosts.hosts[0];
        host.sync.wanted.insert(workspace);
        host.receive(super::super::Incoming::RemoteAction {
            target,
            action: "close_pane".into(),
        });
        assert!(host.sync.is_drained(), "the page is not up to date yet");
        let due = host.page.actions_due.front_mut().expect("a waiting action");
        due.until = Instant::now() + patience;
    });
}

#[gpui::test]
fn a_shortcut_of_another_server_waits_for_the_page_and_acts(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_shortcut_of_another_server_waits_for_the_page_and_acts) {
        return;
    }
    let mut lab = Lab::open(cx);
    let panes = lab.shown_panes();
    press_close_pane_as_the_page_is_read_again(&mut lab, panes[0], PATIENCE);
    lab.wait_for_panes(1);
    assert_eq!(lab.shown_panes(), panes[1..]);
    lab.leave();
}

#[gpui::test]
fn a_shortcut_of_another_server_that_waited_too_long_does_nothing(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_shortcut_of_another_server_that_waited_too_long_does_nothing) {
        return;
    }
    let mut lab = Lab::open(cx);
    let panes = lab.shown_panes();
    press_close_pane_as_the_page_is_read_again(&mut lab, panes[0], Duration::ZERO);
    lab.pump("the message", |app, _| app.toast.is_some());
    assert_eq!(
        told(&mut lab).as_deref(),
        Some("The pane was not closed: the server took too long")
    );
    lab.pump_a_moment();
    assert_eq!(lab.shown_panes(), panes);
    lab.leave();
}

#[gpui::test]
fn a_shortcut_still_waiting_at_a_cut_closes_nothing_once_the_server_is_back(
    cx: &mut TestAppContext,
) {
    if ran_in_its_own_home(a_shortcut_still_waiting_at_a_cut_closes_nothing_once_the_server_is_back)
    {
        return;
    }
    let mut lab = Lab::open(cx);
    let panes = lab.shown_panes();
    press_close_pane_as_the_page_is_read_again(&mut lab, panes[0], PATIENCE);
    lab.cut_the_control_link();
    assert_eq!(
        told(&mut lab).as_deref(),
        Some("The pane was not closed: the connection was lost")
    );
    lab.come_back();
    lab.wait_for_panes(2);
    lab.pump_a_moment();
    assert_eq!(lab.shown_panes(), panes);
    lab.leave();
}

#[gpui::test]
fn shortcuts_dropped_together_are_told_in_one_message(cx: &mut TestAppContext) {
    if ran_in_its_own_home(shortcuts_dropped_together_are_told_in_one_message) {
        return;
    }
    let mut lab = Lab::open(cx);
    let panes = lab.shown_panes();
    press_close_pane_as_the_page_is_read_again(&mut lab, panes[0], PATIENCE);
    let target = lab.terminal_of(panes[0]).entity_id().as_u64();
    lab.app.update(&mut lab.cx, |app, _| {
        app.remote_hosts.hosts[0].receive(super::super::Incoming::RemoteAction {
            target,
            action: "toggle_floating_pane".into(),
        });
    });
    lab.cut_the_control_link();
    assert_eq!(
        told(&mut lab).as_deref(),
        Some("2 shortcuts did nothing: the connection was lost")
    );
    lab.app
        .read_with(&lab.cx, |app, _| assert!(app.toast_queue.is_empty()));
    lab.leave();
}

#[gpui::test]
fn a_shortcut_of_a_pane_left_before_its_page_came_closes_nothing_and_says_so(
    cx: &mut TestAppContext,
) {
    if ran_in_its_own_home(
        a_shortcut_of_a_pane_left_before_its_page_came_closes_nothing_and_says_so,
    ) {
        return;
    }
    let mut lab = Lab::open(cx);
    let panes = lab.shown_panes();
    press_close_pane_as_the_page_is_read_again(&mut lab, panes[0], PATIENCE);
    lab.click_into(panes[1]);
    lab.app.update(&mut lab.cx, |_, cx| cx.notify());
    lab.cx.run_until_parked_with_frame();
    assert_eq!(
        told(&mut lab).as_deref(),
        Some("The pane was not closed: you moved away first")
    );
    lab.click_into(panes[0]);
    lab.pump_a_moment();
    assert_eq!(lab.shown_panes(), panes);
    assert_eq!(lab.pane_with_the_focus(), Some(panes[0]));
    lab.leave();
}

#[gpui::test]
fn a_shortcut_of_a_workspace_left_before_its_page_came_says_so(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_shortcut_of_a_workspace_left_before_its_page_came_says_so) {
        return;
    }
    let mut lab = Lab::open(cx);
    let panes = lab.shown_panes();
    press_close_pane_as_the_page_is_read_again(&mut lab, panes[0], PATIENCE);
    lab.app
        .update(&mut lab.cx, |app, _| app.remote_hosts.local());
    lab.pump("the message", |app, _| app.toast.is_some());
    assert_eq!(
        told(&mut lab).as_deref(),
        Some("The pane was not closed: you moved away first")
    );
    lab.leave();
}

#[gpui::test]
fn a_shortcut_that_waits_too_long_says_so_without_any_other_event(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_shortcut_that_waits_too_long_says_so_without_any_other_event) {
        return;
    }
    let mut lab = Lab::open(cx);
    let panes = lab.shown_panes();
    let workspace = lab.workspace;
    let waits = Duration::from_millis(200);
    press_close_pane_as_the_page_is_read_again(&mut lab, panes[0], waits);
    lab.app.update(&mut lab.cx, |app, cx| {
        let sync = &mut app.remote_hosts.hosts[0].sync;
        sync.wanted.remove(&workspace);
        sync.reading.insert(workspace);
        app.process_layout_client(cx);
    });
    assert_eq!(told(&mut lab), None);
    std::thread::sleep(waits);
    lab.cx.advance_clock(waits);
    lab.cx.run_until_parked_with_frame();
    assert_eq!(
        told(&mut lab).as_deref(),
        Some("The pane was not closed: the server took too long")
    );
    lab.leave();
}

#[gpui::test]
fn a_notification_of_another_server_is_shown_once_unless_its_page_is_looked_at(
    cx: &mut TestAppContext,
) {
    if ran_in_its_own_home(
        a_notification_of_another_server_is_shown_once_unless_its_page_is_looked_at,
    ) {
        return;
    }
    let mut lab = Lab::open(cx);
    let pane = lab.shown_panes()[0];
    let session = lab.session_of(pane);
    let file = lab.home.path().join("note");
    let print = if cfg!(windows) { "type" } else { "cat" };
    crate::agents::notifications::take_offered_toasts();
    for (looked_at, body) in [(true, "seen"), (false, "missed")] {
        lab.cx.update(|window, _| {
            crate::agents::notifications::set_window_active(
                window.window_handle().window_id(),
                looked_at,
            );
        });
        std::fs::write(&file, format!("\x1b]9;{body}\x07{body}_PRINTED\r\n")).unwrap();
        let host = lab.server.as_ref().unwrap().host();
        host.input(&session, None, format!("{print} note\r").into())
            .unwrap();
        let link = lab.app.read_with(&lab.cx, |app, _| {
            let sync = &app.remote_hosts.hosts[0].sync;
            sync.link.as_ref().unwrap().control().unwrap()
        });
        lab.pump("the notification settled", |app, cx| {
            let printed = app.remote_hosts.hosts[0]
                .page
                .terminals
                .values()
                .any(|(_, view)| {
                    let text = view.read(cx).all_text_for_test().unwrap_or_default();
                    text.contains(&format!("{body}_PRINTED"))
                });
            let told = link
                .call(
                    "surface.announcements",
                    json!({"session": session}),
                    PATIENCE,
                )
                .unwrap();
            printed && told["notifications"] == json!([]) && told["held"] != true
        });
    }
    let offered = crate::agents::notifications::take_offered_toasts();
    let bodies: Vec<_> = offered.iter().map(|toast| toast.body.as_str()).collect();
    assert_eq!(bodies, ["missed"]);
    lab.leave();
}
