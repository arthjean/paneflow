use gpui::TestAppContext;
use gpui::TestBackgroundExecutorExt as _;
use paneflow_config::schema::TerminalSurfaceProfile;
use serde_json::{Value, json};

use super::Rig;
use crate::app::workspace_ops::SurfaceLaunch;
use crate::pane_group::PaneEvent;
use crate::{
    ClosePane, FocusLeft, FocusRight, JumpNextWaiting, NewTab, NextTab, PreviousTab,
    SplitHorizontally, SplitVertically, ToggleZoom, UndoClosePane,
};
use paneflow_layout::MAX_PANES;

fn open_second_tab(rig: &mut Rig) {
    rig.act(|app, window, cx| {
        app.open_tab_with_surface(
            0,
            TerminalSurfaceProfile::Normal,
            SurfaceLaunch::default(),
            window,
            cx,
        )
    });
}

fn finish_program(rig: &mut Rig, name: &str, runtime_ms: u64, code: i32) {
    let terminal = rig.terminal(name);
    rig.act(|_, _, cx| {
        terminal.update(cx, |view, cx| {
            view.record_exit_for_test(std::time::Duration::from_millis(runtime_ms), code, None);
            cx.emit(crate::terminal::TerminalEvent::ChildExited);
        });
    });
}

fn receive_exit_policy_from_the_server(rig: &mut Rig, exit: Value) {
    rig.act(|app, _, cx| {
        let mut snapshot = app.layout.model().snapshot();
        let paneflow_layout::Tab {
            root: Some(paneflow_layout::Node::Split(split)),
            ..
        } = &mut snapshot.state.workspaces[0].tabs[0]
        else {
            panic!("the server split the tab");
        };
        let paneflow_layout::Node::Pane(pane) = &mut split.children[1].node else {
            panic!("the new terminal has a pane");
        };
        pane.surface.definition.options = Some(serde_json::Map::from_iter([("exit".into(), exit)]));
        app.reconcile_layout(snapshot, cx);
    });
}

fn split_v(rig: &mut Rig) {
    rig.act(|app, window, cx| app.handle_split_v(&SplitVertically, window, cx));
}

#[gpui::test]
fn pin_split_by_key_puts_the_new_pane_after_the_focused_one_and_focuses_it(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_split_by_key_puts_the_new_pane_after_the_focused_one_and_focuses_it,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
    assert_eq!(rig.focused().as_deref(), Some("b"));
    rig.focus("a");
    rig.act(|app, window, cx| app.handle_split_h(&SplitHorizontally, window, cx));
    assert_eq!(rig.shape(0, 0), "V(0.500 H(0.500 a, 0.500 c), 0.500 b)");
    assert_eq!(rig.focused().as_deref(), Some("c"));
    assert_eq!(rig.requests(), ["create a", "create b", "create c"]);
}

#[gpui::test]
fn pin_split_is_refused_while_zoomed_and_at_the_pane_limit(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_split_is_refused_while_zoomed_and_at_the_pane_limit) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    rig.act(|app, window, cx| app.handle_toggle_zoom(&ToggleZoom, window, cx));
    rig.requests();
    split_v(&mut rig);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
    assert_eq!(rig.toasts(), ["Unzoom before splitting panes"]);
    assert_eq!(rig.requests(), Vec::<String>::new());
    rig.act(|app, window, cx| app.handle_toggle_zoom(&ToggleZoom, window, cx));
    for _ in 2..MAX_PANES {
        split_v(&mut rig);
    }
    rig.requests();
    let before = rig.shape(0, 0);
    split_v(&mut rig);
    assert_eq!(rig.shape(0, 0), before);
    assert_eq!(rig.requests(), Vec::<String>::new());
    assert!(
        rig.toasts()
            .contains(&format!("Maximum pane count reached ({})", MAX_PANES))
    );
}

#[gpui::test]
fn pin_a_new_surface_joins_its_pane_and_becomes_active(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_new_surface_joins_its_pane_and_becomes_active) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.requests();
    rig.emit("a", PaneEvent::NewTab);
    assert_eq!(rig.shape(0, 0), "a+b*");
    assert_eq!(rig.requests(), ["create b"]);
}

