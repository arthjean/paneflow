use gpui::{App, AppContext as _, Context, Entity, Focusable as _, Window};
use paneflow_config::schema::{SurfaceDefinition, TerminalSurfaceProfile};
use paneflow_layout::{Direction, Edge, Op, OpError, TabId, WINDOW_UNDOABLE_SECS};

use crate::PaneFlowApp;
use crate::app::workspace_ops::SurfaceLaunch;
use crate::layout::SplitDirection;
use crate::pane::PaneSurface;
use crate::pane_group::PaneGroup;
use crate::terminal::TerminalView;

pub(crate) fn model_direction(direction: SplitDirection) -> Direction {
    match direction {
        SplitDirection::Vertical => Direction::Vertical,
        SplitDirection::Horizontal => Direction::Horizontal,
    }
}

fn terminal_definition_in(
    folder: Option<std::path::PathBuf>,
    shell: Option<String>,
) -> SurfaceDefinition {
    SurfaceDefinition {
        cwd: folder
            .filter(|folder| !folder.as_os_str().is_empty())
            .map(|folder| folder.display().to_string()),
        shell,
        ..terminal_definition()
    }
}

pub(crate) fn terminal_definition() -> SurfaceDefinition {
    SurfaceDefinition {
        surface_type: Some("terminal".to_string()),
        ..SurfaceDefinition::default()
    }
}

fn plain_remote_pane(launch: &SurfaceLaunch) -> Result<paneflow_layout::NewPane, String> {
    if launch.command.is_some() || launch.shell.is_some() {
        return Err(super::remote_grid::LOCAL_ONLY.to_string());
    }
    Ok(super::remote_grid::new_remote_pane())
}

