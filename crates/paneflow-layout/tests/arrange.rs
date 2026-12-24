#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use common::{Fixture, effects, render, session};
use paneflow_layout::{
    Applied, Bounds, Direction, Edge, LayerId, MAX_PANES, NewNode, NewTab, NewWorkspace, Node, Op,
    OpError, PaneId, SlotId, Split, Tab, TabId, WorkspaceId, export, load,
};

const CENTERED: Bounds = Bounds {
    x: 0.225,
    y: 0.2,
    width: 0.55,
    height: 0.6,
};

fn grouped(names: &[&str]) -> (Fixture, SlotId) {
    let mut fx = Fixture::new();
    fx.workspace("alpha", names[0]);
    let slot = fx.pane_id(names[0]);
    for name in &names[1..] {
        add(&mut fx, slot, name).unwrap();
    }
    (fx, slot)
}

fn add(fx: &mut Fixture, pane: SlotId, name: &str) -> Result<Applied, OpError> {
    let surface = fx.surface(name);
    fx.try_apply(Op::AddSurface {
        pane,
        surface: Box::new(surface),
    })
}

fn id(fx: &Fixture, name: &str) -> SlotId {
    let surface = fx.surface_id(name);
    let at = fx.model.state().find_surface(surface).unwrap();
    SlotId(at.pane.get())
}

fn tab(fx: &Fixture, ws: usize, tab: usize) -> &Tab {
    &fx.model.state().workspaces[ws].tabs[tab]
}

fn layers(fx: &Fixture) -> Vec<String> {
    let floating = &tab(fx, 0, 0).floating;
    floating.iter().map(|layer| render(&layer.root)).collect()
}

fn move_beside(fx: &mut Fixture, pane: SlotId, target: SlotId) -> Result<Applied, OpError> {
    fx.try_apply(Op::MovePane {
        pane,
        target,
        direction: Direction::Vertical,
        edge: Edge::After,
        ratio: None,
    })
}

fn undo(fx: &mut Fixture) -> Applied {
    fx.apply(Op::UndoClose { tab: None })
}

fn close(fx: &mut Fixture, pane: SlotId) -> Applied {
    fx.apply(Op::ClosePane {
        pane,
        undoable_for_secs: 60,
    })
}

fn split_of(tab: &Tab) -> &Split {
    match tab.root.as_ref().unwrap() {
        Node::Split(split) => split,
        other => panic!("{} is not a split", render(other)),
    }
}

fn active_tab(fx: &Fixture) -> TabId {
    let state = fx.model.state();
    let ws = &state.workspaces[state.active_workspace];
    ws.tabs[ws.active_tab].id
}

#[test]
fn a_pane_is_reordered_in_its_group_and_the_one_on_screen_stays() {
    let (mut fx, slot) = grouped(&["a", "b", "c"]);
    let c = id(&fx, "c");
    fx.apply(Op::ReorderPane { pane: c, to: 0 });
    assert_eq!(fx.shape(0, 0), "c*+a+b");
    let a = id(&fx, "a");
    fx.apply(Op::ReorderPane { pane: a, to: 9 });
    assert_eq!(fx.shape(0, 0), "c*+b+a");
    assert_eq!(
        fx.try_apply(Op::ReorderPane { pane: slot, to: 0 }).err(),
        Some(OpError::Invalid),
        "the group itself has no rank in its tabs"
    );
}

#[test]
fn a_pane_leaves_its_group_and_a_group_of_one_disappears() {
    let (mut fx, slot) = grouped(&["a", "b", "c"]);
    let (a, b, c) = (id(&fx, "a"), id(&fx, "b"), id(&fx, "c"));
    let applied = move_beside(&mut fx, c, slot).unwrap();
    assert_eq!(fx.shape(0, 0), "V(0.500 a+b*, 0.500 c)");
    assert!(applied.effects.is_empty());
    let c_slot = fx.pane_id("c");
    assert_eq!(applied.outcome.created_slots, [c_slot]);
    assert_eq!(applied.outcome.created_splits.len(), 1);
    assert!(applied.outcome.created_panes.is_empty());

    fx.apply(Op::FloatPane {
        pane: b,
        bounds: CENTERED,
    });
    assert_eq!(fx.shape(0, 0), "V(0.500 a, 0.500 c)");
    assert_eq!(layers(&fx), ["b"]);
    let split = split_of(tab(&fx, 0, 0));
    assert!(matches!(&split.children[0].node, Node::Pane(pane) if pane.slot == slot));
    assert_eq!(
        [a, b, c].map(|id| fx.model.state().pane(PaneId(id.get())).is_some()),
        [true; 3]
    );
}

