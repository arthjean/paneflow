mod adopt;
mod arrange;
pub(crate) mod client;
mod effects;
mod gestures;
#[cfg(test)]
mod guard;
mod navigate;
mod project;
pub(crate) mod remote_grid;
mod select;
mod set_aside;
mod stage;
pub(crate) mod sync;

use std::collections::{BTreeMap, HashMap};
use std::panic::AssertUnwindSafe;
use std::time::Instant;

use gpui::{Context, Entity, EntityId};
use paneflow_config::schema::{SessionId, SurfaceDefinition};
use paneflow_layout::{
    Applied, Model, Op, OpError, SlotId, SplitId, SurfaceId, TabId, WorkspaceId,
};

use crate::PaneFlowApp;
use crate::layout::SplitCells;
use crate::pane::PaneSurface;
use crate::pane_group::PaneGroup;
use crate::workspace::Workspace;

pub(crate) use effects::HeldSurface;
pub(crate) use navigate::PaneMotion;

pub(crate) type Spawner =
    Box<dyn FnOnce(&mut PaneFlowApp, u64, &mut Context<PaneFlowApp>) -> PaneSurface>;

pub(crate) struct LayoutBridge {
    model: Model,
    panes: HashMap<SlotId, Entity<PaneGroup>>,
    pane_ids: HashMap<EntityId, SlotId>,
    surfaces: HashMap<SurfaceId, PaneSurface>,
    surface_ids: HashMap<EntityId, SurfaceId>,
    workspaces: HashMap<WorkspaceId, u64>,
    workspace_ids: HashMap<u64, WorkspaceId>,
    tabs: HashMap<TabId, u64>,
    tab_ids: HashMap<u64, TabId>,
    splits: HashMap<SplitId, SplitCells>,
    split_ids: HashMap<usize, SplitId>,
    resizing: Option<usize>,
    saved_revision: u64,
    save_scheduled: bool,
    staged_surfaces: HashMap<SurfaceId, Spawner>,
    staged_workspaces: HashMap<WorkspaceId, Workspace>,
    held: HashMap<SessionId, HeldSurface>,
    pub(crate) sync: sync::LayoutSync,
    remote: Option<remote_grid::RemoteGrid>,
    focus_sent: Option<SlotId>,
    focus_awaits_a_close: bool,
}

impl Default for LayoutBridge {
    fn default() -> Self {
        Self::new(Model::new())
    }
}

impl LayoutBridge {
    pub(crate) fn new(model: Model) -> Self {
        Self {
            model: model.with_ids(crate::layout_ids::source()),
            panes: HashMap::new(),
            pane_ids: HashMap::new(),
            surfaces: HashMap::new(),
            surface_ids: HashMap::new(),
            workspaces: HashMap::new(),
            workspace_ids: HashMap::new(),
            tabs: HashMap::new(),
            tab_ids: HashMap::new(),
            splits: HashMap::new(),
            split_ids: HashMap::new(),
            resizing: None,
            saved_revision: 0,
            save_scheduled: false,
            staged_surfaces: HashMap::new(),
            staged_workspaces: HashMap::new(),
            held: HashMap::new(),
            sync: sync::LayoutSync::default(),
            remote: None,
            focus_sent: None,
            focus_awaits_a_close: false,
        }
    }

    pub(crate) fn apply_recorded(&mut self, op: Op, now_ms: u64) -> Result<Applied, OpError> {
        if self.sync.is_live() {
            return Ok(self.submit(&op));
        }
        self.model.apply(op, now_ms)
    }

    pub(crate) fn submit(&mut self, op: &Op) -> Applied {
        let workspace = op_workspace(self.model.state(), op);
        self.sync.submit(op, workspace);
        self.pending_applied()
    }

    pub(crate) fn submit_ratios(&mut self, op: &Op) -> Applied {
        let workspace = op_workspace(self.model.state(), op);
        self.sync.submit_ratios(op, workspace);
        self.pending_applied()
    }

    fn pending_applied(&self) -> Applied {
        Applied {
            revision: self.model.revision(),
            events: Vec::new(),
            scopes: Vec::new(),
            effects: Vec::new(),
            focus: None,
            outcome: paneflow_layout::Outcome::default(),
        }
    }

