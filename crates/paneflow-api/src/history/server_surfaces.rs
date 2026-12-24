use serde_json::Value;

use super::{Layouts, Revision};
use crate::methods::server::{SERVER_STOP, SERVER_VERSION};

pub const REVISION: u32 = 12;

const STATUS_FIELDS: &[&str] = &[
    "instance_id",
    "started_at",
    "exit_empty",
    "session_count",
    "config",
    "listeners",
];
const CONFIG_FIELDS: &[&str] = &["generation", "hash"];

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &[SERVER_STOP, SERVER_VERSION],
        down_result: without_new_fields,
        ..Revision::new(REVISION)
    }
}

fn remove(value: &mut Value, names: &[&str]) {
    if let Some(fields) = value.as_object_mut() {
        fields.retain(|name, _| !names.contains(&name.as_str()));
    }
}

fn without_new_fields(_: &Layouts, method: &str, mut result: Value) -> Value {
    match method {
        "server.status" => remove(&mut result, STATUS_FIELDS),
        "system.whoami" => remove(&mut result, &["identity", "account"]),
        "config.status" | "config.reload" => remove(&mut result, CONFIG_FIELDS),
        "client.list" => {
            for client in result["clients"].as_array_mut().into_iter().flatten() {
                remove(client, &["identity"]);
            }
        }
        _ => {}
    }
    result
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::History;

    #[test]
    fn an_older_client_reads_the_answers_it_was_written_for() {
        let history = History::shipped();
        let down = |method: &str, result: Value| {
            history.down_result(&Layouts::default(), REVISION - 1, method, result)
        };
        assert_eq!(
            down(
                "server.status",
                json!({"pid": 1, "exit_empty": true, "listeners": [], "config": {}}),
            ),
            json!({"pid": 1})
        );
        assert_eq!(
            down(
                "system.whoami",
                json!({"principal": "external", "identity": {}, "account": "me"}),
            ),
            json!({"principal": "external"})
        );
        assert_eq!(
            down(
                "config.reload",
                json!({"ok": true, "generation": 2, "hash": ""})
            ),
            json!({"ok": true})
        );
        assert_eq!(
            down(
                "client.list",
                json!({"clients": [{"client_id": "client:1", "identity": {}}]}),
            ),
            json!({"clients": [{"client_id": "client:1"}]})
        );
        assert_eq!(history.method_since(SERVER_STOP), REVISION);
        assert_eq!(history.method_since(SERVER_VERSION), REVISION);
    }
}