#[gpui::test]
fn pin_a_tab_opened_with_a_listed_shell_keeps_it(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_tab_opened_with_a_listed_shell_keeps_it) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    let id = if cfg!(windows) { "cmd" } else { "sh" };
    let preset = rig.act(|app, _, _| {
        let shell = app.cached_config.listed_shell(id).expect("a listed shell");
        app.new_tab_presets(0)
            .into_iter()
            .find(|preset| preset.is_listed_shell() && preset.label == shell.name)
            .expect("the shell in the new tab menu")
    });
    rig.emit("a", PaneEvent::NewTabPreset(preset));
    assert_eq!(rig.shape(0, 0), "a+b*");
    let shells = rig.act(|app, _, _| {
        app.layout.model().state().workspaces[0]
            .panes()
            .map(|pane| pane.surface.definition.shell.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(shells, [None, Some(id.to_string())]);
}

#[gpui::test]
fn pin_closing_the_dock_is_recorded_so_a_crash_does_not_reopen_it(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_closing_the_dock_is_recorded_so_a_crash_does_not_reopen_it) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.act(|app, _, cx| {
        app.diff_dock
            .diff_tabs
            .push(crate::app::diff_dock::DiffDockTab::PendingFile);
        app.diff_dock.diff_active_tab = 0;
        app.diff_dock.picked = true;
        app.toggle_diff_dock(cx);
    });
    rig.cx.run_until_parked_with_frame();
    let open_recorded = || {
        crate::window_state::recorded_layout()
            .and_then(|layout| layout.docks.first().map(|dock| dock.dock.open))
    };
    assert_eq!(open_recorded(), Some(true), "opening the dock is recorded");
    rig.act(|app, _, cx| app.toggle_diff_dock(cx));
    rig.cx.run_until_parked_with_frame();
    assert_eq!(
        open_recorded(),
        Some(false),
        "closing the dock is recorded before any later save"
    );
}

#[gpui::test]
fn pin_new_tab_follows_the_selected_terminal_after_cd(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_new_tab_follows_the_selected_terminal_after_cd) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("first");
    let second = root.path().join("second");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    let a = rig.terminal("a");
    rig.act(|app, window, cx| {
        a.update(cx, |view, _| {
            view.terminal.reported_cwd = Some(first.display().to_string());
            view.terminal.pane_facts.foreground = Some(
                serde_json::from_value(json!({
                    "pid": 42, "name": "shell", "cwd": second
                }))
                .unwrap(),
            );
        });
        app.handle_new_tab(&NewTab, window, cx);
    });
    let b = rig.terminal("b");
    rig.act(|app, window, cx| {
        assert!(b.read(cx).launched_under(&first));
        b.update(cx, |view, _| {
            view.terminal.pane_facts.foreground = Some(
                serde_json::from_value(json!({
                    "pid": 43, "name": "shell", "cwd": second
                }))
                .unwrap(),
            );
        });
        app.open_shell_tab(0, window, cx);
    });
    let c = rig.terminal("c");
    rig.act(|app, window, cx| {
        assert!(c.read(cx).launched_under(&second));
        app.focus_workspace_tab(0, 0, window, cx);
        app.handle_new_tab(&NewTab, window, cx);
    });
    let d = rig.terminal("d");
    rig.act(|_, _, cx| assert!(d.read(cx).launched_under(&first)));
}

#[gpui::test]
fn pin_new_tab_uses_the_target_workspaces_selected_pane(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_new_tab_uses_the_target_workspaces_selected_pane) {
        return;
    }
    let mut rig = Rig::mount(cx);
    let alpha = rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    let a = rig.terminal("a");
    let b = rig.terminal("b");
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    rig.act(|_, _, cx| {
        a.update(cx, |view, _| {
            view.terminal.current_cwd = Some(left.path().display().to_string())
        });
        b.update(cx, |view, _| {
            view.terminal.current_cwd = Some(right.path().display().to_string())
        });
    });
    rig.workspace("beta");
    rig.focus("c");
    rig.act(|app, window, cx| app.open_shell_tab(alpha, window, cx));
    let opened = rig.terminal("d");
    rig.act(|_, _, cx| assert!(opened.read(cx).launched_under(right.path())));
}

#[cfg(windows)]
#[gpui::test]
fn pin_new_tab_maps_a_mounted_drive_to_the_local_shell(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_new_tab_maps_a_mounted_drive_to_the_local_shell) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    let a = rig.terminal("a");
    rig.act(|app, window, cx| {
        a.update(cx, |view, _| {
            view.terminal.reported_cwd = Some("/mnt/d/code/app".into())
        });
        app.open_shell_tab(0, window, cx);
    });
    let b = rig.terminal("b");
    rig.act(|_, _, cx| {
        assert_eq!(
            b.read(cx).launch_folder(),
            Some(std::path::Path::new(r"d:\code\app"))
        )
    });
}

#[gpui::test]
fn pin_a_new_tab_appends_and_is_shown(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_new_tab_appends_and_is_shown) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.requests();
    rig.act(|app, window, cx| {
        app.open_tab_with_surface(
            0,
            TerminalSurfaceProfile::Normal,
            SurfaceLaunch::default(),
            window,
            cx,
        )
    });
    assert_eq!(rig.tabs(0), ["=a", "*=b"]);
    assert_eq!(rig.focused().as_deref(), Some("b"));
    assert_eq!(rig.requests(), ["create b"]);
}

#[gpui::test]
fn pin_jumping_to_an_unseen_agent_in_a_hidden_tab_shows_its_tab_and_marks_it_seen(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_jumping_to_an_unseen_agent_in_a_hidden_tab_shows_its_tab_and_marks_it_seen,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.act(|app, window, cx| {
        app.open_tab_with_surface(
            0,
            TerminalSurfaceProfile::Normal,
            SurfaceLaunch::default(),
            window,
            cx,
        )
    });
    let agent_surface = rig.surface_id("a");
    rig.act(|app, _, cx| {
        let mut agent = crate::ai_types::AgentSession::new(
            crate::agent_launcher::TerminalAgent::ClaudeCode,
            crate::ai_types::AgentState::Finished,
        );
        agent.surface_id = Some(agent_surface);
        let workspace = &mut app.workspaces[0];
        workspace.agent_sessions.insert(1, agent);
        crate::pane_state::declare_for_test(workspace, agent_surface, "done", 1, cx);
    });
    rig.workspace("beta");
    assert_eq!(rig.workspaces(), ["alpha", "*beta"]);
    assert_eq!(rig.tabs(0), ["=a", "*=b"]);

    rig.act(|app, window, cx| app.handle_jump_next_waiting(&JumpNextWaiting, window, cx));

    assert_eq!(rig.workspaces(), ["*alpha", "beta"]);
    assert_eq!(rig.tabs(0), ["*=a", "=b"]);
    assert_eq!(rig.focused().as_deref(), Some("a"));
    rig.cx.update(|window, _| window.activate_window());
    rig.cx.run_until_parked_with_frame();
    let state = rig.act(|app, window, cx| {
        app.mark_viewed_records_seen(window.is_window_active(), cx);
        crate::pane_state::surface_state(&app.workspaces[0], agent_surface, cx)
    });
    assert_eq!(
        state,
        crate::pane_state::PaneState::Idle,
        "the frame after the jump marks the shown agent seen"
    );
}

