#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use common::{Fixture, effects, session};
use paneflow_layout::{
    Applied, Bounds, Direction, Edge, Event, LayerId, Node, Op, OpError, SlotId, Tab, TabId,
    export, load,
};

const CENTERED: Bounds = Bounds {
    x: 0.225,
    y: 0.2,
    width: 0.55,
    height: 0.6,
};

fn two_panes() -> (Fixture, SlotId, SlotId) {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    let (a, b) = (fx.pane_id("a"), fx.pane_id("b"));
    (fx, a, b)
}

fn tab(fx: &Fixture) -> &Tab {
    &fx.model.state().workspaces[0].tabs[0]
}

fn tiled(fx: &Fixture) -> Vec<SlotId> {
    tab(fx)
        .root
        .as_ref()
        .map(Node::slot_ids)
        .unwrap_or_default()
}

fn layers(fx: &Fixture) -> Vec<Vec<SlotId>> {
    tab(fx)
        .floating
        .iter()
        .map(|layer| layer.root.slot_ids())
        .collect()
}

fn float(fx: &mut Fixture, pane: SlotId) -> LayerId {
    fx.apply(Op::FloatPane {
        pane,
        bounds: CENTERED,
    });
    tab(fx).layer_of(pane).unwrap().id
}

fn layout_changes(applied: &Applied) -> usize {
    applied
        .events
        .iter()
        .filter(|event| matches!(event, Event::LayoutChanged { .. }))
        .count()
}

#[test]
fn floating_a_pane_keeps_it_running_in_its_tab_and_closes_the_gap() {
    let (mut fx, a, b) = two_panes();
    let applied = fx.apply(Op::FloatPane {
        pane: b,
        bounds: CENTERED,
    });
    assert_eq!(tiled(&fx), [a]);
    assert_eq!(layers(&fx), [vec![b]]);
    assert_eq!(tab(&fx).floating[0].bounds, CENTERED);
    assert_eq!(applied.focus, Some(b));
    assert_eq!(effects(&applied, &fx), Vec::<String>::new());
    assert_eq!(layout_changes(&applied), 1);
    assert!(
        !applied
            .events
            .iter()
            .any(|event| matches!(event, Event::PaneClosed { .. } | Event::PaneCreated { .. }))
    );
    assert_eq!(fx.model.state().find_slot(b), Some((0, 0)));
}

#[test]
fn floating_the_only_tiled_pane_keeps_the_tab() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    let a = fx.pane_id("a");
    float(&mut fx, a);
    assert!(tab(&fx).root.is_none());
    assert_eq!(layers(&fx), [vec![a]]);
    fx.apply(Op::DockPane { pane: a });
    assert_eq!(tiled(&fx), [a]);
    assert!(tab(&fx).floating.is_empty());
}

#[test]
fn a_pane_outside_the_tab_or_already_floating_is_refused_without_a_change() {
    let (mut fx, a, b) = two_panes();
    let layer = float(&mut fx, b);
    let before = fx.model.state().clone();
    let outside = Bounds { x: 0.6, ..CENTERED };
    let nan = Bounds {
        width: f32::NAN,
        ..CENTERED
    };
    for (op, error) in [
        (
            Op::FloatPane {
                pane: a,
                bounds: outside,
            },
            OpError::Invalid,
        ),
        (Op::PlaceLayer { layer, bounds: nan }, OpError::Invalid),
        (
            Op::FloatPane {
                pane: b,
                bounds: CENTERED,
            },
            OpError::Invalid,
        ),
        (
            Op::RaiseLayer {
                layer: LayerId(9_999),
                above: None,
            },
            OpError::NotFound,
        ),
    ] {
        assert_eq!(fx.try_apply(op).err(), Some(error));
        assert_eq!(fx.model.state(), &before);
    }
}

#[test]
fn a_floating_pane_docks_beside_a_tiled_one_through_an_ordinary_move() {
    let (mut fx, a, b) = two_panes();
    float(&mut fx, b);
    let applied = fx.apply(Op::MovePane {
        pane: b,
        target: a,
        direction: Direction::Vertical,
        edge: Edge::Before,
        ratio: None,
    });
    assert_eq!(tiled(&fx), [b, a]);
    assert!(tab(&fx).floating.is_empty());
    assert_eq!(applied.focus, Some(b));
    assert_eq!(effects(&applied, &fx), Vec::<String>::new());
}

