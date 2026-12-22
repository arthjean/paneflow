#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use common::{Fixture, effects, session};
use paneflow_layout::{
    Applied, Direction, Edge, Event, MAX_PANES, NewNode, Node, Op, OpError, PaneId, SurfaceId,
    WorkspaceId,
};

fn detach(fx: &mut Fixture, pane: PaneId) -> Result<Applied, OpError> {
    fx.try_apply(Op::DetachPane { pane })
}

fn detached(fx: &Fixture, ws: usize) -> Vec<PaneId> {
    fx.model.state().workspaces[ws]
        .detached
        .iter()
        .map(|pane| pane.id)
        .collect()
}

fn detached_surfaces(fx: &Fixture, pane: PaneId) -> (Vec<SurfaceId>, usize) {
    let pane = fx.model.state().pane(pane).expect("the detached pane");
    (
        pane.surfaces.iter().map(|surface| surface.id).collect(),
        pane.active,
    )
}

fn tab_of(fx: &Fixture, pane: PaneId) -> Option<Option<usize>> {
    fx.model
        .state()
        .find_pane(pane)
        .map(|location| location.tab_index())
}

fn surface_tab(fx: &Fixture, surface: SurfaceId) -> Option<Option<usize>> {
    fx.model
        .state()
        .find_surface(surface)
        .map(|at| at.tab_index)
}

fn placed(fx: &Fixture, ws: usize) -> Vec<PaneId> {
    fx.model.state().workspaces[ws]
        .tabs
        .iter()
        .filter_map(|tab| tab.root.as_ref())
        .flat_map(Node::pane_ids)
        .collect()
}

fn pane_events(applied: &Applied) -> Vec<&'static str> {
    applied
        .events
        .iter()
        .filter(|event| {
            matches!(
                event,
                Event::PaneClosed { .. } | Event::SurfaceClosed { .. } | Event::PaneCreated { .. }
            )
        })
        .map(Event::kind)
        .collect()
}

fn two_panes(fx: &mut Fixture) -> (WorkspaceId, PaneId, PaneId) {
    let ws = fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    (ws, fx.pane_id("a"), fx.pane_id("b"))
}

#[test]
fn detaching_removes_the_leaf_keeps_every_surface_and_hands_focus_to_a_neighbor() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    let target = fx.pane_id("a");
    let pane = fx.pane(&["b1", "b2", "b3"]);
    fx.apply(Op::Split {
        target,
        direction: Direction::Vertical,
        edge: Edge::After,
        pane,
        focus: true,
    });
    let b = fx.pane_id("b1");
    fx.apply(Op::SelectSurface {
        surface: fx.surface_id("b2"),
    });
    let before = detached_surfaces(&fx, b);
    assert_eq!(fx.focused(0, 0).as_deref(), Some("b2"));

    let applied = detach(&mut fx, b).expect("detach");

    assert_eq!(fx.shape(0, 0), "a");
    assert_eq!(placed(&fx, 0), [target]);
    assert_eq!(detached(&fx, 0), [b]);
    assert_eq!(detached_surfaces(&fx, b), before);
    assert_eq!(before.1, 1);
    assert_eq!(fx.focused(0, 0).as_deref(), Some("a"));
    assert_eq!(applied.focus, Some(target));
    assert!(applied.effects.is_empty(), "{:?}", applied.effects);
    assert!(pane_events(&applied).is_empty(), "{:?}", applied.events);
}

