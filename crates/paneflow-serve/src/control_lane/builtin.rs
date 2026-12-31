use std::sync::Arc;

use paneflow_api::{
    Principal,
    methods::{config::KeyBindingRow, surface::SplitDirection},
};
use paneflow_host::worker_lane::{BindingOutcome, ERR_NOT_FOUND, LaneError};
use paneflow_layout::{
    NewNode, NewPane, NewSurface, NewTab, Op, Preset, SlotId, State, Step, SurfaceId, TabId,
    Toward, WorkspaceId,
};
use serde_json::json;

use crate::focus_history::Walked;
use crate::layout_authority::{ConnectionId, PLACEHOLDER_FLOOR};
use crate::navigation::{Motion, go_to, show_pane};
use crate::server::Worker;

#[derive(Debug, PartialEq)]
enum Action {
    Split(SplitDirection),
    Session(&'static str),
    NewTab,
    NextTab,
    PreviousTab,
    Undo,
    Zoom,
    Equalize,
    Layout(Preset),
    Focus(Motion),
    Walk(Walked),
    Client,
}

const ON_THE_SERVER: &[&str] = &[
    "split_horizontally",
    "split_vertically",
    "clear_scroll_history",
    "reset_terminal",
    "stop_session",
    "new_tab",
    "next_tab",
    "previous_tab",
    "undo_close_pane",
    "toggle_zoom",
    "split_equalize",
    "layout_even_horizontal",
    "layout_even_vertical",
    "layout_main_vertical",
    "layout_tiled",
    "focus_left",
    "focus_right",
    "focus_up",
    "focus_down",
    "focus_next_pane",
    "focus_previous_pane",
    "focus_back",
    "focus_forward",
];

pub fn server_actions() -> impl Iterator<Item = &'static str> {
    ON_THE_SERVER.iter().copied()
}

pub fn runs_on_server(name: &str) -> bool {
    destination(name).is_some_and(|action| action != Action::Client)
}

pub fn starts_at_the_focused_pane(name: &str) -> bool {
    matches!(destination(name), Some(Action::Focus(_)))
}

pub(super) fn is_client(name: &str) -> bool {
    destination(name) == Some(Action::Client)
}

fn destination(name: &str) -> Option<Action> {
    Some(match name {
        "split_horizontally" => Action::Split(SplitDirection::Horizontal),
        "split_vertically" => Action::Split(SplitDirection::Vertical),
        "clear_scroll_history" => Action::Session("session.clear_history"),
        "reset_terminal" => Action::Session("session.reset"),
        "stop_session" => Action::Session("session.stop"),
        "new_tab" => Action::NewTab,
        "next_tab" => Action::NextTab,
        "previous_tab" => Action::PreviousTab,
        "undo_close_pane" => Action::Undo,
        "toggle_zoom" => Action::Zoom,
        "split_equalize" => Action::Equalize,
        "layout_even_horizontal" => Action::Layout(Preset::EvenHorizontal),
        "layout_even_vertical" => Action::Layout(Preset::EvenVertical),
        "layout_main_vertical" => Action::Layout(Preset::MainVertical),
        "layout_tiled" => Action::Layout(Preset::Tiled),
        "focus_left" => Action::Focus(Motion::Toward(Toward::Left)),
        "focus_right" => Action::Focus(Motion::Toward(Toward::Right)),
        "focus_up" => Action::Focus(Motion::Toward(Toward::Up)),
        "focus_down" => Action::Focus(Motion::Toward(Toward::Down)),
        "focus_next_pane" => Action::Focus(Motion::Pane(Step::Next)),
        "focus_previous_pane" => Action::Focus(Motion::Pane(Step::Previous)),
        "focus_back" => Action::Walk(Walked::Back),
        "focus_forward" => Action::Walk(Walked::Forward),
        _ => paneflow_api::default_bindings::context_for(name).map(|_| Action::Client)?,
    })
}

