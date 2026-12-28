use std::path::{Component, Path, PathBuf};

use gpui::{App, AppContext, Context};

use crate::PaneFlowApp;
use crate::terminal::TerminalView;
use crate::workspace::Workspace;

const ATTACHED_EXIT_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

const ATTACHED_EXIT_POLL: std::time::Duration = std::time::Duration::from_millis(20);

const RESTORE_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

const RESTORE_REPROBE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

impl PaneFlowApp {
    #[cfg(test)]
    pub(crate) fn build_session_state(&self, cx: &App) -> paneflow_config::schema::SessionState {
        paneflow_config::schema::SessionState {
            next_layout_id: Some(self.next_layout_id()),
            layout_revision: Some(self.layout_model_revision()),
            version: paneflow_config::schema::SESSION_SCHEMA_VERSION,
            active_workspace: self.active_idx,
            active_space: self.active_space.clone(),
            workspaces: self
                .workspaces
                .iter()
                .map(|ws| paneflow_config::schema::WorkspaceSession {
                    layout_id: self.workspace_layout_id(ws),
                    id: Some(ws.durable_id.clone()),
                    title: ws.title.clone(),
                    cwd: ws.cwd.clone(),
                    tabs: ws
                        .serialize_tabs_without_scrollback(cx)
                        .into_iter()
                        .zip(ws.tabs())
                        .map(|(mut tab_session, tab)| {
                            tab_session.layout_ids = self.tab_layout_ids(tab, cx);
                            tab_session.dock = self.dock_session_for_tab(
                                tab.id,
                                &ws.cwd,
                                tab.files_sidebar_open,
                                cx,
                            );
                            tab_session.pull_request = self.tab_pull_request(ws, tab).map(|pr| {
                                paneflow_config::schema::PullRequestSession {
                                    branch: self.tab_row_branch(ws, tab),
                                    number: pr.number,
                                    state: pr.state.wire_str().to_string(),
                                }
                            });
                            tab_session
                        })
                        .collect(),
                    active_tab: ws.active_tab_idx(),
                    detached: Vec::new(),
                    legacy_layout: None,
                    custom_buttons: ws.custom_buttons.clone(),
                    expanded_paths: persisted_expanded_paths(&ws.cwd, &ws.files_expanded),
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
                    space: ws.space.clone(),
                })
                .collect(),
        }
    }

    pub(crate) fn save_session(&mut self, cx: &mut Context<Self>) {
        self.publish_space_directories();
        if self.session_exit_pending {
            return;
        }
        self.record_window_layout(cx);
        if self.layout_is_attached() {
            self.adopt_layout(cx);
        }
    }

    pub(crate) fn settle_the_opened_layout(
        &mut self,
        probes_folders: bool,
        cx: &mut Context<Self>,
    ) {
        let released = crate::app::spaces::release_undeclared_spaces(
            &mut self.workspaces,
            &mut self.active_space,
            &mut self.space_last_shown,
            &self.cached_config,
        );
        if released > 0 {
            log::info!(
                "session restore: {released} reference(s) to undeclared spaces fall back to the default space"
            );
        }
        self.recall_docks(cx);
        if !self.workspaces.is_empty() {
            let paths =
                crate::app::recents::restored_session_paths(&self.workspaces, self.active_idx);
            self.record_recent_workspaces(&paths, cx);
            let shown_terminals = self.attached_terminals(cx);
            self.track_resume_batch(shown_terminals, cx);
        }
        self.prune_restored_worktrees(cx);
        if probes_folders {
            self.spawn_restore_probe(cx);
            self.refresh_pull_requests(cx);
        }
        self.save_session(cx);
        crate::startup_trace::mark("workspaces_restored");
    }

    fn recall_docks(&mut self, cx: &mut Context<Self>) {
        let docks: Vec<Vec<Option<paneflow_config::schema::DockSession>>> = self
            .workspaces
            .iter()
            .map(|ws| {
                ws.tabs()
                    .iter()
                    .map(|tab| {
                        let id = self.layout_tab_id(tab.id)?;
                        crate::window_state::loaded_dock(id.0)
                            .or_else(|| self.dock_saved_with_the_layout(id))
                    })
                    .collect()
            })
            .collect();
        for (ws, docks) in self.workspaces.iter_mut().zip(docks) {
            for (tab, dock) in ws.tabs_mut().iter_mut().zip(docks) {
                tab.files_sidebar_open = dock.as_ref().is_some_and(|dock| dock.tree);
                tab.restored_dock = dock;
            }
        }
        self.restore_dock_sessions(cx);
    }

