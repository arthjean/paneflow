use serde_json::Value;

use super::{Layouts, Revision};

pub const REVISION: u32 = super::terminal_launch::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        added_methods: &["server.plugin_restart"],
        added_events: &["plugins_changed"],
        down_result: without_plugins,
        ..Revision::new(REVISION)
    }
}

fn without_plugins(_: &Layouts, method: &str, mut result: Value) -> Value {
    if method == "server.status"
        && let Some(fields) = result.as_object_mut()
    {
        fields.remove("plugins");
        fields.remove("plugins_generation");
    }
    result
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::History;

    #[test]
    fn plugin_status_and_restart_are_only_exposed_at_their_revision() {
        let history = History::shipped();
        let data = json!({"pid": 256, "plugins": [{"name": "counter"}], "plugins_generation": 1});
        let layouts = Layouts::default();
        assert_eq!(history.method_since("server.plugin_restart"), REVISION);
        assert_eq!(history.event_since("plugins_changed"), REVISION);
        assert_eq!(
            history.down_result(&layouts, REVISION - 1, "server.status", data.clone()),
            json!({"pid": 256})
        );
        assert_eq!(
            history.down_result(&layouts, REVISION, "server.status", data.clone()),
            data
        );
    }
}
