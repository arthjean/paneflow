use serde_json::{Value, json};

use super::{Layouts, Revision, remote_terminal_retry};

pub(super) const REVISION: u32 = remote_terminal_retry::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        added_events: &["network_plugins_changed"],
        down_result,
        ..Revision::new(REVISION)
    }
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    match method {
        "server.status" => {
            if let Some(fields) = result.as_object_mut() {
                fields.remove("network_plugins");
            }
        }
        "system.whoami" if result["identity"]["kind"] == "network_plugin" => {
            result["identity"] = json!({"kind":"anonymous", "transport":"tcp"});
        }
        _ => {}
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::History;

    #[test]
    fn older_peers_see_neither_network_plugin_status_nor_the_change_event() {
        let history = History::shipped();
        let layouts = Layouts::default();
        let status =
            json!({"pid": 7, "network_plugins": [{"network":"fixture","state":"running"}]});
        assert_eq!(
            history.down_result(&layouts, REVISION - 1, "server.status", status.clone()),
            json!({"pid": 7})
        );
        assert_eq!(
            history.down_result(&layouts, REVISION, "server.status", status.clone()),
            status
        );
        assert_eq!(history.event_since("network_plugins_changed"), REVISION);
        let identity = json!({
            "principal":"external", "identity":{"kind":"network_plugin","transport":"network_plugin"}
        });
        assert_eq!(
            history.down_result(&layouts, REVISION - 1, "system.whoami", identity),
            json!({"principal":"external", "identity":{"kind":"anonymous","transport":"tcp"}})
        );
    }
}