#[test]
fn detaching_the_last_pane_closes_its_tab_but_keeps_the_workspace_without_a_tab() {
    let mut fx = Fixture::new();
    let ws = fx.workspace("alpha", "a");
    let a = fx.pane_id("a");
    let other = fx.tab(ws, "two", "c");
    let c = fx.pane_id("c");

    let applied = detach(&mut fx, c).expect("detach c");
    let state = fx.model.state();
    assert_eq!(state.workspaces[0].tabs.len(), 1);
    assert!(state.tab(other).is_none());
    assert_eq!(state.workspaces[0].active_tab, 0);
    assert!(
        applied
            .events
            .iter()
            .any(|event| matches!(event, Event::TabClosed { tab, .. } if *tab == other))
    );
    assert!(pane_events(&applied).is_empty(), "{:?}", applied.events);

    let applied = detach(&mut fx, a).expect("detach a");
    let state = fx.model.state();
    assert_eq!(state.workspaces.len(), 1);
    assert_eq!(state.workspaces[0].id, ws);
    assert!(state.workspaces[0].tabs.is_empty());
    assert_eq!(detached(&fx, 0), [c, a]);
    assert!(applied.effects.is_empty(), "{:?}", applied.effects);
    let bound = fx.model.state().surface(fx.surface_id("a")).unwrap();
    assert_eq!(bound.session(), Some(&session("a")));
}

#[test]
fn detaching_a_tab_keeps_the_selected_pane_of_the_tab_left_on_screen() {
    let mut fx = Fixture::new();
    let (workspace, _, b) = two_panes(&mut fx);
    let first = fx.model.state().workspaces[0].tabs[0].id;
    fx.tab(workspace, "two", "c");
    fx.apply(Op::SelectTab { tab: first });
    fx.apply(Op::FocusPane { pane: b });
    let c = fx.pane_id("c");
    let hidden = detach(&mut fx, c).expect("detach from an inactive tab");
    assert_eq!(fx.focused(0, 0).as_deref(), Some("b"));
    assert_eq!(hidden.focus, None);

    fx.tab(workspace, "three", "d");
    let d = fx.pane_id("d");
    let shown = detach(&mut fx, d).expect("detach from the active tab");
    assert_eq!(fx.focused(0, 0).as_deref(), Some("b"));
    assert_eq!(shown.focus, Some(b));
}

#[test]
fn a_repeated_detach_changes_neither_the_state_nor_the_revision() {
    let mut fx = Fixture::new();
    let (_, _, b) = two_panes(&mut fx);
    detach(&mut fx, b).expect("first detach");
    let state = fx.model.state().clone();
    let revision = fx.model.revision();

    let again = detach(&mut fx, b).expect("a repeated detach is accepted");

    assert_eq!(fx.model.revision(), revision);
    assert_eq!(again.revision, revision);
    assert!(again.events.is_empty(), "{:?}", again.events);
    assert_eq!(fx.model.state(), &state);
}

#[test]
fn detaching_an_absent_pane_changes_nothing() {
    let mut fx = Fixture::new();
    two_panes(&mut fx);
    let state = fx.model.state().clone();
    let revision = fx.model.revision();

    assert_eq!(
        detach(&mut fx, PaneId(9_999)).map(|_| ()),
        Err(OpError::NotFound)
    );

    assert_eq!(fx.model.state(), &state);
    assert_eq!(fx.model.revision(), revision);
}

#[test]
fn closing_the_last_placed_pane_keeps_the_workspace_and_the_detached_pane() {
    for keep_undo in [false, true] {
        let mut fx = Fixture::new();
        let (ws, a, b) = two_panes(&mut fx);
        detach(&mut fx, a).expect("detach a");

        let applied = fx.apply(Op::ClosePane { pane: b, keep_undo });

        let state = fx.model.state();
        assert_eq!(state.workspaces.len(), 1, "keep_undo {keep_undo}");
        assert_eq!(state.workspaces[0].id, ws);
        assert!(state.workspaces[0].tabs.is_empty());
        assert_eq!(detached(&fx, 0), [a]);
        let expected = if keep_undo { "hold b" } else { "stop b" };
        assert_eq!(effects(&applied, &fx), [expected]);
    }
}

