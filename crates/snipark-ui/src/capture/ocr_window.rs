use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{
    App, Context, Entity, FocusHandle, Focusable, Hsla, KeyDownEvent, MouseButton, MouseMoveEvent,
    MouseUpEvent, ObjectFit, Render, RenderImage, SharedString, Subscription, Task, Window, div,
    img, prelude::*, px, rgb, rgba,
};
use snipark_capture::{OcrResult, PixelBuffer};
use snipark_domain::{
    EntryId, GlassEngine, GlassSettings, Rect, ResolvedLocale, ThemeMode, TranslationProvider,
};
use snipark_i18n::{TextKey, t, t_args};
use snipark_platform::{
    configure_floating_window, has_native_liquid_glass, uses_custom_glass_backdrop,
};

use crate::capture::controller::CaptureCoordinator;
use crate::shared::config_store::DismissPanel;
use crate::shared::event_wake::bgra_to_render_image;
use crate::shared::glass_controls::{
    GlassButtonTone, GlassControlPalette, SegmentedDragState, glass_action_button,
    new_segmented_drag_state,
};
use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::{
    GLASS_SHADOW_PAD, MonitorGlassBackdrop, RealtimeGlassProfile, WindowGlassSpec,
    synthesize_realtime_window_glass,
};
use crate::shared::theme::{
    RADIUS_CARD, RADIUS_CHIP, RADIUS_IMAGE_INNER, RADIUS_PANEL, RADIUS_ROW, ThemeTokens,
};
use crate::shared::translation::{
    InlineTranslationActions, InlineTranslationCardStyle, InlineTranslationState,
    TranslationPreflight, render_inline_translation_card,
};
use crate::shared::ui_kit::{
    BannerTone, LiveGlassFrameKey, LiveGlassFrameRequest, LiveGlassFrameResult, attach_window_drag,
    capture_and_synthesize_live_frame, drop_render_image, floating_window_background,
    format_keycap_label, raw_window_handle_of, render_glass_backdrop_outset, replace_render_image,
    resolve_adaptive_dark, simple_tooltip, simple_tooltip_with_shortcut, status_banner,
};

const OCR_HEADER_H: f32 = 38.0;
const OCR_FOOTER_H: f32 = 28.0;
const OCR_GAP: f32 = 10.0;
const OCR_SIDE_PAD: f32 = 14.0;
const OCR_TEXT_SECTION_H: f32 = 360.0;
const OCR_MIN_ZOOM: f32 = 1.0;
const OCR_MAX_ZOOM: f32 = 2.5;
const OCR_ZOOM_STEP: f32 = 0.25;

type FallbackGlassKey = (i32, i32, i32, i32, GlassSettings, bool);
type TranslationCacheKey = (u64, TranslationProvider, String);

/// Computed logical geometry for the standalone top-image / bottom-text+translation OCR window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OcrWindowLayout {
    pub win_rect: Rect,
    pub card_w: f32,
    pub card_h: f32,
    pub img_well_h: f32,
    pub fit_img_w: f32,
    pub fit_img_h: f32,
}

/// Computes a centered, monitor-clamped Liquid Glass OCR window with generous room for the
/// top source image well and side-by-side recognized text + translation panes below.
pub fn compute_ocr_window_layout(img_w: u32, img_h: u32, mon_logical: Rect) -> OcrWindowLayout {
    let pad = GLASS_SHADOW_PAD;
    let max_card_w = (mon_logical.size.width - 64.0).clamp(560.0, 960.0);
    let max_card_h = (mon_logical.size.height - 64.0).clamp(520.0, 860.0);
    let card_w = 820.0f32.clamp(560.0, max_card_w);
    let inner_w = (card_w - OCR_SIDE_PAD * 2.0).max(320.0);
    let max_img_well_h = (mon_logical.size.height * 0.30).clamp(140.0, 240.0);

    let iw = img_w.max(1) as f32;
    let ih = img_h.max(1) as f32;
    let well_inner_w = (inner_w - 16.0).max(160.0);
    let well_inner_h = (max_img_well_h - 16.0).max(96.0);
    let fit = (well_inner_w / iw).min(well_inner_h / ih).min(1.0);
    let fit_img_w = (iw * fit).round().max(32.0);
    let fit_img_h = (ih * fit).round().max(24.0);
    let img_well_h = (fit_img_h + 16.0).clamp(112.0, max_img_well_h);

    let raw_card_h = OCR_HEADER_H + img_well_h + OCR_GAP + OCR_TEXT_SECTION_H + OCR_FOOTER_H + 12.0;
    let card_h = raw_card_h.min(max_card_h).max(520.0);
    let win_w = card_w + pad * 2.0;
    let win_h = card_h + pad * 2.0;
    let win_x = (mon_logical.left() + (mon_logical.size.width - win_w) * 0.5)
        .round()
        .max(mon_logical.left() + 8.0);
    let win_y = (mon_logical.top() + (mon_logical.size.height - win_h) * 0.5)
        .round()
        .max(mon_logical.top() + 8.0);

    OcrWindowLayout {
        win_rect: Rect::new(win_x, win_y, win_w, win_h),
        card_w,
        card_h,
        img_well_h,
        fit_img_w,
        fit_img_h,
    }
}

fn clamp_zoom(zoom: f32) -> f32 {
    zoom.clamp(OCR_MIN_ZOOM, OCR_MAX_ZOOM)
}

