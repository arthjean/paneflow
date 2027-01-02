use gpui::Platform as _;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gpui::{AppContext as _, Context, Entity, Focusable as _, TestAppContext};
use paneflow_config::schema::{SessionId, TerminalSurfaceProfile};
use paneflow_layout::SurfaceId;
use paneflow_wire::link::{Link, LinkHello};
use serde_json::json;

use super::Rig;
use crate::PaneFlowApp;
use crate::app::bootstrap::Startup;
use crate::app::drag::TabDrag;
use crate::app::layout_bridge::sync::PLACEHOLDER_FLOOR;
use crate::app::workspace_ops::SurfaceLaunch;
use crate::pane::PaneSurface;
use crate::pane_drag::SurfaceDrag;
use crate::pane_group::PaneEvent;
use crate::terminal::TerminalView;
use crate::terminal::host_link::{HELD_ATTACH_FOR_TEST, HostLinkState, REFUSED_ATTACHES_FOR_TEST};
use crate::terminal::view::DisplayOnlyTerminals;
use crate::test_server::{TestServer, call, listen_until_a_line_comes};

const PATIENCE: Duration = Duration::from_secs(60);
const PAUSE: Duration = Duration::from_millis(20);

type Window = Entity<PaneFlowApp>;

struct Bench {
    folder: tempfile::TempDir,
    server: Option<TestServer>,
    rig: Rig,
    surface: SurfaceId,
}

impl Bench {
    fn open(cx: &mut TestAppContext) -> Self {
        Self::open_in(Rig::mount(cx))
    }

    fn open_in(mut rig: Rig) -> Self {
        let folder = tempfile::tempdir().expect("a pane folder");
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        let config = json!({"default_shell": shell, "shell_integration": false});
        let home = paneflow_home::paneflow_home().expect("the isolated home");
        std::fs::write(home.join("paneflow.json"), config.to_string()).expect("the config");
        let config = serde_json::from_value(config).expect("a config");
        rig.cx.update(|_, cx| {
            crate::config_snapshot::publish(&config, cx);
            cx.remove_global::<DisplayOnlyTerminals>();
        });
        let server = TestServer::start(&home);
        call(
            &server.endpoint,
            "workspace.create",
            json!({"name": "alpha", "cwd": folder.path()}),
            PATIENCE,
        );
        let mut bench = Self {
            folder,
            server: Some(server),
            rig,
            surface: SurfaceId(0),
        };
        let (surface, _) = bench.shown_by_the_server();
        bench.surface = surface;
        bench
    }

    fn server(&self) -> &TestServer {
        self.server.as_ref().expect("the server runs")
    }

    fn layout_of_the_server(&self) -> paneflow_layout::Snapshot {
        let view = call(&self.server().endpoint, "layout.view", json!({}), PATIENCE);
        serde_json::from_value(view["view"].clone()).expect("the server's layout")
    }

    fn shown_by_the_server_if_any(&self) -> Option<SessionId> {
        let view = self.layout_of_the_server();
        let pane = view.state.workspaces.first()?.panes().next()?;
        pane.surface.session().cloned()
    }

    fn shown_by_the_server(&self) -> (SurfaceId, Option<SessionId>) {
        let view = self.layout_of_the_server();
        let pane = view.state.workspaces[0]
            .panes()
            .next()
            .expect("a pane")
            .clone();
        (pane.surface.id, pane.surface.session().cloned())
    }

    fn first_window(&mut self) -> Window {
        let app = self.rig.app.clone();
        self.show(&app);
        app
    }

    fn another_window(&mut self) -> Window {
        let app = self
            .rig
            .cx
            .new(|cx| PaneFlowApp::start(Startup::Conformance, cx));
        self.show(&app);
        app
    }

    fn act<R>(
        &mut self,
        window: &Window,
        act: impl FnOnce(&mut PaneFlowApp, &mut Context<PaneFlowApp>) -> R,
    ) -> R {
        let done = self.rig.cx.update(|_, cx| window.update(cx, act));
        self.rig.cx.run_until_parked_with_frame();
        done
    }

    fn show(&mut self, window: &Window) {
        self.act(window, |app, cx| app.start_layout_client(false, cx));
        let windows = [window.clone()];
        self.until(&windows, "the window shows the layout", |bench| {
            bench.view_in(&windows[0]).is_some()
        });
    }

    fn until(&mut self, windows: &[Window], what: &str, done: impl Fn(&mut Self) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            for window in windows {
                self.act(window, |app, cx| app.process_layout_client(cx));
            }
            if done(self) {
                return;
            }
            if Instant::now() >= deadline {
                let shown: Vec<_> = windows.iter().map(|window| self.shown_in(window)).collect();
                panic!(
                    "never: {what}\nserver: {:?}\nwindows: {shown:?}",
                    self.shown_by_the_server_if_any()
                );
            }
            std::thread::sleep(PAUSE);
            self.rig.cx.advance_clock(PAUSE);
        }
    }

    fn view_in(&mut self, window: &Window) -> Option<Entity<TerminalView>> {
        let surface = self.surface;
        self.rig
            .cx
            .read(|cx| match window.read(cx).layout.surface(surface) {
                Some(PaneSurface::Terminal(view)) => Some(view),
                _ => None,
            })
    }

    fn shown_in(&mut self, window: &Window) -> (SessionId, HostLinkState) {
        let view = self.view_in(window).expect("the window shows the pane");
        self.rig.cx.read(|cx| {
            let terminal = &view.read(cx).terminal;
            (terminal.session_id.clone(), terminal.host_link.clone())
        })
    }

    fn runs(&self, session: &SessionId) -> bool {
        self.server()
            .host()
            .inspect(session)
            .is_ok_and(|known| known.live)
    }

    fn running(&self) -> Vec<SessionId> {
        self.server()
            .host()
            .list(None)
            .into_iter()
            .filter(|known| known.live)
            .map(|known| known.manifest.session)
            .collect()
    }

    fn all_show_one_running_program(
        &mut self,
        windows: &[Window],
        before: &SessionId,
    ) -> SessionId {
        self.until(windows, "every window shows the new program", |bench| {
            let Some(bound) = bench.shown_by_the_server().1 else {
                return false;
            };
            bound != *before
                && bench.runs(&bound)
                && windows.iter().all(|window| {
                    bench.shown_in(window) == (bound.clone(), HostLinkState::Attached)
                })
        });
        self.shown_by_the_server().1.expect("a bound program")
    }

    fn attached(&mut self, windows: &[Window]) -> SessionId {
        self.until(windows, "the program is attached", |bench| {
            windows
                .iter()
                .all(|window| bench.shown_in(window).1 == HostLinkState::Attached)
        });
        self.shown_by_the_server().1.expect("a bound program")
    }

    fn lose(&mut self, session: &SessionId, windows: &[Window]) {
        for gone in self
            .server()
            .host()
            .stop_and_remove_all(&[(session.clone(), None)])
        {
            gone.expect("the program and its record go");
        }
        self.until(windows, "the windows see the end", |bench| {
            windows
                .iter()
                .all(|window| matches!(bench.shown_in(window).1, HostLinkState::Ended(_)))
        });
        for window in windows {
            if !self.offers_a_new_terminal(window) {
                self.press_the_bar(window);
            }
        }
        self.until(windows, "the session is known as lost", |bench| {
            windows
                .iter()
                .all(|window| bench.offers_a_new_terminal(window))
        });
    }

    fn offers_a_new_terminal(&mut self, window: &Window) -> bool {
        matches!(self.shown_in(window).1, HostLinkState::Ended(end)
            if end.action_label() == Some("New terminal"))
    }

    fn use_shell(&mut self, shell: &std::path::Path) {
        let config = json!({"default_shell": shell, "shell_integration": false});
        let config = serde_json::from_value(config).expect("a config");
        self.rig
            .cx
            .update(|_, cx| crate::config_snapshot::publish(&config, cx));
    }

    fn press_the_bar(&mut self, window: &Window) {
        let view = self.view_in(window).expect("the window shows the pane");
        self.rig
            .cx
            .update(|_, cx| view.update(cx, |view, cx| view.resume_hosted_session(cx)));
    }

    fn stop_the_program(&mut self, windows: &[Window]) -> SessionId {
        let session = self.attached(windows);
        self.end(&session);
        self.until(windows, "the windows offer a restart", |bench| {
            windows.iter().all(|window| {
                matches!(bench.shown_in(window).1, HostLinkState::Ended(end)
                    if end.action_label() == Some("Restart"))
            })
        });
        session
    }

    fn end(&self, session: &SessionId) {
        let killed = if cfg!(windows) {
            "exit -1073741510\r"
        } else {
            "kill -9 $$\r"
        };
        let host = self.server().host();
        host.input(session, None, killed.into())
            .expect("the program reads");
        let deadline = Instant::now() + PATIENCE;
        while self.runs(session) {
            assert!(Instant::now() < deadline, "the program never ended");
            std::thread::sleep(PAUSE);
        }
    }

    fn restart_from_a_script(&self, session: &SessionId) {
        call(
            &self.server().endpoint,
            "session.restart",
            json!({"session": session}),
            PATIENCE,
        );
        let deadline = Instant::now() + PATIENCE;
        while self
            .server()
            .host()
            .inspect(session)
            .is_ok_and(|known| known.pending_launch)
        {
            assert!(Instant::now() < deadline, "the program never started");
            std::thread::sleep(PAUSE);
        }
    }

    fn generation(&self, session: &SessionId) -> u64 {
        self.server()
            .host()
            .inspect(session)
            .expect("the session")
            .manifest
            .generation
            .get()
    }

    fn shown_generation(&mut self, window: &Window) -> Option<u64> {
        let view = self.view_in(window).expect("the window shows the pane");
        self.rig.cx.read(|cx| {
            let hosted = view.read(cx).terminal.hosted.as_ref();
            hosted.map(|hosted| hosted.generation.get())
        })
    }

    fn all_show_generation(&mut self, windows: &[Window], session: &SessionId, generation: u64) {
        self.until(windows, "every window shows the new program", |bench| {
            windows.iter().all(|window| {
                bench.shown_in(window) == (session.clone(), HostLinkState::Attached)
                    && bench.shown_generation(window) == Some(generation)
            })
        });
        assert_eq!(self.generation(session), generation);
        assert_eq!(
            self.running()
                .iter()
                .filter(|known| *known == session)
                .count(),
            1
        );
    }

    fn print(&self, session: &SessionId, marker: &str) {
        let host = self.server().host();
        host.input(session, None, format!("echo {marker}\r").into_bytes())
            .expect("the program reads");
        let deadline = Instant::now() + PATIENCE;
        while !host
            .text(session)
            .is_ok_and(|shown| shown.text.matches(marker).count() > 1)
        {
            assert!(Instant::now() < deadline, "{marker} never showed");
            std::thread::sleep(PAUSE);
        }
    }

    fn lay_out(&mut self, window: &Window, cols: usize, rows: usize) {
        let view = self.view_in(window).expect("the window shows the pane");
        self.rig
            .cx
            .read(|cx| view.read(cx).lay_out_for_test(cols, rows));
    }

    fn runs_at(&mut self, windows: &[Window], session: &SessionId, size: (u16, u16)) {
        self.until(windows, "the program has the size of its window", |bench| {
            let host = bench.server().host();
            host.inspect(session)
                .is_ok_and(|known| (known.manifest.launch.cols, known.manifest.launch.rows) == size)
        });
    }

    fn text_in(&mut self, window: &Window) -> String {
        let view = self.view_in(window).expect("the window shows the pane");
        self.rig
            .cx
            .read(|cx| view.read(cx).all_text_for_test())
            .unwrap_or_default()
    }

    fn close(mut self, windows: Vec<Window>) {
        for window in &windows {
            self.act(window, |app, _| app.session_exit_pending = true);
        }
        let _ = self.server().host().request_shutdown(true);
        drop(windows);
        self.server.take().expect("the server").stop();
        self.rig.cx.run_until_parked_with_frame();
    }
}

