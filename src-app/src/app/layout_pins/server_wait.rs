use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{AppContext as _, Entity, Keystroke, TestAppContext};
use paneflow_config::schema::OnQuit;
use paneflow_host::process::ProcessIdentity;

use super::Rig;
use super::worker::Running;
use crate::app::quit_dialog::TrayQuit;
use crate::terminal::TerminalView;
use crate::terminal::host_link::HostLinkState;
use crate::terminal::view::DisplayOnlyTerminals;
use crate::workspace::{Workspace, next_workspace_id_in};
use crate::{OpenSettings, worker_bootstrap};

const PATIENCE: Duration = Duration::from_secs(60);
const FRAME: Duration = Duration::from_millis(250);
const STOPPING: &str = "The previous server is stopping.";
const STOPPING_WITHOUT_A_SIDEBAR: &str = "Waiting for the server. The previous server is stopping.";
const HELD_ELSEWHERE: &str = "The server is already being started or restarted.";
const RESTORING: &str = "The server is restoring your workspaces.";
const PROGRAMS_KEEP_RUNNING: &str = "Paneflow cannot stop everything before it reaches the server. \
                                     If you quit now, your programs keep running.";
const EVERY_WAIT: [&str; 5] = [
    STOPPING,
    HELD_ELSEWHERE,
    "The server has not answered yet.",
    "The server is starting.",
    RESTORING,
];

fn window(cx: &mut TestAppContext) -> (PathBuf, Rig) {
    let rig = Rig::mount_rendered(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    (home, rig)
}

fn start_waiting(rig: &mut Rig) {
    worker_bootstrap::start_in_background();
    rig.act(|_, _, cx| cx.notify());
}

fn open_a_pane(rig: &mut Rig, launch: bool) -> Entity<TerminalView> {
    rig.act(|app, _, cx| {
        if launch {
            cx.remove_global::<DisplayOnlyTerminals>();
        }
        let workspace = next_workspace_id_in(None);
        let terminal = cx.new(|cx| TerminalView::new(workspace, cx));
        if launch {
            terminal.update(cx, |view, cx| {
                view.launch_as_surface(1, paneflow_layout::WorkspaceId(1), cx)
            });
        }
        let pane = app.create_pane(terminal.clone(), workspace, cx);
        app.add_workspace_in(Workspace::with_id(workspace, "alpha", pane), None, cx);
        terminal
    })
}

fn publish_a_restore(home: &Path) {
    let mut step = serde_json::json!(ProcessIdentity::capture(std::process::id()));
    step["step"] = "restoring".into();
    let path = paneflow_home::host_dir_in(home).join("bootstrap.step.json");
    std::fs::write(path, step.to_string()).expect("the step is published");
}

fn await_the_end_of_the_quit(rig: &mut Rig) {
    let deadline = Instant::now() + PATIENCE;
    while !rig.has_quit() {
        assert!(Instant::now() < deadline, "the quit never ends");
        next_frame(rig);
    }
}

fn server_stops() -> usize {
    crate::tray::SERVER_STOPS_FOR_TEST.load(std::sync::atomic::Ordering::Acquire)
}

fn on_screen(rig: &mut Rig, text: &'static str) -> bool {
    rig.cx.debug_bounds(text).is_some()
}

fn next_frame(rig: &mut Rig) {
    std::thread::sleep(Duration::from_millis(5));
    rig.cx.advance_clock(FRAME);
    rig.cx.run_until_parked_with_frame();
}

fn await_text(rig: &mut Rig, text: &'static str) {
    let deadline = Instant::now() + PATIENCE;
    while !on_screen(rig, text) {
        assert!(
            Instant::now() < deadline,
            "the window never shows {text:?}; the start is {:?}",
            worker_bootstrap::state()
        );
        next_frame(rig);
    }
}

fn await_the_end_of_the_wait(rig: &mut Rig) {
    let deadline = Instant::now() + PATIENCE;
    while matches!(
        worker_bootstrap::state(),
        worker_bootstrap::WorkerBoot::Pending { .. }
    ) {
        assert!(Instant::now() < deadline, "the wait never ends");
        next_frame(rig);
    }
    next_frame(rig);
}

fn shown_waits(rig: &mut Rig) -> Vec<&'static str> {
    EVERY_WAIT
        .into_iter()
        .filter(|text| on_screen(rig, text))
        .collect()
}

