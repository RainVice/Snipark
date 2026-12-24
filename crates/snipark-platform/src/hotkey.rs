use std::sync::Arc;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::sync::mpsc::{Receiver, sync_channel};

#[cfg(any(target_os = "windows", target_os = "macos"))]
use snipark_domain::BindingScope;
use snipark_domain::{CommandId, KeyChord, KeybindingProfile, normalize_key_name};

#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::collections::HashMap;

#[cfg(any(target_os = "windows", target_os = "macos"))]
use global_hotkey::{
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
    hotkey::{Code, HotKey, Modifiers},
};

#[derive(Debug, Clone)]
pub enum GlobalHotkeyAction {
    TogglePanel,
    StartScreenshot,
    PinClipboard,
    OpenCategory(String),
}

#[derive(Debug, Clone)]
pub struct HotkeyApplyError {
    pub command: CommandId,
    pub unsupported: bool,
    pub detail: String,
}

pub struct NativeHotkeyController {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    manager: Option<GlobalHotKeyManager>,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    registered: HashMap<u32, (HotKey, GlobalHotkeyAction)>,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    event_rx: Receiver<u32>,
}

impl Default for NativeHotkeyController {
    fn default() -> Self {
        Self::new_with_wake(Arc::new(|| {}))
    }
}

impl NativeHotkeyController {
    pub fn new_with_wake(wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            let (tx, rx) = sync_channel::<u32>(64);
            GlobalHotKeyEvent::set_event_handler(Some(move |evt: GlobalHotKeyEvent| {
                if evt.state == HotKeyState::Pressed && tx.try_send(evt.id).is_ok() {
                    wake();
                }
            }));
            let manager = GlobalHotKeyManager::new().ok();
            Self {
                manager,
                registered: HashMap::new(),
                event_rx: rx,
            }
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            let _ = wake;
            Self {}
        }
    }

    /// Checks whether a global chord uses a key supported on both Windows and macOS backends.
    pub fn is_supported_chord(chord: &KeyChord) -> bool {
        is_supported_global_key_name(&chord.key)
    }

    /// Unregisters all currently active OS global hotkeys (e.g. while recording a new binding
    /// so pressing the current global hotkey delivers to Settings instead of opening the panel).
    pub fn unregister_all(&mut self) {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(manager) = &self.manager {
            let previous: Vec<HotKey> = self.registered.values().map(|(hk, _)| *hk).collect();
            for hk in previous {
                let _ = manager.unregister(hk);
            }
            self.registered.clear();
        }
    }

    /// Transactionally applies all global bindings from `profile`.
    /// On registration failure, rolls back to the previous set so the existing binding stays active.
    pub fn apply_profile(&mut self, profile: &KeybindingProfile) -> Result<(), HotkeyApplyError> {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            let Some(manager) = &self.manager else {
                return Err(HotkeyApplyError {
                    command: CommandId::TogglePanel,
                    unsupported: false,
                    detail: "global hotkey manager unavailable".into(),
                });
            };

            let mut next_entries: Vec<(CommandId, HotKey, GlobalHotkeyAction)> = Vec::new();
            for binding in &profile.bindings {
                if binding.scope != BindingScope::Global {
                    continue;
                }
                let action = match &binding.command {
                    CommandId::TogglePanel => GlobalHotkeyAction::TogglePanel,
                    CommandId::StartScreenshot => GlobalHotkeyAction::StartScreenshot,
                    CommandId::PinClipboard => GlobalHotkeyAction::PinClipboard,
                    CommandId::OpenCategory { category_id } => {
                        GlobalHotkeyAction::OpenCategory(category_id.clone())
                    }
                    _ => continue,
                };
                for chord in &binding.chords {
                    let hk = chord_to_hotkey(chord).ok_or_else(|| HotkeyApplyError {
                        command: binding.command.clone(),
                        unsupported: true,
                        detail: format!("unsupported key chord: {}", chord.key),
                    })?;
                    next_entries.push((binding.command.clone(), hk, action.clone()));
                }
            }

            let previous: Vec<(HotKey, GlobalHotkeyAction)> =
                self.registered.values().cloned().collect();
            for (hk, _) in &previous {
                let _ = manager.unregister(*hk);
            }
            self.registered.clear();

            let mut applied = Vec::new();
            for (cmd, hk, action) in next_entries {
                if let Err(err) = manager.register(hk) {
                    // Rollback newly registered and restore previous bindings (02-interaction.md)
                    for (done_hk, _) in applied {
                        let _ = manager.unregister(done_hk);
                    }
                    for (old_hk, old_action) in previous {
                        if manager.register(old_hk).is_ok() {
                            self.registered.insert(old_hk.id(), (old_hk, old_action));
                        }
                    }
                    return Err(HotkeyApplyError {
                        command: cmd,
                        unsupported: false,
                        detail: err.to_string(),
                    });
                }
                applied.push((hk, action));
            }

            for (hk, action) in applied {
                self.registered.insert(hk.id(), (hk, action));
            }
            Ok(())
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            for binding in &profile.bindings {
                if binding.scope != snipark_domain::BindingScope::Global {
                    continue;
                }
                for chord in &binding.chords {
                    if !Self::is_supported_chord(chord) {
                        return Err(HotkeyApplyError {
                            command: binding.command.clone(),
                            unsupported: true,
                            detail: format!("unsupported key chord: {}", chord.key),
                        });
                    }
                }
            }
            Ok(())
        }
    }

    pub fn poll_pressed(&self) -> Vec<GlobalHotkeyAction> {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            let mut actions = Vec::new();
            while let Ok(id) = self.event_rx.try_recv() {
                if let Some((_, action)) = self.registered.get(&id) {
                    actions.push(action.clone());
                }
            }
            actions
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            Vec::new()
        }
    }
}

