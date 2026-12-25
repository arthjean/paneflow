use paneflow_api::targets::{LayoutPlaces, SurfacePlace, TabPlace, WorkspacePlace};
use paneflow_layout::{State, Surface, Tab, Workspace};

pub(super) fn places_of(state: &State) -> LayoutPlaces {
    LayoutPlaces {
        active_workspace: state
            .workspaces
            .get(state.active_workspace)
            .map(|workspace| workspace.id.0),
        workspaces: state.workspaces.iter().map(workspace_place).collect(),
    }
}

fn workspace_place(workspace: &Workspace) -> WorkspacePlace {
    WorkspacePlace {
        id: workspace.id.0,
        durable_id: workspace
            .extras
            .durable_id
            .as_ref()
            .map(ToString::to_string),
        label: workspace.title.clone(),
        active_tab: workspace.active_tab().map(|tab| tab.id.0),
        tabs: workspace.tabs.iter().map(tab_place).collect(),
        detached: workspace
            .detached
            .iter()
            .map(|surface| surface_place(surface, None))
            .collect(),
    }
}

fn tab_place(tab: &Tab) -> TabPlace {
    TabPlace {
        id: tab.id.0,
        label: tab.name.clone(),
        focused: tab
            .slot_in_front()
            .and_then(|slot| tab.slot(slot)?.active_surface())
            .map(|surface| surface.id.0),
        surfaces: tab
            .slots()
            .flat_map(|slot| {
                let layer = tab.layer_of(slot.id).map(|layer| layer.id.0);
                slot.surfaces()
                    .map(move |surface| surface_place(surface, layer))
            })
            .collect(),
    }
}

fn surface_place(surface: &Surface, layer: Option<u64>) -> SurfacePlace {
    SurfacePlace {
        id: surface.id.0,
        layer,
        session: surface.session().map(ToString::to_string),
        label: surface.display_name().map(str::to_owned),
    }
}
