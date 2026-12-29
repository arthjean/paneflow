use serde_json::{Value, json};

use super::{Layouts, Revision, held_notifications, items_mut};

pub(super) const REVISION: u32 = held_notifications::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        down_result,
        ..Revision::new(REVISION)
    }
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    let (list, flag) = match method {
        "surface.list" => ("surfaces", "sandboxed"),
        "surface_type.list" => ("types", "sandbox"),
        _ => return result,
    };
    for row in items_mut(&mut result, list) {
        row[flag] = json!(false);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::History;

    #[test]
    fn an_older_client_still_reads_the_flags_it_requires() {
        let history = History::shipped();
        for (method, list, flag) in [
            ("surface.list", "surfaces", "sandboxed"),
            ("surface_type.list", "types", "sandbox"),
        ] {
            let answer = json!({list: [{"name": "shell"}]});
            let down = |revision| {
                history.down_result(&Layouts::default(), revision, method, answer.clone())
            };
            assert_eq!(down(REVISION), answer);
            assert_eq!(
                down(REVISION - 1),
                json!({list: [{"name": "shell", flag: false}]})
            );
        }
    }
}