/// Shared key whitelist supported cleanly on both Windows (`VK_*`) and macOS (`HIToolbox`).
pub fn is_supported_global_key_name(raw: &str) -> bool {
    let canonical = normalize_key_name(raw);
    matches!(
        canonical.as_str(),
        "Backquote"
            | "Space"
            | "Enter"
            | "Tab"
            | "Escape"
            | "Backspace"
            | "Delete"
            | "Insert"
            | "Home"
            | "End"
            | "PageUp"
            | "PageDown"
            | "ArrowUp"
            | "ArrowDown"
            | "ArrowLeft"
            | "ArrowRight"
            | "Minus"
            | "Equal"
            | "Comma"
            | "Period"
            | "Slash"
            | "Semicolon"
            | "Quote"
            | "BracketLeft"
            | "BracketRight"
            | "Backslash"
            | "A"
            | "B"
            | "C"
            | "D"
            | "E"
            | "F"
            | "G"
            | "H"
            | "I"
            | "J"
            | "K"
            | "L"
            | "M"
            | "N"
            | "O"
            | "P"
            | "Q"
            | "R"
            | "S"
            | "T"
            | "U"
            | "V"
            | "W"
            | "X"
            | "Y"
            | "Z"
            | "0"
            | "1"
            | "2"
            | "3"
            | "4"
            | "5"
            | "6"
            | "7"
            | "8"
            | "9"
            | "F1"
            | "F2"
            | "F3"
            | "F4"
            | "F5"
            | "F6"
            | "F7"
            | "F8"
            | "F9"
            | "F10"
            | "F11"
            | "F12"
            | "F13"
            | "F14"
            | "F15"
            | "F16"
            | "F17"
            | "F18"
            | "F19"
            | "F20"
            | "F21"
            | "F22"
            | "F23"
            | "F24"
    )
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn chord_to_hotkey(chord: &KeyChord) -> Option<HotKey> {
    let mut mods = Modifiers::empty();
    if chord.modifiers.ctrl {
        mods |= Modifiers::CONTROL;
    }
    if chord.modifiers.alt {
        mods |= Modifiers::ALT;
    }
    if chord.modifiers.shift {
        mods |= Modifiers::SHIFT;
    }
    if chord.modifiers.meta {
        mods |= Modifiers::META;
    }

    let canonical = normalize_key_name(&chord.key);
    let code = match canonical.as_str() {
        "Backquote" => Code::Backquote,
        "Space" => Code::Space,
        "Enter" => Code::Enter,
        "Tab" => Code::Tab,
        "Escape" => Code::Escape,
        "Backspace" => Code::Backspace,
        "Delete" => Code::Delete,
        "Insert" => Code::Insert,
        "Home" => Code::Home,
        "End" => Code::End,
        "PageUp" => Code::PageUp,
        "PageDown" => Code::PageDown,
        "ArrowUp" => Code::ArrowUp,
        "ArrowDown" => Code::ArrowDown,
        "ArrowLeft" => Code::ArrowLeft,
        "ArrowRight" => Code::ArrowRight,
        "Minus" => Code::Minus,
        "Equal" => Code::Equal,
        "Comma" => Code::Comma,
        "Period" => Code::Period,
        "Slash" => Code::Slash,
        "Semicolon" => Code::Semicolon,
        "Quote" => Code::Quote,
        "BracketLeft" => Code::BracketLeft,
        "BracketRight" => Code::BracketRight,
        "Backslash" => Code::Backslash,
        "A" => Code::KeyA,
        "B" => Code::KeyB,
        "C" => Code::KeyC,
        "D" => Code::KeyD,
        "E" => Code::KeyE,
        "F" => Code::KeyF,
        "G" => Code::KeyG,
        "H" => Code::KeyH,
        "I" => Code::KeyI,
        "J" => Code::KeyJ,
        "K" => Code::KeyK,
        "L" => Code::KeyL,
        "M" => Code::KeyM,
        "N" => Code::KeyN,
        "O" => Code::KeyO,
        "P" => Code::KeyP,
        "Q" => Code::KeyQ,
        "R" => Code::KeyR,
        "S" => Code::KeyS,
        "T" => Code::KeyT,
        "U" => Code::KeyU,
        "V" => Code::KeyV,
        "W" => Code::KeyW,
        "X" => Code::KeyX,
        "Y" => Code::KeyY,
        "Z" => Code::KeyZ,
        "0" => Code::Digit0,
        "1" => Code::Digit1,
        "2" => Code::Digit2,
        "3" => Code::Digit3,
        "4" => Code::Digit4,
        "5" => Code::Digit5,
        "6" => Code::Digit6,
        "7" => Code::Digit7,
        "8" => Code::Digit8,
        "9" => Code::Digit9,
        "F1" => Code::F1,
        "F2" => Code::F2,
        "F3" => Code::F3,
        "F4" => Code::F4,
        "F5" => Code::F5,
        "F6" => Code::F6,
        "F7" => Code::F7,
        "F8" => Code::F8,
        "F9" => Code::F9,
        "F10" => Code::F10,
        "F11" => Code::F11,
        "F12" => Code::F12,
        "F13" => Code::F13,
        "F14" => Code::F14,
        "F15" => Code::F15,
        "F16" => Code::F16,
        "F17" => Code::F17,
        "F18" => Code::F18,
        "F19" => Code::F19,
        "F20" => Code::F20,
        "F21" => Code::F21,
        "F22" => Code::F22,
        "F23" => Code::F23,
        "F24" => Code::F24,
        _ => return None,
    };

    let opt_mods = if mods.is_empty() { None } else { Some(mods) };
    Some(HotKey::new(opt_mods, code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supports_function_navigation_and_punctuation_keys() {
        for key in [
            "Backquote",
            "`",
            "F1",
            "f12",
            "F24",
            "Delete",
            "Backspace",
            "Tab",
            "Home",
            "End",
            "PageUp",
            "PageDown",
            "Insert",
            "up",
            "ArrowDown",
            "ArrowLeft",
            "ArrowRight",
            "-",
            "=",
            ",",
            ".",
            "/",
            ";",
            "'",
            "[",
            "]",
            "\\",
            "Space",
            "Enter",
            "a",
            "9",
        ] {
            assert!(
                is_supported_global_key_name(key),
                "expected {key} to be supported"
            );
        }
        assert!(!is_supported_global_key_name("F25"));
        assert!(!is_supported_global_key_name("PrintScreenUnsupported"));
    }

    #[test]
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    fn rejects_unsupported_global_chord_with_command_context() {
        use snipark_domain::{BindingScope, KeyBindingEntry, Modifiers};

        let mut ctrl = NativeHotkeyController::default();
        let profile = KeybindingProfile {
            platform: "linux".into(),
            format_version: snipark_domain::KEYBINDING_FORMAT_VERSION,
            bindings: vec![KeyBindingEntry {
                command: CommandId::TogglePanel,
                scope: BindingScope::Global,
                chords: vec![KeyChord::new(Modifiers::ctrl(), "F25")],
            }],
        };
        let err = ctrl.apply_profile(&profile).unwrap_err();
        assert_eq!(err.command, CommandId::TogglePanel);
        assert!(err.unsupported);
    }
}
