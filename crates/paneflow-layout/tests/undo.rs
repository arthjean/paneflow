#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use common::{Fixture, effects, session};
use paneflow_layout::{
    Bounds, Closer, Direction, MAX_CLOSED_RECORDS, MAX_PANES, NewNode, Node, Op, OpError, Preset,
    State, Tab,
};

const ONE: Option<Closer> = Some(Closer(1));
const TWO: Option<Closer> = Some(Closer(2));

fn close_as(fx: &mut Fixture, closer: Option<Closer>, name: &str, secs: i64) -> Vec<String> {
    let op = Op::ClosePane {
        pane: fx.pane_id(name),
        undoable_for_secs: secs,
    };
    let applied = fx.model.apply_for(closer, op, fx.now).unwrap();
    effects(&applied, fx)
}

fn undo_as(fx: &mut Fixture, closer: Option<Closer>) -> Result<Vec<String>, OpError> {
    let applied = fx
        .model
        .apply_for(closer, Op::UndoClose { tab: None }, fx.now)?;
    Ok(effects(&applied, fx))
}

fn without_focus_history(state: &State) -> State {
    let mut state = state.clone();
    for tab in state.workspaces.iter_mut().flat_map(|ws| &mut ws.tabs) {
        tab.focus_order.clear();
    }
    state
}

fn layered(fx: &mut Fixture) -> paneflow_layout::WorkspaceId {
    let ws = fx.workspace("alpha", "a");
    let tab = fx.tab(ws, "work", "b");
    fx.split("b", Direction::Vertical, "c");
    fx.split("c", Direction::Horizontal, "d");
    let grouped = fx.surface("e");
    let pane = fx.pane_id("d");
    fx.apply(Op::AddSurface {
        pane,
        surface: Box::new(grouped),
    });
    for (name, x) in [("f", 0.1), ("g", 0.4)] {
        let pane = fx.pane(&[name]);
        fx.apply(Op::OpenFloating {
            tab: Some(tab),
            pane: NewNode::Pane(pane),
            bounds: Bounds {
                x,
                y: 0.2,
                width: 0.3,
                height: 0.4,
            },
            focus: true,
        });
    }
    fx.split("f", Direction::Vertical, "h");
    fx.apply(Op::SetRatios {
        split: fx
            .model
            .state()
            .tab(tab)
            .unwrap()
            .root
            .as_ref()
            .unwrap()
            .split_ids()[0],
        ratios: vec![0.3, 0.7],
    });
    let pane = fx.pane_id("c");
    fx.apply(Op::SetZoom {
        tab,
        pane: Some(pane),
    });
    ws
}

fn close_kept(fx: &mut Fixture, name: &str) {
    fx.apply(Op::ClosePane {
        pane: fx.pane_id(name),
        undoable_for_secs: 60,
    });
}

#[test]
fn a_closed_pane_returns_to_its_own_workspace_not_the_shown_one() {
    let mut fx = Fixture::new();
    fx.workspace("first", "a");
    fx.split("a", Direction::Vertical, "b");
    close_kept(&mut fx, "b");
    fx.workspace("second", "c");
    assert_eq!(fx.model.state().active_workspace, 1);
    let applied = fx.apply(Op::UndoClose { tab: None });
    assert_eq!(effects(&applied, &fx), ["reattach b"]);
    assert_eq!(fx.model.state().active_workspace, 0);
    assert_eq!(fx.shape(0, 0), "V(0.500 a, 0.500 b)");
    assert_eq!(fx.shape(1, 0), "c");
}

#[test]
fn a_pane_whose_tab_left_comes_back_in_a_new_tab_of_its_workspace() {
    let mut fx = Fixture::new();
    let alpha = fx.workspace("alpha", "a");
    let moved = fx.tab(alpha, "two", "b");
    fx.split("b", Direction::Vertical, "c");
    close_kept(&mut fx, "c");
    let beta = fx.workspace("beta", "d");
    fx.apply(Op::MoveTab {
        tab: moved,
        workspace: beta,
        index: None,
        before: None,
        focus: true,
    });
    let applied = fx.apply(Op::UndoClose { tab: None });
    assert_eq!(effects(&applied, &fx), ["reattach c"]);
    assert_eq!(fx.model.state().active_workspace, 0);
    assert_eq!(fx.model.state().workspaces[0].tabs.len(), 2);
    assert_eq!(fx.shape(0, 0), "a");
    assert_eq!(fx.shape(0, 1), "c");
    assert_eq!(fx.model.state().workspaces[0].active_tab, 1);
    assert_eq!(fx.focused(0, 1).as_deref(), Some("c"));
}