#[gpui::test]
fn pin_muting_a_tab_silences_its_surfaces_only_and_checks_its_menu_row(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_muting_a_tab_silences_its_surfaces_only_and_checks_its_menu_row,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.act(|app, window, cx| {
        app.open_tab_with_surface(
            0,
            TerminalSurfaceProfile::Normal,
            SurfaceLaunch::default(),
            window,
            cx,
        )
    });
    let first = rig.surface_id("a");
    let second = rig.surface_id("b");
    let mute_row_checked = |rig: &mut Rig| {
        rig.act(|app, _, cx| {
            let key = crate::app::window::TabKey::of(&app.workspaces[0], 1).expect("a tab");
            let menu = app.tab_menu(key, cx).expect("the tab menu");
            let row = (0..menu.entries().len())
                .find(|index| {
                    matches!(
                        menu.action_at(*index),
                        Some(crate::app::sidebar::context_menu::TabMenuAction::ToggleMute)
                    )
                })
                .expect("the tab menu offers Mute Tab");
            menu.checked_at_for_test(row)
        })
    };
    assert!(!mute_row_checked(&mut rig));
    rig.act(|app, _, cx| app.toggle_tab_muted(0, 1, cx));
    let muted = rig.act(move |app, _, cx| {
        let ws_id = app.workspaces[0].id;
        (
            app.surface_is_muted(ws_id, first, cx),
            app.surface_is_muted(ws_id, second, cx),
        )
    });
    assert_eq!(
        muted,
        (false, true),
        "only the muted tab's surface is silenced"
    );
    assert!(mute_row_checked(&mut rig), "Mute Tab shows its check mark");
    rig.act(|app, _, cx| app.toggle_tab_muted(0, 1, cx));
    let muted_again = rig.act(move |app, _, cx| {
        let ws_id = app.workspaces[0].id;
        app.surface_is_muted(ws_id, second, cx)
    });
    assert!(!muted_again, "a second Mute Tab unmutes it");
}

#[gpui::test]
fn pin_a_new_workspace_from_a_folder_is_an_empty_shell_and_is_shown(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_new_workspace_from_a_folder_is_an_empty_shell_and_is_shown)
    {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.requests();
    let folder = tempfile::tempdir().expect("a folder");
    let path = folder.path().to_path_buf();
    rig.act(|app, _, cx| app.open_workspace_folders(std::slice::from_ref(&path), cx));
    let title = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    assert_eq!(rig.workspaces(), ["alpha".to_string(), format!("*{title}")]);
    assert_eq!(rig.tabs(1), ["*=empty"]);
    assert_eq!(rig.requests(), Vec::<String>::new());
    let model_shown = rig
        .cx
        .update(|_, cx| rig.app.read(cx).layout.model().state().active_workspace);
    assert_eq!(model_shown, 1);
    rig.act(|app, _, cx| app.open_workspace_folders(std::slice::from_ref(&path), cx));
    assert_eq!(rig.workspaces().len(), 2);
}

#[gpui::test]
fn pin_dropped_folders_open_once_checked_in_the_background_and_files_are_ignored(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_dropped_folders_open_once_checked_in_the_background_and_files_are_ignored,
    ) {
        return;
    }
    cx.executor().allow_parking();
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    let root = tempfile::tempdir().expect("a folder");
    let file = root.path().join("notes.txt");
    std::fs::write(&file, "notes").expect("a file");
    let folders = ["one", "two"].map(|name| root.path().join(name));
    for folder in &folders {
        std::fs::create_dir(folder).expect("a dropped folder");
    }
    let dropped = vec![file, folders[0].clone(), folders[1].clone()];
    let at_once = rig.act(move |app, _, cx| {
        app.open_checked_workspace_folders(dropped, cx);
        app.workspaces.len()
    });
    assert_eq!(at_once, 1, "the gesture itself never reads the disk");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while rig.workspaces().len() < 3 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
        rig.act(|_, _, _| ());
    }
    assert_eq!(rig.workspaces(), ["alpha", "one", "*two"]);
}

#[gpui::test]
fn pin_close_by_key_holds_the_session_and_focuses_the_previous_sibling(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_close_by_key_holds_the_session_and_focuses_the_previous_sibling,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    split_v(&mut rig);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.250 b, 0.250 c)");
    rig.requests();
    rig.focus("b");
    rig.act(|app, window, cx| app.handle_close_pane(&ClosePane, window, cx));
    assert_eq!(rig.shape(0, 0), "V(0.625 a, 0.375 c)");
    assert_eq!(rig.focused().as_deref(), Some("a"));
    assert_eq!(rig.requests(), ["hold b"]);
}

