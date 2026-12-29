//! Shared annotation draft builder, vector/pixel preview painter, inline text styling/commit
//! helpers, and tool metadata reused identically by `overlay_view` and `pin_view`.

use gpui::{
    App, Bounds, Entity, Hsla, PathBuilder, Pixels, Point as GpuiPoint, Window, point, px, rgb,
    rgba,
};
use snipark_capture::{
    AnnotationDocument, AnnotationId, AnnotationItem, AnnotationKind, AnnotationTool, PixelBuffer,
    RgbaColor, SpotlightHole, compute_blur_preview_blocks, compute_mosaic_blocks,
    compute_mosaic_stroke_blocks, compute_spotlight_veil_rects, extract_magnifier_callout_patch,
};
use snipark_i18n::TextKey;

use crate::shared::icons::Icon;
use crate::shared::text_input::TextInput;

/// Converts logical stroke width (`1..=24`) into an effective mosaic pixel block size.
pub fn mosaic_block_size_for_stroke(stroke: f32, scale_x: f32) -> u32 {
    ((stroke * 2.2 * scale_x.max(1.0)).round() as u32).clamp(6, 72)
}

/// Converts logical stroke width (`1..=24`) into a Gaussian blur kernel radius.
pub fn blur_radius_for_stroke(stroke: f32, scale_x: f32) -> u32 {
    ((stroke * 1.9 * scale_x.max(1.0)).round() as u32).clamp(4, 48)
}

/// Returns high-contrast foreground text color (`#0F172A` or `#FFFFFF`) for a numbered counter badge
/// based on the BT.709 perceived luminance of `fill`, matching `raster.rs` export 1:1.
pub fn counter_text_color_for_fill(fill: RgbaColor) -> Hsla {
    let luma = 0.2126 * f32::from(fill.r) + 0.7152 * f32::from(fill.g) + 0.0722 * f32::from(fill.b);
    if luma > 165.0 {
        rgb(0x0F172A).into()
    } else {
        rgb(0xFFFFFF).into()
    }
}

/// Icon mapping for all 16 M7 annotation tools.
pub fn tool_icon(tool: AnnotationTool) -> Icon {
    match tool {
        AnnotationTool::Select => Icon::MousePointer,
        AnnotationTool::Rect => Icon::Square,
        AnnotationTool::Ellipse => Icon::Circle,
        AnnotationTool::Spotlight => Icon::Lightbulb,
        AnnotationTool::Arrow => Icon::ArrowUpRight,
        AnnotationTool::Line => Icon::Minus,
        AnnotationTool::Polyline => Icon::Polyline,
        AnnotationTool::Magnifier => Icon::Search,
        AnnotationTool::Brush => Icon::Pencil,
        AnnotationTool::Highlighter => Icon::Highlighter,
        AnnotationTool::Text => Icon::TypeTool,
        AnnotationTool::Blur => Icon::Droplet,
        AnnotationTool::Mosaic => Icon::GridMosaic,
        AnnotationTool::SolidRedact => Icon::SquareSolid,
        AnnotationTool::Counter => Icon::Hash,
        AnnotationTool::Eraser => Icon::Eraser,
    }
}

/// i18n label key mapping for all 16 M7 annotation tools.
pub fn tool_label_key(tool: AnnotationTool) -> TextKey {
    match tool {
        AnnotationTool::Select => TextKey::CaptureToolSelect,
        AnnotationTool::Rect => TextKey::CaptureToolRect,
        AnnotationTool::Ellipse => TextKey::CaptureToolEllipse,
        AnnotationTool::Spotlight => TextKey::CaptureToolSpotlight,
        AnnotationTool::Arrow => TextKey::CaptureToolArrow,
        AnnotationTool::Line => TextKey::CaptureToolLine,
        AnnotationTool::Polyline => TextKey::CaptureToolPolyline,
        AnnotationTool::Magnifier => TextKey::CaptureToolMagnifier,
        AnnotationTool::Brush => TextKey::CaptureToolBrush,
        AnnotationTool::Highlighter => TextKey::CaptureToolHighlighter,
        AnnotationTool::Text => TextKey::CaptureToolText,
        AnnotationTool::Blur => TextKey::CaptureToolBlur,
        AnnotationTool::Mosaic => TextKey::CaptureToolMosaic,
        AnnotationTool::SolidRedact => TextKey::CaptureToolRedact,
        AnnotationTool::Counter => TextKey::CaptureToolCounter,
        AnnotationTool::Eraser => TextKey::CaptureToolEraser,
    }
}

