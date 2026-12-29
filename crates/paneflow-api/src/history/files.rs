use serde_json::Value;

use super::{Layouts, Revision, targets};
use crate::methods::files::FILES_SURFACE;

pub(super) const REVISION: u32 = targets::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        down_result,
        ..Revision::new(REVISION)
    }
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    if method == "surface_type.list"
        && let Some(types) = result.get_mut("types").and_then(Value::as_array_mut)
    {
        types.retain(|known| known["name"] != FILES_SURFACE);
    }
    result
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::History;

    #[test]
    fn an_older_client_lists_the_types_it_knew() {
        let named = |name: &str| json!({"name": name, "sandbox": false});
        let listed = json!({"generation": 3, "types": [
            named("terminal"), named("document"), named(FILES_SURFACE)
        ]});
        let down = |revision, method: &str| {
            History::shipped().down_result(&Layouts::default(), revision, method, listed.clone())
        };
        assert_eq!(
            down(REVISION - 1, "surface_type.list"),
            json!({"generation": 3, "types": [named("terminal"), named("document")]})
        );
        assert_eq!(down(REVISION, "surface_type.list"), listed);
        assert_eq!(down(REVISION - 1, "surface.list"), listed);
    }
}