/// Configuration bundle for constructing [`OcrResultWindowView`].
pub struct OcrWindowConfig {
    pub coordinator: Entity<CaptureCoordinator>,
    pub source_image: Arc<PixelBuffer>,
    pub source_ref: Option<(EntryId, u64)>,
    pub monitor_backdrop: Option<MonitorGlassBackdrop>,
    pub native_token: Option<usize>,
    pub capture_excluded: bool,
    pub layout: OcrWindowLayout,
    pub locale: ResolvedLocale,
    pub theme_mode: ThemeMode,
    pub glass: GlassSettings,
    pub initial_ocr: Option<OcrResult>,
}

/// Standalone real-time Liquid Glass OCR & Translation window matching Snipark's `MainPanelView`
/// and `SettingsWindowView`: crisp source image on top (with Liquid Glass zoom controls) and
/// side-by-side translucent glass OCR text + translation cards with draggable Snell-refraction
/// segmented controls below.
pub struct OcrResultWindowView {
    coordinator: Entity<CaptureCoordinator>,
    source_image: Arc<PixelBuffer>,
    source_ref: Option<(EntryId, u64)>,
    source_tex: Option<Arc<RenderImage>>,
    monitor_backdrop: Option<MonitorGlassBackdrop>,
    native_token: Option<usize>,
    capture_excluded: bool,
    window_glass_img: Option<Arc<RenderImage>>,
    resolved_dark: bool,
    last_live_key: Option<LiveGlassFrameKey>,
    last_fallback_key: Option<FallbackGlassKey>,
    live_capture_in_flight: bool,
    layout: OcrWindowLayout,

    locale: ResolvedLocale,
    theme_mode: ThemeMode,
    glass: GlassSettings,
    focus_handle: FocusHandle,
    seg_drag: SegmentedDragState,

    img_zoom: f32,
    ocr_loading: bool,
    ocr_revision: u64,
    ocr_result: Option<OcrResult>,
    ocr_error: Option<String>,
    copied_flash: bool,
    translation_state: InlineTranslationState,
    translation_epoch: u64,
    translation_cancel: Option<Arc<AtomicBool>>,
    translation_task: Option<Task<()>>,
    translation_cache: HashMap<TranslationCacheKey, String>,

