use std::sync::Arc;

use gpui::RenderImage;
use snipark_domain::{GlassEngine, GlassSettings, Rect};
use snipark_platform::BackdropRgba;

use super::math::{
    apply_popover_ycc, bgra_to_render_image, boost_saturation, downsample_rgb, lerp3,
    measure_average_luminance, resample_rgba_to_rgb_f32, sample_bilinear_rgb, sd_round_box,
    sdf_gradient, separable_box_blur_rgb, smoothstep,
};

/// Parameters describing an in-RAM floating Liquid Glass dock, pill, or dropdown surface.
#[derive(Debug, Clone, Copy)]
pub struct DockGlassSpec {
    pub logical_width: f32,
    pub logical_height: f32,
    pub corner_radius: f32,
    pub shadow_pad: f32,
    pub is_dark: bool,
    pub settings: GlassSettings,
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
/// exact same refined frosted Liquid Glass material as the Settings window (full-core 3-pass
/// Gaussian frost, delicate 3–7px rim sheen bounded by `min_dim` with zero magnifying-lens
/// `max_dim` stretch, adaptive YCC + silk veil, directional Fresnel top-left specular rim, and
/// smoothly attached drop shadow). Returns `(RenderImage, average_luminance)` with zero OS IPC.
pub fn synthesize_dock_glass_surface(
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    region_px: Rect,
    spec: DockGlassSpec,
) -> Option<(Arc<RenderImage>, f32)> {
    if spec.settings.engine == GlassEngine::Solid {
        return None;
    }
    let backdrop = extract_backdrop_from_rgba_clamped(src_rgba, src_w, src_h, region_px, 320)?;
    let luma = measure_average_luminance(&backdrop);
    let total_w = (spec.logical_width + spec.shadow_pad * 2.0).max(8.0);
    let total_h = (spec.logical_height + spec.shadow_pad * 2.0).max(8.0);
    let max_dim = 420.0f32;
    let scale = (max_dim / total_w.max(total_h)).clamp(0.5, 2.0);
    let out_w = (total_w * scale).round().clamp(16.0, 460.0) as u32;
    let out_h = (total_h * scale).round().clamp(16.0, 460.0) as u32;
    let sx = out_w as f32 / total_w;
    let sy = out_h as f32 / total_h;
    let s_avg = (sx + sy) * 0.5;
    let bgra = render_frosted_dock_glass_bgra(
        &backdrop,
        DockRenderParams {
            out_w,
            out_h,
            radius_px: spec.corner_radius * s_avg,
            pad_px: spec.shadow_pad * s_avg,
            is_dark: spec.is_dark,
            settings: spec.settings.clamped(),
        },
    );
    let img = bgra_to_render_image(out_w, out_h, bgra)?;
    Some((img, luma))
}

struct DockRenderParams {
    out_w: u32,
    out_h: u32,
    radius_px: f32,
    pad_px: f32,
    is_dark: bool,
    settings: GlassSettings,
}

fn render_frosted_dock_glass_bgra(backdrop: &BackdropRgba, p: DockRenderParams) -> Vec<u8> {
    let ow = p.out_w as usize;
    let oh = p.out_h as usize;

    let src_rgb = resample_rgba_to_rgb_f32(backdrop, ow, oh);
    let core_strength = (p.settings.core_legibility as f32 / 100.0).max(0.42);
    let blur_w = (ow / 2).max(8);
    let blur_h = (oh / 2).max(8);
    let mut frosted = downsample_rgb(&src_rgb, ow, oh, blur_w, blur_h);
    let blur_r = (3.0 + core_strength * 4.0).round() as usize;
    separable_box_blur_rgb(&mut frosted, blur_w, blur_h, blur_r);
    separable_box_blur_rgb(&mut frosted, blur_w, blur_h, blur_r);
    separable_box_blur_rgb(&mut frosted, blur_w, blur_h, (blur_r / 2).max(2));

    let card_w = (p.out_w as f32 - 2.0 * p.pad_px).max(4.0);
    let card_h = (p.out_h as f32 - 2.0 * p.pad_px).max(4.0);
    let half_w = card_w * 0.5;
    let half_h = card_h * 0.5;
    let center_x = p.out_w as f32 * 0.5;
    let center_y = p.out_h as f32 * 0.5;
    let radius = p.radius_px.min(half_w.min(half_h) - 1.0).max(2.0);
    let min_dim = card_w.min(card_h);

    // Strictly bounded delicate optical rim (NEVER spans half a thin 44px bar and NEVER uses max_dim!)
    let bevel_px = (min_dim * 0.16).clamp(3.5, 7.5);
    let refract_frac = p.settings.refraction as f32 / 100.0;
    let aberration = p.settings.dispersion as f32 / 100.0;
    let rim_shift_max = (min_dim * 0.055 * (0.4 + 0.6 * refract_frac)).clamp(0.8, 3.2);

    let mut out_bgra = vec![0u8; ow * oh * 4];
    let shadow_strength = if p.is_dark { 0.42 } else { 0.22 };
    let shadow_y_off = (p.pad_px * 0.30).min(4.0);
    let bw_scale = blur_w as f32 / p.out_w as f32;
    let bh_scale = blur_h as f32 / p.out_h as f32;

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

            let in_shape = 1.0 - smoothstep(-0.75, 0.75, dmask);
            let inside_dist = (-dmask).max(0.0);

            let frosted_raw =
                sample_bilinear_rgb(&frosted, blur_w, blur_h, fx * bw_scale, fy * bh_scale);
            let frosted_sat = boost_saturation(frosted_raw, if p.is_dark { 1.46 } else { 1.38 });
            let diag =
                ((fx / p.out_w as f32) * 0.45 + (fy / p.out_h as f32) * 0.55).clamp(0.0, 1.0);
            let readable_core = if p.is_dark {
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
                let (gx, gy) = sdf_gradient(px, py, half_w, half_h, radius, 1.0);
                let edge = 1.0 - smoothstep(0.0, bevel_px, inside_dist);
                let shift = edge * edge * rim_shift_max;
                let rim_frost = sample_bilinear_rgb(
                    &frosted,
                    blur_w,
                    blur_h,
                    (fx + gx * shift) * bw_scale,
                    (fy + gy * shift) * bh_scale,
                );
                let rim_sat = boost_saturation(rim_frost, if p.is_dark { 1.38 } else { 1.32 });
                let rim_col = if p.is_dark {
                    lerp3(apply_popover_ycc(rim_sat, 0.44, true), readable_core, 0.36)
                } else {
                    lerp3(apply_popover_ycc(rim_sat, 0.42, false), readable_core, 0.34)
                };
                let mut blended = lerp3(rim_col, readable_core, core_mask);

                let rim_band = 1.0 - smoothstep(0.0, 2.8, inside_dist);
                if rim_band > 0.005 {
                    let top_left = (-gx * 0.52 - gy * 0.85).max(0.0);
                    let bot_right = (gx * 0.48 + gy * 0.88).max(0.0);
                    let fresnel = rim_band
                        * (top_left * top_left * if p.is_dark { 0.24 } else { 0.30 }
                            + bot_right * bot_right * if p.is_dark { 0.09 } else { 0.11 }
                            + if p.is_dark { 0.055 } else { 0.045 });
                    let prism = gx * rim_band * aberration * if p.is_dark { 0.038 } else { 0.024 };
                    blended[0] = (blended[0] + fresnel + prism).clamp(0.0, 1.0);
                    blended[1] = (blended[1] + fresnel * 1.02).clamp(0.0, 1.0);
                    blended[2] = (blended[2] + fresnel * 1.08 - prism).clamp(0.0, 1.0);
                }
                blended
            };

            let bevel_f = 1.0 - (inside_dist / bevel_px).clamp(0.0, 1.0);
            let bf4 = bevel_f * bevel_f * bevel_f * bevel_f;
            let depth_dim = 1.0 - bf4 * if p.is_dark { 0.045 } else { 0.02 };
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
/// Every pixel strictly inside the rounded selection (`sd <= 0.0`) has `alpha == 0`, guaranteeing
/// zero shadow ever leaks inside the screenshot area while matching `snipark_capture::apply_export_style`
/// 1:1 on the exterior. Returns `(image, pad_x, pad_top, pad_bottom)` in logical DIPs.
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

    let bgra = render_exterior_selection_shadow_bgra(ExteriorShadowSpec {
        out_w,
        out_h,
        sel_w: sel_w * scale,
        sel_h: sel_h * scale,
        corner_radius: corner_radius * scale,
        pad_x: pad_x * scale,
        pad_top: pad_top * scale,
        blur: blur * scale,
    });
    let img = bgra_to_render_image(out_w, out_h, bgra)?;
    Some((img, pad_x, pad_top, pad_bottom))
}

struct ExteriorShadowSpec {
    out_w: u32,
    out_h: u32,
    sel_w: f32,
    sel_h: f32,
    corner_radius: f32,
    pad_x: f32,
    pad_top: f32,
    blur: f32,
}

fn render_exterior_selection_shadow_bgra(s: ExteriorShadowSpec) -> Vec<u8> {
    let ow = s.out_w as usize;
    let oh = s.out_h as usize;
    let mut out_bgra = vec![0u8; ow * oh * 4];

    let half_w = (s.sel_w * 0.5).max(1.0);
    let half_h = (s.sel_h * 0.5).max(1.0);
    let radius = s.corner_radius.clamp(0.0, half_w.min(half_h));
    let cx = s.pad_x + half_w;
    let cy = s.pad_top + half_h;

    let y_off = s.blur * 0.30;
    let contact_y_off = y_off * 0.25;
    let amb_sigma_sq = (s.blur * 0.56).max(1.2).powi(2) * 2.0;
    let contact_sigma_sq = (s.blur * 0.20).max(0.9).powi(2) * 2.0;
    let pad_max = s.pad_x.max(s.pad_top).max(4.0);

    for y in 0..oh {
        let sy = y as f32 + 0.5 - cy;
        let row_base = y * ow * 4;
        for x in 0..ow {
            let sx = x as f32 + 0.5 - cx;
            let sd_fg = sd_round_box(sx, sy, half_w, half_h, radius);
            if sd_fg <= 0.0 {
                continue;
            }
            let outside_aa = sd_fg.clamp(0.0, 1.0);
            let sd_amb = sd_round_box(sx, sy - y_off, half_w, half_h, radius).max(0.0);
            let amb_a = (-(sd_amb * sd_amb) / amb_sigma_sq).exp() * 0.42;
            let sd_con = sd_round_box(sx, sy - contact_y_off, half_w, half_h, radius).max(0.0);
            let con_a = (-(sd_con * sd_con) / contact_sigma_sq).exp() * 0.22;
            let edge_fade = 1.0 - smoothstep(pad_max * 0.72, pad_max, sd_fg);
            let a = ((amb_a + con_a) * outside_aa * edge_fade).clamp(0.0, 0.58);
            if a <= 0.002 {
                continue;
            }
            let idx = row_base + x * 4;
            out_bgra[idx] = 22;
            out_bgra[idx + 1] = 12;
            out_bgra[idx + 2] = 8;
            out_bgra[idx + 3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    out_bgra
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_dock_glass_surface_clamps_out_of_bounds_edges_and_returns_luminance() {
        let w = 120u32;
        let h = 80u32;
        let rgba = [240u8, 244, 250, 255].repeat((w * h) as usize);
        let settings = GlassSettings::default();
        let (img, luma) = synthesize_dock_glass_surface(
            &rgba,
            w,
            h,
            Rect::new(10.0, 50.0, 100.0, 48.0),
            DockGlassSpec {
                logical_width: 100.0,
                logical_height: 40.0,
                corner_radius: 20.0,
                shadow_pad: 12.0,
                is_dark: false,
                settings,
            },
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
                DockGlassSpec {
                    logical_width: 80.0,
                    logical_height: 40.0,
                    corner_radius: 20.0,
                    shadow_pad: 12.0,
                    is_dark: true,
                    settings: solid,
                },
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
        let bgra = render_exterior_selection_shadow_bgra(ExteriorShadowSpec {
            out_w,
            out_h,
            sel_w,
            sel_h,
            corner_radius: radius,
            pad_x,
            pad_top,
            blur,
        });
        for y in (pad_top as usize + 16)..((pad_top + sel_h) as usize - 16) {
            for x in (pad_x as usize + 16)..((pad_x + sel_w) as usize - 16) {
                let a = bgra[(y * out_w as usize + x) * 4 + 3];
                assert_eq!(a, 0, "selection interior pixel ({x},{y}) must have alpha 0");
            }
        }
        let cx = (pad_x + sel_w * 0.5) as usize;
        let below_y = (pad_top + sel_h) as usize + 4;
        let a_below = bgra[(below_y * out_w as usize + cx) * 4 + 3];
        assert!(
            a_below > 35,
            "exterior drop shadow below selection must be visible (got alpha={a_below})"
        );
        assert_eq!(bgra[3], 0);
        assert!(synthesize_exterior_selection_shadow(320.0, 200.0, 12.0, 22.0).is_some());
    }
}