#[derive(Clone, Copy)]
enum Moved {
    Tab,
    Pane,
    WholeTab,
    WholeTabByTheApi,
}

fn workspace_of_the_surface(bench: &Bench) -> u64 {
    let state = bench.layout_of_the_server().state;
    let place = state.find_surface(bench.surface).expect("the surface");
    state.workspaces[place.workspace_index].id.0
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Opened {
    ByTheApi,
    FromTheWindow,
}

fn typed_text_reaches_the_program_after(moved: Moved, opened: Opened, cx: &mut TestAppContext) {
    let mut bench = Bench::open_in(Rig::mount_rendered(cx));
    let endpoint = bench.server().endpoint.clone();
    let drawn = bench.first_window();
    let other = bench.another_window();
    let windows = vec![drawn.clone(), other.clone()];
    let session = bench.attached(&windows);
    let folder = tempfile::tempdir().expect("a folder");
    match opened {
        Opened::ByTheApi => {
            let named = json!({"name": "beta"});
            call(&endpoint, "workspace.create", named, PATIENCE);
        }
        Opened::FromTheWindow => bench.act(&drawn, |app, cx| {
            app.open_workspace_folders(&[folder.path().to_path_buf()], cx);
        }),
    }
    bench.until(&windows, "both workspaces are shown", |bench| {
        bench.rig.cx.read(|cx| {
            [&drawn, &other]
                .iter()
                .all(|window| window.read(cx).workspaces.len() == 2)
        })
    });
    let state = bench.layout_of_the_server().state;
    let (alpha, beta) = (state.workspaces[0].id, state.workspaces[1].id);
    let placeholder = bench.rig.cx.read(|cx| drawn.read(cx).workspaces[1].id);
    assert_eq!(placeholder != beta.0, opened == Opened::FromTheWindow);
    let view = bench.view_in(&drawn).expect("the terminal");
    let group = bench.rig.cx.read(|cx| {
        crate::workspace::panes_across(&drawn.read(cx).workspaces)
            .into_iter()
            .find(|pane| pane.read(cx).contains_terminal(&view))
            .expect("the group")
    });
    bench.act(&drawn, |_, cx| {
        group.update(cx, |_, cx| {
            cx.emit(match moved {
                Moved::Tab => PaneEvent::NewTab,
                _ => PaneEvent::Split(crate::layout::SplitDirection::Vertical),
            });
        });
    });
    bench.until(&windows, "a second terminal beside the first", |bench| {
        bench.layout_of_the_server().state.workspaces[0]
            .panes()
            .count()
            == 2
            && bench
                .rig
                .cx
                .read(|cx| drawn.read(cx).layout.sync.is_settled())
    });
    let pane_id = group.entity_id().as_u64();
    let surface_id = view.entity_id().as_u64();
    bench.rig.act(|app, window, cx| match moved {
        Moved::Tab => {
            let drag = SurfaceDrag {
                pane_id,
                surface_id,
                title: "a".into(),
                icon: "icons/terminal.svg".into(),
            };
            app.move_surface_to_new_tab(&drag, 1, 1, window, cx);
        }
        Moved::Pane => app.move_pane_to_new_tab(pane_id, 1, 1, window, cx),
        Moved::WholeTab => {
            let drag = TabDrag {
                workspace_id: app.workspaces[0].id,
                tab_id: app.workspaces[0].tabs()[0].id,
            };
            app.move_tab_to_workspace(&drag, 1, 1, window, cx);
        }
        Moved::WholeTabByTheApi => {
            let tab = app.layout.model().state().workspaces[0].tabs[0].id;
            let op = json!({"op": "move_tab", "tab": tab, "workspace": beta, "focus": true});
            call(&endpoint, "layout.apply", json!({"ops": [op]}), PATIENCE);
        }
    });
    bench.until(&windows, "every window shows the move", |bench| {
        let surface = bench.surface;
        bench.rig.cx.read(|cx| {
            [&drawn, &other].iter().all(|window| {
                let layout = &window.read(cx).layout;
                let state = layout.model().state();
                layout.sync.is_settled()
                    && state
                        .find_surface(surface)
                        .is_some_and(|place| state.workspaces[place.workspace_index].id == beta)
            })
        })
    });
    assert_ne!(alpha, beta);
    for window in &windows {
        let held = bench
            .view_in(window)
            .expect("the window shows the terminal");
        bench.rig.cx.read(|cx| {
            let shown_in = window.read(cx).workspaces[1].id;
            let group = window.read(cx).workspaces[1]
                .collect_panes()
                .into_iter()
                .find(|pane| pane.read(cx).contains_terminal(&held))
                .expect("the group of the terminal");
            assert_eq!(held.read(cx).launch_workspace_id(), shown_in);
            assert_eq!(group.read(cx).workspace_id, shown_in);
        });
    }
    assert_eq!(workspace_of_the_surface(&bench), beta.0);

    bench.rig.act(|_, window, cx| {
        window.activate_window();
        view.read(cx).focus_handle(cx).focus(window, cx);
    });
    bench.rig.act(|_, window, _| window.refresh());
    bench.rig.cx.simulate_input("drawn");
    let reads = |bench: &Bench, text: &str| {
        let shown = bench.server().host().text(&session);
        shown.is_ok_and(|shown| shown.text.contains(text))
    };
    bench.until(&windows, "the program reads the drawn window", |bench| {
        reads(bench, "drawn")
    });
    let elsewhere = bench.view_in(&other).expect("the other window shows it");
    bench.rig.cx.update(|_, cx| {
        elsewhere.update(cx, |view, _| view.commit_text("other"));
    });
    bench.until(&windows, "the program reads the other window", |bench| {
        reads(bench, "drawnother")
    });
    bench.close(windows);
}

#[gpui::test]
fn a_tab_moved_to_another_workspace_still_reads_what_is_typed(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(a_tab_moved_to_another_workspace_still_reads_what_is_typed) {
        return;
    }
    typed_text_reaches_the_program_after(Moved::Tab, Opened::ByTheApi, cx);
}

#[gpui::test]
fn a_pane_moved_to_another_workspace_still_reads_what_is_typed(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(a_pane_moved_to_another_workspace_still_reads_what_is_typed) {
        return;
    }
    typed_text_reaches_the_program_after(Moved::Pane, Opened::ByTheApi, cx);
}

#[gpui::test]
fn a_whole_tab_moved_to_another_workspace_still_reads_what_is_typed(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(a_whole_tab_moved_to_another_workspace_still_reads_what_is_typed)
    {
        return;
    }
    typed_text_reaches_the_program_after(Moved::WholeTab, Opened::ByTheApi, cx);
}

#[gpui::test]
fn a_tab_the_api_moves_to_another_workspace_still_reads_what_is_typed(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        a_tab_the_api_moves_to_another_workspace_still_reads_what_is_typed,
    ) {
        return;
    }
    typed_text_reaches_the_program_after(Moved::WholeTabByTheApi, Opened::ByTheApi, cx);
}

