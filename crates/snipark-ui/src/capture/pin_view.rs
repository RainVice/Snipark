use std::sync::Arc;
use std::time::Duration;

use gpui::{
    App, Context, CursorStyle, DispatchPhase, Entity, FocusHandle, Focusable, Hsla, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, Render, RenderImage,
    ScrollEvent, Subscription, Task, Window, canvas, div, img, prelude::*, px, rgb, rgba,
};
use snipark_capture::{
    AnnotationHandle, AnnotationId, AnnotationItem, AnnotationKind, AnnotationTool,
    DEFAULT_PALETTE, PinContent, PinItemState, PixelBuffer, RgbaColor, flatten_annotations,
};
use snipark_domain::{GlassSettings, Rect, ResolvedLocale, ThemeMode};
use snipark_i18n::{TextKey, t, t_args};
use snipark_platform::{
    configure_pin_window, is_macos, is_windows, native_window_logical_origin,
    position_floating_window,
};

use crate::capture::controller::CaptureCoordinator;
use crate::capture::shared_annotation::{
    AnnotationPaintSpec, AnnotationViewport, DraftAnnotationParams,
    apply_committed_text_annotation, build_draft_annotation_item, counter_text_color_for_fill,
    paint_annotation_items, sync_inline_text_input_style, tool_icon, tool_label_key,
};
use crate::shared::config_store::DismissPanel;
use crate::shared::event_wake::bgra_to_render_image;
use crate::shared::glass_controls::{
    CachedDockGlass, DockSurfaceRequest, GlassControlPalette, resolve_dock_glass_surface,
};
use crate::shared::icons::{Icon, icon};
use crate::shared::text_input::{TextInput, adaptive_inline_text_backdrop};
use crate::shared::theme::ThemeTokens;
use crate::shared::translation::{
    InlineTranslationActions, InlineTranslationState, render_inline_translation_card,
};
use crate::shared::ui_kit::{
    SolidButtonTone, TrackWheelAccumulator, attach_window_drag, drop_render_image,
    raw_window_handle_of, simple_tooltip, simple_tooltip_with_shortcut, solid_button,
    subtle_button,
};

const PIN_DOCK_GLASS_PAD: f32 = 12.0;

/// Configuration bundle for constructing [`PinWindowView`] without `too_many_arguments`.
pub struct PinWindowConfig {
    pub coordinator: Entity<CaptureCoordinator>,
    pub item: PinItemState,
    pub locale: ResolvedLocale,
    pub theme_mode: ThemeMode,
    pub glass: GlassSettings,
    pub double_click_closes: bool,
}

#[derive(Debug, Clone)]
enum PinDrag {
    None,
    Drawing {
        start_px: (f32, f32),
        points: Vec<(f32, f32)>,
    },
    MovingAnnotation {
        last_px: (f32, f32),
    },
    ResizingAnnotation {
        handle: AnnotationHandle,
    },
    Erasing {
        checkpoint_needed: bool,
    },
}

/// PixPin-style borderless always-on-top pin window supporting Image, Text, and Color swatch pins,
/// wheel/key zoom, Shift+wheel/key opacity, click-through (restorable from tray), inline annotation
/// editing with color picker & undo/redo, editable text pins, and local OCR text extraction.
pub struct PinWindowView {
    coordinator: Entity<CaptureCoordinator>,
    item: PinItemState,
    locale: ResolvedLocale,
    theme_mode: ThemeMode,
    glass: GlassSettings,
    double_click_closes: bool,

    image_tex: Option<Arc<RenderImage>>,
    image_pixels: Option<Arc<PixelBuffer>>,
    mini_dock_glass: CachedDockGlass,
    focus_handle: FocusHandle,
    show_menu: bool,
    menu_anchor: (f32, f32),

    annot_mode: bool,
    active_tool: AnnotationTool,
    active_color: RgbaColor,
    active_stroke: f32,
    active_font_size: f32,
    hovered_ann_id: Option<AnnotationId>,
    hover_cursor: CursorStyle,
    last_wheel_checkpoint_id: Option<AnnotationId>,
    drag: PinDrag,
    draft_item: Option<AnnotationItem>,
    text_input: Entity<TextInput>,
    pending_text_pos: Option<(f32, f32)>,
    editing_text_id: Option<AnnotationId>,
    editing_pin_text: bool,

    wheel_acc: TrackWheelAccumulator,
    dock_wheel_acc: TrackWheelAccumulator,
    hud_toast: Option<String>,
    hud_task: Option<Task<()>>,

    ocr_loading: bool,
    ocr_error: Option<String>,
    ocr_copied_flash: bool,
    show_ocr_panel: bool,
    translation_state: InlineTranslationState,
    _subs: Vec<Subscription>,
}

