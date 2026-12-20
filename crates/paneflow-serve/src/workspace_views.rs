use std::collections::HashMap;

use paneflow_api::methods::events::{EventIds, PublishedEvent, WORKSPACE_DETACHED_CHANGED};
use paneflow_api::methods::workspace::{
    DetachedInventory, ModelWorkspace, ViewChild, ViewNode, ViewPane, ViewSurface, ViewTab,
    WorkspaceView,
};
use paneflow_layout::{Node, Pane, State, SurfaceKind, Workspace, WorkspaceId};
use serde_json::{Map, Value, json};

pub use paneflow_api::methods::events::{WORKSPACE_VIEW_CHANGED, WORKSPACES_CHANGED};
const REVISIONS_PER_MILLISECOND: u64 = 1_000;

struct Held {
    body: Value,
    revision: u64,
}

pub struct ViewBook {
    next: u64,
    next_detached: u64,
    held: HashMap<WorkspaceId, Held>,
    detached: HashMap<WorkspaceId, DetachedInventory>,
    listed: Option<Value>,
    resumes: HashMap<u64, Value>,
}

pub const TERMINAL_RESUME_RECORD_CHANGED: &str = "terminal.resume_record_changed";

#[derive(Debug, Default, PartialEq)]
pub struct Announced {
    pub views: Vec<(WorkspaceId, u64)>,
    pub detached: Vec<(WorkspaceId, u64)>,
    pub list: bool,
    pub resumes: Vec<(WorkspaceId, u64, Option<String>, Value)>,
}

impl Announced {
    pub fn is_empty(&self) -> bool {
        self.views.is_empty() && self.detached.is_empty() && !self.list && self.resumes.is_empty()
    }

    pub fn events(&self) -> Vec<PublishedEvent> {
        let mut events: Vec<PublishedEvent> = self
            .resumes
            .iter()
            .map(|(workspace, surface, session, record)| {
                let mut data = Map::new();
                data.insert("agent_session".to_string(), record.clone());
                PublishedEvent {
                    kind: TERMINAL_RESUME_RECORD_CHANGED.to_string(),
                    ids: EventIds {
                        workspace_id: Some(workspace.get()),
                        surface_id: Some(*surface),
                        session: session.clone(),
                        ..EventIds::default()
                    },
                    data,
                }
            })
            .collect();
        for (kind, revisions) in [
            (WORKSPACE_VIEW_CHANGED, &self.views),
            (WORKSPACE_DETACHED_CHANGED, &self.detached),
        ] {
            events.extend(
                revisions
                    .iter()
                    .map(|(workspace, revision)| PublishedEvent {
                        kind: kind.to_string(),
                        ids: EventIds {
                            workspace_id: Some(workspace.get()),
                            ..EventIds::default()
                        },
                        data: revision_data(*revision),
                    }),
            );
        }
        if self.list {
            events.push(PublishedEvent {
                kind: WORKSPACES_CHANGED.to_string(),
                ids: EventIds::default(),
                data: Map::new(),
            });
        }
        events
    }
}

fn revision_data(revision: u64) -> Map<String, Value> {
    let mut data = Map::new();
    data.insert("revision".to_string(), json!(revision));
    data
}

fn first_revision(now_ms: u64) -> u64 {
    now_ms.saturating_mul(REVISIONS_PER_MILLISECOND).max(1)
}

fn body_of(workspace: &Workspace) -> Value {
    let mut body = Value::Object(visible_layout(workspace).0);
    strip_runtime_records(&mut body);
    body
}

fn visible_layout(workspace: &Workspace) -> ModelWorkspace {
    let Ok(Value::Object(mut map)) = serde_json::to_value(workspace) else {
        return ModelWorkspace::default();
    };
    map.remove("detached");
    ModelWorkspace(map)
}

fn strip_runtime_records(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if map.contains_key("definition")
                && let Some(Value::Object(definition)) = map.get_mut("definition")
            {
                definition.remove("agent_session");
            }
            for child in map.values_mut() {
                strip_runtime_records(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                strip_runtime_records(item);
            }
        }
        _ => {}
    }
}

fn list_body(state: &State) -> Value {
    Value::Array(
        state
            .workspaces
            .iter()
            .enumerate()
            .map(|(index, workspace)| {
                json!({
                    "id": workspace.id.get(),
                    "title": workspace.title,
                    "space": workspace.space,
                    "active": index == state.active_workspace,
                })
            })
            .collect(),
    )
}

impl ViewBook {
    pub fn starting_at(now_ms: u64) -> Self {
        Self {
            next: first_revision(now_ms),
            next_detached: first_revision(now_ms),
            held: HashMap::new(),
            detached: HashMap::new(),
            listed: None,
            resumes: HashMap::new(),
        }
    }

