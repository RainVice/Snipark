use std::collections::HashMap;
use std::fs;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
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
    ScrollDirection, ScrollPreviewFrame, ScrollStitcher, StitchConfig, StitchStepOutcome,
    adaptive_scroll_notches, compute_scroll_preview_window_size, frame_motion_diff,
    parse_color_pin_text, sanitize_pin_text,
};
use snipark_domain::{
    CaptureSettings, EntryId, GlassSettings, Point, Rect, ResolvedLocale, ThemeMode,
};
use snipark_i18n::{TextKey, t, t_args};
use snipark_platform::{
    configure_capture_overlay_window, configure_pin_window, configure_scroll_frame_window,
    configure_scroll_hud_window, display_id_from_work_area, force_activate_floating_window,
    native_window_token, position_capture_overlay_window_physical, position_floating_window,
    prepare_cloaked_floating_window, raise_floating_window, reveal_floating_window,
    write_png_to_os_clipboard,
};

use crate::capture::overlay_view::{CaptureOverlayView, CaptureSessionState, EDITOR_GLASS_PAD};
use crate::capture::pin_view::PinWindowView;
use crate::capture::scroll_hud_view::{
    SCROLL_TOOLBAR_GLASS_PAD, ScrollFrameView, ScrollPreviewView, ScrollToolbarView,
    compute_scroll_toolbar_pill_size,
};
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

/// Requested exit action from PixPin-style `ScrollToolbarView` (stored atomically).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ScrollFinishAction {
    Running = 0,
    Edit = 1,
    Ocr = 2,
    Pin = 3,
    Save = 4,
    Copy = 5,
    Cancel = 6,
}

impl ScrollFinishAction {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Edit,
            2 => Self::Ocr,
            3 => Self::Pin,
            4 => Self::Save,
            5 => Self::Copy,
            6 => Self::Cancel,
            _ => Self::Running,
        }
    }
}

struct ScrollWorkerControl {
    finish_action: AtomicU8,
    auto_enabled: AtomicBool,
    direction: AtomicU8, // 0 = Vertical, 1 = Horizontal
    reset_seq: AtomicU64,
}

impl ScrollWorkerControl {
    fn new() -> Self {
        Self {
            finish_action: AtomicU8::new(ScrollFinishAction::Running as u8),
            auto_enabled: AtomicBool::new(false),
            direction: AtomicU8::new(0),
            reset_seq: AtomicU64::new(0),
        }
    }

    fn action(&self) -> ScrollFinishAction {
        ScrollFinishAction::from_u8(self.finish_action.load(Ordering::Acquire))
    }

    fn direction(&self) -> ScrollDirection {
        if self.direction.load(Ordering::Acquire) == 1 {
            ScrollDirection::Horizontal
        } else {
            ScrollDirection::Vertical
        }
    }
}

struct OverlayWindowEntry {
    handle: AnyWindowHandle,
    view: Entity<CaptureOverlayView>,
    raw_token: usize,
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
    view: Entity<ScrollToolbarView>,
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
    active_session: Option<Entity<CaptureSessionState>>,
    refresh_in_flight: bool,
    pending_overlay_opens: usize,
    pins: HashMap<PinId, PinWindowEntry>,
    next_pin_id: u64,

    // Shared tool preferences remembered across screenshot & pin sessions
    pub last_tool: AnnotationTool,
    pub last_color: RgbaColor,
    pub last_stroke_width: f32,

