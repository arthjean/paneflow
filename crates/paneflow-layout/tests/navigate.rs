use crate::common;

use common::{Fixture, effects, surface_name};
use paneflow_layout::{
    Bounds, Direction, Edge, LayerId, NewNode, Op, OpError, SlotId, Step, Tab, Toward, WorkspaceId,
};

const CORNER: Bounds = Bounds {
    x: 0.6,
    y: 0.6,
    width: 0.3,
    height: 0.3,
};

fn tab(fx: &Fixture) -> &Tab {
    &fx.model.state().workspaces[0].tabs[0]
}

fn name(fx: &Fixture, slot: SlotId) -> String {
    surface_name(tab(fx).slot(slot).unwrap().active_surface().unwrap())
}

fn quarters() -> Fixture {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "nw");
    fx.split("nw", Direction::Vertical, "ne");
    fx.split("nw", Direction::Horizontal, "sw");
    fx.split("ne", Direction::Horizontal, "se");
    fx
}

fn float(fx: &mut Fixture, names: &[&str], bounds: Bounds) -> LayerId {
    let pane = fx.pane(names);
    fx.apply(Op::OpenFloating {
        tab: None,
        pane: pane.into(),
        bounds,
        focus: false,
    })
    .outcome
    .created_layers[0]
}

fn toward(fx: &Fixture, from: &str, toward: Toward, wrap: bool) -> Option<String> {
    tab(fx)
        .slot_toward(fx.pane_id(from), toward, wrap, |_| None)
        .map(|slot| name(fx, slot))
}

fn walk(fx: &Fixture, from: &str, step: Step) -> Vec<String> {
    let mut at = fx.pane_id(from);
    let mut seen = Vec::new();
    while let Some(next) = tab(fx).slot_after(at, step, false) {
        seen.push(name(fx, next));
        at = next;
    }
    seen
}

#[test]
fn a_direction_goes_to_the_pane_displayed_on_that_side() {
    let fx = quarters();
    for (from, direction, landed) in [
        ("nw", Toward::Right, Some("ne")),
        ("nw", Toward::Down, Some("sw")),
        ("se", Toward::Left, Some("sw")),
        ("se", Toward::Up, Some("ne")),
        ("nw", Toward::Left, None),
        ("nw", Toward::Up, None),
        ("se", Toward::Down, None),
    ] {
        assert_eq!(
            toward(&fx, from, direction, false).as_deref(),
            landed,
            "{from} {direction:?}"
        );
    }
    for (from, direction, landed) in [
        ("nw", Toward::Left, "ne"),
        ("sw", Toward::Left, "se"),
        ("nw", Toward::Up, "sw"),
        ("se", Toward::Right, "sw"),
        ("se", Toward::Down, "ne"),
    ] {
        assert_eq!(
            toward(&fx, from, direction, true).as_deref(),
            Some(landed),
            "{from} {direction:?} wraps"
        );
    }
}

#[test]
fn among_panes_at_the_same_distance_the_one_visited_last_wins() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "left");
    fx.split("left", Direction::Vertical, "top");
    fx.split("top", Direction::Horizontal, "bottom");
    assert_eq!(
        toward(&fx, "left", Toward::Right, false).as_deref(),
        Some("top")
    );
    let bottom = fx.pane_id("bottom");
    let landed = tab(&fx).slot_toward(fx.pane_id("left"), Toward::Right, false, |slot| {
        (slot == bottom).then_some(0)
    });
    assert_eq!(landed, Some(bottom));
}

#[test]
fn a_direction_sees_floating_panes_where_they_are_drawn() {
    let mut fx = quarters();
    let layer = float(
        &mut fx,
        &["float"],
        Bounds {
            x: 0.05,
            y: 0.1,
            width: 0.2,
            height: 0.2,
        },
    );
    assert_eq!(
        toward(&fx, "ne", Toward::Left, false).as_deref(),
        Some("nw"),
        "the tiled pane touches, the floating one is further"
    );
    assert_eq!(
        toward(&fx, "float", Toward::Right, false).as_deref(),
        Some("ne")
    );
    assert_eq!(toward(&fx, "sw", Toward::Up, false).as_deref(), Some("nw"));
    fx.apply(Op::MinimizeLayer { layer });
    let float = fx.pane_id("float");
    let hidden = tab(&fx).slot_toward(fx.pane_id("ne"), Toward::Left, true, |slot| {
        (slot == float).then_some(9)
    });
    assert_eq!(hidden.map(|slot| name(&fx, slot)).as_deref(), Some("nw"));
}

