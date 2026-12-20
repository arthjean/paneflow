use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

const VOLATILE_SESSION_FIELD: &str = "updated_at_ms";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotDigest([u8; 32]);

impl SnapshotDigest {
    pub fn of(sessions: &[Value]) -> Self {
        let mut hasher = Sha256::new();
        feed_len(&mut hasher, sessions.len());
        for session in sessions {
            match session {
                Value::Object(fields) => {
                    feed_object(&mut hasher, fields, Some(VOLATILE_SESSION_FIELD))
                }
                other => feed_value(&mut hasher, other),
            }
        }
        Self(hasher.finalize().into())
    }
}

fn feed_value(hasher: &mut Sha256, value: &Value) {
    match value {
        Value::Null => hasher.update([0]),
        Value::Bool(flag) => hasher.update([1, u8::from(*flag)]),
        Value::Number(number) => {
            hasher.update([2]);
            feed_text(hasher, &number.to_string());
        }
        Value::String(text) => {
            hasher.update([3]);
            feed_text(hasher, text);
        }
        Value::Array(items) => {
            hasher.update([4]);
            feed_len(hasher, items.len());
            for item in items {
                feed_value(hasher, item);
            }
        }
        Value::Object(fields) => feed_object(hasher, fields, None),
    }
}

fn feed_object(hasher: &mut Sha256, fields: &Map<String, Value>, skipped: Option<&str>) {
    let mut entries: Vec<(&String, &Value)> = fields
        .iter()
        .filter(|(key, _)| Some(key.as_str()) != skipped)
        .collect();
    entries.sort_unstable_by_key(|(key, _)| *key);
    hasher.update([5]);
    feed_len(hasher, entries.len());
    for (key, value) in entries {
        feed_text(hasher, key);
        feed_value(hasher, value);
    }
}

fn feed_text(hasher: &mut Sha256, text: &str) {
    feed_len(hasher, text.len());
    hasher.update(text.as_bytes());
}

fn feed_len(hasher: &mut Sha256, len: usize) {
    hasher.update((len as u64).to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(session: &str, lifecycle: &str, updated_at_ms: u64) -> Value {
        json!({
            "session": session,
            "lifecycle": {"state": lifecycle},
            "title": null,
            "live": lifecycle == "running",
            "generation": 1,
            "updated_at_ms": updated_at_ms,
        })
    }

    #[test]
    fn a_session_that_only_aged_keeps_the_snapshot_unchanged() {
        let before = [row("a", "running", 10), row("b", "exited", 20)];
        let after = [row("a", "running", 11), row("b", "exited", 99)];
        assert_eq!(SnapshotDigest::of(&before), SnapshotDigest::of(&after));
    }

    #[test]
    fn field_order_does_not_change_the_snapshot() {
        let ordered = json!({"session": "a", "live": true, "generation": 1});
        let mut reversed = Map::new();
        reversed.insert("generation".into(), json!(1));
        reversed.insert("live".into(), json!(true));
        reversed.insert("session".into(), json!("a"));
        assert_eq!(
            SnapshotDigest::of(&[ordered]),
            SnapshotDigest::of(&[Value::Object(reversed)])
        );
    }

    #[test]
    fn every_visible_change_changes_the_snapshot() {
        let base = [row("a", "running", 10), row("b", "exited", 20)];
        let changed = [
            vec![row("a", "exited", 10), row("b", "exited", 20)],
            vec![row("a", "running", 10)],
            vec![row("b", "exited", 20), row("a", "running", 10)],
            vec![row("a", "running", 10), row("c", "exited", 20)],
        ];
        for sessions in changed {
            assert_ne!(SnapshotDigest::of(&base), SnapshotDigest::of(&sessions));
        }
        let nested = |updated: u64| json!({"session": "a", "facts": {"updated_at_ms": updated}, "updated_at_ms": 1});
        assert_ne!(
            SnapshotDigest::of(&[nested(1)]),
            SnapshotDigest::of(&[nested(2)])
        );
        assert_ne!(
            SnapshotDigest::of(&[json!({"n": 1})]),
            SnapshotDigest::of(&[json!({"n": 1.0})])
        );
        assert_ne!(
            SnapshotDigest::of(&[json!({"a": "bc"})]),
            SnapshotDigest::of(&[json!({"ab": "c"})])
        );
        assert_ne!(
            SnapshotDigest::of(&[json!({"facts": {"": 1}})]),
            SnapshotDigest::of(&[json!({"facts": {}})])
        );
        assert_ne!(
            SnapshotDigest::of(&[json!({"": 1})]),
            SnapshotDigest::of(&[json!({})])
        );
    }
}
