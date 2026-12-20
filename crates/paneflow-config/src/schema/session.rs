use super::identity::{SessionId, SpaceId, WorkspaceId};
use super::layout::{default_layout_pane, LayoutNode, SurfaceDefinition};
use serde::{Deserialize, Serialize};

pub const SESSION_SCHEMA_VERSION: u32 = 3;

pub const SESSION_SCHEMA_VERSION_V2: u32 = 2;

pub const SESSION_SCHEMA_VERSION_V1: u32 = 1;

pub const MAX_SESSION_TABS: usize = 32;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionState {
    pub version: u32,
    pub active_workspace: usize,
    pub workspaces: Vec<WorkspaceSession>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_detached_panes"
    )]
    pub detached_panes: Vec<DetachedPaneSession>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_space_ref"
    )]
    pub active_space: Option<SpaceId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_layout_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_revision: Option<u64>,
}

pub const MAX_DETACHED_PANE_WINDOWS: usize = 16;

fn lenient_detached_panes<'de, D>(deserializer: D) -> Result<Vec<DetachedPaneSession>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let entries = Vec::<serde_json::Value>::deserialize(deserializer)?;
    Ok(entries
        .into_iter()
        .filter_map(|entry| serde_json::from_value(entry).ok())
        .collect())
}

fn lenient_space_ref<'de, D>(deserializer: D) -> Result<Option<SpaceId>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(
        |value| match serde_json::from_value::<SpaceId>(value.clone()) {
            Ok(space) => Some(space),
            Err(error) => {
                tracing::warn!(%value, %error, "session: ignoring a malformed space reference");
                None
            }
        },
    ))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(tag = "mode", rename = "cli")]
pub struct DetachedPaneLocation {
    pub workspace: usize,
    pub tab: usize,
    pub leaf: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DetachedPaneSession {
    pub location: DetachedPaneLocation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_leaf_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<u64>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl DetachedPaneSession {
    pub fn has_valid_bounds(&self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width > 0.0
            && self.height > 0.0
    }
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if hands the field by reference"
)]
fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabTitleSource {
    Preset,
    Prompt,
    Generated,
    Process,
    Summarized,
    User,
}

impl<'de> Deserialize<'de> for TabTitleSource {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct SourceVisitor;

        impl serde::de::Visitor<'_> for SourceVisitor {
            type Value = TabTitleSource;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a tab title provenance string")
            }

            fn visit_str<E>(self, value: &str) -> Result<TabTitleSource, E>
            where
                E: serde::de::Error,
            {
                Ok(match value {
                    "preset" => TabTitleSource::Preset,
                    "prompt" => TabTitleSource::Prompt,
                    "generated" => TabTitleSource::Generated,
                    "process" => TabTitleSource::Process,
                    "summarized" => TabTitleSource::Summarized,
                    _ => TabTitleSource::User,
                })
            }
        }

        deserializer.deserialize_str(SourceVisitor)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TabSession {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing)]
    pub title_source: Option<TabTitleSource>,
    #[serde(default)]
    pub layout: Option<LayoutNode>,
    #[serde(default)]
    pub worktree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_raw: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub muted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<PullRequestSession>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dock: Option<DockSession>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_ids: Option<TabLayoutIds>,
}

pub const LEGACY_APP_WRITTEN_TAB_TITLES: [&str; 3] = ["New pane", "New tab", "Terminal"];

impl TabSession {
    pub fn named(name: Option<String>) -> Self {
        let name = name
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty());
        Self {
            title: name.clone().unwrap_or_default(),
            name,
            ..Self::default()
        }
    }

    pub fn settle_name(&mut self, legacy_app_written: impl Fn(&str) -> bool) {
        let title = self.title.trim();
        let name = match (self.name.take(), self.title_source.take()) {
            (Some(name), _) => Some(name),
            (None, Some(TabTitleSource::User)) => Some(title.to_string()),
            (None, Some(_)) => None,
            (None, None) => {
                let app_written = title.is_empty()
                    || LEGACY_APP_WRITTEN_TAB_TITLES.contains(&title)
                    || legacy_app_written(title);
                (!app_written).then(|| title.to_string())
            }
        };
        self.name = name
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty());
        self.title = self.name.clone().unwrap_or_default();
    }
}

