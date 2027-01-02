use gpui::{Modifiers, Pixels, Point, TestAppContext, point, px, size};

use super::Rig;
use crate::app::server_restart::{Outdated, notify, server_out_of_date, server_updated};
use crate::terminal::host_link::{HostLinkEnd, HostLinkState};
use crate::{PaneFlowApp, SplitVertically};

const LEAVES: [&str; 3] = ["escape", "Not now", "backdrop"];

fn window_with_an_incompatible_pane(cx: &mut TestAppContext) -> Rig {
    let mut rig = Rig::mount_rendered(cx);
    rig.workspace("alpha");
    rig.focus("a");
    rig.act(|app, window, cx| {
        PaneFlowApp::watch_server_revision(window, cx);
        app.handle_split_v(&SplitVertically, window, cx);
    });
    let terminal = rig.terminal("b");
    rig.act(|_, _, cx| {
        terminal.update(cx, |view, cx| {
            view.terminal.host_link =
                HostLinkState::Ended(HostLinkEnd::incompatible("source_sha".into()));
            cx.notify();
        });
    });
    rig.cx.simulate_resize(size(px(1600.), px(900.)));
    rig.cx.run_until_parked_with_frame();
    rig
}

fn center(rig: &mut Rig, control: &'static str) -> Point<Pixels> {
    rig.cx
        .debug_bounds(control)
        .unwrap_or_else(|| panic!("{control} is not on screen"))
        .center()
}

fn click(rig: &mut Rig, control: &'static str) {
    let target = center(rig, control);
    rig.cx.simulate_click(target, Modifiers::none());
    rig.cx.run_until_parked_with_frame();
}

fn leave(rig: &mut Rig, way: &str) {
    match way {
        "escape" => rig.cx.simulate_keystrokes("escape"),
        "backdrop" => rig
            .cx
            .simulate_click(point(px(20.), px(880.)), Modifiers::none()),
        _ => click(rig, "server-restart-dismiss"),
    }
    rig.cx.run_until_parked_with_frame();
}

fn dialog_open(rig: &mut Rig) -> bool {
    rig.cx.debug_bounds("server-restart-dismiss").is_some()
}

#[gpui::test]
fn pin_a_restart_dialog_opened_from_a_pane_closes_every_way_and_returns_focus_to_that_pane(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_restart_dialog_opened_from_a_pane_closes_every_way_and_returns_focus_to_that_pane,
    ) {
        return;
    }
    let mut rig = window_with_an_incompatible_pane(cx);
    for confirming in [false, true] {
        for way in LEAVES {
            rig.focus("a");
            click(&mut rig, "host-link-secondary-action");
            assert!(dialog_open(&mut rig), "the pane's button opens the dialog");
            if confirming {
                rig.cx.simulate_keystrokes("enter");
                leave(&mut rig, way);
                assert!(dialog_open(&mut rig), "{way} goes back to the notice first");
            }
            leave(&mut rig, way);
            assert!(!dialog_open(&mut rig), "{way} leaves the dialog");
            assert_eq!(rig.focused().as_deref(), Some("b"), "{way}");
        }
    }
}

#[gpui::test]
fn pin_a_notice_that_the_window_cannot_work_stays_open_every_way(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_notice_that_the_window_cannot_work_stays_open_every_way) {
        return;
    }
    let mut rig = window_with_an_incompatible_pane(cx);
    notify(Outdated::NoCommonRevision);
    rig.cx.run_until_parked_with_frame();
    for way in LEAVES {
        leave(&mut rig, way);
        assert!(dialog_open(&mut rig), "{way}");
    }
}

#[gpui::test]
fn pin_settings_offer_to_update_an_old_server_until_it_is_replaced(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_settings_offer_to_update_an_old_server_until_it_is_replaced) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    rig.workspace("alpha");
    rig.act(|app, window, cx| {
        PaneFlowApp::watch_server_revision(window, cx);
        app.open_settings_at(crate::SettingsSection::General, window, cx);
    });
    rig.cx.simulate_resize(size(px(1600.), px(1400.)));
    rig.cx.run_until_parked_with_frame();
    let offered = |rig: &mut Rig| rig.cx.debug_bounds("general-update-server").is_some();
    assert!(!offered(&mut rig), "a current server is not mentioned");

    server_out_of_date(true);
    rig.cx.run_until_parked_with_frame();
    assert!(offered(&mut rig));
    for way in ["escape", "backdrop", "Cancel"] {
        click(&mut rig, "general-update-server");
        assert!(dialog_open(&mut rig), "the button asks first");
        leave(&mut rig, way);
        assert!(!dialog_open(&mut rig), "{way} leaves the server running");
    }

    click(&mut rig, "general-update-server");
    server_out_of_date(false);
    rig.cx.run_until_parked_with_frame();
    assert!(!dialog_open(&mut rig), "a replaced server needs no update");
    assert!(!offered(&mut rig));
}

#[gpui::test]
fn pin_the_window_tells_that_an_idle_server_was_updated(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_window_tells_that_an_idle_server_was_updated) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    rig.workspace("alpha");
    server_updated("9.8.7".into());
    rig.act(|_, window, cx| PaneFlowApp::watch_server_revision(window, cx));
    rig.cx.run_until_parked_with_frame();
    assert!(
        rig.cx
            .debug_bounds("Updated the Paneflow server to 9.8.7")
            .is_some()
    );
}
