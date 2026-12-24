use std::cell::RefCell;
use std::rc::Rc;

use gpui::TestAppContext;
use paneflow_config::schema::TerminalSurfaceProfile;
use serde_json::{Value, json};

use super::Rig;
use crate::agent_sessions::SessionAgent;
use crate::app::drag::TabDrag;
use crate::app::workspace_ops::SurfaceLaunch;
use crate::layout::PaneDensity;
use crate::pane::PaneEvent;
use crate::pane_drag::DropEdge;
use crate::{
    LayoutEvenHorizontal, LayoutEvenVertical, LayoutMainVertical, LayoutTiled, SplitEqualize,
    SplitHorizontally, SplitVertically, ToggleZoom,
};

fn split_v(rig: &mut Rig<'_>) {
    rig.act(|app, window, cx| app.handle_split_v(&SplitVertically, window, cx));
}

fn three_panes(rig: &mut Rig<'_>) {
    rig.workspace("alpha");
    rig.focus("a");
    split_v(rig);
    split_v(rig);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.250 b, 0.250 c)");
    rig.requests();
}

fn open_tab(rig: &mut Rig<'_>, ws: usize) {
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

fn tab_drag(rig: &mut Rig<'_>, ws: usize, tab: usize) -> TabDrag {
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

fn drag_pane_over(rig: &mut Rig<'_>, source: &str, x: f32, y: f32) {
    let source = rig.pane_id(source);
    let pointer = gpui::point(gpui::px(x), gpui::px(y));
    rig.act(|app, _, cx| {
        app.pane_drag_moved(source, pointer, grid(), PaneDensity::COMFORTABLE, cx);
    });
}

fn release_pane(rig: &mut Rig<'_>, x: f32, y: f32) {
    let pointer = gpui::point(gpui::px(x), gpui::px(y));
    rig.act(|app, _, cx| app.pane_drag_released(pointer, PaneDensity::COMFORTABLE, cx));
}

fn zoom(rig: &mut Rig<'_>, name: &str) {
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
fn pin_dropping_an_agent_session_splits_at_the_edge_or_opens_a_tab(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_dropping_an_agent_session_splits_at_the_edge_or_opens_a_tab) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.requests();
    let agent = SessionAgent::all().next().expect("an agent with sessions");
    rig.emit(
        "a",
        PaneEvent::DropSessionSplit {
            edge: Some(DropEdge::Right),
            agent,
            session_id: "abc123".into(),
            cwd: String::new(),
        },
    );
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
    assert_eq!(rig.focused().as_deref(), Some("b"));
    rig.emit(
        "a",
        PaneEvent::DropSessionSplit {
            edge: None,
            agent,
            session_id: "abc124".into(),
            cwd: String::new(),
        },
    );
    assert_eq!(rig.tabs(0).len(), 2);
    assert_eq!(rig.focused().as_deref(), Some("c"));
    assert_eq!(rig.requests(), ["create b", "create c"]);
    zoom(&mut rig, "c");
    rig.act(|app, window, cx| app.select_workspace_tab(0, 0, window, cx));
    zoom(&mut rig, "a");
    rig.requests();
    rig.emit(
        "a",
        PaneEvent::DropSessionSplit {
            edge: Some(DropEdge::Left),
            agent,
            session_id: "abc125".into(),
            cwd: String::new(),
        },
    );
    assert_eq!(rig.toasts(), ["Unzoom before splitting panes"]);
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

fn wait_for_typed(rig: &mut Rig<'_>, name: &str, expected: &str) {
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
        rig.cx.run_until_parked();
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

fn launch_workspace_up(rig: &mut Rig<'_>, params: Value) -> Result<usize, String> {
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
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    rig.cx.run_until_parked();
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
