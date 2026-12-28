use serde_json::Value;

use super::{Layouts, Revision, aimed_input};

pub(super) const REVISION: u32 = aimed_input::REVISION + 1;
const METHOD: &str = "surface.announcements";

pub(super) fn revision() -> Revision {
    Revision {
        requires: holds,
        down_result,
        ..Revision::new(REVISION)
    }
}

fn holds(method: &str, payload: &Value) -> bool {
    method == METHOD
        && ["hold", "shown", "release"]
            .iter()
            .any(|field| !payload[field].is_null())
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    if method == METHOD
        && let Some(fields) = result.as_object_mut()
    {
        fields.remove("held");
    }
    result
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::{History, announcements, repeated_takes};

    #[test]
    fn only_a_hold_needs_the_revision_and_an_older_client_is_not_told_of_one() {
        let history = History::shipped();
        for (params, since) in [
            (json!({"take": true, "hold": "a"}), REVISION),
            (json!({"shown": [1]}), REVISION),
            (json!({"release": true}), REVISION),
            (
                json!({"take": true, "take_id": "a"}),
                repeated_takes::REVISION,
            ),
            (json!({"take": true, "hold": null}), announcements::REVISION),
        ] {
            assert_eq!(history.request_since(METHOD, &params), since, "{params}");
        }
        let answer = json!({"notifications": [], "held": true});
        let down =
            |revision| history.down_result(&Layouts::default(), revision, METHOD, answer.clone());
        assert_eq!(down(REVISION), answer);
        assert_eq!(down(REVISION - 1), json!({"notifications": []}));
    }
}
