use gpui::TestAppContext;
use serde_json::json;

use super::Rig;
use crate::SplitVertically;
use crate::pane::PaneEvent;

fn split_v(rig: &mut Rig<'_>) {
    rig.act(|app, window, cx| app.handle_split_v(&SplitVertically, window, cx));
}

fn two_panes_and_a_stacked_surface(rig: &mut Rig<'_>) {
    rig.workspace("alpha");
    rig.focus("a");
    split_v(rig);
    rig.emit("b", PaneEvent::NewTab);
    let shape = rig.shape(0, 0);
    let requests = rig.requests();
    assert_eq!(
        shape, "V(0.500 a, 0.500 b+c*)",
        "host requests: {requests:?}"
    );
}

fn toggle_floating(rig: &mut Rig<'_>, name: &str) {
    let pane = rig.pane(name);
    rig.act(|app, _, cx| app.toggle_floating_pane(&pane, cx));
}

fn model_pane_id(rig: &mut Rig<'_>, name: &str) -> u64 {
    let pane = rig.pane(name);
    rig.cx.update(|_, cx| {
        rig.app
            .read(cx)
            .layout_pane_id(&pane)
            .expect("the pane is in the model")
            .0
    })
}

#[gpui::test]
fn pin_wire_ids_are_the_model_ids_and_survive_a_restart(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_wire_ids_are_the_model_ids_and_survive_a_restart) {
        return;
    }
    let (state, before, names) = {
        let mut rig = Rig::mount(cx);
        two_panes_and_a_stacked_surface(&mut rig);
        let model = rig.model_surface_ids();
        assert_eq!(rig.listed_surface_ids(), model);
        let before: Vec<(&str, u64)> = ["a", "b", "c"]
            .into_iter()
            .map(|name| (name, rig.surface_id(name)))
            .collect();
        let mut terminals: Vec<u64> = before.iter().map(|(_, id)| *id).collect();
        terminals.sort_unstable();
        assert_eq!(terminals, model, "each terminal spawned with its model id");
        let state = rig.state();
        assert!(state.next_layout_id.is_some_and(|next| next > model[2]));
        assert!(state.workspaces[0].layout_id.is_some());
        let ids = state.workspaces[0].tabs[0]
            .layout_ids
            .clone()
            .expect("the tab carries its ids");
        assert_eq!(ids.slots.len(), 2);
        assert_eq!(ids.panes.concat().len(), 3);
        assert_eq!(ids.surfaces.concat().len(), 3);
        let mut written: Vec<u64> = ids.surfaces.concat();
        written.sort_unstable();
        assert_eq!(written, model);
        (state, before, rig.names())
    };
    let mut rig = Rig::mount_restored(cx, &state, names);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b+c*)");
    for (name, id) in &before {
        assert_eq!(rig.surface_id(name), *id, "{name} keeps its surface id");
    }
    let mut restored: Vec<u64> = before.iter().map(|(_, id)| *id).collect();
    restored.sort_unstable();
    assert_eq!(rig.listed_surface_ids(), restored);
    assert_eq!(rig.model_surface_ids(), restored);
    let workspace = rig.cx.update(|_, cx| rig.app.read(cx).workspaces[0].id);
    assert_eq!(Some(workspace), state.workspaces[0].layout_id);
    let tab = rig
        .cx
        .update(|_, cx| rig.app.read(cx).workspaces[0].tabs()[0].id);
    assert_eq!(
        Some(tab),
        state.workspaces[0].tabs[0]
            .layout_ids
            .as_ref()
            .map(|ids| ids.tab)
    );
    rig.focus("a");
    rig.requests();
    rig.act(|app, window, cx| app.handle_split_v(&SplitVertically, window, cx));
    assert_eq!(rig.requests(), ["create d"]);
    let fresh = rig.surface_id("d");
    assert!(
        fresh > restored[2],
        "a new surface takes an id above the counter"
    );
    assert!(rig.model_surface_ids().contains(&fresh));
}

#[gpui::test]
fn pin_a_session_without_ids_takes_the_surface_id_its_host_recorded(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_session_without_ids_takes_the_surface_id_its_host_recorded)
    {
        return;
    }
    let (mut state, names, a, b) = {
        let mut rig = Rig::mount(cx);
        rig.workspace("alpha");
        rig.focus("a");
        split_v(&mut rig);
        let a = rig.session_of("a");
        let b = rig.session_of("b");
        (rig.state(), rig.names(), a, b)
    };
    state.next_layout_id = None;
    for ws in &mut state.workspaces {
        ws.layout_id = None;
        for tab in &mut ws.tabs {
            tab.layout_ids = None;
        }
    }
    let recorded = 9_000_000u64;
    let host = crate::app::fake_host::FakeHost::default();
    host.spawned_with_surface(a, recorded);
    host.spawned_with_surface(b, recorded);
    let mut rig = Rig::mount_restored_on(cx, &state, names, host);
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
    assert_eq!(
        rig.surface_id("a"),
        recorded,
        "a takes the id it was spawned with"
    );
    let b = rig.surface_id("b");
    assert_ne!(b, recorded, "an id already claimed is not taken twice");
    assert!(rig.model_surface_ids().contains(&recorded));
    assert!(rig.model_surface_ids().contains(&b));
    rig.requests();
    rig.focus("a");
    split_v(&mut rig);
    assert!(
        rig.surface_id("c") > recorded,
        "the counter starts above the highest id"
    );
}

