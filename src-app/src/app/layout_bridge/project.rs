use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui::{Context, Entity, SharedString};
use paneflow_layout::{Direction, Node};

use crate::PaneFlowApp;
use crate::layout::{LayoutChild, LayoutTree, SplitCells, SplitDirection};
use crate::pane::PaneSurface;
use crate::pane_group::PaneGroup;
use crate::workspace::{FloatingLayer, Tab, Workspace};

impl PaneFlowApp {
    pub(super) fn project_layout(&mut self, cx: &mut Context<Self>) {
        let state = self.layout.model.state().clone();
        let mut previous: HashMap<u64, Workspace> = std::mem::take(&mut self.workspaces)
            .into_iter()
            .map(|ws| (ws.id, ws))
            .collect();
        let had_workspaces = !previous.is_empty();
        let mut tabs_removed = false;
        let mut projected = Vec::with_capacity(state.workspaces.len());
        for model_ws in &state.workspaces {
            let known = self
                .layout
                .app_workspace_id(model_ws.id)
                .and_then(|id| previous.remove(&id));
            let staged = self.layout.staged_workspaces.remove(&model_ws.id);
            let (mut ws, minted) = match known.or(staged) {
                Some(ws) => (ws, false),
                None => (
                    Workspace::empty_with_cwd_and_id(
                        crate::workspace::restored_workspace_id_in(
                            model_ws.id.0,
                            model_ws.space.as_ref(),
                        ),
                        model_ws.title.clone(),
                        std::path::PathBuf::from(&model_ws.cwd),
                    ),
                    true,
                ),
            };
            self.layout.workspace_ids.insert(ws.id, model_ws.id);
            self.layout.workspaces.insert(model_ws.id, ws.id);
            ws.title.clone_from(&model_ws.title);
            let moved = ws.cwd != model_ws.cwd;
            ws.cwd.clone_from(&model_ws.cwd);
            if minted || moved {
                Self::spawn_initial_git_stats(ws.id, ws.cwd.clone(), cx);
            }
            adopt_recorded_worktrees(&mut ws, &model_ws.extras.managed_worktrees);
            if minted {
                take_saved_settings(&mut ws, model_ws);
            }
            if ws.space != model_ws.space {
                ws.set_space(model_ws.space.clone());
            }
            if let Some(durable) = model_ws
                .extras
                .durable_id
                .as_ref()
                .filter(|durable| **durable != ws.durable_id)
            {
                ws.set_durable_id(durable.clone());
            }
            let app_ws = ws.id;
            let mut old_tabs: HashMap<u64, Tab> = ws
                .take_tabs()
                .into_iter()
                .map(|tab| (tab.id, tab))
                .collect();
            let mut tabs = Vec::with_capacity(model_ws.tabs.len());
            for model_tab in &model_ws.tabs {
                let known = self
                    .layout
                    .app_tab_id(model_tab.id)
                    .and_then(|id| old_tabs.remove(&id));
                let mut tab = known.unwrap_or_else(|| {
                    let mut tab =
                        Tab::restored(model_tab.name.clone(), None, saved_worktree(model_tab));
                    tab.id = model_tab.id.0;
                    tab.muted = model_tab.extras.muted;
                    tab
                });
                self.layout.tab_ids.insert(tab.id, model_tab.id);
                self.layout.tabs.insert(model_tab.id, tab.id);
                tab.project_name(model_tab.name.as_deref());
                tab.bind_worktree(saved_worktree(model_tab));
                self.project_tab_panes(&mut tab, model_tab, app_ws, cx);
                tabs.push(tab);
            }
            tabs_removed |= !old_tabs.is_empty();
            ws.project_tabs(tabs, model_ws.active_tab);
            projected.push(ws);
        }
        let kept = projected.len();
        projected.extend(previous.into_values());
        self.workspaces = projected;
        self.hand_over_the_moved_terminals(cx);
        let removed = self.workspaces.split_off(kept);
        self.active_idx = state
            .active_workspace
            .min(self.workspaces.len().saturating_sub(1));
        self.active_space = state.active_space.clone();
        if tabs_removed || !removed.is_empty() {
            self.release_removed_workspaces(removed, had_workspaces, cx);
        }
    }

