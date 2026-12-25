use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const SELECTION_COPIED: &str = "terminal.selection_copied";
pub const URL_CLICKED: &str = "terminal.url_clicked";
pub const INLINE_SELECTION_BYTES: usize = 4 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SelectionCopied {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "What was selected. Absent when it is over 4096 bytes")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Reads a longer text with terminal.blob_read, for this client alone and for a few minutes. Absent when text holds it; when both are absent the selection is too large to keep"
    )]
    pub id: Option<u64>,
    #[schemars(description = "The size of the whole text in bytes")]
    pub bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UrlClicked {
    #[schemars(
        description = "The address, exactly as the program wrote it. It can hold anything: check it before you open it"
    )]
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PointerNews {
    SelectionCopied(SelectionCopied),
    UrlClicked(UrlClicked),
}

impl PointerNews {
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::SelectionCopied(_) => SELECTION_COPIED,
            Self::UrlClicked(_) => URL_CLICKED,
        }
    }

    pub fn payload(&self) -> Map<String, Value> {
        let fields = match self {
            Self::SelectionCopied(copied) => json!(copied),
            Self::UrlClicked(clicked) => json!(clicked),
        };
        match fields {
            Value::Object(fields) => fields,
            _ => Map::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PrivateEvent {
    #[schemars(description = "Milliseconds since the Unix epoch when it happened")]
    pub ts: u64,
    #[serde(rename = "type")]
    #[schemars(description = "What the mouse of this client did")]
    pub kind: String,
    pub workspace_id: u64,
    pub surface_id: u64,
    #[schemars(description = "The terminal session id the host assigned")]
    pub session: String,
    pub payload: Map<String, Value>,
}

impl PrivateEvent {
    pub fn new(
        ts: u64,
        (workspace_id, surface_id): (u64, u64),
        session: String,
        news: &PointerNews,
    ) -> Self {
        Self {
            ts,
            kind: news.kind().to_owned(),
            workspace_id,
            surface_id,
            session,
            payload: news.payload(),
        }
    }
}
