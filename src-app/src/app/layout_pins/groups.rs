use gpui::TestAppContext;
use paneflow_config::schema::{LayoutNode, SessionId, SessionState};
use paneflow_layout::Node;

use super::Rig;
use crate::pane::{PaneEvent, PaneSurface};

const SAVED_BY_0_20: &str =
    include_str!("../../../../crates/paneflow-serve/tests/fixtures/session_0_20.json");

type TabBar = (Vec<String>, usize);

fn saved_by_0_20() -> SessionState {
    serde_json::from_str(SAVED_BY_0_20).expect("a session saved by 0.20")
}

fn collect_tab_bars(node: &LayoutNode, bars: &mut Vec<TabBar>) {
    match node {
        LayoutNode::Pane { surfaces } => bars.push((
            surfaces
                .iter()
                .map(|surface| match &surface.session {
                    Some(session) => session.to_string(),
                    None => surface.path.clone().expect("a session or a file"),
                })
                .collect(),
            surfaces
                .iter()
                .position(|surface| surface.focus == Some(true))
                .expect("an active tab"),
        )),
        LayoutNode::Split { children, .. } => {
            for child in children {
                collect_tab_bars(child, bars);
            }
        }
    }
}

fn saved_tab_bars(state: &SessionState) -> Vec<Vec<TabBar>> {
    state
        .workspaces
        .iter()
        .flat_map(|ws| &ws.tabs)
        .map(|tab| {
            let mut bars = Vec::new();
            if let Some(layout) = &tab.layout {
                collect_tab_bars(layout, &mut bars);
            }
            bars
        })
        .collect()
}

fn shown_tab_bars(rig: &mut Rig<'_>) -> Vec<Vec<TabBar>> {
    rig.act(|app, _, cx| {
        app.workspaces
            .iter()
            .flat_map(crate::workspace::Workspace::tabs)
            .map(|tab| {
                tab.collect_panes()
                    .iter()
                    .map(|pane| {
                        let pane = pane.read(cx);
                        let shown = pane
                            .surfaces()
                            .iter()
                            .map(|surface| match surface {
                                PaneSurface::Terminal(view) => {
                                    view.read(cx).terminal.session_id.to_string()
                                }
                                PaneSurface::Markdown(view) => {
                                    view.read(cx).path.to_string_lossy().into_owned()
                                }
                                PaneSurface::Unsupported(view) => view.read(cx).title().to_string(),
                            })
                            .collect();
                        (shown, pane.active_surface_idx())
                    })
                    .collect()
            })
            .collect()
    })
}

fn group_sizes(rig: &mut Rig<'_>) -> Vec<Option<usize>> {
    rig.act(|app, _, _| {
        app.layout.model().state().workspaces[0].tabs[0]
            .root
            .iter()
            .flat_map(|root| match root {
                Node::Split(split) => split.children.iter().map(|child| &child.node).collect(),
                alone => vec![alone],
            })
            .map(|node| match node {
                Node::Group(group) => Some(group.panes.len()),
                Node::Pane(_) | Node::Split(_) => None,
            })
            .collect()
    })
}

#[gpui::test]
fn pin_a_0_20_session_opens_with_the_same_tab_bars(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_0_20_session_opens_with_the_same_tab_bars) {
        return;
    }
    let saved = saved_by_0_20();
    let expected = saved_tab_bars(&saved);
    assert_eq!(
        expected[0]
            .iter()
            .map(|(tabs, _)| tabs.len())
            .collect::<Vec<_>>(),
        [8; 5]
    );
    let mut rig = Rig::mount_restored(cx, &saved, Vec::new());
    assert_eq!(shown_tab_bars(&mut rig), expected);
    assert_eq!(group_sizes(&mut rig), [Some(8); 5]);
}

#[gpui::test]
fn pin_an_imported_pane_of_more_tabs_than_the_limit_opens_whole(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_an_imported_pane_of_more_tabs_than_the_limit_opens_whole) {
        return;
    }
    let mut saved = saved_by_0_20();
    let Some(LayoutNode::Split { children, .. }) = &mut saved.workspaces[0].tabs[0].layout else {
        panic!("the saved tab is split");
    };
    let LayoutNode::Pane { surfaces } = &mut children[0] else {
        panic!("the first child is a pane");
    };
    while surfaces.len() < paneflow_layout::MAX_GROUP_PANES + 4 {
        let mut more = surfaces[0].clone();
        more.session = Some(SessionId::new());
        more.focus = Some(false);
        surfaces.push(more);
    }
    let expected = saved_tab_bars(&saved);
    assert_eq!(expected[0][0].0.len(), paneflow_layout::MAX_GROUP_PANES + 4);
    let mut rig = Rig::mount_restored(cx, &saved, Vec::new());
    assert_eq!(shown_tab_bars(&mut rig), expected);
}

fn drawn_tabs(rig: &mut Rig<'_>) -> Vec<gpui::Bounds<gpui::Pixels>> {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    ["pane-tab-0", "pane-tab-1", "pane-tab-2", "pane-tab-3"]
        .into_iter()
        .map_while(|selector| rig.cx.debug_bounds(selector))
        .collect()
}

#[gpui::test]
fn pin_the_tab_bar_draws_one_tab_for_each_pane_of_the_group(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_tab_bar_draws_one_tab_for_each_pane_of_the_group) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    rig.cx
        .simulate_resize(gpui::size(gpui::px(1200.), gpui::px(800.)));
    rig.workspace("alpha");
    rig.focus("a");
    let alone = drawn_tabs(&mut rig);
    assert_eq!(alone.len(), 1);
    rig.emit("a", PaneEvent::NewTab);
    rig.emit("a", PaneEvent::NewTab);
    assert_eq!(rig.shape(0, 0), "a+b+c*");
    let drawn = drawn_tabs(&mut rig);
    assert_eq!(drawn.len(), 3);
    assert_eq!(drawn[0].origin, alone[0].origin);
    for pair in drawn.windows(2) {
        assert!(pair[0].right() <= pair[1].left(), "{drawn:?}");
        assert_eq!(pair[0].top(), pair[1].top());
        assert_eq!(pair[0].size, pair[1].size);
    }
}
