use serde_json::{Map, Value, json};

use super::{ErrorMessage, EventMessage, Layouts, Revision};
use crate::methods::events::EVENT_DROPPED;

pub(super) const REVISION: u32 = 3;

const WORKSPACE_MOVED: &str = "workspace.moved";
const EVENTS_NOW_CARRYING_DATA: &[&str] = &[
    "workspace.created",
    "workspace.renamed",
    "tab.created",
    "tab.renamed",
];
const EVENT_LISTS: &[&str] = &["layout.apply", "layout.launch"];
const REQUESTS_SENT_AS_EVENTS: &[&str] = &[
    "client.perform",
    "client.key",
    "client.keys",
    "client.action",
];

pub(super) fn revision() -> Revision {
    Revision {
        added_events: &[WORKSPACE_MOVED],
        down_result: without_new_events,
        down_error: an_oversized_request_reads_as_an_unavailable_client,
        down_event: without_new_fields,
        ..Revision::new(REVISION)
    }
}

fn empty_the_data(event: &mut Value) {
    let carries_data = event["type"]
        .as_str()
        .is_some_and(|kind| EVENTS_NOW_CARRYING_DATA.contains(&kind));
    if carries_data {
        event["data"] = Value::Object(Map::new());
    }
}

fn without_new_events(_: &Layouts, method: &str, mut result: Value) -> Value {
    if EVENT_LISTS.contains(&method)
        && let Some(events) = result["events"].as_array_mut()
    {
        events.retain(|event| event["type"] != WORKSPACE_MOVED);
        events.iter_mut().for_each(empty_the_data);
    }
    result
}

fn without_new_fields(_: &Layouts, mut event: EventMessage) -> Option<EventMessage> {
    if event.kind == EVENT_DROPPED {
        event.payload = json!({"event_type": event.payload["event_type"]});
    } else {
        empty_the_data(&mut event.payload);
    }
    Some(event)
}

fn an_oversized_request_reads_as_an_unavailable_client(
    method: &str,
    mut error: ErrorMessage,
) -> ErrorMessage {
    if error.code != "too_large" || !REQUESTS_SENT_AS_EVENTS.contains(&method) {
        return error;
    }
    let Some(Value::Object(data)) = &mut error.data else {
        return error;
    };
    if data.remove("event_type").is_none() {
        return error;
    }
    data.remove("size");
    data.remove("limit");
    ErrorMessage {
        code: "client_unavailable".into(),
        message: "the client cannot receive the action now".into(),
        status: 409,
        data: error.data.filter(|data| *data != json!({})),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{API_REVISION, History};
    use super::*;

    const BEFORE: u32 = REVISION - 1;

    fn down(name: &str, payload: Value) -> Option<Value> {
        History::shipped()
            .down_event(
                &Layouts::default(),
                BEFORE,
                EventMessage {
                    kind: name.into(),
                    payload,
                },
            )
            .map(|event| event.payload)
    }

    #[test]
    fn a_client_of_the_revision_before_gets_the_events_it_knew() {
        let created = json!({"seq": 1, "type": "tab.created", "tab_id": 2, "data": {"name": "x"}});
        let known = json!({"seq": 1, "type": "tab.created", "tab_id": 2, "data": {}});
        assert_eq!(down("tab.created", created.clone()), Some(known.clone()));
        assert_eq!(down("events.follow", created), Some(known));
        let title = json!({"type": "terminal.title_changed", "data": {"title": "x"}});
        assert_eq!(down("events.follow", title.clone()), Some(title));
        let moved = json!({"type": "workspace.moved", "workspace_id": 1, "data": {}});
        assert_eq!(down("workspace.moved", moved.clone()), None);
        assert_eq!(down("events.follow", moved), None);
        assert_eq!(
            down(
                EVENT_DROPPED,
                json!({"event_type": "surface_event", "surface_id": 7, "size": 9})
            ),
            Some(json!({"event_type": "surface_event"}))
        );
    }

    #[test]
    fn a_layout_result_lists_only_the_events_the_client_knew() {
        let result = json!({"revision": 4, "events": [
            {"type": "workspace.moved", "workspace_id": 1, "data": {}},
            {"type": "tab.renamed", "tab_id": 2, "data": {"name": "x"}},
            {"type": "layout.changed", "tab_id": 2, "data": {"revision": 4}},
        ]});
        let history = History::shipped();
        assert_eq!(
            history.down_result(&Layouts::default(), BEFORE, "layout.apply", result.clone()),
            json!({"revision": 4, "events": [
                {"type": "tab.renamed", "tab_id": 2, "data": {}},
                {"type": "layout.changed", "tab_id": 2, "data": {"revision": 4}},
            ]})
        );
        assert_eq!(
            history.down_result(
                &Layouts::default(),
                API_REVISION,
                "layout.apply",
                result.clone()
            ),
            result
        );
    }

    #[test]
    fn a_client_of_the_revision_before_still_reads_the_old_code_for_an_oversized_request() {
        let history = History::shipped();
        let too_large = |data| ErrorMessage {
            code: "too_large".into(),
            message: "the event is too large".into(),
            status: 413,
            data,
        };
        let read = |revision, method: &str, error| {
            let error = history.down_error(&Layouts::default(), revision, method, error);
            (error.code, error.status, error.data)
        };
        let sizes = json!({"event_type": "client.perform", "size": 9, "limit": 8});
        let oversized = too_large(Some(sizes));
        assert_eq!(
            read(BEFORE, "client.perform", oversized.clone()),
            ("client_unavailable".into(), 409, None)
        );
        let mut failed_key = oversized.clone();
        failed_key.data = Some(json!({"event_type": "client_action", "action_failed": true}));
        assert_eq!(
            read(BEFORE, "client.key", failed_key),
            (
                "client_unavailable".into(),
                409,
                Some(json!({"action_failed": true}))
            )
        );
        assert_eq!(
            read(REVISION, "client.perform", oversized.clone()),
            ("too_large".into(), 413, oversized.data)
        );
        assert_eq!(
            read(BEFORE, "client.perform", too_large(None)),
            ("too_large".into(), 413, None)
        );
    }
}