    pub(super) fn project_tab_panes(
        &mut self,
        tab: &mut Tab,
        model_tab: &paneflow_layout::Tab,
        app_ws: u64,
        cx: &mut Context<Self>,
    ) {
        let (root, saved) = self.project_tab_tree(model_tab, app_ws, cx);
        tab.root = root;
        tab.saved_layout = saved;
        tab.floating = self.project_layers(model_tab, app_ws, cx);
        tab.floating_zoomed = model_tab
            .floating_zoomed
            .and_then(|pane| self.layout.pane(pane));
        mark_panes(tab, cx);
    }

    fn hand_over_the_moved_terminals(&mut self, cx: &mut Context<Self>) {
        let mut moves: HashMap<(u64, u64), HashSet<u64>> = HashMap::new();
        for workspace in &self.workspaces {
            let shown_in = workspace.id;
            let on_the_server = self.layout.workspace_id(shown_in);
            for pane in crate::workspace::panes_across(std::slice::from_ref(workspace)) {
                if pane.read(cx).workspace_id != shown_in {
                    pane.update(cx, |pane, cx| {
                        pane.workspace_id = shown_in;
                        cx.notify();
                    });
                }
                let terminals: Vec<_> = pane.read(cx).terminals().cloned().collect();
                for terminal in terminals {
                    let (left, surface) = {
                        let view = terminal.read(cx);
                        (view.launch_workspace_id(), view.surface_id())
                    };
                    if let Some(on_the_server) = on_the_server {
                        terminal.update(cx, |view, _| {
                            view.move_to_workspace(shown_in, on_the_server);
                        });
                    }
                    if left != shown_in {
                        moves.entry((left, shown_in)).or_default().insert(surface);
                    }
                }
            }
        }
        for ((left, joined), surfaces) in moves {
            self.hand_surfaces_between(left, joined, &surfaces);
        }
    }

