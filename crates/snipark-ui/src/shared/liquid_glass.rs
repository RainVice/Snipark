use std::sync::Arc;

use gpui::{RenderImage, SpringConfig};
use image::{Frame, RgbaImage};
use snipark_domain::{GlassEngine, GlassSettings, Rect};
use snipark_platform::BackdropRgba;

/// Transparent outer margin (logical DIPs) around Windows floating glass windows so our
/// premultiplied/straight DirectComposition surface renders a genuine soft floating shadow,
/// silky anti-aliased rounded corners, AND bouncy Liquid Glass spring overshoot without clipping.
#[cfg(target_os = "windows")]
pub const GLASS_SHADOW_PAD: f32 = 20.0;

#[cfg(not(target_os = "windows"))]
pub const GLASS_SHADOW_PAD: f32 = 0.0;

/// Bouncy, underdamped Q弹 spring presets tuned for responsive Apple Liquid Glass feel
/// (~180–240ms settle with crisp elastic overshoot, zero sluggish tail).
pub const SPRING_PANEL_ENTER: SpringConfig = SpringConfig::new(880.0, 32.0, 1.0);
pub const SPRING_BUBBLE_ENTER: SpringConfig = SpringConfig::new(920.0, 33.0, 1.0);
pub const SPRING_POPOVER_ENTER: SpringConfig = SpringConfig::new(980.0, 34.0, 1.0);
pub const SPRING_SLIDE_CAPSULE: SpringConfig = SpringConfig::new(620.0, 23.0, 1.0);
pub const SPRING_TOGGLE_THUMB: SpringConfig = SpringConfig::new(660.0, 22.0, 1.0);
/// Tactile jelly press/release spring (`ζ ≈ 0.40`) driving button press squash, droplet swell,
/// and elastic rebound on release across all Liquid Glass controls.
pub const SPRING_GLASS_PRESS: SpringConfig = SpringConfig::new(760.0, 22.0, 1.0);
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

/// Fast quantized FNV-1a fingerprint over a `16×16` sample grid of `backdrop` (`<5µs`).
/// Quantizes each RGB channel by `>> 2` so minor video/dither noise is ignored while any visible
/// window switch, scroll, video frame, or drag movement invalidates immediately.
pub fn backdrop_fingerprint(backdrop: &BackdropRgba) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let mut hash = FNV_OFFSET;
    hash ^= backdrop.width as u64;
    hash = hash.wrapping_mul(FNV_PRIME);
    hash ^= backdrop.height as u64;
    hash = hash.wrapping_mul(FNV_PRIME);
    if backdrop.width == 0 || backdrop.height == 0 || backdrop.rgba.len() < 4 {
        return hash;
    }
    let cols = 16u32.min(backdrop.width);
    let rows = 16u32.min(backdrop.height);
    for ry in 0..rows {
        let y = (((ry as f32 + 0.5) / rows as f32) * backdrop.height as f32) as u32;
        let y = y.min(backdrop.height - 1);
        for rx in 0..cols {
            let x = (((rx as f32 + 0.5) / cols as f32) * backdrop.width as f32) as u32;
            let x = x.min(backdrop.width - 1);
            let idx = ((y * backdrop.width + x) as usize) * 4;
            if idx + 2 < backdrop.rgba.len() {
                let q = (((backdrop.rgba[idx] >> 2) as u64) << 12)
                    | (((backdrop.rgba[idx + 1] >> 2) as u64) << 6)
                    | ((backdrop.rgba[idx + 2] >> 2) as u64);
                hash ^= q;
                hash = hash.wrapping_mul(FNV_PRIME);
            }
        }
    }
    hash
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
    let core_strength = (settings.core_legibility as f32 / 100.0).max(0.42);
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
    let bevel_px = (bevel_frac * min_dim)
        .clamp(6.0, 38.0)
        .min((min_dim * 0.44).max(4.0));
    let aberration = settings.dispersion as f32 / 100.0;
    let use_apple = settings.engine == GlassEngine::AppleMeniscus;

    let mut out_bgra = vec![0u8; ow * oh * 4];
    let shadow_strength = if is_dark { 0.44 } else { 0.22 };
    let shadow_y_off = (pad_px * 0.30).min(4.0);

    for y in 0..oh {
        let fy = y as f32 + 0.5;
        let py = fy - center_y;
        for x in 0..ow {
            let fx = x as f32 + 0.5;
            let px = fx - center_x;

            let dmask = sd_round_box(px, py, half_w, half_h, radius);
            let out_idx = (y * ow + x) * 4;

            // Outside the glass silhouette: soft elevation drop shadow fading smoothly to 0 before edge.
            // Clamping `sd` at 0.0 ensures the shadow attaches right below the bottom edge with zero bright gap.
            if dmask > 0.75 {
                if pad_px >= 2.0 {
                    let sd = sd_round_box(px, py - shadow_y_off, half_w, half_h, radius).max(0.0);
                    if sd < pad_px {
                        let edge_fade = 1.0 - smoothstep(pad_px * 0.55, pad_px, dmask);
                        let drop = (-sd * (2.8 / pad_px)).exp() * shadow_strength * edge_fade;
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

/// Soft floating drop-shadow padding (logical DIPs) around interactive Snell's-law Liquid Glass
/// convex lens droplets (segmented control, toggle switch, and slider thumbs while dragging).
pub const LENS_SHADOW_PAD: f32 = 8.0;

/// Soft floating drop-shadow padding around secondary-refraction Liquid Glass popover menus.
pub const OVERLAY_SHADOW_PAD: f32 = 12.0;

const LENS_RENDER_SCALE: f32 = 2.0;
const MAX_MONITOR_BACKDROP_DIM: usize = 960;

/// Pre-captured monitor backdrop holding a compact downsampled sharp RGB buffer alongside a
/// pre-computed heavy 3-pass Gaussian frosted buffer so floating panels and the Settings window
/// synthesize real-time 60+ fps Liquid Glass while dragging in `<1.2ms` with zero per-frame blur.
#[derive(Clone)]
pub struct MonitorGlassBackdrop {
    pub work_area: Rect,
    pub scale: f32,
    sharp_w: usize,
    sharp_h: usize,
    sharp_rgb: Arc<Vec<u8>>,
    frosted_w: usize,
    frosted_h: usize,
    frosted_rgb: Arc<Vec<u8>>,
}

impl MonitorGlassBackdrop {
    /// Builds a [`MonitorGlassBackdrop`] directly from raw RGBA pixels covering `work_area`.
    /// Pre-computes the heavy Gaussian frosted buffer once; also used by deterministic unit tests.
    pub fn from_backdrop_rgba(work_area: Rect, scale: f32, raw: BackdropRgba) -> Option<Self> {
        let rw = raw.width as usize;
        let rh = raw.height as usize;
        let min_bytes = rw.checked_mul(rh).and_then(|n| n.checked_mul(4))?;
        if rw < 4
            || rh < 4
            || raw.rgba.len() < min_bytes
            || !work_area.size.width.is_finite()
            || !work_area.size.height.is_finite()
            || work_area.size.width <= 1.0
            || work_area.size.height <= 1.0
        {
            return None;
        }

        let norm_scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };

        // Keep sharp buffer capped at MAX_MONITOR_BACKDROP_DIM on the longest edge (~1-1.5MB RAM)
        let (sharp_w, sharp_h, sharp_rgb) =
            if rw > MAX_MONITOR_BACKDROP_DIM || rh > MAX_MONITOR_BACKDROP_DIM {
                let ratio = MAX_MONITOR_BACKDROP_DIM as f32 / rw.max(rh) as f32;
                let dw = ((rw as f32 * ratio).round() as usize).max(4);
                let dh = ((rh as f32 * ratio).round() as usize).max(4);
                let mut dst = vec![0u8; dw * dh * 3];
                for y in 0..dh {
                    let sy0 =
                        ((((y as u64 * 4 + 1) * rh as u64) / (dh as u64 * 4)) as usize).min(rh - 1);
                    let sy1 =
                        ((((y as u64 * 4 + 3) * rh as u64) / (dh as u64 * 4)) as usize).min(rh - 1);
                    let r0 = sy0 * rw;
                    let r1 = sy1 * rw;
                    let dst_row = y * dw;
                    for x in 0..dw {
                        let sx0 = ((((x as u64 * 4 + 1) * rw as u64) / (dw as u64 * 4)) as usize)
                            .min(rw - 1);
                        let sx1 = ((((x as u64 * 4 + 3) * rw as u64) / (dw as u64 * 4)) as usize)
                            .min(rw - 1);
                        let i00 = (r0 + sx0) * 4;
                        let i10 = (r0 + sx1) * 4;
                        let i01 = (r1 + sx0) * 4;
                        let i11 = (r1 + sx1) * 4;
                        let o = (dst_row + x) * 3;
                        dst[o] = ((raw.rgba[i00] as u16
                            + raw.rgba[i10] as u16
                            + raw.rgba[i01] as u16
                            + raw.rgba[i11] as u16
                            + 2)
                            >> 2) as u8;
                        dst[o + 1] = ((raw.rgba[i00 + 1] as u16
                            + raw.rgba[i10 + 1] as u16
                            + raw.rgba[i01 + 1] as u16
                            + raw.rgba[i11 + 1] as u16
                            + 2)
                            >> 2) as u8;
                        dst[o + 2] = ((raw.rgba[i00 + 2] as u16
                            + raw.rgba[i10 + 2] as u16
                            + raw.rgba[i01 + 2] as u16
                            + raw.rgba[i11 + 2] as u16
                            + 2)
                            >> 2) as u8;
                    }
                }
                (dw, dh, dst)
            } else {
                let mut dst = vec![0u8; rw * rh * 3];
                for (dst_px, src_px) in dst
                    .as_chunks_mut::<3>()
                    .0
                    .iter_mut()
                    .zip(raw.rgba.as_chunks::<4>().0.iter())
                {
                    dst_px[0] = src_px[0];
                    dst_px[1] = src_px[1];
                    dst_px[2] = src_px[2];
                }
                (rw, rh, dst)
            };

        // Pre-compute heavy Gaussian frosted buffer once (1/2 of sharp == ~1/4 of full monitor res)
        // via 3-pass separable box blur (~0.8ms total), completely eliminating per-frame blur work.
        let frosted_w = (sharp_w / 2).max(4);
        let frosted_h = (sharp_h / 2).max(4);
        let mut frosted_f32 =
            downsample_rgb_u8_to_f32(&sharp_rgb, sharp_w, sharp_h, frosted_w, frosted_h);
        let blur_radius = ((frosted_w.max(frosted_h) as f32 * 0.011).round() as usize).clamp(2, 5);
        separable_box_blur_rgb(&mut frosted_f32, frosted_w, frosted_h, blur_radius);
        separable_box_blur_rgb(&mut frosted_f32, frosted_w, frosted_h, blur_radius);
        separable_box_blur_rgb(&mut frosted_f32, frosted_w, frosted_h, blur_radius);

        let mut frosted_rgb = vec![0u8; frosted_w * frosted_h * 3];
        for (dst_px, src_px) in frosted_rgb
            .as_chunks_mut::<3>()
            .0
            .iter_mut()
            .zip(frosted_f32.iter())
        {
            dst_px[0] = (src_px[0].clamp(0.0, 1.0) * 255.0).round() as u8;
            dst_px[1] = (src_px[1].clamp(0.0, 1.0) * 255.0).round() as u8;
            dst_px[2] = (src_px[2].clamp(0.0, 1.0) * 255.0).round() as u8;
        }

        Some(Self {
            work_area,
            scale: norm_scale,
            sharp_w,
            sharp_h,
            sharp_rgb: Arc::new(sharp_rgb),
            frosted_w,
            frosted_h,
            frosted_rgb: Arc::new(frosted_rgb),
        })
    }

    /// Samples the average BT.709 perceived luminance (`0.0 = black .. 1.0 = white`) of the
    /// underlying desktop region covered by `rect` directly from the pre-blurred backdrop (`<0.01ms`).
    pub fn measure_region_luminance(&self, rect: Rect) -> f32 {
        let wa_w = self.work_area.size.width.max(1.0);
        let wa_h = self.work_area.size.height.max(1.0);
        let u0 = ((rect.origin.x - self.work_area.origin.x) / wa_w).clamp(0.0, 1.0);
        let v0 = ((rect.origin.y - self.work_area.origin.y) / wa_h).clamp(0.0, 1.0);
        let u1 =
            (((rect.origin.x + rect.size.width) - self.work_area.origin.x) / wa_w).clamp(u0, 1.0);
        let v1 =
            (((rect.origin.y + rect.size.height) - self.work_area.origin.y) / wa_h).clamp(v0, 1.0);

        let fw_f = self.frosted_w as f32;
        let fh_f = self.frosted_h as f32;
        let frosted = self.frosted_rgb.as_slice();
        const GRID: usize = 16;
        let mut sum = 0.0f32;
        let mut count = 0u32;
        for gy in 0..GRID {
            let ty = (gy as f32 + 0.5) / GRID as f32;
            let v = v0 + (v1 - v0) * ty;
            for gx in 0..GRID {
                let tx = (gx as f32 + 0.5) / GRID as f32;
                let u = u0 + (u1 - u0) * tx;
                let rgb = sample_bilinear_rgb_u8(
                    frosted,
                    self.frosted_w,
                    self.frosted_h,
                    u * fw_f,
                    v * fh_f,
                );
                sum += 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
                count += 1;
            }
        }
        if count == 0 {
            0.5
        } else {
            (sum / count as f32).clamp(0.0, 1.0)
        }
    }
}

/// Visual calibration profile for [`synthesize_realtime_window_glass`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RealtimeGlassProfile {
    /// Floating clipboard panel & bubble: respects user `core_legibility` with a safe legibility
    /// floor and gently diffused bevel refraction so underlying code lines never shred footer hints.
    FloatingPanel,
    /// Preferences window: genuine high-translucency frosted glass with sleek decoupled edge bevels
    /// that let live blurred colors and window silhouettes shine clearly through in both adaptive
    /// Light and Dark modes.
    SettingsWindow,
}

/// Captures `work_area` on Windows via `snipark_platform::capture_monitor_backdrop_rgba` and
/// pre-computes its frosted Gaussian backdrop once for snapshot/compatibility mode dragging.
/// Returns `None` on non-Windows platforms.
pub fn build_monitor_glass_backdrop(work_area: Rect, scale: f32) -> Option<MonitorGlassBackdrop> {
    let raw = snipark_platform::capture_monitor_backdrop_rgba(work_area, scale)?;
    MonitorGlassBackdrop::from_backdrop_rgba(work_area, scale, raw)
}

/// Synthesizes a live real-time Liquid Glass texture directly from a single-window penetration
/// capture (`BackdropRgba` covering the exact window rect, e.g. from `WDA_EXCLUDEFROMCAPTURE`
/// live 20 FPS polling) using the same unified optical shader as [`synthesize_realtime_window_glass`].
#[allow(clippy::too_many_arguments)]
pub fn synthesize_live_window_glass(
    raw: BackdropRgba,
    logical_w: f32,
    logical_h: f32,
    radius: f32,
    shadow_pad: f32,
    is_dark: bool,
    settings: &GlassSettings,
    profile: RealtimeGlassProfile,
) -> Option<Arc<RenderImage>> {
    if settings.engine == GlassEngine::Solid
        || !logical_w.is_finite()
        || !logical_h.is_finite()
        || logical_w <= 4.0
        || logical_h <= 4.0
    {
        return None;
    }
    let rect = Rect::new(0.0, 0.0, logical_w, logical_h);
    let snapshot = MonitorGlassBackdrop::from_backdrop_rgba(rect, 1.0, raw)?;
    synthesize_realtime_window_glass(
        &snapshot, rect, radius, shadow_pad, is_dark, settings, profile,
    )
}

/// Synthesizes a real-time Liquid Glass window surface (`<1.2ms` CPU, zero per-frame box blur)
/// by sampling directly from a pre-blurred [`MonitorGlassBackdrop`] at `win_rect`.
///
/// - Returns `None` when `settings.engine == GlassEngine::Solid`.
/// - When `shadow_pad <= 0.0` (e.g. maximized Settings window): produces full-bleed `alpha == 255`.
/// - When `shadow_pad > 0.0` (rounded floating MainPanel or rounded Settings window on Windows):
///   produces smooth antialiased corners (`radius`) + soft elevation drop shadow inside `shadow_pad`
///   with outer corner `(0, 0)` strictly transparent (`alpha == 0`).
pub fn synthesize_realtime_window_glass(
    snapshot: &MonitorGlassBackdrop,
    win_rect: Rect,
    radius: f32,
    shadow_pad: f32,
    is_dark: bool,
    settings: &GlassSettings,
    profile: RealtimeGlassProfile,
) -> Option<Arc<RenderImage>> {
    if settings.engine == GlassEngine::Solid
        || !win_rect.size.width.is_finite()
        || !win_rect.size.height.is_finite()
        || win_rect.size.width <= 4.0
        || win_rect.size.height <= 4.0
    {
        return None;
    }

    let cfg = settings.clamped();
    let max_logical = win_rect.size.width.max(win_rect.size.height);
    let render_scale = (MAX_GLASS_RENDER_DIM as f32 / max_logical).clamp(0.38, 1.0);
    let out_w = ((win_rect.size.width * render_scale).round() as u32).max(8);
    let out_h = ((win_rect.size.height * render_scale).round() as u32).max(8);

    let bgra = render_realtime_window_glass_bgra(
        snapshot,
        win_rect,
        out_w,
        out_h,
        radius * render_scale,
        shadow_pad.max(0.0) * render_scale,
        shadow_pad <= 0.0,
        is_dark,
        &cfg,
        profile,
    );

    let img = RgbaImage::from_raw(out_w, out_h, bgra)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(img)])))
}

