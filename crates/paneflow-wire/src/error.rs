use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    BadRequest,
    NotFound,
    MethodNotFound,
    SessionNotFound,
    Conflict,
    SurfaceUnavailable,
    NotSupported,
    Refused,
    ClientUnavailable,
    TooLarge,
    RevisionTooLow,
    Timeout,
    Internal,
}

impl ErrorCode {
    pub const ALL: [Self; 13] = [
        Self::BadRequest,
        Self::NotFound,
        Self::MethodNotFound,
        Self::SessionNotFound,
        Self::Conflict,
        Self::SurfaceUnavailable,
        Self::NotSupported,
        Self::Refused,
        Self::ClientUnavailable,
        Self::TooLarge,
        Self::RevisionTooLow,
        Self::Timeout,
        Self::Internal,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BadRequest => "bad_request",
            Self::NotFound => "not_found",
            Self::MethodNotFound => "method_not_found",
            Self::SessionNotFound => "session_not_found",
            Self::Conflict => "conflict",
            Self::SurfaceUnavailable => "surface_unavailable",
            Self::NotSupported => "not_supported",
            Self::Refused => "refused",
            Self::ClientUnavailable => "client_unavailable",
            Self::TooLarge => "too_large",
            Self::RevisionTooLow => "revision_too_low",
            Self::Timeout => "timeout",
            Self::Internal => "internal",
        }
    }

    pub const fn status(self) -> u16 {
        match self {
            Self::BadRequest | Self::NotSupported | Self::RevisionTooLow => 400,
            Self::NotFound | Self::MethodNotFound | Self::SessionNotFound => 404,
            Self::Conflict | Self::SurfaceUnavailable | Self::ClientUnavailable => 409,
            Self::Refused => 403,
            Self::TooLarge => 413,
            Self::Timeout => 504,
            Self::Internal => 500,
        }
    }

    pub fn named(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|known| known.as_str() == code)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
    pub status: u16,
    pub data: Option<Value>,
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            status: code.status(),
            data: None,
        }
    }

    pub fn with_data(mut self, data: Option<Value>) -> Self {
        self.data = data.filter(|data| !data.is_null());
        self
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }

    pub fn to_value(&self) -> Value {
        let mut value = json!({
            "code": self.code.as_str(),
            "message": self.message,
            "status": self.status,
        });
        if let Some(data) = &self.data {
            value["data"] = data.clone();
        }
        value
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for ApiError {}