#[gpui::test]
fn pin_a_window_names_the_stop_it_waits_for_wherever_the_user_goes_until_it_ends(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_window_names_the_stop_it_waits_for_wherever_the_user_goes_until_it_ends,
    ) {
        return;
    }
    let (home, mut rig) = window(cx);
    let mut server = Running::open(&home);
    server.tell_to_stop();
    start_waiting(&mut rig);
    assert_eq!(shown_waits(&mut rig), [""; 0], "a wait starts quietly");

    await_text(&mut rig, STOPPING);
    rig.cx.dispatch_action(OpenSettings);
    rig.cx.run_until_parked_with_frame();
    assert!(on_screen(&mut rig, STOPPING_WITHOUT_A_SIDEBAR));
    assert!(!on_screen(&mut rig, STOPPING));

    server.shut();
    await_the_end_of_the_wait(&mut rig);
    assert!(!on_screen(&mut rig, STOPPING_WITHOUT_A_SIDEBAR));
}

#[gpui::test]
fn pin_tabs_above_the_panes_still_name_the_stop_the_window_waits_for(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_tabs_above_the_panes_still_name_the_stop_the_window_waits_for)
    {
        return;
    }
    let mut rig = Rig::mount_with_the_default_layout(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let mut server = Running::open(&home);
    server.tell_to_stop();
    start_waiting(&mut rig);
    await_text(&mut rig, STOPPING_WITHOUT_A_SIDEBAR);
    server.shut();
    await_the_end_of_the_wait(&mut rig);
    assert!(!on_screen(&mut rig, STOPPING_WITHOUT_A_SIDEBAR));
}

#[gpui::test]
fn pin_tabs_above_the_panes_still_offer_to_retry_a_failed_start(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_tabs_above_the_panes_still_offer_to_retry_a_failed_start) {
        return;
    }
    let mut rig = Rig::mount_with_the_default_layout(cx);
    assert!(!on_screen(&mut rig, "worker-failure"));
    worker_bootstrap::fail_for_test("the endpoint is already in use");
    rig.act(|_, _, cx| cx.notify());
    assert!(on_screen(&mut rig, "worker-failure"));
}

#[gpui::test]
fn pin_a_window_waiting_with_a_pane_still_draws_and_quits(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_window_waiting_with_a_pane_still_draws_and_quits) {
        return;
    }
    let (home, mut rig) = window(cx);
    let mut server = Running::open(&home);
    server.tell_to_stop();
    start_waiting(&mut rig);
    let pane = open_a_pane(&mut rig, true);
    await_text(&mut rig, STOPPING);
    rig.act(|app, _, cx| {
        app.cached_config.on_quit = Some(OnQuit::Stop);
        app.request_quit(cx);
        assert!(app.session_exit_pending, "the quit never starts");
    });
    await_the_end_of_the_quit(&mut rig);
    rig.on_the_app(|app, cx| {
        assert!(app.quit_dialog.is_none(), "the quit was refused");
        assert_eq!(
            pane.read(cx).terminal.host_link,
            HostLinkState::Attaching,
            "the pane is still waiting for the server"
        );
    });
    server.shut();
    await_the_end_of_the_wait(&mut rig);
}

#[gpui::test]
fn pin_a_quit_from_the_tray_asks_about_unsaved_files_first(cx: &mut TestAppContext) {
    use crate::app::diff_dock::{DiffDockTab, code::view::CodeView};
    use gpui::{AppContext as _, EntityInputHandler as _};

    if super::ran_in_its_own_home(pin_a_quit_from_the_tray_asks_about_unsaved_files_first) {
        return;
    }
    let (home, mut rig) = window(cx);
    let mut server = Running::open(&home);
    server.tell_to_stop();
    start_waiting(&mut rig);
    open_a_pane(&mut rig, true);
    await_text(&mut rig, STOPPING);
    rig.act(|app, window, cx| {
        let dirty = cx.new(|cx| CodeView::ready_for_test(home.join("draft.txt"), "draft", cx));
        dirty.update(cx, |view, cx| {
            view.replace_text_in_range(None, "edited ", window, cx);
        });
        app.diff_dock.diff_tabs.push(DiffDockTab::File(dirty));
        app.request_quit_from_the_tray(TrayQuit::StopsTheServer, cx);
        assert!(app.unsaved_dialog.is_some());
        assert!(!app.session_exit_pending, "the edit would be lost");
        app.close_unsaved_dialog(window, cx);
        app.diff_dock.diff_tabs.pop();
        app.request_quit_from_the_tray(TrayQuit::StopsTheServer, cx);
        assert!(app.quit_dialog.is_none(), "nothing is lost, yet it asks");
        assert!(app.session_exit_pending, "the quit never starts");
    });
    await_the_end_of_the_quit(&mut rig);
    server.shut();
    await_the_end_of_the_wait(&mut rig);
}

