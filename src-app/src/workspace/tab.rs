use gpui::{App, Entity, Focusable as _, Window};

use crate::layout::LayoutTree;
use crate::pane::Pane;
pub use paneflow_launch::cwd::{CONFINE_TIMEOUT, SpawnCwd};

pub fn next_tab_id() -> u64 {
    crate::layout_ids::allocate()
}

pub struct FloatingLayer {
    pub id: paneflow_layout::LayerId,
    pub tree: LayoutTree,
    pub bounds: paneflow_layout::Bounds,
    pub minimized: bool,
}

pub struct Tab {
    pub id: u64,
    name: Option<String>,
    pub root: Option<LayoutTree>,
    pub saved_layout: Option<LayoutTree>,
    pub floating: Vec<FloatingLayer>,
    pub floating_zoomed: Option<Entity<Pane>>,
    pub worktree: Option<std::path::PathBuf>,
    worktree_generation: u64,
    pub files_sidebar_open: bool,
    pub restored_dock: Option<paneflow_config::schema::DockSession>,
    pub muted: bool,
}

impl Tab {
    pub fn new(name: impl Into<String>, root: Option<LayoutTree>) -> Self {
        Self {
            id: next_tab_id(),
            name: paneflow_layout::explicit_name(Some(name.into())),
            root,
            saved_layout: None,
            floating: Vec::new(),
            floating_zoomed: None,
            worktree: None,
            worktree_generation: 0,
            files_sidebar_open: false,
            restored_dock: None,
            muted: false,
        }
    }

    pub fn restored(
        name: Option<String>,
        root: Option<LayoutTree>,
        worktree: Option<std::path::PathBuf>,
    ) -> Self {
        Self {
            name: paneflow_layout::explicit_name(name),
            worktree,
            ..Self::new(String::new(), root)
        }
    }

    pub fn worktree_generation(&self) -> u64 {
        self.worktree_generation
    }

    pub fn bind_worktree(&mut self, worktree: Option<std::path::PathBuf>) -> bool {
        if self.worktree == worktree {
            return false;
        }
        self.worktree = worktree;
        self.worktree_generation += 1;
        true
    }

    pub fn spawn_cwd(&self, inherited: Option<std::path::PathBuf>) -> SpawnCwd {
        SpawnCwd::within(self.worktree.as_deref(), inherited)
    }

    pub fn empty() -> Self {
        Self::new(String::new(), None)
    }

    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    #[cfg(test)]
    pub fn set_name(&mut self, name: &str) {
        self.name = paneflow_layout::explicit_name(Some(name.to_string()));
    }

    pub(crate) fn project_name(&mut self, name: Option<&str>) {
        if self.name.as_deref() != name {
            self.name = name.map(str::to_string);
        }
    }

    pub fn is_zoomed(&self) -> bool {
        self.saved_layout.is_some()
    }

    pub fn tiled(&self) -> Option<&LayoutTree> {
        self.saved_layout.as_ref().or(self.root.as_ref())
    }

    pub fn has_panes(&self) -> bool {
        self.tiled().is_some() || !self.floating.is_empty()
    }

    pub fn visible_layers(&self) -> impl DoubleEndedIterator<Item = &FloatingLayer> {
        self.floating.iter().filter(|layer| !layer.minimized)
    }

    pub fn trees(&self) -> impl Iterator<Item = &LayoutTree> {
        self.root
            .iter()
            .chain(self.saved_layout.iter())
            .chain(self.floating.iter().map(|layer| &layer.tree))
    }

    pub fn shown_trees(&self) -> impl Iterator<Item = &LayoutTree> {
        self.root
            .iter()
            .chain(self.visible_layers().map(|layer| &layer.tree))
    }

    pub(crate) fn placed_trees(&self) -> Vec<(&LayoutTree, [f32; 4])> {
        const WHOLE_TAB: [f32; 4] = [0., 0., 1., 1.];
        self.root
            .iter()
            .map(|root| (root, WHOLE_TAB))
            .chain(self.visible_layers().map(|layer| {
                let bounds = layer.bounds;
                (
                    &layer.tree,
                    [bounds.x, bounds.y, bounds.width, bounds.height],
                )
            }))
            .collect()
    }

    pub fn layer_of(&self, pane: &Entity<Pane>) -> Option<&FloatingLayer> {
        self.floating
            .iter()
            .find(|layer| layer.tree.contains_leaf(pane))
    }

    pub fn shows_pane(&self, pane: &Entity<Pane>) -> bool {
        self.shown_trees().any(|tree| tree.contains_leaf(pane))
    }

    pub fn focused_pane(&self, window: &Window, cx: &App) -> Option<Entity<Pane>> {
        self.shown_trees()
            .find_map(|tree| tree.focused_pane(window, cx))
    }

    pub fn zoom_covers(&self, pane: &Entity<Pane>) -> bool {
        match self.layer_of(pane) {
            Some(layer) => self
                .floating_zoomed
                .as_ref()
                .is_some_and(|zoomed| layer.tree.contains_leaf(zoomed)),
            None => self.is_zoomed(),
        }
    }

    pub fn first_pane(&self) -> Option<Entity<Pane>> {
        self.root
            .iter()
            .chain(self.visible_layers().rev().map(|layer| &layer.tree))
            .find_map(LayoutTree::first_leaf)
    }

    pub fn shown_panes(&self) -> Vec<Entity<Pane>> {
        self.shown_trees()
            .flat_map(LayoutTree::collect_leaves)
            .collect()
    }

