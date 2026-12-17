use gpui::{BoxShadow, Hsla, WindowAppearance, px, rgb, rgba};

use snipark_domain::{ContentKind, ThemeMode};

/// Single source of truth for all Snipark colors, spacing, radii, shadows, and dimensions.
/// Matches `doc/03-theme.md` and `DESIGN.md` — no component may hardcode colors or shadow stacks.
#[derive(Debug, Clone, Copy)]
pub struct ThemeTokens {
    pub is_dark: bool,

    // Surfaces (calibrated translucent layers for Win11 Acrylic/Mica & macOS Vibrancy)
    pub panel_bg: Hsla,
    pub elevated_bg: Hsla,
    pub sidebar_bg: Hsla,
    pub card_bg: Hsla,
    pub input_bg: Hsla,
    pub code_bg: Hsla,
    pub row_hover_bg: Hsla,
    pub row_selected_bg: Hsla,
    pub row_selected_border: Hsla,
    pub chip_bg: Hsla,
    pub keycap_bg: Hsla,
    pub keycap_border: Hsla,
    pub toggle_track_off: Hsla,
    pub overlay_scrim: Hsla,
    pub glass_highlight: Hsla,

    // Typography (4-level ink hierarchy)
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_tertiary: Hsla,
    pub text_muted: Hsla,
    pub text_on_accent: Hsla,

    // Accent & Borders
    pub accent: Hsla,
    pub accent_soft: Hsla,
    pub focus_ring: Hsla,
    pub border: Hsla,
    pub divider: Hsla,
    pub image_outline: Hsla,

    // Semantic States
    pub danger: Hsla,
    pub danger_soft: Hsla,
    pub warning: Hsla,
    pub warning_soft: Hsla,
    pub success: Hsla,
    pub success_soft: Hsla,
}

