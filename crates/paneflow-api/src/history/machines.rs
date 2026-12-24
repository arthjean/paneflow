use serde_json::Value;

use super::{Layouts, Revision};

pub const REVISION: u32 = 6;

const HOST_FIELDS: &[&str] = &["icon", "added_from", "updated_at", "source"];

pub(super) fn revision() -> Revision {
    Revision {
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
        "hosts.list" => {
            remove(&mut result, &["diagnostics"]);
            for host in result["hosts"].as_array_mut().into_iter().flatten() {
                remove(host, HOST_FIELDS);
            }
        }
        "hosts.put" => remove(&mut result["host"], HOST_FIELDS),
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
    fn an_older_client_reads_the_machines_it_was_written_for() {
        let host = json!({
            "id": "host:1", "label": "studio", "endpoints": ["ssh://studio"],
            "icon": "server", "added_from": "laptop",
            "updated_at": "2026-12-24T09:30:00Z", "source": "init.lua:4"
        });
        let known = json!({"id": "host:1", "label": "studio", "endpoints": ["ssh://studio"]});
        let problem = json!({"severity": "warning", "message": "left out"});
        let history = History::shipped();
        for (method, result, expected) in [
            (
                "hosts.list",
                json!({"hosts": [host], "hash": "v1", "diagnostics": [problem]}),
                json!({"hosts": [known], "hash": "v1"}),
            ),
            (
                "hosts.put",
                json!({"host": host, "hash": "v1"}),
                json!({"host": known, "hash": "v1"}),
            ),
        ] {
            let down = |revision| {
                history.down_result(&Layouts::default(), revision, method, result.clone())
            };
            assert_eq!(down(REVISION - 1), expected);
            assert_eq!(down(REVISION), result);
        }
    }
}