#[gpui::test]
fn a_tab_moved_to_a_folder_opened_in_the_window_still_reads_what_is_typed(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        a_tab_moved_to_a_folder_opened_in_the_window_still_reads_what_is_typed,
    ) {
        return;
    }
    typed_text_reaches_the_program_after(Moved::Tab, Opened::FromTheWindow, cx);
}

#[gpui::test]
fn a_changes_dock_terminal_receives_keys_outside_the_layout(cx: &mut TestAppContext) {
    if !super::ran_in_its_own_home(a_changes_dock_terminal_receives_keys_outside_the_layout) {
        a_changes_dock_terminal_receives_input(cx, false);
    }
}

#[gpui::test]
fn a_changes_dock_terminal_in_a_window_created_workspace_receives_input(cx: &mut TestAppContext) {
    if !super::ran_in_its_own_home(
        a_changes_dock_terminal_in_a_window_created_workspace_receives_input,
    ) {
        a_changes_dock_terminal_receives_input(cx, true);
    }
}

#[gpui::test]
fn closing_a_workspace_stops_a_dock_terminal_still_attaching(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(closing_a_workspace_stops_a_dock_terminal_still_attaching) {
        return;
    }
    struct ReleaseAttach;
    impl Drop for ReleaseAttach {
        fn drop(&mut self) {
            *HELD_ATTACH_FOR_TEST.lock().expect("the held attach") = None;
        }
    }

    let mut bench = Bench::open_in(Rig::mount_rendered(cx));
    bench
        .rig
        .cx
        .update(|_, cx| cx.remove_global::<crate::app::fake_host::FakeHost>());
    let windows = [bench.first_window()];
    let kept = bench.attached(&windows);
    let folder = tempfile::tempdir().expect("the workspace owning the dock");
    let cwd = folder.path().to_string_lossy().into_owned();
    bench.rig.act(|app, _, cx| {
        app.open_workspace_folders(&[folder.path().to_path_buf()], cx);
    });
    bench.until(&windows, "the dock's workspace is shown", |bench| {
        bench.rig.act(|app, _, _| {
            app.active_workspace()
                .is_some_and(|workspace| workspace.cwd == cwd)
        })
    });
    let held = ReleaseAttach;
    let session = bench.rig.act(|app, window, cx| {
        app.open_diff_dock_panel(cwd.clone(), cx);
        app.open_diff_terminal_tab(window, cx);
        let Some(crate::app::diff_dock::DiffDockTab::Terminal(terminal)) =
            app.diff_dock.diff_tabs.last()
        else {
            panic!("the dock opens a terminal");
        };
        let session = terminal.read(cx).terminal.session_id.clone();
        *HELD_ATTACH_FOR_TEST.lock().expect("the held attach") = Some(session.clone());
        session
    });
    bench.until(&windows, "the server starts the dock program", |bench| {
        bench
            .server()
            .host()
            .inspect(&session)
            .is_ok_and(|known| known.live)
    });
    let process = bench
        .server()
        .host()
        .inspect(&session)
        .expect("the dock session")
        .manifest
        .process
        .expect("the dock process");
    bench.rig.act(|app, window, cx| {
        let index = app
            .workspaces
            .iter()
            .position(|workspace| workspace.cwd == cwd)
            .expect("the dock's workspace");
        app.remove_workspace(index, 0, Some(window), cx);
    });
    bench.until(&windows, "the dock's workspace is closed", |bench| {
        bench
            .rig
            .act(|app, _, _| app.workspaces.iter().all(|workspace| workspace.cwd != cwd))
    });
    drop(held);
    bench.until(&windows, "the dock process ends", |_| {
        !process.is_provably_live()
    });
    assert!(
        bench
            .server()
            .host()
            .inspect(&kept)
            .is_ok_and(|known| known.live)
    );
    bench.close(windows.to_vec());
}

