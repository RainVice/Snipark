use std::sync::{Arc, OnceLock};

use crate::annotation::{AnnotationDocument, AnnotationKind, RgbaColor};
use crate::model::PixelBuffer;

/// Optional host text rasterizer override for testing or custom font engines.
/// When `None` is passed to [`flatten_annotations`], the built-in system font rasterizer
/// (`resvg` + OS system fonts) renders full CJK/Latin glyphs crisply at original pixel resolution.
pub trait TextRasterizer {
    fn draw_text(
        &self,
        canvas: &mut PixelBuffer,
        x: f32,
        y: f32,
        text: &str,
        font_size: f32,
        color: RgbaColor,
    );
}

/// Flattens all vector annotations onto a copy of `base` strictly in original physical pixel space (`G03`).
/// `SolidRedact` renders fully opaque flat blocks so sensitive content cannot be recovered.
pub fn flatten_annotations(
    base: &PixelBuffer,
    doc: &AnnotationDocument,
    text_rasterizer: Option<&dyn TextRasterizer>,
) -> PixelBuffer {
    let mut out = base.clone();

    // 1. Apply Spotlight focus dimming first across the union of all spotlight cutouts so
    //    subsequent callouts, arrows, and text remain crisp and legible above the dimmed area.
    let spotlights: Vec<(f32, f32, f32, f32, bool, RgbaColor, f32)> = doc
        .items
        .iter()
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
        apply_spotlights(&mut out, &spotlights);
    }

    for item in &doc.items {
        match &item.kind {
            AnnotationKind::Spotlight { .. } => {}
            AnnotationKind::Blur {
                x0,
                y0,
                x1,
                y1,
                radius,
            } => {
                apply_gaussian_blur(&mut out, *x0, *y0, *x1, *y1, (*radius).clamp(2, 48));
            }
            AnnotationKind::Mosaic {
                x0,
                y0,
                x1,
                y1,
                block_size,
            } => {
                apply_mosaic(&mut out, *x0, *y0, *x1, *y1, (*block_size).max(4));
            }
            AnnotationKind::MosaicStroke {
                points,
                brush_width,
                block_size,
            } => {
                apply_mosaic_stroke(&mut out, points, *brush_width, (*block_size).max(4));
            }
            AnnotationKind::SolidRedact { x0, y0, x1, y1 } => {
                let opaque = RgbaColor::rgb(item.color.r, item.color.g, item.color.b);
                fill_rect(&mut out, *x0, *y0, *x1, *y1, opaque);
            }
            AnnotationKind::Magnifier {
                x0,
                y0,
                x1,
                y1,
                zoom,
            } => {
                apply_magnifier(
                    &mut out,
                    MagnifierSpec {
                        x0: *x0,
                        y0: *y0,
                        x1: *x1,
                        y1: *y1,
                        zoom: *zoom,
                        border_color: item.color,
                        stroke: item.stroke_width,
                    },
                );
            }
            AnnotationKind::Rect {
                x0,
                y0,
                x1,
                y1,
                filled,
            } => {
                if *filled {
                    fill_rect(&mut out, *x0, *y0, *x1, *y1, item.color);
                } else {
                    stroke_rect(&mut out, *x0, *y0, *x1, *y1, item.stroke_width, item.color);
                }
            }
            AnnotationKind::Ellipse {
                x0,
                y0,
                x1,
                y1,
                filled,
            } => {
                draw_ellipse(
                    &mut out,
                    EllipseSpec {
                        x0: *x0,
                        y0: *y0,
                        x1: *x1,
                        y1: *y1,
                        stroke: item.stroke_width,
                        filled: *filled,
                        color: item.color,
                    },
                );
            }
            AnnotationKind::Line { x0, y0, x1, y1 } => {
                draw_thick_line(&mut out, *x0, *y0, *x1, *y1, item.stroke_width, item.color);
            }
            AnnotationKind::Arrow { x0, y0, x1, y1 } => {
                draw_arrow(&mut out, *x0, *y0, *x1, *y1, item.stroke_width, item.color);
            }
            AnnotationKind::Polyline { points } | AnnotationKind::Brush { points } => {
                draw_polyline(&mut out, points, item.stroke_width, item.color);
            }
            AnnotationKind::Highlighter { points } => {
                let hi = RgbaColor::rgba(item.color.r, item.color.g, item.color.b, 92);
                draw_polyline(&mut out, points, (item.stroke_width * 3.5).max(12.0), hi);
            }
            AnnotationKind::Counter {
                x,
                y,
                number,
                radius,
            } => {
                draw_counter(&mut out, *x, *y, *radius, *number, item.color);
            }
            AnnotationKind::Text {
                x,
                y,
                text,
                font_size,
            } => {
                if let Some(raster) = text_rasterizer {
                    raster.draw_text(&mut out, *x, *y, text, *font_size, item.color);
                } else if !draw_system_font_text(&mut out, *x, *y, text, *font_size, item.color) {
                    draw_builtin_ascii_text(&mut out, *x, *y, text, *font_size, item.color);
                }
            }
        }
    }
    out
}

/// Optional visual presentation effects baked into exported / copied / pinned screenshots:
/// anti-aliased rounded corners (transparent outside radius) and smooth elevation drop shadow.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CaptureExportStyle {
    /// Corner radius in physical pixels (`0.0` = sharp rectangle).
    pub corner_radius_px: f32,
    /// When `true`, expands canvas with transparent padding and composites a soft drop shadow.
    pub shadow_enabled: bool,
    /// Elevation shadow blur spread in physical pixels (`4.0..=128.0`).
    pub shadow_blur_px: f32,
}

impl CaptureExportStyle {
    pub fn is_identity(self) -> bool {
        self.corner_radius_px <= 0.01 && !self.shadow_enabled
    }
}

#[inline]
fn sd_round_box(px: f32, py: f32, half_w: f32, half_h: f32, radius: f32) -> f32 {
    let qx = px.abs() - (half_w - radius);
    let qy = py.abs() - (half_h - radius);
    let out_dist = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let in_dist = qx.max(qy).min(0.0);
    out_dist + in_dist - radius
}