fn tab_folder(worker: &Worker, state: &State, surface: SurfaceId) -> Option<std::path::PathBuf> {
    use paneflow_launch::cwd::{process_folder, reported_folder};

    let source = state.surface(surface)?;
    if !source.definition.is_terminal() || source.definition.host.is_some() {
        return None;
    }
    let session = source
        .session()
        .and_then(|session| worker.core.host().inspect(session).ok());
    let Some(session) = session else {
        return source.definition.cwd.as_deref().and_then(reported_folder);
    };
    let manifest = session.manifest;
    if manifest.launch.host.is_some() {
        return None;
    }
    let foreground = manifest.facts.foreground.as_ref();
    manifest
        .current_cwd
        .as_deref()
        .and_then(reported_folder)
        .or_else(|| {
            if !session.live {
                return None;
            }
            process_folder(foreground.map(|p| p.pid), manifest.process.as_ref()?.pid)
        })
        .or_else(|| foreground?.cwd.as_deref().and_then(reported_folder))
        .or_else(|| reported_folder(&manifest.cwd))
}

pub(super) fn dispatch(
    worker: &Arc<Worker>,
    principal: &Principal,
    client: ConnectionId,
    (workspace, surface): (u64, u64),
    binding: KeyBindingRow,
) -> Result<BindingOutcome, LaneError> {
    let action = destination(&binding.action).ok_or_else(|| LaneError {
        code: ERR_NOT_FOUND,
        message: format!("unknown action {}", binding.action),
        data: None,
    })?;
    let result = match action {
        Action::Session(method) => return Ok(BindingOutcome::Session(method)),
        Action::Client => {
            return Ok(BindingOutcome::Client {
                action: binding.action,
                args: binding.args,
            });
        }
        Action::Split(direction) => worker.noting_visits(Some(client), || {
            crate::structural::split_by_key(worker, principal, surface, direction)
        }),
        Action::Walk(way) => return walk_the_visits(worker, principal, client, way),
        action => {
            let shows = matches!(
                action,
                Action::NewTab
                    | Action::NextTab
                    | Action::PreviousTab
                    | Action::Undo
                    | Action::Zoom
                    | Action::Focus(_)
            );
            let surface = if surface == 0 && matches!(action, Action::Focus(_)) {
                shown_surface(worker, WorkspaceId(workspace)).unwrap_or_default()
            } else {
                surface
            };
            let state = worker.layout.current_state();
            let at = state
                .find_surface(SurfaceId(surface))
                .filter(|at| at.workspace.get() == workspace)
                .ok_or_else(|| LaneError {
                    code: ERR_NOT_FOUND,
                    message: format!("no surface {surface} in workspace {workspace}"),
                    data: None,
                })?;
            let ws = &state.workspaces[at.workspace_index];
            let (tab, tab_index) = (at.tab, at.tab_index);
            let op = match action {
                Action::NewTab => Op::OpenTab {
                    workspace: ws.id,
                    tab: NewTab {
                        id: TabId(PLACEHOLDER_FLOOR),
                        name: None,
                        worktree: None,
                        root: Some(NewNode::Pane(NewPane {
                            id: SlotId(PLACEHOLDER_FLOOR + 1),
                            active: 0,
                            surfaces: vec![NewSurface {
                                id: SurfaceId(PLACEHOLDER_FLOOR + 2),
                                definition: crate::structural::terminal_definition(
                                    tab_folder(worker, &state, SurfaceId(surface)).as_deref(),
                                    None,
                                    None,
                                    None,
                                    None,
                                ),
                            }],
                        })),
                    },
                    fill_empty_active: false,
                    focus: true,
                },
                Action::NextTab | Action::PreviousTab => {
                    let count = ws.tabs.len();
                    let step = if action == Action::NextTab {
                        1
                    } else {
                        count - 1
                    };
                    Op::SelectTab {
                        tab: ws.tabs[(tab_index + step) % count].id,
                    }
                }
                Action::Undo => Op::UndoClose { tab: None },
                Action::Zoom => Op::SetZoom {
                    tab,
                    pane: ws.tabs[tab_index]
                        .zoom_covering(at.slot)
                        .is_none()
                        .then_some(at.slot),
                },
                Action::Focus(motion) => {
                    let held = &ws.tabs[tab_index];
                    match worker.slot_reached(Some(client), held, at.slot, motion, false) {
                        Some(reached) => show_pane(reached, motion),
                        None => return Ok(BindingOutcome::Handled),
                    }
                }
                Action::Equalize => Op::Equalize { tab },
                Action::Layout(preset) => Op::ApplyPreset { tab, preset },
                Action::Client | Action::Split(_) | Action::Session(_) | Action::Walk(_) => {
                    unreachable!()
                }
            };
            let workspace = ws.id;
            crate::registry::registry()
                .and_then(|registry| {
                    registry.call(
                        worker,
                        "layout.apply",
                        &json!({"ops":[op]}),
                        principal,
                        Some(client),
                    )
                })
                .map_err(super::lane_error)?;
            return Ok(shows
                .then(|| shown_surface(worker, workspace))
                .flatten()
                .map_or(BindingOutcome::Handled, |surface| BindingOutcome::Shown {
                    surface,
                }));
        }
    };
    result.map_err(super::lane_error)?;
    Ok(BindingOutcome::Handled)
}

