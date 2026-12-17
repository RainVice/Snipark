use serde::{Deserialize, Serialize};

use crate::error::DomainError;

pub const KEYBINDING_FORMAT_VERSION: u32 = 1;

pub fn current_platform_tag() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingScope {
    Global,
    Panel,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum CommandId {
    TogglePanel,
    PasteSelected,
    PastePlainText,
    PasteKeepOpen,
    CopySelected,
    TranslateToggle,
    AssignCategory,
    FocusSearch,
    TogglePin,
    ToggleFavorite,
    ToggleLock,
    EditEntry,
    DeleteEntry,
    UndoDelete,
    ToggleLargePreview,
    QuickPaste { index: u8 },
    OpenCategory { category_id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

impl Modifiers {
    pub const fn none() -> Self {
        Self {
            ctrl: false,
            alt: false,
            shift: false,
            meta: false,
        }
    }

    pub const fn ctrl() -> Self {
        Self {
            ctrl: true,
            alt: false,
            shift: false,
            meta: false,
        }
    }

    pub const fn primary(is_macos: bool) -> Self {
        if is_macos {
            Self {
                ctrl: false,
                alt: false,
                shift: false,
                meta: true,
            }
        } else {
            Self::ctrl()
        }
    }

    pub const fn shift() -> Self {
        Self {
            ctrl: false,
            alt: false,
            shift: true,
            meta: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyChord {
    pub modifiers: Modifiers,
    pub key: String,
}

impl KeyChord {
    pub fn new(modifiers: Modifiers, key: impl Into<String>) -> Self {
        Self {
            modifiers,
            key: key.into(),
        }
    }

    pub fn display_label(&self, is_macos: bool) -> String {
        let mut parts = Vec::new();
        if self.modifiers.ctrl {
            parts.push(if is_macos { "⌃" } else { "Ctrl" });
        }
        if self.modifiers.alt {
            parts.push(if is_macos { "⌥" } else { "Alt" });
        }
        if self.modifiers.shift {
            parts.push(if is_macos { "⇧" } else { "Shift" });
        }
        if self.modifiers.meta {
            parts.push(if is_macos { "⌘" } else { "Win" });
        }
        let key_disp = match self.key.as_str() {
            "Backquote" | "`" => "`".to_string(),
            "Enter" => "Enter".to_string(),
            "Space" => "Space".to_string(),
            "Delete" => "Del".to_string(),
            other => other.to_uppercase(),
        };
        parts.push(&key_disp);
        if is_macos {
            parts.join("")
        } else {
            parts.join("+")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyBindingEntry {
    pub command: CommandId,
    pub scope: BindingScope,
    pub chords: Vec<KeyChord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeybindingProfile {
    pub platform: String,
    pub format_version: u32,
    pub bindings: Vec<KeyBindingEntry>,
}

impl KeybindingProfile {
    pub fn default_for_platform(platform: &str) -> Self {
        let is_macos = platform == "macos";
        let primary = Modifiers::primary(is_macos);
        let mut bindings = vec![
            // D01: Control + Backquote on both Windows and macOS
            KeyBindingEntry {
                command: CommandId::TogglePanel,
                scope: BindingScope::Global,
                chords: vec![KeyChord::new(Modifiers::ctrl(), "Backquote")],
            },
            KeyBindingEntry {
                command: CommandId::PasteSelected,
                scope: BindingScope::Panel,
                chords: vec![KeyChord::new(Modifiers::none(), "Enter")],
            },
            KeyBindingEntry {
                command: CommandId::PastePlainText,
                scope: BindingScope::Panel,
                chords: vec![KeyChord::new(Modifiers::shift(), "Enter")],
            },
            KeyBindingEntry {
                command: CommandId::PasteKeepOpen,
                scope: BindingScope::Panel,
                chords: vec![KeyChord::new(primary, "Enter")],
            },
            KeyBindingEntry {
                command: CommandId::CopySelected,
                scope: BindingScope::Panel,
                chords: vec![KeyChord::new(primary, "C")],
            },
            KeyBindingEntry {
                command: CommandId::TranslateToggle,
                scope: BindingScope::Panel,
                chords: vec![KeyChord::new(primary, "T")],
            },
            KeyBindingEntry {
                command: CommandId::AssignCategory,
                scope: BindingScope::Panel,
                chords: vec![KeyChord::new(primary, "G")],
            },
            KeyBindingEntry {
                command: CommandId::FocusSearch,
                scope: BindingScope::Panel,
                chords: vec![KeyChord::new(primary, "F")],
            },
            KeyBindingEntry {
                command: CommandId::ToggleFavorite,
                scope: BindingScope::Panel,
                chords: vec![KeyChord::new(primary, "D")],
            },
            KeyBindingEntry {
                command: CommandId::TogglePin,
                scope: BindingScope::Panel,
                chords: vec![KeyChord::new(primary, "P")],
            },
            KeyBindingEntry {
                command: CommandId::EditEntry,
                scope: BindingScope::Panel,
                chords: vec![KeyChord::new(primary, "E")],
            },
            KeyBindingEntry {
                command: CommandId::ToggleLargePreview,
                scope: BindingScope::Panel,
                chords: vec![KeyChord::new(Modifiers::none(), "Space")],
            },
            KeyBindingEntry {
                command: CommandId::DeleteEntry,
                scope: BindingScope::Panel,
                chords: vec![KeyChord::new(Modifiers::none(), "Delete")],
            },
            KeyBindingEntry {
                command: CommandId::UndoDelete,
                scope: BindingScope::Panel,
                chords: vec![KeyChord::new(primary, "Z")],
            },
        ];

        for idx in 1..=9u8 {
            bindings.push(KeyBindingEntry {
                command: CommandId::QuickPaste { index: idx },
                scope: BindingScope::Panel,
                chords: vec![KeyChord::new(primary, idx.to_string())],
            });
        }

        Self {
            platform: platform.to_string(),
            format_version: KEYBINDING_FORMAT_VERSION,
            bindings,
        }
    }

    pub fn validate(&self, expected_platform: &str) -> Result<(), DomainError> {
        if self.format_version != KEYBINDING_FORMAT_VERSION {
            return Err(DomainError::UnsupportedBindingFormat(self.format_version));
        }
        if self.platform != expected_platform {
            return Err(DomainError::BindingPlatformMismatch {
                expected: expected_platform.to_string(),
                actual: self.platform.clone(),
            });
        }

        for (i, a) in self.bindings.iter().enumerate() {
            for chord in &a.chords {
                if chord.key.trim().is_empty() {
                    return Err(DomainError::InvalidKeyChord("empty key".into()));
                }
            }
            for b in self.bindings.iter().skip(i + 1) {
                if a.scope != b.scope {
                    continue;
                }
                for chord in &a.chords {
                    if b.chords.contains(chord) {
                        return Err(DomainError::KeybindingConflict {
                            existing: format!("{:?}", a.command),
                            incoming: format!("{:?}", b.command),
                        });
                    }
                }
            }
        }
        Ok(())
    }

    pub fn primary_label(&self, cmd: &CommandId) -> Option<String> {
        let is_macos = self.platform == "macos";
        self.bindings
            .iter()
            .find(|b| &b.command == cmd)
            .and_then(|b| b.chords.first())
            .map(|c| c.display_label(is_macos))
    }

    pub fn remove_category_binding(&mut self, category_id: &str) {
        self.bindings.retain(|b| {
            !matches!(&b.command, CommandId::OpenCategory { category_id: id } if id == category_id)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_profiles_validate_on_both_platforms() {
        let win = KeybindingProfile::default_for_platform("windows");
        assert!(win.validate("windows").is_ok());
        assert_eq!(
            win.primary_label(&CommandId::TogglePanel).as_deref(),
            Some("Ctrl+`")
        );

        let mac = KeybindingProfile::default_for_platform("macos");
        assert!(mac.validate("macos").is_ok());
        assert_eq!(
            mac.primary_label(&CommandId::TogglePanel).as_deref(),
            Some("⌃`")
        );
    }

    #[test]
    fn detects_conflicts_and_platform_mismatch() {
        let mut win = KeybindingProfile::default_for_platform("windows");
        assert!(win.validate("macos").is_err());

        win.bindings.push(KeyBindingEntry {
            command: CommandId::ToggleLock,
            scope: BindingScope::Panel,
            chords: vec![KeyChord::new(Modifiers::ctrl(), "T")],
        });
        assert!(matches!(
            win.validate("windows"),
            Err(DomainError::KeybindingConflict { .. })
        ));
    }
}
