use serde_json::Value;

use super::{Layouts, Revision, items_mut};

pub const REVISION: u32 = super::pairing_relay::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        down_result: without_plugin,
        ..Revision::new(REVISION)
    }
}

fn without_plugin(_: &Layouts, method: &str, mut result: Value) -> Value {
    if method == "surface_type.list" {
        for entry in items_mut(&mut result, "types") {
            if let Some(fields) = entry.as_object_mut() {
                fields.remove("plugin");
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::History;

    #[test]
    fn only_a_current_peer_sees_the_plugin_that_offers_a_type() {
        let history = History::shipped();
        let data =
            json!({"types": [{"name": "ledger", "plugin": "bookkeeping", "sandbox": false}]});
        let layouts = Layouts::default();
        assert_eq!(
            (history.down_result(&layouts, REVISION - 1, "surface_type.list", data.clone()))["types"]
                [0],
            json!({"name": "ledger", "sandbox": false})
        );
        assert_eq!(
            history.down_result(&layouts, REVISION, "surface_type.list", data.clone()),
            data
        );
    }
}
