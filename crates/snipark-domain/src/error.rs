use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DomainError {
    #[error("category name cannot be empty or whitespace")]
    EmptyCategoryName,
    #[error("category name already exists: {0}")]
    DuplicateCategoryName(String),
    #[error("cannot delete or hide protected system category")]
    ProtectedSystemCategory,
    #[error("keybinding conflict between {existing:?} and {incoming:?}")]
    KeybindingConflict { existing: String, incoming: String },
    #[error("unsupported keybinding profile format version: {0}")]
    UnsupportedBindingFormat(u32),
    #[error("keybinding profile platform mismatch: expected {expected}, got {actual}")]
    BindingPlatformMismatch { expected: String, actual: String },
    #[error("invalid key chord: {0}")]
    InvalidKeyChord(String),
}