/// Applies anti-aliased SDF rounded corners and/or a transparent-margin elevation drop shadow
/// to `src`. Both shadow layers clamp negative SDF distances to `0.0` so the shadow attaches
/// seamlessly to the card perimeter with zero detached gap.
pub fn apply_export_style(src: &PixelBuffer, style: CaptureExportStyle) -> PixelBuffer {
    if src.width == 0 || src.height == 0 || style.is_identity() {
        return src.clone();
    }

    let half_w = src.width as f32 * 0.5;
    let half_h = src.height as f32 * 0.5;
    let radius = style.corner_radius_px.clamp(0.0, half_w.min(half_h));

    if !style.shadow_enabled {
        let mut out = src.clone();
        if radius <= 0.01 {
            return out;
        }
        let corner_span = (radius.ceil() as u32).saturating_add(2).min(src.width);
        let corner_h = (radius.ceil() as u32).saturating_add(2).min(src.height);
        let w = out.width;
        let h = out.height;
        let ranges_y = [0..corner_h, h.saturating_sub(corner_h)..h];
        let ranges_x = [0..corner_span, w.saturating_sub(corner_span)..w];
        for ry in &ranges_y {
            for y in ry.clone() {
                let sy = y as f32 + 0.5 - half_h;
                for rx in &ranges_x {
                    for x in rx.clone() {
                        let sx = x as f32 + 0.5 - half_w;
                        let sd = sd_round_box(sx, sy, half_w, half_h, radius);
                        let cov = (0.5 - sd).clamp(0.0, 1.0);
                        if cov < 0.999 {
                            let idx = (y as usize * w as usize + x as usize) * 4;
                            if cov <= 0.001 {
                                out.rgba[idx..idx + 4].copy_from_slice(&[0, 0, 0, 0]);
                            } else {
                                out.rgba[idx + 3] =
                                    ((out.rgba[idx + 3] as f32) * cov).round().clamp(0.0, 255.0)
                                        as u8;
                            }
                        }
                    }
                }
            }
        }
        return out;
    }

    let blur = style.shadow_blur_px.clamp(4.0, 128.0);
    let y_off = (blur * 0.30).round();
    let pad_x = (blur * 1.40).ceil().max(12.0) as u32;
    let pad_top = (blur * 1.15).ceil().max(10.0) as u32;
    let pad_bottom = (blur * 1.60 + y_off).ceil().max(16.0) as u32;

    let out_w = src.width.saturating_add(pad_x.saturating_mul(2));
    let out_h = src
        .height
        .saturating_add(pad_top)
        .saturating_add(pad_bottom);
    let mut out = PixelBuffer::solid(out_w, out_h, 0, 0, 0, 0);

    let center_x = pad_x as f32 + half_w;
    let center_y = pad_top as f32 + half_h;
    let amb_sigma_sq = (blur * 0.56).max(2.0).powi(2) * 2.0;
    let contact_sigma_sq = (blur * 0.20).max(1.5).powi(2) * 2.0;
    let contact_y_off = y_off * 0.25;
    let sh_rgb = [8.0_f32, 12.0_f32, 22.0_f32];

    let inner_x0 = pad_x.saturating_add(radius.ceil() as u32 + 1);
    let inner_x1 = pad_x
        .saturating_add(src.width)
        .saturating_sub(radius.ceil() as u32 + 1);
    let inner_y0 = pad_top.saturating_add(radius.ceil() as u32 + 1);
    let inner_y1 = pad_top
        .saturating_add(src.height)
        .saturating_sub(radius.ceil() as u32 + 1);

    for oy in 0..out_h {
        let sy = oy as f32 + 0.5 - center_y;
        let in_src_y = oy >= pad_top && oy < pad_top + src.height;
        let full_row_fast = oy >= inner_y0 && oy < inner_y1 && inner_x0 < inner_x1;

        for ox in 0..out_w {
            if full_row_fast && ox >= inner_x0 && ox < inner_x1 {
                let si = ((oy - pad_top) as usize * src.width as usize + (ox - pad_x) as usize) * 4;
                let di = (oy as usize * out_w as usize + ox as usize) * 4;
                if src.rgba[si + 3] == 255 {
                    out.rgba[di..di + 4].copy_from_slice(&src.rgba[si..si + 4]);
                    continue;
                }
            }

            let sx = ox as f32 + 0.5 - center_x;
            let sd_fg = sd_round_box(sx, sy, half_w, half_h, radius);
            let fg_cov = (0.5 - sd_fg).clamp(0.0, 1.0);

            let sd_amb = sd_round_box(sx, sy - y_off, half_w, half_h, radius).max(0.0);
            let amb_a = (-(sd_amb * sd_amb) / amb_sigma_sq).exp() * 0.34;
            let sd_con = sd_round_box(sx, sy - contact_y_off, half_w, half_h, radius).max(0.0);
            let con_a = (-(sd_con * sd_con) / contact_sigma_sq).exp() * 0.18;
            let sh_a = (amb_a + con_a).clamp(0.0, 0.50);

            let di = (oy as usize * out_w as usize + ox as usize) * 4;
            let (fg_r, fg_g, fg_b, src_a) =
                if fg_cov > 0.001 && in_src_y && ox >= pad_x && ox < pad_x + src.width {
                    let si =
                        ((oy - pad_top) as usize * src.width as usize + (ox - pad_x) as usize) * 4;
                    let a = (src.rgba[si + 3] as f32 / 255.0) * fg_cov;
                    (
                        src.rgba[si] as f32,
                        src.rgba[si + 1] as f32,
                        src.rgba[si + 2] as f32,
                        a,
                    )
                } else {
                    (0.0, 0.0, 0.0, 0.0)
                };

            let out_a = src_a + sh_a * (1.0 - src_a);
            if out_a <= 0.001 {
                continue;
            }
            let bg_w = sh_a * (1.0 - src_a);
            out.rgba[di] = ((fg_r * src_a + sh_rgb[0] * bg_w) / out_a)
                .round()
                .clamp(0.0, 255.0) as u8;
            out.rgba[di + 1] = ((fg_g * src_a + sh_rgb[1] * bg_w) / out_a)
                .round()
                .clamp(0.0, 255.0) as u8;
            out.rgba[di + 2] = ((fg_b * src_a + sh_rgb[2] * bg_w) / out_a)
                .round()
                .clamp(0.0, 255.0) as u8;
            out.rgba[di + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    out
}

/// Extracts a `(2*radius + 1) x (2*radius + 1)` pixel patch across all connected monitors in
/// OS virtual physical coordinates so the cursor loupe stays seamless right across display edges.
pub fn extract_virtual_magnifier_patch(
    displays: &[(crate::model::PixelRect, Arc<PixelBuffer>)],
    cx: i32,
    cy: i32,
    radius: i32,
) -> (PixelBuffer, RgbaColor) {
    let r = radius.clamp(2, 24);
    let side = (r * 2 + 1) as u32;
    let mut patch = PixelBuffer::solid(side, side, 16, 18, 24, 255);
    for dy in -r..=r {
        for dx in -r..=r {
            if let Some(px) = crate::model::sample_virtual_rgba(displays, cx + dx, cy + dy) {
                let di = (((dy + r) as u32) * side + ((dx + r) as u32)) as usize * 4;
                patch.rgba[di..di + 4].copy_from_slice(&px);
            }
        }
    }
    let center = crate::model::sample_virtual_rgba(displays, cx, cy).unwrap_or([16, 18, 24, 255]);
    (
        patch,
        RgbaColor::rgba(center[0], center[1], center[2], center[3]),
    )
}

#[inline]
fn blend_pixel(buf: &mut PixelBuffer, x: i32, y: i32, color: RgbaColor, coverage: f32) {
    if x < 0 || y < 0 || x >= buf.width as i32 || y >= buf.height as i32 {
        return;
    }
    let src_a = ((color.a as f32 / 255.0) * coverage).clamp(0.0, 1.0);
    if src_a <= 0.001 {
        return;
    }
    let idx = (y as usize * buf.width as usize + x as usize) * 4;
    if src_a >= 0.999 {
        buf.rgba[idx] = color.r;
        buf.rgba[idx + 1] = color.g;
        buf.rgba[idx + 2] = color.b;
        buf.rgba[idx + 3] = 255;
        return;
    }
    let inv_a = 1.0 - src_a;
    buf.rgba[idx] = (color.r as f32 * src_a + buf.rgba[idx] as f32 * inv_a)
        .round()
        .clamp(0.0, 255.0) as u8;
    buf.rgba[idx + 1] = (color.g as f32 * src_a + buf.rgba[idx + 1] as f32 * inv_a)
        .round()
        .clamp(0.0, 255.0) as u8;
    buf.rgba[idx + 2] = (color.b as f32 * src_a + buf.rgba[idx + 2] as f32 * inv_a)
        .round()
        .clamp(0.0, 255.0) as u8;
    buf.rgba[idx + 3] = 255;
}

fn fill_rect(buf: &mut PixelBuffer, x0: f32, y0: f32, x1: f32, y1: f32, color: RgbaColor) {
    let lx = x0.min(x1).floor().max(0.0) as i32;
    let rx = x0.max(x1).ceil().min(buf.width as f32) as i32;
    let ty = y0.min(y1).floor().max(0.0) as i32;
    let by = y0.max(y1).ceil().min(buf.height as f32) as i32;
    for y in ty..by {
        for x in lx..rx {
            blend_pixel(buf, x, y, color, 1.0);
        }
    }
}

fn stroke_rect(
    buf: &mut PixelBuffer,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    stroke: f32,
    color: RgbaColor,
) {
    let lx = x0.min(x1);
    let rx = x0.max(x1);
    let ty = y0.min(y1);
    let by = y0.max(y1);
    draw_thick_line(buf, lx, ty, rx, ty, stroke, color);
    draw_thick_line(buf, rx, ty, rx, by, stroke, color);
    draw_thick_line(buf, rx, by, lx, by, stroke, color);
    draw_thick_line(buf, lx, by, lx, ty, stroke, color);
}

#[derive(Clone, Copy)]
struct EllipseSpec {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    stroke: f32,
    filled: bool,
    color: RgbaColor,
}

fn draw_ellipse(buf: &mut PixelBuffer, spec: EllipseSpec) {
    let EllipseSpec {
        x0,
        y0,
        x1,
        y1,
        stroke,
        filled,
        color,
    } = spec;
    let rx = ((x1 - x0).abs() * 0.5).max(1.0);
    let ry = ((y1 - y0).abs() * 0.5).max(1.0);
    let cx = (x0 + x1) * 0.5;
    let cy = (y0 + y1) * 0.5;
    let half_s = (stroke * 0.5).max(0.5);

    let min_x = (cx - rx - half_s - 2.0).floor().max(0.0) as i32;
    let max_x = (cx + rx + half_s + 2.0).ceil().min(buf.width as f32) as i32;
    let min_y = (cy - ry - half_s - 2.0).floor().max(0.0) as i32;
    let max_y = (cy + ry + half_s + 2.0).ceil().min(buf.height as f32) as i32;

    for y in min_y..max_y {
        for x in min_x..max_x {
            let nx = (x as f32 + 0.5 - cx) / rx;
            let ny = (y as f32 + 0.5 - cy) / ry;
            let norm = (nx * nx + ny * ny).sqrt();
            // Approximate pixel distance from ellipse perimeter
            let grad_len = (nx * nx / (rx * rx) + ny * ny / (ry * ry)).sqrt().max(1e-5);
            let signed_dist = (norm - 1.0) / grad_len;
            let cov = if filled {
                (0.5 - signed_dist).clamp(0.0, 1.0)
            } else {
                (half_s + 0.5 - signed_dist.abs()).clamp(0.0, 1.0)
            };
            if cov > 0.01 {
                blend_pixel(buf, x, y, color, cov);
            }
        }
    }
}

fn draw_disc(buf: &mut PixelBuffer, cx: f32, cy: f32, radius: f32, color: RgbaColor) {
    let min_x = (cx - radius - 1.5).floor().max(0.0) as i32;
    let max_x = (cx + radius + 1.5).ceil().min(buf.width as f32) as i32;
    let min_y = (cy - radius - 1.5).floor().max(0.0) as i32;
    let max_y = (cy + radius + 1.5).ceil().min(buf.height as f32) as i32;
    for y in min_y..max_y {
        for x in min_x..max_x {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let d = (dx * dx + dy * dy).sqrt();
            let cov = (radius + 0.5 - d).clamp(0.0, 1.0);
            if cov > 0.01 {
                blend_pixel(buf, x, y, color, cov);
            }
        }
    }
}

fn draw_thick_line(
    buf: &mut PixelBuffer,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    stroke: f32,
    color: RgbaColor,
) {
    let half = (stroke * 0.5).max(0.5);
    let min_x = (x0.min(x1) - half - 1.5).floor().max(0.0) as i32;
    let max_x = (x0.max(x1) + half + 1.5).ceil().min(buf.width as f32) as i32;
    let min_y = (y0.min(y1) - half - 1.5).floor().max(0.0) as i32;
    let max_y = (y0.max(y1) + half + 1.5).ceil().min(buf.height as f32) as i32;

    let vx = x1 - x0;
    let vy = y1 - y0;
    let len_sq = vx * vx + vy * vy;

    for y in min_y..max_y {
        for x in min_x..max_x {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let t = if len_sq > 1e-4 {
                (((px - x0) * vx + (py - y0) * vy) / len_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let cx = x0 + t * vx;
            let cy = y0 + t * vy;
            let d = ((px - cx) * (px - cx) + (py - cy) * (py - cy)).sqrt();
            let cov = (half + 0.5 - d).clamp(0.0, 1.0);
            if cov > 0.01 {
                blend_pixel(buf, x, y, color, cov);
            }
        }
    }
}

fn draw_polyline(buf: &mut PixelBuffer, points: &[(f32, f32)], stroke: f32, color: RgbaColor) {
    if points.is_empty() {
        return;
    }
    if points.len() == 1 {
        draw_disc(buf, points[0].0, points[0].1, stroke * 0.5, color);
        return;
    }
    for win in points.windows(2) {
        draw_thick_line(buf, win[0].0, win[0].1, win[1].0, win[1].1, stroke, color);
    }
}

fn draw_arrow(
    buf: &mut PixelBuffer,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    stroke: f32,
    color: RgbaColor,
) {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1.0 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let head_len = (stroke * 4.5).clamp(12.0, 34.0).min(len * 0.65);
    let head_half_w = head_len * 0.58;

    let shaft_end_x = x1 - ux * (head_len * 0.72);
    let shaft_end_y = y1 - uy * (head_len * 0.72);
    draw_thick_line(buf, x0, y0, shaft_end_x, shaft_end_y, stroke, color);

    let px = -uy;
    let py = ux;
    let p1 = (x1, y1);
    let p2 = (
        x1 - ux * head_len + px * head_half_w,
        y1 - uy * head_len + py * head_half_w,
    );
    let p3 = (
        x1 - ux * head_len - px * head_half_w,
        y1 - uy * head_len - py * head_half_w,
    );
    fill_triangle(buf, p1, p2, p3, color);
}

fn fill_triangle(
    buf: &mut PixelBuffer,
    a: (f32, f32),
    b: (f32, f32),
    c: (f32, f32),
    color: RgbaColor,
) {
    let min_x = a.0.min(b.0).min(c.0).floor().max(0.0) as i32;
    let max_x = a.0.max(b.0).max(c.0).ceil().min(buf.width as f32) as i32;
    let min_y = a.1.min(b.1).min(c.1).floor().max(0.0) as i32;
    let max_y = a.1.max(b.1).max(c.1).ceil().min(buf.height as f32) as i32;

    let edge = |p: (f32, f32), q: (f32, f32), r: (f32, f32)| -> f32 {
        (r.0 - p.0) * (q.1 - p.1) - (r.1 - p.1) * (q.0 - p.0)
    };
    let area = edge(a, b, c);
    if area.abs() < 1e-4 {
        return;
    }
    let sign = if area > 0.0 { 1.0 } else { -1.0 };

    for y in min_y..max_y {
        for x in min_x..max_x {
            let p = (x as f32 + 0.5, y as f32 + 0.5);
            let w0 = edge(b, c, p) * sign;
            let w1 = edge(c, a, p) * sign;
            let w2 = edge(a, b, p) * sign;
            if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                blend_pixel(buf, x, y, color, 1.0);
            }
        }
    }
}

/// Single averaged-color mosaic tile in physical image pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MosaicBlock {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub color: RgbaColor,
}

/// Computes real pixel-averaged mosaic tiles covering `(x0, y0)..(x1, y1)` in `src`.
/// Shared by both live overlay/pin rendering and flattened image export so preview and output match 1:1.
/// Narrow 1D drags (e.g. swiping horizontally across a single line of text) automatically expand
/// to at least one `block_size` band centered on the drag so mosaic strokes are always immediately visible.
pub fn compute_mosaic_blocks(
    src: &PixelBuffer,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    block_size: u32,
    max_blocks: Option<usize>,
) -> Vec<MosaicBlock> {
    if src.width == 0 || src.height == 0 {
        return Vec::new();
    }
    let min_block = block_size.max(4);
    let min_span = min_block as f32;

    let raw_lx = x0.min(x1);
    let raw_rx = x0.max(x1);
    let raw_ty = y0.min(y1);
    let raw_by = y0.max(y1);

    let (adj_lx, adj_rx) = if raw_rx - raw_lx < min_span {
        let mid = (raw_lx + raw_rx) * 0.5;
        (mid - min_span * 0.5, mid + min_span * 0.5)
    } else {
        (raw_lx, raw_rx)
    };
    let (adj_ty, adj_by) = if raw_by - raw_ty < min_span {
        let mid = (raw_ty + raw_by) * 0.5;
        (mid - min_span * 0.5, mid + min_span * 0.5)
    } else {
        (raw_ty, raw_by)
    };

    let lx = adj_lx.floor().clamp(0.0, src.width as f32) as u32;
    let rx = adj_rx.ceil().clamp(0.0, src.width as f32) as u32;
    let ty = adj_ty.floor().clamp(0.0, src.height as f32) as u32;
    let by = adj_by.ceil().clamp(0.0, src.height as f32) as u32;
    if lx >= rx || ty >= by {
        return Vec::new();
    }

    let mut step = min_block;
    if let Some(limit) = max_blocks
        && limit > 0
    {
        let span_w = rx - lx;
        let span_h = by - ty;
        let bump = (min_block / 2).max(1);
        while (span_w.div_ceil(step) as usize).saturating_mul(span_h.div_ceil(step) as usize)
            > limit
        {
            step = step.saturating_add(bump);
        }
    }

    let est = ((rx - lx).div_ceil(step) as usize).saturating_mul((by - ty).div_ceil(step) as usize);
    let mut blocks = Vec::with_capacity(est);
    let mut y = ty;
    while y < by {
        let bh = (by - y).min(step);
        let mut x = lx;
        while x < rx {
            let bw = (rx - x).min(step);
            let (mut sr, mut sg, mut sb, mut count) = (0u64, 0u64, 0u64, 0u64);
            for py in y..y + bh {
                for px in x..x + bw {
                    let i = (py as usize * src.width as usize + px as usize) * 4;
                    sr += src.rgba[i] as u64;
                    sg += src.rgba[i + 1] as u64;
                    sb += src.rgba[i + 2] as u64;
                    count += 1;
                }
            }
            if let (Some(ar), Some(ag), Some(ab)) = (
                sr.checked_div(count),
                sg.checked_div(count),
                sb.checked_div(count),
            ) {
                blocks.push(MosaicBlock {
                    x,
                    y,
                    width: bw,
                    height: bh,
                    color: RgbaColor::rgb(ar as u8, ag as u8, ab as u8),
                });
            }
            x += step;
        }
        y += step;
    }
    blocks
}

fn apply_mosaic(buf: &mut PixelBuffer, x0: f32, y0: f32, x1: f32, y1: f32, block: u32) {
    let blocks = compute_mosaic_blocks(buf, x0, y0, x1, y1, block, None);
    for b in blocks {
        for py in b.y..b.y + b.height {
            for px in b.x..b.x + b.width {
                let i = (py as usize * buf.width as usize + px as usize) * 4;
                buf.rgba[i] = b.color.r;
                buf.rgba[i + 1] = b.color.g;
                buf.rgba[i + 2] = b.color.b;
                buf.rgba[i + 3] = 255;
            }
        }
    }
}

/// Computes unique pixel-averaged mosaic tiles intersected by a freehand brush stroke (`points`)
/// of width `brush_width`. Shared 1:1 between live GPUI preview and flattened PNG export.
pub fn compute_mosaic_stroke_blocks(
    src: &PixelBuffer,
    points: &[(f32, f32)],
    brush_width: f32,
    block_size: u32,
    max_blocks: Option<usize>,
) -> Vec<MosaicBlock> {
    if src.width == 0 || src.height == 0 || points.is_empty() {
        return Vec::new();
    }
    let step = block_size.max(4);
    let half_brush = (brush_width * 0.5).max(step as f32 * 0.65);
    let cols = src.width.div_ceil(step);
    let rows = src.height.div_ceil(step);

    let mut touched = std::collections::BTreeSet::<(u32, u32)>::new();
    let mut stamp_point = |px: f32, py: f32| {
        let cx0 = ((px - half_brush).floor().max(0.0) as u32 / step).min(cols.saturating_sub(1));
        let cx1 = ((px + half_brush).ceil().max(0.0) as u32 / step).min(cols.saturating_sub(1));
        let cy0 = ((py - half_brush).floor().max(0.0) as u32 / step).min(rows.saturating_sub(1));
        let cy1 = ((py + half_brush).ceil().max(0.0) as u32 / step).min(rows.saturating_sub(1));
        for gy in cy0..=cy1 {
            for gx in cx0..=cx1 {
                let bx = (gx * step) as f32 + (step as f32) * 0.5;
                let by = (gy * step) as f32 + (step as f32) * 0.5;
                let dx = bx - px;
                let dy = by - py;
                if dx * dx + dy * dy <= (half_brush + step as f32 * 0.45).powi(2) {
                    touched.insert((gx, gy));
                }
            }
        }
    };

    if points.len() == 1 {
        stamp_point(points[0].0, points[0].1);
    } else {
        let sample_spacing = (step as f32 * 0.5).max(3.0);
        for seg in points.windows(2) {
            let (x0, y0) = seg[0];
            let (x1, y1) = seg[1];
            let dist = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
            let steps = (dist / sample_spacing).ceil().max(1.0) as usize;
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                stamp_point(x0 + (x1 - x0) * t, y0 + (y1 - y0) * t);
            }
        }
    }

    let limit = max_blocks.unwrap_or(usize::MAX);
    let mut blocks = Vec::with_capacity(touched.len().min(limit));
    for (gx, gy) in touched.into_iter().take(limit) {
        let x = gx * step;
        let y = gy * step;
        if x >= src.width || y >= src.height {
            continue;
        }
        let bw = (src.width - x).min(step);
        let bh = (src.height - y).min(step);
        let (mut sr, mut sg, mut sb, mut cnt) = (0u64, 0u64, 0u64, 0u64);
        for py in y..y + bh {
            for px in x..x + bw {
                let i = (py as usize * src.width as usize + px as usize) * 4;
                sr += src.rgba[i] as u64;
                sg += src.rgba[i + 1] as u64;
                sb += src.rgba[i + 2] as u64;
                cnt += 1;
            }
        }
        if let (Some(ar), Some(ag), Some(ab)) = (
            sr.checked_div(cnt),
            sg.checked_div(cnt),
            sb.checked_div(cnt),
        ) {
            blocks.push(MosaicBlock {
                x,
                y,
                width: bw,
                height: bh,
                color: RgbaColor::rgb(ar as u8, ag as u8, ab as u8),
            });
        }
    }
    blocks
}

fn apply_mosaic_stroke(buf: &mut PixelBuffer, points: &[(f32, f32)], brush_width: f32, block: u32) {
    let blocks = compute_mosaic_stroke_blocks(buf, points, brush_width, block, None);
    for b in blocks {
        for py in b.y..b.y + b.height {
            for px in b.x..b.x + b.width {
                let i = (py as usize * buf.width as usize + px as usize) * 4;
                buf.rgba[i] = b.color.r;
                buf.rgba[i + 1] = b.color.g;
                buf.rgba[i + 2] = b.color.b;
                buf.rgba[i + 3] = 255;
            }
        }
    }
}

/// Fast O(W*H) 3-pass separable box blur approximating a true Gaussian kernel on `[x0..x1, y0..y1]`.
pub fn apply_gaussian_blur(buf: &mut PixelBuffer, x0: f32, y0: f32, x1: f32, y1: f32, radius: u32) {
    if buf.width == 0 || buf.height == 0 {
        return;
    }
    let lx = x0.min(x1).floor().clamp(0.0, buf.width as f32) as usize;
    let rx = x0.max(x1).ceil().clamp(0.0, buf.width as f32) as usize;
    let ty = y0.min(y1).floor().clamp(0.0, buf.height as f32) as usize;
    let by = y0.max(y1).ceil().clamp(0.0, buf.height as f32) as usize;
    let rw = rx.saturating_sub(lx);
    let rh = by.saturating_sub(ty);
    if rw < 2 || rh < 2 {
        return;
    }

    let r = (radius as usize).clamp(1, 36);
    let stride = buf.width as usize;
    let mut work = vec![0u8; rw * rh * 4];
    let mut scratch = vec![0u8; rw * rh * 4];
    for row in 0..rh {
        let si = ((ty + row) * stride + lx) * 4;
        let di = row * rw * 4;
        work[di..di + rw * 4].copy_from_slice(&buf.rgba[si..si + rw * 4]);
    }

    // 3 separable passes approximate a Gaussian bell curve closely with O(1) cost per pixel.
    for _ in 0..3 {
        // Horizontal sliding-window sum
        let hr = r.min(rw - 1);
        let win = (2 * hr + 1) as u32;
        for y in 0..rh {
            let row = y * rw;
            let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
            for dx in -(hr as isize)..=(hr as isize) {
                let sx = dx.clamp(0, (rw - 1) as isize) as usize;
                let i = (row + sx) * 4;
                sr += work[i] as u32;
                sg += work[i + 1] as u32;
                sb += work[i + 2] as u32;
            }
            for x in 0..rw {
                let di = (row + x) * 4;
                scratch[di] = (sr / win) as u8;
                scratch[di + 1] = (sg / win) as u8;
                scratch[di + 2] = (sb / win) as u8;
                scratch[di + 3] = work[di + 3];

                let sub_x = x.saturating_sub(hr);
                let add_x = (x + hr + 1).min(rw - 1);
                let si_sub = (row + sub_x) * 4;
                let si_add = (row + add_x) * 4;
                sr = sr + work[si_add] as u32 - work[si_sub] as u32;
                sg = sg + work[si_add + 1] as u32 - work[si_sub + 1] as u32;
                sb = sb + work[si_add + 2] as u32 - work[si_sub + 2] as u32;
            }
        }

        // Vertical sliding-window sum
        let vr = r.min(rh - 1);
        let vwin = (2 * vr + 1) as u32;
        for x in 0..rw {
            let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
            for dy in -(vr as isize)..=(vr as isize) {
                let sy = dy.clamp(0, (rh - 1) as isize) as usize;
                let i = (sy * rw + x) * 4;
                sr += scratch[i] as u32;
                sg += scratch[i + 1] as u32;
                sb += scratch[i + 2] as u32;
            }
            for y in 0..rh {
                let di = (y * rw + x) * 4;
                work[di] = (sr / vwin) as u8;
                work[di + 1] = (sg / vwin) as u8;
                work[di + 2] = (sb / vwin) as u8;
                work[di + 3] = scratch[di + 3];

                let sub_y = y.saturating_sub(vr);
                let add_y = (y + vr + 1).min(rh - 1);
                let si_sub = (sub_y * rw + x) * 4;
                let si_add = (add_y * rw + x) * 4;
                sr = sr + scratch[si_add] as u32 - scratch[si_sub] as u32;
                sg = sg + scratch[si_add + 1] as u32 - scratch[si_sub + 1] as u32;
                sb = sb + scratch[si_add + 2] as u32 - scratch[si_sub + 2] as u32;
            }
        }
    }

    for row in 0..rh {
        let di = ((ty + row) * stride + lx) * 4;
        let si = row * rw * 4;
        buf.rgba[di..di + rw * 4].copy_from_slice(&work[si..si + rw * 4]);
    }
}

/// Computes smooth blurred fine-grid cells for zero-GPU-churn live GPUI preview of `Blur` annotations.
pub fn compute_blur_preview_blocks(
    src: &PixelBuffer,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radius: u32,
    max_blocks: usize,
) -> Vec<MosaicBlock> {
    if src.width == 0 || src.height == 0 || max_blocks == 0 {
        return Vec::new();
    }
    let lx = x0.min(x1).floor().clamp(0.0, src.width as f32) as u32;
    let rx = x0.max(x1).ceil().clamp(0.0, src.width as f32) as u32;
    let ty = y0.min(y1).floor().clamp(0.0, src.height as f32) as u32;
    let by = y0.max(y1).ceil().clamp(0.0, src.height as f32) as u32;
    let rw = rx.saturating_sub(lx);
    let rh = by.saturating_sub(ty);
    if rw < 2 || rh < 2 {
        return Vec::new();
    }

    let area = (rw as f32) * (rh as f32);
    let cell = (area / max_blocks.max(16) as f32).sqrt().ceil().max(3.0) as u32;
    let gw = rw.div_ceil(cell).max(2);
    let gh = rh.div_ceil(cell).max(2);

    // Downsample region into compact grid, apply true Gaussian blur on grid, emit smooth cells!
    let mut mini = PixelBuffer::solid(gw, gh, 0, 0, 0, 255);
    for gy in 0..gh {
        let py = (ty + gy * cell + cell / 2).min(src.height - 1) as i32;
        for gx in 0..gw {
            let px = (lx + gx * cell + cell / 2).min(src.width - 1) as i32;
            let p = src.sample_rgba(px, py);
            let di = (gy as usize * gw as usize + gx as usize) * 4;
            mini.rgba[di..di + 4].copy_from_slice(&p);
        }
    }
    let grid_r = ((radius as f32 / cell as f32).round() as u32).clamp(1, 12);
    apply_gaussian_blur(&mut mini, 0.0, 0.0, gw as f32, gh as f32, grid_r);

    let mut out = Vec::with_capacity((gw * gh) as usize);
    for gy in 0..gh {
        let y = ty + gy * cell;
        let bh = (by - y).min(cell);
        for gx in 0..gw {
            let x = lx + gx * cell;
            let bw = (rx - x).min(cell);
            let i = (gy as usize * gw as usize + gx as usize) * 4;
            out.push(MosaicBlock {
                x,
                y,
                width: bw,
                height: bh,
                color: RgbaColor::rgb(mini.rgba[i], mini.rgba[i + 1], mini.rgba[i + 2]),
            });
        }
    }
    out
}

fn apply_spotlights(
    buf: &mut PixelBuffer,
    spotlights: &[(f32, f32, f32, f32, bool, RgbaColor, f32)],
) {
    let w = buf.width as usize;
    let h = buf.height as usize;
    let dim_alpha = 0.58f32;
    let keep = 1.0 - dim_alpha;

    for y in 0..h {
        let py = y as f32 + 0.5;
        for x in 0..w {
            let px = x as f32 + 0.5;
            let inside_any = spotlights.iter().any(|&(x0, y0, x1, y1, ellipse, _, _)| {
                let lx = x0.min(x1);
                let rx = x0.max(x1);
                let ty = y0.min(y1);
                let by = y0.max(y1);
                if ellipse {
                    let cx = (lx + rx) * 0.5;
                    let cy = (ty + by) * 0.5;
                    let rad_x = ((rx - lx) * 0.5).max(1.0);
                    let rad_y = ((by - ty) * 0.5).max(1.0);
                    let nx = (px - cx) / rad_x;
                    let ny = (py - cy) / rad_y;
                    nx * nx + ny * ny <= 1.0
                } else {
                    px >= lx && px <= rx && py >= ty && py <= by
                }
            });
            if !inside_any {
                let i = (y * w + x) * 4;
                buf.rgba[i] = (buf.rgba[i] as f32 * keep).round() as u8;
                buf.rgba[i + 1] = (buf.rgba[i + 1] as f32 * keep).round() as u8;
                buf.rgba[i + 2] = (buf.rgba[i + 2] as f32 * keep).round() as u8;
            }
        }
    }

    for &(x0, y0, x1, y1, ellipse, color, stroke) in spotlights {
        let s = stroke.clamp(1.5, 6.0);
        if ellipse {
            draw_ellipse(
                buf,
                EllipseSpec {
                    x0,
                    y0,
                    x1,
                    y1,
                    stroke: s,
                    filled: false,
                    color,
                },
            );
        } else {
            stroke_rect(buf, x0, y0, x1, y1, s, color);
        }
    }
}

/// Normalized spotlight cutout in UI logical coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpotlightHole {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub ellipse: bool,
}

/// Exact non-overlapping dimmed rectangle belonging to the complement of all spotlight cutouts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpotlightVeilRect {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// Computes an exact, non-overlapping partition of `clip` minus the union of all `holes`:
/// - Any number of rectangular spotlights (`!ellipse`) use exact coordinate compression
///   (`0.000px` edge error, zero overlap double-darkening, O(N) horizontal bands).
/// - Any Y-span intersecting an elliptical spotlight (`ellipse`) is subdivided into crisp
///   `1.5px` analytic horizontal scanline strips subtracting the exact chord intervals.
pub fn compute_spotlight_veil_rects(
    clip_l: f32,
    clip_t: f32,
    clip_r: f32,
    clip_b: f32,
    holes: &[SpotlightHole],
) -> Vec<SpotlightVeilRect> {
    if clip_r <= clip_l + 1e-3 || clip_b <= clip_t + 1e-3 {
        return Vec::new();
    }
    if holes.is_empty() {
        return vec![SpotlightVeilRect {
            left: clip_l,
            top: clip_t,
            width: clip_r - clip_l,
            height: clip_b - clip_t,
        }];
    }

    let mut ys = Vec::with_capacity(holes.len() * 2 + 2);
    ys.push(clip_t);
    ys.push(clip_b);
    for h in holes {
        let ty = h.top.min(h.bottom).clamp(clip_t, clip_b);
        let by = h.top.max(h.bottom).clamp(clip_t, clip_b);
        ys.push(ty);
        ys.push(by);
    }
    ys.sort_by(f32::total_cmp);
    ys.dedup_by(|a, b| (*a - *b).abs() <= 1e-3);

    let mut bands: Vec<(f32, f32)> = Vec::new();
    for pair in ys.windows(2) {
        let a = pair[0];
        let b = pair[1];
        if b - a <= 1e-3 {
            continue;
        }
        let has_ellipse = holes.iter().any(|h| {
            h.ellipse && {
                let ty = h.top.min(h.bottom);
                let by = h.top.max(h.bottom);
                ty < b - 1e-3 && by > a + 1e-3
            }
        });
        if !has_ellipse {
            bands.push((a, b));
        } else {
            let steps = (((b - a) / 1.5).ceil().max(1.0) as usize).min(1200);
            let dh = (b - a) / steps as f32;
            for i in 0..steps {
                let y0 = a + i as f32 * dh;
                let y1 = if i + 1 == steps {
                    b
                } else {
                    a + (i + 1) as f32 * dh
                };
                if y1 - y0 > 1e-3 {
                    bands.push((y0, y1));
                }
            }
        }
    }

    let mut out = Vec::with_capacity(bands.len() * 2);
    let mut covered: Vec<(f32, f32)> = Vec::with_capacity(holes.len());
    let mut merged: Vec<(f32, f32)> = Vec::with_capacity(holes.len());

    for (y0, y1) in bands {
        let ym = 0.5 * (y0 + y1);
        covered.clear();
        for h in holes {
            let lx = h.left.min(h.right);
            let rx = h.left.max(h.right);
            let ty = h.top.min(h.bottom);
            let by = h.top.max(h.bottom);
            if ym < ty || ym > by || rx <= lx + 1e-3 || by <= ty + 1e-3 {
                continue;
            }
            if h.ellipse {
                let cx = 0.5 * (lx + rx);
                let cy = 0.5 * (ty + by);
                let rad_x = (0.5 * (rx - lx)).max(0.5);
                let rad_y = (0.5 * (by - ty)).max(0.5);
                let ny = (ym - cy) / rad_y;
                if ny.abs() < 1.0 {
                    let half = rad_x * (1.0 - ny * ny).sqrt();
                    let ax = (cx - half).clamp(clip_l, clip_r);
                    let bx = (cx + half).clamp(clip_l, clip_r);
                    if bx > ax + 1e-3 {
                        covered.push((ax, bx));
                    }
                }
            } else {
                let ax = lx.clamp(clip_l, clip_r);
                let bx = rx.clamp(clip_l, clip_r);
                if bx > ax + 1e-3 {
                    covered.push((ax, bx));
                }
            }
        }

        if covered.is_empty() {
            out.push(SpotlightVeilRect {
                left: clip_l,
                top: y0,
                width: clip_r - clip_l,
                height: y1 - y0,
            });
            continue;
        }

        covered.sort_by(|a, b| a.0.total_cmp(&b.0));
        merged.clear();
        for (ax, bx) in covered.iter().copied() {
            if let Some(last) = merged.last_mut()
                && ax <= last.1 + 1e-3
            {
                last.1 = last.1.max(bx);
            } else {
                merged.push((ax, bx));
            }
        }

        let mut cursor = clip_l;
        for &(ax, bx) in &merged {
            if ax > cursor + 1e-3 {
                out.push(SpotlightVeilRect {
                    left: cursor,
                    top: y0,
                    width: ax - cursor,
                    height: y1 - y0,
                });
            }
            cursor = cursor.max(bx);
        }
        if clip_r > cursor + 1e-3 {
            out.push(SpotlightVeilRect {
                left: cursor,
                top: y0,
                width: clip_r - cursor,
                height: y1 - y0,
            });
        }
    }

    out
}

#[derive(Clone, Copy)]
struct MagnifierSpec {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    zoom: f32,
    border_color: RgbaColor,
    stroke: f32,
}

fn apply_magnifier(buf: &mut PixelBuffer, spec: MagnifierSpec) {
    let MagnifierSpec {
        x0,
        y0,
        x1,
        y1,
        zoom,
        border_color,
        stroke,
    } = spec;
    let cx = (x0 + x1) * 0.5;
    let cy = (y0 + y1) * 0.5;
    let radius = ((x1 - x0).abs().min((y1 - y0).abs()) * 0.5).max(8.0);
    let z = zoom.clamp(1.5, 4.0);
    let snapshot = buf.clone();

    let min_x = (cx - radius - 1.0).floor().max(0.0) as i32;
    let max_x = (cx + radius + 1.0).ceil().min(buf.width as f32) as i32;
    let min_y = (cy - radius - 1.0).floor().max(0.0) as i32;
    let max_y = (cy + radius + 1.0).ceil().min(buf.height as f32) as i32;

    for y in min_y..max_y {
        for x in min_x..max_x {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let d = (dx * dx + dy * dy).sqrt();
            if d <= radius {
                let sx = cx + dx / z;
                let sy = cy + dy / z;
                let px = sample_bilinear(&snapshot, sx, sy);
                let cov = (radius + 0.5 - d).clamp(0.0, 1.0);
                blend_pixel(buf, x, y, RgbaColor::rgba(px[0], px[1], px[2], 255), cov);
            }
        }
    }

    let sw = stroke.clamp(2.0, 8.0);
    draw_ellipse(
        buf,
        EllipseSpec {
            x0: cx - radius - 1.5,
            y0: cy - radius - 1.5,
            x1: cx + radius + 1.5,
            y1: cy + radius + 1.5,
            stroke: sw + 2.0,
            filled: false,
            color: RgbaColor::rgb(255, 255, 255),
        },
    );
    draw_ellipse(
        buf,
        EllipseSpec {
            x0: cx - radius,
            y0: cy - radius,
            x1: cx + radius,
            y1: cy + radius,
            stroke: sw,
            filled: false,
            color: border_color,
        },
    );
}

/// Extracts a compact circular-magnified preview grid (`<= max_side x max_side`) for crisp real-time
/// GPUI canvas rendering of `AnnotationKind::Magnifier` without per-frame GPU textures.
pub fn extract_magnifier_callout_patch(
    src: &PixelBuffer,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    zoom: f32,
    max_side: u32,
) -> Option<PixelBuffer> {
    if src.width == 0 || src.height == 0 {
        return None;
    }
    let cx = (x0 + x1) * 0.5;
    let cy = (y0 + y1) * 0.5;
    let radius = (x1 - x0).abs().min((y1 - y0).abs()) * 0.5;
    if radius < 4.0 {
        return None;
    }
    let side = max_side.clamp(12, 48);
    let z = zoom.clamp(1.5, 4.0);
    let mut patch = PixelBuffer::solid(side, side, 0, 0, 0, 0);
    for gy in 0..side {
        let ny = ((gy as f32 + 0.5) / side as f32) * 2.0 - 1.0;
        for gx in 0..side {
            let nx = ((gx as f32 + 0.5) / side as f32) * 2.0 - 1.0;
            if nx * nx + ny * ny <= 1.0 {
                let sx = cx + (nx * radius) / z;
                let sy = cy + (ny * radius) / z;
                let px = sample_bilinear(src, sx, sy);
                let di = (gy as usize * side as usize + gx as usize) * 4;
                patch.rgba[di] = px[0];
                patch.rgba[di + 1] = px[1];
                patch.rgba[di + 2] = px[2];
                patch.rgba[di + 3] = 255;
            }
        }
    }
    Some(patch)
}

fn sample_bilinear(src: &PixelBuffer, x: f32, y: f32) -> [u8; 4] {
    if src.width == 0 || src.height == 0 {
        return [0, 0, 0, 255];
    }
    let cx = (x - 0.5).clamp(0.0, (src.width - 1) as f32);
    let cy = (y - 0.5).clamp(0.0, (src.height - 1) as f32);
    let x0 = cx.floor() as i32;
    let y0 = cy.floor() as i32;
    let x1 = (x0 + 1).min((src.width - 1) as i32);
    let y1 = (y0 + 1).min((src.height - 1) as i32);
    let fx = cx - x0 as f32;
    let fy = cy - y0 as f32;

    let p00 = src.sample_rgba(x0, y0);
    let p10 = src.sample_rgba(x1, y0);
    let p01 = src.sample_rgba(x0, y1);
    let p11 = src.sample_rgba(x1, y1);

    let mut out = [0u8; 4];
    for c in 0..3 {
        let top = p00[c] as f32 * (1.0 - fx) + p10[c] as f32 * fx;
        let bot = p01[c] as f32 * (1.0 - fx) + p11[c] as f32 * fx;
        out[c] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
    }
    out[3] = 255;
    out
}

fn draw_counter(
    buf: &mut PixelBuffer,
    cx: f32,
    cy: f32,
    radius: f32,
    number: u32,
    color: RgbaColor,
) {
    draw_disc(buf, cx, cy, radius + 1.5, RgbaColor::rgb(255, 255, 255));
    draw_disc(buf, cx, cy, radius, color);
    let label = number.to_string();
    let luma = 0.299 * color.r as f32 + 0.587 * color.g as f32 + 0.114 * color.b as f32;
    let ink = if luma > 180.0 {
        RgbaColor::rgb(17, 24, 39)
    } else {
        RgbaColor::rgb(255, 255, 255)
    };
    let font_size = (radius * 1.15).max(10.0);
    let scale = (font_size / 7.0).max(1.0);
    let text_w = label.len() as f32 * 6.0 * scale - scale;
    let text_h = 7.0 * scale;
    draw_builtin_ascii_text(
        buf,
        cx - text_w * 0.5,
        cy - text_h * 0.5,
        &label,
        font_size,
        ink,
    );
}

/// Crisp 5x7 bitmap fallback font for counter digits and headless ASCII text rendering.
fn draw_builtin_ascii_text(
    buf: &mut PixelBuffer,
    x: f32,
    y: f32,
    text: &str,
    font_size: f32,
    color: RgbaColor,
) {
    let scale = (font_size / 7.0).round().max(1.0) as i32;
    let mut cur_x = x.round() as i32;
    let mut cur_y = y.round() as i32;
    let origin_x = cur_x;

    for ch in text.chars() {
        if ch == '\n' {
            cur_x = origin_x;
            cur_y += 9 * scale;
            continue;
        }
        let glyph = glyph_5x7(ch);
        for (row_idx, &bits) in glyph.iter().enumerate() {
            for col in 0..5 {
                if (bits >> (4 - col)) & 1 == 1 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            blend_pixel(
                                buf,
                                cur_x + col * scale + sx,
                                cur_y + row_idx as i32 * scale + sy,
                                color,
                                1.0,
                            );
                        }
                    }
                }
            }
        }
        cur_x += 6 * scale;
    }
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
        ],
        '3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
        ],
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        'J' => [
            0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        ' ' => [0; 7],
        '-' => [0, 0, 0, 0b11111, 0, 0, 0],
        '.' => [0, 0, 0, 0, 0, 0b01100, 0b01100],
        ':' => [0, 0b01100, 0b01100, 0, 0b01100, 0b01100, 0],
        '#' => [0b01010, 0b11111, 0b01010, 0b01010, 0b11111, 0b01010, 0],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0, 0b00100],
        _ => [
            0b11110, 0b10010, 0b10010, 0b10010, 0b10010, 0b10010, 0b11110,
        ],
    }
}

