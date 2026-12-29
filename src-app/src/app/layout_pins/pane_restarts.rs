use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Entity, TestAppContext};
use paneflow_config::schema::{SessionId, SurfaceDefinition};
use paneflow_host::manifest::{SessionManifest, write_manifest};
use paneflow_layout::{Direction, Edge, NewPane, NewSurface, Op, SlotId, SurfaceId};

use super::Rig;
use crate::pane::PaneSurface;
use crate::pane_group::PaneEvent;
use crate::terminal::TerminalView;
use crate::terminal::host_link::{HELD_ATTACH_FOR_TEST, HostLinkState};
use crate::terminal::types::TerminalWindowSize;
use crate::terminal::view::DisplayOnlyTerminals;

const PATIENCE: Duration = Duration::from_secs(60);
const PANE: SlotId = SlotId(9_000);
const SURFACE: SurfaceId = SurfaceId(9_001);

fn real(folder: &Path) -> PathBuf {
    paneflow_launch::cwd::strip_verbatim_prefix(folder.canonicalize().expect("a folder"))
}

struct Bench<'a> {
    folder: tempfile::TempDir,
    started_in: PathBuf,
    host: Arc<paneflow_host::SessionHost>,
    server: paneflow_host::ServerHandle,
    rig: Rig<'a>,
}

impl<'a> Bench<'a> {
    fn open(cx: &'a mut TestAppContext) -> Self {
        Self::open_on(cx, &[])
    }

    fn open_on(cx: &'a mut TestAppContext, known: &[SessionManifest]) -> Self {
        let folder = tempfile::tempdir().expect("the test folder");
        let started_in = std::env::current_dir().expect("the test folder");
        std::env::set_current_dir(folder.path()).expect("a temporary current folder");
        assert!(
            real(&std::env::current_dir().expect("the current folder"))
                .starts_with(real(&std::env::temp_dir())),
            "the pane may open only in a temporary folder"
        );
        let mut rig = Rig::mount(cx);
        rig.workspace("alpha");
        let config = serde_json::json!({"default_shell": "cmd.exe", "shell_integration": false});
        let home = paneflow_home::paneflow_home().expect("the isolated home");
        std::fs::write(home.join("paneflow.json"), config.to_string()).expect("the config");
        let config = serde_json::from_value(config).expect("a config");
        rig.cx.update(|_, cx| {
            crate::config_snapshot::publish(&config, cx);
            cx.remove_global::<DisplayOnlyTerminals>();
        });
        for manifest in known {
            write_manifest(&home, manifest).expect("a session of the server");
        }
        let endpoint = paneflow_home::host_endpoint_path(&home);
        let host =
            paneflow_host::SessionHost::open(&home, &endpoint, Default::default()).expect("a host");
        let server =
            paneflow_host::ServerHandle::spawn(Arc::clone(&host), endpoint).expect("a server");
        Self {
            folder,
            started_in,
            host,
            server,
            rig,
        }
    }

    fn show(&mut self, definition: SurfaceDefinition) {
        self.change(|state| Op::Split {
            target: state.workspaces[0]
                .slots()
                .next()
                .expect("the first pane")
                .id,
            direction: Direction::Vertical,
            edge: Edge::After,
            pane: NewPane {
                id: PANE,
                surfaces: vec![NewSurface {
                    id: SURFACE,
                    definition: SurfaceDefinition {
                        surface_type: Some("terminal".into()),
                        ..definition
                    },
                }],
                active: 0,
            }
            .into(),
            focus: true,
            ratio: None,
        });
    }

    fn change(&mut self, op: impl FnOnce(&paneflow_layout::State) -> Op) {
        self.rig.act(|app, _, cx| {
            let mut server = app.layout.model().clone();
            for id in [PANE.0, SURFACE.0] {
                server.reserve_exact(id);
            }
            let op = op(server.state());
            server.apply(op, 0).expect("the server changes the layout");
            app.reconcile_layout(server.snapshot(), cx);
        });
    }

