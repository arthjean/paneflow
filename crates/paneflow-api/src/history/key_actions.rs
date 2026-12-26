use serde_json::Value;

use super::{Revision, layout_guards};

pub(super) const REVISION: u32 = layout_guards::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        requires: |method, params: &Value| {
            let args = match method {
                "surface.send_keystroke" => params,
                "surface.call" if params["method"] == "send_keystroke" => &params["args"],
                _ => return false,
            };
            matches!(args["action"].as_str(), Some("repeat" | "release"))
        },
        ..Revision::new(REVISION)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::History;
    use serde_json::json;

    #[test]
    fn older_peers_keep_press_without_accepting_repeat_or_release() {
        let history = History::shipped();
        for action in [
            Value::Null,
            json!("press"),
            json!("repeat"),
            json!("release"),
        ] {
            let args = json!({"keystroke":"a","action":action});
            let direct = history.request_since("surface.send_keystroke", &args);
            let routed = history.request_since(
                "surface.call",
                &json!({"method":"send_keystroke","args":args}),
            );
            assert_eq!(
                direct == REVISION,
                matches!(action.as_str(), Some("repeat" | "release"))
            );
            assert_eq!(routed == REVISION, direct == REVISION);
        }
    }
}
