use std::collections::HashMap;

use serde_json::{Map, Value, json};

use super::{EventMessage, Layouts, Revision};
use crate::methods::events::EVENT_DROPPED;

pub const REVISION: u32 = 4;

const OLD_MODEL_VERSION: u64 = 3;

pub fn revision() -> Revision {
    Revision {
        renamed_events: &["slot.created", "slot.closed"],
        up,
        down_result,
        down_event,
        ..Revision::new(REVISION)
    }
}

fn up(layouts: &Layouts, method: &str, mut payload: Value) -> Value {
    match method {
        "events.follow" => follow_places(&mut payload),
        "client.follow" if payload["method"] == "events.follow" => {
            follow_places(&mut payload["params"]);
        }
        "action.invoke" => name_the_active_pane(layouts, &mut payload["ctx"]),
        _ => {}
    }
    payload
}

fn follow_places(params: &mut Value) {
    let Some(types) = params.get_mut("types").and_then(Value::as_array_mut) else {
        return;
    };
    let renamed: Vec<String> = types
        .iter()
        .filter_map(Value::as_str)
        .flat_map(|entry| entry.split(','))
        .map(|entry| match entry.trim() {
            "pane.*" => "pane.*,slot.*".to_string(),
            "pane.created" => "slot.created".to_string(),
            "pane.closed" => "slot.closed".to_string(),
            other => other.to_string(),
        })
        .collect();
    if types.iter().all(Value::is_string) {
        *types = renamed.into_iter().map(Value::String).collect();
    }
}

fn name_the_active_pane(layouts: &Layouts, context: &mut Value) {
    let shown = context["pane_id"].as_u64().and_then(|slot| {
        layouts.find(|layout| {
            layout
                .tabs()
                .find_map(|(_, tab)| tab.active_pane_of(slot))
                .map(|pane| pane.pane_id)
        })
    });
    if let Some(pane) = shown {
        context["pane_id"] = json!(pane);
    }
}

fn down_result(layouts: &Layouts, method: &str, mut result: Value) -> Value {
    match method {
        "workspace.view" => down_view(&mut result),
        "client.bootstrap" => down_view(&mut result["view"]),
        "layout.view" | "layout.attach" | "layout.adopt" => down_snapshot(&mut result["view"]),
        "layout.apply" | "layout.launch" => {
            if let Some(events) = result.get_mut("events").and_then(Value::as_array_mut) {
                *events = std::mem::take(events)
                    .into_iter()
                    .filter_map(|event| down_event_payload(layouts, event))
                    .collect();
            }
        }
        _ => {}
    }
    result
}

fn old_name(kind: &str) -> Option<&'static str> {
    match kind {
        "slot.created" => Some("pane.created"),
        "slot.closed" => Some("pane.closed"),
        _ => None,
    }
}

fn down_event(layouts: &Layouts, mut event: EventMessage) -> Option<EventMessage> {
    if event.kind == EVENT_DROPPED {
        for field in ["event_type", "payload_type"] {
            if let Some(known) = event.payload[field].as_str().and_then(old_name) {
                event.payload[field] = json!(known);
            }
        }
        return Some(event);
    }
    let kind = event.kind;
    let names_the_payload = event.payload["type"] == kind;
    let payload = down_event_payload(layouts, event.payload)?;
    let kind = match payload["type"].as_str() {
        Some(renamed) if names_the_payload => renamed.to_string(),
        _ => kind,
    };
    Some(EventMessage { kind, payload })
}

fn down_event_payload(layouts: &Layouts, mut payload: Value) -> Option<Value> {
    let Some(fields) = payload.as_object_mut() else {
        return Some(payload);
    };
    let renamed = match fields.get("type").and_then(Value::as_str) {
        Some("pane.created" | "pane.closed") => return None,
        Some("pane.focused") => {
            let same_slot = fields
                .get_mut("data")
                .and_then(Value::as_object_mut)
                .and_then(|data| data.remove("same_slot"));
            if same_slot == Some(Value::Bool(true)) {
                return None;
            }
            None
        }
        Some(kind) => old_name(kind),
        None => None,
    };
    if let Some(kind) = renamed {
        fields.insert("type".to_string(), json!(kind));
    }
    let pane = fields.remove("pane_id");
    let slot = fields.remove("slot_id").and_then(|slot| slot.as_u64());
    let known = || Some(layouts.pane(pane?.as_u64()?)?.pane.slot_id);
    if let Some(slot) = slot.or_else(known) {
        fields.insert("pane_id".to_string(), json!(slot));
    }
    Some(payload)
}

