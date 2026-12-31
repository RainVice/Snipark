use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{AnyWindowHandle, App, Context, Entity, Hsla, WindowBackgroundAppearance, actions, rgb};
use snipark_application::{AppError, ClipboardService};
use snipark_domain::{
    AppSettings, Category, CommandId, DomainError, GlassEngine, KeybindingProfile, ResolvedLocale,
    current_platform_tag,
};
use snipark_i18n::{TextKey, resolve_locale, t, t_args};
use snipark_platform::{
    HotkeyApplyError, NativeHotkeyController, configure_settings_window, is_macos,
    uses_custom_glass_backdrop,
};
use snipark_storage::StorageError;

use crate::shared::event_wake::EventWake;
use crate::shared::icons::Icon;
use crate::shared::liquid_glass::{MonitorGlassBackdrop, build_monitor_glass_backdrop};
use crate::shared::theme::ThemeTokens;
use crate::shared::ui_kit::{raw_window_handle_of, resolve_adaptive_dark};

actions!(snipark, [DismissPanel]);

/// Top-level Preferences sidebar tab shared across `settings/`, `clipboard/`, `capture/`, and
/// `app_controller.rs` so any surface can deep-link into a specific Settings tab without
/// circular module imports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Window,
    Preview,
    Capture,
    Categories,
    History,
    Privacy,
    Hotkeys,
    Translation,
    Sync,
    Storage,
}

impl SettingsTab {
    pub const ALL: [Self; 11] = [
        Self::General,
        Self::Window,
        Self::Preview,
        Self::Capture,
        Self::Categories,
        Self::History,
        Self::Privacy,
        Self::Hotkeys,
        Self::Translation,
        Self::Sync,
        Self::Storage,
    ];

    pub fn title_key(self) -> TextKey {
        match self {
            Self::General => TextKey::SettingsTabGeneral,
            Self::Window => TextKey::SettingsTabWindow,
            Self::Preview => TextKey::SettingsTabPreview,
            Self::Capture => TextKey::SettingsTabCapture,
            Self::Categories => TextKey::SettingsTabCategories,
            Self::History => TextKey::SettingsTabHistory,
            Self::Privacy => TextKey::SettingsTabPrivacy,
            Self::Hotkeys => TextKey::SettingsTabHotkeys,
            Self::Translation => TextKey::SettingsTabTranslation,
            Self::Sync => TextKey::SettingsTabSync,
            Self::Storage => TextKey::SettingsTabStorage,
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::General => Icon::Sliders,
            Self::Window => Icon::AppWindow,
            Self::Preview => Icon::Eye,
            Self::Capture => Icon::Crop,
            Self::Categories => Icon::Tag,
            Self::History => Icon::Clock,
            Self::Privacy => Icon::Shield,
            Self::Hotkeys => Icon::Keyboard,
            Self::Translation => Icon::Languages,
            Self::Sync => Icon::Refresh,
            Self::Storage => Icon::HardDrive,
        }
    }

    pub fn badge_color(self) -> Hsla {
        let hex = match self {
            Self::General => 0x2563EB,
            Self::Window => 0x4F46E5,
            Self::Preview => 0x0891B2,
            Self::Capture => 0x0284C7,
            Self::Categories => 0xEA580C,
            Self::History => 0x9333EA,
            Self::Privacy => 0x16A34A,
            Self::Hotkeys => 0xE11D48,
            Self::Translation => 0x0D9488,
            Self::Sync => 0x2563EB,
            Self::Storage => 0x475569,
        };
        rgb(hex).into()
    }
}

pub type SettingsAppliedCallback = Rc<dyn Fn(AppSettings, bool, &mut App)>;
pub type KeybindingsChangedCallback = Rc<dyn Fn(KeybindingProfile, &mut App)>;
pub type DataMutatedCallback = Rc<dyn Fn(bool, &mut App)>;
pub type UnitConfigCallback = Rc<dyn Fn(&mut App)>;
pub type BoolProviderCallback = Rc<dyn Fn(&App) -> bool>;

