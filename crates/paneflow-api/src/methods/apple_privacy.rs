use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{NO_FALLBACK, NoParams};
use crate::descriptor::{Audience, Owner, Reply};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FileAccessRequest {
    #[schemars(description = "An absolute local path")]
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Optional Apple access token. Ignored outside macOS.")]
    pub token: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GrantFileAccessParams {
    #[schemars(length(max = 256))]
    pub files: Vec<FileAccessRequest>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileAccess {
    Readable,
    Granted,
    Denied,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileAccessResult {
    pub path: String,
    pub access: FileAccess,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GrantFileAccessOutput {
    pub files: Vec<FileAccessResult>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyStatus {
    Granted,
    Denied,
    NotDetermined,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PrivacyServiceStatus {
    pub service: String,
    pub status: PrivacyStatus,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PrivacyStatusOutput {
    #[schemars(description = "An empty list outside macOS")]
    pub services: Vec<PrivacyServiceStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub responsible_path: Option<String>,
}

method! {
    GrantFileAccess {
        name: "server.apple.grant_file_access",
        summary: "Check whether the server can read local paths. Local control only.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Inline,
        local: true,
        notes: &["On Windows and Linux this is a read-only diagnostic. Use a plain local disk path on Windows or a path on a local root filesystem on Linux."],
        params: GrantFileAccessParams,
        result: GrantFileAccessOutput,
        examples: [({"files":[{"path":"/tmp/note.txt"}]} => {"files":[{"path":"/tmp/note.txt","access":"readable"}]})],
    }
}

method! {
    ReadPrivacyStatus {
        name: "server.apple.privacy_status",
        summary: "Report Apple privacy services. The service list is empty on Windows and Linux. Local control only.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::NotPane,
        reply: Reply::Inline,
        local: true,
        params: NoParams,
        result: PrivacyStatusOutput,
        examples: [({} => {"services":[]})],
    }
}
