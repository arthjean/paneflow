use std::path::PathBuf;
use std::time::Instant;

use gpui::{AppContext as _, Context, Entity};
use paneflow_config::schema::{SessionId, TerminalSurfaceProfile};
use paneflow_layout::{Applied, Effect, SurfaceId, WorkspaceId};

use crate::PaneFlowApp;
use crate::app::declared_status::PaneHostFacts;
use crate::app::hosted_sessions::StopTarget;
use crate::pane::PaneSurface;
use crate::terminal::TerminalView;
use crate::workspace::SpawnCwd;

pub(crate) struct HeldSurface {
    pub(crate) target: StopTarget,
    pub(crate) cwd: Option<PathBuf>,
}

impl PaneFlowApp {
    fn surface_workspace(&self, surface: SurfaceId) -> Option<(WorkspaceId, u64)> {
        let location = self.layout.model.state().find_surface(surface)?;
        let app = self
            .layout
            .app_workspace_id(location.workspace)
            .or_else(|| {
                self.layout
                    .staged_workspaces
                    .get(&location.workspace)
                    .map(|ws| ws.id)
            })
            .unwrap_or(location.workspace.0);
        Some((location.workspace, app))
    }

    fn surface_worktree(&self, surface: SurfaceId) -> Option<PathBuf> {
        let state = self.layout.model.state();
        let location = state.find_surface(surface)?;
        let ws = state.workspaces.get(location.workspace_index)?;
        let tab = ws.tabs.get(location.tab_index)?;
        tab.worktree.as_ref().map(PathBuf::from)
    }

    pub(super) fn run_layout_effects(&mut self, applied: &Applied, cx: &mut Context<Self>) {
        for effect in &applied.effects {
            match effect {
                Effect::Spawn { surface } => self.spawn_layout_surface(*surface, cx),
                Effect::Reattach { surface, session } => {
                    self.reattach_layout_surface(*surface, session.clone(), cx);
                }
                Effect::Hold { session, until_ms } => {
                    self.hold_layout_session(session, *until_ms, cx);
                }
                Effect::Stop { session } => self.stop_layout_session(session, cx),
                Effect::Rehome { .. } => {}
            }
        }
    }

    pub(super) fn run_layout_rehomes(&mut self, applied: &Applied, cx: &mut Context<Self>) {
        let mut moves: Vec<(Entity<crate::pane_group::PaneGroup>, usize)> = Vec::new();
        for effect in &applied.effects {
            let Effect::Rehome { session, workspace } = effect else {
                continue;
            };
            let Some(dest) = self.layout.model.state().workspace_index(*workspace) else {
                continue;
            };
            let Some(pane) = self.pane_holding_session(session, cx) else {
                continue;
            };
            if !moves.iter().any(|(known, _)| known == &pane) {
                moves.push((pane, dest));
            }
        }
        for (pane, dest) in moves {
            self.rehome_panes(std::slice::from_ref(&pane), dest, cx);
        }
    }

    fn pane_holding_session(
        &self,
        session: &SessionId,
        cx: &gpui::App,
    ) -> Option<Entity<crate::pane_group::PaneGroup>> {
        let terminal = self.terminal_with_session(session, cx)?;
        crate::workspace::panes_across(&self.workspaces)
            .into_iter()
            .find(|pane| pane.read(cx).contains_terminal(&terminal))
    }

    fn terminal_with_session(
        &self,
        session: &SessionId,
        cx: &gpui::App,
    ) -> Option<Entity<TerminalView>> {
        self.layout
            .surfaces
            .values()
            .find_map(|surface| match surface {
                PaneSurface::Terminal(view) if view.read(cx).terminal.session_id == *session => {
                    Some(view.clone())
                }
                PaneSurface::Terminal(_)
                | PaneSurface::Markdown(_)
                | PaneSurface::Unsupported(_) => None,
            })
    }

