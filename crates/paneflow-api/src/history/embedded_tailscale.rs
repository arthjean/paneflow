use serde_json::Value;

use super::{Layouts, Revision, file_open};

pub(super) const REVISION: u32 = file_open::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &[
            "server.tailscale.enable",
            "server.tailscale.disable",
            "server.tailscale.login",
            "server.tailscale.logout",
            "server.tailscale.rename",
        ],
        added_events: &["tailscale_status_changed"],
        down_result,
        ..Revision::new(REVISION)
    }
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    if method == "server.status"
        && let Some(fields) = result.as_object_mut()
    {
        fields.remove("tailscale");
        if let Some(listeners) = fields.get_mut("listeners").and_then(Value::as_array_mut) {
            listeners.retain(|listener| listener["admission"] != "tailnet_identified");
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{EventMessage, History};
    use serde_json::json;

    #[test]
    fn older_clients_keep_the_system_tailnet_status_and_ignore_the_embedded_node() {
        let history = History::shipped();
        let layout = Layouts::default();
        let status = json!({
            "listeners": [
                {"transport":"tailnet","admission":"tailnet_owner"},
                {"transport":"tailnet","admission":"tailnet_identified"}
            ],
            "tailscale": {"state":"needs_login","allow_tailnet_members":false}
        });
        assert_eq!(
            history.down_result(&layout, REVISION - 1, "server.status", status.clone()),
            json!({"listeners": [{"transport":"tailnet","admission":"tailnet_owner"}]})
        );
        assert_eq!(
            history.down_result(&layout, REVISION, "server.status", status.clone()),
            status
        );
        assert_eq!(history.method_since("server.tailscale.enable"), REVISION);
        assert_eq!(history.event_since("tailscale_status_changed"), REVISION);
        assert_eq!(
            history.down_event(
                &layout,
                REVISION - 1,
                EventMessage {
                    kind: "tailscale_status_changed".into(),
                    payload: json!({"state":"disabled"}),
                }
            ),
            None
        );
    }
}