#[gpui::test]
fn pin_closing_the_last_pane_by_key_closes_its_tab_and_undo_reopens_it(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_closing_the_last_pane_by_key_closes_its_tab_and_undo_reopens_it,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    open_second_tab(&mut rig);
    assert_eq!(rig.tabs(0), ["=a", "*=b"]);
    rig.focus("b");
    rig.requests();
    rig.act(|app, window, cx| app.handle_close_pane(&ClosePane, window, cx));
    assert_eq!(rig.tabs(0), ["*=a"]);
    assert_eq!(rig.focused().as_deref(), Some("a"));
    assert_eq!(rig.requests(), ["hold b"]);
    rig.act(|app, window, cx| app.handle_undo_close_pane(&UndoClosePane, window, cx));
    assert_eq!(rig.tabs(0), ["=a", "*=b"]);
    assert_eq!(rig.requests(), ["reattach b"]);
}

#[gpui::test]
fn pin_closing_the_last_pane_of_a_workspace_removes_it_and_shows_the_next_one(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_closing_the_last_pane_of_a_workspace_removes_it_and_shows_the_next_one,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.workspace("beta");
    rig.workspace("gamma");
    rig.act(|app, window, cx| app.select_workspace(1, window, cx));
    rig.focus("b");
    rig.requests();
    rig.act(|app, window, cx| app.handle_close_pane(&ClosePane, window, cx));
    assert_eq!(rig.workspaces(), ["alpha", "*gamma"]);
    assert_eq!(rig.focused().as_deref(), Some("c"));
    assert_eq!(rig.requests(), ["hold b"]);
    rig.act(|app, window, cx| app.handle_undo_close_pane(&UndoClosePane, window, cx));
    assert_eq!(rig.workspaces(), ["alpha", "*beta", "gamma"]);
    assert_eq!(rig.shape(1, 0), "b");
    assert_eq!(rig.requests(), ["reattach b"]);
}

#[gpui::test]
fn pin_a_program_that_ends_after_the_quick_failure_window_closes_its_pane_for_good(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_program_that_ends_after_the_quick_failure_window_closes_its_pane_for_good,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    rig.requests();
    finish_program(&mut rig, "b", 1_000, 1);
    assert_eq!(rig.shape(0, 0), "a");
    assert_eq!(rig.requests(), ["stop b"]);
    rig.act(|app, window, cx| app.handle_undo_close_pane(&UndoClosePane, window, cx));
    assert_eq!(rig.shape(0, 0), "a");
    assert_eq!(rig.toasts(), ["No closed pane to restore"]);
}

#[gpui::test]
fn pin_a_terminal_exit_policy_from_the_layout_keeps_the_pane(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_terminal_exit_policy_from_the_layout_keeps_the_pane) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    rig.requests();
    receive_exit_policy_from_the_server(&mut rig, json!({"on_completion": false}));
    finish_program(&mut rig, "b", 1_000, 0);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
    assert!(rig.requests().is_empty());
}

#[gpui::test]
fn pin_a_terminal_uses_the_quick_failure_threshold_from_the_server(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_terminal_uses_the_quick_failure_threshold_from_the_server) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    rig.requests();
    receive_exit_policy_from_the_server(&mut rig, json!({"quick_exit_threshold_ms": 2_000}));
    finish_program(&mut rig, "b", 1_000, 127);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
    assert!(rig.requests().is_empty());
}

#[gpui::test]
fn pin_a_program_that_fails_within_the_quick_failure_window_keeps_its_pane(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_program_that_fails_within_the_quick_failure_window_keeps_its_pane,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    rig.requests();
    finish_program(&mut rig, "b", 100, 127);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
    assert!(rig.requests().is_empty());
    finish_program(&mut rig, "a", 100, 0);
    assert_eq!(rig.shape(0, 0), "b");
}

#[gpui::test]
fn pin_a_program_that_ends_in_the_last_pane_of_a_workspace_removes_the_workspace(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_program_that_ends_in_the_last_pane_of_a_workspace_removes_the_workspace,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.workspace("beta");
    rig.requests();
    finish_program(&mut rig, "b", 5_000, 0);
    assert_eq!(rig.workspaces(), ["*alpha"]);
    assert_eq!(rig.requests(), ["stop b"]);
}

#[gpui::test]
fn pin_closing_a_zoomed_pane_by_key_leaves_zoom_and_focuses_the_pane_before_it(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_closing_a_zoomed_pane_by_key_leaves_zoom_and_focuses_the_pane_before_it,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    split_v(&mut rig);
    rig.focus("c");
    rig.act(|app, window, cx| app.handle_toggle_zoom(&ToggleZoom, window, cx));
    rig.requests();
    rig.act(|app, window, cx| app.handle_close_pane(&ClosePane, window, cx));
    assert_eq!(rig.shape(0, 0), "V(0.625 a, 0.375 b)");
    assert_eq!(rig.focused().as_deref(), Some("b"));
    assert_eq!(rig.requests(), ["hold c"]);
}

#[gpui::test]
fn pin_the_header_maximize_button_zooms_its_own_pane_and_restores_the_layout(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_the_header_maximize_button_zooms_its_own_pane_and_restores_the_layout,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    let zoomed = |rig: &mut Rig| rig.act(|app, _, _| app.workspaces[0].is_zoomed());
    rig.emit("a", PaneEvent::ToggleZoom);
    assert!(
        zoomed(&mut rig),
        "the maximize button zooms the pane it sits on"
    );
    let a = rig.pane("a");
    assert!(
        rig.act(|_, _, cx| a.read(cx).place().zoomed),
        "the pane that was not focused is the one zoomed"
    );
    rig.emit("a", PaneEvent::ToggleZoom);
    assert!(!zoomed(&mut rig), "a second press restores the layout");
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
}

