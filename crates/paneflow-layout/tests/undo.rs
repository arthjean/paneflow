#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use common::{Fixture, effects, session};
use paneflow_layout::{Direction, MAX_PANES, Op, OpError};

fn close_kept(fx: &mut Fixture, name: &str) {
    fx.apply(Op::ClosePane {
        pane: fx.pane_id(name),
        keep_undo: true,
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
    assert_eq!(fx.shape(0, 0), "H(0.500 a, 0.500 b)");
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
        tab: wide,
        keep_sessions: true,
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
        keep_undo: true,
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
        tab: one,
        keep_sessions: true,
    });
    fx.apply(Op::CloseTab {
        tab: two,
        keep_sessions: true,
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
        tab: empty,
        keep_sessions: true,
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
        tab: second,
        keep_sessions: true,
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
        tab: second,
        keep_sessions: true,
    });
    fx.model
        .forget_sessions(&std::iter::once(session("k1")).collect());
    assert!(fx.model.undo_history().is_empty());
    assert_eq!(
        fx.try_apply(Op::UndoClose { tab: None }).err(),
        Some(OpError::NotFound)
    );
}
