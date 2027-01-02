use std::cell::RefCell;
use std::rc::Rc;

use gpui::TestAppContext;
use paneflow_config::schema::TerminalSurfaceProfile;
use serde_json::{Value, json};

use super::Rig;
use crate::app::drag::TabDrag;
use crate::app::workspace_ops::SurfaceLaunch;
use crate::pane_drag::DropEdge;
use crate::pane_group::PaneEvent;
use crate::{
    LayoutEvenHorizontal, LayoutEvenVertical, LayoutMainVertical, LayoutTiled, SplitEqualize,
    SplitHorizontally, SplitVertically, ToggleZoom,
};

fn split_v(rig: &mut Rig) {
    rig.act(|app, window, cx| app.handle_split_v(&SplitVertically, window, cx));
}

#[gpui::test]
fn tiled_pane_spacing_follows_the_interface_style(cx: &mut TestAppContext) {
    use paneflow_config::schema::InterfaceStyle::{Classic, Rounded};

    if super::ran_in_its_own_home(tiled_pane_spacing_follows_the_interface_style) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    rig.act(|_, _, cx| crate::ui_primitives::set_reduce_motion(true, cx));
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    for (style, gap) in [(Rounded, 6.), (Classic, 1.)] {
        rig.act(|app, _, cx| {
            app.cached_config.interface_style = Some(style);
            crate::ui_primitives::interface_style::set_interface_style(style, cx);
            cx.notify();
        });
        let left = rig.cx.debug_bounds("layout-child-0").unwrap();
        let right = rig.cx.debug_bounds("layout-child-1").unwrap();
        assert_eq!(right.left() - left.right(), gpui::px(gap), "{style:?}");
    }
}

#[gpui::test]
fn the_right_dock_keeps_the_same_gap_as_the_tiles(cx: &mut TestAppContext) {
    use paneflow_config::schema::InterfaceStyle::{Classic, Rounded};

    if super::ran_in_its_own_home(the_right_dock_keeps_the_same_gap_as_the_tiles) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    rig.act(|_, _, cx| crate::ui_primitives::set_reduce_motion(true, cx));
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    rig.act(|app, _, cx| app.toggle_diff_dock(cx));
    for style in [Rounded, Classic] {
        rig.act(|app, _, cx| {
            app.cached_config.interface_style = Some(style);
            crate::ui_primitives::interface_style::set_interface_style(style, cx);
            cx.notify();
        });
        let left = rig.cx.debug_bounds("layout-child-0").unwrap();
        let right = rig.cx.debug_bounds("layout-child-1").unwrap();
        let dock = rig.cx.debug_bounds("diff-dock-panel").unwrap();
        let gap = if style == Rounded {
            right.left() - left.right()
        } else {
            gpui::px(0.)
        };
        assert_eq!(dock.left() - right.right(), gap, "{style:?}");
        let handle = rig.cx.debug_bounds("diff-dock-resize").unwrap();
        assert!(handle.left() <= right.right() && handle.right() >= dock.left());
        rig.act(|app, window, cx| app.toggle_diff_dock_maximize(window, cx));
        let full = rig.cx.debug_bounds("diff-dock-panel").unwrap();
        assert_eq!(full.left(), left.left());
        assert_eq!(full.right(), dock.right());
        rig.act(|app, window, cx| app.toggle_diff_dock_maximize(window, cx));
        assert_eq!(rig.cx.debug_bounds("diff-dock-panel").unwrap(), dock);
    }
}

#[gpui::test]
fn rounded_tiles_paint_the_same_corners_as_the_right_dock(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(rounded_tiles_paint_the_same_corners_as_the_right_dock) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    rig.act(|app, _, cx| {
        let style = paneflow_config::schema::InterfaceStyle::Rounded;
        app.cached_config.interface_style = Some(style);
        crate::ui_primitives::interface_style::set_interface_style(style, cx);
        crate::ui_primitives::set_reduce_motion(true, cx);
    });
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    rig.act(|app, _, cx| app.toggle_diff_dock(cx));
    for glass in [true, false] {
        rig.act(|app, _, cx| {
            app.cached_config.glass_panes = Some(glass);
            for pane in app.active_workspace().unwrap().active_tab().shown_panes() {
                pane.update(cx, |pane, cx| pane.apply_config(&app.cached_config, cx));
            }
            cx.notify();
        });
        let cards = ["diff-dock-panel", "layout-child-0", "layout-child-1"]
            .map(|name| (name, rig.cx.debug_bounds(name).unwrap()));
        rig.cx.update(|window, cx| {
            window.refresh();
            window.draw(cx);
            let scale = window.scale_factor();
            let radius = crate::app::constants::PANEL_CORNER_RADIUS.scale(scale);
            let quads = window.painted_quads();
            for (name, bounds) in cards {
                let bounds = bounds.scale(scale);
                let fill = quads
                    .iter()
                    .find(|q| {
                        q.bounds == bounds
                            && q.content_mask.bounds.contains(&bounds.origin)
                            && q.corner_radii.top_left.0 > 0.
                    })
                    .unwrap_or_else(|| panic!("missing rounded card for {name}, glass={glass}"));
                assert_eq!(
                    fill.corner_radii,
                    gpui::Corners::all(radius),
                    "{name}, glass={glass}"
                );
            }
        });
    }
}

fn three_panes(rig: &mut Rig) {
    rig.workspace("alpha");
    rig.focus("a");
    split_v(rig);
    split_v(rig);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.250 b, 0.250 c)");
    rig.requests();
}

fn open_tab(rig: &mut Rig, ws: usize) {
    rig.act(|app, window, cx| {
        app.open_tab_with_surface(
            ws,
            TerminalSurfaceProfile::Normal,
            SurfaceLaunch::default(),
            window,
            cx,
        )
    });
}

fn tab_drag(rig: &mut Rig, ws: usize, tab: usize) -> TabDrag {
    rig.act(|app, _, _| TabDrag {
        workspace_id: app.workspaces[ws].id,
        tab_id: app.workspaces[ws].tabs()[tab].id,
    })
}

