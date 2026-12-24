#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};

use crate::common::Fixture;
use crate::model::{Rng, check_invariants};
use paneflow_config::schema::SessionId;
use paneflow_layout::{
    Bounds, Direction, Edge, Effect, LayerId, Model, NewNode, Node, Op, PaneId, Slot, SlotId, Tab,
    TabId, Workspace, WorkspaceId, export, load,
};

const SEEDS: [u64; 12] = [
    3, 7, 11, 19, 42, 101, 577, 1_009, 4_242, 9_001, 65_537, 777_777,
];
const STEPS: usize = 400;

fn slots(model: &Model) -> impl Iterator<Item = Slot<'_>> {
    model.state().workspaces.iter().flat_map(Workspace::slots)
}

fn kept_sessions(model: &Model) -> BTreeSet<String> {
    slots(model)
        .flat_map(|slot| slot.panes)
        .filter_map(|pane| pane.surface.session().cloned())
        .chain(model.held_sessions())
        .map(|session| session.to_string())
        .collect()
}

fn places(model: &Model) -> BTreeMap<SlotId, (Vec<PaneId>, usize)> {
    slots(model)
        .map(|slot| {
            let panes = slot.panes.iter().map(|pane| pane.id).collect();
            (slot.id, (panes, slot.active))
        })
        .collect()
}

fn any_name(rng: &mut Rng, model: &Model) -> Option<SlotId> {
    let known: Vec<SlotId> = slots(model)
        .flat_map(|slot| {
            let panes = slot.panes.iter().map(|pane| SlotId(pane.id.get()));
            std::iter::once(slot.id).chain(panes)
        })
        .collect();
    known.get(rng.below(known.len())).copied()
}

fn any_layer(rng: &mut Rng, model: &Model) -> Option<LayerId> {
    let tabs = model.state().workspaces.iter().flat_map(|ws| &ws.tabs);
    let known: Vec<LayerId> = tabs
        .flat_map(|tab| &tab.floating)
        .map(|layer| layer.id)
        .collect();
    known.get(rng.below(known.len())).copied()
}