fn walk_the_visits(
    worker: &Arc<Worker>,
    principal: &Principal,
    client: ConnectionId,
    way: Walked,
) -> Result<BindingOutcome, LaneError> {
    let Some(mut walk) = worker.walk_of(client) else {
        return Ok(BindingOutcome::Handled);
    };
    while let Some(surface) = walk.step(way) {
        let ops = |state: &State| Some(json!({"ops": go_to(state, surface)?}));
        let Some(ops) = ops(&worker.layout.current_state()) else {
            continue;
        };
        let shown = crate::registry::registry().and_then(|registry| {
            registry.call(worker, "layout.apply", &ops, principal, Some(client))
        });
        match shown {
            Ok(_) => {}
            Err(_) if go_to(&worker.layout.current_state(), surface).is_none() => continue,
            Err(error) => return Err(super::lane_error(error)),
        }
        worker.walk_on(client, walk);
        return Ok(BindingOutcome::Shown {
            surface: surface.get(),
        });
    }
    Ok(BindingOutcome::Handled)
}

pub(super) fn shown_surface(
    worker: &Worker,
    workspace: paneflow_layout::WorkspaceId,
) -> Option<u64> {
    let state = worker.layout.current_state();
    let ws = state.workspaces.iter().find(|ws| ws.id == workspace)?;
    let tab = ws.tabs.get(ws.active_tab)?;
    Some(tab.slot(tab.slot_in_front()?)?.active_surface()?.id.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_api::default_bindings::{
        DEFAULTS, MACOS_PLATFORM_DEFAULTS, OTHER_PLATFORM_DEFAULTS,
    };

    #[test]
    fn every_platform_binding_has_a_reviewed_destination() {
        let mut server = std::collections::BTreeSet::new();
        for action in DEFAULTS
            .iter()
            .chain(MACOS_PLATFORM_DEFAULTS)
            .chain(OTHER_PLATFORM_DEFAULTS)
            .map(|row| row.action_name)
            .chain([
                "stop_session",
                "new_session",
                "new_space",
                "move_workspace_to_space",
                "fork_conversation",
                "check_for_updates",
                "clone_repository",
                "forward_port",
                "close_port_forward",
                "enter_mode",
                "exit_mode",
                "exit_all_modes",
            ])
        {
            assert!(destination(action).is_some(), "{action}");
            if runs_on_server(action) {
                server.insert(action);
            }
        }
        assert_eq!(server, server_actions().collect());
        assert_eq!(destination("not_an_action"), None);
        assert!(!runs_on_server("not_an_action"));
    }
}
