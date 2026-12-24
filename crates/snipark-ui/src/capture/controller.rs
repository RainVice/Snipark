use std::collections::HashMap;
use std::fs;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::Utc;
use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, Entity, Point as GpuiPoint,
    Size as GpuiSize, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, px,
};
use raw_window_handle::HasWindowHandle;
use snipark_capture::{
    AnnotationDocument, AnnotationTool, DEFAULT_PALETTE, DisplaySnapshot, OcrEnginePort, OcrError,
    OcrResult, PermissionState, PinClipboardContent, PinContent, PinId, PinItemState, PixelBuffer,
    PixelRect, RgbaColor, SaveFileDialogPort, ScreenCapturePort, ScrollStitcher, StitchConfig,
    StitchStepOutcome, parse_color_pin_text,
};
use snipark_domain::{
    CaptureSettings, EntryId, GlassSettings, Point, Rect, ResolvedLocale, ThemeMode,
};
use snipark_i18n::{TextKey, t, t_args};
use snipark_platform::{
    configure_capture_overlay_window, configure_pin_window, display_id_from_work_area,
    write_png_to_os_clipboard,
};

use crate::capture::overlay_view::CaptureOverlayView;
use crate::capture::pin_view::PinWindowView;
use crate::shared::theme::ThemeTokens;
use crate::shared::translation::{
    InlineTranslationState, SharedTranslator, TranslationPreflight, format_translation_error,
};

pub type StoreImageCallback = Rc<dyn Fn(PixelBuffer, bool, &mut App)>;
pub type CopyTextCallback = Rc<dyn Fn(String, &mut App)>;
pub type AttachOcrCallback = Rc<dyn Fn(EntryId, u64, String, String, &mut App)>;
pub type UnitActionCallback = Rc<dyn Fn(&mut App)>;
pub type ToastCallback = Rc<dyn Fn(String, bool, &mut App)>;
pub type ExcludeTokensProvider = Rc<dyn Fn(&App) -> Vec<usize>>;

/// Narrow upward host callbacks implemented exclusively by `app_controller.rs`.
/// `capture/` NEVER imports `clipboard/`, `ClipboardService`, `WorkspaceModel`, or `snipark-storage`.
#[derive(Clone)]
pub struct CaptureHostCallbacks {
    pub on_store_and_optionally_copy_image: StoreImageCallback,
    pub on_copy_text: CopyTextCallback,
    pub on_attach_ocr: AttachOcrCallback,
    pub on_accept_translation_consent: UnitActionCallback,
    pub on_open_settings: UnitActionCallback,
    pub on_toast: ToastCallback,
    pub exclude_tokens_provider: ExcludeTokensProvider,
}

/// Platform and shared service bundle injected into `CaptureCoordinator`.
pub struct CapturePorts {
    pub capture: Arc<dyn ScreenCapturePort>,
    pub ocr: Arc<dyn OcrEnginePort>,
    pub save_dialog: Arc<dyn SaveFileDialogPort>,
    pub translator: Arc<SharedTranslator>,
}

struct OverlayWindowEntry {
    handle: AnyWindowHandle,
    _view: Entity<CaptureOverlayView>,
}

struct PinWindowEntry {
    handle: AnyWindowHandle,
    view: Entity<PinWindowView>,
}

/// Manages per-monitor fullscreen screenshot overlays, scrolling stitching loops,
/// always-on-top pin windows (image/text/color), and local OCR tasks.
pub struct CaptureCoordinator {
    pub capture_port: Arc<dyn ScreenCapturePort>,
    pub ocr_engine: Arc<dyn OcrEnginePort>,
    pub save_dialog: Arc<dyn SaveFileDialogPort>,
    pub translator: Arc<SharedTranslator>,
    pub callbacks: CaptureHostCallbacks,

    pub settings: CaptureSettings,
    pub locale: ResolvedLocale,
    pub theme_mode: ThemeMode,
    pub glass: GlassSettings,

    overlays: Vec<OverlayWindowEntry>,
    pins: HashMap<PinId, PinWindowEntry>,
    next_pin_id: u64,

