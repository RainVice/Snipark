use std::rc::Rc;

use gpui::{
    AnimationExt, AnyElement, Context, Focusable, Hsla, MouseButton, SpringAnimation, Window, div,
    prelude::*, px, rgb,
};
use snipark_domain::{
    CaptureSaveFormat, GlassEngine, GlassSettings, LanguageSetting, PanelPlacementMode,
    PreviewDisplayMode, ResolvedLocale, ThemeMode,
};
use snipark_i18n::{TextKey, t};
use snipark_platform::{
    has_accessibility_permission, has_screen_recording_permission, is_macos, is_windows,
    open_accessibility_settings, open_screen_recording_settings, request_accessibility_permission,
    request_screen_recording_permission, uses_custom_glass_backdrop,
};

use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::{SPRING_GLASS_PRESS, spring_for_motion};
use crate::shared::theme::{RADIUS_CHIP, RADIUS_MENU_ITEM};
use crate::shared::ui_kit::{BannerTone, SolidButtonTone, solid_button, subtle_button};

use super::SettingsWindowView;
use super::controls::{
    SegmentChoice, SettingsVisualStyle, SliderRowSpec, card_control_row, form_field_row,
    glass_param_row, radio_card_row, section_label, segmented_control, setting_card,
    toggle_card_row,
};

pub(super) const CATEGORY_COLOR_SWATCHES: [&str; 6] = [
    "#2563EB", "#0891B2", "#16A34A", "#EA580C", "#9333EA", "#E11D48",
];

fn parse_hex_color(hex: &str, fallback: Hsla) -> Hsla {
    let stripped = hex.trim().trim_start_matches('#');
    if stripped.len() == 6
        && let Ok(val) = u32::from_str_radix(stripped, 16)
    {
        return rgb(val).into();
    }
    fallback
}

struct PermissionCardSpec {
    btn_id: &'static str,
    title_key: TextKey,
    granted_key: TextKey,
    missing_key: TextKey,
    action_key: TextKey,
    granted: bool,
}

fn render_macos_permission_card(
    spec: PermissionCardSpec,
    style: &SettingsVisualStyle,
    locale: ResolvedLocale,
    on_grant: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let theme = style.theme;
    let granted = spec.granted;

    setting_card(
        style,
        vec![
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .px(px(16.0))
                .py(px(12.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex_shrink_0()
                                .size(px(26.0))
                                .rounded_full()
                                .bg(if granted {
                                    theme.success_soft
                                } else {
                                    theme.warning_soft
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon(
                                    if granted {
                                        Icon::Check
                                    } else {
                                        Icon::AlertTriangle
                                    },
                                    13.0,
                                    if granted {
                                        theme.success
                                    } else {
                                        theme.warning
                                    },
                                )),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.text_primary)
                                        .child(t(locale, spec.title_key)),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .line_height(px(16.0))
                                        .text_color(if granted {
                                            theme.success
                                        } else {
                                            theme.text_tertiary
                                        })
                                        .child(t(
                                            locale,
                                            if granted {
                                                spec.granted_key
                                            } else {
                                                spec.missing_key
                                            },
                                        )),
                                ),
                        ),
                )
                .when(!granted, |el| {
                    el.child(solid_button(
                        spec.btn_id,
                        t(locale, spec.action_key),
                        SolidButtonTone::Primary,
                        true,
                        Some(Icon::Shield),
                        theme,
                        on_grant,
                    ))
                })
                .into_any_element(),
        ],
    )
}

impl SettingsWindowView {
    /// Shared macOS Accessibility status + grant card shown in General & Privacy tabs on macOS.
    pub(super) fn render_accessibility_card(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = cx.entity();
        render_macos_permission_card(
            PermissionCardSpec {
                btn_id: "btn-grant-accessibility",
                title_key: TextKey::SettingAccessibilitySection,
                granted_key: TextKey::SettingAccessibilityGranted,
                missing_key: TextKey::SettingAccessibilityMissing,
                action_key: TextKey::SettingAccessibilityGrantBtn,
                granted: has_accessibility_permission(),
            },
            style,
            locale,
            move |_, cx| {
                let _ = request_accessibility_permission();
                open_accessibility_settings();
                view.update(cx, |_, cx| cx.notify());
            },
        )
    }

