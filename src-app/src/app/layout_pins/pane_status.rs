use gpui::TestBackgroundExecutorExt as _;
use gpui::{AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext, px};
use paneflow_config::schema::TerminalSurfaceProfile;
use serde_json::{Value, json};

use super::{Rig, forget_the_previous_pin};
use crate::app::bootstrap::Startup;
use crate::app::fake_host::FakeHost;
use crate::app::workspace_ops::SurfaceLaunch;
use crate::terminal::TerminalView;
use crate::terminal::view::DisplayOnlyTerminals;
use crate::workspace::{Workspace, next_workspace_id_in};
use crate::{PaneFlowApp, SplitVertically};

fn record(id: &str, state: &str, updated_at_ms: u64) -> Value {
    json!({"id": id, "state": state, "updated_at_ms": updated_at_ms})
}

fn report(rig: &mut Rig, name: &str, records: Vec<Value>) {
    let session = rig.session_of(name).to_string();
    rig.act(move |app, _, cx| {
        app.apply_host_agent_event(
            &json!({
                "session": session,
                "live": true,
                "facts": {"program_records": records},
            }),
            cx,
        );
    });
}

fn frame(rig: &mut Rig) {
    rig.act(|app, window, cx| {
        app.mark_viewed_records_seen(window.is_window_active(), cx);
    });
}

fn activate(rig: &mut Rig) {
    rig.cx.update(|window, _| window.activate_window());
    rig.cx.run_until_parked_with_frame();
}

fn listed(rig: &mut Rig, name: &str) -> (String, Option<String>) {
    let terminal = rig.terminal(name);
    let pane = rig.pane(name);
    rig.act(|app, _, cx| {
        let state = crate::pane_state::of_terminal(&terminal.read(cx).terminal, cx);
        let tab_state = app
            .workspaces
            .iter()
            .flat_map(|workspace| workspace.tabs())
            .find(|tab| tab.collect_panes().contains(&pane))
            .map(|tab| crate::pane_state::of_tab(tab, cx).wire().to_string());
        (state.wire().to_string(), tab_state)
    })
}

fn state(rig: &mut Rig, name: &str) -> String {
    listed(rig, name).0
}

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

fn split_v(rig: &mut Rig) {
    rig.act(|app, window, cx| app.handle_split_v(&SplitVertically, window, cx));
}

#[gpui::test]
fn pin_a_pane_reports_its_most_urgent_record_and_progress_counts_as_working(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_pane_reports_its_most_urgent_record_and_progress_counts_as_working,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.cx.deactivate_window();

    assert_eq!(state(&mut rig, "a"), "idle", "no record and no progress");

    report(
        &mut rig,
        "a",
        vec![record("x", "done", 1), record("y", "working", 2)],
    );
    assert_eq!(state(&mut rig, "a"), "working");

    report(
        &mut rig,
        "a",
        vec![record("x", "working", 3), record("y", "blocked", 4)],
    );
    assert_eq!(state(&mut rig, "a"), "blocked");

    report(&mut rig, "a", vec![record("x", "error", 5)]);
    activate(&mut rig);
    frame(&mut rig);
    rig.cx.deactivate_window();
    report(
        &mut rig,
        "a",
        vec![record("x", "error", 5), record("y", "done", 6)],
    );
    assert_eq!(
        state(&mut rig, "a"),
        "done",
        "a seen error collapses to idle and leaves the unseen done"
    );

    report(&mut rig, "a", vec![]);
    let terminal = rig.terminal("a");
    rig.act(|_, _, cx| {
        terminal.update(cx, |view, _| {
            view.terminal.progress = Some(crate::terminal::types::ProgressReport {
                state: crate::terminal::types::ProgressState::Set,
                percent: Some(40),
            });
        });
    });
    assert_eq!(state(&mut rig, "a"), "working", "OSC 9;4 progress");
}

#[gpui::test]
fn pin_a_tab_takes_the_most_urgent_state_of_its_panes(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_tab_takes_the_most_urgent_state_of_its_panes) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.cx.deactivate_window();
    rig.focus("a");
    split_v(&mut rig);
    rig.focus("b");
    split_v(&mut rig);

    report(&mut rig, "b", vec![record("", "done", 1)]);
    report(&mut rig, "c", vec![record("", "error", 2)]);
    assert_eq!(state(&mut rig, "a"), "idle");
    assert_eq!(state(&mut rig, "b"), "done");
    assert_eq!(listed(&mut rig, "a").1.as_deref(), Some("error"));

    report(&mut rig, "c", vec![record("", "working", 3)]);
    assert_eq!(
        listed(&mut rig, "b").1.as_deref(),
        Some("working"),
        "a done pane and a working pane make a working tab"
    );
}

#[gpui::test]
fn pin_a_done_record_turns_seen_only_in_the_selected_tab_of_the_active_window(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_done_record_turns_seen_only_in_the_selected_tab_of_the_active_window,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    open_second_tab(&mut rig);
    activate(&mut rig);

    report(&mut rig, "a", vec![record("", "done", 10)]);
    frame(&mut rig);
    frame(&mut rig);
    assert_eq!(
        state(&mut rig, "a"),
        "done",
        "a pane of a tab that is not selected stays unseen"
    );

    report(&mut rig, "b", vec![record("", "done", 11)]);
    rig.cx.deactivate_window();
    frame(&mut rig);
    frame(&mut rig);
    assert_eq!(
        state(&mut rig, "b"),
        "done",
        "the selected tab of an inactive window stays unseen"
    );

    activate(&mut rig);
    frame(&mut rig);
    assert_eq!(
        state(&mut rig, "b"),
        "idle",
        "the selected tab of the active window turns seen on the next frame"
    );

    report(&mut rig, "b", vec![record("", "done", 12)]);
    rig.cx.deactivate_window();
    assert_eq!(
        state(&mut rig, "b"),
        "done",
        "a new updated_at_ms is a new result"
    );
}