    pub fn revision(&self, workspace: WorkspaceId) -> Option<u64> {
        self.held.get(&workspace).map(|held| held.revision)
    }

    pub fn detached(&self, workspace: WorkspaceId) -> Option<&DetachedInventory> {
        self.detached.get(&workspace)
    }

    pub fn refresh(&mut self, state: &State) -> Announced {
        let mut announced = Announced::default();
        let mut present = std::collections::HashSet::new();
        for workspace in &state.workspaces {
            present.insert(workspace.id);
            let body = body_of(workspace);
            let unchanged = self
                .held
                .get(&workspace.id)
                .is_some_and(|held| held.body == body);
            if !unchanged {
                let revision = self.next;
                self.next = self.next.saturating_add(1);
                let first = self
                    .held
                    .insert(workspace.id, Held { body, revision })
                    .is_none();
                if !first || self.listed.is_some() {
                    announced.views.push((workspace.id, revision));
                }
            }
            let panes: Vec<_> = workspace
                .detached
                .iter()
                .map(|pane| view_pane(pane, true))
                .collect();
            let previous = self.detached.get(&workspace.id);
            if previous.is_none_or(|inventory| inventory.panes != panes) {
                let announce = self.listed.is_some() && (previous.is_some() || !panes.is_empty());
                let revision = self.next_detached;
                self.next_detached = self.next_detached.saturating_add(1);
                self.detached.insert(
                    workspace.id,
                    DetachedInventory {
                        workspace_id: workspace.id.get(),
                        revision,
                        panes,
                    },
                );
                if announce {
                    announced.detached.push((workspace.id, revision));
                }
            }
        }
        self.held.retain(|id, _| present.contains(id));
        self.detached.retain(|id, _| present.contains(id));
        let mut surfaces = std::collections::HashSet::new();
        let primed = self.listed.is_some();
        for workspace in &state.workspaces {
            for surface in workspace_surfaces(workspace) {
                surfaces.insert(surface.id.get());
                let record =
                    serde_json::to_value(&surface.definition.agent_session).unwrap_or(Value::Null);
                let changed = self
                    .resumes
                    .get(&surface.id.get())
                    .map_or(!record.is_null(), |held| *held != record);
                if changed && primed {
                    announced.resumes.push((
                        workspace.id,
                        surface.id.get(),
                        surface.session().map(ToString::to_string),
                        record.clone(),
                    ));
                }
                self.resumes.insert(surface.id.get(), record);
            }
        }
        self.resumes.retain(|id, _| surfaces.contains(id));
        let listed = list_body(state);
        if self.listed.as_ref() != Some(&listed) {
            announced.list = self.listed.is_some();
            self.listed = Some(listed);
        }
        announced
    }
}

fn workspace_surfaces(workspace: &Workspace) -> impl Iterator<Item = &paneflow_layout::Surface> {
    workspace.panes().flat_map(|pane| pane.surfaces.iter())
}

pub fn session_bindings(state: &State) -> HashMap<String, (u64, u64)> {
    state
        .workspaces
        .iter()
        .flat_map(|workspace| {
            workspace_surfaces(workspace).filter_map(move |surface| {
                Some((
                    surface.session()?.to_string(),
                    (workspace.id.get(), surface.id.get()),
                ))
            })
        })
        .collect()
}

fn view_node(node: &Node) -> ViewNode {
    match node {
        Node::Pane(pane) => ViewNode::Pane {
            pane_id: pane.id.get(),
        },
        Node::Split(split) => ViewNode::Split {
            split_id: split.id.get(),
            direction: split.direction.as_layout_str().to_string(),
            children: split
                .children
                .iter()
                .map(|child| ViewChild {
                    ratio: child.ratio,
                    node: view_node(&child.node),
                })
                .collect(),
        },
    }
}

fn view_pane(pane: &Pane, detached: bool) -> ViewPane {
    ViewPane {
        pane_id: pane.id.get(),
        active_surface_id: pane.active_surface().map(|surface| surface.id.get()),
        detached,
        surfaces: pane
            .surfaces
            .iter()
            .map(|surface| ViewSurface {
                surface_id: surface.id.get(),
                kind: match surface.kind() {
                    SurfaceKind::Terminal => "terminal",
                    SurfaceKind::Markdown => "markdown",
                }
                .to_string(),
                name: surface.definition.custom_name.clone(),
                owner: None,
                session: surface.session().map(ToString::to_string),
            })
            .collect(),
    }
}

