use gpui::TestBackgroundExecutorExt as _;
use std::time::{Duration, Instant};

use gpui::TestAppContext;
use paneflow_config::schema::{
    LayoutNode, SessionId, SessionState, SurfaceDefinition, TerminalSurfaceProfile,
};

use paneflow_host::host::SessionSummary;
use paneflow_host::protocol::ClientHello;

use super::Rig;
use crate::app::workspace_ops::SurfaceLaunch;
use crate::layout::SplitDirection;
use crate::pane::PaneSurface;
use crate::pane_group::PaneEvent;
use crate::terminal::host_link::{HostAttachment, HostRoute, HostedAttachment};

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
fn pin_a_pane_opened_beside_another_server_starts_in_the_folder_it_announced(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_pane_opened_beside_another_server_starts_in_the_folder_it_announced,
    ) {
        return;
    }
    let there = "//192.0.2.1/share";
    let here = std::env::temp_dir().display().to_string();
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    let (terminal, pane, session) = (rig.terminal("a"), rig.pane("a"), rig.session_of("a"));
    let live: SessionSummary = serde_json::from_value(serde_json::json!({
        "schema": 1,
        "session": session,
        "generation": 1,
        "host_instance": "123e4567-e89b-42d3-a456-426614174000",
        "cwd": here,
        "current_cwd": there,
        "folder_there": there,
        "launch": {"shell": "", "cols": 80, "rows": 24, "host": "lab"},
        "lifecycle": {"state": "running"},
        "created_at_ms": 1,
        "updated_at_ms": 1,
        "live": true,
        "owned": true,
    }))
    .expect("a terminal of another server");
    let attachment = HostAttachment {
        route: HostRoute::Local("none".into()),
        hello: ClientHello::control("test"),
        session: session.clone(),
        generation: live.manifest.generation,
        host_instance: live.manifest.host_instance.clone(),
    };
    let (opened, recorded, saved) = rig.act(|app, _, cx| {
        terminal.update(cx, |view, _| {
            view.terminal.on_another_host = true;
            view.terminal
                .promote_hosted(HostedAttachment::of(attachment, live));
        });
        let normal = TerminalSurfaceProfile::Normal;
        let bounds = serde_json::from_value(serde_json::json!({
            "x": 0.25, "y": 0.25, "width": 0.5, "height": 0.5,
        }))
        .expect("the place of a floating pane");
        let split = app
            .split_pane_through_model(
                &pane,
                SplitDirection::Vertical,
                normal,
                SurfaceLaunch::default(),
                cx,
            )
            .expect("a split");
        let floating = app
            .open_floating_through_model(Some(&pane), bounds, normal, SurfaceLaunch::default(), cx)
            .expect("a floating pane");
        app.handle_pane_event(pane.clone(), &PaneEvent::NewTab, cx);
        let tab = pane.read(cx).active_terminal_opt().expect("a tab").clone();
        let given = SurfaceLaunch {
            cwd: Some(here.clone().into()),
            ..SurfaceLaunch::default()
        };
        let beside_a_local_pane = app
            .split_pane_through_model(&pane, SplitDirection::Vertical, normal, given, cx)
            .expect("a split in a given folder");
        app.adopt_layout(cx);
        let state = app.layout.model().state();
        let [split, floating, beside_a_local_pane] =
            [split, floating, beside_a_local_pane].map(|opened| opened.expect("a local terminal"));
        let recorded = [&split, &floating, &tab, &beside_a_local_pane].map(|terminal| {
            let id = paneflow_layout::SurfaceId(terminal.read(cx).surface_id());
            state
                .surface(id)
                .expect("its record")
                .definition
                .cwd
                .clone()
        });
        let opened = [split, floating, tab, beside_a_local_pane]
            .map(|terminal| terminal.read(cx).opens_in_for_test());
        (opened, recorded, app.build_session_state(cx))
    });
    assert_eq!(recorded, [None, None, None, Some(here.clone())]);
    let beside = (dirs::home_dir(), Some(session));
    let given = (Some(here.into()), None);
    assert_eq!(opened, [beside.clone(), beside.clone(), beside, given]);
    let saved = serde_json::to_string(&saved).expect("the saved layout");
    assert!(!saved.contains("192.0.2.1"), "{saved}");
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
    rig.cx.run_until_parked_with_frame();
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
    while !view.read_with(&rig.cx, |view, _| {
        view.rendered_text()
            .is_some_and(|text| text.contains("Native document"))
    }) {
        assert!(
            Instant::now() < deadline,
            "the Markdown pane never rendered the document"
        );
        rig.cx.run_until_parked_with_frame();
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
