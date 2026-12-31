use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use gpui::{Context, Entity, Window};
use paneflow_api::methods::availability::Availability;
use paneflow_config::schema::SESSION_SCHEMA_VERSION;
use paneflow_layout::{
    Applied, Bounds, LayerId, Model, NewPane, NewSurface, Node, Op, OpError, SlotId, SplitId,
    State, Surface, SurfaceId, TabId, WorkspaceId,
};
use serde_json::Value;

use super::sync::PLACEHOLDER_FLOOR;
use super::sync::remote::{PageDrawing, RemotePage, RemoteWorkspace, Route};
use super::{LayoutBridge, gestures::terminal_definition, surface_entity};
use crate::PaneFlowApp;
use crate::app::sidebar::detached::REMOTE_NOT_CONNECTED;
use crate::layout::LayoutTree;
use crate::layout_ids::{allocate_alias, is_alias};
use crate::pane::PaneSurface;
use crate::pane_group::PaneGroup;
use crate::terminal::view::KnownHereAs;
use crate::workspace::{Tab, Workspace};

pub(crate) const LOCAL_ONLY: &str = "Available for workspaces on this machine.";

#[derive(Default)]
struct Aliases {
    here: HashMap<u64, u64>,
    there: HashMap<u64, u64>,
}

impl Aliases {
    fn of(&mut self, id: u64) -> u64 {
        *self.here.entry(id).or_insert_with(|| {
            let alias = allocate_alias();
            self.there.insert(alias, id);
            alias
        })
    }

    fn rename(&mut self, workspace: &mut paneflow_layout::Workspace) {
        workspace.id = WorkspaceId(self.of(workspace.id.0));
        workspace.extras.legacy_layout = None;
        for surface in &mut workspace.detached {
            self.rename_surface(surface);
        }
        for tab in &mut workspace.tabs {
            tab.id = TabId(self.of(tab.id.0));
            for slot in [&mut tab.focused, &mut tab.zoomed, &mut tab.floating_zoomed]
                .into_iter()
                .flatten()
                .chain(&mut tab.focus_order)
            {
                *slot = SlotId(self.of(slot.0));
            }
            for layer in &mut tab.floating {
                layer.id = LayerId(self.of(layer.id.0));
            }
            for root in tab.roots_mut() {
                self.rename_node(root);
            }
        }
    }

    fn rename_surface(&mut self, surface: &mut Surface) {
        surface.id = SurfaceId(self.of(surface.id.0));
    }

    fn rename_pane(&mut self, pane: &mut paneflow_layout::Pane) {
        pane.id = paneflow_layout::PaneId(self.of(pane.id.0));
        pane.slot = SlotId(self.of(pane.slot.0));
        self.rename_surface(&mut pane.surface);
    }

    fn rename_node(&mut self, node: &mut Node) {
        match node {
            Node::Pane(pane) => self.rename_pane(pane),
            Node::Group(group) => {
                group.id = SlotId(self.of(group.id.0));
                for pane in &mut group.panes {
                    self.rename_pane(pane);
                }
            }
            Node::Split(split) => {
                split.id = SplitId(self.of(split.id.0));
                for child in &mut split.children {
                    self.rename_node(&mut child.node);
                }
            }
        }
    }

    fn at_the_server(&self, op: &Op, mut encoded: Value) -> Option<Op> {
        let new: HashMap<u64, u64> = op
            .new_ids()
            .into_iter()
            .filter(|id| !self.there.contains_key(id))
            .zip(PLACEHOLDER_FLOOR..)
            .collect();
        let known = |id: u64| self.there.get(&id).or_else(|| new.get(&id)).copied();
        translate(&mut encoded, &known).then_some(())?;
        serde_json::from_value(encoded).ok()
    }
}

fn translate(value: &mut Value, known: &impl Fn(u64) -> Option<u64>) -> bool {
    match value {
        Value::Number(number) => match number.as_u64().filter(|id| is_alias(*id)) {
            Some(alias) => known(alias).is_some_and(|id| {
                *value = Value::from(id);
                true
            }),
            None => true,
        },
        Value::Array(items) => items.iter_mut().all(|item| translate(item, known)),
        Value::Object(fields) => fields.values_mut().all(|item| translate(item, known)),
        _ => true,
    }
}

fn names_an_alias(value: &Value) -> bool {
    match value {
        Value::Number(number) => number.as_u64().is_some_and(is_alias),
        Value::Array(items) => items.iter().any(names_an_alias),
        Value::Object(fields) => fields.values().any(names_an_alias),
        _ => false,
    }
}

pub(super) struct RemoteGrid {
    at: RemoteWorkspace,
    route: Route,
    pub(super) model: Model,
    aliases: Aliases,
    workspace: Workspace,
}

