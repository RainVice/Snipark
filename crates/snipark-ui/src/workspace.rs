use std::cell::RefCell;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Waker};
use std::time::{Duration, Instant};

use chrono::Utc;
use gpui::{
    AnyWindowHandle, App, Bounds, Context, DisplayId, Entity, KeyBinding, Keystroke,
    Point as GpuiPoint, QuitMode, RenderImage, Size as GpuiSize, Window, WindowAppearance,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, actions, prelude::*, px,
};

actions!(snipark, [DismissPanel]);

use snipark_application::{
    ClipboardService, PasteResult, TargetWindowContext, TranslationSession, TranslationViewState,
    compute_panel_bounds, compute_preview_bounds, positioner::resolve_display_for_panel,
};
use snipark_domain::{
    AppSettings, Category, CategoryFilter, ContentKind, Entry, EntryId, GlassEngine, IngestOutcome,
    KeyChord, KeybindingProfile, Modifiers, PanelPlacementMode, PlacementSide, Point,
    PreviewDisplayMode, Rect, ResolvedLocale, Size, SourceFilter, SystemCategory,
    current_platform_tag, normalize_key_name, unshift_key_symbol,
};
use snipark_i18n::{TextKey, resolve_locale, t, t_args};
use snipark_platform::{
    BackdropRgba, ListenerEvent, NativeHotkeyController, NativeTrayController, TrayAction,
    TrayStatus, capture_screen_region_rgba, capture_window_backdrop_downsampled,
    configure_floating_window, configure_settings_window, display_id_from_work_area,
    force_activate_floating_window, is_any_floating_window_foreground, native_window_token,
    position_floating_window, prepare_cloaked_floating_window, reveal_floating_window,
    sample_floating_pointer_click,
};
use snipark_storage::{EntryQuery, SourceFacet};
use snipark_translation::TranslationRequest;

use crate::liquid_glass::{
    GLASS_SHADOW_PAD, MonitorGlassBackdrop, RealtimeGlassProfile, build_monitor_glass_backdrop,
    measure_average_luminance, synthesize_liquid_glass_image, synthesize_live_window_glass,
    synthesize_realtime_window_glass,
};
use crate::panel_view::MainPanelView;
use crate::preview_view::PreviewBubbleView;
use crate::settings_view::SettingsWindowView;
use crate::theme::{DEFAULT_ROW_HEIGHT, RADIUS_BUBBLE, RADIUS_PANEL, ThemeTokens};

const INLINE_SHORT_TEXT_THRESHOLD_CHARS: usize = 44;

/// Zero-dependency async wakeup primitive used so the background controller sleeps at 0 Hz
/// when all windows are closed, while waking instantaneously on clipboard/hotkey/tray events.
#[derive(Clone, Default)]
pub struct EventWake(Arc<Mutex<EventWakeState>>);

#[derive(Default)]
struct EventWakeState {
    notified: bool,
    waker: Option<Waker>,
}

