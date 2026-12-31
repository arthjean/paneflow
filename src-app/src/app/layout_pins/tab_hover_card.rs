use std::time::Duration;

use gpui::{Bounds, Focusable as _, Modifiers, Pixels, Point, TestAppContext, point, px, size};
use paneflow_config::schema::{InterfaceStyle, TabPlacement};
use serde_json::json;

use super::Rig;
use crate::ui_primitives::interface_style::set_interface_style;
use crate::{SplitHorizontally, SplitVertically};

const WINDOW: (f32, f32) = (1400., 900.);
const AWAY: Point<Pixels> = point(px(700.), px(600.));

struct Desk<'a> {
    rig: Rig<'a>,
}

impl<'a> Desk<'a> {
    fn mount(cx: &'a mut TestAppContext, tabs: usize) -> Self {
        let mut rig = Rig::mount_rendered(cx);
        rig.cx.simulate_resize(size(px(WINDOW.0), px(WINDOW.1)));
        rig.act(|_, _, cx| crate::ui_primitives::set_reduce_motion(true, cx));
        rig.workspace("alpha");
        for _ in 1..tabs {
            rig.act(|app, window, cx| app.handle_new_tab(&crate::NewTab, window, cx));
        }
        let mut desk = Self { rig };
        desk.point_at(AWAY);
        desk
    }

    fn place(&mut self, placement: TabPlacement, style: InterfaceStyle) {
        self.rig.act(|app, _, cx| {
            app.cached_config.tab_placement = Some(placement);
            app.cached_config.interface_style = Some(style);
            set_interface_style(style, cx);
            cx.notify();
        });
        self.settle();
    }

    fn settle(&mut self) {
        for _ in 0..3 {
            self.rig.cx.update(|window, _| window.refresh());
            self.rig.cx.run_until_parked();
        }
    }

    fn point_at(&mut self, at: Point<Pixels>) {
        self.rig.cx.simulate_mouse_move(at, None, Modifiers::none());
        self.settle();
    }

    fn wait(&mut self, ms: u64) {
        self.rig
            .cx
            .executor()
            .advance_clock(Duration::from_millis(ms));
        self.settle();
    }

    fn forget_the_last_card(&mut self) {
        self.point_at(AWAY);
        self.wait(2_000);
    }

    fn find(&mut self, selector: &str) -> Option<Bounds<Pixels>> {
        let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
        self.rig.cx.debug_bounds(selector)
    }

    fn bounds(&mut self, selector: &str) -> Bounds<Pixels> {
        self.find(selector)
            .unwrap_or_else(|| panic!("{selector} is painted"))
    }

    fn card(&mut self) -> Option<Bounds<Pixels>> {
        self.find("tab-hover-card")
    }

    fn tabs(&mut self) -> Vec<u64> {
        self.rig
            .act(|app, _, _| app.workspaces[0].tabs().iter().map(|tab| tab.id).collect())
    }

    fn split(&mut self, pane: usize, vertical: bool) {
        self.rig.act(|app, window, cx| {
            let pane = app.workspaces[0].tabs()[0].collect_panes()[pane].clone();
            pane.read(cx).focus_handle(cx).focus(window, cx);
        });
        self.settle();
        self.rig.act(|app, window, cx| {
            if vertical {
                app.handle_split_v(&SplitVertically, window, cx);
            } else {
                app.handle_split_h(&SplitHorizontally, window, cx);
            }
        });
        self.settle();
    }

    fn active_tab(&mut self) -> u64 {
        self.rig.act(|app, _, _| app.workspaces[0].active_tab().id)
    }
}

