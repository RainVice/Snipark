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
    StartScreenshot,
    PinClipboard,
    StartRecording,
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

/// Normalizes platform/GPUI key names into Snipark's single canonical key identifier.
pub fn normalize_key_name(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "`" | "backquote" => "Backquote".to_string(),
        "" => String::new(),
        " " | "space" => "Space".to_string(),
        "enter" | "return" => "Enter".to_string(),
        "tab" => "Tab".to_string(),
        "escape" | "esc" => "Escape".to_string(),
        "backspace" => "Backspace".to_string(),
        "delete" | "del" => "Delete".to_string(),
        "insert" => "Insert".to_string(),
        "home" => "Home".to_string(),
        "end" => "End".to_string(),
        "pageup" => "PageUp".to_string(),
        "pagedown" => "PageDown".to_string(),
        "up" | "arrowup" => "ArrowUp".to_string(),
        "down" | "arrowdown" => "ArrowDown".to_string(),
        "left" | "arrowleft" => "ArrowLeft".to_string(),
        "right" | "arrowright" => "ArrowRight".to_string(),
        "-" | "minus" => "Minus".to_string(),
        "=" | "equal" => "Equal".to_string(),
        "," | "comma" => "Comma".to_string(),
        "." | "period" => "Period".to_string(),
        "/" | "slash" => "Slash".to_string(),
        ";" | "semicolon" => "Semicolon".to_string(),
        "'" | "quote" => "Quote".to_string(),
        "[" | "bracketleft" => "BracketLeft".to_string(),
        "]" | "bracketright" => "BracketRight".to_string(),
        "\\" | "backslash" => "Backslash".to_string(),
        lower
            if lower.len() >= 2
                && lower.starts_with('f')
                && lower[1..].bytes().all(|b| b.is_ascii_digit()) =>
        {
            if let Ok(n) = lower[1..].parse::<u8>()
                && (1..=24).contains(&n)
            {
                return format!("F{n}");
            }
            trimmed.to_string()
        }
        lower if lower.len() == 1 => lower.to_ascii_uppercase(),
        _ => trimmed.to_string(),
    }
}

/// Recovers the base canonical key name when a platform keyboard backend (notably Windows GPUI)
/// consumes `Shift` and emits the shifted symbol (e.g. `"!"` -> `("1", shift=true)`).
pub fn unshift_key_symbol(raw: &str) -> Option<&'static str> {
    match raw {
        "~" => Some("Backquote"),
        "!" => Some("1"),
        "@" => Some("2"),
        "#" => Some("3"),
        "$" => Some("4"),
        "%" => Some("5"),
        "^" => Some("6"),
        "&" => Some("7"),
        "*" => Some("8"),
        "(" => Some("9"),
        ")" => Some("0"),
        "_" => Some("Minus"),
        "+" => Some("Equal"),
        "{" => Some("BracketLeft"),
        "}" => Some("BracketRight"),
        "|" => Some("Backslash"),
        ":" => Some("Semicolon"),
        "\"" => Some("Quote"),
        "<" => Some("Comma"),
        ">" => Some("Period"),
        "?" => Some("Slash"),
        _ => None,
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

    pub fn matches(&self, mods: Modifiers, raw_key: &str) -> bool {
        self.modifiers == mods && normalize_key_name(&self.key) == normalize_key_name(raw_key)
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
        let canonical = normalize_key_name(&self.key);
        let key_disp = match canonical.as_str() {
            "Backquote" => "`".to_string(),
            "Enter" => "Enter".to_string(),
            "Space" => "Space".to_string(),
            "Tab" => "Tab".to_string(),
            "Escape" => "Esc".to_string(),
            "Backspace" => "Backspace".to_string(),
            "Delete" => "Del".to_string(),
            "Insert" => "Ins".to_string(),
            "Home" => "Home".to_string(),
            "End" => "End".to_string(),
            "PageUp" => "PgUp".to_string(),
            "PageDown" => "PgDn".to_string(),
            "ArrowUp" => "↑".to_string(),
            "ArrowDown" => "↓".to_string(),
            "ArrowLeft" => "←".to_string(),
            "ArrowRight" => "→".to_string(),
            "Minus" => "-".to_string(),
            "Equal" => "=".to_string(),
            "Comma" => ",".to_string(),
            "Period" => ".".to_string(),
            "Slash" => "/".to_string(),
            "Semicolon" => ";".to_string(),
            "Quote" => "'".to_string(),
            "BracketLeft" => "[".to_string(),
            "BracketRight" => "]".to_string(),
            "Backslash" => "\\".to_string(),
            other => other.to_string(),
        };
        parts.push(&key_disp);
        if is_macos {
            parts.join("")
        } else {
            parts.join("+")
        }
    }
}

