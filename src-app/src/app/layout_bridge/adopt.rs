use gpui::{App, Context, Entity};
use paneflow_config::schema::{DOCUMENT_SURFACE, SurfaceDefinition};
use paneflow_layout::{
    Child, Direction, Group, Layer, Node, Pane, PaneId, SlotId, Split, SplitId, State, Surface,
    SurfaceId, Tab, TabExtras, TabId, Workspace, WorkspaceExtras, WorkspaceId,
};

use super::LayoutBridge;
use crate::PaneFlowApp;
use crate::layout::{LayoutTree, SplitDirection};
use crate::pane::PaneSurface;

pub(super) fn surface_definition(surface: &PaneSurface, cx: &App) -> SurfaceDefinition {
    let shown = match surface {
        PaneSurface::Terminal(view) => {
            let terminal = &view.read(cx).terminal;
            SurfaceDefinition {
                surface_type: Some("terminal".to_string()),
                custom_name: terminal.custom_name.clone(),
                cwd: terminal.current_cwd.clone().or_else(|| {
                    view.read(cx)
                        .launch_folder()
                        .map(|path| path.display().to_string())
                }),
                font_size: terminal.font_size_override,
                session: Some(terminal.session_id.clone()),
                agent: terminal.detected_agent.map(|agent| agent.tag().to_string()),
                agent_session: view.read(cx).agent_session().cloned(),
                shell: view.read(cx).shell(),
                ..SurfaceDefinition::default()
            }
        }
        PaneSurface::Markdown(view) => SurfaceDefinition {
            surface_type: Some(DOCUMENT_SURFACE.to_string()),
            path: Some(view.read(cx).path.display().to_string()),
            ..SurfaceDefinition::default()
        },
        PaneSurface::Unsupported(view) => view.read(cx).definition.clone(),
    };
    crate::surface_ui::as_declared(surface, shown, cx)
}

impl LayoutBridge {
    pub(super) fn own_or_reserved(&mut self, own: Option<u64>) -> u64 {
        match own {
            Some(id) if self.unclaimed(id) && self.model.reserve_exact(id) => id,
            _ => self.model.reserve(),
        }
    }

    fn unclaimed(&self, id: u64) -> bool {
        id != 0
            && !self.panes.contains_key(&SlotId(id))
            && !self.surfaces.contains_key(&SurfaceId(id))
            && !self.workspaces.contains_key(&WorkspaceId(id))
            && !self.tabs.contains_key(&TabId(id))
            && !self.splits.contains_key(&SplitId(id))
            && !self.model.state().contains_id(id)
    }

    fn adopt_surface(&mut self, surface: &PaneSurface, cx: &App) -> Surface {
        let entity = super::surface_entity(surface);
        let id = match self.surface_ids.get(&entity) {
            Some(id) => *id,
            None => {
                let own = match surface {
                    PaneSurface::Terminal(view) => Some(SurfaceId(view.read(cx).surface_id())),
                    PaneSurface::Markdown(_) | PaneSurface::Unsupported(_) => None,
                };
                let id = own
                    .filter(|id| self.unclaimed(id.0))
                    .unwrap_or_else(|| SurfaceId(self.model.reserve()));
                self.register_surface(id, surface.clone());
                id
            }
        };
        let mut definition = self
            .model
            .state()
            .surface(id)
            .map(|known| known.definition.clone())
            .unwrap_or_default();
        let live = surface_definition(surface, cx);
        if matches!(surface, PaneSurface::Unsupported(_)) {
            return Surface {
                id,
                definition: live,
            };
        }
        let drawn_by_the_server = definition.has_session() && !definition.is_terminal();
        if !drawn_by_the_server {
            let kind = crate::surface_ui::DeclaredType::of(&live);
            definition.surface_type = live.surface_type;
            if let Some(kind) = kind {
                definition = kind.on(definition);
            }
        }
        definition.custom_name = live.custom_name;
        if !drawn_by_the_server || live.session.is_some() {
            definition.session = live.session;
        }
        definition.font_size = live.font_size;
        if live.agent.is_some() {
            definition.agent = live.agent;
        }
        if live.agent_session.is_some() {
            definition.agent_session = live.agent_session;
        }
        if live.cwd.is_some() {
            definition.cwd = live.cwd;
        }
        if live.path.is_some() {
            definition.path = live.path;
        }
        Surface { id, definition }
    }