    pub(super) fn spawn_layout_surface(&mut self, surface: SurfaceId, cx: &mut Context<Self>) {
        if self.layout.surfaces.contains_key(&surface) {
            return;
        }
        let Some((_, app_ws)) = self.surface_workspace(surface) else {
            return;
        };
        let built = crate::layout_ids::assigning_surface(surface.0, || {
            match self.layout.staged_surfaces.remove(&surface) {
                Some(spawner) => spawner(self, app_ws, cx),
                None => self.default_layout_surface(surface, app_ws, cx),
            }
        });
        let session = match &built {
            PaneSurface::Terminal(view) => Some(view.read(cx).terminal.session_id.clone()),
            PaneSurface::Markdown(_) | PaneSurface::Unsupported(_) => None,
        };
        self.layout.register_surface(surface, built);
        if let Some(session) = session
            && self
                .layout
                .model
                .state()
                .surface(surface)
                .is_some_and(|known| known.is_terminal() && known.definition.session.is_none())
        {
            let now_ms = self.layout.ms_at(Instant::now());
            if let Err(error) = self.layout.apply_recorded(
                paneflow_layout::Op::BindSession { surface, session },
                now_ms,
            ) {
                log::debug!("layout: a new terminal could not bind its session: {error}");
            }
        }
    }

    pub(super) fn offer_layout_surface(&mut self, surface: SurfaceId, cx: &mut Context<Self>) {
        let Some((id, app_ws)) = self.surface_workspace(surface) else {
            return;
        };
        let state = self.layout.model.state();
        let (Some(workspace), Some(known)) = (state.workspace(id), state.surface(surface)) else {
            return;
        };
        let definition = known.definition.clone();
        let workspace_cwd = PathBuf::from(&workspace.cwd);
        let app_ws = crate::workspace::restored_workspace_id_in(app_ws, workspace.space.as_ref());
        let built = crate::layout_ids::awaiting_server_layout(|| {
            crate::layout_ids::assigning_surface(surface.0, || {
                Self::build_restored_surface(app_ws, &definition, &workspace_cwd, cx)
            })
        });
        let view = match built {
            PaneSurface::Terminal(view) => view,
            PaneSurface::Markdown(_) => {
                self.layout.register_surface(surface, built);
                return;
            }
            PaneSurface::Unsupported(_) => return,
        };
        let session = view.read(cx).terminal.session_id.clone();
        self.layout
            .register_surface(surface, PaneSurface::Terminal(view));
        self.layout
            .submit(&paneflow_layout::Op::BindSession { surface, session });
    }

    fn default_layout_surface(
        &mut self,
        surface: SurfaceId,
        app_ws: u64,
        cx: &mut Context<Self>,
    ) -> PaneSurface {
        let definition = self
            .layout
            .model
            .state()
            .surface(surface)
            .map(|known| known.definition.clone())
            .unwrap_or_default();
        if let Some(view) = crate::surface_ui::view_without_terminal(&definition, cx) {
            return view;
        }
        let worktree = self.surface_worktree(surface);
        let cwd = definition.cwd.clone().map(PathBuf::from);
        let spawn = match (&worktree, cwd) {
            (Some(worktree), cwd) => SpawnCwd::within(Some(worktree), cwd),
            (None, Some(cwd)) => SpawnCwd {
                cwd: Some(cwd),
                ..SpawnCwd::default()
            },
            (None, None) => self.new_terminal_cwd(None),
        };
        let view = cx.new(|cx| {
            TerminalView::spawned(
                app_ws,
                spawn,
                &definition,
                TerminalSurfaceProfile::Normal,
                cx,
            )
        });
        view.update(cx, |view, _| {
            view.terminal.custom_name = definition.custom_name.clone();
            view.terminal.font_size_override = definition.font_size;
        });
        super::subscribed_terminal(view, cx)
    }

    pub(super) fn reattach_layout_surface(
        &mut self,
        surface: SurfaceId,
        session: SessionId,
        cx: &mut Context<Self>,
    ) {
        let Some((_, app_ws)) = self.surface_workspace(surface) else {
            return;
        };
        let definition = self
            .layout
            .model
            .state()
            .surface(surface)
            .map(|known| known.definition.clone())
            .unwrap_or_default();
        let held = self.layout.held.remove(&session);
        if matches!(
            crate::surface_ui::known_ui(&definition),
            Some(crate::surface_ui::KnownUi::Document(_))
        ) && let Some(view) = crate::surface_ui::view_without_terminal(&definition, cx)
        {
            self.layout.register_surface(surface, view);
            return;
        }
        let cwd = held
            .as_ref()
            .and_then(|held| held.cwd.clone())
            .or_else(|| definition.cwd.clone().map(PathBuf::from));
        let view = crate::layout_ids::assigning_surface(surface.0, || {
            cx.new(|cx| {
                TerminalView::attach_existing(app_ws, cwd, &definition, session.clone(), None, cx)
            })
        });
        view.update(cx, |view, _| {
            view.terminal.custom_name = definition.custom_name.clone();
            view.terminal.font_size_override = definition.font_size;
        });
        cx.subscribe(&view, Self::handle_terminal_event).detach();
        let entity = view.read(cx).surface_id();
        if let Some(row) = self.host_agents.row(&session) {
            let facts = PaneHostFacts::from_row(Some(row));
            view.update(cx, |view, cx| facts.show(view, cx));
        }
        self.layout
            .register_surface(surface, PaneSurface::Terminal(view));
        self.seed_surface_from_host(&session, app_ws, entity, cx);
    }