fn down_view(view: &mut Value) {
    if !view.is_object() {
        return;
    }
    for tab in items_mut(view, "tabs") {
        let mut active = HashMap::new();
        down_view_node(&mut tab["root"], &mut active);
        for layer in items_mut(tab, "floating") {
            down_view_node(&mut layer["root"], &mut active);
        }
        let panes = tab["panes"].take();
        let mut slots = HashMap::new();
        let mut places: Vec<(Value, Value, Vec<Value>)> = Vec::new();
        for mut pane in panes.as_array().cloned().unwrap_or_default() {
            let slot = pane["slot_id"].take();
            let (id, surface) = (pane["pane_id"].as_u64(), pane["surface"].take());
            if let (Some(id), Some(slot)) = (id, slot.as_u64()) {
                slots.insert(id, slot);
            }
            let shown = slot
                .as_u64()
                .and_then(|slot| active.get(&slot))
                .is_none_or(|active| Some(*active) == id)
                .then(|| surface["surface_id"].clone());
            match places.last_mut() {
                Some((last, active, surfaces)) if *last == slot => {
                    if let Some(shown) = shown {
                        *active = shown;
                    }
                    surfaces.push(surface);
                }
                _ => places.push((slot, shown.unwrap_or(Value::Null), vec![surface])),
            }
        }
        tab["panes"] = places
            .into_iter()
            .map(|(slot, active, surfaces)| {
                json!({"pane_id": slot, "active_surface_id": active, "surfaces": surfaces})
            })
            .collect();
        for field in [
            "focused_pane_id",
            "zoomed_pane_id",
            "zoomed_floating_pane_id",
        ] {
            tab[field] = json!(tab[field].as_u64().and_then(|pane| slots.get(&pane)));
        }
    }
    if let Some(layout) = view.get_mut("layout") {
        items_mut(layout, "tabs").for_each(down_model_tab);
    }
}

fn down_view_node(node: &mut Value, active: &mut HashMap<u64, u64>) {
    match node["kind"].as_str() {
        Some("group") => {
            if let (Some(slot), Some(pane)) =
                (node["slot_id"].as_u64(), node["active_pane_id"].as_u64())
            {
                active.insert(slot, pane);
            }
            *node = json!({"kind": "pane", "pane_id": node["slot_id"]});
        }
        Some("pane") => *node = json!({"kind": "pane", "pane_id": node["slot_id"]}),
        _ => {
            for child in items_mut(node, "children") {
                down_view_node(&mut child["node"], active);
            }
        }
    }
}

fn down_snapshot(snapshot: &mut Value) {
    if let Some(state) = snapshot.get_mut("state").filter(|state| state.is_object()) {
        state["version"] = json!(OLD_MODEL_VERSION);
        for workspace in items_mut(state, "workspaces") {
            items_mut(workspace, "tabs").for_each(down_model_tab);
        }
    }
    if let Some(undo) = snapshot.get_mut("undo") {
        for record in items_mut(undo, "records") {
            if let Some(pane) = record.get_mut("pane") {
                down_model_node(pane);
            }
            items_mut(record, "panes").for_each(down_model_node);
        }
    }
}

fn down_model_tab(tab: &mut Value) {
    if let Some(root) = tab.get_mut("root") {
        down_model_node(root);
    }
    for layer in items_mut(tab, "floating") {
        down_model_node(&mut layer["root"]);
    }
}

fn down_model_node(node: &mut Value) {
    let Some(fields) = node.as_object_mut() else {
        return;
    };
    if let Some(surface) = fields.remove("surface") {
        let slot = fields.remove("slot").unwrap_or_default();
        old_pane(fields, slot, vec![surface], json!(0));
    } else if fields.get("kind").is_some_and(|kind| kind == "group") {
        let panes = fields.remove("panes").unwrap_or_default();
        let surfaces = panes
            .as_array()
            .into_iter()
            .flatten()
            .map(|pane| pane["surface"].clone())
            .collect();
        let slot = fields.remove("id").unwrap_or_default();
        let active = fields.remove("active").unwrap_or_default();
        fields.insert("kind".to_string(), json!("pane"));
        old_pane(fields, slot, surfaces, active);
    } else {
        for child in items_mut(node, "children") {
            down_model_node(&mut child["node"]);
        }
    }
}