impl PinWindowView {
    pub fn new(config: PinWindowConfig, cx: &mut Context<Self>) -> Self {
        let image_tex = match &config.item.content {
            PinContent::Image(buf) => bgra_to_render_image(buf.width, buf.height, buf.to_bgra8()),
            _ => None,
        };
        let text_input = cx.new(|cx| {
            let mut ti = TextInput::new(
                t(config.locale, TextKey::CaptureTextPlaceholder),
                false,
                config.theme_mode,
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
                    v.cancel_text_editing(win, cx);
                });
            });
        });
        let text_sub = cx.observe(&text_input, |_, _, cx| cx.notify());

        Self {
            coordinator: config.coordinator,
            item: config.item,
            locale: config.locale,
            theme_mode: config.theme_mode,
            glass: config.glass,
            double_click_closes: config.double_click_closes,
            image_tex,
            image_pixels: None,
            mini_dock_glass: CachedDockGlass::default(),
            focus_handle: cx.focus_handle(),
            show_menu: false,
            menu_anchor: (12.0, 12.0),
            annot_mode: false,
            active_tool: AnnotationTool::Rect,
            active_color: DEFAULT_PALETTE[0],
            active_stroke: 3.0,
            active_font_size: 20.0,
            hovered_ann_id: None,
            hover_cursor: CursorStyle::Crosshair,
            last_wheel_checkpoint_id: None,
            drag: PinDrag::None,
            draft_item: None,
            text_input,
            pending_text_pos: None,
            editing_text_id: None,
            editing_pin_text: false,
            wheel_acc: TrackWheelAccumulator::new(),
            dock_wheel_acc: TrackWheelAccumulator::new(),
            hud_toast: None,
            hud_task: None,
            ocr_loading: false,
            ocr_error: None,
            ocr_copied_flash: false,
            show_ocr_panel: false,
            translation_state: InlineTranslationState::Idle,
            _subs: vec![text_sub],
        }
    }

    fn ensure_image_pixels(&mut self) -> Option<Arc<PixelBuffer>> {
        if let Some(cached) = &self.image_pixels {
            return Some(cached.clone());
        }
        if let PinContent::Image(buf) = &self.item.content {
            let arc = Arc::new(buf.clone());
            self.image_pixels = Some(arc.clone());
            Some(arc)
        } else {
            None
        }
    }

    pub fn opacity(&self) -> f32 {
        self.item.opacity
    }

    pub fn set_click_through(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.item.click_through = enabled;
        cx.notify();
    }

    pub fn sync_appearance(
        &mut self,
        locale: ResolvedLocale,
        theme_mode: ThemeMode,
        glass: GlassSettings,
        cx: &mut Context<Self>,
    ) {
        self.locale = locale;
        self.theme_mode = theme_mode;
        self.glass = glass;
        self.mini_dock_glass.key = None;
        cx.notify();
    }

    pub fn release_gpu_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        drop_render_image(&mut self.image_tex, Some(window), cx);
        self.mini_dock_glass.release(Some(window), cx);
        self.image_pixels = None;
        self.hud_task = None;
    }

    fn show_hud_pill(&mut self, text: String, cx: &mut Context<Self>) {
        self.hud_toast = Some(text);
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1100))
                .await;
            let _ = this.update(cx, |v, cx| {
                v.hud_toast = None;
                v.hud_task = None;
                cx.notify();
            });
        });
        self.hud_task = Some(task);
        cx.notify();
    }

    fn apply_pin_bounds_to_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Read live top-left logical origin so zooming on macOS anchors top-left cleanly instead
        // of shifting downward via AppKit's bottom-left `NSWindow::resize`!
        let (cur_x, cur_y) = raw_window_handle_of(window)
            .and_then(native_window_logical_origin)
            .unwrap_or_else(|| {
                let wb = window.bounds();
                (wb.origin.x.as_f32(), wb.origin.y.as_f32())
            });
        self.item.bounds.origin.x = cur_x;
        self.item.bounds.origin.y = cur_y;
        if is_windows() || is_macos() {
            if let Some(raw) = raw_window_handle_of(window) {
                position_floating_window(raw, self.item.bounds, window.scale_factor());
            }
        } else {
            window.resize(gpui::size(
                px(self.item.bounds.size.width),
                px(self.item.bounds.size.height),
            ));
        }
        window.bounds_changed(cx);
    }

    fn adjust_zoom_factor(&mut self, factor: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.item.zoom_by(factor);
        self.apply_pin_bounds_to_window(window, cx);
        let pct = (self.item.scale * 100.0).round() as i32;
        let msg = t_args(
            self.locale,
            TextKey::PinHudZoom,
            &[("pct", &pct.to_string())],
        );
        self.show_hud_pill(msg, cx);
    }

    fn reset_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.item.reset_zoom();
        self.apply_pin_bounds_to_window(window, cx);
        let msg = t_args(self.locale, TextKey::PinHudZoom, &[("pct", "100")]);
        self.show_hud_pill(msg, cx);
    }

    fn adjust_opacity_delta(&mut self, delta: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.item.adjust_opacity(delta);
        self.apply_pin_window_state(window);
        let pct = (self.item.opacity * 100.0).round() as i32;
        let msg = t_args(
            self.locale,
            TextKey::PinHudOpacity,
            &[("pct", &pct.to_string())],
        );
        self.show_hud_pill(msg, cx);
    }

    fn copy_pin_content(&self, cx: &mut Context<Self>) {
        match &self.item.content {
            PinContent::Image(_) => {
                if let Some(img) = self.export_image() {
                    self.coordinator
                        .update(cx, |c, cx| c.copy_raw_png_direct(img, cx));
                }
            }
            PinContent::Text(txt) => {
                let t_copy = txt.clone();
                self.coordinator.update(cx, |c, cx| {
                    c.copy_raw_text(t_copy, TextKey::ToastCopiedOnly, cx);
                });
            }
            PinContent::Color { hex, .. } => {
                let h = hex.clone();
                self.coordinator.update(cx, |c, cx| {
                    c.copy_raw_text(h, TextKey::ToastCopiedOnly, cx);
                });
            }
        }
    }

    fn export_image(&self) -> Option<PixelBuffer> {
        match &self.item.content {
            PinContent::Image(buf) => {
                if self.item.annotations.is_empty() {
                    Some(buf.clone())
                } else {
                    Some(flatten_annotations(buf, &self.item.annotations, None))
                }
            }
            _ => None,
        }
    }

    fn scale_xy(&self) -> (f32, f32) {
        match &self.item.content {
            PinContent::Image(buf) => (
                buf.width as f32 / self.item.bounds.size.width.max(1.0),
                buf.height as f32 / self.item.bounds.size.height.max(1.0),
            ),
            _ => (1.0, 1.0),
        }
    }

    fn sync_inline_text_style(&self, cx: &mut App) {
        if self.editing_pin_text {
            self.text_input.update(cx, |ti, cx| {
                ti.set_custom_style(Some(13.5), None, false, cx);
            });
            return;
        }
        let (sx, _) = self.scale_xy();
        sync_inline_text_input_style(
            &self.text_input,
            self.active_font_size,
            self.active_color,
            sx,
            11.0,
            72.0,
            cx,
        );
    }

    fn begin_edit_pin_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let PinContent::Text(existing) = &self.item.content else {
            return;
        };
        let initial = existing.clone();
        self.show_menu = false;
        self.editing_pin_text = true;
        self.sync_inline_text_style(cx);
        self.text_input.update(cx, |ti, cx| {
            ti.set_text(initial, cx);
            ti.focus_handle(cx).focus(window, cx);
        });
        cx.notify();
    }

    fn cancel_text_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_text_pos = None;
        self.editing_text_id = None;
        self.editing_pin_text = false;
        let ti = self.text_input.clone();
        window.defer(cx, move |window, cx| {
            ti.update(cx, |ti, cx| ti.clear(window, cx));
        });
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn commit_text_annotation(
        &mut self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing_pin_text {
            self.editing_pin_text = false;
            let trimmed = text.trim();
            if !trimmed.is_empty()
                && let PinContent::Text(dst) = &mut self.item.content
            {
                *dst = trimmed.to_string();
            }
        } else {
            apply_committed_text_annotation(
                &mut self.item.annotations,
                &mut self.editing_text_id,
                &mut self.pending_text_pos,
                text,
                self.active_color,
                self.active_stroke,
                self.active_font_size,
            );
        }
        let ti = self.text_input.clone();
        window.defer(cx, move |window, cx| {
            ti.update(cx, |ti, cx| ti.clear(window, cx));
        });
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn apply_pin_window_state(&self, window: &mut Window) {
        if let Some(raw) = raw_window_handle_of(window) {
            configure_pin_window(raw, self.item.opacity, self.item.click_through);
        }
    }

    fn handle_scroll(&mut self, ev: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let step = self.wheel_acc.feed_delta(ev.delta);
        if step == 0 {
            return;
        }
        if ev.modifiers.shift {
            self.adjust_opacity_delta(step as f32 * 0.08, window, cx);
        } else if self.pending_text_pos.is_some() {
            self.active_font_size = (self.active_font_size + step as f32 * 2.0).clamp(12.0, 96.0);
            self.sync_inline_text_style(cx);
            cx.notify();
        } else if self.annot_mode && matches!(self.item.content, PinContent::Image(_)) {
            let (sx, sy) = self.scale_xy();
            let px_x = ev.position.x.as_f32() * sx;
            let px_y = ev.position.y.as_f32() * sy;
            if let Some(hit_id) = self.item.annotations.hit_test_topmost(px_x, px_y, 8.0 * sx) {
                self.hovered_ann_id = Some(hit_id);
                if self.last_wheel_checkpoint_id != Some(hit_id) {
                    self.item.annotations.checkpoint();
                    self.last_wheel_checkpoint_id = Some(hit_id);
                }
                self.item.annotations.adjust_item_size(hit_id, step, sx);
            } else if self.active_tool == AnnotationTool::Text {
                self.active_font_size =
                    (self.active_font_size + step as f32 * 2.0).clamp(12.0, 96.0);
            } else {
                self.active_stroke = (self.active_stroke + step as f32).clamp(1.0, 24.0);
            }
            cx.notify();
        } else if !self.editing_pin_text {
            let factor = 1.1f32.powi(step);
            self.adjust_zoom_factor(factor, window, cx);
        }
    }

    fn handle_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        if ev.button == MouseButton::Right {
            cx.stop_propagation();
            if self.pending_text_pos.is_some() || self.editing_pin_text {
                let existing = self.text_input.read(cx).text().to_string();
                self.commit_text_annotation(existing, window, cx);
                return;
            }
            self.menu_anchor = (ev.position.x.as_f32(), ev.position.y.as_f32());
            self.show_menu = !self.show_menu;
            cx.notify();
            return;
        }
        if ev.button != MouseButton::Left {
            return;
        }
        if self.show_menu {
            cx.stop_propagation();
            self.show_menu = false;
            cx.notify();
            return;
        }
        if self.editing_pin_text {
            cx.stop_propagation();
            let existing = self.text_input.read(cx).text().to_string();
            self.commit_text_annotation(existing, window, cx);
            return;
        }

        if self.annot_mode && matches!(self.item.content, PinContent::Image(_)) {
            cx.stop_propagation();
            if self.pending_text_pos.is_some() {
                let existing = self.text_input.read(cx).text().to_string();
                self.commit_text_annotation(existing, window, cx);
                if self.active_tool == AnnotationTool::Text {
                    return;
                }
            }
            let (sx, sy) = self.scale_xy();
            let px_x = ev.position.x.as_f32() * sx;
            let px_y = ev.position.y.as_f32() * sy;

            if ev.click_count >= 2
                && let Some((id, tx, ty, existing, col, fs)) =
                    self.item.annotations.text_item_at(px_x, px_y, 8.0 * sx)
            {
                self.editing_text_id = Some(id);
                self.pending_text_pos = Some((tx, ty));
                self.active_color = col;
                self.active_font_size = fs;
                self.sync_inline_text_style(cx);
                self.text_input.update(cx, |ti, cx| {
                    ti.set_text(existing, cx);
                    ti.focus_handle(cx).focus(window, cx);
                });
                cx.notify();
                return;
            }

            if let Some(ah) =
                self.item
                    .annotations
                    .hit_test_selected_handle(px_x, px_y, 10.0 * sx.max(1.0))
            {
                self.item.annotations.checkpoint();
                self.drag = PinDrag::ResizingAnnotation { handle: ah };
                cx.notify();
                return;
            }

            match self.active_tool {
                AnnotationTool::Select => {
                    if self
                        .item
                        .annotations
                        .select_at(px_x, px_y, 8.0 * sx)
                        .is_some()
                    {
                        self.item.annotations.checkpoint();
                        self.drag = PinDrag::MovingAnnotation {
                            last_px: (px_x, px_y),
                        };
                    }
                    cx.notify();
                }
                AnnotationTool::Counter => {
                    let num = self.item.annotations.next_counter_value();
                    self.item.annotations.add_item(
                        self.active_color,
                        self.active_stroke,
                        AnnotationKind::Counter {
                            x: px_x,
                            y: px_y,
                            number: num,
                            radius: ((9.0 + self.active_stroke * 1.2) * sx).clamp(10.0, 44.0),
                        },
                    );
                    cx.notify();
                }
                AnnotationTool::Text => {
                    if let Some((id, tx, ty, existing, col, fs)) =
                        self.item.annotations.text_item_at(px_x, px_y, 8.0 * sx)
                    {
                        self.editing_text_id = Some(id);
                        self.pending_text_pos = Some((tx, ty));
                        self.active_color = col;
                        self.active_font_size = fs;
                        self.sync_inline_text_style(cx);
                        self.text_input.update(cx, |ti, cx| {
                            ti.set_text(existing, cx);
                            ti.focus_handle(cx).focus(window, cx);
                        });
                    } else {
                        self.editing_text_id = None;
                        self.pending_text_pos = Some((px_x, px_y));
                        self.sync_inline_text_style(cx);
                        self.text_input.update(cx, |ti, cx| {
                            ti.clear(window, cx);
                            ti.focus_handle(cx).focus(window, cx);
                        });
                    }
                    cx.notify();
                }
                AnnotationTool::Eraser => {
                    let hit_radius = ((6.0 + self.active_stroke * 1.8) * sx).clamp(8.0, 64.0);
                    let mut checkpoint_needed = true;
                    let erased = self.item.annotations.erase_at(
                        px_x,
                        px_y,
                        hit_radius,
                        &mut checkpoint_needed,
                    );
                    self.drag = PinDrag::Erasing { checkpoint_needed };
                    if erased {
                        cx.notify();
                    }
                }
                _ => {
                    self.drag = PinDrag::Drawing {
                        start_px: (px_x, px_y),
                        points: vec![(px_x, px_y)],
                    };
                    self.update_draft((px_x, px_y), (px_x, px_y), &[(px_x, px_y)]);
                    cx.notify();
                }
            }
            return;
        }

        if ev.click_count >= 2 && self.double_click_closes {
            cx.stop_propagation();
            let id = self.item.id;
            self.coordinator.update(cx, |c, cx| c.close_pin(id, cx));
        } else if is_macos() {
            window.start_window_move();
        }
    }

    fn handle_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (sx, sy) = self.scale_xy();
        let cx_px = ev.position.x.as_f32() * sx;
        let cy_px = ev.position.y.as_f32() * sy;
        if matches!(self.drag, PinDrag::None) {
            let mut changed = false;
            let mut next_cursor = CursorStyle::Crosshair;
            if self.annot_mode && !self.item.annotations.is_empty() {
                if let Some(ah) =
                    self.item
                        .annotations
                        .hit_test_selected_handle(cx_px, cy_px, 10.0 * sx.max(1.0))
                {
                    next_cursor = match ah {
                        AnnotationHandle::NorthWest | AnnotationHandle::SouthEast => {
                            CursorStyle::ResizeUpLeftDownRight
                        }
                        AnnotationHandle::NorthEast | AnnotationHandle::SouthWest => {
                            CursorStyle::ResizeUpRightDownLeft
                        }
                        AnnotationHandle::Start | AnnotationHandle::End => {
                            CursorStyle::PointingHand
                        }
                    };
                } else {
                    let next_hover = self
                        .item
                        .annotations
                        .hit_test_topmost(cx_px, cy_px, 8.0 * sx);
                    if next_hover.is_some() && self.active_tool == AnnotationTool::Select {
                        next_cursor = CursorStyle::OpenHand;
                    }
                    if next_hover != self.hovered_ann_id {
                        self.hovered_ann_id = next_hover;
                        self.last_wheel_checkpoint_id = None;
                        changed = true;
                    }
                }
            } else if self.hovered_ann_id.is_some() {
                self.hovered_ann_id = None;
                self.last_wheel_checkpoint_id = None;
                changed = true;
            }
            if next_cursor != self.hover_cursor {
                self.hover_cursor = next_cursor;
                changed = true;
            }
            if changed {
                cx.notify();
            }
            return;
        }
        match &mut self.drag {
            PinDrag::MovingAnnotation { last_px } => {
                let dx = cx_px - last_px.0;
                let dy = cy_px - last_px.1;
                *last_px = (cx_px, cy_px);
                self.hover_cursor = CursorStyle::ClosedHand;
                self.item.annotations.move_selected(dx, dy);
                cx.notify();
                return;
            }
            PinDrag::ResizingAnnotation { handle } => {
                let h = *handle;
                self.hover_cursor = match h {
                    AnnotationHandle::NorthWest | AnnotationHandle::SouthEast => {
                        CursorStyle::ResizeUpLeftDownRight
                    }
                    AnnotationHandle::NorthEast | AnnotationHandle::SouthWest => {
                        CursorStyle::ResizeUpRightDownLeft
                    }
                    AnnotationHandle::Start | AnnotationHandle::End => CursorStyle::ClosedHand,
                };
                self.item
                    .annotations
                    .resize_selected_handle(h, cx_px, cy_px);
                cx.notify();
                return;
            }
            PinDrag::Erasing { checkpoint_needed } => {
                let hit_radius = ((6.0 + self.active_stroke * 1.8) * sx).clamp(8.0, 64.0);
                if self
                    .item
                    .annotations
                    .erase_at(cx_px, cy_px, hit_radius, checkpoint_needed)
                {
                    cx.notify();
                }
                return;
            }
            _ => {}
        }
        let draft_update = if let PinDrag::Drawing { start_px, points } = &mut self.drag {
            let s = *start_px;
            points.push((cx_px, cy_px));
            Some((s, (cx_px, cy_px), points.clone()))
        } else {
            None
        };
        if let Some((s, cur, pts)) = draft_update {
            self.update_draft(s, cur, &pts);
            cx.notify();
        }
    }

    fn handle_mouse_up(
        &mut self,
        _ev: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match std::mem::replace(&mut self.drag, PinDrag::None) {
            PinDrag::Drawing { .. } => {
                if let Some(item) = self.draft_item.take() {
                    self.item
                        .annotations
                        .add_item(item.color, item.stroke_width, item.kind);
                    cx.notify();
                }
            }
            PinDrag::MovingAnnotation { .. }
            | PinDrag::ResizingAnnotation { .. }
            | PinDrag::Erasing { .. } => {
                cx.notify();
            }
            PinDrag::None => {}
        }
    }

    fn update_draft(&mut self, start: (f32, f32), cur: (f32, f32), pts: &[(f32, f32)]) {
        let (sx, _) = self.scale_xy();
        self.draft_item = build_draft_annotation_item(
            &mut self.item.annotations,
            DraftAnnotationParams {
                tool: self.active_tool,
                color: self.active_color,
                stroke: self.active_stroke,
                scale_px: sx,
                shape_filled: false,
                spotlight_ellipse: false,
                mosaic_brush_mode: false,
                magnifier_zoom: 2.0,
                start,
                cur,
                points: pts,
            },
        );
    }

    fn dismiss_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing_pin_text || self.pending_text_pos.is_some() {
            self.cancel_text_editing(window, cx);
        } else if self.show_menu {
            self.show_menu = false;
            cx.notify();
        } else if self.show_ocr_panel || self.ocr_loading {
            self.show_ocr_panel = false;
            self.ocr_loading = false;
            self.ocr_error = None;
            self.translation_state = InlineTranslationState::Idle;
            cx.notify();
        } else if self.annot_mode {
            self.annot_mode = false;
            self.hovered_ann_id = None;
            self.item.annotations.selected_id = None;
            cx.notify();
        } else {
            let id = self.item.id;
            self.coordinator.update(cx, |c, cx| c.close_pin(id, cx));
        }
    }

    fn handle_dismiss_action(
        &mut self,
        _: &DismissPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if (self.pending_text_pos.is_some() || self.editing_pin_text)
            && self.text_input.read(cx).is_composing_ime()
        {
            cx.propagate();
            return;
        }
        self.dismiss_step(window, cx);
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_text_pos.is_some() || self.editing_pin_text {
            return;
        }
        let key = ev.keystroke.key.to_ascii_lowercase();
        let ctrl_or_cmd = ev.keystroke.modifiers.control || ev.keystroke.modifiers.platform;
        match key.as_str() {
            "escape" => {
                cx.stop_propagation();
                self.dismiss_step(window, cx);
            }
            "c" if ctrl_or_cmd && !ev.keystroke.modifiers.shift => {
                cx.stop_propagation();
                self.copy_pin_content(cx);
            }
            "c" if ev.keystroke.modifiers.shift => {
                cx.stop_propagation();
                if let Some(ocr) = &self.item.ocr_result
                    && !ocr.is_empty()
                {
                    let txt = ocr.full_text.clone();
                    self.coordinator.update(cx, |c, cx| {
                        c.copy_raw_text(txt, TextKey::ToastOcrCopied, cx);
                    });
                } else {
                    self.trigger_ocr(false, cx);
                }
            }
            "z" if ctrl_or_cmd && self.annot_mode => {
                cx.stop_propagation();
                if ev.keystroke.modifiers.shift {
                    self.item.annotations.redo();
                } else {
                    self.item.annotations.undo();
                }
                cx.notify();
            }
            "y" if ctrl_or_cmd && self.annot_mode => {
                cx.stop_propagation();
                self.item.annotations.redo();
                cx.notify();
            }
            "delete" | "backspace" if self.annot_mode => {
                if self.item.annotations.delete_selected() {
                    cx.stop_propagation();
                    cx.notify();
                }
            }
            "s" if ctrl_or_cmd => {
                cx.stop_propagation();
                if let Some(img) = self.export_image() {
                    self.coordinator.update(cx, |c, cx| {
                        c.handle_save_image(img, false, cx);
                    });
                }
            }
            "+" | "=" if !self.annot_mode => {
                cx.stop_propagation();
                self.adjust_zoom_factor(1.1, window, cx);
            }
            "-" | "_" if !self.annot_mode => {
                cx.stop_propagation();
                self.adjust_zoom_factor(1.0 / 1.1, window, cx);
            }
            "0" if !self.annot_mode => {
                cx.stop_propagation();
                self.reset_zoom(window, cx);
            }
            "[" => {
                cx.stop_propagation();
                self.adjust_opacity_delta(-0.10, window, cx);
            }
            "]" => {
                cx.stop_propagation();
                self.adjust_opacity_delta(0.10, window, cx);
            }
            _ => {}
        }
    }

    fn trigger_ocr(&mut self, translate: bool, cx: &mut Context<Self>) {
        if self.ocr_loading {
            return;
        }
        if translate
            && let Some(existing) = self.item.ocr_result.clone()
            && !existing.is_empty()
        {
            self.show_ocr_panel = true;
            self.ocr_error = None;
            self.start_inline_translation(existing.full_text, cx);
            return;
        }
        let Some(img) = self.export_image() else {
            return;
        };
        self.ocr_loading = true;
        self.ocr_error = None;
        self.ocr_copied_flash = false;
        self.show_ocr_panel = true;
        self.translation_state = InlineTranslationState::Idle;
        let weak_view = cx.entity().downgrade();
        let src_ref = self
            .item
            .source_entry_id
            .clone()
            .zip(self.item.source_entry_version);
        self.coordinator.update(cx, |c, cx| {
            c.run_ocr_async(
                img,
                src_ref,
                translate,
                move |res, cx| {
                    let _ = weak_view.update(cx, |v, cx| {
                        v.ocr_loading = false;
                        match res {
                            Ok(r) => {
                                let is_non_empty = !r.is_empty();
                                let full = r.full_text.clone();
                                v.item.ocr_result = Some(r);
                                v.ocr_error = None;
                                v.show_ocr_panel = true;
                                if translate && is_non_empty {
                                    v.start_inline_translation(full, cx);
                                }
                            }
                            Err(err_msg) => {
                                v.ocr_error = Some(err_msg);
                                v.show_ocr_panel = true;
                            }
                        }
                        cx.notify();
                    });
                },
                cx,
            );
        });
        cx.notify();
    }

    fn start_inline_translation(&mut self, text: String, cx: &mut Context<Self>) {
        let weak_view = cx.entity().downgrade();
        let initial = self.coordinator.update(cx, |c, cx| {
            c.start_translation_async(
                text,
                move |state, cx| {
                    let _ = weak_view.update(cx, |v, cx| {
                        v.translation_state = state;
                        cx.notify();
                    });
                },
                cx,
            )
        });
        self.translation_state = initial;
        cx.notify();
    }
}

