#[derive(Clone, Debug, thiserror::Error)]
pub enum GhosttyError {
    #[error("terminal dimensions must be within 1..={max}: got {cols}x{rows}")]
    InvalidDimensions { cols: usize, rows: usize, max: u16 },
    #[error("libghostty ABI mismatch: {0}")]
    AbiMismatch(String),
    #[error("libghostty `{operation}` failed with result {code}")]
    Ffi { operation: &'static str, code: i32 },
    #[error("libghostty `{operation}` batch read failed: {detail}")]
    BatchRead {
        operation: &'static str,
        detail: String,
    },
    #[error("{resource} exceeds the {limit}-unit safety cap")]
    LimitExceeded {
        resource: &'static str,
        limit: usize,
    },
    #[error("libghostty returned invalid UTF-8 for {0}")]
    InvalidUtf8(&'static str),
    #[error("the terminal snapshot is not usable: {0}")]
    InvalidSnapshot(String),
    #[error("paste contains control sequences and requires explicit approval")]
    UnsafePaste,
}

pub type Result<T> = std::result::Result<T, GhosttyError>;