/// Parameters for building a live drag-preview [`AnnotationItem`] in image-pixel coordinates.
pub struct DraftAnnotationParams<'a> {
    pub tool: AnnotationTool,
    pub color: RgbaColor,
    pub stroke: f32,
    pub scale_px: f32,
    pub shape_filled: bool,
    pub spotlight_ellipse: bool,
    pub mosaic_brush_mode: bool,
    pub magnifier_zoom: f32,
    pub start: (f32, f32),
    pub cur: (f32, f32),
    pub points: &'a [(f32, f32)],
}

/// Builds a live draft [`AnnotationItem`] shared identically by `CaptureSessionState` and `PinWindowView`.
pub fn build_draft_annotation_item(
    annotations: &mut AnnotationDocument,
    params: DraftAnnotationParams<'_>,
) -> Option<AnnotationItem> {
    let sx = params.scale_px.max(1.0);
    let kind = match params.tool {
        AnnotationTool::Rect => AnnotationKind::Rect {
            x0: params.start.0,
            y0: params.start.1,
            x1: params.cur.0,
            y1: params.cur.1,
            filled: params.shape_filled,
        },
        AnnotationTool::Ellipse => AnnotationKind::Ellipse {
            x0: params.start.0,
            y0: params.start.1,
            x1: params.cur.0,
            y1: params.cur.1,
            filled: params.shape_filled,
        },
        AnnotationTool::Spotlight => AnnotationKind::Spotlight {
            x0: params.start.0,
            y0: params.start.1,
            x1: params.cur.0,
            y1: params.cur.1,
            ellipse: params.spotlight_ellipse,
        },
        AnnotationTool::Arrow => AnnotationKind::Arrow {
            x0: params.start.0,
            y0: params.start.1,
            x1: params.cur.0,
            y1: params.cur.1,
        },
        AnnotationTool::Line => AnnotationKind::Line {
            x0: params.start.0,
            y0: params.start.1,
            x1: params.cur.0,
            y1: params.cur.1,
        },
        AnnotationTool::Magnifier => AnnotationKind::Magnifier {
            x0: params.start.0,
            y0: params.start.1,
            x1: params.cur.0,
            y1: params.cur.1,
            zoom: params.magnifier_zoom,
        },
        AnnotationTool::Brush => AnnotationKind::Brush {
            points: params.points.to_vec(),
        },
        AnnotationTool::Highlighter => AnnotationKind::Highlighter {
            points: params.points.to_vec(),
        },
        AnnotationTool::Blur => AnnotationKind::Blur {
            x0: params.start.0,
            y0: params.start.1,
            x1: params.cur.0,
            y1: params.cur.1,
            radius: blur_radius_for_stroke(params.stroke, sx),
        },
        AnnotationTool::Mosaic => {
            let block_size = mosaic_block_size_for_stroke(params.stroke, sx);
            if params.mosaic_brush_mode {
                AnnotationKind::MosaicStroke {
                    points: params.points.to_vec(),
                    brush_width: (params.stroke * 5.0 * sx).max(18.0),
                    block_size,
                }
            } else {
                AnnotationKind::Mosaic {
                    x0: params.start.0,
                    y0: params.start.1,
                    x1: params.cur.0,
                    y1: params.cur.1,
                    block_size,
                }
            }
        }
        AnnotationTool::SolidRedact => AnnotationKind::SolidRedact {
            x0: params.start.0,
            y0: params.start.1,
            x1: params.cur.0,
            y1: params.cur.1,
        },
        _ => return None,
    };
    Some(AnnotationItem {
        id: annotations.allocate_id(),
        color: params.color,
        stroke_width: params.stroke * sx,
        kind,
    })
}

