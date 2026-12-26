use std::collections::HashMap;
use std::sync::Arc;

use paneflow_api::history::SharedLayouts;
use paneflow_api::methods::availability::Availability;
use paneflow_api::methods::events::{
    ChangedAvailability, ChangedRevision, EventData, EventIds, NoData, PublishedEvent,
    ResumeRecord, TerminalResumeRecord,
};
use paneflow_api::methods::workspace::{
    ModelWorkspace, ViewBounds, ViewChild, ViewLayer, ViewNode, ViewPane, ViewSurface, ViewTab,
    WorkspaceView,
};
use paneflow_config::schema::{AgentSessionRef, SessionId};
use paneflow_layout::{Bounds, Node, Pane, SlotId, State, Tab, Workspace, WorkspaceId};
use serde_json::{Value, json};

use crate::layout_authority::surface_ids;
use crate::surface_types::Surfaces;

pub use paneflow_api::methods::events::{WORKSPACE_VIEW_CHANGED, WORKSPACES_CHANGED};
const REVISIONS_PER_MILLISECOND: u64 = 1_000;

struct Held {
    body: Value,
    revision: u64,
    structure: Arc<WorkspaceView>,
}

pub struct ViewBook {
    next: u64,
    held: HashMap<WorkspaceId, Held>,
    listed: Option<Value>,
    resumes: HashMap<u64, Option<ResumeRecord>>,
    availabilities: HashMap<u64, Availability>,
    owners: HashMap<SessionId, String>,
    layouts: SharedLayouts,
}

struct Shown<'a> {
    surfaces: &'a Surfaces,
    owners: &'a HashMap<SessionId, String>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Announced {
    pub views: Vec<(WorkspaceId, u64)>,
    pub list: bool,
    pub resumes: Vec<(WorkspaceId, u64, Option<String>, Option<ResumeRecord>)>,
    pub availabilities: Vec<(EventIds, Option<Availability>)>,
}

impl Announced {
    pub fn is_empty(&self) -> bool {
        self.views.is_empty()
            && !self.list
            && self.resumes.is_empty()
            && self.availabilities.is_empty()
    }

    pub fn events(&self) -> Vec<PublishedEvent> {
        let mut events: Vec<PublishedEvent> = self
            .resumes
            .iter()
            .map(|(workspace, surface, session, record)| {
                PublishedEvent::new(
                    EventIds {
                        workspace_id: Some(workspace.get()),
                        surface_id: Some(*surface),
                        session: session.clone(),
                        ..EventIds::default()
                    },
                    &EventData::TerminalResumeRecordChanged(TerminalResumeRecord {
                        agent_session: record.clone(),
                    }),
                )
            })
            .collect();
        events.extend(self.availabilities.iter().map(|(ids, availability)| {
            PublishedEvent::new(
                ids.clone(),
                &EventData::SurfaceAvailabilityChanged(ChangedAvailability {
                    availability: availability.clone(),
                }),
            )
        }));
        events.extend(self.views.iter().map(|(workspace, revision)| {
            PublishedEvent::new(
                EventIds {
                    workspace_id: Some(workspace.get()),
                    ..EventIds::default()
                },
                &EventData::WorkspaceViewChanged(ChangedRevision {
                    revision: *revision,
                }),
            )
        }));
        if self.list {
            events.push(PublishedEvent::new(
                EventIds::default(),
                &EventData::WorkspacesChanged(NoData {}),
            ));
        }
        events
    }
}

fn resume_record(session: &AgentSessionRef) -> ResumeRecord {
    let AgentSessionRef { runtime, id, cwd } = session;
    ResumeRecord {
        runtime: runtime.clone(),
        id: id.clone(),
        cwd: cwd.clone(),
    }
}

fn first_revision(now_ms: u64) -> u64 {
    now_ms.saturating_mul(REVISIONS_PER_MILLISECOND).max(1)
}

fn body_of(workspace: &Workspace) -> Value {
    let mut body = Value::Object(model_workspace(workspace).0);
    strip_runtime_records(&mut body);
    body
}

