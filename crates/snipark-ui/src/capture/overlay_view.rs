use std::sync::Arc;

use gpui::{
    App, Bounds, Context, CursorStyle, DispatchPhase, Entity, FocusHandle, Focusable, Hsla,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    PathBuilder, Pixels, Point as GpuiPoint, Render, RenderImage, ScrollDelta, ScrollEvent,
    Subscription, Window, canvas, div, img, point, prelude::*, px, rgb, rgba,
};
use snipark_capture::{
    AnnotationDocument, AnnotationItem, AnnotationKind, AnnotationTool, DEFAULT_PALETTE,
    DisplaySnapshot, OcrResult, PixelBuffer, PixelRect, RgbaColor, SelectionState, WindowSnapRect,
    compute_mosaic_blocks, extract_magnifier_patch, flatten_annotations, hit_test_window_stack,
};
use snipark_domain::{CaptureSettings, EntryId, Point, Rect, ResolvedLocale, ThemeMode};
use snipark_i18n::{TextKey, t};

use crate::capture::controller::CaptureCoordinator;
use crate::shared::config_store::DismissPanel;
use crate::shared::event_wake::{bgra_to_render_image, drop_render_image};
use crate::shared::icons::{Icon, icon};
use crate::shared::text_input::TextInput;
use crate::shared::theme::ThemeTokens;
use crate::shared::translation::{
    InlineTranslationActions, InlineTranslationState, render_inline_translation_card,
};

const HANDLE_HIT_RADIUS: f32 = 9.0;
const HANDLE_VISUAL_SIZE: f32 = 8.0;
const STROKE_WIDTH_PRESETS: [f32; 3] = [2.0, 4.0, 7.0];

pub fn mosaic_block_size_for_stroke(stroke: f32, scale_x: f32) -> u32 {
    let logical_block = if stroke <= 2.5 {
        10.0
    } else if stroke <= 5.0 {
        16.0
    } else {
        24.0
    };
    (logical_block * scale_x.max(1.0)).round().clamp(8.0, 64.0) as u32
}

#[derive(Debug, Clone)]
enum OverlayDrag {
    None,
    Selection,
    Drawing {
        start_px: (f32, f32),
        points: Vec<(f32, f32)>,
    },
    MovingAnnotation {
        last_px: (f32, f32),
    },
}

struct CaptureTooltip(&'static str);

impl Render for CaptureTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .bg(rgba(0x111827EE))
            .border_1()
            .border_color(rgba(0xFFFFFF22))
            .text_size(px(11.0))
            .text_color(rgb(0xF9FAFB))
            .child(self.0)
    }
}

/// Origin and pixel-to-UI scale transform for `paint_annotation_items`.
#[derive(Debug, Clone, Copy)]
pub struct AnnotationViewport {
    pub origin_x: f32,
    pub origin_y: f32,
    pub scale_x: f32,
    pub scale_y: f32,
}

