#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use common::{Fixture, effects, session};
use paneflow_layout::{
    Applied, Bounds, Direction, Edge, Event, Model, Op, OpError, Place, SlotId, SurfaceId, TabId,
    WorkspaceId, export, load,
};

fn detached(fx: &Fixture, workspace: WorkspaceId) -> Vec<SurfaceId> {
    let held = fx.model.state().workspace(workspace).unwrap();
    held.detached.iter().map(|surface| surface.id).collect()
}

fn surface(fx: &Fixture, name: &str) -> SurfaceId {
    let wanted = session(name);
    let held = fx.model.state().surfaces();
    let mut found = held.filter(|surface| surface.session() == Some(&wanted));
    found.next().unwrap().id
}

fn detach(fx: &mut Fixture, name: &str) -> Applied {
    let surface = surface(fx, name);
    fx.apply(Op::DetachSurface { surface })
}

fn new_tab(fx: &mut Fixture, workspace: WorkspaceId) -> Place {
    Place::NewTab {
        workspace,
        tab: TabId(fx.model.reserve()),
        slot: SlotId(fx.model.reserve()),
    }
}

fn surface_events(applied: &Applied) -> usize {
    applied
        .events
        .iter()
        .filter(|event| {
            matches!(
                event,
                Event::SurfaceCreated { .. } | Event::SurfaceClosed { .. }
            )
        })
        .count()
}

#[test]
fn a_surface_created_outside_a_tab_goes_in_and_out_of_one_without_a_restart() {
    let mut fx = Fixture::new();
    let workspace = fx.workspace("alpha", "a");
    let new = fx.surface("job");
    let id = new.id;
    let created = fx.apply(Op::CreateDetached {
        workspace,
        surface: Box::new(new),
    });
    assert_eq!(effects(&created, &fx), ["spawn job"]);
    assert_eq!(
        created.events,
        [Event::SurfaceCreated {
            pane: None,
            surface: id
        }]
    );
    assert_eq!(created.scopes[0].workspace, Some(workspace));
    assert_eq!(detached(&fx, workspace), [id]);
    assert!(fx.model.state().find_surface(id).is_none());
    assert_eq!(
        fx.model.state().surface(id).unwrap().session(),
        Some(&session("job"))
    );

    let place = new_tab(&mut fx, workspace);
    let placed = fx.apply(Op::PlaceSurface {
        surface: id,
        place,
        focus: true,
    });
    assert!(placed.effects.is_empty());
    assert_eq!(surface_events(&placed), 0);
    assert_eq!(fx.model.state().find_surface(id).unwrap().tab_index, 1);
    assert_eq!(placed.focus, fx.model.state().workspaces[0].tabs[1].focused);

    let left = detach(&mut fx, "job");
    assert!(left.effects.is_empty());
    assert_eq!(surface_events(&left), 0);
    assert_eq!(fx.model.state().workspaces[0].tabs.len(), 1);
    assert_eq!(detached(&fx, workspace), [id]);

    let revision = fx.model.revision();
    let again = detach(&mut fx, "job");
    assert_eq!((again.revision, again.events.len()), (revision, 0));

    let place = Place::Beside {
        target: fx.pane_id("a"),
        direction: Direction::Vertical,
        edge: Edge::Before,
        slot: SlotId(fx.model.reserve()),
    };
    let beside = fx.apply(Op::PlaceSurface {
        surface: id,
        place,
        focus: false,
    });
    assert!(beside.effects.is_empty());
    let tab = &fx.model.state().workspaces[0].tabs[0];
    let order: Vec<SurfaceId> = tab.panes().map(|pane| pane.surface.id).collect();
    assert_eq!(order, [id, surface(&fx, "a")]);
    assert_eq!(tab.focused, Some(fx.pane_id("a")));
}

#[test]
fn a_surface_leaves_a_group_and_joins_one_or_floats() {
    let mut fx = Fixture::new();
    let workspace = fx.workspace("alpha", "a");
    let slot = fx.pane_id("a");
    let new = fx.surface("b");
    fx.apply(Op::AddSurface {
        pane: slot,
        surface: Box::new(new),
    });
    detach(&mut fx, "a");
    let b = surface(&fx, "b");
    let a = surface(&fx, "a");
    assert_eq!(detached(&fx, workspace), [a]);
    let held = fx.model.state().slot(slot).unwrap();
    assert_eq!(held.active_surface().unwrap().id, b);

    fx.apply(Op::PlaceSurface {
        surface: a,
        place: Place::Group { target: slot },
        focus: false,
    });
    let held = fx.model.state().slot(slot).unwrap();
    assert_eq!(held.panes.len(), 2);
    assert_eq!(held.active_surface().unwrap().id, b);
    assert_eq!(
        fx.try_apply(Op::PlaceSurface {
            surface: a,
            place: Place::Group { target: slot },
            focus: true,
        })
        .unwrap_err(),
        OpError::Invalid
    );

    detach(&mut fx, "a");
    let tab = fx.model.state().workspaces[0].tabs[0].id;
    let place = Place::Floating {
        tab,
        slot: SlotId(fx.model.reserve()),
        bounds: Bounds {
            x: 0.1,
            y: 0.1,
            width: 0.5,
            height: 0.5,
        },
    };
    fx.apply(Op::PlaceSurface {
        surface: a,
        place,
        focus: true,
    });
    let at = fx.model.state().find_surface(a).unwrap();
    assert!(
        fx.model
            .state()
            .tab(tab)
            .unwrap()
            .layer_of(at.slot)
            .is_some()
    );
}