fn grid() -> gpui::Bounds<gpui::Pixels> {
    gpui::Bounds {
        origin: gpui::point(gpui::px(0.), gpui::px(0.)),
        size: gpui::size(gpui::px(1000.), gpui::px(600.)),
    }
}

fn drag_pane_over(rig: &mut Rig, source: &str, x: f32, y: f32) {
    let source = rig.pane_id(source);
    let pointer = gpui::point(gpui::px(x), gpui::px(y));
    rig.act(|app, _, cx| {
        app.pane_drag_moved(source, pointer, grid(), cx);
    });
}

fn release_pane(rig: &mut Rig, x: f32, y: f32) {
    let pointer = gpui::point(gpui::px(x), gpui::px(y));
    rig.act(|app, _, cx| app.pane_drag_released(pointer, cx));
}

fn zoom(rig: &mut Rig, name: &str) {
    rig.focus(name);
    rig.act(|app, window, cx| app.handle_toggle_zoom(&ToggleZoom, window, cx));
}

#[gpui::test]
fn pin_dropping_a_pane_on_a_pane_centre_swaps_them_and_focuses_the_source(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_dropping_a_pane_on_a_pane_centre_swaps_them_and_focuses_the_source,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    three_panes(&mut rig);
    drag_pane_over(&mut rig, "a", 877., 300.);
    release_pane(&mut rig, 877., 300.);
    assert_eq!(rig.shape(0, 0), "V(0.500 c, 0.250 b, 0.250 a)");
    assert_eq!(rig.focused().as_deref(), Some("a"));
    assert_eq!(rig.requests(), Vec::<String>::new());
}

#[gpui::test]
fn pin_dropping_a_pane_on_an_edge_moves_it_beside_the_target(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_dropping_a_pane_on_an_edge_moves_it_beside_the_target) {
        return;
    }
    let mut rig = Rig::mount(cx);
    three_panes(&mut rig);
    drag_pane_over(&mut rig, "a", 877., 50.);
    release_pane(&mut rig, 877., 50.);
    assert_eq!(rig.shape(0, 0), "V(0.500 b, 0.500 H(0.500 a, 0.500 c))");
    assert_eq!(rig.focused().as_deref(), Some("a"));
    assert_eq!(rig.requests(), Vec::<String>::new());
}

#[gpui::test]
fn pin_a_pane_drop_on_a_zoomed_tab_finds_no_hidden_source_and_changes_nothing(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_pane_drop_on_a_zoomed_tab_finds_no_hidden_source_and_changes_nothing,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    three_panes(&mut rig);
    zoom(&mut rig, "a");
    drag_pane_over(&mut rig, "b", 500., 300.);
    release_pane(&mut rig, 500., 300.);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.250 b, 0.250 c)");
    assert_eq!(rig.requests(), Vec::<String>::new());
}

#[gpui::test]
fn pin_a_pane_drag_previews_every_zone_without_changing_the_layout(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_pane_drag_previews_every_zone_without_changing_the_layout) {
        return;
    }
    let mut rig = Rig::mount(cx);
    three_panes(&mut rig);
    let revision = rig.act(|app, _, _| app.layout_model_revision());
    for (x, y) in [
        (877., 300.),
        (877., 50.),
        (770., 300.),
        (990., 300.),
        (877., 590.),
    ] {
        drag_pane_over(&mut rig, "a", x, y);
        assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.250 b, 0.250 c)");
    }
    assert_eq!(rig.act(|app, _, _| app.layout_model_revision()), revision);
    assert_eq!(rig.requests(), Vec::<String>::new());
    release_pane(&mut rig, 877., 590.);
    assert_eq!(rig.shape(0, 0), "V(0.500 b, 0.500 H(0.500 c, 0.500 a))");
}

#[gpui::test]
fn pin_a_pane_released_over_itself_or_outside_the_grid_changes_nothing(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_a_pane_released_over_itself_or_outside_the_grid_changes_nothing,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    three_panes(&mut rig);
    drag_pane_over(&mut rig, "a", 877., 300.);
    drag_pane_over(&mut rig, "a", 200., 300.);
    release_pane(&mut rig, 200., 300.);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.250 b, 0.250 c)");
    drag_pane_over(&mut rig, "b", 1200., 300.);
    release_pane(&mut rig, 1200., 300.);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.250 b, 0.250 c)");
    assert_eq!(rig.requests(), Vec::<String>::new());
}

#[gpui::test]
fn pin_dropping_a_surface_joins_the_target_pane_or_splits_it(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_dropping_a_surface_joins_the_target_pane_or_splits_it) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    rig.emit("b", PaneEvent::NewTab);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b+c*)");
    rig.requests();
    let source = rig.pane_id("b");
    let surface = rig.drag_surface_id("c");
    rig.emit(
        "a",
        PaneEvent::DropSurfaceMove {
            source_pane_id: source,
            surface_id: surface,
            edge: None,
        },
    );
    assert_eq!(rig.shape(0, 0), "V(0.500 a+c*, 0.500 b)");
    assert_eq!(rig.focused().as_deref(), Some("c"));
    let source = rig.pane_id("a");
    let surface = rig.drag_surface_id("c");
    rig.emit(
        "b",
        PaneEvent::DropSurfaceMove {
            source_pane_id: source,
            surface_id: surface,
            edge: Some(DropEdge::Down),
        },
    );
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 H(0.500 b, 0.500 c))");
    assert_eq!(rig.focused().as_deref(), Some("c"));
    assert_eq!(rig.requests(), Vec::<String>::new());
}

fn centre_of(rig: &mut Rig, drawn: &'static str) -> gpui::Point<gpui::Pixels> {
    let bounds = rig.cx.debug_bounds(drawn);
    bounds
        .unwrap_or_else(|| panic!("{drawn} is drawn"))
        .center()
}

