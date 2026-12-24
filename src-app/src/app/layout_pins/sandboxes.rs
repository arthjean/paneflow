use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Entity, TestAppContext};
use paneflow_config::schema::{
    SANDBOX_FOLDER_ENV, SANDBOX_REQUEST_ENV, SANDBOX_REQUEST_PANEFLOW, SessionId, SurfaceDefinition,
};
use paneflow_layout::{Direction, Edge, NewPane, NewSurface, Op, SlotId, SurfaceId};

use super::Rig;
use crate::pane::PaneSurface;
use crate::terminal::TerminalView;
use crate::terminal::host_link::HostLinkState;
use crate::terminal::view::DisplayOnlyTerminals;
use crate::{ClosePane, UndoClosePane};

const PATIENCE: Duration = Duration::from_secs(60);
const PANE: SlotId = SlotId(9_000);
const SURFACE: SurfaceId = SurfaceId(9_001);

fn real(folder: &Path) -> PathBuf {
    paneflow_launch::cwd::strip_verbatim_prefix(folder.canonicalize().expect("a folder"))
}

struct Folders(tempfile::TempDir);

impl Folders {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("the test folders");
        for name in ["worktree", "repository"] {
            std::fs::create_dir(root.path().join(name)).expect("a test folder");
        }
        Self(root)
    }

    fn named(&self, name: &str) -> PathBuf {
        real(&self.0.path().join(name))
    }
}

struct Bench<'a> {
    folders: Folders,
    started_in: PathBuf,
    host: Arc<paneflow_host::SessionHost>,
    server: paneflow_host::ServerHandle,
    rig: Rig<'a>,
}

impl<'a> Bench<'a> {
    fn open(cx: &'a mut TestAppContext) -> Self {
        let folders = Folders::new();
        let started_in = std::env::current_dir().expect("the test folder");
        std::env::set_current_dir(folders.0.path()).expect("a temporary current folder");
        assert!(
            real(&std::env::current_dir().expect("the current folder"))
                .starts_with(real(&std::env::temp_dir())),
            "a sandboxed pane may open only in a temporary folder"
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
        let endpoint = paneflow_home::host_endpoint_path(&home);
        let host =
            paneflow_host::SessionHost::open(&home, &endpoint, Default::default()).expect("a host");
        host.use_sandbox_helper(std::env::var_os("ComSpec").expect("a shell").into());
        let server =
            paneflow_host::ServerHandle::spawn(Arc::clone(&host), endpoint).expect("a server");
        Self {
            folders,
            started_in,
            host,
            server,
            rig,
        }
    }

    fn start_sandboxed_in(&self, folder: &str) -> SessionId {
        let session = SessionId::new();
        self.host
            .create(paneflow_host::CreateSession {
                session: Some(session.clone()),
                cwd: Some(self.folders.named(folder).display().to_string()),
                shell: Some("cmd.exe".into()),
                sandbox: true,
                ..Default::default()
            })
            .expect("a sandboxed program");
        session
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

    fn assert_sandboxed_in(&mut self, folder: &str) {
        let launched = self.launched();
        assert!(launched.launch.sandbox, "the pane left its sandbox");
        let folder = self.folders.named(folder);
        assert_eq!(real(Path::new(&launched.cwd)), folder);
        assert_eq!(
            launched.launch.sandbox_folder.as_deref().map(real),
            Some(folder)
        );
    }

    fn assert_refused(&mut self, view: &Entity<TerminalView>) {
        let link = self.settle_view(view, "refused", |link| {
            assert_ne!(*link, HostLinkState::Attached, "the pane started");
            matches!(link, HostLinkState::Unavailable(_))
        });
        assert!(
            matches!(&link, HostLinkState::Unavailable(why)
                if why.contains("does not know the folder")),
            "{link:?}"
        );
    }

    fn close(mut self) {
        self.change(|_| Op::ClosePane {
            pane: PANE,
            undoable_for_secs: 0,
        });
        let _ = self.host.request_shutdown(true);
        self.server.stop().expect("the server stops");
        std::env::set_current_dir(self.started_in).expect("the test folder");
    }
}

fn asks_for_a_sandbox(folder: Option<&Path>) -> HashMap<String, String> {
    let folder =
        folder.map(|folder| (SANDBOX_FOLDER_ENV.to_string(), folder.display().to_string()));
    HashMap::from([(
        SANDBOX_REQUEST_ENV.to_string(),
        SANDBOX_REQUEST_PANEFLOW.to_string(),
    )])
    .into_iter()
    .chain(folder)
    .collect()
}

#[gpui::test]
fn a_floated_pane_docked_again_moves_off_a_removed_worktree_in_its_sandbox(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        a_floated_pane_docked_again_moves_off_a_removed_worktree_in_its_sandbox,
    ) {
        return;
    }
    let mut bench = Bench::open(cx);
    let session = bench.start_sandboxed_in("worktree");
    bench.show(SurfaceDefinition {
        session: Some(session.clone()),
        ..SurfaceDefinition::default()
    });
    bench.assert_sandboxed_in("worktree");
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
    bench.assert_sandboxed_in("worktree");
    let view = bench.view();
    let repository = bench.folders.named("repository");
    bench
        .rig
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.relaunch_in(repository, cx)));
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
    bench.assert_sandboxed_in("repository");
    bench.close();
}