#[gpui::test]
fn pin_closing_a_pane_from_its_header_stops_the_session_and_records_nothing(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_closing_a_pane_from_its_header_stops_the_session_and_records_nothing,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    rig.requests();
    rig.emit("b", PaneEvent::CloseRequested);
    assert_eq!(rig.shape(0, 0), "a");
    assert_eq!(rig.requests(), ["stop b"]);
    rig.act(|app, window, cx| app.handle_undo_close_pane(&UndoClosePane, window, cx));
    assert_eq!(rig.shape(0, 0), "a");
    assert_eq!(rig.toasts(), ["No closed pane to restore"]);
}

#[gpui::test]
fn pin_removing_the_last_pane_of_a_tab_closes_the_tab(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_removing_the_last_pane_of_a_tab_closes_the_tab) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    open_second_tab(&mut rig);
    rig.requests();
    let pane = rig.pane("b");
    let terminal = rig.terminal("b");
    rig.act(|app, _, cx| {
        app.perform_close(
            crate::app::close_policy::CloseTarget::Surface { pane, terminal },
            crate::app::close_policy::CloseIntent::Stop,
            None,
            cx,
        );
    });
    assert_eq!(rig.tabs(0), ["*=a"]);
    assert_eq!(rig.requests(), ["stop b"]);
}

#[gpui::test]
fn pin_closing_a_surface_stops_it_and_keeps_its_neighbour(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_closing_a_surface_stops_it_and_keeps_its_neighbour) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.emit("a", PaneEvent::NewTab);
    rig.emit("a", PaneEvent::NewTab);
    assert_eq!(rig.shape(0, 0), "a+b+c*");
    rig.requests();
    let middle = rig.terminal("b");
    rig.emit("a", PaneEvent::CloseSurfaceRequested(middle));
    assert_eq!(rig.shape(0, 0), "a+c*");
    assert_eq!(rig.requests(), ["stop b"]);
}

#[gpui::test]
fn pin_closing_a_tab_holds_every_surface_and_shows_the_neighbour(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_closing_a_tab_holds_every_surface_and_shows_the_neighbour) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    open_second_tab(&mut rig);
    split_v(&mut rig);
    rig.emit("c", PaneEvent::NewTab);
    assert_eq!(rig.tabs(0), ["=a", "*=V(0.500 b, 0.500 c+d*)"]);
    rig.requests();
    rig.act(|app, window, cx| app.close_workspace_tab(0, 1, window, cx));
    assert_eq!(rig.tabs(0), ["*=a"]);
    assert_eq!(rig.focused().as_deref(), Some("a"));
    let mut requests = rig.requests();
    requests.sort();
    assert_eq!(requests, ["hold b", "hold c", "hold d"]);
}

#[gpui::test]
fn pin_closing_a_workspace_stops_its_sessions_and_shows_the_next_one(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_closing_a_workspace_stops_its_sessions_and_shows_the_next_one)
    {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.workspace("beta");
    rig.workspace("gamma");
    rig.act(|app, window, cx| app.select_workspace(1, window, cx));
    rig.requests();
    rig.act(|app, window, cx| app.close_workspace_at(1, window, cx));
    assert_eq!(rig.workspaces(), ["alpha", "*gamma"]);
    assert_eq!(rig.focused().as_deref(), Some("c"));
    assert_eq!(rig.requests(), ["stop b"]);
}

#[gpui::test]
fn pin_undo_within_the_hold_reattaches_the_pane_in_its_place(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_undo_within_the_hold_reattaches_the_pane_in_its_place) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    split_v(&mut rig);
    rig.focus("c");
    let before = rig.shape(0, 0);
    rig.act(|app, window, cx| app.handle_close_pane(&ClosePane, window, cx));
    assert_eq!(rig.shape(0, 0), "V(0.625 a, 0.375 b)");
    rig.requests();
    rig.act(|app, window, cx| app.handle_undo_close_pane(&UndoClosePane, window, cx));
    assert_eq!(rig.shape(0, 0), before);
    assert_eq!(rig.focused().as_deref(), Some("c"));
    assert_eq!(rig.requests(), ["reattach c"]);
}

#[gpui::test]
fn pin_undo_of_a_pane_with_several_surfaces_restores_all_of_them(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_undo_of_a_pane_with_several_surfaces_restores_all_of_them) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    rig.emit("b", PaneEvent::NewTab);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b+c*)");
    rig.focus("c");
    rig.requests();
    rig.act(|app, window, cx| app.handle_close_pane(&ClosePane, window, cx));
    assert_eq!(rig.requests(), ["hold b", "hold c"]);
    rig.act(|app, window, cx| app.handle_undo_close_pane(&UndoClosePane, window, cx));
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b+c*)");
    assert_eq!(rig.requests(), ["reattach b", "reattach c"]);
}