#[allow(clippy::too_many_arguments)]
fn render_realtime_window_glass_bgra(
    snapshot: &MonitorGlassBackdrop,
    win_rect: Rect,
    out_w: u32,
    out_h: u32,
    radius_px: f32,
    pad_px: f32,
    opaque_full_bleed: bool,
    is_dark: bool,
    settings: &GlassSettings,
    profile: RealtimeGlassProfile,
) -> Vec<u8> {
    let ow = out_w as usize;
    let oh = out_h as usize;
    let sharp = snapshot.sharp_rgb.as_slice();
    let frosted = snapshot.frosted_rgb.as_slice();
    let sw = snapshot.sharp_w;
    let sh = snapshot.sharp_h;
    let fw = snapshot.frosted_w;
    let fh = snapshot.frosted_h;
    let sw_f = sw as f32;
    let sh_f = sh as f32;
    let fw_f = fw as f32;
    let fh_f = fh as f32;

    let wa_w = snapshot.work_area.size.width.max(1.0);
    let wa_h = snapshot.work_area.size.height.max(1.0);
    let u0 = (win_rect.origin.x - snapshot.work_area.origin.x) / wa_w;
    let v0 = (win_rect.origin.y - snapshot.work_area.origin.y) / wa_h;
    let du_dx = (win_rect.size.width / wa_w) / out_w as f32;
    let dv_dy = (win_rect.size.height / wa_h) / out_h as f32;

    let card_w = (out_w as f32 - 2.0 * pad_px).max(4.0);
    let card_h = (out_h as f32 - 2.0 * pad_px).max(4.0);
    let half_w = card_w * 0.5;
    let half_h = card_h * 0.5;
    let center_x = out_w as f32 * 0.5;
    let center_y = out_h as f32 * 0.5;
    let radius = radius_px.min(half_w.min(half_h) - 1.0).max(2.0);
    let min_dim = card_w.min(card_h);
    let max_dim = card_w.max(card_h);

    let is_settings = profile == RealtimeGlassProfile::SettingsWindow;
    let core_strength = (settings.core_legibility as f32 / 100.0).max(0.42);
    let bevel_depth = settings.refraction as f32 / 100.0;
    let bevel_frac = settings.bevel_width as f32 / 100.0;
    // Decouple Settings bevel from MainPanel's wide bevel slider so Settings keeps a refined,
    // delicate optical glass rim instead of tinting the entire 52px header bar.
    let bevel_px = if is_settings {
        (0.042 * min_dim).clamp(7.0, 13.0)
    } else {
        (bevel_frac * min_dim).clamp(10.0, 38.0)
    };
    let aberration = settings.dispersion as f32 / 100.0;
    let use_apple = settings.engine == GlassEngine::AppleMeniscus;

    let mut out_bgra = vec![0u8; ow * oh * 4];
    let shadow_strength = if is_dark { 0.44 } else { 0.24 };
    let shadow_y_off = (pad_px * 0.36).min(5.0);

    let sample_rim = |sx_out: f32, sy_out: f32| -> [f32; 3] {
        let u = u0 + sx_out * du_dx;
        let v = v0 + sy_out * dv_dy;
        let sharp_c = sample_bilinear_rgb_u8(sharp, sw, sh, u * sw_f, v * sh_f);
        let frost_c = sample_bilinear_rgb_u8(frosted, fw, fh, u * fw_f, v * fh_f);
        if is_settings {
            // Subtle refractive shimmer along Settings rim with clear wallpaper color flow
            lerp3(frost_c, sharp_c, 0.42)
        } else {
            // Softly diffuse floating panel rim so crisp IDE lines don't shred footer hints
            lerp3(sharp_c, frost_c, 0.34)
        }
    };

    for y in 0..oh {
        let fy = y as f32 + 0.5;
        let py = fy - center_y;
        let v_cur = v0 + fy * dv_dy;
        let row_base = y * ow * 4;
        for x in 0..ow {
            let fx = x as f32 + 0.5;
            let px = fx - center_x;
            let u_cur = u0 + fx * du_dx;

            let dmask = sd_round_box(px, py, half_w, half_h, radius);
            let out_idx = row_base + x * 4;

            if !opaque_full_bleed && dmask > 0.75 {
                if pad_px >= 2.0 {
                    let sd = sd_round_box(px, py - shadow_y_off, half_w, half_h, radius).max(0.0);
                    if sd < pad_px {
                        let edge_fade = 1.0 - smoothstep(pad_px * 0.55, pad_px, dmask);
                        let drop = (-sd * (2.8 / pad_px)).exp() * shadow_strength * edge_fade;
                        out_bgra[out_idx + 3] = (drop * 255.0).clamp(0.0, 255.0) as u8;
                    }
                }
                continue;
            }

            let in_shape = if opaque_full_bleed {
                1.0
            } else {
                1.0 - smoothstep(-0.75, 0.75, dmask)
            };
            let inside_dist = (-dmask).max(0.0);
            let bevel_factor = 1.0 - (inside_dist / bevel_px).clamp(0.0, 1.0);
            let bf2 = bevel_factor * bevel_factor;
            let bf4 = bf2 * bf2;

            // Core frosted sample from pre-blurred Gaussian buffer
            let frosted_raw = sample_bilinear_rgb_u8(frosted, fw, fh, u_cur * fw_f, v_cur * fh_f);
            let frosted_sat = if is_settings {
                boost_saturation(frosted_raw, if is_dark { 1.48 } else { 1.42 })
            } else {
                frosted_raw
            };

            let readable_core = if is_settings {
                let diag =
                    ((fx / out_w as f32) * 0.45 + (fy / out_h as f32) * 0.55).clamp(0.0, 1.0);
                if is_dark {
                    // Smoked obsidian frosted glass: preserves luminous moving shapes & syntax glow
                    let ycc = apply_popover_ycc(frosted_sat, 0.52, true);
                    let veil = lerp3([0.095, 0.110, 0.150], [0.070, 0.082, 0.118], diag);
                    lerp3(ycc, veil, 0.24)
                } else {
                    // High-translucency frosted Light glass: lets live blurred window silhouettes
                    // and vivid wallpaper hues bloom clearly while keeping dark text razor sharp.
                    let ycc = apply_popover_ycc(frosted_sat, 0.50, false);
                    let veil = lerp3([0.975, 0.985, 1.0], [0.945, 0.968, 0.996], diag);
                    lerp3(ycc, veil, 0.24)
                }
            } else {
                apply_popover_ycc(frosted_sat, core_strength, is_dark)
            };

            let core_mask = smoothstep(bevel_px * 0.22, bevel_px * 0.88, inside_dist);

            let mut glass = if core_mask >= 0.999 {
                readable_core
            } else {
                let (gx, gy) = sdf_gradient(px, py, half_w, half_h, radius);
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

                    let r = sample_rim(fx + shift_x - chroma_x, fy + shift_y - chroma_y)[0];
                    let g = sample_rim(fx + shift_x, fy + shift_y)[1];
                    let b = sample_rim(fx + shift_x + chroma_x, fy + shift_y + chroma_y)[2];
                    let mut col = boost_saturation([r, g, b], if is_dark { 1.30 } else { 1.36 });
                    let slope_gloss = e5 * 0.11 * if is_dark { 0.80 } else { 1.0 };
                    col[0] = (col[0] + slope_gloss).min(1.0);
                    col[1] = (col[1] + slope_gloss).min(1.0);
                    col[2] = (col[2] + slope_gloss).min(1.0);
                    col
                } else {
                    let inner_disp = apple_displacement(inside_dist, 36.0 * bevel_depth, bevel_px);
                    let shift_x = gx * inner_disp;
                    let shift_y = gy * inner_disp;
                    let aberr_disp =
                        apple_displacement(inside_dist, 5.5 * aberration, bevel_px * 0.90);
                    let chroma_x = gx * aberr_disp;
                    let chroma_y = gy * aberr_disp;

                    let r = sample_rim(fx + shift_x - chroma_x, fy + shift_y - chroma_y)[0];
                    let g = sample_rim(fx + shift_x, fy + shift_y)[1];
                    let b = sample_rim(fx + shift_x + chroma_x, fy + shift_y + chroma_y)[2];
                    let mut col = [r, g, b];

                    let outer_disp =
                        apple_displacement(inside_dist, -20.0 * bevel_depth, bevel_px * 0.60);
                    let bu = u0 + (fx + gx * outer_disp) * du_dx;
                    let bv = v0 + (fy + gy * outer_disp) * dv_dy;
                    let bleed_raw = sample_bilinear_rgb_u8(frosted, fw, fh, bu * fw_f, bv * fh_f);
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

                let rim_balanced = if is_settings {
                    if is_dark {
                        lerp3(rim_glass, readable_core, 0.36)
                    } else {
                        let lifted_rim = apply_popover_ycc(rim_glass, 0.38, false);
                        lerp3(lifted_rim, readable_core, 0.30)
                    }
                } else if is_dark {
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
                    lerp3(rim_glass, [0.99, 0.995, 1.0], 0.18 * core_strength + 0.08)
                };

                let mut blended = lerp3(rim_balanced, readable_core, core_mask);

                // Crisp directional Fresnel top-left specular rim sheen + subtle corner prism glint
                let rim_band =
                    1.0 - smoothstep(0.0, if is_settings { 3.2 } else { 2.4 }, inside_dist);
                if rim_band > 0.005 {
                    let top_left = (-gx * 0.52 - gy * 0.85).max(0.0);
                    let bot_right = (gx * 0.48 + gy * 0.88).max(0.0);
                    let fresnel = rim_band
                        * (top_left * top_left * if is_dark { 0.22 } else { 0.28 }
                            + bot_right * bot_right * if is_dark { 0.08 } else { 0.10 }
                            + if is_settings { 0.05 } else { 0.0 });
                    let prism = gx * rim_band * aberration * if is_dark { 0.045 } else { 0.03 };
                    blended[0] = (blended[0] + fresnel + prism).clamp(0.0, 1.0);
                    blended[1] = (blended[1] + fresnel * 1.02).clamp(0.0, 1.0);
                    blended[2] = (blended[2] + fresnel * 1.08 - prism).clamp(0.0, 1.0);
                }
                blended
            };

            let depth_dim = 1.0 - bf4 * if is_dark { 0.05 } else { 0.025 };
            glass[0] = (glass[0] * depth_dim).clamp(0.0, 1.0);
            glass[1] = (glass[1] * depth_dim).clamp(0.0, 1.0);
            glass[2] = (glass[2] * depth_dim).clamp(0.0, 1.0);

            // Straight BGRA output (GPUI RenderImage pixel order = [B, G, R, A])
            out_bgra[out_idx] = (glass[2] * 255.0).round() as u8;
            out_bgra[out_idx + 1] = (glass[1] * 255.0).round() as u8;
            out_bgra[out_idx + 2] = (glass[0] * 255.0).round() as u8;
            out_bgra[out_idx + 3] = if opaque_full_bleed {
                255
            } else {
                (in_shape * 255.0).round().clamp(0.0, 255.0) as u8
            };
        }
    }

    out_bgra
}

