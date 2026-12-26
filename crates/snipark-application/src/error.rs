use thiserror::Error;

use snipark_domain::DomainError;
use snipark_storage::StorageError;
use snipark_translation::TranslationError;

#[derive(Debug, Error)]
pub enum AppError {
    #[error(transparent)]
    Domain(#[from] DomainError),
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Translation(#[from] TranslationError),
    #[error("internal state lock poisoned")]
    LockPoisoned,
    #[error("clipboard operation failed: {0}")]
    ClipboardFailed(String),
    #[error("platform operation failed: {0}")]
    Platform(String),
    #[error("nothing to undo")]
    NothingToUndo,
}