impl EventWake {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn notify(&self) {
        let waker = if let Ok(mut st) = self.0.lock() {
            st.notified = true;
            st.waker.take()
        } else {
            None
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    pub fn notifier(&self) -> Arc<dyn Fn() + Send + Sync> {
        let cloned = self.clone();
        Arc::new(move || cloned.notify())
    }

    pub fn notified(&self) -> EventWakeFuture {
        EventWakeFuture(self.clone())
    }
}

pub struct EventWakeFuture(EventWake);

impl Future for EventWakeFuture {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<()> {
        if let Ok(mut st) = self.0.0.lock() {
            if st.notified {
                st.notified = false;
                return Poll::Ready(());
            }
            st.waker = Some(cx.waker().clone());
        }
        Poll::Pending
    }
}

/// Immediately drops an optional `RenderImage` from GPUI's GPU/CPU sprite atlas.
pub fn drop_render_image(
    slot: &mut Option<Arc<RenderImage>>,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    if let Some(old) = slot.take() {
        cx.drop_image(old, window);
    }
}

/// Replaces an optional `RenderImage`, immediately freeing the previous atlas tile.
pub fn replace_render_image(
    slot: &mut Option<Arc<RenderImage>>,
    next: Option<Arc<RenderImage>>,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    if let Some(old) = std::mem::replace(slot, next) {
        cx.drop_image(old, window);
    }
}

/// Converts a GPUI `Keystroke`'s modifiers into domain `Modifiers`.
pub fn keystroke_to_mods(ks: &Keystroke) -> Modifiers {
    Modifiers {
        ctrl: ks.modifiers.control,
        alt: ks.modifiers.alt,
        shift: ks.modifiers.shift,
        meta: ks.modifiers.platform,
    }
}

/// Converts a GPUI `Keystroke` into a canonical `KeyChord`, restoring `Shift` when Windows GPUI
/// collapses `Shift+digit/punctuation` into shifted symbols like `"!"` or `"~"`.
pub fn keystroke_to_chord(ks: &Keystroke) -> KeyChord {
    let mut mods = keystroke_to_mods(ks);
    let key = if let Some(base) = unshift_key_symbol(&ks.key) {
        mods.shift = true;
        base.to_string()
    } else {
        normalize_key_name(&ks.key)
    };
    KeyChord::new(mods, key)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BubbleAnimPhase {
    Idle,
    Closing,
    Opening,
}

#[derive(Debug, Clone)]
pub struct ToastNotice {
    pub message: String,
    pub is_error: bool,
    pub show_undo: bool,
    pub expires_at: Instant,
}

/// Shared reactive state observed by MainPanelView, PreviewBubbleView, and SettingsWindowView.
pub struct WorkspaceModel {
    pub service: Arc<ClipboardService>,
    pub data_dir: PathBuf,
    pub settings: AppSettings,
    pub locale: ResolvedLocale,
    pub keybindings: KeybindingProfile,

    pub category: CategoryFilter,
    pub source_filter: SourceFilter,
    pub search_query: String,
    pub entries: Vec<Entry>,
    pub custom_categories: Vec<Category>,
    pub source_facets: Vec<SourceFacet>,

    pub selected_entry_id: Option<EntryId>,
    pub selected_index: usize,
    pub large_preview: bool,
    pub force_load_large_image_id: Option<EntryId>,

    pub target_context: Option<TargetWindowContext>,
    pub translation: TranslationSession,
    pub toast: Option<ToastNotice>,

    // Dual-window coordination (P08 / Q05 / D13 / D14 / D15 / D17)
    pub panel_window: Option<AnyWindowHandle>,
    pub preview_window: Option<AnyWindowHandle>,
    pub settings_window: Option<AnyWindowHandle>,
    pub panel_native_token: Option<usize>,
    pub preview_native_token: Option<usize>,
    pub settings_native_token: Option<usize>,
    pub panel_capture_excluded: bool,
    pub preview_capture_excluded: bool,
    pub settings_capture_excluded: bool,
    pub opening_panel: bool,
    pub opening_preview: bool,
    pub panel_bounds: Rect,
    pub panel_open_anchor: (f32, f32),
    pub panel_revealed_epoch: u64,
    pub panel_dragging: bool,
    pub panel_drag_epoch: u64,
    pub bubble_bounds: Option<Rect>,
    pub target_display_id: Option<DisplayId>,
    pub target_scale: f32,
    pub preview_side: PlacementSide,
    pub panel_active: bool,
    pub preview_active: bool,
    pub last_open_instant: Option<Instant>,
    pub idle_trim_generation: u64,

    // Optical Liquid Glass live buffers (allocated ONLY while window is visible, dropped on close)
    pub resolved_dark: bool,
    pub panel_monitor_backdrop: Option<MonitorGlassBackdrop>,
    pub settings_monitor_backdrop: Option<MonitorGlassBackdrop>,
    pub panel_backdrop: Option<BackdropRgba>,
    pub panel_glass_image: Option<Arc<RenderImage>>,
    pub bubble_backdrop: Option<BackdropRgba>,
    pub bubble_glass_image: Option<Arc<RenderImage>>,

    // Two-phase Bubble Close -> Open transition state
    pub bubble_anim_phase: BubbleAnimPhase,
    pub bubble_transition_epoch: u64,
    pub bubble_displayed_entry_id: Option<EntryId>,

    // Main-thread OS hotkey controller + idle event-pump flags
    hotkeys: Option<Rc<RefCell<NativeHotkeyController>>>,
    event_wake: Option<EventWake>,
    any_window_open: Arc<AtomicBool>,
    tray_dirty: Arc<AtomicBool>,
    pub last_read_error: bool,
}

impl WorkspaceModel {
    pub fn new(service: Arc<ClipboardService>, data_dir: PathBuf) -> Self {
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
            category: CategoryFilter::default(),
            source_filter: SourceFilter::All,
            search_query: String::new(),
            entries: Vec::new(),
            custom_categories: Vec::new(),
            source_facets: Vec::new(),
            selected_entry_id: None,
            selected_index: 0,
            large_preview: false,
            force_load_large_image_id: None,
            target_context: None,
            translation: TranslationSession::new_open(),
            toast: None,
            panel_window: None,
            preview_window: None,
            settings_window: None,
            panel_native_token: None,
            preview_native_token: None,
            settings_native_token: None,
            panel_capture_excluded: false,
            preview_capture_excluded: false,
            settings_capture_excluded: false,
            opening_panel: false,
            opening_preview: false,
            panel_bounds: Rect::new(120.0, 120.0, 480.0, 440.0),
            panel_open_anchor: (0.5, 0.5),
            panel_revealed_epoch: 0,
            panel_dragging: false,
            panel_drag_epoch: 0,
            bubble_bounds: None,
            target_display_id: None,
            target_scale: 1.0,
            preview_side: PlacementSide::Right,
            panel_active: false,
            preview_active: false,
            last_open_instant: None,
            idle_trim_generation: 0,
            resolved_dark: false,
            panel_monitor_backdrop: None,
            settings_monitor_backdrop: None,
            panel_backdrop: None,
            panel_glass_image: None,
            bubble_backdrop: None,
            bubble_glass_image: None,
            bubble_anim_phase: BubbleAnimPhase::Idle,
            bubble_transition_epoch: 0,
            bubble_displayed_entry_id: None,
            hotkeys: None,
            event_wake: None,
            any_window_open: Arc::new(AtomicBool::new(false)),
            tray_dirty: Arc::new(AtomicBool::new(false)),
            last_read_error: false,
        }
    }

    pub fn has_panel_backdrop(&self) -> bool {
        self.panel_monitor_backdrop.is_some()
            || self.panel_backdrop.is_some()
            || (self.panel_capture_excluded && self.settings.glass.engine != GlassEngine::Solid)
    }

    pub fn panel_backdrop_luminance(&self) -> Option<f32> {
        if let Some(ref monitor_bg) = self.panel_monitor_backdrop {
            Some(monitor_bg.measure_region_luminance(self.panel_bounds))
        } else {
            self.panel_backdrop.as_ref().map(measure_average_luminance)
        }
    }

    pub fn bump_idle_trim_generation(&mut self) -> u64 {
        self.idle_trim_generation = self.idle_trim_generation.wrapping_add(1);
        self.idle_trim_generation
    }

    /// Updates the lock-free `any_window_open` flag used by the idle event pump and wakes it
    /// immediately when transitioning into active mode.
    pub fn sync_window_open_flag(&self) {
        let open = self.has_any_window_open();
        let was_open = self.any_window_open.swap(open, Ordering::AcqRel);
        if open
            && !was_open
            && let Some(wake) = &self.event_wake
        {
            wake.notify();
        }
    }

    /// Marks the native tray menu/tooltip dirty and wakes the event pump immediately.
    pub fn request_tray_refresh(&self) {
        self.tray_dirty.store(true, Ordering::Release);
        if let Some(wake) = &self.event_wake {
            wake.notify();
        }
    }

    /// Atomically validates, registers with the OS, persists to SQLite, and commits `next`.
    /// On any failure, OS bindings and `self.keybindings` remain at their previous valid state.
    pub fn apply_keybindings_atomic(&mut self, next: KeybindingProfile) -> Result<(), String> {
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
            // Roll OS registration back to previous committed profile if persistence failed.
            if let Some(hotkeys) = &self.hotkeys {
                let _ = hotkeys.borrow_mut().apply_profile(&self.keybindings);
            }
            return Err(err.to_string());
        }

        self.keybindings = next;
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

    pub fn floating_window_tokens(&self) -> Vec<usize> {
        let mut tokens = Vec::with_capacity(2);
        if let Some(tok) = self.panel_native_token {
            tokens.push(tok);
        }
        if let Some(tok) = self.preview_native_token {
            tokens.push(tok);
        }
        tokens
    }

    pub fn displayed_bubble_entry(&self) -> Option<&Entry> {
        if let Some(ref id) = self.bubble_displayed_entry_id
            && let Some(found) = self.entries.iter().find(|e| &e.id == id)
        {
            return Some(found);
        }
        self.selected_entry()
    }

    pub fn rebuild_panel_glass_image(&mut self) {
        let win_rect = inflate_for_shadow(self.panel_bounds);
        if let Some(ref monitor_bg) = self.panel_monitor_backdrop {
            self.panel_glass_image = synthesize_realtime_window_glass(
                monitor_bg,
                win_rect,
                RADIUS_PANEL,
                GLASS_SHADOW_PAD,
                self.resolved_dark,
                &self.settings.glass,
                RealtimeGlassProfile::FloatingPanel,
            );
            return;
        }
        let Some(ref bg) = self.panel_backdrop else {
            self.panel_glass_image = None;
            return;
        };
        self.panel_glass_image = synthesize_liquid_glass_image(
            bg,
            win_rect.size.width,
            win_rect.size.height,
            RADIUS_PANEL,
            GLASS_SHADOW_PAD,
            self.resolved_dark,
            &self.settings.glass,
        );
    }

    pub fn rebuild_bubble_glass_image(&mut self) {
        let (Some(bg), Some(bounds)) = (&self.bubble_backdrop, self.bubble_bounds) else {
            self.bubble_glass_image = None;
            return;
        };
        let win_rect = inflate_for_shadow(bounds);
        self.bubble_glass_image = synthesize_liquid_glass_image(
            bg,
            win_rect.size.width,
            win_rect.size.height,
            RADIUS_BUBBLE,
            GLASS_SHADOW_PAD,
            self.resolved_dark,
            &self.settings.glass,
        );
    }

    pub fn sync_resolved_appearance(&mut self, appearance: WindowAppearance) {
        let os_dark = ThemeTokens::is_dark_mode(self.settings.theme, appearance);
        // When live WDA_EXCLUDEFROMCAPTURE is active under ThemeMode::System, the 20 FPS live
        // penetration loop owns `resolved_dark` so stale pre-open snapshots never fight live video.
        if self.panel_capture_excluded
            && self.settings.theme == snipark_domain::ThemeMode::System
            && self.settings.glass.engine != GlassEngine::Solid
            && self.panel_glass_image.is_some()
        {
            return;
        }
        let next_dark = resolve_adaptive_panel_dark(
            self.settings.theme,
            self.panel_backdrop_luminance(),
            os_dark,
            None,
        );
        if next_dark != self.resolved_dark {
            self.resolved_dark = next_dark;
            self.rebuild_panel_glass_image();
            self.rebuild_bubble_glass_image();
        }
    }

    pub fn tray_status(&self) -> TrayStatus {
        if self.settings.privacy.is_paused_at(Utc::now()) {
            TrayStatus::Paused
        } else if self.last_read_error {
            TrayStatus::Error
        } else {
            TrayStatus::Recording
        }
    }

    pub fn selected_entry(&self) -> Option<&Entry> {
        self.entries.get(self.selected_index)
    }

    pub fn is_paused(&self) -> bool {
        self.settings.privacy.is_paused_at(Utc::now())
    }

    pub fn has_any_window_open(&self) -> bool {
        self.panel_window.is_some()
            || self.preview_window.is_some()
            || self.settings_window.is_some()
            || self.opening_panel
            || self.opening_preview
    }

    pub fn reload_entries(&mut self, preserve_selected_id: bool) {
        let prev_id = if preserve_selected_id {
            self.selected_entry_id.clone()
        } else {
            None
        };

        let query = EntryQuery {
            category: self.category.clone(),
            source: self.source_filter.clone(),
            search_query: self.search_query.clone(),
            limit: 500,
            offset: 0,
        };
        self.entries = self.service.query(&query).unwrap_or_default();

        if let Some(pid) = prev_id
            && let Some(idx) = self.entries.iter().position(|e| e.id == pid)
        {
            self.selected_index = idx;
            self.selected_entry_id = Some(pid);
        } else if let Some(first_unpinned) = self.entries.iter().position(|e| !e.pinned) {
            // 07-product.md: default focus on newest unpinned entry while pinned stay at top
            if !preserve_selected_id && self.search_query.is_empty() {
                self.selected_index = first_unpinned;
                self.selected_entry_id = Some(self.entries[first_unpinned].id.clone());
            } else {
                self.selected_index = 0;
                self.selected_entry_id = self.entries.first().map(|e| e.id.clone());
            }
        } else if let Some(first) = self.entries.first() {
            self.selected_index = 0;
            self.selected_entry_id = Some(first.id.clone());
        } else {
            self.selected_index = 0;
            self.selected_entry_id = None;
        }

        let sel_info = self
            .selected_entry()
            .map(|e| (e.id.clone(), e.content_version));
        match sel_info {
            Some((id, ver)) => self.translation.on_selection_changed(Some(id), ver),
            None => self.translation.on_selection_changed(None, 0),
        }
    }

    pub fn reload_data(&mut self, preserve_selected_id: bool) {
        self.reload_entries(preserve_selected_id);
        self.custom_categories = self.service.list_custom_categories().unwrap_or_default();
        self.source_facets = self.service.source_facets().unwrap_or_default();
    }

    pub fn select_index(&mut self, idx: usize, cx: &mut Context<Self>) {
        if self.entries.is_empty() {
            self.selected_index = 0;
            self.selected_entry_id = None;
            self.translation.on_selection_changed(None, 0);
            cx.notify();
            schedule_preview_bubble_sync(cx.entity(), cx);
            return;
        }
        let clamped = idx.min(self.entries.len() - 1);
        self.selected_index = clamped;
        let entry = &self.entries[clamped];
        self.selected_entry_id = Some(entry.id.clone());
        self.translation
            .on_selection_changed(Some(entry.id.clone()), entry.content_version);
        cx.notify();
        schedule_preview_bubble_sync(cx.entity(), cx);
    }

    pub fn toggle_large_preview(&mut self, cx: &mut Context<Self>) {
        self.large_preview = !self.large_preview;
        cx.notify();
        schedule_preview_bubble_sync(cx.entity(), cx);
    }

    pub fn select_category(&mut self, cat: CategoryFilter, cx: &mut Context<Self>) {
        self.category = cat;
        if self.settings.remember_last_category {
            self.settings.last_category_id = Some(match &self.category {
                CategoryFilter::System(s) => s.id().to_string(),
                CategoryFilter::Custom(id) => id.clone(),
            });
            let _ = self.service.update_settings(self.settings.clone(), false);
        }
        // Switching category preserves search_query & source_filter and jumps to first result (02-interaction.md)
        self.reload_data(false);
        if !self.entries.is_empty() {
            self.selected_index = 0;
            self.selected_entry_id = Some(self.entries[0].id.clone());
        }
        cx.notify();
        schedule_preview_bubble_sync(cx.entity(), cx);
    }

    pub fn cycle_category(&mut self, delta: isize, cx: &mut Context<Self>) {
        let mut all_cats: Vec<CategoryFilter> = SystemCategory::ORDERED
            .iter()
            .copied()
            .map(CategoryFilter::System)
            .collect();
        for c in &self.custom_categories {
            if !c.hidden {
                all_cats.push(CategoryFilter::Custom(c.id.clone()));
            }
        }
        if all_cats.is_empty() {
            return;
        }
        let cur = all_cats
            .iter()
            .position(|c| c == &self.category)
            .unwrap_or(0) as isize;
        let next = (cur + delta).rem_euclid(all_cats.len() as isize) as usize;
        self.select_category(all_cats[next].clone(), cx);
    }

    pub fn set_search_query(&mut self, q: String, cx: &mut Context<Self>) {
        if self.search_query == q {
            return;
        }
        self.search_query = q;
        self.reload_entries(false);
        if !self.entries.is_empty() {
            self.selected_index = 0;
            self.selected_entry_id = Some(self.entries[0].id.clone());
        }
        cx.notify();
        schedule_preview_bubble_sync(cx.entity(), cx);
    }

    pub fn set_source_filter(&mut self, filter: SourceFilter, cx: &mut Context<Self>) {
        self.source_filter = filter;
        self.reload_data(false);
        cx.notify();
        schedule_preview_bubble_sync(cx.entity(), cx);
    }

    pub fn clear_filters(&mut self, cx: &mut Context<Self>) {
        self.category = CategoryFilter::System(SystemCategory::All);
        self.source_filter = SourceFilter::All;
        self.search_query.clear();
        self.reload_data(false);
        cx.notify();
        schedule_preview_bubble_sync(cx.entity(), cx);
    }

    pub fn show_toast(
        &mut self,
        message: impl Into<String>,
        is_error: bool,
        show_undo: bool,
        cx: &mut Context<Self>,
    ) {
        self.toast = Some(ToastNotice {
            message: message.into(),
            is_error,
            show_undo,
            expires_at: Instant::now() + Duration::from_secs(4),
        });
        cx.notify();
    }

    pub fn expire_toast_if_needed(&mut self) -> bool {
        if let Some(toast) = &self.toast
            && Instant::now() >= toast.expires_at
        {
            self.toast = None;
            return true;
        }
        false
    }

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
        let layout_changed = self.settings.preview_mode != new_settings.preview_mode
            || (self.settings.panel_width - new_settings.panel_width).abs() > 0.5
            || (self.settings.panel_height - new_settings.panel_height).abs() > 0.5
            || (self.settings.preview_width - new_settings.preview_width).abs() > 0.5;
        if self
            .service
            .update_settings(new_settings.clone(), apply_prune)
            .is_ok()
        {
            self.settings = new_settings;
            self.locale = resolve_locale(self.settings.language);
            if self.locale != old_locale || self.is_paused() != old_paused {
                self.request_tray_refresh();
            }
            if layout_changed && self.panel_window.is_some() {
                let desired = effective_panel_size(&self.settings);
                let displays = self.service.platform().current_displays();
                let anchor_pos = Some((self.panel_bounds.origin.x, self.panel_bounds.origin.y));
                let next_panel_rect = compute_panel_bounds(
                    snipark_domain::PanelPlacementMode::RememberLast,
                    desired,
                    None,
                    None,
                    anchor_pos,
                    &displays,
                );
                self.panel_bounds = next_panel_rect;
                let preview_probe = compute_preview_bounds(
                    next_panel_rect,
                    100.0,
                    self.settings.preview_width,
                    220.0,
                    self.settings.preview_mode,
                    &displays,
                );
                self.preview_side = preview_probe.side;
                let next_win_rect = inflate_for_shadow(next_panel_rect);
                let scale = self.target_scale;
                if self.settings.glass.engine != GlassEngine::Solid {
                    self.rebuild_panel_glass_image();
                }
                if let Some(panel_h) = self.panel_window {
                    cx.defer(move |cx| {
                        let _ = panel_h.update(cx, |_, window, _| {
                            window.resize(GpuiSize::new(
                                px(next_win_rect.size.width),
                                px(next_win_rect.size.height),
                            ));
                            if let Ok(raw) =
                                raw_window_handle::HasWindowHandle::window_handle(window)
                            {
                                position_floating_window(raw.as_raw(), next_win_rect, scale);
                            }
                        });
                    });
                }
            }
            if visual_changed {
                let entering_snapshot_compat = !prev_allow_capture
                    && self.settings.glass.allow_screen_capture
                    && self.settings.glass.engine != GlassEngine::Solid;
                // Capture clean monitor snapshots BEFORE disabling WDA_EXCLUDEFROMCAPTURE so
                // switching into Screenshot/Recording Compatibility mode never captures Snipark!
                if entering_snapshot_compat && cfg!(target_os = "windows") {
                    let displays = self.service.platform().current_displays();
                    if self.panel_window.is_some() {
                        let center = Point {
                            x: self.panel_bounds.origin.x + self.panel_bounds.size.width * 0.5,
                            y: self.panel_bounds.origin.y + self.panel_bounds.size.height * 0.5,
                        };
                        let disp = displays
                            .iter()
                            .find(|d| d.work_area.contains_point(center))
                            .or_else(|| displays.iter().find(|d| d.is_primary))
                            .or_else(|| displays.first());
                        if let Some(d) = disp {
                            self.panel_monitor_backdrop =
                                build_monitor_glass_backdrop(d.work_area, d.scale_factor);
                        }
                    }
                    if self.settings_window.is_some() {
                        let disp = displays
                            .iter()
                            .find(|d| d.is_primary)
                            .or_else(|| displays.first());
                        if let Some(d) = disp {
                            self.settings_monitor_backdrop =
                                build_monitor_glass_backdrop(d.work_area, d.scale_factor);
                        }
                    }
                }
                match self.settings.theme {
                    snipark_domain::ThemeMode::Light => self.resolved_dark = false,
                    snipark_domain::ThemeMode::Dark => self.resolved_dark = true,
                    snipark_domain::ThemeMode::System => {}
                }
                self.rebuild_panel_glass_image();
                self.rebuild_bubble_glass_image();
                let panel_h = self.panel_window;
                let preview_h = self.preview_window;
                let settings_h = self.settings_window;
                let glass_cfg = self.settings.glass;
                let theme_mode = self.settings.theme;
                let ws_vis = cx.entity();
                if panel_h.is_some() || preview_h.is_some() || settings_h.is_some() {
                    cx.defer(move |cx| {
                        if let Some(h) = panel_h {
                            let panel_res = h
                                .update(cx, |_, window, _| {
                                    let excluded = if let Ok(raw) =
                                        raw_window_handle::HasWindowHandle::window_handle(window)
                                    {
                                        configure_floating_window(raw.as_raw(), false, &glass_cfg)
                                    } else {
                                        false
                                    };
                                    (window.appearance(), excluded)
                                })
                                .ok();
                            if let Some((app, excluded)) = panel_res {
                                ws_vis.update(cx, |ws, cx| {
                                    ws.panel_capture_excluded = excluded;
                                    ws.sync_resolved_appearance(app);
                                    cx.notify();
                                });
                            }
                        }
                        if let Some(h) = preview_h {
                            let preview_ex = h
                                .update(cx, |_, window, _| {
                                    if let Ok(raw) =
                                        raw_window_handle::HasWindowHandle::window_handle(window)
                                    {
                                        configure_floating_window(raw.as_raw(), true, &glass_cfg)
                                    } else {
                                        false
                                    }
                                })
                                .ok();
                            if let Some(excluded) = preview_ex {
                                ws_vis.update(cx, |ws, _| {
                                    ws.preview_capture_excluded = excluded;
                                });
                            }
                        }
                        if let Some(h) = settings_h {
                            let settings_ex = h
                                .update(cx, |_, window, _| {
                                    let is_glass = glass_cfg.engine != GlassEngine::Solid;
                                    let is_dark =
                                        ThemeTokens::is_dark_mode(theme_mode, window.appearance());
                                    window.set_background_appearance(settings_window_background(
                                        is_glass,
                                    ));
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
                                ws_vis.update(cx, |ws, cx| {
                                    ws.settings_capture_excluded = excluded;
                                    cx.notify();
                                });
                            }
                        }
                    });
                }
            }
            if self.panel_window.is_some() {
                self.reload_data(true);
                schedule_preview_bubble_sync(cx.entity(), cx);
            }
            cx.notify();
        }
    }

    pub fn return_translation_to_original(&mut self, cx: &mut Context<Self>) {
        self.translation.return_to_original();
        cx.notify();
        schedule_preview_bubble_sync(cx.entity(), cx);
    }

    pub fn trigger_translation(&mut self, sensitive_confirmed: bool, cx: &mut Context<Self>) {
        // Toggle back to original if already showing translated result
        if !sensitive_confirmed
            && matches!(
                self.translation.state(),
                TranslationViewState::Translated { .. }
            )
        {
            self.return_translation_to_original(cx);
            return;
        }

        let Some(entry) = self.selected_entry().cloned() else {
            return;
        };

        // Check content type support (10-translation.md)
        match entry.kind {
            ContentKind::Image => {
                self.translation.set_state(TranslationViewState::Error {
                    message: t(self.locale, TextKey::PreviewTranslateUnsupportedImage).into(),
                    retryable: false,
                });
                cx.notify();
                schedule_preview_bubble_sync(cx.entity(), cx);
                return;
            }
            ContentKind::File => {
                self.translation.set_state(TranslationViewState::Error {
                    message: t(self.locale, TextKey::PreviewTranslateUnsupportedFile).into(),
                    retryable: false,
                });
                cx.notify();
                schedule_preview_bubble_sync(cx.entity(), cx);
                return;
            }
            _ => {}
        }

        let Some(plain_text) = entry.plain_text().map(str::to_string) else {
            return;
        };

        let ts = &self.settings.translation;
        if ts.offline_only {
            self.translation.set_state(TranslationViewState::Error {
                message: t(self.locale, TextKey::PreviewTranslateOfflineBlocked).into(),
                retryable: false,
            });
            cx.notify();
            schedule_preview_bubble_sync(cx.entity(), cx);
            return;
        }

        if !ts.enabled || ts.endpoint_url.trim().is_empty() {
            self.translation.set_state(TranslationViewState::Error {
                message: t(self.locale, TextKey::PreviewTranslateNotConfigured).into(),
                retryable: false,
            });
            cx.notify();
            schedule_preview_bubble_sync(cx.entity(), cx);
            return;
        }

        if !ts.consent_accepted {
            self.translation
                .set_state(TranslationViewState::NeedsConsent {
                    endpoint: ts.endpoint_url.clone(),
                });
            cx.notify();
            schedule_preview_bubble_sync(cx.entity(), cx);
            return;
        }

        // D07 & T02: Sensitive items are blocked by default until explicit secondary confirmation
        if entry.is_sensitive && ts.require_sensitive_confirm && !sensitive_confirmed {
            self.translation
                .set_state(TranslationViewState::NeedsSensitiveConfirm);
            cx.notify();
            schedule_preview_bubble_sync(cx.entity(), cx);
            return;
        }

        let target_code = ts.target_language.code(self.locale).to_string();
        if let Some(cached) =
            self.translation
                .lookup_cached(&entry.id, entry.content_version, &target_code)
        {
            self.translation
                .set_state(TranslationViewState::Translated {
                    text: cached.to_string(),
                    target_lang_code: target_code,
                });
            cx.notify();
            schedule_preview_bubble_sync(cx.entity(), cx);
            return;
        }

        let req = TranslationRequest::new(
            plain_text,
            ts,
            self.locale,
            entry.is_sensitive,
            sensitive_confirmed,
        );
        let req_id = req.request_id.clone();
        let session_id = self.translation.session_id().to_string();
        let entry_id = entry.id.clone();
        let content_version = entry.content_version;

        self.translation.begin_loading(
            entry_id.clone(),
            content_version,
            req_id.clone(),
            target_code,
        );
        cx.notify();
        schedule_preview_bubble_sync(cx.entity(), cx);

        let service = self.service.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { service.translate_text(req) })
                .await;

            let mapped = result.map_err(|e| match e {
                snipark_application::AppError::Translation(te) => te,
                other => snipark_translation::TranslationError::Network(other.to_string()),
            });
            let _ = this.update(cx, |model, cx| {
                if model.translation.apply_response(
                    &session_id,
                    &entry_id,
                    content_version,
                    &req_id,
                    mapped,
                ) {
                    cx.notify();
                    schedule_preview_bubble_sync(cx.entity(), cx);
                }
            });
        })
        .detach();
    }

    pub fn accept_translation_consent_and_run(&mut self, cx: &mut Context<Self>) {
        let mut next = self.settings.clone();
        next.translation.consent_accepted = true;
        self.apply_settings(next, false, cx);
        self.trigger_translation(false, cx);
    }

    pub fn execute_paste_or_copy(
        &mut self,
        plain_only: bool,
        perform_paste: bool,
        keep_open: bool,
        current_window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        // 02-interaction.md: Block accidental paste while translation is loading or failed!
        match self.translation.state() {
            TranslationViewState::Loading { .. }
            | TranslationViewState::Error { .. }
            | TranslationViewState::NeedsConsent { .. }
            | TranslationViewState::NeedsSensitiveConfirm => {
                if perform_paste {
                    return;
                }
            }
            TranslationViewState::Translated { text, .. } => {
                let translated = text.clone();
                let target = self.target_context.clone();
                if perform_paste && !keep_open {
                    let ws_entity = cx.entity();
                    let service = self.service.clone();
                    close_panel_and_preview_from(self, current_window, true, cx);
                    let trim_gen = self.bump_idle_trim_generation();
                    spawn_idle_memory_trim(ws_entity, trim_gen, cx);
                    cx.background_executor()
                        .spawn(async move {
                            std::thread::sleep(Duration::from_millis(16));
                            let _ = service.copy_or_paste_text(&translated, true, target.as_ref());
                        })
                        .detach();
                    return;
                }
                match self
                    .service
                    .copy_or_paste_text(&translated, perform_paste, target.as_ref())
                {
                    Ok(PasteResult::Pasted) => {}
                    Ok(PasteResult::CopiedOnlyFallback(_)) => {
                        let key = if perform_paste {
                            TextKey::ToastCopiedManualPaste
                        } else {
                            TextKey::ToastCopiedOnly
                        };
                        self.show_toast(t(self.locale, key), false, false, cx);
                    }
                    Ok(PasteResult::WriteFailed(_)) | Err(_) => {
                        self.show_toast(t(self.locale, TextKey::ToastWriteFailed), true, false, cx);
                    }
                }
                return;
            }
            TranslationViewState::Idle => {}
        }

        let Some(entry_id) = self.selected_entry_id.clone() else {
            return;
        };
        let target = self.target_context.clone();

        // Hide panel BEFORE invoking OS paste so target app receives focus cleanly (P04 / D14).
        // CRITICAL: Never call `workspace.update` synchronously here — `self` is already mutably
        // leased inside `workspace.update`, so bump `idle_trim_generation` directly on `&mut self`.
        if perform_paste && !keep_open {
            let ws_entity = cx.entity();
            let service = self.service.clone();
            close_panel_and_preview_from(self, current_window, true, cx);
            let trim_gen = self.bump_idle_trim_generation();
            spawn_idle_memory_trim(ws_entity, trim_gen, cx);
            cx.background_executor()
                .spawn(async move {
                    std::thread::sleep(Duration::from_millis(16));
                    let _ =
                        service.copy_or_paste_entry(&entry_id, plain_only, true, target.as_ref());
                })
                .detach();
            return;
        }

        match self.service.copy_or_paste_entry(
            &entry_id,
            plain_only,
            perform_paste,
            target.as_ref(),
        ) {
            Ok(PasteResult::Pasted) => {}
            Ok(PasteResult::CopiedOnlyFallback(_)) => {
                if !perform_paste && !keep_open {
                    let ws_entity = cx.entity();
                    close_panel_and_preview_from(self, current_window, true, cx);
                    let trim_gen = self.bump_idle_trim_generation();
                    spawn_idle_memory_trim(ws_entity, trim_gen, cx);
                } else {
                    let key = if perform_paste {
                        TextKey::ToastCopiedManualPaste
                    } else {
                        TextKey::ToastCopiedOnly
                    };
                    self.show_toast(t(self.locale, key), false, false, cx);
                }
            }
            Ok(PasteResult::WriteFailed(_)) | Err(_) => {
                self.show_toast(t(self.locale, TextKey::ToastWriteFailed), true, false, cx);
            }
        }
    }

    pub fn quick_paste_visible(
        &mut self,
        one_based_idx: u8,
        current_window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if one_based_idx == 0 {
            return;
        }
        let idx = (one_based_idx - 1) as usize;
        if idx < self.entries.len() {
            self.select_index(idx, cx);
            self.execute_paste_or_copy(false, true, false, current_window, cx);
        }
    }

    pub fn delete_selected(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_entry_id.clone() else {
            return;
        };
        match self.service.delete_entry_with_undo(&id) {
            Ok(_) => {
                self.reload_data(false);
                self.show_toast(t(self.locale, TextKey::ToastDeletedUndo), false, true, cx);
                schedule_preview_bubble_sync(cx.entity(), cx);
            }
            Err(err) => {
                self.show_toast(err.to_string(), true, false, cx);
            }
        }
    }

    pub fn undo_delete(&mut self, cx: &mut Context<Self>) {
        if let Ok(restored_id) = self.service.undo_last_delete() {
            self.selected_entry_id = Some(restored_id);
            self.reload_data(true);
            self.toast = None;
            cx.notify();
            schedule_preview_bubble_sync(cx.entity(), cx);
        }
    }

    pub fn toggle_pin_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = self.selected_entry().cloned() {
            let _ = self.service.set_pin(&entry.id, !entry.pinned);
            self.reload_data(true);
            cx.notify();
        }
    }

    pub fn toggle_favorite_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = self.selected_entry().cloned() {
            let _ = self.service.set_favorite(&entry.id, !entry.favorited);
            self.reload_data(true);
            cx.notify();
        }
    }

    pub fn toggle_lock_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = self.selected_entry().cloned() {
            let _ = self.service.set_lock(&entry.id, !entry.locked);
            self.reload_data(true);
            cx.notify();
        }
    }

    pub fn reclassify_selected(&mut self, kind: ContentKind, cx: &mut Context<Self>) {
        if let Some(entry) = self.selected_entry().cloned() {
            let _ = self.service.reclassify(&entry.id, kind);
            self.reload_data(true);
            cx.notify();
            schedule_preview_bubble_sync(cx.entity(), cx);
        }
    }

    pub fn blacklist_selected_source(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = self.selected_entry().cloned()
            && let Some(app) = entry
                .matched_occurrence(&self.source_filter)
                .and_then(|o| o.app.clone())
        {
            let _ = self.service.add_to_blacklist(&app.display_name);
            self.settings = self.service.settings();
            let msg = t_args(
                self.locale,
                TextKey::ToastBlacklistAdded,
                &[("app", &app.display_name)],
            );
            self.show_toast(msg, false, false, cx);
        }
    }
}