/// Synthesizes an Apple iOS 26 / macOS 26 Liquid Glass lens droplet for segmented controls and
/// Synthesizes the Apple Liquid Glass dragging pill/droplet for segmented controls, tool tracks,
/// and the MainPanel category strip:
/// - When `strip_rgba` is `Some`: runs [`render_snell_lens_image`] directly over the captured
///   real UI track pixels (`alpha == 255` inside the droplet, continuous Snell's-law edge bending,
///   RGB chromatic dispersion, top-left Fresnel specular crescent, and bottom internal caustic).
///   When `center_magnify` is `true`, center curvature (`dome_mag`) scales smoothly with
///   `settings.refraction` (`0%` → `1.00×`, default `74%` → `~1.10×`, `100%` → `~1.136×`).
///   When `center_magnify` is `false`, `dome_mag` is locked to `1.00` (**zero magnifying-glass
///   center zoom** while retaining full crystal-clear curved-rim Snell Liquid Glass refraction).
/// - When `strip_rgba` is `None` (macOS/Linux fallback): renders the sleek translucent behind-text
///   capsule via [`render_liquid_glass_capsule_image`].
/// - Returns `None` when `settings.engine == GlassEngine::Solid`.
#[allow(clippy::too_many_arguments)]
pub fn synthesize_segmented_lens_droplet(
    strip_rgba: Option<&BackdropRgba>,
    strip_w: f32,
    strip_h: f32,
    center_x: f32,
    center_y: f32,
    lens_w: f32,
    lens_h: f32,
    is_dark: bool,
    accent_rgb: Option<[u8; 3]>,
    settings: &GlassSettings,
    center_magnify: bool,
) -> Option<Arc<RenderImage>> {
    if settings.engine == GlassEngine::Solid || lens_w <= 4.0 || lens_h <= 4.0 {
        return None;
    }

    let cfg = settings.clamped();
    let refract_frac = cfg.refraction as f32 / 100.0;
    let refract_strength = 0.65 + refract_frac * 0.65;
    let dispersion_strength = 0.50 + (cfg.dispersion as f32 / 100.0) * 0.90;
    let dome_mag = if center_magnify {
        (1.0 - refract_frac * 0.12).clamp(0.88, 1.0)
    } else {
        1.0
    };

    if let Some(strip) = strip_rgba {
        let sw = strip.width as usize;
        let sh = strip.height as usize;
        if let Some(min_bytes) = sw.checked_mul(sh).and_then(|n| n.checked_mul(4))
            && sw >= 2
            && sh >= 2
            && strip.rgba.len() >= min_bytes
            && strip_w.is_finite()
            && strip_h.is_finite()
            && strip_w > 1.0
            && strip_h > 1.0
        {
            let scale_x = sw as f32 / strip_w;
            let scale_y = sh as f32 / strip_h;
            let data = strip.rgba.as_slice();
            return render_snell_lens_image(
                center_x,
                center_y,
                lens_w,
                lens_h,
                is_dark,
                cfg.engine,
                refract_strength,
                dispersion_strength,
                dome_mag,
                |lx, ly| sample_bilinear_rgba_255(data, sw, sh, lx * scale_x, ly * scale_y),
            );
        }
    }

    render_liquid_glass_capsule_image(
        lens_w,
        lens_h,
        is_dark,
        accent_rgb,
        cfg.engine,
        0.55 + refract_frac * 0.55,
        0.35 + (cfg.dispersion as f32 / 100.0) * 0.70,
    )
}

/// Computes next `(hover_idx, center_x, pill_w)` during a Q-elastic horizontal segmented-control
/// or toolbar track drag with smooth mercury width interpolation and strict clamping inside the
/// track. Shared single implementation reused by Settings, Clipboard, and Capture toolbars.
pub fn compute_segment_drag_geometry(
    rects: &[(f32, f32)],
    rel_x: f32,
    moved: bool,
    initial_idx: usize,
    prev_w: f32,
) -> (usize, f32, f32) {
    if rects.is_empty() {
        return (0, 0.0, prev_w.max(24.0));
    }
    let total_w = rects
        .last()
        .map(|&(x, w)| x + w)
        .unwrap_or(prev_w.max(24.0));
    let mut best_idx = initial_idx.min(rects.len() - 1);
    let mut best_dist = f32::INFINITY;
    for (idx, &(rx, rw)) in rects.iter().enumerate() {
        let center = rx + rw * 0.5;
        let dist = (rel_x - center).abs();
        if dist < best_dist {
            best_dist = dist;
            best_idx = idx;
        }
    }
    let (target_rx, target_rw) = rects[best_idx];
    let next_w = if moved {
        prev_w + (target_rw - prev_w) * 0.35
    } else {
        target_rw
    };
    let half_w = next_w * 0.5;
    let max_center = (total_w - half_w).max(half_w);
    let center_x = if moved {
        rel_x.clamp(half_w, max_center)
    } else {
        target_rx + target_rw * 0.5
    };
    (best_idx, center_x, next_w)
}

/// Extracts an edge-clamped [`BackdropRgba`] patch from an in-memory RGBA8 buffer (such as a
/// frozen capture display image or pinned image) with zero OS screen-capture IPC.
/// Edge coordinates outside `[0, src_w) × [0, src_h)` clamp cleanly to the nearest border pixel
/// so floating Liquid Glass islands near screen edges never bleed transparent black.
pub fn extract_backdrop_from_rgba_clamped(
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    region_px: Rect,
    max_dim: u32,
) -> Option<BackdropRgba> {
    let min_bytes = (src_w as usize)
        .checked_mul(src_h as usize)?
        .checked_mul(4)?;
    if src_w < 2
        || src_h < 2
        || src_rgba.len() < min_bytes
        || !region_px.size.width.is_finite()
        || !region_px.size.height.is_finite()
        || region_px.size.width < 2.0
        || region_px.size.height < 2.0
    {
        return None;
    }
    let max_d = max_dim.clamp(16, 420) as f32;
    let longest = region_px.size.width.max(region_px.size.height);
    let scale = (max_d / longest).min(1.0);
    let dst_w = ((region_px.size.width * scale).round() as u32).max(8);
    let dst_h = ((region_px.size.height * scale).round() as u32).max(8);

    let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    let max_sx = (src_w - 1) as i32;
    let max_sy = (src_h - 1) as i32;
    let inv_dw = region_px.size.width / dst_w as f32;
    let inv_dh = region_px.size.height / dst_h as f32;
    let sw_usize = src_w as usize;

    for y in 0..dst_h {
        let sy = (region_px.origin.y + (y as f32 + 0.5) * inv_dh)
            .floor()
            .clamp(0.0, max_sy as f32) as usize;
        let src_row = sy * sw_usize;
        let dst_row = y as usize * dst_w as usize;
        for x in 0..dst_w {
            let sx = (region_px.origin.x + (x as f32 + 0.5) * inv_dw)
                .floor()
                .clamp(0.0, max_sx as f32) as usize;
            let si = (src_row + sx) * 4;
            let di = (dst_row + x as usize) * 4;
            out[di] = src_rgba[si];
            out[di + 1] = src_rgba[si + 1];
            out[di + 2] = src_rgba[si + 2];
            out[di + 3] = 255;
        }
    }

    Some(BackdropRgba {
        width: dst_w,
        height: dst_h,
        rgba: out,
    })
}

/// Synthesizes a borderless Liquid Glass floating island directly from an in-RAM RGBA8 scene
/// buffer (`display_image` in screenshot overlays or `image_pixels` in pin windows), using the
/// **exact same refined frosted Liquid Glass material as the Settings window** (full-core 3-pass
/// Gaussian frost, delicate 3–7px rim sheen bounded by `min_dim` with **zero magnifying-lens
/// `max_dim` stretch**, adaptive YCC + silk veil, directional Fresnel top-left specular rim, and
/// smoothly attached drop shadow). Returns `(RenderImage, average_luminance)` with zero OS IPC.
#[allow(clippy::too_many_arguments)]
pub fn synthesize_dock_glass_surface(
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    region_px: Rect,
    logical_width: f32,
    logical_height: f32,
    corner_radius_logical: f32,
    shadow_pad_logical: f32,
    is_dark: bool,
    settings: &GlassSettings,
) -> Option<(Arc<RenderImage>, f32)> {
    if settings.engine == GlassEngine::Solid {
        return None;
    }
    let backdrop = extract_backdrop_from_rgba_clamped(src_rgba, src_w, src_h, region_px, 320)?;
    let luma = measure_average_luminance(&backdrop);
    let total_w = (logical_width + shadow_pad_logical * 2.0).max(8.0);
    let total_h = (logical_height + shadow_pad_logical * 2.0).max(8.0);
    let max_dim = 420.0f32;
    let scale = (max_dim / total_w.max(total_h)).clamp(0.5, 2.0);
    let out_w = (total_w * scale).round().clamp(16.0, 460.0) as u32;
    let out_h = (total_h * scale).round().clamp(16.0, 460.0) as u32;
    let sx = out_w as f32 / total_w;
    let sy = out_h as f32 / total_h;
    let s_avg = (sx + sy) * 0.5;
    let bgra = render_frosted_dock_glass_bgra(
        &backdrop,
        out_w,
        out_h,
        corner_radius_logical * s_avg,
        shadow_pad_logical * s_avg,
        is_dark,
        &settings.clamped(),
    );
    let img = RgbaImage::from_raw(out_w, out_h, bgra)?;
    Some((Arc::new(RenderImage::new(vec![Frame::new(img)])), luma))
}