    fn open_beside(&mut self, elsewhere: &SessionId, worktree: &Path) -> Entity<TerminalView> {
        let source = self.rig.terminal("a");
        let pane = self.rig.pane("a");
        self.rig.act(|app, _, cx| {
            source.update(cx, |view, _| {
                view.terminal.on_another_host = true;
                view.terminal.session_id = elsewhere.clone();
            });
            app.set_tab_worktree(0, 0, Some(worktree.into()), cx);
            app.handle_pane_event(pane.clone(), &PaneEvent::NewTab, cx);
            let opened = pane.read(cx).active_terminal_opt().expect("a tab").clone();
            *HELD_ATTACH_FOR_TEST.lock().unwrap() =
                Some(opened.read(cx).terminal.session_id.clone());
            opened
        })
    }

    fn folder_of(&mut self, view: &Entity<TerminalView>) -> PathBuf {
        *HELD_ATTACH_FOR_TEST.lock().unwrap() = None;
        self.settle_view(view, "attached", |link| *link == HostLinkState::Attached);
        let session = self.session_in(view);
        let known = self.host.inspect(&session).expect("the program");
        real(Path::new(&known.manifest.cwd))
    }

    fn session_in(&mut self, view: &Entity<TerminalView>) -> SessionId {
        self.rig
            .cx
            .read(|cx| view.read(cx).terminal.session_id.clone())
    }

    fn view(&mut self) -> Entity<TerminalView> {
        self.rig
            .cx
            .read(|cx| match self.rig.app.read(cx).layout.surface(SURFACE) {
                Some(PaneSurface::Terminal(view)) => view,
                _ => panic!("the pane shows no terminal"),
            })
    }

    fn settle(&mut self, what: &str, done: impl Fn(&HostLinkState) -> bool) -> HostLinkState {
        let view = self.view();
        self.settle_view(&view, what, done)
    }

    fn settle_view(
        &mut self,
        view: &Entity<TerminalView>,
        what: &str,
        done: impl Fn(&HostLinkState) -> bool,
    ) -> HostLinkState {
        let deadline = Instant::now() + PATIENCE;
        loop {
            self.rig.cx.run_until_parked();
            let link = self
                .rig
                .cx
                .read(|cx| view.read(cx).terminal.host_link.clone());
            if done(&link) {
                return link;
            }
            assert!(Instant::now() < deadline, "not {what}: {link:?}");
            std::thread::sleep(Duration::from_millis(20));
            self.rig
                .cx
                .executor()
                .advance_clock(Duration::from_millis(20));
        }
    }

    fn ended(&mut self) {
        self.settle("ended", |link| matches!(link, HostLinkState::Ended(_)));
    }

    fn start_again(&mut self) {
        let view = self.view();
        self.rig
            .cx
            .update(|_, cx| view.update(cx, |view, cx| view.resume_hosted_session(cx)));
    }

    fn launched(&mut self) -> paneflow_host::manifest::SessionManifest {
        self.settle("attached", |link| {
            assert!(
                !matches!(link, HostLinkState::Unavailable(_)),
                "the pane does not come back: {link:?}"
            );
            *link == HostLinkState::Attached
        });
        let view = self.view();
        let session = self
            .rig
            .cx
            .read(|cx| view.read(cx).terminal.session_id.clone());
        self.host
            .inspect(&session)
            .expect("the launched program")
            .manifest
    }

    fn close(mut self) {
        self.change(|_| Op::ClosePane {
            pane: PANE,
            undoable_for_secs: 0,
        });
        self.stop();
    }

    fn stop(self) {
        let _ = self.host.request_shutdown(true);
        self.server.stop().expect("the server stops");
        std::env::set_current_dir(self.started_in).expect("the test folder");
    }
}

#[gpui::test]
fn a_pane_whose_session_the_server_lost_starts_as_the_layout_describes_it(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        a_pane_whose_session_the_server_lost_starts_as_the_layout_describes_it,
    ) {
        return;
    }
    let mut bench = Bench::open(cx);
    let env = HashMap::from([("PF_PROFILE".to_string(), "work".to_string())]);
    let folder = real(bench.folder.path());
    bench.show(SurfaceDefinition {
        session: Some(SessionId::new()),
        cwd: Some(folder.display().to_string()),
        env: Some(env),
        ..SurfaceDefinition::default()
    });
    bench.ended();
    bench.start_again();
    let launched = bench.launched();
    assert_eq!(real(Path::new(&launched.cwd)), folder);
    assert_eq!(
        launched.launch.env.get("PF_PROFILE").map(String::as_str),
        Some("work")
    );
    bench.close();
}

