use crate::schema::*;

fn make_workspace(title: &str, cwd: &str, tabs: Vec<TabSession>) -> WorkspaceSession {
    WorkspaceSession {
        layout_id: None,
        id: None,
        title: title.to_string(),
        cwd: cwd.to_string(),
        tabs,
        detached: Vec::new(),
        active_tab: 0,
        legacy_layout: None,
        custom_buttons: vec![],
        expanded_paths: vec![],
        managed_worktrees: vec![],
        sidebar_collapsed: false,
        muted: false,
        space: None,
    }
}

#[test]
fn a_muted_workspace_survives_a_restart_and_an_unread_tab_no_longer_exists() {
    let mut ws = make_workspace("main", "/home/user/project", vec![TabSession::empty()]);
    ws.muted = true;
    ws.tabs[0].pull_request = Some(PullRequestSession {
        branch: "feat/parser".to_string(),
        number: 46,
        state: "open".to_string(),
    });
    let json = serde_json::to_string(&ws).unwrap();
    assert!(json.contains("\"muted\":true"));
    assert!(!json.contains("unread"));
    let back: WorkspaceSession = serde_json::from_str(&json).unwrap();
    assert!(back.muted);

    let quiet = make_workspace("main", "/home/user/project", vec![TabSession::empty()]);
    let json = serde_json::to_string(&quiet).unwrap();
    assert!(!json.contains("muted") && !json.contains("unread"));
    assert!(!json.contains("pull_request"));
    let older: WorkspaceSession =
        serde_json::from_str(r#"{"title":"main","cwd":"/home/user/project","tabs":[{}]}"#).unwrap();
    assert!(!older.muted);
    let legacy: WorkspaceSession = serde_json::from_str(
        r#"{"title":"main","cwd":"/home/user/project","tabs":[{"title":"x","unread":true}]}"#,
    )
    .unwrap();
    assert!(!serde_json::to_string(&legacy).unwrap().contains("unread"));
}

#[test]
fn a_muted_tab_survives_a_restart_and_an_older_file_stays_audible() {
    let mut ws = make_workspace(
        "main",
        "/home/user/project",
        vec![TabSession::empty(), TabSession::empty()],
    );
    ws.tabs[1].muted = true;
    let json = serde_json::to_string(&ws).unwrap();
    let back: WorkspaceSession = serde_json::from_str(&json).unwrap();
    assert!(!back.muted, "muting a tab leaves its workspace audible");
    assert!(!back.tabs[0].muted);
    assert!(back.tabs[1].muted);
    let older: WorkspaceSession =
        serde_json::from_str(r#"{"title":"main","cwd":"/home/user/project","tabs":[{}]}"#).unwrap();
    assert!(!older.tabs[0].muted);
}

#[test]
fn a_folded_rail_row_survives_a_restart_and_an_older_file_stays_unfolded() {
    let mut ws = make_workspace("main", "/home/user/project", vec![]);
    ws.sidebar_collapsed = true;
    let json = serde_json::to_string(&ws).unwrap();
    assert!(json.contains("sidebar_collapsed"));
    let back: WorkspaceSession = serde_json::from_str(&json).unwrap();
    assert!(back.sidebar_collapsed);

    let unfolded = serde_json::to_string(&make_workspace("main", "/p", vec![])).unwrap();
    assert!(!unfolded.contains("sidebar_collapsed"));
    let legacy: WorkspaceSession = serde_json::from_str(r#"{"title":"main","cwd":"/p"}"#).unwrap();
    assert!(!legacy.sidebar_collapsed);
}

fn make_surface(cwd: &str) -> SurfaceDefinition {
    SurfaceDefinition {
        surface_type: Some("terminal".to_string()),
        cwd: Some(cwd.to_string()),
        ..Default::default()
    }
}

#[test]
fn test_session_roundtrip_single_workspace() {
    let state = SessionState {
        next_layout_id: None,
        layout_revision: None,
        version: SESSION_SCHEMA_VERSION,
        active_workspace: 0,
        workspaces: vec![make_workspace(
            "main",
            "/home/user/project",
            vec![TabSession::with_layout(LayoutNode::Pane {
                surfaces: vec![make_surface("/home/user/project")],
            })],
        )],
        detached_panes: Vec::new(),
        active_space: None,
    };
    let json = serde_json::to_string_pretty(&state).unwrap();
    let restored: SessionState = serde_json::from_str(&json).unwrap();
    assert_eq!(state, restored);
}

#[test]
fn test_session_roundtrip_multiple_workspaces() {
    let state = SessionState {
        next_layout_id: None,
        layout_revision: None,
        version: SESSION_SCHEMA_VERSION,
        active_workspace: 1,
        workspaces: vec![
            make_workspace(
                "frontend",
                "/home/user/web",
                vec![TabSession::with_layout(LayoutNode::Pane {
                    surfaces: vec![make_surface("/home/user/web")],
                })],
            ),
            make_workspace(
                "backend",
                "/home/user/api",
                vec![TabSession::with_layout(LayoutNode::Pane {
                    surfaces: vec![make_surface("/home/user/api")],
                })],
            ),
            make_workspace("devops", "/home/user/infra", vec![TabSession::empty()]),
        ],
        detached_panes: Vec::new(),
        active_space: None,
    };
    let json = serde_json::to_string_pretty(&state).unwrap();
    let restored: SessionState = serde_json::from_str(&json).unwrap();
    assert_eq!(state, restored);
    assert_eq!(restored.active_workspace, 1);
    assert_eq!(restored.workspaces.len(), 3);
}

#[test]
fn test_session_roundtrip_nested_splits() {
    let state = SessionState {
        next_layout_id: None,
        layout_revision: None,
        version: SESSION_SCHEMA_VERSION,
        active_workspace: 0,
        workspaces: vec![make_workspace(
            "dev",
            "/home/user",
            vec![TabSession::with_layout(LayoutNode::Split {
                direction: "horizontal".to_string(),
                ratio: None,
                ratios: Some(vec![0.6, 0.4]),
                children: vec![
                    LayoutNode::Pane {
                        surfaces: vec![make_surface("/home/user/code")],
                    },
                    LayoutNode::Split {
                        direction: "vertical".to_string(),
                        ratio: None,
                        ratios: Some(vec![0.5, 0.5]),
                        children: vec![
                            LayoutNode::Pane {
                                surfaces: vec![make_surface("/home/user/tests")],
                            },
                            LayoutNode::Pane {
                                surfaces: vec![make_surface("/home/user/logs")],
                            },
                        ],
                    },
                ],
            })],
        )],
        detached_panes: Vec::new(),
        active_space: None,
    };
    let json = serde_json::to_string_pretty(&state).unwrap();
    let restored: SessionState = serde_json::from_str(&json).unwrap();
    assert_eq!(state, restored);
    let layout = restored.workspaces[0].tabs[0].layout.as_ref().unwrap();
    assert_eq!(layout.leaf_count(), 3);
}

#[test]
fn test_session_roundtrip_with_scrollback() {
    let state = SessionState {
        next_layout_id: None,
        layout_revision: None,
        version: SESSION_SCHEMA_VERSION,
        active_workspace: 0,
        workspaces: vec![make_workspace(
            "main",
            "/tmp",
            vec![TabSession::with_layout(LayoutNode::Pane {
                surfaces: vec![SurfaceDefinition {
                    surface_type: Some("terminal".to_string()),
                    cwd: Some("/tmp".to_string()),
                    scrollback: Some("$ ls\nfile1.txt\nfile2.txt\n$ echo hello\nhello".to_string()),
                    ..Default::default()
                }],
            })],
        )],
        detached_panes: Vec::new(),
        active_space: None,
    };
    let json = serde_json::to_string_pretty(&state).unwrap();
    let restored: SessionState = serde_json::from_str(&json).unwrap();
    assert_eq!(state, restored);
    let surface = match &restored.workspaces[0].tabs[0].layout {
        Some(LayoutNode::Pane { surfaces }) => &surfaces[0],
        _ => panic!("expected pane"),
    };
    assert!(surface.scrollback.as_ref().unwrap().contains("hello"));
}

#[test]
fn test_session_corrupted_json_returns_none() {
    let corrupted = r#"{"version":1,"active_workspace":0,"workspaces":[{"title":"ma"#;
    let result: Result<SessionState, _> = serde_json::from_str(corrupted);
    assert!(result.is_err(), "Corrupted JSON should fail to parse");
}

#[test]
fn test_session_scrollback_none_omitted_from_json() {
    let surface = SurfaceDefinition {
        scrollback: None,
        ..Default::default()
    };
    let json = serde_json::to_string(&surface).unwrap();
    assert!(
        !json.contains("scrollback"),
        "None scrollback should be omitted from JSON"
    );
}

#[test]
fn test_session_ignores_keys_of_retired_views() {
    let legacy = r#"{
        "version": 2,
        "active_workspace": 0,
        "workspaces": [
            { "title": "main", "cwd": "/tmp", "tabs": [{}] }
        ],
        "projects": [
            { "id": 1, "title": "Paneflow", "cwd": "/tmp", "threads": [] }
        ],
        "active_project": 0,
        "chats": [],
        "agents_target": { "type": "chat", "thread_id": 3 },
        "mode": "diff",
        "review_layout": {
            "type": "pane",
            "surfaces": [ { "surface_type": "diff", "cwd": "/repo", "path": "/repo", "name": "main" } ]
        },
        "review_collapsed": ["/repo"]
    }"#;
    let restored: SessionState = serde_json::from_str(legacy).unwrap();
    assert_eq!(restored.workspaces.len(), 1, "the workspaces survive");
    let written = serde_json::to_string(&restored).unwrap();
    assert!(!written.contains("mode"));
    assert!(!written.contains("review_layout"));
    assert!(!written.contains("review_collapsed"));
}

#[test]
fn test_v2_workspace_writes_no_legacy_keys() {
    let ws = make_workspace("main", "/tmp", vec![TabSession::empty()]);
    let value = serde_json::to_value(&ws).unwrap();
    let keys = value.as_object().expect("a JSON object");
    assert!(
        !keys.contains_key("layout"),
        "no workspace-level layout in v2"
    );
    assert!(!keys.contains_key("empty"), "no empty marker in v2");
    assert!(!keys.contains_key("active_tab"), "index 0 stays implicit");
    assert!(keys.contains_key("tabs"), "the tab list is always written");
}

const V1_FIXTURE: &str = r#"{
    "version": 1,
    "active_workspace": 0,
    "workspaces": [
        {
            "title": "paneflow",
            "cwd": "/home/user/dev/paneflow",
            "layout": {
                "type": "split",
                "direction": "horizontal",
                "ratios": [0.6, 0.4],
                "children": [
                    {
                        "type": "pane",
                        "surfaces": [
                            { "surface_type": "terminal", "name": "zsh", "cwd": "/home/user/dev/paneflow" },
                            { "surface_type": "terminal", "name": "cargo-run", "cwd": "/home/user/dev/paneflow", "focus": true },
                            { "surface_type": "terminal", "name": "claude", "cwd": "/home/user/dev/paneflow" }
                        ]
                    },
                    {
                        "type": "pane",
                        "surfaces": [
                            { "surface_type": "terminal", "name": "vite", "cwd": "/home/user/dev/paneflow/web" }
                        ]
                    }
                ]
            },
            "custom_buttons": [],
            "expanded_paths": ["src"]
        }
    ],
    "active_project": 0
}"#;

fn count_surfaces(node: &LayoutNode) -> usize {
    match node {
        LayoutNode::Pane { surfaces } => surfaces.len(),
        LayoutNode::Split { children, .. } => children.iter().map(count_surfaces).sum(),
    }
}

fn count_workspace_surfaces(ws: &WorkspaceSession) -> usize {
    ws.tabs
        .iter()
        .filter_map(|tab| tab.layout.as_ref())
        .map(count_surfaces)
        .sum()
}

const V2_FIXTURE: &str = r#"{
    "version": 2,
    "active_workspace": 1,
    "workspaces": [
        {
            "title": "paneflow",
            "cwd": "/home/user/dev/paneflow",
            "tabs": [
                {
                    "title": "agents",
                    "title_source": "user",
                    "worktree": "/home/user/.paneflow/worktrees/paneflow/feat-x",
                    "layout": {
                        "type": "split",
                        "direction": "horizontal",
                        "ratios": [0.6, 0.4],
                        "children": [
                            { "type": "pane", "surfaces": [
                                { "surface_type": "terminal", "name": "claude", "cwd": "/home/user/dev/paneflow", "command": "claude --resume abc", "agent": "claude_code", "focus": true }
                            ] },
                            { "type": "pane", "surfaces": [
                                { "surface_type": "markdown", "path": "/home/user/dev/paneflow/README.md" },
                                { "surface_type": "terminal", "name": "zsh", "cwd": "/home/user/dev/paneflow/web" }
                            ] }
                        ]
                    }
                },
                { "title": "notes", "layout": { "type": "pane", "surfaces": [ { "surface_type": "terminal" } ] } }
            ],
            "active_tab": 1
        },
        { "title": "scratch", "cwd": "/tmp", "tabs": [ {} ] }
    ],
    "detached_panes": [
        { "location": { "mode": "cli", "workspace": 0, "tab": 0, "leaf": 1 }, "layout_leaf_count": 2, "x": 10, "y": 20, "width": 800, "height": 600 }
    ]
}"#;

