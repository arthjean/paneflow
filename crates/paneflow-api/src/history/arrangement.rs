use serde_json::{Value, json};

use super::{Layouts, Revision, items_mut, key_modes};

pub(super) const REVISION: u32 = key_modes::REVISION + 1;

const ADDED_OPS: &[&str] = &["lower_layer", "reorder_pane", "resize_pane", "zoom_pane"];

pub(super) fn revision() -> Revision {
    Revision {
        requires: arranges,
        up,
        down_result,
        ..Revision::new(REVISION)
    }
}

fn arranges(method: &str, payload: &Value) -> bool {
    let ops = payload["ops"].as_array().into_iter().flatten();
    method == "layout.apply" && std::iter::once(&payload["op"]).chain(ops).any(is_newer)
}

fn is_newer(op: &Value) -> bool {
    let given = |field: &str| !op[field].is_null();
    let opens_a_layout = || op["pane"]["kind"] == "split";
    match op["op"].as_str() {
        Some("split") => given("ratio") || opens_a_layout(),
        Some("move_pane") => given("ratio"),
        Some("open_floating") => !given("tab") || opens_a_layout(),
        Some("open_tab") => op["focus"] == false,
        Some("raise_layer") => given("above"),
        Some("reorder_workspace") => given("before") || !given("to"),
        Some(name) => ADDED_OPS.contains(&name),
        None => false,
    }
}

fn up(_: &Layouts, method: &str, mut payload: Value) -> Value {
    if method == "layout.adopt" {
        for record in items_mut(&mut payload["view"]["undo"], "records") {
            let place = |pane: Value| json!({"id": pane["slot"], "active": 0, "panes": [pane]});
            let Some(fields) = record.as_object_mut() else {
                continue;
            };
            if let Some(pane) = fields.remove("pane") {
                fields.insert("place".to_string(), place(pane));
            }
            if let Some(Value::Array(panes)) = fields.remove("panes") {
                let places = panes.into_iter().map(place).collect();
                fields.insert("places".to_string(), places);
            }
        }
    }
    payload
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    match method {
        "layout.apply" => {
            if let Some(fields) = result.as_object_mut() {
                fields.remove("results");
            }
        }
        "worker.status" => {
            if let Some(layout) = result.pointer_mut("/layout").and_then(Value::as_object_mut) {
                layout.remove("set_aside");
            }
        }
        "workspace.view" => forget_areas(&mut result),
        "client.bootstrap" => forget_areas(&mut result["view"]),
        "layout.view" | "layout.attach" | "layout.adopt" => {
            keep_the_pane_on_screen(&mut result["view"]);
        }
        _ => {}
    }
    result
}

fn forget_areas(view: &mut Value) {
    for tab in items_mut(view, "tabs") {
        forget_area(&mut tab["root"]);
        for layer in items_mut(tab, "floating") {
            forget_area(&mut layer["root"]);
        }
    }
}

fn forget_area(node: &mut Value) {
    if let Some(fields) = node.as_object_mut() {
        fields.remove("rect");
    }
    for child in items_mut(node, "children") {
        forget_area(&mut child["node"]);
    }
}

fn keep_the_pane_on_screen(snapshot: &mut Value) {
    let Some(undo) = snapshot.get_mut("undo") else {
        return;
    };
    for record in items_mut(undo, "records") {
        let Some(fields) = record.as_object_mut() else {
            continue;
        };
        fields.remove("grouped");
        if let Some(place) = fields.remove("place") {
            fields.insert("pane".to_string(), pane_on_screen(&place));
        }
        if let Some(Value::Array(places)) = fields.remove("places") {
            let panes = places.iter().map(pane_on_screen).collect();
            fields.insert("panes".to_string(), panes);
        }
    }
}

fn pane_on_screen(place: &Value) -> Value {
    let active = place["active"].as_u64().unwrap_or(0) as usize;
    place["panes"][active].clone()
}

#[cfg(test)]
mod tests {
    use super::super::History;
    use super::*;

    const BEFORE: u32 = REVISION - 1;

    fn since(op: Value) -> u32 {
        History::shipped().request_since("layout.apply", &json!({"ops": [op]}))
    }