#[test]
fn a_whole_group_splits_zooms_floats_docks_moves_and_closes() {
    let (mut fx, slot) = grouped(&["a", "b", "c"]);
    fx.split("a", Direction::Horizontal, "d");
    let d = fx.pane_id("d");
    assert_eq!(fx.shape(0, 0), "H(0.500 a+b+c*, 0.500 d)");
    move_beside(&mut fx, slot, d).unwrap();
    assert_eq!(fx.shape(0, 0), "V(0.500 d, 0.500 a+b+c*)");
    let zoomed = fx.apply(Op::ZoomPane {
        pane: Some(id(&fx, "b")),
        tab: None,
        zoom: Some(true),
    });
    assert_eq!(tab(&fx, 0, 0).zoomed, Some(slot));
    assert_eq!(fx.shape(0, 0), "V(0.500 d, 0.500 a+b*+c)");
    assert_eq!(zoomed.outcome.zoom.unwrap().pane.get(), id(&fx, "b").get());
    fx.apply(Op::ZoomPane {
        pane: Some(slot),
        tab: None,
        zoom: None,
    });
    assert_eq!(tab(&fx, 0, 0).zoomed, None);
    let floated = fx.apply(Op::FloatPane {
        pane: slot,
        bounds: CENTERED,
    });
    assert_eq!(layers(&fx), ["a+b*+c"]);
    assert_eq!(
        floated.outcome.created_layers,
        [tab(&fx, 0, 0).floating[0].id]
    );
    assert_eq!(floated.outcome.removed_splits.len(), 1);
    move_beside(&mut fx, slot, d).unwrap();
    let applied = fx.apply(Op::ClosePane {
        pane: slot,
        undoable_for_secs: 0,
    });
    assert_eq!(effects(&applied, &fx), ["stop a", "stop b", "stop c"]);
    assert_eq!(fx.shape(0, 0), "d");
}

#[test]
fn a_group_of_eight_refuses_an_added_and_a_moved_pane() {
    let (mut fx, slot) = grouped(&["p0", "p1", "p2", "p3", "p4", "p5", "p6", "p7"]);
    fx.split("p0", Direction::Vertical, "near");
    let ws = fx.model.state().workspaces[0].id;
    fx.tab(ws, "two", "far");
    assert_eq!(add(&mut fx, slot, "p8").err(), Some(OpError::SurfaceLimit));
    for name in ["near", "far"] {
        let surface = fx.surface_id(name);
        assert_eq!(
            fx.try_apply(Op::MoveSurface {
                surface,
                target: slot,
                split: None,
            })
            .err(),
            Some(OpError::SurfaceLimit),
            "{name}"
        );
    }
    let p3 = id(&fx, "p3");
    close(&mut fx, p3);
    let surface = fx.surface_id("far");
    fx.apply(Op::MoveSurface {
        surface,
        target: slot,
        split: None,
    });
    assert_eq!(
        fx.shape(0, 0),
        "V(0.500 p0+p1+p2+p4+p5+p6+p7+far*, 0.500 near)"
    );
    assert_eq!(fx.model.state().workspaces[0].tabs.len(), 1);
}

#[test]
fn undoing_a_close_gives_the_group_back_as_it_was() {
    let (mut fx, slot) = grouped(&["a", "b", "c"]);
    fx.split("a", Direction::Vertical, "d");
    let b = id(&fx, "b");
    fx.apply(Op::FocusPane { pane: b });
    let before = fx.model.state().slot(slot).unwrap().panes.to_vec();

    let applied = close(&mut fx, slot);
    assert_eq!(effects(&applied, &fx), ["hold a", "hold b", "hold c"]);
    let applied = undo(&mut fx);
    assert_eq!(
        effects(&applied, &fx),
        ["reattach a", "reattach b", "reattach c"]
    );
    let after = fx.model.state().slot(slot).unwrap();
    assert_eq!((after.panes, after.active), (&before[..], 1));

    let tab_id = fx.tab_id(0, 0);
    fx.apply(Op::CloseTab {
        tab: Some(tab_id),
        workspace: None,
        undoable_for_secs: 60,
    });
    undo(&mut fx);
    let after = fx.model.state().slot(slot).unwrap();
    assert_eq!((after.panes, after.active), (&before[..], 1));
}