#[test]
fn a_pane_cannot_return_to_a_full_tab_and_keeps_its_record() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "p0");
    fx.split("p0", Direction::Vertical, "gone");
    close_kept(&mut fx, "gone");
    for idx in 1..MAX_PANES {
        let previous = format!("p{}", idx - 1);
        fx.split(&previous, Direction::Horizontal, &format!("p{idx}"));
    }
    let history = fx.model.undo_history().len();
    assert_eq!(
        fx.try_apply(Op::UndoClose { tab: None }).err(),
        Some(OpError::PaneLimit)
    );
    assert_eq!(fx.model.undo_history().len(), history);
}

#[test]
fn a_pane_of_a_closed_workspace_cannot_come_back_and_its_session_stops() {
    let mut fx = Fixture::new();
    fx.workspace("first", "a");
    let second = fx.workspace("second", "b");
    fx.split("b", Direction::Vertical, "c");
    close_kept(&mut fx, "c");
    let applied = fx.apply(Op::CloseWorkspace {
        workspace: second,
        focus: true,
        undoable_for_secs: 0,
    });
    assert_eq!(effects(&applied, &fx), ["stop b", "stop c"]);
    assert!(fx.model.held_sessions().is_empty());
    assert!(fx.model.undo_history().is_empty());
    let before = fx.model.state().clone();
    assert_eq!(
        fx.try_apply(Op::UndoClose { tab: None }).err(),
        Some(OpError::NotFound)
    );
    assert_eq!(fx.model.state(), &before);
}

#[test]
fn a_pane_whose_tab_changed_worktree_comes_back_in_a_new_tab_on_its_own_worktree() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    let tab = fx.tab_id(0, 0);
    fx.apply(Op::BindWorktree {
        tab,
        worktree: Some("/repo/wt-a".to_string()),
    });
    close_kept(&mut fx, "b");
    fx.apply(Op::BindWorktree {
        tab,
        worktree: Some("/repo/wt-b".to_string()),
    });
    let applied = fx.apply(Op::UndoClose { tab: None });
    assert_eq!(effects(&applied, &fx), ["reattach b"]);
    assert!(fx.model.held_sessions().is_empty());
    assert_eq!(fx.shape(0, 0), "a");
    assert_eq!(fx.shape(0, 1), "b");
    assert_eq!(
        fx.model.state().workspaces[0].tabs[1].worktree.as_deref(),
        Some("/repo/wt-a")
    );
}

#[test]
fn a_pane_restored_into_its_own_worktree_reattaches() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    let tab = fx.tab_id(0, 0);
    fx.apply(Op::BindWorktree {
        tab,
        worktree: Some("/repo/wt-a".to_string()),
    });
    close_kept(&mut fx, "b");
    let applied = fx.apply(Op::UndoClose { tab: None });
    assert_eq!(effects(&applied, &fx), ["reattach b"]);
}

#[test]
fn a_session_closed_again_belongs_only_to_its_newest_record() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    close_kept(&mut fx, "b");
    fx.apply(Op::UndoClose { tab: None });
    close_kept(&mut fx, "b");
    assert_eq!(fx.model.held_sessions(), [session("b")]);
    let newest: Vec<_> = fx
        .model
        .undo_history()
        .records()
        .map(|record| record.sessions())
        .collect();
    assert_eq!(newest, [vec![session("b")]]);
    let applied = fx.apply(Op::UndoClose { tab: None });
    assert_eq!(effects(&applied, &fx), ["reattach b"]);
}

#[test]
fn a_closed_tab_counts_as_one_record_toward_the_cap() {
    let mut fx = Fixture::new();
    let ws = fx.workspace("alpha", "keep");
    let wide = fx.tab(ws, "wide", "t1");
    fx.split("t1", Direction::Vertical, "t2");
    fx.split("t2", Direction::Vertical, "t3");
    fx.apply(Op::CloseTab {
        tab: Some(wide),
        workspace: None,
        undoable_for_secs: 60,
    });
    assert_eq!(fx.model.undo_history().len(), 1);
    for index in 1..=31 {
        let name = format!("r{index}");
        fx.split("keep", Direction::Vertical, &name);
        close_kept(&mut fx, &name);
    }
    assert_eq!(fx.model.undo_history().len(), 32);
    fx.split("keep", Direction::Vertical, "r32");
    let applied = fx.apply(Op::ClosePane {
        pane: fx.pane_id("r32"),
        undoable_for_secs: 60,
    });
    assert_eq!(
        effects(&applied, &fx),
        ["stop t1", "stop t2", "stop t3", "hold r32"]
    );
    assert_eq!(fx.model.undo_history().len(), 32);
}

