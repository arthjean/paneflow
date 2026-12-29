use serde_json::{Value, json};

use super::{ErrorMessage, Layouts, Revision, items_mut};
use crate::methods::availability::SURFACE_UNAVAILABLE;

pub const REVISION: u32 = super::client_scripts::REVISION + 1;
const FIELD: &str = "availability";

pub(super) fn revision() -> Revision {
    Revision {
        added_events: &["surface.availability_changed"],
        down_result: without_availability,
        down_error: as_a_surface_that_does_not_run,
        ..Revision::new(REVISION)
    }
}

fn remove_from(value: &mut Value) {
    if let Some(fields) = value.as_object_mut() {
        fields.remove(FIELD);
    }
}

fn down_view(view: &mut Value) {
    for tab in items_mut(view, "tabs") {
        for pane in items_mut(tab, "panes") {
            remove_from(&mut pane["surface"]);
        }
    }
}

fn without_availability(_: &Layouts, method: &str, mut result: Value) -> Value {
    match method {
        "workspace.view" => down_view(&mut result),
        "client.bootstrap" => {
            if let Some(view) = result.get_mut("view") {
                down_view(view);
            }
        }
        "surface.describe" => {
            if let Some(surface) = result.get_mut("surface") {
                remove_from(surface);
            }
        }
        "workspace.list_surfaces" => items_mut(&mut result, "surfaces").for_each(remove_from),
        "surface_type.list" => items_mut(&mut result, "types").for_each(remove_from),
        _ => {}
    }
    result
}

fn as_a_surface_that_does_not_run(_: &str, error: ErrorMessage) -> ErrorMessage {
    if error.code != SURFACE_UNAVAILABLE {
        return error;
    }
    ErrorMessage {
        code: "conflict".into(),
        data: Some(json!({"reason": "surface_not_live"})),
        ..error
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{EventMessage, History};
    use crate::methods::availability::Availability;

    fn unavailable() -> Value {
        Availability::unavailable("type_missing", "Nothing offers it.").to_value()
    }

    #[test]
    fn an_older_client_reads_every_answer_without_the_availability() {
        let history = History::shipped();
        let surface = |availability: Option<Value>| {
            let mut surface = json!({"surface_id": 5, "live": false});
            if let Some(availability) = availability {
                surface[FIELD] = availability;
            }
            surface
        };
        let view = |given: Option<Value>| json!({"tabs": [{"tab_id": 2, "panes": [{"pane_id": 3, "surface": surface(given)}]}]});
        type Answer<'a> = (&'a str, &'a dyn Fn(Option<Value>) -> Value);
        let answers: [Answer<'_>; 5] = [
            ("workspace.view", &view),
            ("client.bootstrap", &|given| json!({"view": view(given)})),
            (
                "surface.describe",
                &|given| json!({"surface": surface(given)}),
            ),
            (
                "workspace.list_surfaces",
                &|given| json!({"surfaces": [surface(given)]}),
            ),
            ("surface_type.list", &|given| {
                let mut listed = surface(given);
                listed["sandbox"] = json!(false);
                json!({"types": [listed]})
            }),
        ];
        for (method, answer) in answers {
            let down = |revision| {
                let full = answer(Some(unavailable()));
                history.down_result(&Layouts::default(), revision, method, full)
            };
            assert_eq!(down(REVISION - 1), answer(None), "{method}");
            assert_eq!(down(REVISION), answer(Some(unavailable())), "{method}");
        }
        assert_eq!(
            history.down_result(
                &Layouts::default(),
                REVISION - 1,
                "client.bootstrap",
                json!({"view": null})
            ),
            json!({"view": null})
        );
    }

    #[test]
    fn an_older_client_keeps_the_refusal_it_knew_and_never_hears_the_event() {
        let history = History::shipped();
        let error = ErrorMessage {
            code: SURFACE_UNAVAILABLE.into(),
            message: "surface 5 is unavailable".into(),
            status: 409,
            data: Some(unavailable()),
        };
        let down = |revision| {
            history.down_error(&Layouts::default(), revision, "surface.call", error.clone())
        };
        assert_eq!(down(REVISION), error);
        assert_eq!(
            down(REVISION - 1),
            ErrorMessage {
                code: "conflict".into(),
                data: Some(json!({"reason": "surface_not_live"})),
                ..error.clone()
            }
        );
        let event = EventMessage {
            kind: "surface.availability_changed".into(),
            payload: json!({"surface_id": 5, "data": {}}),
        };
        assert_eq!(
            history.down_event(&Layouts::default(), REVISION - 1, event),
            None
        );
    }
}