#[test]
fn a_layer_takes_splits_and_swaps_and_ends_with_its_last_pane() {
    let (mut fx, a, b) = two_panes();
    float(&mut fx, b);
    fx.split("b", Direction::Horizontal, "c");
    let c = fx.pane_id("c");
    assert_eq!(layers(&fx), [vec![b, c]]);
    fx.apply(Op::SwapPanes { a, b: c });
    assert_eq!((tiled(&fx), layers(&fx)), (vec![c], vec![vec![b, a]]));
    fx.apply(Op::ClosePane {
        pane: b,
        undoable_for_secs: 0,
    });
    assert_eq!(layers(&fx), [vec![a]]);
    fx.apply(Op::ClosePane {
        pane: a,
        undoable_for_secs: 0,
    });
    assert!(tab(&fx).floating.is_empty());
    assert_eq!(tab(&fx).focused, Some(c));
}

#[test]
fn raising_and_placing_a_layer_only_changes_the_arrangement() {
    let (mut fx, a, b) = two_panes();
    fx.split("b", Direction::Vertical, "c");
    let c = fx.pane_id("c");
    let back = float(&mut fx, b);
    float(&mut fx, c);
    let applied = fx.apply(Op::RaiseLayer {
        layer: back,
        above: None,
    });
    assert_eq!(layers(&fx), [vec![c], vec![b]]);
    assert_eq!(layout_changes(&applied), 1);
    let moved = Bounds {
        x: 0.0,
        y: 0.0,
        width: 0.3,
        height: 1.0,
    };
    fx.apply(Op::PlaceLayer {
        layer: back,
        bounds: moved,
    });
    assert_eq!(tab(&fx).layer(back).unwrap().bounds, moved);
    assert_eq!(tiled(&fx), [a]);
}

#[test]
fn minimizing_hands_focus_back_and_showing_returns_it_in_front() {
    let (mut fx, a, b) = two_panes();
    fx.split("b", Direction::Vertical, "c");
    let c = fx.pane_id("c");
    let first = float(&mut fx, b);
    float(&mut fx, c);
    fx.apply(Op::FocusPane { pane: a });
    fx.apply(Op::FocusPane { pane: b });
    fx.apply(Op::MinimizeLayer { layer: first });
    assert_eq!(tab(&fx).focused, Some(a));
    assert!(tab(&fx).layer(first).unwrap().minimized);
    let applied = fx.apply(Op::ShowLayer {
        layer: first,
        focus: true,
    });
    assert_eq!(applied.focus, Some(b));
    assert_eq!(layers(&fx), [vec![c], vec![b]]);
}

#[test]
fn the_last_visible_layer_of_a_tab_cannot_be_minimized() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    let a = fx.pane_id("a");
    let layer = float(&mut fx, a);
    assert_eq!(
        fx.try_apply(Op::MinimizeLayer { layer }).err(),
        Some(OpError::Invalid)
    );
}

#[test]
fn closing_the_last_tiled_pane_shows_the_layer_last_in_use() {
    let (mut fx, a, b) = two_panes();
    fx.split("b", Direction::Vertical, "c");
    let c = fx.pane_id("c");
    let (first, second) = (float(&mut fx, b), float(&mut fx, c));
    fx.apply(Op::FocusPane { pane: b });
    fx.apply(Op::MinimizeLayer { layer: first });
    fx.apply(Op::MinimizeLayer { layer: second });
    fx.apply(Op::ClosePane {
        pane: a,
        undoable_for_secs: 0,
    });
    let shown: Vec<bool> = tab(&fx).floating.iter().map(|l| !l.minimized).collect();
    assert_eq!(shown, [false, true]);
    assert_eq!(tab(&fx).focused, Some(c));
}

#[test]
fn a_zoomed_tile_stays_zoomed_behind_a_floating_pane() {
    let (mut fx, a, b) = two_panes();
    fx.split("b", Direction::Vertical, "c");
    let c = fx.pane_id("c");
    float(&mut fx, c);
    let id = tab(&fx).id;
    fx.apply(Op::SetZoom {
        tab: id,
        pane: Some(a),
    });
    fx.apply(Op::SetZoom {
        tab: id,
        pane: Some(c),
    });
    assert_eq!(
        (tab(&fx).zoomed, tab(&fx).floating_zoomed),
        (Some(a), Some(c))
    );
    fx.apply(Op::FocusPane { pane: b });
    assert_eq!(
        (tab(&fx).zoomed, tab(&fx).floating_zoomed),
        (Some(a), None),
        "a floating zoom ends when focus leaves it"
    );
}

