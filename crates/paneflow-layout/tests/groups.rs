#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use common::{Fixture, effects, surface_name};
use paneflow_config::schema::{SessionState, migrate_session};
use paneflow_layout::{
    Direction, Edge, Event, MAX_PANES, Model, Node, Op, OpError, PaneId, SlotId, Snapshot, export,
    load,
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

fn add(fx: &mut Fixture, slot: SlotId, name: &str) -> Result<(), OpError> {
    let surface = fx.surface(name);
    fx.try_apply(Op::AddSurface {
        pane: slot,
        surface: Box::new(surface),
    })
    .map(|_| ())
}

fn pane_ids(fx: &Fixture, slot: SlotId) -> Vec<PaneId> {
    let slot = fx.model.state().slot(slot).unwrap();
    slot.panes.iter().map(|pane| pane.id).collect()
}

fn root(model: &Model) -> &Node {
    model.state().workspaces[0].tabs[0].root.as_ref().unwrap()
}

#[test]
fn a_second_pane_turns_the_place_into_a_group_that_keeps_its_id() {
    let (mut fx, slot) = grouped(&["a"]);
    let first = pane_ids(&fx, slot)[0];
    assert_ne!(first.get(), slot.get());
    assert!(matches!(root(&fx.model), Node::Pane(pane) if pane.slot == slot));
    add(&mut fx, slot, "b").unwrap();
    let Node::Group(group) = root(&fx.model) else {
        panic!("two panes at one place form a group");
    };
    assert_eq!((group.id, group.active), (slot, 1));
    assert_eq!(group.panes[0].id, first);
    assert!(group.panes.iter().all(|pane| pane.slot == slot));

    let b = fx.surface_id("b");
    fx.apply(Op::CloseSurface {
        surface: b,
        keep_last: false,
        undoable_for_secs: 0,
    });
    let Node::Pane(pane) = root(&fx.model) else {
        panic!("one pane left is a plain pane");
    };
    assert_eq!((pane.id, pane.slot), (first, slot));
}

#[test]
fn a_group_takes_one_place_of_the_thirty_two() {
    let (mut fx, slot) = grouped(&["p0", "x1", "x2", "x3"]);
    for index in 1..MAX_PANES {
        let previous = format!("p{}", index - 1);
        fx.split(&previous, Direction::Vertical, &format!("p{index}"));
    }
    let tab = &fx.model.state().workspaces[0].tabs[0];
    assert_eq!(tab.slot_count(), MAX_PANES);
    assert_eq!(tab.panes().count(), MAX_PANES + 3);
    add(&mut fx, slot, "x4").unwrap();
    let pane = fx.pane(&["over"]);
    assert_eq!(
        fx.try_apply(Op::Split {
            target: slot,
            direction: Direction::Vertical,
            edge: Edge::After,
            pane: pane.into(),
            focus: false,
            ratio: None
        })
        .err(),
        Some(OpError::PaneLimit)
    );
}

#[test]
fn switching_the_active_pane_of_the_focused_group_moves_the_focus_inside_its_place() {
    let (mut fx, slot) = grouped(&["a", "b"]);
    fx.split("a", Direction::Vertical, "c");
    let ids = pane_ids(&fx, slot);
    let focuses = |fx: &mut Fixture, op: Op| -> Vec<(SlotId, PaneId, bool)> {
        fx.apply(op)
            .events
            .iter()
            .filter_map(|event| match *event {
                Event::PaneFocused {
                    slot,
                    pane,
                    same_slot,
                } => Some((slot, pane, same_slot)),
                _ => None,
            })
            .collect()
    };
    let surface = fx.surface_id("a");
    assert_eq!(focuses(&mut fx, Op::FocusPane { pane: slot }).len(), 1);
    fx.apply(Op::SelectSurface { surface });
    let surface = fx.surface_id("b");
    assert_eq!(
        focuses(&mut fx, Op::SelectSurface { surface }),
        [(slot, ids[1], true)]
    );
    assert_eq!(focuses(&mut fx, Op::SelectSurface { surface }), []);
}

#[test]
fn a_command_accepts_the_place_or_any_pane_of_it() {
    let (mut fx, slot) = grouped(&["a", "b", "c"]);
    let ids = pane_ids(&fx, slot);
    fx.apply(Op::FocusPane {
        pane: SlotId(ids[0].get()),
    });
    assert_eq!(fx.shape(0, 0), "a*+b+c");
    let added = fx.pane(&["d"]);
    fx.apply(Op::Split {
        target: SlotId(ids[2].get()),
        direction: Direction::Vertical,
        edge: Edge::After,
        pane: added.into(),
        focus: false,
        ratio: None,
    });
    assert_eq!(fx.shape(0, 0), "V(0.500 a*+b+c, 0.500 d)");
    let applied = fx.apply(Op::ClosePane {
        pane: SlotId(ids[1].get()),
        undoable_for_secs: 60,
    });
    assert_eq!(effects(&applied, &fx), ["hold b"]);
    assert_eq!(fx.shape(0, 0), "V(0.500 a*+c, 0.500 d)");
    fx.apply(Op::ClosePane {
        pane: slot,
        undoable_for_secs: 0,
    });
    assert_eq!(fx.shape(0, 0), "d");
}

#[test]
fn a_pane_moved_between_places_keeps_its_id_and_takes_the_new_place() {
    let (mut fx, slot) = grouped(&["a", "b"]);
    let b = pane_ids(&fx, slot)[1];
    let new_slot = SlotId(fx.model.reserve());
    let applied = fx.apply(Op::MoveSurface {
        surface: fx.surface_id("b"),
        target: slot,
        split: Some((Direction::Vertical, Edge::After, new_slot)),
    });
    let state = fx.model.state();
    assert_eq!(state.pane(b).unwrap().slot, new_slot);
    assert_eq!(state.slot(new_slot).unwrap().panes[0].id, b);
    assert!(applied.events.contains(&Event::SlotCreated {
        tab: state.workspaces[0].tabs[0].id,
        slot: new_slot,
    }));
    assert!(
        !applied
            .events
            .iter()
            .any(|event| matches!(event, Event::PaneCreated { .. } | Event::PaneClosed { .. })),
        "the pane itself was neither created nor closed"
    );
}

fn saved_by_the_last_release() -> SessionState {
    let tabs_of = |pane: u64| -> Vec<serde_json::Value> {
        (0..8)
            .map(|tab| {
                serde_json::json!({
                    "surface_type": "terminal",
                    "name": format!("p{pane}t{tab}"),
                    "cwd": format!("/work/p{pane}"),
                    "focus": tab == pane + 1,
                    "session": common::session(&format!("p{pane}t{tab}")).to_string(),
                })
            })
            .collect()
    };
    let panes: Vec<serde_json::Value> = (0..5)
        .map(|pane| serde_json::json!({"type": "pane", "surfaces": tabs_of(pane)}))
        .collect();
    let saved = serde_json::json!({
        "version": 3,
        "active_workspace": 0,
        "workspaces": [{
            "title": "alpha",
            "cwd": "/work",
            "layout_id": 1,
            "tabs": [{
                "title": "one",
                "layout": {
                    "type": "split",
                    "direction": "vertical",
                    "ratios": [0.2, 0.2, 0.2, 0.2, 0.2],
                    "children": panes,
                },
                "layout_ids": {
                    "tab": 2,
                    "panes": [10, 20, 30, 40, 50],
                    "surfaces": (0..5)
                        .map(|pane| (0..8).map(|tab| 100 + pane * 10 + tab).collect::<Vec<u64>>())
                        .collect::<Vec<_>>(),
                },
            }],
            "active_tab": 0,
        }],
        "next_layout_id": 200,
        "layout_revision": 12,
    });
    serde_json::from_value(saved).unwrap()
}

#[test]
fn five_panes_of_eight_tabs_from_the_last_format_keep_tabs_order_and_active_tab() {
    let mut saved = saved_by_the_last_release();
    assert!(migrate_session(&mut saved));
    let loaded = load(&saved);
    assert_eq!(loaded.reassigned, 0);
    let tab = &loaded.model.state().workspaces[0].tabs[0];
    let slots: Vec<_> = tab.slots().collect();
    assert_eq!(
        slots.iter().map(|slot| slot.id.get()).collect::<Vec<_>>(),
        [10, 20, 30, 40, 50],
        "the old pane id names the place"
    );
    for (pane, slot) in slots.iter().enumerate() {
        let names: Vec<String> = slot.surfaces().map(surface_name).collect();
        let expected: Vec<String> = (0..8).map(|tab| format!("p{pane}t{tab}")).collect();
        assert_eq!(names, expected);
        assert_eq!(slot.active, pane + 1);
        assert_eq!(slot.panes[3].surface.id.get(), 103 + 10 * pane as u64);
        assert!(slot.panes.iter().all(|pane| pane.id.get() >= 200));
    }
}

#[test]
fn an_imported_group_larger_than_the_tab_limit_stays_whole() {
    let mut saved = saved_by_the_last_release();
    let layout = saved.workspaces[0].tabs[0].layout.as_mut().unwrap();
    let paneflow_config::schema::LayoutNode::Split { children, .. } = layout else {
        panic!("a split root");
    };
    let paneflow_config::schema::LayoutNode::Pane { surfaces } = &mut children[0] else {
        panic!("a pane");
    };
    let model = surfaces[0].clone();
    surfaces.extend((8..70).map(|tab| {
        let name = format!("p0t{tab}");
        let mut added = model.clone();
        added.session = Some(common::session(&name));
        added.name = Some(name);
        added
    }));
    assert!(migrate_session(&mut saved));
    let mut fx = Fixture::new();
    fx.model = load(&saved).model;
    let slot = SlotId(10);
    let held = fx.model.state().slot(slot).unwrap();
    assert_eq!(held.panes.len(), 70);
    assert_eq!(surface_name(&held.panes[69].surface), "p0t69");
    assert_eq!(held.active, 1);
    assert_eq!(
        add(&mut fx, slot, "more").err(),
        Some(OpError::SurfaceLimit)
    );

    let again = load(&export(&fx.model));
    assert_eq!(again.model.state().slot(slot).unwrap().panes.len(), 70);
}

fn restarted(model: &Model) -> Model {
    let saved = serde_json::to_string(&export(model)).unwrap();
    let mut read: SessionState = serde_json::from_str(&saved).unwrap();
    assert!(migrate_session(&mut read));
    load(&read).model
}

fn shapes(model: &Model, known: u64) -> Vec<Vec<Node>> {
    let tabs = model.state().workspaces.iter().flat_map(|ws| &ws.tabs);
    tabs.map(|tab| {
        tab.roots()
            .map(|root| without_fresh_ids(root.clone(), known))
            .collect()
    })
    .collect()
}

fn without_fresh_ids(mut node: Node, known: u64) -> Node {
    let mask = |pane: &mut paneflow_layout::Pane| {
        pane.surface.definition.focus = None;
        if pane.id.get() >= known {
            pane.id = PaneId(0);
        }
    };
    match &mut node {
        Node::Pane(pane) => mask(pane),
        Node::Group(group) => group.panes.iter_mut().for_each(mask),
        Node::Split(split) => {
            split.id = paneflow_layout::SplitId(0);
            for child in &mut split.children {
                child.node = without_fresh_ids(child.node.clone(), known);
            }
        }
    }
    node
}

#[test]
fn every_command_gives_the_same_tree_when_replayed_after_a_restart() {
    let (mut fx, slot) = grouped(&["a", "b", "c", "d"]);
    fx.split("a", Direction::Vertical, "e");
    let e = fx.pane_id("e");
    add(&mut fx, e, "f").unwrap();
    let tab = fx.tab_id(0, 0);
    let workspace = fx.model.state().workspaces[0].id;
    let ids = pane_ids(&fx, slot);
    let (one, two) = (fx.surface("one"), fx.pane(&["two", "three"]));
    let new_slot = SlotId(fx.model.reserve());
    let new_tab = paneflow_layout::TabId(fx.model.reserve());
    let ops = [
        Op::AddSurface {
            pane: slot,
            surface: Box::new(one),
        },
        Op::Split {
            target: e,
            direction: Direction::Horizontal,
            edge: Edge::Before,
            pane: two.into(),
            focus: true,
            ratio: None,
        },
        Op::SelectSurface {
            surface: fx.surface_id("b"),
        },
        Op::FocusPane {
            pane: SlotId(ids[2].get()),
        },
        Op::MoveSurface {
            surface: fx.surface_id("b"),
            target: e,
            split: None,
        },
        Op::MoveSurface {
            surface: fx.surface_id("c"),
            target: slot,
            split: Some((Direction::Horizontal, Edge::After, new_slot)),
        },
        Op::SwapPanes { a: slot, b: e },
        Op::MovePane {
            pane: slot,
            target: e,
            direction: Direction::Horizontal,
            edge: Edge::Before,
            ratio: None,
        },
        Op::ClosePane {
            pane: slot,
            undoable_for_secs: 60,
        },
        Op::ClosePane {
            pane: SlotId(ids[1].get()),
            undoable_for_secs: 0,
        },
        Op::CloseSurface {
            surface: fx.surface_id("d"),
            keep_last: false,
            undoable_for_secs: 0,
        },
        Op::MovePaneToNewTab {
            pane: slot,
            workspace,
            tab: new_tab,
            index: None,
        },
        Op::FloatPane {
            pane: e,
            bounds: paneflow_layout::Bounds {
                x: 0.1,
                y: 0.1,
                width: 0.5,
                height: 0.5,
            },
        },
        Op::ApplyPreset {
            tab,
            preset: paneflow_layout::Preset::EvenVertical,
        },
        Op::Equalize { tab },
        Op::CloseTab {
            tab: Some(tab),
            workspace: None,
            undoable_for_secs: 60,
        },
    ];
    for op in ops {
        let label = op.label();
        let known = fx.model.next_id();
        let mut live = fx.model.clone();
        let mut after_restart = restarted(&fx.model);
        for id in op.new_ids() {
            assert!(after_restart.reserve_exact(id));
        }
        live.apply(op.clone(), 1_000).unwrap();
        after_restart.apply(op, 1_000).unwrap();
        assert_eq!(
            shapes(&live, known),
            shapes(&after_restart, known),
            "{label}"
        );
        assert_eq!(
            shapes(&live, u64::MAX),
            shapes(&restarted(&live), u64::MAX),
            "{label}"
        );
    }
}

#[test]
fn a_snapshot_with_a_group_survives_its_wire_form() {
    let (fx, slot) = grouped(&["a", "b", "c"]);
    let encoded = serde_json::to_value(fx.model.snapshot()).unwrap();
    let node = &encoded["state"]["workspaces"][0]["tabs"][0]["root"];
    assert_eq!(node["kind"], "group");
    assert_eq!(node["id"], slot.get());
    assert_eq!(node["active"], 2);
    assert_eq!(node["panes"][0]["surface"]["definition"]["name"], "a");
    let decoded: Snapshot = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, fx.model.snapshot());
}