/// Narrow upward host callbacks wired exclusively by `app_controller.rs`.
/// Allows `AppConfigStore` & `settings/` to remain 100% decoupled from `clipboard/` and `capture/`.
#[derive(Clone, Default)]
pub struct ConfigHostCallbacks {
    pub on_settings_applied: Option<SettingsAppliedCallback>,
    pub on_keybindings_changed: Option<KeybindingsChangedCallback>,
    pub on_data_mutated: Option<DataMutatedCallback>,
    pub on_settings_window_closed: Option<UnitConfigCallback>,
    pub is_other_window_open: Option<BoolProviderCallback>,
}

/// Neutral global configuration, hotkey, and Settings-window store shared across
/// `settings/`, `clipboard/`, and `capture/` via `app_controller.rs`.
pub struct AppConfigStore {
    pub service: Arc<ClipboardService>,
    pub data_dir: PathBuf,
    pub settings: AppSettings,
    pub locale: ResolvedLocale,
    pub keybindings: KeybindingProfile,
    pub custom_categories: Vec<Category>,

    // Settings window native handle, deep-link tab request & Liquid Glass snapshot state
    pub settings_window: Option<AnyWindowHandle>,
    pub settings_native_token: Option<usize>,
    pub settings_capture_excluded: bool,
    pub settings_monitor_backdrop: Option<MonitorGlassBackdrop>,
    pub requested_settings_tab: Option<SettingsTab>,

    // Shared main-thread OS hotkey controller, startup error banner & zero-polling wake flags
    pub hotkeys: Option<Rc<RefCell<NativeHotkeyController>>>,
    pub hotkeys_suspended: Arc<AtomicBool>,
    pub last_hotkey_error: Option<String>,
    pub event_wake: Option<EventWake>,
    pub any_window_open: Arc<AtomicBool>,
    pub settings_window_open: Arc<AtomicBool>,
    pub tray_dirty: Arc<AtomicBool>,
    pub ocr_model_manager: Option<Arc<dyn snipark_capture::OcrModelManagerPort>>,
    pub sync_store: Option<Arc<crate::shared::sync_store::SharedSyncStore>>,

    pub callbacks: ConfigHostCallbacks,
}

impl AppConfigStore {
    pub fn new(
        service: Arc<ClipboardService>,
        data_dir: PathBuf,
        any_window_open: Arc<AtomicBool>,
        settings_window_open: Arc<AtomicBool>,
        tray_dirty: Arc<AtomicBool>,
        event_wake: Option<EventWake>,
    ) -> Self {
        let settings = service.settings();
        let locale = resolve_locale(settings.language);
        let keybindings = service
            .load_keybindings()
            .unwrap_or_else(|_| KeybindingProfile::default_for_platform(current_platform_tag()));

        Self {
            service,
            data_dir,
            settings,
            locale,
            keybindings,
            custom_categories: Vec::new(),
            settings_window: None,
            settings_native_token: None,
            settings_capture_excluded: false,
            settings_monitor_backdrop: None,
            requested_settings_tab: None,
            hotkeys: None,
            hotkeys_suspended: Arc::new(AtomicBool::new(false)),
            last_hotkey_error: None,
            event_wake,
            any_window_open,
            settings_window_open,
            tray_dirty,
            ocr_model_manager: None,
            sync_store: None,
            callbacks: ConfigHostCallbacks::default(),
        }
    }

    pub fn is_paused(&self) -> bool {
        self.settings.privacy.is_paused_at(chrono::Utc::now())
    }

    pub fn has_settings_window_open(&self) -> bool {
        self.settings_window.is_some()
    }