fn terminal_sessions(node: &LayoutNode) -> Vec<Option<SessionId>> {
    match node {
        LayoutNode::Pane { surfaces } => surfaces
            .iter()
            .filter(|surface| surface.is_terminal())
            .map(|surface| surface.session.clone())
            .collect(),
        LayoutNode::Split { children, .. } => children.iter().flat_map(terminal_sessions).collect(),
    }
}

#[test]
fn test_migrate_v2_assigns_durable_identities_and_keeps_the_layout() {
    let mut state: SessionState = serde_json::from_str(V2_FIXTURE).unwrap();
    assert_eq!(state.version, SESSION_SCHEMA_VERSION_V2);
    let before = state.clone();

    migrate_session_v2(&mut state);

    assert_eq!(state.version, SESSION_SCHEMA_VERSION);
    assert_eq!(state.active_workspace, before.active_workspace);
    assert_eq!(state.detached_panes, before.detached_panes);
    assert_eq!(state.workspaces.len(), before.workspaces.len());
    let mut workspace_ids = std::collections::HashSet::new();
    for (migrated, original) in state.workspaces.iter().zip(&before.workspaces) {
        let id = migrated
            .id
            .clone()
            .expect("every workspace gets a durable id");
        assert!(workspace_ids.insert(id), "workspace ids are unique");
        assert_eq!(migrated.title, original.title);
        assert_eq!(migrated.cwd, original.cwd);
        assert_eq!(migrated.active_tab, original.active_tab);
        assert_eq!(migrated.tabs.len(), original.tabs.len());
        for (tab, original_tab) in migrated.tabs.iter().zip(&original.tabs) {
            assert_eq!(tab.title, original_tab.title);
            assert_eq!(tab.title_source, original_tab.title_source);
            assert_eq!(tab.worktree, original_tab.worktree);
            let (Some(layout), Some(original_layout)) = (&tab.layout, &original_tab.layout) else {
                assert_eq!(tab.layout, original_tab.layout);
                continue;
            };
            assert_eq!(layout.leaf_count(), original_layout.leaf_count());
            assert_eq!(layout.resolved_ratios(), original_layout.resolved_ratios());
        }
    }

    let first_tab = state.workspaces[0].tabs[0].layout.as_ref().unwrap();
    let sessions = terminal_sessions(first_tab);
    assert_eq!(sessions.len(), 2, "two terminal surfaces in the first tab");
    assert!(sessions.iter().all(Option::is_some));
    assert_ne!(sessions[0], sessions[1], "session ids are unique");
    let LayoutNode::Split { children, .. } = first_tab else {
        panic!("expected a split");
    };
    let LayoutNode::Pane { surfaces } = &children[0] else {
        panic!("expected a pane");
    };
    assert_eq!(
        surfaces[0].command.as_deref(),
        Some("claude --resume abc"),
        "the recorded command is kept as metadata, never turned into a launch"
    );
    assert_eq!(surfaces[0].agent.as_deref(), Some("claude_code"));
    let LayoutNode::Pane { surfaces } = &children[1] else {
        panic!("expected a pane");
    };
    assert!(
        surfaces[0].session.is_none(),
        "a markdown surface is not a hosted terminal"
    );
    assert!(surfaces[1].session.is_some());
}

