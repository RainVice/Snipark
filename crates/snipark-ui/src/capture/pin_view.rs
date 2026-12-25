use gpui::{
    App, Context, CursorStyle, DispatchPhase, Entity, FocusHandle, Focusable, Hsla, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, Render, RenderImage,
    ScrollDelta, ScrollEvent, Subscription, Window, WindowControlArea, canvas, div, img,
    prelude::*, px, rgb, rgba,
};
use raw_window_handle::HasWindowHandle;
use snipark_capture::{
    AnnotationHandle, AnnotationId, AnnotationItem, AnnotationKind, AnnotationTool,
    DEFAULT_PALETTE, PinContent, PinItemState, PixelBuffer, RgbaColor, flatten_annotations,
};
use snipark_domain::{GlassEngine, GlassSettings, Rect, ResolvedLocale, ThemeMode};
use snipark_i18n::{TextKey, t, t_args};
use snipark_platform::configure_pin_window;
use std::sync::Arc;

use crate::capture::controller::CaptureCoordinator;
use crate::capture::overlay_view::{
    AnnotationViewport, blur_radius_for_stroke, mosaic_block_size_for_stroke,
    paint_annotation_items,
};
use crate::shared::config_store::DismissPanel;
use crate::shared::event_wake::{bgra_to_render_image, drop_render_image, replace_render_image};
use crate::shared::glass_controls::GlassControlPalette;
use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::synthesize_dock_glass_surface;
use crate::shared::text_input::TextInput;
use crate::shared::theme::ThemeTokens;
use crate::shared::translation::{
    InlineTranslationActions, InlineTranslationState, render_inline_translation_card,
};

const PIN_DOCK_GLASS_PAD: f32 = 12.0;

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
/// wheel zoom, Shift+wheel opacity, click-through (restorable from tray), inline annotation editing,
/// editable text pins, and local OCR text extraction (`G05`, `G06`, `G07`).
pub struct PinWindowView {
    coordinator: Entity<CaptureCoordinator>,
    item: PinItemState,
    locale: ResolvedLocale,
    theme_mode: ThemeMode,
    glass: GlassSettings,
    double_click_closes: bool,

    image_tex: Option<Arc<RenderImage>>,
    image_pixels: Option<Arc<PixelBuffer>>,
    mini_dock_glass: Option<Arc<RenderImage>>,
    mini_dock_key: Option<(i32, i32, bool, GlassSettings)>,
    focus_handle: FocusHandle,
    show_menu: bool,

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

    ocr_loading: bool,
    show_ocr_panel: bool,
    translation_state: InlineTranslationState,
    _subs: Vec<Subscription>,
}

