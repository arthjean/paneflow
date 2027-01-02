use std::path::{Path, PathBuf};

use gpui::{App, AppContext, Context, Entity, Window};
use paneflow_config::schema::{PaneFlowConfig, TerminalSurfaceProfile};

use crate::PaneFlowApp;
use crate::app::close_policy::CloseTarget;
use crate::app::workspace_ops::SurfaceLaunch;
use crate::layout::LayoutTree;
use crate::pane::PaneSurface;
use crate::pane_group::PaneGroup;
use crate::terminal::TerminalView;
use crate::{CloseTab, NewTab, NextTab, PreviousTab, TabDrag};

const INSTALL_SHELL: Option<&str> = if cfg!(windows) { Some("cmd") } else { None };

#[cfg(test)]
thread_local! {
    static THIS_PANEFLOW: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn use_this_paneflow_for_test(program: PathBuf) {
    THIS_PANEFLOW.set(Some(program));
}

fn this_paneflow() -> std::io::Result<PathBuf> {
    #[cfg(test)]
    if let Some(program) = THIS_PANEFLOW.with_borrow(Clone::clone) {
        return Ok(program);
    }
    std::env::current_exe()
}

fn install_command(shell: &str, program: &Path, address: &str) -> String {
    let program = program.display().to_string();
    let shell = shell.rsplit(['/', '\\']).next().unwrap_or(shell);
    let shell = shell.to_ascii_lowercase();
    let literal = |text: &str| format!("'{}'", text.replace('\'', "''"));
    match shell.strip_suffix(".exe").unwrap_or(&shell) {
        "cmd" => format!("\"{program}\" server install \"{address}\""),
        "pwsh" | "powershell" => {
            format!(
                "& {} server install {}",
                literal(&program),
                literal(address)
            )
        }
        "nu" => format!("^\"{program}\" server install \"{address}\""),
        _ => format!(
            "{} server install {}",
            paneflow_host::ssh::quoted(&program),
            paneflow_host::ssh::quoted(address)
        ),
    }
}

fn install_on(address: &str, config: &PaneFlowConfig) -> std::io::Result<SurfaceLaunch> {
    let program = this_paneflow()?;
    let shell = paneflow_launch::shell::resolve_shell(config, INSTALL_SHELL).program;
    Ok(SurfaceLaunch {
        command: Some(install_command(&shell, &program, address)),
        env: None,
        cwd: dirs::home_dir(),
        shell: INSTALL_SHELL.map(str::to_owned),
    })
}

impl PaneFlowApp {
    pub(crate) fn toggle_workspace_expanded(&mut self, ws_idx: usize, cx: &mut Context<Self>) {
        if let Some(ws) = self.workspaces.get_mut(ws_idx)
            && !ws.is_empty_shell()
        {
            ws.sidebar_expanded = !ws.sidebar_expanded;
            self.save_session(cx);
            cx.notify();
        }
    }

    pub(crate) fn toggle_workspace_muted(&mut self, ws_idx: usize, cx: &mut Context<Self>) {
        if let Some(ws) = self.workspaces.get_mut(ws_idx) {
            ws.muted = !ws.muted;
            self.save_session(cx);
            cx.notify();
        }
    }

    pub(crate) fn toggle_tab_muted(
        &mut self,
        ws_idx: usize,
        tab_idx: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self
            .workspaces
            .get_mut(ws_idx)
            .and_then(|ws| ws.tabs_mut().get_mut(tab_idx))
        else {
            return;
        };
        tab.muted = !tab.muted;
        self.save_session(cx);
        cx.notify();
    }

    pub(crate) fn surface_is_muted(&self, ws_id: u64, surface_id: u64, cx: &App) -> bool {
        self.workspaces
            .iter()
            .find(|ws| ws.id == ws_id)
            .is_some_and(|ws| ws.surface_is_muted(surface_id, cx))
    }

    pub(crate) fn close_other_workspace_tabs(
        &mut self,
        keep: crate::TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((ws_idx, _)) = keep.resolve(&self.workspaces) else {
            return;
        };
        let others: Vec<crate::TabKey> = self.workspaces[ws_idx]
            .tabs()
            .iter()
            .enumerate()
            .filter_map(|(tab_idx, _)| crate::TabKey::of(&self.workspaces[ws_idx], tab_idx))
            .filter(|key| *key != keep)
            .collect();
        for key in others {
            if self.unsaved_dialog.is_some() {
                break;
            }
            if let Some((ws_idx, tab_idx)) = key.resolve(&self.workspaces) {
                self.close_workspace_tab(ws_idx, tab_idx, window, cx);
            }
        }
    }

    pub(crate) fn mark_workspace_read(&mut self, ws_idx: usize, cx: &mut Context<Self>) {
        self.mark_workspace_seen(ws_idx, cx);
    }

    pub(crate) fn open_tab_with_surface(
        &mut self,
        ws_idx: usize,
        profile: TerminalSurfaceProfile,
        launch: SurfaceLaunch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(ws) = self.workspaces.get(ws_idx) else {
            return false;
        };
        let ws_id = ws.id;
        let fills_active_tab = !ws.active_tab().has_panes();
        let cwd = launch.cwd.clone().or_else(|| {
            fills_active_tab
                .then(|| ws.active_tab().worktree.clone())
                .flatten()
                .or_else(|| (!ws.cwd.is_empty()).then(|| std::path::PathBuf::from(&ws.cwd)))
        });
        let start = crate::terminal::view::SurfaceStart {
            env: launch.env,
            shell: launch.shell,
            ..Default::default()
        };
        let terminal = cx
            .new(|cx| TerminalView::with_cwd_env_and_profile(ws_id, cwd, None, start, profile, cx));
        let pane = self.create_pane(terminal.clone(), ws_id, cx);
        let root = LayoutTree::Leaf(pane);
        let opened = self
            .open_tab_through_model(ws_idx, None, Some(root), None, fills_active_tab, cx)
            .is_ok();
        if !opened {
            self.show_toast("Tab limit reached for this workspace", cx);
            return false;
        }
        if let Some(command) = launch.command.as_deref() {
            terminal.read(cx).send_command(command);
            terminal.update(cx, |view, _cx| view.declare_agent_from_command(command));
        }
        if let Some(ws) = self.workspaces.get_mut(ws_idx) {
            ws.sidebar_expanded = true;
        }
        if self.layout.sync.is_live() {
            cx.notify();
            return true;
        }
        let tab_idx = self.workspaces[ws_idx].active_tab_idx();
        self.focus_workspace_tab(ws_idx, tab_idx, window, cx);
        cx.notify();
        true
    }

    pub(crate) fn install_on_a_remote_host(
        &mut self,
        address: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_idx) = self.local_workspace_idx() else {
            self.show_toast(
                "Open a workspace first: the install runs in one of its terminals",
                cx,
            );
            return;
        };
        let launch = match install_on(address, &self.cached_config) {
            Ok(launch) => launch,
            Err(error) => {
                self.show_toast(format!("Could not find this Paneflow: {error}"), cx);
                return;
            }
        };
        self.remote_hosts.install_started(address);
        self.remote_hosts.local();
        self.open_tab_with_surface(ws_idx, TerminalSurfaceProfile::Normal, launch, window, cx);
    }

    pub(crate) fn handle_new_tab(
        &mut self,
        _: &NewTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_hosts.active() {
            self.run_remote_action("new_tab".into(), None, cx);
        } else if let Some(idx) = self.shown_workspace_idx() {
            self.open_shell_tab(idx, window, cx);
        }
    }

    fn tab_source(&self, idx: usize, cx: &gpui::App) -> Option<gpui::Entity<TerminalView>> {
        let tab = self.workspaces.get(idx)?.active_tab();
        let pane = crate::tab_text::shown_pane(tab, self.layout.focused_pane_of_app_tab(tab.id))?;
        pane.read(cx).active_terminal_opt().cloned()
    }

    pub(crate) fn inherited_tab_cwd(&self, idx: usize, cx: &gpui::App) -> Option<PathBuf> {
        self.tab_source(idx, cx)?.read(cx).inherited_cwd()
    }

    pub(crate) fn open_root_tab(
        &mut self,
        ws_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = self.workspaces.get(ws_idx).filter(|ws| !ws.cwd.is_empty()) else {
            return;
        };
        self.open_shell_in(ws_idx, Some(PathBuf::from(&ws.cwd)), window, cx);
    }

    pub(crate) fn open_shell_tab(
        &mut self,
        ws_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = self.workspaces.get(ws_idx) else {
            return;
        };
        let source = self.tab_source(ws_idx, cx);
        let cwd = source
            .as_ref()
            .and_then(|view| view.read(cx).inherited_cwd());
        if let Some(view) = source {
            let terminal = &view.read(cx).terminal;
            if !terminal.names_files_elsewhere()
                && terminal.exited.is_none()
                && terminal.child_pid != 0
                && terminal
                    .reported_cwd
                    .as_deref()
                    .and_then(paneflow_launch::cwd::reported_folder)
                    .is_none()
            {
                let id = ws.id;
                let child = terminal.child_pid;
                let foreground = terminal
                    .pane_facts
                    .foreground
                    .as_ref()
                    .map(|process| process.pid);
                cx.spawn_in(window, async move |this, cx| {
                    let live = smol::unblock(move || {
                        paneflow_launch::cwd::process_folder(foreground, child)
                    })
                    .await;
                    let _ = this.update_in(cx, |app, window, cx| {
                        if let Some(idx) = app.workspaces.iter().position(|ws| ws.id == id) {
                            app.open_shell_in(idx, live.or(cwd), window, cx);
                        }
                    });
                })
                .detach();
                return;
            }
        }
        self.open_shell_in(ws_idx, cwd, window, cx);
    }

    fn open_shell_in(
        &mut self,
        ws_idx: usize,
        cwd: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_rename(cx);
        self.dismiss_transient_surfaces();
        if self.pane_palette_fills_active_tab(ws_idx) {
            self.pane_palette = None;
        }
        self.open_tab_with_surface(
            ws_idx,
            TerminalSurfaceProfile::Normal,
            SurfaceLaunch {
                cwd,
                ..Default::default()
            },
            window,
            cx,
        );
    }

    pub(crate) fn handle_next_tab(
        &mut self,
        _: &NextTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cycle_shown_tab("next_tab", 1, window, cx);
    }

    pub(crate) fn handle_previous_tab(
        &mut self,
        _: &PreviousTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cycle_shown_tab("previous_tab", -1, window, cx);
    }

    fn cycle_shown_tab(
        &mut self,
        action: &str,
        step: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_hosts.active() {
            self.run_remote_action(action.into(), None, cx);
            return;
        }
        let Some(ws) = self.active_workspace() else {
            return;
        };
        let count = ws.tab_count();
        if count < 2 {
            return;
        }
        let current = ws.active_tab_idx() as isize;
        let next = (current + step).rem_euclid(count as isize) as usize;
        if let Some(idx) = self.shown_workspace_idx() {
            self.focus_workspace_tab(idx, next, window, cx);
        }
        cx.notify();
    }

    pub(crate) fn select_workspace_tab(
        &mut self,
        ws_idx: usize,
        tab_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remote_hosts.local();
        if self
            .workspaces
            .get(ws_idx)
            .is_none_or(|ws| tab_idx >= ws.tab_count())
        {
            return;
        }
        self.commit_rename(cx);
        self.dismiss_transient_surfaces();
        self.focus_workspace_tab(ws_idx, tab_idx, window, cx);
        cx.notify();
    }

    pub(crate) fn focus_workspace_tab(
        &mut self,
        ws_idx: usize,
        tab_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tab_strip.close_sidebar();
        let shown = self.shown_workspace_idx() == Some(ws_idx);
        let pending = self.pending_pane_focus.clone();
        self.select_tab_through_model(ws_idx, tab_idx, cx);
        if shown {
            self.pending_pane_focus = pending;
            self.workspaces[ws_idx].focus_first(window, cx);
        } else if ws_idx < self.workspaces.len() {
            self.pending_pane_focus = pending;
            self.after_workspace_activated(
                ws_idx,
                true,
                crate::app::workspace_ops::WorkspaceFocusTarget::FirstPane,
                window,
                cx,
            );
        }
        if self.pane_palette_fills_active_tab(ws_idx) {
            window.focus(&self.pane_palette_focus, cx);
        }
    }

    pub(crate) fn sync_terminal_visibility(&self, cx: &mut App) {
        sync_terminal_visibility(&self.workspaces, self.shown_workspace_idx(), cx);
        if let Some(remote) = self.shown_remote_workspace() {
            sync_terminal_visibility(std::slice::from_ref(remote), Some(0), cx);
        }
    }

    pub(crate) fn close_workspace_tab(
        &mut self,
        ws_idx: usize,
        tab_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .workspaces
            .get(ws_idx)
            .and_then(|ws| ws.tabs().get(tab_idx))
            .is_none()
        {
            return;
        }
        self.request_close(CloseTarget::Tab { ws_idx, tab_idx }, Some(window), cx);
    }

    pub(crate) fn remove_workspace_tab(
        &mut self,
        ws_idx: usize,
        tab_idx: usize,
        keep_sessions: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.workspaces.get(ws_idx).map(|ws| ws.id) else {
            return;
        };
        let Some(closed) = self.close_tab_through_model(ws_idx, tab_idx, keep_sessions, cx) else {
            if self.workspaces.get(ws_idx).is_some_and(|ws| ws.id == ws_id) {
                self.prune_parked_diff_docks(cx);
                self.prune_worktree_states();
            }
            return;
        };
        if self
            .renaming_tab
            .is_some_and(|key| key.workspace_id == ws_id)
        {
            self.renaming_tab = None;
        }
        self.dismiss_transient_surfaces();
        self.settle_layout_focus(window, cx);
        self.prune_parked_diff_docks(cx);
        self.prune_worktree_states();
        self.show_tab_closed_toast(closed.get(), cx);
    }

    pub(crate) fn reopen_closed_tab(
        &mut self,
        tab_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.undo_close_through_model(Some(paneflow_layout::TabId(tab_id)), window, cx);
    }

    pub(crate) fn handle_close_tab(
        &mut self,
        _: &CloseTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_hosts.active() {
            self.run_remote_action("close_tab".into(), None, cx);
            return;
        }
        let Some(tab_idx) = self.active_workspace().map(|ws| ws.active_tab_idx()) else {
            return;
        };
        if let Some(idx) = self.shown_workspace_idx() {
            self.close_workspace_tab(idx, tab_idx, window, cx);
        }
    }

    pub(crate) fn begin_tab_rename(
        &mut self,
        ws_idx: usize,
        tab_idx: usize,
        cx: &mut Context<Self>,
    ) {
        self.commit_rename(cx);
        let Some(ws) = self.workspaces.get(ws_idx) else {
            return;
        };
        let Some((key, title)) = crate::TabKey::of(ws, tab_idx).zip(
            ws.tabs()
                .get(tab_idx)
                .map(|tab| tab.name().unwrap_or_default().to_string()),
        ) else {
            return;
        };
        self.rename_input
            .update(cx, |input, cx| input.set_value(title, cx));
        self.renaming_tab = Some(key);
        cx.notify();
    }

    pub(crate) fn reset_tab_name(&mut self, ws_idx: usize, tab_idx: usize, cx: &mut Context<Self>) {
        if self.rename_tab_through_model(ws_idx, tab_idx, None, cx) {
            cx.notify();
        }
    }

    pub(crate) fn reorder_workspace_tab(
        &mut self,
        drag: &TabDrag,
        target_ws_idx: usize,
        target_idx: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = self.workspaces.get(target_ws_idx) else {
            return;
        };
        if ws.id != drag.workspace_id {
            return;
        }
        let Some(from) = ws.tabs().iter().position(|tab| tab.id == drag.tab_id) else {
            return;
        };
        if from == target_idx {
            return;
        }
        self.adopt_layout(cx);
        let Some(tab) = self.layout_tab_id(drag.tab_id) else {
            return;
        };
        let _ = self.apply_layout_op(
            paneflow_layout::Op::ReorderTab {
                tab,
                to: target_idx,
            },
            cx,
        );
    }

    pub(crate) fn move_tab_to_workspace(
        &mut self,
        drag: &TabDrag,
        dest_ws_idx: usize,
        insert_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source_ws_idx) = self
            .workspaces
            .iter()
            .position(|ws| ws.id == drag.workspace_id)
        else {
            return;
        };
        if source_ws_idx == dest_ws_idx {
            return;
        }
        let Some(dest) = self.workspaces.get(dest_ws_idx) else {
            return;
        };
        if !dest.can_open_tab() {
            self.show_toast("Tab limit reached for this workspace", cx);
            return;
        }
        let source = &self.workspaces[source_ws_idx];
        if source.tabs().iter().all(|tab| tab.id != drag.tab_id) {
            return;
        }
        self.adopt_layout(cx);
        let (Some(model_tab), Some(workspace)) = (
            self.layout_tab_id(drag.tab_id),
            self.layout_workspace_id(self.workspaces[dest_ws_idx].id),
        ) else {
            return;
        };
        if self
            .apply_layout_op(
                paneflow_layout::Op::MoveTab {
                    tab: model_tab,
                    workspace,
                    index: Some(insert_idx),
                    before: None,
                    focus: true,
                },
                cx,
            )
            .is_err()
        {
            log::warn!("tab move: destination refused the tab after the cap check");
            return;
        }
        let Some(dest_ws_idx) = self
            .workspaces
            .iter()
            .position(|ws| self.layout_workspace_id(ws.id) == Some(workspace))
        else {
            return;
        };
        self.renaming_tab = None;
        self.show_the_moved_tab(dest_ws_idx, window, cx);
    }

    pub(crate) fn rehome_panes(
        &self,
        panes: &[Entity<PaneGroup>],
        dest_ws_idx: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(dest) = self.workspaces.get(dest_ws_idx) else {
            return;
        };
        let durable = dest.durable_id.clone();
        let sessions = sessions_of(panes, cx);
        if sessions.is_empty() {
            return;
        }
        #[cfg(test)]
        if crate::app::fake_host::installed(cx) {
            for session in sessions {
                crate::app::fake_host::record(
                    cx,
                    crate::app::fake_host::HostRequest::Assign {
                        session,
                        workspace: durable.clone(),
                    },
                );
            }
            return;
        }
        cx.background_executor()
            .spawn(async move {
                crate::terminal::host_link::assign_workspace(&sessions, &durable);
            })
            .detach();
    }

    fn show_the_moved_tab(&mut self, ws_idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.workspaces[ws_idx].sidebar_expanded = true;
        if self.layout.sync.is_live() {
            return;
        }
        let tab_idx = self.workspaces[ws_idx].active_tab_idx();
        self.focus_workspace_tab(ws_idx, tab_idx, window, cx);
    }

    pub(crate) fn hand_surfaces_between(
        &mut self,
        left: u64,
        joined: u64,
        surfaces: &std::collections::HashSet<u64>,
    ) {
        let position = |id| self.workspaces.iter().position(|ws| ws.id == id);
        let (Some(left), Some(joined)) = (position(left), position(joined)) else {
            return;
        };
        if let Ok([source, dest]) = self.workspaces.get_disjoint_mut([left, joined]) {
            source.hand_surfaces_to(dest, surfaces);
        }
    }

    pub(crate) fn move_pane_to_new_tab(
        &mut self,
        pane_id: u64,
        dest_ws_idx: usize,
        insert_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_to_new_tab(pane_id, None, dest_ws_idx, insert_idx, window, cx);
    }

    pub(crate) fn move_surface_to_new_tab(
        &mut self,
        drag: &crate::pane_drag::SurfaceDrag,
        dest_ws_idx: usize,
        insert_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let surface = Some(drag.surface_id);
        self.move_to_new_tab(drag.pane_id, surface, dest_ws_idx, insert_idx, window, cx);
    }

    fn move_to_new_tab(
        &mut self,
        pane_id: u64,
        only: Option<u64>,
        dest_ws_idx: usize,
        insert_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((src_ws_idx, src_tab_idx, pane)) =
            self.workspaces.iter().enumerate().find_map(|(ws_idx, ws)| {
                ws.tabs().iter().enumerate().find_map(|(tab_idx, tab)| {
                    tab.collect_panes()
                        .into_iter()
                        .find(|p| p.entity_id().as_u64() == pane_id)
                        .map(|p| (ws_idx, tab_idx, p))
                })
            })
        else {
            return;
        };

        let moved: Vec<PaneSurface> = pane
            .read(cx)
            .surfaces()
            .filter(|surface| only.is_none_or(|only| surface.entity_id() == only))
            .cloned()
            .collect();
        if moved.is_empty() {
            return;
        }
        let whole = moved.len() == pane.read(cx).panes().len();

        if whole
            && src_ws_idx == dest_ws_idx
            && self.workspaces[src_ws_idx]
                .tabs()
                .get(src_tab_idx)
                .is_some_and(|tab| tab.pane_count() <= 1)
        {
            return;
        }

        if !self
            .workspaces
            .get(dest_ws_idx)
            .is_some_and(|ws| ws.can_open_tab())
        {
            self.show_toast("Tab limit reached for this workspace", cx);
            return;
        }
        let source_tab = self.workspaces[src_ws_idx]
            .tabs()
            .get(src_tab_idx)
            .map(|tab| (tab.id, whole && tab.pane_count() <= 1));
        self.adopt_layout(cx);
        let (Some(model_pane), Some(workspace)) = (
            if whole {
                self.layout_pane_id(&pane)
            } else {
                self.layout_place_of_surface(&moved[0])
            },
            self.layout_workspace_id(self.workspaces[dest_ws_idx].id),
        ) else {
            return;
        };
        let new_tab = paneflow_layout::TabId(self.reserve_layout_id());
        if self
            .apply_layout_op(
                paneflow_layout::Op::MovePaneToNewTab {
                    pane: model_pane,
                    workspace,
                    tab: new_tab,
                    index: Some(insert_idx),
                },
                cx,
            )
            .is_err()
        {
            return;
        }
        let Some(dest_ws_idx) = self
            .workspaces
            .iter()
            .position(|ws| self.layout_workspace_id(ws.id) == Some(workspace))
        else {
            return;
        };
        if let (Some((from, true)), Some(to)) = (source_tab, self.layout_app_tab_id(new_tab)) {
            self.transfer_diff_dock(from, to);
        }
        self.show_the_moved_tab(dest_ws_idx, window, cx);
    }
}