    pub fn pane_count(&self) -> usize {
        self.tiled().map_or(0, LayoutTree::leaf_count)
            + self
                .floating
                .iter()
                .map(|layer| layer.tree.leaf_count())
                .sum::<usize>()
    }

    pub fn can_add_pane(&self) -> bool {
        crate::layout::Limits::allows(crate::layout::limits().panes_per_tab, self.pane_count() + 1)
    }

    pub fn contains_pane(&self, pane: &Entity<Pane>) -> bool {
        self.trees().any(|tree| tree.contains_leaf(pane))
    }

    pub fn any_pane(&self, f: &mut impl FnMut(&Entity<Pane>) -> bool) -> bool {
        self.trees().any(|tree| tree.any_leaf(f))
    }

    pub fn surface_ids(&self, cx: &gpui::App) -> std::collections::HashSet<u64> {
        let mut ids = std::collections::HashSet::new();
        for pane in self.collect_panes() {
            for terminal in pane.read(cx).terminals() {
                ids.insert(terminal.read(cx).surface_id());
            }
        }
        ids
    }

    pub fn collect_panes(&self) -> Vec<Entity<Pane>> {
        let mut panes = Vec::new();
        for pane in self.trees().flat_map(LayoutTree::collect_leaves) {
            if !panes.contains(&pane) {
                panes.push(pane);
            }
        }
        panes
    }

    pub fn focus_first(&self, window: &mut Window, cx: &mut App) {
        if let Some(pane) = self.first_pane() {
            pane.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    #[cfg(test)]
    pub fn serialize_without_scrollback(
        &self,
        cx: &App,
    ) -> Option<paneflow_config::schema::LayoutNode> {
        let tree = self.saved_layout.as_ref().or(self.root.as_ref())?;
        Some(tree.serialize_without_scrollback(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_is_named_only_by_a_non_blank_explicit_name() {
        assert_eq!(Tab::new("  sprint 3 \n", None).name(), Some("sprint 3"));
        assert_eq!(Tab::new("   ", None).name(), None);
        assert_eq!(Tab::empty().name(), None);
        assert_eq!(Tab::restored(Some(" ".into()), None, None).name(), None);
        assert_eq!(
            Tab::restored(Some("review".into()), None, None).name(),
            Some("review")
        );
    }

    fn resolved(tab: &Tab, cwd: Option<std::path::PathBuf>) -> Option<std::path::PathBuf> {
        tab.spawn_cwd(cwd).resolve(CONFINE_TIMEOUT)
    }

    #[test]
    fn a_bound_tab_hands_its_confinement_to_the_spawn_instead_of_resolving_it() {
        let tab = Tab::restored(None, None, Some(std::path::PathBuf::from("/nowhere/wt")));
        assert_eq!(
            tab.spawn_cwd(Some(std::path::PathBuf::from("/elsewhere"))),
            SpawnCwd {
                cwd: Some(std::path::PathBuf::from("/elsewhere")),
                confine_to: Some(std::path::PathBuf::from("/nowhere/wt")),
                fallback: None,
            }
        );
    }

    #[test]
    fn an_unbound_tab_inherits_whatever_it_was_given() {
        let tab = Tab::new("free", None);
        let inherited = std::path::PathBuf::from("/anywhere/at/all");
        assert_eq!(resolved(&tab, Some(inherited.clone())), Some(inherited));
        assert_eq!(resolved(&tab, None), None);
    }

    #[test]
    fn a_bound_tab_confines_every_pane_to_its_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let worktree = tmp.path().join("repo.worktrees").join("feat-login");
        let sibling = tmp.path().join("repo.worktrees").join("feat-billing");
        let repo = tmp.path().join("repo");
        for dir in [&worktree.join("src").join("auth"), &sibling, &repo] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let tab = Tab::restored(None, None, Some(worktree.clone()));

        let inside = worktree.join("src").join("auth");
        assert_eq!(resolved(&tab, Some(inside.clone())), Some(inside));

        assert_eq!(resolved(&tab, Some(repo)), Some(worktree.clone()));
        assert_eq!(
            resolved(&tab, Some(sibling)),
            Some(worktree.clone()),
            "a sibling worktree is outside, however similar its path looks"
        );
        assert_eq!(
            resolved(&tab, Some(worktree.join("..").join("feat-billing"))),
            Some(worktree.clone()),
            "a path that climbs out with .. is refused"
        );
        assert_eq!(
            resolved(&tab, Some(worktree.join("src").join("missing"))),
            Some(worktree.clone()),
            "a path that cannot be resolved is not trusted"
        );

        assert_eq!(resolved(&tab, None), Some(worktree));
    }

    #[test]
    fn a_symlink_out_of_the_worktree_is_resolved_before_confining() {
        let tmp = tempfile::tempdir().unwrap();
        let worktree = tmp.path().join("wt");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let escape = worktree.join("escape");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, &escape).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&outside, &escape).is_ok();
        if !linked {
            eprintln!(
                "skipped: this account may not create a directory symlink (Windows needs Developer Mode or an elevated shell)"
            );
            return;
        }
        let tab = Tab::restored(None, None, Some(worktree.clone()));

        assert_eq!(resolved(&tab, Some(escape)), Some(worktree));
    }

    #[test]
    fn every_binding_change_bumps_the_generation() {
        let mut tab = Tab::new("t", None);
        let start = tab.worktree_generation();
        assert!(!tab.bind_worktree(None));
        assert_eq!(tab.worktree_generation(), start);
        assert!(tab.bind_worktree(Some(std::path::PathBuf::from("wt"))));
        assert!(tab.bind_worktree(None));
        assert_eq!(tab.worktree_generation(), start + 2);
    }
}