fn a_changes_dock_terminal_receives_input(cx: &mut TestAppContext, from_window: bool) {
    let mut bench = Bench::open_in(Rig::mount_rendered(cx));
    bench
        .rig
        .cx
        .update(|_, cx| cx.remove_global::<crate::app::fake_host::FakeHost>());
    let drawn = bench.first_window();
    let windows = [drawn];
    let other_pane = bench.attached(&windows);
    bench.rig.act(|app, _, _| app.start_lua_config_stream());
    bench.until(
        &windows,
        "the window is listening for terminal shortcuts",
        |bench| {
            bench.rig.act(|app, _, cx| {
                app.process_lua_config_frames(cx);
                app.lua_config_reachable()
            })
        },
    );
    let other = tempfile::tempdir().expect("another workspace");
    let workspace_in_window = other.path().to_string_lossy().into_owned();
    let cwd = if from_window {
        bench.rig.act(|app, _, cx| {
            app.open_workspace_folders(&[other.path().to_path_buf()], cx);
        });
        bench.until(&windows, "the window created the workspace", |bench| {
            bench.rig.cx.read(|cx| {
                windows[0]
                    .read(cx)
                    .active_workspace()
                    .is_some_and(|workspace| workspace.cwd == workspace_in_window)
            })
        });
        bench.rig.act(|app, window, cx| {
            app.handle_new_tab(&crate::NewTab, window, cx);
        });
        bench.until(
            &windows,
            "the window workspace has its own terminal",
            |bench| {
                bench
                    .layout_of_the_server()
                    .state
                    .workspaces
                    .get(1)
                    .is_some_and(|workspace| {
                        workspace
                            .panes()
                            .any(|pane| pane.surface.session().is_some())
                    })
            },
        );
        workspace_in_window
    } else {
        bench.rig.cx.read(|cx| {
            let workspace = windows[0].read(cx).active_workspace();
            workspace.expect("the workspace of the bench").cwd.clone()
        })
    };
    let terminal = bench.rig.act(|app, window, cx| {
        crate::ui_primitives::set_reduce_motion(true, cx);
        window.activate_window();
        app.open_diff_dock_panel(cwd.clone(), cx);
        app.open_diff_terminal_tab(window, cx);
        let Some(crate::app::diff_dock::DiffDockTab::Terminal(terminal)) =
            app.diff_dock.diff_tabs.last()
        else {
            panic!("the changes dock opens a terminal");
        };
        terminal.clone()
    });
    crate::terminal::view::SharedTerminal::wait_attached(&terminal, &mut bench.rig.cx);
    let session = terminal.read_with(&bench.rig.cx, |view, _| view.terminal.session_id.clone());
    bench.rig.act(|app, window, cx| {
        app.focus_diff_tab(app.diff_dock.diff_active_tab, window, cx);
        window.refresh();
    });
    assert!(
        bench.rig.act(|_, window, cx| {
            terminal.read(cx).scroll_replay_point().is_some()
                && terminal.read(cx).focus_handle(cx).is_focused(window)
        }),
        "the open dock holds the keyboard focus"
    );
    bench
        .rig
        .cx
        .simulate_keystrokes("e c h o space d o c k enter");
    bench.until(
        &windows,
        "the dock program prints the typed word",
        |bench| {
            bench
                .server()
                .host()
                .text(&session)
                .is_ok_and(|shown| shown.text.lines().any(|line| line.trim() == "dock"))
        },
    );
    let process = bench
        .server()
        .host()
        .inspect(&session)
        .expect("the dock shell")
        .manifest
        .process
        .expect("the dock shell process");
    bench.rig.act(|app, window, cx| {
        app.dismiss_diff_dock_panel(cx);
        assert!(!app.diff_dock_visible());
        app.open_diff_dock_panel(cwd.clone(), cx);
        app.focus_diff_tab(app.diff_dock.diff_active_tab, window, cx);
        window.refresh();
    });
    assert_eq!(
        bench
            .server()
            .host()
            .inspect(&session)
            .expect("the reopened dock shell")
            .manifest
            .process,
        Some(process),
    );
    bench.rig.cx.platform().write_clipboard(
        gpui::ClipboardKind::Standard,
        gpui::ClipboardItem::new_string("echo pasted".to_owned()),
    );
    bench.rig.cx.dispatch_action(crate::TerminalPaste);
    bench.until(&windows, "the pasted command reaches the dock", |bench| {
        bench
            .server()
            .host()
            .text(&session)
            .is_ok_and(|shown| shown.text.contains("echo pasted"))
    });
    bench.rig.cx.simulate_keystrokes("enter");
    bench.until(
        &windows,
        "the dock program prints the pasted word",
        |bench| {
            bench
                .server()
                .host()
                .text(&session)
                .is_ok_and(|shown| shown.text.lines().any(|line| line.trim() == "pasted"))
        },
    );
    let dock = bench.rig.act(|app, window, cx| {
        window.focus(&app.welcome_focus, cx);
        terminal
            .read(cx)
            .scroll_replay_point()
            .expect("the rendered dock terminal")
    });
    bench
        .rig
        .cx
        .simulate_mouse_down(dock, gpui::MouseButton::Left, gpui::Modifiers::none());
    bench
        .rig
        .cx
        .simulate_mouse_up(dock, gpui::MouseButton::Left, gpui::Modifiers::none());
    assert!(
        bench
            .rig
            .act(|_, window, cx| { terminal.read(cx).focus_handle(cx).is_focused(window) })
    );
    crate::terminal::view::select_word(&terminal, &mut bench.rig.cx, "pasted");
    bench.rig.cx.platform().write_clipboard(
        gpui::ClipboardKind::Standard,
        gpui::ClipboardItem::new_string("old clipboard".to_owned()),
    );
    bench
        .rig
        .cx
        .simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-shift-c"
        });
    bench.until(
        &windows,
        "the copy shortcut copies the dock selection",
        |bench| {
            bench
                .rig
                .act(|app, _, cx| app.process_lua_config_frames(cx));
            bench
                .rig
                .cx
                .platform()
                .read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|item| item.text())
                .as_deref()
                == Some("pasted")
        },
    );
    let pane_text = bench
        .server()
        .host()
        .text(&other_pane)
        .expect("the other pane");
    assert!(!pane_text.text.contains("echo dock"));
    assert!(!pane_text.text.contains("echo pasted"));
    if !from_window {
        bench
            .rig
            .act(|app, _, cx| app.open_workspace_folders(&[other.path().to_path_buf()], cx));
    }
    bench.until(&windows, "the window has another workspace", |bench| {
        bench
            .rig
            .cx
            .read(|cx| windows[0].read(cx).workspaces.len() == 2)
    });
    bench.rig.act(|app, window, cx| {
        let index = app
            .workspaces
            .iter()
            .position(|workspace| workspace.cwd == cwd)
            .expect("the workspace owning the dock");
        app.remove_workspace(index, 0, Some(window), cx);
    });
    bench.until(
        &windows,
        "the closed workspace leaves no dock process",
        |bench| {
            bench
                .server()
                .host()
                .list(None)
                .iter()
                .all(|row| row.manifest.session != session || !row.live)
        },
    );
    bench.close(windows.to_vec());
}

#[gpui::test]
fn a_folder_opened_in_the_window_reads_what_is_typed_under_the_id_of_the_server(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        a_folder_opened_in_the_window_reads_what_is_typed_under_the_id_of_the_server,
    ) {
        return;
    }
    let mut bench = Bench::open_in(Rig::mount_rendered(cx));
    let drawn = bench.first_window();
    let windows = vec![drawn.clone()];
    bench.attached(&windows);
    let folder = tempfile::tempdir().expect("a folder");
    bench.act(&drawn, |app, cx| {
        app.open_workspace_folders(&[folder.path().to_path_buf()], cx);
    });
    bench.until(&windows, "the window shows the folder", |bench| {
        let shown = bench.rig.cx.read(|cx| drawn.read(cx).workspaces.len());
        shown == 2
    });
    bench
        .rig
        .act(|app, window, cx| app.handle_new_tab(&crate::NewTab, window, cx));
    bench.until(
        &windows,
        "the server holds the folder's terminal",
        |bench| {
            let state = bench.layout_of_the_server().state;
            state.workspaces.get(1).is_some_and(|opened| {
                let bound = opened.panes().next().map(|pane| pane.surface.clone());
                bound.is_some_and(|surface| surface.session().is_some())
            })
        },
    );
    let opened = bench.layout_of_the_server().state.workspaces[1].clone();
    bench.surface = opened.panes().next().expect("a pane").surface.id;
    bench.until(
        &windows,
        "the window shows the folder's terminal",
        |bench| {
            bench.view_in(&drawn).is_some()
                && bench.shown_in(&drawn).1 == HostLinkState::Attached
                && bench.rig.cx.read(|cx| drawn.read(cx).workspaces.len() == 2)
        },
    );
    let surface = opened.panes().next().expect("a pane").surface.clone();
    let session = surface.session().expect("a program").clone();
    let view = bench.view_in(&drawn).expect("the terminal");
    let reads = |bench: &Bench, text: &str| {
        let shown = bench.server().host().text(&session);
        shown.is_ok_and(|shown| shown.text.contains(text))
    };

    let (context, named) = bench.rig.act(|app, window, cx| {
        assert_ne!(app.workspaces[1].id, opened.id.0);
        let named: Vec<_> = app
            .collect_surface_meta(cx)
            .into_iter()
            .filter(|shown| shown.surface_id == surface.id.0)
            .map(|shown| shown.workspace_id)
            .collect();
        (app.focused_invoke_context("palette", window, cx), named)
    });
    assert_eq!(context.workspace_id, Some(opened.id.0));
    assert_eq!(context.tab_id, Some(opened.tabs[0].id.0));
    assert_eq!(named, [Some(opened.id.0)]);

    bench.rig.act(|_, window, cx| {
        window.activate_window();
        view.read(cx).focus_handle(cx).focus(window, cx);
    });
    bench.rig.act(|_, window, _| window.refresh());
    bench.rig.cx.simulate_input("typed");
    bench.until(&windows, "the program reads the keys", |bench| {
        reads(bench, "typed")
    });
    let asked = if cfg!(windows) {
        "\recho in[%PANEFLOW_WORKSPACE_ID%]\r"
    } else {
        "\recho in[$PANEFLOW_WORKSPACE_ID]\r"
    };
    bench.rig.cx.update(|_, cx| {
        view.read(cx).write_text(asked).expect("the line is sent");
    });
    let told = format!("in[{}]", opened.id.0);
    bench.until(&windows, "the program knows its workspace", |bench| {
        reads(bench, &told)
    });
    bench.close(windows);
}