    fn release_removed_workspaces(
        &mut self,
        removed: Vec<Workspace>,
        had_workspaces: bool,
        cx: &mut Context<Self>,
    ) {
        self.prune_parked_diff_docks(cx);
        self.prune_worktree_states();
        for workspace in &removed {
            if let Some(dir) = workspace.git_dir.clone() {
                self.unwatch_git_dir(&dir);
            }
            if self
                .renaming_tab
                .is_some_and(|key| key.workspace_id == workspace.id)
            {
                self.renaming_tab = None;
            }
        }
        if had_workspaces && self.workspaces.is_empty() && !self.shows_the_walkthrough() {
            let app = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = app.update(cx, |app, cx| app.request_quit(cx));
            });
        }
    }

    fn project_tab_tree(
        &mut self,
        tab: &paneflow_layout::Tab,
        app_ws: u64,
        cx: &mut Context<Self>,
    ) -> (Option<LayoutTree>, Option<LayoutTree>) {
        let Some(root) = &tab.root else {
            return (None, None);
        };
        let Some(full) = self.project_node(root, app_ws, cx) else {
            return (None, None);
        };
        match tab.zoomed.and_then(|pane| self.layout.pane(pane)) {
            Some(pane) => (Some(LayoutTree::Leaf(pane)), Some(full)),
            None => (Some(full), None),
        }
    }

    fn project_layers(
        &mut self,
        tab: &paneflow_layout::Tab,
        app_ws: u64,
        cx: &mut Context<Self>,
    ) -> Vec<FloatingLayer> {
        tab.floating
            .iter()
            .filter_map(|layer| {
                Some(FloatingLayer {
                    id: layer.id,
                    tree: self.project_node(&layer.root, app_ws, cx)?,
                    bounds: layer.bounds,
                    minimized: layer.minimized,
                })
            })
            .collect()
    }

    fn project_node(
        &mut self,
        node: &Node,
        app_ws: u64,
        cx: &mut Context<Self>,
    ) -> Option<LayoutTree> {
        match node {
            Node::Pane(_) | Node::Group(_) => {
                let slot = node.as_slot()?;
                let surfaces: Vec<PaneSurface> = slot
                    .surfaces()
                    .filter_map(|surface| self.layout.surface(surface.id))
                    .collect();
                if surfaces.is_empty() {
                    return None;
                }
                Some(LayoutTree::Leaf(
                    self.project_pane(slot, surfaces, app_ws, cx),
                ))
            }
            Node::Split(split) => {
                let cells = match self.layout.splits.get(&split.id) {
                    Some(cells) => cells.clone(),
                    None => {
                        let cells = SplitCells::new();
                        self.layout.split_ids.insert(cells.key(), split.id);
                        self.layout.splits.insert(split.id, cells.clone());
                        cells
                    }
                };
                let mut children: Vec<LayoutChild> = split
                    .children
                    .iter()
                    .filter_map(|child| {
                        Some(LayoutChild {
                            node: self.project_node(&child.node, app_ws, cx)?,
                            ratio: Rc::new(Cell::new(child.ratio)),
                        })
                    })
                    .collect();
                if children.len() < 2 {
                    return children.pop().map(|child| child.node);
                }
                let direction = match split.direction {
                    Direction::Vertical => SplitDirection::Vertical,
                    Direction::Horizontal => SplitDirection::Horizontal,
                };
                Some(LayoutTree::projected_split(direction, children, &cells))
            }
        }
    }

    fn project_pane(
        &mut self,
        slot: paneflow_layout::Slot<'_>,
        surfaces: Vec<PaneSurface>,
        app_ws: u64,
        cx: &mut Context<Self>,
    ) -> Entity<PaneGroup> {
        let pane = if let Some(pane) = self.layout.pane(slot.id) {
            let active = slot.active;
            pane.update(cx, |pane, cx| pane.project_surfaces(surfaces, active, cx));
            pane
        } else {
            let pane = self.create_pane_with_surfaces(surfaces, slot.active, app_ws, cx);
            self.layout.register_pane(slot.id, pane.clone());
            pane
        };
        self.project_slot_hosts(slot, &pane, cx);
        pane
    }

    pub(super) fn project_host_labels(&self, cx: &mut Context<Self>) {
        for slot in self
            .layout
            .model
            .state()
            .workspaces
            .iter()
            .flat_map(paneflow_layout::Workspace::slots)
        {
            if let Some(pane) = self.layout.pane(slot.id) {
                self.project_slot_hosts(slot, &pane, cx);
            }
        }
    }

    fn project_slot_hosts(
        &self,
        slot: paneflow_layout::Slot<'_>,
        pane: &Entity<PaneGroup>,
        cx: &mut Context<Self>,
    ) {
        let labels = slot
            .surfaces()
            .filter(|surface| self.layout.surface(surface.id).is_some())
            .map(|surface| {
                let id = surface.definition.host.as_ref()?;
                let label = self
                    .remote_hosts
                    .iter()
                    .find(|remote| remote.host.id == *id)
                    .map_or(id, |remote| &remote.host.label);
                Some(SharedString::from(label.clone()))
            })
            .collect();
        pane.update(cx, |pane, cx| pane.show_host_labels(labels, cx));
    }
}

