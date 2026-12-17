use snipark_domain::KeybindingProfile;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use snipark_domain::{BindingScope, CommandId, KeyChord};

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
    OpenCategory(String),
}

pub struct NativeHotkeyController {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    manager: Option<GlobalHotKeyManager>,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    registered: HashMap<u32, (HotKey, GlobalHotkeyAction)>,
}

impl Default for NativeHotkeyController {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeHotkeyController {
    pub fn new() -> Self {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            let manager = GlobalHotKeyManager::new().ok();
            Self {
                manager,
                registered: HashMap::new(),
            }
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            Self {}
        }
    }

    /// Transactionally applies all global bindings from `profile`.
    /// On registration failure, rolls back to the previous set so the existing binding stays active!
    pub fn apply_profile(&mut self, profile: &KeybindingProfile) -> Result<(), String> {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            let Some(manager) = &self.manager else {
                return Err("global hotkey manager unavailable".into());
            };

            let mut next_entries: Vec<(HotKey, GlobalHotkeyAction)> = Vec::new();
            for binding in &profile.bindings {
                if binding.scope != BindingScope::Global {
                    continue;
                }
                let action = match &binding.command {
                    CommandId::TogglePanel => GlobalHotkeyAction::TogglePanel,
                    CommandId::OpenCategory { category_id } => {
                        GlobalHotkeyAction::OpenCategory(category_id.clone())
                    }
                    _ => continue,
                };
                for chord in &binding.chords {
                    let hk = chord_to_hotkey(chord)
                        .ok_or_else(|| format!("unsupported key chord: {}", chord.key))?;
                    next_entries.push((hk, action.clone()));
                }
            }

            let previous: Vec<(HotKey, GlobalHotkeyAction)> =
                self.registered.values().cloned().collect();
            for (hk, _) in &previous {
                let _ = manager.unregister(*hk);
            }
            self.registered.clear();

            let mut applied = Vec::new();
            for (hk, action) in next_entries {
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
                    return Err(err.to_string());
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
            let _ = profile;
            Ok(())
        }
    }

    pub fn poll_pressed(&self) -> Vec<GlobalHotkeyAction> {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            let mut actions = Vec::new();
            while let Ok(evt) = GlobalHotKeyEvent::receiver().try_recv() {
                if evt.state == HotKeyState::Pressed
                    && let Some((_, action)) = self.registered.get(&evt.id)
                {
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

    let code = match chord.key.as_str() {
        "Backquote" | "`" => Code::Backquote,
        "Space" => Code::Space,
        "Enter" => Code::Enter,
        "A" | "a" => Code::KeyA,
        "B" | "b" => Code::KeyB,
        "C" | "c" => Code::KeyC,
        "D" | "d" => Code::KeyD,
        "E" | "e" => Code::KeyE,
        "F" | "f" => Code::KeyF,
        "G" | "g" => Code::KeyG,
        "H" | "h" => Code::KeyH,
        "I" | "i" => Code::KeyI,
        "J" | "j" => Code::KeyJ,
        "K" | "k" => Code::KeyK,
        "L" | "l" => Code::KeyL,
        "M" | "m" => Code::KeyM,
        "N" | "n" => Code::KeyN,
        "O" | "o" => Code::KeyO,
        "P" | "p" => Code::KeyP,
        "Q" | "q" => Code::KeyQ,
        "R" | "r" => Code::KeyR,
        "S" | "s" => Code::KeyS,
        "T" | "t" => Code::KeyT,
        "U" | "u" => Code::KeyU,
        "V" | "v" => Code::KeyV,
        "W" | "w" => Code::KeyW,
        "X" | "x" => Code::KeyX,
        "Y" | "y" => Code::KeyY,
        "Z" | "z" => Code::KeyZ,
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
        _ => return None,
    };

    let opt_mods = if mods.is_empty() { None } else { Some(mods) };
    Some(HotKey::new(opt_mods, code))
}