#[gpui::test]
fn keys_typed_before_the_window_learns_of_a_move_reach_the_program_in_order(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        keys_typed_before_the_window_learns_of_a_move_reach_the_program_in_order,
    ) {
        return;
    }
    let mut bench = Bench::open(cx);
    let endpoint = bench.server().endpoint.clone();
    let window = bench.first_window();
    let windows = vec![window.clone()];
    let session = bench.attached(&windows);
    let named = json!({"name": "beta"});
    call(&endpoint, "workspace.create", named, PATIENCE);
    bench.until(&windows, "both workspaces are shown", |bench| {
        let shown = bench.rig.cx.read(|cx| window.read(cx).workspaces.len());
        shown == 2
    });
    let state = bench.layout_of_the_server().state;
    let (alpha, beta) = (&state.workspaces[0], &state.workspaces[1]);
    let view = bench.view_in(&window).expect("the terminal");

    let op = json!({"op": "move_tab", "tab": alpha.tabs[0].id, "workspace": beta.id});
    call(&endpoint, "layout.apply", json!({"ops": [op]}), PATIENCE);
    assert_eq!(workspace_of_the_surface(&bench), beta.id.0);
    for letter in ["b", "u", "r", "s", "t"] {
        bench.rig.cx.update(|_, cx| {
            view.update(cx, |view, _| view.commit_text(letter));
        });
        std::thread::sleep(PAUSE);
    }
    bench.rig.cx.update(|_, cx| {
        view.update(cx, |view, _| view.paste_for_test("pasted"));
    });
    std::thread::sleep(PAUSE * 5);
    bench.until(
        &windows,
        "the program reads every key and the paste",
        |bench| {
            let shown = bench.server().host().text(&session);
            shown.is_ok_and(|shown| shown.text.contains("burstpasted"))
        },
    );
    bench.close(windows);
}

fn a_detached_terminal_keeps_what_is_typed(cx: &mut TestAppContext, window_learns_late: bool) {
    let mut bench = Bench::open(cx);
    let endpoint = bench.server().endpoint.clone();
    let window = bench.first_window();
    let windows = vec![window.clone()];
    let session = bench.attached(&windows);
    let tab = json!({"variant": "terminal.shell"});
    call(&endpoint, "surface.create", tab, PATIENCE);
    call(
        &endpoint,
        "workspace.create",
        json!({"name": "beta"}),
        PATIENCE,
    );
    bench.until(&windows, "both workspaces are shown", |bench| {
        let shown = bench.rig.cx.read(|cx| window.read(cx).workspaces.len());
        shown == 2
    });
    let surface = bench.surface;
    let beta = bench.layout_of_the_server().state.workspaces[1].id;
    let type_marks = |bench: &mut Bench, count: usize| {
        let view = bench.view_in(&window).expect("the terminal");
        bench.rig.cx.update(|_, cx| {
            view.update(cx, |view, _| {
                for _ in 0..count {
                    view.commit_text("#");
                }
            });
        });
    };
    let program_reads = |bench: &mut Bench, count: usize| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let shown = bench.server().host().text(&session).expect("the program");
            let read = shown.text.matches('#').count();
            if read == count {
                break;
            }
            assert!(Instant::now() < deadline, "{read} of {count} keys");
            std::thread::sleep(PAUSE);
        }
    };
    let detach = || {
        let at = json!({"surface_id": surface.0});
        call(&endpoint, "surface.detach", at, PATIENCE);
    };
    let place = || {
        let at = json!({"surface_id": surface.0, "workspace_id": beta.0});
        call(&endpoint, "surface.place", at, PATIENCE);
    };

    detach();
    std::thread::sleep(PAUSE * 10);
    let view = bench.view_in(&window).expect("the terminal");
    let busy = (!window_learns_late).then(|| {
        let terminal = bench
            .rig
            .cx
            .read(|cx| view.read(cx).terminal.session_backend());
        terminal.hold_runtime_for_test()
    });
    drop(view);
    type_marks(&mut bench, 100);
    if window_learns_late {
        program_reads(&mut bench, 100);
        place();
        assert_eq!(workspace_of_the_surface(&bench), beta.0);
        type_marks(&mut bench, 100);
        program_reads(&mut bench, 200);
    } else {
        bench.until(&windows, "the terminal leaves the window", |bench| {
            bench.view_in(&window).is_none()
        });
        busy.expect("a busy terminal").release();
        program_reads(&mut bench, 100);
        place();
    }
    bench.until(&windows, "the window shows the terminal in beta", |bench| {
        bench.view_in(&window).is_some()
            && bench.shown_in(&window).1 == HostLinkState::Attached
            && bench.rig.cx.read(|cx| {
                let state = window.read(cx).layout.model().state();
                let place = state.find_surface(surface);
                place.is_some_and(|place| state.workspaces[place.workspace_index].id == beta)
            })
    });
    type_marks(&mut bench, 100);
    program_reads(&mut bench, if window_learns_late { 300 } else { 200 });
    bench.close(windows);
}

#[gpui::test]
fn keys_typed_as_a_terminal_leaves_its_tab_all_reach_the_program(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(keys_typed_as_a_terminal_leaves_its_tab_all_reach_the_program) {
        return;
    }
    a_detached_terminal_keeps_what_is_typed(cx, false);
}

#[gpui::test]
fn keys_typed_as_a_detached_terminal_joins_a_tab_all_reach_the_program(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        keys_typed_as_a_detached_terminal_joins_a_tab_all_reach_the_program,
    ) {
        return;
    }
    a_detached_terminal_keeps_what_is_typed(cx, true);
}

#[gpui::test]
fn a_burst_typed_while_the_program_is_slow_to_read_survives_a_join(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(a_burst_typed_while_the_program_is_slow_to_read_survives_a_join) {
        return;
    }
    let mut bench = Bench::open(cx);
    let endpoint = bench.server().endpoint.clone();
    let window = bench.first_window();
    let windows = vec![window.clone()];
    let session = bench.attached(&windows);
    let tab = json!({"variant": "terminal.shell"});
    call(&endpoint, "surface.create", tab, PATIENCE);
    let named = json!({"name": "beta"});
    call(&endpoint, "workspace.create", named, PATIENCE);
    bench.until(&windows, "both workspaces are shown", |bench| {
        let shown = bench.rig.cx.read(|cx| window.read(cx).workspaces.len());
        shown == 2
    });
    let surface = bench.surface;
    let beta = bench.layout_of_the_server().state.workspaces[1].id;
    let line: String = ('a'..='z').cycle().take(300).collect();
    let queued = |bench: &Bench| {
        let report = bench.server().host().resource_report();
        let known = report
            .sessions
            .into_iter()
            .find(|known| known.session == session);
        known
            .and_then(|known| known.runtime)
            .map_or(0, |runtime| runtime.input_queued_bytes)
    };
    let type_part = |bench: &mut Bench, part: std::ops::Range<usize>| {
        let view = bench.view_in(&window).expect("the terminal");
        bench.rig.cx.update(|_, cx| {
            view.update(cx, |view, _| {
                for key in line[part.clone()].chars() {
                    view.commit_text(&key.to_string());
                }
            });
        });
        let deadline = Instant::now() + PATIENCE;
        while queued(bench) < part.end && Instant::now() < deadline {
            std::thread::sleep(PAUSE);
        }
        assert_eq!(queued(bench), part.end, "the server takes every key");
    };

    let slow = bench
        .server()
        .host()
        .hold_input_for_test(&session)
        .expect("a running program");
    let at = json!({"surface_id": surface.0});
    call(&endpoint, "surface.detach", at, PATIENCE);
    type_part(&mut bench, 0..100);
    let at = json!({"surface_id": surface.0, "workspace_id": beta.0});
    call(&endpoint, "surface.place", at, PATIENCE);
    type_part(&mut bench, 100..200);
    bench.until(&windows, "the window shows the terminal in beta", |bench| {
        bench.view_in(&window).is_some()
            && bench.shown_in(&window).1 == HostLinkState::Attached
            && bench.rig.cx.read(|cx| {
                let state = window.read(cx).layout.model().state();
                let place = state.find_surface(surface);
                place.is_some_and(|place| state.workspaces[place.workspace_index].id == beta)
            })
    });
    type_part(&mut bench, 200..300);
    drop(slow);
    bench.until(&windows, "the program reads the line in order", |bench| {
        let shown = bench.server().host().text(&session);
        shown.is_ok_and(|shown| shown.text.contains(&line))
    });
    bench.close(windows);
}

