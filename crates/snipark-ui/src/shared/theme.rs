use gpui::{BoxShadow, Hsla, WindowAppearance, px, rgb, rgba};
use snipark_domain::{ContentKind, GlassEngine, ThemeMode};

/// Semantic visual tokens for Snipark (macOS 26 Tahoe Liquid Glass & Solid modes).
#[derive(Debug, Clone, Copy)]
pub struct ThemeTokens {
    pub is_dark: bool,
    // Opaque fallback & solid-mode surfaces
    pub solid_panel_bg: Hsla,
    pub solid_sidebar_bg: Hsla,
    pub solid_card_bg: Hsla,
    pub glass_veil_bg: Hsla,
    // Crisp native glass button surfaces & hairlines
    pub glass_btn_bg: Hsla,
    pub glass_btn_rim: Hsla,
    pub glass_btn_hover_bg: Hsla,
    // Smoked translucent surfaces for the Settings window over Liquid Glass
    pub settings_glass_bg: Hsla,
    pub settings_glass_sidebar_bg: Hsla,
    pub settings_glass_card_bg: Hsla,
    pub settings_glass_rim: Hsla,
    // Borderless tonal wells & controls
    pub input_bg: Hsla,
    pub row_hover_bg: Hsla,
    pub row_selected_bg: Hsla,
    pub selection_bg: Hsla,
    pub chip_bg: Hsla,
    pub keycap_bg: Hsla,
    pub keycap_border: Hsla,
    pub toggle_track_off: Hsla,
    pub overlay_scrim: Hsla,
    // Typography
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_tertiary: Hsla,
    pub text_placeholder: Hsla,
    pub text_muted: Hsla,
    pub text_on_accent: Hsla,
    // Semantic accents (WCAG AA >= 4.5:1 on solid fills & text)
    pub accent: Hsla,
    pub accent_solid: Hsla,
    pub accent_soft: Hsla,
    pub focus_ring: Hsla,
    pub border: Hsla,
    pub divider: Hsla,
    pub danger: Hsla,
    pub danger_solid: Hsla,
    pub danger_soft: Hsla,
    pub warning: Hsla,
    pub warning_soft: Hsla,
    pub success: Hsla,
    pub success_soft: Hsla,
}

impl ThemeTokens {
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

    pub fn resolve(mode: ThemeMode, appearance: WindowAppearance) -> Self {
        if Self::is_dark_mode(mode, appearance) {
            Self::dark()
        } else {
            Self::light()
        }
    }

    /// Background fill for the floating MainPanel / PreviewBubble card:
    /// - `Solid` mode: crisp opaque card (`solid_panel_bg`).
    /// - Optical glass backing (`RenderImage` or macOS 26 native `NSGlassEffectView`): completely
    ///   transparent so the refracted glass backdrop shines through cleanly with zero veil fog.
    /// - Legacy OS blur fallback (macOS <26 / Linux): calibrated translucent veil (`glass_veil_bg`).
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
            solid_panel_bg: rgb(0xFFFFFF).into(),
            solid_sidebar_bg: rgb(0xF5F7FA).into(),
            solid_card_bg: rgb(0xFFFFFF).into(),
            glass_veil_bg: rgba(0xFFFFFFC8).into(),
            // Crisp native vector glass pill & circular icon button tokens over Light Liquid Glass
            glass_btn_bg: rgba(0xFFFFFFC2).into(),
            glass_btn_rim: rgba(0x0F172A14).into(),
            glass_btn_hover_bg: rgba(0xFFFFFFE6).into(),
            // Luminous macOS 26 Tahoe translucent surfaces over real-time Liquid Glass
            settings_glass_bg: rgba(0xF4F7FCCC).into(),
            settings_glass_sidebar_bg: rgba(0xFFFFFF62).into(),
            settings_glass_card_bg: rgba(0xFFFFFF9E).into(),
            settings_glass_rim: rgba(0xFFFFFFCC).into(),
            // Borderless tonal wells for Light Liquid Glass
            input_bg: rgba(0x0F172A0B).into(),
            row_hover_bg: rgba(0x0F172A09).into(),
            row_selected_bg: rgba(0x0F172A12).into(),
            selection_bg: rgba(0x2563EB2E).into(),
            chip_bg: rgba(0x0F172A0E).into(),
            keycap_bg: rgba(0x0F172A0C).into(),
            keycap_border: rgba(0x0F172A16).into(),
            toggle_track_off: rgba(0x0F172A2E).into(),
            overlay_scrim: rgba(0x0F172A2E).into(),
            text_primary: rgb(0x0F172A).into(),
            text_secondary: rgba(0x0F172AE0).into(),
            text_tertiary: rgba(0x0F172AB8).into(),
            text_placeholder: rgba(0x334155D9).into(),
            text_muted: rgba(0x0F172A8F).into(),
            text_on_accent: rgb(0xFFFFFF).into(),
            accent: rgb(0x2563EB).into(),
            accent_solid: rgb(0x2563EB).into(),
            accent_soft: rgba(0x2563EB1A).into(),
            focus_ring: rgba(0x2563EB44).into(),
            border: rgba(0x0F172A18).into(),
            divider: rgba(0x0F172A0E).into(),
            danger: rgb(0xDC2626).into(),
            danger_solid: rgb(0xDC2626).into(),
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
            // Borderless tonal wells for Dark Liquid Glass
            input_bg: rgba(0xFFFFFF16).into(),
            row_hover_bg: rgba(0xFFFFFF10).into(),
            row_selected_bg: rgba(0xFFFFFF1E).into(),
            selection_bg: rgba(0x60A5FA3D).into(),
            chip_bg: rgba(0xFFFFFF1C).into(),
            keycap_bg: rgba(0xFFFFFF1A).into(),
            keycap_border: rgba(0xFFFFFF1E).into(),
            toggle_track_off: rgba(0x64748B75).into(),
            overlay_scrim: rgba(0x00000072).into(),
            text_primary: rgb(0xF8FAFC).into(),
            text_secondary: rgba(0xE2E8F0E0).into(),
            text_tertiary: rgba(0xCBD5E1CC).into(),
            text_placeholder: rgba(0xCBD5E1C4).into(),
            text_muted: rgba(0x94A3B896).into(),
            text_on_accent: rgb(0xFFFFFF).into(),
            accent: rgb(0x60A5FA).into(),
            accent_solid: rgb(0x2563EB).into(),
            accent_soft: rgba(0x60A5FA28).into(),
            focus_ring: rgba(0x60A5FA4C).into(),
            border: rgba(0xFFFFFF1B).into(),
            divider: rgba(0xFFFFFF10).into(),
            danger: rgb(0xFDA4AF).into(),
            danger_solid: rgb(0xDC2626).into(),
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