/// Syncs inline `TextInput` typography (pixel-to-UI scaled font size + annotation color) cleanly
/// across both Screenshot Overlay and Pin Window editors.
pub fn sync_inline_text_input_style(
    text_input: &Entity<TextInput>,
    font_size_px: f32,
    color: RgbaColor,
    scale_x: f32,
    min_pt: f32,
    max_pt: f32,
    cx: &mut App,
) {
    let inv_sx = 1.0 / scale_x.max(0.01);
    let fs = (font_size_px * inv_sx).clamp(min_pt, max_pt);
    let color_hsla: Hsla = rgb(color.to_u32_rgb()).into();
    text_input.update(cx, |ti, cx| {
        ti.set_custom_style(Some(fs), Some(color_hsla), false, cx);
    });
}

/// Commits an edited or newly placed text annotation into `annotations`.
pub fn apply_committed_text_annotation(
    annotations: &mut AnnotationDocument,
    editing_text_id: &mut Option<AnnotationId>,
    pending_text_pos: &mut Option<(f32, f32)>,
    text: String,
    color: RgbaColor,
    stroke: f32,
    font_size: f32,
) {
    if let Some(edit_id) = editing_text_id.take() {
        *pending_text_pos = None;
        annotations.update_text_item(edit_id, text, color, font_size);
    } else if let Some((px_x, px_y)) = pending_text_pos.take() {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            annotations.add_item(
                color,
                stroke,
                AnnotationKind::Text {
                    x: px_x,
                    y: px_y,
                    text: trimmed.to_string(),
                    font_size: font_size.clamp(12.0, 96.0),
                },
            );
        }
    }
}

/// Origin and pixel-to-UI scale transform for [`paint_annotation_items`].
/// `source_origin` is the pixel-space origin of `source_image` (`(0.0, 0.0)` for single-image
/// pins/editors, or `(disp_phys.x, disp_phys.y)` for a monitor inside a virtual multi-monitor session).
#[derive(Debug, Clone, Copy)]
pub struct AnnotationViewport {
    pub origin_x: f32,
    pub origin_y: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    pub source_origin_x: f32,
    pub source_origin_y: f32,
    /// Optional UI-space clip bounds `(left, top, right, bottom)` for Spotlight dimming
    /// (matches active selection rectangle so spotlights never double-dim outside selection).
    pub clip_bounds: Option<(f32, f32, f32, f32)>,
}

/// Bundled render state for [`paint_annotation_items`] (eliminates `too_many_arguments`).
pub struct AnnotationPaintSpec<'a> {
    pub items: &'a [AnnotationItem],
    pub draft: Option<&'a AnnotationItem>,
    pub selected_id: Option<AnnotationId>,
    pub hovered_id: Option<AnnotationId>,
    pub viewport: AnnotationViewport,
    pub source_image: Option<&'a PixelBuffer>,
}