#[test]
fn next_and_previous_follow_the_splits_then_the_floating_panes() {
    let mut fx = quarters();
    let slot = fx.pane_id("sw");
    let member = fx.surface("member");
    fx.apply(Op::AddSurface {
        pane: slot,
        surface: Box::new(member),
    });
    float(&mut fx, &["lower"], CORNER);
    let hidden = float(&mut fx, &["hidden"], CORNER);
    float(&mut fx, &["upper"], CORNER);
    fx.apply(Op::MinimizeLayer { layer: hidden });

    let forward = ["member", "ne", "se", "lower", "upper"];
    assert_eq!(walk(&fx, "nw", Step::Next), forward);
    let backward = ["lower", "se", "ne", "member", "nw"];
    assert_eq!(walk(&fx, "upper", Step::Previous), backward);

    let first = fx.pane_id("nw");
    let last = fx.pane_id("upper");
    assert_eq!(tab(&fx).slot_after(last, Step::Next, true), Some(first));
    assert_eq!(tab(&fx).slot_after(first, Step::Previous, true), Some(last));
}

#[test]
fn a_tab_with_one_pane_has_nowhere_to_go() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "only");
    let only = fx.pane_id("only");
    for step in [Step::Next, Step::Previous] {
        assert_eq!(tab(&fx).slot_after(only, step, true), None);
    }
    assert_eq!(toward(&fx, "only", Toward::Left, true), None);
}

#[test]
fn showing_a_pane_shows_its_tab_ends_the_zoom_that_hides_it_and_brings_it_forward() {
    let mut fx = quarters();
    let (nw, se) = (fx.pane_id("nw"), fx.pane_id("se"));
    let first = tab(&fx).id;
    let layer = float(&mut fx, &["lower"], CORNER);
    float(&mut fx, &["upper"], CORNER);
    fx.apply(Op::SetZoom {
        tab: first,
        pane: Some(nw),
    });
    fx.workspace("beta", "elsewhere");
    assert_eq!(fx.model.state().active_workspace, 1);

    let lower = fx.pane_id("lower");
    fx.apply(Op::ShowPane {
        pane: lower,
        raise: false,
    });
    assert_eq!(fx.model.state().active_workspace, 0);
    assert_eq!(tab(&fx).focused, Some(lower));
    assert_eq!(tab(&fx).zoomed, Some(nw), "a floating pane hides no zoom");
    assert_eq!(tab(&fx).floating[0].id, layer);
    fx.apply(Op::ShowPane {
        pane: lower,
        raise: true,
    });
    assert_eq!(tab(&fx).floating[1].id, layer);

    fx.apply(Op::ShowPane {
        pane: se,
        raise: false,
    });
    assert_eq!(tab(&fx).focused, Some(se));
    assert_eq!(tab(&fx).zoomed, None);
}

#[test]
fn a_whole_split_can_be_divided() {
    let mut fx = quarters();
    let column = tab(&fx).root.as_ref().unwrap().split_ids()[1];
    let pane = fx.pane(&["beside"]);
    let applied = fx.apply(Op::Split {
        target: SlotId(column.get()),
        direction: Direction::Vertical,
        edge: Edge::Before,
        pane: NewNode::Pane(pane),
        focus: false,
        ratio: Some(0.25),
    });
    assert_eq!(
        fx.shape(0, 0),
        "V(0.500 V(0.250 beside, 0.750 H(0.500 nw, 0.500 sw)), 0.500 H(0.500 ne, 0.500 se))"
    );
    assert_eq!(applied.outcome.created_splits.len(), 1);
    assert!(applied.outcome.removed_splits.is_empty());
    assert_eq!(effects(&applied, &fx), ["spawn beside"]);
    assert_eq!(fx.focused(0, 0).as_deref(), Some("se"));

    let tab_id = tab(&fx).id;
    let zoomed = fx.pane_id("ne");
    fx.apply(Op::SetZoom {
        tab: tab_id,
        pane: Some(zoomed),
    });
    let pane = fx.pane(&["refused"]);
    let refused = fx.try_apply(Op::Split {
        target: SlotId(column.get()),
        direction: Direction::Vertical,
        edge: Edge::After,
        pane: pane.into(),
        focus: false,
        ratio: None,
    });
    assert_eq!(refused.err(), Some(OpError::Zoomed));
}

