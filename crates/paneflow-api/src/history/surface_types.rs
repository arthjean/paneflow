use serde_json::{Value, json};

use super::groups::items_mut;
use super::{EventMessage, Layouts, MACHINES_REVISION, Revision};

pub const REVISION: u32 = MACHINES_REVISION + 1;

pub fn revision() -> Revision {
    Revision {
        added_methods: &[
            "surface_type.list",
            "surface.create",
            "surface.call",
            "surface.describe",
            "surface.actions",
        ],
        added_events: &["surface.emitted", "surface_types_changed"],
        down_result,
        down_event,
        ..Revision::new(REVISION)
    }
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    match method {
        "workspace.view" => down_view(&mut result),
        "client.bootstrap" => down_view(&mut result["view"]),
        "layout.view" | "layout.attach" | "layout.adopt" => {
            for part in ["state", "undo"] {
                if let Some(part) = result["view"].get_mut(part) {
                    down_definitions(part);
                }
            }
        }
        "layout.apply" | "layout.launch" => {
            items_mut(&mut result, "events").for_each(down_payload);
        }
        _ => {}
    }
    result
}

fn down_event(_: &Layouts, mut event: EventMessage) -> Option<EventMessage> {
    down_payload(&mut event.payload);
    Some(event)
}

fn down_payload(payload: &mut Value) {
    if matches!(
        payload["type"].as_str(),
        Some("surface.created" | "surface.closed")
    ) && payload["data"].is_object()
    {
        payload["data"] = json!({});
    }
}

fn old_type(name: &Value) -> Value {
    match name.as_str() {
        Some("document") => json!("markdown"),
        _ => name.clone(),
    }
}

fn down_view(view: &mut Value) {
    if !view.is_object() {
        return;
    }
    for tab in items_mut(view, "tabs") {
        for pane in items_mut(tab, "panes") {
            let Some(surface) = pane["surface"].as_object_mut() else {
                continue;
            };
            for field in ["variant", "ui", "drag", "drop", "live"] {
                surface.remove(field);
            }
            let kind = surface.remove("type").unwrap_or_default();
            surface.insert("kind".to_string(), old_type(&kind));
        }
    }
    if let Some(layout) = view.get_mut("layout") {
        down_definitions(layout);
    }
}

fn down_definitions(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(down_definitions),
        Value::Object(fields) => {
            for (name, field) in fields {
                match (name.as_str(), field.as_object_mut()) {
                    ("definition", Some(definition)) => {
                        for added in ["variant", "options", "ui"] {
                            definition.remove(added);
                        }
                        if let Some(kind) = definition.get_mut("surface_type") {
                            *kind = old_type(kind);
                        }
                    }
                    _ => down_definitions(field),
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::super::History;
    use super::*;

    const OLD: u32 = REVISION - 1;

    fn down(method: &str, result: Value) -> Value {
        History::shipped().down_result(&Layouts::default(), OLD, method, result)
    }

    fn definition(kind: &str) -> Value {
        json!({"surface_type": kind, "variant": "one", "options": {"a": 1}, "ui": [kind], "path": "a.md"})
    }

    #[test]
    fn an_older_client_reads_a_document_under_its_former_name_without_the_new_fields() {
        let view = json!({
            "tabs": [{"tab_id": 2, "panes": [{"pane_id": 3, "slot_id": 4, "surface": {
                "surface_id": 5, "type": "document", "variant": "document.markdown",
                "name": null, "owner": null, "session": null,
                "ui": ["document"], "drag": [], "drop": [], "live": true,
            }}]}],
            "layout": {"tabs": [{"root": {"surface": {"id": 5, "definition": definition("document")}}}]},
        });
        let old = down("workspace.view", view.clone());
        assert_eq!(
            old["tabs"][0]["panes"][0]["surface"],
            json!({"surface_id": 5, "kind": "markdown", "name": null, "owner": null, "session": null})
        );
        let before = json!({"surface_type": "markdown", "path": "a.md"});
        assert_eq!(
            old["layout"]["tabs"][0]["root"]["surface"]["definition"],
            before
        );
        assert_eq!(down("client.bootstrap", json!({"view": view}))["view"], old);
        assert_eq!(
            down("client.bootstrap", json!({"view": null}))["view"],
            Value::Null
        );
        let undo = json!({"records": [{"pane": {"surface": {"id": 5, "definition": definition("document")}}}]});
        let old = down("layout.view", json!({"view": {"state": {}, "undo": undo}}));
        assert_eq!(
            old["view"]["undo"]["records"][0]["pane"]["surface"]["definition"],
            before
        );
    }

    #[test]
    fn an_older_client_hears_that_a_surface_came_or_went_without_the_new_data() {
        let event = |kind: &str, data: Value| EventMessage {
            kind: kind.to_string(),
            payload: json!({"type": kind, "surface_id": 5, "data": data}),
        };
        let old = |message| History::shipped().down_event(&Layouts::default(), OLD, message);
        for kind in ["surface.created", "surface.closed"] {
            assert_eq!(
                old(event(kind, json!({"type": "document", "label": "x"}))),
                Some(event(kind, json!({})))
            );
        }
        for kind in ["surface.emitted", "surface_types_changed"] {
            assert_eq!(old(event(kind, json!({}))), None, "{kind}");
        }
    }
}