#[test]
fn test_durable_identities_are_stable_across_repeated_assignment() {
    let mut state: SessionState = serde_json::from_str(V2_FIXTURE).unwrap();
    settle_tab_names(&mut state, |_| false);
    assert_eq!(state.workspaces[0].tabs[0].name.as_deref(), Some("agents"));
    let first = assign_durable_identities(&mut state);
    assert_eq!(first.workspaces, 2);
    assert_eq!(first.sessions, 3);
    let snapshot = state.clone();

    let second = assign_durable_identities(&mut state);
    assert!(second.is_empty(), "a second pass changes nothing");
    assert_eq!(state, snapshot);

    let written = serde_json::to_string(&state).unwrap();
    let back: SessionState = serde_json::from_str(&written).unwrap();
    assert_eq!(back, snapshot, "identities round-trip through session.json");
}

#[test]
fn test_repair_keeps_a_terminal_without_session_as_a_new_terminal() {
    let shared = SessionId::new();
    let mut state: SessionState = serde_json::from_str(V2_FIXTURE).unwrap();
    for tab in &mut state.workspaces[0].tabs {
        if let Some(LayoutNode::Pane { surfaces }) = &mut tab.layout {
            surfaces[0].session = Some(shared.clone());
        }
    }
    let LayoutNode::Split { children, .. } = state.workspaces[0].tabs[0].layout.as_mut().unwrap()
    else {
        panic!("expected a split");
    };
    let LayoutNode::Pane { surfaces } = &mut children[0] else {
        panic!("expected a pane");
    };
    surfaces[0].session = Some(shared.clone());

    let repaired = repair_durable_identities(&mut state);

    assert_eq!(repaired.workspaces, 2);
    assert_eq!(
        repaired.sessions, 1,
        "only the duplicated reference is reassigned"
    );
    let sessions: Vec<Option<SessionId>> = state.workspaces[0]
        .tabs
        .iter()
        .filter_map(|tab| tab.layout.as_ref())
        .flat_map(terminal_sessions)
        .collect();
    assert_eq!(sessions.len(), 3);
    assert_eq!(
        sessions
            .iter()
            .filter(|id| **id == Some(shared.clone()))
            .count(),
        1
    );
    assert_eq!(
        sessions.iter().filter(|id| id.is_none()).count(),
        1,
        "a terminal saved without a session reopens as a new terminal"
    );
}