#[test]
fn undoing_the_close_of_one_pane_puts_it_back_at_its_rank() {
    let (mut fx, slot) = grouped(&["a", "b", "c"]);
    fx.split("a", Direction::Vertical, "d");
    let (a, b, c) = (id(&fx, "a"), id(&fx, "b"), id(&fx, "c"));
    for (closed, left) in [(a, "b+c*"), (b, "a+c*"), (c, "a+b*")] {
        let before = fx.shape(0, 0);
        close(&mut fx, closed);
        assert_eq!(fx.shape(0, 0), format!("V(0.500 {left}, 0.500 d)"));
        let applied = undo(&mut fx);
        assert_eq!(fx.shape(0, 0), before);
        assert_eq!(applied.focus, Some(slot));
        assert!(fx.model.held_sessions().is_empty());
    }
    close(&mut fx, a);
    close(&mut fx, b);
    assert_eq!(fx.shape(0, 0), "V(0.500 c, 0.500 d)");
    undo(&mut fx);
    undo(&mut fx);
    assert_eq!(fx.shape(0, 0), "V(0.500 a+b+c*, 0.500 d)");
}

#[test]
fn a_pane_whose_group_is_gone_comes_back_in_a_place_of_its_own() {
    let (mut fx, slot) = grouped(&["a", "b"]);
    fx.split("a", Direction::Vertical, "d");
    let b = id(&fx, "b");
    close(&mut fx, b);
    fx.apply(Op::ClosePane {
        pane: slot,
        undoable_for_secs: 0,
    });
    undo(&mut fx);
    assert_eq!(fx.shape(0, 0), "V(0.500 b, 0.500 d)");
    assert_eq!(id(&fx, "b"), b);
    assert_eq!(fx.pane_id("b"), slot);
}

#[test]
fn a_group_comes_back_with_the_programs_still_running() {
    let (mut fx, slot) = grouped(&["a", "b", "c"]);
    fx.split("a", Direction::Vertical, "d");
    close(&mut fx, slot);
    fx.model
        .forget_sessions(&std::iter::once(session("c")).collect());
    undo(&mut fx);
    assert_eq!(fx.shape(0, 0), "V(0.500 a+b*, 0.500 d)");
}

fn three_layers() -> (Fixture, [LayerId; 3]) {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    let ids = ["x", "y", "z"].map(|name| {
        let pane = fx.pane(&[name]);
        let applied = fx.apply(Op::OpenFloating {
            tab: None,
            pane: pane.into(),
            bounds: CENTERED,
            focus: false,
        });
        applied.outcome.created_layers[0]
    });
    (fx, ids)
}

#[test]
fn a_layer_goes_to_either_end_or_right_beside_another() {
    let (mut fx, [x, y, z]) = three_layers();
    let raise = |layer, above| Op::RaiseLayer { layer, above };
    let lower = |layer, below| Op::LowerLayer { layer, below };
    for (op, order) in [
        (lower(z, None), ["z", "x", "y"]),
        (raise(z, None), ["x", "y", "z"]),
        (lower(z, Some(y)), ["x", "z", "y"]),
        (raise(x, Some(y)), ["z", "y", "x"]),
        (raise(z, Some(y)), ["y", "z", "x"]),
        (lower(x, Some(y)), ["x", "y", "z"]),
    ] {
        let label = format!("{op:?}");
        let focused = tab(&fx, 0, 0).focused;
        let applied = fx.apply(op);
        assert_eq!(layers(&fx), order, "{label}");
        assert!(!applied.events.is_empty(), "{label}");
        assert_eq!(tab(&fx, 0, 0).focused, focused, "{label}");
    }
    for settled in [
        lower(x, None),
        raise(z, None),
        lower(x, Some(y)),
        raise(z, Some(y)),
    ] {
        let revision = fx.model.revision();
        let applied = fx.apply(settled);
        assert_eq!((applied.revision, applied.events.len()), (revision, 0));
    }
}

#[test]
fn a_layer_is_never_ordered_against_itself_or_another_tab() {
    let (mut fx, [x, ..]) = three_layers();
    let ws = fx.model.state().workspaces[0].id;
    fx.tab(ws, "two", "b");
    let pane = fx.pane(&["far"]);
    let far = fx
        .apply(Op::OpenFloating {
            tab: None,
            pane: pane.into(),
            bounds: CENTERED,
            focus: false,
        })
        .outcome
        .created_layers[0];
    let before = fx.model.state().clone();
    for other in [x, far, LayerId(99_999)] {
        let refused = [
            Op::LowerLayer {
                layer: x,
                below: Some(other),
            },
            Op::RaiseLayer {
                layer: x,
                above: Some(other),
            },
        ]
        .map(|op| fx.try_apply(op).err());
        assert_eq!(refused, [Some(OpError::Invalid); 2]);
    }
    assert_eq!(fx.model.state(), &before);
}

fn two_tabs() -> (Fixture, WorkspaceId) {
    let mut fx = Fixture::new();
    let ws = fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    fx.tab(ws, "two", "c");
    fx.split("c", Direction::Vertical, "d");
    (fx, ws)
}