/// Shared vector preview renderer reused identically by Screenshot Overlay and Pin Window inline annotation.
/// Renders real pixel-averaged Mosaic/MosaicStroke, smooth frosted Gaussian Blur, Spotlight dimming,
/// circular zoomed Magnifier callouts, Polyline, Shapes (hollow & filled), Arrows, Brush, Highlighter,
/// SolidRedact, and Counters matching `flatten_annotations` 1:1.
pub fn paint_annotation_items(window: &mut Window, spec: AnnotationPaintSpec<'_>) {
    let AnnotationPaintSpec {
        items,
        draft,
        selected_id,
        hovered_id,
        viewport,
        source_image,
    } = spec;
    let AnnotationViewport {
        origin_x,
        origin_y,
        scale_x,
        scale_y,
        source_origin_x,
        source_origin_y,
        clip_bounds,
    } = viewport;
    let to_ui = |ix: f32, iy: f32| -> GpuiPoint<Pixels> {
        point(px(origin_x + ix * scale_x), px(origin_y + iy * scale_y))
    };

    // 1. Paint exact geometric Spotlight dimming veil (0.000px offset for any number of rect/ellipse spotlights).
    let spotlights: Vec<(f32, f32, f32, f32, bool, RgbaColor, f32)> = items
        .iter()
        .chain(draft)
        .filter_map(|item| match item.kind {
            AnnotationKind::Spotlight {
                x0,
                y0,
                x1,
                y1,
                ellipse,
            } => Some((x0, y0, x1, y1, ellipse, item.color, item.stroke_width)),
            _ => None,
        })
        .collect();
    if !spotlights.is_empty() {
        let win_sz = window.viewport_size();
        let vw = win_sz.width.as_f32();
        let vh = win_sz.height.as_f32();
        let (clip_l, clip_t, clip_r, clip_b) = clip_bounds
            .map(|(l, t, r, b)| {
                (
                    l.clamp(0.0, vw),
                    t.clamp(0.0, vh),
                    r.clamp(0.0, vw),
                    b.clamp(0.0, vh),
                )
            })
            .unwrap_or((0.0, 0.0, vw, vh));
        let veil = rgba(0x00000094);
        let holes: Vec<SpotlightHole> = spotlights
            .iter()
            .map(|&(x0, y0, x1, y1, ellipse, _, _)| SpotlightHole {
                left: origin_x + x0.min(x1) * scale_x,
                top: origin_y + y0.min(y1) * scale_y,
                right: origin_x + x0.max(x1) * scale_x,
                bottom: origin_y + y0.max(y1) * scale_y,
                ellipse,
            })
            .collect();
        for rect in compute_spotlight_veil_rects(clip_l, clip_t, clip_r, clip_b, &holes) {
            window.paint_quad(gpui::fill(
                Bounds::new(
                    point(px(rect.left), px(rect.top)),
                    gpui::size(px(rect.width), px(rect.height)),
                ),
                veil,
            ));
        }
        for &(x0, y0, x1, y1, ellipse, color, stroke) in &spotlights {
            let col: Hsla = rgba((color.to_u32_rgb() << 8) | u32::from(color.a)).into();
            let sw = (stroke * scale_x.min(scale_y)).clamp(1.5, 5.0);
            if ellipse {
                let cx = origin_x + (x0 + x1) * 0.5 * scale_x;
                let cy = origin_y + (y0 + y1) * 0.5 * scale_y;
                let rx = ((x1 - x0).abs() * 0.5 * scale_x).max(1.0);
                let ry = ((y1 - y0).abs() * 0.5 * scale_y).max(1.0);
                let mut builder = PathBuilder::stroke(px(sw));
                for i in 0..=40 {
                    let ang = (i as f32 / 40.0) * std::f32::consts::TAU;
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
            } else {
                let lx = origin_x + x0.min(x1) * scale_x;
                let ty = origin_y + y0.min(y1) * scale_y;
                let w = ((x1 - x0).abs() * scale_x).max(1.0);
                let h = ((y1 - y0).abs() * scale_y).max(1.0);
                window.paint_quad(gpui::quad(
                    Bounds::new(point(px(lx), px(ty)), gpui::size(px(w), px(h))),
                    px(2.0),
                    gpui::transparent_black(),
                    gpui::Edges::all(px(sw)),
                    col,
                    gpui::BorderStyle::Solid,
                ));
            }
        }
    }

    for (idx, item) in items.iter().chain(draft).enumerate() {
        let is_draft = idx >= items.len();
        let col: Hsla = rgba((item.color.to_u32_rgb() << 8) | u32::from(item.color.a)).into();
        let sw = (item.stroke_width * scale_x.min(scale_y)).max(1.2);

        match &item.kind {
            AnnotationKind::Spotlight { .. } => {}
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
            AnnotationKind::Polyline { points } | AnnotationKind::Brush { points } => {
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
                if is_draft && matches!(item.kind, AnnotationKind::Polyline { .. }) {
                    for &(vx, vy) in points {
                        let p = to_ui(vx, vy);
                        let dot = Bounds::new(
                            point(px(p.x.as_f32() - 3.5), px(p.y.as_f32() - 3.5)),
                            gpui::size(px(7.0), px(7.0)),
                        );
                        window.paint_quad(gpui::quad(
                            dot,
                            px(3.5),
                            rgb(0xFFFFFF),
                            gpui::Edges::all(px(1.5)),
                            col,
                            gpui::BorderStyle::Solid,
                        ));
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
            AnnotationKind::Blur {
                x0,
                y0,
                x1,
                y1,
                radius,
            } => {
                if let Some(src) = source_image {
                    let blocks = compute_blur_preview_blocks(
                        src,
                        *x0 - source_origin_x,
                        *y0 - source_origin_y,
                        *x1 - source_origin_x,
                        *y1 - source_origin_y,
                        *radius,
                        1800,
                    );
                    for b in &blocks {
                        let bx = origin_x + (b.x as f32 + source_origin_x) * scale_x;
                        let by = origin_y + (b.y as f32 + source_origin_y) * scale_y;
                        let bw = (b.width as f32 * scale_x).max(1.0);
                        let bh = (b.height as f32 * scale_y).max(1.0);
                        window.paint_quad(gpui::fill(
                            Bounds::new(
                                point(px(bx), px(by)),
                                gpui::size(px(bw + 0.6), px(bh + 0.6)),
                            ),
                            rgb(b.color.to_u32_rgb()),
                        ));
                    }
                }
                if is_draft {
                    let lx = origin_x + x0.min(*x1) * scale_x;
                    let ty = origin_y + y0.min(*y1) * scale_y;
                    let w = ((x1 - x0).abs() * scale_x).max(2.0);
                    let h = ((y1 - y0).abs() * scale_y).max(2.0);
                    window.paint_quad(gpui::quad(
                        Bounds::new(point(px(lx), px(ty)), gpui::size(px(w), px(h))),
                        px(2.0),
                        gpui::transparent_black(),
                        gpui::Edges::all(px(1.2)),
                        rgba(0x38BDF8DD),
                        gpui::BorderStyle::Dashed,
                    ));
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
                    let blocks = compute_mosaic_blocks(
                        src,
                        *x0 - source_origin_x,
                        *y0 - source_origin_y,
                        *x1 - source_origin_x,
                        *y1 - source_origin_y,
                        *block_size,
                        Some(2400),
                    );
                    let mut min_x = f32::MAX;
                    let mut min_y = f32::MAX;
                    let mut max_x = f32::MIN;
                    let mut max_y = f32::MIN;
                    for b in &blocks {
                        let bx = origin_x + (b.x as f32 + source_origin_x) * scale_x;
                        let by = origin_y + (b.y as f32 + source_origin_y) * scale_y;
                        let bw = (b.width as f32 * scale_x).max(1.0);
                        let bh = (b.height as f32 * scale_y).max(1.0);
                        min_x = min_x.min(bx);
                        min_y = min_y.min(by);
                        max_x = max_x.max(bx + bw);
                        max_y = max_y.max(by + bh);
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
                }
            }
            AnnotationKind::MosaicStroke {
                points,
                brush_width,
                block_size,
            } => {
                if let Some(src) = source_image {
                    let local_pts: Vec<(f32, f32)> = points
                        .iter()
                        .map(|&(px_x, px_y)| (px_x - source_origin_x, px_y - source_origin_y))
                        .collect();
                    let blocks = compute_mosaic_stroke_blocks(
                        src,
                        &local_pts,
                        *brush_width,
                        *block_size,
                        Some(2400),
                    );
                    for b in &blocks {
                        let bx = origin_x + (b.x as f32 + source_origin_x) * scale_x;
                        let by = origin_y + (b.y as f32 + source_origin_y) * scale_y;
                        let bw = (b.width as f32 * scale_x).max(1.0);
                        let bh = (b.height as f32 * scale_y).max(1.0);
                        window.paint_quad(gpui::fill(
                            Bounds::new(
                                point(px(bx), px(by)),
                                gpui::size(px(bw + 0.5), px(bh + 0.5)),
                            ),
                            rgb(b.color.to_u32_rgb()),
                        ));
                    }
                }
            }
            AnnotationKind::Magnifier {
                x0,
                y0,
                x1,
                y1,
                zoom,
            } => {
                let cx = origin_x + (*x0 + *x1) * 0.5 * scale_x;
                let cy = origin_y + (*y0 + *y1) * 0.5 * scale_y;
                let r =
                    (((x1 - x0).abs().min((y1 - y0).abs()) * 0.5) * scale_x.min(scale_y)).max(6.0);
                if let Some(src) = source_image
                    && let Some(patch) = extract_magnifier_callout_patch(
                        src,
                        *x0 - source_origin_x,
                        *y0 - source_origin_y,
                        *x1 - source_origin_x,
                        *y1 - source_origin_y,
                        *zoom,
                        36,
                    )
                {
                    let side = patch.width.max(1);
                    let cell = (r * 2.0) / side as f32;
                    let left = cx - r;
                    let top = cy - r;
                    for py in 0..side {
                        for px_i in 0..side {
                            let i = (py as usize * side as usize + px_i as usize) * 4;
                            if patch.rgba[i + 3] > 0 {
                                let c = ((patch.rgba[i] as u32) << 16)
                                    | ((patch.rgba[i + 1] as u32) << 8)
                                    | (patch.rgba[i + 2] as u32);
                                window.paint_quad(gpui::fill(
                                    Bounds::new(
                                        point(
                                            px(left + px_i as f32 * cell),
                                            px(top + py as f32 * cell),
                                        ),
                                        gpui::size(px(cell + 0.6), px(cell + 0.6)),
                                    ),
                                    rgb(c),
                                ));
                            }
                        }
                    }
                }
                let outer = Bounds::new(
                    point(px(cx - r - 1.5), px(cy - r - 1.5)),
                    gpui::size(px((r + 1.5) * 2.0), px((r + 1.5) * 2.0)),
                );
                window.paint_quad(gpui::quad(
                    outer,
                    px(r + 1.5),
                    gpui::transparent_black(),
                    gpui::Edges::all(px((sw + 1.5).clamp(2.5, 6.0))),
                    rgb(0xFFFFFF),
                    gpui::BorderStyle::Solid,
                ));
                let inner = Bounds::new(
                    point(px(cx - r), px(cy - r)),
                    gpui::size(px(r * 2.0), px(r * 2.0)),
                );
                window.paint_quad(gpui::quad(
                    inner,
                    px(r),
                    gpui::transparent_black(),
                    gpui::Edges::all(px(sw.clamp(1.8, 4.5))),
                    col,
                    gpui::BorderStyle::Solid,
                ));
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
            AnnotationKind::Text { .. } => {}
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
        } else if !is_draft && hovered_id == Some(item.id) {
            let (bx0, by0, bx1, by1) = item.bounding_box();
            let hb = Bounds::new(
                point(
                    px(origin_x + bx0 * scale_x - 2.0),
                    px(origin_y + by0 * scale_y - 2.0),
                ),
                gpui::size(
                    px(((bx1 - bx0) * scale_x + 4.0).max(8.0)),
                    px(((by1 - by0) * scale_y + 4.0).max(8.0)),
                ),
            );
            window.paint_quad(gpui::quad(
                hb,
                px(4.0),
                gpui::transparent_black(),
                gpui::Edges::all(px(1.3)),
                rgba(0x38BDF8CC),
                gpui::BorderStyle::Dashed,
            ));
        }
    }
}
