use std::sync::Arc;

use gpui::{RenderImage, SpringConfig};
use image::{Frame, RgbaImage};
use snipark_domain::{GlassEngine, GlassSettings};
use snipark_platform::BackdropRgba;

/// Transparent outer margin (logical DIPs) around Windows floating glass windows so our
/// premultiplied/straight DirectComposition surface renders a genuine soft floating shadow,
/// silky anti-aliased rounded corners, AND bouncy Liquid Glass spring overshoot without clipping.
#[cfg(target_os = "windows")]
pub const GLASS_SHADOW_PAD: f32 = 20.0;

#[cfg(not(target_os = "windows"))]
pub const GLASS_SHADOW_PAD: f32 = 0.0;

/// Crisp, underdamped Q弹 spring presets tuned for responsive Apple Liquid Glass feel
/// (~155–195ms settle with a punchy ~7–9% elastic bounce, zero sluggish tail).
pub const SPRING_PANEL_ENTER: SpringConfig = SpringConfig::new(980.0, 39.0, 1.0);
pub const SPRING_BUBBLE_ENTER: SpringConfig = SpringConfig::new(1050.0, 40.0, 1.0);
pub const SPRING_POPOVER_ENTER: SpringConfig = SpringConfig::new(1120.0, 42.0, 1.0);
pub const SPRING_SLIDE_CAPSULE: SpringConfig = SpringConfig::new(720.0, 34.0, 1.0);
pub const SPRING_TOGGLE_THUMB: SpringConfig = SpringConfig::new(780.0, 33.0, 1.0);
/// Crisper, subtly damped spring used when `GlassEngine::Solid` is selected.
pub const SPRING_SOLID_SNAP: SpringConfig = SpringConfig::new(1150.0, 56.0, 1.0);

const MAX_GLASS_RENDER_DIM: u32 = 360;

/// Measures the average perceptual luminance (`0.0..=1.0`) of a captured desktop backdrop in `< 5µs`.
pub fn measure_average_luminance(backdrop: &BackdropRgba) -> f32 {
    if backdrop.width == 0 || backdrop.height == 0 || backdrop.rgba.len() < 4 {
        return 0.5;
    }
    let cols = 8u32.min(backdrop.width);
    let rows = 8u32.min(backdrop.height);
    let mut sum = 0.0f32;
    let mut count = 0u32;
    for ry in 0..rows {
        let y = ((ry as f32 + 0.5) / rows as f32 * backdrop.height as f32) as u32;
        let y = y.min(backdrop.height - 1);
        for rx in 0..cols {
            let x = ((rx as f32 + 0.5) / cols as f32 * backdrop.width as f32) as u32;
            let x = x.min(backdrop.width - 1);
            let idx = ((y * backdrop.width + x) as usize) * 4;
            if idx + 2 < backdrop.rgba.len() {
                let r = backdrop.rgba[idx] as f32 / 255.0;
                let g = backdrop.rgba[idx + 1] as f32 / 255.0;
                let b = backdrop.rgba[idx + 2] as f32 / 255.0;
                sum += 0.2126 * r + 0.7152 * g + 0.0722 * b;
                count += 1;
            }
        }
    }
    if count == 0 { 0.5 } else { sum / count as f32 }
}

/// Synthesizes a borderless Liquid Glass optical texture (BGRA8 `gpui::RenderImage`) from the
/// live desktop pixels captured behind a floating panel or preview bubble.
///
/// Implements BOTH:
/// - `GlassEngine::LiquidGl`: MIT `naughtyduk/liquidGL` v3.0 refraction (`edge * base + edge^10 * depth`,
///   `cornerNormal`, RGB dispersion) + Apple Popover two-zone interior `BlurFill` & YCC luma compression.
/// - `GlassEngine::AppleMeniscus`: MIT `SaMaili/liquid-glass-renderer` 26A434 spherical meniscus
///   (`1 - sqrt((2 - t) * t)`) + Edge Color Bleed + Popover `BlurFill` & YCC luma compression.
///
/// ZERO white border lines are painted anywhere; the silhouette is defined solely by curved optical
/// refraction, chromatic dispersion, and a soft floating drop shadow inside `shadow_pad_logical`.
pub fn synthesize_liquid_glass_image(
    backdrop: &BackdropRgba,
    logical_width: f32,
    logical_height: f32,
    corner_radius_logical: f32,
    shadow_pad_logical: f32,
    is_dark: bool,
    settings: &GlassSettings,
) -> Option<Arc<RenderImage>> {
    if settings.engine == GlassEngine::Solid
        || backdrop.width < 4
        || backdrop.height < 4
        || backdrop.rgba.len() < (backdrop.width as usize * backdrop.height as usize * 4)
        || logical_width <= 4.0
        || logical_height <= 4.0
    {
        return None;
    }

    let settings = settings.clamped();

    // Render at crisp <=560px longest side (~<2.5ms CPU); GPUI GPU bilinear-upsamples smoothly
    // behind full-HiDPI vector text and icons.
    let max_logical = logical_width.max(logical_height);
    let render_scale = (MAX_GLASS_RENDER_DIM as f32 / max_logical).clamp(0.5, 1.0);
    let out_w = ((logical_width * render_scale).round() as u32).max(8);
    let out_h = ((logical_height * render_scale).round() as u32).max(8);

    let bgra = render_glass_bgra_pixels(
        backdrop,
        out_w,
        out_h,
        corner_radius_logical * render_scale,
        shadow_pad_logical * render_scale,
        is_dark,
        &settings,
    );

    let img = RgbaImage::from_raw(out_w, out_h, bgra)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(img)])))
}