    // Shared tool preferences remembered across screenshot & pin sessions
    pub last_tool: AnnotationTool,
    pub last_color: RgbaColor,
    pub last_stroke_width: f32,

    // Active scrolling capture cancellation flag
    scroll_stop_flag: Option<Arc<AtomicBool>>,
    scroll_auto_flag: Option<Arc<AtomicBool>>,
    scroll_active_view: Option<Entity<CaptureOverlayView>>,

    permission_window: Option<AnyWindowHandle>,
    overlay_epoch: u64,
}

impl CaptureCoordinator {
    pub fn new(
        ports: CapturePorts,
        settings: CaptureSettings,
        locale: ResolvedLocale,
        theme_mode: ThemeMode,
        glass: GlassSettings,
        callbacks: CaptureHostCallbacks,
    ) -> Self {
        Self {
            capture_port: ports.capture,
            ocr_engine: ports.ocr,
            save_dialog: ports.save_dialog,
            translator: ports.translator,
            callbacks,
            settings,
            locale,
            theme_mode,
            glass,
            overlays: Vec::new(),
            pins: HashMap::new(),
            next_pin_id: 1,
            last_tool: AnnotationTool::Rect,
            last_color: DEFAULT_PALETTE[0],
            last_stroke_width: 3.0,
            scroll_stop_flag: None,
            scroll_auto_flag: None,
            scroll_active_view: None,
            permission_window: None,
            overlay_epoch: 0,
        }
    }

    pub fn sync_preferences(
        &mut self,
        settings: CaptureSettings,
        locale: ResolvedLocale,
        theme_mode: ThemeMode,
        glass: GlassSettings,
        cx: &mut Context<Self>,
    ) {
        self.settings = settings;
        self.locale = locale;
        self.theme_mode = theme_mode;
        self.glass = glass;
        for entry in self.pins.values() {
            entry.view.update(cx, |v, cx| {
                v.sync_appearance(locale, theme_mode, cx);
            });
        }
        cx.notify();
    }

    pub fn has_overlays_open(&self) -> bool {
        !self.overlays.is_empty()
    }

    pub fn has_pins_open(&self) -> bool {
        !self.pins.is_empty()
    }