#[test]
fn reopening_a_named_tab_takes_only_its_record() {
    let mut fx = Fixture::new();
    let ws = fx.workspace("alpha", "a");
    let one = fx.tab(ws, "one", "b");
    let two = fx.tab(ws, "two", "c");
    fx.apply(Op::CloseTab {
        tab: Some(one),
        workspace: None,
        undoable_for_secs: 60,
    });
    fx.apply(Op::CloseTab {
        tab: Some(two),
        workspace: None,
        undoable_for_secs: 60,
    });
    fx.apply(Op::UndoClose { tab: Some(one) });
    let left: Vec<_> = fx
        .model
        .undo_history()
        .records()
        .map(|record| record.sessions())
        .collect();
    assert_eq!(left, [vec![session("c")]]);
    assert_eq!(
        fx.try_apply(Op::UndoClose { tab: Some(one) }).err(),
        Some(OpError::NotFound)
    );
}

#[test]
fn closing_an_empty_tab_records_nothing() {
    let mut fx = Fixture::new();
    let ws = fx.workspace("alpha", "a");
    let empty = paneflow_layout::TabId(fx.model.reserve());
    fx.apply(Op::OpenTab {
        workspace: ws,
        tab: paneflow_layout::NewTab {
            id: empty,
            name: None,
            worktree: None,
            root: None,
        },
        fill_empty_active: false,
        focus: true,
    });
    assert_eq!(fx.shape(0, 1), "empty");
    let applied = fx.apply(Op::CloseTab {
        tab: Some(empty),
        workspace: None,
        undoable_for_secs: 60,
    });
    assert!(applied.effects.is_empty());
    assert!(fx.model.undo_history().is_empty());
}

#[test]
fn a_session_held_for_undo_cannot_be_shown_elsewhere() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    close_kept(&mut fx, "b");
    let pane = fx.pane(&["b"]);
    let target = fx.pane_id("a");
    assert_eq!(
        fx.try_apply(Op::Split {
            target,
            direction: Direction::Vertical,
            edge: paneflow_layout::Edge::After,
            pane: pane.into(),
            focus: false,
            ratio: None
        })
        .err(),
        Some(OpError::NotFound)
    );
    let applied = fx.apply(Op::UndoClose { tab: None });
    assert_eq!(effects(&applied, &fx), ["reattach b"]);
}

#[test]
fn a_close_whose_program_ended_is_skipped_and_the_one_before_comes_back() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "c");
    fx.split("a", Direction::Vertical, "d");
    close_kept(&mut fx, "c");
    close_kept(&mut fx, "d");
    fx.model
        .forget_sessions(&std::iter::once(session("d")).collect());
    assert_eq!(fx.model.undo_history().len(), 1);
    let applied = fx.apply(Op::UndoClose { tab: None });
    assert_eq!(effects(&applied, &fx), ["reattach c"]);
    assert_eq!(
        fx.try_apply(Op::UndoClose { tab: None }).err(),
        Some(OpError::NotFound)
    );
}

#[test]
fn a_closed_tab_comes_back_with_only_the_programs_still_running() {
    let mut fx = Fixture::new();
    let ws = fx.workspace("alpha", "a");
    let second = fx.tab(ws, "two", "h1");
    fx.split("h1", Direction::Vertical, "h2");
    fx.apply(Op::CloseTab {
        tab: Some(second),
        workspace: None,
        undoable_for_secs: 60,
    });
    fx.model
        .forget_sessions(&std::iter::once(session("h2")).collect());
    let applied = fx.apply(Op::UndoClose { tab: None });
    assert_eq!(effects(&applied, &fx), ["reattach h1"]);
    assert_eq!(fx.shape(0, 1), "h1");
}

#[test]
fn a_closed_tab_whose_programs_all_ended_leaves_nothing_to_undo() {
    let mut fx = Fixture::new();
    let ws = fx.workspace("alpha", "a");
    let second = fx.tab(ws, "two", "k1");
    fx.apply(Op::CloseTab {
        tab: Some(second),
        workspace: None,
        undoable_for_secs: 60,
    });
    fx.model
        .forget_sessions(&std::iter::once(session("k1")).collect());
    assert!(fx.model.undo_history().is_empty());
    assert_eq!(
        fx.try_apply(Op::UndoClose { tab: None }).err(),
        Some(OpError::NotFound)
    );
}

