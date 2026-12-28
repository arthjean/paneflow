use serde_json::Value;

use super::{Layouts, Revision, pending_launches};

pub(super) const REVISION: u32 = pending_launches::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        requires: names_the_program_it_is_for,
        down_result: a_description_without_the_run,
        ..Revision::new(REVISION)
    }
}

fn names_the_program_it_is_for(method: &str, payload: &Value) -> bool {
    let meant_for = match method {
        "client.key" | "client.keys" => &payload["attachment"]["remote_generation"],
        "session.input" => &payload["remote_generation"],
        "surface.call" => &payload["run"],
        "surface.event" if payload["run"].is_null() => &payload["attachment"]["remote_generation"],
        "surface.event" => &payload["run"],
        _ => return false,
    };
    !meant_for.is_null()
}

fn a_description_without_the_run(_: &Layouts, method: &str, mut result: Value) -> Value {
    if method == "surface.describe"
        && let Some(described) = result.as_object_mut()
    {
        described.remove("run");
    }
    result
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::History;

    #[test]
    fn input_that_names_its_program_needs_the_revision_and_the_rest_does_not() {
        let history = History::shipped();
        for (method, aimed, plain) in [
            (
                "client.key",
                json!({"attachment": {"session": "s", "generation": 1, "remote_generation": 2}}),
                json!({"attachment": {"session": "s", "generation": 1}}),
            ),
            (
                "client.keys",
                json!({"attachment": {"session": "s", "generation": 1, "remote_generation": 2}}),
                json!({"attachment": {"session": "s", "generation": 1}}),
            ),
            (
                "session.input",
                json!({"session": "s", "data": "", "remote_generation": 2}),
                json!({"session": "s", "data": ""}),
            ),
            (
                "surface.event",
                json!({"surface_id": 1, "run": "r"}),
                json!({"surface_id": 1}),
            ),
            (
                "surface.event",
                json!({"attachment": {"session": "s", "generation": 1, "remote_generation": 2}}),
                json!({"attachment": {"session": "s", "generation": 1}}),
            ),
            (
                "surface.call",
                json!({"surface_id": 1, "method": "m", "run": "r"}),
                json!({"surface_id": 1, "method": "m"}),
            ),
        ] {
            assert_eq!(history.request_since(method, &aimed), REVISION, "{method}");
            assert!(history.request_since(method, &plain) < REVISION, "{method}");
        }
    }

    #[test]
    fn an_older_client_reads_a_description_without_the_run() {
        let known = json!({"surface": {"surface_id": 7}, "api": {}});
        let mut named = known.clone();
        named["run"] = json!("r");
        let read_at = |revision| {
            History::shipped().down_result(
                &Layouts::default(),
                revision,
                "surface.describe",
                named.clone(),
            )
        };
        assert_eq!(read_at(REVISION), named);
        assert_eq!(read_at(REVISION - 1), known);
    }
}
