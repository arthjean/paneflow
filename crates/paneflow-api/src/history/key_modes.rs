use serde_json::Value;

use super::{EventMessage, Layouts, Revision, surface_types};
use crate::methods::config::{CONFIG_RELOADED, KEYMAP_CHANGED};

pub(super) const REVISION: u32 = surface_types::REVISION + 1;

const KEYS: &[&str] = &["client.key", "client.keys"];
const KEY_FIELDS: &[&str] = &["prefix", "binding", "program_only"];
const PROBLEM_FIELDS: &[&str] = &["action", "key", "mode"];

pub(super) fn revision() -> Revision {
    Revision {
        requires: uses_key_modes,
        up: with_a_surface_named,
        down_result: without_sequences_and_modes,
        down_event: without_keymap_details,
        ..Revision::new(REVISION)
    }
}

fn uses_key_modes(method: &str, payload: &Value) -> bool {
    let has_a_new_field = |typed: &Value| KEY_FIELDS.iter().any(|field| !typed[*field].is_null());
    if method == "client.keymap" {
        return payload.as_object().is_some_and(|given| !given.is_empty());
    }
    KEYS.contains(&method)
        && (has_a_new_field(payload)
            || payload["keys"]
                .as_array()
                .is_some_and(|keys| keys.iter().any(has_a_new_field)))
}

fn with_a_surface_named(_: &Layouts, method: &str, mut payload: Value) -> Value {
    if method == "client.key"
        && let Some(given) = payload.as_object_mut()
    {
        given
            .entry("surface_id")
            .or_insert_with(|| "missing".into());
    }
    payload
}

fn drop_fields(value: &mut Value, fields: &[&str]) {
    if let Some(held) = value.as_object_mut() {
        held.retain(|name, _| !fields.contains(&name.as_str()));
    }
}

fn each(list: &mut Value, change: impl FnMut(&mut Value)) {
    list.as_array_mut().into_iter().flatten().for_each(change);
}

fn keep_plain_keys(list: &mut Value) {
    if let Some(rows) = list.as_array_mut() {
        rows.retain(|row| {
            row["mode"].is_null()
                && row["target"] != "function"
                && row["keys"].as_array().is_none_or(|keys| keys.len() == 1)
        });
        for row in rows {
            drop_fields(row, &["keys", "repeats"]);
        }
    }
}

fn keep_plain_removals(list: &mut Value) {
    if let Some(rows) = list.as_array_mut() {
        rows.retain(|row| {
            let written = row["key"].as_str().unwrap_or_default();
            let keys = crate::client_key::WrittenKeys::parse(written);
            row["mode"].is_null()
                && row["action"].is_null()
                && keys.mode.is_none()
                && !keys.is_a_sequence()
        });
    }
}

fn without_sequences_and_modes(_: &Layouts, method: &str, mut result: Value) -> Value {
    match method {
        "client.keymap" => {
            keep_plain_keys(&mut result["bindings"]);
            drop_fields(&mut result, &["modes", "diagnostics", "actions", "config"]);
        }
        "keymap.list" => {
            keep_plain_keys(&mut result["bindings"]);
            keep_plain_removals(&mut result["unbound"]);
            drop_fields(&mut result, &["modes"]);
        }
        "config.status" | "config.reload" => {
            each(&mut result["problems"], |problem| {
                drop_fields(problem, PROBLEM_FIELDS);
            });
        }
        "action.list" => each(&mut result["actions"], |action| {
            drop_fields(action, &["repeats"]);
        }),
        _ => {}
    }
    result
}