    pub(crate) fn resync_recorded(
        &mut self,
        state: paneflow_layout::State,
    ) -> Option<Vec<paneflow_layout::Event>> {
        if self.sync.is_live() {
            for op in self.workspace_updates(&state) {
                self.submit(&op);
            }
            return Some(Vec::new());
        }
        self.model.resync(state)
    }

    fn workspace_updates(&self, wanted: &paneflow_layout::State) -> Vec<Op> {
        let held = self.model.state();
        let mut ops = Vec::new();
        for ws in &wanted.workspaces {
            let Some(current) = held.workspace(ws.id) else {
                continue;
            };
            let tabs: Vec<(TabId, paneflow_layout::TabExtras)> = ws
                .tabs
                .iter()
                .filter(|tab| {
                    current
                        .tabs
                        .iter()
                        .any(|known| known.id == tab.id && known.extras != tab.extras)
                })
                .map(|tab| (tab.id, tab.extras.clone()))
                .collect();
            let extras = paneflow_layout::WorkspaceExtras {
                legacy_layout: current.extras.legacy_layout.clone(),
                ..ws.extras.clone()
            };
            if current.space != ws.space || current.extras != extras || !tabs.is_empty() {
                ops.push(Op::UpdateWorkspace {
                    workspace: ws.id,
                    space: ws.space.clone(),
                    extras: Box::new(extras),
                    tabs,
                });
            }
            if current.title != ws.title {
                ops.push(Op::RenameWorkspace {
                    workspace: ws.id,
                    title: ws.title.clone(),
                });
            }
        }
        ops
    }

    pub(crate) fn rekey_placeholders(
        &mut self,
        placeholders: &[u64],
        ids: &BTreeMap<u64, u64>,
    ) -> Vec<(u64, u64)> {
        let mut surfaces = Vec::new();
        for placeholder in placeholders {
            let Some(id) = ids.get(placeholder).copied() else {
                continue;
            };
            if let Some(pane) = self.panes.remove(&SlotId(*placeholder)) {
                self.pane_ids.insert(pane.entity_id(), SlotId(id));
                self.panes.insert(SlotId(id), pane);
            }
            if let Some(surface) = self.surfaces.remove(&SurfaceId(*placeholder)) {
                self.surface_ids
                    .insert(surface_entity(&surface), SurfaceId(id));
                self.surfaces.insert(SurfaceId(id), surface);
                surfaces.push((*placeholder, id));
            }
            if let Some(spawner) = self.staged_surfaces.remove(&SurfaceId(*placeholder)) {
                self.staged_surfaces.insert(SurfaceId(id), spawner);
            }
            if let Some(app_tab) = self.tabs.remove(&TabId(*placeholder)) {
                self.tab_ids.insert(app_tab, TabId(id));
                self.tabs.insert(TabId(id), app_tab);
            }
            if let Some(app_ws) = self.workspaces.remove(&WorkspaceId(*placeholder)) {
                self.workspace_ids.insert(app_ws, WorkspaceId(id));
                self.workspaces.insert(WorkspaceId(id), app_ws);
            }
            if let Some(staged) = self.staged_workspaces.remove(&WorkspaceId(*placeholder)) {
                self.staged_workspaces.insert(WorkspaceId(id), staged);
            }
        }
        surfaces
    }

    pub(crate) fn drop_placeholders(&mut self, placeholders: &[u64]) {
        for placeholder in placeholders {
            if let Some(pane) = self.panes.remove(&SlotId(*placeholder)) {
                self.pane_ids.remove(&pane.entity_id());
            }
            if let Some(surface) = self.surfaces.remove(&SurfaceId(*placeholder)) {
                self.surface_ids.remove(&surface_entity(&surface));
            }
            self.staged_surfaces.remove(&SurfaceId(*placeholder));
            if let Some(app_tab) = self.tabs.remove(&TabId(*placeholder)) {
                self.tab_ids.remove(&app_tab);
            }
            if let Some(app_ws) = self.workspaces.remove(&WorkspaceId(*placeholder)) {
                self.workspace_ids.remove(&app_ws);
            }
            self.staged_workspaces.remove(&WorkspaceId(*placeholder));
        }
    }

