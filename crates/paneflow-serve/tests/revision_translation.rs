#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use paneflow_api::history::{EventMessage, History, Layouts, Revision};
use paneflow_serve::layout_authority::PLACEHOLDER_FLOOR;
use serde_json::{Value, json};

use crate::common;
use crate::support::{self, Client};

const WAIT: Duration = Duration::from_secs(30);

fn each_pane_id(value: &mut Value, rename: &impl Fn(u64) -> Option<u64>) {
    match value {
        Value::Object(fields) => {
            for (name, field) in fields {
                if matches!(name.as_str(), "pane_id" | "pane") && field.is_u64() {
                    if let Some(renamed) = field.as_u64().and_then(rename) {
                        *field = json!(renamed);
                    }
                } else {
                    each_pane_id(field, rename);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                each_pane_id(item, rename);
            }
        }
        _ => {}
    }
}

fn a_tab_names_its_focused_pane(layouts: &Layouts, _: &str, mut payload: Value) -> Value {
    each_pane_id(&mut payload, &|tab| layouts.tab(tab)?.focused_pane_id);
    payload
}

fn a_pane_goes_by_its_tab(layouts: &Layouts, mut value: Value) -> Value {
    each_pane_id(&mut value, &|pane| Some(layouts.pane(pane)?.tab.tab_id));
    value
}

fn panes_go_by_their_tab() -> History {
    let served = History::shipped();
    History::new(
        served.min(),
        served.newest(),
        vec![Revision {
            up: a_tab_names_its_focused_pane,
            down_result: |layouts, _, result| a_pane_goes_by_its_tab(layouts, result),
            down_event: |layouts, event| {
                Some(EventMessage {
                    payload: a_pane_goes_by_its_tab(layouts, event.payload),
                    ..event
                })
            },
            ..Revision::new(served.newest() + 1)
        }],
    )
    .unwrap()
}

fn closed_pane(client: &mut Client) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        assert!(Instant::now() < deadline, "no pane.closed event arrived");
        let event = client.frame(WAIT).expect("the event stream stays open");
        if event["type"] == "pane.closed" {
            return event["pane_id"].clone();
        }
    }
}

#[test]
fn an_older_client_acts_on_and_hears_of_panes_through_names_only_the_layout_resolves() {
    let home = tempfile::tempdir().unwrap();
    let history = panes_go_by_their_tab();
    let (older, newer) = (history.newest() - 1, history.newest());
    let server = support::open_speaking(home.path(), common::accepting(), history).unwrap();
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let connect =
        |name: &str, revision| Client::connect_revision(&endpoint, name, revision).unwrap();
    let (mut old, mut new) = (connect("old", older), connect("new", newer));
    new.request(
        "workspace.up",
        json!({"name": "pair", "panes": [{}, {"focus": true}]}),
    )
    .unwrap();
    let listed = new.request("workspace.list", json!({})).unwrap();
    let workspace = json!({"workspace_id": listed["workspaces"][0]["workspace_id"]});
    let seen = new.request("workspace.view", workspace.clone()).unwrap();
    let tab = &seen["tabs"][0];
    let (name, focused) = (tab["tab_id"].clone(), tab["focused_pane_id"].clone());
    assert_eq!(tab["panes"].as_array().unwrap().len(), 2, "{seen}");

    let named = old.request("workspace.view", workspace.clone()).unwrap();
    for pane in named["tabs"][0]["panes"].as_array().unwrap() {
        assert_eq!(pane["pane_id"], name, "{named}");
    }

    let since = old.request("events.follow", json!({})).unwrap()["seq"].clone();
    new.request("events.follow", json!({})).unwrap();
    let closed = old
        .request(
            "layout.apply",
            json!({"ops": [{"op": "close_pane", "pane": name, "keep_undo": false}]}),
        )
        .unwrap();
    let answered = closed["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["type"] == "pane.closed")
        .unwrap_or_else(|| panic!("the answer names no closed pane: {closed}"));
    assert_eq!(answered["pane_id"], name, "{closed}");
    assert_eq!(closed_pane(&mut old), name);
    assert_eq!(closed_pane(&mut new), focused);

    for title in ["renamed", "renamed again"] {
        new.request(
            "layout.apply",
            json!({"ops": [{"op": "rename_workspace", "workspace": workspace["workspace_id"], "title": title}]}),
        )
        .unwrap();
    }
    let mut late = connect("late", older);
    late.request("events.follow", json!({"since": since}))
        .unwrap();
    assert_eq!(
        closed_pane(&mut late),
        name,
        "a replayed event is translated with the layout it changed, not the present one"
    );
    drop((old, new, late));
    server.stop();
}

const REVISION_WITHOUT_GROUPS: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Place {
    workspace: u64,
    tab: u64,
    pane: u64,
    surface: u64,
    focused: bool,
}

fn panes_of<'a>(node: &'a Value, found: &mut Vec<&'a Value>) {
    if node["kind"] == "pane" {
        found.push(node);
    }
    for child in node["children"].as_array().into_iter().flatten() {
        panes_of(&child["node"], found);
    }
}