    /// Zero-jitter hollow keyboard focus ring (`1.5px` inset outline, preserves exact layout box
    /// without painting a solid blue drop-shadow fill behind translucent `input_bg` surfaces).
    pub fn focus_shadow(&self) -> Vec<BoxShadow> {
        vec![
            BoxShadow::new(px(0.0), px(0.0), self.focus_ring)
                .spread_radius(px(1.5))
                .inset(),
        ]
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

pub const RADIUS_PANEL: f32 = 22.0;
pub const RADIUS_BUBBLE: f32 = 18.0;
pub const RADIUS_POPOVER: f32 = 16.0;
pub const RADIUS_CARD: f32 = 14.0;
pub const RADIUS_ROW: f32 = 12.0;
pub const RADIUS_MENU_ITEM: f32 = 10.0;
pub const RADIUS_IMAGE_INNER: f32 = 10.0;
pub const RADIUS_CHIP: f32 = 8.0;

pub const DEFAULT_ROW_HEIGHT: f32 = 48.0;

#[cfg(test)]
mod tests {
    use super::*;

    fn composite_over(fg: gpui::Rgba, bg: gpui::Rgba) -> gpui::Rgba {
        let a = fg.a.clamp(0.0, 1.0);
        gpui::Rgba {
            r: fg.r * a + bg.r * (1.0 - a),
            g: fg.g * a + bg.g * (1.0 - a),
            b: fg.b * a + bg.b * (1.0 - a),
            a: 1.0,
        }
    }

    fn srgb_to_linear(c: f32) -> f32 {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn wcag_contrast(fg: gpui::Rgba, bg: gpui::Rgba) -> f32 {
        let f = composite_over(fg, bg);
        let l1 = 0.2126 * srgb_to_linear(f.r)
            + 0.7152 * srgb_to_linear(f.g)
            + 0.0722 * srgb_to_linear(f.b);
        let l2 = 0.2126 * srgb_to_linear(bg.r)
            + 0.7152 * srgb_to_linear(bg.g)
            + 0.0722 * srgb_to_linear(bg.b);
        let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn solid_buttons_and_placeholders_meet_wcag_aa_contrast() {
        for theme in [ThemeTokens::light(), ThemeTokens::dark()] {
            let accent_ratio =
                wcag_contrast(theme.text_on_accent.to_rgb(), theme.accent_solid.to_rgb());
            assert!(
                accent_ratio >= 4.5,
                "accent_solid button contrast must be >= 4.5 (dark={}), got {accent_ratio:.2}",
                theme.is_dark
            );
            let danger_ratio =
                wcag_contrast(theme.text_on_accent.to_rgb(), theme.danger_solid.to_rgb());
            assert!(
                danger_ratio >= 4.5,
                "danger_solid button contrast must be >= 4.5 (dark={}), got {danger_ratio:.2}",
                theme.is_dark
            );
            let input_surface =
                composite_over(theme.input_bg.to_rgb(), theme.solid_panel_bg.to_rgb());
            let placeholder_ratio = wcag_contrast(theme.text_placeholder.to_rgb(), input_surface);
            assert!(
                placeholder_ratio >= 4.5,
                "text_placeholder contrast over input_bg must be >= 4.5 (dark={}), got {placeholder_ratio:.2}",
                theme.is_dark
            );
            let focus = theme.focus_shadow();
            assert!(!focus.is_empty(), "focus_shadow must be non-empty");
            assert!(
                focus.iter().all(|s| s.inset),
                "focus_shadow must be inset so translucent input_bg does not fill with focus_ring color (dark={})",
                theme.is_dark
            );
        }
    }
}