#[test]
fn a_pane_moved_to_another_tab_keeps_the_focus_it_had() {
    let (mut fx, _) = two_tabs();
    let (a, c, d) = (fx.pane_id("a"), fx.pane_id("c"), fx.pane_id("d"));
    let (one, two) = (fx.tab_id(0, 0), fx.tab_id(0, 1));
    fx.apply(Op::SelectTab { tab: two });
    fx.apply(Op::FocusPane { pane: d });

    let applied = move_beside(&mut fx, c, a).unwrap();
    assert!(applied.effects.is_empty());
    assert_eq!(fx.shape(0, 0), "V(0.250 a, 0.250 c, 0.500 b)");
    assert_eq!(active_tab(&fx), two);
    assert_eq!(tab(&fx, 0, 1).focused, Some(d));
    assert_eq!(applied.outcome.removed_splits.len(), 1);
    assert!(applied.outcome.created_splits.is_empty());

    move_beside(&mut fx, d, a).unwrap();
    assert_eq!(active_tab(&fx), one);
    assert_eq!(tab(&fx, 0, 0).focused, Some(d));
    assert_eq!(
        fx.model.state().workspaces[0].tabs.len(),
        1,
        "the emptied tab is gone"
    );
}

#[test]
fn a_pane_moved_to_another_workspace_tells_its_program_and_respects_the_limit() {
    let (mut fx, _) = two_tabs();
    fx.workspace("beta", "p0");
    for index in 1..MAX_PANES {
        let previous = format!("p{}", index - 1);
        fx.split(&previous, Direction::Horizontal, &format!("p{index}"));
    }
    let (a, p0) = (fx.pane_id("a"), fx.pane_id("p0"));
    assert_eq!(move_beside(&mut fx, a, p0).err(), Some(OpError::PaneLimit));
    fx.apply(Op::ClosePane {
        pane: fx.pane_id("p5"),
        undoable_for_secs: 0,
    });
    let applied = move_beside(&mut fx, a, p0).unwrap();
    assert_eq!(effects(&applied, &fx), ["rehome a"]);
}

#[test]
fn panes_of_two_tabs_trade_places() {
    let (mut fx, _) = two_tabs();
    let (a, c, d) = (fx.pane_id("a"), fx.pane_id("c"), fx.pane_id("d"));
    let (one, two) = (fx.tab_id(0, 0), fx.tab_id(0, 1));
    fx.apply(Op::SelectTab { tab: two });
    fx.apply(Op::FocusPane { pane: d });
    fx.apply(Op::SwapPanes { a, b: c });
    assert_eq!(fx.shape(0, 0), "V(0.500 c, 0.500 b)");
    assert_eq!(fx.shape(0, 1), "V(0.500 a, 0.500 d)");
    assert_eq!(active_tab(&fx), two);
    assert_eq!(tab(&fx, 0, 1).focused, Some(d));

    fx.apply(Op::SwapPanes { a: c, b: d });
    assert_eq!(fx.shape(0, 0), "V(0.500 d, 0.500 b)");
    assert_eq!(active_tab(&fx), one, "the pane in use keeps the focus");
    assert_eq!(tab(&fx, 0, 0).focused, Some(d));
    assert_eq!(tab(&fx, 0, 1).focused, Some(c));
}

#[test]
fn one_pane_of_a_group_trades_places_with_another_pane() {
    let (mut fx, slot) = grouped(&["a", "b", "c"]);
    fx.split("a", Direction::Vertical, "d");
    let (a, b, c, d) = (id(&fx, "a"), id(&fx, "b"), id(&fx, "c"), fx.pane_id("d"));
    fx.apply(Op::SwapPanes { a: b, b: d });
    assert_eq!(fx.shape(0, 0), "V(0.500 a+d+c*, 0.500 b)");
    assert_eq!(tab(&fx, 0, 0).focused, Some(d), "the place b moved to");
    fx.apply(Op::SwapPanes { a, b: c });
    assert_eq!(fx.shape(0, 0), "V(0.500 c+d+a*, 0.500 b)");
    assert_eq!(
        fx.try_apply(Op::SwapPanes { a: slot, b: a }).err(),
        Some(OpError::Invalid)
    );
}