/// Top-level window coordinator driving MainPanelView, PreviewBubbleView, SettingsWindowView,
/// native tray menu, global hotkeys, and background clipboard listener events.
pub struct SniparkAppController;

impl SniparkAppController {
    pub fn bootstrap(
        service: Arc<ClipboardService>,
        data_dir: PathBuf,
        listener_rx: Receiver<ListenerEvent>,
        stop_flag: Arc<AtomicBool>,
        event_wake: EventWake,
        open_panel_on_start: bool,
        cx: &mut App,
    ) {
        // Keep background tray + hotkey + clipboard listener alive indefinitely when all windows close
        cx.set_quit_mode(QuitMode::Explicit);
        cx.bind_keys([KeyBinding::new("escape", DismissPanel, None)]);

        let workspace = cx.new(|_| WorkspaceModel::new(service.clone(), data_dir));

        let (initial_locale, initial_status, initial_bindings, any_window_open, tray_dirty) = {
            let ws = workspace.read(cx);
            (
                ws.locale,
                ws.tray_status(),
                ws.keybindings.clone(),
                ws.any_window_open.clone(),
                ws.tray_dirty.clone(),
            )
        };

        let tray = NativeTrayController::new_with_wake(
            initial_locale,
            initial_status,
            event_wake.notifier(),
        );
        let hotkeys = Rc::new(RefCell::new(NativeHotkeyController::new_with_wake(
            event_wake.notifier(),
        )));
        let init_hk_err = hotkeys.borrow_mut().apply_profile(&initial_bindings).err();
        workspace.update(cx, |ws, cx| {
            ws.hotkeys = Some(hotkeys.clone());
            ws.event_wake = Some(event_wake.clone());
            if let Some(err) = init_hk_err {
                let label = initial_bindings
                    .primary_label(&err.command)
                    .unwrap_or_else(|| "Ctrl+`".into());
                let key = if err.unsupported {
                    TextKey::ToastHotkeyUnsupported
                } else {
                    TextKey::ToastHotkeyRegFailed
                };
                tracing::warn!(
                    "initial global hotkey apply failed for {:?} ({label}): {}",
                    err.command,
                    err.detail
                );
                let msg = t_args(ws.locale, key, &[("hotkey", &label)]);
                ws.show_toast(msg, true, false, cx);
            }
        });

        if open_panel_on_start {
            open_or_toggle_panel(workspace.clone(), None, cx);
        } else {
            schedule_idle_memory_trim(workspace.clone(), cx);
        }

        // Idle-zero event pump:
        // - When ALL windows are closed: parks on `event_wake.notified().await` (0 Hz, 0% CPU,
        //   zero `WorkspaceModel` page touches so OS working-set trimming stays effective!).
        // - When ANY window is open: polls every 16ms for outside-click dismiss, foreground
        //   watchdog, and toast expiry.
        let ws_poll = workspace.clone();
        let stop_poll = stop_flag.clone();
        cx.spawn(async move |cx| {
            let mut tray = tray;
            let mut outside_fg_ticks: u8 = 0;
            let mut was_mouse_down = false;

            while !stop_poll.load(Ordering::Relaxed) {
                let win_open = any_window_open.load(Ordering::Acquire);
                if win_open {
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                } else {
                    event_wake.notified().await;
                }

                if stop_poll.load(Ordering::Relaxed) {
                    break;
                }

                // 1. Drain clipboard snapshots from native listener
                let mut snapshots = Vec::new();
                let mut had_read_err = false;
                while let Ok(evt) = listener_rx.try_recv() {
                    match evt {
                        ListenerEvent::Snapshot(snap) => snapshots.push(snap),
                        ListenerEvent::ReadFailed => had_read_err = true,
                    }
                }

                // 2. Drain global hotkeys & tray actions
                let hotkey_actions = hotkeys.borrow().poll_pressed();
                let tray_actions = tray.poll_actions();
                let refresh_tray_flag = tray_dirty.swap(false, Ordering::AcqRel);
                let active_window_now = any_window_open.load(Ordering::Acquire);

                let has_events = !snapshots.is_empty()
                    || had_read_err
                    || !hotkey_actions.is_empty()
                    || !tray_actions.is_empty()
                    || refresh_tray_flag;

                // Fast idle path: never touch GPUI `App` or `WorkspaceModel` when asleep with no events.
                if !has_events && !active_window_now {
                    continue;
                }

                cx.update(|cx| {
                    let mut ingested_while_hidden = false;
                    if has_events {
                        for snap in snapshots {
                            match service.ingest(snap) {
                                Ok(IngestOutcome::Created(_))
                                | Ok(IngestOutcome::Deduplicated(_)) => {
                                    ws_poll.update(cx, |ws, cx| {
                                        ws.last_read_error = false;
                                        // Only keep in-memory entry list hydrated while panel is open
                                        if ws.panel_window.is_some() {
                                            ws.reload_data(true);
                                            cx.notify();
                                            schedule_preview_bubble_sync(cx.entity(), cx);
                                        } else if !ws.has_any_window_open() {
                                            ingested_while_hidden = true;
                                        }
                                    });
                                }
                                Ok(IngestOutcome::SkippedSizeExceeded { .. }) => {
                                    ws_poll.update(cx, |ws, cx| {
                                        let msg = t(ws.locale, TextKey::ToastSizeFuseSkipped);
                                        ws.show_toast(msg, false, false, cx);
                                        if !ws.has_any_window_open() {
                                            ingested_while_hidden = true;
                                        }
                                    });
                                }
                                Ok(_) => {}
                                Err(err) => {
                                    tracing::warn!("clipboard ingest error: {err}");
                                }
                            }
                        }

                        if ingested_while_hidden && !any_window_open.load(Ordering::Acquire) {
                            let trim_gen = ws_poll.update(cx, |ws, _| {
                                ws.service.release_idle_memory();
                                ws.bump_idle_trim_generation()
                            });
                            spawn_idle_memory_trim(ws_poll.clone(), trim_gen, cx);
                        }

                        if had_read_err {
                            service.record_read_failure();
                            ws_poll.update(cx, |ws, _| {
                                ws.last_read_error = true;
                                ws.request_tray_refresh();
                            });
                        }

                        for action in hotkey_actions {
                            match action {
                                snipark_platform::hotkey::GlobalHotkeyAction::TogglePanel => {
                                    open_or_toggle_panel(ws_poll.clone(), None, cx);
                                }
                                snipark_platform::hotkey::GlobalHotkeyAction::OpenCategory(cid) => {
                                    open_or_toggle_panel(
                                        ws_poll.clone(),
                                        Some(CategoryFilter::Custom(cid)),
                                        cx,
                                    );
                                }
                            }
                        }

                        for action in tray_actions {
                            match action {
                                TrayAction::OpenPanel => {
                                    open_or_toggle_panel(ws_poll.clone(), None, cx);
                                }
                                TrayAction::Pause5m => {
                                    let _ = service.pause_capture(Some(5));
                                    sync_after_pause_change(&ws_poll, cx);
                                }
                                TrayAction::Pause15m => {
                                    let _ = service.pause_capture(Some(15));
                                    sync_after_pause_change(&ws_poll, cx);
                                }
                                TrayAction::Pause60m => {
                                    let _ = service.pause_capture(Some(60));
                                    sync_after_pause_change(&ws_poll, cx);
                                }
                                TrayAction::PauseManual => {
                                    let _ = service.pause_capture(None);
                                    sync_after_pause_change(&ws_poll, cx);
                                }
                                TrayAction::Resume => {
                                    let _ = service.resume_capture();
                                    sync_after_pause_change(&ws_poll, cx);
                                }
                                TrayAction::OpenSettings => {
                                    open_settings_window(ws_poll.clone(), cx);
                                }
                                TrayAction::Quit => {
                                    stop_poll.store(true, Ordering::Relaxed);
                                    event_wake.notify();
                                    service.shutdown_checkpoint();
                                    cx.quit();
                                    return;
                                }
                            }
                        }
                    }

                    let do_tray_refresh =
                        refresh_tray_flag || tray_dirty.swap(false, Ordering::AcqRel);
                    if do_tray_refresh {
                        let (locale, status) = {
                            let ws = ws_poll.read(cx);
                            (ws.locale, ws.tray_status())
                        };
                        tray.update(locale, status);
                    }

                    if !any_window_open.load(Ordering::Acquire) {
                        outside_fg_ticks = 0;
                        was_mouse_down = false;
                        return;
                    }

                    // Expire toasts while any window is open
                    ws_poll.update(cx, |ws, cx| {
                        if ws.expire_toast_if_needed() {
                            cx.notify();
                        }
                    });

                    // OS-authoritative click-outside + foreground watchdog (D15 / D17):
                    // 1) Immediate dismiss on any fresh pointer press outside the visible floating
                    //    cards (handles transparent shadow apron, desktop, taskbar, elevated apps).
                    // 2) Foreground ownership check catches Alt+Tab / Win+D / keyboard switches.
                    let (watch_tokens, can_auto_dismiss) = {
                        let ws = ws_poll.read(cx);
                        let past_settle = ws
                            .last_open_instant
                            .is_some_and(|t| t.elapsed() >= Duration::from_millis(160));
                        let eligible = ws.panel_window.is_some()
                            && !ws.opening_panel
                            && !ws.panel_dragging
                            && !ws.settings.pinned_window
                            && past_settle;
                        if eligible {
                            (ws.floating_window_tokens(), true)
                        } else {
                            (Vec::new(), false)
                        }
                    };

                    if can_auto_dismiss && !watch_tokens.is_empty() {
                        let (btn_down, cursor_outside) =
                            sample_floating_pointer_click(&watch_tokens, GLASS_SHADOW_PAD);
                        let fresh_outside_click = btn_down && !was_mouse_down && cursor_outside;
                        was_mouse_down = btn_down;

                        if fresh_outside_click {
                            outside_fg_ticks = 0;
                            let trim_gen = ws_poll.update(cx, |ws, cx| {
                                close_panel_and_preview(ws, false, cx);
                                ws.bump_idle_trim_generation()
                            });
                            spawn_idle_memory_trim(ws_poll.clone(), trim_gen, cx);
                        } else if !is_any_floating_window_foreground(&watch_tokens) {
                            outside_fg_ticks = outside_fg_ticks.saturating_add(1);
                            if outside_fg_ticks >= 2 {
                                outside_fg_ticks = 0;
                                let trim_gen = ws_poll.update(cx, |ws, cx| {
                                    close_panel_and_preview(ws, false, cx);
                                    ws.bump_idle_trim_generation()
                                });
                                spawn_idle_memory_trim(ws_poll.clone(), trim_gen, cx);
                            }
                        } else {
                            outside_fg_ticks = 0;
                        }
                    } else {
                        outside_fg_ticks = 0;
                        was_mouse_down = false;
                    }
                });
            }
        })
        .detach();
    }
}