    fn adopt_pane(&mut self, pane: &Entity<crate::pane_group::PaneGroup>, cx: &App) -> Node {
        let slot = match self.pane_ids.get(&pane.entity_id()) {
            Some(id) => *id,
            None => {
                let id = SlotId(self.model.reserve());
                self.register_pane(id, pane.clone());
                id
            }
        };
        let pane_ref = pane.read(cx);
        let surfaces: Vec<PaneSurface> = pane_ref.surfaces().cloned().collect();
        let active = pane_ref.active_surface_idx();
        let mut panes: Vec<Pane> = surfaces
            .iter()
            .map(|surface| {
                let surface = self.adopt_surface(surface, cx);
                let known = self
                    .model
                    .state()
                    .find_surface(surface.id)
                    .map(|at| at.pane.0);
                Pane {
                    id: PaneId(known.unwrap_or_else(|| self.model.reserve())),
                    slot,
                    surface: Box::new(surface),
                }
            })
            .collect();
        match panes.pop() {
            Some(pane) if panes.is_empty() => Node::Pane(pane),
            last => {
                panes.extend(last);
                Node::Group(Group {
                    id: slot,
                    panes,
                    active,
                })
            }
        }
    }

    fn model_split_ratios(&self, id: SplitId) -> Option<Vec<f32>> {
        fn find(node: &Node, id: SplitId) -> Option<Vec<f32>> {
            let Node::Split(split) = node else {
                return None;
            };
            if split.id == id {
                return Some(split.children.iter().map(|child| child.ratio).collect());
            }
            split
                .children
                .iter()
                .find_map(|child| find(&child.node, id))
        }
        self.model.state().workspaces.iter().find_map(|ws| {
            ws.tabs
                .iter()
                .flat_map(Tab::roots)
                .find_map(|root| find(root, id))
        })
    }

    fn adopt_node(&mut self, tree: &LayoutTree, cx: &App) -> Node {
        match tree {
            LayoutTree::Leaf(pane) => self.adopt_pane(pane, cx),
            LayoutTree::Container {
                direction,
                children,
                drag,
                ..
            } => {
                let cells = tree.split_cells();
                let key = cells.as_ref().map(crate::layout::SplitCells::key);
                let id = match key.and_then(|key| self.split_ids.get(&key)) {
                    Some(id) => *id,
                    None => {
                        let id = SplitId(self.model.reserve());
                        if let (Some(key), Some(cells)) = (key, cells) {
                            self.split_ids.insert(key, id);
                            self.splits.insert(id, cells);
                        }
                        id
                    }
                };
                let resizing = drag.get().is_some() || key.is_some() && key == self.resizing;
                let held = resizing
                    .then(|| self.model_split_ratios(id))
                    .flatten()
                    .filter(|ratios| ratios.len() == children.len());
                Node::Split(Split {
                    id,
                    direction: match direction {
                        SplitDirection::Vertical => Direction::Vertical,
                        SplitDirection::Horizontal => Direction::Horizontal,
                    },
                    children: children
                        .iter()
                        .enumerate()
                        .map(|(idx, child)| Child {
                            node: self.adopt_node(&child.node, cx),
                            ratio: held
                                .as_ref()
                                .map_or_else(|| child.ratio.get(), |ratios| ratios[idx]),
                        })
                        .collect(),
                })
            }
        }
    }

    fn adopt_tab(&mut self, tab: &crate::workspace::Tab, live: TabExtras, cx: &App) -> Tab {
        let id = match self.tab_ids.get(&tab.id) {
            Some(id) => *id,
            None => {
                let id = Some(TabId(tab.id))
                    .filter(|id| self.unclaimed(id.0))
                    .unwrap_or_else(|| TabId(self.model.reserve()));
                self.tab_ids.insert(tab.id, id);
                self.tabs.insert(id, tab.id);
                id
            }
        };
        let (previous, known_order) = self
            .model
            .state()
            .tab(id)
            .map(|tab| (tab.focused, tab.focus_order.clone()))
            .unwrap_or_default();
        let root = tab.tiled().map(|tree| self.adopt_node(tree, cx));
        let floating: Vec<Layer> = tab
            .floating
            .iter()
            .map(|layer| Layer {
                id: layer.id,
                root: self.adopt_node(&layer.tree, cx),
                bounds: layer.bounds,
                minimized: layer.minimized,
            })
            .collect();
        let floating_zoomed = tab
            .floating_zoomed
            .as_ref()
            .and_then(|pane| self.pane_ids.get(&pane.entity_id()).copied());
        let zoomed = tab
            .saved_layout
            .as_ref()
            .and(tab.root.as_ref())
            .and_then(LayoutTree::first_leaf)
            .and_then(|pane| self.pane_ids.get(&pane.entity_id()).copied());
        let mut adopted = Tab {
            id,
            name: tab.name().map(str::to_string),
            root,
            focused: None,
            zoomed,
            floating,
            floating_zoomed,
            focus_order: known_order,
            worktree: tab
                .worktree
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            extras: live,
        };
        adopted.focused = previous
            .filter(|pane| adopted.shows(*pane))
            .or_else(|| adopted.first_shown_slot());
        let mut order = std::mem::take(&mut adopted.focus_order);
        order.retain(|pane| adopted.contains(*pane));
        adopted.focus_order = order;
        adopted
    }