pub fn workspace_view(workspace: &Workspace, revision: u64) -> WorkspaceView {
    let tabs = workspace
        .tabs
        .iter()
        .map(|tab| ViewTab {
            tab_id: tab.id.get(),
            name: tab.name.clone(),
            focused_pane_id: tab.focused.map(|pane| pane.get()),
            zoomed_pane_id: tab.zoomed.map(|pane| pane.get()),
            root: tab.root.as_ref().map(view_node),
            panes: tab
                .root
                .as_ref()
                .map(|root| {
                    root.panes()
                        .into_iter()
                        .map(|pane| view_pane(pane, false))
                        .collect()
                })
                .unwrap_or_default(),
        })
        .collect();
    WorkspaceView {
        revision,
        workspace_id: workspace.id.get(),
        title: workspace.title.clone(),
        active_tab_id: workspace.active_tab().map(|tab| tab.id.get()),
        tabs,
        layout: visible_layout(workspace),
    }
}

#[cfg(test)]
mod tests {
    use paneflow_config::schema::SurfaceDefinition;
    use paneflow_layout::{Model, NewPane, NewSurface, NewTab, NewWorkspace, Op};

    use super::*;

    fn terminal() -> SurfaceDefinition {
        SurfaceDefinition {
            surface_type: Some("terminal".to_string()),
            ..SurfaceDefinition::default()
        }
    }

    fn model_with_one_workspace() -> Model {
        let mut model = Model::new();
        let ids: Vec<u64> = (0..4).map(|_| model.reserve()).collect();
        model
            .apply(
                Op::CreateWorkspace {
                    workspace: NewWorkspace {
                        id: WorkspaceId(ids[0]),
                        title: "one".to_string(),
                        cwd: ".".to_string(),
                        space: None,
                        durable_id: None,
                        custom_buttons: Vec::new(),
                        managed_worktrees: Vec::new(),
                        tabs: vec![NewTab {
                            id: paneflow_layout::TabId(ids[1]),
                            name: None,
                            worktree: None,
                            root: Some(paneflow_layout::NewNode::Pane(NewPane {
                                id: paneflow_layout::PaneId(ids[2]),
                                surfaces: vec![NewSurface {
                                    id: paneflow_layout::SurfaceId(ids[3]),
                                    definition: terminal(),
                                }],
                                active: 0,
                            })),
                        }],
                        active_tab: 0,
                    },
                    select: true,
                },
                1,
            )
            .expect("the workspace is created");
        model
    }

    #[test]
    fn a_runtime_record_change_raises_no_revision_and_a_rename_raises_one() {
        let mut model = model_with_one_workspace();
        let mut book = ViewBook::starting_at(10);
        assert!(book.refresh(model.state()).is_empty());
        let workspace = model.state().workspaces[0].id;
        let before = book.revision(workspace).expect("held");

        let surface = paneflow_layout::SurfaceId(
            model.state().workspaces[0].tabs[0]
                .root
                .as_ref()
                .and_then(|root| root.first_pane())
                .map(|pane| pane.surfaces[0].id.get())
                .expect("one surface"),
        );
        let mut definition = terminal();
        definition.agent_session = Some(paneflow_config::schema::AgentSessionRef {
            runtime: "claude".to_string(),
            id: "x".to_string(),
            cwd: None,
        });
        model
            .apply(
                Op::UpdateSurface {
                    surface,
                    definition: Box::new(definition),
                },
                2,
            )
            .expect("updated");
        let announced = book.refresh(model.state());
        assert!(
            announced.views.is_empty() && !announced.list,
            "{announced:?}"
        );
        assert_eq!(announced.resumes.len(), 1, "the resume record is announced");
        assert_eq!(
            announced.events()[0].kind,
            TERMINAL_RESUME_RECORD_CHANGED,
            "as a surface event"
        );
        assert_eq!(book.revision(workspace), Some(before));

        model
            .apply(
                Op::RenameWorkspace {
                    workspace,
                    title: "two".to_string(),
                },
                3,
            )
            .expect("renamed");
        let announced = book.refresh(model.state());
        assert_eq!(announced.views, vec![(workspace, before + 1)]);
        assert!(announced.list, "a rename changes the list");
    }

    #[test]
    fn a_later_start_serves_revisions_above_an_earlier_one() {
        let model = model_with_one_workspace();
        let workspace = model.state().workspaces[0].id;
        let mut earlier = ViewBook::starting_at(1_000);
        earlier.refresh(model.state());
        let mut later = ViewBook::starting_at(1_001);
        later.refresh(model.state());
        assert!(later.revision(workspace) > earlier.revision(workspace));
    }
}
