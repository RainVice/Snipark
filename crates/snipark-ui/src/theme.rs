use gpui::{BoxShadow, Hsla, WindowAppearance, px, rgb, rgba};

use snipark_domain::{ContentKind, GlassEngine, ThemeMode};

/// Single source of truth for all Snipark colors, spacing, radii, shadows, and dimensions.
/// Calibrated for borderless Liquid Glass optics (zero chalky white outlines) plus crisp
/// high-contrast typography and solid anti-swallow icon badges over vivid wallpapers.
#[derive(Debug, Clone, Copy)]
pub struct ThemeTokens {
    pub is_dark: bool,

    // Surfaces
    pub panel_bg: Hsla,
    pub solid_panel_bg: Hsla,
    pub solid_sidebar_bg: Hsla,
    pub solid_card_bg: Hsla,
    pub glass_veil_bg: Hsla,
    pub glass_btn_bg: Hsla,
    pub glass_btn_rim: Hsla,
    pub glass_btn_hover_bg: Hsla,
    pub settings_glass_bg: Hsla,
    pub settings_glass_sidebar_bg: Hsla,
    pub settings_glass_card_bg: Hsla,
    pub settings_glass_rim: Hsla,
    pub elevated_bg: Hsla,
    pub sidebar_bg: Hsla,
    pub card_bg: Hsla,
    pub input_bg: Hsla,
    pub code_bg: Hsla,
    pub row_hover_bg: Hsla,
    pub row_selected_bg: Hsla,
    pub chip_bg: Hsla,
    pub keycap_bg: Hsla,
    pub keycap_border: Hsla,
    pub toggle_track_off: Hsla,
    pub overlay_scrim: Hsla,

    // Typography (4-level high-contrast ink hierarchy)
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_tertiary: Hsla,
    pub text_muted: Hsla,
    pub text_on_accent: Hsla,

    // Accent & Dividers (used in Settings/popovers; floating Liquid Glass remains borderless)
    pub accent: Hsla,
    pub accent_soft: Hsla,
    pub focus_ring: Hsla,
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