impl RemoteGrid {
    fn new(route: Route) -> Self {
        let at = route.shows();
        let mut aliases = Aliases::default();
        let id = aliases.of(at.workspace);
        Self {
            at,
            route,
            model: Model::new(),
            aliases,
            workspace: Workspace::empty_with_cwd_and_id(id, "", PathBuf::new()),
        }
    }

    fn active_tab(&self) -> Option<&paneflow_layout::Tab> {
        self.model.state().workspaces.first()?.active_tab()
    }

    pub(super) fn keep_ids(
        &self,
        panes: &mut HashSet<SlotId>,
        surfaces: &mut HashSet<SurfaceId>,
        splits: &mut HashSet<SplitId>,
    ) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        splits.extend(tab.roots().flat_map(Node::split_ids));
        for slot in tab.slots() {
            panes.insert(slot.id);
            surfaces.extend(slot.surfaces().map(|surface| surface.id));
        }
    }
}

impl LayoutBridge {
    pub(super) fn state_of(&self, id: u64) -> &State {
        match &self.remote {
            Some(grid) if is_alias(id) => grid.model.state(),
            _ => self.model.state(),
        }
    }

    pub(super) fn model_of(&self, id: u64) -> &Model {
        match &self.remote {
            Some(grid) if is_alias(id) => &grid.model,
            _ => &self.model,
        }
    }

    pub(super) fn reserve_near(&mut self, id: u64) -> u64 {
        if is_alias(id) {
            allocate_alias()
        } else {
            self.model.reserve()
        }
    }
}

pub(super) fn new_remote_surface() -> NewSurface {
    NewSurface {
        id: SurfaceId(allocate_alias()),
        definition: terminal_definition(),
    }
}

pub(super) fn new_remote_pane() -> NewPane {
    NewPane {
        id: SlotId(allocate_alias()),
        surfaces: vec![new_remote_surface()],
        active: 0,
    }
}

impl PaneFlowApp {
    pub(crate) fn shown_remote_workspace(&self) -> Option<&Workspace> {
        let grid = self.layout.remote.as_ref()?;
        self.remote_hosts
            .selected(&grid.at.host, grid.at.workspace)
            .then_some(&grid.workspace)
    }

    pub(crate) fn shown_workspace(&self) -> Option<&Workspace> {
        if self.remote_hosts.active() {
            self.shown_remote_workspace()
        } else {
            self.active_workspace()
        }
    }

    pub(crate) fn grids(&self) -> impl Iterator<Item = &Workspace> {
        self.workspaces.iter().chain(self.shown_remote_workspace())
    }

    pub(crate) fn runs_on_the_shown_host(&self, pane: &Entity<PaneGroup>) -> bool {
        self.layout.pane_id(pane).is_some_and(|id| is_alias(id.0))
    }

    pub(crate) fn says_it_is_local_only(&mut self, cx: &mut Context<Self>) -> bool {
        let remote = self.remote_hosts.active();
        if remote {
            self.show_toast(LOCAL_ONLY, cx);
        }
        remote
    }

    pub(crate) fn select_remote_tab_at(&mut self, idx: usize, cx: &mut Context<Self>) {
        let tab = self
            .shown_remote_workspace()
            .and_then(|ws| ws.tabs().get(idx))
            .and_then(|tab| self.layout.tab_id(tab.id));
        if let Some(tab) = tab {
            let _ = self.apply_layout_op(Op::SelectTab { tab }, cx);
        }
    }

    pub(super) fn apply_at_the_remote_host(
        &mut self,
        op: &Op,
        cx: &mut Context<Self>,
    ) -> Option<Result<Applied, OpError>> {
        let encoded = serde_json::to_value(op).ok()?;
        if !names_an_alias(&encoded) {
            return None;
        }
        for id in op.new_ids() {
            self.layout.staged_surfaces.remove(&SurfaceId(id));
        }
        let Some((route, sent)) = self.layout.remote.as_ref().and_then(|grid| {
            let sent = grid.aliases.at_the_server(op, encoded)?;
            Some((grid.route.clone(), sent))
        }) else {
            return Some(Err(OpError::NotFound));
        };
        if !route.apply(&mut self.remote_hosts, &sent) {
            if !matches!(op, Op::RaiseLayer { .. }) {
                self.show_toast(REMOTE_NOT_CONNECTED, cx);
            }
            self.remote_hosts.draw_again();
        }
        cx.notify();
        Some(Ok(self.layout.pending_applied()))
    }

    pub(super) fn undo_close_at_the_remote_host(
        &mut self,
        tab: Option<TabId>,
        cx: &mut Context<Self>,
    ) -> bool {
        if tab.is_some() || !self.remote_hosts.active() {
            return false;
        }
        let op = Op::UndoClose { tab: None };
        if !self.remote_hosts.apply_where_shown(&op) {
            self.show_toast(REMOTE_NOT_CONNECTED, cx);
        }
        true
    }