#[test]
fn a_close_that_asks_for_no_time_stops_the_program_at_once() {
    for secs in [0, -1, i64::MIN] {
        let mut fx = Fixture::new();
        fx.workspace("alpha", "a");
        fx.split("a", Direction::Vertical, "b");
        assert_eq!(close_as(&mut fx, ONE, "b", secs), ["stop b"]);
        assert_eq!(undo_as(&mut fx, ONE), Err(OpError::NotFound));
    }
}

#[test]
fn a_caller_without_a_client_holds_nothing() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    assert_eq!(close_as(&mut fx, None, "b", 60), ["stop b"]);
    assert_eq!(undo_as(&mut fx, None), Err(OpError::NotFound));
}

#[test]
fn a_program_is_held_for_the_time_asked_and_ten_minutes_at_most() {
    for (asked, held_ms) in [
        (1, 1_000),
        (60, 60_000),
        (600, 600_000),
        (601, 600_000),
        (i64::MAX, 600_000),
    ] {
        let mut fx = Fixture::new();
        fx.workspace("alpha", "a");
        fx.split("a", Direction::Vertical, "b");
        close_as(&mut fx, ONE, "b", asked);
        assert!(
            fx.model.expire_holds(fx.now + held_ms - 1).is_empty(),
            "{asked}"
        );
        assert_eq!(fx.model.expire_holds(fx.now + held_ms).len(), 1, "{asked}");
        assert_eq!(undo_as(&mut fx, ONE), Err(OpError::NotFound), "{asked}");
    }
}

#[test]
fn closes_that_end_out_of_order_leave_the_others_to_undo() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    for name in ["b", "c", "d"] {
        fx.split("a", Direction::Vertical, name);
    }
    close_as(&mut fx, ONE, "b", 100);
    close_as(&mut fx, ONE, "c", 10);
    close_as(&mut fx, ONE, "d", 5);
    fx.advance(10_000);
    assert_eq!(
        undo_as(&mut fx, ONE).unwrap(),
        ["stop c", "stop d", "reattach b"]
    );
}

#[test]
fn a_client_never_undoes_the_close_of_another() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    fx.split("a", Direction::Vertical, "c");
    close_as(&mut fx, ONE, "b", 60);
    close_as(&mut fx, TWO, "c", 60);
    assert_eq!(undo_as(&mut fx, ONE).unwrap(), ["reattach b"]);
    assert_eq!(undo_as(&mut fx, ONE), Err(OpError::NotFound));
    assert_eq!(undo_as(&mut fx, TWO).unwrap(), ["reattach c"]);
}

#[test]
fn a_client_that_leaves_frees_only_what_it_held() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    fx.split("a", Direction::Vertical, "c");
    close_as(&mut fx, ONE, "b", 600);
    close_as(&mut fx, TWO, "c", 600);
    let freed = fx.model.release_closer(Closer(1));
    assert_eq!(freed.len(), 1);
    assert_eq!(fx.model.held_sessions(), [session("c")]);
    assert_eq!(undo_as(&mut fx, TWO).unwrap(), ["reattach c"]);
}

#[test]
fn the_thirty_third_close_of_a_client_frees_its_own_oldest() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "other");
    close_as(&mut fx, TWO, "other", 60);
    for index in 1..=MAX_CLOSED_RECORDS {
        let name = format!("r{index}");
        fx.split("a", Direction::Vertical, &name);
        assert_eq!(close_as(&mut fx, ONE, &name, 60), [format!("hold {name}")]);
    }
    fx.split("a", Direction::Vertical, "r33");
    assert_eq!(close_as(&mut fx, ONE, "r33", 60), ["stop r1", "hold r33"]);
    assert!(fx.model.undo_history().holds(&session("other")));
}

#[test]
fn a_tab_comes_back_with_its_ids_shares_layers_zoom_and_focus() {
    let mut fx = Fixture::new();
    layered(&mut fx);
    let before = without_focus_history(fx.model.state());
    let tab = fx.tab_id(0, 1);
    fx.apply(Op::CloseTab {
        tab: Some(tab),
        workspace: None,
        undoable_for_secs: 60,
    });
    assert!(fx.model.state().tab(tab).is_none());
    fx.apply(Op::UndoClose { tab: None });
    assert_eq!(without_focus_history(fx.model.state()), before);
}