    _live_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl OcrResultWindowView {
    pub fn new(config: OcrWindowConfig, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let source_tex = bgra_to_render_image(
            config.source_image.width,
            config.source_image.height,
            config.source_image.to_bgra8(),
        );
        let initial_dark = ThemeTokens::is_dark_mode(config.theme_mode, window.appearance());
        let seg_drag = new_segmented_drag_state();

        let bounds_sub = cx.observe_window_bounds(window, |this, window, cx| {
            this.refresh_window_glass(window, cx);
        });
        let app_sub = cx.observe_window_appearance(window, |this, window, cx| {
            this.refresh_window_glass(window, cx);
            cx.notify();
        });
        let drag_act = seg_drag.clone();
        let act_sub = cx.observe_window_activation(window, move |_, window, cx| {
            if !window.is_window_active() {
                drag_act.borrow_mut().cancel_and_release(Some(window), cx);
            }
        });

        // 20 FPS real-time desktop-penetration Liquid Glass loop on Windows
        // (`capture_and_synthesize_live_frame` hashes the backdrop and short-circuits static frames).
        let live_task = if uses_custom_glass_backdrop() {
            let handle = window.window_handle();
            Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                    let still_open = cx
                        .update_window(handle, |_, window, cx| {
                            let _ = this.update(cx, |this, cx| {
                                this.spawn_live_capture_step(window, cx);
                            });
                        })
                        .is_ok();
                    if !still_open {
                        break;
                    }
                }
            }))
        } else {
            None
        };

        let has_initial_ocr = config.initial_ocr.is_some();
        let mut view = Self {
            coordinator: config.coordinator,
            source_image: config.source_image,
            source_ref: config.source_ref,
            source_tex,
            monitor_backdrop: config.monitor_backdrop,
            native_token: config.native_token,
            capture_excluded: config.capture_excluded,
            window_glass_img: None,
            resolved_dark: initial_dark,
            last_live_key: None,
            last_fallback_key: None,
            live_capture_in_flight: false,
            layout: config.layout,
            locale: config.locale,
            theme_mode: config.theme_mode,
            glass: config.glass,
            focus_handle: cx.focus_handle(),
            seg_drag,
            img_zoom: 1.0,
            ocr_loading: !has_initial_ocr,
            ocr_revision: u64::from(has_initial_ocr),
            ocr_result: config.initial_ocr,
            ocr_error: None,
            copied_flash: false,
            translation_state: InlineTranslationState::Idle,
            translation_epoch: 0,
            translation_cancel: None,
            translation_task: None,
            translation_cache: HashMap::new(),
            _live_task: live_task,
            _subscriptions: vec![bounds_sub, app_sub, act_sub],
        };
        view.refresh_window_glass(window, cx);
        view
    }

    pub fn sync_appearance(
        &mut self,
        locale: ResolvedLocale,
        theme_mode: ThemeMode,
        glass: GlassSettings,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let glass_changed = self.glass != glass;
        self.locale = locale;
        self.theme_mode = theme_mode;
        self.glass = glass;
        self.last_live_key = None;
        self.last_fallback_key = None;
        if let Some(win) = window {
            if glass_changed {
                win.set_background_appearance(floating_window_background(glass.engine));
                if let Some(raw) = raw_window_handle_of(win) {
                    self.capture_excluded = configure_floating_window(raw, false, &glass);
                }
            }
            self.refresh_window_glass(win, cx);
        }
        cx.notify();
    }

    fn cancel_inline_translation(&mut self) {
        self.translation_epoch = self.translation_epoch.wrapping_add(1);
        if let Some(flag) = self.translation_cancel.take() {
            flag.store(true, Ordering::Release);
        }
        self.translation_task = None;
    }

    pub fn set_loading(&mut self, cx: &mut Context<Self>) {
        self.cancel_inline_translation();
        self.ocr_loading = true;
        self.ocr_revision = self.ocr_revision.wrapping_add(1);
        self.ocr_error = None;
        self.copied_flash = false;
        self.translation_cache.clear();
        self.translation_state = InlineTranslationState::Idle;
        cx.notify();
    }

    pub fn apply_ocr_outcome(
        &mut self,
        outcome: Result<OcrResult, String>,
        auto_translate: bool,
        cx: &mut Context<Self>,
    ) {
        self.ocr_loading = false;
        self.ocr_revision = self.ocr_revision.wrapping_add(1);
        self.translation_cache.clear();
        match outcome {
            Ok(res) => {
                let text_to_translate =
                    (auto_translate && !res.is_empty()).then(|| res.full_text.clone());
                self.ocr_result = Some(res);
                self.ocr_error = None;
                if let Some(full) = text_to_translate {
                    self.start_inline_translation(full, cx);
                    return;
                }
            }
            Err(err) => {
                self.ocr_result = None;
                self.ocr_error = Some(err);
            }
        }
        cx.notify();
    }

    pub fn release_gpu_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_inline_translation();
        self.seg_drag
            .borrow_mut()
            .cancel_and_release(Some(window), cx);
        self._live_task = None;
        drop_render_image(&mut self.source_tex, Some(window), cx);
        drop_render_image(&mut self.window_glass_img, Some(window), cx);
        self.monitor_backdrop = None;
        self.last_live_key = None;
        self.last_fallback_key = None;
    }

    fn spawn_live_capture_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !uses_custom_glass_backdrop() || self.live_capture_in_flight {
            return;
        }
        let glass = self.glass.clamped();
        if glass.engine == GlassEngine::Solid || !self.capture_excluded {
            return;
        }
        let Some(window_token) = self.native_token else {
            return;
        };
        let b = window.bounds();
        let width = b.size.width.as_f32().max(self.layout.win_rect.size.width);
        let height = b.size.height.as_f32().max(self.layout.win_rect.size.height);
        let os_dark = ThemeTokens::is_dark_mode(self.theme_mode, window.appearance());
        let req = LiveGlassFrameRequest {
            window_token,
            width,
            height,
            corner_radius: RADIUS_PANEL,
            shadow_pad: GLASS_SHADOW_PAD,
            glass,
            profile: RealtimeGlassProfile::FloatingPanel,
            theme_mode: self.theme_mode,
            os_dark,
            prev_dark: self.resolved_dark,
            forced_dark: None,
            extra_flag: false,
            last_key: self.last_live_key,
        };

        self.live_capture_in_flight = true;
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let LiveGlassFrameResult {
                next_dark,
                image,
                key,
            } = cx
                .background_executor()
                .spawn(async move { capture_and_synthesize_live_frame(req) })
                .await;

            let _ = cx.update_window(handle, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.live_capture_in_flight = false;
                    let mut changed = false;
                    if this.resolved_dark != next_dark {
                        this.resolved_dark = next_dark;
                        changed = true;
                    }
                    if let Some(new_img) = image {
                        replace_render_image(
                            &mut this.window_glass_img,
                            Some(new_img),
                            Some(window),
                            cx,
                        );
                        this.last_live_key = key;
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    fn refresh_window_glass(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let glass = self.glass.clamped();
        let is_glass = glass.engine != GlassEngine::Solid;
        let os_dark = ThemeTokens::is_dark_mode(self.theme_mode, window.appearance());

        if !uses_custom_glass_backdrop() || !is_glass {
            self.resolved_dark = os_dark;
            if !is_glass {
                drop_render_image(&mut self.window_glass_img, Some(window), cx);
                self.last_live_key = None;
                self.last_fallback_key = None;
            }
            return;
        }

        let b = window.bounds();
        let win_rect = Rect::new(
            b.origin.x.as_f32(),
            b.origin.y.as_f32(),
            b.size.width.as_f32().max(self.layout.win_rect.size.width),
            b.size.height.as_f32().max(self.layout.win_rect.size.height),
        );

        // Always synthesize an immediate first frame from the monitor backdrop so Frame 1 never
        // flashes solid before the async live penetration capture returns, and smoothly tracks
        // drags even if `allow_screen_capture` disabled `WDA_EXCLUDEFROMCAPTURE`.
        if !self.capture_excluded || self.window_glass_img.is_none() {
            let luma = self
                .monitor_backdrop
                .as_ref()
                .map(|m| m.measure_region_luminance(win_rect));
            let prev = self
                .window_glass_img
                .is_some()
                .then_some(self.resolved_dark);
            let desired_dark = resolve_adaptive_dark(self.theme_mode, luma, os_dark, prev);
            let key: FallbackGlassKey = (
                win_rect.origin.x.round() as i32,
                win_rect.origin.y.round() as i32,
                win_rect.size.width.round() as i32,
                win_rect.size.height.round() as i32,
                glass,
                desired_dark,
            );
            if self.last_fallback_key != Some(key) {
                self.last_fallback_key = Some(key);
                self.resolved_dark = desired_dark;
                if let Some(snap) = self.monitor_backdrop.as_ref() {
                    let next_img = synthesize_realtime_window_glass(
                        snap,
                        win_rect,
                        WindowGlassSpec {
                            width: win_rect.size.width,
                            height: win_rect.size.height,
                            corner_radius: RADIUS_PANEL,
                            shadow_pad: GLASS_SHADOW_PAD,
                            is_dark: desired_dark,
                            settings: glass,
                            profile: RealtimeGlassProfile::FloatingPanel,
                        },
                    );
                    if next_img.is_some() {
                        replace_render_image(
                            &mut self.window_glass_img,
                            next_img,
                            Some(window),
                            cx,
                        );
                    }
                }
            }
        }

        if self.capture_excluded {
            self.last_live_key = None;
            self.spawn_live_capture_step(window, cx);
        }
    }

    fn rerun_ocr(&mut self, cx: &mut Context<Self>) {
        if self.ocr_loading {
            return;
        }
        let image = (*self.source_image).clone();
        let src_ref = self.source_ref.clone();
        self.set_loading(cx);
        let coord = self.coordinator.clone();
        coord.update(cx, |c, cx| {
            c.rerun_active_ocr_window(image, src_ref, false, cx);
        });
    }

    fn start_inline_translation(&mut self, text: String, cx: &mut Context<Self>) {
        // Immediately cancel any previous in-flight translation so stale responses can never
        // overwrite or bounce the currently selected provider/target language.
        self.cancel_inline_translation();

        let (preflight, provider, target_code) = {
            let coord = self.coordinator.read(cx);
            let ts = coord.translation_settings();
            (
                coord.translation_preflight(self.locale),
                ts.provider,
                ts.target_language.code(self.locale).to_string(),
            )
        };
        if preflight == TranslationPreflight::Ready
            && let Some(cached) =
                self.translation_cache
                    .get(&(self.ocr_revision, provider, target_code.clone()))
        {
            self.translation_state = InlineTranslationState::Translated {
                text: cached.clone(),
                provider,
                target_lang_code: target_code,
            };
            cx.notify();
            return;
        }

        let req_epoch = self.translation_epoch;
        let ocr_rev = self.ocr_revision;
        let cancel = Arc::new(AtomicBool::new(false));
        let weak_view = cx.entity().downgrade();
        let (initial, task) = self.coordinator.update(cx, |c, cx| {
            c.start_translation_async(
                text,
                cancel.clone(),
                move |state, cx| {
                    let _ = weak_view.update(cx, |v, cx| {
                        if v.translation_epoch != req_epoch {
                            return;
                        }
                        if let InlineTranslationState::Translated {
                            text: ref translated,
                            provider,
                            ref target_lang_code,
                        } = state
                        {
                            v.translation_cache.insert(
                                (ocr_rev, provider, target_lang_code.clone()),
                                translated.clone(),
                            );
                        }
                        v.translation_task = None;
                        v.translation_cancel = None;
                        v.translation_state = state;
                        cx.notify();
                    });
                },
                cx,
            )
        });
        if task.is_some() {
            self.translation_cancel = Some(cancel);
            self.translation_task = task;
        }
        self.translation_state = initial;
        cx.notify();
    }

    fn handle_pointer_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.seg_drag.borrow().is_dragging() {
            return;
        }
        if !event.dragging() {
            self.finish_seg_drag(window, cx);
            return;
        }
        if self
            .seg_drag
            .borrow_mut()
            .update_pointer_x(event.position.x.as_f32())
        {
            window.refresh();
        }
    }

    fn finish_seg_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.seg_drag.borrow_mut().finish_drag(Some(window), cx) {
            window.refresh();
        }
    }

    fn copy_all(&mut self, cx: &mut Context<Self>) {
        let Some(full) = self
            .ocr_result
            .as_ref()
            .filter(|r| !r.is_empty())
            .map(|r| r.full_text.clone())
        else {
            return;
        };
        self.copied_flash = true;
        self.coordinator.update(cx, |c, cx| {
            c.copy_raw_text(full, TextKey::ToastOcrCopied, cx);
        });
        cx.notify();
    }

    fn copy_line(&mut self, line_text: String, cx: &mut Context<Self>) {
        if line_text.trim().is_empty() {
            return;
        }
        self.coordinator.update(cx, |c, cx| {
            c.copy_raw_text(line_text, TextKey::ToastOcrLineCopied, cx);
        });
    }

    fn set_zoom(&mut self, next: f32, cx: &mut Context<Self>) {
        let clamped = clamp_zoom(next);
        if (clamped - self.img_zoom).abs() > 0.001 {
            self.img_zoom = clamped;
            cx.notify();
        }
    }

    fn close_self(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = gpui::Window::window_handle(window);
        self.release_gpu_images(window, cx);
        self.coordinator.update(cx, |c, cx| {
            c.clear_ocr_window_state(handle, cx);
        });
        window.remove_window();
    }

    fn handle_dismiss_action(
        &mut self,
        _: &DismissPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_self(window, cx);
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.to_ascii_lowercase();
        let ctrl_or_cmd = ev.keystroke.modifiers.control || ev.keystroke.modifiers.platform;
        match key.as_str() {
            "escape" => {
                cx.stop_propagation();
                self.close_self(window, cx);
            }
            "c" if ctrl_or_cmd && !ev.keystroke.modifiers.shift => {
                cx.stop_propagation();
                self.copy_all(cx);
            }
            "t" if ctrl_or_cmd => {
                if let Some(full) = self
                    .ocr_result
                    .as_ref()
                    .filter(|r| !r.is_empty())
                    .map(|r| r.full_text.clone())
                {
                    cx.stop_propagation();
                    self.start_inline_translation(full, cx);
                }
            }
            "r" if ctrl_or_cmd => {
                cx.stop_propagation();
                self.rerun_ocr(cx);
            }
            "+" | "=" => {
                cx.stop_propagation();
                self.set_zoom(self.img_zoom + OCR_ZOOM_STEP, cx);
            }
            "-" | "_" => {
                cx.stop_propagation();
                self.set_zoom(self.img_zoom - OCR_ZOOM_STEP, cx);
            }
            "0" => {
                cx.stop_propagation();
                self.set_zoom(1.0, cx);
            }
            _ => {}
        }
    }
}