fn beside_a_working_agent(cx: &mut TestAppContext) -> (Running, Entity<TerminalView>, Rig) {
    let (home, mut rig) = window(cx);
    let server = Running::open(&home);
    let pane = open_a_pane(&mut rig, false);
    rig.act(|app, _, cx| {
        pane.update(cx, |view, _| {
            view.terminal.hosted = Some(crate::app::fake_host::hosted_session());
            view.terminal.host_link = HostLinkState::Attached;
        });
        app.workspaces[0].agent_sessions.insert(
            1,
            crate::ai_types::AgentSession::new(
                crate::agent_launcher::TerminalAgent::ClaudeCode,
                crate::ai_types::AgentState::Thinking,
            ),
        );
    });
    (server, pane, rig)
}

#[gpui::test]
fn pin_a_quit_that_stops_a_working_agent_asks_first(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_quit_that_stops_a_working_agent_asks_first) {
        return;
    }
    let (mut server, _pane, mut rig) = beside_a_working_agent(cx);
    rig.act(|app, _, cx| {
        app.cached_config.on_quit = Some(OnQuit::Stop);
        for from_the_tray in [false, true] {
            app.quit_dialog = None;
            if from_the_tray {
                app.request_quit_from_the_tray(TrayQuit::StopsTheServer, cx);
            } else {
                app.request_quit(cx);
            }
            assert!(!app.session_exit_pending, "the agent is stopped unasked");
            assert!(app.asks_before_it_quits());
        }
        cx.notify();
    });
    next_frame(&mut rig);
    for shown in [
        "1 session is running. 1 agent is working.",
        "quit-dialog-stop",
        "quit-dialog-cancel",
        "quit-dialog-keep",
    ] {
        assert!(on_screen(&mut rig, shown), "{shown}");
    }
    server.shut();
}

fn a_quit_that_leaves_a_working_agent_asks_nothing(
    cx: &mut TestAppContext,
    quit: impl FnOnce(&mut crate::PaneFlowApp, &mut gpui::Context<crate::PaneFlowApp>),
) {
    let (mut server, _pane, mut rig) = beside_a_working_agent(cx);
    rig.act(|app, _, cx| {
        app.cached_config.on_quit = None;
        quit(app, cx);
        assert!(app.quit_dialog.is_none(), "nothing stops, yet it asks");
        assert!(app.session_exit_pending, "the quit never starts");
    });
    await_the_end_of_the_quit(&mut rig);
    assert_eq!(server_stops(), 0, "the agent is stopped");
    server.shut();
}

#[gpui::test]
fn pin_a_quit_from_the_window_leaves_a_working_agent_without_asking(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_quit_from_the_window_leaves_a_working_agent_without_asking)
    {
        return;
    }
    a_quit_that_leaves_a_working_agent_asks_nothing(cx, |app, cx| app.request_quit(cx));
}

#[gpui::test]
fn pin_a_quit_from_the_tray_leaves_a_working_agent_without_asking(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_quit_from_the_tray_leaves_a_working_agent_without_asking) {
        return;
    }
    a_quit_that_leaves_a_working_agent_asks_nothing(cx, |app, cx| {
        app.request_quit_from_the_tray(TrayQuit::LeavesTheServer, cx)
    });
}

#[gpui::test]
fn pin_a_quit_from_the_tray_stops_the_server_of_an_agent_out_of_reach(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_a_quit_from_the_tray_stops_the_server_of_an_agent_out_of_reach,
    ) {
        return;
    }
    let (mut server, pane, mut rig) = beside_a_working_agent(cx);
    rig.act(|app, _, cx| {
        app.cached_config.on_quit = None;
        pane.update(cx, |view, _| view.terminal.hosted = None);
        assert_ne!(app.busy_agent_counts(), (0, 0));
        app.request_quit_from_the_tray(TrayQuit::StopsTheServer, cx);
        assert!(app.session_exit_pending, "the quit never starts");
    });
    await_the_end_of_the_quit(&mut rig);
    rig.on_the_app(|app, _| assert!(!app.asks_before_it_quits(), "the icon's Quit asks"));
    assert_eq!(server_stops(), 1, "the server is never stopped");
    server.shut();
}

