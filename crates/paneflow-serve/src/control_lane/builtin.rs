use std::sync::Arc;

use paneflow_api::{
    Principal,
    methods::{config::KeyBindingRow, surface::SplitDirection},
};
use paneflow_host::worker_lane::{BindingOutcome, ERR_NOT_FOUND, LaneError};
use paneflow_layout::{NewNode, NewPane, NewSurface, NewTab, Op, Preset, SlotId, SurfaceId, TabId};
use serde_json::json;

use crate::layout_authority::{ConnectionId, PLACEHOLDER_FLOOR};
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
];

pub fn server_actions() -> impl Iterator<Item = &'static str> {
    ON_THE_SERVER.iter().copied()
}

pub fn runs_on_server(name: &str) -> bool {
    destination(name).is_some_and(|action| action != Action::Client)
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
        _ => paneflow_api::default_bindings::context_for(name).map(|_| Action::Client)?,
    })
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
        Action::Split(direction) => {
            crate::structural::split_by_key(worker, principal, surface, direction)
        }
        action => {
            let shows = matches!(
                action,
                Action::NewTab
                    | Action::NextTab
                    | Action::PreviousTab
                    | Action::Undo
                    | Action::Zoom
            );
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
                                    None, None, None, None, None,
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
                Action::Equalize => Op::Equalize { tab },
                Action::Layout(preset) => Op::ApplyPreset { tab, preset },
                Action::Client | Action::Split(_) | Action::Session(_) => unreachable!(),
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
                "new_space",
                "move_workspace_to_space",
                "fork_conversation",
                "check_for_updates",
                "clone_repository",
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
