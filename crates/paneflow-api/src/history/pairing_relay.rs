use serde_json::Value;

use super::{Layouts, Revision, client_server_names};

pub(super) const REVISION: u32 = client_server_names::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &["server.pairing.set_relay"],
        down_result: without_the_relay,
        ..Revision::new(REVISION)
    }
}

fn without_the_relay(_: &Layouts, method: &str, mut result: Value) -> Value {
    let carries_the_status = method == "server.status" || method.starts_with("server.pairing.");
    if carries_the_status
        && let Some(pairing) = result.get_mut("pairing").and_then(Value::as_object_mut)
    {
        pairing.remove("relay");
        pairing.remove("accepts_direct");
    }
    result
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::History;

    #[test]
    fn an_older_client_reads_the_pairing_status_without_the_relay() {
        let history = History::shipped();
        let now = json!({"pairing": {
            "state": "on",
            "relay": {"address": "https://relay.example.com/", "state": "connected"},
            "accepts_direct": true,
        }});
        for method in [
            "server.status",
            "server.pairing.open",
            "server.pairing.confirm",
            "server.pairing.close",
        ] {
            let down =
                |revision| history.down_result(&Layouts::default(), revision, method, now.clone());
            assert_eq!(down(REVISION), now, "{method}");
            assert_eq!(
                down(REVISION - 1),
                json!({"pairing": {"state": "on"}}),
                "{method}"
            );
        }
        assert_eq!(history.method_since("server.pairing.set_relay"), REVISION);
    }
}