fn places(client: &mut Client) -> Vec<Place> {
    let view = client.request("layout.view", json!({})).unwrap();
    let mut places = Vec::new();
    for workspace in view["view"]["state"]["workspaces"].as_array().unwrap() {
        for tab in workspace["tabs"].as_array().unwrap() {
            let mut panes = Vec::new();
            panes_of(&tab["root"], &mut panes);
            for layer in tab["floating"].as_array().into_iter().flatten() {
                panes_of(&layer["root"], &mut panes);
            }
            for pane in panes {
                for surface in pane["surfaces"].as_array().unwrap() {
                    places.push(Place {
                        workspace: workspace["id"].as_u64().unwrap(),
                        tab: tab["id"].as_u64().unwrap(),
                        pane: pane["id"].as_u64().unwrap(),
                        surface: surface["id"].as_u64().unwrap(),
                        focused: tab["focused"] == pane["id"],
                    });
                }
            }
        }
    }
    places
}

fn tab_bars(client: &mut Client) -> Vec<(u64, Vec<u64>, u64)> {
    let view = client.request("layout.view", json!({})).unwrap();
    let tab = &view["view"]["state"]["workspaces"][0]["tabs"][0];
    let mut panes = Vec::new();
    panes_of(&tab["root"], &mut panes);
    panes
        .into_iter()
        .map(|pane| {
            let surfaces = pane["surfaces"].as_array().unwrap();
            (
                pane["id"].as_u64().unwrap(),
                surfaces
                    .iter()
                    .map(|surface| surface["id"].as_u64().unwrap())
                    .collect(),
                pane["active"].as_u64().unwrap(),
            )
        })
        .collect()
}

fn names_its_object(event: &Value, before: &[Place], after: &[Place]) -> bool {
    let is = |field: &str, id: u64| event.get(field).is_none_or(|named| *named == id);
    let names = |place: &&Place| {
        is("workspace_id", place.workspace)
            && is("tab_id", place.tab)
            && is("pane_id", place.pane)
            && is("surface_id", place.surface)
    };
    let pane_in = |places: &[Place]| places.iter().any(|place| event["pane_id"] == place.pane);
    let surface_in = |places: &[Place]| {
        places
            .iter()
            .any(|place| event["surface_id"] == place.surface)
    };
    match event["type"].as_str().unwrap() {
        "pane.created" => after.iter().any(|place| names(&place)) && !pane_in(before),
        "pane.closed" => before.iter().any(|place| names(&place)) && !pane_in(after),
        "pane.focused" => after.iter().any(|place| names(&place) && place.focused),
        "surface.created" => after.iter().any(|place| names(&place)) && !surface_in(before),
        "surface.closed" => before.iter().any(|place| names(&place)) && !surface_in(after),
        other => panic!("no rule for {other}"),
    }
}

fn assert_events_name_their_objects(events: &Value, before: &[Place], after: &[Place]) {
    for event in events.as_array().unwrap() {
        let kind = event["type"].as_str().unwrap();
        if !kind.starts_with("pane.") && !kind.starts_with("surface.") {
            continue;
        }
        assert!(event["pane_id"].is_u64(), "{event}");
        assert!(
            names_its_object(event, before, after),
            "{event} names no object of {before:?} then {after:?}"
        );
        for field in ["workspace_id", "tab_id", "pane_id", "surface_id"] {
            if let Some(id) = event[field].as_u64() {
                let mut shifted = event.clone();
                shifted[field] = json!(id + 1);
                assert!(
                    !names_its_object(&shifted, before, after),
                    "{field} shifted by one still names an object: {event}"
                );
            }
        }
    }
}