    #[cfg(test)]
    pub(crate) fn model(&self) -> &Model {
        &self.model
    }

    pub(crate) fn ms_at(&self, at: Instant) -> u64 {
        let now = Instant::now();
        let wall = paneflow_serve::state::now_ms();
        let ahead =
            u64::try_from(at.saturating_duration_since(now).as_millis()).unwrap_or(u64::MAX);
        let behind =
            u64::try_from(now.saturating_duration_since(at).as_millis()).unwrap_or(u64::MAX);
        wall.saturating_add(ahead).saturating_sub(behind)
    }

    pub(crate) fn instant_at(&self, ms: u64) -> Instant {
        let wall = paneflow_serve::state::now_ms();
        let now = Instant::now();
        if ms >= wall {
            now + std::time::Duration::from_millis(ms - wall)
        } else {
            now.checked_sub(std::time::Duration::from_millis(wall - ms))
                .unwrap_or(now)
        }
    }

    pub(crate) fn reserve_surface(
        &mut self,
        definition: SurfaceDefinition,
        spawner: Spawner,
    ) -> paneflow_layout::NewSurface {
        let surface = self.model.reserve_surface(definition);
        self.staged_surfaces.insert(surface.id, spawner);
        surface
    }

    pub(crate) fn reserve_pane(
        &mut self,
        definition: SurfaceDefinition,
        spawner: Spawner,
    ) -> paneflow_layout::NewPane {
        let surface = self.reserve_surface(definition, spawner);
        paneflow_layout::NewPane {
            id: SlotId(self.model.reserve()),
            surfaces: vec![surface],
            active: 0,
        }
    }

    pub(crate) fn stage_workspace(&mut self, id: WorkspaceId, workspace: Workspace) {
        self.workspace_ids.insert(workspace.id, id);
        self.workspaces.insert(id, workspace.id);
        self.staged_workspaces.insert(id, workspace);
    }

    pub(crate) fn pane_id(&self, pane: &Entity<PaneGroup>) -> Option<SlotId> {
        self.pane_ids.get(&pane.entity_id()).copied()
    }

    pub(crate) fn pane(&self, id: SlotId) -> Option<Entity<PaneGroup>> {
        self.panes.get(&id).cloned()
    }

    pub(crate) fn focused_pane_of_tab_holding(
        &self,
        member: &Entity<PaneGroup>,
    ) -> Option<EntityId> {
        let member = self.pane_id(member)?;
        let state = self.state_of(member.0);
        let (ws, tab) = state.find_slot(member)?;
        let focused = state.workspaces.get(ws)?.tabs.get(tab)?.focused?;
        self.panes.get(&focused).map(Entity::entity_id)
    }

    pub(crate) fn focused_pane_of_app_tab(&self, app_tab: u64) -> Option<EntityId> {
        let tab = self.tab_id(app_tab)?;
        let state = self.state_of(tab.0);
        let (ws, tab) = state.find_tab(tab)?;
        let focused = state.workspaces.get(ws)?.tabs.get(tab)?.focused?;
        self.panes.get(&focused).map(Entity::entity_id)
    }

    pub(crate) fn surface_id_of(&self, entity: EntityId) -> Option<SurfaceId> {
        self.surface_ids.get(&entity).copied()
    }

    pub(crate) fn surface(&self, id: SurfaceId) -> Option<PaneSurface> {
        self.surfaces.get(&id).cloned()
    }

    pub(crate) fn terminal_exit_policy(
        &self,
        entity: EntityId,
    ) -> paneflow_config::schema::TerminalExitPolicy {
        self.surface_id_of(entity)
            .and_then(|surface| self.state_of(surface.0).surface(surface))
            .and_then(|surface| surface.definition.terminal_exit_policy())
            .unwrap_or_default()
    }

