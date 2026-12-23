use serde_json::Value;

pub const API_REVISION: u32 = 2;
pub const API_MIN_REVISION: u32 = 1;
const DETACHED_PANES_REVISION: u32 = 2;

pub type Rewrite = fn(&str, Value) -> Value;

#[derive(Clone, Copy)]
pub struct Revision {
    pub number: u32,
    pub added_methods: &'static [&'static str],
    pub up: Rewrite,
    pub down_result: Rewrite,
    pub down_event: Rewrite,
}

impl std::fmt::Debug for Revision {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Revision")
            .field("number", &self.number)
            .field("added_methods", &self.added_methods)
            .finish_non_exhaustive()
    }
}

pub fn unchanged(_: &str, value: Value) -> Value {
    value
}

fn legacy_layout_result(method: &str, mut result: Value) -> Value {
    let view = match method {
        "workspace.view" => result.get_mut("layout"),
        "client.bootstrap" => result.pointer_mut("/view/layout"),
        "layout.view" | "layout.attach" => result.get_mut("view"),
        _ => None,
    };
    if let Some(view) = view {
        legacy_layout(view);
    }
    result
}

fn legacy_layout(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            if fields.contains_key("tabs") && fields.contains_key("active_tab") {
                fields.remove("detached");
            }
            if fields.contains_key("id")
                && fields.contains_key("surfaces")
                && fields.contains_key("active")
            {
                fields.insert("detached".to_string(), Value::Bool(false));
            }
            for child in fields.values_mut() {
                legacy_layout(child);
            }
        }
        Value::Array(values) => values.iter_mut().for_each(legacy_layout),
        _ => {}
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoCommonRevision {
    pub client_min: u32,
    pub client_newest: u32,
    pub server_min: u32,
    pub server_newest: u32,
}

impl std::fmt::Display for NoCommonRevision {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let side = if self.client_newest < self.server_min {
            "update the client"
        } else {
            "update the server"
        };
        write!(
            formatter,
            "no common API revision: the client speaks {} to {}, the server speaks {} to {}; {side}",
            self.client_min, self.client_newest, self.server_min, self.server_newest
        )
    }
}

impl std::error::Error for NoCommonRevision {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidHistory(pub String);

impl std::fmt::Display for InvalidHistory {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for InvalidHistory {}

#[derive(Debug, Clone)]
pub struct History {
    min: u32,
    base: u32,
    revisions: Vec<Revision>,
}

impl History {
    pub fn shipped() -> Self {
        Self {
            min: API_MIN_REVISION,
            base: 1,
            revisions: vec![Revision {
                number: DETACHED_PANES_REVISION,
                added_methods: &["workspace.detached", "sandbox.trust_folder", "client.keys"],
                up: unchanged,
                down_result: legacy_layout_result,
                down_event: unchanged,
            }],
        }
    }

    pub fn new(min: u32, base: u32, revisions: Vec<Revision>) -> Result<Self, InvalidHistory> {
        if min > base {
            return Err(InvalidHistory(format!(
                "the oldest revision {min} is newer than the base revision {base}"
            )));
        }
        for (offset, revision) in revisions.iter().enumerate() {
            let expected = base + 1 + offset as u32;
            if revision.number != expected {
                return Err(InvalidHistory(format!(
                    "revision {} follows revision {} instead of {expected}",
                    revision.number,
                    expected - 1
                )));
            }
        }
        Ok(Self {
            min,
            base,
            revisions,
        })
    }

    pub const fn min(&self) -> u32 {
        self.min
    }

    pub fn newest(&self) -> u32 {
        self.base + self.revisions.len() as u32
    }

    pub fn negotiate(&self, client_min: u32, client_newest: u32) -> Result<u32, NoCommonRevision> {
        let chosen = client_newest.min(self.newest());
        if client_min > client_newest || chosen < client_min.max(self.min) {
            return Err(NoCommonRevision {
                client_min,
                client_newest,
                server_min: self.min,
                server_newest: self.newest(),
            });
        }
        Ok(chosen)
    }

    pub fn method_since(&self, method: &str) -> u32 {
        self.revisions
            .iter()
            .find(|revision| revision.added_methods.contains(&method))
            .map_or(self.min, |revision| revision.number)
    }

    pub fn request_since(&self, method: &str, payload: &Value) -> u32 {
        let is_detached_op = |value: &Value| {
            matches!(
                value["op"].as_str(),
                Some("detach_pane" | "place_detached_pane" | "close_detached_pane")
            )
        };
        if method == "layout.apply"
            && (is_detached_op(&payload["op"])
                || payload["ops"]
                    .as_array()
                    .is_some_and(|ops| ops.iter().any(is_detached_op)))
        {
            return DETACHED_PANES_REVISION;
        }
        self.method_since(method)
    }

    fn above(&self, revision: u32) -> impl DoubleEndedIterator<Item = &Revision> {
        self.revisions
            .iter()
            .filter(move |candidate| candidate.number > revision)
    }

    pub fn up(&self, from: u32, method: &str, payload: Value) -> Value {
        self.above(from)
            .fold(payload, |payload, revision| (revision.up)(method, payload))
    }

    pub fn down_result(&self, to: u32, method: &str, result: Value) -> Value {
        self.above(to).rev().fold(result, |result, revision| {
            (revision.down_result)(method, result)
        })
    }