#[gpui::test]
fn pin_a_seen_record_stays_seen_across_a_restart_and_a_retired_one_is_not_saved(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_seen_record_stays_seen_across_a_restart_and_a_retired_one_is_not_saved,
    ) {
        return;
    }
    let (state_before, names, seen) = {
        let mut rig = Rig::mount(cx);
        rig.workspace("alpha");
        activate(&mut rig);
        report(
            &mut rig,
            "a",
            vec![record("old", "done", 20), record("kept", "done", 21)],
        );
        frame(&mut rig);
        assert_eq!(state(&mut rig, "a"), "idle");

        report(&mut rig, "a", vec![record("kept", "done", 21)]);
        let saved: Value = rig.act(|app, _, cx| {
            serde_json::from_slice(&app.seen_records_file(cx)).expect("the seen file is JSON")
        });
        let saved_ids: Vec<&str> = saved["receipts"]
            .as_array()
            .expect("receipts")
            .iter()
            .filter(|receipt| receipt["session_id"] == rig.session_of("a").to_string())
            .filter_map(|receipt| receipt["record_id"].as_str())
            .collect();
        assert_eq!(
            saved_ids,
            ["kept"],
            "a receipt whose record the host no longer reports is not written"
        );
        let seen = rig.act(|app, _, cx| app.seen_records_file(cx));
        (rig.state(), rig.names(), seen)
    };

    let mut rig = Rig::mount_restored_with_seen(cx, &state_before, names, &seen);
    rig.cx.deactivate_window();
    report(&mut rig, "a", vec![record("kept", "done", 21)]);
    assert_eq!(
        state(&mut rig, "a"),
        "idle",
        "the restarted desktop reads its receipts back and the replayed record stays seen"
    );
}

#[gpui::test]
fn pin_a_legacy_unread_tab_loads_without_forcing_its_panes_unseen(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_legacy_unread_tab_loads_without_forcing_its_panes_unseen) {
        return;
    }
    let (state_before, names) = {
        let mut rig = Rig::mount(cx);
        rig.workspace("alpha");
        (rig.state(), rig.names())
    };
    let mut legacy = serde_json::to_value(&state_before).expect("a session value");
    legacy["workspaces"][0]["tabs"][0]["unread"] = Value::Bool(true);
    let restored: paneflow_config::schema::SessionState =
        serde_json::from_value(legacy).expect("a tab carrying unread still loads");

    let mut rig = Rig::mount_restored(cx, &restored, names);
    rig.cx.deactivate_window();
    assert_eq!(state(&mut rig, "a"), "idle");
    let written = serde_json::to_value(rig.state()).expect("a session value");
    assert!(
        written["workspaces"][0]["tabs"][0].get("unread").is_none(),
        "this version writes no unread: {written}"
    );
}

#[gpui::test]
fn pin_the_agents_section_ranks_an_unseen_done_pane_done_and_a_seen_one_idle(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_the_agents_section_ranks_an_unseen_done_pane_done_and_a_seen_one_idle,
    ) {
        return;
    }
    use crate::app::sidebar::agents::{AgentRank, agent_candidates};

    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    open_second_tab(&mut rig);
    rig.cx.deactivate_window();
    let surface = rig.surface_id("a");
    let session = rig.session_of("a").to_string();
    rig.act(move |app, _, cx| {
        app.apply_host_agent_event(
            &json!({
                "session": session,
                "live": true,
                "agent": {"tool": "claude", "state": "finished", "source": "hook", "updated_at_ms": 30},
                "foreground_runtime_id": "com.anthropic.claude-code",
                "program_status_capable": true,
                "facts": {"program_records": [record("", "done", 30)]},
            }),
            cx,
        );
    });
    let rank = |rig: &mut Rig| {
        rig.act(|app, _, cx| {
            agent_candidates(&app.workspaces, None, cx)
                .into_iter()
                .find(|candidate| candidate.surface_id == surface)
                .map(|candidate| candidate.rank)
        })
    };
    assert_eq!(rank(&mut rig), Some(AgentRank::Done));

    rig.act(|app, window, cx| app.select_workspace_tab(0, 0, window, cx));
    activate(&mut rig);
    frame(&mut rig);
    assert_eq!(state(&mut rig, "a"), "idle");
    assert_eq!(rank(&mut rig), Some(AgentRank::Idle));
}

#[gpui::test]
fn pin_a_finished_turn_notifies_unless_its_pane_is_under_the_user_eye(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_a_finished_turn_notifies_unless_its_pane_is_under_the_user_eye,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    let window_id = rig
        .cx
        .update(|window, _| window.window_handle().window_id());
    let finished = |rig: &mut Rig, name: &str, at: u64| {
        let session = rig.session_of(name).to_string();
        rig.act(move |app, _, cx| {
            app.apply_host_agent_event(
                &json!({
                    "session": session,
                    "live": true,
                    "facts": {"program_records": [record("", "done", at)]},
                }),
                cx,
            );
        });
        crate::agents::notifications::take_offered_toasts()
    };

    crate::agents::notifications::forget_active_windows();
    crate::agents::notifications::take_offered_toasts();
    let offered = finished(&mut rig, "a", 40);
    assert_eq!(
        offered.len(),
        1,
        "no Paneflow window is active, so the notification fires: {offered:?}"
    );
    assert_eq!(offered[0].title, "A program - Done");

    open_second_tab(&mut rig);
    rig.act(|app, window, cx| app.select_workspace_tab(0, 0, window, cx));
    crate::agents::notifications::set_window_active(window_id, true);
    let offered = finished(&mut rig, "a", 41);
    crate::agents::notifications::forget_active_windows();
    assert!(
        offered.is_empty(),
        "a pane under the user's eye never fires a Finished notification: {offered:?}"
    );
}