    pub(crate) fn detached_sessions(
        &self,
    ) -> impl Iterator<Item = &paneflow_config::schema::SessionId> {
        self.model
            .state()
            .workspaces
            .iter()
            .flat_map(|workspace| &workspace.detached)
            .filter_map(paneflow_layout::Surface::session)
    }

    pub(crate) fn holds_detached(&self, session: &paneflow_config::schema::SessionId) -> bool {
        self.detached_sessions().any(|held| held == session)
    }

    pub(crate) fn detached_in(&self, app_id: u64) -> Option<&[paneflow_layout::Surface]> {
        let workspace = self.model.state().workspace(self.workspace_id(app_id)?)?;
        Some(&workspace.detached)
    }

    pub(crate) fn workspace_detaching(&self, surface: SurfaceId) -> Option<WorkspaceId> {
        self.model
            .state()
            .workspaces
            .iter()
            .find(|ws| ws.detached.iter().any(|held| held.id == surface))
            .map(|ws| ws.id)
    }

    pub(crate) fn workspace_id(&self, app_id: u64) -> Option<WorkspaceId> {
        self.workspace_ids.get(&app_id).copied()
    }

    pub(crate) fn app_workspace_id(&self, id: WorkspaceId) -> Option<u64> {
        self.workspaces.get(&id).copied()
    }

    pub(crate) fn tab_id(&self, app_id: u64) -> Option<TabId> {
        self.tab_ids.get(&app_id).copied()
    }

    pub(crate) fn app_tab_id(&self, id: TabId) -> Option<u64> {
        self.tabs.get(&id).copied()
    }

    fn register_pane(&mut self, id: SlotId, pane: Entity<PaneGroup>) {
        self.pane_ids.insert(pane.entity_id(), id);
        self.panes.insert(id, pane);
    }

    fn register_surface(&mut self, id: SurfaceId, surface: PaneSurface) {
        self.surface_ids.insert(surface_entity(&surface), id);
        self.surfaces.insert(id, surface);
    }

    fn prune(&mut self) {
        let state = self.model.state();
        let mut panes = std::collections::HashSet::new();
        let mut surfaces = std::collections::HashSet::new();
        let mut splits = std::collections::HashSet::new();
        let mut tabs = std::collections::HashSet::new();
        let mut workspaces = std::collections::HashSet::new();
        for ws in &state.workspaces {
            workspaces.insert(ws.id);
            for tab in &ws.tabs {
                tabs.insert(tab.id);
                splits.extend(tab.roots().flat_map(paneflow_layout::Node::split_ids));
                for slot in tab.slots() {
                    panes.insert(slot.id);
                    surfaces.extend(slot.surfaces().map(|surface| surface.id));
                }
            }
        }
        if let Some(grid) = &self.remote {
            grid.keep_ids(&mut panes, &mut surfaces, &mut splits);
            for ws in &grid.model.state().workspaces {
                workspaces.insert(ws.id);
                tabs.extend(ws.tabs.iter().map(|tab| tab.id));
            }
        }
        let waiting = self.sync.placeholders_in_flight();
        panes.extend(waiting.iter().map(|id| SlotId(*id)));
        surfaces.extend(waiting.iter().map(|id| SurfaceId(*id)));
        tabs.extend(waiting.iter().map(|id| TabId(*id)));
        workspaces.extend(waiting.iter().map(|id| WorkspaceId(*id)));
        self.panes.retain(|id, _| panes.contains(id));
        self.pane_ids.retain(|_, id| panes.contains(id));
        self.surfaces.retain(|id, _| surfaces.contains(id));
        self.surface_ids.retain(|_, id| surfaces.contains(id));
        self.splits.retain(|id, _| splits.contains(id));
        self.split_ids.retain(|_, id| splits.contains(id));
        self.tabs.retain(|id, _| tabs.contains(id));
        self.tab_ids.retain(|_, id| tabs.contains(id));
        self.workspaces.retain(|id, _| workspaces.contains(id));
        self.workspace_ids.retain(|_, id| workspaces.contains(id));
        self.staged_surfaces.retain(|id, _| {
            waiting.contains(&id.0) || surfaces.contains(id) && self.sync.is_live()
        });
        self.staged_workspaces
            .retain(|id, _| waiting.contains(&id.0));
    }
}

