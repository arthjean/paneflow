use serde_json::Value;

use crate::methods::events::SURFACE_EVENT;

use super::{EventMessage, Layouts, Revision, items_mut, pointer_input};

pub const REVISION: u32 = pointer_input::REVISION + 1;

pub fn revision() -> Revision {
    Revision {
        requires,
        down_result,
        down_event,
        ..Revision::new(REVISION)
    }
}

fn requires(method: &str, payload: &Value) -> bool {
    match method {
        "surface.create" => !payload["host"].is_null(),
        "data.connect" => !payload["channel_nonce"].is_null(),
        _ => false,
    }
}

fn hide(value: &mut Value) {
    if let Some(object) = value.as_object_mut() {
        object.remove("host");
        object.remove("host_id");
    }
}

fn hide_at(value: &mut Value, name: &str) {
    if let Some(held) = value.get_mut(name) {
        hide(held);
    }
}

fn hide_in_definitions(value: &mut Value) {
    match value {
        Value::Object(object) => {
            for (name, value) in object {
                if name == "definition" {
                    hide(value);
                }
                hide_in_definitions(value);
            }
        }
        Value::Array(values) => values.iter_mut().for_each(hide_in_definitions),
        _ => {}
    }
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    match method {
        "surface.create" | "surface_type.list" | "server.status" => hide(&mut result),
        "surface.describe" => hide_at(&mut result, "surface"),
        "surface.list" | "workspace.list_surfaces" => {
            items_mut(&mut result, "surfaces").for_each(hide);
        }
        "hosts.list" => items_mut(&mut result, "hosts").for_each(hide),
        "hosts.put" => hide_at(&mut result, "host"),
        "client.bootstrap" => {
            hide_at(&mut result, "status");
            hide_in_definitions(&mut result);
        }
        _ if method.starts_with("layout.") || method.starts_with("workspace.") => {
            hide_in_views(&mut result);
            hide_in_definitions(&mut result);
        }
        _ => {}
    }
    result
}

fn hide_in_views(value: &mut Value) {
    match value {
        Value::Object(object) => {
            if object.contains_key("surface_id") && object.contains_key("variant") {
                object.remove("host");
                object.remove("host_id");
            }
            object.values_mut().for_each(hide_in_views);
        }
        Value::Array(values) => values.iter_mut().for_each(hide_in_views),
        _ => {}
    }
}

fn down_event(_: &Layouts, mut event: EventMessage) -> Option<EventMessage> {
    if matches!(
        event.payload["type"].as_str(),
        Some("surface.created" | "surface.closed")
    ) {
        let told = if event.kind == SURFACE_EVENT {
            "payload"
        } else {
            "data"
        };
        if let Some(data) = event.payload.get_mut(told) {
            hide(data);
        }
    }
    hide_in_definitions(&mut event.payload);
    Some(event)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::History;

    const BEFORE: u32 = REVISION - 1;

    #[test]
    fn an_older_client_never_reads_the_host_of_a_surface() {
        let history = History::shipped();
        let surface = json!({"surface_id": 4, "variant": "terminal.shell", "host": "host:lab", "host_id": "x"});
        let before = json!({"surface_id": 4, "variant": "terminal.shell"});
        for (method, now, old) in [
            ("surface.create", surface.clone(), before.clone()),
            (
                "surface.describe",
                json!({"surface": surface}),
                json!({"surface": before}),
            ),
            (
                "workspace.list_surfaces",
                json!({"surfaces": [surface]}),
                json!({"surfaces": [before]}),
            ),
            (
                "workspace.view",
                json!({"tabs": [{"panes": [{"surface": surface}]}]}),
                json!({"tabs": [{"panes": [{"surface": before}]}]}),
            ),
            (
                "layout.view",
                json!({"view": {"state": {"definition": {"host": "host:lab", "session": "s"}}}}),
                json!({"view": {"state": {"definition": {"session": "s"}}}}),
            ),
            (
                "hosts.list",
                json!({"hosts": [{"id": "host:lab", "host_id": "x"}]}),
                json!({"hosts": [{"id": "host:lab"}]}),
            ),
            (
                "server.status",
                json!({"pid": 1, "host_id": "x"}),
                json!({"pid": 1}),
            ),
        ] {
            let seen =
                |revision| history.down_result(&Layouts::default(), revision, method, now.clone());
            assert_eq!(seen(BEFORE), old, "{method}");
            assert_eq!(seen(REVISION), now, "{method}");
        }
    }

    #[test]
    fn an_older_client_never_reads_the_host_in_an_event() {
        for (kind, told) in [(SURFACE_EVENT, "payload"), ("events.follow", "data")] {
            for name in ["surface.created", "surface.closed"] {
                let seen = |revision| {
                    let event = EventMessage {
                        kind: kind.into(),
                        payload: json!({"type": name, told: {"label": "a", "host": "host:lab"}}),
                    };
                    History::shipped()
                        .down_event(&Layouts::default(), revision, event)
                        .map(|event| event.payload[told].clone())
                };
                assert_eq!(seen(BEFORE), Some(json!({"label": "a"})), "{name}");
                assert_eq!(
                    seen(REVISION),
                    Some(json!({"label": "a", "host": "host:lab"})),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn a_host_and_a_chosen_nonce_need_the_revision() {
        let history = History::shipped();
        for (method, payload) in [
            ("surface.create", json!({"host": "host:lab"})),
            ("data.connect", json!({"channel_nonce": "7"})),
        ] {
            assert_eq!(
                history.request_since(method, &payload),
                REVISION,
                "{method}"
            );
        }
        assert!(history.request_since("surface.create", &json!({})) < REVISION);
    }
}