#[gpui::test]
fn pin_a_waiting_window_with_a_live_session_quits_without_asking_or_stopping_it(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_waiting_window_with_a_live_session_quits_without_asking_or_stopping_it,
    ) {
        return;
    }
    let (home, mut rig) = window(cx);
    let mut server = Running::open(&home);
    server.tell_to_stop();
    let pane = open_a_pane(&mut rig, false);
    rig.act(|_, _, cx| {
        pane.update(cx, |view, _| {
            view.terminal.hosted = Some(crate::app::fake_host::hosted_session());
            view.terminal.host_link = HostLinkState::Attached;
        });
    });
    start_waiting(&mut rig);
    await_text(&mut rig, STOPPING);
    rig.act(|app, _, cx| {
        app.request_quit(cx);
        assert!(app.session_exit_pending, "the quit never starts");
    });
    await_the_end_of_the_quit(&mut rig);
    rig.on_the_app(|app, _| {
        assert!(app.quit_dialog.is_none(), "the window asks before it quits");
    });
    server.shut();
    await_the_end_of_the_wait(&mut rig);
    rig.shut_the_app_down();
    assert_eq!(server_stops(), 0, "the session is stopped");
}

#[gpui::test]
fn pin_a_window_that_cannot_stop_everything_yet_says_so_before_it_quits(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_a_window_that_cannot_stop_everything_yet_says_so_before_it_quits,
    ) {
        return;
    }
    let (home, mut rig) = window(cx);
    let (held, holding) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let restart = std::thread::spawn({
        let home = home.clone();
        move || {
            paneflow_host::bootstrap::restart_host_with(&home, "another-client", || {
                held.send(()).expect("the window waits");
                let _ = released.recv();
                Ok(home.join("no-server"))
            })
        }
    });
    holding.recv().expect("the other client holds the start");
    publish_a_restore(&home);
    start_waiting(&mut rig);
    await_text(&mut rig, RESTORING);
    rig.act(|app, _, cx| {
        app.cached_config.on_quit = Some(OnQuit::Stop);
        app.request_quit(cx);
        assert!(!app.session_exit_pending, "the window quits without a word");
    });
    assert!(on_screen(&mut rig, PROGRAMS_KEEP_RUNNING));
    assert!(!on_screen(&mut rig, "quit-dialog-stop"));

    let app = rig.app.clone();
    rig.cx.update(|window, cx| {
        window.dispatch_keystroke(Keystroke::parse("enter").expect("a key"), cx);
        assert!(app.read(cx).session_exit_pending, "the quit never starts");
    });
    await_the_end_of_the_quit(&mut rig);

    release.send(()).expect("the other client goes on");
    assert!(restart.join().expect("the other client ends").is_err());
    await_the_end_of_the_wait(&mut rig);
}

#[gpui::test]
fn pin_a_window_names_the_restart_another_client_runs(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_window_names_the_restart_another_client_runs) {
        return;
    }
    let (home, mut rig) = window(cx);
    let (held, holding) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let restart = std::thread::spawn({
        let home = home.clone();
        move || {
            paneflow_host::bootstrap::restart_host_with(&home, "another-client", || {
                held.send(()).expect("the window waits");
                let _ = released.recv();
                Ok(home.join("no-server"))
            })
        }
    });
    holding.recv().expect("the other client holds the start");
    start_waiting(&mut rig);
    await_text(&mut rig, HELD_ELSEWHERE);

    let mut server = Running::open(&home);
    server.tell_to_stop();
    release.send(()).expect("the other client goes on");
    await_text(&mut rig, STOPPING);

    server.shut();
    assert!(restart.join().expect("the other client ends").is_err());
    await_the_end_of_the_wait(&mut rig);
    assert_eq!(shown_waits(&mut rig), [""; 0]);
}

#[gpui::test]
fn pin_a_window_that_finds_its_server_shows_no_wait(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_window_that_finds_its_server_shows_no_wait) {
        return;
    }
    let (home, mut rig) = window(cx);
    let mut server = Running::open(&home);
    start_waiting(&mut rig);
    let deadline = Instant::now() + PATIENCE;
    while worker_bootstrap::state() != worker_bootstrap::WorkerBoot::Ready {
        assert!(Instant::now() < deadline, "the server is never joined");
        assert_eq!(shown_waits(&mut rig), [""; 0]);
        next_frame(&mut rig);
    }
    next_frame(&mut rig);
    assert_eq!(shown_waits(&mut rig), [""; 0]);
    server.shut();
}
