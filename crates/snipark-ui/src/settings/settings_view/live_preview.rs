use gpui::{
    AnyElement, App, Context, MouseButton, ObjectFit, Window, div, img, prelude::*, px, rgb, rgba,
};
use snipark_domain::{ContentKind, GlassEngine, GlassSettings, ResolvedLocale, ThemeMode};
use snipark_i18n::{TextKey, t};

use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::{
    PREVIEW_BUBBLE_H, PREVIEW_BUBBLE_LEFT, PREVIEW_BUBBLE_TOP, PREVIEW_BUBBLE_W, PREVIEW_PANEL_H,
    PREVIEW_PANEL_LEFT, PREVIEW_PANEL_TOP, PREVIEW_PANEL_W, PREVIEW_SHADOW_PAD, PREVIEW_STAGE_H,
    PREVIEW_STAGE_W, PreviewBackdropPreset, synthesize_settings_glass_preview,
};
use crate::shared::theme::ThemeTokens;

use super::SettingsWindowView;
use super::controls::SettingsVisualStyle;

impl SettingsWindowView {
    /// Releases all GPU atlas images cached by the live optical preview stage.
    pub(super) fn drop_preview_cache(&mut self, mut window: Option<&mut Window>, cx: &mut App) {
        if let Some((_, old)) = self.preview_cache.take() {
            cx.drop_image(old.backdrop_image, window.as_deref_mut());
            if let Some(img_arc) = old.panel_glass_image {
                cx.drop_image(img_arc, window.as_deref_mut());
            }
            if let Some(img_arc) = old.bubble_glass_image {
                cx.drop_image(img_arc, window);
            }
        }
    }

    pub(super) fn render_glass_live_preview(
        &mut self,
        glass: &GlassSettings,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let is_solid = glass.engine == GlassEngine::Solid;
        let theme_mode = self.config.read(cx).settings.theme;
        let preview_dark = if is_solid {
            theme.is_dark
        } else {
            match theme_mode {
                ThemeMode::Dark => true,
                ThemeMode::Light => false,
                ThemeMode::System => match self.preview_preset {
                    PreviewBackdropPreset::BrightDoc => false,
                    PreviewBackdropPreset::Vivid | PreviewBackdropPreset::DarkCode => true,
                },
            }
        };
        let preview_theme = if preview_dark {
            ThemeTokens::dark()
        } else {
            ThemeTokens::light()
        };
        let cache_key = (*glass, preview_dark, self.preview_preset);
        let cache_hit = self
            .preview_cache
            .as_ref()
            .is_some_and(|(k, _)| *k == cache_key);
        if !cache_hit {
            let frame = synthesize_settings_glass_preview(self.preview_preset, preview_dark, glass);
            self.drop_preview_cache(None, cx);
            self.preview_cache = Some((cache_key, frame));
        }

        let Some((_, frame)) = self.preview_cache.as_ref() else {
            return div().into_any_element();
        };

        let backdrop_img = frame.backdrop_image.clone();
        let panel_glass_img = frame.panel_glass_image.clone();
        let bubble_glass_img = frame.bubble_glass_image.clone();
        let current_preset = self.preview_preset;

        let preset_pills = div()
            .absolute()
            .top(px(7.0))
            .right(px(8.0))
            .flex()
            .items_center()
            .gap(px(4.0))
            .children(
                [
                    (
                        PreviewBackdropPreset::Vivid,
                        TextKey::SettingGlassPreviewBackdropVivid,
                    ),
                    (
                        PreviewBackdropPreset::DarkCode,
                        TextKey::SettingGlassPreviewBackdropCode,
                    ),
                    (
                        PreviewBackdropPreset::BrightDoc,
                        TextKey::SettingGlassPreviewBackdropLight,
                    ),
                ]
                .into_iter()
                .map(|(preset, key)| {
                    let active = current_preset == preset;
                    let view_entity = cx.entity();
                    div()
                        .id(gpui::SharedString::from(format!("glass-bg-{preset:?}")))
                        .cursor_pointer()
                        .h(px(24.0))
                        .px(px(9.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(if active {
                            rgba(0xFFFFFFEB)
                        } else {
                            rgba(0x0F172A88)
                        })
                        .border_1()
                        .border_color(if active {
                            rgba(0xFFFFFFF2)
                        } else {
                            rgba(0xFFFFFF55)
                        })
                        .hover(|s| if active { s } else { s.bg(rgba(0x0F172AB3)) })
                        .text_size(px(10.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(if active { rgb(0x0F172A) } else { rgb(0xF8FAFC) })
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            let ve = view_entity.clone();
                            cx.defer(move |cx| {
                                ve.update(cx, |this, cx| {
                                    this.preview_preset = preset;
                                    cx.notify();
                                });
                            });
                        })
                        .child(t(locale, key))
                }),
            );

        let surface_bg = if is_solid {
            preview_theme.solid_panel_bg
        } else {
            gpui::transparent_black()
        };
        let (text_tile_bg, text_tile_fg) =
            preview_theme.app_tile_style("snipark", ContentKind::Text);
        let (code_tile_bg, code_tile_fg) = preview_theme.app_tile_style("code", ContentKind::Code);

        let engine_badge_label = match glass.engine {
            GlassEngine::LiquidGl => t(locale, TextKey::SettingGlassEngineLiquidGl),
            GlassEngine::AppleMeniscus => t(locale, TextKey::SettingGlassBadgeApple),
            GlassEngine::Solid => t(locale, TextKey::SettingGlassBadgeSolid),
        };
        let sample_code_label = format!("{} · {engine_badge_label}", t(locale, TextKey::AppName));

        let mini_panel = div()
            .absolute()
            .left(px(PREVIEW_PANEL_LEFT))
            .top(px(PREVIEW_PANEL_TOP))
            .w(px(PREVIEW_PANEL_W))
            .h(px(PREVIEW_PANEL_H))
            .rounded(px(16.0))
            .bg(surface_bg)
            .overflow_hidden()
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .w_full()
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(px(8.0))
                    .bg(preview_theme.input_bg)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(icon(Icon::Search, 11.5, preview_theme.text_tertiary))
                    .child(
                        div()
                            .h(px(6.0))
                            .w(px(84.0))
                            .rounded_full()
                            .bg(preview_theme.text_muted.opacity(0.45)),
                    ),
            )
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(38.0))
                    .pl(px(9.0))
                    .pr(px(8.0))
                    .rounded(px(8.0))
                    .bg(preview_theme.row_selected_bg)
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .absolute()
                            .left(px(2.5))
                            .top(px(9.0))
                            .bottom(px(9.0))
                            .w(px(3.0))
                            .rounded_full()
                            .bg(preview_theme.accent),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .size(px(22.0))
                            .rounded(px(6.0))
                            .bg(text_tile_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(Icon::Clipboard, 11.5, text_tile_fg)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(preview_theme.text_primary)
                                    .child(t(locale, TextKey::SettingGlassPreviewSampleTitle)),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(10.0))
                                    .text_color(preview_theme.text_tertiary)
                                    .child(t(locale, TextKey::SettingGlassPreviewSampleMeta)),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(34.0))
                    .px(px(8.0))
                    .rounded(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .size(px(22.0))
                            .rounded(px(6.0))
                            .bg(code_tile_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(Icon::Code, 11.5, code_tile_fg)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family("monospace")
                            .text_size(px(10.5))
                            .text_color(preview_theme.text_secondary)
                            .child(sample_code_label),
                    ),
            );

