use std::collections::BTreeMap;

use super::*;

struct Bench {
    link: Link,
    workspace: u64,
    placeholder: u64,
    programs: BTreeMap<u64, (String, Value)>,
}

impl Bench {
    fn apply(&self, op: Value) -> Value {
        let applied = call(&self.link, "layout.apply", json!({"ops": [op.clone()]}));
        for (surface, (session, pid)) in &self.programs {
            let row = session_row(&self.link, session)
                .unwrap_or_else(|| panic!("{op} lost the program of surface {surface}"));
            assert_eq!(row["live"], true, "{op}: {row}");
            assert_eq!(&row["pid"], pid, "{op}: {row}");
        }
        applied
    }

    fn refused(&self, op: Value) -> String {
        let error = refusal(&self.link, "layout.apply", json!({"ops": [op]}));
        error.reason().unwrap_or(&error.code).to_string()
    }

    fn know(&mut self, surface: u64) {
        let session = surface_session(&self.link, self.workspace, surface);
        let row = session_row(&self.link, &session).unwrap();
        assert!(row["pid"].is_u64(), "{row}");
        self.programs.insert(surface, (session, row["pid"].clone()));
    }

    fn add(&mut self, slot: u64) -> u64 {
        self.placeholder += 1;
        let id = self.placeholder;
        let applied = self.apply(json!({"op": "add_surface", "pane": slot,
            "surface": {"id": id, "definition": {"surface_type": "terminal"}}}));
        let surface = applied["ids"][id.to_string()].as_u64().unwrap();
        self.know(surface);
        pane_showing(&self.view(), surface)["pane_id"]
            .as_u64()
            .unwrap()
    }

    fn view(&self) -> Value {
        view(&self.link, self.workspace)
    }

    fn undo(&self) {
        self.apply(json!({"op": "undo_close"}));
    }
}

fn pane_showing(view: &Value, surface: u64) -> Value {
    let tabs = view["tabs"].as_array().unwrap().iter();
    tabs.flat_map(|tab| tab["panes"].as_array().unwrap())
        .find(|pane| pane["surface"]["surface_id"] == surface)
        .unwrap_or_else(|| panic!("surface {surface} is not shown: {view}"))
        .clone()
}

fn group(node: &Value) -> Value {
    json!([node["slot_id"], node["pane_ids"], node["active_pane_id"]])
}

fn bench() -> (tempfile::TempDir, Server, Bench, u64) {
    let home = configured_home();
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "groups", None);
    bound_session(&link, workspace);
    let mut bench = Bench {
        link,
        workspace,
        placeholder: PLACEHOLDER,
        programs: BTreeMap::new(),
    };
    let first = first_surface(&bench.view());
    bench.know(first);
    let slot = focused_slot(&bench.view());
    (home, server, bench, slot)
}