#[gpui::test]
fn a_new_terminal_on_a_lost_session_is_the_program_every_window_shows(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        a_new_terminal_on_a_lost_session_is_the_program_every_window_shows,
    ) {
        return;
    }
    let mut bench = Bench::open(cx);
    let first = bench.first_window();
    let second = bench.another_window();
    let mut windows = vec![first.clone(), second];
    let lost = bench.attached(&windows);
    bench.lose(&lost, &windows);
    bench.press_the_bar(&first);
    let started = bench.all_show_one_running_program(&windows, &lost);
    assert_eq!(bench.running(), std::slice::from_ref(&started));

    let reopened = bench.another_window();
    windows.push(reopened);
    assert_eq!(bench.attached(&windows), started);
    assert_eq!(bench.running(), [started]);
    bench.close(windows);
}

#[gpui::test]
fn a_pane_started_again_in_another_folder_keeps_its_program_in_every_window(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        a_pane_started_again_in_another_folder_keeps_its_program_in_every_window,
    ) {
        return;
    }
    let mut bench = Bench::open(cx);
    let windows = vec![bench.first_window(), bench.another_window()];
    let before = bench.attached(&windows);
    let moved_to: PathBuf = bench.folder.path().join("repository");
    std::fs::create_dir(&moved_to).expect("the other folder");
    let view = bench.view_in(&windows[0]).expect("the pane");
    let folder = moved_to.clone();
    bench
        .rig
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.relaunch_in(folder, cx)));
    bench
        .server()
        .host()
        .stop(&before, None)
        .expect("the program stops");
    let started = bench.all_show_one_running_program(&windows, &before);
    let cwd = bench
        .server()
        .host()
        .inspect(&started)
        .expect("the new program")
        .manifest
        .cwd;
    assert_eq!(
        std::fs::canonicalize(cwd).expect("the program's folder"),
        std::fs::canonicalize(moved_to).expect("the other folder")
    );
    bench.close(windows);
}

const STUBBORN_SHELL: &str = "stubborn-shell";
#[gpui::test]
fn a_port_opened_in_a_terminal_shows_in_the_menu_of_every_window_until_it_closes(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        a_port_opened_in_a_terminal_shows_in_the_menu_of_every_window_until_it_closes,
    ) {
        return;
    }
    let mut bench = Bench::open(cx);
    let first = bench.first_window();
    let session = bench.attached(std::slice::from_ref(&first));
    let program = std::env::current_exe().unwrap();
    let program = format!("{} :", program.file_stem().unwrap().to_str().unwrap());
    let listed = |bench: &mut Bench, window: &Window| {
        let menu = bench
            .rig
            .cx
            .read(|cx| window.read(cx).workspace_menu(0, cx).labels_for_test());
        menu.iter().any(|label| label.starts_with(&program))
    };
    assert!(!listed(&mut bench, &first));

    let line = listen_until_a_line_comes();
    let host = bench.server().host();
    host.input(&session, None, line.into_bytes())
        .expect("the shell reads");
    bench.until(
        std::slice::from_ref(&first),
        "the menu names the port",
        |bench| listed(bench, &first),
    );

    let late = bench.another_window();
    let windows = vec![first, late];
    bench.until(&windows, "a window opened later names it too", |bench| {
        listed(bench, &windows[1])
    });

    let host = bench.server().host();
    host.input(&session, None, b"\r".to_vec())
        .expect("the program reads");
    bench.until(&windows, "the port leaves both menus", |bench| {
        windows.iter().all(|window| !listed(bench, window))
    });
    bench.close(windows);
}

const STUBBORN_READY: &str = "STUBBORN_READY";

#[cfg(windows)]
#[ctor::ctor(unsafe, priority = late)]
fn outlive_the_console_when_named_so() {
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

    unsafe extern "system" fn hold(_: u32) -> i32 {
        std::thread::sleep(PATIENCE);
        1
    }

    let named_so = std::env::current_exe().is_ok_and(|program| {
        program
            .file_stem()
            .is_some_and(|name| name == STUBBORN_SHELL)
    });
    if named_so && unsafe { SetConsoleCtrlHandler(Some(hold), 1) } != 0 {
        println!("{STUBBORN_READY}");
        std::thread::sleep(PATIENCE * 10);
        std::process::exit(0);
    }
}

fn stubborn_shell(folder: &std::path::Path) -> PathBuf {
    let shell = folder.join(STUBBORN_SHELL).with_extension("exe");
    #[cfg(windows)]
    {
        let program = std::env::current_exe().expect("the test binary");
        std::fs::hard_link(&program, &shell)
            .or_else(|_| std::fs::copy(&program, &shell).map(drop))
            .expect("the stubborn shell");
    }
    #[cfg(unix)]
    {
        let script = format!(
            "#!/bin/sh\ntrap '' HUP INT TERM\necho {STUBBORN_READY}\nwhile :; do sleep 1; done\n"
        );
        std::fs::write(&shell, script).expect("the stubborn shell");
        std::fs::set_permissions(&shell, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("a shell that runs");
    }
    shell
}

#[gpui::test]
fn a_program_killed_by_a_stop_keeps_its_pane_and_offers_a_restart(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(a_program_killed_by_a_stop_keeps_its_pane_and_offers_a_restart) {
        return;
    }
    let mut bench = Bench::open(cx);
    let windows = vec![bench.first_window(), bench.another_window()];
    let lost = bench.attached(&windows);
    bench.lose(&lost, &windows);
    let shell = stubborn_shell(bench.folder.path());
    bench.use_shell(&shell);
    bench.press_the_bar(&windows[0]);
    let session = bench.all_show_one_running_program(&windows, &lost);
    bench.until(
        &windows,
        "the program ignores the end of its console",
        |bench| {
            bench
                .server()
                .host()
                .text(&session)
                .is_ok_and(|shown| shown.text.contains(STUBBORN_READY))
        },
    );

    bench
        .server()
        .host()
        .stop(&session, None)
        .expect("the program stops");

    bench.until(&windows, "every window hears of the end", |bench| {
        bench.shown_by_the_server_if_any().is_none()
            || windows.iter().all(|window| {
                matches!(bench.shown_in(window).1, HostLinkState::Ended(end)
                    if end.action_label() == Some("Restart"))
            })
    });
    bench.act(&windows[0], |app, cx| app.process_layout_client(cx));
    assert_eq!(
        bench.shown_by_the_server_if_any(),
        Some(session),
        "the pane closed with the program the server stopped"
    );
    bench.close(windows);
}

#[gpui::test]
fn a_late_answer_about_the_earlier_program_never_replaces_the_one_shown(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        a_late_answer_about_the_earlier_program_never_replaces_the_one_shown,
    ) {
        return;
    }
    let mut bench = Bench::open(cx);
    let windows = vec![bench.first_window()];
    let running = bench.attached(&windows);
    let gone = SessionId::new();
    *HELD_ATTACH_FOR_TEST.lock().expect("the held attach") = Some(gone.clone());
    let view = bench.view_in(&windows[0]).expect("the pane");
    let follow = |bench: &mut Bench, session: &SessionId| {
        let session = session.clone();
        bench
            .rig
            .cx
            .update(|_, cx| view.update(cx, |view, cx| view.follow_session(session, cx)));
        bench.rig.cx.run_until_parked_with_frame();
    };
    follow(&mut bench, &gone);
    std::thread::sleep(PAUSE * 10);
    follow(&mut bench, &running);
    bench.attached(&windows);

    *HELD_ATTACH_FOR_TEST.lock().expect("the held attach") = None;
    for _ in 0..100 {
        bench.act(&windows[0], |app, cx| app.process_layout_client(cx));
        std::thread::sleep(PAUSE);
    }

    assert_eq!(
        bench.shown_in(&windows[0]),
        (running, HostLinkState::Attached)
    );
    bench.close(windows);
}

#[gpui::test]
fn two_windows_that_start_the_same_pane_again_share_one_program(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(two_windows_that_start_the_same_pane_again_share_one_program) {
        return;
    }
    let mut bench = Bench::open(cx);
    let windows = vec![bench.first_window(), bench.another_window()];
    let lost = bench.attached(&windows);
    bench.lose(&lost, &windows);
    for window in &windows {
        bench.press_the_bar(window);
    }
    let started = bench.all_show_one_running_program(&windows, &lost);
    assert_eq!(bench.running(), [started]);
    bench.close(windows);
}