#[test]
fn a_floating_window_comes_back_whole_at_its_depth_with_one_undo() {
    let mut fx = Fixture::new();
    layered(&mut fx);
    let tab = fx.tab_id(0, 1);
    let layers = |fx: &Fixture| fx.model.state().tab(tab).unwrap().floating.clone();
    let before = layers(&fx);
    let layer = fx.model.state().tab(tab).unwrap().floating[0].id;
    let closed = fx.apply(Op::CloseLayer {
        layer,
        undoable_for_secs: 60,
    });
    assert_eq!(effects(&closed, &fx), ["hold f", "hold h"]);
    assert_eq!(layers(&fx).len(), 1);
    let applied = fx.apply(Op::UndoClose { tab: None });
    assert_eq!(effects(&applied, &fx), ["reattach f", "reattach h"]);
    assert_eq!(layers(&fx), before);
    assert!(fx.model.undo_history().is_empty());
}

#[test]
fn a_floating_window_whose_tab_is_gone_comes_back_in_a_new_tab() {
    let mut fx = Fixture::new();
    layered(&mut fx);
    let tab = fx.tab_id(0, 1);
    let layer = fx.model.state().tab(tab).unwrap().floating[0].id;
    fx.apply(Op::CloseLayer {
        layer,
        undoable_for_secs: 60,
    });
    fx.apply(Op::CloseTab {
        tab: Some(tab),
        workspace: None,
        undoable_for_secs: 0,
    });
    let applied = fx.apply(Op::UndoClose { tab: None });
    assert_eq!(effects(&applied, &fx), ["reattach f", "reattach h"]);
    let ws = &fx.model.state().workspaces[0];
    assert_eq!(ws.tabs.len(), 2);
    assert_eq!(ws.tabs[1].floating[0].id, layer);
    assert!(!ws.tabs[1].floating[0].minimized);
}

#[test]
fn a_workspace_comes_back_at_its_place_with_everything_it_held() {
    let mut fx = Fixture::new();
    let ws = layered(&mut fx);
    fx.workspace("beta", "z");
    let detached = fx.surface("task");
    fx.apply(Op::CreateDetached {
        workspace: ws,
        surface: Box::new(detached),
    });
    fx.apply(Op::SelectWorkspace {
        workspace: ws,
        focus: false,
    });
    let before = without_focus_history(fx.model.state());
    let closed = fx.apply(Op::CloseWorkspace {
        workspace: ws,
        focus: true,
        undoable_for_secs: 60,
    });
    assert_eq!(closed.effects.len(), 9);
    assert_eq!(fx.model.state().workspaces.len(), 1);
    let applied = fx.apply(Op::UndoClose { tab: None });
    assert!(effects(&applied, &fx).contains(&"reattach task".to_string()));
    assert_eq!(without_focus_history(fx.model.state()), before);
    assert_eq!(applied.outcome.reopened.unwrap().workspace, ws);
}

#[test]
fn a_workspace_that_held_nothing_comes_back_too() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    let empty = fx.empty_workspace("beta");
    let before = without_focus_history(fx.model.state());
    fx.apply(Op::CloseWorkspace {
        workspace: empty,
        focus: true,
        undoable_for_secs: 60,
    });
    fx.apply(Op::UndoClose { tab: None });
    assert_eq!(without_focus_history(fx.model.state()), before);
}

#[test]
fn closing_a_workspace_frees_the_closes_of_others_in_it_and_keeps_its_own_under_it() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    let beta = fx.workspace("beta", "b");
    for name in ["mine", "theirs"] {
        fx.split("b", Direction::Vertical, name);
    }
    close_as(&mut fx, ONE, "mine", 600);
    close_as(&mut fx, TWO, "theirs", 600);
    let close = Op::CloseWorkspace {
        workspace: beta,
        focus: true,
        undoable_for_secs: 60,
    };
    let applied = fx.model.apply_for(ONE, close.clone(), fx.now).unwrap();
    assert_eq!(effects(&applied, &fx), ["hold b", "stop theirs"]);
    let mut left_alone = fx.model.clone();
    assert_eq!(undo_as(&mut fx, ONE).unwrap(), ["reattach b"]);
    assert_eq!(undo_as(&mut fx, ONE).unwrap(), ["reattach mine"]);
    assert_eq!(left_alone.expire_holds(fx.now + 60_000).len(), 2);
    assert!(left_alone.undo_history().is_empty());
}