#[test]
fn a_workspace_stays_while_a_surface_lives_outside_its_tabs() {
    let mut fx = Fixture::new();
    let workspace = fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    let a = surface(&fx, "a");
    detach(&mut fx, "a");
    let tab = fx.model.state().workspaces[0].tabs[0].id;
    let closed = fx.apply(Op::CloseTab {
        tab: Some(tab),
        workspace: None,
        undoable_for_secs: 60,
    });
    assert!(effects(&closed, &fx).iter().all(|e| !e.contains(" a")));
    assert_eq!(detached(&fx, workspace), [a]);
    assert!(fx.model.state().workspaces[0].tabs[0].holds_no_pane());

    fx.now += 120_000;
    let now = fx.now;
    let stops = fx.model.expire_holds(now);
    assert_eq!(stops.len(), 1);
    assert_eq!(detached(&fx, workspace), [a]);

    let ended = fx.apply(Op::CloseWorkspace {
        workspace,
        focus: true,
        undoable_for_secs: 0,
    });
    assert_eq!(effects(&ended, &fx), ["stop a"]);
    assert_eq!(surface_events(&ended), 1);
    assert!(fx.model.state().workspaces.is_empty());
}

#[test]
fn detaching_the_last_pane_keeps_the_workspace_and_an_undo_gives_the_tab_back() {
    let mut fx = Fixture::new();
    let workspace = fx.workspace("alpha", "a");
    let a = surface(&fx, "a");
    let left = detach(&mut fx, "a");
    assert!(left.effects.is_empty());
    assert_eq!(fx.model.state().workspaces[0].tabs.len(), 1);

    fx.tab(workspace, "two", "b");
    let two = fx.model.state().workspaces[0].tabs[0].id;
    fx.apply(Op::CloseTab {
        tab: Some(two),
        workspace: None,
        undoable_for_secs: 60,
    });
    fx.apply(Op::UndoClose { tab: None });
    assert_eq!(fx.model.state().workspaces[0].tabs[0].id, two);
    assert_eq!(detached(&fx, workspace), [a]);
}

#[test]
fn closing_a_detached_surface_stops_it_at_once_and_leaves_nothing_to_undo() {
    let mut fx = Fixture::new();
    let workspace = fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    detach(&mut fx, "b");
    let b = surface(&fx, "b");
    fx.apply(Op::RenameSurface {
        surface: b,
        name: Some("build".into()),
    });
    let named = fx.model.state().surface(b).unwrap();
    assert_eq!(named.display_name(), Some("build"));
    let closed = fx.apply(Op::CloseSurface {
        surface: b,
        keep_last: false,
        undoable_for_secs: 0,
    });
    assert_eq!(effects(&closed, &fx), ["stop b"]);
    assert_eq!(
        closed.events,
        [Event::SurfaceClosed {
            pane: None,
            surface: b
        }]
    );
    assert_eq!(closed.scopes[0].workspace, Some(workspace));
    assert!(fx.model.undo_history().is_empty());
}

#[test]
fn a_detached_surface_closed_for_a_time_comes_back_detached_at_its_rank() {
    let mut fx = Fixture::new();
    let workspace = fx.workspace("alpha", "a");
    for name in ["b", "c"] {
        fx.split("a", Direction::Vertical, name);
        detach(&mut fx, name);
    }
    let before = fx.model.state().clone();
    let b = surface(&fx, "b");
    let close = Op::CloseSurface {
        surface: b,
        keep_last: false,
        undoable_for_secs: 60,
    };
    let closed = fx.apply(close.clone());
    assert_eq!(effects(&closed, &fx), ["hold b"]);
    let back = fx.apply(Op::UndoClose { tab: None });
    assert_eq!(effects(&back, &fx), ["reattach b"]);
    assert_eq!(*fx.model.state(), before);
    let place = back.outcome.reopened.unwrap();
    assert_eq!(
        (place.workspace, place.tab, place.surface),
        (workspace, None, Some(b))
    );

    fx.apply(close);
    assert!(fx.model.expire_holds(fx.now + 59_999).is_empty());
    assert_eq!(fx.model.expire_holds(fx.now + 60_000).len(), 1);
    assert!(fx.model.undo_history().is_empty());
}

#[test]
fn a_surface_placed_in_another_workspace_takes_its_session_along() {
    let mut fx = Fixture::new();
    fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    let beta = fx.workspace("beta", "c");
    detach(&mut fx, "b");
    let b = surface(&fx, "b");
    let place = new_tab(&mut fx, beta);
    let moved = fx.apply(Op::PlaceSurface {
        surface: b,
        place,
        focus: true,
    });
    assert_eq!(moved.effects.len(), 1);
    assert!(effects(&moved, &fx)[0].starts_with("rehome b"));
}

#[test]
fn a_detached_surface_is_saved_with_its_id() {
    let mut fx = Fixture::new();
    let workspace = fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    detach(&mut fx, "b");
    let b = surface(&fx, "b");
    let saved = export(&fx.model);
    let mut loaded = load(&saved);
    assert_eq!(loaded.reassigned, 0);
    let held = loaded.model.state().workspace(workspace).unwrap();
    assert_eq!(held.detached[0].id, b);
    assert_eq!(held.detached[0].session(), Some(&session("b")));
    assert!(!loaded.model.reserve_exact(b.get()));

    let mut restored = Model::new();
    restored.restore(fx.model.snapshot());
    assert_eq!(restored.state(), fx.model.state());
    assert!(restored.next_id() > b.get());
}
