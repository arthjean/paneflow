#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InstallError {
    #[error("the download was cancelled")]
    Cancelled,
    #[error("download interrupted: {0}")]
    Network(String),
    #[error("the download is larger than the {limit} bytes it announced")]
    TooLarge { limit: u64 },
    #[error("the runtime archive is not signed by Paneflow: {0}")]
    Signature(String),
    #[error("the runtime failed this system's trust check: {0}")]
    Untrusted(String),
    #[error("the runtime archive does not match its checksum (expected {expected}, got {actual})")]
    Checksum { expected: String, actual: String },
    #[error("the runtime archive is malformed: {0}")]
    Archive(String),
    #[error("the runtime manifest is wrong: {0}")]
    Manifest(String),
    #[error("{0}")]
    Io(String),
    #[error("no browser runtime for this Paneflow is published: {0}")]
    NoOffer(String),
}

impl InstallError {
    pub fn retryable(&self) -> bool {
        matches!(self, Self::Cancelled | Self::Network(_) | Self::Io(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct FetchError(pub String);