#[gpui::test]
fn pin_a_crashed_agent_is_notified_with_the_code_windows_gave_it(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_crashed_agent_is_notified_with_the_code_windows_gave_it) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.cx.deactivate_window();
    let session = rig.session_of("a").to_string();
    crate::agents::notifications::forget_active_windows();
    for told in [-1_073_741_819_i64, 0xC000_0005] {
        crate::agents::notifications::take_offered_toasts();
        rig.act(|app, _, cx| {
            let crashed = json!({
                "type": "event",
                "session": session,
                "kind": "ai.exit",
                "tool": "claude",
                "exit_code": told,
                "agent": {"tool": "claude", "state": "errored"},
            });
            app.apply_host_agent_event(&crashed, cx);
        });
        let offered = crate::agents::notifications::take_offered_toasts();
        assert_eq!(offered.len(), 1, "{told}: {offered:?}");
        assert!(
            offered[0].body.ends_with("exited with code 0xC0000005"),
            "{told}: {offered:?}"
        );
    }
}

#[gpui::test]
fn pin_an_agent_that_failed_and_exited_during_a_link_cut_notifies_once(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_an_agent_that_failed_and_exited_during_a_link_cut_notifies_once,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.cx.deactivate_window();
    let session = rig.session_of("a").to_string();
    let worker_home = tempfile::tempdir().expect("a worker home");
    let mut worker = paneflow_serve::state::WorkerState::new(worker_home.path());
    let running = json!({
        "session": session,
        "generation": 1,
        "live": true,
        "lifecycle": paneflow_host::manifest::SessionLifecycle::Running,
        "observed_runtime": {
            "id": "com.anthropic.claude-code",
            "pid": 40,
            "pid_started_at": 7,
            "process_group": 40,
            "process_name": "claude",
        },
    });
    let exit = json!({
        "type": "event",
        "session": session,
        "generation": 1,
        "revision": 1,
        "kind": "ai.exit",
        "tool": "claude",
        "pid": 40,
        "exit_code": 1,
        "hook_payload": {},
    });
    let mut failed = running.clone();
    failed["declared_status"] =
        json!({"state": "error", "app": "claude", "message": "", "errors": 1});
    failed["last_hook"] = json!({"tool": "claude", "event": exit, "activity_event": exit});

    worker.apply_core_snapshot(&[running]);
    crate::agents::notifications::forget_active_windows();
    crate::agents::notifications::take_offered_toasts();
    let frames: Vec<Value> = worker
        .apply_core_snapshot(&[failed])
        .iter()
        .map(|projection| json!(projection.to_frame()))
        .collect();
    rig.act(|app, _, cx| {
        for frame in &frames {
            app.apply_host_agent_event(frame, cx);
        }
    });

    let offered = crate::agents::notifications::take_offered_toasts();
    assert_eq!(offered.len(), 1, "{offered:?} from {frames:#?}");
    assert!(frames.iter().any(|frame| frame["kind"] == "ai.exit"));
}

fn heard(rig: &mut Rig, name: &str, wire: &str, at: u64) -> Vec<paneflow_sound::Cue> {
    crate::app::status_alerts::take_played_cues();
    report(rig, name, vec![record("", wire, at)]);
    crate::app::status_alerts::take_played_cues()
}

#[gpui::test]
fn pin_a_status_sounds_in_a_background_tab_and_stays_silent_when_viewed_muted_or_off(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_status_sounds_in_a_background_tab_and_stays_silent_when_viewed_muted_or_off,
    ) {
        return;
    }
    use paneflow_sound::Cue;

    let mut rig = Rig::mount_rendered(cx);
    rig.workspace("alpha");
    open_second_tab(&mut rig);
    let window_id = rig
        .cx
        .update(|window, _| window.window_handle().window_id());
    crate::agents::notifications::set_window_active(window_id, true);
    crate::agents::notifications::take_offered_toasts();

    assert_eq!(heard(&mut rig, "a", "working", 1), [Cue::Loading]);
    assert_eq!(heard(&mut rig, "a", "blocked", 2), [Cue::Attention]);
    assert_eq!(heard(&mut rig, "a", "error", 3), [Cue::Error]);
    assert_eq!(heard(&mut rig, "a", "done", 4), [Cue::Finished { step: 0 }]);
    assert_eq!(heard(&mut rig, "a", "done", 5), [Cue::Finished { step: 1 }]);
    assert_eq!(heard(&mut rig, "a", "done", 5), []);
    assert!(
        crate::agents::notifications::take_offered_toasts().is_empty(),
        "an active window sends no status notification"
    );

    rig.act(|app, _, cx| app.toggle_tab_muted(0, 0, cx));
    assert_eq!(heard(&mut rig, "a", "error", 6), []);
    let surface = rig.surface_id("a");
    rig.act(|app, _, cx| app.ring_terminal_bell(surface, cx));
    assert_eq!(
        crate::app::status_alerts::take_played_cues(),
        [],
        "a muted tab rings no bell"
    );
    rig.act(|app, _, cx| app.toggle_tab_muted(0, 0, cx));
    assert_eq!(
        heard(&mut rig, "a", "error", 7),
        [],
        "a status kept quiet never plays late"
    );

    rig.act(|app, _, _| app.cached_config.notifications.status_error = Some(false));
    assert_eq!(heard(&mut rig, "a", "done", 8), [Cue::Finished { step: 2 }]);
    assert_eq!(heard(&mut rig, "a", "error", 9), []);

    rig.act(|app, window, cx| app.select_workspace_tab(0, 0, window, cx));
    assert_eq!(heard(&mut rig, "a", "blocked", 10), []);
    rig.act(|app, _, cx| app.ring_terminal_bell(surface, cx));
    assert_eq!(
        crate::app::status_alerts::take_played_cues(),
        [Cue::TerminalBell],
        "the bell rings even in the viewed tab"
    );
    crate::agents::notifications::forget_active_windows();
}