fn move_first_tab(
    fx: &mut Fixture,
    workspace: WorkspaceId,
    focus: bool,
) -> paneflow_layout::Applied {
    let tab = tab(fx).id;
    fx.apply(Op::MoveTab {
        tab,
        workspace,
        index: None,
        before: None,
        focus,
    })
}

#[test]
fn a_moved_tab_keeps_its_panes_zoom_and_focus_and_is_shown_only_on_request() {
    for focus in [false, true] {
        let mut fx = quarters();
        float(&mut fx, &["float"], CORNER);
        let (tab_id, sw) = (tab(&fx).id, fx.pane_id("sw"));
        fx.apply(Op::SetZoom {
            tab: tab_id,
            pane: Some(sw),
        });
        fx.tab(fx.model.state().workspaces[0].id, "stays", "stays");
        let beta = fx.workspace("beta", "first");
        let last = fx.tab(beta, "last", "last");
        let alpha = fx.model.state().workspaces[0].id;
        fx.apply(Op::SelectWorkspace {
            workspace: alpha,
            focus: true,
        });
        let moved = tab(&fx).clone();
        let applied = move_first_tab(&mut fx, beta, focus);
        let state = fx.model.state();
        let beta = &state.workspaces[1];
        assert_eq!(beta.tabs.last(), Some(&moved), "nothing in the tab changed");
        assert_eq!(state.active_workspace, usize::from(focus));
        let shown = if focus { moved.id } else { last };
        assert_eq!(beta.active_tab().map(|tab| tab.id), Some(shown));
        assert!(
            effects(&applied, &fx)
                .iter()
                .all(|effect| effect.starts_with("rehome")),
            "every program goes on running"
        );
    }
}

#[test]
fn a_moved_tab_goes_right_before_the_named_one() {
    let mut fx = Fixture::new();
    let alpha = fx.workspace("alpha", "a");
    let moved = fx.tab(alpha, "moved", "b");
    let beta = fx.workspace("beta", "c");
    let last = fx.tab(beta, "last", "d");
    let op = |index, before| Op::MoveTab {
        tab: moved,
        workspace: beta,
        index,
        before,
        focus: false,
    };
    assert_eq!(
        fx.try_apply(op(Some(0), Some(last))).err(),
        Some(OpError::Invalid)
    );
    let elsewhere = fx.tab_id(0, 0);
    assert_eq!(
        fx.try_apply(op(None, Some(elsewhere))).err(),
        Some(OpError::NotFound)
    );
    fx.apply(op(None, Some(last)));
    assert_eq!(fx.tab_id(1, 1), moved);
    assert_eq!(fx.tab_id(1, 2), last);
}

#[test]
fn closes_made_before_a_move_can_still_be_undone() {
    let mut fx = quarters();
    let beta = fx.workspace("beta", "z");
    let se = fx.pane_id("se");
    fx.apply(Op::ClosePane {
        pane: se,
        undoable_for_secs: 60,
    });
    let moved = tab(&fx).id;
    move_first_tab(&mut fx, beta, false);
    fx.apply(Op::CloseTab {
        tab: Some(moved),
        workspace: None,
        undoable_for_secs: 60,
    });
    fx.apply(Op::UndoClose { tab: None });
    let place = fx.model.state().find_tab(moved).unwrap();
    assert_eq!(place.0, fx.model.state().workspace_index(beta).unwrap());
    let applied = fx.apply(Op::UndoClose { tab: None });
    assert_eq!(effects(&applied, &fx), ["reattach se"]);
}

fn row_of_four() -> Fixture {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    for (beside, name) in [("a", "b"), ("b", "c"), ("c", "d")] {
        fx.split(beside, Direction::Vertical, name);
    }
    fx
}

fn close(fx: &mut Fixture, pane: &str, visited: &[&str], undoable_for_secs: i64) {
    let op = Op::ClosePane {
        pane: fx.pane_id(pane),
        undoable_for_secs,
    };
    fx.apply_having_visited(op, visited);
}

fn has_the_focus(fx: &Fixture) -> Option<String> {
    tab(fx).focused.map(|slot| name(fx, slot))
}

fn give_the_focus(fx: &mut Fixture, name: &str) {
    let pane = fx.pane_id(name);
    fx.apply(Op::FocusPane { pane });
}