#[test]
fn repair_deduplicates_an_inventory_session_against_a_placed_terminal() {
    let session = SessionId::new();
    let terminal = SurfaceDefinition {
        session: Some(session.clone()),
        ..SurfaceDefinition::default()
    };
    let mut detached = make_workspace("detached", "/work/detached", Vec::new());
    detached.detached = vec![DetachedPaneInventoryEntry {
        pane: 10,
        surface_ids: vec![11, 12],
        surfaces: vec![terminal.clone(), SurfaceDefinition::default()],
    }];
    let placed = make_workspace(
        "placed",
        "/work/placed",
        vec![TabSession::with_layout(LayoutNode::Pane {
            surfaces: vec![terminal],
        })],
    );
    let mut state: SessionState =
        serde_json::from_str(r#"{"version":3,"active_workspace":0,"workspaces":[]}"#).unwrap();
    state.workspaces = vec![detached, placed];

    assert_eq!(repair_durable_identities(&mut state).sessions, 1);
    let saved = serde_json::to_string(&state).unwrap();
    let mut restored: SessionState = serde_json::from_str(&saved).unwrap();
    assert!(repair_durable_identities(&mut restored).is_empty());
    let surfaces = &restored.workspaces[0].detached[0].surfaces;
    assert!(surfaces[0].session.is_some());
    assert_ne!(surfaces[0].session.as_ref(), Some(&session));
    assert!(surfaces[1].session.is_none());
    assert_eq!(
        terminal_sessions(restored.workspaces[1].tabs[0].layout.as_ref().unwrap()),
        [Some(session)]
    );
}

#[test]
fn test_a_duplicated_session_reference_is_reassigned_not_shared() {
    let shared = SessionId::new();
    let mut state: SessionState = serde_json::from_str(V2_FIXTURE).unwrap();
    for tab in &mut state.workspaces[0].tabs {
        if let Some(LayoutNode::Pane { surfaces }) = &mut tab.layout {
            surfaces[0].session = Some(shared.clone());
        }
    }
    let LayoutNode::Split { children, .. } = state.workspaces[0].tabs[0].layout.as_mut().unwrap()
    else {
        panic!("expected a split");
    };
    let LayoutNode::Pane { surfaces } = &mut children[0] else {
        panic!("expected a pane");
    };
    surfaces[0].session = Some(shared.clone());

    assign_durable_identities(&mut state);

    let mut all: Vec<SessionId> = state
        .workspaces
        .iter()
        .flat_map(|ws| ws.tabs.iter())
        .filter_map(|tab| tab.layout.as_ref())
        .flat_map(terminal_sessions)
        .flatten()
        .collect();
    assert_eq!(all.iter().filter(|id| **id == shared).count(), 1);
    let total = all.len();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), total, "no two surfaces share a session id");
}

#[test]
fn test_migrate_v1_chains_into_durable_identities() {
    let mut state: SessionState = serde_json::from_str(V1_FIXTURE).unwrap();
    migrate_session_v1(&mut state);
    assert_eq!(state.version, SESSION_SCHEMA_VERSION);
    assert!(state.workspaces[0].id.is_some());
    let missing = state.workspaces[0]
        .tabs
        .iter()
        .filter_map(|tab| tab.layout.as_ref())
        .flat_map(terminal_sessions)
        .filter(Option::is_none)
        .count();
    assert_eq!(
        missing, 0,
        "every restored terminal has a session reference"
    );
}

