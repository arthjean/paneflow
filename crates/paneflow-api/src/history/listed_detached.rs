use serde_json::Value;

use super::{Layouts, Revision, items_mut, repeated_takes};

pub(super) const REVISION: u32 = repeated_takes::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        down_result,
        ..Revision::new(REVISION)
    }
}

fn down_view(view: &mut Value) {
    if let Some(layout) = view.get_mut("layout").and_then(Value::as_object_mut) {
        layout.remove("detached");
    }
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    match method {
        "workspace.view" => down_view(&mut result),
        "client.bootstrap" | "workspace.attach" | "workspace.attach_all" => {
            if let Some(view) = result.get_mut("view") {
                down_view(view);
            }
            for list in ["attached_workspaces", "workspaces"] {
                items_mut(&mut result, list)
                    .filter_map(|entry| entry.get_mut("view"))
                    .for_each(down_view);
            }
        }
        _ => {}
    }
    result
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::History;

    #[test]
    fn an_older_client_reads_every_view_without_the_detached_surfaces() {
        let view = |layout: Value| json!({"workspace_id": 1, "tabs": [], "layout": layout});
        let now = view(json!({"id": 1, "tabs": [], "detached": [{"id": 5}]}));
        let before = view(json!({"id": 1, "tabs": []}));
        let answers = |view: &Value| {
            [
                ("workspace.view", view.clone()),
                ("workspace.attach", json!({"view": view})),
                (
                    "workspace.attach_all",
                    json!({"workspaces": [{"view": view}]}),
                ),
                (
                    "client.bootstrap",
                    json!({"view": view, "attached_workspaces": [{"view": view}]}),
                ),
            ]
        };
        let history = History::shipped();
        for ((method, now), (_, before)) in answers(&now).into_iter().zip(answers(&before)) {
            let down =
                |revision| history.down_result(&Layouts::default(), revision, method, now.clone());
            assert_eq!(down(REVISION - 1), before, "{method}");
            assert_eq!(down(REVISION), now, "{method}");
        }
    }
}
