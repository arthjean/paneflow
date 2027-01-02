use gpui::Modifiers;

use super::*;
use crate::app::close_policy::CloseTarget;
use crate::app::sidebar::detached::{DetachedAction, DetachedAt};

fn painted(rig: &mut Rig, selector: String) -> Option<gpui::Bounds<gpui::Pixels>> {
    let selector: &'static str = Box::leak(selector.into_boxed_str());
    rig.cx.update(|window, cx| window.draw(cx));
    rig.cx.debug_bounds(selector)
}

fn click(rig: &mut Rig, selector: String) {
    let target = painted(rig, selector.clone())
        .unwrap_or_else(|| panic!("{selector} is painted"))
        .center();
    rig.cx.simulate_click(target, Modifiers::none());
    rig.cx.run_until_parked_with_frame();
}

fn mount_with_two_panes(cx: &mut TestAppContext) -> (PathBuf, Rig, Running, u64) {
    let mut rig = Rig::mount_rendered(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let server = open_alpha(&home);
    attach(&mut rig);
    rig.focus("a");
    split(&mut rig);
    assert_converged(&mut rig, &home);
    let b = rig.surface_id("b");
    (home, rig, server, b)
}

fn detach(rig: &mut Rig, home: &Path, surface: u64) {
    call(home, "surface.detach", json!({"surface_id": surface}));
    pump(rig, "the terminal leaving its tab", |app| {
        settled(app) && shown_panes(app) == 1
    });
}

fn detached_names(rig: &mut Rig) -> Vec<String> {
    rig.cx.update(|_, cx| {
        let detached = rig.app.read(cx).detached_terminals(0, cx);
        detached.into_iter().map(|held| held.name).collect()
    })
}

fn long_lived_program() -> (&'static str, Vec<String>) {
    if cfg!(windows) {
        ("cmd.exe", vec!["/k".to_string()])
    } else {
        ("/bin/sh", vec!["-c".to_string(), "sleep 600".to_string()])
    }
}

#[gpui::test]
fn pin_the_sidebar_lists_a_detached_terminal_and_a_click_shows_it_in_a_new_tab(
    cx: &mut TestAppContext,
) {
    if super::super::ran_in_its_own_home(
        pin_the_sidebar_lists_a_detached_terminal_and_a_click_shows_it_in_a_new_tab,
    ) {
        return;
    }
    let (home, mut rig, server, b) = mount_with_two_panes(cx);
    let row = format!("detached-row-{b}");
    assert!(
        painted(&mut rig, row.clone()).is_none(),
        "no row without a detached terminal"
    );
    let session = sessions_of(&window_snapshot(&mut rig))[1].clone();
    call(
        &home,
        "surface.rename",
        json!({"surface_id": b, "name": "night build"}),
    );
    detach(&mut rig, &home, b);
    assert_eq!(detached_names(&mut rig), ["night build"]);

    click(&mut rig, row.clone());
    pump(&mut rig, "the terminal in a new tab", |app| {
        settled(app) && shown_tabs(app) == 2
    });
    assert_converged(&mut rig, &home);
    assert!(
        painted(&mut rig, row).is_none(),
        "the row leaves with the terminal"
    );
    let view = server_view(&home).state;
    assert!(view.workspaces[0].detached.is_empty());
    let placed = view.workspaces[0].tabs[1]
        .panes()
        .next()
        .expect("the new tab holds a pane");
    assert_eq!(placed.surface.id.0, b);
    assert_eq!(placed.surface.session(), session.as_ref());
    assert_eq!(
        rig.cx.update(|_, cx| model_active_tab(rig.app.read(cx))),
        Some(1),
        "the shown terminal takes the focus"
    );
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_a_detached_terminal_whose_program_ends_says_so(cx: &mut TestAppContext) {
    if super::super::ran_in_its_own_home(pin_a_detached_terminal_whose_program_ends_says_so) {
        return;
    }
    let (home, mut rig, server, _) = mount_with_two_panes(cx);
    let (shell, args) = long_lived_program();
    let host = Arc::clone(server.host.as_ref().expect("the server runs"));
    let session = host
        .create(paneflow_host::CreateSession {
            shell: Some(shell.to_string()),
            args,
            cwd: Some(home.display().to_string()),
            ..paneflow_host::CreateSession::default()
        })
        .expect("a terminal")
        .manifest
        .session;
    let created = call(
        &home,
        "surface.create",
        json!({"variant": "terminal.shell", "detached": true}),
    );
    let surface = created["surface_id"].as_u64().expect("a surface");
    call(
        &home,
        "layout.apply",
        json!({"ops": [
            {"op": "unbind_session", "surface": surface},
            {"op": "bind_session", "surface": surface, "session": session},
        ]}),
    );
    let ended = |rig: &mut Rig, wanted: bool| {
        let deadline = Instant::now() + PATIENCE;
        loop {
            rig.cx.advance_clock(Duration::from_millis(250));
            rig.cx.run_until_parked_with_frame();
            rig.act(|app, _, cx| {
                app.process_layout_client(cx);
                app.process_host_agent_frames(cx);
            });
            let shown = rig.cx.update(|_, cx| {
                rig.app
                    .read(cx)
                    .detached_terminals(0, cx)
                    .iter()
                    .any(|held| held.session.as_ref() == Some(&session) && held.ended == wanted)
            });
            if shown {
                break;
            }
            assert!(Instant::now() < deadline, "the row never said {wanted}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    ended(&mut rig, false);
    host.stop(&session, None).expect("the program ends");
    ended(&mut rig, true);
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_the_window_closes_a_detached_terminal_and_the_server_forgets_it(cx: &mut TestAppContext) {
    if super::super::ran_in_its_own_home(
        pin_the_window_closes_a_detached_terminal_and_the_server_forgets_it,
    ) {
        return;
    }
    let (home, mut rig, server, b) = mount_with_two_panes(cx);
    call(&home, "workspace.create", json!({"name": "beta"}));
    detach(&mut rig, &home, b);
    rig.act(|app, window, cx| {
        app.run_detached_action(
            DetachedAction::Close(DetachedAt::here(paneflow_layout::SurfaceId(b))),
            window,
            cx,
        );
    });
    pump(&mut rig, "the detached terminal closing", |app| {
        settled(app)
            && app
                .layout
                .workspace_detaching(paneflow_layout::SurfaceId(b))
                .is_none()
    });
    assert_converged(&mut rig, &home);
    assert!(server_view(&home).state.workspaces[0].detached.is_empty());
    assert!(painted(&mut rig, format!("detached-row-{b}")).is_none());
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_closing_a_workspace_names_its_detached_terminals_first(cx: &mut TestAppContext) {
    if super::super::ran_in_its_own_home(pin_closing_a_workspace_names_its_detached_terminals_first)
    {
        return;
    }
    let (home, mut rig, server, b) = mount_with_two_panes(cx);
    call(&home, "workspace.create", json!({"name": "beta"}));
    detach(&mut rig, &home, b);
    let close_alpha = |rig: &mut Rig| {
        rig.act(|app, window, cx| {
            let alpha = app.workspaces.iter().position(|ws| ws.title == "alpha");
            app.request_close(
                CloseTarget::Workspace(alpha.expect("alpha")),
                Some(window),
                cx,
            );
        });
    };
    close_alpha(&mut rig);
    assert!(
        painted(&mut rig, "selection-close-detached".to_string()).is_some(),
        "the dialog names the detached terminal"
    );
    rig.cx.simulate_keystrokes("escape");
    pump(&mut rig, "the dialog closing", settled);
    assert_eq!(server_view(&home).state.workspaces.len(), 2);

    close_alpha(&mut rig);
    painted(&mut rig, "selection-close-detached".to_string());
    rig.cx.simulate_keystrokes("enter");
    let deadline = Instant::now() + PATIENCE;
    while server_view(&home).state.workspaces.len() == 2 {
        rig.cx.advance_clock(Duration::from_millis(250));
        rig.cx.run_until_parked_with_frame();
        rig.act(|app, _, cx| app.process_layout_client(cx));
        assert!(Instant::now() < deadline, "alpha never closed");
    }
    assert_converged(&mut rig, &home);
    assert_eq!(rig.workspaces(), ["*beta"]);

    rig.act(|app, window, cx| {
        app.session_exit_pending = true;
        app.request_close(CloseTarget::Workspace(0), Some(window), cx)
    });
    pump(
        &mut rig,
        "beta, with nothing detached, closing at once",
        |app| app.workspaces.is_empty() && app.layout.sync.is_drained(),
    );
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_the_window_names_the_programs_of_a_layout_set_aside(cx: &mut TestAppContext) {
    if super::super::ran_in_its_own_home(pin_the_window_names_the_programs_of_a_layout_set_aside) {
        return;
    }
    super::super::forget_the_previous_pin();
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let server = Running::open(&home);
    let (shell, args) = long_lived_program();
    server
        .host
        .as_ref()
        .expect("the server runs")
        .create(paneflow_host::CreateSession {
            shell: Some(shell.to_string()),
            args,
            cwd: Some(home.display().to_string()),
            ..paneflow_host::CreateSession::default()
        })
        .expect("a terminal");
    server.stop();
    let database = paneflow_home::state_database_path_in(&home);
    let _ = std::fs::remove_file(database.with_extension("db-wal"));
    std::fs::write(&database, "not a database").expect("a damaged database");

    let server = Running::open(&home);
    let kept = server_layout_status(&home)["set_aside"][0]["path"]
        .as_str()
        .expect("the file set aside")
        .to_string();
    let mut rig = Rig::mount_window(
        cx,
        crate::app::fake_host::FakeHost::default(),
        crate::app::bootstrap::Startup::ConformanceWithServer,
        true,
    );
    let notice = rig
        .app
        .read_with(&rig.cx, |app, _| {
            app.set_aside_dialog
                .shown()
                .map(|notice| notice.told.clone())
        })
        .expect("the window says it");
    assert_eq!(notice.files, [std::path::PathBuf::from(&kept)]);
    assert!(!notice.text.contains(&kept), "{notice:?}");
    assert_eq!(notice.programs.len(), 1, "{notice:?}");
    assert_eq!(notice.programs[0].1, "ended");
    assert!(notice.resume.is_some(), "{notice:?}");
    assert!(painted(&mut rig, "set-aside-programs".to_string()).is_some());
    click(&mut rig, "set-aside-copy".to_string());
    let copied = rig.cx.update(|_, cx| {
        cx.read_clipboard(gpui::ClipboardKind::Standard)
            .and_then(|item| item.text())
    });
    assert_eq!(copied, Some(kept));
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked_with_frame();
    assert!(painted(&mut rig, "set-aside-dialog".to_string()).is_none());
    finish(&mut rig, server);
}

fn leave_no_pane_to_stop(rig: &mut Rig) {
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

#[gpui::test]
fn pin_quitting_leaves_the_server_and_a_detached_terminal_running(cx: &mut TestAppContext) {
    if super::super::ran_in_its_own_home(
        pin_quitting_leaves_the_server_and_a_detached_terminal_running,
    ) {
        return;
    }
    let (home, mut rig, server, b) = mount_with_two_panes(cx);
    detach(&mut rig, &home, b);
    leave_no_pane_to_stop(&mut rig);
    let (shell, args) = long_lived_program();
    let program = server
        .host
        .as_ref()
        .unwrap()
        .create(paneflow_host::CreateSession {
            shell: Some(shell.into()),
            args,
            cwd: Some(home.display().to_string()),
            ..Default::default()
        })
        .unwrap()
        .manifest;
    rig.act(|app, _, cx| {
        app.owned_sessions = Default::default();
        assert_eq!(app.cached_config.on_quit, None);
        app.request_quit_checked(cx);
    });
    let deadline = Instant::now() + PATIENCE;
    while !rig.has_quit() {
        rig.on_the_app(|app, _| {
            assert!(app.quit_dialog.is_none(), "the window asks before it quits");
        });
        assert!(Instant::now() < deadline, "the quit never ends");
        std::thread::sleep(Duration::from_millis(5));
        rig.cx.run_until_parked_with_frame();
    }
    let status = call(&home, "server.status", json!({}));
    assert_eq!(status["session_count"], 1, "{status}");
    let kept = server
        .host
        .as_ref()
        .unwrap()
        .list(None)
        .into_iter()
        .find(|summary| summary.manifest.session == program.session)
        .expect("the program's session is kept");
    assert!(kept.live, "the program was stopped");
    finish(&mut rig, server);
}

#[gpui::test]
fn pin_the_other_workspaces_close_once_their_question_is_answered(cx: &mut TestAppContext) {
    if super::super::ran_in_its_own_home(
        pin_the_other_workspaces_close_once_their_question_is_answered,
    ) {
        return;
    }
    let (home, mut rig, server, _) = mount_with_two_panes(cx);
    for name in ["beta", "gamma"] {
        call(&home, "workspace.create", json!({"name": name}));
    }
    pump(&mut rig, "three workspaces", |app| {
        app.workspaces.len() == 3
    });
    let question = || "close-other-workspaces".to_string();
    let ask = |rig: &mut Rig| {
        rig.act(|app, window, cx| {
            let beta = app.workspaces.iter().position(|ws| ws.title == "beta");
            let action = crate::app::sidebar::context_menu::WorkspaceMenuAction::CloseOthers;
            app.run_workspace_menu_action(beta.expect("beta"), &action, window, cx);
        });
    };
    ask(&mut rig);
    assert!(painted(&mut rig, question()).is_some());
    rig.cx.simulate_keystrokes("escape");
    pump(&mut rig, "the question dismissed", settled);
    assert_eq!(server_view(&home).state.workspaces.len(), 3);

    ask(&mut rig);
    painted(&mut rig, question());
    rig.cx.simulate_keystrokes("enter");
    let deadline = Instant::now() + PATIENCE;
    while server_view(&home).state.workspaces.len() > 1 {
        rig.cx.advance_clock(Duration::from_millis(250));
        rig.cx.run_until_parked_with_frame();
        rig.act(|app, _, cx| app.process_layout_client(cx));
        assert!(Instant::now() < deadline, "the others never closed");
    }
    assert_converged(&mut rig, &home);
    assert_eq!(rig.workspaces(), ["*beta"]);
    ask(&mut rig);
    assert!(painted(&mut rig, question()).is_none(), "beta is alone");
    finish(&mut rig, server);
}