fn name_sessions(value: &mut serde_json::Value, sessions: &HashMap<u64, SessionId>) {
    match value {
        serde_json::Value::Object(object) => {
            let named = object
                .get("id")
                .and_then(serde_json::Value::as_u64)
                .and_then(|id| sessions.get(&id));
            if let Some(session) = named
                && let Some(definition) = object
                    .get_mut("definition")
                    .and_then(serde_json::Value::as_object_mut)
            {
                definition.insert(
                    "session".to_string(),
                    serde_json::Value::String(session.to_string()),
                );
            }
            for child in object.values_mut() {
                name_sessions(child, sessions);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                name_sessions(item, sessions);
            }
        }
        _ => {}
    }
}

fn op_workspace(state: &paneflow_layout::State, op: &Op) -> Option<u64> {
    let encoded = serde_json::to_value(op).ok()?;
    let named = [
        "workspace",
        "tab",
        "pane",
        "target",
        "surface",
        "split",
        "a",
        "layer",
    ]
    .iter()
    .filter_map(|key| encoded[*key].as_u64());
    for id in named {
        let found = state
            .workspace(WorkspaceId(id))
            .map(|ws| ws.id)
            .or_else(|| {
                state
                    .find_tab(TabId(id))
                    .map(|(ws, _)| state.workspaces[ws].id)
            })
            .or_else(|| {
                state
                    .find_slot(SlotId(id))
                    .map(|(ws, _)| state.workspaces[ws].id)
            })
            .or_else(|| {
                let tab = state.tab_of_layer(paneflow_layout::LayerId(id))?.id;
                state.find_tab(tab).map(|(ws, _)| state.workspaces[ws].id)
            })
            .or_else(|| state.workspace_of_surface(SurfaceId(id)).map(|ws| ws.id))
            .or_else(|| {
                state
                    .workspaces
                    .iter()
                    .find(|ws| {
                        ws.tabs.iter().any(|tab| {
                            tab.roots()
                                .any(|root| root.split_ids().contains(&SplitId(id)))
                        })
                    })
                    .map(|ws| ws.id)
            });
        if let Some(ws) = found {
            return Some(ws.0);
        }
    }
    state
        .workspaces
        .get(state.active_workspace)
        .map(|ws| ws.id.0)
}

pub(crate) fn shown_from_another_host(
    pane: &Entity<PaneGroup>,
    cx: &gpui::App,
) -> Option<paneflow_config::schema::SessionId> {
    let terminal = &pane.read(cx).active_terminal_opt()?.read(cx).terminal;
    terminal
        .on_another_host
        .then(|| terminal.session_id.clone())
}

pub(crate) fn subscribed_terminal(
    view: Entity<crate::terminal::TerminalView>,
    cx: &mut Context<PaneFlowApp>,
) -> PaneSurface {
    cx.subscribe(&view, PaneFlowApp::handle_terminal_event)
        .detach();
    PaneSurface::Terminal(view)
}

pub(crate) fn surface_entity(surface: &PaneSurface) -> EntityId {
    match surface {
        PaneSurface::Terminal(view) => view.entity_id(),
        PaneSurface::Markdown(view) => view.entity_id(),
        PaneSurface::Unsupported(view) => view.entity_id(),
    }
}

impl PaneFlowApp {
    pub(crate) fn apply_layout_op(
        &mut self,
        op: Op,
        cx: &mut Context<Self>,
    ) -> Result<Applied, OpError> {
        if let Some(outcome) = self.apply_at_the_remote_host(&op, cx) {
            return outcome;
        }
        let label = op.label().to_string();
        let wire = op.clone();
        self.apply_layout_with(
            &label,
            move |model, now_ms| model.apply(op, now_ms),
            Some(wire),
            cx,
        )
    }