    /// Queues a deep-link tab selection that `SettingsWindowView` consumes on open or observation.
    pub fn request_settings_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.requested_settings_tab = Some(tab);
        cx.notify();
    }

    pub fn sync_window_open_flag(&self, cx: &App) {
        let settings_open = self.has_settings_window_open();
        self.settings_window_open
            .store(settings_open, Ordering::Release);
        let other_open = self
            .callbacks
            .is_other_window_open
            .as_ref()
            .is_some_and(|f| f(cx));
        let open = settings_open || other_open;
        let was_open = self.any_window_open.swap(open, Ordering::AcqRel);
        if open
            && !was_open
            && let Some(wake) = &self.event_wake
        {
            wake.notify();
        }
    }

    pub fn request_tray_refresh(&self) {
        self.tray_dirty.store(true, Ordering::Release);
        if let Some(wake) = &self.event_wake {
            wake.notify();
        }
    }

    /// Updates a single setting mutation cleanly without repeating clone-mutate-apply boilerplate.
    pub fn update_setting(
        &mut self,
        apply: impl FnOnce(&mut AppSettings),
        apply_prune: bool,
        cx: &mut Context<Self>,
    ) {
        let mut next = self.settings.clone();
        apply(&mut next);
        self.apply_settings(next, apply_prune, cx);
    }

    /// Persists updated `AppSettings`, updates Settings window optics if open, and fans out
    /// the committed configuration to all subscribers (`clipboard/`, `capture/`, `SharedTranslator`).
    pub fn apply_settings(
        &mut self,
        mut new_settings: AppSettings,
        apply_prune: bool,
        cx: &mut Context<Self>,
    ) {
        new_settings.glass = new_settings.glass.clamped();
        new_settings.capture.record = new_settings.capture.record.clamped();
        let old_locale = self.locale;
        let old_paused = self.is_paused();
        let prev_allow_capture = self.settings.glass.allow_screen_capture;
        let visual_changed =
            self.settings.theme != new_settings.theme || self.settings.glass != new_settings.glass;

        if let Err(err) = self
            .service
            .update_settings(new_settings.clone(), apply_prune)
        {
            tracing::warn!("failed to persist updated settings: {err}");
            return;
        }

        self.settings = new_settings.clone();
        self.locale = resolve_locale(self.settings.language);
        if self.locale != old_locale || self.is_paused() != old_paused {
            self.request_tray_refresh();
        }

        if visual_changed && self.settings_window.is_some() {
            let entering_snapshot_compat = !prev_allow_capture
                && self.settings.glass.allow_screen_capture
                && self.settings.glass.engine != GlassEngine::Solid;
            if entering_snapshot_compat && uses_custom_glass_backdrop() {
                let displays = self.service.platform().current_displays();
                let disp = displays
                    .iter()
                    .find(|d| d.is_primary)
                    .or_else(|| displays.first());
                if let Some(d) = disp {
                    self.settings_monitor_backdrop =
                        build_monitor_glass_backdrop(d.work_area, d.scale_factor);
                }
            }

            if let Some(settings_h) = self.settings_window {
                let glass_cfg = self.settings.glass;
                let theme_mode = self.settings.theme;
                let cfg_ent = cx.entity();
                cx.defer(move |cx| {
                    let settings_ex = settings_h
                        .update(cx, |_, window, _| {
                            let is_glass = glass_cfg.engine != GlassEngine::Solid;
                            let is_dark =
                                ThemeTokens::is_dark_mode(theme_mode, window.appearance());
                            window.set_background_appearance(settings_window_background(is_glass));
                            if let Some(raw) = raw_window_handle_of(window) {
                                configure_settings_window(
                                    raw,
                                    is_glass,
                                    is_dark,
                                    glass_cfg.allow_screen_capture,
                                )
                            } else {
                                false
                            }
                        })
                        .ok();
                    if let Some(excluded) = settings_ex {
                        cfg_ent.update(cx, |cfg, cx| {
                            cfg.settings_capture_excluded = excluded;
                            cx.notify();
                        });
                    }
                });
            }
        }

        if let Some(cb) = self.callbacks.on_settings_applied.clone() {
            cx.defer(move |cx| cb(new_settings, visual_changed, cx));
        }
        if apply_prune && let Some(cb) = self.callbacks.on_data_mutated.clone() {
            cx.defer(move |cx| cb(true, cx));
        }
        cx.notify();
    }

    /// Re-reads `AppSettings` directly from `service` (e.g. after blacklist or pause mutation)
    /// and notifies subscribers.
    pub fn refresh_settings_from_service(&mut self, cx: &mut Context<Self>) {
        let old_locale = self.locale;
        let old_paused = self.is_paused();
        self.settings = self.service.settings();
        self.locale = resolve_locale(self.settings.language);
        if self.locale != old_locale || self.is_paused() != old_paused {
            self.request_tray_refresh();
        }
        let latest = self.settings.clone();
        if let Some(cb) = self.callbacks.on_settings_applied.clone() {
            cx.defer(move |cx| cb(latest, false, cx));
        }
        cx.notify();
    }

    /// Maps any [`CommandId`] into a localized user-facing label (never raw `Debug` names).
    pub fn localize_command_name(&self, cmd: &CommandId) -> String {
        let locale = self.locale;
        match cmd {
            CommandId::TogglePanel => t(locale, TextKey::TrayOpenPanel).to_string(),
            CommandId::StartScreenshot => t(locale, TextKey::CmdStartScreenshot).to_string(),
            CommandId::StartRecording => t(locale, TextKey::CmdStartRecording).to_string(),
            CommandId::PinClipboard => t(locale, TextKey::CmdPinClipboard).to_string(),
            CommandId::PasteSelected => t(locale, TextKey::CmdPaste).to_string(),
            CommandId::PastePlainText => t(locale, TextKey::CmdPastePlain).to_string(),
            CommandId::PasteKeepOpen => t(locale, TextKey::CmdPasteKeepOpen).to_string(),
            CommandId::CopySelected => t(locale, TextKey::CmdCopy).to_string(),
            CommandId::TranslateToggle => t(locale, TextKey::CmdTranslate).to_string(),
            CommandId::AssignCategory => t(locale, TextKey::CmdAssignCategory).to_string(),
            CommandId::FocusSearch => t(locale, TextKey::SearchPlaceholder).to_string(),
            CommandId::TogglePin => t(locale, TextKey::CmdPin).to_string(),
            CommandId::ToggleFavorite => t(locale, TextKey::CmdFavorite).to_string(),
            CommandId::ToggleLock => t(locale, TextKey::CmdLock).to_string(),
            CommandId::EditEntry => t(locale, TextKey::CmdEditAsNew).to_string(),
            CommandId::DeleteEntry => t(locale, TextKey::CmdDelete).to_string(),
            CommandId::UndoDelete => t(locale, TextKey::CmdUndo).to_string(),
            CommandId::ToggleLargePreview => t(locale, TextKey::PreviewLargeToggle).to_string(),
            CommandId::QuickPaste { index } => format!("{} #{index}", t(locale, TextKey::CmdPaste)),
            CommandId::OpenCategory { category_id } => self
                .custom_categories
                .iter()
                .find(|c| &c.id == category_id)
                .map(|c| c.name.clone())
                .unwrap_or_else(|| category_id.clone()),
        }
    }

    /// Maps structured [`DomainError`] variants into localized UI strings.
    pub fn localize_domain_error(&self, err: &DomainError) -> String {
        let locale = self.locale;
        match err {
            DomainError::EmptyCategoryName => t(locale, TextKey::ErrCategoryEmpty).to_string(),
            DomainError::DuplicateCategoryName(name) => {
                t_args(locale, TextKey::ErrCategoryDuplicate, &[("name", name)])
            }
            DomainError::KeybindingConflict { existing, incoming } => {
                let existing_name = self.localize_command_name(existing);
                let incoming_name = self.localize_command_name(incoming);
                t_args(
                    locale,
                    TextKey::ErrHotkeyConflict,
                    &[("existing", &existing_name), ("incoming", &incoming_name)],
                )
            }
            DomainError::GlobalHotkeyRequiresModifier { .. } => {
                t(locale, TextKey::ErrHotkeyNeedsModifier).to_string()
            }
            DomainError::ReservedSystemShortcut { shortcut, .. } => t_args(
                locale,
                TextKey::ErrHotkeySystemReserved,
                &[("shortcut", shortcut)],
            ),
            other => t_args(
                locale,
                TextKey::ErrActionFailed,
                &[("error", &other.to_string())],
            ),
        }
    }

    /// Maps [`AppError`] into a localized user-facing string.
    pub fn localize_app_error(&self, err: &AppError) -> String {
        match err {
            AppError::Domain(de) => self.localize_domain_error(de),
            AppError::Storage(StorageError::Domain(de)) => self.localize_domain_error(de),
            AppError::Storage(StorageError::EntryLocked(_)) => {
                t(self.locale, TextKey::ErrEntryLockedDelete).to_string()
            }
            AppError::Translation(te) => {
                crate::shared::translation::format_translation_error(te, self.locale).0
            }
            other => t_args(
                self.locale,
                TextKey::ErrActionFailed,
                &[("error", &other.to_string())],
            ),
        }
    }

    /// Atomically validates, registers with the OS (ONLY when global bindings changed or are
    /// suspended, keeping panel-only edits decoupled from OS global hotkey slots), persists to
    /// SQLite, and commits `next`.
    /// On any failure, OS bindings and `self.keybindings` remain at their previous valid state.
    pub fn apply_keybindings_atomic(
        &mut self,
        next: KeybindingProfile,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        next.validate(current_platform_tag())
            .map_err(|e| self.localize_domain_error(&e))?;

        let globals_changed = !self.keybindings.global_bindings_equal(&next)
            || self.hotkeys_suspended.load(Ordering::Acquire);

        if globals_changed && let Some(hotkeys) = &self.hotkeys {
            if let Err(err) = hotkeys.borrow_mut().apply_profile(&next) {
                let msg = format_hotkey_apply_error(self.locale, &next, &err);
                self.last_hotkey_error = Some(msg.clone());
                cx.notify();
                return Err(msg);
            }
            self.hotkeys_suspended.store(false, Ordering::Release);
            self.last_hotkey_error = None;
        }

        if let Err(err) = self.service.save_keybindings(&next) {
            if globals_changed && let Some(hotkeys) = &self.hotkeys {
                let _ = hotkeys.borrow_mut().apply_profile(&self.keybindings);
            }
            return Err(self.localize_app_error(&err));
        }

        self.keybindings = next.clone();
        if let Some(cb) = self.callbacks.on_keybindings_changed.clone() {
            cx.defer(move |cx| cb(next, cx));
        }
        cx.notify();
        Ok(())
    }

    /// Clears all chords bound to `cmd` and atomically persists/applies the updated profile.
    pub fn clear_hotkey_command(
        &mut self,
        cmd: CommandId,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let mut next = self.keybindings.clone();
        next.clear_command_chords(&cmd);
        self.apply_keybindings_atomic(next, cx)
    }

    /// Resets `cmd` back to its platform default binding and atomically applies/persists it.
    pub fn reset_hotkey_command(
        &mut self,
        cmd: CommandId,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let mut next = self.keybindings.clone();
        next.reset_command_to_default(&cmd);
        self.apply_keybindings_atomic(next, cx)
    }

    /// Temporarily unregisters active OS global hotkeys while recording a new binding in Settings.
    pub fn suspend_global_hotkeys(&self) {
        if let Some(hotkeys) = &self.hotkeys {
            hotkeys.borrow_mut().unregister_all();
            self.hotkeys_suspended.store(true, Ordering::Release);
        }
    }

    /// Re-registers the committed global hotkey profile after recording ends or cancels.
    pub fn resume_global_hotkeys(&self) {
        if let Some(hotkeys) = &self.hotkeys {
            if let Err(err) = hotkeys.borrow_mut().apply_profile(&self.keybindings) {
                tracing::warn!(
                    "failed to resume global hotkeys for {:?}: {}",
                    err.command,
                    err.detail
                );
            } else {
                self.hotkeys_suspended.store(false, Ordering::Release);
            }
        }
    }

    /// Refreshes custom categories cached for Settings and notifies clipboard workspace to reload.
    pub fn reload_data(&mut self, refresh_facets: bool, cx: &mut Context<Self>) {
        self.custom_categories = self.service.list_custom_categories().unwrap_or_default();
        if let Some(cb) = self.callbacks.on_data_mutated.clone() {
            cx.defer(move |cx| cb(refresh_facets, cx));
        }
        cx.notify();
    }
}