        let mini_bubble = div()
            .absolute()
            .left(px(PREVIEW_BUBBLE_LEFT))
            .top(px(PREVIEW_BUBBLE_TOP))
            .w(px(PREVIEW_BUBBLE_W))
            .h(px(PREVIEW_BUBBLE_H))
            .rounded(px(14.0))
            .bg(surface_bg)
            .overflow_hidden()
            .p(px(11.0))
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_size(px(11.0))
                    .line_height(px(15.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(preview_theme.text_primary)
                    .child(t(locale, TextKey::SettingGlassPreviewSampleBubble)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(preview_theme.accent_soft)
                            .font_family("monospace")
                            .text_size(px(9.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(preview_theme.accent)
                            .child(engine_badge_label),
                    )
                    .child(
                        div()
                            .font_family("monospace")
                            .text_size(px(9.5))
                            .text_color(preview_theme.text_tertiary)
                            .child(format!("{}%", glass.refraction)),
                    ),
            );

        div()
            .w_full()
            .min_w_0()
            .px(px(16.0))
            .py(px(12.0))
            .flex()
            .justify_center()
            .child(
                div()
                    .relative()
                    .w_full()
                    .max_w(px(PREVIEW_STAGE_W))
                    .h(px(PREVIEW_STAGE_H))
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(if style.is_glass {
                        theme.settings_glass_rim
                    } else {
                        theme.divider
                    })
                    .overflow_hidden()
                    .child(img(backdrop_img).size_full().object_fit(ObjectFit::Fill))
                    .when_some(panel_glass_img, |el, g_img| {
                        el.child(
                            div()
                                .absolute()
                                .left(px(PREVIEW_PANEL_LEFT - PREVIEW_SHADOW_PAD))
                                .top(px(PREVIEW_PANEL_TOP - PREVIEW_SHADOW_PAD))
                                .w(px(PREVIEW_PANEL_W + PREVIEW_SHADOW_PAD * 2.0))
                                .h(px(PREVIEW_PANEL_H + PREVIEW_SHADOW_PAD * 2.0))
                                .child(img(g_img).size_full().object_fit(ObjectFit::Fill)),
                        )
                    })
                    .child(mini_panel)
                    .when_some(bubble_glass_img, |el, b_img| {
                        el.child(
                            div()
                                .absolute()
                                .left(px(PREVIEW_BUBBLE_LEFT - PREVIEW_SHADOW_PAD))
                                .top(px(PREVIEW_BUBBLE_TOP - PREVIEW_SHADOW_PAD))
                                .w(px(PREVIEW_BUBBLE_W + PREVIEW_SHADOW_PAD * 2.0))
                                .h(px(PREVIEW_BUBBLE_H + PREVIEW_SHADOW_PAD * 2.0))
                                .child(img(b_img).size_full().object_fit(ObjectFit::Fill)),
                        )
                    })
                    .child(mini_bubble)
                    .child(preset_pills),
            )
            .into_any_element()
    }
}
