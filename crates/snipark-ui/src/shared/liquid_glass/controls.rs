use std::sync::Arc;

use gpui::RenderImage;
use snipark_domain::{GlassEngine, GlassSettings};
use snipark_platform::BackdropRgba;

use super::math::{
    bgra_to_render_image, crop_backdrop_clamped, lerp3, sample_bilinear_u8, sd_round_box,
    sdf_gradient, smoothstep,
};
use super::window::{
    MAX_GLASS_RENDER_DIM, RealtimeGlassProfile, WindowGlassSpec, render_glass_bgra_pixels,
    synthesize_liquid_glass_image,
};
use super::{LENS_SHADOW_PAD, OVERLAY_SHADOW_PAD};

const LENS_RENDER_SCALE: f32 = 2.0;

/// Parameters for synthesizing an in-panel secondary-refraction Liquid Glass popover backdrop.
#[derive(Debug, Clone, Copy)]
pub struct PopoverGlassSpec {
    pub panel_w: f32,
    pub panel_h: f32,
    pub overlay_x: f32,
    pub overlay_y: f32,
    pub overlay_w: f32,
    pub overlay_h: f32,
    pub radius: f32,
    pub is_dark: bool,
    pub settings: GlassSettings,
}

/// Parameters for synthesizing interactive Snell's-law Liquid Glass lens droplets on segmented
/// controls, category strips, tool tracks, toggle switches, and sliders.
///
/// - When `center_magnify` is `true` (Settings & Clipboard): center dome magnifies gently with
///   `settings.refraction` (`1.00×`..`1.136×`).
/// - When `center_magnify` is `false` (D35 Capture toolbar/segments/slider): locks `dome_mag = 1.0`
///   for exact `1.00×` non-magnifying crystal center while retaining full curved-rim Snell refraction.
#[derive(Debug, Clone, Copy)]
pub struct LensSpec {
    pub track_w: f32,
    pub track_h: f32,
    pub center_x: f32,
    pub center_y: f32,
    pub lens_w: f32,
    pub lens_h: f32,
    pub is_dark: bool,
    pub accent_rgb: Option<[u8; 3]>,
    pub settings: GlassSettings,
    pub center_magnify: bool,
}

/// Captured frosted dock backdrop strip behind a slider track (`D35` clean groove reconstruction).
#[derive(Clone, Copy)]
pub struct SliderBackdropStrip<'a> {
    pub strip: &'a BackdropRgba,
    pub strip_w: f32,
    pub strip_h: f32,
    pub pad_l: f32,
    pub pad_t: f32,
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