/// Formats a [`HotkeyApplyError`] using platform-native shortcut fallback symbols.
pub fn format_hotkey_apply_error(
    locale: ResolvedLocale,
    profile: &KeybindingProfile,
    err: &HotkeyApplyError,
) -> String {
    let fallback = if is_macos() { "⌃`" } else { "Ctrl+`" };
    let label = profile
        .primary_label(&err.command)
        .unwrap_or_else(|| fallback.into());
    let key = if err.unsupported {
        TextKey::ToastHotkeyUnsupported
    } else {
        TextKey::ToastHotkeyRegFailed
    };
    tracing::warn!(
        "global hotkey apply failed for {:?} ({label}): {}",
        err.command,
        err.detail
    );
    t_args(locale, key, &[("hotkey", &label)])
}

/// Unified cleanup path invoked whenever the Settings window closes.
pub fn cleanup_settings_window_closed(
    config: &Entity<AppConfigStore>,
    restore_hotkeys: bool,
    cx: &mut App,
) {
    let closed_cb = config.update(cx, |cfg, _| {
        if restore_hotkeys {
            cfg.resume_global_hotkeys();
        }
        cfg.settings_window = None;
        cfg.settings_native_token = None;
        cfg.settings_capture_excluded = false;
        cfg.settings_monitor_backdrop = None;
        cfg.custom_categories.clear();
        cfg.custom_categories.shrink_to_fit();
        cfg.callbacks.on_settings_window_closed.clone()
    });
    config.read(cx).sync_window_open_flag(cx);
    if !config.read(cx).any_window_open.load(Ordering::Acquire) {
        config.read(cx).service.release_idle_memory();
    }
    if let Some(cb) = closed_cb {
        cb(cx);
    }
}

