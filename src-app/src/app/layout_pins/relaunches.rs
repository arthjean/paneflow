use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{AppContext as _, Context, Entity, TestAppContext};
use paneflow_config::schema::SessionId;
use paneflow_layout::SurfaceId;
use paneflow_wire::link::{Link, LinkHello};
use serde_json::json;

use super::Rig;
use crate::PaneFlowApp;
use crate::app::bootstrap::Startup;
use crate::pane::PaneSurface;
use crate::terminal::TerminalView;
use crate::terminal::host_link::HostLinkState;
use crate::terminal::view::DisplayOnlyTerminals;
use crate::test_server::{TestServer, call};

const PATIENCE: Duration = Duration::from_secs(60);

type Window = Entity<PaneFlowApp>;

struct Bench<'a> {
    folder: tempfile::TempDir,
    server: TestServer,
    rig: Rig<'a>,
    surface: SurfaceId,
}

impl<'a> Bench<'a> {
    fn open(cx: &'a mut TestAppContext) -> Self {
        let folder = tempfile::tempdir().expect("a pane folder");
        let rig = Rig::mount(cx);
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
            server,
            rig,
            surface: SurfaceId(0),
        };
        let (surface, _) = bench.shown_by_the_server();
        bench.surface = surface;
        bench
    }

    fn shown_by_the_server(&self) -> (SurfaceId, Option<SessionId>) {
        let view = call(&self.server.endpoint, "layout.view", json!({}), PATIENCE);
        let view: paneflow_layout::Snapshot =
            serde_json::from_value(view["view"].clone()).expect("the server's layout");
        let pane = view.state.workspaces[0]
            .panes()
            .next()
            .expect("a pane")
            .clone();
        (pane.surfaces[0].id, pane.surfaces[0].session().cloned())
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
        self.rig.cx.run_until_parked();
        done
    }

    fn show(&mut self, window: &Window) {
        self.act(window, |app, cx| app.start_layout_client(cx));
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
                    self.shown_by_the_server()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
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
        self.server
            .host()
            .inspect(session)
            .is_ok_and(|known| known.live)
    }

    fn running(&self) -> Vec<SessionId> {
        self.server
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
            .server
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

    fn close(mut self, windows: Vec<Window>) {
        for window in &windows {
            self.act(window, |app, _| app.session_exit_pending = true);
        }
        let _ = self.server.host().request_shutdown(true);
        drop(windows);
        self.server.stop();
        self.rig.cx.run_until_parked();
    }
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
        .server
        .host()
        .stop(&before, None)
        .expect("the program stops");
    let started = bench.all_show_one_running_program(&windows, &before);
    let cwd = bench
        .server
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
    std::fs::write(&shell, "not a program").expect("the broken shell");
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
    bench.press_the_bar(&second);
    let started = bench.all_show_one_running_program(&windows, &lost);
    assert_eq!(started, restarted);
    let window = Link::open(
        &bench.server.endpoint,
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
