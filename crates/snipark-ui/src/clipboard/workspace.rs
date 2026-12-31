use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::Utc;
use gpui::{
    AnyWindowHandle, App, Bounds, Context, DisplayId, Entity, Point as GpuiPoint, RenderImage,
    Size as GpuiSize, Task, Window, WindowAppearance, WindowBounds, WindowKind, WindowOptions,
    prelude::*, px,
};
use snipark_application::{
    AppError, ClipboardService, PasteResult, TargetWindowContext, TranslationSession,
    TranslationViewState, compute_panel_bounds, compute_preview_bounds, find_display_for_point,
};
use snipark_domain::{
    AppSettings, BindingScope, Category, CategoryFilter, CommandId, ContentKind, DomainError,
    Entry, EntryId, GlassEngine, KeybindingProfile, Modifiers, PlacementSide, Point,
    PreviewDisplayMode, Rect, ResolvedLocale, Size, SourceFilter, SystemCategory, TextTransform,
    TransformError, TranslationProvider, TranslationTargetLanguage, apply_text_transform,
    current_platform_tag, is_function_key, parse_color, parse_structured_json,
    preview_unix_timestamp_hint,
};
use snipark_i18n::{TextKey, resolve_locale, t, t_args};
use snipark_platform::{
    BackdropRgba, capture_screen_region_rgba, capture_window_backdrop_downsampled,
    configure_floating_window, display_id_from_work_area, has_accessibility_permission,
    is_any_floating_window_foreground, is_macos, is_windows, native_window_token,
    position_floating_window, prefers_reduced_motion, prepare_cloaked_floating_window,
    reveal_floating_window, uses_custom_glass_backdrop,
};
use snipark_storage::{EntryQuery, FrequentPhrase, SourceFacet, StorageError};

use crate::clipboard::panel_view::MainPanelView;
use crate::clipboard::preview_view::PreviewBubbleView;
use crate::shared::config_store::SettingsTab;
use crate::shared::event_wake::{EventWake, ToastNotice};
use crate::shared::liquid_glass::{
    GLASS_SHADOW_PAD, MonitorGlassBackdrop, RealtimeGlassProfile, WindowGlassSpec,
    build_monitor_glass_backdrop, measure_average_luminance, motion_duration_ms,
    synthesize_liquid_glass_image, synthesize_live_window_glass, synthesize_realtime_window_glass,
};
use crate::shared::sync_store::SyncFlagKind;
use crate::shared::theme::{RADIUS_BUBBLE, RADIUS_PANEL, ThemeTokens};
use crate::shared::translation::check_translation_preflight;
use crate::shared::ui_kit::{
    drop_render_image, floating_window_background, raw_window_handle_of, replace_render_image,
    resolve_adaptive_dark,
};

const INLINE_SHORT_TEXT_THRESHOLD_CHARS: usize = 44;

pub type EntryHostCallback = Rc<dyn Fn(EntryId, &mut App)>;
pub type EntryFlagHostCallback = Rc<dyn Fn(EntryId, SyncFlagKind, bool, &mut App)>;
pub type CategoryHostCallback = Rc<dyn Fn(Category, &mut App)>;
pub type EntryCategoryHostCallback = Rc<dyn Fn(EntryId, String, bool, &mut App)>;
pub type StringHostCallback = Rc<dyn Fn(String, &mut App)>;
pub type UnitHostCallback = Rc<dyn Fn(&mut App)>;
pub type StartScreenshotHostCallback = Rc<dyn Fn(Option<&mut Window>, &mut App)>;
pub type OpenOcrWindowHostCallback = Rc<dyn Fn(EntryId, String, Option<&mut Window>, &mut App)>;
pub type OpenSettingsHostCallback = Rc<dyn Fn(Option<SettingsTab>, &mut App)>;
pub type PersistSettingsCallback = Rc<dyn Fn(AppSettings, bool, &mut App)>;

/// Narrow upward callbacks emitted by Clipboard UI when the user requests an external action
/// (e.g. Open Settings, Persist Settings, Pin image, Re-annotate image, Run OCR, Start Screenshot, Sync).
/// Implemented strictly by `app_controller.rs` so `clipboard/` NEVER imports `capture/` or `settings/`.
#[derive(Clone, Default)]
pub struct ClipboardHostCallbacks {
    pub on_open_settings: Option<OpenSettingsHostCallback>,
    pub on_persist_settings: Option<PersistSettingsCallback>,
    pub on_refresh_config: Option<UnitHostCallback>,
    pub on_pin_image_entry: Option<EntryHostCallback>,
    pub on_reannotate_image_entry: Option<EntryHostCallback>,
    pub on_run_ocr_entry: Option<EntryHostCallback>,
    pub on_open_ocr_window_entry: Option<OpenOcrWindowHostCallback>,
    pub on_start_screenshot: Option<StartScreenshotHostCallback>,
    pub on_entry_flag_changed: Option<EntryFlagHostCallback>,
    pub on_category_upserted: Option<CategoryHostCallback>,
    pub on_entry_category_changed: Option<EntryCategoryHostCallback>,
    pub on_delete_entry_global: Option<EntryHostCallback>,
    pub on_send_file_to_peer: Option<EntryHostCallback>,
    pub on_download_pending_attachment: Option<StringHostCallback>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BubbleAnimPhase {
    Idle,
    Closing,
    Opening,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JsonPreviewMode {
    #[default]
    Pretty,
    Folded,
    Raw,
}

pub fn text_transform_label_key(tf: TextTransform) -> TextKey {
    match tf {
        TextTransform::TrimWhitespace => TextKey::TransformTrimWhitespace,
        TextTransform::StripNewlines => TextKey::TransformStripNewlines,
        TextTransform::DedupeLines => TextKey::TransformDedupeLines,
        TextTransform::UpperCase => TextKey::TransformUpperCase,
        TextTransform::LowerCase => TextKey::TransformLowerCase,
        TextTransform::TitleCase => TextKey::TransformTitleCase,
        TextTransform::JsonPretty => TextKey::TransformJsonPretty,
        TextTransform::JsonMinify => TextKey::TransformJsonMinify,
        TextTransform::UrlEncode => TextKey::TransformUrlEncode,
        TextTransform::UrlDecode => TextKey::TransformUrlDecode,
        TextTransform::TimestampToDate => TextKey::TransformTimestampToDate,
        TextTransform::DateToTimestamp => TextKey::TransformDateToTimestamp,
    }
}

/// Shared reactive state observed by MainPanelView and PreviewBubbleView.
pub struct WorkspaceModel {
    pub service: Arc<ClipboardService>,
    pub data_dir: PathBuf,
    pub settings: AppSettings,
    pub locale: ResolvedLocale,
    pub keybindings: KeybindingProfile,

    pub category: CategoryFilter,
    pub source_filter: SourceFilter,
    pub device_filter: Option<String>,
    pub local_device_id: Option<String>,
    pub search_query: String,
    pub search_literal_mode: bool,
    pub entries: Vec<Entry>,
    pub custom_categories: Vec<Category>,
    pub source_facets: Vec<SourceFacet>,
    pub known_devices: Vec<(String, String)>,
    pub frequent_phrases: Vec<FrequentPhrase>,

    pub selected_entry_id: Option<EntryId>,
    pub selected_index: usize,
    pub large_preview: bool,
    pub json_preview_mode: JsonPreviewMode,
    pub force_load_large_image_id: Option<EntryId>,

    pub target_context: Option<TargetWindowContext>,
    pub translation: TranslationSession,
    pub translation_cancel: Option<Arc<AtomicBool>>,
    pub translation_task: Option<Task<()>>,
    pub toast: Option<ToastNotice>,

    // Dual-window coordination (P08 / Q05 / D13 / D14 / D15 / D17)
    pub panel_window: Option<AnyWindowHandle>,
    pub preview_window: Option<AnyWindowHandle>,
    pub panel_native_token: Option<usize>,
    pub preview_native_token: Option<usize>,
    pub panel_capture_excluded: bool,
    pub preview_capture_excluded: bool,
    pub opening_panel: bool,
    pub opening_preview: bool,
    pub pending_preview_resync: bool,
    pub panel_bounds: Rect,
    pub panel_scroll_top: f32,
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
    pub panel_glass_image: Option<Arc<RenderImage>>,
    pub bubble_backdrop: Option<BackdropRgba>,
    pub bubble_glass_image: Option<Arc<RenderImage>>,

    // Two-phase debounced Bubble Close -> Open transition state
    pub bubble_anim_phase: BubbleAnimPhase,
    pub bubble_sync_epoch: u64,
    pub bubble_open_anim_epoch: u64,
    pub bubble_close_anim_epoch: u64,
    pub bubble_displayed_entry_id: Option<EntryId>,
    pub bubble_displayed_content_version: u64,

    // Idle event-pump coordination flags (shared with AppConfigStore via app_controller.rs)
    pub event_wake: Option<EventWake>,
    pub any_window_open: Arc<AtomicBool>,
    pub settings_window_open: Arc<AtomicBool>,
    pub capture_windows_open: Arc<AtomicBool>,
    pub tray_dirty: Arc<AtomicBool>,
    pub host_callbacks: ClipboardHostCallbacks,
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
            device_filter: None,
            local_device_id: None,
            search_query: String::new(),
            search_literal_mode: false,
            entries: Vec::new(),
            custom_categories: Vec::new(),
            source_facets: Vec::new(),
            known_devices: Vec::new(),
            frequent_phrases: Vec::new(),
            selected_entry_id: None,
            selected_index: 0,
            large_preview: false,
            json_preview_mode: JsonPreviewMode::Pretty,
            force_load_large_image_id: None,
            target_context: None,
            translation: TranslationSession::new_open(),
            translation_cancel: None,
            translation_task: None,
            toast: None,
            panel_window: None,
            preview_window: None,
            panel_native_token: None,
            preview_native_token: None,
            panel_capture_excluded: false,
            preview_capture_excluded: false,
            opening_panel: false,
            opening_preview: false,
            pending_preview_resync: false,
            panel_bounds: Rect::new(120.0, 120.0, 480.0, 440.0),
            panel_scroll_top: 0.0,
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
            panel_glass_image: None,
            bubble_backdrop: None,
            bubble_glass_image: None,
            bubble_anim_phase: BubbleAnimPhase::Idle,
            bubble_sync_epoch: 0,
            bubble_open_anim_epoch: 0,
            bubble_close_anim_epoch: 0,
            bubble_displayed_entry_id: None,
            bubble_displayed_content_version: 0,
            event_wake: None,
            any_window_open: Arc::new(AtomicBool::new(false)),
            settings_window_open: Arc::new(AtomicBool::new(false)),
            capture_windows_open: Arc::new(AtomicBool::new(false)),
            tray_dirty: Arc::new(AtomicBool::new(false)),
            host_callbacks: ClipboardHostCallbacks::default(),
            last_read_error: false,
        }
    }

    pub fn has_panel_backdrop(&self) -> bool {
        self.panel_monitor_backdrop.is_some()
            || (self.panel_capture_excluded && self.settings.glass.engine != GlassEngine::Solid)
    }