    fn build_staged_surfaces_for(&mut self, op: &mut Op, cx: &mut Context<Self>) {
        let placeholders = op.new_ids();
        let app_ws = placeholders
            .iter()
            .find_map(|id| self.layout.staged_workspaces.get(&WorkspaceId(*id)))
            .map(|ws| ws.id)
            .or_else(|| {
                op_workspace(self.layout.model.state(), op)
                    .and_then(|ws| self.layout.workspaces.get(&WorkspaceId(ws)).copied())
            });
        let mut sessions = HashMap::new();
        for id in placeholders {
            let surface = SurfaceId(id);
            let Some(spawner) = self.layout.staged_surfaces.remove(&surface) else {
                continue;
            };
            let Some(app_ws) = app_ws else {
                continue;
            };
            let built = crate::layout_ids::assigning_surface(id, || spawner(self, app_ws, cx));
            if let PaneSurface::Terminal(view) = &built {
                sessions.insert(id, view.read(cx).terminal.session_id.clone());
            }
            self.layout.register_surface(surface, built);
        }
        if sessions.is_empty() {
            return;
        }
        let Ok(mut encoded) = serde_json::to_value(&*op) else {
            return;
        };
        name_sessions(&mut encoded, &sessions);
        if let Ok(named) = serde_json::from_value(encoded) {
            *op = named;
        }
    }

    pub(crate) fn launch_surfaces_named(&mut self, ids: &[(u64, u64)], cx: &mut Context<Self>) {
        for (_, id) in ids {
            if let Some(PaneSurface::Terminal(view)) = self.layout.surface(SurfaceId(*id)) {
                let app_ws = view.read(cx).launch_workspace_id();
                let Some(workspace) = self.layout.workspace_id(app_ws) else {
                    log::warn!("layout: surface {id} starts in no workspace of the server");
                    continue;
                };
                view.update(cx, |view, cx| view.launch_as_surface(*id, workspace, cx));
            }
        }
    }

