use serde_json::Value;

use super::{Layouts, Revision};

pub const REVISION: u32 = 16;
const HOLD_LAYER: &str = "layout.hold_layer";

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &[HOLD_LAYER],
        down_result: without_saved_layout,
        ..Revision::new(REVISION)
    }
}

fn without_saved_layout(_: &Layouts, method: &str, mut result: Value) -> Value {
    let status = match method {
        "host.status" => Some(&mut result),
        "client.bootstrap" => result.get_mut("status"),
        _ => None,
    };
    if let Some(status) = status.and_then(Value::as_object_mut) {
        status.remove("layout");
    }
    result
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::History;

    #[test]
    fn an_older_client_never_sees_how_the_layout_is_saved() {
        let history = History::shipped();
        for (revision, status) in [
            (REVISION - 1, json!({"pid": 1})),
            (REVISION, json!({"pid": 1, "layout": {"notices": []}})),
        ] {
            let down = |method: &str, result: Value| {
                history.down_result(&Layouts::default(), revision, method, result)
            };
            let full = json!({"pid": 1, "layout": {"notices": []}});
            assert_eq!(down("host.status", full.clone()), status);
            assert_eq!(
                down("client.bootstrap", json!({"status": full})),
                json!({"status": status})
            );
        }
        assert_eq!(history.method_since(HOLD_LAYER), REVISION);
    }
}