#[test]
fn closing_a_pane_goes_back_to_the_last_one_visited_else_to_the_neighbor() {
    for seconds in [0, 60] {
        let mut fx = row_of_four();
        give_the_focus(&mut fx, "d");
        close(&mut fx, "d", &["d", "a", "c", "b"], seconds);
        assert_eq!(fx.focused(0, 0).as_deref(), Some("a"), "the last visit");
        close(&mut fx, "c", &["a", "b", "c"], seconds);
        assert_eq!(
            fx.focused(0, 0).as_deref(),
            Some("a"),
            "a pane without the focus takes nothing"
        );
    }
    let mut fx = row_of_four();
    give_the_focus(&mut fx, "c");
    close(&mut fx, "c", &[], 60);
    assert_eq!(fx.focused(0, 0).as_deref(), Some("b"), "the neighbor");
}

#[test]
fn closing_a_pane_shows_the_minimized_window_visited_last_and_nothing_a_zoom_hides() {
    let mut fx = row_of_four();
    let layer = float(&mut fx, &["f"], CORNER);
    fx.apply(Op::MinimizeLayer { layer });
    give_the_focus(&mut fx, "d");
    close(&mut fx, "d", &["d", "f", "a"], 60);
    assert_eq!(has_the_focus(&fx).as_deref(), Some("f"));
    assert!(!tab(&fx).layer(layer).unwrap().minimized);

    let zoomed = fx.pane_id("a");
    fx.apply(Op::ZoomPane {
        pane: Some(zoomed),
        tab: None,
        zoom: Some(true),
    });
    give_the_focus(&mut fx, "f");
    close(&mut fx, "f", &["f", "b", "a"], 60);
    assert_eq!(has_the_focus(&fx).as_deref(), Some("a"));
}

#[test]
fn closing_a_grouped_pane_or_detaching_one_follows_the_visits_too() {
    for (visited, landed) in [(["h", "a", "g"], "a"), (["h", "g", "a"], "g")] {
        for detach in [false, true] {
            let mut fx = Fixture::new();
            fx.workspace("alpha", "a");
            let target = fx.pane_id("a");
            let mut pane = fx.pane(&["g", "x", "h"]);
            pane.active = 2;
            fx.apply(Op::Split {
                target,
                direction: Direction::Vertical,
                edge: Edge::After,
                pane: pane.into(),
                focus: true,
                ratio: None,
            });
            let surface = fx.surface_id("h");
            let op = if detach {
                Op::DetachSurface { surface }
            } else {
                Op::CloseSurface {
                    surface,
                    keep_last: false,
                    undoable_for_secs: 60,
                }
            };
            fx.apply_having_visited(op, &visited);
            assert_eq!(fx.focused(0, 0).as_deref(), Some(landed), "{detach}");
        }
    }
}

#[test]
fn closing_the_shown_tab_goes_back_to_the_last_tab_visited_else_to_the_neighbor() {
    let three_tabs = || {
        let mut fx = Fixture::new();
        let workspace = fx.workspace("alpha", "a");
        fx.split("a", Direction::Vertical, "b");
        fx.tab(workspace, "two", "c");
        fx.tab(workspace, "three", "d");
        let elsewhere = fx.workspace("beta", "e");
        let tab = fx.tab_id(0, 2);
        fx.apply(Op::SelectTab { tab });
        assert_ne!(workspace, elsewhere);
        fx
    };
    let close = |fx: &mut Fixture, tab: usize, visited: &[&str]| {
        let op = Op::CloseTab {
            tab: Some(fx.tab_id(0, tab)),
            workspace: None,
            undoable_for_secs: 60,
        };
        let applied = fx.apply_having_visited(op, visited);
        let shown = &fx.model.state().workspaces[0];
        let landed = applied
            .focus
            .and_then(|slot| shown.active_tab()?.slot(slot));
        surface_name(landed.unwrap().active_surface().unwrap())
    };
    let mut fx = three_tabs();
    assert_eq!(close(&mut fx, 2, &["d", "e", "b", "c"]), "b");
    let mut fx = three_tabs();
    assert_eq!(close(&mut fx, 2, &["d", "e"]), "c", "the neighbor");
    let mut fx = three_tabs();
    assert_eq!(close(&mut fx, 0, &["d", "c", "a"]), "d", "it was not shown");
}
