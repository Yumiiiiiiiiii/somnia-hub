//! Application error type. `code` is a stable machine key the UI maps to a localized message.
use serde::Serialize;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("zip error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("unsafe path: {0}")]
    UnsafePath(String),
    #[error("unsafe archive: {0}")]
    UnsafeArchive(String),
    #[error("integrity check failed: {0}")]
    Integrity(String),
    /// An SDK update failed and the original SDK folders are still parked in `dir`. The message is
    /// `dir`, a newline, then the cause: the UI splits it to keep the folder on screen.
    #[error("{dir}\n{cause}")]
    OriginalsKept { dir: String, cause: String },
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Other(String),
}

impl AppError {
    pub fn code(&self) -> &'static str {
        match self {
            AppError::Io(_) => "io",
            AppError::Json(_) => "json",
            AppError::Http(_) => "http",
            AppError::Db(_) => "db",
            AppError::Zip(_) => "zip",
            AppError::UnsafePath(_) => "unsafe_path",
            AppError::UnsafeArchive(_) => "unsafe_archive",
            AppError::Integrity(_) => "integrity",
            AppError::OriginalsKept { .. } => "originals_kept",
            AppError::NotFound(_) => "not_found",
            AppError::Conflict(_) => "conflict",
            AppError::Cancelled => "cancelled",
            AppError::Other(_) => "other",
        }
    }
}

#[derive(Serialize)]
struct Wire<'a> {
    code: &'a str,
    message: String,
}

impl Serialize for AppError {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        Wire { code: self.code(), message: self.to_string() }.serialize(s)
    }
}

pub type Result<T> = std::result::Result<T, AppError>;
