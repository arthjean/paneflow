use serde_json::{Value, json};

use super::{EventMessage, Layouts, Revision, terminal_reads};
use crate::methods::events::{
    CLIENT_CALL_REQUESTED, CLIENT_CHANGED, CLIENT_CONNECTED, CLIENT_CONNECTION_CHANGED,
    CLIENT_DISCONNECTED, CLIENT_JOINED, CLIENT_LEFT, CLIENT_PERFORM, CLIENT_PERFORMED,
    CLIENT_SCRIPT_EVENTS_DROPPED, CLIENT_SCRIPT_STOPPED,
};

pub(super) const REVISION: u32 = terminal_reads::REVISION + 1;

const NEW_FIELDS: &[(&str, &[&str])] = &[
    ("client.list", &["workspace_id"]),
    ("client.perform", &["origin", "workspace_id", "surface_id"]),
    ("client.action", &["args", "origin", "servers", "server"]),
    ("prompt.reply", &["not_supported"]),
];

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &[
            "client.inspect",
            "client.set_label",
            "client.set_script",
            "workspace.list_clients",
        ],
        added_events: &[
            CLIENT_CALL_REQUESTED,
            CLIENT_CHANGED,
            CLIENT_CONNECTED,
            CLIENT_CONNECTION_CHANGED,
            CLIENT_DISCONNECTED,
            CLIENT_JOINED,
            CLIENT_LEFT,
            CLIENT_PERFORMED,
            CLIENT_SCRIPT_EVENTS_DROPPED,
            CLIENT_SCRIPT_STOPPED,
        ],
        requires: |method, payload| {
            NEW_FIELDS.iter().any(|(changed, fields)| {
                *changed == method && fields.iter().any(|field| !payload[field].is_null())
            })
        },
        up,
        down_result,
        down_event,
        ..Revision::new(REVISION)
    }
}

fn up(_: &Layouts, method: &str, mut payload: Value) -> Value {
    if method == "client.reply"
        && let Some(reason) = payload["error"].as_str()
    {
        payload["error"] = json!({"code": "failed", "message": reason});
    }
    payload
}

fn remove(value: &mut Value, names: &[&str]) {
    if let Some(fields) = value.as_object_mut() {
        fields.retain(|name, _| !names.contains(&name.as_str()));
    }
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    match method {
        "client.perform" => result["result"].take(),
        "client.action" => {
            remove(&mut result, &["result", "ordered_after"]);
            result
        }
        "client.list" => {
            if let Some(clients) = result["clients"].as_array_mut() {
                clients.retain(|client| client["connection_state"] != "lost");
                for client in clients {
                    remove(
                        client,
                        &["connected_at", "connection_state", "workspace_ids"],
                    );
                }
            }
            result
        }
        _ => result,
    }
}

fn down_event(_: &Layouts, mut event: EventMessage) -> Option<EventMessage> {
    match event.kind.as_str() {
        CLIENT_PERFORM => remove(
            &mut event.payload,
            &["origin", "workspace_id", "surface_id", "requester"],
        ),
        "prompt.follow" if event.payload["reason"] == "unsupported" => {
            event.payload["reason"] = json!("no_client");
        }
        _ => {}
    }
    Some(event)
}

#[cfg(test)]
mod tests {
    use super::super::History;
    use super::*;

    const OLDER: u32 = REVISION - 1;

    #[test]
    fn an_older_client_reads_and_writes_what_it_was_written_for() {
        let history = History::shipped();
        let none = Layouts::default();
        let down = |method: &str, result: Value| history.down_result(&none, OLDER, method, result);
        assert_eq!(
            down(
                "client.perform",
                json!({"result": {"counters": 1}, "performed_by": "c"})
            ),
            json!({"counters": 1})
        );
        assert_eq!(
            down("client.perform", json!({"performed_by": "c"})),
            Value::Null
        );
        assert_eq!(
            down(
                "client.action",
                json!({"handled": true, "result": 3, "ordered_after": "7"})
            ),
            json!({"handled": true})
        );
        assert_eq!(
            down(
                "client.list",
                json!({"clients": [
                    {"client_id": "a", "connection_state": "connected", "connected_at": "t", "workspace_ids": [1]},
                    {"client_id": "b", "connection_state": "lost"},
                ]})
            ),
            json!({"clients": [{"client_id": "a"}]})
        );
        assert_eq!(
            history.up(
                &none,
                OLDER,
                "client.reply",
                json!({"request_id": "p", "error": "no"})
            ),
            json!({"request_id": "p", "error": {"code": "failed", "message": "no"}})
        );
        let event = |kind: &str, payload: Value| {
            history
                .down_event(
                    &none,
                    OLDER,
                    EventMessage {
                        kind: kind.into(),
                        payload,
                    },
                )
                .map(|event| event.payload)
        };
        assert_eq!(
            event(
                CLIENT_PERFORM,
                json!({"request_id": "p", "action": "a", "args": null, "origin": "cli", "requester": {}})
            ),
            Some(json!({"request_id": "p", "action": "a", "args": null}))
        );
        assert_eq!(
            event(
                "prompt.follow",
                json!({"type": "ended", "id": 1, "reason": "unsupported"})
            ),
            Some(json!({"type": "ended", "id": 1, "reason": "no_client"}))
        );
        assert_eq!(event(CLIENT_JOINED, json!({"client": {}})), None);
    }

    #[test]
    fn only_the_new_fields_need_the_revision() {
        let history = History::shipped();
        for (method, fields) in NEW_FIELDS {
            assert!(history.request_since(method, &json!({})) < REVISION);
            for field in *fields {
                assert_eq!(
                    history.request_since(method, &json!({*field: 1})),
                    REVISION,
                    "{method} {field}"
                );
            }
        }
        assert_eq!(history.method_since("client.set_script"), REVISION);
    }
}
