use std::collections::HashMap;
use std::fs;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, Entity, Focusable, Point as GpuiPoint,
    Size as GpuiSize, WeakEntity, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions, px,
};
use raw_window_handle::HasWindowHandle;
use snipark_capture::{
    AnnotationDocument, AnnotationTool, DEFAULT_PALETTE, DisplaySnapshot, OcrEnginePort, OcrError,
    OcrResult, PermissionState, PinClipboardContent, PinContent, PinId, PinItemState, PixelBuffer,
    PixelRect, RgbaColor, SCROLL_PREVIEW_CHROME_PX, SaveFileDialogPort, ScreenCapturePort,
    ScrollStitcher, StitchConfig, StitchStepOutcome, compute_scroll_preview_window_size,
    parse_color_pin_text, sanitize_pin_text,
};
use snipark_domain::{
    CaptureSettings, EntryId, GlassSettings, Point, Rect, ResolvedLocale, ThemeMode,
};
use snipark_i18n::{TextKey, t, t_args};
use snipark_platform::{
    configure_capture_overlay_window, configure_pin_window, configure_scroll_frame_window,
    configure_scroll_hud_window, display_id_from_work_area, force_activate_floating_window,
    position_capture_overlay_window_physical, position_floating_window,
    prepare_cloaked_floating_window, reveal_floating_window, write_png_to_os_clipboard,
};

use crate::capture::overlay_view::CaptureOverlayView;
use crate::capture::pin_view::PinWindowView;
use crate::capture::scroll_hud_view::{ScrollFrameView, ScrollPreviewView, ScrollToolbarView};
use crate::shared::theme::ThemeTokens;
use crate::shared::translation::{
    InlineTranslationState, SharedTranslator, format_translation_error,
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
    view: Entity<CaptureOverlayView>,
}

struct PinWindowEntry {
    handle: AnyWindowHandle,
    view: Entity<PinWindowView>,
}

struct ScrollPreviewEntry {
    handle: AnyWindowHandle,
    view: Entity<ScrollPreviewView>,
}

struct ScrollToolbarEntry {
    handle: AnyWindowHandle,
    _view: Entity<ScrollToolbarView>,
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
    pending_overlay_opens: usize,
    pins: HashMap<PinId, PinWindowEntry>,
    next_pin_id: u64,

    // Shared tool preferences remembered across screenshot & pin sessions
    pub last_tool: AnnotationTool,
    pub last_color: RgbaColor,
    pub last_stroke_width: f32,

