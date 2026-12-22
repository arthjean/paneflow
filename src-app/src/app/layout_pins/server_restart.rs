use gpui::{Modifiers, Pixels, Point, TestAppContext, point, px, size};

use super::Rig;
use crate::app::server_restart::{Outdated, notify};
use crate::terminal::host_link::{HostLinkEnd, HostLinkState};
use crate::{PaneFlowApp, SplitVertically};

const LEAVES: [&str; 3] = ["escape", "Not now", "backdrop"];

fn window_with_an_incompatible_pane(cx: &mut TestAppContext) -> Rig<'_> {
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
    rig.cx.run_until_parked();
    rig
}

fn center(rig: &mut Rig<'_>, control: &'static str) -> Point<Pixels> {
    rig.cx
        .debug_bounds(control)
        .unwrap_or_else(|| panic!("{control} is not on screen"))
        .center()
}

fn click(rig: &mut Rig<'_>, control: &'static str) {
    let target = center(rig, control);
    rig.cx.simulate_click(target, Modifiers::none());
    rig.cx.run_until_parked();
}

fn leave(rig: &mut Rig<'_>, way: &str) {
    match way {
        "escape" => rig.cx.simulate_keystrokes("escape"),
        "backdrop" => rig
            .cx
            .simulate_click(point(px(20.), px(880.)), Modifiers::none()),
        _ => click(rig, "server-restart-dismiss"),
    }
    rig.cx.run_until_parked();
}

fn dialog_open(rig: &mut Rig<'_>) -> bool {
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
    rig.cx.run_until_parked();
    for way in LEAVES {
        leave(&mut rig, way);
        assert!(dialog_open(&mut rig), "{way}");
    }
}
