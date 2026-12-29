use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SURFACE_UNAVAILABLE: &str = "surface_unavailable";
pub const RESTORING: &str = "restoring";
pub const RESTORE_FAILED: &str = "restore_failed";
pub const TYPE_MISSING: &str = "type_missing";
pub const STILL_ENDING: &str = "still_ending";
pub const TYPE_BUSY: &str = "type_busy";
pub const REMOTE_CONNECTION_NEEDS_ANSWER: &str = "remote_connection_needs_answer";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AvailabilityState {
    #[schemars(description = "Calls wait until it runs")]
    Starting,
    #[serde(other)]
    #[schemars(description = "Calls and input fail at once with the code surface_unavailable")]
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Availability {
    #[schemars(description = "Treat a value you do not know as unavailable")]
    pub state: AvailabilityState,
    #[schemars(
        description = "A short stable word that says why: restoring, restore_failed, type_missing, still_ending (its previous run has not ended), type_busy (too many surfaces of its type are starting), or the word given for a type that stopped. More may come: show one you do not know as it is, or show message"
    )]
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The reason as a sentence for people, written by the server")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "When the surface is next tried without anyone asking, as an RFC 3339 time in UTC; absent when no time is set"
    )]
    pub retry_at: Option<String>,
}

impl Availability {
    pub fn starting() -> Self {
        Self {
            state: AvailabilityState::Starting,
            reason: RESTORING.into(),
            message: Some("The surface is starting again.".into()),
            retry_at: None,
        }
    }

    pub fn unavailable(reason: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            state: AvailabilityState::Unavailable,
            reason: reason.into(),
            message: Some(message.into()),
            retry_at: None,
        }
    }

    pub fn is_starting(&self) -> bool {
        self.state == AvailabilityState::Starting
    }

    pub fn comes_back(&self) -> bool {
        self.is_starting() || self.retry_at.is_some()
    }

    pub fn explanation(&self) -> &str {
        self.message.as_deref().unwrap_or(&self.reason)
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_default()
    }
}
