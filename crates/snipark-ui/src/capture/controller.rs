use std::collections::HashMap;
use std::fs;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, Entity, Focusable, Point as GpuiPoint,
    Size as GpuiSize, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, px,
};
use snipark_capture::{
    AnnotationDocument, AnnotationTool, DEFAULT_PALETTE, DisplaySnapshot, OcrEnginePort, OcrError,
    OcrResult, PermissionState, PinClipboardContent, PinContent, PinId, PinItemState, PixelBuffer,
    PixelRect, RgbaColor, SaveFileDialogPort, ScreenCapturePort, ScrollDirection,
    parse_color_pin_text, sanitize_pin_text,
};
use snipark_domain::{CaptureSettings, EntryId, GlassSettings, Rect, ResolvedLocale, ThemeMode};
use snipark_i18n::{TextKey, t, t_args};
use snipark_platform::{
    configure_capture_overlay_window, configure_pin_window, configure_scroll_frame_window,
    configure_scroll_hud_window, display_id_from_work_area, force_activate_floating_window,
    is_macos, is_windows, native_window_token, position_capture_overlay_window_physical,
    position_floating_window, prepare_cloaked_floating_window, raise_floating_window,
    request_screen_recording_permission, reveal_floating_window, write_png_to_os_clipboard,
};

use crate::capture::ocr_window::{OcrResultWindowView, OcrWindowConfig, compute_ocr_window_layout};
use crate::capture::overlay_view::{
    CaptureOverlayConfig, CaptureOverlayView, CaptureSessionConfig, CaptureSessionState,
    EDITOR_GLASS_PAD,
};
use crate::capture::pin_view::{PinWindowConfig, PinWindowView};
use crate::capture::scroll_hud_view::{
    SCROLL_TOOLBAR_GLASS_PAD, ScrollFrameView, ScrollPreviewView, ScrollToolbarConfig,
    ScrollToolbarView, compute_scroll_toolbar_pill_size,
};
use crate::capture::scroll_runner::{
    PermissionPromptView, PreviewSlot, ScrollWorkerControl, ScrollWorkerLaunch, ToolbarSlot,
    compute_scroll_preview_rect, spawn_scroll_stitch_worker,
};
use crate::shared::translation::{
    InlineTranslationState, SharedTranslator, format_translation_error,
};
use crate::shared::ui_kit::raw_window_handle_of;