#[gpui::test]
fn pin_a_status_notification_is_replaced_withdrawn_and_opens_its_tab(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_status_notification_is_replaced_withdrawn_and_opens_its_tab)
    {
        return;
    }
    use crate::agents::notifications::toasts_on_screen;

    let mut rig = Rig::mount_rendered(cx);
    rig.workspace("alpha");
    open_second_tab(&mut rig);
    crate::agents::notifications::forget_active_windows();
    let titles = || {
        toasts_on_screen()
            .into_iter()
            .map(|toast| toast.title)
            .collect::<Vec<_>>()
    };

    report(&mut rig, "a", vec![record("", "blocked", 1)]);
    assert_eq!(titles(), ["A program - Waiting for you"]);
    assert_eq!(rig.act(|app, _, cx| app.tabs_that_need_you(cx)), 1);
    report(&mut rig, "a", vec![record("", "error", 2)]);
    assert_eq!(titles(), ["A program - Failed"]);
    report(&mut rig, "a", vec![record("", "working", 3)]);
    assert!(titles().is_empty(), "the program no longer waits");
    assert_eq!(rig.act(|app, _, cx| app.tabs_that_need_you(cx)), 0);

    report(&mut rig, "a", vec![record("", "done", 4)]);
    assert_eq!(titles(), ["A program - Done"]);
    let surface = rig.surface_id("a");
    rig.act(|app, window, cx| app.open_surface_from_a_toast(surface, window, cx));
    assert_eq!(rig.act(|app, _, _| app.workspaces[0].active_tab_idx()), 0);

    rig.act(|app, window, cx| app.select_workspace_tab(0, 1, window, cx));
    report(&mut rig, "a", vec![record("", "blocked", 5)]);
    assert_eq!(titles(), ["A program - Waiting for you"]);
    rig.act(|app, window, cx| app.select_workspace_tab(0, 0, window, cx));
    let window_id = rig
        .cx
        .update(|window, _| window.window_handle().window_id());
    crate::agents::notifications::set_window_active(window_id, true);
    rig.act(|app, _, cx| app.withdraw_viewed_toasts(cx));
    assert!(
        titles().is_empty(),
        "a viewed tab takes its notification away"
    );
    crate::agents::notifications::forget_active_windows();
}

#[gpui::test]
fn pin_the_notifications_page_previews_a_sound_and_saves_the_choice(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_notifications_page_previews_a_sound_and_saves_the_choice)
    {
        return;
    }
    use crate::app::status_alerts::take_played_cues;
    use paneflow_config::schema::NotificationSound;
    use paneflow_sound::Cue;

    let mut rig = Rig::mount_rendered(cx);
    rig.workspace("alpha");
    rig.act(|app, window, cx| {
        app.open_settings_at(crate::SettingsSection::Notifications, window, cx);
        app.general_dropdown = Some(crate::GeneralDropdown::StatusSound(
            crate::pane_state::PaneState::Done,
        ));
        cx.notify();
    });
    rig.cx.run_until_parked_with_frame();
    take_played_cues();
    rig.cx.simulate_keystrokes("down");
    assert_eq!(take_played_cues(), [], "None is silent");
    rig.cx.simulate_keystrokes("down");
    assert_eq!(take_played_cues(), [Cue::Attention]);
    rig.cx.simulate_keystrokes("down enter");
    assert_eq!(
        take_played_cues(),
        [Cue::Warning, Cue::Warning],
        "choosing a sound plays it again"
    );
    rig.act(|app, _, _| {
        assert!(app.general_dropdown.is_none());
        assert_eq!(
            app.cached_config.notifications.done_sound(),
            NotificationSound::Warning
        );
    });

    rig.act(|app, _, cx| {
        app.persist_notification_setting("mute_all", json!(true), cx);
        app.preview_sound(NotificationSound::Error);
    });
    assert_eq!(
        take_played_cues(),
        [],
        "muted sounds have no preview either"
    );
}