fn model_workspace(workspace: &Workspace) -> ModelWorkspace {
    match serde_json::to_value(workspace) {
        Ok(Value::Object(map)) => ModelWorkspace(map),
        _ => ModelWorkspace::default(),
    }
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
            held: HashMap::new(),
            listed: None,
            resumes: HashMap::new(),
            availabilities: HashMap::new(),
            owners: HashMap::new(),
            layouts: SharedLayouts::default(),
        }
    }

    pub fn layouts(&self) -> &SharedLayouts {
        &self.layouts
    }

    pub fn revision(&self, workspace: WorkspaceId) -> Option<u64> {
        self.held.get(&workspace).map(|held| held.revision)
    }

    pub fn set_owner(&mut self, session: &SessionId, owner: Option<String>) {
        match owner {
            Some(owner) => self.owners.insert(session.clone(), owner),
            None => self.owners.remove(session),
        };
    }

    pub fn owner_of(&self, session: &SessionId) -> Option<String> {
        self.owners.get(session).cloned()
    }

    pub fn view(&self, workspace: &Workspace, revision: u64, surfaces: &Surfaces) -> WorkspaceView {
        let shown = Shown {
            surfaces,
            owners: &self.owners,
        };
        WorkspaceView {
            layout: model_workspace(workspace),
            ..structure_of(workspace, revision, &shown)
        }
    }

    pub fn refresh(&mut self, state: &State, surfaces: &Surfaces) -> Announced {
        let mut announced = Announced::default();
        let mut present = std::collections::HashSet::new();
        let shown = Shown {
            surfaces,
            owners: &self.owners,
        };
        for workspace in &state.workspaces {
            present.insert(workspace.id);
            let body = body_of(workspace);
            let unchanged = self.held.get(&workspace.id).is_some_and(|held| {
                held.body == body
                    && *held.structure == structure_of(workspace, held.revision, &shown)
            });
            if !unchanged {
                let revision = self.next;
                self.next = self.next.saturating_add(1);
                let first = self
                    .held
                    .insert(
                        workspace.id,
                        Held {
                            body,
                            revision,
                            structure: Arc::new(structure_of(workspace, revision, &shown)),
                        },
                    )
                    .is_none();
                if !first || self.listed.is_some() {
                    announced.views.push((workspace.id, revision));
                }
            }
        }
        self.held.retain(|id, _| present.contains(id));
        self.layouts.advance(
            state
                .workspaces
                .iter()
                .filter_map(|workspace| self.held.get(&workspace.id))
                .map(|held| Arc::clone(&held.structure))
                .collect(),
        );
        let mut held = std::collections::HashSet::new();
        let primed = self.listed.is_some();
        for workspace in &state.workspaces {
            for surface in workspace.surfaces() {
                held.insert(surface.id.get());
                let availability =
                    surfaces.availability_of_definition(surface.id.get(), &surface.definition);
                if self.availabilities.get(&surface.id.get()) != availability.as_ref() {
                    if primed && let Some(ids) = surface_ids(state, surface.id) {
                        announced.availabilities.push((ids, availability.clone()));
                    }
                    match availability {
                        Some(availability) => {
                            self.availabilities.insert(surface.id.get(), availability);
                        }
                        None => {
                            self.availabilities.remove(&surface.id.get());
                        }
                    }
                }
                let record = surface.definition.agent_session.as_ref().map(resume_record);
                let changed = self
                    .resumes
                    .get(&surface.id.get())
                    .map_or(record.is_some(), |held| *held != record);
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
        self.resumes.retain(|id, _| held.contains(id));
        self.availabilities.retain(|id, _| held.contains(id));
        let listed = list_body(state);
        if self.listed.as_ref() != Some(&listed) {
            announced.list = self.listed.is_some();
            self.listed = Some(listed);
        }
        announced
    }
}

pub fn session_bindings(state: &State) -> HashMap<String, (u64, u64)> {
    state
        .workspaces
        .iter()
        .flat_map(|workspace| {
            workspace.surfaces().filter_map(move |surface| {
                Some((
                    surface.session()?.to_string(),
                    (workspace.id.get(), surface.id.get()),
                ))
            })
        })
        .collect()
}

const WHOLE_TAB: Bounds = Bounds {
    x: 0.0,
    y: 0.0,
    width: 1.0,
    height: 1.0,
};

fn view_bounds(bounds: Bounds) -> ViewBounds {
    ViewBounds {
        x: bounds.x,
        y: bounds.y,
        width: bounds.width,
        height: bounds.height,
    }
}

fn view_node(node: &Node, area: Bounds) -> ViewNode {
    let rect = view_bounds(area);
    match node {
        Node::Pane(pane) => ViewNode::Pane {
            slot_id: pane.slot.get(),
            pane_id: pane.id.get(),
            rect,
        },
        Node::Group(group) => ViewNode::Group {
            slot_id: group.id.get(),
            pane_ids: group.panes.iter().map(|pane| pane.id.get()).collect(),
            active_pane_id: group
                .as_slot()
                .active_pane()
                .map_or(0, |pane| pane.id.get()),
            rect,
        },
        Node::Split(split) => ViewNode::Split {
            split_id: split.id.get(),
            direction: split.direction.as_layout_str().to_string(),
            children: split
                .children
                .iter()
                .zip(split.areas(area))
                .map(|(child, area)| ViewChild {
                    ratio: child.ratio,
                    node: view_node(&child.node, area),
                })
                .collect(),
            rect,
        },
    }
}

fn view_layer(layer: &paneflow_layout::Layer) -> ViewLayer {
    ViewLayer {
        layer_id: layer.id.get(),
        bounds: view_bounds(layer.bounds),
        minimized: layer.minimized,
        root: view_node(&layer.root, layer.bounds),
    }
}

fn view_pane(pane: &Pane, shown: &Shown<'_>) -> ViewPane {
    let Shown { surfaces, owners } = shown;
    let surface = &pane.surface;
    let facts = surfaces.facts_of(surface.id.get(), &surface.definition);
    let instance = !surface.has_session() && !surfaces.is_process(surface.type_name());
    ViewPane {
        pane_id: pane.id.get(),
        slot_id: pane.slot.get(),
        surface: ViewSurface {
            surface_id: surface.id.get(),
            live: instance.then(|| surfaces.runs(surface.id.get(), &facts.type_name)),
            availability: surfaces
                .availability_of_definition(surface.id.get(), &surface.definition),
            type_name: facts.type_name,
            variant: facts.variant,
            ui: facts.ui,
            drag: facts.drag,
            drop: facts.drop,
            name: surface.definition.custom_name.clone(),
            owner: surface
                .session()
                .and_then(|session| owners.get(session))
                .cloned(),
            session: surface.session().map(ToString::to_string),
            host: surface.definition.host.clone(),
        },
    }
}

fn view_tab(tab: &Tab, given: &Shown<'_>) -> ViewTab {
    let shown = |slot: Option<SlotId>| Some(tab.slot(slot?)?.active_pane()?.id.get());
    ViewTab {
        tab_id: tab.id.get(),
        name: tab.name.clone(),
        focused_pane_id: shown(tab.focused),
        zoomed_pane_id: shown(tab.zoomed),
        zoomed_floating_pane_id: shown(tab.floating_zoomed),
        root: tab.root.as_ref().map(|root| view_node(root, WHOLE_TAB)),
        floating: tab.floating.iter().map(view_layer).collect(),
        panes: tab.panes().map(|pane| view_pane(pane, given)).collect(),
    }
}

fn structure_of(workspace: &Workspace, revision: u64, shown: &Shown<'_>) -> WorkspaceView {
    WorkspaceView {
        revision,
        workspace_id: workspace.id.get(),
        title: workspace.title.clone(),
        active_tab_id: workspace.active_tab().map(|tab| tab.id.get()),
        tabs: workspace
            .tabs
            .iter()
            .map(|tab| view_tab(tab, shown))
            .collect(),
        layout: ModelWorkspace::default(),
    }
}

#[cfg(test)]
mod tests {
    use paneflow_config::schema::SurfaceDefinition;
    use paneflow_layout::{Model, NewPane, NewSurface, NewTab, NewWorkspace, Op};

    use super::*;

    fn surfaces() -> Surfaces {
        Surfaces::with(Vec::new())
    }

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
                                id: SlotId(ids[2]),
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
        assert!(book.refresh(model.state(), &surfaces()).is_empty());
        let workspace = model.state().workspaces[0].id;
        let before = book.revision(workspace).expect("held");

        let surface = paneflow_layout::SurfaceId(
            model.state().workspaces[0].tabs[0]
                .root
                .as_ref()
                .and_then(|root| root.first_slot())
                .map(|slot| slot.panes[0].surface.id.get())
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
        let announced = book.refresh(model.state(), &surfaces());
        assert!(
            announced.views.is_empty() && !announced.list,
            "{announced:?}"
        );
        assert_eq!(announced.resumes.len(), 1, "the resume record is announced");
        assert_eq!(
            announced.events()[0].kind,
            "terminal.resume_record_changed",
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
        let announced = book.refresh(model.state(), &surfaces());
        assert_eq!(announced.views, vec![(workspace, before + 1)]);
        assert!(announced.list, "a rename changes the list");
    }

    #[test]
    fn a_detached_surface_is_in_the_view_and_raises_its_revision() {
        let mut model = model_with_one_workspace();
        let mut book = ViewBook::starting_at(10);
        book.refresh(model.state(), &surfaces());
        let workspace = model.state().workspaces[0].id;
        let before = book.revision(workspace).expect("held");
        let surface = paneflow_layout::SurfaceId(model.reserve());
        let detached = NewSurface {
            id: surface,
            definition: terminal(),
        };
        model
            .apply(
                Op::CreateDetached {
                    workspace,
                    surface: Box::new(detached),
                },
                2,
            )
            .expect("the terminal is created");
        let announced = book.refresh(model.state(), &surfaces());
        let revision = book.revision(workspace).expect("held");
        assert_eq!(announced.views, [(workspace, revision)]);
        assert!(revision > before);
        let view = book.view(&model.state().workspaces[0], revision, &surfaces());
        assert_eq!(view.layout.0["detached"][0]["id"], json!(surface.get()));
    }

    #[test]
    fn a_later_start_serves_revisions_above_an_earlier_one() {
        let model = model_with_one_workspace();
        let workspace = model.state().workspaces[0].id;
        let mut earlier = ViewBook::starting_at(1_000);
        earlier.refresh(model.state(), &surfaces());
        let mut later = ViewBook::starting_at(1_001);
        later.refresh(model.state(), &surfaces());
        assert!(later.revision(workspace) > earlier.revision(workspace));
    }
}