pub fn settle_tab_names(state: &mut SessionState, is_agent_label: impl Fn(&str) -> bool) {
    for workspace in &mut state.workspaces {
        let buttons: Vec<String> = workspace
            .custom_buttons
            .iter()
            .map(|button| button.name.trim().to_string())
            .collect();
        for tab in &mut workspace.tabs {
            tab.settle_name(|title| {
                is_agent_label(title) || buttons.iter().any(|button| button == title)
            });
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TabLayoutIds {
    pub tab: u64,
    #[serde(default)]
    pub panes: Vec<u64>,
    #[serde(default)]
    pub surfaces: Vec<Vec<u64>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DockSession {
    #[serde(default, skip_serializing_if = "is_false")]
    pub open: bool,
    #[serde(default)]
    pub tabs: Vec<DockTabSession>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub active: usize,
    #[serde(default, skip_serializing_if = "is_false")]
    pub tree: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DockTabSession {
    Changes,
    Files,
    File {
        path: String,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PullRequestSession {
    pub branch: String,
    pub number: u64,
    pub state: String,
}

impl TabSession {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn with_layout(layout: LayoutNode) -> Self {
        Self {
            name: None,
            title: String::new(),
            title_source: None,
            layout: Some(layout),
            worktree: None,
            worktree_raw: None,
            muted: false,
            pull_request: None,
            dock: None,
            layout_ids: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DetachedPaneInventoryEntry {
    pub pane: u64,
    pub surface_ids: Vec<u64>,
    pub surfaces: Vec<SurfaceDefinition>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceSession {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<WorkspaceId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_id: Option<u64>,
    pub title: String,
    pub cwd: String,
    #[serde(default)]
    pub tabs: Vec<TabSession>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub detached: Vec<DetachedPaneInventoryEntry>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub active_tab: usize,
    #[serde(rename = "layout", default, skip_serializing_if = "Option::is_none")]
    pub legacy_layout: Option<LayoutNode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_buttons: Vec<ButtonCommand>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expanded_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub managed_worktrees: Vec<ManagedWorktreeDef>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub sidebar_collapsed: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub muted: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_space_ref"
    )]
    pub space: Option<SpaceId>,
}

pub fn migrate_session_v1(state: &mut SessionState) {
    for ws in &mut state.workspaces {
        migrate_workspace_v1(ws);
    }
    state.version = SESSION_SCHEMA_VERSION_V2;
    migrate_session_v2(state);
}

pub fn migrate_session_v2(state: &mut SessionState) {
    let assigned = assign_durable_identities(state);
    tracing::info!(
        workspaces = assigned.workspaces,
        sessions = assigned.sessions,
        "session v2 migration: durable identities assigned"
    );
    state.version = SESSION_SCHEMA_VERSION;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DurableIdentityAssignment {
    pub workspaces: usize,
    pub sessions: usize,
}

impl DurableIdentityAssignment {
    pub fn is_empty(self) -> bool {
        self.workspaces == 0 && self.sessions == 0
    }
}

pub fn assign_durable_identities(state: &mut SessionState) -> DurableIdentityAssignment {
    durable_identities(state, true)
}

pub fn repair_durable_identities(state: &mut SessionState) -> DurableIdentityAssignment {
    durable_identities(state, false)
}

fn durable_identities(
    state: &mut SessionState,
    assign_missing_sessions: bool,
) -> DurableIdentityAssignment {
    let mut assigned = DurableIdentityAssignment::default();
    let mut seen_sessions = std::collections::HashSet::new();
    for ws in &mut state.workspaces {
        if ws.id.is_none() {
            ws.id = Some(WorkspaceId::new());
            assigned.workspaces += 1;
        }
        for layout in ws
            .tabs
            .iter_mut()
            .filter_map(|tab| tab.layout.as_mut())
            .chain(ws.legacy_layout.as_mut())
        {
            assign_surface_sessions(
                layout,
                assign_missing_sessions,
                &mut seen_sessions,
                &mut assigned,
            );
        }
    }
    for pane in state.workspaces.iter_mut().flat_map(|ws| &mut ws.detached) {
        assign_pane_sessions(
            &mut pane.surfaces,
            assign_missing_sessions,
            &mut seen_sessions,
            &mut assigned,
        );
    }
    assigned
}

fn assign_surface_sessions(
    node: &mut LayoutNode,
    assign_missing: bool,
    seen: &mut std::collections::HashSet<SessionId>,
    assigned: &mut DurableIdentityAssignment,
) {
    match node {
        LayoutNode::Pane { surfaces } => {
            assign_pane_sessions(surfaces, assign_missing, seen, assigned)
        }
        LayoutNode::Split { children, .. } => {
            for child in children.iter_mut() {
                assign_surface_sessions(child, assign_missing, seen, assigned);
            }
        }
    }
}

fn assign_pane_sessions(
    surfaces: &mut [SurfaceDefinition],
    assign_missing: bool,
    seen: &mut std::collections::HashSet<SessionId>,
    assigned: &mut DurableIdentityAssignment,
) {
    for surface in surfaces {
        if !surface.is_terminal() {
            surface.session = None;
            continue;
        }
        let fresh = match &surface.session {
            Some(existing) => !seen.insert(existing.clone()),
            None => assign_missing,
        };
        if fresh {
            let id = SessionId::new();
            seen.insert(id.clone());
            surface.session = Some(id);
            assigned.sessions += 1;
        }
    }
}

fn migrate_workspace_v1(ws: &mut WorkspaceSession) {
    let legacy_layout = ws.legacy_layout.take();
    if !ws.tabs.is_empty() || !ws.detached.is_empty() {
        return;
    }
    let Some(mut root) = legacy_layout else {
        ws.tabs.push(TabSession::with_layout(default_layout_pane()));
        return;
    };
    let mut promoted = Vec::new();
    demote_panes_to_focused_surface(&mut root, &mut promoted);
    ws.tabs.push(TabSession::with_layout(root));
    ws.tabs.append(&mut promoted);
    if ws.tabs.len() > MAX_SESSION_TABS {
        let dropped = ws.tabs.len() - MAX_SESSION_TABS;
        tracing::warn!(
            workspace = %ws.title,
            dropped,
            cap = MAX_SESSION_TABS,
            "session v1 migration: workspace exceeds the tab cap, surplus tabs dropped"
        );
        ws.tabs.truncate(MAX_SESSION_TABS);
    }
    ws.active_tab = 0;
}

fn demote_panes_to_focused_surface(node: &mut LayoutNode, promoted: &mut Vec<TabSession>) {
    match node {
        LayoutNode::Pane { surfaces } => {
            if surfaces.is_empty() {
                surfaces.push(SurfaceDefinition::default());
                return;
            }
            let focused = surfaces
                .iter()
                .position(|s| s.focus == Some(true))
                .unwrap_or(0);
            let mut drained: Vec<SurfaceDefinition> = std::mem::take(surfaces);
            surfaces.push(drained.remove(focused));
            for surface in drained {
                let title = surface_title(&surface);
                promoted.push(TabSession {
                    name: None,
                    title,
                    title_source: None,
                    layout: Some(LayoutNode::Pane {
                        surfaces: vec![surface],
                    }),
                    worktree: None,
                    worktree_raw: None,
                    muted: false,
                    pull_request: None,
                    dock: None,
                    layout_ids: None,
                });
            }
        }
        LayoutNode::Split { children, .. } => {
            for child in children.iter_mut() {
                demote_panes_to_focused_surface(child, promoted);
            }
        }
    }
}

fn surface_title(surface: &SurfaceDefinition) -> String {
    surface
        .custom_name
        .as_deref()
        .or(surface.name.as_deref())
        .unwrap_or_default()
        .to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ManagedWorktreeDef {
    pub path: String,
    pub repo_root: String,
    pub branch: String,
    pub teardown: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ButtonCommand {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub command: String,
}