#[test]
fn an_undone_close_returns_the_pane_to_a_layer_at_its_place() {
    let (mut fx, _, b) = two_panes();
    let layer = float(&mut fx, b);
    fx.apply(Op::ClosePane {
        pane: b,
        undoable_for_secs: 60,
    });
    assert!(tab(&fx).floating.is_empty());
    let applied = fx.apply(Op::UndoClose { tab: None });
    assert_eq!(applied.focus, Some(b));
    assert_eq!(tab(&fx).layer(layer).unwrap().bounds, CENTERED);
    assert_eq!(layers(&fx), [vec![b]]);
}

#[test]
fn an_undone_tab_close_brings_its_layers_back() {
    let (mut fx, a, b) = two_panes();
    let layer = float(&mut fx, b);
    fx.apply(Op::MinimizeLayer { layer });
    let id = tab(&fx).id;
    let applied = fx.apply(Op::CloseTab {
        tab: Some(id),
        workspace: None,
        undoable_for_secs: 60,
    });
    assert_eq!(effects(&applied, &fx), ["hold a", "hold b"]);
    fx.apply(Op::UndoClose { tab: Some(id) });
    let restored = fx
        .model
        .state()
        .workspaces
        .iter()
        .flat_map(|ws| &ws.tabs)
        .find(|tab| tab.id == id)
        .unwrap();
    assert_eq!(restored.root.as_ref().unwrap().slot_ids(), [a]);
    assert_eq!(restored.floating.len(), 1);
    assert_eq!(restored.floating[0].id, layer);
    assert!(restored.floating[0].minimized);
}

#[test]
fn closing_a_layer_stops_every_pane_in_it() {
    let (mut fx, a, b) = two_panes();
    let layer = float(&mut fx, b);
    fx.split("b", Direction::Vertical, "c");
    let applied = fx.apply(Op::CloseLayer {
        layer,
        undoable_for_secs: 0,
    });
    let mut stopped = effects(&applied, &fx);
    stopped.sort();
    assert_eq!(stopped, ["stop b", "stop c"]);
    assert_eq!(tiled(&fx), [a]);
    assert_eq!(tab(&fx).focused, Some(a));
}

#[test]
fn a_new_floating_pane_starts_its_own_session_without_touching_the_tiles() {
    let (mut fx, a, b) = two_panes();
    let id = tab(&fx).id;
    let pane = fx.pane(&["c"]);
    let applied = fx.apply(Op::OpenFloating {
        tab: Some(id),
        pane: pane.into(),
        bounds: CENTERED,
        focus: true,
    });
    assert_eq!(effects(&applied, &fx), ["spawn c"]);
    assert_eq!(tiled(&fx), [a, b]);
    assert_eq!(layers(&fx), [vec![fx.pane_id("c")]]);
    assert_eq!(applied.focus, Some(fx.pane_id("c")));
}

#[test]
fn layers_follow_their_tab_and_survive_a_restart() {
    let (mut fx, a, b) = two_panes();
    let layer = float(&mut fx, b);
    fx.apply(Op::MinimizeLayer { layer });
    let id = tab(&fx).id;
    let other = fx.workspace("beta", "z");
    fx.apply(Op::MoveTab {
        tab: id,
        workspace: other,
        index: None,
        before: None,
        focus: true,
    });
    assert_eq!(fx.model.state().find_slot(b).map(|(ws, _)| ws), {
        fx.model.state().workspace_index(other)
    });
    let loaded = load(&export(&fx.model));
    assert_eq!(loaded.reassigned, 0);
    let tab = loaded.model.state().tab_of_slot(b).unwrap();
    assert_eq!(tab.root.as_ref().unwrap().slot_ids(), [a]);
    let held = tab.layer(layer).unwrap();
    assert_eq!((held.bounds, held.minimized), (CENTERED, true));
    assert_eq!(
        held.root.slots()[0]
            .active_surface()
            .unwrap()
            .definition
            .session,
        Some(session("b"))
    );
    assert!(loaded.model.next_id() > layer.get());
}

#[test]
fn a_floating_pane_can_leave_for_a_tab_of_its_own() {
    let (mut fx, a, b) = two_panes();
    float(&mut fx, b);
    let workspace = fx.model.state().workspaces[0].id;
    let tab_id = TabId(fx.model.reserve());
    fx.apply(Op::MovePaneToNewTab {
        pane: b,
        workspace,
        tab: tab_id,
        index: None,
    });
    assert_eq!(tiled(&fx), [a]);
    assert!(tab(&fx).floating.is_empty());
    let moved = fx.model.state().tab_of_slot(b).unwrap();
    assert_eq!((moved.id, moved.focused), (tab_id, Some(b)));
}