/// Returns `true` when `canonical_key` is a function key (`F1`..=`F24`).
pub fn is_function_key(canonical_key: &str) -> bool {
    canonical_key
        .strip_prefix('F')
        .and_then(|rest| rest.parse::<u8>().ok())
        .is_some_and(|n| (1..=24).contains(&n))
}

/// Returns `true` for macOS system-reserved `Cmd+<key>` shortcuts that should never be bound as
/// global hotkeys (`Cmd+Space`, `Cmd+Tab`, `Cmd+Q`, `Cmd+H`, `Cmd+M`, `Cmd+W`).
pub fn is_macos_reserved_chord(chord: &KeyChord) -> bool {
    if !chord.modifiers.meta || chord.modifiers.ctrl || chord.modifiers.alt || chord.modifiers.shift
    {
        return false;
    }
    let norm = normalize_key_name(&chord.key);
    matches!(norm.as_str(), "Space" | "Tab" | "Q" | "H" | "M" | "W")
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
        let delete_key = if is_macos { "Backspace" } else { "Delete" };
        // On macOS, Ctrl+1/Ctrl+2 collide with Mission Control ("Switch to Desktop 1/2"),
        // so default M7 capture hotkeys use Ctrl+Shift+1/2 while Windows keeps Ctrl+1/2.
        let capture_mods = if is_macos {
            Modifiers {
                ctrl: true,
                alt: false,
                shift: true,
                meta: false,
            }
        } else {
            Modifiers::ctrl()
        };
        let mut bindings = vec![
            // D01: Control + Backquote on both Windows and macOS
            KeyBindingEntry {
                command: CommandId::TogglePanel,
                scope: BindingScope::Global,
                chords: vec![KeyChord::new(Modifiers::ctrl(), "Backquote")],
            },
            // M7: Ctrl+1 / Ctrl+2 / Ctrl+3 on Windows, Ctrl+Shift+1 / 2 / 3 on macOS
            KeyBindingEntry {
                command: CommandId::StartScreenshot,
                scope: BindingScope::Global,
                chords: vec![KeyChord::new(capture_mods, "1")],
            },
            KeyBindingEntry {
                command: CommandId::PinClipboard,
                scope: BindingScope::Global,
                chords: vec![KeyChord::new(capture_mods, "2")],
            },
            KeyBindingEntry {
                command: CommandId::StartRecording,
                scope: BindingScope::Global,
                chords: vec![KeyChord::new(capture_mods, "3")],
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
                chords: vec![KeyChord::new(Modifiers::none(), delete_key)],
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

        let is_macos = expected_platform == "macos";
        for (i, a) in self.bindings.iter().enumerate() {
            for chord in &a.chords {
                if chord.key.trim().is_empty() {
                    return Err(DomainError::InvalidKeyChord("empty key".into()));
                }
                if a.scope == BindingScope::Global {
                    let norm = normalize_key_name(&chord.key);
                    let has_non_shift_mod =
                        chord.modifiers.ctrl || chord.modifiers.alt || chord.modifiers.meta;
                    if !has_non_shift_mod && !is_function_key(&norm) {
                        return Err(DomainError::GlobalHotkeyRequiresModifier {
                            command: a.command.clone(),
                        });
                    }
                    if is_macos && is_macos_reserved_chord(chord) {
                        return Err(DomainError::ReservedSystemShortcut {
                            command: a.command.clone(),
                            shortcut: chord.display_label(true),
                        });
                    }
                }
            }
            for b in self.bindings.iter().skip(i + 1) {
                if a.scope != b.scope {
                    continue;
                }
                for chord in &a.chords {
                    let norm_a = normalize_key_name(&chord.key);
                    if b.chords.iter().any(|bc| {
                        bc.modifiers == chord.modifiers && normalize_key_name(&bc.key) == norm_a
                    }) {
                        return Err(DomainError::KeybindingConflict {
                            existing: a.command.clone(),
                            incoming: b.command.clone(),
                        });
                    }
                }
            }
        }
        Ok(())
    }

    pub fn match_command(
        &self,
        scope: BindingScope,
        mods: Modifiers,
        raw_key: &str,
    ) -> Option<CommandId> {
        self.bindings
            .iter()
            .find(|b| b.scope == scope && b.chords.iter().any(|c| c.matches(mods, raw_key)))
            .map(|b| b.command.clone())
    }

    pub fn replace_command_chord(&mut self, cmd: CommandId, scope: BindingScope, chord: KeyChord) {
        let normalized = KeyChord::new(chord.modifiers, normalize_key_name(&chord.key));
        if let Some(entry) = self.bindings.iter_mut().find(|b| b.command == cmd) {
            entry.scope = scope;
            entry.chords = vec![normalized];
        } else {
            self.bindings.push(KeyBindingEntry {
                command: cmd,
                scope,
                chords: vec![normalized],
            });
        }
    }

    pub fn clear_command_chords(&mut self, cmd: &CommandId) {
        self.bindings.retain(|b| &b.command != cmd);
    }

    pub fn reset_command_to_default(&mut self, cmd: &CommandId) {
        let defaults = Self::default_for_platform(&self.platform);
        if let Some(default_entry) = defaults.bindings.into_iter().find(|b| &b.command == cmd) {
            if let Some(existing) = self.bindings.iter_mut().find(|b| &b.command == cmd) {
                *existing = default_entry;
            } else {
                self.bindings.push(default_entry);
            }
        } else {
            self.clear_command_chords(cmd);
        }
    }

    pub fn global_bindings_equal(&self, other: &Self) -> bool {
        let mine: Vec<&KeyBindingEntry> = self
            .bindings
            .iter()
            .filter(|b| b.scope == BindingScope::Global)
            .collect();
        let theirs: Vec<&KeyBindingEntry> = other
            .bindings
            .iter()
            .filter(|b| b.scope == BindingScope::Global)
            .collect();
        mine == theirs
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
        assert_eq!(
            win.primary_label(&CommandId::StartScreenshot).as_deref(),
            Some("Ctrl+1")
        );
        assert_eq!(
            win.primary_label(&CommandId::PinClipboard).as_deref(),
            Some("Ctrl+2")
        );
        assert_eq!(
            win.primary_label(&CommandId::DeleteEntry).as_deref(),
            Some("Del")
        );

        let mac = KeybindingProfile::default_for_platform("macos");
        assert!(mac.validate("macos").is_ok());
        assert_eq!(
            mac.primary_label(&CommandId::TogglePanel).as_deref(),
            Some("⌃`")
        );
        assert_eq!(
            mac.primary_label(&CommandId::StartScreenshot).as_deref(),
            Some("⌃⇧1")
        );
        assert_eq!(
            mac.primary_label(&CommandId::PinClipboard).as_deref(),
            Some("⌃⇧2")
        );
        assert_eq!(
            mac.primary_label(&CommandId::DeleteEntry).as_deref(),
            Some("Backspace")
        );
    }

    #[test]
    fn detects_conflicts_and_platform_mismatch() {
        let mut win = KeybindingProfile::default_for_platform("windows");
        assert!(win.validate("macos").is_err());

        win.bindings.push(KeyBindingEntry {
            command: CommandId::ToggleLock,
            scope: BindingScope::Panel,
            chords: vec![KeyChord::new(Modifiers::ctrl(), "t")],
        });
        assert!(matches!(
            win.validate("windows"),
            Err(DomainError::KeybindingConflict {
                existing: CommandId::TranslateToggle,
                incoming: CommandId::ToggleLock,
            })
        ));
    }

    #[test]
    fn validates_global_modifier_and_macos_reserved_chords() {
        let mut mac = KeybindingProfile::default_for_platform("macos");
        let original = mac.clone();

        // Plain letter without Ctrl/Alt/Meta is rejected for Global scope
        mac.replace_command_chord(
            CommandId::TogglePanel,
            BindingScope::Global,
            KeyChord::new(Modifiers::shift(), "A"),
        );
        assert!(matches!(
            mac.validate("macos"),
            Err(DomainError::GlobalHotkeyRequiresModifier {
                command: CommandId::TogglePanel
            })
        ));

        // Standalone function key IS allowed for Global scope
        mac.replace_command_chord(
            CommandId::TogglePanel,
            BindingScope::Global,
            KeyChord::new(Modifiers::none(), "F9"),
        );
        assert!(mac.validate("macos").is_ok());
        assert!(!mac.global_bindings_equal(&original));

        // macOS reserved system chords are rejected for Global scope
        for key in ["Space", "Tab", "Q", "H", "M", "W"] {
            let reserved = KeyChord::new(Modifiers::primary(true), key);
            assert!(is_macos_reserved_chord(&reserved));
            mac.replace_command_chord(CommandId::TogglePanel, BindingScope::Global, reserved);
            assert!(matches!(
                mac.validate("macos"),
                Err(DomainError::ReservedSystemShortcut {
                    command: CommandId::TogglePanel,
                    ..
                })
            ));
        }

        // Reset restores default cleanly
        mac.reset_command_to_default(&CommandId::TogglePanel);
        assert!(mac.global_bindings_equal(&original));
        assert!(mac.validate("macos").is_ok());
    }

    #[test]
    fn normalizes_keys_recovers_shifted_symbols_and_matches_exact_modifiers() {
        assert_eq!(normalize_key_name("`"), "Backquote");
        assert_eq!(normalize_key_name("f12"), "F12");
        assert_eq!(normalize_key_name("up"), "ArrowUp");
        assert_eq!(normalize_key_name("-"), "Minus");
        assert_eq!(unshift_key_symbol("!"), Some("1"));
        assert_eq!(unshift_key_symbol("~"), Some("Backquote"));
        assert_eq!(unshift_key_symbol("a"), None);

        let mut win = KeybindingProfile::default_for_platform("windows");
        win.replace_command_chord(
            CommandId::TranslateToggle,
            BindingScope::Panel,
            KeyChord::new(
                Modifiers {
                    ctrl: true,
                    alt: true,
                    shift: false,
                    meta: false,
                },
                "f9",
            ),
        );
        assert_eq!(
            win.primary_label(&CommandId::TranslateToggle).as_deref(),
            Some("Ctrl+Alt+F9")
        );
        assert_eq!(
            win.match_command(
                BindingScope::Panel,
                Modifiers {
                    ctrl: true,
                    alt: true,
                    shift: false,
                    meta: false,
                },
                "f9",
            ),
            Some(CommandId::TranslateToggle)
        );
        // Extra shift must NOT match Ctrl+Alt+F9
        assert_eq!(
            win.match_command(
                BindingScope::Panel,
                Modifiers {
                    ctrl: true,
                    alt: true,
                    shift: true,
                    meta: false,
                },
                "f9",
            ),
            None
        );
        // Insert-if-missing for commands absent from defaults
        win.replace_command_chord(
            CommandId::ToggleLock,
            BindingScope::Panel,
            KeyChord::new(Modifiers::ctrl(), "l"),
        );
        assert_eq!(
            win.match_command(BindingScope::Panel, Modifiers::ctrl(), "l"),
            Some(CommandId::ToggleLock)
        );
        win.clear_command_chords(&CommandId::ToggleLock);
        assert_eq!(
            win.match_command(BindingScope::Panel, Modifiers::ctrl(), "l"),
            None
        );
    }
}