#[gpui::test]
fn pin_mark_as_unread_holds_a_seen_result_until_the_user_leaves_and_comes_back(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_mark_as_unread_holds_a_seen_result_until_the_user_leaves_and_comes_back,
    ) {
        return;
    }
    use crate::app::sidebar::context_menu::TabMenuAction;
    use crate::ui_primitives::action_menu::MenuEntry;

    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    open_second_tab(&mut rig);
    rig.act(|app, window, cx| app.select_workspace_tab(0, 0, window, cx));
    activate(&mut rig);
    report(&mut rig, "a", vec![record("", "done", 50)]);
    frame(&mut rig);
    assert_eq!(state(&mut rig, "a"), "idle");

    let mark_unread_row = |rig: &mut Rig| {
        rig.act(|app, _, cx| {
            let key = crate::app::window::TabKey::of(&app.workspaces[0], 0).expect("a tab");
            let menu = app.tab_menu(key, cx).expect("the tab menu");
            let index = menu
                .entries()
                .iter()
                .position(|entry| {
                    matches!(entry, MenuEntry::Item(item) if item.label_for_test() == "Mark as Unread")
                })
                .expect("the tab menu offers Mark as Unread");
            (menu.enabled_at_for_test(index), menu.action_at(index))
        })
    };
    let (enabled, action) = mark_unread_row(&mut rig);
    assert!(enabled);
    let action = action.expect("an enabled row has an action");
    assert!(matches!(action, TabMenuAction::MarkUnread));
    rig.act(|app, window, cx| {
        let key = crate::app::window::TabKey::of(&app.workspaces[0], 0).expect("a tab");
        app.run_tab_menu_action(key, &action, window, cx);
    });
    assert_eq!(state(&mut rig, "a"), "done");
    frame(&mut rig);
    frame(&mut rig);
    assert_eq!(
        state(&mut rig, "a"),
        "done",
        "a held result stays unseen while it is viewed"
    );

    rig.act(|app, window, cx| app.select_workspace_tab(0, 1, window, cx));
    frame(&mut rig);
    rig.act(|app, window, cx| app.select_workspace_tab(0, 0, window, cx));
    frame(&mut rig);
    assert_eq!(
        state(&mut rig, "a"),
        "idle",
        "leaving the tab releases the hold and coming back sees the result"
    );

    report(&mut rig, "a", vec![record("", "working", 51)]);
    let (enabled, _) = mark_unread_row(&mut rig);
    assert!(
        !enabled,
        "a tab with only idle and working records cannot be marked unread"
    );
}

#[gpui::test]
fn pin_the_palette_marks_the_active_tab_unread(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_palette_marks_the_active_tab_unread) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    activate(&mut rig);
    report(&mut rig, "a", vec![record("", "error", 60)]);
    frame(&mut rig);
    assert_eq!(state(&mut rig, "a"), "idle");

    rig.act(|app, window, cx| {
        app.open_command_palette(window, cx);
        app.command_palette_filter("unread", cx);
    });
    rig.act(|app, window, cx| app.command_palette_choose("Mark tab as unread", window, cx));
    assert_eq!(state(&mut rig, "a"), "error");
}

fn key_down(key: &'static str) -> gpui::KeyDownEvent {
    gpui::KeyDownEvent {
        keystroke: gpui::Keystroke::parse(key).expect("a key"),
        is_held: false,
        prefer_character_input: false,
    }
}

#[gpui::test]
fn pin_the_file_finder_pages_and_completes_the_selected_file(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_file_finder_pages_and_completes_the_selected_file) {
        return;
    }
    let folder = tempfile::tempdir().expect("tempdir");
    let mut rig = Rig::mount(cx);
    let idx = rig.workspace("alpha");
    rig.act(|app, window, cx| {
        app.workspaces[idx].cwd = folder.path().to_string_lossy().into_owned();
        app.record_dock_file_open(&folder.path().join("often.rs"));
        app.record_dock_file_open(&folder.path().join("often.rs"));
        app.record_dock_file_open(&folder.path().join("once.rs"));
        app.open_file_finder(window, cx);
        app.handle_file_finder_key_down(&key_down("pagedown"), window, cx);
        app.handle_file_finder_key_down(&key_down("tab"), window, cx);
        assert_eq!(app.file_finder_input.read(cx).value(), "once.rs");
    });
}

#[gpui::test]
fn pin_the_clone_dialog_completes_a_repository_and_follows_its_selection(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_the_clone_dialog_completes_a_repository_and_follows_its_selection,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    let typed = |app: &PaneFlowApp, cx: &gpui::App| {
        let clone = app.clone_repo.as_ref().expect("an open dialog");
        let input = clone.url_input.read(cx);
        (clone.selected, input.value(), input.completion_shown())
    };
    rig.act(|app, window, cx| {
        app.open_clone_repo(window, cx);
        let clone = app.clone_repo.as_mut().expect("an open dialog");
        clone.source = crate::app::clone_repo::CloneSource::GitHub {
            loading: false,
            repos: ["octo/first", "octo/second", "octo/third"]
                .map(|name| crate::app::clone_repo::GitHubRepo {
                    name_with_owner: name.to_owned(),
                    url: format!("https://github.com/{name}"),
                })
                .to_vec(),
        };
        app.handle_clone_repo_key_down(&key_down("pagedown"), window, cx);
        assert_eq!(typed(app, cx).0, 2);
        let input = app.clone_repo.as_ref().map(|clone| clone.url_input.clone());
        input
            .expect("an open dialog")
            .update(cx, |input, cx| input.set_value("octo/s", cx));
    });
    rig.act(|app, window, cx| {
        let (selected, _, rest) = typed(app, cx);
        assert_eq!((selected, rest.as_deref()), (0, Some("econd")));
        app.handle_clone_repo_key_down(&key_down("tab"), window, cx);
        assert_eq!(typed(app, cx).1, "octo/second");
    });
}

