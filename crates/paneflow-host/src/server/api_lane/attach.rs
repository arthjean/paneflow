use std::collections::BTreeSet;

use paneflow_api::methods::events::{
    AttachedEvent, Event, SURFACE_TYPES_CHANGED, WORKSPACE_VIEW_CHANGED, WORKSPACES_CHANGED,
    attached_event_name, is_structural_event_type, reaches_attached_clients,
};
use paneflow_api::methods::workspace::EventScope;
use serde::Deserialize as _;
use serde_json::Value;

pub(super) const ATTACH_FOLLOW: &str = "workspace.attach";
pub(super) const ATTACH_SOURCE: &str = "events.follow";

#[derive(Debug, Default, Clone)]
pub(crate) struct Attachment {
    workspaces: BTreeSet<u64>,
    left: BTreeSet<u64>,
    all: bool,
    surfaces: bool,
}

impl Attachment {
    pub(super) fn contains_workspace(&self, workspace: u64) -> bool {
        self.workspaces.contains(&workspace)
    }

    pub(super) fn add_workspace(&mut self, workspace: u64) {
        self.left.remove(&workspace);
        self.workspaces.insert(workspace);
    }

    pub(super) fn leave_workspace(&mut self, workspace: u64) -> bool {
        let held = self.workspaces.remove(&workspace);
        held | (self.all && self.left.insert(workspace))
    }

    pub(super) fn is_empty(&self) -> bool {
        !self.all && self.workspaces.is_empty()
    }

    pub(super) fn add_all(&mut self, scope: EventScope) {
        self.all = true;
        self.left.clear();
        if scope == EventScope::All {
            self.surfaces = true;
        }
    }

    pub(super) fn workspace_ids(&self) -> Option<Vec<u64>> {
        (!self.all).then(|| self.workspaces.iter().copied().collect())
    }

    pub(super) fn remove_workspace(&mut self, workspace: u64) {
        self.workspaces.remove(&workspace);
        self.left.remove(&workspace);
    }

    pub(super) fn hears_everything(&self) -> bool {
        self.surfaces
    }

    pub(super) fn shares(&self, workspace: Option<u64>) -> bool {
        match workspace {
            Some(workspace) => {
                self.workspaces.contains(&workspace)
                    || (self.all && !self.left.contains(&workspace))
            }
            None => !self.is_empty(),
        }
    }

    pub(super) fn places(&self) -> (BTreeSet<Option<u64>>, BTreeSet<u64>) {
        let everywhere = self.all.then_some(None);
        let named = self.workspaces.iter().copied().map(Some);
        (
            everywhere.into_iter().chain(named).collect(),
            self.left.clone(),
        )
    }

    pub(super) const fn event_scope(&self) -> EventScope {
        if self.surfaces {
            EventScope::All
        } else {
            EventScope::Workspace
        }
    }

    pub(super) fn passes(&self, frame: &Value) -> bool {
        let kind = frame["type"].as_str().unwrap_or_default();
        if matches!(
            kind,
            WORKSPACES_CHANGED
                | SURFACE_TYPES_CHANGED
                | paneflow_api::methods::config::KEYMAP_CHANGED
                | paneflow_api::methods::config::CONFIG_ERROR
                | "tailscale_status_changed"
        ) {
            return true;
        }
        if !reaches_attached_clients(kind) {
            return false;
        }
        let workspace = frame["workspace_id"].as_u64();
        if workspace.is_some_and(|workspace| self.left.contains(&workspace)) {
            return false;
        }
        let in_scope =
            self.all || workspace.is_some_and(|workspace| self.workspaces.contains(&workspace));
        if is_structural_event_type(kind) || kind == WORKSPACE_VIEW_CHANGED {
            return in_scope;
        }
        self.surfaces || workspace.is_some_and(|workspace| self.workspaces.contains(&workspace))
    }
}

pub(super) fn delivered(frame: Value) -> (String, Value) {
    let kind = frame["type"].as_str().unwrap_or_default().to_string();
    let renamed = attached_event_name(&kind).to_string();
    if renamed == kind {
        return (kind, frame);
    }
    let payload = match Event::deserialize(&frame) {
        Ok(event) => serde_json::json!(AttachedEvent::from(event)),
        Err(error) => {
            log::error!("paneflow-host: a logged {kind} event is malformed: {error}");
            return (kind, frame);
        }
    };
    (renamed, payload)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn one_workspace_receives_its_structure_and_the_list_but_not_another_workspace_or_terminals() {
        let mut attachment = Attachment::default();
        attachment.add_workspace(1);
        assert!(attachment.passes(&json!({"type": "tab.created", "workspace_id": 1})));
        assert!(attachment.passes(&json!({"type": "workspace_view_changed", "workspace_id": 1})));
        assert!(attachment.passes(&json!({"type": "workspaces_changed"})));
        assert!(!attachment.passes(&json!({"type": "tab.created", "workspace_id": 2})));
        assert!(!attachment.passes(&json!({"type": "terminal.title_changed", "session": "s"})));
    }

    #[test]
    fn a_terminal_event_becomes_a_surface_event_and_an_agent_state_an_agent_change() {
        let (kind, payload) = delivered(json!({
            "seq": 4, "ts": 1, "type": "terminal.title_changed", "workspace_id": 1,
            "surface_id": 9, "session": "s", "data": {"title": "build"},
        }));
        assert_eq!(kind, "surface_event");
        assert_eq!(payload["surface_id"], 9);
        assert_eq!(payload["type"], "terminal.title_changed");
        assert_eq!(payload["payload"]["title"], "build");

        let (kind, payload) = delivered(json!({
            "seq": 5, "ts": 1, "type": "agent.state_changed", "surface_id": 9,
            "data": {"state": "busy"},
        }));
        assert_eq!(kind, "agent_changed");
        assert_eq!(payload["payload"]["state"], "busy");

        let (kind, _) = delivered(json!({"type": "tab.created", "workspace_id": 1}));
        assert_eq!(kind, "tab.created");
    }

    #[test]
    fn every_workspace_receives_surface_events_only_with_the_all_scope() {
        let mut structural = Attachment::default();
        structural.add_all(EventScope::Workspace);
        assert!(structural.passes(&json!({"type": "pane.created", "workspace_id": 7})));
        assert!(!structural.passes(&json!({"type": "terminal.title_changed", "session": "s"})));

        let mut everything = Attachment::default();
        everything.add_all(EventScope::All);
        assert!(everything.passes(&json!({"type": "terminal.title_changed", "session": "s"})));
        assert_eq!(everything.event_scope(), EventScope::All);
        assert_eq!(everything.workspace_ids(), None);
    }

    #[test]
    fn a_workspace_left_out_of_all_of_them_is_silent_until_it_is_attached_again() {
        let mut attachment = Attachment::default();
        attachment.add_all(EventScope::All);
        assert!(attachment.leave_workspace(1));
        assert!(!attachment.leave_workspace(1));
        for kind in [
            "tab.created",
            "workspace_view_changed",
            "terminal.title_changed",
        ] {
            assert!(!attachment.passes(&json!({"type": kind, "workspace_id": 1})));
            assert!(attachment.passes(&json!({"type": kind, "workspace_id": 2})));
        }
        attachment.add_workspace(1);
        assert!(attachment.passes(&json!({"type": "tab.created", "workspace_id": 1})));
    }
}