pub(super) fn hold_over(rig: &mut Rig, from: &'static str, to: &'static str) {
    let (start, end) = (centre_of(rig, from), centre_of(rig, to));
    let (button, none) = (gpui::MouseButton::Left, gpui::Modifiers::default());
    rig.cx.simulate_mouse_down(start, button, none);
    let nudged = gpui::point(start.x + gpui::px(6.), start.y);
    rig.cx.simulate_mouse_move(nudged, button, none);
    rig.cx.simulate_mouse_move(end, button, none);
    rig.cx.run_until_parked_with_frame();
}

pub(super) fn release_over(rig: &mut Rig, to: &'static str) {
    let end = centre_of(rig, to);
    let none = gpui::Modifiers::default();
    rig.cx.simulate_mouse_up(end, gpui::MouseButton::Left, none);
    rig.act(|_, _, _| {});
}

fn sidebar_drag_rows(rig: &mut Rig, index: usize) -> (&'static str, &'static str) {
    let drag = tab_drag(rig, index, 0);
    (
        Box::leak(format!("ws-heading-{}", drag.workspace_id).into_boxed_str()),
        Box::leak(format!("tab-row-{}", drag.tab_id).into_boxed_str()),
    )
}

#[gpui::test]
fn sidebar_workspace_drag_crosses_the_whole_group_before_release(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(sidebar_workspace_drag_crosses_the_whole_group_before_release) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    rig.workspace("alpha");
    rig.workspace("beta");
    let (alpha, first) = sidebar_drag_rows(&mut rig, 0);
    let (beta, _) = sidebar_drag_rows(&mut rig, 1);
    let start = centre_of(&mut rig, alpha);
    let child = centre_of(&mut rig, first);
    let end = centre_of(&mut rig, beta);
    hold_over(&mut rig, alpha, beta);
    rig.act(|_, window, _| window.refresh());
    assert_eq!(centre_of(&mut rig, alpha), end);
    assert_eq!(centre_of(&mut rig, first), child + (end - start));
    assert!(rig.cx.debug_bounds("sidebar-workspace-marker").is_none());
    assert_eq!(rig.workspaces(), ["alpha", "*beta"]);
    rig.cx
        .simulate_mouse_up(end, gpui::MouseButton::Left, gpui::Modifiers::none());
    rig.act(|_, window, _| window.refresh());
    assert_eq!(rig.workspaces(), ["*beta", "alpha"]);
}

#[gpui::test]
fn slow_sidebar_tab_drag_tracks_the_pointer_and_commits_on_release(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(slow_sidebar_tab_drag_tracks_the_pointer_and_commits_on_release) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    rig.workspace("alpha");
    open_tab(&mut rig, 0);
    let (_, first) = sidebar_drag_rows(&mut rig, 0);
    let start = centre_of(&mut rig, first);
    let button = gpui::MouseButton::Left;
    let none = gpui::Modifiers::none();
    rig.cx.simulate_mouse_down(start, button, none);
    let mut pointer = start;
    for dy in [4., 5., 8., 11., 12., 13., 17., 18., 19., 20., 21.] {
        pointer.y = start.y + gpui::px(dy);
        rig.cx.simulate_mouse_move(pointer, button, none);
        rig.act(|_, window, _| window.refresh());
        if dy > 4. {
            assert_eq!(centre_of(&mut rig, first), pointer);
        }
    }
    assert_eq!(rig.tabs(0), ["=a", "*=b"]);
    rig.cx.simulate_mouse_up(pointer, button, none);
    rig.act(|_, window, _| window.refresh());
    assert_eq!(rig.tabs(0), ["*=b", "=a"]);
}

#[gpui::test]
fn sidebar_tab_drag_opens_a_row_in_the_other_workspace(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(sidebar_tab_drag_opens_a_row_in_the_other_workspace) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    rig.workspace("alpha");
    rig.workspace("beta");
    let (alpha, first) = sidebar_drag_rows(&mut rig, 0);
    let (_, second) = sidebar_drag_rows(&mut rig, 1);
    let height = rig.cx.debug_bounds(second).expect("source").size.height;
    let top = rig.cx.debug_bounds(first).expect("destination").top();
    hold_over(&mut rig, second, alpha);
    assert!(rig.act(|_, _, cx| cx.has_active_drag()));
    rig.act(|_, window, _| window.refresh());
    assert_eq!(
        rig.cx.debug_bounds(first).expect("shifted tab").top(),
        top + height
    );
    assert_eq!(rig.tabs(0), ["*=a"]);
    let id = tab_drag(&mut rig, 1, 0).tab_id;
    let held = rig.cx.debug_bounds(second).expect("held tab").top();
    let released = std::time::Instant::now();
    release_over(&mut rig, alpha);
    let (offset, lifted) =
        rig.act(|app, _, _| app.sidebar_tab_drag.row_offset(id, false, released));
    assert_eq!(top + gpui::px(offset), held);
    assert!(lifted);
    assert_eq!(rig.tabs(0), ["*=b", "=a"]);
    assert_eq!(rig.tabs(1), ["*=empty"]);
    rig.act(|_, window, _| window.refresh());
    assert!(rig.cx.debug_bounds("sidebar-tab-gap").is_none());
}

fn drag_tab_onto_tab(rig: &mut Rig, from: &'static str, to: &'static str) {
    hold_over(rig, from, to);
    release_over(rig, to);
}

fn landing_line_is_drawn(rig: &mut Rig) -> bool {
    rig.act(|_, window, _| window.refresh());
    rig.cx.run_until_parked_with_frame();
    rig.cx.debug_bounds("tab-landing-line").is_some()
}

fn close_tab(rig: &mut Rig, name: &str) {
    let closing = rig.terminal(name);
    rig.emit(name, PaneEvent::CloseSurfaceRequested(closing));
}

