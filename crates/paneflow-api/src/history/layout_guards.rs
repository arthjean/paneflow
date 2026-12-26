use serde_json::Value;

use super::{Revision, prompt_responder};

pub(super) const REVISION: u32 = prompt_responder::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        requires: |method, params: &Value| {
            method == "layout.apply"
                && params["guards"]
                    .as_array()
                    .is_some_and(|guards| !guards.is_empty())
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
    fn a_guard_cannot_be_requested_at_an_older_revision() {
        let history = History::shipped();
        let mut request = json!({"ops":[{"op":"close_surface","surface":7}]});
        assert!(history.request_since("layout.apply", &request) < REVISION);
        request["guards"] = json!([{"surface_id":7,"workspace_id":3,"tab_id":4}]);
        assert_eq!(history.request_since("layout.apply", &request), REVISION);
    }
}