#[test]
fn a_tab_under_a_closed_workspace_waits_for_it() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    let beta = fx.workspace("beta", "b");
    let tab = fx.tab(beta, "two", "c");
    for op in [
        Op::CloseTab {
            tab: Some(tab),
            workspace: None,
            undoable_for_secs: 600,
        },
        Op::CloseWorkspace {
            workspace: beta,
            focus: true,
            undoable_for_secs: 600,
        },
    ] {
        fx.apply(op);
    }
    let held = fx.model.undo_history().clone();
    assert_eq!(
        fx.try_apply(Op::UndoClose { tab: Some(tab) }).err(),
        Some(OpError::NotFound)
    );
    assert_eq!(fx.model.undo_history(), &held);
    fx.apply(Op::UndoClose { tab: None });
    fx.apply(Op::UndoClose { tab: None });
    assert_eq!(fx.shape(1, 1), "c");
}

#[test]
fn a_pane_comes_back_beside_the_neighbor_that_moved_within_its_tab() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    fx.split("b", Direction::Horizontal, "c");
    close_kept(&mut fx, "c");
    let tab = fx.tab_id(0, 0);
    fx.split("a", Direction::Horizontal, "d");
    fx.apply(Op::ApplyPreset {
        tab,
        preset: Preset::EvenVertical,
    });
    fx.apply(Op::UndoClose { tab: None });
    assert_eq!(
        fx.shape(0, 0),
        "H(0.333 a, 0.333 d, 0.333 H(0.500 b, 0.500 c))"
    );
}

#[test]
fn a_pane_returns_to_its_share_when_its_row_changed_meanwhile() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    fx.split("b", Direction::Vertical, "c");
    let root = |fx: &Fixture| fx.model.state().workspaces[0].tabs[0].root.clone().unwrap();
    let split = root(&fx).split_ids()[0];
    fx.apply(Op::SetRatios {
        split,
        ratios: vec![0.25, 0.25, 0.5],
    });
    close_kept(&mut fx, "b");
    fx.apply(Op::SetRatios {
        split,
        ratios: vec![0.8, 0.2],
    });
    fx.apply(Op::UndoClose { tab: None });
    assert_eq!(fx.shape(0, 0), "V(0.600 a, 0.250 b, 0.150 c)");
    assert!(matches!(root(&fx), Node::Split(held) if held.id == split));
}

#[test]
fn a_surface_is_not_closed_when_it_is_the_last_of_its_tab_and_must_stay() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    let close = |fx: &Fixture, name: &str| Op::CloseSurface {
        surface: fx.surface_id(name),
        keep_last: true,
        undoable_for_secs: 60,
    };
    let last = close(&fx, "a");
    assert_eq!(fx.try_apply(last).err(), Some(OpError::LastPane));
    fx.split("a", Direction::Vertical, "b");
    let other = close(&fx, "b");
    let applied = fx.apply(other);
    assert_eq!(effects(&applied, &fx), ["hold b"]);
}

#[test]
fn closing_a_tab_without_naming_it_closes_the_shown_one_of_the_workspace() {
    let mut fx = Fixture::new();
    let alpha = fx.workspace("alpha", "a");
    fx.tab(alpha, "two", "b");
    fx.workspace("beta", "c");
    let named = |workspace| Op::CloseTab {
        tab: None,
        workspace,
        undoable_for_secs: 60,
    };
    let applied = fx.apply(named(Some(alpha)));
    assert_eq!(effects(&applied, &fx), ["hold b"]);
    let applied = fx.apply(named(None));
    assert_eq!(effects(&applied, &fx), ["hold c"]);
}

#[test]
fn a_tab_that_does_not_fit_keeps_its_close_to_undo_later() {
    let mut fx = Fixture::new();
    let ws = fx.workspace("alpha", "a");
    let gone = fx.tab(ws, "gone", "b");
    fx.apply(Op::CloseTab {
        tab: Some(gone),
        workspace: None,
        undoable_for_secs: 60,
    });
    for index in 1..paneflow_layout::MAX_TABS_PER_WORKSPACE {
        fx.tab(ws, "t", &format!("t{index}"));
    }
    assert_eq!(
        undo_as(&mut fx, Some(Closer::LOCAL)),
        Err(OpError::TabLimit)
    );
    fx.apply(Op::CloseTab {
        tab: Some(fx.tab_id(0, 5)),
        workspace: None,
        undoable_for_secs: 0,
    });
    fx.apply(Op::UndoClose { tab: Some(gone) });
    assert!(
        fx.model
            .state()
            .tab(gone)
            .is_some_and(|tab: &Tab| tab.name.as_deref() == Some("gone"))
    );
}