fn make_runnable(shell: &std::path::Path) {
    #[cfg(windows)]
    std::fs::copy(which::which("cmd.exe").expect("cmd.exe"), shell).expect("the shell");
    #[cfg(unix)]
    std::fs::write(shell, "#!/bin/sh\nexec /bin/sh\n").expect("the shell");
}

#[gpui::test]
fn a_new_terminal_that_first_failed_to_start_stays_the_program_of_its_pane(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        a_new_terminal_that_first_failed_to_start_stays_the_program_of_its_pane,
    ) {
        return;
    }
    let mut bench = Bench::open(cx);
    let first = bench.first_window();
    let second = bench.another_window();
    let mut windows = vec![first.clone(), second.clone()];
    let lost = bench.attached(&windows);
    bench.lose(&lost, &windows);

    let shell = bench.folder.path().join("shell.exe");
    std::fs::write(&shell, "#!/a missing interpreter\n").expect("the broken shell");
    #[cfg(unix)]
    std::fs::set_permissions(&shell, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("an executable file");
    bench.use_shell(&shell);
    bench.press_the_bar(&first);
    bench.until(&windows, "the start fails", |bench| {
        matches!(bench.shown_in(&first).1, HostLinkState::Unavailable(_))
    });
    make_runnable(&shell);
    bench.press_the_bar(&first);
    bench.until(&windows, "Retry finds the failed start", |bench| {
        matches!(bench.shown_in(&first).1, HostLinkState::Ended(end)
            if end.action_label() == Some("Restart"))
    });
    bench.press_the_bar(&first);
    bench.until(&windows, "the restarted program is attached", |bench| {
        bench.shown_in(&first).1 == HostLinkState::Attached
    });
    let restarted = bench.shown_in(&first).0;
    assert_eq!(bench.shown_by_the_server().1.as_ref(), Some(&restarted));
    assert_eq!(bench.shown_in(&second).0, restarted);
    let started = bench.all_show_one_running_program(&windows, &lost);
    assert_eq!(started, restarted);
    let window = Link::open(
        &bench.server().endpoint,
        LinkHello::new("app", "relaunch-test", "test"),
        |_, _| {},
    )
    .expect("the server answers");
    let swept = window
        .call("layout.sweep", json!({"live": true}), PATIENCE)
        .expect("the sweep runs");
    window.close();
    assert_eq!(swept["stopped"], json!([]));
    windows.push(bench.another_window());
    assert_eq!(bench.attached(&windows), started);
    assert_eq!(bench.running(), [started]);
    bench.close(windows);
}

#[gpui::test]
fn a_program_restarted_in_one_window_shows_in_the_others_without_a_click(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        a_program_restarted_in_one_window_shows_in_the_others_without_a_click,
    ) {
        return;
    }
    let mut bench = Bench::open(cx);
    let first = bench.first_window();
    let second = bench.another_window();
    let windows = vec![first.clone(), second.clone()];
    let session = bench.attached(&windows);
    bench.print(&session, "old-program");
    bench.stop_the_program(&windows);
    bench.until(&windows, "both windows keep the final text", |bench| {
        windows
            .iter()
            .all(|window| bench.text_in(window).contains("old-program"))
    });
    let reading = bench.view_in(&second).expect("the pane");
    bench.rig.cx.update(|_, cx| {
        reading.update(cx, |view, _| view.hold_a_selection_for_test());
    });

    bench.press_the_bar(&first);
    bench.all_show_generation(&windows, &session, 2);
    bench.print(&session, "new-program");
    bench.until(
        &windows,
        "both windows follow the same text rule",
        |bench| {
            let texts: Vec<_> = windows.iter().map(|window| bench.text_in(window)).collect();
            texts[0].matches("new-program").count() > 1 && texts[0] == texts[1]
        },
    );
    assert!(!bench.text_in(&second).contains("old-program"));
    assert!(
        !bench
            .rig
            .cx
            .read(|cx| reading.read(cx).holds_a_selection_for_test()),
        "a selection held over the old text does not go on in the new program"
    );
    assert_eq!(bench.running(), [session]);
    bench.close(windows);
}

#[gpui::test]
fn a_terminal_split_in_one_window_shows_alive_in_the_other(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(a_terminal_split_in_one_window_shows_alive_in_the_other) {
        return;
    }
    let mut bench = Bench::open(cx);
    let first = bench.first_window();
    let second = bench.another_window();
    let windows = vec![first.clone(), second.clone()];
    let beside = bench.attached(&windows);
    let known = bench.surface;
    bench.act(&first, |app, cx| {
        let pane = app.workspaces[0]
            .active_tab()
            .root
            .as_ref()
            .and_then(|root| root.first_leaf())
            .expect("a pane");
        app.split_pane_through_model(
            &pane,
            crate::layout::SplitDirection::Vertical,
            TerminalSurfaceProfile::Normal,
            SurfaceLaunch::default(),
            cx,
        )
        .expect("the pane splits");
    });
    let deadline = Instant::now() + PATIENCE;
    bench.surface = loop {
        let state = bench.layout_of_the_server().state;
        let opened = state.workspaces[0]
            .panes()
            .map(|pane| pane.surface.id)
            .find(|surface| *surface != known);
        if let Some(opened) = opened {
            break opened;
        }
        assert!(Instant::now() < deadline, "the server never split the pane");
        std::thread::sleep(PAUSE);
    };
    bench.until(&windows, "both windows show the new program", |bench| {
        windows.iter().all(|window| {
            bench.view_in(window).is_some() && bench.shown_in(window).1 == HostLinkState::Attached
        })
    });
    let opened = bench.shown_in(&first).0;
    assert_eq!(bench.shown_in(&second).0, opened);
    assert_ne!(opened, beside);
    bench.print(&opened, "new-program");
    bench.until(&windows, "both windows show its text", |bench| {
        windows
            .iter()
            .all(|window| bench.text_in(window).matches("new-program").count() > 1)
    });
    bench.close(windows);
}

#[gpui::test]
fn a_terminal_announced_before_its_program_starts_comes_alive_in_every_window(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        a_terminal_announced_before_its_program_starts_comes_alive_in_every_window,
    ) {
        return;
    }
    let mut bench = Bench::open(cx);
    let windows = vec![bench.first_window(), bench.another_window()];
    bench.attached(&windows);
    let known = bench.surface;
    let panes = |bench: &Bench| {
        bench.layout_of_the_server().state.workspaces[0]
            .panes()
            .map(|pane| (pane.id, pane.surface.id))
            .collect::<Vec<_>>()
    };
    let session = SessionId::new();
    call(
        &bench.server().endpoint,
        "layout.apply",
        json!({"ops": [{
            "op": "split", "target": panes(&bench)[0].0, "direction": "horizontal",
            "edge": "after", "focus": false,
            "pane": {"id": PLACEHOLDER_FLOOR, "active": 0, "surfaces": [{
                "id": PLACEHOLDER_FLOOR + 1,
                "definition": {"surface_type": "terminal", "session": session},
            }]},
        }]}),
        PATIENCE,
    );
    bench.surface = panes(&bench)
        .into_iter()
        .map(|(_, surface)| surface)
        .find(|surface| *surface != known)
        .expect("the announced pane");
    bench.until(&windows, "every window looks too early", |bench| {
        windows.iter().all(|window| {
            bench.view_in(window).is_some()
                && matches!(bench.shown_in(window).1, HostLinkState::Ended(_))
        })
    });
    let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    bench
        .server()
        .host()
        .create(paneflow_host::CreateSession {
            session: Some(session.clone()),
            shell: Some(shell.into()),
            cwd: Some(bench.folder.path().display().to_string()),
            ..Default::default()
        })
        .expect("the program starts");
    bench.until(&windows, "every window shows the program", |bench| {
        windows
            .iter()
            .all(|window| bench.shown_in(window) == (session.clone(), HostLinkState::Attached))
    });
    bench.close(windows);
}

