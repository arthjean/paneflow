use serde_json::Value;

use crate::methods::events::SURFACE_EVENT;

use super::{EventMessage, Layouts, Revision, pairing};

pub const REVISION: u32 = pairing::REVISION + 1;

pub fn revision() -> Revision {
    Revision {
        added_methods: &[
            "terminal.format",
            "terminal.blob_read",
            "terminal.modes",
            "terminal.input_mode",
            "terminal.size",
            "terminal.title",
            "terminal.cwd",
            "terminal.process",
        ],
        added_events: &["terminal.size_changed"],
        down_event,
        ..Revision::new(REVISION)
    }
}

fn down_event(_: &Layouts, mut event: EventMessage) -> Option<EventMessage> {
    let added: &[&str] = match event.payload["type"].as_str() {
        Some("terminal.title_changed" | "terminal.cwd_changed") => &["owner"],
        Some("terminal.foreground_changed") => &["generation", "ancestors"],
        _ => &[],
    };
    let told = if event.kind == SURFACE_EVENT {
        "payload"
    } else {
        "data"
    };
    if let Some(Value::Object(data)) = event.payload.get_mut(told) {
        data.retain(|name, _| !added.contains(&name.as_str()));
    }
    Some(event)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::History;

    const BEFORE: u32 = REVISION - 1;

    fn seen_in_a_window(revision: u32, kind: &str, data: Value) -> Option<Value> {
        let event = EventMessage {
            kind: SURFACE_EVENT.into(),
            payload: json!({"seq": 1, "type": kind, "session": "s", "payload": data}),
        };
        History::shipped()
            .down_event(&Layouts::default(), revision, event)
            .map(|event| event.payload["payload"].clone())
    }

    fn followed(revision: u32, kind: &str, data: Value) -> Option<Value> {
        let event = EventMessage {
            kind: "events.follow".into(),
            payload: json!({"seq": 1, "type": kind, "session": "s", "data": data}),
        };
        History::shipped()
            .down_event(&Layouts::default(), revision, event)
            .map(|event| event.payload["data"].clone())
    }

    #[test]
    fn an_older_client_reads_the_terminal_events_it_was_written_for() {
        let owner = json!({"pid": 4, "name": "cargo"});
        for (kind, now, before) in [
            (
                "terminal.title_changed",
                json!({"title": "x", "owner": owner}),
                json!({"title": "x"}),
            ),
            (
                "terminal.cwd_changed",
                json!({"cwd": "/x", "owner": owner}),
                json!({"cwd": "/x"}),
            ),
            (
                "terminal.foreground_changed",
                json!({"generation": 2, "foreground": owner, "ancestors": [owner]}),
                json!({"foreground": owner}),
            ),
        ] {
            for told in [followed, seen_in_a_window] {
                assert_eq!(
                    told(BEFORE, kind, now.clone()),
                    Some(before.clone()),
                    "{kind}"
                );
                assert_eq!(
                    told(REVISION, kind, now.clone()),
                    Some(now.clone()),
                    "{kind}"
                );
            }
        }
        let size = json!({"cols": 80, "rows": 24});
        for told in [followed, seen_in_a_window] {
            assert_eq!(told(BEFORE, "terminal.size_changed", size.clone()), None);
        }
        assert_eq!(
            followed(REVISION, "terminal.size_changed", size.clone()),
            Some(size)
        );
    }

    #[test]
    fn the_new_reads_and_the_size_event_need_the_revision() {
        let history = History::shipped();
        assert_eq!(history.method_since("terminal.format"), REVISION);
        assert_eq!(history.method_since("terminal.process"), REVISION);
        assert_eq!(history.event_since("terminal.size_changed"), REVISION);
    }
}
