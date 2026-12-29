use std::collections::HashSet;

use paneflow_api::methods::hosts::Host;
use paneflow_config::schema::WorkspaceId;
use paneflow_wire::{ApiError, ErrorCode};

use super::{Machine, Machines, lock};
use crate::host::SessionHost;

impl SessionHost {
    pub(crate) fn server_open_to(
        &self,
        workspace: Option<&WorkspaceId>,
        id: &str,
    ) -> Result<Host, ApiError> {
        match self.known_server(id) {
            Err(error) if error.code == ErrorCode::NotFound => {
                self.machines().still_serves(id, workspace).ok_or(error)
            }
            listed => listed,
        }
    }
}

impl Machines {
    fn still_serves(&self, record: &str, workspace: Option<&WorkspaceId>) -> Option<Host> {
        let slot = lock(&self.known).get(record).cloned()?;
        let machine = lock(&slot).machine.upgrade()?;
        let serves = machine.is_connected()
            && !machine.lost_its_route()
            && machine.served_when_removed(workspace);
        serves.then(|| Host {
            id: record.to_owned(),
            label: machine.label.clone(),
            ..Host::default()
        })
    }
}

impl Machine {
    pub(super) fn lost_its_route(&self) -> bool {
        self.address.starts_with("ssh://")
            && self
                .host
                .upgrade()
                .is_some_and(|host| matches!(host.lists_address(&self.address), Ok(false)))
    }

    pub(super) fn note_whether_it_is_listed(&self) {
        if self.is_still_listed() {
            *lock(&self.served_when_removed) = None;
        } else {
            self.served_when_removed(None);
        }
    }

    fn served_when_removed(&self, workspace: Option<&WorkspaceId>) -> bool {
        let asked = workspace.map(ToString::to_string);
        lock(&self.served_when_removed)
            .get_or_insert_with(|| self.workspaces_here())
            .contains(&asked)
    }

    fn workspaces_here(&self) -> HashSet<Option<String>> {
        let host = self.host.upgrade();
        let Some(lane) = host.as_ref().and_then(|host| host.worker_lane()) else {
            return HashSet::new();
        };
        let places = lane.target_places().workspaces;
        places.into_iter().map(|place| place.durable_id).collect()
    }
}
