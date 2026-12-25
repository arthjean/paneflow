use paneflow_api::history::API_REVISION;

use super::undo::{Bench, asked, close, live_pid, undo};
use super::*;

const CORNER: [f64; 4] = [0.6, 0.6, 0.3, 0.3];

fn active_tab(view: &Value) -> &Value {
    view["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tab| tab["tab_id"] == view["active_tab_id"])
        .unwrap_or_else(|| panic!("no tab is shown: {view}"))
}

fn pane_of(view: &Value, surface: u64) -> Value {
    view["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|tab| tab["panes"].as_array().unwrap())
        .find(|pane| pane["surface"]["surface_id"] == surface)
        .unwrap_or_else(|| panic!("surface {surface} is not shown: {view}"))["pane_id"]
        .clone()
}

fn focused(link: &Link, workspace: u64) -> u64 {
    let view = view(link, workspace);
    let tab = active_tab(&view);
    tab["panes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pane| pane["pane_id"] == tab["focused_pane_id"])
        .and_then(|pane| pane["surface"]["surface_id"].as_u64())
        .unwrap_or_else(|| panic!("nothing has the focus: {view}"))
}

fn split(link: &Link, beside: u64, direction: &str) -> u64 {
    let done = call(
        link,
        "surface.split",
        json!({"surface_id": beside, "direction": direction}),
    );
    assert_eq!(done["anchor_id"], beside, "{done}");
    done["surface_id"].as_u64().unwrap()
}

fn focus(link: &Link, surface: u64) {
    call(link, "surface.focus", json!({"surface_id": surface}));
}

fn float(link: &Link, workspace: u64, surface: u64, [x, y, width, height]: [f64; 4]) {
    let pane = pane_of(&view(link, workspace), surface);
    call(
        link,
        "layout.apply",
        json!({"ops": [{"op": "float_pane", "pane": pane,
            "bounds": {"x": x, "y": y, "width": width, "height": height}}]}),
    );
}

fn back(link: &Link, params: Value) -> Value {
    call(link, "focus_history.reverse", params)
}

fn toward(link: &Link, direction: &str, wrap: bool) -> Value {
    call(
        link,
        "workspace.focus_direction",
        json!({"direction": direction, "wrap": wrap}),
    )
}

#[test]
fn going_back_visits_the_panes_in_reverse_and_passes_over_a_closed_one() {
    let bench = Bench::start();
    let link = &bench.link;
    let a = focused(link, bench.workspace);
    let b = split(link, a, "vertical");
    let c = split(link, b, "vertical");
    let elsewhere = create_workspace(link, "elsewhere", Some(super::undo::idle()));
    let d = focused(link, elsewhere);
    for surface in [b, c, a, d] {
        focus(link, surface);
    }

    let first = back(link, json!({}));
    assert_eq!(first["surface_id"], a, "{first}");
    assert_eq!(first["workspace_id"], bench.workspace, "{first}");
    assert_eq!(focused(link, bench.workspace), a);
    let toggled = back(link, json!({}));
    assert_eq!(toggled["surface_id"], d, "without a cursor: {toggled}");

    let mut cursor = json!({});
    close(link, bench.workspace, c, None);
    for surface in [a, b] {
        let step = back(link, cursor);
        assert_eq!(step["reversed"], true, "{step}");
        assert_eq!(step["surface_id"], surface, "{step}");
        assert_eq!(focused(link, bench.workspace), surface);
        cursor = json!({"cursor": step["cursor"]});
    }
    assert_eq!(back(link, cursor), json!({"reversed": false}));

    let only = back(link, json!({"workspace_id": elsewhere}));
    assert_eq!(only["surface_id"], d, "{only}");
    let away = back(link, json!({"not_workspace_id": elsewhere}));
    assert_eq!(away["surface_id"], b, "{away}");
    let tab = away["tab_id"].clone();
    assert_eq!(
        back(link, json!({"tab_id": tab}))["surface_id"],
        a,
        "only this tab"
    );
    assert_eq!(back(link, json!({"not_tab_id": tab}))["surface_id"], d);
}

#[test]
fn a_client_that_closes_goes_back_to_its_last_pane_and_to_its_last_tab() {
    let bench = Bench::start();
    let link = &bench.link;
    let workspace = bench.workspace;
    let a = focused(link, workspace);
    let b = split(link, a, "vertical");
    let c = split(link, b, "vertical");
    let first = view(link, workspace)["active_tab_id"].clone();
    float(link, workspace, a, CORNER);
    let apply = |ops: Value| call(link, "layout.apply", json!({"ops": ops}));
    for surface in [a, c] {
        focus(link, surface);
    }
    let shown = view(link, workspace);
    apply(json!([{"op": "close_pane", "pane": pane_of(&shown, c), "undoable_for_secs": 60}]));
    assert_eq!(focused(link, workspace), a, "the floating pane, not {b}");

    let between = open_tab(link, workspace, PLACEHOLDER);
    let last = open_tab(link, workspace, PLACEHOLDER + 10);
    for tab in [&first, &last] {
        call(link, "workspace.focus_tab", json!({"tab_id": tab}));
    }
    apply(json!([{"op": "close_tab", "tab": last, "undoable_for_secs": 60}]));
    let shown = view(link, workspace);
    assert_eq!(shown["active_tab_id"], first, "not {between}");
    assert_eq!(focused(link, workspace), a);
}

#[test]
fn going_back_brings_a_covered_floating_pane_to_the_front() {
    let bench = Bench::start();
    let link = &bench.link;
    let workspace = bench.workspace;
    let a = focused(link, workspace);
    let b = split(link, a, "vertical");
    split(link, b, "vertical");
    for surface in [a, b] {
        float(link, workspace, surface, CORNER);
        focus(link, surface);
    }
    let in_front = |surface: u64| {
        let view = view(link, workspace);
        let front = active_tab(&view)["floating"].as_array().unwrap().last();
        front.unwrap()["root"]["pane_id"] == pane_of(&view, surface)
    };
    assert!(in_front(b));
    assert_eq!(back(link, json!({}))["surface_id"], a);
    assert!(in_front(a), "going back brings it forward");
}

#[test]
fn every_client_of_one_user_goes_back_through_the_same_visits() {
    let bench = Bench::start();
    let (one, two) = (bench.client(), bench.client());
    let a = focused(&one, bench.workspace);
    let b = split(&one, a, "vertical");
    focus(&one, b);
    assert_eq!(back(&two, json!({}))["surface_id"], a);
    assert_eq!(focused(&one, bench.workspace), a);
}

#[test]
fn the_keys_go_back_further_at_each_press_and_move_between_panes() {
    let home = configured_home();
    set_shortcuts(
        home.path(),
        json!({"b": "focus_back", "f": "focus_forward", "n": "focus_next_pane", "p": "focus_previous_pane",
            "l": "focus_left", "r": "focus_right", "u": "focus_up", "d": "focus_down"}),
    );
    let server = start_server(home.path());
    let (link, _events) = open_link(&server, "app");
    let workspace = create_workspace(&link, "keys", Some(super::undo::idle()));
    let a = focused(&link, workspace);
    let b = split(&link, a, "vertical");
    let c = split(&link, b, "horizontal");
    let press = |letter: &str| {
        let from = focused(&link, workspace);
        call(&link, "client.key", builtin_key(workspace, from, letter));
        focused(&link, workspace)
    };
    for surface in [a, b, c] {
        focus(&link, surface);
    }
    assert_eq!([press("b"), press("b"), press("b")], [b, a, a]);
    assert_eq!([press("f"), press("b")], [b, a]);
    assert_eq!([press("f"), press("f"), press("f")], [b, c, c]);
    assert_eq!([press("b"), press("b")], [b, a]);
    assert_eq!([press("n"), press("n"), press("n")], [b, c, c]);
    assert_eq!([press("p"), press("p"), press("p")], [b, a, a]);
    assert_eq!([press("r"), press("d"), press("u")], [b, c, b]);
    assert_eq!(press("l"), a);
    let action = json!({"workspace_id": workspace, "action": "focus_right"});
    call(&link, "client.action", action);
    assert_eq!(focused(&link, workspace), b, "last visited on that side");
    for surface in [a, b, c] {
        focus(&link, surface);
    }
    close(&link, workspace, b, None);
    assert_eq!(press("b"), a, "the closed pane is passed over");
    assert_eq!(press("f"), c, "and again on the way forward");
    assert_eq!([press("b"), press("n"), press("f")], [a, c, c]);
    link.close();
}

#[test]
fn the_focus_follows_the_displayed_geometry_and_the_layout_order() {
    let bench = Bench::start();
    let link = &bench.link;
    let left = focused(link, bench.workspace);
    let top = split(link, left, "vertical");
    let bottom = split(link, top, "horizontal");
    let floating = split(link, bottom, "vertical");
    float(link, bench.workspace, floating, CORNER);
    let slot = active_tab(&view(link, bench.workspace))["panes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pane| pane["surface"]["surface_id"] == left)
        .unwrap()["slot_id"]
        .clone();
    let added = call(
        link,
        "layout.apply",
        json!({"ops": [{"op": "add_surface", "pane": slot,
            "surface": {"id": PLACEHOLDER, "definition": {"surface_type": "terminal"}}}]}),
    );
    let member = added["ids"][PLACEHOLDER.to_string()].as_u64().unwrap();

    focus(link, member);
    let steps = |method: &str, params: Value| call(link, method, params)["surface_id"].clone();
    for surface in [top, bottom, floating] {
        assert_eq!(steps("workspace.focus_next_pane", json!({})), surface);
    }
    let end = call(link, "workspace.focus_next_pane", json!({}));
    assert_eq!(end["changed"], false, "{end}");
    assert_eq!(end["revision"], revision(link, bench.workspace), "{end}");
    let wraps = json!({"wrap": true});
    assert_eq!(steps("workspace.focus_next_pane", wraps.clone()), member);
    assert_eq!(steps("workspace.focus_previous_pane", wraps), floating);
    assert_eq!(steps("workspace.focus_previous_pane", json!({})), bottom);

    focus(link, member);
    for (direction, wrap, reached) in [
        ("right", false, bottom),
        ("up", false, top),
        ("down", false, bottom),
        ("left", false, member),
        ("left", true, bottom),
    ] {
        let moved = toward(link, direction, wrap);
        assert_eq!(moved["surface_id"], reached, "{direction} {moved}");
        assert_eq!(moved["changed"], true, "{direction} {moved}");
        assert_eq!(focused(link, bench.workspace), reached);
    }
    focus(link, member);
    let still = toward(link, "left", false);
    assert_eq!(still["changed"], false, "{still}");
    focus(link, floating);
    assert_eq!(toward(link, "left", false)["surface_id"], member);
}

#[test]
fn moving_the_focus_ends_the_zoom_that_would_hide_it() {
    let bench = Bench::start();
    let link = &bench.link;
    let left = focused(link, bench.workspace);
    let right = split(link, left, "vertical");
    let pane = pane_of(&view(link, bench.workspace), left);
    call(
        link,
        "layout.apply",
        json!({"ops": [{"op": "zoom_pane", "pane": pane}]}),
    );
    let zoomed = view(link, bench.workspace);
    assert_eq!(active_tab(&zoomed)["zoomed_pane_id"], pane);
    assert_eq!(toward(link, "right", false)["surface_id"], right);
    let shown = view(link, bench.workspace);
    assert!(active_tab(&shown)["zoomed_pane_id"].is_null(), "{shown}");

    let floating = split(link, right, "vertical");
    float(link, bench.workspace, floating, CORNER);
    focus(link, left);
    call(
        link,
        "layout.apply",
        json!({"ops": [{"op": "zoom_pane", "pane": pane}]}),
    );
    focus(link, floating);
    let behind = view(link, bench.workspace);
    let tab = active_tab(&behind);
    assert_eq!(tab["zoomed_pane_id"], pane, "behind the layer: {behind}");
    assert!(tab["zoomed_floating_pane_id"].is_null(), "{behind}");
}

#[test]
fn tabs_are_shown_in_order_with_the_pane_that_had_their_focus() {
    let bench = Bench::start();
    let link = &bench.link;
    let a = focused(link, bench.workspace);
    let b = split(link, a, "vertical");
    focus(link, b);
    let first = view(link, bench.workspace)["active_tab_id"].clone();
    let opened = open_tab(link, bench.workspace, PLACEHOLDER);
    let step = |method: &str, wrap: bool| call(link, method, json!({"wrap": wrap}));
    assert_eq!(step("workspace.focus_next_tab", false)["changed"], false);
    let wrapped = step("workspace.focus_next_tab", true);
    assert_eq!(wrapped["tab_id"], first, "{wrapped}");
    assert_eq!(wrapped["surface_id"], b, "{wrapped}");
    assert_eq!(
        step("workspace.focus_previous_tab", false)["changed"],
        false
    );
    assert_eq!(step("workspace.focus_next_tab", false)["tab_id"], opened);
    let named = json!({"workspace_id": bench.workspace, "tab_id": first});
    assert_eq!(call(link, "workspace.focus_tab", named)["surface_id"], b);
    let other = create_workspace(link, "other", Some(super::undo::idle()));
    for (method, params) in [
        (
            "workspace.focus_tab",
            json!({"workspace_id": other, "tab_id": first}),
        ),
        (
            "surface.focus",
            json!({"workspace_id": other, "surface_id": a}),
        ),
        (
            "workspace.focus_next_pane",
            json!({"workspace_id": 999_999}),
        ),
    ] {
        assert_eq!(refusal(link, method, params).code, "not_found", "{method}");
    }
}

fn open_tab(link: &Link, workspace: u64, placeholder: u64) -> Value {
    let opened = call(
        link,
        "layout.apply",
        json!({"ops": [{"op": "open_tab", "workspace": workspace, "focus": true,
            "fill_empty_active": false,
            "tab": {"id": placeholder, "name": null, "worktree": null, "root":
                {"kind": "pane", "id": placeholder + 1, "active": 0, "surfaces":
                    [{"id": placeholder + 2, "definition": {"surface_type": "terminal"}}]}}}]}),
    );
    opened["ids"][placeholder.to_string()].clone()
}

#[test]
fn a_whole_split_or_the_focused_pane_of_a_tab_can_be_divided() {
    let bench = Bench::start();
    let link = &bench.link;
    let left = focused(link, bench.workspace);
    let right = split(link, left, "vertical");
    let before = view(link, bench.workspace);
    let root = active_tab(&before)["root"]["split_id"].clone();
    let done = call(
        link,
        "surface.split",
        json!({"split_id": root, "direction": "horizontal"}),
    );
    assert_eq!(done["anchor_id"], root, "{done}");
    let after = view(link, bench.workspace);
    let whole = &active_tab(&after)["root"];
    assert_eq!(whole["direction"], "horizontal", "{whole}");
    assert_eq!(whole["children"][0]["node"]["split_id"], root, "{whole}");
    assert_eq!(whole["children"].as_array().unwrap().len(), 2, "{whole}");

    focus(link, right);
    let tab = after["active_tab_id"].clone();
    open_tab(link, bench.workspace, PLACEHOLDER);
    let done = call(
        link,
        "surface.split",
        json!({"tab_id": tab, "direction": "vertical"}),
    );
    assert_eq!(done["anchor_id"], right, "{done}");
    assert_eq!(done["tab_id"], tab, "{done}");
    let both = json!({"tab_id": tab, "split_id": root, "direction": "vertical"});
    assert_eq!(refusal(link, "surface.split", both).code, "bad_request");
    let gone = json!({"split_id": 999_999, "direction": "vertical"});
    assert_eq!(refusal(link, "surface.split", gone).code, "not_found");
}

fn owner_of(link: &Link, workspace: u64, surface: u64) -> Value {
    view(link, workspace)["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|tab| tab["panes"].as_array().unwrap().clone())
        .find(|pane| pane["surface"]["surface_id"] == surface)
        .unwrap()["surface"]["owner"]
        .clone()
}

fn move_tab(link: &Link, tab: &Value, workspace: u64, more: Value) -> Value {
    let mut op = json!({"op": "move_tab", "tab": tab, "workspace": workspace});
    op.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    call(link, "layout.apply", json!({"ops": [op]}))
}

#[test]
fn a_moved_tab_keeps_its_programs_and_floating_panes_and_is_shown_only_on_request() {
    let mut bench = Bench::start();
    let (tiled, floating) = (bench.program(), bench.program());
    let mover = bench.client();
    let link = &bench.link;
    float(link, bench.workspace, floating.surface, CORNER);
    let source = view(link, bench.workspace);
    let tab = source["active_tab_id"].clone();
    open_tab(link, bench.workspace, PLACEHOLDER + 500);
    let destination = create_workspace(link, "destination", Some(super::undo::idle()));
    let last = open_tab(link, destination, PLACEHOLDER + 600);
    call(
        &mover,
        "workspace.attach",
        json!({"workspace_id": bench.workspace}),
    );
    call(
        &mover,
        "workspace.attach",
        json!({"workspace_id": destination}),
    );
    close(link, bench.workspace, tiled.surface, Some(60));

    let shown = view(link, destination)["active_tab_id"].clone();
    assert_eq!(shown, last);
    focus(link, first_surface(&view(link, bench.workspace)));
    let moved = move_tab(&mover, &tab, destination, json!({"before": last}));
    let after = view(link, destination);
    assert_eq!(
        after["active_tab_id"], shown,
        "the shown tab stays: {after}"
    );
    assert_eq!(after["tabs"][1]["tab_id"], tab, "right before: {after}");
    assert_eq!(
        after["tabs"][1]["floating"], source["tabs"][0]["floating"],
        "{after}"
    );
    for (workspace, key) in [(bench.workspace, "source"), (destination, "destination")] {
        assert_eq!(
            moved["revisions"][workspace.to_string()],
            revision(link, workspace),
            "{key} {moved}"
        );
    }
    let place = back(link, json!({"tab_id": tab}));
    assert_eq!(place["reversed"], true, "{place}");
    assert_eq!(place["workspace_id"], destination, "{place}");
    bench.still_runs(&floating);
    assert_eq!(
        owner_of(link, destination, floating.surface),
        mover.client_id()
    );

    let restored = undo(link);
    assert_eq!(restored["surface_id"], tiled.surface, "{restored}");
    assert_eq!(restored["workspace_id"], bench.workspace, "{restored}");
    bench.still_runs(&tiled);

    move_tab(link, &tab, bench.workspace, json!({"focus": true}));
    let home = view(link, bench.workspace);
    assert_eq!(home["active_tab_id"], tab, "asked for: {home}");
    for program in [&tiled, &floating] {
        bench.still_runs(program);
    }
    assert!(live_pid(link, &floating.session).is_some());
    assert!(
        owner_of(link, bench.workspace, floating.surface).is_null(),
        "a mover that is not attached there owns nothing"
    );
}

#[test]
fn a_revision_2_client_still_shows_the_tab_it_moves() {
    let bench = Bench::start();
    let link = &bench.link;
    let first = view(link, bench.workspace)["active_tab_id"].clone();
    let second = open_tab(link, bench.workspace, PLACEHOLDER);
    let destination = create_workspace(link, "destination", Some(super::undo::idle()));
    let shown = view(link, destination)["active_tab_id"].clone();
    for (revision, tab, expected) in [(API_REVISION, &first, &shown), (2, &second, &second)] {
        let mut client = bench.control(revision, None);
        asked(
            &mut client,
            "layout.apply",
            json!({"ops": [{"op": "move_tab", "tab": tab, "workspace": destination, "index": null}]}),
        );
        assert_eq!(
            &view(link, destination)["active_tab_id"],
            expected,
            "revision {revision}"
        );
    }
    let mut old = bench.control(2, None);
    let surface = first_surface(&view(link, destination));
    let done = asked(
        &mut old,
        "surface.split",
        json!({"surface_id": surface, "direction": "vertical"}),
    );
    assert!(done.get("anchor_id").is_none(), "{done}");
    let unknown = old.call("focus_history.reverse", json!({})).unwrap();
    assert!(unknown.get("error").is_some(), "{unknown}");
}
