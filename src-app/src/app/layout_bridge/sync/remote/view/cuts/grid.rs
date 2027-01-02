use gpui::{Bounds, Modifiers, MouseButton, Pixels, point, px};

use super::*;
use crate::app::layout_bridge::remote_grid::LOCAL_ONLY;
use crate::pane_group::PaneGroup;

impl Lab {
    pub(super) fn show_the_local_workspace(&mut self) {
        self.app.update(&mut self.cx, |app, cx| {
            app.remote_hosts.local();
            cx.notify();
        });
        self.cx.run_until_parked_with_frame();
    }

    fn drawn_panes(&mut self) -> Vec<Entity<PaneGroup>> {
        self.painted("main-panel");
        self.app.read_with(&self.cx, |app, _| {
            app.shown_tab()
                .map(crate::workspace::Tab::collect_panes)
                .unwrap_or_default()
        })
    }

    fn local_surfaces(&self) -> Vec<(u64, u64)> {
        self.app.read_with(&self.cx, |app, cx| {
            crate::workspace::panes_across(&app.workspaces)
                .iter()
                .flat_map(|pane| pane.read(cx).terminals().cloned().collect::<Vec<_>>())
                .map(|view| {
                    let view = view.read(cx);
                    (view.launch_workspace_id(), view.surface_id())
                })
                .collect()
        })
    }

    fn at_the_far_end(&mut self, what: &str, done: impl Fn(&paneflow_layout::Tab) -> bool) {
        let id = self.workspace;
        self.pump(what, |app, _| {
            let host = &app.remote_hosts.hosts[0];
            host.sync.is_settled()
                && host
                    .layout(id)
                    .is_some_and(|ws| ws.active_tab().is_some_and(&done))
        });
    }

    fn act(&mut self, action: impl gpui::Action) {
        self.painted("main-panel");
        self.cx.dispatch_action(action);
        self.cx.run_until_parked_with_frame();
    }

    fn divider(&mut self) -> Bounds<Pixels> {
        self.painted("layout-divider-0").expect("the divider")
    }

    fn drag(&mut self, from: Bounds<Pixels>, by: Pixels) {
        let (button, none) = (MouseButton::Left, Modifiers::none());
        let (start, end) = (from.center(), point(from.center().x + by, from.center().y));
        self.cx.simulate_mouse_down(start, button, none);
        self.cx.simulate_mouse_move(end, Some(button), none);
        self.painted("main-panel");
        self.cx.simulate_mouse_up(end, button, none);
        self.cx.run_until_parked_with_frame();
    }
}

fn shares(tab: &paneflow_layout::Tab) -> Vec<f32> {
    match &tab.root {
        Some(paneflow_layout::Node::Split(split)) => {
            split.children.iter().map(|child| child.ratio).collect()
        }
        _ => Vec::new(),
    }
}

#[gpui::test]
fn the_panes_of_another_server_are_split_zoomed_floated_and_closed_like_local_ones(
    cx: &mut TestAppContext,
) {
    if ran_in_its_own_home(
        the_panes_of_another_server_are_split_zoomed_floated_and_closed_like_local_ones,
    ) {
        return;
    }
    let mut lab = Lab::open(cx);
    let local = lab.local_surfaces();
    assert_eq!(local.len(), 1);
    assert_eq!(lab.drawn_panes().len(), 2);
    let first = lab.shown_panes()[0];
    lab.click_into(first);

    lab.act(crate::SplitVertically);
    lab.at_the_far_end("the split", |tab| tab.slot_count() == 3);
    lab.wait_for_panes(3);
    assert_eq!(lab.drawn_panes().len(), 3);
    let added = lab.shown_panes()[1];
    assert_eq!(lab.pane_with_the_focus(), Some(added));

    lab.act(crate::ToggleZoom);
    lab.at_the_far_end("the zoom", |tab| tab.zoomed == Some(SlotId(added)));
    let zoomed = lab.drawn_panes().into_iter().filter(|pane| {
        lab.app
            .read_with(&lab.cx, |_, cx| pane.read(cx).place().zoomed)
    });
    assert_eq!(zoomed.count(), 1);
    lab.act(crate::ToggleZoom);
    lab.at_the_far_end("the end of the zoom", |tab| tab.zoomed.is_none());

    lab.act(crate::ToggleFloatingPane);
    lab.at_the_far_end("the floating pane", |tab| {
        tab.layer_of(SlotId(added)).is_some()
    });
    lab.painted("main-panel");
    let layer = lab.app.read_with(&lab.cx, |app, _| {
        app.shown_tab()
            .and_then(|tab| Some(tab.floating.first()?.id))
    });
    let layer = layer.expect("a floating window");
    assert!(
        lab.painted(&format!("floating-window-{}", layer.0))
            .is_some()
    );
    lab.act(crate::ToggleFloatingPane);
    lab.at_the_far_end("the docked pane", |tab| tab.floating.is_empty());

    lab.act(crate::ClosePane);
    lab.at_the_far_end("the closed pane", |tab| {
        tab.slot_count() == 2 && !tab.shows(SlotId(added))
    });
    lab.wait_for_panes(2);
    assert_eq!(lab.drawn_panes().len(), 2);

    lab.show_the_local_workspace();
    assert_eq!(lab.drawn_panes().len(), 1);
    assert_eq!(lab.local_surfaces(), local);
    lab.leave();
}

