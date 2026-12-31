mod canvas;
mod docks;
mod input;
mod session;

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, Context, CursorStyle, Entity, FocusHandle, Focusable, Pixels, Point as GpuiPoint,
    RenderImage, Subscription, Task, Window, prelude::*,
};
use snipark_capture::{PixelBuffer, PixelRect, RgbaColor, frontmost_window_at};
use snipark_domain::{GlassSettings, Rect, ThemeMode};
use snipark_i18n::{TextKey, t};

use crate::capture::controller::CaptureCoordinator;
use crate::capture::shared_annotation::{
    apply_committed_text_annotation, sync_inline_text_input_style,
};
use crate::shared::event_wake::bgra_to_render_image;
use crate::shared::glass_controls::{
    CachedDockGlass, DockSurfaceRequest, StripCaptureParams, StripLensSession,
    resolve_dock_glass_surface, synthetic_fallback_backdrop,
};
use crate::shared::liquid_glass::synthesize_exterior_selection_shadow;
use crate::shared::text_input::TextInput;
use crate::shared::ui_kit::{TrackWheelAccumulator, drop_render_image, replace_render_image};

pub use session::{
    CaptureSessionConfig, CaptureSessionState, EDITOR_GLASS_PAD, SessionDisplayMeta, StatusToast,
    WheelHudToast,
};

use session::CaptureUiDrag;

/// Configuration bundle for constructing [`CaptureOverlayView`] without `too_many_arguments`.
pub struct CaptureOverlayConfig {
    pub coordinator: Entity<CaptureCoordinator>,
    pub session: Entity<CaptureSessionState>,
    pub display_index: usize,
    pub image_rect: Rect,
    pub editor_backdrop: Option<Arc<PixelBuffer>>,
}

pub struct CaptureOverlayView {
    pub(super) coordinator: Entity<CaptureCoordinator>,
    pub(super) session: Entity<CaptureSessionState>,
    pub(super) display_index: usize,
    pub(super) display_logical_bounds: Rect,
    pub(super) display_physical_bounds: PixelRect,
    pub(super) display_scale_factor: f32,
    pub(super) display_image: Arc<PixelBuffer>,
    /// Live desktop backdrop cropped behind the standalone editor window (`editor_only == true`).
    pub(super) editor_backdrop: Option<Arc<PixelBuffer>>,
    /// Displayed image bounds inside this window (`(0, 0, win_w, win_h)` for fullscreen capture;
    /// centered uniform-aspect canvas in `editor_only` mode).
    pub(super) image_rect: Rect,
    pub(super) editor_only: bool,

    pub(super) bg_image: Option<Arc<RenderImage>>,
    pub(super) editor_shell_glass: CachedDockGlass,
    pub(super) main_dock_glass: CachedDockGlass,
    pub(super) prop_dock_glass: CachedDockGlass,
    pub(super) side_dock_glass: CachedDockGlass,
    pub(super) dropdown_glass: CachedDockGlass,
    pub(super) sel_shadow_img: Option<(Arc<RenderImage>, f32, f32, f32)>,
    pub(super) sel_shadow_key: Option<(i32, i32, i32, i32)>,
    pub(super) ui_drag_epoch: u64,
    ui_drag: CaptureUiDrag,
    pub(super) wheel_acc: TrackWheelAccumulator,
    pub(super) hover_cursor: CursorStyle,
    pub(super) wheel_hud_task: Option<Task<()>>,
    pub(super) refresh_hold_task: Option<Task<()>>,
    pub(super) uia_probe_task: Option<Task<()>>,
    pub(super) uia_last_probe_pt: Option<(i32, i32)>,
    pub(super) pending_right_click_close: bool,
    pub(super) pending_double_click_copy: bool,
    pub(super) pending_double_click_origin: Option<(f32, f32)>,
    pub(super) focus_handle: FocusHandle,
    pub(super) text_input: Entity<TextInput>,
    pub(super) activation_sub: Option<Subscription>,
    _subs: Vec<Subscription>,
}