impl PaneFlowApp {
    pub(crate) fn settle_layout_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let elsewhere = |pane: &Entity<PaneGroup>| {
            self.remote_hosts.active() && !self.runs_on_the_shown_host(pane)
        };
        if self.pending_pane_focus.as_ref().is_some_and(elsewhere) {
            return;
        }
        if let Some(pane) = self.pending_pane_focus.take() {
            pane.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    pub(crate) fn note_layout_focus(&mut self, window: &Window, cx: &App) -> bool {
        let Some(focused) = self
            .active_workspace()
            .and_then(|ws| ws.active_tab().focused_pane(window, cx))
        else {
            return false;
        };
        let Some(id) = self.layout.pane_id(&focused) else {
            return false;
        };
        let state = self.layout.model.state();
        let Some((ws, tab)) = state.find_slot(id) else {
            return false;
        };
        if state.workspaces[ws].tabs[tab].focused == Some(id) {
            self.layout.focus_sent = None;
            return false;
        }
        let linked = self.layout.sync.is_live();
        if linked && self.layout.focus_sent == Some(id) {
            return false;
        }
        let now_ms = self.layout.ms_at(std::time::Instant::now());
        match self
            .layout
            .apply_recorded(Op::FocusPane { pane: id }, now_ms)
        {
            Ok(_) => {
                if linked {
                    self.layout.focus_sent = Some(id);
                }
                true
            }
            Err(error) => {
                log::debug!("layout: the focused pane was refused: {error}");
                false
            }
        }
    }

    pub(crate) fn split_pane_through_model(
        &mut self,
        target: &Entity<PaneGroup>,
        direction: SplitDirection,
        profile: TerminalSurfaceProfile,
        launch: SurfaceLaunch,
        cx: &mut Context<Self>,
    ) -> Result<Option<Entity<TerminalView>>, String> {
        self.adopt_layout(cx);
        let Some(target_id) = self.layout.pane_id(target) else {
            return Err("That pane no longer exists".to_string());
        };
        let command = launch.command.clone();
        let remote = crate::layout_ids::is_alias(target_id.0);
        let pane = if remote {
            plain_remote_pane(&launch)?
        } else {
            self.reserve_terminal_pane(Some(target), profile, launch, cx)
        };
        let surface = pane.surfaces[0].id;
        let applied = self.apply_layout_op(
            Op::Split {
                target: target_id,
                direction: model_direction(direction),
                edge: Edge::After,
                pane: pane.into(),
                focus: true,
                ratio: None,
            },
            cx,
        );
        if let Err(error) = applied {
            return Err(match error {
                OpError::Zoomed => "Unzoom before splitting panes".to_string(),
                OpError::PaneLimit | OpError::IdsExhausted => {
                    crate::layout::pane_limit_message(crate::layout::limits().panes_per_tab)
                }
                _ => "That pane no longer exists".to_string(),
            });
        }
        if remote {
            return Ok(None);
        }
        self.launched_terminal(surface, command.as_deref(), cx)
            .map(Some)
    }

    fn reserve_terminal_pane(
        &mut self,
        source: Option<&Entity<PaneGroup>>,
        profile: TerminalSurfaceProfile,
        launch: SurfaceLaunch,
        cx: &mut Context<Self>,
    ) -> paneflow_layout::NewPane {
        let beside = source
            .filter(|_| launch.cwd.is_none())
            .and_then(|source| super::shown_from_another_host(source, cx));
        let source_cwd = launch.cwd.or_else(|| {
            source?
                .read(cx)
                .active_terminal_opt()
                .and_then(|tv| tv.read(cx).inherited_cwd())
        });
        let mut spawn = self.new_terminal_cwd(source_cwd);
        let beside = beside.filter(|_| spawn.confine_to.is_none());
        if beside.is_some() {
            spawn.cwd = dirs::home_dir();
        }
        let folder = spawn.recorded_folder().filter(|_| beside.is_none());
        let start = crate::terminal::view::SurfaceStart {
            env: launch.env,
            shell: launch.shell,
            beside,
            ..Default::default()
        };
        self.layout.reserve_pane(
            terminal_definition_in(folder, start.shell.clone()),
            Box::new(move |_, ws_id, cx| {
                super::subscribed_terminal(
                    cx.new(|cx| TerminalView::spawned(ws_id, spawn, start, profile, cx)),
                    cx,
                )
            }),
        )
    }

    fn launched_terminal(
        &self,
        surface: paneflow_layout::SurfaceId,
        command: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<Entity<TerminalView>, String> {
        let Some(PaneSurface::Terminal(terminal)) = self.layout.surface(surface) else {
            return Err("That pane no longer exists".to_string());
        };
        if let Some(command) = command {
            terminal.read(cx).send_command(command);
            terminal.update(cx, |view, _cx| view.declare_agent_from_command(command));
        }
        Ok(terminal)
    }

    pub(crate) fn open_floating_through_model(
        &mut self,
        source: Option<&Entity<PaneGroup>>,
        bounds: paneflow_layout::Bounds,
        profile: TerminalSurfaceProfile,
        launch: SurfaceLaunch,
        cx: &mut Context<Self>,
    ) -> Result<Option<Entity<TerminalView>>, String> {
        self.adopt_layout(cx);
        let tab = self
            .shown_workspace()
            .and_then(|ws| self.layout.tab_id(ws.active_tab().id))
            .ok_or_else(|| "No active tab".to_string())?;
        let command = launch.command.clone();
        let remote = crate::layout_ids::is_alias(tab.0);
        let pane = if remote {
            plain_remote_pane(&launch)?
        } else {
            self.reserve_terminal_pane(source, profile, launch, cx)
        };
        let surface = pane.surfaces[0].id;
        self.apply_layout_op(
            Op::OpenFloating {
                tab: Some(tab),
                pane: pane.into(),
                bounds,
                focus: true,
            },
            cx,
        )
        .map_err(|error| match error {
            OpError::PaneLimit | OpError::IdsExhausted => {
                crate::layout::pane_limit_message(crate::layout::limits().panes_per_tab)
            }
            _ => "The floating pane could not be opened".to_string(),
        })?;
        if remote {
            return Ok(None);
        }
        self.launched_terminal(surface, command.as_deref(), cx)
            .map(Some)
    }

    pub(crate) fn close_pane_through_model(
        &mut self,
        pane: &Entity<PaneGroup>,
        undoable_for_secs: i64,
        cx: &mut Context<Self>,
    ) -> bool {
        self.adopt_layout(cx);
        let Some(pane) = self.layout.pane_id(pane) else {
            return false;
        };
        self.apply_layout_op(
            Op::ClosePane {
                pane,
                undoable_for_secs,
            },
            cx,
        )
        .is_ok()
    }

    pub(crate) fn bind_tab_worktree_through_model(
        &mut self,
        app_tab: u64,
        worktree: Option<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.adopt_layout(cx);
        let Some(tab) = self.layout.tab_id(app_tab) else {
            return false;
        };
        self.apply_layout_op(
            Op::BindWorktree {
                tab,
                worktree: worktree.map(|path| path.to_string_lossy().into_owned()),
            },
            cx,
        )
        .is_ok()
    }

    pub(crate) fn reserve_layout_id(&mut self) -> u64 {
        self.layout.model.reserve()
    }

    pub(crate) fn layout_app_tab_id(&self, tab: TabId) -> Option<u64> {
        self.layout.app_tab_id(tab)
    }

    #[cfg(test)]
    pub(crate) fn split_with_pane_through_model(
        &mut self,
        target: &Entity<PaneGroup>,
        edge: crate::pane_drag::DropEdge,
        new_pane: &Entity<PaneGroup>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.adopt_layout(cx);
        let Some(target) = self.layout.pane_id(target) else {
            return false;
        };
        let (direction, before) = edge.to_split();
        let pane = match self
            .layout
            .stage_tree(&crate::layout::LayoutTree::Leaf(new_pane.clone()), cx)
        {
            paneflow_layout::NewNode::Pane(pane) => pane,
            paneflow_layout::NewNode::Split { .. } => return false,
        };
        self.apply_layout_op(
            Op::Split {
                target,
                direction: model_direction(direction),
                edge: if before { Edge::Before } else { Edge::After },
                pane: pane.into(),
                focus: true,
                ratio: None,
            },
            cx,
        )
        .is_ok()
    }

    fn pane_move_op(
        &self,
        source: &Entity<PaneGroup>,
        target: &Entity<PaneGroup>,
        edge: Option<crate::pane_drag::DropEdge>,
    ) -> Option<Op> {
        let source = self.layout.pane_id(source)?;
        let target = self.layout.pane_id(target)?;
        Some(match edge {
            None => Op::SwapPanes {
                a: source,
                b: target,
            },
            Some(edge) => {
                let (direction, before) = edge.to_split();
                Op::MovePane {
                    pane: source,
                    target,
                    direction: model_direction(direction),
                    edge: if before { Edge::Before } else { Edge::After },
                    ratio: None,
                }
            }
        })
    }

    pub(crate) fn move_pane_through_model(
        &mut self,
        source: &Entity<PaneGroup>,
        target: &Entity<PaneGroup>,
        edge: Option<crate::pane_drag::DropEdge>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.adopt_layout(cx);
        let Some(op) = self.pane_move_op(source, target, edge) else {
            return false;
        };
        self.apply_layout_op(op, cx).is_ok()
    }

    pub(crate) fn preview_pane_move(
        &mut self,
        source: &Entity<PaneGroup>,
        target: &Entity<PaneGroup>,
        edge: Option<crate::pane_drag::DropEdge>,
        cx: &mut Context<Self>,
    ) -> Option<crate::layout::LayoutTree> {
        self.adopt_layout(cx);
        let tab = self.shown_workspace()?.active_tab().id;
        let tab = self.layout.tab_id(tab)?;
        let op = self.pane_move_op(source, target, edge)?;
        let now_ms = self.layout.ms_at(std::time::Instant::now());
        let model = self.layout.model_of(tab.0);
        let mut preview = model.clone().with_ids(model.ids().fork());
        preview.apply(op, now_ms).ok()?;
        let tab = preview.state().tab(tab)?;
        if tab.zoomed.is_some() {
            return None;
        }
        self.preview_node(tab.root.as_ref()?)
    }

    fn preview_node(&self, node: &paneflow_layout::Node) -> Option<crate::layout::LayoutTree> {
        match node {
            paneflow_layout::Node::Pane(_) | paneflow_layout::Node::Group(_) => self
                .layout
                .pane(node.as_slot()?.id)
                .map(crate::layout::LayoutTree::Leaf),
            paneflow_layout::Node::Split(split) => {
                let children = split
                    .children
                    .iter()
                    .map(|child| {
                        Some(crate::layout::LayoutChild {
                            node: self.preview_node(&child.node)?,
                            ratio: std::rc::Rc::new(std::cell::Cell::new(child.ratio)),
                        })
                    })
                    .collect::<Option<Vec<_>>>()?;
                let direction = match split.direction {
                    Direction::Vertical => SplitDirection::Vertical,
                    Direction::Horizontal => SplitDirection::Horizontal,
                };
                Some(crate::layout::LayoutTree::projected_split(
                    direction,
                    children,
                    &crate::layout::SplitCells::new(),
                ))
            }
        }
    }

    pub(crate) fn move_surface_through_model(
        &mut self,
        surface: &PaneSurface,
        target: &Entity<PaneGroup>,
        edge: Option<crate::pane_drag::DropEdge>,
        cx: &mut Context<Self>,
    ) {
        self.adopt_layout(cx);
        let (Some(surface), Some(target)) = (
            self.layout.surface_id_of(super::surface_entity(surface)),
            self.layout.pane_id(target),
        ) else {
            return;
        };
        let split = edge.map(|edge| {
            let (direction, before) = edge.to_split();
            (
                model_direction(direction),
                if before { Edge::Before } else { Edge::After },
                paneflow_layout::SlotId(self.layout.reserve_near(target.0)),
            )
        });
        match self.apply_layout_op(
            Op::MoveSurface {
                surface,
                target,
                split,
            },
            cx,
        ) {
            Err(OpError::PaneLimit) => {
                self.show_toast(
                    crate::layout::pane_limit_message(crate::layout::limits().panes_per_tab),
                    cx,
                );
            }
            Err(OpError::SurfaceLimit) => {
                self.show_toast(
                    crate::layout::group_limit_message(crate::layout::limits().panes_per_group),
                    cx,
                );
            }
            _ => {}
        }
    }

    pub(crate) fn layout_place_of_surface(
        &self,
        surface: &PaneSurface,
    ) -> Option<paneflow_layout::SlotId> {
        let id = self.layout.surface_id_of(super::surface_entity(surface))?;
        let place = self.layout.state_of(id.0).find_surface(id)?;
        Some(paneflow_layout::SlotId(place.pane.0))
    }

    pub(crate) fn reorder_surface_through_model(
        &mut self,
        group: &Entity<PaneGroup>,
        surface: u64,
        to: usize,
        cx: &mut Context<Self>,
    ) {
        self.adopt_layout(cx);
        let held = group.read(cx);
        let Some(from) = held.surfaces().position(|s| s.entity_id() == surface) else {
            return;
        };
        let Some(pane) = self.layout_place_of_surface(held.panes()[from].surface()) else {
            return;
        };
        if from != to {
            let _ = self.apply_layout_op(Op::ReorderPane { pane, to }, cx);
        }
    }

    pub(crate) fn add_surface_through_model(
        &mut self,
        pane: &Entity<PaneGroup>,
        folder: Option<std::path::PathBuf>,
        shell: Option<String>,
        spawner: super::Spawner,
        cx: &mut Context<Self>,
    ) -> Result<Option<PaneSurface>, OpError> {
        self.adopt_layout(cx);
        let pane = self.layout.pane_id(pane).ok_or(OpError::NotFound)?;
        let surface = if crate::layout_ids::is_alias(pane.0) {
            super::remote_grid::new_remote_surface()
        } else {
            self.layout
                .reserve_surface(terminal_definition_in(folder, shell), spawner)
        };
        let id = surface.id;
        self.apply_layout_op(
            Op::AddSurface {
                pane,
                surface: Box::new(surface),
            },
            cx,
        )?;
        Ok(self.layout.surface(id))
    }

    pub(crate) fn close_surface_through_model(
        &mut self,
        pane: &Entity<PaneGroup>,
        terminal: &Entity<TerminalView>,
        undoable_for_secs: i64,
        cx: &mut Context<Self>,
    ) {
        self.adopt_layout(cx);
        if self
            .layout
            .pane_id(pane)
            .is_none_or(|pane| self.layout.state_of(pane.0).slot(pane).is_none())
        {
            return;
        }
        self.close_surface_entity_through_model(terminal.entity_id(), undoable_for_secs, cx);
    }

    pub(crate) fn undoable_at_the_server(&self) -> i64 {
        if self.layout.sync.is_live() || self.remote_hosts.active() {
            WINDOW_UNDOABLE_SECS
        } else {
            0
        }
    }

    pub(crate) fn close_surface_entity_through_model(
        &mut self,
        entity: gpui::EntityId,
        undoable_for_secs: i64,
        cx: &mut Context<Self>,
    ) {
        self.adopt_layout(cx);
        let Some(surface) = self.layout.surface_id_of(entity) else {
            return;
        };
        let _ = self.apply_layout_op(
            Op::CloseSurface {
                surface,
                keep_last: false,
                undoable_for_secs,
            },
            cx,
        );
    }

    pub(crate) fn bind_session_folder(
        &mut self,
        id: u64,
        path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx: &mut gpui::AsyncApp| {
            let folders = crate::fs_probe::probe_dirs(
                vec![path],
                crate::app::recents::RECENT_PROBE_TIMEOUT,
                std::path::Path::is_dir,
            )
            .await;
            let _ = this.update(cx, |app, cx| {
                let Some(session) = app
                    .workspaces
                    .iter()
                    .find(|ws| ws.id == id && ws.cwd.is_empty())
                else {
                    return;
                };
                let [(path, crate::fs_probe::DirProbe::Dir)] = folders.as_slice() else {
                    app.show_toast("The current folder is unavailable", cx);
                    return;
                };
                let use_folder_name = session.has_session_name();
                let Some(workspace) = app.layout.workspace_id(id) else {
                    return;
                };
                let cwd = path.display().to_string();
                if app
                    .apply_layout_op(Op::SetWorkspaceCwd { workspace, cwd }, cx)
                    .is_err()
                {
                    app.show_toast("Could not set the workspace folder", cx);
                    return;
                }
                if use_folder_name {
                    let _ = app.apply_layout_op(
                        Op::RenameWorkspace {
                            workspace,
                            title: String::new(),
                        },
                        cx,
                    );
                }
                app.record_recent_workspaces(std::slice::from_ref(path), cx);
            });
        })
        .detach();
    }

    pub(crate) fn close_workspace_through_model(
        &mut self,
        idx: usize,
        focus: bool,
        undoable_for_secs: i64,
        cx: &mut Context<Self>,
    ) -> bool {
        self.adopt_layout(cx);
        let Some(workspace) = self
            .workspaces
            .get(idx)
            .and_then(|ws| self.layout.workspace_id(ws.id))
        else {
            return false;
        };
        self.apply_layout_op(
            Op::CloseWorkspace {
                workspace,
                focus,
                undoable_for_secs,
            },
            cx,
        )
        .is_ok()
    }

    pub(crate) fn layout_workspace_id(&self, app_id: u64) -> Option<paneflow_layout::WorkspaceId> {
        self.layout.workspace_id(app_id)
    }

    pub(crate) fn layout_tab_id(&self, app_id: u64) -> Option<TabId> {
        self.layout.tab_id(app_id)
    }

    pub(crate) fn close_tab_through_model(
        &mut self,
        ws_idx: usize,
        tab_idx: usize,
        keep_sessions: bool,
        cx: &mut Context<Self>,
    ) -> Option<TabId> {
        self.adopt_layout(cx);
        let app_tab = self.workspaces.get(ws_idx)?.tabs().get(tab_idx)?.id;
        let tab = self.layout.tab_id(app_tab)?;
        let had_layout = {
            let state = self.layout.model.state();
            state
                .find_tab(tab)
                .is_some_and(|(ws, idx)| !state.workspaces[ws].tabs[idx].holds_no_pane())
        };
        let undoable_for_secs = if keep_sessions {
            WINDOW_UNDOABLE_SECS
        } else {
            0
        };
        self.apply_layout_op(
            Op::CloseTab {
                tab: Some(tab),
                workspace: None,
                undoable_for_secs,
            },
            cx,
        )
        .ok()?;
        had_layout.then_some(tab)
    }

    fn recheck_restored_tab_worktree(
        ws_id: u64,
        tab_id: u64,
        path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx: &mut gpui::AsyncApp| {
            let probe = path.clone();
            let exists = smol::unblock(move || probe.is_dir()).await;
            let _ = this.update(cx, |app, cx| {
                let Some((ws_idx, tab_idx)) = app.tab_position(ws_id, tab_id) else {
                    return;
                };
                if exists {
                    Self::spawn_initial_git_stats(ws_id, path.to_string_lossy().into_owned(), cx);
                } else {
                    app.set_tab_worktree(ws_idx, tab_idx, None, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn undo_close_through_model(
        &mut self,
        tab: Option<TabId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.undo_close_at_the_remote_host(tab, cx) {
            return;
        }
        let reopening_tab = match tab {
            Some(tab) => Some(tab),
            None if self.layout.sync.is_live() => None,
            None => match self.layout.model.undo_history().records().last() {
                Some(paneflow_layout::ClosedRecord::Tab(record)) => Some(record.tab.id),
                Some(_) => None,
                None => {
                    self.show_toast("No closed pane to restore", cx);
                    return;
                }
            },
        };
        match self.apply_layout_op(Op::UndoClose { tab }, cx) {
            Ok(_) => {
                if let Some(tab) = reopening_tab
                    && let Some(app_tab) = self.layout.app_tab_id(tab)
                    && let Some(ws_idx) = self
                        .workspaces
                        .iter()
                        .position(|ws| ws.tabs().iter().any(|known| known.id == app_tab))
                {
                    self.workspaces[ws_idx].sidebar_expanded = true;
                    let ws_id = self.workspaces[ws_idx].id;
                    if let Some(path) = self.workspaces[ws_idx]
                        .tabs()
                        .iter()
                        .find(|known| known.id == app_tab)
                        .and_then(|known| known.worktree.clone())
                    {
                        Self::recheck_restored_tab_worktree(ws_id, app_tab, path, cx);
                    }
                }
                self.settle_layout_focus(window, cx);
            }
            Err(error) => {
                let message = match (reopening_tab, error) {
                    (None, OpError::PaneLimit) => {
                        crate::layout::pane_limit_message(crate::layout::limits().panes_per_tab)
                    }
                    (None, _) => "No closed pane to restore".to_string(),
                    (Some(_), OpError::TabLimit) => {
                        "Tab limit reached for this workspace".to_string()
                    }
                    (Some(_), OpError::NotFound) if tab.is_some() => {
                        "Could not reopen the tab, it left the undo history".to_string()
                    }
                    (Some(_), _) => "No closed pane to restore".to_string(),
                };
                self.show_toast(message, cx);
            }
        }
    }
}