fn new_node(fx: &mut Fixture, rng: &mut Rng) -> NewNode {
    let mut pane = |grouped: usize| -> NewNode {
        let first = fx.model.next_id();
        let names: Vec<String> = (0..=grouped).map(|n| format!("n{first}x{n}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        fx.pane(&names).into()
    };
    if rng.below(3) > 0 {
        return pane(rng.below(3));
    }
    NewNode::Split {
        direction: direction(rng),
        ratios: [
            [0.4, 0.6],
            [5.0, 5.0],
            [0.0, 1.0],
            [f32::INFINITY, 1.0],
            [-3.0, 1.0],
        ][rng.below(5)]
        .into(),
        children: vec![pane(0), pane(rng.below(2))],
    }
}

fn direction(rng: &mut Rng) -> Direction {
    [Direction::Vertical, Direction::Horizontal][rng.below(2)]
}

fn edge(rng: &mut Rng) -> Edge {
    [Edge::Before, Edge::After][rng.below(2)]
}

fn ratio(rng: &mut Rng) -> Option<f32> {
    [
        None,
        Some(0.2),
        Some(0.7),
        Some(1e-20),
        Some(f32::NAN),
        Some(-1.0),
    ][rng.below(6)]
}

fn next_op(fx: &mut Fixture, rng: &mut Rng) -> Option<Op> {
    let held = fx.model.clone();
    let named = |rng: &mut Rng| any_name(rng, &held);
    let layer = |rng: &mut Rng| any_layer(rng, &held);
    let tabs: Vec<&Tab> = held
        .state()
        .workspaces
        .iter()
        .flat_map(|ws| &ws.tabs)
        .collect();
    let tab = tabs.get(rng.below(tabs.len())).map(|tab| tab.id);
    let surfaces: Vec<_> = slots(&held).flat_map(|slot| slot.panes).collect();
    let surface = surfaces.get(rng.below(surfaces.len()))?.surface.id;
    let bounds = Bounds {
        x: rng.below(5) as f32 / 10.0,
        y: 0.1,
        width: 0.5,
        height: 0.5,
    };
    Some(match rng.below(24) {
        0 | 1 => Op::Split {
            target: named(rng)?,
            direction: direction(rng),
            edge: edge(rng),
            pane: new_node(fx, rng),
            focus: rng.below(2) == 0,
            ratio: ratio(rng),
        },
        2..=4 => {
            let name = format!("n{}", fx.model.next_id());
            Op::AddSurface {
                pane: named(rng)?,
                surface: Box::new(fx.surface(&name)),
            }
        }
        5 => Op::ReorderPane {
            pane: named(rng)?,
            to: rng.below(4),
        },
        6..=8 => Op::MovePane {
            pane: named(rng)?,
            target: named(rng)?,
            direction: direction(rng),
            edge: edge(rng),
            ratio: ratio(rng),
        },
        9 | 10 => Op::SwapPanes {
            a: named(rng)?,
            b: named(rng)?,
        },
        11 => Op::MoveSurface {
            surface,
            target: named(rng)?,
            split: None,
        },
        12 => Op::MoveSurface {
            surface,
            target: named(rng)?,
            split: Some((direction(rng), edge(rng), SlotId(fx.model.reserve()))),
        },
        13 => Op::ResizePane {
            before: named(rng)?,
            after: named(rng)?,
            direction: direction(rng),
            ratio: 0.3,
        },
        14 => Op::ZoomPane {
            pane: named(rng),
            tab: None,
            zoom: [None, Some(true), Some(false)][rng.below(3)],
        },
        15 => Op::ZoomPane {
            pane: None,
            tab,
            zoom: Some(false),
        },
        16 => Op::FloatPane {
            pane: named(rng)?,
            bounds,
        },
        17 => Op::OpenFloating {
            tab,
            pane: new_node(fx, rng),
            bounds,
            focus: rng.below(2) == 0,
        },
        18 => Op::RaiseLayer {
            layer: layer(rng)?,
            above: layer(rng).filter(|_| rng.below(2) == 0),
        },
        19 => Op::LowerLayer {
            layer: layer(rng)?,
            below: layer(rng).filter(|_| rng.below(2) == 0),
        },
        20 => Op::DockPane { pane: named(rng)? },
        21 => Op::MovePaneToNewTab {
            pane: named(rng)?,
            workspace: held.state().workspaces[rng.below(held.state().workspaces.len())].id,
            tab: paneflow_layout::TabId(fx.model.reserve()),
            index: None,
        },
        22 => Op::UndoClose { tab: None },
        _ => Op::ClosePane {
            pane: named(rng)?,
            undoable_for_secs: if rng.below(4) > 0 { 60 } else { 0 },
        },
    })
}

fn closing_then_undoing_restores_the_group(model: &Model, closed: SlotId, now: u64, label: &str) {
    let mut trial = model.clone();
    let Some(slot) = trial
        .state()
        .slot(closed)
        .or_else(|| trial.state().slot_of_pane(PaneId(closed.get())))
        .map(|slot| slot.id)
    else {
        return;
    };
    let before = places(&trial)[&slot].clone();
    let held = placed(&trial);
    let op = Op::ClosePane {
        pane: closed,
        undoable_for_secs: 60,
    };
    trial.apply(op, now).unwrap();
    trial.apply(Op::UndoClose { tab: None }, now).unwrap();
    assert_eq!(places(&trial).get(&slot), Some(&before), "{label}");
    assert_eq!(placed(&trial), held, "{label}");
}

type PlacedTab = (TabId, Option<Node>, Vec<(LayerId, Bounds, Node)>);

fn placed(model: &Model) -> Vec<(WorkspaceId, Vec<PlacedTab>)> {
    let tab = |tab: &Tab| {
        let floating = tab.floating.iter();
        let layers = floating.map(|layer| (layer.id, layer.bounds, layer.root.clone()));
        (tab.id, tab.root.clone(), layers.collect())
    };
    let workspaces = model.state().workspaces.iter();
    workspaces
        .map(|ws| (ws.id, ws.tabs.iter().map(tab).collect()))
        .collect()
}

fn shape(model: &Model) -> Vec<String> {
    let tabs = model.state().workspaces.iter().flat_map(|ws| &ws.tabs);
    tabs.flat_map(Tab::roots)
        .map(|root: &Node| {
            let slots = root.slots();
            let described = slots.iter().map(|slot| {
                let surfaces: Vec<_> = slot.surfaces().map(|surface| surface.id.get()).collect();
                format!("{}:{surfaces:?}@{}", slot.id, slot.active)
            });
            described.collect::<Vec<_>>().join(" ")
        })
        .collect()
}

fn shares_are_sound(model: &Model) -> bool {
    fn sound(node: &Node) -> bool {
        let Node::Split(split) = node else {
            return true;
        };
        let total: f32 = split.children.iter().map(|child| child.ratio).sum();
        (total - 1.0).abs() < 1e-3
            && split
                .children
                .iter()
                .all(|child| child.ratio > 0.0 && sound(&child.node))
    }
    let mut tabs = model.state().workspaces.iter().flat_map(|ws| &ws.tabs);
    tabs.all(|tab| {
        tab.roots().all(sound) && tab.floating.iter().all(|layer| layer.bounds.fits_the_tab())
    })
}

#[test]
fn random_sequences_over_groups_and_layers_keep_every_program_and_place() {
    let mut accepted: BTreeMap<&'static str, usize> = BTreeMap::new();
    for seed in SEEDS {
        let mut fx = Fixture::new();
        fx.workspace("alpha", "a");
        fx.workspace("beta", "b");
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        for step in 0..STEPS {
            if slots(&fx.model).next().is_none() {
                let first = format!("n{}", fx.model.next_id());
                fx.workspace("again", &first);
            }
            let Some(op) = next_op(&mut fx, &mut rng) else {
                continue;
            };
            let name = op.label();
            let label = format!("seed {seed} step {step}: {op:?}");
            if let Op::ClosePane { pane, .. } = op {
                closing_then_undoing_restores_the_group(&fx.model, pane, fx.now, &label);
            }
            let creates = op.creates();
            let before = fx.model.clone();
            let known = kept_sessions(&before);
            match fx.model.apply(op, fx.now) {
                Err(_) => assert_eq!(fx.model.state(), before.state(), "{label}"),
                Ok(applied) => {
                    *accepted.entry(name).or_default() += 1;
                    let stopped: BTreeSet<String> = applied
                        .effects
                        .iter()
                        .filter_map(|effect| match effect {
                            Effect::Stop { session } => Some(session),
                            _ => None,
                        })
                        .map(SessionId::to_string)
                        .collect();
                    let now = kept_sessions(&fx.model);
                    let lost: BTreeSet<String> = known.difference(&now).cloned().collect();
                    assert_eq!(lost, stopped, "{label}");
                    assert!(creates || now.is_subset(&known), "{label}");
                    let (old, new) = (places(&before), places(&fx.model));
                    let arrived = new.keys().filter(|slot| !old.contains_key(slot));
                    assert_eq!(
                        applied
                            .outcome
                            .created_slots
                            .iter()
                            .collect::<BTreeSet<_>>(),
                        arrived.collect(),
                        "{label}"
                    );
                }
            }
            check_invariants(&fx.model);
            assert!(shares_are_sound(&fx.model), "{label}");
            if step % 50 == 49 {
                let again = load(&export(&fx.model));
                assert_eq!(again.reassigned, 0, "{label}");
                assert_eq!(shape(&again.model), shape(&fx.model), "{label}");
            }
        }
    }
    for name in [
        "add_surface",
        "close_pane",
        "dock_pane",
        "float_pane",
        "lower_layer",
        "move_pane",
        "move_pane_to_new_tab",
        "move_surface",
        "open_floating",
        "raise_layer",
        "reorder_pane",
        "resize_pane",
        "split",
        "swap_panes",
        "undo_close",
        "zoom_pane",
    ] {
        assert!(
            accepted.contains_key(name),
            "{name} never went through: {accepted:?}"
        );
    }
}