fn terminal_of_another_host(folder_there: &Path) -> SessionManifest {
    serde_json::from_value(serde_json::json!({
        "schema": 1,
        "session": SessionId::new(),
        "generation": 1,
        "host_instance": "123e4567-e89b-42d3-a456-426614174000",
        "cwd": std::env::temp_dir(),
        "folder_there": folder_there,
        "launch": {"shell": "", "cols": 80, "rows": 24, "host": "lab"},
        "lifecycle": {"state": "exited", "code": 0},
        "created_at_ms": paneflow_host::manifest::now_ms(),
        "updated_at_ms": paneflow_host::manifest::now_ms(),
    }))
    .expect("a terminal of another host")
}

#[gpui::test]
fn a_pane_opened_beside_another_host_moves_off_a_removed_worktree(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(a_pane_opened_beside_another_host_moves_off_a_removed_worktree) {
        return;
    }
    beside_another_host_then_moved(cx, |bench, view, worktree, repository| {
        assert_eq!(bench.folder_of(view), worktree);
        bench.rig.act(|app, _, cx| {
            app.workspaces[0].repo_root = Some(repository.into());
            app.forget_removed_worktree(worktree, cx);
        });
    });
}

#[gpui::test]
fn a_pane_moved_while_it_opens_beside_another_host_stays_moved(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(a_pane_moved_while_it_opens_beside_another_host_stays_moved) {
        return;
    }
    beside_another_host_then_moved(cx, |bench, view, _, repository| {
        bench
            .rig
            .cx
            .update(|_, cx| view.update(cx, |view, cx| view.relaunch_in(repository.into(), cx)));
    });
}