#[gpui::test]
fn pin_focus_select_and_rename_move_no_session(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_focus_select_and_rename_move_no_session) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    rig.act(|app, window, cx| app.handle_focus_left(&FocusLeft, window, cx));
    assert_eq!(rig.focused().as_deref(), Some("a"));
    rig.act(|app, window, cx| app.handle_focus_right(&FocusRight, window, cx));
    assert_eq!(rig.focused().as_deref(), Some("b"));
    rig.act(|app, window, cx| {
        app.open_tab_with_surface(
            0,
            TerminalSurfaceProfile::Normal,
            SurfaceLaunch::default(),
            window,
            cx,
        )
    });
    rig.workspace("beta");
    rig.requests();
    rig.act(|app, window, cx| app.select_workspace_tab(0, 0, window, cx));
    assert_eq!(rig.workspaces(), ["*alpha", "beta"]);
    assert_eq!(rig.tabs(0), ["*=V(0.500 a, 0.500 b)", "=c"]);
    assert_eq!(rig.focused().as_deref(), Some("a"));
    rig.act(|app, window, cx| app.select_workspace(1, window, cx));
    assert_eq!(rig.focused().as_deref(), Some("d"));
    rig.act(|app, _, cx| {
        app.begin_tab_rename(0, 1, cx);
        app.rename_input
            .update(cx, |input, cx| input.set_value("  renamed  ", cx));
        app.commit_rename(cx);
    });
    assert_eq!(rig.tabs(0), ["*=V(0.500 a, 0.500 b)", "renamed=c"]);
    let names = |rig: &mut Rig| {
        rig.cx.update(|_, cx| {
            let app = rig.app.read(cx);
            (
                app.layout.model().state().workspaces[0].tabs[1]
                    .name
                    .clone(),
                app.workspaces[0].tabs()[1].name().map(str::to_string),
            )
        })
    };
    assert_eq!(
        names(&mut rig),
        (Some("renamed".to_string()), Some("renamed".to_string()))
    );
    rig.act(|app, _, cx| app.reset_tab_name(0, 1, cx));
    assert_eq!(names(&mut rig), (None, None));
    rig.rename_surface_from_the_server("a", Some("custom"));
    let custom = rig.state().workspaces[0].tabs[0]
        .layout
        .as_ref()
        .and_then(|layout| match layout {
            paneflow_config::schema::LayoutNode::Split { children, .. } => {
                children.first().cloned()
            }
            paneflow_config::schema::LayoutNode::Pane { .. } => None,
        })
        .and_then(|first| match first {
            paneflow_config::schema::LayoutNode::Pane { surfaces } => surfaces
                .first()
                .and_then(|surface| surface.custom_name.clone()),
            paneflow_config::schema::LayoutNode::Split { .. } => None,
        });
    assert_eq!(custom.as_deref(), Some("custom"));
    assert_eq!(rig.requests(), Vec::<String>::new());
}

#[gpui::test]
fn pin_the_new_tab_action_opens_a_shell_without_the_launcher(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_new_tab_action_opens_a_shell_without_the_launcher) {
        return;
    }
    let mut rig = Rig::mount(cx);
    let ws = rig.workspace("alpha");
    rig.focus("a");
    rig.requests();
    rig.act(|app, window, cx| app.handle_new_tab(&NewTab, window, cx));
    rig.cx.run_until_parked_with_frame();
    assert!(
        rig.act(|app, _, _| app.pane_palette.is_none()),
        "a new tab starts a shell instead of the launcher"
    );
    assert_eq!(rig.requests(), ["create b"]);
    assert_eq!(rig.shape(ws, 1), "b");
    assert_eq!(rig.focused().as_deref(), Some("b"));
    rig.act(|app, window, cx| app.handle_previous_tab(&PreviousTab, window, cx));
    assert_eq!(rig.focused().as_deref(), Some("a"));
    rig.act(|app, window, cx| app.handle_next_tab(&NextTab, window, cx));
    rig.cx.run_until_parked_with_frame();
    assert_eq!(rig.focused().as_deref(), Some("b"));
}

#[gpui::test]
fn pin_split_by_key_follows_the_focused_shell_after_cd(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_split_by_key_follows_the_focused_shell_after_cd) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let source = rig.terminal("a");
    rig.act(|_, _, cx| {
        source.update(cx, |view, _| {
            view.terminal.reported_cwd = Some(first.path().display().to_string());
            view.terminal.pane_facts.foreground = Some(
                serde_json::from_value(json!({
                    "pid": 42, "name": "shell", "cwd": second.path()
                }))
                .unwrap(),
            );
        });
    });
    split_v(&mut rig);
    let b = rig.terminal("b");
    rig.act(|_, _, cx| {
        assert!(b.read(cx).launched_under(first.path()));
        source.update(cx, |view, _| view.terminal.reported_cwd = None);
    });
    rig.focus("a");
    rig.act(|app, window, cx| app.handle_split_h(&SplitHorizontally, window, cx));
    let c = rig.terminal("c");
    rig.act(|_, _, cx| assert!(c.read(cx).launched_under(second.path())));
}

#[gpui::test]
fn pin_header_split_starts_in_the_shells_current_directory(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_header_split_starts_in_the_shells_current_directory) {
        return;
    }
    let mut rig = Rig::mount(cx);
    let ws = rig.workspace("alpha");
    let folder = tempfile::tempdir().unwrap();
    let source = rig.terminal("a");
    rig.act(|app, _, cx| {
        app.workspaces[ws].cwd = std::env::temp_dir().display().to_string();
        source.update(cx, |view, _| {
            view.terminal.current_cwd = Some(folder.path().display().to_string());
        });
    });
    rig.emit(
        "a",
        PaneEvent::Split(crate::layout::SplitDirection::Vertical),
    );
    let split = rig.terminal("b");
    let opened = rig.act(|_, _, cx| split.read(cx).opens_in_for_test());
    assert_eq!(opened, (Some(folder.path().to_owned()), None));
}