fn sync_after_pause_change(workspace: &Entity<WorkspaceModel>, cx: &mut App) {
    workspace.update(cx, |ws, cx| {
        ws.settings = ws.service.settings();
        ws.request_tray_refresh();
        cx.notify();
    });
}

/// ALWAYS closes a sibling window handle asynchronously via `cx.defer` so Win32 `DestroyWindow`
/// / `WM_ACTIVATE` can NEVER synchronously re-enter `WorkspaceModel` while it is mutably leased.
fn close_window_handle_safe(handle: AnyWindowHandle, cx: &mut App) {
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_, window, _| {
            window.remove_window();
        });
    });
}

pub fn inflate_for_shadow(rect: Rect) -> Rect {
    Rect::new(
        rect.origin.x - GLASS_SHADOW_PAD,
        rect.origin.y - GLASS_SHADOW_PAD,
        rect.size.width + GLASS_SHADOW_PAD * 2.0,
        rect.size.height + GLASS_SHADOW_PAD * 2.0,
    )
}

/// Computes the effective logical panel size, expanding horizontally when `Embedded` preview
/// mode is enabled so list and preview sit side-by-side with full vertical height.
pub fn effective_panel_size(settings: &AppSettings) -> Size {
    if settings.preview_mode == PreviewDisplayMode::Embedded {
        let list_w = settings.panel_width.clamp(380.0, 440.0);
        let preview_w = settings.preview_width.clamp(260.0, 380.0);
        Size {
            width: list_w + preview_w,
            height: settings.panel_height,
        }
    } else {
        Size {
            width: settings.panel_width,
            height: settings.panel_height,
        }
    }
}

/// Computes the normalized origin `(ax, ay) ∈ [0.0, 1.0]²` inside `panel_rect` from which the
/// opening Liquid Glass bloom should emanate (caret / mouse / target position).
pub fn compute_open_anchor(
    placement: PanelPlacementMode,
    caret: Option<Rect>,
    cursor: Option<Point>,
    panel_rect: Rect,
) -> (f32, f32) {
    let target_pt = match placement {
        PanelPlacementMode::CaretFirst => caret
            .map(|c| Point {
                x: c.origin.x + c.size.width * 0.5,
                y: c.origin.y + c.size.height * 0.5,
            })
            .or(cursor),
        PanelPlacementMode::MouseCursor => cursor,
        PanelPlacementMode::ScreenCenter
        | PanelPlacementMode::RememberLast
        | PanelPlacementMode::Fixed { .. } => None,
    };

    let Some(pt) = target_pt else {
        return (0.5, 0.5);
    };
    let ax = ((pt.x - panel_rect.origin.x) / panel_rect.size.width.max(1.0)).clamp(0.0, 1.0);
    let ay = ((pt.y - panel_rect.origin.y) / panel_rect.size.height.max(1.0)).clamp(0.0, 1.0);
    (ax, ay)
}