/// Shared vector preview renderer reused identically by Screenshot Overlay and Pin Window inline annotation.
/// When `source_image` is provided, `AnnotationKind::Mosaic` renders real pixel-averaged tiles directly
/// from the underlying screenshot/pin image matching `flatten_annotations` 1:1.
pub fn paint_annotation_items(
    window: &mut Window,
    items: &[AnnotationItem],
    draft: Option<&AnnotationItem>,
    selected_id: Option<snipark_capture::AnnotationId>,
    viewport: AnnotationViewport,
    source_image: Option<&PixelBuffer>,
) {
    let AnnotationViewport {
        origin_x,
        origin_y,
        scale_x,
        scale_y,
    } = viewport;
    let to_ui = |ix: f32, iy: f32| -> GpuiPoint<Pixels> {
        point(px(origin_x + ix * scale_x), px(origin_y + iy * scale_y))
    };

    for (idx, item) in items.iter().chain(draft).enumerate() {
        let is_draft = idx >= items.len();
        let col: Hsla = rgba((item.color.to_u32_rgb() << 8) | u32::from(item.color.a)).into();
        let sw = (item.stroke_width * scale_x.min(scale_y)).max(1.2);

        match &item.kind {
            AnnotationKind::Rect {
                x0,
                y0,
                x1,
                y1,
                filled,
            } => {
                let lx = origin_x + x0.min(*x1) * scale_x;
                let ty = origin_y + y0.min(*y1) * scale_y;
                let w = ((x1 - x0).abs() * scale_x).max(1.0);
                let h = ((y1 - y0).abs() * scale_y).max(1.0);
                let bounds = Bounds::new(point(px(lx), px(ty)), gpui::size(px(w), px(h)));
                if *filled {
                    window.paint_quad(gpui::fill(bounds, col));
                } else {
                    window.paint_quad(gpui::quad(
                        bounds,
                        px(2.0),
                        gpui::transparent_black(),
                        gpui::Edges::all(px(sw)),
                        col,
                        gpui::BorderStyle::Solid,
                    ));
                }
            }
            AnnotationKind::Ellipse {
                x0,
                y0,
                x1,
                y1,
                filled,
            } => {
                let cx = origin_x + (*x0 + *x1) * 0.5 * scale_x;
                let cy = origin_y + (*y0 + *y1) * 0.5 * scale_y;
                let rx = ((x1 - x0).abs() * 0.5 * scale_x).max(1.0);
                let ry = ((y1 - y0).abs() * 0.5 * scale_y).max(1.0);
                let mut builder = if *filled {
                    PathBuilder::fill()
                } else {
                    PathBuilder::stroke(px(sw))
                };
                let steps = 40;
                for i in 0..=steps {
                    let ang = (i as f32 / steps as f32) * std::f32::consts::TAU;
                    let p = point(px(cx + rx * ang.cos()), px(cy + ry * ang.sin()));
                    if i == 0 {
                        builder.move_to(p);
                    } else {
                        builder.line_to(p);
                    }
                }
                builder.close();
                if let Ok(path) = builder.build() {
                    window.paint_path(path, col);
                }
            }
            AnnotationKind::Line { x0, y0, x1, y1 } => {
                let mut b = PathBuilder::stroke(px(sw));
                b.move_to(to_ui(*x0, *y0));
                b.line_to(to_ui(*x1, *y1));
                if let Ok(path) = b.build() {
                    window.paint_path(path, col);
                }
            }
            AnnotationKind::Arrow { x0, y0, x1, y1 } => {
                let p0 = to_ui(*x0, *y0);
                let p1 = to_ui(*x1, *y1);
                let dx = p1.x.as_f32() - p0.x.as_f32();
                let dy = p1.y.as_f32() - p0.y.as_f32();
                let len = (dx * dx + dy * dy).sqrt().max(1.0);
                let ux = dx / len;
                let uy = dy / len;
                let head_len = (sw * 4.5).clamp(11.0, 30.0).min(len * 0.65);
                let half_w = head_len * 0.58;
                let shaft_end = point(
                    px(p1.x.as_f32() - ux * head_len * 0.72),
                    px(p1.y.as_f32() - uy * head_len * 0.72),
                );
                let mut shaft = PathBuilder::stroke(px(sw));
                shaft.move_to(p0);
                shaft.line_to(shaft_end);
                if let Ok(path) = shaft.build() {
                    window.paint_path(path, col);
                }
                let mut head = PathBuilder::fill();
                head.move_to(p1);
                head.line_to(point(
                    px(p1.x.as_f32() - ux * head_len - uy * half_w),
                    px(p1.y.as_f32() - uy * head_len + ux * half_w),
                ));
                head.line_to(point(
                    px(p1.x.as_f32() - ux * head_len + uy * half_w),
                    px(p1.y.as_f32() - uy * head_len - ux * half_w),
                ));
                head.close();
                if let Ok(path) = head.build() {
                    window.paint_path(path, col);
                }
            }
            AnnotationKind::Brush { points } => {
                if points.len() >= 2 {
                    let mut b = PathBuilder::stroke(px(sw));
                    for (i, &(px_x, px_y)) in points.iter().enumerate() {
                        if i == 0 {
                            b.move_to(to_ui(px_x, px_y));
                        } else {
                            b.line_to(to_ui(px_x, px_y));
                        }
                    }
                    if let Ok(path) = b.build() {
                        window.paint_path(path, col);
                    }
                }
            }
            AnnotationKind::Highlighter { points } => {
                if points.len() >= 2 {
                    let hi: Hsla = rgba((item.color.to_u32_rgb() << 8) | 0x5C).into();
                    let mut b = PathBuilder::stroke(px((sw * 3.5).max(11.0)));
                    for (i, &(px_x, px_y)) in points.iter().enumerate() {
                        if i == 0 {
                            b.move_to(to_ui(px_x, px_y));
                        } else {
                            b.line_to(to_ui(px_x, px_y));
                        }
                    }
                    if let Ok(path) = b.build() {
                        window.paint_path(path, hi);
                    }
                }
            }
            AnnotationKind::Mosaic {
                x0,
                y0,
                x1,
                y1,
                block_size,
            } => {
                if let Some(src) = source_image {
                    let blocks =
                        compute_mosaic_blocks(src, *x0, *y0, *x1, *y1, *block_size, Some(2400));
                    let mut min_x = f32::MAX;
                    let mut min_y = f32::MAX;
                    let mut max_x = f32::MIN;
                    let mut max_y = f32::MIN;
                    for b in &blocks {
                        let bx = origin_x + b.x as f32 * scale_x;
                        let by = origin_y + b.y as f32 * scale_y;
                        let bw = (b.width as f32 * scale_x).max(1.0);
                        let bh = (b.height as f32 * scale_y).max(1.0);
                        min_x = min_x.min(bx);
                        min_y = min_y.min(by);
                        max_x = max_x.max(bx + bw);
                        max_y = max_y.max(by + bh);
                        // Slight +0.5px overlap prevents subpixel hairlines between tiles at 125%/150% DPI.
                        let cb = Bounds::new(
                            point(px(bx), px(by)),
                            gpui::size(px(bw + 0.5), px(bh + 0.5)),
                        );
                        window.paint_quad(gpui::fill(cb, rgb(b.color.to_u32_rgb())));
                    }
                    if is_draft && max_x > min_x && max_y > min_y {
                        let outline = Bounds::new(
                            point(px(min_x), px(min_y)),
                            gpui::size(px(max_x - min_x), px(max_y - min_y)),
                        );
                        window.paint_quad(gpui::quad(
                            outline,
                            px(1.0),
                            gpui::transparent_black(),
                            gpui::Edges::all(px(1.2)),
                            rgba(0x38BDF8DD),
                            gpui::BorderStyle::Dashed,
                        ));
                    }
                } else {
                    let lx = origin_x + x0.min(*x1) * scale_x;
                    let ty = origin_y + y0.min(*y1) * scale_y;
                    let w = ((x1 - x0).abs() * scale_x).max(10.0);
                    let h = ((y1 - y0).abs() * scale_y).max(10.0);
                    let cell = (*block_size as f32 * scale_x).clamp(8.0, 22.0);
                    let cols = (w / cell).ceil() as usize;
                    let rows = (h / cell).ceil() as usize;
                    for r in 0..rows.min(48) {
                        for c in 0..cols.min(48) {
                            let tone = if (r + c) % 2 == 0 {
                                rgba(0x9CA3AFCC)
                            } else {
                                rgba(0x4B5563CC)
                            };
                            let cb = Bounds::new(
                                point(px(lx + c as f32 * cell), px(ty + r as f32 * cell)),
                                gpui::size(
                                    px(cell.min(lx + w - (lx + c as f32 * cell))),
                                    px(cell.min(ty + h - (ty + r as f32 * cell))),
                                ),
                            );
                            window.paint_quad(gpui::fill(cb, tone));
                        }
                    }
                }
            }
            AnnotationKind::SolidRedact { x0, y0, x1, y1 } => {
                let lx = origin_x + x0.min(*x1) * scale_x;
                let ty = origin_y + y0.min(*y1) * scale_y;
                let w = ((x1 - x0).abs() * scale_x).max(2.0);
                let h = ((y1 - y0).abs() * scale_y).max(2.0);
                let opaque: Hsla = rgb(item.color.to_u32_rgb()).into();
                window.paint_quad(gpui::fill(
                    Bounds::new(point(px(lx), px(ty)), gpui::size(px(w), px(h))),
                    opaque,
                ));
            }
            AnnotationKind::Counter { x, y, radius, .. } => {
                let r = (*radius * scale_x.min(scale_y)).max(10.0);
                let p = to_ui(*x, *y);
                let outer = Bounds::new(
                    point(px(p.x.as_f32() - r - 1.5), px(p.y.as_f32() - r - 1.5)),
                    gpui::size(px((r + 1.5) * 2.0), px((r + 1.5) * 2.0)),
                );
                let inner = Bounds::new(
                    point(px(p.x.as_f32() - r), px(p.y.as_f32() - r)),
                    gpui::size(px(r * 2.0), px(r * 2.0)),
                );
                window.paint_quad(gpui::quad(
                    outer,
                    px(r + 1.5),
                    rgb(0xFFFFFF),
                    gpui::Edges::all(px(0.0)),
                    gpui::transparent_black(),
                    gpui::BorderStyle::Solid,
                ));
                window.paint_quad(gpui::quad(
                    inner,
                    px(r),
                    col,
                    gpui::Edges::all(px(0.0)),
                    gpui::transparent_black(),
                    gpui::BorderStyle::Solid,
                ));
            }
            AnnotationKind::Text { .. } => {
                // Text items are also rendered sharply via positioned GPUI div overlays for full CJK support.
            }
        }

        if selected_id == Some(item.id) {
            let (bx0, by0, bx1, by1) = item.bounding_box();
            let sb = Bounds::new(
                point(px(origin_x + bx0 * scale_x), px(origin_y + by0 * scale_y)),
                gpui::size(
                    px(((bx1 - bx0) * scale_x).max(6.0)),
                    px(((by1 - by0) * scale_y).max(6.0)),
                ),
            );
            window.paint_quad(gpui::quad(
                sb,
                px(3.0),
                gpui::transparent_black(),
                gpui::Edges::all(px(1.5)),
                rgba(0x3B82F6EE),
                gpui::BorderStyle::Dashed,
            ));
        }
    }
}

/// Per-monitor borderless fullscreen screenshot & annotation overlay (`G01–G04`, `G06`, `G08`, `D09`).
pub struct CaptureOverlayView {
    coordinator: Entity<CaptureCoordinator>,
    display_logical_bounds: Rect,
    display_physical_bounds: PixelRect,
    display_scale_factor: f32,
    display_image: Arc<PixelBuffer>,
    /// Displayed image bounds inside this window (`(0, 0, win_w, win_h)` for fullscreen capture;
    /// centered uniform-aspect canvas in `editor_only` mode so tall stitched images never distort).
    image_rect: Rect,
    snap_windows: Arc<Vec<WindowSnapRect>>,
    settings: CaptureSettings,
    locale: ResolvedLocale,
    theme_mode: ThemeMode,
    editor_only: bool,
    source_entry_ref: Option<(EntryId, u64)>,