#[gpui::test]
fn pin_the_pane_header_split_opens_a_shell_without_the_launcher(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_pane_header_split_opens_a_shell_without_the_launcher) {
        return;
    }
    let mut rig = Rig::mount(cx);
    let ws = rig.workspace("alpha");
    rig.focus("a");
    rig.requests();
    rig.emit(
        "a",
        PaneEvent::Split(crate::layout::SplitDirection::Vertical),
    );
    assert!(
        rig.act(|app, _, _| app.pane_palette.is_none()),
        "a split starts a shell instead of the launcher"
    );
    assert_eq!(rig.requests(), ["create b"]);
    assert_eq!(rig.shape(ws, 0), "V(0.500 a, 0.500 b)");
    rig.act(|app, window, cx| app.settle_layout_focus(window, cx));
    assert_eq!(rig.focused().as_deref(), Some("b"));
}

#[gpui::test]
fn pin_reduce_motion_from_settings_and_from_a_config_reload_reaches_every_view(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_reduce_motion_from_settings_and_from_a_config_reload_reaches_every_view,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    let from_settings = rig.act(|app, _, cx| {
        app.persist_setting(false, "reduce_motion", serde_json::json!(true), cx);
        cx.reduce_motion()
    });
    assert!(
        from_settings,
        "the Settings toggle reaches every view at once"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !rig.act(|app, _, _| app.pending_settings.is_empty()) {
        assert!(
            std::time::Instant::now() < deadline,
            "the Settings write never landed"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
        rig.cx.run_until_parked_with_frame();
    }
    let reloaded = rig.act(|app, _, cx| {
        let config = paneflow_config::schema::PaneFlowConfig {
            reduce_motion: Some(false),
            ..app.cached_config.clone()
        };
        *app.pending_config.lock().unwrap_or_else(|e| e.into_inner()) = Some(config);
        app.process_config_changes(cx);
        cx.reduce_motion()
    });
    assert!(!reloaded, "an edit of paneflow.json applies the same way");
    let kept = rig.act(|app, _, cx| {
        app.process_config_changes(cx);
        cx.reduce_motion()
    });
    assert!(!kept, "no accepted reload leaves the last applied value");
}

#[gpui::test]
fn pin_a_config_reload_to_system_mode_takes_the_variant_of_the_system_appearance(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_config_reload_to_system_mode_takes_the_variant_of_the_system_appearance,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    let config = paneflow_config::schema::PaneFlowConfig {
        theme: Some("Default Dark".to_string()),
        theme_mode: Some("system".to_string()),
        ..Default::default()
    };
    let theme = rig.act(move |app, _, cx| {
        *app.pending_config.lock().unwrap_or_else(|e| e.into_inner()) = Some(config);
        app.process_config_changes(cx);
        app.cached_config.theme.clone()
    });
    assert_eq!(
        theme.as_deref(),
        Some("Default Light"),
        "the test platform reports a light appearance"
    );
}

fn set_program_title(rig: &mut Rig, name: &str, title: &str) {
    let terminal = rig.terminal(name);
    let title = title.to_string();
    rig.act(|_, _, cx| {
        terminal.update(cx, |view, cx| {
            view.terminal.program_title = Some(title);
            cx.notify();
        });
    });
}

fn row_text(rig: &mut Rig) -> (String, String) {
    rig.act(|app, _, cx| {
        let text = app.tab_text(app.workspaces[0].active_tab(), cx);
        (text.shown, text.raw)
    })
}

fn window_title(rig: &mut Rig) -> Option<String> {
    rig.act(|app, window, cx| app.sync_window_title(window, cx));
    rig.cx.window_title()
}

fn focus_pane(rig: &mut Rig, name: &str) {
    rig.focus(name);
    rig.act(|app, window, cx| {
        app.note_layout_focus(window, cx);
    });
}

#[gpui::test]
fn pin_the_tab_text_follows_the_focused_pane_until_a_name_is_given(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_tab_text_follows_the_focused_pane_until_a_name_is_given) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    focus_pane(&mut rig, "a");
    split_v(&mut rig);
    set_program_title(&mut rig, "a", "Exploration du résumé");
    set_program_title(&mut rig, "b", "Administrator: pwsh.exe - dev");

    focus_pane(&mut rig, "a");
    assert_eq!(
        row_text(&mut rig),
        (
            "Exploration du résumé".to_string(),
            "Exploration du résumé".to_string()
        )
    );
    assert_eq!(
        window_title(&mut rig).as_deref(),
        Some("Exploration du résumé - Paneflow")
    );

    focus_pane(&mut rig, "b");
    assert_eq!(
        row_text(&mut rig),
        (
            "dev Administrator".to_string(),
            "Administrator: pwsh.exe - dev".to_string()
        ),
        "the row shows the prettified text and keeps the raw one for its tooltip"
    );
    assert_eq!(
        window_title(&mut rig).as_deref(),
        Some("dev Administrator - Paneflow")
    );

    rig.act(|app, _, cx| {
        app.begin_tab_rename(0, 0, cx);
        app.rename_input
            .update(cx, |input, cx| input.set_value("review", cx));
        app.commit_rename(cx);
    });
    focus_pane(&mut rig, "a");
    assert_eq!(row_text(&mut rig).0, "review");
    assert_eq!(window_title(&mut rig).as_deref(), Some("review - Paneflow"));
    assert_eq!(
        rig.state().workspaces[0].tabs[0].name.as_deref(),
        Some("review")
    );

    rig.act(|app, _, cx| app.reset_tab_name(0, 0, cx));
    assert_eq!(row_text(&mut rig).0, "Exploration du résumé");
    assert_eq!(rig.state().workspaces[0].tabs[0].name, None);

    for (pane_name, row) in [
        (r"C:\Program Files\PowerShell\7\pwsh.exe", "PowerShell"),
        ("Administrator: cmd.exe - build", "build Administrator"),
        ("notes - draft", "notes - draft"),
    ] {
        rig.rename_surface_from_the_server("a", Some(pane_name));
        assert_eq!(
            row_text(&mut rig),
            (row.to_string(), pane_name.to_string()),
            "{pane_name}"
        );
    }
}

#[gpui::test]
fn pin_the_tab_text_falls_back_to_the_first_pane_and_an_empty_tab_reads_new_tab(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_the_tab_text_falls_back_to_the_first_pane_and_an_empty_tab_reads_new_tab,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    focus_pane(&mut rig, "a");
    split_v(&mut rig);
    set_program_title(&mut rig, "a", "first pane");
    set_program_title(&mut rig, "b", "second pane");
    focus_pane(&mut rig, "b");
    assert_eq!([row_text(&mut rig).0], ["second pane"]);
    let unfocused =
        rig.act(|app, _, cx| crate::tab_text::of(app.workspaces[0].active_tab(), None, cx).shown);
    assert_eq!(
        unfocused, "first pane",
        "a tab with no focused pane shows its first pane"
    );

    rig.act(|app, window, cx| app.handle_close_pane(&ClosePane, window, cx));
    assert_eq!([row_text(&mut rig).0], ["first pane"]);
    assert_eq!(
        window_title(&mut rig).as_deref(),
        Some("first pane - Paneflow")
    );

    let empty = rig.act(|_, _, cx| {
        let tab = crate::workspace::Tab::restored(None, None, None);
        crate::tab_text::of(&tab, None, cx).shown
    });
    assert_eq!(empty, "New tab");
}

#[gpui::test]
fn pin_no_prompt_hook_stop_or_osc_title_names_a_tab(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_no_prompt_hook_stop_or_osc_title_names_a_tab) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    focus_pane(&mut rig, "a");
    set_program_title(&mut rig, "a", "Exploration du résumé");
    let surface = rig.surface_id("a");
    let workspace_id = rig.act(|app, _, _| app.workspaces[0].id);
    let transcript = tempfile::NamedTempFile::new().expect("a transcript file");

    rig.act(|app, _, cx| {
        app.apply_projected_agent_metadata(
            "ai.session_start",
            &json!({"tool": "claude"}),
            workspace_id,
            surface,
            cx,
        );
        app.apply_projected_agent_metadata(
            "ai.prompt_submit",
            &json!({"tool": "claude", "prompt": "fix the flaky parser test"}),
            workspace_id,
            surface,
            cx,
        );
    });
    assert_eq!(
        [row_text(&mut rig).0],
        ["Exploration du résumé"],
        "the first prompt does not title the tab"
    );

    let spawned = rig.programs_spawned_during(|rig| {
        rig.act(|app, _, cx| {
            app.apply_projected_agent_metadata(
                "ai.stop",
                &json!({"tool": "claude", "transcript_path": transcript.path()}),
                workspace_id,
                surface,
                cx,
            );
        });

        let terminal = rig.terminal("a");
        rig.act(|_, _, cx| {
            terminal.update(cx, |view, cx| {
                view.terminal.title = "vim notes.md".to_string();
                cx.emit(crate::terminal::TerminalEvent::TitleChanged);
            });
        });
        assert_eq!(rig.state().workspaces[0].tabs[0].name, None);
        assert_eq!(
            rig.act(|app, _, _| app.workspaces[0].active_tab().name().map(str::to_string)),
            None,
            "an OSC title leaves the tab unnamed"
        );
    });
    assert_eq!(
        other_than_git(spawned),
        Vec::<String>::new(),
        "a stop spawns no summarizer"
    );
}