#[test]
fn the_border_between_two_panes_moves_alone() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    fx.split("b", Direction::Vertical, "c");
    fx.split("c", Direction::Horizontal, "d");
    let [a, b, c, d] = ["a", "b", "c", "d"].map(|name| fx.pane_id(name));
    assert_eq!(
        fx.shape(0, 0),
        "V(0.500 a, 0.250 b, 0.250 H(0.500 c, 0.500 d))"
    );
    let resize = |before, after, direction, ratio| Op::ResizePane {
        before,
        after,
        direction,
        ratio,
    };
    fx.apply(resize(b, d, Direction::Vertical, 0.2));
    assert_eq!(
        fx.shape(0, 0),
        "V(0.500 a, 0.100 b, 0.400 H(0.500 c, 0.500 d))"
    );
    fx.apply(resize(c, d, Direction::Horizontal, 0.75));
    assert_eq!(
        fx.shape(0, 0),
        "V(0.500 a, 0.100 b, 0.400 H(0.750 c, 0.250 d))"
    );
    fx.apply(Op::FloatPane {
        pane: a,
        bounds: CENTERED,
    });
    for refused in [
        resize(d, c, Direction::Horizontal, 0.5),
        resize(c, d, Direction::Vertical, 0.5),
        resize(c, c, Direction::Vertical, 0.5),
        resize(a, b, Direction::Vertical, 0.5),
        resize(b, c, Direction::Vertical, 1.0),
        resize(b, c, Direction::Vertical, f32::NAN),
    ] {
        let label = format!("{refused:?}");
        assert_eq!(
            fx.try_apply(refused).err(),
            Some(OpError::Invalid),
            "{label}"
        );
    }
}

#[test]
fn a_zoom_without_a_value_toggles_the_focused_pane() {
    let (mut fx, _) = two_tabs();
    let (one, two) = (fx.tab_id(0, 0), fx.tab_id(0, 1));
    let (b, c) = (fx.pane_id("b"), fx.pane_id("c"));
    let zoom = |pane, tab, zoom| Op::ZoomPane { pane, tab, zoom };
    let seen = |applied: &Applied| {
        let zoom = applied.outcome.zoom.unwrap();
        (zoom.pane.get(), zoom.zoomed)
    };
    let d = id(&fx, "d").get();
    let applied = fx.apply(zoom(None, None, None));
    assert_eq!(seen(&applied), (d, true));
    let applied = fx.apply(zoom(None, None, None));
    assert_eq!(seen(&applied), (d, false));

    fx.apply(zoom(None, Some(one), None));
    assert_eq!(tab(&fx, 0, 0).zoomed, Some(b));
    assert_eq!(active_tab(&fx), two, "naming a tab leaves it where it is");
    fx.apply(zoom(Some(b), None, Some(false)));
    assert_eq!(tab(&fx, 0, 0).zoomed, None);
    fx.apply(zoom(Some(c), None, Some(true)));
    assert_eq!(tab(&fx, 0, 1).zoomed, Some(c));
    assert_eq!(tab(&fx, 0, 1).focused, Some(c));
    assert_eq!(
        fx.try_apply(zoom(Some(c), Some(two), None)).err(),
        Some(OpError::Invalid)
    );
}

fn two_beside(fx: &mut Fixture, first: &str, second: &str) -> NewNode {
    let children = [first, second].map(|name| fx.pane(&[name]).into());
    NewNode::Split {
        direction: Direction::Horizontal,
        ratios: vec![0.3, 0.7],
        children: children.into(),
    }
}

#[test]
fn a_split_takes_a_share_and_a_whole_layout() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    let a = fx.pane_id("a");
    let layout = two_beside(&mut fx, "b", "c");
    let applied = fx.apply(Op::Split {
        target: a,
        direction: Direction::Vertical,
        edge: Edge::Before,
        pane: layout,
        focus: false,
        ratio: Some(0.25),
    });
    assert_eq!(fx.shape(0, 0), "V(0.250 H(0.300 b, 0.700 c), 0.750 a)");
    assert_eq!(tab(&fx, 0, 0).focused, Some(a));
    let outer = split_of(tab(&fx, 0, 0));
    let Node::Split(inner) = &outer.children[0].node else {
        panic!("the layout keeps its own split");
    };
    assert_eq!(applied.outcome.created_splits, [outer.id, inner.id]);
    assert_eq!(applied.outcome.created_panes.len(), 2);

    let layout = two_beside(&mut fx, "d", "e");
    let applied = fx.apply(Op::OpenFloating {
        tab: None,
        pane: layout,
        bounds: CENTERED,
        focus: true,
    });
    assert_eq!(layers(&fx), ["H(0.300 d, 0.700 e)"]);
    assert_eq!(applied.outcome.created_panes.len(), 2);
    assert_eq!(applied.outcome.created_layers.len(), 1);
    assert_eq!(tab(&fx, 0, 0).focused, Some(fx.pane_id("d")));
}