fn floating_window_background(engine: GlassEngine) -> WindowBackgroundAppearance {
    #[cfg(target_os = "macos")]
    {
        if engine == GlassEngine::Solid || snipark_platform::has_native_liquid_glass() {
            WindowBackgroundAppearance::Transparent
        } else {
            WindowBackgroundAppearance::Blurred
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = engine;
        WindowBackgroundAppearance::Transparent
    }
}

/// Resolves floating MainPanel/PreviewBubble adaptive dark vs light polarity from desktop
/// backdrop luminance (Apple Liquid Glass adaptive legibility).
///
/// - Explicit `Light` / `Dark` user choices always override backdrop luminance.
/// - In `System` mode with a backdrop luminance sample:
///   - When dragging (`prev_dark = Some(prev)`): uses `[0.40, 0.54]` hysteresis to prevent flicker.
///   - On open/appearance sync (`prev_dark = None`): `< 0.44` -> Dark glass + white text,
///     `> 0.58` -> Light glass + dark ink, mid-tones fall back to `os_dark`.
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
        // Transparent DirectComposition swapchain on Windows (zero Acrylic lag, identical to
        // MainPanel) so both Liquid Glass and Solid modes render smooth 18px antialiased rounded
        // corners + soft drop shadow consistently across Windows 10 and Windows 11.
        WindowBackgroundAppearance::Transparent
    }
    #[cfg(target_os = "macos")]
    {
        if !is_glass {
            WindowBackgroundAppearance::Opaque
        } else if snipark_platform::has_native_liquid_glass() {
            // macOS 26+ attaches native NSGlassEffectView directly; avoid stacking GPUI's
            // NSVisualEffectView (`Blurred`) underneath it.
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

pub fn close_panel_and_preview_from(
    ws: &mut WorkspaceModel,
    current_window: Option<&mut Window>,
    restore_focus: bool,
    cx: &mut App,
) {
    let target_to_restore = if restore_focus {
        ws.target_context.take()
    } else {
        ws.target_context = None;
        None
    };

    ws.translation.close_session();
    ws.large_preview = false;
    ws.toast = None;
    ws.panel_active = false;
    ws.preview_active = false;
    ws.panel_native_token = None;
    ws.preview_native_token = None;
    ws.panel_capture_excluded = false;
    ws.preview_capture_excluded = false;
    ws.opening_panel = false;
    ws.opening_preview = false;
    ws.panel_dragging = false;
    ws.panel_drag_epoch = ws.panel_drag_epoch.wrapping_add(1);
    ws.bubble_bounds = None;
    ws.bubble_displayed_entry_id = None;
    ws.bubble_anim_phase = BubbleAnimPhase::Idle;
    ws.bubble_transition_epoch = ws.bubble_transition_epoch.wrapping_add(1);

    // Release Liquid Glass pixel buffers, GPU atlas tiles & in-memory entry vectors immediately
    let mut current_window = current_window;
    ws.panel_monitor_backdrop = None;
    ws.panel_backdrop = None;
    drop_render_image(&mut ws.panel_glass_image, current_window.as_deref_mut(), cx);
    ws.bubble_backdrop = None;
    drop_render_image(
        &mut ws.bubble_glass_image,
        current_window.as_deref_mut(),
        cx,
    );
    ws.entries.clear();
    ws.entries.shrink_to_fit();
    ws.source_facets.clear();
    ws.source_facets.shrink_to_fit();
    if ws.settings_window.is_none() {
        ws.custom_categories.clear();
        ws.custom_categories.shrink_to_fit();
    }

    let preview_handle = ws.preview_window.take();
    let panel_handle = ws.panel_window.take();
    ws.sync_window_open_flag();
    if !ws.has_any_window_open() {
        ws.service.release_idle_memory();
    }
    let current_handle = current_window.as_ref().map(|w| w.window_handle());

    // Close preview bubble first (never owns foreground)
    if let Some(handle) = preview_handle
        && Some(handle) != current_handle
    {
        close_window_handle_safe(handle, cx);
    }

    // Restore OS foreground focus to the original external window BEFORE destroying our foreground
    // panel HWND so Windows transfers focus directly back to the exact previous input box instead
    // of falling back to an arbitrary Z-order window!
    if let Some(target) = target_to_restore.as_ref() {
        let _ = ws.service.platform().restore_target_focus(Some(target));
    }

    if let Some(win) = current_window
        && (current_handle == panel_handle || current_handle == preview_handle)
    {
        win.remove_window();
    }

    if let Some(handle) = panel_handle
        && Some(handle) != current_handle
    {
        close_window_handle_safe(handle, cx);
    }
}

pub fn close_panel_and_preview(ws: &mut WorkspaceModel, restore_focus: bool, cx: &mut App) {
    close_panel_and_preview_from(ws, None, restore_focus, cx);
}

/// Spawns a one-shot OS working-set trim timer without touching `workspace.update` synchronously.
/// Safe to invoke while `WorkspaceModel` is already mutably borrowed (`&mut self`).
pub fn spawn_idle_memory_trim(workspace: Entity<WorkspaceModel>, trim_gen: u64, cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(1500))
            .await;
        let should_trim = cx.update(|cx| {
            let ws = workspace.read(cx);
            ws.idle_trim_generation == trim_gen && !ws.has_any_window_open()
        });
        if should_trim {
            cx.background_executor()
                .spawn(async move {
                    snipark_platform::trim_idle_working_set();
                })
                .await;
        }
    })
    .detach();
}

/// Convenience helper for callers OUTSIDE a `workspace.update(...)` closure.
pub fn schedule_idle_memory_trim(workspace: Entity<WorkspaceModel>, cx: &mut App) {
    let trim_gen = workspace.update(cx, |ws, _| ws.bump_idle_trim_generation());
    spawn_idle_memory_trim(workspace, trim_gen, cx);
}

/// Show the floating Liquid Glass bubble ONLY when it adds value beyond the list row:
/// - user toggled Space (`large_preview`) or triggered translation (`Ctrl+T`)
/// - non-plain-text rich content (`Image`, `Code`, `Link`, `File`) or styled HTML/RTF text
/// - multi-line text (`line_count > 1`) or truncated single-line text (`char_count > 44`)
pub fn should_show_floating_bubble(
    mode: PreviewDisplayMode,
    side: PlacementSide,
    entry: Option<&Entry>,
    translation_state: &TranslationViewState,
    large_preview: bool,
) -> bool {
    if mode != PreviewDisplayMode::FloatingBubble || side == PlacementSide::Embedded {
        return false;
    }
    let Some(entry) = entry else {
        return false;
    };
    if large_preview || !matches!(translation_state, TranslationViewState::Idle) {
        return true;
    }
    match entry.kind {
        ContentKind::Text => {
            entry.line_count > 1
                || entry.char_count > INLINE_SHORT_TEXT_THRESHOLD_CHARS
                || entry.html().is_some()
                || entry.rtf().is_some()
        }
        ContentKind::Code | ContentKind::Link | ContentKind::Image | ContentKind::File => true,
    }
}

fn resolve_image_dims(att: &snipark_domain::ImageAttachment, data_dir: &Path) -> (u32, u32) {
    if att.width > 0 && att.height > 0 {
        return (att.width, att.height);
    }
    let full = data_dir.join("attachments").join(&att.rel_path);
    image::image_dimensions(full).unwrap_or((0, 0))
}

/// Pure content-only adaptive bubble sizing (ZERO header/footer chrome):
/// - Images fit tightly to their real aspect ratio (e.g. `799×35` strip -> sleek `328×40` capsule!)
/// - Text/code/files scale tightly around actual content lines without wasted empty whitespace
pub fn compute_adaptive_bubble_size(
    entry: &Entry,
    translation_state: &TranslationViewState,
    large_preview: bool,
    base_width: f32,
    data_dir: &Path,
) -> Size {
    let default_w = if large_preview {
        440.0
    } else {
        base_width.clamp(280.0, 360.0)
    };
    match translation_state {
        TranslationViewState::Translated { text, .. } => {
            let est_lines = text
                .lines()
                .map(|l| l.chars().count().div_ceil(30).max(1))
                .sum::<usize>()
                .max(2);
            Size {
                width: default_w,
                height: (64.0 + est_lines as f32 * 20.0).clamp(108.0, 340.0),
            }
        }
        TranslationViewState::NeedsConsent { .. }
        | TranslationViewState::NeedsSensitiveConfirm
        | TranslationViewState::Error { .. } => Size {
            width: default_w,
            height: 186.0,
        },
        TranslationViewState::Loading { .. } => Size {
            width: default_w.min(280.0),
            height: 118.0,
        },
        TranslationViewState::Idle => match entry.kind {
            ContentKind::Image => {
                let max_w = if large_preview { 460.0 } else { default_w };
                let max_h = if large_preview { 380.0 } else { 256.0 };
                let pad = 16.0;
                if let Some(att) = entry.image_attachment() {
                    let (w, h) = resolve_image_dims(att, data_dir);
                    if w > 0 && h > 0 {
                        let scale = ((max_w - pad) / w as f32)
                            .min((max_h - pad) / h as f32)
                            .min(1.0);
                        let draw_w = (w as f32 * scale).max(72.0);
                        let draw_h = (h as f32 * scale).max(24.0);
                        return Size {
                            width: (draw_w + pad).clamp(112.0, max_w),
                            height: (draw_h + pad).clamp(40.0, max_h),
                        };
                    }
                }
                Size {
                    width: default_w,
                    height: 196.0,
                }
            }
            ContentKind::File => {
                let count = entry.file_refs().map(|f| f.len()).unwrap_or(1).max(1);
                Size {
                    width: default_w,
                    height: (24.0 + count as f32 * 52.0).clamp(76.0, 284.0),
                }
            }
            ContentKind::Code => {
                let lines = entry.line_count.max(2);
                Size {
                    width: default_w.max(324.0),
                    height: (28.0 + lines as f32 * 19.0).clamp(62.0, 312.0),
                }
            }
            ContentKind::Link => {
                let est_lines = entry.char_count.div_ceil(36).max(1);
                Size {
                    width: default_w,
                    height: (26.0 + est_lines as f32 * 19.0).clamp(52.0, 140.0),
                }
            }
            ContentKind::Text => {
                let est_lines = entry.line_count.max(entry.char_count.div_ceil(28)).max(1);
                Size {
                    width: default_w,
                    height: (28.0 + est_lines as f32 * 21.0).clamp(56.0, 296.0),
                }
            }
        },
    }
}

pub fn schedule_preview_bubble_sync(workspace: Entity<WorkspaceModel>, cx: &mut App) {
    cx.defer(move |cx| {
        sync_preview_bubble(workspace, cx);
    });
}

fn compute_target_bubble_bounds(ws: &WorkspaceModel) -> Option<(EntryId, Rect)> {
    let show = should_show_floating_bubble(
        ws.settings.preview_mode,
        ws.preview_side,
        ws.selected_entry(),
        ws.translation.state(),
        ws.large_preview,
    );
    if !show {
        return None;
    }
    let entry = ws.selected_entry()?;
    let sz = compute_adaptive_bubble_size(
        entry,
        ws.translation.state(),
        ws.large_preview,
        ws.settings.preview_width,
        &ws.data_dir,
    );
    let row_y = (94.0 + (ws.selected_index.min(5) as f32) * DEFAULT_ROW_HEIGHT)
        .min((ws.panel_bounds.size.height - 96.0).max(94.0));
    let displays = ws.service.platform().current_displays();
    let placement = compute_preview_bounds(
        ws.panel_bounds,
        row_y,
        sz.width,
        sz.height,
        ws.settings.preview_mode,
        &displays,
    );
    placement.bounds.map(|b| (entry.id.clone(), b))
}