impl Drop for PinWindowView {
    fn drop(&mut self) {
        self.image_tex = None;
        self.mini_dock_glass.image = None;
        self.image_pixels = None;
        self.hud_task = None;
    }
}

impl Focusable for PinWindowView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PinWindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = ThemeTokens::resolve(self.theme_mode, window.appearance());
        let locale = self.locale;
        let (sx, sy) = self.scale_xy();
        let inv_sx = 1.0 / sx.max(0.01);
        let inv_sy = 1.0 / sy.max(0.01);
        let is_image = matches!(self.item.content, PinContent::Image(_));
        let is_text_pin = matches!(self.item.content, PinContent::Text(_));
        let is_drawing = !matches!(self.drag, PinDrag::None);
        let needs_source_pixels = self.annot_mode
            || self
                .item
                .annotations
                .items
                .iter()
                .chain(self.draft_item.as_ref())
                .any(|it| {
                    matches!(
                        it.kind,
                        AnnotationKind::Mosaic { .. }
                            | AnnotationKind::MosaicStroke { .. }
                            | AnnotationKind::Blur { .. }
                    )
                });
        let pin_pixels = if is_image && needs_source_pixels {
            self.ensure_image_pixels()
        } else {
            None
        };
        let can_drag = !self.annot_mode
            && !self.show_menu
            && !self.show_ocr_panel
            && self.pending_text_pos.is_none()
            && !self.editing_pin_text;

        let base_root = div()
            .id(("pin-root", self.item.id.0 as usize))
            .relative()
            .size_full()
            .opacity(self.item.opacity)
            .rounded(px(8.0))
            .overflow_hidden()
            .border_1()
            .border_color(if self.annot_mode || self.editing_pin_text {
                theme.accent
            } else {
                rgba(0xFFFFFF44).into()
            });
        let mut root = if can_drag {
            attach_window_drag(base_root)
        } else {
            base_root
        }
        .when(self.annot_mode, |el| el.cursor(self.hover_cursor))
        .track_focus(&self.focus_handle)
        .on_action(cx.listener(Self::handle_dismiss_action))
        .on_scroll(cx.listener(Self::handle_scroll))
        .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
        .on_mouse_down(MouseButton::Right, cx.listener(Self::handle_mouse_down))
        .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_move(cx.listener(Self::handle_mouse_move))
        .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_mouse_up))
        .on_key_down(cx.listener(Self::handle_key_down));

        match &self.item.content {
            PinContent::Image(_) => {
                if let Some(tex) = self.image_tex.clone() {
                    root = root.child(
                        div()
                            .size_full()
                            .bg(rgb(0x000000))
                            .child(img(tex).size_full().object_fit(ObjectFit::Fill)),
                    );
                }
                let ann_items = self.item.annotations.items.clone();
                let draft_clone = self.draft_item.clone();
                let sel_id = self.item.annotations.selected_id;
                let hov_id = self.hovered_ann_id;
                let pin_pixels_for_canvas = pin_pixels.clone();
                let view_weak_drag = cx.entity().downgrade();
                root = root.child(
                    canvas(
                        |_, _, _| (),
                        move |_, _, window, _| {
                            paint_annotation_items(
                                window,
                                AnnotationPaintSpec {
                                    items: &ann_items,
                                    draft: draft_clone.as_ref(),
                                    selected_id: sel_id,
                                    hovered_id: hov_id,
                                    viewport: AnnotationViewport {
                                        origin_x: 0.0,
                                        origin_y: 0.0,
                                        scale_x: inv_sx,
                                        scale_y: inv_sy,
                                        source_origin_x: 0.0,
                                        source_origin_y: 0.0,
                                        clip_bounds: None,
                                    },
                                    source_image: pin_pixels_for_canvas.as_deref(),
                                },
                            );
                            let weak_move = view_weak_drag.clone();
                            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                                if phase == DispatchPhase::Capture {
                                    let handled = weak_move
                                        .update(cx, |v, cx| {
                                            if !matches!(v.drag, PinDrag::None) {
                                                v.handle_mouse_move(ev, window, cx);
                                                true
                                            } else {
                                                false
                                            }
                                        })
                                        .unwrap_or(false);
                                    if handled {
                                        cx.stop_propagation();
                                    }
                                }
                            });
                            let weak_up = view_weak_drag.clone();
                            window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                                if phase == DispatchPhase::Capture && ev.button == MouseButton::Left
                                {
                                    let handled = weak_up
                                        .update(cx, |v, cx| {
                                            if !matches!(v.drag, PinDrag::None) {
                                                v.handle_mouse_up(ev, window, cx);
                                                true
                                            } else {
                                                false
                                            }
                                        })
                                        .unwrap_or(false);
                                    if handled {
                                        cx.stop_propagation();
                                    }
                                }
                            });
                        },
                    )
                    .absolute()
                    .size_full(),
                );
                for item in &self.item.annotations.items {
                    if self.editing_text_id == Some(item.id) {
                        continue;
                    }
                    if let AnnotationKind::Text {
                        x,
                        y,
                        text,
                        font_size,
                    } = &item.kind
                    {
                        root = root.child(
                            div()
                                .absolute()
                                .left(px(x * inv_sx))
                                .top(px(y * inv_sy))
                                .text_size(px((*font_size * inv_sx).max(11.0)))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(rgb(item.color.to_u32_rgb()))
                                .child(text.clone()),
                        );
                    } else if let AnnotationKind::Counter {
                        x,
                        y,
                        number,
                        radius,
                    } = &item.kind
                    {
                        let r = (*radius * inv_sx).max(10.0);
                        let ink = counter_text_color_for_fill(item.color);
                        root = root.child(
                            div()
                                .absolute()
                                .left(px(x * inv_sx - r))
                                .top(px(y * inv_sy - r))
                                .w(px(r * 2.0))
                                .h(px(r * 2.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px((r * 1.1).max(10.0)))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(ink)
                                .child(number.to_string()),
                        );
                    }
                }
            }
            PinContent::Text(txt) => {
                if self.editing_pin_text {
                    let weak_cancel = cx.entity().downgrade();
                    let weak_save = cx.entity().downgrade();
                    root = root.child(
                        div()
                            .size_full()
                            .bg(theme.solid_card_bg)
                            .p(px(12.0))
                            .flex()
                            .flex_col()
                            .justify_between()
                            .gap(px(8.0))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                div()
                                    .flex_1()
                                    .w_full()
                                    .px(px(6.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .border_1()
                                    .border_dashed()
                                    .border_color(theme.accent)
                                    .flex()
                                    .items_start()
                                    .child(self.text_input.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap(px(6.0))
                                    .child(subtle_button(
                                        "pin-edit-cancel",
                                        t(locale, TextKey::CaptureActionCancel),
                                        true,
                                        None,
                                        Some(theme.border),
                                        theme,
                                        move |window, cx| {
                                            let _ = weak_cancel.update(cx, |v, cx| {
                                                v.cancel_text_editing(window, cx);
                                            });
                                        },
                                    ))
                                    .child(solid_button(
                                        "pin-edit-save",
                                        t(locale, TextKey::CaptureActionSave),
                                        SolidButtonTone::Primary,
                                        true,
                                        None,
                                        theme,
                                        move |window, cx| {
                                            let _ = weak_save.update(cx, |v, cx| {
                                                let txt = v.text_input.read(cx).text().to_string();
                                                v.commit_text_annotation(txt, window, cx);
                                            });
                                        },
                                    )),
                            ),
                    );
                } else {
                    root = root.child(
                        div()
                            .id(("pin-text-scroll", self.item.id.0 as usize))
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .min_h_0()
                            .size_full()
                            .bg(theme.solid_card_bg)
                            .p(px(14.0))
                            .overflow_y_scroll()
                            .text_size(px(13.5))
                            .line_height(px(20.0))
                            .text_color(theme.text_primary)
                            .child(div().w_full().child(txt.clone())),
                    );
                }
            }
            PinContent::Color { hex, r, g, b } => {
                let rgb_u32 = ((*r as u32) << 16) | ((*g as u32) << 8) | (*b as u32);
                let luma = 0.2126 * (*r as f32) + 0.7152 * (*g as f32) + 0.0722 * (*b as f32);
                let is_light_swatch = luma > 165.0;
                let ink: Hsla = if is_light_swatch {
                    rgb(0x0F172A).into()
                } else {
                    rgb(0xFFFFFF).into()
                };
                let btn_bg: Hsla = if is_light_swatch {
                    rgba(0x0F172A1E).into()
                } else {
                    rgba(0xFFFFFF26).into()
                };
                let btn_hover: Hsla = if is_light_swatch {
                    rgba(0x0F172A33).into()
                } else {
                    rgba(0xFFFFFF3D).into()
                };
                let hex_copy = hex.clone();
                root = root.child(
                    div()
                        .size_full()
                        .bg(rgb(rgb_u32))
                        .p(px(14.0))
                        .flex()
                        .flex_col()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(18.0))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(ink)
                                .child(hex.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(ink)
                                        .child(format!("RGB({r}, {g}, {b})")),
                                )
                                .child(
                                    div()
                                        .id("pin-color-copy")
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(5.0))
                                        .bg(btn_bg)
                                        .hover(move |s| s.bg(btn_hover))
                                        .text_size(px(11.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(ink)
                                        .cursor_pointer()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |v, _, _, cx| {
                                            let h = hex_copy.clone();
                                            v.coordinator.update(cx, |c, cx| {
                                                c.copy_raw_text(h, TextKey::ToastCopiedOnly, cx);
                                            });
                                        }))
                                        .child(t(locale, TextKey::CaptureActionCopy)),
                                ),
                        ),
                );
            }
        }

        // Direct-on-canvas transparent IME TextInput with adaptive legibility halo
        if let Some((tx, ty)) = self.pending_text_pos {
            let win_w = self.item.bounds.size.width.max(120.0);
            let win_h = self.item.bounds.size.height.max(60.0);
            let live_font_sz = (self.active_font_size * inv_sx).clamp(11.0, 72.0);
            let live_text = self.text_input.read(cx).text().to_string();
            let est_chars_w: f32 = live_text
                .chars()
                .map(|c| if c.is_ascii() { 0.65 } else { 1.08 })
                .sum::<f32>()
                * live_font_sz;
            let raw_left = (tx * inv_sx - 5.0).clamp(4.0, (win_w - 110.0).max(4.0));
            let max_box_w = (win_w - raw_left - 6.0).max(100.0);
            let box_w = (est_chars_w + 42.0).clamp(110.0, max_box_w);
            let box_h = (live_font_sz * 1.4 + 6.0).max(26.0);
            let raw_top = (ty * inv_sy - 3.0).clamp(4.0, (win_h - box_h - 4.0).max(4.0));
            let text_hsla: Hsla = rgb(self.active_color.to_u32_rgb()).into();
            let (halo_bg, halo_border) = adaptive_inline_text_backdrop(text_hsla);

            root = root.child(
                div()
                    .absolute()
                    .left(px(raw_left))
                    .top(px(raw_top))
                    .w(px(box_w))
                    .h(px(box_h))
                    .px(px(4.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .bg(halo_bg)
                    .border_1()
                    .border_dashed()
                    .border_color(halo_border)
                    .flex()
                    .items_center()
                    .occlude()
                    .on_scroll(cx.listener(Self::handle_scroll))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .child(self.text_input.clone()),
            );
        }

        // Selected annotation corner / endpoint resize handles while annotating a pinned image
        if self.annot_mode && is_image {
            let win_w = self.item.bounds.size.width.max(60.0);
            let win_h = self.item.bounds.size.height.max(60.0);
            for (handle, hx_p, hy_p) in self.item.annotations.selected_handles() {
                let hx = hx_p * inv_sx;
                let hy = hy_p * inv_sy;
                if hx >= -10.0 && hx <= win_w + 10.0 && hy >= -10.0 && hy <= win_h + 10.0 {
                    let h_cur = match handle {
                        AnnotationHandle::NorthWest | AnnotationHandle::SouthEast => {
                            CursorStyle::ResizeUpLeftDownRight
                        }
                        AnnotationHandle::NorthEast | AnnotationHandle::SouthWest => {
                            CursorStyle::ResizeUpRightDownLeft
                        }
                        AnnotationHandle::Start | AnnotationHandle::End => {
                            CursorStyle::PointingHand
                        }
                    };
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(hx - 5.0))
                            .top(px(hy - 5.0))
                            .w(px(10.0))
                            .h(px(10.0))
                            .rounded_full()
                            .bg(rgb(0x06B6D4))
                            .border_2()
                            .border_color(rgb(0xFFFFFF))
                            .shadow(ThemeTokens::dark().control_lift_shadow())
                            .cursor(h_cur),
                    );
                }
            }
        }

        // Compact floating Liquid Glass mini toolbar + color strip while annotating a pinned image
        if self.annot_mode && is_image && !is_drawing {
            let win_w = self.item.bounds.size.width.max(120.0);
            let win_h = self.item.bounds.size.height.max(60.0);
            let pin_tools: &[AnnotationTool] = &[
                AnnotationTool::Select,
                AnnotationTool::Rect,
                AnnotationTool::Arrow,
                AnnotationTool::Brush,
                AnnotationTool::Text,
                AnnotationTool::Blur,
                AnnotationTool::Mosaic,
                AnnotationTool::SolidRedact,
                AnnotationTool::Counter,
                AnnotationTool::Eraser,
            ];
            let max_bar_w = (win_w - 16.0).max(200.0);
            let full_tools_w = pin_tools.len() as f32 * 26.0 + (pin_tools.len() - 1) as f32 * 2.0;
            let full_right_w = 38.0 + 4.0 + 26.0 + 3.0 + 26.0 + 4.0 + 26.0;
            let full_bar_w = 12.0 + full_tools_w + 8.0 + full_right_w + 4.0;
            let compact = (max_bar_w / full_bar_w).clamp(0.72, 1.0);
            let (btn_sz, tool_gap, right_gap, bar_px, show_badge) = if full_bar_w <= max_bar_w {
                (26.0f32, 2.0f32, 4.0f32, 6.0f32, true)
            } else {
                let sz = (26.0 * compact).floor().max(20.0);
                let show_b = max_bar_w >= 340.0;
                (sz, 1.0f32, 2.0f32, 4.0f32, show_b)
            };
            let tools_w = pin_tools.len() as f32 * btn_sz + (pin_tools.len() - 1) as f32 * tool_gap;
            let right_w = if show_badge {
                38.0 + right_gap + btn_sz * 3.0 + right_gap * 2.0
            } else {
                btn_sz * 3.0 + right_gap * 2.0
            };
            let bar_w = (bar_px * 2.0 + tools_w + 6.0 + right_w + 4.0).min(max_bar_w);
            let bar_h = 36.0f32;
            let bar_x = ((win_w - bar_w) * 0.5).max(8.0);
            let bar_y = (win_h - bar_h - 8.0).max(4.0);
            let os_dark = matches!(
                window.appearance(),
                gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
            );
            let (dock_glass_img, is_dark_dock) = if let Some(src_buf) = pin_pixels.as_deref() {
                resolve_dock_glass_surface(
                    &mut self.mini_dock_glass,
                    DockSurfaceRequest {
                        src_rgba: &src_buf.rgba,
                        src_w: src_buf.width,
                        src_h: src_buf.height,
                        image_rect: Rect::new(0.0, 0.0, win_w, win_h),
                        scale_x: sx,
                        scale_y: sy,
                        ui_rect: Rect::new(bar_x, bar_y, bar_w, bar_h),
                        corner_radius: bar_h * 0.5,
                        shadow_pad: PIN_DOCK_GLASS_PAD,
                        theme_mode: self.theme_mode,
                        os_dark,
                        glass: self.glass,
                        scene_rev: 0,
                    },
                    Some(window),
                    cx,
                )
            } else {
                (None, theme.is_dark)
            };

            let dock_theme = if is_dark_dock {
                ThemeTokens::dark()
            } else {
                ThemeTokens::light()
            };
            let dock_pal = GlassControlPalette::resolve(
                is_dark_dock,
                self.glass.engine != snipark_domain::GlassEngine::Solid,
            );
            let dock_ink = dock_pal.ink_primary;
            let dock_disabled_ink = dock_pal.ink_disabled;
            let dock_hover = dock_pal.hover_bg;
            let dock_active_bg = dock_pal.active_btn_bg;
            let done_bg: Hsla = if is_dark_dock {
                rgb(0xF8FAFC).into()
            } else {
                rgb(0x0F172A).into()
            };
            let done_ink: Hsla = if is_dark_dock {
                rgb(0x0F172A).into()
            } else {
                rgb(0xF8FAFC).into()
            };

            // Compact 6-swatch color strip floating cleanly above the mini-dock when room permits
            if bar_y >= 34.0 {
                let swatches = &DEFAULT_PALETTE[..DEFAULT_PALETTE.len().min(7)];
                let sw_w = swatches.len() as f32 * 22.0 + 14.0;
                let sw_x = ((win_w - sw_w) * 0.5).max(8.0);
                let sw_y = (bar_y - 30.0).max(4.0);
                let mut color_bar = div()
                    .id("pin-color-strip")
                    .absolute()
                    .left(px(sw_x))
                    .top(px(sw_y))
                    .h(px(24.0))
                    .px(px(7.0))
                    .rounded_full()
                    .bg(dock_theme.solid_card_bg)
                    .border_1()
                    .border_color(dock_theme.border)
                    .shadow(dock_pal.control_shadow.clone())
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .tooltip(move |_w, cx| {
                        simple_tooltip(t(locale, TextKey::PinColorPickerLabel), dock_theme, cx)
                    });
                for (ci, &col) in swatches.iter().enumerate() {
                    let selected = self.active_color == col;
                    color_bar = color_bar.child(
                        div()
                            .id(("pin-swatch", ci))
                            .size(px(14.0))
                            .rounded_full()
                            .bg(rgb(col.to_u32_rgb()))
                            .border_2()
                            .border_color(if selected {
                                dock_theme.accent
                            } else {
                                rgba(0xFFFFFF99).into()
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.active_color = col;
                                v.sync_inline_text_style(cx);
                                cx.notify();
                            })),
                    );
                }
                root = root.child(color_bar);
            }

            let size_badge =
                if self.active_tool == AnnotationTool::Text || self.pending_text_pos.is_some() {
                    format!("{}px", self.active_font_size.round() as u32)
                } else {
                    format!("{}px", self.active_stroke.round() as u32)
                };
            let can_undo = self.item.annotations.can_undo();
            let can_redo = self.item.annotations.can_redo();
            let undo_sc = if is_macos() { "Cmd+Z" } else { "Ctrl+Z" };
            let redo_sc = if is_macos() { "Cmd+Shift+Z" } else { "Ctrl+Y" };

            let mut bar = div()
                .id("pin-mini-dock")
                .absolute()
                .left(px(bar_x))
                .top(px(bar_y))
                .w(px(bar_w))
                .h(px(bar_h))
                .rounded_full()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_scroll(cx.listener(|v, ev: &ScrollEvent, _, cx| {
                    cx.stop_propagation();
                    let step = v.dock_wheel_acc.feed_delta(ev.delta);
                    if step == 0 {
                        return;
                    }
                    if v.active_tool == AnnotationTool::Text || v.pending_text_pos.is_some() {
                        v.active_font_size =
                            (v.active_font_size + step as f32 * 2.0).clamp(12.0, 96.0);
                        v.sync_inline_text_style(cx);
                    } else {
                        v.active_stroke = (v.active_stroke + step as f32).clamp(1.0, 24.0);
                    }
                    cx.notify();
                }));

            if let Some(glass_img) = dock_glass_img {
                bar = bar.child(
                    div()
                        .absolute()
                        .left(px(-PIN_DOCK_GLASS_PAD))
                        .top(px(-PIN_DOCK_GLASS_PAD))
                        .w(px(bar_w + PIN_DOCK_GLASS_PAD * 2.0))
                        .h(px(bar_h + PIN_DOCK_GLASS_PAD * 2.0))
                        .child(img(glass_img).size_full().object_fit(ObjectFit::Fill)),
                );
            } else {
                bar = bar
                    .bg(dock_theme.solid_card_bg)
                    .border_1()
                    .border_color(dock_theme.border)
                    .shadow(dock_theme.popover_shadow());
            }

            let mut row = div()
                .relative()
                .size_full()
                .px(px(bar_px))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(4.0));

            let mut tools_cluster = div().flex().items_center().gap(px(tool_gap));
            for &tool in pin_tools {
                let active = self.active_tool == tool;
                let tip_key = tool_label_key(tool);
                tools_cluster = tools_cluster.child(
                    div()
                        .id(("pin-tool", tool as u8 as usize))
                        .w(px(btn_sz))
                        .h(px(btn_sz))
                        .rounded_full()
                        .bg(if active {
                            dock_active_bg
                        } else {
                            gpui::transparent_black()
                        })
                        .hover(move |st| st.bg(if active { dock_active_bg } else { dock_hover }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .tooltip(move |_w, cx| simple_tooltip(t(locale, tip_key), dock_theme, cx))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.active_tool = tool;
                            cx.notify();
                        }))
                        .child(icon(tool_icon(tool), 13.0, dock_ink)),
                );
            }

            let mut right_cluster = div().flex().items_center().gap(px(right_gap));
            if show_badge {
                right_cluster = right_cluster.child(
                    div()
                        .id("pin-size-badge")
                        .w(px(38.0))
                        .h(px(22.0))
                        .rounded_full()
                        .bg(dock_pal.track_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(dock_ink)
                        .tooltip(move |_w, cx| {
                            simple_tooltip(
                                t(locale, TextKey::CaptureWheelSizeLabel),
                                dock_theme,
                                cx,
                            )
                        })
                        .child(size_badge),
                );
            }
            right_cluster = right_cluster
                .child(
                    div()
                        .id("pin-undo")
                        .w(px(btn_sz))
                        .h(px(btn_sz))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .tooltip(move |_w, cx| {
                            simple_tooltip_with_shortcut(
                                t(locale, TextKey::CaptureActionUndo),
                                undo_sc,
                                dock_theme,
                                cx,
                            )
                        })
                        .when(can_undo, |el| {
                            el.cursor_pointer()
                                .hover(move |st| st.bg(dock_hover))
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.item.annotations.undo();
                                    cx.notify();
                                }))
                        })
                        .child(icon(
                            Icon::Undo,
                            13.0,
                            if can_undo {
                                dock_ink
                            } else {
                                dock_disabled_ink
                            },
                        )),
                )
                .child(
                    div()
                        .id("pin-redo")
                        .w(px(btn_sz))
                        .h(px(btn_sz))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .tooltip(move |_w, cx| {
                            simple_tooltip_with_shortcut(
                                t(locale, TextKey::CaptureActionRedo),
                                redo_sc,
                                dock_theme,
                                cx,
                            )
                        })
                        .when(can_redo, |el| {
                            el.cursor_pointer()
                                .hover(move |st| st.bg(dock_hover))
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.item.annotations.redo();
                                    cx.notify();
                                }))
                        })
                        .child(icon(
                            Icon::Redo,
                            13.0,
                            if can_redo {
                                dock_ink
                            } else {
                                dock_disabled_ink
                            },
                        )),
                )
                .child(
                    div()
                        .id("pin-annot-done")
                        .w(px(btn_sz))
                        .h(px(btn_sz))
                        .rounded_full()
                        .bg(done_bg)
                        .hover(move |st| st.opacity(0.88))
                        .shadow(dock_pal.control_shadow.clone())
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .tooltip(move |_w, cx| {
                            simple_tooltip_with_shortcut(
                                t(locale, TextKey::CapturePinDone),
                                "Esc",
                                dock_theme,
                                cx,
                            )
                        })
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.annot_mode = false;
                            v.hovered_ann_id = None;
                            v.item.annotations.selected_id = None;
                            cx.notify();
                        }))
                        .child(icon(Icon::Check, 13.0, done_ink)),
                );

            row = row.child(tools_cluster).child(right_cluster);
            bar = bar.child(row);
            root = root.child(bar);
        }

        // Transient Zoom / Opacity HUD pill (top-center)
        if let Some(hud_text) = self.hud_toast.clone() {
            root = root.child(
                div()
                    .absolute()
                    .top(px(8.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded_full()
                            .bg(rgba(0x0F172AD8))
                            .border_1()
                            .border_color(rgba(0xFFFFFF2E))
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(0xF8FAFC))
                            .child(hud_text),
                    ),
            );
        }

        // Theme-aware inline OCR drawer on pinned image (Loading / Empty / Error + Retry / Result)
        if self.show_ocr_panel || self.ocr_loading {
            let ocr_text = self
                .item
                .ocr_result
                .as_ref()
                .filter(|r| !r.is_empty())
                .map(|r| r.full_text.clone());
            let has_text = ocr_text.is_some();
            let copy_t = ocr_text.clone().unwrap_or_default();
            let trans_t = ocr_text.clone().unwrap_or_default();
            let retry_t = ocr_text.clone().unwrap_or_default();
            let consent_t = ocr_text.clone().unwrap_or_default();
            let coord_copy = self.coordinator.clone();
            let coord_consent = self.coordinator.clone();
            let coord_settings = self.coordinator.clone();
            let view_retry = cx.entity().downgrade();
            let view_consent = cx.entity().downgrade();
            let weak_ocr_copy = cx.entity().downgrade();
            let weak_ocr_trans = cx.entity().downgrade();
            let weak_ocr_retry = cx.entity().downgrade();

            let mut drawer = div()
                .absolute()
                .inset_0()
                .bg(theme.solid_panel_bg.opacity(0.95))
                .p(px(10.0))
                .flex()
                .flex_col()
                .min_h_0()
                .gap(px(6.0))
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(div().flex().items_center().gap(px(5.0)).when(
                            has_text && !self.ocr_loading,
                            |el| {
                                el.child(solid_button(
                                    "pin-ocr-copy-all",
                                    t(
                                        locale,
                                        if self.ocr_copied_flash {
                                            TextKey::CaptureOcrCopied
                                        } else {
                                            TextKey::CaptureActionCopy
                                        },
                                    ),
                                    SolidButtonTone::Primary,
                                    true,
                                    Some(if self.ocr_copied_flash {
                                        Icon::Check
                                    } else {
                                        Icon::Copy
                                    }),
                                    theme,
                                    move |_w, cx| {
                                        let txt = copy_t.clone();
                                        let _ = weak_ocr_copy.update(cx, |v, cx| {
                                            v.ocr_copied_flash = true;
                                            v.coordinator.update(cx, |c, cx| {
                                                c.copy_raw_text(txt, TextKey::ToastOcrCopied, cx);
                                            });
                                            cx.notify();
                                        });
                                    },
                                ))
                                .child(subtle_button(
                                    "pin-ocr-translate",
                                    t(locale, TextKey::CaptureActionTranslate),
                                    true,
                                    Some(Icon::Languages),
                                    Some(theme.border),
                                    theme,
                                    move |_w, cx| {
                                        let txt = trans_t.clone();
                                        let _ = weak_ocr_trans.update(cx, |v, cx| {
                                            v.start_inline_translation(txt, cx);
                                        });
                                    },
                                ))
                            },
                        ))
                        .child(
                            div()
                                .id("pin-ocr-close")
                                .size(px(24.0))
                                .rounded(px(6.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.row_hover_bg))
                                .tooltip(move |_w, cx| {
                                    simple_tooltip_with_shortcut(
                                        t(locale, TextKey::CaptureActionCancel),
                                        "Esc",
                                        theme,
                                        cx,
                                    )
                                })
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.show_ocr_panel = false;
                                    v.ocr_loading = false;
                                    v.ocr_error = None;
                                    v.translation_state = InlineTranslationState::Idle;
                                    cx.notify();
                                }))
                                .child(icon(Icon::Close, 13.0, theme.text_secondary)),
                        ),
                );

            if self.ocr_loading {
                drawer = drawer.child(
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
                                .text_size(px(12.0))
                                .text_color(theme.text_secondary)
                                .child(t(locale, TextKey::CaptureOcrLoading)),
                        ),
                );
            } else if let Some(err_msg) = self.ocr_error.clone() {
                drawer = drawer.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.danger)
                                .child(err_msg),
                        )
                        .child(subtle_button(
                            "pin-ocr-retry",
                            t(locale, TextKey::CaptureOcrRetry),
                            true,
                            Some(Icon::Refresh),
                            Some(theme.border),
                            theme,
                            move |_w, cx| {
                                let _ = weak_ocr_retry.update(cx, |v, cx| v.trigger_ocr(false, cx));
                            },
                        )),
                );
            } else if let Some(full) = ocr_text {
                drawer = drawer.child(
                    div()
                        .id("pin-ocr-scroll")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_y_scroll()
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .text_color(theme.text_primary)
                        .child(div().w_full().child(full)),
                );
            } else {
                drawer = drawer.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.text_secondary)
                                .child(t(locale, TextKey::PinOcrEmpty)),
                        ),
                );
            }

            if has_text
                && let Some(card) = render_inline_translation_card(
                    &self.translation_state,
                    locale,
                    theme.is_dark,
                    "pin-tr",
                    InlineTranslationActions {
                        on_copy: Box::new(move |txt, cx| {
                            coord_copy.update(cx, |c, cx| {
                                c.copy_raw_text(txt, TextKey::ToastTranslationCopied, cx);
                            });
                        }),
                        on_retry: Box::new(move |cx| {
                            let txt = retry_t.clone();
                            let _ =
                                view_retry.update(cx, |v, cx| v.start_inline_translation(txt, cx));
                        }),
                        on_accept_consent: Box::new(move |cx| {
                            coord_consent.update(cx, |c, cx| c.accept_translation_consent(cx));
                            let txt = consent_t.clone();
                            let _ = view_consent
                                .update(cx, |v, cx| v.start_inline_translation(txt, cx));
                        }),
                        on_open_settings: Box::new(move |cx| {
                            coord_settings
                                .update(cx, |c, cx| c.open_settings_from_capture(false, cx));
                        }),
                    },
                )
            {
                drawer = drawer.child(card);
            }
            root = root.child(drawer);
        }

        // Pointer-clamped scrollable Light/Dark ContextMenu
        if self.show_menu {
            let win_w = self.item.bounds.size.width.max(120.0);
            let win_h = self.item.bounds.size.height.max(60.0);
            let menu_w = 204.0f32.min((win_w - 12.0).max(110.0));
            let menu_max_h = (win_h - 12.0).max(48.0);
            let menu_x = self
                .menu_anchor
                .0
                .clamp(6.0, (win_w - menu_w - 6.0).max(6.0));
            let menu_y = self
                .menu_anchor
                .1
                .clamp(6.0, (win_h - menu_max_h.min(260.0) - 6.0).max(6.0));

            let opacity_pct = (self.item.opacity * 100.0).round() as i32;
            let row = |id: &'static str, label: String, danger: bool| {
                div()
                    .id(id)
                    .flex_shrink_0()
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .hover(move |s| s.bg(theme.row_hover_bg))
                    .text_size(px(12.0))
                    .text_color(if danger {
                        theme.danger
                    } else {
                        theme.text_primary
                    })
                    .cursor_pointer()
                    .child(label)
            };

            let mut menu = div()
                .id("pin-context-menu")
                .absolute()
                .left(px(menu_x))
                .top(px(menu_y))
                .w(px(menu_w))
                .max_h(px(menu_max_h))
                .rounded(px(10.0))
                .bg(theme.solid_card_bg)
                .border_1()
                .border_color(theme.border)
                .shadow(theme.popover_shadow())
                .p(px(4.0))
                .flex()
                .flex_col()
                .min_h_0()
                .overflow_y_scroll()
                .gap(px(1.0))
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

            menu = menu.child(
                row("pm-copy", t(locale, TextKey::PinMenuCopy).into(), false).on_click(
                    cx.listener(|v, _, _, cx| {
                        v.show_menu = false;
                        v.copy_pin_content(cx);
                        cx.notify();
                    }),
                ),
            );

            if is_text_pin {
                menu = menu.child(
                    row(
                        "pm-edit-text",
                        t(locale, TextKey::PinMenuEditText).into(),
                        false,
                    )
                    .on_click(cx.listener(|v, _, window, cx| {
                        v.begin_edit_pin_text(window, cx);
                    })),
                );
            }

            if is_image {
                let annot_label_key = if self.annot_mode {
                    TextKey::PinMenuExitAnnotate
                } else {
                    TextKey::PinMenuAnnotate
                };
                menu = menu
                    .child(
                        row("pm-save", t(locale, TextKey::PinMenuSave).into(), false).on_click(
                            cx.listener(|v, _, _, cx| {
                                v.show_menu = false;
                                if let Some(img) = v.export_image() {
                                    v.coordinator.update(cx, |c, cx| {
                                        c.handle_save_image(img, false, cx);
                                    });
                                }
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        row("pm-annot", t(locale, annot_label_key).into(), false).on_click(
                            cx.listener(|v, _, _, cx| {
                                v.show_menu = false;
                                v.annot_mode = !v.annot_mode;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        row(
                            "pm-ocr",
                            t(
                                locale,
                                if self.ocr_loading {
                                    TextKey::CaptureOcrLoading
                                } else {
                                    TextKey::PinMenuOcr
                                },
                            )
                            .into(),
                            false,
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.show_menu = false;
                            v.trigger_ocr(false, cx);
                        })),
                    )
                    .child(
                        row(
                            "pm-trans",
                            t(locale, TextKey::PinMenuTranslate).into(),
                            false,
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.show_menu = false;
                            v.trigger_ocr(true, cx);
                        })),
                    );
            }

            menu = menu
                .child(
                    row(
                        "pm-opacity",
                        t_args(
                            locale,
                            TextKey::PinMenuOpacity,
                            &[("pct", &opacity_pct.to_string())],
                        ),
                        false,
                    )
                    .on_click(cx.listener(|v, _, window, cx| {
                        let next = match (v.item.opacity * 100.0).round() as i32 {
                            90..=100 => 0.75,
                            65..=89 => 0.5,
                            40..=64 => 0.3,
                            _ => 1.0,
                        };
                        v.item.opacity = next;
                        v.apply_pin_window_state(window);
                        let pct = (next * 100.0).round() as i32;
                        let msg = t_args(
                            v.locale,
                            TextKey::PinHudOpacity,
                            &[("pct", &pct.to_string())],
                        );
                        v.show_hud_pill(msg, cx);
                    })),
                )
                .child(
                    div()
                        .id("pm-through")
                        .flex_shrink_0()
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .hover(move |s| s.bg(theme.row_hover_bg))
                        .flex()
                        .flex_col()
                        .gap(px(1.5))
                        .cursor_pointer()
                        .on_click(cx.listener(|v, _, window, cx| {
                            v.show_menu = false;
                            v.item.click_through = true;
                            v.apply_pin_window_state(window);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.text_primary)
                                .child(t(locale, TextKey::PinMenuClickThrough)),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(theme.text_tertiary)
                                .child(t(locale, TextKey::PinMenuClickThroughHint)),
                        ),
                )
                .child(
                    row(
                        "pm-reset",
                        t(locale, TextKey::PinMenuResetZoom).into(),
                        false,
                    )
                    .on_click(cx.listener(|v, _, window, cx| {
                        v.show_menu = false;
                        v.reset_zoom(window, cx);
                    })),
                )
                .child(
                    row("pm-close", t(locale, TextKey::PinMenuClose).into(), true).on_click(
                        cx.listener(|v, _, _, cx| {
                            let id = v.item.id;
                            v.coordinator.update(cx, |c, cx| c.close_pin(id, cx));
                        }),
                    ),
                )
                .child(
                    row(
                        "pm-close-all",
                        t(locale, TextKey::PinMenuCloseAll).into(),
                        true,
                    )
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.coordinator.update(cx, |c, cx| c.close_all_pins(cx));
                    })),
                );
            root = root.child(menu);
        }

        root
    }
}