#[gpui::test]
fn pin_retired_window_coordinates_keep_the_dock_and_both_panes_inline(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_retired_window_coordinates_keep_the_dock_and_both_panes_inline,
    ) {
        return;
    }
    let (state, names, pane, tab) = {
        let mut rig = Rig::mount(cx);
        two_panes_and_a_stacked_surface(&mut rig);
        let pane = model_pane_id(&mut rig, "b");
        let state = crate::app::session::shared_session_state(rig.state());
        let tab = state.workspaces[0].tabs[0]
            .layout_ids
            .as_ref()
            .expect("the tab has ids")
            .tab;
        (state, rig.names(), pane, tab)
    };
    let path = paneflow_home::window_state_path().expect("an isolated window-state file");
    let old = json!({
        "width": 1400,
        "height": 950,
        "sidebar_width": 300,
        "docks": [{"tab": tab, "dock": {"open": false, "tree": true}}],
        "retired_key": [{"pane": pane, "x": 40, "y": 50, "width": 640, "height": 480}]
    });
    std::fs::write(&path, serde_json::to_vec(&old).unwrap()).expect("legacy window state");
    cx.update(|cx| {
        crate::window_state::initial_bounds(cx);
    });
    std::fs::remove_file(path).expect("remove the isolated state fixture");
    let windows_before = cx.update(|cx| cx.windows().len());
    let mut rig = Rig::mount_restored(cx, &state, names);
    crate::window_state::seed_loaded_layout(None);
    assert_eq!(
        rig.cx.update(|_, cx| cx.windows().len()),
        windows_before + 1
    );
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b+c*)");
    assert_eq!(model_pane_id(&mut rig, "b"), pane);
    rig.focus("b");
    assert_eq!(rig.focused().as_deref(), Some("c"));
    assert!(
        rig.cx
            .update(|_, cx| rig.app.read(cx).workspaces[0].tabs()[0].files_sidebar_open),
        "the dock is restored from window-state.json"
    );
}

fn floating(rig: &mut Rig<'_>) -> Vec<(bool, Vec<paneflow_layout::SlotId>)> {
    rig.act(|app, _, _| {
        app.layout.model().state().workspaces[0].tabs[0]
            .floating
            .iter()
            .map(|layer| {
                let panes = layer.root.slots();
                (
                    layer.minimized,
                    panes.into_iter().map(|pane| pane.id).collect(),
                )
            })
            .collect()
    })
}

#[gpui::test]
fn pin_a_floated_pane_leaves_the_tiles_minimizes_and_docks_back(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_floated_pane_leaves_the_tiles_minimizes_and_docks_back) {
        return;
    }
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    rig.focus("a");
    toggle_floating(&mut rig, "a");
    assert_eq!(rig.shape(0, 0), "a", "the only pane stays tiled");
    assert_eq!(
        rig.toasts().last().map(String::as_str),
        Some(crate::app::floating_panes::ONLY_PANE_MESSAGE)
    );

    split_v(&mut rig);
    let b = paneflow_layout::SlotId(model_pane_id(&mut rig, "b"));
    toggle_floating(&mut rig, "b");
    assert_eq!(rig.shape(0, 0), "a");
    assert_eq!(floating(&mut rig), [(false, vec![b])]);
    let view = rig.pane("b");
    assert!(rig.act(|_, _, cx| view.read(cx).place().floating));
    assert_eq!(rig.focused().as_deref(), Some("b"));

    rig.act(|app, window, cx| {
        app.handle_minimize_floating_window(&crate::MinimizeFloatingWindow, window, cx);
    });
    assert_eq!(floating(&mut rig), [(true, vec![b])]);
    assert_eq!(rig.focused().as_deref(), Some("a"));
    rig.act(|app, window, cx| {
        app.handle_minimize_floating_window(&crate::MinimizeFloatingWindow, window, cx);
    });
    assert_eq!(floating(&mut rig), [(false, vec![b])]);
    assert_eq!(rig.focused().as_deref(), Some("b"));

    toggle_floating(&mut rig, "b");
    assert!(floating(&mut rig).is_empty());
    assert_eq!(rig.shape(0, 0), "V(0.500 a, 0.500 b)");
}