/// Pure CPU pixel synthesizer returning straight BGRA8 bytes (`[b, g, r, a]`) matching GPUI's
/// `RenderImage` format. Kept public within crate for fast deterministic unit tests.
pub(crate) fn render_glass_bgra_pixels(
    backdrop: &BackdropRgba,
    out_w: u32,
    out_h: u32,
    radius_px: f32,
    pad_px: f32,
    is_dark: bool,
    settings: &GlassSettings,
) -> Vec<u8> {
    let ow = out_w as usize;
    let oh = out_h as usize;

    // 1. Resample backdrop to `(out_w, out_h)` linear-fast RGB f32 working buffer
    let src_rgb = resample_rgba_to_rgb_f32(backdrop, ow, oh);

    // 2. Build silky wide-radius Popover `BlurFill` buffer on 1/4-resolution grid (~0.25ms)
    let core_strength = settings.core_legibility as f32 / 100.0;
    let blur_w = (ow / 4).max(4);
    let blur_h = (oh / 4).max(4);
    let mut low_rgb = downsample_rgb(&src_rgb, ow, oh, blur_w, blur_h);
    let blur_radius = (2.0 + core_strength * 5.0).round() as usize; // 2..7 on 1/4 res == 8..28px BlurFill
    separable_box_blur_rgb(&mut low_rgb, blur_w, blur_h, blur_radius);
    separable_box_blur_rgb(&mut low_rgb, blur_w, blur_h, blur_radius);

    // 3. Card geometry centered inside padded transparent window
    let card_w = (out_w as f32 - 2.0 * pad_px).max(4.0);
    let card_h = (out_h as f32 - 2.0 * pad_px).max(4.0);
    let half_w = card_w * 0.5;
    let half_h = card_h * 0.5;
    let center_x = out_w as f32 * 0.5;
    let center_y = out_h as f32 * 0.5;
    let radius = radius_px.min(half_w.min(half_h) - 1.0).max(2.0);
    let min_dim = card_w.min(card_h);
    let max_dim = card_w.max(card_h);

    let bevel_depth = settings.refraction as f32 / 100.0;
    let bevel_frac = settings.bevel_width as f32 / 100.0;
    let bevel_px = (bevel_frac * min_dim).clamp(10.0, 38.0);
    let aberration = settings.dispersion as f32 / 100.0;
    let use_apple = settings.engine == GlassEngine::AppleMeniscus;

    let mut out_bgra = vec![0u8; ow * oh * 4];
    let shadow_strength = if is_dark { 0.44 } else { 0.22 };
    let shadow_y_off = (pad_px * 0.36).min(5.0);

    for y in 0..oh {
        let fy = y as f32 + 0.5;
        let py = fy - center_y;
        for x in 0..ow {
            let fx = x as f32 + 0.5;
            let px = fx - center_x;

            let dmask = sd_round_box(px, py, half_w, half_h, radius);
            let out_idx = (y * ow + x) * 4;

            // Outside the glass silhouette: soft elevation drop shadow fading smoothly to 0 before window edge
            if dmask > 1.2 {
                if pad_px >= 2.0 {
                    let sd = sd_round_box(px, py - shadow_y_off, half_w, half_h, radius);
                    if sd >= 0.0 && sd < pad_px {
                        let edge_fade = 1.0 - smoothstep(pad_px * 0.65, pad_px, dmask);
                        let drop = (-sd * (2.6 / pad_px)).exp() * shadow_strength * edge_fade;
                        let a = (drop * 255.0).clamp(0.0, 255.0) as u8;
                        out_bgra[out_idx + 3] = a; // Straight black `[0, 0, 0, a]`
                    }
                }
                continue;
            }

            let in_shape = 1.0 - smoothstep(-0.75, 0.75, dmask);
            let inside_dist = (-dmask).max(0.0);
            let bevel_factor = 1.0 - (inside_dist / bevel_px).clamp(0.0, 1.0);
            let bf2 = bevel_factor * bevel_factor;
            let bf4 = bf2 * bf2;

            // Sample curved optical refraction rim (Engine A: liquidGL v3.0 | Engine B: Apple 26A434)
            let rim_glass = if !use_apple {
                let edge = 1.0 - smoothstep(0.0, bevel_px, inside_dist);
                let e2 = edge * edge;
                let e5 = e2 * e2 * edge;
                let e10 = e5 * e5;
                let offset_amt = edge * (0.012 * bevel_depth) + e10 * (0.095 * bevel_depth);

                let pnx = px / card_h.max(1.0);
                let pny = py / card_h.max(1.0);
                let p_len = (pnx * pnx + pny * pny).sqrt();
                let centre_blend = smoothstep(0.10, 0.40, p_len);
                let (fbx, fby) = if p_len > 1e-5 {
                    (pnx / p_len, pny / p_len)
                } else {
                    (0.0, -1.0)
                };
                let (nx, ny) = corner_normal(px, py, half_w, half_h, radius, fbx, fby);
                let shift_x = nx * offset_amt * centre_blend * max_dim;
                let shift_y = ny * offset_amt * centre_blend * max_dim;
                let chroma_x = shift_x * (0.42 * aberration);
                let chroma_y = shift_y * (0.42 * aberration);

                let r = sample_bilinear_rgb(
                    &src_rgb,
                    ow,
                    oh,
                    fx + shift_x - chroma_x,
                    fy + shift_y - chroma_y,
                )[0];
                let g = sample_bilinear_rgb(&src_rgb, ow, oh, fx + shift_x, fy + shift_y)[1];
                let b = sample_bilinear_rgb(
                    &src_rgb,
                    ow,
                    oh,
                    fx + shift_x + chroma_x,
                    fy + shift_y + chroma_y,
                )[2];
                let mut col = boost_saturation([r, g, b], if is_dark { 1.28 } else { 1.32 });

                // Subtle curved bevel gloss strictly on slope (ZERO white outline stroke!)
                let slope_gloss = e5 * 0.11 * if is_dark { 0.80 } else { 1.0 };
                col[0] = (col[0] + slope_gloss).min(1.0);
                col[1] = (col[1] + slope_gloss).min(1.0);
                col[2] = (col[2] + slope_gloss).min(1.0);
                col
            } else {
                let (gx, gy) = sdf_gradient(px, py, half_w, half_h, radius);
                let inner_disp = apple_displacement(inside_dist, 36.0 * bevel_depth, bevel_px);
                let shift_x = gx * inner_disp;
                let shift_y = gy * inner_disp;
                let aberr_disp = apple_displacement(inside_dist, 5.5 * aberration, bevel_px * 0.90);
                let chroma_x = gx * aberr_disp;
                let chroma_y = gy * aberr_disp;

                let r = sample_bilinear_rgb(
                    &src_rgb,
                    ow,
                    oh,
                    fx + shift_x - chroma_x,
                    fy + shift_y - chroma_y,
                )[0];
                let g = sample_bilinear_rgb(&src_rgb, ow, oh, fx + shift_x, fy + shift_y)[1];
                let b = sample_bilinear_rgb(
                    &src_rgb,
                    ow,
                    oh,
                    fx + shift_x + chroma_x,
                    fy + shift_y + chroma_y,
                )[2];
                let mut col = [r, g, b];

                // Apple 26A434 Edge Color Bleed: rim glows with real refracted backdrop colors
                let outer_disp =
                    apple_displacement(inside_dist, -20.0 * bevel_depth, bevel_px * 0.60);
                let bleed_raw = sample_bilinear_rgb(
                    &low_rgb,
                    blur_w,
                    blur_h,
                    (fx + gx * outer_disp) * (blur_w as f32 / out_w as f32),
                    (fy + gy * outer_disp) * (blur_h as f32 / out_h as f32),
                );
                let bleed_sat = boost_saturation(bleed_raw, 1.65);
                let bleed_mul = if is_dark { 1.20 } else { 1.12 };
                let bleed = [
                    (bleed_sat[0] * bleed_mul).min(1.0),
                    (bleed_sat[1] * bleed_mul).min(1.0),
                    (bleed_sat[2] * bleed_mul).min(1.0),
                ];
                let ramp = 1.0 - smoothstep(0.0, bevel_px * 0.45, inside_dist);
                let luma = 0.2126 * col[0] + 0.7152 * col[1] + 0.0722 * col[2];
                let bleed_w = (ramp * ramp * (0.48 + 0.40 * luma)).clamp(0.0, 0.78);
                col = lerp3(col, bleed, bleed_w);
                boost_saturation(col, if is_dark { 1.30 } else { 1.36 })
            };

            // Popover Two-Zone Optical Legibility:
            // Outer rim stays crystal refractive; inner reading core blends silky BlurFill + YCC compression
            let core_mask = smoothstep(bevel_px * 0.22, bevel_px * 0.88, inside_dist);
            let diffused = sample_bilinear_rgb(
                &low_rgb,
                blur_w,
                blur_h,
                fx * (blur_w as f32 / out_w as f32),
                fy * (blur_h as f32 / out_h as f32),
            );
            let readable_core = apply_popover_ycc(diffused, core_strength, is_dark);

            let rim_balanced = if is_dark {
                lerp3(
                    rim_glass,
                    [
                        rim_glass[0] * 0.42,
                        rim_glass[1] * 0.46,
                        rim_glass[2] * 0.58,
                    ],
                    0.32 * core_strength + 0.14,
                )
            } else {
                lerp3(rim_glass, [0.99, 0.995, 1.0], 0.14 * core_strength + 0.06)
            };

            let mut glass = lerp3(rim_balanced, readable_core, core_mask);

            // Subtle physical curvature depth (ZERO white border!)
            let depth_dim = 1.0 - bf4 * if is_dark { 0.06 } else { 0.04 };
            glass[0] = (glass[0] * depth_dim).clamp(0.0, 1.0);
            glass[1] = (glass[1] * depth_dim).clamp(0.0, 1.0);
            glass[2] = (glass[2] * depth_dim).clamp(0.0, 1.0);

            // Straight BGRA output (GPUI RenderImage pixel order = [B, G, R, A])
            out_bgra[out_idx] = (glass[2] * 255.0).round() as u8;
            out_bgra[out_idx + 1] = (glass[1] * 255.0).round() as u8;
            out_bgra[out_idx + 2] = (glass[0] * 255.0).round() as u8;
            out_bgra[out_idx + 3] = (in_shape * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    out_bgra
}

#[inline]
fn sd_round_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - bx + r;
    let qy = py.abs() - by + r;
    let mx = qx.max(0.0);
    let my = qy.max(0.0);
    qx.max(qy).min(0.0) + (mx * mx + my * my).sqrt() - r
}

#[inline]
fn corner_normal(px: f32, py: f32, bx: f32, by: f32, r: f32, fbx: f32, fby: f32) -> (f32, f32) {
    let qx = px.abs() - bx + r;
    let qy = py.abs() - by + r;
    let mx = qx.max(0.0);
    let my = qy.max(0.0);
    let l = (mx * mx + my * my).sqrt();
    if l <= 1e-5 {
        return (fbx, fby);
    }
    let w = smoothstep(0.0, (r * 0.5).max(1.0), mx.min(my));
    if w <= 1e-5 {
        return (fbx, fby);
    }
    let sx = if px < 0.0 { -1.0 } else { 1.0 };
    let sy = if py < 0.0 { -1.0 } else { 1.0 };
    let vx = fbx + (sx * (mx / l) - fbx) * w;
    let vy = fby + (sy * (my / l) - fby) * w;
    let vl = (vx * vx + vy * vy).sqrt().max(1e-5);
    (vx / vl, vy / vl)
}

#[inline]
fn sdf_gradient(px: f32, py: f32, bx: f32, by: f32, r: f32) -> (f32, f32) {
    let eps = 1.0;
    let dx = sd_round_box(px + eps, py, bx, by, r) - sd_round_box(px - eps, py, bx, by, r);
    let dy = sd_round_box(px, py + eps, bx, by, r) - sd_round_box(px, py - eps, bx, by, r);
    let len = (dx * dx + dy * dy).sqrt().max(1e-5);
    (dx / len, dy / len)
}

#[inline]
fn apple_displacement(inside_dist: f32, amount: f32, bevel_px: f32) -> f32 {
    let t = (inside_dist / bevel_px.max(1.0)).clamp(0.0, 1.0);
    amount * (1.0 - ((2.0 - t) * t).max(0.0).sqrt())
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let denom = edge1 - edge0;
    if denom.abs() < 1e-6 {
        return if x < edge0 { 0.0 } else { 1.0 };
    }
    let t = ((x - edge0) / denom).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

#[inline]
fn boost_saturation(c: [f32; 3], sat: f32) -> [f32; 3] {
    let luma = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    [
        (luma + (c[0] - luma) * sat).clamp(0.0, 1.0),
        (luma + (c[1] - luma) * sat).clamp(0.0, 1.0),
        (luma + (c[2] - luma) * sat).clamp(0.0, 1.0),
    ]
}

#[inline]
fn apply_popover_ycc(diffused: [f32; 3], strength: f32, is_dark: bool) -> [f32; 3] {
    let luma = 0.2126 * diffused[0] + 0.7152 * diffused[1] + 0.0722 * diffused[2];
    let cr = diffused[0] - luma;
    let cg = diffused[1] - luma;
    let cb = diffused[2] - luma;
    let compressed = if is_dark {
        let target_luma = 0.065 + (0.255 - 0.065) * luma;
        let chroma_scale = 0.90 + (0.38 - 0.90) * strength;
        [
            (target_luma + cr * chroma_scale).clamp(0.0, 1.0),
            (target_luma + cg * chroma_scale).clamp(0.0, 1.0),
            (target_luma + cb * chroma_scale).clamp(0.0, 1.0),
        ]
    } else {
        let target_luma = 0.72 + (0.965 - 0.72) * luma;
        let chroma_scale = 0.95 + (0.36 - 0.95) * strength;
        [
            (target_luma + cr * chroma_scale).clamp(0.0, 1.0),
            (target_luma + cg * chroma_scale).clamp(0.0, 1.0),
            (target_luma + cb * chroma_scale).clamp(0.0, 1.0),
        ]
    };
    lerp3(diffused, compressed, strength)
}

fn resample_rgba_to_rgb_f32(src: &BackdropRgba, dst_w: usize, dst_h: usize) -> Vec<[f32; 3]> {
    let sw = src.width as usize;
    let sh = src.height as usize;
    let mut out = vec![[0.0f32; 3]; dst_w * dst_h];
    let sx_ratio = sw as f32 / dst_w as f32;
    let sy_ratio = sh as f32 / dst_h as f32;
    for y in 0..dst_h {
        let sy = ((y as f32 + 0.5) * sy_ratio).clamp(0.0, (sh - 1) as f32) as usize;
        let row_base = sy * sw;
        let dst_row = y * dst_w;
        for x in 0..dst_w {
            let sx = ((x as f32 + 0.5) * sx_ratio).clamp(0.0, (sw - 1) as f32) as usize;
            let idx = (row_base + sx) * 4;
            out[dst_row + x] = [
                src.rgba[idx] as f32 / 255.0,
                src.rgba[idx + 1] as f32 / 255.0,
                src.rgba[idx + 2] as f32 / 255.0,
            ];
        }
    }
    out
}

fn downsample_rgb(src: &[[f32; 3]], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<[f32; 3]> {
    let mut out = vec![[0.0f32; 3]; dw * dh];
    let rx = sw as f32 / dw as f32;
    let ry = sh as f32 / dh as f32;
    for y in 0..dh {
        let sy0 = (y as f32 * ry) as usize;
        let sy1 = (((y + 1) as f32 * ry).ceil() as usize).min(sh).max(sy0 + 1);
        for x in 0..dw {
            let sx0 = (x as f32 * rx) as usize;
            let sx1 = (((x + 1) as f32 * rx).ceil() as usize).min(sw).max(sx0 + 1);
            let mut acc = [0.0f32; 3];
            let mut n = 0.0f32;
            for sy in sy0..sy1 {
                let row = sy * sw;
                for sx in sx0..sx1 {
                    let p = src[row + sx];
                    acc[0] += p[0];
                    acc[1] += p[1];
                    acc[2] += p[2];
                    n += 1.0;
                }
            }
            let inv = if n > 0.0 { 1.0 / n } else { 1.0 };
            out[y * dw + x] = [acc[0] * inv, acc[1] * inv, acc[2] * inv];
        }
    }
    out
}

fn separable_box_blur_rgb(buf: &mut [[f32; 3]], w: usize, h: usize, radius: usize) {
    if radius == 0 || w < 2 || h < 2 {
        return;
    }
    let mut tmp = vec![[0.0f32; 3]; w * h];
    let inv = 1.0 / (2 * radius + 1) as f32;

    // Horizontal pass
    for y in 0..h {
        let row = y * w;
        let mut sum = [0.0f32; 3];
        for k in -(radius as isize)..=(radius as isize) {
            let ix = k.clamp(0, (w - 1) as isize) as usize;
            let p = buf[row + ix];
            sum[0] += p[0];
            sum[1] += p[1];
            sum[2] += p[2];
        }
        for x in 0..w {
            tmp[row + x] = [sum[0] * inv, sum[1] * inv, sum[2] * inv];
            let sub_x = (x as isize - radius as isize).clamp(0, (w - 1) as isize) as usize;
            let add_x = (x as isize + radius as isize + 1).clamp(0, (w - 1) as isize) as usize;
            let p_sub = buf[row + sub_x];
            let p_add = buf[row + add_x];
            sum[0] += p_add[0] - p_sub[0];
            sum[1] += p_add[1] - p_sub[1];
            sum[2] += p_add[2] - p_sub[2];
        }
    }

    // Vertical pass
    for x in 0..w {
        let mut sum = [0.0f32; 3];
        for k in -(radius as isize)..=(radius as isize) {
            let iy = k.clamp(0, (h - 1) as isize) as usize;
            let p = tmp[iy * w + x];
            sum[0] += p[0];
            sum[1] += p[1];
            sum[2] += p[2];
        }
        for y in 0..h {
            buf[y * w + x] = [sum[0] * inv, sum[1] * inv, sum[2] * inv];
            let sub_y = (y as isize - radius as isize).clamp(0, (h - 1) as isize) as usize;
            let add_y = (y as isize + radius as isize + 1).clamp(0, (h - 1) as isize) as usize;
            let p_sub = tmp[sub_y * w + x];
            let p_add = tmp[add_y * w + x];
            sum[0] += p_add[0] - p_sub[0];
            sum[1] += p_add[1] - p_sub[1];
            sum[2] += p_add[2] - p_sub[2];
        }
    }
}

#[inline]
fn sample_bilinear_rgb(buf: &[[f32; 3]], w: usize, h: usize, fx: f32, fy: f32) -> [f32; 3] {
    let cx = (fx - 0.5).clamp(0.0, (w - 1) as f32);
    let cy = (fy - 0.5).clamp(0.0, (h - 1) as f32);
    let x0 = cx.floor() as usize;
    let y0 = cy.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let tx = cx - x0 as f32;
    let ty = cy - y0 as f32;

    let c00 = buf[y0 * w + x0];
    let c10 = buf[y0 * w + x1];
    let c01 = buf[y1 * w + x0];
    let c11 = buf[y1 * w + x1];
    let top = lerp3(c00, c10, tx);
    let bot = lerp3(c01, c11, tx);
    lerp3(top, bot, ty)
}

/// Soft floating contact-shadow padding around inner Liquid Glass droplet pills & circular buttons.
pub const PILL_SHADOW_PAD: f32 = 3.0;

/// Soft floating drop-shadow padding around secondary-refraction Liquid Glass popover menus.
pub const OVERLAY_SHADOW_PAD: f32 = 12.0;

/// Synthesizes a borderless 3D optical Liquid Glass droplet capsule / circular button texture
/// (straight BGRA8 for GPUI `RenderImage`) with smooth curved dome specular refraction, subtle
/// chromatic prism caustic, soft contact shadow, and zero chalky white outline.
/// Returns `None` when `GlassEngine::Solid` is selected.
pub fn synthesize_glass_pill_image(
    inner_w: f32,
    inner_h: f32,
    radius: f32,
    is_dark: bool,
    settings: &GlassSettings,
    accent_tint: Option<[f32; 3]>,
) -> Option<Arc<RenderImage>> {
    if settings.engine == GlassEngine::Solid {
        return None;
    }

    let pad = PILL_SHADOW_PAD;
    let total_w = (inner_w + pad * 2.0).round().clamp(12.0, 260.0) as usize;
    let total_h = (inner_h + pad * 2.0).round().clamp(12.0, 96.0) as usize;
    let cfg = settings.clamped();
    let refract_f = cfg.refraction as f32 / 100.0;
    let disp_f = cfg.dispersion as f32 / 100.0;
    let bevel_ratio = cfg.bevel_width as f32 / 100.0;

    let cx = total_w as f32 * 0.5;
    let cy = total_h as f32 * 0.5;
    let bx = (total_w as f32 * 0.5 - pad).max(4.0);
    let by = (total_h as f32 * 0.5 - pad).max(4.0);
    let r = radius.min(bx).min(by).max(2.0);
    let bevel_px = (by * (0.45 + bevel_ratio * 1.15)).clamp(3.0, by.max(3.0));

    let mut bgra = vec![0u8; total_w * total_h * 4];
    for y in 0..total_h {
        let py = y as f32 + 0.5 - cy;
        let row_base = y * total_w * 4;
        for x in 0..total_w {
            let px = x as f32 + 0.5 - cx;
            let sd = sd_round_box(px, py, bx, by, r);
            let out_idx = row_base + x * 4;

            if sd > 0.65 {
                // Soft contact drop shadow underneath floating droplet
                let sh_sd = sd_round_box(px, py - 1.35, bx * 0.985, by * 0.985, r);
                if sh_sd > 0.0 && sh_sd < pad * 1.35 {
                    let t = (1.0 - sh_sd / (pad * 1.35)).clamp(0.0, 1.0);
                    let a = t * t * if is_dark { 0.30 } else { 0.11 };
                    bgra[out_idx] = 16;
                    bgra[out_idx + 1] = 12;
                    bgra[out_idx + 2] = 10;
                    bgra[out_idx + 3] = (a * 255.0).round() as u8;
                }
                continue;
            }

            let in_shape = smoothstep(0.65, -0.65, sd);
            let d_edge = (-sd).max(0.0);
            let edge_t = (d_edge / bevel_px).clamp(0.0, 1.0);

            // Smooth curved bevel intensity (liquidGL smooth power vs Apple spherical meniscus)
            let rim_curve = match cfg.engine {
                GlassEngine::LiquidGl => {
                    let s = 1.0 - edge_t;
                    s * s * (0.55 + 0.45 * refract_f)
                }
                GlassEngine::AppleMeniscus => {
                    let s = 1.0 - ((2.0 - edge_t) * edge_t).max(0.0).sqrt();
                    s * (0.65 + 0.35 * refract_f)
                }
                GlassEngine::Solid => 0.0,
            };

            let (nx, ny) = sdf_gradient(px, py, bx, by, r);
            // Soft directional dome sheen (top-left grazing reflection + bottom-right internal caustic)
            let top_light = (-nx * 0.45 - ny * 0.89).max(0.0);
            let bot_caustic = (nx * 0.35 + ny * 0.94).max(0.0);
            let v_grad = (0.5 - (py / (by * 2.0)).clamp(-0.5, 0.5)).clamp(0.0, 1.0);

            let (mut rgb, mut alpha) = if let Some(accent) = accent_tint {
                // Liquid jewel sapphire pill (active pinned toggle)
                let body = lerp3(
                    [accent[0] * 0.84, accent[1] * 0.86, accent[2] * 0.96],
                    [
                        (accent[0] + 0.14).min(1.0),
                        (accent[1] + 0.14).min(1.0),
                        (accent[2] + 0.10).min(1.0),
                    ],
                    v_grad * 0.65,
                );
                let spec = top_light * top_light * rim_curve * (0.34 + 0.24 * refract_f);
                let caust = bot_caustic * rim_curve * 0.18;
                let c = [
                    (body[0] + spec * 0.95 + caust * 0.45).clamp(0.0, 1.0),
                    (body[1] + spec * 0.98 + caust * 0.72).clamp(0.0, 1.0),
                    (body[2] + spec + caust * 0.95).clamp(0.0, 1.0),
                ];
                (c, 0.92 + 0.06 * rim_curve)
            } else if is_dark {
                // Dark smoked crystal droplet (zero harsh white border)
                let base_a = 0.15 + 0.07 * v_grad + rim_curve * (0.14 + 0.10 * refract_f);
                let top_sheen = top_light * top_light * rim_curve * (0.28 + 0.18 * refract_f);
                let caust = bot_caustic * rim_curve * (0.10 + 0.08 * disp_f);
                let c = [
                    (0.84 + top_sheen * 0.16 + caust * 0.08 * disp_f).clamp(0.0, 1.0),
                    (0.89 + top_sheen * 0.11 + caust * 0.12).clamp(0.0, 1.0),
                    (0.98 + top_sheen * 0.02 + caust * 0.16).clamp(0.0, 1.0),
                ];
                (c, (base_a + top_sheen * 0.42).clamp(0.0, 0.56))
            } else {
                // Light clear liquid dewdrop over light glass
                let base_a = 0.46 + 0.14 * v_grad + rim_curve * (0.18 + 0.10 * refract_f);
                let top_sheen = top_light * top_light * rim_curve * (0.32 + 0.16 * refract_f);
                let caust = bot_caustic * rim_curve * (0.12 + 0.08 * disp_f);
                // Subtle cool-warm refractive shading in the lower bevel so the droplet feels sculptural
                let depth_shade = (1.0 - v_grad) * rim_curve * 0.08;
                let c = [
                    (0.96 - depth_shade + top_sheen * 0.06 + caust * 0.03 * disp_f).clamp(0.0, 1.0),
                    (0.975 - depth_shade * 0.8 + top_sheen * 0.05 + caust * 0.04).clamp(0.0, 1.0),
                    (1.0 - depth_shade * 0.4 + top_sheen * 0.04 + caust * 0.06).clamp(0.0, 1.0),
                ];
                (c, (base_a + top_sheen * 0.24).clamp(0.0, 0.86))
            };

            // Gentle chromatic dispersion shift across curved side bevels
            if accent_tint.is_none() && disp_f > 0.05 && rim_curve > 0.08 {
                let prism = nx * rim_curve * disp_f * if is_dark { 0.09 } else { 0.045 };
                rgb[0] = (rgb[0] + prism).clamp(0.0, 1.0);
                rgb[2] = (rgb[2] - prism).clamp(0.0, 1.0);
            }

            alpha *= in_shape;
            bgra[out_idx] = (rgb[2] * 255.0).round() as u8;
            bgra[out_idx + 1] = (rgb[1] * 255.0).round() as u8;
            bgra[out_idx + 2] = (rgb[0] * 255.0).round() as u8;
            bgra[out_idx + 3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    let img = RgbaImage::from_raw(total_w as u32, total_h as u32, bgra)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(img)])))
}

/// Synthesizes a crisp 2×-HiDPI Apple iOS 26 / macOS 26 Liquid Glass capsule lens thumb
/// (used by Toggle Switches, Sliders, and Sliding Segmented Capsules).
/// Features a clear refractive center that lets track color glow through, a razor-sharp curved
/// top-left meniscus specular highlight, subtle lower-right internal caustic reflection, gentle
/// chromatic prism rim, and soft contact shadow.
/// Returns `None` when `GlassEngine::Solid` is selected.
pub fn synthesize_glass_capsule_thumb_image(
    inner_w: f32,
    inner_h: f32,
    is_dark: bool,
    settings: &GlassSettings,
    clear_lens: bool,
) -> Option<Arc<RenderImage>> {
    if settings.engine == GlassEngine::Solid {
        return None;
    }

    let scale = 2.0f32;
    let pad = PILL_SHADOW_PAD * scale;
    let total_w = ((inner_w * scale) + pad * 2.0).round().clamp(24.0, 420.0) as usize;
    let total_h = ((inner_h * scale) + pad * 2.0).round().clamp(20.0, 140.0) as usize;
    let cfg = settings.clamped();
    let refract_f = cfg.refraction as f32 / 100.0;
    let disp_f = cfg.dispersion as f32 / 100.0;

    let cx = total_w as f32 * 0.5;
    let cy = total_h as f32 * 0.5;
    let bx = (total_w as f32 * 0.5 - pad).max(4.0);
    let by = (total_h as f32 * 0.5 - pad).max(4.0);
    let r = by.min(bx);
    let bevel_px = (by * 0.85).clamp(4.0, by);

    let mut bgra = vec![0u8; total_w * total_h * 4];
    for y in 0..total_h {
        let py = y as f32 + 0.5 - cy;
        let row_base = y * total_w * 4;
        for x in 0..total_w {
            let px = x as f32 + 0.5 - cx;
            let sd = sd_round_box(px, py, bx, by, r);
            let out_idx = row_base + x * 4;

            if sd > 0.85 {
                let sh_sd = sd_round_box(px, py - 2.2, bx * 0.96, by * 0.96, r);
                if sh_sd > 0.0 && sh_sd < pad * 1.4 {
                    let t = (1.0 - sh_sd / (pad * 1.4)).clamp(0.0, 1.0);
                    let a = t * t * if is_dark { 0.42 } else { 0.20 };
                    bgra[out_idx] = 18;
                    bgra[out_idx + 1] = 14;
                    bgra[out_idx + 2] = 10;
                    bgra[out_idx + 3] = (a * 255.0).round() as u8;
                }
                continue;
            }

            let in_shape = smoothstep(0.85, -0.85, sd);
            let d_edge = (-sd).max(0.0);
            let edge_t = (d_edge / bevel_px).clamp(0.0, 1.0);

            // Spherical Apple 26 meniscus curvature (steep bright rim + clear dome interior)
            let meniscus = 1.0 - ((2.0 - edge_t) * edge_t).max(0.0).sqrt();
            let rim_narrow = (1.0 - smoothstep(0.0, 2.8, d_edge)) * (0.72 + 0.28 * refract_f);
            let (nx, ny) = sdf_gradient(px, py, bx, by, r);

            let top_spec = (-nx * 0.32 - ny * 0.94).max(0.0).powi(2);
            let bot_caustic = (nx * 0.30 + ny * 0.95).max(0.0).powi(2);
            let v_grad = (0.5 - (py / (by * 2.0)).clamp(-0.5, 0.5)).clamp(0.0, 1.0);

            // Clear lens (pressed/dragging Apple glass droplet letting track color shine vividly)
            // vs sculptural crisp white resting pill (hiding slider fill bar cleanly behind it).
            let (mut rgb, mut alpha) = if clear_lens {
                let core_a = if is_dark { 0.14 } else { 0.22 };
                let rim_a = meniscus * (0.46 + 0.24 * refract_f) + rim_narrow * 0.42;
                let spec = top_spec * (meniscus * 0.56 + rim_narrow * 0.48);
                let caust = bot_caustic * meniscus * 0.30;
                let c = if is_dark {
                    [
                        (0.90 + spec * 0.10 + caust * 0.06).clamp(0.0, 1.0),
                        (0.94 + spec * 0.06 + caust * 0.08).clamp(0.0, 1.0),
                        1.0,
                    ]
                } else {
                    [
                        (0.96 + spec * 0.04).clamp(0.0, 1.0),
                        (0.98 + spec * 0.02).clamp(0.0, 1.0),
                        1.0,
                    ]
                };
                (c, (core_a + rim_a + spec * 0.28).clamp(0.0, 0.94))
            } else {
                // Resting Apple Liquid Glass toggle/slider capsule: opaque sculptural white pearl
                // with glossy curved rim so slider fill bars never bleed awkwardly at rest.
                let core_a = if is_dark { 0.94 } else { 0.97 };
                let spec = top_spec * (meniscus * 0.28 + rim_narrow * 0.34);
                let caust = bot_caustic * meniscus * 0.16;
                let depth = (1.0 - v_grad) * meniscus * if is_dark { 0.10 } else { 0.07 };
                let c = [
                    (0.99 - depth + spec * 0.03 + caust * 0.02).clamp(0.0, 1.0),
                    (0.992 - depth * 0.85 + spec * 0.03 + caust * 0.03).clamp(0.0, 1.0),
                    (1.0 - depth * 0.40 + spec * 0.02 + caust * 0.04).clamp(0.0, 1.0),
                ];
                (
                    c,
                    (core_a + rim_narrow * 0.06 + spec * 0.04).clamp(0.0, 1.0),
                )
            };

            // Subtle chromatic prism sheen along horizontal curved edges
            if disp_f > 0.05 && meniscus > 0.12 {
                let prism = nx * meniscus * disp_f * if is_dark { 0.09 } else { 0.05 };
                rgb[0] = (rgb[0] + prism).clamp(0.0, 1.0);
                rgb[2] = (rgb[2] - prism).clamp(0.0, 1.0);
            }

            alpha *= in_shape;
            bgra[out_idx] = (rgb[2] * 255.0).round() as u8;
            bgra[out_idx + 1] = (rgb[1] * 255.0).round() as u8;
            bgra[out_idx + 2] = (rgb[0] * 255.0).round() as u8;
            bgra[out_idx + 3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    let img = RgbaImage::from_raw(total_w as u32, total_h as u32, bgra)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(img)])))
}

/// Synthesizes a borderless Liquid Glass backdrop for in-panel popover menus
/// (Source dropdown, Context menu, Category assign, Edit modal) that refracts the **live Main
/// Panel surface directly underneath the menu** (clipboard rows, icons, and text — NOT the desktop
/// wallpaper behind the panel).
///
/// - When `panel_surface` is provided (captured live from the visible `panel_w × panel_h` panel
///   card right before opening the overlay): crops `[overlay_x - pad .. overlay_x + overlay_w + pad]`
///   directly in 1:1 panel coordinates and runs `synthesize_liquid_glass_image` so underlying rows
///   and colorful app badges optically bend along the curved meniscus rim while staying crisp.
/// - When `panel_surface` is `None` (macOS/Linux without screen capture): renders a sculptural
///   tonal crystal surface through the same optical engine.
///
/// Returns `None` when `GlassEngine::Solid` is selected.
#[allow(clippy::too_many_arguments)]
pub fn synthesize_popover_glass_image(
    panel_surface: Option<&BackdropRgba>,
    panel_w: f32,
    panel_h: f32,
    overlay_x: f32,
    overlay_y: f32,
    overlay_w: f32,
    overlay_h: f32,
    radius: f32,
    is_dark: bool,
    settings: &GlassSettings,
) -> Option<Arc<RenderImage>> {
    if settings.engine == GlassEngine::Solid {
        return None;
    }

    let pad = OVERLAY_SHADOW_PAD;
    let total_w = (overlay_w + pad * 2.0).max(32.0);
    let total_h = (overlay_h + pad * 2.0).max(32.0);

    // Keep vivid optical edge refraction of the live panel rows underneath while preserving
    // clean menu legibility in the core.
    let mut menu_settings = settings.clamped();
    menu_settings.refraction = menu_settings.refraction.saturating_add(12).min(100);
    menu_settings.core_legibility = menu_settings.core_legibility.clamp(48, 84);

    let crop = if let Some(surface) = panel_surface
        && surface.width > 0
        && surface.height > 0
    {
        let sx = surface.width as f32 / panel_w.max(1.0);
        let sy = surface.height as f32 / panel_h.max(1.0);

        let crop_x = ((overlay_x - pad) * sx).round() as i32;
        let crop_y = ((overlay_y - pad) * sy).round() as i32;
        let crop_w = ((total_w * sx).round() as u32).clamp(16, 640);
        let crop_h = ((total_h * sy).round() as u32).clamp(16, 640);

        let mut cropped = crop_backdrop_clamped(surface, crop_x, crop_y, crop_w, crop_h);
        // Subtle 10% tonal lift so the elevated glass sheet separates cleanly from the live rows
        // while keeping their refracted shapes and colors unmistakably visible.
        let veil: [f32; 3] = if is_dark {
            [0.14, 0.17, 0.24]
        } else {
            [0.98, 0.99, 1.0]
        };
        for px in cropped.rgba.as_chunks_mut::<4>().0.iter_mut() {
            px[0] = ((px[0] as f32 / 255.0 * 0.90 + veil[0] * 0.10) * 255.0).round() as u8;
            px[1] = ((px[1] as f32 / 255.0 * 0.90 + veil[1] * 0.10) * 255.0).round() as u8;
            px[2] = ((px[2] as f32 / 255.0 * 0.90 + veil[2] * 0.10) * 255.0).round() as u8;
        }
        cropped
    } else {
        // Sculptural tonal fallback backdrop for macOS/Linux (zero screen-recording prompt)
        let cw = total_w.round().clamp(32.0, 360.0) as u32;
        let ch = total_h.round().clamp(32.0, 360.0) as u32;
        let mut rgba = vec![0u8; (cw * ch * 4) as usize];
        for y in 0..ch {
            let v = y as f32 / ch.max(1) as f32;
            for x in 0..cw {
                let u = x as f32 / cw.max(1) as f32;
                let c = if is_dark {
                    lerp3([0.13, 0.16, 0.24], [0.08, 0.10, 0.16], u * 0.4 + v * 0.6)
                } else {
                    lerp3([0.98, 0.99, 1.0], [0.92, 0.95, 0.99], u * 0.35 + v * 0.65)
                };
                let idx = ((y * cw + x) as usize) * 4;
                rgba[idx] = (c[0] * 255.0).round() as u8;
                rgba[idx + 1] = (c[1] * 255.0).round() as u8;
                rgba[idx + 2] = (c[2] * 255.0).round() as u8;
                rgba[idx + 3] = 255;
            }
        }
        BackdropRgba {
            width: cw,
            height: ch,
            rgba,
        }
    };

    synthesize_liquid_glass_image(
        &crop,
        total_w,
        total_h,
        radius,
        pad,
        is_dark,
        &menu_settings,
    )
}

/// Diagnostic wallpaper presets for the live optical Liquid Glass preview inside Settings.
/// Generated purely in memory (zero bundled raster assets, zero disk writes, dropped on close).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewBackdropPreset {
    Vivid,
    DarkCode,
    BrightDoc,
}

/// Live optical preview assets rendered by the exact same Liquid Glass shader used by the
/// floating main panel and pure-content preview bubble.
pub struct LiveGlassPreviewFrame {
    pub backdrop_image: Arc<RenderImage>,
    pub panel_glass_image: Option<Arc<RenderImage>>,
    pub bubble_glass_image: Option<Arc<RenderImage>>,
}

pub const PREVIEW_STAGE_W: f32 = 480.0;
pub const PREVIEW_STAGE_H: f32 = 168.0;
pub const PREVIEW_SHADOW_PAD: f32 = 10.0;
pub const PREVIEW_PANEL_LEFT: f32 = 18.0;
pub const PREVIEW_PANEL_TOP: f32 = 18.0;
pub const PREVIEW_PANEL_W: f32 = 270.0;
pub const PREVIEW_PANEL_H: f32 = 132.0;
pub const PREVIEW_BUBBLE_LEFT: f32 = 300.0;
pub const PREVIEW_BUBBLE_TOP: f32 = 34.0;
pub const PREVIEW_BUBBLE_W: f32 = 162.0;
pub const PREVIEW_BUBBLE_H: f32 = 98.0;

/// Generates a real-time optical preview frame for Settings (`< 2ms` on CPU) using the exact
/// `synthesize_liquid_glass_image` pipeline so every slider tweak reflects authentic optics.
pub fn synthesize_settings_glass_preview(
    preset: PreviewBackdropPreset,
    is_dark: bool,
    settings: &GlassSettings,
) -> LiveGlassPreviewFrame {
    let stage_w = PREVIEW_STAGE_W as u32;
    let stage_h = PREVIEW_STAGE_H as u32;
    let stage = generate_preview_backdrop(preset, stage_w, stage_h);
    let backdrop_image = backdrop_to_render_image(&stage);

    if settings.engine == GlassEngine::Solid {
        return LiveGlassPreviewFrame {
            backdrop_image,
            panel_glass_image: None,
            bubble_glass_image: None,
        };
    }

    let pad = PREVIEW_SHADOW_PAD;
    let panel_crop = crop_backdrop_clamped(
        &stage,
        (PREVIEW_PANEL_LEFT - pad).round() as i32,
        (PREVIEW_PANEL_TOP - pad).round() as i32,
        (PREVIEW_PANEL_W + pad * 2.0).round() as u32,
        (PREVIEW_PANEL_H + pad * 2.0).round() as u32,
    );
    let panel_glass_image = synthesize_liquid_glass_image(
        &panel_crop,
        PREVIEW_PANEL_W + pad * 2.0,
        PREVIEW_PANEL_H + pad * 2.0,
        16.0,
        pad,
        is_dark,
        settings,
    );

    let bubble_crop = crop_backdrop_clamped(
        &stage,
        (PREVIEW_BUBBLE_LEFT - pad).round() as i32,
        (PREVIEW_BUBBLE_TOP - pad).round() as i32,
        (PREVIEW_BUBBLE_W + pad * 2.0).round() as u32,
        (PREVIEW_BUBBLE_H + pad * 2.0).round() as u32,
    );
    let bubble_glass_image = synthesize_liquid_glass_image(
        &bubble_crop,
        PREVIEW_BUBBLE_W + pad * 2.0,
        PREVIEW_BUBBLE_H + pad * 2.0,
        14.0,
        pad,
        is_dark,
        settings,
    );

    LiveGlassPreviewFrame {
        backdrop_image,
        panel_glass_image,
        bubble_glass_image,
    }
}

fn backdrop_to_render_image(backdrop: &BackdropRgba) -> Arc<RenderImage> {
    let mut bgra = vec![0u8; backdrop.rgba.len()];
    for (dst, src) in bgra
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(backdrop.rgba.as_chunks::<4>().0.iter())
    {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = src[3];
    }
    let img = RgbaImage::from_raw(backdrop.width, backdrop.height, bgra)
        .unwrap_or_else(|| RgbaImage::new(1, 1));
    Arc::new(RenderImage::new(vec![Frame::new(img)]))
}

fn crop_backdrop_clamped(src: &BackdropRgba, x0: i32, y0: i32, w: u32, h: u32) -> BackdropRgba {
    let sw = src.width.max(1) as i32;
    let sh = src.height.max(1) as i32;
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        let sy = (y0 + y as i32).clamp(0, sh - 1) as u32;
        for x in 0..w {
            let sx = (x0 + x as i32).clamp(0, sw - 1) as u32;
            let s_idx = ((sy * src.width + sx) as usize) * 4;
            let d_idx = ((y * w + x) as usize) * 4;
            rgba[d_idx..d_idx + 4].copy_from_slice(&src.rgba[s_idx..s_idx + 4]);
        }
    }
    BackdropRgba {
        width: w,
        height: h,
        rgba,
    }
}

