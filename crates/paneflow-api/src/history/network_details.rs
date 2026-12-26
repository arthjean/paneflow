use serde_json::Value;

use super::{EventMessage, Layouts, Revision, items_mut, surface_drag};

pub(super) const REVISION: u32 = surface_drag::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        down_result,
        down_event,
        ..Revision::new(REVISION)
    }
}

fn strip_peer(holder: &mut Value) {
    if let Some(identity) = holder.get_mut("identity").and_then(Value::as_object_mut) {
        identity.remove("network_peer");
    }
}

fn strip_networks(holder: &mut Value) {
    for network in items_mut(holder, "network_plugins") {
        if let Some(fields) = network.as_object_mut() {
            fields.remove("network_info");
        }
    }
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    match method {
        "server.status" => strip_networks(&mut result),
        "system.whoami" => strip_peer(&mut result),
        "client.inspect" => {
            if let Some(client) = result.get_mut("client") {
                strip_peer(client);
            }
        }
        "client.list" | "workspace.list_clients" => {
            items_mut(&mut result, "clients").for_each(strip_peer);
        }
        _ => {}
    }
    result
}

fn down_payload(kind: &str, payload: &mut Value) {
    match kind {
        "network_plugins_changed" => strip_networks(payload),
        "client_joined" | "client_changed" => {
            if let Some(client) = payload.get_mut("client") {
                strip_peer(client);
            }
        }
        "client_connected" | "client_connection_changed" | "client_disconnected" => {
            strip_peer(payload);
        }
        "client.perform" | "client_performed" => {
            if let Some(requester) = payload.get_mut("requester") {
                strip_peer(requester);
            }
        }
        _ => {}
    }
}

fn down_event(_: &Layouts, mut event: EventMessage) -> Option<EventMessage> {
    if let Some(kind) = event.payload["type"].as_str().map(str::to_owned)
        && let Some(data) = event.payload.get_mut("data")
    {
        down_payload(&kind, data);
    }
    down_payload(&event.kind, &mut event.payload);
    Some(event)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::History;
    use serde_json::json;

    #[test]
    fn older_peers_keep_network_names_and_omit_the_new_provider_metadata() {
        let history = History::shipped();
        let layout = Layouts::default();
        let caller =
            json!({"identity": {"kind": "network_plugin", "network_peer": {"node": "lab"}}});
        assert_eq!(
            history.down_result(&layout, REVISION - 1, "system.whoami", caller),
            json!({"identity": {"kind": "network_plugin"}}),
        );
        let status =
            json!({"network_plugins": [{"network":"fixture","network_info":{"dns_name":"lab"}}]});
        assert_eq!(
            history.down_result(&layout, REVISION - 1, "server.status", status.clone()),
            json!({"network_plugins": [{"network":"fixture"}]}),
        );
        assert_eq!(
            history.down_result(&layout, REVISION, "server.status", status.clone()),
            status
        );
        let event = EventMessage {
            kind: "network_plugins_changed".into(),
            payload: status,
        };
        assert_eq!(
            history
                .down_event(&layout, REVISION - 1, event)
                .unwrap()
                .payload,
            json!({"network_plugins": [{"network":"fixture"}]}),
        );
    }
}