fn open_bubble_window_now(
    workspace: Entity<WorkspaceModel>,
    target_entry_id: EntryId,
    pb: Rect,
    display_id: Option<DisplayId>,
    scale: f32,
    expected_epoch: u64,
    cx: &mut App,
) {
    let win_pb = inflate_for_shadow(pb);
    let glass_cfg = workspace.read(cx).settings.glass;
    let captured_bg = if glass_cfg.engine != GlassEngine::Solid {
        capture_screen_region_rgba(win_pb, scale)
    } else {
        None
    };

    let should_proceed = workspace.update(cx, |ws, _| {
        if ws.panel_window.is_none()
            || ws.panel_dragging
            || ws.bubble_transition_epoch != expected_epoch
        {
            return false;
        }
        ws.opening_preview = true;
        ws.bubble_bounds = Some(pb);
        ws.bubble_displayed_entry_id = Some(target_entry_id);
        ws.bubble_anim_phase = BubbleAnimPhase::Opening;
        ws.bubble_backdrop = captured_bg;
        ws.rebuild_bubble_glass_image();
        true
    });
    if !should_proceed {
        return;
    }

    let bubble_bounds = Bounds::new(
        GpuiPoint::new(px(win_pb.origin.x), px(win_pb.origin.y)),
        GpuiSize::new(px(win_pb.size.width), px(win_pb.size.height)),
    );
    let ws_bubble = workspace.clone();
    let defer_show = cfg!(target_os = "windows");
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bubble_bounds)),
            display_id,
            titlebar: None,
            focus: false,
            show: !defer_show,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: floating_window_background(glass_cfg.engine),
            ..Default::default()
        },
        move |window, cx| {
            let mut preview_token = None;
            let mut preview_excluded = false;
            if let Ok(raw) = raw_window_handle::HasWindowHandle::window_handle(window) {
                let raw_handle = raw.as_raw();
                preview_excluded = configure_floating_window(raw_handle, true, &glass_cfg);
                position_floating_window(raw_handle, win_pb, scale);
                // Critical on Windows when `show: false`: `CreateWindowExW` initialized GPUI's
                // `viewport_size` to `CW_USEDEFAULT` (~1152x720) and `WM_SIZE` from `SetWindowPos`
                // arrived before this handle was inserted in `cx.windows`. Sync `viewport_size`
                // immediately so images and cards lay out at exact `win_pb.size` on Frame 1!
                window.bounds_changed(cx);
                preview_token = native_window_token(raw_handle);
                if defer_show {
                    prepare_cloaked_floating_window(raw_handle);
                }
            }
            let handle = window.window_handle();
            let panel_still_open = ws_bubble.update(cx, |ws, _| {
                ws.opening_preview = false;
                if ws.panel_window.is_some()
                    && !ws.panel_dragging
                    && ws.bubble_transition_epoch == expected_epoch
                {
                    ws.preview_window = Some(handle);
                    ws.sync_window_open_flag();
                    ws.preview_native_token = preview_token;
                    ws.preview_capture_excluded = preview_excluded;
                    true
                } else {
                    false
                }
            });
            if !panel_still_open {
                window.remove_window();
            } else if defer_show {
                let ws_reveal = ws_bubble.clone();
                window.refresh();
                // Wait until after Frame 1 presents into DirectComposition while cloaked so no
                // unrendered frame or white border line ever reaches the compositor.
                window.on_next_frame(move |window, _cx| {
                    window.on_next_frame(move |window, cx| {
                        let valid = {
                            let ws = ws_reveal.read(cx);
                            ws.panel_window.is_some()
                                && !ws.panel_dragging
                                && ws.preview_window == Some(handle)
                                && ws.bubble_transition_epoch == expected_epoch
                        };
                        if valid {
                            window.bounds_changed(cx);
                            if let Ok(raw) =
                                raw_window_handle::HasWindowHandle::window_handle(window)
                            {
                                let _ = reveal_floating_window(raw.as_raw(), false);
                            }
                        }
                    });
                });
            }
            cx.new(|cx| PreviewBubbleView::new(ws_bubble.clone(), window, cx))
        },
    )
    .detach_and_log_err(cx);
}

/// Synchronizes the pure content-only Liquid Glass side preview bubble with a snappy two-phase
/// Close (55ms retract/fade-out) -> Open (spring pop-in + fresh desktop refraction capture)
/// transition whenever switching entries, coalescing rapid arrow-key bursts cleanly.
pub fn sync_preview_bubble(workspace: Entity<WorkspaceModel>, cx: &mut App) {
    let (
        panel_open,
        panel_dragging,
        target,
        existing_preview,
        opening_preview,
        displayed_id,
        prev_bounds,
        anim_phase,
        display_id,
        scale,
    ) = {
        let ws = workspace.read(cx);
        let panel_open = ws.panel_window.is_some();
        let panel_dragging = ws.panel_dragging;
        let target = if panel_open && !panel_dragging {
            compute_target_bubble_bounds(ws)
        } else {
            None
        };
        (
            panel_open,
            panel_dragging,
            target,
            ws.preview_window,
            ws.opening_preview,
            ws.bubble_displayed_entry_id.clone(),
            ws.bubble_bounds,
            ws.bubble_anim_phase,
            ws.target_display_id,
            ws.target_scale,
        )
    };

    if !panel_open || panel_dragging {
        let stale = workspace.update(cx, |ws, cx| {
            ws.opening_preview = false;
            ws.bubble_bounds = None;
            ws.bubble_displayed_entry_id = None;
            ws.bubble_backdrop = None;
            drop_render_image(&mut ws.bubble_glass_image, None, cx);
            ws.bubble_anim_phase = BubbleAnimPhase::Idle;
            ws.preview_active = false;
            ws.preview_native_token = None;
            ws.preview_capture_excluded = false;
            ws.preview_window.take()
        });
        if let Some(handle) = stale {
            close_window_handle_safe(handle, cx);
        }
        return;
    }

    // Case 1: Bubble is not open yet
    if existing_preview.is_none() {
        if opening_preview {
            return;
        }
        if let Some((target_id, pb)) = target {
            let epoch = workspace.update(cx, |ws, _| {
                ws.bubble_transition_epoch = ws.bubble_transition_epoch.wrapping_add(1);
                ws.bubble_transition_epoch
            });
            open_bubble_window_now(workspace, target_id, pb, display_id, scale, epoch, cx);
        }
        return;
    }

    // Case 2: Bubble is already open — check whether entry or geometry changed
    let same_target = match (&target, &displayed_id, prev_bounds) {
        (Some((tid, pb)), Some(did), Some(old)) => {
            tid == did
                && (old.origin.x - pb.origin.x).abs() <= 1.0
                && (old.origin.y - pb.origin.y).abs() <= 1.0
                && (old.size.width - pb.size.width).abs() <= 1.0
                && (old.size.height - pb.size.height).abs() <= 1.0
        }
        _ => false,
    };
    if same_target && anim_phase != BubbleAnimPhase::Closing {
        return;
    }

    // Two-phase transition: animate current bubble closing (55ms), remove old window so desktop
    // behind the new position is 100% unobstructed, then pop open fresh Liquid Glass bubble!
    let epoch = workspace.update(cx, |ws, cx| {
        ws.bubble_transition_epoch = ws.bubble_transition_epoch.wrapping_add(1);
        ws.bubble_anim_phase = BubbleAnimPhase::Closing;
        cx.notify();
        ws.bubble_transition_epoch
    });

    let ws_task = workspace.clone();
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(55))
            .await;

        let should_reopen = cx.update(|cx| {
            let still_current = {
                let ws = ws_task.read(cx);
                ws.bubble_transition_epoch == epoch
            };
            if !still_current {
                return false;
            }
            let stale = ws_task.update(cx, |ws, cx| {
                ws.opening_preview = false;
                ws.preview_active = false;
                ws.preview_native_token = None;
                ws.preview_capture_excluded = false;
                ws.bubble_backdrop = None;
                drop_render_image(&mut ws.bubble_glass_image, None, cx);
                ws.bubble_bounds = None;
                ws.bubble_displayed_entry_id = None;
                ws.bubble_anim_phase = BubbleAnimPhase::Idle;
                ws.preview_window.take()
            });
            if let Some(handle) = stale {
                close_window_handle_safe(handle, cx);
            }
            let ws = ws_task.read(cx);
            ws.panel_window.is_some() && !ws.panel_dragging
        });

        if !should_reopen {
            return;
        }

        // Wait 1 DWM frame (~12ms) so the closed popup surface clears before fresh backdrop capture
        cx.background_executor()
            .timer(Duration::from_millis(12))
            .await;

        cx.update(|cx| {
            let (still_valid, next_target, disp_id, sc) = {
                let ws = ws_task.read(cx);
                let valid = ws.panel_window.is_some()
                    && !ws.panel_dragging
                    && ws.bubble_transition_epoch == epoch;
                let tgt = if valid {
                    compute_target_bubble_bounds(ws)
                } else {
                    None
                };
                (valid, tgt, ws.target_display_id, ws.target_scale)
            };
            if still_valid && let Some((tid, pb)) = next_target {
                open_bubble_window_now(ws_task.clone(), tid, pb, disp_id, sc, epoch, cx);
            }
        });
    })
    .detach();
}

/// Handles interactive dragging of the floating MainPanel window:
/// immediately dismisses any trailing preview bubble, suppresses blur-close while dragging,
/// re-slices real-time Liquid Glass at 60+ fps directly from `panel_monitor_backdrop` on every
/// movement (zero per-frame BitBlt, zero cloaking), and once dragging settles (~110ms), persists
/// `last_window_pos`, recomputes `preview_side`, and re-syncs the preview bubble cleanly.
pub fn handle_panel_window_moved(
    workspace: Entity<WorkspaceModel>,
    new_panel_origin: Point,
    new_scale: f32,
    panel_handle: AnyWindowHandle,
    cx: &mut App,
) {
    let drag_epoch = workspace.update(cx, |ws, cx| {
        if ws.panel_window != Some(panel_handle) || ws.opening_panel {
            return None;
        }
        let dx = (ws.panel_bounds.origin.x - new_panel_origin.x).abs();
        let dy = (ws.panel_bounds.origin.y - new_panel_origin.y).abs();
        let min_delta = if ws.panel_dragging { 0.25 } else { 1.5 };
        if dx <= min_delta && dy <= min_delta {
            return None;
        }

        ws.panel_bounds.origin = new_panel_origin;
        if new_scale.is_finite() && new_scale > 0.0 {
            ws.target_scale = new_scale;
        }
        ws.panel_dragging = true;
        ws.panel_drag_epoch = ws.panel_drag_epoch.wrapping_add(1);
        let epoch = ws.panel_drag_epoch;

        // Close trailing preview bubble immediately while panel is in motion
        ws.opening_preview = false;
        ws.preview_active = false;
        ws.preview_native_token = None;
        ws.preview_capture_excluded = false;
        ws.bubble_bounds = None;
        ws.bubble_displayed_entry_id = None;
        ws.bubble_backdrop = None;
        drop_render_image(&mut ws.bubble_glass_image, None, cx);
        ws.bubble_anim_phase = BubbleAnimPhase::Idle;
        ws.bubble_transition_epoch = ws.bubble_transition_epoch.wrapping_add(1);
        if let Some(stale_preview) = ws.preview_window.take() {
            close_window_handle_safe(stale_preview, cx);
        }

        // Recompute real-time adaptive contrast + Liquid Glass immediately on every move (<1.2ms!)
        if ws.settings.glass.engine != GlassEngine::Solid {
            let win_rect = inflate_for_shadow(ws.panel_bounds);
            if ws.panel_capture_excluded
                && let Some(token) = ws.panel_native_token
                && let Some(live_raw) = capture_window_backdrop_downsampled(token, 320)
            {
                let luma = measure_average_luminance(&live_raw);
                ws.resolved_dark = resolve_adaptive_panel_dark(
                    ws.settings.theme,
                    Some(luma),
                    ws.resolved_dark,
                    Some(ws.resolved_dark),
                );
                let next_img = synthesize_live_window_glass(
                    live_raw,
                    win_rect.size.width,
                    win_rect.size.height,
                    RADIUS_PANEL,
                    GLASS_SHADOW_PAD,
                    ws.resolved_dark,
                    &ws.settings.glass,
                    RealtimeGlassProfile::FloatingPanel,
                );
                replace_render_image(&mut ws.panel_glass_image, next_img, None, cx);
                cx.notify();
            } else if let Some(ref monitor_bg) = ws.panel_monitor_backdrop {
                let luma = monitor_bg.measure_region_luminance(ws.panel_bounds);
                ws.resolved_dark = resolve_adaptive_panel_dark(
                    ws.settings.theme,
                    Some(luma),
                    ws.resolved_dark,
                    Some(ws.resolved_dark),
                );
                let next_img = synthesize_realtime_window_glass(
                    monitor_bg,
                    win_rect,
                    RADIUS_PANEL,
                    GLASS_SHADOW_PAD,
                    ws.resolved_dark,
                    &ws.settings.glass,
                    RealtimeGlassProfile::FloatingPanel,
                );
                replace_render_image(&mut ws.panel_glass_image, next_img, None, cx);
                cx.notify();
            }
        }

        Some(epoch)
    });

    let Some(expected_epoch) = drag_epoch else {
        return;
    };

    let ws_settle = workspace.clone();
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(110))
            .await;

        cx.update(|cx| {
            let still_current = {
                let ws = ws_settle.read(cx);
                ws.panel_window == Some(panel_handle) && ws.panel_drag_epoch == expected_epoch
            };
            if !still_current {
                return;
            }

            ws_settle.update(cx, |ws, cx| {
                ws.panel_dragging = false;
                ws.settings.last_window_pos =
                    Some((ws.panel_bounds.origin.x, ws.panel_bounds.origin.y));
                let _ = ws.service.update_settings(ws.settings.clone(), false);
                let displays = ws.service.platform().current_displays();
                let probe = compute_preview_bounds(
                    ws.panel_bounds,
                    100.0,
                    ws.settings.preview_width,
                    220.0,
                    ws.settings.preview_mode,
                    &displays,
                );
                ws.preview_side = probe.side;
                cx.notify();
            });

            schedule_preview_bubble_sync(ws_settle.clone(), cx);
        });
    })
    .detach();
}