fn kinds(events: &Value) -> Vec<&str> {
    events
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|event| event["type"].as_str())
        .filter(|kind| {
            ["pane.", "slot.", "surface."]
                .iter()
                .any(|family| kind.starts_with(family))
        })
        .collect()
}

struct OldClient {
    client: Client,
    next_placeholder: u64,
}

impl OldClient {
    fn placeholder(&mut self) -> u64 {
        self.next_placeholder += 1;
        self.next_placeholder
    }

    fn apply(&mut self, op: &Value) -> Value {
        let before = places(&mut self.client);
        let applied = self
            .client
            .request("layout.apply", json!({"ops": [op]}))
            .unwrap_or_else(|error| panic!("{op}: {error}"));
        let after = places(&mut self.client);
        assert_events_name_their_objects(&applied["events"], &before, &after);
        applied
    }

    fn new_pane(&mut self) -> (u64, Value) {
        let (pane, surface) = (self.placeholder(), self.placeholder());
        let surfaces = json!([{"id": surface, "definition": {"surface_type": "terminal"}}]);
        (pane, json!({"id": pane, "surfaces": surfaces, "active": 0}))
    }

    fn add_tab(&mut self, pane: u64) -> u64 {
        let surface = self.placeholder();
        let added = self.apply(&json!({"op": "add_surface", "pane": pane,
            "surface": {"id": surface, "definition": {"surface_type": "terminal"}}}));
        assert_eq!(kinds(&added["events"])[0], "surface.created", "{added}");
        added["ids"][surface.to_string()].as_u64().unwrap()
    }
}

#[test]
fn a_revision_2_client_still_adds_moves_closes_and_splits_tabbed_panes() {
    let home = tempfile::tempdir().unwrap();
    let server = common::open_starting_terminals(home.path());
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let client = Client::connect_revision(&endpoint, "old", REVISION_WITHOUT_GROUPS).unwrap();
    let mut old = OldClient {
        client,
        next_placeholder: PLACEHOLDER_FLOOR,
    };
    old.client
        .request("workspace.up", json!({"name": "tabs", "panes": [{}, {}]}))
        .unwrap();
    let [(left, one, 0), (right, two, 0)] = &tab_bars(&mut old.client)[..] else {
        panic!("two panes of one tab each");
    };
    let (left, right, a, x) = (*left, *right, one[0], two[0]);

    let (b, c) = (old.add_tab(left), old.add_tab(left));
    assert_eq!(
        tab_bars(&mut old.client),
        [(left, vec![a, b, c], 2), (right, vec![x], 0)],
        "the pane keeps its id as it takes more tabs"
    );
    let selected = old.apply(&json!({"op": "select_surface", "surface": a}));
    assert!(
        !kinds(&selected["events"]).contains(&"pane.focused"),
        "{selected}"
    );
    let moved = old.apply(&json!({"op": "move_surface", "surface": b, "target": right}));
    assert_eq!(kinds(&moved["events"]), ["pane.focused"], "{moved}");
    assert_eq!(
        tab_bars(&mut old.client),
        [(left, vec![a, c], 0), (right, vec![x, b], 1)]
    );

    let split_out = old.placeholder();
    let split = old.apply(&json!({"op": "move_surface", "surface": c, "target": left,
        "split": ["vertical", "after", split_out]}));
    let middle = split["ids"][split_out.to_string()].as_u64().unwrap();
    assert_eq!(
        kinds(&split["events"]),
        ["pane.created", "pane.focused"],
        "{split}"
    );
    assert_eq!(
        tab_bars(&mut old.client),
        [
            (left, vec![a], 0),
            (middle, vec![c], 0),
            (right, vec![x, b], 1)
        ]
    );

    let (placeholder, pane) = old.new_pane();
    let split = old.apply(
        &json!({"op": "split", "target": right, "direction": "vertical",
        "edge": "after", "focus": true, "pane": pane}),
    );
    let last = split["ids"][placeholder.to_string()].as_u64().unwrap();
    assert_eq!(
        kinds(&split["events"]),
        ["pane.created", "surface.created", "pane.focused"],
        "{split}"
    );
    let bars = tab_bars(&mut old.client);
    assert_eq!(bars[2], (right, vec![x, b], 1));
    assert_eq!(bars[3].0, last);

    let closed = old.apply(&json!({"op": "close_surface", "surface": x}));
    assert_eq!(kinds(&closed["events"]), ["surface.closed"], "{closed}");
    assert_eq!(tab_bars(&mut old.client)[2], (right, vec![b], 0));
    old.add_tab(right);
    let closed = old.apply(&json!({"op": "close_pane", "pane": right, "keep_undo": true}));
    assert_eq!(
        kinds(&closed["events"]),
        [
            "surface.closed",
            "surface.closed",
            "pane.closed",
            "pane.focused"
        ],
        "{closed}"
    );
    assert_eq!(
        tab_bars(&mut old.client)
            .iter()
            .map(|(pane, ..)| *pane)
            .collect::<Vec<_>>(),
        [left, middle, last]
    );
    drop(old);
    server.stop();
}