    /// macOS Screen Recording status + grant card shown at top of Capture tab on macOS.
    fn render_screen_recording_card(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = cx.entity();
        render_macos_permission_card(
            PermissionCardSpec {
                btn_id: "btn-grant-screen-recording",
                title_key: TextKey::SettingCaptureScreenPermTitle,
                granted_key: TextKey::SettingCaptureScreenPermGranted,
                missing_key: TextKey::SettingCaptureScreenPermMissing,
                action_key: TextKey::SettingAccessibilityGrantBtn,
                granted: has_screen_recording_permission(),
            },
            style,
            locale,
            move |_, cx| {
                let _ = request_screen_recording_permission();
                open_screen_recording_settings();
                view.update(cx, |_, cx| cx.notify());
            },
        )
    }

    pub(super) fn render_general(
        &mut self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let settings = self.config.read(cx).settings.clone();
        let glass = settings.glass.clamped();
        let is_glass_mode = glass.engine != GlassEngine::Solid;
        let is_default_glass = glass == GlassSettings::default();
        let cfg = self.config.clone();

        let lang_row = card_control_row(
            theme,
            t(locale, TextKey::SettingLanguage),
            segmented_control(
                "seg-language",
                style,
                [
                    (LanguageSetting::System, TextKey::SettingLanguageSystem),
                    (LanguageSetting::ZhCn, TextKey::SettingLanguageZhCn),
                    (LanguageSetting::EnUs, TextKey::SettingLanguageEnUs),
                ]
                .into_iter()
                .map(|(val, key)| {
                    let cfg_c = cfg.clone();
                    SegmentChoice {
                        id: format!("lang-{val:?}"),
                        label: t(locale, key).to_string(),
                        active: settings.language == val,
                        on_select: Rc::new(move |cx| {
                            cfg_c.update(cx, |cfg, cx| {
                                cfg.update_setting(|s| s.language = val, false, cx);
                            });
                        }),
                    }
                })
                .collect(),
                cx,
            ),
        );

        let theme_row = card_control_row(
            theme,
            t(locale, TextKey::SettingTheme),
            segmented_control(
                "seg-theme",
                style,
                [
                    (ThemeMode::System, TextKey::SettingThemeSystem),
                    (ThemeMode::Light, TextKey::SettingThemeLight),
                    (ThemeMode::Dark, TextKey::SettingThemeDark),
                ]
                .into_iter()
                .map(|(val, key)| {
                    let cfg_c = cfg.clone();
                    SegmentChoice {
                        id: format!("theme-{val:?}"),
                        label: t(locale, key).to_string(),
                        active: settings.theme == val,
                        on_select: Rc::new(move |cx| {
                            cfg_c.update(cx, |cfg, cx| {
                                cfg.update_setting(|s| s.theme = val, false, cx);
                            });
                        }),
                    }
                })
                .collect(),
                cx,
            ),
        );

        let engine_row = card_control_row(
            theme,
            t(locale, TextKey::SettingGlassEngine),
            segmented_control(
                "seg-glass-engine",
                style,
                [
                    (GlassEngine::LiquidGl, TextKey::SettingGlassEngineLiquidGl),
                    (GlassEngine::AppleMeniscus, TextKey::SettingGlassEngineApple),
                    (GlassEngine::Solid, TextKey::SettingGlassEngineSolid),
                ]
                .into_iter()
                .map(|(val, key)| {
                    let cfg_c = cfg.clone();
                    SegmentChoice {
                        id: format!("glass-eng-{val:?}"),
                        label: t(locale, key).to_string(),
                        active: glass.engine == val,
                        on_select: Rc::new(move |cx| {
                            cfg_c.update(cx, |cfg, cx| {
                                cfg.update_setting(|s| s.glass.engine = val, false, cx);
                            });
                        }),
                    }
                })
                .collect(),
                cx,
            ),
        );

        let mut glass_rows: Vec<AnyElement> = vec![
            engine_row,
            self.render_glass_live_preview(&glass, style, locale, cx),
        ];

        if !uses_custom_glass_backdrop() && is_glass_mode {
            glass_rows.push(
                div()
                    .w_full()
                    .px(px(16.0))
                    .py(px(8.0))
                    .text_size(px(11.5))
                    .line_height(px(16.0))
                    .text_color(theme.text_tertiary)
                    .child(t(locale, TextKey::SettingGlassMacNativeNote))
                    .into_any_element(),
            );
        }

        if is_glass_mode {
            let cfg_ref = cfg.clone();
            let cfg_bev = cfg.clone();
            let cfg_leg = cfg.clone();
            let cfg_disp = cfg.clone();

            glass_rows.push(glass_param_row(
                SliderRowSpec {
                    id: "glass-refraction",
                    label: t(locale, TextKey::SettingGlassRefraction),
                    value: glass.refraction,
                    min: 0,
                    max: 100,
                    step: 5,
                },
                style,
                move |v, cx| {
                    cfg_ref.update(cx, |cfg, cx| {
                        cfg.update_setting(|s| s.glass.refraction = v, false, cx);
                    });
                },
                cx,
            ));
            glass_rows.push(glass_param_row(
                SliderRowSpec {
                    id: "glass-bevel",
                    label: t(locale, TextKey::SettingGlassBevelWidth),
                    value: glass.bevel_width,
                    min: 8,
                    max: 42,
                    step: 2,
                },
                style,
                move |v, cx| {
                    cfg_bev.update(cx, |cfg, cx| {
                        cfg.update_setting(|s| s.glass.bevel_width = v, false, cx);
                    });
                },
                cx,
            ));
            glass_rows.push(glass_param_row(
                SliderRowSpec {
                    id: "glass-legibility",
                    label: t(locale, TextKey::SettingGlassCoreLegibility),
                    value: glass.core_legibility,
                    min: 0,
                    max: 100,
                    step: 5,
                },
                style,
                move |v, cx| {
                    cfg_leg.update(cx, |cfg, cx| {
                        cfg.update_setting(|s| s.glass.core_legibility = v, false, cx);
                    });
                },
                cx,
            ));
            glass_rows.push(glass_param_row(
                SliderRowSpec {
                    id: "glass-dispersion",
                    label: t(locale, TextKey::SettingGlassDispersion),
                    value: glass.dispersion,
                    min: 0,
                    max: 100,
                    step: 5,
                },
                style,
                move |v, cx| {
                    cfg_disp.update(cx, |cfg, cx| {
                        cfg.update_setting(|s| s.glass.dispersion = v, false, cx);
                    });
                },
                cx,
            ));

            if is_windows() {
                let cfg_cap = cfg.clone();
                glass_rows.push(toggle_card_row(
                    "toggle-glass-allow-capture",
                    t(locale, TextKey::SettingGlassAllowCapture),
                    Some(t(locale, TextKey::SettingGlassAllowCaptureHint)),
                    glass.allow_screen_capture,
                    style,
                    move |cx| {
                        cfg_cap.update(cx, |cfg, cx| {
                            cfg.update_setting(
                                |s| s.glass.allow_screen_capture = !s.glass.allow_screen_capture,
                                false,
                                cx,
                            );
                        });
                    },
                    cx,
                ));
            }

            let cfg_rst = cfg.clone();
            let drag_rst = style.drag.clone();
            let rst_pressed = !is_default_glass
                && style.drag.borrow().pressed_btn == Some("glass-reset-defaults");
            let press_spring = spring_for_motion(SPRING_GLASS_PRESS, style.reduce_motion);
            let btn_enabled = !is_default_glass;
            let press_amp = if style.reduce_motion { 0.0 } else { 1.5 };
            glass_rows.push(
                div()
                    .w_full()
                    .px(px(16.0))
                    .py(px(10.0))
                    .flex()
                    .justify_end()
                    .child(
                        div()
                            .id("glass-reset-defaults")
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded_full()
                            .bg(theme.chip_bg)
                            .border_1()
                            .border_color(if style.is_glass {
                                theme.settings_glass_rim
                            } else {
                                theme.divider
                            })
                            .opacity(if btn_enabled { 1.0 } else { 0.45 })
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_secondary)
                            .when(btn_enabled, |el| {
                                el.cursor_pointer()
                                    .hover(|s| {
                                        s.bg(theme.row_hover_bg).text_color(theme.text_primary)
                                    })
                                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                        drag_rst.borrow_mut().pressed_btn =
                                            Some("glass-reset-defaults");
                                        window.refresh();
                                        let cfg_c = cfg_rst.clone();
                                        cx.defer(move |cx| {
                                            cfg_c.update(cx, |cfg, cx| {
                                                cfg.update_setting(
                                                    |s| s.glass = GlassSettings::default(),
                                                    false,
                                                    cx,
                                                );
                                            });
                                        });
                                    })
                            })
                            .child(icon(Icon::Refresh, 12.0, theme.text_secondary))
                            .child(t(locale, TextKey::SettingGlassResetDefaults))
                            .with_spring(
                                "btn-press-glass-reset",
                                SpringAnimation::new(press_spring).to(if rst_pressed {
                                    1.0
                                } else {
                                    0.0
                                }),
                                move |el, p| {
                                    let dy = p * press_amp;
                                    el.mt(px(dy)).mb(px(-dy)).px(px(12.0 + p * press_amp))
                                },
                            ),
                    )
                    .into_any_element(),
            );
        }

        let cfg_login = cfg.clone();
        let cfg_cat = cfg.clone();
        let view_login = cx.entity();

        let mut col = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(setting_card(style, vec![lang_row, theme_row]))
            .child(section_label(
                theme,
                t(locale, TextKey::SettingGlassSection),
            ))
            .child(setting_card(style, glass_rows))
            .child(setting_card(
                style,
                vec![
                    toggle_card_row(
                        "toggle-launch-login",
                        t(locale, TextKey::SettingLaunchAtLogin),
                        None,
                        settings.launch_at_login,
                        style,
                        move |cx| {
                            let res = cfg_login.update(cx, |cfg, cx| {
                                let mut next = cfg.settings.clone();
                                next.launch_at_login = !next.launch_at_login;
                                cfg.service
                                    .update_settings(next.clone(), false)
                                    .map(|_| {
                                        cfg.refresh_settings_from_service(cx);
                                    })
                                    .map_err(|e| cfg.localize_app_error(&e))
                            });
                            if let Err(err) = res {
                                view_login.update(cx, |this, cx| {
                                    this.set_status_banner(err, BannerTone::Error, cx);
                                });
                            }
                        },
                        cx,
                    ),
                    toggle_card_row(
                        "toggle-remember-cat",
                        t(locale, TextKey::SettingRememberLastCategory),
                        None,
                        settings.remember_last_category,
                        style,
                        move |cx| {
                            cfg_cat.update(cx, |cfg, cx| {
                                cfg.update_setting(
                                    |s| s.remember_last_category = !s.remember_last_category,
                                    false,
                                    cx,
                                );
                            });
                        },
                        cx,
                    ),
                ],
            ));

        if is_macos() {
            col = col.child(self.render_accessibility_card(style, locale, cx));
        }

        col.into_any_element()
    }

    pub(super) fn render_window(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let settings = self.config.read(cx).settings.clone();
        let cfg = self.config.clone();

        let placement_rows: Vec<AnyElement> = [
            (
                PanelPlacementMode::CaretFirst,
                TextKey::SettingPlacementCaret,
            ),
            (
                PanelPlacementMode::MouseCursor,
                TextKey::SettingPlacementMouse,
            ),
            (
                PanelPlacementMode::ScreenCenter,
                TextKey::SettingPlacementCenter,
            ),
            (
                PanelPlacementMode::RememberLast,
                TextKey::SettingPlacementRemember,
            ),
        ]
        .into_iter()
        .map(|(mode, key)| {
            let cfg_c = cfg.clone();
            radio_card_row(
                format!("place-{mode:?}"),
                t(locale, key),
                settings.placement == mode,
                theme,
                move |cx| {
                    cfg_c.update(cx, |cfg, cx| {
                        cfg.update_setting(|s| s.placement = mode, false, cx);
                    });
                },
            )
        })
        .collect();

        let current_row_h = settings.row_height;
        let density_row = card_control_row(
            theme,
            t(locale, TextKey::SettingRowDensity),
            segmented_control(
                "seg-row-density",
                style,
                [
                    (42.0f32, "compact", TextKey::SettingRowDensityCompact),
                    (48.0f32, "standard", TextKey::SettingRowDensityStandard),
                    (
                        54.0f32,
                        "comfortable",
                        TextKey::SettingRowDensityComfortable,
                    ),
                ]
                .into_iter()
                .map(|(h, slug, key)| {
                    let cfg_c = cfg.clone();
                    let active = (current_row_h - h).abs() < 2.5
                        || (slug == "standard"
                            && (current_row_h - 42.0).abs() >= 2.5
                            && (current_row_h - 54.0).abs() >= 2.5);
                    SegmentChoice {
                        id: format!("density-{slug}"),
                        label: t(locale, key).to_string(),
                        active,
                        on_select: Rc::new(move |cx| {
                            cfg_c.update(cx, |cfg, cx| {
                                cfg.update_setting(|s| s.row_height = h, false, cx);
                            });
                        }),
                    }
                })
                .collect(),
                cx,
            ),
        );

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(section_label(
                theme,
                t(locale, TextKey::SettingPlacementMode),
            ))
            .child(setting_card(style, placement_rows))
            .child(setting_card(style, vec![density_row]))
            .into_any_element()
    }

    pub(super) fn render_preview(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let current = self.config.read(cx).settings.preview_mode;
        let cfg = self.config.clone();

        let rows: Vec<AnyElement> = [
            (
                PreviewDisplayMode::FloatingBubble,
                TextKey::SettingPreviewFloating,
            ),
            (
                PreviewDisplayMode::Embedded,
                TextKey::SettingPreviewEmbedded,
            ),
            (
                PreviewDisplayMode::Disabled,
                TextKey::SettingPreviewDisabled,
            ),
        ]
        .into_iter()
        .map(|(mode, key)| {
            let cfg_c = cfg.clone();
            radio_card_row(
                format!("prev-{mode:?}"),
                t(locale, key),
                current == mode,
                theme,
                move |cx| {
                    cfg_c.update(cx, |cfg, cx| {
                        cfg.update_setting(|s| s.preview_mode = mode, false, cx);
                    });
                },
            )
        })
        .collect();

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(section_label(theme, t(locale, TextKey::SettingPreviewMode)))
            .child(setting_card(style, rows))
            .into_any_element()
    }

    pub(super) fn save_capture_dir_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.cap_save_dir_input.read(cx).text().trim().to_string();
        let next_dir = (!raw.is_empty()).then_some(raw);
        let locale = self.config.read(cx).locale;
        self.config.update(cx, |cfg, cx| {
            cfg.update_setting(|s| s.capture.default_save_dir = next_dir, false, cx);
        });
        window.focus(&self.focus_handle, cx);
        self.set_status_banner(
            t(locale, TextKey::ToastSaved).to_string(),
            BannerTone::Success,
            cx,
        );
    }

    pub(super) fn render_capture(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let cap = self.config.read(cx).settings.capture.clone();
        let dir_draft = self.cap_save_dir_input.read(cx).text().trim().to_string();
        let saved_dir = cap.default_save_dir.as_deref().unwrap_or("");
        let dir_dirty = dir_draft != saved_dir;
        let has_dir = !dir_draft.is_empty() || !saved_dir.is_empty();

        let cfg = self.config.clone();
        let cfg_mag = cfg.clone();
        let cfg_excl = cfg.clone();
        let cfg_close = cfg.clone();
        let cfg_dbl = cfg.clone();
        let cfg_ocr_copy = cfg.clone();
        let cfg_ocr_bg = cfg.clone();
        let view_save_dir = cx.entity();
        let view_clear_dir = cx.entity();

        let format_row = card_control_row(
            theme,
            t(locale, TextKey::SettingCaptureSaveFormat),
            segmented_control(
                "cap-save-format",
                style,
                [
                    (CaptureSaveFormat::Png, "PNG"),
                    (CaptureSaveFormat::Bmp, "BMP"),
                    (CaptureSaveFormat::Tiff, "TIFF"),
                ]
                .into_iter()
                .map(|(fmt, label)| {
                    let cfg_c = cfg.clone();
                    SegmentChoice {
                        id: format!("cap-fmt-{fmt:?}"),
                        label: label.to_string(),
                        active: cap.save_format == fmt,
                        on_select: Rc::new(move |cx| {
                            cfg_c.update(cx, |cfg, cx| {
                                cfg.update_setting(|s| s.capture.save_format = fmt, false, cx);
                            });
                        }),
                    }
                })
                .collect(),
                cx,
            ),
        );

        let dir_trailing = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(solid_button(
                "btn-save-cap-dir",
                t(locale, TextKey::SettingSave),
                SolidButtonTone::Primary,
                dir_dirty,
                Some(Icon::Check),
                theme,
                move |window, cx| {
                    view_save_dir.update(cx, |this, cx| {
                        this.save_capture_dir_form(window, cx);
                    });
                },
            ))
            .when(has_dir, |el| {
                el.child(subtle_button(
                    "btn-clear-cap-dir",
                    t(locale, TextKey::SettingCaptureSaveDirClear),
                    true,
                    None,
                    Some(theme.divider),
                    theme,
                    move |window, cx| {
                        view_clear_dir.update(cx, |this, cx| {
                            this.cap_save_dir_input
                                .update(cx, |inp, cx| inp.clear(window, cx));
                            this.config.update(cx, |cfg, cx| {
                                cfg.update_setting(
                                    |s| s.capture.default_save_dir = None,
                                    false,
                                    cx,
                                );
                            });
                            this.set_status_banner(
                                t(locale, TextKey::ToastSaved).to_string(),
                                BannerTone::Success,
                                cx,
                            );
                        });
                    },
                ))
            })
            .into_any_element();

        let save_dir_row = form_field_row(
            theme,
            t(locale, TextKey::SettingCaptureSaveDir),
            self.cap_save_dir_input.clone(),
            Some(dir_trailing),
            None,
            None,
        );

        let mut col = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(section_label(
                theme,
                t(locale, TextKey::SettingCaptureSection),
            ));

        if is_macos() {
            col = col.child(self.render_screen_recording_card(style, locale, cx));
        }

        // Card 1: Capture & Output
        col = col
            .child(setting_card(
                style,
                vec![
                    format_row,
                    save_dir_row,
                    toggle_card_row(
                        "toggle-cap-magnifier",
                        t(locale, TextKey::SettingCaptureMagnifier),
                        None,
                        cap.show_magnifier,
                        style,
                        move |cx| {
                            cfg_mag.update(cx, |cfg, cx| {
                                cfg.update_setting(
                                    |s| s.capture.show_magnifier = !s.capture.show_magnifier,
                                    false,
                                    cx,
                                );
                            });
                        },
                        cx,
                    ),
                    toggle_card_row(
                        "toggle-cap-exclude-self",
                        t(locale, TextKey::SettingCaptureExcludeSelf),
                        None,
                        cap.exclude_snipark_windows,
                        style,
                        move |cx| {
                            cfg_excl.update(cx, |cfg, cx| {
                                cfg.update_setting(
                                    |s| {
                                        s.capture.exclude_snipark_windows =
                                            !s.capture.exclude_snipark_windows;
                                    },
                                    false,
                                    cx,
                                );
                            });
                        },
                        cx,
                    ),
                    toggle_card_row(
                        "toggle-cap-copy-closes",
                        t(locale, TextKey::SettingCaptureCopyCloses),
                        None,
                        cap.copy_closes_overlay,
                        style,
                        move |cx| {
                            cfg_close.update(cx, |cfg, cx| {
                                cfg.update_setting(
                                    |s| {
                                        s.capture.copy_closes_overlay =
                                            !s.capture.copy_closes_overlay;
                                    },
                                    false,
                                    cx,
                                );
                            });
                        },
                        cx,
                    ),
                ],
            ))
            // Card 2: Pinned Windows
            .child(setting_card(
                style,
                vec![toggle_card_row(
                    "toggle-cap-pin-dblclose",
                    t(locale, TextKey::SettingCapturePinDoubleClick),
                    None,
                    cap.pin_double_click_closes,
                    style,
                    move |cx| {
                        cfg_dbl.update(cx, |cfg, cx| {
                            cfg.update_setting(
                                |s| {
                                    s.capture.pin_double_click_closes =
                                        !s.capture.pin_double_click_closes;
                                },
                                false,
                                cx,
                            );
                        });
                    },
                    cx,
                )],
            ))
            // Card 3: Local OCR
            .child(setting_card(
                style,
                vec![
                    toggle_card_row(
                        "toggle-cap-ocr-autocopy",
                        t(locale, TextKey::SettingCaptureOcrAutoCopy),
                        None,
                        cap.ocr_auto_copy,
                        style,
                        move |cx| {
                            cfg_ocr_copy.update(cx, |cfg, cx| {
                                cfg.update_setting(
                                    |s| s.capture.ocr_auto_copy = !s.capture.ocr_auto_copy,
                                    false,
                                    cx,
                                );
                            });
                        },
                        cx,
                    ),
                    toggle_card_row(
                        "toggle-cap-ocr-bg",
                        t(locale, TextKey::SettingCaptureAutoOcrBg),
                        None,
                        cap.auto_ocr_background,
                        style,
                        move |cx| {
                            cfg_ocr_bg.update(cx, |cfg, cx| {
                                cfg.update_setting(
                                    |s| {
                                        s.capture.auto_ocr_background =
                                            !s.capture.auto_ocr_background;
                                    },
                                    false,
                                    cx,
                                );
                            });
                        },
                        cx,
                    ),
                ],
            ))
            .child(
                div()
                    .px(px(6.0))
                    .text_size(px(12.0))
                    .line_height(px(17.0))
                    .text_color(theme.text_secondary)
                    .child(t(locale, TextKey::SettingCaptureOcrEngineNote)),
            );

        col.into_any_element()
    }

    pub(super) fn submit_new_category(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.new_cat_input.read(cx).text().trim().to_string();
        let color = self.new_cat_color.clone();
        let locale = self.config.read(cx).locale;
        let res = self.config.update(cx, |cfg, cx| {
            cfg.service
                .create_category(&name, &color, "tag")
                .map(|_| {
                    cfg.reload_data(true, cx);
                })
                .map_err(|e| cfg.localize_app_error(&e))
        });
        match res {
            Ok(()) => {
                self.new_cat_input
                    .update(cx, |inp, cx| inp.clear(window, cx));
                self.set_status_banner(
                    t(locale, TextKey::ToastSaved).to_string(),
                    BannerTone::Success,
                    cx,
                );
            }
            Err(err) => {
                self.set_status_banner(err, BannerTone::Error, cx);
            }
        }
    }

    pub(super) fn submit_rename_category(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cat_id) = self.renaming_category_id.clone() else {
            return;
        };
        let next_name = self.rename_cat_input.read(cx).text().trim().to_string();
        let locale = self.config.read(cx).locale;
        let res = self.config.update(cx, |cfg, cx| {
            cfg.service
                .rename_category(&cat_id, &next_name)
                .map(|_| {
                    cfg.reload_data(true, cx);
                })
                .map_err(|e| cfg.localize_app_error(&e))
        });
        match res {
            Ok(()) => {
                self.renaming_category_id = None;
                window.focus(&self.focus_handle, cx);
                self.set_status_banner(
                    t(locale, TextKey::ToastSaved).to_string(),
                    BannerTone::Success,
                    cx,
                );
            }
            Err(err) => {
                self.set_status_banner(err, BannerTone::Error, cx);
            }
        }
    }

    pub(super) fn render_categories(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let cats = self.config.read(cx).custom_categories.clone();
        let selected_color = self.new_cat_color.clone();
        let renaming_id = self.renaming_category_id.clone();
        let view_add = cx.entity();

        let swatches = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.text_tertiary)
                    .child(t(locale, TextKey::SettingCategoryColor)),
            )
            .children(
                CATEGORY_COLOR_SWATCHES
                    .into_iter()
                    .enumerate()
                    .map(|(i, hex)| {
                        let active = selected_color.eq_ignore_ascii_case(hex);
                        let swatch_color = parse_hex_color(hex, theme.accent);
                        let view_sw = cx.entity();
                        div()
                            .id(gpui::SharedString::from(format!("cat-swatch-{i}")))
                            .cursor_pointer()
                            .size(px(20.0))
                            .rounded_full()
                            .bg(swatch_color)
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(active, |el| el.border_2().border_color(theme.text_primary))
                            .hover(|s| s.opacity(0.88))
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                view_sw.update(cx, |this, cx| {
                                    this.new_cat_color = hex.to_string();
                                    cx.notify();
                                });
                            })
                            .when(active, |el| {
                                el.child(icon(Icon::Check, 10.5, gpui::white()))
                            })
                    }),
            );

        let add_card = setting_card(
            style,
            vec![
                div()
                    .w_full()
                    .min_w_0()
                    .px(px(16.0))
                    .py(px(12.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().flex_1().min_w_0().child(self.new_cat_input.clone()))
                            .child(solid_button(
                                "add-cat-btn",
                                t(locale, TextKey::CatAddCustom),
                                SolidButtonTone::Primary,
                                true,
                                Some(Icon::Plus),
                                theme,
                                move |window, cx| {
                                    view_add.update(cx, |this, cx| {
                                        this.submit_new_category(window, cx);
                                    });
                                },
                            )),
                    )
                    .child(swatches)
                    .into_any_element(),
            ],
        );

        let list_card = if cats.is_empty() {
            setting_card(
                style,
                vec![
                    div()
                        .w_full()
                        .px(px(16.0))
                        .py(px(16.0))
                        .text_size(px(12.5))
                        .text_color(theme.text_tertiary)
                        .child(t(locale, TextKey::CatAssignEmptyHint))
                        .into_any_element(),
                ],
            )
        } else {
            let rows: Vec<AnyElement> = cats
                .into_iter()
                .map(|cat| {
                    let is_renaming = renaming_id.as_deref() == Some(cat.id.as_str());
                    let dot = parse_hex_color(&cat.color_hex, theme.accent);

                    if is_renaming {
                        let view_save = cx.entity();
                        let view_cancel = cx.entity();
                        div()
                            .mx(px(4.0))
                            .my(px(2.0))
                            .min_w_0()
                            .rounded(px(RADIUS_MENU_ITEM))
                            .px(px(12.0))
                            .py(px(8.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().flex_shrink_0().size(px(10.0)).rounded_full().bg(dot))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.rename_cat_input.clone()),
                            )
                            .child(solid_button(
                                gpui::SharedString::from(format!("save-rename-{}", cat.id)),
                                t(locale, TextKey::SettingSave),
                                SolidButtonTone::Primary,
                                true,
                                None,
                                theme,
                                move |window, cx| {
                                    view_save.update(cx, |this, cx| {
                                        this.submit_rename_category(window, cx);
                                    });
                                },
                            ))
                            .child(subtle_button(
                                gpui::SharedString::from(format!("cancel-rename-{}", cat.id)),
                                t(locale, TextKey::PreviewCancel),
                                true,
                                None,
                                None,
                                theme,
                                move |window, cx| {
                                    view_cancel.update(cx, |this, cx| {
                                        this.renaming_category_id = None;
                                        window.focus(&this.focus_handle, cx);
                                        cx.notify();
                                    });
                                },
                            ))
                            .into_any_element()
                    } else {
                        let cat_id_ren = cat.id.clone();
                        let cat_name_ren = cat.name.clone();
                        let view_ren = cx.entity();
                        let cat_id_del = cat.id.clone();
                        let cfg_del = self.config.clone();
                        let view_del = cx.entity();

                        div()
                            .mx(px(4.0))
                            .my(px(2.0))
                            .min_w_0()
                            .rounded(px(RADIUS_MENU_ITEM))
                            .px(px(12.0))
                            .py(px(9.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .hover(|s| s.bg(theme.row_hover_bg))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .child(
                                        div().flex_shrink_0().size(px(10.0)).rounded_full().bg(dot),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(13.0))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(theme.text_primary)
                                            .child(cat.name),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(subtle_button(
                                        gpui::SharedString::from(format!("ren-cat-{}", cat.id)),
                                        t(locale, TextKey::SettingCategoryRename),
                                        true,
                                        None,
                                        None,
                                        theme,
                                        move |window, cx| {
                                            let cid = cat_id_ren.clone();
                                            let cname = cat_name_ren.clone();
                                            view_ren.update(cx, |this, cx| {
                                                this.renaming_category_id = Some(cid);
                                                this.rename_cat_input.update(cx, |inp, cx| {
                                                    inp.set_text(cname, cx);
                                                });
                                                let fh =
                                                    this.rename_cat_input.read(cx).focus_handle(cx);
                                                window.focus(&fh, cx);
                                                cx.notify();
                                            });
                                        },
                                    ))
                                    .child(
                                        div()
                                            .id(gpui::SharedString::from(format!(
                                                "del-cat-{}",
                                                cat.id
                                            )))
                                            .cursor_pointer()
                                            .px(px(10.0))
                                            .py(px(5.0))
                                            .rounded(px(RADIUS_CHIP))
                                            .bg(theme.danger_soft)
                                            .hover(|s| s.opacity(0.85))
                                            .text_size(px(11.5))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(theme.danger)
                                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                                let cid = cat_id_del.clone();
                                                let cfg_c = cfg_del.clone();
                                                let ve = view_del.clone();
                                                cx.defer(move |cx| {
                                                    let res = cfg_c.update(cx, |cfg, cx| {
                                                        cfg.service
                                                            .delete_category(&cid)
                                                            .map(|_| {
                                                                cfg.reload_data(true, cx);
                                                            })
                                                            .map_err(|e| cfg.localize_app_error(&e))
                                                    });
                                                    if let Err(err) = res {
                                                        ve.update(cx, |this, cx| {
                                                            this.set_status_banner(
                                                                err,
                                                                BannerTone::Error,
                                                                cx,
                                                            );
                                                        });
                                                    }
                                                });
                                            })
                                            .child(t(locale, TextKey::CmdDelete)),
                                    ),
                            )
                            .into_any_element()
                    }
                })
                .collect();
            setting_card(style, rows)
        };

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(add_card)
            .child(
                div()
                    .px(px(4.0))
                    .text_size(px(11.5))
                    .text_color(theme.text_tertiary)
                    .child(t(locale, TextKey::CatDeleteConfirm)),
            )
            .child(list_card)
            .into_any_element()
    }
}
