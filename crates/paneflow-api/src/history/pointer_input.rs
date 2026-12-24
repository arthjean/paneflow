use serde_json::Value;

use super::Revision;

pub(super) const REVISION: u32 = super::undo_closes::REVISION + 1;
const FIRST_BUTTONS: [&str; 4] = ["left", "middle", "right", "none"];

pub(super) fn revision() -> Revision {
    Revision {
        requires: uses_more_buttons_or_pages,
        ..Revision::new(REVISION)
    }
}

fn uses_more_buttons_or_pages(method: &str, payload: &Value) -> bool {
    let event = &payload["event"]["payload"];
    method == "surface.event"
        && (event["unit"] == "pages"
            || event["button"]
                .as_str()
                .is_some_and(|button| !FIRST_BUTTONS.contains(&button)))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_the_new_buttons_and_pages_need_this_revision() {
        for (payload, expected) in [
            (json!({"button": "left"}), false),
            (json!({"button": "eight"}), true),
            (json!({"unit": "lines"}), false),
            (json!({"unit": "pages"}), true),
            (json!({"text": "pages"}), false),
        ] {
            let params = json!({"event": {"type": "any", "payload": payload}});
            assert_eq!(
                uses_more_buttons_or_pages("surface.event", &params),
                expected,
                "{params}"
            );
        }
    }
}