    pub fn down_event(&self, to: u32, event_type: &str, payload: Value) -> Value {
        self.above(to).rev().fold(payload, |payload, revision| {
            (revision.down_event)(event_type, payload)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rename(from: &str, to: &str, mut value: Value) -> Value {
        if let Some(fields) = value.as_object_mut()
            && let Some(moved) = fields.remove(from)
        {
            fields.insert(to.to_string(), moved);
        }
        value
    }

    fn renames_label_to_title(method: &str, payload: Value) -> Value {
        if method == "demo.rename" {
            rename("label", "title", payload)
        } else {
            payload
        }
    }

    fn renames_title_to_label(method: &str, value: Value) -> Value {
        if method == "demo.rename" || method == "demo_renamed" {
            rename("title", "label", value)
        } else {
            value
        }
    }

    fn renames_title_to_name(method: &str, payload: Value) -> Value {
        if method == "demo.rename" {
            rename("title", "name", payload)
        } else {
            payload
        }
    }

    fn two_shape_changes() -> History {
        History::new(
            1,
            1,
            vec![
                Revision {
                    number: 2,
                    added_methods: &["demo.added"],
                    up: renames_label_to_title,
                    down_result: renames_title_to_label,
                    down_event: renames_title_to_label,
                },
                Revision {
                    number: 3,
                    added_methods: &[],
                    up: renames_title_to_name,
                    down_result: unchanged,
                    down_event: unchanged,
                },
            ],
        )
        .unwrap()
    }

    #[test]
    fn the_shipped_history_keeps_revision_one_and_negotiates_detached_panes() {
        let history = History::shipped();
        assert_eq!((history.min(), history.newest()), (1, API_REVISION));
        assert_eq!(history.negotiate(1, 1), Ok(1));
        assert_eq!(history.negotiate(1, 7), Ok(2));
        assert_eq!(history.method_since("session.list"), 1);
        assert_eq!(history.method_since("workspace.detached"), 2);
        assert_eq!(history.method_since("client.keys"), 2);
        assert_eq!(
            history.request_since("layout.apply", &json!({"ops": [{"op": "detach_pane"}]})),
            2
        );
        assert_eq!(
            history.request_since(
                "layout.apply",
                &json!({"op": {"op": "place_detached_pane"}})
            ),
            2
        );
        assert_eq!(
            history.request_since("layout.apply", &json!({"ops": [{"op": "focus_pane"}]})),
            1
        );
        assert_eq!(
            history.request_since(
                "layout.apply",
                &json!({"ops": [{"op": "close_detached_pane"}]})
            ),
            2
        );
        let latest = json!({"view": {
            "state": {"workspaces": [{
                "tabs": [{"root": {"kind": "pane", "id": 3, "active": 0, "surfaces": []}}],
                "active_tab": 0,
                "detached": [{"id": 4}]
            }]},
            "undo": {"records": [
                {"kind": "pane", "pane": {"id": 5, "active": 0, "surfaces": []}},
                {"kind": "tab", "panes": [{"id": 6, "active": 0, "surfaces": []}]}
            ]}
        }});
        let legacy = history.down_result(1, "layout.view", latest.clone());
        let workspace = &legacy["view"]["state"]["workspaces"][0];
        assert!(!workspace.as_object().unwrap().contains_key("detached"));
        assert_eq!(workspace["tabs"][0]["root"]["detached"], false);
        assert_eq!(
            legacy["view"]["undo"]["records"][0]["pane"]["detached"],
            false
        );
        assert_eq!(
            legacy["view"]["undo"]["records"][1]["panes"][0]["detached"],
            false
        );
        assert_eq!(
            history.down_result(2, "layout.view", latest.clone()),
            latest
        );
    }

    #[test]
    fn negotiation_picks_the_newest_common_revision_or_names_the_side_to_update() {
        let history = two_shape_changes();
        assert_eq!(history.negotiate(1, 2), Ok(2));
        assert_eq!(history.negotiate(2, 9), Ok(3));
        let old_client = history.negotiate(0, 0).unwrap_err();
        assert!(
            old_client.to_string().contains("update the client"),
            "{old_client}"
        );
        assert!(old_client.to_string().contains("0 to 0"), "{old_client}");
        assert!(old_client.to_string().contains("1 to 3"), "{old_client}");
        let new_client = history.negotiate(5, 9).unwrap_err();
        assert!(
            new_client.to_string().contains("update the server"),
            "{new_client}"
        );
    }

    #[test]
    fn rewrites_apply_each_revision_in_order_up_and_in_reverse_down() {
        let history = two_shape_changes();
        assert_eq!(
            history.up(1, "demo.rename", json!({"label": "x"})),
            json!({"name": "x"})
        );
        assert_eq!(
            history.up(2, "demo.rename", json!({"title": "x"})),
            json!({"name": "x"})
        );
        assert_eq!(
            history.up(3, "demo.rename", json!({"name": "x"})),
            json!({"name": "x"})
        );
        assert_eq!(
            history.down_result(1, "demo.rename", json!({"title": "x"})),
            json!({"label": "x"})
        );
        assert_eq!(
            history.down_event(1, "demo_renamed", json!({"title": "x"})),
            json!({"label": "x"})
        );
        assert_eq!(
            history.down_event(3, "demo_renamed", json!({"title": "x"})),
            json!({"title": "x"})
        );
        assert_eq!(history.method_since("demo.added"), 2);
    }

    #[test]
    fn a_history_whose_revisions_skip_a_number_is_refused() {
        let skipped = History::new(
            1,
            1,
            vec![Revision {
                number: 3,
                added_methods: &[],
                up: unchanged,
                down_result: unchanged,
                down_event: unchanged,
            }],
        );
        assert!(skipped.is_err());
    }
}