    pub fn panel_backdrop_luminance(&self) -> Option<f32> {
        self.panel_monitor_backdrop
            .as_ref()
            .map(|monitor_bg| monitor_bg.measure_region_luminance(self.panel_bounds))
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

    /// Notifies `AppConfigStore` (via `app_controller.rs`) when clipboard actions mutate
    /// persisted settings directly through `ClipboardService` (e.g. blacklist, resume, geometry).
    pub fn notify_config_refreshed(&self, cx: &mut Context<Self>) {
        if let Some(cb) = self.host_callbacks.on_refresh_config.clone() {
            cx.defer(move |cx| cb(cx));
        }
    }

    /// Syncs committed keybindings pushed down from `AppConfigStore`.
    pub fn sync_keybindings(&mut self, next: KeybindingProfile, cx: &mut Context<Self>) {
        self.keybindings = next;
        cx.notify();
    }

    /// Updates a single setting mutation cleanly through `apply_settings`.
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

    pub fn set_panel_scroll_top(&mut self, scroll_top: f32) {
        if scroll_top.is_finite() {
            self.panel_scroll_top = scroll_top.max(0.0);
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

    pub fn rebuild_panel_glass_image(&mut self, cx: &mut App) {
        let win_rect = inflate_for_shadow(self.panel_bounds);
        let next = self.panel_monitor_backdrop.as_ref().and_then(|monitor_bg| {
            synthesize_realtime_window_glass(
                monitor_bg,
                win_rect,
                WindowGlassSpec {
                    width: win_rect.size.width,
                    height: win_rect.size.height,
                    corner_radius: RADIUS_PANEL,
                    shadow_pad: GLASS_SHADOW_PAD,
                    is_dark: self.resolved_dark,
                    settings: self.settings.glass,
                    profile: RealtimeGlassProfile::FloatingPanel,
                },
            )
        });
        replace_render_image(&mut self.panel_glass_image, next, None, cx);
    }

    pub fn rebuild_bubble_glass_image(&mut self, cx: &mut App) {
        let next = match (&self.bubble_backdrop, self.bubble_bounds) {
            (Some(bg), Some(bounds)) => {
                let win_rect = inflate_for_shadow(bounds);
                synthesize_liquid_glass_image(
                    bg,
                    WindowGlassSpec {
                        width: win_rect.size.width,
                        height: win_rect.size.height,
                        corner_radius: RADIUS_BUBBLE,
                        shadow_pad: GLASS_SHADOW_PAD,
                        is_dark: self.resolved_dark,
                        settings: self.settings.glass,
                        profile: RealtimeGlassProfile::FloatingPanel,
                    },
                )
            }
            _ => None,
        };
        replace_render_image(&mut self.bubble_glass_image, next, None, cx);
    }

    pub fn sync_resolved_appearance(&mut self, appearance: WindowAppearance, cx: &mut App) {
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
        let next_dark = resolve_adaptive_dark(
            self.settings.theme,
            self.panel_backdrop_luminance(),
            os_dark,
            None,
        );
        if next_dark != self.resolved_dark {
            self.resolved_dark = next_dark;
            self.rebuild_panel_glass_image(cx);
            self.rebuild_bubble_glass_image(cx);
        }
    }

    pub fn selected_entry(&self) -> Option<&Entry> {
        self.entries.get(self.selected_index)
    }

    pub fn is_paused(&self) -> bool {
        self.settings.privacy.is_paused_at(Utc::now())
    }

    pub fn has_clipboard_window_open(&self) -> bool {
        self.panel_window.is_some()
            || self.preview_window.is_some()
            || self.opening_panel
            || self.opening_preview
    }

    pub fn has_any_window_open(&self) -> bool {
        self.has_clipboard_window_open() || self.settings_window_open.load(Ordering::Acquire)
    }

    /// Maps `AppError` / `DomainError` into localized user-facing UI strings.
    pub fn localize_app_error(&self, err: &AppError) -> String {
        let locale = self.locale;
        match err {
            AppError::Domain(de) | AppError::Storage(StorageError::Domain(de)) => match de {
                DomainError::EmptyCategoryName => t(locale, TextKey::ErrCategoryEmpty).to_string(),
                DomainError::DuplicateCategoryName(name) => {
                    t_args(locale, TextKey::ErrCategoryDuplicate, &[("name", name)])
                }
                other => t_args(
                    locale,
                    TextKey::ErrActionFailed,
                    &[("error", &other.to_string())],
                ),
            },
            AppError::Storage(StorageError::EntryLocked(_)) => {
                t(locale, TextKey::ErrEntryLockedDelete).to_string()
            }
            AppError::Translation(te) => {
                crate::shared::translation::format_translation_error(te, locale).0
            }
            other => t_args(
                locale,
                TextKey::ErrActionFailed,
                &[("error", &other.to_string())],
            ),
        }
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
            device_id: self.device_filter.clone(),
            search_query: self.search_query.clone(),
            literal_search: self.search_literal_mode,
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
        let prev_state = self.translation.state().clone();
        match sel_info {
            Some((id, ver)) => self.translation.on_selection_changed(Some(id), ver),
            None => self.translation.on_selection_changed(None, 0),
        }
        if prev_state != *self.translation.state() {
            self.cancel_inflight_translation();
        }
    }

    pub fn cancel_inflight_translation(&mut self) {
        if let Some(flag) = self.translation_cancel.take() {
            flag.store(true, Ordering::Release);
        }
        self.translation_task = None;
    }

    pub fn reload_data(&mut self, preserve_selected_id: bool) {
        self.reload_entries(preserve_selected_id);
        self.custom_categories = self.service.list_custom_categories().unwrap_or_default();
        self.source_facets = self.service.source_facets().unwrap_or_default();
        self.known_devices = self
            .service
            .with_storage(|st| st.list_known_devices())
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default();
        self.frequent_phrases = if self.settings.show_frequent_phrases {
            self.service
                .local_usage_stats(8)
                .map(|s| s.frequent_phrases)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
    }

    pub fn select_index(&mut self, idx: usize, cx: &mut Context<Self>) {
        if self.entries.is_empty() {
            self.selected_index = 0;
            self.selected_entry_id = None;
            self.cancel_inflight_translation();
            self.translation.on_selection_changed(None, 0);
            cx.notify();
            schedule_preview_bubble_sync(cx.entity(), cx);
            return;
        }
        let clamped = idx.min(self.entries.len() - 1);
        self.selected_index = clamped;
        let entry = &self.entries[clamped];
        let prev_state = self.translation.state().clone();
        self.selected_entry_id = Some(entry.id.clone());
        self.translation
            .on_selection_changed(Some(entry.id.clone()), entry.content_version);
        if prev_state != *self.translation.state() {
            self.cancel_inflight_translation();
        }
        cx.notify();
        schedule_preview_bubble_sync(cx.entity(), cx);
    }

    pub fn select_prev(&mut self, cx: &mut Context<Self>) -> usize {
        let next = self.selected_index.saturating_sub(1);
        self.select_index(next, cx);
        self.selected_index
    }

    pub fn select_next(&mut self, cx: &mut Context<Self>) -> usize {
        let max_idx = self.entries.len().saturating_sub(1);
        let next = (self.selected_index + 1).min(max_idx);
        self.select_index(next, cx);
        self.selected_index
    }

    pub fn toggle_large_preview(&mut self, cx: &mut Context<Self>) {
        self.large_preview = !self.large_preview;
        cx.notify();
        schedule_preview_bubble_sync(cx.entity(), cx);
    }

    pub fn select_category(&mut self, cat: CategoryFilter, cx: &mut Context<Self>) {
        if self.category == cat {
            return;
        }
        self.category = cat;
        self.panel_scroll_top = 0.0;
        self.reload_data(false);
        cx.notify();
        schedule_preview_bubble_sync(cx.entity(), cx);
    }

    pub fn cycle_category(&mut self, delta: isize, cx: &mut Context<Self>) {
        let mut all: Vec<CategoryFilter> = SystemCategory::ORDERED
            .iter()
            .copied()
            .map(CategoryFilter::System)
            .collect();
        for c in &self.custom_categories {
            if !c.hidden {
                all.push(CategoryFilter::Custom(c.id.clone()));
            }
        }
        if all.is_empty() {
            return;
        }
        let cur = all.iter().position(|c| c == &self.category).unwrap_or(0) as isize;
        let next = (cur + delta).rem_euclid(all.len() as isize) as usize;
        self.select_category(all[next].clone(), cx);
    }

    pub fn set_search_query(&mut self, q: String, cx: &mut Context<Self>) {
        if self.search_query == q {
            return;
        }
        self.search_query = q;
        self.panel_scroll_top = 0.0;
        self.reload_entries(false);
        cx.notify();
        schedule_preview_bubble_sync(cx.entity(), cx);
    }

    pub fn toggle_search_literal_mode(&mut self, cx: &mut Context<Self>) {
        self.search_literal_mode = !self.search_literal_mode;
        self.panel_scroll_top = 0.0;
        self.reload_entries(false);
        cx.notify();
        schedule_preview_bubble_sync(cx.entity(), cx);
    }

    pub fn set_json_preview_mode(&mut self, mode: JsonPreviewMode, cx: &mut Context<Self>) {
        if self.json_preview_mode == mode {
            return;
        }
        self.json_preview_mode = mode;
        cx.notify();
    }

    /// Copies a derived value (converted color, formatted JSON, frequent phrase, quick timestamp)
    /// directly to the OS clipboard without mutating the original history entry.
    pub fn copy_direct_value(&mut self, text: &str, toast_msg: String, cx: &mut Context<Self>) {
        match self.service.copy_or_paste_text(text, false, None) {
            Ok(PasteResult::WriteFailed(_)) | Err(_) => {
                self.show_toast(t(self.locale, TextKey::ToastWriteFailed), true, false, cx);
            }
            Ok(_) => {
                self.show_toast(toast_msg, false, false, cx);
            }
        }
    }

    /// Executes an explicit `E03` text transform on `raw`.
    /// On invalid input, preserves the original entry untouched and displays a localized error.
    pub fn copy_transformed_text(
        &mut self,
        raw: &str,
        transform: TextTransform,
        cx: &mut Context<Self>,
    ) {
        match apply_text_transform(raw, transform) {
            Ok(transformed) => {
                let action = t(self.locale, text_transform_label_key(transform));
                let msg = t_args(
                    self.locale,
                    TextKey::ToastTransformCopied,
                    &[("action", action)],
                );
                self.copy_direct_value(&transformed, msg, cx);
            }
            Err(err) => {
                let msg = match err {
                    TransformError::EmptyInput => {
                        t(self.locale, TextKey::ErrTransformEmpty).to_string()
                    }
                    TransformError::InvalidJson(detail) => t_args(
                        self.locale,
                        TextKey::ErrTransformInvalidJson,
                        &[("detail", &detail)],
                    ),
                    TransformError::InvalidUrlEncoding => {
                        t(self.locale, TextKey::ErrTransformInvalidUrl).to_string()
                    }
                    TransformError::InvalidTimestamp => {
                        t(self.locale, TextKey::ErrTransformInvalidTimestamp).to_string()
                    }
                    TransformError::InvalidDate => {
                        t(self.locale, TextKey::ErrTransformInvalidDate).to_string()
                    }
                };
                self.show_toast(msg, true, false, cx);
            }
        }
    }

    pub fn set_source_filter(&mut self, filter: SourceFilter, cx: &mut Context<Self>) {
        self.source_filter = filter;
        self.panel_scroll_top = 0.0;
        self.reload_data(false);
        cx.notify();
        schedule_preview_bubble_sync(cx.entity(), cx);
    }

    pub fn set_device_filter(&mut self, device_id: Option<String>, cx: &mut Context<Self>) {
        self.device_filter = device_id;
        self.panel_scroll_top = 0.0;
        self.reload_data(false);
        cx.notify();
        schedule_preview_bubble_sync(cx.entity(), cx);
    }

    pub fn clear_filters(&mut self, cx: &mut Context<Self>) {
        self.category = CategoryFilter::System(SystemCategory::All);
        self.source_filter = SourceFilter::All;
        self.device_filter = None;
        self.search_query.clear();
        self.search_literal_mode = false;
        self.panel_scroll_top = 0.0;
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
        let ttl = if show_undo { 10 } else { 4 };
        self.toast = Some(ToastNotice {
            message: message.into(),
            is_error,
            show_undo,
            expires_at: Instant::now() + Duration::from_secs(ttl),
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

    /// Requests persistence of an updated `AppSettings` snapshot via `AppConfigStore`
    /// (wired by `app_controller.rs`), updating the local cache immediately so synchronous
    /// follow-up actions (e.g. translation consent -> immediate translate) observe it at once.
    pub fn apply_settings(
        &mut self,
        mut new_settings: AppSettings,
        apply_prune: bool,
        cx: &mut Context<Self>,
    ) {
        new_settings.glass = new_settings.glass.clamped();
        let visual_changed =
            self.settings.theme != new_settings.theme || self.settings.glass != new_settings.glass;
        if let Some(cb) = self.host_callbacks.on_persist_settings.clone() {
            self.settings = new_settings.clone();
            self.locale = resolve_locale(self.settings.language);
            cx.defer(move |cx| cb(new_settings, apply_prune, cx));
            cx.notify();
            return;
        }
        if self
            .service
            .update_settings(new_settings.clone(), apply_prune)
            .is_ok()
        {
            self.sync_from_config(new_settings, visual_changed, cx);
        }
    }

    /// Applies committed `AppSettings` pushed down from `AppConfigStore` to the floating
    /// MainPanel and PreviewBubble windows without touching `SettingsWindowView`.
    pub fn sync_from_config(
        &mut self,
        mut new_settings: AppSettings,
        visual_changed_hint: bool,
        cx: &mut Context<Self>,
    ) {
        new_settings.glass = new_settings.glass.clamped();
        let visual_changed = visual_changed_hint
            || self.settings.theme != new_settings.theme
            || self.settings.glass != new_settings.glass;
        if self.settings == new_settings && !visual_changed {
            return;
        }

        let old_locale = self.locale;
        let old_paused = self.is_paused();
        let prev_allow_capture = self.settings.glass.allow_screen_capture;
        let layout_changed = self.settings.preview_mode != new_settings.preview_mode
            || (self.settings.panel_width - new_settings.panel_width).abs() > 0.5
            || (self.settings.panel_height - new_settings.panel_height).abs() > 0.5
            || (self.settings.preview_width - new_settings.preview_width).abs() > 0.5
            || (self.settings.row_height - new_settings.row_height).abs() > 0.5;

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
            self.preview_side = probe_preview_side(next_panel_rect, &self.settings, &displays);
            let next_win_rect = inflate_for_shadow(next_panel_rect);
            let scale = self.target_scale;
            if self.settings.glass.engine != GlassEngine::Solid {
                self.rebuild_panel_glass_image(cx);
            }
            if let Some(panel_h) = self.panel_window {
                cx.defer(move |cx| {
                    let _ = panel_h.update(cx, |_, window, _| {
                        window.resize(GpuiSize::new(
                            px(next_win_rect.size.width),
                            px(next_win_rect.size.height),
                        ));
                        if let Some(raw) = raw_window_handle_of(window) {
                            position_floating_window(raw, next_win_rect, scale);
                        }
                    });
                });
            }
        }
        if visual_changed {
            let entering_snapshot_compat = !prev_allow_capture
                && self.settings.glass.allow_screen_capture
                && self.settings.glass.engine != GlassEngine::Solid;
            if entering_snapshot_compat
                && uses_custom_glass_backdrop()
                && self.panel_window.is_some()
            {
                let displays = self.service.platform().current_displays();
                let center = Point {
                    x: self.panel_bounds.origin.x + self.panel_bounds.size.width * 0.5,
                    y: self.panel_bounds.origin.y + self.panel_bounds.size.height * 0.5,
                };
                let d = find_display_for_point(&displays, Some(center));
                self.panel_monitor_backdrop =
                    build_monitor_glass_backdrop(d.work_area, d.scale_factor);
            }
            match self.settings.theme {
                snipark_domain::ThemeMode::Light => self.resolved_dark = false,
                snipark_domain::ThemeMode::Dark => self.resolved_dark = true,
                snipark_domain::ThemeMode::System => {}
            }
            self.rebuild_panel_glass_image(cx);
            self.rebuild_bubble_glass_image(cx);
            let panel_h = self.panel_window;
            let preview_h = self.preview_window;
            let glass_cfg = self.settings.glass;
            let ws_vis = cx.entity();
            if panel_h.is_some() || preview_h.is_some() {
                cx.defer(move |cx| {
                    if let Some(h) = panel_h {
                        let panel_res = h
                            .update(cx, |_, window, _| {
                                let excluded = raw_window_handle_of(window).is_some_and(|raw| {
                                    configure_floating_window(raw, false, &glass_cfg)
                                });
                                (window.appearance(), excluded)
                            })
                            .ok();
                        if let Some((app, excluded)) = panel_res {
                            ws_vis.update(cx, |ws, cx| {
                                ws.panel_capture_excluded = excluded;
                                ws.sync_resolved_appearance(app, cx);
                                cx.notify();
                            });
                        }
                    }
                    if let Some(h) = preview_h {
                        let preview_ex = h
                            .update(cx, |_, window, _| {
                                raw_window_handle_of(window).is_some_and(|raw| {
                                    configure_floating_window(raw, true, &glass_cfg)
                                })
                            })
                            .ok();
                        if let Some(excluded) = preview_ex {
                            ws_vis.update(cx, |ws, _| {
                                ws.preview_capture_excluded = excluded;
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

    pub fn return_translation_to_original(&mut self, cx: &mut Context<Self>) {
        self.cancel_inflight_translation();
        self.translation.return_to_original();
        cx.notify();
        schedule_preview_bubble_sync(cx.entity(), cx);
    }

    /// Copies attached M7 OCR text from an image entry directly to the OS clipboard without
    /// modifying clipboard history selection.
    pub fn copy_ocr_text(&mut self, entry_id: &EntryId, cx: &mut Context<Self>) {
        let ocr = self
            .entries
            .iter()
            .find(|e| &e.id == entry_id)
            .and_then(|e| e.ocr_text.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let Some(text) = ocr else {
            return;
        };
        match self.service.copy_or_paste_text(&text, false, None) {
            Ok(PasteResult::WriteFailed(_)) | Err(_) => {
                self.show_toast(t(self.locale, TextKey::ToastWriteFailed), true, false, cx);
            }
            Ok(_) => {
                self.show_toast(t(self.locale, TextKey::ToastOcrCopied), false, false, cx);
            }
        }
    }

    /// Selects `entry_id` (if needed) and initiates on-demand translation for its recognized OCR text.
    pub fn translate_ocr_text(&mut self, entry_id: &EntryId, cx: &mut Context<Self>) {
        if self.selected_entry_id.as_ref() != Some(entry_id)
            && let Some(idx) = self.entries.iter().position(|e| &e.id == entry_id)
        {
            self.select_index(idx, cx);
        }
        self.trigger_translation(false, cx);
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

        let provider = self.settings.translation.provider;

        // Resolve source text: Text/Code/Link use plain text; Image entries with M7 attached OCR
        // text translate their recognized text directly (`G07`); plain images without OCR and
        // File entries explain why translation is unavailable.
        let source_text = match entry.kind {
            ContentKind::Image => match entry
                .ocr_text
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(ocr) => ocr.to_string(),
                None => {
                    self.translation.set_state(TranslationViewState::Error {
                        message: t(self.locale, TextKey::PreviewTranslateUnsupportedImage).into(),
                        provider,
                        retryable: false,
                    });
                    cx.notify();
                    schedule_preview_bubble_sync(cx.entity(), cx);
                    return;
                }
            },
            ContentKind::File => {
                self.translation.set_state(TranslationViewState::Error {
                    message: t(self.locale, TextKey::PreviewTranslateUnsupportedFile).into(),
                    provider,
                    retryable: false,
                });
                cx.notify();
                schedule_preview_bubble_sync(cx.entity(), cx);
                return;
            }
            _ => entry.plain_text().unwrap_or(&entry.summary).to_string(),
        };

        let ts = &self.settings.translation;
        match check_translation_preflight(ts, self.locale) {
            crate::shared::translation::TranslationPreflight::OfflineBlocked(message)
            | crate::shared::translation::TranslationPreflight::Disabled(message) => {
                self.translation.set_state(TranslationViewState::Error {
                    message,
                    provider,
                    retryable: false,
                });
                cx.notify();
                schedule_preview_bubble_sync(cx.entity(), cx);
                return;
            }
            crate::shared::translation::TranslationPreflight::NeedsConsent { provider } => {
                self.translation
                    .set_state(TranslationViewState::NeedsConsent { provider });
                cx.notify();
                schedule_preview_bubble_sync(cx.entity(), cx);
                return;
            }
            crate::shared::translation::TranslationPreflight::Ready => {}
        }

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
                .lookup_cached(&entry.id, entry.content_version, provider, &target_code)
        {
            self.translation
                .set_state(TranslationViewState::Translated {
                    text: cached.to_string(),
                    provider,
                    target_lang_code: target_code,
                });
            cx.notify();
            schedule_preview_bubble_sync(cx.entity(), cx);
            return;
        }

        let req = snipark_translation::TranslationRequest::new(
            source_text,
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
            provider,
            target_code,
        );
        cx.notify();
        schedule_preview_bubble_sync(cx.entity(), cx);

        self.cancel_inflight_translation();
        let service = self.service.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = cancel.clone();
        let cancel_check = cancel.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { service.translate_text_cancellable(req, &cancel_bg) })
                .await;

            if cancel_check.load(Ordering::Acquire) {
                return;
            }
            let mapped = result.map_err(|e| match e {
                snipark_application::AppError::Translation(te) => te,
                other => snipark_translation::TranslationError::Network(other.to_string()),
            });
            if matches!(
                mapped,
                Err(snipark_translation::TranslationError::Cancelled)
            ) {
                return;
            }
            let _ = this.update(cx, |model, cx| {
                let locale = model.locale;
                if model.translation.apply_response_with(
                    &session_id,
                    &entry_id,
                    content_version,
                    &req_id,
                    mapped,
                    |err| {
                        let (msg, _, retryable) =
                            crate::shared::translation::format_translation_error(err, locale);
                        (msg, retryable)
                    },
                ) {
                    model.translation_task = None;
                    model.translation_cancel = None;
                    cx.notify();
                    schedule_preview_bubble_sync(cx.entity(), cx);
                }
            });
        });
        self.translation_cancel = Some(cancel);
        self.translation_task = Some(task);
    }

    pub fn accept_translation_consent_and_run(&mut self, cx: &mut Context<Self>) {
        let mut next = self.settings.clone();
        next.translation.consent_accepted = true;
        self.apply_settings(next, false, cx);
        self.trigger_translation(false, cx);
    }

    /// Switches the active free keyless machine translation provider directly from the
    /// Clipboard Preview Bubble, persists it to settings, cancels any in-flight translation,
    /// and immediately re-runs translation.
    pub fn switch_translation_provider(
        &mut self,
        provider: TranslationProvider,
        cx: &mut Context<Self>,
    ) {
        let already_active = self.settings.translation.provider == provider;
        if already_active
            && matches!(
                self.translation.state(),
                TranslationViewState::Translated { .. } | TranslationViewState::Loading { .. }
            )
        {
            return;
        }
        let was_past_sensitive = matches!(
            self.translation.state(),
            TranslationViewState::Translated { .. }
                | TranslationViewState::Loading { .. }
                | TranslationViewState::Error { .. }
        );
        self.cancel_inflight_translation();
        if !already_active {
            let mut next = self.settings.clone();
            next.translation.provider = provider;
            self.apply_settings(next, false, cx);
        }
        self.translation.return_to_original();
        self.trigger_translation(was_past_sensitive, cx);
    }

    /// Switches the active translation target language directly from the Clipboard Preview Bubble,
    /// persists it to settings, cancels any in-flight translation, and immediately re-runs translation.
    pub fn switch_translation_target_lang(
        &mut self,
        target: TranslationTargetLanguage,
        cx: &mut Context<Self>,
    ) {
        let already_active = self.settings.translation.target_language == target;
        if already_active
            && matches!(
                self.translation.state(),
                TranslationViewState::Translated { .. } | TranslationViewState::Loading { .. }
            )
        {
            return;
        }
        let was_past_sensitive = matches!(
            self.translation.state(),
            TranslationViewState::Translated { .. }
                | TranslationViewState::Loading { .. }
                | TranslationViewState::Error { .. }
        );
        self.cancel_inflight_translation();
        if !already_active {
            let mut next = self.settings.clone();
            next.translation.target_language = target;
            self.apply_settings(next, false, cx);
        }
        self.translation.return_to_original();
        self.trigger_translation(was_past_sensitive, cx);
    }

    /// Unified panel-scope command dispatcher shared by BOTH `MainPanelView` and `PreviewBubbleView`.
    /// Returns `true` when the command was handled directly by `WorkspaceModel`.
    pub fn dispatch_panel_command(
        &mut self,
        cmd: CommandId,
        current_window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        match cmd {
            CommandId::PasteSelected => {
                self.execute_paste_or_copy(false, true, false, current_window, cx);
                true
            }
            CommandId::PastePlainText => {
                self.execute_paste_or_copy(true, true, false, current_window, cx);
                true
            }
            CommandId::PasteKeepOpen => {
                self.execute_paste_or_copy(false, true, true, current_window, cx);
                true
            }
            CommandId::CopySelected => {
                self.execute_paste_or_copy(false, false, true, current_window, cx);
                true
            }
            CommandId::TranslateToggle => {
                self.trigger_translation(false, cx);
                true
            }
            CommandId::TogglePin => {
                self.toggle_pin_selected(cx);
                true
            }
            CommandId::ToggleFavorite => {
                self.toggle_favorite_selected(cx);
                true
            }
            CommandId::ToggleLock => {
                self.toggle_lock_selected(cx);
                true
            }
            CommandId::DeleteEntry => {
                self.delete_selected(cx);
                true
            }
            CommandId::UndoDelete => {
                self.undo_delete(cx);
                true
            }
            CommandId::ToggleLargePreview => {
                self.toggle_large_preview(cx);
                true
            }
            CommandId::QuickPaste { index } => {
                self.quick_paste_visible(index, current_window, cx);
                true
            }
            CommandId::FocusSearch
            | CommandId::AssignCategory
            | CommandId::EditEntry
            | CommandId::TogglePanel
            | CommandId::StartScreenshot
            | CommandId::StartRecording
            | CommandId::PinClipboard
            | CommandId::OpenCategory { .. } => false,
        }
    }

    pub fn execute_paste_or_copy(
        &mut self,
        plain_only: bool,
        perform_paste: bool,
        keep_open: bool,
        current_window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        enum PastePayload {
            Translated(String),
            Entry(EntryId),
        }

        // 02-interaction.md: Block accidental paste while translation is loading or failed!
        let payload = match self.translation.state() {
            TranslationViewState::Loading { .. }
            | TranslationViewState::Error { .. }
            | TranslationViewState::NeedsConsent { .. }
            | TranslationViewState::NeedsSensitiveConfirm => {
                if perform_paste {
                    return;
                }
                let Some(entry_id) = self.selected_entry_id.clone() else {
                    return;
                };
                PastePayload::Entry(entry_id)
            }
            TranslationViewState::Translated { text, .. } => PastePayload::Translated(text.clone()),
            TranslationViewState::Idle => {
                let Some(entry_id) = self.selected_entry_id.clone() else {
                    return;
                };
                PastePayload::Entry(entry_id)
            }
        };

        let target = self.target_context.clone();
        let missing_mac_ax = perform_paste && is_macos() && !has_accessibility_permission();

        // Hide panel BEFORE invoking OS paste so target app receives focus cleanly (P04 / D14).
        if perform_paste && !keep_open {
            let ws_entity = cx.entity();
            let service = self.service.clone();
            let locale = self.locale;
            close_panel_and_preview_from(self, current_window, true, cx);
            let trim_gen = self.bump_idle_trim_generation();
            spawn_idle_memory_trim(ws_entity, trim_gen, cx);
            cx.background_executor()
                .spawn(async move {
                    std::thread::sleep(Duration::from_millis(16));
                    let _ = match payload {
                        PastePayload::Translated(translated) => {
                            service.copy_or_paste_text(&translated, true, target.as_ref())
                        }
                        PastePayload::Entry(entry_id) => service.copy_or_paste_entry(
                            &entry_id,
                            plain_only,
                            true,
                            target.as_ref(),
                        ),
                    };
                })
                .detach();
            if missing_mac_ax {
                self.toast = Some(ToastNotice {
                    message: t(locale, TextKey::ToastAccessibilityRequired).to_string(),
                    is_error: false,
                    show_undo: false,
                    expires_at: Instant::now() + Duration::from_secs(6),
                });
            }
            return;
        }

        let res = match payload {
            PastePayload::Translated(translated) => {
                self.service
                    .copy_or_paste_text(&translated, perform_paste, target.as_ref())
            }
            PastePayload::Entry(entry_id) => self.service.copy_or_paste_entry(
                &entry_id,
                plain_only,
                perform_paste,
                target.as_ref(),
            ),
        };

        match res {
            Ok(PasteResult::Pasted) => {}
            Ok(PasteResult::CopiedOnlyFallback(_)) => {
                if !perform_paste && !keep_open {
                    let ws_entity = cx.entity();
                    close_panel_and_preview_from(self, current_window, true, cx);
                    let trim_gen = self.bump_idle_trim_generation();
                    spawn_idle_memory_trim(ws_entity, trim_gen, cx);
                } else {
                    let key = if missing_mac_ax {
                        TextKey::ToastAccessibilityRequired
                    } else if perform_paste {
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
        let prev_idx = self.selected_index;
        match self.service.delete_entry_with_undo(&id) {
            Ok(_) => {
                self.reload_data(false);
                if !self.entries.is_empty() {
                    let next_idx = prev_idx.min(self.entries.len() - 1);
                    self.selected_index = next_idx;
                    let entry = &self.entries[next_idx];
                    self.selected_entry_id = Some(entry.id.clone());
                    self.translation
                        .on_selection_changed(Some(entry.id.clone()), entry.content_version);
                }
                self.show_toast(t(self.locale, TextKey::ToastDeletedUndo), false, true, cx);
                schedule_preview_bubble_sync(cx.entity(), cx);
            }
            Err(err) => {
                let msg = self.localize_app_error(&err);
                self.show_toast(msg, true, false, cx);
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
            let next = !entry.pinned;
            let _ = self.service.set_pin(&entry.id, next);
            if let Some(cb) = self.host_callbacks.on_entry_flag_changed.clone() {
                cb(entry.id, SyncFlagKind::Pinned, next, cx);
            }
            self.reload_data(true);
            cx.notify();
        }
    }

    pub fn toggle_favorite_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = self.selected_entry().cloned() {
            let next = !entry.favorited;
            let _ = self.service.set_favorite(&entry.id, next);
            if let Some(cb) = self.host_callbacks.on_entry_flag_changed.clone() {
                cb(entry.id, SyncFlagKind::Favorited, next, cx);
            }
            self.reload_data(true);
            cx.notify();
        }
    }

    pub fn toggle_lock_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = self.selected_entry().cloned() {
            let next = !entry.locked;
            let _ = self.service.set_lock(&entry.id, next);
            if let Some(cb) = self.host_callbacks.on_entry_flag_changed.clone() {
                cb(entry.id, SyncFlagKind::Locked, next, cx);
            }
            self.reload_data(true);
            cx.notify();
        }
    }

    pub fn delete_selected_global(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_entry_id.clone() else {
            return;
        };
        let prev_idx = self.selected_index;
        match self.service.delete_entry_with_undo(&id) {
            Ok(_) => {
                if let Some(cb) = self.host_callbacks.on_delete_entry_global.clone() {
                    cb(id, cx);
                }
                self.reload_data(false);
                if !self.entries.is_empty() {
                    let next_idx = prev_idx.min(self.entries.len() - 1);
                    self.selected_index = next_idx;
                    let entry = &self.entries[next_idx];
                    self.selected_entry_id = Some(entry.id.clone());
                    self.translation
                        .on_selection_changed(Some(entry.id.clone()), entry.content_version);
                }
                self.show_toast(
                    t(self.locale, TextKey::SyncToastGlobalDeleted),
                    false,
                    false,
                    cx,
                );
                schedule_preview_bubble_sync(cx.entity(), cx);
            }
            Err(err) => {
                let msg = self.localize_app_error(&err);
                self.show_toast(msg, true, false, cx);
            }
        }
    }

    pub fn send_selected_file_to_peer(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = self.selected_entry().cloned()
            && let Some(cb) = self.host_callbacks.on_send_file_to_peer.clone()
        {
            cb(entry.id, cx);
        }
    }

    pub fn reclassify_selected(&mut self, kind: ContentKind, cx: &mut Context<Self>) {
        if let Some(entry) = self.selected_entry().cloned() {
            let _ = self.service.reclassify(&entry.id, kind);
            self.reload_data(true);
            cx.notify();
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
            self.notify_config_refreshed(cx);
            let msg = t_args(
                self.locale,
                TextKey::ToastBlacklistAdded,
                &[("app", &app.display_name)],
            );
            self.show_toast(msg, false, false, cx);
        }
    }
}

/// Requests opening Preferences (optionally deep-linking to a specific `SettingsTab`).
pub fn request_open_settings_at(
    workspace: &Entity<WorkspaceModel>,
    tab: Option<SettingsTab>,
    cx: &mut App,
) {
    let cb = workspace.read(cx).host_callbacks.on_open_settings.clone();
    if let Some(open_cb) = cb {
        open_cb(tab, cx);
    }
}

pub fn request_open_ocr_window(
    workspace: &Entity<WorkspaceModel>,
    entry_id: EntryId,
    cached_ocr_text: String,
    current_window: Option<&mut Window>,
    cx: &mut App,
) {
    let cb = workspace
        .read(cx)
        .host_callbacks
        .on_open_ocr_window_entry
        .clone();
    if let Some(open_cb) = cb {
        open_cb(entry_id, cached_ocr_text, current_window, cx);
    }
}

/// Inflates a logical card rect by `GLASS_SHADOW_PAD` on all 4 sides for the actual OS window
/// bounds on Windows, leaving non-Windows platforms unchanged (`pad == 0.0`).
pub fn inflate_for_shadow(rect: Rect) -> Rect {
    let p = GLASS_SHADOW_PAD;
    Rect::new(
        rect.origin.x - p,
        rect.origin.y - p,
        rect.size.width + p * 2.0,
        rect.size.height + p * 2.0,
    )
}

pub fn effective_panel_size(settings: &AppSettings) -> Size {
    let base_w = settings.panel_width.clamp(380.0, 900.0);
    let base_h = settings.panel_height.clamp(320.0, 820.0);
    if settings.preview_mode == PreviewDisplayMode::Embedded {
        Size {
            width: (base_w + settings.preview_width.clamp(220.0, 480.0)).min(1080.0),
            height: base_h,
        }
    } else {
        Size {
            width: base_w,
            height: base_h,
        }
    }
}

/// Matches panel-scope keyboard shortcuts with a search-focus guard so typing, copying,
/// deleting, undoing, or pressing Space inside the search input never triggers list commands.
pub(crate) fn match_panel_shortcut(
    bindings: &KeybindingProfile,
    mods: Modifiers,
    raw_key: &str,
    search_focused: bool,
) -> Option<CommandId> {
    let cmd = bindings.match_command(BindingScope::Panel, mods, raw_key)?;
    if !search_focused {
        return Some(cmd);
    }
    let has_primary_or_alt = mods.ctrl || mods.alt || mods.meta;
    let blocked_in_search = matches!(
        cmd,
        CommandId::CopySelected
            | CommandId::UndoDelete
            | CommandId::DeleteEntry
            | CommandId::ToggleLargePreview
    ) || (!has_primary_or_alt
        && !is_function_key(raw_key)
        && !matches!(
            cmd,
            CommandId::PasteSelected | CommandId::PastePlainText | CommandId::PasteKeepOpen
        ));
    (!blocked_in_search).then_some(cmd)
}

/// Computes normalized open-origin anchor `(ax, ay)` in `[0.0, 1.0]` inside `panel_rect`
/// pointing toward the triggering caret/cursor so the panel springs outward organically.
pub fn compute_open_anchor(
    panel_rect: Rect,
    caret: Option<Rect>,
    cursor: Option<Point>,
) -> (f32, f32) {
    let pt = caret
        .map(|r| Point {
            x: r.origin.x + r.size.width * 0.5,
            y: r.origin.y + r.size.height * 0.5,
        })
        .or(cursor);
    let Some(pt) = pt else {
        return (0.5, 0.5);
    };
    let w = panel_rect.size.width.max(1.0);
    let h = panel_rect.size.height.max(1.0);
    let ax = ((pt.x - panel_rect.origin.x) / w).clamp(0.08, 0.92);
    let ay = ((pt.y - panel_rect.origin.y) / h).clamp(0.08, 0.92);
    (ax, ay)
}

fn probe_preview_side(
    panel_rect: Rect,
    settings: &AppSettings,
    displays: &[snipark_domain::DisplayWorkArea],
) -> PlacementSide {
    compute_preview_bounds(
        panel_rect,
        100.0,
        settings.preview_width,
        220.0,
        settings.preview_mode,
        displays,
    )
    .side
}

fn close_window_handle_safe(handle: AnyWindowHandle, cx: &mut App) {
    if let Err(err) = handle.update(cx, |_, window, _| {
        window.remove_window();
    }) {
        tracing::warn!("failed to close window handle: {err}");
    }
}

pub(crate) fn clear_bubble_state(
    ws: &mut WorkspaceModel,
    current_window: Option<&mut Window>,
    cx: &mut App,
) -> Option<AnyWindowHandle> {
    let handle = ws.preview_window.take();
    ws.opening_preview = false;
    ws.pending_preview_resync = false;
    ws.preview_active = false;
    ws.preview_native_token = None;
    ws.preview_capture_excluded = false;
    ws.bubble_bounds = None;
    ws.bubble_backdrop = None;
    drop_render_image(&mut ws.bubble_glass_image, current_window, cx);
    ws.bubble_anim_phase = BubbleAnimPhase::Idle;
    ws.bubble_displayed_entry_id = None;
    ws.bubble_displayed_content_version = 0;
    ws.sync_window_open_flag();
    handle
}

pub fn close_panel_and_preview(ws: &mut WorkspaceModel, restore_target_focus: bool, cx: &mut App) {
    close_panel_and_preview_from(ws, None, restore_target_focus, cx);
}

/// Closes both MainPanel and PreviewBubble cleanly, releasing all GPU glass images and caches.
/// When invoked inside an active GPUI window callback (`current_window = Some(window)`),
/// removes that window directly to avoid re-entrantly borrowing the same window handle.
pub fn close_panel_and_preview_from(
    ws: &mut WorkspaceModel,
    current_window: Option<&mut Window>,
    restore_target_focus: bool,
    cx: &mut App,
) {
    let current_handle = current_window.as_ref().map(|w| w.window_handle());
    let panel_h = ws.panel_window.take();
    let preview_h = ws.preview_window.take();

    ws.opening_panel = false;
    ws.opening_preview = false;
    ws.pending_preview_resync = false;
    ws.panel_dragging = false;
    ws.panel_drag_epoch = ws.panel_drag_epoch.wrapping_add(1);
    ws.panel_active = false;
    ws.preview_active = false;
    ws.panel_native_token = None;
    ws.preview_native_token = None;
    ws.panel_capture_excluded = false;
    ws.preview_capture_excluded = false;
    ws.panel_scroll_top = 0.0;
    ws.bubble_bounds = None;
    let mut current_window = current_window;
    ws.panel_monitor_backdrop = None;
    drop_render_image(&mut ws.panel_glass_image, current_window.as_deref_mut(), cx);
    ws.bubble_backdrop = None;
    drop_render_image(
        &mut ws.bubble_glass_image,
        current_window.as_deref_mut(),
        cx,
    );
    ws.bubble_anim_phase = BubbleAnimPhase::Idle;
    ws.bubble_sync_epoch = ws.bubble_sync_epoch.wrapping_add(1);
    ws.bubble_close_anim_epoch = ws.bubble_close_anim_epoch.wrapping_add(1);
    ws.bubble_displayed_entry_id = None;
    ws.bubble_displayed_content_version = 0;
    ws.force_load_large_image_id = None;
    ws.cancel_inflight_translation();
    ws.translation.close_session();
    ws.sync_window_open_flag();

    let mut removed_current = false;
    if let Some(h) = preview_h {
        if current_handle == Some(h) {
            removed_current = true;
        } else {
            close_window_handle_safe(h, cx);
        }
    }
    if let Some(h) = panel_h {
        if current_handle == Some(h) {
            removed_current = true;
        } else {
            close_window_handle_safe(h, cx);
        }
    }
    if !removed_current && current_window.is_some() {
        tracing::warn!("closing floating window whose handle was already cleared from workspace");
        removed_current = true;
    }
    if removed_current && let Some(win) = current_window {
        win.remove_window();
    }

    if restore_target_focus && let Some(ref target) = ws.target_context {
        ws.service.platform().restore_target_focus(Some(target));
    }
}

/// Closes MainPanel + PreviewBubble (passing `current_window` when called inside an active
/// window callback to prevent re-entrant window borrows) and schedules idle RAM trimming.
pub fn dismiss_panel_with_trim_from(
    workspace: Entity<WorkspaceModel>,
    current_window: Option<&mut Window>,
    restore_target_focus: bool,
    cx: &mut App,
) {
    let trim_gen = workspace.update(cx, |ws, cx| {
        close_panel_and_preview_from(ws, current_window, restore_target_focus, cx);
        ws.bump_idle_trim_generation()
    });
    spawn_idle_memory_trim(workspace, trim_gen, cx);
}

pub fn dismiss_panel_with_trim(
    workspace: Entity<WorkspaceModel>,
    restore_target_focus: bool,
    cx: &mut App,
) {
    dismiss_panel_with_trim_from(workspace, None, restore_target_focus, cx);
}

pub fn schedule_idle_memory_trim(workspace: Entity<WorkspaceModel>, cx: &mut App) {
    let trim_gen = workspace.update(cx, |ws, _| ws.bump_idle_trim_generation());
    spawn_idle_memory_trim(workspace, trim_gen, cx);
}

pub fn spawn_idle_memory_trim(workspace: Entity<WorkspaceModel>, trim_gen: u64, cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(1500))
            .await;
        let should_trim = cx.update(|cx| {
            workspace.update(cx, |ws, cx| {
                if ws.idle_trim_generation != trim_gen
                    || ws.has_any_window_open()
                    || ws.capture_windows_open.load(Ordering::Acquire)
                {
                    return false;
                }
                ws.entries.clear();
                ws.entries.shrink_to_fit();
                ws.source_facets.clear();
                ws.source_facets.shrink_to_fit();
                ws.custom_categories.clear();
                ws.custom_categories.shrink_to_fit();
                ws.panel_monitor_backdrop = None;
                drop_render_image(&mut ws.panel_glass_image, None, cx);
                ws.bubble_backdrop = None;
                drop_render_image(&mut ws.bubble_glass_image, None, cx);
                ws.target_context = None;
                ws.service.release_idle_memory();
                true
            })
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

/// Decides whether the floating pure-content preview bubble should appear for the currently
/// selected item. Short single-line plain text stays cleanly inside the list row; rich HTML/RTF,
/// multi-line or long text, images, files, code, links, active translation, or explicit Spacebar
/// toggle open the floating bubble.
pub fn should_show_floating_bubble(
    preview_mode: PreviewDisplayMode,
    preview_side: PlacementSide,
    entry: Option<&Entry>,
    translation_state: &TranslationViewState,
    large_preview: bool,
) -> bool {
    if preview_mode != PreviewDisplayMode::FloatingBubble
        || !matches!(preview_side, PlacementSide::Left | PlacementSide::Right)
    {
        return false;
    }
    let Some(e) = entry else {
        return false;
    };
    if !matches!(translation_state, TranslationViewState::Idle) || large_preview {
        return true;
    }
    match e.kind {
        ContentKind::Image | ContentKind::File | ContentKind::Code | ContentKind::Link => true,
        ContentKind::Text => {
            e.line_count > 1
                || e.char_count > INLINE_SHORT_TEXT_THRESHOLD_CHARS
                || e.html().is_some()
                || e.rtf().is_some()
                || e.plain_text().is_some_and(|raw| {
                    parse_color(raw).is_some() || preview_unix_timestamp_hint(raw).is_some()
                })
        }
    }
}

/// Estimates wrapped visual line count weighting CJK wide glyphs (`1.8×` column width) so
/// Chinese/Japanese/Korean paragraphs never under-allocate bubble height.
fn estimate_weighted_lines(text: &str, cols: f32) -> usize {
    let max_cols = cols.max(12.0);
    let mut lines = 0usize;
    for raw_line in text.split('\n') {
        let mut width = 0.0f32;
        for ch in raw_line.chars() {
            width += if ch.is_ascii() { 1.0 } else { 1.8 };
        }
        lines += (width / max_cols).ceil().max(1.0) as usize;
        if lines >= 48 {
            break;
        }
    }
    lines.max(1)
}

/// Computes tight, content-adaptive pure-content bubble dimensions so every item fits snugly
/// without wasted empty space, supporting `Space` large-preview expansion up to `440px`.
pub fn compute_adaptive_bubble_size(
    entry: &Entry,
    translation_state: &TranslationViewState,
    large_preview: bool,
    preferred_w: f32,
    data_dir: &Path,
) -> Size {
    let default_w = preferred_w.clamp(240.0, 440.0);
    let text_cols = ((default_w - 28.0) / 7.4).max(18.0);
    let text_max_h = if large_preview { 440.0 } else { 320.0 };

    match translation_state {
        TranslationViewState::NeedsConsent { .. } => Size {
            width: default_w.max(380.0),
            height: 280.0,
        },
        TranslationViewState::NeedsSensitiveConfirm => Size {
            width: default_w.max(360.0),
            height: 210.0,
        },
        TranslationViewState::Error { .. } => Size {
            width: default_w.max(380.0),
            height: 256.0,
        },
        TranslationViewState::Loading { .. } => Size {
            width: default_w.max(380.0),
            height: 196.0,
        },
        TranslationViewState::Translated { text, .. } => {
            let w = default_w.max(380.0);
            let trans_cols = ((w - 28.0) / 7.4).max(24.0);
            let est_lines = estimate_weighted_lines(text, trans_cols);
            let h = (134.0 + est_lines as f32 * 20.5).clamp(192.0, 440.0);
            Size {
                width: w,
                height: h,
            }
        }
        TranslationViewState::Idle => match entry.kind {
            ContentKind::Image => {
                let ocr_text = entry
                    .ocr_text
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let has_ocr = ocr_text.is_some();
                let max_w = if large_preview {
                    (default_w * 1.35).min(520.0)
                } else if has_ocr {
                    default_w.max(396.0)
                } else {
                    default_w.max(360.0)
                };
                let max_h = if large_preview || has_ocr {
                    440.0
                } else {
                    340.0
                };
                let ocr_h = ocr_text.map_or(0.0, |txt| {
                    let ocr_cols = ((max_w - 36.0) / 6.8).max(24.0);
                    let est_lines = estimate_weighted_lines(txt, ocr_cols);
                    (44.0 + est_lines.min(11) as f32 * 17.5).clamp(138.0, 232.0)
                });
                let pad = 16.0;
                let gap = if has_ocr { 6.0 } else { 0.0 };
                let min_w = if has_ocr { 388.0 } else { 160.0 };
                if let Some(att) = entry.image_attachment() {
                    let (mut iw, mut ih) = (att.width, att.height);
                    if (iw == 0 || ih == 0)
                        && let Ok((dw, dh)) = image::image_dimensions(
                            data_dir.join("attachments").join(&att.rel_path),
                        )
                    {
                        iw = dw;
                        ih = dh;
                    }
                    if iw > 0 && ih > 0 {
                        let inner_max_w = (max_w - pad).max(80.0);
                        let inner_max_h = if has_ocr {
                            (max_h - pad - gap - ocr_h).clamp(112.0, 196.0)
                        } else {
                            (max_h - pad).max(48.0)
                        };
                        let scale = (inner_max_w / iw as f32)
                            .min(inner_max_h / ih as f32)
                            .min(1.0);
                        let draw_w = (iw as f32 * scale).max(96.0);
                        let draw_h = (ih as f32 * scale).max(24.0);
                        return Size {
                            width: (draw_w + pad).clamp(min_w, max_w),
                            height: (draw_h + pad + gap + ocr_h)
                                .clamp(if has_ocr { 240.0 } else { 52.0 }, max_h),
                        };
                    }
                }
                Size {
                    width: default_w.max(min_w),
                    height: (196.0 + gap + ocr_h).min(max_h),
                }
            }
            ContentKind::File => {
                let count = entry.file_refs().map(|f| f.len()).unwrap_or(1).max(1);
                let max_h = if large_preview { 440.0 } else { 284.0 };
                Size {
                    width: default_w,
                    height: (24.0 + count as f32 * 52.0).clamp(76.0, max_h),
                }
            }
            ContentKind::Code => {
                if entry.plain_text().and_then(parse_color).is_some() {
                    return Size {
                        width: default_w.clamp(276.0, 340.0),
                        height: 184.0,
                    };
                }
                let is_json = entry.plain_text().and_then(parse_structured_json).is_some();
                let header_h = if is_json { 38.0 } else { 30.0 };
                let est_lines = entry
                    .plain_text()
                    .map(|t| {
                        if is_json
                            && let Some(val) = parse_structured_json(t)
                            && let Ok(pretty) = serde_json::to_string_pretty(&val)
                        {
                            estimate_weighted_lines(&pretty, text_cols + 4.0)
                        } else {
                            estimate_weighted_lines(t, text_cols + 4.0)
                        }
                    })
                    .unwrap_or(entry.line_count)
                    .max(entry.line_count)
                    .max(2);
                let max_h = if large_preview { 440.0 } else { 324.0 };
                Size {
                    width: default_w.max(336.0),
                    height: (header_h + 24.0 + est_lines as f32 * 19.0).clamp(96.0, max_h),
                }
            }
            ContentKind::Link => {
                let est_lines = entry.char_count.div_ceil(36).max(1);
                let max_h = if large_preview { 260.0 } else { 140.0 };
                Size {
                    width: default_w,
                    height: (26.0 + est_lines as f32 * 19.0).clamp(52.0, max_h),
                }
            }
            ContentKind::Text => {
                if entry.plain_text().and_then(parse_color).is_some() {
                    return Size {
                        width: default_w.clamp(276.0, 340.0),
                        height: 184.0,
                    };
                }
                let quick_extra = entry
                    .plain_text()
                    .and_then(preview_unix_timestamp_hint)
                    .map_or(0.0, |_| 36.0);
                let est_lines = entry
                    .plain_text()
                    .map(|t| estimate_weighted_lines(t, text_cols))
                    .unwrap_or_else(|| entry.line_count.max(entry.char_count.div_ceil(28)))
                    .max(entry.line_count)
                    .max(1);
                Size {
                    width: default_w,
                    height: (28.0 + quick_extra + est_lines as f32 * 21.0)
                        .clamp(56.0 + quick_extra, text_max_h),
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

#[derive(Debug, Clone, PartialEq)]
struct BubbleTarget {
    entry_id: EntryId,
    content_version: u64,
    bounds: Rect,
    side: PlacementSide,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum BubbleSyncAction {
    Noop,
    ResizeInPlace(Rect, PlacementSide),
    Reopen,
    Close,
}

/// Decides how [`sync_preview_bubble`] reconciles the preview bubble window with the latest
/// target bounds without tearing down or replaying the entrance animation when only the
/// currently displayed entry's bounds/side changed (e.g. translation transitions, provider or
/// target-language switches, or `Space` large-preview toggles).
fn decide_bubble_sync_action(
    has_existing_preview: bool,
    anim_phase: BubbleAnimPhase,
    displayed_id: Option<&EntryId>,
    displayed_ver: u64,
    prev_bounds: Option<Rect>,
    target: Option<&BubbleTarget>,
) -> BubbleSyncAction {
    if !has_existing_preview {
        return match target {
            Some(_) => BubbleSyncAction::Reopen,
            None => BubbleSyncAction::Noop,
        };
    }

    let Some(target) = target else {
        return BubbleSyncAction::Close;
    };

    if anim_phase != BubbleAnimPhase::Closing
        && displayed_id == Some(&target.entry_id)
        && displayed_ver == target.content_version
    {
        let same_bounds = prev_bounds.is_some_and(|old| {
            (old.origin.x - target.bounds.origin.x).abs() <= 1.0
                && (old.origin.y - target.bounds.origin.y).abs() <= 1.0
                && (old.size.width - target.bounds.size.width).abs() <= 1.0
                && (old.size.height - target.bounds.size.height).abs() <= 1.0
        });
        if same_bounds {
            BubbleSyncAction::Noop
        } else {
            BubbleSyncAction::ResizeInPlace(target.bounds, target.side)
        }
    } else {
        BubbleSyncAction::Reopen
    }
}

fn compute_target_bubble_bounds(ws: &WorkspaceModel) -> Option<BubbleTarget> {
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
    let row_h = ws.settings.row_height.clamp(36.0, 64.0);
    let header_h = 94.0f32;
    let list_viewport_h = (ws.panel_bounds.size.height - header_h - 36.0).max(row_h);
    let row_y = (ws.selected_index as f32 * row_h - ws.panel_scroll_top)
        .clamp(0.0, (list_viewport_h - row_h).max(0.0))
        + header_h;
    let displays = ws.service.platform().current_displays();
    let placement = compute_preview_bounds(
        ws.panel_bounds,
        row_y,
        sz.width,
        sz.height,
        ws.settings.preview_mode,
        &displays,
    );
    placement.bounds.map(|bounds| BubbleTarget {
        entry_id: entry.id.clone(),
        content_version: entry.content_version,
        bounds,
        side: placement.side,
    })
}

struct BubbleOpenSpec {
    target_entry_id: EntryId,
    target_content_version: u64,
    bounds: Rect,
    side: PlacementSide,
    display_id: Option<DisplayId>,
    scale: f32,
    expected_sync_epoch: u64,
}

fn open_bubble_window_now(workspace: Entity<WorkspaceModel>, spec: BubbleOpenSpec, cx: &mut App) {
    let BubbleOpenSpec {
        target_entry_id,
        target_content_version,
        bounds: pb,
        side,
        display_id,
        scale,
        expected_sync_epoch,
    } = spec;
    let win_pb = inflate_for_shadow(pb);
    let glass_cfg = workspace.read(cx).settings.glass;
    let captured_bg = if glass_cfg.engine != GlassEngine::Solid && uses_custom_glass_backdrop() {
        capture_screen_region_rgba(win_pb, scale)
    } else {
        None
    };

    let should_proceed = workspace.update(cx, |ws, cx| {
        if ws.panel_window.is_none()
            || ws.panel_dragging
            || ws.bubble_sync_epoch != expected_sync_epoch
        {
            return false;
        }
        ws.opening_preview = true;
        ws.pending_preview_resync = false;
        ws.bubble_bounds = Some(pb);
        ws.preview_side = side;
        ws.bubble_displayed_entry_id = Some(target_entry_id);
        ws.bubble_displayed_content_version = target_content_version;
        ws.bubble_anim_phase = BubbleAnimPhase::Opening;
        ws.bubble_open_anim_epoch = ws.bubble_open_anim_epoch.wrapping_add(1);
        ws.bubble_backdrop = captured_bg;
        ws.rebuild_bubble_glass_image(cx);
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
    let defer_cloak = is_windows();
    let defer_show = is_windows() || is_macos();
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
            let raw_opt = raw_window_handle_of(window);
            if let Some(raw_handle) = raw_opt {
                preview_excluded = configure_floating_window(raw_handle, true, &glass_cfg);
                position_floating_window(raw_handle, win_pb, scale);
                window.bounds_changed(cx);
                preview_token = native_window_token(raw_handle);
                if defer_cloak {
                    prepare_cloaked_floating_window(raw_handle);
                }
            }
            let handle = window.window_handle();
            let (panel_still_open, needs_resync) = ws_bubble.update(cx, |ws, _| {
                ws.opening_preview = false;
                let resync = std::mem::take(&mut ws.pending_preview_resync);
                if ws.panel_window.is_some()
                    && !ws.panel_dragging
                    && ws.bubble_sync_epoch == expected_sync_epoch
                {
                    ws.preview_window = Some(handle);
                    ws.sync_window_open_flag();
                    ws.preview_native_token = preview_token;
                    ws.preview_capture_excluded = preview_excluded;
                    (true, resync)
                } else {
                    (false, resync)
                }
            });
            if !panel_still_open {
                window.remove_window();
            } else if defer_cloak {
                let ws_reveal = ws_bubble.clone();
                window.refresh();
                window.on_next_frame(move |window, _cx| {
                    window.on_next_frame(move |window, cx| {
                        let valid = {
                            let ws = ws_reveal.read(cx);
                            ws.panel_window.is_some()
                                && !ws.panel_dragging
                                && ws.preview_window == Some(handle)
                                && ws.bubble_sync_epoch == expected_sync_epoch
                        };
                        if valid {
                            window.bounds_changed(cx);
                            if let Some(raw_handle) = raw_window_handle_of(window) {
                                let _ = reveal_floating_window(raw_handle, false);
                            }
                        }
                    });
                });
            } else if is_macos()
                && let Some(raw_handle) = raw_opt
            {
                let _ = reveal_floating_window(raw_handle, false);
            }
            if needs_resync {
                schedule_preview_bubble_sync(ws_bubble.clone(), cx);
            }
            cx.new(|cx| PreviewBubbleView::new(ws_bubble.clone(), window, cx))
        },
    )
    .detach_and_log_err(cx);
}

/// Resizes and repositions the already-open PreviewBubble OS window in place without closing,
/// destroying, or restarting the `("bubble-open", bubble_open_anim_epoch)` entrance animation,
/// and refreshes the custom Liquid Glass backdrop immediately for the new dimensions.
fn resize_bubble_window_in_place(
    workspace: &Entity<WorkspaceModel>,
    handle: AnyWindowHandle,
    pb: Rect,
    side: PlacementSide,
    scale: f32,
    cx: &mut App,
) -> bool {
    let win_pb = inflate_for_shadow(pb);
    let repositioned = handle
        .update(cx, |_, window, cx| {
            if is_windows() || is_macos() {
                if let Some(raw_handle) = raw_window_handle_of(window) {
                    position_floating_window(raw_handle, win_pb, scale);
                }
            } else {
                window.resize(GpuiSize::new(px(win_pb.size.width), px(win_pb.size.height)));
            }
            window.bounds_changed(cx);
        })
        .is_ok();
    if !repositioned {
        return false;
    }

    workspace.update(cx, |ws, cx| {
        ws.bubble_bounds = Some(pb);
        ws.preview_side = side;

        if ws.settings.glass.engine != GlassEngine::Solid && uses_custom_glass_backdrop() {
            let spec = WindowGlassSpec {
                width: win_pb.size.width,
                height: win_pb.size.height,
                corner_radius: RADIUS_BUBBLE,
                shadow_pad: GLASS_SHADOW_PAD,
                is_dark: ws.resolved_dark,
                settings: ws.settings.glass,
                profile: RealtimeGlassProfile::FloatingPanel,
            };
            let live_img = if ws.preview_capture_excluded
                && let Some(token) = ws.preview_native_token
                && let Some(live_raw) = capture_window_backdrop_downsampled(token, 320)
            {
                synthesize_live_window_glass(live_raw, spec)
            } else {
                None
            };

            if live_img.is_some() {
                replace_render_image(&mut ws.bubble_glass_image, live_img, None, cx);
            } else if let Some(ref monitor_bg) = ws.panel_monitor_backdrop {
                let next_img = synthesize_realtime_window_glass(monitor_bg, win_pb, spec);
                replace_render_image(&mut ws.bubble_glass_image, next_img, None, cx);
            } else {
                ws.rebuild_bubble_glass_image(cx);
            }
        }

        cx.notify();
    });
    true
}

/// Synchronizes the pure content-only Liquid Glass side preview bubble with a non-flashing
/// two-phase transition:
/// - Same-entry size/position changes (e.g. translation states, provider/target-language switch,
///   or `Space` large-preview toggle) resize the existing OS window in place without replaying
///   the entrance spring animation (`bubble_open_anim_epoch`).
/// - Rapid arrow-key bursts trigger the retract animation ONCE (`bubble_close_anim_epoch`) and
///   debounce reopening by ~75ms (`bubble_sync_epoch`) until selection stabilizes.
/// - Updates arriving mid-open set `pending_preview_resync` so the bubble never stays stale.
pub fn sync_preview_bubble(workspace: Entity<WorkspaceModel>, cx: &mut App) {
    let (
        panel_open,
        panel_dragging,
        target,
        existing_preview,
        opening_preview,
        displayed_id,
        displayed_ver,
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
            ws.bubble_displayed_content_version,
            ws.bubble_bounds,
            ws.bubble_anim_phase,
            ws.target_display_id,
            ws.target_scale,
        )
    };

    if !panel_open || panel_dragging {
        let stale = workspace.update(cx, |ws, cx| {
            ws.bubble_sync_epoch = ws.bubble_sync_epoch.wrapping_add(1);
            ws.bubble_close_anim_epoch = ws.bubble_close_anim_epoch.wrapping_add(1);
            clear_bubble_state(ws, None, cx)
        });
        if let Some(handle) = stale {
            close_window_handle_safe(handle, cx);
        }
        return;
    }

    if opening_preview {
        workspace.update(cx, |ws, _| {
            ws.pending_preview_resync = true;
        });
        return;
    }

    let reopen_after_close = match decide_bubble_sync_action(
        existing_preview.is_some(),
        anim_phase,
        displayed_id.as_ref(),
        displayed_ver,
        prev_bounds,
        target.as_ref(),
    ) {
        BubbleSyncAction::Noop => return,
        BubbleSyncAction::ResizeInPlace(pb, side) => {
            if let Some(handle) = existing_preview
                && resize_bubble_window_in_place(&workspace, handle, pb, side, scale, cx)
            {
                return;
            }
            // Existing preview handle was closed externally; clean up and open fresh.
            let stale = workspace.update(cx, |ws, cx| clear_bubble_state(ws, None, cx));
            if let Some(stale_handle) = stale {
                close_window_handle_safe(stale_handle, cx);
            }
            if let Some(tgt) = target {
                let sync_epoch = workspace.update(cx, |ws, _| {
                    ws.bubble_sync_epoch = ws.bubble_sync_epoch.wrapping_add(1);
                    ws.bubble_sync_epoch
                });
                open_bubble_window_now(
                    workspace,
                    BubbleOpenSpec {
                        target_entry_id: tgt.entry_id,
                        target_content_version: tgt.content_version,
                        bounds: tgt.bounds,
                        side: tgt.side,
                        display_id,
                        scale,
                        expected_sync_epoch: sync_epoch,
                    },
                    cx,
                );
            }
            return;
        }
        BubbleSyncAction::Reopen if existing_preview.is_none() => {
            if let Some(tgt) = target {
                let sync_epoch = workspace.update(cx, |ws, _| {
                    ws.bubble_sync_epoch = ws.bubble_sync_epoch.wrapping_add(1);
                    ws.bubble_sync_epoch
                });
                open_bubble_window_now(
                    workspace,
                    BubbleOpenSpec {
                        target_entry_id: tgt.entry_id,
                        target_content_version: tgt.content_version,
                        bounds: tgt.bounds,
                        side: tgt.side,
                        display_id,
                        scale,
                        expected_sync_epoch: sync_epoch,
                    },
                    cx,
                );
            }
            return;
        }
        BubbleSyncAction::Close => false,
        BubbleSyncAction::Reopen => true,
    };

    let reduce_motion = prefers_reduced_motion();
    let close_ms = motion_duration_ms(55, reduce_motion);
    let debounce_ms = motion_duration_ms(75, reduce_motion);

    let (sync_epoch, started_closing, close_epoch) = workspace.update(cx, |ws, cx| {
        ws.bubble_sync_epoch = ws.bubble_sync_epoch.wrapping_add(1);
        let started = ws.bubble_anim_phase != BubbleAnimPhase::Closing;
        if started {
            ws.bubble_anim_phase = BubbleAnimPhase::Closing;
            ws.bubble_close_anim_epoch = ws.bubble_close_anim_epoch.wrapping_add(1);
            cx.notify();
        }
        (ws.bubble_sync_epoch, started, ws.bubble_close_anim_epoch)
    });

    if started_closing {
        let ws_close = workspace.clone();
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(close_ms))
                .await;
            cx.update(|cx| {
                let stale = ws_close.update(cx, |ws, cx| {
                    if ws.bubble_anim_phase == BubbleAnimPhase::Closing
                        && ws.bubble_close_anim_epoch == close_epoch
                    {
                        clear_bubble_state(ws, None, cx)
                    } else {
                        None
                    }
                });
                if let Some(handle) = stale {
                    close_window_handle_safe(handle, cx);
                }
            });
        })
        .detach();
    }

    if !reopen_after_close {
        return;
    }

    let ws_reopen = workspace.clone();
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(debounce_ms))
            .await;

        let closed_stale_now = cx.update(|cx| {
            let stale = ws_reopen.update(cx, |ws, cx| {
                if ws.bubble_sync_epoch == sync_epoch && ws.preview_window.is_some() {
                    clear_bubble_state(ws, None, cx)
                } else {
                    None
                }
            });
            if let Some(handle) = stale {
                close_window_handle_safe(handle, cx);
                true
            } else {
                false
            }
        });

        if closed_stale_now && uses_custom_glass_backdrop() {
            cx.background_executor()
                .timer(Duration::from_millis(12))
                .await;
        }

        cx.update(|cx| {
            let (still_valid, next_target, disp_id, sc) = {
                let ws = ws_reopen.read(cx);
                let valid = ws.panel_window.is_some()
                    && !ws.panel_dragging
                    && !ws.opening_preview
                    && ws.bubble_sync_epoch == sync_epoch;
                let tgt = if valid {
                    compute_target_bubble_bounds(ws)
                } else {
                    None
                };
                (valid, tgt, ws.target_display_id, ws.target_scale)
            };
            if still_valid && let Some(tgt) = next_target {
                open_bubble_window_now(
                    ws_reopen.clone(),
                    BubbleOpenSpec {
                        target_entry_id: tgt.entry_id,
                        target_content_version: tgt.content_version,
                        bounds: tgt.bounds,
                        side: tgt.side,
                        display_id: disp_id,
                        scale: sc,
                        expected_sync_epoch: sync_epoch,
                    },
                    cx,
                );
            }
        });
    })
    .detach();
}

/// Handles interactive dragging of the floating MainPanel window.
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

        ws.bubble_sync_epoch = ws.bubble_sync_epoch.wrapping_add(1);
        ws.bubble_close_anim_epoch = ws.bubble_close_anim_epoch.wrapping_add(1);
        if let Some(stale_preview) = clear_bubble_state(ws, None, cx) {
            close_window_handle_safe(stale_preview, cx);
        }

        if ws.settings.glass.engine != GlassEngine::Solid && uses_custom_glass_backdrop() {
            let win_rect = inflate_for_shadow(ws.panel_bounds);
            if ws.panel_capture_excluded
                && let Some(token) = ws.panel_native_token
                && let Some(live_raw) = capture_window_backdrop_downsampled(token, 320)
            {
                let luma = measure_average_luminance(&live_raw);
                ws.resolved_dark = resolve_adaptive_dark(
                    ws.settings.theme,
                    Some(luma),
                    ws.resolved_dark,
                    Some(ws.resolved_dark),
                );
                let next_img = synthesize_live_window_glass(
                    live_raw,
                    WindowGlassSpec {
                        width: win_rect.size.width,
                        height: win_rect.size.height,
                        corner_radius: RADIUS_PANEL,
                        shadow_pad: GLASS_SHADOW_PAD,
                        is_dark: ws.resolved_dark,
                        settings: ws.settings.glass,
                        profile: RealtimeGlassProfile::FloatingPanel,
                    },
                );
                replace_render_image(&mut ws.panel_glass_image, next_img, None, cx);
                cx.notify();
            } else if let Some(ref monitor_bg) = ws.panel_monitor_backdrop {
                let luma = monitor_bg.measure_region_luminance(ws.panel_bounds);
                ws.resolved_dark = resolve_adaptive_dark(
                    ws.settings.theme,
                    Some(luma),
                    ws.resolved_dark,
                    Some(ws.resolved_dark),
                );
                let next_img = synthesize_realtime_window_glass(
                    monitor_bg,
                    win_rect,
                    WindowGlassSpec {
                        width: win_rect.size.width,
                        height: win_rect.size.height,
                        corner_radius: RADIUS_PANEL,
                        shadow_pad: GLASS_SHADOW_PAD,
                        is_dark: ws.resolved_dark,
                        settings: ws.settings.glass,
                        profile: RealtimeGlassProfile::FloatingPanel,
                    },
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
                ws.notify_config_refreshed(cx);
                let displays = ws.service.platform().current_displays();
                ws.preview_side = probe_preview_side(ws.panel_bounds, &ws.settings, &displays);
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

    if is_open && forced_category.is_none() {
        dismiss_panel_with_trim(workspace, true, cx);
        return;
    }

    if is_open {
        workspace.update(cx, |ws, cx| {
            ws.idle_trim_generation = ws.idle_trim_generation.wrapping_add(1);
            if let Some(cat) = forced_category {
                ws.category = cat;
            }
            ws.panel_scroll_top = 0.0;
            ws.reload_data(false);
            cx.notify();
        });
        schedule_preview_bubble_sync(workspace, cx);
        return;
    }

    let (panel_bounds, win_bounds, target_display_id, target_scale, glass_cfg) =
        workspace.update(cx, |ws, cx| {
            ws.idle_trim_generation = ws.idle_trim_generation.wrapping_add(1);
            ws.target_context = ws.service.platform().capture_target_context();
            ws.large_preview = false;
            ws.panel_scroll_top = 0.0;
            if let Some(cat) = forced_category {
                ws.category = cat;
            }
            ws.reload_data(false);

            let displays = ws.service.platform().current_displays();
            let (caret, cursor) = ws.service.platform().caret_or_cursor_anchor();
            let desired = effective_panel_size(&ws.settings);
            let panel_rect = compute_panel_bounds(
                ws.settings.placement,
                desired,
                caret,
                cursor,
                ws.settings.last_window_pos,
                &displays,
            );
            let target_disp = find_display_for_point(
                &displays,
                Some(Point {
                    x: panel_rect.origin.x + panel_rect.size.width * 0.5,
                    y: panel_rect.origin.y + panel_rect.size.height * 0.5,
                }),
            );
            let target_native_id = display_id_from_work_area(&target_disp.id);
            let display_id = target_native_id.and_then(|raw_id| {
                cx.displays()
                    .into_iter()
                    .find(|d| u64::from(d.id()) == raw_id)
                    .map(|d| d.id())
            });
            let scale = if target_disp.scale_factor.is_finite() && target_disp.scale_factor > 0.0 {
                target_disp.scale_factor
            } else {
                1.0
            };

            ws.panel_bounds = panel_rect;
            ws.panel_open_anchor = compute_open_anchor(panel_rect, caret, cursor);
            ws.target_display_id = display_id;
            ws.target_scale = scale;
            ws.preview_side = probe_preview_side(panel_rect, &ws.settings, &displays);
            ws.opening_panel = true;

            let win_rect = inflate_for_shadow(panel_rect);
            if ws.settings.glass.engine != GlassEngine::Solid {
                ws.panel_monitor_backdrop = if uses_custom_glass_backdrop() {
                    build_monitor_glass_backdrop(target_disp.work_area, scale)
                } else {
                    None
                };
                ws.resolved_dark = resolve_adaptive_dark(
                    ws.settings.theme,
                    ws.panel_backdrop_luminance(),
                    ws.resolved_dark,
                    None,
                );
                ws.rebuild_panel_glass_image(cx);
            } else {
                ws.panel_monitor_backdrop = None;
                drop_render_image(&mut ws.panel_glass_image, None, cx);
            }

            (panel_rect, win_rect, display_id, scale, ws.settings.glass)
        });

    let bounds = Bounds::new(
        GpuiPoint::new(px(win_bounds.origin.x), px(win_bounds.origin.y)),
        GpuiSize::new(px(win_bounds.size.width), px(win_bounds.size.height)),
    );

    let ws_main = workspace.clone();
    let defer_cloak = is_windows();
    let defer_show = is_windows() || is_macos();
    // On macOS use `WindowKind::Floating` (`NSPanel` WITHOUT `NonactivatingPanel`) so activating
    // our `Accessory` app gives MainPanel real OS key-window focus over Fullscreen Spaces.
    let panel_kind = if is_macos() {
        WindowKind::Floating
    } else {
        WindowKind::PopUp
    };

    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id: target_display_id,
            titlebar: None,
            focus: !defer_show,
            show: !defer_show,
            kind: panel_kind,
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
            if let Some(raw_handle) = raw_window_handle_of(window) {
                panel_excluded = configure_floating_window(raw_handle, false, &glass_cfg);
                position_floating_window(raw_handle, win_bounds, target_scale);
                window.bounds_changed(cx);
                panel_token = native_window_token(raw_handle);
                if defer_cloak {
                    prepare_cloaked_floating_window(raw_handle);
                } else {
                    activated_sync = reveal_floating_window(raw_handle, true);
                }
            }
            if !defer_cloak && !activated_sync {
                cx.activate(true);
                window.activate_window();
            }
            let appearance = window.appearance();
            let handle = window.window_handle();
            let active_now = if defer_cloak {
                true
            } else {
                activated_sync || window.is_window_active()
            };
            ws_main.update(cx, |ws, cx| {
                ws.opening_panel = defer_cloak;
                ws.panel_window = Some(handle);
                ws.sync_window_open_flag();
                ws.panel_native_token = panel_token;
                ws.panel_capture_excluded = panel_excluded;
                ws.panel_active = active_now;
                ws.panel_bounds = panel_bounds;
                ws.last_open_instant = Some(Instant::now());
                if !defer_cloak {
                    ws.panel_revealed_epoch = ws.panel_revealed_epoch.wrapping_add(1);
                }
                ws.sync_resolved_appearance(appearance, cx);
            });
            if defer_cloak {
                let ws_reveal = ws_main.clone();
                window.refresh();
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
                        let revealed_active = raw_window_handle_of(window)
                            .is_some_and(|raw| reveal_floating_window(raw, true));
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
}

/// P08 / D15 / D17 Dual-Window Focus Coordination.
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
                dismiss_panel_with_trim(workspace.clone(), false, cx);
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use snipark_domain::{ImageAttachment, Representation};

    fn make_entry(kind: ContentKind, text: &str) -> Entry {
        let now = Utc::now();
        Entry {
            id: EntryId::new(),
            kind,
            payload_hash: "hash".into(),
            summary: text.to_string(),
            char_count: text.chars().count(),
            line_count: text.lines().count().max(1),
            byte_size: text.len() as u64,
            pinned: false,
            favorited: false,
            locked: false,
            is_sensitive: false,
            content_version: 1,
            created_at: now,
            last_copied_at: now,
            representations: vec![Representation::plain_text(text)],
            occurrences: Vec::new(),
            category_ids: Vec::new(),
            ocr_text: None,
        }
    }

    #[test]
    fn short_plain_text_skips_bubble_while_long_rich_and_images_show_bubble() {
        let short = make_entry(ContentKind::Text, "hello world");
        assert!(!should_show_floating_bubble(
            PreviewDisplayMode::FloatingBubble,
            PlacementSide::Right,
            Some(&short),
            &TranslationViewState::Idle,
            false
        ));
        assert!(should_show_floating_bubble(
            PreviewDisplayMode::FloatingBubble,
            PlacementSide::Right,
            Some(&short),
            &TranslationViewState::Idle,
            true
        ));

        let long = make_entry(ContentKind::Text, &"a".repeat(80));
        assert!(should_show_floating_bubble(
            PreviewDisplayMode::FloatingBubble,
            PlacementSide::Right,
            Some(&long),
            &TranslationViewState::Idle,
            false
        ));

        let mut img = make_entry(ContentKind::Image, "Image");
        img.representations = vec![Representation::image_ref(ImageAttachment {
            attachment_id: "att-1".into(),
            rel_path: "x.png".into(),
            mime: "image/png".into(),
            width: 800,
            height: 600,
            byte_size: 4096,
            sha256: "deadbeef".into(),
        })];
        assert!(should_show_floating_bubble(
            PreviewDisplayMode::FloatingBubble,
            PlacementSide::Left,
            Some(&img),
            &TranslationViewState::Idle,
            false
        ));
    }

    #[test]
    fn weighted_line_estimate_accounts_for_cjk_wide_glyphs_and_large_preview_expands() {
        let cjk = "这是一段用于测试中文换行高度计算的剪贴板预览文本内容".repeat(4);
        assert!(estimate_weighted_lines(&cjk, 30.0) >= 6);

        let entry = make_entry(ContentKind::Text, &cjk.repeat(6));
        let normal = compute_adaptive_bubble_size(
            &entry,
            &TranslationViewState::Idle,
            false,
            340.0,
            Path::new("."),
        );
        let large = compute_adaptive_bubble_size(
            &entry,
            &TranslationViewState::Idle,
            true,
            340.0,
            Path::new("."),
        );
        assert!(large.height > normal.height);
        assert!(large.height <= 440.0);
    }

    #[test]
    fn row_height_constant_matches_domain_default() {
        assert!(
            (AppSettings::default().row_height - crate::shared::theme::DEFAULT_ROW_HEIGHT).abs()
                < 0.01
        );
    }

    #[test]
    fn color_and_timestamp_entries_open_bubble_with_compact_size() {
        let color = make_entry(ContentKind::Text, "#2563EB");
        assert!(should_show_floating_bubble(
            PreviewDisplayMode::FloatingBubble,
            PlacementSide::Right,
            Some(&color),
            &TranslationViewState::Idle,
            false
        ));
        let color_size = compute_adaptive_bubble_size(
            &color,
            &TranslationViewState::Idle,
            false,
            328.0,
            Path::new("."),
        );
        assert!(color_size.height >= 160.0 && color_size.height <= 200.0);

        let code_color = make_entry(ContentKind::Code, "rgb(37, 99, 235)");
        let code_color_size = compute_adaptive_bubble_size(
            &code_color,
            &TranslationViewState::Idle,
            false,
            328.0,
            Path::new("."),
        );
        assert_eq!(code_color_size, color_size);

        let ts = make_entry(ContentKind::Text, "1700000000");
        assert!(should_show_floating_bubble(
            PreviewDisplayMode::FloatingBubble,
            PlacementSide::Right,
            Some(&ts),
            &TranslationViewState::Idle,
            false
        ));
    }

    #[test]
    fn translation_and_image_ocr_bubbles_reserve_full_header_and_text_room() {
        let entry = make_entry(ContentKind::Text, "Hello world");
        let loading = compute_adaptive_bubble_size(
            &entry,
            &TranslationViewState::Loading {
                request_id: "req-1".into(),
                provider: TranslationProvider::Bing,
                target_lang_code: "zh-CN".into(),
            },
            false,
            328.0,
            Path::new("."),
        );
        assert!(loading.width >= 380.0 && loading.height >= 190.0);

        let err_sz = compute_adaptive_bubble_size(
            &entry,
            &TranslationViewState::Error {
                message: "rate limited".into(),
                provider: TranslationProvider::Google,
                retryable: true,
            },
            false,
            328.0,
            Path::new("."),
        );
        assert!(err_sz.width >= 380.0 && err_sz.height >= 248.0);

        let translated = compute_adaptive_bubble_size(
            &entry,
            &TranslationViewState::Translated {
                text: "这是一段翻译测试结果".repeat(12),
                provider: TranslationProvider::Bing,
                target_lang_code: "zh-CN".into(),
            },
            false,
            328.0,
            Path::new("."),
        );
        assert!(translated.width >= 380.0 && translated.height >= 230.0);
        assert!(translated.height <= 440.0);

        let mut img = make_entry(ContentKind::Image, "");
        img.representations = vec![Representation::image_ref(ImageAttachment {
            attachment_id: "att-ocr".into(),
            rel_path: "sample.png".into(),
            mime: "image/png".into(),
            width: 1200,
            height: 800,
            byte_size: 4096,
            sha256: "abc".into(),
        })];
        img.ocr_text = Some("第一行识别文本\n第二行识别文本\n第三行识别文本\n第四行识别文本\n第五行识别文本\n第六行识别文本".into());
        let img_ocr = compute_adaptive_bubble_size(
            &img,
            &TranslationViewState::Idle,
            false,
            328.0,
            Path::new("."),
        );
        assert!(img_ocr.width >= 388.0);
        assert!(img_ocr.height >= 360.0 && img_ocr.height <= 440.0);
    }

    #[test]
    fn bubble_sync_action_handles_noop_resize_in_place_reopen_and_close() {
        let id_a = EntryId("entry-a".into());
        let id_b = EntryId("entry-b".into());
        let base_bounds = Rect::new(520.0, 140.0, 328.0, 140.0);
        let target_a = BubbleTarget {
            entry_id: id_a.clone(),
            content_version: 1,
            bounds: base_bounds,
            side: PlacementSide::Right,
        };

        // No existing window
        assert_eq!(
            decide_bubble_sync_action(false, BubbleAnimPhase::Idle, None, 0, None, None),
            BubbleSyncAction::Noop
        );
        assert_eq!(
            decide_bubble_sync_action(false, BubbleAnimPhase::Idle, None, 0, None, Some(&target_a)),
            BubbleSyncAction::Reopen
        );

        // Same entry + bounds within 1.0px tolerance -> Noop
        let jittered = BubbleTarget {
            bounds: Rect::new(520.5, 139.5, 328.4, 140.8),
            ..target_a.clone()
        };
        assert_eq!(
            decide_bubble_sync_action(
                true,
                BubbleAnimPhase::Opening,
                Some(&id_a),
                1,
                Some(base_bounds),
                Some(&jittered),
            ),
            BubbleSyncAction::Noop
        );

        // Same entry + changed height/width -> ResizeInPlace (no close/reopen or entrance replay)
        let taller_bounds = Rect::new(520.0, 140.0, 380.0, 260.0);
        let taller_target = BubbleTarget {
            bounds: taller_bounds,
            ..target_a.clone()
        };
        assert_eq!(
            decide_bubble_sync_action(
                true,
                BubbleAnimPhase::Opening,
                Some(&id_a),
                1,
                Some(base_bounds),
                Some(&taller_target),
            ),
            BubbleSyncAction::ResizeInPlace(taller_bounds, PlacementSide::Right)
        );

        // Same entry + flipped side -> ResizeInPlace carrying updated side
        let left_bounds = Rect::new(80.0, 140.0, 380.0, 260.0);
        let left_target = BubbleTarget {
            bounds: left_bounds,
            side: PlacementSide::Left,
            ..target_a.clone()
        };
        assert_eq!(
            decide_bubble_sync_action(
                true,
                BubbleAnimPhase::Idle,
                Some(&id_a),
                1,
                Some(base_bounds),
                Some(&left_target),
            ),
            BubbleSyncAction::ResizeInPlace(left_bounds, PlacementSide::Left)
        );

        // Different entry -> Reopen
        let target_b = BubbleTarget {
            entry_id: id_b,
            content_version: 1,
            bounds: base_bounds,
            side: PlacementSide::Right,
        };
        assert_eq!(
            decide_bubble_sync_action(
                true,
                BubbleAnimPhase::Opening,
                Some(&id_a),
                1,
                Some(base_bounds),
                Some(&target_b),
            ),
            BubbleSyncAction::Reopen
        );

        // Same entry with bumped content_version -> Reopen
        let target_a_v2 = BubbleTarget {
            content_version: 2,
            ..target_a.clone()
        };
        assert_eq!(
            decide_bubble_sync_action(
                true,
                BubbleAnimPhase::Opening,
                Some(&id_a),
                1,
                Some(base_bounds),
                Some(&target_a_v2),
            ),
            BubbleSyncAction::Reopen
        );

        // Closing phase -> Reopen even if target matches previous entry
        assert_eq!(
            decide_bubble_sync_action(
                true,
                BubbleAnimPhase::Closing,
                Some(&id_a),
                1,
                Some(base_bounds),
                Some(&target_a),
            ),
            BubbleSyncAction::Reopen
        );
        assert_eq!(
            decide_bubble_sync_action(
                true,
                BubbleAnimPhase::Closing,
                Some(&id_a),
                1,
                Some(base_bounds),
                Some(&taller_target),
            ),
            BubbleSyncAction::Reopen
        );

        // No target with existing preview -> Close
        assert_eq!(
            decide_bubble_sync_action(
                true,
                BubbleAnimPhase::Opening,
                Some(&id_a),
                1,
                Some(base_bounds),
                None,
            ),
            BubbleSyncAction::Close
        );
        assert_eq!(
            decide_bubble_sync_action(
                true,
                BubbleAnimPhase::Closing,
                Some(&id_a),
                1,
                Some(base_bounds),
                None,
            ),
            BubbleSyncAction::Close
        );
    }

    #[test]
    fn translation_and_provider_switch_resize_existing_bubble_in_place() {
        let entry = make_entry(
            ContentKind::Text,
            "This is a long clipboard entry that already opens the floating preview bubble before translation.",
        );
        let states = [
            TranslationViewState::Idle,
            TranslationViewState::Loading {
                request_id: "req-1".into(),
                provider: TranslationProvider::Bing,
                target_lang_code: "zh-CN".into(),
            },
            TranslationViewState::Translated {
                text: "这是一段较长的翻译结果文本，用于验证翻译完成后的高度变化。".repeat(6),
                provider: TranslationProvider::Bing,
                target_lang_code: "zh-CN".into(),
            },
            TranslationViewState::Loading {
                request_id: "req-2".into(),
                provider: TranslationProvider::Google,
                target_lang_code: "ja".into(),
            },
            TranslationViewState::Translated {
                text: "翻訳結果".into(),
                provider: TranslationProvider::Google,
                target_lang_code: "ja".into(),
            },
            TranslationViewState::Error {
                message: "timeout".into(),
                provider: TranslationProvider::Google,
                retryable: true,
            },
        ];

        let mut prev_bounds: Option<Rect> = None;
        for state in &states {
            let sz = compute_adaptive_bubble_size(&entry, state, false, 328.0, Path::new("."));
            let next_bounds = Rect::new(540.0, 120.0, sz.width, sz.height);
            let target = BubbleTarget {
                entry_id: entry.id.clone(),
                content_version: entry.content_version,
                bounds: next_bounds,
                side: PlacementSide::Right,
            };
            if let Some(old) = prev_bounds {
                let action = decide_bubble_sync_action(
                    true,
                    BubbleAnimPhase::Opening,
                    Some(&entry.id),
                    entry.content_version,
                    Some(old),
                    Some(&target),
                );
                assert!(
                    matches!(
                        action,
                        BubbleSyncAction::ResizeInPlace(_, _) | BubbleSyncAction::Noop
                    ),
                    "same-entry translation transition must never close/reopen bubble, got {action:?}"
                );
            }
            prev_bounds = Some(next_bounds);
        }
    }
}
