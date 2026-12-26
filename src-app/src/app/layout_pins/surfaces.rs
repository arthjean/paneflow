use std::time::{Duration, Instant};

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
        assert_eq!(pane.panes().len(), 2);
        let PaneSurface::Unsupported(view) = pane.panes()[0].surface() else {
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

#[gpui::test]
fn pin_a_restored_surface_the_server_draws_is_shown_as_a_terminal(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_restored_surface_the_server_draws_is_shown_as_a_terminal) {
        return;
    }
    let roster = SurfaceDefinition {
        surface_type: Some("roster".into()),
        variant: Some("plain".into()),
        ui: vec!["terminal".into()],
        session: Some(SessionId::new()),
        focus: Some(true),
        ..SurfaceDefinition::default()
    };
    let mut rig = Rig::mount_restored_rendered(cx, &saved_with(vec![roster.clone()]));
    let view = rig.act(|app, _, cx| {
        let pane = app.workspaces[0].tabs()[0].collect_panes()[0].clone();
        let PaneSurface::Terminal(view) = pane.read(cx).panes()[0].surface() else {
            panic!("the window does not show the drawn surface as a terminal");
        };
        view.clone()
    });
    let session = rig.act(|_, _, cx| view.read(cx).terminal.session_id.clone());
    assert_eq!(Some(&session), roster.session.as_ref());
    let title = rig.act(|app, _, cx| {
        let frame = serde_json::json!({
            "session": session.to_string(),
            "title": "Roster of 3",
            "agent": null,
            "declared_status": null,
            "facts": {},
        });
        app.apply_host_agent_event(&frame, cx);
        crate::pane::Pane::terminal_surface_title(&view, cx)
    });
    assert_eq!(title, "Roster of 3");
}

#[gpui::test]
fn pin_a_local_markdown_pane_uses_the_native_window_with_a_drawn_session(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_a_local_markdown_pane_uses_the_native_window_with_a_drawn_session,
    ) {
        return;
    }
    cx.executor().allow_parking();
    let files = tempfile::tempdir().unwrap();
    let markdown = files.path().join("notes.md");
    std::fs::write(&markdown, "# Native document\n").unwrap();
    let document = SurfaceDefinition {
        surface_type: Some("document".into()),
        ui: vec!["document".into(), "terminal".into()],
        path: Some(markdown.display().to_string()),
        session: Some(SessionId::new()),
        focus: Some(true),
        ..SurfaceDefinition::default()
    };
    let mut rig = Rig::mount_restored_rendered(cx, &saved_with(vec![document.clone()]));
    let view = rig.act(|app, _, cx| {
        let pane = &app.workspaces[0].tabs()[0].collect_panes()[0];
        let PaneSurface::Markdown(view) = pane.read(cx).panes()[0].surface() else {
            panic!("the local pane did not mount the native Markdown view");
        };
        view.clone()
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    while !view.read_with(rig.cx, |view, _| {
        view.rendered_text()
            .is_some_and(|text| text.contains("Native document"))
    }) {
        assert!(
            Instant::now() < deadline,
            "the Markdown pane never rendered the document"
        );
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    let session = rig.act(|app, _, _| {
        app.layout
            .model()
            .state()
            .surfaces()
            .next()
            .unwrap()
            .definition
            .session
            .clone()
    });
    assert_eq!(session, document.session);
}

#[gpui::test]
fn pin_a_window_restored_without_its_server_keeps_the_type_of_each_surface(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_window_restored_without_its_server_keeps_the_type_of_each_surface,
    ) {
        return;
    }
    let of_type = |name: &str, ui: &str| SurfaceDefinition {
        surface_type: Some(name.into()),
        variant: Some("plain".into()),
        ui: vec![ui.into()],
        options: Some(serde_json::Map::from_iter([("from".into(), 3.into())])),
        ..SurfaceDefinition::default()
    };
    let saved = vec![
        SurfaceDefinition {
            session: Some(SessionId::new()),
            focus: Some(true),
            ..of_type("roster", "terminal")
        },
        SurfaceDefinition {
            path: Some(std::env::temp_dir().join("a.md").display().to_string()),
            ..of_type("report", "document")
        },
        of_type("counter", "abacus"),
        SurfaceDefinition {
            surface_type: Some("terminal".into()),
            session: Some(SessionId::new()),
            ..SurfaceDefinition::default()
        },
    ];
    let mut rig = Rig::mount_restored_rendered(cx, &saved_with(saved.clone()));
    let kept = rig.state();
    let Some(LayoutNode::Pane { surfaces }) = &kept.workspaces[0].tabs[0].layout else {
        panic!("the tab still holds one pane");
    };
    let kinds = |surfaces: &[SurfaceDefinition]| -> Vec<_> {
        surfaces
            .iter()
            .map(|surface| {
                (
                    surface.surface_type.clone(),
                    surface.variant.clone(),
                    surface.ui.clone(),
                    surface.options.clone(),
                )
            })
            .collect()
    };
    assert_eq!(kinds(surfaces), kinds(&saved));
    let held: Vec<SurfaceDefinition> = rig.act(|app, _, _| {
        let state = app.layout.model().state();
        state
            .surfaces()
            .map(|surface| surface.definition.clone())
            .collect()
    });
    assert_eq!(kinds(&held), kinds(&saved));
}