impl CaptureOverlayView {
    pub fn new(config: CaptureOverlayConfig, cx: &mut Context<Self>) -> Self {
        let CaptureOverlayConfig {
            coordinator,
            session,
            display_index,
            image_rect,
            editor_backdrop,
        } = config;
        let (meta, locale, theme_mode, editor_only) = {
            let s = session.read(cx);
            let m = s.displays[display_index].clone();
            (m, s.locale, s.theme_mode, s.editor_only)
        };
        let bg_image =
            bgra_to_render_image(meta.image.width, meta.image.height, meta.image.to_bgra8());
        let text_input = cx.new(|cx| {
            let mut ti = TextInput::new(
                t(locale, TextKey::CaptureTextPlaceholder),
                false,
                theme_mode,
                cx,
            );
            ti.set_frameless(true);
            ti
        });
        let self_weak_submit = cx.entity().downgrade();
        let self_weak_esc = cx.entity().downgrade();
        text_input.update(cx, |ti, _| {
            ti.set_on_submit(move |text, win, cx| {
                let text = text.to_string();
                let _ =
                    self_weak_submit.update(cx, |v, cx| v.commit_text_annotation(text, win, cx));
            });
            ti.set_on_escape(move |win, cx| {
                let _ = self_weak_esc.update(cx, |v, cx| {
                    v.cancel_inline_text_edit(win, cx);
                });
            });
        });

        let sub = cx.observe(&session, |_, _, cx| cx.notify());
        let text_sub = cx.observe(&text_input, |_, _, cx| cx.notify());

        Self {
            coordinator,
            session,
            display_index,
            display_logical_bounds: meta.logical_bounds,
            display_physical_bounds: meta.physical_bounds,
            display_scale_factor: meta.scale_factor,
            display_image: meta.image,
            editor_backdrop,
            image_rect,
            editor_only,
            bg_image,
            editor_shell_glass: CachedDockGlass::default(),
            main_dock_glass: CachedDockGlass::default(),
            prop_dock_glass: CachedDockGlass::default(),
            side_dock_glass: CachedDockGlass::default(),
            dropdown_glass: CachedDockGlass::default(),
            sel_shadow_img: None,
            sel_shadow_key: None,
            ui_drag_epoch: 0,
            ui_drag: CaptureUiDrag::None,
            wheel_acc: TrackWheelAccumulator::new(),
            hover_cursor: CursorStyle::Crosshair,
            wheel_hud_task: None,
            refresh_hold_task: None,
            uia_probe_task: None,
            uia_last_probe_pt: None,
            pending_right_click_close: false,
            pending_double_click_copy: false,
            pending_double_click_origin: None,
            focus_handle: cx.focus_handle(),
            text_input,
            activation_sub: None,
            _subs: vec![sub, text_sub],
        }
    }

    pub fn session_entity(&self) -> Entity<CaptureSessionState> {
        self.session.clone()
    }