    bg_image: Option<Arc<RenderImage>>,
    focus_handle: FocusHandle,
    selection: SelectionState,
    cursor_local: Point,

    // Hierarchical UI element snapping stack (`[deepest element .. enclosing window]`)
    hover_snap_stack: Vec<Rect>,
    hover_snap_level: usize,

    // Annotation state (stored strictly in original image pixel coords!)
    annot_mode: bool,
    active_tool: AnnotationTool,
    active_color: RgbaColor,
    active_stroke: f32,
    annotations: AnnotationDocument,
    drag: OverlayDrag,
    draft_item: Option<AnnotationItem>,

    // Inline IME text annotation input
    text_input: Entity<TextInput>,
    pending_text_pos: Option<(f32, f32)>,

    // Inline OCR & translation overlay
    ocr_result: Option<OcrResult>,
    ocr_loading: bool,
    translation_state: InlineTranslationState,

    // Zero-GPU-churn pixel magnifier cache (painted directly with canvas quads!)
    magnifier_patch: Option<PixelBuffer>,
    magnifier_last_px: Option<(i32, i32)>,
    magnifier_hex: String,
    magnifier_rgb: String,

    _subs: Vec<Subscription>,
}

impl CaptureOverlayView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        coordinator: Entity<CaptureCoordinator>,
        display: DisplaySnapshot,
        image_rect: Rect,
        snap_windows: Arc<Vec<WindowSnapRect>>,
        settings: CaptureSettings,
        locale: ResolvedLocale,
        theme_mode: ThemeMode,
        initial_tool: AnnotationTool,
        initial_color: RgbaColor,
        initial_stroke: f32,
        editor_only: bool,
        source_entry_ref: Option<(EntryId, u64)>,
        cx: &mut Context<Self>,
    ) -> Self {
        let DisplaySnapshot {
            logical_bounds: display_logical_bounds,
            physical_bounds: display_physical_bounds,
            scale_factor: display_scale_factor,
            image,
            ..
        } = display;
        let bg_image = bgra_to_render_image(image.width, image.height, image.to_bgra8());
        let display_image = Arc::new(image);
        let mut selection = SelectionState::new(image_rect.size.width, image_rect.size.height);
        if editor_only {
            selection.select_full_display();
        }
        let text_input = cx.new(|cx| {
            let mut ti = TextInput::new(
                t(locale, TextKey::CaptureTextPlaceholder),
                false,
                theme_mode,
                cx,
            );
            ti.set_frameless(false);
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
                    v.focus_handle.focus(win, cx);
                    cx.notify();
                });
            });
        });

        let mut view = Self {
            coordinator,
            display_logical_bounds,
            display_physical_bounds,
            display_scale_factor,
            display_image,
            image_rect,
            snap_windows,
            settings,
            locale,
            theme_mode,
            editor_only,
            source_entry_ref,
            bg_image,
            focus_handle: cx.focus_handle(),
            selection,
            cursor_local: Point {
                x: image_rect.left(),
                y: image_rect.top(),
            },
            hover_snap_stack: Vec::new(),
            hover_snap_level: 0,
            annot_mode: editor_only,
            active_tool: initial_tool,
            active_color: initial_color,
            active_stroke: initial_stroke,
            annotations: AnnotationDocument::new(),
            drag: OverlayDrag::None,
            draft_item: None,
            text_input,
            pending_text_pos: None,
            ocr_result: None,
            ocr_loading: false,
            translation_state: InlineTranslationState::Idle,
            magnifier_patch: None,
            magnifier_last_px: None,
            magnifier_hex: "#000000".into(),
            magnifier_rgb: "0, 0, 0".into(),
            _subs: Vec::new(),
        };
        view.update_magnifier_at(image_rect.left(), image_rect.top());
        view
    }

    pub fn release_gpu_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        drop_render_image(&mut self.bg_image, Some(window), cx);
    }

    fn scale_xy(&self) -> (f32, f32) {
        let sx = self.display_image.width as f32 / self.image_rect.size.width.max(1.0);
        let sy = self.display_image.height as f32 / self.image_rect.size.height.max(1.0);
        (sx, sy)
    }

    /// Converts window-local point into image-canvas-local point (`0..image_rect.size`).
    fn to_canvas_point(&self, pt: Point) -> Point {
        Point {
            x: (pt.x - self.image_rect.left()).clamp(0.0, self.image_rect.size.width),
            y: (pt.y - self.image_rect.top()).clamp(0.0, self.image_rect.size.height),
        }
    }

    fn active_pixel_rect(&self) -> Option<PixelRect> {
        self.selection.to_pixel_rect(
            self.display_scale_factor,
            self.display_image.width,
            self.display_image.height,
        )
    }

    fn build_exported_image(&self) -> Option<PixelBuffer> {
        let pr = self.active_pixel_rect()?;
        let cropped = self.display_image.crop(pr).ok()?;
        if self.annotations.is_empty() {
            return Some(cropped);
        }
        // Shift annotation coords (stored in full-image pixel space) into crop-local pixel space.
        let mut local_doc = self.annotations.clone();
        for item in &mut local_doc.items {
            item.translate(-(pr.x as f32), -(pr.y as f32));
        }
        Some(flatten_annotations(&cropped, &local_doc, None))
    }

    fn update_magnifier_at(&mut self, win_x: f32, win_y: f32) -> bool {
        if !self.settings.show_magnifier || self.editor_only {
            return false;
        }
        let (sx, sy) = self.scale_xy();
        let cx_pt = self.to_canvas_point(Point { x: win_x, y: win_y });
        let px_x = (cx_pt.x * sx).round() as i32;
        let px_y = (cx_pt.y * sy).round() as i32;
        if self.magnifier_last_px == Some((px_x, px_y)) {
            return false;
        }
        self.magnifier_last_px = Some((px_x, px_y));
        let (patch, center) = extract_magnifier_patch(&self.display_image, px_x, px_y, 7);
        self.magnifier_hex = center.to_hex();
        self.magnifier_rgb = format!("{}, {}, {}", center.r, center.g, center.b);
        self.magnifier_patch = Some(patch);
        true
    }

    fn cycle_hover_snap_level(&mut self, delta: isize) -> bool {
        if self.annot_mode || self.selection.rect.is_some() || self.hover_snap_stack.len() <= 1 {
            return false;
        }
        let len = self.hover_snap_stack.len() as isize;
        let next = (self.hover_snap_level as isize + delta).clamp(0, len - 1) as usize;
        if next != self.hover_snap_level {
            self.hover_snap_level = next;
            self.selection.hover_snap = self.hover_snap_stack.get(next).copied();
            return true;
        }
        false
    }

    fn commit_text_annotation(
        &mut self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((px_x, px_y)) = self.pending_text_pos.take()
            && !text.trim().is_empty()
        {
            self.annotations.add_item(
                self.active_color,
                self.active_stroke,
                AnnotationKind::Text {
                    x: px_x,
                    y: px_y,
                    text: text.trim().to_string(),
                    font_size: (self.active_stroke * 5.0 + 14.0).clamp(16.0, 40.0),
                },
            );
        }
        // Defer clear so callers invoked from TextInput callbacks can never double-lease TextInput.
        let ti = self.text_input.clone();
        window.defer(cx, move |window, cx| {
            ti.update(cx, |ti, cx| ti.clear(window, cx));
        });
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn handle_scroll(&mut self, ev: &ScrollEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.editor_only || self.annot_mode || self.selection.rect.is_some() {
            return;
        }
        let dy = match ev.delta {
            ScrollDelta::Lines(p) => p.y,
            ScrollDelta::Pixels(p) => p.y.as_f32() / 24.0,
        };
        if dy.abs() < 0.01 {
            return;
        }
        // Wheel up widens snap target (`element -> container -> window`); wheel down narrows back.
        let step = if dy > 0.0 { 1 } else { -1 };
        if self.cycle_hover_snap_level(step) {
            cx.notify();
        }
    }

    fn handle_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        let pt = Point {
            x: ev.position.x.as_f32(),
            y: ev.position.y.as_f32(),
        };
        self.cursor_local = pt;
        let canvas_pt = self.to_canvas_point(pt);

        // Double-click inside selection copies immediately like PixPin.
        if ev.click_count >= 2
            && ev.button == MouseButton::Left
            && !self.annot_mode
            && let Some(sel) = self.selection.rect
            && sel.contains_point(canvas_pt)
            && let Some(exported) = self.build_exported_image()
        {
            let coord = self.coordinator.clone();
            coord.update(cx, |c, cx| c.handle_copy_image(exported, true, cx));
            return;
        }

        if ev.button == MouseButton::Right {
            let coord = self.coordinator.clone();
            coord.update(cx, |c, cx| c.close_all_overlays(cx));
            return;
        }

        if ev.button != MouseButton::Left {
            return;
        }

        // Clicking outside an open inline text box commits any typed text before placing/drawing next.
        if self.pending_text_pos.is_some() {
            let existing = self.text_input.read(cx).text().to_string();
            self.commit_text_annotation(existing, window, cx);
            if self.active_tool == AnnotationTool::Text {
                return;
            }
        }

        if self.annot_mode {
            let (sx, sy) = self.scale_xy();
            let px_x = canvas_pt.x * sx;
            let px_y = canvas_pt.y * sy;
            match self.active_tool {
                AnnotationTool::Select => {
                    if self.annotations.select_at(px_x, px_y, 8.0 * sx).is_some() {
                        self.annotations.checkpoint();
                        self.drag = OverlayDrag::MovingAnnotation {
                            last_px: (px_x, px_y),
                        };
                    }
                    cx.notify();
                }
                AnnotationTool::Counter => {
                    let num = self.annotations.next_counter_value();
                    self.annotations.add_item(
                        self.active_color,
                        self.active_stroke,
                        AnnotationKind::Counter {
                            x: px_x,
                            y: px_y,
                            number: num,
                            radius: (13.0 * sx).max(12.0),
                        },
                    );
                    cx.notify();
                }
                AnnotationTool::Text => {
                    self.pending_text_pos = Some((px_x, px_y));
                    self.text_input.update(cx, |ti, cx| {
                        ti.clear(window, cx);
                        ti.focus_handle(cx).focus(window, cx);
                    });
                    cx.notify();
                }
                _ => {
                    self.drag = OverlayDrag::Drawing {
                        start_px: (px_x, px_y),
                        points: vec![(px_x, px_y)],
                    };
                    self.update_draft_item((px_x, px_y), (px_x, px_y), &[(px_x, px_y)]);
                    cx.notify();
                }
            }
            return;
        }

        self.selection
            .begin_new_or_adjust(canvas_pt, HANDLE_HIT_RADIUS);
        self.drag = OverlayDrag::Selection;
        cx.notify();
    }

    fn handle_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pt = Point {
            x: ev.position.x.as_f32(),
            y: ev.position.y.as_f32(),
        };
        self.cursor_local = pt;
        let canvas_pt = self.to_canvas_point(pt);

        struct DraftUpdate {
            start: (f32, f32),
            cur: (f32, f32),
            points: Vec<(f32, f32)>,
        }
        let (sx, sy) = self.scale_xy();
        let mut draft_update: Option<DraftUpdate> = None;

        match &mut self.drag {
            OverlayDrag::None => {
                let mut changed = false;
                if !self.editor_only && !self.annot_mode && self.selection.rect.is_none() {
                    let next_stack = hit_test_window_stack(
                        canvas_pt,
                        self.display_logical_bounds,
                        self.display_physical_bounds,
                        &self.snap_windows,
                    );
                    if next_stack != self.hover_snap_stack {
                        self.hover_snap_stack = next_stack;
                        self.hover_snap_level = 0;
                        self.selection.hover_snap = self.hover_snap_stack.first().copied();
                        changed = true;
                    }
                }
                if !self.annot_mode && self.update_magnifier_at(pt.x, pt.y) {
                    changed = true;
                }
                if changed
                    || (!self.annot_mode && self.settings.show_magnifier && !self.editor_only)
                {
                    cx.notify();
                }
            }
            OverlayDrag::Selection => {
                self.selection.update_drag(canvas_pt);
                self.update_magnifier_at(pt.x, pt.y);
                cx.notify();
            }
            OverlayDrag::MovingAnnotation { last_px } => {
                let cur_x = canvas_pt.x * sx;
                let cur_y = canvas_pt.y * sy;
                let dx = cur_x - last_px.0;
                let dy = cur_y - last_px.1;
                *last_px = (cur_x, cur_y);
                self.annotations.move_selected(dx, dy);
                cx.notify();
            }
            OverlayDrag::Drawing { start_px, points } => {
                let cur_x = canvas_pt.x * sx;
                let cur_y = canvas_pt.y * sy;
                let s = *start_px;
                points.push((cur_x, cur_y));
                draft_update = Some(DraftUpdate {
                    start: s,
                    cur: (cur_x, cur_y),
                    points: points.clone(),
                });
            }
        }
        if let Some(d) = draft_update {
            self.update_draft_item(d.start, d.cur, &d.points);
            cx.notify();
        }
    }

    fn handle_mouse_up(
        &mut self,
        _ev: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match std::mem::replace(&mut self.drag, OverlayDrag::None) {
            OverlayDrag::Selection => {
                self.selection.end_drag();
                cx.notify();
            }
            OverlayDrag::Drawing { .. } => {
                if let Some(item) = self.draft_item.take() {
                    self.annotations
                        .add_item(item.color, item.stroke_width, item.kind);
                }
                cx.notify();
            }
            OverlayDrag::MovingAnnotation { .. } | OverlayDrag::None => {}
        }
    }

    fn update_draft_item(&mut self, start: (f32, f32), cur: (f32, f32), pts: &[(f32, f32)]) {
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
            id: self.annotations.allocate_id(),
            color: self.active_color,
            stroke_width: self.active_stroke * sx.max(1.0),
            kind,
        });
    }

    fn dismiss_step(&mut self, cx: &mut Context<Self>) {
        if self.pending_text_pos.is_some() {
            self.pending_text_pos = None;
            cx.notify();
        } else if self.ocr_result.is_some() {
            self.ocr_result = None;
            self.translation_state = InlineTranslationState::Idle;
            cx.notify();
        } else if self.annotations.selected_id.is_some() {
            self.annotations.selected_id = None;
            cx.notify();
        } else {
            let coord = self.coordinator.clone();
            coord.update(cx, |c, cx| c.close_all_overlays(cx));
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
        if self.pending_text_pos.is_some() {
            return;
        }
        let ks = &ev.keystroke;
        let key = ks.key.to_ascii_lowercase();
        let ctrl_or_cmd = ks.modifiers.control || ks.modifiers.platform;

        match key.as_str() {
            "escape" => {
                self.dismiss_step(cx);
            }
            "tab" if !self.editor_only && !self.annot_mode && self.selection.rect.is_none() => {
                let delta = if ks.modifiers.shift { -1 } else { 1 };
                if self.cycle_hover_snap_level(delta) {
                    cx.notify();
                }
            }
            "enter" | "return" => {
                if let Some(exported) = self.build_exported_image() {
                    let coord = self.coordinator.clone();
                    coord.update(cx, |c, cx| c.handle_copy_image(exported, true, cx));
                }
            }
            "c" if !ctrl_or_cmd && !self.annot_mode => {
                let hex = self.magnifier_hex.clone();
                let coord = self.coordinator.clone();
                coord.update(cx, |c, cx| {
                    c.copy_raw_text(hex, TextKey::ToastOcrCopied, cx);
                });
            }
            "c" if ctrl_or_cmd => {
                if let Some(exported) = self.build_exported_image() {
                    let coord = self.coordinator.clone();
                    coord.update(cx, |c, cx| c.handle_copy_image(exported, true, cx));
                }
            }
            "s" if ctrl_or_cmd => {
                if let Some(exported) = self.build_exported_image() {
                    let coord = self.coordinator.clone();
                    coord.update(cx, |c, cx| c.handle_save_image(exported, true, cx));
                }
            }
            "z" if ctrl_or_cmd && ks.modifiers.shift => {
                self.annotations.redo();
                cx.notify();
            }
            "z" if ctrl_or_cmd => {
                self.annotations.undo();
                cx.notify();
            }
            "delete" | "backspace" if self.annot_mode => {
                self.annotations.delete_selected();
                cx.notify();
            }
            "l" if !ctrl_or_cmd && !self.editor_only => {
                self.trigger_scroll_mode(cx);
            }
            "up" | "arrowup" => {
                let step = if ks.modifiers.shift { -10.0 } else { -1.0 };
                self.selection.nudge(0.0, step);
                cx.notify();
            }
            "down" | "arrowdown" => {
                let step = if ks.modifiers.shift { 10.0 } else { 1.0 };
                self.selection.nudge(0.0, step);
                cx.notify();
            }
            "left" | "arrowleft" => {
                let step = if ks.modifiers.shift { -10.0 } else { -1.0 };
                self.selection.nudge(step, 0.0);
                cx.notify();
            }
            "right" | "arrowright" => {
                let step = if ks.modifiers.shift { 10.0 } else { 1.0 };
                self.selection.nudge(step, 0.0);
                cx.notify();
            }
            _ => {}
        }
    }

    fn trigger_scroll_mode(&mut self, cx: &mut Context<Self>) {
        if self.editor_only {
            return;
        }
        let Some(sel) = self.selection.rect else {
            return;
        };
        let Some(pr) = self.active_pixel_rect() else {
            return;
        };
        let abs_phys = PixelRect::new(
            self.display_physical_bounds.x + pr.x,
            self.display_physical_bounds.y + pr.y,
            pr.width,
            pr.height,
        );
        let abs_logical = Rect::new(
            self.display_logical_bounds.origin.x + sel.left(),
            self.display_logical_bounds.origin.y + sel.top(),
            sel.size.width,
            sel.size.height,
        );
        let disp_logical = self.display_logical_bounds;
        let scale = self.display_scale_factor;
        let coord = self.coordinator.clone();
        coord.update(cx, |c, cx| {
            c.start_scroll_capture(abs_phys, abs_logical, disp_logical, scale, cx);
        });
    }

    fn trigger_ocr(&mut self, translate: bool, cx: &mut Context<Self>) {
        let Some(exported) = self.build_exported_image() else {
            return;
        };
        self.ocr_loading = true;
        self.translation_state = InlineTranslationState::Idle;
        let weak_view = cx.entity().downgrade();
        let src_ref = self.source_entry_ref.clone();
        self.coordinator.update(cx, |c, cx| {
            c.run_ocr_async(
                exported,
                src_ref,
                translate,
                move |res, cx| {
                    let _ = weak_view.update(cx, |v, cx| {
                        v.ocr_loading = false;
                        if let Some(r) = res {
                            let full = r.full_text.clone();
                            v.ocr_result = Some(r);
                            if translate {
                                v.start_inline_translation(full, cx);
                            }
                        } else {
                            v.ocr_result = None;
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

    fn select_tool(&mut self, tool: AnnotationTool, cx: &mut Context<Self>) {
        self.annot_mode = true;
        self.active_tool = tool;
        self.coordinator.update(cx, |c, _| {
            c.last_tool = tool;
        });
        cx.notify();
    }
}

impl Drop for CaptureOverlayView {
    fn drop(&mut self) {
        self.bg_image = None;
        self.magnifier_patch = None;
    }
}

impl Focusable for CaptureOverlayView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CaptureOverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = ThemeTokens::resolve(self.theme_mode, window.appearance());
        let win_w = self.display_logical_bounds.size.width;
        let win_h = self.display_logical_bounds.size.height;
        let img_rect = self.image_rect;
        let (sx, sy) = self.scale_xy();
        let is_dragging = !matches!(self.drag, OverlayDrag::None);

        let sel_opt = self.selection.rect;
        let hover_opt = if sel_opt.is_none() {
            self.selection.hover_snap
        } else {
            None
        };

        // Pre-clone annotation vector state and O(1) Arc pixel buffer for canvas closure
        let ann_items = self.annotations.items.clone();
        let draft_clone = self.draft_item.clone();
        let selected_ann_id = self.annotations.selected_id;
        let src_pixels = self.display_image.clone();
        let view_weak_drag = cx.entity().downgrade();

        let mut root = div()
            .id("capture-overlay-root")
            .relative()
            .size_full()
            .bg(rgb(0x0B0F17))
            .overflow_hidden()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_dismiss_action))
            .cursor(CursorStyle::Crosshair)
            .on_scroll(cx.listener(Self::handle_scroll))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::handle_mouse_down))
            .on_mouse_move(cx.listener(Self::handle_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_mouse_up))
            .on_key_down(cx.listener(Self::handle_key_down));

        // 1. Frozen screenshot (or centered aspect-ratio-preserved stitched image in editor mode)
        if let Some(bg) = self.bg_image.clone() {
            root = root.child(
                div()
                    .absolute()
                    .left(px(img_rect.left()))
                    .top(px(img_rect.top()))
                    .w(px(img_rect.size.width))
                    .h(px(img_rect.size.height))
                    .child(img(bg).size_full().object_fit(ObjectFit::Fill)),
            );
        }

        // 2. Dark dim scrim outside the active selection (4 crisp non-overlapping strips!)
        let scrim = rgba(0x0000007A);
        if let Some(r) = sel_opt.or(hover_opt) {
            let l = (img_rect.left() + r.left()).clamp(0.0, win_w);
            let t_y = (img_rect.top() + r.top()).clamp(0.0, win_h);
            let ri = (img_rect.left() + r.right()).clamp(l, win_w);
            let b = (img_rect.top() + r.bottom()).clamp(t_y, win_h);
            if !self.editor_only {
                root = root
                    .child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(0.0))
                            .w(px(win_w))
                            .h(px(t_y))
                            .bg(scrim),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(b))
                            .w(px(win_w))
                            .h(px((win_h - b).max(0.0)))
                            .bg(scrim),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(t_y))
                            .w(px(l))
                            .h(px((b - t_y).max(0.0)))
                            .bg(scrim),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(ri))
                            .top(px(t_y))
                            .w(px((win_w - ri).max(0.0)))
                            .h(px((b - t_y).max(0.0)))
                            .bg(scrim),
                    );
            }

            // Selection crisp border + 8 resize handles
            let border_color = if sel_opt.is_some() {
                rgb(0x3B82F6)
            } else {
                rgb(0x60A5FA)
            };
            root = root.child(
                div()
                    .absolute()
                    .left(px(l))
                    .top(px(t_y))
                    .w(px((ri - l).max(1.0)))
                    .h(px((b - t_y).max(1.0)))
                    .border_2()
                    .border_color(border_color),
            );
            if sel_opt.is_some() && !self.annot_mode && !self.editor_only {
                let mx = (l + ri) * 0.5;
                let my = (t_y + b) * 0.5;
                for (hx, hy) in [
                    (l, t_y),
                    (mx, t_y),
                    (ri, t_y),
                    (l, my),
                    (ri, my),
                    (l, b),
                    (mx, b),
                    (ri, b),
                ] {
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(hx - HANDLE_VISUAL_SIZE * 0.5))
                            .top(px(hy - HANDLE_VISUAL_SIZE * 0.5))
                            .w(px(HANDLE_VISUAL_SIZE))
                            .h(px(HANDLE_VISUAL_SIZE))
                            .rounded(px(2.0))
                            .bg(rgb(0xFFFFFF))
                            .border_1()
                            .border_color(rgb(0x1D4ED8)),
                    );
                }
            }

            // Dimensions HUD pill (`W x H px`)
            if let Some(pr) = self.active_pixel_rect() {
                let hud_y = if t_y >= 28.0 { t_y - 26.0 } else { t_y + 6.0 };
                root = root.child(
                    div()
                        .absolute()
                        .left(px(l.min((win_w - 110.0).max(0.0))))
                        .top(px(hud_y))
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(5.0))
                        .bg(rgba(0x111827D9))
                        .text_size(px(11.5))
                        .text_color(rgb(0xF9FAFB))
                        .child(format!("{} × {} px", pr.width, pr.height)),
                );
            }
        } else if !self.editor_only {
            root = root.child(div().absolute().size_full().bg(scrim));
        }

        // 3. Vector annotation canvas layer + global capture-phase drag forwarding
        //    so fast mouse sweeps over any HUD/UI element never stall selection or drawing!
        let inv_sx = 1.0 / sx.max(0.01);
        let inv_sy = 1.0 / sy.max(0.01);
        let canvas_ox = img_rect.left();
        let canvas_oy = img_rect.top();
        root = root.child(
            canvas(
                |_, _, _| (),
                move |_bounds, _, window, _| {
                    paint_annotation_items(
                        window,
                        &ann_items,
                        draft_clone.as_ref(),
                        selected_ann_id,
                        AnnotationViewport {
                            origin_x: canvas_ox,
                            origin_y: canvas_oy,
                            scale_x: inv_sx,
                            scale_y: inv_sy,
                        },
                        Some(src_pixels.as_ref()),
                    );
                    let weak_move = view_weak_drag.clone();
                    window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            let handled = weak_move
                                .update(cx, |v, cx| {
                                    if !matches!(v.drag, OverlayDrag::None) {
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
                        if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                            let handled = weak_up
                                .update(cx, |v, cx| {
                                    if !matches!(v.drag, OverlayDrag::None) {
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
            .left(px(0.0))
            .top(px(0.0))
            .w(px(win_w))
            .h(px(win_h)),
        );

        // 3b. Render text & counter labels crisply via GPUI text elements (full CJK!)
        for item in &self.annotations.items {
            match &item.kind {
                AnnotationKind::Text {
                    x,
                    y,
                    text,
                    font_size,
                } => {
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(canvas_ox + x * inv_sx))
                            .top(px(canvas_oy + y * inv_sy))
                            .text_size(px((*font_size * inv_sx).max(12.0)))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(item.color.to_u32_rgb()))
                            .child(text.clone()),
                    );
                }
                AnnotationKind::Counter {
                    x,
                    y,
                    number,
                    radius,
                } => {
                    let r = (*radius * inv_sx).max(10.0);
                    let luma = 0.299 * item.color.r as f32
                        + 0.587 * item.color.g as f32
                        + 0.114 * item.color.b as f32;
                    let ink = if luma > 180.0 {
                        rgb(0x111827)
                    } else {
                        rgb(0xFFFFFF)
                    };
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(canvas_ox + x * inv_sx - r))
                            .top(px(canvas_oy + y * inv_sy - r))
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
                _ => {}
            }
        }

        // 3c. Inline CJK-capable TextInput when adding text annotation
        if let Some((tx, ty)) = self.pending_text_pos {
            root = root.child(
                div()
                    .absolute()
                    .left(px(
                        (canvas_ox + tx * inv_sx).clamp(8.0, (win_w - 240.0).max(8.0))
                    ))
                    .top(px(
                        (canvas_oy + ty * inv_sy).clamp(8.0, (win_h - 48.0).max(8.0))
                    ))
                    .w(px(230.0))
                    .p(px(4.0))
                    .rounded(px(6.0))
                    .bg(theme.solid_card_bg)
                    .border_1()
                    .border_color(theme.accent)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(self.text_input.clone()),
            );
        }

        // 4. Zero-GPU-churn pixel magnifier + color picker loupe (painted directly with canvas quads!)
        if self.settings.show_magnifier && !self.annot_mode && !self.editor_only {
            let loupe_x = if self.cursor_local.x + 150.0 > win_w {
                self.cursor_local.x - 146.0
            } else {
                self.cursor_local.x + 18.0
            };
            let loupe_y = if self.cursor_local.y + 180.0 > win_h {
                self.cursor_local.y - 176.0
            } else {
                self.cursor_local.y + 20.0
            };
            let mut loupe = div()
                .absolute()
                .left(px(loupe_x.max(4.0)))
                .top(px(loupe_y.max(4.0)))
                .w(px(120.0))
                .rounded(px(8.0))
                .overflow_hidden()
                .bg(rgba(0x111827E8))
                .border_1()
                .border_color(rgba(0xFFFFFF2E))
                .flex()
                .flex_col();
            if let Some(patch) = self.magnifier_patch.clone() {
                loupe = loupe.child(
                    div().relative().w(px(120.0)).h(px(120.0)).child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                let side = patch.width.min(patch.height).max(1);
                                let cell_w = bounds.size.width.as_f32() / side as f32;
                                let cell_h = bounds.size.height.as_f32() / side as f32;
                                let ox = bounds.origin.x.as_f32();
                                let oy = bounds.origin.y.as_f32();
                                for py in 0..side {
                                    for px_i in 0..side {
                                        let idx = (py as usize * patch.width as usize
                                            + px_i as usize)
                                            * 4;
                                        if idx + 3 < patch.rgba.len() {
                                            let col_u32 = ((patch.rgba[idx] as u32) << 16)
                                                | ((patch.rgba[idx + 1] as u32) << 8)
                                                | (patch.rgba[idx + 2] as u32);
                                            let cb = Bounds::new(
                                                point(
                                                    px(ox + px_i as f32 * cell_w),
                                                    px(oy + py as f32 * cell_h),
                                                ),
                                                gpui::size(px(cell_w + 0.5), px(cell_h + 0.5)),
                                            );
                                            window.paint_quad(gpui::fill(cb, rgb(col_u32)));
                                        }
                                    }
                                }
                                let mid = (side / 2) as f32;
                                let center_b = Bounds::new(
                                    point(px(ox + mid * cell_w), px(oy + mid * cell_h)),
                                    gpui::size(px(cell_w), px(cell_h)),
                                );
                                window.paint_quad(gpui::quad(
                                    center_b,
                                    px(0.0),
                                    gpui::transparent_black(),
                                    gpui::Edges::all(px(1.5)),
                                    rgb(0x38BDF8),
                                    gpui::BorderStyle::Solid,
                                ));
                            },
                        )
                        .size_full(),
                    ),
                );
            }
            loupe = loupe.child(
                div()
                    .px(px(8.0))
                    .py(px(5.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(0xF9FAFB))
                            .child(self.magnifier_hex.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(rgb(0x9CA3AF))
                            .child(format!("RGB({})", self.magnifier_rgb)),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .text_color(rgb(0x6B7280))
                            .child(t(self.locale, TextKey::CaptureMagnifierHint)),
                    ),
            );
            root = root.child(loupe);
        }

        // 5. Floating PixPin-style two-tier annotation + action toolbar (hidden while actively dragging
        //    so fast selection/drawing drags can never collide with toolbar chrome)
        if !is_dragging
            && let Some(sel) = sel_opt
            && sel.size.width >= 24.0
            && sel.size.height >= 24.0
        {
            let sel_l = img_rect.left() + sel.left();
            let sel_t = img_rect.top() + sel.top();
            let sel_b = img_rect.top() + sel.bottom();
            let tb_w = 640.0f32.min((win_w - 16.0).max(320.0));
            let tb_x = if self.editor_only {
                ((win_w - tb_w) * 0.5).max(8.0)
            } else {
                sel_l.clamp(8.0, (win_w - tb_w - 8.0).max(8.0))
            };
            let tb_h = if self.annot_mode { 76.0 } else { 38.0 };
            let tb_y = if self.editor_only {
                (win_h - tb_h - 10.0).max(8.0)
            } else if sel_b + 8.0 + tb_h <= win_h {
                sel_b + 8.0
            } else if sel_t - 8.0 - tb_h >= 0.0 {
                sel_t - 8.0 - tb_h
            } else {
                (win_h - tb_h - 10.0).max(8.0)
            };

            let mut toolbar = div()
                .absolute()
                .left(px(tb_x))
                .top(px(tb_y))
                .w(px(tb_w))
                .rounded(px(10.0))
                .bg(rgba(0x141923EA))
                .border_1()
                .border_color(rgba(0xFFFFFF26))
                .p(px(5.0))
                .flex()
                .flex_col()
                .gap(px(5.0))
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

            let tools: &[(AnnotationTool, Icon, TextKey)] = &[
                (
                    AnnotationTool::Select,
                    Icon::MousePointer,
                    TextKey::CaptureToolSelect,
                ),
                (AnnotationTool::Rect, Icon::Square, TextKey::CaptureToolRect),
                (
                    AnnotationTool::Ellipse,
                    Icon::Circle,
                    TextKey::CaptureToolEllipse,
                ),
                (
                    AnnotationTool::Arrow,
                    Icon::ArrowUpRight,
                    TextKey::CaptureToolArrow,
                ),
                (AnnotationTool::Line, Icon::Minus, TextKey::CaptureToolLine),
                (
                    AnnotationTool::Brush,
                    Icon::Pencil,
                    TextKey::CaptureToolBrush,
                ),
                (
                    AnnotationTool::Highlighter,
                    Icon::Highlighter,
                    TextKey::CaptureToolHighlighter,
                ),
                (
                    AnnotationTool::Text,
                    Icon::TypeTool,
                    TextKey::CaptureToolText,
                ),
                (
                    AnnotationTool::Mosaic,
                    Icon::GridMosaic,
                    TextKey::CaptureToolMosaic,
                ),
                (
                    AnnotationTool::SolidRedact,
                    Icon::SquareSolid,
                    TextKey::CaptureToolRedact,
                ),
                (
                    AnnotationTool::Counter,
                    Icon::Hash,
                    TextKey::CaptureToolCounter,
                ),
            ];

            let mut top_row = div().flex().items_center().justify_between().gap(px(2.0));
            let mut tool_group = div().flex().items_center().gap(px(2.0));
            for &(tool, ic, label_key) in tools {
                let active = self.annot_mode && self.active_tool == tool;
                let loc = self.locale;
                tool_group = tool_group.child(
                    div()
                        .id(("cap-tool", tool as u8 as usize))
                        .w(px(26.0))
                        .h(px(26.0))
                        .rounded(px(6.0))
                        .bg(if active {
                            rgb(0x2563EB).into()
                        } else {
                            gpui::transparent_black()
                        })
                        .hover(|s| {
                            s.bg(if active {
                                rgb(0x2563EB)
                            } else {
                                rgba(0xFFFFFF1F)
                            })
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .tooltip(move |_w, cx| {
                            let lbl = t(loc, label_key);
                            cx.new(|_| CaptureTooltip(lbl)).into()
                        })
                        .on_click(cx.listener(move |v, _, _, cx| v.select_tool(tool, cx)))
                        .child(icon(
                            ic,
                            14.0,
                            if active {
                                rgb(0xFFFFFF).into()
                            } else {
                                rgb(0xE5E7EB).into()
                            },
                        )),
                );
            }
            top_row = top_row.child(tool_group);

            let mut action_group = div().flex().items_center().gap(px(3.0));
            let action_btn = |id: &'static str, ic: Icon, tint: u32| {
                div()
                    .id(id)
                    .w(px(26.0))
                    .h(px(26.0))
                    .rounded(px(6.0))
                    .hover(|s| s.bg(rgba(0xFFFFFF22)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(icon(ic, 14.0, rgb(tint).into()))
            };

            if !self.editor_only {
                action_group =
                    action_group
                        .child(action_btn("cap-full", Icon::Maximize, 0xE5E7EB).on_click(
                            cx.listener(|v, _, _, cx| {
                                v.selection.select_full_display();
                                cx.notify();
                            }),
                        ))
                        .child(
                            action_btn("cap-scroll", Icon::ScrollVertical, 0xE5E7EB)
                                .on_click(cx.listener(|v, _, _, cx| v.trigger_scroll_mode(cx))),
                        );
            }
            action_group = action_group
                .child(
                    action_btn(
                        "cap-ocr",
                        Icon::ScanText,
                        if self.ocr_loading { 0x60A5FA } else { 0xE5E7EB },
                    )
                    .on_click(cx.listener(|v, _, _, cx| v.trigger_ocr(false, cx))),
                )
                .child(
                    action_btn("cap-translate", Icon::Languages, 0xE5E7EB)
                        .on_click(cx.listener(|v, _, _, cx| v.trigger_ocr(true, cx))),
                )
                .child(
                    action_btn("cap-pin", Icon::Pin, 0xE5E7EB).on_click(cx.listener(
                        |v, _, _, cx| {
                            if let Some(exported) = v.build_exported_image() {
                                let anchor = v.selection.rect.map(|r| {
                                    Rect::new(
                                        v.display_logical_bounds.origin.x + r.left(),
                                        v.display_logical_bounds.origin.y + r.top(),
                                        r.size.width,
                                        r.size.height,
                                    )
                                });
                                let src = v.source_entry_ref.clone();
                                let coord = v.coordinator.clone();
                                coord.update(cx, |c, cx| {
                                    c.pin_image(exported, anchor, src, cx);
                                    c.close_all_overlays(cx);
                                });
                            }
                        },
                    )),
                )
                .child(
                    action_btn("cap-save", Icon::Save, 0xE5E7EB).on_click(cx.listener(
                        |v, _, _, cx| {
                            if let Some(exported) = v.build_exported_image() {
                                let coord = v.coordinator.clone();
                                coord.update(cx, |c, cx| c.handle_save_image(exported, true, cx));
                            }
                        },
                    )),
                )
                .child(
                    action_btn("cap-cancel", Icon::Close, 0xF87171).on_click(cx.listener(
                        |v, _, _, cx| {
                            let coord = v.coordinator.clone();
                            coord.update(cx, |c, cx| c.close_all_overlays(cx));
                        },
                    )),
                )
                .child(
                    div()
                        .id("cap-copy")
                        .px(px(10.0))
                        .h(px(26.0))
                        .rounded(px(6.0))
                        .bg(rgb(0x2563EB))
                        .hover(|s| s.bg(rgb(0x1D4ED8)))
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .cursor_pointer()
                        .on_click(cx.listener(|v, _, _, cx| {
                            if let Some(exported) = v.build_exported_image() {
                                let coord = v.coordinator.clone();
                                coord.update(cx, |c, cx| c.handle_copy_image(exported, true, cx));
                            }
                        }))
                        .child(icon(Icon::Check, 13.0, rgb(0xFFFFFF).into()))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(rgb(0xFFFFFF))
                                .child(t(self.locale, TextKey::CaptureActionCopy)),
                        ),
                );
            top_row = top_row.child(action_group);
            toolbar = toolbar.child(top_row);

            if self.annot_mode {
                let mut style_row = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_t_1()
                    .border_color(rgba(0xFFFFFF1C))
                    .pt(px(4.0));

                let mut swatches = div().flex().items_center().gap(px(5.0));
                for &col in &DEFAULT_PALETTE {
                    let is_sel = col == self.active_color;
                    swatches = swatches.child(
                        div()
                            .id(("cap-color", col.to_u32_rgb() as usize))
                            .w(px(16.0))
                            .h(px(16.0))
                            .rounded(px(8.0))
                            .bg(rgb(col.to_u32_rgb()))
                            .border_2()
                            .border_color(if is_sel {
                                rgb(0x60A5FA)
                            } else {
                                rgba(0xFFFFFF40)
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.active_color = col;
                                v.coordinator.update(cx, |c, _| c.last_color = col);
                                cx.notify();
                            })),
                    );
                }

                let mut strokes = div().flex().items_center().gap(px(6.0));
                for &w in &STROKE_WIDTH_PRESETS {
                    let is_sel = (self.active_stroke - w).abs() < 0.1;
                    let dot = (w * 1.9).clamp(6.0, 14.0);
                    strokes = strokes.child(
                        div()
                            .id(("cap-stroke", w as usize))
                            .w(px(22.0))
                            .h(px(22.0))
                            .rounded(px(5.0))
                            .bg(if is_sel {
                                rgba(0xFFFFFF2E).into()
                            } else {
                                gpui::transparent_black()
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.active_stroke = w;
                                v.coordinator.update(cx, |c, _| c.last_stroke_width = w);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .w(px(dot))
                                    .h(px(dot))
                                    .rounded(px(dot * 0.5))
                                    .bg(rgb(0xE5E7EB)),
                            ),
                    );
                }

                let mut edit_ops = div().flex().items_center().gap(px(4.0));
                edit_ops = edit_ops
                    .child(
                        action_btn(
                            "cap-undo",
                            Icon::Undo,
                            if self.annotations.can_undo() {
                                0xE5E7EB
                            } else {
                                0x6B7280
                            },
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.annotations.undo();
                            cx.notify();
                        })),
                    )
                    .child(
                        action_btn(
                            "cap-redo",
                            Icon::Redo,
                            if self.annotations.can_redo() {
                                0xE5E7EB
                            } else {
                                0x6B7280
                            },
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.annotations.redo();
                            cx.notify();
                        })),
                    )
                    .child(
                        action_btn(
                            "cap-del",
                            Icon::Trash,
                            if self.annotations.selected_id.is_some() {
                                0xF87171
                            } else {
                                0x6B7280
                            },
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.annotations.delete_selected();
                            cx.notify();
                        })),
                    );

                style_row = style_row
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .child(swatches)
                            .child(strokes),
                    )
                    .child(edit_ops);
                toolbar = toolbar.child(style_row);
            }

            root = root.child(toolbar);
        }

        // 7. Inline OCR & Translation result panel when invoked during screenshot
        if let Some(ocr) = &self.ocr_result {
            let full_text = ocr.full_text.clone();
            let text_for_copy = full_text.clone();
            let text_for_trans = full_text.clone();
            let text_for_retry = full_text.clone();
            let text_for_consent = full_text.clone();
            let coord_copy = self.coordinator.clone();
            let coord_consent = self.coordinator.clone();
            let coord_settings = self.coordinator.clone();
            let view_retry = cx.entity().downgrade();
            let view_consent = cx.entity().downgrade();
            let dark_surface = theme.is_dark;

            let mut panel = div()
                .absolute()
                .right(px(18.0))
                .bottom(px(18.0))
                .w(px(380.0))
                .max_h(px(420.0))
                .rounded(px(10.0))
                .bg(theme.solid_card_bg)
                .border_1()
                .border_color(theme.border)
                .p(px(12.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.text_primary)
                                .child(t(self.locale, TextKey::CaptureActionOcr)),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .id("ocr-copy-all")
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(5.0))
                                        .bg(theme.accent)
                                        .text_size(px(11.0))
                                        .text_color(theme.text_on_accent)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |v, _, _, cx| {
                                            let txt = text_for_copy.clone();
                                            v.coordinator.update(cx, |c, cx| {
                                                c.copy_raw_text(txt, TextKey::ToastOcrCopied, cx);
                                            });
                                        }))
                                        .child(t(self.locale, TextKey::CaptureActionCopy)),
                                )
                                .child(
                                    div()
                                        .id("ocr-trans")
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(5.0))
                                        .bg(theme.chip_bg)
                                        .text_size(px(11.0))
                                        .text_color(theme.text_primary)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |v, _, _, cx| {
                                            v.start_inline_translation(text_for_trans.clone(), cx);
                                        }))
                                        .child(t(self.locale, TextKey::CaptureActionTranslate)),
                                )
                                .child(
                                    div()
                                        .id("ocr-dismiss")
                                        .w(px(22.0))
                                        .h(px(22.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .on_click(cx.listener(|v, _, _, cx| {
                                            v.ocr_result = None;
                                            v.translation_state = InlineTranslationState::Idle;
                                            cx.notify();
                                        }))
                                        .child(icon(Icon::Close, 12.0, theme.text_secondary)),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("ocr-body-scroll")
                        .max_h(px(170.0))
                        .overflow_y_scroll()
                        .text_size(px(12.5))
                        .text_color(theme.text_primary)
                        .child(full_text),
                );

            if let Some(card) = render_inline_translation_card(
                &self.translation_state,
                self.locale,
                dark_surface,
                "ov-tr",
                InlineTranslationActions {
                    on_copy: Box::new(move |txt, cx| {
                        coord_copy.update(cx, |c, cx| {
                            c.copy_raw_text(txt, TextKey::ToastTranslationCopied, cx);
                        });
                    }),
                    on_retry: Box::new(move |cx| {
                        let txt = text_for_retry.clone();
                        let _ = view_retry.update(cx, |v, cx| v.start_inline_translation(txt, cx));
                    }),
                    on_accept_consent: Box::new(move |cx| {
                        coord_consent.update(cx, |c, cx| c.accept_translation_consent(cx));
                        let txt = text_for_consent.clone();
                        let _ =
                            view_consent.update(cx, |v, cx| v.start_inline_translation(txt, cx));
                    }),
                    on_open_settings: Box::new(move |cx| {
                        coord_settings.update(cx, |c, cx| c.open_settings_from_capture(true, cx));
                    }),
                },
            ) {
                panel = panel.child(card);
            }
            root = root.child(panel);
        }

        root
    }
}