#[gpui::test]
fn pin_the_card_of_a_tab_opens_beside_it_in_every_placement(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_card_of_a_tab_opens_beside_it_in_every_placement) {
        return;
    }
    let mut desk = Desk::mount(cx, 3);
    let hovered = desk.tabs()[1];
    for style in [InterfaceStyle::Rounded, InterfaceStyle::Classic] {
        for &placement in TabPlacement::ALL.iter() {
            desk.place(placement, style);
            desk.forget_the_last_card();
            let row = if placement.is_horizontal() {
                format!("strip-tab-{hovered}")
            } else {
                format!("tab-row-{hovered}")
            };
            let tab = desk.bounds(&row);
            desk.point_at(tab.center());
            desk.wait(499);
            assert!(desk.card().is_none(), "{placement:?} opens after 500 ms");
            desk.wait(1);
            let card = desk.card().expect("the card opens after 500 ms");
            let case = format!("{placement:?} in {style:?}: tab {tab:?}, card {card:?}");
            let close = |a: Pixels, b: Pixels| (f32::from(a) - f32::from(b)).abs() <= 1.;
            let (gap, centered) = match placement {
                TabPlacement::Left => (card.left() - tab.right(), None),
                TabPlacement::Right => (tab.left() - card.right(), None),
                TabPlacement::Above => (card.top() - tab.bottom(), Some(())),
                TabPlacement::Below => (tab.top() - card.bottom(), Some(())),
            };
            assert!(close(gap, px(4.)), "the card stands 4 px away: {case}");
            assert!(
                match centered {
                    Some(()) => close(card.center().x, tab.center().x),
                    None => close(card.center().y, tab.center().y),
                },
                "the card is centered on its tab: {case}"
            );
            assert!(
                desk.find("tab-hover-card-pane-0").is_none(),
                "one quiet pane needs no list: {case}"
            );
        }
    }
}

#[gpui::test]
fn pin_a_pane_of_the_card_opens_its_tab_and_takes_the_focus(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_pane_of_the_card_opens_its_tab_and_takes_the_focus) {
        return;
    }
    let mut desk = Desk::mount(cx, 1);
    desk.split(0, true);
    desk.rig
        .act(|app, window, cx| app.handle_new_tab(&crate::NewTab, window, cx));
    let split = desk.tabs()[0];
    assert_ne!(desk.active_tab(), split);
    for placement in [TabPlacement::Left, TabPlacement::Above] {
        desk.place(placement, InterfaceStyle::Rounded);
        for index in [0, 1] {
            desk.rig.act(|app, window, cx| {
                app.select_workspace_tab(0, 1, window, cx);
            });
            desk.forget_the_last_card();
            let row = if placement.is_horizontal() {
                format!("strip-tab-{split}")
            } else {
                format!("tab-row-{split}")
            };
            let tab = desk.bounds(&row).center();
            desk.point_at(tab);
            desk.wait(500);
            let pane = desk
                .bounds(&format!("tab-hover-card-pane-{index}"))
                .center();
            desk.point_at(pane);
            desk.wait(1_000);
            assert!(desk.card().is_some(), "the card stays under the pointer");
            desk.rig.cx.simulate_click(pane, Modifiers::none());
            desk.settle();
            assert!(desk.card().is_none(), "a click on a pane closes the card");
            assert_eq!(desk.active_tab(), split);
            let focused = desk.rig.act(|app, window, cx| {
                let panes = app.workspaces[0].tabs()[0].collect_panes();
                panes
                    .iter()
                    .position(|pane| pane.read(cx).focus_handle(cx).contains_focused(window, cx))
            });
            assert_eq!(focused, Some(index), "{placement:?}");
        }
    }
}