impl PinWindowView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        coordinator: Entity<CaptureCoordinator>,
        item: PinItemState,
        locale: ResolvedLocale,
        theme_mode: ThemeMode,
        glass: GlassSettings,
        double_click_closes: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let image_tex = match &item.content {
            PinContent::Image(buf) => bgra_to_render_image(buf.width, buf.height, buf.to_bgra8()),
            _ => None,
        };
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
                    v.pending_text_pos = None;
                    v.editing_text_id = None;
                    v.editing_pin_text = false;
                    v.focus_handle.focus(win, cx);
                    cx.notify();
                });
            });
        });
        let text_sub = cx.observe(&text_input, |_, _, cx| cx.notify());

        Self {
            coordinator,
            item,
            locale,
            theme_mode,
            glass,
            double_click_closes,
            image_tex,
            image_pixels: None,
            mini_dock_glass: None,
            mini_dock_key: None,
            focus_handle: cx.focus_handle(),
            show_menu: false,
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
            ocr_loading: false,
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
        self.mini_dock_key = None;
        cx.notify();
    }

    pub fn release_gpu_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        drop_render_image(&mut self.image_tex, Some(window), cx);
        drop_render_image(&mut self.mini_dock_glass, Some(window), cx);
        self.mini_dock_key = None;
        self.image_pixels = None;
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
        let inv_sx = 1.0 / sx.max(0.01);
        let fs = (self.active_font_size * inv_sx).clamp(11.0, 72.0);
        let col: Hsla = rgb(self.active_color.to_u32_rgb()).into();
        self.text_input.update(cx, |ti, cx| {
            ti.set_custom_style(Some(fs), Some(col), false, cx);
        });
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
        } else if let Some(edit_id) = self.editing_text_id.take() {
            self.pending_text_pos = None;
            self.item.annotations.update_text_item(
                edit_id,
                text,
                self.active_color,
                self.active_font_size,
            );
        } else if let Some((px_x, px_y)) = self.pending_text_pos.take()
            && !text.trim().is_empty()
        {
            self.item.annotations.add_item(
                self.active_color,
                self.active_stroke,
                AnnotationKind::Text {
                    x: px_x,
                    y: px_y,
                    text: text.trim().to_string(),
                    font_size: self.active_font_size.clamp(12.0, 96.0),
                },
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
        if let Ok(raw) = HasWindowHandle::window_handle(window) {
            configure_pin_window(raw.as_raw(), self.item.opacity, self.item.click_through);
        }
    }

    fn handle_scroll(&mut self, ev: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let dy = match ev.delta {
            ScrollDelta::Lines(p) => p.y,
            ScrollDelta::Pixels(p) => p.y.as_f32() / 24.0,
        };
        if dy.abs() < 0.01 {
            return;
        }
        let step = if dy > 0.0 { 1 } else { -1 };
        if ev.modifiers.shift {
            self.item
                .adjust_opacity(if dy > 0.0 { 0.08 } else { -0.08 });
            self.apply_pin_window_state(window);
        } else if self.pending_text_pos.is_some() {
            self.active_font_size = (self.active_font_size + step as f32 * 2.0).clamp(12.0, 96.0);
            self.sync_inline_text_style(cx);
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
        } else if !self.editing_pin_text {
            let factor = if dy > 0.0 { 1.1 } else { 1.0 / 1.1 };
            self.item.zoom_by(factor);
            window.resize(gpui::size(
                px(self.item.bounds.size.width),
                px(self.item.bounds.size.height),
            ));
            window.bounds_changed(cx);
        }
        cx.notify();
    }

    fn handle_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        if ev.button == MouseButton::Right {
            // Stop propagation so Win32 `WM_NCRBUTTONDOWN` on `HTCAPTION` never opens the system menu.
            cx.stop_propagation();
            if self.pending_text_pos.is_some() || self.editing_pin_text {
                let existing = self.text_input.read(cx).text().to_string();
                self.commit_text_annotation(existing, window, cx);
                return;
            }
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

            // Double-click any existing Text annotation while annotating to re-edit in place!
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

            // 1. Selected annotation resize handle always takes priority!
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
            // Stop propagation so Win32 `WM_NCLBUTTONDBLCLK` on `HTCAPTION` never maximizes the pin.
            cx.stop_propagation();
            let id = self.item.id;
            self.coordinator.update(cx, |c, cx| c.close_pin(id, cx));
        } else {
            // On Windows, leaving propagation open lets GPUI fall through to `DefWindowProcW(HTCAPTION)`
            // for native smooth dragging (`WindowControlArea::Drag`). On macOS, invoke AppKit window drag.
            #[cfg(target_os = "macos")]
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
        let kind = match self.active_tool {
            AnnotationTool::Rect => AnnotationKind::Rect {
                x0: start.0,
                y0: start.1,
                x1: cur.0,
                y1: cur.1,
                filled: false,
            },
            AnnotationTool::Ellipse => AnnotationKind::Ellipse {
                x0: start.0,
                y0: start.1,
                x1: cur.0,
                y1: cur.1,
                filled: false,
            },
            AnnotationTool::Arrow => AnnotationKind::Arrow {
                x0: start.0,
                y0: start.1,
                x1: cur.0,
                y1: cur.1,
            },
            AnnotationTool::Line => AnnotationKind::Line {
                x0: start.0,
                y0: start.1,
                x1: cur.0,
                y1: cur.1,
            },
            AnnotationTool::Brush => AnnotationKind::Brush {
                points: pts.to_vec(),
            },
            AnnotationTool::Highlighter => AnnotationKind::Highlighter {
                points: pts.to_vec(),
            },
            AnnotationTool::Blur => AnnotationKind::Blur {
                x0: start.0,
                y0: start.1,
                x1: cur.0,
                y1: cur.1,
                radius: blur_radius_for_stroke(self.active_stroke, sx),
            },
            AnnotationTool::Mosaic => AnnotationKind::Mosaic {
                x0: start.0,
                y0: start.1,
                x1: cur.0,
                y1: cur.1,
                block_size: mosaic_block_size_for_stroke(self.active_stroke, sx),
            },
            AnnotationTool::SolidRedact => AnnotationKind::SolidRedact {
                x0: start.0,
                y0: start.1,
                x1: cur.0,
                y1: cur.1,
            },
            _ => return,
        };
        self.draft_item = Some(AnnotationItem {
            id: self.item.annotations.allocate_id(),
            color: self.active_color,
            stroke_width: self.active_stroke * sx.max(1.0),
            kind,
        });
    }

    fn dismiss_step(&mut self, cx: &mut Context<Self>) {
        if self.editing_pin_text {
            self.editing_pin_text = false;
            cx.notify();
        } else if self.pending_text_pos.is_some() {
            self.pending_text_pos = None;
            self.editing_text_id = None;
            cx.notify();
        } else if self.show_menu {
            self.show_menu = false;
            cx.notify();
        } else if self.show_ocr_panel {
            self.show_ocr_panel = false;
            self.translation_state = InlineTranslationState::Idle;
            cx.notify();
        } else if self.annot_mode {
            self.annot_mode = false;
            cx.notify();
        } else {
            let id = self.item.id;
            self.coordinator.update(cx, |c, cx| c.close_pin(id, cx));
        }
    }

    fn handle_dismiss_action(
        &mut self,
        _: &DismissPanel,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_step(cx);
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_text_pos.is_some() || self.editing_pin_text {
            return;
        }
        let key = ev.keystroke.key.to_ascii_lowercase();
        let ctrl_or_cmd = ev.keystroke.modifiers.control || ev.keystroke.modifiers.platform;
        match key.as_str() {
            "escape" => {
                self.dismiss_step(cx);
            }
            "c" if ev.keystroke.modifiers.shift => {
                if let Some(ocr) = &self.item.ocr_result {
                    let txt = ocr.full_text.clone();
                    self.coordinator.update(cx, |c, cx| {
                        c.copy_raw_text(txt, TextKey::ToastOcrCopied, cx);
                    });
                } else {
                    self.trigger_ocr(false, cx);
                }
            }
            "z" if ctrl_or_cmd && self.annot_mode => {
                if ev.keystroke.modifiers.shift {
                    self.item.annotations.redo();
                } else {
                    self.item.annotations.undo();
                }
                cx.notify();
            }
            "s" if ctrl_or_cmd => {
                if let Some(img) = self.export_image() {
                    self.coordinator.update(cx, |c, cx| {
                        c.handle_save_image(img, false, cx);
                    });
                }
            }
            _ => {}
        }
    }

    fn trigger_ocr(&mut self, translate: bool, cx: &mut Context<Self>) {
        if translate && let Some(existing) = self.item.ocr_result.clone() {
            self.show_ocr_panel = true;
            self.start_inline_translation(existing.full_text, cx);
            return;
        }
        let Some(img) = self.export_image() else {
            return;
        };
        self.ocr_loading = true;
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
                        if let Some(r) = res {
                            let full = r.full_text.clone();
                            v.item.ocr_result = Some(r);
                            v.show_ocr_panel = true;
                            if translate {
                                v.start_inline_translation(full, cx);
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
        self.mini_dock_glass = None;
        self.image_pixels = None;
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

        let mut root = div()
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
            })
            .when(can_drag, |el| {
                el.window_control_area(WindowControlArea::Drag)
            })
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
                                &ann_items,
                                draft_clone.as_ref(),
                                sel_id,
                                hov_id,
                                AnnotationViewport {
                                    origin_x: 0.0,
                                    origin_y: 0.0,
                                    scale_x: inv_sx,
                                    scale_y: inv_sy,
                                    source_origin_x: 0.0,
                                    source_origin_y: 0.0,
                                    clip_bounds: None,
                                },
                                pin_pixels_for_canvas.as_deref(),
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
                                .text_color(rgb(0xFFFFFF))
                                .child(number.to_string()),
                        );
                    }
                }
            }
            PinContent::Text(txt) => {
                if self.editing_pin_text {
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
                                    .child(
                                        div()
                                            .id("pin-edit-cancel")
                                            .px(px(8.0))
                                            .py(px(3.0))
                                            .rounded(px(5.0))
                                            .bg(theme.chip_bg)
                                            .text_size(px(11.0))
                                            .text_color(theme.text_secondary)
                                            .cursor_pointer()
                                            .on_click(cx.listener(|v, _, window, cx| {
                                                v.editing_pin_text = false;
                                                v.focus_handle.focus(window, cx);
                                                cx.notify();
                                            }))
                                            .child(t(self.locale, TextKey::CaptureActionCancel)),
                                    )
                                    .child(
                                        div()
                                            .id("pin-edit-save")
                                            .px(px(9.0))
                                            .py(px(3.0))
                                            .rounded(px(5.0))
                                            .bg(theme.accent)
                                            .text_size(px(11.0))
                                            .text_color(theme.text_on_accent)
                                            .cursor_pointer()
                                            .on_click(cx.listener(|v, _, window, cx| {
                                                let txt = v.text_input.read(cx).text().to_string();
                                                v.commit_text_annotation(txt, window, cx);
                                            }))
                                            .child(t(self.locale, TextKey::CaptureActionSave)),
                                    ),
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
                let luma = 0.299 * (*r as f32) + 0.587 * (*g as f32) + 0.114 * (*b as f32);
                let ink = if luma > 165.0 {
                    rgb(0x111827)
                } else {
                    rgb(0xFFFFFF)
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
                                        .bg(rgba(0x00000033))
                                        .text_size(px(11.0))
                                        .text_color(rgb(0xFFFFFF))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |v, _, _, cx| {
                                            let h = hex_copy.clone();
                                            v.coordinator.update(cx, |c, cx| {
                                                c.copy_raw_text(h, TextKey::ToastCopiedOnly, cx);
                                            });
                                        }))
                                        .child(t(self.locale, TextKey::CaptureActionCopy)),
                                ),
                        ),
                );
            }
        }

        // Direct-on-canvas transparent IME TextInput for pin image annotation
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
                    .bg(rgba(0x0B0F1733))
                    .border_1()
                    .border_dashed()
                    .border_color(rgba(0x38BDF8DD))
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

        // Compact floating Liquid Glass mini toolbar while annotating a pinned image
        // (shared Settings GlassControlPalette, ZERO hard dividers, ZERO right-end clipping)
        if self.annot_mode && is_image && !is_drawing {
            let win_w = self.item.bounds.size.width.max(120.0);
            let win_h = self.item.bounds.size.height.max(60.0);
            let pin_tools: &[(AnnotationTool, Icon)] = &[
                (AnnotationTool::Select, Icon::MousePointer),
                (AnnotationTool::Rect, Icon::Square),
                (AnnotationTool::Arrow, Icon::ArrowUpRight),
                (AnnotationTool::Brush, Icon::Pencil),
                (AnnotationTool::Text, Icon::TypeTool),
                (AnnotationTool::Blur, Icon::Droplet),
                (AnnotationTool::Mosaic, Icon::GridMosaic),
                (AnnotationTool::SolidRedact, Icon::SquareSolid),
                (AnnotationTool::Counter, Icon::Hash),
                (AnnotationTool::Eraser, Icon::Eraser),
            ];
            let max_bar_w = (win_w - 16.0).max(200.0);
            let full_tools_w = pin_tools.len() as f32 * 26.0 + (pin_tools.len() - 1) as f32 * 2.0;
            let full_right_w = 38.0 + 4.0 + 26.0 + 4.0 + 26.0;
            let full_bar_w = 12.0 + full_tools_w + 8.0 + full_right_w + 4.0;
            let compact = (max_bar_w / full_bar_w).clamp(0.72, 1.0);
            let (btn_sz, tool_gap, right_gap, bar_px, show_badge) = if full_bar_w <= max_bar_w {
                (26.0f32, 2.0f32, 4.0f32, 6.0f32, true)
            } else {
                let sz = (26.0 * compact).floor().max(20.0);
                let show_b = max_bar_w >= 310.0;
                (sz, 1.0f32, 2.0f32, 4.0f32, show_b)
            };
            let tools_w = pin_tools.len() as f32 * btn_sz + (pin_tools.len() - 1) as f32 * tool_gap;
            let right_w = if show_badge {
                38.0 + right_gap + btn_sz + right_gap + btn_sz
            } else {
                btn_sz + right_gap + btn_sz
            };
            let bar_w = (bar_px * 2.0 + tools_w + 6.0 + right_w + 4.0).min(max_bar_w);
            let bar_h = 36.0f32;
            let bar_x = ((win_w - bar_w) * 0.5).max(8.0);
            let bar_y = (win_h - bar_h - 8.0).max(4.0);
            let is_dark_dock = theme.is_dark;
            let glass = self.glass.clamped();
            let dock_key = (
                bar_w.round() as i32,
                bar_y.round() as i32,
                is_dark_dock,
                glass,
            );
            if glass.engine == GlassEngine::Solid {
                if self.mini_dock_glass.is_some() {
                    drop_render_image(&mut self.mini_dock_glass, Some(window), cx);
                    self.mini_dock_key = None;
                }
            } else if (self.mini_dock_key != Some(dock_key) || self.mini_dock_glass.is_none())
                && let Some(src_buf) = pin_pixels.as_deref()
            {
                let region_px = Rect::new(
                    (bar_x - PIN_DOCK_GLASS_PAD) * sx,
                    (bar_y - PIN_DOCK_GLASS_PAD) * sy,
                    (bar_w + PIN_DOCK_GLASS_PAD * 2.0) * sx,
                    (bar_h + PIN_DOCK_GLASS_PAD * 2.0) * sy,
                );
                let next_img = synthesize_dock_glass_surface(
                    &src_buf.rgba,
                    src_buf.width,
                    src_buf.height,
                    region_px,
                    bar_w,
                    bar_h,
                    bar_h * 0.5,
                    PIN_DOCK_GLASS_PAD,
                    is_dark_dock,
                    &glass,
                )
                .map(|(img_arc, _)| img_arc);
                replace_render_image(&mut self.mini_dock_glass, next_img, Some(window), cx);
                self.mini_dock_key = self.mini_dock_glass.is_some().then_some(dock_key);
            }

            let dock_pal =
                GlassControlPalette::resolve(is_dark_dock, glass.engine != GlassEngine::Solid);
            let dock_ink = dock_pal.ink_primary;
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

            let size_badge =
                if self.active_tool == AnnotationTool::Text || self.pending_text_pos.is_some() {
                    format!("{}px", self.active_font_size.round() as u32)
                } else {
                    format!("{}px", self.active_stroke.round() as u32)
                };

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
                    let dy = match ev.delta {
                        ScrollDelta::Lines(p) => p.y,
                        ScrollDelta::Pixels(p) => p.y.as_f32() / 24.0,
                    };
                    if dy.abs() < 0.01 {
                        return;
                    }
                    let step = if dy > 0.0 { 1.0 } else { -1.0 };
                    if v.active_tool == AnnotationTool::Text || v.pending_text_pos.is_some() {
                        v.active_font_size = (v.active_font_size + step * 2.0).clamp(12.0, 96.0);
                        v.sync_inline_text_style(cx);
                    } else {
                        v.active_stroke = (v.active_stroke + step).clamp(1.0, 24.0);
                    }
                    cx.notify();
                }));

            if let Some(glass_img) = self.mini_dock_glass.clone() {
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
                    .bg(theme.solid_card_bg)
                    .border_1()
                    .border_color(theme.border)
                    .shadow(theme.popover_shadow());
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
            for &(tool, ic) in pin_tools {
                let active = self.active_tool == tool;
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
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.active_tool = tool;
                            cx.notify();
                        }))
                        .child(icon(ic, 13.0, dock_ink)),
                );
            }

            let mut right_cluster = div().flex().items_center().gap(px(right_gap));
            if show_badge {
                right_cluster = right_cluster.child(
                    div()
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
                        .hover(move |st| st.bg(dock_hover))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.item.annotations.undo();
                            cx.notify();
                        }))
                        .child(icon(Icon::Undo, 13.0, dock_ink)),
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

        // Inline OCR drawer on pinned image
        if self.show_ocr_panel
            && let Some(ocr) = &self.item.ocr_result
        {
            let full = ocr.full_text.clone();
            let copy_t = full.clone();
            let trans_t = full.clone();
            let retry_t = full.clone();
            let consent_t = full.clone();
            let coord_copy = self.coordinator.clone();
            let coord_consent = self.coordinator.clone();
            let coord_settings = self.coordinator.clone();
            let view_retry = cx.entity().downgrade();
            let view_consent = cx.entity().downgrade();

            let mut drawer = div()
                .absolute()
                .inset_0()
                .bg(rgba(0x111827EE))
                .p(px(10.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .id("pin-ocr-copy-all")
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(5.0))
                                        .bg(rgb(0x2563EB))
                                        .text_size(px(11.0))
                                        .text_color(rgb(0xFFFFFF))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |v, _, _, cx| {
                                            let txt = copy_t.clone();
                                            v.coordinator.update(cx, |c, cx| {
                                                c.copy_raw_text(txt, TextKey::ToastOcrCopied, cx);
                                            });
                                        }))
                                        .child(t(self.locale, TextKey::CaptureActionCopy)),
                                )
                                .child(
                                    div()
                                        .id("pin-ocr-translate")
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(5.0))
                                        .bg(rgba(0xFFFFFF22))
                                        .text_size(px(11.0))
                                        .text_color(rgb(0xF9FAFB))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |v, _, _, cx| {
                                            v.start_inline_translation(trans_t.clone(), cx);
                                        }))
                                        .child(t(self.locale, TextKey::CaptureActionTranslate)),
                                ),
                        )
                        .child(
                            div()
                                .id("pin-ocr-close")
                                .cursor_pointer()
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.show_ocr_panel = false;
                                    v.translation_state = InlineTranslationState::Idle;
                                    cx.notify();
                                }))
                                .child(icon(Icon::Close, 13.0, rgb(0xE5E7EB).into())),
                        ),
                )
                .child(
                    div()
                        .id("pin-ocr-scroll")
                        .flex_1()
                        .overflow_y_scroll()
                        .text_size(px(12.0))
                        .text_color(rgb(0xF9FAFB))
                        .child(full),
                );

            if let Some(card) = render_inline_translation_card(
                &self.translation_state,
                self.locale,
                true,
                "pin-tr",
                InlineTranslationActions {
                    on_copy: Box::new(move |txt, cx| {
                        coord_copy.update(cx, |c, cx| {
                            c.copy_raw_text(txt, TextKey::ToastTranslationCopied, cx);
                        });
                    }),
                    on_retry: Box::new(move |cx| {
                        let txt = retry_t.clone();
                        let _ = view_retry.update(cx, |v, cx| v.start_inline_translation(txt, cx));
                    }),
                    on_accept_consent: Box::new(move |cx| {
                        coord_consent.update(cx, |c, cx| c.accept_translation_consent(cx));
                        let txt = consent_t.clone();
                        let _ =
                            view_consent.update(cx, |v, cx| v.start_inline_translation(txt, cx));
                    }),
                    on_open_settings: Box::new(move |cx| {
                        coord_settings.update(cx, |c, cx| c.open_settings_from_capture(false, cx));
                    }),
                },
            ) {
                drawer = drawer.child(card);
            }
            root = root.child(drawer);
        }

        // Right-click context menu
        if self.show_menu {
            let opacity_pct = (self.item.opacity * 100.0).round() as i32;
            let row = |id: &'static str, label: String, danger: bool| {
                div()
                    .id(id)
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(5.0))
                    .hover(|s| s.bg(rgba(0xFFFFFF1F)))
                    .text_size(px(12.0))
                    .text_color(if danger { rgb(0xF87171) } else { rgb(0xF3F4F6) })
                    .cursor_pointer()
                    .child(label)
            };

            let mut menu = div()
                .absolute()
                .right(px(6.0))
                .top(px(6.0))
                .w(px(196.0))
                .rounded(px(9.0))
                .bg(rgba(0x181E2AF2))
                .border_1()
                .border_color(rgba(0xFFFFFF24))
                .p(px(4.0))
                .flex()
                .flex_col()
                .gap(px(1.0))
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

            menu = menu.child(
                row(
                    "pm-copy",
                    t(self.locale, TextKey::PinMenuCopy).into(),
                    false,
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    v.show_menu = false;
                    match &v.item.content {
                        PinContent::Image(_) => {
                            if let Some(img) = v.export_image() {
                                v.coordinator
                                    .update(cx, |c, cx| c.copy_raw_png_direct(img, cx));
                            }
                        }
                        PinContent::Text(txt) => {
                            let t_copy = txt.clone();
                            v.coordinator.update(cx, |c, cx| {
                                c.copy_raw_text(t_copy, TextKey::ToastCopiedOnly, cx);
                            });
                        }
                        PinContent::Color { hex, .. } => {
                            let h = hex.clone();
                            v.coordinator.update(cx, |c, cx| {
                                c.copy_raw_text(h, TextKey::ToastCopiedOnly, cx);
                            });
                        }
                    }
                    cx.notify();
                })),
            );

            if is_text_pin {
                menu = menu.child(
                    row(
                        "pm-edit-text",
                        t(self.locale, TextKey::PinMenuEditText).into(),
                        false,
                    )
                    .on_click(cx.listener(|v, _, window, cx| {
                        v.begin_edit_pin_text(window, cx);
                    })),
                );
            }

            if is_image {
                menu = menu
                    .child(
                        row(
                            "pm-save",
                            t(self.locale, TextKey::PinMenuSave).into(),
                            false,
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.show_menu = false;
                            if let Some(img) = v.export_image() {
                                v.coordinator.update(cx, |c, cx| {
                                    c.handle_save_image(img, false, cx);
                                });
                            }
                            cx.notify();
                        })),
                    )
                    .child(
                        row(
                            "pm-annot",
                            t(self.locale, TextKey::PinMenuAnnotate).into(),
                            false,
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.show_menu = false;
                            v.annot_mode = !v.annot_mode;
                            cx.notify();
                        })),
                    )
                    .child(
                        row(
                            "pm-ocr",
                            t(
                                self.locale,
                                if self.ocr_loading {
                                    TextKey::CaptureActionOcr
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
                            t(self.locale, TextKey::PinMenuTranslate).into(),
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
                            self.locale,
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
                        cx.notify();
                    })),
                )
                .child(
                    row(
                        "pm-through",
                        t(self.locale, TextKey::PinMenuClickThrough).into(),
                        false,
                    )
                    .on_click(cx.listener(|v, _, window, cx| {
                        v.show_menu = false;
                        v.item.click_through = true;
                        v.apply_pin_window_state(window);
                        cx.notify();
                    })),
                )
                .child(
                    row(
                        "pm-reset",
                        t(self.locale, TextKey::PinMenuResetZoom).into(),
                        false,
                    )
                    .on_click(cx.listener(|v, _, window, cx| {
                        v.show_menu = false;
                        v.item.reset_zoom();
                        window.resize(gpui::size(
                            px(v.item.bounds.size.width),
                            px(v.item.bounds.size.height),
                        ));
                        window.bounds_changed(cx);
                        cx.notify();
                    })),
                )
                .child(
                    row(
                        "pm-close",
                        t(self.locale, TextKey::PinMenuClose).into(),
                        true,
                    )
                    .on_click(cx.listener(|v, _, _, cx| {
                        let id = v.item.id;
                        v.coordinator.update(cx, |c, cx| c.close_pin(id, cx));
                    })),
                )
                .child(
                    row(
                        "pm-close-all",
                        t(self.locale, TextKey::PinMenuCloseAll).into(),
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
