use paneflow_api::methods::workspace::DetachedInventory;
use paneflow_layout::{Op, PaneId};

use super::{LayoutSync, Pending, Phase, Request};

#[derive(Default)]
pub(super) struct Watch {
    workspace: Option<u64>,
    scope: u64,
    inventory: Option<DetachedInventory>,
    in_flight: Option<u64>,
    announced: u64,
    refresh: bool,
    expanded: bool,
}

impl LayoutSync {
    pub(crate) fn can_detach(&self, workspace: u64) -> bool {
        self.phase == Phase::Live && self.detached_inventory(workspace).is_some()
    }

    pub(crate) fn detached_inventory(&self, workspace: u64) -> Option<&DetachedInventory> {
        self.detached
            .inventory
            .as_ref()
            .filter(|inventory| inventory.workspace_id == workspace)
    }

    pub(crate) fn detached_expanded(&self) -> bool {
        self.detached.expanded
    }

    pub(crate) fn detached_scope(&self) -> u64 {
        self.detached.scope
    }

    pub(crate) fn toggle_detached_inventory(&mut self, workspace: u64) {
        if self.can_detach(workspace) {
            self.detached.expanded = !self.detached.expanded;
        }
    }

    pub(crate) fn watch_detached(&mut self, workspace: u64) {
        if self.detached.workspace != Some(workspace) {
            self.detached = Watch {
                workspace: Some(workspace),
                scope: self.token(),
                refresh: true,
                ..Watch::default()
            };
        }
        self.read_detached();
    }

    pub(super) fn read_detached(&mut self) {
        let Some(workspace) = self.detached.workspace else {
            return;
        };
        if self.phase != Phase::Live || !self.detached.refresh || self.detached.in_flight.is_some()
        {
            return;
        }
        let token = self.token();
        if self.push(Request::Detached { workspace, token }) {
            self.detached.in_flight = Some(token);
            self.detached.refresh = false;
        }
    }

    pub(super) fn note_detached_changed(&mut self, workspace: u64, revision: u64) {
        if self.detached.workspace == Some(workspace) && revision > self.detached.announced {
            self.detached.announced = revision;
            if self
                .detached_inventory(workspace)
                .is_none_or(|inventory| revision > inventory.revision)
            {
                self.detached.refresh = true;
            }
        }
    }

    pub(super) fn absorb_detached(
        &mut self,
        token: u64,
        inventory: Option<DetachedInventory>,
    ) -> bool {
        if self.detached.in_flight != Some(token) {
            return false;
        }
        self.detached.in_flight = None;
        if let Some(inventory) = &inventory {
            if Some(inventory.workspace_id) != self.detached.workspace {
                return false;
            }
            if inventory.revision < self.detached.announced {
                self.detached.refresh = true;
                return false;
            }
        }
        let changed = self.detached.inventory != inventory;
        self.detached.inventory = inventory;
        changed
    }

    pub(super) fn reset_detached(&mut self) {
        self.detached = Watch {
            workspace: self.detached.workspace,
            scope: self.token(),
            expanded: self.detached.expanded,
            refresh: true,
            ..Watch::default()
        };
    }

    pub(super) fn refresh_after_detached(&mut self, pending: &Pending) {
        if pending.changes_detached() && pending.workspace == self.detached.workspace {
            self.detached.refresh = true;
        }
    }

    pub(crate) fn submit_detached(&mut self, workspace: u64, pane: PaneId, op: &Op) -> bool {
        if !self.can_detach(workspace)
            || !self.detached_inventory(workspace).is_some_and(|inventory| {
                inventory.panes.iter().any(|entry| entry.pane_id == pane.0)
            })
        {
            return false;
        }
        self.submit(op, Some(workspace)).is_some()
    }
}

impl Pending {
    pub(super) fn changes_detached(&self) -> bool {
        matches!(
            self.kind,
            "detach_pane" | "place_detached_pane" | "close_detached_pane"
        )
    }
}