#[gpui::test]
fn pin_the_card_follows_the_pointer_between_tabs_and_a_press_puts_it_away(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_the_card_follows_the_pointer_between_tabs_and_a_press_puts_it_away,
    ) {
        return;
    }
    let mut desk = Desk::mount(cx, 2);
    desk.place(TabPlacement::Left, InterfaceStyle::Rounded);
    let tabs = desk.tabs();
    let first = desk.bounds(&format!("tab-row-{}", tabs[0])).center();
    let second = desk.bounds(&format!("tab-row-{}", tabs[1])).center();

    desk.point_at(first);
    desk.wait(500);
    let at_first = desk.card().expect("the card opens");
    desk.point_at(second);
    desk.wait(99);
    assert_eq!(desk.card(), Some(at_first), "a pass over a tab is ignored");
    desk.wait(1);
    let at_second = desk.card().expect("the card follows");
    assert!(at_second.top() > at_first.top());

    desk.point_at(AWAY);
    desk.wait(299);
    assert!(desk.card().is_some(), "the card waits for the pointer");
    desk.wait(1);
    assert!(desk.card().is_none());

    desk.point_at(first);
    assert!(desk.card().is_some(), "a card just closed opens at once");
    desk.rig.cx.simulate_click(first, Modifiers::none());
    desk.settle();
    assert!(desk.card().is_none(), "a press on the tab closes the card");
    desk.point_at(point(first.x + px(8.), first.y));
    desk.wait(1_000);
    assert!(
        desk.card().is_none(),
        "it stays away until the pointer leaves"
    );
    desk.point_at(AWAY);
    desk.point_at(first);
    desk.wait(500);
    assert!(desk.card().is_some());
}

#[gpui::test]
fn pin_the_card_lists_eight_panes_then_counts_the_rest(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_card_lists_eight_panes_then_counts_the_rest) {
        return;
    }
    let mut desk = Desk::mount(cx, 1);
    for (pane, vertical) in [
        (0, true),
        (0, true),
        (2, true),
        (0, false),
        (2, false),
        (4, false),
        (6, false),
        (0, true),
    ] {
        desk.split(pane, vertical);
    }
    desk.place(TabPlacement::Left, InterfaceStyle::Rounded);
    let tab = desk.tabs()[0];
    let row = desk.bounds(&format!("tab-row-{tab}")).center();
    desk.point_at(row);
    desk.wait(500);
    assert!(desk.find("tab-hover-card-pane-7").is_some());
    assert!(desk.find("tab-hover-card-pane-8").is_none());
    assert!(desk.find("tab-hover-card-more").is_some());
}

#[gpui::test]
fn pin_a_lone_pane_that_reports_a_status_is_listed_with_it(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_lone_pane_that_reports_a_status_is_listed_with_it) {
        return;
    }
    let mut desk = Desk::mount(cx, 1);
    desk.place(TabPlacement::Left, InterfaceStyle::Rounded);
    let tab = desk.tabs()[0];
    let row = desk.bounds(&format!("tab-row-{tab}")).center();
    desk.point_at(row);
    desk.wait(500);
    assert!(desk.find("tab-hover-card-pane-0").is_none());
    let terminal = desk.rig.terminal("a");
    desk.rig.act(|app, _, cx| {
        let frame = json!({
            "session": terminal.read(cx).terminal.session_id.to_string(),
            "live": true,
            "facts": {"program_records": [
                {"id": "", "state": "blocked", "updated_at_ms": 1, "msg": "Allow git push?"}
            ]},
        });
        app.apply_host_agent_event(&frame, cx);
    });
    desk.settle();
    let status = desk.bounds("tab-hover-card-status-0");
    let pane = desk.bounds("tab-hover-card-pane-0");
    assert!(pane.contains(&status.center()) && status.center().x > pane.center().x);

    let surface = desk
        .rig
        .act(|app, _, cx| {
            app.toggle_activity_view(cx);
            app.activity_rows(cx)
        })
        .first()
        .expect("the blocked pane has an activity row")
        .surface_id;
    desk.forget_the_last_card();
    let row = desk.bounds(&format!("activity-row-{surface}"));
    desk.point_at(row.center());
    desk.wait(500);
    let card = desk
        .card()
        .expect("an activity row has the card of its tab");
    assert!((f32::from(card.left() - row.right()) - 4.).abs() <= 1.);
    assert!(desk.find("tab-hover-card-status-0").is_some());
}
