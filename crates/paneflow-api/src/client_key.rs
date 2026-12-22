use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const ACTION_FAILED: &str = "action_failed";

pub fn mark_action_failed(data: Option<serde_json::Value>) -> serde_json::Value {
    let mut fields = match data {
        Some(serde_json::Value::Object(fields)) => fields,
        _ => serde_json::Map::new(),
    };
    fields.insert(ACTION_FAILED.to_owned(), serde_json::Value::Bool(true));
    serde_json::Value::Object(fields)
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KeyAction {
    Press,
    Repeat,
    Release,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientKey {
    pub key: String,
    pub mods: String,
    pub consumed_mods: String,
    pub text: String,
    pub unshifted_codepoint: u32,
    pub composing: bool,
    pub action: KeyAction,
}
