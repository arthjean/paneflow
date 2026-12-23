#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use paneflow_api::history::{EventMessage, History, Layouts, Revision};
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
