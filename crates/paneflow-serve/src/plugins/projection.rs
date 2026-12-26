use paneflow_api::methods::surface_type::Placement;
use paneflow_layout::SurfaceId;
use paneflow_plugin::protocol::SURFACE_CALLBACK_WAIT;
use serde::Serialize;
use serde_json::Value;

use super::action::SurfaceAction;
use crate::surface_types::SurfaceHandle;

#[derive(Serialize)]
struct OwnSurface {
    surface_id: u64,
    workspace_id: u64,
    placement: Placement,
    #[serde(skip_serializing_if = "Option::is_none")]
    tab_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    layer_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    slot_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pane_id: Option<u64>,
    #[serde(rename = "type")]
    type_name: String,
    variant: String,
    label: String,
}

pub(super) fn prepare(handle: &SurfaceHandle) -> Result<(Value, SurfaceAction), String> {
    let worker = handle.running_worker().map_err(|error| error.message)?;
    let action = SurfaceAction::watch(&worker, handle.id(), SURFACE_CALLBACK_WAIT)?;
    let state = worker.layout.current_state();
    let surface = SurfaceId(handle.id());
    let (shown, workspace) = state
        .surface(surface)
        .zip(state.workspace_of_surface(surface))
        .ok_or("the surface is not currently in the layout")?;
    let at = state.find_surface(surface);
    let layer = at.and_then(|at| state.tab(at.tab)?.layer_of(at.slot));
    let facts = worker.surfaces.facts(&shown.definition);
    let value = serde_json::to_value(OwnSurface {
        surface_id: handle.id(),
        workspace_id: workspace.id.get(),
        placement: match (at, layer) {
            (None, _) => Placement::Detached,
            (Some(_), Some(_)) => Placement::Floating,
            (Some(_), None) => Placement::Tiled,
        },
        tab_id: at.map(|at| at.tab.get()),
        layer_id: layer.map(|layer| layer.id.get()),
        slot_id: at.map(|at| at.slot.get()),
        pane_id: at.map(|at| at.pane.get()),
        type_name: facts.type_name,
        variant: facts.variant,
        label: facts.label,
    })
    .map_err(|error| error.to_string())?;
    handle.running_worker().map_err(|error| error.message)?;
    Ok((value, action))
}