pub fn open_or_toggle_panel(
    workspace: Entity<WorkspaceModel>,
    forced_category: Option<CategoryFilter>,
    cx: &mut App,
) {
    let (is_open, is_opening) = {
        let ws = workspace.read(cx);
        (ws.panel_window.is_some(), ws.opening_panel)
    };
    if is_opening {
        return;
    }

    // If panel is already open, close it cleanly and restore original target focus (D01)
    if is_open && forced_category.is_none() {
        let trim_gen = workspace.update(cx, |ws, cx| {
            close_panel_and_preview(ws, true, cx);
            ws.bump_idle_trim_generation()
        });
        spawn_idle_memory_trim(workspace, trim_gen, cx);
        return;
    }

    // D03: Capture target app context, caret/cursor, and clean desktop backdrop BEFORE opening!
    let (panel_bounds, win_bounds, target_display_id, target_scale, glass_cfg) =
        workspace.update(cx, |ws, cx| {
            let platform = ws.service.platform();
            ws.target_context = platform.capture_target_context();
            let displays = platform.current_displays();
            let (caret, cursor) = platform.caret_or_cursor_anchor();

            // Reset session filters on reopen (07-product.md)
            ws.search_query.clear();
            ws.source_filter = SourceFilter::All;
            ws.translation.reset_for_panel_open();
            ws.large_preview = false;
            ws.panel_dragging = false;
            ws.last_open_instant = Some(Instant::now());

            if let Some(cat) = forced_category {
                ws.category = cat;
            } else if ws.settings.remember_last_category
                && let Some(last_id) = ws.settings.last_category_id.clone()
            {
                ws.category = SystemCategory::from_id(&last_id)
                    .map(CategoryFilter::System)
                    .unwrap_or(CategoryFilter::Custom(last_id));
            } else {
                ws.category = CategoryFilter::System(SystemCategory::All);
            }

            ws.reload_data(false);

            let target_disp = resolve_display_for_panel(
                ws.settings.placement,
                caret,
                cursor,
                ws.settings.last_window_pos,
                &displays,
            );
            let display_id = display_id_from_work_area(&target_disp.id).map(DisplayId::new);
            let scale = target_disp.scale_factor;

            let panel_rect = compute_panel_bounds(
                ws.settings.placement,
                effective_panel_size(&ws.settings),
                caret,
                cursor,
                ws.settings.last_window_pos,
                &displays,
            );
            ws.panel_bounds = panel_rect;
            ws.panel_open_anchor =
                compute_open_anchor(ws.settings.placement, caret, cursor, panel_rect);
            ws.target_display_id = display_id;
            ws.target_scale = scale;

            let preview_probe = compute_preview_bounds(
                panel_rect,
                100.0,
                ws.settings.preview_width,
                220.0,
                ws.settings.preview_mode,
                &displays,
            );
            ws.preview_side = preview_probe.side;
            ws.opening_panel = !is_open;

            let win_rect = inflate_for_shadow(panel_rect);
            if !is_open && ws.settings.glass.engine != GlassEngine::Solid {
                ws.panel_monitor_backdrop = if cfg!(target_os = "windows") {
                    build_monitor_glass_backdrop(target_disp.work_area, scale)
                } else {
                    None
                };
                ws.panel_backdrop = if ws.panel_monitor_backdrop.is_some() {
                    None
                } else {
                    capture_screen_region_rgba(win_rect, scale)
                };
                ws.resolved_dark = resolve_adaptive_panel_dark(
                    ws.settings.theme,
                    ws.panel_backdrop_luminance(),
                    ws.resolved_dark,
                    None,
                );
                ws.rebuild_panel_glass_image();
            } else if !is_open {
                ws.panel_monitor_backdrop = None;
                ws.panel_backdrop = None;
                drop_render_image(&mut ws.panel_glass_image, None, cx);
            }

            (panel_rect, win_rect, display_id, scale, ws.settings.glass)
        });

    if is_open {
        schedule_preview_bubble_sync(workspace, cx);
        return;
    }

    let bounds = Bounds::new(
        GpuiPoint::new(px(win_bounds.origin.x), px(win_bounds.origin.y)),
        GpuiSize::new(px(win_bounds.size.width), px(win_bounds.size.height)),
    );

    let ws_main = workspace.clone();
    let defer_show = cfg!(target_os = "windows");

    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id: target_display_id,
            titlebar: None,
            focus: !defer_show,
            show: !defer_show,
            kind: WindowKind::PopUp,
            is_movable: true,
            is_resizable: false,
            is_minimizable: false,
            window_background: floating_window_background(glass_cfg.engine),
            ..Default::default()
        },
        move |window, cx| {
            let mut activated_sync = false;
            let mut panel_token = None;
            let mut panel_excluded = false;
            if let Ok(raw) = raw_window_handle::HasWindowHandle::window_handle(window) {
                let raw_handle = raw.as_raw();
                panel_excluded = configure_floating_window(raw_handle, false, &glass_cfg);
                position_floating_window(raw_handle, win_bounds, target_scale);
                // Sync GPUI's `viewport_size` immediately so Frame 1 renders at exact `win_bounds`
                // instead of Windows `CW_USEDEFAULT`.
                window.bounds_changed(cx);
                panel_token = native_window_token(raw_handle);
                if defer_show {
                    prepare_cloaked_floating_window(raw_handle);
                } else {
                    activated_sync = force_activate_floating_window(raw_handle);
                }
            }
            if !defer_show && !activated_sync {
                window.activate_window();
            }
            let appearance = window.appearance();
            let handle = window.window_handle();
            let active_now = if defer_show {
                true
            } else {
                activated_sync || window.is_window_active()
            };
            ws_main.update(cx, |ws, _| {
                ws.opening_panel = defer_show;
                ws.panel_window = Some(handle);
                ws.sync_window_open_flag();
                ws.panel_native_token = panel_token;
                ws.panel_capture_excluded = panel_excluded;
                ws.panel_active = active_now;
                ws.panel_bounds = panel_bounds;
                if !defer_show {
                    ws.panel_revealed_epoch = ws.panel_revealed_epoch.wrapping_add(1);
                }
                ws.sync_resolved_appearance(appearance);
            });
            if defer_show {
                let ws_reveal = ws_main.clone();
                window.refresh();
                // Frame 1 (still cloaked): clear `opening_panel` and bump `panel_revealed_epoch`
                // so the anchor-origin bloom mounts and paints its initial `delta = 0.0` frame
                // while still invisible; then Frame 2 uncloaks directly into the smooth bloom!
                window.on_next_frame(move |window, cx| {
                    if ws_reveal.read(cx).panel_window != Some(handle) {
                        return;
                    }
                    window.bounds_changed(cx);
                    ws_reveal.update(cx, |ws, cx| {
                        ws.opening_panel = false;
                        ws.last_open_instant = Some(Instant::now());
                        ws.panel_revealed_epoch = ws.panel_revealed_epoch.wrapping_add(1);
                        cx.notify();
                    });
                    let ws_uncloak = ws_reveal.clone();
                    window.on_next_frame(move |window, cx| {
                        if ws_uncloak.read(cx).panel_window != Some(handle) {
                            return;
                        }
                        window.bounds_changed(cx);
                        let mut revealed_active = false;
                        if let Ok(raw) = raw_window_handle::HasWindowHandle::window_handle(window) {
                            revealed_active = reveal_floating_window(raw.as_raw(), true);
                        }
                        let active_after = revealed_active || window.is_window_active();
                        ws_uncloak.update(cx, |ws, _| {
                            ws.panel_active = active_after;
                            ws.last_open_instant = Some(Instant::now());
                        });
                        schedule_preview_bubble_sync(ws_uncloak, cx);
                    });
                });
            } else {
                schedule_preview_bubble_sync(ws_main.clone(), cx);
            }
            cx.new(|cx| MainPanelView::new(ws_main.clone(), window, cx))
        },
    )
    .detach_and_log_err(cx);

    if !defer_show {
        cx.activate(true);
    }
}

/// P08 / D15 / D17 Dual-Window Focus Coordination:
/// Schedules a short grace check when either MainPanel or PreviewBubble deactivates.
/// Never discards a blur event that arrives during the open settle window — instead waits until
/// the settle window elapses and verifies OS-authoritative foreground ownership (`panel`/`preview`).
pub fn schedule_dual_window_blur_check(workspace: Entity<WorkspaceModel>, cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(65))
            .await;

        let remaining_grace = cx.update(|cx| {
            let ws = workspace.read(cx);
            ws.last_open_instant.and_then(|t| {
                Duration::from_millis(160)
                    .checked_sub(t.elapsed())
                    .map(|rem| rem + Duration::from_millis(25))
            })
        });
        if let Some(wait) = remaining_grace {
            cx.background_executor().timer(wait).await;
        }

        cx.update(|cx| {
            let should_close = {
                let ws = workspace.read(cx);
                if ws.panel_window.is_none()
                    || ws.settings.pinned_window
                    || ws.opening_panel
                    || ws.panel_dragging
                {
                    false
                } else {
                    let tokens = ws.floating_window_tokens();
                    if !tokens.is_empty() {
                        !is_any_floating_window_foreground(&tokens)
                    } else {
                        !ws.panel_active && !ws.preview_active
                    }
                }
            };
            if should_close {
                let trim_gen = workspace.update(cx, |ws, cx| {
                    close_panel_and_preview(ws, false, cx);
                    ws.bump_idle_trim_generation()
                });
                spawn_idle_memory_trim(workspace.clone(), trim_gen, cx);
            }
        });
    })
    .detach();
}

pub fn open_settings_window(workspace: Entity<WorkspaceModel>, cx: &mut App) {
    if let Some(existing) = workspace.read(cx).settings_window {
        let ok = existing.update(cx, |_, window, _| {
            window.activate_window();
        });
        if ok.is_ok() {
            cx.activate(true);
            return;
        }
    }

    let shadow_pad = if cfg!(target_os = "windows") {
        GLASS_SHADOW_PAD * 2.0
    } else {
        0.0
    };
    let bounds = Bounds::centered(
        None,
        gpui::size(px(840.0 + shadow_pad), px(600.0 + shadow_pad)),
        cx,
    );
    let center_pt = Point {
        x: bounds.center().x.as_f32(),
        y: bounds.center().y.as_f32(),
    };
    let ws_clone = workspace.clone();
    let (title, is_glass, theme_mode, allow_screen_capture, initial_luma) =
        workspace.update(cx, |ws, _| {
            let win_rect = Rect::new(
                bounds.origin.x.as_f32(),
                bounds.origin.y.as_f32(),
                bounds.size.width.as_f32(),
                bounds.size.height.as_f32(),
            );
            if cfg!(target_os = "windows") {
                let displays = ws.service.platform().current_displays();
                let target_disp = displays
                    .iter()
                    .find(|d| d.work_area.contains_point(center_pt))
                    .or_else(|| displays.iter().find(|d| d.is_primary))
                    .or_else(|| displays.first());
                ws.settings_monitor_backdrop = target_disp
                    .and_then(|d| build_monitor_glass_backdrop(d.work_area, d.scale_factor));
            } else {
                ws.settings_monitor_backdrop = None;
            }
            let luma = ws
                .settings_monitor_backdrop
                .as_ref()
                .map(|m| m.measure_region_luminance(win_rect));
            ws.custom_categories = ws.service.list_custom_categories().unwrap_or_default();
            (
                t(ws.locale, TextKey::SettingsTitle),
                ws.settings.glass.engine != GlassEngine::Solid,
                ws.settings.theme,
                ws.settings.glass.allow_screen_capture,
                luma,
            )
        });
    let window_background = settings_window_background(is_glass);

    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: (!cfg!(target_os = "windows"))
                .then(|| GpuiSize::new(px(720.0), px(520.0))),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(title.into()),
                appears_transparent: true,
                traffic_light_position: Some(GpuiPoint::new(px(16.0), px(15.0))),
            }),
            focus: true,
            show: true,
            kind: WindowKind::Normal,
            is_movable: true,
            is_resizable: !cfg!(target_os = "windows"),
            is_minimizable: true,
            window_background,
            ..Default::default()
        },
        move |window, cx| {
            let os_dark = ThemeTokens::is_dark_mode(theme_mode, window.appearance());
            let is_dark = if is_glass {
                resolve_adaptive_panel_dark(theme_mode, initial_luma, os_dark, None)
            } else {
                os_dark
            };
            window.set_background_appearance(settings_window_background(is_glass));
            let mut settings_token = None;
            let mut settings_excluded = false;
            if let Ok(raw) = raw_window_handle::HasWindowHandle::window_handle(window) {
                let raw_handle = raw.as_raw();
                settings_excluded =
                    configure_settings_window(raw_handle, is_glass, is_dark, allow_screen_capture);
                settings_token = native_window_token(raw_handle);
            }
            #[cfg(target_os = "windows")]
            window.bounds_changed(cx);
            let handle = window.window_handle();
            ws_clone.update(cx, |ws, _| {
                ws.settings_window = Some(handle);
                ws.sync_window_open_flag();
                ws.settings_native_token = settings_token;
                ws.settings_capture_excluded = settings_excluded;
            });
            cx.new(|cx| SettingsWindowView::new(ws_clone.clone(), window, cx))
        },
    )
    .detach_and_log_err(cx);
    cx.activate(true);
}

