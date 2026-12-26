use super::Revision;

pub(super) const REVISION: u32 = 10;

pub(super) fn revision() -> Revision {
    Revision {
        requires: crate::retry::asks_for_a_retry_key,
        ..Revision::new(REVISION)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::History;
    use super::*;

    #[test]
    fn only_a_creation_that_carries_a_key_needs_the_revision() {
        let history = History::shipped();
        let since = |method: &str, key: serde_json::Value| {
            history.request_since(method, &json!({"idempotency_key": key}))
        };
        for method in crate::retry::METHODS {
            let keyless = history.method_since(method);
            let keyed = REVISION.max(keyless);
            assert_eq!(since(method, json!("k")), keyed, "{method}");
            assert_eq!(since(method, json!(1)), keyed, "{method}");
            assert_eq!(since(method, json!(null)), keyless, "{method}");
            assert_eq!(since(method, json!("")), keyless, "{method}");
        }
        assert_eq!(since("surface.focus", json!("k")), 1);
    }
}