fn old_pane(fields: &mut Map<String, Value>, slot: Value, surfaces: Vec<Value>, active: Value) {
    fields.insert("id".to_string(), slot);
    fields.insert("surfaces".to_string(), Value::Array(surfaces));
    fields.insert("active".to_string(), active);
}

pub(super) fn items_mut<'a>(
    value: &'a mut Value,
    field: &str,
) -> impl Iterator<Item = &'a mut Value> {
    value
        .get_mut(field)
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::{History, Layout};
    use super::*;
    use crate::methods::workspace::WorkspaceView;

    const OLD: u32 = REVISION - 1;

    fn surface(id: u64) -> Value {
        json!({
            "surface_id": id, "type": "terminal", "variant": "terminal.shell",
            "name": null, "owner": null, "session": null,
            "ui": ["terminal"], "drag": [], "drop": ["file", "directory"],
        })
    }

    fn old_surface(id: u64) -> Value {
        json!({"surface_id": id, "kind": "terminal", "name": null, "owner": null, "session": null})
    }

    fn view() -> Value {
        json!({
            "revision": 9, "workspace_id": 1, "title": "one", "active_tab_id": 2,
            "tabs": [{
                "tab_id": 2, "name": null,
                "focused_pane_id": 22, "zoomed_pane_id": null, "zoomed_floating_pane_id": 40,
                "root": {"kind": "split", "split_id": 5, "direction": "vertical", "children": [
                    {"ratio": 0.5, "node": {"kind": "group", "slot_id": 10, "pane_ids": [21, 22, 23], "active_pane_id": 22}},
                    {"ratio": 0.5, "node": {"kind": "pane", "slot_id": 11, "pane_id": 30}},
                ]},
                "floating": [{
                    "layer_id": 6, "minimized": false,
                    "bounds": {"x": 0.0, "y": 0.0, "width": 0.5, "height": 0.5},
                    "root": {"kind": "pane", "slot_id": 12, "pane_id": 40},
                }],
                "panes": [
                    {"pane_id": 21, "slot_id": 10, "surface": surface(121)},
                    {"pane_id": 22, "slot_id": 10, "surface": surface(122)},
                    {"pane_id": 23, "slot_id": 10, "surface": surface(123)},
                    {"pane_id": 30, "slot_id": 11, "surface": surface(130)},
                    {"pane_id": 40, "slot_id": 12, "surface": surface(140)},
                ],
            }],
            "layout": {"id": 1, "tabs": [{"id": 2, "focused": 10, "root": {
                "kind": "group", "id": 10, "active": 1,
                "panes": [
                    {"id": 21, "slot": 10, "surface": {"id": 121, "definition": {}}},
                    {"id": 22, "slot": 10, "surface": {"id": 122, "definition": {}}},
                ],
            }}]},
        })
    }

    fn layouts() -> Layouts {
        let held: WorkspaceView = serde_json::from_value(view()).unwrap();
        Layouts {
            now: Arc::new(Layout {
                workspaces: vec![Arc::new(held)],
            }),
            ..Layouts::default()
        }
    }

    fn heard(layouts: &Layouts, payload: Value) -> Option<Value> {
        let kind = payload["type"].as_str()?.to_string();
        let message = EventMessage { kind, payload };
        let old = History::shipped().down_event(layouts, OLD, message)?;
        assert_eq!(old.payload["type"], old.kind);
        Some(old.payload)
    }

    #[test]
    fn an_older_client_sees_a_group_as_the_pane_named_by_its_slot() {
        let old = History::shipped().down_result(&layouts(), OLD, "workspace.view", view());
        let tab = &old["tabs"][0];
        assert_eq!(
            tab["panes"],
            json!([
                {"pane_id": 10, "active_surface_id": 122, "surfaces": [old_surface(121), old_surface(122), old_surface(123)]},
                {"pane_id": 11, "active_surface_id": 130, "surfaces": [old_surface(130)]},
                {"pane_id": 12, "active_surface_id": 140, "surfaces": [old_surface(140)]},
            ])
        );
        assert_eq!(
            tab["root"]["children"][0]["node"],
            json!({"kind": "pane", "pane_id": 10})
        );
        assert_eq!(
            tab["root"]["children"][1]["node"],
            json!({"kind": "pane", "pane_id": 11})
        );
        assert_eq!(
            tab["floating"][0]["root"],
            json!({"kind": "pane", "pane_id": 12})
        );
        assert_eq!(tab["focused_pane_id"], 10);
        assert_eq!(tab["zoomed_pane_id"], Value::Null);
        assert_eq!(tab["zoomed_floating_pane_id"], 12);
        assert_eq!(
            old["layout"]["tabs"][0]["root"],
            json!({"kind": "pane", "id": 10, "active": 1, "surfaces": [
                {"id": 121, "definition": {}}, {"id": 122, "definition": {}},
            ]})
        );
        let bootstrap = json!({"status": {}, "workspaces": [], "view": view(), "tickets": []});
        let bootstrap =
            History::shipped().down_result(&layouts(), OLD, "client.bootstrap", bootstrap);
        assert_eq!(bootstrap["view"], old);
        let empty = json!({"status": {}, "workspaces": [], "view": null, "tickets": []});
        assert_eq!(
            History::shipped().down_result(&layouts(), OLD, "client.bootstrap", empty.clone()),
            empty
        );
    }

    #[test]
    fn an_older_client_reads_the_model_and_its_undo_records_in_their_old_form() {
        let pane = json!({"id": 21, "slot": 10, "surface": {"id": 121, "definition": {}}});
        let mut plain = pane.clone();
        plain["kind"] = json!("pane");
        let answer = json!({"epoch": "e", "revision": 4, "attached": true, "view": {
            "revision": 4,
            "state": {"version": 4, "active_workspace": 0, "workspaces": [
                {"id": 1, "tabs": [{"id": 2, "root": plain}]}
            ]},
            "undo": {"held": [], "records": [
                {"kind": "pane", "workspace": 1, "tab": 2, "worktree": null, "pane": pane},
                {"kind": "tab", "workspace": 1, "tab": 3, "index": 0, "panes": [pane]},
            ]},
        }});
        let old = History::shipped().down_result(&Layouts::default(), OLD, "layout.view", answer);
        let expected = json!({"id": 10, "active": 0, "surfaces": [{"id": 121, "definition": {}}]});
        let view = &old["view"];
        let mut root = view["state"]["workspaces"][0]["tabs"][0]["root"].clone();
        assert_eq!(root["kind"].take(), "pane");
        root.as_object_mut().unwrap().remove("kind");
        assert_eq!(root, expected);
        assert_eq!(view["undo"]["records"][0]["pane"], expected);
        assert_eq!(view["undo"]["records"][1]["panes"], json!([expected]));
        assert_eq!(view["state"]["version"], 3);
        let unchanged = json!({"epoch": "e", "revision": 4, "attached": true, "view": null});
        assert_eq!(
            History::shipped().down_result(
                &Layouts::default(),
                OLD,
                "layout.view",
                unchanged.clone()
            ),
            unchanged
        );
    }

    #[test]
    fn an_older_client_hears_of_a_place_where_it_heard_of_a_pane() {
        let layouts = layouts();
        let ids = |kind: &str, slot: u64, pane: Option<u64>| {
            let mut payload = json!({"type": kind, "seq": 7, "tab_id": 2, "slot_id": slot});
            if let Some(pane) = pane {
                payload["pane_id"] = json!(pane);
            }
            payload
        };
        let named =
            |kind: &str, pane: u64| json!({"type": kind, "seq": 7, "tab_id": 2, "pane_id": pane});
        for (sent, expected) in [
            (
                ids("slot.created", 10, None),
                Some(named("pane.created", 10)),
            ),
            (ids("slot.closed", 10, None), Some(named("pane.closed", 10))),
            (ids("pane.created", 10, Some(21)), None),
            (ids("pane.closed", 10, Some(21)), None),
            (
                ids("pane.focused", 10, Some(22)),
                Some(named("pane.focused", 10)),
            ),
            (
                ids("surface.created", 10, Some(23)),
                Some(named("surface.created", 10)),
            ),
        ] {
            assert_eq!(heard(&layouts, sent.clone()), expected, "{sent}");
            let followed = EventMessage {
                kind: "events.follow".to_string(),
                payload: sent.clone(),
            };
            assert_eq!(
                History::shipped()
                    .down_event(&layouts, OLD, followed)
                    .map(|event| (event.kind, event.payload)),
                expected.map(|payload| ("events.follow".to_string(), payload)),
                "{sent}"
            );
        }
    }

    #[test]
    fn a_dropped_event_goes_by_the_name_an_older_client_knows() {
        let dropped = |kind: &str| EventMessage {
            kind: EVENT_DROPPED.to_string(),
            payload: json!({"event_type": "events.follow", "payload_type": kind,
                "workspace_id": 1, "size": 9}),
        };
        let down = |to: u32| History::shipped().down_event(&layouts(), to, dropped("slot.created"));
        assert_eq!(down(OLD), Some(dropped("pane.created")));
        assert_eq!(down(REVISION), Some(dropped("slot.created")));
        let named = EventMessage {
            kind: EVENT_DROPPED.to_string(),
            payload: json!({"event_type": "slot.closed", "size": 9}),
        };
        let known = json!({"event_type": "pane.closed"});
        let old = History::shipped().down_event(&layouts(), 2, named);
        assert_eq!(old.map(|event| event.payload), Some(known));
    }

    #[test]
    fn a_focus_that_stays_in_its_group_is_hidden_from_an_older_client() {
        let layouts = layouts();
        let focused = |same_slot: bool| {
            json!({"type": "pane.focused", "tab_id": 2, "slot_id": 10, "pane_id": 21,
                "data": {"same_slot": same_slot}})
        };
        let known = json!({"type": "pane.focused", "tab_id": 2, "pane_id": 10, "data": {}});
        assert_eq!(heard(&layouts, focused(true)), None);
        assert_eq!(heard(&layouts, focused(false)), Some(known.clone()));
        let applied = json!({"revision": 13, "events": [focused(true), focused(false)]});
        let old = History::shipped().down_result(&layouts, OLD, "layout.apply", applied);
        assert_eq!(old["events"], json!([known]));
    }

    #[test]
    fn a_pane_found_in_neither_layout_never_reaches_an_older_client_by_its_own_id() {
        let layouts = layouts();
        let without_slot =
            |pane: u64| json!({"type": "pane.focused", "tab_id": 2, "pane_id": pane, "data": {}});
        assert_eq!(
            heard(&layouts, without_slot(23)),
            Some(json!({"type": "pane.focused", "tab_id": 2, "pane_id": 10, "data": {}}))
        );
        assert_eq!(
            heard(&layouts, without_slot(77)),
            Some(json!({"type": "pane.focused", "tab_id": 2, "data": {}}))
        );
        let applied = json!({"revision": 13, "events": [
            {"type": "slot.created", "tab_id": 2, "slot_id": 70, "data": {}},
            {"type": "pane.created", "tab_id": 2, "slot_id": 70, "pane_id": 77, "data": {}},
            {"type": "surface.created", "tab_id": 2, "slot_id": 70, "pane_id": 77, "surface_id": 78, "data": {}},
            {"type": "pane.focused", "tab_id": 2, "pane_id": 77, "data": {}},
        ]});
        let old = History::shipped().down_result(&layouts, OLD, "layout.apply", applied);
        assert_eq!(
            old["events"],
            json!([
                {"type": "pane.created", "tab_id": 2, "pane_id": 70, "data": {}},
                {"type": "surface.created", "tab_id": 2, "pane_id": 70, "surface_id": 78, "data": {}},
                {"type": "pane.focused", "tab_id": 2, "data": {}},
            ])
        );
    }

    #[test]
    fn an_older_client_follows_places_and_starts_an_action_on_the_pane_on_screen() {
        let history = History::shipped();
        let up = |method: &str, payload: Value| history.up(&layouts(), OLD, method, payload);
        let types = json!({"types": ["terminal.*", "pane.created, pane.closed", "pane.*"]});
        let followed = json!(["terminal.*", "slot.created", "slot.closed", "pane.*,slot.*"]);
        assert_eq!(up("events.follow", types.clone())["types"], followed);
        let wrapped = json!({"method": "events.follow", "params": types});
        assert_eq!(up("client.follow", wrapped)["params"]["types"], followed);
        let invoked = up(
            "action.invoke",
            json!({"name": "a", "ctx": {"pane_id": 10}}),
        );
        assert_eq!(invoked["ctx"]["pane_id"], 22);
        let ops = json!({"ops": [{"op": "split", "target": 10, "pane": {"id": 99, "surfaces": [], "active": 0}}]});
        assert_eq!(up("layout.apply", ops.clone()), ops);
    }
}