#[test]
fn a_group_and_its_panes_change_through_the_api_while_every_program_keeps_its_pid() {
    let (_home, _server, mut bench, slot) = bench();
    let a = first_pane(&bench.view());
    let (b, c) = (bench.add(slot), bench.add(slot));
    let root = |bench: &Bench| bench.view()["tabs"][0]["root"].clone();
    assert_eq!(group(&root(&bench)), json!([slot, [a, b, c], c]));

    bench.apply(json!({"op": "reorder_pane", "pane": c, "to": 0}));
    assert_eq!(group(&root(&bench)), json!([slot, [c, a, b], c]));

    bench.apply(json!({"op": "close_pane", "pane": a, "undoable_for_secs": 60}));
    assert_eq!(group(&root(&bench)), json!([slot, [c, b], c]));
    bench.undo();
    assert_eq!(group(&root(&bench)), json!([slot, [c, a, b], c]));

    let out = bench.apply(
        json!({"op": "move_pane", "pane": a, "target": slot, "direction": "vertical",
        "edge": "after", "ratio": 0.75}),
    );
    let result = &out["results"][0];
    let alone = result["created_slot_ids"][0].clone();
    let shown = root(&bench);
    assert_eq!(result["created_split_ids"], json!([shown["split_id"]]));
    assert_eq!(
        group(&shown["children"][0]["node"]),
        json!([slot, [c, b], c])
    );
    let node = &shown["children"][1]["node"];
    assert_eq!((&node["slot_id"], &node["pane_id"]), (&alone, &json!(a)));
    assert_eq!(
        node["rect"],
        json!({"x": 0.75, "y": 0.0, "width": 0.25, "height": 1.0})
    );

    let split = shown["split_id"].clone();
    bench.apply(
        json!({"op": "resize_pane", "before": slot, "after": a, "direction": "vertical", "ratio": 0.5}),
    );
    assert_eq!(root(&bench)["children"][0]["ratio"], 0.5);

    let zoomed = bench.apply(json!({"op": "zoom_pane", "pane": b}));
    assert_eq!(
        zoomed["results"][0]["zoom"],
        json!({"pane_id": b, "zoomed": true})
    );
    assert_eq!(bench.view()["tabs"][0]["zoomed_pane_id"], b);
    let restored = bench.apply(json!({"op": "zoom_pane"}));
    assert_eq!(
        restored["results"][0]["zoom"],
        json!({"pane_id": b, "zoomed": false})
    );

    let floated = bench.apply(json!({"op": "float_pane", "pane": slot,
        "bounds": {"x": 0.1, "y": 0.1, "width": 0.5, "height": 0.5}}));
    let result = &floated["results"][0];
    assert_eq!(result["removed_split_ids"], json!([split]));
    let layer = &bench.view()["tabs"][0]["floating"][0];
    assert_eq!(result["created_layer_ids"], json!([layer["layer_id"]]));
    assert_eq!(group(&layer["root"]), json!([slot, [c, b], b]));
    assert_eq!(layer["root"]["rect"], layer["bounds"]);

    bench.apply(json!({"op": "close_pane", "pane": slot, "undoable_for_secs": 60}));
    assert_eq!(bench.view()["tabs"][0]["floating"], json!([]));
    bench.undo();
    let layer = &bench.view()["tabs"][0]["floating"][0];
    assert_eq!(group(&layer["root"]), json!([slot, [c, b], b]));

    bench.apply(
        json!({"op": "move_pane", "pane": c, "target": a, "direction": "horizontal", "edge": "before"}),
    );
    let layer = &bench.view()["tabs"][0]["floating"][0];
    assert_eq!(layer["root"]["kind"], "pane", "a group of one is a pane");
    assert_eq!(layer["root"]["slot_id"], slot);

    bench.apply(json!({"op": "swap_panes", "a": c, "b": b}));
    let layer = &bench.view()["tabs"][0]["floating"][0];
    assert_eq!(layer["root"]["pane_id"], c);
    bench.link.close();
}

#[test]
fn a_pane_crosses_tabs_and_workspaces_with_its_program_and_a_full_group_refuses_it() {
    let (_home, _server, mut bench, slot) = bench();
    let b = bench.add(slot);
    for _ in 0..6 {
        bench.add(slot);
    }
    assert_eq!(
        bench.refused(json!({"op": "add_surface", "pane": slot,
            "surface": {"id": PLACEHOLDER + 90, "definition": {"surface_type": "terminal"}}})),
        "surface_limit"
    );
    let tab = PLACEHOLDER + 100;
    let moved = bench.apply(json!({"op": "move_pane_to_new_tab", "pane": b,
        "workspace": bench.workspace, "tab": tab, "index": null}));
    let tab = moved["ids"][tab.to_string()].clone();
    bench.add(slot);
    let shown = bench.view();
    assert_eq!(shown["tabs"].as_array().unwrap().len(), 2);
    let surface = shown["tabs"][1]["panes"][0]["surface"]["surface_id"].clone();
    assert_eq!(
        bench.refused(
            json!({"op": "move_surface", "surface": surface, "target": slot, "split": null})
        ),
        "surface_limit"
    );

    bench.apply(json!({"op": "select_tab", "tab": tab}));
    bench.apply(
        json!({"op": "move_pane", "pane": b, "target": slot, "direction": "vertical", "edge": "before"}),
    );
    let shown = bench.view();
    assert_eq!(shown["tabs"].as_array().unwrap().len(), 1);
    assert_eq!(shown["tabs"][0]["focused_pane_id"], b);

    let elsewhere = create_workspace(&bench.link, "elsewhere", None);
    let there = view(&bench.link, elsewhere);
    bench.apply(json!({"op": "swap_panes", "a": b, "b": focused_slot(&there)}));
    let there = view(&bench.link, elsewhere);
    assert_eq!(there["tabs"][0]["root"]["pane_id"], b);
    bench.link.close();
}

