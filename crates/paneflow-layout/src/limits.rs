use serde::{Deserialize, Serialize};

use crate::OpError;
use crate::model::{
    MAX_GROUP_PANES, MAX_NEW_GROUP_PANES, MAX_PANES, MAX_TABS_PER_WORKSPACE, State, Workspace,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    pub workspaces: usize,
    pub tabs_per_workspace: usize,
    pub panes_per_tab: usize,
    pub panes_per_group: usize,
    pub panes_per_new_group: usize,
    pub surfaces: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            workspaces: 0,
            tabs_per_workspace: MAX_TABS_PER_WORKSPACE,
            panes_per_tab: MAX_PANES,
            panes_per_group: MAX_GROUP_PANES,
            panes_per_new_group: MAX_NEW_GROUP_PANES,
            surfaces: 0,
        }
    }
}

impl Limits {
    pub fn allows(limit: usize, count: usize) -> bool {
        limit == 0 || count <= limit
    }

    pub fn room_for_workspace(&self, state: &State, added: usize) -> Result<(), OpError> {
        if !Self::allows(self.workspaces, state.workspaces.len() + 1) {
            return Err(OpError::WorkspaceLimit);
        }
        if !Self::allows(self.surfaces, surfaces(state) + added) {
            return Err(OpError::TotalSurfaceLimit);
        }
        Ok(())
    }

    pub(crate) fn check_growth(&self, before: &State, after: &State) -> Result<(), OpError> {
        let grows_past =
            |limit: usize, had: usize, has: usize| has > had && !Self::allows(limit, has);
        if grows_past(
            self.workspaces,
            before.workspaces.len(),
            after.workspaces.len(),
        ) {
            return Err(OpError::WorkspaceLimit);
        }
        for workspace in &after.workspaces {
            let had = before
                .workspace(workspace.id)
                .map_or(0, |known| known.tabs.len());
            if grows_past(self.tabs_per_workspace, had, workspace.tabs.len()) {
                return Err(OpError::TabLimit);
            }
            for tab in &workspace.tabs {
                let slots = tab.slot_count();
                if !Self::allows(self.panes_per_tab, slots)
                    && slots > before.tab(tab.id).map_or(0, |known| known.slot_count())
                {
                    return Err(OpError::PaneLimit);
                }
            }
        }
        if self.surfaces != 0 && grows_past(self.surfaces, surfaces(before), surfaces(after)) {
            return Err(OpError::TotalSurfaceLimit);
        }
        Ok(())
    }
}

fn surfaces(state: &State) -> usize {
    state
        .workspaces
        .iter()
        .map(|workspace| Workspace::surfaces(workspace).count())
        .sum()
}
