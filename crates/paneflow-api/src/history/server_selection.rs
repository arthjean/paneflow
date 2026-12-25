use serde_json::Value;

use super::{Revision, sleeping_terminals};

pub const REVISION: u32 = sleeping_terminals::REVISION + 1;

const NEW_FIELDS: [&str; 3] = ["buttons", "click_count", "delta_z"];

pub(super) fn revision() -> Revision {
    Revision {
        added_events: &["terminal.selection_copied", "terminal.url_clicked"],
        requires: uses_a_new_pointer_field,
        ..Revision::new(REVISION)
    }
}

fn uses_a_new_pointer_field(method: &str, payload: &Value) -> bool {
    let event = &payload["event"]["payload"];
    method == "surface.event" && NEW_FIELDS.iter().any(|field| !event[*field].is_null())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::{EventMessage, History, Layouts};
    use crate::methods::surface::SurfaceEvent;

    #[test]
    fn an_event_for_an_older_server_leaves_out_what_it_would_refuse() {
        for (kind, new) in [
            (
                "mouse",
                json!({"action": "press", "button": "left", "buttons": ["left"], "click_count": 2}),
            ),
            (
                "wheel",
                json!({"delta_x": 0.0, "delta_y": 1.0, "delta_z": 1.0, "unit": "lines"}),
            ),
        ] {
            let mut payload = json!({"x_px": 1.0, "y_px": 1.0, "mods": ""});
            let new = new.as_object().unwrap().clone();
            payload.as_object_mut().unwrap().extend(new);
            let event: SurfaceEvent =
                serde_json::from_value(json!({"type": kind, "payload": payload})).unwrap();
            let since = |revision| {
                let params = json!({"event": event.clone().for_revision(revision)});
                History::shipped().request_since("surface.event", &params)
            };
            assert_eq!(since(Some(REVISION)), REVISION, "{kind}");
            assert!(since(Some(REVISION - 1)) < REVISION, "{kind}");
            assert!(since(None) < REVISION, "{kind}");
        }
    }

    #[test]
    fn an_older_client_hears_nothing_of_a_selection_and_cannot_send_the_new_fields() {
        let history = History::shipped();
        for kind in revision().added_events {
            let event = || EventMessage {
                kind: "surface_event".into(),
                payload: json!({"type": kind, "payload": {}}),
            };
            let down = |revision| history.down_event(&Layouts::default(), revision, event());
            assert_eq!(down(REVISION), Some(event()));
            assert_eq!(down(REVISION - 1), None, "{kind}");
        }
        for (field, value) in [
            ("buttons", json!(["left"])),
            ("click_count", json!(2)),
            ("delta_z", json!(1.0)),
        ] {
            let params = json!({"event": {"type": "any", "payload": {field: value}}});
            assert_eq!(
                history.request_since("surface.event", &params),
                REVISION,
                "{field}"
            );
        }
        let plain = json!({"event": {"type": "mouse", "payload": {"button": "left"}}});
        assert!(history.request_since("surface.event", &plain) < REVISION);
    }
}
