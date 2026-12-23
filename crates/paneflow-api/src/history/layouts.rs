use std::sync::{Arc, Mutex, PoisonError};

use crate::methods::workspace::{ViewPane, ViewTab, WorkspaceView};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Layout {
    pub workspaces: Vec<Arc<WorkspaceView>>,
}

#[derive(Debug, Clone, Copy)]
pub struct Place<'a> {
    pub workspace: &'a WorkspaceView,
    pub tab: &'a ViewTab,
    pub pane: &'a ViewPane,
}

impl Layout {
    pub fn tabs(&self) -> impl Iterator<Item = (&WorkspaceView, &ViewTab)> {
        self.workspaces
            .iter()
            .flat_map(|workspace| workspace.tabs.iter().map(|tab| (&**workspace, tab)))
    }

    pub fn places(&self) -> impl Iterator<Item = Place<'_>> {
        self.tabs().flat_map(|(workspace, tab)| {
            tab.panes.iter().map(move |pane| Place {
                workspace,
                tab,
                pane,
            })
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Layouts {
    pub before: Arc<Layout>,
    pub now: Arc<Layout>,
}

impl Layouts {
    pub fn find<'a, T>(&'a self, look: impl Fn(&'a Layout) -> Option<T>) -> Option<T> {
        look(&self.now).or_else(|| look(&self.before))
    }

    pub fn tab(&self, tab_id: u64) -> Option<&ViewTab> {
        self.find(|layout| {
            layout
                .tabs()
                .map(|(_, tab)| tab)
                .find(|tab| tab.tab_id == tab_id)
        })
    }

    pub fn pane(&self, pane_id: u64) -> Option<Place<'_>> {
        self.find(|layout| layout.places().find(|place| place.pane.pane_id == pane_id))
    }

    pub fn surface(&self, surface_id: u64) -> Option<Place<'_>> {
        self.find(|layout| {
            layout.places().find(|place| {
                place
                    .pane
                    .surfaces
                    .iter()
                    .any(|surface| surface.surface_id == surface_id)
            })
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct SharedLayouts(Arc<Mutex<Layouts>>);

impl SharedLayouts {
    pub fn current(&self) -> Layouts {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn advance(&self, workspaces: Vec<Arc<WorkspaceView>>) {
        let mut layouts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let unchanged = layouts.now.workspaces.len() == workspaces.len()
            && layouts
                .now
                .workspaces
                .iter()
                .zip(&workspaces)
                .all(|(held, next)| Arc::ptr_eq(held, next));
        if !unchanged {
            let next = Arc::new(Layout { workspaces });
            layouts.before = std::mem::replace(&mut layouts.now, next);
        }
    }
}
