use serde_json::{Value, json};

use super::{Layouts, Revision, applies_an_op_of, items_mut};

pub const REVISION: u32 = 14;

const DETACHED_OPS: &[&str] = &["create_detached", "detach_surface", "place_surface"];

pub fn revision() -> Revision {
    Revision {
        added_methods: &[
            "surface.detach",
            "surface.place",
            "surface.disown",
            "workspace.list_surfaces",
            "workspace.detach",
        ],
        requires,
        up,
        down_result,
        ..Revision::new(REVISION)
    }
}

fn requires(method: &str, payload: &Value) -> bool {
    match method {
        "surface.create" => payload["detached"] == true || !payload["workspace_id"].is_null(),
        "surface.own" => {
            !payload["surface_ids"].is_null()
                || !payload["workspace_id"].is_null() && payload["surface_id"].is_null()
        }
        "client.bootstrap" => ["event_scope", "attach_workspace_ids", "data_tickets"]
            .iter()
            .any(|field| !payload[*field].is_null()),
        _ => applies_an_op_of(DETACHED_OPS, method, payload),
    }
}

fn up(_: &Layouts, method: &str, mut payload: Value) -> Value {
    if method == "client.bootstrap"
        && let Some(params) = payload.as_object_mut()
    {
        params.insert("attach_workspace_ids".to_string(), json!([]));
    }
    payload
}

fn drop_fields(value: &mut Value, fields: &[&str]) {
    if let Some(object) = value.as_object_mut() {
        for field in fields {
            object.remove(*field);
        }
    }
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    match method {
        "surface.create" => drop_fields(&mut result, &["revision"]),
        "surface.own" => drop_fields(&mut result, &["surfaces"]),
        "surface.list" => {
            items_mut(&mut result, "surfaces")
                .for_each(|surface| drop_fields(surface, &["detached"]));
        }
        "surface.describe" => {
            let surface = &mut result["surface"];
            drop_fields(surface, &["placement"]);
            for field in ["tab_id", "slot_id", "pane_id"] {
                if surface[field].is_null() {
                    surface[field] = json!(0);
                }
            }
        }
        "workspace.create" => drop_fields(&mut result, &["workspace_id", "tabs"]),
        "workspace.attach" => drop_fields(&mut result, &["client_id", "view"]),
        "workspace.attach_all" => drop_fields(&mut result, &["client_id", "workspaces"]),
        "client.bootstrap" => {
            drop_fields(
                &mut result,
                &["client_id", "workspace", "attached_workspaces"],
            );
            items_mut(&mut result, "tickets").for_each(|ticket| {
                drop_fields(
                    ticket,
                    &[
                        "workspace_id",
                        "data_ref_id",
                        "subprotocol",
                        "expires_in_ms",
                    ],
                );
            });
        }
        "layout.view" | "layout.attach" | "layout.adopt" => {
            if let Some(state) = result["view"].get_mut("state") {
                items_mut(state, "workspaces")
                    .for_each(|workspace| drop_fields(workspace, &["detached"]));
            }
        }
        _ => {}
    }
    result
}

#[cfg(test)]
mod tests {
    use super::super::History;
    use super::*;

    const OLD: u32 = REVISION - 1;

    fn down(method: &str, result: Value) -> Value {
        History::shipped().down_result(&Layouts::default(), OLD, method, result)
    }

    #[test]
    fn an_older_client_reads_the_answers_it_knows() {
        for (method, now, before) in [
            (
                "surface.create",
                json!({"surface_id": 9, "pane_id": 10, "tab_id": 3, "revision": 4}),
                json!({"surface_id": 9, "pane_id": 10, "tab_id": 3}),
            ),
            (
                "surface.own",
                json!({"owner": "client-1", "surfaces": [{"surface_id": 9}]}),
                json!({"owner": "client-1"}),
            ),
            (
                "surface.describe",
                json!({"surface": {"placement": "detached", "tab_id": null, "slot_id": null, "pane_id": null}}),
                json!({"surface": {"tab_id": 0, "slot_id": 0, "pane_id": 0}}),
            ),
            (
                "workspace.attach",
                json!({"workspace_ids": [1], "event_scope": "workspace", "client_id": "a", "view": {}}),
                json!({"workspace_ids": [1], "event_scope": "workspace"}),
            ),
            (
                "workspace.attach_all",
                json!({"workspace_ids": null, "event_scope": "all", "client_id": "a", "workspaces": []}),
                json!({"workspace_ids": null, "event_scope": "all"}),
            ),
            (
                "workspace.create",
                json!({"workspace_id": 1, "index": 0, "title": "a", "panes": 1, "tabs": []}),
                json!({"index": 0, "title": "a", "panes": 1}),
            ),
            (
                "client.bootstrap",
                json!({"client_id": "a", "status": {}, "workspaces": [], "workspace": null, "view": null,
                    "attached_workspaces": [], "tickets": [{"workspace_id": 1, "surface_id": 2, "session": "s",
                    "data_ref_id": null, "subprotocol": null, "ticket": "t", "expires_in_ms": 1}]}),
                json!({"status": {}, "workspaces": [], "view": null,
                    "tickets": [{"surface_id": 2, "session": "s", "ticket": "t"}]}),
            ),
            (
                "layout.view",
                json!({"view": {"state": {"workspaces": [{"id": 1, "detached": [{"id": 5}]}]}}}),
                json!({"view": {"state": {"workspaces": [{"id": 1}]},
                    "undo": {"records": [], "held": []}}}),
            ),
        ] {
            assert_eq!(down(method, now), before, "{method}");
        }
    }

    #[test]
    fn a_bootstrap_of_an_older_client_attaches_it_to_nothing() {
        let up = |from| {
            History::shipped().up(
                &Layouts::default(),
                from,
                "client.bootstrap",
                json!({"preferred_workspace_id": 1}),
            )
        };
        assert_eq!(up(OLD)["attach_workspace_ids"], json!([]));
        assert_eq!(up(REVISION).get("attach_workspace_ids"), None);
    }

    #[test]
    fn what_a_server_without_detached_surfaces_cannot_do_names_this_revision() {
        let history = History::shipped();
        for (method, payload) in [
            ("surface.detach", json!({"surface_id": 1})),
            ("layout.apply", json!({"ops": [{"op": "detach_surface"}]})),
            ("surface.create", json!({"detached": true})),
            ("surface.own", json!({"workspace_id": 1})),
            (
                "surface.own",
                json!({"workspace_id": 1, "surface_ids": [2]}),
            ),
            ("client.bootstrap", json!({"event_scope": "all"})),
        ] {
            assert_eq!(
                history.request_since(method, &payload),
                REVISION,
                "{method}"
            );
        }
        for (method, payload) in [
            ("surface.own", json!({"workspace_id": 1, "surface_id": 2})),
            ("client.bootstrap", json!({})),
        ] {
            assert!(
                history.request_since(method, &payload) < REVISION,
                "{method}"
            );
        }
    }
}