#[gpui::test]
fn the_landing_line_leaves_with_the_drag_however_it_ends(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(the_landing_line_leaves_with_the_drag_however_it_ends) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    rig.workspace("alpha");
    rig.focus("a");
    for _ in 0..3 {
        rig.emit("a", PaneEvent::NewTab);
    }
    let none = gpui::Modifiers::default();
    for ending in ["escape", "elsewhere", "outside"] {
        hold_over(&mut rig, "pane-tab-0", "pane-tab-2");
        assert!(landing_line_is_drawn(&mut rig), "{ending}: while dragging");
        let mut end = centre_of(&mut rig, "pane-tab-2");
        match ending {
            "escape" => rig.cx.simulate_keystrokes("escape"),
            "elsewhere" => end.y += gpui::px(300.),
            _ => end = gpui::point(gpui::px(-40.), gpui::px(-40.)),
        }
        if ending != "escape" {
            rig.cx.simulate_mouse_up(end, gpui::MouseButton::Left, none);
        }
        assert!(!landing_line_is_drawn(&mut rig), "{ending}: once over");
        rig.cx.simulate_mouse_up(end, gpui::MouseButton::Left, none);
        rig.cx.simulate_mouse_move(end, None, none);
        assert!(!landing_line_is_drawn(&mut rig), "{ending}: afterwards");
        assert_eq!(rig.shape(0, 0), "a+b+c+d*", "{ending}");
    }
}

#[gpui::test]
fn a_tab_closed_during_a_drag_leaves_no_line_and_the_release_changes_nothing(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        a_tab_closed_during_a_drag_leaves_no_line_and_the_release_changes_nothing,
    ) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    rig.workspace("alpha");
    rig.focus("a");
    for _ in 0..3 {
        rig.emit("a", PaneEvent::NewTab);
    }
    let none = gpui::Modifiers::default();
    let left = gpui::MouseButton::Left;

    hold_over(&mut rig, "pane-tab-0", "pane-tab-3");
    let end = centre_of(&mut rig, "pane-tab-3");
    assert!(landing_line_is_drawn(&mut rig));
    close_tab(&mut rig, "d");
    assert!(!landing_line_is_drawn(&mut rig), "the target closed");
    rig.cx.simulate_mouse_up(end, left, none);
    rig.act(|_, _, _| {});
    assert_eq!(rig.shape(0, 0), "a+b+c*");

    hold_over(&mut rig, "pane-tab-0", "pane-tab-2");
    assert!(landing_line_is_drawn(&mut rig));
    close_tab(&mut rig, "a");
    let end = centre_of(&mut rig, "pane-tab-1");
    rig.cx.simulate_mouse_move(end, left, none);
    assert!(!landing_line_is_drawn(&mut rig), "the dragged tab closed");
    rig.cx.simulate_mouse_up(end, left, none);
    rig.act(|_, _, _| {});
    assert_eq!(rig.shape(0, 0), "b+c*");
}

#[gpui::test]
fn a_tab_hidden_by_a_floating_window_shows_no_landing_line(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(a_tab_hidden_by_a_floating_window_shows_no_landing_line) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    for _ in 0..3 {
        rig.emit("a", PaneEvent::NewTab);
    }
    hold_over(&mut rig, "pane-tab-3", "pane-tab-1");
    assert!(landing_line_is_drawn(&mut rig));
    let floated = rig.pane("b");
    rig.act(|app, _, cx| app.toggle_floating_pane(&floated, cx));
    rig.act(|app, _, cx| {
        let layer = app.layout.model().state().workspaces[0].tabs[0].floating[0].id;
        let bounds = paneflow_layout::Bounds {
            x: 0.,
            y: 0.,
            width: 0.9,
            height: 0.9,
        };
        app.apply_layout_op(paneflow_layout::Op::PlaceLayer { layer, bounds }, cx)
            .expect("the window is placed over the tabs");
    });
    std::thread::sleep(std::time::Duration::from_millis(250));
    assert!(!landing_line_is_drawn(&mut rig));
    let hidden = centre_of(&mut rig, "pane-tab-1");
    let none = gpui::Modifiers::default();
    rig.cx
        .simulate_mouse_move(hidden, gpui::MouseButton::Left, none);
    assert!(!landing_line_is_drawn(&mut rig));
}

#[gpui::test]
fn a_tab_hidden_under_the_bar_buttons_leaves_the_drop_to_the_pane(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(a_tab_hidden_under_the_bar_buttons_leaves_the_drop_to_the_pane) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    rig.cx
        .simulate_resize(gpui::size(gpui::px(900.), gpui::px(600.)));
    rig.workspace("alpha");
    rig.focus("a");
    for _ in 0..8 {
        rig.emit("a", PaneEvent::NewTab);
    }
    let group = rig.pane("a");
    rig.act(|_, _, cx| group.update(cx, |group, cx| group.activate_surface(0, cx)));
    rig.act(|_, window, _| window.refresh());
    rig.act(|_, window, _| window.refresh());
    let bar = rig.cx.debug_bounds("pane-tab-bar").expect("the bar");
    let beside_the_tabs = gpui::point(bar.right() - gpui::px(12.), bar.center().y);
    let hidden = [
        "pane-tab-3",
        "pane-tab-4",
        "pane-tab-5",
        "pane-tab-6",
        "pane-tab-7",
        "pane-tab-8",
    ]
    .into_iter()
    .any(|tab| {
        let bounds = rig.cx.debug_bounds(tab);
        bounds.is_some_and(|bounds| bounds.contains(&beside_the_tabs))
    });
    assert!(hidden, "a tab lies under the buttons of the bar");
    hold_over(&mut rig, "pane-tab-0", "pane-tab-1");
    let none = gpui::Modifiers::default();
    let left = gpui::MouseButton::Left;
    rig.cx.simulate_mouse_move(beside_the_tabs, left, none);
    assert!(!landing_line_is_drawn(&mut rig));
    rig.cx.simulate_mouse_up(beside_the_tabs, left, none);
    rig.act(|_, _, _| {});
    assert_eq!(
        rig.shape(0, 0),
        "V(0.500 b*+c+d+e+f+g+h, 0.500 a)",
        "the buttons of the bar still take the tab as an edge of the pane"
    );
}