#[test]
fn test_migrate_v1_preserves_surface_count() {
    let mut state: SessionState = serde_json::from_str(V1_FIXTURE).unwrap();
    assert_eq!(state.version, SESSION_SCHEMA_VERSION_V1);
    let before = count_surfaces(state.workspaces[0].legacy_layout.as_ref().unwrap());
    assert_eq!(before, 4, "fixture holds 4 surfaces across 2 panes");

    migrate_session_v1(&mut state);

    assert_eq!(state.version, SESSION_SCHEMA_VERSION);
    let ws = &state.workspaces[0];
    assert_eq!(count_workspace_surfaces(ws), before, "no surface is lost");
    assert_eq!(ws.tabs.len(), 3, "1 tree tab + 2 promoted surfaces");
    let first = ws.tabs[0].layout.as_ref().unwrap();
    assert_eq!(count_surfaces(first), 2, "one surface per pane");
    assert_eq!(first.leaf_count(), 2, "the split survives intact");
    assert_eq!(ws.tabs[1].title, "zsh");
    assert_eq!(ws.tabs[2].title, "claude");
    let kept = match first {
        LayoutNode::Split { children, .. } => match &children[0] {
            LayoutNode::Pane { surfaces } => surfaces[0].name.clone(),
            _ => panic!("expected a pane"),
        },
        _ => panic!("expected a split"),
    };
    assert_eq!(kept.as_deref(), Some("cargo-run"), "the focused one stays");
    assert_eq!(ws.expanded_paths, vec!["src".to_string()]);
    assert!(ws.legacy_layout.is_none());
    assert_eq!(ws.active_tab, 0);
}

#[test]
fn test_migrate_v1_caps_promoted_tabs() {
    let surfaces: Vec<String> = (0..64)
        .map(|i| format!(r#"{{ "surface_type": "terminal", "name": "s{i}" }}"#))
        .collect();
    let json = format!(
        r#"{{ "version": 1, "active_workspace": 0, "workspaces": [
            {{ "title": "big", "cwd": "/tmp", "layout": {{ "type": "pane", "surfaces": [{}] }} }}
        ] }}"#,
        surfaces.join(",")
    );
    let mut state: SessionState = serde_json::from_str(&json).unwrap();
    assert_eq!(
        count_surfaces(state.workspaces[0].legacy_layout.as_ref().unwrap()),
        64
    );

    migrate_session_v1(&mut state);

    let ws = &state.workspaces[0];
    assert_eq!(ws.tabs.len(), MAX_SESSION_TABS, "capped, not unbounded");
    assert_eq!(
        count_workspace_surfaces(ws),
        MAX_SESSION_TABS,
        "one surface per surviving tab"
    );
    assert_eq!(ws.tabs[1].title, "s1");
    assert_eq!(
        ws.tabs[MAX_SESSION_TABS - 1].title,
        format!("s{}", MAX_SESSION_TABS - 1)
    );
}

#[test]
fn test_migrate_v1_null_layout_becomes_default_pane() {
    let json = r#"{ "version": 1, "active_workspace": 0, "workspaces": [
        { "title": "main", "cwd": "/tmp", "layout": null }
    ] }"#;
    let mut state: SessionState = serde_json::from_str(json).unwrap();
    migrate_session_v1(&mut state);

    let ws = &state.workspaces[0];
    assert_eq!(ws.tabs.len(), 1);
    let layout = ws.tabs[0].layout.as_ref().expect("a default pane");
    assert_eq!(count_surfaces(layout), 1);
}

#[test]
fn test_the_retired_empty_workspace_key_is_ignored_on_load() {
    let without = r#"{ "version": 3, "active_workspace": 0, "workspaces": [
        { "title": "main", "cwd": "/tmp", "tabs": [
            { "title": "Terminal 1", "layout": { "type": "pane", "surfaces": [
                { "surface_type": "terminal", "name": "zsh" }
            ] } }
        ] }
    ] }"#;
    let with = without.replace(r#""cwd": "/tmp","#, r#""cwd": "/tmp", "empty": true,"#);
    assert_ne!(with, without, "the fixture carries the retired key");
    let without: SessionState = serde_json::from_str(without).unwrap();
    let with: SessionState = serde_json::from_str(&with).unwrap();
    assert_eq!(with, without);
    let value = serde_json::to_value(&with).unwrap();
    assert!(value["workspaces"][0].get("empty").is_none());
}

#[test]
fn test_migrate_v1_is_idempotent_on_v2_shape() {
    let mut state: SessionState = serde_json::from_str(V1_FIXTURE).unwrap();
    migrate_session_v1(&mut state);
    let once = state.clone();
    migrate_session_v1(&mut state);
    assert_eq!(once, state);
}

