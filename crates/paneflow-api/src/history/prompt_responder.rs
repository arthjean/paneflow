use serde_json::Value;

use super::{Layouts, Revision, network_details};

pub(super) const REVISION: u32 = network_details::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        down_result,
        ..Revision::new(REVISION)
    }
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    if matches!(method, "prompt.request" | "prompt.wait")
        && let Some(fields) = result.as_object_mut()
    {
        fields.remove("answered_by");
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::History;
    use serde_json::json;

    #[test]
    fn old_peers_receive_the_answer_without_the_window_id() {
        let history = History::shipped();
        let layout = Layouts::default();
        for method in ["prompt.request", "prompt.wait"] {
            let result = json!({
                "status": "answered", "answer": "ready", "answered_by": "client:window"
            });
            let old = history.down_result(&layout, REVISION - 1, method, result.clone());
            assert_eq!(old, json!({"status": "answered", "answer": "ready"}));
            let current = history.down_result(&layout, REVISION, method, result.clone());
            assert_eq!(current, result);
        }
    }
}