    // Active scrolling capture state (decoupled from fullscreen overlays!)
    scroll_control: Option<Arc<ScrollWorkerControl>>,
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
            active_session: None,
            refresh_in_flight: false,
            pending_overlay_opens: 0,
            pins: HashMap::new(),
            next_pin_id: 1,
            last_tool: AnnotationTool::Rect,
            last_color: DEFAULT_PALETTE[0],
            last_stroke_width: 3.0,
            scroll_control: None,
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
        if let Some(first) = self.overlays.first() {
            let session = first.view.read(cx).session_entity();
            session.update(cx, |s, cx| {
                s.locale = locale;
                s.theme_mode = theme_mode;
                s.glass = glass;
                cx.notify();
            });
        }
        for entry in self.pins.values() {
            entry.view.update(cx, |v, cx| {
                v.sync_appearance(locale, theme_mode, glass, cx);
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

        let display_open_specs: Vec<(Option<gpui::DisplayId>, PixelRect, Rect)> = displays
            .iter()
            .map(|d| {
                (
                    display_id_from_work_area(&d.id).map(gpui::DisplayId::from),
                    d.physical_bounds,
                    d.logical_bounds,
                )
            })
            .collect();

        let session = cx.new(|_| {
            CaptureSessionState::new(
                displays,
                windows,
                self.settings.clone(),
                self.locale,
                self.theme_mode,
                self.glass,
                self.last_tool,
                self.last_color,
                self.last_stroke_width,
                false,
                None,
            )
        });
        self.active_session = Some(session.clone());
        self.refresh_in_flight = false;

        for (idx, (display_id, disp_phys, disp_logical)) in
            display_open_specs.into_iter().enumerate()
        {
            let bounds = Bounds {
                origin: GpuiPoint {
                    x: px(disp_logical.origin.x),
                    y: px(disp_logical.origin.y),
                },
                size: GpuiSize {
                    width: px(disp_logical.size.width),
                    height: px(disp_logical.size.height),
                },
            };
            let image_rect = Rect::new(0.0, 0.0, disp_logical.size.width, disp_logical.size.height);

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

            let coord_for_view = coord.clone();
            let session_for_view = session.clone();
            let is_active_display = idx == 0;

            cx.open_window(options, move |window, cx| {
                let raw_token = if let Ok(raw) = HasWindowHandle::window_handle(window) {
                    let raw_handle = raw.as_raw();
                    configure_capture_overlay_window(raw_handle);
                    position_capture_overlay_window_physical(raw_handle, disp_phys);
                    window.bounds_changed(cx);
                    if defer_show {
                        prepare_cloaked_floating_window(raw_handle);
                    }
                    native_window_token(raw_handle).unwrap_or(0)
                } else {
                    0
                };
                let view = cx.new(|cx| {
                    CaptureOverlayView::new(
                        coord_for_view.clone(),
                        session_for_view,
                        idx,
                        image_rect,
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
                            raw_token,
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
                                let raw_handle = raw.as_raw();
                                // Re-verify exact 0-offset client alignment right before reveal in
                                // case `WM_DPICHANGED` adjusted non-client metrics on secondary monitors.
                                position_capture_overlay_window_physical(raw_handle, disp_phys);
                                window.bounds_changed(cx);
                                reveal_floating_window(raw_handle, is_active_display);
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

    /// Asynchronously recaptures fresh desktop pixels behind all active screenshot overlays
    /// (single click or continuous hold-to-refresh) while preserving the current selection,
    /// corner radius, aspect lock, drop shadow, and every drawn annotation.
    ///
    /// Strictly non-reentrant: NEVER reads any `Entity<CaptureOverlayView>` synchronously (uses
    /// `self.active_session`), runs OS `BitBlt`/`DwmFlush` off the UI thread on
    /// `background_executor`, guards overlapping calls with `refresh_in_flight`, and updates each
    /// overlay texture via `cx.defer`.
    pub fn request_refresh_overlay_displays(
        &mut self,
        continuous_hold: bool,
        cx: &mut Context<Self>,
    ) {
        if self.refresh_in_flight || self.overlays.is_empty() {
            return;
        }
        let Some(session) = self.active_session.clone() else {
            return;
        };
        if session.read(cx).editor_only {
            return;
        }

        let mut exclude_tokens = if self.settings.exclude_snipark_windows {
            (self.callbacks.exclude_tokens_provider)(cx)
        } else {
            Vec::new()
        };
        for entry in &self.overlays {
            if entry.raw_token != 0 && !exclude_tokens.contains(&entry.raw_token) {
                exclude_tokens.push(entry.raw_token);
            }
        }

        self.refresh_in_flight = true;
        let expected_epoch = self.overlay_epoch;
        let port = self.capture_port.clone();
        let bg_task = cx
            .background_executor()
            .spawn(async move { port.capture_all_displays(&exclude_tokens) });

        cx.spawn(async move |this, cx| {
            let fresh_res = bg_task.await;
            let _ = this.update(cx, |c, cx| {
                c.refresh_in_flight = false;
                if c.overlay_epoch != expected_epoch {
                    return;
                }
                let Ok(fresh_displays) = fresh_res else {
                    return;
                };
                if fresh_displays.is_empty() {
                    return;
                }
                let Some(session) = c.active_session.clone() else {
                    return;
                };

                let mut updated = false;
                session.update(cx, |s, cx| {
                    for (i, meta) in s.displays.iter_mut().enumerate() {
                        let matched = fresh_displays
                            .iter()
                            .find(|f| f.physical_bounds == meta.physical_bounds)
                            .or_else(|| fresh_displays.get(i));
                        if let Some(fresh) = matched {
                            let next_arc = Arc::new(fresh.image.clone());
                            meta.image = next_arc.clone();
                            if let Some(pair) = s.display_pairs.get_mut(i) {
                                pair.1 = next_arc;
                            }
                            updated = true;
                        }
                    }
                    if updated {
                        s.refresh_count = s.refresh_count.wrapping_add(1);
                        s.magnifier_last_px = None;
                        let cur = s.cursor_phys;
                        s.update_magnifier_at(cur);
                        s.set_refresh_hud(continuous_hold);
                        cx.notify();
                    }
                });

                if !updated {
                    return;
                }

                let targets: Vec<(AnyWindowHandle, Entity<CaptureOverlayView>)> = c
                    .overlays
                    .iter()
                    .map(|e| (e.handle, e.view.clone()))
                    .collect();
                for (handle, view) in targets {
                    cx.defer(move |cx| {
                        let _ = handle.update(cx, |_, window, cx| {
                            view.update(cx, |v, cx| v.reload_display_image(window, cx));
                        });
                    });
                }
            });
        })
        .detach();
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
        self.open_editor_for_image_inner(image, source_ref, false, cx);
    }

    fn open_editor_for_image_inner(
        &mut self,
        image: PixelBuffer,
        source_ref: Option<(EntryId, u64)>,
        auto_ocr: bool,
        cx: &mut Context<Self>,
    ) {
        self.close_overlay_windows_only(cx);
        let pad = EDITOR_GLASS_PAD;
        let header_h = 38.0f32;
        let dock_zone_h = 114.0f32;
        let side_pad = 24.0f32;

        // Query active monitor logical bounds & DPI so the editor window centers nicely and grabs
        // a real desktop backdrop for its Settings-grade frosted Liquid Glass surface (zero black box!).
        let exclude_tokens = if self.settings.exclude_snipark_windows {
            (self.callbacks.exclude_tokens_provider)(cx)
        } else {
            Vec::new()
        };
        let active_mon = self
            .capture_port
            .capture_all_displays(&exclude_tokens)
            .ok()
            .and_then(|mut d| (!d.is_empty()).then(|| d.remove(0)));

        let (mon_logical, mon_scale) = active_mon
            .as_ref()
            .map(|d| (d.logical_bounds, d.scale_factor.max(1.0)))
            .unwrap_or((Rect::new(0.0, 0.0, 1440.0, 900.0), 1.0));

        let max_card_w = (mon_logical.size.width - 72.0).clamp(640.0, 1260.0);
        let max_card_h = (mon_logical.size.height - 72.0).clamp(400.0, 880.0);
        let max_canvas_w = (max_card_w - side_pad * 2.0).max(240.0);
        let max_canvas_h = (max_card_h - header_h - dock_zone_h - 12.0).max(160.0);

        let img_w = image.width.max(1) as f32;
        let img_h = image.height.max(1) as f32;
        let fit = (max_canvas_w / img_w).min(max_canvas_h / img_h).min(1.0);
        let canvas_w = (img_w * fit).round().max(120.0);
        let canvas_h = (img_h * fit).round().max(90.0);

        // Card width always fits BOTH the canvas AND the full editor Liquid Glass dock without clipping.
        let card_w = (canvas_w + side_pad * 2.0).clamp(620.0, max_card_w);
        let card_h = (canvas_h + header_h + dock_zone_h + 12.0).clamp(380.0, max_card_h);
        let win_w = card_w + pad * 2.0;
        let win_h = card_h + pad * 2.0;
        let win_x = (mon_logical.left() + (mon_logical.size.width - win_w) * 0.5)
            .round()
            .max(mon_logical.left() + 8.0);
        let win_y = (mon_logical.top() + (mon_logical.size.height - win_h) * 0.5)
            .round()
            .max(mon_logical.top() + 8.0);
        let win_rect = Rect::new(win_x, win_y, win_w, win_h);

        let img_origin_x = pad + ((card_w - canvas_w) * 0.5).round();
        let img_origin_y = pad + header_h + 6.0;
        let image_rect = Rect::new(img_origin_x, img_origin_y, canvas_w, canvas_h);

        // Crop real desktop pixels behind `win_rect` from active monitor snapshot for Liquid Glass.
        let editor_backdrop = active_mon.and_then(|mon| {
            let rel_x = ((win_x - mon.logical_bounds.left()) * mon.scale_factor).round() as i32;
            let rel_y = ((win_y - mon.logical_bounds.top()) * mon.scale_factor).round() as i32;
            let crop_w = (win_w * mon.scale_factor).round().max(16.0) as u32;
            let crop_h = (win_h * mon.scale_factor).round().max(16.0) as u32;
            let clamped = PixelRect::new(rel_x, rel_y, crop_w, crop_h)
                .clamp_within(PixelRect::new(0, 0, mon.image.width, mon.image.height));
            (!clamped.is_empty())
                .then(|| mon.image.crop(clamped).ok())
                .flatten()
                .map(Arc::new)
        });

        let phys_bounds = PixelRect::new(0, 0, image.width, image.height);
        let snap = DisplaySnapshot {
            id: "editor".into(),
            logical_bounds: win_rect,
            physical_bounds: phys_bounds,
            scale_factor: (img_w / canvas_w).max(1.0),
            is_primary: true,
            image,
        };
        let session = cx.new(|_| {
            CaptureSessionState::new(
                vec![snap],
                Arc::new(Vec::new()),
                self.settings.clone(),
                self.locale,
                self.theme_mode,
                self.glass,
                self.last_tool,
                self.last_color,
                self.last_stroke_width,
                true,
                source_ref,
            )
        });
        self.active_session = Some(session.clone());
        self.refresh_in_flight = false;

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
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };
        let coord = cx.entity();
        let expected_epoch = self.overlay_epoch;
        self.pending_overlay_opens = 1;

        cx.open_window(options, move |window, cx| {
            let raw_token = if let Ok(raw) = HasWindowHandle::window_handle(window) {
                let raw_handle = raw.as_raw();
                configure_capture_overlay_window(raw_handle);
                position_floating_window(raw_handle, win_rect, mon_scale);
                window.bounds_changed(cx);
                if defer_show {
                    prepare_cloaked_floating_window(raw_handle);
                }
                native_window_token(raw_handle).unwrap_or(0)
            } else {
                0
            };
            let view = cx.new(|cx| {
                CaptureOverlayView::new(coord.clone(), session, 0, image_rect, editor_backdrop, cx)
            });
            view.read(cx).focus_handle(cx).focus(window, cx);
            let handle = gpui::Window::window_handle(window);
            let still_active = coord.update(cx, |c, _| {
                c.pending_overlay_opens = c.pending_overlay_opens.saturating_sub(1);
                if c.overlay_epoch == expected_epoch {
                    c.overlays.push(OverlayWindowEntry {
                        handle,
                        view: view.clone(),
                        raw_token,
                    });
                    true
                } else {
                    false
                }
            });
            if !still_active {
                view.update(cx, |v, cx| v.release_gpu_images(window, cx));
                window.remove_window();
            } else {
                if auto_ocr {
                    let view_ocr = view.downgrade();
                    window.defer(cx, move |_, cx| {
                        let _ = view_ocr.update(cx, |v, cx| v.trigger_ocr(false, cx));
                    });
                }
                if defer_show {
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
        self.active_session = None;
        self.refresh_in_flight = false;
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
            let view = tb.view;
            cx.defer(move |cx| {
                let _ = h.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| v.release_gpu_images(window, cx));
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
        let glass = self.glass;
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
                PinWindowView::new(
                    coord.clone(),
                    item,
                    locale,
                    theme_mode,
                    glass,
                    dbl_close,
                    cx,
                )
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

    /// Starts bidirectional (Vertical / Horizontal, Forward & Reverse) scrolling screenshot capture
    /// inside `phys_rect` (`doc/12-capture.md`).
    ///
    /// Immediately closes fullscreen opaque capture overlays so the real target application
    /// underneath is visible and directly scrollable, opens:
    /// 1. Click-through capture-excluded blue frame border (`ScrollFrameView`),
    /// 2. Live preview strip (`ScrollPreviewView`) with PixPin's green current-viewport overlay
    ///    positioned beside the frame (Vertical) or below/above (Horizontal), growing dynamically,
    /// 3. PixPin-style horizontal floating action toolbar (`ScrollToolbarView`) with live `W × H`,
    ///    `纵向/横向` switch, non-hijacking Auto-Scroll, Reset, Edit, OCR, Pin, Save, Cancel, Copy.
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
        self.close_overlay_windows_only(cx);

        let control = Arc::new(ScrollWorkerControl::new());
        self.scroll_control = Some(control.clone());
        let expected_scroll_epoch = self.scroll_epoch;

        let max_preview_win_w = (display_logical.size.width - 48.0).clamp(220.0, 1200.0);
        let max_preview_win_h = (display_logical.size.height - 48.0).clamp(180.0, 960.0);

        // Unified Liquid Glass horizontal toolbar anchored directly below the capture frame,
        // padded by `SCROLL_TOOLBAR_GLASS_PAD` for smooth outer elevation shadow & zero clipping.
        let (pill_w_pref, pill_h_pref) = compute_scroll_toolbar_pill_size(self.locale);
        let pad = SCROLL_TOOLBAR_GLASS_PAD;
        let max_tb_w = (display_logical.size.width - 8.0).max(400.0);
        let tb_w = (pill_w_pref + pad * 2.0).min(max_tb_w);
        let tb_h = pill_h_pref + pad * 2.0;
        let tb_x = (logical_rect.left() + (logical_rect.size.width - tb_w) * 0.5).clamp(
            display_logical.left() + 4.0,
            (display_logical.right() - tb_w - 4.0).max(display_logical.left() + 4.0),
        );
        let tb_y = if logical_rect.bottom() + 10.0 - pad + tb_h <= display_logical.bottom() - 4.0 {
            logical_rect.bottom() + 10.0 - pad
        } else if logical_rect.top() - 10.0 + pad - tb_h >= display_logical.top() + 4.0 {
            logical_rect.top() - 10.0 + pad - tb_h
        } else {
            (display_logical.bottom() - tb_h - 4.0).max(display_logical.top() + 4.0)
        };
        let tb_rect = Rect::new(tb_x, tb_y, tb_w, tb_h);

        let layout_preview_rect = move |dir: ScrollDirection, total_w: u32, total_h: u32| -> Rect {
            let (pw, mut ph) = compute_scroll_preview_window_size(
                dir,
                total_w,
                total_h,
                logical_rect.size.width,
                logical_rect.size.height,
                max_preview_win_w,
                max_preview_win_h,
            );
            let min_x = display_logical.left() + 8.0;
            let min_y = display_logical.top() + 8.0;
            let max_x = display_logical.right() - 8.0;
            let max_y = display_logical.bottom() - 8.0;
            match dir {
                ScrollDirection::Vertical => {
                    // Prefer placing preview outside BOTH `logical_rect` AND `tb_rect` horizontally
                    // so growing taller can never collide with the toolbar!
                    let right_clear_x = logical_rect.right().max(tb_rect.right()) + 12.0;
                    let left_clear_x = logical_rect.left().min(tb_rect.left()) - 12.0 - pw;
                    let (px_x, horiz_hits_tb) = if right_clear_x + pw <= max_x {
                        (right_clear_x, false)
                    } else if left_clear_x >= min_x {
                        (left_clear_x, false)
                    } else if logical_rect.right() + 12.0 + pw <= max_x {
                        let x = logical_rect.right() + 12.0;
                        let hits = x < tb_rect.right() + 8.0 && x + pw > tb_rect.left() - 8.0;
                        (x, hits)
                    } else if logical_rect.left() - 12.0 - pw >= min_x {
                        let x = logical_rect.left() - 12.0 - pw;
                        let hits = x < tb_rect.right() + 8.0 && x + pw > tb_rect.left() - 8.0;
                        (x, hits)
                    } else {
                        let x = (max_x - pw).max(min_x);
                        let hits = x < tb_rect.right() + 8.0 && x + pw > tb_rect.left() - 8.0;
                        (x, hits)
                    };

                    let px_y = if horiz_hits_tb {
                        let room_above = (tb_rect.top() - 10.0 - min_y).max(0.0);
                        let room_below = (max_y - (tb_rect.bottom() + 10.0)).max(0.0);
                        if room_above >= room_below {
                            ph = ph.min(room_above.max(96.0));
                            logical_rect
                                .top()
                                .clamp(min_y, (tb_rect.top() - 10.0 - ph).max(min_y))
                        } else {
                            let top_b = tb_rect.bottom() + 10.0;
                            ph = ph.min(room_below.max(96.0));
                            top_b.min((max_y - ph).max(min_y))
                        }
                    } else {
                        logical_rect.top().clamp(min_y, (max_y - ph).max(min_y))
                    };
                    Rect::new(px_x, px_y, pw, ph)
                }
                ScrollDirection::Horizontal => {
                    let px_x = logical_rect.left().clamp(min_x, (max_x - pw).max(min_x));
                    let below_top = tb_rect.bottom() + 10.0;
                    let room_below = (max_y - below_top).max(0.0);
                    let above_bottom = logical_rect.top().min(tb_rect.top()) - 10.0;
                    let room_above = (above_bottom - min_y).max(0.0);
                    let px_y = if room_below >= ph {
                        below_top
                    } else if room_above >= ph {
                        above_bottom - ph
                    } else if room_below >= room_above && room_below >= 64.0 {
                        ph = room_below;
                        below_top
                    } else if room_above >= 64.0 {
                        ph = room_above;
                        above_bottom - ph
                    } else {
                        // Last resort when display is ultra-short: clamp above toolbar.
                        ph = ph.min((tb_rect.top() - 8.0 - min_y).max(64.0));
                        min_y
                    };
                    Rect::new(px_x, px_y, pw, ph)
                }
            }
        };

        let init_prev_rect =
            layout_preview_rect(ScrollDirection::Vertical, phys_rect.width, phys_rect.height);

        // Outset click-through frame by 3 logical px so its border sits cleanly outside `phys_rect`.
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

        // Shared slots created before opening Preview & Toolbar so Preview reveal can also raise
        // Toolbar strictly above it in Z-order.
        type PreviewSlot =
            Arc<Mutex<Option<(AnyWindowHandle, WeakEntity<ScrollPreviewView>, Rect)>>>;
        type ToolbarSlot = Arc<Mutex<Option<(AnyWindowHandle, WeakEntity<ScrollToolbarView>)>>>;
        let preview_slot: PreviewSlot = Arc::new(Mutex::new(None));
        let toolbar_slot: ToolbarSlot = Arc::new(Mutex::new(None));

        // 2. Open pure dynamic capture-excluded preview strip with green current-viewport overlay.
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
        let preview_slot_open = preview_slot.clone();
        let toolbar_slot_prev_reveal = toolbar_slot.clone();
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
                                if let Some((tb_h, _)) =
                                    toolbar_slot_prev_reveal.lock().ok().and_then(|g| g.clone())
                                {
                                    cx.defer(move |cx| {
                                        let _ = tb_h.update(cx, |_, tb_win, _| {
                                            if let Ok(tb_raw) =
                                                HasWindowHandle::window_handle(tb_win)
                                            {
                                                raise_floating_window(tb_raw.as_raw());
                                            }
                                        });
                                    });
                                }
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

        // 3. Open separate Liquid Glass horizontal floating toolbar directly below the frame.
        let tb_phys = PixelRect::new(
            (tb_rect.origin.x * scale_factor).round() as i32,
            (tb_rect.origin.y * scale_factor).round() as i32,
            (tb_rect.size.width * scale_factor).round().max(16.0) as u32,
            (tb_rect.size.height * scale_factor).round().max(16.0) as u32,
        );
        let tb_backdrop = self
            .capture_port
            .capture_screen_pixel_rect(tb_phys)
            .ok()
            .map(Arc::new);
        let tb_theme_mode = self.theme_mode;
        let tb_glass = self.glass;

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
        let toolbar_slot_open = toolbar_slot.clone();
        let coord_tb = coord.clone();
        let init_w = phys_rect.width;
        let init_h = phys_rect.height;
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
                let view = cx.new(|cx| {
                    ScrollToolbarView::new(
                        coord_tb.clone(),
                        locale,
                        tb_theme_mode,
                        tb_glass,
                        init_w,
                        init_h,
                        tb_rect,
                        display_logical,
                        scale_factor,
                        tb_backdrop,
                        cx,
                    )
                });
                let handle = gpui::Window::window_handle(window);
                let still_active = coord_tb.update(cx, |c, _| {
                    if c.scroll_epoch == expected_scroll_epoch {
                        c.scroll_toolbar = Some(ScrollToolbarEntry {
                            handle,
                            view: view.clone(),
                        });
                        true
                    } else {
                        false
                    }
                });
                if still_active {
                    if let Ok(mut guard) = toolbar_slot_open.lock() {
                        *guard = Some((handle, view.downgrade()));
                    }
                    if defer_show {
                        let coord_rev = coord_tb.clone();
                        window.refresh();
                        window.on_next_frame(move |window, cx| {
                            if coord_rev.read(cx).scroll_epoch == expected_scroll_epoch
                                && let Ok(raw) = HasWindowHandle::window_handle(window)
                            {
                                reveal_floating_window(raw.as_raw(), false);
                                raise_floating_window(raw.as_raw());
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

        // 4. Background bidirectional capture, frame-settling auto-scroll & stitching loop.
        let capture_port = self.capture_port.clone();
        let ctrl_worker = control;
        let phys_center = (
            phys_rect.x + (phys_rect.width as i32) / 2,
            phys_rect.y + (phys_rect.height as i32) / 2,
        );
        let logical_center = Point {
            x: logical_rect.left() + logical_rect.size.width * 0.5,
            y: logical_rect.top() + logical_rect.size.height * 0.5,
        };
        let render_scale = scale_factor.clamp(1.0, 2.0);

        let build_preview_for = move |stitcher: &mut ScrollStitcher| -> ScrollPreviewFrame {
            let dir = stitcher.direction();
            let (tw, th) = stitcher.dimensions();
            let rect = layout_preview_rect(dir, tw, th);
            let (cross_px, max_axis_px) = match dir {
                ScrollDirection::Vertical => (
                    ((rect.size.width - SCROLL_PREVIEW_CHROME_PX).max(64.0) * render_scale).round()
                        as u32,
                    ((rect.size.height - SCROLL_PREVIEW_CHROME_PX).max(64.0) * render_scale).round()
                        as u32,
                ),
                ScrollDirection::Horizontal => (
                    ((rect.size.height - SCROLL_PREVIEW_CHROME_PX).max(64.0) * render_scale).round()
                        as u32,
                    ((rect.size.width - SCROLL_PREVIEW_CHROME_PX).max(64.0) * render_scale).round()
                        as u32,
                ),
            };
            stitcher.preview_frame(cross_px, max_axis_px)
        };

        cx.spawn(async move |this, cx| {
            // Let closing fullscreen opaque capture overlays leave the DWM compositor.
            cx.background_executor()
                .timer(Duration::from_millis(90))
                .await;
            if ctrl_worker.action() != ScrollFinishAction::Running {
                let _ = this.update(cx, |c, cx| c.close_scroll_windows(cx));
                return;
            }

            let cap_init = capture_port.clone();
            let init_dir = ctrl_worker.direction();
            let init_res = cx
                .background_executor()
                .spawn(async move {
                    let initial = cap_init.capture_screen_pixel_rect(phys_rect)?;
                    let cfg = StitchConfig {
                        direction: init_dir,
                        ..StitchConfig::default()
                    };
                    let mut stitcher = ScrollStitcher::new(initial, cfg);
                    let preview = build_preview_for(&mut stitcher);
                    Ok::<_, snipark_capture::CaptureError>((stitcher, preview))
                })
                .await;

            let (stitcher_cell, init_preview) = match init_res {
                Ok((st, prev)) => (Arc::new(Mutex::new(Some(st))), prev),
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

            let push_scroll_ui = |preview: Option<ScrollPreviewFrame>,
                                  total_w: u32,
                                  total_h: u32,
                                  dir: ScrollDirection,
                                  budget_hit: bool,
                                  auto_on: bool,
                                  cx: &mut gpui::AsyncApp| {
                let mut preview_resized = false;
                if let Some(prev_frame) = preview {
                    let next_rect = layout_preview_rect(dir, total_w, total_h);
                    let slot_snapshot = preview_slot.lock().ok().and_then(|mut guard| {
                        let (handle, weak, cur_rect) = guard.as_mut()?;
                        let size_changed = (next_rect.size.height - cur_rect.size.height).abs()
                            >= 1.0
                            || (next_rect.size.width - cur_rect.size.width).abs() >= 1.0;
                        let pos_changed = (next_rect.origin.x - cur_rect.origin.x).abs() >= 1.0
                            || (next_rect.origin.y - cur_rect.origin.y).abs() >= 1.0;
                        let resized = size_changed || pos_changed;
                        let prev_expected = *cur_rect;
                        if resized {
                            *cur_rect = next_rect;
                        }
                        Some((*handle, weak.clone(), next_rect, prev_expected, resized))
                    });
                    if let Some((handle, weak, next_rect, prev_expected, resized)) = slot_snapshot {
                        preview_resized = resized;
                        let _ = handle.update(cx, |_, window, cx| {
                            if resized {
                                // Respect manual window drag by keeping live origin when user moved preview!
                                let wb = window.bounds();
                                let user_dragged = (wb.origin.x.as_f32() - prev_expected.origin.x)
                                    .abs()
                                    > 8.0
                                    || (wb.origin.y.as_f32() - prev_expected.origin.y).abs() > 8.0;
                                let applied = if user_dragged {
                                    Rect::new(
                                        wb.origin.x.as_f32().clamp(
                                            display_logical.left() + 8.0,
                                            (display_logical.right() - next_rect.size.width - 8.0)
                                                .max(display_logical.left() + 8.0),
                                        ),
                                        wb.origin.y.as_f32().clamp(
                                            display_logical.top() + 8.0,
                                            (display_logical.bottom()
                                                - next_rect.size.height
                                                - 8.0)
                                                .max(display_logical.top() + 8.0),
                                        ),
                                        next_rect.size.width,
                                        next_rect.size.height,
                                    )
                                } else {
                                    next_rect
                                };
                                if cfg!(target_os = "windows") {
                                    if let Ok(raw) = HasWindowHandle::window_handle(window) {
                                        position_floating_window(
                                            raw.as_raw(),
                                            applied,
                                            scale_factor,
                                        );
                                    }
                                } else {
                                    window.resize(gpui::size(
                                        px(applied.size.width),
                                        px(applied.size.height),
                                    ));
                                }
                                window.bounds_changed(cx);
                            }
                            let _ = weak.update(cx, |pv, cx| {
                                pv.update_preview(prev_frame, window, cx);
                            });
                            window.refresh();
                        });
                    }
                }
                let tb_opt = toolbar_slot.lock().ok().and_then(|g| g.clone());
                if let Some((tb_handle, tb_weak)) = tb_opt {
                    let _ = tb_handle.update(cx, |_, tb_win, cx| {
                        let _ = tb_weak.update(cx, |tb, cx| {
                            tb.sync_status(total_w, total_h, dir, auto_on, cx);
                        });
                        // Keep `ScrollToolbarView` strictly above `ScrollPreviewView` in Z-order
                        // after every preview resize/reposition so preview can NEVER cover UI!
                        if preview_resized
                            && let Ok(tb_raw) = HasWindowHandle::window_handle(tb_win)
                        {
                            raise_floating_window(tb_raw.as_raw());
                        }
                        tb_win.refresh();
                    });
                }
                if budget_hit {
                    let _ = this.update(cx, |c, cx| {
                        let msg = t(locale, TextKey::CaptureScrollBudgetHit).to_string();
                        (c.callbacks.on_toast)(msg, false, cx);
                    });
                }
            };

            let (iw, ih) = (init_preview.total_width, init_preview.total_height);
            push_scroll_ui(Some(init_preview), iw, ih, init_dir, false, false, cx);

            let mut seen_reset_seq = ctrl_worker.reset_seq.load(Ordering::Acquire);
            let mut post_msg_stalls: u32 = 0;

            while ctrl_worker.action() == ScrollFinishAction::Running {
                // Handle direction switch or manual Reset immediately.
                let cur_reset_seq = ctrl_worker.reset_seq.load(Ordering::Acquire);
                if cur_reset_seq != seen_reset_seq {
                    seen_reset_seq = cur_reset_seq;
                    post_msg_stalls = 0;
                    let next_dir = ctrl_worker.direction();
                    let cap_r = capture_port.clone();
                    let st_r = stitcher_cell.clone();
                    let reset_out = cx
                        .background_executor()
                        .spawn(async move {
                            let fresh = cap_r.capture_screen_pixel_rect(phys_rect).ok()?;
                            let cfg = StitchConfig {
                                direction: next_dir,
                                ..StitchConfig::default()
                            };
                            let mut st = ScrollStitcher::new(fresh, cfg);
                            let prev = build_preview_for(&mut st);
                            let (w, h) = st.dimensions();
                            if let Ok(mut guard) = st_r.lock() {
                                *guard = Some(st);
                            }
                            Some((prev, w, h))
                        })
                        .await;
                    if let Some((prev, w, h)) = reset_out {
                        push_scroll_ui(Some(prev), w, h, next_dir, false, false, cx);
                    }
                    continue;
                }

                let auto_enabled = ctrl_worker.auto_enabled.load(Ordering::Acquire);
                let poll_ms = if auto_enabled { 40 } else { 55 };
                cx.background_executor()
                    .timer(Duration::from_millis(poll_ms))
                    .await;
                if ctrl_worker.action() != ScrollFinishAction::Running {
                    break;
                }

                let cur_dir = ctrl_worker.direction();
                let cap_step = capture_port.clone();
                let st_step = stitcher_cell.clone();
                let ctrl_step = ctrl_worker.clone();
                let use_fallback = post_msg_stalls >= 2;

                let step_out = cx
                    .background_executor()
                    .spawn(async move {
                        let mut auto_moved = false;
                        let frame = if auto_enabled {
                            let axis_px = match cur_dir {
                                ScrollDirection::Vertical => phys_rect.height,
                                ScrollDirection::Horizontal => phys_rect.width,
                            };
                            let notches = adaptive_scroll_notches(axis_px, scale_factor);
                            // Only permit hardware SendInput fallback when the user's cursor is
                            // already inside `phys_rect` — NEVER yank/move the user's cursor!
                            let cursor_inside = cap_step
                                .current_cursor_physical_pos()
                                .is_some_and(|(cx_p, cy_p)| phys_rect.contains_point(cx_p, cy_p));
                            let before = cap_step.capture_screen_pixel_rect(phys_rect).ok()?;
                            let _ = cap_step.send_scroll_wheel_at(
                                phys_center,
                                logical_center,
                                notches,
                                cur_dir,
                                use_fallback && cursor_inside,
                            );

                            // Smooth frame-settling loop: poll at 35ms (up to ~245ms) so smooth
                            // scrolling in browsers/Electron settles cleanly before stitching!
                            let mut prev_poll = before.clone();
                            let mut settled = before.clone();
                            let mut saw_motion = false;
                            for _ in 0..7 {
                                if ctrl_step.action() != ScrollFinishAction::Running
                                    || !ctrl_step.auto_enabled.load(Ordering::Acquire)
                                {
                                    break;
                                }
                                std::thread::sleep(Duration::from_millis(35));
                                let Some(cur_poll) =
                                    cap_step.capture_screen_pixel_rect(phys_rect).ok()
                                else {
                                    break;
                                };
                                let step_diff = frame_motion_diff(&prev_poll, &cur_poll);
                                if !saw_motion && frame_motion_diff(&before, &cur_poll) >= 1.8 {
                                    saw_motion = true;
                                }
                                settled = cur_poll;
                                if saw_motion && step_diff < 1.2 {
                                    break;
                                }
                                prev_poll = settled.clone();
                            }
                            auto_moved = saw_motion;
                            settled
                        } else {
                            cap_step.capture_screen_pixel_rect(phys_rect).ok()?
                        };

                        let mut guard = st_step.lock().ok()?;
                        let stitcher = guard.as_mut()?;
                        let outcome = stitcher.push_frame(&frame);
                        let (tw, th) = stitcher.dimensions();
                        match outcome {
                            StitchStepOutcome::ExtendedForward { .. }
                            | StitchStepOutcome::ExtendedReverse { .. }
                            | StitchStepOutcome::ViewportMoved { .. } => {
                                let preview = build_preview_for(stitcher);
                                Some((
                                    Some(preview),
                                    tw,
                                    th,
                                    false,
                                    ctrl_step.auto_enabled.load(Ordering::Acquire),
                                    false,
                                    true,
                                ))
                            }
                            StitchStepOutcome::BudgetReached { .. } => {
                                ctrl_step.auto_enabled.store(false, Ordering::Release);
                                let preview = build_preview_for(stitcher);
                                Some((Some(preview), tw, th, true, false, true, true))
                            }
                            StitchStepOutcome::DuplicateOrStopped
                                if auto_enabled && stitcher.is_scroll_stopped() =>
                            {
                                ctrl_step.auto_enabled.store(false, Ordering::Release);
                                Some((None, tw, th, false, false, false, auto_moved))
                            }
                            _ => Some((
                                None,
                                tw,
                                th,
                                false,
                                ctrl_step.auto_enabled.load(Ordering::Acquire),
                                false,
                                auto_moved,
                            )),
                        }
                    })
                    .await;

                if let Some((preview, tw, th, budget_hit, auto_on, should_break, moved)) = step_out
                {
                    if auto_enabled {
                        if moved {
                            post_msg_stalls = 0;
                        } else {
                            post_msg_stalls = post_msg_stalls.saturating_add(1);
                        }
                    } else {
                        post_msg_stalls = 0;
                    }
                    if preview.is_some() || budget_hit || !auto_on {
                        push_scroll_ui(preview, tw, th, cur_dir, budget_hit, auto_on, cx);
                    }
                    if should_break {
                        break;
                    }
                }
            }

            let exit_action = ctrl_worker.action();
            let final_img = cx
                .background_executor()
                .spawn(async move {
                    if exit_action == ScrollFinishAction::Cancel {
                        return None;
                    }
                    let stitcher = stitcher_cell.lock().ok().and_then(|mut g| g.take())?;
                    Some(stitcher.finalize())
                })
                .await;

            let _ = this.update(cx, |coord, cx| {
                coord.scroll_control = None;
                coord.close_scroll_windows(cx);
                if let Some(img) = final_img {
                    match exit_action {
                        ScrollFinishAction::Copy => {
                            coord.handle_copy_image(img, false, cx);
                        }
                        ScrollFinishAction::Pin => {
                            coord.pin_image(img, Some(logical_rect), None, cx);
                        }
                        ScrollFinishAction::Save => {
                            coord.handle_save_image(img, false, cx);
                        }
                        ScrollFinishAction::Ocr => {
                            coord.open_editor_for_image_inner(img, None, true, cx);
                        }
                        ScrollFinishAction::Edit | ScrollFinishAction::Running => {
                            coord.open_editor_for_image(img, None, cx);
                        }
                        ScrollFinishAction::Cancel => {}
                    }
                }
            });
        })
        .detach();
    }

    pub fn set_scroll_auto(&self, enabled: bool) {
        if let Some(ctrl) = &self.scroll_control {
            ctrl.auto_enabled.store(enabled, Ordering::Release);
        }
    }

    pub fn set_scroll_direction(&self, dir: ScrollDirection) {
        if let Some(ctrl) = &self.scroll_control {
            ctrl.auto_enabled.store(false, Ordering::Release);
            let code = match dir {
                ScrollDirection::Vertical => 0,
                ScrollDirection::Horizontal => 1,
            };
            ctrl.direction.store(code, Ordering::Release);
            ctrl.reset_seq.fetch_add(1, Ordering::AcqRel);
        }
    }

    pub fn reset_scroll_capture(&self) {
        if let Some(ctrl) = &self.scroll_control {
            ctrl.auto_enabled.store(false, Ordering::Release);
            ctrl.reset_seq.fetch_add(1, Ordering::AcqRel);
        }
    }

    /// Finishes scrolling capture with the requested PixPin toolbar action (`Copy`/`Pin`/`Save`/`Edit`/`Ocr`).
    pub fn finish_scroll_capture(&mut self, action: ScrollFinishAction) {
        if let Some(ctrl) = self.scroll_control.take() {
            ctrl.auto_enabled.store(false, Ordering::Release);
            ctrl.finish_action.store(action as u8, Ordering::Release);
        }
    }

    /// Cancels scrolling capture and discards intermediate frames without opening the editor.
    pub fn cancel_scroll_capture(&mut self) {
        self.finish_scroll_capture(ScrollFinishAction::Cancel);
    }

    pub fn is_scroll_running(&self) -> bool {
        self.scroll_control
            .as_ref()
            .is_some_and(|c| c.action() == ScrollFinishAction::Running)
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