#[gpui::test]
fn pin_the_palette_keys_complete_a_command_and_open_a_category(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_palette_keys_complete_a_command_and_open_a_category) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    activate(&mut rig);
    rig.act(|app, window, cx| {
        app.open_command_palette(window, cx);
        app.command_palette_filter("mark tab as unr", cx);
    });
    rig.act(|app, _, cx| {
        let input = app.command_palette_input.read(cx);
        assert_eq!(input.completion_shown().as_deref(), Some("ead"));
    });
    let press = |rig: &mut Rig, key: &'static str| {
        let event = key_down(key);
        rig.act(|app, window, cx| app.handle_command_palette_key_down(&event, window, cx));
    };
    press(&mut rig, "tab");
    rig.act(|app, _, cx| {
        assert_eq!(
            app.command_palette_input.read(cx).value(),
            "Mark tab as unread"
        );
        app.command_palette_filter("", cx);
    });
    let top = rig.act(|app, _, cx| app.command_palette_entries(cx));
    assert!(top.iter().any(|(label, _)| label == "Split vertical"));
    press(&mut rig, "up");
    assert_eq!(
        rig.act(|app, _, _| app.command_palette_selected),
        top.len() - 1
    );
    press(&mut rig, "down");
    assert_eq!(rig.act(|app, _, _| app.command_palette_selected), 0);
    rig.act(|app, _, cx| app.command_palette_filter("pan:split", cx));
    rig.act(|app, _, cx| {
        let rows = app.command_palette_entries(cx);
        assert_eq!(rows[0].0, "Split vertical");
        assert_eq!(rows[1].0, "Split horizontal");
    });
    rig.act(|app, _, cx| app.command_palette_filter("", cx));
    let page = rig.act(|_, window, _| super::super::command_palette::visible_rows(window));
    press(&mut rig, "pagedown");
    assert_eq!(
        rig.act(|app, _, _| app.command_palette_selected),
        page.min(top.len() - 1)
    );
    for _ in 1..top.len().div_ceil(page) {
        press(&mut rig, "pagedown");
    }
    let last = rig.act(|app, _, _| app.command_palette_selected);
    assert_eq!(last, top.len() - 1);
    press(&mut rig, "tab");
    rig.act(|app, _, cx| {
        assert!(app.command_palette_is_open());
        assert_ne!(app.command_palette_entries(cx), top);
    });
}

struct Shown {
    app: Entity<PaneFlowApp>,
    cx: VisualTestContext,
}

impl Shown {
    fn mount(cx: &mut TestAppContext) -> Self {
        forget_the_previous_pin();
        cx.executor().allow_parking();
        cx.update(|cx| {
            cx.set_global(DisplayOnlyTerminals);
            cx.set_global(FakeHost::default());
        });
        let (app, mut cx) =
            cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
        cx.run_until_parked_with_frame();
        cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                let ws_id = next_workspace_id_in(None);
                let terminal = cx.new(|cx| TerminalView::new(ws_id, cx));
                let pane = app.create_pane(terminal, ws_id, cx);
                let idx = app.add_workspace_in(Workspace::with_id(ws_id, "alpha", pane), None, cx);
                app.select_workspace_through_model(idx, cx);
            });
        });
        cx.run_until_parked_with_frame();
        Self { app, cx }
    }

    fn open_tab(&mut self) {
        let app = self.app.clone();
        self.cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.open_tab_with_surface(
                    0,
                    TerminalSurfaceProfile::Normal,
                    SurfaceLaunch::default(),
                    window,
                    cx,
                );
            });
        });
        self.cx.run_until_parked_with_frame();
    }

    fn split(&mut self) {
        let app = self.app.clone();
        self.cx.update(|window, cx| {
            let pane = app.read(cx).workspaces[0].tabs()[0]
                .collect_panes()
                .last()
                .cloned()
                .expect("a pane");
            let handle = pane.read(cx).focus_handle(cx);
            handle.focus(window, cx);
            app.update(cx, |app, cx| {
                app.handle_split_v(&SplitVertically, window, cx)
            });
        });
        self.cx.run_until_parked_with_frame();
    }

    fn terminal(&mut self, tab: usize, pane: usize) -> Entity<TerminalView> {
        let app = self.app.clone();
        self.cx.update(|_, cx| {
            let panes = app.read(cx).workspaces[0].tabs()[tab].collect_panes();
            panes[pane]
                .read(cx)
                .active_terminal_opt()
                .cloned()
                .expect("a terminal")
        })
    }

    fn report(&mut self, terminal: &Entity<TerminalView>, facts: Value) {
        self.report_frame(terminal, json!({"facts": facts}));
    }

    fn report_frame(&mut self, terminal: &Entity<TerminalView>, mut frame: Value) {
        let app = self.app.clone();
        let terminal = terminal.clone();
        self.cx.update(|_, cx| {
            frame["session"] = Value::from(terminal.read(cx).terminal.session_id.to_string());
            frame["live"] = Value::Bool(true);
            app.update(cx, |app, cx| app.apply_host_agent_event(&frame, cx));
        });
        self.draw();
    }

    fn draw(&mut self) {
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked_with_frame();
    }

    fn set_loader(&mut self, loader: paneflow_config::schema::SidebarLoader) {
        self.app.update(&mut self.cx, |app, cx| {
            app.cached_config.sidebar_loader = Some(loader);
            cx.notify();
        });
        self.draw();
    }

    fn select(&mut self, tab: usize) {
        let app = self.app.clone();
        self.cx.update(|window, cx| {
            app.update(cx, |app, cx| app.select_workspace_tab(0, tab, window, cx));
        });
        self.draw();
    }
}

