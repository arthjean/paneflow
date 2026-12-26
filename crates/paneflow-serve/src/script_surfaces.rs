use std::collections::HashMap;

use paneflow_api::surface_numbers::{
    TerminalPlace, layout_surface_as_the_host_names_it, surface_typed_in,
};
use paneflow_host::control::answer_about_surface;
use paneflow_ipc_client::host_control::ERR_SESSION_NOT_FOUND;
use paneflow_layout::{State, SurfaceId};
use paneflow_script::CallError;
use serde_json::{Value, json};

use crate::server::Worker;

pub(crate) fn ask_the_host(
    worker: &Worker,
    method: &str,
    params: Value,
    ask: impl FnOnce(Value) -> Result<Value, CallError>,
) -> Result<Value, CallError> {
    let named = params["surface_id"].as_u64();
    let invalid =
        |message: String| CallError::new(format!("{method}: {message}"), CallError::INVALID_PARAMS);
    if let Some(surface) = surface_typed_in(method, &params)
        && worker
            .layout
            .a_window_draws_the_document(SurfaceId(surface))
    {
        return Err(invalid(format!(
            "surface {surface} shows a document, which takes no input: name a terminal instead"
        )));
    }
    let asked = layout_surface_as_the_host_names_it(method, params, |surface| {
        let ids = worker.layout.surface_ids(SurfaceId(surface))?;
        Some(TerminalPlace {
            workspace: ids.workspace_id?,
            session: ids.session?,
        })
    })
    .map_err(|refused| invalid(refused.to_string()))?;
    let session = asked["session"].as_str().map(str::to_string);
    let answer = ask(asked).map_err(|error| match (named, session) {
        (Some(surface), Some(session)) if error.code == ERR_SESSION_NOT_FOUND => CallError::new(
            format!("{method}: surface {surface} (session {session}) has left this host"),
            error.code,
        ),
        _ => error,
    })?;
    Ok(match (method, named) {
        ("surface.list", _) => listed_in_the_layout(&worker.layout.current_state(), answer),
        ("fleet.list", _) => agents_in_the_layout(&worker.layout.current_state(), answer),
        (_, Some(surface)) => answer_about_surface(answer, json!(surface)),
        _ => answer,
    })
}

struct Row {
    surface: u64,
    workspace: u64,
    tab: Option<(u64, Option<String>)>,
}

fn rows_by_session(state: &State) -> HashMap<String, Row> {
    let mut rows = HashMap::new();
    for workspace in &state.workspaces {
        for surface in workspace.surfaces() {
            let Some(session) = surface.session() else {
                continue;
            };
            let tab = state.find_surface(surface.id).map(|at| {
                let tab = workspace.tabs.iter().find(|tab| tab.id == at.tab);
                (at.tab.get(), tab.and_then(|tab| tab.name.clone()))
            });
            rows.insert(
                session.to_string(),
                Row {
                    surface: surface.id.get(),
                    workspace: workspace.id.get(),
                    tab,
                },
            );
        }
    }
    rows
}

fn listed_in_the_layout(state: &State, mut answer: Value) -> Value {
    let known = rows_by_session(state);
    if let Some(rows) = answer["surfaces"].as_array_mut() {
        rows.retain_mut(|row| {
            let Some(held) = row["session"].as_str().and_then(|id| known.get(id)) else {
                return false;
            };
            let (tab, title) = held.tab.clone().unzip();
            row["surface_id"] = json!(held.surface);
            row["workspace_id"] = json!(held.workspace);
            row["tab_id"] = json!(tab);
            row["tab_title"] = json!(title.flatten());
            true
        });
        answer["pane_count"] = json!(rows.len());
    }
    answer
}

fn agents_in_the_layout(state: &State, mut answer: Value) -> Value {
    let known = rows_by_session(state);
    for agent in answer["agents"].as_array_mut().into_iter().flatten() {
        let held = agent["session"].as_str().and_then(|id| known.get(id));
        agent["surface_id"] = json!(held.map(|held| held.surface));
    }
    answer
}
