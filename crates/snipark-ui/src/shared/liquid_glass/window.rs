use std::sync::Arc;

use gpui::RenderImage;
use snipark_domain::{GlassEngine, GlassSettings, Rect};
use snipark_platform::BackdropRgba;

use super::math::{
    apple_displacement, apply_popover_ycc, bgra_to_render_image, boost_saturation, corner_normal,
    downsample_rgb, downsample_rgb_u8_to_f32, lerp3, resample_rgba_to_rgb_f32, sample_bilinear_rgb,
    sample_bilinear_u8, sd_round_box, sdf_gradient, separable_box_blur_rgb, smoothstep,
};

pub(super) const MAX_GLASS_RENDER_DIM: u32 = 420;
const MAX_MONITOR_BACKDROP_DIM: usize = 720;
const INV_255: f32 = 1.0 / 255.0;

/// Visual tuning profile for real-time Liquid Glass window synthesis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RealtimeGlassProfile {
    /// Floating MainPanel / PreviewBubble: luminous high-contrast Popover core + rich optical rim.
    FloatingPanel,
    /// Full-window Settings macOS 26 Tahoe translucent frost: vibrant blurred colors & silhouettes.
    SettingsWindow,
}

/// Parameters describing a window-level Liquid Glass render target.
#[derive(Debug, Clone, Copy)]
pub struct WindowGlassSpec {
    pub width: f32,
    pub height: f32,
    pub corner_radius: f32,
    pub shadow_pad: f32,
    pub is_dark: bool,
    pub settings: GlassSettings,
    pub profile: RealtimeGlassProfile,
}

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
                let rgb = sample_bilinear_u8::<3>(
                    frosted,
                    self.frosted_w,
                    self.frosted_h,
                    u * fw_f,
                    v * fh_f,
                    INV_255,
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

/// Captures `work_area` on Windows via `snipark_platform::capture_monitor_backdrop_rgba` and
/// pre-computes its frosted Gaussian backdrop once for snapshot/compatibility mode dragging.
/// Returns `None` on non-Windows platforms.
pub fn build_monitor_glass_backdrop(work_area: Rect, scale: f32) -> Option<MonitorGlassBackdrop> {
    if !snipark_platform::uses_custom_glass_backdrop() {
        return None;
    }
    let raw = snipark_platform::capture_monitor_backdrop_rgba(work_area, scale)?;
    MonitorGlassBackdrop::from_backdrop_rgba(work_area, scale, raw)
}

/// Synthesizes a GPU-ready [`RenderImage`] from a captured backdrop using `spec`.
/// Returns `None` when `GlassEngine::Solid` is selected or the backdrop is invalid.
pub fn synthesize_liquid_glass_image(
    backdrop: &BackdropRgba,
    spec: WindowGlassSpec,
) -> Option<Arc<RenderImage>> {
    if spec.settings.engine == GlassEngine::Solid
        || backdrop.width < 4
        || backdrop.height < 4
        || backdrop.rgba.len() < (backdrop.width as usize * backdrop.height as usize * 4)
        || spec.width <= 4.0
        || spec.height <= 4.0
    {
        return None;
    }

    let max_logical = spec.width.max(spec.height);
    let render_scale = (MAX_GLASS_RENDER_DIM as f32 / max_logical).clamp(0.5, 1.0);
    let out_w = ((spec.width * render_scale).round() as u32).max(8);
    let out_h = ((spec.height * render_scale).round() as u32).max(8);

    let scaled = WindowGlassSpec {
        corner_radius: spec.corner_radius * render_scale,
        shadow_pad: spec.shadow_pad * render_scale,
        settings: spec.settings.clamped(),
        ..spec
    };
    let bgra = render_glass_bgra_pixels(backdrop, out_w, out_h, scaled);
    bgra_to_render_image(out_w, out_h, bgra)
}

/// Synthesizes a live real-time Liquid Glass texture directly from a single-window penetration
/// capture (`BackdropRgba` covering the exact window rect, e.g. from `WDA_EXCLUDEFROMCAPTURE`).
pub fn synthesize_live_window_glass(
    raw: BackdropRgba,
    spec: WindowGlassSpec,
) -> Option<Arc<RenderImage>> {
    if spec.settings.engine == GlassEngine::Solid
        || !spec.width.is_finite()
        || !spec.height.is_finite()
        || spec.width <= 4.0
        || spec.height <= 4.0
    {
        return None;
    }
    let rect = Rect::new(0.0, 0.0, spec.width, spec.height);
    let snapshot = MonitorGlassBackdrop::from_backdrop_rgba(rect, 1.0, raw)?;
    synthesize_realtime_window_glass(&snapshot, rect, spec)
}

/// Synthesizes a real-time Liquid Glass window surface (`<1.2ms` CPU, zero per-frame box blur)
/// by sampling directly from a pre-blurred [`MonitorGlassBackdrop`] at `win_rect`.
pub fn synthesize_realtime_window_glass(
    snapshot: &MonitorGlassBackdrop,
    win_rect: Rect,
    spec: WindowGlassSpec,
) -> Option<Arc<RenderImage>> {
    if spec.settings.engine == GlassEngine::Solid
        || !win_rect.size.width.is_finite()
        || !win_rect.size.height.is_finite()
        || win_rect.size.width <= 4.0
        || win_rect.size.height <= 4.0
    {
        return None;
    }

    let cfg = spec.settings.clamped();
    let max_logical = win_rect.size.width.max(win_rect.size.height);
    let render_scale = (MAX_GLASS_RENDER_DIM as f32 / max_logical).clamp(0.38, 1.0);
    let out_w = ((win_rect.size.width * render_scale).round() as u32).max(8);
    let out_h = ((win_rect.size.height * render_scale).round() as u32).max(8);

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
    let is_settings = spec.profile == RealtimeGlassProfile::SettingsWindow;

    let params = GlassPixelParams {
        out_w,
        out_h,
        radius_px: spec.corner_radius * render_scale,
        pad_px: spec.shadow_pad.max(0.0) * render_scale,
        opaque_full_bleed: spec.shadow_pad <= 0.0,
        is_dark: spec.is_dark,
        settings: cfg,
        profile: spec.profile,
        add_fresnel_rim: true,
    };

    let bgra = render_window_glass_bgra(
        params,
        |sx, sy| {
            let u = u0 + sx * du_dx;
            let v = v0 + sy * dv_dy;
            let sharp_c = sample_bilinear_u8::<3>(sharp, sw, sh, u * sw_f, v * sh_f, INV_255);
            let frost_c = sample_bilinear_u8::<3>(frosted, fw, fh, u * fw_f, v * fh_f, INV_255);
            if is_settings {
                lerp3(frost_c, sharp_c, 0.42)
            } else {
                lerp3(sharp_c, frost_c, 0.34)
            }
        },
        |sx, sy| {
            let u = u0 + sx * du_dx;
            let v = v0 + sy * dv_dy;
            sample_bilinear_u8::<3>(frosted, fw, fh, u * fw_f, v * fh_f, INV_255)
        },
        |fx, fy| {
            let u = u0 + fx * du_dx;
            let v = v0 + fy * dv_dy;
            let raw = sample_bilinear_u8::<3>(frosted, fw, fh, u * fw_f, v * fh_f, INV_255);
            if is_settings {
                boost_saturation(raw, if spec.is_dark { 1.48 } else { 1.42 })
            } else {
                raw
            }
        },
    );

    bgra_to_render_image(out_w, out_h, bgra)
}

/// Pure CPU pixel synthesizer returning straight BGRA8 bytes (`[b, g, r, a]`) matching GPUI's
/// `RenderImage` format. Shared by static bubble/popover rendering and deterministic unit tests.
pub(crate) fn render_glass_bgra_pixels(
    backdrop: &BackdropRgba,
    out_w: u32,
    out_h: u32,
    spec: WindowGlassSpec,
) -> Vec<u8> {
    let ow = out_w as usize;
    let oh = out_h as usize;

    let src_rgb = resample_rgba_to_rgb_f32(backdrop, ow, oh);
    let cfg = spec.settings.clamped();
    let core_strength = (cfg.core_legibility as f32 / 100.0).max(0.42);
    let blur_w = (ow / 2).max(8);
    let blur_h = (oh / 2).max(8);
    let mut frosted = downsample_rgb(&src_rgb, ow, oh, blur_w, blur_h);
    let blur_r = (3.0 + core_strength * 4.0).round() as usize;
    separable_box_blur_rgb(&mut frosted, blur_w, blur_h, blur_r);
    separable_box_blur_rgb(&mut frosted, blur_w, blur_h, blur_r);
    separable_box_blur_rgb(&mut frosted, blur_w, blur_h, (blur_r / 2).max(2));

    let bw_scale = blur_w as f32 / out_w as f32;
    let bh_scale = blur_h as f32 / out_h as f32;

    let params = GlassPixelParams {
        out_w,
        out_h,
        radius_px: spec.corner_radius,
        pad_px: spec.shadow_pad.max(0.0),
        opaque_full_bleed: false,
        is_dark: spec.is_dark,
        settings: cfg,
        profile: RealtimeGlassProfile::FloatingPanel,
        add_fresnel_rim: false,
    };

    render_window_glass_bgra(
        params,
        |sx, sy| {
            let sharp_c = sample_bilinear_rgb(&src_rgb, ow, oh, sx, sy);
            let frost_c =
                sample_bilinear_rgb(&frosted, blur_w, blur_h, sx * bw_scale, sy * bh_scale);
            lerp3(sharp_c, frost_c, 0.34)
        },
        |sx, sy| sample_bilinear_rgb(&frosted, blur_w, blur_h, sx * bw_scale, sy * bh_scale),
        |fx, fy| sample_bilinear_rgb(&frosted, blur_w, blur_h, fx * bw_scale, fy * bh_scale),
    )
}

struct GlassPixelParams {
    out_w: u32,
    out_h: u32,
    radius_px: f32,
    pad_px: f32,
    opaque_full_bleed: bool,
    is_dark: bool,
    settings: GlassSettings,
    profile: RealtimeGlassProfile,
    add_fresnel_rim: bool,
}

/// Unified per-pixel Liquid Glass synthesizer shared by both static backdrop synthesis and
/// real-time monitor-snapshot synthesis, preserving D33's smoothly attached drop shadow.
fn render_window_glass_bgra<FRim, FBleed, FFrost>(
    p: GlassPixelParams,
    sample_rim: FRim,
    sample_bleed: FBleed,
    sample_frosted: FFrost,
) -> Vec<u8>
where
    FRim: Fn(f32, f32) -> [f32; 3],
    FBleed: Fn(f32, f32) -> [f32; 3],
    FFrost: Fn(f32, f32) -> [f32; 3],
{
    let ow = p.out_w as usize;
    let oh = p.out_h as usize;
    let card_w = (p.out_w as f32 - 2.0 * p.pad_px).max(4.0);
    let card_h = (p.out_h as f32 - 2.0 * p.pad_px).max(4.0);
    let half_w = card_w * 0.5;
    let half_h = card_h * 0.5;
    let center_x = p.out_w as f32 * 0.5;
    let center_y = p.out_h as f32 * 0.5;
    let radius = p.radius_px.min(half_w.min(half_h) - 1.0).max(2.0);
    let min_dim = card_w.min(card_h);
    let max_dim = card_w.max(card_h);

    let is_settings = p.profile == RealtimeGlassProfile::SettingsWindow;
    let core_strength = (p.settings.core_legibility as f32 / 100.0).max(0.42);
    let bevel_depth = p.settings.refraction as f32 / 100.0;
    let bevel_frac = p.settings.bevel_width as f32 / 100.0;
    let bevel_px = if is_settings {
        (0.042 * min_dim).clamp(7.0, 13.0)
    } else {
        (bevel_frac * min_dim)
            .clamp(6.0, 38.0)
            .min((min_dim * 0.44).max(4.0))
    };
    let aberration = p.settings.dispersion as f32 / 100.0;
    let use_apple = p.settings.engine == GlassEngine::AppleMeniscus;

    let mut out_bgra = vec![0u8; ow * oh * 4];
    let shadow_strength = if p.is_dark {
        0.44
    } else if p.add_fresnel_rim {
        0.24
    } else {
        0.22
    };
    // D33: clamping `sd` at 0.0 ensures the drop shadow attaches directly below the bottom glass
    // edge with zero detached transparent gap.
    let shadow_y_off = (p.pad_px * 0.30).min(4.0);

    for y in 0..oh {
        let fy = y as f32 + 0.5;
        let py = fy - center_y;
        let row_base = y * ow * 4;
        for x in 0..ow {
            let fx = x as f32 + 0.5;
            let px = fx - center_x;
            let dmask = sd_round_box(px, py, half_w, half_h, radius);
            let out_idx = row_base + x * 4;

            if !p.opaque_full_bleed && dmask > 0.75 {
                if p.pad_px >= 2.0 {
                    let sd = sd_round_box(px, py - shadow_y_off, half_w, half_h, radius).max(0.0);
                    if sd < p.pad_px {
                        let edge_fade = 1.0 - smoothstep(p.pad_px * 0.55, p.pad_px, dmask);
                        let drop = (-sd * (2.8 / p.pad_px)).exp() * shadow_strength * edge_fade;
                        out_bgra[out_idx + 3] = (drop * 255.0).clamp(0.0, 255.0) as u8;
                    }
                }
                continue;
            }

            let in_shape = if p.opaque_full_bleed {
                1.0
            } else {
                1.0 - smoothstep(-0.75, 0.75, dmask)
            };
            let inside_dist = (-dmask).max(0.0);
            let bevel_factor = 1.0 - (inside_dist / bevel_px).clamp(0.0, 1.0);
            let bf2 = bevel_factor * bevel_factor;
            let bf4 = bf2 * bf2;

            let frosted_sat = sample_frosted(fx, fy);
            let readable_core = if is_settings {
                let diag =
                    ((fx / p.out_w as f32) * 0.45 + (fy / p.out_h as f32) * 0.55).clamp(0.0, 1.0);
                if p.is_dark {
                    let ycc = apply_popover_ycc(frosted_sat, 0.52, true);
                    let veil = lerp3([0.095, 0.110, 0.150], [0.070, 0.082, 0.118], diag);
                    lerp3(ycc, veil, 0.24)
                } else {
                    let ycc = apply_popover_ycc(frosted_sat, 0.50, false);
                    let veil = lerp3([0.975, 0.985, 1.0], [0.945, 0.968, 0.996], diag);
                    lerp3(ycc, veil, 0.24)
                }
            } else {
                apply_popover_ycc(frosted_sat, core_strength, p.is_dark)
            };

            let core_mask = smoothstep(bevel_px * 0.22, bevel_px * 0.88, inside_dist);

            let mut glass = if core_mask >= 0.999 {
                readable_core
            } else {
                let (gx, gy) = sdf_gradient(px, py, half_w, half_h, radius, 1.0);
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
                    let mut col = boost_saturation([r, g, b], if p.is_dark { 1.29 } else { 1.34 });
                    let slope_gloss = e5 * 0.11 * if p.is_dark { 0.80 } else { 1.0 };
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
                    let bleed_raw = sample_bleed(fx + gx * outer_disp, fy + gy * outer_disp);
                    let bleed_sat = boost_saturation(bleed_raw, 1.65);
                    let bleed_mul = if p.is_dark { 1.20 } else { 1.12 };
                    let bleed = [
                        (bleed_sat[0] * bleed_mul).min(1.0),
                        (bleed_sat[1] * bleed_mul).min(1.0),
                        (bleed_sat[2] * bleed_mul).min(1.0),
                    ];
                    let ramp = 1.0 - smoothstep(0.0, bevel_px * 0.45, inside_dist);
                    let luma = 0.2126 * col[0] + 0.7152 * col[1] + 0.0722 * col[2];
                    let bleed_w = (ramp * ramp * (0.48 + 0.40 * luma)).clamp(0.0, 0.78);
                    col = lerp3(col, bleed, bleed_w);
                    boost_saturation(col, if p.is_dark { 1.30 } else { 1.36 })
                };

                let rim_balanced = if is_settings {
                    if p.is_dark {
                        lerp3(rim_glass, readable_core, 0.36)
                    } else {
                        let lifted_rim = apply_popover_ycc(rim_glass, 0.38, false);
                        lerp3(lifted_rim, readable_core, 0.30)
                    }
                } else if p.is_dark {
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

                if p.add_fresnel_rim {
                    let rim_band =
                        1.0 - smoothstep(0.0, if is_settings { 3.2 } else { 2.4 }, inside_dist);
                    if rim_band > 0.005 {
                        let top_left = (-gx * 0.52 - gy * 0.85).max(0.0);
                        let bot_right = (gx * 0.48 + gy * 0.88).max(0.0);
                        let fresnel = rim_band
                            * (top_left * top_left * if p.is_dark { 0.22 } else { 0.28 }
                                + bot_right * bot_right * if p.is_dark { 0.08 } else { 0.10 }
                                + if is_settings { 0.05 } else { 0.0 });
                        let prism =
                            gx * rim_band * aberration * if p.is_dark { 0.045 } else { 0.03 };
                        blended[0] = (blended[0] + fresnel + prism).clamp(0.0, 1.0);
                        blended[1] = (blended[1] + fresnel * 1.02).clamp(0.0, 1.0);
                        blended[2] = (blended[2] + fresnel * 1.08 - prism).clamp(0.0, 1.0);
                    }
                }
                blended
            };

            let depth_dim = 1.0 - bf4 * if p.is_dark { 0.05 } else { 0.03 };
            glass[0] = (glass[0] * depth_dim).clamp(0.0, 1.0);
            glass[1] = (glass[1] * depth_dim).clamp(0.0, 1.0);
            glass[2] = (glass[2] * depth_dim).clamp(0.0, 1.0);

            out_bgra[out_idx] = (glass[2] * 255.0).round() as u8;
            out_bgra[out_idx + 1] = (glass[1] * 255.0).round() as u8;
            out_bgra[out_idx + 2] = (glass[0] * 255.0).round() as u8;
            out_bgra[out_idx + 3] = if p.opaque_full_bleed {
                255
            } else {
                (in_shape * 255.0).round().clamp(0.0, 255.0) as u8
            };
        }
    }

    out_bgra
}

#[cfg(test)]
mod tests {
    use super::super::math::backdrop_fingerprint;
    use super::*;

    fn gradient_backdrop(w: u32, h: u32) -> BackdropRgba {
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) as usize) * 4;
                rgba[idx] = ((x * 255) / w.max(1)) as u8;
                rgba[idx + 1] = ((y * 255) / h.max(1)) as u8;
                rgba[idx + 2] = 200;
                rgba[idx + 3] = 255;
            }
        }
        BackdropRgba {
            width: w,
            height: h,
            rgba,
        }
    }

    fn split_red_blue_monitor_backdrop(w: u32, h: u32) -> BackdropRgba {
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) as usize) * 4;
                if x < w / 2 {
                    rgba[idx] = 240;
                    rgba[idx + 1] = 36;
                    rgba[idx + 2] = 36;
                } else {
                    rgba[idx] = 36;
                    rgba[idx + 1] = 80;
                    rgba[idx + 2] = 245;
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
    fn liquid_gl_and_apple_engines_produce_antialiased_corners_and_transparent_margin() {
        let bg = gradient_backdrop(160, 120);
        for engine in [GlassEngine::LiquidGl, GlassEngine::AppleMeniscus] {
            let spec = WindowGlassSpec {
                width: 160.0,
                height: 120.0,
                corner_radius: 18.0,
                shadow_pad: 12.0,
                is_dark: false,
                settings: GlassSettings {
                    engine,
                    ..GlassSettings::default()
                },
                profile: RealtimeGlassProfile::FloatingPanel,
            };
            let bgra = render_glass_bgra_pixels(&bg, 160, 120, spec);
            assert_eq!(bgra.len(), 160 * 120 * 4);
            assert_eq!(bgra[3], 0);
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
        let spec = WindowGlassSpec {
            width: 120.0,
            height: 100.0,
            corner_radius: 18.0,
            shadow_pad: 12.0,
            is_dark: false,
            settings: GlassSettings {
                engine: GlassEngine::Solid,
                ..GlassSettings::default()
            },
            profile: RealtimeGlassProfile::FloatingPanel,
        };
        assert!(synthesize_liquid_glass_image(&bg, spec).is_none());
    }

    #[test]
    fn dark_popover_compresses_blinding_white_backdrop() {
        let white_bg = BackdropRgba {
            width: 120,
            height: 100,
            rgba: vec![255u8; 120 * 100 * 4],
        };
        let spec = WindowGlassSpec {
            width: 120.0,
            height: 100.0,
            corner_radius: 16.0,
            shadow_pad: 10.0,
            is_dark: true,
            settings: GlassSettings::default(),
            profile: RealtimeGlassProfile::FloatingPanel,
        };
        let bgra = render_glass_bgra_pixels(&white_bg, 120, 100, spec);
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
    fn liquid_glass_shadow_attaches_smoothly_without_detached_bottom_gap() {
        let rgba = [30u8, 50, 120, 255].repeat(160 * 80);
        let bg = BackdropRgba {
            width: 160,
            height: 80,
            rgba,
        };
        let spec = WindowGlassSpec {
            width: 160.0,
            height: 80.0,
            corner_radius: 20.0,
            shadow_pad: 14.0,
            is_dark: true,
            settings: GlassSettings::default(),
            profile: RealtimeGlassProfile::FloatingPanel,
        };
        let bgra = render_glass_bgra_pixels(&bg, 160, 80, spec);
        let cx = 80usize;
        let mut last_card_y = 0usize;
        for y in 0..80 {
            if bgra[(y * 160 + cx) * 4 + 3] >= 200 {
                last_card_y = y;
            }
        }
        assert!(last_card_y > 40 && last_card_y < 72);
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
    fn realtime_window_glass_settings_opaque_panel_shadow_and_movement() {
        let work_area = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        let raw = split_red_blue_monitor_backdrop(320, 180);
        let snapshot =
            MonitorGlassBackdrop::from_backdrop_rgba(work_area, 1.5, raw).expect("valid snapshot");
        assert_eq!(snapshot.work_area, work_area);
        assert!((snapshot.scale - 1.5).abs() < 1e-5);

        let solid_spec = WindowGlassSpec {
            width: 800.0,
            height: 560.0,
            corner_radius: 12.0,
            shadow_pad: 0.0,
            is_dark: false,
            settings: GlassSettings {
                engine: GlassEngine::Solid,
                ..GlassSettings::default()
            },
            profile: RealtimeGlassProfile::SettingsWindow,
        };
        assert!(
            synthesize_realtime_window_glass(
                &snapshot,
                Rect::new(100.0, 100.0, 800.0, 560.0),
                solid_spec,
            )
            .is_none()
        );

        let left_rect = Rect::new(60.0, 120.0, 520.0, 440.0);
        let right_rect = Rect::new(1240.0, 120.0, 520.0, 440.0);
        assert!(backdrop_fingerprint(&split_red_blue_monitor_backdrop(64, 64)) != 0);

        for engine in [GlassEngine::LiquidGl, GlassEngine::AppleMeniscus] {
            let cfg = GlassSettings {
                engine,
                ..GlassSettings::default()
            };

            for is_dark in [false, true] {
                let spec = WindowGlassSpec {
                    width: 520.0,
                    height: 440.0,
                    corner_radius: 0.0,
                    shadow_pad: 0.0,
                    is_dark,
                    settings: cfg,
                    profile: RealtimeGlassProfile::SettingsWindow,
                };
                let left_img = synthesize_realtime_window_glass(&snapshot, left_rect, spec)
                    .expect("settings opaque left");
                let right_img = synthesize_realtime_window_glass(&snapshot, right_rect, spec)
                    .expect("settings opaque right");
                let lb = left_img.as_bytes(0).expect("left bytes");
                let rb = right_img.as_bytes(0).expect("right bytes");
                assert_eq!(lb[3], 255);
                assert_eq!(rb[3], 255);
                assert_ne!(lb, rb);
            }
        }
    }
}