#[test]
fn closing_the_tab_of_the_last_placed_pane_keeps_the_workspace_and_the_detached_pane() {
    for keep_sessions in [false, true] {
        let mut fx = Fixture::new();
        let (ws, a, _) = two_panes(&mut fx);
        detach(&mut fx, a).expect("detach a");
        let tab = fx.tab_id(0, 0);

        let applied = fx.apply(Op::CloseTab { tab, keep_sessions });

        let state = fx.model.state();
        assert_eq!(state.workspaces.len(), 1, "keep_sessions {keep_sessions}");
        assert_eq!(state.workspaces[0].id, ws);
        assert!(state.workspaces[0].tabs.is_empty());
        assert_eq!(detached(&fx, 0), [a]);
        let expected = if keep_sessions { "hold b" } else { "stop b" };
        assert_eq!(effects(&applied, &fx), [expected]);
    }
}

#[test]
fn undoing_a_held_close_brings_back_the_placed_panes_and_leaves_the_detached_one_detached() {
    let mut fx = Fixture::new();
    let (_, a, b) = two_panes(&mut fx);
    detach(&mut fx, a).expect("detach a");
    let tab = fx.tab_id(0, 0);
    fx.apply(Op::CloseTab {
        tab,
        keep_sessions: true,
    });

    let applied = fx.apply(Op::UndoClose { tab: None });

    assert_eq!(effects(&applied, &fx), ["reattach b"]);
    assert_eq!(placed(&fx, 0), [b]);
    assert_eq!(detached(&fx, 0), [a]);
    assert_eq!(fx.focused(0, 0).as_deref(), Some("b"));
}

#[test]
fn undoing_a_held_pane_close_leaves_the_detached_pane_detached() {
    let mut fx = Fixture::new();
    let (_, a, b) = two_panes(&mut fx);
    fx.split("b", Direction::Horizontal, "c");
    detach(&mut fx, a).expect("detach a");
    fx.apply(Op::ClosePane {
        pane: b,
        keep_undo: true,
    });

    let applied = fx.apply(Op::UndoClose { tab: None });

    assert_eq!(effects(&applied, &fx), ["reattach b"]);
    assert_eq!(detached(&fx, 0), [a]);
    assert_eq!(placed(&fx, 0).len(), 2);
    assert!(!placed(&fx, 0).contains(&a));
}

#[test]
fn an_ordinary_workspace_still_closes_with_its_last_tab() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    fx.workspace("beta", "b");
    let tab = fx.tab_id(0, 0);

    fx.apply(Op::CloseTab {
        tab,
        keep_sessions: false,
    });

    let state = fx.model.state();
    assert_eq!(state.workspaces.len(), 1);
    assert_eq!(state.workspaces[0].title, "beta");
}

#[test]
fn id_walks_and_lookups_see_detached_panes_without_reassigning_ids() {
    let mut fx = Fixture::new();
    let (_, _, b) = two_panes(&mut fx);
    let surface = fx.surface_id("b");
    detach(&mut fx, b).expect("detach b");

    let state = fx.model.state();
    assert!(state.contains_id(b.get()));
    assert!(state.contains_id(surface.get()));
    assert!(!fx.model.is_unused_id(b.get()));
    assert!(!fx.model.reserve_exact(surface.get()));
    assert_eq!(tab_of(&fx, b), Some(None));
    assert_eq!(surface_tab(&fx, surface), Some(None));
    assert_eq!(fx.model.state().pane(b).map(|pane| pane.id), Some(b));

    fx.apply(Op::RenameSurface {
        surface,
        name: Some("kept".into()),
    });
    assert_eq!(
        fx.model
            .state()
            .surface(surface)
            .and_then(|known| known.definition.custom_name.as_deref()),
        Some("kept")
    );

    let snapshot = fx.model.snapshot();
    let mut fresh = paneflow_layout::Model::new();
    fresh.restore(snapshot.clone());
    assert_eq!(fresh.state(), &snapshot.state);
    assert!(fresh.next_id() > surface.get());
    assert!(fresh.next_id() > b.get());
}