impl ThemeTokens {
    pub fn resolve(mode: ThemeMode, appearance: WindowAppearance) -> Self {
        let dark = match mode {
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
            ThemeMode::System => matches!(
                appearance,
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
        };
        if dark { Self::dark() } else { Self::light() }
    }

    pub fn light() -> Self {
        Self {
            is_dark: false,
            panel_bg: rgba(0xF8FAFDDE).into(),
            elevated_bg: rgba(0xFFFFFFE8).into(),
            sidebar_bg: rgba(0xF3F6FACC).into(),
            card_bg: rgba(0xFFFFFFCC).into(),
            input_bg: rgba(0xEDF1F7BF).into(),
            code_bg: rgba(0xF1F5FACC).into(),
            row_hover_bg: rgba(0x18212F0C).into(),
            row_selected_bg: rgba(0x1854B418).into(),
            row_selected_border: rgba(0x1854B438).into(),
            chip_bg: rgba(0x18212F0F).into(),
            keycap_bg: rgba(0xFFFFFFDC).into(),
            keycap_border: rgba(0x18212F22).into(),
            toggle_track_off: rgba(0x94A3B899).into(),
            overlay_scrim: rgba(0x18212F42).into(),
            glass_highlight: rgba(0xFFFFFFCC).into(),
            text_primary: rgb(0x161E2C).into(),
            text_secondary: rgb(0x475569).into(),
            text_tertiary: rgb(0x64748B).into(),
            text_muted: rgb(0x8D99AB).into(),
            text_on_accent: rgb(0xFFFFFF).into(),
            accent: rgb(0x1854B4).into(),
            accent_soft: rgba(0x1854B416).into(),
            focus_ring: rgba(0x1854B440).into(),
            border: rgba(0x18212F1E).into(),
            divider: rgba(0x18212F11).into(),
            image_outline: rgba(0x00000018).into(),
            danger: rgb(0xB42318).into(),
            danger_soft: rgba(0xFEF2F2E6).into(),
            warning: rgb(0xB45309).into(),
            warning_soft: rgba(0xFFFBEBE6).into(),
            success: rgb(0x047857).into(),
            success_soft: rgba(0xECFDF5E6).into(),
        }
    }

    pub fn dark() -> Self {
        Self {
            is_dark: true,
            panel_bg: rgba(0x181B22DC).into(),
            elevated_bg: rgba(0x20242CE8).into(),
            sidebar_bg: rgba(0x13161CCC).into(),
            card_bg: rgba(0x222630CC).into(),
            input_bg: rgba(0x0E1116B8).into(),
            code_bg: rgba(0x11141ACC).into(),
            row_hover_bg: rgba(0xFFFFFF0D).into(),
            row_selected_bg: rgba(0x60A5FA24).into(),
            row_selected_border: rgba(0x90BCFF46).into(),
            chip_bg: rgba(0xFFFFFF12).into(),
            keycap_bg: rgba(0xFFFFFF14).into(),
            keycap_border: rgba(0xF1F4F81F).into(),
            toggle_track_off: rgba(0x64748B66).into(),
            overlay_scrim: rgba(0x00000068).into(),
            glass_highlight: rgba(0xFFFFFF18).into(),
            text_primary: rgb(0xF1F4F8).into(),
            text_secondary: rgb(0xB3BECC).into(),
            text_tertiary: rgb(0x8896AA).into(),
            text_muted: rgb(0x637083).into(),
            text_on_accent: rgb(0x0F172A).into(),
            accent: rgb(0x90BCFF).into(),
            accent_soft: rgba(0x60A5FA22).into(),
            focus_ring: rgba(0x90BCFF48).into(),
            border: rgba(0xFFFFFF20).into(),
            divider: rgba(0xFFFFFF10).into(),
            image_outline: rgba(0xFFFFFF1A).into(),
            danger: rgb(0xFF9B95).into(),
            danger_soft: rgba(0x3A1F21E0).into(),
            warning: rgb(0xFBBF24).into(),
            warning_soft: rgba(0x332914E0).into(),
            success: rgb(0x34D399).into(),
            success_soft: rgba(0x14332AE0).into(),
        }
    }

    /// Parses a user-selected category hex color (e.g. `#1854B4`), falling back to theme accent.
    pub fn parse_hex_or_accent(&self, hex_str: &str) -> Hsla {
        let cleaned = hex_str.trim().trim_start_matches('#');
        if cleaned.len() == 6
            && let Ok(val) = u32::from_str_radix(cleaned, 16)
        {
            return rgb(val).into();
        }
        self.accent
    }

    /// Deterministic soft tonal tile `(background, foreground, border)` for a source app or content type.
    /// Avoids harsh saturated blocks while preserving instant visual recognition across entries.
    pub fn app_tile_style(&self, app_key: &str, kind: ContentKind) -> (Hsla, Hsla, Hsla) {
        let base_hex = if app_key == "unknown" {
            return (self.chip_bg, self.text_tertiary, self.divider);
        } else {
            match kind {
                ContentKind::Code => {
                    if self.is_dark {
                        0xA78BFA
                    } else {
                        0x6D28D9
                    }
                }
                ContentKind::Link => {
                    if self.is_dark {
                        0x60A5FA
                    } else {
                        0x1854B4
                    }
                }
                ContentKind::Image => {
                    if self.is_dark {
                        0x34D399
                    } else {
                        0x0F766E
                    }
                }
                ContentKind::File => {
                    if self.is_dark {
                        0xFBBF24
                    } else {
                        0xB45309
                    }
                }
                ContentKind::Text => {
                    let palette_light: [u32; 6] =
                        [0x1854B4, 0x0F766E, 0x5B21B6, 0xB45309, 0x9F1239, 0x1D4ED8];
                    let palette_dark: [u32; 6] =
                        [0x60A5FA, 0x2DD4BF, 0xA78BFA, 0xFBBF24, 0xFB7185, 0x93C5FD];
                    let hash = app_key.bytes().fold(0usize, |acc, b| {
                        acc.wrapping_mul(31).wrapping_add(b as usize)
                    });
                    let pal = if self.is_dark {
                        &palette_dark
                    } else {
                        &palette_light
                    };
                    pal[hash % pal.len()]
                }
            }
        };

        let fg: Hsla = rgb(base_hex).into();
        let bg_alpha = if self.is_dark { 0.16 } else { 0.10 };
        let border_alpha = if self.is_dark { 0.24 } else { 0.16 };
        (fg.opacity(bg_alpha), fg, fg.opacity(border_alpha))
    }

    /// Layered elevation shadow for floating menus & popovers (adapts cleanly to Light & Dark).
    pub fn popover_shadow(&self) -> Vec<BoxShadow> {
        if self.is_dark {
            vec![
                BoxShadow::new(px(0.0), px(0.0), rgba(0xFFFFFF12).into()).spread_radius(px(1.0)),
                BoxShadow::new(px(0.0), px(8.0), rgba(0x00000070).into()).blur_radius(px(20.0)),
            ]
        } else {
            vec![
                BoxShadow::new(px(0.0), px(0.0), rgba(0x18212F12).into()).spread_radius(px(1.0)),
                BoxShadow::new(px(0.0), px(4.0), rgba(0x18212F12).into()).blur_radius(px(12.0)),
                BoxShadow::new(px(0.0), px(12.0), rgba(0x18212F0E).into()).blur_radius(px(24.0)),
            ]
        }
    }

    /// Zero-jitter keyboard focus ring shadow (`2px` accent halo, preserves exact layout box).
    pub fn focus_shadow(&self) -> Vec<BoxShadow> {
        vec![BoxShadow::new(px(0.0), px(0.0), self.focus_ring).spread_radius(px(2.0))]
    }

    /// Subtle tactile lift for active segmented-control pills and switch thumbs.
    pub fn control_lift_shadow(&self) -> Vec<BoxShadow> {
        if self.is_dark {
            vec![BoxShadow::new(px(0.0), px(1.0), rgba(0x00000055).into()).blur_radius(px(2.0))]
        } else {
            vec![
                BoxShadow::new(px(0.0), px(1.0), rgba(0x18212F14).into()).blur_radius(px(2.0)),
                BoxShadow::new(px(0.0), px(0.0), rgba(0x18212F0A).into()).spread_radius(px(1.0)),
            ]
        }
    }
}

pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;
pub const SPACE_XL: f32 = 24.0;

pub const RADIUS_PANEL: f32 = 12.0;
pub const RADIUS_CARD: f32 = 10.0;
pub const RADIUS_ROW: f32 = 7.0;
pub const RADIUS_CHIP: f32 = 5.0;

pub const DEFAULT_ROW_HEIGHT: f32 = 46.0;

pub fn sp(v: f32) -> gpui::Pixels {
    px(v)
}
