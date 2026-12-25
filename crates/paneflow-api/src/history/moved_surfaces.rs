use serde_json::Value;

use super::{ErrorMessage, Layouts, Revision, files, items_mut};
use crate::client_key::MOVED_TO;

pub(super) const REVISION: u32 = files::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        down_result: keys_without_the_new_place,
        down_error: without_the_new_place,
        ..Revision::new(REVISION)
    }
}

fn without_the_new_place(method: &str, mut error: ErrorMessage) -> ErrorMessage {
    if matches!(method, "client.key" | "surface.event")
        && let Some(Value::Object(fields)) = &mut error.data
        && fields.remove(MOVED_TO).is_some()
        && fields.is_empty()
    {
        error.data = None;
    }
    error
}

fn keys_without_the_new_place(_: &Layouts, method: &str, mut result: Value) -> Value {
    if method == "client.keys" {
        for answer in items_mut(&mut result, "answers") {
            let Some(error) = answer.get_mut("error").and_then(Value::as_object_mut) else {
                continue;
            };
            let Some(Value::Object(fields)) = error.get_mut("data") else {
                continue;
            };
            if fields.remove(MOVED_TO).is_some() && fields.is_empty() {
                error.remove("data");
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::History;

    #[test]
    fn an_older_client_reads_the_refusal_without_the_new_place() {
        let history = History::shipped();
        let refused = |data: Option<Value>| ErrorMessage {
            code: "not_found".into(),
            message: "no matching terminal surface".into(),
            status: 404,
            data,
        };
        let moved = refused(Some(json!({"moved_to": 9})));
        let failed = refused(Some(json!({"action_failed": true})));
        for method in ["client.key", "surface.event"] {
            let down = |revision, error: &ErrorMessage| {
                history.down_error(&Layouts::default(), revision, method, error.clone())
            };
            assert_eq!(down(REVISION, &moved), moved, "{method}");
            assert_eq!(down(REVISION - 1, &moved), refused(None), "{method}");
            assert_eq!(down(REVISION - 1, &failed), failed, "{method}");
        }
    }

    #[test]
    fn an_older_client_reads_the_answers_of_its_keys_without_the_new_place() {
        let history = History::shipped();
        let answers = |error: Value| json!({"answers": [{"written": true}, {"error": error}]});
        let refused = json!({"code": "not_found", "message": "no matching terminal surface"});
        let mut moved = refused.clone();
        moved["data"] = json!({"moved_to": 9});
        let failed = answers(json!({"code": "not_found", "data": {"action_failed": true}}));
        let down = |revision, result: Value| {
            history.down_result(&Layouts::default(), revision, "client.keys", result)
        };
        assert_eq!(
            down(REVISION, answers(moved.clone())),
            answers(moved.clone())
        );
        assert_eq!(down(REVISION - 1, answers(moved)), answers(refused));
        assert_eq!(down(REVISION - 1, failed.clone()), failed);
    }
}
