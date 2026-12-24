use serde_json::Value;

use super::{Layouts, Revision, server_surfaces};

pub(super) const REVISION: u32 = server_surfaces::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        requires: |method, payload| {
            method == "data.connect"
                && ["ref", "workspace_id"]
                    .iter()
                    .any(|field| !payload[field].is_null())
        },
        down_result,
        ..Revision::new(REVISION)
    }
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    if method == "data.connect"
        && let Some(fields) = result.as_object_mut()
    {
        fields.remove("expires_in_ms");
    }
    result
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::History;
    use super::*;

    #[test]
    fn an_older_client_keeps_its_ticket_and_only_new_fields_need_the_revision() {
        let history = History::shipped();
        let answer = json!({"ticket": "t", "workspace_id": 3, "expires_in_ms": 60_000});
        let read = |revision| {
            history.down_result(
                &Layouts::default(),
                revision,
                "data.connect",
                answer.clone(),
            )
        };
        assert_eq!(
            read(REVISION - 1),
            json!({"ticket": "t", "workspace_id": 3})
        );
        assert_eq!(read(REVISION), answer);
        let since = |payload: Value| history.request_since("data.connect", &payload);
        assert!(since(json!({"session": "s", "subprotocol": "p"})) < REVISION);
        assert_eq!(since(json!({"surface_id": 1, "ref": "r"})), REVISION);
        assert_eq!(since(json!({"session": "s", "workspace_id": 1})), REVISION);
    }
}
