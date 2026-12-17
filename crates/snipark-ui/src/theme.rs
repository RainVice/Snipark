use gpui::{Hsla, Rgba, WindowAppearance, px, rgb, rgba};

use snipark_domain::ThemeMode;

/// Single source of truth for all Snipark colors, spacing, radii, and dimensions.
/// Matches `doc/03-theme.md` and `DESIGN.md` — no component may hardcode colors.
#[derive(Debug, Clone, Copy)]
pub struct ThemeTokens {
    pub is_dark: bool,
    // Surfaces
    pub panel_bg: Hsla,
    pub elevated_bg: Hsla,
    pub input_bg: Hsla,
    pub row_hover_bg: Hsla,
    pub row_selected_bg: Hsla,
    pub chip_bg: Hsla,
    pub overlay_scrim: Hsla,
    // Typography
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_tertiary: Hsla,
    pub text_muted: Hsla,
    pub text_on_accent: Hsla,
    // Accent & Borders
    pub accent: Hsla,
    pub accent_soft: Hsla,
    pub border: Hsla,
    pub divider: Hsla,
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
            panel_bg: rgb(0xFFFFFF).into(),
            elevated_bg: rgb(0xFAFBFD).into(),
            input_bg: rgb(0xF3F5F8).into(),
            row_hover_bg: rgb(0xF3F6FA).into(),
            row_selected_bg: rgb(0xE4EEFF).into(),
            chip_bg: rgb(0xEEF2F7).into(),
            overlay_scrim: rgba(0x18212F40).into(),
            text_primary: rgb(0x18212F).into(),
            text_secondary: rgb(0x526071).into(),
            text_tertiary: rgb(0x7A8699).into(),
            text_muted: rgb(0xA0AAB8).into(),
            text_on_accent: rgb(0xFFFFFF).into(),
            accent: rgb(0x1854B4).into(),
            accent_soft: rgb(0xE4EEFF).into(),
            border: rgba(0x18212F1A).into(),
            divider: rgba(0x18212F10).into(),
            danger: rgb(0xB42318).into(),
            danger_soft: rgb(0xFEF2F2).into(),
            warning: rgb(0xB45309).into(),
            warning_soft: rgb(0xFFFBEB).into(),
            success: rgb(0x047857).into(),
            success_soft: rgb(0xECFDF5).into(),
        }
    }

    pub fn dark() -> Self {
        Self {
            is_dark: true,
            panel_bg: rgb(0x191C22).into(),
            elevated_bg: rgb(0x20242C).into(),
            input_bg: rgb(0x12151A).into(),
            row_hover_bg: rgb(0x222732).into(),
            row_selected_bg: rgb(0x243D61).into(),
            chip_bg: rgb(0x272C36).into(),
            overlay_scrim: rgba(0x00000066).into(),
            text_primary: rgb(0xF1F4F8).into(),
            text_secondary: rgb(0xB3BECC).into(),
            text_tertiary: rgb(0x8390A2).into(),
            text_muted: rgb(0x5B6678).into(),
            text_on_accent: rgb(0x0F172A).into(),
            accent: rgb(0x90BCFF).into(),
            accent_soft: rgb(0x243D61).into(),
            border: rgba(0xF1F4F81A).into(),
            divider: rgba(0xF1F4F810).into(),
            danger: rgb(0xFF9B95).into(),
            danger_soft: rgb(0x3A1F21).into(),
            warning: rgb(0xFBBF24).into(),
            warning_soft: rgb(0x332914).into(),
            success: rgb(0x34D399).into(),
            success_soft: rgb(0x14332A).into(),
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

    /// Deterministic muted pigment tile for an application monogram badge.
    pub fn app_badge_color(&self, app_key: &str) -> Hsla {
        let palette_light: [u32; 6] = [0x1854B4, 0x0F766E, 0x6D28D9, 0xB45309, 0xBE123C, 0x1D4ED8];
        let palette_dark: [u32; 6] = [0x3B82F6, 0x14B8A6, 0xA78BFA, 0xF59E0B, 0xFB7185, 0x60A5FA];
        let hash = app_key.bytes().fold(0usize, |acc, b| {
            acc.wrapping_mul(31).wrapping_add(b as usize)
        });
        let pal = if self.is_dark {
            &palette_dark
        } else {
            &palette_light
        };
        let color: Rgba = rgb(pal[hash % pal.len()]);
        Hsla::from(color)
    }
}

pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;
pub const SPACE_XL: f32 = 24.0;

pub const RADIUS_PANEL: f32 = 12.0;
pub const RADIUS_ROW: f32 = 6.0;
pub const RADIUS_CHIP: f32 = 4.0;

pub const DEFAULT_ROW_HEIGHT: f32 = 44.0;

pub fn sp(v: f32) -> gpui::Pixels {
    px(v)
}
