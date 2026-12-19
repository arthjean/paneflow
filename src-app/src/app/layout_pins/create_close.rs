use gpui::TestAppContext;
use paneflow_config::schema::TerminalSurfaceProfile;
use serde_json::json;

use super::{IPC_WAIT, Rig};
use crate::app::workspace_ops::SurfaceLaunch;
use crate::layout::MAX_PANES;
use crate::pane::PaneEvent;
use crate::{
    ClosePane, FocusLeft, FocusRight, JumpNextWaiting, NewTab, NextTab, PreviousTab,
    SplitHorizontally, SplitVertically, ToggleZoom, UndoClosePane,
};

pub(super) const PINS: usize = 41 + if cfg!(unix) { 3 } else { 0 };

fn open_second_tab(rig: &mut Rig<'_>) {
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

fn finish_program(rig: &mut Rig<'_>, name: &str, runtime_ms: u64, code: i32) {
    let terminal = rig.terminal(name);
    rig.act(|_, _, cx| {
        terminal.update(cx, |view, cx| {
            view.record_exit_for_test(std::time::Duration::from_millis(runtime_ms), code, None);
            cx.emit(crate::terminal::TerminalEvent::ChildExited);
        });
    });
}

fn split_v(rig: &mut Rig<'_>) {
    rig.act(|app, window, cx| app.handle_split_v(&SplitVertically, window, cx));
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_split_by_key_puts_the_new_pane_after_the_focused_one_and_focuses_it(
    cx: &mut TestAppContext,
) {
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_split_by_ipc_spawns_next_to_the_anchor_and_leaves_focus(cx: &mut TestAppContext) {
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    rig.requests();
    let anchor = rig.surface_id("a");
    let reply = rig.ipc(
        "surface.split",
        json!({"surface_id": anchor, "direction": "horizontal"}),
    );
    assert_eq!(reply["result"]["split"], json!(true), "{reply}");
    assert_eq!(reply["result"]["new_tab"], json!(false), "{reply}");
    assert_eq!(rig.shape(0, 0), "H(0.500 a, 0.500 b)");
    assert_eq!(rig.focused().as_deref(), Some("a"));
    assert_eq!(rig.requests(), ["create b"]);
}

#[cfg(unix)]
mod teams {
    use super::*;

    fn pane_principal(rig: &mut Rig<'_>, name: &str) -> paneflow_api::Principal {
        paneflow_api::Principal::Pane {
            session: rig.session_of(name).to_string(),
            workspace: None,
        }
    }

    #[gpui::test]
    #[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
    fn pin_a_team_answers_tmux_only_to_a_process_in_the_pane_it_names(cx: &mut TestAppContext) {
        let mut rig = Rig::mount(cx);
        rig.workspace("alpha");
        rig.focus("a");
        split_v(&mut rig);
        rig.requests();
        let lead = rig.surface_id("a");
        let token = rig.act(|app, _, _| app.tmux_teams.issue());
        let closed = paneflow_api::Gates::CLOSED;
        let split = json!({"team": token, "surface_id": lead, "argv": [
            "split-window", "-h", "-P", "-F", "#{pane_id}", "echo spawned-through-the-team-token"
        ]});
        let outsider = pane_principal(&mut rig, "b");
        for caller in [outsider, paneflow_api::Principal::External] {
            let refused = rig.ipc_as("tmux.compat", split.clone(), closed, &caller);
            assert_eq!(refused["result"]["exit"], json!(1), "{refused}");
            assert!(
                refused["result"]["stderr"]
                    .as_str()
                    .is_some_and(|stderr| stderr.contains("does not run in")),
                "{refused}"
            );
        }
        assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
        assert_eq!(rig.requests(), Vec::<String>::new());

        let leader = pane_principal(&mut rig, "a");
        let shown = rig.ipc_as(
            "tmux.compat",
            json!({"team": token, "surface_id": lead, "argv": ["display-message", "-p", "#{pane_id}"]}),
            closed,
            &leader,
        );
        assert_eq!(
            shown["result"],
            json!({"stdout": "%0", "stderr": "", "exit": 0})
        );
        let opened = rig.ipc_as("tmux.compat", split, closed, &leader);
        assert_eq!(
            opened["result"],
            json!({"stdout": "%1", "stderr": "", "exit": 0})
        );
        assert_eq!(rig.requests(), ["create c"]);
        let teammate = pane_principal(&mut rig, "c");
        let teammate_surface = rig.surface_id("c");
        let listed = rig.ipc_as(
            "tmux.compat",
            json!({"team": token, "surface_id": teammate_surface,
                "argv": ["display-message", "-p", "#{pane_id}"]}),
            closed,
            &teammate,
        );
        assert_eq!(
            listed["result"],
            json!({"stdout": "%1", "stderr": "", "exit": 0})
        );
    }

    struct TeamRig {
        token: String,
        leader: paneflow_api::Principal,
        lead: u64,
    }

    fn team_with_one_teammate(rig: &mut Rig<'_>) -> TeamRig {
        rig.workspace("alpha");
        rig.focus("a");
        split_v(rig);
        rig.requests();
        let lead = rig.surface_id("a");
        let token = rig.act(|app, _, _| app.tmux_teams.issue());
        let leader = pane_principal(rig, "a");
        let opened = rig.ipc_as(
            "tmux.compat",
            json!({"team": token, "surface_id": lead, "argv": [
                "split-window", "-h", "-P", "-F", "#{pane_id}", "echo teammate-1-started; cat"
            ]}),
            paneflow_api::Gates::CLOSED,
            &leader,
        );
        assert_eq!(
            opened["result"],
            json!({"stdout": "%1", "stderr": "", "exit": 0})
        );
        assert_eq!(rig.requests(), ["create c"]);
        TeamRig {
            token,
            leader,
            lead,
        }
    }

    fn send_keys(
        rig: &mut Rig<'_>,
        team: &TeamRig,
        keys: &[&str],
        gates: paneflow_api::Gates,
    ) -> serde_json::Value {
        let mut argv = vec!["send-keys", "-t", "%1"];
        argv.extend_from_slice(keys);
        let reply = rig.ipc_as(
            "tmux.compat",
            json!({"team": team.token, "surface_id": team.lead, "argv": argv}),
            gates,
            &team.leader,
        );
        reply["result"].clone()
    }

    fn scripting_open() -> paneflow_api::Gates {
        paneflow_api::Gates {
            scripting: true,
            ..paneflow_api::Gates::CLOSED
        }
    }

    fn without_the_launch_command(queued: &str) -> String {
        const LAUNCH_START: &str = "CLAUDE_CODE_TMUX_TRUECOLOR=1 ";
        const LAUNCH_END: &str = "sh -c 'echo teammate-1-started; cat'\r";
        let Some(start) = queued.find(LAUNCH_START) else {
            return queued.to_string();
        };
        match queued[start..].find(LAUNCH_END) {
            Some(end) => format!(
                "{}{}",
                &queued[..start],
                &queued[start + end + LAUNCH_END.len()..]
            ),
            None => queued.to_string(),
        }
    }

    fn wait_for_queued(rig: &mut Rig<'_>, name: &str, expected: &str) {
        let terminal = rig.terminal(name);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let queued = rig.cx.read(|cx| {
                without_the_launch_command(&terminal.read(cx).terminal.queued_input_text())
            });
            if queued == expected {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{name} received {queued:?}, expected {expected:?}"
            );
            rig.cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[gpui::test]
    #[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
    fn pin_send_keys_types_words_then_presses_enter_in_a_teammate(cx: &mut TestAppContext) {
        let mut rig = Rig::mount(cx);
        let team = team_with_one_teammate(&mut rig);
        let ok = json!({"stdout": "", "stderr": "", "exit": 0});

        let refused = send_keys(
            &mut rig,
            &team,
            &["x", "Enter"],
            paneflow_api::Gates::CLOSED,
        );
        assert_eq!(refused["exit"], json!(1), "{refused}");
        assert!(
            refused["stderr"]
                .as_str()
                .is_some_and(|stderr| stderr.contains("surface.send_text disabled")),
            "{refused}"
        );
        let refused = send_keys(&mut rig, &team, &["C-c"], paneflow_api::Gates::CLOSED);
        assert!(
            refused["stderr"]
                .as_str()
                .is_some_and(|stderr| stderr.contains("surface.send_keystroke disabled")),
            "{refused}"
        );
        wait_for_queued(&mut rig, "c", "");

        assert_eq!(
            send_keys(&mut rig, &team, &["x", "Enter"], scripting_open()),
            ok
        );
        wait_for_queued(&mut rig, "c", "x\r");
        for keys in [
            &["-l", "typed-by-send-keys"][..],
            &["Enter"],
            &["C-m"],
            &["echo", "Space", "hi", "C-c"],
            &["-l", "Enter"],
        ] {
            assert_eq!(
                send_keys(&mut rig, &team, keys, scripting_open()),
                ok,
                "{keys:?}"
            );
        }
        wait_for_queued(&mut rig, "c", "x\rtyped-by-send-keys\r\recho hi\u{3}Enter");
    }

    #[gpui::test]
    #[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
    fn pin_send_keys_to_an_agent_teammate_submits_each_prompt_before_the_next(
        cx: &mut TestAppContext,
    ) {
        let mut rig = Rig::mount(cx);
        let team = team_with_one_teammate(&mut rig);
        let teammate = rig.surface_id("c");
        rig.act(|app, _, _| {
            let mut agent = crate::ai_types::AgentSession::new(
                crate::agent_launcher::TerminalAgent::ClaudeCode,
                crate::ai_types::AgentState::WaitingForInput,
            );
            agent.surface_id = Some(teammate);
            app.workspaces[0].agent_sessions.insert(1, agent);
        });

        let sent = send_keys(
            &mut rig,
            &team,
            &["first prompt", "Enter", "second prompt", "Enter", "Escape"],
            scripting_open(),
        );
        assert_eq!(sent, json!({"stdout": "", "stderr": "", "exit": 0}));
        wait_for_queued(&mut rig, "c", "first prompt\rsecond prompt\r\u{1b}");
    }
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_an_ipc_worktree_split_without_a_cwd_uses_the_workspace_repository_and_reports_its_tab(
    cx: &mut TestAppContext,
) {
    let root = tempfile::tempdir().expect("a repository root");
    let repo = root.path().join("repo");
    paneflow_git::fixture::committed_repo(&repo, &[("README.md", "init\n")]);
    let mut rig = Rig::mount(cx);
    let ws = rig.workspace("alpha");
    rig.act(|app, _, _| app.workspaces[ws].cwd = repo.display().to_string());
    let anchor = rig.surface_id("a");

    let reply = rig.ipc(
        "surface.split",
        json!({"surface_id": anchor, "direction": "vertical",
               "worktree": {"branch": "feat/pin", "copy_env": false}}),
    );

    let result = &reply["result"];
    assert_eq!(result["split"], json!(false), "{reply}");
    assert_eq!(result["new_tab"], json!(true), "{reply}");
    let (tab_id, worktree) = rig.act(|app, _, _| {
        let tab = &app.workspaces[ws].tabs()[1];
        (tab.id, tab.worktree.clone())
    });
    assert_eq!(result["tab_id"], json!(tab_id), "{reply}");
    let worktree = worktree.expect("the new tab is bound to the worktree");
    assert!(
        worktree.join("README.md").is_file(),
        "{}",
        worktree.display()
    );
    assert_eq!(
        paneflow_git::fixture::run(&worktree, &["branch", "--show-current"]).trim(),
        "feat/pin"
    );
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_split_is_refused_while_zoomed_and_at_the_pane_limit(cx: &mut TestAppContext) {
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
            .contains(&format!("Maximum pane count reached ({MAX_PANES})"))
    );
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_a_new_surface_joins_its_pane_and_becomes_active(cx: &mut TestAppContext) {
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.requests();
    rig.emit("a", PaneEvent::NewTab);
    assert_eq!(rig.shape(0, 0), "a+b*");
    assert_eq!(rig.requests(), ["create b"]);
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_closing_the_dock_is_recorded_so_a_crash_does_not_reopen_it(cx: &mut TestAppContext) {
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
    rig.cx.run_until_parked();
    let open_recorded = || {
        crate::window_state::recorded_layout()
            .and_then(|layout| layout.docks.first().map(|dock| dock.dock.open))
    };
    assert_eq!(open_recorded(), Some(true), "opening the dock is recorded");
    rig.act(|app, _, cx| app.toggle_diff_dock(cx));
    rig.cx.run_until_parked();
    assert_eq!(
        open_recorded(),
        Some(false),
        "closing the dock is recorded before any later save"
    );
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_a_new_tab_appends_and_is_shown(cx: &mut TestAppContext) {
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_jumping_to_an_unseen_agent_in_a_hidden_tab_shows_its_tab_and_marks_it_seen(
    cx: &mut TestAppContext,
) {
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
    rig.cx.run_until_parked();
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_muting_a_tab_silences_its_surfaces_only_and_checks_its_menu_row(cx: &mut TestAppContext) {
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
    let mute_row_checked = |rig: &mut Rig<'_>| {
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_a_new_workspace_from_a_folder_is_an_empty_shell_and_is_shown(cx: &mut TestAppContext) {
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_a_new_workspace_by_ipc_spawns_one_pane_and_stays_unselected(cx: &mut TestAppContext) {
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.requests();
    let reply = rig.ipc("workspace.create", json!({"name": "gamma"}));
    assert_eq!(reply["result"]["title"], json!("gamma"), "{reply}");
    assert_eq!(rig.workspaces(), ["*alpha", "gamma"]);
    assert_eq!(rig.tabs(1), ["*=b"]);
    assert_eq!(rig.requests(), ["create b"]);
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_close_by_key_holds_the_session_and_focuses_the_previous_sibling(cx: &mut TestAppContext) {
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_closing_the_last_pane_by_key_closes_its_tab_and_undo_reopens_it(cx: &mut TestAppContext) {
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_closing_the_last_pane_of_a_workspace_removes_it_and_shows_the_next_one(
    cx: &mut TestAppContext,
) {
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_a_program_that_ends_after_the_quick_failure_window_closes_its_pane_for_good(
    cx: &mut TestAppContext,
) {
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_a_program_that_fails_within_the_quick_failure_window_keeps_its_pane(
    cx: &mut TestAppContext,
) {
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_a_program_that_ends_in_the_last_pane_of_a_workspace_removes_the_workspace(
    cx: &mut TestAppContext,
) {
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.workspace("beta");
    rig.requests();
    finish_program(&mut rig, "b", 5_000, 0);
    assert_eq!(rig.workspaces(), ["*alpha"]);
    assert_eq!(rig.requests(), ["stop b"]);
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_closing_a_zoomed_pane_by_key_leaves_zoom_and_focuses_the_first_pane(
    cx: &mut TestAppContext,
) {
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
    assert_eq!(rig.focused().as_deref(), Some("a"));
    assert_eq!(rig.requests(), ["hold c"]);
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_the_header_maximize_button_zooms_its_own_pane_and_restores_the_layout(
    cx: &mut TestAppContext,
) {
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    let zoomed = |rig: &mut Rig<'_>| rig.act(|app, _, _| app.workspaces[0].is_zoomed());
    rig.emit("a", PaneEvent::ToggleZoom);
    assert!(
        zoomed(&mut rig),
        "the maximize button zooms the pane it sits on"
    );
    let a = rig.pane("a");
    assert!(
        rig.act(|_, _, cx| a.read(cx).zoomed),
        "the pane that was not focused is the one zoomed"
    );
    rig.emit("a", PaneEvent::ToggleZoom);
    assert!(!zoomed(&mut rig), "a second press restores the layout");
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_closing_a_pane_from_its_header_stops_the_session_and_records_nothing(
    cx: &mut TestAppContext,
) {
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_removing_the_last_pane_of_a_tab_closes_the_tab(cx: &mut TestAppContext) {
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_closing_a_surface_stops_it_and_keeps_its_neighbour(cx: &mut TestAppContext) {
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_closing_a_tab_holds_one_surface_per_pane_and_shows_the_neighbour(cx: &mut TestAppContext) {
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
    assert_eq!(requests, ["hold b", "hold d", "stop c"]);
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_closing_a_workspace_stops_its_sessions_and_shows_the_next_one(cx: &mut TestAppContext) {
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_closing_a_workspace_by_ipc_stops_its_sessions_and_refuses_the_last_one(
    cx: &mut TestAppContext,
) {
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.workspace("beta");
    rig.requests();
    let reply = rig.ipc("workspace.close", json!({"index": 0}));
    assert_eq!(reply["result"]["closed"], json!(0), "{reply}");
    assert_eq!(rig.workspaces(), ["*beta"]);
    assert_eq!(rig.requests(), ["stop a"]);
    let refused = rig.ipc("workspace.close", json!({"index": 0}));
    assert!(refused.get("error").is_some(), "{refused}");
    assert_eq!(rig.workspaces(), ["*beta"]);
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_undo_within_the_hold_reattaches_next_to_the_first_pane(cx: &mut TestAppContext) {
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    split_v(&mut rig);
    rig.focus("c");
    rig.act(|app, window, cx| app.handle_close_pane(&ClosePane, window, cx));
    assert_eq!(rig.shape(0, 0), "V(0.625 a, 0.375 b)");
    rig.requests();
    rig.act(|app, window, cx| app.handle_undo_close_pane(&UndoClosePane, window, cx));
    assert_eq!(rig.shape(0, 0), "V(0.625 H(0.500 a, 0.500 c), 0.375 b)");
    assert_eq!(rig.focused().as_deref(), Some("c"));
    assert_eq!(rig.requests(), ["reattach c"]);
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_undo_after_the_hold_brings_nothing_back_and_says_so(cx: &mut TestAppContext) {
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    rig.requests();
    split_v(&mut rig);
    rig.act(|app, window, cx| app.handle_close_pane(&ClosePane, window, cx));
    rig.expire_holds();
    assert_eq!(rig.requests(), ["create b", "hold b", "stop b"]);
    rig.act(|app, window, cx| app.handle_undo_close_pane(&UndoClosePane, window, cx));
    assert_eq!(rig.shape(0, 0), "a");
    assert!(rig.requests().is_empty());
    assert_eq!(rig.toasts(), ["No closed pane to restore"]);
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_a_thirty_third_closed_pane_evicts_the_oldest_record_and_stops_its_session(
    cx: &mut TestAppContext,
) {
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    let mut closed = Vec::new();
    for _ in 0..33 {
        rig.focus("a");
        split_v(&mut rig);
        let name = rig.focused().expect("the new pane is focused");
        rig.act(|app, window, cx| app.handle_close_pane(&ClosePane, window, cx));
        closed.push(name);
    }
    let requests = rig.requests();
    let last = &closed[32];
    let oldest = &closed[0];
    assert_eq!(
        requests[requests.len() - 2..],
        [format!("stop {oldest}"), format!("hold {last}")]
    );
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_defect_undo_of_a_pane_with_several_surfaces_restores_only_the_active_one(
    cx: &mut TestAppContext,
) {
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    rig.emit("b", PaneEvent::NewTab);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b+c*)");
    rig.focus("c");
    rig.requests();
    rig.act(|app, window, cx| app.handle_close_pane(&ClosePane, window, cx));
    assert_eq!(rig.requests(), ["stop b", "hold c"]);
    rig.act(|app, window, cx| app.handle_undo_close_pane(&UndoClosePane, window, cx));
    assert_eq!(rig.shape(0, 0), "H(0.500 a, 0.500 c)");
    assert_eq!(rig.requests(), ["reattach c"]);
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_an_ipc_split_anchored_on_a_background_surface_splits_its_pane(cx: &mut TestAppContext) {
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.emit("a", PaneEvent::NewTab);
    assert_eq!(rig.shape(0, 0), "a+b*");
    rig.requests();
    let background = rig.surface_id("a");
    let reply = rig.ipc(
        "surface.split",
        json!({"surface_id": background, "direction": "vertical"}),
    );
    assert_eq!(reply["result"]["split"], json!(true), "{reply}");
    assert_eq!(rig.shape(0, 0), "V(0.500 a+b*, 0.500 c)");
    assert_eq!(rig.requests(), ["create c"]);
    let missing = rig.ipc(
        "surface.split",
        json!({"surface_id": 987_654_321u64, "direction": "vertical"}),
    );
    assert_eq!(
        missing["error"]["message"],
        json!("Surface not found"),
        "{missing}"
    );
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_focus_select_and_rename_move_no_session(cx: &mut TestAppContext) {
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
    let surface = rig.surface_id("a");
    let reply = rig.ipc(
        "surface.rename",
        json!({"surface_id": surface, "name": "custom"}),
    );
    assert!(reply.get("result").is_some(), "{reply}");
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_the_new_tab_action_opens_a_shell_without_the_launcher(cx: &mut TestAppContext) {
    let mut rig = Rig::mount(cx);
    let ws = rig.workspace("alpha");
    rig.focus("a");
    rig.requests();
    rig.act(|app, window, cx| app.handle_new_tab(&NewTab, window, cx));
    rig.cx.run_until_parked();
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
    rig.cx.run_until_parked();
    assert_eq!(rig.focused().as_deref(), Some("b"));
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_the_pane_header_split_opens_a_shell_without_the_launcher(cx: &mut TestAppContext) {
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_reduce_motion_from_settings_and_from_a_config_reload_reaches_every_view(
    cx: &mut TestAppContext,
) {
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
        rig.cx.run_until_parked();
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_a_config_reload_to_system_mode_takes_the_variant_of_the_system_appearance(
    cx: &mut TestAppContext,
) {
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

fn set_program_title(rig: &mut Rig<'_>, name: &str, title: &str) {
    let terminal = rig.terminal(name);
    let title = title.to_string();
    rig.act(|_, _, cx| {
        terminal.update(cx, |view, cx| {
            view.terminal.program_title = Some(title);
            cx.notify();
        });
    });
}

fn listed_tab_titles(rig: &mut Rig<'_>, names: &[&str]) -> Vec<String> {
    let reply = rig.ipc("surface.list", json!({}));
    let surfaces = reply["result"]["surfaces"]
        .as_array()
        .unwrap_or_else(|| panic!("{reply}"))
        .clone();
    names
        .iter()
        .map(|name| {
            let id = rig.surface_id(name);
            surfaces
                .iter()
                .find(|surface| surface["surface_id"] == id)
                .and_then(|surface| surface["tab_title"].as_str())
                .unwrap_or_else(|| panic!("{name} is listed with its tab: {reply}"))
                .to_string()
        })
        .collect()
}

fn row_text(rig: &mut Rig<'_>) -> (String, String) {
    rig.act(|app, _, cx| {
        let text = app.tab_text(app.workspaces[0].active_tab(), cx);
        (text.shown, text.raw)
    })
}

fn window_title(rig: &mut Rig<'_>) -> Option<String> {
    rig.act(|app, window, cx| app.sync_window_title(window, cx));
    rig.cx.window_title()
}

fn focus_pane(rig: &mut Rig<'_>, name: &str) {
    rig.focus(name);
    rig.act(|app, window, cx| {
        app.note_layout_focus(window, cx);
    });
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_the_tab_text_follows_the_focused_pane_until_a_name_is_given(cx: &mut TestAppContext) {
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    focus_pane(&mut rig, "a");
    split_v(&mut rig);
    set_program_title(&mut rig, "a", "Exploration du résumé");
    set_program_title(&mut rig, "b", "Administrator: pwsh.exe - dev");

    focus_pane(&mut rig, "a");
    assert_eq!(
        listed_tab_titles(&mut rig, &["a", "b"]),
        ["Exploration du résumé", "Exploration du résumé"]
    );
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
        listed_tab_titles(&mut rig, &["a", "b"]),
        ["dev Administrator", "dev Administrator"]
    );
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
    assert_eq!(
        listed_tab_titles(&mut rig, &["a", "b"]),
        ["review", "review"]
    );
    assert_eq!(window_title(&mut rig).as_deref(), Some("review - Paneflow"));
    assert_eq!(
        rig.state().workspaces[0].tabs[0].name.as_deref(),
        Some("review")
    );

    rig.act(|app, _, cx| app.reset_tab_name(0, 0, cx));
    assert_eq!(
        listed_tab_titles(&mut rig, &["a", "b"]),
        ["Exploration du résumé", "Exploration du résumé"]
    );
    assert_eq!(rig.state().workspaces[0].tabs[0].name, None);

    let a = rig.surface_id("a");
    for (pane_name, row) in [
        (r"C:\Program Files\PowerShell\7\pwsh.exe", "PowerShell"),
        ("Administrator: cmd.exe - build", "build Administrator"),
        ("notes - draft", "notes - draft"),
    ] {
        let reply = rig.ipc(
            "surface.rename",
            json!({"surface_id": a, "name": pane_name}),
        );
        assert!(reply.get("result").is_some(), "{reply}");
        assert_eq!(
            row_text(&mut rig),
            (row.to_string(), pane_name.to_string()),
            "{pane_name}"
        );
        assert_eq!(listed_tab_titles(&mut rig, &["a"]), [row]);
    }
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_the_tab_text_falls_back_to_the_first_pane_and_an_empty_tab_reads_new_tab(
    cx: &mut TestAppContext,
) {
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    focus_pane(&mut rig, "a");
    split_v(&mut rig);
    set_program_title(&mut rig, "a", "first pane");
    set_program_title(&mut rig, "b", "second pane");
    focus_pane(&mut rig, "b");
    assert_eq!(listed_tab_titles(&mut rig, &["a"]), ["second pane"]);
    let unfocused =
        rig.act(|app, _, cx| crate::tab_text::of(app.workspaces[0].active_tab(), None, cx).shown);
    assert_eq!(
        unfocused, "first pane",
        "a tab with no focused pane shows its first pane"
    );

    rig.act(|app, window, cx| app.handle_close_pane(&ClosePane, window, cx));
    assert_eq!(listed_tab_titles(&mut rig, &["a"]), ["first pane"]);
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_no_prompt_hook_stop_or_osc_title_names_a_tab(cx: &mut TestAppContext) {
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
        listed_tab_titles(&mut rig, &["a"]),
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

fn exit_zero() -> std::process::Command {
    let (shell, flag) = if cfg!(windows) {
        ("cmd.exe", "/C")
    } else {
        ("/bin/sh", "-c")
    };
    let mut command = std::process::Command::new(shell);
    command.args([flag, "exit 0"]);
    command
}

fn run_exit_zero() {
    let output = paneflow_process::run_with_timeout(exit_zero(), IPC_WAIT, 1024)
        .expect("the trivial command runs");
    assert!(output.status.success());
}

fn run_git_version() {
    let output =
        paneflow_git::fixture::output(paneflow_git::fixture::private_temp_root(), &["--version"]);
    assert!(output.status.success());
}

fn programs_spawned_around_a_stop(
    cx: &mut TestAppContext,
    off_thread: impl FnOnce() + Send + 'static,
) -> Vec<String> {
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    let surface = rig.surface_id("a");
    let workspace_id = rig.act(|app, _, _| app.workspaces[0].id);
    rig.programs_spawned_during(|rig| {
        rig.act(|app, _, cx| {
            app.apply_projected_agent_metadata(
                "ai.stop",
                &json!({"tool": "claude"}),
                workspace_id,
                surface,
                cx,
            );
        });
        smol::block_on(smol::unblock(off_thread));
    })
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_a_summarizer_spawned_off_thread_by_a_stop_is_caught(cx: &mut TestAppContext) {
    let spawned = programs_spawned_around_a_stop(cx, run_exit_zero);
    let shell = if cfg!(windows) { "cmd" } else { "sh" };
    assert_eq!(
        other_than_git(spawned),
        [shell],
        "a summarizer the stop hands to the blocking pool is caught"
    );
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_a_git_probe_left_running_off_thread_is_not_counted_against_a_stop(cx: &mut TestAppContext) {
    let spawned = programs_spawned_around_a_stop(cx, run_git_version);
    assert!(
        spawned.iter().any(|stem| stem == "git"),
        "the off-thread git probe is logged: {spawned:?}"
    );
    assert_eq!(
        other_than_git(spawned),
        Vec::<String>::new(),
        "a git probe on the blocking pool is not a summarizer"
    );
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_a_custom_button_opens_an_unnamed_tab(cx: &mut TestAppContext) {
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
