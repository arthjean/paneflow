use serde_json::Value;

use super::{Revision, listed_detached};

pub(super) const REVISION: u32 = listed_detached::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &["target.resolve", "target.complete"],
        requires: |method, payload: &Value| {
            method == "workspace.select" && !payload["workspace_id"].is_null()
        },
        ..Revision::new(REVISION)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::History;
    use super::*;

    #[test]
    fn naming_a_target_needs_its_revision() {
        for method in ["target.resolve", "target.complete"] {
            assert_eq!(History::shipped().method_since(method), REVISION);
        }
        let since = |params| History::shipped().request_since("workspace.select", &params);
        assert_eq!(since(json!({"workspace_id": 3})), REVISION);
        assert!(since(json!({"index": 1})) < REVISION);
    }
}