#[gpui::test]
fn pin_a_working_row_shows_the_chosen_loader_and_an_idle_row_an_empty_slot(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_working_row_shows_the_chosen_loader_and_an_idle_row_an_empty_slot,
    ) {
        return;
    }
    let mut shown = Shown::mount(cx);
    shown.open_tab();
    shown.select(1);
    let terminal = shown.terminal(0, 0);
    shown.draw();
    assert!(
        shown.cx.debug_bounds("sidebar-loader-waltz").is_none(),
        "a non-working row keeps its trailing slot empty"
    );
    shown.report(
        &terminal,
        json!({"program_records": [record("", "working", 1)]}),
    );
    let loader = shown
        .cx
        .debug_bounds("sidebar-loader-waltz")
        .expect("a working row shows the default loader");
    assert_eq!(loader.size, gpui::size(px(14.), px(14.)));
    shown.set_loader(paneflow_config::schema::SidebarLoader::Dots);
    assert!(shown.cx.debug_bounds("sidebar-loader-waltz").is_none());
    let dots = shown
        .cx
        .debug_bounds("sidebar-row-working-dots")
        .expect("a working row shows its dots");
    let first = shown
        .cx
        .debug_bounds("sidebar-row-working-dot-0")
        .expect("dot 0");
    let second = shown
        .cx
        .debug_bounds("sidebar-row-working-dot-1")
        .expect("dot 1");
    let third = shown
        .cx
        .debug_bounds("sidebar-row-working-dot-2")
        .expect("dot 2");
    assert_eq!(first.size.width, px(3.5));
    assert_eq!(first.size.height, px(3.5));
    assert_eq!(second.origin.x - first.origin.x, px(5.5));
    assert_eq!(third.origin.x - second.origin.x, px(5.5));
    assert!(dots.size.width > px(0.));
    assert!(
        shown.cx.debug_bounds("sidebar-pane-fan-done-dot").is_none()
            && shown
                .cx
                .debug_bounds("sidebar-pane-fan-needs-input-dot")
                .is_none()
            && shown
                .cx
                .debug_bounds("sidebar-pane-fan-errored-dot")
                .is_none(),
        "a working row's icon carries no badge"
    );
    assert!(
        shown.cx.debug_bounds("sidebar-lane-slot").is_none(),
        "no status lane on a tab row"
    );
}

#[gpui::test]
fn pin_a_row_badges_done_blocked_and_error_and_a_muted_idle_row_shows_volume_x(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_row_badges_done_blocked_and_error_and_a_muted_idle_row_shows_volume_x,
    ) {
        return;
    }
    let mut shown = Shown::mount(cx);
    shown.open_tab();
    shown.select(1);
    let terminal = shown.terminal(0, 0);

    shown.report(
        &terminal,
        json!({"program_records": [record("", "done", 1)]}),
    );
    assert!(
        shown.cx.debug_bounds("sidebar-pane-fan-done-dot").is_some(),
        "a Done unseen tab badges its icon"
    );
    shown.report(
        &terminal,
        json!({"program_records": [record("", "blocked", 2)]}),
    );
    assert!(
        shown
            .cx
            .debug_bounds("sidebar-pane-fan-needs-input-dot")
            .is_some()
    );
    shown.report(
        &terminal,
        json!({"program_records": [record("", "error", 3)]}),
    );
    assert!(
        shown
            .cx
            .debug_bounds("sidebar-pane-fan-errored-dot")
            .is_some()
    );

    shown.report(&terminal, json!({"program_records": []}));
    assert!(shown.cx.debug_bounds("sidebar-row-muted-glyph").is_none());
    let app = shown.app.clone();
    shown.cx.update(|_, cx| {
        app.update(cx, |app, cx| app.toggle_tab_muted(0, 0, cx));
    });
    shown.draw();
    assert!(
        shown.cx.debug_bounds("sidebar-row-muted-glyph").is_some(),
        "a muted, idle, resting row shows Volume_X"
    );
    shown.report(
        &terminal,
        json!({"program_records": [record("", "working", 4)]}),
    );
    assert!(
        shown.cx.debug_bounds("sidebar-row-muted-glyph").is_none(),
        "a working muted row shows its dots instead"
    );

    shown.report(
        &terminal,
        json!({"program_records": [record("", "done", 5)]}),
    );
    shown.cx.update(|window, _| window.activate_window());
    shown.select(0);
    shown.draw();
    assert!(
        shown.cx.debug_bounds("sidebar-pane-fan-done-dot").is_none(),
        "the selected tab of the active window has seen its result"
    );
    let app = shown.app.clone();
    shown.cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            let key = crate::app::window::TabKey::of(&app.workspaces[0], 0).expect("a tab");
            app.run_tab_menu_action(
                key,
                &crate::app::sidebar::context_menu::TabMenuAction::MarkUnread,
                window,
                cx,
            );
        });
    });
    shown.draw();
    assert!(
        shown.cx.debug_bounds("sidebar-pane-fan-done-dot").is_some(),
        "Mark as Unread brings the Done badge back on the row"
    );
}