impl Focusable for OcrResultWindowView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Drop for OcrResultWindowView {
    fn drop(&mut self) {
        self.cancel_inline_translation();
        self._live_task = None;
        self.source_tex = None;
        self.window_glass_img = None;
        self.monitor_backdrop = None;
    }
}

impl Render for OcrResultWindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let glass = self.glass.clamped();
        let is_glass = glass.engine != GlassEngine::Solid;
        let has_optical_backing = self.window_glass_img.is_some() || has_native_liquid_glass();
        let theme =
            if is_glass && (self.window_glass_img.is_some() || self.monitor_backdrop.is_some()) {
                if self.resolved_dark {
                    ThemeTokens::dark()
                } else {
                    ThemeTokens::light()
                }
            } else {
                ThemeTokens::resolve(self.theme_mode, window.appearance())
            };
        let shell_dark = theme.is_dark;
        let pal = GlassControlPalette::resolve(shell_dark, is_glass);
        let surface_bg = theme.floating_surface_bg(glass.engine, has_optical_backing);
        let locale = self.locale;

        let close_tint: Hsla = if shell_dark {
            rgb(0xFCA5A5).into()
        } else {
            rgb(0xDC2626).into()
        };
        let card_surface_bg: Hsla = if is_glass {
            if shell_dark {
                rgba(0xFFFFFF10).into()
            } else {
                rgba(0xFFFFFF46).into()
            }
        } else {
            theme.solid_card_bg
        };
        let card_border: Hsla = if is_glass {
            if shell_dark {
                rgba(0xFFFFFF24).into()
            } else {
                theme.settings_glass_rim
            }
        } else {
            theme.border
        };
        let img_well_bg: Hsla = if is_glass {
            if shell_dark {
                rgba(0x00000028).into()
            } else {
                rgba(0x0F172A0A).into()
            }
        } else {
            pal.track_bg
        };
        let glass_btn_bg = if is_glass {
            theme.glass_btn_bg
        } else {
            theme.chip_bg
        };
        let glass_btn_hover = if is_glass {
            theme.glass_btn_hover_bg
        } else {
            theme.row_hover_bg
        };
        let glass_btn_rim = if is_glass {
            theme.glass_btn_rim
        } else {
            theme.border
        };

        let ocr_text = self
            .ocr_result
            .as_ref()
            .filter(|r| !r.is_empty())
            .map(|r| r.full_text.clone());
        let lines: Vec<String> = self
            .ocr_result
            .as_ref()
            .filter(|r| !r.is_empty())
            .map(|r| {
                r.lines
                    .iter()
                    .map(|l| l.text.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let has_text = ocr_text.is_some();
        let char_count = ocr_text
            .as_deref()
            .map(|s| s.chars().filter(|c| !c.is_whitespace()).count())
            .unwrap_or(0);
        let dims_text = format!(
            "{} × {} px",
            self.source_image.width, self.source_image.height
        );
        let zoom_pct = format!("{}%", (self.img_zoom * 100.0).round() as i32);
        let draw_w = (self.layout.fit_img_w * self.img_zoom).round();
        let draw_h = (self.layout.fit_img_h * self.img_zoom).round();
        let is_zoomed = self.img_zoom > 1.001;

        let esc_label = format_keycap_label("Esc");
        let copy_key = format_keycap_label("Ctrl+C");
        let trans_key = format_keycap_label("Ctrl+T");

        // 1. Draggable 38px Liquid Glass studio header bar.
        let ocr_loading = self.ocr_loading;
        let header = attach_window_drag(
            div()
                .id("ocr-win-header")
                .relative()
                .flex_shrink_0()
                .w_full()
                .h(px(OCR_HEADER_H))
                .px(px(OCR_SIDE_PAD))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0)),
        )
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .min_w_0()
                .child(icon(Icon::ScanText, 14.0, theme.accent))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(pal.ink_primary)
                        .child(t(locale, TextKey::CaptureActionOcr)),
                )
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(2.5))
                        .rounded_full()
                        .bg(glass_btn_bg)
                        .border_1()
                        .border_color(glass_btn_rim)
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(pal.ink_primary)
                        .child(dims_text),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .flex_shrink_0()
                .child(
                    div()
                        .id("ocr-win-rerun")
                        .w(px(26.0))
                        .h(px(26.0))
                        .rounded_full()
                        .bg(glass_btn_bg)
                        .border_1()
                        .border_color(glass_btn_rim)
                        .when(is_glass, |el| el.shadow(theme.control_lift_shadow()))
                        .flex()
                        .items_center()
                        .justify_center()
                        .opacity(if ocr_loading { 0.4 } else { 1.0 })
                        .when(!ocr_loading, |el| {
                            el.cursor_pointer()
                                .hover(move |st| st.bg(glass_btn_hover))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|v, _, _, cx| v.rerun_ocr(cx)))
                        })
                        .tooltip(move |_w, cx| {
                            simple_tooltip(t(locale, TextKey::CaptureOcrRetry), theme, cx)
                        })
                        .child(icon(Icon::Refresh, 13.0, pal.ink_primary)),
                )
                .child(
                    div()
                        .id("ocr-win-close")
                        .w(px(26.0))
                        .h(px(26.0))
                        .rounded_full()
                        .bg(glass_btn_bg)
                        .border_1()
                        .border_color(glass_btn_rim)
                        .when(is_glass, |el| el.shadow(theme.control_lift_shadow()))
                        .hover(move |st| st.bg(glass_btn_hover))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|v, _, window, cx| v.close_self(window, cx)))
                        .tooltip(move |_w, cx| {
                            simple_tooltip_with_shortcut(
                                t(locale, TextKey::CaptureActionCancel),
                                esc_label.clone(),
                                theme,
                                cx,
                            )
                        })
                        .child(icon(Icon::Close, 13.5, close_tint)),
                ),
        );

        // 2. Top source image pane (concentric `RADIUS_IMAGE_INNER` frame + Liquid Glass zoom pill).
        let zoom_btn_hover: Hsla = pal.hover_bg;
        let can_zoom_out = self.img_zoom > OCR_MIN_ZOOM + 0.001;
        let can_zoom_in = self.img_zoom < OCR_MAX_ZOOM - 0.001;

        let mut img_well = div()
            .id("ocr-win-img-well")
            .relative()
            .flex_shrink_0()
            .w_full()
            .h(px(self.layout.img_well_h))
            .rounded(px(RADIUS_IMAGE_INNER))
            .bg(img_well_bg)
            .border_1()
            .border_color(card_border)
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center();

        if let Some(tex) = self.source_tex.clone() {
            let img_node = div()
                .flex_shrink_0()
                .w(px(draw_w))
                .h(px(draw_h))
                .rounded(px(6.0))
                .overflow_hidden()
                .child(img(tex).size_full().object_fit(ObjectFit::Contain));
            if is_zoomed {
                img_well = img_well.child(
                    div()
                        .id("ocr-win-img-scroll-x")
                        .size_full()
                        .overflow_x_scroll()
                        .child(
                            div()
                                .id("ocr-win-img-scroll-y")
                                .size_full()
                                .overflow_y_scroll()
                                .p(px(8.0))
                                .child(img_node),
                        ),
                );
            } else {
                img_well = img_well.p(px(8.0)).child(img_node);
            }
        }

        // Floating Liquid Glass zoom pill inside bottom-right of image well.
        img_well = img_well.child(
            div()
                .absolute()
                .right(px(8.0))
                .bottom(px(8.0))
                .flex()
                .items_center()
                .gap(px(2.0))
                .px(px(3.0))
                .py(px(2.0))
                .rounded_full()
                .bg(glass_btn_bg)
                .border_1()
                .border_color(glass_btn_rim)
                .when(is_glass, |el| el.shadow(theme.control_lift_shadow()))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .id("ocr-win-zoom-out")
                        .w(px(22.0))
                        .h(px(20.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.5))
                        .text_color(pal.ink_primary)
                        .opacity(if can_zoom_out { 1.0 } else { 0.38 })
                        .when(can_zoom_out, |el| {
                            el.cursor_pointer()
                                .hover(move |st| st.bg(zoom_btn_hover))
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.set_zoom(v.img_zoom - OCR_ZOOM_STEP, cx);
                                }))
                        })
                        .tooltip(move |_w, cx| {
                            simple_tooltip(t(locale, TextKey::OcrWindowZoomOut), theme, cx)
                        })
                        .child("−"),
                )
                .child(
                    div()
                        .id("ocr-win-zoom-reset")
                        .px(px(6.0))
                        .h(px(20.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(pal.ink_primary)
                        .cursor_pointer()
                        .hover(move |st| st.bg(zoom_btn_hover))
                        .on_click(cx.listener(|v, _, _, cx| v.set_zoom(1.0, cx)))
                        .tooltip(move |_w, cx| {
                            simple_tooltip(t(locale, TextKey::OcrWindowZoomReset), theme, cx)
                        })
                        .child(zoom_pct),
                )
                .child(
                    div()
                        .id("ocr-win-zoom-in")
                        .w(px(22.0))
                        .h(px(20.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.5))
                        .text_color(pal.ink_primary)
                        .opacity(if can_zoom_in { 1.0 } else { 0.38 })
                        .when(can_zoom_in, |el| {
                            el.cursor_pointer()
                                .hover(move |st| st.bg(zoom_btn_hover))
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.set_zoom(v.img_zoom + OCR_ZOOM_STEP, cx);
                                }))
                        })
                        .tooltip(move |_w, cx| {
                            simple_tooltip(t(locale, TextKey::OcrWindowZoomIn), theme, cx)
                        })
                        .child("+"),
                ),
        );

        // 3. Bottom translucent Liquid Glass cards: left OCR text + right side-by-side translation.
        let weak_copy = cx.entity().downgrade();
        let weak_trans = cx.entity().downgrade();
        let weak_retry = cx.entity().downgrade();
        let weak_tr_retry = cx.entity().downgrade();
        let weak_tr_consent = cx.entity().downgrade();
        let coord_tr_copy = self.coordinator.clone();
        let coord_tr_consent = self.coordinator.clone();
        let coord_tr_settings = self.coordinator.clone();
        let text_for_trans = ocr_text.clone().unwrap_or_default();
        let text_for_tr_retry = text_for_trans.clone();
        let text_for_tr_consent = text_for_trans.clone();
        let text_for_tr_switch = text_for_trans.clone();
        let text_for_tr_target = text_for_trans.clone();
        let copied_flash = self.copied_flash;
        let active_target = self
            .coordinator
            .read(cx)
            .active_translation_target_language();

        let mut text_card = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .rounded(px(RADIUS_CARD))
            .bg(card_surface_bg)
            .border_1()
            .border_color(card_border)
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child(t(locale, TextKey::OcrWindowResultTitle)),
                            )
                            .when(has_text && !ocr_loading, |el| {
                                let count_str = char_count.to_string();
                                el.child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(theme.text_tertiary)
                                        .child(t_args(
                                            locale,
                                            TextKey::OcrWindowCharCount,
                                            &[("count", &count_str)],
                                        )),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .flex_shrink_0()
                            .when(has_text && !ocr_loading, |el| {
                                el.child(glass_action_button(
                                    "ocr-win-translate",
                                    t(locale, TextKey::CaptureActionTranslate),
                                    GlassButtonTone::Glass,
                                    is_glass,
                                    Some(Icon::Languages),
                                    theme,
                                    move |_w, cx| {
                                        let txt = text_for_trans.clone();
                                        let _ = weak_trans.update(cx, |v, cx| {
                                            v.start_inline_translation(txt, cx);
                                        });
                                    },
                                ))
                                .child(glass_action_button(
                                    "ocr-win-copy",
                                    t(
                                        locale,
                                        if copied_flash {
                                            TextKey::CaptureOcrCopied
                                        } else {
                                            TextKey::CaptureActionCopy
                                        },
                                    ),
                                    GlassButtonTone::Accent,
                                    is_glass,
                                    Some(if copied_flash {
                                        Icon::Check
                                    } else {
                                        Icon::Copy
                                    }),
                                    theme,
                                    move |_w, cx| {
                                        let _ = weak_copy.update(cx, |v, cx| v.copy_all(cx));
                                    },
                                ))
                            }),
                    ),
            );

        if ocr_loading {
            text_card = text_card.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .child(icon(Icon::ScanText, 18.0, theme.accent))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_primary)
                            .child(t(locale, TextKey::CaptureOcrLoading)),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.text_tertiary)
                            .child(t(locale, TextKey::OcrWindowEngineNote)),
                    ),
            );
        } else if let Some(err_msg) = self.ocr_error.clone() {
            text_card = text_card.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(10.0))
                    .child(status_banner(BannerTone::Error, err_msg, theme, None))
                    .child(glass_action_button(
                        "ocr-win-retry",
                        t(locale, TextKey::CaptureOcrRetry),
                        GlassButtonTone::Glass,
                        is_glass,
                        Some(Icon::Refresh),
                        theme,
                        move |_w, cx| {
                            let _ = weak_retry.update(cx, |v, cx| v.rerun_ocr(cx));
                        },
                    )),
            );
        } else if has_text {
            let mut body_scroll = div()
                .id("ocr-win-text-scroll")
                .flex_1()
                .min_h_0()
                .min_w_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(2.0));

            for (idx, line) in lines.into_iter().enumerate() {
                let line_for_copy = line.clone();
                body_scroll = body_scroll.child(
                    div()
                        .id(SharedString::from(format!("ocr-line-{idx}")))
                        .w_full()
                        .min_w_0()
                        .px(px(7.0))
                        .py(px(3.5))
                        .rounded(px(RADIUS_CHIP))
                        .hover(|st| st.bg(theme.row_hover_bg))
                        .cursor_pointer()
                        .text_size(px(12.5))
                        .line_height(px(19.0))
                        .text_color(theme.text_primary)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.copy_line(line_for_copy.clone(), cx);
                        }))
                        .child(line),
                );
            }
            text_card = text_card.child(body_scroll);
        } else {
            text_card = text_card.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(theme.text_secondary)
                    .child(t(locale, TextKey::PinOcrEmpty)),
            );
        }

        let translation_card = if has_text {
            let coord_tr_switch = self.coordinator.clone();
            let weak_tr_switch = cx.entity().downgrade();
            let coord_tr_target = self.coordinator.clone();
            let weak_tr_target = cx.entity().downgrade();
            let weak_tr_close = cx.entity().downgrade();
            render_inline_translation_card(
                &self.translation_state,
                InlineTranslationCardStyle {
                    active_target,
                    locale,
                    theme,
                    glass,
                    capture_excluded: self.capture_excluded,
                    shadow_pad_logical: GLASS_SHADOW_PAD,
                    card_bg: card_surface_bg,
                    card_border,
                    id_prefix: "ocr-win-tr",
                    drag_state: Some(self.seg_drag.clone()),
                },
                InlineTranslationActions {
                    on_copy: Box::new(move |txt, cx| {
                        coord_tr_copy.update(cx, |c, cx| {
                            c.copy_raw_text(txt, TextKey::ToastTranslationCopied, cx);
                        });
                    }),
                    on_retry: Box::new(move |cx| {
                        let txt = text_for_tr_retry.clone();
                        let _ =
                            weak_tr_retry.update(cx, |v, cx| v.start_inline_translation(txt, cx));
                    }),
                    on_accept_consent: Box::new(move |cx| {
                        coord_tr_consent.update(cx, |c, cx| c.accept_translation_consent(cx));
                        let txt = text_for_tr_consent.clone();
                        let _ =
                            weak_tr_consent.update(cx, |v, cx| v.start_inline_translation(txt, cx));
                    }),
                    on_open_settings: Box::new(move |cx| {
                        coord_tr_settings.update(cx, |c, cx| {
                            c.close_ocr_window(cx);
                            c.open_settings_from_capture(false, cx);
                        });
                    }),
                    on_switch_provider: std::rc::Rc::new(move |provider, cx| {
                        coord_tr_switch
                            .update(cx, |c, cx| c.switch_translation_provider(provider, cx));
                        let txt = text_for_tr_switch.clone();
                        let _ =
                            weak_tr_switch.update(cx, |v, cx| v.start_inline_translation(txt, cx));
                    }),
                    on_switch_target_lang: std::rc::Rc::new(move |target, cx| {
                        coord_tr_target
                            .update(cx, |c, cx| c.switch_translation_target_lang(target, cx));
                        let txt = text_for_tr_target.clone();
                        let _ =
                            weak_tr_target.update(cx, |v, cx| v.start_inline_translation(txt, cx));
                    }),
                    on_close: Box::new(move |cx| {
                        let _ = weak_tr_close.update(cx, |v, cx| {
                            v.cancel_inline_translation();
                            v.translation_state = InlineTranslationState::Idle;
                            cx.notify();
                        });
                    }),
                },
                cx,
            )
        } else {
            None
        };

        let mut bottom_workspace = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .w_full()
            .flex()
            .flex_row()
            .gap(px(OCR_GAP))
            .child(text_card);
        if let Some(tr_card) = translation_card {
            bottom_workspace = bottom_workspace.child(tr_card);
        }

        // 4. Calm bottom keycap hints bar matching Snipark MainPanel conventions.
        let keycap = |label: String| {
            div()
                .px(px(5.0))
                .py(px(1.5))
                .rounded(px(5.0))
                .bg(theme.keycap_bg)
                .border_1()
                .border_color(theme.keycap_border)
                .text_size(px(10.5))
                .text_color(theme.text_tertiary)
                .child(label)
        };
        let footer = div()
            .relative()
            .flex_shrink_0()
            .w_full()
            .h(px(OCR_FOOTER_H))
            .px(px(OCR_SIDE_PAD))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .text_size(px(11.0))
            .text_color(theme.text_tertiary)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(keycap(format_keycap_label("Esc")))
                            .child(t(locale, TextKey::CaptureActionCancel)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(keycap(copy_key))
                            .child(t(locale, TextKey::CaptureActionCopy)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(keycap(trans_key))
                            .child(t(locale, TextKey::CaptureActionTranslate)),
                    ),
            )
            .child(
                div()
                    .rounded(px(RADIUS_ROW))
                    .text_color(pal.ink_muted)
                    .child(t(locale, TextKey::OcrWindowLineCopyHint)),
            );

        let shell_card = div()
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .rounded(px(RADIUS_PANEL))
            .overflow_hidden()
            .bg(surface_bg)
            .when(!is_glass, |el| {
                el.border_1()
                    .border_color(theme.border)
                    .shadow(theme.popover_shadow())
            })
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .px(px(OCR_SIDE_PAD))
                    .flex()
                    .flex_col()
                    .gap(px(OCR_GAP))
                    .child(img_well)
                    .child(bottom_workspace),
            )
            .child(footer);

        let glass_shell = div()
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .children(render_glass_backdrop_outset(
                self.window_glass_img.clone(),
                GLASS_SHADOW_PAD,
            ))
            .child(shell_card);

        div()
            .id("ocr-window-root")
            .relative()
            .size_full()
            .p(px(GLASS_SHADOW_PAD))
            .bg(gpui::transparent_black())
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_dismiss_action))
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_move(cx.listener(Self::handle_pointer_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, window, cx| {
                    this.finish_seg_drag(window, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, window, cx| {
                    this.finish_seg_drag(window, cx);
                }),
            )
            .child(glass_shell)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_window_layout_centers_and_clamps_wide_and_tall_images() {
        let mon = Rect::new(0.0, 0.0, 1440.0, 900.0);

        let wide = compute_ocr_window_layout(2400, 300, mon);
        assert!(wide.card_w >= 560.0 && wide.card_w <= 960.0);
        assert_eq!(wide.card_w, 820.0);
        assert!(wide.win_rect.left() >= mon.left() + 8.0);
        assert!(wide.win_rect.top() >= mon.top() + 8.0);
        assert!(wide.fit_img_w > wide.fit_img_h);
        assert!(wide.img_well_h >= 112.0 && wide.img_well_h <= 240.0);
        assert!(wide.card_h >= 520.0 && wide.card_h <= 860.0);

        let tall = compute_ocr_window_layout(400, 3200, mon);
        assert!(tall.fit_img_h <= 240.0 - 16.0);
        assert!(tall.fit_img_w <= tall.fit_img_h);
        assert!(tall.card_h <= 860.0);

        let tiny = compute_ocr_window_layout(48, 24, mon);
        assert_eq!(tiny.fit_img_w, 48.0);
        assert_eq!(tiny.fit_img_h, 24.0);
        assert!(tiny.img_well_h >= 112.0);
        assert!(tiny.card_h >= 520.0);

        // Compact 1080p @ 150% (1280x720 logical) stays fully inside monitor bounds
        let compact = Rect::new(0.0, 0.0, 1280.0, 720.0);
        let fit_compact = compute_ocr_window_layout(1600, 900, compact);
        assert!(fit_compact.win_rect.size.width <= compact.size.width);
        assert!(fit_compact.win_rect.size.height <= compact.size.height);
        assert!(fit_compact.card_w >= 720.0);
    }

    #[test]
    fn ocr_window_zoom_clamps_to_safe_range() {
        assert_eq!(clamp_zoom(0.1), OCR_MIN_ZOOM);
        assert_eq!(clamp_zoom(1.25), 1.25);
        assert_eq!(clamp_zoom(9.0), OCR_MAX_ZOOM);
    }
}