#[gpui::test]
fn dragging_a_divider_of_another_server_resizes_its_panes_there(cx: &mut TestAppContext) {
    if ran_in_its_own_home(dragging_a_divider_of_another_server_resizes_its_panes_there) {
        return;
    }
    let mut lab = Lab::open(cx);
    lab.still_motion();
    let divider = lab.divider();
    lab.drag(divider, px(120.));
    lab.at_the_far_end("the wider first pane", |tab| {
        let shares = shares(tab);
        shares.len() == 2 && shares[0] > shares[1] * 1.1
    });
    let moved = lab.divider();
    assert!(moved.left() > divider.left() + px(60.));
    lab.leave();
}

#[gpui::test]
fn files_and_diffs_stay_with_the_workspaces_of_this_machine(cx: &mut TestAppContext) {
    if ran_in_its_own_home(files_and_diffs_stay_with_the_workspaces_of_this_machine) {
        return;
    }
    let mut lab = Lab::open(cx);
    let first = lab.shown_panes()[0];
    lab.click_into(first);
    lab.act(crate::ToggleDiffDock);
    let (said, open) = lab.app.read_with(&lab.cx, |app, _| {
        (app.toast_messages(), app.diff_dock_visible())
    });
    assert_eq!(said, [LOCAL_ONLY]);
    assert!(!open);
    lab.leave();
}

#[gpui::test]
fn a_terminal_of_another_server_opens_beside_another_in_its_pane(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_terminal_of_another_server_opens_beside_another_in_its_pane) {
        return;
    }
    let mut lab = Lab::open(cx);
    let first = lab.drawn_panes()[0].clone();
    first.update(&mut lab.cx, |_, cx| {
        cx.emit(crate::pane_group::PaneEvent::NewTab);
    });
    lab.cx.run_until_parked_with_frame();
    lab.at_the_far_end("the second terminal of the pane", |tab| {
        tab.slots()
            .next()
            .is_some_and(|slot| slot.surfaces().count() == 2)
    });
    lab.wait_for_panes(3);
    let first = lab.drawn_panes()[0].clone();
    let count = lab
        .app
        .read_with(&lab.cx, |_, cx| first.read(cx).terminals().count());
    assert_eq!(count, 2);
    assert!(
        lab.app
            .read_with(&lab.cx, |app, _| app.toast_messages())
            .is_empty()
    );
    lab.leave();
}

#[gpui::test]
fn the_tabs_of_another_server_stand_above_its_panes_and_open_from_there(cx: &mut TestAppContext) {
    if ran_in_its_own_home(the_tabs_of_another_server_stand_above_its_panes_and_open_from_there) {
        return;
    }
    let mut lab = Lab::open(cx);
    lab.app.update(&mut lab.cx, |app, cx| {
        app.cached_config.tab_placement = Some(TabPlacement::Above);
        cx.notify();
    });
    let id = lab.workspace;
    let tabs = |lab: &mut Lab| -> Vec<String> {
        lab.app.read_with(&lab.cx, |app, _| {
            let layout = app.remote_hosts.hosts[0].layout(id).unwrap();
            let names = layout.tabs.iter();
            names
                .map(|tab| format!("strip-tab-{LAB}-{}", tab.id.0))
                .collect()
        })
    };
    let only = tabs(&mut lab);
    assert_eq!(only.len(), 1);
    assert!(lab.painted(&only[0]).is_some());

    lab.click("tab-strip-new-tab");
    lab.at_the_far_end("the new tab", |tab| tab.slot_count() == 1);
    lab.wait_for_panes(1);
    let both = tabs(&mut lab);
    assert_eq!(both.len(), 2);
    assert_eq!(lab.drawn_panes().len(), 1);

    let first = lab.painted(&both[0]).expect("the first tab");
    let title = point(first.left() + px(40.), first.center().y);
    lab.cx.simulate_click(title, Modifiers::none());
    lab.cx.run_until_parked_with_frame();
    lab.at_the_far_end("the first tab again", |tab| tab.slot_count() == 2);
    lab.wait_for_panes(2);
    assert_eq!(lab.drawn_panes().len(), 2);
    lab.leave();
}

#[gpui::test]
fn the_dock_of_a_local_workspace_leaves_with_it_and_comes_back(cx: &mut TestAppContext) {
    if ran_in_its_own_home(the_dock_of_a_local_workspace_leaves_with_it_and_comes_back) {
        return;
    }
    let mut lab = Lab::open(cx);
    let dock = |lab: &mut Lab| {
        lab.painted("main-panel");
        lab.app.read_with(&lab.cx, |app, _| app.diff_dock_visible())
    };
    lab.show_the_local_workspace();
    lab.app
        .update(&mut lab.cx, |app, cx| app.toggle_diff_dock(cx));
    assert!(dock(&mut lab));

    let workspace = lab.workspace;
    lab.app.update(&mut lab.cx, |app, cx| {
        app.remote_hosts.select(LAB, workspace);
        cx.notify();
    });
    lab.wait_for_panes(2);
    assert!(!dock(&mut lab));

    lab.show_the_local_workspace();
    assert!(dock(&mut lab));
    lab.leave();
}