#[gpui::test]
fn a_tab_dragged_onto_a_tab_of_its_group_takes_its_place_and_keeps_the_focus(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        a_tab_dragged_onto_a_tab_of_its_group_takes_its_place_and_keeps_the_focus,
    ) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    rig.workspace("alpha");
    rig.focus("a");
    rig.emit("a", PaneEvent::NewTab);
    rig.emit("a", PaneEvent::NewTab);
    assert_eq!(rig.shape(0, 0), "a+b+c*");
    drag_tab_onto_tab(&mut rig, "pane-tab-0", "pane-tab-2");
    assert_eq!(rig.shape(0, 0), "b+c*+a");
    assert_eq!(rig.focused().as_deref(), Some("c"));
    drag_tab_onto_tab(&mut rig, "pane-tab-1", "pane-tab-0");
    assert_eq!(rig.shape(0, 0), "c*+b+a");
    assert_eq!(rig.focused().as_deref(), Some("c"));
    drag_tab_onto_tab(&mut rig, "pane-tab-1", "pane-tab-1");
    assert_eq!(rig.shape(0, 0), "c*+b+a");
}

#[gpui::test]
fn a_tab_dropped_on_a_tab_of_a_floating_window_joins_it(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(a_tab_dropped_on_a_tab_of_a_floating_window_joins_it) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    rig.emit("a", PaneEvent::NewTab);
    rig.focus("b");
    split_v(&mut rig);
    let floated = rig.pane("c");
    rig.act(|app, _, cx| app.toggle_floating_pane(&floated, cx));
    let source_pane_id = rig.pane_id("b");
    let surface_id = rig.drag_surface_id("b");
    rig.emit(
        "c",
        PaneEvent::DropSurfaceOnTab {
            source_pane_id,
            surface_id,
            index: 0,
        },
    );
    assert_eq!(rig.pane("b"), floated);
    assert_ne!(rig.pane("a"), floated);
    assert_eq!(rig.focused().as_deref(), Some("b"));
}

#[gpui::test]
fn a_tab_dropped_on_the_sidebar_leaves_its_group_for_a_tab_of_its_own(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        a_tab_dropped_on_the_sidebar_leaves_its_group_for_a_tab_of_its_own,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    rig.emit("a", PaneEvent::NewTab);
    rig.workspace("beta");
    rig.requests();
    for (name, ws) in [("b", 1), ("b", 0)] {
        let drag = crate::pane_drag::SurfaceDrag {
            pane_id: rig.pane_id(name),
            surface_id: rig.drag_surface_id(name),
            title: "b".into(),
            icon: "icons/terminal.svg".into(),
        };
        rig.act(|app, window, cx| app.move_surface_to_new_tab(&drag, ws, 1, window, cx));
        assert_eq!(rig.focused().as_deref(), Some("b"));
        assert_eq!(rig.requests(), ["assign b"]);
    }
    assert_eq!(rig.tabs(0), ["=a", "*=b"]);
}

#[gpui::test]
fn pin_a_surface_dropped_on_a_full_pane_is_refused_with_the_tab_limit_toast(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_surface_dropped_on_a_full_pane_is_refused_with_the_tab_limit_toast,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    for _ in 1..paneflow_layout::MAX_GROUP_PANES {
        rig.emit("b", PaneEvent::NewTab);
    }
    let full = rig.shape(0, 0);
    rig.toasts();
    let source = rig.pane_id("a");
    let surface = rig.drag_surface_id("a");
    rig.emit(
        "b",
        PaneEvent::DropSurfaceMove {
            source_pane_id: source,
            surface_id: surface,
            edge: None,
        },
    );
    assert_eq!(rig.shape(0, 0), full);
    assert_eq!(
        rig.toasts(),
        [format!(
            "Maximum tab count reached ({})",
            paneflow_layout::MAX_GROUP_PANES
        )]
    );
}

#[gpui::test]
fn pin_a_surface_drop_on_a_zoomed_tab_is_refused(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_surface_drop_on_a_zoomed_tab_is_refused) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    rig.emit("a", PaneEvent::NewTab);
    zoom(&mut rig, "c");
    rig.requests();
    let source = rig.pane_id("c");
    let surface = rig.drag_surface_id("c");
    rig.emit(
        "b",
        PaneEvent::DropSurfaceMove {
            source_pane_id: source,
            surface_id: surface,
            edge: None,
        },
    );
    assert_eq!(rig.shape(0, 0), "V(0.500 a+c*, 0.500 b)");
    assert_eq!(rig.requests(), Vec::<String>::new());
}

#[gpui::test]
fn pin_moving_a_pane_to_a_new_tab_leaves_zoom_and_rehomes_across_workspaces(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_moving_a_pane_to_a_new_tab_leaves_zoom_and_rehomes_across_workspaces,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    three_panes(&mut rig);
    zoom(&mut rig, "a");
    let pane = rig.pane_id("c");
    rig.act(|app, window, cx| app.move_pane_to_new_tab(pane, 0, 1, window, cx));
    assert_eq!(rig.tabs(0), ["=V(0.625 a, 0.375 b)", "*=c"]);
    assert_eq!(rig.focused().as_deref(), Some("c"));
    assert_eq!(rig.requests(), ["assign c"]);
    rig.workspace("beta");
    rig.requests();
    let pane = rig.pane_id("b");
    rig.act(|app, window, cx| app.move_pane_to_new_tab(pane, 1, 1, window, cx));
    assert_eq!(rig.tabs(0), ["=a", "*=c"]);
    assert_eq!(rig.tabs(1), ["=d", "*=b"]);
    assert_eq!(rig.requests(), ["assign b"]);
    let only = rig.pane_id("c");
    rig.act(|app, window, cx| app.move_pane_to_new_tab(only, 0, 0, window, cx));
    assert_eq!(rig.tabs(0), ["=a", "*=c"]);
}