#[test]
fn a_tab_opened_without_focus_leaves_the_shown_one() {
    let (mut fx, ws) = two_tabs();
    let shown = active_tab(&fx);
    let root = two_beside(&mut fx, "e", "f");
    let opened = TabId(fx.model.reserve());
    fx.apply(Op::OpenTab {
        workspace: ws,
        tab: NewTab {
            id: opened,
            name: None,
            worktree: None,
            root: Some(root),
        },
        fill_empty_active: false,
        focus: false,
    });
    assert_eq!(fx.shape(0, 2), "H(0.300 e, 0.700 f)");
    assert_eq!(active_tab(&fx), shown);
}

#[test]
fn a_workspace_goes_before_a_named_one_or_last() {
    let mut fx = Fixture::new();
    let [one, two, three] = ["one", "two", "three"].map(|name| fx.workspace(name, name));
    let mut order = |before| {
        fx.apply(Op::ReorderWorkspace {
            workspace: three,
            to: None,
            before,
        });
        let held = &fx.model.state().workspaces;
        held.iter().map(|ws| ws.id).collect::<Vec<_>>()
    };
    assert_eq!(order(Some(one)), [three, one, two]);
    assert_eq!(order(Some(two)), [one, three, two]);
    assert_eq!(order(None), [one, two, three]);
}

#[test]
fn an_op_written_for_an_earlier_revision_reads_as_before() {
    let read = |op: serde_json::Value| serde_json::from_value::<Op>(op).unwrap();
    let pane = serde_json::json!({
        "id": 5, "active": 0, "surfaces": [{"id": 6, "definition": {"surface_type": "terminal"}}],
    });
    let split = read(serde_json::json!({
        "op": "split", "target": 1, "direction": "vertical", "edge": "after",
        "pane": pane, "focus": true,
    }));
    assert_eq!(split.new_ids(), [5, 6]);
    assert!(matches!(split, Op::Split { ratio: None, .. }));
    let opened = read(serde_json::json!({
        "op": "open_tab", "workspace": 1, "fill_empty_active": false,
        "tab": {"id": 9, "name": null, "worktree": null, "root": null},
    }));
    assert!(matches!(opened, Op::OpenTab { focus: true, .. }));
    let moved = read(serde_json::json!({"op": "reorder_workspace", "workspace": 1, "to": 2}));
    assert!(matches!(
        moved,
        Op::ReorderWorkspace {
            to: Some(2),
            before: None,
            ..
        }
    ));
    let refused = serde_json::from_value::<Op>(serde_json::json!({
        "op": "split", "target": 1, "direction": "vertical", "edge": "after",
        "pane": {"id": 5, "active": 0}, "focus": true,
    }));
    assert!(refused.unwrap_err().to_string().contains("surfaces"));
}

#[test]
fn a_group_moved_and_floated_survives_a_restart() {
    let (mut fx, slot) = grouped(&["a", "b", "c"]);
    fx.split("a", Direction::Vertical, "d");
    fx.apply(Op::FloatPane {
        pane: slot,
        bounds: CENTERED,
    });
    let saved = export(&fx.model);
    let again = load(&saved).model;
    let floating = &again.state().workspaces[0].tabs[0].floating;
    assert_eq!(render(&floating[0].root), "a+b+c*");
}

#[test]
fn a_workspace_starts_with_named_tabs_and_their_layouts() {
    let mut fx = Fixture::new();
    let layout = two_beside(&mut fx, "a", "b");
    let single = fx.pane(&["c"]).into();
    let tabs = [("build", layout), ("logs", single)].map(|(name, root)| NewTab {
        id: TabId(fx.model.reserve()),
        name: Some(name.into()),
        worktree: None,
        root: Some(root),
    });
    let workspace = NewWorkspace {
        id: WorkspaceId(fx.model.reserve()),
        title: "alpha".into(),
        cwd: "/repo".into(),
        space: None,
        durable_id: None,
        custom_buttons: Vec::new(),
        managed_worktrees: Vec::new(),
        tabs: tabs.into(),
        active_tab: 0,
    };
    fx.apply(Op::CreateWorkspace {
        workspace,
        select: true,
    });
    let names = [0, 1].map(|index| tab(&fx, 0, index).name.clone());
    assert_eq!(names, [Some("build".into()), Some("logs".into())]);
    assert_eq!(fx.shape(0, 0), "H(0.300 a, 0.700 b)");
    assert_eq!(fx.shape(0, 1), "c");
}

#[test]
fn a_minimized_layer_shown_without_focus_leaves_the_focused_pane() {
    let (mut fx, [x, ..]) = three_layers();
    let a = fx.pane_id("a");
    fx.apply(Op::MinimizeLayer { layer: x });
    fx.apply(Op::ShowLayer {
        layer: x,
        focus: false,
    });
    assert!(!tab(&fx, 0, 0).layer(x).unwrap().minimized);
    assert_eq!(tab(&fx, 0, 0).focused, Some(a));
}