    fn hold_layout_session(&mut self, session: &SessionId, until_ms: u64, cx: &mut Context<Self>) {
        let Some(view) = self.terminal_with_session(session, cx) else {
            return;
        };
        let terminal = &view.read(cx).terminal;
        let Some(target) = terminal.hosted_stop_target() else {
            return;
        };
        let cwd = terminal
            .current_cwd
            .as_ref()
            .map(PathBuf::from)
            .or_else(|| terminal.cwd_now());
        self.layout
            .held
            .insert(session.clone(), HeldSurface { target, cwd });
        #[cfg(test)]
        crate::app::fake_host::record(
            cx,
            crate::app::fake_host::HostRequest::Hold {
                session: session.clone(),
            },
        );
        let until = self.layout.instant_at(until_ms);
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx: &mut gpui::AsyncApp| {
            loop {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                executor.timer(left).await;
            }
            let _ = this.update(cx, |app, cx| app.expire_closed_sessions(cx));
        })
        .detach();
    }

    fn stop_layout_session(&mut self, session: &SessionId, cx: &mut Context<Self>) {
        if self.layout.sync.is_live() {
            self.layout.held.remove(session);
            return;
        }
        if let Some(view) = self.terminal_with_session(session, cx) {
            self.layout.held.remove(session);
            self.stop_terminals(vec![view], cx);
            return;
        }
        if let Some(held) = self.layout.held.remove(session) {
            self.stop_hosted_sessions(vec![held.target], cx);
        }
    }

    pub(crate) fn expire_layout_holds(&mut self, now: Instant, cx: &mut Context<Self>) {
        let now_ms = self.layout.ms_at(now);
        let targets: Vec<StopTarget> = self
            .layout
            .model
            .expire_holds(now_ms)
            .into_iter()
            .filter_map(|effect| match effect {
                Effect::Stop { session } => self.layout.held.remove(&session),
                _ => None,
            })
            .map(|held| held.target)
            .collect();
        if self.layout.sync.is_live() {
            return;
        }
        self.stop_hosted_sessions(targets, cx);
    }

    pub(crate) fn forget_layout_sessions(&mut self, sessions: &[SessionId]) {
        let sessions: std::collections::HashSet<SessionId> = sessions.iter().cloned().collect();
        if self.layout.sync.is_live() {
            for surface in self.layout_surfaces_holding(|session| sessions.contains(session)) {
                self.layout
                    .submit(&paneflow_layout::Op::UnbindSession { surface });
            }
        } else {
            self.layout.model.forget_sessions(&sessions);
        }
        self.layout
            .held
            .retain(|session, _| !sessions.contains(session));
    }

    fn layout_surfaces_holding(&self, holds: impl Fn(&SessionId) -> bool) -> Vec<SurfaceId> {
        self.layout
            .model
            .state()
            .workspaces
            .iter()
            .flat_map(|ws| ws.tabs.iter())
            .flat_map(paneflow_layout::Tab::panes)
            .map(|pane| &pane.surface)
            .filter(|surface| surface.session().is_some_and(&holds))
            .map(|surface| surface.id)
            .collect()
    }

    pub(crate) fn unbind_layout_sessions(&mut self, _: &mut Context<Self>) {
        for surface in self.layout_surfaces_holding(|_| true) {
            self.layout
                .submit(&paneflow_layout::Op::UnbindSession { surface });
        }
    }

    pub(crate) fn layout_held_sessions(&self) -> std::collections::HashSet<SessionId> {
        self.layout.held.keys().cloned().collect()
    }

    pub(crate) fn release_layout_holds(&mut self) -> Vec<StopTarget> {
        let now = self
            .layout
            .ms_at(Instant::now())
            .saturating_add(crate::CLOSED_SESSION_GRACE_MS.saturating_mul(2));
        let _ = self.layout.model.expire_holds(now);
        self.layout
            .held
            .drain()
            .map(|(_, held)| held.target)
            .collect()
    }
}