fn sessions_of(panes: &[Entity<PaneGroup>], cx: &App) -> Vec<paneflow_config::schema::SessionId> {
    panes
        .iter()
        .flat_map(|pane| pane.read(cx).terminals())
        .map(|terminal| terminal.read(cx).terminal.session_id.clone())
        .collect()
}

pub(crate) fn sync_terminal_visibility(
    workspaces: &[crate::workspace::Workspace],
    shown: Option<usize>,
    cx: &mut App,
) {
    let mut hidden_in_motion = Vec::new();
    for (ws_idx, ws) in workspaces.iter().enumerate() {
        let active_tab = ws.active_tab_idx();
        for (tab_idx, tab) in ws.tabs().iter().enumerate() {
            let tab_shown = shown == Some(ws_idx) && tab_idx == active_tab;
            for pane_entity in tab.collect_panes() {
                let pane = pane_entity.read(cx);
                let pane_shown = tab_shown && tab.shows_pane(&pane_entity);
                let active = pane.active_surface_idx();
                for (idx, surface) in pane.surfaces().enumerate() {
                    if let Some(terminal) = surface.as_terminal()
                        && terminal.read(cx).set_shown(pane_shown && idx == active)
                    {
                        hidden_in_motion.push(terminal.clone());
                    }
                }
            }
        }
    }
    for terminal in hidden_in_motion {
        terminal.update(cx, |view, _| view.land_hidden_scroll_motion());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn only_the_front_surface_of_the_shown_tab_publishes_at_full_rate(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut cx = cx.add_empty_window();
        let cx = &mut cx;
        let terminal = |cx: &mut gpui::VisualTestContext| {
            cx.new(|cx| TerminalView::display_only_for_test(1, cx))
        };
        let (front, behind, other_tab, other_workspace) =
            (terminal(cx), terminal(cx), terminal(cx), terminal(cx));
        let stacked = cx.new(|cx| {
            PaneGroup::holding(
                vec![
                    PaneSurface::Terminal(behind.clone()),
                    PaneSurface::Terminal(front.clone()),
                ],
                1,
                1,
                cx,
            )
        });
        let second_tab_pane = cx.new(|cx| PaneGroup::new(other_tab.clone(), 1, cx));
        let second_workspace_pane = cx.new(|cx| PaneGroup::new(other_workspace.clone(), 2, cx));
        let mut first = crate::workspace::Workspace::with_id(1, "first", stacked.clone());
        let mut tabs = first.take_tabs();
        tabs.push(crate::workspace::Tab::new(
            "second",
            Some(LayoutTree::Leaf(second_tab_pane)),
        ));
        first.project_tabs(tabs, 0);
        let workspaces = vec![
            first,
            crate::workspace::Workspace::with_id(2, "second", second_workspace_pane),
        ];
        let shown = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                [&front, &behind, &other_tab, &other_workspace]
                    .map(|terminal| terminal.read(cx).is_shown())
            })
        };

        cx.update(|_, cx| sync_terminal_visibility(&workspaces, Some(0), cx));
        assert_eq!(shown(cx), [true, false, false, false]);

        cx.update(|_, cx| sync_terminal_visibility(&workspaces, Some(1), cx));
        assert_eq!(shown(cx), [false, false, false, true]);

        stacked.update(cx, |pane, cx| pane.activate_surface(0, cx));
        cx.update(|_, cx| sync_terminal_visibility(&workspaces, Some(0), cx));
        assert_eq!(shown(cx), [false, true, false, false]);
    }

    #[gpui::test]
    fn moved_panes_name_every_stacked_session(cx: &mut gpui::TestAppContext) {
        let mut cx = cx.add_empty_window();
        let cx = &mut cx;
        let front = cx.new(|cx| TerminalView::display_only_for_test(1, cx));
        let behind = cx.new(|cx| TerminalView::display_only_for_test(1, cx));
        let other = cx.new(|cx| TerminalView::display_only_for_test(1, cx));
        let stacked = cx.new(|cx| {
            PaneGroup::holding(
                vec![
                    PaneSurface::Terminal(behind.clone()),
                    PaneSurface::Terminal(front.clone()),
                ],
                1,
                1,
                cx,
            )
        });
        let single = cx.new(|cx| PaneGroup::new(other.clone(), 1, cx));

        let sessions = cx.update(|_, cx| sessions_of(&[stacked.clone(), single.clone()], cx));

        cx.update(|_, cx| {
            let mut expected: Vec<_> = [&behind, &front, &other]
                .iter()
                .map(|terminal| terminal.read(cx).terminal.session_id.clone())
                .collect();
            let mut got = sessions.clone();
            expected.sort_by_key(ToString::to_string);
            got.sort_by_key(ToString::to_string);
            assert_eq!(got, expected);
        });
    }

    #[test]
    fn the_install_command_names_the_program_in_the_words_of_each_shell() {
        for (shell, command) in [
            (
                r"C:\Windows\System32\cmd.exe",
                r#""/a b/it's" server install "ssh://lab""#,
            ),
            ("pwsh", r"& '/a b/it''s' server install 'ssh://lab'"),
            ("/usr/bin/nu", r#"^"/a b/it's" server install "ssh://lab""#),
            ("/bin/zsh", r"'/a b/it'\''s' server install 'ssh://lab'"),
        ] {
            let typed = super::install_command(shell, "/a b/it's".as_ref(), "ssh://lab");
            assert_eq!(typed, command, "{shell}");
        }
    }
}