#[test]
fn test_tab_title_source_is_absent_when_the_file_predates_it() {
    let tab: TabSession = serde_json::from_str(r#"{"title": "sprint 3"}"#).unwrap();
    assert_eq!(
        tab.title_source, None,
        "the app's restore path, not this schema, decides what silence means"
    );
}

#[test]
fn test_tab_title_source_reads_an_explicit_value() {
    let prompt: TabSession =
        serde_json::from_str(r#"{"title": "wire up the parser", "title_source": "prompt"}"#)
            .unwrap();
    assert_eq!(prompt.title_source, Some(TabTitleSource::Prompt));

    let generated: TabSession =
        serde_json::from_str(r#"{"title": "Parser wiring", "title_source": "generated"}"#).unwrap();
    assert_eq!(generated.title_source, Some(TabTitleSource::Generated));

    let preset: TabSession =
        serde_json::from_str(r#"{"title": "Claude Code", "title_source": "preset"}"#).unwrap();
    assert_eq!(preset.title_source, Some(TabTitleSource::Preset));

    let user: TabSession =
        serde_json::from_str(r#"{"title": "sprint 3", "title_source": "user"}"#).unwrap();
    assert_eq!(user.title_source, Some(TabTitleSource::User));
}

#[test]
fn test_the_retired_auto_value_reads_as_user() {
    let tab: TabSession =
        serde_json::from_str(r#"{"title": "Claude Code", "title_source": "auto"}"#).unwrap();
    assert_eq!(tab.title_source, Some(TabTitleSource::User));
}

#[test]
fn test_unknown_tab_title_source_falls_back_to_user() {
    let tab: TabSession =
        serde_json::from_str(r#"{"title": "sprint 3", "title_source": "summarizer"}"#).unwrap();
    assert_eq!(tab.title_source, Some(TabTitleSource::User));
}

#[test]
fn test_a_config_with_the_retired_tab_auto_naming_key_still_loads() {
    let config: PaneFlowConfig =
        serde_json::from_str(r#"{"automation": {"tab_auto_naming": true}}"#).unwrap();
    assert_eq!(config, PaneFlowConfig::default());
}

#[test]
fn test_a_tab_built_in_process_has_no_name() {
    let tab = TabSession::with_layout(LayoutNode::Pane {
        surfaces: vec![make_surface("/home/user/project")],
    });
    assert_eq!(tab.name, None);
    assert_eq!(tab.title_source, None);
    assert_eq!(TabSession::empty().title, "");
}

fn plain_tab(name: Option<&str>, worktree: Option<&str>) -> TabSession {
    TabSession {
        layout_ids: None,
        name: name.map(str::to_string),
        title: name.unwrap_or_default().to_string(),
        title_source: None,
        layout: None,
        worktree: worktree.map(str::to_string),
        worktree_raw: None,
        muted: false,
        pull_request: None,
        dock: None,
    }
}

#[test]
fn test_a_tab_name_survives_a_roundtrip_and_no_provenance_is_written() {
    let state = SessionState {
        next_layout_id: None,
        layout_revision: None,
        version: SESSION_SCHEMA_VERSION,
        active_workspace: 0,
        workspaces: vec![make_workspace(
            "main",
            "/home/user/project",
            vec![
                plain_tab(Some("sprint 3"), None),
                plain_tab(None, Some("/home/user/project.worktrees/parser")),
            ],
        )],
        detached_panes: Vec::new(),
        active_space: None,
    };
    let json = serde_json::to_string(&state).unwrap();
    assert!(!json.contains("title_source"), "{json}");
    assert!(json.contains(r#""name":"sprint 3""#), "{json}");
    assert!(
        json.contains(r#""title":"sprint 3""#),
        "an older Paneflow still reads the name as its title: {json}"
    );
    let back: SessionState = serde_json::from_str(&json).unwrap();
    assert_eq!(back, state);
}

#[test]
fn test_migrate_v1_states_no_provenance_for_promoted_titles() {
    let mut state: SessionState = serde_json::from_str(V1_FIXTURE).unwrap();
    migrate_session_v1(&mut state);

    let ws = &state.workspaces[0];
    assert_eq!(ws.tabs[0].title, "", "the inherited tree is an unnamed tab");
    assert_eq!(ws.tabs[1].title_source, None);
}

fn settled(json: &str) -> Option<String> {
    let mut tab: TabSession = serde_json::from_str(json).unwrap();
    tab.settle_name(|title| title == "Claude Code");
    assert_eq!(tab.title_source, None, "the provenance is consumed");
    assert_eq!(tab.title, tab.name.clone().unwrap_or_default());
    tab.name
}

#[test]
fn test_only_a_user_title_or_an_unknown_source_becomes_a_name() {
    assert_eq!(
        settled(r#"{"title": "review", "title_source": "user"}"#).as_deref(),
        Some("review")
    );
    assert_eq!(
        settled(r#"{"title": "sprint 4", "title_source": "summarizer"}"#).as_deref(),
        Some("sprint 4")
    );
    for source in ["preset", "prompt", "generated", "summarized", "process"] {
        assert_eq!(
            settled(&format!(
                r#"{{"title": "Worktree deflake", "title_source": "{source}"}}"#
            )),
            None,
            "{source} was written by Paneflow"
        );
    }
}

#[test]
fn test_a_legacy_title_without_a_source_is_inferred() {
    assert_eq!(
        settled(r#"{"title": "sprint 3"}"#).as_deref(),
        Some("sprint 3")
    );
    for app_written in ["", "  ", "New pane", "New tab", "Terminal", "Claude Code"] {
        assert_eq!(
            settled(&format!(r#"{{"title": "{app_written}"}}"#)),
            None,
            "{app_written:?} is a label Paneflow writes"
        );
    }
}

#[test]
fn test_an_explicit_name_wins_and_is_trimmed() {
    assert_eq!(
        settled(r#"{"name": "  api  ", "title": "old", "title_source": "prompt"}"#).as_deref(),
        Some("api")
    );
    assert_eq!(settled(r#"{"name": "   ", "title": ""}"#), None);
}

#[test]
fn test_settling_a_session_reads_its_workspace_custom_buttons() {
    let mut state: SessionState = serde_json::from_str(
        r#"{"version": 3, "active_workspace": 0, "workspaces": [
            {"title": "a", "cwd": "", "tabs": [{"title": "Run dev server"}, {"title": "Codex"}], "active_tab": 0,
             "custom_buttons": [{"id": "b1", "name": "Run dev server", "icon": "i.svg", "command": "bun dev"}]},
            {"title": "b", "cwd": "", "tabs": [{"title": "Run dev server"}], "active_tab": 0}
        ]}"#,
    )
    .unwrap();
    settle_tab_names(&mut state, |title| title == "Codex");
    let names: Vec<Vec<Option<String>>> = state
        .workspaces
        .iter()
        .map(|ws| ws.tabs.iter().map(|tab| tab.name.clone()).collect())
        .collect();
    assert_eq!(
        names,
        [vec![None, None], vec![Some("Run dev server".to_string())]]
    );
}

#[test]
fn detached_windows_survive_restart_and_older_sessions_remain_docked() {
    let mut state: SessionState =
        serde_json::from_str(r#"{"version":2,"active_workspace":0,"workspaces":[]}"#).unwrap();
    assert!(state.detached_panes.is_empty());
    assert!(!serde_json::to_string(&state)
        .unwrap()
        .contains("detached_panes"));
    state.detached_panes = vec![DetachedPaneSession {
        pane: None,
        layout_leaf_count: Some(4),
        location: DetachedPaneLocation {
            workspace: 1,
            tab: 2,
            leaf: 3,
        },
        x: -900.0,
        y: 50.0,
        width: 800.0,
        height: 600.0,
    }];
    let json = serde_json::to_string(&state).unwrap();
    assert!(json.contains(r#""location":{"mode":"cli","workspace":1,"tab":2,"leaf":3}"#));
    let restored: SessionState = serde_json::from_str(&json).unwrap();
    assert_eq!(state, restored);
    assert!(restored
        .detached_panes
        .iter()
        .all(DetachedPaneSession::has_valid_bounds));
    let mut invalid = restored.detached_panes[0].clone();
    invalid.width = 0.0;
    assert!(!invalid.has_valid_bounds());
    invalid.width = f32::INFINITY;
    assert!(!invalid.has_valid_bounds());
}

#[test]
fn a_detached_window_saved_by_a_retired_view_is_dropped_without_losing_the_session() {
    let restored: SessionState = serde_json::from_str(
        r#"{"version":2,"active_workspace":0,"workspaces":[{"title":"main","cwd":"/tmp","tabs":[{}]}],
            "detached_panes":[
                {"location":{"mode":"review","leaf":1},"review_subject":{"repo_root":"/repo","worktree":"/repo"},"x":0,"y":0,"width":800,"height":600},
                {"location":{"mode":"cli","workspace":0,"tab":0,"leaf":0},"layout_leaf_count":1,"x":10,"y":20,"width":800,"height":600}
            ]}"#,
    )
    .unwrap();
    assert_eq!(restored.workspaces.len(), 1);
    assert_eq!(restored.detached_panes.len(), 1);
    assert_eq!(
        restored.detached_panes[0].location,
        DetachedPaneLocation {
            workspace: 0,
            tab: 0,
            leaf: 0,
        }
    );
}

const PRE_AGENT_SESSION_FIXTURE: &str = r#"{
    "version": 2,
    "active_workspace": 0,
    "workspaces": [
        {
            "title": "paneflow",
            "cwd": "/home/user/dev/paneflow",
            "tabs": [
                {
                    "title": "claude",
                    "layout": {
                        "type": "pane",
                        "surfaces": [
                            { "surface_type": "terminal", "name": "claude", "cwd": "/home/user/dev/paneflow", "command": null, "env": null, "focus": true, "agent": "claude_code", "session": "6f1c2a8e-58b4-4c1e-9f0c-7a2d3b4c5d6e" }
                        ]
                    }
                }
            ]
        }
    ]
}"#;

fn first_surface(state: &SessionState) -> &SurfaceDefinition {
    match state.workspaces[0].tabs[0].layout.as_ref().expect("layout") {
        LayoutNode::Pane { surfaces } => &surfaces[0],
        LayoutNode::Split { .. } => panic!("fixture is a single pane"),
    }
}

#[test]
fn a_session_json_written_before_agent_session_restores_exactly_as_before() {
    let restored: SessionState = serde_json::from_str(PRE_AGENT_SESSION_FIXTURE).unwrap();
    let surface = first_surface(&restored);
    assert_eq!(surface.agent_session, None);
    assert_eq!(
        surface,
        &SurfaceDefinition {
            surface_type: Some("terminal".to_string()),
            name: Some("claude".to_string()),
            cwd: Some("/home/user/dev/paneflow".to_string()),
            focus: Some(true),
            agent: Some("claude_code".to_string()),
            session: Some(
                SessionId::parse("6f1c2a8e-58b4-4c1e-9f0c-7a2d3b4c5d6e").expect("session uuid")
            ),
            ..Default::default()
        }
    );
    let written = serde_json::to_string(&restored).unwrap();
    assert!(!written.contains("agent_session"));
}

#[test]
fn an_agent_session_round_trips_and_an_older_reader_ignores_it() {
    let surface = SurfaceDefinition {
        agent_session: Some(AgentSessionRef {
            runtime: "com.openai.codex".to_string(),
            id: "01a0f952-1fa0-7e91-a35c-899b9dbfe97e".to_string(),
            cwd: Some("/home/user/dev/paneflow".to_string()),
        }),
        ..Default::default()
    };
    let json = serde_json::to_value(&surface).unwrap();
    assert_eq!(
        json["agent_session"],
        serde_json::json!({
            "runtime": "com.openai.codex",
            "id": "01a0f952-1fa0-7e91-a35c-899b9dbfe97e",
            "cwd": "/home/user/dev/paneflow"
        })
    );
    assert_eq!(
        serde_json::from_value::<SurfaceDefinition>(json.clone()).unwrap(),
        surface
    );
    let mut from_the_future = json;
    from_the_future["agent_session_v2"] = serde_json::json!({ "unknown": true });
    assert!(serde_json::from_value::<SurfaceDefinition>(from_the_future).is_ok());
}

const WORK_SPACE: &str = "550e8400-e29b-41d4-a716-446655440001";
const HOME_SPACE: &str = "550e8400-e29b-41d4-a716-446655440002";

#[test]
fn space_membership_and_the_active_space_round_trip_as_additive_fields() {
    let work = SpaceId::parse(WORK_SPACE).unwrap();
    let home = SpaceId::parse(HOME_SPACE).unwrap();
    let mut workspaces = vec![
        make_workspace("api", "/work/api", vec![]),
        make_workspace("blog", "/home/blog", vec![]),
        make_workspace("scratch", "/tmp", vec![]),
    ];
    workspaces[0].space = Some(work.clone());
    workspaces[1].space = Some(home);
    let state = SessionState {
        next_layout_id: None,
        layout_revision: None,
        version: SESSION_SCHEMA_VERSION,
        active_workspace: 0,
        workspaces,
        detached_panes: Vec::new(),
        active_space: Some(work),
    };

    let json = serde_json::to_value(&state).unwrap();
    assert_eq!(json["version"], 3);
    assert_eq!(json["active_space"], WORK_SPACE);
    assert_eq!(json["workspaces"][0]["space"], WORK_SPACE);
    assert_eq!(json["workspaces"][1]["space"], HOME_SPACE);
    assert!(json["workspaces"][2].get("space").is_none());
    let restored: SessionState = serde_json::from_value(json).unwrap();
    assert_eq!(restored, state);
}

#[test]
fn a_session_written_before_spaces_loads_every_workspace_in_the_default_space() {
    let json = r#"{"version": 3, "active_workspace": 1, "workspaces": [
        {"title": "a", "cwd": "/a"}, {"title": "b", "cwd": "/b"}
    ]}"#;
    let restored: SessionState = serde_json::from_str(json).unwrap();
    assert_eq!(restored.active_space, None);
    assert!(restored.workspaces.iter().all(|ws| ws.space.is_none()));
}

#[test]
fn a_malformed_space_reference_is_dropped_instead_of_failing_the_session() {
    let json = r#"{"version": 3, "active_workspace": 0, "active_space": 7, "workspaces": [
        {"title": "a", "cwd": "/a", "space": "not-a-uuid"}
    ]}"#;
    let restored: SessionState = serde_json::from_str(json).unwrap();
    assert_eq!(restored.active_space, None);
    assert_eq!(restored.workspaces[0].space, None);
}

#[test]
fn the_previous_version_reads_a_session_that_carries_spaces() {
    #[derive(serde::Deserialize)]
    struct PreviousWorkspaceSession {
        title: String,
    }
    #[derive(serde::Deserialize)]
    struct PreviousSessionState {
        version: u32,
        active_workspace: usize,
        workspaces: Vec<PreviousWorkspaceSession>,
    }
    let mut workspace = make_workspace("api", "/work/api", vec![]);
    workspace.space = Some(SpaceId::parse(WORK_SPACE).unwrap());
    let state = SessionState {
        next_layout_id: None,
        layout_revision: None,
        version: SESSION_SCHEMA_VERSION,
        active_workspace: 0,
        workspaces: vec![workspace],
        detached_panes: Vec::new(),
        active_space: Some(SpaceId::parse(HOME_SPACE).unwrap()),
    };
    let written = serde_json::to_string(&state).unwrap();
    assert!(written.contains("\"space\"") && written.contains("\"active_space\""));

    let previous: PreviousSessionState = serde_json::from_str(&written).unwrap();
    assert_eq!(previous.version, SESSION_SCHEMA_VERSION);
    assert_eq!(previous.active_workspace, 0);
    assert_eq!(previous.workspaces[0].title, "api");
}

#[test]
fn a_dock_session_round_trips_its_tabs_and_an_older_session_has_none() {
    let tab: TabSession = serde_json::from_value(serde_json::json!({
        "title": "work",
        "dock": {
            "open": true,
            "active": 2,
            "tree": true,
            "tabs": [
                { "kind": "changes" },
                { "kind": "files" },
                { "kind": "file", "path": "src/main.rs" },
                { "kind": "diagram" }
            ]
        }
    }))
    .expect("a dock session parses");
    let dock = tab.dock.clone().expect("dock");
    assert!(dock.open);
    assert!(dock.tree);
    assert_eq!(dock.active, 2);
    assert_eq!(
        dock.tabs,
        vec![
            DockTabSession::Changes,
            DockTabSession::Files,
            DockTabSession::File {
                path: "src/main.rs".to_string()
            },
            DockTabSession::Unknown,
        ]
    );
    let reparsed: TabSession =
        serde_json::from_str(&serde_json::to_string(&tab).expect("serialize")).expect("reparse");
    assert_eq!(reparsed, tab);

    let older: TabSession =
        serde_json::from_value(serde_json::json!({ "title": "old", "layout": null }))
            .expect("an older tab parses");
    assert_eq!(older.dock, None);
    assert!(
        !serde_json::to_string(&older)
            .expect("serialize")
            .contains("dock"),
        "a tab without a dock writes no dock field"
    );
}
