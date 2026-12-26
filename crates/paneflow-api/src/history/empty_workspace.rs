use serde_json::Value;

use super::{Revision, terminal_launch_options};

pub(super) const REVISION: u32 = terminal_launch_options::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        requires,
        ..Revision::new(REVISION)
    }
}

fn requires(method: &str, payload: &Value) -> bool {
    method == "layout.apply"
        && payload
            .get("op")
            .into_iter()
            .chain(payload["ops"].as_array().into_iter().flatten())
            .any(|op| op["op"] == "close_empty_workspace")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::History;

    #[test]
    fn older_servers_never_receive_an_unconditional_close_in_place_of_an_empty_check() {
        let history = History::shipped();
        let close = json!({"op": "close_empty_workspace", "workspace": 4});
        assert_eq!(
            history.request_since("layout.apply", &json!({"op": close})),
            REVISION,
        );
        assert_eq!(
            history.request_since("layout.apply", &json!({"ops": [close]})),
            REVISION,
        );
        assert!(
            history.request_since(
                "layout.apply",
                &json!({"ops": [{"op": "close_workspace", "workspace": 4, "focus": false}]}),
            ) < REVISION
        );
    }
}
