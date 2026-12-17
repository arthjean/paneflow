use std::collections::BTreeSet;

use paneflow_api::methods::events::{
    WORKSPACE_VIEW_CHANGED, WORKSPACES_CHANGED, is_structural_event_type,
};
use paneflow_api::methods::workspace::{EventScope, WorkspaceAttached};
use serde_json::Value;

pub(super) const ATTACH_FOLLOW: &str = "workspace.attach";
pub(super) const ATTACH_SOURCE: &str = "events.follow";

#[derive(Debug, Default, Clone)]
pub(crate) struct Attachment {
    workspaces: BTreeSet<u64>,
    all: bool,
    surfaces: bool,
}

impl Attachment {
    pub(super) fn contains_workspace(&self, workspace: u64) -> bool {
        self.workspaces.contains(&workspace)
    }

    pub(super) fn add_workspace(&mut self, workspace: u64) {
        self.workspaces.insert(workspace);
    }

    pub(super) fn add_all(&mut self, scope: EventScope) {
        self.all = true;
        if scope == EventScope::All {
            self.surfaces = true;
        }
    }

    pub(super) fn answer(&self) -> WorkspaceAttached {
        WorkspaceAttached {
            workspace_ids: (!self.all).then(|| self.workspaces.iter().copied().collect()),
            event_scope: if self.surfaces {
                EventScope::All
            } else {
                EventScope::Workspace
            },
        }
    }

    pub(super) fn passes(&self, frame: &Value) -> bool {
        let kind = frame["type"].as_str().unwrap_or_default();
        if matches!(
            kind,
            WORKSPACES_CHANGED
                | paneflow_api::methods::config::KEYMAP_CHANGED
                | paneflow_api::methods::config::CONFIG_ERROR
        ) {
            return true;
        }
        let workspace = frame["workspace_id"].as_u64();
        let in_scope =
            self.all || workspace.is_some_and(|workspace| self.workspaces.contains(&workspace));
        if is_structural_event_type(kind) || kind == WORKSPACE_VIEW_CHANGED {
            return in_scope;
        }
        self.surfaces || workspace.is_some_and(|workspace| self.workspaces.contains(&workspace))
    }
}

pub(super) const SURFACE_EVENT: &str = "surface_event";
pub(super) const AGENT_CHANGED: &str = "agent_changed";

pub(super) fn delivered(frame: Value) -> (String, Value) {
    let kind = frame["type"].as_str().unwrap_or_default().to_string();
    let renamed = if kind.starts_with("terminal.") {
        SURFACE_EVENT
    } else if paneflow_api::methods::events::AGENT_EVENT_TYPES.contains(&kind.as_str()) {
        AGENT_CHANGED
    } else {
        return (kind, frame);
    };
    let mut payload = serde_json::Map::new();
    for field in ["seq", "ts", "workspace_id", "surface_id", "session"] {
        if let Some(value) = frame.get(field) {
            payload.insert(field.to_string(), value.clone());
        }
    }
    payload.insert("type".to_string(), Value::String(kind));
    payload.insert(
        "payload".to_string(),
        frame.get("data").cloned().unwrap_or(Value::Null),
    );
    (renamed.to_string(), Value::Object(payload))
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
            "seq": 4, "type": "terminal.title_changed", "workspace_id": 1,
            "surface_id": 9, "session": "s", "data": {"title": "build"},
        }));
        assert_eq!(kind, "surface_event");
        assert_eq!(payload["surface_id"], 9);
        assert_eq!(payload["type"], "terminal.title_changed");
        assert_eq!(payload["payload"]["title"], "build");

        let (kind, payload) = delivered(json!({
            "seq": 5, "type": "agent.state_changed", "surface_id": 9,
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
        assert_eq!(everything.answer().event_scope, EventScope::All);
        assert_eq!(everything.answer().workspace_ids, None);
    }
}
