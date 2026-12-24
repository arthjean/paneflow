use serde_json::Value;

use super::{Layouts, Revision, saved_layout};

pub const REVISION: u32 = saved_layout::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &["server.pairing.close"],
        requires: |method, payload| {
            method == "server.pairing.open" && payload.get("name").is_none_or(Value::is_null)
        },
        down_result: without_pairing_status,
        ..Revision::new(REVISION)
    }
}

fn without_pairing_status(_: &Layouts, method: &str, mut result: Value) -> Value {
    let Some(fields) = result.as_object_mut() else {
        return result;
    };
    match method {
        "server.status" => {
            let request = fields
                .remove("pairing")
                .and_then(|mut pairing| pairing.as_object_mut()?.remove("request"));
            if let Some(Value::Object(mut request)) = request {
                request.remove("requested_at");
                fields.insert("pairing".into(), request.into());
            }
        }
        "server.pairing.open"
        | "server.pairing.confirm"
        | "server.pairing.reject"
        | "server.pairing.remove" => {
            fields.remove("pairing");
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
    fn an_older_client_reads_only_the_request_that_waits_and_the_answers_it_knows() {
        let history = History::shipped();
        let down = |revision, method: &str, result: &Value| {
            history.down_result(&Layouts::default(), revision, method, result.clone())
        };
        let request = json!({"device_id": "d", "name": "Laptop", "code": "012345"});
        let mut dated = request.clone();
        dated["requested_at"] = json!("2026-12-24T09:30:00Z");
        let waiting = json!({"state": "on", "request": dated, "devices": []});
        for (method, result, older) in [
            (
                "server.status",
                json!({"pid": 1, "pairing": waiting}),
                json!({"pid": 1, "pairing": request}),
            ),
            (
                "server.status",
                json!({"pid": 1, "pairing": {"state": "off"}}),
                json!({"pid": 1}),
            ),
            (
                "server.pairing.open",
                json!({"link": "l", "pairing": waiting}),
                json!({"link": "l"}),
            ),
            (
                "server.pairing.confirm",
                json!({"device_id": "d", "pairing": waiting}),
                json!({"device_id": "d"}),
            ),
        ] {
            assert_eq!(down(REVISION, method, &result), result, "{method}");
            assert_eq!(down(REVISION - 1, method, &result), older, "{method}");
        }
        let requires = revision().requires;
        assert!(requires("server.pairing.open", &json!({})));
        assert!(!requires("server.pairing.open", &json!({"name": "Studio"})));
    }
}