fn system_font_db() -> Arc<resvg::usvg::fontdb::Database> {
    static DB: OnceLock<Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    })
    .clone()
}

fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c < ' ' && c != '\t' && c != '\n' && c != '\r' => {}
            _ => out.push(ch),
        }
    }
    out
}

/// Renders text (including CJK, symbols, and Latin) via the system font database and `resvg`.
/// Returns `false` if no system fonts are installed so the caller can fall back to the 5×7 bitmap.
fn draw_system_font_text(
    canvas: &mut PixelBuffer,
    x: f32,
    y: f32,
    text: &str,
    font_size: f32,
    color: RgbaColor,
) -> bool {
    if text.is_empty() || canvas.width == 0 || canvas.height == 0 {
        return true;
    }
    let fontdb = system_font_db();
    if fontdb.is_empty() {
        return false;
    }

    let fs = font_size.clamp(10.0, 256.0);
    let line_h = fs * 1.32;
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return true;
    }

    let pad = 6i32;
    let ox = (x.floor() as i32 - pad).clamp(0, canvas.width as i32 - 1);
    let oy = (y.floor() as i32 - pad).clamp(0, canvas.height as i32 - 1);
    let max_chars = lines.iter().map(|l| l.chars().count()).max().unwrap_or(1) as f32;
    let est_w = ((max_chars * fs * 1.15) + fs * 2.0).ceil() as i32 + pad * 2;
    let est_h = ((lines.len() as f32 * line_h) + fs * 0.8).ceil() as i32 + pad * 2;

    let avail_w = (canvas.width as i32 - ox).max(0);
    let avail_h = (canvas.height as i32 - oy).max(0);
    let pw = est_w.min(avail_w).clamp(1, 4096) as u32;
    let ph = est_h.min(avail_h).clamp(1, 4096) as u32;

    let local_x = x - ox as f32;
    let local_y = y - oy as f32;
    let fill_hex = color.to_hex();
    let opacity = (color.a as f32 / 255.0).clamp(0.0, 1.0);
    let families = "PingFang SC, Hiragino Sans GB, Microsoft YaHei UI, Microsoft YaHei, Noto Sans CJK SC, WenQuanYi Zen Hei, Segoe UI, SF Pro Text, Helvetica Neue, DejaVu Sans, sans-serif";

    let mut tspans = String::new();
    for (idx, line) in lines.iter().enumerate() {
        let baseline_y = local_y + fs * 0.92 + (idx as f32) * line_h;
        let esc = escape_xml(line);
        // Subtle dark offset copy for high contrast over bright captures
        tspans.push_str(&format!(
            "<text x=\"{:.1}\" y=\"{:.1}\" fill=\"#000000\" fill-opacity=\"{:.2}\" font-family=\"{}\" font-size=\"{:.1}\" font-weight=\"600\" xml:space=\"preserve\">{}</text>",
            local_x + 1.0,
            baseline_y + 1.0,
            opacity * 0.55,
            families,
            fs,
            esc
        ));
        tspans.push_str(&format!(
            "<text x=\"{:.1}\" y=\"{:.1}\" fill=\"{}\" fill-opacity=\"{:.2}\" font-family=\"{}\" font-size=\"{:.1}\" font-weight=\"600\" xml:space=\"preserve\">{}</text>",
            local_x, baseline_y, fill_hex, opacity, families, fs, esc
        ));
    }

    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{pw}\" height=\"{ph}\" viewBox=\"0 0 {pw} {ph}\">{tspans}</svg>"
    );
    let opts = resvg::usvg::Options {
        fontdb,
        ..Default::default()
    };
    let Ok(tree) = resvg::usvg::Tree::from_str(&svg, &opts) else {
        return false;
    };
    let Some(mut pixmap) = resvg::tiny_skia::Pixmap::new(pw, ph) else {
        return false;
    };
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );

    let src = pixmap.data();
    let mut painted_any = false;
    for py in 0..ph as usize {
        let dy = oy as usize + py;
        if dy >= canvas.height as usize {
            break;
        }
        for px in 0..pw as usize {
            let dx = ox as usize + px;
            if dx >= canvas.width as usize {
                break;
            }
            let si = (py * pw as usize + px) * 4;
            let sa = src[si + 3] as u32;
            if sa == 0 {
                continue;
            }
            painted_any = true;
            let inv = 255 - sa;
            let di = (dy * canvas.width as usize + dx) * 4;
            canvas.rgba[di] =
                ((src[si] as u32) + (canvas.rgba[di] as u32 * inv + 127) / 255).min(255) as u8;
            canvas.rgba[di + 1] = ((src[si + 1] as u32)
                + (canvas.rgba[di + 1] as u32 * inv + 127) / 255)
                .min(255) as u8;
            canvas.rgba[di + 2] = ((src[si + 2] as u32)
                + (canvas.rgba[di + 2] as u32 * inv + 127) / 255)
                .min(255) as u8;
            canvas.rgba[di + 3] = 255;
        }
    }
    painted_any
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotation::DEFAULT_PALETTE;

    #[test]
    fn flatten_applies_opaque_redaction_mosaic_arrow_and_counter() {
        let mut base = PixelBuffer::solid(120, 80, 240, 240, 240, 255);
        // Put high-contrast stripe inside mosaic region
        for y in 40..60 {
            for x in 10..50 {
                let i = (y * 120 + x) * 4;
                let v = if (x + y) % 2 == 0 { 0 } else { 255 };
                base.rgba[i..i + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }

        let mut doc = AnnotationDocument::new();
        doc.add_item(
            RgbaColor::rgb(17, 24, 39),
            2.0,
            AnnotationKind::SolidRedact {
                x0: 60.0,
                y0: 10.0,
                x1: 100.0,
                y1: 30.0,
            },
        );
        doc.add_item(
            DEFAULT_PALETTE[0],
            2.0,
            AnnotationKind::Mosaic {
                x0: 10.0,
                y0: 40.0,
                x1: 50.0,
                y1: 60.0,
                block_size: 8,
            },
        );
        doc.add_item(
            DEFAULT_PALETTE[4],
            3.0,
            AnnotationKind::Arrow {
                x0: 10.0,
                y0: 10.0,
                x1: 50.0,
                y1: 25.0,
            },
        );
        doc.add_item(
            DEFAULT_PALETTE[0],
            2.0,
            AnnotationKind::Counter {
                x: 90.0,
                y: 55.0,
                number: 1,
                radius: 12.0,
            },
        );

        let flat = flatten_annotations(&base, &doc, None);
        // SolidRedact must be completely flat opaque dark ink
        assert_eq!(flat.sample_rgba(80, 20), [17, 24, 39, 255]);
        // Mosaic must average checkerboard to uniform mid-gray (~127)
        let m = flat.sample_rgba(12, 42);
        assert!((m[0] as i32 - 127).abs() <= 4);
        // Arrow head tip near (50, 25) must be blue
        assert!(flat.sample_rgba(48, 24)[2] > 180);

        let displays = vec![(
            crate::model::PixelRect::new(0, 0, flat.width, flat.height),
            Arc::new(flat),
        )];
        let (patch, center) = extract_virtual_magnifier_patch(&displays, 80, 20, 4);
        assert_eq!(patch.width, 9);
        assert_eq!(patch.height, 9);
        assert_eq!(center, RgbaColor::rgb(17, 24, 39));
    }

    #[test]
    fn flatten_renders_cjk_and_latin_text_via_system_fonts() {
        let base = PixelBuffer::solid(320, 90, 255, 255, 255, 255);
        let mut doc = AnnotationDocument::new();
        doc.add_item(
            RgbaColor::rgb(220, 38, 38),
            2.0,
            AnnotationKind::Text {
                x: 12.0,
                y: 16.0,
                text: "中文标注 Hello 123".into(),
                font_size: 24.0,
            },
        );

        let flat = flatten_annotations(&base, &doc, None);
        let red_pixels = flat
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[0] > 180 && px[1] < 120 && px[2] < 120)
            .count();
        assert!(
            red_pixels > 150,
            "expected substantial antialiased CJK+Latin glyph coverage, got {red_pixels} red pixels"
        );
    }

    #[test]
    fn compute_mosaic_blocks_averages_real_pixels_handles_thin_swipes_and_matches_export() {
        let mut base = PixelBuffer::solid(240, 120, 20, 40, 200, 255);
        for y in 0..120 {
            for x in 120..240 {
                let i = (y * 240 + x) * 4;
                base.rgba[i..i + 4].copy_from_slice(&[220, 30, 30, 255]);
            }
        }

        // Reverse-dragged rect spanning both blue and red halves
        let blocks = compute_mosaic_blocks(&base, 220.0, 90.0, 20.0, 10.0, 10, Some(2400));
        assert!(!blocks.is_empty());
        // Left blocks must sample blue, right blocks must sample red (real image pixels, not fake gray!)
        let left_block = blocks
            .iter()
            .find(|b| b.x == 20 && b.y == 10)
            .expect("left mosaic tile");
        assert!(left_block.color.b > 180 && left_block.color.r < 40);
        let right_block = blocks
            .iter()
            .find(|b| b.x >= 180 && b.y == 10)
            .expect("right mosaic tile");
        assert!(right_block.color.r > 200 && right_block.color.b < 50);

        // Full coverage under tight block budget (no 36x36 cut-off)
        let capped = compute_mosaic_blocks(&base, 0.0, 0.0, 240.0, 120.0, 4, Some(60));
        assert!(capped.len() <= 60);
        let max_right = capped.iter().map(|b| b.x + b.width).max().unwrap_or(0);
        let max_bottom = capped.iter().map(|b| b.y + b.height).max().unwrap_or(0);
        assert_eq!(max_right, 240);
        assert_eq!(max_bottom, 120);

        // Thin horizontal swipe (y0 == y1) must still expand to a visible mosaic band matching export
        let swipe = compute_mosaic_blocks(&base, 40.0, 60.0, 200.0, 60.0, 12, Some(2400));
        assert!(!swipe.is_empty());
        assert!(swipe.iter().all(|b| b.height >= 12));

        let mut doc = AnnotationDocument::new();
        doc.add_item(
            DEFAULT_PALETTE[0],
            3.0,
            AnnotationKind::Mosaic {
                x0: 40.0,
                y0: 60.0,
                x1: 200.0,
                y1: 60.0,
                block_size: 12,
            },
        );
        // Add a bright horizontal stripe inside y=54..66 to confirm flatten_annotations blurs it
        let mut striped = base.clone();
        for y in 54..66 {
            for x in 40..200 {
                let i = (y * 240 + x) * 4;
                let v = if (x + y) % 2 == 0 { 0 } else { 255 };
                striped.rgba[i..i + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        let flat = flatten_annotations(&striped, &doc, None);
        let px_mid = flat.sample_rgba(100, 60);
        assert!(
            (px_mid[0] as i32 - 127).abs() <= 6,
            "thin swipe export must average pixels to mid-gray, got {px_mid:?}"
        );
    }

    #[test]
    fn flatten_renders_blur_spotlight_magnifier_polyline_and_mosaic_stroke() {
        // 1. Gaussian blur smooths a sharp black/white boundary inside the target region
        let mut split = PixelBuffer::solid(120, 120, 0, 0, 0, 255);
        for y in 0..120 {
            for x in 60..120 {
                let i = (y * 120 + x) * 4;
                split.rgba[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let mut blur_doc = AnnotationDocument::new();
        blur_doc.add_item(
            DEFAULT_PALETTE[0],
            3.0,
            AnnotationKind::Blur {
                x0: 20.0,
                y0: 20.0,
                x1: 100.0,
                y1: 100.0,
                radius: 8,
            },
        );
        let blurred = flatten_annotations(&split, &blur_doc, None);
        let seam = blurred.sample_rgba(60, 60)[0];
        assert!(
            (70..=185).contains(&seam),
            "blur must smooth sharp black/white edge, got {seam}"
        );
        let blur_preview = compute_blur_preview_blocks(&split, 20.0, 20.0, 100.0, 100.0, 8, 400);
        assert!(!blur_preview.is_empty());

        // 2. Spotlight dims outside region while keeping interior pixels full brightness
        let white = PixelBuffer::solid(100, 100, 240, 240, 240, 255);
        let mut spot_doc = AnnotationDocument::new();
        spot_doc.add_item(
            DEFAULT_PALETTE[4],
            2.0,
            AnnotationKind::Spotlight {
                x0: 30.0,
                y0: 30.0,
                x1: 70.0,
                y1: 70.0,
                ellipse: false,
            },
        );
        let spot_flat = flatten_annotations(&white, &spot_doc, None);
        assert_eq!(spot_flat.sample_rgba(50, 50)[0], 240);
        assert!(spot_flat.sample_rgba(5, 5)[0] < 130);

        // 3. Magnifier callout zooms a tiny center red dot into a larger red area
        let mut dot_img = PixelBuffer::solid(100, 100, 255, 255, 255, 255);
        for y in 47..53 {
            for x in 47..53 {
                let i = (y * 100 + x) * 4;
                dot_img.rgba[i..i + 4].copy_from_slice(&[230, 30, 30, 255]);
            }
        }
        let mut mag_doc = AnnotationDocument::new();
        mag_doc.add_item(
            DEFAULT_PALETTE[4],
            3.0,
            AnnotationKind::Magnifier {
                x0: 20.0,
                y0: 20.0,
                x1: 80.0,
                y1: 80.0,
                zoom: 2.0,
            },
        );
        let mag_flat = flatten_annotations(&dot_img, &mag_doc, None);
        // At 2x zoom, offset +4px from center (54, 50) samples source (52, 50) which is red!
        let zoomed_px = mag_flat.sample_rgba(54, 50);
        assert!(
            zoomed_px[0] > 180 && zoomed_px[2] < 80,
            "expected magnified red dot, got {zoomed_px:?}"
        );
        assert!(
            extract_magnifier_callout_patch(&dot_img, 20.0, 20.0, 80.0, 80.0, 2.0, 24).is_some()
        );

        // 4. Polyline + MosaicStroke
        let mut poly_doc = AnnotationDocument::new();
        poly_doc.add_item(
            DEFAULT_PALETTE[3],
            4.0,
            AnnotationKind::Polyline {
                points: vec![(10.0, 10.0), (90.0, 10.0), (90.0, 90.0)],
            },
        );
        poly_doc.add_item(
            DEFAULT_PALETTE[0],
            4.0,
            AnnotationKind::MosaicStroke {
                points: vec![(40.0, 50.0), (80.0, 50.0)],
                brush_width: 16.0,
                block_size: 10,
            },
        );
        let poly_flat = flatten_annotations(&split, &poly_doc, None);
        assert!(poly_flat.sample_rgba(90, 50)[1] > 160);
        let stroke_blocks = compute_mosaic_stroke_blocks(
            &split,
            &[(40.0, 50.0), (80.0, 50.0)],
            16.0,
            10,
            Some(500),
        );
        assert!(!stroke_blocks.is_empty());
    }

    #[test]
    fn spotlight_veil_rects_exact_for_multiple_rects_and_ellipses() {
        let covers = |rects: &[SpotlightVeilRect], x: f32, y: f32| -> usize {
            rects
                .iter()
                .filter(|r| {
                    x > r.left + 1e-4
                        && x < r.left + r.width - 1e-4
                        && y > r.top + 1e-4
                        && y < r.top + r.height - 1e-4
                })
                .count()
        };

        // 2 separated rectangular spotlights inside clip [100..600, 50..450]
        let holes_sep = [
            SpotlightHole {
                left: 150.0,
                top: 100.0,
                right: 250.0,
                bottom: 200.0,
                ellipse: false,
            },
            SpotlightHole {
                left: 340.5,
                top: 210.25,
                right: 480.5,
                bottom: 360.25,
                ellipse: false,
            },
        ];
        let veil = compute_spotlight_veil_rects(100.0, 50.0, 600.0, 450.0, &holes_sep);
        let total_area: f32 = veil.iter().map(|r| r.width * r.height).sum();
        let expected_area = 500.0 * 400.0 - (100.0 * 100.0) - (140.0 * 150.0);
        assert!(
            (total_area - expected_area).abs() < 1e-2,
            "area mismatch: {total_area} vs {expected_area}"
        );
        // Zero overlap between any two veil rects
        for (i, a) in veil.iter().enumerate() {
            for b in &veil[i + 1..] {
                let ix = (a.left + a.width).min(b.left + b.width) - a.left.max(b.left);
                let iy = (a.top + a.height).min(b.top + b.height) - a.top.max(b.top);
                assert!(
                    ix <= 1e-3 || iy <= 1e-3,
                    "overlapping veil quads: {a:?} vs {b:?}"
                );
            }
        }
        // Exact 0.01px edge verification on the 2nd spotlight!
        assert_eq!(covers(&veil, 340.51, 210.26), 0);
        assert_eq!(covers(&veil, 480.49, 360.24), 0);
        assert_eq!(covers(&veil, 340.49, 250.0), 1);
        assert_eq!(covers(&veil, 480.51, 250.0), 1);
        assert_eq!(covers(&veil, 400.0, 210.24), 1);
        assert_eq!(covers(&veil, 400.0, 360.26), 1);

        // 2 overlapping rectangular spotlights: exact union subtracted, zero double-darkening
        let holes_ov = [
            SpotlightHole {
                left: 10.0,
                top: 10.0,
                right: 60.0,
                bottom: 60.0,
                ellipse: false,
            },
            SpotlightHole {
                left: 40.0,
                top: 40.0,
                right: 90.0,
                bottom: 90.0,
                ellipse: false,
            },
        ];
        let veil_ov = compute_spotlight_veil_rects(0.0, 0.0, 100.0, 100.0, &holes_ov);
        let ov_area: f32 = veil_ov.iter().map(|r| r.width * r.height).sum();
        // Union of two 50x50 squares overlapping in 20x20 = 2500 + 2500 - 400 = 4600
        assert!((ov_area - 5400.0).abs() < 1e-2, "ov_area={ov_area}");

        // Mixed rectangular + elliptical spotlights
        let holes_mix = [
            SpotlightHole {
                left: 20.0,
                top: 20.0,
                right: 60.0,
                bottom: 60.0,
                ellipse: false,
            },
            SpotlightHole {
                left: 100.0,
                top: 40.0,
                right: 180.0,
                bottom: 120.0,
                ellipse: true,
            },
        ];
        let veil_mix = compute_spotlight_veil_rects(0.0, 0.0, 200.0, 160.0, &holes_mix);
        assert_eq!(covers(&veil_mix, 40.0, 40.0), 0);
        assert_eq!(covers(&veil_mix, 140.0, 80.0), 0);
        // Just outside top-left corner of ellipse bounding box (inside bbox, outside ellipse!)
        assert_eq!(covers(&veil_mix, 102.0, 42.0), 1);
        assert_eq!(covers(&veil_mix, 5.0, 5.0), 1);
    }

    #[test]
    fn export_style_rounded_corners_and_attached_drop_shadow() {
        let src = PixelBuffer::solid(120, 80, 240, 120, 40, 255);

        // 1. Identity style returns exact copy
        let same = apply_export_style(&src, CaptureExportStyle::default());
        assert_eq!(same.width, 120);
        assert_eq!(same.height, 80);
        assert_eq!(same.sample_rgba(0, 0), [240, 120, 40, 255]);

        // 2. Corner radius trims extreme corners to transparent while keeping center opaque
        let rounded = apply_export_style(
            &src,
            CaptureExportStyle {
                corner_radius_px: 20.0,
                shadow_enabled: false,
                shadow_blur_px: 0.0,
            },
        );
        assert_eq!(rounded.width, 120);
        assert_eq!(rounded.height, 80);
        assert_eq!(rounded.sample_rgba(0, 0)[3], 0);
        assert_eq!(rounded.sample_rgba(119, 79)[3], 0);
        assert_eq!(rounded.sample_rgba(60, 40), [240, 120, 40, 255]);

        // 3. Rounded + drop shadow expands canvas, attaches smoothly right below card bottom (no detached gap),
        //    and fades cleanly to transparent at outer corners.
        let shadowed = apply_export_style(
            &src,
            CaptureExportStyle {
                corner_radius_px: 16.0,
                shadow_enabled: true,
                shadow_blur_px: 24.0,
            },
        );
        assert!(shadowed.width > src.width);
        assert!(shadowed.height > src.height);
        assert_eq!(shadowed.sample_rgba(0, 0)[3], 0);

        let pad_x = (shadowed.width - src.width) / 2;
        let center_x = (pad_x + src.width / 2) as i32;
        let pad_top = (24.0_f32 * 1.15).ceil().max(10.0) as i32;
        let card_bottom = pad_top + src.height as i32;

        // Center pixel matches original color
        assert_eq!(
            shadowed.sample_rgba(center_x, pad_top + 40),
            [240, 120, 40, 255]
        );
        // Immediately below card bottom edge: shadow is strongest right at the edge and decays monotonically!
        let a_1 = shadowed.sample_rgba(center_x, card_bottom + 1)[3];
        let a_4 = shadowed.sample_rgba(center_x, card_bottom + 4)[3];
        let a_12 = shadowed.sample_rgba(center_x, card_bottom + 12)[3];
        assert!(
            a_1 > 50,
            "expected attached shadow right below edge, got {a_1}"
        );
        assert!(
            a_1 >= a_4 && a_4 > a_12,
            "shadow should decay smoothly: {a_1} >= {a_4} > {a_12}"
        );
    }
}