    pub(crate) fn hold_layer(&mut self, layer: LayerId, bounds: Option<Bounds>) {
        if !is_alias(layer.0) {
            self.layout.sync.hold_layer(layer, bounds);
            return;
        }
        let held = self.layout.remote.as_ref().and_then(|grid| {
            let layer = grid.aliases.there.get(&layer.0)?;
            Some((grid.route.clone(), LayerId(*layer)))
        });
        if let Some((route, layer)) = held {
            route.hold_layer(&mut self.remote_hosts, layer, bounds);
        }
    }

    pub(crate) fn show_the_remote_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let page = self.remote_hosts.show_page(window, cx);
        if !matches!(page, Some(RemotePage::Grid)) {
            self.forget_the_remote_grid();
        }
        match page? {
            RemotePage::Message(message) => Some(message),
            RemotePage::Grid => {
                self.draw_the_remote_grid(cx);
                None
            }
        }
    }

    fn forget_the_remote_grid(&mut self) {
        if self.layout.remote.take().is_some() {
            self.layout.prune();
        }
    }

    pub(super) fn draw_the_remote_grid(&mut self, cx: &mut Context<Self>) {
        let dragging = self
            .shown_remote_workspace()
            .is_some_and(|ws| ws.active_tab().trees().any(LayoutTree::divider_drag_active));
        if dragging {
            return;
        }
        if let Some(drawing) = self.remote_hosts.take_drawing(self.layout.remote.is_none()) {
            self.project_the_remote_page(drawing, cx);
        }
    }

    fn project_the_remote_page(&mut self, drawing: PageDrawing, cx: &mut Context<Self>) {
        let PageDrawing {
            route,
            another_server,
            workspace: mut shown,
            surfaces,
            availabilities,
        } = drawing;
        let mut grid = self
            .layout
            .remote
            .take()
            .filter(|grid| grid.at == route.shows() && !another_server)
            .unwrap_or_else(|| RemoteGrid::new(route.clone()));
        grid.route = route;
        grid.aliases.rename(&mut shown);
        let app_ws = shown.id.0;
        let availabilities: HashMap<u64, Availability> = availabilities
            .into_iter()
            .map(|(id, availability)| (grid.aliases.of(id), availability))
            .collect();
        for (id, surface) in surfaces {
            let id = SurfaceId(grid.aliases.of(id.0));
            if let PaneSurface::Terminal(view) = &surface {
                let custom_name = shown
                    .panes()
                    .find(|pane| pane.surface.id == id)
                    .and_then(|pane| pane.surface.definition.custom_name.clone());
                view.update(cx, |view, _| {
                    view.know_here_as(KnownHereAs {
                        workspace: app_ws,
                        surface: id.0,
                    });
                    view.terminal.custom_name = custom_name;
                });
            }
            let entity = surface_entity(&surface);
            if self
                .layout
                .surface(id)
                .is_none_or(|held| surface_entity(&held) != entity)
            {
                self.layout.surface_ids.retain(|_, known| *known != id);
                self.layout.register_surface(id, surface);
            }
        }
        let _ = grid.model.resync(State {
            version: SESSION_SCHEMA_VERSION,
            workspaces: vec![shown.clone()],
            active_workspace: 0,
            active_space: None,
        });
        self.layout.remote = Some(grid);
        self.layout.workspace_ids.insert(app_ws, shown.id);
        self.layout.workspaces.insert(shown.id, app_ws);
        let active = shown.active_tab.min(shown.tabs.len().saturating_sub(1));
        let tabs = shown
            .tabs
            .iter()
            .enumerate()
            .map(|(index, held)| {
                let mut tab = Tab::restored(held.name.clone(), None, None);
                tab.id = held.id.0;
                tab.muted = held.extras.muted;
                self.layout.tab_ids.insert(tab.id, held.id);
                self.layout.tabs.insert(held.id, tab.id);
                if index == active {
                    self.project_tab_panes(&mut tab, held, app_ws, cx);
                }
                tab
            })
            .collect();
        let mut workspace =
            Workspace::restored_with_id(app_ws, shown.title.clone(), PathBuf::new(), tabs, active);
        workspace.muted = shown.extras.muted;
        self.tell_the_remote_availabilities(&workspace, &availabilities, cx);
        if let Some(grid) = self.layout.remote.as_mut() {
            grid.workspace = workspace;
        }
        self.layout.prune();
    }

    fn tell_the_remote_availabilities(
        &self,
        workspace: &Workspace,
        availabilities: &HashMap<u64, Availability>,
        cx: &mut Context<Self>,
    ) {
        for pane in crate::workspace::panes_across(std::slice::from_ref(workspace)) {
            let told = pane
                .read(cx)
                .surfaces()
                .map(|surface| {
                    let id = self.layout.surface_id_of(surface_entity(surface))?;
                    availabilities
                        .get(&id.0)
                        .filter(|told| crate::surface_ui::hides_the_view(surface, told))
                        .cloned()
                })
                .collect();
            pane.update(cx, |group, cx| group.show_availabilities(told, cx));
        }
    }
}