#[gpui::test]
fn pin_moving_a_tab_to_another_workspace_rehomes_and_shows_it(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_moving_a_tab_to_another_workspace_rehomes_and_shows_it) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    open_tab(&mut rig, 0);
    rig.workspace("beta");
    rig.requests();
    let drag = tab_drag(&mut rig, 0, 1);
    rig.act(|app, window, cx| app.move_tab_to_workspace(&drag, 1, 0, window, cx));
    assert_eq!(rig.tabs(0), ["*=a"]);
    assert_eq!(rig.tabs(1), ["*=b", "=c"]);
    assert_eq!(rig.workspaces(), ["alpha", "*beta"]);
    assert_eq!(rig.focused().as_deref(), Some("b"));
    assert_eq!(rig.requests(), ["assign b"]);
}

#[gpui::test]
fn pin_moving_the_last_tab_out_leaves_an_empty_workspace(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_moving_the_last_tab_out_leaves_an_empty_workspace) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.workspace("beta");
    rig.requests();
    let drag = tab_drag(&mut rig, 0, 0);
    rig.act(|app, window, cx| app.move_tab_to_workspace(&drag, 1, 1, window, cx));
    assert_eq!(rig.tabs(0), ["*=empty"]);
    assert_eq!(rig.tabs(1), ["=b", "*=a"]);
    assert_eq!(rig.requests(), ["assign a"]);
}

#[gpui::test]
fn pin_reordering_tabs_moves_within_the_strip_and_ignores_an_index_past_the_end(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_reordering_tabs_moves_within_the_strip_and_ignores_an_index_past_the_end,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    open_tab(&mut rig, 0);
    open_tab(&mut rig, 0);
    rig.requests();
    let drag = tab_drag(&mut rig, 0, 0);
    rig.act(|app, _, cx| app.reorder_workspace_tab(&drag, 0, 9, cx));
    assert_eq!(rig.tabs(0), ["=a", "=b", "*=c"]);
    rig.act(|app, _, cx| app.reorder_workspace_tab(&drag, 0, 3, cx));
    assert_eq!(rig.tabs(0), ["=b", "*=c", "=a"]);
    let drag = tab_drag(&mut rig, 0, 2);
    rig.act(|app, _, cx| app.reorder_workspace_tab(&drag, 0, 0, cx));
    assert_eq!(rig.tabs(0), ["=a", "=b", "*=c"]);
    assert_eq!(rig.focused().as_deref(), Some("c"));
    assert_eq!(rig.requests(), Vec::<String>::new());
}

#[gpui::test]
fn pin_reordering_workspaces_keeps_the_shown_one_and_clamps_past_the_end(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_reordering_workspaces_keeps_the_shown_one_and_clamps_past_the_end,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.workspace("beta");
    rig.workspace("gamma");
    rig.focus("c");
    rig.requests();
    let alpha = rig.act(|app, _, _| app.workspaces[0].id);
    rig.act(|app, _, cx| app.reorder_workspace(alpha, 2, cx));
    assert_eq!(rig.workspaces(), ["beta", "*gamma", "alpha"]);
    let beta = rig.act(|app, _, _| app.workspaces[0].id);
    rig.act(|app, _, cx| app.reorder_workspace(beta, 9, cx));
    assert_eq!(rig.workspaces(), ["*gamma", "alpha", "beta"]);
    assert_eq!(rig.focused().as_deref(), Some("c"));
    assert_eq!(rig.requests(), Vec::<String>::new());
}

#[gpui::test]
fn pin_equalize_evens_the_ratios_and_is_a_no_op_while_zoomed(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_equalize_evens_the_ratios_and_is_a_no_op_while_zoomed) {
        return;
    }
    let mut rig = Rig::mount(cx);
    three_panes(&mut rig);
    zoom(&mut rig, "b");
    rig.act(|app, window, cx| app.handle_split_equalize(&SplitEqualize, window, cx));
    rig.act(|app, window, cx| app.handle_toggle_zoom(&ToggleZoom, window, cx));
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.250 b, 0.250 c)");
    rig.act(|app, window, cx| app.handle_split_equalize(&SplitEqualize, window, cx));
    assert_eq!(rig.shape(0, 0), "V(0.333 a, 0.333 b, 0.333 c)");
    assert_eq!(rig.focused().as_deref(), Some("b"));
    assert_eq!(rig.requests(), Vec::<String>::new());
}

#[gpui::test]
fn pin_each_preset_rebuilds_the_tree_and_focuses_as_today(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_each_preset_rebuilds_the_tree_and_focuses_as_today) {
        return;
    }
    let mut rig = Rig::mount(cx);
    three_panes(&mut rig);
    rig.act(|app, window, cx| app.handle_layout_even_v(&LayoutEvenVertical, window, cx));
    assert_eq!(rig.shape(0, 0), "H(0.333 a, 0.333 b, 0.333 c)");
    assert_eq!(rig.focused().as_deref(), Some("a"));
    rig.act(|app, window, cx| app.handle_layout_tiled(&LayoutTiled, window, cx));
    assert_eq!(rig.shape(0, 0), "H(0.500 V(0.500 a, 0.500 b), 0.500 c)");
    assert_eq!(rig.focused().as_deref(), Some("a"));
    rig.focus("c");
    rig.act(|app, window, cx| app.handle_layout_main_v(&LayoutMainVertical, window, cx));
    assert_eq!(rig.shape(0, 0), "V(0.500 c, 0.500 H(0.500 a, 0.500 b))");
    assert_eq!(rig.focused().as_deref(), Some("c"));
    rig.act(|app, window, cx| app.handle_layout_even_h(&LayoutEvenHorizontal, window, cx));
    assert_eq!(rig.shape(0, 0), "V(0.333 c, 0.333 a, 0.333 b)");
    assert_eq!(rig.focused().as_deref(), Some("c"));
    assert_eq!(rig.requests(), Vec::<String>::new());
}

