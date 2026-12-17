use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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