fn other_than_git(spawned: Vec<String>) -> Vec<String> {
    spawned.into_iter().filter(|stem| stem != "git").collect()
}

#[gpui::test]
fn pin_a_custom_button_opens_an_unnamed_tab(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_custom_button_opens_an_unnamed_tab) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.act(|app, _, cx| {
        app.workspaces[0]
            .custom_buttons
            .push(paneflow_config::schema::ButtonCommand {
                id: "b1".to_string(),
                name: "Run dev server".to_string(),
                icon: String::new(),
                command: "echo dev".to_string(),
            });
        app.open_tab_through_model(0, None, None, None, false, cx)
            .expect("an empty tab opens");
        app.ensure_pane_palette_for_empty_workspace(cx);
    });
    let index = rig.act(|app, _, _| {
        app.pane_palette_presets(0)
            .iter()
            .position(|preset| {
                matches!(
                    preset.source,
                    crate::app::pane_palette::PresetSource::Custom(_)
                )
            })
            .expect("the button is offered")
    });
    rig.act(|app, window, cx| app.pane_palette_launch(index, window, cx));
    let tabs = rig.act(|app, _, _| {
        app.workspaces[0]
            .tabs()
            .iter()
            .map(|tab| (tab.root.is_some(), tab.name().map(str::to_string)))
            .collect::<Vec<_>>()
    });
    assert_eq!(tabs, [(true, None), (true, None)]);
    assert_eq!(
        rig.state().workspaces[0]
            .tabs
            .iter()
            .map(|tab| tab.title.clone())
            .collect::<Vec<_>>(),
        ["", ""],
        "the button's label names no tab"
    );
}