    // Active scrolling capture state (decoupled from fullscreen overlays!)
    scroll_stop_flag: Option<Arc<AtomicBool>>,
    scroll_cancel_flag: Option<Arc<AtomicBool>>,
    scroll_auto_flag: Option<Arc<AtomicBool>>,
    scroll_preview: Option<ScrollPreviewEntry>,
    scroll_toolbar: Option<ScrollToolbarEntry>,
    scroll_frame: Option<AnyWindowHandle>,
    scroll_epoch: u64,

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
            pending_overlay_opens: 0,
            pins: HashMap::new(),
            next_pin_id: 1,
            last_tool: AnnotationTool::Rect,
            last_color: DEFAULT_PALETTE[0],
            last_stroke_width: 3.0,
            scroll_stop_flag: None,
            scroll_cancel_flag: None,
            scroll_auto_flag: None,
            scroll_preview: None,
            scroll_toolbar: None,
            scroll_frame: None,
            scroll_epoch: 0,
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
        !self.overlays.is_empty() || self.pending_overlay_opens > 0
    }

    pub fn has_pins_open(&self) -> bool {
        !self.pins.is_empty()
    }

    /// Starts a full multi-monitor screenshot session (`Ctrl+1`).
    /// Captures all displays FIRST, then opens one independent borderless fullscreen overlay per monitor (`D09`).
    pub fn start_screenshot(&mut self, cx: &mut Context<Self>) {
        if self.is_scroll_running() {
            self.cancel_scroll_capture();
            self.close_scroll_windows(cx);
            return;
        }
        if !self.overlays.is_empty() || self.pending_overlay_opens > 0 {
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
        let defer_show = cfg!(target_os = "windows");
        self.pending_overlay_opens = displays.len();

        for (idx, disp) in displays.into_iter().enumerate() {
            let display_id = display_id_from_work_area(&disp.id).map(gpui::DisplayId::from);
            let disp_phys = disp.physical_bounds;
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
            let image_rect = Rect::new(
                0.0,
                0.0,
                disp.logical_bounds.size.width,
                disp.logical_bounds.size.height,
            );

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                display_id,
                titlebar: None,
                focus: idx == 0 && !defer_show,
                show: !defer_show,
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
            let is_active_display = idx == 0;

            cx.open_window(options, move |window, cx| {
                if let Ok(raw) = HasWindowHandle::window_handle(window) {
                    let raw_handle = raw.as_raw();
                    configure_capture_overlay_window(raw_handle);
                    position_capture_overlay_window_physical(raw_handle, disp_phys);
                    window.bounds_changed(cx);
                    if defer_show {
                        prepare_cloaked_floating_window(raw_handle);
                    }
                }
                let view = cx.new(|cx| {
                    CaptureOverlayView::new(
                        coord_for_view.clone(),
                        disp,
                        image_rect,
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
                if is_active_display {
                    view.read(cx).focus_handle(cx).focus(window, cx);
                }
                let handle = gpui::Window::window_handle(window);
                let still_active = coord_for_view.update(cx, |c, _| {
                    c.pending_overlay_opens = c.pending_overlay_opens.saturating_sub(1);
                    if c.overlay_epoch == expected_epoch {
                        c.overlays.push(OverlayWindowEntry {
                            handle,
                            view: view.clone(),
                        });
                        true
                    } else {
                        false
                    }
                });
                if !still_active {
                    view.update(cx, |v, cx| v.release_gpu_images(window, cx));
                    window.remove_window();
                } else if defer_show {
                    let coord_reveal = coord_for_view.clone();
                    let view_focus = view.downgrade();
                    window.refresh();
                    window.on_next_frame(move |window, cx| {
                        let valid = coord_reveal.read(cx).overlay_epoch == expected_epoch;
                        if valid {
                            if let Ok(raw) = HasWindowHandle::window_handle(window) {
                                reveal_floating_window(raw.as_raw(), is_active_display);
                            }
                            if is_active_display && let Some(v) = view_focus.upgrade() {
                                v.read(cx).focus_handle(cx).focus(window, cx);
                            }
                        }
                    });
                } else if is_active_display {
                    if let Ok(raw) = HasWindowHandle::window_handle(window) {
                        force_activate_floating_window(raw.as_raw());
                    }
                    view.read(cx).focus_handle(cx).focus(window, cx);
                }
                view
            })
            .detach();
        }
    }

    /// Opens the annotation/export editor directly on an existing or stitched image (`G07`).
    /// Preserves exact aspect ratio inside a comfortable editor window so tall scrolling
    /// screenshots are never distorted into pancakes.
    pub fn open_editor_for_image(
        &mut self,
        image: PixelBuffer,
        source_ref: Option<(EntryId, u64)>,
        cx: &mut Context<Self>,
    ) {
        self.close_overlay_windows_only(cx);
        let img_w = image.width.max(1) as f32;
        let img_h = image.height.max(1) as f32;
        let max_canvas_w = 1240.0f32;
        let max_canvas_h = 740.0f32;
        let fit = (max_canvas_w / img_w).min(max_canvas_h / img_h).min(1.0);
        let canvas_w = (img_w * fit).round().max(120.0);
        let canvas_h = (img_h * fit).round().max(90.0);
        let win_w = (canvas_w + 48.0).clamp(680.0, 1340.0);
        let win_h = (canvas_h + 112.0).clamp(360.0, 880.0);
        let img_origin_x = ((win_w - canvas_w) * 0.5).round();
        let img_origin_y = 20.0f32;
        let image_rect = Rect::new(img_origin_x, img_origin_y, canvas_w, canvas_h);

        let win_rect = Rect::new(80.0, 60.0, win_w, win_h);
        let phys_bounds = PixelRect::new(0, 0, image.width, image.height);
        let snap = DisplaySnapshot {
            id: "editor".into(),
            logical_bounds: win_rect,
            physical_bounds: phys_bounds,
            scale_factor: (img_w / canvas_w).max(1.0),
            is_primary: true,
            image,
        };
        let bounds = Bounds {
            origin: GpuiPoint {
                x: px(win_rect.origin.x),
                y: px(win_rect.origin.y),
            },
            size: GpuiSize {
                width: px(win_rect.size.width),
                height: px(win_rect.size.height),
            },
        };
        let defer_show = cfg!(target_os = "windows");
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            focus: !defer_show,
            show: !defer_show,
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
        self.pending_overlay_opens = 1;

        cx.open_window(options, move |window, cx| {
            if let Ok(raw) = HasWindowHandle::window_handle(window) {
                let raw_handle = raw.as_raw();
                configure_capture_overlay_window(raw_handle);
                position_floating_window(raw_handle, win_rect, window.scale_factor());
                window.bounds_changed(cx);
                if defer_show {
                    prepare_cloaked_floating_window(raw_handle);
                }
            }
            let view = cx.new(|cx| {
                CaptureOverlayView::new(
                    coord.clone(),
                    snap,
                    image_rect,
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
            view.read(cx).focus_handle(cx).focus(window, cx);
            let handle = gpui::Window::window_handle(window);
            let still_active = coord.update(cx, |c, _| {
                c.pending_overlay_opens = c.pending_overlay_opens.saturating_sub(1);
                if c.overlay_epoch == expected_epoch {
                    c.overlays.push(OverlayWindowEntry {
                        handle,
                        view: view.clone(),
                    });
                    true
                } else {
                    false
                }
            });
            if !still_active {
                view.update(cx, |v, cx| v.release_gpu_images(window, cx));
                window.remove_window();
            } else if defer_show {
                let coord_reveal = coord.clone();
                let view_focus = view.downgrade();
                window.refresh();
                window.on_next_frame(move |window, cx| {
                    if coord_reveal.read(cx).overlay_epoch == expected_epoch {
                        if let Ok(raw) = HasWindowHandle::window_handle(window) {
                            reveal_floating_window(raw.as_raw(), true);
                        }
                        if let Some(v) = view_focus.upgrade() {
                            v.read(cx).focus_handle(cx).focus(window, cx);
                        }
                    }
                });
            } else {
                if let Ok(raw) = HasWindowHandle::window_handle(window) {
                    force_activate_floating_window(raw.as_raw());
                }
                view.read(cx).focus_handle(cx).focus(window, cx);
            }
            view
        })
        .detach();
    }

    /// Closes only fullscreen capture/editor overlay windows (used when transitioning into
    /// scrolling capture so the target application underneath becomes uncovered and scrollable).
    fn close_overlay_windows_only(&mut self, cx: &mut Context<Self>) {
        self.overlay_epoch = self.overlay_epoch.wrapping_add(1);
        self.pending_overlay_opens = 0;
        let drained = std::mem::take(&mut self.overlays);
        for entry in drained {
            let h = entry.handle;
            let view = entry.view;
            cx.defer(move |cx| {
                let _ = h.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| v.release_gpu_images(window, cx));
                    window.remove_window();
                });
            });
        }
        cx.notify();
    }

    pub fn close_all_overlays(&mut self, cx: &mut Context<Self>) {
        self.cancel_scroll_capture();
        self.close_scroll_windows(cx);
        self.close_overlay_windows_only(cx);
    }

    fn close_scroll_windows(&mut self, cx: &mut Context<Self>) {
        self.scroll_epoch = self.scroll_epoch.wrapping_add(1);
        if let Some(prev) = self.scroll_preview.take() {
            let h = prev.handle;
            let view = prev.view;
            cx.defer(move |cx| {
                let _ = h.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| v.release_gpu_images(window, cx));
                    window.remove_window();
                });
            });
        }
        if let Some(tb) = self.scroll_toolbar.take() {
            let h = tb.handle;
            cx.defer(move |cx| {
                let _ = h.update(cx, |_, window, _| {
                    window.remove_window();
                });
            });
        }
        if let Some(frame_h) = self.scroll_frame.take() {
            cx.defer(move |cx| {
                let _ = frame_h.update(cx, |_, window, _| {
                    window.remove_window();
                });
            });
        }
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
                    let clean = sanitize_pin_text(&text);
                    if !clean.trim().is_empty() {
                        self.create_pin(PinContent::Text(clean), None, None, cx);
                    }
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
        let defer_show = cfg!(target_os = "windows");
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(gpui_bounds)),
            titlebar: None,
            focus: false,
            show: !defer_show,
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
                let raw_handle = raw.as_raw();
                configure_pin_window(raw_handle, 1.0, false);
                position_floating_window(raw_handle, bounds_rect, window.scale_factor());
                window.bounds_changed(cx);
                if defer_show {
                    prepare_cloaked_floating_window(raw_handle);
                }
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
            if defer_show {
                window.refresh();
                window.on_next_frame(move |window, _cx| {
                    if let Ok(raw) = HasWindowHandle::window_handle(window) {
                        reveal_floating_window(raw.as_raw(), false);
                    }
                });
            }
            view
        })
        .detach();
        cx.notify();
    }

    pub fn close_pin(&mut self, id: PinId, cx: &mut Context<Self>) {
        if let Some(entry) = self.pins.remove(&id) {
            let h = entry.handle;
            let view = entry.view;
            cx.defer(move |cx| {
                let _ = h.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| v.release_gpu_images(window, cx));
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
            let view = entry.view;
            cx.defer(move |cx| {
                let _ = h.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| v.release_gpu_images(window, cx));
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

    /// Saves `image` via the native OS Save File dialog without blocking or re-entering GPUI
    /// entity leases (prevents Win32 `GetSaveFileNameW` modal-loop double-lease crashes and
    /// guarantees the dialog never opens behind a topmost capture overlay).
    pub fn handle_save_image(
        &mut self,
        image: PixelBuffer,
        close_overlay: bool,
        cx: &mut Context<Self>,
    ) {
        if close_overlay {
            self.close_all_overlays(cx);
        }
        let fmt = self.settings.save_format;
        let suggested = format!("Snipark_{}", Utc::now().format("%Y%m%d_%H%M%S"));
        let initial_dir = self.settings.default_save_dir.clone();
        let dialog = self.save_dialog.clone();
        let locale = self.locale;

        cx.spawn(async move |this, cx| {
            // Let closing topmost overlays leave the compositor before showing the Save dialog.
            if close_overlay {
                cx.background_executor()
                    .timer(Duration::from_millis(45))
                    .await;
            }

            let path_opt = if cfg!(target_os = "windows") {
                cx.background_executor()
                    .spawn(async move {
                        dialog.pick_save_path(&suggested, fmt, initial_dir.as_deref())
                    })
                    .await
            } else {
                // AppKit `NSSavePanel` must run on the main thread, strictly outside any entity lease.
                cx.update(|_cx| dialog.pick_save_path(&suggested, fmt, initial_dir.as_deref()))
            };

            let Some(path) = path_opt else {
                return;
            };

            let save_path = path.clone();
            let write_res = cx
                .background_executor()
                .spawn(async move {
                    if let Some(parent) = save_path.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    let bytes = image.encode(fmt)?;
                    fs::write(&save_path, bytes).map_err(snipark_capture::CaptureError::Io)?;
                    Ok::<PixelBuffer, snipark_capture::CaptureError>(image)
                })
                .await;

            let _ = this.update(cx, |coord, cx| match write_res {
                Ok(saved_image) => {
                    // Save only does NOT overwrite clipboard (`G04`), but records in history once.
                    (coord.callbacks.on_store_and_optionally_copy_image)(saved_image, false, cx);
                    let msg = t_args(
                        locale,
                        TextKey::ToastScreenshotSaved,
                        &[("path", &path.to_string_lossy())],
                    );
                    (coord.callbacks.on_toast)(msg, false, cx);
                }
                Err(err) => {
                    let msg = t_args(
                        locale,
                        TextKey::ToastScreenshotSaveFailed,
                        &[("error", &err.to_string())],
                    );
                    (coord.callbacks.on_toast)(msg, true, cx);
                }
            });
        })
        .detach();
    }

    pub fn copy_raw_text(&self, text: String, notify_label: TextKey, cx: &mut Context<Self>) {
        (self.callbacks.on_copy_text)(text, cx);
        let msg = t(self.locale, notify_label).to_string();
        (self.callbacks.on_toast)(msg, false, cx);
    }

    /// Encodes and writes a PNG directly to the OS clipboard on a background thread so copying
    /// high-DPI pinned images never freezes the GPUI main thread.
    pub fn copy_raw_png_direct(&self, image: PixelBuffer, cx: &mut Context<Self>) {
        let locale = self.locale;
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let png = image.to_png().map_err(|e| e.to_string())?;
                    write_png_to_os_clipboard(&png)
                })
                .await;
            let _ = this.update(cx, |coord, cx| match res {
                Ok(()) => {
                    let msg = t(locale, TextKey::ToastScreenshotCopied).to_string();
                    (coord.callbacks.on_toast)(msg, false, cx);
                }
                Err(err) => {
                    let msg = t_args(locale, TextKey::ToastScreenshotFailed, &[("error", &err)]);
                    (coord.callbacks.on_toast)(msg, true, cx);
                }
            });
        })
        .detach();
    }

    /// Runs zero-bloat native OCR on a background thread and invokes `on_done` on the UI thread
    /// strictly AFTER releasing `CaptureCoordinator`'s entity lease (preventing double-lease
    /// panics when `on_done` immediately kicks off inline translation).
    pub fn run_ocr_async(
        &self,
        image: PixelBuffer,
        attach_to_entry: Option<(EntryId, u64)>,
        skip_auto_copy: bool,
        on_done: impl FnOnce(Option<OcrResult>, &mut App) + 'static,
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

            // Phase 1: perform coordinator side-effects and RELEASE `CaptureCoordinator` lease.
            let ocr_for_view = this
                .update(cx, |coord, cx| match res {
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
                        Some(ocr)
                    }
                    Ok(_) => {
                        let msg = t(locale, TextKey::ToastOcrEmpty).to_string();
                        (coord.callbacks.on_toast)(msg, false, cx);
                        None
                    }
                    Err(OcrError::Unavailable) => {
                        let msg = t(locale, TextKey::ToastOcrUnavailable).to_string();
                        (coord.callbacks.on_toast)(msg, true, cx);
                        None
                    }
                    Err(err) => {
                        let msg = t_args(
                            locale,
                            TextKey::ToastOcrFailed,
                            &[("error", &err.to_string())],
                        );
                        (coord.callbacks.on_toast)(msg, true, cx);
                        None
                    }
                })
                .ok()
                .flatten();

            // Phase 2: notify caller OUTSIDE any `CaptureCoordinator` lease!
            cx.update(|cx| on_done(ocr_for_view, cx));
        })
        .detach();
    }

    /// Evaluates translation preflight synchronously and returns the initial `InlineTranslationState`
    /// directly so callers update `&mut self` without any re-entrant callback. If ready, runs the
    /// network translation on a background thread and invokes `on_async_done` outside all leases.
    /// Never writes to OS clipboard, never inserts clipboard history, and never opens the clipboard panel.
    pub fn start_translation_async(
        &self,
        text: String,
        on_async_done: impl FnOnce(InlineTranslationState, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> InlineTranslationState {
        let locale = self.locale;
        let (initial, should_spawn) = self.translator.initial_inline_state(locale);
        if !should_spawn {
            return initial;
        }

        let translator = self.translator.clone();
        cx.spawn(async move |_this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { translator.translate_blocking(text, locale) })
                .await;
            let final_state = match res {
                Ok(resp) => InlineTranslationState::Translated {
                    text: resp.translated_text,
                    target_lang_code: resp.target_lang_code,
                },
                Err(err) => {
                    let (message, needs_config, retryable) = format_translation_error(&err, locale);
                    InlineTranslationState::Error {
                        message,
                        needs_config,
                        retryable,
                    }
                }
            };
            cx.update(|cx| on_async_done(final_state, cx));
        })
        .detach();

        initial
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
    ///
    /// Immediately closes all fullscreen opaque capture overlays so the real target application
    /// underneath is visible and directly scrollable (both manually and via auto-scroll), opens:
    /// 1. Click-through capture-excluded cyan frame border (`ScrollFrameView`),
    /// 2. Pure live preview strip (`ScrollPreviewView`) beside the frame that dynamically grows
    ///    taller as frames stitch without squishing width or displaying verbose copy, and
    /// 3. Separate horizontal screenshot-style floating toolbar (`ScrollToolbarView`) anchored
    ///    directly below the capture frame.
    pub fn start_scroll_capture(
        &mut self,
        phys_rect: PixelRect,
        logical_rect: Rect,
        display_logical: Rect,
        scale_factor: f32,
        cx: &mut Context<Self>,
    ) {
        self.cancel_scroll_capture();
        self.close_scroll_windows(cx);
        // Uncover the desktop immediately so the target window can be scrolled and captured!
        self.close_overlay_windows_only(cx);

        let stop_flag = Arc::new(AtomicBool::new(false));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let auto_flag = Arc::new(AtomicBool::new(false));
        self.scroll_stop_flag = Some(stop_flag.clone());
        self.scroll_cancel_flag = Some(cancel_flag.clone());
        self.scroll_auto_flag = Some(auto_flag.clone());
        let expected_scroll_epoch = self.scroll_epoch;

        let max_preview_win_h = (display_logical.size.height - 48.0).clamp(180.0, 960.0);
        let (prev_w, init_prev_h) = compute_scroll_preview_window_size(
            phys_rect.width,
            phys_rect.height,
            logical_rect.size.width,
            max_preview_win_h,
        );
        let prev_x = if logical_rect.right() + 14.0 + prev_w <= display_logical.right() {
            logical_rect.right() + 14.0
        } else if logical_rect.left() - 14.0 - prev_w >= display_logical.left() {
            logical_rect.left() - 14.0 - prev_w
        } else {
            (display_logical.right() - prev_w - 16.0).max(display_logical.left() + 8.0)
        };
        let prev_y = logical_rect.top().clamp(
            display_logical.top() + 12.0,
            (display_logical.bottom() - init_prev_h - 16.0).max(display_logical.top() + 12.0),
        );
        let init_prev_rect = Rect::new(prev_x, prev_y, prev_w, init_prev_h);

        // Screenshot-style horizontal toolbar anchored directly below the capture frame.
        let tb_w = 276.0f32.min((display_logical.size.width - 16.0).max(220.0));
        let tb_h = 38.0f32;
        let tb_x = (logical_rect.left() + (logical_rect.size.width - tb_w) * 0.5).clamp(
            display_logical.left() + 8.0,
            (display_logical.right() - tb_w - 8.0).max(display_logical.left() + 8.0),
        );
        let tb_y = if logical_rect.bottom() + 10.0 + tb_h <= display_logical.bottom() - 8.0 {
            logical_rect.bottom() + 10.0
        } else if logical_rect.top() - 10.0 - tb_h >= display_logical.top() + 8.0 {
            logical_rect.top() - 10.0 - tb_h
        } else {
            (display_logical.bottom() - tb_h - 12.0).max(display_logical.top() + 8.0)
        };
        let tb_rect = Rect::new(tb_x, tb_y, tb_w, tb_h);

        // Outset click-through frame by 3 logical px so its border sits outside `phys_rect`.
        let frame_rect = Rect::new(
            (logical_rect.left() - 3.0).max(display_logical.left()),
            (logical_rect.top() - 3.0).max(display_logical.top()),
            logical_rect.size.width + 6.0,
            logical_rect.size.height + 6.0,
        );

        let defer_show = cfg!(target_os = "windows");
        let coord = cx.entity();
        let locale = self.locale;

        // 1. Open transparent click-through capture-excluded frame border.
        let frame_bounds = Bounds {
            origin: GpuiPoint {
                x: px(frame_rect.origin.x),
                y: px(frame_rect.origin.y),
            },
            size: GpuiSize {
                width: px(frame_rect.size.width),
                height: px(frame_rect.size.height),
            },
        };
        let coord_frame = coord.clone();
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(frame_bounds)),
                titlebar: None,
                focus: false,
                show: !defer_show,
                kind: WindowKind::PopUp,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            move |window, cx| {
                if let Ok(raw) = HasWindowHandle::window_handle(window) {
                    let raw_handle = raw.as_raw();
                    configure_scroll_frame_window(raw_handle);
                    position_floating_window(raw_handle, frame_rect, scale_factor);
                    window.bounds_changed(cx);
                    if defer_show {
                        prepare_cloaked_floating_window(raw_handle);
                    }
                }
                let handle = gpui::Window::window_handle(window);
                let still_active = coord_frame.update(cx, |c, _| {
                    if c.scroll_epoch == expected_scroll_epoch {
                        c.scroll_frame = Some(handle);
                        true
                    } else {
                        false
                    }
                });
                if !still_active {
                    window.remove_window();
                } else if defer_show {
                    let coord_rev = coord_frame.clone();
                    window.refresh();
                    window.on_next_frame(move |window, cx| {
                        if coord_rev.read(cx).scroll_epoch == expected_scroll_epoch
                            && let Ok(raw) = HasWindowHandle::window_handle(window)
                        {
                            reveal_floating_window(raw.as_raw(), false);
                        }
                    });
                }
                cx.new(|_| ScrollFrameView)
            },
        )
        .detach();

        // 2. Open pure dynamic-height capture-excluded preview strip beside the capture frame.
        let prev_bounds = Bounds {
            origin: GpuiPoint {
                x: px(init_prev_rect.origin.x),
                y: px(init_prev_rect.origin.y),
            },
            size: GpuiSize {
                width: px(init_prev_rect.size.width),
                height: px(init_prev_rect.size.height),
            },
        };
        type PreviewSlot =
            Arc<Mutex<Option<(AnyWindowHandle, WeakEntity<ScrollPreviewView>, Rect)>>>;
        let preview_slot: PreviewSlot = Arc::new(Mutex::new(None));
        let preview_slot_open = preview_slot.clone();
        let coord_prev = coord.clone();
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(prev_bounds)),
                titlebar: None,
                focus: false,
                show: !defer_show,
                kind: WindowKind::PopUp,
                is_movable: true,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            move |window, cx| {
                if let Ok(raw) = HasWindowHandle::window_handle(window) {
                    let raw_handle = raw.as_raw();
                    configure_scroll_hud_window(raw_handle);
                    position_floating_window(raw_handle, init_prev_rect, scale_factor);
                    window.bounds_changed(cx);
                    if defer_show {
                        prepare_cloaked_floating_window(raw_handle);
                    }
                }
                let view = cx.new(|cx| ScrollPreviewView::new(coord_prev.clone(), cx));
                let handle = gpui::Window::window_handle(window);
                let still_active = coord_prev.update(cx, |c, _| {
                    if c.scroll_epoch == expected_scroll_epoch {
                        c.scroll_preview = Some(ScrollPreviewEntry {
                            handle,
                            view: view.clone(),
                        });
                        true
                    } else {
                        false
                    }
                });
                if still_active {
                    if let Ok(mut guard) = preview_slot_open.lock() {
                        *guard = Some((handle, view.downgrade(), init_prev_rect));
                    }
                    if defer_show {
                        let coord_rev = coord_prev.clone();
                        window.refresh();
                        window.on_next_frame(move |window, cx| {
                            if coord_rev.read(cx).scroll_epoch == expected_scroll_epoch
                                && let Ok(raw) = HasWindowHandle::window_handle(window)
                            {
                                reveal_floating_window(raw.as_raw(), false);
                            }
                        });
                    }
                } else {
                    view.update(cx, |v, cx| v.release_gpu_images(window, cx));
                    window.remove_window();
                }
                view
            },
        )
        .detach();

        // 3. Open separate screenshot-style horizontal floating toolbar directly below the frame.
        let tb_bounds = Bounds {
            origin: GpuiPoint {
                x: px(tb_rect.origin.x),
                y: px(tb_rect.origin.y),
            },
            size: GpuiSize {
                width: px(tb_rect.size.width),
                height: px(tb_rect.size.height),
            },
        };
        let toolbar_slot: Arc<Mutex<Option<WeakEntity<ScrollToolbarView>>>> =
            Arc::new(Mutex::new(None));
        let toolbar_slot_open = toolbar_slot.clone();
        let coord_tb = coord.clone();
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(tb_bounds)),
                titlebar: None,
                focus: false,
                show: !defer_show,
                kind: WindowKind::PopUp,
                is_movable: true,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            move |window, cx| {
                if let Ok(raw) = HasWindowHandle::window_handle(window) {
                    let raw_handle = raw.as_raw();
                    configure_scroll_hud_window(raw_handle);
                    position_floating_window(raw_handle, tb_rect, scale_factor);
                    window.bounds_changed(cx);
                    if defer_show {
                        prepare_cloaked_floating_window(raw_handle);
                    }
                }
                let view = cx.new(|cx| ScrollToolbarView::new(coord_tb.clone(), locale, cx));
                let handle = gpui::Window::window_handle(window);
                let still_active = coord_tb.update(cx, |c, _| {
                    if c.scroll_epoch == expected_scroll_epoch {
                        c.scroll_toolbar = Some(ScrollToolbarEntry {
                            handle,
                            _view: view.clone(),
                        });
                        true
                    } else {
                        false
                    }
                });
                if still_active {
                    if let Ok(mut guard) = toolbar_slot_open.lock() {
                        *guard = Some(view.downgrade());
                    }
                    if defer_show {
                        let coord_rev = coord_tb.clone();
                        window.refresh();
                        window.on_next_frame(move |window, cx| {
                            if coord_rev.read(cx).scroll_epoch == expected_scroll_epoch
                                && let Ok(raw) = HasWindowHandle::window_handle(window)
                            {
                                reveal_floating_window(raw.as_raw(), false);
                            }
                        });
                    }
                } else {
                    window.remove_window();
                }
                view
            },
        )
        .detach();

        // 4. Background capture & stitching loop (zero heavy work on the UI thread!).
        let capture_port = self.capture_port.clone();
        let stop_worker = stop_flag;
        let cancel_worker = cancel_flag;
        let auto_worker = auto_flag;
        let phys_center = (
            phys_rect.x + (phys_rect.width as i32) / 2,
            phys_rect.y + (phys_rect.height as i32) / 2,
        );
        let logical_center = Point {
            x: logical_rect.left() + logical_rect.size.width * 0.5,
            y: logical_rect.top() + logical_rect.size.height * 0.5,
        };
        let render_scale = scale_factor.clamp(1.0, 2.0);
        let strip_px_w =
            ((prev_w - SCROLL_PREVIEW_CHROME_PX).max(64.0) * render_scale).round() as u32;
        let strip_max_px_h = ((max_preview_win_h - SCROLL_PREVIEW_CHROME_PX).max(64.0)
            * render_scale)
            .round() as u32;

        cx.spawn(async move |this, cx| {
            // Wait for the closed opaque capture overlay HWNDs to leave the DWM compositor.
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            if stop_worker.load(Ordering::Relaxed) {
                let _ = this.update(cx, |c, cx| c.close_scroll_windows(cx));
                return;
            }

            let cap_init = capture_port.clone();
            let init_res = cx
                .background_executor()
                .spawn(async move {
                    let initial = cap_init.capture_screen_pixel_rect(phys_rect)?;
                    let stitcher = ScrollStitcher::new(initial, StitchConfig::default());
                    let preview = stitcher.preview_strip_tail(strip_px_w, strip_max_px_h);
                    let h = stitcher.current_height();
                    Ok::<_, snipark_capture::CaptureError>((stitcher, preview, h))
                })
                .await;

            let (stitcher_cell, init_preview, init_h) = match init_res {
                Ok((st, prev, h)) => (Arc::new(Mutex::new(Some(st))), prev, h),
                Err(err) => {
                    let _ = this.update(cx, |c, cx| {
                        c.close_scroll_windows(cx);
                        let msg = t_args(
                            locale,
                            TextKey::ToastScreenshotFailed,
                            &[("error", &err.to_string())],
                        );
                        (c.callbacks.on_toast)(msg, true, cx);
                    });
                    return;
                }
            };

            let push_scroll_ui = |height: u32,
                                  preview: Option<PixelBuffer>,
                                  budget_hit: bool,
                                  auto_on: bool,
                                  cx: &mut gpui::AsyncApp| {
                if let Some(prev_buf) = preview {
                    let (next_w, next_h) = compute_scroll_preview_window_size(
                        phys_rect.width,
                        height,
                        logical_rect.size.width,
                        max_preview_win_h,
                    );
                    let slot_snapshot = preview_slot.lock().ok().and_then(|mut guard| {
                        let (handle, weak, cur_rect) = guard.as_mut()?;
                        let resized = (next_h - cur_rect.size.height).abs() >= 1.0
                            || (next_w - cur_rect.size.width).abs() >= 1.0;
                        let next_y = cur_rect.origin.y.min(
                            (display_logical.bottom() - next_h - 16.0)
                                .max(display_logical.top() + 12.0),
                        );
                        let next_rect = Rect::new(cur_rect.origin.x, next_y, next_w, next_h);
                        if resized {
                            *cur_rect = next_rect;
                        }
                        Some((*handle, weak.clone(), next_rect, resized))
                    });
                    if let Some((handle, weak, next_rect, resized)) = slot_snapshot {
                        let _ = handle.update(cx, |_, window, cx| {
                            if resized {
                                if cfg!(target_os = "windows") {
                                    if let Ok(raw) = HasWindowHandle::window_handle(window) {
                                        position_floating_window(
                                            raw.as_raw(),
                                            next_rect,
                                            scale_factor,
                                        );
                                    }
                                } else {
                                    window.resize(gpui::size(
                                        px(next_rect.size.width),
                                        px(next_rect.size.height),
                                    ));
                                }
                                window.bounds_changed(cx);
                            }
                            let _ = weak.update(cx, |pv, cx| {
                                pv.update_preview(prev_buf, window, cx);
                            });
                        });
                    }
                }
                let tb_opt = toolbar_slot.lock().ok().and_then(|g| g.clone());
                if let Some(tb_weak) = tb_opt {
                    let _ = tb_weak.update(cx, |tb, cx| tb.set_auto_running(auto_on, cx));
                }
                if budget_hit {
                    let _ = this.update(cx, |c, cx| {
                        let msg = t(locale, TextKey::CaptureScrollBudgetHit).to_string();
                        (c.callbacks.on_toast)(msg, false, cx);
                    });
                }
            };

            push_scroll_ui(init_h, Some(init_preview), false, false, cx);

            let mut last_auto_tick = std::time::Instant::now();
            while !stop_worker.load(Ordering::Relaxed) {
                let auto_enabled = auto_worker.load(Ordering::Relaxed);
                let interval_ms = if auto_enabled { 240 } else { 140 };
                cx.background_executor()
                    .timer(Duration::from_millis(interval_ms))
                    .await;
                if stop_worker.load(Ordering::Relaxed) {
                    break;
                }

                let send_auto = auto_worker.load(Ordering::Relaxed)
                    && last_auto_tick.elapsed() >= Duration::from_millis(240);
                if send_auto {
                    last_auto_tick = std::time::Instant::now();
                }

                let cap_step = capture_port.clone();
                let st_step = stitcher_cell.clone();
                let auto_flag_step = auto_worker.clone();
                let step_out = cx
                    .background_executor()
                    .spawn(async move {
                        if send_auto {
                            let _ = cap_step.send_scroll_wheel_at(phys_center, logical_center, -4);
                            std::thread::sleep(Duration::from_millis(90));
                        }
                        let frame = cap_step.capture_screen_pixel_rect(phys_rect).ok()?;
                        let mut guard = st_step.lock().ok()?;
                        let stitcher = guard.as_mut()?;
                        let outcome = stitcher.push_frame(&frame);
                        match outcome {
                            StitchStepOutcome::Appended { total_height, .. } => {
                                let preview =
                                    stitcher.preview_strip_tail(strip_px_w, strip_max_px_h);
                                Some((
                                    total_height,
                                    Some(preview),
                                    false,
                                    auto_flag_step.load(Ordering::Relaxed),
                                    false,
                                ))
                            }
                            StitchStepOutcome::BudgetReached { total_height } => {
                                let preview =
                                    stitcher.preview_strip_tail(strip_px_w, strip_max_px_h);
                                Some((total_height, Some(preview), true, false, true))
                            }
                            StitchStepOutcome::DuplicateOrStopped
                                if stitcher.is_scroll_stopped() =>
                            {
                                auto_flag_step.store(false, Ordering::Relaxed);
                                Some((stitcher.current_height(), None, false, false, false))
                            }
                            _ => None,
                        }
                    })
                    .await;

                if let Some((total_h, preview, budget_hit, auto_on, should_break)) = step_out {
                    push_scroll_ui(total_h, preview, budget_hit, auto_on, cx);
                    if should_break {
                        break;
                    }
                }
            }

            let cancelled = cancel_worker.load(Ordering::Relaxed);
            let final_img = cx
                .background_executor()
                .spawn(async move {
                    if cancelled {
                        return None;
                    }
                    let stitcher = stitcher_cell.lock().ok().and_then(|mut g| g.take())?;
                    Some(stitcher.finalize())
                })
                .await;

            let _ = this.update(cx, |coord, cx| {
                coord.scroll_stop_flag = None;
                coord.scroll_cancel_flag = None;
                coord.scroll_auto_flag = None;
                coord.close_scroll_windows(cx);
                if let Some(img) = final_img {
                    coord.open_editor_for_image(img, None, cx);
                }
            });
        })
        .detach();
    }

    pub fn set_scroll_auto(&self, enabled: bool) {
        if let Some(flag) = &self.scroll_auto_flag {
            flag.store(enabled, Ordering::Relaxed);
        }
    }

    /// Finishes scrolling capture and opens the stitched result in the annotation/export editor.
    pub fn stop_scroll_capture(&mut self) {
        if let Some(flag) = self.scroll_stop_flag.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.scroll_auto_flag = None;
    }

    /// Cancels scrolling capture and discards intermediate frames without opening the editor.
    pub fn cancel_scroll_capture(&mut self) {
        if let Some(c) = self.scroll_cancel_flag.take() {
            c.store(true, Ordering::Relaxed);
        }
        if let Some(flag) = self.scroll_stop_flag.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.scroll_auto_flag = None;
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