/// Synthesizes a borderless Liquid Glass backdrop for in-panel popover menus
/// (Source dropdown, Context menu, Category assign, Edit modal) that blurs and refracts the
/// real composited MainPanel UI surface directly underneath the menu.
/// Returns `None` when `GlassEngine::Solid` is selected.
pub fn synthesize_popover_glass_image(
    panel_surface: Option<&BackdropRgba>,
    spec: PopoverGlassSpec,
) -> Option<Arc<RenderImage>> {
    if spec.settings.engine == GlassEngine::Solid {
        return None;
    }

    let pad = OVERLAY_SHADOW_PAD;
    let total_w = (spec.overlay_w + pad * 2.0).max(32.0);
    let total_h = (spec.overlay_h + pad * 2.0).max(32.0);

    let mut menu_settings = spec.settings.clamped();
    menu_settings.refraction = menu_settings.refraction.saturating_add(10).min(100);
    menu_settings.core_legibility = menu_settings.core_legibility.clamp(44, 78);

    let has_live_surface = panel_surface.is_some_and(|s| s.width > 0 && s.height > 0);
    let crop = if let Some(surface) = panel_surface
        && surface.width > 0
        && surface.height > 0
    {
        let sx = surface.width as f32 / spec.panel_w.max(1.0);
        let sy = surface.height as f32 / spec.panel_h.max(1.0);

        let crop_x = ((spec.overlay_x - pad) * sx).round() as i32;
        let crop_y = ((spec.overlay_y - pad) * sy).round() as i32;
        let crop_w = ((total_w * sx).round() as u32).clamp(16, 640);
        let crop_h = ((total_h * sy).round() as u32).clamp(16, 640);

        let mut cropped = crop_backdrop_clamped(surface, crop_x, crop_y, crop_w, crop_h);
        let veil: [f32; 3] = if spec.is_dark {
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
        let cw = total_w.round().clamp(32.0, 360.0) as u32;
        let ch = total_h.round().clamp(32.0, 360.0) as u32;
        let mut rgba = vec![0u8; (cw * ch * 4) as usize];
        for y in 0..ch {
            let v = y as f32 / ch.max(1) as f32;
            for x in 0..cw {
                let u = x as f32 / cw.max(1) as f32;
                let c = if spec.is_dark {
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

    let win_spec = WindowGlassSpec {
        width: total_w,
        height: total_h,
        corner_radius: spec.radius,
        shadow_pad: pad,
        is_dark: spec.is_dark,
        settings: menu_settings,
        profile: RealtimeGlassProfile::FloatingPanel,
    };

    if has_live_surface {
        return synthesize_liquid_glass_image(&crop, win_spec);
    }

    let max_logical = total_w.max(total_h);
    let render_scale = (MAX_GLASS_RENDER_DIM as f32 / max_logical).clamp(0.5, 1.0);
    let out_w = ((total_w * render_scale).round() as u32).max(8);
    let out_h = ((total_h * render_scale).round() as u32).max(8);
    let mut bgra = render_glass_bgra_pixels(
        &crop,
        out_w,
        out_h,
        WindowGlassSpec {
            corner_radius: spec.radius * render_scale,
            shadow_pad: pad * render_scale,
            ..win_spec
        },
    );
    let interior_alpha = if spec.is_dark { 0.82f32 } else { 0.78f32 };
    for px in bgra.as_chunks_mut::<4>().0.iter_mut() {
        if px[3] >= 200 {
            px[3] = ((px[3] as f32) * interior_alpha).round().clamp(0.0, 255.0) as u8;
        }
    }
    bgra_to_render_image(out_w, out_h, bgra)
}

/// Synthesizes an Apple Liquid Glass lens droplet for segmented controls, tool tracks, and the
/// MainPanel category strip. Uses real Snell's-law refraction over `strip_rgba` when present
/// (respecting `spec.center_magnify` per D35), or falls back to a sleek translucent behind-text
/// glass capsule on platforms without own-window strip capture.
pub fn synthesize_segmented_lens_droplet(
    strip_rgba: Option<&BackdropRgba>,
    spec: LensSpec,
) -> Option<Arc<RenderImage>> {
    if spec.settings.engine == GlassEngine::Solid || spec.lens_w <= 4.0 || spec.lens_h <= 4.0 {
        return None;
    }

    let cfg = spec.settings.clamped();
    let refract_frac = cfg.refraction as f32 / 100.0;
    let refract_strength = 0.65 + refract_frac * 0.65;
    let dispersion_strength = 0.50 + (cfg.dispersion as f32 / 100.0) * 0.90;
    let dome_mag = if spec.center_magnify {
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
            && spec.track_w.is_finite()
            && spec.track_h.is_finite()
            && spec.track_w > 1.0
            && spec.track_h > 1.0
        {
            let scale_x = sw as f32 / spec.track_w;
            let scale_y = sh as f32 / spec.track_h;
            let data = strip.rgba.as_slice();
            return render_snell_lens_image(
                SnellParams {
                    center_x: spec.center_x,
                    center_y: spec.center_y,
                    lens_w: spec.lens_w,
                    lens_h: spec.lens_h,
                    is_dark: spec.is_dark,
                    engine: cfg.engine,
                    refract_strength,
                    dispersion_strength,
                    dome_mag,
                },
                |lx, ly| sample_bilinear_u8::<4>(data, sw, sh, lx * scale_x, ly * scale_y, 1.0),
            );
        }
    }

    render_liquid_glass_capsule_image(
        spec,
        cfg.engine,
        0.55 + refract_frac * 0.55,
        0.35 + (cfg.dispersion as f32 / 100.0) * 0.70,
    )
}

/// Synthesizes a Snell's-law convex Liquid Glass lens droplet over a toggle switch track.
pub fn synthesize_switch_lens_droplet(live_t: f32, spec: LensSpec) -> Option<Arc<RenderImage>> {
    if spec.settings.engine == GlassEngine::Solid
        || spec.track_w <= 4.0
        || spec.track_h <= 4.0
        || spec.lens_w <= 4.0
        || spec.lens_h <= 4.0
    {
        return None;
    }

    let cfg = spec.settings.clamped();
    let refract_strength = (0.75 + (cfg.refraction as f32 / 100.0) * 0.55) * 1.12;
    let dispersion_strength = 0.55 + (cfg.dispersion as f32 / 100.0) * 0.85;
    let dome_mag = if spec.center_magnify { 0.88 } else { 1.0 };

    let half_rest = (spec.track_h * 0.5).min(spec.track_w * 0.35);
    let c_min = (3.0 + half_rest).min(spec.track_w * 0.5);
    let c_max = (spec.track_w - 3.0 - half_rest).max(spec.track_w * 0.5);
    let t_clamped = live_t.clamp(-0.12, 1.12);
    let center_x = c_min + t_clamped * (c_max - c_min);
    let center_y = spec.track_h * 0.5;
    let visual_on = live_t >= 0.5;

    let card_col = if spec.is_dark {
        [35.0, 40.0, 52.0]
    } else {
        [244.0, 247.0, 252.0]
    };
    let track_col = if visual_on {
        if spec.is_dark {
            [59.0, 130.0, 246.0]
        } else {
            [37.0, 99.0, 235.0]
        }
    } else if spec.is_dark {
        [72.0, 80.0, 92.0]
    } else {
        [203.0, 213.0, 225.0]
    };
    let track_cx = spec.track_w * 0.5;
    let track_cy = spec.track_h * 0.5;
    let track_r = spec.track_h * 0.5;
    let glyph_inset = (spec.track_h * 0.464).min(spec.track_w * 0.30);

    render_snell_lens_image(
        SnellParams {
            center_x,
            center_y,
            lens_w: spec.lens_w,
            lens_h: spec.lens_h,
            is_dark: spec.is_dark,
            engine: cfg.engine,
            refract_strength,
            dispersion_strength,
            dome_mag,
        },
        |lx, ly| {
            let sd_track = sd_round_box(lx - track_cx, ly - track_cy, track_cx, track_cy, track_r);
            let track_cov = smoothstep(0.55, -0.55, sd_track);
            let mut col = lerp3(card_col, track_col, track_cov);

            if track_cov > 0.01 {
                let inner_d = (-sd_track).max(0.0);
                if inner_d < 3.0 && ly < track_cy {
                    let shade = (1.0 - inner_d / 3.0) * 0.14 * track_cov;
                    col[0] *= 1.0 - shade;
                    col[1] *= 1.0 - shade;
                    col[2] *= 1.0 - shade;
                }

                if visual_on {
                    let gx = glyph_inset;
                    let half_bar = (spec.track_h * 0.16).clamp(3.0, 5.5);
                    let dy_c = (ly - track_cy).clamp(-half_bar, half_bar);
                    let dist = ((lx - gx).powi(2) + (ly - (track_cy + dy_c)).powi(2)).sqrt() - 0.95;
                    let g_cov = smoothstep(0.55, -0.55, dist) * track_cov * 0.72;
                    col = lerp3(col, [255.0, 255.0, 255.0], g_cov);
                } else {
                    let gx = spec.track_w - glyph_inset;
                    let ring_r = (spec.track_h * 0.15).clamp(3.2, 4.8);
                    let dist = (((lx - gx).powi(2) + (ly - track_cy).powi(2)).sqrt() - ring_r)
                        .abs()
                        - 0.90;
                    let g_cov = smoothstep(0.55, -0.55, dist)
                        * track_cov
                        * if spec.is_dark { 0.42 } else { 0.32 };
                    let g_col = if spec.is_dark {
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

/// Synthesizes a Snell's-law Liquid Glass water droplet over a `6px` rounded slider bar + vibrant
/// blue fill up to `ratio`.
/// - When `backdrop_strip` is `Some`, reconstructs the clean bar-free frosted dock surface around
///   the groove (`D35`) so dragging left never ghosts the initial Frame-2 blue fill bar.
/// - Respects `spec.center_magnify` (`false` locks `dome_mag = 1.0` for `1.00×` Capture sliders).
pub fn synthesize_slider_lens_droplet(
    ratio: f32,
    spec: LensSpec,
    backdrop_strip: Option<SliderBackdropStrip<'_>>,
) -> Option<Arc<RenderImage>> {
    if spec.settings.engine == GlassEngine::Solid
        || spec.track_w <= 4.0
        || spec.track_h <= 4.0
        || spec.lens_w <= 4.0
        || spec.lens_h <= 4.0
    {
        return None;
    }

    let cfg = spec.settings.clamped();
    let refract_strength = (0.75 + (cfg.refraction as f32 / 100.0) * 0.55) * 1.18;
    let dispersion_strength = 0.55 + (cfg.dispersion as f32 / 100.0) * 0.85;
    let dome_mag = if spec.center_magnify { 0.88 } else { 1.0 };

    let ratio_c = ratio.clamp(0.0, 1.0);
    let center_x = spec.track_w * ratio_c;
    let center_y = spec.track_h * 0.5;

    let card_col = if spec.is_dark {
        [35.0, 40.0, 52.0]
    } else {
        [244.0, 247.0, 252.0]
    };
    let bar_bg_col = if spec.is_dark {
        [51.0, 65.0, 85.0]
    } else {
        [215.0, 223.0, 233.0]
    };
    let bar_half_h = 3.0f32;
    let fill_w = if ratio_c > 0.001 {
        (spec.track_w * ratio_c).clamp(4.0, spec.track_w)
    } else {
        0.0
    };

    let valid_strip = backdrop_strip.and_then(|bs| {
        let sw = bs.strip.width as usize;
        let sh = bs.strip.height as usize;
        let min_bytes = sw.checked_mul(sh)?.checked_mul(4)?;
        (sw >= 2
            && sh >= 2
            && bs.strip.rgba.len() >= min_bytes
            && bs.strip_w.is_finite()
            && bs.strip_h.is_finite()
            && bs.strip_w > 1.0
            && bs.strip_h > 1.0)
            .then_some((
                bs.strip.rgba.as_slice(),
                sw,
                sh,
                sw as f32 / bs.strip_w,
                sh as f32 / bs.strip_h,
                bs.pad_l,
                bs.pad_t,
            ))
    });

    render_snell_lens_image(
        SnellParams {
            center_x,
            center_y,
            lens_w: spec.lens_w,
            lens_h: spec.lens_h,
            is_dark: spec.is_dark,
            engine: cfg.engine,
            refract_strength,
            dispersion_strength,
            dome_mag,
        },
        |lx, ly| {
            let sd_bg = sd_round_box(
                lx - spec.track_w * 0.5,
                ly - center_y,
                spec.track_w * 0.5,
                bar_half_h,
                bar_half_h,
            );
            let bg_cov = smoothstep(0.50, -0.50, sd_bg);
            let bg_sample = if let Some((data, sw, sh, sx, sy, pad_l, pad_t)) = valid_strip {
                let dy = ly - center_y;
                let band = bar_half_h + 1.5;
                if dy.abs() < band {
                    let clean_off = bar_half_h + 3.5;
                    let top_s = sample_bilinear_u8::<4>(
                        data,
                        sw,
                        sh,
                        (lx + pad_l) * sx,
                        (center_y - clean_off + pad_t) * sy,
                        1.0,
                    );
                    let bot_s = sample_bilinear_u8::<4>(
                        data,
                        sw,
                        sh,
                        (lx + pad_l) * sx,
                        (center_y + clean_off + pad_t) * sy,
                        1.0,
                    );
                    let vt = ((dy + clean_off) / (clean_off * 2.0)).clamp(0.0, 1.0);
                    lerp3(top_s, bot_s, vt)
                } else {
                    sample_bilinear_u8::<4>(data, sw, sh, (lx + pad_l) * sx, (ly + pad_t) * sy, 1.0)
                }
            } else {
                card_col
            };
            let groove_col = if valid_strip.is_some() {
                if spec.is_dark {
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
                    let gx = (lx / spec.track_w.max(1.0)).clamp(0.0, 1.0);
                    let fill_col = if spec.is_dark {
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

struct SnellParams {
    center_x: f32,
    center_y: f32,
    lens_w: f32,
    lens_h: f32,
    is_dark: bool,
    engine: GlassEngine,
    refract_strength: f32,
    dispersion_strength: f32,
    dome_mag: f32,
}

struct LensPixelSample {
    px: f32,
    py: f32,
    v: f32,
    aa: f32,
    d: f32,
    nx: f32,
    ny: f32,
}

struct LensCanvasParams {
    lens_w: f32,
    lens_h: f32,
    is_dark: bool,
    shadow_y_offset: f32,
    shadow_alpha: f32,
    grad_eps: f32,
}

fn render_lens_canvas<F>(p: LensCanvasParams, shade_pixel: F) -> Option<Arc<RenderImage>>
where
    F: Fn(LensPixelSample, f32) -> [u8; 4],
{
    let s = LENS_RENDER_SCALE;
    let total_w = ((p.lens_w + LENS_SHADOW_PAD * 2.0) * s)
        .round()
        .clamp(24.0, 560.0) as usize;
    let total_h = ((p.lens_h + LENS_SHADOW_PAD * 2.0) * s)
        .round()
        .clamp(24.0, 200.0) as usize;

    let cx = total_w as f32 * 0.5;
    let cy = total_h as f32 * 0.5;
    let bx = (p.lens_w * 0.5 * s).max(4.0);
    let by = (p.lens_h * 0.5 * s).max(4.0);
    let r = bx.min(by);
    let max_sh = LENS_SHADOW_PAD * 1.15 * s;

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
                let sh_sd = sd_round_box(
                    px,
                    py - p.shadow_y_offset * s,
                    bx * 0.96,
                    by * 0.92,
                    r * 0.92,
                );
                if sh_sd > 0.0 && sh_sd < max_sh {
                    let t = 1.0 - sh_sd / max_sh;
                    let a = t * t * p.shadow_alpha;
                    out_bgra[idx] = if p.is_dark { 4 } else { 34 };
                    out_bgra[idx + 1] = if p.is_dark { 6 } else { 20 };
                    out_bgra[idx + 2] = if p.is_dark { 10 } else { 14 };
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
            let (nx, ny) = sdf_gradient(px, py, bx, by, r, p.grad_eps);
            let bgra = shade_pixel(
                LensPixelSample {
                    px,
                    py,
                    v,
                    aa,
                    d,
                    nx,
                    ny,
                },
                by,
            );
            out_bgra[idx..idx + 4].copy_from_slice(&bgra);
        }
    }

    bgra_to_render_image(total_w as u32, total_h as u32, out_bgra)
}

fn render_snell_lens_image<F>(p: SnellParams, sample_rgb_255: F) -> Option<Arc<RenderImage>>
where
    F: Fn(f32, f32) -> [f32; 3],
{
    let s = LENS_RENDER_SCALE;
    let inv_s = 1.0 / s;
    let use_apple = p.engine == GlassEngine::AppleMeniscus;
    let dome_mag = p.dome_mag.clamp(0.84, 1.0);
    let shadow_alpha = if p.is_dark { 0.52 } else { 0.24 };

    render_lens_canvas(
        LensCanvasParams {
            lens_w: p.lens_w,
            lens_h: p.lens_h,
            is_dark: p.is_dark,
            shadow_y_offset: 3.2,
            shadow_alpha,
            grad_eps: 0.8,
        },
        |pxs, by| {
            let bevel = (by * 0.88).min(12.5 * s).max(3.0);
            let edge_t = (pxs.d / bevel).clamp(0.0, 1.0);
            let inv_t = 1.0 - edge_t;
            let meniscus = inv_t * inv_t;

            let bend_logical = if use_apple {
                let sphere = 1.0 - ((2.0 - edge_t) * edge_t).max(0.0).sqrt();
                sphere * 10.5 * p.refract_strength
            } else {
                inv_t.powf(1.55) * 9.5 * p.refract_strength
            };

            let base_lx = p.center_x + pxs.px * inv_s * dome_mag - pxs.nx * bend_logical;
            let base_ly = p.center_y + pxs.py * inv_s * dome_mag - pxs.ny * bend_logical;

            let disp_logical = meniscus * 2.1 * p.dispersion_strength;
            let rr_s = sample_rgb_255(
                base_lx - pxs.nx * disp_logical,
                base_ly - pxs.ny * disp_logical,
            )[0];
            let gg_s = sample_rgb_255(base_lx, base_ly)[1];
            let bb_s = sample_rgb_255(
                base_lx + pxs.nx * disp_logical,
                base_ly + pxs.ny * disp_logical,
            )[2];

            let (mut rr, mut gg, mut bb) = if p.is_dark {
                (rr_s * 1.12 + 10.0, gg_s * 1.14 + 12.0, bb_s * 1.18 + 16.0)
            } else {
                (rr_s * 1.04 + 6.0, gg_s * 1.05 + 7.0, bb_s * 1.06 + 9.0)
            };

            let top_spec = (-pxs.nx * 0.28 - pxs.ny * 0.96).max(0.0).powf(2.2);
            let bot_caustic = (pxs.nx * 0.22 + pxs.ny * 0.97).max(0.0).powi(2);
            let rim_narrow = if pxs.d < 2.4 * s {
                1.0 - pxs.d / (2.4 * s)
            } else {
                0.0
            };

            let rim_shade =
                meniscus * if p.is_dark { 0.14 } else { 0.09 } * (pxs.ny * 0.5 + 0.5).max(0.0);
            rr *= 1.0 - rim_shade;
            gg *= 1.0 - rim_shade;
            bb *= 1.0 - rim_shade * 0.7;

            let spec_add = top_spec * (meniscus * 165.0 + rim_narrow * 175.0)
                + bot_caustic * (meniscus * 78.0 + rim_narrow * 95.0)
                + rim_narrow * if p.is_dark { 55.0 } else { 95.0 };
            rr += spec_add;
            gg += spec_add * 1.02;
            bb += spec_add * 1.08;

            let side_rim = pxs.nx.abs() * meniscus * p.dispersion_strength;
            rr += side_rim * if pxs.nx > 0.0 { 18.0 } else { -6.0 };
            bb += side_rim * if pxs.nx < 0.0 { 22.0 } else { -4.0 };

            [
                bb.clamp(0.0, 255.0).round() as u8,
                gg.clamp(0.0, 255.0).round() as u8,
                rr.clamp(0.0, 255.0).round() as u8,
                (pxs.aa * 255.0).round().clamp(0.0, 255.0) as u8,
            ]
        },
    )
}

fn render_liquid_glass_capsule_image(
    spec: LensSpec,
    engine: GlassEngine,
    refract_strength: f32,
    dispersion_strength: f32,
) -> Option<Arc<RenderImage>> {
    let s = LENS_RENDER_SCALE;
    let use_apple = engine == GlassEngine::AppleMeniscus;
    let shadow_alpha = if spec.is_dark { 0.46 } else { 0.19 };
    let accent = spec.accent_rgb.map(|c| {
        [
            c[0] as f32 / 255.0,
            c[1] as f32 / 255.0,
            c[2] as f32 / 255.0,
        ]
    });

    render_lens_canvas(
        LensCanvasParams {
            lens_w: spec.lens_w,
            lens_h: spec.lens_h,
            is_dark: spec.is_dark,
            shadow_y_offset: 2.8,
            shadow_alpha,
            grad_eps: 0.7,
        },
        |pxs, by| {
            let bevel = (by * 0.72).min(10.0 * s).max(3.0);
            let edge_t = (pxs.d / bevel).clamp(0.0, 1.0);
            let inv_t = 1.0 - edge_t;
            let meniscus = if use_apple {
                1.0 - ((2.0 - edge_t) * edge_t).max(0.0).sqrt()
            } else {
                inv_t * inv_t
            };

            let top_spec = (-pxs.nx * 0.28 - pxs.ny * 0.96).max(0.0).powf(2.8);
            let bot_caustic = (pxs.nx * 0.18 + pxs.ny * 0.98).max(0.0).powi(2);
            let hairline = if pxs.d < 1.35 * s {
                1.0 - pxs.d / (1.35 * s)
            } else {
                0.0
            };
            let inner_dip = (-((edge_t - 0.34) / 0.22).powi(2)).exp();

            let mut base = if spec.is_dark {
                let top_c = [0.44, 0.50, 0.62];
                let mid_c = [0.18, 0.22, 0.31];
                let bot_c = [0.26, 0.32, 0.44];
                if pxs.v < 0.52 {
                    lerp3(top_c, mid_c, pxs.v / 0.52)
                } else {
                    lerp3(mid_c, bot_c, (pxs.v - 0.52) / 0.48)
                }
            } else {
                let top_c = [0.99, 0.995, 1.0];
                let mid_c = [0.955, 0.97, 0.995];
                let bot_c = [0.90, 0.935, 0.98];
                if pxs.v < 0.55 {
                    lerp3(top_c, mid_c, pxs.v / 0.55)
                } else {
                    lerp3(mid_c, bot_c, (pxs.v - 0.55) / 0.45)
                }
            };

            if let Some(acc) = accent {
                let tint_w = if spec.is_dark {
                    0.12 + bot_caustic * 0.18 + meniscus * 0.08
                } else {
                    0.06 + bot_caustic * 0.12
                };
                base = lerp3(base, acc, tint_w.clamp(0.0, 0.30));
            }

            let dip_mul = 1.0 - inner_dip * if spec.is_dark { 0.14 } else { 0.045 };
            let sheen = top_spec
                * (meniscus * 0.24 + hairline * if spec.is_dark { 0.36 } else { 0.18 })
                + bot_caustic * (meniscus * 0.16 + hairline * 0.14)
                + hairline * if spec.is_dark { 0.16 } else { 0.10 };
            let side_prism =
                pxs.nx * meniscus * dispersion_strength * if spec.is_dark { 0.14 } else { 0.08 };

            let rr = (base[0] * dip_mul + sheen + side_prism).clamp(0.0, 1.0);
            let gg = (base[1] * dip_mul + sheen * 1.01).clamp(0.0, 1.0);
            let bb = (base[2] * dip_mul + sheen * 1.05 - side_prism * 0.85).clamp(0.0, 1.0);

            let base_a = if spec.is_dark {
                0.38 + (1.0 - pxs.v) * 0.06 + meniscus * (0.12 + 0.08 * refract_strength)
            } else {
                0.80 + meniscus * 0.10
            };
            let rim_a =
                hairline * if spec.is_dark { 0.20 } else { 0.08 } + top_spec * hairline * 0.14;
            let alpha =
                (base_a + rim_a).clamp(0.0, if spec.is_dark { 0.72 } else { 0.96 }) * pxs.aa;

            [
                (bb * 255.0).round() as u8,
                (gg * 255.0).round() as u8,
                (rr * 255.0).round() as u8,
                (alpha * 255.0).round().clamp(0.0, 255.0) as u8,
            ]
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popover_glass_refracts_live_panel_surface_directly_beneath_overlay() {
        let w = 480u32;
        let h = 440u32;
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) as usize) * 4;
                let under_overlay = (220..460).contains(&x) && (40..280).contains(&y);
                if under_overlay {
                    rgba[idx] = 20;
                    rgba[idx + 1] = 230;
                    rgba[idx + 2] = 60;
                } else {
                    rgba[idx] = 230;
                    rgba[idx + 1] = 20;
                    rgba[idx + 2] = 20;
                }
                rgba[idx + 3] = 255;
            }
        }
        let panel_surface = BackdropRgba {
            width: w,
            height: h,
            rgba,
        };
        let img = synthesize_popover_glass_image(
            Some(&panel_surface),
            PopoverGlassSpec {
                panel_w: 480.0,
                panel_h: 440.0,
                overlay_x: 220.0,
                overlay_y: 40.0,
                overlay_w: 240.0,
                overlay_h: 240.0,
                radius: 16.0,
                is_dark: false,
                settings: GlassSettings::default(),
            },
        )
        .expect("popover glass should synthesize");
        let sz = img.size(0);
        let bytes = img.as_bytes(0).expect("render image bytes");
        let cx = sz.width.0 as usize / 2;
        let cy = sz.height.0 as usize / 2;
        let idx = (cy * sz.width.0 as usize + cx) * 4;
        assert!(bytes[idx + 1] > bytes[idx + 2].saturating_add(40));
    }

    #[test]
    fn segmented_snell_droplet_supports_both_magnified_and_1x_non_magnifying_modes() {
        let w = 160u32;
        let h = 48u32;
        let mut stripe_rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) as usize) * 4;
                if x < 58 {
                    stripe_rgba[idx] = 220;
                    stripe_rgba[idx + 1] = 40;
                    stripe_rgba[idx + 2] = 60;
                } else if x == 89 || x == 90 {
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
        let base_spec = LensSpec {
            track_w: 160.0,
            track_h: 48.0,
            center_x: 80.0,
            center_y: 24.0,
            lens_w: 68.0,
            lens_h: 34.0,
            is_dark: false,
            accent_rgb: None,
            settings: high_cfg,
            center_magnify: false,
        };
        let snell_1x_high = synthesize_segmented_lens_droplet(Some(&stripe_strip), base_spec)
            .expect("1x Snell high lens");
        let snell_1x_flat = synthesize_segmented_lens_droplet(
            Some(&stripe_strip),
            LensSpec {
                settings: flat_cfg,
                ..base_spec
            },
        )
        .expect("1x Snell flat lens");
        let sz = snell_1x_high.size(0);
        let b_1x_high = snell_1x_high.as_bytes(0).expect("1x high bytes");
        let b_1x_flat = snell_1x_flat.as_bytes(0).expect("1x flat bytes");
        let core_x = sz.width.0 as usize / 2 + 19;
        let core_idx = ((sz.height.0 as usize / 2) * sz.width.0 as usize + core_x) * 4;
        assert!(
            b_1x_high[core_idx + 1] > b_1x_high[core_idx].saturating_add(40),
            "center_magnify=false must preserve exact 1.00x center coordinates"
        );
        let rim_x = (LENS_SHADOW_PAD * 2.0) as usize + 22;
        let rim_idx = ((sz.height.0 as usize / 2) * sz.width.0 as usize + rim_x) * 4;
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
                Some(&stripe_strip),
                LensSpec {
                    settings: solid,
                    ..base_spec
                },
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
                let spec = LensSpec {
                    track_w: 52.0,
                    track_h: 28.0,
                    center_x: 26.0,
                    center_y: 14.0,
                    lens_w: 36.0,
                    lens_h: 26.0,
                    is_dark,
                    accent_rgb: None,
                    settings: cfg,
                    center_magnify: true,
                };
                let on_img = synthesize_switch_lens_droplet(1.0, spec).expect("switch ON droplet");
                let off_img =
                    synthesize_switch_lens_droplet(0.0, spec).expect("switch OFF droplet");
                let on_sz = on_img.size(0);
                let on_b = on_img.as_bytes(0).expect("on bytes");
                let off_b = off_img.as_bytes(0).expect("off bytes");
                let c_idx = ((on_sz.height.0 as usize / 2) * on_sz.width.0 as usize
                    + (on_sz.width.0 as usize / 2))
                    * 4;
                assert_eq!(on_b[c_idx + 3], 255);
                assert_eq!(off_b[c_idx + 3], 255);
                assert!(on_b[c_idx] > on_b[c_idx + 2].saturating_add(45));
                assert!((off_b[c_idx] as i32 - off_b[c_idx + 2] as i32).abs() < 50);
            }
        }
    }

    #[test]
    fn slider_lens_droplet_refracts_blue_fill_and_reconstructs_clean_dock_groove() {
        let sw = 120u32;
        let sh = 40u32;
        let mut s_rgba = vec![0u8; (sw * sh * 4) as usize];
        for y in 0..sh {
            for x in 0..sw {
                let idx = ((y * sw + x) as usize) * 4;
                if (17..=23).contains(&y) {
                    s_rgba[idx] = 37;
                    s_rgba[idx + 1] = 99;
                    s_rgba[idx + 2] = 235;
                } else {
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
        let cap_slider = synthesize_slider_lens_droplet(
            0.35,
            LensSpec {
                track_w: 104.0,
                track_h: 24.0,
                center_x: 0.0,
                center_y: 12.0,
                lens_w: 36.0,
                lens_h: 24.0,
                is_dark: false,
                accent_rgb: None,
                settings: GlassSettings::default(),
                center_magnify: false,
            },
            Some(SliderBackdropStrip {
                strip: &dock_strip,
                strip_w: 120.0,
                strip_h: 40.0,
                pad_l: 8.0,
                pad_t: 8.0,
            }),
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
        assert!(left_blue_delta > right_blue_delta + 50);
    }
}