/// Unified cleanup path invoked whenever the Settings window closes.
pub fn cleanup_settings_window_closed(
    workspace: &Entity<WorkspaceModel>,
    restore_hotkeys: bool,
    cx: &mut App,
) {
    let trim_gen = workspace.update(cx, |ws, _| {
        if restore_hotkeys {
            ws.resume_global_hotkeys();
        }
        ws.settings_window = None;
        ws.settings_native_token = None;
        ws.settings_capture_excluded = false;
        ws.settings_monitor_backdrop = None;
        ws.sync_window_open_flag();
        if !ws.has_any_window_open() {
            ws.custom_categories.clear();
            ws.custom_categories.shrink_to_fit();
            ws.service.release_idle_memory();
        }
        ws.bump_idle_trim_generation()
    });
    spawn_idle_memory_trim(workspace.clone(), trim_gen, cx);
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use snipark_domain::{
        ContentKind, Entry, EntryId, ImageAttachment, PlacementSide, PreviewDisplayMode,
        Representation,
    };

    use super::*;

    fn sample_entry(kind: ContentKind, char_count: usize, line_count: usize) -> Entry {
        let now = Utc::now();
        Entry {
            id: EntryId::new(),
            kind,
            payload_hash: "h".into(),
            summary: "summary".into(),
            char_count,
            line_count,
            byte_size: char_count as u64,
            pinned: false,
            favorited: false,
            locked: false,
            is_sensitive: false,
            content_version: 1,
            created_at: now,
            last_copied_at: now,
            representations: Vec::new(),
            occurrences: Vec::new(),
            category_ids: Vec::new(),
        }
    }

    fn sample_image_entry(width: u32, height: u32) -> Entry {
        let mut entry = sample_entry(ContentKind::Image, 0, 0);
        entry
            .representations
            .push(Representation::image_ref(ImageAttachment {
                attachment_id: "att_1".into(),
                rel_path: "nonexistent.png".into(),
                sha256: "abc".into(),
                byte_size: 4096,
                width,
                height,
                mime: "image/png".into(),
            }));
        entry
    }

    #[test]
    fn hides_bubble_for_short_plain_text_but_shows_for_rich_html_or_multiline() {
        let short = sample_entry(ContentKind::Text, 12, 1);
        assert!(!should_show_floating_bubble(
            PreviewDisplayMode::FloatingBubble,
            PlacementSide::Right,
            Some(&short),
            &TranslationViewState::Idle,
            false,
        ));
        assert!(should_show_floating_bubble(
            PreviewDisplayMode::FloatingBubble,
            PlacementSide::Right,
            Some(&short),
            &TranslationViewState::Idle,
            true,
        ));

        let mut short_rich = sample_entry(ContentKind::Text, 14, 1);
        short_rich
            .representations
            .push(Representation::html("<b>Bold</b>".to_string()));
        assert!(should_show_floating_bubble(
            PreviewDisplayMode::FloatingBubble,
            PlacementSide::Right,
            Some(&short_rich),
            &TranslationViewState::Idle,
            false,
        ));
    }

    #[test]
    fn fits_image_bubble_tightly_to_aspect_ratio_without_giant_empty_box() {
        let strip = sample_image_entry(799, 35);
        let screenshot = sample_image_entry(798, 572);
        let tmp = Path::new("/tmp");

        let strip_sz =
            compute_adaptive_bubble_size(&strip, &TranslationViewState::Idle, false, 328.0, tmp);
        let shot_sz = compute_adaptive_bubble_size(
            &screenshot,
            &TranslationViewState::Idle,
            false,
            328.0,
            tmp,
        );

        assert!(
            strip_sz.height <= 48.0,
            "799x35 strip should stay a compact capsule, got {:?}",
            strip_sz
        );
        assert!(
            shot_sz.height >= 210.0 && shot_sz.height <= 256.0,
            "798x572 screenshot should preserve aspect ratio tightly, got {:?}",
            shot_sz
        );
    }

    #[test]
    fn scales_text_and_code_bubble_heights_compactly_without_chrome_bloat() {
        let short_code = sample_entry(ContentKind::Code, 30, 2);
        let long_text = sample_entry(ContentKind::Text, 180, 6);
        let tmp = Path::new("/tmp");

        let short_sz = compute_adaptive_bubble_size(
            &short_code,
            &TranslationViewState::Idle,
            false,
            328.0,
            tmp,
        );
        let long_sz = compute_adaptive_bubble_size(
            &long_text,
            &TranslationViewState::Idle,
            false,
            328.0,
            tmp,
        );
        assert!(short_sz.height < long_sz.height);
        assert!((60.0..=110.0).contains(&short_sz.height));
        assert!((140.0..=296.0).contains(&long_sz.height));
    }

    #[test]
    fn effective_panel_size_expands_horizontally_for_embedded_preview() {
        let mut settings = AppSettings {
            preview_mode: PreviewDisplayMode::FloatingBubble,
            ..AppSettings::default()
        };
        let floating_sz = effective_panel_size(&settings);
        assert!((floating_sz.width - settings.panel_width).abs() < 0.01);
        assert!((floating_sz.height - settings.panel_height).abs() < 0.01);

        settings.preview_mode = PreviewDisplayMode::Disabled;
        let disabled_sz = effective_panel_size(&settings);
        assert!((disabled_sz.width - settings.panel_width).abs() < 0.01);

        settings.preview_mode = PreviewDisplayMode::Embedded;
        let embedded_sz = effective_panel_size(&settings);
        assert!(
            embedded_sz.width > floating_sz.width + 200.0,
            "embedded horizontal preview should expand panel width, got {:?}",
            embedded_sz
        );
        assert!((embedded_sz.height - floating_sz.height).abs() < 0.01);
    }

    #[test]
    fn compute_open_anchor_tracks_caret_mouse_and_centers_fixed_modes() {
        let panel = Rect::new(200.0, 100.0, 500.0, 400.0);
        let caret = Rect::new(250.0, 140.0, 2.0, 20.0); // center (251, 150) -> (0.102, 0.125)
        let cursor = Point { x: 650.0, y: 460.0 }; // -> (0.9, 0.9)

        let (ax, ay) = compute_open_anchor(
            PanelPlacementMode::CaretFirst,
            Some(caret),
            Some(cursor),
            panel,
        );
        assert!((ax - 0.102).abs() < 0.01);
        assert!((ay - 0.125).abs() < 0.01);

        // CaretFirst falls back to cursor when caret is absent
        let (mx, my) =
            compute_open_anchor(PanelPlacementMode::CaretFirst, None, Some(cursor), panel);
        assert!((mx - 0.9).abs() < 0.01);
        assert!((my - 0.9).abs() < 0.01);

        // MouseCursor always tracks cursor even if caret exists
        let (cx, cy) = compute_open_anchor(
            PanelPlacementMode::MouseCursor,
            Some(caret),
            Some(cursor),
            panel,
        );
        assert!((cx - 0.9).abs() < 0.01);
        assert!((cy - 0.9).abs() < 0.01);

        // ScreenCenter, RememberLast, and Fixed bloom symmetrically from center
        for mode in [
            PanelPlacementMode::ScreenCenter,
            PanelPlacementMode::RememberLast,
            PanelPlacementMode::Fixed { x: 100.0, y: 100.0 },
        ] {
            let (fx, fy) = compute_open_anchor(mode, Some(caret), Some(cursor), panel);
            assert!((fx - 0.5).abs() < 0.001);
            assert!((fy - 0.5).abs() < 0.001);
        }
    }

    #[test]
    fn settings_window_background_matches_platform_glass_contract() {
        #[cfg(target_os = "windows")]
        {
            assert!(matches!(
                settings_window_background(false),
                WindowBackgroundAppearance::Transparent
            ));
            assert!(matches!(
                settings_window_background(true),
                WindowBackgroundAppearance::Transparent
            ));
        }
        #[cfg(target_os = "macos")]
        {
            assert!(matches!(
                settings_window_background(false),
                WindowBackgroundAppearance::Opaque
            ));
            let expected = if snipark_platform::has_native_liquid_glass() {
                WindowBackgroundAppearance::Transparent
            } else {
                WindowBackgroundAppearance::Blurred
            };
            assert_eq!(settings_window_background(true), expected);
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            assert!(matches!(
                settings_window_background(false),
                WindowBackgroundAppearance::Opaque
            ));
            assert!(matches!(
                settings_window_background(true),
                WindowBackgroundAppearance::Blurred
            ));
        }
    }

    #[test]
    fn keystroke_to_chord_restores_windows_shifted_symbols() {
        let shifted_bang = Keystroke {
            modifiers: gpui::Modifiers {
                control: true,
                ..Default::default()
            },
            key: "!".into(),
            key_char: Some("!".into()),
        };
        let chord = keystroke_to_chord(&shifted_bang);
        assert!(chord.modifiers.ctrl);
        assert!(chord.modifiers.shift);
        assert_eq!(chord.key, "1");

        let fn_key = Keystroke {
            modifiers: gpui::Modifiers {
                alt: true,
                ..Default::default()
            },
            key: "f12".into(),
            key_char: None,
        };
        let chord = keystroke_to_chord(&fn_key);
        assert!(chord.modifiers.alt);
        assert!(!chord.modifiers.shift);
        assert_eq!(chord.key, "F12");
    }

    #[test]
    fn event_wake_delivers_pending_notification_without_busy_wait() {
        let wake = EventWake::new();
        let notify = wake.notifier();
        notify();
        let mut fut = std::pin::pin!(wake.notified());
        let waker = std::task::Waker::noop();
        let mut tcx = std::task::Context::from_waker(waker);
        assert!(matches!(fut.as_mut().poll(&mut tcx), Poll::Ready(())));
        assert!(matches!(fut.as_mut().poll(&mut tcx), Poll::Pending));
    }

    #[test]
    fn adaptive_panel_dark_polarity_respects_backdrop_luminance_and_hysteresis() {
        use snipark_domain::ThemeMode;

        // Dark IDE backdrop under OS Light mode flips panel to Dark (crisp white text)
        assert!(resolve_adaptive_panel_dark(
            ThemeMode::System,
            Some(0.09),
            false,
            None
        ));
        // Bright document backdrop under OS Dark mode flips panel to Light (crisp dark ink)
        assert!(!resolve_adaptive_panel_dark(
            ThemeMode::System,
            Some(0.91),
            true,
            None
        ));
        // Mid-grey backdrop falls back to OS appearance
        assert!(!resolve_adaptive_panel_dark(
            ThemeMode::System,
            Some(0.50),
            false,
            None
        ));
        assert!(resolve_adaptive_panel_dark(
            ThemeMode::System,
            Some(0.50),
            true,
            None
        ));
        // No backdrop falls back to OS appearance
        assert!(!resolve_adaptive_panel_dark(
            ThemeMode::System,
            None,
            false,
            None
        ));
        assert!(resolve_adaptive_panel_dark(
            ThemeMode::System,
            None,
            true,
            None
        ));

        // Drag hysteresis holds dark until > 0.54, holds light until < 0.40
        assert!(resolve_adaptive_panel_dark(
            ThemeMode::System,
            Some(0.48),
            false,
            Some(true)
        ));
        assert!(!resolve_adaptive_panel_dark(
            ThemeMode::System,
            Some(0.75),
            false,
            Some(true)
        ));
        assert!(!resolve_adaptive_panel_dark(
            ThemeMode::System,
            Some(0.45),
            true,
            Some(false)
        ));
        assert!(resolve_adaptive_panel_dark(
            ThemeMode::System,
            Some(0.22),
            false,
            Some(false)
        ));

        // Explicit Light / Dark overrides backdrop luminance unconditionally
        assert!(!resolve_adaptive_panel_dark(
            ThemeMode::Light,
            Some(0.05),
            true,
            Some(true)
        ));
        assert!(resolve_adaptive_panel_dark(
            ThemeMode::Dark,
            Some(0.96),
            false,
            Some(false)
        ));
    }
}