    fn apply_layout_with(
        &mut self,
        label: &str,
        apply: impl FnOnce(&mut Model, u64) -> Result<Applied, OpError>,
        wire: Option<Op>,
        cx: &mut Context<Self>,
    ) -> Result<Applied, OpError> {
        self.adopt_layout(cx);
        if self.layout.sync.is_live() {
            let Some(mut wire) = wire else {
                return Err(OpError::Invalid);
            };
            self.build_staged_surfaces_for(&mut wire, cx);
            let applied = match wire {
                Op::SetRatios { .. } => self.layout.submit_ratios(&wire),
                _ => self.layout.submit(&wire),
            };
            if matches!(wire, Op::CloseTab { .. }) {
                self.render_layout_views(cx);
            }
            return Ok(applied);
        }
        let now_ms = self.layout.ms_at(Instant::now());
        let model = &mut self.layout.model;
        let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| apply(model, now_ms)));
        let applied = match outcome {
            Ok(Ok(applied)) => applied,
            Ok(Err(error)) => {
                self.layout.prune();
                return Err(error);
            }
            Err(_) => {
                tracing::error!(
                    op = label,
                    "layout op panicked: the window keeps its last layout"
                );
                self.layout.prune();
                return Err(OpError::Invalid);
            }
        };
        self.run_layout_effects(&applied, cx);
        self.build_staged_surfaces_the_model_spawns_no_session_for(cx);
        self.project_layout(cx);
        self.run_layout_rehomes(&applied, cx);
        if let Some(pane) = applied.focus.and_then(|id| self.layout.pane(id)) {
            self.pending_pane_focus = Some(pane);
        }
        self.layout.prune();
        self.layout_revision_changed(cx);
        cx.notify();
        Ok(applied)
    }

    fn build_staged_surfaces_the_model_spawns_no_session_for(&mut self, cx: &mut Context<Self>) {
        let staged: Vec<SurfaceId> = self
            .layout
            .staged_surfaces
            .keys()
            .copied()
            .filter(|surface| {
                self.layout
                    .model
                    .state()
                    .surface(*surface)
                    .is_some_and(|known| !known.has_session())
            })
            .collect();
        for surface in staged {
            self.spawn_layout_surface(surface, cx);
        }
    }

    pub(crate) fn dock_saved_with_the_layout(
        &self,
        tab: TabId,
    ) -> Option<paneflow_config::schema::DockSession> {
        self.layout.model.state().tab(tab)?.extras.dock.clone()
    }

    #[cfg(test)]
    pub(crate) fn layout_model_revision(&self) -> u64 {
        self.layout.model.revision()
    }

    pub(crate) fn layout_revision_changed(&mut self, cx: &mut Context<Self>) {
        if self.layout.model.revision() == self.layout.saved_revision || self.layout.save_scheduled
        {
            return;
        }
        self.layout.save_scheduled = true;
        let app = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = app.update(cx, |app, cx| {
                app.layout.save_scheduled = false;
                app.layout.saved_revision = app.layout.model.revision();
                app.save_session(cx);
            });
        });
    }

    pub(crate) fn layout_pane_id(&self, pane: &Entity<PaneGroup>) -> Option<SlotId> {
        self.layout.pane_id(pane)
    }

    #[cfg(test)]
    pub(crate) fn next_layout_id(&self) -> u64 {
        self.layout.model.next_id()
    }

    #[cfg(test)]
    pub(crate) fn workspace_layout_id(&self, ws: &Workspace) -> Option<u64> {
        self.layout.workspace_ids.get(&ws.id).map(|id| id.0)
    }

    #[cfg(test)]
    pub(crate) fn tab_layout_ids(
        &self,
        tab: &crate::workspace::Tab,
        cx: &gpui::App,
    ) -> Option<paneflow_config::schema::TabLayoutIds> {
        let id = self.layout.tab_ids.get(&tab.id)?;
        let leaves = tab
            .tiled()
            .map(crate::layout::LayoutTree::collect_leaves)
            .unwrap_or_default();
        let slots = leaves
            .iter()
            .map(|pane| self.layout.pane_id(pane).map(|id| id.0))
            .collect::<Option<Vec<u64>>>()?;
        let surfaces = leaves
            .iter()
            .map(|pane| {
                pane.read(cx)
                    .surfaces()
                    .map(|surface| {
                        self.layout
                            .surface_id_of(surface_entity(surface))
                            .map(|id| id.0)
                    })
                    .collect::<Option<Vec<u64>>>()
            })
            .collect::<Option<Vec<Vec<u64>>>>()?;
        let state = self.layout.model.state();
        let panes = surfaces
            .iter()
            .map(|surfaces| {
                surfaces
                    .iter()
                    .map(|id| Some(state.find_surface(SurfaceId(*id))?.pane.0))
                    .collect::<Option<Vec<u64>>>()
            })
            .collect::<Option<Vec<Vec<u64>>>>()?;
        Some(paneflow_config::schema::TabLayoutIds {
            tab: id.0,
            slots,
            panes,
            surfaces,
        })
    }

    #[cfg(debug_assertions)]
    pub(crate) fn markdown_surfaces(
        &self,
    ) -> impl Iterator<Item = &Entity<crate::markdown::MarkdownView>> + '_ {
        self.layout
            .surfaces
            .values()
            .filter_map(|surface| match surface {
                PaneSurface::Markdown(view) => Some(view),
                PaneSurface::Terminal(_) | PaneSurface::Unsupported(_) => None,
            })
    }

    pub(crate) fn terminal_for_surface(
        &self,
        surface_id: u64,
    ) -> Option<Entity<crate::terminal::TerminalView>> {
        let surface = SurfaceId(surface_id);
        self.layout.state_of(surface_id).find_surface(surface)?;
        match self.layout.surfaces.get(&surface)? {
            PaneSurface::Terminal(view) => Some(view.clone()),
            PaneSurface::Markdown(_) | PaneSurface::Unsupported(_) => None,
        }
    }

    pub(crate) fn locate_surface(
        &self,
        surface_id: u64,
    ) -> Option<crate::app::ipc_handler::SurfaceLocation> {
        self.terminal_for_surface(surface_id)?;
        let state = self.layout.model.state();
        let location = state.find_surface(SurfaceId(surface_id))?;
        let pane = self.layout.panes.get(&location.slot)?.clone();
        Some(crate::app::ipc_handler::SurfaceLocation {
            workspace_idx: location.workspace_index,
            pane,
        })
    }
}
