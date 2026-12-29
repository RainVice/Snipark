use std::sync::Arc;

use gpui::RenderImage;
use image::{Frame, RgbaImage};
use snipark_platform::BackdropRgba;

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

#[inline]
pub(super) fn sd_round_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - bx + r;
    let qy = py.abs() - by + r;
    let mx = qx.max(0.0);
    let my = qy.max(0.0);
    qx.max(qy).min(0.0) + (mx * mx + my * my).sqrt() - r
}

#[inline]
pub(super) fn corner_normal(
    px: f32,
    py: f32,
    bx: f32,
    by: f32,
    r: f32,
    fbx: f32,
    fby: f32,
) -> (f32, f32) {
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
pub(super) fn sdf_gradient(px: f32, py: f32, bx: f32, by: f32, r: f32, eps: f32) -> (f32, f32) {
    let dx = sd_round_box(px + eps, py, bx, by, r) - sd_round_box(px - eps, py, bx, by, r);
    let dy = sd_round_box(px, py + eps, bx, by, r) - sd_round_box(px, py - eps, bx, by, r);
    let len = (dx * dx + dy * dy).sqrt().max(1e-5);
    (dx / len, dy / len)
}

#[inline]
pub(super) fn apple_displacement(inside_dist: f32, amount: f32, bevel_px: f32) -> f32 {
    let t = (inside_dist / bevel_px.max(1.0)).clamp(0.0, 1.0);
    amount * (1.0 - ((2.0 - t) * t).max(0.0).sqrt())
}

#[inline]
pub(super) fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let denom = edge1 - edge0;
    if denom.abs() < 1e-6 {
        return if x < edge0 { 0.0 } else { 1.0 };
    }
    let t = ((x - edge0) / denom).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
pub(super) fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

#[inline]
pub(super) fn boost_saturation(c: [f32; 3], sat: f32) -> [f32; 3] {
    let luma = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    [
        (luma + (c[0] - luma) * sat).clamp(0.0, 1.0),
        (luma + (c[1] - luma) * sat).clamp(0.0, 1.0),
        (luma + (c[2] - luma) * sat).clamp(0.0, 1.0),
    ]
}

#[inline]
pub(super) fn apply_popover_ycc(diffused: [f32; 3], strength: f32, is_dark: bool) -> [f32; 3] {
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

pub(super) fn resample_rgba_to_rgb_f32(
    src: &BackdropRgba,
    dst_w: usize,
    dst_h: usize,
) -> Vec<[f32; 3]> {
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

pub(super) fn downsample_rgb(
    src: &[[f32; 3]],
    sw: usize,
    sh: usize,
    dw: usize,
    dh: usize,
) -> Vec<[f32; 3]> {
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

pub(super) fn downsample_rgb_u8_to_f32(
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

pub(super) fn separable_box_blur_rgb(buf: &mut [[f32; 3]], w: usize, h: usize, radius: usize) {
    if radius == 0 || w < 2 || h < 2 {
        return;
    }
    let mut tmp = vec![[0.0f32; 3]; w * h];
    let inv = 1.0 / (2 * radius + 1) as f32;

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
pub(super) fn sample_bilinear_rgb(
    buf: &[[f32; 3]],
    w: usize,
    h: usize,
    fx: f32,
    fy: f32,
) -> [f32; 3] {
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

/// Bilinear sampler over packed `RGB` (`STRIDE = 3`) or `RGBA` (`STRIDE = 4`) `u8` pixel buffers.
/// Pass `scale = 1.0 / 255.0` for normalized `[0.0, 1.0]` output or `scale = 1.0` for `[0.0, 255.0]`.
#[inline]
pub(super) fn sample_bilinear_u8<const STRIDE: usize>(
    buf: &[u8],
    w: usize,
    h: usize,
    fx: f32,
    fy: f32,
    scale: f32,
) -> [f32; 3] {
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

    let i00 = (y0 * w + x0) * STRIDE;
    let i10 = (y0 * w + x1) * STRIDE;
    let i01 = (y1 * w + x0) * STRIDE;
    let i11 = (y1 * w + x1) * STRIDE;
    [
        (buf[i00] as f32 * w00
            + buf[i10] as f32 * w10
            + buf[i01] as f32 * w01
            + buf[i11] as f32 * w11)
            * scale,
        (buf[i00 + 1] as f32 * w00
            + buf[i10 + 1] as f32 * w10
            + buf[i01 + 1] as f32 * w01
            + buf[i11 + 1] as f32 * w11)
            * scale,
        (buf[i00 + 2] as f32 * w00
            + buf[i10 + 2] as f32 * w10
            + buf[i01 + 2] as f32 * w01
            + buf[i11 + 2] as f32 * w11)
            * scale,
    ]
}

pub(super) fn crop_backdrop_clamped(
    src: &BackdropRgba,
    x0: i32,
    y0: i32,
    w: u32,
    h: u32,
) -> BackdropRgba {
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

/// Wraps a straight BGRA8 pixel buffer into a GPUI [`RenderImage`].
pub(super) fn bgra_to_render_image(
    width: u32,
    height: u32,
    bgra: Vec<u8>,
) -> Option<Arc<RenderImage>> {
    let img = RgbaImage::from_raw(width, height, bgra)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(img)])))
}

pub(super) fn backdrop_to_render_image(backdrop: &BackdropRgba) -> Arc<RenderImage> {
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
    bgra_to_render_image(backdrop.width, backdrop.height, bgra)
        .unwrap_or_else(|| Arc::new(RenderImage::new(vec![Frame::new(RgbaImage::new(1, 1))])))
}