/// Resolves whether the panel/settings surface should use dark ink or light ink when
/// `ThemeMode::System` is active under Liquid Glass.
pub fn resolve_adaptive_panel_dark(
    theme_mode: snipark_domain::ThemeMode,
    backdrop_luma: Option<f32>,
    os_dark: bool,
    prev_dark: Option<bool>,
) -> bool {
    resolve_adaptive_dark(theme_mode, backdrop_luma, os_dark, prev_dark)
}

pub fn settings_window_background(is_glass: bool) -> WindowBackgroundAppearance {
    if snipark_platform::is_windows() {
        WindowBackgroundAppearance::Transparent
    } else if snipark_platform::is_macos() {
        if !is_glass {
            WindowBackgroundAppearance::Opaque
        } else if snipark_platform::has_native_liquid_glass() {
            WindowBackgroundAppearance::Transparent
        } else {
            WindowBackgroundAppearance::Blurred
        }
    } else if is_glass {
        WindowBackgroundAppearance::Blurred
    } else {
        WindowBackgroundAppearance::Opaque
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use snipark_application::NoopPlatformBridge;
    use snipark_storage::{MemorySecretStore, Storage};

    #[test]
    fn settings_window_background_matches_platform_glass_contract() {
        if snipark_platform::is_windows() {
            assert_eq!(
                settings_window_background(false),
                WindowBackgroundAppearance::Transparent
            );
            assert_eq!(
                settings_window_background(true),
                WindowBackgroundAppearance::Transparent
            );
        } else if snipark_platform::is_macos() {
            assert_eq!(
                settings_window_background(false),
                WindowBackgroundAppearance::Opaque
            );
            let expected = if snipark_platform::has_native_liquid_glass() {
                WindowBackgroundAppearance::Transparent
            } else {
                WindowBackgroundAppearance::Blurred
            };
            assert_eq!(settings_window_background(true), expected);
        } else {
            assert_eq!(
                settings_window_background(false),
                WindowBackgroundAppearance::Opaque
            );
            assert_eq!(
                settings_window_background(true),
                WindowBackgroundAppearance::Blurred
            );
        }
    }

    #[test]
    fn settings_tab_covers_all_eleven_tabs_including_sync() {
        assert_eq!(SettingsTab::ALL.len(), 11);
        assert!(SettingsTab::ALL.contains(&SettingsTab::Capture));
        assert!(SettingsTab::ALL.contains(&SettingsTab::Sync));
    }

    #[test]
    fn app_config_store_loads_defaults_without_workspace_model() {
        let dir = tempfile::tempdir().expect("tempdir");
        let storage = Storage::open(dir.path()).expect("storage");
        let svc = Arc::new(
            ClipboardService::new(
                storage,
                Arc::new(MemorySecretStore::default()),
                Arc::new(NoopPlatformBridge),
            )
            .expect("service"),
        );
        let store = AppConfigStore::new(
            svc,
            dir.path().to_path_buf(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            None,
        );
        assert!(!store.has_settings_window_open());
        assert!(store.keybindings.validate(current_platform_tag()).is_ok());
        assert!(
            !store
                .localize_command_name(&CommandId::StartScreenshot)
                .is_empty()
        );
        assert!(
            !store
                .localize_command_name(&CommandId::StartRecording)
                .is_empty()
        );
        assert!(
            !store
                .localize_command_name(&CommandId::PinClipboard)
                .is_empty()
        );
    }
}
