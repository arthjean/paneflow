use serde_json::{Value, json};

use super::{Layouts, Revision, grouped_input, items_mut};

pub(super) const REVISION: u32 = grouped_input::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &[
            "focus_history.reverse",
            "workspace.focus_direction",
            "workspace.focus_next_pane",
            "workspace.focus_previous_pane",
            "workspace.focus_next_tab",
            "workspace.focus_previous_tab",
            "workspace.focus_tab",
        ],
        requires,
        up,
        down_result,
        ..Revision::new(REVISION)
    }
}

fn requires(method: &str, payload: &Value) -> bool {
    let is_new = |op: &Value| {
        op["op"] == "show_pane"
            || op["op"] == "move_tab" && (!op["focus"].is_null() || !op["before"].is_null())
    };
    match method {
        "surface.focus" => !payload["workspace_id"].is_null(),
        "surface.split" => !payload["split_id"].is_null() || !payload["tab_id"].is_null(),
        "layout.apply" => {
            let listed = payload["ops"].as_array().into_iter().flatten();
            payload.get("op").into_iter().chain(listed).any(is_new)
        }
        _ => false,
    }
}

fn up(_: &Layouts, method: &str, mut payload: Value) -> Value {
    if method == "layout.apply" {
        items_mut(&mut payload, "ops").for_each(show_what_moves);
        payload.get_mut("op").into_iter().for_each(show_what_moves);
    }
    payload
}

fn show_what_moves(op: &mut Value) {
    if op["op"] == "move_tab" {
        op["focus"] = json!(true);
    }
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    if method == "surface.split"
        && let Some(done) = result.as_object_mut()
    {
        done.remove("anchor_id");
    }
    result
}

#[cfg(test)]
mod tests {
    use super::super::History;
    use super::*;

    #[test]
    fn an_older_client_still_shows_the_tab_it_moves() {
        let history = History::shipped();
        let moved = json!({"op": "move_tab", "tab": 3, "workspace": 1});
        let shown = json!({"op": "move_tab", "tab": 3, "workspace": 1, "focus": true});
        for revision in [2, REVISION - 1] {
            let up = |params| history.up(&Layouts::default(), revision, "layout.apply", params);
            assert_eq!(
                up(json!({"ops": [moved.clone()]})),
                json!({"ops": [shown.clone()]})
            );
            assert_eq!(
                up(json!({"op": moved.clone()})),
                json!({"op": shown.clone()})
            );
        }
        let same = json!({"ops": [moved]});
        assert_eq!(
            history.up(&Layouts::default(), REVISION, "layout.apply", same.clone()),
            same
        );
    }

    #[test]
    fn an_older_client_reads_the_split_it_knows() {
        let done = json!({"split": true, "anchor_id": 7, "surface_id": 9});
        let history = History::shipped();
        assert_eq!(
            history.down_result(
                &Layouts::default(),
                REVISION - 1,
                "surface.split",
                done.clone()
            ),
            json!({"split": true, "surface_id": 9})
        );
        assert_eq!(
            history.down_result(&Layouts::default(), REVISION, "surface.split", done.clone()),
            done
        );
    }

    #[test]
    fn a_request_that_uses_a_new_field_needs_the_revision() {
        let history = History::shipped();
        for (method, payload) in [
            ("focus_history.reverse", json!({})),
            ("workspace.focus_direction", json!({"direction": "left"})),
            ("surface.focus", json!({"surface_id": 1, "workspace_id": 1})),
            (
                "surface.split",
                json!({"direction": "vertical", "split_id": 4}),
            ),
            (
                "surface.split",
                json!({"direction": "vertical", "tab_id": 4}),
            ),
            (
                "layout.apply",
                json!({"op": {"op": "show_pane", "pane": 1}}),
            ),
            (
                "layout.apply",
                json!({"ops": [{"op": "move_tab", "tab": 1, "workspace": 2, "focus": false}]}),
            ),
            (
                "layout.apply",
                json!({"ops": [{"op": "move_tab", "tab": 1, "workspace": 2, "before": 3}]}),
            ),
        ] {
            assert_eq!(
                history.request_since(method, &payload),
                REVISION,
                "{method} {payload}"
            );
        }
        for (method, payload) in [
            ("surface.focus", json!({"surface_id": 1})),
            (
                "surface.split",
                json!({"direction": "vertical", "surface_id": 4}),
            ),
            (
                "layout.apply",
                json!({"ops": [{"op": "move_tab", "tab": 1, "workspace": 2, "index": 0}]}),
            ),
        ] {
            assert!(
                history.request_since(method, &payload) < REVISION,
                "{method} {payload}"
            );
        }
    }
}