    /// Hot-swaps the frozen display pixels and invalidates cached Liquid Glass island surfaces
    /// after `CaptureCoordinator::request_refresh_overlay_displays` recaptures live pixels behind
    /// the overlay.
    pub fn reload_display_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next_buf = {
            let s = self.session.read(cx);
            s.displays.get(self.display_index).map(|m| m.image.clone())
        };
        let Some(next_buf) = next_buf else {
            return;
        };
        let next_bg = bgra_to_render_image(next_buf.width, next_buf.height, next_buf.to_bgra8());
        self.display_image = next_buf;
        replace_render_image(&mut self.bg_image, next_bg, Some(window), cx);
        self.main_dock_glass.key = None;
        self.prop_dock_glass.key = None;
        self.side_dock_glass.key = None;
        self.dropdown_glass.key = None;
        cx.notify();
    }

    pub fn release_gpu_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_pending_close_actions();
        self.wheel_hud_task = None;
        self.refresh_hold_task = None;
        self.uia_probe_task = None;
        drop_render_image(&mut self.bg_image, Some(window), cx);
        self.editor_shell_glass.release(Some(window), cx);
        self.main_dock_glass.release(Some(window), cx);
        self.prop_dock_glass.release(Some(window), cx);
        self.side_dock_glass.release(Some(window), cx);
        self.dropdown_glass.release(Some(window), cx);
        self.clear_ui_drag(Some(window), cx);
        if let Some((old_sh, _, _, _)) = self.sel_shadow_img.take() {
            let mut opt = Some(old_sh);
            drop_render_image(&mut opt, Some(window), cx);
        }
        self.sel_shadow_key = None;
        self.editor_backdrop = None;
    }

    pub(super) fn resolve_editor_shell_glass(
        &mut self,
        card_size: (f32, f32),
        theme_mode: ThemeMode,
        os_dark: bool,
        glass: GlassSettings,
        window: &mut Window,
        cx: &mut App,
    ) -> (Option<Arc<RenderImage>>, bool) {
        let (card_w, card_h) = card_size;
        let fallback_rgba;
        let (src_rgba, src_w, src_h): (&[u8], u32, u32) =
            if let Some(b) = self.editor_backdrop.as_deref() {
                (&b.rgba, b.width, b.height)
            } else {
                let dark_hint = match theme_mode {
                    ThemeMode::Light => false,
                    ThemeMode::Dark => true,
                    ThemeMode::System => os_dark,
                };
                fallback_rgba = synthetic_fallback_backdrop(64, 64, dark_hint);
                (&fallback_rgba, 64, 64)
            };
        let win_w = card_w + EDITOR_GLASS_PAD * 2.0;
        let win_h = card_h + EDITOR_GLASS_PAD * 2.0;
        resolve_dock_glass_surface(
            &mut self.editor_shell_glass,
            DockSurfaceRequest {
                src_rgba,
                src_w,
                src_h,
                image_rect: Rect::new(0.0, 0.0, win_w, win_h),
                scale_x: src_w as f32 / win_w.max(1.0),
                scale_y: src_h as f32 / win_h.max(1.0),
                ui_rect: Rect::new(EDITOR_GLASS_PAD, EDITOR_GLASS_PAD, card_w, card_h),
                corner_radius: 18.0,
                shadow_pad: EDITOR_GLASS_PAD,
                theme_mode,
                os_dark,
                glass,
                scene_rev: 0,
            },
            Some(window),
            cx,
        )
    }

    pub(super) fn resolve_selection_exterior_shadow(
        &mut self,
        sel_w: f32,
        sel_h: f32,
        corner_radius: f32,
        blur_px: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<(Arc<RenderImage>, f32, f32, f32)> {
        let key = (
            sel_w.round() as i32,
            sel_h.round() as i32,
            corner_radius.round() as i32,
            blur_px.round() as i32,
        );
        if self.sel_shadow_key == Some(key) && self.sel_shadow_img.is_some() {
            return self.sel_shadow_img.clone();
        }
        let next = synthesize_exterior_selection_shadow(sel_w, sel_h, corner_radius, blur_px);
        if let Some((old_img, _, _, _)) = self.sel_shadow_img.take() {
            let mut opt = Some(old_img);
            drop_render_image(&mut opt, Some(window), cx);
        }
        self.sel_shadow_img = next.clone();
        self.sel_shadow_key = next.is_some().then_some(key);
        next
    }

    pub(super) fn clear_ui_drag(&mut self, window: Option<&mut Window>, cx: &mut App) {
        if let Some(lens) = self.ui_drag.lens_state_mut() {
            lens.release(window, cx);
        }
        self.ui_drag = CaptureUiDrag::None;
    }

    /// Initiates Settings-grade 2-frame pill-free own-window strip capture (`capture_excluded = false`
    /// -> zero `DwmFlush` flicker) so Windows renders real crystal-clear `1.00×` Snell's-law Liquid
    /// Glass water droplets ON TOP of the tool icons, segmented text, or slider bar (`D35`).
    pub(super) fn begin_ui_strip_capture(
        &mut self,
        track_rect: Rect,
        pad: f32,
        is_glass: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> StripLensSession {
        self.clear_ui_drag(Some(window), cx);
        self.ui_drag_epoch = self.ui_drag_epoch.wrapping_add(1);
        let epoch = self.ui_drag_epoch;
        StripLensSession::begin_capture(
            StripCaptureParams {
                epoch,
                track_rect,
                pad,
                shadow_pad_logical: 0.0,
                capture_excluded: false,
                is_glass,
            },
            window,
            cx,
            |this, captured_epoch, captured, cx| {
                if let Some(st) = this.ui_drag.lens_state_mut()
                    && st.complete_capture(captured_epoch, captured)
                {
                    cx.notify();
                }
            },
        )
    }

    /// Triggers a debounced off-UI-thread deep UIA/AX probe beneath `virt` inside the frontmost
    /// external OS window so hovering over UI sub-controls snaps accurately down to depth 24.
    pub(super) fn schedule_uia_probe_at(&mut self, virt: (i32, i32), cx: &mut Context<Self>) {
        if self.editor_only {
            return;
        }
        if let Some((lx, ly)) = self.uia_last_probe_pt
            && (virt.0 - lx).abs() < 10
            && (virt.1 - ly).abs() < 10
        {
            return;
        }
        let disp_logical = self.display_logical_bounds;
        let disp_phys = self.display_physical_bounds;
        let top_win = {
            let s = self.session.read(cx);
            if s.annot_mode || s.selection.rect.is_some() {
                return;
            }
            frontmost_window_at(virt, disp_logical, disp_phys, &s.snap_windows)
        };
        let Some((parent_id, parent_z, _)) = top_win else {
            return;
        };
        self.uia_last_probe_pt = Some(virt);
        let port = self.coordinator.read(cx).capture_port.clone();
        let session_weak = self.session.downgrade();

        self.uia_probe_task = Some(cx.spawn(async move |_this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(28))
                .await;
            let probed = cx
                .background_executor()
                .spawn(async move { port.probe_ui_elements_at(virt, parent_id) })
                .await;
            if probed.is_empty() {
                return;
            }
            let _ = session_weak.update(cx, |s, cx| {
                if s.merge_probed_ui_elements(parent_id, parent_z, disp_logical, disp_phys, probed)
                {
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn show_wheel_hud(
        &mut self,
        label: String,
        value: String,
        swatch: Option<RgbaColor>,
        cx: &mut Context<Self>,
    ) {
        let expires_at = Instant::now() + Duration::from_millis(1150);
        self.session.update(cx, |s, cx| {
            s.wheel_hud = Some(WheelHudToast {
                label,
                value,
                swatch,
                expires_at,
            });
            cx.notify();
        });
        let session_weak = self.session.downgrade();
        self.wheel_hud_task = Some(cx.spawn(async move |_this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1180))
                .await;
            let _ = session_weak.update(cx, |s, cx| {
                if let Some(toast) = &s.wheel_hud
                    && Instant::now() >= toast.expires_at
                {
                    s.wheel_hud = None;
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn start_refresh_hold(&mut self, cx: &mut Context<Self>) {
        if self.editor_only {
            return;
        }
        self.session.update(cx, |s, cx| {
            s.refresh_holding = true;
            cx.notify();
        });
        let coord_first = self.coordinator.clone();
        cx.defer(move |cx| {
            coord_first.update(cx, |c, cx| c.request_refresh_overlay_displays(false, cx));
        });

        let session_weak = self.session.downgrade();
        let coord_weak = self.coordinator.downgrade();
        self.refresh_hold_task = Some(cx.spawn(async move |_this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(260))
                .await;
            loop {
                let still_holding = session_weak
                    .read_with(cx, |s, _| s.refresh_holding)
                    .unwrap_or(false);
                if !still_holding {
                    break;
                }
                let _ = coord_weak.update(cx, |c, cx| {
                    c.request_refresh_overlay_displays(true, cx);
                });
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
            }
        }));
    }

    pub(super) fn stop_refresh_hold(&mut self, cx: &mut Context<Self>) {
        self.refresh_hold_task = None;
        let was_holding = self.session.read(cx).refresh_holding;
        if was_holding {
            self.session.update(cx, |s, cx| {
                s.refresh_holding = false;
                cx.notify();
            });
        }
    }

    pub(super) fn has_active_ui_interaction(&self, cx: &App) -> bool {
        !matches!(self.ui_drag, CaptureUiDrag::None) || self.session.read(cx).refresh_holding
    }

    pub(super) fn effective_window_size(&self, window: &Window) -> (f32, f32) {
        let vp = window.viewport_size();
        let w = vp.width.as_f32();
        let h = vp.height.as_f32();
        if w > 8.0 && h > 8.0 {
            (w, h)
        } else {
            (
                self.display_logical_bounds.size.width.max(1.0),
                self.display_logical_bounds.size.height.max(1.0),
            )
        }
    }

    pub(super) fn active_image_rect(&self, window: &Window) -> Rect {
        if self.editor_only {
            self.image_rect
        } else {
            let (w, h) = self.effective_window_size(window);
            Rect::new(0.0, 0.0, w, h)
        }
    }

    pub(super) fn scale_xy_for(&self, img_rect: Rect) -> (f32, f32) {
        let sx = self.display_image.width as f32 / img_rect.size.width.max(1.0);
        let sy = self.display_image.height as f32 / img_rect.size.height.max(1.0);
        (sx, sy)
    }

    pub(super) fn sync_inline_text_style(&self, window: &Window, cx: &mut App) {
        let img_rect = self.active_image_rect(window);
        let (sx, _) = self.scale_xy_for(img_rect);
        let (fs, col) = {
            let s = self.session.read(cx);
            (s.active_font_size, s.active_color)
        };
        sync_inline_text_input_style(&self.text_input, fs, col, sx, 12.0, 84.0, cx);
    }

    pub(super) fn cancel_inline_text_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.session.update(cx, |s, cx| {
            s.pending_text_pos = None;
            s.pending_text_display_idx = None;
            s.editing_text_id = None;
            cx.notify();
        });
        let ti = self.text_input.clone();
        window.defer(cx, move |window, cx| {
            ti.update(cx, |ti, cx| ti.clear(window, cx));
        });
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub(super) fn event_to_virt_phys(
        &self,
        ev_pos: GpuiPoint<Pixels>,
        window: &Window,
        cx: &App,
        prefer_os_cursor: bool,
    ) -> (i32, i32) {
        if !self.editor_only
            && prefer_os_cursor
            && let Some(os_pt) = self
                .coordinator
                .read(cx)
                .capture_port
                .current_cursor_physical_pos()
        {
            return os_pt;
        }
        let img_rect = self.active_image_rect(window);
        let (sx, sy) = self.scale_xy_for(img_rect);
        let lx = ev_pos.x.as_f32() - img_rect.left();
        let ly = ev_pos.y.as_f32() - img_rect.top();
        let vx = self.display_physical_bounds.x + (lx * sx).round() as i32;
        let vy = self.display_physical_bounds.y + (ly * sy).round() as i32;
        (vx, vy)
    }

    pub(super) fn clear_pending_close_actions(&mut self) {
        self.pending_right_click_close = false;
        self.pending_double_click_copy = false;
        self.pending_double_click_origin = None;
    }

    #[inline]
    pub(super) fn exceeds_double_click_copy_drag_cancel(
        origin: (f32, f32),
        current: (f32, f32),
    ) -> bool {
        const DOUBLE_CLICK_COPY_DRAG_CANCEL_PX: f32 = 8.0;
        let dx = current.0 - origin.0;
        let dy = current.1 - origin.1;
        dx * dx + dy * dy > DOUBLE_CLICK_COPY_DRAG_CANCEL_PX * DOUBLE_CLICK_COPY_DRAG_CANCEL_PX
    }

    pub(crate) fn pending_text_for_display(&self, target_idx: usize, cx: &App) -> Option<String> {
        (self.display_index == target_idx).then(|| self.text_input.read(cx).text().to_string())
    }

    pub(super) fn commit_pending_annotations_for_export(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pending_on_this_display = {
            let s = self.session.read(cx);
            s.pending_text_pos.is_some()
                && s.pending_text_display_idx
                    .is_none_or(|idx| idx == self.display_index)
        };
        if pending_on_this_display {
            let existing = self.text_input.read(cx).text().to_string();
            self.commit_text_annotation(existing, window, cx);
        }
        let img_rect = self.active_image_rect(window);
        let (sx, _) = self.scale_xy_for(img_rect);
        self.session.update(cx, |s, cx| {
            if !s.polyline_points.is_empty() {
                s.commit_polyline(sx);
                cx.notify();
            }
        });
    }

    pub(super) fn commit_text_annotation(
        &mut self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session.update(cx, |s, cx| {
            apply_committed_text_annotation(
                &mut s.annotations,
                &mut s.editing_text_id,
                &mut s.pending_text_pos,
                text,
                s.active_color,
                s.active_stroke,
                s.active_font_size,
            );
            s.pending_text_display_idx = None;
            cx.notify();
        });
        let ti = self.text_input.clone();
        window.defer(cx, move |window, cx| {
            ti.update(cx, |ti, cx| ti.clear(window, cx));
        });
        self.focus_handle.focus(window, cx);
        cx.notify();
    }
}

impl Drop for CaptureOverlayView {
    fn drop(&mut self) {
        self.wheel_hud_task = None;
        self.refresh_hold_task = None;
        self.uia_probe_task = None;
        self.bg_image = None;
        self.editor_shell_glass.image = None;
        self.main_dock_glass.image = None;
        self.prop_dock_glass.image = None;
        self.side_dock_glass.image = None;
        self.dropdown_glass.image = None;
        self.ui_drag = CaptureUiDrag::None;
        self.sel_shadow_img = None;
        self.editor_backdrop = None;
    }
}

impl Focusable for CaptureOverlayView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