fn beside_another_host_then_moved(
    cx: &mut TestAppContext,
    move_it: impl FnOnce(&mut Bench<'_>, &Entity<TerminalView>, &Path, &Path),
) {
    let folders = tempfile::tempdir().expect("a test folder");
    let [worktree, repository] = ["worktree", "repository"].map(|name| {
        let folder = folders.path().join(name);
        std::fs::create_dir(&folder).expect("a test folder");
        real(&folder)
    });
    let elsewhere = terminal_of_another_host(&worktree);
    let mut bench = Bench::open_on(cx, std::slice::from_ref(&elsewhere));
    let view = bench.open_beside(&elsewhere.session, &worktree);
    let first = bench.session_in(&view);
    move_it(&mut bench, &view, &worktree, &repository);
    assert_eq!(bench.folder_of(&view), worktree);
    bench.host.stop(&first, None).expect("the program stops");
    let deadline = Instant::now() + PATIENCE;
    while bench.session_in(&view) == first {
        assert!(Instant::now() < deadline, "the pane never started again");
        bench.rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(bench.folder_of(&view), repository);
    bench.stop();
}

#[gpui::test]
fn a_new_terminal_keeps_the_folder_of_a_pane_opened_beside_another_host(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        a_new_terminal_keeps_the_folder_of_a_pane_opened_beside_another_host,
    ) {
        return;
    }
    let folder = tempfile::tempdir().expect("a test folder");
    let folder = real(folder.path());
    let elsewhere = terminal_of_another_host(&folder);
    let mut bench = Bench::open_on(cx, std::slice::from_ref(&elsewhere));
    let view = bench.open_beside(&elsewhere.session, &folder);
    assert_eq!(bench.folder_of(&view), folder);
    let lost = bench.session_in(&view);
    let gone = [(lost.clone(), None), (elsewhere.session, None)];
    for removed in bench.host.stop_and_remove_all(&gone) {
        removed.expect("the server forgets the session");
    }
    let deadline = Instant::now() + PATIENCE;
    while bench.session_in(&view) == lost {
        assert!(Instant::now() < deadline, "no new terminal is offered");
        bench.settle_view(&view, "ended", |link| {
            matches!(link, HostLinkState::Ended(_))
        });
        bench
            .rig
            .cx
            .update(|_, cx| view.update(cx, |view, cx| view.resume_hosted_session(cx)));
    }
    assert_eq!(bench.folder_of(&view), folder);
    bench.stop();
}

#[gpui::test]
fn a_pane_opened_on_an_ended_program_shows_its_last_screen_in_color(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(a_pane_opened_on_an_ended_program_shows_its_last_screen_in_color)
    {
        return;
    }
    let mut bench = Bench::open(cx);
    std::fs::write(
        bench.folder.path().join("painted"),
        "\x1b[31mred\x1b[0m plain\r\n",
    )
    .expect("the colored text");
    let session = SessionId::new();
    bench
        .host
        .create(paneflow_host::CreateSession {
            session: Some(session.clone()),
            cwd: Some(bench.folder.path().display().to_string()),
            shell: Some("cmd.exe".into()),
            args: ["/D", "/C", "type painted"].map(String::from).into(),
            ..Default::default()
        })
        .expect("a program");
    let deadline = Instant::now() + PATIENCE;
    while bench.host.text(&session).is_ok_and(|text| text.live) {
        assert!(Instant::now() < deadline, "the program never ended");
        std::thread::sleep(Duration::from_millis(20));
    }
    bench.show(SurfaceDefinition {
        session: Some(session),
        ..SurfaceDefinition::default()
    });
    bench.ended();
    let view = bench.view();
    let colors = loop {
        let backend = bench
            .rig
            .cx
            .read(|cx| view.read(cx).terminal.session_backend());
        let (content, _) =
            backend.render_content(TerminalWindowSize::new(80, 24, 8, 16), 0, 0, false);
        let shown = content.cells.iter().filter(|cell| cell.point.line.0 == 0);
        let shown: Vec<_> = shown.map(|cell| (cell.c, cell.fg)).take(9).collect();
        if shown.iter().map(|(c, _)| c).collect::<String>() == "red plain" {
            break [shown[0].1, shown[4].1];
        }
        assert!(Instant::now() < deadline, "not shown: {shown:?}");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_ne!(colors[0], colors[1], "{colors:?}");
    bench.close();
}

#[gpui::test]
fn a_floated_pane_docked_again_moves_off_a_removed_worktree(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(a_floated_pane_docked_again_moves_off_a_removed_worktree) {
        return;
    }
    let mut bench = Bench::open(cx);
    let [worktree, repository] = ["worktree", "repository"].map(|name| {
        let folder = bench.folder.path().join(name);
        std::fs::create_dir(&folder).expect("a test folder");
        real(&folder)
    });
    let session = SessionId::new();
    bench
        .host
        .create(paneflow_host::CreateSession {
            session: Some(session.clone()),
            cwd: Some(worktree.display().to_string()),
            shell: Some("cmd.exe".into()),
            ..Default::default()
        })
        .expect("a program in the worktree");
    bench.show(SurfaceDefinition {
        session: Some(session.clone()),
        ..SurfaceDefinition::default()
    });
    assert_eq!(real(Path::new(&bench.launched().cwd)), worktree);
    bench.change(|_| Op::FloatPane {
        pane: PANE,
        bounds: paneflow_layout::Bounds {
            x: 0.2,
            y: 0.2,
            width: 0.5,
            height: 0.5,
        },
    });
    bench.change(|state| Op::MovePane {
        pane: PANE,
        target: state.workspaces[0]
            .slots()
            .next()
            .expect("the first pane")
            .id,
        direction: Direction::Vertical,
        edge: Edge::After,
        ratio: None,
    });
    let view = bench.view();
    let moved_to = repository.clone();
    bench
        .rig
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.relaunch_in(moved_to, cx)));
    bench.host.stop(&session, None).expect("the program stops");
    let deadline = Instant::now() + PATIENCE;
    while bench
        .rig
        .cx
        .read(|cx| view.read(cx).terminal.session_id == session)
    {
        assert!(Instant::now() < deadline, "the pane never started again");
        bench.rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(real(Path::new(&bench.launched().cwd)), repository);
    bench.close();
}