#[gpui::test]
fn pin_a_preset_on_a_zoomed_tab_leaves_zoom_first(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_preset_on_a_zoomed_tab_leaves_zoom_first) {
        return;
    }
    let mut rig = Rig::mount(cx);
    three_panes(&mut rig);
    zoom(&mut rig, "b");
    rig.act(|app, window, cx| app.handle_layout_even_v(&LayoutEvenVertical, window, cx));
    assert_eq!(rig.shape(0, 0), "H(0.333 a, 0.333 b, 0.333 c)");
    let zoomed = rig.act(|app, _, _| app.workspaces[0].is_zoomed());
    assert!(!zoomed);
}

#[gpui::test]
fn pin_zoom_shows_one_pane_keeps_the_saved_tree_and_needs_two_panes(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_zoom_shows_one_pane_keeps_the_saved_tree_and_needs_two_panes)
    {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    zoom(&mut rig, "a");
    let zoomed = rig.act(|app, _, _| app.workspaces[0].is_zoomed());
    assert!(!zoomed);
    split_v(&mut rig);
    rig.requests();
    zoom(&mut rig, "a");
    let zoomed = rig.act(|app, _, _| app.workspaces[0].is_zoomed());
    assert!(zoomed);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
    assert_eq!(rig.focused().as_deref(), Some("a"));
    rig.act(|app, window, cx| app.handle_toggle_zoom(&ToggleZoom, window, cx));
    let zoomed = rig.act(|app, _, _| app.workspaces[0].is_zoomed());
    assert!(!zoomed);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
    assert_eq!(rig.requests(), Vec::<String>::new());
}

fn wait_for_typed(rig: &mut Rig, name: &str, expected: &str) {
    let terminal = rig.terminal(name);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let queued = rig
            .cx
            .read(|cx| terminal.read(cx).terminal.queued_input_text());
        if queued.contains(expected) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{expected:?} was never typed into {name}: {queued:?}"
        );
        rig.cx.run_until_parked_with_frame();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[gpui::test]
fn pin_a_template_closes_the_tab_it_replaces_and_is_refused_while_zoomed(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_a_template_closes_the_tab_it_replaces_and_is_refused_while_zoomed,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    rig.requests();
    let params = json!({"layout": "even_v", "panes": [{"label": "one"}, {"label": "two"}]});
    zoom(&mut rig, "a");
    let refused =
        rig.act(|app, _, cx| app.launch_workspace_params_in_open_workspace(&params, 0, cx));
    assert_eq!(
        refused,
        Err("unzoom the project before running the template here".to_string())
    );
    rig.act(|app, window, cx| app.handle_toggle_zoom(&ToggleZoom, window, cx));
    let launched =
        rig.act(|app, _, cx| app.launch_workspace_params_in_open_workspace(&params, 0, cx));
    assert_eq!(launched, Ok(()));
    assert_eq!(rig.tabs(0).len(), 1);
    assert_eq!(rig.shape(0, 0), "H(0.500 c, 0.500 d)");
    assert_eq!(rig.focused().as_deref(), Some("c"));
    assert_eq!(rig.requests(), ["create c", "create d", "hold a", "hold b"]);
    assert!(
        rig.toasts()
            .iter()
            .any(|toast| toast.starts_with("Tab closed")),
        "{:?}",
        rig.toasts()
    );
    rig.expire_holds();
    assert_eq!(rig.requests(), ["stop a", "stop b"]);
}