#[gpui::test]
fn a_reopened_pane_whose_program_is_gone_starts_again_in_its_sandbox(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(a_reopened_pane_whose_program_is_gone_starts_again_in_its_sandbox)
    {
        return;
    }
    let mut bench = Bench::open(cx);
    let session = bench.start_sandboxed_in("worktree");
    bench.show(SurfaceDefinition {
        session: Some(session.clone()),
        ..SurfaceDefinition::default()
    });
    bench.assert_sandboxed_in("worktree");
    let pane = bench
        .rig
        .cx
        .read(|cx| bench.rig.app.read(cx).layout.pane(PANE))
        .expect("the shown pane");
    bench.rig.cx.update(|window, cx| {
        gpui::Focusable::focus_handle(pane.read(cx), cx).focus(window, cx);
    });
    bench
        .rig
        .act(|app, window, cx| app.handle_close_pane(&ClosePane, window, cx));
    assert!(
        bench
            .rig
            .cx
            .read(|cx| bench.rig.app.read(cx).layout.surface(SURFACE).is_none()),
        "the pane is closed"
    );
    bench
        .rig
        .act(|app, window, cx| app.handle_undo_close_pane(&UndoClosePane, window, cx));
    bench.assert_sandboxed_in("worktree");
    bench
        .host
        .stop_and_remove_all(&[(session, None)])
        .into_iter()
        .for_each(|gone| {
            gone.expect("the program and its record go");
        });
    bench.ended();
    for _ in 0..2 {
        bench.start_again();
        bench.rig.cx.run_until_parked();
        if bench.settle("answered", |link| {
            matches!(link, HostLinkState::Ended(_) | HostLinkState::Attached)
        }) == HostLinkState::Attached
        {
            break;
        }
    }
    bench.assert_sandboxed_in("worktree");
    bench.close();
}

#[gpui::test]
fn a_pane_whose_session_the_server_lost_starts_as_the_layout_describes_it(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        a_pane_whose_session_the_server_lost_starts_as_the_layout_describes_it,
    ) {
        return;
    }
    let mut bench = Bench::open(cx);
    let mut env = asks_for_a_sandbox(Some(&bench.folders.named("worktree")));
    env.insert("PF_PROFILE".into(), "work".into());
    let reported = bench.folders.named("repository");
    bench.show(SurfaceDefinition {
        session: Some(SessionId::new()),
        cwd: Some(reported.display().to_string()),
        env: Some(env),
        ..SurfaceDefinition::default()
    });
    bench.ended();
    bench.start_again();
    bench.assert_sandboxed_in("worktree");
    let launched = bench.launched().launch;
    assert_eq!(
        launched.env.get("PF_PROFILE").map(String::as_str),
        Some("work")
    );
    bench.close();
}

#[gpui::test]
fn a_sandboxed_pane_whose_folder_nobody_knows_does_not_start_and_says_why(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        a_sandboxed_pane_whose_folder_nobody_knows_does_not_start_and_says_why,
    ) {
        return;
    }
    let mut bench = Bench::open(cx);
    let lost = SurfaceDefinition {
        surface_type: Some("terminal".into()),
        session: Some(SessionId::new()),
        cwd: Some(bench.folders.named("worktree").display().to_string()),
        env: Some(asks_for_a_sandbox(None)),
        ..SurfaceDefinition::default()
    };
    bench.show(lost.clone());
    bench.ended();
    bench.start_again();
    let reattached = bench.view();
    bench.assert_refused(&reattached);
    let restored = bench.rig.act(|_, _, cx| {
        let folder = std::env::current_dir().expect("the current folder");
        match crate::PaneFlowApp::build_restored_surface(1, &lost, &folder, cx) {
            PaneSurface::Terminal(view) => view,
            _ => panic!("the saved pane shows no terminal"),
        }
    });
    bench.assert_refused(&restored);
    assert!(bench.host.list(None).iter().all(|known| !known.live));
    bench.close();
}

#[gpui::test]
fn a_sandboxed_pane_that_never_had_a_session_starts_in_the_folder_it_names(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        a_sandboxed_pane_that_never_had_a_session_starts_in_the_folder_it_names,
    ) {
        return;
    }
    let mut bench = Bench::open(cx);
    bench.show(SurfaceDefinition {
        cwd: Some(bench.folders.named("worktree").display().to_string()),
        env: Some(asks_for_a_sandbox(None)),
        ..SurfaceDefinition::default()
    });
    bench.assert_sandboxed_in("worktree");
    bench.close();
}

#[gpui::test]
fn a_sandboxed_pane_whose_folder_nobody_knows_starts_where_the_user_moves_it(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        a_sandboxed_pane_whose_folder_nobody_knows_starts_where_the_user_moves_it,
    ) {
        return;
    }
    let mut bench = Bench::open(cx);
    bench.show(SurfaceDefinition {
        session: Some(SessionId::new()),
        cwd: Some(bench.folders.named("worktree").display().to_string()),
        env: Some(asks_for_a_sandbox(None)),
        ..SurfaceDefinition::default()
    });
    bench.ended();
    let view = bench.view();
    let repository = bench.folders.named("repository");
    bench
        .rig
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.relaunch_in(repository, cx)));
    bench.assert_sandboxed_in("repository");
    bench.close();
}