fn every_id(value: &Value, found: &mut Vec<u64>) {
    match value {
        Value::Object(fields) => {
            for (name, field) in fields {
                match field.as_u64() {
                    Some(id) if name != "seq" && name != "revision" => found.push(id),
                    _ => every_id(field, found),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| every_id(item, found)),
        _ => {}
    }
}

#[test]
fn a_pane_opened_and_closed_during_a_call_reaches_a_revision_2_client_by_its_place_only() {
    let home = tempfile::tempdir().unwrap();
    let server = common::open_starting_terminals(home.path());
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let mut old = Client::connect_revision(&endpoint, "old", REVISION_WITHOUT_GROUPS).unwrap();
    let mut new = Client::connect(&endpoint, "new").unwrap();
    old.request("workspace.up", json!({"name": "short", "panes": [{}]}))
        .unwrap();
    let left = tab_bars(&mut old)[0].0;
    old.request("events.follow", json!({})).unwrap();
    new.request("events.follow", json!({})).unwrap();

    let (pane, surface) = (PLACEHOLDER_FLOOR, PLACEHOLDER_FLOOR + 1);
    let ops = json!({"ops": [
        {"op": "split", "target": left, "direction": "vertical", "edge": "after",
            "focus": true, "pane": {"id": pane, "active": 0, "surfaces":
                [{"id": surface, "definition": {"surface_type": "markdown", "path": "a.md"}}]}},
        {"op": "close_pane", "pane": pane, "keep_undo": false},
    ]});
    let applied = old.request("layout.apply", ops.clone()).unwrap();
    assert_known_by_its_place_only(&mut old, &mut new, &applied, &applied);

    let by_another = new.request("layout.apply", ops).unwrap();
    assert_known_by_its_place_only(&mut old, &mut new, &by_another, &json!({"events": []}));
    drop((old, new));
    server.stop();
}

fn assert_known_by_its_place_only(
    old: &mut Client,
    new: &mut Client,
    applied: &Value,
    answered: &Value,
) {
    let pane = PLACEHOLDER_FLOOR;
    let place = applied["ids"][pane.to_string()].as_u64().unwrap();
    assert!(
        tab_bars(old).iter().all(|(pane, ..)| *pane != place),
        "neither the layout before the call nor the one after holds the pane"
    );

    let mut raw = Vec::new();
    let mut heard = Vec::new();
    let deadline = Instant::now() + WAIT;
    let is_end =
        |event: &Value, kind: &str, field: &str| event["type"] == kind && event[field] == place;
    loop {
        assert!(Instant::now() < deadline, "the newer client hears it all");
        let event = new.frame(WAIT).expect("the event stream stays open");
        raw.push(event.clone());
        if is_end(&event, "slot.closed", "slot_id") {
            break;
        }
    }
    loop {
        assert!(Instant::now() < deadline, "the older client hears it all");
        let event = old.frame(WAIT).expect("the event stream stays open");
        heard.push(event.clone());
        if is_end(&event, "pane.closed", "pane_id") {
            break;
        }
    }
    let real = raw
        .iter()
        .find(|event| event["type"] == "pane.created")
        .and_then(|event| event["pane_id"].as_u64())
        .unwrap();
    assert_ne!(real, place);
    let mut ids = Vec::new();
    every_id(answered, &mut ids);
    every_id(&json!(heard), &mut ids);
    assert!(ids.contains(&place), "{heard:?}");
    assert!(
        !ids.contains(&real),
        "the raw id {real} reached the older client: {answered} {heard:?}"
    );
    assert!(
        answered["events"]
            .as_array()
            .unwrap()
            .iter()
            .chain(&heard)
            .filter(|event| event["type"] == "pane.created" || event["type"] == "pane.closed")
            .all(|event| event["pane_id"] == place)
    );
}

#[test]
fn a_revision_2_client_follows_what_a_newer_client_does_to_groups_and_layers() {
    let home = tempfile::tempdir().unwrap();
    let server = common::open_starting_terminals(home.path());
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let connect =
        |name: &str, revision| Client::connect_revision(&endpoint, name, revision).unwrap();
    let newest = paneflow_api::history::API_REVISION;
    let mut new = connect("new", newest);
    let mut old = OldClient {
        client: connect("old", REVISION_WITHOUT_GROUPS),
        next_placeholder: PLACEHOLDER_FLOOR,
    };
    old.client
        .request("workspace.up", json!({"name": "tabs", "panes": [{}, {}]}))
        .unwrap();
    let [(left, one, _), (right, ..)] = &tab_bars(&mut old.client)[..] else {
        panic!("two panes of one tab each");
    };
    let (left, right, a) = (*left, *right, one[0]);
    let (b, c) = (old.add_tab(left), old.add_tab(left));

    let seen = new.request("workspace.list", json!({})).unwrap();
    let workspace = json!({"workspace_id": seen["workspaces"][0]["workspace_id"]});
    let view = new.request("workspace.view", workspace.clone()).unwrap();
    let pane_of = |surface: u64| {
        let panes = view["tabs"][0]["panes"].as_array().unwrap();
        let held = panes
            .iter()
            .find(|pane| pane["surface"]["surface_id"] == surface);
        held.unwrap()["pane_id"].as_u64().unwrap()
    };
    let mut act = |op: Value| {
        new.request("layout.apply", json!({"ops": [op]}))
            .unwrap_or_else(|error| panic!("{error}"))
    };
    act(json!({"op": "reorder_pane", "pane": pane_of(c), "to": 0}));
    assert_eq!(tab_bars(&mut old.client)[0], (left, vec![c, a, b], 0));

    act(json!({"op": "close_pane", "pane": pane_of(a), "keep_undo": true}));
    assert_eq!(tab_bars(&mut old.client)[0], (left, vec![c, b], 0));
    let known = old.client.request("layout.view", json!({})).unwrap();
    let record = &known["view"]["undo"]["records"][0];
    assert_eq!(record["pane"]["surfaces"][0]["id"], a, "{record}");
    for added in ["place", "grouped"] {
        assert!(record.get(added).is_none(), "{record}");
    }

    let floated = act(json!({"op": "float_pane", "pane": pane_of(b),
        "bounds": {"x": 0.1, "y": 0.1, "width": 0.5, "height": 0.5}}));
    let layer = floated["results"][0]["created_layer_ids"][0].clone();
    assert!(layer.is_u64(), "{floated}");
    let shown = old.client.request("workspace.view", workspace).unwrap();
    let floating = &shown["tabs"][0]["floating"][0];
    assert_eq!(floating["layer_id"], layer);
    assert!(floating["root"]["pane_id"].is_u64(), "{shown}");
    assert!(!shown.to_string().contains("\"rect\""), "{shown}");

    let (tab, (placeholder, pane)) = (old.placeholder(), old.new_pane());
    let mut root = pane;
    root["kind"] = json!("pane");
    let opened = old.apply(&json!({"op": "open_tab", "workspace": shown["workspace_id"],
        "tab": {"id": tab, "name": null, "worktree": null, "root": root}, "fill_empty_active": false}));
    assert!(opened.get("results").is_none(), "{opened}");
    let far = opened["ids"][placeholder.to_string()].as_u64().unwrap();
    old.apply(&json!({"op": "move_pane", "pane": left, "target": far,
        "direction": "vertical", "edge": "after"}));
    old.apply(&json!({"op": "swap_panes", "a": right, "b": left}));

    for op in [
        json!({"op": "lower_layer", "layer": layer}),
        json!({"op": "raise_layer", "layer": layer, "above": layer}),
    ] {
        let refused = old
            .client
            .request("layout.apply", json!({"ops": [op]}))
            .unwrap_err();
        assert!(refused.to_string().contains("revision"), "{refused}");
    }
    drop((old, new));
    server.stop();
}
