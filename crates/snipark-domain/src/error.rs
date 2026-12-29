use thiserror::Error;

use crate::keybindings::CommandId;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DomainError {
    #[error("category name cannot be empty or whitespace")]
    EmptyCategoryName,
    #[error("category name already exists: {0}")]
    DuplicateCategoryName(String),
    #[error("cannot delete or hide protected system category")]
    ProtectedSystemCategory,
    #[error("keybinding conflict between {existing:?} and {incoming:?}")]
    KeybindingConflict {
        existing: CommandId,
        incoming: CommandId,
    },
    #[error("global hotkey for {command:?} requires Ctrl, Alt, or Cmd/Win (or a function key)")]
    GlobalHotkeyRequiresModifier { command: CommandId },
    #[error("shortcut {shortcut} for {command:?} is reserved by the system")]
    ReservedSystemShortcut {
        command: CommandId,
        shortcut: String,
    },
    #[error("unsupported keybinding profile format version: {0}")]
    UnsupportedBindingFormat(u32),
    #[error("keybinding profile platform mismatch: expected {expected}, got {actual}")]
    BindingPlatformMismatch { expected: String, actual: String },
    #[error("invalid key chord: {0}")]
    InvalidKeyChord(String),
}