#[test]
fn an_op_without_effect_does_not_advance_the_revision() {
    let mut fx = Fixture::new();
    let (_, a, _) = two_panes(&mut fx);
    fx.apply(Op::FocusPane { pane: a });
    let revision = fx.model.revision();

    let applied = fx.apply(Op::FocusPane { pane: a });

    assert_eq!(applied.revision, revision);
    assert_eq!(fx.model.revision(), revision);
    assert!(applied.events.is_empty());
}

#[test]
fn detaching_the_zoomed_pane_unzooms_and_detaching_a_hidden_one_keeps_the_zoom() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    fx.split("b", Direction::Vertical, "c");
    fx.split("c", Direction::Vertical, "d");
    let (a, b, c) = (fx.pane_id("a"), fx.pane_id("b"), fx.pane_id("c"));
    let tab = fx.tab_id(0, 0);
    fx.apply(Op::SetZoom { tab, pane: Some(b) });

    detach(&mut fx, b).expect("detach the zoomed pane");
    assert_eq!(fx.model.state().tab(tab).unwrap().zoomed, None);
    assert!(placed(&fx, 0).iter().all(|pane| *pane != b));

    fx.apply(Op::SetZoom { tab, pane: Some(a) });
    detach(&mut fx, c).expect("detach a pane hidden by the zoom");
    assert_eq!(fx.model.state().tab(tab).unwrap().zoomed, Some(a));
    assert_eq!(fx.focused(0, 0).as_deref(), Some("a"));

    let d = fx.pane_id("d");
    detach(&mut fx, d).expect("detach the last hidden pane");
    assert_eq!(fx.model.state().tab(tab).unwrap().zoomed, None);
    assert_eq!(fx.shape(0, 0), "a");
}

#[test]
fn detaching_inside_nested_splits_collapses_only_the_emptied_split() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    fx.split("b", Direction::Horizontal, "c");
    fx.split("c", Direction::Vertical, "d");
    assert_eq!(
        fx.shape(0, 0),
        "V(0.500 a, 0.500 H(0.500 b, 0.500 V(0.500 c, 0.500 d)))"
    );
    let d = fx.pane_id("d");

    detach(&mut fx, d).expect("detach d");
    assert_eq!(fx.shape(0, 0), "V(0.500 a, 0.500 H(0.500 b, 0.500 c))");
    assert_eq!(fx.focused(0, 0).as_deref(), Some("c"));

    let b = fx.pane_id("b");
    fx.apply(Op::FocusPane { pane: b });
    detach(&mut fx, b).expect("detach b");
    assert_eq!(fx.shape(0, 0), "V(0.500 a, 0.500 c)");
    assert_eq!(fx.focused(0, 0).as_deref(), Some("c"));
    assert_eq!(detached(&fx, 0), [d, b]);
}

#[test]
fn a_detached_pane_is_refused_as_a_layout_target_without_loss() {
    let mut fx = Fixture::new();
    let (_, a, b) = two_panes(&mut fx);
    detach(&mut fx, b).expect("detach b");
    let state = fx.model.state().clone();
    let revision = fx.model.revision();

    let pane = fx.pane(&["n"]);
    let split = fx.try_apply(Op::Split {
        target: b,
        direction: Direction::Vertical,
        edge: Edge::After,
        pane,
        focus: true,
    });
    assert_eq!(split.map(|_| ()), Err(OpError::Detached));
    assert_eq!(
        fx.try_apply(Op::FocusPane { pane: b }).map(|_| ()),
        Err(OpError::Detached)
    );
    assert_eq!(
        fx.try_apply(Op::SwapPanes { a, b }).map(|_| ()),
        Err(OpError::Detached)
    );
    assert_eq!(fx.model.state(), &state);
    assert_eq!(fx.model.revision(), revision);
}

