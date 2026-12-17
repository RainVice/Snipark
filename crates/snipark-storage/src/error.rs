use thiserror::Error;

use snipark_domain::DomainError;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("unsupported database schema version: found {found}, expected {expected}")]
    UnsupportedFormatVersion { found: String, expected: String },
    #[error("database file is corrupt or unrecognized: {0}")]
    CorruptDatabase(String),
    #[error("entry is locked and cannot be deleted until unlocked: {0}")]
    EntryLocked(String),
    #[error("entry not found: {0}")]
    NotFound(String),
    #[error("sqlite error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("domain error: {0}")]
    Domain(#[from] DomainError),
    #[error("secret store error: {0}")]
    SecretStore(String),
}