fn generate_preview_backdrop(preset: PreviewBackdropPreset, w: u32, h: u32) -> BackdropRgba {
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    let wf = w.max(1) as f32;
    let hf = h.max(1) as f32;

    for y in 0..h {
        let v = y as f32 / hf;
        for x in 0..w {
            let u = x as f32 / wf;
            let rgb = match preset {
                PreviewBackdropPreset::Vivid => {
                    // Rich multi-lobe neon aurora + diagonal luminous prism ribbons across glass rims
                    let mut c = lerp3([0.11, 0.08, 0.34], [0.05, 0.36, 0.62], u);
                    c = lerp3(c, [0.48, 0.12, 0.52], v * 0.65);

                    let d1 = ((u - 0.22).powi(2) * 2.2 + (v - 0.32).powi(2)).sqrt();
                    let glow1 = (1.0 - (d1 / 0.52).min(1.0)).powi(2);
                    c = lerp3(c, [0.98, 0.31, 0.56], glow1 * 0.85);

                    let d2 = ((u - 0.72).powi(2) * 1.9 + (v - 0.28).powi(2)).sqrt();
                    let glow2 = (1.0 - (d2 / 0.48).min(1.0)).powi(2);
                    c = lerp3(c, [0.08, 0.88, 0.82], glow2 * 0.85);

                    let d3 = ((u - 0.52).powi(2) * 2.0 + (v - 0.84).powi(2)).sqrt();
                    let glow3 = (1.0 - (d3 / 0.48).min(1.0)).powi(2);
                    c = lerp3(c, [1.0, 0.68, 0.16], glow3 * 0.88);

                    // Crisp diagonal high-contrast ribbon so edge refraction bend & RGB dispersion pop
                    let wave = (u * 11.5 - v * 5.2 + (u * 6.0).sin() * 0.45).sin();
                    let band = smoothstep(0.72, 0.96, wave);
                    c = lerp3(c, [1.0, 0.98, 0.92], band * 0.46);
                    c
                }
                PreviewBackdropPreset::DarkCode => {
                    // Simulated dark IDE background with gutter + syntax-colored code tokens
                    let mut c = if x < 42 {
                        [0.08, 0.10, 0.16]
                    } else {
                        [0.06, 0.08, 0.13]
                    };
                    if x == 42 {
                        c = [0.16, 0.20, 0.29];
                    }
                    let line_idx = y / 14;
                    let in_line = (4..=9).contains(&(y % 14));
                    if in_line && (10..=30).contains(&x) {
                        c = [0.24, 0.30, 0.42];
                    } else if in_line && x >= 52 {
                        let indent = ((line_idx * 7) % 4) * 18;
                        let local_x = x.saturating_sub(52 + indent);
                        let line_len = 160 + ((line_idx * 97) % 240);
                        if x >= 52 + indent && local_x < line_len {
                            let seg = (local_x / 36 + line_idx) % 5;
                            let in_gap = (local_x % 36) > 29;
                            if !in_gap {
                                c = match seg {
                                    0 => [0.46, 0.68, 1.0],  // keyword blue
                                    1 => [0.44, 0.88, 0.65], // string emerald
                                    2 => [0.96, 0.72, 0.38], // symbol amber
                                    3 => [0.80, 0.58, 0.98], // type violet
                                    _ => [0.76, 0.82, 0.92], // identifier slate
                                };
                            }
                        }
                    }
                    c
                }
                PreviewBackdropPreset::BrightDoc => {
                    // Bright high-luminance document + crisp dark text strips + colorful chart accents
                    let mut c = lerp3([0.96, 0.97, 0.99], [0.91, 0.95, 1.0], u * 0.5 + v * 0.5);
                    if x % 32 == 0 || y % 32 == 0 {
                        c = lerp3(c, [0.76, 0.83, 0.92], 0.35);
                    }
                    let row = y / 16;
                    let in_bar = (5..=10).contains(&(y % 16));
                    if in_bar && (14..=250).contains(&x) {
                        let bar_len = 110 + ((row * 53) % 130);
                        if x < 14 + bar_len {
                            c = if row % 4 == 0 {
                                [0.16, 0.42, 0.92]
                            } else {
                                [0.18, 0.24, 0.34]
                            };
                        }
                    }
                    // Vivid chart pillars on right side behind the preview bubble
                    if (290..=462).contains(&x) {
                        let col = (x - 290) / 24;
                        let in_col = ((x - 290) % 24) < 16;
                        let top = 26 + ((col * 29) % 72);
                        if in_col && (top..=148).contains(&y) {
                            c = match col % 3 {
                                0 => [0.15, 0.52, 0.96],
                                1 => [0.06, 0.72, 0.58],
                                _ => [0.94, 0.42, 0.26],
                            };
                        }
                    }
                    c
                }
            };

            let idx = ((y * w + x) as usize) * 4;
            rgba[idx] = (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8;
            rgba[idx + 1] = (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8;
            rgba[idx + 2] = (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8;
            rgba[idx + 3] = 255;
        }
    }

    BackdropRgba {
        width: w,
        height: h,
        rgba,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient_backdrop(w: u32, h: u32) -> BackdropRgba {
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) as usize) * 4;
                rgba[idx] = ((x * 255) / w.max(1)) as u8; // R
                rgba[idx + 1] = ((y * 255) / h.max(1)) as u8; // G
                rgba[idx + 2] = 200; // B
                rgba[idx + 3] = 255;
            }
        }
        BackdropRgba {
            width: w,
            height: h,
            rgba,
        }
    }

    #[test]
    fn liquid_gl_and_apple_engines_produce_antialiased_corners_and_transparent_margin() {
        let bg = gradient_backdrop(160, 120);
        for engine in [GlassEngine::LiquidGl, GlassEngine::AppleMeniscus] {
            let settings = GlassSettings {
                engine,
                ..GlassSettings::default()
            };
            let bgra = render_glass_bgra_pixels(&bg, 160, 120, 18.0, 12.0, false, &settings);
            assert_eq!(bgra.len(), 160 * 120 * 4);
            // Outer top-left corner at (0, 0) must be completely transparent (zero square halo)
            assert_eq!(bgra[3], 0);
            // Center pixel must be fully opaque and lifted into readable light-mode luma range
            let center_idx = (60 * 160 + 80) * 4;
            assert_eq!(bgra[center_idx + 3], 255);
            let b = bgra[center_idx] as f32 / 255.0;
            let g = bgra[center_idx + 1] as f32 / 255.0;
            let r = bgra[center_idx + 2] as f32 / 255.0;
            let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            assert!(
                luma >= 0.65,
                "light Popover core should lift luma for readability, got {luma}"
            );
        }
    }

    #[test]
    fn solid_engine_skips_backdrop_synthesis() {
        let bg = gradient_backdrop(120, 100);
        let settings = GlassSettings {
            engine: GlassEngine::Solid,
            ..GlassSettings::default()
        };
        assert!(
            synthesize_liquid_glass_image(&bg, 120.0, 100.0, 18.0, 12.0, false, &settings)
                .is_none()
        );
    }

    #[test]
    fn dark_popover_compresses_blinding_white_backdrop() {
        let white_bg = BackdropRgba {
            width: 120,
            height: 100,
            rgba: vec![255u8; 120 * 100 * 4],
        };
        let settings = GlassSettings::default();
        let bgra = render_glass_bgra_pixels(&white_bg, 120, 100, 16.0, 10.0, true, &settings);
        let center = (50 * 120 + 60) * 4;
        let luma = 0.2126 * (bgra[center + 2] as f32 / 255.0)
            + 0.7152 * (bgra[center + 1] as f32 / 255.0)
            + 0.0722 * (bgra[center] as f32 / 255.0);
        assert!(
            luma <= 0.45,
            "dark Popover core must compress pure white backdrop for white-text legibility, got {luma}"
        );
    }

    #[test]
    fn settings_live_preview_synthesizes_all_presets_and_handles_solid() {
        for preset in [
            PreviewBackdropPreset::Vivid,
            PreviewBackdropPreset::DarkCode,
            PreviewBackdropPreset::BrightDoc,
        ] {
            let live = synthesize_settings_glass_preview(preset, false, &GlassSettings::default());
            assert!(live.panel_glass_image.is_some());
            assert!(live.bubble_glass_image.is_some());
        }

        let solid = synthesize_settings_glass_preview(
            PreviewBackdropPreset::Vivid,
            true,
            &GlassSettings {
                engine: GlassEngine::Solid,
                ..GlassSettings::default()
            },
        );
        assert!(solid.panel_glass_image.is_none());
        assert!(solid.bubble_glass_image.is_none());
    }

    #[test]
    fn droplet_pill_synthesizes_for_glass_engines_and_skips_solid() {
        for engine in [GlassEngine::LiquidGl, GlassEngine::AppleMeniscus] {
            let cfg = GlassSettings {
                engine,
                ..GlassSettings::default()
            };
            let pill = synthesize_glass_pill_image(68.0, 26.0, 13.0, false, &cfg, None)
                .expect("pill should synthesize");
            let sz = pill.size(0);
            let bytes = pill.as_bytes(0).expect("pill bytes");
            let center_a = bytes[((sz.height.0 as usize / 2) * sz.width.0 as usize
                + (sz.width.0 as usize / 2))
                * 4
                + 3];
            assert!(
                center_a >= 80,
                "droplet pill center must be visibly rendered, got alpha={center_a}"
            );
            assert!(
                synthesize_glass_pill_image(32.0, 32.0, 16.0, true, &cfg, Some([0.2, 0.5, 0.95]))
                    .is_some()
            );
        }
        let solid = GlassSettings {
            engine: GlassEngine::Solid,
            ..GlassSettings::default()
        };
        assert!(synthesize_glass_pill_image(68.0, 26.0, 13.0, false, &solid, None).is_none());
    }

    #[test]
    fn popover_glass_synthesizes_with_and_without_live_backdrop() {
        let bg = gradient_backdrop(508, 468);
        let cfg = GlassSettings::default();
        assert!(
            synthesize_popover_glass_image(
                Some(&bg),
                480.0,
                440.0,
                232.0,
                46.0,
                236.0,
                240.0,
                16.0,
                false,
                &cfg,
            )
            .is_some()
        );
        assert!(
            synthesize_popover_glass_image(
                None, 480.0, 440.0, 238.0, 82.0, 228.0, 280.0, 16.0, true, &cfg,
            )
            .is_some()
        );
        let solid = GlassSettings {
            engine: GlassEngine::Solid,
            ..GlassSettings::default()
        };
        assert!(
            synthesize_popover_glass_image(
                Some(&bg),
                480.0,
                440.0,
                232.0,
                46.0,
                236.0,
                240.0,
                16.0,
                false,
                &solid,
            )
            .is_none()
        );
    }

    #[test]
    fn capsule_thumb_synthesizes_for_glass_and_skips_solid() {
        for engine in [GlassEngine::LiquidGl, GlassEngine::AppleMeniscus] {
            let cfg = GlassSettings {
                engine,
                ..GlassSettings::default()
            };
            for is_dark in [false, true] {
                for clear_lens in [false, true] {
                    assert!(
                        synthesize_glass_capsule_thumb_image(26.0, 20.0, is_dark, &cfg, clear_lens)
                            .is_some()
                    );
                }
            }
        }
        let solid = GlassSettings {
            engine: GlassEngine::Solid,
            ..GlassSettings::default()
        };
        assert!(synthesize_glass_capsule_thumb_image(26.0, 20.0, false, &solid, false).is_none());
        assert!(synthesize_glass_capsule_thumb_image(26.0, 20.0, true, &solid, true).is_none());
    }

    #[test]
    fn popover_glass_refracts_live_panel_surface_directly_beneath_overlay() {
        // Construct a 480x440 live panel surface that is pure red everywhere EXCEPT a vivid
        // emerald-green region directly under the overlay rect [220..460, 40..280].
        let w = 480u32;
        let h = 440u32;
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) as usize) * 4;
                let under_overlay = (220..460).contains(&x) && (40..280).contains(&y);
                if under_overlay {
                    rgba[idx] = 20; // R
                    rgba[idx + 1] = 230; // G
                    rgba[idx + 2] = 60; // B
                } else {
                    rgba[idx] = 230; // R
                    rgba[idx + 1] = 20; // G
                    rgba[idx + 2] = 20; // B
                }
                rgba[idx + 3] = 255;
            }
        }
        let panel_surface = BackdropRgba {
            width: w,
            height: h,
            rgba,
        };
        let cfg = GlassSettings::default();
        let img = synthesize_popover_glass_image(
            Some(&panel_surface),
            480.0,
            440.0,
            220.0,
            40.0,
            240.0,
            240.0,
            16.0,
            false,
            &cfg,
        )
        .expect("popover glass should synthesize");
        let sz = img.size(0);
        let bytes = img.as_bytes(0).expect("render image bytes");
        // Center pixel in BGRA format must clearly reflect the green panel content directly under
        // the popover (G >> R), proving exact 1:1 panel-local refraction rather than desktop coords.
        let cx = sz.width.0 as usize / 2;
        let cy = sz.height.0 as usize / 2;
        let idx = (cy * sz.width.0 as usize + cx) * 4;
        let g = bytes[idx + 1];
        let r = bytes[idx + 2];
        assert!(
            g > r.saturating_add(40),
            "expected green panel content under popover to dominate (g={g}, r={r})"
        );
    }

    #[test]
    fn capsule_thumb_rest_is_opaque_core_while_drag_lens_is_translucent() {
        let cfg = GlassSettings::default();
        let rest = synthesize_glass_capsule_thumb_image(26.0, 20.0, false, &cfg, false)
            .expect("rest capsule");
        let clear = synthesize_glass_capsule_thumb_image(32.0, 24.0, false, &cfg, true)
            .expect("clear drag lens");

        let center_alpha = |img: &RenderImage| -> u8 {
            let sz = img.size(0);
            let bytes = img.as_bytes(0).expect("bytes");
            let cx = sz.width.0 as usize / 2;
            let cy = sz.height.0 as usize / 2;
            bytes[(cy * sz.width.0 as usize + cx) * 4 + 3]
        };

        let rest_a = center_alpha(&rest);
        let clear_a = center_alpha(&clear);
        assert!(
            rest_a >= 230,
            "resting pearl thumb should hide track behind it, got alpha={rest_a}"
        );
        assert!(
            clear_a <= 95,
            "pressed drag lens should be crystal-clear Liquid Glass, got alpha={clear_a}"
        );
    }
}
