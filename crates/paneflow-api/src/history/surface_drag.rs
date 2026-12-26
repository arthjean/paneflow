use serde_json::{Value, json};

use super::{Layouts, Revision, empty_workspace, items_mut};
use crate::methods::files::FILES_SURFACE;

pub(super) const REVISION: u32 = empty_workspace::REVISION + 1;

pub(super) fn revision() -> Revision {
    Revision {
        down_result,
        ..Revision::new(REVISION)
    }
}

fn down_result(_: &Layouts, method: &str, mut result: Value) -> Value {
    match method {
        "surface_type.list" => {
            for kind in items_mut(&mut result, "types").filter(|kind| kind["name"] == FILES_SURFACE)
            {
                for variant in items_mut(kind, "variants")
                    .filter(|variant| variant["variant"] == "files.browser")
                {
                    hide_drag(variant);
                }
                remove_browser_method(kind);
            }
        }
        "surface.describe" if result["surface"]["variant"] == "files.browser" => {
            hide_drag(&mut result["surface"]);
            remove_browser_method(&mut result);
        }
        "workspace.list_surfaces" => {
            for surface in items_mut(&mut result, "surfaces")
                .filter(|surface| surface["variant"] == "files.browser")
            {
                hide_drag(surface);
            }
        }
        _ => {}
    }
    result
}

fn hide_drag(browser: &mut Value) {
    if let Some(drag) = browser.get_mut("drag") {
        *drag = json!([]);
    }
}

fn remove_browser_method(browser: &mut Value) {
    if let Some(methods) = browser
        .get_mut("api")
        .and_then(|api| api.get_mut("methods"))
        .and_then(Value::as_object_mut)
    {
        methods.remove("drag");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::History;

    #[test]
    fn older_clients_do_not_discover_browser_drag_but_keep_existing_drop_and_plugin_methods() {
        let history = History::shipped();
        let browser =
            json!({"variant": "files.browser", "drag": ["file", "directory"], "drop": ["file"]});
        let plugin = json!({"variant": "plugin.example", "drag": ["text/plain"]});
        let api = json!({"methods": {"drag": {}, "drop": {}}});
        let listed = json!({"types": [
            {"name": FILES_SURFACE, "variants": [browser.clone()], "api": api.clone()},
            {"name": "plugin", "variants": [plugin.clone()], "api": api.clone()},
        ]});
        let described = json!({"surface": browser.clone(), "api": api.clone()});
        let workspace = json!({"surfaces": [browser, plugin.clone()]});
        let lower =
            |method, result| history.down_result(&Layouts::default(), REVISION - 1, method, result);
        let listed = lower("surface_type.list", listed);
        assert_eq!(listed["types"][0]["variants"][0]["drag"], json!([]));
        assert_eq!(listed["types"][0]["api"]["methods"], json!({"drop": {}}));
        assert_eq!(listed["types"][1]["variants"][0], plugin);
        assert_eq!(listed["types"][1]["api"], api);
        let described = lower("surface.describe", described);
        assert_eq!(described["surface"]["drag"], json!([]));
        assert_eq!(described["surface"]["drop"], json!(["file"]));
        assert_eq!(described["api"]["methods"], json!({"drop": {}}));
        let workspace = lower("workspace.list_surfaces", workspace);
        assert_eq!(workspace["surfaces"][0]["drag"], json!([]));
        assert_eq!(workspace["surfaces"][1], plugin);
    }
}