#[test]
fn closing_a_workspace_stops_its_detached_panes_too() {
    let mut fx = Fixture::new();
    let (ws, _, b) = two_panes(&mut fx);
    detach(&mut fx, b).expect("detach b");

    let applied = fx.apply(Op::CloseWorkspace {
        workspace: ws,
        focus: true,
    });

    let mut stopped = effects(&applied, &fx);
    stopped.sort();
    assert_eq!(stopped, ["stop a", "stop b"]);
    assert!(fx.model.state().workspaces.is_empty());
    assert!(
        applied
            .events
            .iter()
            .any(|event| matches!(event, Event::PaneClosed { pane, .. } if *pane == b))
    );
}

#[test]
fn moving_the_only_tab_away_leaves_a_workspace_with_a_detached_pane_without_tabs() {
    let mut fx = Fixture::new();
    let (_, a, _) = two_panes(&mut fx);
    detach(&mut fx, a).expect("detach a");
    let beta = fx.workspace("beta", "c");
    let tab = fx.tab_id(0, 0);

    fx.apply(Op::MoveTab {
        tab,
        workspace: beta,
        index: None,
    });

    let state = fx.model.state();
    assert!(state.workspaces[0].tabs.is_empty());
    assert_eq!(detached(&fx, 0), [a]);
    assert_eq!(state.workspaces[1].tabs.len(), 2);
}

#[test]
fn a_template_launched_in_a_workspace_without_tabs_opens_a_tab() {
    let mut fx = Fixture::new();
    let (ws, a, b) = two_panes(&mut fx);
    detach(&mut fx, a).expect("detach a");
    detach(&mut fx, b).expect("detach b");
    let pane = fx.pane(&["t"]);
    let t = pane.id;

    fx.apply(Op::LaunchTemplate {
        workspace: ws,
        root: NewNode::Pane(pane),
        focus: None,
        cwd: None,
    });

    let state = fx.model.state();
    assert_eq!(state.workspaces[0].tabs.len(), 1);
    assert_eq!(placed(&fx, 0), [t]);
    assert_eq!(detached(&fx, 0), [a, b]);
    assert_eq!(fx.focused(0, 0).as_deref(), Some("t"));
}

#[test]
fn placing_a_detached_pane_keeps_its_surfaces_and_does_not_take_focus() {
    let mut fx = Fixture::new();
    let (_, a, b) = two_panes(&mut fx);
    let surface = fx.surface("b2");
    fx.apply(Op::AddSurface {
        pane: b,
        surface: Box::new(surface),
    });
    detach(&mut fx, b).expect("detach b");
    let pane = fx.model.state().pane(b).expect("detached pane").clone();
    let place = Op::PlaceDetachedPane {
        pane: b,
        target: a,
        direction: Direction::Vertical,
        edge: Edge::Before,
    };

    let applied = fx.apply(place.clone());

    assert_eq!(placed(&fx, 0), [b, a]);
    assert!(detached(&fx, 0).is_empty());
    assert_eq!(fx.model.state().pane(b), Some(&pane));
    for surface in &pane.surfaces {
        assert_eq!(surface_tab(&fx, surface.id), Some(Some(0)));
    }
    assert_eq!(fx.focused(0, 0).as_deref(), Some("a"));
    assert_eq!(applied.focus, None);
    assert!(applied.effects.is_empty());
    assert_eq!(
        applied.events,
        [Event::LayoutChanged {
            tab: fx.tab_id(0, 0)
        }]
    );

    let snapshot = fx.model.snapshot();
    assert_eq!(fx.try_apply(place), Err(OpError::Invalid));
    assert_eq!(fx.model.snapshot(), snapshot);
}

#[test]
fn placing_beside_an_invalid_target_leaves_the_inventory_intact() {
    let mut fx = Fixture::new();
    let (_, a, b) = two_panes(&mut fx);
    fx.split("a", Direction::Vertical, "c");
    let c = fx.pane_id("c");
    detach(&mut fx, b).expect("detach b");
    detach(&mut fx, c).expect("detach c");
    fx.workspace("beta", "d");
    let d = fx.pane_id("d");
    for index in 1..MAX_PANES {
        fx.split("a", Direction::Vertical, &format!("extra{index}"));
    }
    let snapshot = fx.model.snapshot();

    for (target, error) in [
        (PaneId(u64::MAX), OpError::NotFound),
        (c, OpError::Detached),
        (d, OpError::Invalid),
        (a, OpError::PaneLimit),
    ] {
        assert_eq!(
            fx.try_apply(Op::PlaceDetachedPane {
                pane: b,
                target,
                direction: Direction::Vertical,
                edge: Edge::After,
            }),
            Err(error)
        );
        assert_eq!(fx.model.snapshot(), snapshot);
    }
}