#[gpui::test]
fn pin_a_template_launched_from_settings_opens_its_own_workspace_beside_the_project(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_template_launched_from_settings_opens_its_own_workspace_beside_the_project,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    rig.requests();
    let project = tempfile::tempdir().expect("a project folder");
    let cwd = project.path().to_string_lossy().into_owned();
    let template: paneflow_config::schema::CommandDefinition = serde_json::from_value(json!({
        "name": "qa-tpl",
        "workspace": {"name": "qa-space", "cwd": cwd, "layout_preset": "even_v",
            "layout": {"type": "split", "direction": "horizontal", "children": [
                {"type": "pane", "surfaces": [{"name": "t-one"}]},
                {"type": "pane", "surfaces": [{"name": "t-two"}]}]}}
    }))
    .expect("a template");
    rig.act(|app, window, cx| {
        app.workspaces[0].cwd.clone_from(&cwd);
        app.cached_config.commands = vec![template];
        app.launch_workspace_template(0, window, cx);
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while rig.act(|app, _, _| app.workspaces.len()) < 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "the template never opened a workspace"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(rig.workspaces(), ["alpha", "*qa-space"]);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
    assert_eq!(rig.tabs(1), ["*=H(0.500 c, 0.500 d)"]);
    assert_eq!(rig.requests(), ["create c", "create d"]);
}

#[gpui::test]
fn pin_a_shell_command_of_the_config_joins_the_palette_and_runs_in_a_new_tab(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_shell_command_of_the_config_joins_the_palette_and_runs_in_a_new_tab,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    rig.requests();
    let command: paneflow_config::schema::CommandDefinition = serde_json::from_value(json!({
        "name": "qa-run",
        "description": "QA simple command",
        "keywords": ["smoke"],
        "command": "echo qa-command-ran"
    }))
    .expect("a shell command");
    rig.act(|app, window, cx| {
        app.cached_config.commands = vec![command];
        app.open_command_palette(window, cx);
        app.command_palette_filter("qa-", cx);
    });
    let listed = rig.act(|app, _, cx| app.command_palette_entries(cx));
    assert_eq!(
        listed,
        [("qa-run".to_string(), Some("QA simple command".to_string()))]
    );
    rig.act(|app, _, cx| app.command_palette_filter("smoke", cx));
    let by_keyword = rig.act(|app, _, cx| app.command_palette_entries(cx));
    assert!(
        by_keyword.iter().any(|(label, _)| label == "qa-run"),
        "{by_keyword:?}"
    );
    rig.act(|app, window, cx| app.command_palette_choose("qa-run", window, cx));
    assert!(!rig.act(|app, _, _| app.command_palette_is_open()));
    assert_eq!(rig.tabs(0), ["=a", "*=b"]);
    assert_eq!(rig.focused().as_deref(), Some("b"));
    assert_eq!(rig.requests(), ["create b"]);
    wait_for_typed(&mut rig, "b", "echo qa-command-ran\r");
}

fn launch_workspace_up(rig: &mut Rig, params: Value) -> Result<usize, String> {
    let launched = rig.act(|app, _, cx| app.launch_workspace_up_for_user(&params, cx))?;
    let slot: Rc<RefCell<Option<Result<usize, String>>>> = Rc::default();
    let sink = slot.clone();
    rig.cx
        .update(|_, cx| cx.spawn(async move |_| *sink.borrow_mut() = Some(launched.await)))
        .detach();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while slot.borrow().is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "the workspace launch never finished"
        );
        rig.cx.run_until_parked_with_frame();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    rig.cx.run_until_parked_with_frame();
    let outcome = slot.borrow_mut().take().expect("the launch finished");
    rig.act(|_, _, _| ());
    outcome
}

#[gpui::test]
fn pin_workspace_up_with_an_invalid_pane_in_the_middle_creates_nothing(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_workspace_up_with_an_invalid_pane_in_the_middle_creates_nothing,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.requests();
    let missing = std::env::temp_dir().join("paneflow-layout-pin-missing-dir");
    let refused = launch_workspace_up(
        &mut rig,
        json!({"name": "delta", "panes": [{"label": "one"}, {"cwd": missing}, {"label": "three"}]}),
    )
    .expect_err("a missing pane folder refuses the whole launch");
    assert!(refused.starts_with("pane 1: "), "{refused}");
    assert_eq!(rig.workspaces(), ["*alpha"]);
    assert_eq!(rig.requests(), Vec::<String>::new());
    launch_workspace_up(
        &mut rig,
        json!({"name": "delta", "panes": [{"label": "one"}, {"label": "two"}]}),
    )
    .expect("the launch opens its workspace");
    assert_eq!(rig.workspaces(), ["alpha", "*delta"]);
    assert_eq!(rig.tabs(1), ["*=V(0.500 b, 0.500 c)"]);
    assert_eq!(rig.requests(), ["create b", "create c"]);
}

#[gpui::test]
fn pin_a_divider_drag_moves_only_the_view_and_applies_one_op_when_released(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_divider_drag_moves_only_the_view_and_applies_one_op_when_released,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    three_panes(&mut rig);
    let before = rig.revision();
    let split = rig.drag_divider(&[], 0.4, 0.35);
    assert_eq!(rig.shape(0, 0), "V(0.400 a, 0.350 b, 0.250 c)");
    assert_eq!(rig.model_shape(), "V(0.500 a, 0.250 b, 0.250 c)");
    rig.act(|app, _, cx| app.adopt_layout(cx));
    assert_eq!(rig.model_shape(), "V(0.500 a, 0.250 b, 0.250 c)");
    assert_eq!(rig.revision(), before);
    rig.release_divider(split);
    assert_eq!(rig.revision(), before + 1);
    assert_eq!(rig.model_shape(), "V(0.400 a, 0.350 b, 0.250 c)");
    assert_eq!(rig.shape(0, 0), "V(0.400 a, 0.350 b, 0.250 c)");
    assert_eq!(rig.requests(), Vec::<String>::new());
}

#[gpui::test]
fn pin_two_nested_dividers_each_apply_their_own_op(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_two_nested_dividers_each_apply_their_own_op) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    split_v(&mut rig);
    rig.focus("b");
    rig.act(|app, window, cx| app.handle_split_h(&SplitHorizontally, window, cx));
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 H(0.500 b, 0.500 c))");
    let before = rig.revision();
    let outer = rig.drag_divider(&[], 0.6, 0.4);
    rig.release_divider(outer);
    assert_eq!(rig.revision(), before + 1);
    assert_eq!(rig.model_shape(), "V(0.600 a, 0.400 H(0.500 b, 0.500 c))");
    let inner = rig.drag_divider(&[1], 0.3, 0.7);
    assert_ne!(inner, outer);
    rig.release_divider(inner);
    assert_eq!(rig.revision(), before + 2);
    assert_eq!(rig.model_shape(), "V(0.600 a, 0.400 H(0.300 b, 0.700 c))");
    assert_eq!(rig.shape(0, 0), "V(0.600 a, 0.400 H(0.300 b, 0.700 c))");
}

#[gpui::test]
fn pin_a_cancelled_divider_drag_applies_no_op_and_returns_to_the_model_ratio(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_cancelled_divider_drag_applies_no_op_and_returns_to_the_model_ratio,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    three_panes(&mut rig);
    let before = rig.revision();
    rig.drag_divider(&[], 0.4, 0.35);
    rig.act(|app, _, cx| app.cancel_divider_drags(cx));
    assert_eq!(rig.revision(), before);
    assert_eq!(rig.model_shape(), "V(0.500 a, 0.250 b, 0.250 c)");
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.250 b, 0.250 c)");
}

#[gpui::test]
fn pin_closing_a_tab_to_stop_its_sessions_stops_them_and_holds_nothing(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_closing_a_tab_to_stop_its_sessions_stops_them_and_holds_nothing,
    ) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    open_tab(&mut rig, 0);
    rig.requests();
    rig.act(|app, window, cx| {
        app.perform_close(
            crate::app::close_policy::CloseTarget::Tab {
                ws_idx: 0,
                tab_idx: 1,
            },
            crate::app::close_policy::CloseIntent::Stop,
            Some(window),
            cx,
        );
    });
    assert_eq!(rig.tabs(0), ["*=a"]);
    assert_eq!(rig.requests(), vec!["stop b".to_string()]);
}