pub type StoreImageCallback = Rc<dyn Fn(PixelBuffer, bool, &mut App)>;
pub type CopyTextCallback = Rc<dyn Fn(String, &mut App)>;
pub type AttachOcrCallback = Rc<dyn Fn(EntryId, u64, String, String, &mut App)>;
pub type UnitActionCallback = Rc<dyn Fn(&mut App)>;
pub type ToastCallback = Rc<dyn Fn(String, bool, &mut App)>;
pub type ExcludeTokensProvider = Rc<dyn Fn(&App) -> Vec<usize>>;
pub type CaptureUiActiveCallback = Rc<dyn Fn(bool, &mut App)>;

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
    pub on_capture_ui_active_changed: CaptureUiActiveCallback,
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
    pub(crate) fn from_u8(v: u8) -> Self {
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

struct OcrWindowEntry {
    handle: AnyWindowHandle,
    view: Entity<OcrResultWindowView>,
}

/// Manages per-monitor fullscreen screenshot overlays, scrolling stitching loops,
/// always-on-top pin windows (image/text/color), standalone OCR result window, and local OCR tasks.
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
    ocr_window: Option<OcrWindowEntry>,
    ocr_window_epoch: u64,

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
    last_ui_active: bool,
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
            ocr_window: None,
            ocr_window_epoch: 0,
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
            last_ui_active: false,
        }
    }

    pub fn has_any_active_ui(&self) -> bool {
        !self.overlays.is_empty()
            || self.pending_overlay_opens > 0
            || !self.pins.is_empty()
            || self.ocr_window.is_some()
            || self.scroll_control.is_some()
            || self.scroll_preview.is_some()
            || self.scroll_toolbar.is_some()
            || self.scroll_frame.is_some()
            || self.permission_window.is_some()
    }

    fn sync_ui_active(&mut self, cx: &mut App) {
        let active = self.has_any_active_ui();
        if self.last_ui_active != active {
            self.last_ui_active = active;
            (self.callbacks.on_capture_ui_active_changed)(active, cx);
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
        if let Some(ocr_entry) = self.ocr_window.as_ref() {
            ocr_entry.view.update(cx, |v, cx| {
                v.sync_appearance(locale, theme_mode, glass, cx);
            });
        }
        cx.notify();
    }

    fn emit_toast(&self, msg: String, is_error: bool, cx: &mut App) {
        if let Some(session) = self.active_session.as_ref() {
            session.update(cx, |s, cx| {
                s.show_status_toast(msg.clone(), is_error);
                cx.notify();
            });
        }
        (self.callbacks.on_toast)(msg, is_error, cx);
    }

    /// Starts a full multi-monitor screenshot session (`Ctrl+1` / `Ctrl+Shift+1` on macOS).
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
            let _ = request_screen_recording_permission();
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
                let _ = request_screen_recording_permission();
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
        // Defer reveal on BOTH Windows (DWM cloak) and macOS (hidden NSWindow -> Borderless + exact
        // setFrame_display -> orderFrontRegardless/activate) so the frozen desktop NEVER jumps!
        let defer_show = is_windows() || is_macos();
        let defer_cloak = is_windows();
        self.pending_overlay_opens = displays.len();
        self.sync_ui_active(cx);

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
            CaptureSessionState::new(CaptureSessionConfig {
                displays,
                snap_windows: windows,
                settings: self.settings.clone(),
                locale: self.locale,
                theme_mode: self.theme_mode,
                glass: self.glass,
                initial_tool: self.last_tool,
                initial_color: self.last_color,
                initial_stroke: self.last_stroke_width,
                editor_only: false,
                source_entry_ref: None,
            })
        });
        self.active_session = Some(session.clone());
        self.refresh_in_flight = false;

        for (idx, (display_id, disp_phys, disp_logical)) in
            display_open_specs.into_iter().enumerate()
        {
            // On macOS, GPUI adds `screen.frame().origin` when `display_id.is_some()`, so pass
            // display-local origin `(0, 0)` here and let `position_capture_overlay_window_physical`
            // align the final global frame before reveal.
            let (win_x, win_y) = if is_macos() && display_id.is_some() {
                (0.0, 0.0)
            } else {
                (disp_logical.origin.x, disp_logical.origin.y)
            };
            let bounds = Bounds {
                origin: GpuiPoint {
                    x: px(win_x),
                    y: px(win_y),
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
                let raw_token = if let Some(raw_handle) = raw_window_handle_of(window) {
                    configure_capture_overlay_window(raw_handle);
                    position_capture_overlay_window_physical(raw_handle, disp_phys);
                    window.bounds_changed(cx);
                    if defer_cloak {
                        prepare_cloaked_floating_window(raw_handle);
                    }
                    native_window_token(raw_handle).unwrap_or(0)
                } else {
                    0
                };
                let view = cx.new(|cx| {
                    CaptureOverlayView::new(
                        CaptureOverlayConfig {
                            coordinator: coord_for_view.clone(),
                            session: session_for_view,
                            display_index: idx,
                            image_rect,
                            editor_backdrop: None,
                        },
                        cx,
                    )
                });
                if is_active_display {
                    view.read(cx).focus_handle(cx).focus(window, cx);
                }
                let handle = gpui::Window::window_handle(window);
                let coord_close = coord_for_view.clone();
                let view_close = view.downgrade();
                window.on_window_should_close(cx, move |window, cx| {
                    if let Some(v) = view_close.upgrade() {
                        v.update(cx, |v, cx| v.release_gpu_images(window, cx));
                    }
                    coord_close.update(cx, |c, cx| {
                        c.overlays.retain(|e| e.handle != handle);
                        if c.overlays.is_empty() && c.pending_overlay_opens == 0 {
                            c.active_session = None;
                            c.refresh_in_flight = false;
                        }
                        c.sync_ui_active(cx);
                        cx.notify();
                    });
                    true
                });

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
                            if let Some(raw_handle) = raw_window_handle_of(window) {
                                // Re-verify exact 0-offset client alignment right before reveal in
                                // case DPI or screen metrics changed during window creation.
                                position_capture_overlay_window_physical(raw_handle, disp_phys);
                                window.bounds_changed(cx);
                                reveal_floating_window(raw_handle, is_active_display);
                            }
                            if is_active_display {
                                cx.activate(true);
                                if let Some(v) = view_focus.upgrade() {
                                    v.read(cx).focus_handle(cx).focus(window, cx);
                                }
                            }
                        }
                    });
                } else if is_active_display {
                    if let Some(raw_handle) = raw_window_handle_of(window) {
                        force_activate_floating_window(raw_handle);
                    }
                    cx.activate(true);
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

    fn capture_active_monitor_for_window(
        &self,
        extra_exclude: &[usize],
        cx: &App,
    ) -> Option<DisplaySnapshot> {
        let mut exclude_tokens = if self.settings.exclude_snipark_windows {
            (self.callbacks.exclude_tokens_provider)(cx)
        } else {
            Vec::new()
        };
        for &tok in extra_exclude {
            if tok != 0 && !exclude_tokens.contains(&tok) {
                exclude_tokens.push(tok);
            }
        }
        self.capture_port
            .capture_all_displays(&exclude_tokens)
            .ok()
            .and_then(|mut d| (!d.is_empty()).then(|| d.remove(0)))
    }

    fn crop_monitor_backdrop(
        active_mon: Option<DisplaySnapshot>,
        win_rect: Rect,
    ) -> Option<Arc<PixelBuffer>> {
        active_mon.and_then(|mon| {
            let rel_x =
                ((win_rect.left() - mon.logical_bounds.left()) * mon.scale_factor).round() as i32;
            let rel_y =
                ((win_rect.top() - mon.logical_bounds.top()) * mon.scale_factor).round() as i32;
            let crop_w = (win_rect.size.width * mon.scale_factor).round().max(16.0) as u32;
            let crop_h = (win_rect.size.height * mon.scale_factor).round().max(16.0) as u32;
            let clamped = PixelRect::new(rel_x, rel_y, crop_w, crop_h)
                .clamp_within(PixelRect::new(0, 0, mon.image.width, mon.image.height));
            (!clamped.is_empty())
                .then(|| mon.image.crop(clamped).ok())
                .flatten()
                .map(Arc::new)
        })
    }

    /// Opens the annotation/export editor directly on an existing or stitched image (`G07`).
    pub fn open_editor_for_image(
        &mut self,
        image: PixelBuffer,
        source_ref: Option<(EntryId, u64)>,
        cx: &mut Context<Self>,
    ) {
        self.close_overlay_windows_only(cx);
        let pad = EDITOR_GLASS_PAD;
        let header_h = 38.0f32;
        let dock_zone_h = 114.0f32;
        let side_pad = 24.0f32;

        let active_mon = self.capture_active_monitor_for_window(&[], cx);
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

        let editor_backdrop = Self::crop_monitor_backdrop(active_mon, win_rect);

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
            CaptureSessionState::new(CaptureSessionConfig {
                displays: vec![snap],
                snap_windows: Arc::new(Vec::new()),
                settings: self.settings.clone(),
                locale: self.locale,
                theme_mode: self.theme_mode,
                glass: self.glass,
                initial_tool: self.last_tool,
                initial_color: self.last_color,
                initial_stroke: self.last_stroke_width,
                editor_only: true,
                source_entry_ref: source_ref,
            })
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
        let defer_show = is_windows() || is_macos();
        let defer_cloak = is_windows();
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
        self.sync_ui_active(cx);

        cx.open_window(options, move |window, cx| {
            let raw_token = if let Some(raw_handle) = raw_window_handle_of(window) {
                configure_capture_overlay_window(raw_handle);
                position_floating_window(raw_handle, win_rect, mon_scale);
                window.bounds_changed(cx);
                if defer_cloak {
                    prepare_cloaked_floating_window(raw_handle);
                }
                native_window_token(raw_handle).unwrap_or(0)
            } else {
                0
            };
            let view = cx.new(|cx| {
                CaptureOverlayView::new(
                    CaptureOverlayConfig {
                        coordinator: coord.clone(),
                        session,
                        display_index: 0,
                        image_rect,
                        editor_backdrop,
                    },
                    cx,
                )
            });
            view.read(cx).focus_handle(cx).focus(window, cx);
            let handle = gpui::Window::window_handle(window);
            let coord_close = coord.clone();
            let view_close = view.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                if let Some(v) = view_close.upgrade() {
                    v.update(cx, |v, cx| v.release_gpu_images(window, cx));
                }
                coord_close.update(cx, |c, cx| {
                    c.overlays.retain(|e| e.handle != handle);
                    if c.overlays.is_empty() && c.pending_overlay_opens == 0 {
                        c.active_session = None;
                        c.refresh_in_flight = false;
                    }
                    c.sync_ui_active(cx);
                    cx.notify();
                });
                true
            });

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
            } else if defer_show {
                let coord_reveal = coord.clone();
                let view_focus = view.downgrade();
                window.refresh();
                window.on_next_frame(move |window, cx| {
                    if coord_reveal.read(cx).overlay_epoch == expected_epoch {
                        if let Some(raw_handle) = raw_window_handle_of(window) {
                            position_floating_window(raw_handle, win_rect, mon_scale);
                            window.bounds_changed(cx);
                            reveal_floating_window(raw_handle, true);
                        }
                        cx.activate(true);
                        if let Some(v) = view_focus.upgrade() {
                            v.read(cx).focus_handle(cx).focus(window, cx);
                        }
                    }
                });
            } else {
                if let Some(raw_handle) = raw_window_handle_of(window) {
                    force_activate_floating_window(raw_handle);
                }
                cx.activate(true);
                view.read(cx).focus_handle(cx).focus(window, cx);
            }
            view
        })
        .detach();
    }

    /// Opens the standalone Liquid Glass OCR result window (source image on top, recognized text
    /// & optional inline translation below) and immediately starts local offline OCR.
    pub fn open_ocr_window(
        &mut self,
        image: PixelBuffer,
        source_ref: Option<(EntryId, u64)>,
        auto_translate: bool,
        close_overlays: bool,
        cx: &mut Context<Self>,
    ) {
        let extra_exclude: Vec<usize> = if close_overlays {
            self.overlays
                .iter()
                .map(|e| e.raw_token)
                .filter(|&t| t != 0)
                .collect()
        } else {
            Vec::new()
        };
        let active_mon = self.capture_active_monitor_for_window(&extra_exclude, cx);
        let (mon_logical, mon_scale) = active_mon
            .as_ref()
            .map(|d| (d.logical_bounds, d.scale_factor.max(1.0)))
            .unwrap_or((Rect::new(0.0, 0.0, 1440.0, 900.0), 1.0));
        let layout = compute_ocr_window_layout(image.width, image.height, mon_logical);
        let backdrop = Self::crop_monitor_backdrop(active_mon, layout.win_rect);

        if close_overlays {
            self.close_overlay_windows_only(cx);
        }
        self.close_ocr_window(cx);

        self.ocr_window_epoch = self.ocr_window_epoch.wrapping_add(1);
        let expected_epoch = self.ocr_window_epoch;
        let source_arc = Arc::new(image.clone());
        let win_rect = layout.win_rect;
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
        let defer_show = is_windows() || is_macos();
        let defer_cloak = is_windows();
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
        let locale = self.locale;
        let theme_mode = self.theme_mode;
        let glass = self.glass;
        let src_ref_for_view = source_ref.clone();

        cx.open_window(options, move |window, cx| {
            if let Some(raw_handle) = raw_window_handle_of(window) {
                configure_pin_window(raw_handle, 1.0, false);
                position_floating_window(raw_handle, win_rect, mon_scale);
                window.bounds_changed(cx);
                if defer_cloak {
                    prepare_cloaked_floating_window(raw_handle);
                }
            }
            let view = cx.new(|cx| {
                OcrResultWindowView::new(
                    OcrWindowConfig {
                        coordinator: coord.clone(),
                        source_image: source_arc,
                        source_ref: src_ref_for_view,
                        backdrop,
                        layout,
                        locale,
                        theme_mode,
                        glass,
                    },
                    cx,
                )
            });
            view.read(cx).focus_handle(cx).focus(window, cx);
            let handle = gpui::Window::window_handle(window);
            let coord_close = coord.clone();
            let view_close = view.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                if let Some(v) = view_close.upgrade() {
                    v.update(cx, |v, cx| v.release_gpu_images(window, cx));
                }
                coord_close.update(cx, |c, cx| {
                    c.clear_ocr_window_state(handle, cx);
                });
                true
            });

            let still_active = coord.update(cx, |c, cx| {
                if c.ocr_window_epoch == expected_epoch {
                    c.ocr_window = Some(OcrWindowEntry {
                        handle,
                        view: view.clone(),
                    });
                    c.sync_ui_active(cx);
                    cx.notify();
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
                    if coord_reveal.read(cx).ocr_window_epoch == expected_epoch {
                        if let Some(raw_handle) = raw_window_handle_of(window) {
                            position_floating_window(raw_handle, win_rect, mon_scale);
                            window.bounds_changed(cx);
                            reveal_floating_window(raw_handle, true);
                        }
                        cx.activate(true);
                        if let Some(v) = view_focus.upgrade() {
                            v.read(cx).focus_handle(cx).focus(window, cx);
                        }
                    }
                });
            } else {
                if let Some(raw_handle) = raw_window_handle_of(window) {
                    force_activate_floating_window(raw_handle);
                }
                cx.activate(true);
                view.read(cx).focus_handle(cx).focus(window, cx);
            }
            view
        })
        .detach();

        self.spawn_ocr_for_window(image, source_ref, auto_translate, expected_epoch, cx);
    }

    pub(crate) fn rerun_active_ocr_window(
        &mut self,
        image: PixelBuffer,
        source_ref: Option<(EntryId, u64)>,
        auto_translate: bool,
        cx: &mut Context<Self>,
    ) {
        self.ocr_window_epoch = self.ocr_window_epoch.wrapping_add(1);
        let expected_epoch = self.ocr_window_epoch;
        self.spawn_ocr_for_window(image, source_ref, auto_translate, expected_epoch, cx);
    }

    fn spawn_ocr_for_window(
        &self,
        image: PixelBuffer,
        source_ref: Option<(EntryId, u64)>,
        auto_translate: bool,
        expected_epoch: u64,
        cx: &mut Context<Self>,
    ) {
        let coord_weak = cx.entity().downgrade();
        self.run_ocr_async(
            image,
            source_ref,
            auto_translate,
            move |outcome, cx| {
                let target_view = coord_weak
                    .update(cx, |c, _| {
                        (c.ocr_window_epoch == expected_epoch)
                            .then(|| c.ocr_window.as_ref().map(|e| e.view.downgrade()))
                            .flatten()
                    })
                    .ok()
                    .flatten();
                if let Some(view) = target_view {
                    let _ = view.update(cx, |v, cx| {
                        v.apply_ocr_outcome(outcome, auto_translate, cx);
                    });
                }
            },
            cx,
        );
    }

    pub fn close_ocr_window(&mut self, cx: &mut Context<Self>) {
        self.ocr_window_epoch = self.ocr_window_epoch.wrapping_add(1);
        if let Some(entry) = self.ocr_window.take() {
            let h = entry.handle;
            let view = entry.view;
            cx.defer(move |cx| {
                if let Err(err) = h.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| v.release_gpu_images(window, cx));
                    window.remove_window();
                }) {
                    tracing::warn!("failed to close OCR result window: {err}");
                }
            });
        }
        self.sync_ui_active(cx);
        cx.notify();
    }

    pub(crate) fn clear_ocr_window_state(
        &mut self,
        handle: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        if self.ocr_window.as_ref().is_some_and(|e| e.handle == handle) {
            self.ocr_window_epoch = self.ocr_window_epoch.wrapping_add(1);
            self.ocr_window = None;
            self.sync_ui_active(cx);
            cx.notify();
        }
    }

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
                if let Err(err) = h.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| v.release_gpu_images(window, cx));
                    window.remove_window();
                }) {
                    tracing::warn!("failed to close capture overlay window: {err}");
                }
            });
        }
        self.sync_ui_active(cx);
        cx.notify();
    }

    pub fn close_all_overlays(&mut self, cx: &mut Context<Self>) {
        self.cancel_scroll_capture();
        self.close_scroll_windows(cx);
        self.close_overlay_windows_only(cx);
    }

    pub(crate) fn close_scroll_windows(&mut self, cx: &mut Context<Self>) {
        self.scroll_epoch = self.scroll_epoch.wrapping_add(1);
        if let Some(prev) = self.scroll_preview.take() {
            let h = prev.handle;
            let view = prev.view;
            cx.defer(move |cx| {
                if let Err(err) = h.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| v.release_gpu_images(window, cx));
                    window.remove_window();
                }) {
                    tracing::warn!("failed to close scroll preview window: {err}");
                }
            });
        }
        if let Some(tb) = self.scroll_toolbar.take() {
            let h = tb.handle;
            let view = tb.view;
            cx.defer(move |cx| {
                if let Err(err) = h.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| v.release_gpu_images(window, cx));
                    window.remove_window();
                }) {
                    tracing::warn!("failed to close scroll toolbar window: {err}");
                }
            });
        }
        if let Some(frame_h) = self.scroll_frame.take() {
            cx.defer(move |cx| {
                if let Err(err) = frame_h.update(cx, |_, window, _| {
                    window.remove_window();
                }) {
                    tracing::warn!("failed to close scroll frame window: {err}");
                }
            });
        }
        self.sync_ui_active(cx);
    }

    pub(crate) fn finish_scroll_worker_session(
        &mut self,
        exit_action: ScrollFinishAction,
        final_img: Option<PixelBuffer>,
        logical_rect: Rect,
        cx: &mut Context<Self>,
    ) {
        self.scroll_control = None;
        self.close_scroll_windows(cx);
        if let Some(img) = final_img {
            match exit_action {
                ScrollFinishAction::Copy => {
                    self.handle_copy_image(img, false, cx);
                }
                ScrollFinishAction::Pin => {
                    self.pin_image(img, Some(logical_rect), None, cx);
                }
                ScrollFinishAction::Save => {
                    self.handle_save_image(img, false, cx);
                }
                ScrollFinishAction::Ocr => {
                    self.open_ocr_window(img, None, false, false, cx);
                }
                ScrollFinishAction::Edit | ScrollFinishAction::Running => {
                    self.open_editor_for_image(img, None, cx);
                }
                ScrollFinishAction::Cancel => {}
            }
        }
    }

    /// Reads OS clipboard directly (`Ctrl+2` / `Ctrl+Shift+2` on macOS) and pins image, color swatch, or text.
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
        let defer_show = is_windows() || is_macos();
        let defer_cloak = is_windows();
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
            if let Some(raw_handle) = raw_window_handle_of(window) {
                configure_pin_window(raw_handle, 1.0, false);
                position_floating_window(raw_handle, bounds_rect, window.scale_factor());
                window.bounds_changed(cx);
                if defer_cloak {
                    prepare_cloaked_floating_window(raw_handle);
                }
            }
            let view = cx.new(|cx| {
                PinWindowView::new(
                    PinWindowConfig {
                        coordinator: coord.clone(),
                        item,
                        locale,
                        theme_mode,
                        glass,
                        double_click_closes: dbl_close,
                    },
                    cx,
                )
            });
            let handle = gpui::Window::window_handle(window);
            let coord_close = coord.clone();
            let view_close = view.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                if let Some(v) = view_close.upgrade() {
                    v.update(cx, |v, cx| v.release_gpu_images(window, cx));
                }
                coord_close.update(cx, |c, cx| {
                    c.pins.remove(&id);
                    c.sync_ui_active(cx);
                    cx.notify();
                });
                true
            });

            coord.update(cx, |c, cx| {
                c.pins.insert(
                    id,
                    PinWindowEntry {
                        handle,
                        view: view.clone(),
                    },
                );
                c.sync_ui_active(cx);
                let msg = t(c.locale, TextKey::ToastPinCreated).to_string();
                (c.callbacks.on_toast)(msg, false, cx);
                cx.notify();
            });
            if defer_show {
                window.refresh();
                window.on_next_frame(move |window, cx| {
                    if let Some(raw_handle) = raw_window_handle_of(window) {
                        position_floating_window(raw_handle, bounds_rect, window.scale_factor());
                        window.bounds_changed(cx);
                        reveal_floating_window(raw_handle, false);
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
                if let Err(err) = h.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| v.release_gpu_images(window, cx));
                    window.remove_window();
                }) {
                    tracing::warn!("failed to close pin window: {err}");
                }
            });
        }
        self.sync_ui_active(cx);
        cx.notify();
    }

    pub fn close_all_pins(&mut self, cx: &mut Context<Self>) {
        let count = self.pins.len();
        let drained: Vec<PinWindowEntry> = self.pins.drain().map(|(_, v)| v).collect();
        for entry in drained {
            let h = entry.handle;
            let view = entry.view;
            cx.defer(move |cx| {
                if let Err(err) = h.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| v.release_gpu_images(window, cx));
                    window.remove_window();
                }) {
                    tracing::warn!("failed to close pin window: {err}");
                }
            });
        }
        self.sync_ui_active(cx);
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
                    if let Some(raw_handle) = raw_window_handle_of(window) {
                        configure_pin_window(raw_handle, opacity, false);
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
        if close_overlay && self.settings.copy_closes_overlay {
            (self.callbacks.on_toast)(msg, false, cx);
            self.close_all_overlays(cx);
        } else {
            self.emit_toast(msg, false, cx);
        }
    }

    /// Saves `image` via the native OS Save File dialog without blocking or re-entering GPUI
    /// entity leases.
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
            if close_overlay {
                cx.background_executor()
                    .timer(Duration::from_millis(45))
                    .await;
            }

            let path_opt = if is_windows() {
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
                    coord.emit_toast(msg, false, cx);
                }
                Err(err) => {
                    let msg = t_args(
                        locale,
                        TextKey::ToastScreenshotSaveFailed,
                        &[("error", &err.to_string())],
                    );
                    coord.emit_toast(msg, true, cx);
                }
            });
        })
        .detach();
    }

    pub fn copy_raw_text(&self, text: String, notify_label: TextKey, cx: &mut Context<Self>) {
        (self.callbacks.on_copy_text)(text, cx);
        let msg = t(self.locale, notify_label).to_string();
        self.emit_toast(msg, false, cx);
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
                    coord.emit_toast(msg, false, cx);
                }
                Err(err) => {
                    let msg = t_args(locale, TextKey::ToastScreenshotFailed, &[("error", &err)]);
                    coord.emit_toast(msg, true, cx);
                }
            });
        })
        .detach();
    }

    /// Runs zero-bloat native OCR on a background thread and invokes `on_done` on the UI thread
    /// strictly AFTER releasing `CaptureCoordinator`'s entity lease.
    /// Delivers `Ok(OcrResult)` (which may have `is_empty() == true`) or `Err(localized_error)`
    /// so inline OCR drawers render crisp Loading / Empty / Error + Retry states.
    pub fn run_ocr_async(
        &self,
        image: PixelBuffer,
        attach_to_entry: Option<(EntryId, u64)>,
        skip_auto_copy: bool,
        on_done: impl FnOnce(Result<OcrResult, String>, &mut App) + 'static,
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
                            coord.emit_toast(msg, false, cx);
                        }
                        Ok(ocr)
                    }
                    Ok(empty_ocr) => {
                        let msg = t(locale, TextKey::ToastOcrEmpty).to_string();
                        coord.emit_toast(msg, false, cx);
                        Ok(empty_ocr)
                    }
                    Err(OcrError::Unavailable) => {
                        let msg = t(locale, TextKey::ToastOcrUnavailable).to_string();
                        coord.emit_toast(msg.clone(), true, cx);
                        Err(msg)
                    }
                    Err(err) => {
                        let msg = t_args(
                            locale,
                            TextKey::ToastOcrFailed,
                            &[("error", &err.to_string())],
                        );
                        coord.emit_toast(msg.clone(), true, cx);
                        Err(msg)
                    }
                })
                .unwrap_or_else(|_| Err(t(locale, TextKey::ToastOcrUnavailable).to_string()));

            // Phase 2: notify caller OUTSIDE any `CaptureCoordinator` lease!
            cx.update(|cx| on_done(ocr_for_view, cx));
        })
        .detach();
    }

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

    /// Starts bidirectional (Vertical / Horizontal, Forward & Reverse) scrolling screenshot capture.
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

        let init_prev_rect = compute_scroll_preview_rect(
            ScrollDirection::Vertical,
            phys_rect.width,
            phys_rect.height,
            logical_rect,
            tb_rect,
            display_logical,
        );

        // Outset click-through frame by 3 logical px so its border sits cleanly outside `phys_rect`.
        let frame_rect = Rect::new(
            (logical_rect.left() - 3.0).max(display_logical.left()),
            (logical_rect.top() - 3.0).max(display_logical.top()),
            logical_rect.size.width + 6.0,
            logical_rect.size.height + 6.0,
        );

        let defer_show = is_windows() || is_macos();
        let defer_cloak = is_windows();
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
                if let Some(raw_handle) = raw_window_handle_of(window) {
                    configure_scroll_frame_window(raw_handle);
                    position_floating_window(raw_handle, frame_rect, scale_factor);
                    window.bounds_changed(cx);
                    if defer_cloak {
                        prepare_cloaked_floating_window(raw_handle);
                    }
                }
                let handle = gpui::Window::window_handle(window);
                let coord_close = coord_frame.clone();
                window.on_window_should_close(cx, move |_window, cx| {
                    coord_close.update(cx, |c, cx| {
                        if c.scroll_frame == Some(handle) {
                            c.scroll_frame = None;
                        }
                        c.sync_ui_active(cx);
                    });
                    true
                });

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
                            && let Some(raw_handle) = raw_window_handle_of(window)
                        {
                            position_floating_window(raw_handle, frame_rect, scale_factor);
                            window.bounds_changed(cx);
                            reveal_floating_window(raw_handle, false);
                        }
                    });
                }
                cx.new(|_| ScrollFrameView)
            },
        )
        .detach();

        let preview_slot: PreviewSlot = Arc::new(Mutex::new(None));
        let toolbar_slot: ToolbarSlot = Arc::new(Mutex::new(None));

        // 2. Open dynamic capture-excluded preview strip with green current-viewport overlay.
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
                if let Some(raw_handle) = raw_window_handle_of(window) {
                    configure_scroll_hud_window(raw_handle);
                    position_floating_window(raw_handle, init_prev_rect, scale_factor);
                    window.bounds_changed(cx);
                    if defer_cloak {
                        prepare_cloaked_floating_window(raw_handle);
                    }
                }
                let view = cx.new(|cx| ScrollPreviewView::new(coord_prev.clone(), locale, cx));
                let handle = gpui::Window::window_handle(window);
                let coord_close = coord_prev.clone();
                let view_close = view.downgrade();
                window.on_window_should_close(cx, move |window, cx| {
                    if let Some(v) = view_close.upgrade() {
                        v.update(cx, |v, cx| v.release_gpu_images(window, cx));
                    }
                    coord_close.update(cx, |c, cx| {
                        if c.scroll_preview
                            .as_ref()
                            .is_some_and(|e| e.handle == handle)
                        {
                            c.scroll_preview = None;
                            c.cancel_scroll_capture();
                        }
                        c.sync_ui_active(cx);
                    });
                    true
                });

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
                                && let Some(raw_handle) = raw_window_handle_of(window)
                            {
                                position_floating_window(raw_handle, init_prev_rect, scale_factor);
                                window.bounds_changed(cx);
                                reveal_floating_window(raw_handle, false);
                                if let Some((tb_h, _)) =
                                    toolbar_slot_prev_reveal.lock().ok().and_then(|g| g.clone())
                                {
                                    cx.defer(move |cx| {
                                        let _ = tb_h.update(cx, |_, tb_win, _| {
                                            if let Some(tb_raw) = raw_window_handle_of(tb_win) {
                                                raise_floating_window(tb_raw);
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
                if let Some(raw_handle) = raw_window_handle_of(window) {
                    configure_scroll_hud_window(raw_handle);
                    position_floating_window(raw_handle, tb_rect, scale_factor);
                    window.bounds_changed(cx);
                    if defer_cloak {
                        prepare_cloaked_floating_window(raw_handle);
                    }
                }
                let view = cx.new(|cx| {
                    ScrollToolbarView::new(
                        ScrollToolbarConfig {
                            coordinator: coord_tb.clone(),
                            locale,
                            theme_mode: tb_theme_mode,
                            glass: tb_glass,
                            init_w,
                            init_h,
                            win_rect: tb_rect,
                            display_logical,
                            scale_factor,
                            backdrop: tb_backdrop,
                        },
                        cx,
                    )
                });
                let handle = gpui::Window::window_handle(window);
                let coord_close = coord_tb.clone();
                let view_close = view.downgrade();
                window.on_window_should_close(cx, move |window, cx| {
                    if let Some(v) = view_close.upgrade() {
                        v.update(cx, |v, cx| v.release_gpu_images(window, cx));
                    }
                    coord_close.update(cx, |c, cx| {
                        if c.scroll_toolbar
                            .as_ref()
                            .is_some_and(|e| e.handle == handle)
                        {
                            c.scroll_toolbar = None;
                            c.cancel_scroll_capture();
                        }
                        c.sync_ui_active(cx);
                    });
                    true
                });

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
                                && let Some(raw_handle) = raw_window_handle_of(window)
                            {
                                position_floating_window(raw_handle, tb_rect, scale_factor);
                                window.bounds_changed(cx);
                                reveal_floating_window(raw_handle, false);
                                raise_floating_window(raw_handle);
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

        // 4. Spawn extracted background capture, frame-settling auto-scroll & stitching worker.
        spawn_scroll_stitch_worker(
            ScrollWorkerLaunch {
                capture_port: self.capture_port.clone(),
                ctrl_worker: control,
                preview_slot,
                toolbar_slot,
                phys_rect,
                logical_rect,
                tb_rect,
                display_logical,
                scale_factor,
                locale,
            },
            cx,
        );
    }

    pub fn set_scroll_auto(&self, enabled: bool) {
        if let Some(ctrl) = &self.scroll_control {
            ctrl.auto_enabled.store(enabled, Ordering::Release);
        }
    }

    pub fn toggle_scroll_auto(&self) {
        if let Some(ctrl) = &self.scroll_control {
            let cur = ctrl.auto_enabled.load(Ordering::Acquire);
            ctrl.auto_enabled.store(!cur, Ordering::Release);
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

    pub fn finish_scroll_capture(&mut self, action: ScrollFinishAction) {
        if let Some(ctrl) = self.scroll_control.take() {
            ctrl.auto_enabled.store(false, Ordering::Release);
            ctrl.finish_action.store(action as u8, Ordering::Release);
        }
    }

    pub fn cancel_scroll_capture(&mut self) {
        self.finish_scroll_capture(ScrollFinishAction::Cancel);
    }

    pub fn is_scroll_running(&self) -> bool {
        self.scroll_control
            .as_ref()
            .is_some_and(|c| c.action() == ScrollFinishAction::Running)
    }

    fn open_permission_prompt(&mut self, cx: &mut Context<Self>) {
        if let Some(existing) = self.permission_window {
            let _ = existing.update(cx, |_, window, cx| {
                if let Some(raw_handle) = raw_window_handle_of(window) {
                    force_activate_floating_window(raw_handle);
                }
                cx.activate(true);
            });
            return;
        }
        let bounds = Bounds::centered(None, gpui::size(px(456.0), px(208.0)), cx);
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
            let coord_close = coord.clone();
            window.on_window_should_close(cx, move |_window, cx| {
                coord_close.update(cx, |c, cx| {
                    if c.permission_window == Some(handle) {
                        c.permission_window = None;
                        c.sync_ui_active(cx);
                    }
                });
                true
            });
            coord.update(cx, |c, cx| {
                c.permission_window = Some(handle);
                c.sync_ui_active(cx);
            });
            let view =
                cx.new(|cx| PermissionPromptView::new(locale, theme_mode, port, coord.clone(), cx));
            if let Some(raw_handle) = raw_window_handle_of(window) {
                force_activate_floating_window(raw_handle);
            }
            cx.activate(true);
            view.read(cx).focus_handle(cx).focus(window, cx);
            view
        })
        .detach();
    }

    pub fn close_permission_prompt(&mut self, cx: &mut Context<Self>) {
        if let Some(h) = self.permission_window.take() {
            cx.defer(move |cx| {
                if let Err(err) = h.update(cx, |_, window, _| window.remove_window()) {
                    tracing::warn!("failed to close permission prompt window: {err}");
                }
            });
        }
        self.sync_ui_active(cx);
    }
}