    /// Starts a full multi-monitor screenshot session (`Ctrl+1`).
    /// Captures all displays FIRST, then opens one independent borderless fullscreen overlay per monitor (`D09`).
    pub fn start_screenshot(&mut self, cx: &mut Context<Self>) {
        if !self.overlays.is_empty() {
            self.close_all_overlays(cx);
            return;
        }

        if self.capture_port.permission_state() == PermissionState::Denied {
            self.open_permission_prompt(cx);
            return;
        }

        let exclude_tokens = if self.settings.exclude_snipark_windows {
            (self.callbacks.exclude_tokens_provider)(cx)
        } else {
            Vec::new()
        };

        let displays = match self.capture_port.capture_all_displays(&exclude_tokens) {
            Ok(d) => d,
            Err(snipark_capture::CaptureError::PermissionDenied) => {
                self.open_permission_prompt(cx);
                return;
            }
            Err(err) => {
                let msg = t_args(
                    self.locale,
                    TextKey::ToastScreenshotFailed,
                    &[("error", &err.to_string())],
                );
                (self.callbacks.on_toast)(msg, true, cx);
                return;
            }
        };

        let own_pid = std::process::id();
        let windows = Arc::new(self.capture_port.list_visible_windows(own_pid));
        let coord = cx.entity();
        let expected_epoch = self.overlay_epoch;

        for (idx, disp) in displays.into_iter().enumerate() {
            let display_id = display_id_from_work_area(&disp.id).map(gpui::DisplayId::from);
            let bounds = Bounds {
                origin: GpuiPoint {
                    x: px(disp.logical_bounds.origin.x),
                    y: px(disp.logical_bounds.origin.y),
                },
                size: GpuiSize {
                    width: px(disp.logical_bounds.size.width),
                    height: px(disp.logical_bounds.size.height),
                },
            };

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                display_id,
                titlebar: None,
                focus: idx == 0,
                show: true,
                kind: WindowKind::PopUp,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Opaque,
                ..Default::default()
            };

            let snap_windows = windows.clone();
            let coord_for_view = coord.clone();
            let settings = self.settings.clone();
            let locale = self.locale;
            let theme_mode = self.theme_mode;
            let initial_tool = self.last_tool;
            let initial_color = self.last_color;
            let initial_stroke = self.last_stroke_width;

            cx.open_window(options, move |window, cx| {
                if let Ok(raw) = HasWindowHandle::window_handle(window) {
                    configure_capture_overlay_window(raw.as_raw());
                }
                let view = cx.new(|cx| {
                    CaptureOverlayView::new(
                        coord_for_view.clone(),
                        disp,
                        snap_windows,
                        settings,
                        locale,
                        theme_mode,
                        initial_tool,
                        initial_color,
                        initial_stroke,
                        false,
                        None,
                        cx,
                    )
                });
                let handle = gpui::Window::window_handle(window);
                let still_active = coord_for_view.update(cx, |c, _| {
                    if c.overlay_epoch == expected_epoch {
                        c.overlays.push(OverlayWindowEntry {
                            handle,
                            _view: view.clone(),
                        });
                        true
                    } else {
                        false
                    }
                });
                if !still_active {
                    window.remove_window();
                }
                view
            })
            .detach();
        }
    }

    /// Opens the annotation/export editor directly on an existing image (`G07`: re-annotate history image).
    pub fn open_editor_for_image(
        &mut self,
        image: PixelBuffer,
        source_ref: Option<(EntryId, u64)>,
        cx: &mut Context<Self>,
    ) {
        self.close_all_overlays(cx);
        let disp_w = (image.width as f32).clamp(320.0, 1440.0);
        let disp_h = (image.height as f32).clamp(240.0, 900.0);
        let snap = DisplaySnapshot {
            id: "editor".into(),
            logical_bounds: Rect::new(80.0, 60.0, disp_w, disp_h),
            scale_factor: (image.width as f32 / disp_w).max(1.0),
            is_primary: true,
            image,
        };
        let bounds = Bounds {
            origin: GpuiPoint {
                x: px(snap.logical_bounds.origin.x),
                y: px(snap.logical_bounds.origin.y),
            },
            size: GpuiSize {
                width: px(snap.logical_bounds.size.width),
                height: px(snap.logical_bounds.size.height),
            },
        };
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            focus: true,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: true,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Opaque,
            ..Default::default()
        };
        let coord = cx.entity();
        let expected_epoch = self.overlay_epoch;
        let settings = self.settings.clone();
        let locale = self.locale;
        let theme_mode = self.theme_mode;
        let initial_tool = self.last_tool;
        let initial_color = self.last_color;
        let initial_stroke = self.last_stroke_width;
        cx.open_window(options, move |window, cx| {
            if let Ok(raw) = HasWindowHandle::window_handle(window) {
                configure_capture_overlay_window(raw.as_raw());
            }
            let view = cx.new(|cx| {
                CaptureOverlayView::new(
                    coord.clone(),
                    snap,
                    Arc::new(Vec::new()),
                    settings,
                    locale,
                    theme_mode,
                    initial_tool,
                    initial_color,
                    initial_stroke,
                    true,
                    source_ref,
                    cx,
                )
            });
            let handle = gpui::Window::window_handle(window);
            let still_active = coord.update(cx, |c, _| {
                if c.overlay_epoch == expected_epoch {
                    c.overlays.push(OverlayWindowEntry {
                        handle,
                        _view: view.clone(),
                    });
                    true
                } else {
                    false
                }
            });
            if !still_active {
                window.remove_window();
            }
            view
        })
        .detach();
    }

    pub fn close_all_overlays(&mut self, cx: &mut Context<Self>) {
        self.overlay_epoch = self.overlay_epoch.wrapping_add(1);
        self.stop_scroll_capture();
        let drained = std::mem::take(&mut self.overlays);
        for entry in drained {
            let h = entry.handle;
            cx.defer(move |cx| {
                let _ = h.update(cx, |_, window, _| {
                    window.remove_window();
                });
            });
        }
        cx.notify();
    }

    /// Reads OS clipboard directly (`Ctrl+2`) and pins image, color swatch, or text without calling `ClipboardService`.
    pub fn pin_from_os_clipboard(&mut self, cx: &mut Context<Self>) {
        match self.capture_port.read_os_clipboard_for_pin() {
            Ok(Some(PinClipboardContent::Image(buf))) => {
                self.create_pin(PinContent::Image(buf), None, None, cx);
            }
            Ok(Some(PinClipboardContent::Text(text))) => {
                if let Some((hex, r, g, b)) = parse_color_pin_text(&text) {
                    self.create_pin(PinContent::Color { hex, r, g, b }, None, None, cx);
                } else {
                    self.create_pin(PinContent::Text(text), None, None, cx);
                }
            }
            Ok(None) => {
                let msg = t(self.locale, TextKey::PinClipboardEmpty).to_string();
                (self.callbacks.on_toast)(msg, false, cx);
            }
            Err(err) => {
                let msg = t_args(
                    self.locale,
                    TextKey::ToastScreenshotFailed,
                    &[("error", &err.to_string())],
                );
                (self.callbacks.on_toast)(msg, true, cx);
            }
        }
    }

    pub fn pin_image(
        &mut self,
        image: PixelBuffer,
        anchor: Option<Rect>,
        source_ref: Option<(EntryId, u64)>,
        cx: &mut Context<Self>,
    ) {
        self.create_pin(PinContent::Image(image), anchor, source_ref, cx);
    }

    pub fn create_pin(
        &mut self,
        content: PinContent,
        anchor: Option<Rect>,
        source_ref: Option<(EntryId, u64)>,
        cx: &mut Context<Self>,
    ) {
        let id = PinId(self.next_pin_id);
        self.next_pin_id = self.next_pin_id.saturating_add(1);

        let (base_w, base_h) = match &content {
            PinContent::Image(buf) => {
                let max_w = 720.0f32;
                let max_h = 540.0f32;
                let mut w = buf.width as f32;
                let mut h = buf.height as f32;
                if w > max_w || h > max_h {
                    let s = (max_w / w.max(1.0)).min(max_h / h.max(1.0));
                    w = (w * s).round();
                    h = (h * s).round();
                }
                (w.max(64.0), h.max(48.0))
            }
            PinContent::Text(t) => {
                let lines = t.lines().count().clamp(1, 14) as f32;
                let longest = t.lines().map(|l| l.chars().count()).max().unwrap_or(10) as f32;
                (
                    (longest * 8.5 + 32.0).clamp(180.0, 440.0),
                    (lines * 21.0 + 28.0).clamp(72.0, 340.0),
                )
            }
            PinContent::Color { .. } => (188.0, 128.0),
        };

        let offset = (self.pins.len() as f32 % 6.0) * 24.0;
        let bounds_rect = anchor
            .map(|a| Rect::new(a.origin.x, a.origin.y, base_w, base_h))
            .unwrap_or_else(|| Rect::new(180.0 + offset, 160.0 + offset, base_w, base_h));

        let (src_id, src_ver) = match source_ref {
            Some((e, v)) => (Some(e), Some(v)),
            None => (None, None),
        };

        let item = PinItemState {
            id,
            content,
            bounds: bounds_rect,
            base_size: (base_w, base_h),
            scale: 1.0,
            opacity: 1.0,
            click_through: false,
            annotations: AnnotationDocument::new(),
            ocr_result: None,
            source_entry_id: src_id,
            source_entry_version: src_ver,
            created_at: Utc::now(),
        };

        let gpui_bounds = Bounds {
            origin: GpuiPoint {
                x: px(bounds_rect.origin.x),
                y: px(bounds_rect.origin.y),
            },
            size: GpuiSize {
                width: px(bounds_rect.size.width),
                height: px(bounds_rect.size.height),
            },
        };
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(gpui_bounds)),
            titlebar: None,
            focus: false,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: true,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };

        let coord = cx.entity();
        let locale = self.locale;
        let theme_mode = self.theme_mode;
        let dbl_close = self.settings.pin_double_click_closes;

        cx.open_window(options, move |window, cx| {
            if let Ok(raw) = HasWindowHandle::window_handle(window) {
                configure_pin_window(raw.as_raw(), 1.0, false);
            }
            let view = cx.new(|cx| {
                PinWindowView::new(coord.clone(), item, locale, theme_mode, dbl_close, cx)
            });
            let handle = gpui::Window::window_handle(window);
            coord.update(cx, |c, cx| {
                c.pins.insert(
                    id,
                    PinWindowEntry {
                        handle,
                        view: view.clone(),
                    },
                );
                let msg = t(c.locale, TextKey::ToastPinCreated).to_string();
                (c.callbacks.on_toast)(msg, false, cx);
                cx.notify();
            });
            view
        })
        .detach();
        cx.notify();
    }

    pub fn close_pin(&mut self, id: PinId, cx: &mut Context<Self>) {
        if let Some(entry) = self.pins.remove(&id) {
            let h = entry.handle;
            cx.defer(move |cx| {
                let _ = h.update(cx, |_, window, _| {
                    window.remove_window();
                });
            });
        }
        cx.notify();
    }

    pub fn close_all_pins(&mut self, cx: &mut Context<Self>) {
        let count = self.pins.len();
        let drained: Vec<PinWindowEntry> = self.pins.drain().map(|(_, v)| v).collect();
        for entry in drained {
            let h = entry.handle;
            cx.defer(move |cx| {
                let _ = h.update(cx, |_, window, _| {
                    window.remove_window();
                });
            });
        }
        if count > 0 {
            let msg = t(self.locale, TextKey::ToastPinsClosed).to_string();
            (self.callbacks.on_toast)(msg, false, cx);
        }
        cx.notify();
    }

    pub fn restore_click_through_all(&mut self, cx: &mut Context<Self>) {
        let handles: Vec<(AnyWindowHandle, Entity<PinWindowView>)> = self
            .pins
            .values()
            .map(|e| (e.handle, e.view.clone()))
            .collect();
        for (h, view) in handles {
            cx.defer(move |cx| {
                let _ = h.update(cx, |_, window, cx| {
                    let opacity = view.update(cx, |v, cx| {
                        v.set_click_through(false, cx);
                        v.opacity()
                    });
                    if let Ok(raw) = HasWindowHandle::window_handle(window) {
                        configure_pin_window(raw.as_raw(), opacity, false);
                    }
                });
            });
        }
        let msg = t(self.locale, TextKey::ToastPinsRestored).to_string();
        (self.callbacks.on_toast)(msg, false, cx);
    }

    pub fn handle_copy_image(
        &mut self,
        image: PixelBuffer,
        close_overlay: bool,
        cx: &mut Context<Self>,
    ) {
        (self.callbacks.on_store_and_optionally_copy_image)(image, true, cx);
        let msg = t(self.locale, TextKey::ToastScreenshotCopied).to_string();
        (self.callbacks.on_toast)(msg, false, cx);
        if close_overlay && self.settings.copy_closes_overlay {
            self.close_all_overlays(cx);
        }
    }

    pub fn handle_save_image(
        &mut self,
        image: PixelBuffer,
        close_overlay: bool,
        cx: &mut Context<Self>,
    ) {
        let fmt = self.settings.save_format;
        let suggested = format!("Snipark_{}", Utc::now().format("%Y%m%d_%H%M%S"));
        let path_opt = self.save_dialog.pick_save_path(
            &suggested,
            fmt,
            self.settings.default_save_dir.as_deref(),
        );
        let Some(path) = path_opt else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        match image
            .encode(fmt)
            .and_then(|bytes| fs::write(&path, bytes).map_err(snipark_capture::CaptureError::Io))
        {
            Ok(()) => {
                // Save only does NOT overwrite clipboard (`G04`), but records in history once.
                (self.callbacks.on_store_and_optionally_copy_image)(image, false, cx);
                let msg = t_args(
                    self.locale,
                    TextKey::ToastScreenshotSaved,
                    &[("path", &path.to_string_lossy())],
                );
                (self.callbacks.on_toast)(msg, false, cx);
                if close_overlay {
                    self.close_all_overlays(cx);
                }
            }
            Err(err) => {
                let msg = t_args(
                    self.locale,
                    TextKey::ToastScreenshotSaveFailed,
                    &[("error", &err.to_string())],
                );
                (self.callbacks.on_toast)(msg, true, cx);
            }
        }
    }

    pub fn copy_raw_text(&self, text: String, notify_label: TextKey, cx: &mut Context<Self>) {
        (self.callbacks.on_copy_text)(text, cx);
        let msg = t(self.locale, notify_label).to_string();
        (self.callbacks.on_toast)(msg, false, cx);
    }

    pub fn copy_raw_png_direct(&self, image: &PixelBuffer, cx: &mut Context<Self>) {
        if let Ok(png) = image.to_png() {
            let _ = write_png_to_os_clipboard(&png);
            let msg = t(self.locale, TextKey::ToastScreenshotCopied).to_string();
            (self.callbacks.on_toast)(msg, false, cx);
        }
    }

    /// Runs zero-bloat native OCR on a background thread and invokes `on_done` on the UI thread.
    pub fn run_ocr_async(
        &self,
        image: PixelBuffer,
        attach_to_entry: Option<(EntryId, u64)>,
        skip_auto_copy: bool,
        on_done: impl FnOnce(Option<OcrResult>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let engine = self.ocr_engine.clone();
        let locale = self.locale;
        let auto_copy = self.settings.ocr_auto_copy && !skip_auto_copy;
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { engine.recognize(&image) })
                .await;
            let _ = this.update(cx, |coord, cx| match res {
                Ok(ocr) if !ocr.is_empty() => {
                    if let Some((entry_id, ver)) = attach_to_entry {
                        (coord.callbacks.on_attach_ocr)(
                            entry_id,
                            ver,
                            ocr.full_text.clone(),
                            ocr.engine_id.clone(),
                            cx,
                        );
                    }
                    if auto_copy {
                        (coord.callbacks.on_copy_text)(ocr.full_text.clone(), cx);
                        let msg = t(locale, TextKey::ToastOcrCopied).to_string();
                        (coord.callbacks.on_toast)(msg, false, cx);
                    }
                    on_done(Some(ocr), cx);
                }
                Ok(_) => {
                    let msg = t(locale, TextKey::ToastOcrEmpty).to_string();
                    (coord.callbacks.on_toast)(msg, false, cx);
                    on_done(None, cx);
                }
                Err(OcrError::Unavailable) => {
                    let msg = t(locale, TextKey::ToastOcrUnavailable).to_string();
                    (coord.callbacks.on_toast)(msg, true, cx);
                    on_done(None, cx);
                }
                Err(err) => {
                    let msg = t_args(
                        locale,
                        TextKey::ToastOcrFailed,
                        &[("error", &err.to_string())],
                    );
                    (coord.callbacks.on_toast)(msg, true, cx);
                    on_done(None, cx);
                }
            });
        })
        .detach();
    }

    /// Translates OCR/pin text directly via `SharedTranslator` on a background thread.
    /// Never writes to OS clipboard, never inserts clipboard history, and never opens the clipboard panel.
    pub fn translate_text_async(
        &self,
        text: String,
        on_state: impl Fn(InlineTranslationState, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let locale = self.locale;
        match self.translator.preflight(locale) {
            TranslationPreflight::OfflineBlocked(message) => {
                on_state(
                    InlineTranslationState::Error {
                        message,
                        needs_config: false,
                        retryable: false,
                    },
                    cx,
                );
                return;
            }
            TranslationPreflight::NotConfigured(message) => {
                on_state(
                    InlineTranslationState::Error {
                        message,
                        needs_config: true,
                        retryable: false,
                    },
                    cx,
                );
                return;
            }
            TranslationPreflight::NeedsConsent { endpoint } => {
                on_state(InlineTranslationState::NeedsConsent { endpoint }, cx);
                return;
            }
            TranslationPreflight::Ready => {}
        }

        on_state(InlineTranslationState::Loading, cx);
        let translator = self.translator.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { translator.translate_blocking(text, locale) })
                .await;
            let _ = this.update(cx, |_coord, cx| match res {
                Ok(resp) => {
                    on_state(
                        InlineTranslationState::Translated {
                            text: resp.translated_text,
                            target_lang_code: resp.target_lang_code,
                        },
                        cx,
                    );
                }
                Err(err) => {
                    let (message, needs_config, retryable) = format_translation_error(&err, locale);
                    on_state(
                        InlineTranslationState::Error {
                            message,
                            needs_config,
                            retryable,
                        },
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    pub fn accept_translation_consent(&self, cx: &mut Context<Self>) {
        (self.callbacks.on_accept_translation_consent)(cx);
    }

    pub fn open_settings_from_capture(&mut self, close_overlays: bool, cx: &mut Context<Self>) {
        if close_overlays {
            self.close_all_overlays(cx);
        }
        (self.callbacks.on_open_settings)(cx);
    }

    /// Starts vertical scrolling screenshot capture inside `phys_rect` (`doc/12-capture.md`).
    pub fn start_scroll_capture(
        &mut self,
        view: Entity<CaptureOverlayView>,
        phys_rect: PixelRect,
        logical_center: Point,
        cx: &mut Context<Self>,
    ) {
        self.stop_scroll_capture();
        let initial = match self.capture_port.capture_screen_pixel_rect(phys_rect) {
            Ok(img) => img,
            Err(err) => {
                let msg = t_args(
                    self.locale,
                    TextKey::ToastScreenshotFailed,
                    &[("error", &err.to_string())],
                );
                (self.callbacks.on_toast)(msg, true, cx);
                return;
            }
        };

        let stop_flag = Arc::new(AtomicBool::new(false));
        let auto_flag = Arc::new(AtomicBool::new(false));
        self.scroll_stop_flag = Some(stop_flag.clone());
        self.scroll_auto_flag = Some(auto_flag.clone());
        self.scroll_active_view = Some(view.clone());

        let capture_port = self.capture_port.clone();
        let stop_worker = stop_flag.clone();
        let auto_worker = auto_flag.clone();
        let initial_preview = initial.downscale_fit(260);
        view.update(cx, |v, cx| {
            v.set_scroll_progress(1, initial.height, initial_preview, false, cx);
        });

        cx.spawn(async move |_this, cx| {
            let mut stitcher = ScrollStitcher::new(initial, StitchConfig::default());
            let mut last_auto_tick = std::time::Instant::now();

            while !stop_worker.load(Ordering::Relaxed) {
                cx.background_executor()
                    .timer(Duration::from_millis(160))
                    .await;
                if stop_worker.load(Ordering::Relaxed) {
                    break;
                }
                if auto_worker.load(Ordering::Relaxed)
                    && last_auto_tick.elapsed() >= Duration::from_millis(320)
                {
                    let _ = capture_port.send_scroll_wheel_at(logical_center, -4);
                    last_auto_tick = std::time::Instant::now();
                }

                let cap_clone = capture_port.clone();
                let next_res = cx
                    .background_executor()
                    .spawn(async move { cap_clone.capture_screen_pixel_rect(phys_rect) })
                    .await;
                if let Ok(frame) = next_res {
                    let outcome = stitcher.push_frame(&frame);
                    match outcome {
                        StitchStepOutcome::Appended { total_height, .. } => {
                            let preview = stitcher.current_image().downscale_fit(260);
                            let count = stitcher.frame_count();
                            view.update(cx, |v, cx| {
                                v.set_scroll_progress(count, total_height, preview, false, cx);
                            });
                        }
                        StitchStepOutcome::BudgetReached { total_height } => {
                            let preview = stitcher.current_image().downscale_fit(260);
                            let count = stitcher.frame_count();
                            view.update(cx, |v, cx| {
                                v.set_scroll_progress(count, total_height, preview, true, cx);
                            });
                            break;
                        }
                        StitchStepOutcome::DuplicateOrStopped if stitcher.is_scroll_stopped() => {
                            auto_worker.store(false, Ordering::Relaxed);
                        }
                        _ => {}
                    }
                }
            }

            let final_img = stitcher.finalize();
            view.update(cx, |v, cx| {
                v.apply_stitched_result(final_img, cx);
            });
        })
        .detach();
    }

    pub fn set_scroll_auto(&self, enabled: bool) {
        if let Some(flag) = &self.scroll_auto_flag {
            flag.store(enabled, Ordering::Relaxed);
        }
    }

    pub fn stop_scroll_capture(&mut self) {
        if let Some(flag) = self.scroll_stop_flag.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.scroll_auto_flag = None;
        self.scroll_active_view = None;
    }

    pub fn is_scroll_running(&self) -> bool {
        self.scroll_stop_flag
            .as_ref()
            .is_some_and(|f| !f.load(Ordering::Relaxed))
    }

    fn open_permission_prompt(&mut self, cx: &mut Context<Self>) {
        if self.permission_window.is_some() {
            return;
        }
        let bounds = Bounds::centered(None, gpui::size(px(420.0), px(190.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            focus: true,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: true,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Opaque,
            ..Default::default()
        };
        let locale = self.locale;
        let theme_mode = self.theme_mode;
        let port = self.capture_port.clone();
        let coord = cx.entity();
        cx.open_window(options, move |window, cx| {
            let handle = gpui::Window::window_handle(window);
            coord.update(cx, |c, _| {
                c.permission_window = Some(handle);
            });
            cx.new(|_| PermissionPromptView {
                locale,
                theme_mode,
                port,
                coord: coord.clone(),
            })
        })
        .detach();
    }

    pub fn close_permission_prompt(&mut self, cx: &mut Context<Self>) {
        if let Some(h) = self.permission_window.take() {
            cx.defer(move |cx| {
                let _ = h.update(cx, |_, window, _| window.remove_window());
            });
        }
    }
}

struct PermissionPromptView {
    locale: ResolvedLocale,
    theme_mode: ThemeMode,
    port: Arc<dyn ScreenCapturePort>,
    coord: Entity<CaptureCoordinator>,
}

impl gpui::Render for PermissionPromptView {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        _cx: &mut Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{div, prelude::*};

        let theme = ThemeTokens::resolve(self.theme_mode, window.appearance());
        let port = self.port.clone();
        let coord_close = self.coord.clone();
        let coord_ok = self.coord.clone();
        div()
            .size_full()
            .bg(theme.solid_panel_bg)
            .p(px(20.0))
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child(t(self.locale, TextKey::CapturePermissionTitle)),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme.text_secondary)
                            .child(t(self.locale, TextKey::CapturePermissionHint)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("perm-cancel")
                            .px(px(14.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .bg(theme.chip_bg)
                            .text_size(px(12.5))
                            .text_color(theme.text_primary)
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                coord_close.update(cx, |c, cx| c.close_permission_prompt(cx));
                            })
                            .child(t(self.locale, TextKey::CaptureActionCancel)),
                    )
                    .child(
                        div()
                            .id("perm-open")
                            .px(px(14.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .bg(theme.accent)
                            .text_size(px(12.5))
                            .text_color(theme.text_on_accent)
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                port.open_permission_settings();
                                coord_ok.update(cx, |c, cx| c.close_permission_prompt(cx));
                            })
                            .child(t(self.locale, TextKey::CapturePermissionOpenSettings)),
                    ),
            )
    }
}