    fn adopt_workspace(
        &mut self,
        ws: &crate::workspace::Workspace,
        live: (WorkspaceExtras, Vec<TabExtras>),
        cx: &App,
    ) -> Workspace {
        let id = match self.workspace_ids.get(&ws.id) {
            Some(id) => *id,
            None => {
                let id = Some(WorkspaceId(ws.id))
                    .filter(|id| self.unclaimed(id.0))
                    .unwrap_or_else(|| WorkspaceId(self.model.reserve()));
                self.workspace_ids.insert(ws.id, id);
                self.workspaces.insert(id, ws.id);
                id
            }
        };
        let known = self.model.state().workspace(id);
        let legacy_layout = known.and_then(|known| known.extras.legacy_layout.clone());
        let detached = known.map_or_else(Vec::new, |known| known.detached.clone());
        let (extras, tab_extras) = live;
        let mut tab_extras = tab_extras.into_iter();
        Workspace {
            id,
            title: ws.title.clone(),
            cwd: ws.cwd.clone(),
            space: ws.space.clone(),
            tabs: ws
                .tabs()
                .iter()
                .map(|tab| {
                    let live = tab_extras.next().unwrap_or_default();
                    self.adopt_tab(tab, live, cx)
                })
                .collect(),
            active_tab: ws.active_tab_idx(),
            detached,
            extras: WorkspaceExtras {
                legacy_layout,
                ..extras
            },
        }
    }
}

impl PaneFlowApp {
    pub(crate) fn hint_layout_focus(&mut self, pane: &Entity<crate::pane_group::PaneGroup>) {
        let Some(id) = self.layout.pane_id(pane) else {
            return;
        };
        if crate::layout_ids::is_alias(id.0) {
            return;
        }
        let mut state = self.layout.model.state().clone();
        let Some((ws, tab)) = state.find_slot(id) else {
            return;
        };
        let tab = &mut state.workspaces[ws].tabs[tab];
        if tab.focused == Some(id) {
            return;
        }
        tab.focused = Some(id);
        self.layout.resync_recorded(state);
    }

    fn live_extras(&self, ws: &crate::workspace::Workspace) -> (WorkspaceExtras, Vec<TabExtras>) {
        let workspace = WorkspaceExtras {
            durable_id: Some(ws.durable_id.clone()),
            legacy_layout: None,
            custom_buttons: ws.custom_buttons.clone(),
            expanded_paths: crate::app::session::persisted_expanded_paths(
                &ws.cwd,
                &ws.files_expanded,
            ),
            managed_worktrees: ws
                .managed_worktrees
                .iter()
                .map(|wt| paneflow_config::schema::ManagedWorktreeDef {
                    path: wt.path.to_string_lossy().into_owned(),
                    repo_root: wt.repo_root.to_string_lossy().into_owned(),
                    branch: wt.branch.clone(),
                    teardown: wt.teardown.as_str().to_string(),
                })
                .collect(),
            sidebar_collapsed: !ws.sidebar_expanded,
            muted: ws.muted,
        };
        let tabs = ws
            .tabs()
            .iter()
            .map(|tab| TabExtras {
                worktree_raw: tab
                    .worktree
                    .as_deref()
                    .filter(|path| path.to_str().is_none())
                    .map(crate::runtime_paths::path_to_raw),
                muted: tab.muted,
                pull_request: self.tab_pull_request(ws, tab).map(|pr| {
                    paneflow_config::schema::PullRequestSession {
                        branch: self.tab_row_branch(ws, tab),
                        number: pr.number,
                        state: pr.state.wire_str().to_string(),
                    }
                }),
                dock: None,
            })
            .collect();
        (workspace, tabs)
    }

    pub(crate) fn adopt_layout(&mut self, cx: &mut Context<Self>) {
        let extras: Vec<(WorkspaceExtras, Vec<TabExtras>)> = self
            .workspaces
            .iter()
            .map(|ws| self.live_extras(ws))
            .collect();
        let mut bridge = std::mem::take(&mut self.layout);
        let state = State {
            version: paneflow_config::schema::SESSION_SCHEMA_VERSION,
            workspaces: self
                .workspaces
                .iter()
                .zip(extras)
                .map(|(ws, live)| bridge.adopt_workspace(ws, live, cx))
                .collect(),
            active_workspace: self.active_idx,
            active_space: self.active_space.clone(),
        };
        bridge.resync_recorded(state);
        self.layout = bridge;
    }
}