    fn prune_restored_worktrees(&self, cx: &mut Context<Self>) {
        let mut roots: Vec<PathBuf> = self
            .workspaces
            .iter()
            .flat_map(|ws| ws.managed_worktrees.iter().map(|wt| wt.repo_root.clone()))
            .collect();
        roots.sort();
        roots.dedup();
        if roots.is_empty() {
            return;
        }
        let pruned = smol::unblock(move || {
            let prune = |root: PathBuf| match crate::workspace::worktree::prune(&root) {
                Ok(kept) => kept,
                Err(error) => {
                    log::debug!("worktree prune skipped for {}: {error}", root.display());
                    Vec::new()
                }
            };
            roots.into_iter().flat_map(prune).collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let kept = pruned.await;
            let _ = this.update(cx, |app, cx| {
                for told in kept {
                    app.show_toast(told, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn window_layout_state(&self, cx: &App) -> crate::window_state::WindowLayoutState {
        let mut docks = Vec::new();
        for ws in &self.workspaces {
            for tab in ws.tabs() {
                let Some(layout_tab) = self.layout_tab_id(tab.id) else {
                    continue;
                };
                if let Some(dock) =
                    self.dock_session_for_tab(tab.id, &ws.cwd, tab.files_sidebar_open, cx)
                {
                    docks.push(crate::window_state::PersistedDock {
                        tab: layout_tab.0,
                        dock,
                    });
                }
            }
        }
        crate::window_state::WindowLayoutState { docks }
    }

    fn record_window_layout(&self, cx: &mut Context<Self>) {
        if crate::window_state::record_layout(self.window_layout_state(cx)) {
            cx.background_spawn(async { crate::window_state::save() })
                .detach();
        }
    }

    pub(crate) fn save_session_before_exit(
        &mut self,
        cx: &mut Context<Self>,
        on_saved: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        self.save_session_before_exit_as(false, cx, on_saved);
    }

    pub(crate) fn save_stopped_session_before_exit(
        &mut self,
        cx: &mut Context<Self>,
        on_saved: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        self.save_session_before_exit_as(true, cx, on_saved);
    }

    fn save_session_before_exit_as(
        &mut self,
        forget_sessions: bool,
        cx: &mut Context<Self>,
        on_saved: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        if self.session_exit_pending {
            return;
        }
        self.session_exit_pending = true;
        self.record_window_layout(cx);
        if self.layout_is_attached() {
            self.adopt_layout(cx);
            if forget_sessions {
                self.unbind_layout_sessions(cx);
            }
        }
        cx.spawn(async move |this, cx| {
            let deadline = std::time::Instant::now() + ATTACHED_EXIT_WAIT;
            while std::time::Instant::now() < deadline {
                let Ok(drained) = this.update(cx, |app, _| app.layout_sync_drained()) else {
                    return;
                };
                if drained {
                    break;
                }
                smol::Timer::after(ATTACHED_EXIT_POLL).await;
            }
            smol::unblock(crate::window_state::save).await;
            let _ = this.update(cx, |app, cx| {
                app.session_exit_pending = false;
                on_saved(app, cx);
            });
        })
        .detach();
    }

    pub(crate) fn spawn_restore_probe(&self, cx: &mut Context<Self>) {
        let mut paths: Vec<PathBuf> = self
            .workspaces
            .iter()
            .flat_map(|ws| {
                std::iter::once(PathBuf::from(&ws.cwd))
                    .chain(ws.tabs().iter().filter_map(|tab| tab.worktree.clone()))
            })
            .filter(|path| !path.as_os_str().is_empty())
            .collect();
        paths.sort();
        paths.dedup();
        if paths.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx: &mut gpui::AsyncApp| {
            let mut pending = paths;
            loop {
                let states = crate::fs_probe::probe_dirs(
                    pending,
                    RESTORE_PROBE_TIMEOUT,
                    std::path::Path::is_dir,
                )
                .await;
                let missing: Vec<PathBuf> = states
                    .iter()
                    .filter(|(_, state)| *state == crate::fs_probe::DirProbe::Missing)
                    .map(|(path, _)| path.clone())
                    .collect();
                pending = states
                    .into_iter()
                    .filter(|(_, state)| *state == crate::fs_probe::DirProbe::Unresolved)
                    .map(|(path, _)| path)
                    .collect();
                if !missing.is_empty()
                    && this
                        .update(cx, |app, cx| app.drop_missing_restored_paths(&missing, cx))
                        .is_err()
                {
                    return;
                }
                if pending.is_empty() {
                    return;
                }
                log::warn!(
                    "session restore: {} saved folder(s) did not answer within {} s; probing again in {} s",
                    pending.len(),
                    RESTORE_PROBE_TIMEOUT.as_secs(),
                    RESTORE_REPROBE_INTERVAL.as_secs()
                );
                smol::Timer::after(RESTORE_REPROBE_INTERVAL).await;
            }
        })
        .detach();
    }

    pub(crate) fn report_an_unreadable_sandbox_list(&self, cx: &mut Context<Self>) {
        let Some(home) = paneflow_home::paneflow_home() else {
            return;
        };
        cx.spawn(async move |this, cx: &mut gpui::AsyncApp| {
            let notice =
                smol::unblock(move || crate::sandbox_panes::unreadable_list_notice(&home)).await;
            if let Some(notice) = notice {
                let _ = this.update(cx, |_, cx| {
                    show_session_message(
                        "Paneflow cannot read its list of sandboxed folders",
                        &notice,
                        cx,
                    )
                });
            }
        })
        .detach();
    }

    fn drop_missing_restored_paths(&mut self, missing: &[PathBuf], cx: &mut Context<Self>) {
        let plan = restored_path_fallbacks(&self.workspaces, missing);
        for &(ws_idx, tab_idx) in &plan.unbound_tabs {
            log::warn!("session restore: a tab worktree is gone; unbinding the tab");
            self.set_tab_worktree(ws_idx, tab_idx, None, cx);
        }
        for &ws_idx in &plan.orphaned_workspaces {
            log::warn!(
                "session restore: workspace folder {} is not a directory; the workspace keeps it",
                self.workspaces[ws_idx].cwd
            );
        }
        let Some(notice) = orphaned_workspaces_notice(&self.workspaces, &plan) else {
            return;
        };
        self.show_toast(notice, cx);
        cx.notify();
    }

    pub(crate) fn build_restored_surface(
        workspace_id: u64,
        surface: &paneflow_config::schema::SurfaceDefinition,
        fallback_cwd: &std::path::Path,
        cx: &mut Context<Self>,
    ) -> crate::pane::PaneSurface {
        use std::path::PathBuf;

        if let Some(view) = crate::surface_ui::view_without_terminal(surface, cx) {
            return view;
        }

        let cwd = resolved_surface_cwd(surface.cwd.as_deref(), fallback_cwd);

        let restore_conversations = crate::config_snapshot::current(cx)
            .agents
            .clone()
            .unwrap_or_default()
            .resolved_restore_conversations();
        let agent_session = crate::terminal::view::conversation::restorable_agent_session(
            surface.agent_session.clone(),
        );
        let conversation_cwd = agent_session
            .as_ref()
            .filter(|_| restore_conversations)
            .and_then(|recorded| recorded.cwd.as_deref())
            .map(PathBuf::from);

        let start = crate::terminal::view::SurfaceStart::from(surface);
        let t = match surface.session.clone() {
            Some(session) => cx.new(|cx| {
                TerminalView::attach_restored(workspace_id, Some(cwd), start, session, cx)
            }),
            None => cx.new(|cx| {
                TerminalView::spawned(
                    workspace_id,
                    match conversation_cwd {
                        Some(recorded_cwd) => crate::workspace::SpawnCwd {
                            cwd: Some(recorded_cwd),
                            confine_to: None,
                            fallback: dirs::home_dir(),
                        },
                        None => crate::workspace::SpawnCwd {
                            cwd: Some(cwd),
                            confine_to: None,
                            fallback: Some(fallback_cwd.to_path_buf()),
                        },
                    },
                    start,
                    paneflow_config::schema::TerminalSurfaceProfile::Normal,
                    cx,
                )
            }),
        };
        if let Some(ref scrollback) = surface.scrollback {
            if surface.session.is_some() {
                t.update(cx, |view, _cx| {
                    view.defer_restore_scrollback(scrollback.clone());
                });
            } else {
                t.read(cx).restore_scrollback(scrollback);
            }
        }
        if let Some(ref custom) = surface.custom_name {
            t.update(cx, |view, _cx| {
                view.terminal.custom_name = Some(custom.clone());
            });
        }
        if let Some(agent) = surface
            .agent
            .as_deref()
            .and_then(crate::agent_launcher::TerminalAgent::from_tag)
        {
            t.update(cx, |view, _cx| {
                view.terminal.detected_agent = Some(agent);
                view.terminal.agent_confirmed = false;
            });
        }
        if let Some(size) = surface
            .font_size
            .and_then(crate::terminal::element::sanitize_font_override)
        {
            t.update(cx, |view, _cx| {
                view.terminal.font_size_override = Some(size);
            });
        }
        t.update(cx, |view, _cx| {
            view.restore_agent_session(agent_session);
            if surface.session.is_some() {
                view.recover_when_restored();
            }
        });
        cx.subscribe(&t, Self::handle_terminal_event).detach();
        crate::pane::PaneSurface::Terminal(t)
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct RestoredPathFallbacks {
    orphaned_workspaces: Vec<usize>,
    unbound_tabs: Vec<(usize, usize)>,
}

fn restored_path_fallbacks(workspaces: &[Workspace], missing: &[PathBuf]) -> RestoredPathFallbacks {
    let mut plan = RestoredPathFallbacks::default();
    for (ws_idx, ws) in workspaces.iter().enumerate() {
        for (tab_idx, tab) in ws.tabs().iter().enumerate() {
            if tab.worktree.as_ref().is_some_and(|wt| missing.contains(wt)) {
                plan.unbound_tabs.push((ws_idx, tab_idx));
            }
        }
        if missing.iter().any(|path| Path::new(&ws.cwd) == path) {
            plan.orphaned_workspaces.push(ws_idx);
        }
    }
    plan
}

fn orphaned_workspaces_notice(
    workspaces: &[Workspace],
    plan: &RestoredPathFallbacks,
) -> Option<String> {
    match plan.orphaned_workspaces.as_slice() {
        [] => None,
        [ws_idx] => Some(format!(
            "The folder of {} is gone; new terminals open in your home folder",
            workspaces[*ws_idx].title
        )),
        many => Some(format!(
            "{} projects lost their folder; new terminals open in your home folder",
            many.len()
        )),
    }
}

fn resolved_surface_cwd(raw: Option<&str>, fallback_cwd: &Path) -> PathBuf {
    raw.filter(|raw| !raw.trim().is_empty())
        .map_or_else(|| fallback_cwd.to_path_buf(), PathBuf::from)
}

#[cfg(test)]
pub(crate) fn shared_session_state(
    mut state: paneflow_config::schema::SessionState,
) -> paneflow_config::schema::SessionState {
    for tab in state
        .workspaces
        .iter_mut()
        .flat_map(|ws| ws.tabs.iter_mut())
    {
        tab.dock = None;
    }
    state
}

pub(crate) fn rehydrate_expanded_path(cwd: &str, rel: &str) -> Option<PathBuf> {
    let rel_path = Path::new(rel);
    if rel_path.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        log::warn!(
            "session restore: dropping expanded_path with traversal/absolute component: {rel:?}"
        );
        return None;
    }
    let base = PathBuf::from(cwd);
    let abs = base.join(rel_path);
    if !abs.starts_with(&base) {
        log::warn!("session restore: dropping expanded_path escaping workspace root: {rel:?}");
        return None;
    }
    Some(abs)
}

pub(crate) fn persisted_expanded_paths(cwd: &str, expanded: &[PathBuf]) -> Vec<String> {
    let mut paths: Vec<String> = expanded
        .iter()
        .filter_map(|p| p.strip_prefix(cwd).ok())
        .map(|rel| rel.to_string_lossy().into_owned())
        .collect();
    paths.sort();
    paths
}

pub(crate) fn show_session_message(title: &str, detail: &str, cx: &mut Context<PaneFlowApp>) {
    let title = title.to_string();
    let detail = detail.to_string();
    cx.defer(move |cx| {
        for handle in cx.windows() {
            if let Some(main) = handle.downcast::<PaneFlowApp>() {
                let _ = main.update(cx, |_, window, cx| {
                    window.activate_window();
                    let answer = window.prompt(
                        gpui::PromptLevel::Critical,
                        &title,
                        Some(&detail),
                        &["OK"],
                        cx,
                    );
                    cx.spawn(async move |_, _| {
                        let _ = answer.await;
                    })
                    .detach();
                });
                break;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rehydrate_expanded_path_keeps_inside_root_and_drops_escapes() {
        assert_eq!(
            rehydrate_expanded_path("/home/u/proj", "src/app"),
            Some(PathBuf::from("/home/u/proj/src/app"))
        );
        assert_eq!(rehydrate_expanded_path("/home/u/proj", "../../etc"), None);
        assert_eq!(rehydrate_expanded_path("/home/u/proj", "/etc/passwd"), None);
        assert_eq!(rehydrate_expanded_path("/home/u/proj", "a/../../b"), None);
    }

    #[test]
    fn persisted_expanded_paths_are_workspace_relative_and_sorted() {
        let root = PathBuf::from("project");
        let cwd = root.to_string_lossy().into_owned();
        let paths = vec![
            root.join("src").join("z"),
            PathBuf::from("outside"),
            root.join("src").join("a"),
        ];

        let expected_a = PathBuf::from("src")
            .join("a")
            .to_string_lossy()
            .into_owned();
        let expected_z = PathBuf::from("src")
            .join("z")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            persisted_expanded_paths(&cwd, &paths),
            vec![expected_a, expected_z]
        );
    }

    #[gpui::test]
    fn a_sandboxed_terminal_keeps_only_its_sandbox_and_its_folder_in_the_layout(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext;

        let cx = cx.add_empty_window();
        let kept = std::collections::HashMap::from([
            (
                paneflow_config::schema::SANDBOX_REQUEST_ENV.to_string(),
                paneflow_config::schema::SANDBOX_REQUEST_PANEFLOW_UNIX_SCOPE.to_string(),
            ),
            (
                paneflow_config::schema::SANDBOX_FOLDER_ENV.to_string(),
                "/work/app".to_string(),
            ),
        ]);
        let terminal = cx.new(|cx| {
            let mut view = crate::terminal::TerminalView::display_only_for_test(1, cx);
            let mut launched = kept.clone();
            launched.insert(
                "AGENT_TOKEN".to_string(),
                "kept-out-of-session-json".to_string(),
            );
            view.launched_with_env_for_test(launched);
            view
        });
        let pane = cx.new(|cx| crate::pane_group::PaneGroup::new(terminal, 1, cx));
        let node = cx
            .update(|_, cx| crate::layout::LayoutTree::Leaf(pane).serialize_without_scrollback(cx));

        let paneflow_config::schema::LayoutNode::Pane { surfaces } = node else {
            panic!("expected a pane");
        };
        assert_eq!(
            surfaces[0].env,
            Some(kept),
            "the restore relaunches the pane sandboxed in its folder, and no other launch variable reaches the disk"
        );
    }

    #[test]
    fn restore_keeps_saved_folders_and_the_probe_flags_the_missing_ones() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let valid = tmp.path().to_path_buf();
        let missing = tmp.path().join("missing");
        let gone_worktree = tmp.path().join("gone-wt");
        let surface_fallback = tmp.path().join("fallback");
        assert_eq!(
            resolved_surface_cwd(None, &surface_fallback),
            surface_fallback,
            "absent surface cwd falls back to workspace cwd"
        );

        let workspaces = vec![
            Workspace::restored_with_id(1, "live", valid.clone(), vec![], 0),
            Workspace::restored_with_id(
                2,
                "gone",
                missing.clone(),
                vec![crate::workspace::Tab::restored(
                    None,
                    None,
                    Some(gone_worktree.clone()),
                )],
                0,
            ),
        ];
        let states = smol::block_on(crate::fs_probe::probe_dirs(
            vec![valid, missing, gone_worktree],
            RESTORE_PROBE_TIMEOUT,
            Path::is_dir,
        ));
        let missing_paths: Vec<PathBuf> = states
            .into_iter()
            .filter(|(_, state)| *state == crate::fs_probe::DirProbe::Missing)
            .map(|(path, _)| path)
            .collect();
        assert_eq!(
            restored_path_fallbacks(&workspaces, &missing_paths),
            RestoredPathFallbacks {
                orphaned_workspaces: vec![1],
                unbound_tabs: vec![(1, 0)],
            }
        );
    }

    #[test]
    fn a_workspace_whose_folder_is_gone_keeps_it_and_shows_no_git_state() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let gone = tmp.path().join("cmux");

        let workspaces = vec![Workspace::restored_with_id(
            1,
            "cmux",
            gone.clone(),
            vec![],
            0,
        )];
        let plan = restored_path_fallbacks(&workspaces, std::slice::from_ref(&gone));
        assert_eq!(
            orphaned_workspaces_notice(&workspaces, &plan).as_deref(),
            Some("The folder of cmux is gone; new terminals open in your home folder")
        );
        assert_eq!(
            orphaned_workspaces_notice(&workspaces, &RestoredPathFallbacks::default()),
            None
        );

        let shown_cwd = workspaces[0].cwd.clone();
        let (_, is_repo) = crate::workspace::detect_branch(&shown_cwd);
        let stats = crate::workspace::GitDiffStats::from_cwd(&shown_cwd);
        assert_eq!(
            (PathBuf::from(&shown_cwd), is_repo, stats.insertions),
            (gone, false, 0),
            "a workspace whose folder is gone keeps its saved folder and shows no git state"
        );
    }
}