fn without_keymap_details(_: &Layouts, mut event: EventMessage) -> Option<EventMessage> {
    let kind = event.payload["type"].as_str().map(str::to_owned);
    let data = event.payload.get_mut("data");
    if let (Some(kind), Some(data)) = (kind, data) {
        match kind.as_str() {
            KEYMAP_CHANGED => drop_fields(data, &["generation", "hash"]),
            CONFIG_RELOADED => {
                if let Some(problem) = data.get_mut("problem") {
                    drop_fields(problem, PROBLEM_FIELDS);
                }
            }
            _ => {}
        }
    }
    Some(event)
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, json};

    use super::super::History;
    use super::*;

    const BEFORE: u32 = REVISION - 1;

    fn down(method: &str, result: Value) -> Value {
        History::shipped().down_result(&Layouts::default(), BEFORE, method, result)
    }

    #[test]
    fn a_client_of_the_revision_before_reads_only_the_shortcuts_it_can_run() {
        let row = |key: &str, keys: &[&str], mode: Option<&str>, target: &str| {
            let mut row = json!({
                "key": key, "keys": keys, "action": "quit", "source": "init.lua:1",
                "target": target, "repeats": true
            });
            if let Some(mode) = mode {
                row["mode"] = json!(mode);
            }
            row
        };
        let rows = json!([
            row("ctrl-q", &["ctrl-q"], None, "builtin"),
            row("ctrl-b>q", &["ctrl-b", "q"], None, "builtin"),
            row("resize/q", &["q"], Some("resize"), "builtin"),
            row("ctrl-e", &["ctrl-e"], None, "function"),
        ]);
        let known = json!([
            {"key": "ctrl-q", "action": "quit", "source": "init.lua:1", "target": "builtin"}
        ]);
        let keymap = json!({
            "revision": 3, "bindings": rows, "modes": [{"name": "resize", "exclusive": false}],
            "diagnostics": [], "actions": [], "config": {"path": "init.lua"}
        });
        assert_eq!(
            down("client.keymap", keymap),
            json!({"revision": 3, "bindings": known})
        );
        let listed = json!({
            "bindings": rows,
            "unbound": [
                {"key": "ctrl-w", "source": "init.lua:2"},
                {"key": "ctrl-b>w", "source": "init.lua:3"},
                {"key": "ctrl-x", "action": "quit", "source": "init.lua:4"},
                {"key": "", "mode": "resize", "source": "init.lua:5"}
            ],
            "modes": [{"name": "resize", "exclusive": true, "source": "init.lua:6"}]
        });
        assert_eq!(
            down("keymap.list", listed),
            json!({"bindings": known, "unbound": [{"key": "ctrl-w", "source": "init.lua:2"}]})
        );
        let status = json!({"problems": [{"message": "m", "key": "ctrl-b", "action": "quit"}]});
        assert_eq!(
            down("config.status", status),
            json!({"problems": [{"message": "m"}]})
        );
    }

    #[test]
    fn a_client_of_the_revision_before_gets_the_keymap_event_it_knew() {
        let changed = json!({
            "type": KEYMAP_CHANGED, "data": {"revision": 4, "generation": 2, "hash": "9f"}
        });
        let message = |payload| EventMessage {
            kind: "events.follow".into(),
            payload,
        };
        let history = History::shipped();
        let read = |revision| {
            history
                .down_event(&Layouts::default(), revision, message(changed.clone()))
                .map(|event| event.payload)
        };
        assert_eq!(
            read(BEFORE),
            Some(json!({"type": KEYMAP_CHANGED, "data": {"revision": 4}}))
        );
        assert_eq!(read(REVISION), Some(changed.clone()));
    }

    #[test]
    fn only_a_request_with_a_new_field_needs_this_revision() {
        let history = History::shipped();
        let since = |method: &str, payload: Value| history.request_since(method, &payload);
        let key = |field: &str, value: Value| {
            let mut typed = Map::from_iter([("surface_id".to_owned(), json!(3))]);
            typed.insert(field.to_owned(), value);
            Value::Object(typed)
        };
        assert_eq!(since("client.key", key("key", json!({}))), 1);
        assert_eq!(
            since("client.key", key("prefix", json!(["ctrl-b"]))),
            REVISION
        );
        assert_eq!(since("client.keys", json!({"keys": [{"key": {}}]})), 2);
        assert_eq!(
            since("client.keys", json!({"keys": [{"program_only": true}]})),
            REVISION
        );
        let named = |revision| {
            let typed = json!({"key": {}});
            history.up(&Layouts::default(), revision, "client.key", typed)["surface_id"].clone()
        };
        assert_eq!(named(BEFORE), json!("missing"), "it stays a bad request");
        assert_eq!(named(REVISION), Value::Null);
        assert_eq!(since("client.keymap", json!({})), 1);
        assert_eq!(
            since("client.keymap", json!({"server_actions": "none"})),
            REVISION
        );
    }
}