#[gpui::test]
fn pin_a_row_stacks_the_program_icons_of_its_panes(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_row_stacks_the_program_icons_of_its_panes) {
        return;
    }
    let mut shown = Shown::mount(cx);
    shown.draw();
    let single = shown.cx.debug_bounds("sidebar-pane-fan").expect("one pane");
    assert_eq!(single.size, gpui::size(px(24.), px(20.)));
    shown.split();
    shown.split();
    shown.draw();
    let fan = shown
        .cx
        .debug_bounds("sidebar-pane-fan")
        .expect("the row draws its icon");
    assert_eq!(fan, single, "a stack takes the room of one icon");
    shown.split();
    shown.split();
    shown.draw();
    assert_eq!(shown.cx.debug_bounds("sidebar-pane-fan"), Some(fan));
    assert!(shown.cx.debug_bounds("sidebar-pane-fan-card-2").is_some());
    assert!(
        shown.cx.debug_bounds("sidebar-pane-fan-card-3").is_none(),
        "five panes show three cards"
    );
    for pane in 0..5 {
        let terminal = shown.terminal(0, pane);
        shown.report(
            &terminal,
            json!({"program_records": [record("", "blocked", 1)]}),
        );
        assert!(
            shown
                .cx
                .debug_bounds("sidebar-pane-fan-needs-input-dot")
                .is_some(),
            "pane {pane} flags the row with or without a card"
        );
        shown.report(&terminal, json!({"program_records": []}));
        assert!(
            shown
                .cx
                .debug_bounds("sidebar-pane-fan-needs-input-dot")
                .is_none()
        );
    }
    let title = shown
        .cx
        .debug_bounds("sidebar-tab-title")
        .expect("visible tab title");
    assert_eq!(title.center().y + px(1.), fan.center().y);
    assert_eq!(title.left() - fan.right(), px(6.));
    let terminal = shown.terminal(0, 2);
    let program = |shown: &mut Shown| {
        let terminal = terminal.clone();
        shown
            .cx
            .update(|_, cx| crate::pane_text::program_of_terminal(&terminal.read(cx).terminal))
    };
    shown.report(
        &terminal,
        json!({"foreground": {"pid": 76, "name": "htop"}}),
    );
    assert_eq!(
        program(&mut shown),
        None,
        "a program outside the catalog shows the terminal icon"
    );
    let amp = crate::agent_launcher::TerminalAgent::from_runtime_id("com.sourcegraph.amp");
    assert!(amp.is_some());
    shown.report_frame(
        &terminal,
        json!({
            "foreground_runtime_id": "com.sourcegraph.amp",
            "facts": {"foreground": {"pid": 75, "name": "amp"}},
        }),
    );
    assert_eq!(
        program(&mut shown),
        amp,
        "no record and a foreground runtime show that runtime"
    );
    let fx = crate::agent_launcher::TerminalAgent::from_status_app("fx");
    assert!(fx.is_some());
    shown.report(
        &terminal,
        json!({
            "foreground": {"pid": 77, "name": "node"},
            "program_records": [{"id": "", "state": "working", "app": "fx", "updated_at_ms": 1, "owner_pid": 77}],
        }),
    );
    assert_eq!(
        program(&mut shown),
        fx,
        "a live record's app names the program"
    );
    shown.report(
        &terminal,
        json!({
            "foreground": {"pid": 78, "name": "node"},
            "program_records": [{"id": "", "state": "idle", "app": "fx", "updated_at_ms": 2, "owner_pid": 77}],
        }),
    );
    assert_eq!(
        program(&mut shown),
        None,
        "a record whose owner is gone does not choose the icon"
    );
}

const DECLARED_APP: &str = "PANEFLOW_TEST_DECLARED_APP";

#[test]
fn an_agent_that_declares_itself_and_waits() {
    use std::io::Write as _;
    let Ok(app) = std::env::var(DECLARED_APP) else {
        return;
    };
    let state = std::env::var("PANEFLOW_TEST_DECLARED_STATE").unwrap_or_else(|_| "idle".into());
    let mut output = std::io::stdout();
    write!(output, "\x1b]7501;state={state}:app={app}\x1b\\").expect("the status is written");
    output.flush().expect("the status is sent");
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

#[gpui::test]
fn pin_an_agent_started_by_a_wrapper_is_recognized_from_the_status_it_declares(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_an_agent_started_by_a_wrapper_is_recognized_from_the_status_it_declares,
    ) {
        return;
    }
    let home = tempfile::tempdir().expect("a home");
    let server = crate::test_server::TestServer::start(home.path());
    let program = std::env::current_exe().expect("this program");
    let program = program.to_str().expect("a text path").replace('\\', "/");
    let alias = format!(
        "alias.agent=!'{program}' an_agent_that_declares_itself_and_waits --nocapture --test-threads=1"
    );
    let created = server
        .host()
        .create(paneflow_host::CreateSession {
            shell: Some("git".to_string()),
            args: vec!["-c".to_string(), alias, "agent".to_string()],
            env: [(DECLARED_APP.to_string(), "fx".to_string())].into(),
            ..Default::default()
        })
        .expect("the pane starts");
    let session = created.manifest.session.clone();
    let mut shown = Shown::mount(cx);
    let fx = crate::agent_launcher::TerminalAgent::from_status_app("fx");
    assert!(fx.is_some());
    let terminal = shown.terminal(0, 0);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let facts = server
            .host()
            .inspect(&session)
            .expect("the pane is known")
            .manifest
            .facts;
        let wire = serde_json::to_value(&facts).expect("facts");
        shown.report(&terminal, wire.clone());
        let recognized = shown
            .cx
            .update(|_, cx| crate::pane_text::program_of_terminal(&terminal.read(cx).terminal));
        if recognized == fx {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the agent is not recognized from {wire}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    server.host().stop(&session, None).expect("the pane stops");
    server.stop();
}
