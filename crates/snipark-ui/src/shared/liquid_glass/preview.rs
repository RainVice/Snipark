use std::sync::Arc;

use gpui::RenderImage;
use snipark_domain::{GlassEngine, GlassSettings};
use snipark_platform::BackdropRgba;

use super::math::{backdrop_to_render_image, crop_backdrop_clamped, lerp3, smoothstep};
use super::window::{RealtimeGlassProfile, WindowGlassSpec, synthesize_liquid_glass_image};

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
        WindowGlassSpec {
            width: PREVIEW_PANEL_W + pad * 2.0,
            height: PREVIEW_PANEL_H + pad * 2.0,
            corner_radius: 16.0,
            shadow_pad: pad,
            is_dark,
            settings: *settings,
            profile: RealtimeGlassProfile::FloatingPanel,
        },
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
        WindowGlassSpec {
            width: PREVIEW_BUBBLE_W + pad * 2.0,
            height: PREVIEW_BUBBLE_H + pad * 2.0,
            corner_radius: 14.0,
            shadow_pad: pad,
            is_dark,
            settings: *settings,
            profile: RealtimeGlassProfile::FloatingPanel,
        },
    );

    LiveGlassPreviewFrame {
        backdrop_image,
        panel_glass_image,
        bubble_glass_image,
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

                    let wave = (u * 11.5 - v * 5.2 + (u * 6.0).sin() * 0.45).sin();
                    let band = smoothstep(0.72, 0.96, wave);
                    c = lerp3(c, [1.0, 0.98, 0.92], band * 0.46);
                    c
                }
                PreviewBackdropPreset::DarkCode => {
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
                                    0 => [0.46, 0.68, 1.0],
                                    1 => [0.44, 0.88, 0.65],
                                    2 => [0.96, 0.72, 0.38],
                                    3 => [0.80, 0.58, 0.98],
                                    _ => [0.76, 0.82, 0.92],
                                };
                            }
                        }
                    }
                    c
                }
                PreviewBackdropPreset::BrightDoc => {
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
}