#[test]
fn placing_beside_a_new_neighbor_works_after_the_last_tab_was_detached() {
    let mut fx = Fixture::new();
    let ws = fx.workspace("alpha", "a");
    let a = fx.pane_id("a");
    detach(&mut fx, a).expect("detach a");
    assert!(fx.model.state().workspaces[0].tabs.is_empty());
    fx.tab(ws, "neighbor", "b");
    let b = fx.pane_id("b");

    fx.apply(Op::PlaceDetachedPane {
        pane: a,
        target: b,
        direction: Direction::Horizontal,
        edge: Edge::After,
    });

    assert_eq!(fx.shape(0, 0), "H(0.500 b, 0.500 a)");
    assert_eq!(fx.focused(0, 0).as_deref(), Some("b"));
    assert!(detached(&fx, 0).is_empty());
}

#[test]
fn a_stale_detached_close_does_not_close_a_replaced_pane() {
    let mut fx = Fixture::new();
    let (_, a, b) = two_panes(&mut fx);
    detach(&mut fx, b).expect("detach b");
    let close = Op::CloseDetachedPane { pane: b };
    fx.apply(Op::PlaceDetachedPane {
        pane: b,
        target: a,
        direction: Direction::Vertical,
        edge: Edge::After,
    });
    let snapshot = fx.model.snapshot();

    assert_eq!(fx.try_apply(close), Err(OpError::NotFound));
    assert_eq!(fx.model.snapshot(), snapshot);
    assert_eq!(placed(&fx, 0), [a, b]);
}

#[test]
fn explicitly_closing_a_detached_pane_stops_all_its_sessions_without_a_layout_change() {
    let mut fx = Fixture::new();
    let ws = fx.workspace("alpha", "a");
    let a = fx.pane_id("a");
    let first = fx.surface_id("a");
    let surface = fx.surface("a2");
    let second = surface.id;
    fx.apply(Op::AddSurface {
        pane: a,
        surface: Box::new(surface),
    });
    detach(&mut fx, a).expect("detach a");
    let revision = fx.model.revision();
    let snapshot = fx.model.snapshot();
    for keep_undo in [false, true] {
        assert_eq!(
            fx.try_apply(Op::ClosePane { pane: a, keep_undo }),
            Err(OpError::Detached)
        );
        assert_eq!(fx.model.snapshot(), snapshot);
    }

    let applied = fx.apply(Op::CloseDetachedPane { pane: a });

    let state = fx.model.state();
    assert_eq!(state.workspaces[0].id, ws);
    assert!(state.workspaces[0].tabs.is_empty());
    assert!(detached(&fx, 0).is_empty());
    assert_eq!(state.find_pane(a), None);
    assert_eq!(state.find_surface(first), None);
    assert_eq!(state.find_surface(second), None);
    assert_eq!(fx.model.revision(), revision + 1);
    assert_eq!(effects(&applied, &fx), ["stop a", "stop a2"]);
    assert_eq!(applied.focus, None);
    assert_eq!(
        applied.events,
        [
            Event::SurfaceClosed {
                pane: a,
                surface: first
            },
            Event::SurfaceClosed {
                pane: a,
                surface: second
            },
            Event::PaneClosed { tab: None, pane: a },
        ]
    );
    assert!(
        applied
            .scopes
            .iter()
            .all(|scope| scope.workspace == Some(ws) && scope.tab.is_none())
    );
    assert!(fx.model.undo_history().is_empty());
}
