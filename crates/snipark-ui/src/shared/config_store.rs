use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{AnyWindowHandle, App, Context, Entity, WindowBackgroundAppearance, actions};
use snipark_application::ClipboardService;
use snipark_domain::{
    AppSettings, Category, GlassEngine, KeybindingProfile, ResolvedLocale, current_platform_tag,
};
use snipark_i18n::{TextKey, resolve_locale, t_args};
use snipark_platform::{NativeHotkeyController, configure_settings_window};

use crate::shared::event_wake::EventWake;
use crate::shared::liquid_glass::{MonitorGlassBackdrop, build_monitor_glass_backdrop};
use crate::shared::theme::ThemeTokens;

actions!(snipark, [DismissPanel]);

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

    // Settings window native handle & Liquid Glass snapshot state
    pub settings_window: Option<AnyWindowHandle>,
    pub settings_native_token: Option<usize>,
    pub settings_capture_excluded: bool,
    pub settings_monitor_backdrop: Option<MonitorGlassBackdrop>,

    // Shared main-thread OS hotkey controller & zero-polling wake flags
    pub hotkeys: Option<Rc<RefCell<NativeHotkeyController>>>,
    pub event_wake: Option<EventWake>,
    pub any_window_open: Arc<AtomicBool>,
    pub settings_window_open: Arc<AtomicBool>,
    pub tray_dirty: Arc<AtomicBool>,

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
            hotkeys: None,
            event_wake,
            any_window_open,
            settings_window_open,
            tray_dirty,
            callbacks: ConfigHostCallbacks::default(),
        }
    }

    pub fn is_paused(&self) -> bool {
        self.settings.privacy.is_paused_at(chrono::Utc::now())
    }

    pub fn has_settings_window_open(&self) -> bool {
        self.settings_window.is_some()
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

    /// Persists updated `AppSettings`, updates Settings window optics if open, and fans out
    /// the committed configuration to all subscribers (`clipboard/`, `capture/`, `SharedTranslator`).
    pub fn apply_settings(
        &mut self,
        mut new_settings: AppSettings,
        apply_prune: bool,
        cx: &mut Context<Self>,
    ) {
        new_settings.glass = new_settings.glass.clamped();
        let old_locale = self.locale;
        let old_paused = self.is_paused();
        let prev_allow_capture = self.settings.glass.allow_screen_capture;
        let visual_changed =
            self.settings.theme != new_settings.theme || self.settings.glass != new_settings.glass;

        if self
            .service
            .update_settings(new_settings.clone(), apply_prune)
            .is_err()
        {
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
            if entering_snapshot_compat && cfg!(target_os = "windows") {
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
                            if let Ok(raw) =
                                raw_window_handle::HasWindowHandle::window_handle(window)
                            {
                                configure_settings_window(
                                    raw.as_raw(),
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

    /// Atomically validates, registers with the OS, persists to SQLite, and commits `next`.
    /// On any failure, OS bindings and `self.keybindings` remain at their previous valid state.
    pub fn apply_keybindings_atomic(
        &mut self,
        next: KeybindingProfile,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        next.validate(current_platform_tag())
            .map_err(|e| e.to_string())?;

        if let Some(hotkeys) = &self.hotkeys
            && let Err(err) = hotkeys.borrow_mut().apply_profile(&next)
        {
            let label = next
                .primary_label(&err.command)
                .unwrap_or_else(|| "—".into());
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
            return Err(t_args(self.locale, key, &[("hotkey", &label)]));
        }

        if let Err(err) = self.service.save_keybindings(&next) {
            if let Some(hotkeys) = &self.hotkeys {
                let _ = hotkeys.borrow_mut().apply_profile(&self.keybindings);
            }
            return Err(err.to_string());
        }

        self.keybindings = next.clone();
        if let Some(cb) = self.callbacks.on_keybindings_changed.clone() {
            cx.defer(move |cx| cb(next, cx));
        }
        cx.notify();
        Ok(())
    }

    /// Temporarily unregisters active OS global hotkeys while recording a new binding in Settings.
    pub fn suspend_global_hotkeys(&self) {
        if let Some(hotkeys) = &self.hotkeys {
            hotkeys.borrow_mut().unregister_all();
        }
    }

    /// Re-registers the committed global hotkey profile after recording ends or cancels.
    pub fn resume_global_hotkeys(&self) {
        if let Some(hotkeys) = &self.hotkeys
            && let Err(err) = hotkeys.borrow_mut().apply_profile(&self.keybindings)
        {
            tracing::warn!(
                "failed to resume global hotkeys for {:?}: {}",
                err.command,
                err.detail
            );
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

/// Resolves whether the panel/settings surface should use dark ink or light ink when `ThemeMode::System`
/// is active under Liquid Glass.
pub fn resolve_adaptive_panel_dark(
    theme_mode: snipark_domain::ThemeMode,
    backdrop_luma: Option<f32>,
    os_dark: bool,
    prev_dark: Option<bool>,
) -> bool {
    match theme_mode {
        snipark_domain::ThemeMode::Light => false,
        snipark_domain::ThemeMode::Dark => true,
        snipark_domain::ThemeMode::System => {
            let Some(luma) = backdrop_luma else {
                return os_dark;
            };
            if let Some(prev) = prev_dark {
                if !prev && luma < 0.40 {
                    true
                } else if prev && luma > 0.54 {
                    false
                } else {
                    prev
                }
            } else if luma < 0.44 {
                true
            } else if luma > 0.58 {
                false
            } else {
                os_dark
            }
        }
    }
}

pub fn settings_window_background(is_glass: bool) -> WindowBackgroundAppearance {
    #[cfg(target_os = "windows")]
    {
        let _ = is_glass;
        WindowBackgroundAppearance::Transparent
    }
    #[cfg(target_os = "macos")]
    {
        if !is_glass {
            WindowBackgroundAppearance::Opaque
        } else if snipark_platform::has_native_liquid_glass() {
            WindowBackgroundAppearance::Transparent
        } else {
            WindowBackgroundAppearance::Blurred
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if is_glass {
            WindowBackgroundAppearance::Blurred
        } else {
            WindowBackgroundAppearance::Opaque
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use snipark_application::NoopPlatformBridge;
    use snipark_storage::{MemorySecretStore, Storage};

    #[test]
    fn settings_window_background_matches_platform_glass_contract() {
        #[cfg(target_os = "windows")]
        {
            assert_eq!(
                settings_window_background(false),
                WindowBackgroundAppearance::Transparent
            );
            assert_eq!(
                settings_window_background(true),
                WindowBackgroundAppearance::Transparent
            );
        }
        #[cfg(target_os = "macos")]
        {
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
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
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
    }
}