fn shares(node: &Node) -> Vec<f32> {
    match node {
        Node::Split(split) => split.children.iter().map(|child| child.ratio).collect(),
        _ => Vec::new(),
    }
}

fn op_with_shares(fx: &mut Fixture, label: &str, ratios: &serde_json::Value) -> Op {
    let leaves = ["x", "y"].map(|name| {
        let mut leaf = serde_json::to_value(fx.pane(&[name])).unwrap();
        leaf["kind"] = "pane".into();
        leaf
    });
    let node = serde_json::json!({
        "kind": "split", "direction": "vertical", "ratios": ratios, "children": leaves,
    });
    let (ws, shown) = (fx.model.state().workspaces[0].id, fx.tab_id(0, 0));
    let id = fx.model.reserve();
    let tab = serde_json::json!({"id": id, "name": null, "worktree": null, "root": node});
    let op = match label {
        "split" => serde_json::json!({
            "op": label, "target": fx.pane_id("a"), "direction": "vertical", "edge": "after",
            "focus": true, "pane": node,
        }),
        "open_floating" => serde_json::json!({
            "op": label, "tab": shown, "bounds": CENTERED, "focus": true, "pane": node,
        }),
        "open_tab" => serde_json::json!({
            "op": label, "workspace": ws, "fill_empty_active": false, "tab": tab,
        }),
        "restore_layout" => serde_json::json!({"op": label, "tab": shown, "layout": node}),
        "launch_template" => serde_json::json!({
            "op": label, "workspace": ws, "root": node, "focus": null, "cwd": null,
        }),
        _ => serde_json::json!({"op": "create_workspace", "select": false, "workspace": {
            "id": ws.get() + 1_000, "title": "new", "cwd": "/new", "space": null,
            "durable_id": null, "custom_buttons": [], "managed_worktrees": [],
            "tabs": [tab], "active_tab": 0,
        }}),
    };
    serde_json::from_value(op).unwrap()
}

#[test]
fn every_share_given_to_the_layout_is_normalized_or_refused() {
    for label in [
        "split",
        "open_floating",
        "open_tab",
        "restore_layout",
        "launch_template",
        "create_workspace",
    ] {
        for (ratios, kept) in [
            ("[5.0, 5.0]", Some([0.5, 0.5])),
            ("[3e38, 3e38]", Some([0.5, 0.5])),
            ("[0.0, 1.0]", Some([0.01, 0.99])),
            ("[0.0, 0.0]", Some([0.5, 0.5])),
            ("[1e39, 1.0]", None),
            ("[-3.0, 1.0]", None),
        ] {
            let mut fx = Fixture::new();
            fx.workspace("alpha", "a");
            let given = serde_json::from_str(ratios).unwrap();
            let op = op_with_shares(&mut fx, label, &given);
            if let Op::CreateWorkspace { workspace, .. } = &op {
                assert!(fx.model.reserve_exact(workspace.id.get()));
            }
            let before = fx.model.clone();
            let applied = fx.try_apply(op);
            let case = format!("{label} {ratios}");
            let Some(kept) = kept else {
                assert_eq!(applied.err(), Some(OpError::Invalid), "{case}");
                assert_eq!(fx.model, before, "{case}");
                continue;
            };
            applied.unwrap_or_else(|error| panic!("{case}: {error}"));
            let tabs = fx.model.state().workspaces.iter().flat_map(|ws| &ws.tabs);
            let found: Vec<_> = tabs
                .flat_map(Tab::roots)
                .flat_map(|root| match root {
                    Node::Split(split) => std::iter::once(root)
                        .chain(split.children.iter().map(|child| &child.node))
                        .collect(),
                    _ => Vec::new(),
                })
                .map(shares)
                .filter(|shares| shares.len() == 2)
                .collect();
            let near = |found: &Vec<f32>| {
                found
                    .iter()
                    .zip(kept)
                    .all(|(share, kept)| (share - kept).abs() < 1e-4)
            };
            if label == "split" {
                let whole = &shares(tab(&fx, 0, 0).root.as_ref().unwrap());
                assert!((whole.iter().sum::<f32>() - 1.0).abs() < 1e-4, "{case}");
            }
            assert!(found.last().is_some_and(near), "{case}: {found:?}");
        }
    }
}

#[test]
fn a_bad_border_or_place_is_refused() {
    let (mut fx, [x, ..]) = three_layers();
    fx.split("a", Direction::Vertical, "b");
    let split = split_of(tab(&fx, 0, 0)).id;
    let before = fx.model.clone();
    for bad in [f32::NAN, f32::INFINITY, -1.0] {
        let bounds = Bounds { x: bad, ..CENTERED };
        for op in [
            Op::SetRatios {
                split,
                ratios: vec![bad, 1.0],
            },
            Op::PlaceLayer { layer: x, bounds },
            Op::FloatPane {
                pane: fx.pane_id("b"),
                bounds,
            },
        ] {
            let label = format!("{op:?}");
            assert_eq!(fx.try_apply(op).err(), Some(OpError::Invalid), "{label}");
        }
    }
    assert_eq!(fx.model, before);
}