fn mark_panes(tab: &Tab, cx: &mut Context<PaneFlowApp>) {
    let alone = tab.pane_count() == 1;
    let tiled_zoom = tab
        .saved_layout
        .as_ref()
        .and(tab.root.as_ref())
        .and_then(LayoutTree::first_leaf);
    for pane in tab.collect_panes() {
        let place = crate::pane_group::PanePlace {
            floating: tab.layer_of(&pane).is_some(),
            alone,
            zoomed: tiled_zoom.as_ref() == Some(&pane)
                || tab.floating_zoomed.as_ref() == Some(&pane),
        };
        if pane.read(cx).place() != place {
            pane.update(cx, |pane, cx| pane.set_place(place, cx));
        }
    }
}

fn adopt_recorded_worktrees(
    ws: &mut Workspace,
    recorded: &[paneflow_config::schema::ManagedWorktreeDef],
) {
    for def in recorded {
        let path = std::path::PathBuf::from(&def.path);
        if path.as_os_str().is_empty() || ws.managed_worktrees.iter().any(|wt| wt.path == path) {
            continue;
        }
        ws.managed_worktrees
            .extend(crate::workspace::worktree::managed_worktree_from_record(
                &def.path,
                &def.repo_root,
                &def.branch,
                &def.teardown,
            ));
    }
}

fn take_saved_settings(ws: &mut Workspace, saved: &paneflow_layout::Workspace) {
    let extras = &saved.extras;
    ws.sidebar_expanded = !extras.sidebar_collapsed;
    ws.muted = extras.muted;
    ws.custom_buttons.clone_from(&extras.custom_buttons);
    ws.files_expanded = extras
        .expanded_paths
        .iter()
        .filter_map(|rel| crate::app::session::rehydrate_expanded_path(&saved.cwd, rel))
        .collect();
    ws.pending_pull_requests = saved
        .tabs
        .iter()
        .filter_map(|tab| tab.extras.pull_request.as_ref())
        .filter(|request| !request.branch.is_empty())
        .filter_map(|request| {
            Some((
                request.branch.clone(),
                crate::app::pull_request::PullRequest {
                    number: request.number,
                    state: crate::app::pull_request::PrState::from_wire(&request.state)?,
                },
            ))
        })
        .collect();
}

fn saved_worktree(tab: &paneflow_layout::Tab) -> Option<std::path::PathBuf> {
    let shown = tab.worktree.as_deref().filter(|path| !path.is_empty())?;
    tab.extras
        .worktree_raw
        .as_deref()
        .and_then(crate::runtime_paths::path_from_raw)
        .filter(|exact| exact.to_string_lossy() == shown)
        .or_else(|| Some(shown.into()))
}

