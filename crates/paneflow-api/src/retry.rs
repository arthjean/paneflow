use serde_json::{Map, Value, json};

use crate::history::{PENDING_LAUNCHES_REVISION, RETRY_KEYS_REVISION};
use crate::methods::layout::LAUNCH_FAILED;
use crate::methods::session::SESSION_CREATE;

pub const FIELD: &str = "idempotency_key";
pub const MAX_KEY_BYTES: usize = 128;
pub(crate) const KEY_DESCRIPTION: &str = "Makes the call safe to send again: a repeat with the same key creates nothing and returns the first answer. A random string of at most 128 bytes, the same for every repeat of one request; it holds for 10 minutes, for the client that sent it and until the server restarts, and each `paneflow api call` is a new client; a connection that speaks an API revision before this field is refused";
pub const METHODS: &[&str] = &[
    "layout.apply",
    "surface.create",
    "surface.open",
    "surface.split",
    "workspace.create",
    "workspace.restore_layout",
    "workspace.up",
];

pub const TOO_MANY_KEYS: &str = "too_many_idempotency_keys";
pub const ANSWER_NOT_KEPT: &str = "idempotent_answer_not_kept";
const CREATING_OPS: &[&str] = &[
    "split",
    "add_surface",
    "open_tab",
    "create_workspace",
    "open_floating",
    "restore_layout",
    "launch_template",
    "undo_close",
];

pub fn keys_since(method: &str) -> u32 {
    if method == SESSION_CREATE {
        PENDING_LAUNCHES_REVISION
    } else {
        RETRY_KEYS_REVISION
    }
}

fn takes_key(method: &str) -> bool {
    method == SESSION_CREATE || METHODS.contains(&method)
}

pub fn creates(method: &str, params: &Value) -> bool {
    let is_creating = |op: &Value| {
        op["op"]
            .as_str()
            .is_some_and(|name| CREATING_OPS.contains(&name))
    };
    takes_key(method)
        && (method != "layout.apply"
            || is_creating(&params["op"])
            || params["ops"]
                .as_array()
                .is_some_and(|ops| ops.iter().any(is_creating)))
}

pub fn goes_first(method: &str) -> bool {
    matches!(method, "prompt.reply" | "client.reply" | "client.unfollow")
}

pub fn waits_for_someone(method: &str) -> bool {
    matches!(
        method,
        "action.invoke"
            | "action.wait"
            | "agent_prompt.resolve"
            | "client.perform"
            | "prompt.request"
            | "prompt.wait"
    )
}

pub fn key_of<'a>(method: &str, params: &'a Value) -> Result<Option<&'a str>, String> {
    if !takes_key(method) {
        return Ok(None);
    }
    match params.get(FIELD) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(key)) if key.len() > MAX_KEY_BYTES => Err(format!(
            "{FIELD} is {} bytes, and the limit is {MAX_KEY_BYTES}",
            key.len()
        )),
        Some(Value::String(key)) => Ok((!key.is_empty() && creates(method, params)).then_some(key)),
        Some(_) => Err(format!("{FIELD} must be a string")),
    }
}

pub(crate) fn asks_for_a_retry_key(method: &str, params: &Value) -> bool {
    takes_key(method)
        && params
            .get(FIELD)
            .is_some_and(|key| !key.is_null() && key != "")
}

pub fn with_key(method: &str, revision: u32, mut params: Value, key: &str) -> Value {
    if revision < keys_since(method)
        || !creates(method, &params)
        || asks_for_a_retry_key(method, &params)
    {
        return params;
    }
    if params.is_null() {
        params = Value::Object(Map::new());
    }
    if let Some(fields) = params.as_object_mut() {
        fields.insert(FIELD.to_string(), Value::from(key));
    }
    params
}

pub fn failed_after_creating(error_data: Option<&Value>) -> bool {
    error_data.is_some_and(|data| data["surface_ids"].is_array() || names_a_failed_session(data))
}

pub fn failed_session(session: &str) -> Value {
    json!({"reason": LAUNCH_FAILED, "session": session})
}

pub(crate) fn names_a_failed_session(error_data: &Value) -> bool {
    error_data["reason"] == LAUNCH_FAILED && error_data["session"].is_string()
}