/// Settings-grade frosted Liquid Glass surface synthesizer for thin docks, pills, and popovers.
/// Uses the exact same frosted blur + YCC + diagonal silk veil + delicate narrow rim profile as
/// `RealtimeGlassProfile::SettingsWindow`, strictly eliminating magnifying-glass distortion on
/// wide or tall aspect-ratio floating bars.
pub(crate) fn render_frosted_dock_glass_bgra(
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

    let src_rgb = resample_rgba_to_rgb_f32(backdrop, ow, oh);
    let core_strength = (settings.core_legibility as f32 / 100.0).max(0.42);
    let blur_w = (ow / 2).max(8);
    let blur_h = (oh / 2).max(8);
    let mut frosted = downsample_rgb(&src_rgb, ow, oh, blur_w, blur_h);
    let blur_r = (3.0 + core_strength * 4.0).round() as usize;
    separable_box_blur_rgb(&mut frosted, blur_w, blur_h, blur_r);
    separable_box_blur_rgb(&mut frosted, blur_w, blur_h, blur_r);
    separable_box_blur_rgb(&mut frosted, blur_w, blur_h, (blur_r / 2).max(2));

    let card_w = (out_w as f32 - 2.0 * pad_px).max(4.0);
    let card_h = (out_h as f32 - 2.0 * pad_px).max(4.0);
    let half_w = card_w * 0.5;
    let half_h = card_h * 0.5;
    let center_x = out_w as f32 * 0.5;
    let center_y = out_h as f32 * 0.5;
    let radius = radius_px.min(half_w.min(half_h) - 1.0).max(2.0);
    let min_dim = card_w.min(card_h);

    // Strictly bounded delicate optical rim (NEVER spans half a thin 44px bar and NEVER uses max_dim!)
    let bevel_px = (min_dim * 0.16).clamp(3.5, 7.5);
    let refract_frac = settings.refraction as f32 / 100.0;
    let aberration = settings.dispersion as f32 / 100.0;
    let rim_shift_max = (min_dim * 0.055 * (0.4 + 0.6 * refract_frac)).clamp(0.8, 3.2);

    let mut out_bgra = vec![0u8; ow * oh * 4];
    let shadow_strength = if is_dark { 0.42 } else { 0.22 };
    let shadow_y_off = (pad_px * 0.30).min(4.0);
    let bw_scale = blur_w as f32 / out_w as f32;
    let bh_scale = blur_h as f32 / out_h as f32;

    for y in 0..oh {
        let fy = y as f32 + 0.5;
        let py = fy - center_y;
        let row_base = y * ow * 4;
        for x in 0..ow {
            let fx = x as f32 + 0.5;
            let px = fx - center_x;
            let dmask = sd_round_box(px, py, half_w, half_h, radius);
            let out_idx = row_base + x * 4;

            if dmask > 0.75 {
                if pad_px >= 2.0 {
                    let sd = sd_round_box(px, py - shadow_y_off, half_w, half_h, radius).max(0.0);
                    if sd < pad_px {
                        let edge_fade = 1.0 - smoothstep(pad_px * 0.55, pad_px, dmask);
                        let drop = (-sd * (2.8 / pad_px)).exp() * shadow_strength * edge_fade;
                        out_bgra[out_idx + 3] = (drop * 255.0).clamp(0.0, 255.0) as u8;
                    }
                }
                continue;
            }

            let in_shape = 1.0 - smoothstep(-0.75, 0.75, dmask);
            let inside_dist = (-dmask).max(0.0);

            // Core frosted sample matching SettingsWindow (`RealtimeGlassProfile::SettingsWindow`)
            let frosted_raw =
                sample_bilinear_rgb(&frosted, blur_w, blur_h, fx * bw_scale, fy * bh_scale);
            let frosted_sat = boost_saturation(frosted_raw, if is_dark { 1.46 } else { 1.38 });
            let diag = ((fx / out_w as f32) * 0.45 + (fy / out_h as f32) * 0.55).clamp(0.0, 1.0);
            let readable_core = if is_dark {
                let ycc = apply_popover_ycc(frosted_sat, 0.52, true);
                let veil = lerp3([0.095, 0.110, 0.150], [0.070, 0.082, 0.118], diag);
                lerp3(ycc, veil, 0.26)
            } else {
                let ycc = apply_popover_ycc(frosted_sat, 0.50, false);
                let veil = lerp3([0.975, 0.985, 1.0], [0.945, 0.968, 0.996], diag);
                lerp3(ycc, veil, 0.26)
            };

            let core_mask = smoothstep(bevel_px * 0.20, bevel_px, inside_dist);
            let mut glass = if core_mask >= 0.999 {
                readable_core
            } else {
                let (gx, gy) = sdf_gradient(px, py, half_w, half_h, radius);
                let edge = 1.0 - smoothstep(0.0, bevel_px, inside_dist);
                let shift = edge * edge * rim_shift_max;
                // Sample frosted buffer with tiny bounded normal offset (soft glass sheen, ZERO warp!)
                let rim_frost = sample_bilinear_rgb(
                    &frosted,
                    blur_w,
                    blur_h,
                    (fx + gx * shift) * bw_scale,
                    (fy + gy * shift) * bh_scale,
                );
                let rim_sat = boost_saturation(rim_frost, if is_dark { 1.38 } else { 1.32 });
                let rim_col = if is_dark {
                    lerp3(apply_popover_ycc(rim_sat, 0.44, true), readable_core, 0.36)
                } else {
                    lerp3(apply_popover_ycc(rim_sat, 0.42, false), readable_core, 0.34)
                };
                let mut blended = lerp3(rim_col, readable_core, core_mask);

                // Crisp directional Fresnel top-left specular rim sheen + subtle chromatic prism
                let rim_band = 1.0 - smoothstep(0.0, 2.8, inside_dist);
                if rim_band > 0.005 {
                    let top_left = (-gx * 0.52 - gy * 0.85).max(0.0);
                    let bot_right = (gx * 0.48 + gy * 0.88).max(0.0);
                    let fresnel = rim_band
                        * (top_left * top_left * if is_dark { 0.24 } else { 0.30 }
                            + bot_right * bot_right * if is_dark { 0.09 } else { 0.11 }
                            + if is_dark { 0.055 } else { 0.045 });
                    let prism = gx * rim_band * aberration * if is_dark { 0.038 } else { 0.024 };
                    blended[0] = (blended[0] + fresnel + prism).clamp(0.0, 1.0);
                    blended[1] = (blended[1] + fresnel * 1.02).clamp(0.0, 1.0);
                    blended[2] = (blended[2] + fresnel * 1.08 - prism).clamp(0.0, 1.0);
                }
                blended
            };

            let bevel_f = 1.0 - (inside_dist / bevel_px).clamp(0.0, 1.0);
            let bf4 = bevel_f * bevel_f * bevel_f * bevel_f;
            let depth_dim = 1.0 - bf4 * if is_dark { 0.045 } else { 0.02 };
            glass[0] = (glass[0] * depth_dim).clamp(0.0, 1.0);
            glass[1] = (glass[1] * depth_dim).clamp(0.0, 1.0);
            glass[2] = (glass[2] * depth_dim).clamp(0.0, 1.0);

            out_bgra[out_idx] = (glass[2] * 255.0).round() as u8;
            out_bgra[out_idx + 1] = (glass[1] * 255.0).round() as u8;
            out_bgra[out_idx + 2] = (glass[0] * 255.0).round() as u8;
            out_bgra[out_idx + 3] = (in_shape * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    out_bgra
}

/// Synthesizes a **strictly exterior-only hollow drop shadow** around a transparent selection box
/// of logical size `(sel_w, sel_h)` and `corner_radius`.
///
/// Unlike GPUI's `BoxShadow` (which paints a solid blurred rectangle across the interior of
/// transparent elements), every pixel strictly inside the rounded selection (`sd <= 0.0`) has
/// `alpha == 0`, guaranteeing zero shadow ever leaks inside the screenshot area while matching
/// `snipark_capture::apply_export_style` 1:1 on the exterior!
///
/// Returns `(image, pad_x, pad_top, pad_bottom)` in logical DIPs.
pub fn synthesize_exterior_selection_shadow(
    sel_w: f32,
    sel_h: f32,
    corner_radius: f32,
    blur_px: f32,
) -> Option<(Arc<RenderImage>, f32, f32, f32)> {
    if sel_w < 4.0 || sel_h < 4.0 || blur_px < 2.0 {
        return None;
    }
    let blur = blur_px.clamp(4.0, 64.0);
    let y_off = (blur * 0.30).round();
    let pad_x = (blur * 1.40).ceil().max(12.0);
    let pad_top = (blur * 1.15).ceil().max(10.0);
    let pad_bottom = (blur * 1.60 + y_off).ceil().max(16.0);

    let total_w = sel_w + pad_x * 2.0;
    let total_h = sel_h + pad_top + pad_bottom;
    let scale = (360.0 / total_w.max(total_h)).clamp(0.15, 1.0);
    let out_w = (total_w * scale).round().clamp(16.0, 400.0) as u32;
    let out_h = (total_h * scale).round().clamp(16.0, 400.0) as u32;

    let bgra = render_exterior_selection_shadow_bgra(
        out_w,
        out_h,
        sel_w * scale,
        sel_h * scale,
        corner_radius * scale,
        pad_x * scale,
        pad_top * scale,
        blur * scale,
    );
    let img = RgbaImage::from_raw(out_w, out_h, bgra)?;
    Some((
        Arc::new(RenderImage::new(vec![Frame::new(img)])),
        pad_x,
        pad_top,
        pad_bottom,
    ))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_exterior_selection_shadow_bgra(
    out_w: u32,
    out_h: u32,
    sel_w: f32,
    sel_h: f32,
    corner_radius: f32,
    pad_x: f32,
    pad_top: f32,
    blur: f32,
) -> Vec<u8> {
    let ow = out_w as usize;
    let oh = out_h as usize;
    let mut out_bgra = vec![0u8; ow * oh * 4];

    let half_w = (sel_w * 0.5).max(1.0);
    let half_h = (sel_h * 0.5).max(1.0);
    let radius = corner_radius.clamp(0.0, half_w.min(half_h));
    let cx = pad_x + half_w;
    let cy = pad_top + half_h;

    let y_off = blur * 0.30;
    let contact_y_off = y_off * 0.25;
    let amb_sigma_sq = (blur * 0.56).max(1.2).powi(2) * 2.0;
    let contact_sigma_sq = (blur * 0.20).max(0.9).powi(2) * 2.0;
    let pad_max = pad_x.max(pad_top).max(4.0);

    for y in 0..oh {
        let sy = y as f32 + 0.5 - cy;
        let row_base = y * ow * 4;
        for x in 0..ow {
            let sx = x as f32 + 0.5 - cx;
            let sd_fg = sd_round_box(sx, sy, half_w, half_h, radius);
            // STRICTLY HOLLOW INTERIOR: zero shadow pixels inside the selection!
            if sd_fg <= 0.0 {
                continue;
            }
            let outside_aa = sd_fg.clamp(0.0, 1.0);
            let sd_amb = sd_round_box(sx, sy - y_off, half_w, half_h, radius).max(0.0);
            let amb_a = (-(sd_amb * sd_amb) / amb_sigma_sq).exp() * 0.42;
            let sd_con = sd_round_box(sx, sy - contact_y_off, half_w, half_h, radius).max(0.0);
            let con_a = (-(sd_con * sd_con) / contact_sigma_sq).exp() * 0.22;
            // Smooth outer edge feather so the texture boundary is completely invisible
            let edge_fade = 1.0 - smoothstep(pad_max * 0.72, pad_max, sd_fg);
            let a = ((amb_a + con_a) * outside_aa * edge_fade).clamp(0.0, 0.58);
            if a <= 0.002 {
                continue;
            }
            let idx = row_base + x * 4;
            // Straight BGRA (`rgb(8, 12, 22)` matching `apply_export_style`)
            out_bgra[idx] = 22; // B
            out_bgra[idx + 1] = 12; // G
            out_bgra[idx + 2] = 8; // R
            out_bgra[idx + 3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    out_bgra
}

/// Synthesizes a true Apple iOS 26 / macOS 26 Snell's-law convex Liquid Glass lens droplet over
/// a mathematically synthesized rounded toggle switch track (`blue`/`grey`, subtle `|`/`O` glyph,
/// and card backdrop) so dragging on every OS magnifies & optically bends the switch track.
/// Returns `None` when `settings.engine == GlassEngine::Solid`.
pub fn synthesize_switch_lens_droplet(
    track_w: f32,
    track_h: f32,
    live_t: f32,
    lens_w: f32,
    lens_h: f32,
    is_dark: bool,
    settings: &GlassSettings,
) -> Option<Arc<RenderImage>> {
    if settings.engine == GlassEngine::Solid
        || track_w <= 4.0
        || track_h <= 4.0
        || lens_w <= 4.0
        || lens_h <= 4.0
    {
        return None;
    }

    let cfg = settings.clamped();
    let refract_strength = (0.75 + (cfg.refraction as f32 / 100.0) * 0.55) * 1.12;
    let dispersion_strength = 0.55 + (cfg.dispersion as f32 / 100.0) * 0.85;

    let half_rest = (track_h * 0.5).min(track_w * 0.35);
    let c_min = (3.0 + half_rest).min(track_w * 0.5);
    let c_max = (track_w - 3.0 - half_rest).max(track_w * 0.5);
    let t_clamped = live_t.clamp(-0.12, 1.12);
    let center_x = c_min + t_clamped * (c_max - c_min);
    let center_y = track_h * 0.5;
    let visual_on = live_t >= 0.5;

    let card_col = if is_dark {
        [35.0, 40.0, 52.0]
    } else {
        [244.0, 247.0, 252.0]
    };
    let track_col = if visual_on {
        if is_dark {
            [59.0, 130.0, 246.0]
        } else {
            [37.0, 99.0, 235.0]
        }
    } else if is_dark {
        [72.0, 80.0, 92.0]
    } else {
        [203.0, 213.0, 225.0]
    };
    let track_cx = track_w * 0.5;
    let track_cy = track_h * 0.5;
    let track_r = track_h * 0.5;
    let glyph_inset = (track_h * 0.464).min(track_w * 0.30);

    render_snell_lens_image(
        center_x,
        center_y,
        lens_w,
        lens_h,
        is_dark,
        cfg.engine,
        refract_strength,
        dispersion_strength,
        0.88,
        |lx, ly| {
            let sd_track = sd_round_box(lx - track_cx, ly - track_cy, track_cx, track_cy, track_r);
            let track_cov = smoothstep(0.55, -0.55, sd_track);
            let mut col = lerp3(card_col, track_col, track_cov);

            if track_cov > 0.01 {
                // Subtle top inner track shadow for recessed physical groove depth
                let inner_d = (-sd_track).max(0.0);
                if inner_d < 3.0 && ly < track_cy {
                    let shade = (1.0 - inner_d / 3.0) * 0.14 * track_cov;
                    col[0] *= 1.0 - shade;
                    col[1] *= 1.0 - shade;
                    col[2] *= 1.0 - shade;
                }

                // Crisp iOS/macOS `|` (ON) / `O` (OFF) track glyph that visibly bends inside droplet
                if visual_on {
                    let gx = glyph_inset;
                    let half_bar = (track_h * 0.16).clamp(3.0, 5.5);
                    let dy_c = (ly - track_cy).clamp(-half_bar, half_bar);
                    let dist = ((lx - gx).powi(2) + (ly - (track_cy + dy_c)).powi(2)).sqrt() - 0.95;
                    let g_cov = smoothstep(0.55, -0.55, dist) * track_cov * 0.72;
                    col = lerp3(col, [255.0, 255.0, 255.0], g_cov);
                } else {
                    let gx = track_w - glyph_inset;
                    let ring_r = (track_h * 0.15).clamp(3.2, 4.8);
                    let dist = (((lx - gx).powi(2) + (ly - track_cy).powi(2)).sqrt() - ring_r)
                        .abs()
                        - 0.90;
                    let g_cov = smoothstep(0.55, -0.55, dist)
                        * track_cov
                        * if is_dark { 0.42 } else { 0.32 };
                    let g_col = if is_dark {
                        [255.0, 255.0, 255.0]
                    } else {
                        [15.0, 23.0, 42.0]
                    };
                    col = lerp3(col, g_col, g_cov);
                }
            }

            col
        },
    )
}

/// Synthesizes a true Apple iOS 26 / macOS 26 Snell's-law Liquid Glass water droplet over a
/// `6px` rounded slider bar + vibrant blue fill up to `ratio`.
/// - When `backdrop_strip` is `Some((strip, strip_w, strip_h, pad_l, pad_t))`, samples the real
///   frosted Liquid Glass dock surface behind the slider so there is zero mismatched card rectangle.
/// - When `center_magnify` is `false`, locks `dome_mag = 1.0` (zero magnifying-glass center zoom
///   while preserving full crystal-clear curved-rim Snell refraction of the blue bar).
/// - Returns `None` when `settings.engine == GlassEngine::Solid`.
#[allow(clippy::too_many_arguments)]
pub fn synthesize_slider_lens_droplet(
    track_w: f32,
    track_h: f32,
    ratio: f32,
    lens_w: f32,
    lens_h: f32,
    is_dark: bool,
    settings: &GlassSettings,
    backdrop_strip: Option<(&BackdropRgba, f32, f32, f32, f32)>,
    center_magnify: bool,
) -> Option<Arc<RenderImage>> {
    if settings.engine == GlassEngine::Solid
        || track_w <= 4.0
        || track_h <= 4.0
        || lens_w <= 4.0
        || lens_h <= 4.0
    {
        return None;
    }

    let cfg = settings.clamped();
    let refract_strength = (0.75 + (cfg.refraction as f32 / 100.0) * 0.55) * 1.18;
    let dispersion_strength = 0.55 + (cfg.dispersion as f32 / 100.0) * 0.85;
    let dome_mag = if center_magnify { 0.88 } else { 1.0 };

    let ratio_c = ratio.clamp(0.0, 1.0);
    let center_x = track_w * ratio_c;
    let center_y = track_h * 0.5;

    let card_col = if is_dark {
        [35.0, 40.0, 52.0]
    } else {
        [244.0, 247.0, 252.0]
    };
    let bar_bg_col = if is_dark {
        [51.0, 65.0, 85.0]
    } else {
        [215.0, 223.0, 233.0]
    };
    let bar_half_h = 3.0f32;
    let fill_w = if ratio_c > 0.001 {
        (track_w * ratio_c).clamp(4.0, track_w)
    } else {
        0.0
    };

    let valid_strip = backdrop_strip.and_then(|(strip, strip_w, strip_h, pad_l, pad_t)| {
        let sw = strip.width as usize;
        let sh = strip.height as usize;
        let min_bytes = sw.checked_mul(sh)?.checked_mul(4)?;
        (sw >= 2
            && sh >= 2
            && strip.rgba.len() >= min_bytes
            && strip_w.is_finite()
            && strip_h.is_finite()
            && strip_w > 1.0
            && strip_h > 1.0)
            .then_some((
                strip.rgba.as_slice(),
                sw,
                sh,
                sw as f32 / strip_w,
                sh as f32 / strip_h,
                pad_l,
                pad_t,
            ))
    });

    render_snell_lens_image(
        center_x,
        center_y,
        lens_w,
        lens_h,
        is_dark,
        cfg.engine,
        refract_strength,
        dispersion_strength,
        dome_mag,
        |lx, ly| {
            let sd_bg = sd_round_box(
                lx - track_w * 0.5,
                ly - center_y,
                track_w * 0.5,
                bar_half_h,
                bar_half_h,
            );
            let bg_cov = smoothstep(0.50, -0.50, sd_bg);
            let bg_sample = if let Some((data, sw, sh, sx, sy, pad_l, pad_t)) = valid_strip {
                let dy = ly - center_y;
                let band = bar_half_h + 1.5;
                if dy.abs() < band {
                    // Reconstruct clean bar-free frosted dock surface from pixels immediately
                    // above and below the 6px groove so dragging left never ghosts the initial
                    // Frame-2 blue fill bar.
                    let clean_off = bar_half_h + 3.5;
                    let top_s = sample_bilinear_rgba_255(
                        data,
                        sw,
                        sh,
                        (lx + pad_l) * sx,
                        (center_y - clean_off + pad_t) * sy,
                    );
                    let bot_s = sample_bilinear_rgba_255(
                        data,
                        sw,
                        sh,
                        (lx + pad_l) * sx,
                        (center_y + clean_off + pad_t) * sy,
                    );
                    let vt = ((dy + clean_off) / (clean_off * 2.0)).clamp(0.0, 1.0);
                    lerp3(top_s, bot_s, vt)
                } else {
                    sample_bilinear_rgba_255(data, sw, sh, (lx + pad_l) * sx, (ly + pad_t) * sy)
                }
            } else {
                card_col
            };
            let groove_col = if valid_strip.is_some() {
                if is_dark {
                    lerp3(bg_sample, [255.0, 255.0, 255.0], 0.16)
                } else {
                    lerp3(bg_sample, [15.0, 23.0, 42.0], 0.14)
                }
            } else {
                bar_bg_col
            };
            let mut col = lerp3(bg_sample, groove_col, bg_cov);

            if fill_w > 0.0 && bg_cov > 0.005 {
                let half_fw = fill_w * 0.5;
                let fill_r = bar_half_h.min(half_fw);
                let sd_fill =
                    sd_round_box(lx - half_fw, ly - center_y, half_fw, bar_half_h, fill_r);
                let fill_cov = smoothstep(0.50, -0.50, sd_fill) * bg_cov;
                if fill_cov > 0.005 {
                    let gx = (lx / track_w.max(1.0)).clamp(0.0, 1.0);
                    let fill_col = if is_dark {
                        lerp3([96.0, 165.0, 250.0], [59.0, 130.0, 246.0], gx)
                    } else {
                        lerp3([59.0, 130.0, 246.0], [37.0, 99.0, 235.0], gx)
                    };
                    col = lerp3(col, fill_col, fill_cov);
                }
            }

            col
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn render_snell_lens_image<F>(
    center_x: f32,
    center_y: f32,
    lens_w: f32,
    lens_h: f32,
    is_dark: bool,
    engine: GlassEngine,
    refract_strength: f32,
    dispersion_strength: f32,
    dome_mag: f32,
    sample_rgb_255: F,
) -> Option<Arc<RenderImage>>
where
    F: Fn(f32, f32) -> [f32; 3],
{
    let s = LENS_RENDER_SCALE;
    let inv_s = 1.0 / s;
    let total_w = ((lens_w + LENS_SHADOW_PAD * 2.0) * s)
        .round()
        .clamp(24.0, 560.0) as usize;
    let total_h = ((lens_h + LENS_SHADOW_PAD * 2.0) * s)
        .round()
        .clamp(24.0, 200.0) as usize;

    let cx = total_w as f32 * 0.5;
    let cy = total_h as f32 * 0.5;
    let bx = (lens_w * 0.5 * s).max(4.0);
    let by = (lens_h * 0.5 * s).max(4.0);
    let r = bx.min(by);
    let bevel = (by * 0.88).min(12.5 * s).max(3.0);
    let use_apple = engine == GlassEngine::AppleMeniscus;

    let mut out_bgra = vec![0u8; total_w * total_h * 4];
    let max_sh = LENS_SHADOW_PAD * 1.15 * s;

    for y in 0..total_h {
        let py = y as f32 + 0.5 - cy;
        let row_base = y * total_w * 4;
        for x in 0..total_w {
            let px = x as f32 + 0.5 - cx;
            let sd = sd_round_box(px, py, bx, by, r);
            let idx = row_base + x * 4;

            if sd > 1.0 {
                let sh_sd = sd_round_box(px, py - 3.2 * s, bx * 0.96, by * 0.92, r * 0.92);
                if sh_sd > 0.0 && sh_sd < max_sh {
                    let t = 1.0 - sh_sd / max_sh;
                    let a = t * t * if is_dark { 0.52 } else { 0.24 };
                    out_bgra[idx] = if is_dark { 0 } else { 32 }; // B
                    out_bgra[idx + 1] = if is_dark { 0 } else { 18 }; // G
                    out_bgra[idx + 2] = if is_dark { 0 } else { 12 }; // R
                    out_bgra[idx + 3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
                }
                continue;
            }

            let aa = if sd > -1.0 {
                ((1.0 - sd) * 0.5).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let d = (-sd).max(0.0);
            let edge_t = (d / bevel).clamp(0.0, 1.0);

            let eps = 0.8;
            let gx = sd_round_box(px + eps, py, bx, by, r) - sd_round_box(px - eps, py, bx, by, r);
            let gy = sd_round_box(px, py + eps, bx, by, r) - sd_round_box(px, py - eps, bx, by, r);
            let glen = (gx * gx + gy * gy).sqrt().max(1e-5);
            let nx = gx / glen;
            let ny = gy / glen;

            let inv_t = 1.0 - edge_t;
            let meniscus = inv_t * inv_t;
            let dome_mag = dome_mag.clamp(0.84, 1.0);
            // Strong Snell's-law rim bending pulling coordinates inward along curved glass walls
            let bend_logical = if use_apple {
                let sphere = 1.0 - ((2.0 - edge_t) * edge_t).max(0.0).sqrt();
                sphere * 10.5 * refract_strength
            } else {
                inv_t.powf(1.55) * 9.5 * refract_strength
            };

            let base_lx = center_x + px * inv_s * dome_mag - nx * bend_logical;
            let base_ly = center_y + py * inv_s * dome_mag - ny * bend_logical;

            // Subtle RGB chromatic prism dispersion strictly along steep curved meniscus rim
            let disp_logical = meniscus * 2.1 * dispersion_strength;
            let rr_s = sample_rgb_255(base_lx - nx * disp_logical, base_ly - ny * disp_logical)[0];
            let gg_s = sample_rgb_255(base_lx, base_ly)[1];
            let bb_s = sample_rgb_255(base_lx + nx * disp_logical, base_ly + ny * disp_logical)[2];

            // Crystal-clear optical clarity lift (NOT milky opaque white)
            let (mut rr, mut gg, mut bb) = if is_dark {
                (rr_s * 1.12 + 10.0, gg_s * 1.14 + 12.0, bb_s * 1.18 + 16.0)
            } else {
                (rr_s * 1.04 + 6.0, gg_s * 1.05 + 7.0, bb_s * 1.06 + 9.0)
            };

            // Top-left Fresnel specular crescent + bottom internal caustic + crisp rim glint
            let top_spec = (-nx * 0.28 - ny * 0.96).max(0.0).powf(2.2);
            let bot_caustic = (nx * 0.22 + ny * 0.97).max(0.0).powi(2);
            let rim_narrow = if d < 2.4 * s {
                1.0 - d / (2.4 * s)
            } else {
                0.0
            };

            // Subtle internal meniscus depth shading so droplet reads as 3D thick optical glass
            let rim_shade =
                meniscus * if is_dark { 0.14 } else { 0.09 } * (ny * 0.5 + 0.5).max(0.0);
            rr *= 1.0 - rim_shade;
            gg *= 1.0 - rim_shade;
            bb *= 1.0 - rim_shade * 0.7;

            let spec_add = top_spec * (meniscus * 165.0 + rim_narrow * 175.0)
                + bot_caustic * (meniscus * 78.0 + rim_narrow * 95.0)
                + rim_narrow * if is_dark { 55.0 } else { 95.0 };
            rr += spec_add;
            gg += spec_add * 1.02;
            bb += spec_add * 1.08;

            // Subtle chromatic caustic glint along curved horizontal walls
            let side_rim = nx.abs() * meniscus * dispersion_strength;
            rr += side_rim * if nx > 0.0 { 18.0 } else { -6.0 };
            bb += side_rim * if nx < 0.0 { 22.0 } else { -4.0 };

            // Straight BGRA output for GPUI RenderImage
            out_bgra[idx] = bb.clamp(0.0, 255.0).round() as u8;
            out_bgra[idx + 1] = gg.clamp(0.0, 255.0).round() as u8;
            out_bgra[idx + 2] = rr.clamp(0.0, 255.0).round() as u8;
            out_bgra[idx + 3] = (aa * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    let img = RgbaImage::from_raw(total_w as u32, total_h as u32, out_bgra)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(img)])))
}

/// Renders a sleek translucent Apple Liquid Glass capsule pill designed to sit **behind** crisp
/// `1.0×` text inside segmented controls and the MainPanel category strip:
/// - Light mode: luminous opal-crystal pill with concave meniscus depth, hairline top-left
///   specular bevel, subtle cool bottom bounce caustic, and floating drop shadow.
/// - Dark mode: smoked translucent crystal pill letting the dark track subtly glow through, framed
///   by a razor-thin directional Fresnel highlight and faint RGB end-cap prism glint (never a thick
///   opaque white sticker border).
fn render_liquid_glass_capsule_image(
    lens_w: f32,
    lens_h: f32,
    is_dark: bool,
    accent_rgb: Option<[u8; 3]>,
    engine: GlassEngine,
    refract_strength: f32,
    dispersion_strength: f32,
) -> Option<Arc<RenderImage>> {
    let s = LENS_RENDER_SCALE;
    let total_w = ((lens_w + LENS_SHADOW_PAD * 2.0) * s)
        .round()
        .clamp(24.0, 560.0) as usize;
    let total_h = ((lens_h + LENS_SHADOW_PAD * 2.0) * s)
        .round()
        .clamp(24.0, 200.0) as usize;

    let cx = total_w as f32 * 0.5;
    let cy = total_h as f32 * 0.5;
    let bx = (lens_w * 0.5 * s).max(4.0);
    let by = (lens_h * 0.5 * s).max(4.0);
    let r = bx.min(by);
    let bevel = (by * 0.72).min(10.0 * s).max(3.0);
    let use_apple = engine == GlassEngine::AppleMeniscus;
    let max_sh = LENS_SHADOW_PAD * 1.15 * s;
    let accent = accent_rgb.map(|c| {
        [
            c[0] as f32 / 255.0,
            c[1] as f32 / 255.0,
            c[2] as f32 / 255.0,
        ]
    });

    let mut out_bgra = vec![0u8; total_w * total_h * 4];
    for y in 0..total_h {
        let py = y as f32 + 0.5 - cy;
        let v = ((py + by) / (by * 2.0)).clamp(0.0, 1.0);
        let row_base = y * total_w * 4;
        for x in 0..total_w {
            let px = x as f32 + 0.5 - cx;
            let sd = sd_round_box(px, py, bx, by, r);
            let idx = row_base + x * 4;

            if sd > 1.0 {
                let sh_sd = sd_round_box(px, py - 2.8 * s, bx * 0.96, by * 0.92, r * 0.92);
                if sh_sd > 0.0 && sh_sd < max_sh {
                    let t = 1.0 - sh_sd / max_sh;
                    let a = t * t * if is_dark { 0.46 } else { 0.19 };
                    out_bgra[idx] = if is_dark { 4 } else { 36 };
                    out_bgra[idx + 1] = if is_dark { 6 } else { 22 };
                    out_bgra[idx + 2] = if is_dark { 12 } else { 15 };
                    out_bgra[idx + 3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
                }
                continue;
            }

            let aa = if sd > -1.0 {
                ((1.0 - sd) * 0.5).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let d = (-sd).max(0.0);
            let edge_t = (d / bevel).clamp(0.0, 1.0);
            let inv_t = 1.0 - edge_t;
            let meniscus = if use_apple {
                1.0 - ((2.0 - edge_t) * edge_t).max(0.0).sqrt()
            } else {
                inv_t * inv_t
            };

            let eps = 0.7;
            let gx = sd_round_box(px + eps, py, bx, by, r) - sd_round_box(px - eps, py, bx, by, r);
            let gy = sd_round_box(px, py + eps, bx, by, r) - sd_round_box(px, py - eps, bx, by, r);
            let glen = (gx * gx + gy * gy).sqrt().max(1e-5);
            let nx = gx / glen;
            let ny = gy / glen;

            // Directional lighting: subtle top-left Fresnel specular + soft bottom internal caustic
            let top_spec = (-nx * 0.28 - ny * 0.96).max(0.0).powf(2.8);
            let bot_caustic = (nx * 0.18 + ny * 0.98).max(0.0).powi(2);
            let hairline = if d < 1.35 * s {
                1.0 - d / (1.35 * s)
            } else {
                0.0
            };

            // Gentle concave inner band creates true curved-glass depth without opaque sticker halo
            let inner_dip = (-((edge_t - 0.34) / 0.22).powi(2)).exp();

            let mut base = if is_dark {
                let top_c = [0.44, 0.50, 0.62];
                let mid_c = [0.18, 0.22, 0.31];
                let bot_c = [0.26, 0.32, 0.44];
                if v < 0.52 {
                    lerp3(top_c, mid_c, v / 0.52)
                } else {
                    lerp3(mid_c, bot_c, (v - 0.52) / 0.48)
                }
            } else {
                let top_c = [0.99, 0.995, 1.0];
                let mid_c = [0.955, 0.97, 0.995];
                let bot_c = [0.90, 0.935, 0.98];
                if v < 0.55 {
                    lerp3(top_c, mid_c, v / 0.55)
                } else {
                    lerp3(mid_c, bot_c, (v - 0.55) / 0.45)
                }
            };

            if let Some(acc) = accent {
                let tint_w = if is_dark {
                    0.12 + bot_caustic * 0.18 + meniscus * 0.08
                } else {
                    0.06 + bot_caustic * 0.12
                };
                base = lerp3(base, acc, tint_w.clamp(0.0, 0.30));
            }

            // Curved dome gloss & subtle rim highlight
            let dip_mul = 1.0 - inner_dip * if is_dark { 0.14 } else { 0.045 };
            let sheen = top_spec * (meniscus * 0.24 + hairline * if is_dark { 0.36 } else { 0.18 })
                + bot_caustic * (meniscus * 0.16 + hairline * 0.14)
                + hairline * if is_dark { 0.16 } else { 0.10 };
            let side_prism =
                nx * meniscus * dispersion_strength * if is_dark { 0.14 } else { 0.08 };

            let rr = (base[0] * dip_mul + sheen + side_prism).clamp(0.0, 1.0);
            let gg = (base[1] * dip_mul + sheen * 1.01).clamp(0.0, 1.0);
            let bb = (base[2] * dip_mul + sheen * 1.05 - side_prism * 0.85).clamp(0.0, 1.0);

            let base_a = if is_dark {
                0.38 + (1.0 - v) * 0.06 + meniscus * (0.12 + 0.08 * refract_strength)
            } else {
                0.80 + meniscus * 0.10
            };
            let rim_a = hairline * if is_dark { 0.20 } else { 0.08 } + top_spec * hairline * 0.14;
            let alpha = (base_a + rim_a).clamp(0.0, if is_dark { 0.72 } else { 0.96 }) * aa;

            out_bgra[idx] = (bb * 255.0).round() as u8;
            out_bgra[idx + 1] = (gg * 255.0).round() as u8;
            out_bgra[idx + 2] = (rr * 255.0).round() as u8;
            out_bgra[idx + 3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    let img = RgbaImage::from_raw(total_w as u32, total_h as u32, out_bgra)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(img)])))
}

fn downsample_rgb_u8_to_f32(
    src: &[u8],
    sw: usize,
    sh: usize,
    dw: usize,
    dh: usize,
) -> Vec<[f32; 3]> {
    let mut out = vec![[0.0f32; 3]; dw * dh];
    let rx = sw as f32 / dw as f32;
    let ry = sh as f32 / dh as f32;
    const INV_255: f32 = 1.0 / 255.0;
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
                    let i = (row + sx) * 3;
                    acc[0] += src[i] as f32;
                    acc[1] += src[i + 1] as f32;
                    acc[2] += src[i + 2] as f32;
                    n += 1.0;
                }
            }
            let scale = if n > 0.0 { INV_255 / n } else { INV_255 };
            out[y * dw + x] = [acc[0] * scale, acc[1] * scale, acc[2] * scale];
        }
    }
    out
}

#[inline]
fn sample_bilinear_rgb_u8(buf: &[u8], w: usize, h: usize, fx: f32, fy: f32) -> [f32; 3] {
    let cx = (fx - 0.5).clamp(0.0, (w - 1) as f32);
    let cy = (fy - 0.5).clamp(0.0, (h - 1) as f32);
    let x0 = cx.floor() as usize;
    let y0 = cy.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let tx = cx - x0 as f32;
    let ty = cy - y0 as f32;
    let inv_tx = 1.0 - tx;
    let inv_ty = 1.0 - ty;
    let w00 = inv_tx * inv_ty;
    let w10 = tx * inv_ty;
    let w01 = inv_tx * ty;
    let w11 = tx * ty;

    let i00 = (y0 * w + x0) * 3;
    let i10 = (y0 * w + x1) * 3;
    let i01 = (y1 * w + x0) * 3;
    let i11 = (y1 * w + x1) * 3;
    const INV_255: f32 = 1.0 / 255.0;
    [
        (buf[i00] as f32 * w00
            + buf[i10] as f32 * w10
            + buf[i01] as f32 * w01
            + buf[i11] as f32 * w11)
            * INV_255,
        (buf[i00 + 1] as f32 * w00
            + buf[i10 + 1] as f32 * w10
            + buf[i01 + 1] as f32 * w01
            + buf[i11 + 1] as f32 * w11)
            * INV_255,
        (buf[i00 + 2] as f32 * w00
            + buf[i10 + 2] as f32 * w10
            + buf[i01 + 2] as f32 * w01
            + buf[i11 + 2] as f32 * w11)
            * INV_255,
    ]
}

#[inline]
fn sample_bilinear_rgba_255(buf: &[u8], w: usize, h: usize, fx: f32, fy: f32) -> [f32; 3] {
    let cx = (fx - 0.5).clamp(0.0, (w - 1) as f32);
    let cy = (fy - 0.5).clamp(0.0, (h - 1) as f32);
    let x0 = cx.floor() as usize;
    let y0 = cy.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let tx = cx - x0 as f32;
    let ty = cy - y0 as f32;
    let inv_tx = 1.0 - tx;
    let inv_ty = 1.0 - ty;
    let w00 = inv_tx * inv_ty;
    let w10 = tx * inv_ty;
    let w01 = inv_tx * ty;
    let w11 = tx * ty;

    let i00 = (y0 * w + x0) * 4;
    let i10 = (y0 * w + x1) * 4;
    let i01 = (y1 * w + x0) * 4;
    let i11 = (y1 * w + x1) * 4;
    [
        buf[i00] as f32 * w00
            + buf[i10] as f32 * w10
            + buf[i01] as f32 * w01
            + buf[i11] as f32 * w11,
        buf[i00 + 1] as f32 * w00
            + buf[i10 + 1] as f32 * w10
            + buf[i01 + 1] as f32 * w01
            + buf[i11 + 1] as f32 * w11,
        buf[i00 + 2] as f32 * w00
            + buf[i10 + 2] as f32 * w10
            + buf[i01 + 2] as f32 * w01
            + buf[i11 + 2] as f32 * w11,
    ]
}

/// Synthesizes a borderless Liquid Glass backdrop for in-panel popover menus
/// (Source dropdown, Context menu, Category assign, Edit modal) that blurs and refracts the
/// **real composited MainPanel UI surface directly underneath the menu** (actual clipboard rows,
/// icons, timestamps, and text — NOT the desktop screen behind the panel and NOT a fake proxy).
///
/// - When `panel_surface` is provided (from `capture_own_window_region_rgba` in 1:1 panel
///   coordinates): crops `[overlay_x - pad .. overlay_x + overlay_w + pad]` and runs
///   `synthesize_liquid_glass_image` so underlying rows and colorful app badges optically blur and
///   bend along the curved meniscus rim.
/// - When `panel_surface` is `None` (macOS/Linux fallback): renders a translucent frosted sheet
///   so the live GPUI rows directly underneath remain softly visible without leaking the desktop.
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

    // Preserve crisp optical edge refraction of the real MainPanel UI underneath while keeping
    // menu typography effortlessly legible in the frosted core.
    let mut menu_settings = settings.clamped();
    menu_settings.refraction = menu_settings.refraction.saturating_add(10).min(100);
    menu_settings.core_legibility = menu_settings.core_legibility.clamp(44, 78);

    let has_live_surface = panel_surface.is_some_and(|s| s.width > 0 && s.height > 0);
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
        // Subtle 8% tonal lift separates the elevated glass menu from the real rows beneath
        // while keeping their genuine blurred colors and shapes unmistakable.
        let veil: [f32; 3] = if is_dark {
            [0.14, 0.17, 0.24]
        } else {
            [0.985, 0.992, 1.0]
        };
        for px in cropped.rgba.as_chunks_mut::<4>().0.iter_mut() {
            px[0] = ((px[0] as f32 / 255.0 * 0.92 + veil[0] * 0.08) * 255.0).round() as u8;
            px[1] = ((px[1] as f32 / 255.0 * 0.92 + veil[1] * 0.08) * 255.0).round() as u8;
            px[2] = ((px[2] as f32 / 255.0 * 0.92 + veil[2] * 0.08) * 255.0).round() as u8;
        }
        cropped
    } else {
        // Translucent tonal fallback for platforms without own-window capture (macOS/Linux)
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

    if has_live_surface {
        return synthesize_liquid_glass_image(
            &crop,
            total_w,
            total_h,
            radius,
            pad,
            is_dark,
            &menu_settings,
        );
    }

    let max_logical = total_w.max(total_h);
    let render_scale = (MAX_GLASS_RENDER_DIM as f32 / max_logical).clamp(0.5, 1.0);
    let out_w = ((total_w * render_scale).round() as u32).max(8);
    let out_h = ((total_h * render_scale).round() as u32).max(8);
    let mut bgra = render_glass_bgra_pixels(
        &crop,
        out_w,
        out_h,
        radius * render_scale,
        pad * render_scale,
        is_dark,
        &menu_settings,
    );
    let interior_alpha = if is_dark { 0.82f32 } else { 0.78f32 };
    for px in bgra.as_chunks_mut::<4>().0.iter_mut() {
        if px[3] >= 200 {
            px[3] = ((px[3] as f32) * interior_alpha).round().clamp(0.0, 255.0) as u8;
        }
    }
    let img = RgbaImage::from_raw(out_w, out_h, bgra)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(img)])))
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

    fn split_red_blue_monitor_backdrop(w: u32, h: u32) -> BackdropRgba {
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) as usize) * 4;
                if x < w / 2 {
                    rgba[idx] = 240; // R
                    rgba[idx + 1] = 36; // G
                    rgba[idx + 2] = 36; // B
                } else {
                    rgba[idx] = 36; // R
                    rgba[idx + 1] = 80; // G
                    rgba[idx + 2] = 245; // B
                }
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
    fn realtime_window_glass_settings_opaque_panel_shadow_and_movement() {
        let work_area = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        let raw = split_red_blue_monitor_backdrop(320, 180);
        let snapshot =
            MonitorGlassBackdrop::from_backdrop_rgba(work_area, 1.5, raw).expect("valid snapshot");
        assert_eq!(snapshot.work_area, work_area);
        assert!((snapshot.scale - 1.5).abs() < 1e-5);

        let solid = GlassSettings {
            engine: GlassEngine::Solid,
            ..GlassSettings::default()
        };
        assert!(
            synthesize_realtime_window_glass(
                &snapshot,
                Rect::new(100.0, 100.0, 800.0, 560.0),
                12.0,
                0.0,
                false,
                &solid,
                RealtimeGlassProfile::SettingsWindow,
            )
            .is_none()
        );

        let left_rect = Rect::new(60.0, 120.0, 520.0, 440.0);
        let right_rect = Rect::new(1240.0, 120.0, 520.0, 440.0);

        for engine in [GlassEngine::LiquidGl, GlassEngine::AppleMeniscus] {
            let cfg = GlassSettings {
                engine,
                ..GlassSettings::default()
            };

            // 1. Settings maximized full-bleed mode (`shadow_pad == 0.0`): 100% alpha == 255 + movement
            for is_dark in [false, true] {
                let left_img = synthesize_realtime_window_glass(
                    &snapshot,
                    left_rect,
                    0.0,
                    0.0,
                    is_dark,
                    &cfg,
                    RealtimeGlassProfile::SettingsWindow,
                )
                .expect("settings opaque left");
                let right_img = synthesize_realtime_window_glass(
                    &snapshot,
                    right_rect,
                    0.0,
                    0.0,
                    is_dark,
                    &cfg,
                    RealtimeGlassProfile::SettingsWindow,
                )
                .expect("settings opaque right");

                let left_bytes = left_img.as_bytes(0).expect("left bytes");
                let right_bytes = right_img.as_bytes(0).expect("right bytes");
                assert!(
                    left_bytes.as_chunks::<4>().0.iter().all(|px| px[3] == 255),
                    "full-bleed Settings window glass must have alpha == 255 on every pixel"
                );
                assert!(
                    right_bytes.as_chunks::<4>().0.iter().all(|px| px[3] == 255),
                    "full-bleed Settings window glass must have alpha == 255 on every pixel"
                );

                let sz = left_img.size(0);
                let center_idx = ((sz.height.0 as usize / 2) * sz.width.0 as usize
                    + (sz.width.0 as usize / 2))
                    * 4;
                // BGRA layout: [0] = B, [2] = R
                let (lb, lr) = (left_bytes[center_idx], left_bytes[center_idx + 2]);
                let (rb, rr) = (right_bytes[center_idx], right_bytes[center_idx + 2]);
                assert!(
                    lr > lb && rb > rr,
                    "moving Settings window across red->blue backdrop must shift pixels (left R={lr} B={lb}, right R={rr} B={rb})"
                );
            }

            // 2. MainPanel floating mode (`shadow_pad > 0.0`): transparent corner (0,0) + opaque core + movement
            let panel_left = synthesize_realtime_window_glass(
                &snapshot,
                left_rect,
                20.0,
                20.0,
                false,
                &cfg,
                RealtimeGlassProfile::FloatingPanel,
            )
            .expect("panel left");
            let panel_right = synthesize_realtime_window_glass(
                &snapshot,
                right_rect,
                20.0,
                20.0,
                false,
                &cfg,
                RealtimeGlassProfile::FloatingPanel,
            )
            .expect("panel right");

            let pl_bytes = panel_left.as_bytes(0).expect("pl bytes");
            let pr_bytes = panel_right.as_bytes(0).expect("pr bytes");
            assert_eq!(
                pl_bytes[3], 0,
                "shadow-padded floating panel outer corner (0,0) must be transparent"
            );
            let sz = panel_left.size(0);
            let center_idx =
                ((sz.height.0 as usize / 2) * sz.width.0 as usize + (sz.width.0 as usize / 2)) * 4;
            assert_eq!(pl_bytes[center_idx + 3], 255);
            assert!(
                pl_bytes[center_idx + 2] > pl_bytes[center_idx]
                    && pr_bytes[center_idx] > pr_bytes[center_idx + 2],
                "moving floating panel across red->blue backdrop must update real-time glass pixels"
            );
        }
    }

    #[test]
    fn monitor_backdrop_measures_dark_and_bright_region_luminance() {
        let work_area = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        let (w, h) = (320u32, 180u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) as usize) * 4;
                if x < w / 2 {
                    rgba[idx] = 16;
                    rgba[idx + 1] = 18;
                    rgba[idx + 2] = 24;
                } else {
                    rgba[idx] = 242;
                    rgba[idx + 1] = 245;
                    rgba[idx + 2] = 250;
                }
                rgba[idx + 3] = 255;
            }
        }
        let snapshot = MonitorGlassBackdrop::from_backdrop_rgba(
            work_area,
            1.0,
            BackdropRgba {
                width: w,
                height: h,
                rgba,
            },
        )
        .expect("valid dark/bright snapshot");

        let dark_luma = snapshot.measure_region_luminance(Rect::new(80.0, 120.0, 520.0, 440.0));
        let bright_luma = snapshot.measure_region_luminance(Rect::new(1180.0, 120.0, 520.0, 440.0));
        assert!(
            dark_luma < 0.15,
            "dark IDE half must report low luminance (< 0.15), got {dark_luma}"
        );
        assert!(
            bright_luma > 0.85,
            "bright paper half must report high luminance (> 0.85), got {bright_luma}"
        );
    }

    #[test]
    fn settings_glass_preserves_visible_frosted_contrast_and_rounded_corners() {
        let work_area = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        let (w, h) = (160u32, 90u32);
        // Left half: bright white window; right half: dark cobalt window — verifies genuine
        // frosted translucency rather than opaque flat whitewash!
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) as usize) * 4;
                if x < w / 2 {
                    rgba[idx] = 250;
                    rgba[idx + 1] = 250;
                    rgba[idx + 2] = 252;
                } else {
                    rgba[idx] = 22;
                    rgba[idx + 1] = 36;
                    rgba[idx + 2] = 68;
                }
                rgba[idx + 3] = 255;
            }
        }
        let snapshot = MonitorGlassBackdrop::from_backdrop_rgba(
            work_area,
            1.0,
            BackdropRgba {
                width: w,
                height: h,
                rgba,
            },
        )
        .expect("valid split snapshot");

        let test_pad = 20.0f32;
        // Center Settings across the bright/dark boundary (`x = 960`)
        let win_rect = Rect::new(
            960.0 - 440.0,
            160.0,
            840.0 + test_pad * 2.0,
            600.0 + test_pad * 2.0,
        );
        let bgra_luma = |bytes: &[u8], idx: usize| -> f32 {
            let b = bytes[idx] as f32 / 255.0;
            let g = bytes[idx + 1] as f32 / 255.0;
            let r = bytes[idx + 2] as f32 / 255.0;
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };

        for engine in [GlassEngine::LiquidGl, GlassEngine::AppleMeniscus] {
            let cfg = GlassSettings {
                engine,
                bevel_width: 42, // Wide panel bevel must NOT swallow Light Settings header
                ..GlassSettings::default()
            };
            // 1. Light Settings mode: unmistakable frosted contrast across white vs dark-blue halves
            let light_img = synthesize_realtime_window_glass(
                &snapshot,
                win_rect,
                18.0,
                test_pad,
                false,
                &cfg,
                RealtimeGlassProfile::SettingsWindow,
            )
            .expect("rounded Light Settings glass");

            let sz = light_img.size(0);
            let ow = sz.width.0 as usize;
            let oh = sz.height.0 as usize;
            let bytes = light_img.as_bytes(0).expect("light settings bytes");

            assert_eq!(
                bytes[3], 0,
                "rounded Settings outer corner (0,0) must be transparent"
            );
            let left_idx = ((oh / 2) * ow + (ow / 4)) * 4;
            let right_idx = ((oh / 2) * ow + (ow * 3 / 4)) * 4;
            assert_eq!(bytes[left_idx + 3], 255);
            assert_eq!(bytes[right_idx + 3], 255);
            let left_luma = bgra_luma(bytes, left_idx);
            let right_luma = bgra_luma(bytes, right_idx);
            assert!(
                left_luma - right_luma >= 0.25,
                "Light Settings frosted glass must preserve strong visible contrast (>=0.25), got left={left_luma:.3} right={right_luma:.3} ({engine:?})"
            );
            // Right half (over dark cobalt) still stays readable for dark ink (`>= 0.45`)
            assert!(
                right_luma >= 0.45,
                "Light Settings over dark blue must remain readable (>=0.45), got {right_luma:.3}"
            );

            // 2. Dark Settings mode (auto-engaged over dark IDE): dark obsidian over right half
            //    with clearly brighter frosted glow over left half
            let dark_img = synthesize_realtime_window_glass(
                &snapshot,
                win_rect,
                18.0,
                test_pad,
                true,
                &cfg,
                RealtimeGlassProfile::SettingsWindow,
            )
            .expect("rounded Dark Settings glass");
            let d_bytes = dark_img.as_bytes(0).expect("dark settings bytes");
            let d_left = bgra_luma(d_bytes, left_idx);
            let d_right = bgra_luma(d_bytes, right_idx);
            assert!(
                d_right < 0.25 && d_left - d_right >= 0.18,
                "Dark Settings must stay smoked obsidian over dark half (<0.25) with visible frosted contrast (>=0.18), got left={d_left:.3} right={d_right:.3}"
            );
        }
    }

    #[test]
    fn live_window_glass_and_backdrop_fingerprint_detect_changes() {
        let mut a = BackdropRgba {
            width: 160,
            height: 120,
            rgba: vec![30; 160 * 120 * 4],
        };
        for px in a.rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let mut b = a.clone();
        assert_eq!(backdrop_fingerprint(&a), backdrop_fingerprint(&b));

        // Subtle 1-LSB noise is absorbed by quantization; visible content change flips fingerprint
        b.rgba[0] = 31;
        assert_eq!(backdrop_fingerprint(&a), backdrop_fingerprint(&b));
        for px in b.rgba.as_chunks_mut::<4>().0 {
            px[0] = 220;
            px[1] = 230;
            px[2] = 245;
        }
        assert_ne!(backdrop_fingerprint(&a), backdrop_fingerprint(&b));

        let cfg = GlassSettings::default();
        let img = synthesize_live_window_glass(
            b,
            880.0,
            640.0,
            18.0,
            20.0,
            false,
            &cfg,
            RealtimeGlassProfile::SettingsWindow,
        )
        .expect("live window glass");
        let sz = img.size(0);
        let bytes = img.as_bytes(0).expect("live bytes");
        assert_eq!(bytes[3], 0);
        let center_idx =
            ((sz.height.0 as usize / 2) * sz.width.0 as usize + (sz.width.0 as usize / 2)) * 4;
        assert_eq!(bytes[center_idx + 3], 255);
    }

    #[test]
    fn segmented_glass_capsule_has_translucent_body_and_crisp_rim() {
        for engine in [GlassEngine::LiquidGl, GlassEngine::AppleMeniscus] {
            let cfg = GlassSettings {
                engine,
                ..GlassSettings::default()
            };
            for is_dark in [false, true] {
                let capsule = synthesize_segmented_lens_droplet(
                    None,
                    120.0,
                    48.0,
                    60.0,
                    24.0,
                    68.0,
                    34.0,
                    is_dark,
                    Some([225, 29, 72]),
                    &cfg,
                    true,
                )
                .expect("Liquid Glass capsule fallback");
                let sz = capsule.size(0);
                let bytes = capsule.as_bytes(0).expect("capsule bytes");
                assert_eq!(bytes[3], 0, "outer shadow corner must be transparent");
                let cx = sz.width.0 as usize / 2;
                let cy = sz.height.0 as usize / 2;
                let center_a = bytes[(cy * sz.width.0 as usize + cx) * 4 + 3];
                if is_dark {
                    assert!(
                        (80..=150).contains(&center_a),
                        "dark glass capsule core should be translucent smoked crystal (a={center_a})"
                    );
                } else {
                    assert!(
                        (180..=235).contains(&center_a),
                        "light glass capsule core should be luminous opal crystal (a={center_a})"
                    );
                }
                let top_rim_y = (LENS_SHADOW_PAD * 2.0) as usize + 1;
                let rim_idx = (top_rim_y * sz.width.0 as usize + cx) * 4;
                let rim_luma =
                    (bytes[rim_idx] as u16 + bytes[rim_idx + 1] as u16 + bytes[rim_idx + 2] as u16)
                        / 3;
                let center_idx = (cy * sz.width.0 as usize + cx) * 4;
                let center_luma = (bytes[center_idx] as u16
                    + bytes[center_idx + 1] as u16
                    + bytes[center_idx + 2] as u16)
                    / 3;
                assert!(
                    rim_luma > center_luma,
                    "top Fresnel bevel (luma={rim_luma}) must catch light brighter than core (luma={center_luma})"
                );
            }
        }

        // Real Snell refraction over captured track pixels (Windows penetration ON/OFF)
        let w = 160u32;
        let h = 48u32;
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) as usize) * 4;
                if x < 58 {
                    rgba[idx] = 220;
                    rgba[idx + 1] = 40;
                    rgba[idx + 2] = 60;
                } else {
                    rgba[idx] = 20;
                    rgba[idx + 1] = 110;
                    rgba[idx + 2] = 220;
                }
                rgba[idx + 3] = 255;
            }
        }
        let strip = BackdropRgba {
            width: w,
            height: h,
            rgba,
        };
        let high_cfg = GlassSettings {
            engine: GlassEngine::LiquidGl,
            refraction: 100,
            dispersion: 80,
            ..GlassSettings::default()
        };
        let flat_cfg = GlassSettings {
            refraction: 0,
            ..high_cfg
        };
        let snell_high = synthesize_segmented_lens_droplet(
            Some(&strip),
            160.0,
            48.0,
            80.0,
            24.0,
            68.0,
            34.0,
            true,
            None,
            &high_cfg,
            true,
        )
        .expect("real Snell lens");
        let snell_flat = synthesize_segmented_lens_droplet(
            Some(&strip),
            160.0,
            48.0,
            80.0,
            24.0,
            68.0,
            34.0,
            true,
            None,
            &flat_cfg,
            true,
        )
        .expect("flat Snell lens");
        let sz = snell_high.size(0);
        let b_high = snell_high.as_bytes(0).expect("high bytes");
        let b_flat = snell_flat.as_bytes(0).expect("flat bytes");
        assert_eq!(b_high[3], 0, "outer shadow margin must stay transparent");
        let mid_idx =
            ((sz.height.0 as usize / 2) * sz.width.0 as usize + sz.width.0 as usize / 2) * 4;
        assert_eq!(
            b_high[mid_idx + 3],
            255,
            "Snell refracted droplet interior must be opaque over real pixels"
        );
        // Sample inside the left curved meniscus spanning the red/blue step at x=58 (lens spans 46..114)
        let rim_x = (LENS_SHADOW_PAD * 2.0) as usize + 22;
        let rim_idx = ((sz.height.0 as usize / 2) * sz.width.0 as usize + rim_x) * 4;
        assert_ne!(
            &b_high[rim_idx..rim_idx + 3],
            &b_flat[rim_idx..rim_idx + 3],
            "refraction setting must visibly modulate Snell rim bend / dome curvature"
        );

        // Non-magnifying mode (`center_magnify = false`, used by Capture toolbar) MUST preserve
        // exact 1.00x center geometry (zero magnifying-glass zoom) while still refracting the rim!
        let mut stripe_rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) as usize) * 4;
                if x < 58 {
                    stripe_rgba[idx] = 220;
                    stripe_rgba[idx + 1] = 40;
                    stripe_rgba[idx + 2] = 60;
                } else if x == 89 || x == 90 {
                    // Sharp green marker at logical offset +9..+10 inside the flat core
                    stripe_rgba[idx] = 20;
                    stripe_rgba[idx + 1] = 230;
                    stripe_rgba[idx + 2] = 40;
                } else {
                    stripe_rgba[idx] = 20;
                    stripe_rgba[idx + 1] = 110;
                    stripe_rgba[idx + 2] = 220;
                }
                stripe_rgba[idx + 3] = 255;
            }
        }
        let stripe_strip = BackdropRgba {
            width: w,
            height: h,
            rgba: stripe_rgba,
        };
        let snell_1x_high = synthesize_segmented_lens_droplet(
            Some(&stripe_strip),
            160.0,
            48.0,
            80.0,
            24.0,
            68.0,
            34.0,
            false,
            None,
            &high_cfg,
            false,
        )
        .expect("1x Snell high lens");
        let snell_1x_flat = synthesize_segmented_lens_droplet(
            Some(&stripe_strip),
            160.0,
            48.0,
            80.0,
            24.0,
            68.0,
            34.0,
            false,
            None,
            &flat_cfg,
            false,
        )
        .expect("1x Snell flat lens");
        let b_1x_high = snell_1x_high.as_bytes(0).expect("1x high bytes");
        let b_1x_flat = snell_1x_flat.as_bytes(0).expect("1x flat bytes");
        // At logical offset +9.5 (physical +19 from center): 1.00x non-magnifying center keeps the
        // green marker locked at exact +9.5px (G >> B in BGRA)!
        let core_x = sz.width.0 as usize / 2 + 19;
        let core_idx = ((sz.height.0 as usize / 2) * sz.width.0 as usize + core_x) * 4;
        assert!(
            b_1x_high[core_idx + 1] > b_1x_high[core_idx].saturating_add(40),
            "center_magnify=false must preserve exact 1.00x center coordinates without zoom (B={}, G={}, R={})",
            b_1x_high[core_idx],
            b_1x_high[core_idx + 1],
            b_1x_high[core_idx + 2],
        );
        // Meanwhile the curved outer meniscus rim STILL visibly bends with Snell refraction!
        assert_ne!(
            &b_1x_high[rim_idx..rim_idx + 3],
            &b_1x_flat[rim_idx..rim_idx + 3],
            "center_magnify=false must keep real Snell curved-rim Liquid Glass refraction"
        );

        let solid = GlassSettings {
            engine: GlassEngine::Solid,
            ..GlassSettings::default()
        };
        assert!(
            synthesize_segmented_lens_droplet(
                Some(&strip),
                160.0,
                48.0,
                80.0,
                24.0,
                68.0,
                34.0,
                false,
                None,
                &solid,
                false,
            )
            .is_none()
        );
    }

    #[test]
    fn switch_lens_droplet_refracts_on_blue_and_off_grey_tracks() {
        for engine in [GlassEngine::LiquidGl, GlassEngine::AppleMeniscus] {
            let cfg = GlassSettings {
                engine,
                ..GlassSettings::default()
            };
            for is_dark in [false, true] {
                let on_img =
                    synthesize_switch_lens_droplet(52.0, 28.0, 1.0, 36.0, 26.0, is_dark, &cfg)
                        .expect("switch ON droplet");
                let off_img =
                    synthesize_switch_lens_droplet(52.0, 28.0, 0.0, 36.0, 26.0, is_dark, &cfg)
                        .expect("switch OFF droplet");

                let on_sz = on_img.size(0);
                let on_b = on_img.as_bytes(0).expect("on bytes");
                let off_b = off_img.as_bytes(0).expect("off bytes");
                assert_eq!(on_b[3], 0);
                assert_eq!(off_b[3], 0);

                let c_idx = ((on_sz.height.0 as usize / 2) * on_sz.width.0 as usize
                    + (on_sz.width.0 as usize / 2))
                    * 4;
                assert_eq!(on_b[c_idx + 3], 255);
                assert_eq!(off_b[c_idx + 3], 255);
                // ON state refracts vibrant blue track (B >> R in BGRA)
                assert!(
                    on_b[c_idx] > on_b[c_idx + 2].saturating_add(45),
                    "ON switch droplet must refract blue track (B={}, R={})",
                    on_b[c_idx],
                    on_b[c_idx + 2]
                );
                // OFF state refracts neutral grey track
                assert!(
                    (off_b[c_idx] as i32 - off_b[c_idx + 2] as i32).abs() < 50,
                    "OFF switch droplet should refract neutral grey track (B={}, R={})",
                    off_b[c_idx],
                    off_b[c_idx + 2]
                );
            }
        }

        let solid = GlassSettings {
            engine: GlassEngine::Solid,
            ..GlassSettings::default()
        };
        assert!(
            synthesize_switch_lens_droplet(52.0, 28.0, 0.5, 36.0, 26.0, false, &solid).is_none()
        );
    }

    #[test]
    fn slider_lens_droplet_refracts_blue_fill_and_grey_unfilled_track() {
        for engine in [GlassEngine::LiquidGl, GlassEngine::AppleMeniscus] {
            let cfg = GlassSettings {
                engine,
                ..GlassSettings::default()
            };
            for is_dark in [false, true] {
                let mid = synthesize_slider_lens_droplet(
                    172.0, 28.0, 0.5, 36.0, 22.0, is_dark, &cfg, None, true,
                )
                .expect("slider mid droplet");
                let sz = mid.size(0);
                let bytes = mid.as_bytes(0).expect("slider bytes");
                assert_eq!(bytes[3], 0);

                let w = sz.width.0 as usize;
                let cy = sz.height.0 as usize / 2;
                let cx = w / 2;
                assert_eq!(bytes[(cy * w + cx) * 4 + 3], 255);

                // Left interior sample (over vibrant blue fill bar) vs right interior sample (grey track)
                let left_idx = (cy * w + (cx - 12)) * 4;
                let right_idx = (cy * w + (cx + 12)) * 4;
                let left_blue_delta = bytes[left_idx] as i32 - bytes[left_idx + 2] as i32;
                let right_blue_delta = bytes[right_idx] as i32 - bytes[right_idx + 2] as i32;
                assert!(
                    left_blue_delta > right_blue_delta + 35,
                    "slider droplet left side should refract blue fill bar vs right grey track (left B-R={left_blue_delta}, right B-R={right_blue_delta})"
                );

                // Endpoints 0.0 and 1.0 must synthesize cleanly
                assert!(
                    synthesize_slider_lens_droplet(
                        172.0, 28.0, 0.0, 36.0, 22.0, is_dark, &cfg, None, true,
                    )
                    .is_some()
                );
                assert!(
                    synthesize_slider_lens_droplet(
                        172.0, 28.0, 1.0, 36.0, 22.0, is_dark, &cfg, None, true,
                    )
                    .is_some()
                );
            }
        }

        // Captured frosted dock backdrop (`Some(strip)`) with stale blue pixels along the center
        // groove MUST reconstruct the clean warm dock surface on the unfilled right side when
        // dragged left (`center_magnify = false`, Capture SizeSlider).
        let sw = 120u32;
        let sh = 40u32;
        let mut s_rgba = vec![0u8; (sw * sh * 4) as usize];
        for y in 0..sh {
            for x in 0..sw {
                let idx = ((y * sw + x) as usize) * 4;
                if (17..=23).contains(&y) {
                    // Simulated stale initial blue bar across entire groove
                    s_rgba[idx] = 37;
                    s_rgba[idx + 1] = 99;
                    s_rgba[idx + 2] = 235;
                } else {
                    // Clean warm frosted dock backdrop above and below the bar
                    s_rgba[idx] = 230;
                    s_rgba[idx + 1] = 215;
                    s_rgba[idx + 2] = 200;
                }
                s_rgba[idx + 3] = 255;
            }
        }
        let dock_strip = BackdropRgba {
            width: sw,
            height: sh,
            rgba: s_rgba,
        };
        let cfg = GlassSettings::default();
        let cap_slider = synthesize_slider_lens_droplet(
            104.0,
            24.0,
            0.35,
            36.0,
            24.0,
            false,
            &cfg,
            Some((&dock_strip, 120.0, 40.0, 8.0, 8.0)),
            false,
        )
        .expect("capture slider droplet over frosted dock strip");
        let sz = cap_slider.size(0);
        let bytes = cap_slider.as_bytes(0).expect("cap slider bytes");
        let w = sz.width.0 as usize;
        let cy = sz.height.0 as usize / 2;
        let cx = w / 2;
        let left_idx = (cy * w + (cx - 10)) * 4;
        let right_idx = (cy * w + (cx + 10)) * 4;
        let left_blue_delta = bytes[left_idx] as i32 - bytes[left_idx + 2] as i32;
        let right_blue_delta = bytes[right_idx] as i32 - bytes[right_idx + 2] as i32;
        assert!(
            left_blue_delta > right_blue_delta + 50,
            "captured slider droplet must show live blue fill on left without ghosting stale blue on right (left B-R={left_blue_delta}, right B-R={right_blue_delta})"
        );

        let solid = GlassSettings {
            engine: GlassEngine::Solid,
            ..GlassSettings::default()
        };
        assert!(
            synthesize_slider_lens_droplet(
                172.0, 28.0, 0.5, 36.0, 22.0, false, &solid, None, false,
            )
            .is_none()
        );
    }

    #[test]
    fn liquid_glass_shadow_attaches_smoothly_without_detached_bottom_gap() {
        let rgba = [30u8, 50, 120, 255].repeat(160 * 80);
        let bg = BackdropRgba {
            width: 160,
            height: 80,
            rgba,
        };
        let settings = GlassSettings::default();
        let bgra = render_glass_bgra_pixels(&bg, 160, 80, 20.0, 14.0, true, &settings);
        let cx = 80usize;
        // Find last opaque row of the card (`alpha >= 200`), then check rows right below it.
        let mut last_card_y = 0usize;
        for y in 0..80 {
            if bgra[(y * 160 + cx) * 4 + 3] >= 200 {
                last_card_y = y;
            }
        }
        assert!(last_card_y > 40 && last_card_y < 72);
        // Directly underneath the card bottom edge there must be immediate non-zero drop shadow
        // (zero detached transparent gap!) decaying smoothly toward the outer margin.
        let a_below_1 = bgra[((last_card_y + 2) * 160 + cx) * 4 + 3];
        let a_below_2 = bgra[((last_card_y + 4) * 160 + cx) * 4 + 3];
        let a_outer = bgra[(79 * 160 + cx) * 4 + 3];
        assert!(
            a_below_1 > 20,
            "shadow must attach immediately below glass edge (got alpha={a_below_1})"
        );
        assert!(
            a_below_1 >= a_below_2 && a_below_2 > a_outer,
            "shadow must decay monotonically downward without detached band ({a_below_1} -> {a_below_2} -> {a_outer})"
        );
    }

    #[test]
    fn shared_dock_glass_surface_clamps_out_of_bounds_edges_and_returns_luminance() {
        let w = 120u32;
        let h = 80u32;
        let rgba = [240u8, 244, 250, 255].repeat((w * h) as usize);
        let settings = GlassSettings::default();
        // Region deliberately extends past bottom edge (y=50, h=48 on 80px image)
        let (img, luma) = synthesize_dock_glass_surface(
            &rgba,
            w,
            h,
            Rect::new(10.0, 50.0, 100.0, 48.0),
            100.0,
            40.0,
            20.0,
            12.0,
            false,
            &settings,
        )
        .expect("dock glass surface");
        assert!(
            luma > 0.90,
            "bright backdrop should measure high luma ({luma})"
        );
        let sz = img.size(0);
        let bytes = img.as_bytes(0).expect("dock glass bytes");
        let center_idx =
            ((sz.height.0 as usize / 2) * sz.width.0 as usize + (sz.width.0 as usize / 2)) * 4;
        assert_eq!(bytes[center_idx + 3], 255);

        let solid = GlassSettings {
            engine: GlassEngine::Solid,
            ..settings
        };
        assert!(
            synthesize_dock_glass_surface(
                &rgba,
                w,
                h,
                Rect::new(10.0, 10.0, 80.0, 40.0),
                80.0,
                40.0,
                20.0,
                12.0,
                true,
                &solid,
            )
            .is_none()
        );
    }

    #[test]
    fn exterior_selection_shadow_keeps_interior_transparent_and_shadows_outside() {
        let sel_w = 120.0f32;
        let sel_h = 80.0f32;
        let radius = 14.0f32;
        let blur = 22.0f32;
        let pad_x = 32.0f32;
        let pad_top = 26.0f32;
        let out_w = (sel_w + pad_x * 2.0) as u32;
        let out_h = (sel_h + pad_top + 42.0) as u32;
        let bgra = render_exterior_selection_shadow_bgra(
            out_w, out_h, sel_w, sel_h, radius, pad_x, pad_top, blur,
        );
        // EVERY pixel strictly inside the selection core MUST have alpha == 0 (never inside!)
        for y in (pad_top as usize + 16)..((pad_top + sel_h) as usize - 16) {
            for x in (pad_x as usize + 16)..((pad_x + sel_w) as usize - 16) {
                let a = bgra[(y * out_w as usize + x) * 4 + 3];
                assert_eq!(a, 0, "selection interior pixel ({x},{y}) must have alpha 0");
            }
        }
        // Directly outside the bottom edge MUST have visible exterior drop shadow!
        let cx = (pad_x + sel_w * 0.5) as usize;
        let below_y = (pad_top + sel_h) as usize + 4;
        let a_below = bgra[(below_y * out_w as usize + cx) * 4 + 3];
        assert!(
            a_below > 35,
            "exterior drop shadow below selection must be visible (got alpha={a_below})"
        );
        // Far outer corner MUST fade cleanly to 0
        assert_eq!(bgra[3], 0);
        assert!(synthesize_exterior_selection_shadow(320.0, 200.0, 12.0, 22.0).is_some());
    }
}
