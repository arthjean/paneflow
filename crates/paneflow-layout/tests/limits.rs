use paneflow_config::schema::SessionState;
use paneflow_layout::{
    Bounds, Direction, Limits, NewNode, NewPane, NewTab, NewWorkspace, Op, OpError, Place, TabId,
    WorkspaceId, export, load,
};

use crate::common::Fixture;

const NONE: Limits = Limits {
    workspaces: 0,
    tabs_per_workspace: 0,
    panes_per_tab: 0,
    panes_per_group: 0,
    panes_per_new_group: 0,
    surfaces: 0,
};

fn limited(limits: Limits) -> Fixture {
    let mut fx = Fixture::new();
    fx.model.set_limits(limits);
    fx
}

fn refused(fx: &mut Fixture, op: Op, error: OpError) {
    let before = fx.model.clone();
    assert_eq!(fx.try_apply(op), Err(error));
    assert_eq!(fx.model, before, "a refusal changed the model");
}

fn new_workspace(fx: &mut Fixture, tabs: usize) -> Op {
    let tabs = (0..tabs)
        .map(|index| {
            let pane = fx.pane(&[&format!("w{index}")]);
            NewTab {
                id: TabId(fx.model.reserve()),
                name: None,
                worktree: None,
                root: Some(NewNode::Pane(pane)),
            }
        })
        .collect();
    Op::CreateWorkspace {
        workspace: NewWorkspace {
            id: WorkspaceId(fx.model.reserve()),
            title: "new".into(),
            cwd: "/work/new".into(),
            space: None,
            durable_id: None,
            custom_buttons: Vec::new(),
            managed_worktrees: Vec::new(),
            tabs,
            active_tab: 0,
        },
        select: true,
    }
}

fn open_tab(workspace: WorkspaceId, id: TabId, pane: NewPane) -> Op {
    Op::OpenTab {
        workspace,
        tab: NewTab {
            id,
            name: None,
            worktree: None,
            root: Some(NewNode::Pane(pane)),
        },
        fill_empty_active: false,
        focus: true,
    }
}

#[test]
fn the_workspace_limit_refuses_a_new_one_and_a_reopened_one() {
    let mut fx = limited(Limits {
        workspaces: 2,
        ..Limits::default()
    });
    fx.workspace("alpha", "a");
    fx.workspace("beta", "b");
    let third = new_workspace(&mut fx, 1);
    refused(&mut fx, third, OpError::WorkspaceLimit);
    let closed = fx.tab_id(1, 0);
    fx.apply(Op::CloseTab {
        tab: Some(closed),
        workspace: None,
        undoable_for_secs: 60,
    });
    fx.workspace("gamma", "c");
    refused(
        &mut fx,
        Op::UndoClose { tab: None },
        OpError::WorkspaceLimit,
    );
}

#[test]
fn the_surface_limit_counts_every_workspace_and_the_detached_surfaces() {
    let mut fx = limited(Limits {
        surfaces: 3,
        ..Limits::default()
    });
    let alpha = fx.workspace("alpha", "a");
    fx.workspace("beta", "b");
    let detached = fx.surface("c");
    fx.apply(Op::CreateDetached {
        workspace: alpha,
        surface: Box::new(detached),
    });
    let slot = fx.pane_id("a");
    let surface = fx.surface("d");
    refused(
        &mut fx,
        Op::AddSurface {
            pane: slot,
            surface: Box::new(surface),
        },
        OpError::TotalSurfaceLimit,
    );
    let surface = fx.surface("d");
    refused(
        &mut fx,
        Op::CreateDetached {
            workspace: alpha,
            surface: Box::new(surface),
        },
        OpError::TotalSurfaceLimit,
    );
    let another = new_workspace(&mut fx, 1);
    refused(&mut fx, another, OpError::TotalSurfaceLimit);
    let beside = fx.pane_id("b");
    let placed = fx.model.state().workspaces[0].detached[0].id;
    fx.apply(Op::PlaceSurface {
        surface: placed,
        place: Place::Group { target: beside },
        focus: false,
    });
}

#[test]
fn a_workspace_created_with_too_many_tabs_is_refused_whole() {
    let mut fx = Fixture::new();
    let full = new_workspace(&mut fx, 32);
    fx.apply(full);
    let over = new_workspace(&mut fx, 33);
    refused(&mut fx, over, OpError::TabLimit);
    fx.model.set_limits(NONE);
    let over = new_workspace(&mut fx, 33);
    fx.apply(over);
    assert_eq!(fx.model.state().workspaces[1].tabs.len(), 33);
}

#[test]
fn without_a_limit_tabs_panes_and_groups_pass_the_defaults() {
    let mut fx = limited(NONE);
    let ws = fx.workspace("alpha", "t0");
    for index in 1..40 {
        fx.tab(ws, &format!("tab {index}"), &format!("t{index}"));
    }
    assert_eq!(fx.model.state().workspaces[0].tabs.len(), 40);
    for index in 0..40 {
        fx.split("t0", Direction::Vertical, &format!("s{index}"));
    }
    assert_eq!(fx.model.state().workspaces[0].tabs[0].slot_count(), 41);
    let slot = fx.pane_id("t1");
    for index in 0..12 {
        let surface = fx.surface(&format!("g{index}"));
        fx.apply(Op::AddSurface {
            pane: slot,
            surface: Box::new(surface),
        });
    }
    assert_eq!(fx.model.state().slot(slot).unwrap().panes.len(), 13);
}