pub fn carries_a_secret(method: &str) -> bool {
    method.starts_with("prompt.")
        || method.starts_with("server.pairing.")
        || method.starts_with("server.tailscale.")
        || matches!(method, "client.bootstrap" | "data.connect")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_methods_that_take_a_key_are_the_ones_whose_params_declare_it() {
        let mut declared: Vec<&str> = crate::declarations()
            .iter()
            .filter(|descriptor| descriptor.params_schema()["properties"][FIELD].is_object())
            .map(|descriptor| descriptor.name())
            .collect();
        declared.sort_unstable();
        assert_eq!(declared, METHODS);
        let hosted = crate::methods::host_catalog().unwrap();
        let create = hosted.get(SESSION_CREATE).unwrap();
        assert!(create.params_schema()["properties"][FIELD].is_object());
    }

    #[test]
    fn every_prompt_method_carries_a_secret_and_every_urgent_method_exists() {
        let names: Vec<&str> = crate::declarations()
            .iter()
            .map(|descriptor| descriptor.name())
            .collect();
        for method in [
            "prompt.request",
            "prompt.wait",
            "prompt.reply",
            "prompt.follow",
        ] {
            assert!(
                names.contains(&method) && carries_a_secret(method),
                "{method}"
            );
        }
        for method in ["prompt.reply", "client.reply", "client.unfollow"] {
            assert!(names.contains(&method) && goes_first(method), "{method}");
        }
        assert!(!goes_first("prompt.wait") && !carries_a_secret("workspace.view"));
    }

    #[test]
    fn a_key_is_a_string_of_at_most_128_bytes() {
        let read = |key: Value| {
            let params = json!({"idempotency_key": key});
            key_of("surface.split", &params).map(|key| key.map(str::to_owned))
        };
        for nothing in [json!(null), json!("")] {
            assert_eq!(read(nothing), Ok(None));
        }
        assert_eq!(key_of("surface.split", &json!({})), Ok(None));
        let longest = "é".repeat(64);
        assert_eq!(read(json!(longest)), Ok(Some(longest.clone())));
        assert_eq!(
            read(json!(format!("{longest}a"))),
            Err("idempotency_key is 129 bytes, and the limit is 128".into())
        );
        for wrong in [json!(1), json!(true), json!(["a"]), json!({"a": 1})] {
            assert_eq!(read(wrong), Err("idempotency_key must be a string".into()));
        }
        assert_eq!(
            key_of("surface.focus", &json!({"idempotency_key": 1})),
            Ok(None)
        );
    }

    #[test]
    fn a_layout_change_takes_a_key_only_when_it_creates_something() {
        let read =
            |params: Value| key_of("layout.apply", &params).map(|key| key.map(str::to_owned));
        let drag = json!({"idempotency_key": "k", "ops": [{"op": "set_ratios"}]});
        assert_eq!(read(drag), Ok(None));
        for params in [
            json!({"idempotency_key": "k", "op": {"op": "open_tab"}}),
            json!({"idempotency_key": "k", "ops": [{"op": "set_ratios"}, {"op": "split"}]}),
        ] {
            assert_eq!(read(params), Ok(Some("k".into())));
        }
        let bare = json!({"ops": [{"op": "set_ratios"}]});
        assert_eq!(
            with_key("layout.apply", RETRY_KEYS_REVISION, bare.clone(), "k"),
            bare
        );
    }

    #[test]
    fn a_client_adds_its_key_only_where_the_server_reads_one() {
        let newest = RETRY_KEYS_REVISION;
        assert_eq!(
            with_key("workspace.create", newest, Value::Null, "k"),
            json!({"idempotency_key": "k"})
        );
        assert_eq!(
            with_key(
                "workspace.create",
                newest,
                json!({"idempotency_key": "mine"}),
                "k"
            ),
            json!({"idempotency_key": "mine"})
        );
        assert_eq!(
            with_key("session.create", PENDING_LAUNCHES_REVISION, json!({}), "k"),
            json!({"idempotency_key": "k"})
        );
        for (method, revision) in [
            ("workspace.create", newest - 1),
            ("surface.focus", newest),
            ("session.create", PENDING_LAUNCHES_REVISION - 1),
        ] {
            assert_eq!(with_key(method, revision, json!({}), "k"), json!({}));
        }
    }
}