    pub fn is_dark_mode(mode: ThemeMode, appearance: WindowAppearance) -> bool {
        match mode {
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
            ThemeMode::System => matches!(
                appearance,
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
        }
    }

    /// Returns the surface fill for a floating Liquid Glass window depending on whether an optical
    /// `RenderImage` or native `NSGlassEffectView` is backing it vs `Solid` / fallback vibrancy.
    pub fn floating_surface_bg(&self, engine: GlassEngine, has_optical_backing: bool) -> Hsla {
        if engine == GlassEngine::Solid {
            self.solid_panel_bg
        } else if has_optical_backing {
            gpui::transparent_black()
        } else {
            self.glass_veil_bg
        }
    }

    pub fn light() -> Self {
        Self {
            is_dark: false,
            panel_bg: rgba(0xF6F8FCFA).into(),
            solid_panel_bg: rgb(0xF3F4F6).into(),
            solid_sidebar_bg: rgb(0xEAEDF2).into(),
            solid_card_bg: rgb(0xFFFFFF).into(),
            glass_veil_bg: rgba(0xF8FAFCC8).into(),
            // Crisp native vector glass pill & circular icon button tokens over Light Liquid Glass
            glass_btn_bg: rgba(0xFFFFFF8C).into(),
            glass_btn_rim: rgba(0x0F172A17).into(),
            glass_btn_hover_bg: rgba(0xFFFFFFBA).into(),
            // Luminous macOS 26 Tahoe translucent frosted glass layers over real-time Liquid Glass
            settings_glass_bg: rgba(0xF4F8FDBC).into(),
            settings_glass_sidebar_bg: rgba(0xFFFFFF5E).into(),
            settings_glass_card_bg: rgba(0xFFFFFF72).into(),
            settings_glass_rim: rgba(0xFFFFFFDB).into(),
            elevated_bg: rgba(0xFFFFFFFA).into(),
            sidebar_bg: rgba(0xEEF2F7F8).into(),
            card_bg: rgba(0xFFFFFFFA).into(),
            // Borderless tonal wells for Liquid Glass (zero chalky white outlines)
            input_bg: rgba(0x0F172A10).into(),
            code_bg: rgba(0x0F172A0E).into(),
            row_hover_bg: rgba(0x0F172A0B).into(),
            row_selected_bg: rgba(0x0F172A16).into(),
            chip_bg: rgba(0x0F172A14).into(),
            keycap_bg: rgba(0x0F172A12).into(),
            keycap_border: rgba(0x0F172A18).into(),
            toggle_track_off: rgba(0x94A3B878).into(),
            overlay_scrim: rgba(0x0F172A40).into(),
            text_primary: rgb(0x0B101B).into(),
            text_secondary: rgb(0x334155).into(),
            text_tertiary: rgba(0x475569D9).into(),
            text_muted: rgba(0x64748BA6).into(),
            text_on_accent: rgb(0xFFFFFF).into(),
            accent: rgb(0x2563EB).into(),
            accent_soft: rgba(0x2563EB1A).into(),
            focus_ring: rgba(0x2563EB44).into(),
            border: rgba(0x0F172A18).into(),
            divider: rgba(0x0F172A0E).into(),
            danger: rgb(0xDC2626).into(),
            danger_soft: rgba(0xFEE2E2EA).into(),
            warning: rgb(0xB45309).into(),
            warning_soft: rgba(0xFEF3C7EA).into(),
            success: rgb(0x047857).into(),
            success_soft: rgba(0xD1FAE5EA).into(),
        }
    }

    pub fn dark() -> Self {
        Self {
            is_dark: true,
            panel_bg: rgba(0x141824FA).into(),
            solid_panel_bg: rgb(0x1A1D24).into(),
            solid_sidebar_bg: rgb(0x14171D).into(),
            solid_card_bg: rgb(0x222631).into(),
            glass_veil_bg: rgba(0x131724BA).into(),
            // Crisp native vector glass pill & circular icon button tokens over Dark Liquid Glass
            glass_btn_bg: rgba(0xFFFFFF1C).into(),
            glass_btn_rim: rgba(0xFFFFFF29).into(),
            glass_btn_hover_bg: rgba(0xFFFFFF2E).into(),
            // Smoked obsidian macOS 26 Tahoe translucent surfaces over real-time Liquid Glass
            settings_glass_bg: rgba(0x181C26C2).into(),
            settings_glass_sidebar_bg: rgba(0xFFFFFF12).into(),
            settings_glass_card_bg: rgba(0xFFFFFF18).into(),
            settings_glass_rim: rgba(0xFFFFFF26).into(),
            elevated_bg: rgba(0x1D2230FA).into(),
            sidebar_bg: rgba(0x10141EF8).into(),
            card_bg: rgba(0x1E2331FA).into(),
            // Borderless tonal wells for Dark Liquid Glass
            input_bg: rgba(0xFFFFFF16).into(),
            code_bg: rgba(0x090C1470).into(),
            row_hover_bg: rgba(0xFFFFFF10).into(),
            row_selected_bg: rgba(0xFFFFFF1E).into(),
            chip_bg: rgba(0xFFFFFF1C).into(),
            keycap_bg: rgba(0xFFFFFF1A).into(),
            keycap_border: rgba(0xFFFFFF1E).into(),
            toggle_track_off: rgba(0x64748B75).into(),
            overlay_scrim: rgba(0x00000072).into(),
            text_primary: rgb(0xF8FAFC).into(),
            text_secondary: rgba(0xE2E8F0E0).into(),
            text_tertiary: rgba(0xCBD5E1C0).into(),
            text_muted: rgba(0x94A3B896).into(),
            text_on_accent: rgb(0xFFFFFF).into(),
            accent: rgb(0x60A5FA).into(),
            accent_soft: rgba(0x60A5FA28).into(),
            focus_ring: rgba(0x60A5FA4C).into(),
            border: rgba(0xFFFFFF1B).into(),
            divider: rgba(0xFFFFFF10).into(),
            danger: rgb(0xFDA4AF).into(),
            danger_soft: rgba(0x4C1D24E6).into(),
            warning: rgb(0xFCD34D).into(),
            warning_soft: rgba(0x422B0CE6).into(),
            success: rgb(0x6EE7B7).into(),
            success_soft: rgba(0x11362BE6).into(),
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

    /// High-contrast solid-tinted app/type tile `(background, foreground)` so icons remain crisp
    /// and never vanish into colorful wallpapers behind Liquid Glass.
    pub fn app_tile_style(&self, app_key: &str, kind: ContentKind) -> (Hsla, Hsla) {
        if app_key == "unknown" {
            return (self.chip_bg, self.text_primary);
        }
        let base_hex = match kind {
            ContentKind::Code => 0x7C3AED,
            ContentKind::Link => 0x2563EB,
            ContentKind::Image => 0x0D9488,
            ContentKind::File => 0xD97706,
            ContentKind::Text => {
                let palette: [u32; 6] =
                    [0x2563EB, 0x059669, 0x7C3AED, 0xD97706, 0xE11D48, 0x0284C7];
                let hash = app_key.bytes().fold(0usize, |acc, b| {
                    acc.wrapping_mul(31).wrapping_add(b as usize)
                });
                palette[hash % palette.len()]
            }
        };

        let bg: Hsla = rgb(base_hex).into();
        let bg = if self.is_dark { bg.opacity(0.88) } else { bg };
        (bg, rgb(0xFFFFFF).into())
    }

    /// Layered elevation shadow for floating menus & popovers (adapts cleanly to Light & Dark).
    pub fn popover_shadow(&self) -> Vec<BoxShadow> {
        if self.is_dark {
            vec![BoxShadow::new(px(0.0), px(10.0), rgba(0x00000078).into()).blur_radius(px(24.0))]
        } else {
            vec![
                BoxShadow::new(px(0.0), px(4.0), rgba(0x0F172A18).into()).blur_radius(px(14.0)),
                BoxShadow::new(px(0.0), px(12.0), rgba(0x0F172A12).into()).blur_radius(px(28.0)),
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
            vec![BoxShadow::new(px(0.0), px(1.0), rgba(0x0F172A18).into()).blur_radius(px(2.0))]
        }
    }
}

pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;
pub const SPACE_XL: f32 = 24.0;

pub const RADIUS_PANEL: f32 = 22.0;
pub const RADIUS_BUBBLE: f32 = 18.0;
pub const RADIUS_CARD: f32 = 14.0;
pub const RADIUS_ROW: f32 = 12.0;
pub const RADIUS_CHIP: f32 = 8.0;

pub const DEFAULT_ROW_HEIGHT: f32 = 48.0;

pub fn sp(v: f32) -> gpui::Pixels {
    px(v)
}