#[test]
fn a_new_pane_holds_no_more_surfaces_than_a_group_may() {
    let mut fx = limited(Limits {
        panes_per_new_group: 2,
        ..Limits::default()
    });
    let ws = fx.workspace("alpha", "a");
    let pane = fx.pane(&["b", "c", "d"]);
    let id = TabId(fx.model.reserve());
    refused(&mut fx, open_tab(ws, id, pane), OpError::NewGroupLimit);
    let pane = fx.pane(&["b", "c"]);
    let id = TabId(fx.model.reserve());
    fx.apply(open_tab(ws, id, pane));
}

#[test]
fn a_lowered_limit_closes_nothing_and_only_refuses_growth() {
    let mut fx = Fixture::new();
    let alpha = fx.workspace("alpha", "a");
    fx.split("a", Direction::Vertical, "b");
    fx.split("a", Direction::Vertical, "c");
    fx.tab(alpha, "two", "d");
    fx.tab(alpha, "three", "e");
    let beta = fx.workspace("beta", "f");
    fx.model.set_limits(Limits {
        workspaces: 1,
        tabs_per_workspace: 1,
        panes_per_tab: 1,
        panes_per_group: 1,
        panes_per_new_group: 1,
        surfaces: 1,
    });
    let before = fx.model.state().clone();
    let first = before.workspaces[0].tabs[0].id;
    fx.apply(Op::SelectTab { tab: first });
    fx.apply(Op::Equalize { tab: first });
    fx.apply(Op::FloatPane {
        pane: fx.pane_id("b"),
        bounds: Bounds {
            x: 0.1,
            y: 0.1,
            width: 0.5,
            height: 0.5,
        },
    });
    assert_eq!(fx.model.state().workspaces.len(), 2);
    assert_eq!(fx.model.state().workspaces[0].tabs.len(), 3);
    assert_eq!(fx.model.state().workspaces[0].tabs[0].slot_count(), 3);
    let second = fx.tab_id(0, 1);
    refused(
        &mut fx,
        Op::MoveTab {
            tab: second,
            workspace: beta,
            index: None,
            before: None,
            focus: true,
        },
        OpError::TabLimit,
    );
    fx.apply(Op::CloseTab {
        tab: Some(second),
        workspace: None,
        undoable_for_secs: 0,
    });
    let target = fx.pane_id("a");
    let pane = fx.pane(&["g"]);
    refused(
        &mut fx,
        Op::Split {
            target,
            direction: Direction::Vertical,
            edge: paneflow_layout::Edge::After,
            pane: pane.into(),
            focus: true,
            ratio: None,
        },
        OpError::PaneLimit,
    );
}

#[test]
fn a_saved_workspace_keeps_every_tab_past_the_default_limit() {
    let mut fx = limited(NONE);
    let ws = fx.workspace("alpha", "t0");
    for index in 1..40 {
        fx.tab(ws, &format!("tab {index}"), &format!("t{index}"));
    }
    let saved: SessionState = export(&fx.model);
    let loaded = load(&saved).model;
    let tabs = &loaded.state().workspaces[0].tabs;
    assert_eq!(tabs.len(), 40);
    assert_eq!(tabs[39].name.as_deref(), Some("tab 39"));
}

#[test]
fn a_label_is_cleaned_and_an_empty_one_gives_the_generated_name_back() {
    let mut fx = Fixture::new();
    let ws = fx.workspace("alpha", "a");
    let tab = fx.tab_id(0, 0);
    let surface = fx.model.state().workspaces[0].surfaces().next().unwrap().id;
    let rename = |fx: &mut Fixture, typed: &str| {
        let name = Some(typed.to_string());
        fx.apply(Op::RenameSurface {
            surface,
            name: name.clone(),
        });
        fx.apply(Op::RenameTab { tab, name });
        fx.apply(Op::RenameWorkspace {
            workspace: ws,
            title: typed.to_string(),
        });
        let ws = &fx.model.state().workspaces[0];
        [
            ws.surfaces()
                .next()
                .and_then(|surface| surface.definition.custom_name.clone()),
            ws.tabs[0].name.clone(),
            Some(ws.title.clone()),
        ]
    };
    assert_eq!(
        rename(&mut fx, "\u{7} build\u{7} lo\ngs "),
        [(); 3].map(|()| Some("build logs".to_string()))
    );
    assert_eq!(
        rename(&mut fx, &"é".repeat(200)),
        [(); 3].map(|()| Some("é".repeat(128)))
    );
    assert_eq!(
        rename(&mut fx, " \n "),
        [None, None, Some("alpha".to_string())]
    );
    fx.apply(Op::SetWorkspaceCwd {
        workspace: ws,
        cwd: "C:\\work\\folder\\".into(),
    });
    assert_eq!(rename(&mut fx, "")[2].as_deref(), Some("folder"));
    fx.apply(Op::SetWorkspaceCwd {
        workspace: ws,
        cwd: "/".into(),
    });
    assert_eq!(rename(&mut fx, "")[2].as_deref(), Some("Terminal"));
}

#[test]
fn a_label_given_at_creation_is_cleaned_like_a_rename() {
    let mut fx = Fixture::new();
    for (typed, shown) in [("  api\u{7} ".to_string(), "api"), (String::new(), "new")] {
        let mut op = new_workspace(&mut fx, 1);
        let Op::CreateWorkspace { workspace, .. } = &mut op else {
            unreachable!()
        };
        workspace.title = typed.clone();
        let Some(NewNode::Pane(pane)) = &mut workspace.tabs[0].root else {
            unreachable!()
        };
        pane.surfaces[0].definition.custom_name = Some(typed.clone());
        fx.apply(op);
        let created = fx.model.state().workspaces.last().unwrap();
        assert_eq!(created.title, shown);
        let surface = created.surfaces().next().unwrap();
        let named = (!typed.is_empty()).then_some(shown);
        assert_eq!(surface.definition.custom_name.as_deref(), named);
    }
}