    #[test]
    fn only_the_new_ops_and_fields_need_the_revision() {
        for op in [
            json!({"op": "lower_layer", "layer": 1}),
            json!({"op": "reorder_pane", "pane": 1, "to": 0}),
            json!({"op": "resize_pane", "before": 1, "after": 2, "direction": "vertical", "ratio": 0.5}),
            json!({"op": "zoom_pane"}),
            json!({"op": "raise_layer", "layer": 1, "above": 2}),
            json!({"op": "split", "target": 1, "ratio": 0.2}),
            json!({"op": "split", "target": 1, "pane": {"kind": "split"}}),
            json!({"op": "move_pane", "pane": 1, "target": 2, "ratio": 0.2}),
            json!({"op": "open_floating", "pane": {"id": 1}}),
            json!({"op": "open_tab", "focus": false}),
            json!({"op": "reorder_workspace", "workspace": 1, "before": 2}),
            json!({"op": "reorder_workspace", "workspace": 1}),
        ] {
            assert_eq!(since(op.clone()), REVISION, "{op}");
        }
        for op in [
            json!({"op": "split", "target": 1, "pane": {"id": 2}, "ratio": null}),
            json!({"op": "raise_layer", "layer": 1, "above": null}),
            json!({"op": "open_floating", "tab": 3, "pane": {"kind": "pane", "id": 1}}),
            json!({"op": "reorder_workspace", "workspace": 1, "to": 2}),
            json!({"op": "open_tab", "focus": true}),
            json!({"op": "swap_panes", "a": 1, "b": 2}),
            json!({"op": "set_zoom", "tab": 1, "pane": null}),
        ] {
            assert!(since(op.clone()) < REVISION, "{op}");
        }
    }

    #[test]
    fn an_older_client_reads_answers_without_the_new_fields() {
        let down = |method: &str, value: Value| {
            History::shipped().down_result(&Layouts::default(), BEFORE, method, value)
        };
        assert_eq!(
            down(
                "layout.apply",
                json!({"revision": 2, "events": [], "results": [{}]})
            ),
            json!({"revision": 2, "events": []})
        );
        assert_eq!(
            down(
                "worker.status",
                json!({"pid": 1, "layout": {"writes": 0, "set_aside": []}})
            ),
            json!({"pid": 1, "layout": {"writes": 0}})
        );
        let area = json!({"x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0});
        let node = |rect: bool| {
            let mut leaf = json!({"kind": "pane", "slot_id": 3, "pane_id": 4});
            let mut split = json!({"kind": "split", "split_id": 5, "direction": "vertical"});
            if rect {
                leaf["rect"] = area.clone();
                split["rect"] = area.clone();
            }
            split["children"] = json!([{"ratio": 1.0, "node": leaf}]);
            split
        };
        let view = |rect: bool| {
            json!({"tabs": [{
                "root": node(rect),
                "floating": [{"layer_id": 6, "bounds": area, "root": node(rect)}],
            }]})
        };
        assert_eq!(down("workspace.view", view(true)), view(false));
        assert_eq!(
            down("client.bootstrap", json!({"view": view(true)})),
            json!({"view": view(false)})
        );
    }

    #[test]
    fn an_older_client_knows_a_closed_group_by_the_pane_on_screen() {
        let pane = |id: u64| json!({"id": id, "slot": 10, "surface": {"id": 100 + id}});
        let answer = json!({"view": {"undo": {"held": [], "records": [
            {"kind": "pane", "tab": 2, "grouped": {"index": 1, "active": true},
             "place": {"id": 10, "active": 0, "panes": [pane(21)]}},
            {"kind": "tab", "tab": 3,
             "places": [{"id": 10, "active": 1, "panes": [pane(21), pane(22)]}]},
        ]}}});
        let old =
            History::shipped().down_result(&Layouts::default(), BEFORE, "layout.view", answer);
        let records = json!([
            {"kind": "pane", "tab": 2, "pane": pane(21)},
            {"kind": "tab", "tab": 3, "panes": [pane(22)]},
        ]);
        assert_eq!(old["view"]["undo"]["records"], records);
        let adopted = History::shipped().up(&Layouts::default(), BEFORE, "layout.adopt", old);
        assert_eq!(
            adopted["view"]["undo"]["records"][1]["places"],
            json!([{"id": 10, "active": 0, "panes": [pane(22)]}])
        );
    }
}
