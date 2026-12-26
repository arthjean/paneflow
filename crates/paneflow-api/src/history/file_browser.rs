use serde_json::Value;

use super::{Layouts, Revision, plugin_lifecycle};
use crate::methods::files::{FILES_SURFACE, methods};

pub(super) const REVISION: u32 = plugin_lifecycle::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        requires: |method, params| {
            method == "surface.create" && params["variant"] == "files.browser"
        },
        down_result,
        ..Revision::new(REVISION)
    }
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    match method {
        "surface_type.list" => {
            if let Some(types) = result.get_mut("types").and_then(Value::as_array_mut) {
                for kind in types
                    .iter_mut()
                    .filter(|kind| kind["name"] == FILES_SURFACE)
                {
                    if let Some(variants) = kind.get_mut("variants").and_then(Value::as_array_mut) {
                        variants.retain(|variant| variant["name"] != "browser");
                    }
                    keep_file_service(kind);
                }
            }
        }
        "surface.describe" if result["surface"]["type"] == FILES_SURFACE => {
            keep_file_service(&mut result);
        }
        _ => {}
    }
    result
}

fn keep_file_service(result: &mut Value) {
    if let Some(advertised) = result
        .get_mut("api")
        .and_then(|api| api.get_mut("methods"))
        .and_then(Value::as_object_mut)
    {
        let known = methods();
        advertised.retain(|name, _| known.contains_key(name));
        if let Some(rename) = known.get("rename")
            && advertised.contains_key("rename")
            && let Ok(rename) = serde_json::to_value(rename)
        {
            advertised.insert("rename".into(), rename);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::history::History;

    #[test]
    fn old_clients_only_discover_the_file_service() {
        let result = json!({"types": [{
            "name": FILES_SURFACE,
            "variants": [{"name": "service"}, {"name": "browser"}],
            "api": {"methods": {"list": {}, "selected": {}}}
        }]});
        let history = History::shipped();
        let down = history.down_result(
            &Layouts::default(),
            REVISION - 1,
            "surface_type.list",
            result,
        );
        assert_eq!(down["types"][0]["variants"], json!([{"name": "service"}]));
        assert_eq!(down["types"][0]["api"]["methods"], json!({"list": {}}));
        assert_eq!(
            history.request_since("surface.create", &json!({"variant": "files.browser"})),
            REVISION
        );
    }
}
