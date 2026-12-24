use gpui::TestAppContext;
use paneflow_config::schema::{LayoutNode, SessionId, SessionState, SurfaceDefinition};

use super::Rig;
use crate::pane::PaneSurface;

fn saved_with(surfaces: Vec<SurfaceDefinition>) -> SessionState {
    let mut saved: SessionState = serde_json::from_value(serde_json::json!({
        "version": paneflow_config::schema::SESSION_SCHEMA_VERSION,
        "active_workspace": 0,
        "workspaces": [{"title": "alpha", "cwd": std::env::temp_dir(), "active_tab": 0,
            "tabs": [{"title": "one"}]}],
    }))
    .expect("a saved session");
    saved.workspaces[0].tabs[0].layout = Some(LayoutNode::Pane { surfaces });
    saved
}

#[gpui::test]
fn pin_a_surface_this_window_cannot_show_says_so_in_its_place(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_surface_this_window_cannot_show_says_so_in_its_place) {
        return;
    }
    let counter = SurfaceDefinition {
        surface_type: Some("counter".into()),
        variant: Some("plain".into()),
        custom_name: Some("score".into()),
        ui: vec!["abacus".into(), "canvas".into()],
        options: Some(serde_json::Map::from_iter([("from".into(), 3.into())])),
        focus: Some(true),
        ..SurfaceDefinition::default()
    };
    let terminal = SurfaceDefinition {
        surface_type: Some("terminal".into()),
        session: Some(SessionId::new()),
        focus: Some(false),
        ..SurfaceDefinition::default()
    };
    let saved = saved_with(vec![counter.clone(), terminal]);
    let mut rig = Rig::mount_restored_rendered(cx, &saved);
    let shown = rig.act(|app, _, cx| {
        let pane = app.workspaces[0].tabs()[0].collect_panes()[0].clone();
        let pane = pane.read(cx);
        assert_eq!(pane.surfaces().len(), 2);
        let PaneSurface::Unsupported(view) = &pane.surfaces()[0] else {
            panic!("the window shows a view it does not have");
        };
        let view = view.read(cx);
        (view.title(), view.explanation())
    });
    assert_eq!(shown.0, "score");
    assert_eq!(
        shown.1,
        "This window has no view for the type counter. It needs one of these: abacus, canvas."
    );
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let drawn = rig
        .cx
        .debug_bounds("unsupported-surface")
        .expect("the pane draws the explanation");
    assert!(drawn.size.width > gpui::px(0.) && drawn.size.height > gpui::px(0.));

    let kept = rig.state();
    let Some(LayoutNode::Pane { surfaces }) = &kept.workspaces[0].tabs[0].layout else {
        panic!("the tab still holds one pane");
    };
    let kept = &surfaces[0];
    assert_eq!(
        (&kept.surface_type, &kept.variant, &kept.options, &kept.ui),
        (
            &counter.surface_type,
            &counter.variant,
            &counter.options,
            &counter.ui
        ),
        "an unknown surface is saved as it was read"
    );
}