#[test]
fn floating_windows_are_ordered_only_inside_their_tab() {
    let (_home, _server, mut bench, slot) = bench();
    let float = |bench: &mut Bench| {
        let pane = bench.add(slot);
        let floated = bench.apply(json!({"op": "float_pane", "pane": pane,
            "bounds": {"x": 0.1, "y": 0.1, "width": 0.5, "height": 0.5}}));
        floated["results"][0]["created_layer_ids"][0]
            .as_u64()
            .unwrap()
    };
    let (x, y, z) = (float(&mut bench), float(&mut bench), float(&mut bench));
    for (op, order) in [
        (json!({"op": "lower_layer", "layer": z}), [z, x, y]),
        (json!({"op": "raise_layer", "layer": z}), [x, y, z]),
        (
            json!({"op": "lower_layer", "layer": z, "below": y}),
            [x, z, y],
        ),
        (
            json!({"op": "raise_layer", "layer": x, "above": z}),
            [z, x, y],
        ),
    ] {
        bench.apply(op.clone());
        let shown = bench.view();
        let layers = shown["tabs"][0]["floating"].as_array().unwrap();
        let layers: Vec<_> = layers.iter().map(|layer| &layer["layer_id"]).collect();
        assert_eq!(layers, order, "{op}");
    }
    let (tab, pane) = (PLACEHOLDER + 200, PLACEHOLDER + 201);
    let definition = json!({"surface_type": "terminal"});
    let opened = bench.apply(json!({"op": "open_tab", "workspace": bench.workspace,
        "fill_empty_active": false, "focus": false,
        "tab": {"id": tab, "name": null, "worktree": null, "root": {"kind": "pane", "id": pane,
            "active": 0, "surfaces": [{"id": pane + 1, "definition": definition}]}}}));
    let far = bench.apply(json!({"op": "open_floating", "tab": opened["ids"][tab.to_string()],
        "bounds": {"x": 0.1, "y": 0.1, "width": 0.5, "height": 0.5}, "focus": false,
        "pane": {"id": pane + 2, "active": 0, "surfaces": [{"id": pane + 3, "definition": definition}]}}));
    let far = &far["results"][0]["created_layer_ids"][0];
    let revision = bench.view()["revision"].clone();
    for op in [
        json!({"op": "lower_layer", "layer": x, "below": far}),
        json!({"op": "raise_layer", "layer": x, "above": far}),
    ] {
        assert_eq!(bench.refused(op), "invalid");
    }
    assert_eq!(bench.view()["revision"], revision);
    bench.link.close();
}

#[test]
fn bad_shares_never_reach_the_saved_layout() {
    let (home, mut server, bench, slot) = bench();
    let definition = json!({"surface_type": "terminal"});
    let leaf = |id: u64| {
        json!({"kind": "pane", "id": PLACEHOLDER + id, "active": 0,
            "surfaces": [{"id": PLACEHOLDER + id + 1, "definition": definition}]})
    };
    let split = |ratios: &str| {
        let ratios: Value = serde_json::from_str(ratios).unwrap();
        json!({"op": "split", "target": slot, "direction": "vertical", "edge": "after", "focus": true,
            "pane": {"kind": "split", "direction": "vertical", "ratios": ratios,
                "children": [leaf(300), leaf(310)]}})
    };
    for ratios in ["[1e39, 1.0]", "[-3.0, 1.0]"] {
        assert_eq!(bench.refused(split(ratios)), "invalid", "{ratios}");
    }
    bench.apply(split("[5.0, 5.0]"));
    let edges = |view: &Value| -> Vec<f64> {
        let mut edges = Vec::new();
        let mut waiting = vec![view["tabs"][0]["root"].clone()];
        while let Some(node) = waiting.pop() {
            let rect = &node["rect"];
            let (x, width) = (rect["x"].as_f64().unwrap(), rect["width"].as_f64().unwrap());
            assert!(width > 0.0, "{node}");
            edges.push(x + width);
            let children = node["children"].as_array().into_iter().flatten();
            waiting.extend(children.map(|child| child["node"].clone()));
        }
        edges
    };
    let shown = edges(&bench.view());
    assert!(shown.iter().all(|edge| *edge <= 1.001), "{shown:?}");
    bench.link.close();
    server.stop();
    let server = restart_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let listed = call(&link, "workspace.list", json!({}));
    let rows = listed["workspaces"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{listed}");
    let again = view(&link, rows[0]["workspace_id"].as_u64().unwrap());
    assert_eq!(edges(&again).len(), shown.len(), "{again}");
    link.close();
}