#[test]
fn a_saved_layout_with_bad_numbers_is_repaired_and_kept_whole() {
    let (mut fx, _) = three_layers();
    fx.split("a", Direction::Vertical, "b");
    fx.workspace("beta", "c");
    let pane = fx.pane_id("b");
    fx.apply(Op::FloatPane {
        pane,
        bounds: CENTERED,
    });
    fx.split("b", Direction::Vertical, "d");
    close(&mut fx, pane);
    fx.split("a", Direction::Vertical, "e");
    let shapes = |model: &paneflow_layout::Model| -> Vec<usize> {
        let tabs = model.state().workspaces.iter().flat_map(|ws| &ws.tabs);
        tabs.map(Tab::slot_count).collect()
    };
    for bad in [
        serde_json::json!(null),
        serde_json::json!("wide"),
        serde_json::json!(1e39),
        serde_json::json!(-2),
    ] {
        let mut saved = serde_json::to_value(export(&fx.model)).unwrap();
        let tab = &mut saved["workspaces"][0]["tabs"][0];
        tab["layout"]["ratios"][0] = bad.clone();
        tab["floating"][0]["width"] = bad.clone();
        let again = load(&serde_json::from_value(saved).unwrap()).model;
        assert_eq!(shapes(&again), shapes(&fx.model), "{bad}");
        crate::model::check_invariants(&again);
        assert!(
            again.state().workspaces[0].tabs[0].floating[0]
                .bounds
                .fits_the_tab()
        );

        let mut sent = serde_json::to_value(fx.model.snapshot()).unwrap();
        let tab = &mut sent["state"]["workspaces"][0]["tabs"][0];
        tab["root"]["children"][0]["ratio"] = bad.clone();
        tab["floating"][0]["bounds"]["width"] = bad.clone();
        let mut again = paneflow_layout::Model::new();
        again.restore(serde_json::from_value(sent).unwrap());
        assert_eq!(shapes(&again), shapes(&fx.model), "{bad}");
        crate::model::check_invariants(&again);
    }
}

#[test]
fn moving_a_pane_out_of_sight_leaves_the_shown_tab() {
    let moves: [fn(&mut Fixture, SlotId) -> Op; 5] = [
        |fx, target| Op::MovePane {
            pane: fx.pane_id("a2"),
            target,
            direction: Direction::Vertical,
            edge: Edge::After,
            ratio: None,
        },
        |fx, target| Op::MoveSurface {
            surface: fx.surface_id("a2"),
            target,
            split: None,
        },
        |fx, target| Op::MoveSurface {
            surface: fx.surface_id("a2"),
            target,
            split: Some((Direction::Vertical, Edge::After, SlotId(fx.model.reserve()))),
        },
        |fx, target| Op::SwapPanes {
            a: fx.pane_id("a2"),
            b: target,
        },
        |fx, target| Op::SwapPanes {
            a: target,
            b: fx.pane_id("a2"),
        },
    ];
    for same_workspace in [true, false] {
        for shown_target in [true, false] {
            for make in moves {
                let mut fx = Fixture::new();
                let ws = fx.workspace("one", "a");
                fx.split("a", Direction::Vertical, "a2");
                for (name, pane) in [("two", "p2"), ("three", "p3")] {
                    if same_workspace {
                        fx.tab(ws, name, pane);
                    } else {
                        fx.workspace(name, pane);
                    }
                }
                let target = fx.pane_id(if shown_target { "p3" } else { "p2" });
                let shown = active_tab(&fx);
                let op = make(&mut fx, target);
                let label = format!("same {same_workspace}, shown {shown_target}: {op:?}");
                let front = fx.pane_id("p3");
                let swaps = matches!(op, Op::SwapPanes { .. });
                fx.apply(op);
                assert!(
                    active_tab(&fx) == shown || (swaps && shown_target),
                    "{label}"
                );
                if !swaps {
                    let state = fx.model.state();
                    let ws = &state.workspaces[state.active_workspace];
                    let tab = &ws.tabs[ws.active_tab];
                    assert_eq!(tab.focused, Some(front), "{label}");
                    let slot = tab.slot(front).unwrap();
                    let kept = slot.active_surface().unwrap().id;
                    assert_eq!(kept, fx.surface_id("p3"), "{label}");
                }
            }
        }
    }
}
