use serde_json::{Value, json};

use super::{EventMessage, Layouts, Revision, items_mut, layout_limits};
use crate::methods::events::SURFACE_OWNER_CHANGED;

pub(super) const REVISION: u32 = layout_limits::REVISION + 1;

const SECONDS_BEFORE: i64 = 60;
const FIELD: &str = "undoable_for_secs";
const RENAMED: &[&str] = &["keep_undo", "keep_sessions"];
const OWNED_BY_UNDO: &str = "undo";

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &["surface.close", "client.undo_close"],
        requires,
        up,
        down_result,
        down_event,
        ..Revision::new(REVISION)
    }
}

fn ops_of(payload: &Value) -> impl Iterator<Item = &Value> {
    let listed = payload["ops"].as_array().into_iter().flatten();
    payload.get("op").into_iter().chain(listed)
}

fn requires(method: &str, payload: &Value) -> bool {
    let has_a_new_field = |op: &Value| {
        !op[FIELD].is_null()
            || op["keep_last"] == true
            || op["op"] == "close_tab" && (op["tab"].is_null() || !op["workspace"].is_null())
    };
    match method {
        "workspace.close" => !payload[FIELD].is_null(),
        "layout.apply" => ops_of(payload).any(has_a_new_field),
        _ => false,
    }
}

fn up(_: &Layouts, method: &str, mut payload: Value) -> Value {
    if method == "layout.apply" {
        items_mut(&mut payload, "ops").for_each(up_op);
        if let Some(op) = payload.get_mut("op") {
            up_op(op);
        }
    }
    if method == "layout.adopt"
        && let Some(view) = payload.get_mut("view").and_then(Value::as_object_mut)
    {
        view.remove("undo");
    }
    payload
}

fn up_op(op: &mut Value) {
    let is_template = op["op"] == "launch_template";
    let Some(fields) = op.as_object_mut() else {
        return;
    };
    let mut kept = is_template;
    for name in RENAMED {
        kept |= fields.remove(*name) == Some(Value::Bool(true));
    }
    if kept {
        fields.insert(FIELD.to_string(), json!(SECONDS_BEFORE));
    }
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    if matches!(method, "layout.view" | "layout.attach" | "layout.adopt")
        && let Some(view) = result.get_mut("view").and_then(Value::as_object_mut)
    {
        view.insert("undo".to_string(), json!({"records": [], "held": []}));
    }
    result
}

fn down_event(_: &Layouts, mut event: EventMessage) -> Option<EventMessage> {
    if event.kind == SURFACE_OWNER_CHANGED && event.payload["reason"] == OWNED_BY_UNDO {
        event.payload["reason"] = json!("create");
    }
    Some(event)
}

#[cfg(test)]
mod tests {
    use super::super::History;
    use super::*;

    const OLD: u32 = REVISION - 1;

    fn up_from(revision: u32, params: Value) -> Value {
        History::shipped().up(&Layouts::default(), revision, "layout.apply", params)
    }

    #[test]
    fn an_older_client_keeps_the_minute_it_had() {
        for (before, now) in [
            (
                json!({"op": "close_pane", "pane": 5, "keep_undo": true}),
                json!({"op": "close_pane", "pane": 5, "undoable_for_secs": 60}),
            ),
            (
                json!({"op": "close_layer", "layer": 5, "keep_undo": false}),
                json!({"op": "close_layer", "layer": 5}),
            ),
            (
                json!({"op": "close_tab", "tab": 2, "keep_sessions": true}),
                json!({"op": "close_tab", "tab": 2, "undoable_for_secs": 60}),
            ),
            (
                json!({"op": "launch_template", "workspace": 1}),
                json!({"op": "launch_template", "workspace": 1, "undoable_for_secs": 60}),
            ),
            (
                json!({"op": "close_surface", "surface": 7}),
                json!({"op": "close_surface", "surface": 7}),
            ),
        ] {
            assert_eq!(
                up_from(OLD, json!({"ops": [before.clone()]})),
                json!({"ops": [now.clone()]})
            );
            assert_eq!(up_from(2, json!({"op": before})), json!({"op": now}));
        }
    }

    #[test]
    fn a_client_of_this_revision_is_not_rewritten() {
        let params = json!({"ops": [{"op": "close_pane", "pane": 5, "keep_undo": true}]});
        assert_eq!(up_from(REVISION, params.clone()), params);
    }

    #[test]
    fn an_older_client_reads_no_history() {
        let old = History::shipped().down_result(
            &Layouts::default(),
            OLD,
            "layout.view",
            json!({"view": {"revision": 3, "state": {}}}),
        );
        assert_eq!(old["view"]["undo"], json!({"records": [], "held": []}));
        let same = History::shipped().down_result(
            &Layouts::default(),
            OLD,
            "layout.view",
            json!({"view": null}),
        );
        assert_eq!(same["view"], Value::Null);
    }

    #[test]
    fn a_close_that_names_its_time_needs_the_revision() {
        let history = History::shipped();
        for (method, payload) in [
            ("surface.close", json!({"surface_id": 1})),
            ("client.undo_close", json!({})),
            (
                "workspace.close",
                json!({"index": 1, "undoable_for_secs": 5}),
            ),
            (
                "layout.apply",
                json!({"op": {"op": "close_pane", "pane": 1, "undoable_for_secs": 5}}),
            ),
            (
                "layout.apply",
                json!({"ops": [{"op": "close_tab", "workspace": 1}]}),
            ),
        ] {
            assert_eq!(
                history.request_since(method, &payload),
                REVISION,
                "{method}"
            );
        }
        for (method, payload) in [
            ("workspace.close", json!({"index": 1})),
            ("layout.apply", json!({"ops": [{"op": "undo_close"}]})),
            (
                "layout.apply",
                json!({"ops": [{"op": "close_tab", "tab": 1}]}),
            ),
        ] {
            assert!(
                history.request_since(method, &payload) < REVISION,
                "{method}"
            );
        }
    }
}