#[cfg(test)]
impl Tab {
    pub(crate) fn zoomed_for_test(title: &str, shown: Entity<PaneGroup>, full: LayoutTree) -> Self {
        let mut tab = Tab::new(title, Some(LayoutTree::Leaf(shown)));
        tab.saved_layout = Some(full);
        tab
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorded(
        def: &paneflow_config::schema::ManagedWorktreeDef,
    ) -> Option<crate::workspace::worktree::ManagedWorktree> {
        let mut ws = Workspace::empty_with_cwd_and_id(1, "ws", std::path::PathBuf::new());
        adopt_recorded_worktrees(&mut ws, std::slice::from_ref(def));
        ws.managed_worktrees.pop()
    }

    #[test]
    fn restored_managed_worktree_must_be_a_paneflow_worktree_of_the_repo() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root =
            crate::workspace::worktree::test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        let branch = "feat/session-hardening";
        let owned_path = crate::workspace::worktree::worktree_dir(&repo_root, branch);
        let git_dir = repo_root.join(".git/worktrees/feat-session-hardening");
        std::fs::create_dir_all(&owned_path).expect("owned worktree dir");
        std::fs::create_dir_all(&git_dir).expect("worktree git dir");
        std::fs::write(
            owned_path.join(".git"),
            format!("gitdir: {}\n", git_dir.display()),
        )
        .expect("gitdir pointer");
        std::fs::write(
            crate::workspace::worktree::owner_marker_path(&owned_path).expect("marker path"),
            "owner=paneflow\n",
        )
        .expect("owner marker");
        let valid = paneflow_config::schema::ManagedWorktreeDef {
            path: owned_path.to_string_lossy().into_owned(),
            repo_root: repo_root.to_string_lossy().into_owned(),
            branch: branch.to_string(),
            teardown: "auto".to_string(),
        };

        let restored = recorded(&valid).expect("valid owned worktree restores");
        assert_eq!(restored.path, owned_path);
        assert_eq!(
            restored.teardown,
            crate::workspace::worktree::TeardownPolicy::Auto
        );

        let plain_path = tmp.path().join("external");
        std::fs::create_dir_all(&plain_path).expect("plain dir");
        let plain = paneflow_config::schema::ManagedWorktreeDef {
            path: plain_path.to_string_lossy().into_owned(),
            ..valid.clone()
        };
        assert!(
            recorded(&plain).is_none(),
            "a restored path that is not a worktree at all is dropped"
        );

        let foreign_path = tmp.path().join("foreign");
        let foreign_git_dir = tmp.path().join("other/.git/worktrees/foreign");
        std::fs::create_dir_all(&foreign_path).expect("foreign worktree dir");
        std::fs::create_dir_all(&foreign_git_dir).expect("foreign git dir");
        std::fs::write(
            foreign_path.join(".git"),
            format!("gitdir: {}\n", foreign_git_dir.display()),
        )
        .expect("gitdir pointer");
        std::fs::write(
            crate::workspace::worktree::owner_marker_path(&foreign_path).expect("marker path"),
            "owner=paneflow\n",
        )
        .expect("owner marker");
        let foreign = paneflow_config::schema::ManagedWorktreeDef {
            path: foreign_path.to_string_lossy().into_owned(),
            ..valid.clone()
        };
        assert!(
            recorded(&foreign).is_none(),
            "a restored worktree of another repository is dropped"
        );

        crate::workspace::worktree::set_worktrees_root(Some(
            tmp.path().join("relocated-worktrees"),
        ));
        assert!(
            recorded(&valid).is_some(),
            "a worktree created under the previous root still restores"
        );

        let unknown_policy = paneflow_config::schema::ManagedWorktreeDef {
            teardown: "delete".to_string(),
            ..valid
        };
        let restored = recorded(&unknown_policy).expect("shape-valid worktree restores");
        assert_eq!(
            restored.teardown,
            crate::workspace::worktree::TeardownPolicy::Keep,
            "unknown restored policy must not become auto-remove"
        );
    }

    #[test]
    fn a_tab_worktree_with_a_non_utf8_path_is_restored_exactly() {
        let tmp = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let name = {
            use std::os::unix::ffi::OsStrExt;
            std::ffi::OsStr::from_bytes(b"feat-caf\xe9").to_os_string()
        };
        #[cfg(windows)]
        let name = {
            use std::os::windows::ffi::OsStringExt;
            let mut wide: Vec<u16> = "feat-caf".encode_utf16().collect();
            wide.push(0xD800);
            std::ffi::OsString::from_wide(&wide)
        };
        let worktree = tmp.path().join(name);
        if std::fs::create_dir(&worktree).is_err() {
            return;
        }
        let mut saved: paneflow_layout::Tab =
            serde_json::from_value(serde_json::json!({"id": 1, "extras": {}}))
                .expect("a tab without a worktree");
        saved.worktree = Some(worktree.to_string_lossy().into_owned());
        saved.extras.worktree_raw = Some(crate::runtime_paths::path_to_raw(&worktree));

        assert_eq!(saved_worktree(&saved), Some(worktree));
        saved.worktree = Some("/elsewhere".to_string());
        assert_eq!(
            saved_worktree(&saved),
            Some("/elsewhere".into()),
            "the exact path of an earlier folder never replaces the folder the tab moved to"
        );
    }
}
