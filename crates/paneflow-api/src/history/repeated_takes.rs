use serde_json::Value;

use super::{Revision, server_selection};

pub(super) const REVISION: u32 = server_selection::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        requires: names_its_take,
        ..Revision::new(REVISION)
    }
}

fn names_its_take(method: &str, payload: &Value) -> bool {
    method == "surface.announcements" && !payload["take_id"].is_null()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::{History, announcements};

    #[test]
    fn only_a_take_with_an_id_needs_the_revision() {
        let since = |params| History::shipped().request_since("surface.announcements", &params);
        assert_eq!(since(json!({"take": true, "take_id": "a"})), REVISION);
        for params in [
            json!({"take": true}),
            json!({"take": true, "take_id": null}),
        ] {
            assert_eq!(since(params), announcements::REVISION);
        }
    }
}
