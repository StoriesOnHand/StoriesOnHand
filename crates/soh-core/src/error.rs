use std::fmt;

/// Application-level error for core services. HTTP mapping happens in `soh-server`.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("configuration error: {0}")]
    Config(String),
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("database pool error: {0}")]
    Pool(#[from] r2d2::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("crypto error: {0}")]
    Crypto(String),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Service(String),
}

impl Error {
    /// HTTP status for user-facing core errors.
    pub fn status(&self) -> u16 {
        match self {
            Error::Invalid(_) | Error::Json(_) | Error::Config(_) => 400,
            Error::Forbidden(_) => 403,
            Error::Service(_) => 503,
            Error::Database(_) | Error::Pool(_) | Error::Io(_) | Error::Crypto(_) => 500,
        }
    }

    /// Stable diagnostic code used by the diagnostics store.
    pub fn code(&self) -> &'static str {
        match self {
            Error::Config(_) => "config.invalid",
            Error::Database(_) | Error::Pool(_) => "storage.failed",
            Error::Json(_) => "json.invalid",
            Error::Io(_) => "io.failed",
            Error::Crypto(_) => "crypto.failed",
            Error::Invalid(_) => "input.invalid",
            Error::Forbidden(_) => "access.denied",
            Error::Service(_) => "service.failed",
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

impl From<std::time::SystemTimeError> for Error {
    fn from(e: std::time::SystemTimeError) -> Self {
        Error::Crypto(format!("clock error: {e}"))
    }
}

/// Redacting wrapper for values that must never be logged or serialized.
pub struct Redacted<'a>(pub &'a str);

impl fmt::Debug for Redacted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}