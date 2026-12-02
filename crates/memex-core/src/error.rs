use serde::Serialize;
use std::fmt;

/// Broad error category. Maps one-to-one to an HTTP status in the API layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    NotFound,
    Forbidden,
    Unauthorized,
    Conflict,
    Invalid,
    TooLarge,
    RateLimited,
    Internal,
}

/// An error with a stable, translatable code.
///
/// `code` is a Fluent message id (for example `error-path-invalid`); clients
/// translate it locally. `message` is an English fallback meant for logs and
/// for non-interactive clients such as MCP.
#[derive(Debug, Clone, Serialize)]
pub struct Error {
    pub kind: ErrorKind,
    pub code: String,
    pub message: String,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(kind: ErrorKind, code: &str, message: impl Into<String>) -> Self {
        Self { kind, code: code.to_string(), message: message.into() }
    }
    pub fn not_found(what: &str) -> Self {
        Self::new(ErrorKind::NotFound, "error-not-found", format!("{what} not found"))
    }
    pub fn forbidden() -> Self {
        Self::new(ErrorKind::Forbidden, "error-forbidden", "you do not have permission to do this")
    }
    pub fn unauthorized() -> Self {
        Self::new(ErrorKind::Unauthorized, "error-unauthorized", "authentication required")
    }
    pub fn invalid(code: &str, message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Invalid, code, message)
    }
    pub fn conflict(code: &str, message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Conflict, code, message)
    }
    pub fn internal(message: impl fmt::Display) -> Self {
        Self::new(ErrorKind::Internal, "error-internal", message.to_string())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::NotFound {
            Error::not_found("file")
        } else {
            Error::internal(e)
        }
    }
}