#[gpui::test]
fn a_quit_that_stops_everything_closes_the_window_before_any_program_ends(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        a_quit_that_stops_everything_closes_the_window_before_any_program_ends,
    ) {
        return;
    }
    let mut bench = Bench::open_in(Rig::mount_rendered(cx));
    let windows = vec![bench.first_window()];
    let session = bench.attached(&windows);
    let stops = || crate::tray::SERVER_STOPS_FOR_TEST.load(Ordering::Acquire);
    let (closing, closed) = std::sync::mpsc::channel();
    let view = bench
        .view_in(&windows[0])
        .expect("the window shows the pane");
    bench.rig.cx.update(|_, cx| {
        cx.on_app_quit(move |cx| {
            let link = view.read(cx).terminal.host_link.clone();
            closing.send((link, stops())).expect("the test waits");
            async {}
        })
        .detach();
    });
    bench.rig.cx.update(|_, cx| {
        windows[0].update(cx, |app, cx| {
            app.cached_config.on_quit = Some(paneflow_config::schema::OnQuit::Stop);
            app.request_quit(cx);
            assert!(app.session_exit_pending, "the quit never starts");
        });
    });
    let deadline = Instant::now() + PATIENCE;
    while !bench.rig.has_quit() {
        assert!(bench.rig.cx.debug_bounds("host-link-text").is_none());
        assert!(Instant::now() < deadline, "the quit never ends");
        bench.rig.cx.run_until_parked_with_frame();
        std::thread::sleep(PAUSE);
    }
    assert_eq!(
        closed.try_recv().expect("the quit was announced"),
        (HostLinkState::Attached, 0),
        "the server stops before the window closes"
    );
    assert!(bench.runs(&session), "the program ends before the window");
    assert_eq!(stops(), 1);
    let _ = bench.server().host().request_shutdown(true);
    bench.server.take().expect("the server").stop();
}

#[gpui::test]
fn restarts_from_a_script_show_in_every_window_each_time(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(restarts_from_a_script_show_in_every_window_each_time) {
        return;
    }
    let mut bench = Bench::open(cx);
    let windows = vec![bench.first_window(), bench.another_window()];
    let session = bench.attached(&windows);
    for generation in 2..4 {
        bench.stop_the_program(&windows);
        bench.restart_from_a_script(&session);
        bench.all_show_generation(&windows, &session, generation);
    }
    bench.stop_the_program(&windows);
    for _ in 0..2 {
        bench.restart_from_a_script(&session);
        bench.end(&session);
    }
    bench.restart_from_a_script(&session);
    bench.all_show_generation(&windows, &session, 6);
    assert_eq!(bench.running(), [session]);
    bench.close(windows);
}

#[gpui::test]
fn a_restarted_program_that_ends_at_once_leaves_its_own_end_in_every_window(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        a_restarted_program_that_ends_at_once_leaves_its_own_end_in_every_window,
    ) {
        return;
    }
    let mut bench = Bench::open(cx);
    let windows = vec![bench.first_window(), bench.another_window()];
    let session = bench.stop_the_program(&windows);
    bench.restart_from_a_script(&session);
    bench.print(&session, "brief-program");
    bench.end(&session);
    bench.until(&windows, "every window shows the second end", |bench| {
        windows.iter().all(|window| {
            matches!(bench.shown_in(window).1, HostLinkState::Ended(end)
                if end.action_label() == Some("Restart"))
                && bench.text_in(window).contains("brief-program")
        })
    });
    if cfg!(windows) {
        for window in &windows {
            assert!(matches!(bench.shown_in(window).1, HostLinkState::Ended(end)
                    if end.detail == "Session ended (exit 0xC000013A)"));
        }
    }
    assert_eq!(bench.generation(&session), 2);
    assert!(bench.running().is_empty());
    bench.close(windows);
}

#[gpui::test]
fn a_restart_by_the_server_missed_by_its_windows_shows_when_they_return(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        a_restart_by_the_server_missed_by_its_windows_shows_when_they_return,
    ) {
        return;
    }
    let mut bench = Bench::open(cx);
    let windows = vec![bench.first_window(), bench.another_window()];
    let session = bench.stop_the_program(&windows);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    bench.server.take().expect("the server").stop();
    bench.server = Some(TestServer::start_after(&home, |host| {
        host.restart(&session, None)
            .expect("the server restarts it");
    }));
    bench.all_show_generation(&windows, &session, 2);
    assert_eq!(bench.running(), [session]);
    bench.close(windows);
}

#[gpui::test]
fn a_restart_shows_in_a_pane_of_a_background_tab(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(a_restart_shows_in_a_pane_of_a_background_tab) {
        return;
    }
    let mut bench = Bench::open(cx);
    let windows = vec![bench.first_window(), bench.another_window()];
    let session = bench.attached(&windows);
    bench.rig.cx.update(|window, cx| {
        windows[0].update(cx, |app, cx| {
            app.open_tab_with_surface(
                0,
                TerminalSurfaceProfile::Normal,
                SurfaceLaunch::default(),
                window,
                cx,
            );
        });
    });
    bench.until(&windows, "both windows have another tab", |bench| {
        bench.rig.cx.read(|cx| {
            windows
                .iter()
                .all(|window| window.read(cx).workspaces[0].tabs().len() == 2)
        })
    });
    for window in &windows {
        bench.act(window, |app, cx| app.select_tab_through_model(0, 1, cx));
    }
    bench.until(&windows, "both windows show the other tab", |bench| {
        bench.rig.cx.read(|cx| {
            windows
                .iter()
                .all(|window| window.read(cx).workspaces[0].active_tab_idx() == 1)
        })
    });
    bench.stop_the_program(&windows);
    bench.restart_from_a_script(&session);
    bench.all_show_generation(&windows, &session, 2);
    bench.close(windows);
}

#[gpui::test]
fn a_restarted_program_takes_the_size_of_the_window_that_restarted_it(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        a_restarted_program_takes_the_size_of_the_window_that_restarted_it,
    ) {
        return;
    }
    let mut bench = Bench::open(cx);
    let first = bench.first_window();
    let second = bench.another_window();
    let windows = vec![first.clone(), second.clone()];
    let session = bench.attached(&windows);
    bench.lay_out(&first, 101, 31);
    bench.lay_out(&second, 72, 21);
    let used = bench.view_in(&first).expect("the pane");
    bench.rig.cx.read(|cx| used.read(cx).claim_terminal());
    bench.runs_at(&windows, &session, (101, 31));

    bench.stop_the_program(&windows);
    bench.press_the_bar(&second);
    bench.all_show_generation(&windows, &session, 2);
    bench.runs_at(&windows, &session, (72, 21));
    bench.lay_out(&first, 102, 32);
    bench.lay_out(&second, 73, 22);
    bench.runs_at(&windows, &session, (73, 22));
    bench.close(windows);
}

#[gpui::test]
fn a_window_whose_attach_is_refused_tries_once_more_then_waits_for_news(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        a_window_whose_attach_is_refused_tries_once_more_then_waits_for_news,
    ) {
        return;
    }
    let mut bench = Bench::open(cx);
    let windows = vec![bench.first_window(), bench.another_window()];
    let session = bench.attached(&windows);
    bench.until(&windows, "both windows read the first state", |bench| {
        bench.rig.cx.read(|cx| {
            windows
                .iter()
                .all(|window| window.read(cx).host_agents.row(&session).is_some())
        })
    });

    bench.stop_the_program(&windows);
    REFUSED_ATTACHES_FOR_TEST.store(windows.len(), Ordering::Release);
    bench.restart_from_a_script(&session);
    bench.all_show_generation(&windows, &session, 2);

    bench.stop_the_program(&windows);
    REFUSED_ATTACHES_FOR_TEST.store(100, Ordering::Release);
    bench.restart_from_a_script(&session);
    let attempts = windows.len() * 2;
    bench.until(&windows, "each window tries twice", |_| {
        REFUSED_ATTACHES_FOR_TEST.load(Ordering::Acquire) == 100 - attempts
    });
    bench.until(&windows, "each window offers to retry", |bench| {
        windows
            .iter()
            .all(|window| matches!(bench.shown_in(window).1, HostLinkState::Unavailable(_)))
    });
    for _ in 0..10 {
        bench.rig.cx.advance_clock(PATIENCE);
        bench.rig.cx.run_until_parked_with_frame();
        std::thread::sleep(PAUSE);
    }
    assert_eq!(
        REFUSED_ATTACHES_FOR_TEST.swap(0, Ordering::AcqRel),
        100 - attempts
    );
    for window in &windows {
        let news = json!({
            "type": "terminal.restarted",
            "session": session,
            "payload": {"generation": 3, "lifecycle": "running"},
        });
        bench.act(window, |app, cx| app.apply_surface_event(&news, cx));
    }
    bench.all_show_generation(&windows, &session, 3);
    assert_eq!(bench.running(), [session]);
    bench.close(windows);
}
